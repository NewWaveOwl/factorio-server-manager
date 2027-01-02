//! Trusted local installation and isolated working copy. No catalog defaults,
//! automatic downloads or live manager configuration.
use crate::{process::Process, publication::nonce};
use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

pub struct Instance {
    pub(crate) root: PathBuf,
    executable: PathBuf,
    pub(crate) endpoint: Option<std::net::SocketAddrV4>,
    pub(crate) join_secret: String,
    directories: Vec<(PathBuf, same_file::Handle)>,
    pub(crate) cap_mib: u32,
}

impl Instance {
    /// The caller must supply trusted copies. Create a fresh private working
    /// directory, never reuse or rewrite an existing installation's config.
    pub fn create(install: &Path, mods: &Path, root: &Path, cap_mib: u32) -> io::Result<Self> {
        Self::stage(install, mods, root, cap_mib, copy_mods)
    }

    /// Consume a private generator copy on the same filesystem. Every other
    /// file (including the lease, config, saves and outputs) starts fresh.
    pub fn create_from_prepared(
        install: &Path,
        prepared: &Path,
        root: &Path,
        cap_mib: u32,
    ) -> io::Result<Self> {
        Self::stage(install, prepared, root, cap_mib, |from, to| {
            fs::rename(from, to)
        })
    }

    fn stage(
        install: &Path,
        mods: &Path,
        root: &Path,
        cap_mib: u32,
        stage_mods: impl FnOnce(&Path, &Path) -> io::Result<()>,
    ) -> io::Result<Self> {
        crate::process::check_cap(cap_mib)?;
        let install = absolute(install)?;
        let mods = absolute(mods)?;
        let executable = install
            .join("bin/x64")
            .join(format!("factorio{}", std::env::consts::EXE_SUFFIX));
        if !executable.is_file()
            || !install.join("data/base/info.json").is_file()
            || !mods.join("mod-list.json").is_file()
        {
            return Err(io::Error::other("missing Factorio install or mod list"));
        }
        fs::create_dir(root)?;
        let root = absolute(root)?;
        fs::create_dir(root.join("saves"))?;
        stage_mods(&mods, &root.join("mods"))?;
        fs::write(
            root.join("config.ini"),
            format!(
                "[path]\nread-data={}\nwrite-data={}\n",
                install.join("data").display(),
                root.display()
            ),
        )?;
        let mut settings: serde_json::Value = serde_json::from_slice(&fs::read(
            install.join("data/server-settings.example.json"),
        )?)?;
        if !settings.is_object() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        settings["name"] = "Isolated lab".into();
        settings["visibility"] = serde_json::json!({"public":false,"lan":false});
        for field in ["username", "password", "token"] {
            settings[field] = "".into();
        }
        let join_secret = nonce()?;
        settings["game_password"] = join_secret.clone().into();
        settings["require_user_verification"] = false.into();
        settings["auto_pause"] = true.into();
        settings["autosave_interval"] = 0.into();
        settings["non_blocking_saving"] = false.into();
        fs::write(
            root.join("server-settings.json"),
            serde_json::to_vec(&settings)?,
        )?;
        Self::open_staged(&install, &root, cap_mib, None)
    }

