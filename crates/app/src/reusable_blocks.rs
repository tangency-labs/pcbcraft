//! GUI Save as Block… and Insert Block… flows, preview dialog, and bounded off-thread `.pcblock`
//! file I/O. Every capture and insertion executes through the engine's `schematic.capture_block`
//! and `schematic.insert_block` commands so GUI, headless MCP and live MCP stay identical.

use crate::{Dialog, PcbApp, ViewId, editor_view::ViewInput};
use egui::{Context, Key, Ui};
use pcbcraft_chrome::{
    controls, properties, settings, shell,
    units::{Unit, edit_label, parse_length},
};
use pcbcraft_engine::{
    SheetTarget,
    clipboard::{
        MAX_BYTES,
        blocks::{CAPTURE, FILE_EXTENSION, INSERT},
    },
    schematic::Point,
    selection::Selection,
};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::BTreeSet,
    sync::mpsc::{self, Receiver},
};

/// Whether Save as Block… captures the active selection or the full addressed sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CaptureScope {
    Selection,
    Sheet,
}

/// Revision-bound Save as Block… dialog draft.
#[derive(Debug)]
pub(crate) struct SaveDraft {
    pub(crate) source: ViewInput,
    pub(crate) revision: u64,
    pub(crate) sheet: SheetTarget,
    pub(crate) sheet_name: String,
    pub(crate) items: Selection,
    pub(crate) objects: BTreeSet<String>,
    pub(crate) scope: CaptureScope,
    pub(crate) can_capture_selection: bool,
    pub(crate) name: String,
    pub(crate) error: Option<String>,
    pub(crate) focused: bool,
}

impl SaveDraft {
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

/// Revision-bound Insert Block… preview and placement dialog draft.
#[derive(Debug)]
pub(crate) struct InsertDraft {
    pub(crate) source: ViewInput,
    pub(crate) revision: u64,
    pub(crate) sheet: SheetTarget,
    pub(crate) sheet_name: String,
    pub(crate) text: String,
    pub(crate) x: String,
    pub(crate) y: String,
    pub(crate) units: Unit,
    pub(crate) preview: Result<BlockPreview, String>,
    pub(crate) previewed: Option<(i64, i64, u64)>,
    pub(crate) error: Option<String>,
    pub(crate) focused: bool,
}

impl InsertDraft {
    fn parsed_point(&self) -> Result<Point, String> {
        let x_nm = parse_length(&self.x, self.units).map_err(|_| "Enter a valid X coordinate.".to_owned())?;
        let y_nm = parse_length(&self.y, self.units).map_err(|_| "Enter a valid Y coordinate.".to_owned())?;
        Ok(Point { x_nm, y_nm })
    }

    fn can_insert(&self) -> bool {
        self.preview.is_ok() && self.parsed_point().is_ok()
    }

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
    Open { source: ViewInput, revision: u64, sheet: SheetTarget, at: Option<Point> },
}

struct PendingTransfer {
    kind: PendingKind,
    rx: Receiver<Result<Outcome, String>>,
}

/// One in-flight `.pcblock` file picker or atomic save worker.
#[derive(Default)]
pub(crate) struct Files {
    pending: Option<PendingTransfer>,
    #[cfg(test)]
    pub(crate) captured_save: Option<(String, Vec<u8>)>,
    #[cfg(test)]
    save_tx: Option<mpsc::SyncSender<Result<Outcome, String>>>,
    #[cfg(test)]
    open_tx: Option<mpsc::SyncSender<Result<Outcome, String>>>,
}

impl std::fmt::Debug for Files {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReusableBlockFiles").field("busy", &self.pending.is_some()).finish()
    }
}

