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
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
        mpsc,
    },
};

pub(super) type ResultPreview = Result<Option<Arc<Preview>>, String>;

/// Lifecycle phases that separate OS picker / filesystem I/O from STEP decode and tessellation.
/// A cancelled worker still in `PHASE_READING` can be atomically transitioned to
/// `PHASE_ABANDONED_READ` so the editor can free its active slot for another pane while
/// guaranteeing that the stalled thread can never enter `preview_cancellable` if I/O returns.
const PHASE_PICKING: u8 = 0;
const PHASE_READING: u8 = 1;
const PHASE_DECODING: u8 = 2;
const PHASE_ABANDONED_READ: u8 = 3;

const READING_MESSAGE: &str = "Reading STEP file…";
const DECODING_MESSAGE: &str = "Decoding and tessellating STEP…";

pub(super) struct Job {
    pub(super) id: u64,
    pub(super) request: EnclosureRequest,
    pub(super) worker: std::thread::JoinHandle<()>,
    pub(super) receiver: mpsc::Receiver<ResultPreview>,
    pub(super) progress: Progress,
    pub(super) cancel: Arc<AtomicBool>,
    phase: Arc<AtomicU8>,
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
        self.cancel.store(true, Ordering::SeqCst);
    }

    /// True once cancellation has been requested and any result from this worker will be discarded.
    pub(super) fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    /// True while this worker is still in filesystem metadata/open/read I/O (`PHASE_READING`).
    pub(super) fn is_reading(&self) -> bool {
        self.phase.load(Ordering::Acquire) == PHASE_READING
    }

    /// If this cancelled worker is still in filesystem I/O (`PHASE_READING`), atomically mark it
    /// `PHASE_ABANDONED_READ` so it can never enter STEP decoding or tessellation if OS I/O
    /// returns. Returns `false` if the worker is still in the OS file picker or has already
    /// entered decoding (where it must keep holding the single compute slot until exit).
    pub(super) fn try_abandon_read(&self) -> bool {
        self.phase.compare_exchange(PHASE_READING, PHASE_ABANDONED_READ, Ordering::SeqCst, Ordering::SeqCst).is_ok()
    }

    /// Read `path`, or the file chosen in one OS picker when it is `None`, and return a result to
    /// the captured view without touching the project. `picker_open` is true while the OS modal
    /// file dialog is open; once the worker enters STEP decoding, the worker slot stays occupied
    /// until the thread exits.
    pub(super) fn start(
        ctx: &egui::Context,
        host: HostId,
        request: EnclosureRequest,
        placement: Placement,
        path: Option<PathBuf>,
        picker_open: Arc<AtomicBool>,
    ) -> Result<Self, String> {
        let picking = path.is_none();
        let progress = Progress::new(ctx, host, if picking { "Choose a STEP enclosure…" } else { READING_MESSAGE });
        let phase = Arc::new(AtomicU8::new(if picking { PHASE_PICKING } else { PHASE_READING }));
        let worker_phase = Arc::clone(&phase);
        // Capture the guard before spawning so a failed spawn also releases the picker.
        let picker = picking.then(|| {
            picker_open.store(true, Ordering::Release);
            PickerGuard(picker_open)
        });
        Self::spawn_with_phase(
            request,
            progress,
            phase,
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
                if picking {
                    worker_phase.store(PHASE_READING, Ordering::SeqCst);
                    if worker_cancel.load(Ordering::SeqCst) {
                        return Ok(None);
                    }
                    background.report(READING_MESSAGE);
                }
                run_read_then_decode(
                    &worker_cancel,
                    &worker_phase,
                    background,
                    |cancel| read_file(&path, cancel),
                    |bytes, cancel| preview_cancellable(bytes, placement, &|| cancel.load(Ordering::Acquire)).map(|value| value.map(Arc::new)),
                )
            },
            Progress::repaint,
        )
    }

    /// Test helper that wraps [`Self::spawn_with_phase`] starting in `PHASE_DECODING` so the
    /// compute slot stays held until the thread exits.
    #[cfg(test)]
    pub(super) fn spawn(
        request: EnclosureRequest,
        progress: Progress,
        load: impl FnOnce(Arc<AtomicBool>, &Progress) -> ResultPreview + Send + 'static,
        notify: impl FnOnce(&Progress) + Send + 'static,
    ) -> Result<Self, String> {
        Self::spawn_with_phase(request, progress, Arc::new(AtomicU8::new(PHASE_DECODING)), load, notify)
    }

    /// Spawn a STEP preview worker thread with caller-managed lifecycle `phase`. Converts panics
    /// in `load` into user-facing errors, discards any completed preview if cancelled, sends the
    /// result before invoking `notify` (which may run before the thread itself exits), and keeps
    /// the thread handle separate from the result channel.
    fn spawn_with_phase(
        request: EnclosureRequest,
        progress: Progress,
        phase: Arc<AtomicU8>,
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
        Ok(Self { id: NEXT_ID.fetch_add(1, Ordering::Relaxed), request, worker, receiver, progress, cancel, phase })
    }

    /// Spawn a background enclosure job with a custom loader, bypassing only the OS file picker.
    #[cfg(test)]
    pub(super) fn start_with(
        ctx: &egui::Context,
        host: HostId,
        request: EnclosureRequest,
        loader: impl FnOnce(Arc<AtomicBool>) -> ResultPreview + Send + 'static,
    ) -> Self {
        let progress = Progress::new(ctx, host, DECODING_MESSAGE);
        Self::spawn(request, progress, move |cancel, _| loader(cancel), Progress::repaint).unwrap()
    }

    /// Spawn a job starting in `PHASE_READING` with custom read and decode stages, exercising
    /// the exact `PHASE_READING -> PHASE_DECODING` gate used by [`Self::start`].
    #[cfg(test)]
    pub(super) fn start_with_reader(
        ctx: &egui::Context,
        host: HostId,
        request: EnclosureRequest,
        read: impl FnOnce(&AtomicBool) -> Result<Option<Vec<u8>>, String> + Send + 'static,
        decode: impl FnOnce(&[u8], &AtomicBool) -> ResultPreview + Send + 'static,
    ) -> Self {
        let progress = Progress::new(ctx, host, READING_MESSAGE);
        let phase = Arc::new(AtomicU8::new(PHASE_READING));
        let worker_phase = Arc::clone(&phase);
        Self::spawn_with_phase(
            request,
            progress,
            phase,
            move |cancel, background| run_read_then_decode(&cancel, &worker_phase, background, read, decode),
            Progress::repaint,
        )
        .unwrap()
    }
}

