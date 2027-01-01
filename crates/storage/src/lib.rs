//! Native filesystem access, shared by desktop file workers and the headless CLI.

use pcbcraft_engine::{
    Project,
    persistence::{ENTRY_POINT, Encoding, decode_documents, decode_packed, read_bytes},
};
use std::{
    fs::{self, File, OpenOptions, TryLockError},
    path::{Path, PathBuf},
    sync::Arc,
};

mod bound;
pub use bound::{ExternalOutput, PreviewFolder, SessionFolder, output_filename};
pub mod conversion;
pub mod easyeda;
mod folder;
pub mod history;
pub mod in_place;
pub mod kicad;
pub mod layout;
pub mod library;
pub mod recovery;
pub mod spacing_tables;
pub use folder::{RECOVERY_PENDING, load, load_with_upgrade, save, trash_archived_folder};
#[cfg(test)]
mod class_thermal_tests;
#[cfg(test)]
mod model_format_tests;
#[cfg(test)]
mod model_storage_tests;
mod trash;
pub mod versions;
pub mod where_used;

/// Return the plain `C:\…` spelling of a Windows `\\?\C:\…` path when Windows reads that spelling
/// as the same path, and `path` unchanged otherwise (#154). `std::fs::canonicalize` produces the
/// `\\?\` form, which people don't recognise. It stays where the plain spelling would name
/// something else: names ending in a dot or space, very long paths, and, on Windows 10 and
/// earlier, device names such as `CON.pc`. Paths on other platforms never carry the prefix
/// and pass through unchanged.
pub fn plain_path_if_equivalent(path: PathBuf) -> PathBuf {
    let plain = dunce::simplified(&path);
    // dunce conservatively retains device-name prefixes even on Windows versions where
    // the OS treats them as ordinary filenames. Let the OS parser decide for drive paths.
    let drive_path = path.to_str().and_then(|text| text.strip_prefix(r"\\?\")).filter(|text| {
        let bytes = text.as_bytes();
        bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\'
    });
    let plain = if plain == path { drive_path.map(Path::new).unwrap_or(plain) } else { plain };
    // dunce looks only at the text before a name's last dot when it checks device names, so
    // a multi-dot name such as `CON.board.pc` can pass it. Windows 10's parser (GetFullPathNameW, behind `std::path::absolute`)
    // reads that name as `\\.\CON`; Windows 11's reads it as a file. Asking the parser covers
    // both, so the plain form is used only if the parser returns it as is.
    if plain != path && std::path::absolute(plain).is_ok_and(|parsed| parsed == plain) {
        return plain.to_path_buf();
    }
    path
}

/// Canonicalize `path` so every instance agrees on it. Returns the path to read, write and lock,
/// then the spelling to show people: a mapped network drive keeps its drive letter there, as for
/// [`canonical_target`]. The first is [`plain_path_if_equivalent`] of the canonical path.
pub fn canonical_path(path: &Path) -> std::io::Result<(PathBuf, PathBuf)> {
    let canonical = fs::canonicalize(path)?;
    // A final link opens as its target, so only the target's share spelling applies.
    let given = if fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_symlink()) { canonical.as_path() } else { path };
    let shown = share_spelling(given, &canonical, &|candidate| fs::canonicalize(candidate).is_ok_and(|found| found == canonical));
    let resolved = plain_path_if_equivalent(canonical);
    Ok((resolved.clone(), shown.unwrap_or(resolved)))
}

/// `name` in the canonical form of `parent`, so instances agree on one target and its lock.
/// Returns the path to read, write and lock, then the spelling to show people. Keep using the
/// first for file operations: a drive letter can be remapped to another share later (#931).
/// A folder on a mapped network drive canonicalizes to `\\?\UNC\server\share\…`, which
/// [`plain_path_if_equivalent`] keeps. The shown spelling is then the drive spelling the person
/// gave (`N:\…`), or else `\\server\share\…`, when that spelling resolves to the same folder
/// and Windows reads `name` in it unchanged. Otherwise both are the same path.
pub fn canonical_target(parent: &Path, name: &std::ffi::OsStr) -> std::io::Result<(PathBuf, PathBuf)> {
    let canonical = fs::canonicalize(parent)?;
    let shown = share_spelling(parent, &canonical, &|candidate| fs::canonicalize(candidate).is_ok_and(|found| found == canonical))
        .map(|folder| folder.join(name))
        .filter(|path| std::path::absolute(path).is_ok_and(|parsed| parsed == *path));
    let resolved = plain_path_if_equivalent(canonical.join(name));
    Ok((resolved.clone(), shown.unwrap_or(resolved)))
}

/// Name the shown spelling instead of the resolved one in an `error` about `resolved` or a
/// file near it. The pair comes from [`canonical_target`] or [`canonical_path`]; the two differ
/// only in their leading folders, which this swaps.
pub fn spell_as_shown(error: String, resolved: &Path, shown: &Path) -> String {
    let (resolved, shown) = (resolved.to_string_lossy(), shown.to_string_lossy());
    let common: usize = resolved.chars().rev().zip(shown.chars().rev()).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum();
    let (from, to) = (&resolved[..resolved.len() - common], &shown[..shown.len() - common]);
    if from.is_empty() { error } else { error.replace(from, to) }
}

