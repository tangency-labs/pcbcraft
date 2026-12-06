//! Desktop file dialog, bounded read, and atomic publication, run by the file worker.

use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

use pcbcraft_engine::{
    Project, UNTITLED,
    persistence::{
        Documents, ENTRY_POINT, Encoding, decode_documents, decode_packed, encode_deflated_packed_documents, encode_documents,
        encode_packed_documents, has_current_write_formats, read_bytes,
    },
};

use super::{Outcome, SaveFormat, Saved, Upgrades, file_name_for, retain_unchanged_documents};
use pcbcraft_storage as folder;

#[derive(Clone, Debug)]
pub(super) struct Target {
    path: PathBuf,
    shown: PathBuf,
    bytes: Arc<[u8]>,
    encoding: Encoding,
    documents: Option<Arc<Documents>>,
    needs_manifest: bool,
    needs_upgrade: bool,
    added_manifest: bool,
    deflated: bool,
    archive_cleanup: Option<Result<PathBuf, String>>,
    // A temporary second name, not an open handle to the user's archive.
    published_archive: Option<Arc<tempfile::TempPath>>,
}

impl Target {
    /// Distinguish local copies without deriving project or document identity from the path.
    pub(super) fn arrangement_location(&self) -> String {
        self.path.as_os_str().as_encoded_bytes().iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// The normalized folder or archive that the worker successfully opened/saved. Every later
    /// read, save and lock uses this resolved path, never [`Self::shown_path`].
    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    /// The same location as people chose it, for Recent projects and file reports: a mapped
    /// network drive keeps its letter here (#929). Display only: the letter can be remapped.
    pub(super) fn shown_path(&self) -> &Path {
        &self.shown
    }

    /// Resolve the project folder for external file dialogs without probing the filesystem.
    pub(super) fn project_directory(&self) -> Option<&Path> {
        match self.encoding {
            Encoding::Json => Some(self.path()),
            Encoding::Zip => self.path().parent(),
        }
    }

    /// Explain the next save when an archive needs migration or a verified manifest.
    pub(super) fn open_notice(&self) -> String {
        if self.needs_manifest { "Project opened · Save will upgrade the project package".to_owned() } else { "Project opened".to_owned() }
    }

    /// `archive` for a packed `.pc` file, `folder` for a project folder, as `file.save_as` names them.
    pub(super) fn format(&self) -> &'static str {
        if self.encoding == Encoding::Zip { "archive" } else { "folder" }
    }

    /// Tell the editor whether this save added the archive's first manifest.
    pub(super) fn added_manifest(&self) -> bool {
        self.added_manifest
    }

    /// Whether the next Save to this location would perform a first-time container, entry-point,
    /// layout or document-format upgrade.
    pub(super) fn needs_upgrade(&self) -> bool {
        self.needs_upgrade
    }

    /// Report the source disposition once, when the editor adopts the new archive. The path is
    /// the source folder's shown spelling, as Recent projects store it.
    pub(super) fn take_archive_cleanup(&mut self) -> Option<Result<PathBuf, String>> {
        self.archive_cleanup.take()
    }
}

/// Whether first Save would add missing storage layout or sheet-occurrence metadata.
fn snapshot_needs_layout_upgrade(snapshot: &Project) -> bool {
    snapshot.layout_root().is_none() || !snapshot.has_sheet_occurrences()
}

/// Prefer the first available directory and validate the selected project on the file worker.
/// A removed or unavailable directory falls back to the next choice or the platform default.
pub(super) fn open(directories: [Option<&Path>; 2], pick: impl FnOnce(Option<&Path>) -> Option<PathBuf>) -> Result<Outcome, String> {
    let directory = directories.into_iter().flatten().find(|path| path.is_dir());
    let Some(path) = pick(directory) else {
        return Ok(Outcome::Cancelled);
    };
    load(&path).map(Outcome::Opened)
}

/// Open the native picker for a project entry point or a packed archive.
#[cfg(not(test))]
pub(super) fn pick_project_file(directory: Option<&Path>) -> Option<PathBuf> {
    let dialog = rfd::FileDialog::new().set_title("Open Project").add_filter("PCBCraft project", &["pc", "json", "zip"]);
    let dialog = match directory {
        Some(path) => dialog.set_directory(path),
        None => dialog,
    };
    dialog.pick_file()
}

/// Choose one interchange entry point. The file type determines the import scope.
#[cfg(not(test))]
pub(super) fn pick_kicad_source() -> Option<PathBuf> {
    rfd::FileDialog::new().set_title("Import").add_filter("KiCad files", &["kicad_pro", "kicad_sch", "kicad_pcb"]).pick_file()
}

