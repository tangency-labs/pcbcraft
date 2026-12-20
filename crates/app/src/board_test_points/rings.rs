//! Rings round the pads and vias marked as test points, drawn over the copper of a board view.
use crate::{canvas_camera::Camera, editor_view::BoardState};
use egui::{Painter, Pos2, Rect};
use pcbcraft_chrome::board::test_point_ring;
use pcbcraft_engine::{
    board::{
        test_points::{Flags, Sides},
        view::{BoardView, FootprintView, PadView},
    },
    schematic::{GRID_NM, Point},
};
use uuid::Uuid;

/// Room round the visible canvas in which a ring can still reach into it, beyond its own land.
const REACH: f32 = 8.;

/// The rings of one frame: only those in view, on a face whose copper layer is shown.
pub(crate) struct Rings {
    /// Whether marks on the top and on the bottom face are drawn.
    shown: [bool; 2],
    /// The copper layers of the two faces, absent without a layer setup.
    layers: [Option<Uuid>; 2],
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
        shown.contains(&true).then(|| Self { shown, layers: faces, purpose, rings: Vec::new() })
    }

    /// The shown faces, top and bottom, that a drawn purpose marks.
    fn faces(&self, flags: Flags) -> [bool; 2] {
        let marks = [("assembly", flags.assembly), ("fabrication", flags.fabrication)];
        let mut faces = [false; 2];
        for sides in marks.into_iter().filter(|(purpose, _)| self.purpose.is_none_or(|only| only == *purpose)).filter_map(|(_, sides)| sides) {
            faces[0] |= self.shown[0] && sides != Sides::Bottom;
            faces[1] |= self.shown[1] && sides != Sides::Top;
        }
        faces
    }

    /// The center and width to ring a marked pad at: its widest land on the `faces` to draw, since
    /// a padstack can give each face its own, or the shared land without a layer setup.
    fn land(&self, pad: &PadView, faces: [bool; 2]) -> (Point, i64) {
        let narrow = |size: (i64, i64)| size.0.min(size.1);
        let lands = faces.into_iter().zip(self.layers).filter(|(drawn, _)| *drawn).filter_map(|(_, layer)| pad.copper_land_on(layer?));
        lands.map(|land| (land.center, narrow(land.size_nm))).max_by_key(|(_, width)| *width).unwrap_or_else(|| (pad.center, narrow(pad.size_nm)))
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
            let faces = marks.get(&pad.number).map_or([false; 2], |flags| self.faces(*flags));
            if faces.contains(&true) && crate::board_canvas::pad_visible(pad, board, &state.hidden_layers) {
                let (center, width) = self.land(pad, faces);
                self.push(center, width, camera, rect);
            }
        }
    }

    /// Ring the marked vias where the canvas draws them, previewed moves included.
    pub(crate) fn vias(&mut self, board: BoardView<'_>, state: &BoardState, camera: &Camera, rect: Rect) {
        for via in board.vias() {
            if self.faces(via.test_points).contains(&true) {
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