impl Files {
    /// Whether a `.pcblock` save or open worker is currently active.
    pub(crate) fn busy(&self) -> bool {
        self.pending.is_some()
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
            let worker_ctx = ctx.clone();
            std::thread::Builder::new()
                .name("reusable-block-save".into())
                .spawn(move || {
                    let result = native_save_dialog(&file_name, &bytes);
                    let _ = tx.send(result);
                    worker_ctx.request_repaint();
                })
                .map_err(|error| format!("Could not start reusable block save worker: {error}"))?;
            self.pending = Some(PendingTransfer { kind: PendingKind::Save, rx });
            ctx.request_repaint();
            Ok(())
        }
        #[cfg(all(target_arch = "wasm32", not(test)))]
        {
            let outcome = wasm_download(&file_name, &bytes);
            let _ = tx.send(outcome);
            self.pending = Some(PendingTransfer { kind: PendingKind::Save, rx });
            ctx.request_repaint();
            Ok(())
        }
    }

    /// Start picking and reading a bounded `.pcblock` file off the editor thread.
    pub(crate) fn start_open(
        &mut self,
        ctx: &Context,
        source: ViewInput,
        revision: u64,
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
            self.pending = Some(PendingTransfer { kind: PendingKind::Open { source, revision, sheet, at }, rx });
            ctx.request_repaint();
            Ok(())
        }
        #[cfg(all(not(target_arch = "wasm32"), not(test)))]
        {
            let worker_ctx = ctx.clone();
            std::thread::Builder::new()
                .name("reusable-block-open".into())
                .spawn(move || {
                    let result = native_open_dialog();
                    let _ = tx.send(result);
                    worker_ctx.request_repaint();
                })
                .map_err(|error| format!("Could not start reusable block open worker: {error}"))?;
            self.pending = Some(PendingTransfer { kind: PendingKind::Open { source, revision, sheet, at }, rx });
            ctx.request_repaint();
            Ok(())
        }
        #[cfg(all(target_arch = "wasm32", not(test)))]
        {
            let worker_ctx = ctx.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let result = wasm_pick_block().await;
                let _ = tx.send(result);
                worker_ctx.request_repaint();
            });
            self.pending = Some(PendingTransfer { kind: PendingKind::Open { source, revision, sheet, at }, rx });
            ctx.request_repaint();
            Ok(())
        }
    }

    #[cfg(test)]
    pub(crate) fn complete_save_for_test(&mut self, result: Result<Outcome, String>) -> Result<(), String> {
        let tx = self.save_tx.take().ok_or_else(|| "No captured block save is waiting.".to_owned())?;
        tx.send(result).map_err(|_| "Block save receiver dropped.".to_owned())
    }

    #[cfg(test)]
    pub(crate) fn complete_open_for_test(&mut self, result: Result<Outcome, String>) -> Result<(), String> {
        let tx = self.open_tx.take().ok_or_else(|| "No captured block open is waiting.".to_owned())?;
        tx.send(result).map_err(|_| "Block open receiver dropped.".to_owned())
    }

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

#[cfg(all(not(target_arch = "wasm32"), not(test)))]
fn native_open_dialog() -> Result<Outcome, String> {
    let Some(path) = rfd::FileDialog::new().set_title("Insert reusable block").add_filter("PCBCraft reusable block", &[FILE_EXTENSION]).pick_file()
    else {
        return Ok(Outcome::Cancelled);
    };
    let text = read_block_file(&path)?;
    Ok(Outcome::Loaded { text })
}

/// Write `.pcblock` bytes atomically into a regular file: refuse symlinks and non-regular
/// destinations, stage and fsync a sibling temp file, persist over the target, and sync the
/// parent directory on Unix.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn write_block_file(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    if bytes.len() > MAX_BYTES {
        return Err(format!("Block file exceeds the {} MiB limit.", MAX_BYTES / (1024 * 1024)));
    }
    let permissions = match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => Some(metadata.permissions()),
        Ok(_) => return Err("The block destination must be a regular file, not a symlink or directory.".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(format!("Could not inspect block destination: {error}")),
    };
    let parent = path.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or_else(|| std::path::Path::new("."));
    #[cfg(unix)]
    let mut staged = {
        use std::{fs::Permissions, os::unix::fs::PermissionsExt};
        if permissions.is_some() {
            tempfile::NamedTempFile::new_in(parent)
        } else {
            tempfile::Builder::new().permissions(Permissions::from_mode(0o666)).tempfile_in(parent)
        }
    }
    .map_err(|error| format!("Could not create staging file for block: {error}"))?;
    #[cfg(not(unix))]
    let mut staged = tempfile::NamedTempFile::new_in(parent).map_err(|error| format!("Could not create staging file for block: {error}"))?;
    staged.write_all(bytes).map_err(|error| format!("Could not write block file: {error}"))?;
    if let Some(permissions) = permissions {
        staged.as_file().set_permissions(permissions).map_err(|error| format!("Could not preserve block file permissions: {error}"))?;
    }
    staged.as_file().sync_all().map_err(|error| format!("Could not flush block file: {error}"))?;
    staged.persist(path).map_err(|error| format!("Could not save block file: {}", error.error))?;
    #[cfg(unix)]
    std::fs::File::open(parent).and_then(|dir| dir.sync_all()).map_err(|error| format!("Block saved, but syncing its directory failed: {error}"))?;
    Ok(())
}

