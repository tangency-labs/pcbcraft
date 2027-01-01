//! One detached native codec worker. Its receiver carries no publication authority.
use pcbcraft_engine::library::sources::lifecycle::{AdoptionJob, PreparedAdoption};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, TryRecvError},
};

static BUSY: AtomicBool = AtomicBool::new(false);

struct Permit;
impl Drop for Permit {
    /// Return the slot after completion, abort, thread spawn failure or panic.
    fn drop(&mut self) {
        BUSY.store(false, Ordering::Release);
    }
}

#[derive(Debug)]
pub(super) struct Adoption {
    stop: Arc<AtomicBool>,
    result: mpsc::Receiver<Result<PreparedAdoption, String>>,
}

impl Adoption {
    /// Start one validation at a time, even if a closed dialog's last codec batch is still running.
    pub(super) fn start(mut job: AdoptionJob, ctx: egui::Context) -> Result<Self, String> {
        if BUSY.swap(true, Ordering::AcqRel) {
            return Err("An earlier lifecycle validation is still stopping. Try again shortly.".into());
        }
        let permit = Permit;
        let stop = Arc::new(AtomicBool::new(false));
        let canceled = stop.clone();
        let (send, result) = mpsc::channel();
        let viewport = ctx.viewport_id();
        std::thread::Builder::new()
            .name("pcbcraft-lifecycle".into())
            .spawn(move || {
                let outcome = loop {
                    if canceled.load(Ordering::Acquire) {
                        break None;
                    }
                    match job.step() {
                        Ok(None) => {}
                        Ok(Some(prepared)) => break Some(Ok(prepared)),
                        Err(error) => break Some(Err(error.to_string())),
                    }
                };
                drop(job);
                drop(permit);
                if let Some(outcome) = outcome
                    && !canceled.load(Ordering::Acquire)
                {
                    let _ = send.send(outcome);
                }
                drop(send);
                ctx.request_repaint_of(viewport);
            })
            .map_err(|error| format!("Could not start lifecycle validation: {error}"))?;
        Ok(Self { stop, result })
    }

    /// Poll without waiting; a disconnected worker cannot authorize publication.
    pub(super) fn poll(&mut self) -> Result<Option<PreparedAdoption>, String> {
        match self.result.try_recv() {
            Ok(result) => result.map(Some),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err("Lifecycle validation stopped before returning a result".into()),
        }
    }
}

impl Drop for Adoption {
    /// Closing or replacing a dialog signals cancellation and discards the sole receive endpoint.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project_lifecycle::tests::fixture;
    use pcbcraft_engine::library::sources::lifecycle;
    use serde_json::json;
    use std::time::{Duration, Instant};

    /// Exercise the real desktop worker and require an explicit owner commit of its result.
    #[test]
    fn native_adoption_worker_never_publishes() {
        let mut h = crate::tests::harness();
        let app = h.state_mut();
        app.session.apply("project.new", &json!({})).unwrap();
        let (_, _, pin, _) = fixture(app);
        let revision = app.session.revision();
        let request = json!({"library":pin.address.library,"assertion":pin.address.id,
            "assertion_revision":pin.address.revision,"digest":pin.digest().unwrap(),"expected_revision":revision});
        let job = app.session.prepare_lifecycle_adoption(request).unwrap();
        let mut worker = Adoption::start(job, egui::Context::default()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let prepared = loop {
            if let Some(prepared) = worker.poll().unwrap() {
                break prepared;
            }
            assert!(Instant::now() < deadline, "lifecycle validation worker did not finish");
            std::thread::sleep(Duration::from_millis(1));
        };
        assert_eq!(app.session.revision(), revision);
        assert!(app.session.project().unwrap().lifecycle().is_empty());
        assert!(app.session.available(lifecycle::ADOPT));
        assert_eq!(app.session.commit_lifecycle_adoption(prepared).unwrap()["revision"], json!(revision + 1));
    }
}
