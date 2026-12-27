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
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

pub(super) type ResultPreview = Result<Option<Arc<Preview>>, String>;

pub(super) struct Job {
    pub(super) request: EnclosureRequest,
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

    /// True once a cancelled worker has finished and sent its final message or disconnected.
    pub(super) fn cancelled_exited(&self) -> bool {
        self.is_cancelled() && !matches!(self.receiver.try_recv(), Err(mpsc::TryRecvError::Empty))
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
        let (sender, receiver) = mpsc::channel();
        let picking = path.is_none();
        let progress = Progress::new(ctx, host, if picking { "Choose a STEP enclosure…" } else { READING });
        let background = progress.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        if picking {
            picker_open.store(true, Ordering::Release);
        }
        let thread_picker = Arc::clone(&picker_open);
        let spawned = std::thread::Builder::new().name("pcbcraft-step-preview".into()).spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let path = path.or_else(|| {
                    let _guard = PickerGuard(thread_picker);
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
            }))
            .unwrap_or_else(|_| Err("The STEP preview stopped unexpectedly.".into()));
            let result = if worker_cancel.load(Ordering::Acquire) { Ok(None) } else { result };
            let _ = sender.send(result);
            background.repaint();
        });
        if let Err(error) = spawned {
            if picking {
                picker_open.store(false, Ordering::Release);
            }
            return Err(format!("Could not start a STEP preview. {error}"));
        }
        Ok(Self { request, receiver, progress, cancel })
    }

    /// Spawn a background enclosure job with a custom loader, bypassing only the OS file picker.
    #[cfg(test)]
    pub(super) fn start_with(
        ctx: &egui::Context,
        host: HostId,
        request: EnclosureRequest,
        loader: impl FnOnce(Arc<AtomicBool>) -> ResultPreview + Send + 'static,
    ) -> Self {
        let (sender, receiver) = mpsc::channel();
        let progress = Progress::new(ctx, host, "Reading and tessellating STEP…");
        let background = progress.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let _ = std::thread::Builder::new().name("pcbcraft-step-preview-test".into()).spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| loader(worker_cancel)))
                .unwrap_or_else(|_| Err("The STEP preview stopped unexpectedly.".into()));
            let _ = sender.send(result);
            background.repaint();
        });
        Self { request, receiver, progress, cancel }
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
