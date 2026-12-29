//! GUI Save as Block… and Insert Block… flows, preview dialog, and bounded off-thread `.pcblock`
//! file I/O. Every capture, preview, and insertion prepares off the editor thread through
//! `BlockJob` and adopts results atomically via `Session::commit_block` so GUI, headless MCP and
//! live MCP share one engine path without blocking UI frames.

use crate::{Dialog, PcbApp, ViewId, editor_view::ViewInput};
use egui::{Context, Key, Ui};
use pcbcraft_chrome::{
    controls, properties, settings, shell,
    units::{Unit, edit_label, parse_length},
};
use pcbcraft_engine::{
    CommandError, SessionScope, SheetTarget,
    clipboard::{
        MAX_BYTES,
        blocks::{BlockJob, BlockSource, FILE_EXTENSION, PreparedBlock},
    },
    schematic::Point,
    selection::Selection,
};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::BTreeSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
};

#[cfg(target_arch = "wasm32")]
mod browser;

/// Whether Save as Block… captures the active selection or the full addressed sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CaptureScope {
    Selection,
    Sheet,
}

/// Snapshot-bound Save as Block… dialog draft.
#[derive(Debug)]
pub(crate) struct SaveDraft {
    pub(crate) source: ViewInput,
    pub(crate) authority: BlockSource,
    pub(crate) sheet: SheetTarget,
    pub(crate) sheet_name: String,
    pub(crate) items: Selection,
    pub(crate) objects: BTreeSet<String>,
    pub(crate) scope: CaptureScope,
    pub(crate) can_capture_selection: bool,
    pub(crate) name: String,
    pub(crate) pending_job: Option<u64>,
    pub(crate) error: Option<String>,
    pub(crate) focused: bool,
}

impl SaveDraft {
    /// Named cancel control handle reported by `editor.inspect` as this dialog's dismiss target.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("save_block:{}:{}:cancel", self.source.view().0, self.sheet.id())
    }
}

/// Summary counts returned by `schematic.insert_block` with `dry_run: true`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub(crate) struct BlockCounts {
    #[serde(default)]
    pub(crate) symbols: usize,
    #[serde(default)]
    pub(crate) wires: usize,
    #[serde(default)]
    pub(crate) junctions: usize,
    #[serde(default)]
    pub(crate) net_labels: usize,
    #[serde(default)]
    pub(crate) ports: usize,
    #[serde(default)]
    pub(crate) sheets: usize,
    #[serde(default)]
    pub(crate) texts: usize,
}

/// One net label preview row produced by `schematic.insert_block` dry run.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub(crate) struct PreviewLabel {
    pub(crate) sheet: String,
    pub(crate) name: String,
    pub(crate) style: String,
}

/// One hierarchical port preview row produced by `schematic.insert_block` dry run.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub(crate) struct PreviewPort {
    pub(crate) sheet: String,
    pub(crate) name: String,
    pub(crate) direction: String,
}

/// One free-text note preview row produced by `schematic.insert_block` dry run.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub(crate) struct PreviewText {
    pub(crate) sheet: String,
    pub(crate) text: String,
}

/// Engine-computed preview of inserting a `.pcblock` document into the addressed sheet.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub(crate) struct BlockPreview {
    pub(crate) name: String,
    pub(crate) revision: u32,
    #[serde(default)]
    pub(crate) counts: BlockCounts,
    #[serde(default)]
    pub(crate) references: Vec<String>,
    #[serde(default)]
    pub(crate) labels: Vec<PreviewLabel>,
    #[serde(default)]
    pub(crate) ports: Vec<PreviewPort>,
    #[serde(default)]
    pub(crate) sheets: Vec<String>,
    #[serde(default)]
    pub(crate) texts: Vec<PreviewText>,
}

/// Snapshot-bound Insert Block… preview and placement dialog draft.
#[derive(Debug)]
pub(crate) struct InsertDraft {
    pub(crate) source: ViewInput,
    pub(crate) authority: BlockSource,
    pub(crate) sheet: SheetTarget,
    pub(crate) sheet_name: String,
    pub(crate) text: String,
    pub(crate) x: String,
    pub(crate) y: String,
    pub(crate) units: Unit,
    pub(crate) preview: Result<BlockPreview, String>,
    preview_page: usize,
    pub(crate) preview_target: Option<(i64, i64)>,
    pub(super) cursor: Option<pcbcraft_engine::clipboard::SchematicPastePreview>,
    pub(crate) preview_job: Option<u64>,
    pub(crate) insert_job: Option<u64>,
    pub(crate) error: Option<String>,
    pub(crate) focused: bool,
}

impl InsertDraft {
    /// Parse editable X and Y fields in the dialog's unit into nanometer coordinates.
    pub(super) fn parsed_point(&self) -> Result<Point, String> {
        let x_nm = parse_length(&self.x, self.units).map_err(|_| "Enter a valid X coordinate.".to_owned())?;
        let y_nm = parse_length(&self.y, self.units).map_err(|_| "Enter a valid Y coordinate.".to_owned())?;
        Ok(Point { x_nm, y_nm })
    }

    /// Whether a ready preview and valid coordinates allow committing the block insertion.
    fn can_insert(&self) -> bool {
        self.preview.is_ok()
            && self.parsed_point().is_ok_and(|p| self.preview_target == Some((p.x_nm, p.y_nm)))
            && self.preview_job.is_none()
            && self.insert_job.is_none()
    }

    /// Named cancel control handle reported by `editor.inspect` as this dialog's dismiss target.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("insert_block:{}:{}:cancel", self.source.view().0, self.sheet.id())
    }
}

/// Result of one background `.pcblock` save or open request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Saved(String),
    #[cfg(target_arch = "wasm32")]
    DownloadRequested,
    Loaded {
        text: String,
    },
    Cancelled,
}

#[derive(Clone, Debug)]
enum PendingKind {
    Save,
    Open { source: ViewInput, authority: BlockSource, sheet: SheetTarget, at: Option<Point> },
}

struct PendingTransfer {
    kind: PendingKind,
    rx: Receiver<Result<Outcome, String>>,
}

/// Cooperative cancellation guard that stops an abandoned off-thread `BlockJob` on drop.
struct CancelJobOnDrop(Arc<AtomicBool>);

impl Drop for CancelJobOnDrop {
    /// Signal cooperative cancellation so superseded previews or dismissed dialogs stop promptly.
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

struct InsertCommit {
    view: ViewId,
    sheet: SheetTarget,
    sheet_name: String,
    block_name: String,
    before: Selection,
    before_blocks: BTreeSet<u64>,
}

enum PendingJobKind {
    Search { name: Option<String> },
    SaveCapture { name: String },
    InsertPreview,
    InsertCommit(Box<InsertCommit>),
}

struct PendingBlockJob {
    generation: u64,
    kind: PendingJobKind,
    _cancel: CancelJobOnDrop,
    #[cfg(target_arch = "wasm32")]
    _worker: browser::Worker,
    rx: Receiver<Result<Option<PreparedBlock>, CommandError>>,
}

/// One in-flight `.pcblock` file picker, atomic save worker, or off-thread `BlockJob`.
#[derive(Default)]
pub(crate) struct Files {
    pending: Option<PendingTransfer>,
    job: Option<PendingBlockJob>,
    next_generation: u64,
    #[cfg(test)]
    pub(crate) captured_save: Option<(String, Vec<u8>)>,
    #[cfg(test)]
    save_tx: Option<mpsc::SyncSender<Result<Outcome, String>>>,
    #[cfg(test)]
    open_tx: Option<mpsc::SyncSender<Result<Outcome, String>>>,
}

impl std::fmt::Debug for Files {
    /// Summarize reusable-block worker state without dumping channels or payloads.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReusableBlockFiles").field("transfer_busy", &self.pending.is_some()).field("job_busy", &self.job.is_some()).finish()
    }
}

impl Files {
    /// Whether a `.pcblock` file worker or off-thread block preparation job is currently active.
    pub(crate) fn busy(&self) -> bool {
        self.pending.is_some() || self.job.is_some()
    }

