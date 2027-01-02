use super::*;
use crate::viewmodels::navigation::Route;
use leptos::ev;

fn requested() -> Option<String> {
    Route::server(&window().location().hash().ok()?).map(str::to_owned)
}

fn current_tab(id: &str) -> String {
    let hash = window().location().hash().unwrap_or_default();
    Route::parse(&hash).page.server_href(id)
}

fn contains(list: &Value, id: &str) -> bool {
    list["servers"]
        .as_array()
        .is_some_and(|rows| rows.iter().any(|row| row["id"] == id))
}

impl LiveVm {
    pub(super) fn observe_server(self) {
        self.instance.set(requested().unwrap_or_default());
        let listener = window_event_listener(ev::hashchange, move |_| {
            if let Some(id) = requested() {
                self.switch_to(id);
            }
        });
        on_cleanup(move || listener.remove());
        self.directory();
    }

    pub fn select(self, id: String) {
        if window().location().set_hash(&current_tab(&id)).is_ok() {
            self.switch_to(id);
        }
    }

    fn switch_to(self, id: String) {
        let previous = self.instance.get_untracked();
        if previous == id {
            return;
        }
        let logout = !self.viewer_only && !self.snapshot.with_untracked(Value::is_null);
        self.just_created.set(false);
        self.removed.set(Value::Null);
        self.clear();
        self.list.set(Value::Null);
        self.instance.set(id);
        let epoch = self.epoch.get_untracked();
        spawn_local(async move {
            if logout {
                let _ = backend::call(&previous, "logout", &json!({})).await;
            }
            if self.current(epoch) {
                self.directory();
            }
        });
    }

    // A fragment is a request, never authority to construct an API path.
    // Check the URL too, since hashchange is dispatched asynchronously.
    pub(super) fn selected_server(self) -> bool {
        let id = self.instance.get_untracked();
        requested().is_none_or(|target| target == id)
            && self.list.with_untracked(|list| contains(list, &id))
    }

    pub fn unavailable(self) -> bool {
        let id = self.instance.get();
        self.list
            .with(|list| !list.is_null() && !contains(list, &id))
    }

    pub(super) fn trusted_link(self, id: &str) -> bool {
        self.list.with_untracked(|list| {
            list["servers"].as_array().is_some_and(|rows| {
                rows.iter()
                    .any(|row| row["id"] == id && row["trusted_link"].is_string())
            })
        })
    }

    pub(super) fn directory(self) {
        let epoch = self.epoch.get_untracked();
        spawn_local(async move {
            if self.read_directory(epoch).await && self.viewer_only {
                self.refresh_now();
            }
        });
    }

    pub(super) async fn read_directory(self, epoch: u64) -> bool {
        while self.current(epoch) {
            let response = backend::call("", "servers", &Value::Null).await;
            if !self.current(epoch) {
                return false;
            }
            if (self.viewer_only || backend::trusted_vpn()) && matches!(response, Err(401 | 403)) {
                self.clear();
                self.list.set(json!({"servers":[]}));
                self.notice.set(
                    if self.viewer_only {
                        "Viewer access is disabled or unavailable on this network."
                    } else {
                        "Trusted VPN admin access is disabled or unavailable on this network."
                    }
                    .into(),
                );
                return false;
            }
            if let Ok(data) = response
                && data["schema"] == 1
                && let Some(servers) = data["servers"].as_array()
            {
                if matches!(self.notice.get_untracked(), super::Notice::Text(s) if s.starts_with("Server list unavailable"))
                {
                    self.notice.set("".into());
                }
                // Only an unscoped first visit may choose the default server.
                let mut id = self.instance.get_untracked();
                if id.is_empty()
                    && requested().is_none()
                    && let Some(first) = servers.first().and_then(|row| row["id"].as_str())
                {
                    id = first.to_owned();
                    self.instance.set(id.clone());
                    // Pin the original history entry too, so Back restores
                    // this server after a switch from an unscoped URL.
                    let _ = window().location().replace(&current_tab(&id));
                }
                let found = contains(&data, &id);
                if !found {
                    self.clear();
                } else if self.just_created.get_untracked() {
                    self.just_created.set(false);
                    self.notice.set(
                        "Server created. Sign in with its new owner account to start it.".into(),
                    );
                }
                if self.list.with_untracked(|old| old != &data) {
                    self.list.set(data);
                }
                return found;
            }
            self.notice
                .set("Server list unavailable. Retrying in five seconds.".into());
            TimeoutFuture::new(5000).await;
        }
        false
    }
}
