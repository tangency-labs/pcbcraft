//! Electrical-type labels on symbol pins, drawn only in the Symbol Editor.
//!
//! Each pin's electrical type is written as a short label beyond the pin's connection point, in
//! line with the lead, so a symbol's directions and supplies can be read from the drawing. This
//! follows the familiar layout of other EDA symbol editors. The labels are editor presentation:
//! they are not part of the symbol, the schematic or any output.

use egui::{Pos2, Vec2, pos2};

/// The label's height as a fraction of the pin-number height, so it reads as secondary text.
pub(super) const HEIGHT_FRACTION: f32 = 0.8;

/// Labels smaller than this many points are skipped, since they would only add clutter.
pub(super) const MIN_FONT_SIZE: f32 = 4.0;

/// The gap between the connection point and the label, as a fraction of the label height.
const GAP_FRACTION: f32 = 0.6;

/// Where to paint a label of `size` (unrotated width and height, in points) for a lead running
/// from `connection` to `body`, in screen space.
///
/// Returns the text's top-left position and its rotation in radians, as egui's text shapes take
/// them. The label starts a small gap beyond the connection point and runs away from the body:
/// horizontal leads keep the text upright, and vertical leads turn it a quarter turn
/// anticlockwise so it reads from bottom to top. A zero-length lead has no direction and gives
/// `None`.
pub(super) fn layout(connection: Pos2, body: Pos2, size: Vec2) -> Option<(Pos2, f32)> {
    let outward = connection - body;
    if outward.length_sq() == 0.0 {
        return None;
    }
    let gap = size.y * GAP_FRACTION;
    let half = size.y / 2.0;
    Some(if outward.x.abs() >= outward.y.abs() {
        let left = if outward.x > 0.0 { connection.x + gap } else { connection.x - gap - size.x };
        (pos2(left, connection.y - half), 0.0)
    } else {
        // Turned a quarter anticlockwise, the text's top-left corner lands at its bottom-left on
        // screen and the text extends upward from there.
        let bottom = if outward.y < 0.0 { connection.y - gap } else { connection.y + gap + size.x };
        (pos2(connection.x - half, bottom), -std::f32::consts::FRAC_PI_2)
    })
}

/// The screen rectangle a label laid out by [`layout`] covers.
#[cfg(test)]
fn covered(pos: Pos2, angle: f32, size: Vec2) -> egui::Rect {
    if angle == 0.0 {
        egui::Rect::from_min_size(pos, size)
    } else {
        egui::Rect::from_min_max(pos2(pos.x, pos.y - size.x), pos2(pos.x + size.y, pos.y))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::vec2;

    /// Whichever way the lead runs, the label sits wholly beyond the connection point, centred on
    /// the lead, and clear of the lead itself.
    #[test]
    fn labels_sit_beyond_the_connection_point_in_line_with_the_lead() {
        let connection = pos2(100.0, 100.0);
        let size = vec2(40.0, 10.0);
        for outward in [Vec2::X, -Vec2::X, Vec2::Y, -Vec2::Y] {
            let (pos, angle) = layout(connection, connection - outward * 30.0, size).unwrap();
            let rect = covered(pos, angle, size);
            let across = outward.rot90();
            assert!((rect.center() - connection).dot(across).abs() < 0.01, "centred on the lead for {outward:?}");
            let nearest = [rect.left_top(), rect.right_top(), rect.left_bottom(), rect.right_bottom()]
                .iter()
                .map(|corner| (*corner - connection).dot(outward))
                .fold(f32::INFINITY, f32::min);
            assert!(nearest > 0.0, "beyond the connection point for {outward:?}");
            assert_eq!(angle == 0.0, outward.y == 0.0, "upright only on horizontal leads");
        }
        assert!(layout(connection, connection, size).is_none());
    }
}
