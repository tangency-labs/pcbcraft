//! Pour Inspector table header, selectable pour rows and compact board overview.
use crate::{Tokens, automation, fonts};
use egui::{Color32, FontId, Galley, Pos2, Rect, Response, Role, Sense, Stroke, Ui, WidgetInfo, pos2, vec2};
use std::sync::Arc;

/// Preferred width of the Pour Inspector card in logical points.
pub const CARD_WIDTH: f32 = 468.0;
/// Preferred height of the Pour Inspector board overview map in logical points.
pub const OVERVIEW_HEIGHT: f32 = 128.0;
/// Ordered column titles shown in the Pour Inspector table header.
pub const COLUMNS: [&str; 6] = ["Net", "Layer", "Priority", "Pieces", "Coverage %", "Stitching vias"];
/// Fixed logical height of one virtualized island review row in the Pour Inspector.
pub const ISLAND_ROW_HEIGHT: f32 = 38.0;

const HEADER_HEIGHT: f32 = 22.0;
const ROW_HEIGHT: f32 = 24.0;
const OVERVIEW_CAPTION_HEIGHT: f32 = 18.0;
const OVERVIEW_PADDING: f32 = 8.0;
const OVERVIEW_OUTLINE_STROKE: f32 = 1.25;
const OVERVIEW_HIGHLIGHT_STROKE: f32 = 1.8;
const OVERVIEW_HIGHLIGHT_HALO: f32 = 3.6;
const OVERVIEW_VIEWPORT_STROKE: f32 = 1.0;
const SWATCH_SIZE: f32 = 8.0;
const SWATCH_GAP: f32 = 5.0;
const ACCENT_BAR_WIDTH: f32 = 2.0;

/// One board-outline contour in board millimetres for the Pour Inspector overview.
#[derive(Clone, Debug, PartialEq)]
pub struct OutlineLoop {
    pub points: Vec<Pos2>,
    pub closed: bool,
}

/// One triangulated filled-copper island in board millimetres for the Pour Inspector overview.
#[derive(Clone, Debug, PartialEq)]
pub struct FillMesh {
    pub vertices: Vec<Pos2>,
    pub triangles: Vec<[u32; 3]>,
}

/// Geometry of one poured zone instance rendered in the Pour Inspector board overview.
#[derive(Clone, Debug, PartialEq)]
pub struct OverviewPour {
    pub outer: Vec<Pos2>,
    pub holes: Vec<Vec<Pos2>>,
    pub islands: Vec<FillMesh>,
}

/// Borrowed data needed to paint one frame of the Pour Inspector board overview.
pub struct Overview<'a> {
    /// Board-millimetre bounds enclosing all outline contours and pour outlines.
    pub bounds: Rect,
    pub outlines: &'a [OutlineLoop],
    pub pours: &'a [OverviewPour],
    /// Copper display colors parallel to `pours`.
    pub colors: &'a [Color32],
    /// Index of the currently highlighted pour in `pours`, if any.
    pub highlighted: Option<usize>,
    /// Compact label `(net, layer, swatch_color)` for the highlighted pour.
    pub highlighted_label: Option<(&'a str, &'a str, Color32)>,
    /// Currently visible canvas bounds in board millimetres, if available.
    pub viewport: Option<Rect>,
    /// Whether the board canvas is currently mirrored ("Bottom view").
    pub mirrored: bool,
    /// Optional retained-copper location of the focused disconnected island in board millimetres.
    pub highlighted_island_point: Option<Pos2>,
}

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

/// Format an exact island area in square millimetres.
pub fn format_area_mm2(area_nm2: f64) -> String {
    let mm2 = (area_nm2 * 1e-12).max(0.0);
    if mm2 >= 100.0 {
        format!("{mm2:.1} mm²")
    } else if mm2 >= 1.0 {
        format!("{mm2:.2} mm²")
    } else if mm2 >= 0.01 {
        format!("{mm2:.3} mm²")
    } else if mm2 > 0.0 {
        "< 0.01 mm²".to_owned()
    } else {
        "0.00 mm²".to_owned()
    }
}

