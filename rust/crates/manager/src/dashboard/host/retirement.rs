//! Owner-only child retirement. Detach a verified directory before committing
//! removal. Never unlink anything in the child's original namespace.
use super::*;
use server_runtime::State;
use std::sync::{RwLock, RwLockReadGuard};
use worlds::identity::{Id, identity};

const CHANGED: Error = Error(409, "Server changed or busy. Review deletion again");

pub(super) struct Guard {
    root: Option<Id>,
    retired: RwLock<bool>,
}
impl Guard {
    pub fn new(path: &Path) -> Self {
        Self {
            root: identity(path),
            retired: Default::default(),
        }
    }
    pub fn read(&self) -> Result<RwLockReadGuard<'_, bool>> {
        let lease = self.retired.read().unwrap();
        if *lease {
            return Err(CHANGED);
        }
        Ok(lease)
    }
}

fn detached(id: &str) -> String {
    format!(".retiring-{id}")
}

// A committed deletion no longer has an instances row and cannot reach here.
// On an interrupted transaction restore only a matching child, never overwrite.
pub(super) fn recover(root: &Path, id: &str) -> Result<()> {
    let parent = files::directory(root, "servers")?;
    if files::resolve(&parent, id)?.is_none() && files::resolve(&parent, &detached(id))?.is_some() {
        let old = files::directory(&parent, &detached(id))?;
        let receipt: Value = files::json(&old, "host.json", INVALID)?;
        if receipt["instance"] != id || receipt["inputs"]["location"] != json!(parent.join(id)) {
            return Err(CHANGED);
        }
        fs::rename(old, parent.join(id))?;
    }
    Ok(())
}

#[derive(Default)]
struct Usage {
    bytes: u64,
    backups: u64,
    hash: Sha256,
}
impl Usage {
    fn walk(&mut self, root: &Path, prefix: &str) -> Result<()> {
        let mut names = fs::read_dir(root.join(prefix))?
            .map(|entry| {
                entry?
                    .file_name()
                    .into_string()
                    .map_err(|_| std::io::ErrorKind::InvalidData.into())
            })
            .collect::<std::io::Result<Vec<_>>>()?;
        names.sort();
        for name in names {
            if name == ".runtime-owner" {
                return Err(CHANGED);
            }
            let relative = format!("{prefix}{name}");
            let path = files::resolve(root, &relative)?.ok_or(CHANGED)?;
            let meta = fs::symlink_metadata(&path)?;
            let stamp = identity(&path).ok_or(CHANGED)?;
            self.hash.update(serde_json::to_vec(&(
                &relative,
                stamp,
                meta.len(),
                meta.modified()?,
            ))?);
            if meta.is_dir() {
                self.walk(root, &format!("{relative}/"))?;
            } else if meta.is_file() {
                self.bytes += meta.len();
                if relative.starts_with("backups/") {
                    self.backups += meta.len()
                }
            } else {
                return Err(CHANGED);
            }
        }
        Ok(())
    }
}

impl Host {
    fn verify_child(&self, parent: &Path, name: &str) -> Result<PathBuf> {
        let dir = files::directory(parent, name)?;
        if self.primary || identity(&dir).ok_or(CHANGED)? != self.retirement.root.ok_or(CHANGED)? {
            return Err(CHANGED);
        }
        let receipt: Value = files::json(&dir, "host.json", INVALID)?;
        if receipt["instance"] != self.id
            || receipt["inputs"]["location"] != json!(self.root)
            || files::resolve(&dir, "game/.runtime-owner")?.is_some()
        {
            return Err(CHANGED);
        }
        Ok(dir)
    }

    fn review_or_detach(&self, parent: &Path, name: &str, data: &Value) -> Result<Value> {
        let mut retired = self.retirement.retired.try_write().map_err(|_| CHANGED)?;
        let deleting = data["operation"] == "delete-server";
        let keep = data["keep_backups"].as_bool().ok_or(CHANGED)?;
        {
            let activity = self.activity.lock().unwrap();
            if *retired
                || activity.revision != data["revision"]
                || activity.pending.as_deref() != deleting.then_some("delete-server")
                || self.fleet.status(&self.id)?.state != State::Stopped
            {
                return Err(CHANGED);
            }
        }
        let mut generator = self.generator.try_lock().map_err(|_| CHANGED)?;
        let root = self.verify_child(parent, &self.id)?;
        files::directory(&root, "backups")?;
        let mut usage = Usage::default();
        usage.walk(&root, "")?;
        let scope = json!([
            "remove-child-v1",
            self.id,
            name,
            data["session_id"],
            data["revision"],
            keep,
            format!("{:x}", usage.hash.finalize())
        ])
        .to_string();
        if !deleting {
            let proof = crypto::seal(
                &self.maps.key,
                &scope,
                &crate::dashboard::now().to_le_bytes(),
            )?;
            return Ok(
                json!({"review_server":proof,"name":name,"keep_backups":keep,
                "bytes":if keep{usage.bytes-usage.backups}else{usage.bytes},"backup_bytes":usage.backups}),
            );
        }
        let proof = data["review_server"].as_str().ok_or(CHANGED)?;
        let time = crypto::unseal(&self.maps.key, &scope, proof).map_err(|_| CHANGED)?;
        let then = u64::from_le_bytes(time.try_into().map_err(|_| CHANGED)?);
        let target = detached(&self.id);
        if data["confirm_name"] != name
            || crate::dashboard::now().abs_diff(then) > 300
            || files::resolve(parent, &target)?.is_some()
            || (keep && files::resolve(parent, &format!("retained-{}", self.id))?.is_some())
        {
            return Err(CHANGED);
        }
        // Release Windows watches before the directory rename.
        self.maps.close_watches();
        self.content.lock().unwrap().take();
        *generator = Default::default();
        self.verify_child(parent, &self.id)?;
        if let Some(reports) = &self.reports {
            reports.release();
        }
        self.fleet.retire_stopped(&self.id)?;
        *retired = true;
        fs::rename(root, parent.join(&target))?;
        self.verify_child(parent, &target)?;
        Ok(Value::Null)
    }

