//! Hierarchy presentation submits the same revision-checked commands as MCP.

use crate::{
    Dialog, PcbApp, ViewInput,
    editor_view::DocumentTarget,
    schematic_canvas::{Camera, Click, Tool},
};
use egui::{Align2, FontId, Key, Painter, Pos2, Rect, Response, Stroke, Ui, Vec2};
use pcbcraft_chrome::{MenuItem, Tokens, canvas_text, shell, theme};
use pcbcraft_engine::{
    Project, SheetTarget,
    hierarchy::{self as engine, Direction, PinEdge},
    schematic::{GRID_NM, MirrorAxis, PinOrientation, Point, QuarterTurn, TextAlign, WireEndpoint},
};
use serde_json::json;

/// Canvas objects that own hierarchy commands, independently of component selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Kind {
    Sheet,
    Label,
    /// A parent sheet pin, by its child label's ID.
    SheetPin,
}

impl Kind {
    pub(super) fn allowed(self, filters: crate::selection_filters::Filters) -> bool {
        match self {
            Self::Sheet | Self::SheetPin => filters.sheets,
            Self::Label => filters.labels,
        }
    }

    pub(super) fn object_id(self, id: u64) -> String {
        match self {
            Self::Sheet => format!("sheet-symbol-{id}"),
            Self::Label | Self::SheetPin => format!("label-{id}"),
        }
    }

    /// The item selection holding only the object of this kind with numeric `id`.
    pub(super) fn selection(self, id: u64) -> pcbcraft_engine::selection::Selection {
        let mut items = pcbcraft_engine::selection::Selection::default();
        let set = match self {
            Self::Sheet => &mut items.sheets,
            Self::Label => &mut items.hierarchical_labels,
            Self::SheetPin => &mut items.sheet_pins,
        };
        set.insert(self.object_id(id));
        items
    }

    /// The `selected_hierarchy` kind name in editor inspection.
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Sheet => "sheet",
            Self::Label => "label",
            Self::SheetPin => "sheet_pin",
        }
    }

    pub(super) fn exists(self, project: &Project, id: u64) -> bool {
        match self {
            Self::Sheet => project.sheet_symbols().iter().any(|sheet| sheet.id == id),
            Self::Label => project.hierarchical_labels().iter().any(|label| label.id == id),
            Self::SheetPin => sheet_pin(project, id).is_some(),
        }
    }
}

/// Actions captured by the canvas and validated by its owning view before execution.
#[derive(Clone, Copy, Debug)]
pub(super) enum Action {
    Enter,
    Edit,
    Move,
    Delete,
    /// R or Shift+R: a label turns a quarter turn about its anchor; a sheet pin refuses.
    Rotate(QuarterTurn),
    /// X or Y: a label mirrors its facing; a sheet pin moves to the opposite edge.
    Mirror(MirrorAxis),
}

/// A corner keeps the opposite edges fixed during a sheet resize.
#[derive(Clone, Copy, Debug)]
pub(super) struct Corner {
    left: bool,
    top: bool,
}

/// One complete authored rectangle, submitted atomically after a valid gesture ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Geometry {
    pub at: Point,
    pub size: Point,
}

/// A new hierarchical label as its dialog named it. It follows the pointer until a click adds
/// it through `schematic.add_hierarchical_label`; R, X and Y change its facing on the way.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NewLabel {
    pub name: String,
    pub direction: Direction,
    pub orientation: PinOrientation,
}

/// View-local pickup state retains the original grab point and immutable document geometry.
/// A gesture moves the body, resizes from a corner, or moves one pin along the outline.
#[derive(Clone, Debug)]
pub(super) struct Drag {
    pub block: engine::SheetSymbol,
    start: Point,
    size: Point,
    pub corner: Option<Corner>,
    /// The label ID of the sheet pin being moved, if this gesture moves a pin.
    pub pin: Option<u64>,
    /// Picked up by a key or Move rather than a drag: a click on the canvas places it, so the
    /// release of the click that picked it up does not.
    pub pickup: bool,
    /// Arrow-key travel added to the snapped pointer, in nanometres (see `Tool::nudge`).
    pub nudge: Point,
}

impl Drag {
    /// Snap pointer travel while retaining the initial offset. Resizing clamps at the engine's
    /// resize minimum, which keeps moved pins off the corners, instead of flipping the rectangle
    /// through its opposite edges.
    /// A pin gesture puts `at` on the nearest grid point of the outline, so the preview slides
    /// along an edge and jumps to another edge as the pointer crosses over.
    pub fn geometry(&self, project: &Project, camera: &Camera, rect: Rect, pointer: Pos2) -> Geometry {
        let point = crate::schematic_canvas::nudged(camera.snap(pointer, rect), self.nudge);
        if self.pin.is_some() {
            // The release passes the preview, whose block keeps the size the moved pin grew.
            let block = project.sheet_symbols().iter().find(|s| s.id == self.block.id).unwrap_or(&self.block);
            return Geometry { at: project.sheet_pin_target(block, point).unwrap_or(point), size: self.size };
        }
        let Some(corner) = self.corner else {
            return Geometry {
                at: Point { x_nm: self.block.at.x_nm + point.x_nm - self.start.x_nm, y_nm: self.block.at.y_nm + point.y_nm - self.start.y_nm },
                size: self.size,
            };
        };
        let min = project.sheet_symbol_resize_min(&self.block);
        let right = self.block.at.x_nm + self.size.x_nm;
        let bottom = self.block.at.y_nm + self.size.y_nm;
        let x = if corner.left { point.x_nm.min(right - min.x_nm) } else { self.block.at.x_nm };
        let y = if corner.top { point.y_nm.min(bottom - min.y_nm) } else { self.block.at.y_nm };
        let right = if corner.left { right } else { point.x_nm.max(x + min.x_nm) };
        let bottom = if corner.top { bottom } else { point.y_nm.max(y + min.y_nm) };
        Geometry { at: Point { x_nm: x, y_nm: y }, size: Point { x_nm: right - x, y_nm: bottom - y } }
    }

    /// Use the engine's validated geometry for preview, retaining electrical endpoint identity.
    pub fn preview(&self, project: &Project, geometry: Geometry) -> Option<Project> {
        let address = format!("sheet-symbol-{}", self.block.id);
        if let Some(pin) = self.pin {
            project.moved_sheet_pin(&address, &format!("label-{pin}"), geometry.at).ok()
        } else if self.corner.is_some() {
            project.resized_sheet_symbol(&address, geometry.at, geometry.size).ok()
        } else {
            project.moved_hierarchy(&address, geometry.at).ok()
        }
    }
}

/// A modal interface edit retains its originating document/revision across native hosts.
#[derive(Debug)]
pub(super) struct Edit {
    source: ViewInput,
    sheet: SheetTarget,
    kind: Kind,
    id: Option<u64>,
    at: Point,
    name: String,
    direction: Direction,
    child: Option<SheetTarget>,
    /// The facing a new label's preview starts with, carried from the previous label of a
    /// repeated placement. `None` starts from the direction's default; an existing label's
    /// edit leaves its stored facing alone.
    orientation: Option<PinOrientation>,
    error: Option<String>,
    focused: bool,
}

impl Edit {
    /// Start a new label's preview with the direction and facing of the one placed before it.
    pub(crate) fn face(&mut self, direction: Direction, orientation: PinOrientation) {
        self.direction = direction;
        self.orientation = Some(orientation);
    }

    /// The live target prefix `hierarchy:<view>:<sheet>:<sheet|label>:<object|new>` of this
    /// form's controls.
    fn scope(&self) -> String {
        let object = self.id.map_or_else(|| "new".into(), |id| self.kind.object_id(id));
        let kind = if self.kind == Kind::Sheet { "sheet" } else { "label" };
        format!("hierarchy:{}:{}:{kind}:{object}", self.source.view().0, self.sheet.id())
    }

    /// The form's Cancel target, which `editor.inspect` reports as the dialog's dismiss.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("{}:cancel", self.scope())
    }
}

/// Present directions as UI labels while commands retain their stable enum spellings.
pub(super) fn direction_name(direction: Direction) -> &'static str {
    match direction {
        Direction::Input => "Input",
        Direction::Output => "Output",
        Direction::Bidirectional => "Bidirectional",
        Direction::TriState => "Tri-state",
        Direction::Passive => "Passive",
    }
}

// Hierarchy annotations use the same schematic grid units as ordinary net labels.
const TITLE_GAP: f32 = 0.3;
const PIN_LENGTH: f32 = 0.65;
const PIN_TEXT_GAP: f32 = 0.3;

fn show_text(step: f32) -> bool {
    step >= theme::SCHEMATIC_MIN_GRID_SPACING
}

