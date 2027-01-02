//! Each additional host has a private install, game directory, port and owner.
use super::*;
use crate::dashboard::{
    access::{self, Account, Profile},
    catalog,
    store::Store,
};

pub(crate) enum Job {
    Done(Value),
    Register(Box<Child>),
}
pub(crate) struct Child {
    host: Arc<Host>,
    instance: catalog::Instance,
    directory: tempfile::TempDir,
}

pub(super) struct Slot {
    pub port: u16,
    pub host: Option<Arc<Host>>,
}

pub(super) struct Provision {
    name: String,
    port: u16,
    address: SocketAddrV4,
    cap: u32,
    players: u64,
    game_password: String,
    profile: Profile,
}

impl Host {
    pub(super) fn open_child(&self, id: &str, port: u16) -> Result<Arc<Host>> {
        if !crypto::valid_digest(id) {
            return Err(Error::invalid(INVALID));
        }
        retirement::recover(&self.root, id)?;
        let root = files::directory(&self.root, &format!("servers/{id}"))?;
        let child = maintenance::open(&root)?;
        let maps = map_cache::Cache::new(self.maps.key, &root);
        let address = self.child_address(port)?;
        if child["schema"] != 1
            || child["instance"] != id
            || child["endpoint"] != address.to_string()
            || child["inputs"] != maps.inputs(&root)?
        {
            return Err(Error::invalid(INVALID));
        }
        Self::load(
            root,
            &child,
            self.activated.then_some(address),
            self.child_options(maps),
        )
    }

    pub(super) fn next_port(&self) -> Option<u16> {
        let port = self.address.parse::<SocketAddrV4>().ok()?.port();
        let children = self.children.lock().unwrap();
        let used: Vec<_> = children.values().map(|slot| slot.port).collect();
        (port.max(1023).saturating_add(1)..=u16::MAX)
            .chain(1024..port)
            .find(|p| *p != port && !used.contains(p))
    }

    pub(super) fn child_address(&self, port: u16) -> Result<SocketAddrV4> {
        let mut address = self
            .address
            .parse::<SocketAddrV4>()
            .map_err(|_| Error::invalid(INVALID))?;
        if port < 1024 || address.port() == port {
            return Err(Error::invalid("Choose another UDP port"));
        }
        address.set_port(port);
        Ok(address)
    }

