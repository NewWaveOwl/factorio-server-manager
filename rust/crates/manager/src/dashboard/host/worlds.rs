//! Administrator jobs accept names and settings only. All paths are resolved here.
use super::*;
use crate::{
    dashboard::catalog,
    worlds::map::{self, Catalog, Draft},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::time::Instant;

mod archives;
pub(super) mod identity;
mod options;
mod prepare;
mod regenerate;
mod slot;
mod terrain;
mod worker;
mod working;
pub(super) use worker::{Cancellation, Worker};

pub(super) use slot::reserve as reserve_job;

pub(super) fn recover_slots(host: &Host) {
    slot::recover(host);
}

fn declarations(run: &Path) -> Result<Value> {
    let file = "script-output/mod-settings-dump.json";
    if files::resolve(run, file)?.is_none() {
        return Ok(json!({}));
    }
    Ok(files::json(run, file, INVALID)?)
}

struct Preview {
    token: String,
    binding: Value,
    name: Option<String>,
    issued: Instant,
    converted: Option<(tempfile::NamedTempFile, String)>,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Generator {
    scenarios: Vec<Value>,
    declarations: Value,
    catalog: Option<(Catalog, String, Fingerprint)>,
    options: options::Options,
    #[serde(skip)]
    preview: Option<Preview>,
    #[serde(skip)]
    prepared: Option<prepare::Selection>,
    #[serde(skip)]
    working: Option<slot::Slot>,
}

// The vanilla job uses its own base-only directory, not the primary mod pack.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Fingerprint {
    pub data: String,
    pub mods: String,
}

pub(super) const MOD_CONFLICT: Error = Error(409, "Mods changed since preview");

impl Fingerprint {
    pub(super) fn instance(
        &self,
        install: &Path,
        mods: &Path,
        game: &Path,
        cap: u32,
    ) -> Result<Instance> {
        Instance::create(install, mods, game, cap).map_err(|error| {
            // Removal of a mod or the list itself can interrupt the copy.
            if Tree::read(mods).is_ok_and(|tree| tree.key() == self.mods) {
                error.into()
            } else {
                MOD_CONFLICT
            }
        })
    }
}

pub(super) fn game_data(install: &Path) -> Result<String> {
    let bin = Tree::read(&files::directory(install, "bin")?)?.key();
    let data = Tree::read(&files::directory(install, "data")?)?.key();
    Ok(format!("{bin}:{data}"))
}

fn managed(name: &str) -> bool {
    name == "World.zip"
        || name
            .strip_prefix("Map-")
            .and_then(|n| n.strip_suffix(".zip"))
            .is_some_and(valid_name)
}

fn valid_name(name: &str) -> bool {
    (1..=60).contains(&name.len())
        && name == name.trim()
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ' '))
}

pub(super) fn selection(root: &Path) -> Result<String> {
    let name = if files::resolve(root, "active-world.json")?.is_some() {
        files::json(root, "active-world.json", INVALID)?
    } else {
        String::from("World.zip")
    };
    if !managed(&name) {
        return Err(Error::invalid(INVALID));
    }
    files::file(root, &format!("game/saves/{name}"), INVALID)?;
    Ok(name)
}

impl Host {
    pub fn project(&self, snapshot: &mut Value, admin: bool) {
        let selected = self.activity.lock().unwrap().selected.clone();
        let server = &mut snapshot["server"];
        self.project_mods(server);
        if let Some(name) = &self.game_name {
            server["name"] = json!(name);
        }
        server["import_selection"] = server["selected"].take();
        server["selected"] = selected.into();
        // The rehearsal bind and HTTP listener are never game destinations.
        if self.activated {
            server["join_address"] = self.address.clone().into();
        }
        let mut errors = Vec::new();
        for (key, path) in [("saves", "game/saves"), ("backups", "backups")] {
            let listing = files::directory(&self.root, path).ok().and_then(|dir| {
                self.archive_listing(&dir, key, admin, &server["selected"])
                    .ok()
            });
            server[key] = match listing {
                Some(entries) => entries,
                None => {
                    errors.push(key);
                    json!([])
                }
            };
        }
        if admin {
            let names: Vec<_> = server["saves"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|f| f["name"].as_str().filter(|s| managed(s)))
                .collect();
            snapshot["worlds"] = json!({
                "choices":names, "primary":self.primary,
                "expansion_unavailable":self.expansion.unavailable(),
                "address":self.address, "next_port":self.next_port(),
                "memory":self.primary.then(memory::Limits::current),
            });
        }
        snapshot["storage_errors"] = json!(errors);
    }

