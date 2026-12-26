//! Standalone lines and rectangles on schematic sheets. They submit the same engine commands as
//! headless and live MCP clients, draw the same dash and dot pieces as PDF output, and carry no
//! connections: picking and drawing them never consults or changes wires, pins or labels.
use crate::{
    PcbApp, ViewInput,
    schematic_canvas::{Camera, Click, Tool},
};
use egui::{Key, Modifiers, Painter, Pos2, Rect, Response, Ui};
use pcbcraft_chrome::{MenuItem, Tokens, shell, units};
use pcbcraft_engine::{
    Project, SheetTarget,
    schematic::{GRID_NM, Point},
    selection::Selection,
    sheet_graphics::{self as engine, LineStyle, Shape, SheetGraphic},
};
use serde_json::json;

/// Screen distance, in points, within which a click reaches a drawing's line or a handle.
const PICK_PX: f32 = 4.;
/// Screen distance, in points, within which a press grabs a handle of the selected drawing.
const HANDLE_PX: f32 = 6.;

/// The two drawing tools.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Line,
    Rectangle,
}

impl Kind {
    /// Stable name for live tool inspection and status text.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Line => "line",
            Self::Rectangle => "rectangle",
        }
    }
}

/// The state of an active drawing gesture.
#[derive(Clone, Debug)]
pub(crate) enum Draft {
    /// Points clicked so far for a new drawing. A line collects one point per click; a
    /// rectangle holds its first corner until the second click.
    Draw { kind: Kind, points: Vec<Point> },
    /// A held drag of one handle of an existing drawing, by index into [`handles`].
    Handle { graphic: SheetGraphic, handle: usize },
}

/// Canvas context-menu rows for one drawing.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Action {
    Move,
    Delete,
}

/// The points a drawing can be reshaped by: each point of a line, or a rectangle's corners
/// clockwise from its stored top-left corner.
pub(crate) fn handles(shape: &Shape) -> Vec<Point> {
    match shape {
        Shape::Line { points } => points.clone(),
        Shape::Rectangle { start, end } => {
            vec![*start, Point { x_nm: end.x_nm, y_nm: start.y_nm }, *end, Point { x_nm: start.x_nm, y_nm: end.y_nm }]
        }
    }
}

/// The shape after moving one handle to `to`. A rectangle keeps the opposite corner fixed.
/// The result is not validated; the engine refuses a degenerate or out-of-area shape.
pub(crate) fn reshaped(shape: &Shape, handle: usize, to: Point) -> Shape {
    match shape {
        Shape::Line { points } => {
            let mut points = points.clone();
            if let Some(point) = points.get_mut(handle) {
                *point = to;
            }
            Shape::Line { points }
        }
        Shape::Rectangle { .. } => {
            let corners = handles(shape);
            Shape::Rectangle { start: corners[(handle + 2) % 4], end: to }.normalized()
        }
    }
}

/// Distance from `p` to the segment `a`–`b`, in screen points.
fn distance(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let t = if ab.length_sq() > 0. { ((p - a).dot(ab) / ab.length_sq()).clamp(0., 1.) } else { 0. };
    p.distance(a + ab * t)
}

/// Whether a screen point lies on a drawing's line, within half its width plus a small margin.
/// The inside of a rectangle is not part of it, so objects drawn inside stay reachable.
fn touches(camera: &Camera, rect: Rect, graphic: &SheetGraphic, point: Pos2) -> bool {
    let reach = graphic.stroke_width_nm as f32 * camera.unit_step() / GRID_NM as f32 / 2. + PICK_PX;
    let outline: Vec<Pos2> = graphic.shape.outline().into_iter().map(|p| camera.screen(p, rect)).collect();
    outline.windows(2).any(|pair| distance(point, pair[0], pair[1]) <= reach)
}

/// The topmost drawing whose line passes under a screen point, ignoring selection filters.
/// Callers apply the Graphics filter and the precedence of other objects.
pub(crate) fn at<'a>(project: &'a Project, camera: &Camera, rect: Rect, point: Pos2) -> Option<&'a SheetGraphic> {
    project.graphics().iter().rev().find(|graphic| touches(camera, rect, graphic, point))
}

/// The index of the handle of `graphic` under a screen point, if any.
fn handle_at(camera: &Camera, rect: Rect, graphic: &SheetGraphic, point: Pos2) -> Option<usize> {
    handles(&graphic.shape).into_iter().position(|handle| camera.screen(handle, rect).distance(point) <= HANDLE_PX)
}

/// The screen points of a drawing's outline, for box selection.
pub(crate) fn screen_outline(camera: &Camera, rect: Rect, graphic: &SheetGraphic) -> Vec<Pos2> {
    graphic.shape.outline().into_iter().map(|p| camera.screen(p, rect)).collect()
}

/// Smallest on-screen dash or dot period, in points, drawn as a pattern; a finer pattern
/// would not show and is drawn solid.
const MIN_PERIOD_PX: f32 = 2.;

/// Most dash and dot pieces the canvas strokes in one frame, across every drawing on the sheet.
/// Each piece is a segment and two discs, so this keeps a frame near 25 000 shapes however many
/// patterned drawings are visible. It still covers a dotted rectangle around a whole 4K view at
/// the densest pattern drawn, about 6 000 pieces, so ordinary sheets never reach it.
const FRAME_PIECES: usize = 8_192;