/// Read a bounded regular `.pcblock` UTF-8 file, refusing symlinks, directories and oversized files.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn read_block_file(path: &std::path::Path) -> Result<String, String> {
    use std::io::Read;
    let link_meta = std::fs::symlink_metadata(path).map_err(|error| format!("Could not open block file: {error}"))?;
    if !link_meta.file_type().is_file() {
        return Err("Block file must be a regular file, not a symlink or directory.".into());
    }
    let file = std::fs::File::open(path).map_err(|error| format!("Could not open block file: {error}"))?;
    let meta = file.metadata().map_err(|error| format!("Could not inspect block file: {error}"))?;
    if !meta.file_type().is_file() {
        return Err("Block file must be a regular file.".into());
    }
    if meta.len() > MAX_BYTES as u64 {
        return Err(format!("Block file exceeds the {} MiB limit.", MAX_BYTES / (1024 * 1024)));
    }
    let mut bytes = Vec::with_capacity((meta.len() as usize).min(MAX_BYTES));
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes).map_err(|error| format!("Could not read block file: {error}"))?;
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
            try { finish(resolve, await file.text()); }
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

#[cfg(all(target_arch = "wasm32", not(test)))]
fn wasm_download(name: &str, bytes: &[u8]) -> Result<Outcome, String> {
    wasm_request_download(bytes, name).map(|()| Outcome::DownloadRequested).map_err(|error| format!("Could not start block download: {error:?}"))
}

#[cfg(all(target_arch = "wasm32", not(test)))]
async fn wasm_pick_block() -> Result<Outcome, String> {
    let value = wasm_bindgen_futures::JsFuture::from(wasm_request_pick(MAX_BYTES as u32))
        .await
        .map_err(|error| error.as_string().unwrap_or_else(|| format!("{error:?}")))?;
    if value.is_null() || value.is_undefined() {
        return Ok(Outcome::Cancelled);
    }
    let text = value.as_string().ok_or_else(|| "Browser returned a non-text block file.".to_owned())?;
    if text.len() > MAX_BYTES {
        return Err(format!("Block file exceeds the {} MiB limit.", MAX_BYTES / (1024 * 1024)));
    }
    Ok(Outcome::Loaded { text })
}