/// Gate entry into STEP decoding behind `PHASE_READING -> PHASE_DECODING`: if the UI thread
/// already abandoned a stalled read, drop the bytes immediately without calling `decode`.
fn run_read_then_decode(
    cancel: &AtomicBool,
    phase: &AtomicU8,
    background: &Progress,
    read: impl FnOnce(&AtomicBool) -> Result<Option<Vec<u8>>, String>,
    decode: impl FnOnce(&[u8], &AtomicBool) -> ResultPreview,
) -> ResultPreview {
    let Some(bytes) = read(cancel)? else {
        return Ok(None);
    };
    if cancel.load(Ordering::SeqCst) || phase.compare_exchange(PHASE_READING, PHASE_DECODING, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        return Ok(None);
    }
    background.report(DECODING_MESSAGE);
    decode(&bytes, cancel)
}

/// True when `path` names a `.step` or `.stp` file (case-insensitive), matching the library
/// 3D model importer's file-type check before touching the filesystem.
pub(super) fn is_step_path(path: &Path) -> bool {
    matches!(path.extension().and_then(|ext| ext.to_str()).map(str::to_ascii_lowercase).as_deref(), Some("step" | "stp"))
}

/// Bound the selected file by suffix, type, actual bytes read, and cancellation between chunks.
fn read_file(path: &Path, cancel: &AtomicBool) -> Result<Option<Vec<u8>>, String> {
    const CHUNK: usize = 64 * 1024;
    if cancel.load(Ordering::Acquire) {
        return Ok(None);
    }
    if !is_step_path(path) {
        return Err("Choose a .step or .stp file.".into());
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Only `.step` and `.stp` suffixes (case-insensitive) are accepted, and `read_file` refuses
    /// other paths before querying filesystem metadata.
    #[test]
    fn non_step_paths_are_refused_before_touching_filesystem() {
        for valid in ["box.step", "box.stp", "BOX.STEP", "Box.Stp", "/tmp/enclosure.STP"] {
            assert!(is_step_path(Path::new(valid)), "{valid}");
        }
        for invalid in ["notes.txt", "secret", "enclosure.step.bak", "/etc/passwd", "/tmp/box.step.txt"] {
            assert!(!is_step_path(Path::new(invalid)), "{invalid}");
            let cancel = AtomicBool::new(false);
            let error = read_file(Path::new(invalid), &cancel).unwrap_err();
            assert_eq!(error, "Choose a .step or .stp file.", "{invalid}");
        }
    }
}