/// The pieces the canvas strokes for a drawing at `px_per_nm` screen points per nanometre,
/// limited to the model rectangle `window`, charging the frame's remaining piece `budget`.
/// A pattern finer than [`MIN_PERIOD_PX`] is the whole outline. Otherwise the engine's bound on
/// the pieces near the window is charged first: a drawing whose bound fits is split into only
/// those pieces, and one whose bound doesn't is drawn as its solid outline, charging nothing.
/// Drawings are charged in sheet order, so the same view of the same sheet always patterns the
/// same drawings and a frame never strokes more than [`FRAME_PIECES`] dashes and dots; each
/// solid drawing adds its one outline.
fn canvas_pieces(graphic: &SheetGraphic, px_per_nm: f32, window: [Point; 2], budget: &mut usize) -> Vec<Vec<Point>> {
    if let Some(period) = graphic.pattern_period_nm()
        && period as f32 * px_per_nm >= MIN_PERIOD_PX
        && let Some(bound) = graphic.pieces_within_bound(window)
        && bound <= *budget
    {
        *budget -= bound;
        return graphic.strokes_within(window);
    }
    vec![graphic.shape.outline()]
}

/// Stroke a drawing's pieces with round ends at its physical width, never thinner than the
/// shared minimum drawing stroke. Only pieces near the visible canvas are computed, charged to
/// the frame's piece `budget`; a drawing outside the canvas charges nothing.
fn stroke(painter: &egui::Painter, camera: &Camera, rect: Rect, graphic: &SheetGraphic, ink: egui::Color32, budget: &mut usize) {
    let [min, max] = graphic.extent();
    if !Rect::from_two_pos(camera.screen(min, rect), camera.screen(max, rect)).intersects(rect) {
        return;
    }
    let px_per_nm = camera.unit_step() / GRID_NM as f32;
    let (a, b) = (camera.unsnapped(rect.min, rect), camera.unsnapped(rect.max, rect));
    let window = [Point { x_nm: a.x_nm.min(b.x_nm), y_nm: a.y_nm.min(b.y_nm) }, Point { x_nm: a.x_nm.max(b.x_nm), y_nm: a.y_nm.max(b.y_nm) }];
    let width = (graphic.stroke_width_nm as f32 * px_per_nm).max(pcbcraft_chrome::authoring::MIN_DRAWING_STROKE);
    for piece in canvas_pieces(graphic, px_per_nm, window, budget) {
        let points: Vec<Pos2> = piece.into_iter().map(|p| camera.screen(p, rect)).collect();
        pcbcraft_chrome::board::physical_stroke(painter, &points, false, width, ink);
    }
}

/// The drawing an active gesture previews at the pointer, if it has enough points.
fn preview(draft: &Draft, pointer: Point) -> Option<SheetGraphic> {
    let shape = match draft {
        Draft::Draw { kind: Kind::Line, points } if !points.is_empty() => {
            Shape::Line { points: points.iter().copied().chain(std::iter::once(pointer)).collect() }
        }
        Draft::Draw { kind: Kind::Rectangle, points } => Shape::Rectangle { start: *points.first()?, end: pointer }.normalized(),
        Draft::Handle { graphic, handle } => reshaped(&graphic.shape, *handle, pointer),
        Draft::Draw { .. } => return None,
    };
    let (id, stroke_width_nm, style) = match draft {
        Draft::Handle { graphic, .. } => (graphic.id, graphic.stroke_width_nm, graphic.style),
        Draft::Draw { .. } => (0, engine::DEFAULT_STROKE_NM, LineStyle::Solid),
    };
    Some(SheetGraphic { id, shape, stroke_width_nm, style })
}

/// Paint one unconfirmed sheet drawing with screen-space diagonal hatching.
fn stroke_hatched(painter: &egui::Painter, camera: &Camera, rect: Rect, graphic: &SheetGraphic, ink: egui::Color32) {
    let [min, max] = graphic.extent();
    if !Rect::from_two_pos(camera.screen(min, rect), camera.screen(max, rect)).intersects(rect) {
        return;
    }
    let px_per_nm = camera.unit_step() / GRID_NM as f32;
    let width = (graphic.stroke_width_nm as f32 * px_per_nm).max(pcbcraft_chrome::authoring::MIN_DRAWING_STROKE);
    match &graphic.shape {
        Shape::Rectangle { start, end } => {
            let bounds = Rect::from_two_pos(camera.screen(*start, rect), camera.screen(*end, rect));
            if bounds.is_positive() {
                let corners = [bounds.left_top(), bounds.right_top(), bounds.right_bottom(), bounds.left_bottom()];
                pcbcraft_chrome::preview_style::hatched_polygon_with_stroke(painter, &corners, &[], None, egui::Stroke::new(width, ink));
            } else {
                let points: Vec<Pos2> = graphic.shape.outline().into_iter().map(|p| camera.screen(p, rect)).collect();
                pcbcraft_chrome::preview_style::hatched_polyline(painter, &points, false, width, ink);
            }
        }
        Shape::Line { points } => {
            let points: Vec<Pos2> = points.iter().map(|p| camera.screen(*p, rect)).collect();
            pcbcraft_chrome::preview_style::hatched_polyline(painter, &points, false, width, ink);
        }
    }
}

