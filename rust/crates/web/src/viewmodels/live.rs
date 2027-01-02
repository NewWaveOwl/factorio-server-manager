mod directory;
mod discovery;
use super::navigation::Page;
pub mod generator;
pub mod pack;
mod trend;
use crate::services::backend;
use gloo_timers::future::TimeoutFuture;
use leptos::{
    prelude::*,
    task::{spawn_local, spawn_local_scoped_with_cancellation},
};
use serde_json::{Value, json};
use trend::Trend;

// Runtime player totals share the report's lifetime. A separate process
// feed may supply its own count even when the game exporter is unavailable.
fn clear_telemetry(status: &mut Value) {
    if status["ups_source"] == "telemetry" {
        status["ups"] = Value::Null;
    }
    status["telemetry"] = Value::Null;
    if status["players_source"] == "telemetry" {
        status["players"] = Value::Null;
        status["players_source"] = Value::Null;
    }
}

fn clear_process(status: &mut Value) {
    for k in [
        "cpu_percent",
        "memory_mib",
        "players",
        "players_source",
        "uptime_seconds",
    ] {
        status[k] = Value::Null;
    }
}

fn client_ms() -> u64 {
    window().performance().expect("Performance API").now() as u64
}

fn lifetime(sampled: u64, remaining: u64, now: u64) -> u32 {
    if remaining > 6000 {
        return 0;
    }
    remaining.saturating_sub(now.saturating_sub(sampled)) as u32
}

#[derive(Clone, Copy, Default, PartialEq)]
pub enum Screen {
    #[default]
    Dashboard,
    Users,
    Maintenance,
    ManageServer,
    MapDesigner,
    NewServer,
    SwitchWorld,
    Help,
    Request,
    Password,
}

#[derive(Clone, Copy, Default, PartialEq)]
pub enum Refresh {
    #[default]
    Idle,
    Fetching,
    Retrying,
}

// Keep dynamic data separate so switching languages can re-render a completed job.
#[derive(Clone)]
pub enum Notice {
    Text(&'static str),
    Created { name: String, seed: Option<u64> },
}

impl From<&'static str> for Notice {
    fn from(key: &'static str) -> Self {
        Self::Text(key)
    }
}

impl Notice {
    pub fn is_empty(&self) -> bool {
        matches!(self, Self::Text(""))
    }
}

#[derive(Clone, Copy)]
pub struct LiveVm {
    pub viewer_only: bool,
    pub list: RwSignal<Value>,
    pub instance: RwSignal<String>,
    pub snapshot: RwSignal<Value>,
    pub status: RwSignal<Value>,
    pub trend: RwSignal<Trend>,
    pub map_catalog: RwSignal<Value>,
    pub pack: RwSignal<Value>,
    pub startup: RwSignal<Value>,
    pub panel: RwSignal<Value>,
    pub screen: RwSignal<Screen>,
    pub notice: RwSignal<Notice>,
    pub refresh: RwSignal<Refresh>,
    pub busy: RwSignal<bool>,
    pub discovery: RwSignal<Option<u64>>,
    pub creating_world: RwSignal<bool>,
    pub removed: RwSignal<Value>,
    pub just_created: RwSignal<bool>,
    pub challenge: RwSignal<Value>,
    pub language: RwSignal<String>,
    pub monitor: RwSignal<String>,
    epoch: RwSignal<u64>,
    clock_offset: RwSignal<Option<u64>>,
    last_reading: RwSignal<Option<(u64, u64)>>,
    subscription: RwSignal<Option<(String, u64)>>,
}

