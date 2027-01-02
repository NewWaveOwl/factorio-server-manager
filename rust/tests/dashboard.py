"""End-to-end M2 tests. Use only disposable catalogs, state and loopback."""
import base64
import hmac
import json
import os
import shutil
import sqlite3
import struct
import subprocess
import tempfile
import time
import unittest
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from pathlib import Path

import requests
from playwright.sync_api import sync_playwright

import dashboard_setup
import dashboard_archives
import dashboard_preview
import dashboard_worlds
import dashboard_content
import dashboard_locales
import dashboard_dlc
import dashboard_host
import dashboard_recovery
import telemetry
from compatibility import CLI, TARGET, SUFFIX, fingerprint, link_directory
from fixtures import SECRET, generate, write_json


def credentials(password):
    return dict(new_password=password, confirm=password)


def otp(key):
    # Leave enough time for password verification even on slow CI workers.
    if time.time() % 30 > 26:
        time.sleep(4)
    step = struct.pack(">Q", int(time.time()) // 30)
    digest = hmac.digest(base64.b32decode(key), step, "sha1")
    number = struct.unpack_from(">I", digest, digest[-1] & 15)[0] & 0x7fffffff
    return f"{number % 1000000:06}"


class Dashboard(dashboard_setup.Setup, dashboard_archives.Archives, dashboard_locales.Locales, dashboard_content.Content, dashboard_dlc.Expansion, dashboard_worlds.ManagedWorlds,
                dashboard_host.HostedGame, dashboard_preview.PreviewMods, unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.state = self.root / "state"
        self.feed = self.root / "feed"
        self.feed.mkdir()
        self.addCleanup(self.stop)
        self.proc = None

    def invoke(self, *args, stdin=None, expected=0):
        result = subprocess.run([CLI, *args], text=True, capture_output=True, timeout=30,
                                input=json.dumps(stdin) if stdin else None)
        self.assertEqual(result.returncode, expected, result.stderr)
        self.assertNotIn(SECRET, result.stderr + result.stdout)
        if expected == 0:
            return json.loads(result.stdout)

    def imported(self, *options):
        source, lab = self.root / "source", self.root / "lab"
        generate(source)
        self.invoke("import", "--source", source, "--destination", lab)
        before = fingerprint(lab)
        result = self.invoke("dashboard", "import", lab, self.state)
        self.assertEqual(before, fingerprint(lab))
        self.assertIsNone(result["setup_key"])
        self.a, self.b = result["instances"]
        self.start(*options)

    def start(self, *options):
        self.proc = subprocess.Popen([CLI, "dashboard", "serve", self.state, "0", "--feed", self.feed, *options],
                                     text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.base = self.proc.stdout.readline().strip()
        self.assertTrue(self.base.startswith("http://127.0.0.1:"), self.base)

    def stop(self):
        if self.proc:
            self.proc.terminate()
            out, err = self.proc.communicate(timeout=10)
            self.proc = None
            self.assertNotIn(SECRET, out + err)

    def client(self):
        client = requests.Session()
        client.trust_env = False
        self.addCleanup(client.close)
        client.headers.update({"Origin": self.base, "X-Refactored": "1"})
        return client

    def post(self, client, endpoint, expected=200, server=None, **fields):
        url = f"{self.base}/api/v1/{server or self.a}/{endpoint}"
        result = client.post(url, json=fields, timeout=30)
        self.assertNotIn(SECRET, result.text)
        self.assertNotIn(str(self.root), result.text)
        if expected is None:
            return result.status_code
        self.assertEqual(result.status_code, expected, (endpoint, result.text[:100]))
        return result.json()

    def admin(self, server=None):
        owner = self.client()
        self.post(owner, "login", username="owner", password=SECRET, server=server)
        return owner

    def race(self, function, arguments):
        with ThreadPoolExecutor(2) as threads:
            self.assertEqual(sorted(threads.map(function, arguments)), [200, 403])

    def test_bootstrap_recovery_and_lock(self):
        init = self.invoke("dashboard", "init", self.state)
        self.a, = init["instances"]
        self.start()
        setup = dict(username="owner", setup_key=init["setup_key"])
        self.post(self.client(), "view", 403)
        self.post(self.client(), "setup", 400, **setup, **credentials("shorter"))
        clients = [self.client(), self.client()]
        self.race(lambda c: self.post(c, "setup", None, **setup, **credentials("abcdefgh")), clients)
        recovery = dict(operator="host", instance=self.a, username="owner", password=SECRET, confirm=SECRET)
        self.invoke("dashboard", "recover", self.state, stdin=recovery, expected=1)
        self.stop()
        self.invoke("dashboard", "recover", self.state, stdin=recovery)
        self.start()
        self.assertEqual(self.post(self.admin(), "snapshot")["role"], "owner")
        self.post(self.admin(), "member", 400, operation="remove", username="owner", current_password=SECRET)

    def test_import_scope_credentials_and_policies(self):
        self.imported()
        admin, guest = self.admin(), self.client()
        listing = guest.get(self.base + "/api/v1/servers", timeout=10).json()
        self.assertEqual([s["id"] for s in listing["servers"]], [self.a, self.b])
        self.assertFalse(any(s["setup"] for s in listing["servers"]))
        guest.headers.update({"Origin": "https://wrong.invalid"})
        self.post(guest, "view", 403)
        guest.headers.update({"Origin": self.base})
        guest.headers.pop("X-Refactored")
        self.post(guest, "view", 403)
        guest.headers.update({"X-Refactored": "1"})
        self.post(guest, "view")
        snapshot = self.post(guest, "snapshot")
        self.assertEqual(snapshot["server"]["saves"][0]["name"], "A.zip")
        self.assertEqual(snapshot["status"]["state"], "unknown")
        self.assertNotIn("interfaces", snapshot)
        self.post(guest, "admin", 403)
        guest.headers["Cookie"] = "refactored=" + admin.cookies["refactored"]
        self.post(guest, "snapshot", 403, server=self.b)
        guest.headers.pop("Cookie")
        self.post(admin, "policy", 400, current_password=SECRET, mode="everyone", confirm_sharing=True)
        self.post(admin, "policy", current_password=SECRET, two_factor=True, **credentials("abcdefgh"))
        self.post(guest, "snapshot", 403)
        self.post(guest, "view", 403)
        self.post(guest, "view", password="abcdefgh")
        self.post(guest, "view", server=self.b)
        other = self.post(guest, "snapshot", server=self.b)
        self.assertEqual(other["server"]["saves"][0]["name"], "B.zip")
        self.assertEqual(other["server"]["mods"]["example"], "1.0.0")
        self.admin(self.b)
        login = dict(username="owner", password=SECRET)
        challenge = self.post(admin, "login", **login)
        self.post(admin, "snapshot", 403)
        code = otp(challenge["enroll"])
        self.post(admin, "login", **login, otp=code, challenge=challenge["challenge"])
        self.post(self.client(), "login", 403, **login, otp=code)
        self.assertTrue(self.post(admin, "admin")["two_factor"])
        self.post(admin, "policy", current_password=SECRET, two_factor=False, clear_viewer=True)
        self.post(guest, "snapshot", 403)
        self.admin()
        with closing(sqlite3.connect(self.state / "manager.sqlite")) as db:
            contents = "".join(db.iterdump())
            for secret in [SECRET, challenge["enroll"], challenge["challenge"], "abcdefgh"]:
                self.assertNotIn(secret, contents)

    def test_account_lifecycle(self):
        self.imported()
        admin, member = self.admin(), self.client()
        target = dict(current_password=SECRET, username="tester", role="admin")
        self.post(admin, "member", operation="create", **target, **credentials("temporary"))
        login = dict(username="tester", password="temporary")
        self.assertTrue(self.post(member, "login", **login)["change_required"])
        self.post(member, "admin", 403)
        self.post(member, "login", **login, **credentials("permanent"))
        self.post(member, "admin")
        target["role"] = "viewer"
        self.post(admin, "member", operation="role", **target)
        self.post(member, "snapshot", 403)
        login["password"] = "permanent"
        self.post(member, "login", **login)
        self.post(member, "admin", 403)
        self.post(admin, "member", operation="ban", **target)
        self.post(member, "snapshot", 403)
        self.post(member, "login", 403, **login)
        self.post(admin, "member", operation="reinstate", **target)
        self.post(admin, "member", operation="reset", **target, **credentials("another1"))
        self.post(member, "login", 403, **login)
        self.post(admin, "member", operation="remove", **target)

    def test_archives_use_configured_backup_root_and_exact_save_order(self):
        source, lab = self.root / "source", self.root / "lab"
        generate(source)
        config = source / "conf.json"
        write_json(config, dict(json.loads(config.read_text()), fsm_data_dir="manager-data"))
        path = source / "servers/servers.json"
        catalog = json.loads(path.read_text())
        for server in catalog["servers"]:
            paths = server["paths"]
            paths.pop("backup_schedule_file")
            paths.pop("backups_dir")
            if server["id"] == "2":
                paths["backups_dir"] = ""
            backups = source / "manager-data/backups" / server["id"]
            backups.mkdir(parents=True)
            shutil.copyfile(source / paths["saves_dir"] / server["last_save"], backups / server["last_save"])
        write_json(path, catalog)
        saves = source / "servers/instances/1/saves"
        for name, delta in [("A.zip", 0), ("Z.zip", 2_000_000), ("B.zip", 2_000_000)]:
            if name != "A.zip":
                shutil.copyfile(saves / "A.zip", saves / name)
            stamp = 1_700_000_000_000_000_000 + delta
            os.utime(saves / name, ns=(stamp, stamp))
        self.invoke("import", "--source", source, "--destination", lab)
        self.a, self.b = self.invoke("dashboard", "import", lab, self.state)["instances"]
        self.start()
        for server, expected in [(self.a, "A.zip"), (self.b, "B.zip")]:
            guest = self.client()
            self.post(guest, "view", server=server)
            data = self.post(guest, "snapshot", server=server)["server"]
            self.assertEqual([item["name"] for item in data["backups"]], [expected])
            if server == self.a:
                self.assertEqual([item["name"] for item in data["saves"]], ["B.zip", "Z.zip", "A.zip"])
                self.assertEqual(data["saves"][0]["modified_subsec_nanos"], 2_000_000)

    def test_matching_discovery_only(self):
        source, lab, cache = self.root / "source", self.root / "lab", self.root / "cache"
        generate(source)
        binary = source / "servers/versions/2.1.28/bin/x64" / ("factorio" + SUFFIX)
        shutil.copy2(TARGET / "examples" / ("fake_discovery" + SUFFIX), binary)
        path = source / "servers/servers.json"
        catalog = json.loads(path.read_text())
        for server in catalog["servers"]:
            server["paths"]["factorio_binary"] = binary.relative_to(source).as_posix()
        write_json(path, catalog)
        self.invoke("import", "--source", source, "--destination", lab)
        for server in ["1", "2"]:
            info = self.invoke("discover", "--source", lab / "ready/snapshot", "--server", server,
                               "--cache", cache, "--trust-game")
        index = cache / info["slot"] / "current.json"
        data = json.loads(index.read_text())
        data["configuration"]["fingerprint"] = "obsolete"
        write_json(index, data)
        before = fingerprint(lab)
        result = self.invoke("dashboard", "import", lab, self.state, "--cache", cache)
        self.assertEqual(before, fingerprint(lab))
        self.a, self.b = result["instances"]
        self.start()
        self.assertEqual(self.post(self.admin(), "snapshot")["server"]["prototypes"], 1)
        self.assertIsNone(self.post(self.admin(self.b), "snapshot", server=self.b)["server"]["prototypes"])

    def test_requests(self):
        self.imported()
        guest, reviewer, second = self.client(), self.admin(), self.admin()
        self.post(guest, "view")
        self.post(guest, "request", 400, username="Owner", **credentials("abcdefgh"))
        req = dict(username="newadmin", **credentials("abcdefgh"))
        code = self.post(guest, "request", **req)["code"]
        self.assertRegex(code, "^[0-9]{6}$")
        self.post(guest, "request", 400, **req)
        self.post(guest, "admin", 403)
        queue = self.post(reviewer, "admin")["requests"]
        self.assertNotIn("code", queue[0])
        rid = queue[0]["id"]
        self.post(self.admin(self.b), "verify", 403, server=self.b, request=rid, code=code)
        self.race(lambda c: self.post(c, "verify", None, request=rid, code=code), [reviewer, second])
        decision = dict(request=rid, current_password=SECRET, decision="approve")
        self.post(reviewer, "decide", 403, **decision)
        self.post(reviewer, "decide", identity_confirmed=True, **decision)
        self.assertEqual(self.post(guest, "track")["status"], "approved")
        self.post(guest, "admin", 403)
        self.post(reviewer, "decide", 403, identity_confirmed=True, **decision)
        self.post(guest, "login", username="newadmin", password="abcdefgh")
        self.post(guest, "admin")

    def test_lockout_and_opposing_decisions(self):
        self.imported()
        reviewer, other = self.admin(), self.admin()
        for name in ["locked", "raced"]:
            guest = self.client()
            self.post(guest, "view")
            code = self.post(guest, "request", username=name, **credentials("abcdefgh"))["code"]
            rid = self.post(reviewer, "admin")["requests"][0]["id"]
            if name == "locked":
                wrong = f"{(int(code) + 1) % 1000000:06}"
                for client in [reviewer, other, reviewer]:
                    self.post(client, "verify", 403, request=rid, code=wrong)
                self.post(other, "verify", 403, request=rid, code=code)
                self.assertEqual(self.post(guest, "track")["status"], "locked")
            else:
                self.post(reviewer, "verify", request=rid, code=code)
                self.race(lambda pair: self.post(pair[0], "decide", None, decision=pair[1],
                          request=rid, current_password=SECRET, identity_confirmed=True),
                          [(reviewer, "approve"), (other, "decline")])
                self.assertIn(self.post(guest, "track")["status"], ["approved", "declined"])

    def test_server_navigation(self):
        self.imported()
        with sync_playwright() as runtime:
            for engine in (runtime.chromium, runtime.webkit):
                with self.subTest(engine=engine.name):
                    browser = engine.launch()
                    try:
                        dashboard_recovery.server_navigation(self, browser)
                    finally:
                        browser.close()

    def test_browser_shared_session(self):
        self.imported()
        self.post(self.admin(), "member", username="alternate", role="admin", operation="create",
                  current_password=SECRET, **credentials("temporary"))
        self.post(self.client(), "login", username="alternate", password="temporary",
                  **credentials(SECRET))
        with sync_playwright() as runtime:
            for engine in [runtime.chromium, runtime.webkit]:
                with self.subTest(engine=engine.name):
                    browser = engine.launch()
                    try:
                        dashboard_recovery.shared_session(self, browser)
                    finally:
                        browser.close()

    def test_public_session_id(self):
        self.imported()
        client = self.client()
        seen = set()
        for action in ["view", "view", "login", "login"]:
            fields = dict(username="owner", password=SECRET) if action == "login" else {}
            self.post(client, action, **fields)
            public_id = self.post(client, "snapshot")["session_id"]
            self.assertTrue(public_id and public_id not in seen)
            seen.add(public_id)
            self.assertEqual(self.post(client, "snapshot")["session_id"], public_id)
            self.assertFalse(public_id == client.cookies["refactored"])
            anonymous = self.client()
            anonymous.cookies.set("refactored", public_id)
            self.post(anonymous, "snapshot", 403)

    def test_session_replacement(self):
        self.imported()
        with sync_playwright() as runtime:
            for engine in [runtime.chromium, runtime.webkit]:
                browser = engine.launch()
                try:
                    for scenario in [dashboard_recovery.reconnect_switch,
                                     dashboard_recovery.replace_guest,
                                     dashboard_recovery.denied_status]:
                        with self.subTest(engine=engine.name, scenario=scenario.__name__):
                            with browser.new_context() as context:
                                context.set_default_timeout(10000)
                                scenario(self, context)
                finally:
                    browser.close()

    def test_browser_recovery(self):
        self.imported()
        with sync_playwright() as runtime:
            for engine, server in [(runtime.chromium, self.b), (runtime.webkit, self.a)]:
                browser = engine.launch()
                try:
                    for check in [dashboard_recovery.fallback, dashboard_recovery.retry]:
                        with self.subTest(engine=engine.name, scenario=check.__name__):
                            check(self, browser)
                    with self.subTest(engine=engine.name, scenario="policy"):
                        dashboard_recovery.policy(self, browser, server, otp)
                finally:
                    browser.close()

    def test_telemetry_expiry(self):
        telemetry.verify_expiry(self)

    def test_telemetry_delivery(self):
        telemetry.verify_expiry(self, delay=3800)

    def test_telemetry_refresh(self):
        telemetry.verify_refresh(self)

    def test_telemetry(self):
        telemetry.verify(self)

    def test_private_icons(self):
        import telemetry_icons
        telemetry_icons.verify(self)

    def test_release_preserves_private_icons(self):
        import telemetry_icons
        telemetry_icons.verify_release(self)

    def test_offline_commands_reject_invalid_icon_caches(self):
        self.imported()
        self.stop()
        cache = self.state / f"{self.a}.icons.json"
        cache.write_bytes(b'{"ids":')
        self.assert_offline_rejected()
        cache.unlink()
        outside = self.root / "outside"
        outside.mkdir()
        link_directory(cache, outside)
        self.assert_offline_rejected()

    def test_runtime_handoff(self):
        import telemetry_runtime
        telemetry_runtime.verify(self)

    def test_runtime_browser(self):
        import telemetry_runtime
        telemetry_runtime.verify_browser(self)

    def assert_offline_rejected(self):
        before = fingerprint(self.state)
        for command in ("check", "upgrade", "restore"):
            with self.subTest(command=command), tempfile.TemporaryDirectory(dir=self.root) as parent:
                target = Path(parent) / "candidate"
                args = [] if command == "check" else [target]
                self.invoke("dashboard", command, self.state, *args, expected=1)
                self.assertFalse(target.exists())
                self.assertEqual(fingerprint(self.state), before)

    def test_invalid_accounts_block_offline_publication(self):
        init = self.invoke("dashboard", "init", self.state)
        self.a, = init["instances"]
        self.start()
        self.post(self.client(), "setup", username="owner", setup_key=init["setup_key"],
                  **credentials(SECRET))
        self.stop()
        with closing(sqlite3.connect(self.state / "manager.sqlite")) as db:
            profile = json.loads(db.execute("SELECT profile FROM instances").fetchone()[0])
            owner = profile["accounts"]["owner"]
            cases = {
                "corrupt password": dict(hash="invalid"),
                "truncated Argon2": dict(hash=owner["hash"][:-4]),
                "unsupported role": dict(role="operator"),
                "no administrator": dict(role="viewer"),
                "banned owner": dict(banned=True),
                "temporary owner": dict(temporary=True),
            }
            changes = {label: dict(accounts={"owner": dict(owner, **patch)})
                       for label, patch in cases.items()}
            changes.update({
                "noncanonical username": dict(accounts={" Owner ": owner}),
                "setup alongside owner": dict(setup="invalid"),
                "empty account set": dict(accounts={}),
                "bad viewer credential": dict(policy=dict(profile["policy"], viewer="invalid")),
                "invalid second account": dict(accounts={"owner": owner,
                    "other": dict(owner, role="viewer", hash="$2b$04$" + "!" * 53)}),
            })
            for label, update in changes.items():
                with self.subTest(label=label):
                    with db:
                        db.execute("UPDATE instances SET profile=?", (json.dumps(dict(profile, **update)),))
                    self.assert_offline_rejected()

    def test_offline_commands_preserve_wal_and_read_commits(self):
        self.imported()
        self.stop()
        original = self.state
        # Freeze the database before the last writer checkpoints its committed change.
        with closing(sqlite3.connect(original / "manager.sqlite")) as db:
            self.assertEqual(db.execute("PRAGMA journal_mode=WAL").fetchone()[0], "wal")
            db.execute("PRAGMA wal_autocheckpoint=0")
            db.execute("INSERT INTO audit VALUES (1, ?, '', 'wal-marker', 200, '{}')", (self.a,))
            db.commit()
            self.state = self.root / "frozen"
            shutil.copytree(original, self.state)
        self.assertGreater((self.state / "manager.sqlite-wal").stat().st_size, 32)
        before = fingerprint(self.state)
        for command in ("check", "upgrade", "restore"):
            with self.subTest(command=command):
                target = self.root / command
                args = [] if command == "check" else [target]
                result = self.invoke("dashboard", command, self.state, *args)
                self.assertEqual(result["integrity"], "ok")
                self.assertEqual(fingerprint(self.state), before)
                if args:
                    with closing(sqlite3.connect(target / "manager.sqlite")) as db:
                        count, = db.execute("SELECT count(*) FROM audit WHERE action='wal-marker'").fetchone()
                        self.assertEqual(count, 1)
        # Validation must also see an invalid record committed solely in the WAL.
        with closing(sqlite3.connect(original / "manager.sqlite")) as db:
            db.execute("UPDATE instances SET profile='{}'")
            db.commit()
            self.state = self.root / "bad-wal"
            shutil.copytree(original, self.state)
        self.assert_offline_rejected()

    def test_delayed_diagnostics_cannot_replace_users(self):
        self.imported()
        with sync_playwright() as runtime:
            for engine in (runtime.chromium, runtime.webkit):
                with self.subTest(engine=engine.name):
                    browser = engine.launch()
                    try:
                        dashboard_recovery.delayed_diagnostics(self, browser)
                    finally:
                        browser.close()

    def test_upgrade_checks_enrolled_authenticator(self):
        self.imported()
        client = self.admin()
        self.post(client, "policy", current_password=SECRET, two_factor=True)
        auth = dict(username="owner", password=SECRET)
        challenge = self.post(client, "login", **auth)
        self.post(client, "login", otp=otp(challenge["enroll"]), challenge=challenge["challenge"], **auth)
        self.stop()
        copied = self.root / "copy"
        self.invoke("dashboard", "upgrade", self.state, copied)
        (copied / "manager.key").write_bytes(os.urandom(32))
        self.invoke("dashboard", "check", copied, expected=1)
        self.invoke("dashboard", "restore", copied, self.root / "broken", expected=1)
        self.assertFalse((self.root / "broken").exists())

    def test_language_access_diagnostics_and_upgrade(self):
        self.imported()
        owner, guest = self.admin(), self.client()
        public = self.base + "/api/locales/"
        template = guest.get(public + "template", timeout=10).json()
        self.assertEqual({x["code"] for x in guest.get(public + "list", timeout=10).json()},
                         {"en", "ru", "zh"})
        self.assertEqual(guest.get(public + "en", timeout=10).json(), template)
        self.post(guest, "diagnostics", 403)
        self.post(guest, "view")
        self.post(guest, "diagnostics", 403)
        template.update(_lang_name="Français", refactored={"dashboard": "Accueil"})
        upload = dict(current_password=SECRET, code="fr", dictionary=template)
        self.post(guest, "locale", 403, **upload)
        self.post(owner, "locale", 403, **dict(upload, current_password="wrong"))
        for invalid in ["en", "../fr", "xx//", "f", "fr.", "zh"]:
            self.post(owner, "locale", 400, **dict(upload, code=invalid))
        for invalid in [{}, {"_lang_name": "Invalid", "key": []},
                        {"_lang_name": "Invalid", "refactored": {"logout": 1}}]:
            self.post(owner, "locale", 400, **dict(upload, dictionary=invalid))
        self.assertEqual(self.post(owner, "locale", None, **dict(upload, dictionary="x" * 100000)), 413)
        self.post(owner, "locale", **upload)
        self.assertEqual(self.post(guest, "language", code="fr"), template)
        self.assertEqual(guest.get(public + "fr", timeout=10).status_code, 404)
        self.post(self.admin(self.b), "language", 404, server=self.b, code="fr")
        report = self.post(owner, "diagnostics")
        self.assertNotIn("owner", json.dumps(report))
        self.assertIn("locale", [event["action"] for event in report["events"]])
        new = self.root / "upgraded state"
        self.invoke("dashboard", "upgrade", self.state, new, expected=1)
        self.assertFalse(new.exists())
        self.stop()
        old = self.state
        before = fingerprint(old)
        for target in (old, old / "nested", self.feed):
            self.invoke("dashboard", "upgrade", old, target, expected=1)
        self.invoke("dashboard", "upgrade", old, new)
        self.assertEqual(self.invoke("dashboard", "check", new)["instances"], 2)
        self.assertEqual(fingerprint(old), before)
        self.state = self.root / "restored"
        self.invoke("dashboard", "restore", new, self.state)
        self.start()
        self.assertEqual(self.post(self.admin(), "language", code="fr"), template)
        self.stop()
        with closing(sqlite3.connect(new / "manager.sqlite")) as db:
            db.execute("PRAGMA user_version=300")
        self.invoke("dashboard", "upgrade", new, self.root / "bad", expected=1)
        self.assertFalse((self.root / "bad").exists())

    def test_embedded_browser(self):
        self.imported()
        admin = self.admin()
        with sync_playwright() as runtime:
            for engine, width in [(runtime.chromium, 390), (runtime.webkit, 1160)]:
                with self.subTest(engine=engine.name):
                    browser = engine.launch()
                    try:
                        self.browser_flow(browser, width, admin)
                    finally:
                        browser.close()

    def browser_flow(self, browser, width, admin):
        page = browser.new_page(viewport={"width": width, "height": 850})
        page.set_default_timeout(12000)
        errors, events = [], []
        page.on("pageerror", lambda error: errors.append(str(error)))
        page.on("websocket", lambda ws: ws.on("framereceived", lambda event: events.append(event)))
        if width == 390:
            page.route("**/api/v1/servers", lambda route: route.fulfill(status=503), times=1)
        page.goto(self.base + "/play")
        button = lambda label: page.get_by_role("button", name=label, exact=True)
        fit = lambda: self.assertTrue(page.evaluate("document.documentElement.scrollWidth <= innerWidth"))
        if width == 390:
            page.get_by_text("Server list unavailable", exact=False).wait_for()
        button("Open viewer").click()
        button("Request admin access").wait_for()
        fit()
        self.assertEqual(button("Users & access").count(), 0)
        self.assertEqual(button("Maintenance").count(), 0)
        button("Settings").click()
        button("Help").click()
        page.get_by_text("Using the dashboard", exact=True).wait_for()
        fit()
        button("Dashboard").click()
        page.get_by_role("link", name="Saves & Backups").click()
        page.get_by_role("heading", name="Saves & Backups", exact=True).wait_for()
        page.locator("li").filter(has_text="A.zip").wait_for()
        search = page.get_by_label("Search archives")
        search.fill("missing")
        page.get_by_text("No matches", exact=True).wait_for()
        search.fill("a.ZIP")
        page.locator(".inspector").filter(has_text="A.zip").wait_for()
        fit()
        page.get_by_label("Server", exact=True).select_option(self.b)
        with page.expect_response(f"**/{self.b}/snapshot") as snapshot:
            button("Open viewer").click()
        session_id = snapshot.value.json()["session_id"]
        self.assertEqual(page.url, f"{self.base}/play#server/{self.b}/saves")
        page.locator("li").filter(has_text="B.zip").wait_for()
        page.get_by_role("link", name="Overview").click()
        frame = dict(schema=1, instance=self.b, generation=width, sequence=1, source="go-preview",
                     observed_at=int(time.time()), state="running", players=7, private=SECRET)
        (self.feed / f"{self.b}.json").write_text(json.dumps(frame))
        page.get_by_text("running", exact=True).wait_for()
        page.get_by_text("stale", exact=True).wait_for()
        frames = [json.loads(event) for event in events]
        ids = {frame["session_id"] for frame in frames if frame["instance"] == self.b}
        self.assertEqual(ids, {session_id})
        self.assertNotIn(SECRET, str(events))
        self.assertNotIn(SECRET, page.content())
        self.assertEqual(page.evaluate("document.cookie"), "")
        button("Sign out").click()
        page.get_by_label("Server", exact=True).select_option(self.a)
        page.locator('input[name="username"]').fill("owner")
        page.locator('input[name="password"]').fill(SECRET)
        button("Sign in").click()
        button("Settings").click()
        button("Maintenance").click()
        page.get_by_text("Recent actions", exact=True).wait_for()
        review = page.locator("section").filter(has_text="Recovery review")
        self.assertIn("A.zip", review.inner_text())
        self.assertNotIn("B.zip", review.inner_text())
        code = "fr" if width == 390 else "de"
        dictionary = {"_lang_name": code, "refactored": {"dashboard": "Start here"}}
        page.get_by_label("Language JSON").set_input_files(dict(
            name=code + ".json", mimeType="application/json", buffer=json.dumps(dictionary).encode()))
        page.get_by_label("Your password", exact=True).fill(SECRET)
        button("Upload language").click()
        page.get_by_text("Language saved.", exact=False).wait_for()
        page.get_by_label("Language", exact=True).select_option(code)
        button("Start here").wait_for()
        fit()
        page.get_by_label("Language", exact=True).select_option("en")
        button("Users & access").click()
        button("Save access policy").wait_for()
        fit()
        self.approve_in_browser(browser, page, width)
        self.post(admin, "policy", current_password=SECRET, mode="private")
        button("Sign in").wait_for()
        self.assertEqual(button("Save access policy").count(), 0)
        self.assertFalse(errors, errors)
        admin.cookies.clear()
        self.post(admin, "login", username="owner", password=SECRET)

    def approve_in_browser(self, browser, admin, width):
        guest = browser.new_page()
        guest.set_default_timeout(12000)
        guest.goto(self.base + "/servers")
        guest.get_by_role("button", name="Open viewer").click()
        guest.get_by_role("button", name="Request admin access").click()
        guest.locator('[name="username"]').fill(f"applicant-{width}")
        for field in ["new_password", "confirm"]:
            guest.locator(f'[name="{field}"]').fill(SECRET)
        guest.get_by_role("button", name="Send request").click()
        code = guest.locator("code").inner_text()
        admin.get_by_role("button", name="Refresh users and requests").click()
        admin.locator('input[name="code"]').fill(code)
        admin.get_by_role("button", name="Verify code").click()
        form = admin.locator('form:has(select[name="decision"])')
        form.locator("select").select_option("approve")
        form.locator('[name="identity_confirmed"]').check()
        form.locator('[name="current_password"]').fill(SECRET)
        form.get_by_role("button", name="Submit decision").click()
        form.wait_for(state="detached", timeout=12000)
        guest.get_by_role("button", name="Check status").click()
        guest.get_by_text("approved", exact=True).wait_for()
        self.assertEqual(guest.get_by_role("button", name="Users & access").count(), 0)
        guest.close()


if __name__ == "__main__":
    unittest.main(verbosity=2)
