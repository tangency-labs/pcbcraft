//! Desktop file dialogs, Save As destinations and save-target bookkeeping, run by the file
//! worker. The storage work itself (opening with a save baseline, the baseline check and
//! minimal-diff publication) is shared with the headless CLI through
//! [`pcbcraft_storage::in_place`].

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use pcbcraft_engine::{
    Project, UNTITLED,
    persistence::{Documents, Encoding},
};
use pcbcraft_storage::in_place::{self, Baseline};

use super::{Outcome, SaveFormat, Saved, Upgrades, file_name_for};
use pcbcraft_storage as folder;

// Tests reach these through `use super::*`, as they did before the save core moved to storage.
#[cfg(test)]
use pcbcraft_engine::persistence::{ENTRY_POINT, decode_documents, decode_packed, encode_documents, encode_packed_documents};
#[cfg(test)]
use pcbcraft_storage::in_place::working_documents;
#[cfg(test)]
use std::fs::read;
#[cfg(all(test, unix))]
use std::io;

/// The desktop's saved location: the shared storage [`Baseline`] plus what the editor reports
/// about the last save.
#[derive(Clone, Debug)]
pub(super) struct Target {
    baseline: Baseline,
    shown: PathBuf,
    added_manifest: bool,
    archive_cleanup: Option<Result<PathBuf, String>>,
}

impl Target {
    /// A location just opened or published, with nothing to report yet.
    /// `shown` is the location as people chose it (see [`Self::shown_path`]).
    fn new(baseline: Baseline, shown: PathBuf) -> Self {
        Self { baseline, shown, added_manifest: false, archive_cleanup: None }
    }

    /// Distinguish local copies without deriving project or document identity from the path.
    pub(super) fn arrangement_location(&self) -> String {
        self.path().as_os_str().as_encoded_bytes().iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// The normalized folder or archive that the worker successfully opened/saved. Every later
    /// read, save and lock uses this resolved path, never [`Self::shown_path`].
    pub(super) fn path(&self) -> &Path {
        self.baseline.path()
    }

    /// The same location as people chose it, for Recent projects and file reports: a mapped
    /// network drive keeps its letter here (#929). Display only: the letter can be remapped.
    pub(super) fn shown_path(&self) -> &Path {
        &self.shown
    }

    /// Resolve the project folder for external file dialogs without probing the filesystem.
    pub(super) fn project_directory(&self) -> Option<&Path> {
        match self.baseline.encoding() {
            Encoding::Json => Some(self.path()),
            Encoding::Zip => self.path().parent(),
        }
    }

    /// Explain the next save when an archive needs migration or a verified manifest.
    pub(super) fn open_notice(&self) -> String {
        if self.baseline.needs_manifest() {
            "Project opened · Save will upgrade the project package".to_owned()
        } else {
            "Project opened".to_owned()
        }
    }

    /// `archive` for a packed `.pc` file, `folder` for a project folder, as `file.save_as` names them.
    pub(super) fn format(&self) -> &'static str {
        if self.baseline.encoding() == Encoding::Zip { "archive" } else { "folder" }
    }

    /// Replace this location's baseline with `failed`'s, the target a failed save handed back
    /// for its retry. A target for another location is ignored.
    pub(super) fn adopt_retry(&mut self, failed: Target) {
        if failed.path() == self.path() {
            self.baseline = failed.baseline;
        }
    }

    /// Tell the editor whether this save added the archive's first manifest.
    pub(super) fn added_manifest(&self) -> bool {
        self.added_manifest
    }

    /// Whether the next Save to this location would perform a first-time container, entry-point,
    /// layout or document-format upgrade.
    pub(super) fn needs_upgrade(&self) -> bool {
        self.baseline.needs_upgrade()
    }

    /// Report the source disposition once, when the editor adopts the new archive. The path is
    /// the source folder's shown spelling, as Recent projects store it.
    pub(super) fn take_archive_cleanup(&mut self) -> Option<Result<PathBuf, String>> {
        self.archive_cleanup.take()
    }