/// Paint native hierarchy geometry with shared chrome colors, metrics and typography.
/// Sheet symbols, hierarchical labels and sheet pins in `group`, the multi-object selection,
/// take the selection accent as a lone selected one does, and are hatched while `moving_group`
/// previews that selection.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint(
    painter: &Painter,
    rect: Rect,
    camera: &Camera,
    project: &Project,
    tool: Option<&Tool>,
    pointer: Option<Pos2>,
    selected: Option<(Kind, u64)>,
    group: &pcbcraft_engine::selection::Selection,
    moving_group: bool,
    hatch_unconfirmed_previews: bool,
    preview_selection: bool,
    preview_items: &std::collections::BTreeSet<(Kind, u64)>,
) {
    let tokens = Tokens::drawing();
    let step = camera.unit_step();
    let moving = match tool {
        Some(Tool::Hierarchy { kind, id, offset, nudge, .. }) => {
            Some((*kind, *id, pointer.map(|p| crate::schematic_canvas::nudged(camera.snap(p + *offset, rect), *nudge))))
        }
        _ => None,
    };
    let (resizing_sheet, moving_pin) = match tool {
        Some(Tool::SheetGesture { drag, .. }) => match drag.pin {
            Some(pin) => (None, Some((drag.block.id, pin))),
            None => (Some(drag.block.id), None),
        },
        _ => (None, None),
    };
    let references = crate::page_references::Shown::of(project, step);
    for block in project.sheet_symbols() {
        let moving_this = moving.is_some_and(|(kind, id, _)| kind == Kind::Sheet && id == Some(block.id));
        let at = moving.filter(|(kind, id, _)| *kind == Kind::Sheet && *id == Some(block.id)).and_then(|(_, _, at)| at).unwrap_or(block.at);
        let size = project.sheet_symbol_size(block);
        let bounds = Rect::from_min_max(camera.screen(at, rect), camera.screen(Point { x_nm: at.x_nm + size.x_nm, y_nm: at.y_nm + size.y_nm }, rect));
        let in_group = !group.sheets.is_empty() && group.sheets.contains(&Kind::Sheet.object_id(block.id));
        let color = if selected == Some((Kind::Sheet, block.id)) || in_group { tokens.accent } else { tokens.text };
        let stroke = Stroke::new(theme::SCHEMATIC_SYMBOL_STROKE, color);
        let hatched = hatch_unconfirmed_previews
            && (moving_this
                || resizing_sheet == Some(block.id)
                || preview_items.contains(&(Kind::Sheet, block.id))
                || (moving_group && in_group)
                || (preview_selection && selected == Some((Kind::Sheet, block.id))));
        if hatched {
            pcbcraft_chrome::preview_style::hatched_rect(painter, bounds, color, false);
        } else {
            painter.rect_stroke(bounds, 0, stroke, egui::StrokeKind::Middle);
        }
        paint_title(painter, bounds, project.child_name(block), step, color);
        for pin in project.sheet_pins(block) {
            let point = Point { x_nm: pin.at.x_nm + at.x_nm - block.at.x_nm, y_nm: pin.at.y_nm + at.y_nm - block.at.y_nm };
            let pin_in_group = !group.sheet_pins.is_empty() && group.sheet_pins.contains(&Kind::SheetPin.object_id(pin.label.id));
            let chosen = selected == Some((Kind::SheetPin, pin.label.id)) || pin_in_group;
            let (stroke, text_color) =
                if chosen { (Stroke::new(theme::SCHEMATIC_SYMBOL_STROKE, tokens.accent), tokens.accent) } else { (stroke, tokens.text) };
            let ink = pin_ink(
                painter,
                bounds,
                camera.screen(point, rect),
                pin.edge,
                &project.resolved_sheet_pin_name(block, &pin.label.name),
                step,
                text_color,
            );
            let pin_hatched =
                hatched || (hatch_unconfirmed_previews && (moving_pin == Some((block.id, pin.label.id)) || (moving_group && pin_in_group)));
            if pin_hatched {
                pcbcraft_chrome::preview_style::hatched_segment(painter, ink.stub, stroke.width, stroke.color);
            } else {
                painter.line_segment(ink.stub, stroke);
            }
            if let Some((text, galley)) = ink.text {
                painter.galley(text.min, galley, text_color);
            }
            if let Some(references) = &references {
                references.paint_pin(painter, pin.label.id, pin.edge, camera.screen(point, rect), tokens.text);
            }
        }
        if (selected == Some((Kind::Sheet, block.id)) || pointer.is_some_and(|p| bounds.expand(theme::SCHEMATIC_HANDLE_HIT_RADIUS).contains(p)))
            && matches!(tool, None | Some(Tool::SheetGesture { .. }))
        {
            for (pos, _) in corners(bounds) {
                painter.rect(
                    Rect::from_center_size(pos, Vec2::splat(2. * theme::SCHEMATIC_HANDLE_HALF_SIZE)),
                    0,
                    tokens.panel,
                    Stroke::new(theme::SCHEMATIC_SYMBOL_STROKE, tokens.accent),
                    egui::StrokeKind::Middle,
                );
            }
        }
    }
    for label in project.hierarchical_labels() {
        let moving_this = moving.is_some_and(|(kind, id, _)| kind == Kind::Label && id == Some(label.id));
        let at = moving.filter(|(kind, id, _)| *kind == Kind::Label && *id == Some(label.id)).and_then(|(_, _, at)| at).unwrap_or(label.at);
        let in_group = !group.hierarchical_labels.is_empty() && group.hierarchical_labels.contains(&Kind::Label.object_id(label.id));
        let color = if selected == Some((Kind::Label, label.id)) || in_group { tokens.accent } else { tokens.schematic_wire };
        let hatched = hatch_unconfirmed_previews
            && (moving_this
                || preview_items.contains(&(Kind::Label, label.id))
                || (moving_group && in_group)
                || (preview_selection && selected == Some((Kind::Label, label.id))));
        let (pos, name, orientation) = (camera.screen(at, rect), project.resolved_net_name(&label.name), label.orientation());
        paint_label_with_state(painter, pos, &name, label.direction, orientation, step, color, hatched);
        if let Some(references) = &references {
            let ink = label_ink(painter, pos, &name, label.direction, orientation, step, color);
            let reach = ink.text.map_or(0., |text| text.galley.size().x) + step * 1.65;
            let (axis, align) = match orientation {
                PinOrientation::Right => (Vec2::X, TextAlign::Start),
                PinOrientation::Left => (-Vec2::X, TextAlign::End),
                PinOrientation::Up => (-Vec2::Y, TextAlign::Start),
                PinOrientation::Down => (Vec2::Y, TextAlign::End),
            };
            let turned = matches!(orientation, PinOrientation::Up | PinOrientation::Down);
            references.paint(painter, WireEndpoint::Label(label.id), pos + axis * reach, align, turned, tokens.schematic_wire);
        }
    }
    if let Some((kind, None, Some(at))) = moving {
        let pos = camera.screen(at, rect);
        if kind == Kind::Sheet {
            let far = camera.screen(Point { x_nm: at.x_nm + 16 * GRID_NM, y_nm: at.y_nm + 10 * GRID_NM }, rect);
            let preview_rect = Rect::from_two_pos(pos, far);
            if hatch_unconfirmed_previews {
                pcbcraft_chrome::preview_style::hatched_rect(painter, preview_rect, tokens.accent, false);
            } else {
                painter.rect_stroke(preview_rect, 0, Stroke::new(theme::SCHEMATIC_SYMBOL_STROKE, tokens.accent), egui::StrokeKind::Middle);
            }
        } else if let Some(Tool::Hierarchy { new_label: Some(label), .. }) = tool {
            let name = project.resolved_net_name(&label.name);
            paint_label_with_state(painter, pos, &name, label.direction, label.orientation, step, tokens.accent, hatch_unconfirmed_previews);
        } else {
            paint_label_with_state(painter, pos, "Label", Direction::Input, PinOrientation::Left, step, tokens.accent, hatch_unconfirmed_previews);
        }
    }
}

fn title_layout(painter: &Painter, bounds: Rect, name: &str, step: f32, color: egui::Color32) -> (Rect, std::sync::Arc<egui::Galley>) {
    let at = bounds.left_top() - Vec2::Y * (step * TITLE_GAP);
    let galley = canvas_text::layout_bounded(painter, name.to_owned(), FontId::proportional(step), color, bounds.width());
    (Align2::LEFT_BOTTOM.anchor_size(at, galley.size()), galley)
}

pub(super) fn paint_title(painter: &Painter, bounds: Rect, name: &str, step: f32, color: egui::Color32) {
    if show_text(step) {
        let (text, galley) = title_layout(painter, bounds, name, step, color);
        painter.galley(text.min, galley, color);
    }
}

