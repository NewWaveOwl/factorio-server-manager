//! Read-only view of one pinned installation. Reuse the workshop solver without
//! giving the dashboard a workshop state file, download queue or apply command.
use super::*;
use std::collections::BTreeSet;

pub(crate) struct Installed {
    state: State,
    defaults: Manifest,
    rows: Vec<Value>,
    staged: Map<PathBuf>,
}

// The wizard sees all staged versions. A job must see only its exact
// selections, since even disabled entries affect the generated mod list.
pub(crate) fn archives(cache: Option<&Path>, pins: Option<&Value>) -> Check<Map<PathBuf>> {
    let Some(dir) = cache else {
        return Ok(Map::new());
    };
    let selected = if let Some(pins) = pins {
        let mut names = BTreeSet::new();
        for (name, v) in pins.as_object().ok_or(BAD)? {
            names.insert(format!("{name}_{}.zip", v.as_str().ok_or(BAD)?));
        }
        Some(names)
    } else {
        None
    };
    // Never use a client-supplied pin as a filesystem path.
    Ok(inventory::entries(dir)?
        .into_iter()
        .filter(|(name, _)| {
            name.ends_with(".zip") && selected.as_ref().is_none_or(|s| s.contains(name))
        })
        .collect())
}

impl Installed {
    pub(crate) fn scan(
        install: &Path,
        directory: &Path,
        pinned: &str,
        archives: &Map<PathBuf>,
        thumbnail: Option<&dyn Fn(PathBuf) -> Option<String>>,
        zip: impl Fn(&Path) -> Check<mods::Info>,
    ) -> Check<Self> {
        let mut packages = mods::packages_with(install, directory, &zip)?;
        let enabled = mods::selected(&packages, directory, pinned)?;
        let mut staged = Map::new();
        for (file, path) in archives {
            let info = zip(path)?;
            if *file != format!("{}_{}.zip", info.name, info.version) {
                return Err(BAD);
            }
            staged.insert(format!("{}@{}", info.name, info.version), path.clone());
            packages.push(mods::Package {
                path: path.clone(),
                info,
                bundled: false,
            });
        }
        let mut state = State::default();
        let mut game = Game {
            directory: String::new(),
            binary: String::new(),
            digest: String::new(),
            bundled: Map::new(),
        };
        let mut defaults = Manifest {
            version: pinned.into(),
            ..Default::default()
        };
        let mut rows = Vec::new();
        let mut budget: usize = 4 * 1024 * 1024;
        for mods::Package {
            path,
            info,
            bundled,
        } in packages
        {
            if bundled && info.name == "core" {
                continue;
            }
            component(&info.name)?;
            version(&info.version)?;
            if info.name == "core" || state.library.len() + game.bundled.len() >= 2048 {
                return Err(BAD);
            }
            let name = info.name.clone();
            let v = info.version.clone();
            let active = enabled.get(&name) == Some(&v);
            let pin = defaults.mods.entry(name.clone()).or_insert(Pin {
                version: v.clone(),
                enabled: active,
            });
            if active || (!pin.enabled && mods::version(&v)? > mods::version(&pin.version)?) {
                *pin = Pin {
                    version: v.clone(),
                    enabled: active,
                };
            }
            if let Some(icon) = thumbnail {
                let row = Self::row(&info, bundled, icon(path))?;
                budget = budget.checked_sub(row.to_string().len()).ok_or(BAD)?;
                rows.push(row);
            }
            if bundled {
                if game.bundled.insert(name, info).is_some() {
                    return Err(BAD);
                }
            } else if game.bundled.contains_key(&name)
                || state
                    .library
                    .insert(
                        format!("{name}@{v}"),
                        Asset {
                            info,
                            digest: String::new(),
                        },
                    )
                    .is_some()
            {
                return Err(BAD);
            }
        }
        defaults.validate()?;
        state.versions.insert(pinned.into(), game);
        rows.sort_by_key(|r| {
            (
                !r["bundled"].as_bool().unwrap_or(false),
                r["name"].to_string().to_lowercase(),
                mods::version(r["version"].as_str().unwrap_or_default()).ok(),
            )
        });
        Ok(Self {
            state,
            defaults,
            rows,
            staged,
        })
    }

    fn row(info: &Info, bundled: bool, thumbnail: Option<String>) -> Check<Value> {
        let mut row = serde_json::to_value(info).map_err(|_| BAD)?;
        row["bundled"] = bundled.into();
        if let Some(image) = thumbnail {
            row["thumbnail"] = image.into();
        }
        Ok(row)
    }

    fn selection(&self, pins: &Value) -> Check<Manifest> {
        let mut m = self.defaults.clone();
        m.mods.values_mut().for_each(|pin| pin.enabled = false);
        for (name, v) in pins.as_object().ok_or(BAD)? {
            let pin = m.mods.get_mut(name).ok_or(BAD)?;
            pin.enabled = true;
            pin.version = v.as_str().ok_or(BAD)?.to_owned();
            self.state.info(&m, name).ok_or(BAD)?;
        }
        if !m.mods.get("base").is_some_and(|p| p.enabled) {
            return Err(BAD);
        }
        Ok(m)
    }

    fn disable(&self, m: &mut Manifest, mut removed: BTreeSet<String>) -> Check<()> {
        if removed.is_empty() {
            return Ok(());
        }
        if removed.contains("base") {
            return Err(BAD);
        }
        loop {
            let count = removed.len();
            for (id, pin) in &m.mods {
                if pin.enabled
                    && self
                        .state
                        .info(m, id)
                        .ok_or(BAD)?
                        .dependencies
                        .iter()
                        .any(|rule| {
                            let (dep, optional) = plan::target(rule);
                            !optional && removed.contains(dep)
                        })
                {
                    removed.insert(id.clone());
                }
            }
            if removed.len() == count {
                break;
            }
        }
        for id in removed {
            m.mods.get_mut(&id).ok_or(BAD)?.enabled = false;
        }
        Ok(())
    }

