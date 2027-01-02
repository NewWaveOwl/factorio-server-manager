//! Durable acceleration only. Every cold walk rechecks names, links, file
//! identity and OS change time. Missing metadata forces a content read.
use super::*;
use crate::{dashboard::icons, inspect::Check};

type Stamp = (u64, u64, i64, i64, u64);
type Records = BTreeMap<String, (Stamp, String)>;
const DIR: &str = ".file-checks-v1";
const MAX: u64 = 32 * 1024 * 1024;

#[cfg(unix)]
fn stamp(file: &fs::File) -> Option<Stamp> {
    use std::os::unix::fs::MetadataExt;
    let m = file.metadata().ok()?;
    Some((m.dev(), m.ino(), m.ctime(), m.ctime_nsec(), m.len()))
}

#[cfg(windows)]
fn stamp(file: &fs::File) -> Option<Stamp> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::*;
    let h = file.as_raw_handle();
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let mut basic = FILE_BASIC_INFO::default();
    // SAFETY: both output buffers match their ABI types and file owns h.
    unsafe {
        if GetFileInformationByHandle(h, &mut info) == 0
            || GetFileInformationByHandleEx(
                h,
                FileBasicInfo,
                (&raw mut basic).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            ) == 0
        {
            return None;
        }
    }
    let id = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    let size = (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow);
    (basic.ChangeTime > 0 && id != 0 && info.dwVolumeSerialNumber != 0).then_some((
        info.dwVolumeSerialNumber.into(),
        id,
        basic.ChangeTime,
        basic.LastWriteTime,
        size,
    ))
}

pub(super) struct Index<'a> {
    cache: &'a Cache,
    scope: String,
    file: String,
    old: Records,
    next: Records,
    read: usize,
}

impl<'a> Index<'a> {
    pub fn open(cache: &'a Cache, path: &Path) -> Self {
        let scope = format!("verification-v1:{}", path.display());
        let file = crypto::digest(&scope);
        let old = Self::load(cache, &scope, &file).unwrap_or_default();
        Self {
            cache,
            scope,
            file,
            old,
            next: Records::new(),
            read: 0,
        }
    }

    fn load(cache: &Cache, scope: &str, name: &str) -> Option<Records> {
        let path = files::file(&cache.root, &format!("{DIR}/{name}"), INVALID).ok()?;
        let mut text = String::new();
        fs::File::open(path)
            .ok()?
            .take(MAX + 1)
            .read_to_string(&mut text)
            .ok()?;
        if text.len() as u64 > MAX {
            return None;
        }
        serde_json::from_slice(&crypto::unseal(&cache.key, scope, &text).ok()?).ok()
    }

    pub fn digest(&mut self, name: &str, file: &mut fs::File) -> Check<String> {
        let Some(before) = stamp(file) else {
            return Tree::digest(file);
        };
        let hash = if let Some((prior, hash)) = self.old.get(name)
            && *prior == before
        {
            hash.clone()
        } else {
            self.read += 1;
            Tree::digest(file)?
        };
        if stamp(file) != Some(before) {
            return Err("File changed during verification");
        }
        self.next.insert(name.to_owned(), (before, hash.clone()));
        Ok(hash)
    }

    pub fn save(mut self, partial: bool) -> Option<()> {
        // Portal jobs examine a subset. Retain other pins across pack changes.
        if partial && self.old.len() < 4096 {
            for (name, value) in self.old.iter() {
                self.next
                    .entry(name.clone())
                    .or_insert_with(|| value.clone());
            }
        }
        if self.next == self.old {
            return Some(());
        }
        let root = &self.cache.root;
        if files::resolve(root, DIR).ok()?.is_none() {
            fs::create_dir(root.join(DIR)).ok()?;
        }
        let dir = files::directory(root, DIR).ok()?;
        let plain = serde_json::to_vec(&self.next).ok()?;
        if plain.len() as u64 > MAX {
            return None;
        }
        let sealed = crypto::seal(&self.cache.key, &self.scope, &plain).ok()?;
        if sealed.len() as u64 > MAX {
            return None;
        }
        let mut tmp = tempfile::NamedTempFile::new_in(&dir).ok()?;
        tmp.write_all(sealed.as_bytes()).ok()?;
        files::resolve(&dir, &self.file).ok()?;
        tmp.persist(dir.join(&self.file)).ok()?;
        Some(())
    }
}

