use super::*;
use std::collections::BTreeMap;
mod seeds;

pub struct InvalidNumber {
    pub raw: String,
    pub whole: bool,
    pub min: f64,
    pub max: f64,
}

#[derive(Clone, Copy)]
pub struct Generator {
    pub vm: LiveVm,
    pub input: RwSignal<Value>,
    pub vanilla: RwSignal<bool>,
    /// Initial filter while the draft editor is open.
    pub editing: RwSignal<Option<&'static str>>,
    pub dirty: RwSignal<bool>,
    pub step: RwSignal<usize>,
    pub scenario: RwSignal<String>,
    pub queued: RwSignal<bool>,
    pub skip: RwSignal<bool>,
    pub auto: RwSignal<bool>,
    pub visible: RwSignal<bool>,
    pub preset: Memo<String>,
    pub planet: Memo<String>,
    requested: RwSignal<Value>,
    rendering: RwSignal<Option<Value>>,
    pub recent: RwSignal<Vec<u32>>,
    pub fresh: Memo<bool>,
    // Incomplete text must not enter a request or leave an older preview usable.
    pub invalid_numbers: RwSignal<BTreeMap<String, InvalidNumber>>,
}

fn initial(planet: &str, seed: u32, vanilla: bool) -> Value {
    json!({"vanilla":vanilla, "draft":{"planet":planet,"settings":{
        "seed":seed,"width":0,"height":0,"starting_area":1,"peaceful_mode":false,
        "autoplace_controls":{}
    }}})
}

fn seed() -> u32 {
    (web_sys::js_sys::Math::random() * 4294967296.) as u32
}

// Rediscovery invalidates the preview token. Keep the operator's draft when
// its controls are still supported, even if the selected package list changed.
fn reconcile(input: &mut Value, catalog: &Value, vanilla: bool) -> bool {
    let Some(planets) = catalog["planets"].as_object() else {
        return false;
    };
    let Some(fallback) = planets
        .keys()
        .find(|k| *k == "nauvis")
        .or_else(|| planets.keys().next())
    else {
        return false;
    };
    if input.is_null() {
        *input = initial(fallback, seed(), vanilla);
        return false;
    }
    input["vanilla"] = vanilla.into();
    let mut changed = false;
    if input["draft"]["planet"]
        .as_str()
        .is_none_or(|p| !planets.contains_key(p))
    {
        input["draft"]["planet"] = fallback.clone().into();
        changed = true;
    }
    if input["preset"]
        .as_str()
        .is_some_and(|p| catalog["presets"][p].is_null())
    {
        input.as_object_mut().unwrap().remove("preset");
        changed = true;
    }
    let controls = &planets[input["draft"]["planet"].as_str().unwrap()];
    if let Some(entries) = input["draft"]["settings"]["autoplace_controls"].as_object_mut() {
        entries.retain(|name, control| {
            if controls[name].is_null() {
                changed = true;
                return false;
            }
            if controls[name] == false
                && let Some(fields) = control.as_object_mut()
            {
                changed |= fields.remove("richness").is_some();
                return !fields.is_empty();
            }
            true
        });
    }
    changed
}

