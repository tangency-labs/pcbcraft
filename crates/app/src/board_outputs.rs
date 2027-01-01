//! Output export: one ZIP of fabrication files, or of the BOM and placement files, with their
//! manifest, one BOM file (CSV, TSV, XLSX or HTML), which needs no board, one assembly
//! drawing PDF, or the board's layers as DXF.
//!
//! The UI thread captures the complete file bytes. A native worker selects and writes the
//! destination; browser builds request one download instead. The editor allows one active
//! export request; it does not lock destinations or track browser downloads. Dropping the
//! application never joins the worker, and a worker that stops reports a disconnect.
use pcbcraft_engine::{
    Session,
    board::{fabrication::Archive, view::BoardTarget},
};
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
};

#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod package;

/// How an export request ended. `Saved` means desktop publication completed. A browser
/// request gets no completion or cancellation signal, and UI tests inject the outcome.
#[derive(Debug)]
#[cfg_attr(any(test, target_arch = "wasm32"), allow(dead_code))]
pub(super) enum Outcome {
    Saved(PathBuf),
    #[cfg(not(target_arch = "wasm32"))]
    SavedWithWarning(String),
    #[cfg(not(target_arch = "wasm32"))]
    PackageExists {
        view: crate::editor_view::ViewId,
        opening: u64,
        destination: PathBuf,
        generation: package::PackageGeneration,
        run: Box<pcbcraft_engine::board::fabrication::GeneratedRun>,
        error: String,
    },
    #[cfg(any(test, target_arch = "wasm32"))]
    DownloadRequested,
    Cancelled,
}

/// Address the captured output to the physical board and the current project opening.
#[derive(Clone, Copy, Debug)]
pub(super) struct Source {
    pub board: BoardTarget,
    pub opening: u64,
    pub kind: Kind,
}

impl Source {
    /// Whether the export came from the project now open: the same opening, and the current
    /// project still holds the captured board. The board address includes the project ID, so a
    /// New Project (which keeps the opening revision) no longer matches, while ordinary edits to
    /// the same project do.
    pub(super) fn current(&self, session: &Session) -> bool {
        self.opening == session.history_root_revision() && session.project().is_some_and(|project| project.board_view(self.board).is_some())
    }
}

/// What a captured export holds. Only fabrication saves feed the Manufacturing review.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Fabrication,
    #[cfg(not(target_arch = "wasm32"))]
    FabricationPackage,
    Assembly,
    /// One BOM file from the BOM table.
    Bom,
    /// Whole-project variant comparison, independent of BOM build choice.
    Matrix,
    /// One assembly drawing PDF from Output Setup.
    Drawing,
    /// One vector PDF from Plot Test Points.
    TestPointPlot,
    /// One DXF drawing, or a ZIP of one drawing per layer.
    Dxf,
    /// One fabrication drawing PDF from Output Setup.
    FabricationDrawing,
    /// One board statistics file from the statistics window.
    Statistics,
    /// The schematic PDF from the File menu.
    Schematic,
    /// One saved print set PDF from Output Setup.
    PrintSet,
    /// The EasyEDA Pro schematic file from the File menu.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    EasyedaSchematic,
    /// The EasyEDA Pro board file from the File menu.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    EasyedaBoard,
    /// The board assembly STEP file from the File menu.
    Step,
}

impl Kind {
    /// The ZIP's name in notices, such as "Saved fabrication ZIP".
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Fabrication => "fabrication ZIP",
            #[cfg(not(target_arch = "wasm32"))]
            Self::FabricationPackage => "fabrication package folder",
            Self::Assembly => "BOM and placement ZIP",
            Self::Bom => "BOM file",
            Self::Matrix => "variant matrix CSV",
            Self::Drawing => "assembly drawing",
            Self::TestPointPlot => "test-point plot",
            Self::Dxf => "DXF",
            Self::FabricationDrawing => "fabrication drawing",
            Self::Statistics => "board statistics",
            Self::Schematic => "schematic PDF",
            Self::PrintSet => "print set PDF",
            Self::EasyedaSchematic => "EasyEDA Pro schematic",
            Self::EasyedaBoard => "EasyEDA Pro board",
            Self::Step => "STEP assembly",
        }
    }

    /// The export's name in busy and worker-failure messages, such as "fabrication export".
    fn export(self) -> &'static str {
        match self {
            Self::Fabrication => "fabrication export",
            #[cfg(not(target_arch = "wasm32"))]
            Self::FabricationPackage => "fabrication export",
            Self::Assembly => "BOM and placement export",
            Self::Bom => "BOM export",
            Self::Matrix => "variant matrix export",
            Self::Drawing => "assembly drawing export",
            Self::TestPointPlot => "test-point plot export",
            Self::Dxf => "DXF export",
            Self::FabricationDrawing => "fabrication drawing export",
            Self::Statistics => "board statistics export",
            Self::Schematic => "schematic PDF export",
            Self::PrintSet => "print set PDF export",
            Self::EasyedaSchematic => "EasyEDA Pro schematic export",
            Self::EasyedaBoard => "EasyEDA Pro board export",
            Self::Step => "STEP export",
        }
    }
}

