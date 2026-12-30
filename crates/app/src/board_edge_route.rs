//! Explicit straight-edge placement; all coordinates and clearance authority come from the engine.
use crate::{
    Dialog, PcbApp,
    board_drc::jobs::{Queue, Request},
    editor_view::ViewInput,
};
use pcbcraft_chrome::{automation, controls, properties, shell};
use pcbcraft_engine::{
    board::{
        drawing::Drawing,
        route::{EDGE_ROUTE_UNAVAILABLE, PLAN_EDGE_ROUTE},
        setup::LayerPurpose,
        track::{MAX_WIDTH_NM, MIN_WIDTH_NM, preparation::CopperEditJob},
    },
    schematic::Point,
};
use serde_json::{Value, json};
use uuid::Uuid;

/// Keep authored indices, including the closing edge of a two-vertex semicircle.
#[derive(Debug)]
struct Guide {
    drawing: Drawing,
    first_straight: usize,
}

impl Guide {
    /// Capture `drawing` and the index of its first straight edge, returning `None` when every
    /// edge of the drawing is a circular arc (no straight edge exists).
    fn new(drawing: Drawing) -> Option<Self> {
        let first_straight = (0..drawing.points.len()).find(|&i| !drawing.arcs.iter().any(|arc| arc.edge == i))?;
        Some(Self { drawing, first_straight })
    }
}

/// Revision-bound draft state for previewing and placing one straight edge-parallel track.
#[derive(Debug)]
pub(super) struct Draft {
    pub(super) source: ViewInput,
    queue: Queue<CopperEditJob>,
    generation: u64,
    board: Uuid,
    layer: Uuid,
    guides: Vec<Guide>,
    guide: usize,
    edge: usize,
    start: u16,
    end: u16,
    left: bool,
    width: i64,
    offset: i64,
    plan: Option<Value>,
    error: Option<String>,
}

/// Round the requested fraction to its nearest grid cell, including on coprime-slope edges.
fn extent(a: Point, b: Point, part: u16) -> Point {
    let (dx, dy) = (b.x_nm - a.x_nm, b.y_nm - a.y_nm);
    let step = |d: i64| (d.abs() * i64::from(part) + 500) / 1000 * d.signum();
    Point { x_nm: a.x_nm + step(dx), y_nm: a.y_nm + step(dy) }
}

impl Draft {
    /// Build the exact `pcb.plan_edge_route` parameter payload from the captured view and form fields.
    fn params(&self) -> Value {
        let guide = &self.guides[self.guide].drawing;
        let a = guide.points[self.edge];
        let b = guide.points[(self.edge + 1) % guide.points.len()];
        json!({"board":self.board,"expected_revision":self.source.revision,"drawing":guide.id,"edge_index":self.edge,
            "layer":self.layer,"from":extent(a,b,self.start),"to":extent(a,b,self.end),"side":if self.left { "left" } else { "right" },
            "width_nm":self.width,"offset_nm":self.offset})
    }
}

impl PcbApp {
    /// Capture the active copper layer, closed Board Outline guides, and board revision to open
    /// the straight-edge route dialog without editing the project.
    pub(super) fn begin_board_edge_route(&mut self) {
        if let Some(reason) = EDGE_ROUTE_UNAVAILABLE {
            self.message = Some(reason.into());
            return;
        }
        let view = &self.views.active;
        let Some(source) = view.input(&self.session) else { return };
        let Some(board) = view.board.target.and_then(|target| self.session.project()?.board_view(target)) else { return };
        let Some(layer) = view.board.active_layer.as_deref().and_then(|id| Uuid::parse_str(id).ok()) else { return };
        let layers = board.layers();
        if !layers.iter().any(|l| l.id == layer && l.purpose == LayerPurpose::Copper) {
            return;
        }
        let outlines: std::collections::BTreeSet<_> = layers.iter().filter(|l| l.purpose == LayerPurpose::Outline).map(|l| l.id).collect();
        let guides: Vec<_> = board.drawings().into_iter().filter(|d| d.closed && outlines.contains(&d.layer)).filter_map(Guide::new).collect();
        if guides.is_empty() {
            self.message = Some("Draw a closed Board Outline with a straight edge before following an edge.".into());
            return;
        }
        let selected = view.board.drawing.selection();
        let guide = guides.iter().position(|d| selected.contains(&d.drawing.id)).unwrap_or_default();
        let rules = board.effective_rules().values;
        self.dialog = Dialog::BoardEdgeRoute(Box::new(Draft {
            source,
            queue: Queue::default(),
            generation: 0,
            board: board.target.board,
            layer,
            edge: guides[guide].first_straight,
            guides,
            guide,
            start: 100,
            end: 900,
            left: false,
            width: rules.preferred_track_width_nm,
            offset: rules.edge_clearance_nm.max(500_000),
            plan: None,
            error: None,
        }));
    }

