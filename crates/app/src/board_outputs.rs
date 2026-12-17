//! Output export: one ZIP of fabrication files, or of the BOM and placement files, with their
//! manifest, one BOM file (CSV, TSV, XLSX or HTML), which needs no board, or one assembly
//! drawing PDF.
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

/// What a captured export holds. Only fabrication saves feed the Manufacturing review.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Fabrication,
    #[cfg(not(target_arch = "wasm32"))]
    FabricationPackage,
    Assembly,
    /// One BOM file from the BOM table.
    Bom,
    /// One assembly drawing PDF from Output Setup.
    Drawing,
    /// The schematic PDF from the File menu.
    Schematic,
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
            Self::Drawing => "assembly drawing",
            Self::Schematic => "schematic PDF",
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
            Self::Drawing => "assembly drawing export",
            Self::Schematic => "schematic PDF export",
        }
    }
}

/// The browser download type of a file name's extension; ZIP for anything else.
#[cfg(any(all(test, not(target_arch = "wasm32")), all(target_arch = "wasm32", not(test))))]
pub(super) fn media_type(name: &str) -> &'static str {
    match name.rsplit_once('.').map(|(_, extension)| extension) {
        Some("csv") => "text/csv",
        Some("tsv") => "text/tab-separated-values",
        Some("html") => "text/html",
        Some("xlsx") => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        Some("pdf") => "application/pdf",
        _ => "application/zip",
    }
}

#[derive(Debug)]
struct Pending {
    kind: Kind,
    /// The board a ZIP describes; a BOM file has none.
    source: Option<Source>,
    result: Receiver<Result<Outcome, String>>,
}

/// The single export slot and the most recent successful desktop destination.
#[derive(Debug, Default)]
pub(crate) struct Exports {
    pending: Option<Pending>,
    latest: Option<(Source, PathBuf)>,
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
    completion: Option<mpsc::SyncSender<Result<Outcome, String>>>,
}

impl Exports {
    /// Whether an export's dialog or write is still running.
    pub(super) fn busy(&self) -> bool {
        self.pending.is_some()
    }