/// Paint drawings beneath the electrical objects, the selected one with handles on its
/// editable points, and the active gesture's preview at the snapped pointer. The drawings share
/// one [`FRAME_PIECES`] budget in sheet order, and the preview takes what they leave, so a
/// moving preview never changes how the other drawings look. With `hatch_unconfirmed_previews`,
/// already-placed segments stay solid while unconfirmed draw/reshape/move previews hatch.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint(
    painter: &Painter,
    rect: Rect,
    camera: &Camera,
    project: &Project,
    tool: Option<&Tool>,
    pointer: Option<Point>,
    selected: &Selection,
    hatch_unconfirmed_previews: bool,
    preview_selection: bool,
) {
    let tokens = Tokens::drawing();
    let editing = match tool {
        Some(Tool::Graphic { draft: Draft::Handle { graphic, .. }, .. }) => Some(graphic.id),
        _ => None,
    };
    let mut budget = FRAME_PIECES;
    for graphic in project.graphics().iter().filter(|graphic| Some(graphic.id) != editing) {
        let is_selected = selected.graphics.contains(&graphic.object_id());
        let ink = if is_selected { tokens.accent } else { tokens.text };
        if hatch_unconfirmed_previews && preview_selection && is_selected {
            stroke_hatched(painter, camera, rect, graphic, ink);
        } else {
            stroke(painter, camera, rect, graphic, ink, &mut budget);
        }
    }
    if let Some(Tool::Graphic { draft, .. }) = tool {
        if hatch_unconfirmed_previews && let Some(pointer) = pointer {
            match draft {
                Draft::Draw { kind: Kind::Line, points } => {
                    if let Some(&last) = points.last() {
                        if points.len() >= 2 {
                            let placed = SheetGraphic {
                                id: 0,
                                shape: Shape::Line { points: points.clone() },
                                stroke_width_nm: engine::DEFAULT_STROKE_NM,
                                style: LineStyle::Solid,
                            };
                            stroke(painter, camera, rect, &placed, tokens.accent, &mut budget);
                        }
                        let tail = SheetGraphic {
                            id: 0,
                            shape: Shape::Line { points: vec![last, pointer] },
                            stroke_width_nm: engine::DEFAULT_STROKE_NM,
                            style: LineStyle::Solid,
                        };
                        stroke_hatched(painter, camera, rect, &tail, tokens.accent);
                    }
                }
                _ => {
                    if let Some(graphic) = preview(draft, pointer) {
                        stroke_hatched(painter, camera, rect, &graphic, tokens.accent);
                    }
                }
            }
        } else {
            let pending = match (draft, pointer) {
                (_, Some(pointer)) => preview(draft, pointer),
                (Draft::Handle { graphic, .. }, None) => Some(graphic.clone()),
                (Draft::Draw { .. }, None) => None,
            };
            if let Some(graphic) = pending {
                stroke(painter, camera, rect, &graphic, tokens.accent, &mut budget);
            }
        }
        if let (Draft::Draw { points, .. }, Some(pointer)) = (draft, pointer) {
            for point in points.iter().chain(std::iter::once(&pointer)) {
                painter.circle_stroke(camera.screen(*point, rect), 3., egui::Stroke::new(1., tokens.accent));
            }
        }
        return;
    }
    if tool.is_none()
        && let Some(id) = selected.single_graphic()
        && let Some(graphic) = project.graphics().iter().find(|graphic| graphic.id == id)
    {
        for handle in handles(&graphic.shape) {
            let square =
                Rect::from_center_size(camera.screen(handle, rect), egui::Vec2::splat(2. * pcbcraft_chrome::theme::SCHEMATIC_HANDLE_HALF_SIZE));
            painter.rect_filled(square, 0., tokens.accent);
        }
    }
}

