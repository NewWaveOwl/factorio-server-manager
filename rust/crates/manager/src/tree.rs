//! Only walk quiescent, rebased trees. No links, devices or partial copies.
use crate::inspect::{Check, files};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
const IO: &str = "cannot read or copy offline files";

#[derive(PartialEq, Eq)]
pub struct Tree(BTreeMap<String, Option<String>>);

pub(crate) fn unix_nanos(modified: SystemTime) -> i128 {
    match modified.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_nanos() as i128,
        Err(e) => -(e.duration().as_nanos() as i128),
    }
}

impl Tree {
    pub fn read(root: &Path) -> Check<Self> {
        Self::read_with(root, |_, file| Self::digest(file))
    }

    pub(crate) fn digest(input: &mut fs::File) -> Check<String> {
        let mut hash = Sha256::new();
        io::copy(input, &mut hash).map_err(|_| IO)?;
        Ok(format!("{:x}", hash.finalize()))
    }

    #[cfg(feature = "dashboard")]
    pub(crate) fn file_digest(&self, relative: &str) -> Option<&str> {
        self.0.get(relative)?.as_deref()
    }

    pub(crate) fn read_with(
        root: &Path,
        mut digest: impl FnMut(&str, &mut fs::File) -> Check<String>,
    ) -> Check<Self> {
        let mut tree = Self(BTreeMap::new());
        tree.walk(root, "", &mut digest)?;
        Ok(tree)
    }
    fn walk(
        &mut self,
        root: &Path,
        prefix: &str,
        digest: &mut impl FnMut(&str, &mut fs::File) -> Check<String>,
    ) -> Check<()> {
        for item in fs::read_dir(root.join(prefix)).map_err(|_| IO)? {
            let item = item.map_err(|_| IO)?;
            let name = item.file_name().into_string().map_err(|_| IO)?;
            let relative = format!("{prefix}{name}");
            let path = files::resolve(root, &relative)?.ok_or(IO)?;
            if path.is_dir() {
                self.0.insert(relative.clone(), None);
                self.walk(root, &format!("{relative}/"), digest)?;
            } else if path.is_file() {
                let mut input = fs::File::open(&path).map_err(|_| IO)?;
                let mut digest = digest(&relative, &mut input)?;
                // Direct save ZIPs are ordered by mtime, then name. Preserve
                // subsecond changes without invalidating mods touched by a copy.
                if path
                    .parent()
                    .and_then(Path::file_name)
                    .is_some_and(|dir| dir.eq_ignore_ascii_case("saves"))
                    && path
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
                {
                    let modified = input
                        .metadata()
                        .and_then(|m| m.modified())
                        .map_err(|_| IO)?;
                    let nanos = unix_nanos(modified);
                    digest.push_str(&format!(":{nanos}"));
                }
                self.0.insert(relative, Some(digest));
            } else {
                return Err("unsupported file type");
            }
        }
        Ok(())
    }
    pub fn key(&self) -> String {
        let bytes = serde_json::to_vec(&self.0).expect("string map");
        format!("{:x}", Sha256::digest(bytes))
    }
    pub fn copy(&self, from: &Path, to: &Path) -> Check<()> {
        fs::create_dir(to).map_err(|_| IO)?;
        self.copy_into_empty(from, to)
    }
    pub fn copy_into_empty(&self, from: &Path, to: &Path) -> Check<()> {
        if fs::read_dir(to).map_err(|_| IO)?.next().is_some() {
            return Err(IO);
        }
        for (relative, file) in &self.0 {
            let dest = to.join(relative);
            if file.is_some() {
                let source = files::file(from, relative, IO)?;
                fs::copy(&source, &dest).map_err(|_| IO)?;
                // "Load Latest" depends on mtime even for byte-identical ZIPs.
                let modified = fs::metadata(source)
                    .and_then(|m| m.modified())
                    .map_err(|_| IO)?;
                if fs::metadata(&dest)
                    .and_then(|m| m.modified())
                    .map_err(|_| IO)?
                    != modified
                {
                    fs::File::options()
                        .write(true)
                        .open(dest)
                        .and_then(|file| file.set_modified(modified))
                        .map_err(|_| IO)?;
                }
            } else {
                fs::create_dir(dest).map_err(|_| IO)?;
            }
        }
        if Self::read(to)? != *self {
            return Err("copy verification failed");
        }
        Ok(())
    }
}

pub fn source(path: &Path) -> Check<PathBuf> {
    let path = path.canonicalize().map_err(|_| IO)?;
    if !path.is_dir() {
        return Err(IO);
    }
    Ok(path)
}

// Require an existing parent, including when the destination is a relative name.
// Compare physical ancestry too, to catch case aliases and junction parents.
pub fn outside(root: &Path, output: &Path) -> Check<PathBuf> {
    let err = "destination must be outside snapshot";
    let name = output
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| files::portable(n))
        .ok_or(err)?;
    let parent = output.parent().ok_or(err)?;
    let parent = source(if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    })?;
    for dir in parent.ancestors() {
        if same_file::is_same_file(root, dir).map_err(|_| err)? {
            return Err(err);
        }
    }
    if let Some(path) = files::resolve(&parent, name)?
        && same_file::is_same_file(root, path).map_err(|_| err)?
    {
        return Err(err);
    }
    Ok(parent.join(name))
}

pub fn write(path: &Path, data: &impl serde::Serialize) -> Check<()> {
    let bytes = serde_json::to_vec_pretty(data).map_err(|_| IO)?;
    fs::write(path, bytes).map_err(|_| IO)
}
