//! Pictures of the PCB layout made without a window, by the editor's own canvas.

use super::*;
use crate::{
    board_snapshot::{Image, Pours},
    canvas_camera::REGION_LIMIT_NM,
    editor_view,
};
use pcbcraft_engine::board::{
    fill::{Problem, ProblemKind},
    setup::Layer,
};
use uuid::Uuid;

/// Default size in pixels.
pub const DEFAULT_SIZE: [u32; 2] = [1600, 1200];

/// What a layout picture shows. The default is a new board view: every layer except fabrication
/// and courtyard, seen from above, with all of the board in the image.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LayoutView {
    /// The board area to fit into the image, or the whole board.
    pub region: Option<[Point; 2]>,
    /// Only these layers, or a new view's layers.
    pub layers: Option<Vec<Uuid>>,
    /// Seen from below, so X runs from right to left and the bottom copper is in front.
    pub bottom: bool,
    /// The editor's dark theme instead of the light one.
    pub dark: bool,
}

/// A rendered layout and what it shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayoutSnapshot {
    pub image: Image,
    /// The smallest and largest board coordinates in the image. The area is wider or taller than
    /// a requested region whose proportions differ from the image's.
    pub region: [Point; 2],
    /// The layers shown, in the board's layer order.
    pub layers: Vec<Layer>,
    /// The layer painted in front, if one of the shown layers is.
    pub active: Option<Uuid>,
    pub pours: Pours,
}

/// Paint `board` as a new board view shows it, without a grid, selection or tool. Copper zones
/// are filled first when the project holds no current fill; the project itself is only read.
///
/// The theme is set for the calling thread, so do not call this on an editor's thread.
///
/// # Errors
/// Refuses an image size outside [`crate::board_snapshot::check_size`]'s limits, a region without
/// width or height or with a corner more than [`REGION_LIMIT_NM`] from the origin, a layer that is
/// not on the board, and a board that the canvas cannot show.
pub fn render_layout(board: BoardView<'_>, view: &LayoutView, size: [u32; 2]) -> Result<LayoutSnapshot, String> {
    render(board, view, size, None, None)
}

/// Paint the current layout with the editor's old and new change marks. Selected layers may
/// belong to either copy; the returned layer list describes only the current layout.
///
/// # Errors
/// As for [`render_layout`], or if the copies cannot be compared at this board address.
pub fn render_comparison(
    before: &pcbcraft_engine::Project,
    after: &pcbcraft_engine::Project,
    target: pcbcraft_engine::board::view::BoardTarget,
    view: &LayoutView,
    size: [u32; 2],
) -> Result<LayoutSnapshot, String> {
    let board = after.board_view(target).ok_or("The addressed board is unavailable.")?;
    let overlay = crate::board_compare::Overlay::picture(before, after, target, view.layers.as_deref())?;
    render(board, view, size, Some(overlay), before.board_view(target))
}

fn render(
    board: BoardView<'_>,
    view: &LayoutView,
    size: [u32; 2],
    compare: Option<crate::board_compare::Overlay>,
    earlier: Option<BoardView<'_>>,
) -> Result<LayoutSnapshot, String> {
    if view.region.is_some_and(|[min, max]| min.x_nm >= max.x_nm || min.y_nm >= max.y_nm) {
        return Err("the region's `max` must be greater than its `min` on both axes".to_owned());
    }
    let within = |corner: Point| [corner.x_nm, corner.y_nm].iter().all(|nm| (-REGION_LIMIT_NM..=REGION_LIMIT_NM).contains(nm));
    if view.region.is_some_and(|corners| !corners.into_iter().all(within)) {
        return Err("the region's corners must lie within 1000 mm of the board's origin".to_owned());
    }
    board.require_no_teardrops()?;
    let mut state = state(board, view, earlier)?;
    let layers = board.layers().into_iter().filter(|layer| !state.hidden_layers.contains(&layer.id.to_string())).collect();
    let active = state.active_layer.as_deref().and_then(|id| Uuid::try_parse(id).ok());
    crate::board_snapshot::check_size(size)?;
    let pours = fill(board, &state);

    let mut camera = Camera::board();
    camera.set_mirrored(view.bottom);
    let (mut corners, mut failed) = ([Point { x_nm: 0, y_nm: 0 }; 2], None);
    let image = crate::offscreen::render(size, view.dark, |ui| {
        let rect = ui.max_rect();
        match view.region {
            Some(region) => camera.frame_region(region, rect),
            None => camera.request_picture_fit(),
        }
        failed = paint(ui, board, &mut camera, &mut state, Overlays { compare, ..Default::default() });
        corners = [rect.min, rect.max].map(|corner| camera.unsnapped(corner, rect));
    })?;
    if let Some(message) = failed {
        return Err(message);
    }
    let [a, b] = corners;
    let region = [Point { x_nm: a.x_nm.min(b.x_nm), y_nm: a.y_nm.min(b.y_nm) }, Point { x_nm: a.x_nm.max(b.x_nm), y_nm: a.y_nm.max(b.y_nm) }];
    Ok(LayoutSnapshot { image, region, layers, active, pours })
}