    // Apply only the visible rows, then review any changes outside that set
    // and any newly enabled bundled content before accepting the result.
    fn bulk(&self, m: &mut Manifest, data: &Value) -> Check<bool> {
        let rows = data["visible"]
            .as_array()
            .filter(|v| v.len() <= m.mods.len())
            .ok_or(BAD)?;
        let mut visible = BTreeSet::new();
        let mut removed = BTreeSet::new();
        let action = data["action"].as_str().ok_or(BAD)?;
        for row in rows {
            let id = row.as_str().ok_or(BAD)?;
            if id == "base" || !visible.insert(id) {
                return Err(BAD);
            }
            let pin = m.mods.get_mut(id).ok_or(BAD)?;
            let was_enabled = pin.enabled;
            match action {
                "enable" => pin.enabled = true,
                "disable" => pin.enabled = false,
                "reset" => *pin = self.defaults.mods[id].clone(),
                _ => return Err(BAD),
            }
            if was_enabled && !pin.enabled {
                removed.insert(id.to_owned());
            }
        }
        self.disable(m, removed)?;
        if action != "disable" {
            self.state.resolve(m, &mut 256, 0);
        }
        let bundled = &self.state.versions[&m.version].bundled;
        Ok(m.mods.iter().any(|(id, pin)| {
            let old = data["pack"][id].as_str();
            let new = pin.enabled.then_some(pin.version.as_str());
            old != new
                && (!visible.contains(id.as_str()) || (pin.enabled && bundled.contains_key(id)))
        }))
    }

    pub(crate) fn plan(&self, data: &Value) -> Check<Value> {
        let op = data["operation"].as_str().ok_or(BAD)?;
        let mut m = match op {
            "current" | "all" | "base" => self.defaults.clone(),
            _ => self.selection(&data["pack"])?,
        };
        let mut review = false;
        match op {
            "bulk" => review = self.bulk(&mut m, data)?,
            "current" | "inspect" => {}
            "all" | "base" => {
                for (name, pin) in &mut m.mods {
                    pin.enabled = op == "all" || name == "base";
                }
            }
            "disable" => self.disable(
                &mut m,
                BTreeSet::from([data["name"].as_str().ok_or(BAD)?.to_owned()]),
            )?,
            "enable" => {
                let name = data["name"].as_str().ok_or(BAD)?;
                let pin = m.mods.get_mut(name).ok_or(BAD)?;
                pin.version = data["version"].as_str().ok_or(BAD)?.to_owned();
                pin.enabled = true;
                self.state.info(&m, name).ok_or(BAD)?;
                // Keep the requested switch visible even when no valid solution
                // exists. The operator can then clear the reported conflict.
                self.state.resolve(&mut m, &mut 256, 0);
            }
            _ => return Err(BAD),
        }
        let pack: Map<_> = m
            .mods
            .iter()
            .filter(|(_, p)| p.enabled)
            .map(|(n, p)| (n.clone(), &p.version))
            .collect();
        let mut result = json!({"pack":pack,"issues":self.state.issues(&m)});
        if review {
            result["review"] = true.into();
        }
        if data["inventory"] == true {
            result["items"] = json!(self.rows);
            result["version"] = json!(m.version);
        }
        Ok(result)
    }

    pub(crate) fn copy_staged(&self, pins: &Value, to: &Path, verified: &Map<String>) -> Check<()> {
        for (id, v) in pins.as_object().ok_or(BAD)? {
            if let Some(file) = self.staged.get(&format!("{id}@{}", v.as_str().ok_or(BAD)?)) {
                let target = to.join(file.file_name().ok_or(BAD)?);
                let mut output = fs::File::create_new(&target).map_err(|_| IO)?;
                io::copy(&mut fs::File::open(file).map_err(|_| IO)?, &mut output)
                    .map_err(|_| IO)?;
                if verified.get(file.file_name().and_then(|n| n.to_str()).ok_or(BAD)?)
                    != Some(&digest(&target)?)
                {
                    return Err(BAD);
                }
            }
        }
        Ok(())
    }

    pub(crate) fn contains(&self, name: &str, v: &str) -> bool {
        self.state.versions[&self.defaults.version]
            .bundled
            .contains_key(name)
            || self.state.library.contains_key(&format!("{name}@{v}"))
    }
    pub(crate) fn community(&self) -> Map<String> {
        self.defaults
            .mods
            .iter()
            .filter(|(name, _)| {
                !self.state.versions[&self.defaults.version]
                    .bundled
                    .contains_key(*name)
            })
            .map(|(name, pin)| (name.clone(), pin.version.clone()))
            .collect()
    }

    pub(crate) fn list(&self, pins: &Value, original: Value) -> Check<Value> {
        let m = self.selection(pins)?;
        if !self.state.issues(&m).is_empty() {
            return Err("Invalid mod selection");
        }
        let mut list = m.list(original.clone(), &self.state.versions[&m.version])?;
        // Retain inactive records for packages no longer on disk.
        for row in original["mods"].as_array().ok_or(BAD)? {
            if row["enabled"] == false && !m.mods.contains_key(row["name"].as_str().ok_or(BAD)?) {
                list["mods"].as_array_mut().ok_or(BAD)?.push(row.clone());
            }
        }
        Ok(list)
    }
}