impl LiveVm {
    pub fn new() -> Self {
        let vm = Self {
            viewer_only: document()
                .document_element()
                .is_some_and(|root| root.has_attribute("data-vpn-viewer")),
            list: RwSignal::new(Value::Null),
            instance: RwSignal::new(String::new()),
            snapshot: RwSignal::new(Value::Null),
            status: RwSignal::new(Value::Null),
            trend: RwSignal::new(Trend::default()),
            map_catalog: RwSignal::new(Value::Null),
            pack: RwSignal::new(Value::Null),
            startup: RwSignal::new(Value::Null),
            panel: RwSignal::new(Value::Null),
            screen: RwSignal::new(Screen::Dashboard),
            notice: RwSignal::new("".into()),
            refresh: RwSignal::new(Refresh::Idle),
            busy: RwSignal::new(false),
            discovery: RwSignal::new(None),
            creating_world: RwSignal::new(false),
            removed: RwSignal::new(Value::Null),
            just_created: RwSignal::new(false),
            challenge: RwSignal::new(Value::Null),
            language: RwSignal::new(crate::i18n::preferred()),
            monitor: RwSignal::new(String::new()),
            epoch: RwSignal::new(0),
            clock_offset: RwSignal::new(None),
            last_reading: RwSignal::new(None),
            subscription: RwSignal::new(None),
        };
        Effect::new(move |_| {
            if let Some((id, generation)) = vm.subscription.get() {
                spawn_local_scoped_with_cancellation(
                    async move { vm.listen(id, generation).await },
                );
            }
        });
        vm.observe_server();
        vm
    }

    fn current(self, epoch: u64) -> bool {
        self.epoch.try_get_untracked() == Some(epoch)
    }

    fn clear(self) {
        self.epoch.update(|n| *n += 1);
        self.subscription.set(None);
        self.refresh.set(Refresh::Idle);
        self.snapshot.set(Value::Null);
        self.clock_offset.set(None);
        self.last_reading.set(None);
        self.trend.set(Trend::default());
        self.status.set(Value::Null);
        self.challenge.set(Value::Null);
        self.monitor.set(String::new());
        if !self
            .language
            .with_untracked(|code| crate::i18n::builtin(code))
        {
            self.language.set(crate::i18n::preferred());
        }
        self.creating_world.set(false);
        self.discovery.set(None);
        self.busy.set(false);
        self.show(Screen::Dashboard);
    }

    pub fn show(self, screen: Screen) {
        if self.busy.get_untracked() {
            return;
        }
        self.notice.set("".into());
        self.panel.set(Value::Null);
        self.map_catalog.set(Value::Null);
        self.pack.set(Value::Null);
        self.startup.set(Value::Null);
        self.screen.set(screen);
    }

    fn accept(self, id: &str, mut value: Value, started: u64) -> bool {
        if value["schema"] != 1
            || value["instance"] != id
            || value["session_id"].as_str().is_none_or(str::is_empty)
            || !value["user"].is_string()
            || !matches!(value["role"].as_str(), Some("admin" | "owner" | "viewer"))
            || (self.viewer_only && value["role"] != "viewer")
            || !value["server"].is_object()
            || !value["status"].is_object()
        {
            return false;
        }
        // Another tab can replace the shared cookie. Retire the previous
        // identity and its outstanding requests before publishing the new one.
        let changed = self.snapshot.with_untracked(|old| {
            !old.is_null()
                && (old["session_id"] != value["session_id"]
                    || old["user"] != value["user"]
                    || old["role"] != value["role"])
        });
        if changed {
            self.clear();
        }
        // The snapshot was sampled after the request started. This bounds
        // server time from above without trusting the browser's wall clock.
        // Keep the tightest bound so a slow refresh cannot shorten later readings.
        if let Some(sampled) = value["status"]["sampled_ms"].as_u64() {
            let bound = sampled.saturating_sub(started);
            self.clock_offset
                .update(|old| *old = Some(old.map_or(bound, |v| v.min(bound))));
        }
        self.publish_status(value["status"].take());
        if self.snapshot.with_untracked(|previous| previous != &value) {
            self.snapshot.set(value);
        }
        if self.subscription.with_untracked(Option::is_none) {
            self.challenge.set(Value::Null);
            self.subscription
                .set(Some((id.to_owned(), self.epoch.get_untracked())));
        }
        true
    }

