//! Pictures of a schematic sheet or a symbol definition made without a window, through the editor's own painters.

use super::*;
use crate::{board_snapshot::Image, canvas_camera::REGION_LIMIT_NM};

/// Default size in pixels: an A4 sheet at a scale where the editor draws reference and value text.
pub const DEFAULT_SIZE: [u32; 2] = [1600, 1131];
/// A small sheet without paper is enlarged at most this much, so one part does not fill the image.
const MAX_FIT_ZOOM: f32 = 4.0;

/// A rendered sheet and what it shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SheetSnapshot {
    pub image: Image,
    /// The sheet area the image covers, from its top left corner to its bottom right one. It is
    /// wider or taller than a requested region whose proportions differ from the image's.
    pub region: [Point; 2],
    /// Whether the scale is large enough for reference, value and other component text. The
    /// editor leaves this text out when it is zoomed out further.
    pub component_text: bool,
}

/// Paint the sheet that `project` is projected onto (see [`Project::for_sheet`]) as the editor
/// shows it, without a grid, selection or tool. `region` is fitted into the image; without one
/// the whole sheet is. The project is only read.
///
/// The theme is set for the calling thread, so do not call this on an editor's thread.
///
/// # Errors
/// Refuses an image size outside [`crate::board_snapshot::check_size`]'s limits, and a region
/// without width or height or with a corner more than [`REGION_LIMIT_NM`] from the origin.
pub fn render_sheet(project: &Project, region: Option<[Point; 2]>, size: [u32; 2], dark: bool) -> Result<SheetSnapshot, String> {
    if region.is_some_and(|[min, max]| min.x_nm >= max.x_nm || min.y_nm >= max.y_nm) {
        return Err("the region's `max` must be right of and below its `min`".to_owned());
    }
    let within = |corner: Point| [corner.x_nm, corner.y_nm].iter().all(|nm| (-REGION_LIMIT_NM..=REGION_LIMIT_NM).contains(nm));
    if region.is_some_and(|corners| !corners.into_iter().all(within)) {
        return Err("the region's corners must lie within 1000 mm of the sheet's origin".to_owned());
    }
    let mut camera = Camera::default();
    let mut shown = [Point { x_nm: 0, y_nm: 0 }; 2];
    let image = crate::offscreen::render(size, dark, |ui| {
        let rect = ui.max_rect();
        camera.frame_sheet(project, region, rect, MAX_FIT_ZOOM);
        shown = [rect.min, rect.max].map(|corner| camera.unsnapped(corner, rect));
        paint(ui.painter(), project, &camera, rect);
    })?;
    Ok(SheetSnapshot { image, region: shown, component_text: camera.unit_step() >= theme::SCHEMATIC_MIN_GRID_SPACING })
}

/// Paint the saved sheet in `rect` with the current theme's paper and no grid.
fn paint(painter: &Painter, project: &Project, camera: &Camera, rect: Rect) {
    let display =
        Display { opacity: 0, outside_paper: false, appearance: pcbcraft_chrome::paper::Appearance::default(), hatch_unconfirmed_previews: false };
    let appearances = Draft::default().appearances(project, 0, true);
    sheet::Sheet { painter, project, camera, rect, display, appearances: &appearances }.saved();
}

/// Default size in pixels of a symbol picture.
pub const DEFAULT_SYMBOL_SIZE: [u32; 2] = [800, 600];
/// A small symbol is enlarged to at most this many pixels per grid step.
const MAX_SYMBOL_STEP: f32 = 40.0;
/// Free space around a symbol and its text, in grid steps.
const SYMBOL_MARGIN: f32 = 1.0;
/// The part of the fitting scale given up in each pass of [`fit_symbol`].
const FIT_SLACK: f32 = 0.01;

/// One unit of a symbol definition and what its picture shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymbolSnapshot {
    pub image: Image,
    /// The area the image covers, from its top left corner to its bottom right one, in the
    /// definition's coordinates: y runs down and the symbol's center is the origin.
    pub region: [Point; 2],
    /// Whether the scale is large enough for pin names, pin numbers, fields and other text.
    pub symbol_text: bool,
}

