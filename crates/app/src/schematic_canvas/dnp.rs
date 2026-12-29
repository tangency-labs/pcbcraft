//! Canvas marks for a part the shown build does not populate, Base or the previewed variant: dimmed ink, a thin cross over the body and a
//! `DNP` tag after the reference, so the state reads on screen and in a grayscale screenshot.
//! Every unit of a multi-unit part shares the part, so each is marked. Wires and connectivity
//! are not affected.
use super::*;
use egui::{Color32, emath::Rot2, epaint::TextShape};
use pcbcraft_engine::board::assembly::variants::Variant;

/// The tag text after a Do not populate part's reference, as the schematic PDF prints it.
pub(crate) const TAG: &str = "DNP";

/// Whether the shown build leaves the symbol's part off the board. `build` is the previewed
/// assembly variant, whose own choice wins over the part's Do not populate attribute; None shows
/// Base. A symbol without a part, such as a sheet-only graphic, is never marked.
pub(super) fn marked(project: &Project, symbol: &SymbolPlacement, build: Option<&Variant>) -> bool {
    project.component(symbol).is_some_and(|part| build.map_or(part.metadata.attributes.do_not_populate, |build| !build.fitted(part)))
}

/// The ink for a symbol's body, pins and fields. A Do not populate part's plain ink is drawn at
/// [`theme::SCHEMATIC_DNP_OPACITY`]; selection and highlight colours (`emphasised`) keep their
/// full strength so they still read over the dimming. Other parts keep `color` unchanged.
pub(super) fn ink(color: Color32, marked: bool, emphasised: bool) -> Color32 {
    if marked && !emphasised { color.gamma_multiply(theme::SCHEMATIC_DNP_OPACITY) } else { color }
}

/// How far, in grid steps per side, the cross of a small part may reach past its drawing. Kept
/// under the 0.4 step gap that automatic placement leaves between a drawing and its fields.
const CROSS_GROWTH: f32 = 0.3;

/// The area, in grid steps around the symbol's center, that automatic field placement and the
/// schematic PDF assume for a symbol without a drawing, so its fields stay clear of the cross.
const NO_DRAWING: Rect = Rect { min: pos2(-1., -1.), max: pos2(1., 1.) };

/// The screen rectangle the cross spans: the drawn part of the symbol's grabbable body, grown a
/// little when it is small (see [`cross_area`]).
pub(super) fn cross_rect(symbol: &SymbolPlacement, center: Pos2, step: f32) -> Rect {
    let (definition, turns, mirrored) = (symbol.unit_definition(), symbol.turns(), symbol.is_mirrored());
    let drawing = drawing_bounds(definition);
    // Turning the inverted bounds of no strokes would make them cover everything.
    let drawing = if drawing.is_negative() { drawing } else { turn_rect(drawing, turns, mirrored) };
    let area = cross_area(drawing, body(definition, turns, mirrored));
    Rect::from_min_max(center + area.min.to_vec2() * step, center + area.max.to_vec2() * step)
}

/// The cross's area in grid steps around the symbol's center: `drawing` within the grabbable
/// `body`, whose larger area reaches into the reference and value beside a small part. A side
/// under two steps grows toward two by at most [`CROSS_GROWTH`] at each end, so a low or flat
/// drawing still gets a visible cross that stays off the text. A symbol without strokes in its
/// body, such as one of pins alone, takes [`NO_DRAWING`].
fn cross_area(drawing: Rect, body: Rect) -> Rect {
    let drawn = drawing.intersect(body);
    if drawn.is_negative() {
        return NO_DRAWING;
    }
    let grown = |side: f32| if side < 2. { (side + 2. * CROSS_GROWTH).min(2.) } else { side };
    Rect::from_center_size(drawn.center(), vec2(grown(drawn.width()), grown(drawn.height())))
}

/// Draw a thin cross corner to corner over the drawn symbol in `color`.
pub(super) fn paint_cross(painter: &Painter, symbol: &SymbolPlacement, center: Pos2, step: f32, color: Color32) {
    let rect = cross_rect(symbol, center, step);
    let stroke = Stroke::new(theme::SCHEMATIC_DNP_CROSS_STROKE, color);
    painter.line_segment([rect.left_top(), rect.right_bottom()], stroke);
    painter.line_segment([rect.left_bottom(), rect.right_top()], stroke);
}

/// Lay out the `DNP` tag. With the painted reference text and its requested font height, the
/// tag reads on from the reference's end, a small gap after it, at its angle and a little
/// smaller. With the reference hidden, the tag sits upright beside the body's top right corner at
/// the default field size.
pub(super) fn tag(
    painter: &Painter,
    reference: Option<(&TextShape, f32)>,
    symbol: &SymbolPlacement,
    center: Pos2,
    step: f32,
    color: Color32,
) -> TextShape {
    match reference {
        Some((shape, height)) => {
            let galley = pcbcraft_chrome::canvas_text::layout_no_wrap(
                painter,
                TAG.to_owned(),
                FontId::proportional((height * theme::SCHEMATIC_DNP_TAG_SCALE).max(1.)),
                color,
            );
            // A text shape turns about its origin, so galley-local points map through the same turn.
            let turn = Rot2::from_angle(shape.angle);
            let text = shape.galley.rect;
            let end = shape.pos + turn * vec2(text.max.x + height * 0.4, text.center().y);
            let pos = end - turn * vec2(galley.rect.min.x, galley.rect.center().y);
            TextShape::new(pos, galley, color).with_angle(shape.angle)
        }
        None => {
            let height = step * pcbcraft_engine::schematic::fields::Layout::default().height_nm as f32 / GRID_NM as f32;
            let size = (height * theme::SCHEMATIC_DNP_TAG_SCALE).max(1.);
            let galley = pcbcraft_chrome::canvas_text::layout_no_wrap(painter, TAG.to_owned(), FontId::proportional(size), color);
            let corner = cross_rect(symbol, center, step).right_top() + vec2(size * 0.3, -size * 0.2);
            TextShape::new(Align2::LEFT_BOTTOM.anchor_size(corner, galley.size()).min, galley, color)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cross of a small part stays within the 0.4 step gap to its automatic fields on every
    /// side, a flat drawing included, and a larger drawing is crossed corner to corner.
    #[test]
    fn small_parts_get_a_cross_that_stays_off_their_text() {
        let body = Rect::from_center_size(Pos2::ZERO, vec2(5., 4.));
        for size in [vec2(4., 0.), vec2(0., 4.), vec2(4., 0.5), vec2(1., 1.), vec2(1.8, 1.8)] {
            let drawing = Rect::from_center_size(Pos2::ZERO, size);
            let area = cross_area(drawing, body);
            assert!(area.is_positive() && area.contains_rect(drawing), "{size:?}: {area:?}");
            assert!(drawing.expand(0.4).contains_rect(area), "{size:?}: {area:?}");
        }
        let large = Rect::from_center_size(Pos2::ZERO, vec2(4., 2.));
        assert_eq!(cross_area(large, body), large);
        assert_eq!(cross_area(Rect::NOTHING, body), NO_DRAWING, "no strokes");
    }
}