/// The extent of a selected sheet symbol or hierarchical label with its text: the symbol's box
/// and title, or the label's marker and name. Text is hidden below a zoom threshold, so it is
/// measured where it is drawn and scaled back; the extent therefore grows with the zoom and a
/// view framed on it holds the text it shows. Nothing when the object is no longer on this sheet.
pub(super) fn bounds(painter: &Painter, project: &Project, camera: &Camera, rect: Rect, kind: Kind, id: u64) -> Rect {
    let step = camera.unit_step();
    let shown = step.max(theme::SCHEMATIC_MIN_GRID_SPACING);
    let scaled = |bounds: Rect, about: Pos2, by: f32| Rect::from_min_max(about + (bounds.min - about) * by, about + (bounds.max - about) * by);
    let color = egui::Color32::PLACEHOLDER;
    match kind {
        Kind::Sheet => project.sheet_symbols().iter().find(|block| block.id == id).map(|block| {
            let outline = block_rect(project, block, camera, rect);
            let corner = outline.left_top();
            let title = title_layout(painter, scaled(outline, corner, shown / step), project.child_name(block), shown, color).0;
            outline.union(scaled(title, corner, step / shown))
        }),
        Kind::Label => project.hierarchical_labels().iter().find(|label| label.id == id).map(|label| {
            let pos = camera.screen(label.at, rect);
            let ink = label_ink(painter, pos, &project.resolved_net_name(&label.name), label.direction, label.orientation(), shown, color);
            let drawn = ink.text.map_or(Rect::NOTHING, |text| text.visual_bounding_rect()).union(Rect::from_points(&ink.outline));
            scaled(drawn, pos, step / shown)
        }),
        Kind::SheetPin => sheet_pin(project, id).map(|(block, pin)| {
            let ink = pin_ink(
                painter,
                block_rect(project, block, camera, rect),
                camera.screen(pin.at, rect),
                pin.edge,
                &project.resolved_sheet_pin_name(block, &pin.label.name),
                step,
                color,
            );
            ink.text.map_or(Rect::NOTHING, |(text, _)| text).union(Rect::from_two_pos(ink.stub[0], ink.stub[1]))
        }),
    }
    .unwrap_or(Rect::NOTHING)
}

/// Derive the same screen rectangle for outlines, selection, title hit tests and handles.
pub(super) fn block_rect(project: &Project, block: &engine::SheetSymbol, camera: &Camera, rect: Rect) -> Rect {
    let size = project.sheet_symbol_size(block);
    Rect::from_min_max(camera.screen(block.at, rect), camera.screen(Point { x_nm: block.at.x_nm + size.x_nm, y_nm: block.at.y_nm + size.y_nm }, rect))
}

/// The visible title is part of the selectable sheet symbol.
fn hits_sheet(painter: &Painter, bounds: Rect, name: &str, step: f32, pointer: Pos2, color: egui::Color32) -> bool {
    bounds.contains(pointer)
        || (show_text(step)
            && pointer.y <= bounds.top()
            && (bounds.left()..=bounds.right()).contains(&pointer.x)
            && title_layout(painter, bounds, name, step, color).0.contains(pointer))
}

/// The screen direction from a pin's anchor into its sheet symbol's box.
fn inward(edge: PinEdge) -> Vec2 {
    match edge {
        PinEdge::Left => Vec2::X,
        PinEdge::Right => -Vec2::X,
        PinEdge::Top => Vec2::Y,
        PinEdge::Bottom => -Vec2::Y,
    }
}

/// A sheet pin as drawn: its stub from the anchor into the box, and its name's box and text
/// when the zoom shows text. Painting and hit testing share it.
struct PinInk {
    stub: [Pos2; 2],
    text: Option<(Rect, std::sync::Arc<egui::Galley>)>,
}

fn pin_ink(painter: &Painter, bounds: Rect, pos: Pos2, edge: PinEdge, name: &str, step: f32, color: egui::Color32) -> PinInk {
    let into = inward(edge);
    let (align, width) = match edge {
        PinEdge::Left => (Align2::LEFT_CENTER, bounds.width() / 2. - step),
        PinEdge::Right => (Align2::RIGHT_CENTER, bounds.width() / 2. - step),
        PinEdge::Top | PinEdge::Bottom => {
            let (left, right) =
                if edge == PinEdge::Top { (Align2::LEFT_TOP, Align2::RIGHT_TOP) } else { (Align2::LEFT_BOTTOM, Align2::RIGHT_BOTTOM) };
            let to_left = pos.x - bounds.left();
            let to_right = bounds.right() - pos.x;
            if to_left > to_right { (right, to_left) } else { (left, to_right) }
        }
    };
    let text = (show_text(step) && width > 0.).then(|| {
        let galley = canvas_text::layout_bounded(painter, name.to_owned(), FontId::proportional(step * 0.8), color, width);
        (align.anchor_size(pos + into * (step * (PIN_LENGTH + PIN_TEXT_GAP)), galley.size()), galley)
    });
    PinInk { stub: [pos, pos + into * (step * PIN_LENGTH)], text }
}

/// The sheet symbol and pin under `pointer`, topmost symbol first: within the pin hit radius of
/// its stub (anchor included), or on its name.
fn pin_at<'a>(
    painter: &Painter,
    project: &'a Project,
    camera: &Camera,
    rect: Rect,
    pointer: Pos2,
) -> Option<(&'a engine::SheetSymbol, engine::SheetPin<'a>)> {
    let step = camera.unit_step();
    project.sheet_symbols().iter().rev().find_map(|block| {
        let bounds = block_rect(project, block, camera, rect);
        // Hit areas of neighbouring pins overlap when zoomed out: the nearest stub wins.
        project
            .sheet_pins(block)
            .filter_map(|pin| {
                let ink = pin_ink(
                    painter,
                    bounds,
                    camera.screen(pin.at, rect),
                    pin.edge,
                    &project.resolved_sheet_pin_name(block, &pin.label.name),
                    step,
                    egui::Color32::PLACEHOLDER,
                );
                let [a, b] = ink.stub;
                let t = ((pointer - a).dot(b - a) / (b - a).length_sq().max(0.001)).clamp(0., 1.);
                let distance = (a + (b - a) * t).distance(pointer);
                (distance <= theme::SCHEMATIC_PIN_HIT_RADIUS || ink.text.is_some_and(|(text, _)| text.contains(pointer))).then_some((distance, pin))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, pin)| (block, pin))
    })
}

/// The sheet symbol and pin with label ID `id` on this sheet.
fn sheet_pin(project: &Project, id: u64) -> Option<(&engine::SheetSymbol, engine::SheetPin<'_>)> {
    project.sheet_symbols().iter().find_map(|block| project.sheet_pins(block).find(|pin| pin.label.id == id).map(|pin| (block, pin)))
}

/// A plain click here starts a wire from the pin, as at a symbol pin's end: on the anchor, or
/// outside the box. Anywhere else on the pin a click selects it.
fn wires_from(camera: &Camera, rect: Rect, pin: &engine::SheetPin<'_>, pointer: Pos2) -> bool {
    let pos = camera.screen(pin.at, rect);
    pos.distance(pointer) <= theme::SCHEMATIC_PIN_RADIUS.min(camera.unit_step() / 2.) || (pointer - pos).dot(inward(pin.edge)) < 0.
}

/// Whether a plain click at `pointer` selects a sheet pin rather than starting a wire from it.
pub(super) fn selects_pin(
    project: &Project,
    camera: &Camera,
    ctx: &egui::Context,
    rect: Rect,
    pointer: Pos2,
    filters: crate::selection_filters::Filters,
) -> bool {
    filters.sheets && pin_at(&ctx.debug_painter(), project, camera, rect, pointer).is_some_and(|(_, pin)| !wires_from(camera, rect, &pin, pointer))
}

/// A gesture that moves the pin with label ID `pin` of `block`, by a drag, a key or Move.
fn pin_gesture(project: &Project, block: &engine::SheetSymbol, pin: &engine::SheetPin<'_>, pickup: bool) -> Drag {
    Drag {
        block: block.clone(),
        start: pin.at,
        size: project.sheet_symbol_size(block),
        corner: None,
        pin: Some(pin.label.id),
        pickup,
        nudge: crate::schematic_canvas::NO_NUDGE,
    }
}

/// A pin gesture grabbed at `pointer`, by a drag or (`pickup`) the Move/Grab key.
fn pin_drag(painter: &Painter, project: &Project, camera: &Camera, rect: Rect, pointer: Pos2, pickup: bool) -> Option<Click> {
    let (block, pin) = pin_at(painter, project, camera, rect, pointer)?;
    Some(Click::GrabSheetGesture(Box::new(pin_gesture(project, block, &pin, pickup))))
}

/// All four corners use the same geometry for drawing and pointer hit testing.
fn corners(rect: Rect) -> [(Pos2, Corner); 4] {
    [
        (rect.left_top(), Corner { left: true, top: true }),
        (rect.right_top(), Corner { left: false, top: true }),
        (rect.left_bottom(), Corner { left: true, top: false }),
        (rect.right_bottom(), Corner { left: false, top: false }),
    ]
}

struct LabelInk {
    outline: Vec<Pos2>,
    text: Option<egui::epaint::TextShape>,
}

fn label_ink(
    painter: &Painter,
    pos: Pos2,
    name: &str,
    direction: Direction,
    orientation: PinOrientation,
    step: f32,
    color: egui::Color32,
) -> LabelInk {
    let profile: &[(f32, f32)] = match direction {
        Direction::Input => &[(0., 0.), (0.5, -0.5), (1., -0.5), (1., 0.5), (0.5, 0.5)],
        Direction::Output => &[(0., -0.5), (0.5, -0.5), (1., 0.), (0.5, 0.5), (0., 0.5)],
        Direction::Bidirectional | Direction::TriState => &[(0., 0.), (0.5, -0.5), (1., 0.), (0.5, 0.5)],
        Direction::Passive => &[(0., -0.5), (1., -0.5), (1., 0.5), (0., 0.5)],
    };
    let (axis, align, rotation) = match orientation {
        PinOrientation::Right => (Vec2::X, Align2::LEFT_CENTER, 0.),
        PinOrientation::Left => (-Vec2::X, Align2::RIGHT_CENTER, 0.),
        PinOrientation::Up => (-Vec2::Y, Align2::LEFT_CENTER, -std::f32::consts::FRAC_PI_2),
        PinOrientation::Down => (Vec2::Y, Align2::RIGHT_CENTER, -std::f32::consts::FRAC_PI_2),
    };
    let across = egui::vec2(-axis.y, axis.x);
    let outline = profile.iter().map(|&(x, y)| pos + (axis * x + across * y) * step).collect();
    let text = show_text(step).then(|| {
        let anchor = pos + axis * (step * 1.15);
        let galley = canvas_text::layout_no_wrap(painter, name.to_owned(), FontId::proportional(step), color);
        let bounds = align.anchor_size(anchor, galley.size());
        egui::epaint::TextShape::new(bounds.min, galley, color).with_angle_and_anchor(rotation, align)
    });
    LabelInk { outline, text }
}

