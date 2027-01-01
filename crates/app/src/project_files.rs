//! File job lifecycle shared by desktop and browser.

use std::{
    sync::{
        Arc,
        mpsc::{self, Receiver, TryRecvError},
    },
    time::Duration,
};

use inspection::Finished;
#[cfg(target_arch = "wasm32")]
use pcbcraft_engine::persistence::Encoding;
use pcbcraft_engine::{Project, Session};

/// Desktop working folders and portable archives use the same split documents.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SaveFormat {
    #[default]
    Folder,
    Archive,
    #[cfg(not(target_arch = "wasm32"))]
    ArchiveFolder {
        trash_source: bool,
    },
}

mod abandon;
#[cfg(any(target_arch = "wasm32", test))]
mod download;
mod inspection;
#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod stand_in;
#[cfg(target_arch = "wasm32")]
mod web;
#[cfg(target_arch = "wasm32")]
pub(crate) use web::error_message as browser_error_message;

/// Guard only the chooser, not directory probes or loading. Acquire before checking for
/// abandonment so a worker cannot show an unguarded dialog after its job is detached.
#[cfg(not(target_arch = "wasm32"))]
fn pick_if_active(
    ctx: &egui::Context,
    cancelled: &std::sync::atomic::AtomicBool,
    pick: impl FnOnce() -> Option<std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    let _picker = crate::native_picker::NativePicker::start(ctx);
    if cancelled.load(std::sync::atomic::Ordering::Relaxed) { None } else { pick() }
}

/// Build a current-layout metal-base project for the desktop and browser save tests.
#[cfg(test)]
fn metal_base_test_snapshot() -> Arc<Project> {
    use pcbcraft_engine::{INITIALIZE_BOARD_SETUP, SET_BOARD_SETUP, board::setup::BaseMetal};
    use serde_json::json;

    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Metal-base save","create_board":true})).unwrap();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
    let setup = session.project().unwrap().board_setup().unwrap().with_metal_base(BaseMetal::Aluminium).unwrap();
    session.apply(SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":session.revision()})).unwrap();
    let snapshot = session.snapshot().unwrap();
    Arc::new(snapshot.with_board_folders(".").unwrap().with_sheet_occurrences().unwrap())
}
/// Read a template without writing to it: no save lock is taken and an interrupted save is not
/// recovered, so choosing a template and then cancelling the form leaves its files as they were.
/// A path without a final name, such as a folder ending in `..`, is resolved first, as File ›
/// Open does.
///
/// # Errors
///
/// A sentence naming `path`: a template whose interrupted save still needs recovery asks for it
/// to be opened once, and any other unresolvable, unreadable, busy or invalid project gives the
/// reader's reason.
#[cfg(not(target_arch = "wasm32"))]
fn read_template(path: &std::path::Path) -> Result<Arc<Project>, String> {
    let resolved = match path.file_name() {
        Some(_) => Ok(path.to_path_buf()),
        None => pcbcraft_storage::canonical_path(path).map(|(resolved, _)| resolved).map_err(|error| error.to_string()),
    };
    resolved.and_then(|resolved| pcbcraft_storage::preview(&resolved)).map_err(|error| {
        if error.contains(pcbcraft_storage::RECOVERY_PENDING) {
            format!("{} has an interrupted save. Open it with File › Open to recover it, then use it as a template.", path.display())
        } else {
            format!("Could not open {}: {error}", path.display())
        }
    })
}

/// Suggest a file name, without extension, for a project's first desktop save or a browser
/// download. Characters that can't appear in a file name on common desktops become `-`; a name
/// with nothing left suggests `project`.
fn file_name_for(name: &str) -> String {
    let file: String = name.chars().map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '-' } else { c }).collect();
    let file = file.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if file.is_empty() { "project".to_owned() } else { file.to_owned() }
}

/// The name a browser download of the project `name` is offered under: the desktop suggestion
/// from [`file_name_for`] with the archive's `.pc` extension (#164).
#[cfg(any(target_arch = "wasm32", test))]
fn download_file_name(name: &str) -> String {
    format!("{}.pc", file_name_for(name))
}

/// Turn the browser's leave-page warning on or off.
#[cfg(target_arch = "wasm32")]
pub(super) fn warn_before_leaving(unsaved: bool) {
    web::set_unsaved(unsaved);
}

/// Native import either selects sources interactively or receives explicit paths from live MCP.
#[cfg(not(target_arch = "wasm32"))]
pub(super) enum KiCadInput {
    Picker(Option<pcbcraft_storage::kicad::ModelOptions>, Option<Vec<String>>),
    Paths { source: std::path::PathBuf, board: Option<std::path::PathBuf> },
}

/// Native EasyEDA Pro import either selects a file interactively or receives an explicit path.
#[cfg(not(target_arch = "wasm32"))]
pub(super) enum EasyedaInput {
    Picker,
    Paths { source: std::path::PathBuf },
}

/// Where a new project's template comes from.
#[cfg(not(target_arch = "wasm32"))]
pub(super) enum Template {
    /// A file named by a live client, read on the worker.
    Path(std::path::PathBuf),
    /// The project the person picked, already read for the form.
    Read(Arc<Project>),
}

