//! Active-layer drawing gestures. Previews are view-local; every completed edit is an engine command.
use crate::{
    canvas_camera::Camera,
    editor_view::ViewInput,
    path_edit::{Canvas, Drag, Handle, Path, Snap, VertexAction},
};
use egui::{PointerButton, Pos2, Rect, Response, Ui};
use pcbcraft_engine::{
    board::{
        drawing::{
            Drawing,
            code::{Code, Rect as CodeSquare},
        },
        setup::LayerPurpose,
        view::BoardView,
    },
    schematic::Point,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Lines and rectangles use the active layer. Arcs and circles use Board Outline. A code carries its own silkscreen layer. Copper becomes conductive segments;
/// technical layers retain independently editable graphics with physical stroke widths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tool {
    Lines,
    Rectangle,
    Circle,
    Arc,
    /// Waiting for the click that places a prepared QR code.
    Code,
}

#[derive(Clone, Debug)]
struct Draft {
    source: ViewInput,
    layer: String,
    points: Vec<Point>,
}

#[derive(Clone, Debug)]
struct Edit {
    source: ViewInput,
    drawing: Drawing,
    drag: Drag,
    held: bool,
    handle: Option<Handle>,
    radial: Option<RadialDrag>,
    rounded_edge: Option<RoundedEdgeDrag>,
}

#[derive(Clone, Debug)]
struct RadialDrag {
    center: Point,
    last: Option<(i64, Result<Drawing, String>)>,
}

/// Live resize state when dragging one straight side of a rounded rectangle outline.
#[derive(Clone, Debug)]
struct RoundedEdgeDrag {
    side: pcbcraft_engine::board::drawing::dimensions::RoundedRectSide,
    fixed_nm: i64,
    start_coord_nm: i64,
    origin_snapped: Point,
    origin_unsnapped: Point,
    last_size: Option<i64>,
    last_valid: Drawing,
    last_target: Option<Point>,
    error: Option<String>,
}

impl RoundedEdgeDrag {
    /// Compute the target side position from `pointer` while preserving the initial grab offset
    /// along the resize axis, matching ordinary path-edge dragging.
    fn target(&self, camera: &Camera, rect: Rect, pointer: Pos2, bypass_snap: bool) -> Point {
        let (current, origin) =
            if bypass_snap { (camera.unsnapped(pointer, rect), self.origin_unsnapped) } else { (camera.snap(pointer, rect), self.origin_snapped) };
        let dx = current.x_nm.saturating_sub(origin.x_nm);
        let dy = current.y_nm.saturating_sub(origin.y_nm);
        match self.side {
            pcbcraft_engine::board::drawing::dimensions::RoundedRectSide::Left
            | pcbcraft_engine::board::drawing::dimensions::RoundedRectSide::Right => {
                Point { x_nm: self.start_coord_nm.saturating_add(dx), y_nm: current.y_nm }
            }
            pcbcraft_engine::board::drawing::dimensions::RoundedRectSide::Top
            | pcbcraft_engine::board::drawing::dimensions::RoundedRectSide::Bottom => {
                Point { x_nm: current.x_nm, y_nm: self.start_coord_nm.saturating_add(dy) }
            }
        }
    }
}

impl Edit {
    /// Keep arc centers and endpoints together for both the paint pass and the final command.
    fn preview(&self) -> Result<Drawing, String> {
        if let Some(radial) = &self.radial {
            return radial.last.as_ref().map(|(_, result)| result.clone()).unwrap_or_else(|| Err("Choose a radius.".into()));
        }
        if let Some(rounded) = &self.rounded_edge {
            return Ok(rounded.last_valid.clone());
        }
        let mut candidate = self.drawing.clone();
        if !candidate.arcs.is_empty()
            && let Some((from, to)) = candidate.points.first().zip(self.drag.points.first())
        {
            let (dx, dy) = (to.x_nm - from.x_nm, to.y_nm - from.y_nm);
            for arc in &mut candidate.arcs {
                arc.center.x_nm = arc.center.x_nm.saturating_add(dx);
                arc.center.y_nm = arc.center.y_nm.saturating_add(dy);
            }
        }
        candidate.points.clone_from(&self.drag.points);
        Ok(candidate)
    }
}

/// Only standalone outline curves expose a center grip for translation.
fn radial_center(view: BoardView<'_>, drawing: &Drawing) -> Option<Point> {
    if drawing.arcs.is_empty() || drawing.is_anchored() || !view.layers().iter().any(|l| l.id == drawing.layer && l.purpose == LayerPurpose::Outline)
    {
        return None;
    }
    drawing.single_arc().map(|_| drawing.arcs[0].center).or_else(|| pcbcraft_engine::board::circular_guide::drawing_geometry(drawing).map(|x| x.0))
}

/// A context action bound to the view and geometry that were under the pointer when it opened.
#[derive(Debug)]
pub(super) struct VertexMenu {
    source: ViewInput,
    zone: bool,
    drawing: Drawing,
    action: VertexAction,
    can_round: bool,
}

impl VertexMenu {
    /// Append the vertex action to the shared canvas context menu if its selection is current.
    pub(super) fn show(&self, ui: &mut Ui, source: ViewInput, state: &State, hidden: &BTreeSet<String>, selectable: bool) -> Option<Command> {
        if self.source != source
            || !selectable
            || state.selected.as_deref() != Some(self.drawing.id.to_string().as_str())
            || hidden.contains(&self.drawing.layer.to_string())
        {
            return None;
        }
        if !self.drawing.arcs.is_empty() {
            return None;
        }
        let mut drawing = self.drawing.clone();
        drawing.points = self.action.show(ui)?;
        Some(update_path(source, self.zone, &drawing))
    }

    pub(super) fn zone(&self) -> bool {
        self.zone
    }

    /// Append corner-chamfer menu entries for a non-zone outline drawing when its selection is current.
    pub(super) fn show_chamfer(
        &self,
        ui: &mut Ui,
        source: ViewInput,
        state: &State,
        hidden: &BTreeSet<String>,
        selectable: bool,
    ) -> Option<crate::board_outline_corners::OpenRequest> {
        if self.zone
            || self.source != source
            || !selectable
            || self.drawing.is_anchored()
            || state.selected.as_deref() != Some(self.drawing.id.to_string().as_str())
            || hidden.contains(&self.drawing.layer.to_string())
        {
            return None;
        }
        use pcbcraft_chrome::{menu::MenuItem, workspace::ToolIcon};
        use pcbcraft_engine::board::drawing::{CornerStyle, eligible_corners};
        let eligible = eligible_corners(&self.drawing);
        for (style, icon, one, all, any) in [
            (CornerStyle::Chamfer, ToolIcon::Chamfer, "Chamfer corner…", "Chamfer all corners…", "Chamfer corners…"),
            (CornerStyle::Round, ToolIcon::Fillet, "Round corner…", "Round all corners…", "Round corners…"),
        ] {
            if style == CornerStyle::Round && !self.can_round {
                continue;
            }
            let vertex = self.action.vertex().filter(|i| eligible.contains(i));
            if let Some(i) = vertex
                && MenuItem::new(one).tool_icon(icon).show(ui)
            {
                return Some(crate::board_outline_corners::OpenRequest { style, source, drawing: self.drawing.id, corners: Some(vec![i]) });
            }
            if !eligible.is_empty() && MenuItem::new(if vertex.is_some() { all } else { any }).tool_icon(icon).show(ui) {
                return Some(crate::board_outline_corners::OpenRequest { style, source, drawing: self.drawing.id, corners: None });
            }
        }
        None
    }
}

/// What a drawn outline does to an existing zone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reshape {
    /// An open line divides it.
    Split,
    /// A closed shape is removed from it.
    Subtract,
}

/// What a finished outline becomes on a zone layer.
enum ZoneUse<'a> {
    Create(&'a pcbcraft_engine::nets::ClassTarget),
    Change(uuid::Uuid, Reshape),
}

impl<'a> ZoneUse<'a> {
    /// The tool's use of its outline: an armed change first, then creation on the chosen net.
    fn of(reshape: Option<(uuid::Uuid, Reshape)>, target: Option<&'a pcbcraft_engine::nets::ClassTarget>) -> Option<Self> {
        reshape.map(|(zone, change)| Self::Change(zone, change)).or(target.map(Self::Create))
    }
}

/// Independent selection/tool/gesture state for one board view, never stored in project files.
#[derive(Debug, Default)]
pub(super) struct State {
    pub(super) zone: bool,
    pub(super) zone_choices: Option<(pcbcraft_engine::board::view::BoardTarget, u64, Vec<crate::board_net_choice::NetChoice>)>,
    pub(super) zone_target: Option<pcbcraft_engine::nets::ClassTarget>,
    /// A chosen net owns its revision before the first point, and between repeated creations.
    pub(super) zone_source: Option<ViewInput>,
    /// The existing zone that the line or shape being drawn divides or cuts.
    reshape: Option<(uuid::Uuid, Reshape)>,
    pub(super) tool: Option<Tool>,
    pub(super) selected: Option<String>,
    selected_many: BTreeSet<uuid::Uuid>,
    pub(super) dimensions: crate::board_outline_dimensions::Editor,
    pub(super) delete_requested: bool,
    pub(super) finish_requested: bool,
    pub(super) backspace_requested: bool,
    draft: Option<Draft>,
    edit: Option<Edit>,
    layer: Option<String>,
    /// A press owns its original revision even before movement crosses the drag threshold.
    press: Option<ViewInput>,
    blocked_press: bool,
    /// Geometry submitted this frame, painted until the next pass sees the engine's result.
    committed: Option<Drawing>,
    filled_meshes: BTreeMap<uuid::Uuid, FilledMesh>,
    /// The prepared code while [`Tool::Code`] is armed.
    code: Option<crate::board_code::Placement>,
    /// Each code's printed squares around its centre, so ordinary redraws do not encode again.
    /// The nil ID holds the code being placed.
    code_inks: BTreeMap<uuid::Uuid, (Code, Vec<CodeSquare>)>,
}