    fn switch_world(&self, name: &str) -> Result<Value> {
        if !managed(name) || files::resolve(&self.root, "game/.runtime-owner")?.is_some() {
            return Err(Error(409, "Unknown world or unresolved process ownership"));
        }
        let old = selection(&self.root)?;
        if old == name || self.activity.lock().unwrap().selected != old {
            return Err(Error(409, "Selection changed"));
        }
        // Compare exact directory entries even on case-insensitive volumes.
        let dir = files::directory(&self.root, "game/saves")?;
        if !fs::read_dir(dir)?.flatten().any(|e| e.file_name() == name) {
            return Err(Error::invalid("Unknown world"));
        }
        let target = files::file(&self.root, &format!("game/saves/{name}"), INVALID)?;
        save_archive::validate_publication(&target).map_err(|_| Error::invalid("Invalid world"))?;
        ticket::backup(&self.root, &old)?;
        let next = tempfile::NamedTempFile::new_in(&self.root)?;
        serde_json::to_writer(next.as_file(), name)?;
        next.as_file().sync_all()?;
        self.fleet.select(&self.id, Selection::Named(name.into()))?;
        if next.persist(self.root.join("active-world.json")).is_err() {
            self.fleet.select(&self.id, Selection::Named(old))?;
            return Err(Error::INTERNAL);
        }
        let mut activity = self.activity.lock().unwrap();
        activity.selected = name.into();
        activity.backup = Some(crate::dashboard::now());
        activity.last = format!("Selected · {name}");
        Ok(json!({"selected":name}))
    }

    pub(super) fn warm_sources(&self) -> Result<()> {
        self.checked_game(&files::directory(&self.root, "install")?)?;
        if let Some(expansion) = self.expansion.catalog() {
            self.checked_game(expansion)?;
        }
        Ok(())
    }

    pub fn world_job(&self, data: &Value) -> Result<Job> {
        self.run_world(data, None)
    }