/// For a canonical `\\?\UNC\server\share\…` path, the first of these that `same_folder` accepts:
/// `given` when it is a drive root, or a drive path without dot segments that ends in the same
/// name (a mapped drive, not a link to the path), then `\\server\share\…`. `None` for any other path.
fn share_spelling(given: &Path, canonical: &Path, same_folder: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    let share = canonical.to_str()?.strip_prefix(r"\\?\UNC\")?;
    let last = |path: &str| path.trim_end_matches('\\').rsplit('\\').next().map(str::to_ascii_lowercase);
    let drive = given.to_str().map(|text| text.replace('/', r"\")).filter(|text| {
        let bytes = text.as_bytes();
        bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'\\'
            && !text.split('\\').any(|segment| segment == "." || segment == "..")
            && (text.trim_end_matches('\\').len() == 2 || last(text) == last(share))
    });
    drive.into_iter().chain([format!(r"\\{share}")]).map(PathBuf::from).find(|candidate| same_folder(candidate))
}

/// Windows' `FILE_ATTRIBUTE_HIDDEN`, which Explorer uses to hide a file.
#[cfg(windows)]
const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;

/// Held for writing by a test that runs a child process, and for reading by a refused lock
/// attempt in this crate. A new child holds copies of all open files of the test binary until its
/// exec closes them, so a lock that another test closed and takes again can still look held.
#[cfg(test)]
static SPAWNING: std::sync::RwLock<()> = std::sync::RwLock::new(());

/// Make a refused lock attempt in this test binary wait while a test runs a child process, then
/// try again. Hold the guard until the child is reaped: `Command::spawn` can return before the
/// child has closed its copies. A test that panicked while holding it must not block the others.
#[cfg(test)]
pub(crate) fn spawning() -> std::sync::RwLockWriteGuard<'static, ()> {
    SPAWNING.write().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Run a lock `attempt`. Under test, a refused attempt waits for a running child process (see
/// `spawning`) and tries once more, so the wait never delays a lock that is free, such as the
/// folder gate a recovery discard takes within its deadline.
fn retry_after_children(attempt: impl Fn() -> Result<(), TryLockError>) -> Result<(), TryLockError> {
    let result = attempt();
    #[cfg(test)]
    if result.is_err() {
        let _spawning = SPAWNING.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        return attempt();
    }
    result
}

/// An exclusively locked file handle that explicitly unlocks on drop.
///
/// Explicit unlock prevents a concurrently forked child retaining our advisory lock after
/// this handle drops; closing this process's descriptor alone need not release that lock.
#[derive(Debug)]
pub struct LockedFile(File);

impl LockedFile {
    /// Acquire an exclusive non-blocking advisory lock on `file` and wrap it in a guard
    /// that unlocks on drop.
    pub(crate) fn try_lock(file: File) -> Result<Self, TryLockError> {
        try_lock(&file)?;
        Ok(Self(file))
    }

    /// Borrow the underlying locked file for metadata or identity checks.
    pub(crate) fn as_file(&self) -> &File {
        &self.0
    }
}

impl Drop for LockedFile {
    /// Release the advisory lock before closing the underlying file descriptor.
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Try to lock `file` exclusively without waiting, as [`File::try_lock`]. Under test, a refusal
/// is checked again after a running child process ends (see `retry_after_children`).
pub(crate) fn try_lock(file: &File) -> Result<(), TryLockError> {
    retry_after_children(|| file.try_lock())
}

/// Try to take a shared lock on `file` without waiting, as [`File::try_lock_shared`]. Under
/// test, a refusal is checked again after a running child process ends (see
/// `retry_after_children`).
pub(crate) fn try_lock_shared(file: &File) -> Result<(), TryLockError> {
    retry_after_children(|| file.try_lock_shared())
}

/// Open the sibling save lock at `path` for reading and writing, creating it if it's missing and
/// never truncating it. It serializes writers of a folder or archive and is kept after they finish.
/// On Windows a new lock file is created hidden, as its leading dot hides it on Linux and macOS;
/// Windows applies the attribute only when it creates the file, so an existing lock file opens
/// with its attributes unchanged. Errors are the operating system's, for the caller to report.
pub fn open_lock_file(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.attributes(FILE_ATTRIBUTE_HIDDEN);
    }
    options.open(path)
}

/// Open the persistent sibling lock for a packed project archive. Take an exclusive lock on
/// the returned file before checking the saved bytes, and hold it through replacement.
pub fn open_archive_save_lock(path: &Path) -> std::io::Result<File> {
    let name = path.file_name().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "Project file has no filename"))?;
    let mut lock_name = std::ffi::OsString::from(".");
    lock_name.push(name);
    lock_name.push(".pcbcraft-lock");
    open_lock_file(&path.with_file_name(lock_name))
}

/// Open a folder, its project.json entry point, or a packed archive.
/// Interrupted folder saves recover under the writer lock before any documents are adopted.
pub fn open(path: &Path) -> Result<Arc<Project>, String> {
    let (project, folder) = read_project_with(path, |root| Ok((load(root)?, root.to_owned())))?;
    let mut project = pcbcraft_engine::persistence::prepare_opened(project)?;
    kicad::restore_links(&mut project, folder.as_deref().unwrap_or(path), &[]);
    Ok(project)
}

/// Read a disposable preview without creating locks, recovering interrupted saves, or writing
/// project data. Busy, invalid or recovery-pending projects return an error for a placeholder.
pub fn preview(path: &Path) -> Result<Arc<Project>, String> {
    pcbcraft_engine::persistence::prepare_opened(preview_saved(path)?)
}

/// Read with the same nonrecovering policy as [`preview`], retaining saved library
/// addresses before editor migrations for exact revision comparisons.
pub fn preview_saved(path: &Path) -> Result<Arc<Project>, String> {
    let (project, _) = read_project_with(path, |root| Ok((folder::preview(root)?, ())))?;
    Ok(project)
}

/// Preview a project and return the folder the storage reader used, if it was a split project.
/// Packed archives do not have a folder root, even if the archive is named `project.pc`.
pub fn preview_with_folder_root(path: &Path) -> Result<(Arc<Project>, Option<PreviewFolder>), String> {
    let (project, folder_root) = read_project_with(path, folder::bound_preview)?;
    Ok((pcbcraft_engine::persistence::prepare_opened(project)?, folder_root))
}

/// Detect the native layout and decode its bounded documents, using the caller's folder I/O policy.
fn read_project_with<T>(
    path: &Path,
    folder: impl Fn(&Path) -> Result<(pcbcraft_engine::persistence::Documents, T), String>,
) -> Result<(Arc<Project>, Option<T>), String> {
    let name = path.file_name().ok_or("Project path has no filename")?;
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    // Canonical so the desktop and CLI agree on one path. Errors name the spelling people chose
    // rather than the `\\?\` form (#154, #929).
    let (path, shown) = canonical_target(parent, name).map_err(|e| e.to_string())?;
    read_resolved(&path, name, folder).map_err(|error| spell_as_shown(error, &path, &shown))
}