impl PcbApp {
    fn reusable_block_blocked(&self) -> Option<&'static str> {
        if self.reusable_block_files.busy() {
            return Some("Finish the current block file operation first.");
        }
        if self.files.busy() || self.project_action_pending() || !matches!(self.dialog, Dialog::None) {
            return Some("Finish the current dialog or file operation first.");
        }
        None
    }

    /// Open Save as Block… for the active schematic view (defaulting to the current selection
    /// when non-empty, or the whole active sheet when nothing is selected).
    pub(super) fn begin_save_block_active(&mut self) {
        if let Some(reason) = self.reusable_block_blocked() {
            self.message = Some(reason.into());
            return;
        }
        let Some(source) = self.views.active.input(&self.session) else {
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
        let objects: BTreeSet<String> = self.views.active.schematic.selected_hierarchy.map(|(kind, id)| kind.object_id(id)).into_iter().collect();
        let has_selection = !items.is_empty() || !objects.is_empty();
        let name = if has_selection { format!("{sheet_name} block") } else { sheet_name.clone() };
        self.dialog = Dialog::SaveBlock(Box::new(SaveDraft {
            source,
            revision: self.session.revision(),
            sheet,
            sheet_name,
            items,
            objects,
            scope: if has_selection { CaptureScope::Selection } else { CaptureScope::Sheet },
            can_capture_selection: has_selection,
            name,
            error: None,
            focused: false,
        }));
    }

    /// Open Save as Block… addressed to a right-clicked hierarchy object (sheet symbol or port).
    pub(super) fn begin_save_block_hierarchy(&mut self, kind: crate::hierarchy::Kind, id: u64) {
        if let Some(reason) = self.reusable_block_blocked() {
            self.message = Some(reason.into());
            return;
        }
        let Some(source) = self.views.active.input(&self.session) else {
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
        };
        self.dialog = Dialog::SaveBlock(Box::new(SaveDraft {
            source,
            revision: self.session.revision(),
            sheet,
            sheet_name,
            items: Selection::default(),
            objects,
            scope: CaptureScope::Selection,
            can_capture_selection: true,
            name: default_name,
            error: None,
            focused: false,
        }));
    }

    /// Open Save as Block… for an explicitly addressed sheet from the Project Browser.
    pub(super) fn begin_save_block_for_sheet(&mut self, view: ViewId, sheet: SheetTarget) {
        if let Some(reason) = self.reusable_block_blocked() {
            self.message = Some(reason.into());
            return;
        }
        let Some(source) = self.views.view(view).and_then(|v| v.control_input(&self.session)) else {
            return;
        };
        let Some(project) = self.session.project().and_then(|p| p.for_sheet(sheet)) else {
            self.message = Some("Sheet is no longer available.".into());
            return;
        };
        let sheet_name = project.sheet_name().to_owned();
        self.dialog = Dialog::SaveBlock(Box::new(SaveDraft {
            source,
            revision: self.session.revision(),
            sheet,
            sheet_name: sheet_name.clone(),
            items: Selection::default(),
            objects: BTreeSet::new(),
            scope: CaptureScope::Sheet,
            can_capture_selection: false,
            name: sheet_name,
            error: None,
            focused: false,
        }));
    }

    /// Start Insert Block… for the active schematic sheet at an optional canvas position.
    pub(super) fn begin_insert_block_active(&mut self, ctx: &Context, at: Option<Point>) {
        if self.session.scope() == pcbcraft_engine::SessionScope::ReadOnly {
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
        let Some(project) = self.views.active.snapshot(&self.session) else {
            self.message = Some("No schematic sheet is open.".into());
            return;
        };
        let sheet = project.sheet_target();
        let revision = self.session.revision();
        if let Err(error) = self.reusable_block_files.start_open(ctx, source, revision, sheet, at) {
            self.message = Some(error);
        }
    }

    /// Start Insert Block… for an explicitly addressed sheet from the Project Browser.
    pub(super) fn begin_insert_block_for_sheet(&mut self, ctx: &Context, view: ViewId, sheet: SheetTarget, at: Option<Point>) {
        if self.session.scope() == pcbcraft_engine::SessionScope::ReadOnly {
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
        if self.session.project().and_then(|p| p.for_sheet(sheet)).is_none() {
            self.message = Some("Sheet is no longer available.".into());
            return;
        }
        let revision = self.session.revision();
        if let Err(error) = self.reusable_block_files.start_open(ctx, source, revision, sheet, at) {
            self.message = Some(error);
        }
    }

    /// Poll background `.pcblock` file saves and picks.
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
            (PendingKind::Open { source, revision, sheet, at }, Ok(Outcome::Loaded { text })) => {
                self.open_insert_block_dialog(ctx, source, revision, sheet, at, text);
            }
            (_, Ok(Outcome::Cancelled)) => {}
            (_, Ok(_)) => {}
            (_, Err(error)) => {
                self.message = Some(error);
            }
        }
        self.repaint_editors(ctx);
    }

    fn open_insert_block_dialog(&mut self, ctx: &Context, source: ViewInput, revision: u64, sheet: SheetTarget, at: Option<Point>, text: String) {
        if !matches!(self.dialog, Dialog::None) || self.files.busy() || self.project_action_pending() {
            self.message = Some("Insert Block canceled because another dialog or file operation is active.".into());
            return;
        }
        if self.session.revision() != revision {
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
            revision,
            sheet,
            sheet_name,
            text,
            x: edit_label(point.x_nm, units),
            y: edit_label(point.y_nm, units),
            units,
            preview: Err("Preparing block preview…".into()),
            previewed: None,
            error: None,
            focused: false,
        };
        self.refresh_block_preview(&mut draft);
        self.dialog = Dialog::InsertBlock(Box::new(draft));
        ctx.send_viewport_cmd_to(crate::editor_windows::viewport(self.views.main), egui::ViewportCommand::Focus);
    }

    fn refresh_block_preview(&mut self, draft: &mut InsertDraft) {
        if self.session.scope() == pcbcraft_engine::SessionScope::ReadOnly {
            draft.preview = Err("This project is read-only.".into());
            draft.previewed = None;
            return;
        }
        let revision = self.session.revision();
        if revision != draft.revision {
            draft.preview = Err("The schematic changed; reopen Insert Block… to review the updated preview.".into());
            draft.previewed = None;
            return;
        }
        let point = match draft.parsed_point() {
            Ok(point) => point,
            Err(error) => {
                draft.preview = Err(error);
                draft.previewed = None;
                return;
            }
        };
        let key = (point.x_nm, point.y_nm, revision);
        if draft.previewed == Some(key) {
            return;
        }
        let params = json!({
            "sheet": draft.sheet.id(),
            "text": draft.text,
            "x_nm": point.x_nm,
            "y_nm": point.y_nm,
            "expected_revision": revision,
            "dry_run": true,
        });
        draft.preview = match self.session.execute(INSERT, &params) {
            Ok(value) => serde_json::from_value::<BlockPreview>(value["block_preview"].clone())
                .map_err(|error| format!("Could not decode block preview: {error}")),
            Err(error) => Err(error.to_string()),
        };
        draft.previewed = Some(key);
    }

    /// Modal Save as Block… dialog: captures selection or whole sheet via `schematic.capture_block`
    /// without altering revision, dirty state, or undo history, then saves `.pcblock` off-thread.
    pub(super) fn save_block_dialog(&mut self, ctx: &Context, mut draft: Box<SaveDraft>) {
        let scope = format!("save_block:{}:{}", draft.source.view().0, draft.sheet.id());
        let mut save = false;
        let mut cancel = false;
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
            if let Some(error) = &draft.error {
                ui.add_space(4.0);
                ui.colored_label(pcbcraft_chrome::theme::Tokens::get().error, error);
            }
            ui.add_space(8.0);
            let can_save = !draft.name.trim().is_empty() && !self.reusable_block_files.busy();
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
            return;
        }
        if !save {
            self.dialog = Dialog::SaveBlock(draft);
            return;
        }
        if self.session.revision() != draft.revision {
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
                map.insert("expected_revision".into(), json!(draft.revision));
                map.insert("items".into(), json!(draft.items));
                if !draft.objects.is_empty() {
                    map.insert("objects".into(), json!(draft.objects));
                }
                serde_json::Value::Object(map)
            }
            _ => json!({
                "name": name,
                "sheet": draft.sheet.id(),
                "expected_revision": draft.revision,
            }),
        };
        match self.session.execute(CAPTURE, &params) {
            Ok(result) => match result["block"].as_str() {
                Some(block_text) => {
                    let file_name = suggested_file_name(&name);
                    if let Err(error) = self.reusable_block_files.start_save(ctx, file_name, block_text.as_bytes().to_vec()) {
                        draft.error = Some(error);
                        self.dialog = Dialog::SaveBlock(draft);
                    } else {
                        self.message = None;
                    }
                }
                None => {
                    draft.error = Some("Engine returned a capture without block text.".into());
                    self.dialog = Dialog::SaveBlock(draft);
                }
            },
            Err(error) => {
                draft.error = Some(error.to_string());
                self.dialog = Dialog::SaveBlock(draft);
            }
        }
    }

    /// Modal Insert Block… dialog: shows engine dry-run preview (name, counts, designators,
    /// labels, ports, child sheets, texts) and editable X/Y insertion coordinates, committing in
    /// one atomic Undo step via `schematic.insert_block`.
    pub(super) fn insert_block_dialog(&mut self, ctx: &Context, mut draft: Box<InsertDraft>) {
        self.refresh_block_preview(&mut draft);
        let scope = format!("insert_block:{}:{}", draft.source.view().0, draft.sheet.id());
        let mut insert = false;
        let mut cancel = false;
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
            render_preview(ui, &draft.preview);
            if let Some(error) = &draft.error {
                ui.add_space(4.0);
                ui.colored_label(pcbcraft_chrome::theme::Tokens::get().error, error);
            }
            ui.add_space(8.0);
            let can_insert = draft.can_insert();
            ui.horizontal(|ui| {
                if controls::named_button(ui, can_insert, "Insert Block", format!("{scope}:ok")).clicked() || (enter && can_insert) {
                    insert = true;
                }
                if controls::named_button(ui, true, "Cancel", draft.dismiss_target()).clicked() {
                    cancel = true;
                }
            });
        });
        if dismissed || cancel {
            return;
        }
        if !insert {
            self.refresh_block_preview(&mut draft);
            self.dialog = Dialog::InsertBlock(draft);
            return;
        }
        if self.session.revision() != draft.revision {
            draft.error = Some("The schematic changed; reopen Insert Block… to review the updated preview.".into());
            self.dialog = Dialog::InsertBlock(draft);
            return;
        }
        let point = match draft.parsed_point() {
            Ok(point) => point,
            Err(error) => {
                draft.error = Some(error);
                self.dialog = Dialog::InsertBlock(draft);
                return;
            }
        };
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
            ..Default::default()
        };
        let before_blocks: BTreeSet<u64> = before_project.sheet_symbols().iter().map(|s| s.id).collect();
        let block_name = draft.preview.as_ref().map(|p| p.name.clone()).unwrap_or_else(|_| "block".into());
        let params = json!({
            "sheet": draft.sheet.id(),
            "text": draft.text,
            "x_nm": point.x_nm,
            "y_nm": point.y_nm,
            "expected_revision": draft.revision,
        });
        if let Err(error) = self.session.apply(INSERT, &params) {
            draft.error = Some(error.to_string());
            self.dialog = Dialog::InsertBlock(draft);
            return;
        }
        self.views.sync(&self.session);
        if self.views.active.snapshot(&self.session).is_some_and(|p| p.sheet_target() == draft.sheet)
            && let Some(after) = self.views.active.snapshot(&self.session)
        {
            let selected = Selection {
                symbols: after.symbols().iter().map(|s| s.id()).filter(|id| !before.symbols.contains(id)).collect(),
                wires: after.wires().iter().map(|w| w.id()).filter(|id| !before.wires.contains(id)).collect(),
                net_labels: after.net_labels().iter().map(|l| l.object_id()).filter(|id| !before.net_labels.contains(id)).collect(),
                texts: after.texts().iter().map(|t| t.object_id()).filter(|id| !before.texts.contains(id)).collect(),
                ..Default::default()
            };
            let new_block = after.sheet_symbols().iter().find(|s| !before_blocks.contains(&s.id)).map(|s| s.id);
            let flat_empty = selected.is_empty();
            self.select(selected);
            if flat_empty {
                self.views.active.schematic.selected_hierarchy = new_block.map(|id| (crate::hierarchy::Kind::Sheet, id));
            }
        }
        self.message = None;
        self.file_notice = Some(format!("Inserted block \"{block_name}\" into {}", draft.sheet_name));
        self.repaint_editors(ctx);
    }
}