/// Cache the model-space triangulation so ordinary redraws only project vertices.
#[derive(Debug)]
struct FilledMesh {
    points: Vec<Point>,
    faces: Vec<[u32; 3]>,
}

/// A captured document transaction is dispatched only after the canvas releases its borrows.
pub(super) struct Command {
    pub(super) source: ViewInput,
    pub(super) id: &'static str,
    pub(super) params: Value,
    /// Keep the original gesture until the engine accepts its creation transaction.
    retry: Option<Draft>,
}

impl Command {
    /// Capture a canvas transaction without attaching a drawing creation gesture.
    pub(super) fn new(source: ViewInput, id: &'static str, params: Value) -> Self {
        Self { source, id, params, retry: None }
    }

    /// Restore a rejected creation gesture after dispatch. Editing/deletion commands have no
    /// creation draft; callers validate captured view authority before applying the command.
    pub(super) fn restore_rejected(self, state: &mut State) {
        if let Some(draft) = self.retry {
            state.draft = Some(draft);
        }
    }
}

#[derive(Default)]
pub(super) struct Interaction {
    pub(super) handle: Option<Handle>,
    pub(super) error: Option<String>,
    pub(super) consumed: bool,
    pub(super) command: Option<Command>,
}

impl State {
    /// Project the selected authored category into the shared outline gesture geometry. A zone
    /// on several copper layers is drawn, picked and coloured on its first layer in stack order
    /// that is not in `hidden`, or on its first layer in stack order when every one is hidden, so callers that
    /// skip hidden layers skip only a zone whose layers are all hidden.
    fn geometry(&self, view: BoardView<'_>, hidden: &BTreeSet<String>) -> Vec<Drawing> {
        if self.zone {
            // The layer catalog is in UUID order; the copper stack gives top-to-bottom order.
            let stack: Vec<_> = view.setup().map(|setup| setup.copper_stack().map(|copper| copper.layer).collect()).unwrap_or_default();
            view.zones()
                .iter()
                .map(|z| {
                    let mut layers = stack.iter().copied().filter(|layer| z.on_layer(*layer));
                    let layer = layers
                        .clone()
                        .find(|layer| !hidden.contains(&layer.to_string()))
                        .or_else(|| layers.next())
                        .or_else(|| z.layers.first().copied())
                        .unwrap_or_default();
                    Drawing {
                        id: z.id,
                        layer,
                        points: z.points.clone(),
                        closed: true,
                        filled: false,
                        stroke_nm: None,
                        arcs: Vec::new(),
                        text: None,
                        code: None,
                    }
                })
                .collect()
        } else {
            view.drawings()
        }
    }

    /// Read explicit graphic selections, including older single-item callers.
    pub(super) fn selection(&self) -> BTreeSet<uuid::Uuid> {
        self.selected_many.iter().copied().chain(self.selected.as_ref().and_then(|id| id.parse().ok())).collect()
    }
    /// Whether [`Self::selection`] would hold anything, without building it.
    pub(super) fn any_selected(&self) -> bool {
        !self.selected_many.is_empty() || self.selected.as_ref().is_some_and(|id| id.parse::<uuid::Uuid>().is_ok())
    }
    /// Replace all drawing editing targets; a single target also enables its existing inspector.
    pub(super) fn select_many(&mut self, selected: BTreeSet<uuid::Uuid>) {
        self.dimensions = Default::default();
        self.selected = if selected.len() == 1 { selected.first().map(ToString::to_string) } else { None };
        self.selected_many = selected;
    }
    /// A click or competing category replaces a previous group rather than leaving hidden targets.
    pub(super) fn select(&mut self, selected: Option<String>) {
        self.dimensions = Default::default();
        self.selected_many.clear();
        self.selected = selected;
    }

    /// Arm a tool with no authored changes; the first canvas click captures its revision and layer.
    pub(super) fn start(&mut self, tool: Tool, layer: Option<String>) {
        self.cancel();
        self.tool = Some(tool);
        self.select(None);
        self.layer = layer;
    }
    /// Draw a line or shape that changes the selected `zone`, which stays selected. The tool is
    /// left once the change is made, and a project edit made elsewhere cancels it.
    pub(super) fn start_reshape(&mut self, zone: uuid::Uuid, reshape: Reshape, source: ViewInput, layer: Option<String>) {
        self.start(Tool::Lines, layer);
        self.select(Some(zone.to_string()));
        self.reshape = Some((zone, reshape));
        self.zone_source = Some(source);
    }
    /// The change that the drawn outline will make to an existing zone.
    pub(super) fn reshape(&self) -> Option<Reshape> {
        self.reshape.map(|(_, reshape)| reshape)
    }

    /// Arm the placement of a prepared code. `active` is the view's active layer, which stays
    /// the authority for cancelling although the code goes on its own layer.
    pub(super) fn start_code(&mut self, placement: crate::board_code::Placement, active: Option<String>) {
        self.start(Tool::Code, active);
        self.code = Some(placement);
    }
    /// Turn the code being placed counter-clockwise by a multiple of 90 degrees on the board.
    /// Returns whether one is being placed, so the caller leaves everything else unturned.
    pub(super) fn rotate_code(&mut self, degrees: u16) -> bool {
        let Some(placement) = self.code.as_mut().filter(|_| self.tool == Some(Tool::Code)) else { return false };
        placement.code.rotation_deg = (placement.code.rotation_deg + degrees) % 360;
        true
    }
    /// Drop all drawing gestures when focus, workspace, layer or project authority changes.
    pub(super) fn cancel(&mut self) {
        self.dimensions = Default::default();
        self.zone_source = None;
        self.reshape = None;
        self.tool = None;
        self.code = None;
        self.press = None;
        self.blocked_press = false;
        self.draft = None;
        self.edit = None;
        self.delete_requested = false;
        self.finish_requested = false;
        self.backspace_requested = false;
    }
    /// Escape cancels unfinished geometry first, then exits a tool, then clears a drawing selection.
    pub(super) fn escape(&mut self) -> bool {
        if self.dimensions.dismiss() || self.draft.take().is_some() || self.edit.take().is_some() {
            return true;
        }
        if self.tool.take().is_some() {
            self.reshape = None;
            // The prepared code belongs to the tool; keeping it would go on showing its preview.
            self.code = None;
            return true;
        }
        let had = !self.selection().is_empty();
        self.select(None);
        had
    }
    /// Return edit or armed-net authority so even a tool without points rejects stale input.
    pub(super) fn source(&self) -> Option<ViewInput> {
        self.draft
            .as_ref()
            .map(|draft| draft.source)
            .or_else(|| self.edit.as_ref().map(|edit| edit.source))
            .or(self.tool.and(self.zone_source))
            .or(self.code.as_ref().map(|placement| placement.source))
    }
}

/// Whether the active layer exists and is visible. Copper uses validated conductive paths.
pub(super) fn can_draw(view: BoardView<'_>, active: Option<&str>, hidden: &BTreeSet<String>) -> bool {
    view.layers().iter().any(|layer| active == Some(layer.id.to_string().as_str()) && !hidden.contains(&layer.id.to_string()))
}

/// Curve authoring is restricted to the board profile, including interior cutouts.
pub(super) fn outline_active(view: BoardView<'_>, active: Option<&str>) -> bool {
    view.layers().iter().any(|layer| layer.purpose == LayerPurpose::Outline && active == Some(layer.id.to_string().as_str()))
}

/// The board adapter passes geometry and width, leaving document records in the board editor.
fn path(drawing: &Drawing) -> Path<'_> {
    Path { points: &drawing.points, closed: drawing.closed, stroke_nm: drawing.stroke_nm }
}

/// Pick resolved physical text ink or the authored non-text edge in this board context.
fn hit(pointer: Pos2, camera: &Camera, rect: Rect, view: BoardView<'_>, drawing: &Drawing) -> bool {
    let canvas = Canvas { camera, rect };
    if drawing.text.is_some() {
        return view
            .drawing_text_paths(drawing)
            .iter()
            .any(|points| canvas.hit_edge(pointer, Path { points, closed: points.len() == 1, stroke_nm: drawing.stroke_nm }));
    }
    if drawing.code.is_some() {
        return view
            .resolved_drawing(drawing)
            .code_bounds()
            .is_some_and(|area| canvas.hit_body(pointer, Path { points: &area.corners(), closed: true, stroke_nm: None }));
    }
    if let Some(arc) = drawing.single_arc() {
        let pt = camera.unsnapped(pointer, rect);
        let scale = camera.unit_step() / pcbcraft_engine::schematic::GRID_NM as f32;
        return arc.distance_to_point((pt.x_nm as f64, pt.y_nm as f64)) * f64::from(scale)
            <= 5. + f64::from(drawing.stroke_nm.unwrap_or_default() as f32 * scale * 0.5);
    }
    if let Some((center, radius)) = pcbcraft_engine::board::circular_guide::drawing_geometry(drawing) {
        let scale = camera.unit_step() / pcbcraft_engine::schematic::GRID_NM as f32;
        return (pointer.distance(camera.screen(center, rect)) - radius as f32 * scale).abs()
            <= 5. + drawing.stroke_nm.unwrap_or_default() as f32 * scale * 0.5;
    }
    if !drawing.arcs.is_empty() {
        let pt = camera.unsnapped(pointer, rect);
        let scale = camera.unit_step() / pcbcraft_engine::schematic::GRID_NM as f32;
        let tolerance = 5. + drawing.stroke_nm.unwrap_or_default() as f32 * scale * 0.5;
        return (0..drawing.points.len() - usize::from(!drawing.closed)).any(|i| {
            if let Ok(j) = drawing.arcs.binary_search_by_key(&i, |a| a.edge) {
                return drawing
                    .arc_geometry(&drawing.arcs[j])
                    .is_ok_and(|a| a.distance_to_point((pt.x_nm as f64, pt.y_nm as f64)) * f64::from(scale) <= f64::from(tolerance));
            }
            crate::path_edit::projection(
                pointer,
                camera.screen(drawing.points[i], rect),
                camera.screen(drawing.points[(i + 1) % drawing.points.len()], rect),
            )
            .1 <= tolerance
        });
    }
    canvas.hit_edge(pointer, path(drawing)) || (drawing.filled && canvas.hit_body(pointer, path(drawing)))
}