/// Locate a renamed or relocated root when a selected KiCad project has no same-stem schematic.
#[cfg(not(test))]
pub(super) fn pick_kicad_schematic(project: &Path) -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title("Locate the KiCad project's schematic")
        .set_directory(project.parent().unwrap_or(Path::new(".")))
        .add_filter("KiCad schematic", &["kicad_sch"])
        .pick_file()
}

/// Load a project from a chosen path without changing the active editor. Resolve nameless
/// directories (`..`, filesystem roots and Windows drive/share roots) on this worker, where
/// filesystem lookup may block. Named targets keep the ordinary parent normalization.
pub(super) fn load(path: &Path) -> Result<Saved, String> {
    let (path, shown) = if path.file_name().is_none() { folder::canonical_path(path).map_err(|error| error.to_string())? } else { normalize(path)? };
    load_resolved(&path, &shown).map_err(|error| folder::spell_as_shown(error, &path, &shown))
}

/// Load a target already resolved by `pcbcraft_storage::canonical_path`, keeping `shown` for display.
pub(super) fn load_as(path: &Path, shown: &Path) -> Result<Saved, String> {
    load_resolved(path, shown).map_err(|error| folder::spell_as_shown(error, path, shown))
}

/// Load the project at the resolved `path`, keeping `shown` as its display spelling.
fn load_resolved(path: &Path, shown: &Path) -> Result<Saved, String> {
    let path = path.to_owned();
    let shown_parent = || shown.parent().unwrap_or(shown);
    // Keep old recent-history entry paths usable after successful entry-point migration.
    if path.file_name().is_some_and(|name| name == "project.pc")
        && matches!(fs::symlink_metadata(&path), Err(e) if e.kind() == io::ErrorKind::NotFound)
        && let Some(root) = path.parent()
        && root.join(ENTRY_POINT).try_exists().map_err(|e| e.to_string())?
    {
        return load_folder(root, shown_parent());
    }
    if path.file_name().is_some_and(|name| name == ENTRY_POINT || name == "project.pc")
        && let Some(root) = path.parent()
        && root.join(".pcbcraft-save").try_exists().map_err(|e| e.to_string())?
    {
        return load_folder(root, shown_parent());
    }
    if fs::symlink_metadata(&path).map_err(|e| e.to_string())?.is_dir() {
        return load_folder(&path, shown);
    }
    // A folder entry point has one fixed name; other files must be complete ZIP packages.
    let bytes = read(&path).map_err(|error| format!("Could not read project: {error}"))?;
    let encoding = Encoding::detect(&bytes);
    if encoding == Encoding::Json {
        if path.file_name().is_some_and(|name| name == ENTRY_POINT || name == "project.pc") {
            return load_folder(path.parent().ok_or("Project has no parent folder")?, shown_parent());
        }
        return Err(pcbcraft_engine::persistence::UNSUPPORTED_PROJECT_LAYOUT.to_owned());
    }
    let packed = decode_packed(&bytes)?;
    let needs_upgrade =
        packed.needs_manifest || !has_current_write_formats(&packed.documents, &packed.project) || snapshot_needs_layout_upgrade(&packed.project);
    let (snapshot, documents, needs_manifest) = (packed.project, Some(Arc::new(packed.documents)), packed.needs_manifest);
    Saved {
        snapshot,
        opened: None,
        upgrades: Upgrades::default(),
        target: Target {
            path,
            shown: shown.to_owned(),
            bytes: bytes.into(),
            encoding,
            documents,
            needs_manifest,
            needs_upgrade,
            added_manifest: false,
            deflated: packed.deflated,
            archive_cleanup: None,
            published_archive: None,
        },
    }
    .prepare_open()
}

/// Read and cross-validate all folder documents before returning an adoptable snapshot.
/// `shown` is the display spelling of `root`.
fn load_folder(root: &Path, shown: &Path) -> Result<Saved, String> {
    let (documents, migrated_documents) = folder::load_with_upgrade(root)?;
    let snapshot = decode_documents(&documents)?;
    let needs_upgrade = migrated_documents || !has_current_write_formats(&documents, &snapshot) || snapshot_needs_layout_upgrade(&snapshot);
    Saved {
        snapshot,
        opened: None,
        upgrades: Upgrades::default(),
        target: Target {
            path: root.to_owned(),
            shown: shown.to_owned(),
            bytes: Arc::from([]),
            encoding: Encoding::Json,
            documents: Some(Arc::new(documents)),
            needs_manifest: false,
            needs_upgrade,
            added_manifest: false,
            deflated: false,
            archive_cleanup: None,
            published_archive: None,
        },
    }
    .prepare_open()
}

