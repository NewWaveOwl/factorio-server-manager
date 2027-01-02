//! Resolve the installed set from each game's own data and mod directories.
use crate::inspect::{Check, files};
use flate2::read::DeflateDecoder;
use rawzip::{CompressionMethod, ZipArchive};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

const INVALID: &str = "invalid installed mod metadata";
const MISSING: &str = "missing or incompatible enabled mod dependency";

#[derive(Deserialize)]
struct List {
    mods: Vec<Choice>,
}
#[derive(Deserialize)]
struct Choice {
    name: String,
    enabled: bool,
    version: Option<String>,
}
#[derive(Deserialize, Serialize, Clone)]
pub(crate) struct Info {
    pub(crate) name: String,
    // Bundled core metadata has no version. Only enabled selections require one.
    #[serde(default)]
    pub(crate) version: String,
    #[serde(default)]
    pub(crate) factorio_version: String,
    #[serde(default)]
    pub(crate) dependencies: Vec<String>,
    #[serde(
        default,
        deserialize_with = "display_text",
        skip_serializing_if = "String::is_empty"
    )]
    pub(crate) title: String,
    #[serde(
        default,
        deserialize_with = "display_text",
        skip_serializing_if = "String::is_empty"
    )]
    pub(crate) author: String,
    #[serde(
        default,
        deserialize_with = "display_text",
        skip_serializing_if = "String::is_empty"
    )]
    pub(crate) description: String,
}

// Optional display fields used to be ignored. Non-text author or localization
// metadata must not stop a previously valid server from starting.
fn display_text<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(serde_json::Value::deserialize(d)?
        .as_str()
        .unwrap_or_default()
        .to_owned())
}

pub(crate) fn info_zip(file: &Path) -> Check<Info> {
    let mut buffer = vec![0; rawzip::RECOMMENDED_BUFFER_SIZE];
    let archive = ZipArchive::from_file(fs::File::open(file).map_err(|_| INVALID)?, &mut buffer)
        .map_err(|_| INVALID)?;
    let mut entries = archive.entries(&mut buffer);
    let mut result = None;
    while let Some(entry) = entries.next_entry().map_err(|_| INVALID)? {
        let path = entry.file_path();
        let name = std::str::from_utf8(path.as_bytes()).map_err(|_| INVALID)?;
        if name.split('/').count() != 2 || !name.ends_with("/info.json") {
            continue;
        }
        if result.is_some() || entry.mode().is_symlink() || entry.flags().is_encrypted() {
            return Err(INVALID);
        }
        let local = archive.get_entry(entry.wayfinder()).map_err(|_| INVALID)?;
        let mut bytes = Vec::new();
        let reader = local.reader();
        match entry.compression_method() {
            CompressionMethod::STORE => local
                .verifying_reader(reader)
                .take(1048577)
                .read_to_end(&mut bytes),
            CompressionMethod::DEFLATE => local
                .verifying_reader(DeflateDecoder::new(reader))
                .take(1048577)
                .read_to_end(&mut bytes),
            _ => return Err(INVALID),
        }
        .map_err(|_| INVALID)?;
        if bytes.len() > 1048576 {
            return Err(INVALID);
        }
        result = Some(serde_json::from_slice(&bytes).map_err(|_| INVALID)?);
    }
    result.ok_or(INVALID)
}

pub(crate) fn version(text: &str) -> Check<[u32; 3]> {
    let mut result = [0; 3];
    for (i, n) in text.split('.').enumerate() {
        *result.get_mut(i).ok_or(INVALID)? = n.parse().map_err(|_| INVALID)?;
    }
    Ok(result)
}