/// Return the closest straight side edge handle of a rounded rectangle under `pointer`,
/// giving corner arcs priority only when an arc is within tolerance and at least as close as the
/// nearest straight side (so dragging an arc or tangent join still translates the whole outline).
fn rounded_rect_edge_hit(pointer: Pos2, camera: &Camera, rect: Rect, drawing: &Drawing) -> Option<Handle> {
    let rr = pcbcraft_engine::board::drawing::dimensions::rounded_rect(drawing)?;
    let screen = |point| camera.screen(point, rect);
    let scale = camera.unit_step() / pcbcraft_engine::schematic::GRID_NM as f32;
    let arc_tol = 5. + drawing.stroke_nm.unwrap_or_default() as f32 * scale * 0.5;
    let arc_distance = drawing
        .arcs
        .iter()
        .filter_map(|arc| {
            let geometry = drawing.arc_geometry(arc).ok()?;
            // Use the same projected joins as the sides. Converting the pointer back to
            // integer board coordinates can move it several nanometres at high zoom.
            let ends = pointer.distance(screen(geometry.start_point())).min(pointer.distance(screen(geometry.end_point())));
            let mut radial = pointer - screen(arc.center);
            if camera.mirrored() {
                radial.x = -radial.x;
            }
            let distance = if geometry.contains_angle(f64::from(radial.y).atan2(f64::from(radial.x))) {
                ends.min((radial.length() - geometry.radius() as f32 * scale).abs())
            } else {
                ends
            };
            Some(distance)
        })
        .fold(f32::INFINITY, f32::min);
    let edge_tol = drawing.stroke_nm.map_or(6., |w| (w as f32 * scale / 2.).max(6.));
    let n = drawing.points.len();
    let side = (0..n)
        .filter(|&i| rr.side_of_edge(i).is_some())
        .filter_map(|i| {
            let (_, distance) = crate::path_edit::projection(pointer, screen(drawing.points[i]), screen(drawing.points[(i + 1) % n]));
            (distance <= edge_tol).then_some((i, distance))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1));
    if arc_distance <= arc_tol && side.is_none_or(|(_, d)| arc_distance <= d) {
        return None;
    }
    side.map(|(i, _)| Handle::Edge(i))
}

/// Prefer selected handles, then another edge. A selected closed path can be moved by its
/// interior when no edge is hit. Open-path edge drags continue to translate the whole path.
/// Prefer selected handles, then visible drawing ink, using the same resolved text as paint.
fn drag_target<'a>(
    pointer: Pos2,
    camera: &Camera,
    rect: Rect,
    view: BoardView<'_>,
    selected: Option<&'a Drawing>,
    drawings: &'a [Drawing],
) -> Option<(&'a Drawing, Option<Handle>)> {
    let canvas = Canvas { camera, rect };
    let handle = |drawing: &'a Drawing| {
        if drawing.is_anchored() {
            return hit(pointer, camera, rect, view, drawing).then_some((drawing, None));
        }
        if !drawing.arcs.is_empty() {
            if let Some(edge_handle) = rounded_rect_edge_hit(pointer, camera, rect, drawing) {
                return Some((drawing, Some(edge_handle)));
            }
            return hit(pointer, camera, rect, view, drawing).then_some((drawing, None));
        }
        let handle = canvas.handle(pointer, path(drawing))?;
        Some((drawing, drawing.arcs.is_empty().then_some(handle)))
    };
    selected
        .filter(|d| radial_center(view, d).is_some_and(|c| camera.screen(c, rect).distance(pointer) <= 6.))
        .map(|d| (d, None))
        .or_else(|| selected.and_then(handle))
        .or_else(|| drawings.iter().rev().find_map(handle))
        // The polygon body test closes arcs with imaginary chords. Curved paths
        // are moved by their ink or center grip, never by this straight-path fallback.
        .or_else(|| selected.filter(|drawing| drawing.arcs.is_empty() && canvas.hit_body(pointer, path(drawing))).map(|drawing| (drawing, None)))
}

/// Describe an insertion or removal on the selected path. The cursor position is captured
/// with the candidate so moving into the popup cannot change the addressed edge.
pub(super) fn vertex_menu(
    state: &State,
    view: BoardView<'_>,
    hidden: &BTreeSet<String>,
    pointer: Pos2,
    camera: &Camera,
    rect: Rect,
    source: ViewInput,
) -> Option<VertexMenu> {
    let drawing = state.geometry(view, hidden).into_iter().find(|drawing| {
        !drawing.is_anchored()
            && (drawing.arcs.is_empty() || crate::board_outline_corners::can_round(view, drawing))
            && state.selected.as_deref() == Some(drawing.id.to_string().as_str())
            && !hidden.contains(&drawing.layer.to_string())
    })?;
    let action = VertexAction::at(Canvas { camera, rect }, pointer, path(&drawing), pcbcraft_engine::board::zones::MAX_POINTS, |points| {
        !state.zone || pcbcraft_engine::board::zones::validate_outline(points).is_ok()
    })?;
    Some(VertexMenu { source, zone: state.zone, can_round: crate::board_outline_corners::can_round(view, &drawing), drawing, action })
}

/// Use one placement rule for the provisional segment and its eventual click.
fn draft_snap(pointer: Pos2, camera: &Camera, rect: Rect, drawings: &[Drawing], state: &State, bypass: bool) -> Snap {
    let canvas = Canvas { camera, rect };
    let contact = canvas.nearby_vertex(pointer, drawings.iter().flat_map(|drawing| drawing.points.iter().copied()));
    let previous = state.draft.as_ref().and_then(|draft| draft.points.last().copied()).filter(|_| state.tool == Some(Tool::Lines));
    canvas.snap(pointer, previous, contact, bypass)
}

/// Gather selectable edges for overlap cycling with the same hit tolerance as a click.
pub(super) fn edge_choices(
    state: &State,
    view: BoardView<'_>,
    hidden: &BTreeSet<String>,
    pointer: Pos2,
    camera: &Camera,
    rect: Rect,
) -> impl Iterator<Item = uuid::Uuid> {
    state
        .geometry(view, hidden)
        .into_iter()
        .rev()
        .filter(move |drawing| !hidden.contains(&drawing.layer.to_string()) && hit(pointer, camera, rect, view, drawing))
        .map(|drawing| drawing.id)
}

/// Construct a rectangle from two clicked opposite corners, preserving arbitrary draw direction.
fn rectangle(a: Point, b: Point) -> Option<Vec<Point>> {
    (a.x_nm != b.x_nm && a.y_nm != b.y_nm).then(|| vec![a, Point { x_nm: b.x_nm, y_nm: a.y_nm }, b, Point { x_nm: a.x_nm, y_nm: b.y_nm }])
}

/// Emit one create/update transaction; clicking an open path's first vertex makes closure explicit.
fn command(source: ViewInput, id: &'static str, mut params: Value) -> Command {
    params["expected_revision"] = json!(source.revision);
    Command::new(source, id, params)
}

/// Replace existing authored geometry through the same transaction used by command clients.
pub(super) fn update_path(source: ViewInput, zone: bool, drawing: &Drawing) -> Command {
    if zone {
        command(source, pcbcraft_engine::board::zones::SET_ZONE, json!({"zone":drawing.id,"points":drawing.points}))
    } else {
        let mut params = json!({"drawing":drawing.id,"points":drawing.points,"closed":drawing.closed});
        if !drawing.arcs.is_empty() {
            params["arcs"] = json!(drawing.arcs);
        }
        command(source, pcbcraft_engine::SET_DRAWING, params)
    }
}

/// Choose the existing typed command for the active material. Copper paths become atomic
/// track segments, including closure; other layers retain a graphic with its physical stroke.
/// Zones instead create nonconductive intent with their captured net target, or divide or cut an
/// existing zone. An over-limit
/// copper closure or incomplete zone returns None so the editable draft is retained.
fn create_path(
    source: ViewInput,
    view: BoardView<'_>,
    layer: &str,
    points: &[Point],
    closed: bool,
    width_nm: i64,
    zone: Option<ZoneUse<'_>>,
) -> Option<Command> {
    use pcbcraft_engine::board::zones::reshape::{SPLIT_ZONE, SUBTRACT_FROM_ZONE};
    if let Some(ZoneUse::Change(zone, change)) = zone {
        return match change {
            Reshape::Split => (points.len() >= 2).then(|| command(source, SPLIT_ZONE, json!({"zone":zone,"line":points}))),
            Reshape::Subtract => (closed && points.len() >= 3).then(|| command(source, SUBTRACT_FROM_ZONE, json!({"zone":zone,"points":points}))),
        };
    }
    if let Some(ZoneUse::Create(target)) = zone {
        if !closed || points.len() < 3 {
            return None;
        }
        return Some(command(source, pcbcraft_engine::board::zones::ADD_ZONE, json!({"layer":layer,"points":points,"target":target})));
    }
    if view.layers().iter().any(|record| record.id.to_string() == layer && record.purpose == LayerPurpose::Copper) {
        if points.len() + usize::from(closed) > pcbcraft_engine::board::track::MAX_PATH_POINTS {
            return None;
        }
        let mut path = points.to_vec();
        if closed && let Some(first) = points.first() {
            path.push(*first);
        }
        Some(command(source, pcbcraft_engine::ADD_TRACKS, json!({"layer":layer,"points":path,"width_nm":width_nm})))
    } else {
        Some(command(source, pcbcraft_engine::ADD_DRAWING, json!({"layer":layer,"points":points,"closed":closed,"stroke_nm":width_nm})))
    }
}