    /// Only associate search with the job it actually started, never a dialog preview.
    pub(super) fn search_generation(&self) -> Option<u64> {
        self.job.as_ref().filter(|job| matches!(job.kind, PendingJobKind::Search { .. })).map(|job| job.generation)
    }

    /// Whether a GUI dialog has a running or ready off-thread `BlockJob`.
    pub(crate) fn job_busy(&self) -> bool {
        self.job.is_some()
    }

    /// Cooperatively cancel and drop any in-flight GUI `BlockJob`.
    pub(crate) fn cancel_job(&mut self) {
        self.job = None;
    }

    /// Spawn one off-thread `BlockJob` (superseding and cooperatively cancelling any prior job).
    fn start_job(&mut self, ctx: &Context, kind: PendingJobKind, job: BlockJob) -> Result<u64, String> {
        self.job = None;
        self.next_generation = self.next_generation.wrapping_add(1).max(1);
        let generation = self.next_generation;
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::sync_channel(1);
        #[cfg(not(target_arch = "wasm32"))]
        {
            let worker_cancel = Arc::clone(&cancel);
            let worker_ctx = ctx.clone();
            std::thread::Builder::new()
                .name("reusable-block-job".into())
                .spawn(move || {
                    let outcome = job.run_cancellable(&worker_cancel);
                    let _ = tx.try_send(outcome);
                    worker_ctx.request_repaint_of(egui::ViewportId::ROOT);
                    worker_ctx.request_repaint();
                })
                .map_err(|error| format!("Could not start reusable block worker: {error}"))?;
        }
        #[cfg(target_arch = "wasm32")]
        let worker = browser::Worker::start(ctx.clone(), job, cancel.clone(), tx);
        self.job = Some(PendingBlockJob {
            generation,
            kind,
            _cancel: CancelJobOnDrop(cancel),
            #[cfg(target_arch = "wasm32")]
            _worker: worker,
            rx,
        });
        ctx.request_repaint_of(egui::ViewportId::ROOT);
        ctx.request_repaint();
        Ok(generation)
    }

    /// Poll an in-flight GUI `BlockJob`, requesting bounded repaints while the worker is running.
    fn poll_job(&mut self, ctx: &Context) -> Option<(u64, PendingJobKind, Result<Option<PreparedBlock>, CommandError>)> {
        let result = match self.job.as_ref()?.rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(8));
                return None;
            }
            Err(mpsc::TryRecvError::Disconnected) => Err(CommandError::Unavailable("The reusable block worker stopped unexpectedly.".into())),
        };
        let finished = self.job.take()?;
        Some((finished.generation, finished.kind, result))
    }

    /// Start saving serialized `.pcblock` bytes through a background OS dialog / atomic rename
    /// (or browser download on wasm).
    pub(crate) fn start_save(&mut self, ctx: &Context, file_name: String, bytes: Vec<u8>) -> Result<(), String> {
        if self.busy() {
            return Err("Finish the current block file operation first.".into());
        }
        let (tx, rx) = mpsc::sync_channel(1);
        #[cfg(test)]
        {
            self.captured_save = Some((file_name, bytes));
            self.save_tx = Some(tx);
            self.pending = Some(PendingTransfer { kind: PendingKind::Save, rx });
            ctx.request_repaint();
            Ok(())
        }
        #[cfg(all(not(target_arch = "wasm32"), not(test)))]
        {
            let picker = crate::native_picker::NativePicker::start(ctx);
            std::thread::Builder::new()
                .name("reusable-block-save".into())
                .spawn(move || {
                    let result = native_save_dialog(&file_name, &bytes);
                    let _ = tx.send(result);
                    drop(picker);
                })
                .map_err(|error| format!("Could not start reusable block save worker: {error}"))?;
            self.pending = Some(PendingTransfer { kind: PendingKind::Save, rx });
            ctx.request_repaint_of(egui::ViewportId::ROOT);
            ctx.request_repaint();
            Ok(())
        }
        #[cfg(all(target_arch = "wasm32", not(test)))]
        {
            let outcome = wasm_download(&file_name, &bytes);
            let _ = tx.send(outcome);
            self.pending = Some(PendingTransfer { kind: PendingKind::Save, rx });
            ctx.request_repaint_of(egui::ViewportId::ROOT);
            ctx.request_repaint();
            Ok(())
        }
    }

    /// Start picking and reading a bounded `.pcblock` file off the editor thread.
    pub(crate) fn start_open(
        &mut self,
        ctx: &Context,
        source: ViewInput,
        authority: BlockSource,
        sheet: SheetTarget,
        at: Option<Point>,
    ) -> Result<(), String> {
        if self.busy() {
            return Err("Finish the current block file operation first.".into());
        }
        let (tx, rx) = mpsc::sync_channel(1);
        #[cfg(test)]
        {
            self.open_tx = Some(tx);
            self.pending = Some(PendingTransfer { kind: PendingKind::Open { source, authority, sheet, at }, rx });
            ctx.request_repaint();
            Ok(())
        }
        #[cfg(all(not(target_arch = "wasm32"), not(test)))]
        {
            let picker = crate::native_picker::NativePicker::start(ctx);
            std::thread::Builder::new()
                .name("reusable-block-open".into())
                .spawn(move || {
                    let result = native_open_dialog();
                    let _ = tx.send(result);
                    drop(picker);
                })
                .map_err(|error| format!("Could not start reusable block open worker: {error}"))?;
            self.pending = Some(PendingTransfer { kind: PendingKind::Open { source, authority, sheet, at }, rx });
            ctx.request_repaint_of(egui::ViewportId::ROOT);
            ctx.request_repaint();
            Ok(())
        }
        #[cfg(all(target_arch = "wasm32", not(test)))]
        {
            let worker_ctx = ctx.clone();
            let picker = wasm_request_pick(MAX_BYTES as u32);
            wasm_bindgen_futures::spawn_local(async move {
                let result = wasm_pick_block(picker).await;
                let _ = tx.send(result);
                worker_ctx.request_repaint_of(egui::ViewportId::ROOT);
                worker_ctx.request_repaint();
            });
            self.pending = Some(PendingTransfer { kind: PendingKind::Open { source, authority, sheet, at }, rx });
            ctx.request_repaint_of(egui::ViewportId::ROOT);
            ctx.request_repaint();
            Ok(())
        }
    }

    /// Resolve a waiting test save transfer with `result`.
    #[cfg(test)]
    pub(crate) fn complete_save_for_test(&mut self, result: Result<Outcome, String>) -> Result<(), String> {
        let tx = self.save_tx.take().ok_or_else(|| "No captured block save is waiting.".to_owned())?;
        tx.send(result).map_err(|_| "Block save receiver dropped.".to_owned())
    }

    /// Resolve a waiting test open transfer with `result`.
    #[cfg(test)]
    pub(crate) fn complete_open_for_test(&mut self, result: Result<Outcome, String>) -> Result<(), String> {
        let tx = self.open_tx.take().ok_or_else(|| "No captured block open is waiting.".to_owned())?;
        tx.send(result).map_err(|_| "Block open receiver dropped.".to_owned())
    }

    /// Poll a background OS/browser `.pcblock` save or open transfer.
    fn poll(&mut self) -> Option<(PendingKind, Result<Outcome, String>)> {
        let result = match self.pending.as_ref()?.rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => Err("The block file worker stopped unexpectedly.".into()),
        };
        let transfer = self.pending.take()?;
        Some((transfer.kind, result))
    }
}

/// Suggested `.pcblock` filename derived from the block's human name.
pub(crate) fn suggested_file_name(name: &str) -> String {
    let mut stem = String::new();
    let mut last_dash = false;
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            stem.push(ch);
            last_dash = false;
        } else if !stem.is_empty() && !last_dash {
            stem.push('-');
            last_dash = true;
        }
    }
    let stem = stem.trim_matches('-');
    let stem = if stem.is_empty() { "reusable-block" } else { stem };
    format!("{stem}.{FILE_EXTENSION}")
}