/// Save the existing target in place when no format is requested. Otherwise ask for a new
/// destination in the requested format (a folder by default).
/// Unchanged documents retain their bytes; dismissing the picker returns `Outcome::Cancelled`.
/// A first save suggests the project's name; one still named Untitled is saved under its chosen
/// folder or archive name (see [`name_for`]); success carries the original captured snapshot.
pub(super) fn save(snapshot: Arc<Project>, previous: Option<&(Arc<Project>, Target)>, format: Option<SaveFormat>) -> Result<Outcome, String> {
    if let Some((old, target)) = previous.filter(|_| format.is_none()) {
        return save_target(snapshot, Some(old), target.clone(), &mut |_| Ok(()));
    }
    let suggestion = match previous.and_then(|(_, target)| target.path.file_name()).and_then(|name| name.to_str()) {
        Some(file) => stem(file).to_owned(),
        None => file_name_for(&snapshot.name),
    };
    let mut dialog = rfd::FileDialog::new();
    if let Some(parent) = previous.and_then(|(_, target)| target.path.parent()) {
        dialog = dialog.set_directory(parent);
    }
    let format = format.unwrap_or_default();
    let path = match format {
        SaveFormat::Folder => dialog.set_title("Create project folder").set_file_name(suggestion).save_file(),
        SaveFormat::Archive | SaveFormat::ArchiveFolder { .. } => {
            dialog.add_filter("Packed PCBCraft project", &["pc"]).set_file_name(format!("{suggestion}.pc")).save_file()
        }
    };
    let Some(path) = path else {
        return Ok(Outcome::Cancelled);
    };
    save_new(snapshot, previous, format, path)
}

/// Publish to a destination the person chose, which must not exist yet, adding `.pc` to an
/// archive name without it. An Untitled project saved for the first time takes the destination's
/// name (see [`name_for`]). Success carries the original captured snapshot for metadata
/// adoption across history, including an already-prepared layout. Failure adopts nothing.
pub(super) fn save_new(
    snapshot: Arc<Project>,
    previous: Option<&(Arc<Project>, Target)>,
    format: SaveFormat,
    path: PathBuf,
) -> Result<Outcome, String> {
    save_new_with(snapshot, previous, format, path, folder::trash_archived_folder)
}

/// Verify the published archive before performing any explicitly requested source cleanup.
/// Inject Trash for tests without invoking the platform service.
fn save_new_with(
    snapshot: Arc<Project>,
    previous: Option<&(Arc<Project>, Target)>,
    format: SaveFormat,
    path: PathBuf,
    trash: impl FnOnce(&Path, &Documents) -> Result<(), String>,
) -> Result<Outcome, String> {
    let (path, shown) = normalize(&with_extension(format, path)?)?;
    let archive_source = if let SaveFormat::ArchiveFolder { .. } = format {
        let (_, source) = previous.filter(|(_, target)| target.encoding == Encoding::Json).ok_or("Open a project folder to archive it.")?;
        let source_root = fs::canonicalize(&source.path).map_err(|error| error.to_string())?;
        let parent = fs::canonicalize(path.parent().ok_or("Project file has no parent directory")?).map_err(|error| error.to_string())?;
        if parent.starts_with(source_root) {
            return Err("Save the archive outside the original project folder.".into());
        }
        Some(source)
    } else {
        None
    };
    let original = snapshot.clone();
    let snapshot = name_for(&snapshot, previous.is_some(), &path).map_or(snapshot, Arc::new);
    let mut target = Target {
        path,
        shown,
        bytes: Arc::from([]),
        encoding: if format == SaveFormat::Folder { Encoding::Json } else { Encoding::Zip },
        documents: None,
        needs_manifest: false,
        needs_upgrade: false,
        added_manifest: false,
        deflated: archive_source.is_some(),
        archive_cleanup: None,
        published_archive: None,
    };
    let snapshot = folder::layout::prepare(snapshot, (target.encoding == Encoding::Json).then_some(target.path.as_path()), None)?;
    let documents = working_documents(&snapshot, previous.map(|(old, _)| old), previous.and_then(|(_, target)| target.documents.as_deref()))?;
    if target.encoding == Encoding::Zip {
        target.bytes = pack(documents.clone(), target.deflated)?.into();
        if archive_source.is_some() && decode_packed(&target.bytes)?.documents != documents {
            return Err("The archive did not reproduce the saved project documents.".into());
        }
        drop(publish(&target.path, None, &target.bytes, &mut |_| Ok(()))?);
    } else {
        folder::save(&target.path, None, &documents, &mut |_| Ok(()))?;
    }
    if let Some(source) = archive_source {
        let _lock = lock_archive(&target.path)?;
        if existing(&target.path)?.as_deref() != Some(target.bytes.as_ref()) {
            return Err("The published archive changed before it could be verified. The original folder was kept.".into());
        }
        if matches!(format, SaveFormat::ArchiveFolder { trash_source: true }) {
            let baseline = source.documents.as_deref().ok_or("Missing original project documents.")?;
            target.archive_cleanup = Some(trash(&source.path, baseline).map(|()| source.shown.clone()));
        }
    }
    target.documents = Some(Arc::new(documents));
    Ok(Outcome::Saved(Saved { snapshot, opened: None, upgrades: Upgrades::default(), target }, original))
}