    fn publish_status(self, mut status: Value) {
        // A delayed HTTP response may predate the socket's latest status,
        // including when the earlier snapshot had no telemetry at all.
        let sampled = status["sampled_ms"].as_u64();
        if sampled < self.status.with_untracked(|s| s["sampled_ms"].as_u64()) {
            return;
        }
        let report = &status["telemetry"];
        if !report.is_null() {
            let key = report["generation"]
                .as_u64()
                .zip(report["sequence"].as_u64());
            if key.is_some() && key < self.last_reading.get_untracked() {
                return;
            }
            if !self.track_reading(key, sampled, report["remaining_ms"].as_u64()) {
                clear_telemetry(&mut status);
            }
        }
        if status["source"] == "host"
            && status["state"] == "running"
            && let (Some(at), Some(offset)) = (sampled, self.clock_offset.get_untracked())
        {
            let now = client_ms().saturating_add(offset);
            // Process metrics can predate the status heartbeat, which also
            // has a deadline in case a delayed socket keeps delivering old data.
            let metrics = lifetime(
                at,
                status["process_remaining_ms"].as_u64().unwrap_or(0),
                now,
            );
            let heartbeat = lifetime(at, 6000, now);
            if metrics == 0 {
                clear_process(&mut status);
            } else if metrics < heartbeat {
                self.expire_host(at, metrics, false);
            }
            if heartbeat == 0 {
                status["state"] = "stale".into();
            } else {
                self.expire_host(at, heartbeat, true);
            }
        }
        self.trend.update(|trend| trend.record(&status));
        self.status.set(status);
    }

    fn expire_host(self, sampled: u64, ms: u32, heartbeat: bool) {
        let epoch = self.epoch.get_untracked();
        spawn_local(async move {
            TimeoutFuture::new(ms).await;
            if self.current(epoch)
                && self.status.with_untracked(|s| {
                    s["sampled_ms"] == sampled && s["state"] == "running" && s["source"] == "host"
                })
            {
                self.status.update(|s| {
                    clear_process(s);
                    if heartbeat {
                        s["state"] = "stale".into();
                    }
                });
                if heartbeat {
                    self.trend.set(Trend::default());
                }
            }
        });
    }

    // Only the first delivery can arm a timer. Old sessions and heartbeats
    // must never extend the lifetime of private positions.
    fn track_reading(
        self,
        key: Option<(u64, u64)>,
        sampled: Option<u64>,
        remaining: Option<u64>,
    ) -> bool {
        let (Some(key), Some(sampled), Some(remaining), Some(offset)) =
            (key, sampled, remaining, self.clock_offset.get_untracked())
        else {
            return false;
        };
        let ms = lifetime(sampled, remaining, client_ms().saturating_add(offset));
        if ms == 0 {
            return false;
        }
        if self.last_reading.get_untracked() == Some(key) {
            return self.status.with_untracked(|s| !s["telemetry"].is_null());
        }
        let epoch = self.epoch.get_untracked();
        self.last_reading.set(Some(key));
        spawn_local(async move {
            TimeoutFuture::new(ms).await;
            if self.current(epoch) && self.last_reading.get_untracked() == Some(key) {
                self.status.update(clear_telemetry);
            }
        });
        true
    }

