//! Pour Inspector table header and selectable pour rows.
use crate::{Tokens, automation, fonts};
use egui::{Color32, FontId, Galley, Rect, Response, Role, Sense, Stroke, Ui, WidgetInfo, pos2, vec2};
use std::sync::Arc;

/// Preferred width of the Pour Inspector card in logical points.
pub const CARD_WIDTH: f32 = 468.0;
/// Ordered column titles shown in the Pour Inspector table header.
pub const COLUMNS: [&str; 6] = ["Net", "Layer", "Priority", "Pieces", "Coverage %", "Stitching vias"];

const HEADER_HEIGHT: f32 = 22.0;
const ROW_HEIGHT: f32 = 24.0;
const SWATCH_SIZE: f32 = 8.0;
const SWATCH_GAP: f32 = 5.0;
const ACCENT_BAR_WIDTH: f32 = 2.0;

/// Fractional widths of the six columns (summing to 1.0):
/// Net, Layer, Priority, Pieces, Coverage %, Stitching vias.
const COLUMN_WEIGHTS: [f32; 6] = [0.24, 0.20, 0.11, 0.11, 0.16, 0.18];

/// One copper pour row rendered in the Pour Inspector table.
pub struct Row<'a> {
    pub net: &'a str,
    pub layer: &'a str,
    pub layer_color: Color32,
    pub priority: u16,
    pub pieces: Option<usize>,
    pub coverage_percent: Option<f64>,
    pub stitching_vias: Option<usize>,
    pub highlighted: bool,
}

/// Format an exact copper coverage percentage to one decimal place (within 0.1% precision).
pub fn format_coverage(percent: f64) -> String {
    format!("{percent:.1}%")
}

/// Format an optional integer metric count, using an em-dash while fill metrics are unavailable.
pub fn format_count(count: Option<usize>) -> String {
    count.map_or_else(|| "—".to_owned(), |n| n.to_string())
}

/// Split `rect` into six horizontally contiguous column cells with inner padding.
fn column_rects(rect: Rect, pad: f32) -> [Rect; 6] {
    let inner_left = rect.left() + pad;
    let inner_width = (rect.width() - pad * 2.0).max(0.0);
    let mut x = inner_left;
    let mut out = [Rect::NOTHING; 6];
    for (slot, weight) in out.iter_mut().zip(COLUMN_WEIGHTS) {
        let w = inner_width * weight;
        *slot = Rect::from_min_max(pos2(x, rect.top()), pos2(x + w, rect.bottom()));
        x += w;
    }
    out
}