/// Add `.pc` to an archive destination without it (in any case); folders and `.pc` names are kept.
pub(super) fn with_extension(format: SaveFormat, mut path: PathBuf) -> Result<PathBuf, String> {
    if format != SaveFormat::Folder && !path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("pc")) {
        let mut name = path.file_name().ok_or("Missing project filename")?.to_os_string();
        name.push(".pc");
        path.set_file_name(name);
    }
    Ok(path)
}

/// Preserve the project's chosen ZIP encoding on subsequent saves.
fn pack(documents: Documents, deflated: bool) -> Result<Vec<u8>, String> {
    if deflated { encode_deflated_packed_documents(documents) } else { encode_packed_documents(documents) }
}

/// Strip a project extension from a folder or archive file name.
fn stem(file: &str) -> &str {
    file.rsplit_once('.').filter(|(_, extension)| extension.eq_ignore_ascii_case("pc")).map_or(file, |(name, _)| name)
}

/// Name an Untitled project after the destination of its first save, as SolidCraft does. A project
/// saved before, named by the person, or given a destination whose name isn't a valid project name
/// keeps its name, and `None` is returned.
fn name_for(snapshot: &Project, saved_before: bool, path: &Path) -> Option<Project> {
    if saved_before || snapshot.name != UNTITLED {
        return None;
    }
    snapshot.renamed(stem(path.file_name()?.to_str()?)).ok()
}

/// Save with current headers and retain exact unaffected bytes, including on Save As.
fn working_documents(snapshot: &Arc<Project>, previous: Option<&Arc<Project>>, original: Option<&Documents>) -> Result<Documents, String> {
    if previous.is_some_and(|old| Arc::ptr_eq(old, snapshot))
        && let Some(original) = original
        && has_current_write_formats(original, snapshot)
    {
        return Ok(original.clone());
    }
    let mut documents = encode_documents(snapshot.clone())?;
    if let (Some(old), Some(original)) = (previous, original) {
        let canonical = encode_documents(old.clone())?;
        retain_unchanged_documents(
            &mut documents,
            &canonical,
            original,
            old.board_document_path().as_deref(),
            snapshot.board_document_path().as_deref(),
        )?;
    }
    Ok(documents)
}

/// Publish a folder or v3 archive while retaining unchanged input bytes. Comparing each old
/// canonical document preserves custom formatting in files unaffected by the current edit.
/// The first save prepares a board-folder migration even for an unchanged flat snapshot;
/// the captured snapshot is returned for metadata adoption only after successful publication.
fn save_target(
    snapshot: Arc<Project>,
    previous: Option<&Arc<Project>>,
    mut target: Target,
    checkpoint: &mut impl FnMut(&str) -> Result<(), String>,
) -> Result<Outcome, String> {
    let original = snapshot.clone();
    let snapshot =
        folder::layout::prepare(snapshot, (target.encoding == Encoding::Json).then_some(target.path.as_path()), target.documents.as_deref())?;
    let unchanged = previous.is_some_and(|old| Arc::ptr_eq(old, &snapshot));
    if target.encoding == Encoding::Zip {
        let bytes = if unchanged && !target.needs_upgrade {
            target.bytes.clone()
        } else {
            let documents = working_documents(&snapshot, previous, target.documents.as_deref())?;
            let bytes = pack(documents.clone(), target.deflated)?;
            target.documents = Some(Arc::new(documents));
            Arc::from(bytes)
        };
        target.published_archive = publish(&target.path, previous.map(|_| target.bytes.as_ref()), &bytes, checkpoint)?.map(Arc::new);
        target.added_manifest = target.needs_manifest;
        target.needs_manifest = false;
        target.needs_upgrade = false;
        target.bytes = bytes;
    } else {
        let documents = working_documents(&snapshot, previous, target.documents.as_deref())?;
        folder::save(&target.path, target.documents.as_deref(), &documents, checkpoint)?;
        target.needs_upgrade = false;
        target.documents = Some(Arc::new(documents));
    }
    Ok(Outcome::Saved(Saved { snapshot, opened: None, upgrades: Upgrades::default(), target }, original))
}