#[derive(Debug, Default)]
pub(super) struct ProjectFiles {
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) model_directories: Vec<String>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) recent: crate::recent_projects::RecentProjects,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) open_picker_directory: Option<std::path::PathBuf>,
    /// The folder the last template came from, where the template picker starts.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) template_directory: Option<std::path::PathBuf>,
    saved: Option<Saved>,
    /// Pre-upgrade accepted footprint pins from an opening library migration, retained across
    /// ordinary saves until the project is replaced or a later board acceptance changes the baseline.
    design_upgrade: Option<Arc<pcbcraft_engine::board::diff::design::SavedDesign>>,
    /// Clean initial content of a bundled example that has no user-selected location.
    example_baseline: Option<Arc<Project>>,
    job: Option<Job>,
    /// How the last file operation ended, for editor inspection.
    last: Option<Finished>,
    /// File jobs finished so far. Jobs run one at a time, so the running one is `completed + 1`
    /// and `last` is `completed`: inspection reports these as job IDs.
    completed: u64,
    /// Workers of abandoned opens that may still be running.
    stalled: abandon::Stalled,
    #[cfg(not(target_arch = "wasm32"))]
    picker_cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) import_progress: Option<Arc<std::sync::Mutex<crate::kicad_import_ui::Progress>>>,
    /// In tests, saves wait here for the test to finish them instead of opening a native picker.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    stand_in: Option<StandIn>,
    /// In tests, the next open fails before a worker starts, without taking a job.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(super) open_setup_fault: Option<String>,
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(super) open_project_source: Option<std::path::PathBuf>,
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(super) kicad_import_source: Option<std::path::PathBuf>,
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(super) kicad_import_schematic: Option<std::path::PathBuf>,
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(super) easyeda_import_source: Option<std::path::PathBuf>,
    /// How far the running EasyEDA import has come; the dialog polls it for its progress bar.
    pub(super) easyeda_progress: Option<pcbcraft_engine::easyeda_import::Progress>,
}

/// A save waiting for a test to say how the person answered the picker.
#[cfg(all(test, not(target_arch = "wasm32")))]
#[derive(Debug, Default)]
pub(super) struct StandIn {
    pending: Option<StandInSave>,
}

/// What a real save worker would have been given, and where to send its result.
#[cfg(all(test, not(target_arch = "wasm32")))]
#[derive(Debug)]
struct StandInSave {
    snapshot: Arc<Project>,
    previous: Option<(Arc<Project>, native::Target)>,
    format: Option<SaveFormat>,
    send: mpsc::Sender<Result<Outcome, String>>,
}

#[derive(Debug)]
struct Saved {
    snapshot: Arc<Project>,
    /// Installed open snapshot when it differs from `snapshot` (opening upgrade, sheet
    /// normalization or retained allocation watermark); `snapshot` stays the on-disk baseline.
    opened: Option<Arc<Project>>,
    /// What preparing `opened` changed, for the open notice and upgrade holdback.
    upgrades: Upgrades,
    #[cfg(not(target_arch = "wasm32"))]
    target: native::Target,
    #[cfg(target_arch = "wasm32")]
    bytes: Arc<[u8]>,
    #[cfg(target_arch = "wasm32")]
    encoding: Encoding,
    #[cfg(target_arch = "wasm32")]
    needs_manifest: bool,
    #[cfg(target_arch = "wasm32")]
    needs_project_upgrade: bool,
    #[cfg(target_arch = "wasm32")]
    documents: Option<Arc<pcbcraft_engine::persistence::Documents>>,
}

impl Saved {
    /// Prepare an in-memory migration after full validation; failed work is never adopted.
    /// Keeping the original snapshot makes the next Save encode changed references and preserves
    /// raw-byte comparison for unrelated documents and external-change detection.
    fn prepare_open(mut self) -> Result<Self, String> {
        let migrated = pcbcraft_engine::persistence::migrate_bundled_libraries(self.snapshot.clone())?;
        let opened = pcbcraft_engine::persistence::adopt_paper(migrated.clone());
        self.upgrades = Upgrades { libraries: !Arc::ptr_eq(&migrated, &self.snapshot), paper: !Arc::ptr_eq(&opened, &migrated) };
        self.opened = (!Arc::ptr_eq(&opened, &self.snapshot)).then_some(opened);
        Ok(self)
    }
}

/// Changes prepared in memory when a project opens, written by the next Save or Download.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Upgrades {
    /// Bundled library references moved to their current addresses.
    libraries: bool,
    /// Sheets without paper got paper around their drawing.
    paper: bool,
}

impl Upgrades {
    /// Whether opening prepared an in-memory migration or paper upgrade to write on Save.
    #[cfg(not(target_arch = "wasm32"))]
    fn any(self) -> bool {
        self.libraries || self.paper
    }

    /// The open notice for these changes, or `None` when nothing changed.
    fn notice(self) -> Option<String> {
        let save = if crate::IN_BROWSER { "Download" } else { "Save" };
        let what = match (self.libraries, self.paper) {
            (false, false) => return None,
            (true, false) => "migrate bundled library references",
            (false, true) => "add paper to older sheets",
            (true, true) => "migrate bundled library references and add paper to older sheets",
        };
        Some(format!("Project opened · {save} will {what}"))
    }
}

#[derive(Debug)]
struct Job {
    receiver: Receiver<Result<Outcome, String>>,
    revision: u64,
    /// `open` or `save`, for editor inspection.
    operation: &'static str,
    /// Where the job reads or writes, when known before it runs (a picker chooses it later).
    destination: Option<String>,
    #[cfg(target_arch = "wasm32")]
    download: Option<web::Download>,
}

enum Outcome {
    Cancelled,
    Opened(Saved),
    /// A fresh copy of a bundled example, adopted without a saved location.
    Example(Arc<Project>),
    /// A project read to start another one from; the open project is unchanged.
    #[cfg(not(target_arch = "wasm32"))]
    Template {
        project: Arc<Project>,
        directory: Option<std::path::PathBuf>,
    },
    /// A new project made from a template, adopted without a saved location.
    #[cfg(not(target_arch = "wasm32"))]
    Started(Arc<Project>),
    #[cfg(not(target_arch = "wasm32"))]
    Imported {
        data: pcbcraft_engine::kicad_import::Imported,
        standalone_board: bool,
        remember_directories: Option<Vec<String>>,
    },
    #[cfg(not(target_arch = "wasm32"))]
    EasyEDAImported {
        data: pcbcraft_engine::easyeda_import::Imported,
    },
    /// A completed desktop save and its captured snapshot. Even when the saved snapshot is
    /// unchanged, the capture lets the session adopt its saved metadata into older history.
    #[cfg(not(target_arch = "wasm32"))]
    Saved(Saved, Arc<Project>),
    /// A desktop folder save that failed after publishing its recovery journal, with the
    /// target whose baseline accepts that save's recovered documents on the next Save (#1046).
    #[cfg(not(target_arch = "wasm32"))]
    SaveFailed {
        error: String,
        target: native::Target,
    },
    #[cfg(target_arch = "wasm32")]
    Downloaded,
}