/// A new view's state for `board`, with the requested layers. The copper nearest to the viewer
/// among them is the active layer, which is painted last.
fn state(board: BoardView<'_>, view: &LayoutView, earlier: Option<BoardView<'_>>) -> Result<BoardState, String> {
    let mut state = BoardState { target: Some(board.target), layer_defaults_applied: true, ..Default::default() };
    let all = board.layers();
    if let Some(shown) = &view.layers {
        let old = earlier.map(BoardView::layers).unwrap_or_default();
        if let Some(unknown) = shown.iter().find(|id| !all.iter().chain(&old).any(|layer| layer.id == **id)) {
            return Err(format!("layer {unknown} is not on this board"));
        }
        state.hidden_layers.extend(all.iter().filter(|layer| !shown.contains(&layer.id)).map(|layer| layer.id.to_string()));
    } else if let Some(setup) = board.setup() {
        state.hidden_layers.extend(editor_view::default_hidden_layers(setup));
    }
    let shown = |id: &Uuid| !state.hidden_layers.contains(&id.to_string());
    let nearest = board.setup().and_then(|setup| {
        let mut copper = editor_view::copper_layers(setup).filter(shown);
        if view.bottom { copper.next_back() } else { copper.next() }
    });
    state.active_layer =
        nearest.map(|id| id.to_string()).or_else(|| editor_view::default_active_layer(board).filter(|id| !state.hidden_layers.contains(id)));
    Ok(state)
}

/// Make sure the canvas has a current zone fill to paint, and report what it will show of it on
/// the layers of `state`. With no fill to show, a shown zone that cannot be filled because its net
/// is gone is reported before fills on hidden layers.
fn fill(board: BoardView<'_>, state: &BoardState) -> Pours {
    if board.zones().is_empty() {
        return Pours::None;
    }
    if !board.zone_fill_enabled() {
        return Pours::Removed;
    }
    let fill = match board.fill_for_check() {
        Ok(fill) => fill,
        Err(message) => return Pours::Unavailable(message),
    };
    let shown = |layer: &Uuid| !state.hidden_layers.contains(&layer.to_string());
    if fill.zones.iter().any(|zone| shown(&zone.layer)) {
        return Pours::Filled;
    }
    let on_shown_layer = |id: Uuid| board.zones().iter().any(|zone| zone.id == id && zone.layers.iter().any(shown));
    let unfilled = |problem: &&Problem| problem.kind == ProblemKind::NetUnavailable && (fill.zones.is_empty() || on_shown_layer(problem.zone));
    match fill.problems.iter().find(unfilled) {
        Some(problem) => Pours::Unavailable(problem.message.clone()),
        None => Pours::Hidden,
    }
}

/// Run the editor's canvas once without input, and return the error it would report.
fn paint(ui: &mut Ui, board: BoardView<'_>, camera: &mut Camera, state: &mut BoardState, overlays: Overlays<'_>) -> Option<String> {
    show(
        ui,
        board,
        camera,
        state,
        Some(ViewInput::picture(board.target)),
        &BTreeSet::new(),
        None,
        Default::default(),
        &Default::default(),
        false,
        false,
        &mut crate::nav_mode::NavToggleState::default(),
        false,
        Default::default(),
        Default::default(),
        0,
        Default::default(),
        "PCB layout",
        &[],
        overlays,
        Default::default(),
        &Default::default(),
        None,
        None,
        false,
    )
    .error
    .map(|(_, message)| message)
}

#[cfg(test)]
mod tests;