    /// Take a finished export's kind and result without waiting. A worker that stopped without
    /// reporting is an error, and the slot is released either way.
    pub(super) fn poll(&mut self) -> Option<(Kind, Result<Outcome, String>)> {
        let pending = self.pending.as_ref()?;
        let kind = pending.kind;
        let result = match pending.result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(format!("The {} stopped before reporting its result.", kind.export())),
        };
        if let Ok(Outcome::Saved(path)) = &result {
            match (kind, pending.source) {
                (Kind::Fabrication, Some(source)) => self.latest = Some((source, path.clone())),
                // A BOM file saved over the recorded fabrication ZIP replaced it.
                (_, _) if self.latest.as_ref().is_some_and(|(_, latest)| latest == path) => self.latest = None,
                _ => {}
            }
        }
        self.pending = None;
        Some((kind, result))
    }

    /// Successful saves are discoverable while their captured board belongs to this opening.
    /// A later failed or cancelled save leaves the previous destination usable.
    pub(super) fn latest(&self, session: &Session) -> Option<&Path> {
        let (source, path) = self.latest.as_ref()?;
        let project = session.project()?;
        (source.opening == session.history_root_revision() && project.board_view(source.board).is_some()).then_some(path.as_path())
    }

    /// Start desktop publication or request a browser download from the capture. Refuses while
    /// this editor's export slot is busy; neither path rereads the design.
    pub(super) fn start(
        &mut self,
        ctx: &egui::Context,
        source: Source,
        name: String,
        archive: Archive,
        directory: Option<PathBuf>,
    ) -> Result<(), String> {
        self.idle()?;
        #[cfg(test)]
        {
            self.captured = Some((name.clone(), archive.clone()));
        }
        self.spawn(ctx, source.kind, Some(source), name, archive.bytes().to_vec(), directory)
    }

    /// Save one BOM file or assembly drawing (`kind`) under its suggested `name`, or request its
    /// browser download. Refuses while the export slot is busy; it never feeds the review.
    pub(super) fn start_file(
        &mut self,
        ctx: &egui::Context,
        kind: Kind,
        name: String,
        bytes: Vec<u8>,
        directory: Option<PathBuf>,
    ) -> Result<(), String> {
        self.idle()?;
        #[cfg(test)]
        {
            self.captured_file = Some((name.clone(), bytes.clone()));
        }
        self.spawn(ctx, kind, None, name, bytes, directory)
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
        let (send, receive) = mpsc::sync_channel(1);
        #[cfg(test)]
        if let Some(chosen) = self.next_package_parent.take() {
            let ctx = ctx.clone();
            std::thread::Builder::new()
                .name("fabrication-export".into())
                .spawn(move || {
                    let root = project_root.as_deref();
                    let result = match chosen {
                        Some(parent) => publish_package_at(view, opening, parent.join(stem), run, package::PackageMode::Create, root),
                        None => Ok(Outcome::Cancelled),
                    };
                    let _ = send.send(result);
                    ctx.request_repaint();
                })
                .map_err(|e| e.to_string())?;
        } else {
            let _ = (ctx, view, opening, project_root);
            self.captured_package = Some((stem, run, package::PackageMode::Create));
            self.completion = Some(send);
        }
        #[cfg(not(test))]
        {
            let ctx = ctx.clone();
            std::thread::Builder::new()
                .name("fabrication-export".into())
                .spawn(move || {
                    let _ = send.send(native_package(view, opening, &stem, run, project_root.as_deref()));
                    ctx.request_repaint();
                })
                .map_err(|e| e.to_string())?;
        }
        self.pending = Some(Pending { kind: Kind::FabricationPackage, source: None, result: receive });
        Ok(())
    }

    /// Retry a refused folder publication at the same destination with `PackageMode::Replace`
    /// on the native export worker. Refuses while the export slot is busy.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn start_package_replace(
        &mut self,
        ctx: &egui::Context,
        view: crate::editor_view::ViewId,
        opening: u64,
        destination: PathBuf,
        run: pcbcraft_engine::board::fabrication::GeneratedRun,
        project_root: Option<PathBuf>,
    ) -> Result<(), String> {
        self.idle()?;
        let (send, receive) = mpsc::sync_channel(1);
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("fabrication-export".into())
            .spawn(move || {
                let _ = send.send(publish_package_at(view, opening, destination, run, package::PackageMode::Replace, project_root.as_deref()));
                ctx.request_repaint();
            })
            .map_err(|e| e.to_string())?;
        self.pending = Some(Pending { kind: Kind::FabricationPackage, source: None, result: receive });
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
    fn spawn(
        &mut self,
        ctx: &egui::Context,
        kind: Kind,
        source: Option<Source>,
        name: String,
        bytes: Vec<u8>,
        directory: Option<PathBuf>,
    ) -> Result<(), String> {
        let (send, receive) = mpsc::sync_channel(1);
        #[cfg(test)]
        {
            let _ = (ctx, name, bytes, directory);
            self.completion = Some(send);
        }
        #[cfg(not(test))]
        {
            let ctx = ctx.clone();
            #[cfg(not(target_arch = "wasm32"))]
            std::thread::Builder::new()
                .name("fabrication-export".into())
                .spawn(move || {
                    let _ = send.send(native(kind, &name, &bytes, directory.as_deref()));
                    ctx.request_repaint();
                })
                .map_err(|e| e.to_string())?;
            #[cfg(target_arch = "wasm32")]
            {
                let _ = directory;
                let _ = send.send(request_file_download(&name, &bytes, request_download));
                ctx.request_repaint();
            }
        }
        self.pending = Some(Pending { kind, source, result: receive });
        Ok(())
    }

    /// Complete a captured test export through the same channel the native save worker uses.
    /// Refuses if no captured request owns a completion sender.
    #[cfg(test)]
    pub(super) fn complete_captured(&mut self, result: Result<Outcome, String>) -> Result<(), String> {
        self.completion.take().ok_or("No captured export is pending.")?.send(result).map_err(|error| error.to_string())
    }
}