/// Run the desktop save-file dialog on a background thread and persist the `.pcblock` atomically.
#[cfg(all(not(target_arch = "wasm32"), not(test)))]
fn native_save_dialog(file_name: &str, bytes: &[u8]) -> Result<Outcome, String> {
    let Some(path) = rfd::FileDialog::new()
        .set_title("Save reusable block")
        .set_file_name(file_name)
        .add_filter("PCBCraft reusable block", &[FILE_EXTENSION])
        .save_file()
    else {
        return Ok(Outcome::Cancelled);
    };
    write_block_file(&path, bytes)?;
    let label = path.file_name().and_then(|name| name.to_str()).unwrap_or(file_name);
    Ok(Outcome::Saved(format!("Saved block {label}")))
}

/// Run the desktop open-file dialog on a background thread and read a bounded `.pcblock` file.
#[cfg(all(not(target_arch = "wasm32"), not(test)))]
fn native_open_dialog() -> Result<Outcome, String> {
    let Some(path) = rfd::FileDialog::new().set_title("Insert reusable block").add_filter("PCBCraft reusable block", &[FILE_EXTENSION]).pick_file()
    else {
        return Ok(Outcome::Cancelled);
    };
    let text = read_block_file(&path)?;
    Ok(Outcome::Loaded { text })
}

/// Publish a new `.pcblock` without replacing a pathname that may have changed since
/// the picker returned. As with setup profiles, the final publish itself refuses collisions.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn write_block_file(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    if bytes.len() > MAX_BYTES {
        return Err(format!("Block file exceeds the {} MiB limit.", MAX_BYTES / (1024 * 1024)));
    }
    let parent = path.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or_else(|| std::path::Path::new("."));
    let mut staged = tempfile::NamedTempFile::new_in(parent).map_err(|error| format!("Could not create staging file for block: {error}"))?;
    staged.write_all(bytes).map_err(|error| format!("Could not write block file: {error}"))?;
    staged.as_file().sync_all().map_err(|error| format!("Could not flush block file: {error}"))?;
    staged.persist_noclobber(path).map_err(|error| format!("Choose a new regular file; the destination was not overwritten: {}", error.error))?;
    #[cfg(unix)]
    std::fs::File::open(parent).and_then(|dir| dir.sync_all()).map_err(|error| format!("Block saved, but syncing its directory failed: {error}"))?;
    Ok(())
}

/// Open without following the final symlink or blocking on a pipe. The descriptor,
/// not a prior pathname lookup, is the authority for type, size and content.
#[cfg(unix)]
fn open_block(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    use rustix::fs::{Mode, OFlags, open};
    Ok(open(path, OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK, Mode::empty())?.into())
}

/// Open the entry itself on Windows; reject junctions and other reparse points as well.
#[cfg(windows)]
fn open_block(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    let file = std::fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(path)?;
    if file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(std::io::Error::other("reparse point"));
    }
    Ok(file)
}

/// Do not fall back to following the selected path on unsupported desktop targets.
#[cfg(not(any(unix, windows, target_arch = "wasm32")))]
fn open_block(_: &std::path::Path) -> std::io::Result<std::fs::File> {
    Err(std::io::Error::other("no no-follow file support"))
}

/// Read a bounded regular `.pcblock` UTF-8 file, refusing symlinks, directories and oversized files.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn read_block_file(path: &std::path::Path) -> Result<String, String> {
    use std::io::Read;
    let file = open_block(path).map_err(|error| format!("Could not open block as a regular file: {error}"))?;
    let meta = file.metadata().map_err(|error| format!("Could not inspect block file: {error}"))?;
    if !meta.file_type().is_file() {
        return Err("Block file must be a regular file.".into());
    }
    if meta.len() > MAX_BYTES as u64 {
        return Err(format!("Block file exceeds the {} MiB limit.", MAX_BYTES / (1024 * 1024)));
    }
    let mut bytes = Vec::with_capacity((meta.len() as usize).min(MAX_BYTES));
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes).map_err(|error| format!("Could not read block file: {error}"))?;
    decode_block_text(bytes)
}

/// Decode the original file bytes on both platforms. Browser File.text() would silently
/// replace malformed UTF-8 inside native documents before the engine can validate them.
fn decode_block_text(bytes: Vec<u8>) -> Result<String, String> {
    if bytes.len() > MAX_BYTES {
        return Err(format!("Block file exceeds the {} MiB limit.", MAX_BYTES / (1024 * 1024)));
    }
    String::from_utf8(bytes).map_err(|_| "Block file is not valid UTF-8 text.".to_owned())
}

#[cfg(all(target_arch = "wasm32", not(test)))]
use wasm_bindgen::prelude::*;

#[cfg(all(target_arch = "wasm32", not(test)))]
#[wasm_bindgen(inline_js = "
export function downloadReusableBlock(bytes, name) {
    const url = URL.createObjectURL(new Blob([bytes], { type: 'application/json' }));
    let a;
    let requested = false;
    try {
        a = document.createElement('a');
        a.href = url;
        a.download = name;
        document.body.appendChild(a);
        a.click();
        requested = true;
    } finally {
        try { a?.remove(); } finally {
            if (requested) { setTimeout(() => URL.revokeObjectURL(url), 30000); }
            else { URL.revokeObjectURL(url); }
        }
    }
}
export function pickReusableBlock(maxBytes) {
    return new Promise((resolve, reject) => {
        const input = document.createElement('input');
        input.type = 'file';
        input.accept = '.pcblock,application/json';
        let settled = false;
        const finish = (fn, value) => { if (!settled) { settled = true; input.remove(); fn(value); } };
        input.addEventListener('cancel', () => finish(resolve, null), { once: true });
        input.addEventListener('change', async () => {
            const file = input.files?.[0];
            if (!file) { finish(resolve, null); return; }
            if (file.size > maxBytes) { finish(reject, 'Block file exceeds the 8 MiB limit.'); return; }
            try { finish(resolve, await file.arrayBuffer()); }
            catch (e) { finish(reject, String(e)); }
        }, { once: true });
        input.click();
    });
}
")]
extern "C" {
    #[wasm_bindgen(catch, js_name = downloadReusableBlock)]
    fn wasm_request_download(bytes: &[u8], name: &str) -> Result<(), JsValue>;
    #[wasm_bindgen(js_name = pickReusableBlock)]
    fn wasm_request_pick(max_bytes: u32) -> js_sys::Promise;
}

/// Request a browser download for serialized `.pcblock` bytes on wasm targets.
#[cfg(all(target_arch = "wasm32", not(test)))]
fn wasm_download(name: &str, bytes: &[u8]) -> Result<Outcome, String> {
    wasm_request_download(bytes, name).map(|()| Outcome::DownloadRequested).map_err(|error| format!("Could not start block download: {error:?}"))
}

/// Read a user-picked bounded `.pcblock` text file through the browser file input on wasm targets.
#[cfg(all(target_arch = "wasm32", not(test)))]
async fn wasm_pick_block(picker: js_sys::Promise) -> Result<Outcome, String> {
    let value = wasm_bindgen_futures::JsFuture::from(picker).await.map_err(|error| error.as_string().unwrap_or_else(|| format!("{error:?}")))?;
    if value.is_null() || value.is_undefined() {
        return Ok(Outcome::Cancelled);
    }
    let bytes = js_sys::Uint8Array::new(&value);
    if bytes.length() as usize > MAX_BYTES {
        return Err(format!("Block file exceeds the {} MiB limit.", MAX_BYTES / (1024 * 1024)));
    }
    let text = decode_block_text(bytes.to_vec())?;
    Ok(Outcome::Loaded { text })
}

impl PcbApp {
    /// Dismissing a capture before it reaches the save picker cancels the same queued Quit
    /// as dismissing the picker. Insertion and preview jobs do not own an export.
    pub(super) fn cancel_block_preparation(&mut self) {
        let kind = self.reusable_block_files.job.as_ref().map(|job| &job.kind);
        if matches!(kind, Some(PendingJobKind::Search { name: Some(_) } | PendingJobKind::SaveCapture { .. })) {
            self.stop_block_quit();
        }
        self.reusable_block_files.cancel_job();
    }

