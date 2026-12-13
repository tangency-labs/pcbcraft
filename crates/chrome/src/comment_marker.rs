//! The speech bubble that marks a review comment on a sheet or board canvas.
use crate::Tokens;
use egui::{Color32, CursorIcon, Id, Pos2, Rect, Response, Role, Sense, Shape, Stroke, Ui, WidgetInfo, pos2, vec2};

/// Bubble size in points, whatever the canvas zoom.
const SIZE: egui::Vec2 = vec2(20., 15.);
/// Height of the tail between the bubble and the marked point.
const TAIL: f32 = 6.;

/// The bubble's bounds for a marked point. `slot` moves it sideways when several comments share
/// the point, so each stays visible and can be clicked.
pub fn bounds(at: Pos2, slot: usize) -> Rect {
    Rect::from_min_size(pos2(at.x - 4. + slot as f32 * (SIZE.x + 2.), at.y - TAIL - SIZE.y), SIZE)
}

/// What one marker shows and where.
#[derive(Clone, Copy, Debug)]
pub struct Marker<'a> {
    /// The marked point on the screen.
    pub at: Pos2,
    /// As in [`bounds`].
    pub slot: usize,
    /// An open comment is filled; a resolved one is an outline.
    pub resolved: bool,
    /// Adds a ring.
    pub selected: bool,
    /// The accessible name and the hover text.
    pub label: &'a str,
}

/// Draw one marker and return its response. Without `enabled`, the marker is only drawn and the
/// canvas below keeps its input.
pub fn show(ui: &mut Ui, id: Id, marker: Marker<'_>, enabled: bool) -> Option<Response> {
    let Marker { at, slot, resolved, selected, label } = marker;
    let t = Tokens::get();
    let rect = bounds(at, slot);
    let (fill, ink) = if resolved { (t.panel, t.text_dim) } else { (t.accent, Color32::WHITE) };
    let edge = Stroke::new(1., if resolved { t.text_dim } else { t.panel });
    let p = ui.painter();
    if slot == 0 {
        let tail = vec![pos2(rect.left() + 3., rect.bottom() - 1.), at, pos2(rect.left() + 10., rect.bottom() - 1.)];
        p.add(Shape::convex_polygon(tail, fill, edge));
    }
    p.rect(rect, 4., fill, edge, egui::StrokeKind::Inside);
    for dx in [-5., 0., 5.] {
        p.circle_filled(rect.center() + vec2(dx, 0.), 1.3, ink);
    }
    if selected {
        p.rect_stroke(rect.expand(2.5), 6., Stroke::new(1.5, t.accent), egui::StrokeKind::Outside);
    }
    enabled.then(|| {
        let response = ui.interact(rect, id, Sense::click());
        response.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, label));
        response.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(label)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_on_one_point_do_not_overlap() {
        let at = pos2(100., 100.);
        let (first, second) = (bounds(at, 0), bounds(at, 1));
        assert!(first.bottom() < at.y && first.x_range().contains(at.x));
        assert!(!first.intersects(second));
    }
}