/// Draw the port profile from its electrical anchor and the name just beyond it.
pub(super) fn paint_label(
    painter: &Painter,
    pos: Pos2,
    name: &str,
    direction: Direction,
    orientation: PinOrientation,
    step: f32,
    color: egui::Color32,
) {
    paint_label_with_state(painter, pos, name, direction, orientation, step, color, false);
}

#[allow(clippy::too_many_arguments)]
fn paint_label_with_state(
    painter: &Painter,
    pos: Pos2,
    name: &str,
    direction: Direction,
    orientation: PinOrientation,
    step: f32,
    color: egui::Color32,
    hatched: bool,
) {
    let ink = label_ink(painter, pos, name, direction, orientation, step, color);
    if hatched {
        pcbcraft_chrome::preview_style::hatched_convex_polygon(painter, &ink.outline, color);
    } else {
        painter.add(egui::Shape::closed_line(ink.outline, Stroke::new(theme::SCHEMATIC_SYMBOL_STROKE, color)));
    }
    if let Some(text) = ink.text {
        painter.add(egui::Shape::Text(text));
    }
}

/// Resolve an editor-local hierarchy hover for clipboard keys, using current view geometry and
/// filters. The caller separately checks canvas input ownership and explicit selection priority.
pub(super) fn clipboard_hover(project: &Project, camera: &Camera, ctx: &egui::Context, filters: crate::selection_filters::Filters) -> Option<String> {
    let rect = camera.schematic_rect()?;
    let pointer = ctx.input(|i| i.pointer.hover_pos())?;
    if !rect.contains(pointer) {
        return None;
    }
    // A sheet pin is its child sheet's label: copying or cutting one would take that label.
    hit(project, camera, ctx, rect, pointer, filters).filter(|(kind, ..)| *kind != Kind::SheetPin).map(|(kind, id, _)| kind.object_id(id))
}

/// Hit label text, then sheet pins, before block interiors. A plain click on a pin's end still
/// starts a wire ([`wires_from`]).
pub(super) fn hit(
    project: &Project,
    camera: &Camera,
    ctx: &egui::Context,
    rect: Rect,
    pointer: Pos2,
    filters: crate::selection_filters::Filters,
) -> Option<(Kind, u64, Point)> {
    let step = camera.unit_step();
    let painter = ctx.debug_painter();
    let tokens = Tokens::drawing();
    for label in project.hierarchical_labels().iter().rev().filter(|_| filters.labels) {
        let pos = camera.screen(label.at, rect);
        let ink =
            label_ink(&painter, pos, &project.resolved_net_name(&label.name), label.direction, label.orientation(), step, tokens.schematic_wire);
        let marker = Rect::from_points(&ink.outline).expand(theme::SCHEMATIC_PIN_HIT_RADIUS);
        if marker.contains(pointer) || ink.text.is_some_and(|text| text.visual_bounding_rect().contains(pointer)) {
            return Some((Kind::Label, label.id, label.at));
        }
    }
    if filters.sheets
        && let Some((_, pin)) = pin_at(&painter, project, camera, rect, pointer)
    {
        return Some((Kind::SheetPin, pin.label.id, pin.at));
    }
    for block in project.sheet_symbols().iter().rev().filter(|_| filters.sheets) {
        if hits_sheet(&painter, block_rect(project, block, camera, rect), project.child_name(block), step, pointer, tokens.text) {
            return Some((Kind::Sheet, block.id, block.at));
        }
    }
    None
}

/// Let a hovered hierarchy object handle its edit/delete shortcuts before an older component
/// selection. The canvas repeats the hit test against current layout before issuing an action.
pub(super) fn hovered(project: &Project, camera: &Camera, ctx: &egui::Context, pointer: Pos2, filters: crate::selection_filters::Filters) -> bool {
    camera.schematic_rect().is_some_and(|rect| rect.contains(pointer) && hit(project, camera, ctx, rect, pointer, filters).is_some())
}

/// The facing R (a quarter turn counterclockwise), X or Y (a mirror) gives a new label preview
/// that faces `facing`, consuming that key. `None` when none of them was pressed, or when the
/// mirror runs along the facing and would change nothing.
fn preview_facing(ctx: &egui::Context, keymap: &crate::keymap::Keymap, facing: PinOrientation) -> Option<PinOrientation> {
    let next = if let Some(turn) = keymap.consume_schematic_turn(ctx) {
        turn.facing(facing)
    } else if keymap.consume(ctx, crate::keymap::SCHEMATIC_MIRROR_X) {
        engine::mirrored_orientation(facing, MirrorAxis::Horizontal)
    } else if keymap.consume(ctx, crate::keymap::SCHEMATIC_MIRROR_Y) {
        engine::mirrored_orientation(facing, MirrorAxis::Vertical)
    } else {
        return None;
    };
    (next != facing).then_some(next)
}