/// Paint one unit of `definition` as the schematic editor shows a new, unturned placement of it:
/// with its pins, its reference as `R?`, its default value and its visible fields. The whole unit
/// and its text are fitted into the image.
///
/// The theme is set for the calling thread, so do not call this on an editor's thread.
///
/// # Errors
/// Refuses a unit the definition does not have, and an image size outside
/// [`crate::board_snapshot::check_size`]'s limits.
pub fn render_symbol(definition: &Arc<SymbolDefinition>, unit: &str, size: [u32; 2], dark: bool) -> Result<SymbolSnapshot, String> {
    let layout = definition.defaults.clone().unwrap_or_default().field_layout;
    let symbol = SymbolPlacement::preview_unit(definition.clone(), unit, 0, layout).ok_or_else(|| {
        let units: Vec<_> = definition.units().iter().map(|unit| unit.unit_id()).collect();
        format!("the symbol has no unit `{unit}`; its units are {}", units.join(", "))
    })?;
    let reference = format!("{}?", definition.reference_prefix());
    let mut shown = [Point { x_nm: 0, y_nm: 0 }; 2];
    let mut step = 0.0;
    let image = crate::offscreen::render(size, dark, |ui| {
        let (painter, rect) = (ui.painter(), ui.max_rect());
        let extent;
        (step, extent) = fit_symbol(painter, &symbol, &reference, rect.size());
        let center = rect.center() - extent.center().to_vec2() * step;
        shown = [rect.min, rect.max].map(|corner| {
            let at = (corner - center) / step * GRID;
            Point { x_nm: at.x.round() as i64, y_nm: at.y.round() as i64 }
        });
        painter.rect_filled(rect, 0.0, pcbcraft_chrome::paper::Appearance::default().fill());
        paint_definition(painter, &symbol, &reference, center, step);
    })?;
    Ok(SymbolSnapshot { image, region: shown, symbol_text: step >= theme::SCHEMATIC_MIN_GRID_SPACING })
}

/// Paint an unturned unit around `center` as a sheet shows an unselected placement, with its
/// definition's default value and fields.
fn paint_definition(painter: &Painter, symbol: &SymbolPlacement, reference: &str, center: Pos2, step: f32) {
    let ink = Tokens::drawing().text;
    let paper = pcbcraft_chrome::paper::Appearance::default().fill();
    let stroke = Stroke::new(theme::SCHEMATIC_SYMBOL_STROKE, ink);
    paint_symbol(painter, symbol.unit_definition().graphics(), center, step, 0, false, stroke, paper);
    let defaults = symbol.definition.defaults.clone().unwrap_or_default();
    let content = fields::Content { reference, value: symbol.definition.default_value(), metadata: &defaults.metadata };
    fields::paint_labels(painter, symbol, content, center, step, ink);
}

/// The largest scale found at which a symbol and its text fit into `size`, in points per grid step,
/// and its [`symbol_extent`] at exactly that scale. Some text keeps a minimum size, so each smaller
/// scale is measured again. Every pass shrinks by at least [`FIT_SLACK`], and below the scale where
/// the editor draws text the extent no longer changes, so the search ends.
fn fit_symbol(painter: &Painter, symbol: &SymbolPlacement, reference: &str, size: Vec2) -> (f32, Rect) {
    let mut step = MAX_SYMBOL_STEP;
    loop {
        let extent = symbol_extent(painter, symbol, reference, step);
        let fitting = (size.x / extent.width()).min(size.y / extent.height());
        if fitting >= step {
            return (step, extent);
        }
        step = fitting * (1.0 - FIT_SLACK);
    }
}

/// The area that an unturned symbol covers with its strokes, pins and text drawn at `step`, with
/// [`SYMBOL_MARGIN`] around it, in grid steps from its center.
fn symbol_extent(painter: &Painter, symbol: &SymbolPlacement, reference: &str, step: f32) -> Rect {
    let unit = symbol.unit_definition();
    let defaults = symbol.definition.defaults.clone().unwrap_or_default();
    let content = fields::Content { reference, value: symbol.definition.default_value(), metadata: &defaults.metadata };
    let mut text = fields::label_bounds(painter, symbol, content, step);
    if let Some(font) = drawing_text_font(step) {
        for shape in &unit.drawing {
            let Shape::Text(at, words, align) = shape else { continue };
            let galley = pcbcraft_chrome::canvas_text::layout_no_wrap(painter, words.clone(), font.clone(), egui::Color32::WHITE);
            text = text.union(text_anchor(*align, 0, false).anchor_size(grid_pos(*at) * step, galley.size()));
        }
    }
    let mut extent = grid_bounds(unit, 0, false).union(Rect::from_pos(Pos2::ZERO));
    if text.is_positive() {
        extent = extent.union(text / step);
    }
    extent.expand(SYMBOL_MARGIN)
}

#[cfg(test)]
mod tests;