/// Route canvas-only drawing/selection/vertex and whole-graphic movement. Release over chrome,
/// right-click, stale input or a hidden/changed layer cannot commit an unfinished edit. A line or
/// shape that changes a zone needs that zone in view, not the active layer.
/// `selectable` gates existing graphics; explicitly chosen creation tools remain available.
#[allow(clippy::too_many_arguments)]
pub(super) fn interact(
    ui: &mut Ui,
    response: &Response,
    camera: &Camera,
    view: BoardView<'_>,
    state: &mut State,
    width_nm: i64,
    active: Option<&str>,
    hidden: &BTreeSet<String>,
    source: Option<ViewInput>,
    enabled: bool,
    move_requested: bool,
    selectable: bool,
) -> Interaction {
    let mut out = Interaction::default();
    state.committed = None;
    let rect = response.rect;
    let all = state.geometry(view, hidden);
    let drawings: Vec<_> = all.into_iter().filter(|drawing| !hidden.contains(&drawing.layer.to_string())).collect();
    if state.selected.as_ref().is_some_and(|id| !drawings.iter().any(|drawing| drawing.id.to_string() == *id)) {
        state.select(None);
    }
    if !state.selected_many.is_empty() {
        state.selected_many.retain(|id| drawings.iter().any(|drawing| drawing.id == *id));
        state.selected = if state.selected_many.len() == 1 { state.selected_many.first().map(ToString::to_string) } else { None };
    }
    if state.edit.as_ref().is_some_and(|edit| hidden.contains(&edit.drawing.layer.to_string())) {
        state.cancel();
    }
    let primary_down = ui.input(|input| input.pointer.primary_down());
    if state.blocked_press {
        state.blocked_press = primary_down;
        out.consumed = true;
        return out;
    }
    let stale = state.source().or(state.press).is_some_and(|old| Some(old) != source);
    if stale {
        state.cancel();
        state.layer = active.map(str::to_owned);
        state.blocked_press = primary_down;
        out.consumed = true;
        return out;
    }
    if !enabled || state.layer.as_deref() != active {
        state.cancel();
        state.layer = active.map(str::to_owned);
    }
    let Some(source) = source.filter(|_| enabled) else { return out };
    let selected = drawings.iter().find(|drawing| state.selected.as_ref() == Some(&drawing.id.to_string()));
    if response.contains_pointer()
        && ui.input(|input| input.pointer.primary_pressed())
        && (state.tool.is_some()
            || selectable
                && ui
                    .input(|input| input.pointer.press_origin())
                    .is_some_and(|at| drag_target(at, camera, rect, view, selected, &drawings).is_some()))
    {
        state.press = Some(source);
    }
    if ui.input(|input| input.pointer.primary_released()) {
        state.press = None;
    }

    if crate::board_canvas::secondary_pressed_here(response) && (state.tool.is_some() || state.edit.is_some()) {
        state.escape();
        out.consumed = true;
        return out;
    }
    if std::mem::take(&mut state.delete_requested)
        && let Some(drawing) = selected
    {
        out.command = Some(if state.zone {
            command(source, pcbcraft_engine::board::zones::DELETE_ZONES, json!({"zones":[drawing.id]}))
        } else {
            command(source, pcbcraft_engine::DELETE_DRAWING, json!({"drawing":drawing.id}))
        });
        out.consumed = true;
        return out;
    }
    let pointer = ui.input(|input| input.pointer.hover_pos());
    if let Some(placement) = state.code.clone().filter(|_| state.tool == Some(Tool::Code)) {
        out.consumed = true;
        if let Some(pointer) = pointer.filter(|point| rect.contains(*point) && response.clicked()) {
            let at = draft_snap(pointer, camera, rect, &drawings, state, ui.input(|input| input.modifiers.alt)).point;
            let params = json!({"layer":placement.layer,"points":[at],"closed":false,"code":placement.code});
            out.command = Some(command(placement.source, pcbcraft_engine::ADD_DRAWING, params));
            state.cancel();
        }
        return out;
    }
    if let Some(tool) = state.tool {
        out.consumed = true;
        let allowed = match state.reshape {
            // The shape goes to the zone's own layers, so only the zone has to be in view.
            Some((zone, _)) => {
                let shown = |layer: &uuid::Uuid| !hidden.contains(&layer.to_string());
                view.zones().iter().any(|record| record.id == zone && record.layers.iter().any(shown))
            }
            None => {
                let copper = |layer: &pcbcraft_engine::board::setup::Layer| {
                    Some(layer.id.to_string()).as_deref() == active && layer.purpose == LayerPurpose::Copper
                };
                can_draw(view, active, hidden)
                    && (!matches!(tool, Tool::Circle | Tool::Arc) || outline_active(view, active))
                    && (!state.zone || view.layers().iter().any(copper))
            }
        };
        if !allowed {
            state.cancel();
            return out;
        }
        if tool == Tool::Lines
            && std::mem::take(&mut state.backspace_requested)
            && let Some(draft) = &mut state.draft
        {
            draft.points.pop();
            if draft.points.is_empty() {
                state.draft = None;
            }
        }
        if std::mem::take(&mut state.finish_requested) {
            if let Some(draft) = state.draft.as_ref().filter(|draft| draft.points.len() >= 2) {
                out.command = create_path(
                    draft.source,
                    view,
                    &draft.layer,
                    &draft.points,
                    state.zone,
                    width_nm,
                    ZoneUse::of(state.reshape, state.zone_target.as_ref()),
                );
                if let Some(command) = &mut out.command {
                    command.retry = state.draft.take();
                }
            }
            return out;
        }
        let Some(pointer) = pointer.filter(|point| rect.contains(*point)) else { return out };
        let at = draft_snap(pointer, camera, rect, &drawings, state, ui.input(|input| input.modifiers.alt)).point;
        if response.clicked() {
            if let Some(draft) = &mut state.draft {
                if tool == Tool::Arc {
                    let center = draft.points[0];
                    if draft.points.len() == 1 {
                        if at != center {
                            draft.points.push(at);
                        }
                    } else if let Some((end, direction)) = crate::board_outline_dimensions::solver::arc(center, draft.points[1], at) {
                        let mut edit = command(
                            draft.source,
                            pcbcraft_engine::ADD_DRAWING,
                            json!({"layer":draft.layer,"stroke_nm":width_nm,"points":[draft.points[1],end],"closed":false,"arcs":[{"edge":0,"center":center,"direction":direction}]}),
                        );
                        edit.retry = state.draft.take();
                        out.command = Some(edit);
                    }
                } else if tool == Tool::Circle {
                    let center = draft.points[0];
                    if center != at {
                        let opposite = Point { x_nm: 2 * center.x_nm - at.x_nm, y_nm: 2 * center.y_nm - at.y_nm };
                        let arcs = [0, 1].map(|edge| json!({"edge":edge,"center":center,"direction":"clockwise"}));
                        let mut edit = command(
                            draft.source,
                            pcbcraft_engine::ADD_DRAWING,
                            json!({"layer":draft.layer,"stroke_nm":width_nm,"points":[at,opposite],"closed":true,"arcs":arcs}),
                        );
                        edit.retry = state.draft.take();
                        out.command = Some(edit);
                    }
                } else if tool == Tool::Rectangle {
                    if let Some(points) = rectangle(draft.points[0], at) {
                        out.command = create_path(
                            draft.source,
                            view,
                            &draft.layer,
                            &points,
                            true,
                            width_nm,
                            ZoneUse::of(state.reshape, state.zone_target.as_ref()),
                        );
                        if let Some(command) = &mut out.command {
                            command.retry = state.draft.take();
                        }
                    }
                } else {
                    let close = !matches!(state.reshape, Some((_, Reshape::Split)))
                        && draft.points.len() >= 3
                        && camera.screen(draft.points[0], rect).distance(pointer) <= 8.;
                    if !close && draft.points.last() != Some(&at) && draft.points.len() < 256 {
                        draft.points.push(at);
                    }
                    if (close || response.double_clicked()) && draft.points.len() >= 2 {
                        out.command = create_path(
                            draft.source,
                            view,
                            &draft.layer,
                            &draft.points,
                            close || state.zone,
                            width_nm,
                            ZoneUse::of(state.reshape, state.zone_target.as_ref()),
                        );
                        if let Some(command) = &mut out.command {
                            command.retry = state.draft.take();
                        }
                    }
                }
            } else if response.clicked() {
                state.draft = Some(Draft { source, layer: active.unwrap_or_default().to_owned(), points: vec![at] });
            }
        }
        return out;
    }
    if !selectable {
        return out;
    }
    let modifiers = ui.input(|input| input.modifiers);
    let extend = modifiers.shift || modifiers.ctrl || modifiers.command;
    if state.edit.is_none() && ((!extend && response.drag_started_by(PointerButton::Primary)) || (move_requested && selected.is_some())) {
        let origin = if move_requested {
            pointer
                .filter(|point| rect.contains(*point))
                .or_else(|| selected.and_then(|drawing| drawing.points.first()).map(|point| camera.screen(*point, rect)))
        } else {
            ui.input(|input| input.pointer.press_origin())
        };
        if let Some(origin) = origin
            && let Some((drawing, handle)) =
                if move_requested { selected.map(|drawing| (drawing, None)) } else { drag_target(origin, camera, rect, view, selected, &drawings) }
        {
            let radial = radial_center(view, drawing)
                .filter(|center| !move_requested && camera.screen(*center, rect).distance(origin) > 6. && hit(origin, camera, rect, view, drawing))
                .map(|center| RadialDrag { center, last: None });
            let rounded_edge = (!move_requested && !state.zone).then_some(handle).flatten().and_then(|h| match h {
                Handle::Edge(edge) => {
                    let rr = pcbcraft_engine::board::drawing::dimensions::rounded_rect(drawing)?;
                    let side = rr.side_of_edge(edge)?;
                    Some(RoundedEdgeDrag {
                        side,
                        fixed_nm: rr.fixed_coord(side),
                        start_coord_nm: rr.moving_coord(side),
                        origin_snapped: camera.snap(origin, rect),
                        origin_unsnapped: camera.unsnapped(origin, rect),
                        last_size: None,
                        last_valid: drawing.clone(),
                        last_target: None,
                        error: None,
                    })
                }
                Handle::Vertex(_) => None,
            });
            state.select(Some(drawing.id.to_string()));
            state.edit = Some(Edit {
                source,
                drawing: drawing.clone(),
                drag: Drag::new(Canvas { camera, rect }, path(drawing), origin, handle),
                held: !move_requested,
                handle,
                radial,
                rounded_edge,
            });
        }
    }
    if let Some(edit) = &mut state.edit {
        out.consumed = true;
        out.handle = edit.handle;
        if let Some(pointer) = pointer
            && let Some(radial) = &mut edit.radial
        {
            let at = if modifiers.alt { camera.unsnapped(pointer, rect) } else { camera.snap(pointer, rect) };
            let radius = pcbcraft_engine::board::drawing::dimensions::segment_length_nm(radial.center, at);
            if radial.last.as_ref().map(|v| v.0) != Some(radius) {
                use crate::board_outline_dimensions::solver;
                let result =
                    if edit.drawing.closed { solver::circle(view, &edit.drawing, 2 * radius) } else { solver::resize(&edit.drawing, 0, radius) };
                radial.last = Some((radius, result));
            }
        } else if let Some(pointer) = pointer
            && let Some(rounded) = &mut edit.rounded_edge
        {
            use pcbcraft_engine::board::drawing::dimensions::RoundedRect;
            let at = rounded.target(camera, rect, pointer, modifiers.alt);
            let dim_edit = RoundedRect::resize_edit(rounded.side, rounded.fixed_nm, at);
            let (_, _, size_nm) = RoundedRect::command_params(rounded.side, rounded.fixed_nm, at);
            if rounded.last_size != Some(size_nm) {
                rounded.last_size = Some(size_nm);
                match view.preview_outline_dimension(edit.drawing.id, dim_edit) {
                    Ok(plan) => {
                        let mut next = edit.drawing.clone();
                        next.points = plan.after;
                        next.arcs = plan.arcs;
                        rounded.last_valid = next;
                        rounded.last_target = Some(at);
                        rounded.error = None;
                    }
                    Err(error) => {
                        rounded.error = Some(error.to_string());
                    }
                }
            }
        } else if let Some(pointer) = pointer {
            let canvas = Canvas { camera, rect };
            let external = drawings.iter().filter(|drawing| drawing.id != edit.drawing.id).flat_map(|drawing| drawing.points.iter().copied());
            edit.drag.update(canvas, pointer, external, modifiers.alt);
        }
        let completed = if edit.held { response.drag_stopped_by(PointerButton::Primary) } else { response.clicked() && !move_requested };
        if completed {
            if response.contains_pointer() {
                if let Some(rounded) = &edit.rounded_edge {
                    if let Some(error) = &rounded.error {
                        out.error = Some(error.clone());
                        state.edit = None;
                        return out;
                    }
                    if rounded.last_valid != edit.drawing
                        && let Some(target) = rounded.last_target
                    {
                        let (dim, anchor, value_nm) =
                            pcbcraft_engine::board::drawing::dimensions::RoundedRect::command_params(rounded.side, rounded.fixed_nm, target);
                        out.command = Some(command(
                            edit.source,
                            pcbcraft_engine::SET_OUTLINE_DIMENSION,
                            json!({"drawing": edit.drawing.id, "dimension": dim, "anchor": anchor, "value_nm": value_nm}),
                        ));
                        state.committed = Some(rounded.last_valid.clone());
                    }
                    state.edit = None;
                    return out;
                }
                let mut candidate = match edit.preview() {
                    Ok(d) => d,
                    Err(error) => {
                        out.error = Some(error);
                        state.edit = None;
                        return out;
                    }
                };
                if candidate.arcs.is_empty() && !candidate.closed && candidate.points.len() > 3 && candidate.points.first() == candidate.points.last()
                {
                    candidate.points.pop();
                    candidate.closed = true;
                }
                out.command = Some(update_path(edit.source, state.zone, &candidate));
                state.committed = Some(candidate);
            }
            state.edit = None;
        } else if edit.held && !ui.input(|input| input.pointer.primary_down()) {
            state.edit = None;
        }
    } else if response.clicked() {
        let selected =
            pointer.and_then(|pointer| drawings.iter().rev().find(|drawing| hit(pointer, camera, rect, view, drawing))).map(|drawing| drawing.id);
        if extend {
            if let Some(id) = selected {
                let mut selection = state.selection();
                if !(modifiers.ctrl || modifiers.command) || !selection.remove(&id) {
                    selection.insert(id);
                }
                state.select_many(selection);
            }
        } else {
            state.select(selected.map(|id| id.to_string()));
            if !state.zone
                && let Some(at) = pointer
                && let Some(drawing) = drawings.iter().find(|d| Some(d.id) == selected)
                && !drawing.is_anchored()
            {
                if drawing.arcs.is_empty() {
                    if let Some(handle) = (Canvas { camera, rect }).handle(at, path(drawing)) {
                        state.dimensions.pick(source, handle);
                    }
                } else if drawing.closed && drawing.points.len() >= 4 {
                    let p = camera.unsnapped(at, rect);
                    let scale = camera.unit_step() / pcbcraft_engine::schematic::GRID_NM as f32;
                    let tolerance = 5. / scale + drawing.stroke_nm.unwrap_or_default() as f32 * 0.5;
                    if let Some(arc) = drawing.arcs.iter().find(|arc| {
                        drawing.arc_geometry(arc).is_ok_and(|a| a.distance_to_point((p.x_nm as f64, p.y_nm as f64)) <= f64::from(tolerance))
                    }) {
                        state.dimensions.pick(source, Handle::Edge(arc.edge));
                    } else if response.double_clicked()
                        && let Some(Handle::Vertex(i)) = (Canvas { camera, rect }).handle(at, path(drawing))
                        && pcbcraft_engine::board::drawing::eligible_corners(drawing).contains(&i)
                    {
                        state.dimensions.pick(source, Handle::Vertex(i));
                    }
                }
            }
        }
        out.consumed = selected.is_some();
    }
    out
}