    fn run_world(&self, data: &Value, reply: Option<&mut worker::Reply>) -> Result<Job> {
        if reply.as_ref().is_some_and(|r| r.cancelled()) {
            return Ok(Job::Done(json!({"cancelled":true})));
        }
        let op = data["operation"].as_str().ok_or(Error::DENIED)?;
        let receipt: Value = files::json(&self.root, "host.json", INVALID)?;
        let current = if matches!(op, "discover" | "preview" | "validate") {
            self.checked_inputs()?
        } else {
            inputs(&self.root)?
        };
        if op == "create" && current["mods"] != receipt["inputs"]["mods"] {
            return Err(MOD_CONFLICT);
        }
        if current != receipt["inputs"] {
            return Err(Error::invalid(INVALID));
        }
        if op == "switch" {
            if data.get("pack").is_some() || data["vanilla"] == true || data["new_server"] == true {
                return Err(Error::DENIED);
            }
            if data["previous"] != self.activity.lock().unwrap().selected {
                return Err(Error(409, "Selection changed"));
            }
            return self
                .switch_world(data["name"].as_str().unwrap_or_default())
                .map(Job::Done);
        }
        let plan = prepare::Plan::new(self, data, &receipt)?;
        if op == "regenerate" {
            return regenerate::create(&plan);
        }
        let server = data["new_server"] == true;
        let mut generator = self.generator.lock().unwrap();
        if op == "discover" {
            return generator.discover(&plan);
        }
        let (catalog, identity, _) = generator
            .catalog
            .as_ref()
            .ok_or(Error(409, "Discover settings first"))?;
        if *identity != plan.identity {
            *generator = Generator::default();
            return Err(Error(409, "Game inputs changed. Discover settings again"));
        }
        let draft: Draft = serde_json::from_value(data["draft"].clone())?;
        // Terrain can be preloaded before the operator names the world.
        // Named previews keep their original, stricter confirmation contract.
        let name = match data.get("name") {
            None if matches!(op, "preview" | "export" | "validate") => None,
            Some(Value::String(s)) if valid_name(s) => Some(s.as_str()),
            _ => return Err(Error::invalid("Invalid name")),
        };
        catalog.validate(&draft, data["preset"].as_str().map(|_| &data["custom"]))?;
        let file = format!("Map-{}.zip", name.unwrap_or_default());
        if name.is_some()
            && !server
            && files::resolve(&self.root, &format!("game/saves/{file}"))?.is_some()
        {
            return Err(Error(409, "World already exists"));
        }
        let config = generator.options.resolve(data, &draft)?;
        let scenario = data["scenario"].as_str().filter(|s| !s.is_empty());
        let code = data["exchange"].as_str().filter(|s| !s.is_empty());
        if let Some(id) = scenario
            && (!server
                || code.is_some()
                || !generator
                    .scenarios
                    .iter()
                    .any(|item| item["id"] == id && item["multiplayer"] == true))
        {
            return Err(Error::invalid("Unavailable multiplayer scenario"));
        }
        if let Some(code) = code {
            exchange::validate(code)?
        }
        // Validate even on hits. The PNG can be shared within the instance,
        // but every request gets its own session-bound, expiring preview token.
        let inputs_key = json!([
            plan.identity,
            draft,
            data["preset"],
            data["rules"],
            data["custom"],
            scenario,
            code
        ]);
        let binding = json!([data["session_id"], inputs_key]);
        // Freeplay can skip the bitmap. Bind the same checked settings to
        // the session. Scenarios still require a verified converted save.
        if op == "validate" {
            if scenario.is_some() || !draft.creatable() {
                return Err(Error::invalid("Preview required for this map"));
            }
            plan.verify()?;
            return Ok(Job::Done(generator.issue(
                binding,
                name,
                &draft,
                None,
                Value::Null,
                None,
            )));
        }
        let terrain = terrain::Terrain::new(&plan, &config, &draft, code)?;
        let images = terrain.entry(draft.settings.seed);
        if op == "preview" {
            generator.preview = None;
            if scenario.is_none()
                && let Some(image) = images.image()
            {
                let mut hit =
                    generator.issue(binding, name, &draft, scenario, Value::String(image), None);
                hit["cached"] = true.into();
                return Ok(Job::Done(hit));
            }
        } else {
            if !matches!(op, "create" | "export") || !draft.creatable() {
                return Err(Error::invalid("Planet is preview only"));
            }
            if !generator.preview.as_ref().is_some_and(|p| {
                data["preview"] == p.token
                    && p.binding == binding
                    && p.name.as_deref().is_none_or(|n| Some(n) == name)
                    && p.issued.elapsed() < Duration::from_secs(900)
            }) {
                return Err(Error(409, "Preview is stale"));
            }
        }
        let (_job, tmp) = slot::reserve(self)?;
        let (mods, fingerprint) = match plan.prepare(&mut generator, &tmp)? {
            prepare::Prepared::Ready(mods, fp) => (mods, fp),
            prepare::Prepared::Review(_) => return Err(Error::invalid(INVALID)),
        };
        let run = tmp.join("run");
        let engine = plan.engine(&mods, &run, &fingerprint, generator.working.take())?;
        if op == "preview" {
            if let Some(id) = scenario {
                engine
                    .convert_scenario(id)
                    .map_err(|_| Error::invalid("Scenario conversion failed"))?;
                plan.verify()?;
                let converted = retain_scenario(&engine, &self.root)?;
                return Ok(Job::Done(generator.issue(
                    binding,
                    name,
                    &draft,
                    scenario,
                    Value::Null,
                    Some(converted),
                )));
            }
            let reply = reply.ok_or(Error::INTERNAL)?;
            let result = terrain.render(&engine, &run, reply, |png| {
                plan.verify()?;
                images.save(&png);
                Ok(generator.issue(binding, name, &draft, None, png.into(), None))
            });
            drop(engine);
            if !run.join(".runtime-owner").try_exists()? && (result.is_ok() || reply.cancelled()) {
                generator.working = working::retain(self, &run);
            }
            return result.map(Job::Done);
        }
        let install = plan.install;
        let version = plan.version;
        if op == "export" {
            if scenario.is_some() || code.is_some() {
                return Err(Error::invalid(INVALID));
            }
            engine.generate_configured(Some(&config.settings), None, config.rules.as_deref())?;
            return exchange::export(&engine, &run, version).map(Job::Done);
        }
        let provision = server.then(|| self.provision(data)).transpose()?;
        let converted = generator.preview.take().and_then(|p| p.converted);
        drop(generator);
        if let Some((file, hash)) = converted {
            fs::copy(file.path(), engine.world())?;
            if digest(&engine.world())? != hash {
                return Err(Error(409, "Scenario changed since preview"));
            }
            save_archive::validate_publication(&engine.world())
                .map_err(|_| Error::invalid(INVALID))?;
        } else if let Some(code) = code {
            engine.generate_exchange(code, None)?
        } else {
            engine
                .generate_configured(Some(&config.settings), None, config.rules.as_deref())
                .map_err(|_| Error::invalid("World creation failed"))?;
        }
        if inputs(&self.root)? != receipt["inputs"] {
            return Err(Error(409, "Game inputs changed during generation"));
        }
        if game_data(&install)? != fingerprint.data {
            return Err(Error(409, "Game data changed during generation"));
        }
        if let Some(settings) = provision {
            return self.create_child(
                settings,
                &receipt,
                &install,
                &mods,
                &engine.world(),
                &fingerprint,
            );
        }
        self.publish_world(&engine, &file)?;
        Ok(Job::Done(json!({"created":file})))
    }

