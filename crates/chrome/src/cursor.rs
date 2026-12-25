//! Original canvas cursors, drawn in logical points for the current interface scale.

use crate::{Tokens, theme};
use egui::{Color32, Painter, Pos2, Rect, Stroke, vec2};

/// How the PCB canvas marks the pointer. Unknown saved choices fall back to the small cross
/// without discarding unrelated preferences.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Crosshair {
    /// Two thin lines through the snapped point, across the whole canvas.
    FullWindow,
    /// The tool's own small cross, or the system pointer when no tool draws one.
    #[default]
    #[serde(other)]
    Small,
}

/// Draw the full-window crosshair: one horizontal and one vertical line through `at`, from edge
/// to edge of `canvas`, in the canvas scheme's cursor colour. The lines are one point wide, so
/// the geometry under them stays readable. A painter clipped to the canvas keeps them inside it.
pub fn full_window(painter: &Painter, canvas: Rect, at: Pos2) {
    let stroke = Stroke::new(1.0, crate::canvas_scheme::active().cursor);
    painter.hline(canvas.x_range(), at.y, stroke);
    painter.vline(at.x, canvas.y_range(), stroke);
}

/// Draw the wiring crosshair at the live `pointer` and mark `target`, where a click lands.
/// The crosshair follows every pointer movement, so the cursor never waits for the next grid
/// point. `connected` rings an existing connection target at `target`. Otherwise a small dot marks
/// the snapped free point, and it sits in the crosshair gap when the two coincide. The canvas
/// color under-stroke keeps both readable over geometry in either theme.
pub fn wire(painter: &Painter, pointer: Pos2, target: Pos2, connected: bool) {
    let t = Tokens::drawing();
    drawing(painter, pointer, target, connected, t.schematic_wire, t.canvas);
}

/// Draw the live routing crosshair and distinguish a copper contact from a free click target, in
/// the canvas scheme's cursor colour.
pub fn track(painter: &Painter, pointer: Pos2, target: Pos2, connected: bool) {
    let s = crate::canvas_scheme::active();
    drawing(painter, pointer, target, connected, s.cursor, s.background);
}

/// Draw the no-connect cursor with the cross centered on the active placement point.
/// The caller hides the system arrow; this geometry never creates an electrical connection.
pub fn no_connect(painter: &Painter, center: Pos2) {
    let t = Tokens::drawing();
    for stroke in [Stroke::new(4.5, t.canvas), Stroke::new(2., t.accent)] {
        for (from, to) in [(vec2(-16., -16.), vec2(16., 16.)), (vec2(-16., 16.), vec2(16., -16.))] {
            painter.line_segment([center + from, center + to], stroke);
        }
    }
}

/// Paint the shared crosshair at the pointer and the ring or dot at the resolved target.
fn drawing(painter: &Painter, pointer: Pos2, target: Pos2, connected: bool, ink: Color32, canvas: Color32) {
    let arm = theme::WIRE_CURSOR_ARM;
    let gap = theme::WIRE_CURSOR_GAP;
    for stroke in [Stroke::new(3.5, canvas), Stroke::new(1.5, ink)] {
        for (a, b) in [
            (vec2(-arm, 0.0), vec2(-gap, 0.0)),
            (vec2(gap, 0.0), vec2(arm, 0.0)),
            (vec2(0.0, -arm), vec2(0.0, -gap)),
            (vec2(0.0, gap), vec2(0.0, arm)),
        ] {
            painter.line_segment([pointer + a, pointer + b], stroke);
        }
    }
    if connected {
        painter.circle_stroke(target, theme::WIRE_CURSOR_TARGET_RADIUS, Stroke::new(1.5, ink));
    } else {
        painter.circle(target, theme::WIRE_CURSOR_SNAP_RADIUS, ink, Stroke::new(1.0, canvas));
    }
}
