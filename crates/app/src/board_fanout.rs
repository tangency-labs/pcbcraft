//! Review the shared fan-out dry run on the canvas. Only a matching validated edit can publish.
use crate::{
    Dialog, PcbApp, ViewInput,
    board_drc::jobs::{Queue, Request},
    editor_view::BoardState,
};
use pcbcraft_chrome::{controls, shell};
use pcbcraft_engine::{
    FANOUT_PADS,
    board::{correspondence::Source, track::preparation::CopperEditJob, view::BoardTarget, work},
    schematic::{GRID_NM, Point},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// Use only this pane's selection, never the hovered pad or cross-probe highlights.
/// Selected reference text counts as another selection, so it hides the action in both forms.
pub(super) fn selection(state: &BoardState, board: BoardTarget, inspection: &[Source]) -> Option<Value> {
    if state.reference.selected.is_some() {
        return None;
    }
    if inspection.is_empty() {
        return Some(json!({"board":board.board,"footprint":crate::board_clipboard::single_footprint(state)?}));
    }
    if crate::board_clipboard::any_selected(state) {
        return None;
    }
    let mut pads = Vec::new();
    for source in inspection {
        let Source::Pad(target) = source else { return None };
        if target.board != board {
            return None;
        }
        let address = target.pad.inspect();
        pads.push(json!({"footprint":address["footprint"],"pad":address["pad"]}));
    }
    Some(json!({"board":board.board,"pads":pads}))
}

/// The portion of the command report needed for review. Missing geometry fails closed.
#[derive(Deserialize)]
struct Preview {
    proposal_hash: String,
    fanned: Vec<Placement>,
    refused: Vec<Refusal>,
}

#[derive(Deserialize)]
struct Placement {
    pad: Address,
    net: Option<String>,
    stub: Stub,
    via: Via,
}
#[derive(Deserialize)]
struct Stub {
    layer: String,
    start: Point,
    end: Point,
    width_nm: i64,
}
#[derive(Deserialize)]
struct Via {
    at: Point,
    diameter_nm: i64,
    drill_nm: i64,
}
#[derive(Deserialize)]
struct Address {
    footprint: String,
    pad: String,
}
#[derive(Deserialize)]
struct Refusal {
    pad: Address,
    message: String,
}

/// The dry run and the subsequent apply share both the input authority and request order.
pub(super) struct Edit {
    pub(super) source: ViewInput,
    snapshot: work::Source,
    params: Value,
    queue: Queue<CopperEditJob>,
    preview: Option<Preview>,
    error: Option<String>,
}

impl std::fmt::Debug for Edit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fanout").field("source", &self.source).finish_non_exhaustive()
    }
}

impl Edit {
    pub(crate) fn dismiss_target(&self) -> String {
        format!("fanout:{}:cancel", self.source.view().0)
    }

    pub(super) fn current(&self, session: &pcbcraft_engine::Session) -> bool {
        self.snapshot.is_current(session)
    }

    pub(super) fn paint_canvas(&self, painter: &egui::Painter, rect: egui::Rect, camera: &crate::canvas_camera::Camera, hidden: &BTreeSet<String>) {
        let Some(preview) = &self.preview else { return };
        let color = pcbcraft_chrome::Tokens::get().accent;
        let scale = camera.unit_step() / GRID_NM as f32;
        for Placement { stub, via, .. } in &preview.fanned {
            if !hidden.contains(&stub.layer) {
                let ends = [stub.start, stub.end].map(|p| camera.screen(p, rect));
                painter.line_segment(ends, egui::Stroke::new((stub.width_nm as f32 * scale).max(2.), color));
            }
            let outer = (via.diameter_nm as f32 * scale * 0.5).max(3.);
            let inner = outer * via.drill_nm as f32 / via.diameter_nm as f32;
            painter.circle_stroke(camera.screen(via.at, rect), (inner + outer) * 0.5, egui::Stroke::new((outer - inner).max(1.), color));
        }
    }
}