/// One retained-island review row rendered in the Pour Inspector's virtualized island list.
pub struct IslandRow<'a> {
    pub status: &'a str,
    pub status_color: Color32,
    pub net: &'a str,
    pub layer: &'a str,
    pub layer_color: Color32,
    pub pour: &'a str,
    pub area: &'a str,
    pub location: &'a str,
    pub contacts: &'a str,
    pub highlighted: bool,
}

/// Render one selectable fixed-height island review row for virtualized `ScrollArea::show_rows`.
pub fn island_row(ui: &mut Ui, id: egui::Id, row: &IslandRow<'_>, accessible_label: &str, handle: Option<&str>) -> Response {
    let t = Tokens::get();
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width().max(1.0), ISLAND_ROW_HEIGHT), Sense::hover());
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
        let inner = rect.shrink2(vec2(t.space_6, 2.0));
        let mid_y = inner.center().y;
        let top = Rect::from_min_max(inner.min, pos2(inner.right(), mid_y));
        let bottom = Rect::from_min_max(pos2(inner.left(), mid_y), inner.max);
        let top_font = if row.highlighted { fonts::interface_heading(ui, t.font_body) } else { fonts::semibold(t.font_body) };
        let sub_font = FontId::proportional(t.font_small);

        // Status swatch + compact top summary: Status · Net · Layer · Pour.
        let dot_cy = top.center().y;
        let dot = Rect::from_center_size(pos2(top.left() + SWATCH_SIZE / 2.0, dot_cy), vec2(SWATCH_SIZE, SWATCH_SIZE));
        let rp = p.with_clip_rect(p.clip_rect().intersect(top));
        rp.rect_filled(dot, 2.0, row.status_color);
        rp.rect_stroke(dot, 2.0, Stroke::new(0.75, t.border), egui::StrokeKind::Inside);

        let layer_dot_x = (dot.right() + SWATCH_GAP).min(top.right());
        let status_galley = elided(p, row.status, top_font.clone(), row.status_color, (top.right() - layer_dot_x).max(0.0));
        let status_w = status_galley.size().x;
        rp.galley(pos2(layer_dot_x, dot_cy - status_galley.size().y / 2.0), status_galley, row.status_color);

        let rest_left = (layer_dot_x + status_w + t.space_6).min(top.right());
        if top.right() - rest_left > SWATCH_SIZE + SWATCH_GAP {
            let lswatch = Rect::from_center_size(pos2(rest_left + SWATCH_SIZE / 2.0, dot_cy), vec2(SWATCH_SIZE, SWATCH_SIZE));
            rp.rect_filled(lswatch, 2.0, row.layer_color);
            rp.rect_stroke(lswatch, 2.0, Stroke::new(0.75, t.border), egui::StrokeKind::Inside);
            let title_rect = Rect::from_min_max(pos2((lswatch.right() + SWATCH_GAP).min(top.right()), top.top()), top.max);
            let title = format!("{} · {} · {}", row.net, row.layer, row.pour);
            paint_left(p, title_rect, &title, top_font, t.text, t.space_3);
        }

        // Bottom metadata line: Area · Location · Contacts.
        let detail = format!("{} · {} · {}", row.area, row.location, row.contacts);
        paint_left(p, bottom, &detail, sub_font, t.text_dim, t.space_3);
    }
    response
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

/// Return empty text for nonpositive widths, otherwise shorten overflowing text with an
/// ellipsis. If even the ellipsis is too wide, the cell painter clips it.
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

/// Uniform aspect-preserving transform from board millimetres into the overview widget.
#[derive(Clone, Copy, Debug)]
struct OverviewProjection {
    board_center: Pos2,
    screen_center: Pos2,
    scale: f32,
    sign_x: f32,
}

impl OverviewProjection {
    fn fit(rect: Rect, bounds: Rect, mirrored: bool) -> Option<Self> {
        let inner = rect.shrink(OVERVIEW_PADDING);
        if !inner.is_positive() || !bounds.is_finite() {
            return None;
        }
        let span_x = bounds.width().max(1e-3);
        let span_y = bounds.height().max(1e-3);
        let scale = (inner.width() / span_x).min(inner.height() / span_y);
        if !scale.is_finite() || scale <= 0.0 {
            return None;
        }
        Some(Self { board_center: bounds.center(), screen_center: inner.center(), scale, sign_x: if mirrored { -1.0 } else { 1.0 } })
    }