/// Elide text with a single ellipsis to fit within `max_width`, returning an empty galley when
/// `max_width <= 0.0`. Callers also clip the painter to the cell rect so text never bleeds into
/// an adjacent column even in cells narrower than the ellipsis.
fn elided(p: &egui::Painter, text: &str, font: FontId, color: Color32, max_width: f32) -> Arc<Galley> {
    if max_width <= 0.0 {
        return p.layout_no_wrap(String::new(), font, color);
    }
    let galley = p.layout_no_wrap(text.to_owned(), font.clone(), color);
    if galley.size().x <= max_width {
        return galley;
    }
    let ellipsis = p.layout_no_wrap("…".to_owned(), font.clone(), color);
    if ellipsis.size().x >= max_width {
        return ellipsis;
    }
    let mut low = 0;
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut high = chars.len();
    while low < high {
        let mid = low + (high - low).div_ceil(2);
        let prefix = chars.get(mid).map_or(text, |(idx, _)| &text[..*idx]);
        let candidate = format!("{prefix}…");
        if p.layout_no_wrap(candidate, font.clone(), color).size().x <= max_width {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    let prefix = chars.get(low).map_or(text, |(idx, _)| &text[..*idx]);
    p.layout_no_wrap(format!("{prefix}…"), font, color)
}

/// Paint a left-aligned elided cell centred vertically inside `cell`, clipped to `cell` so text
/// never bleeds into an adjacent column.
fn paint_left(p: &egui::Painter, cell: Rect, text: &str, font: FontId, color: Color32, gap: f32) {
    let max_width = (cell.width() - gap).max(0.0);
    let galley = elided(p, text, font, color, max_width);
    let y = cell.center().y - galley.size().y / 2.0;
    p.with_clip_rect(p.clip_rect().intersect(cell)).galley(pos2(cell.left(), y), galley, color);
}

/// Paint a right-aligned elided cell centred vertically inside `cell`, clipped to `cell` so text
/// never bleeds into an adjacent column.
fn paint_right(p: &egui::Painter, cell: Rect, text: &str, font: FontId, color: Color32, gap: f32) {
    let max_width = (cell.width() - gap).max(0.0);
    let galley = elided(p, text, font, color, max_width);
    let x = (cell.right() - gap - galley.size().x).max(cell.left());
    let y = cell.center().y - galley.size().y / 2.0;
    p.with_clip_rect(p.clip_rect().intersect(cell)).galley(pos2(x, y), galley, color);
}

/// Render the six-column header strip and bottom rule for the Pour Inspector table.
pub fn header(ui: &mut Ui) {
    let t = Tokens::get();
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width().max(1.0), HEADER_HEIGHT), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let p = ui.painter();
    let cols = column_rects(rect, t.space_6);
    let font = fonts::semibold(t.font_small);
    paint_left(p, cols[0], COLUMNS[0], font.clone(), t.text_dim, t.space_4);
    paint_left(p, cols[1], COLUMNS[1], font.clone(), t.text_dim, t.space_4);
    for col in 2..6 {
        paint_right(p, cols[col], COLUMNS[col], font.clone(), t.text_dim, t.space_3);
    }
    let y = rect.bottom() - 0.5;
    p.line_segment([pos2(rect.left(), y), pos2(rect.right(), y)], Stroke::new(1.0, t.border));
}

/// Render one selectable pour row with its layer swatch and metrics, returning the row response.
pub fn row(ui: &mut Ui, id: egui::Id, row: &Row<'_>, accessible_label: &str, handle: Option<&str>) -> Response {
    let t = Tokens::get();
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width().max(1.0), ROW_HEIGHT), Sense::hover());
    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, ui.is_enabled(), row.highlighted, accessible_label));
    if let Some(handle) = handle {
        automation::publish(ui, &response, handle);
    }
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        if row.highlighted {
            p.rect_filled(rect, t.radius_sm, t.accent_soft);
            let bar = Rect::from_min_max(rect.min, pos2(rect.left() + ACCENT_BAR_WIDTH, rect.bottom()));
            p.rect_filled(bar, 0, t.accent);
        } else if response.hovered() || response.has_focus() {
            p.rect_filled(rect, t.radius_sm, t.hover);
        }
        let cols = column_rects(rect, t.space_6);
        let font = if row.highlighted { fonts::interface_heading(ui, t.font_body) } else { FontId::proportional(t.font_body) };
        let numeric = FontId::proportional(t.font_body);

        // Net column
        paint_left(p, cols[0], row.net, font.clone(), t.text, t.space_4);

        // Layer column with copper color swatch
        let cy = cols[1].center().y;
        let swatch = Rect::from_center_size(pos2(cols[1].left() + SWATCH_SIZE / 2.0, cy), vec2(SWATCH_SIZE, SWATCH_SIZE));
        let swatch_p = p.with_clip_rect(p.clip_rect().intersect(cols[1]));
        swatch_p.rect_filled(swatch, 2.0, row.layer_color);
        swatch_p.rect_stroke(swatch, 2.0, Stroke::new(0.75, t.border), egui::StrokeKind::Inside);
        let layer_text = Rect::from_min_max(pos2((swatch.right() + SWATCH_GAP).min(cols[1].right()), cols[1].top()), cols[1].max);
        paint_left(p, layer_text, row.layer, font, t.text, t.space_4);

        // Numeric columns: Priority, Pieces, Coverage %, Stitching vias
        let priority = row.priority.to_string();
        let pieces = format_count(row.pieces);
        let coverage = row.coverage_percent.map_or_else(|| "—".to_owned(), format_coverage);
        let stitching = format_count(row.stitching_vias);
        let muted = if row.pieces.is_some() { t.text } else { t.text_dim };

        paint_right(p, cols[2], &priority, numeric.clone(), t.text, t.space_3);
        paint_right(p, cols[3], &pieces, numeric.clone(), muted, t.space_3);
        paint_right(p, cols[4], &coverage, numeric.clone(), muted, t.space_3);
        paint_right(p, cols[5], &stitching, numeric, muted, t.space_3);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_layout_partitions_inner_width_without_overlap() {
        let rect = Rect::from_min_size(pos2(10.0, 20.0), vec2(CARD_WIDTH, ROW_HEIGHT));
        let cols = column_rects(rect, 6.0);
        for pair in cols.windows(2) {
            assert!((pair[0].right() - pair[1].left()).abs() < 1e-3);
            assert!(pair[0].width() > 0.0);
        }
        assert!((cols[0].left() - 16.0).abs() < 1e-3);
        assert!((cols[5].right() - (10.0 + CARD_WIDTH - 6.0)).abs() < 1e-3);
    }

    #[test]
    fn formatters_render_tenths_percent_and_em_dash_when_missing() {
        assert_eq!(format_coverage(92.04), "92.0%");
        assert_eq!(format_coverage(100.0), "100.0%");
        assert_eq!(format_coverage(0.0), "0.0%");
        assert_eq!(format_count(Some(3)), "3");
        assert_eq!(format_count(None), "—");
    }

    #[test]
    fn elided_returns_empty_for_non_positive_width_and_cell_paint_clips_to_cell() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, 80.0))), ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| {
            let p = ui.painter();
            let font = FontId::proportional(12.0);
            assert!(elided(p, "LONG_NET_NAME", font.clone(), Color32::WHITE, 0.0).text().is_empty());
            assert!(elided(p, "LONG_NET_NAME", font.clone(), Color32::WHITE, -5.0).text().is_empty());
            let tiny = Rect::from_min_size(pos2(10.0, 10.0), vec2(6.0, 20.0));
            paint_left(p, tiny, "LONG_NET_NAME", font, Color32::WHITE, 2.0);
        });
        output.textures_delta.clear();
        let text_shapes: Vec<_> = output.shapes.iter().filter(|clipped| matches!(clipped.shape, egui::Shape::Text(_))).collect();
        assert!(!text_shapes.is_empty());
        for clipped in text_shapes {
            assert!(clipped.clip_rect.right() <= 16.0 + 1e-3, "text clip_rect must stay inside cell: {:?}", clipped.clip_rect);
        }
    }
}
