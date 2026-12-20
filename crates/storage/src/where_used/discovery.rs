//! One level of desktop-only discovery, through a held, user-selected parent.
use super::{Directory, ENTRY_POINT, Target, target, validate_path};
use std::{collections::VecDeque, fs, path::Path};

pub(super) const MAX_CANDIDATES: usize = 128;
const MAX_ENTRIES: usize = 4096;

pub(super) enum Source {
    Explicit,
    Recent,
    Directory,
    Discovered(Result<Target, String>),
}

type Queue = VecDeque<(String, Source)>;

pub(super) fn queue(paths: Vec<String>, recent: Vec<String>, folders: Vec<String>) -> Queue {
    paths
        .into_iter()
        .map(|path| (path, Source::Explicit))
        .chain(recent.into_iter().map(|path| (path, Source::Recent)))
        .chain(folders.into_iter().map(|path| (path, Source::Directory)))
        .collect()
}

/// Never recurse through an unselected directory or resolve discovered links. Hold candidates
/// until read so renaming the selected parent cannot redirect the subsequent project reads.
pub(super) fn expand(path: &str, pending: &mut Queue, remaining: &mut usize, cancelled: &impl Fn() -> bool) -> Result<usize, String> {
    validate_path(path)?;
    let Target::Folder { root, path: resolved, .. } = target(Path::new(path), false, |parent| fs::canonicalize(parent))? else {
        return Err("Select a directory containing projects".into());
    };
    let mut budget = MAX_ENTRIES;
    let mut names = root.names(&mut budget).map_err(|error| error.to_string())?;
    if names.len() != MAX_ENTRIES - budget {
        return Err("Directory contains non-UTF-8 names; choose projects individually".into());
    }
    names.sort();
    let mut candidates = 0;
    for name in names {
        if cancelled() {
            return Err("Discovery cancelled".into());
        }
        let child = resolved.join(&name);
        let display = Path::new(path).join(&name);
        let display = display.to_str().ok_or("Invalid project path")?;
        let candidate = validate_path(display).and_then(|()| {
            validate_path(child.to_str().ok_or("Invalid resolved path")?)?;
            candidate(&root, &name, &child).map_err(|error| error.to_string())
        });
        let bound = match candidate {
            Ok(None) => continue,
            Ok(Some(target)) => Ok(target),
            Err(reason) => Err(reason),
        };
        *remaining = remaining.checked_sub(1).ok_or("Discovery limit reached (128 projects); select fewer folders")?;
        pending.push_back((display.into(), Source::Discovered(bound)));
        candidates += 1;
    }
    Ok(candidates)
}

/// Ignore ordinary unrelated files and directories without an entry point. Report links,
/// unavailable children and ambiguous projects rather than treating them as zero matches.
fn candidate(parent: &Directory, name: &str, path: &Path) -> std::io::Result<Option<Target>> {
    let missing = || std::io::Error::other("Directory entry disappeared");
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_dir() {
        let root = parent.child(name, false)?.ok_or_else(missing)?;
        if root.open_file(ENTRY_POINT)?.is_none() && root.open_file("project.pc")?.is_none() {
            return Ok(None);
        }
        return Ok(Some(Target::Folder { root, parent: parent.clone(), path: path.to_owned() }));
    }
    if !metadata.is_file() {
        return Err(std::io::Error::other("Not a regular file or directory"));
    }
    if path.extension().and_then(|ext| ext.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case("pc") || ext.eq_ignore_ascii_case("zip")) {
        return Ok(Some(Target::Archive(parent.open_file(name)?.ok_or_else(missing)?)));
    }
    Ok(None)
}