    async fn listen(self, id: String, epoch: u64) {
        while self.current(epoch) {
            backend::stream(&id, |session_id, status, trusted| {
                if !self.current(epoch) {
                    return false;
                }
                // The handshake may have used a cookie issued after the last
                // snapshot. Clear private state even if the next read fails.
                if self
                    .snapshot
                    .with_untracked(|s| s["session_id"] != session_id)
                {
                    self.clear();
                    self.refresh_now();
                    return false;
                }
                // A viewer may retain read access when HTTP admin is disabled.
                // Reuse reconnect recovery to refresh both links and snapshot.
                if self.viewer_only
                    && trusted.is_some_and(|allowed| allowed != self.trusted_link(&id))
                {
                    return false;
                }
                self.publish_status(status);
                true
            })
            .await;
            if !self.current(epoch) {
                return;
            }
            self.trend.set(Trend::default());
            self.status.update(|status| {
                status["state"] = json!("stale");
                if status["source"] == "host" {
                    clear_process(status);
                    status["ups"] = Value::Null;
                }
                status["saved_report"] = Value::Null;
                clear_telemetry(status);
            });
            self.reload(&id, epoch).await;
            // A manual retry may already own the snapshot request.
            loop {
                TimeoutFuture::new(1000).await;
                if !self.current(epoch) || self.refresh.get_untracked() == Refresh::Idle {
                    break;
                }
            }
        }
    }

    pub fn refresh_now(self) {
        if !self.selected_server() {
            return;
        }
        let epoch = self.epoch.get_untracked();
        let id = self.instance.get_untracked();
        spawn_local(async move { self.reload(&id, epoch).await });
    }

    // Manual and stream recovery share one in-flight read, including its retry delay.
    async fn reload(self, id: &str, epoch: u64) {
        if !self.current(epoch) || self.refresh.get_untracked() != Refresh::Idle {
            return;
        }
        self.refresh.set(Refresh::Fetching);
        while self.current(epoch) {
            // Initial viewer admission already checked the directory. Manual
            // refresh and stream recovery must revalidate the sharing links.
            if self.viewer_only
                && !self.snapshot.with_untracked(Value::is_null)
                && !self.read_directory(epoch).await
            {
                return;
            }
            let started = client_ms();
            let result = backend::call(id, "snapshot", &json!({})).await;
            if !self.current(epoch) {
                return;
            }
            match result {
                Ok(value) => {
                    if !self.accept(id, value, started) {
                        self.denied();
                        return;
                    }
                    break;
                }
                Err(401 | 403) => {
                    self.denied();
                    return;
                }
                Err(0 | 408 | 409 | 429 | 500..=599) => {
                    self.refresh.set(Refresh::Retrying);
                    TimeoutFuture::new(5000).await;
                }
                Err(_) => {
                    self.notice.set("Unable to refresh this server.".into());
                    break;
                }
            }
        }
        if self.current(epoch) {
            self.refresh.set(Refresh::Idle)
        }
    }

    async fn update_policy(self, id: &str, epoch: u64) {
        let Ok(data) = backend::call("", "servers", &Value::Null).await else {
            return;
        };
        if !self.current(epoch) || data["schema"] != 1 {
            return;
        }
        let Some(servers) = data["servers"].as_array() else {
            return;
        };
        if !servers.iter().any(|s| s["id"] == id) {
            self.denied();
        } else if self.list.with_untracked(|old| old != &data) {
            self.list.set(data);
        }
    }

    fn denied(self) {
        self.clear();
        if backend::trusted_vpn() {
            self.list.set(Value::Null);
        }
        if self.viewer_only {
            self.list.set(Value::Null);
            self.notice
                .set("Viewer access ended. Checking network permissions…".into());
            self.directory();
            return;
        }
        self.notice.set("Access ended. Sign in again.".into());
        self.directory();
    }

    pub fn upload_language(self, file: web_sys::File, password: String) {
        let name = file.name();
        let Some(code) = name
            .strip_suffix(".json")
            .filter(|_| file.size() <= 65536.0)
        else {
            self.notice
                .set("Choose a language JSON file up to 64 KiB.".into());
            return;
        };
        let code = code.to_ascii_lowercase();
        let epoch = self.epoch.get_untracked();
        self.busy.set(true);
        spawn_local(async move {
            let data = wasm_bindgen_futures::JsFuture::from(file.text())
                .await
                .ok()
                .and_then(|v| v.as_string())
                .and_then(|s| serde_json::from_str::<Value>(&s).ok());
            if !self.current(epoch) {
                return;
            }
            self.busy.set(false);
            if let Some(dictionary) = data {
                self.submit(
                    "locale",
                    json!({"code":code,"dictionary":dictionary,"current_password":password}),
                );
            } else {
                self.notice.set("Could not read a JSON dictionary.".into());
            }
        });
    }