/// Resolve drawing gestures. An active drawing tool owns the pointer until it is finished or
/// cancelled; a handle drag ends on release. Without a tool, a drag on a handle of the one
/// selected drawing reshapes it unless the canvas reports the press origin `handle_obstructed`
/// by an electrical object, which then keeps its own drag. A right-click on the drawing `picked`
/// under the pointer (resolved by the canvas with every object's precedence and the filters
/// applied) opens its menu.
#[allow(clippy::too_many_arguments)]
pub(crate) fn input(
    ui: &mut Ui,
    response: &Response,
    view: crate::editor_view::ViewId,
    rect: Rect,
    camera: &Camera,
    project: &Project,
    tool: Option<&Tool>,
    enabled: bool,
    selection: &Selection,
    pointer: Option<Point>,
    picked: Option<&SheetGraphic>,
    handle_obstructed: bool,
    filters: crate::selection_filters::Filters,
) -> Option<Option<Click>> {
    let lost_focus = ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::WindowFocused(false))));
    match tool {
        Some(Tool::Graphic { draft: Draft::Draw { .. }, .. }) => {
            if !enabled || lost_focus {
                return Some(Some(Click::GraphicCancel));
            }
            response.clone().on_hover_cursor(egui::CursorIcon::Crosshair);
            if response.secondary_clicked() || ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                return Some(Some(Click::GraphicFinish));
            }
            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Backspace)) {
                return Some(Some(Click::GraphicBack));
            }
            if response.clicked()
                && let Some(at) = pointer
            {
                return Some(Some(Click::GraphicPoint(at, response.double_clicked())));
            }
            return Some(None);
        }
        Some(Tool::Graphic { draft: Draft::Handle { .. }, .. }) => {
            if !enabled || lost_focus || response.secondary_clicked() {
                return Some(Some(Click::GraphicReshape(None)));
            }
            if ui.input(|i| i.pointer.button_released(egui::PointerButton::Primary)) {
                return Some(Some(Click::GraphicReshape(pointer.filter(|_| response.contains_pointer()))));
            }
            return Some(None);
        }
        Some(_) => return None,
        None => {}
    }
    if enabled
        && filters.graphics
        && !handle_obstructed
        && response.drag_started_by(egui::PointerButton::Primary)
        && !ui.input(|i| i.modifiers.shift || i.modifiers.ctrl || i.modifiers.command)
        && let Some(origin) = ui.input(|i| i.pointer.press_origin())
        && let Some(id) = selection.single_graphic()
        && let Some(graphic) = project.graphics().iter().find(|graphic| graphic.id == id)
        && let Some(handle) = handle_at(camera, rect, graphic, origin)
    {
        return Some(Some(Click::GraphicHandle(graphic.clone(), handle)));
    }
    if (!enabled && !response.context_menu_opened()) || selection.len() > 1 {
        return None;
    }
    let menu_id = response.id.with("sheet_graphic_context");
    if response.secondary_clicked() {
        ui.data_mut(|data| match picked {
            Some(graphic) => {
                data.insert_temp(menu_id, graphic.id);
            }
            None => data.remove::<u64>(menu_id),
        });
    }
    if let Some(id) = ui.data(|data| data.get_temp::<u64>(menu_id))
        && let Some(graphic) = project.graphics().iter().find(|graphic| graphic.id == id && filters.graphics)
        && let Some(menu) = pcbcraft_chrome::menu::named_context(response, format!("canvas_menu:{}:schematic:graphic:{id}", view.0), |ui| {
            for (name, key, action) in [("Move", "M", Action::Move), ("Delete", "Del", Action::Delete)] {
                if MenuItem::new(name).shortcut(key).show(ui) {
                    return Some(Click::GraphicAction(graphic.clone(), action));
                }
            }
            None
        })
    {
        return Some(menu.inner);
    }
    None
}

/// The engine parameters for a shape.
fn shape_params(shape: &Shape) -> serde_json::Value {
    serde_json::to_value(shape).unwrap_or_default()
}

/// A property form for the one selected drawing, kept with its view and revision.
#[derive(Clone, Debug)]
pub(crate) struct Edit {
    source: ViewInput,
    sheet: SheetTarget,
    graphic: SheetGraphic,
    /// X and Y of each handle, as typed.
    points: Vec<(String, String)>,
    width: String,
    units: units::Unit,
    error: Option<String>,
}

impl Edit {
    /// The drawing this draft edits.
    pub(crate) const fn graphic_id(&self) -> u64 {
        self.graphic.id
    }

    /// Controls of the inline form address the drawing in its own view.
    fn scope(&self) -> String {
        format!("properties:{}:graphic:{}", self.source.view().0, self.graphic.id)
    }

    /// Capture the drawing's current properties in display units.
    fn new(source: ViewInput, sheet: SheetTarget, graphic: SheetGraphic, unit: units::Unit) -> Self {
        Self {
            source,
            sheet,
            points: handles(&graphic.shape).iter().map(|p| (units::edit_label(p.x_nm, unit), units::edit_label(p.y_nm, unit))).collect(),
            width: units::edit_label(graphic.stroke_width_nm, unit),
            graphic,
            units: unit,
            error: None,
        }
    }

    /// Parse the fields and apply the engine's own drawing rules, so the form refuses exactly
    /// what the command would. A rectangle's corners come from the first and third rows; the
    /// other two follow them.
    fn read(&self) -> Result<SheetGraphic, String> {
        let mut graphic = self.graphic.clone();
        graphic.stroke_width_nm = units::parse_length(&self.width, self.units).map_err(|e| format!("Width: {e}"))?;
        let mut points = Vec::with_capacity(self.points.len());
        for (index, (x, y)) in self.points.iter().enumerate() {
            points.push(Point {
                x_nm: units::parse_length(x, self.units).map_err(|e| format!("Point {} X: {e}", index + 1))?,
                y_nm: units::parse_length(y, self.units).map_err(|e| format!("Point {} Y: {e}", index + 1))?,
            });
        }
        graphic.shape = match &graphic.shape {
            Shape::Line { .. } => Shape::Line { points },
            Shape::Rectangle { .. } => Shape::Rectangle { start: points[0], end: points[2] }.normalized(),
        };
        graphic.validate()?;
        Ok(graphic)
    }

    /// Display-unit changes reformat valid lengths without applying them.
    fn set_units(&mut self, unit: units::Unit) {
        if self.units == unit {
            return;
        }
        let from = self.units;
        let mut fields: Vec<&mut String> = vec![&mut self.width];
        for (x, y) in &mut self.points {
            fields.push(x);
            fields.push(y);
        }
        for value in fields {
            if let Ok(nm) = units::parse_length(value, from) {
                *value = units::edit_label(nm, unit);
            }
        }
        self.units = unit;
    }
}