impl PcbApp {
    pub(super) fn begin_fanout(&mut self, mut params: Value) {
        if !matches!(self.dialog, Dialog::None) {
            return;
        }
        let Some(source) = self.views.active.control_input(&self.session) else { return };
        params["expected_revision"] = json!(source.revision);
        params["dry_run"] = json!(true);
        match self.session.prepare_copper_edit(FANOUT_PADS, &params) {
            Ok(job) => {
                let snapshot = job.source().clone();
                let mut queue = Queue::default();
                queue.submit(Request { id: 0, job });
                self.message = None;
                self.dialog = Dialog::Fanout(Box::new(Edit { source, snapshot, params, queue, preview: None, error: None }));
            }
            Err(error) => self.message = Some(error.to_string()),
        }
    }

    pub(super) fn fanout_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        let current = self.views.view(edit.source.view()).is_some_and(|view| view.control_input(&self.session) == Some(edit.source))
            && edit.current(&self.session);
        let mut ready = None;
        if let Some(completion) = edit.queue.poll() {
            match completion.report {
                Ok(Some(Ok(prepared))) => {
                    let report = prepared.report().map_or(&Value::Null, |r| &r["fanout"]);
                    if let Some(preview) = &edit.preview {
                        if prepared.is_effectful() && report["proposal_hash"].as_str() == Some(preview.proposal_hash.as_str()) {
                            ready = Some(prepared);
                        } else {
                            edit.error = Some("The proposal changed. Cancel and preview again.".into());
                        }
                    } else {
                        match serde_json::from_value(report.clone()) {
                            Ok(preview) => edit.preview = Some(preview),
                            Err(error) => edit.error = Some(error.to_string()),
                        }
                    }
                }
                Ok(Some(Err(error))) => edit.error = Some(error.to_string()),
                Ok(None) => edit.error = Some("Fan-out was canceled.".into()),
                Err(message) => edit.error = Some(message),
            }
            self.repaint_editors(ctx);
        }
        let busy = edit.queue.busy() || ready.is_some();
        let can_apply = current && !busy && edit.error.is_none() && edit.preview.as_ref().is_some_and(|p| !p.fanned.is_empty());
        let (mut accept, mut cancel) = (false, false);
        let closing = shell::dialog_width(ctx, "fanout_dialog", "Fan out to planes", 460., |ui| {
            if !current {
                ui.label(shell::error("The board or view changed. Cancel and preview again."));
            } else if let Some(error) = &edit.error {
                ui.label(shell::error(error.as_str()));
            } else if let Some(preview) = &edit.preview {
                ui.label(format!("{} proposed, {} refused", preview.fanned.len(), preview.refused.len()));
                ui.label("Placement checks zone outlines, not filled islands. Check connections after refilling.");
                egui::ScrollArea::vertical().max_height(200.).show(ui, |ui| {
                    for row in &preview.refused {
                        ui.label(format!("{} pad {}: {}", row.pad.footprint, row.pad.pad, row.message));
                    }
                    for row in &preview.fanned {
                        ui.label(format!("{} pad {}: {}", row.pad.footprint, row.pad.pad, row.net.as_deref().unwrap_or("Unnamed net")));
                    }
                });
                ui.label(format!("Proposal: {}", preview.proposal_hash));
            }
            if busy {
                ui.label(if edit.preview.is_some() { "Validating fan-out…" } else { "Planning fan-out…" });
            }
            ui.horizontal(|ui| {
                accept = controls::named_button(ui, can_apply, "Apply", format!("fanout:{}:ok", edit.source.view().0)).clicked();
                cancel = controls::named_button(ui, true, "Cancel", edit.dismiss_target()).clicked();
            });
        });
        // Even on the frame validation finishes, dismissal wins over publication.
        if closing || cancel {
            edit.queue.cancel();
            self.repaint_editors(ctx);
            return;
        }
        if current && let Some(prepared) = ready {
            match self.session.commit_copper_edit(prepared) {
                Ok(_) => {
                    self.views.sync(&self.session);
                    self.message = None;
                    self.file_notice = None;
                    self.repaint_editors(ctx);
                    return;
                }
                Err(error) => edit.error = Some(error.to_string()),
            }
        } else if accept && can_apply {
            edit.params["dry_run"] = json!(false);
            match self.session.prepare_copper_edit(FANOUT_PADS, &edit.params) {
                Ok(job) => edit.queue.submit(Request { id: 1, job }),
                Err(error) => edit.error = Some(error.to_string()),
            }
        }
        if edit.queue.busy() {
            ctx.request_repaint_after(std::time::Duration::from_millis(8));
        }
        self.dialog = Dialog::Fanout(edit);
    }
}
