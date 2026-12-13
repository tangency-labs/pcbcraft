//! Pictures of a schematic sheet made without a window, through the editor's own painters.

use super::*;
use crate::board_snapshot::Image;

/// Default size in pixels: an A4 sheet at a scale where the editor draws reference and value text.
pub const DEFAULT_SIZE: [u32; 2] = [1600, 1131];
/// A small sheet without paper is enlarged at most this much, so one part does not fill the image.
const MAX_FIT_ZOOM: f32 = 4.0;

/// The farthest a region's corner may lie from the origin along either axis: nothing on a sheet
/// reaches farther, and the camera keeps its precision up to there.
const REGION_LIMIT_NM: i64 = MAX_CENTER_NM + MAX_PIN_OFFSET_NM;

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
    let image = crate::offscreen::render(size, dark, |painter, rect| {
        camera.frame_sheet(project, region, rect, MAX_FIT_ZOOM);
        shown = [rect.min, rect.max].map(|corner| camera.unsnapped(corner, rect));
        paint(painter, project, &camera, rect);
    })?;
    Ok(SheetSnapshot { image, region: shown, component_text: camera.unit_step() >= theme::SCHEMATIC_MIN_GRID_SPACING })
}

/// Paint the saved sheet in `rect` with the current theme's paper and no grid.
fn paint(painter: &Painter, project: &Project, camera: &Camera, rect: Rect) {
    let display = Display { opacity: 0, outside_paper: false, appearance: pcbcraft_chrome::paper::Appearance::default() };
    let appearances = Draft::default().appearances(project, 0, true);
    sheet::Sheet { painter, project, camera, rect, display, appearances: &appearances }.saved();
}

#[cfg(test)]
mod tests;