impl PcbApp {
    /// Start drawing lines or rectangles in the active schematic, clearing the selection.
    pub(crate) fn begin_graphic(&mut self, kind: Kind) {
        if self.views.active.workspace != crate::editor_view::Workspace::Schematic {
            return;
        }
        self.views.sync(&self.session);
        self.select(Selection::default());
        self.message = None;
        self.views.active.schematic.tool = Some(Tool::Graphic { draft: Draft::Draw { kind, points: Vec::new() }, revision: self.session.revision() });
    }

    /// Add a clicked point. A rectangle is drawn by its second distinct corner; a line by a
    /// double click, or at once when it reaches the most points one line holds, continuing
    /// from its last point. A repeated point is ignored, and so is a point past a full line
    /// whose drawing was refused: the click retries it instead.
    pub(crate) fn graphic_point(&mut self, kind: Kind, mut points: Vec<Point>, revision: u64, at: Point, finish: bool) {
        if points.last() != Some(&at) && !(kind == Kind::Line && points.len() >= engine::MAX_POINTS) {
            points.push(at);
        }
        let full = match kind {
            Kind::Line => points.len() >= engine::MAX_POINTS,
            Kind::Rectangle => points.len() == 2,
        };
        // A double click finishes a line; a rectangle always waits for its second corner.
        if full || (finish && kind == Kind::Line) {
            self.finish_graphic(kind, points, revision);
        } else {
            self.views.active.schematic.tool = Some(Tool::Graphic { draft: Draft::Draw { kind, points }, revision });
        }
    }

    /// Commit the points drawn so far as one drawing and one undo step, then stay in the tool.
    /// Too few points draw nothing. A refused line keeps every clicked point, so the gesture can
    /// be corrected with Backspace, retried or cancelled; a refused rectangle keeps its first
    /// corner for a new second one.
    pub(crate) fn finish_graphic(&mut self, kind: Kind, points: Vec<Point>, revision: u64) {
        let shape = match (kind, points.as_slice()) {
            (Kind::Line, [_, _, ..]) => Shape::Line { points: points.clone() },
            (Kind::Rectangle, [start, end]) => Shape::Rectangle { start: *start, end: *end },
            _ => {
                self.views.active.schematic.tool = Some(Tool::Graphic { draft: Draft::Draw { kind, points: Vec::new() }, revision });
                return;
            }
        };
        self.message = None;
        self.run(engine::ADD, &json!({"shape":shape_params(&shape),"expected_revision":revision}));
        let (points, revision) = match &self.message {
            None if kind == Kind::Line && points.len() >= engine::MAX_POINTS => {
                (points.last().copied().into_iter().collect(), self.session.revision())
            }
            None => (Vec::new(), self.session.revision()),
            Some(_) if kind == Kind::Rectangle => (points[..1].to_vec(), revision),
            Some(_) => (points, revision),
        };
        self.views.active.schematic.tool = Some(Tool::Graphic { draft: Draft::Draw { kind, points }, revision });
    }

    /// Submit a reshaped drawing; an unchanged shape submits nothing.
    pub(crate) fn reshape_graphic(&mut self, graphic: &SheetGraphic, shape: Shape, revision: u64) {
        if shape.clone().normalized() == graphic.shape {
            return;
        }
        self.run(engine::SET, &json!({"id":graphic.object_id(),"shape":shape_params(&shape),"expected_revision":revision}));
    }

    /// Apply a context-menu action. Move picks the drawing up by its first point.
    pub(crate) fn graphic_action(&mut self, source: ViewInput, graphic: SheetGraphic, action: Action) {
        match action {
            Action::Move => {
                let items = Selection::one_graphic(graphic.id);
                self.select(items.clone());
                let origin = handles(&graphic.shape)[0];
                self.views.active.schematic.tool =
                    Some(Tool::MoveItems { items, origin, revision: source.revision, pickup: true, disconnect: false });
            }
            Action::Delete => {
                self.run(engine::DELETE, &json!({"id":graphic.object_id(),"expected_revision":source.revision}));
                if self.message.is_none() {
                    self.select(Selection::default());
                }
            }
        }
    }

