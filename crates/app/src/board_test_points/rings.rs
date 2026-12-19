//! Rings round the pads and vias marked as test points, drawn over the copper of a board view.
use crate::{canvas_camera::Camera, editor_view::BoardState};
use egui::{Painter, Pos2, Rect};
use pcbcraft_chrome::board::test_point_ring;
use pcbcraft_engine::{
    board::{
        test_points::{Flags, Sides},
        view::{BoardView, FootprintView},
    },
    schematic::{GRID_NM, Point},
};

/// Room round the visible canvas in which a ring can still reach into it, beyond its own land.
const REACH: f32 = 8.;

/// The rings of one frame: only those in view, on a face whose copper layer is shown.
pub(crate) struct Rings {
    /// Whether marks on the top and on the bottom face are drawn.
    shown: [bool; 2],
    /// The only test whose marks are drawn, as `pcb.set_test_point` names it, or both.
    purpose: Option<&'static str>,
    /// Screen center and land radius of each ring.
    rings: Vec<(Pos2, f32)>,
}

impl Rings {
    /// Start a frame, or `None` while the view hides test points or both outer copper layers. A
    /// face without a copper layer, as on a board without a layer setup, counts as shown. With a
    /// `purpose`, as while the Test Points form is open for it, marks for the other test are left
    /// out: the form does not count them.
    pub(crate) fn new(board: BoardView<'_>, state: &BoardState, purpose: Option<&'static str>) -> Option<Self> {
        if !state.test_points_visible() {
            return None;
        }
        let faces = board.setup().map_or([None; 2], |setup| {
            let mut copper = setup.copper_stack().map(|copper| copper.layer);
            [copper.next(), copper.last()]
        });
        let shown = faces.map(|layer| layer.is_none_or(|layer| !state.hidden_layers.contains(&layer.to_string())));
        shown.contains(&true).then(|| Self { shown, purpose, rings: Vec::new() })
    }

    /// Whether a drawn purpose marks a face that is shown.
    fn draws(&self, flags: Flags) -> bool {
        let [top, bottom] = self.shown;
        let marks = [("assembly", flags.assembly), ("fabrication", flags.fabrication)];
        marks.into_iter().filter(|(purpose, _)| self.purpose.is_none_or(|only| only == *purpose)).filter_map(|(_, sides)| sides).any(|sides| {
            match sides {
                Sides::Top => top,
                Sides::Bottom => bottom,
                Sides::Both => top || bottom,
            }
        })
    }

    /// Keep a ring round a land of `land_nm` unless it lies outside the canvas.
    fn push(&mut self, at: Point, land_nm: i64, camera: &Camera, rect: Rect) {
        let radius = land_radius(land_nm, camera);
        let center = camera.screen(at, rect);
        if in_view(center, radius, rect) {
            self.rings.push((center, radius));
        }
    }

    /// Ring the marked, visible pads of one footprint at the pose the canvas draws it.
    pub(crate) fn footprint(&mut self, board: BoardView<'_>, footprint: &FootprintView<'_>, state: &BoardState, camera: &Camera, rect: Rect) {
        let Some(marks) = board.pad_test_points(&footprint.id) else { return };
        for pad in &footprint.pads {
            if marks.get(&pad.number).is_some_and(|flags| self.draws(*flags)) && crate::board_canvas::pad_visible(pad, board, &state.hidden_layers) {
                self.push(pad.center, pad.size_nm.0.min(pad.size_nm.1), camera, rect);
            }
        }
    }

    /// Ring the marked vias where the canvas draws them, previewed moves included.
    pub(crate) fn vias(&mut self, board: BoardView<'_>, state: &BoardState, camera: &Camera, rect: Rect) {
        for via in board.vias() {
            if self.draws(via.test_points) {
                self.push(state.tracks.shown_via(via), via.diameter_nm, camera, rect);
            }
        }
    }

    /// Draw the collected rings.
    pub(crate) fn paint(self, painter: &Painter) {
        for (center, radius) in self.rings {
            test_point_ring(painter, center, radius, false);
        }
    }
}

/// Whether a ring round a land of `radius` can reach into the canvas.
pub(super) fn in_view(center: Pos2, radius: f32, rect: Rect) -> bool {
    rect.expand(radius + REACH).contains(center)
}

/// The screen radius of a round land.
pub(super) fn land_radius(land_nm: i64, camera: &Camera) -> f32 {
    land_nm as f32 * camera.unit_step() / GRID_NM as f32 / 2.
}
