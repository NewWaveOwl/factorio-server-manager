"""Fast setup and child retirement on disposable managed hosts."""
import os
import time
import shutil

from playwright.sync_api import expect, sync_playwright

from dashboard_dlc import open_content
from dashboard_recovery import button, sign_in
from fixtures import SECRET


class Setup:
    def new_child(self):
        self.stage_host()
        parent = self.launch_host()
        request = self.child_request(parent)
        child = self.world(parent, "create", **request)["instance"]
        owner = self.client()
        self.post(owner, "login", server=child, username="second", password=SECRET)
        return parent, child, owner

    def removal(self, child, owner, expected=200, keep=True, review=None, name="Another"):
        snap = self.post(owner, "snapshot", server=child)
        return self.post(owner, "world", expected, server=child, revision=snap["status"]["revision"],
                         session_id=snap["session_id"], keep_backups=keep, confirm_name=name,
                         operation="review-server" if review is None else "delete-server",
                         review_server=review)

    def test_owner_removes_child(self):
        parent, child, owner = self.new_child()
        self.world(parent, "review-server", 403, keep_backups=False)
        self.post(owner, "member", server=child, username="helper", role="admin", operation="create",
                  current_password=SECRET, new_password="temporary", confirm="temporary")
        admin = self.client()
        self.post(admin, "login", server=child, username="helper", password="temporary",
                  new_password=SECRET, confirm=SECRET)
        self.removal(child, admin, 403)
        self.removal(child, admin, 403, review="forged")
        root = self.state / "servers" / child
        backup = root / "backups/saved.zip"
        shutil.copyfile(root / "game/saves/World.zip", backup)
        contents = backup.read_bytes()
        def plan():
            return self.removal(child, owner)["review_server"]

        other = self.client()
        self.post(other, "login", server=child, username="second", password=SECRET)
        self.removal(child, other, 409, review=plan())
        self.removal(child, owner, 409, review=plan(), name="Other")
        self.removal(child, owner, 409, review=plan(), keep=False)
        stale = plan()
        (root / "backups/second.zip").write_bytes(contents)
        self.removal(child, owner, 409, review=stale)
        self.assertTrue(root.exists())
        review = self.removal(child, owner)
        self.assertEqual(review["backup_bytes"], len(contents)*2)
        self.assertGreater(review["bytes"], 0)
        result = self.removal(child, owner, review=review["review_server"])
        self.assertEqual(result, dict(deleted_server=True, kept_backups=True, cleanup_pending=False))
        self.assertFalse(root.exists())
        self.assertEqual((root.parent / ("retained-" + child) / "saved.zip").read_bytes(), contents)
        self.post(owner, "snapshot", 403, server=child)
        self.stop()
        parent = self.launch_host()
        self.assertEqual(self.post(parent, "snapshot")["worlds"]["next_port"], 34198)
        self.assertTrue((self.state / "game/saves/World.zip").exists())

    def test_child_removal_guards(self):
        _, child, owner = self.new_child()
        root = self.state / "servers" / child
        marker = root / "game/.runtime-owner"
        marker.write_text("busy")
        self.removal(child, owner, 409)
        marker.unlink()
        self.stop()
        # Interrupted before the database commit.
        root.rename(root.parent / (".retiring-" + child))
        self.launch_host()
        self.assertTrue(root.exists())
        owner = self.client()
        self.post(owner, "login", server=child, username="second", password=SECRET)
        snap = self.post(owner, "snapshot", server=child)
        self.post(owner, "control", 202, server=child, operation="start", session_id=snap["session_id"],
                  revision=snap["status"]["revision"])
        for _ in range(100):
            snap = self.post(owner, "snapshot", server=child)
            if not snap["status"]["pending"]:
                break
            time.sleep(.1)
        self.assertEqual(snap["status"]["state"], "running")
        self.removal(child, owner, 409)
        self.post(owner, "control", 202, server=child, operation="stop", session_id=snap["session_id"],
                  revision=snap["status"]["revision"])
        for _ in range(100):
            if self.post(owner, "snapshot", server=child)["status"]["state"] == "stopped":
                break
            time.sleep(.1)

        review = self.removal(child, owner)
        result = self.removal(child, owner, review=review["review_server"])
        self.assertFalse(result["cleanup_pending"])
        self.assertFalse(root.exists())

    def test_background_file_checks(self):
        self.stage_vanilla()
        index = self.state / ".file-checks-v1"

        def records():
            return {p.name: p.read_bytes() for p in index.glob("*") if not p.name.startswith(".")}

        def warmed():
            for _ in range(100):
                # Mods, plus bin and data for both base and expansion.
                if len(records()) >= 5:
                    return records()
                time.sleep(.1)
            self.fail("Startup did not verify the installation and mods")

        parent = self.launch_host()
        before = warmed()
        self.world(parent, "discover", new_server=True, vanilla=True)
        self.world(parent, "discover", new_server=True)
        self.assertEqual(records(), before)
        self.stop()
        parent = self.launch_host()
        self.world(parent, "discover", new_server=True)
        self.assertEqual(records(), before)

    def test_child_removal_browser(self):
        _, child, _ = self.new_child()
        with sync_playwright() as pw:
            browser = pw.chromium.launch(channel=os.getenv("TEST_CHROME_CHANNEL"))
            try:
                page = browser.new_page()
                page.set_default_timeout(10000)
                page.goto(self.base + "/play#server/" + child)
                sign_in(page, "second")
                button(page, "Settings").click()
                button(page, "Server management").click()
                retain = page.get_by_label("Keep backups")
                expect(retain).to_be_checked()
                retain.uncheck()
                button(page, "Review deletion").click()
                field = page.locator(".retirement input[autocomplete=off]")
                field.fill("another")
                expect(button(page, "Delete server")).to_be_disabled()
                field.fill("Another")
                button(page, "Delete server").click()
                expect(page.get_by_text("Server deleted", exact=True)).to_be_visible()
                self.assertFalse((self.state / "servers" / child).exists())
                self.assertFalse((self.state / "servers" / ("retained-" + child)).exists())
            finally:
                browser.close()

    def test_skip_spawn_render(self):
        self.stage_host()
        admin = self.launch_host()
        self.world(admin, "discover")
        req = self.draft()
        self.world(admin, "validate", 400, preset="unknown", **req)
        token = self.world(admin, "validate", **req)
        self.assertIsNone(token["image"])
        self.world(self.admin(), "create", 409, preview=token["preview"], **req)
        self.world(admin, "create", 409, preview=token["preview"], **self.draft("Other"))
        self.world(admin, "create", preview=token["preview"], **req)

    def test_skip_spawn_browser(self):
        self.stage_host()
        self.launch_host()
        with sync_playwright() as pw:
            browser = pw.chromium.launch(channel=os.getenv("TEST_CHROME_CHANNEL"))
            try:
                page = browser.new_page()
                jobs = []
                def watch(route):
                    op = route.request.post_data_json["operation"]
                    jobs.append(op)
                    if op == "validate" and jobs.count(op) == 1:
                        return route.fulfill(status=409, json={})
                    route.continue_()
                page.route("**/world", watch)
                open_content(page, self.base)
                button(page, "Skip spawn preview").click()
                button(page, "Next").click()
                button(page, "Next").click()
                expect(page.get_by_label("Game port")).to_be_visible()
                self.assertEqual(jobs.count("discover"), 2)
                self.assertNotIn("preview", jobs)
                button(page, "Back").click()
                page.get_by_label("Seed", exact=True).fill("1234")
                expect(button(page, "Next")).to_be_enabled()
                self.assertEqual(jobs.count("discover"), 2)
                self.assertNotIn("preview", jobs)
                button(page, "Enable spawn preview").click()
                expect(page.locator("img.map-image")).to_be_visible()
                button(page, "Skip spawn preview").click()
                expect(page.get_by_text("Spawn preview skipped. Map settings verified.")).to_be_visible()
                expect(button(page, "Next")).to_be_enabled()
            finally:
                browser.close()