/// Consume hierarchy placement, body/corner drags, shortcuts and menus before component selection.
/// A nested result distinguishes an owned menu with no action from unrelated canvas input.
/// A new label's preview takes R, X and Y for its facing ([`preview_facing`]).
/// A sheet symbol, hierarchical label or sheet pin that belongs to the multi-object selection
/// `group` leaves drags, menus and shortcuts to that selection, so the whole group moves, turns,
/// mirrors or is deleted. Shift, Ctrl or Command with a click or drag on any of them is left
/// to ordinary selection, which adds or toggles the object or starts a box.
#[allow(clippy::too_many_arguments)]
pub(super) fn input(
    ui: &mut Ui,
    response: &Response,
    view: crate::editor_view::ViewId,
    project: &Project,
    camera: &Camera,
    rect: Rect,
    tool: Option<&Tool>,
    enabled: bool,
    selected: Option<(Kind, u64)>,
    group: &pcbcraft_engine::selection::Selection,
    filters: crate::selection_filters::Filters,
    keymap: &crate::keymap::Keymap,
    enter: bool,
) -> Option<Option<Click>> {
    if let Some(Tool::SheetGesture { drag, .. }) = tool {
        let lost = ui.input(|i| i.events.iter().any(|event| matches!(event, egui::Event::WindowFocused(false))));
        if lost || response.secondary_clicked() {
            return Some(Some(Click::FinishSheetGesture(None)));
        }
        if if drag.pickup {
            response.clicked_by(egui::PointerButton::Primary) || enter
        } else {
            ui.input(|i| i.pointer.button_released(egui::PointerButton::Primary))
        } {
            let geometry = ui
                .input(|i| i.pointer.hover_pos())
                .filter(|p| enabled && rect.contains(*p))
                .map(|p| drag.geometry(project, camera, rect, p))
                .filter(|g| drag.preview(project, *g).is_some());
            return Some(Some(Click::FinishSheetGesture(geometry)));
        }
        return Some(None);
    }
    if let Some(Tool::Hierarchy { offset, held, nudge, new_label, .. }) = tool {
        let place = |p: Pos2| crate::schematic_canvas::nudged(camera.snap(p + *offset, rect), *nudge);
        // A held drag ends with the gesture, so a later release cannot drop it.
        if *held && (!enabled || ui.input(|i| i.events.iter().any(|event| matches!(event, egui::Event::WindowFocused(false))))) {
            return Some(Some(Click::HierarchyCancel));
        }
        if !enabled {
            return Some(None);
        }
        if let Some(label) = new_label
            && let Some(facing) = preview_facing(ui.ctx(), keymap, label.orientation)
        {
            return Some(Some(Click::HierarchyFacing(facing)));
        }
        if *held {
            if ui.input(|i| i.pointer.button_released(egui::PointerButton::Primary)) {
                let at = ui.input(|i| i.pointer.hover_pos()).filter(|p| rect.contains(*p)).map(place);
                return Some(Some(at.map_or(Click::HierarchyCancel, Click::HierarchyPlace)));
            }
            return Some(None);
        }
        let point = response.hover_pos().map(place);
        response.clone().on_hover_cursor(egui::CursorIcon::Crosshair);
        return Some(
            point
                .filter(|p| {
                    (-pcbcraft_engine::schematic::MAX_CENTER_NM..=pcbcraft_engine::schematic::MAX_CENTER_NM).contains(&p.x_nm)
                        && (-pcbcraft_engine::schematic::MAX_CENTER_NM..=pcbcraft_engine::schematic::MAX_CENTER_NM).contains(&p.y_nm)
                })
                .filter(|_| response.clicked() || enter)
                .map(Click::HierarchyPlace),
        );
    }
    if tool.is_some() {
        return None;
    }
    let grouped = |kind: Kind, id: u64| {
        group.len() > 1
            && match kind {
                Kind::Sheet => group.sheets.contains(&kind.object_id(id)),
                Kind::Label => group.hierarchical_labels.contains(&kind.object_id(id)),
                Kind::SheetPin => group.sheet_pins.contains(&kind.object_id(id)),
            }
    };
    let modified = ui.input(|i| i.modifiers.shift || i.modifiers.ctrl || i.modifiers.command);
    // A drag on a hierarchical label moves it, as a drag on a net label does; the selection's
    // group move takes a drag on a label it holds.
    if enabled
        && !modified
        && response.drag_started_by(egui::PointerButton::Primary)
        && let Some(origin) = ui.input(|i| i.pointer.press_origin())
        && let Some((Kind::Label, id, at)) = hit(project, camera, ui.ctx(), rect, origin, filters)
        && !grouped(Kind::Label, id)
        && camera.screen(at, rect).distance_sq(origin) > theme::SCHEMATIC_PIN_HIT_RADIUS.powi(2)
    {
        return Some(Some(Click::HierarchyLabelDrag(id, camera.screen(at, rect) - origin)));
    }
    if enabled
        && filters.sheets
        && !modified
        && response.drag_started_by(egui::PointerButton::Primary)
        && let Some(origin) = ui.input(|i| i.pointer.press_origin())
    {
        for block in project.sheet_symbols().iter().rev() {
            let bounds = block_rect(project, block, camera, rect);
            let corner = corners(bounds)
                .into_iter()
                .find(|(pos, _)| pos.distance_sq(origin) <= theme::SCHEMATIC_HANDLE_HIT_RADIUS.powi(2))
                .map(|(_, corner)| corner);
            if corner.is_none()
                && let Some((_, pin)) = pin_at(ui.painter(), project, camera, rect, origin)
            {
                // The selection's group move takes a drag on a pin it holds.
                if grouped(Kind::SheetPin, pin.label.id) {
                    break;
                }
                if let Some(drag) = pin_drag(ui.painter(), project, camera, rect, origin, false) {
                    return Some(Some(drag));
                }
            }
            let body = hits_sheet(ui.painter(), bounds, project.child_name(block), camera.unit_step(), origin, Tokens::drawing().text);
            // The selection's group move takes a drag on the body of a sheet it holds.
            if corner.is_none() && body && grouped(Kind::Sheet, block.id) {
                break;
            }
            if corner.is_some() || body {
                let drag = Drag {
                    block: block.clone(),
                    start: camera.snap(origin, rect),
                    size: project.sheet_symbol_size(block),
                    corner,
                    pin: None,
                    pickup: false,
                    nudge: crate::schematic_canvas::NO_NUDGE,
                };
                return Some(Some(Click::GrabSheetGesture(Box::new(drag))));
            }
        }
    }
    if enabled && let Some(pointer) = response.hover_pos() {
        for block in project.sheet_symbols() {
            for pin in project.sheet_pins(block) {
                if camera.screen(pin.at, rect).distance_sq(pointer) <= theme::SCHEMATIC_PIN_HIT_RADIUS.powi(2) {
                    response.clone().on_hover_text(format!("{} · {}", pin.label.name, direction_name(pin.label.direction)));
                }
            }
        }
    }
    let menu_id = response.id.with("hierarchy_target");
    let routed = enabled.then(|| crate::editor_workspace::routed_secondary(ui, rect)).flatten();
    if routed.is_some() || response.secondary_clicked() {
        let target = routed
            .or_else(|| response.interact_pointer_pos())
            .and_then(|p| hit(project, camera, ui.ctx(), rect, p, filters))
            .filter(|(kind, id, _)| !grouped(*kind, *id));
        ui.data_mut(|data| match target {
            Some(value) => {
                data.insert_temp(menu_id, value);
            }
            None => data.remove::<(Kind, u64, Point)>(menu_id),
        });
    } else if !response.context_menu_opened() {
        ui.data_mut(|data| data.remove::<(Kind, u64, Point)>(menu_id));
    }
    let target = (enabled || response.context_menu_opened()).then(|| ui.data(|data| data.get_temp::<(Kind, u64, Point)>(menu_id))).flatten();
    if let Some((kind, id, _)) = target
        && (!kind.allowed(filters) || !kind.exists(project, id))
    {
        ui.data_mut(|data| data.remove::<(Kind, u64, Point)>(menu_id));
        if response.context_menu_opened() {
            egui::Popup::close_id(ui.ctx(), egui::Popup::default_response_id(response));
            return Some(None);
        }
    }
    if let Some((kind, id, _)) = target
        && kind.allowed(filters)
        && kind.exists(project, id)
        && let Some(menu) = pcbcraft_chrome::menu::named_context_with_click(
            response,
            format!("canvas_menu:{}:schematic:hierarchy:{}", view.0, kind.object_id(id)),
            routed,
            |ui| {
                let edit_key = keymap.display_or_empty(crate::keymap::SCHEMATIC_EDIT);
                let move_key = keymap.display_or_empty(crate::keymap::SCHEMATIC_MOVE);
                let rotate_key = keymap.display_or_empty(crate::keymap::SCHEMATIC_ROTATE);
                let rotate_cw_key = keymap.display_or_empty(crate::keymap::SCHEMATIC_ROTATE_CW);
                let mirror_x_key = keymap.display_or_empty(crate::keymap::SCHEMATIC_MIRROR_X);
                let mirror_y_key = keymap.display_or_empty(crate::keymap::SCHEMATIC_MIRROR_Y);
                use pcbcraft_chrome::{menu::MenuIcon, workspace::ToolIcon};
                let rows = match kind {
                    Kind::Sheet => vec![
                        (MenuItem::new("Enter Sheet").tool_icon(ToolIcon::Subsheet), Action::Enter),
                        (MenuItem::new("Rename Sheet…").icon(MenuIcon::Rename).shortcut(&edit_key), Action::Edit),
                        (MenuItem::new("Move").tool_icon(ToolIcon::Move).shortcut(&move_key), Action::Move),
                        (MenuItem::new("Remove Sheet Symbol").tool_icon(ToolIcon::Delete).shortcut("Del").danger(), Action::Delete),
                    ],
                    Kind::Label => vec![
                        (MenuItem::new("Properties…").tool_icon(ToolIcon::Settings).shortcut(&edit_key), Action::Edit),
                        (MenuItem::new("Move").tool_icon(ToolIcon::Move).shortcut(&move_key), Action::Move),
                        (MenuItem::new("Rotate").tool_icon(ToolIcon::Rotate).shortcut(&rotate_key), Action::Rotate(QuarterTurn::Counterclockwise)),
                        (
                            MenuItem::new("Rotate Clockwise").tool_icon(ToolIcon::Rotate).shortcut(&rotate_cw_key),
                            Action::Rotate(QuarterTurn::Clockwise),
                        ),
                        (MenuItem::new("Mirror X").tool_icon(ToolIcon::Mirror).shortcut(&mirror_x_key), Action::Mirror(MirrorAxis::Horizontal)),
                        (MenuItem::new("Mirror Y").tool_icon(ToolIcon::Mirror).shortcut(&mirror_y_key), Action::Mirror(MirrorAxis::Vertical)),
                        (MenuItem::new("Delete Hierarchical Label").tool_icon(ToolIcon::Delete).shortcut("Del").danger(), Action::Delete),
                    ],
                    // Only the mirror that moves the pin: X on a left or right edge, Y on a top or bottom one.
                    Kind::SheetPin => {
                        let mut rows = vec![(MenuItem::new("Move").tool_icon(ToolIcon::Move).shortcut(&move_key), Action::Move)];
                        match sheet_pin(project, id).map(|(_, pin)| pin.edge) {
                            Some(PinEdge::Left | PinEdge::Right) => rows.push((
                                MenuItem::new("Mirror X").tool_icon(ToolIcon::Mirror).shortcut(&mirror_x_key),
                                Action::Mirror(MirrorAxis::Horizontal),
                            )),
                            Some(PinEdge::Top | PinEdge::Bottom) => rows.push((
                                MenuItem::new("Mirror Y").tool_icon(ToolIcon::Mirror).shortcut(&mirror_y_key),
                                Action::Mirror(MirrorAxis::Vertical),
                            )),
                            None => {}
                        }
                        rows
                    }
                };
                if let Some(action) = rows.into_iter().find_map(|(row, action)| row.show(ui).then_some(Click::HierarchyAction(kind, id, action))) {
                    return Some(action);
                }
                if kind == Kind::SheetPin {
                    return None;
                }
                pcbcraft_chrome::menu::separator(ui);
                let copy_key = keymap.display_or_empty(crate::keymap::EDIT_COPY);
                let cut_key = keymap.display_or_empty(crate::keymap::EDIT_CUT);
                let dup_key = keymap.display_or_empty(crate::keymap::EDIT_DUPLICATE);
                [
                    ("Copy", copy_key.as_str(), crate::schematic_canvas::ToolAction::Copy),
                    ("Cut", cut_key.as_str(), crate::schematic_canvas::ToolAction::Cut),
                    ("Duplicate", dup_key.as_str(), crate::schematic_canvas::ToolAction::Duplicate),
                ]
                .into_iter()
                .find_map(|(label, key, action)| {
                    MenuItem::new(label)
                        .tool_icon(ToolIcon::Sheet)
                        .shortcut(key)
                        .show(ui)
                        .then(|| Click::HierarchyClipboard(kind, id, action, ui.ctx().clone()))
                })
            },
        )
    {
        return Some(menu.inner);
    }
    if !enabled || ui.ctx().egui_wants_keyboard_input() {
        return None;
    }
    if let Some(pointer) = response.hover_pos().filter(|_| filters.sheets) {
        let corner = project
            .sheet_symbols()
            .iter()
            .rev()
            .flat_map(|block| corners(block_rect(project, block, camera, rect)))
            .find(|(pos, _)| pos.distance_sq(pointer) <= theme::SCHEMATIC_HANDLE_HIT_RADIUS.powi(2));
        if let Some((_, corner)) = corner {
            ui.ctx().set_cursor_icon(if corner.left == corner.top { egui::CursorIcon::ResizeNwSe } else { egui::CursorIcon::ResizeNeSw });
        }
    }
    // Move or Grab over a sheet pin picks the pin up; a click places it. Wires always
    // follow a sheet pin, so both keys act alike.
    if filters.sheets
        && let Some(pointer) = response.hover_pos()
        && pin_at(ui.painter(), project, camera, rect, pointer).is_some_and(|(_, pin)| !grouped(Kind::SheetPin, pin.label.id))
        && (keymap.consume(ui.ctx(), crate::keymap::SCHEMATIC_MOVE) || keymap.consume(ui.ctx(), crate::keymap::SCHEMATIC_GRAB))
    {
        return Some(pin_drag(ui.painter(), project, camera, rect, pointer, true));
    }
    let hovered = response.hover_pos().and_then(|p| hit(project, camera, ui.ctx(), rect, p, filters));
    // Keys over a member of the multi-object selection act on the whole selection: M and G
    // move the group, and R, X and Y turn or mirror it (see `PcbApp::rotate_selected`).
    let acting = hovered.filter(|(kind, id, _)| !grouped(*kind, *id));
    let target = acting.map(|(kind, id, _)| (kind, id)).or_else(|| selected.filter(|(kind, id)| kind.allowed(filters) && kind.exists(project, *id)));
    if let Some((kind, id)) = target {
        // Grab picks a lone label or sheet up with its wires, through the group move; the pointer
        // gives the move origin. Sheet pins keep their own pickup, and a larger selection its own.
        if kind != Kind::SheetPin
            && group.len() <= 1
            && let Some(pointer) = response.hover_pos()
            && keymap.consume(ui.ctx(), crate::keymap::SCHEMATIC_GRAB)
        {
            let items = kind.selection(id);
            return Some(Some(Click::MoveItems { items, origin: camera.snap(pointer, rect), pickup: true, disconnect: false }));
        }
        // M over a sheet or label the item selection holds alone moves it as M does with the
        // pointer elsewhere: as a selection move that leaves attached wires in place.
        let lone = match kind {
            Kind::Sheet => group.single_sheet() == Some(id),
            Kind::Label => group.single_hierarchical_label() == Some(id),
            Kind::SheetPin => false,
        };
        if lone
            && let Some(pointer) = response.hover_pos()
            && keymap.consume(ui.ctx(), crate::keymap::SCHEMATIC_MOVE)
        {
            return Some(Some(Click::MoveItems { items: group.clone(), origin: camera.snap(pointer, rect), pickup: true, disconnect: true }));
        }
        let action = if acting.is_some() && kind == Kind::Sheet && !modified && response.double_clicked() {
            Some(Action::Enter)
        } else if keymap.consume(ui.ctx(), crate::keymap::SCHEMATIC_EDIT) {
            Some(Action::Edit)
        } else if keymap.consume(ui.ctx(), crate::keymap::SCHEMATIC_MOVE)
            || (kind == Kind::SheetPin && keymap.consume(ui.ctx(), crate::keymap::SCHEMATIC_GRAB))
        {
            Some(Action::Move)
        } else if keymap.consume_schematic_delete(ui.ctx()) {
            Some(Action::Delete)
        } else if kind != Kind::Sheet
            && let Some(turn) = keymap.consume_schematic_turn(ui.ctx())
        {
            // A sheet symbol has no R, X or Y; labels and sheet pins take them.
            Some(Action::Rotate(turn))
        } else if kind != Kind::Sheet && keymap.consume(ui.ctx(), crate::keymap::SCHEMATIC_MIRROR_X) {
            Some(Action::Mirror(MirrorAxis::Horizontal))
        } else if kind != Kind::Sheet && keymap.consume(ui.ctx(), crate::keymap::SCHEMATIC_MIRROR_Y) {
            Some(Action::Mirror(MirrorAxis::Vertical))
        } else {
            None
        };
        if let Some(action) = action {
            return Some(Some(Click::HierarchyAction(kind, id, action)));
        }
    }
    // Shift, Ctrl or Command with a click on a sheet body, hierarchical label or sheet pin adds
    // or toggles it in the selection.
    if let Some((kind, id, _)) = hovered
        && response.clicked()
        && !modified
        && let Some(pointer) = response.hover_pos()
    {
        let hits_anchor = |at| camera.screen(at, rect).distance_sq(pointer) <= theme::SCHEMATIC_PIN_HIT_RADIUS.powi(2);
        let wiring_target = match kind {
            Kind::Label => project.endpoint_position(pcbcraft_engine::schematic::WireEndpoint::Label(id)).is_some_and(hits_anchor),
            Kind::SheetPin => sheet_pin(project, id).is_some_and(|(_, pin)| wires_from(camera, rect, &pin, pointer)),
            Kind::Sheet => false,
        };
        if !wiring_target {
            return Some(Some(Click::SelectHierarchy(kind, id)));
        }
    }
    None
}