/// Paint one code around `centre`, encoding it again only when its settings changed.
#[allow(clippy::too_many_arguments)]
fn paint_code(
    painter: &egui::Painter,
    rect: Rect,
    camera: &Camera,
    inks: &mut BTreeMap<uuid::Uuid, (Code, Vec<CodeSquare>)>,
    id: uuid::Uuid,
    code: &Code,
    centre: Point,
    color: egui::Color32,
) {
    let cached = inks.entry(id).or_insert_with(|| (code.clone(), code.ink(Point { x_nm: 0, y_nm: 0 })));
    if cached.0 != *code {
        *cached = (code.clone(), code.ink(Point { x_nm: 0, y_nm: 0 }));
    }
    crate::board_code::paint(painter, &cached.1, color, |at| camera.screen(Point { x_nm: centre.x_nm + at.x_nm, y_nm: centre.y_nm + at.y_nm }, rect));
}

/// Use the same screen tolerance and bounded sampling as rounded copper.
pub(super) fn paint_arc(
    p: &egui::Painter,
    arc: &pcbcraft_engine::board::arc::geometry::ArcGeometry,
    camera: &Camera,
    rect: Rect,
    stroke: egui::Stroke,
) {
    let tolerance = 0.25 * pcbcraft_engine::schematic::GRID_NM as f64 / f64::from(camera.unit_step());
    let points = arc.display_points(tolerance).into_iter().map(|pt| camera.screen(pt, rect)).collect();
    p.add(egui::Shape::line(points, stroke));
}