    /// The selected drawing's points, line width and style in the Properties card. Each
    /// applied change is one revision-checked edit.
    pub(crate) fn graphic_inspector(&mut self, ui: &mut Ui, canvas: Rect, area: Rect) -> Option<Rect> {
        let source = self.views.active.input(&self.session)?;
        let project = self.views.active.snapshot(&self.session)?;
        let id = self.views.active.schematic.selection.single_graphic()?;
        let graphic = project.graphics().iter().find(|graphic| graphic.id == id)?.clone();
        let current = Edit::new(source, project.sheet_target(), graphic, self.preferences.units);
        let mut edit = self
            .views
            .active
            .schematic
            .properties
            .graphic_draft
            .take()
            .filter(|draft| draft.source == source && draft.graphic.id == id)
            .unwrap_or_else(|| current.clone());
        edit.set_units(self.preferences.units);
        let mut apply = false;
        let enabled = matches!(self.dialog, crate::Dialog::None);
        let collapsed = self.views.active.schematic.properties.collapsed;
        let width = pcbcraft_chrome::workspace::panels::card_width(canvas, true);
        let (rect, collapse, close) = self.views.active.panels[crate::workspace_panels::PROPERTIES].show_dismissible(
            ui,
            egui::Id::unique(("selection_properties", self.views.host)),
            "Properties",
            canvas,
            area,
            collapsed,
            width,
            |ui| {
                pcbcraft_chrome::properties::inspector_body(ui);
                let kind = match edit.graphic.shape {
                    Shape::Line { .. } => "Line",
                    Shape::Rectangle { .. } => "Rectangle",
                };
                pcbcraft_chrome::properties::identity(ui, kind, "Drawing");
                if !enabled {
                    return;
                }
                apply |= graphic_fields(ui, &mut edit);
                let scope = edit.scope();
                if let Some(error) = &edit.error {
                    ui.label(shell::error(error));
                }
                if edit.read().as_ref() != Ok(&current.graphic) {
                    let response = pcbcraft_chrome::controls::button(ui, "Apply changes");
                    pcbcraft_chrome::automation::publish(ui, &response, format!("{scope}:apply"));
                    apply |= response.clicked();
                    let response = pcbcraft_chrome::controls::button(ui, "Reset changes");
                    pcbcraft_chrome::automation::publish(ui, &response, format!("{scope}:reset"));
                    if response.clicked() {
                        edit = current.clone();
                    }
                }
            },
        );
        if close {
            self.properties_open = false;
        }
        if collapse {
            self.views.active.schematic.properties.collapsed = !collapsed;
        }
        self.views.active.schematic.properties.rect = rect;
        if apply {
            match edit.read().and_then(|graphic| self.apply_graphic_edit(&edit, &graphic)) {
                Ok(()) => return Some(rect),
                Err(error) => edit.error = Some(error),
            }
        }
        self.views.active.schematic.properties.changed_inspector =
            (edit.read().as_ref() != Ok(&current.graphic)).then(|| (edit.source, self.views.active.schematic.selection.clone()));
        self.views.active.schematic.properties.graphic_draft = Some(edit);
        Some(rect)
    }

    /// Submit complete drawing properties to the source sheet and revision in one command.
    fn apply_graphic_edit(&mut self, edit: &Edit, graphic: &SheetGraphic) -> Result<(), String> {
        if !self.views.active.accepts(edit.source, &self.session) {
            return Err("View or project changed; reselect the drawing to continue.".into());
        }
        let params = json!({"sheet":edit.sheet.id(),"id":graphic.object_id(),"shape":shape_params(&graphic.shape),
            "stroke_width_nm":graphic.stroke_width_nm,"style":graphic.style,"expected_revision":edit.source.revision});
        self.session.apply(engine::SET, &params).map_err(|e| e.to_string())?;
        self.views.sync(&self.session);
        self.message = None;
        Ok(())
    }
}

