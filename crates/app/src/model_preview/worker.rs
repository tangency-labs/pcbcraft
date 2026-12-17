//! One app-owned worker slot, retained through completion even after its pane closes.
use super::{Input, Ready, geometry};
use crate::{ViewId, native_viewport};
use eframe::egui_wgpu::RenderState;
use egui::Context;
use std::{sync::mpsc, time::Duration};

type Built = Result<Ready, String>;

struct Job {
    view: ViewId,
    ticket: u64,
    input: Input,
    receive: mpsc::Receiver<Built>,
}

/// At most one file read/kernel job exists per app. Busy panes retry their current selection;
/// superseded selections never enqueue more readers. Dropping the app never joins blocking I/O.
#[derive(Default)]
pub(crate) struct Worker {
    render: Option<RenderState>,
    pending: Option<Job>,
    next_ticket: u64,
    body: std::sync::Arc<std::sync::Mutex<Option<geometry::Body>>>,
}

impl std::fmt::Debug for Worker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelPreviewWorker").field("busy", &self.pending.is_some()).finish_non_exhaustive()
    }
}

impl Worker {
    /// Own a single background slot and an optional native renderer capability.
    pub(crate) fn new(render: Option<RenderState>) -> Self {
        Self { render, ..Self::default() }
    }

    /// Read and verify saved bytes, then build geometry and optional shaders off the UI loop.
    /// A busy worker returns no ticket; the caller retries the latest input, not a queued copy.
    pub(super) fn start(&mut self, ctx: &Context, view: ViewId, input: Input, needs_pipeline: bool) -> Result<Option<u64>, String> {
        if self.pending.is_some() {
            ctx.request_repaint_after(Duration::from_millis(80));
            return Ok(None);
        }
        self.next_ticket = self.next_ticket.checked_add(1).ok_or("STEP preview request counter exhausted.")?;
        let ticket = self.next_ticket;
        let (send, receive) = mpsc::sync_channel(1);
        let captured = input.clone();
        let body = self.body.clone();
        let render = self.render.clone().filter(|_| needs_pipeline);
        let ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        std::thread::Builder::new()
            .name("pcbcraft-model-preview".into())
            .spawn(move || {
                let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let file;
                    let bytes = match &captured.embedded {
                        Some(bytes) => bytes.as_ref(),
                        None => {
                            file = pcbcraft_storage::library::model_assets::read(&captured.root, &captured.record)?;
                            &file[..]
                        }
                    };
                    let mesh = match &captured.package {
                        Some(package) => {
                            let mut cache = body.lock().unwrap_or_else(|e| e.into_inner());
                            let model = match cache.as_ref() {
                                Some(model) if model.record == captured.record => model,
                                _ => cache.insert(geometry::Body::read(bytes, captured.record.clone())?),
                            };
                            geometry::package_mesh(model, package)?
                        }
                        None => geometry::build(bytes, &captured.record)?,
                    };
                    let pipeline = render.as_ref().map(native_viewport::pipeline);
                    Ok(Ready { mesh, pipeline })
                }))
                .unwrap_or_else(|_| Err("The STEP preview stopped before it completed.".into()));
                let _ = send.send(built);
                ctx.request_repaint_of(viewport);
                ctx.request_repaint_of(egui::ViewportId::ROOT);
            })
            .map_err(|error| format!("Could not start STEP preview: {error}"))?;
        self.pending = Some(Job { view, ticket, input, receive });
        Ok(Some(ticket))
    }

    /// Always retire completed/disconnected jobs, even if the original pane no longer exists.
    pub(super) fn poll(&mut self) -> Option<(ViewId, u64, Input, Built)> {
        let job = self.pending.as_ref()?;
        let result = match job.receive.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => Err("The STEP preview worker closed without a result.".into()),
        };
        let job = self.pending.take()?;
        Some((job.view, job.ticket, job.input, result))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn busy_and_disconnected_job_retains_then_releases_the_only_slot() {
        let (app, _temp, inputs) = super::super::tests::fixture();
        let input = inputs[0].clone();
        let view = app.views.active.id();
        let (send, receive) = mpsc::sync_channel(1);
        let mut worker = Worker { pending: Some(Job { view, ticket: 7, input: input.clone(), receive }), ..Worker::default() };
        assert!(worker.start(&Context::default(), view, input, false).unwrap().is_none());
        assert!(worker.poll().is_none());
        drop(send);
        let (_, ticket, _, result) = worker.poll().unwrap();
        assert_eq!(ticket, 7);
        assert!(result.err().unwrap().contains("without a result"));
        assert!(worker.pending.is_none());
    }
}