/// Paint only visible layer graphics and disposable previews; selected vertices are handles,
/// not copper pads or electrical edit selections. Physical widths scale with the camera;
/// legacy hairlines retain their original presentation.
/// Return the visible selected outline for dimension placement, following an in-progress drag.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint(
    painter: &egui::Painter,
    rect: Rect,
    camera: &Camera,
    view: BoardView<'_>,
    state: &mut State,
    width_nm: i64,
    hidden: &BTreeSet<String>,
    appearance: &crate::board_appearance::Appearance,
    palette: Option<&std::collections::BTreeMap<uuid::Uuid, egui::Color32>>,
) -> Option<Drawing> {
    let layers = view.layers();
    let mut visible_fills = BTreeSet::new();
    let mut visible_codes = BTreeSet::new();
    let mut dimensioned = None;
    for mut drawing in state.geometry(view, hidden).into_iter().filter(|drawing| !hidden.contains(&drawing.layer.to_string())) {
        if let Some(edit) = state.edit.as_ref().filter(|edit| edit.drawing.id == drawing.id) {
            if let Ok(candidate) = edit.preview() {
                drawing = candidate;
            }
        } else if let Some(committed) = state.committed.as_ref().filter(|committed| committed.id == drawing.id) {
            drawing = committed.clone();
        }
        let selected = state.selected.as_ref() == Some(&drawing.id.to_string()) || state.selected_many.contains(&drawing.id);
        if !state.zone
            && ((drawing.closed && drawing.arcs.is_empty())
                || (layers.iter().any(|layer| layer.id == drawing.layer && layer.purpose == LayerPurpose::Outline)
                    && (drawing.arcs.is_empty()
                        || drawing.closed
                        || drawing.single_arc().is_some()
                        || pcbcraft_engine::board::circular_guide::drawing_geometry(&drawing).is_some())))
            && !drawing.is_anchored()
            && state.selected.as_ref() == Some(&drawing.id.to_string())
        {
            dimensioned = Some(drawing.clone());
        }
        let net_color = palette.and_then(|palette| {
            let zone = view.zones().iter().find(|zone| zone.id == drawing.id)?;
            (view.zone_net_state(zone.net) == "active").then(|| palette.get(&zone.net)).flatten().copied()
        });
        let color = net_color.unwrap_or_else(|| {
            layers
                .iter()
                .find(|layer| layer.id == drawing.layer)
                .map_or(pcbcraft_chrome::canvas_scheme::active().text, |layer| appearance.color(view, layer))
        });
        if let Some(width) = drawing.stroke_nm.filter(|_| drawing.text.is_some()) {
            let width = width as f32 * camera.unit_step() / pcbcraft_engine::schematic::GRID_NM as f32;
            let color = if selected { pcbcraft_chrome::canvas_scheme::active().selection } else { color };
            for path in view.drawing_text_paths(&drawing) {
                let mut screen = path.into_iter().map(|point| camera.screen(point, rect));
                if let Some(mut previous) = screen.next() {
                    let mut segments = screen.peekable();
                    if segments.peek().is_none() {
                        pcbcraft_chrome::board::track(painter, [previous; 2], width, color, false, false);
                    }
                    for next in segments {
                        pcbcraft_chrome::board::track(painter, [previous, next], width, color, false, false);
                        previous = next;
                    }
                }
            }
            continue;
        }
        if let (Some(code), Some(&centre)) = (&drawing.code, drawing.points.first()) {
            visible_codes.insert(drawing.id);
            let code = view.resolved_code(code, Some(centre));
            let color = if selected { pcbcraft_chrome::canvas_scheme::active().selection } else { color };
            paint_code(painter, rect, camera, &mut state.code_inks, drawing.id, &code, centre, color);
            continue;
        }
        if selected
            && !state.zone
            && let Some(center) = radial_center(view, &drawing)
        {
            pcbcraft_chrome::board::vertex_handles(painter, [camera.screen(center, rect)], pcbcraft_chrome::canvas_scheme::active().selection);
        }
        if let Some((center, radius)) = pcbcraft_engine::board::circular_guide::drawing_geometry(&drawing) {
            let scale = camera.unit_step() / pcbcraft_engine::schematic::GRID_NM as f32;
            let color = if selected { pcbcraft_chrome::canvas_scheme::active().selection } else { color };
            painter.circle_stroke(
                camera.screen(center, rect),
                radius as f32 * scale,
                egui::Stroke::new(drawing.stroke_nm.map_or(1., |w| w as f32 * scale).max(1.), color),
            );
            continue;
        }
        if let Some(arc) = drawing.single_arc() {
            let scale = camera.unit_step() / pcbcraft_engine::schematic::GRID_NM as f32;
            let color = if selected { pcbcraft_chrome::canvas_scheme::active().selection } else { color };
            paint_arc(painter, &arc, camera, rect, egui::Stroke::new((drawing.stroke_nm.unwrap_or_default() as f32 * scale).max(1.), color));
            continue;
        }
        if !drawing.arcs.is_empty() {
            let scale = camera.unit_step() / pcbcraft_engine::schematic::GRID_NM as f32;
            let color = if selected { pcbcraft_chrome::canvas_scheme::active().selection } else { color };
            let stroke = egui::Stroke::new(drawing.stroke_nm.map_or(1.5, |w| w as f32 * scale).max(1.), color);
            for i in 0..drawing.points.len() - usize::from(!drawing.closed) {
                if let Ok(j) = drawing.arcs.binary_search_by_key(&i, |a| a.edge) {
                    if let Ok(arc) = drawing.arc_geometry(&drawing.arcs[j]) {
                        paint_arc(painter, &arc, camera, rect, stroke);
                    }
                } else {
                    painter.line_segment(
                        [camera.screen(drawing.points[i], rect), camera.screen(drawing.points[(i + 1) % drawing.points.len()], rect)],
                        stroke,
                    );
                }
            }
            if selected {
                pcbcraft_chrome::board::vertex_handles(
                    painter,
                    pcbcraft_engine::board::drawing::eligible_corners(&drawing).iter().map(|&i| camera.screen(drawing.points[i], rect)),
                    color,
                );
            }
            continue;
        }
        let screen: Vec<_> = drawing.points.iter().map(|point| camera.screen(*point, rect)).collect();
        if state.zone {
            let holes: Vec<Vec<_>> = view
                .zones()
                .iter()
                .find(|zone| zone.id == drawing.id)
                .into_iter()
                .flat_map(|zone| &zone.holes)
                .map(|ring| ring.iter().map(|p| camera.screen(*p, rect)).collect())
                .collect();
            pcbcraft_chrome::board::zone_hatch_with_holes(painter, &screen, &holes, color);
            for ring in holes {
                pcbcraft_chrome::board::drawing(painter, ring, true, None, selected, false, color);
            }
        }
        let stroke = drawing.stroke_nm.map(|width| width as f32 * camera.unit_step() / pcbcraft_engine::schematic::GRID_NM as f32);
        let mut filled = false;
        if drawing.filled {
            visible_fills.insert(drawing.id);
            let bounds = Rect::from_points(&screen);
            if rect.intersects(bounds) {
                use pcbcraft_geometry::substrate::{BoardPoint, polygon_triangles};
                let cache = state.filled_meshes.entry(drawing.id).or_insert_with(|| FilledMesh { points: Vec::new(), faces: Vec::new() });
                if cache.points != drawing.points {
                    let points: Vec<_> = drawing.points.iter().map(|point| BoardPoint([point.x_nm, point.y_nm])).collect();
                    cache.faces = polygon_triangles(&points).unwrap_or_default();
                    cache.points.clone_from(&drawing.points);
                }
                if !cache.faces.is_empty() {
                    let color = pcbcraft_chrome::board::copper_emphasis(color, selected.then_some(true));
                    let mut mesh = egui::Mesh::default();
                    for &point in &screen {
                        mesh.colored_vertex(point, color);
                    }
                    mesh.indices = cache.faces.iter().flatten().copied().collect();
                    painter.add(egui::Shape::mesh(mesh));
                    filled = true;
                }
            } else if !stroke.is_some_and(|width| rect.intersects(bounds.expand(width.max(1.) / 2. + 2.))) {
                continue;
            }
        }
        if !filled || stroke.is_some() {
            pcbcraft_chrome::board::drawing(painter, screen, drawing.closed, stroke, selected, false, color);
        } else if selected {
            pcbcraft_chrome::board::drawing_vertices(painter, &screen, drawing.closed);
        }
    }
    state.filled_meshes.retain(|id, _| visible_fills.contains(id));
    if let Some(placement) = &state.code
        && let Some(pointer) = painter.ctx().input(|input| input.pointer.hover_pos()).filter(|pointer| rect.contains(*pointer))
    {
        visible_codes.insert(uuid::Uuid::nil());
        let visible: Vec<_> = state.geometry(view, hidden).into_iter().filter(|drawing| !hidden.contains(&drawing.layer.to_string())).collect();
        let snap = draft_snap(pointer, camera, rect, &visible, state, painter.ctx().input(|input| input.modifiers.alt));
        let color = layers
            .iter()
            .find(|layer| layer.id == placement.layer)
            .map_or(pcbcraft_chrome::canvas_scheme::active().text, |layer| appearance.color(view, layer));
        let code = view.resolved_code(&placement.code, Some(snap.point));
        paint_code(painter, rect, camera, &mut state.code_inks, uuid::Uuid::nil(), &code, snap.point, color.gamma_multiply(0.7));
        (Canvas { camera, rect }).paint_guides(painter, snap);
    }
    state.code_inks.retain(|id, _| visible_codes.contains(id));
    if let Some(snap) = state.edit.as_ref().and_then(|edit| edit.drag.alignment) {
        (Canvas { camera, rect }).paint_guides(painter, snap);
    }
    if let Some(draft) = &state.draft
        && let Some(pointer) = painter.ctx().input(|input| input.pointer.hover_pos())
    {
        let visible: Vec<_> = state.geometry(view, hidden).into_iter().filter(|drawing| !hidden.contains(&drawing.layer.to_string())).collect();
        let snap = draft_snap(pointer, camera, rect, &visible, state, painter.ctx().input(|input| input.modifiers.alt));
        let at = snap.point;
        if state.tool == Some(Tool::Arc) {
            let center = draft.points[0];
            let stroke = egui::Stroke::new(1.5, pcbcraft_chrome::canvas_scheme::active().selection);
            if let Some(&start) = draft.points.get(1) {
                if let Some((end, direction)) = crate::board_outline_dimensions::solver::arc(center, start, at)
                    && let Ok(arc) = pcbcraft_engine::board::arc::geometry::ArcGeometry::from_stroke(center, start, end, direction, 100_000)
                {
                    paint_arc(painter, &arc, camera, rect, stroke);
                }
            } else {
                painter.line_segment([camera.screen(center, rect), camera.screen(at, rect)], stroke);
            }
            pcbcraft_chrome::board::drawing_target(painter, camera.screen(center, rect));
        } else if state.tool == Some(Tool::Circle) {
            let center = camera.screen(draft.points[0], rect);
            let rim = camera.screen(at, rect);
            painter.circle_stroke(center, center.distance(rim), egui::Stroke::new(1.5, pcbcraft_chrome::canvas_scheme::active().selection));
            pcbcraft_chrome::board::drawing_target(painter, center);
        } else {
            let points = if state.tool == Some(Tool::Rectangle) {
                rectangle(draft.points[0], at).unwrap_or_else(|| vec![draft.points[0], at])
            } else {
                let mut points = draft.points.clone();
                points.push(at);
                points
            };
            pcbcraft_chrome::board::drawing(
                painter,
                points.iter().map(|point| camera.screen(*point, rect)).collect(),
                state.tool == Some(Tool::Rectangle),
                Some(width_nm as f32 * camera.unit_step() / pcbcraft_engine::schematic::GRID_NM as f32),
                false,
                true,
                view.layers()
                    .iter()
                    .find(|layer| layer.id.to_string() == draft.layer)
                    .map_or(pcbcraft_chrome::canvas_scheme::active().text, |layer| appearance.color(view, layer)),
            );
        }
        (Canvas { camera, rect }).paint_guides(painter, snap);
        pcbcraft_chrome::board::drawing_target(painter, camera.screen(at, rect));
    }
    dimensioned
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{click, click_canvas_at, harness};
    use egui_kittest::kittest::Queryable;

    #[test]
    fn fillet_picking_and_translation_follow_the_sweep() {
        let mut h = harness();
        h.set_size(egui::vec2(1400., 900.));
        h.state_mut().run("project.new", &json!({"create_board":true}));
        h.run();
        click(&mut h, "Choose workspace");
        click(&mut h, "PCB Layout");
        click(&mut h, "Activate layer Board Outline");
        let layer = h.state().views.active.board.active_layer.clone().unwrap();
        let rev = h.state().session().revision();
        let pt = |x_nm, y_nm| Point { x_nm, y_nm };
        let points = [pt(0, 0), pt(20_000_000, 0), pt(20_000_000, 20_000_000), pt(0, 20_000_000)];
        h.state_mut().run(pcbcraft_engine::ADD_DRAWING, &json!({"layer":layer,"points":points,"closed":true,"expected_revision":rev}));
        let id = h.state().session().project().unwrap().boards().next().unwrap().drawings()[0].id;
        let rev = h.state().session().revision();
        h.state_mut().run(
            pcbcraft_engine::EDIT_OUTLINE_CORNERS,
            &json!({"drawing":id,"corners":[0],"size_nm":2_000_000,"style":"fillet","expected_revision":rev}),
        );
        let rect = h.get_by_label("PCB canvas").rect();
        let view = h.state().session().project().unwrap().boards().next().unwrap();
        let drawings = view.drawings();
        let drawing = &drawings[0];
        let mut camera = h.state().views.active.camera.clone();
        camera.set_zoom(5.);
        let state = &h.state().views.active.board.drawing;
        for mirrored in [false, true] {
            camera.set_mirrored(mirrored);
            for (point, expected) in [(pt(585_786, 585_786), true), (pt(1_000_000, 1_000_000), false)] {
                let at = camera.screen(point, rect);
                assert_eq!(hit(at, &camera, rect, view, drawing), expected);
                assert_eq!(edge_choices(state, view, &BTreeSet::new(), at, &camera, rect).next(), expected.then_some(id));
                for selected in [None, Some(drawing)] {
                    let target = drag_target(at, &camera, rect, view, selected, &drawings);
                    assert_eq!(target.map(|(d, handle)| (d.id, handle.is_none())), expected.then_some((id, true)));
                }
            }
        }
        let source = h.state().views.active.input(h.state().session()).unwrap();
        let drag = Drag::new(Canvas { camera: &camera, rect }, path(drawing), rect.center(), None);
        let mut edit = Edit { source, drawing: drawing.clone(), drag, held: true, handle: None, radial: None, rounded_edge: None };
        for dx in [5_000_000, 10_000_000] {
            for (p, original) in edit.drag.points.iter_mut().zip(&drawing.points) {
                p.x_nm = original.x_nm + dx;
            }
            let preview = edit.preview().unwrap();
            assert_eq!(preview.arcs[0].center, pt(2_000_000 + dx, 2_000_000));
            assert_eq!(preview.points[..2], [pt(dx, 2_000_000), pt(dx + 2_000_000, 0)]);
            assert_eq!(preview.arcs[0].direction, drawing.arcs[0].direction);
            assert_eq!(preview.arc_geometry(&preview.arcs[0]).unwrap().sweep(), drawing.arc_geometry(&drawing.arcs[0]).unwrap().sweep());
        }
        let preview = edit.preview().unwrap();
        let command = update_path(source, false, &preview);
        h.state_mut().run(command.id, &command.params);
        let committed = &h.state().session().project().unwrap().boards().next().unwrap().drawings()[0];
        assert_eq!(committed.points, preview.points);
        assert_eq!(committed.arcs, preview.arcs);
    }

    /// Two accepted nets share separate pads on each resistor, so crossing the first part's
    /// pads exercises a real engine refusal without a stale revision or invalid layer.
    fn two_net_board() -> egui_kittest::Harness<'static, crate::PcbApp> {
        use pcbcraft_engine::{CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_FOOTPRINT, PLACE_SYMBOL};
        let mut h = harness();
        h.set_size(egui::vec2(1400., 900.));
        h.state_mut().run("project.new", &json!({"create_board":true}));
        let mut symbols = Vec::new();
        for index in 0..2 {
            let revision = h.state().session().revision();
            h.state_mut().run(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":index*10_000_000,"y_nm":0,"expected_revision":revision}));
            let symbol = h.state().session().project().unwrap().symbols().last().unwrap().id();
            symbols.push(symbol.clone());
            let revision = h.state().session().revision();
            h.state_mut().run(PLACE_FOOTPRINT, &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":index*10_160_000,"y_nm":0,"expected_revision":revision}));
        }
        for terminal in ["1", "2"] {
            let revision = h.state().session().revision();
            h.state_mut().run(CONNECT_PINS, &json!({"from":{"symbol":symbols[0],"terminal":terminal},"to":{"symbol":symbols[1],"terminal":terminal},"expected_revision":revision}));
        }
        let revision = h.state().session().revision();
        h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":revision}));
        let revision = h.state().session().revision();
        h.state_mut().run(pcbcraft_engine::board::update::INITIALIZE_BASELINE, &json!({"expected_revision":revision}));
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
        h.run();
        click(&mut h, "Choose workspace");
        click(&mut h, "PCB Layout");
        click(&mut h, "Activate layer Top");
        h
    }

    /// Enter, path closure and rectangle completion retain their editable gesture when actual
    /// copper validation refuses a net short; correcting that gesture commits it exactly once.
    #[test]
    fn rejected_copper_completion_retains_draft_for_correction() {
        use pcbcraft_engine::persistence::encode_documents;
        for completion in ["enter", "close", "rectangle"] {
            let mut h = two_net_board();
            assert!(h.state_mut().views.active.camera.set_snap_nm(10_000));
            let view = h.state().session().project().unwrap().boards().next().unwrap();
            let part = view.footprints().next().unwrap();
            assert!(part.pads[0].net.is_some() && part.pads[1].net.is_some() && part.pads[0].net != part.pads[1].net);
            let mut pads = [part.pads[0].center, part.pads[1].center];
            pads.sort_by_key(|point| point.x_nm);
            let [a, b] = pads;
            let rectangle = completion == "rectangle";
            click(&mut h, "Draw");
            click(&mut h, if rectangle { "Draw rectangle on active layer" } else { "Draw lines on active layer" });
            let source = h.state().views.active.input(h.state().session()).unwrap();
            let layer = h.state().views.active.board.active_layer.clone().unwrap();
            let points = if rectangle {
                vec![a]
            } else {
                vec![a, Point { x_nm: a.x_nm, y_nm: a.y_nm + 5_000_000 }, Point { x_nm: b.x_nm, y_nm: b.y_nm + 5_000_000 }, b]
            };
            h.state_mut().views.active.board.drawing.draft = Some(Draft { source, layer, points: points.clone() });
            let original = encode_documents(h.state().session().snapshot().unwrap()).unwrap();
            let revision = h.state().session().revision();
            if completion == "enter" {
                h.key_press(egui::Key::Enter);
                h.run();
            } else {
                let at = if rectangle { Point { x_nm: b.x_nm, y_nm: b.y_nm + 5_000_000 } } else { a };
                let screen = h.state().views.active.camera.screen(at, h.get_by_label("PCB canvas").rect());
                click_canvas_at(&mut h, screen);
            }
            assert!(
                h.state().message.as_deref().is_some_and(|message| message.contains("would connect nets")),
                "{completion}: {:?}, pads={pads:?}, state={:?}, tracks={:?}",
                h.state().message,
                h.state().views.active.board.drawing,
                h.state().session().project().unwrap().boards().next().unwrap().tracks()
            );
            assert_eq!(h.state().session().revision(), revision);
            assert_eq!(encode_documents(h.state().session().snapshot().unwrap()).unwrap(), original);
            let draft = h.state().views.active.board.drawing.draft.as_ref().expect("rejected geometry remains editable");
            assert_eq!(draft.points, points);
            assert_eq!(draft.source, source);
            h.run_steps(3);
            assert_eq!(h.state().session().revision(), revision, "no automatic retry");
            if rectangle {
                let at = Point { x_nm: a.x_nm - 5_000_000, y_nm: a.y_nm + 5_000_000 };
                let screen = h.state().views.active.camera.screen(at, h.get_by_label("PCB canvas").rect());
                click_canvas_at(&mut h, screen);
            } else {
                h.key_press(egui::Key::Backspace);
                h.run();
                h.key_press(egui::Key::Enter);
                h.run();
            }
            assert!(h.state().message.is_none(), "{completion}: {:?}", h.state().message);
            assert!(h.state().views.active.board.drawing.draft.is_none());
            assert_eq!(h.state().views.active.board.drawing.tool, Some(if rectangle { Tool::Rectangle } else { Tool::Lines }));
            assert_eq!(h.state().session().revision(), revision + 1);
            assert_eq!(h.state().session().project().unwrap().boards().next().unwrap().tracks().len(), if rectangle { 4 } else { 2 });
            h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
            h.run();
            assert_eq!(encode_documents(h.state().session().snapshot().unwrap()).unwrap(), original);
        }
    }

    /// A full copper draft cannot close past the engine limit, but remains editable and can
    /// still finish as an open 256-point path without losing the user's geometry.
    #[test]
    fn max_length_copper_closure_retains_draft_until_open_finish() {
        let mut h = harness();
        h.set_size(egui::vec2(1400., 900.));
        h.state_mut().run("project.new", &json!({"create_board":true}));
        h.run();
        let revision = h.state().session().revision();
        h.state_mut().run(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
        h.run();
        click(&mut h, "Choose workspace");
        click(&mut h, "PCB Layout");
        let layer = h
            .state()
            .session()
            .project()
            .unwrap()
            .boards()
            .next()
            .unwrap()
            .layers()
            .into_iter()
            .find(|layer| layer.purpose == LayerPurpose::Copper)
            .unwrap()
            .id
            .to_string();
        h.state_mut().views.active.board.set_layer(&layer, true, None);
        h.run();
        click(&mut h, "Draw");
        click(&mut h, "Draw lines on active layer");
        let source = h.state().views.active.input(h.state().session()).unwrap();
        let points: Vec<_> = (0..256).map(|index| Point { x_nm: index * 100_000, y_nm: if index == 0 { 0 } else { 10_000_000 } }).collect();
        let first = h.state().views.active.camera.screen(points[0], h.get_by_label("PCB canvas").rect());
        h.state_mut().views.active.board.drawing.draft = Some(Draft { source, layer, points: points.clone() });
        let revision = h.state().session().revision();
        click_canvas_at(&mut h, first);
        assert_eq!(h.state().session().revision(), revision);
        assert_eq!(h.state().views.active.board.drawing.draft.as_ref().unwrap().points, points);
        h.key_press(egui::Key::Enter);
        h.run();
        assert!(h.state().views.active.board.drawing.draft.is_none());
        assert_eq!(h.state().session().project().unwrap().boards().next().unwrap().tracks().len(), 255);
        assert_eq!(h.state().session().revision(), revision + 1);
    }

    /// Comparing straight-side and corner-arc distances lets a press on a short straight side
    /// near a fillet join pick the side-resize handle, while a press on the arc or at the join
    /// still translates the whole outline.
    #[test]
    fn rounded_rect_side_hit_compares_arc_and_side_distances() {
        let mut h = harness();
        h.set_size(egui::vec2(1400., 900.));
        h.state_mut().run("project.new", &json!({"create_board": true}));
        h.run();
        let layer = h
            .state()
            .session()
            .project()
            .unwrap()
            .boards()
            .next()
            .unwrap()
            .layers()
            .into_iter()
            .find(|l| l.purpose == LayerPurpose::Outline)
            .unwrap()
            .id;
        let pt = |x, y| Point { x_nm: x, y_nm: y };
        // 10 × 10 mm rectangle with 4 mm corners -> 2 mm straight sides between tangent joins.
        let points = vec![
            pt(0, 4_000_000),
            pt(4_000_000, 0),
            pt(6_000_000, 0),
            pt(10_000_000, 4_000_000),
            pt(10_000_000, 6_000_000),
            pt(6_000_000, 10_000_000),
            pt(4_000_000, 10_000_000),
            pt(0, 6_000_000),
        ];
        let arcs = vec![
            json!({"edge": 0, "center": pt(4_000_000, 4_000_000), "direction": "clockwise"}),
            json!({"edge": 2, "center": pt(6_000_000, 4_000_000), "direction": "clockwise"}),
            json!({"edge": 4, "center": pt(6_000_000, 6_000_000), "direction": "clockwise"}),
            json!({"edge": 6, "center": pt(4_000_000, 6_000_000), "direction": "clockwise"}),
        ];
        let rev = h.state().session().revision();
        h.state_mut()
            .run(pcbcraft_engine::ADD_DRAWING, &json!({"layer": layer, "points": points, "arcs": arcs, "closed": true, "expected_revision": rev}));
        h.run();
        let view = h.state().session().project().unwrap().boards().next().unwrap();
        let drawings = view.drawings();
        let drawing = &drawings[0];
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(600., 600.));
        let mut camera = Camera::default();
        // Low zoom so the entire 2 mm side sits well inside the 5 px arc tolerance of both joins.
        camera.set_zoom(0.2);
        camera.center_on(pt(5_000_000, 5_000_000));

        // Pointer on the short top straight side near its join: closer to side (0 px) than arc (> 0 px).
        let on_short_side = camera.screen(pt(5_000_000, 0), rect);
        assert!(matches!(rounded_rect_edge_hit(on_short_side, &camera, rect, drawing), Some(Handle::Edge(1))));
        assert!(matches!(
            drag_target(on_short_side, &camera, rect, view, Some(drawing), &drawings).map(|(d, handle)| (d.id, handle)),
            Some((id, Some(Handle::Edge(1)))) if id == drawing.id
        ));

        // Pointer on the top-left corner arc midpoint: closer to arc (0 px) -> whole-outline translate.
        let on_arc = camera.screen(drawing.arc_geometry(&drawing.arcs[0]).unwrap().midpoint(), rect);
        assert!(rounded_rect_edge_hit(on_arc, &camera, rect, drawing).is_none());
        assert!(matches!(
            drag_target(on_arc, &camera, rect, view, Some(drawing), &drawings).map(|(d, handle)| (d.id, handle)),
            Some((id, None)) if id == drawing.id
        ));

        // Pointer right on the tangent join (0 == 0 tie): arc wins -> whole-outline translate.
        let on_join = camera.screen(pt(4_000_000, 0), rect);
        assert!(rounded_rect_edge_hit(on_join, &camera, rect, drawing).is_none());
    }

    /// A displayed join far from the origin must still tie with its side at maximum zoom.
    #[test]
    fn rounded_rect_high_zoom_join_moves_outline_but_nearby_side_resizes() {
        let pt = |x_nm, y_nm| Point { x_nm, y_nm };
        let join = pt(200_000_000, 0);
        let drawing = Drawing {
            id: uuid::Uuid::nil(),
            layer: uuid::Uuid::nil(),
            points: vec![pt(198_000_000, 2_000_000), join, pt(208_000_000, 0), pt(208_000_000, 10_000_000), pt(198_000_000, 10_000_000)],
            arcs: vec![pcbcraft_engine::board::drawing::DrawingArc {
                edge: 0,
                center: pt(200_000_000, 2_000_000),
                direction: pcbcraft_engine::board::arc::Direction::Clockwise,
            }],
            closed: true,
            filled: false,
            stroke_nm: None,
            text: None,
            code: None,
        };
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(600., 600.));
        let mut camera = Camera::default();
        camera.set_zoom(1024.);
        for mirrored in [false, true] {
            camera.set_mirrored(mirrored);
            camera.center_on(join);
            let at = camera.screen(join, rect);
            assert!(rounded_rect_edge_hit(at, &camera, rect, &drawing).is_none());
            let along = at + egui::vec2(if mirrored { -1. } else { 1. }, 0.);
            assert!(matches!(rounded_rect_edge_hit(along, &camera, rect, &drawing), Some(Handle::Edge(1))));
        }
    }

    /// Dragging a rounded side captures the grab offset at pointer press so a parallel drag with
    /// snapping off leaves the outline unchanged and a perpendicular drag applies the exact delta.
    #[test]
    fn rounded_edge_drag_preserves_grab_offset() {
        let mut h = harness();
        h.set_size(egui::vec2(1400., 900.));
        h.state_mut().run("project.new", &json!({"create_board": true}));
        h.run();
        let layer = h
            .state()
            .session()
            .project()
            .unwrap()
            .boards()
            .next()
            .unwrap()
            .layers()
            .into_iter()
            .find(|l| l.purpose == LayerPurpose::Outline)
            .unwrap()
            .id;
        let rev = h.state().session().revision();
        let pts = [(0, 0), (80_000_000, 0), (80_000_000, 50_000_000), (0, 50_000_000)].map(|(x_nm, y_nm)| Point { x_nm, y_nm });
        h.state_mut().run(pcbcraft_engine::ADD_DRAWING, &json!({"layer": layer, "points": pts, "closed": true, "expected_revision": rev}));
        h.run();
        let id = h.state().session().project().unwrap().boards().next().unwrap().drawings()[0].id;
        let rev = h.state().session().revision();
        h.state_mut()
            .run(pcbcraft_engine::EDIT_OUTLINE_CORNERS, &json!({"expected_revision": rev, "drawing": id, "style": "round", "size_nm": 2_000_000}));
        h.run();
        let drawing = h.state().session().project().unwrap().boards().next().unwrap().drawings()[0].clone();
        let rr = pcbcraft_engine::board::drawing::dimensions::rounded_rect(&drawing).unwrap();
        let side = pcbcraft_engine::board::drawing::dimensions::RoundedRectSide::Right;
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(800., 600.));
        let mut camera = Camera::default();
        camera.set_zoom(1.0);
        camera.set_snap_nm(1_000_000);
        camera.center_on(Point { x_nm: 40_000_000, y_nm: 25_000_000 });

        // Press slightly inside the right side (79.4 mm instead of 80.0 mm).
        let press_pos = camera.screen(Point { x_nm: 79_400_000, y_nm: 25_000_000 }, rect);
        let drag = RoundedEdgeDrag {
            side,
            fixed_nm: rr.fixed_coord(side),
            start_coord_nm: rr.moving_coord(side),
            origin_snapped: camera.snap(press_pos, rect),
            origin_unsnapped: camera.unsnapped(press_pos, rect),
            last_size: None,
            last_valid: drawing,
            last_target: None,
            error: None,
        };

        // Purely vertical drag (same X = 79.4 mm) leaves right side at 80 mm with or without snap.
        let parallel_pos = camera.screen(Point { x_nm: 79_400_000, y_nm: 35_000_000 }, rect);
        assert_eq!(drag.target(&camera, rect, parallel_pos, true).x_nm, 80_000_000);
        assert_eq!(drag.target(&camera, rect, parallel_pos, false).x_nm, 80_000_000);

        // Moving +5 mm right (to 84.4 mm) shifts the right side from 80 mm to 85 mm cleanly.
        let perp_pos = camera.screen(Point { x_nm: 84_400_000, y_nm: 35_000_000 }, rect);
        assert!((drag.target(&camera, rect, perp_pos, true).x_nm - 85_000_000).abs() <= 10_000);
        assert_eq!(drag.target(&camera, rect, perp_pos, false).x_nm, 85_000_000);
    }
}
