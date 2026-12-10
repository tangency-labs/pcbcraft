//! A connectivity check runs the copper comparison away from the UI thread and belongs to the
//! review pane and package that started it.
use super::Opened;
use pcbcraft_engine::board::fabrication::review::connectivity::{PreparedCheck, Report};
use std::sync::{
    Arc, Weak,
    mpsc::{self, Receiver, TryRecvError},
};

/// A finished check: the pane and package it belongs to, the session revision its expected nets
/// were read at, and the report or a worker failure.
pub(super) struct Finished {
    pub owner: crate::ViewId,
    pub binding: Arc<()>,
    pub package: Arc<Opened>,
    pub revision: u64,
    pub report: Result<Report, String>,
}

#[derive(Debug)]
struct Job {
    owner: crate::ViewId,
    binding: Weak<()>,
    package: Arc<Opened>,
    revision: u64,
    result: Receiver<Report>,
}

/// At most one connectivity check at a time. The worker owns its package and captured nets, so a
/// closed pane, a replaced package or a later edit never waits for it; the result is offered
/// once and installed only where it still applies.
#[derive(Debug, Default)]
pub(crate) struct Checks(Option<Job>);

impl Checks {
    /// Whether a check is running anywhere.
    pub(super) fn busy(&self) -> bool {
        self.0.is_some()
    }

    /// Whether the running check belongs to this pane binding.
    pub(super) fn checking(&self, owner: crate::ViewId, binding: &Arc<()>) -> bool {
        self.0.as_ref().is_some_and(|job| job.owner == owner && Weak::ptr_eq(&job.binding, &Arc::downgrade(binding)))
    }

    /// Run `prepared` against `package` on a worker thread, or inline in the browser, which has no
    /// threads. Fails while another check runs or when the thread cannot start.
    pub(super) fn start(
        &mut self,
        ctx: &egui::Context,
        owner: crate::ViewId,
        binding: &Arc<()>,
        package: Arc<Opened>,
        revision: u64,
        prepared: PreparedCheck,
    ) -> Result<(), String> {
        if self.busy() {
            return Err("Finish the current connectivity check first.".into());
        }
        let (send, result) = mpsc::sync_channel(1);
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (ctx, package) = (ctx.clone(), package.clone());
            std::thread::Builder::new()
                .name("fabrication-connectivity".into())
                .spawn(move || {
                    let _ = send.send(prepared.run(&package.package));
                    ctx.request_repaint();
                })
                .map_err(|error| format!("Could not start the connectivity check: {error}"))?;
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = send.send(prepared.run(&package.package));
            ctx.request_repaint();
        }
        self.0 = Some(Job { owner, binding: Arc::downgrade(binding), package, revision, result });
        Ok(())
    }

    /// Deliver at most one finished check. A worker that stopped without a report is a failure;
    /// a check whose pane was closed is dropped.
    pub(super) fn poll(&mut self) -> Option<Finished> {
        let job = self.0.as_ref()?;
        let report = match job.result.try_recv() {
            Ok(report) => Ok(report),
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err("The connectivity check stopped before it completed.".into()),
        };
        let job = self.0.take()?;
        Some(Finished { owner: job.owner, binding: job.binding.upgrade()?, package: job.package, revision: job.revision, report })
    }
}