    fn map(self, point: Pos2) -> Pos2 {
        let dx = (point.x - self.board_center.x) * self.sign_x * self.scale;
        let dy = (point.y - self.board_center.y) * self.scale;
        self.screen_center + vec2(dx, dy)
    }
}

fn paint_islands(painter: &egui::Painter, islands: &[FillMesh], projection: OverviewProjection, color: Color32) {
    for island in islands {
        if island.vertices.is_empty() || island.triangles.is_empty() {
            continue;
        }
        let len = island.vertices.len() as u32;
        let mut indices = Vec::with_capacity(island.triangles.len() * 3);
        for &[a, b, c] in &island.triangles {
            if a < len && b < len && c < len {
                indices.extend_from_slice(&[a, b, c]);
            }
        }
        if !indices.is_empty() {
            let vertices =
                island.vertices.iter().map(|&pt| egui::epaint::Vertex { pos: projection.map(pt), uv: egui::epaint::WHITE_UV, color }).collect();
            painter.add(egui::Shape::mesh(egui::Mesh { indices, vertices, ..Default::default() }));
        }
    }
}

fn paint_pour_loops(painter: &egui::Painter, pour: &OverviewPour, projection: OverviewProjection, stroke: Stroke) {
    for ring in std::iter::once(&pour.outer).chain(pour.holes.iter()) {
        if ring.len() >= 2 {
            let pts: Vec<Pos2> = ring.iter().map(|&pt| projection.map(pt)).collect();
            painter.add(egui::Shape::closed_line(pts, stroke));
        }
    }
}

/// Shorten only the span of each real edge; never move an off-map edge onto the map.
fn viewport_edges(view: Rect, clip: Rect) -> impl Iterator<Item = [Pos2; 2]> {
    let span = view.intersect(clip);
    let horizontal = [view.top(), view.bottom()]
        .into_iter()
        .filter_map(move |y| (span.is_positive() && clip.y_range().contains(y)).then_some([pos2(span.left(), y), pos2(span.right(), y)]));
    let vertical = [view.left(), view.right()]
        .into_iter()
        .filter_map(move |x| (span.is_positive() && clip.x_range().contains(x)).then_some([pos2(x, span.top()), pos2(x, span.bottom())]));
    horizontal.chain(vertical)
}

