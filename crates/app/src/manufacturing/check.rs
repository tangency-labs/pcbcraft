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
pub(crate) struct Checks {
    job: Option<Job>,
    /// Holds the next worker until the test drops the sending end; see [`Checks::hold_next`].
    #[cfg(test)]
    hold: Option<Receiver<()>>,
}

impl Checks {
    /// Whether a check is running anywhere.
    pub(super) fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// Keep the next check's worker from comparing anything until the returned sender is dropped,
    /// so a test chooses whether the check or a replacement package finishes first.
    #[cfg(test)]
    pub(crate) fn hold_next(&mut self) -> mpsc::Sender<()> {
        let (release, hold) = mpsc::channel();
        self.hold = Some(hold);
        release
    }

    /// Whether the running check belongs to this pane binding.
    pub(super) fn checking(&self, owner: crate::ViewId, binding: &Arc<()>) -> bool {
        self.job.as_ref().is_some_and(|job| job.owner == owner && Weak::ptr_eq(&job.binding, &Arc::downgrade(binding)))
    }

    /// Run `prepared` against `package` on a worker thread. Fails while another check runs or when
    /// the thread cannot start, and never falls back to the calling thread: the comparison can
    /// take seconds and cannot be interrupted. The browser has no threads, so
    /// [`crate::PcbApp::check_package_connectivity`] refuses there before preparing anything.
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
        #[cfg(test)]
        let hold = self.hold.take();
        let (ctx, checked) = (ctx.clone(), package.clone());
        std::thread::Builder::new()
            .name("fabrication-connectivity".into())
            .spawn(move || {
                #[cfg(test)]
                if let Some(hold) = hold {
                    let _ = hold.recv();
                }
                let _ = send.send(prepared.run(&checked.package));
                ctx.request_repaint();
            })
            .map_err(|error| format!("Could not start the connectivity check: {error}"))?;
        self.job = Some(Job { owner, binding: Arc::downgrade(binding), package, revision, result });
        Ok(())
    }

    /// Deliver at most one finished check. A worker that stopped without a report is a failure;
    /// a check whose pane was closed is dropped.
    pub(super) fn poll(&mut self) -> Option<Finished> {
        let job = self.job.as_ref()?;
        let report = match job.result.try_recv() {
            Ok(report) => Ok(report),
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err("The connectivity check stopped before it completed.".into()),
        };
        let job = self.job.take()?;
        Some(Finished { owner: job.owner, binding: job.binding.upgrade()?, package: job.package, revision: job.revision, report })
    }
}