    /// Only for a trusted, private game copy. A concrete endpoint is an explicit
    /// opt-in. RCON is always local, including when the game is on a VPN.
    pub fn open_staged(
        install: &Path,
        root: &Path,
        cap_mib: u32,
        endpoint: Option<std::net::SocketAddrV4>,
    ) -> io::Result<Self> {
        crate::process::check_cap(cap_mib)?;
        let root = absolute(root)?;
        let executable = absolute(install)?
            .join("bin/x64")
            .join(format!("factorio{}", std::env::consts::EXE_SUFFIX));
        let settings: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join("server-settings.json"))?)?;
        let join_secret = settings["game_password"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if let Some(addr) = endpoint {
            let ip = addr.ip();
            if addr.port() == 0
                || ip.is_unspecified()
                || ip.is_multicast()
                || ip.is_broadcast()
                || (settings["require_user_verification"] != true && join_secret.is_empty())
            {
                return Err(io::ErrorKind::InvalidInput.into());
            }
        }
        let directories = [root.clone(), root.join("saves"), root.join("mods")]
            .into_iter()
            .map(|dir| Ok((dir.clone(), same_file::Handle::from_path(dir)?)))
            .collect::<io::Result<_>>()?;
        Ok(Self {
            directories,
            endpoint,
            root,
            executable,
            join_secret,
            cap_mib,
        })
    }

    pub(crate) fn retire(&mut self) {
        self.directories.clear();
    }

    pub(crate) fn check_directories(&self) -> io::Result<()> {
        if self.directories.is_empty() {
            return Err(io::Error::other("instance retired"));
        }
        for (path, id) in &self.directories {
            if !fs::symlink_metadata(path)?.is_dir() || &same_file::Handle::from_path(path)? != id {
                return Err(io::Error::other("instance directory changed"));
            }
        }
        Ok(())
    }

    pub(crate) fn has_owner_marker(&self) -> io::Result<bool> {
        self.check_directories()?;
        // Even a dangling link blocks the exclusive reservation.
        match fs::symlink_metadata(self.root.join(".runtime-owner")) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    pub fn world(&self) -> PathBuf {
        self.root.join("saves/World.zip")
    }

    pub(crate) fn command(&self) -> Command {
        let mut cmd = Command::new(&self.executable);
        cmd.current_dir(&self.root)
            .arg("--config")
            .arg(self.root.join("config.ini"))
            .arg("--mod-directory")
            .arg(self.root.join("mods"))
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::null());
        cmd
    }

    pub fn generate(&self) -> io::Result<()> {
        self.generate_map(None, None)
    }

    /// Fresh, disposable generation jobs use the same capped launcher as the game.
    pub fn generate_map(&self, settings: Option<&[u8]>, preview: Option<&str>) -> io::Result<()> {
        self.generate_configured(settings, preview, None)
    }

    pub fn generate_configured(
        &self,
        settings: Option<&[u8]>,
        preview: Option<&str>,
        rules: Option<&[u8]>,
    ) -> io::Result<()> {
        let lease = Lease::reserve(self, "generate")?;
        let result = self.map_command(settings, preview, rules, false);
        let mut cmd = match result {
            Ok(cmd) => cmd,
            Err(e) => {
                lease.release()?;
                return Err(e);
            }
        };
        self.run_generator(lease, &mut cmd)?;
        if preview.is_none() {
            save_archive::validate_publication(&self.world()).map_err(io::Error::other)?;
        }
        Ok(())
    }

    fn map_command(
        &self,
        settings: Option<&[u8]>,
        preview: Option<&str>,
        rules: Option<&[u8]>,
        directory: bool,
    ) -> io::Result<Command> {
        let output = if preview.is_some() {
            self.root.join("preview.png")
        } else {
            self.world()
        };
        match fs::symlink_metadata(&output) {
            Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let mut cmd = self.command();
        if let Some(data) = rules {
            let path = self.root.join("map-settings.json");
            File::create_new(&path)?.write_all(data)?;
            cmd.arg("--map-settings").arg(path);
        }
        if let Some(data) = settings {
            let path = self.root.join("map-gen-settings.json");
            File::create_new(&path)?.write_all(data)?;
            cmd.arg("--map-gen-settings").arg(path);
        }
        if let Some(planet) = preview {
            // A native trailing separator selects Factorio's <seed>.png output.
            // With a file path each member of a range overwrites the last.
            let destination = if directory {
                self.root.join("")
            } else {
                output
            };
            cmd.arg("--generate-map-preview").arg(destination).args([
                "--map-preview-size",
                "512",
                "--map-preview-planet",
                planet,
            ]);
        } else {
            cmd.arg("--create").arg(output);
        }
        Ok(cmd)
    }

    /// A single capped, offline Factorio process renders a requested seed
    /// and optionally up to three neighbours with the same loaded prototypes.
    pub fn preview(
        &self,
        settings: &[u8],
        rules: Option<&[u8]>,
        planet: &str,
        exchange: Option<&str>,
        batch_start: Option<u32>,
        mut cancel: impl FnMut() -> bool,
    ) -> io::Result<()> {
        let mut cmd = if let Some(code) = exchange {
            let mut cmd = self.map_command(None, Some(planet), None, false)?;
            cmd.arg("--exchange-string").arg(code);
            cmd
        } else {
            self.map_command(Some(settings), Some(planet), rules, batch_start.is_some())?
        };
        if let Some(seed) = batch_start {
            if exchange.is_some() || seed > u32::MAX - 8 {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            cmd.arg("--map-gen-seed")
                .arg(seed.to_string())
                .arg("--map-gen-seed-max")
                .arg((seed + 6).to_string());
        }
        if cancel() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        self.run_until(
            Lease::reserve(self, "preview")?,
            &mut cmd,
            Some(&mut cancel),
        )
    }

    pub fn dump_prototypes(&self) -> io::Result<()> {
        self.run_generator(
            Lease::reserve(self, "discover")?,
            self.command().arg("--dump-data"),
        )
    }

    /// Convert a selected package scenario offline. The scenario owns terrain.
    pub fn convert_scenario(&self, id: &str) -> io::Result<()> {
        if id.split('/').count() != 2
            || id.split('/').any(|s| {
                s.is_empty()
                    || s.starts_with('-')
                    || !s
                        .chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ' '))
            })
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.run_generator(
            Lease::reserve(self, "scenario")?,
            self.command().arg("--scenario2map").arg(id),
        )?;
        let output = self.root.join("saves").join(format!("{id}.zip"));
        crate::publication::regular(&output)?;
        save_archive::validate_publication(&output).map_err(io::Error::other)?;
        fs::rename(output, self.world())
    }

    pub fn generate_exchange(&self, code: &str, preview: Option<&str>) -> io::Result<()> {
        self.generate_exchange_with_seed(code, preview, None)
    }

    pub fn generate_exchange_with_seed(
        &self,
        code: &str,
        preview: Option<&str>,
        seed: Option<u32>,
    ) -> io::Result<()> {
        let mut cmd = self.map_command(None, preview, None, false)?;
        cmd.arg("--exchange-string").arg(code);
        if let Some(seed) = seed {
            cmd.arg("--map-gen-seed").arg(seed.to_string());
        }
        self.run_generator(Lease::reserve(self, "exchange")?, &mut cmd)?;
        if preview.is_none() {
            save_archive::validate_publication(&self.world()).map_err(io::Error::other)?;
        }
        Ok(())
    }

    /// Load an isolated save offline. The report mod samples on initialization,
    /// before the benchmark advances the first tick. Never open a game port.
    pub fn sample_save(&self) -> io::Result<()> {
        self.check_directories()?;
        save_archive::validate_publication(&self.world()).map_err(io::Error::other)?;
        self.run_generator(
            Lease::reserve(self, "sample")?,
            self.command().arg("--benchmark").arg(self.world()).args([
                "--benchmark-ticks",
                "1",
                "--benchmark-runs",
                "1",
            ]),
        )
    }

    fn run_generator(&self, lease: Lease, cmd: &mut Command) -> io::Result<()> {
        self.run_until(lease, cmd, None)
    }

    fn run_until(
        &self,
        lease: Lease,
        cmd: &mut Command,
        mut cancel: Option<&mut dyn FnMut() -> bool>,
    ) -> io::Result<()> {
        let (mut lease, mut process) = lease.spawn(cmd, self.cap_mib)?;
        lease.record("generating", process.child.id())?;
        let deadline = Instant::now() + Duration::from_secs(240);
        loop {
            if let Some(exit) = process.poll()? {
                lease.release()?;
                if !exit.success() {
                    return Err(io::Error::other("generation failed"));
                }
                return Ok(());
            }
            let expired = Instant::now() >= deadline;
            if let Some(stop) = cancel.as_mut() {
                if expired || stop() {
                    // Kill only the owned offline renderer. Keep the lease
                    // on any ambiguous exit so recovery won't remove its files.
                    if process.child.kill().is_err() && process.poll()?.is_none() {
                        return Err(io::Error::other("preview still owned"));
                    }
                    process.child.wait()?;
                    lease.release()?;
                    return Err(if expired {
                        io::ErrorKind::TimedOut
                    } else {
                        io::ErrorKind::Interrupted
                    }
                    .into());
                }
                thread::sleep(Duration::from_millis(25));
            } else if expired {
                return Err(io::Error::other("generator still owned, inspect the lease"));
            } else {
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

fn absolute(path: &Path) -> io::Result<PathBuf> {
    let p = path.canonicalize()?;
    let s = p
        .to_str()
        .filter(|s| !s.contains(['\r', '\n']))
        .ok_or(io::ErrorKind::InvalidInput)?;
    #[cfg(windows)]
    let s = s.strip_prefix(r"\\?\").unwrap_or(s);
    let path = PathBuf::from(s);
    if !path.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(path)
}

fn copy_mods(source: &Path, dest: &Path) -> io::Result<()> {
    if dest.canonicalize().is_ok()
        || dest
            .parent()
            .unwrap()
            .canonicalize()?
            .starts_with(source.canonicalize()?)
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    fs::create_dir(dest)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let target = dest.join(entry.file_name());
        if ty.is_dir() {
            copy_mods(&entry.path(), &target)?;
        } else if ty.is_file() {
            fs::copy(entry.path(), target)?;
        } else {
            return Err(io::Error::other("linked mod input"));
        }
    }
    Ok(())
}

// A surviving marker means process ownership must be reconciled manually.
// Drop never removes it. Release requires a failed launch with no child or a confirmed exit.
pub(crate) struct Lease {
    pub(crate) id: String,
    path: PathBuf,
    file: File,
}

impl Lease {
    pub fn reserve(instance: &Instance, action: &str) -> io::Result<Self> {
        instance.check_directories()?;
        let path = instance.root.join(".runtime-owner");
        let id = nonce()?;
        let file = File::create_new(&path)?;
        let mut lease = Self { path, file, id };
        if let Err(error) =
            writeln!(lease.file, "{} {action}", lease.id).and_then(|()| lease.file.sync_all())
        {
            lease.release()?;
            return Err(error);
        }
        Ok(lease)
    }

    pub fn spawn(self, command: &mut Command, cap: u32) -> io::Result<(Self, Process)> {
        match Process::spawn(command, cap) {
            Ok(process) => Ok((self, process)),
            Err(failure) => {
                if !failure.may_be_running {
                    self.release()?;
                }
                Err(failure.error)
            }
        }
    }
    pub fn record(&mut self, phase: &str, pid: u32) -> io::Result<()> {
        writeln!(self.file, "{pid} {phase}")?;
        self.file.sync_all()
    }
    pub fn release(self) -> io::Result<()> {
        if same_file::Handle::from_file(self.file.try_clone()?)?
            != same_file::Handle::from_path(&self.path)?
        {
            return Err(io::Error::other("instance lease changed"));
        }
        drop(self.file);
        fs::remove_file(self.path)
    }
}