    /// The documents last read from or written to this location.
    #[cfg(test)]
    pub(super) fn documents(&self) -> Option<&Documents> {
        self.baseline.documents()
    }

    /// Whether this location is a folder or an archive.
    #[cfg(test)]
    pub(super) fn encoding(&self) -> Encoding {
        self.baseline.encoding()
    }

    /// Whether the archive's next save adds its first manifest.
    #[cfg(test)]
    pub(super) fn needs_manifest(&self) -> bool {
        self.baseline.needs_manifest()
    }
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

/// Capture the handles on the UI thread. rfd copies them, so retain the window
/// until the worker has finished using the dialog (including a companion picker).
#[derive(Default)]
pub(super) struct Picker {
    dialog: rfd::FileDialog,
    _parent: Option<Arc<winit::window::Window>>,
}

impl Picker {
    /// Bind the dialog to the current viewport when available, including for worker use.
    pub(super) fn new(parent: Option<Arc<winit::window::Window>>) -> Self {
        let mut dialog = rfd::FileDialog::new();
        if let Some(window) = parent.as_deref() {
            dialog = dialog.set_parent(window);
        }
        Self { dialog, _parent: parent }
    }
}

/// Open the native picker for a project entry point or a packed archive.
#[cfg(not(test))]
pub(super) fn pick_project_file(picker: &Picker, directory: Option<&Path>) -> Option<PathBuf> {
    let dialog = picker.dialog.clone().set_title("Open Project").add_filter("PCBCraft project", &["pc", "json", "zip"]);
    let dialog = match directory {
        Some(path) => dialog.set_directory(path),
        None => dialog,
    };
    dialog.pick_file()
}

/// Open the native picker for the project a new one starts from.
#[cfg(not(test))]
pub(super) fn pick_template_file(picker: &Picker, directory: Option<&Path>) -> Option<PathBuf> {
    let dialog = picker.dialog.clone().set_title("New from Template").add_filter("PCBCraft project", &["pc", "json", "zip"]);
    match directory {
        Some(path) => dialog.set_directory(path),
        None => dialog,
    }
    .pick_file()
}

/// Choose one interchange entry point. The file type determines the import scope.
#[cfg(not(test))]
pub(super) fn pick_kicad_source(picker: &Picker) -> Option<PathBuf> {
    picker.dialog.clone().set_title("Import").add_filter("KiCad files", &["kicad_pro", "kicad_sch", "kicad_pcb"]).pick_file()
}

/// Locate a renamed or relocated root when a selected KiCad project has no same-stem schematic.
#[cfg(not(test))]
pub(super) fn pick_kicad_schematic(picker: &Picker, project: &Path) -> Option<PathBuf> {
    picker
        .dialog
        .clone()
        .set_title("Locate the KiCad project's schematic")
        .set_directory(project.parent().unwrap_or(Path::new(".")))
        .add_filter("KiCad schematic", &["kicad_sch"])
        .pick_file()
}

/// Load a project from a chosen path without changing the active editor, through the shared
/// storage reader (see [`in_place::open`]), then prepare its opening upgrades in memory.
pub(super) fn load(path: &Path) -> Result<Saved, String> {
    let (path, shown) = if path.file_name().is_none() { folder::canonical_path(path).map_err(|error| error.to_string())? } else { normalize(path)? };
    load_resolved(&path, &shown).map_err(|error| folder::spell_as_shown(error, &path, &shown))
}

/// Load a target already resolved by `pcbcraft_storage::canonical_path`, keeping `shown` for display.
pub(super) fn load_as(path: &Path, shown: &Path) -> Result<Saved, String> {
    load_resolved(path, shown).map_err(|error| folder::spell_as_shown(error, path, shown))
}

/// Load the project at the resolved `path` through the shared storage reader, keeping `shown`
/// as its display spelling. When the reader opens the parent folder of an entry-point path,
/// the shown spelling follows it to that parent.
fn load_resolved(path: &Path, shown: &Path) -> Result<Saved, String> {
    let (snapshot, baseline) = in_place::open(path)?;
    let shown = if baseline.path() == path {
        shown.to_owned()
    } else if path.parent() == Some(baseline.path()) {
        shown.parent().unwrap_or(shown).to_owned()
    } else {
        baseline.path().to_owned()
    };
    Saved { snapshot, opened: None, upgrades: Upgrades::default(), target: Target::new(baseline, shown) }.prepare_open()
}

/// Save the existing target in place when no format is requested. Otherwise ask for a new
/// destination in the requested format (a folder by default).
/// Unchanged documents retain their bytes; dismissing the picker returns `Outcome::Cancelled`.
/// A first save suggests the project's name; one still named Untitled is saved under its chosen
/// folder or archive name (see [`name_for`]); success carries the original captured snapshot.
pub(super) fn save(
    snapshot: Arc<Project>,
    previous: Option<(Arc<Project>, Target)>,
    format: Option<SaveFormat>,
    picker: &Picker,
) -> Result<Outcome, String> {
    if let Some((old, target)) = previous.as_ref().filter(|_| format.is_none()) {
        return save_target(snapshot, Some(old), target.clone(), &mut |_| Ok(()));
    }
    let suggestion = match previous.as_ref().and_then(|(_, target)| target.path().file_name()).and_then(|name| name.to_str()) {
        Some(file) => stem(file).to_owned(),
        None => file_name_for(&snapshot.name),
    };
    let mut dialog = picker.dialog.clone();
    if let Some(parent) = previous.as_ref().and_then(|(_, target)| target.path().parent()) {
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
    save_new(snapshot, previous.as_ref(), format, path)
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
        let (_, source) =
            previous.filter(|(_, target)| target.baseline.encoding() == Encoding::Json).ok_or("Open a project folder to archive it.")?;
        let source_root = fs::canonicalize(source.path()).map_err(|error| error.to_string())?;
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
    let encoding = if format == SaveFormat::Folder { Encoding::Json } else { Encoding::Zip };
    let baseline = previous.map(|(old, target)| (old, &target.baseline));
    let (snapshot, baseline) = in_place::create(snapshot, baseline, path, encoding, archive_source.is_some())?;
    let mut target = Target::new(baseline, shown);
    if let Some(source) = archive_source {
        let _lock = target.baseline.lock_archive()?;
        if !target.baseline.archive_unchanged()? {
            return Err("The published archive changed before it could be verified. The original folder was kept.".into());
        }
        if matches!(format, SaveFormat::ArchiveFolder { trash_source: true }) {
            let baseline = source.baseline.documents().ok_or("Missing original project documents.")?;
            target.archive_cleanup = Some(trash(source.path(), baseline).map(|()| source.shown.clone()));
        }
    }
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

/// Save the existing target in place through the shared storage core (see [`Baseline::save`]):
/// unchanged documents keep their bytes, and a folder or archive changed on disk since
/// `target` was read or saved is refused and left as it was. The first save prepares a
/// board-folder migration even for an unchanged flat snapshot; the captured snapshot is
/// returned for metadata adoption only after successful publication. A folder save that fails
/// after publishing its recovery journal returns [`Outcome::SaveFailed`] with the target to
/// keep, so the next Save accepts this session's own recovered write (#1046); other failures
/// are errors and the editor keeps its target.
fn save_target(
    snapshot: Arc<Project>,
    previous: Option<&Arc<Project>>,
    target: Target,
    checkpoint: &mut impl FnMut(&str) -> Result<(), String>,
) -> Result<Outcome, String> {
    let original = snapshot.clone();
    // Only archives can lack a manifest, and their save always adds it.
    let added_manifest = target.baseline.needs_manifest();
    let (snapshot, baseline) = match target.baseline.save(snapshot, previous, checkpoint) {
        Ok(saved) => saved,
        Err(error) => {
            let (error, retry) = error.into_parts();
            let Some(baseline) = retry else { return Err(error) };
            return Ok(Outcome::SaveFailed { error, target: Target { baseline, ..target } });
        }
    };
    let target = Target { baseline, shown: target.shown, added_manifest, archive_cleanup: target.archive_cleanup };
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

#[cfg(test)]
mod interruption_tests;
#[cfg(test)]
mod split_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod window_tests;