pub(super) enum Update {
    Opened,
    /// A bundled example opened as an unsaved copy with no location.
    OpenedExample,
    /// A template was read: ask for the new project's name and title block values.
    #[cfg(not(target_arch = "wasm32"))]
    Template(Arc<Project>),
    /// A new project was started from a template, with no location.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    Started,
    #[cfg(not(target_arch = "wasm32"))]
    Imported {
        report: pcbcraft_engine::kicad_import::Report,
        standalone_board: bool,
        remember_directories: Option<Vec<String>>,
    },
    #[cfg(not(target_arch = "wasm32"))]
    EasyEDAImported {
        report: pcbcraft_engine::easyeda_import::Report,
    },
    Message(String),
    Error(String),
}

impl ProjectFiles {
    /// Open recovered work as a new, unsaved history root, with no previous destination.
    pub(super) fn adopt_recovery(&mut self, session: &mut Session, prepared: pcbcraft_engine::PreparedOpen) -> bool {
        if !session.open_prepared_if_empty(prepared) {
            return false;
        }
        self.saved = None;
        self.design_upgrade = None;
        self.example_baseline = None;
        true
    }

    /// The read-only folder/archive path of the open project, for display only. `None` for an
    /// untitled project or when the open snapshot belongs to a different document than the last
    /// open/save. The check compares document identity, so unsaved edits and renames keep it.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn location(&self, session: &Session) -> Option<String> {
        let saved = self.saved.as_ref().filter(|saved| session.project().is_some_and(|project| saved.snapshot.same_document(project)))?;
        Some(saved.target.shown_path().display().to_string())
    }

    /// Keep the saved folder excluded even while another document is current: undo can
    /// restore its owner without going through the file job adoption boundary.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn package_excluded_folder(&self) -> Option<&std::path::Path> {
        self.saved.as_ref().filter(|saved| saved.target.format() == "folder").map(|saved| saved.target.path())
    }

    /// Return the current working folder only when it belongs to the open project.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn archive_source(&self, session: &Session) -> Option<&std::path::Path> {
        self.saved
            .as_ref()
            .filter(|saved| saved.target.format() == "folder" && session.project().is_some_and(|project| saved.snapshot.same_document(project)))
            .map(|saved| saved.target.path())
    }

    /// The folder or archive the open project was opened from or saved to.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn saved_path(&self, session: &Session) -> Option<&std::path::Path> {
        let saved = self.saved.as_ref().filter(|saved| session.project().is_some_and(|project| saved.snapshot.same_document(project)))?;
        Some(saved.target.path())
    }

    /// Supply a local-copy discriminator only after a project has a successfully adopted file.
    pub(super) fn arrangement_location(&self, session: &Session) -> Option<String> {
        let saved = self.saved.as_ref().filter(|saved| session.project().is_some_and(|project| saved.snapshot.same_document(project)))?;
        #[cfg(not(target_arch = "wasm32"))]
        {
            Some(format!("desktop:{}", saved.target.arrangement_location()))
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = saved;
            Some("browser".into())
        }
    }

    /// Folder containing this opening's project files, or the parent of its packed archive.
    /// No directory lookup is needed on the editor thread.
    pub(super) fn project_directory(&self, session: &Session) -> Option<&std::path::Path> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let saved = self.saved.as_ref().filter(|saved| session.project().is_some_and(|project| saved.snapshot.same_document(project)))?;
            saved.target.project_directory()
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = session;
            None
        }
    }

    /// A short default output name from the successfully opened folder or packed archive.
    pub(super) fn project_file_name(&self, session: &Session) -> Option<&str> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let saved = self.saved.as_ref().filter(|saved| session.project().is_some_and(|project| saved.snapshot.same_document(project)))?;
            let path = saved.target.path();
            if saved.target.format() == "folder" { path.file_name()?.to_str() } else { path.file_stem()?.to_str() }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = session;
            None
        }
    }

    /// Restore desktop history and the Open Project and template directories without reading project files.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn with_desktop_history(recent: Option<&str>, open_directory: Option<String>, template_directory: Option<String>) -> Self {
        let absolute = |directory: Option<String>| directory.map(std::path::PathBuf::from).filter(|path| path.is_absolute());
        Self {
            recent: recent.map(crate::recent_projects::RecentProjects::parse).unwrap_or_default(),
            open_picker_directory: absolute(open_directory),
            template_directory: absolute(template_directory),
            ..Self::default()
        }
    }

    /// Reopen a recent path through the ordinary native worker and revision check. No picker
    /// or disk access runs on the editor thread; an existing job retains its receiver.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn open_path(&mut self, path: std::path::PathBuf, revision: u64, ctx: &egui::Context) -> Result<(), String> {
        self.start_open(path, false, revision, ctx)
    }

    /// Open a target named on the desktop command line. The worker first canonicalizes the whole
    /// target, so a final component that is a symlink to a project folder or `.pc` archive opens
    /// as its target would; the ordinary loader resolves only the parent of a named target. A
    /// target that can't be canonicalized loads as given and reports the ordinary error.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn open_startup_path(&mut self, path: std::path::PathBuf, revision: u64, ctx: &egui::Context) -> Result<(), String> {
        self.start_open(path, true, revision, ctx)
    }

    /// Start the shared open worker; `resolve` canonicalizes the target there, off the editor thread.
    #[cfg(not(target_arch = "wasm32"))]
    fn start_open(&mut self, path: std::path::PathBuf, resolve: bool, revision: u64, ctx: &egui::Context) -> Result<(), String> {
        if self.busy() {
            return Err("A project file operation is already running".to_owned());
        }
        #[cfg(all(test, not(target_arch = "wasm32")))]
        if let Some(fault) = self.open_setup_fault.take() {
            return Err(fault);
        }
        let (send, receiver) = mpsc::channel();
        let destination = Some(path.display().to_string());
        let directories = self.model_directories.clone();
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("pcbcraft-open-recent".to_owned())
            .spawn(move || {
                // Load the resolved path, so a drive remapped after this lookup can't swap the share;
                // the shown spelling is for display only.
                let result = match resolve.then(|| pcbcraft_storage::canonical_path(&path).ok()).flatten() {
                    Some((resolved, shown)) => {
                        native::load_as(&resolved, &shown).map_err(|error| format!("Could not open {}: {error}", shown.display()))
                    }
                    None => native::load(&path).map_err(|error| format!("Could not open {}: {error}", path.display())),
                }
                .map(Outcome::Opened)
                .map(|out| out.with_links(&directories));
                let _ = send.send(result);
                ctx.request_repaint();
            })
            .map_err(|error| format!("Could not start opening the project: {error}"))?;
        self.job = Some(Job { receiver, revision, operation: "open", destination });
        Ok(())
    }

    /// Whether a file operation is outstanding. Edits may continue during a save.
    pub(super) fn busy(&self) -> bool {
        self.job.is_some()
    }

    #[cfg(not(target_arch = "wasm32"))]
    /// Offer direct path entry only after abandoning a project open.
    pub(super) fn opening_project(&self) -> bool {
        self.job.as_ref().is_some_and(|job| job.operation == "open")
    }

    #[cfg(not(target_arch = "wasm32"))]
    /// Describe the current desktop file job while Home disables competing operations.
    pub(super) fn home_activity(&self) -> Option<&'static str> {
        Some(match self.job.as_ref()?.operation {
            "open" | "open_example" => "Opening project…",
            "pick_template" | "new_from_template" => "Opening template…",
            "import_kicad" | "import_easyeda" => "Importing project…",
            "save" => "Saving project…",
            _ => "File operation in progress…",
        })
    }

    /// Give Compare the original accepted footprint pins captured before an opening library
    /// migration, if any. Retained across ordinary saves; [`pcbcraft_engine::board::diff::design::SavedDesign`]
    /// checks live baseline identity so a later board acceptance stops using these pins.
    pub(super) fn design_upgrade(&self) -> Option<Arc<pcbcraft_engine::board::diff::design::SavedDesign>> {
        self.design_upgrade.clone()
    }

    /// Release the closed project's save baseline and location, retaining recent files and job IDs.
    pub(super) fn release_project(&mut self) {
        self.saved = None;
        self.design_upgrade = None;
        self.example_baseline = None;
    }

    /// Whether replacing the current project would discard edits since its last known saved snapshot.
    pub(super) fn dirty(&self, session: &Session) -> bool {
        session.snapshot().is_some_and(|project| {
            !self.example_baseline.as_ref().is_some_and(|baseline| Arc::ptr_eq(baseline, &project))
                && !self.saved.as_ref().is_some_and(|saved| {
                    Arc::ptr_eq(&saved.snapshot, &project) || saved.opened.as_ref().is_some_and(|opened| Arc::ptr_eq(opened, &project))
                })
        })
    }

    /// Whether a plain Save of the open project would write in place, without asking where: the
    /// project was opened from or saved to a current-format location. Untitled projects need
    /// the person to choose one.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn has_location(&self, session: &Session) -> bool {
        session.snapshot().is_some_and(|project| self.saved.as_ref().is_some_and(|saved| saved.snapshot.same_document(&project)))
    }

    /// Whether the next Save to the current location would perform a first-time format,
    /// manifest, layout or compatibility upgrade. Timed Save holds back for these targets so
    /// only an explicit Save upgrades legacy files in place.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn needs_upgrade(&self, session: &Session) -> bool {
        session.snapshot().is_some_and(|project| {
            self.saved.as_ref().is_some_and(|saved| saved.snapshot.same_document(&project) && (saved.upgrades.any() || saved.target.needs_upgrade()))
        })
    }

    /// Start the project picker, preferring the current local project directory on desktop.
    /// The completed result is ignored if the editor changes in the meantime.
    pub(super) fn open(&mut self, session: &Session, ctx: &egui::Context) -> Result<(), String> {
        if self.busy() {
            return Err("A project file operation is already running".to_owned());
        }
        let (send, receive) = mpsc::channel();
        let ctx = ctx.clone();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let active = self.project_directory(session).map(std::path::Path::to_owned);
            let remembered = self.open_picker_directory.clone();
            let directories = self.model_directories.clone();
            #[cfg(test)]
            let picked = self.open_project_source.take();
            let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let cancelled = Arc::clone(&cancel);
            std::thread::Builder::new()
                .name("pcbcraft-open".to_owned())
                .spawn(move || {
                    #[cfg(not(test))]
                    let pick = native::pick_project_file;
                    #[cfg(test)]
                    let pick = |_: Option<&std::path::Path>| picked;
                    let result =
                        native::open([active.as_deref(), remembered.as_deref()], |directory| pick_if_active(&ctx, &cancelled, || pick(directory)));
                    let _ = send.send(result.map(|out| out.with_links(&directories)));
                    ctx.request_repaint();
                })
                .map_err(|error| format!("Could not start opening the project: {error}"))?;
            self.picker_cancel = Some(cancel);
        }
        #[cfg(target_arch = "wasm32")]
        {
            let file = web::pick_file();
            wasm_bindgen_futures::spawn_local(async move {
                let _ = send.send(web::open(file).await);
                ctx.request_repaint();
            });
        }
        self.job = Some(Job {
            receiver: receive,
            revision: session.revision(),
            operation: "open",
            destination: None,
            #[cfg(target_arch = "wasm32")]
            download: None,
        });
        Ok(())
    }

    /// Open a fresh copy of a bundled example through the ordinary job and revision check. The
    /// copy is decoded from the compiled-in archive (on a worker on desktop, at once in the
    /// browser) and adopted with no saved location, so the first Save asks for a destination and
    /// the bundled bytes are never written. Refused while another file operation runs.
    pub(super) fn open_example(
        &mut self,
        example: &'static crate::example_projects::Example,
        revision: u64,
        ctx: &egui::Context,
    ) -> Result<(), String> {
        if self.busy() {
            return Err("A project file operation is already running".to_owned());
        }
        let (send, receiver) = mpsc::channel();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let ctx = ctx.clone();
            std::thread::Builder::new()
                .name("pcbcraft-open-example".to_owned())
                .spawn(move || {
                    let _ = send.send(example.decode().map(Outcome::Example));
                    ctx.request_repaint();
                })
                .map_err(|error| format!("Could not start opening the example: {error}"))?;
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = send.send(example.decode().map(Outcome::Example));
            ctx.request_repaint();
        }
        self.job = Some(Job {
            receiver,
            revision,
            operation: "open_example",
            destination: Some(format!("example:{}", example.id)),
            #[cfg(target_arch = "wasm32")]
            download: None,
        });
        Ok(())
    }

    /// Pick a template and read it on a worker. The open project and its location stay as they
    /// are; canceling the picker ends the job without a result.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn pick_template(&mut self, session: &Session, ctx: &egui::Context) -> Result<(), String> {
        let directory = self.template_directory.clone().or_else(|| self.open_picker_directory.clone());
        #[cfg(test)]
        let picked = self.open_project_source.take();
        self.start_template_job("pick_template", None, session.revision(), ctx, move || {
            #[cfg(not(test))]
            let path = native::pick_template_file(directory.as_deref());
            #[cfg(test)]
            let path = {
                let _ = &directory;
                picked
            };
            let Some(path) = path else { return Ok(Outcome::Cancelled) };
            let project = read_template(&path)?;
            let directory = if path.is_dir() { Some(path) } else { path.parent().map(std::path::Path::to_owned) };
            Ok(Outcome::Template { project, directory })
        })
    }

    /// Make a new project from `template` on a worker and open it at the captured revision, with
    /// no saved location. The template's own files are only read. `parameters` replace the
    /// project's own; without them the copy gets [`crate::project_template::starting_values`].
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn start_from_template(
        &mut self,
        template: Template,
        name: String,
        parameters: Option<pcbcraft_engine::parameters::Parameters>,
        revision: u64,
        ctx: &egui::Context,
    ) -> Result<(), String> {
        let destination = match &template {
            Template::Path(path) => Some(path.display().to_string()),
            Template::Read(_) => None,
        };
        self.start_template_job("new_from_template", destination, revision, ctx, move || {
            let template = match template {
                Template::Path(path) => read_template(&path)?,
                Template::Read(project) => project,
            };
            let parameters = parameters.unwrap_or_else(|| crate::project_template::starting_values(&template));
            pcbcraft_engine::persistence::start_from_template(&template, &name, &parameters).map(Outcome::Started)
        })
    }

    /// Run one step of New from Template as the single file job.
    #[cfg(not(target_arch = "wasm32"))]
    fn start_template_job(
        &mut self,
        operation: &'static str,
        destination: Option<String>,
        revision: u64,
        ctx: &egui::Context,
        work: impl FnOnce() -> Result<Outcome, String> + Send + 'static,
    ) -> Result<(), String> {
        if self.busy() {
            return Err("A project file operation is already running".to_owned());
        }
        let (send, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("pcbcraft-template".to_owned())
            .spawn(move || {
                let _ = send.send(work());
                ctx.request_repaint();
            })
            .map_err(|error| format!("Could not start reading the template: {error}"))?;
        self.job = Some(Job { receiver, revision, operation, destination });
        Ok(())
    }

    /// Pick and convert a KiCad hierarchy on a worker. The result can be adopted only at the
    /// captured revision, and the caller can abandon the job without writing any file.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn import_kicad(&mut self, input: KiCadInput, revision: u64, ctx: &egui::Context) -> Result<(), String> {
        if self.busy() {
            return Err("A project file operation is already running".to_owned());
        }
        use std::sync::atomic::{AtomicBool, Ordering};
        let (send, receiver) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::clone(&cancel);
        let progress = Arc::new(std::sync::Mutex::new(crate::kicad_import_ui::Progress::default()));
        let worker_progress = Arc::clone(&progress);
        let ctx = ctx.clone();
        let operation = self.completed + 1;
        let destination = match &input {
            KiCadInput::Picker(..) => None,
            KiCadInput::Paths { source, .. } => Some(source.display().to_string()),
        };
        #[cfg(test)]
        let picked = (self.kicad_import_source.take(), self.kicad_import_schematic.take());
        let directories = self.model_directories.clone();
        std::thread::Builder::new()
            .name("pcbcraft-import-kicad".to_owned())
            .spawn(move || {
                let result = (|| {
                    use pcbcraft_storage::kicad;
                    let (path, board, root, embed, remember_directories) = match input {
                        KiCadInput::Paths { source, board } => {
                            // Remembered folders apply; copying models still needs the dialog's consent.
                            let directories = directories.iter().map(std::path::PathBuf::from).filter(|root| root.is_absolute()).collect();
                            (source, board, None, Some(kicad::ModelOptions { embed: false, directories }), None)
                        }
                        KiCadInput::Picker(embed, remember_directories) => {
                            #[cfg(not(test))]
                            let pick = native::pick_kicad_source;
                            #[cfg(test)]
                            let pick = || picked.0;
                            let path = pick_if_active(&ctx, &cancelled, pick);
                            let Some(path) = path.filter(|_| !cancelled.load(Ordering::Relaxed)) else {
                                return Ok(Outcome::Cancelled);
                            };
                            let root = if kicad::is_project_file(&path)
                                && !path.with_extension("kicad_sch").try_exists().map_err(|error| format!("{}: {error}", path.display()))?
                            {
                                #[cfg(not(test))]
                                let pick = || native::pick_kicad_schematic(&path);
                                #[cfg(test)]
                                let pick = || picked.1;
                                let root = pick_if_active(&ctx, &cancelled, pick);
                                let Some(root) = root else {
                                    return Ok(Outcome::Cancelled);
                                };
                                Some(root)
                            } else {
                                None
                            };
                            (path, None, root, embed, remember_directories)
                        }
                    };
                    if cancelled.load(Ordering::Relaxed) {
                        return Ok(Outcome::Cancelled);
                    }
                    crate::diagnostics::import_kicad(operation, &path, board.as_deref(), root.as_deref(), embed.as_ref(), |step| {
                        if let Ok(mut current) = worker_progress.lock() {
                            current.update(step);
                        }
                    })
                    .map(|data| Outcome::Imported { data, remember_directories, standalone_board: kicad::is_board_file(&path) })
                    .map_err(|error| format!("Could not import {}: {error}", path.display()))
                })();
                let _ = send.send(result);
                ctx.request_repaint();
            })
            .map_err(|error| format!("Could not start the KiCad import: {error}"))?;
        self.import_progress = Some(progress);
        self.picker_cancel = Some(cancel);
        self.job = Some(Job { receiver, revision, operation: "import_kicad", destination });
        Ok(())
    }

    /// Pick and convert an EasyEDA Pro `.epru` row database or `.epro2` archive on a worker.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn import_easyeda(&mut self, input: EasyedaInput, revision: u64, ctx: &egui::Context) -> Result<(), String> {
        if self.busy() {
            return Err("A project file operation is already running".to_owned());
        }
        use std::sync::atomic::{AtomicBool, Ordering};
        let (send, receiver) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::clone(&cancel);
        let ctx = ctx.clone();
        let progress = pcbcraft_engine::easyeda_import::Progress::default();
        self.easyeda_progress = Some(progress.clone());
        let destination = match &input {
            EasyedaInput::Picker => None,
            EasyedaInput::Paths { source } => Some(source.display().to_string()),
        };
        #[cfg(test)]
        let picked = self.easyeda_import_source.take();
        std::thread::Builder::new()
            .name("pcbcraft-import-easyeda".to_owned())
            .spawn(move || {
                let result = (|| {
                    let path = match input {
                        EasyedaInput::Paths { source } => source,
                        EasyedaInput::Picker => {
                            #[cfg(not(test))]
                            let pick = native::pick_easyeda_source;
                            #[cfg(test)]
                            let pick = || picked;
                            let Some(path) = pick_if_active(&ctx, &cancelled, pick) else {
                                return Ok(Outcome::Cancelled);
                            };
                            path
                        }
                    };
                    if cancelled.load(Ordering::Relaxed) {
                        return Ok(Outcome::Cancelled);
                    }
                    pcbcraft_storage::easyeda::import_project_with_progress(&path, &progress)
                        .map(|data| Outcome::EasyEDAImported { data })
                        .map_err(|error| format!("Could not import {}: {error}", path.display()))
                })();
                let _ = send.send(result);
                ctx.request_repaint();
            })
            .map_err(|error| format!("Could not start the EasyEDA import: {error}"))?;
        self.picker_cancel = Some(cancel);
        self.job = Some(Job { receiver, revision, operation: "import_easyeda", destination });
        Ok(())
    }

    /// Capture an immutable snapshot. An explicit encoding starts a Save As or browser download.
    /// Browser exports of migrated files encode the current schema instead of reusing old bytes.
    pub(super) fn save(&mut self, session: &Session, encoding: Option<SaveFormat>, ctx: &egui::Context) -> Result<(), String> {
        if self.busy() {
            return Err("A project file operation is already running".to_owned());
        }
        let snapshot = session.snapshot().ok_or("no project open")?;
        let (send, receive) = mpsc::channel();
        #[cfg(target_arch = "wasm32")]
        let destination = None;
        #[cfg(not(target_arch = "wasm32"))]
        let previous = self.previous(&snapshot);
        #[cfg(not(target_arch = "wasm32"))]
        let destination = previous.as_ref().filter(|_| encoding.is_none()).map(|(_, target)| target.shown_path().display().to_string());
        #[cfg(not(target_arch = "wasm32"))]
        {
            #[cfg(test)]
            let send = match &mut self.stand_in {
                Some(stand_in) => {
                    stand_in.pending = Some(StandInSave { snapshot: Arc::clone(&snapshot), previous: previous.clone(), format: encoding, send });
                    None
                }
                None => Some(send),
            };
            #[cfg(not(test))]
            let send = Some(send);
            if let Some(send) = send {
                let ctx = ctx.clone();
                std::thread::Builder::new()
                    .name("pcbcraft-save".to_owned())
                    .spawn(move || {
                        native::history::save_and_report(snapshot, previous, encoding, send, || ctx.request_repaint());
                    })
                    .map_err(|error| format!("Could not start saving the project: {error}"))?;
            }
        }
        #[cfg(target_arch = "wasm32")]
        let download = {
            let _ = encoding;
            let encoding = Encoding::Zip;
            let unchanged = self
                .saved
                .as_ref()
                .filter(|saved| {
                    saved.encoding == encoding && Arc::ptr_eq(&saved.snapshot, &snapshot) && !saved.needs_manifest && !saved.needs_project_upgrade
                })
                .map(|saved| Arc::clone(&saved.bytes));
            let original = self.saved.as_ref().and_then(|saved| {
                download::Original::for_project(saved.snapshot.clone(), saved.documents.clone()?, !saved.needs_project_upgrade, &snapshot)
            });
            web::Download::new(snapshot, unchanged, original, send)?
        };
        #[cfg(not(target_arch = "wasm32"))]
        crate::diagnostics::save(self.completed + 1, session.revision(), if destination.is_some() { "save" } else { "save_as" }, "pending");
        self.job = Some(Job {
            receiver: receive,
            revision: session.revision(),
            operation: "save",
            destination,
            #[cfg(target_arch = "wasm32")]
            download: Some(download),
        });
        ctx.request_repaint();
        Ok(())
    }

    /// The saved baseline and destination of the open project, when it has one.
    #[cfg(not(target_arch = "wasm32"))]
    fn previous(&self, snapshot: &Arc<Project>) -> Option<(Arc<Project>, native::Target)> {
        self.saved.as_ref().filter(|saved| saved.snapshot.same_document(snapshot)).map(|saved| (Arc::clone(&saved.snapshot), saved.target.clone()))
    }

    /// Save As to `path` without a picker (#409). The worker, destination checks and completion
    /// are those of a picked Save As: the destination must not exist yet (an archive name gains
    /// `.pc`), an Untitled project takes its name, and only a successful save is adopted.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn save_to(&mut self, session: &Session, format: SaveFormat, path: std::path::PathBuf, ctx: &egui::Context) -> Result<(), String> {
        if self.busy() {
            return Err("A project file operation is already running".to_owned());
        }
        let snapshot = session.snapshot().ok_or("no project open")?;
        let previous = self.previous(&snapshot);
        let path = native::with_extension(format, path)?;
        let destination = Some(path.display().to_string());
        let (send, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("pcbcraft-save-as".to_owned())
            .spawn(move || {
                let _ = send.send(native::save_new(snapshot, previous.as_ref(), format, path));
                ctx.request_repaint();
            })
            .map_err(|error| format!("Could not start saving the project: {error}"))?;
        crate::diagnostics::save(self.completed + 1, session.revision(), "save_as", "pending");
        self.job = Some(Job { receiver, revision: session.revision(), operation: "save", destination });
        Ok(())
    }

    /// Same ID that live inspection publishes for the single running save.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn pending_save(&self) -> Option<u64> {
        self.job.as_ref().filter(|job| job.operation == "save").map(|_| self.completed + 1)
    }

    /// Exit can precede delivery of the worker result. Do not wait, infer failure,
    /// or report a newer revision than the snapshot submitted to the worker.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn record_pending_exit(&self) {
        if let Some(job) = &self.job
            && job.operation == "save"
        {
            crate::diagnostics::save(self.completed + 1, job.revision, "save", "unknown");
        }
    }

    /// Describe migration or manifest generation where it affects the next save.
    pub(super) fn open_notice(&self) -> String {
        if let Some(notice) = self.saved.as_ref().filter(|saved| saved.opened.is_some()).and_then(|saved| saved.upgrades.notice()) {
            return notice;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.saved.as_ref().map_or_else(|| "Project opened".to_owned(), |saved| saved.target.open_notice())
        }
        #[cfg(target_arch = "wasm32")]
        {
            match &self.saved {
                Some(saved) if saved.needs_manifest => "Project opened · Download will upgrade the project package".to_owned(),
                _ => "Project opened".to_owned(),
            }
        }
    }

    /// Accept completed jobs on the editor thread. Keep edits made after the saved revision.
    /// Record desktop history only for accepted opens and successful saves, and capture any
    /// duplicate-reference groups onto the completed open result when an open succeeds.
    /// Successful desktop saves adopt saved names and storage metadata across history without
    /// changing the revision; cancelled and failed saves leave the session as it was.
    pub(super) fn poll(&mut self, session: &mut Session, ctx: &egui::Context) -> Option<Update> {
        self.release_stalled();
        let job = self.job.as_mut()?;
        #[cfg(target_arch = "wasm32")]
        if let Some(download) = &mut job.download {
            download.advance();
        }
        let revision = job.revision;
        let received = job.receiver.try_recv();
        #[cfg(not(target_arch = "wasm32"))]
        let disconnected = matches!(received, Err(TryRecvError::Disconnected));
        let result = match received {
            Ok(result) => result,
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(16));
                return None;
            }
            Err(TryRecvError::Disconnected) => Err("file operation ended unexpectedly".to_owned()),
        };
        let Job { operation, destination, .. } = self.job.take()?;
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.picker_cancel = None;
            self.import_progress = None;
        }
        #[cfg(not(target_arch = "wasm32"))]
        let mut archive_cleanup = None;
        let mut finished = Finished { operation, status: "succeeded", path: destination, error: None, duplicate_references: Vec::new() };
        let update = match result {
            Ok(Outcome::Cancelled) => {
                finished.status = "cancelled";
                None
            }
            Ok(Outcome::Opened(mut saved)) if session.revision() == revision => {
                let opened = Arc::clone(saved.opened.as_ref().unwrap_or(&saved.snapshot));
                #[cfg(not(target_arch = "wasm32"))]
                {
                    // The interactive Open is the only open job without a path up front.
                    if operation == "open"
                        && finished.path.is_none()
                        && let Some(directory) = saved.target.project_directory().filter(|path| path.to_str().is_some())
                    {
                        self.open_picker_directory = Some(directory.to_owned());
                    }
                    self.recent.remember_project(Arc::clone(&opened), saved.target.shown_path().to_owned());
                    finished.path = Some(saved.target.shown_path().display().to_string());
                }
                session.open_snapshot(opened);
                finished.duplicate_references = session.project().map(Project::duplicate_references).unwrap_or_default();
                saved.opened = session.snapshot().filter(|installed| !Arc::ptr_eq(installed, &saved.snapshot));
                self.example_baseline = None;
                self.design_upgrade = saved
                    .upgrades
                    .libraries
                    .then(|| {
                        saved
                            .opened
                            .as_deref()
                            .and_then(|opened| pcbcraft_engine::board::diff::design::SavedDesign::before_upgrade(&saved.snapshot, opened))
                            .map(Arc::new)
                    })
                    .flatten();
                self.saved = Some(saved);
                Some(Update::Opened)
            }
            Ok(Outcome::Opened(_)) => {
                Some(Update::Error("Project changed while opening the file. Open it again to replace the current project.".to_owned()))
            }
            // Keep a clean exploration baseline while explicit Save still asks for a location.
            Ok(Outcome::Example(project)) if session.revision() == revision => {
                self.release_project();
                session.open_snapshot(project);
                self.example_baseline = session.snapshot();
                Some(Update::OpenedExample)
            }
            Ok(Outcome::Example(_)) => {
                Some(Update::Error("The current project changed while the example was opening. Open the example again to replace it.".to_owned()))
            }
            // The unsaved-work decision was made at the job's revision. An edit during the read,
            // such as Undo, would otherwise be bound into the form and replaced on Create.
            #[cfg(not(target_arch = "wasm32"))]
            Ok(Outcome::Template { project, directory }) => {
                self.template_directory = directory.filter(|path| path.to_str().is_some()).or(self.template_directory.take());
                if session.revision() == revision {
                    Some(Update::Template(project))
                } else {
                    Some(Update::Error(
                        "The current project changed while the template was being read. Choose New from Template again to replace it.".to_owned(),
                    ))
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            Ok(Outcome::Started(project)) if session.revision() == revision => {
                session.open_snapshot(project);
                self.release_project();
                Some(Update::Started)
            }
            #[cfg(not(target_arch = "wasm32"))]
            Ok(Outcome::Started(_)) => Some(Update::Error(
                "The current project changed while the new one was being made. Create it again to replace the project.".to_owned(),
            )),
            #[cfg(not(target_arch = "wasm32"))]
            Ok(Outcome::Imported { data, remember_directories, standalone_board }) if session.revision() == revision => {
                session.open_snapshot(data.project);
                self.release_project();
                Some(Update::Imported { report: data.report, remember_directories, standalone_board })
            }
            #[cfg(not(target_arch = "wasm32"))]
            Ok(Outcome::Imported { .. }) => {
                Some(Update::Error("The current project changed during import. Import the file again to open it.".to_owned()))
            }
            #[cfg(not(target_arch = "wasm32"))]
            Ok(Outcome::EasyEDAImported { data }) if session.revision() == revision => {
                session.open_snapshot(data.project);
                self.release_project();
                Some(Update::EasyEDAImported { report: data.report })
            }
            #[cfg(not(target_arch = "wasm32"))]
            Ok(Outcome::EasyEDAImported { .. }) => {
                Some(Update::Error("The current project changed during import. Import the file again to open it.".to_owned()))
            }
            #[cfg(not(target_arch = "wasm32"))]
            Ok(Outcome::Saved(mut saved, original)) => {
                session.adopt_saved_metadata(&original, &saved.snapshot);
                self.recent.remember_project(Arc::clone(&saved.snapshot), saved.target.shown_path().to_owned());
                finished.path = Some(saved.target.shown_path().display().to_string());
                let current = session.snapshot().is_some_and(|project| Arc::ptr_eq(&project, &saved.snapshot));
                let added_manifest = saved.target.added_manifest();
                let cleanup = saved.target.take_archive_cleanup();
                self.example_baseline = None;
                self.saved = Some(saved);
                let text = if let Some(cleanup) = cleanup {
                    archive_cleanup = Some(if cleanup.is_ok() { "succeeded" } else { "failed" });
                    let notice = match cleanup {
                        Ok(source) => {
                            self.recent.remove(&source);
                            "Project archived. Original folder moved to Trash.".to_owned()
                        }
                        Err(error) => {
                            let notice = format!("Archive saved. Original folder kept. {error}");
                            finished.status = "failed";
                            finished.error = Some(notice.clone());
                            notice
                        }
                    };
                    if current { notice } else { notice + " Current edits are unsaved." }
                } else if !current {
                    "Earlier version saved. Current edits are unsaved.".to_owned()
                } else if added_manifest {
                    "Project saved with a verified manifest".to_owned()
                } else {
                    "Project saved".to_owned()
                };
                Some(Update::Message(text))
            }
            // Failed saves never change the session; only the retry baseline is kept.
            #[cfg(not(target_arch = "wasm32"))]
            Ok(Outcome::SaveFailed { error, target }) => {
                if let Some(saved) = self.saved.as_mut() {
                    saved.target.adopt_retry(target);
                }
                Some(Update::Error(error))
            }
            #[cfg(target_arch = "wasm32")]
            Ok(Outcome::Downloaded) => Some(Update::Message("Project download requested".to_owned())),
            Err(error) => Some(Update::Error(error)),
        };
        if let Some(Update::Error(error)) = &update {
            finished.status = "failed";
            finished.error = Some(error.clone());
        }
        self.completed += 1;
        #[cfg(not(target_arch = "wasm32"))]
        if operation == "save" {
            // The MCP operation includes Trash, but publication is already complete
            // whenever cleanup was attempted. Report the two outcomes independently.
            if let Some(status) = archive_cleanup {
                crate::diagnostics::save(self.completed, revision, "save", "succeeded");
                crate::diagnostics::save(self.completed, revision, "archive_cleanup", status);
            } else {
                crate::diagnostics::save(self.completed, revision, "save", if disconnected { "unknown" } else { finished.status });
            }
        }
        self.last = Some(finished);
        update
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Outcome {
    /// Resolve external geometry on the file worker, after opening the native project.
    fn with_links(mut self, directories: &[String]) -> Self {
        if let Self::Opened(saved) = &mut self {
            let roots: Vec<_> = directories.iter().map(std::path::PathBuf::from).filter(|root| root.is_absolute()).collect();
            let snapshot = saved.opened.as_mut().unwrap_or(&mut saved.snapshot);
            pcbcraft_storage::kicad::restore_links(snapshot, saved.target.path(), &roots);
        }
        self
    }
}

#[cfg(test)]
mod name_tests {
    use super::download_file_name;

    /// Browser downloads are named after the project, as a desktop first save suggests, instead
    /// of a fixed `project.pc` (#164).
    #[test]
    fn browser_downloads_are_named_after_the_project() {
        assert_eq!(download_file_name("Dual LED demo"), "Dual LED demo.pc");
        assert_eq!(download_file_name("Power: 5V/3V3"), "Power- 5V-3V3.pc");
        assert_eq!(download_file_name(" .. "), "project.pc");
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod picker_tests {
    /// Cancellation between the two decisions prevents the companion dialog from opening.
    #[test]
    fn abandoned_import_skips_the_followup_picker() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let cancelled = AtomicBool::new(false);
        let project = std::path::PathBuf::from("Example.kicad_pro");
        let ctx = egui::Context::default();
        let picked = super::pick_if_active(&ctx, &cancelled, || {
            assert!(crate::native_picker::NativePicker::busy(&ctx));
            Some(project.clone())
        });
        assert_eq!(picked, Some(project));
        assert!(!crate::native_picker::NativePicker::busy(&ctx));
        cancelled.store(true, Ordering::Relaxed);
        assert_eq!(super::pick_if_active(&ctx, &cancelled, || panic!("canceled import opened a picker")), None);
    }
}
