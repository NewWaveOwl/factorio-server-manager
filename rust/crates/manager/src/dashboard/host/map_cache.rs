//! Private, disposable generator results and verified file fingerprints.
mod index;
mod watch;
use super::*;
use serde::{Serialize, de::DeserializeOwned};
use std::io::{Read, Write};
pub(super) use watch::Watch;

struct Baseline {
    watch: watch::Watch,
    tree: Arc<Tree>,
    hash: String,
}

struct ArchiveBaseline {
    watch: Watch,
    digests: BTreeMap<String, String>,
}

pub(super) struct Cache {
    root: PathBuf,
    archives: Mutex<Option<ArchiveBaseline>>,
    metadata: Mutex<index::Metadata>,
    ahead: Mutex<BTreeMap<String, String>>,
    pub key: crypto::Key,
    trees: Mutex<BTreeMap<PathBuf, Baseline>>,
}

impl Cache {
    pub fn mod_info(&self, path: &Path) -> crate::inspect::Check<crate::mods::Info> {
        self.metadata.lock().unwrap().get(path)
    }
    pub fn thumbnail(&self, path: PathBuf) -> Option<String> {
        self.metadata.lock().unwrap().thumbnail(path)
    }

    pub fn close_watches(&self) {
        self.trees.lock().unwrap().clear();
        self.archives.lock().unwrap().take();
    }

    pub fn inputs(&self, root: &Path) -> Result<Value> {
        let mods = self.tree(&files::directory(root, "game/mods")?)?;
        let (bin, _) = self.verified(&files::directory(root, "install/bin")?)?;
        inputs_with_mods(root, mods, Some(&bin))
    }

    // Speculation must not evict the 16 requested images on disk. Keep at
    // most one batch of small images in memory and promote on first use.
    pub fn prefetch<'a>(&self, batch: impl Iterator<Item = (Entry<'a>, String)>) {
        let images = batch
            .take(3)
            .filter(|(_, png)| png.len() <= 2 * 1024 * 1024)
            .map(|(entry, png)| (entry.id, png))
            .collect();
        *self.ahead.lock().unwrap() = images;
    }

    pub fn new(key: crypto::Key, root: &Path) -> Self {
        Self {
            root: root.into(),
            key,
            trees: Mutex::default(),
            archives: Mutex::default(),
            metadata: Mutex::default(),
            ahead: Mutex::default(),
        }
    }

    // A portal write may require rechecking the selected archives, but a
    // different mod/version must never change a job's identity. Retain one
    // verified selection and skip hashing unrelated or incomplete downloads.
    pub fn archive_hashes(
        &self,
        dir: &Path,
        files: &BTreeMap<String, PathBuf>,
    ) -> Result<BTreeMap<String, String>> {
        if files.is_empty() {
            return Ok(BTreeMap::new());
        }
        let mut baseline = self.archives.lock().unwrap();
        if let Some(old) = baseline.as_ref()
            && old.digests.keys().eq(files.keys())
            && old.watch.unchanged(dir)
        {
            return Ok(old.digests.clone());
        }
        *baseline = None;
        let watch = Watch::start(dir);
        let mut index = index::Index::open(self, dir);
        let mut digests = BTreeMap::new();
        for (name, path) in files {
            digests.insert(
                name.clone(),
                index.digest(name, &mut fs::File::open(path)?)?,
            );
        }
        if let Some(watch) = watch
            && watch.unchanged(dir)
        {
            index.save(true);
            *baseline = Some(ArchiveBaseline {
                watch,
                digests: digests.clone(),
            });
        }
        Ok(digests)
    }

    // Arm before hashing. A change during the scan, a lost watcher or an
    // unsupported filesystem must never establish a reusable baseline.
    pub fn tree(&self, path: &Path) -> Result<String> {
        Ok(self.verified(path)?.1)
    }

    pub fn verified(&self, path: &Path) -> Result<(Arc<Tree>, String)> {
        let mut trees = self.trees.lock().unwrap();
        if let Some(entry) = trees.get(path)
            && entry.watch.unchanged(path)
        {
            return Ok((entry.tree.clone(), entry.hash.clone()));
        }
        trees.remove(path);
        // Windows can report the previous write just after the next scan starts.
        // Require matching full reads before accepting a noisy directory.
        let mut previous = None;
        loop {
            let watch = watch::Watch::start(path);
            let mut index = index::Index::open(self, path);
            let tree = Arc::new(Tree::read_with(path, |name, file| {
                index.digest(name, file)
            })?);
            let hash = tree.key();
            if let Some(watch) = watch {
                if !watch.unchanged(path) {
                    match previous {
                        None => {
                            previous = Some(hash);
                            continue;
                        }
                        Some(first) if first == hash => return Ok((tree, hash)),
                        _ => return Err(Error(409, "Source changed during verification")),
                    }
                }
                index.save(false);
                trees.insert(
                    path.to_owned(),
                    Baseline {
                        watch,
                        tree: tree.clone(),
                        hash: hash.clone(),
                    },
                );
            }
            return Ok((tree, hash));
        }
    }
}