    /// A failed export (including a directory-sync failure) must remain visible even
    /// for a clean source project. A later explicit quit starts a fresh decision.
    fn stop_block_quit(&mut self) {
        use crate::unsaved::{Then, Waiting};
        if matches!(self.waiting, Some(Waiting::ToDecide(Then::Close))) {
            self.waiting = None;
            self.file_notice = None;
        }
    }

    /// After search has filled in revision and sheet defaults, retain the exact request
    /// for preparation. A dry run opens the normal editable preview rather than committing.
    pub(super) fn start_searched_block(&mut self, ctx: &Context, id: &str, params: &serde_json::Value) -> Result<(), String> {
        use pcbcraft_engine::clipboard::blocks::CAPTURE;
        let (job, name) = if id == CAPTURE {
            let job = self.session.prepare_capture_block(params).map_err(|e| e.to_string())?;
            (job, Some(params["name"].as_str().unwrap_or_default().to_owned()))
        } else {
            let job = self.session.prepare_insert_block(params).map_err(|e| e.to_string())?;
            if params["dry_run"] == true {
                let source = self.views.active.control_input(&self.session).ok_or("No active editor.")?;
                let project = self.session.project().ok_or("No open project.")?;
                let sheet = project.resolve_sheet(params["sheet"].as_str()).map_err(|e| e.to_string())?;
                let at = Point { x_nm: params["x_nm"].as_i64().unwrap_or_default(), y_nm: params["y_nm"].as_i64().unwrap_or_default() };
                let text = params["text"].as_str().ok_or("Missing block text.")?.to_owned();
                self.open_insert_block_dialog(ctx, source, job.source().clone(), sheet, Some(at), text);
                return Ok(());
            }
            (job, None)
        };
        self.reusable_block_files.start_job(ctx, PendingJobKind::Search { name }, job)?;
        Ok(())
    }

    /// Whether any reusable-block file operation or off-thread GUI preparation job is active.
    pub(crate) fn reusable_block_busy(&self) -> bool {
        self.reusable_block_files.busy()
    }