    pub fn world(self, operation: &str, mut input: Value) {
        if self.screen.get_untracked() == Screen::NewServer
            && self.pack.with_untracked(Value::is_object)
        {
            input["pack"] = self.pack.get_untracked();
            if self
                .startup
                .with_untracked(|v| v.as_object().is_some_and(|m| !m.is_empty()))
            {
                input["startup"] = self.startup.get_untracked();
                if operation == "discover" {
                    input["review_startup"] = true.into();
                }
            }
        }
        input["operation"] = operation.into();
        input["new_server"] = (self.screen.get_untracked() == Screen::NewServer).into();
        input["session_id"] = self.snapshot.with_untracked(|s| s["session_id"].clone());
        input["revision"] = self.status.with_untracked(|s| s["revision"].clone());
        self.submit("world", input);
    }

    pub fn design(self, new_server: bool) {
        self.design_with(new_server, Value::Null);
    }

    pub fn design_with(self, new_server: bool, pack: Value) {
        if self.busy.get_untracked() {
            return;
        }
        self.show(if new_server {
            Screen::NewServer
        } else {
            Screen::MapDesigner
        });
        self.pack.set(pack);
    }

    fn world_result(self, value: Value) {
        if value["deleted_server"] == true {
            self.clear();
            self.removed.set(value);
            self.directory();
            return;
        }
        if value["review_server"].is_string() {
            self.panel.set(value);
            return;
        }
        if value["cancelled"] == true {
            self.panel.set(Value::Null);
            return;
        }
        if value["deleted"].is_u64() {
            self.notice.set(
                if value["deleted"] == value["requested"] {
                    "Selected archives deleted."
                } else {
                    "Some archives could not be deleted. Check the refreshed list."
                }
                .into(),
            );
            self.refresh_now();
            return;
        }
        if value["disabled"].is_array() || value["restored"] == true {
            self.show(Screen::Dashboard);
            self.notice
                .set("Save backed up and mod list updated. Press Start when ready.".into());
            self.refresh_now();
            return;
        }
        if value["retry_port"] == true {
            self.notice.set("Game port already in use. Go back and choose another port. Your preview is still available.".into());
            return;
        }
        if value["created_server"] == true {
            self.select(value["instance"].as_str().unwrap_or_default().to_owned());
            // Creation succeeded even if the new private server is absent
            // from this peer's directory. Wait for admission before offering login.
            self.just_created.set(true);
            return;
        }
        if value["incompatible_startup"].is_array() {
            self.map_catalog.set(Value::Null);
            self.panel.set(value);
            return;
        }
        if value["exchange"].is_string() {
            self.panel
                .update(|p| p["exported"] = value["exchange"].clone());
        } else if value["catalog"].is_object() {
            self.map_catalog.set(value["catalog"].clone());
        } else if value["preview"].is_string() {
            self.panel.set(value);
        } else {
            self.show(Screen::Dashboard);
            let _ = window()
                .location()
                .set_hash(&Page::Saves.server_href(&self.instance.get_untracked()));
            let message = if let Some(name) = value["created"].as_str() {
                Notice::Created {
                    name: name.to_owned(),
                    seed: value["seed"].as_u64(),
                }
            } else {
                "Backup verified. World selected. Press Start when ready.".into()
            };
            self.notice.set(message);
        }
        self.refresh_now();
    }