/// The browser download type of a file name's extension; ZIP for anything else.
#[cfg(any(all(test, not(target_arch = "wasm32")), all(target_arch = "wasm32", not(test))))]
pub(super) fn media_type(name: &str) -> &'static str {
    match name.rsplit_once('.').map(|(_, extension)| extension) {
        Some("csv") => "text/csv",
        Some("json") => "application/json",
        Some("tsv") => "text/tab-separated-values",
        Some("html") => "text/html",
        Some("xlsx") => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        Some("pdf") => "application/pdf",
        Some("dxf") => "image/vnd.dxf",
        _ => "application/zip",
    }
}

/// A failed directory sync cannot undo a rename. Keep the replaced path until the
/// UI has invalidated any earlier fabrication save at that destination.
#[derive(Debug)]
struct SaveError {
    replaced: Option<PathBuf>,
    message: String,
}

impl From<String> for SaveError {
    fn from(message: String) -> Self {
        Self { replaced: None, message }
    }
}

#[derive(Debug)]
struct Pending {
    kind: Kind,
    /// The board a ZIP describes; a BOM file has none.
    source: Option<Source>,
    /// Share the capture with the reader only for automatic review.
    review: Option<std::sync::Arc<Vec<u8>>>,
    result: Receiver<Result<Outcome, SaveError>>,
}

/// One completed export for the status bar.
#[derive(Debug)]
pub(super) struct Completed {
    pub kind: Kind,

    pub result: Result<Outcome, String>,
}

/// Keep the one-shot intent on the destination itself: replacing or overwriting the
/// latest fabrication ZIP also supersedes any outstanding request to review it.
#[derive(Debug)]
struct SavedFabrication {
    source: Source,
    path: PathBuf,
    review: Option<std::sync::Arc<Vec<u8>>>,
    /// Only this save owns the token, even when the next save reuses its path.
    binding: std::sync::Arc<()>,
}

/// An automatic reader belongs to the captured project even if a later save replaces its
/// destination. Only the latest save can still report an opening error in the status bar.
#[derive(Debug)]
pub(super) struct AutoReview {
    pub source: Source,
    pub binding: std::sync::Weak<()>,
    pub bytes: std::sync::Arc<Vec<u8>>,
}

/// The single export slot and the most recent successful desktop destination.
#[derive(Debug, Default)]
pub(crate) struct Exports {
    pending: Option<Pending>,
    /// A Create collision can offer Replace only while its original view and board remain current.
    #[cfg(not(target_arch = "wasm32"))]
    replacement_source: Option<(crate::editor_view::ViewId, Source)>,
    latest: Option<SavedFabrication>,
    /// Live working project folder coordinated between `ProjectFiles` adoption on the editor
    /// thread (`try_write`) and the folder worker's stage-through-commit window (`read`).
    #[cfg(not(target_arch = "wasm32"))]
    working_folder: std::sync::Arc<std::sync::RwLock<Option<PathBuf>>>,
    /// Tests capture the archive instead of opening a save dialog.
    #[cfg(test)]
    pub(super) captured: Option<(String, Archive)>,
    /// Tests capture a BOM file's name and bytes the same way.
    #[cfg(test)]
    pub(super) captured_file: Option<(String, Vec<u8>)>,
    /// Tests capture a folder publish request when no live parent directory is injected.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(super) captured_package: Option<(String, pcbcraft_engine::board::fabrication::GeneratedRun, package::PackageMode)>,
    /// Tests inject one folder-picker result (`Some(path)` or `None` for Cancel) to run the live
    /// worker thread without opening a native file dialog.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(super) next_package_parent: Option<Option<PathBuf>>,
    #[cfg(test)]
    completion: Option<mpsc::SyncSender<Result<Outcome, SaveError>>>,
}