    /// Render the modal preview/placement dialog with stable live automation targets; changing any
    /// input invalidates the cached preview, and cancellation leaves the project unchanged.
    pub(super) fn board_edge_route_dialog(&mut self, ctx: &egui::Context, mut draft: Box<Draft>) {
        let layer = draft.layer.to_string();
        let current = self.views.active.input(&self.session) == Some(draft.source)
            && self.views.active.board.active_layer.as_deref() == Some(layer.as_str())
            && !self.views.active.board.hidden_layers.contains(&layer)
            && !self.files.busy()
            && !self.project_action_pending()
            && !self.parts.is_modal();
        let (mut preview, mut place, mut cancel) = (false, false, false);
        let closing = shell::dialog(ctx, "board_edge_route", "Route Along Board Edge", |ui| {
            ui.label("Select one straight Board Outline edge. Side is relative to the authored edge direction, not the view or the extent order.");
            let old = draft.params();
            let ids: Vec<String> = draft.guides.iter().map(|guide| guide.drawing.id.to_string()).collect();
            let options: Vec<(&str, String)> = ids.iter().enumerate().map(|(index, id)| (id.as_str(), format!("Outline {}", index + 1))).collect();
            let mut selected_outline = ids[draft.guide].clone();
            properties::named_choice(
                ui,
                "Outline",
                egui::Id::unique("edge_route_outline"),
                &mut selected_outline,
                &options,
                "board_edge_route:outline",
            );
            if let Some(index) = ids.iter().position(|id| id == &selected_outline)
                && index != draft.guide
            {
                draft.guide = index;
                draft.edge = draft.guides[index].first_straight;
            }
            let guide = &draft.guides[draft.guide].drawing;
            ui.horizontal(|ui| {
                let label = ui.label("Edge index (from 0)");
                let edge = ui.add(egui::DragValue::new(&mut draft.edge).range(0..=guide.points.len() - 1)).labelled_by(label.id);
                automation::publish(ui, &edge, "board_edge_route:edge");
                let left = ui.selectable_value(&mut draft.left, true, "Left");
                automation::publish(ui, &left, "board_edge_route:side:left");
                let right = ui.selectable_value(&mut draft.left, false, "Right");
                automation::publish(ui, &right, "board_edge_route:side:right");
            });
            let straight = !guide.arcs.iter().any(|arc| arc.edge == draft.edge);
            let a = guide.points[draft.edge];
            let b = guide.points[(draft.edge + 1) % guide.points.len()];
            ui.label(format!("Authored edge: ({}, {}) → ({}, {}) nm", a.x_nm, a.y_nm, b.x_nm, b.y_nm));
            ui.horizontal(|ui| {
                let label = ui.label("From (‰ of edge)");
                let from = ui.add(egui::DragValue::new(&mut draft.start).range(0..=1000)).labelled_by(label.id);
                automation::publish(ui, &from, "board_edge_route:from");
                let label = ui.label("To (‰ of edge)");
                let to = ui.add(egui::DragValue::new(&mut draft.end).range(0..=1000)).labelled_by(label.id);
                automation::publish(ui, &to, "board_edge_route:to");
            });
            ui.horizontal(|ui| {
                let label = ui.label("Track width (nm)");
                let width = ui.add(egui::DragValue::new(&mut draft.width).range(MIN_WIDTH_NM..=MAX_WIDTH_NM)).labelled_by(label.id);
                automation::publish(ui, &width, "board_edge_route:width");
                let label = ui.label("Copper-to-edge gap (nm)");
                let offset =
                    ui.add(egui::DragValue::new(&mut draft.offset).range(0..=pcbcraft_engine::schematic::MAX_CENTER_NM)).labelled_by(label.id);
                automation::publish(ui, &offset, "board_edge_route:offset");
            });
            if old != draft.params() || !current {
                draft.queue.cancel();
                draft.generation = draft.generation.wrapping_add(1);
                draft.plan = None;
                draft.error = None;
            }
            if !current {
                ui.label(shell::error("The source changed. Close and reopen this tool to plan again."));
            } else if !straight {
                ui.label(shell::error("This edge is a circular arc. Select a straight edge."));
            } else if draft.queue.busy() {
                ui.label("Checking copper clearance…");
            } else if let Some(error) = &draft.error {
                ui.label(shell::error(error));
            } else if let Some(plan) = &draft.plan {
                ui.label(format!("Preview gap: {:.3} nm", plan["achieved_offset_nm"].as_f64().unwrap_or_default()));
                let pts = &plan["placement"]["points"];
                ui.label(format!("Centerline: ({}, {}) → ({}, {}) nm", pts[0]["x_nm"], pts[0]["y_nm"], pts[1]["x_nm"], pts[1]["y_nm"]));
            }
            ui.horizontal(|ui| {
                preview = controls::enabled_button(ui, current && straight && !draft.queue.busy(), "Preview edge route").clicked();
                place = controls::enabled_button(ui, current && !draft.queue.busy() && draft.plan.is_some(), "Place edge route").clicked();
                cancel = controls::named_button(ui, true, "Cancel", crate::dialog_target!("board_edge_route", "cancel")).clicked();
            });
        });
        if closing || cancel {
            draft.queue.cancel();
            return;
        }
        // Process Cancel, changed parameters and stale authority before consuming a completion.
        if let Some(done) = draft.queue.poll() {
            if current && done.id == draft.generation && done.source.is_current(&self.session) {
                let result = done.report.and_then(|edit| {
                    let edit = edit.ok_or("Edge route canceled")?.map_err(|err| err.to_string())?;
                    self.session.commit_copper_edit_with_report(edit).map_err(|err| err.to_string())
                });
                match result {
                    Ok((_, Some(report))) => draft.plan = Some(report["edge_route_plan"].clone()),
                    Ok((_, None)) => {
                        self.views.sync(&self.session);
                        self.repaint_editors(ctx);
                        return;
                    }
                    Err(error) => {
                        draft.plan = None;
                        draft.error = Some(error);
                    }
                }
            }
            ctx.request_repaint();
        }
        let request = if current && preview {
            Some(self.session.prepare_copper_edit(PLAN_EDGE_ROUTE, &draft.params()))
        } else if current && place {
            draft.plan.as_ref().map(|plan| self.session.prepare_edge_placement(&plan["placement"]))
        } else {
            None
        };
        if let Some(request) = request {
            draft.error = None;
            draft.plan = None;
            match request {
                Ok(job) => {
                    draft.generation = draft.generation.wrapping_add(1);
                    draft.queue.submit(Request { id: draft.generation, job });
                }
                Err(error) => draft.error = Some(error.to_string()),
            }
            ctx.request_repaint();
        }
        if draft.queue.busy() {
            ctx.request_repaint_after(std::time::Duration::from_millis(8));
        }
        self.dialog = Dialog::BoardEdgeRoute(draft);
    }
}
