//! Browser-only execution for the shared card. No path from this state runs a copper Boolean in the page.
use crate::board_drc::jobs::browser_worker::{ReferenceWorker, now_ms};
use pcbcraft_engine::{
    Session,
    board::{
        reference_check::{Job, Report, ZoneWorkerDispatch, ZoneWorkerHost, ZoneWorkerPreparation, ZoneWorkerReport},
        work::Source,
    },
};

// One unit is a zone/row boundary or a capped region and its JS copy. The first unit is
// indivisible. Check both elapsed time and work, so thousands of cheap units need not wait
// one frame each and coarse browser clocks still cannot make one poll unbounded.
const PREP_SLICE_MS: f64 = 2.;
const PREP_UNITS: usize = 64;

pub(super) struct Task {
    worker: ReferenceWorker,
    phase: Phase,
}

enum Phase {
    Preparing(ZoneWorkerPreparation),
    Running(ZoneWorkerHost),
}

impl std::fmt::Debug for Task {
    /// Never print the snapshot, retained fill, or serialized payloads.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebReferenceCheck").field("worker", &self.worker).finish_non_exhaustive()
    }
}

/// Each poll returns the single in-flight task or a terminal result, never a partially evaluated row.
pub(super) enum Poll {
    Pending(Box<Task>),
    Ready(Box<(Source, Report)>),
    Failed(String),
}

impl Task {
    /// Reserve from the same two page-wide worker slots before any region is serialized.
    pub(super) fn start(job: Job) -> Result<Box<Self>, String> {
        let worker = ReferenceWorker::reserve().map_err(|e| e.to_string())?;
        let preparation = job.into_zone_worker().map_err(|e| e.to_string())?;
        Ok(Box::new(Self { worker, phase: Phase::Preparing(preparation) }))
    }

    /// Read the authority captured before preparation, without consulting an updated fill.
    pub(super) fn source(&self) -> &Source {
        match &self.phase {
            Phase::Preparing(p) => p.source(),
            Phase::Running(h) => h.source(),
        }
    }

    /// Retire the browser reservation and any worker immediately when this owner is dropped.
    pub(super) fn cancel(&mut self) {
        use std::sync::atomic::Ordering;
        match &self.phase {
            Phase::Preparing(p) => p.cancellation(),
            Phase::Running(h) => h.cancellation(),
        }
        .store(true, Ordering::Release);
        self.worker.cancel();
    }

    /// Advance bounded preparation or check one worker message. Source is checked by the engine
    /// again when accepting, and the deadline must hold even when the browser throttled its timer.
    pub(super) fn poll(self: Box<Self>, session: &Session) -> Poll {
        self.advance(session).unwrap_or_else(Poll::Failed)
    }

    /// Own the phase through terminal consumption, so a result or failure always retires its slot.
    fn advance(mut self: Box<Self>, session: &Session) -> Result<Poll, String> {
        let started = now_ms();
        self.worker.check_deadline().map_err(|e| e.to_string())?;
        match self.phase {
            Phase::Preparing(mut preparation) => {
                for _ in 0..PREP_UNITS {
                    self.worker.check_deadline().map_err(|e| e.to_string())?;
                    match preparation.advance(session).map_err(|e| e.to_string())? {
                        ZoneWorkerDispatch::Pending => (),
                        ZoneWorkerDispatch::Island(bytes) => self.worker.push(&bytes).map_err(|e| e.to_string())?,
                        ZoneWorkerDispatch::Complete { manifest } => {
                            let host = preparation.into_host().map_err(|e| e.to_string())?;
                            if let Some(manifest) = manifest {
                                self.worker.start(&manifest).map_err(|e| e.to_string())?;
                                self.phase = Phase::Running(host);
                                return Ok(Poll::Pending(self));
                            }
                            return Self::accept(self.worker, host, session, None);
                        }
                    }
                    if now_ms() - started >= PREP_SLICE_MS {
                        break;
                    }
                }
                self.phase = Phase::Preparing(preparation);
                Ok(Poll::Pending(self))
            }
            Phase::Running(host) => match self.worker.poll() {
                None => {
                    self.phase = Phase::Running(host);
                    Ok(Poll::Pending(self))
                }
                Some(result) => Self::accept(self.worker, host, session, Some(result.map_err(|e| e.to_string())?)),
            },
        }
    }

    /// Reattach only original host metadata, precisely once, before yielding visible evidence.
    fn accept(worker: ReferenceWorker, host: ZoneWorkerHost, session: &Session, result: Option<ZoneWorkerReport>) -> Result<Poll, String> {
        worker.check_deadline().map_err(|e| e.to_string())?;
        let (source, report) = host.accept(session, result).map_err(|e| e.to_string())?;
        worker.check_deadline().map_err(|e| e.to_string())?;
        Ok(Poll::Ready(Box::new((source, report))))
    }
}