    fn dispose(&self, parent: &Path, keep: bool) -> Result<()> {
        let dir = self.verify_child(parent, &detached(&self.id))?;
        if keep {
            let target = format!("retained-{}", self.id);
            if files::resolve(parent, &target)?.is_some() {
                return Err(CHANGED);
            }
            fs::rename(files::directory(&dir, "backups")?, parent.join(target))?;
        }
        let dir = self.verify_child(parent, &detached(&self.id))?;
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    pub async fn retire(
        &self,
        mut store: tokio::sync::MutexGuard<'_, store::Store>,
        child: Arc<Self>,
        actor: &str,
        data: Value,
    ) -> Result<Value> {
        let id = child.id.clone();
        let server = store.instances.get(&id).ok_or(Error::DENIED)?;
        if !self.primary
            || child.primary
            || server.summary.child_port.is_none()
            || !crypto::valid_digest(&id)
        {
            return Err(Error::DENIED);
        }
        let name = server.summary.name.clone();
        let keep = data["keep_backups"].as_bool().ok_or(CHANGED)?;
        let parent = files::directory(&self.root, "servers")?;
        let worker = child.clone();
        let folder = parent.clone();
        let port = server.summary.child_port.ok_or(Error::DENIED)?;
        if data["operation"] == "review-server" {
            drop(store);
            return tokio::task::spawn_blocking(move || {
                worker.review_or_detach(&folder, &name, &data)
            })
            .await
            .map_err(|_| Error::INTERNAL)?;
        }
        let _ticket =
            child.reserve_world("delete-server", data["revision"].as_str().ok_or(CHANGED)?)?;
        let mut tx = sqlx::Connection::begin(&mut store.db).await?;
        if sqlx::query("DELETE FROM instances WHERE id=?")
            .bind(&id)
            .execute(&mut *tx)
            .await?
            .rows_affected()
            != 1
        {
            return Err(CHANGED);
        }
        for table in ["telemetry_head", "telemetry_points", "telemetry_runs"] {
            sqlx::query(&format!("DELETE FROM {table} WHERE instance=?"))
                .bind(&id)
                .execute(&mut *tx)
                .await?;
        }
        sqlx::query("INSERT INTO audit VALUES(?,?,?,?,?,?)")
            .bind(crate::dashboard::now() as i64)
            .bind(&id)
            .bind(actor)
            .bind("delete-server")
            .bind(200)
            .bind(json!({"keep_backups":keep}).to_string())
            .execute(&mut *tx)
            .await?;
        let staged =
            tokio::task::spawn_blocking(move || worker.review_or_detach(&folder, &name, &data))
                .await
                .map_err(|_| Error::INTERNAL)?;
        if let Err(error) = staged {
            tx.rollback().await?;
            // An external Windows handle can block rename after we released
            // our runtime pins. Recover only the exact, still registered child.
            if *child.retirement.retired.read().unwrap()
                && child.verify_child(&parent, &id).is_ok()
                && let Ok(reopened) = self.open_child(&id, port)
                && reopened.retirement.root == child.retirement.root
            {
                self.children.lock().unwrap().insert(
                    id,
                    servers::Slot {
                        port,
                        host: Some(reopened.clone()),
                    },
                );
                reopened.begin();
            }
            return Err(error);
        }
        tx.commit().await?;
        store.order.retain(|key| key != &id);
        store.instances.remove(&id);
        self.children.lock().unwrap().remove(&id);
        drop(store);
        let clean = tokio::task::spawn_blocking(move || child.dispose(&parent, keep))
            .await
            .is_ok_and(|r| r.is_ok());
        Ok(json!({"deleted_server":true,"cleanup_pending":!clean,"kept_backups":keep}))
    }
}