// A changed selection or Portal download can invalidate the combined catalog.
// Keep parsed ZIP metadata for the other archives without reopening their entries.
struct Archive {
    stamp: Stamp,
    info: crate::mods::Info,
    // Cache missing thumbnails too. Draft-only scans never request them.
    thumbnail: Option<Option<String>>,
}

#[derive(Default)]
pub(super) struct Metadata {
    entries: BTreeMap<PathBuf, Archive>,
    bytes: usize,
}
impl Metadata {
    pub fn get(&mut self, path: &Path) -> Check<crate::mods::Info> {
        let current = || fs::File::open(path).ok().and_then(|f| stamp(&f));
        let Some(before) = current() else {
            return crate::mods::info_zip(path);
        };
        if let Some(old) = self.entries.get(path)
            && old.stamp == before
        {
            return Ok(old.info.clone());
        }
        let info = crate::mods::info_zip(path)?;
        if current() != Some(before) {
            return Err("Mod changed while reading metadata");
        }
        let bytes = serde_json::to_vec(&info).map_err(|_| INVALID)?.len();
        if self.bytes + bytes > 8 * 1024 * 1024 || self.entries.len() >= 2048 {
            self.entries.clear();
            self.bytes = 0;
        }
        self.bytes += bytes;
        self.entries.insert(
            path.to_owned(),
            Archive {
                stamp: before,
                info: info.clone(),
                thumbnail: None,
            },
        );
        Ok(info)
    }

    pub fn thumbnail(&mut self, path: PathBuf) -> Option<String> {
        let Some(entry) = self.entries.get_mut(&path) else {
            return icons::mod_thumbnail(path);
        };
        let current = || fs::File::open(&path).ok().and_then(|f| stamp(&f));
        if current() != Some(entry.stamp) {
            return None;
        }
        if let Some(icon) = &entry.thumbnail {
            return icon.clone();
        }
        let icon = icons::mod_thumbnail(path.clone());
        let bytes = icon.as_ref().map_or(0, String::len);
        if self.bytes + bytes <= 8 * 1024 * 1024 && current() == Some(entry.stamp) {
            entry.thumbnail = Some(icon.clone());
            self.bytes += bytes;
        }
        icon
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cold_walk_only_hashes_changes() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = root.join("mods");
        fs::create_dir(&dir).unwrap();
        let first = dir.join("mod.zip");
        fs::write(&first, b"abcd").unwrap();
        fs::write(dir.join("another.zip"), b"same").unwrap();
        let scan = |key| {
            let cache = Cache::new([key; 32], root);
            let mut index = Index::open(&cache, &dir);
            let tree = Tree::read_with(&dir, |name, file| index.digest(name, file)).unwrap();
            let count = index.read;
            index.save(false).unwrap();
            assert!(Tree::read(&dir).unwrap() == tree);
            count
        };
        assert_eq!(scan(1), 2);
        assert_eq!(scan(1), 0);
        let original = fs::metadata(&first).unwrap().modified().unwrap();
        std::thread::sleep(Duration::from_millis(30));
        fs::write(&first, b"1234").unwrap();
        fs::File::options()
            .write(true)
            .open(&first)
            .unwrap()
            .set_modified(original)
            .unwrap();
        assert_eq!(scan(1), 1);
        assert_eq!(scan(1), 0);
        assert_eq!(scan(2), 2);
        let index = fs::read_dir(root.join(DIR))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        fs::write(index, b"damaged").unwrap();
        assert_eq!(scan(2), 2);
        fs::remove_file(first).unwrap();
        assert_eq!(scan(2), 0);
    }
}
