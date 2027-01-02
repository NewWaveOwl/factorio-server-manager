//! Local owner of isolated instances. No remote admission or default-server fallback.
use crate::{Selection, State, game::Game, instance::Instance};
use std::{
    collections::BTreeMap,
    io,
    sync::{Arc, Mutex, MutexGuard, mpsc},
    thread,
    time::Duration,
};
mod dashboard;
mod watchdog;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Policy {
    pub autostart: bool,
    /// None disables probing. The watchdog never terminates a process.
    pub watchdog: Option<Duration>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Health {
    Unchecked,
    Healthy,
    Unreachable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub state: State,
    pub health: Health,
    pub selection: Selection,
    pub policy: Policy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Autostart,
    Start,
    Save,
    Stop,
    Restart,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Started,
    Saved,
    Stopped,
    Restarted,
    Skipped,
}

struct Managed {
    instance: Instance,
    policy: Policy,
    selection: Selection,
    game: Option<Game>,
    health: Health,
}

const READINESS_RETRY: Duration = Duration::from_secs(5);

impl Managed {
    fn state(&mut self) -> io::Result<State> {
        let state = match &mut self.game {
            Some(game) => game.poll()?,
            None => State::Stopped,
        };
        if !matches!(state, State::Starting | State::Running) {
            self.health = Health::Unchecked;
        }
        // A marker outside our child handle needs reconciliation, even if
        // it appeared after registration or after the previous game exited.
        if matches!(state, State::Stopped | State::Failed) && self.instance.has_owner_marker()? {
            return Ok(State::Unknown);
        }
        Ok(state)
    }

    fn launch(&mut self, choice: &Selection) -> io::Result<()> {
        // Store the handle before any readiness wait. A timeout cannot release ownership.
        let game = Game::start_selected(&self.instance, choice)?;
        self.game = Some(game);
        self.await_ready(Duration::from_secs(180))
    }

    fn await_ready(&mut self, timeout: Duration) -> io::Result<()> {
        let game = self.game.as_mut().ok_or(io::ErrorKind::NotConnected)?;
        let result = game.wait_ready(timeout);
        self.health = if result.is_ok() {
            Health::Healthy
        } else {
            Health::Unreachable
        };
        result
    }

    fn capture(&mut self, action: Action) -> io::Result<Option<Selection>> {
        if !matches!(action, Action::Autostart | Action::Start)
            || action == Action::Autostart && !self.policy.autostart
            || !matches!(self.state()?, State::Stopped | State::Failed)
        {
            return Ok(None);
        }
        let path = self.instance.resolve(&self.selection)?;
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or(io::ErrorKind::InvalidData)?;
        Ok(Some(Selection::Named(name.to_owned())))
    }

