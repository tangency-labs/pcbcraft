//! Read only local model-directory settings, independently of the imported document.

use crate::bound::check_deadline;
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::Instant,
};

/// Find the user's versioned preferences without consulting the board or working directory.
pub(super) fn discover(deadline: Option<Instant>) -> BTreeMap<String, PathBuf> {
    let absolute = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    let root = absolute("KICAD_CONFIG_HOME").or_else(|| {
        if cfg!(windows) {
            Some(absolute("APPDATA")?.join("kicad"))
        } else if cfg!(target_os = "macos") {
            Some(absolute("HOME")?.join("Library/Preferences/kicad"))
        } else {
            Some(absolute("XDG_CONFIG_HOME").or_else(|| absolute("HOME").map(|home| home.join(".config")))?.join("kicad"))
        }
    });
    root.as_deref().map(|path| read(path, deadline)).unwrap_or_default()
}

/// Newer configurations take precedence per name. Missing or malformed settings never block import.
pub(super) fn read(root: &Path, deadline: Option<Instant>) -> BTreeMap<String, PathBuf> {
    let mut paths = BTreeMap::new();
    if check_deadline(deadline).is_err() {
        return paths;
    }
    let Ok(mut entries) = fs::read_dir(root) else { return paths };
    let mut versions: Vec<_> = std::iter::from_fn(|| {
        check_deadline(deadline).ok()?;
        entries.next()
    })
    .flatten()
    .filter_map(|entry| {
        let name = entry.file_name().into_string().ok()?;
        let (major, minor) = name.split_once('.')?;
        let version = (major.parse::<u16>().ok()?, minor.parse::<u16>().ok()?);
        check_deadline(deadline).ok()?;
        entry.file_type().ok()?.is_dir().then_some((version, entry.path()))
    })
    .collect();
    versions.sort_unstable();
    for (_, folder) in versions.into_iter().rev().take(16) {
        if check_deadline(deadline).is_err() {
            break;
        }
        let Some(value) = settings(&folder.join("kicad_common.json"), deadline) else { continue };
        let Some(vars) = value.pointer("/environment/vars").and_then(serde_json::Value::as_object) else { continue };
        for (name, value) in vars {
            if name.ends_with("_3DMODEL_DIR")
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                && let Some(path) = value.as_str().map(Path::new).filter(|p| p.is_absolute())
            {
                paths.entry(name.clone()).or_insert_with(|| path.to_owned());
            }
        }
    }
    paths
}

/// Avoid special files and bound reads even when a preferences file changes during import.
fn settings(path: &Path, deadline: Option<Instant>) -> Option<serde_json::Value> {
    const LIMIT: u64 = 1024 * 1024;
    check_deadline(deadline).ok()?;
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let mut data = Vec::new();
    check_deadline(deadline).ok()?;
    let mut file = fs::File::open(path).ok()?.take(LIMIT + 1);
    let mut chunk = [0; 8192];
    loop {
        check_deadline(deadline).ok()?;
        match file.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => data.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
    if data.len() as u64 > LIMIT {
        return None;
    }
    serde_json::from_slice(&data).ok()
}

/// Preview automatic mappings without opening any model directory. The board determines
/// which of these names actually apply when the user picks a file.
pub fn configured_model_directories() -> BTreeMap<String, PathBuf> {
    let mut paths = discover(None);
    for (name, value) in std::env::vars_os() {
        let Ok(name) = name.into_string() else { continue };
        if name.ends_with("_3DMODEL_DIR")
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            && pcbcraft_engine::kicad_import::board::stock_model_path(&format!("${{{name}}}/model.step")).is_some()
        {
            let path = PathBuf::from(value);
            if path.is_absolute() {
                paths.entry(name).or_insert(path);
            }
        }
    }
    paths
}
