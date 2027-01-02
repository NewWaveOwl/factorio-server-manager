use super::*;

// A rule-only edit still needs a fresh creation token. Let the in-flight
// terrain render finish so its image can satisfy that request.
fn terrain(mut data: Value) -> Value {
    if let Some(obj) = data.as_object_mut() {
        obj.remove("rules");
        for path in ["/draft/settings", "/custom"] {
            if let Some(fields) = data.pointer_mut(path).and_then(Value::as_object_mut) {
                fields.remove("peaceful_mode");
            }
        }
        if data["custom"].as_object().is_some_and(|o| o.is_empty()) {
            data.as_object_mut().unwrap().remove("custom");
        }
    }
    data
}

impl Generator {
    pub(super) fn track_previews(self) {
        let vm = self.vm;
        Effect::new(move |_| {
            let Some(cancel) = self.rendering.get() else {
                return;
            };
            if !vm.busy.get() {
                self.rendering.set(None);
                return;
            }
            if self.step.get() == 2 && !self.skip.get()
                && !self.queued.get()
                // Empty rule fields block approval, but the current terrain
                // remains usable while the operator finishes typing.
                && self.invalid_numbers.with(|errors| {
                    !errors.keys().any(|key| key.starts_with("basic/") || key.starts_with("autoplace/"))
                })
                && terrain(self.requested.get()) == terrain(self.input.get())
            {
                return;
            }
            // This request must bypass the normal busy gate. The original
            // response still owns the refresh and releases that gate.
            self.rendering.set(None);
            self.requested.set(Value::Null);
            let id = vm.instance.get_untracked();
            spawn_local(async move {
                let _ = backend::call(&id, "world", &cancel).await;
            });
        });
        Effect::new(move |_| {
            if self.fresh.get()
                && !self.skip.get()
                && let Some(seed) = self.seed_value()
            {
                self.recent.update(|seeds| {
                    seeds.retain(|&s| s != seed);
                    seeds.insert(0, seed);
                    seeds.truncate(12);
                });
            }
        });
    }

    pub fn seed_value(self) -> Option<u32> {
        self.input.with(|v| {
            if v["exchange"].is_string() || v["scenario"].as_str().is_some_and(|s| !s.is_empty()) {
                return None;
            }
            v["draft"]["settings"]["seed"].as_u64()?.try_into().ok()
        })
    }

    pub fn reuse_seed(self, seed: u32) {
        self.setting("seed", seed.into());
        if self.auto.get_untracked() {
            self.preview();
        }
    }
}
