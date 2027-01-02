use super::*;
use crate::workshop::installed::{Installed, archives};

pub(super) struct CatalogCache {
    version: String,
    inputs: Vec<(PathBuf, map_cache::Watch)>,
    installed: Arc<Installed>,
}

impl CatalogCache {
    fn current(&self, version: &str, paths: &[PathBuf]) -> bool {
        self.version == version
            && self.inputs.len() == paths.len()
            && self
                .inputs
                .iter()
                .zip(paths)
                .all(|((old, watch), path)| old == path && watch.unchanged(path))
    }
}

impl Host {
    fn inventory(&self) -> Result<Arc<Installed>> {
        let _lease = self.retirement.read()?;
        let mut cache = self.content.lock().unwrap();
        let receipt: Value = files::json(&self.root, "host.json", INVALID)?;
        let version = receipt["version"].as_str().ok_or(Error::invalid(INVALID))?;
        let mods = files::directory(&self.root, "game/mods")?;
        let portal = self.cache()?;
        let mut scan = |install: &Path| -> Result<Arc<Installed>> {
            let mut paths = vec![files::directory(install, "data")?, mods.clone()];
            paths.extend(portal.iter().cloned());
            if let Some(cached) = cache.as_ref()
                && cached.current(version, &paths)
            {
                return Ok(cached.installed.clone());
            }
            // Arm before reading metadata. If notifications are unavailable or
            // the scan was interrupted, never keep the result for the next click.
            *cache = None;
            let inputs = paths
                .iter()
                .map(|path| Some((path.clone(), map_cache::Watch::start(path)?)))
                .collect::<Option<Vec<_>>>();
            let installed = Arc::new(Installed::scan(
                install,
                &mods,
                version,
                &archives(portal.as_deref(), None)?,
                Some(&|path| self.maps.thumbnail(path)),
                |file| self.maps.mod_info(file),
            )?);
            if let Some(inputs) = inputs {
                let next = CatalogCache {
                    version: version.to_owned(),
                    inputs,
                    installed: installed.clone(),
                };
                if next.current(version, &paths) {
                    *cache = Some(next);
                }
            }
            Ok(installed)
        };
        if let Some(path) = self.expansion.catalog() {
            if let Ok(available) = scan(path) {
                return Ok(available);
            }
            self.expansion.disable();
        }
        scan(&files::directory(&self.root, "install")?)
    }

    pub(super) fn cache(&self) -> Result<Option<PathBuf>> {
        if files::resolve(&self.root, "portal-cache")?.is_none() {
            return Ok(None);
        }
        Ok(Some(files::directory(&self.root, "portal-cache")?))
    }

    pub async fn portal(self: Arc<Self>, data: Value) -> Result<Value> {
        use crate::workshop::portal;
        let _permit = self
            .portal_gate
            .try_lock()
            .map_err(|_| Error(409, "Portal busy"))?;
        let name = data["name"].as_str().unwrap_or("").trim();
        let receipt: Value = files::json(&self.root, "host.json", INVALID)?;
        let series = receipt["version"]
            .as_str()
            .and_then(|v| v.rsplit_once('.'))
            .ok_or(Error::invalid(INVALID))?
            .0;
        let host = self.clone();
        let library = tokio::task::spawn_blocking(move || host.inventory())
            .await
            .map_err(|_| Error::INTERNAL)??;
        let current = library.community();
        match data["operation"].as_str() {
            Some("explore" | "updates") => {
                Ok(portal::catalog(name, series, &current, data["operation"] == "updates").await?)
            }
            Some("download") if data["trust"] == true && !name.is_empty() => {
                let version = data["version"].as_str().ok_or(Error::DENIED)?;
                let key = format!("{name}@{version}");
                if library.contains(name, version) {
                    return Err(Error(409, "Already installed"));
                }
                let path = self.root.join("portal-cache");
                if self.cache()?.is_none() {
                    fs::create_dir(&path)?
                }
                let dir = files::directory(&self.root, "portal-cache")?;
                portal::stage(&dir, name, version, series, &data).await?;
                *self.content.lock().unwrap() = None;
                Ok(json!({"downloaded":key}))
            }
            _ => Err(Error::DENIED),
        }
    }

    pub fn plan_content(&self, data: &Value) -> Result<Value> {
        let current = data["operation"] == "current";
        let receipt = if current {
            Some(files::json::<Value>(&self.root, "host.json", INVALID)?)
        } else {
            None
        };
        let mut result = self.inventory()?.plan(data)?;
        if let Some(receipt) = receipt {
            result["mod_fingerprint"] = maintenance::fingerprint(&receipt, &result["pack"]).into();
            result["can_restore"] = (!receipt["mod_change"]["restore"].is_null()).into();
        }
        result["expansion_unavailable"] = self.expansion.unavailable().into();
        Ok(result)
    }

    pub(super) fn job_mods(
        &self,
        data: &Value,
        install: &Path,
        path: &Path,
        receipt: &Value,
        staged: &BTreeMap<String, PathBuf>,
        verified: &BTreeMap<String, String>,
    ) -> Result<()> {
        let source = files::directory(&self.root, "game/mods")?;
        let expected = receipt["inputs"]["mods"]
            .as_str()
            .ok_or(Error::invalid(INVALID))?;
        let vanilla = data["vanilla"] == true;
        let custom = data.get("pack");
        if !self.primary || data["new_server"] != true || (vanilla && custom.is_some()) {
            return Err(Error::DENIED);
        }
        let version = receipt["version"].as_str().ok_or(Error::invalid(INVALID))?;
        let list = if let Some(pins) = custom {
            // Never rewrite the parent. Check the copied inputs before editing
            // only the list, including when the selection has no community mods.
            let (source_tree, key) = self.maps.verified(&source)?;
            if key != expected {
                return Err(worlds::MOD_CONFLICT);
            }
            source_tree.copy_into_empty(&source, path)?;
            let original = files::json(path, "mod-list.json", INVALID)?;
            let installed = Installed::scan(install, &source, version, staged, None, |file| {
                self.maps.mod_info(file)
            })?;
            let list = installed.list(pins, original)?;
            installed.copy_staged(pins, path, verified)?;
            list
        } else {
            // An omitted expansion can be enabled automatically by Factorio.
            vanilla_list(install, path)?
        };
        fs::write(path.join("mod-list.json"), serde_json::to_vec(&list)?)?;
        crate::mods::active(install, path, version)?;
        Ok(())
    }
}

fn vanilla_list(install: &Path, empty: &Path) -> Result<Value> {
    let mut mods = Vec::new();
    for package in crate::mods::packages(install, empty)? {
        let name = package.info.name;
        if name != "core" {
            mods.push(json!({"name":name,"enabled":name=="base"}));
        }
    }
    mods.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    Ok(json!({"mods":mods}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vanilla_explicitly_disables_installed_expansions() {
        let install = tempfile::tempdir().unwrap();
        let empty = tempfile::tempdir().unwrap();
        for name in ["orbits", "base", "core"] {
            let dir = install.path().join("data").join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("info.json"), json!({"name":name}).to_string()).unwrap();
        }
        let list = vanilla_list(install.path(), empty.path()).unwrap();
        assert_eq!(
            list,
            json!({"mods":[
                {"name":"base","enabled":true}, {"name":"orbits","enabled":false}
            ]})
        );
    }
}