    fn apply(&mut self, action: Action, selection: Option<Selection>) -> io::Result<Outcome> {
        if action == Action::Autostart && !self.policy.autostart {
            return Ok(Outcome::Skipped);
        }
        let start = matches!(action, Action::Start | Action::Autostart);
        let mut state = self.state()?;
        if state == State::Starting {
            // A dropped readiness reply leaves a live, owned child. Recheck
            // that generation before saving or quitting, even without a watchdog.
            self.await_ready(READINESS_RETRY)?;
            if start {
                return Ok(Outcome::Started);
            }
            state = State::Running;
        }
        if start {
            if state == State::Running {
                return Ok(Outcome::Skipped);
            }
            if !matches!(state, State::Stopped | State::Failed) {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            let Some(choice) = selection else {
                return Ok(Outcome::Skipped);
            };
            self.launch(&choice)?;
            return Ok(Outcome::Started);
        }
        if matches!(state, State::Stopped | State::Failed) {
            return Ok(Outcome::Skipped);
        }
        if state != State::Running {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let game = self.game.as_mut().ok_or(io::ErrorKind::NotConnected)?;
        if action == Action::Save {
            game.save()?;
            return Ok(Outcome::Saved);
        }
        // Restart the exact running world even if a newer ZIP appeared since launch.
        let active = game.selection();
        game.stop()?;
        game.wait_stopped(Duration::from_secs(30))?;
        self.health = Health::Unchecked;
        if action == Action::Restart {
            self.launch(&active)?;
            Ok(Outcome::Restarted)
        } else {
            Ok(Outcome::Stopped)
        }
    }
}

struct Member {
    dashboard: Option<String>,
    inner: Arc<Mutex<Managed>>,
    wake: mpsc::Sender<Option<Duration>>,
}

impl Member {
    fn reserve(&self) -> io::Result<MutexGuard<'_, Managed>> {
        self.inner
            .try_lock()
            .map_err(|_| io::Error::from(io::ErrorKind::WouldBlock))
    }
}

#[derive(Default)]
pub struct Fleet {
    members: BTreeMap<String, Member>,
}

impl Fleet {
    /// Capture ownership under the fleet reservation. Network I/O happens later.
    pub fn probe(&self, id: &str) -> io::Result<crate::game::Probe> {
        let mut member = self.member(id)?.reserve()?;
        if member.state()? != State::Running {
            return Err(io::ErrorKind::NotConnected.into());
        }
        member
            .game
            .as_ref()
            .ok_or(io::ErrorKind::NotConnected)?
            .probe()
    }