/// Canonicalize the parent directory so application instances use the same lock for the destination.
/// Returns that resolved target for file operations, then the spelling Recent projects show and
/// store (see [`Target::shown_path`]). A Windows target comes back in its plain `C:\…` spelling,
/// not `\\?\C:\…` (#154), whenever Windows reads that spelling as the same file. Otherwise, for
/// example a name ending in a dot, or `CON.pc` on Windows 10 and earlier, it keeps `\\?\`. A
/// mapped network drive resolves to `\\?\UNC\server\share\…` and is shown with its letter.
fn normalize(path: &Path) -> Result<(PathBuf, PathBuf), String> {
    let parent = path.parent().ok_or("Project file has no parent directory")?;
    let name = path.file_name().ok_or("Project file has no name")?;
    pcbcraft_storage::canonical_target(parent, name).map_err(|error| error.to_string())
}

/// Read only regular files and enforce the size bound even if the file grows after opening.
fn read(path: &Path) -> io::Result<Vec<u8>> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "project path is not a regular file"));
    }
    read_bytes(File::open(path)?)
}

/// Treat a missing destination as an empty baseline and propagate other failures.
fn existing(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("Could not check destination: {error}")),
    }
}

/// Lock the archive's sibling lock file across publication or verified folder cleanup.
fn lock_archive(path: &Path) -> Result<File, String> {
    let lock = pcbcraft_storage::open_archive_save_lock(path).map_err(|error| format!("Could not open save lock: {error}"))?;
    lock.try_lock().map_err(|error| format!("Could not lock project for saving: {error}"))?;
    Ok(lock)
}

/// Serialize writers using a persistent sibling lock. Stage, flush, check the destination again,
/// then atomically publish. Preserve Unix permissions on replacement and leave an unchanged
/// file untouched. Tests can stop immediately before or after the atomic publication.
fn publish(
    path: &Path,
    expected: Option<&[u8]>,
    bytes: &[u8],
    checkpoint: &mut impl FnMut(&str) -> Result<(), String>,
) -> Result<Option<tempfile::TempPath>, String> {
    let verify = || {
        if existing(path)?.as_deref() != expected {
            let message = if expected.is_some() {
                "Project file changed on disk. Use Save As to keep your edits in a separate file."
            } else {
                "A file already exists at that destination. Choose a new filename."
            };
            return Err(message.to_owned());
        }
        Ok(())
    };
    if expected == Some(bytes) {
        return verify().map(|()| None);
    }
    let parent = path.parent().ok_or("Project file has no parent directory")?;
    let _lock = lock_archive(path)?;

    let mut staged = tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
    staged.write_all(bytes).and_then(|()| staged.as_file().sync_all()).map_err(|error| format!("Could not stage project: {error}"))?;
    checkpoint("staged")?;
    #[cfg(unix)]
    if expected.is_some() {
        let metadata = fs::symlink_metadata(path).map_err(|error| format!("Could not read project permissions: {error}"))?;
        if !metadata.is_file() {
            return Err("Project destination is no longer a regular file.".to_owned());
        }
        staged
            .as_file()
            .set_permissions(metadata.permissions())
            .and_then(|()| staged.as_file().sync_all())
            .map_err(|error| format!("Could not preserve project permissions: {error}"))?;
    }
    verify()?;
    #[cfg(test)]
    checkpoint("verified")?;
    // Pin the staged file's identity without keeping it open after publication. A failed
    // link (for example on FAT) skips only the sibling backup, never the project save.
    let witness = if expected.is_some() {
        tempfile::Builder::new()
            .prefix(".pcbcraft-backup-")
            .make_in(parent, |name| fs::hard_link(staged.path(), name))
            .ok()
            .map(tempfile::NamedTempFile::into_temp_path)
    } else {
        None
    };
    if expected.is_some() {
        staged.persist(path).map_err(|error| format!("Could not replace project: {error}"))?;
    } else {
        staged.persist_noclobber(path).map_err(|error| format!("Could not publish project: {error}"))?;
    }
    #[cfg(test)]
    checkpoint("published")?;
    Ok(witness)
}

pub(super) mod history;
#[cfg(test)]
mod interruption_tests;
#[cfg(test)]
mod split_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod window_tests;
