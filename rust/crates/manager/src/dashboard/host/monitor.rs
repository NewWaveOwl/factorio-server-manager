//! One poll per hosted game, regardless of the number of dashboard clients.
use super::*;
use sqlx::ConnectOptions;
use std::time::{Instant, SystemTime};
use telemetry::{FRESH, History, Source};

pub(super) type SharedHistory = Arc<tokio::sync::Mutex<History>>;

pub(super) async fn history(root: &Path) -> Result<SharedHistory> {
    let db = store::options(root).connect().await?;
    Ok(Arc::new(tokio::sync::Mutex::new(History::open(db).await?)))
}

#[derive(Default)]
struct Sample {
    epoch: u64,
    observed: Option<Instant>,
    cpu: Option<u64>,
    metrics: Value,
    frame: Option<(SystemTime, Value)>,
    ups: Option<f64>,
}

pub(super) struct Monitor {
    pub(super) history: SharedHistory,
    cap: u32,
    sample: Mutex<Sample>,
}

impl Monitor {
    pub fn new(cap: u32, history: SharedHistory) -> Self {
        Self {
            history,
            cap,
            sample: Mutex::default(),
        }
    }
    pub fn reset(&self) {
        let mut s = self.sample.lock().unwrap();
        *s = Sample {
            epoch: s.epoch + 1,
            ..Default::default()
        };
    }
    pub fn attach(&self, status: &mut Value) {
        let s = self.sample.lock().unwrap();
        status["memory_limit_mib"] = self.cap.into();
        if let Some(remaining) = s.observed.and_then(|at| FRESH.checked_sub(at.elapsed())) {
            status["process_remaining_ms"] = json!(remaining.as_millis());
            for (k, v) in s.metrics.as_object().into_iter().flatten() {
                status[k] = v.clone()
            }
        }
        if let Some((time, report)) = &s.frame
            && let Ok(age) = time.elapsed()
            && age < FRESH
        {
            status["telemetry"] = report.clone();
            status["telemetry"]["remaining_ms"] = json!((FRESH - age).as_millis());
            status["ups"] = json!(s.ups);
            status["ups_source"] = "telemetry".into();
        }
    }
}

impl Sample {
    fn record(&mut self, probe: &server_runtime::game::Probe, at: Instant, online: Option<u32>) {
        let current = probe.resources;
        let cpu = self.observed.zip(self.cpu).and_then(|(prev, n)| {
            let dt = at.duration_since(prev);
            if dt.is_zero() || dt > FRESH {
                return None;
            }
            let used = current.cpu_nanos?.checked_sub(n)? as f64;
            let cores = std::thread::available_parallelism().ok()?.get() as f64;
            Some(
                (used * 1000. / dt.as_nanos() as f64 / cores)
                    .round()
                    .min(1000.)
                    / 10.,
            )
        });
        self.metrics = json!({"memory_mib":current.resident_bytes.map(|b|b.div_ceil(1048576)),
            "cpu_percent":cpu,"uptime_seconds":probe.uptime.as_secs(),"players":online,"players_source":"rcon"});
        self.observed = Some(at);
        self.cpu = current.cpu_nanos;
    }
    fn update_frame(&mut self, frame: Value, time: SystemTime) {
        self.ups = self.frame.as_ref().and_then(|(at, last)| {
            let elapsed = time.duration_since(*at).ok()?;
            if elapsed > FRESH || last["world"] != frame["world"] {
                return None;
            }
            let ticks = frame["tick"]
                .as_u64()?
                .checked_sub(last["tick"].as_u64()?)?;
            Some((ticks as f64 * 10. / elapsed.as_secs_f64()).round() / 10.)
        });
        self.frame = Some((time, frame));
    }
}

pub(super) fn start(host: &Arc<Host>) {
    let weak = Arc::downgrade(host);
    let runtime = tokio::runtime::Handle::current();
    std::thread::spawn(move || {
        let mut launch = None;
        loop {
            std::thread::sleep(Duration::from_secs(2));
            let Some(host) = weak.upgrade() else { break };
            let Ok(_lease) = host.retirement.read() else {
                break;
            };
            let (probe, epoch) = {
                let activity = host.activity.lock().unwrap();
                if matches!(
                    activity.pending.as_deref(),
                    Some(
                        "start"
                            | "restart"
                            | "stop"
                            | "retry"
                            | "save"
                            | "backup"
                            | "switch"
                            | "disable-mods"
                            | "restore-mods"
                    )
                ) {
                    continue;
                }
                let Ok(probe) = host.fleet.probe(&host.id) else {
                    continue;
                };
                (probe, host.monitor.sample.lock().unwrap().epoch)
            };
            let at = Instant::now();
            let players = probe.online();
            let last = {
                let mut s = host.monitor.sample.lock().unwrap();
                if s.epoch != epoch {
                    continue;
                }
                s.record(&probe, at, players);
                s.frame.as_ref().map(|(time, _)| *time)
            };
            let Some((frame, modified)) = files::directory(&host.root, "game/script-output")
                .ok()
                .and_then(|dir| Source::open(&dir).ok()?.read())
            else {
                continue;
            };
            if modified <= probe.launched || last.is_some_and(|at| modified <= at) {
                continue;
            }
            // Only a real process lease starts a history generation. A failed
            // restart may leave the original process running. Never hold the
            // snapshot or lifecycle locks during SQLite work.
            let report = runtime.block_on(async {
                let mut history = host.monitor.history.lock().await;
                let generation = match &launch {
                    Some((id, generation)) if id == &probe.launch => *generation,
                    _ => {
                        let id = history.generation(&host.id, &probe.launch).await.ok()?;
                        launch = Some((probe.launch, id));
                        id
                    }
                };
                history
                    .ingest(&host.id, generation, frame)
                    .await
                    .ok()
                    .flatten()
            });
            let mut s = host.monitor.sample.lock().unwrap();
            if s.epoch == epoch
                && let Some(report) = report
            {
                s.update_frame(report, modified);
            }
        }
    });
}
