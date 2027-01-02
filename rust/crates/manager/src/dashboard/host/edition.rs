//! A second trusted installation is optional. Never mix its data with the
//! primary binary or change the installation of an existing instance.
use super::*;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
pub(super) struct Expansion {
    source: Option<Source>,
    unavailable: AtomicBool,
}

struct Source {
    root: PathBuf,
    binary: String,
    version: String,
    additional: BTreeSet<String>,
}

fn bundled(install: &Path, version: &str) -> Result<BTreeSet<String>> {
    let base: Value = files::json(install, "data/base/info.json", INVALID)?;
    if base["name"] != "base" || base["version"] != version {
        return Err(Error::invalid("Installation version mismatch"));
    }
    let mut names = BTreeSet::new();
    for package in crate::mods::bundled(install)? {
        if !names.insert(package.info.name) {
            return Err(Error::invalid(INVALID));
        }
    }
    Ok(names)
}

impl Expansion {
    pub fn configure(
        state: &Path,
        path: &Path,
        receipt: &Value,
        maps: &map_cache::Cache,
    ) -> Result<Self> {
        // Existing instances own their installations. A missing draft source
        // must not prevent the host from opening them after a restart.
        let source = if let Ok(root) = tree::source(path) {
            tree::outside(state, &root)?;
            tree::outside(&root, state)?;
            Source::open(state, root, receipt, maps).ok()
        } else {
            None
        };
        Ok(Self {
            unavailable: AtomicBool::new(source.is_none()),
            source,
        })
    }

    pub fn unavailable(&self) -> bool {
        self.unavailable.load(Ordering::Relaxed)
    }

    pub fn is_external(&self, install: &Path) -> bool {
        self.source.as_ref().is_some_and(|e| e.root == install)
    }

    pub fn disable(&self) {
        self.unavailable.store(true, Ordering::Relaxed);
    }

    pub fn catalog(&self) -> Option<&Path> {
        let source = self.source.as_ref()?;
        if self.unavailable() {
            return None;
        }
        if !source.available() {
            self.disable();
            return None;
        }
        Some(&source.root)
    }
}

impl Source {
    fn open(state: &Path, root: PathBuf, receipt: &Value, maps: &map_cache::Cache) -> Result<Self> {
        let version = receipt["version"].as_str().ok_or(Error::invalid(INVALID))?;
        let current = bundled(&files::directory(state, "install")?, version)?;
        let available = bundled(&root, version)?;
        if !available.is_superset(&current) || available == current {
            return Err(Error::invalid(
                "Expected a matching installation with additional DLC",
            ));
        }
        files::file(&root, "data/server-settings.example.json", INVALID)?;
        let exe = format!("bin/x64/factorio{}", std::env::consts::EXE_SUFFIX);
        let work = tempfile::tempdir_in(state)?;
        let binary = maps.tree(&files::directory(&root, "bin")?)?;
        crate::discovery::check_version(work.path(), &files::file(&root, &exe, INVALID)?, version)?;
        Ok(Self {
            root,
            binary,
            version: version.into(),
            additional: available.difference(&current).cloned().collect(),
        })
    }

    // Catalog requests include every checkbox click. Check package presence
    // here and reserve the full binary digest for jobs that run Factorio.
    fn available(&self) -> bool {
        let exe = format!("bin/x64/factorio{}", std::env::consts::EXE_SUFFIX);
        files::file(&self.root, &exe, INVALID).is_ok()
            && files::file(&self.root, "data/server-settings.example.json", INVALID).is_ok()
            && bundled(&self.root, &self.version)
                .is_ok_and(|names| self.additional.is_subset(&names))
    }

    fn binary_matches(&self, cache: &map_cache::Cache) -> bool {
        let Ok(bin) = files::directory(&self.root, "bin") else {
            return false;
        };
        cache.tree(&bin).is_ok_and(|key| key == self.binary)
    }
}

impl Host {
    pub(super) fn job_install(&self, data: &Value) -> Result<PathBuf> {
        if let Some(source) = &self.expansion.source
            && data["new_server"] == true
            && data["pack"]
                .as_object()
                .is_some_and(|pins| pins.keys().any(|id| source.additional.contains(id)))
        {
            if let Some(install) = self.expansion.catalog()
                && source.binary_matches(&self.maps)
            {
                return Ok(install.to_owned());
            }
            self.expansion.disable();
            return Err(Error(
                409,
                "Expansion installation unavailable. Check it and restart the manager.",
            ));
        }
        Ok(files::directory(&self.root, "install")?)
    }
}