    /// Only an active dialog owning this preparation may accept automated dismissal. Pickers
    /// and command search have no such target, even if an older dialog was just painted.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn block_cancel_target(&self) -> Option<(u64, String)> {
        if self.reusable_block_files.pending.is_some() {
            return None;
        }
        let job = self.reusable_block_files.job.as_ref()?;
        let generation = Some(job.generation);
        let target = match (&self.dialog, &job.kind) {
            (Dialog::SaveBlock(draft), PendingJobKind::SaveCapture { .. }) if draft.pending_job == generation => draft.dismiss_target(),
            (Dialog::InsertBlock(draft), PendingJobKind::InsertPreview) if draft.preview_job == generation => draft.dismiss_target(),
            (Dialog::InsertBlock(draft), PendingJobKind::InsertCommit(_)) if draft.insert_job == generation => draft.dismiss_target(),
            _ => return None,
        };
        Some((job.generation, target))
    }

    /// Availability `(can_save_block, can_insert_block)` shared by ribbon, Browser, canvas and
    /// hierarchy menus so UI controls never advertise actions that session or file gates refuse.
    pub(crate) fn block_menu_availability(&self) -> (bool, bool) {
        let can_save = self.session.project().is_some()
            && !self.reusable_block_busy()
            && !self.files.busy()
            && !self.project_action_pending()
            && matches!(self.dialog, Dialog::None);
        let can_insert = can_save && self.session.scope() == SessionScope::Edit;
        (can_save, can_insert)
    }

    /// Return a user-facing refusal reason when another modal or file job holds the editor.
    fn reusable_block_blocked(&self) -> Option<&'static str> {
        if self.reusable_block_busy() {
            return Some("Finish the current block file operation first.");
        }
        if self.files.busy() || self.project_action_pending() || !matches!(self.dialog, Dialog::None) {
            return Some("Finish the current dialog or file operation first.");
        }
        None
    }

    /// Ribbon and blank-canvas capture need a selection, unlike addressed Browser saves.
    pub(crate) fn can_save_block_selection(&self) -> bool {
        let view = &self.views.active.schematic;
        self.block_menu_availability().0 && has_block_selection(&view.selection, view.selected_hierarchy)
    }

    /// Open Save as Block… for the active selection and focus the main host.
    pub(super) fn begin_save_block_active(&mut self, ctx: &Context) {
        if let Some(reason) = self.reusable_block_blocked() {
            self.message = Some(reason.into());
            return;
        }
        let Some(source) = self.views.active.input(&self.session) else {
            self.message = Some("No schematic sheet is open.".into());
            return;
        };
        let Some(authority) = self.session.block_source_current() else {
            self.message = Some("No schematic sheet is open.".into());
            return;
        };
        let Some(project) = self.views.active.snapshot(&self.session) else {
            self.message = Some("No schematic sheet is open.".into());
            return;
        };
        let sheet = project.sheet_target();
        let sheet_name = project.sheet_name().to_owned();
        let items = self.views.active.schematic.selection.clone();
        // A sheet pin is its child sheet's label, so like Copy it contributes no object here.
        let objects: BTreeSet<String> = self
            .views
            .active
            .schematic
            .selected_hierarchy
            .filter(|(kind, _)| *kind != crate::hierarchy::Kind::SheetPin)
            .map(|(kind, id)| kind.object_id(id))
            .into_iter()
            .collect();
        if items.is_empty() && objects.is_empty() {
            self.message = Some("Select schematic objects or use Save Sheet as Block… in the Project Browser.".into());
            return;
        }
        let name = format!("{sheet_name} block");
        self.dialog = Dialog::SaveBlock(Box::new(SaveDraft {
            source,
            authority,
            sheet,
            sheet_name,
            items,
            objects,
            scope: CaptureScope::Selection,
            can_capture_selection: true,
            name,
            pending_job: None,
            error: None,
            focused: false,
        }));
        ctx.send_viewport_cmd_to(crate::editor_windows::viewport(self.views.main), egui::ViewportCommand::Focus);
    }

    /// Open Save as Block… addressed to a right-clicked hierarchy object (sheet symbol or port)
    /// and focus the main host where project dialogs render.
    pub(super) fn begin_save_block_hierarchy(&mut self, ctx: &Context, kind: crate::hierarchy::Kind, id: u64) {
        if let Some(reason) = self.reusable_block_blocked() {
            self.message = Some(reason.into());
            return;
        }
        let Some(source) = self.views.active.input(&self.session) else {
            self.message = Some("No schematic sheet is open.".into());
            return;
        };
        let Some(authority) = self.session.block_source_current() else {
            self.message = Some("No schematic sheet is open.".into());
            return;
        };
        let Some(project) = self.views.active.snapshot(&self.session) else {
            self.message = Some("No schematic sheet is open.".into());
            return;
        };
        let sheet = project.sheet_target();
        let sheet_name = project.sheet_name().to_owned();
        let objects: BTreeSet<String> = [kind.object_id(id)].into();
        let default_name = match kind {
            crate::hierarchy::Kind::Sheet => project
                .sheet_symbols()
                .iter()
                .find(|block| block.id == id)
                .and_then(|block| project.sheets().find(|s| s.target.id() == block.child))
                .map(|s| s.name.to_owned())
                .unwrap_or_else(|| format!("{sheet_name} block")),
            crate::hierarchy::Kind::Label => project
                .hierarchical_labels()
                .iter()
                .find(|label| label.id == id)
                .map(|label| format!("{} block", label.name))
                .unwrap_or_else(|| format!("{sheet_name} block")),
            // A sheet pin is its child sheet's label; its menu offers no block capture.
            crate::hierarchy::Kind::SheetPin => return,
        };
        self.dialog = Dialog::SaveBlock(Box::new(SaveDraft {
            source,
            authority,
            sheet,
            sheet_name,
            items: Selection::default(),
            objects,
            scope: CaptureScope::Selection,
            can_capture_selection: true,
            name: default_name,
            pending_job: None,
            error: None,
            focused: false,
        }));
        ctx.send_viewport_cmd_to(crate::editor_windows::viewport(self.views.main), egui::ViewportCommand::Focus);
    }

    /// Open Save as Block… for an explicitly addressed sheet from the Project Browser and focus
    /// the main host.
    pub(super) fn begin_save_block_for_sheet(&mut self, ctx: &Context, view: ViewId, sheet: SheetTarget) {
        if let Some(reason) = self.reusable_block_blocked() {
            self.message = Some(reason.into());
            return;
        }
        let Some(source) = self.views.view(view).and_then(|v| v.control_input(&self.session)) else {
            return;
        };
        let Some(authority) = self.session.block_source_current() else {
            self.message = Some("Sheet is no longer available.".into());
            return;
        };
        let Some(project) = self.session.project().and_then(|p| p.for_sheet(sheet)) else {
            self.message = Some("Sheet is no longer available.".into());
            return;
        };
        let sheet_name = project.sheet_name().to_owned();
        self.dialog = Dialog::SaveBlock(Box::new(SaveDraft {
            source,
            authority,
            sheet,
            sheet_name: sheet_name.clone(),
            items: Selection::default(),
            objects: BTreeSet::new(),
            scope: CaptureScope::Sheet,
            can_capture_selection: false,
            name: sheet_name,
            pending_job: None,
            error: None,
            focused: false,
        }));
        ctx.send_viewport_cmd_to(crate::editor_windows::viewport(self.views.main), egui::ViewportCommand::Focus);
    }

    /// Start Insert Block… for the active schematic sheet at an optional canvas position.
    pub(super) fn begin_insert_block_active(&mut self, ctx: &Context, at: Option<Point>) {
        if self.session.scope() == SessionScope::ReadOnly {
            self.message = Some("This project is read-only.".into());
            return;
        }
        if let Some(reason) = self.reusable_block_blocked() {
            self.message = Some(reason.into());
            return;
        }
        let Some(source) = self.views.active.input(&self.session) else {
            self.message = Some("No schematic sheet is open.".into());
            return;
        };
        let Some(authority) = self.session.block_source_current() else {
            self.message = Some("No schematic sheet is open.".into());
            return;
        };
        let Some(project) = self.views.active.snapshot(&self.session) else {
            self.message = Some("No schematic sheet is open.".into());
            return;
        };
        let sheet = project.sheet_target();
        if let Err(error) = self.reusable_block_files.start_open(ctx, source, authority, sheet, at) {
            self.message = Some(error);
        }
    }

    /// Start Insert Block… for an explicitly addressed sheet from the Project Browser.
    pub(super) fn begin_insert_block_for_sheet(&mut self, ctx: &Context, view: ViewId, sheet: SheetTarget, at: Option<Point>) {
        if self.session.scope() == SessionScope::ReadOnly {
            self.message = Some("This project is read-only.".into());
            return;
        }
        if let Some(reason) = self.reusable_block_blocked() {
            self.message = Some(reason.into());
            return;
        }
        let Some(source) = self.views.view(view).and_then(|v| v.control_input(&self.session)) else {
            return;
        };
        let Some(authority) = self.session.block_source_current() else {
            self.message = Some("Sheet is no longer available.".into());
            return;
        };
        if self.session.project().and_then(|p| p.for_sheet(sheet)).is_none() {
            self.message = Some("Sheet is no longer available.".into());
            return;
        }
        if let Err(error) = self.reusable_block_files.start_open(ctx, source, authority, sheet, at) {
            self.message = Some(error);
        }
    }

    /// Poll background `.pcblock` file saves/picks independently of dialog input and preparation.
    pub(super) fn poll_reusable_block_files(&mut self, ctx: &Context) {
        let Some((kind, result)) = self.reusable_block_files.poll() else {
            return;
        };
        match (kind, result) {
            (PendingKind::Save, Ok(Outcome::Saved(notice))) => {
                self.message = None;
                self.file_notice = Some(notice);
            }
            #[cfg(target_arch = "wasm32")]
            (PendingKind::Save, Ok(Outcome::DownloadRequested)) => {
                self.message = None;
                self.file_notice = Some("Requested reusable block download; check your browser".into());
            }
            (PendingKind::Open { source, .. }, _) if self.views.owner(source.view()).is_none() => {}
            (PendingKind::Open { source, authority, sheet, at }, Ok(Outcome::Loaded { text })) => {
                self.open_insert_block_dialog(ctx, source, authority, sheet, at, text);
            }
            (PendingKind::Save, Err(error)) => {
                self.stop_block_quit();
                self.message = Some(error);
            }
            (PendingKind::Save, Ok(Outcome::Cancelled)) => self.stop_block_quit(),
            (_, Ok(Outcome::Cancelled)) => {}
            (_, Ok(_)) => {}
            (_, Err(error)) => {
                self.message = Some(error);
            }
        }
        self.repaint_editors(ctx);
    }

    /// Whether the current frame carries a physical Escape or pointer click/release that could
    /// dismiss an open block dialog before `poll_reusable_block_job` commits a ready result.
    fn pending_physical_block_cancel(&self, ctx: &Context) -> bool {
        let Some(job) = self.reusable_block_files.job.as_ref() else {
            return false;
        };
        let generation = Some(job.generation);
        let owns_dialog = match (&self.dialog, &job.kind) {
            (Dialog::SaveBlock(draft), PendingJobKind::SaveCapture { .. }) => draft.pending_job == generation,
            (Dialog::InsertBlock(draft), PendingJobKind::InsertPreview) => draft.preview_job == generation,
            (Dialog::InsertBlock(draft), PendingJobKind::InsertCommit(_)) => draft.insert_job == generation,
            (Dialog::CommandSearch(search), PendingJobKind::Search { .. }) => search.block_generation == generation,
            _ => false,
        };
        owns_dialog && ctx.input(|input| input.key_pressed(Key::Escape) || input.pointer.primary_released() || input.pointer.any_click())
    }

    /// Poll off-thread GUI block jobs during a root-only logic tick. Preserves missing-owner
    /// cleanup and non-mutating background progress, while leaving detached insertions pending
    /// until their owning viewport can process Escape or Cancel.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn poll_reusable_block_job_logic_only(&mut self, ctx: &Context) {
        if self.cleanup_orphaned_block_insert() {
            return;
        }
        let detached_insert = self.dialog_host() != crate::editor_layout::HostId::ROOT
            && self
                .reusable_block_files
                .job
                .as_ref()
                .is_some_and(|job| matches!(job.kind, PendingJobKind::InsertCommit(_) | PendingJobKind::Search { name: None }));
        if detached_insert {
            return;
        }
        self.poll_reusable_block_job(ctx);
    }

    /// Cancel an active insertion job whose originating view no longer exists.
    fn cleanup_orphaned_block_insert(&mut self) -> bool {
        if let Dialog::InsertBlock(draft) = &self.dialog
            && self.views.owner(draft.source.view()).is_none()
        {
            self.reusable_block_files.cancel_job();
            self.dialog = Dialog::None;
            return true;
        }
        false
    }

    /// Adopt completed off-thread GUI capture, preview, or insert-commit `BlockJob`s through
    /// `Session::commit_block`, rejecting stale snapshots and read-only changes before mutation.
    /// On painted passes the caller supplies the owning viewport's current input.
    pub(super) fn poll_reusable_block_job(&mut self, ctx: &Context) {
        // A view can disappear without a native close callback. Do not let the fallback main
        // host publish a result for an insertion whose original view no longer exists.
        if self.cleanup_orphaned_block_insert() {
            return;
        }
        // Polling precedes dialog paint. Let an admitted Cancel reach the button (including
        // its hover frame) before a ready insertion can commit or capture can open a picker.
        #[cfg(not(target_arch = "wasm32"))]
        if self.reusable_block_files.job.as_ref().is_some_and(|job| self.automation.cancelling_block(job.generation)) {
            ctx.request_repaint_after(std::time::Duration::from_millis(8));
            return;
        }
        if self.pending_physical_block_cancel(ctx) {
            ctx.request_repaint();
            return;
        }
        let Some((generation, kind, result)) = self.reusable_block_files.poll_job(ctx) else {
            return;
        };
        match kind {
            PendingJobKind::Search { name } => {
                if let Dialog::CommandSearch(search) = &mut self.dialog
                    && search.block_generation == Some(generation)
                {
                    // Views can also disappear without the native window-close callback.
                    if search.view.and_then(|view| self.views.owner(view)).is_none() {
                        self.dialog = Dialog::None;
                        self.stop_block_quit();
                        return;
                    }
                    search.block_generation = None;
                    let result = result.map_err(|e| e.to_string()).and_then(|prepared| {
                        let prepared = prepared.ok_or("Block operation canceled.")?;
                        let value = self.session.commit_block(prepared, false).map_err(|e| e.to_string())?;
                        if let Some(name) = name {
                            let text = value["block"].as_str().ok_or("Capture returned no block text.")?;
                            self.reusable_block_files.start_save(ctx, suggested_file_name(&name), text.as_bytes().to_vec())?;
                        } else {
                            self.views.sync(&self.session);
                            self.file_notice = Some("Inserted reusable block".into());
                        }
                        Ok::<_, String>(())
                    });
                    if let Err(reason) = result {
                        search.block_error(reason);
                        self.stop_block_quit();
                    } else if !search.keep_after_block {
                        self.dialog = Dialog::None;
                    }
                }
            }
            PendingJobKind::SaveCapture { name } => {
                let mut close_dialog = false;
                if let Dialog::SaveBlock(draft) = &mut self.dialog
                    && draft.pending_job == Some(generation)
                {
                    draft.pending_job = None;
                    if !draft.authority.is_current(&self.session) {
                        draft.error = Some("The schematic changed; reopen Save as Block… to capture the latest version.".into());
                    } else {
                        match result.and_then(|prepared| {
                            let prepared = prepared.ok_or_else(|| CommandError::Unavailable("Reusable block capture canceled.".into()))?;
                            self.session.commit_block(prepared, false)
                        }) {
                            Ok(value) => match value["block"].as_str() {
                                Some(block_text) => {
                                    let file_name = suggested_file_name(&name);
                                    if let Err(error) = self.reusable_block_files.start_save(ctx, file_name, block_text.as_bytes().to_vec()) {
                                        draft.error = Some(error);
                                    } else {
                                        self.message = None;
                                        close_dialog = true;
                                    }
                                }
                                None => {
                                    draft.error = Some("Engine returned a capture without block text.".into());
                                }
                            },
                            Err(error) => {
                                draft.error = Some(error.to_string());
                            }
                        }
                    }
                }
                if close_dialog {
                    self.dialog = Dialog::None;
                } else {
                    self.stop_block_quit();
                }
            }
            PendingJobKind::InsertPreview => {
                if let Dialog::InsertBlock(draft) = &mut self.dialog
                    && draft.preview_job == Some(generation)
                {
                    draft.preview_job = None;
                    if self.session.scope() == SessionScope::ReadOnly {
                        draft.preview = Err("This project is read-only.".into());
                        draft.preview_target = None;
                    } else if !draft.authority.is_current(&self.session) {
                        draft.preview = Err("The schematic changed; reopen Insert Block… to review the updated preview.".into());
                        draft.preview_target = None;
                    } else {
                        draft.preview = match result.and_then(|prepared| {
                            let prepared = prepared.ok_or_else(|| CommandError::Unavailable("Block preview canceled.".into()))?;
                            draft.cursor = prepared.cursor_preview();
                            self.session.commit_block(prepared, false)
                        }) {
                            Ok(value) => serde_json::from_value::<BlockPreview>(value["block_preview"].clone())
                                .map_err(|error| format!("Could not decode block preview: {error}")),
                            Err(error) => Err(error.to_string()),
                        };
                    }
                }
            }
            PendingJobKind::InsertCommit(commit) => {
                let InsertCommit { view, sheet, sheet_name, block_name, before, before_blocks } = *commit;
                let mut committed = false;
                if let Dialog::InsertBlock(draft) = &mut self.dialog
                    && draft.insert_job == Some(generation)
                {
                    draft.insert_job = None;
                    if self.session.scope() == SessionScope::ReadOnly {
                        draft.error = Some("This project is read-only.".into());
                    } else if !draft.authority.is_current(&self.session) {
                        draft.error = Some("The schematic changed; reopen Insert Block… to review the updated preview.".into());
                    } else {
                        match result.and_then(|prepared| {
                            let prepared = prepared.ok_or_else(|| CommandError::Unavailable("Block insertion canceled.".into()))?;
                            self.session.commit_block(prepared, false)
                        }) {
                            Ok(_) => {
                                committed = true;
                            }
                            Err(error) => {
                                draft.error = Some(error.to_string());
                            }
                        }
                    }
                }
                if committed {
                    self.dialog = Dialog::None;
                    self.views.sync(&self.session);
                    let previous = self.views.active.id();
                    if self.views.view(view).is_some() {
                        self.views.bind(view);
                        if self.views.active.snapshot(&self.session).is_some_and(|p| p.sheet_target() == sheet)
                            && let Some(after) = self.views.active.snapshot(&self.session)
                        {
                            let selected = Selection {
                                symbols: after.symbols().iter().map(|s| s.id()).filter(|id| !before.symbols.contains(id)).collect(),
                                wires: after.wires().iter().map(|w| w.id()).filter(|id| !before.wires.contains(id)).collect(),
                                net_labels: after.net_labels().iter().map(|l| l.object_id()).filter(|id| !before.net_labels.contains(id)).collect(),
                                texts: after.texts().iter().map(|t| t.object_id()).filter(|id| !before.texts.contains(id)).collect(),
                                graphics: after.graphics().iter().map(|g| g.object_id()).filter(|id| !before.graphics.contains(id)).collect(),
                                ..Default::default()
                            };
                            let new_block = after.sheet_symbols().iter().find(|s| !before_blocks.contains(&s.id)).map(|s| s.id);
                            let flat_empty = selected.is_empty();
                            self.select(selected);
                            if flat_empty {
                                self.views.active.schematic.selected_hierarchy = new_block.map(|id| (crate::hierarchy::Kind::Sheet, id));
                            }
                        }
                        if previous != view {
                            self.views.bind(previous);
                        }
                    }
                    self.message = None;
                    self.file_notice = Some(format!("Inserted block \"{block_name}\" into {sheet_name}"));
                }
            }
        }
        self.repaint_editors(ctx);
    }

    /// Validate authority and scope after an async `.pcblock` pick, open Insert Block…, and start
    /// its initial off-thread dry-run preview.
    fn open_insert_block_dialog(
        &mut self,
        ctx: &Context,
        source: ViewInput,
        authority: BlockSource,
        sheet: SheetTarget,
        at: Option<Point>,
        text: String,
    ) {
        if self.views.owner(source.view()).is_none() {
            return;
        }
        if self.session.scope() == SessionScope::ReadOnly {
            self.message = Some("This project is read-only.".into());
            return;
        }
        if !matches!(self.dialog, Dialog::None) || self.files.busy() || self.project_action_pending() {
            self.message = Some("Insert Block canceled because another dialog or file operation is active.".into());
            return;
        }
        if !authority.is_current(&self.session) {
            self.message = Some("The schematic changed while choosing a block; choose Insert Block… again.".into());
            return;
        }
        let Some(project) = self.session.project().and_then(|p| p.for_sheet(sheet)) else {
            self.message = Some("Target sheet is no longer available.".into());
            return;
        };
        let sheet_name = project.sheet_name().to_owned();
        let units = self.preferences.units;
        let point = at.unwrap_or(Point { x_nm: 0, y_nm: 0 });
        let mut draft = InsertDraft {
            source,
            authority,
            sheet,
            sheet_name,
            text,
            x: edit_label(point.x_nm, units),
            y: edit_label(point.y_nm, units),
            units,
            preview: Err("Preparing block preview…".into()),
            preview_page: 0,
            preview_target: None,
            cursor: None,
            preview_job: None,
            insert_job: None,
            error: None,
            focused: false,
        };
        self.refresh_block_preview(ctx, &mut draft);
        self.dialog = Dialog::InsertBlock(Box::new(draft));
        ctx.send_viewport_cmd_to(crate::editor_windows::viewport(self.dialog_host()), egui::ViewportCommand::Focus);
    }

    /// Schedule or supersede an off-thread dry-run preview `BlockJob` whenever X/Y changes while
    /// checking session scope and snapshot authority.
    fn refresh_block_preview(&mut self, ctx: &Context, draft: &mut InsertDraft) {
        if draft.insert_job.is_some() {
            return;
        }
        if self.session.scope() == SessionScope::ReadOnly {
            self.reusable_block_files.cancel_job();
            draft.preview = Err("This project is read-only.".into());
            draft.preview_target = None;
            draft.preview_job = None;
            return;
        }
        if !draft.authority.is_current(&self.session) {
            self.reusable_block_files.cancel_job();
            draft.preview = Err("The schematic changed; reopen Insert Block… to review the updated preview.".into());
            draft.preview_target = None;
            draft.preview_job = None;
            return;
        }
        let point = match draft.parsed_point() {
            Ok(point) => point,
            Err(error) => {
                self.reusable_block_files.cancel_job();
                draft.preview = Err(error);
                draft.preview_target = None;
                draft.preview_job = None;
                return;
            }
        };
        let target = (point.x_nm, point.y_nm);
        if draft.preview_target == Some(target) {
            return;
        }
        let params = json!({
            "sheet": draft.sheet.id(),
            "text": draft.text,
            "x_nm": point.x_nm,
            "y_nm": point.y_nm,
            "expected_revision": draft.authority.revision(),
            "dry_run": true,
        });
        match self.session.prepare_insert_block(&params) {
            Ok(job) => match self.reusable_block_files.start_job(ctx, PendingJobKind::InsertPreview, job) {
                Ok(generation) => {
                    draft.preview_target = Some(target);
                    draft.preview_job = Some(generation);
                    draft.preview = Err("Preparing block preview…".into());
                }
                Err(error) => {
                    draft.preview_target = Some(target);
                    draft.preview_job = None;
                    draft.preview = Err(error);
                }
            },
            Err(error) => {
                self.reusable_block_files.cancel_job();
                draft.preview_target = Some(target);
                draft.preview_job = None;
                draft.preview = Err(error.to_string());
            }
        }
    }

    /// Modal Save as Block… dialog: prepares capture off-thread via `BlockJob`, adopts it through
    /// `Session::commit_block` without altering revision/dirty/undo state, then saves `.pcblock`.
    pub(super) fn save_block_dialog(&mut self, ctx: &Context, mut draft: Box<SaveDraft>) {
        let scope = format!("save_block:{}:{}", draft.source.view().0, draft.sheet.id());
        let mut save = false;
        let mut cancel = false;
        let preparing = draft.pending_job.is_some();
        let dismissed = shell::dialog(ctx, "save_block", "Save as Block", |ui| {
            ui.set_min_width(360.0);
            ui.label(format!("Source sheet: {}", draft.sheet_name));
            ui.add_space(4.0);
            let field = properties::named_text(ui, "Block name", &mut draft.name, format!("{scope}:name"));
            if !draft.focused {
                field.request_focus();
                draft.focused = true;
            }
            let enter = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
            if draft.can_capture_selection {
                ui.add_space(4.0);
                settings::named_choice(
                    ui,
                    "Capture",
                    &mut draft.scope,
                    &[(CaptureScope::Selection, "selection", "Current selection"), (CaptureScope::Sheet, "sheet", "Whole sheet")],
                    &format!("{scope}:scope"),
                );
            } else {
                ui.weak("Captures the whole sheet and any child sheets referenced by it.");
            }
            if preparing {
                ui.add_space(4.0);
                ui.weak("Preparing reusable block…");
            }
            if let Some(error) = &draft.error {
                ui.add_space(4.0);
                ui.colored_label(pcbcraft_chrome::theme::Tokens::get().error, error);
            }
            ui.add_space(8.0);
            let can_save = !draft.name.trim().is_empty() && !self.reusable_block_busy();
            ui.horizontal(|ui| {
                if controls::named_button(ui, can_save, "Save Block…", format!("{scope}:ok")).clicked() || (enter && can_save) {
                    save = true;
                }
                if controls::named_button(ui, true, "Cancel", draft.dismiss_target()).clicked() {
                    cancel = true;
                }
            });
        });
        if dismissed || cancel {
            self.cancel_block_preparation();
            return;
        }
        if !save {
            self.dialog = Dialog::SaveBlock(draft);
            return;
        }
        if !draft.authority.is_current(&self.session) {
            draft.error = Some("The schematic changed; reopen Save as Block… to capture the latest version.".into());
            self.dialog = Dialog::SaveBlock(draft);
            return;
        }
        let name = draft.name.trim().to_owned();
        if name.is_empty() {
            draft.error = Some("Enter a block name.".into());
            self.dialog = Dialog::SaveBlock(draft);
            return;
        }
        let params = match draft.scope {
            CaptureScope::Selection if draft.can_capture_selection => {
                let mut map = serde_json::Map::new();
                map.insert("name".into(), json!(name));
                map.insert("sheet".into(), json!(draft.sheet.id()));
                map.insert("expected_revision".into(), json!(draft.authority.revision()));
                map.insert("items".into(), json!(draft.items));
                if !draft.objects.is_empty() {
                    map.insert("objects".into(), json!(draft.objects));
                }
                serde_json::Value::Object(map)
            }
            _ => json!({
                "name": name,
                "sheet": draft.sheet.id(),
                "expected_revision": draft.authority.revision(),
            }),
        };
        match self.session.prepare_capture_block(&params) {
            Ok(job) => match self.reusable_block_files.start_job(ctx, PendingJobKind::SaveCapture { name }, job) {
                Ok(generation) => {
                    draft.pending_job = Some(generation);
                    draft.error = None;
                    self.dialog = Dialog::SaveBlock(draft);
                }
                Err(error) => {
                    draft.error = Some(error);
                    self.dialog = Dialog::SaveBlock(draft);
                }
            },
            Err(error) => {
                draft.error = Some(error.to_string());
                self.dialog = Dialog::SaveBlock(draft);
            }
        }
    }

    /// Modal Insert Block… dialog: shows off-thread dry-run preview (name, counts, designators,
    /// labels, ports, child sheets, texts) and editable X/Y insertion coordinates, preparing and
    /// committing in one atomic Undo step via `BlockJob` + `Session::commit_block`.
    pub(super) fn insert_block_dialog(&mut self, ctx: &Context, mut draft: Box<InsertDraft>) {
        self.refresh_block_preview(ctx, &mut draft);
        let scope = format!("insert_block:{}:{}", draft.source.view().0, draft.sheet.id());
        let mut insert = false;
        let mut place = false;
        let mut cancel = false;
        let preview_loading = draft.preview_job.is_some();
        let inserting = draft.insert_job.is_some();
        let dismissed = shell::dialog(ctx, "insert_block", "Insert Block", |ui| {
            ui.set_min_width(420.0);
            ui.label(format!("Target sheet: {}", draft.sheet_name));
            ui.add_space(4.0);
            let x_field = properties::named_text(ui, "X", &mut draft.x, format!("{scope}:x"));
            if !draft.focused {
                x_field.request_focus();
                draft.focused = true;
            }
            let y_field = properties::named_text(ui, "Y", &mut draft.y, format!("{scope}:y"));
            let enter = (x_field.lost_focus() || y_field.lost_focus()) && ui.input(|input| input.key_pressed(Key::Enter));
            ui.add_space(6.0);
            render_preview(ui, &scope, &draft.preview, preview_loading, &mut draft.preview_page);
            if inserting {
                ui.add_space(4.0);
                ui.weak("Inserting reusable block…");
            }
            if let Some(error) = &draft.error {
                ui.add_space(4.0);
                ui.colored_label(pcbcraft_chrome::theme::Tokens::get().error, error);
            }
            ui.add_space(8.0);
            let can_insert = draft.can_insert() && !self.reusable_block_busy();
            ui.horizontal(|ui| {
                place = controls::named_button(ui, can_insert && draft.cursor.is_some(), "Place", format!("{scope}:place")).clicked();
                if controls::named_button(ui, can_insert, "Insert at X/Y", format!("{scope}:ok")).clicked() || (enter && can_insert) {
                    insert = true;
                }
                if controls::named_button(ui, true, "Cancel", draft.dismiss_target()).clicked() {
                    cancel = true;
                }
            });
        });
        if dismissed || cancel {
            self.reusable_block_files.cancel_job();
            return;
        }
        if place {
            let target = crate::editor_view::DocumentTarget::Sheet(draft.sheet);
            if let Some(id) = self.views.open_document(draft.source.view(), target, &self.session)
                && let Some(view) = self.views.view_mut(id)
                && let Some(source) = view.input(&self.session)
            {
                view.cancel_gesture();
                draft.source = source;
                view.schematic.clipboard.block = Some(draft);
                self.message = None;
            } else {
                draft.error = Some("Target sheet is no longer available.".into());
                self.dialog = Dialog::InsertBlock(draft);
            }
            return;
        }
        if !insert {
            self.refresh_block_preview(ctx, &mut draft);
            self.dialog = Dialog::InsertBlock(draft);
            return;
        }
        if let Ok(point) = draft.parsed_point() {
            self.commit_block_at(ctx, draft, point);
        } else {
            self.dialog = Dialog::InsertBlock(draft);
        }
    }

    /// Both exact coordinates and cursor clicks require authoritative validation at the final point.
    pub(super) fn commit_block_at(&mut self, ctx: &Context, mut draft: Box<InsertDraft>, point: Point) {
        draft.x = edit_label(point.x_nm, draft.units);
        draft.y = edit_label(point.y_nm, draft.units);
        if self.session.scope() == SessionScope::ReadOnly {
            draft.error = Some("This project is read-only.".into());
            self.dialog = Dialog::InsertBlock(draft);
            return;
        }
        if !draft.authority.is_current(&self.session) {
            draft.error = Some("The schematic changed; reopen Insert Block… to review the updated preview.".into());
            self.dialog = Dialog::InsertBlock(draft);
            return;
        }
        let Some(before_project) = self.session.project().and_then(|p| p.for_sheet(draft.sheet)) else {
            draft.error = Some("Target sheet is no longer available.".into());
            self.dialog = Dialog::InsertBlock(draft);
            return;
        };
        let before = Selection {
            symbols: before_project.symbols().iter().map(|s| s.id()).collect(),
            wires: before_project.wires().iter().map(|w| w.id()).collect(),
            net_labels: before_project.net_labels().iter().map(|l| l.object_id()).collect(),
            texts: before_project.texts().iter().map(|t| t.object_id()).collect(),
            graphics: before_project.graphics().iter().map(|g| g.object_id()).collect(),
            ..Default::default()
        };
        let before_blocks: BTreeSet<u64> = before_project.sheet_symbols().iter().map(|s| s.id).collect();
        let block_name = draft.preview.as_ref().map(|p| p.name.clone()).unwrap_or_else(|_| "block".into());
        let params = json!({
            "sheet": draft.sheet.id(),
            "text": draft.text,
            "x_nm": point.x_nm,
            "y_nm": point.y_nm,
            "expected_revision": draft.authority.revision(),
        });
        match self.session.prepare_insert_block(&params) {
            Ok(job) => {
                let kind = PendingJobKind::InsertCommit(Box::new(InsertCommit {
                    view: draft.source.view(),
                    sheet: draft.sheet,
                    sheet_name: draft.sheet_name.clone(),
                    block_name,
                    before,
                    before_blocks,
                }));
                match self.reusable_block_files.start_job(ctx, kind, job) {
                    Ok(generation) => {
                        draft.insert_job = Some(generation);
                        draft.error = None;
                        self.dialog = Dialog::InsertBlock(draft);
                    }
                    Err(error) => {
                        draft.error = Some(error);
                        self.dialog = Dialog::InsertBlock(draft);
                    }
                }
            }
            Err(error) => {
                draft.error = Some(error.to_string());
                self.dialog = Dialog::InsertBlock(draft);
            }
        }
    }
}

