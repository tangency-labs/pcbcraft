//! Stop waiting for an open or import stalled on an unresponsive disk, so the editor and its live clients
//! can carry on (#409). Saves are never abandoned: a late write could land after the editor
//! already reports the project clean, so a stalled save is only escaped by closing.

use std::sync::mpsc::{Receiver, TryRecvError};

use super::{Job, Outcome, ProjectFiles, inspection::Finished};

/// Abandoned jobs whose workers may still be running. Each holds a thread blocked in the
/// file system; past this many, abandoning is refused until one of them ends.
const MAX_STALLED: usize = 4;

/// The jobs that only read, so nothing is lost when their result is dropped.
const ABANDONABLE: [&str; 5] = ["open", "import_kicad", "import_easyeda", "pick_template", "new_from_template"];

/// The workers of abandoned opens and imports, kept only to count those still running.
pub(super) type Stalled = Vec<Receiver<Result<Outcome, String>>>;

impl ProjectFiles {
    /// Whether the running job is an open or import, which [`Self::abandon`] can release.
    pub(crate) fn abandonable(&self) -> bool {
        self.job.as_ref().is_some_and(|job| ABANDONABLE.contains(&job.operation))
    }

    /// The `file.operation.id` of the running open or import that [`Self::abandon`] would
    /// release, or `None` when no job runs or the running job is a save.
    pub(crate) fn abandonable_operation(&self) -> Option<u64> {
        self.abandonable().then_some(self.completed + 1)
    }

    /// Stop waiting for the running open or import and return the notice to show. Its receiver moves to
    /// the stalled list, so a late result is never adopted; the current project and history are
    /// unchanged. Inspection reports the job `abandoned`. Refused for saves.
    ///
    /// A live client passes the `file.operation.id` it observed, so a job that replaced it is
    /// never abandoned by mistake; the person in the Close Project wait passes `None`. Refused
    /// once [`MAX_STALLED`] abandoned workers still run; that wait also offers Close without
    /// waiting, so the limit never keeps anyone from quitting.
    pub(crate) fn abandon(&mut self, expected: Option<u64>) -> Result<String, String> {
        match &self.job {
            None => return Err("No file operation is running.".into()),
            Some(_) if expected.is_some_and(|id| id != self.completed + 1) => {
                return Err(format!("File operation {} is no longer running.", expected.unwrap_or_default()));
            }
            Some(job) if !ABANDONABLE.contains(&job.operation) => {
                return Err(
                    "A save can't be abandoned while it may still be writing. Wait for it, or close PCBCraft without waiting in the editor.".into()
                );
            }
            Some(_) => {}
        }
        self.release_stalled();
        if self.stalled.len() >= MAX_STALLED {
            return Err("Too many earlier opens, imports or template reads are still stalled. Wait for one to end, or restart PCBCraft.".into());
        }
        let Job { receiver, operation, destination, .. } = self.job.take().ok_or("No file operation is running.")?;
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(cancel) = self.picker_cancel.take() {
            self.import_progress = None;
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        // The EasyEDA converter checks for this between steps, so the abandoned worker ends early.
        if operation == "import_easyeda"
            && let Some(progress) = self.easyeda_progress.take()
        {
            progress.cancel();
        }
        self.stalled.push(receiver);
        let notice = if operation == "import_kicad" {
            "KiCad import canceled. The current project is unchanged."
        } else if operation == "import_easyeda" {
            "EasyEDA import canceled. The current project is unchanged."
        } else {
            "Stopped waiting for the open. The current project is unchanged."
        };
        self.completed += 1;
        self.last =
            Some(Finished { operation, status: "abandoned", path: destination, error: Some(notice.to_owned()), duplicate_references: Vec::new() });
        Ok(notice.to_owned())
    }

    /// Forget abandoned workers that ended, dropping any late result (a whole decoded project)
    /// at once rather than holding it for the session. Called on every frame's poll.
    pub(super) fn release_stalled(&mut self) {
        self.stalled.retain(|worker| matches!(worker.try_recv(), Err(TryRecvError::Empty)));
    }
}