    pub(super) fn provision(&self, data: &Value) -> Result<Provision> {
        let field = |k: &str| {
            data[k]
                .as_str()
                .ok_or(Error::invalid("Missing server settings"))
        };
        let name = field("name")?;
        let port = data["port"]
            .as_u64()
            .and_then(|n| u16::try_from(n).ok())
            .ok_or(Error::invalid("Invalid port"))?;
        let address = self.child_address(port)?;
        {
            let children = self.children.lock().unwrap();
            if children.len() >= 32 {
                return Err(Error(409, "Server limit reached"));
            }
            if children.values().any(|slot| slot.port == port) {
                return Err(Error::PORT_BUSY);
            }
        }
        let cap = data["memory"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or(Error::invalid("Invalid memory limit"))?;
        let cap = memory::Limits::current().resolve(cap)?;
        let players = data["players"]
            .as_u64()
            .filter(|n| *n <= 65535)
            .ok_or(Error::invalid("Invalid player limit"))?;
        let user = access::username(field("username")?)?;
        let password = field("password")?;
        let game_password = field("game_password")?;
        if password != field("confirm")?
            || game_password == password
            || !(8..=128).contains(&game_password.len())
            || game_password.chars().any(char::is_control)
        {
            return Err(Error::invalid("Check the owner and game passwords"));
        }
        let mut profile = Profile::default();
        profile.policy.mode = "private".into();
        profile
            .accounts
            .insert(user, Account::new("owner", crypto::password(password)?));
        Ok(Provision {
            name: name.into(),
            port,
            address,
            cap,
            players,
            game_password: game_password.into(),
            profile,
        })
    }

    pub(super) fn create_child(
        &self,
        provision: Provision,
        receipt: &Value,
        install: &Path,
        mods: &Path,
        world: &Path,
        fingerprint: &worlds::Fingerprint,
    ) -> Result<Job> {
        let Provision {
            name,
            port,
            address,
            cap,
            players,
            game_password,
            profile,
        } = provision;
        let version = receipt["version"].as_str().ok_or(Error::invalid(INVALID))?;
        if files::resolve(&self.root, "servers")?.is_none() {
            fs::create_dir(self.root.join("servers"))?
        }
        let parent = files::directory(&self.root, "servers")?;
        let id = crypto::token();
        let directory = tempfile::Builder::new()
            .prefix(&id)
            .rand_bytes(0)
            .tempdir_in(parent)?;
        let root = tree::source(directory.path())?;
        let copy = root.join("install");
        if self.expansion.is_external(install) {
            // An external install can also contain a user profile and saves.
            fs::create_dir(&copy)?;
            for name in ["bin", "data"] {
                let source = files::directory(install, name)?;
                // Reuse the verified source manifest. Tree::copy still hashes
                // every destination file and rejects any mismatch.
                self.maps
                    .verified(&source)?
                    .0
                    .copy(&source, &copy.join(name))?;
            }
        } else {
            Tree::read(install)?.copy(install, &copy)?;
        }
        if worlds::game_data(&copy)? != fingerprint.data {
            return Err(Error(409, "Game data changed during server creation"));
        }
        let game = root.join("game");
        let instance = fingerprint.instance(&copy, mods, &game, cap)?;
        let path = game.join("server-settings.json");
        let mut settings: Value = serde_json::from_slice(&fs::read(&path)?)?;
        settings["name"] = name.clone().into();
        settings["max_players"] = players.into();
        settings["game_password"] = game_password.into();
        settings["autosave_interval"] = 5.into();
        fs::write(path, serde_json::to_vec(&settings)?)?;
        fs::copy(world, instance.world())?;
        fs::OpenOptions::new()
            .write(true)
            .open(instance.world())?
            .sync_all()?;
        if digest(&instance.world())? != digest(world)? {
            return Err(Error::invalid(INVALID));
        }
        fs::create_dir(root.join("backups"))?;
        // The primary can change while the installation is copied. Publish
        // only the pack bound to the preview and describe that same copy.
        let copied = inputs(&root)?;
        if copied["mods"] != fingerprint.mods {
            return Err(worlds::MOD_CONFLICT);
        }
        let active = crate::mods::active(&copy, &files::directory(&root, "game/mods")?, version)?;
        let receipt = json!({"schema":1,"instance":id,"version":version,"memory":cap,"endpoint":address.to_string(),
            "inputs":copied,"world":digest(world)?});
        let file = fs::File::create_new(root.join("host.json"))?;
        serde_json::to_writer(&file, &receipt)?;
        file.sync_all()?;
        let maps = map_cache::Cache::new(self.maps.key, &root);
        let host = Host::load(
            root,
            &receipt,
            self.activated.then_some(address),
            self.child_options(maps),
        )?;
        let instance = catalog::Instance {
            summary: catalog::Summary::child(name, version.into(), port, active),
            profile,
            icons: Default::default(),
        };
        Ok(Job::Register(Box::new(Child {
            host,
            instance,
            directory,
        })))
    }

    pub async fn register_child(&self, store: &mut Store, child: Box<Child>) -> Result<Value> {
        let Child {
            host,
            instance,
            directory,
        } = *child;
        let id = host.id.clone();
        let port = instance.summary.child_port.ok_or(Error::invalid(INVALID))?;
        // Only a committed row makes a directory discoverable. Keep the directory on
        // ambiguous commit errors to avoid removing a published server.
        let mut tx = sqlx::Connection::begin(&mut store.db).await?;
        sqlx::query("INSERT INTO instances VALUES(?,?,?)")
            .bind(&id)
            .bind(serde_json::to_string(&instance.summary)?)
            .bind(serde_json::to_string(&instance.profile)?)
            .execute(&mut *tx)
            .await?;
        let _ = directory.keep();
        tx.commit().await?;
        store.order.push(id.clone());
        store.instances.insert(id.clone(), instance);
        self.children.lock().unwrap().insert(
            id.clone(),
            Slot {
                port,
                host: Some(host.clone()),
            },
        );
        host.begin();
        Ok(json!({"instance":id,"created_server":true}))
    }
}