impl Generator {
    pub fn new(vm: LiveVm) -> Self {
        let input = RwSignal::new(Value::Null);
        let requested = RwSignal::new(Value::Null);
        let queued = RwSignal::new(true);
        let invalid_numbers = RwSignal::new(BTreeMap::new());
        let this = Self {
            vm,
            input,
            requested,
            rendering: RwSignal::new(None),
            recent: RwSignal::new(Vec::new()),
            invalid_numbers,
            vanilla: RwSignal::new(false),
            editing: RwSignal::new(None),
            dirty: RwSignal::new(false),
            step: RwSignal::new(if vm.screen.get_untracked() == Screen::NewServer {
                0
            } else {
                2
            }),
            scenario: RwSignal::new(String::new()),
            queued,
            skip: RwSignal::new(false),
            auto: RwSignal::new(true),
            visible: RwSignal::new(true),
            preset: Memo::new(move |_| {
                input.with(|v| v["preset"].as_str().unwrap_or_default().to_owned())
            }),
            planet: Memo::new(move |_| {
                input.with(|v| v["draft"]["planet"].as_str().unwrap_or_default().to_owned())
            }),
            fresh: Memo::new(move |_| {
                !vm.busy.get()
                    && !queued.get()
                    && invalid_numbers.with(BTreeMap::is_empty)
                    && vm.panel.with(|v| v["preview"].is_string())
                    && input.with(|v| requested.with(|r| v == r))
            }),
        };
        Effect::new(move |_| {
            if vm.map_catalog.with(|c| c["planets"].is_object()) && !queued.get_untracked() {
                let mut value = input.get_untracked();
                if vm
                    .map_catalog
                    .with_untracked(|c| reconcile(&mut value, c, this.vanilla.get_untracked()))
                {
                    vm.notice.set("Some terrain options are unavailable with this pack. Review the updated settings.".into());
                }
                let id = this.scenario.get_untracked();
                if !id.is_empty() {
                    if vm.map_catalog.with_untracked(|v| {
                        v["scenarios"].as_array().is_some_and(|rows| {
                            rows.iter()
                                .any(|r| r["id"] == id && r["multiplayer"] == true)
                        })
                    }) {
                        value["scenario"] = id.into();
                    } else {
                        vm.notice.set("Selected scenario unavailable with this pack. Choose a game type again.".into());
                        this.scenario.set(String::new());
                        value.as_object_mut().unwrap().remove("scenario");
                        this.step.set(0);
                    }
                }
                invalid_numbers.update(BTreeMap::clear);
                requested.set(Value::Null);
                input.set(value);
            }
        });
        // A new pack can be chosen while the engine is busy. Only the latest
        // choice starts another discovery, after the previous job releases its slot.
        Effect::new(move |_| {
            if queued.get() && !vm.busy.get() && vm.status.with(|s| s["pending"].is_null()) {
                queued.set(false);
                vm.map_catalog.set(Value::Null);
                vm.panel.set(Value::Null);
                vm.world("discover", json!({"vanilla":this.vanilla.get_untracked()}));
            }
        });
        // A concurrent wizard or expired approval can invalidate the catalog.
        // Never automatically retry creation or loop on a failing refresh.
        let recovered = RwSignal::new(false);
        Effect::new(move |_| {
            if this.fresh.get() {
                recovered.set(false);
            } else if vm.panel.with(|p| p["refresh_catalog"] == true) && !vm.busy.get() {
                if this.step.get_untracked() > 2 {
                    this.step.set(2);
                }
                if !recovered.get_untracked() {
                    recovered.set(true);
                    queued.set(true);
                }
            }
        });
        this.track_previews();
        // One engine job per host. Coalesce slider drags, including edits that
        // arrive while the engine is still rendering the preceding draft.
        Effect::new(move |_| {
            if this.step.get() != 2
                || (!this.auto.get() && !this.skip.get() && this.scenario.with(String::is_empty))
                || !invalid_numbers.with(BTreeMap::is_empty)
                || this.editing.get().is_some()
                || queued.get()
                || vm.busy.get()
                || vm.map_catalog.with(Value::is_null)
            {
                return;
            }
            let draft = input.get();
            if draft.is_null() || requested.with(|v| v == &draft) {
                return;
            }
            spawn_local_scoped_with_cancellation(async move {
                TimeoutFuture::new(if this.skip.get_untracked() { 180 } else { 650 }).await;
                if this.step.get_untracked() == 2
                    && (this.auto.get_untracked()
                        || this.skip.get_untracked()
                        || !this.scenario.get_untracked().is_empty())
                    && requested.with_untracked(|r| *r != draft)
                    && input.with_untracked(|current| *current == draft)
                {
                    this.preview();
                }
            });
        });
        this
    }

    pub fn discovering(self) -> bool {
        self.queued.get()
            || self.vm.discovery.get().is_some()
            || self.vm.status.with(|s| s["pending"] == "discover")
    }

    pub fn discovery_label(self) -> String {
        if self.queued.get() {
            return "Waiting to check your latest selection".into();
        }
        self.vm.status.with(|s| {
            s["discovery"]["stage"]
                .as_str()
                .unwrap_or("Preparing map settings")
                .to_owned()
        })
    }

    pub fn elapsed(self) -> RwSignal<String> {
        let elapsed = RwSignal::new(String::new());
        Effect::new(move |_| {
            if !self.discovering() {
                return;
            }
            let start = self.vm.discovery.get().unwrap_or_else(client_ms);
            spawn_local_scoped_with_cancellation(async move {
                loop {
                    let local = client_ms().saturating_sub(start) / 1000;
                    let seconds = self
                        .vm
                        .status
                        .with_untracked(|s| s["discovery"]["seconds"].as_u64().unwrap_or_default())
                        .max(local);
                    elapsed.set(format!("{:02}:{:02}", seconds / 60, seconds % 60));
                    TimeoutFuture::new(1000).await;
                }
            });
        });
        elapsed
    }

    fn invalid_dimensions(data: &Value) -> bool {
        let settings = &data["draft"]["settings"];
        settings["seed"].as_u64().is_none()
            || ["width", "height"].iter().any(|k| {
                (!data["preset"].is_string() || data["custom"][k] == true)
                    && !matches!(settings[k].as_u64(), Some(0 | 64..=2_000_000))
            })
    }