impl Exports {
    /// Whether an export's dialog or write is still running.
    pub(super) fn busy(&self) -> bool {
        self.pending.is_some()
    }

    /// Whether a fabrication package folder publish is currently in flight.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn package_busy(&self) -> bool {
        self.pending.as_ref().is_some_and(|pending| pending.kind == Kind::FabricationPackage)
    }

    /// Revoke a possible collision prompt without cancelling the worker or losing its save result.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn retain_package_replacement(&mut self, current: impl FnOnce(crate::editor_view::ViewId, Source) -> bool) {
        if self.replacement_source.is_some_and(|(view, source)| !current(view, source)) {
            self.replacement_source = None;
        }
    }

    /// Try to acquire exclusive access to the coordinated working-folder boundary so the editor
    /// thread can adopt a completed project save without racing an in-progress folder commit.
    /// Returns `None` while the folder worker is inside its stage-through-commit section.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn working_folder_guard(&self) -> Option<std::sync::RwLockWriteGuard<'_, Option<PathBuf>>> {
        self.working_folder.try_write().ok()
    }

    #[cfg(all(test, target_os = "linux"))]
    /// Share the worker's project exclusion lock with synchronization tests.
    pub(super) fn package_test_boundary(&self) -> std::sync::Arc<std::sync::RwLock<Option<PathBuf>>> {
        self.working_folder.clone()
    }

    /// Publish the saved folder exclusion into the shared boundary if no folder commit holds it.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn sync_working_folder(&self, root: Option<&Path>) {
        if let Ok(mut guard) = self.working_folder.try_write() {
            *guard = root.map(Path::to_owned);
        }
    }

    /// Record a saved ZIP and its viewer intent, returning the result without waiting. A worker
    /// that stopped without reporting is an error, and the slot is released either way.
    /// A failed sync invalidates the overwritten save but never schedules a new review.
    pub(super) fn poll(&mut self) -> Option<Completed> {
        let pending = self.pending.as_ref()?;
        let result = match pending.result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(SaveError::from(format!("The {} stopped before reporting its result.", pending.kind.export()))),
        };
        let Pending { kind, source, review, .. } = self.pending.take()?;
        #[cfg(not(target_arch = "wasm32"))]
        if self.replacement_source.take().is_none() && matches!(result, Ok(Outcome::PackageExists { .. })) {
            return None;
        }
        let result = result.map_err(|error| {
            if let Some(path) = error.replaced {
                self.invalidate_destination(&path);
            }
            error.message
        });
        if let Ok(Outcome::Saved(path)) = &result {
            match (kind, source) {
                (Kind::Fabrication, Some(source)) => {
                    self.latest = Some(SavedFabrication { source, path: path.clone(), review, binding: Default::default() });
                }
                _ => self.invalidate_destination(path),
            }
        }
        Some(Completed { kind, result })
    }

    /// Discard the path, deferred request and reader binding together on replacement.
    fn invalidate_destination(&mut self, path: &Path) {
        if self.latest.as_ref().is_some_and(|latest| latest.path == path) {
            self.latest = None;
        }
    }

    /// Successful saves are discoverable while their captured board belongs to this opening.
    /// Cancellation or failure before publication leaves the previous destination usable.
    pub(super) fn latest(&self, session: &Session) -> Option<&Path> {
        let saved = self.latest.as_ref()?;
        saved.source.current(session).then_some(saved.path.as_path())
    }

    /// Only scan views for blocking pickers when a save is waiting for review.
    pub(super) fn auto_open_pending(&self) -> bool {
        self.latest.as_ref().is_some_and(|saved| saved.review.is_some())
    }

    /// A manual review supersedes the queued open without losing Last export.
    pub(super) fn cancel_auto_open(&mut self) {
        if let Some(saved) = &mut self.latest {
            saved.review = None;
        }
    }

    /// Name the save whose review is waiting now, so a later manual review can supersede that
    /// one and no newer one. `None` when no review is waiting.
    pub(super) fn waiting_review(&self) -> Option<std::sync::Weak<()>> {
        self.latest.as_ref().filter(|saved| saved.review.is_some()).map(|saved| std::sync::Arc::downgrade(&saved.binding))
    }

    /// Supersede the queued open only if it still belongs to the save `waiting` names. A
    /// review requested by a newer save is kept, and Last export is not lost.
    pub(super) fn cancel_auto_open_of(&mut self, waiting: &std::sync::Weak<()>) {
        if let Some(saved) = self.latest.as_mut().filter(|saved| std::sync::Weak::ptr_eq(waiting, &std::sync::Arc::downgrade(&saved.binding))) {
            saved.review = None;
        }
    }

    /// Wait out temporary blockers, but discard stale intent even while blocked. Consume
    /// before trying the reader so a real failure never retries or clears Last export.
    pub(super) fn take_auto_open(&mut self, session: &Session, blocked: bool) -> Option<(PathBuf, AutoReview)> {
        let saved = self.latest.as_mut()?;
        if !saved.source.current(session) {
            saved.review = None;
            return None;
        }
        if blocked {
            return None;
        }
        let bytes = saved.review.take()?;
        Some((saved.path.clone(), AutoReview { source: saved.source, binding: std::sync::Arc::downgrade(&saved.binding), bytes }))
    }

    /// Start desktop publication or request a browser download from the capture. Refuses while
    /// this editor's export slot is busy; neither path rereads the design. Only a successful desktop
    /// fabrication save can schedule review via `open_in_viewer`; assembly exports ignore it.
    pub(super) fn start(
        &mut self,
        ctx: &egui::Context,
        source: Source,
        name: String,
        archive: Archive,
        directory: Option<PathBuf>,
        open_in_viewer: bool,
    ) -> Result<(), String> {
        self.idle()?;
        #[cfg(test)]
        {
            self.captured = Some((name.clone(), archive.clone()));
        }
        let review = open_in_viewer && source.kind == Kind::Fabrication;
        self.spawn(ctx, source.kind, Some(source), review, name, archive.bytes().to_vec(), directory, None)
    }

    /// Save one BOM file, assembly drawing or DXF export (`kind`) under its suggested `name`, or request its
    /// browser download. Refuses while the export slot is busy; it never feeds the review.
    pub(super) fn start_file(
        &mut self,
        ctx: &egui::Context,
        kind: Kind,
        name: String,
        bytes: Vec<u8>,
        directory: Option<PathBuf>,
    ) -> Result<(), String> {
        self.start_file_outside(ctx, kind, name, bytes, directory, None)
    }

    /// Like [`Exports::start_file`], but the save worker refuses a chosen destination inside
    /// `excluded`, before writing anything.
    pub(super) fn start_file_outside(
        &mut self,
        ctx: &egui::Context,
        kind: Kind,
        name: String,
        bytes: Vec<u8>,
        directory: Option<PathBuf>,
        excluded: Option<PathBuf>,
    ) -> Result<(), String> {
        self.idle()?;
        #[cfg(test)]
        {
            self.captured_file = Some((name.clone(), bytes.clone()));
        }
        self.spawn(ctx, kind, None, false, name, bytes, directory, excluded)
    }

    /// Publish one captured recipe run as an atomic folder on the native export worker,
    /// starting with `PackageMode::Create`. Refuses while the export slot is busy.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn start_package(
        &mut self,
        ctx: &egui::Context,
        view: crate::editor_view::ViewId,
        opening: u64,
        stem: String,
        run: pcbcraft_engine::board::fabrication::GeneratedRun,
        project_root: Option<PathBuf>,
    ) -> Result<(), String> {
        self.idle()?;
        self.sync_working_folder(project_root.as_deref());
        let working_folder = std::sync::Arc::clone(&self.working_folder);
        let source = Source { board: run.record().target, opening, kind: Kind::FabricationPackage };
        let (send, receive) = mpsc::sync_channel(1);
        #[cfg(test)]
        if let Some(chosen) = self.next_package_parent.take() {
            let ctx = ctx.clone();
            std::thread::Builder::new()
                .name("fabrication-export".into())
                .spawn(move || {
                    let result = match chosen {
                        Some(parent) => {
                            publish_package_at(view, opening, parent.join(stem), run, package::PackageMode::Create, None, &working_folder)
                        }
                        None => Ok(Outcome::Cancelled),
                    };
                    let _ = send.send(result.map_err(SaveError::from));
                    ctx.request_repaint();
                })
                .map_err(|e| e.to_string())?;
        } else {
            let _ = (ctx, view, opening, working_folder);
            self.captured_package = Some((stem, run, package::PackageMode::Create));
            self.completion = Some(send);
        }
        #[cfg(not(test))]
        {
            let ctx = ctx.clone();
            std::thread::Builder::new()
                .name("fabrication-export".into())
                .spawn(move || {
                    let _ = send.send(native_package(view, opening, &stem, run, &working_folder).map_err(SaveError::from));
                    ctx.request_repaint();
                })
                .map_err(|e| e.to_string())?;
        }
        self.replacement_source = Some((view, source));
        self.pending = Some(Pending { kind: Kind::FabricationPackage, source: None, review: None, result: receive });
        Ok(())
    }

    /// Retry a refused folder publication at the same destination with `PackageMode::Replace`
    /// on the native export worker, bound to the exact generation observed when `Create` collided.
    /// Refuses while the export slot is busy.
    #[cfg(not(target_arch = "wasm32"))]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn start_package_replace(
        &mut self,
        ctx: &egui::Context,
        view: crate::editor_view::ViewId,
        opening: u64,
        destination: PathBuf,
        expected_generation: package::PackageGeneration,
        run: pcbcraft_engine::board::fabrication::GeneratedRun,
        project_root: Option<PathBuf>,
    ) -> Result<(), String> {
        self.idle()?;
        self.sync_working_folder(project_root.as_deref());
        let working_folder = std::sync::Arc::clone(&self.working_folder);
        let (send, receive) = mpsc::sync_channel(1);
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("fabrication-export".into())
            .spawn(move || {
                let result =
                    publish_package_at(view, opening, destination, run, package::PackageMode::Replace, Some(&expected_generation), &working_folder);
                let _ = send.send(result.map_err(SaveError::from));
                ctx.request_repaint();
            })
            .map_err(|e| e.to_string())?;
        self.pending = Some(Pending { kind: Kind::FabricationPackage, source: None, review: None, result: receive });
        Ok(())
    }

    /// Refuse a second export while one is running.
    pub(super) fn idle(&self) -> Result<(), String> {
        match &self.pending {
            Some(pending) => Err(format!("Finish the current {} first.", pending.kind.export())),
            None => Ok(()),
        }
    }

    /// Hand the captured bytes to the native save worker or the browser, and hold the slot.
    #[allow(clippy::too_many_arguments)]
    fn spawn(
        &mut self,
        ctx: &egui::Context,
        kind: Kind,
        source: Option<Source>,
        open_in_viewer: bool,
        name: String,
        bytes: Vec<u8>,
        directory: Option<PathBuf>,
        excluded: Option<PathBuf>,
    ) -> Result<(), String> {
        let (send, receive) = mpsc::sync_channel(1);
        let bytes = std::sync::Arc::new(bytes);
        let review = open_in_viewer.then(|| bytes.clone());
        #[cfg(test)]
        {
            let _ = (ctx, name, bytes, directory, excluded);
            self.completion = Some(send);
        }
        #[cfg(not(test))]
        {
            let ctx = ctx.clone();
            #[cfg(not(target_arch = "wasm32"))]
            let latest = self.latest.as_ref().map(|saved| saved.path.clone());
            #[cfg(not(target_arch = "wasm32"))]
            let working_folder = std::sync::Arc::clone(&self.working_folder);
            #[cfg(not(target_arch = "wasm32"))]
            std::thread::Builder::new()
                .name("fabrication-export".into())
                .spawn(move || {
                    let mut result = native(kind, &name, &bytes, directory.as_deref(), excluded.as_deref(), &working_folder);
                    if let Some(latest) = latest {
                        match &mut result {
                            Ok(Outcome::Saved(path)) if kind != Kind::Fabrication => match_destination(path, latest),
                            Err(SaveError { replaced: Some(path), .. }) => match_destination(path, latest),
                            _ => {}
                        }
                    }
                    let _ = send.send(result);
                    ctx.request_repaint();
                })
                .map_err(|e| e.to_string())?;
            #[cfg(target_arch = "wasm32")]
            {
                let _ = (directory, excluded);
                let _ = send.send(request_file_download(&name, &bytes, request_download).map_err(SaveError::from));
                ctx.request_repaint();
            }
        }
        self.pending = Some(Pending { kind, source, review, result: receive });
        Ok(())
    }

    /// Complete a captured test export through the same channel the native save worker uses.
    /// Refuses if no captured request owns a completion sender.
    #[cfg(test)]
    pub(super) fn complete_captured(&mut self, result: Result<Outcome, String>) -> Result<(), String> {
        let send = self.completion.take().ok_or("No captured export is pending.")?;
        send.send(result.map_err(SaveError::from)).map_err(|error| error.to_string())
    }
}

