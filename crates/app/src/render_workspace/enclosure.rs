//! Pick and decode a temporary STEP reference off the editor thread.

use super::native::{EnclosureRequest, Progress};
use crate::editor_layout::HostId;
use pcbcraft_board_solid::enclosure::{MAX_STEP_BYTES, Placement, Preview, preview_cancellable};
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
};

pub(super) type ResultPreview = Result<Option<Arc<Preview>>, String>;

pub(super) struct Job {
    pub(super) id: u64,
    pub(super) request: EnclosureRequest,
    pub(super) worker: std::thread::JoinHandle<()>,
    pub(super) receiver: mpsc::Receiver<ResultPreview>,
    pub(super) progress: Progress,
    pub(super) cancel: Arc<AtomicBool>,
}

/// Clears `picker_open` as soon as the OS file picker closes, even on unwind.
struct PickerGuard(Arc<AtomicBool>);

impl Drop for PickerGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl Job {
    /// Signal the background thread to stop at its next cancel checkpoint (64 KiB read chunks,
    /// between bodies/occurrences, or 1,024-triangle validation batches; an active STEP parse,
    /// per-body B-rep decode, or per-body tessellation call completes before the thread exits).
    pub(super) fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }

    /// True once cancellation has been requested and any result from this worker will be discarded.
    pub(super) fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    /// Read `path`, or the file chosen in one OS picker when it is `None`, and return a result to
    /// the captured view without touching the project. `picker_open` is true while the OS modal
    /// file dialog is open; the worker slot itself stays occupied until the thread exits.
    pub(super) fn start(
        ctx: &egui::Context,
        host: HostId,
        request: EnclosureRequest,
        placement: Placement,
        path: Option<PathBuf>,
        picker_open: Arc<AtomicBool>,
    ) -> Result<Self, String> {
        const READING: &str = "Reading and tessellating STEP…";
        let picking = path.is_none();
        let progress = Progress::new(ctx, host, if picking { "Choose a STEP enclosure…" } else { READING });
        // Capture the guard before spawning so a failed spawn also releases the picker.
        let picker = picking.then(|| {
            picker_open.store(true, Ordering::Release);
            PickerGuard(picker_open)
        });
        Self::spawn(
            request,
            progress,
            move |worker_cancel, background| {
                let path = path.or_else(|| {
                    let _guard = picker;
                    rfd::FileDialog::new().set_title("Preview a STEP enclosure").add_filter("STEP model", &["step", "stp", "STEP", "STP"]).pick_file()
                });
                let Some(path) = path else {
                    return Ok(None);
                };
                if worker_cancel.load(Ordering::Acquire) {
                    return Ok(None);
                }
                background.report(READING);
                let Some(bytes) = read_file(&path, &worker_cancel)? else {
                    return Ok(None);
                };
                preview_cancellable(&bytes, placement, &|| worker_cancel.load(Ordering::Acquire)).map(|value| value.map(Arc::new))
            },
            Progress::repaint,
        )
    }

    /// Notification can run before the thread returns. Keep the handle independently of the result.
    pub(super) fn spawn(
        request: EnclosureRequest,
        progress: Progress,
        load: impl FnOnce(Arc<AtomicBool>, &Progress) -> ResultPreview + Send + 'static,
        notify: impl FnOnce(&Progress) + Send + 'static,
    ) -> Result<Self, String> {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let (sender, receiver) = mpsc::channel();
        let background = progress.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let worker = std::thread::Builder::new()
            .name("pcbcraft-step-preview".into())
            .spawn(move || {
                let mut result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| load(Arc::clone(&worker_cancel), &background)))
                    .unwrap_or_else(|_| Err("The STEP preview stopped unexpectedly.".into()));
                if worker_cancel.load(Ordering::Acquire) {
                    // Drop even a fully built preview before notifying the editor.
                    result = Ok(None);
                }
                let _ = sender.send(result);
                notify(&background);
            })
            .map_err(|error| format!("Could not start a STEP preview. {error}"))?;
        Ok(Self { id: NEXT_ID.fetch_add(1, Ordering::Relaxed), request, worker, receiver, progress, cancel })
    }

    /// Spawn a background enclosure job with a custom loader, bypassing only the OS file picker.
    #[cfg(test)]
    pub(super) fn start_with(
        ctx: &egui::Context,
        host: HostId,
        request: EnclosureRequest,
        loader: impl FnOnce(Arc<AtomicBool>) -> ResultPreview + Send + 'static,
    ) -> Self {
        let progress = Progress::new(ctx, host, "Reading and tessellating STEP…");
        Self::spawn(request, progress, move |cancel, _| loader(cancel), Progress::repaint).unwrap()
    }
}

/// Bound the selected file by type, actual bytes read, and cancellation between chunks.
fn read_file(path: &Path, cancel: &AtomicBool) -> Result<Option<Vec<u8>>, String> {
    const CHUNK: usize = 64 * 1024;
    if cancel.load(Ordering::Acquire) {
        return Ok(None);
    }
    let file_error = |error| format!("Could not read the STEP file. {error}");
    let check = |metadata: std::fs::Metadata| {
        if !metadata.is_file() {
            return Err("Choose a regular STEP file.");
        }
        if metadata.len() > MAX_STEP_BYTES as u64 {
            return Err("The STEP preview exceeds the 8 MiB file limit.");
        }
        Ok(())
    };
    check(path.metadata().map_err(file_error)?)?;
    // Match the fabrication picker: a path replaced by a FIFO cannot block open on Unix.
    #[cfg(unix)]
    let file = {
        use rustix::fs::{Mode, OFlags, open};
        open(path, OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty()).map(File::from).map_err(std::io::Error::from)
    };
    #[cfg(not(unix))]
    let file = File::open(path);
    let mut file = file.map_err(file_error)?;
    check(file.metadata().map_err(file_error)?)?;
    let mut bytes = Vec::new();
    let mut buf = [0u8; CHUNK];
    loop {
        if cancel.load(Ordering::Acquire) {
            return Ok(None);
        }
        let read = file.read(&mut buf).map_err(file_error)?;
        if read == 0 {
            break;
        }
        if bytes.len().saturating_add(read) > MAX_STEP_BYTES {
            return Err("The STEP preview exceeds the 8 MiB file limit.".into());
        }
        bytes.extend_from_slice(&buf[..read]);
    }
    Ok(Some(bytes))
}