/// The sheet symbol or hierarchical label that `selection` holds and nothing else, or `None`.
pub(super) fn lone_item(selection: &pcbcraft_engine::selection::Selection) -> Option<(Kind, u64)> {
    let sheet = selection.single_sheet().map(|id| (Kind::Sheet, id));
    sheet.or_else(|| selection.single_hierarchical_label().map(|id| (Kind::Label, id)))
}

impl PcbApp {
    /// Begin a revision-bound placement only for an available schematic document. A sheet
    /// follows the pointer at once and its dialog opens after the click. A hierarchical label
    /// opens its dialog first, as a net label does: OK there starts the named preview.
    pub(super) fn begin_hierarchy(&mut self, kind: Kind) {
        self.views.active.schematic.next_label = None;
        if self.views.active.snapshot(&self.session).is_none() {
            return;
        }
        if kind == Kind::Label {
            let Some(source) = self.views.active.input(&self.session) else {
                return;
            };
            self.select(Default::default());
            self.views.active.schematic.tool = None;
            self.begin_hierarchy_edit(source, kind, None, Point { x_nm: 0, y_nm: 0 });
            return;
        }
        self.views.active.schematic.tool = Some(Tool::Hierarchy {
            kind,
            id: None,
            offset: Vec2::ZERO,
            revision: self.session.revision(),
            held: false,
            new_label: None,
            nudge: crate::schematic_canvas::NO_NUDGE,
        });
    }

    /// Navigate the originating pane; each view keeps its own sheet and camera.
    pub(super) fn leave_sheet(&mut self) {
        let Some(project) = self.views.active.snapshot(&self.session) else {
            return;
        };
        if let Some(parent) = project.parent_sheet(project.sheet_target()) {
            self.views.open_document(self.views.active.id(), DocumentTarget::Sheet(parent), &self.session);
        }
    }

    /// Handle a captured object action after the canvas owner has rejected stale input.
    pub(super) fn hierarchy_action(&mut self, source: ViewInput, kind: Kind, id: u64, action: Action) {
        let Some(project) = self.views.active.snapshot(&self.session) else {
            return;
        };
        let at = match kind {
            Kind::Sheet => project.sheet_symbols().iter().find(|s| s.id == id).map(|s| s.at),
            Kind::Label => project.hierarchical_labels().iter().find(|l| l.id == id).map(|l| l.at),
            Kind::SheetPin => {
                // A pin only moves here; its name and its removal belong to the child sheet's label.
                self.sheet_pin_action(source, &project, id, action);
                return;
            }
        };
        let Some(at) = at else {
            return;
        };
        match action {
            Action::Enter => {
                if let Some(child) = project.child_sheet(id) {
                    self.views.open_document(source.view(), DocumentTarget::Sheet(child), &self.session);
                }
            }
            Action::Edit => {
                if kind == Kind::Sheet {
                    if let Some(child) = project.child_sheet(id) {
                        self.begin_sheet_edit(source.view(), pcbcraft_engine::sheets::RENAME_SHEET, Some(child));
                    }
                } else {
                    self.begin_hierarchy_edit(source, kind, Some(id), at);
                }
            }
            Action::Move => {
                self.views.active.schematic.tool = Some(Tool::Hierarchy {
                    kind,
                    id: Some(id),
                    offset: Vec2::ZERO,
                    revision: source.revision,
                    held: false,
                    new_label: None,
                    nudge: crate::schematic_canvas::NO_NUDGE,
                });
            }
            Action::Delete => {
                self.run(
                    if kind == Kind::Sheet { engine::REMOVE_SHEET } else { engine::DELETE_LABEL },
                    &json!({"id":format!("{}-{id}",if kind==Kind::Sheet{"sheet-symbol"}else{"label"}),"expected_revision":source.revision}),
                );
            }
            Action::Rotate(_) | Action::Mirror(_) => {
                if kind == Kind::Label {
                    self.turn_hierarchical_label(source, &project, id, action);
                }
            }
        }
    }