const PREVIEW_ROW_CAP: usize = 64;

fn render_preview(ui: &mut Ui, preview: &Result<BlockPreview, String>) {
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
            egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                if !info.references.is_empty() {
                    let shown: Vec<&str> = info.references.iter().take(PREVIEW_ROW_CAP).map(String::as_str).collect();
                    let extra = info.references.len().saturating_sub(shown.len());
                    let suffix = if extra > 0 { format!(" (+{extra} more)") } else { String::new() };
                    ui.label(format!("References: {}{suffix}", shown.join(", ")));
                }
                if !info.sheets.is_empty() {
                    let shown: Vec<&str> = info.sheets.iter().take(PREVIEW_ROW_CAP).map(String::as_str).collect();
                    let extra = info.sheets.len().saturating_sub(shown.len());
                    let suffix = if extra > 0 { format!(" (+{extra} more)") } else { String::new() };
                    ui.label(format!("Child sheets: {}{suffix}", shown.join(", ")));
                }
                if !info.ports.is_empty() {
                    ui.strong("Ports");
                    for port in info.ports.iter().take(PREVIEW_ROW_CAP) {
                        ui.label(format!("  {} ({}) — {}", port.name, port.direction, port.sheet));
                    }
                    let extra = info.ports.len().saturating_sub(PREVIEW_ROW_CAP);
                    if extra > 0 {
                        ui.weak(format!("  … and {extra} more"));
                    }
                }
                if !info.labels.is_empty() {
                    ui.strong("Net labels");
                    for label in info.labels.iter().take(PREVIEW_ROW_CAP) {
                        ui.label(format!("  {} [{}] — {}", label.name, label.style, label.sheet));
                    }
                    let extra = info.labels.len().saturating_sub(PREVIEW_ROW_CAP);
                    if extra > 0 {
                        ui.weak(format!("  … and {extra} more"));
                    }
                }
                if !info.texts.is_empty() {
                    ui.strong("Text notes");
                    for note in info.texts.iter().take(PREVIEW_ROW_CAP) {
                        ui.label(format!("  \"{}\" — {}", note.text, note.sheet));
                    }
                    let extra = info.texts.len().saturating_sub(PREVIEW_ROW_CAP);
                    if extra > 0 {
                        ui.weak(format!("  … and {extra} more"));
                    }
                }
            });
        }
        Err(error) => {
            ui.colored_label(pcbcraft_chrome::theme::Tokens::get().error, error);
        }
    }
}

fn plural(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

#[cfg(test)]
mod tests;
