//! One offline reader per opted-in host. Only the published world or a
//! completed autosave from this launch can supply a report.
use super::*;
use same_file::Handle;
use std::time::{SystemTime, UNIX_EPOCH};
use telemetry::Frame;

const OUTPUT: &str = "script-output/fsm-save-report.json";
const READER: &str = "fsm-save-reader";

#[derive(PartialEq)]
struct Stamp {
    selected: String,
    mods: Value,
    identity: Handle,
    modified: SystemTime,
    size: u64,
    path: PathBuf,
}

impl Stamp {
    fn read(host: &Host) -> Result<Self> {
        let activity = host.activity.lock().unwrap();
        if activity.pending.is_some() {
            return Err(Error::invalid(INVALID));
        }
        let source = host.fleet.report_source(&host.id)?;
        let selected = activity.selected.clone();
        drop(activity);
        let name = source
            .as_ref()
            .map_or(selected.as_str(), |(name, _)| name.as_str());
        let path = files::file(&host.root, &format!("game/saves/{name}"), INVALID)?;
        let file = fs::File::open(&path)?;
        let meta = file.metadata()?;
        let identity = Handle::from_file(file)?;
        if source.is_some_and(|(_, pinned)| pinned != identity) {
            return Err(Error::invalid(INVALID));
        }
        Ok(Self {
            selected,
            mods: host.mod_change.lock().unwrap()["hash"].clone(),
            identity,
            modified: meta.modified()?,
            size: meta.len(),
            path,
        })
    }
}

#[derive(Default)]
enum State {
    #[default]
    Loading,
    Ready(Stamp, Value),
    Failed,
}

pub(super) struct Reports {
    memory: u32,
    state: Mutex<State>,
    reader: Mutex<Option<Reader>>,
}

impl Reports {
    pub fn new(memory: u32) -> Self {
        Self {
            memory: memory.min(2048),
            state: Default::default(),
            reader: Default::default(),
        }
    }

    pub fn attach(&self, host: &Host, status: &mut Value) {
        let stamp = Stamp::read(host).ok();
        match &*self.state.lock().unwrap() {
            State::Ready(source, value) if Some(source) == stamp.as_ref() => {
                status["saved_report"] = value.clone();
            }
            State::Ready(source, value)
                if status["selected"] == source.selected
                    && (status["state"] == "saving"
                        || (status["state"] == "running" && stamp.is_some())) =>
            {
                status["saved_report"] = value.clone();
                status["saved_report"]["refreshing"] = true.into();
            }
            State::Failed => status["save_reader"] = "unavailable".into(),
            _ => status["save_reader"] = "loading".into(),
        }
    }

    pub fn release(&self) {
        *self.state.lock().unwrap() = State::Loading;
        self.reader.lock().unwrap().take();
    }

    pub fn start(&self, host: &Arc<Host>) {
        let weak = Arc::downgrade(host);
        let memory = self.memory;
        std::thread::spawn(move || {
            while let Some(host) = weak.upgrade() {
                let Ok(lease) = host.retirement.read() else {
                    break;
                };
                let reports = host.reports.as_ref().unwrap();
                let channel = &reports.state;
                if let Ok(current) = Stamp::read(&host)
                    && !matches!(&*channel.lock().unwrap(), State::Ready(s, _) if s == &current)
                {
                    let result = read(
                        &host.root,
                        memory,
                        &mut reports.reader.lock().unwrap(),
                        &current,
                    );
                    if Stamp::read(&host).is_ok_and(|stamp| stamp == current) {
                        let failed = result.is_err();
                        *channel.lock().unwrap() = result
                            .map(|value| State::Ready(current, value))
                            .unwrap_or(State::Failed);
                        if failed {
                            drop(lease);
                            drop(host);
                            std::thread::sleep(Duration::from_secs(30));
                            continue;
                        }
                    }
                }
                drop(lease);
                drop(host);
                std::thread::sleep(Duration::from_secs(2));
            }
        });
    }
}

fn read(root: &Path, memory: u32, reader: &mut Option<Reader>, stamp: &Stamp) -> Result<Value> {
    let receipt: Value = files::json(root, "host.json", INVALID)?;
    if receipt["inputs"] != inputs(root)? {
        return Err(Error::invalid(INVALID));
    }
    if stamp.mods != receipt["mod_change"]["hash"] {
        return Err(Error::invalid(INVALID));
    }
    if reader.as_ref().is_none_or(|r| r.mods != stamp.mods) {
        *reader = Some(Reader::new(root, memory, &receipt)?);
    }
    let mut report = reader.as_ref().unwrap().sample(&stamp.path)?;
    report["autosave"] = (stamp.path.file_name().unwrap() != stamp.selected.as_str()).into();
    report["saved_at"] = stamp
        .modified
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::INTERNAL)?
        .as_secs()
        .into();
    Ok(report)
}

struct Reader {
    mods: Value,
    instance: Instance,
    folder: tempfile::TempDir,
}

impl Reader {
    fn new(root: &Path, memory: u32, receipt: &Value) -> Result<Self> {
        let folder = tempfile::Builder::new()
            .prefix(".save-reader-")
            .tempdir_in(root)?;
        let run = folder.path().join("run");
        let instance = Instance::create(
            &files::directory(root, "install")?,
            &files::directory(root, "game/mods")?,
            &run,
            memory,
        )?;
        if Tree::read(&files::directory(&run, "mods")?)?.key() != receipt["inputs"]["mods"] {
            return Err(Error::invalid(INVALID));
        }
        install(&run)?;
        Ok(Self {
            instance,
            folder,
            mods: receipt["mod_change"]["hash"].clone(),
        })
    }

    fn sample(&self, world: &Path) -> Result<Value> {
        let run = self.folder.path().join("run");
        if run.join(".runtime-owner").try_exists()? {
            return Err(Error::invalid(INVALID));
        }
        if let Some(file) = files::resolve(&run, OUTPUT)? {
            fs::remove_file(file)?;
        }
        let copy = self.instance.world();
        let temp = tempfile::NamedTempFile::new_in(files::directory(&run, "saves")?)?;
        fs::copy(world, temp.path())?;
        if digest(temp.path())? != digest(world)? {
            return Err(Error::invalid(INVALID));
        }
        temp.persist(copy).map_err(|_| Error::INTERNAL)?;
        self.instance.sample_save()?;
        Frame::saved(&files::json_bytes(&run, OUTPUT, INVALID)?).ok_or(Error::invalid(INVALID))
    }
}

fn install(run: &Path) -> Result<()> {
    let mut list: Value = files::json(run, "mods/mod-list.json", INVALID)?;
    let mods = list["mods"].as_array_mut().ok_or(Error::invalid(INVALID))?;
    if mods.iter().any(|m| m["name"] == READER) {
        return Err(Error::invalid(INVALID));
    }
    mods.push(json!({"name":READER,"enabled":true}));
    let folder = run.join("mods/fsm-save-reader_0.1.0");
    fs::create_dir(&folder)?;
    let info = json!({"name":READER,"title":"Offline save reader","author":"Server ReFactored",
        "factorio_version":"2.1","version":"0.1.0","dependencies":["base >= 2.1.0"]});
    fs::write(folder.join("info.json"), serde_json::to_vec(&info)?)?;
    let script = concat!(
        include_str!("../../../../../factorio-mod/fsm-telemetry_0.2.0/control.lua"),
        "\n",
        include_str!("saved.lua")
    );
    fs::write(folder.join("control.lua"), script)?;
    fs::write(run.join("mods/mod-list.json"), serde_json::to_vec(&list)?)?;
    Ok(())
}