/// After rename, report overwrites using the spelling Last export knows. Checking file
/// identity on the worker handles case aliases without folding distinct case-sensitive names.
#[cfg(not(target_arch = "wasm32"))]
fn match_destination(path: &mut PathBuf, latest: PathBuf) {
    if *path == latest {
        return;
    }
    #[cfg(unix)]
    let same = {
        use std::os::unix::fs::MetadataExt;
        matches!((path.metadata(), latest.metadata()), (Ok(a), Ok(b)) if a.dev() == b.dev() && a.ino() == b.ino())
    };
    #[cfg(not(unix))]
    let same = same_file::is_same_file(&*path, &latest).unwrap_or(false);
    if same {
        *path = latest;
    }
}

/// Ask where to save, then publish the captured bytes at the selected path. A BOM file or
/// drawing is filtered by its own extension. Cancellation writes nothing; publication errors are reported
/// rather than success.
#[cfg(all(not(target_arch = "wasm32"), not(test)))]
fn native(
    kind: Kind,
    name: &str,
    bytes: &[u8],
    directory: Option<&Path>,
    excluded: Option<&Path>,
    working_folder: &std::sync::RwLock<Option<PathBuf>>,
) -> Result<Outcome, SaveError> {
    let extension = name.rsplit_once('.').map_or("zip", |(_, extension)| extension);
    let (title, filter) = match kind {
        Kind::Fabrication => ("Save fabrication outputs", "Zip archive"),
        Kind::FabricationPackage => return Err("Fabrication package folders publish through the folder worker.".to_owned().into()),
        Kind::Assembly => ("Save BOM and placement files", "Zip archive"),
        Kind::Bom => ("Save BOM", "BOM file"),
        Kind::Matrix => ("Save variant matrix", "CSV file"),
        Kind::Drawing => ("Save assembly drawing", "PDF document"),
        Kind::TestPointPlot => ("Save test-point plot", "PDF document"),
        Kind::Dxf => ("Save DXF", if extension == "dxf" { "DXF drawing" } else { "Zip archive" }),
        Kind::FabricationDrawing => ("Save fabrication drawing", "PDF document"),
        Kind::Statistics => ("Save board statistics", "Report file"),
        Kind::Schematic => ("Save schematic PDF", "PDF document"),
        Kind::PrintSet => ("Save print set PDF", "PDF document"),
        Kind::EasyedaSchematic => ("Save EasyEDA Pro schematic", "EasyEDA Pro file"),
        Kind::EasyedaBoard => ("Save EasyEDA Pro board", "EasyEDA Pro file"),
        Kind::Step => ("Save STEP assembly", "STEP file"),
    };
    let mut dialog = rfd::FileDialog::new().set_title(title).set_file_name(name).add_filter(filter, &[extension]);
    if let Some(directory) = directory {
        dialog = dialog.set_directory(directory);
    }
    let Some(path) = dialog.save_file() else {
        return Ok(Outcome::Cancelled);
    };
    // EasyEDA files must also stay out of a project opened while the picker was up.
    let current = matches!(kind, Kind::EasyedaSchematic | Kind::EasyedaBoard).then_some(working_folder);
    publish_outside(&path, bytes, excluded, current)?;
    Ok(Outcome::Saved(path))
}