pub(crate) fn dependency(text: &str, active: &BTreeMap<String, String>) -> Check<()> {
    let text = text.trim();
    // The 2.1 lab loads successfully with absent "+" suggestions.
    let optional = text.starts_with(['?', '+']) || text.starts_with("(?)");
    let conflict = text.starts_with('!');
    let text = text
        .strip_prefix("(?)")
        .unwrap_or(text)
        .trim_start_matches(['?', '!', '~', '+'])
        .trim();
    let pos = text.find(['<', '>', '=']).unwrap_or(text.len());
    let (name, rule) = text.split_at(pos);
    let Some(found) = active.get(name.trim()) else {
        return if optional || conflict {
            Ok(())
        } else {
            Err(MISSING)
        };
    };
    let matches = if rule.is_empty() {
        true
    } else {
        let op =
            rule.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.' || c.is_whitespace());
        let wanted = version(rule[op.len()..].trim())?;
        let actual = version(found)?;
        match op {
            ">=" => actual >= wanted,
            "<=" => actual <= wanted,
            "=" => actual == wanted,
            ">" => actual > wanted,
            "<" => actual < wanted,
            _ => return Err(INVALID),
        }
    };
    if matches == conflict {
        return Err(MISSING);
    }
    Ok(())
}

#[cfg_attr(not(feature = "dashboard"), allow(dead_code))]
pub(crate) struct Package {
    pub path: PathBuf,
    pub info: Info,
    pub bundled: bool,
}

pub(crate) fn packages(game: &Path, mods: &Path) -> Check<Vec<Package>> {
    packages_with(game, mods, &info_zip)
}

pub(crate) fn packages_with(
    game: &Path,
    mods: &Path,
    zip: &impl Fn(&Path) -> Check<Info>,
) -> Check<Vec<Package>> {
    let mut available = bundled(game)?;
    available.extend(scan_packages(mods, false, zip)?);
    Ok(available)
}

pub(crate) fn bundled(game: &Path) -> Check<Vec<Package>> {
    scan_packages(&files::directory(game, "data")?, true, &info_zip)
}

fn scan_packages(
    directory: &Path,
    bundled: bool,
    zip: &impl Fn(&Path) -> Check<Info>,
) -> Check<Vec<Package>> {
    let mut available = Vec::new();
    for entry in fs::read_dir(directory).map_err(|_| INVALID)? {
        let entry = entry.map_err(|_| INVALID)?;
        let name = entry.file_name().into_string().map_err(|_| INVALID)?;
        let path = files::resolve(directory, &name)?.ok_or(INVALID)?;
        let info = if path.is_dir() && files::resolve(&path, "info.json")?.is_some() {
            files::json::<Info>(&path, "info.json", INVALID)?
        } else if path.is_file() && name.to_lowercase().ends_with(".zip") {
            zip(&path)?
        } else {
            continue;
        };
        available.push(Package {
            path,
            info,
            bundled,
        });
    }
    Ok(available)
}

pub fn active(game: &Path, mods: &Path, pinned: &str) -> Check<BTreeMap<String, String>> {
    selected(&packages(game, mods)?, mods, pinned)
}

pub(crate) fn selected(
    available: &[Package],
    mods: &Path,
    pinned: &str,
) -> Check<BTreeMap<String, String>> {
    let [major, minor, _] = version(pinned)?;
    let series = format!("{major}.{minor}");
    let list: List = files::json(mods, "mod-list.json", INVALID)?;
    let mut active = BTreeMap::new();
    let mut deps = Vec::new();
    for choice in list.mods.into_iter().filter(|c| c.enabled) {
        let mut candidates = available.iter().map(|p| &p.info).filter(|m| {
            m.name == choice.name && choice.version.as_ref().is_none_or(|v| v == &m.version)
        });
        let info = candidates.next().ok_or(MISSING)?;
        version(&info.version)?;
        if !info.factorio_version.is_empty() && info.factorio_version != series {
            return Err("enabled mod targets a different Factorio version");
        }
        if candidates.next().is_some()
            || active
                .insert(info.name.clone(), info.version.clone())
                .is_some()
        {
            return Err("ambiguous enabled mod version");
        }
        deps.extend(&info.dependencies);
    }
    if active.get("base").map(String::as_str) != Some(pinned) {
        return Err("base version differs from server");
    }
    for dep in deps {
        dependency(dep, &active)?;
    }
    Ok(active)
}