/// Point coordinates, line width and style. Returns whether Enter was pressed in a field.
fn graphic_fields(ui: &mut Ui, edit: &mut Edit) -> bool {
    use pcbcraft_chrome::properties as form;
    let scope = edit.scope();
    let rectangle = matches!(edit.graphic.shape, Shape::Rectangle { .. });
    let mut enter = false;
    for (index, (x, y)) in edit.points.iter_mut().enumerate() {
        // A rectangle is set by two opposite corners; the other two follow them.
        if rectangle && index % 2 == 1 {
            continue;
        }
        let number = if rectangle { index / 2 + 1 } else { index + 1 };
        enter |= form::named_text(ui, &format!("X{number}"), x, format!("{scope}:point:{index}:x")).lost_focus();
        enter |= form::named_text(ui, &format!("Y{number}"), y, format!("{scope}:point:{index}:y")).lost_focus();
    }
    enter |= form::named_text(ui, "Width", &mut edit.width, format!("{scope}:width")).lost_focus();
    let mut style = match edit.graphic.style {
        LineStyle::Solid => "solid",
        LineStyle::Dashed => "dashed",
        LineStyle::Dotted => "dotted",
    }
    .to_owned();
    form::named_choice(
        ui,
        "Style",
        ui.scope_id().with("graphic_style"),
        &mut style,
        &[("solid", "Solid".into()), ("dashed", "Dashed".into()), ("dotted", "Dotted".into())],
        &format!("{scope}:style"),
    );
    edit.graphic.style = match style.as_str() {
        "dashed" => LineStyle::Dashed,
        "dotted" => LineStyle::Dotted,
        _ => LineStyle::Solid,
    };
    enter && ui.input(|i| i.key_pressed(Key::Enter))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x_nm: i64, y_nm: i64) -> Point {
        Point { x_nm, y_nm }
    }

    /// Dragging a rectangle corner keeps the opposite corner, even past it; a line moves only
    /// the dragged point.
    #[test]
    fn handles_reshape_around_the_fixed_points() {
        let rectangle = Shape::Rectangle { start: p(0, 0), end: p(10, 20) };
        assert_eq!(handles(&rectangle), [p(0, 0), p(10, 0), p(10, 20), p(0, 20)]);
        assert_eq!(reshaped(&rectangle, 1, p(-5, 30)), Shape::Rectangle { start: p(-5, 20), end: p(0, 30) });
        assert_eq!(reshaped(&rectangle, 2, p(15, 25)), Shape::Rectangle { start: p(0, 0), end: p(15, 25) });
        let line = Shape::Line { points: vec![p(0, 0), p(10, 0), p(10, 10)] };
        assert_eq!(reshaped(&line, 1, p(5, 5)), Shape::Line { points: vec![p(0, 0), p(5, 5), p(10, 10)] });
    }

    /// A sheet of the most dense dotted drawings stays bounded on the canvas: zoomed out each
    /// is one solid stroke, zoomed in only the dots near the view are computed, and those match
    /// the engine pieces the PDF draws.
    #[test]
    fn dense_patterns_are_bounded_by_the_view_and_keep_the_pdf_pieces() {
        let sheet: Vec<SheetGraphic> = (0..engine::MAX_GRAPHICS as i64)
            .map(|i| SheetGraphic {
                id: i as u64 + 1,
                shape: Shape::Rectangle { start: p(0, i * 100_000), end: p(400_000_000, i * 100_000 + 200_000_000) },
                stroke_width_nm: 10_000,
                style: LineStyle::Dotted,
            })
            .collect();
        let whole = [p(-1_000_000_000, -1_000_000_000), p(1_000_000_000, 1_000_000_000)];
        let full: Vec<_> = sheet.iter().map(SheetGraphic::strokes).collect();
        assert!(full[0].len() > 2_000, "each drawing is a long dotted outline");
        // A whole-sheet view: a 0.508 mm period is under a point, so each drawing is one stroke.
        let fit = 1. / 1_000_000.;
        let mut budget = FRAME_PIECES;
        let pieces: usize = sheet.iter().map(|graphic| canvas_pieces(graphic, fit, whole, &mut budget).len()).sum();
        assert_eq!(pieces, sheet.len());
        assert_eq!(budget, FRAME_PIECES, "solid strokes charge nothing");
        // Zoomed in on a 10 mm corner: only nearby dots, at the PDF positions.
        let close = 10. / 508_000.;
        let window = [p(-5_000_000, -5_000_000), p(5_000_000, 5_000_000)];
        let mut drawn = 0;
        let mut budget = FRAME_PIECES;
        for (graphic, full) in sheet.iter().zip(&full) {
            let near = canvas_pieces(graphic, close, window, &mut budget);
            drawn += near.len();
            for piece in near.iter().filter(|piece| piece.iter().all(|q| q.x_nm.abs() < 4_000_000 && q.y_nm.abs() < 4_000_000)) {
                let same = |other: &Vec<Point>| {
                    other.len() == piece.len() && other.iter().zip(piece).all(|(a, b)| (a.x_nm - b.x_nm).abs() <= 1 && (a.y_nm - b.y_nm).abs() <= 1)
                };
                assert!(full.iter().any(same), "{piece:?} is one of the PDF dots");
            }
            let inside = |piece: &&Vec<Point>| piece.iter().all(|q| q.x_nm.abs() < 4_000_000 && q.y_nm.abs() < 4_000_000);
            assert_eq!(near.iter().filter(inside).count(), full.iter().filter(inside).count());
        }
        assert!(drawn < 2_000, "{drawn} pieces near a 10 mm window, of {} in all", full.iter().map(Vec::len).sum::<usize>());
        // The PDF geometry is the whole pattern, unchanged by any view.
        assert_eq!(sheet[0].strokes_within(whole), full[0]);
    }

    /// Many overlapping patterned drawings across the whole view share one frame budget: at
    /// 2.1 screen points per dot period, 1,024 dotted lines spanning a 1,000-point canvas would
    /// be about 480,000 pieces, but the frame strokes at most [`FRAME_PIECES`] dots. The first
    /// drawings in sheet order keep their dots, at the PDF positions, and the rest are each one
    /// solid outline. A second frame of the same view draws exactly the same pieces.
    #[test]
    fn overlapping_patterns_share_one_frame_budget() {
        let period = 508_001.;
        let px_per_nm = 2.1 / period as f32;
        let width_nm = (1_000. / px_per_nm) as i64;
        let window = [p(0, 0), p(width_nm, width_nm / 2)];
        let sheet: Vec<SheetGraphic> = (0..engine::MAX_GRAPHICS as i64)
            .map(|i| SheetGraphic {
                id: i as u64 + 1,
                shape: Shape::Line { points: vec![p(-1_000_000, i * 20_000), p(width_nm + 1_000_000, i * 20_000)] },
                stroke_width_nm: 10_000,
                style: LineStyle::Dotted,
            })
            .collect();
        assert_eq!(sheet[0].pattern_period_nm(), Some(period));
        let unbounded: usize = sheet.iter().map(|graphic| graphic.strokes_within(window).len()).sum();
        assert!(unbounded > 400_000, "the view would hold {unbounded} pieces");
        let frame = || {
            let mut budget = FRAME_PIECES;
            sheet.iter().map(|graphic| canvas_pieces(graphic, px_per_nm, window, &mut budget)).collect::<Vec<_>>()
        };
        let first = frame();
        let total: usize = first.iter().map(Vec::len).sum();
        let patterned = first.iter().take_while(|pieces| pieces.len() > 1).count();
        let dots: usize = first[..patterned].iter().map(Vec::len).sum();
        assert!(dots <= FRAME_PIECES, "{dots} dots in one frame");
        assert_eq!(total, dots + sheet.len() - patterned, "every other drawing adds one solid outline");
        assert!(patterned > 0 && patterned < sheet.len(), "{patterned} of {} drawings keep their dots", sheet.len());
        for (graphic, pieces) in sheet.iter().zip(&first) {
            if graphic.id as usize <= patterned {
                assert_eq!(*pieces, graphic.strokes_within(window), "drawing {} keeps the PDF dots", graphic.id);
            } else {
                assert_eq!(*pieces, vec![graphic.shape.outline()], "drawing {} is drawn solid", graphic.id);
            }
        }
        assert_eq!(frame(), first, "the same view draws the same pieces");
    }

    /// The pick distance is measured to the segment, not to its end points or bounding box.
    #[test]
    fn distance_is_to_the_nearest_point_of_the_segment() {
        let (a, b) = (Pos2::new(0., 0.), Pos2::new(10., 0.));
        assert_eq!(distance(Pos2::new(5., 3.), a, b), 3.);
        assert_eq!(distance(Pos2::new(-4., 3.), a, b), 5.);
        assert_eq!(distance(Pos2::new(1., 1.), a, a), 2f32.sqrt());
    }

    /// With hatched previews on, an in-progress multi-vertex sheet line keeps already-clicked
    /// segments solid in placed ink and hatches only the unconfirmed segment to the pointer, and a
    /// sheet rectangle preview hatches; with hatched previews off, neither emits hatch strokes.
    #[test]
    fn sheet_graphic_draw_previews_hatch_only_unconfirmed_when_enabled() {
        let mut session = pcbcraft_engine::Session::default();
        session.apply("project.new", &json!({})).unwrap();
        let project = session.snapshot().unwrap();
        let ctx = egui::Context::default();
        pcbcraft_chrome::install(&ctx);
        let camera = Camera::default();
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
        let step = 8 * GRID_NM;
        let pt = |x, y| Point { x_nm: x * step, y_nm: y * step };
        let tokens = Tokens::drawing();
        assert_ne!(tokens.accent, tokens.text);
        let render = |tool: &Tool, pointer: Point, hatch: bool| {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                paint(&ui.painter_at(rect), rect, &camera, &project, Some(tool), Some(pointer), &Selection::default(), hatch, false);
            });
            output.textures_delta.clear();
            output.shapes.into_iter().map(|clipped| clipped.shape).collect::<Vec<_>>()
        };
        let hatches = |shapes: &[egui::Shape]| -> Vec<Pos2> {
            shapes
                .iter()
                .filter_map(|shape| match shape {
                    egui::Shape::LineSegment { points, stroke }
                        if stroke.color == tokens.accent && (stroke.width - pcbcraft_chrome::preview_style::HATCH_STROKE_WIDTH).abs() < 0.01 =>
                    {
                        Some(points[0].lerp(points[1], 0.5))
                    }
                    _ => None,
                })
                .collect()
        };

        let line_tool = Tool::Graphic { draft: Draft::Draw { kind: Kind::Line, points: vec![pt(-2, 0), pt(-1, 0)] }, revision: session.revision() };
        let line_off = render(&line_tool, pt(1, 0), false);
        assert!(hatches(&line_off).is_empty(), "hatched previews off must emit no hatch strokes");
        let line_on = render(&line_tool, pt(1, 0), true);
        let pivot_x = camera.screen(pt(-1, 0), rect).x;
        let line_hatches = hatches(&line_on);
        assert!(!line_hatches.is_empty(), "unconfirmed sheet line leg must hatch when enabled");
        assert!(
            line_hatches.iter().all(|center| center.x >= pivot_x - 1.0),
            "already-clicked sheet line segment must stay unhatched: {line_hatches:?}"
        );
        let has_solid_fixed = line_on.iter().any(|shape| match shape {
            egui::Shape::LineSegment { points, stroke } => {
                stroke.color == tokens.accent && points[0].x < pivot_x - 1.0 && (points[0].y - points[1].y).abs() < 0.01
            }
            egui::Shape::Path(path) => path.stroke.color == egui::epaint::ColorMode::Solid(tokens.accent),
            _ => false,
        });
        assert!(has_solid_fixed, "already-clicked sheet line segment must stay solid identically to OFF");
        let has_recolored_text = line_on.iter().any(|shape| match shape {
            egui::Shape::LineSegment { stroke, .. } => stroke.color == tokens.text,
            egui::Shape::Path(path) => path.stroke.color == egui::epaint::ColorMode::Solid(tokens.text),
            _ => false,
        });
        assert!(!has_recolored_text, "already-clicked sheet line segment must not recolor away from OFF");

        let rect_tool = Tool::Graphic { draft: Draft::Draw { kind: Kind::Rectangle, points: vec![pt(-1, -1)] }, revision: session.revision() };
        let rect_off = render(&rect_tool, pt(1, 1), false);
        assert!(hatches(&rect_off).is_empty(), "sheet rectangle preview must not hatch when off");
        let rect_on = render(&rect_tool, pt(1, 1), true);
        assert!(!hatches(&rect_on).is_empty(), "sheet rectangle preview must hatch when enabled");
    }
}