/// Choose the folder picker's starting directory without pre-selecting a parent where
/// accepting the default folder would target `<parent>/<stem>` at the open project itself.
#[cfg(not(target_arch = "wasm32"))]
fn package_picker_initial_directory(project_root: Option<&Path>, stem: &str) -> Option<PathBuf> {
    let root = project_root?;
    let parent = root.parent()?;
    if root.file_name().is_some_and(|name| name == std::ffi::OsStr::new(stem)) {
        return None;
    }
    check_package_destination(&parent.join(stem), Some(root)).ok()?;
    Some(parent.to_owned())
}

/// Ask where to publish a fabrication package folder, then publish `<chosen>/<stem>` atomically
/// with `PackageMode::Create`. Reads the live coordinated project root again after the picker
/// returns and holds the shared boundary through commit. Cancellation writes nothing.
#[cfg(all(not(target_arch = "wasm32"), not(test)))]
fn native_package(
    view: crate::editor_view::ViewId,
    opening: u64,
    stem: &str,
    run: pcbcraft_engine::board::fabrication::GeneratedRun,
    working_folder: &std::sync::RwLock<Option<PathBuf>>,
) -> Result<Outcome, String> {
    let mut dialog = rfd::FileDialog::new().set_title("Choose where to publish the fabrication package folder");
    let initial_root = working_folder.read().ok().and_then(|guard| guard.clone());
    if let Some(directory) = package_picker_initial_directory(initial_root.as_deref(), stem) {
        dialog = dialog.set_directory(directory);
    }
    let Some(chosen) = dialog.pick_folder() else {
        return Ok(Outcome::Cancelled);
    };
    publish_package_at(view, opening, chosen.join(stem), run, package::PackageMode::Create, None, working_folder)
}