    pub fn submit(self, action: &'static str, mut data: Value) {
        if self.viewer_only || self.busy.get_untracked() || !self.selected_server() {
            return;
        }
        let id = self.instance.get_untracked();
        let epoch = self.epoch.get_untracked();
        let screen = self.screen.get_untracked();
        if action == "login" {
            data["challenge"] = self.challenge.get_untracked()["challenge"].clone()
        }
        self.creating_world
            .set(action == "world" && data["operation"] == "create");
        self.busy.set(true);
        let discover = action == "world" && data["operation"] == "discover";
        if discover {
            self.discovery.set(Some(client_ms()));
        }
        self.notice.set("".into());
        spawn_local(async move {
            let mut started = client_ms();
            let mut response = if discover {
                self.discover(&id, epoch, &mut data).await
            } else {
                backend::call(&id, action, &data).await
            };
            if !self.current(epoch) {
                return;
            }
            if let Ok(value) = &response {
                if value["signed_in"] == true {
                    started = client_ms();
                    response = backend::call(&id, "snapshot", &json!({})).await;
                } else if matches!(action, "member" | "verify" | "decide") {
                    response = backend::call(&id, "admin", &json!({})).await;
                }
            }
            // A different browser may have changed this server's sign-in policy.
            if (action == "login" && response.as_ref().is_ok_and(|v| v["server"].is_null()))
                || (matches!(action, "login" | "view" | "setup") && matches!(response, Err(403)))
            {
                self.update_policy(&id, epoch).await;
            }
            if !self.current(epoch) {
                return;
            }
            // Finishing a world job rotates the revision. The next automatic
            // preview must not reuse the revision from the preceding job.
            if action == "world"
                && (response.as_ref().is_ok_and(|v| v["retry_port"] == true)
                    || matches!(
                        data["operation"].as_str(),
                        Some("preview" | "validate" | "discover" | "export")
                    ))
            {
                let sampled = client_ms();
                let snapshot = backend::call(&id, "snapshot", &json!({})).await;
                if !self.current(epoch) {
                    return;
                }
                if let Ok(snapshot) = snapshot
                    && !self.accept(&id, snapshot, sampled)
                {
                    self.denied();
                    return;
                }
                if !self.current(epoch) {
                    return;
                }
            }
            self.creating_world.set(false);
            self.discovery.set(None);
            self.busy.set(false);
            // The session epoch scopes requests to an identity. Within that
            // identity, only the initiating screen owns its panel response.
            if self.screen.get_untracked() != screen {
                return;
            }
            match response {
                Ok(value)
                    if value["sign_in_again"] == true
                        || action == "setup"
                        || action == "logout" =>
                {
                    self.clear();
                    self.directory();
                    self.notice
                        .set("Session closed. Sign in to continue.".into());
                }
                Ok(value) if !value["server"].is_null() => {
                    if !self.accept(&id, value, started) {
                        self.denied()
                    }
                }
                Ok(value) if action == "login" => {
                    if value["otp_required"] == true {
                        if self.challenge.with_untracked(|c| c["enroll"].is_null()) {
                            self.challenge.set(value);
                        }
                        self.notice
                            .set("Enter the current authenticator code.".into());
                    } else {
                        self.challenge.set(value);
                    }
                }
                Ok(value) if action == "world" => self.world_result(value),
                Err(_) if action=="world" && matches!(data["operation"].as_str(),Some("review-server"|"delete-server"))=>{
                    self.panel.set(Value::Null);
                    self.notice.set("Cannot confirm server removal. Refresh and review the stopped server again.".into());
                    self.refresh_now();
                }
                Err(_) if action == "world" && matches!(data["operation"].as_str(), Some("delete-saves" | "delete-backups")) => {
                    self.notice.set("Deletion could not be confirmed. Check the refreshed list and game status before retrying.".into());
                    self.refresh_now();
                }
                Err(status) if action == "world" => {
                    let settings_error = status == 400
                        && data["operation"] == "create"
                        && data["new_server"] == true;
                    if data["operation"] != "switch" && data["operation"]!="export" && !settings_error {
                        self.panel.set(Value::Null);
                    }
                    if status == 409 && matches!(data["operation"].as_str(),Some("preview"|"validate"|"create"|"export")) {
                        self.panel.set(json!({"refresh_catalog":true}));
                        self.map_catalog.set(Value::Null);
                    }
                    self.notice.set(match status{
                        409 if matches!(data["operation"].as_str(), Some("disable-mods" | "restore-mods"))=>"Save and stop the game, then reload Mods and review the current selection again.",
                        400 if matches!(data["operation"].as_str(), Some("disable-mods" | "restore-mods"))=>"Could not verify the backup, selected mods or save. Check dependencies and the game log.",
                        400 if data["operation"]=="regenerate"=>"Check the new name and whether Factorio can read the active save's map settings.",
                        409 if data["operation"]=="regenerate"=>"Check the current save, choose an unused name and retry once the game is running or stopped.",
                        409 if discover=>"The game or mod selection changed. Retry discovery with your current selection.",
                        400 if discover=>"Factorio could not load these settings. Check the selected mods, DLC and startup settings.",
                        0 if discover=>"Lost contact while reading map settings. Wait for the server to finish, then retry.",
                        409=>"Check the current name, port and map settings before trying again.",
                        403=>"Only administrators can manage worlds. Check your session.",
                        400=>"Check the world settings, memory limit, name, passwords and game installation.",
                        413=>"Too many custom control settings for one request.",
                        _=>"Game job could not be confirmed. Check the server and save lists before retrying.",
                    }.into());
                    self.refresh_now();
                }
                Ok(_) if action == "control" => self.refresh_now(),
                Err(409) if action == "control" && data["operation"] == "retry" => {
                    self.notice
                        .set("Connection retry declined. Check the current game status.".into());
                    self.refresh_now();
                }
                Ok(_) if action == "locale" => {
                    self.notice
                        .set("Language saved. Choose it in the language menu.".into());
                    self.refresh_now();
                }
                Ok(value) => self.panel.set(value),
                Err(401 | 403) if action == "track" => {
                    self.show(Screen::Dashboard);
                    self.notice
                        .set("No request available for this session.".into());
                    self.refresh_now();
                }
                Err(401 | 403) if matches!(action, "admin" | "logout") => self.denied(),
                Err(status) => self.notice.set(
                    match status {
                        403 => "Access denied. Check your credentials, verification code and role.",
                        400 if action=="policy" => "Check the VPN interface, allowed range and confirmations. HTTP viewing requires removing the viewer password.",
                        400 => "Check your inputs, password confirmation and server policy.",
                        429 => "Too many attempts. Try again in a minute.",
                        _ => "Request failed. Refresh before retrying.",
                    }
                    .into(),
                ),
            }
        });
    }
}

#[test]
fn delivery_spends_the_original_lifetime() {
    assert_eq!(lifetime(10_000, 4400, 13_800), 600);
    assert_eq!(lifetime(10_000, 4400, 14_400), 0);
    assert_eq!(lifetime(10_000, 4400, 14_401), 0);
    assert_eq!(lifetime(10_000, 4400, 9999), 4400);
    assert_eq!(lifetime(10_000, 6001, 10_000), 0);
}

#[test]
fn expiry_clears_only_metrics_from_the_game_report() {
    let mut runtime = json!({"players":1,"players_source":"telemetry","memory_mib":512,
        "state":"running","telemetry":{"players":[{}]}});
    clear_telemetry(&mut runtime);
    assert!(runtime["telemetry"].is_null());
    assert!(runtime["players"].is_null());
    assert_eq!(runtime["memory_mib"], 512);
    assert_eq!(runtime["state"], "running");

    let mut feed = json!({"source":"go-preview","players":7,"telemetry":{"players":[{}]}});
    clear_telemetry(&mut feed);
    assert!(feed["telemetry"].is_null());
    assert_eq!(feed["players"], 7);
}