/// Render a compact read-only board overview showing the board outline, all pours,
/// the highlighted pour's location and filled copper islands, and the zoomed-in viewport box.
pub fn overview(ui: &mut Ui, id: egui::Id, height: f32, data: &Overview<'_>, accessible_label: &str, handle: Option<&str>) -> Response {
    let t = Tokens::get();
    let width = ui.available_width().max(1.0);

    // Compact caption strip: left title, right highlighted pour swatch + label (or view summary).
    let (caption_rect, _) = ui.allocate_exact_size(vec2(width, OVERVIEW_CAPTION_HEIGHT), Sense::hover());
    if ui.is_rect_visible(caption_rect) {
        let p = ui.painter();
        let title_font = fonts::semibold(t.font_small);
        let title_galley = p.layout_no_wrap("Board overview".to_owned(), title_font, t.text_dim);
        let title_w = title_galley.size().x;
        let title_cell =
            Rect::from_min_max(caption_rect.min, pos2((caption_rect.left() + title_w + t.space_8).min(caption_rect.right()), caption_rect.bottom()));
        let title_y = title_cell.center().y - title_galley.size().y / 2.0;
        p.with_clip_rect(p.clip_rect().intersect(title_cell)).galley(pos2(caption_rect.left(), title_y), title_galley, t.text_dim);

        let right_cell = Rect::from_min_max(pos2(title_cell.right(), caption_rect.top()), caption_rect.max);
        let caption_font = FontId::proportional(t.font_small);
        if let Some((net, layer, swatch_color)) = data.highlighted_label {
            let suffix = if data.mirrored { " (bottom view)" } else { "" };
            let text = format!("{net} · {layer}{suffix}");
            let swatch_space = SWATCH_SIZE + SWATCH_GAP;
            let text_max = (right_cell.width() - swatch_space).max(0.0);
            let galley = elided(p, &text, caption_font, t.text, text_max);
            let total_w = swatch_space + galley.size().x;
            let start_x = (right_cell.right() - total_w).max(right_cell.left());
            let cy = right_cell.center().y;
            let rp = p.with_clip_rect(p.clip_rect().intersect(right_cell));
            let swatch = Rect::from_center_size(pos2(start_x + SWATCH_SIZE / 2.0, cy), vec2(SWATCH_SIZE, SWATCH_SIZE));
            rp.rect_filled(swatch, 2.0, swatch_color);
            rp.rect_stroke(swatch, 2.0, Stroke::new(0.75, t.border), egui::StrokeKind::Inside);
            rp.galley(pos2(start_x + swatch_space, cy - galley.size().y / 2.0), galley, t.text);
        } else {
            let summary = if data.mirrored { "Bottom view" } else { "All pours" };
            paint_right(p, right_cell, summary, caption_font, t.text_dim, 0.0);
        }
    }

    let (rect, _) = ui.allocate_exact_size(vec2(width, height.max(1.0)), Sense::hover());
    let selectable = data.highlighted.is_some();
    let sense = if selectable { Sense::click() } else { Sense::hover() };
    let role = if selectable { Role::Button } else { Role::Image };
    let response = ui.interact(rect, id, sense);
    response.widget_info(|| WidgetInfo::labeled(role, ui.is_enabled(), accessible_label));
    let response = if selectable { response.on_hover_text("Center the canvas on this pour at the current zoom") } else { response };
    if let Some(handle) = handle {
        automation::publish_enabled(ui, &response, handle, selectable);
    }

    if ui.is_rect_visible(rect) {
        let p = ui.painter().with_clip_rect(ui.clip_rect().intersect(rect));
        let s = crate::canvas_scheme::active();
        p.rect_filled(rect, t.radius_sm, s.background);

        if let Some(proj) = OverviewProjection::fit(rect, data.bounds, data.mirrored) {
            let any_highlighted = data.highlighted.is_some();

            // 1. Context pours (non-highlighted, or all pours when none is highlighted).
            for (index, pour) in data.pours.iter().enumerate() {
                if data.highlighted == Some(index) {
                    continue;
                }
                let base = data.colors.get(index).copied().unwrap_or(s.copper_front);
                let (fill_color, stroke_color, stroke_width) = if any_highlighted {
                    (crate::board::copper_emphasis(base.gamma_multiply(0.18), Some(false)), base.gamma_multiply(0.24), 0.75)
                } else {
                    (base.gamma_multiply(0.32), base.gamma_multiply(0.65), 1.0)
                };
                paint_islands(&p, &pour.islands, proj, fill_color);
                paint_pour_loops(&p, pour, proj, Stroke::new(stroke_width, stroke_color));
            }

            // 2. Highlighted pour's filled copper islands.
            if let Some(index) = data.highlighted
                && let Some(pour) = data.pours.get(index)
            {
                let base = data.colors.get(index).copied().unwrap_or(s.copper_front);
                let fill_color = crate::board::copper_emphasis(base, Some(true)).gamma_multiply(0.64);
                paint_islands(&p, &pour.islands, proj, fill_color);
            }

            // 3. Board outlines on top of fills so board edges remain readable everywhere.
            let outline_stroke = Stroke::new(OVERVIEW_OUTLINE_STROKE, s.outline);
            for contour in data.outlines {
                if contour.points.len() < 2 {
                    continue;
                }
                let pts: Vec<Pos2> = contour.points.iter().map(|&pt| proj.map(pt)).collect();
                let shape = if contour.closed { egui::Shape::closed_line(pts, outline_stroke) } else { egui::Shape::line(pts, outline_stroke) };
                p.add(shape);
            }

            // 4. Highlighted pour's outline and soft halo on top so its location stands out clearly.
            if let Some(index) = data.highlighted
                && let Some(pour) = data.pours.get(index)
            {
                let base = data.colors.get(index).copied().unwrap_or(s.copper_front);
                let accent = crate::board::selected_copper(base, s.selection);
                paint_pour_loops(&p, pour, proj, Stroke::new(OVERVIEW_HIGHLIGHT_HALO, accent.gamma_multiply(0.32)));
                // Keep the layer identifiable even when the halo falls back to the theme selection color.
                paint_pour_loops(&p, pour, proj, Stroke::new(OVERVIEW_HIGHLIGHT_STROKE, base));
                if !pour.outer.is_empty() {
                    let mut poly_bounds = Rect::NOTHING;
                    for &pt in &pour.outer {
                        poly_bounds.extend_with(proj.map(pt));
                    }
                    if poly_bounds.is_finite() && poly_bounds.width() < 4.0 && poly_bounds.height() < 4.0 {
                        p.circle_stroke(poly_bounds.center(), 4.0, Stroke::new(1.5, base));
                    }
                }
            }

            // 4b. Focused island retained-copper location marker in the overview.
            if let Some(pt) = data.highlighted_island_point
                && pt.x.is_finite()
                && pt.y.is_finite()
            {
                let screen = proj.map(pt);
                p.circle_stroke(screen, 5.0, Stroke::new(2.0, s.selection.gamma_multiply(0.55)));
                p.circle_filled(screen, 2.5, s.selection);
            }

            // 5. Zoomed-in canvas viewport box (omitted when the canvas already frames the full board).
            if let Some(vp) = data.viewport
                && vp.is_finite()
                && vp.is_positive()
            {
                let board_screen = Rect::from_two_pos(proj.map(data.bounds.min), proj.map(data.bounds.max));
                let raw_vp = Rect::from_two_pos(proj.map(vp.min), proj.map(vp.max));
                if !raw_vp.contains_rect(board_screen.shrink(1.0)) && raw_vp.intersects(rect) {
                    let min_size = vec2(raw_vp.width().max(4.0), raw_vp.height().max(4.0));
                    let viewport = Rect::from_center_size(raw_vp.center(), min_size);
                    let stroke = Stroke::new(OVERVIEW_VIEWPORT_STROKE, s.text.gamma_multiply(0.65));
                    for edge in viewport_edges(viewport, rect.shrink(1.5)) {
                        p.add(egui::Shape::dashed_line(&edge, stroke, 3.0, 2.0));
                    }
                }
            }
        }

        p.rect_stroke(rect, t.radius_sm, Stroke::new(1.0, t.border), egui::StrokeKind::Inside);
    }

    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_clips_spans_without_inventing_edges() {
        let clip = Rect::from_min_max(pos2(0.0, 0.0), pos2(10.0, 10.0));
        let view = clip.shrink(2.0);
        assert_eq!(viewport_edges(view, clip).count(), 4);
        for delta in [vec2(-3.0, 0.0), vec2(3.0, 0.0), vec2(0.0, -3.0), vec2(0.0, 3.0)] {
            let edges: Vec<_> = viewport_edges(view.translate(delta), clip).collect();
            assert_eq!(edges.len(), 3);
            for [a, b] in edges {
                assert!(clip.contains(a) && clip.contains(b));
                assert!(!view.translate(delta).shrink(0.1).contains(a.lerp(b, 0.5)));
            }
        }
        assert_eq!(viewport_edges(clip.expand(2.0), clip).count(), 0);
    }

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

    #[test]
    fn overview_projection_preserves_aspect_respects_mirroring_and_handles_degenerate_bounds() {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, 100.0));
        let bounds = Rect::from_min_max(pos2(0.0, 0.0), pos2(40.0, 20.0));
        let normal = OverviewProjection::fit(rect, bounds, false).expect("valid bounds project");
        let left = normal.map(pos2(0.0, 10.0));
        let right = normal.map(pos2(40.0, 10.0));
        let top = normal.map(pos2(20.0, 0.0));
        let bottom = normal.map(pos2(20.0, 20.0));
        assert!(left.x < right.x);
        assert!(top.y < bottom.y);
        assert!(((right.x - left.x) / (bottom.y - top.y) - 2.0).abs() < 1e-3, "aspect ratio 2:1 preserved");
        assert!((normal.map(bounds.center()).x - rect.center().x).abs() < 1e-3);
        assert!((normal.map(bounds.center()).y - rect.center().y).abs() < 1e-3);

        let mirrored = OverviewProjection::fit(rect, bounds, true).expect("mirrored bounds project");
        assert!(mirrored.map(pos2(0.0, 10.0)).x > mirrored.map(pos2(40.0, 10.0)).x);
        assert!((mirrored.map(pos2(0.0, 10.0)).y - left.y).abs() < 1e-3);

        // Zero-width/degenerate finite point still fits safely without NaN.
        let point_bounds = Rect::from_min_max(pos2(5.0, 5.0), pos2(5.0, 5.0));
        let degenerate = OverviewProjection::fit(rect, point_bounds, false).expect("point bounds still project");
        assert!(degenerate.map(pos2(5.0, 5.0)).is_finite());

        // Non-finite bounds or tiny rect return None.
        assert!(OverviewProjection::fit(rect, Rect::NOTHING, false).is_none());
        assert!(OverviewProjection::fit(Rect::from_min_size(pos2(0.0, 0.0), vec2(4.0, 4.0)), bounds, false).is_none());
    }

    #[test]
    fn overview_paints_outline_highlighted_pour_and_zoomed_viewport_only_when_zoomed() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let bounds = Rect::from_min_max(pos2(0.0, 0.0), pos2(40.0, 20.0));
        let outlines = vec![OutlineLoop { points: vec![pos2(0.0, 0.0), pos2(40.0, 0.0), pos2(40.0, 20.0), pos2(0.0, 20.0)], closed: true }];
        let pours = vec![
            OverviewPour {
                outer: vec![pos2(2.0, 2.0), pos2(16.0, 2.0), pos2(16.0, 18.0), pos2(2.0, 18.0)],
                holes: Vec::new(),
                islands: vec![FillMesh {
                    vertices: vec![pos2(2.0, 2.0), pos2(16.0, 2.0), pos2(16.0, 18.0), pos2(2.0, 18.0)],
                    triangles: vec![[0, 1, 2], [0, 2, 3]],
                }],
            },
            OverviewPour { outer: vec![pos2(24.0, 2.0), pos2(24.2, 2.0), pos2(24.2, 2.2), pos2(24.0, 2.2)], holes: Vec::new(), islands: Vec::new() },
        ];
        let colors = [Color32::from_rgb(200, 60, 60), Color32::YELLOW];

        let render = |viewport: Option<Rect>, highlighted: Option<usize>| {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(320.0, 200.0))), ..Default::default() };
            let mut ov_rect = Rect::NOTHING;
            let mut out = ctx.run_ui(input, |ui| {
                let data = Overview {
                    bounds,
                    outlines: &outlines,
                    pours: &pours,
                    colors: &colors,
                    highlighted,
                    highlighted_label: highlighted.map(|i| if i == 0 { ("GND", "Top", colors[0]) } else { ("VCC", "Bottom", colors[1]) }),
                    viewport,
                    mirrored: false,
                    highlighted_island_point: None,
                };
                ov_rect = overview(ui, egui::Id::unique("test_ov"), OVERVIEW_HEIGHT, &data, "Board overview", None).rect;
            });
            out.textures_delta.clear();
            (ov_rect, out.shapes)
        };

        let count_viewport_dashes = |shapes: &[egui::epaint::ClippedShape], ov_rect: Rect| -> usize {
            shapes
                .iter()
                .filter(|clipped| ov_rect.contains_rect(clipped.clip_rect.shrink(0.5)))
                .map(|clipped| match &clipped.shape {
                    egui::Shape::LineSegment { stroke, .. } if (stroke.width - OVERVIEW_VIEWPORT_STROKE).abs() < 1e-3 => 1,
                    egui::Shape::Vec(list) => list
                        .iter()
                        .filter(|s| matches!(s, egui::Shape::LineSegment { stroke, .. } if (stroke.width - OVERVIEW_VIEWPORT_STROKE).abs() < 1e-3))
                        .count(),
                    _ => 0,
                })
                .sum()
        };

        // Full-board viewport should not draw a viewport box.
        let (ov_rect_fit, shapes_fit) = render(Some(Rect::from_min_max(pos2(-5.0, -5.0), pos2(45.0, 25.0))), Some(0));
        assert!(ov_rect_fit.is_positive());
        assert_eq!(count_viewport_dashes(&shapes_fit, ov_rect_fit), 0, "full-board viewport must omit viewport box");

        // Zoomed-in viewport draws dashed viewport segments inside the overview rect, plus outline and highlight.
        let (ov_rect_zoom, shapes_zoom) = render(Some(Rect::from_min_max(pos2(4.0, 4.0), pos2(14.0, 12.0))), Some(0));
        assert!(count_viewport_dashes(&shapes_zoom, ov_rect_zoom) > 0, "zoomed-in viewport must draw dashed box");
        assert!(
            shapes_zoom.iter().any(|c| ov_rect_zoom.contains_rect(c.clip_rect.shrink(0.5)) && matches!(c.shape, egui::Shape::Mesh(_))),
            "filled islands should paint as mesh shapes inside overview"
        );
        assert!(
            shapes_zoom.iter().any(|c| ov_rect_zoom.contains_rect(c.clip_rect.shrink(0.5))
                && matches!(&c.shape, egui::Shape::Path(path) if (path.stroke.width - OVERVIEW_HIGHLIGHT_STROKE).abs() < 1e-3)),
            "highlighted pour outline should paint at OVERVIEW_HIGHLIGHT_STROKE"
        );

        // No mesh to convey the layer hue: both the path and the tiny-pour marker must carry it.
        let selection = crate::canvas_scheme::active().selection;
        assert_ne!(selection, colors[1]);
        assert_eq!(crate::board::selected_copper(colors[1], selection), selection);
        let (_, shapes) = render(None, Some(1));
        assert!(shapes.iter().any(|c| matches!(&c.shape, egui::Shape::Path(path)
            if (path.stroke.width - OVERVIEW_HIGHLIGHT_STROKE).abs() < 1e-3 && path.stroke.color == egui::epaint::ColorMode::Solid(colors[1]))));
        assert!(shapes.iter().any(|c| matches!(&c.shape, egui::Shape::Circle(circle) if circle.stroke.color == colors[1])));
    }

    /// Verify `format_area_mm2` precision thresholds and confirm that `island_row` keeps its fixed
    /// `ISLAND_ROW_HEIGHT` and clips all painted text inside row bounds across wide and narrow
    /// panel widths.
    #[test]
    fn island_row_and_area_formatter_stay_bounded_in_wide_and_narrow_widths() {
        assert_eq!(format_area_mm2(125_400_000_000_000.0), "125.4 mm²");
        assert_eq!(format_area_mm2(12_340_000_000_000.0), "12.34 mm²");
        assert_eq!(format_area_mm2(250_000_000_000.0), "0.250 mm²");
        assert_eq!(format_area_mm2(1_000_000_000.0), "< 0.01 mm²");
        assert_eq!(format_area_mm2(0.0), "0.00 mm²");

        let ctx = egui::Context::default();
        crate::install(&ctx);
        for width in [460.0_f32, 220.0_f32] {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 120.0))), ..Default::default() };
            let mut row_rect = Rect::NOTHING;
            let mut out = ctx.run_ui(input, |ui| {
                let row = IslandRow {
                    status: "Floating",
                    status_color: Color32::from_rgb(255, 127, 98),
                    net: "VERY_LONG_POWER_GROUND_NET_NAME",
                    layer: "Inner 2",
                    layer_color: Color32::from_rgb(80, 180, 120),
                    pour: "P10 · abcd",
                    area: "12.34 mm²",
                    location: "(14.20 mm, 8.50 mm)",
                    contacts: "0 direct pads, 0 direct vias · isolated",
                    highlighted: true,
                };
                row_rect = island_row(ui, egui::Id::unique(("island_row_test", width as u32)), &row, "Floating island", None).rect;
            });
            out.textures_delta.clear();
            assert!((row_rect.height() - ISLAND_ROW_HEIGHT).abs() < 1e-3, "fixed row height required for virtualization");
            for clipped in &out.shapes {
                if matches!(clipped.shape, egui::Shape::Text(_)) {
                    assert!(clipped.clip_rect.right() <= row_rect.right() + 1e-3, "island row text must stay inside row bounds at width {width}");
                }
            }
        }
    }
}