/// Staging also writes into the chosen parent. On Linux, check through opened directory handles;
/// on other native platforms, canonicalize aliases before allowing either write.
#[cfg(not(target_arch = "wasm32"))]
fn check_package_destination(destination: &Path, project_root: Option<&Path>) -> Result<(), String> {
    let Some(root) = project_root else { return Ok(()) };
    #[cfg(target_os = "linux")]
    {
        package::check_destination_outside_project(destination, root)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let resolve = |path: &Path| path.canonicalize().map_err(|error| format!("Cannot verify {}: {error}", path.display()));
        let root = resolve(root)?;
        let parent = resolve(output_directory(destination))?;
        let name = destination.file_name().ok_or("Missing package folder name.")?;
        let exists = destination.try_exists().map_err(|e| e.to_string())?;
        if parent.join(name).starts_with(&root) || (exists && resolve(destination)?.starts_with(&root)) {
            return Err("Choose a fabrication package folder outside the open project.".into());
        }
        Ok(())
    }
}

/// Run `publish_package_folder_checked` under the coordinated working-folder boundary and
/// classify only a typed exclusive-rename collision on `Create` as `PackageExists`, carrying
/// the generation observed under the parent lock into the Replace confirmation.
#[cfg(not(target_arch = "wasm32"))]
fn publish_package_at(
    view: crate::editor_view::ViewId,
    opening: u64,
    destination: PathBuf,
    run: pcbcraft_engine::board::fabrication::GeneratedRun,
    mode: package::PackageMode,
    expected_generation: Option<&package::PackageGeneration>,
    working_folder: &std::sync::RwLock<Option<PathBuf>>,
) -> Result<Outcome, String> {
    let root_guard = working_folder.read().unwrap_or_else(|poisoned| poisoned.into_inner());
    match package::publish_package_folder_checked(&destination, &run, mode, expected_generation, root_guard.as_deref()) {
        Ok(package::PackagePublication::Published) => Ok(Outcome::Saved(destination)),
        Ok(package::PackagePublication::PublishedWithWarning(warning)) => Ok(Outcome::SavedWithWarning(warning)),
        Err(package::PublishError::DestinationExists { message, generation }) => {
            Ok(Outcome::PackageExists { view, opening, destination, generation, run: Box::new(run), error: message })
        }
        Err(package::PublishError::Failed(error)) => Err(error),
    }
}

