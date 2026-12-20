//! The speech bubble that marks a review comment on a sheet or board canvas.
use crate::Tokens;
use egui::{Align2, Color32, CursorIcon, FontId, Id, Pos2, Rect, Response, Role, Sense, Shape, Stroke, Ui, WidgetInfo, pos2, vec2};

/// Bubble size in points, whatever the canvas zoom.
const SIZE: egui::Vec2 = vec2(20., 15.);
/// Height of the tail between the bubble and the marked point.
const TAIL: f32 = 6.;

/// The highest count a bubble shows; above it, it shows this with a plus sign.
const MAX_COUNT: usize = 99;

/// The bubble's bounds for a marked point.
pub fn bounds(at: Pos2) -> Rect {
    Rect::from_min_size(pos2(at.x - 4., at.y - TAIL - SIZE.y), SIZE)
}

/// What one marker shows and where.
#[derive(Clone, Copy, Debug)]
pub struct Marker<'a> {
    /// The marked point on the screen.
    pub at: Pos2,
    /// How many comments are at the point. Two or more are shown as a number.
    pub count: usize,
    /// An open comment is filled; a resolved one, or a group with none open, is an outline.
    pub resolved: bool,
    /// Adds a ring.
    pub selected: bool,
    /// The accessible name and the hover text.
    pub label: &'a str,
}

/// Draw one marker and return its response. Without `enabled`, the marker is only drawn and the
/// canvas below keeps its input.
pub fn show(ui: &mut Ui, id: Id, marker: Marker<'_>, enabled: bool) -> Option<Response> {
    let Marker { at, count, resolved, selected, label } = marker;
    let t = Tokens::get();
    let rect = bounds(at);
    let (fill, ink) = if resolved { (t.panel, t.text_dim) } else { (t.accent, Color32::WHITE) };
    let edge = Stroke::new(1., if resolved { t.text_dim } else { t.panel });
    let p = ui.painter();
    let tail = vec![pos2(rect.left() + 3., rect.bottom() - 1.), at, pos2(rect.left() + 10., rect.bottom() - 1.)];
    p.add(Shape::convex_polygon(tail, fill, edge));
    p.rect(rect, 4., fill, edge, egui::StrokeKind::Inside);
    if count > 1 {
        let text = if count > MAX_COUNT { format!("{MAX_COUNT}+") } else { count.to_string() };
        p.text(rect.center(), Align2::CENTER_CENTER, text, FontId::proportional(10.), ink);
    } else {
        for dx in [-5., 0., 5.] {
            p.circle_filled(rect.center() + vec2(dx, 0.), 1.3, ink);
        }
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

    /// The bubble sits above its point, so the marked object stays visible.
    #[test]
    fn the_bubble_is_above_its_point() {
        let at = pos2(100., 100.);
        let bubble = bounds(at);
        assert!(bubble.bottom() < at.y && bubble.x_range().contains(at.x));
    }
}