const DIRECTORY: &str = ".map-cache-v1";
const LIMIT: u64 = 8 * 1024 * 1024;

pub(super) struct Entry<'a> {
    host: &'a Host,
    kind: &'static str,
    id: String,
}

impl<'a> Entry<'a> {
    pub fn new(host: &'a Host, kind: &'static str, input: &Value) -> Self {
        let rev = option_env!("REFACTORED_REVISION").unwrap_or("development");
        let id = crypto::digest(&json!(["map-cache-v1", rev, host.id, kind, input]).to_string());
        Self { host, kind, id }
    }

    // Fixed slots bound disk usage even with continuously randomized seeds.
    // Look up by header, then authenticate the contents against that exact key.
    fn slot(&self, dir: &Path) -> Option<(PathBuf, bool)> {
        let mut free = None;
        let mut oldest = None;
        let count = if self.kind == "catalog" { 8 } else { 16 };
        for i in 0..count {
            let name = format!("{}-{i}", self.kind);
            let Some(path) = files::resolve(dir, &name).ok()? else {
                free.get_or_insert_with(|| dir.join(name));
                continue;
            };
            if !path.is_file() {
                return None;
            }
            let mut header = vec![0; self.id.len()];
            if fs::File::open(&path).ok()?.read_exact(&mut header).is_ok()
                && header == self.id.as_bytes()
            {
                return Some((path, true));
            }
            let time = path.metadata().ok()?.modified().ok()?;
            if oldest.as_ref().is_none_or(|(last, _)| time < *last) {
                oldest = Some((time, path));
            }
        }
        Some((free.or_else(|| oldest.map(|(_, p)| p))?, false))
    }

    pub fn image(&self) -> Option<String> {
        let hot = self.host.maps.ahead.lock().unwrap().remove(&self.id);
        if let Some(png) = hot {
            self.save(&png);
            Some(png)
        } else {
            self.load()
        }
    }

    pub fn load<T: DeserializeOwned>(&self) -> Option<T> {
        let dir = files::directory(&self.host.root, DIRECTORY).ok()?;
        let (path, true) = self.slot(&dir)? else {
            return None;
        };
        let mut bytes = Vec::new();
        fs::File::open(path)
            .ok()?
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > LIMIT {
            return None;
        }
        let text = std::str::from_utf8(bytes.get(self.id.len()..)?).ok()?;
        let plain =
            crypto::unseal(&self.host.maps.key, &format!("map-cache:{}", self.id), text).ok()?;
        serde_json::from_slice(&plain).ok()
    }

    // Disk full, partial writes and unreadable cache files are cache misses.
    pub fn save<T: Serialize>(&self, value: &T) -> Option<()> {
        if files::resolve(&self.host.root, DIRECTORY).ok()?.is_none() {
            fs::create_dir(self.host.root.join(DIRECTORY)).ok()?;
        }
        let dir = files::directory(&self.host.root, DIRECTORY).ok()?;
        let (path, _) = self.slot(&dir)?;
        let plain = serde_json::to_vec(value).ok()?;
        if plain.len() as u64 > LIMIT {
            return None;
        }
        let text = crypto::seal(
            &self.host.maps.key,
            &format!("map-cache:{}", self.id),
            &plain,
        )
        .ok()?;
        if (text.len() + self.id.len()) as u64 > LIMIT {
            return None;
        }
        let mut file = tempfile::NamedTempFile::new_in(dir).ok()?;
        file.write_all(self.id.as_bytes()).ok()?;
        file.write_all(text.as_bytes()).ok()?;
        file.persist(path).ok()?;
        Some(())
    }
}
