use super::*;
use server_runtime::{
    State,
    fleet::{Action, Outcome},
};

/// Hold the reservation across the audit transaction. If the commit fails,
/// dropping the ticket releases the slot without starting the operation.
pub(crate) struct Ticket {
    host: Arc<Host>,
    operation: String,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let mut activity = self.host.activity.lock().unwrap();
        activity.pending = None;
        activity.preview = None;
        activity.cancelled_previews.clear();
        activity.revision = crypto::token();
    }
}

impl Ticket {
    pub fn dispatch(self) {
        tokio::task::spawn_blocking(move || {
            let result = self.execute();
            let mut activity = self.host.activity.lock().unwrap();
            activity.last = match result {
                Ok(()) => {
                    if self.operation == "backup" {
                        activity.backup = Some(crate::dashboard::now());
                    }
                    format!("Completed · {}", self.operation)
                }
                Err(_) => format!(
                    "Failed · {}. Check the game and storage before retrying.",
                    self.operation
                ),
            };
        });
    }

    fn execute(&self) -> Result<()> {
        let host = &self.host;
        let action = match self.operation.as_str() {
            // A retry can only probe the child. It must never reach the launch
            // path, even if that child exited during the audit transaction.
            "retry" => return host.fleet.retry_readiness(&host.id).map_err(Error::from),
            "start" => Action::Start,
            "stop" => Action::Stop,
            "restart" => Action::Restart,
            "save" | "backup" => Action::Save,
            _ => return Err(Error::DENIED),
        };
        if matches!(action, Action::Start | Action::Restart) {
            host.monitor.reset();
            let receipt: Value = files::json(&host.root, "host.json", INVALID)?;
            let selected = worlds::selection(&host.root)?;
            if receipt["inputs"] != inputs(&host.root)?
                || host.activity.lock().unwrap().selected != selected
                || (matches!(action, Action::Start)
                    && host.fleet.status(&host.id)?.selection != Selection::Named(selected))
            {
                return Err(Error::invalid(INVALID));
            }
        }
        if host.fleet.execute(&host.id, action)? == Outcome::Skipped {
            return Err(Error::DENIED);
        }
        if self.operation == "backup" {
            let name = host.activity.lock().unwrap().selected.clone();
            backup(&host.root, &name)?;
        }
        Ok(())
    }
}

pub(super) fn backup(root: &Path, name: &str) -> Result<()> {
    let source = files::file(root, &format!("game/saves/{name}"), INVALID)?;
    let dir = files::directory(root, "backups")?;
    let mut stage = tempfile::NamedTempFile::new_in(&dir)?;
    std::io::copy(&mut fs::File::open(&source)?, stage.as_file_mut())?;
    stage.as_file().sync_all()?;
    save_archive::validate_publication(stage.path()).map_err(|_| Error::invalid(INVALID))?;
    if digest(stage.path())? != digest(&source)? {
        return Err(Error::invalid(INVALID));
    }
    let name = format!("{}-{}.zip", crate::dashboard::now(), crypto::token());
    stage
        .persist_noclobber(dir.join(name))
        .map_err(|_| Error::INTERNAL)?;
    Ok(())
}

impl Host {
    pub fn status(&self) -> Value {
        let activity = self.activity.lock().unwrap();
        // Fleet uses try_lock. Once a ticket is reserved a WebSocket poll must
        // never take the process lock ahead of the admitted command.
        let state = match activity.pending.as_deref() {
            Some("start" | "retry") => State::Starting,
            Some("stop") => State::Stopping,
            Some("save" | "backup") => State::Saving,
            Some("restart") => State::Unknown,
            _ => self
                .fleet
                .status(&self.id)
                .map_or(State::Unknown, |s| s.state),
        };
        let mut status = json!({"source":"host","state":format!("{state:?}").to_lowercase(),
            "revision":activity.revision,"pending":activity.pending,"result":activity.last,
            "selected":activity.selected,"last_backup":activity.backup});
        if activity.pending.as_deref() == Some("discover")
            && let Some(job) = &activity.discovery
        {
            status["discovery"] = job.progress();
        }
        if state == State::Running {
            self.monitor.attach(&mut status);
        }
        drop(activity);
        if let Some(reports) = &self.reports {
            reports.attach(self, &mut status);
        }
        status
    }

    pub fn reserve(self: &Arc<Self>, operation: &str, revision: &str) -> Result<Ticket> {
        let mut activity = self.activity.lock().unwrap();
        if activity.pending.is_some() || activity.revision != revision {
            return Err(Error(409, "Game changed or busy. Refresh first"));
        }
        let state = self.fleet.status(&self.id)?.state;
        if !matches!(
            (state, operation),
            (
                State::Running | State::Starting,
                "save" | "stop" | "restart" | "backup"
            ) | (State::Stopped | State::Failed, "start")
                | (State::Starting, "retry")
        ) {
            return Err(Error(409, "Operation unavailable"));
        }
        activity.pending = Some(operation.into());
        Ok(Ticket {
            host: self.clone(),
            operation: operation.into(),
        })
    }

    pub fn reserve_world(self: &Arc<Self>, op: &str, revision: &str) -> Result<Ticket> {
        let mut activity = self.activity.lock().unwrap();
        if activity.pending.is_some() || activity.revision != revision {
            return Err(Error(409, "Refresh the game state first"));
        }
        let state = self.fleet.status(&self.id)?.state;
        // Fleet reports Failed only after reaping the child. Any remaining
        // ownership marker makes the state Unknown, including at select time.
        let allowed = if op == "delete-server" {
            !self.primary && state == State::Stopped
        } else if op == "delete-backups" {
            matches!(state, State::Running | State::Stopped | State::Failed)
        } else if matches!(
            op,
            "switch" | "disable-mods" | "restore-mods" | "delete-saves"
        ) {
            matches!(state, State::Stopped | State::Failed)
        } else {
            matches!(state, State::Running | State::Stopped)
        };
        if !allowed {
            return Err(Error(409, "Stop the game before changing worlds or mods"));
        }
        activity.discovery = None;
        activity.pending = Some(op.into());
        Ok(Ticket {
            host: self.clone(),
            operation: op.into(),
        })
    }

    fn automatic(self: &Arc<Self>, operation: &str) {
        let revision = self.activity.lock().unwrap().revision.clone();
        if let Ok(ticket) = self.reserve(operation, &revision) {
            ticket.dispatch();
        }
    }

    pub fn begin(self: &Arc<Self>) {
        if self.primary {
            // One low-concurrency pass per manager. Do not hold the child
            // registry while walking large installations or block game launch.
            let mut pending = vec![Arc::downgrade(self)];
            pending.extend(
                self.children
                    .lock()
                    .unwrap()
                    .values()
                    .filter_map(|slot| slot.host.as_ref().map(Arc::downgrade)),
            );
            std::thread::spawn(move || {
                for weak in pending {
                    if let Some(host) = weak.upgrade()
                        && let Ok(_lease) = host.retirement.read()
                    {
                        let _ = host.warm_sources();
                    }
                }
            });
        }
        monitor::start(self);
        for child in self
            .children
            .lock()
            .unwrap()
            .values()
            .filter_map(|slot| slot.host.as_ref())
        {
            child.begin();
        }
        if self.autostart {
            self.automatic("start");
        }
        if let Some(reports) = &self.reports {
            reports.start(self);
        }
        if !self.interval.is_zero() {
            let weak = Arc::downgrade(self);
            let interval = self.interval;
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(interval).await;
                    let Some(host) = weak.upgrade() else { break };
                    host.automatic("backup");
                }
            });
        }
    }
}
