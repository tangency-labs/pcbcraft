//! The place where a matching group member's route measurement stops, marked on the board from
//! the Matching groups report. The engine reports the place with the member
//! (`pcb.matching_group_report`, `faults`); this module only selects, frames and draws it.

use crate::{
    PcbApp,
    board_drc::finding_selection,
    editor_view::{ViewId, Workspace},
};
use egui::Rect;
use pcbcraft_engine::{
    board::{clipboard::BoardSelection, correspondence::Source, view::BoardTarget},
    schematic::Point,
};
use serde::Deserialize;
use serde_json::Value;

/// One `faults` entry of a report row.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
struct Fault {
    kind: String,
    points: Vec<Point>,
    pads: Vec<Pad>,
    objects: Vec<String>,
}

/// A pad address in the report.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
struct Pad {
    footprint: String,
    pad: String,
}

/// The marked place of one board view. It is view state only: nothing is stored in the project.
#[derive(Clone, Debug)]
pub(crate) struct Mark {
    /// Each fault's points, and whether a line joins them (the two ends of a gap).
    places: Vec<(Vec<Point>, bool)>,
    target: BoardTarget,
    revision: u64,
    /// What the mark selected; choosing anything else dismisses it.
    selection: BoardSelection,
    /// The inspected pads and symbols when the mark was set; picking a pad changes only these.
    inspection: Vec<Source>,
}

impl Mark {
    /// The places to draw while `target` is the marked board at the same `revision` and
    /// `selection` and `inspection` are still what the mark left selected; otherwise none.
    pub(crate) fn places(&self, target: BoardTarget, revision: u64, selection: &BoardSelection, inspection: &[Source]) -> &[(Vec<Point>, bool)] {
        let applies = self.target == target && self.revision == revision && self.selection == *selection && self.inspection == inspection;
        if applies { &self.places } else { &[] }
    }
}

/// The readable faults of a report row. An entry this build cannot read is left out.
fn faults(row: &Value) -> Vec<Fault> {
    row["faults"].as_array().into_iter().flatten().filter_map(|fault| serde_json::from_value(fault.clone()).ok()).collect()
}

/// Whether a report row names a place to show.
pub(crate) fn located(row: Option<&Value>) -> bool {
    row.is_some_and(|row| faults(row).iter().any(|fault| !(fault.points.is_empty() && fault.pads.is_empty() && fault.objects.is_empty())))
}

impl PcbApp {
    /// Mark where the measurement of a report `row` stops on the board of view `id`: select the
    /// copper and pads involved, as far as the view's selection filters allow, frame them with
    /// the fault's points, and keep the points marked until Escape, another selection or a board
    /// change. Does nothing when `id` is not the active view, when it does not show a board
    /// (a schematic view keeps its board's target), or when the row names no place. The project never changes.
    pub(crate) fn show_route_fault(&mut self, id: ViewId, row: &Value) {
        let faults = faults(row);
        if self.views.active.id() != id || self.views.active.workspace != Workspace::Board || faults.is_empty() {
            return;
        }
        let Some(target) = self.views.active.board.target else { return };
        let Some(board) = self.session.project().and_then(|project| project.board_view(target)) else { return };
        let items: Vec<String> = faults
            .iter()
            .flat_map(|fault| fault.objects.iter().cloned().chain(fault.pads.iter().map(|pad| format!("{}:{}", pad.footprint, pad.pad))))
            .collect();
        let camera = &self.views.active.camera;
        let bounds = faults
            .iter()
            .flat_map(|fault| &fault.points)
            .fold(camera.board_finding_bounds(board, &items), |bounds, at| bounds.union(Rect::from_pos(camera.screen(*at, Rect::ZERO))));
        let mut selection = finding_selection(&items, board);
        let filters = self.views.active.filters;
        let excluded = filters.retain_board(board, &mut selection);
        #[cfg(not(target_arch = "wasm32"))]
        self.views.active.board.compare.leave_earlier();
        self.select_board_items(selection);
        let revision = self.session.revision();
        let Some(project) = self.session.project() else { return };
        let view = &mut self.views.active;
        view.board.filter_hint = filters.excluded_hint(Workspace::Board, excluded);
        view.board.route_fault = Some(Mark {
            places: faults.into_iter().map(|fault| (fault.points, fault.kind == "gap")).collect(),
            target,
            revision,
            selection: crate::board_clipboard::selection(&view.board, project),
            inspection: view.inspection.clone(),
        });
        view.camera.request_frame(bounds);
    }
}
