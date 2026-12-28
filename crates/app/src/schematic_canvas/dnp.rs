//! Canvas marks for a part marked Do not populate: dimmed ink, a thin cross over the body and a
//! `DNP` tag after the reference, so the state reads on screen and in a grayscale screenshot.
//! Every unit of a multi-unit part shares the part, so each is marked. Wires and connectivity
//! are not affected.
use super::*;
use egui::{Color32, emath::Rot2, epaint::TextShape};

/// The tag text after a Do not populate part's reference, as the schematic PDF prints it.
pub(crate) const TAG: &str = "DNP";

/// Whether the symbol's part is marked Do not populate. A symbol without a part, such as a
/// sheet-only graphic, is never marked.
pub(super) fn marked(project: &Project, symbol: &SymbolPlacement) -> bool {
    project.component(symbol).is_some_and(|part| part.metadata.attributes.do_not_populate)
}

/// The ink for a symbol's body, pins and fields. A Do not populate part's plain ink is drawn at
/// [`theme::SCHEMATIC_DNP_OPACITY`]; selection and highlight colours (`emphasised`) keep their
/// full strength so they still read over the dimming. Other parts keep `color` unchanged.
pub(super) fn ink(color: Color32, marked: bool, emphasised: bool) -> Color32 {
    if marked && !emphasised { color.gamma_multiply(theme::SCHEMATIC_DNP_OPACITY) } else { color }
}

/// The screen rectangle the cross spans: the drawn part of the symbol's grabbable body, at least
/// two grid steps each way. A small part's grabbable area is larger than its drawing and reaches
/// into the reference and value beside it, where a cross would strike through the text.
pub(super) fn cross_rect(symbol: &SymbolPlacement, center: Pos2, step: f32) -> Rect {
    let (definition, turns, mirrored) = (symbol.unit_definition(), symbol.turns(), symbol.is_mirrored());
    let body = body(definition, turns, mirrored);
    let drawn = turn_rect(drawing_bounds(definition), turns, mirrored).intersect(body);
    let area = if drawn.is_positive() { Rect::from_center_size(drawn.center(), drawn.size().max(vec2(2., 2.))) } else { body };
    Rect::from_min_max(center + area.min.to_vec2() * step, center + area.max.to_vec2() * step)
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
