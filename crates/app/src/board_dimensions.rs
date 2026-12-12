//! Placement dimensions and alignment relations drawn over the PCB canvas. What is shown is view
//! state; the rows themselves are the board's authored relations, read live from the engine.

use crate::{canvas_camera::Camera, editor_view::BoardState};
use egui::{Painter, Rect, Vec2, vec2};
use pcbcraft_chrome::units;
use pcbcraft_engine::board::view::{BoardView, PlacementDimension};

/// Screen distance between a dimension without a stored label position and its picks.
const OFFSET: f32 = 18.;

/// Paint the live dimensions and relations this view shows. When both are hidden nothing is
/// resolved, and a board without relations returns from the engine at once.
pub(super) fn paint(p: &Painter, rect: Rect, camera: &Camera, view: BoardView<'_>, state: &BoardState, unit: units::Unit) {
    let (dimensions, relations) = (state.dimensions_visible(), state.relations_visible());
    if !dimensions && !relations {
        return;
    }
    let screen = |point| camera.screen(point, rect);
    for row in view.placement_dimensions() {
        match row.value_nm {
            None if relations => pcbcraft_chrome::board::placement_relation(p, screen(row.anchors[0]), screen(row.anchors[1])),
            Some(value) if dimensions => {
                let ends = row.ends.map(screen);
                let label = units::label(value, unit);
                let label = if row.driving { label } else { format!("({label})") };
                let offset = offset(&row, ends, screen);
                pcbcraft_chrome::board::placement_dimension(p, row.anchors.map(screen), ends, offset, &label, row.driving);
            }
            _ => {}
        }
    }
}

/// How far the value line sits from its picks on screen: through the stored label position when
/// there is one, otherwise a fixed distance above the picks (left of them for a vertical line).
fn offset(row: &PlacementDimension, [a, b]: [egui::Pos2; 2], screen: impl Fn(pcbcraft_engine::schematic::Point) -> egui::Pos2) -> Vec2 {
    let direction = (b - a).normalized();
    let direction = if direction.is_finite() && direction.length_sq() > 0. { direction } else { vec2(1., 0.) };
    let across = vec2(direction.y, -direction.x);
    // Point the default side up the screen, or left when the line is vertical.
    let across = if across.y > 0. || (across.y == 0. && across.x > 0.) { -across } else { across };
    row.label.map_or(across * OFFSET, |label| across * (screen(label) - a).dot(across))
}