    pub fn register(
        &mut self,
        id: &str,
        instance: Instance,
        selection: Selection,
        policy: Policy,
    ) -> io::Result<()> {
        if id.trim().is_empty() || self.members.contains_key(id) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        policy.validate()?;
        if instance.has_owner_marker()? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "existing runtime ownership marker requires reconciliation",
            ));
        }
        let inner = Arc::new(Mutex::new(Managed {
            instance,
            selection,
            policy,
            game: None,
            health: Health::Unchecked,
        }));
        let wake = watchdog::spawn(inner.clone(), policy.watchdog)?;
        self.members.insert(
            id.into(),
            Member {
                inner,
                wake,
                dashboard: None,
            },
        );
        Ok(())
    }

    fn member(&self, id: &str) -> io::Result<&Member> {
        self.members
            .get(id)
            .ok_or_else(|| io::ErrorKind::NotFound.into())
    }

    pub fn configure(&self, id: &str, policy: Policy) -> io::Result<()> {
        policy.validate()?;
        let member = self.member(id)?;
        let mut server = member.reserve()?;
        member
            .wake
            .send(policy.watchdog)
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        server.policy = policy;
        server.health = Health::Unchecked;
        Ok(())
    }

    pub fn select(&self, id: &str, selection: Selection) -> io::Result<()> {
        let mut server = self.member(id)?.reserve()?;
        let state = server.state()?;
        if !matches!(state, State::Stopped | State::Failed) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        server.instance.resolve(&selection)?;
        // The reaped process failed on the previous selection. A different
        // world has no current process and should start in Stopped.
        if state == State::Failed && selection != server.selection {
            server.game = None;
        }
        server.selection = selection;
        Ok(())
    }

    pub fn status(&self, id: &str) -> io::Result<Status> {
        let mut server = self.member(id)?.reserve()?;
        let state = server.state()?;
        let selection = match (&server.game, state) {
            (Some(game), State::Running | State::Starting) => game.selection(),
            _ => server.selection.clone(),
        };
        Ok(Status {
            state,
            health: server.health,
            selection,
            policy: server.policy,
        })
    }

    /// Terminal operation for a stopped instance being removed from its host.
    /// Windows refuses to rename its parent while any directory pins remain.
    pub fn retire_stopped(&self, id: &str) -> io::Result<()> {
        let mut member = self.member(id)?.reserve()?;
        if member.state()? != State::Stopped {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        member.game = None;
        member.instance.retire();
        Ok(())
    }

    /// Only consider rotation slots confirmed by the current game process.
    pub fn report_source(&self, id: &str) -> io::Result<Option<(String, same_file::Handle)>> {
        let mut server = self.member(id)?.reserve()?;
        match server.state()? {
            State::Running | State::Starting => {
                server.game.as_ref().unwrap().report_source().map(Some)
            }
            State::Stopped | State::Failed => Ok(None),
            _ => Err(io::ErrorKind::WouldBlock.into()),
        }
    }

    pub fn console(&self, id: &str, line: &str) -> io::Result<String> {
        self.member(id)?
            .reserve()?
            .game
            .as_mut()
            .ok_or(io::ErrorKind::NotConnected)?
            .console(line)
    }

    pub fn logs(&self, id: &str, tail: usize) -> io::Result<crate::logs::LogCursor> {
        Ok(self
            .member(id)?
            .reserve()?
            .game
            .as_ref()
            .ok_or(io::ErrorKind::NotConnected)?
            .logs(tail))
    }

    /// Recheck an owned child without capturing a new launch selection. If it
    /// exited while the caller committed its audit record, never replace it.
    pub fn retry_readiness(&self, id: &str) -> io::Result<()> {
        let mut server = self.member(id)?.reserve()?;
        if server.state()? != State::Starting {
            return Err(io::ErrorKind::NotConnected.into());
        }
        server.await_ready(READINESS_RETRY)
    }

    pub fn execute(&self, id: &str, action: Action) -> io::Result<Outcome> {
        let mut server = self.member(id)?.reserve()?;
        let choice = server.capture(action)?;
        server.apply(action, choice)
    }

    /// Each worker reports immediately. A blocked RCON connection on one game
    /// cannot delay other saves or exits. No worker holds two instance locks.
    pub fn bulk(&self, action: Action, report: impl FnMut(&str, io::Result<Outcome>)) {
        self.bulk_with(action, Member::reserve, report);
    }

    /// Exclusive access rules out competing operator commands. Wait for any
    /// in-flight watchdog probe so a closing console cannot skip a busy game.
    pub fn shutdown(&mut self, report: impl FnMut(&str, io::Result<Outcome>)) {
        self.bulk_with(
            Action::Stop,
            |member| {
                member
                    .inner
                    .lock()
                    .map_err(|_| io::Error::other("owner lock poisoned"))
            },
            report,
        );
    }

    fn bulk_with(
        &self,
        action: Action,
        reserve: fn(&Member) -> io::Result<MutexGuard<'_, Managed>>,
        mut report: impl FnMut(&str, io::Result<Outcome>),
    ) {
        thread::scope(|scope| {
            let (tx, rx) = mpsc::channel();
            let (ready, plans) = mpsc::channel();
            for (id, member) in &self.members {
                let reply = tx.clone();
                let planning = ready.clone();
                if let Err(error) = thread::Builder::new().spawn_scoped(scope, move || {
                    let result = (move || {
                        let mut server = reserve(member)?;
                        let choice = server.capture(action)?;
                        // A start batch resolves every selection before the first launch.
                        // Keep the reservation so a competing command cannot change the game.
                        if matches!(action, Action::Start | Action::Autostart) {
                            let (go, wait) = mpsc::channel();
                            planning.send(go).map_err(|_| io::ErrorKind::Interrupted)?;
                            drop(planning);
                            wait.recv().map_err(|_| io::ErrorKind::Interrupted)?;
                        }
                        server.apply(action, choice)
                    })();
                    let _ = reply.send((id, result));
                }) {
                    let _ = tx.send((id, Err(error)));
                }
            }
            drop(ready);
            if matches!(action, Action::Start | Action::Autostart) {
                let launch: Vec<_> = plans.into_iter().collect();
                for worker in launch {
                    let _ = worker.send(());
                }
            }
            drop(tx);
            for (id, result) in rx {
                report(id, result);
            }
        })
    }
}
