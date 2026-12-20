//! Desktop handoff of displaced Save inputs to the optional history writer.

use std::{
    sync::{Arc, mpsc},
    thread::{self, JoinHandle},
    time::SystemTime,
};

use pcbcraft_engine::{Project, persistence::Encoding};
use pcbcraft_storage::history::{self, Previous, Store};
use uuid::Uuid;

use super::{Outcome, SaveFormat, Target};

struct Job {
    project_id: Uuid,
    old: Target,
    saved: Target,
    saved_until: u64,
}

impl Job {
    /// Capture only shared references to validated bytes that the ordinary save displaced.
    fn after_save(previous: Option<(Arc<Project>, Target)>, result: &Result<Outcome, String>) -> Option<Self> {
        let (project, old) = previous?;
        let Ok(Outcome::Saved(saved, _)) = result else { return None };
        if old.path() != saved.target.path() || old.encoding() != saved.target.encoding() {
            return None;
        }
        if old.encoding() == Encoding::Zip && Arc::ptr_eq(old.bytes(), saved.target.bytes()) {
            return None;
        }
        Some(Self { project_id: project.id(), old, saved: saved.target.clone(), saved_until: history::unix_millis(SystemTime::now()) })
    }

    /// Perform comparison, hashing and all filesystem work away from the save worker.
    fn record(self, store: Result<Store, String>) -> Result<(), String> {
        let previous = if self.old.encoding() == Encoding::Zip {
            if self.old.bytes() == self.saved.bytes() {
                return Ok(());
            }
            if let Ok(store) = &store
                && let Some(published) = self.saved.published_archive.as_deref()
                && self.old.path().extension().is_some_and(|extension| extension.eq_ignore_ascii_case("pc"))
            {
                let _ = store.archive_backup(self.old.path(), published, self.old.bytes(), self.saved.bytes());
            }
            Previous::Archive(self.old.bytes())
        } else {
            let (Some(old), Some(saved)) = (self.old.documents(), self.saved.documents()) else { return Ok(()) };
            if old == saved {
                return Ok(());
            }
            Previous::Folder(old)
        };
        store?.record(previous, self.saved_until)
    }
}

/// Two queued jobs plus the running one bound retained snapshots. Resolve the store on the
/// writer thread, never on the Save path.
fn start_writer(store_for: impl Fn(Uuid) -> Result<Store, String> + Send + 'static) -> std::io::Result<(mpsc::SyncSender<Job>, JoinHandle<()>)> {
    let (send, receive) = mpsc::sync_channel::<Job>(2);
    let worker = thread::Builder::new().name("pcbcraft-history".to_owned()).spawn(move || {
        for job in receive {
            let store = store_for(job.project_id);
            let _ = job.record(store);
        }
    })?;
    Ok((send, worker))
}

/// Drop new work rather than waiting for a busy writer.
fn submit(writer: &mpsc::SyncSender<Job>, job: Job) {
    let _ = writer.try_send(job);
}

/// Start the default writer lazily, after a successful save has already been reported.
#[cfg(not(test))]
fn submit_configured(job: Job) {
    static WRITER: std::sync::OnceLock<Option<mpsc::SyncSender<Job>>> = std::sync::OnceLock::new();
    let writer = WRITER.get_or_init(|| start_writer(|id| Store::configured(&id.to_string())).ok().map(|(send, _)| send));
    if let Some(writer) = writer {
        submit(writer, job);
    }
}

/// App tests can use real Save without writing into the configured per-user history. Tests of
/// the writer use a private store explicitly rather than changing process-wide environment.
#[cfg(test)]
fn submit_configured(_: Job) {}

/// Run the normal publication path. Report its result before starting or feeding history.
pub(in crate::project_files) fn save_and_report(
    snapshot: Arc<Project>,
    previous: Option<(Arc<Project>, Target)>,
    format: Option<SaveFormat>,
    send: mpsc::Sender<Result<Outcome, String>>,
    notify: impl FnOnce(),
) {
    let result = super::save(snapshot, previous.as_ref(), format);
    report(result, previous, format, send, notify, submit_configured);
}

/// Deliver the save without consulting history, including when the receiver has closed.
/// Save As (`format.is_some()`) never records the source, even if its old path was deleted.
fn report(
    mut result: Result<Outcome, String>,
    previous: Option<(Arc<Project>, Target)>,
    format: Option<SaveFormat>,
    send: mpsc::Sender<Result<Outcome, String>>,
    notify: impl FnOnce(),
    enqueue: impl FnOnce(Job),
) {
    let job = Job::after_save(previous.filter(|_| format.is_none()), &result);
    if let Ok(Outcome::Saved(saved, _)) = &mut result {
        saved.target.published_archive = None;
    }
    let _ = send.send(result);
    notify();
    if let Some(job) = job {
        enqueue(job);
    }
}

/// Record a real completed save synchronously in a test-owned store.
#[cfg(test)]
pub(super) fn record_for_test(previous: (Arc<Project>, Target), result: &Result<Outcome, String>, root: &std::path::Path) -> Result<(), String> {
    let job = Job::after_save(Some(previous), result).ok_or("Expected a displaced saved version.")?;
    let retention = history::Retention::new(20, 30).ok_or("Invalid test retention.")?;
    let store = Store::new(root, &job.project_id.to_string(), retention);
    job.record(store)
}

#[cfg(test)]
mod tests;