/// A sheet pin belongs to the child sheet and cannot be captured on its own.
pub(crate) fn has_block_selection(items: &Selection, hierarchy: Option<(crate::hierarchy::Kind, u64)>) -> bool {
    !items.is_empty() || hierarchy.is_some_and(|(kind, _)| kind != crate::hierarchy::Kind::SheetPin)
}

const PREVIEW_ROW_CAP: usize = 64;

/// Render one page per category without walking earlier pages.
fn preview_page<T>(entries: &[T], page: usize) -> &[T] {
    let start = (page * PREVIEW_ROW_CAP).min(entries.len());
    &entries[start..(start + PREVIEW_ROW_CAP).min(entries.len())]
}

/// Render the dry-run block preview or its current status.
fn render_preview(ui: &mut Ui, scope: &str, preview: &Result<BlockPreview, String>, loading: bool, page: &mut usize) {
    if loading {
        ui.weak("Preparing block preview…");
        return;
    }
    match preview {
        Ok(info) => {
            ui.strong(format!("{} (rev {})", info.name, info.revision));
            let c = &info.counts;
            ui.label(format!(
                "{} symbol{} · {} wire{} · {} junction{} · {} net label{} · {} port{} · {} child sheet{} · {} text{}",
                c.symbols,
                plural(c.symbols),
                c.wires,
                plural(c.wires),
                c.junctions,
                plural(c.junctions),
                c.net_labels,
                plural(c.net_labels),
                c.ports,
                plural(c.ports),
                c.sheets,
                plural(c.sheets),
                c.texts,
                plural(c.texts),
            ));
            ui.add_space(4.0);
            let longest = [info.references.len(), info.sheets.len(), info.ports.len(), info.labels.len(), info.texts.len()]
                .into_iter()
                .max()
                .unwrap_or_default();
            let pages = longest.div_ceil(PREVIEW_ROW_CAP).max(1);
            *page = (*page).min(pages - 1);
            if pages > 1 {
                ui.horizontal(|ui| {
                    if controls::named_button(ui, *page > 0, "Previous", format!("{scope}:previous")).clicked() {
                        *page -= 1;
                    }
                    ui.label(format!("Page {} of {pages}", *page + 1));
                    if controls::named_button(ui, *page + 1 < pages, "Next", format!("{scope}:next")).clicked() {
                        *page += 1;
                    }
                });
            }
            egui::ScrollArea::vertical().id_salt(("block_preview", *page)).max_height(220.0).show(ui, |ui| {
                let references = preview_page(&info.references, *page);
                if !references.is_empty() {
                    ui.label(format!("References: {}", references.join(", ")));
                }
                let sheets = preview_page(&info.sheets, *page);
                if !sheets.is_empty() {
                    ui.label(format!("Child sheets: {}", sheets.join(", ")));
                }
                let ports = preview_page(&info.ports, *page);
                if !ports.is_empty() {
                    ui.strong("Ports");
                    for port in ports {
                        ui.label(format!("  {} ({}) — {}", port.name, port.direction, port.sheet));
                    }
                }
                let labels = preview_page(&info.labels, *page);
                if !labels.is_empty() {
                    ui.strong("Net labels");
                    for label in labels {
                        ui.label(format!("  {} [{}] — {}", label.name, label.style, label.sheet));
                    }
                }
                let texts = preview_page(&info.texts, *page);
                if !texts.is_empty() {
                    ui.strong("Text notes");
                    for note in texts {
                        ui.label(format!("  \"{}\" — {}", note.text, note.sheet));
                    }
                }
            });
        }
        Err(error) => {
            ui.colored_label(pcbcraft_chrome::theme::Tokens::get().error, error);
        }
    }
}

/// Return the plural suffix for summary counts in the block preview header.
fn plural(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

#[cfg(test)]
mod tests;