    /// Turn (R/Shift+R) or mirror (X/Y) the hierarchical label `id` about its wire anchor through
    /// `schematic.edit_hierarchical_label` with a new `orientation`, as one undoable edit that
    /// MCP can make the same way. The facing starts from the label's current one, including the
    /// default for its direction when none is stored. Name, direction, anchor and parent pin stay.
    /// A mirror along the facing (X on a label facing up or down, Y on one facing left or right)
    /// changes nothing and runs no command. Other actions are ignored.
    fn turn_hierarchical_label(&mut self, source: ViewInput, project: &Project, id: u64, action: Action) {
        let Some(label) = project.hierarchical_labels().iter().find(|l| l.id == id) else {
            return;
        };
        let facing = label.orientation();
        let next = match action {
            Action::Rotate(turn) => turn.facing(facing),
            Action::Mirror(axis) => engine::mirrored_orientation(facing, axis),
            _ => return,
        };
        if next == facing {
            return;
        }
        self.run(
            engine::EDIT_LABEL,
            &json!({
                "id":format!("label-{id}"),
                "name":label.name,
                "direction":label.direction,
                "x_nm":label.at.x_nm,
                "y_nm":label.at.y_nm,
                "orientation":next,
                "expected_revision":source.revision
            }),
        );
    }

    /// Act on the parent-side sheet pin with child label ID `id`. Move picks it up. A mirror
    /// moves it to the opposite edge through `schematic.move_sheet_pin`, the command a drag
    /// uses: X for a pin on the left or right edge, Y for one on the top or bottom. The other
    /// mirror, and R, change nothing and explain how to turn the pin instead, since its facing
    /// follows the edge it sits on. Enter, Edit and Delete belong to the child label and are
    /// ignored here.
    fn sheet_pin_action(&mut self, source: ViewInput, project: &Project, id: u64, action: Action) {
        let Some((block, pin)) = sheet_pin(project, id) else {
            return;
        };
        match action {
            Action::Move => {
                let drag = Box::new(pin_gesture(project, block, &pin, true));
                self.views.active.schematic.tool = Some(Tool::SheetGesture { drag, revision: source.revision });
            }
            Action::Rotate(_) => {
                self.message = Some("A sheet pin faces the edge it sits on: move it to another edge to turn it.".into());
            }
            Action::Mirror(axis) => match project.mirrored_sheet_pin(block, id, axis) {
                Some(at) => self.run(
                    engine::MOVE_SHEET_PIN,
                    &json!({
                        "id":format!("sheet-symbol-{}", block.id),
                        "pin":format!("label-{id}"),
                        "x_nm":at.x_nm,
                        "y_nm":at.y_nm,
                        "expected_revision":source.revision
                    }),
                ),
                None => {
                    self.message = Some(
                        match axis {
                            MirrorAxis::Horizontal => {
                                "Mirror X moves a sheet pin between the left and right edges; use Mirror Y on the top or bottom edge."
                            }
                            MirrorAxis::Vertical => {
                                "Mirror Y moves a sheet pin between the top and bottom edges; use Mirror X on the left or right edge."
                            }
                        }
                        .into(),
                    );
                }
            },
            Action::Enter | Action::Edit | Action::Delete => {}
        }
    }

    /// Move uses explicit object identity. A new label named in its dialog is added at `at`
    /// with its name, direction and facing as one undoable edit; with repeated placement on,
    /// the dialog then opens again for the next label, keeping the direction and facing. A new
    /// sheet opens its form before any project mutation.
    pub(super) fn hierarchy_place(&mut self, source: ViewInput, kind: Kind, id: Option<u64>, new_label: Option<NewLabel>, at: Point) {
        self.views.active.schematic.tool = None;
        let Some(id) = id else {
            match new_label {
                Some(label) if kind == Kind::Label => self.place_new_label(source, label, at),
                _ => self.begin_hierarchy_edit(source, kind, None, at),
            }
            return;
        };
        let Some(project) = self.views.active.snapshot(&self.session) else {
            return;
        };
        let mut params = json!({"id":format!("{}-{id}",if kind==Kind::Sheet{"sheet-symbol"}else{"label"}),"x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":source.revision});
        if kind == Kind::Label {
            let Some(label) = project.hierarchical_labels().iter().find(|l| l.id == id) else {
                return;
            };
            params["name"] = json!(label.name);
            params["direction"] = json!(label.direction);
        }
        self.run(if kind == Kind::Sheet { engine::MOVE_SHEET } else { engine::EDIT_LABEL }, &params);
    }

    /// Add the named label at `at` on the source view's sheet. After a refusal the reason stays
    /// in the status bar and nothing repeats; after a success with repeated placement on, the
    /// dialog opens for the next label with an empty name. Enter opens it too, when repeating is
    /// off or that dialog was dismissed.
    fn place_new_label(&mut self, source: ViewInput, label: NewLabel, at: Point) {
        let Some(project) = self.views.active.snapshot(&self.session) else {
            return;
        };
        self.run(
            engine::ADD_LABEL,
            &json!({
                "sheet":project.sheet_target().id(),
                "name":label.name,
                "direction":label.direction,
                "orientation":label.orientation,
                "x_nm":at.x_nm,
                "y_nm":at.y_nm,
                "expected_revision":source.revision
            }),
        );
        if self.message.is_some() || self.session.revision() <= source.revision {
            return;
        }
        self.offer_next_label(crate::next_label::Kind::Hierarchical { direction: label.direction, orientation: label.orientation });
        if !self.parts.repeats() {
            return;
        }
        let Some(next) = self.views.active.input(&self.session) else {
            return;
        };
        self.begin_hierarchy_edit(next, Kind::Label, None, Point { x_nm: 0, y_nm: 0 });
        if let Dialog::Hierarchy(edit) = &mut self.dialog {
            edit.face(label.direction, label.orientation);
        }
    }

    /// Turn a submitted new-label form into the preview that follows the pointer in the form's
    /// view. An invalid or duplicate name reopens the form with the reason instead.
    fn start_new_label(&mut self, mut edit: Edit) {
        let duplicate = self
            .views
            .view(edit.source.view())
            .and_then(|view| view.snapshot(&self.session))
            .is_some_and(|project| project.hierarchical_labels().iter().any(|label| label.name == edit.name));
        let refusal = engine::check_label_name(&edit.name)
            .err()
            .map(|_| "Enter a label name of 1–200 characters without surrounding spaces or control characters.".to_owned())
            .or_else(|| duplicate.then(|| format!("This sheet already has a hierarchical label named {}.", edit.name)));
        if let Some(refusal) = refusal {
            edit.error = Some(refusal);
            self.dialog = Dialog::Hierarchy(edit);
            return;
        }
        let label = NewLabel {
            orientation: edit.orientation.unwrap_or_else(|| engine::default_orientation(edit.direction)),
            direction: edit.direction,
            name: edit.name,
        };
        if let Some(view) = self.views.view_mut(edit.source.view()) {
            view.schematic.tool = Some(Tool::Hierarchy {
                nudge: crate::schematic_canvas::NO_NUDGE,
                kind: Kind::Label,
                id: None,
                offset: Vec2::ZERO,
                revision: edit.source.revision,
                held: false,
                new_label: Some(label),
            });
        }
    }

    /// Capture label properties or a new/existing child choice without mutating authored data.
    /// An existing label opens with its name; a new label opens with an empty name, since no
    /// placeholder is a useful interface name. A new child sheet suggests the first unused
    /// "Sheet N", skipping existing sheet names case-insensitively, including after deletion.
    /// The form selects whichever name it opens with, so typing replaces it.
    fn begin_hierarchy_edit(&mut self, source: ViewInput, kind: Kind, id: Option<u64>, at: Point) {
        let Some(project) = self.views.active.snapshot(&self.session) else {
            return;
        };
        let label = id.and_then(|id| project.hierarchical_labels().iter().find(|l| l.id == id));
        let name = label.map_or_else(
            || {
                if kind != Kind::Sheet {
                    return String::new();
                }
                let mut number = project.sheets().len() + 1;
                while project.sheets().any(|sheet| sheet.name.eq_ignore_ascii_case(&format!("Sheet {number}"))) {
                    number += 1;
                }
                format!("Sheet {number}")
            },
            |l| l.name.clone(),
        );
        self.dialog = Dialog::Hierarchy(Edit {
            source,
            sheet: project.sheet_target(),
            kind,
            id,
            at,
            name,
            direction: label.map_or(Direction::Input, |l| l.direction),
            child: None,
            orientation: None,
            error: None,
            focused: false,
        });
    }