    fn publish_world(&self, engine: &Instance, file: &str) -> Result<()> {
        let dir = files::directory(&self.root, "game/saves")?;
        let mut stage = tempfile::NamedTempFile::new_in(&dir)?;
        std::io::copy(&mut fs::File::open(engine.world())?, stage.as_file_mut())?;
        stage.as_file().sync_all()?;
        if digest(stage.path())? != digest(&engine.world())? {
            return Err(Error::invalid(INVALID));
        }
        stage
            .persist_noclobber(dir.join(file))
            .map_err(|_| Error(409, "World already exists"))?;
        Ok(())
    }
}

impl Generator {
    fn discover(&mut self, plan: &prepare::Plan<'_>) -> Result<Job> {
        let cache = map_cache::Entry::new(plan.host, "catalog", &json!([2, plan.identity]));
        if let Some((mut restored, mut response)) = cache.load::<(Generator, Value)>() {
            if self
                .catalog
                .as_ref()
                .is_some_and(|(_, key, _)| *key == plan.identity)
            {
                restored.prepared = self.prepared.take();
                restored.working = self.working.take();
            }
            *self = restored;
            response["cached"] = true.into();
            return Ok(Job::Done(response));
        }
        *self = Self::default();
        let (_job, tmp) = slot::reserve(plan.host)?;
        let (mods, fingerprint) = match plan.prepare(self, &tmp)? {
            prepare::Prepared::Ready(mods, fp) => (mods, fp),
            prepare::Prepared::Review(response) => return Ok(Job::Done(response)),
        };
        let run = tmp.join("run");
        let engine = plan.engine(&mods, &run, &fingerprint, None)?;
        plan.host.discovery_stage("Reading Factorio map settings");
        engine
            .dump_prototypes()
            .map_err(|_| Error::invalid("Discovery failed"))?;
        let raw = Catalog::dump(&run)?;
        let catalog = Catalog::from_dump(&raw)?;
        let mut result = json!({"catalog":catalog});
        if plan.data["new_server"] == true {
            self.describe(&plan.install, &mods, plan.version, &run, &mut result)?;
        }
        self.options = options::Options::discover(&raw, &mut result["catalog"]);
        plan.verify()?;
        drop(engine);
        self.working = working::retain(plan.host, &run);
        self.catalog = Some((catalog, plan.identity.clone(), fingerprint));
        cache.save(&(&*self, &result));
        Ok(Job::Done(result))
    }

    fn issue(
        &mut self,
        binding: Value,
        name: Option<&str>,
        draft: &Draft,
        scenario: Option<&str>,
        image: Value,
        converted: Option<(tempfile::NamedTempFile, String)>,
    ) -> Value {
        let token = crypto::token();
        let creatable = draft.creatable();
        self.preview = Some(Preview {
            token: token.clone(),
            binding,
            name: name.map(str::to_owned),
            issued: Instant::now(),
            converted,
        });
        json!({"preview":token,"image":image,"scenario":scenario,"creatable":creatable})
    }

    fn describe(
        &mut self,
        install: &Path,
        mods: &Path,
        version: &str,
        run: &Path,
        result: &mut Value,
    ) -> Result<()> {
        self.scenarios = scenarios::discover(install, mods, version)?;
        result["catalog"]["scenarios"] = json!(self.scenarios);
        self.declarations = declarations(run)?;
        if self.declarations.as_object().is_some_and(|m| !m.is_empty()) {
            result["catalog"]["startup"] = crate::workshop::settings::startup(
                mods,
                version,
                &self.declarations,
                &Value::Null,
            )?;
        }

        Ok(())
    }
}

fn retain_scenario(engine: &Instance, root: &Path) -> Result<(tempfile::NamedTempFile, String)> {
    // Retain only the exact verified scenario save, never its temporary installation or mods.

    let mut file = tempfile::NamedTempFile::new_in(root)?;
    std::io::copy(&mut fs::File::open(engine.world())?, file.as_file_mut())?;
    let hash = digest(&engine.world())?;
    if digest(file.path())? != hash {
        return Err(Error::invalid(INVALID));
    }
    Ok((file, hash))
}