/// Read the project at the canonical `path` that [`read_project_with`] resolved for `name`.
fn read_resolved<T>(
    path: &Path,
    name: &std::ffi::OsStr,
    folder: impl Fn(&Path) -> Result<(pcbcraft_engine::persistence::Documents, T), String>,
) -> Result<(Arc<Project>, Option<T>), String> {
    let split = |root: PathBuf| {
        let (documents, binding) = folder(&root)?;
        decode_documents(&documents).map(|project| (project, Some(binding)))
    };
    let parent = path.parent().ok_or("Project path has no parent folder")?.to_path_buf();
    // Recent history may still point at the entry removed by a completed migration.
    if name == "project.pc"
        && matches!(fs::symlink_metadata(path), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        && parent.join(ENTRY_POINT).try_exists().map_err(|e| e.to_string())?
    {
        return split(parent);
    }
    if (name == ENTRY_POINT || name == "project.pc") && parent.join(".pcbcraft-save").try_exists().map_err(|e| e.to_string())? {
        return split(parent);
    }
    let metadata = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if metadata.is_dir() {
        return split(path.to_path_buf());
    }
    if !metadata.is_file() {
        return Err("Project path is not a regular file or directory.".to_owned());
    }
    let bytes = read_bytes(File::open(path).map_err(|e| e.to_string())?).map_err(|e| format!("{}: {e}", path.display()))?;
    if Encoding::detect(&bytes) == Encoding::Json {
        if name == ENTRY_POINT || name == "project.pc" {
            return split(parent);
        }
        return Err(pcbcraft_engine::persistence::UNSUPPORTED_PROJECT_LAYOUT.to_owned());
    }
    decode_packed(&bytes).map(|packed| (packed.project, None))
}

/// Report the observed document prefix using the engine's byte-limit diagnostic form.
fn document_size_error(maximum: usize, count: usize) -> String {
    format!("limit document_bytes ({maximum}) exceeded: count {count}")
}

#[cfg(all(test, target_os = "linux"))]
mod power_cut_guest;
#[cfg(test)]
mod power_loss;

#[cfg(test)]
mod tests {
    use super::*;
    use pcbcraft_engine::{
        Session,
        persistence::{encode_documents, encode_packed},
    };
    use std::{collections::BTreeMap, path::PathBuf};

    /// A real project with an original resistor, created through the shared command set.
    pub(super) fn project() -> Arc<Project> {
        let mut session = Session::default();
        session.apply("project.new", &serde_json::json!({"name":"Preview"})).unwrap();
        session
            .apply(
                pcbcraft_engine::PLACE_SYMBOL,
                &serde_json::json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
            )
            .unwrap();
        session.snapshot().unwrap()
    }

    /// Folder publication adds/removes only the managed physical file as creation is redone/undone.
    #[test]
    fn schematic_only_folder_can_create_undo_and_reopen_its_board() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("optional-board");
        let mut session = Session::default();
        session.apply("project.new", &serde_json::json!({})).unwrap();
        let empty = encode_documents(session.snapshot().unwrap()).unwrap();
        save(&root, None, &empty, &mut |_| Ok(())).unwrap();
        fs::write(root.join("README.md"), b"User notes").unwrap();
        assert!(!root.join("board.json").exists());
        assert!(open(&root.join(ENTRY_POINT)).unwrap().board_target().is_none());
        session.apply("pcb.create_board", &serde_json::json!({"expected_revision":session.revision()})).unwrap();
        let target = session.project().unwrap().board_target().unwrap();
        let created = encode_documents(session.snapshot().unwrap()).unwrap();
        save(&root, Some(&empty), &created, &mut |_| Ok(())).unwrap();
        let board_path = session.project().unwrap().board_document_path().unwrap();
        assert!(root.join(&board_path).exists());
        assert_eq!(open(&root).unwrap().board_target(), Some(target));
        assert_eq!(preview(&root.join(ENTRY_POINT)).unwrap().board_target(), Some(target));
        session.apply("edit.undo", &serde_json::json!({})).unwrap();
        let undone = encode_documents(session.snapshot().unwrap()).unwrap();
        save(&root, Some(&created), &undone, &mut |_| Ok(())).unwrap();
        assert!(!root.join(&board_path).exists());
        assert!(open(&root).unwrap().board_target().is_none());
        assert_eq!(fs::read(root.join("README.md")).unwrap(), b"User notes");
        session.apply("edit.redo", &serde_json::json!({})).unwrap();
        assert_eq!(session.project().unwrap().board_target(), Some(target));
        let prepared = crate::layout::prepare(session.snapshot().unwrap(), Some(&root), Some(&undone)).unwrap();
        assert_eq!(prepared.board_document_path().as_deref(), Some(board_path.as_str()));
        let redone = encode_documents(prepared).unwrap();
        save(&root, Some(&undone), &redone, &mut |_| Ok(())).unwrap();
        assert_eq!(load(&root).unwrap(), created);
    }

    /// Native folder Save/Open retains recipes, and Undo writes the exact original managed bytes.
    #[test]
    fn output_recipe_folder_save_reopen_and_undo() {
        use pcbcraft_engine::SET_OUTPUT_RECIPE;
        use serde_json::{Value, json};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("recipe-board");
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Recipe board","create_board":true})).unwrap();
        let empty = encode_documents(session.snapshot().unwrap()).unwrap();
        save(&root, None, &empty, &mut |_| Ok(())).unwrap();
        let board = session.project().unwrap().board_target().unwrap().board;
        let id = "00000000-0000-0000-0000-000000000123";
        session
            .apply(
                SET_OUTPUT_RECIPE,
                &json!({"recipe":id,"expected_revision":session.revision(),"content":{
                    "name":"Drill","board":board,"units":"mm","file_stem":"drill","gerber_layers":[],"drill":true,
                    "panel":{"rows":2,"columns":3,"spacing_nm":1000000,"rotations":[0,90],"rails_nm":[4000000,0,0,0],
                        "fiducials":[[2000000,2000000,1000000]],"tooling_holes":[[6000000,2000000,2000000]]}
                }}),
            )
            .unwrap();
        let authored = encode_documents(session.snapshot().unwrap()).unwrap();
        let entry: Value = serde_json::from_slice(&authored[ENTRY_POINT]).unwrap();
        assert_eq!(entry["format"], "pcbcraft-project/87");
        let error = save(&root, Some(&empty), &authored, &mut |stage| {
            if stage == "journal" { Err("interrupted panel save".into()) } else { Ok(()) }
        })
        .unwrap_err();
        assert_eq!(error, "interrupted panel save");
        let reopened = open(&root.join(ENTRY_POINT)).unwrap();
        assert_eq!(reopened.output_recipes(), session.project().unwrap().output_recipes());
        assert_eq!(reopened.output_recipes()[0].content.panel.as_ref().unwrap().rotations, [0, 90]);
        assert_eq!(encode_documents(reopened).unwrap(), authored);

        session.apply("edit.undo", &Value::Null).unwrap();
        let undone = encode_documents(session.snapshot().unwrap()).unwrap();
        save(&root, Some(&authored), &undone, &mut |_| Ok(())).unwrap();
        assert!(open(&root).unwrap().output_recipes().is_empty());
        assert_eq!(load(&root).unwrap(), empty);
        session.apply("edit.redo", &Value::Null).unwrap();
        let redone = encode_documents(session.snapshot().unwrap()).unwrap();
        save(&root, Some(&undone), &redone, &mut |_| Ok(())).unwrap();
        assert_eq!(load(&root).unwrap(), authored);
    }

    /// Native folder and packed archive Save/Open keep a project with both a sizing target and a
    /// panel recipe intact in project/87, while a sizing-target-only project stays readable in project/86.
    #[test]
    fn sizing_target_and_panel_folder_and_packed_save_reopen() {
        use pcbcraft_engine::{SET_OUTPUT_RECIPE, net_classes, nets};
        use serde_json::{Value, json};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("sizing-panel-board");
        let archive = dir.path().join("sizing-panel-board.pc");
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Sizing panel","create_board":true})).unwrap();
        session.apply(net_classes::CREATE, &json!({"name":"Power","rules":{},"expected_revision":session.revision()})).unwrap();
        let project = session.project().unwrap();
        let board = project.board_target().unwrap().board;
        let class_id = project.net_classes().definitions[0].id;
        let target = json!({"kind":"net_class","project":project.id(),"class":class_id});
        session
            .apply(
                nets::intent::SET,
                &json!({
                    "version":1,
                    "target":target,
                    "intent":{
                        "maximum_continuous_current":{"value":"2.5","unit":"A"},
                        "allowed_temperature_rise":{"value":"15","unit":"K"}
                    },
                    "expected_revision":session.revision()
                }),
            )
            .unwrap();
        let sizing_only = encode_documents(session.snapshot().unwrap()).unwrap();
        let entry: Value = serde_json::from_slice(&sizing_only[ENTRY_POINT]).unwrap();
        assert_eq!(entry["format"], "pcbcraft-project/86");
        save(&root, None, &sizing_only, &mut |_| Ok(())).unwrap();
        let reopened_86 = open(&root.join(ENTRY_POINT)).unwrap();
        assert_eq!(reopened_86.net_classes(), session.project().unwrap().net_classes());
        assert_eq!(encode_documents(reopened_86).unwrap(), sizing_only);

        let id = "00000000-0000-0000-0000-000000000187";
        session
            .apply(
                SET_OUTPUT_RECIPE,
                &json!({"recipe":id,"expected_revision":session.revision(),"content":{
                    "name":"Panel","board":board,"units":"mm","file_stem":"panel","gerber_layers":[],"drill":true,
                    "panel":{"rows":2,"columns":2,"spacing_nm":1_000_000,"rotations":[0,90],
                        "rails_nm":[4_000_000,0,0,0],"fiducials":[[2_000_000,2_000_000,1_000_000]],
                        "tooling_holes":[[6_000_000,2_000_000,2_000_000]]}
                }}),
            )
            .unwrap();
        let combined = encode_documents(session.snapshot().unwrap()).unwrap();
        let entry: Value = serde_json::from_slice(&combined[ENTRY_POINT]).unwrap();
        assert_eq!(entry["format"], "pcbcraft-project/87");
        save(&root, Some(&sizing_only), &combined, &mut |_| Ok(())).unwrap();
        let reopened_folder = open(&root.join(ENTRY_POINT)).unwrap();
        assert_eq!(reopened_folder.net_classes(), session.project().unwrap().net_classes());
        assert_eq!(reopened_folder.output_recipes(), session.project().unwrap().output_recipes());
        assert_eq!(encode_documents(reopened_folder).unwrap(), combined);

        fs::write(&archive, encode_packed(session.snapshot().unwrap()).unwrap()).unwrap();
        let reopened_packed = open(&archive).unwrap();
        assert_eq!(reopened_packed.net_classes(), session.project().unwrap().net_classes());
        assert_eq!(reopened_packed.output_recipes(), session.project().unwrap().output_recipes());
        assert_eq!(encode_documents(reopened_packed).unwrap(), combined);

        session.apply("edit.undo", &Value::Null).unwrap();
        let undone = encode_documents(session.snapshot().unwrap()).unwrap();
        save(&root, Some(&combined), &undone, &mut |_| Ok(())).unwrap();
        let reopened_after_undo = open(&root.join(ENTRY_POINT)).unwrap();
        assert!(reopened_after_undo.output_recipes().is_empty());
        assert_eq!(reopened_after_undo.net_classes(), session.project().unwrap().net_classes());
        assert_eq!(load(&root).unwrap(), sizing_only);
    }

    /// Native folder and packed archive Save/Open keep sizing targets (/86), panel recipes (/87)
    /// and BOM-only parts (/88) intact together, advancing to project/88 only while BOM-only parts
    /// are present and stepping back to project/87 on Undo.
    #[test]
    fn sizing_panel_and_bom_only_folder_and_packed_save_reopen() {
        use pcbcraft_engine::{PLACE_SYMBOL, SET_OUTPUT_RECIPE, net_classes, nets, part_instances};
        use serde_json::{Value, json};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("sizing-panel-bom-board");
        let archive = dir.path().join("sizing-panel-bom-board.pc");
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Sizing panel BOM","create_board":true})).unwrap();
        session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        session.apply(net_classes::CREATE, &json!({"name":"Power","rules":{},"expected_revision":session.revision()})).unwrap();
        let (board, component_id, target) = {
            let project = session.project().unwrap();
            let board = project.board_target().unwrap().board;
            let component_id = project.components().next().unwrap().id();
            let class_id = project.net_classes().definitions[0].id;
            (board, component_id, json!({"kind":"net_class","project":project.id(),"class":class_id}))
        };
        session
            .apply(
                nets::intent::SET,
                &json!({
                    "version":1,
                    "target":target,
                    "intent":{
                        "maximum_continuous_current":{"value":"2.5","unit":"A"},
                        "allowed_temperature_rise":{"value":"15","unit":"K"}
                    },
                    "expected_revision":session.revision()
                }),
            )
            .unwrap();
        let sizing_only = encode_documents(session.snapshot().unwrap()).unwrap();
        let entry: Value = serde_json::from_slice(&sizing_only[ENTRY_POINT]).unwrap();
        assert_eq!(entry["format"], "pcbcraft-project/86");
        save(&root, None, &sizing_only, &mut |_| Ok(())).unwrap();

        let id = "00000000-0000-0000-0000-000000000188";
        session
            .apply(
                SET_OUTPUT_RECIPE,
                &json!({"recipe":id,"expected_revision":session.revision(),"content":{
                    "name":"Panel","board":board,"units":"mm","file_stem":"panel","gerber_layers":[],"drill":true,
                    "panel":{"rows":2,"columns":2,"spacing_nm":1_000_000,"rotations":[0,90],
                        "rails_nm":[4_000_000,0,0,0],"fiducials":[[2_000_000,2_000_000,1_000_000]],
                        "tooling_holes":[[6_000_000,2_000_000,2_000_000]]}
                }}),
            )
            .unwrap();
        let sizing_and_panel = encode_documents(session.snapshot().unwrap()).unwrap();
        let entry: Value = serde_json::from_slice(&sizing_and_panel[ENTRY_POINT]).unwrap();
        assert_eq!(entry["format"], "pcbcraft-project/87");
        save(&root, Some(&sizing_only), &sizing_and_panel, &mut |_| Ok(())).unwrap();

        session
            .apply(
                part_instances::SET_FIELDS,
                &json!({
                    "expected_revision":session.revision(),
                    "edits":[{
                        "component":component_id,
                        "bom_parts":[{
                            "value":"M3 screw",
                            "quantity":4,
                            "manufacturer":"McMaster-Carr",
                            "mpn":"91292A113"
                        }]
                    }]
                }),
            )
            .unwrap();
        let combined = encode_documents(session.snapshot().unwrap()).unwrap();
        let entry: Value = serde_json::from_slice(&combined[ENTRY_POINT]).unwrap();
        assert_eq!(entry["format"], "pcbcraft-project/88");
        save(&root, Some(&sizing_and_panel), &combined, &mut |_| Ok(())).unwrap();

        let reopened_folder = open(&root.join(ENTRY_POINT)).unwrap();
        assert_eq!(reopened_folder.net_classes(), session.project().unwrap().net_classes());
        assert_eq!(reopened_folder.output_recipes(), session.project().unwrap().output_recipes());
        assert_eq!(reopened_folder.components().next().unwrap().bom_parts, session.project().unwrap().components().next().unwrap().bom_parts);
        assert_eq!(encode_documents(reopened_folder).unwrap(), combined);

        fs::write(&archive, encode_packed(session.snapshot().unwrap()).unwrap()).unwrap();
        let reopened_packed = open(&archive).unwrap();
        assert_eq!(reopened_packed.net_classes(), session.project().unwrap().net_classes());
        assert_eq!(reopened_packed.output_recipes(), session.project().unwrap().output_recipes());
        assert_eq!(reopened_packed.components().next().unwrap().bom_parts, session.project().unwrap().components().next().unwrap().bom_parts);
        assert_eq!(encode_documents(reopened_packed).unwrap(), combined);

        session.apply("edit.undo", &Value::Null).unwrap();
        let undone = encode_documents(session.snapshot().unwrap()).unwrap();
        save(&root, Some(&combined), &undone, &mut |_| Ok(())).unwrap();
        let reopened_after_undo = open(&root.join(ENTRY_POINT)).unwrap();
        assert!(reopened_after_undo.components().next().unwrap().bom_parts.is_empty());
        assert_eq!(reopened_after_undo.net_classes(), session.project().unwrap().net_classes());
        assert_eq!(reopened_after_undo.output_recipes(), session.project().unwrap().output_recipes());
        assert_eq!(load(&root).unwrap(), sizing_and_panel);
    }

    /// Native folder Save/Open of a project with no board reads its registered variant
    /// documents from `variants/`, and deleting the last variant removes the file and folder.
    #[test]
    fn assembly_variant_folder_save_reopen_and_delete() {
        use pcbcraft_engine::{CREATE_VARIANT, DELETE_VARIANT};
        use serde_json::json;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("variant-board");
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Variant board"})).unwrap();
        let empty = encode_documents(session.snapshot().unwrap()).unwrap();
        save(&root, None, &empty, &mut |_| Ok(())).unwrap();
        let id = "00000000-0000-0000-0000-000000000084";
        session.apply(CREATE_VARIANT, &json!({"variant":id,"name":"Lite","expected_revision":session.revision()})).unwrap();
        let authored = encode_documents(session.snapshot().unwrap()).unwrap();
        let error = save(&root, Some(&empty), &authored, &mut |stage| {
            if stage == "journal" { Err("interrupted first variant save".into()) } else { Ok(()) }
        })
        .unwrap_err();
        assert_eq!(error, "interrupted first variant save");
        let reopened = open(&root.join(ENTRY_POINT)).unwrap();
        assert_eq!(reopened.assembly_variants(), session.project().unwrap().assembly_variants());
        assert_eq!(encode_documents(reopened).unwrap(), authored);

        // A variant document the registry does not list is refused by name, on open and preview.
        let listed = authored.keys().find(|path| path.starts_with("variants/")).unwrap();
        let stray = listed.replace(id, "00000000-0000-0000-0000-000000000085");
        fs::write(root.join(&stray), &authored[listed]).unwrap();
        for error in [open(&root).unwrap_err(), preview(&root).unwrap_err()] {
            assert!(error.contains(&stray), "{error}");
        }
        fs::remove_file(root.join(&stray)).unwrap();

        session.apply(DELETE_VARIANT, &json!({"variant":id,"expected_revision":session.revision()})).unwrap();
        let deleted = encode_documents(session.snapshot().unwrap()).unwrap();
        let error = save(&root, Some(&authored), &deleted, &mut |stage| {
            if stage == "published:project.json" { Err("interrupted last variant deletion".into()) } else { Ok(()) }
        })
        .unwrap_err();
        assert_eq!(error, "interrupted last variant deletion");
        assert!(open(&root).unwrap().assembly_variants().is_empty());
        let variant_files: Vec<_> = authored.keys().filter(|path| path.starts_with("variants/")).collect();
        assert_eq!(variant_files.len(), 1);
        assert!(!root.join(variant_files[0]).exists());
        assert!(!root.join(variant_files[0]).parent().unwrap().exists());
    }

    /// A folder save writes each review comment to its own file and removes that file, and the
    /// emptied folder, with the comment. A comment file merged in from another branch opens with
    /// the rest, also after this branch deleted its last comment. Before a project has comments, files in `comments/` are the user's: they stay
    /// untouched, and a first comment is not saved over one with a comment's name.
    #[test]
    fn review_comments_save_as_one_file_each() {
        use pcbcraft_engine::review_comments::{ADD, DELETE};
        use serde_json::json;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("reviewed-board");
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Reviewed board"})).unwrap();
        let empty = encode_documents(session.snapshot().unwrap()).unwrap();
        save(&root, None, &empty, &mut |_| Ok(())).unwrap();
        let comments = root.join("comments");
        fs::create_dir(&comments).unwrap();
        fs::write(comments.join("README.md"), "notes").unwrap();

        let add = |session: &mut Session| {
            let params = json!({"at":{"x_nm":0,"y_nm":0},"text":"Check this","author":"Ada","expected_revision":session.revision()});
            session.execute(ADD, &params).unwrap()["comment"].as_str().unwrap().to_owned()
        };
        let id = add(&mut session);
        let authored = encode_documents(session.snapshot().unwrap()).unwrap();
        let file = comments.join(format!("{id}.json"));
        fs::write(&file, "mine").unwrap();
        assert!(open(&root).unwrap().review_comments().is_empty());
        let before = tree(&root);
        let error = save(&root, Some(&empty), &authored, &mut |_| Ok(())).unwrap_err();
        assert!(error.contains("comments"), "{error}");
        assert_eq!(tree(&root), before);
        fs::remove_file(&file).unwrap();

        save(&root, Some(&empty), &authored, &mut |_| Ok(())).unwrap();
        assert_eq!(load(&root).unwrap(), authored);
        let mut other = Session::default();
        other.open_snapshot(decode_documents(&empty).unwrap());
        let other_id = add(&mut other);
        let path = format!("comments/{other_id}.json");
        fs::write(root.join(&path), &encode_documents(other.snapshot().unwrap()).unwrap()[&path]).unwrap();
        assert_eq!(open(&root).unwrap().review_comments().len(), 2);
        fs::remove_file(root.join(&path)).unwrap();

        session.execute(DELETE, &json!({"comment":id,"expected_revision":session.revision()})).unwrap();
        let deleted = encode_documents(session.snapshot().unwrap()).unwrap();
        save(&root, Some(&authored), &deleted, &mut |_| Ok(())).unwrap();
        assert!(!file.exists());
        assert_eq!(fs::read(comments.join("README.md")).unwrap(), b"notes");
        assert_eq!(load(&root).unwrap(), deleted);
        fs::write(root.join(&path), &encode_documents(other.snapshot().unwrap()).unwrap()[&path]).unwrap();
        assert_eq!(open(&root).unwrap().review_comments().len(), 1);
    }

    /// Save a project whose entry point has `record` as its `field` and so needs `format`, beside a
    /// `comments` folder of the user's own. That folder stays theirs until the first comment, and
    /// is the project's from then on, also after the last comment is deleted.
    fn check_comments_folder_ownership(format: &str, field: &str, record: serde_json::Value) {
        use pcbcraft_engine::{
            PLACE_SYMBOL,
            review_comments::{ADD, DELETE},
        };
        use serde_json::{Value, json};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("board");
        let header = |documents: &pcbcraft_engine::persistence::Documents| serde_json::from_slice::<Value>(&documents[ENTRY_POINT]).unwrap();
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Board"})).unwrap();
        let mut authored = encode_documents(session.snapshot().unwrap()).unwrap();
        let mut entry = header(&authored);
        entry["format"] = json!(format);
        entry[field] = record;
        authored.insert(ENTRY_POINT.to_owned(), serde_json::to_vec(&entry).unwrap());
        session.open_snapshot(decode_documents(&authored).unwrap());
        let saved = |session: &Session| encode_documents(session.snapshot().unwrap()).unwrap();
        let first = saved(&session);
        assert_eq!((&header(&first)["format"], header(&first).get("comments")), (&json!(format), None));
        save(&root, None, &first, &mut |_| Ok(())).unwrap();

        let comments = root.join("comments");
        let theirs = comments.join("00000000-0000-0000-0000-000000000084.json");
        fs::create_dir(&comments).unwrap();
        fs::write(comments.join("README.md"), "notes").unwrap();
        fs::write(&theirs, "mine").unwrap();
        let place = json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":session.revision()});
        session.apply(PLACE_SYMBOL, &place).unwrap();
        let unowned = saved(&session);
        save(&root, Some(&first), &unowned, &mut |_| Ok(())).unwrap();
        assert!(open(&root).unwrap().review_comments().is_empty());
        assert_eq!(fs::read(&theirs).unwrap(), b"mine");
        fs::remove_file(&theirs).unwrap();

        let params = json!({"at":{"x_nm":0,"y_nm":0},"text":"Check this","author":"Ada","expected_revision":session.revision()});
        let id = session.execute(ADD, &params).unwrap()["comment"].as_str().unwrap().to_owned();
        let commented = saved(&session);
        assert_eq!((&header(&commented)["format"], &header(&commented)["comments"]), (&json!(format), &json!(true)));
        save(&root, Some(&unowned), &commented, &mut |_| Ok(())).unwrap();
        assert_eq!(load(&root).unwrap(), commented);
        assert_eq!(open(&root).unwrap().review_comments().len(), 1);

        session.open_snapshot(open(&root).unwrap());
        session.execute(DELETE, &json!({"comment":id,"expected_revision":session.revision()})).unwrap();
        let emptied = saved(&session);
        assert_eq!(header(&emptied)["comments"], json!(true));
        save(&root, Some(&commented), &emptied, &mut |_| Ok(())).unwrap();
        let file = comments.join(format!("{id}.json"));
        assert!(!file.exists());
        assert_eq!(fs::read(comments.join("README.md")).unwrap(), b"notes");
        assert_eq!(load(&root).unwrap(), emptied);
        fs::write(&file, &commented[&format!("comments/{id}.json")]).unwrap();
        assert_eq!(open(&root).unwrap().review_comments().len(), 1);
    }

    /// Older entry points keep the variants namespace unowned. A first variant save may
    /// claim it only if the folder and its document paths are available.
    #[test]
    fn first_variant_save_preserves_unmanaged_paths() {
        use pcbcraft_engine::CREATE_VARIANT;
        use serde_json::json;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("legacy-project");
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Legacy project"})).unwrap();
        let empty = encode_documents(session.snapshot().unwrap()).unwrap();
        save(&root, None, &empty, &mut |_| Ok(())).unwrap();
        let id = "00000000-0000-0000-0000-000000000084";
        session.apply(CREATE_VARIANT, &json!({"variant":id,"name":"Lite","expected_revision":session.revision()})).unwrap();
        let authored = encode_documents(session.snapshot().unwrap()).unwrap();

        let variants = root.join("variants");
        let notes = b"Unmanaged variant notes";
        let check_collision = |unmanaged: &Path| {
            fs::write(unmanaged, notes).unwrap();
            assert!(open(&root).unwrap().assembly_variants().is_empty());
            assert!(preview(&root).is_ok());
            let before = tree(&root);
            let error = save(&root, Some(&empty), &authored, &mut |_| Ok(())).unwrap_err();
            assert!(error.contains("variants"), "{error}");
            assert_eq!(tree(&root), before);
            assert_eq!(fs::read(unmanaged).unwrap(), notes);
        };
        check_collision(&variants);
        fs::remove_file(&variants).unwrap();
        fs::create_dir(&variants).unwrap();
        let unregistered = variants.join(format!("{id}.json"));
        check_collision(&unregistered);

        fs::rename(unregistered, variants.join("README.md")).unwrap();
        save(&root, Some(&empty), &authored, &mut |_| Ok(())).unwrap();
        assert_eq!(load(&root).unwrap(), authored);
        assert_eq!(fs::read(variants.join("README.md")).unwrap(), notes);
    }

    /// A project with decoupling settings owns its `comments` folder only once it has had a comment.
    #[test]
    fn a_decoupling_project_owns_comments_from_the_first_one() {
        check_comments_folder_ownership("pcbcraft-project/80", "decoupling", serde_json::json!({"max_distance_nm":3_000_000}));
    }

    /// An older project whose layout root is named `variants` keeps unrelated files in it and
    /// beside its board: only the variant documents directly in `variants/` are read.
    ///
    /// A `comments` layout root holds its board beside the review comments in the same way.
    #[test]
    fn a_variants_layout_root_keeps_registry_only_reads() {
        use serde_json::json;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("rooted");
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Rooted","create_board":true})).unwrap();
        let project = std::sync::Arc::new(session.snapshot().unwrap().with_board_folders("variants").unwrap());
        let documents = encode_documents(project).unwrap();
        let board = documents.keys().find(|path| path.ends_with("board.json")).unwrap().clone();
        assert!(board.starts_with("variants/boards/"), "{board}");
        save(&root, None, &documents, &mut |_| Ok(())).unwrap();
        fs::write(root.join(&board).with_file_name("README.md"), "notes").unwrap();
        fs::write(root.join("variants/README.md"), "notes").unwrap();
        open(&root).unwrap();
        preview(&root).unwrap();

        let root = dir.path().join("reviewed");
        let project = std::sync::Arc::new(session.snapshot().unwrap().with_board_folders("comments").unwrap());
        session.open_snapshot(project);
        let before = encode_documents(session.snapshot().unwrap()).unwrap();
        save(&root, None, &before, &mut |_| Ok(())).unwrap();
        let params = json!({"at":{"x_nm":0,"y_nm":0},"text":"Check this","author":"Ada","expected_revision":session.revision()});
        session.execute(pcbcraft_engine::review_comments::ADD, &params).unwrap();
        let after = encode_documents(session.snapshot().unwrap()).unwrap();
        save(&root, Some(&before), &after, &mut |_| Ok(())).unwrap();
        assert_eq!(load(&root).unwrap(), after);
        assert_eq!(open(&root).unwrap().review_comments().len(), 1);
    }

    /// A project with voltage rating rules owns its `comments` folder only once it has had a comment.
    #[test]
    fn a_rating_rules_project_owns_comments_from_the_first_one() {
        let rule = serde_json::json!({"category":{"library":"rating-test","id":"capacitor"},"field":"fixture:voltage-rating","percent":50});
        check_comments_folder_ownership("pcbcraft-project/81", "rating_rules", serde_json::json!([rule]));
    }

    /// A project with waived ERC findings owns its `comments` folder only once it has had a comment.
    #[test]
    fn a_waiver_project_owns_comments_from_the_first_one() {
        let waiver =
            serde_json::json!({"finding":{"key":"no_connect:component-1:1"},"circuit":"0123456789abcdef0123456789abcdef","reason":"Not used"});
        check_comments_folder_ownership("pcbcraft-project/82", "erc_waivers", serde_json::json!([waiver]));
    }

    /// Capture every name and file byte so previews cannot silently create locks or recover data.
    pub(super) fn tree(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut output = BTreeMap::new();
        for entry in fs::read_dir(root).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                output.extend(tree(&path));
            } else {
                output.insert(path.clone(), fs::read(path).unwrap());
            }
        }
        output
    }

    /// Preview folders and entry points without creating a save lock, and archives without writes.
    #[test]
    fn preview_is_read_only_and_uses_the_native_formats() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        fs::create_dir(&root).unwrap();
        for (path, bytes) in encode_documents(project()).unwrap() {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        let archive = dir.path().join("project.pc");
        fs::write(&archive, encode_packed(project()).unwrap()).unwrap();
        let before = tree(dir.path());
        for path in [&root, &root.join(ENTRY_POINT), &archive] {
            assert_eq!(preview(path).unwrap().symbols().len(), 1);
        }
        assert_eq!(tree(dir.path()), before);
    }

    /// Schematic-only previous projects preview without writes, reject mixed entry points,
    /// and detect external changes before a first-save migration can publish anything.
    #[test]
    fn previous_schematic_project_preview_and_migration_refusals() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("old");
        fs::create_dir(&root).unwrap();
        let before = encode_documents(project()).unwrap();
        for (path, bytes) in &before {
            let path = root.join(if path == ENTRY_POINT { "project.pc" } else { path });
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        let original = tree(dir.path());
        assert_eq!(preview(&root).unwrap().symbols().len(), 1);
        assert_eq!(tree(dir.path()), original);
        let loaded = open(&root).unwrap();
        let prepared = layout::prepare(loaded, Some(&root), Some(&before)).unwrap();
        let after = encode_documents(prepared).unwrap();
        fs::copy(root.join("project.pc"), root.join(ENTRY_POINT)).unwrap();
        assert!(preview(&root).is_err());
        assert!(open(&root).is_err());
        fs::remove_file(root.join(ENTRY_POINT)).unwrap();
        let mut changed = before[ENTRY_POINT].clone();
        changed.push(b' ');
        fs::write(root.join("project.pc"), changed).unwrap();
        let external = tree(&root);
        assert!(save(&root, Some(&before), &after, &mut |_| Ok(())).is_err());
        assert_eq!(tree(&root), external);
        fs::write(root.join("project.pc"), &before[ENTRY_POINT]).unwrap();
        save(&root, Some(&before), &after, &mut |_| Ok(())).unwrap();
        assert!(!root.join("project.pc").exists());
        assert_eq!(preview(&root).unwrap().symbols().len(), 1);
        assert_eq!(load(&root).unwrap(), after);
    }

    /// Contended projects return immediately; pending recovery stays untouched until an explicit
    /// ordinary open completes it. Neither failure can turn a thumbnail into a write operation.
    #[test]
    fn preview_refuses_active_writers_and_never_recovers_a_save() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        let original = project();
        let documents = encode_documents(original.clone()).unwrap();
        save(&root, None, &documents, &mut |_| Ok(())).unwrap();
        let lock = fs::OpenOptions::new().read(true).write(true).open(dir.path().join(".project.pcbcraft-lock")).unwrap();
        crate::try_lock(&lock).unwrap();
        assert!(preview(&root).is_err());
        lock.unlock().unwrap();
        let changed = encode_documents(Arc::new(original.renamed("Changed").unwrap())).unwrap();
        let result = save(&root, Some(&documents), &changed, &mut |phase| {
            if phase == "journal" { Err("Simulated interruption".to_owned()) } else { Ok(()) }
        });
        assert!(result.is_err());
        let before = tree(dir.path());
        assert!(preview(&root).is_err());
        assert!(preview(&root.join(ENTRY_POINT)).is_err());
        assert_eq!(tree(dir.path()), before);
        assert_eq!(open(&root).unwrap().name, "Changed");
    }

    /// On Windows a folder's new save lock is created hidden, as its leading dot hides it on Linux
    /// and macOS. A visible lock file left by an earlier build keeps its attributes and still
    /// serializes access: a held lock refuses an open, and the project opens once it's released.
    #[cfg(windows)]
    #[test]
    fn windows_save_locks_are_created_hidden() {
        use std::os::windows::fs::MetadataExt;
        let hidden = |path: &Path| fs::metadata(path).unwrap().file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0;
        let dir = tempfile::tempdir().unwrap();
        let documents = encode_documents(project()).unwrap();
        save(&dir.path().join("fresh"), None, &documents, &mut |_| Ok(())).unwrap();
        assert!(hidden(&dir.path().join(".fresh.pcbcraft-lock")));

        let root = dir.path().join("earlier");
        let earlier = dir.path().join(".earlier.pcbcraft-lock");
        fs::write(&earlier, b"").unwrap();
        save(&root, None, &documents, &mut |_| Ok(())).unwrap();
        assert!(!hidden(&earlier));
        let held = open_lock_file(&earlier).unwrap();
        crate::try_lock(&held).unwrap();
        assert!(open(&root).unwrap_err().contains("Could not lock"));
        held.unlock().unwrap();
        assert_eq!(encode_documents(open(&root).unwrap()).unwrap(), documents);
    }
    /// Opening a folder through the shared reader, as `pcbcraft-cli mcp --project` does, names a
    /// failing document by the path people use, not its Windows `\\?\` form (#154). The error
    /// still names the file, so the person can find it.
    #[test]
    fn open_errors_name_documents_without_the_windows_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("oversized");
        save(&root, None, &encode_documents(project()).unwrap(), &mut |_| Ok(())).unwrap();
        let maximum = pcbcraft_engine::persistence::MAX_DOCUMENT_BYTES;
        fs::write(root.join("board.json"), vec![b' '; maximum + 1]).unwrap();
        let error = open(&root).unwrap_err();
        assert!(error.ends_with(&format!("board.json: limit document_bytes ({maximum}) exceeded: count {}", maximum + 1)), "{error}");
        assert!(!error.contains(r"\\?\"), "{error}");
    }

    #[test]
    fn direct_oversized_split_entry_open_and_preview_name_the_document() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let maximum = pcbcraft_engine::persistence::MAX_DOCUMENT_BYTES;
        for name in [ENTRY_POINT, "project.pc"] {
            let path = dir.path().join(name);
            File::create(&path).unwrap().set_len((maximum + 4096) as u64).unwrap();
            let chosen = plain_path_if_equivalent(root.join(name));
            let expected = format!("{}: limit document_bytes ({maximum}) exceeded: count {}", chosen.display(), maximum + 1);
            assert_eq!(open(&path).unwrap_err(), expected);
            assert_eq!(preview(&path).unwrap_err(), expected);
        }
    }

    /// A mapped network drive canonicalizes to `\\?\UNC\server\share\…`, which dunce keeps.
    /// The folder is shown as the drive path people chose, or else as `\\server\share\…`.
    #[test]
    fn share_folders_keep_the_mapped_drive_or_plain_share_spelling() {
        let canonical = Path::new(r"\\?\UNC\nas\projects\Boards\Relay");
        let same = |accepted: &'static [&'static str]| move |candidate: &Path| accepted.iter().any(|path| Path::new(path) == candidate);
        let mapped = same(&[r"N:\Boards\Relay", r"\\nas\projects\Boards\Relay"]);
        let spelled = |given: &str, same_folder: &dyn Fn(&Path) -> bool| share_spelling(Path::new(given), canonical, same_folder);

        assert_eq!(spelled(r"N:\Boards\Relay", &mapped), Some(PathBuf::from(r"N:\Boards\Relay")));
        assert_eq!(spelled("N:/Boards/Relay", &mapped), Some(PathBuf::from(r"N:\Boards\Relay")));
        // Dot segments, a final symlink and an unmapped drive fall back to the share spelling.
        assert_eq!(spelled(r"N:\Boards\..\Boards\Relay", &mapped), Some(PathBuf::from(r"\\nas\projects\Boards\Relay")));
        assert_eq!(spelled(r"N:\Boards\Link", &mapped), Some(PathBuf::from(r"\\nas\projects\Boards\Relay")));
        assert_eq!(spelled(r"N:\Boards\Relay", &same(&[r"\\nas\projects\Boards\Relay"])), Some(PathBuf::from(r"\\nas\projects\Boards\Relay")));
        assert_eq!(spelled(r"\\nas\projects\Boards\Relay", &mapped), Some(PathBuf::from(r"\\nas\projects\Boards\Relay")));
        assert_eq!(spelled("Relay", &mapped), Some(PathBuf::from(r"\\nas\projects\Boards\Relay")));
        // Neither spelling reads as the same folder (very long or unusual names): keep `\\?\UNC\`.
        assert_eq!(spelled(r"N:\Boards\Relay", &same(&[])), None);
        // A drive mapped straight to the share keeps its letter at the root.
        let share_root = Path::new(r"\\?\UNC\nas\projects");
        let root_mapped = same(&[r"N:\", r"\\nas\projects"]);
        assert_eq!(share_spelling(Path::new(r"N:\"), share_root, &root_mapped), Some(PathBuf::from(r"N:\")));
        assert_eq!(share_spelling(Path::new("N:/"), share_root, &root_mapped), Some(PathBuf::from(r"N:\")));
        // Local and non-Windows paths are left to `plain_path_if_equivalent`.
        assert_eq!(share_spelling(Path::new(r"C:\Boards"), Path::new(r"\\?\C:\Boards"), &|_| true), None);
        assert_eq!(share_spelling(Path::new("/srv/boards"), Path::new("/srv/boards"), &|_| true), None);
    }

    /// A local target is the canonical parent joined with the name, in its plain spelling,
    /// both for file operations and for display.
    #[test]
    fn canonical_target_is_the_plain_canonical_parent_and_name() {
        let dir = tempfile::tempdir().unwrap();
        let canonical = fs::canonicalize(dir.path()).unwrap();
        let target = plain_path_if_equivalent(canonical.join("board.pc"));
        assert_eq!(canonical_target(&dir.path().join("."), "board.pc".as_ref()).unwrap(), (target.clone(), target));
        let folder = plain_path_if_equivalent(canonical);
        assert_eq!(canonical_path(&dir.path().join(".")).unwrap(), (folder.clone(), folder));
        assert!(canonical_target(&dir.path().join("missing"), "board.pc".as_ref()).is_err());
    }

    /// Errors about the resolved share name the drive spelling people chose instead.
    #[test]
    fn errors_name_the_shown_spelling() {
        let resolved = Path::new(r"\\?\UNC\nas\projects\Relay\board.pc");
        let shown = Path::new(r"N:\Relay\board.pc");
        let error = r"\\?\UNC\nas\projects\Relay\board.json: exceeds size limit".to_owned();
        assert_eq!(spell_as_shown(error.clone(), resolved, shown), r"N:\Relay\board.json: exceeds size limit");
        assert_eq!(spell_as_shown(error.clone(), resolved, resolved), error);
    }
}