    /// Stale forms close without edits; validation errors remain editable. New child creation
    /// and placement commit through one engine command and therefore one project undo step.
    /// OK on a new label changes nothing yet: it starts that label's preview, which a click
    /// then places ([`Self::hierarchy_place`]). A name the engine would refuse, or one another
    /// label on the sheet already has, keeps the form open with the reason.
    /// The name field opens focused with its text selected. While a typed name is needed and
    /// the field is empty, OK is disabled and Enter submits nothing.
    pub(super) fn hierarchy_dialog(&mut self, ctx: &egui::Context, mut edit: Edit) {
        use pcbcraft_chrome::{automation, controls};

        let Some(project) = self.session.snapshot() else {
            return;
        };
        let scope = edit.scope();
        let mut submit = false;
        let mut cancel = false;
        // An existing child sheet supplies its own name; otherwise the field must not be empty.
        let named = |edit: &Edit| edit.child.is_some() || !edit.name.trim().is_empty();
        let closing =
            shell::dialog(ctx, "hierarchy_dialog", if edit.kind == Kind::Sheet { "Hierarchical Sheet" } else { "Hierarchical Label" }, |ui| {
                if edit.kind == Kind::Sheet {
                    let response = controls::Choice::from_label("Child sheet")
                        .selected_text(edit.child.and_then(|t| project.sheets().find(|s| s.target == t).map(|s| s.name)).unwrap_or("New sheet"))
                        .show_ui(ui, |ui| {
                            let response = ui.selectable_value(&mut edit.child, None, "New sheet");
                            automation::publish(ui, &response, format!("{scope}:child:new"));
                            for sheet in project.sheets().filter(|s| s.target != edit.sheet && project.parent_sheet(s.target).is_none()) {
                                // Cycles are also checked by the engine when the form is submitted.
                                let response = ui.selectable_value(&mut edit.child, Some(sheet.target), sheet.name);
                                automation::publish(ui, &response, format!("{scope}:child:{}", sheet.target.id()));
                            }
                        });
                    automation::publish(ui, &response.response, format!("{scope}:child"));
                }
                if edit.child.is_none() {
                    let label = ui.label("Name");
                    let hint = if edit.kind == Kind::Sheet { "Sheet name" } else { "Label name, e.g. ENABLE" };
                    let field = ui.add(egui::TextEdit::singleline(&mut edit.name).desired_width(f32::INFINITY).hint_text(hint)).labelled_by(label.id);
                    automation::publish(ui, &field, format!("{scope}:name"));
                    if !edit.focused {
                        controls::focus_and_select_all(ui, &field, &edit.name);
                        edit.focused = true;
                    }
                    submit = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    // A blocked Enter on an empty name keeps typing in the field.
                    if submit && edit.name.trim().is_empty() {
                        field.request_focus();
                    }
                }
                if edit.kind == Kind::Label {
                    let response = controls::Choice::from_label("Direction").selected_text(direction_name(edit.direction)).show_ui(ui, |ui| {
                        for direction in Direction::ALL {
                            let response = ui.selectable_value(&mut edit.direction, direction, direction_name(direction));
                            automation::publish(ui, &response, format!("{scope}:direction:{}", direction.as_str()));
                        }
                    });
                    automation::publish(ui, &response.response, format!("{scope}:direction"));
                }
                if let Some(error) = &edit.error {
                    ui.label(shell::error(error));
                }
                ui.horizontal(|ui| {
                    submit |= controls::named_button(ui, named(&edit), "OK", format!("{scope}:ok")).clicked();
                    cancel = controls::named_button(ui, true, "Cancel", edit.dismiss_target()).clicked();
                });
            });
        submit &= named(&edit);
        if submit {
            if !self.views.view(edit.source.view()).is_some_and(|v| v.control_input(&self.session) == Some(edit.source)) {
                self.message = Some("View or project changed; reopen the hierarchy action to continue.".into());
                return;
            }
            if edit.kind == Kind::Label && edit.id.is_none() {
                self.start_new_label(edit);
                return;
            }
            let command = if edit.kind == Kind::Sheet {
                if edit.child.is_some() { engine::PLACE_SHEET } else { engine::CREATE_CHILD }
            } else if edit.id.is_some() {
                engine::EDIT_LABEL
            } else {
                engine::ADD_LABEL
            };
            let mut params = json!({"sheet":edit.sheet.id(),"x_nm":edit.at.x_nm,"y_nm":edit.at.y_nm,"expected_revision":edit.source.revision});
            if edit.kind == Kind::Label {
                params["direction"] = json!(edit.direction);
            }
            if let Some(child) = edit.child {
                params["child"] = json!(child.id());
            } else {
                params["name"] = json!(edit.name);
            }
            if let Some(id) = edit.id {
                params["id"] = json!(format!("label-{id}"));
            }
            match self.session.apply(command, &params) {
                Ok(_) => {
                    self.views.sync(&self.session);
                    self.message = None;
                    self.file_notice = None;
                    self.repaint_editors(ctx);
                }
                Err(error) => {
                    edit.error = Some(error.to_string());
                    self.dialog = Dialog::Hierarchy(edit);
                }
            }
        } else if !(closing || cancel) {
            self.dialog = Dialog::Hierarchy(edit);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directional_ports_keep_the_wire_anchor_and_point_beyond_it() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            let at = Pos2::new(100., 100.);
            let color = egui::Color32::WHITE;
            let output = label_ink(ui.painter(), at, "Fan Power", Direction::Output, PinOrientation::Right, 10., color);
            assert!(output.outline.contains(&(at + Vec2::X * 10.)));
            assert_eq!(Rect::from_points(&output.outline).left(), at.x);
            assert!(output.text.unwrap().visual_bounding_rect().left() > at.x + 10.);
            let input = label_ink(ui.painter(), at, "Signal", Direction::Input, PinOrientation::Down, 10., color);
            assert_eq!(input.outline[0], at);
            assert!(input.outline.iter().skip(1).all(|point| point.y > at.y));
            assert!(input.text.unwrap().visual_bounding_rect().top() > at.y + 10.);
        });
        output.textures_delta.clear();
    }

    /// Under a theme the hierarchy placement preview uses the drawing accent, the theme's accent
    /// made to read on the schematic canvas, as symbols and wires do.
    #[test]
    fn hierarchy_preview_uses_the_drawing_accent_under_a_theme() {
        let ctx = egui::Context::default();
        pcbcraft_chrome::theme::install_themes();
        pcbcraft_chrome::install(&ctx);
        let nord = pcbcraft_chrome::theme::theme_files::find("nord", &[]).expect("Nord is built in");
        pcbcraft_chrome::theme::apply_theme(&ctx, nord.base.is_dark(), Some(nord));
        let accent = Tokens::drawing().accent;
        assert_ne!(accent, Tokens::dark().accent, "the drawing takes the theme's accent");
        let project = crate::example_projects::find("sensor-node").unwrap().decode().unwrap();
        let tool = Tool::Hierarchy {
            kind: Kind::Label,
            id: None,
            offset: Vec2::ZERO,
            revision: 0,
            held: false,
            new_label: None,
            nudge: crate::schematic_canvas::NO_NUDGE,
        };
        let mut output = ctx.run_ui(Default::default(), |ui| {
            let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(400., 300.));
            paint(
                ui.painter(),
                rect,
                &Camera::default(),
                &project,
                Some(&tool),
                Some(rect.center()),
                None,
                &Default::default(),
                false,
                false,
                false,
                &Default::default(),
            );
        });
        output.textures_delta.clear();
        pcbcraft_chrome::theme::apply(&ctx, true);
        let colors: Vec<egui::Color32> = output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Path(path) => match path.stroke.color {
                    egui::epaint::ColorMode::Solid(color) => Some(color),
                    egui::epaint::ColorMode::UV(_) => None,
                },
                _ => None,
            })
            .collect();
        assert!(colors.contains(&accent), "the preview uses the drawing accent: {colors:?}");
    }

    #[test]
    fn hierarchy_text_tracks_grid_scale_and_disappears_at_overview() {
        let ctx = egui::Context::default();
        pcbcraft_chrome::install(&ctx);
        let steps = [4., 8., 24.];
        let views = steps.map(|step| {
            let mut output = ctx.run_ui(Default::default(), |ui| {
                let origin = Pos2::new(400., 200.);
                let bounds = Rect::from_min_size(origin, egui::vec2(16., 10.) * step);
                let color = egui::Color32::WHITE;
                paint_title(ui.painter(), bounds, "Fan Control", step, color);
                paint_label(ui.painter(), origin + Vec2::Y * (20. * step), "Fan Power Select", Direction::Input, PinOrientation::Left, step, color);
                if let Some((text, galley)) = pin_ink(ui.painter(), bounds, bounds.left_center(), PinEdge::Left, "Fan Power Select", step, color).text
                {
                    ui.painter().galley(text.min, galley, color);
                }
                assert_eq!(hits_sheet(ui.painter(), bounds, "Fan Control", step, origin - Vec2::Y * step, color), show_text(step));
            });
            output.textures_delta.clear();
            output
                .shapes
                .into_iter()
                .filter_map(|shape| match shape.shape {
                    egui::Shape::Text(text) => Some((text.galley.size() / step, text.galley.elided)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        });
        assert!(views[0].is_empty());
        assert_eq!(views[1].len(), 3);
        assert_eq!(views[2].len(), 3);
        for ((small, small_elided), (large, large_elided)) in views[1].iter().zip(&views[2]) {
            assert!((*small - *large).length() < 0.001);
            assert!(!small_elided && !large_elided);
        }
    }
}