/// Publish `bytes` at `path`, refusing a destination inside `excluded`, or inside the folder
/// `current` names now, before anything is staged. The read guard on `current` is held through
/// publication, so another project is not adopted in between.
#[cfg(not(target_arch = "wasm32"))]
fn publish_outside(
    path: &Path,
    bytes: &[u8],
    excluded: Option<&Path>,
    current: Option<&std::sync::RwLock<Option<PathBuf>>>,
) -> Result<(), SaveError> {
    let guard = current.map(|folder| folder.read().unwrap_or_else(|poisoned| poisoned.into_inner()));
    for root in [excluded, guard.as_ref().and_then(|guard| guard.as_deref())] {
        check_package_destination(path, root).map_err(|_| "Nothing was saved: choose a destination outside the open project folder.".to_owned())?;
    }
    publish_archive_with_sync(path, bytes, sync_directory)
}

/// Stage, flush and rename before invoking the directory-sync boundary. Any earlier failure
/// drops the staging file and leaves the destination intact; a later sync failure is propagated.
#[cfg(not(target_arch = "wasm32"))]
fn publish_archive_with_sync(path: &Path, bytes: &[u8], sync: impl FnOnce(&Path) -> std::io::Result<()>) -> Result<(), SaveError> {
    let permissions = match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => Some(metadata.permissions()),
        Ok(_) => return Err("The archive destination is not a regular file.".to_owned().into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.to_string().into()),
    };
    let parent = output_directory(path);
    stage_output(parent, bytes, permissions).map_err(|error| error.to_string())?.persist(path).map_err(|error| error.error.to_string())?;
    sync(parent).map_err(|error| SaveError {
        replaced: Some(path.to_owned()),
        message: format!("Archive published, but syncing its directory failed: {error}"),
    })
}

