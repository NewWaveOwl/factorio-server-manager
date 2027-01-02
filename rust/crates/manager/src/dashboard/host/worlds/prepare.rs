//! A catalog and every generated artifact are tied to this source selection.
//! Factorio only sees a private working copy, separate from both the
//! selected source used for publication and the running server.
use super::*;

pub(super) struct Plan<'a> {
    pub host: &'a Host,
    pub data: &'a Value,
    pub receipt: &'a Value,
    pub version: &'a str,
    pub install: PathBuf,
    pub memory: u32,
    pub identity: String,
    pub game: String,
    staged: BTreeMap<String, PathBuf>,
    portal: BTreeMap<String, String>,
}

impl<'a> Plan<'a> {
    pub fn new(host: &'a Host, data: &'a Value, receipt: &'a Value) -> Result<Self> {
        let vanilla = data["vanilla"] == true;
        let server = data["new_server"] == true;
        if (server && !host.primary)
            || (!server && (vanilla || data.get("pack").is_some()))
            || (vanilla && data.get("pack").is_some())
            || (!data["startup"].is_null() && !data["pack"].is_object())
        {
            return Err(Error::DENIED);
        }
        if data.get("pack").is_some_and(|v| !v.is_object()) {
            return Err(Error::invalid(INVALID));
        }
        let version = receipt["version"].as_str().ok_or(Error::invalid(INVALID))?;
        let memory = receipt["memory"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or(Error::invalid(INVALID))?;
        let install = host.job_install(data)?;
        host.discovery_stage("Checking installed game files");
        let game = host.checked_game(&install)?;
        let mut staged = BTreeMap::new();
        let mut portal = BTreeMap::new();
        if data["pack"].is_object()
            && let Some(dir) = host.cache()?
        {
            staged = crate::workshop::installed::archives(Some(&dir), Some(&data["pack"]))?;
            portal = host.maps.archive_hashes(&dir, &staged)?;
        }
        let identity = crypto::digest(
            &json!([
                host.id,
                receipt["inputs"],
                version,
                install,
                game,
                portal,
                server,
                vanilla,
                data["pack"],
                data["startup"]
            ])
            .to_string(),
        );
        Ok(Self {
            host,
            data,
            receipt,
            version,
            install,
            memory,
            identity,
            game,
            staged,
            portal,
        })
    }

    pub fn engine(
        &self,
        mods: &Path,
        run: &Path,
        fingerprint: &Fingerprint,
        working: Option<slot::Slot>,
    ) -> Result<Instance> {
        self.host.discovery_stage("Preparing isolated game files");
        if let Some(dir) = working
            && working::reset(&dir, mods).is_ok_and(|key| key == fingerprint.mods)
        {
            return Ok(Instance::create_from_prepared(
                &self.install,
                &dir.directory().ok_or(MOD_CONFLICT)?,
                run,
                self.memory,
            )?);
        }
        let engine = fingerprint.instance(&self.install, mods, run, self.memory)?;
        if Tree::read(&files::directory(run, "mods")?)?.key() != fingerprint.mods {
            return Err(MOD_CONFLICT);
        }
        Ok(engine)
    }

    pub fn verify(&self) -> Result<()> {
        if self.host.checked_inputs()? != self.receipt["inputs"]
            || Self::new(self.host, self.data, self.receipt)?.identity != self.identity
        {
            return Err(Error(409, "Game inputs changed while preparing settings"));
        }
        Ok(())
    }

    pub fn prepare(&self, generator: &mut Generator, tmp: &Path) -> Result<Prepared> {
        let data = self.data;
        if !data["pack"].is_object() && data["vanilla"] != true {
            let mods = files::directory(&self.host.root, "game/mods")?;
            let key = self.receipt["inputs"]["mods"]
                .as_str()
                .ok_or(Error::invalid(INVALID))?;
            return self.ready(generator, mods, key.into());
        }
        if let Some(selection) = &mut generator.prepared
            && let Some((_, _, fingerprint)) = &generator.catalog
            && let Some(mods) = selection.verified(&fingerprint.mods)
        {
            return Ok(Prepared::Ready(mods, fingerprint.clone()));
        }
        generator.prepared = None;
        self.host.discovery_stage("Preparing mods and DLC");
        let path = tmp.join("selected-mods");
        fs::create_dir(&path)?;
        // Reserve before copying so even a partially written pack is recoverable.
        let slot = slot::Slot::store(self.host, slot::SELECTION, &path);
        let mods = match &slot {
            Some(dir) => dir.directory().ok_or(MOD_CONFLICT)?,
            None => path,
        };
        self.host.job_mods(
            data,
            &self.install,
            &mods,
            self.receipt,
            &self.staged,
            &self.portal,
        )?;
        if !data["startup"].is_null() {
            let discover = data["operation"] == "discover";
            let declared = if discover {
                let check = tmp.join("check");
                Instance::create(&self.install, &mods, &check, self.memory)?.dump_prototypes()?;
                declarations(&check)?
            } else {
                generator.declarations.clone()
            };
            if discover && data["review_startup"] == true {
                let rejected =
                    crate::workshop::settings::incompatible_startup(&declared, &data["startup"])?;
                if !rejected.is_empty() {
                    return Ok(Prepared::Review(json!({"incompatible_startup":rejected})));
                }
            }
            crate::workshop::settings::startup(&mods, self.version, &declared, &data["startup"])?;
        }
        let selection = slot.map(|dir| Selection {
            watch: mods.parent().and_then(map_cache::Watch::start),
            dir,
        });
        let key = Tree::read(&mods)?.key();
        let result = self.ready(generator, mods, key)?;
        generator.prepared = selection;
        Ok(result)
    }

    fn ready(&self, generator: &Generator, mods: PathBuf, key: String) -> Result<Prepared> {
        if let Some((_, _, fingerprint)) = &generator.catalog
            && fingerprint.mods != key
        {
            return Err(MOD_CONFLICT);
        }
        Ok(Prepared::Ready(
            mods,
            Fingerprint {
                data: self.game.clone(),
                mods: key,
            },
        ))
    }
}

pub(super) struct Selection {
    // Release the watcher before retiring the slot, especially on Windows.
    watch: Option<map_cache::Watch>,
    dir: slot::Slot,
}

impl Selection {
    fn verified(&mut self, expected: &str) -> Option<PathBuf> {
        let mods = self.dir.directory()?;
        let root = mods.parent()?;
        if !self.watch.as_ref().is_some_and(|w| w.unchanged(root)) {
            self.watch = map_cache::Watch::start(root);
            if Tree::read(&mods).ok()?.key() != expected {
                return None;
            }
        }
        Some(mods)
    }
}

pub(super) enum Prepared {
    Ready(PathBuf, Fingerprint),
    Review(Value),
}

impl Host {
    pub(super) fn checked_game(&self, install: &Path) -> Result<String> {
        let bin = self.maps.tree(&files::directory(install, "bin")?)?;
        let data = self.maps.tree(&files::directory(install, "data")?)?;
        Ok(format!("{bin}:{data}"))
    }

    pub(super) fn checked_inputs(&self) -> Result<Value> {
        self.maps.inputs(&self.root)
    }
}