    pub fn select_game(self, id: String) {
        if !id.is_empty() {
            // A scenario supplies its own terrain. Keep valid Freeplay edits
            // but discard unfinished text from the now hidden map controls.
            if self.planet.get_untracked() != "nauvis"
                || self.input.with_untracked(Self::invalid_dimensions)
            {
                self.reset("nauvis", "");
            }
            self.invalid_numbers.update(BTreeMap::clear);
        }
        self.scenario.set(id.clone());
        self.input.update(|v| {
            if let Some(o) = v.as_object_mut() {
                o.remove("exchange");
                o.insert("scenario".into(), id.into());
            }
        });
    }

    pub fn toggle_preview(self) {
        self.skip.update(|off| *off = !*off);
        self.visible.set(!self.skip.get_untracked());
        self.auto.set(true);
        self.requested.set(Value::Null);
        self.vm.panel.set(Value::Null);
    }

    pub fn preview(self) {
        if !self.invalid_numbers.with_untracked(BTreeMap::is_empty)
            || self.editing.get_untracked().is_some()
            || self.queued.get_untracked()
            || self.vm.busy.get_untracked()
            || self.vm.map_catalog.with_untracked(Value::is_null)
        {
            return;
        }
        let data = self.input.get_untracked();
        if Self::invalid_dimensions(&data) {
            self.vm
                .notice
                .set("Enter a valid seed and dimensions of zero or at least 64 tiles.".into());
            return;
        }
        self.requested.set(data.clone());
        let mut data = data;
        if self.scenario.with_untracked(String::is_empty) {
            if self.skip.get_untracked() {
                self.vm.world("validate", data);
                return;
            }
            data["warm"] = true.into();
            data["render_id"] = format!("{}-{}", client_ms(), seed()).into();
            self.rendering.set(Some(json!({
                "render_id":data["render_id"],
                "operation":"cancel_preview",
                "session_id":self.vm.snapshot.with_untracked(|s| s["session_id"].clone()),
                "revision":self.vm.status.with_untracked(|s| s["revision"].clone())
            })));
        }
        self.vm.world("preview", data);
    }

    pub fn choose(self, vanilla: bool, pack: Value) {
        self.editing.set(None);
        self.dirty.set(false);
        // Custom drafts revalidate applied values against the new declarations.
        if pack.is_null() {
            self.vm.startup.set(Value::Null)
        }
        self.recent.set(Vec::new());
        self.vm.pack.set(pack);
        self.vanilla.set(vanilla);
        self.vm.map_catalog.set(Value::Null);
        self.vm.panel.set(Value::Null);
        self.queued.set(true);
    }

    pub fn randomize(self) {
        self.setting("seed", seed().into());
    }
    pub fn setting(self, key: &str, value: Value) {
        self.input.update(|v| {
            v["draft"]["settings"][key] = value;
            if key != "seed" {
                v["custom"][key] = true.into();
            }
        });
    }

    pub fn reset(self, planet: &str, preset: &str) {
        let current = self.input.get_untracked();
        let mut data = initial(
            planet,
            current["draft"]["settings"]["seed"]
                .as_u64()
                .map(|v| v as u32)
                .unwrap_or_else(seed),
            self.vanilla.get_untracked(),
        );
        if !preset.is_empty() {
            data["preset"] = preset.into();
            self.vm.map_catalog.with_untracked(|c| {
                let defaults = &c["presets"][preset]["basic"];
                for key in ["width", "height", "starting_area", "peaceful_mode"] {
                    if defaults[key].is_number() || defaults[key].is_boolean() {
                        data["draft"]["settings"][key] = defaults[key].clone();
                    }
                }
            });
        }
        self.invalid_numbers.update(BTreeMap::clear);
        self.input.set(data);
    }
}

#[test]
fn rediscovery_preserves_compatible_draft_settings() {
    let mut draft = initial("nauvis", 321987, false);
    draft["draft"]["settings"]["width"] = 512.into();
    draft["draft"]["settings"]["autoplace_controls"] = json!({"coal":{"richness":2,"size":3}});
    draft["preset"] = "rail".into();
    draft["exchange"] = "custom".into();
    let catalog = json!({"planets":{"nauvis":{"coal":true}},"presets":{"rail":{}}});
    let original = draft.clone();
    assert!(!reconcile(&mut draft, &catalog, false));
    assert_eq!(draft, original);
    assert!(reconcile(
        &mut draft,
        &json!({"planets":{"nauvis":{"coal":false}}}),
        false
    ));
    assert_eq!(
        draft["draft"]["settings"]["autoplace_controls"],
        json!({"coal":{"size":3}})
    );
    assert_eq!(draft["draft"]["settings"]["seed"], 321987);
    assert!(draft.get("preset").is_none());
}