/// Use the destination directory for staging, including the current directory for a bare name.
#[cfg(not(target_arch = "wasm32"))]
fn output_directory(path: &std::path::Path) -> &std::path::Path {
    path.parent().filter(|path| !path.as_os_str().is_empty()).unwrap_or_else(|| std::path::Path::new("."))
}

/// Stage and sync complete bytes without changing the destination. New files use ordinary
/// umask-filtered permissions on Unix; replacements stage privately and inherit existing modes.
#[cfg(not(target_arch = "wasm32"))]
fn stage_output(parent: &std::path::Path, bytes: &[u8], permissions: Option<std::fs::Permissions>) -> std::io::Result<tempfile::NamedTempFile> {
    use std::io::Write;
    #[cfg(unix)]
    let mut file = {
        use std::{fs::Permissions, os::unix::fs::PermissionsExt};
        if permissions.is_some() {
            tempfile::NamedTempFile::new_in(parent)
        } else {
            tempfile::Builder::new().permissions(Permissions::from_mode(0o666)).tempfile_in(parent)
        }
    }?;
    #[cfg(not(unix))]
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(bytes)?;
    if let Some(permissions) = permissions {
        file.as_file().set_permissions(permissions)?;
    }
    file.as_file().sync_all()?;
    Ok(file)
}

/// Flush the rename's directory entry on Unix. Other platforms retain their existing native
/// rename behavior; this helper does not claim a portable power-loss durability guarantee.
#[cfg(not(target_arch = "wasm32"))]
fn sync_directory(path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::fs::File::open(path)?.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

#[cfg(all(target_arch = "wasm32", not(test)))]
use wasm_bindgen::prelude::*;
#[cfg(all(target_arch = "wasm32", not(test)))]
#[wasm_bindgen(inline_js = "
export function downloadFabrication(bytes,name,type){
    const url=URL.createObjectURL(new Blob([bytes],{type}));
    let a;
    let requested=false;
    try{
        a=document.createElement('a');
        a.href=url;
        a.download=name;
        document.body.appendChild(a);
        a.click();
        requested=true;
    }finally{
        try{a?.remove();}
        finally{
            if(requested){setTimeout(()=>URL.revokeObjectURL(url),30000);}
            else{URL.revokeObjectURL(url);}
        }
    }
}
")]
extern "C" {
    /// Ask the browser to download these bytes with the supplied filename and media type.
    #[wasm_bindgen(catch, js_name = downloadFabrication)]
    pub(super) fn request_download(bytes: &[u8], name: &str, media_type: &str) -> Result<(), JsValue>;
}

/// Hand the full capture to a single download request with the media type of its name,
/// without claiming a filesystem save.
#[cfg(any(all(test, not(target_arch = "wasm32")), all(target_arch = "wasm32", not(test))))]
fn request_file_download<E: std::fmt::Debug>(
    name: &str,
    bytes: &[u8],
    request: impl FnOnce(&[u8], &str, &str) -> Result<(), E>,
) -> Result<Outcome, String> {
    request(bytes, name, media_type(name)).map_err(|error| format!("Download request failed: {error:?}"))?;
    Ok(Outcome::DownloadRequested)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