/// Ask where to save, then publish the captured bytes at the selected path. A BOM file or
/// drawing is filtered by its own extension. Cancellation writes nothing; publication errors are reported
/// rather than success.
#[cfg(all(not(target_arch = "wasm32"), not(test)))]
fn native(kind: Kind, name: &str, bytes: &[u8], directory: Option<&Path>) -> Result<Outcome, String> {
    let extension = name.rsplit_once('.').map_or("zip", |(_, extension)| extension);
    let (title, filter) = match kind {
        Kind::Fabrication => ("Save fabrication outputs", "Zip archive"),
        Kind::FabricationPackage => return Err("Fabrication package folders publish through the folder worker.".into()),
        Kind::Assembly => ("Save BOM and placement files", "Zip archive"),
        Kind::Bom => ("Save BOM", "BOM file"),
        Kind::Drawing => ("Save assembly drawing", "PDF document"),
        Kind::Schematic => ("Save schematic PDF", "PDF document"),
    };
    let mut dialog = rfd::FileDialog::new().set_title(title).set_file_name(name).add_filter(filter, &[extension]);
    if let Some(directory) = directory {
        dialog = dialog.set_directory(directory);
    }
    let Some(path) = dialog.save_file() else {
        return Ok(Outcome::Cancelled);
    };
    publish_archive_with_sync(&path, bytes, sync_directory)?;
    Ok(Outcome::Saved(path))
}

/// Ask where to publish a fabrication package folder, then publish `<chosen>/<stem>` atomically
/// with `PackageMode::Create`. Cancellation writes nothing.
#[cfg(all(not(target_arch = "wasm32"), not(test)))]
fn native_package(
    view: crate::editor_view::ViewId,
    opening: u64,
    stem: &str,
    run: pcbcraft_engine::board::fabrication::GeneratedRun,
    project_root: Option<&Path>,
) -> Result<Outcome, String> {
    let mut dialog = rfd::FileDialog::new().set_title("Choose where to publish the fabrication package folder");
    if let Some(directory) = project_root.and_then(Path::parent) {
        dialog = dialog.set_directory(directory);
    }
    let Some(chosen) = dialog.pick_folder() else {
        return Ok(Outcome::Cancelled);
    };
    publish_package_at(view, opening, chosen.join(stem), run, package::PackageMode::Create, project_root)
}

/// Staging also writes into the chosen parent. Resolve aliases before allowing either write.
#[cfg(not(target_arch = "wasm32"))]
fn check_package_destination(destination: &Path, project_root: Option<&Path>) -> Result<(), String> {
    let Some(root) = project_root else { return Ok(()) };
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

/// Run `publish_package_folder` and classify an existing destination package on `Create` so the
/// UI can show the error and offer an explicit `PackageMode::Replace` retry.
#[cfg(not(target_arch = "wasm32"))]
fn publish_package_at(
    view: crate::editor_view::ViewId,
    opening: u64,
    destination: PathBuf,
    run: pcbcraft_engine::board::fabrication::GeneratedRun,
    mode: package::PackageMode,
    project_root: Option<&Path>,
) -> Result<Outcome, String> {
    check_package_destination(&destination, project_root)?;
    match package::publish_package_folder(&destination, &run, mode) {
        Ok(package::PackagePublication::Published) => Ok(Outcome::Saved(destination)),
        Ok(package::PackagePublication::PublishedWithWarning(warning)) => Ok(Outcome::SavedWithWarning(warning)),
        Err(error)
            if mode == package::PackageMode::Create
                && destination_holds_package(&destination)
                && error.contains("Atomic directory rename (Create) failed") =>
        {
            Ok(Outcome::PackageExists { view, opening, destination, run: Box::new(run), error })
        }
        Err(error) => Err(error),
    }
}

/// Check without following symlinks whether `destination` is a folder holding a package manifest.
#[cfg(not(target_arch = "wasm32"))]
fn destination_holds_package(destination: &Path) -> bool {
    std::fs::symlink_metadata(destination).is_ok_and(|meta| meta.is_dir())
        && std::fs::symlink_metadata(destination.join("manifest.json")).is_ok_and(|meta| meta.is_file())
}

/// Stage, flush and rename before invoking the directory-sync boundary. Any earlier failure
/// drops the staging file and leaves the destination intact; a later sync failure is propagated.
#[cfg(not(target_arch = "wasm32"))]
fn publish_archive_with_sync(path: &std::path::Path, bytes: &[u8], sync: impl FnOnce(&std::path::Path) -> std::io::Result<()>) -> Result<(), String> {
    let permissions = match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => Some(metadata.permissions()),
        Ok(_) => return Err("The archive destination is not a regular file.".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.to_string()),
    };
    let parent = output_directory(path);
    stage_output(parent, bytes, permissions).map_err(|error| error.to_string())?.persist(path).map_err(|error| error.error.to_string())?;
    sync(parent).map_err(|error| format!("Archive published, but syncing its directory failed: {error}"))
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
