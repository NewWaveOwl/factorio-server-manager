//! One private host per state directory. Only stage reads the imported lab.
//! Reopening never recopies a world or falls back to another server.
mod content;
mod discovery;
mod edition;
mod exchange;
mod maintenance;
mod map_cache;
mod memory;
mod monitor;
mod retirement;
mod saved;
mod scenarios;
mod servers;
pub(crate) use servers::Job;
mod worlds;
use std::collections::BTreeMap;
mod ticket;
use super::{Error, HELP, Result, crypto, release, store};
use crate::{
    inspect::{Catalog, Config, files},
    tree::{self, Tree},
};
use serde_json::{Value, json};
use server_runtime::{
    Selection,
    fleet::{Fleet, Policy},
    instance::Instance,
};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsString,
    fs,
    net::SocketAddrV4,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

const INVALID: &str = "Staged installation mismatch";
fn digest(path: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    std::io::copy(&mut fs::File::open(path)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

fn inputs(root: &Path) -> Result<Value> {
    inputs_with_mods(
        root,
        Tree::read(&files::directory(root, "game/mods")?)?.key(),
        None,
    )
}

fn inputs_with_mods(root: &Path, mods: String, bin: Option<&Tree>) -> Result<Value> {
    let binary = format!("install/bin/x64/factorio{}", std::env::consts::EXE_SUFFIX);
    let mut inputs = json!({"location":root,"mods":mods});
    for name in [
        "game/config.ini",
        "game/server-settings.json",
        binary.as_str(),
    ] {
        let path = files::file(root, name, INVALID)?;
        inputs[name] = if let Some(tree) = bin
            && name == binary
            && let Some(hash) = tree.file_digest(name.strip_prefix("install/bin/").unwrap())
        {
            hash.into()
        } else {
            digest(&path)?.into()
        };
    }
    if let Some(path) = files::resolve(root, "game/server-adminlist.json")? {
        inputs["admins"] = digest(&path)?.into();
    }
    Ok(inputs)
}

pub async fn stage(lab: &Path, root: &Path, id: &str, memory: u32) -> Result<Value> {
    let lab = tree::source(lab)?;
    let root = tree::outside(&lab, root)?;
    // initialize verifies the entire published import before returning its ordered IDs.
    let dashboard = store::initialize(&root, Some(&lab), None, false).await?;
    release::check(&root).await?;
    let snapshot = files::directory(&lab, "ready/snapshot")?;
    let cfg: Config = files::json(&snapshot, "conf.json", INVALID)?;
    let catalog: Catalog = files::json(
        &snapshot,
        &format!("{}/servers.json", cfg.servers_root),
        INVALID,
    )?;
    let (index, server) = catalog
        .servers
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .find(|(_, s)| s.id == id)
        .ok_or(Error::invalid("Unknown Go instance"))?;
    let intent: Value = files::json(&snapshot, "rehearsal-intent.json", INVALID)?;
    let target = &intent["servers"][id];
    let endpoint = format!(
        "{}:{}",
        target["bind_ip"].as_str().unwrap_or_default(),
        target["port"]
    );
    let selection = match server.last_save.as_str() {
        "" | "Load Latest" => Selection::Latest,
        name => Selection::Named(name.into()),
    };
    let directory = |key: &str| files::directory(&snapshot, &server.paths[key]);
    let save = server_runtime::select_save(&directory("saves_dir")?, &selection)?;
    let game = root.join("game");
    let install = root.join("install");
    let version = directory("version_dir")?;
    let binary = format!("bin/x64/factorio{}", std::env::consts::EXE_SUFFIX);
    if version.join(binary) != snapshot.join(&server.paths["factorio_binary"]) {
        return Err(Error::invalid(
            "Catalog binary does not match this platform",
        ));
    }
    Tree::read(&version)?.copy(&version, &install)?;
    let instance = Instance::create(&install, &directory("mods_dir")?, &game, memory)?;
    fs::copy(&save, instance.world())?;
    save_archive::validate_publication(&instance.world())
        .map_err(|_| Error::invalid("Unusable selected save"))?;
    let source = digest(&save)?;
    if source != digest(&instance.world())? {
        return Err(Error::invalid(INVALID));
    }
    if let Some(ini) = files::resolve(&directory("root")?, "config/config.ini")? {
        let target = game.join("config.ini");
        fs::copy(ini, &target)?;
        // The generated INI uses Factorio-compatible paths without Windows verbatim prefixes.
        let root_path = Path::new(
            root.to_str()
                .ok_or(Error::invalid(INVALID))?
                .trim_start_matches(r"\\?\"),
        );
        crate::migration::policy::rebase_ini(
            &target,
            &root_path.join("game"),
            &root_path.join("install/data"),
        )?;
    }
    for name in ["server-settings.json", "server-adminlist.json"] {
        if let Some(path) = files::resolve(&directory("root")?, &format!("config/{name}"))? {
            fs::copy(path, game.join(name))?;
        }
    }
    fs::create_dir(root.join("backups"))?;
    let receipt = json!({"schema":1,"instance":dashboard["instances"][index],"version":server.version,
        "memory":memory,"endpoint":endpoint,"inputs":inputs(&root)?,"world":source});
    let mut file = fs::File::create_new(root.join("host.json"))?;
    serde_json::to_writer(&mut file, &receipt)?;
    file.sync_all()?;
    Ok(
        json!({"instance":receipt["instance"],"version":server.version,"save_sha256":source,"activated":false}),
    )
}

struct Activity {
    selected: String,
    revision: String,
    pending: Option<String>,
    discovery: Option<discovery::Discovery>,
    preview: Option<worlds::Cancellation>,
    cancelled_previews: std::collections::BTreeSet<(String, String)>,
    last: String,
    backup: Option<u64>,
}
pub struct Host {
    pub id: String,
    pub activated: bool,
    pub primary: bool,
    retirement: retirement::Guard,
    address: String,
    game_name: Option<String>,
    children: Mutex<BTreeMap<String, servers::Slot>>,
    generator: Mutex<worlds::Generator>,
    previews: worlds::Worker,
    maps: map_cache::Cache,
    expansion: edition::Expansion,
    content: Mutex<Option<content::CatalogCache>>,
    mod_change: Mutex<Value>,
    fleet: Fleet,
    monitor: monitor::Monitor,
    portal_gate: tokio::sync::Mutex<()>,
    root: PathBuf,
    activity: Mutex<Activity>,
    reports: Option<saved::Reports>,
    interval: Duration,
    autostart: bool,
}
struct HostOptions {
    maps: map_cache::Cache,
    expansion: edition::Expansion,
    interval: u32,
    reports: bool,
    autostart: bool,
    primary: bool,
    history: monitor::SharedHistory,
}

impl Host {
    fn child_options(&self, maps: map_cache::Cache) -> HostOptions {
        HostOptions {
            maps,
            interval: self.interval.as_secs() as u32,
            reports: self.reports.is_some(),
            autostart: false,
            primary: false,
            expansion: Default::default(),
            history: self.monitor.history.clone(),
        }
    }

    pub async fn open(
        root: &Path,
        store: &store::Store,
        interval: u32,
        args: &[OsString],
    ) -> Result<Arc<Self>> {
        let root = tree::source(root)?;
        let receipt = maintenance::open(&root)?;
        let maps = map_cache::Cache::new(store.key, &root);
        let (args, autostart) = match args {
            [rest @ .., flag] if flag == "--autostart" => (rest, true),
            _ => (args, false),
        };
        let (args, reports) = match args {
            [rest @ .., flag] if flag == "--save-reports" => (rest, true),
            _ => (args, false),
        };
        let (args, expansion) = match args {
            [rest @ .., flag, path] if flag == "--expansion" => (
                rest,
                edition::Expansion::configure(&root, Path::new(path), &receipt, &maps)?,
            ),
            _ => (args, Default::default()),
        };
        let endpoint = match args {
            [] => None,
            [flag, address]
                if flag == "--activate" && address.to_str() == receipt["endpoint"].as_str() =>
            {
                Some(
                    address
                        .to_str()
                        .and_then(|s| s.parse::<SocketAddrV4>().ok())
                        .ok_or(Error::invalid(HELP))?,
                )
            }
            _ => {
                return Err(Error::invalid(
                    "Activation must match the imported game address",
                ));
            }
        };
        let id = receipt["instance"]
            .as_str()
            .ok_or(Error::invalid(INVALID))?
            .to_owned();
        if receipt["schema"] != 1
            || !store.instances.contains_key(&id)
            || receipt["inputs"] != maps.inputs(&root)?
        {
            return Err(Error::invalid(INVALID));
        }
        let host = Self::load(
            root.clone(),
            &receipt,
            endpoint,
            HostOptions {
                interval,
                reports,
                autostart,
                maps,
                primary: true,
                expansion,
                history: monitor::history(&root).await?,
            },
        )?;
        let mut ports = BTreeMap::new();
        for port in store
            .instances
            .values()
            .filter_map(|i| i.summary.child_port)
        {
            *ports.entry(port).or_insert(0usize) += 1;
        }
        for (child_id, info) in &store.instances {
            let Some(port) = info.summary.child_port else {
                continue;
            };
            // Never choose a winner for conflicting registrations. Keep every
            // unavailable child's identity and port reserved until repaired.
            let child = if ports[&port] == 1 {
                host.open_child(child_id, port).ok()
            } else {
                None
            };
            host.children
                .lock()
                .unwrap()
                .insert(child_id.clone(), servers::Slot { port, host: child });
        }
        Ok(host)
    }

    pub fn find(self: &Arc<Self>, id: &str) -> Option<Arc<Self>> {
        if self.id == id {
            Some(self.clone())
        } else {
            self.children.lock().unwrap().get(id)?.host.clone()
        }
    }

    pub fn status_for(self: &Arc<Self>, id: &str) -> Option<Value> {
        if let Some(host) = self.find(id) {
            return Some(host.status());
        }
        self.children.lock().unwrap().contains_key(id).then(|| {
            json!({
                "source":"host","state":"unavailable","recovery_required":true
            })
        })
    }

    fn load(
        root: PathBuf,
        receipt: &Value,
        endpoint: Option<SocketAddrV4>,
        options: HostOptions,
    ) -> Result<Arc<Self>> {
        let HostOptions {
            maps,
            interval,
            reports,
            autostart,
            primary,
            expansion,
            history,
        } = options;
        let id = receipt["instance"]
            .as_str()
            .ok_or(Error::invalid(INVALID))?
            .to_owned();
        let memory = receipt["memory"]
            .as_u64()
            .and_then(|n| n.try_into().ok())
            .ok_or(Error::invalid(INVALID))?;
        let game = files::directory(&root, "game")?;
        files::directory(&game, "saves")?;
        files::directory(&root, "backups")?;
        let instance = Instance::open_staged(
            &files::directory(&root, "install")?,
            &game,
            memory,
            endpoint,
        )?;
        let settings: Value = files::json(&root, "game/server-settings.json", INVALID)?;
        let game_name = settings["name"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "Isolated lab")
            .map(str::to_owned);
        let selected = worlds::selection(&root)?;
        let mut fleet = Fleet::default();
        fleet.register(
            &id,
            instance,
            Selection::Named(selected.clone()),
            Policy::default(),
        )?;
        let host = Arc::new(Self {
            id,
            activated: endpoint.is_some(),
            game_name,
            primary,
            expansion,
            address: receipt["endpoint"]
                .as_str()
                .ok_or(Error::invalid(INVALID))?
                .into(),
            children: Mutex::default(),
            maps,
            retirement: retirement::Guard::new(&root),
            generator: Mutex::default(),
            previews: worlds::Worker::default(),
            content: Mutex::default(),
            mod_change: Mutex::new(receipt["mod_change"].clone()),
            fleet,
            monitor: monitor::Monitor::new(memory, history),
            portal_gate: Default::default(),
            root,
            reports: reports.then(|| saved::Reports::new(memory)),
            activity: Mutex::new(Activity {
                selected,
                revision: crypto::token(),
                pending: None,
                discovery: None,
                preview: None,
                cancelled_previews: Default::default(),
                last: String::new(),
                backup: None,
            }),
            interval: Duration::from_secs(interval.into()),
            autostart,
        });
        worlds::recover_slots(&host);
        Ok(host)
    }
}
