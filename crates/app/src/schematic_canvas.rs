use std::sync::{Arc, OnceLock};

mod dnp;
pub(crate) mod fields;
pub(crate) mod landing;
mod overlaps;
pub(crate) use overlaps::Cache as OverlapCache;
mod selection;
mod sheet;
#[cfg(not(target_arch = "wasm32"))]
pub mod snapshot;
mod tool_menu;
pub(super) mod variant_preview;
pub(crate) use tool_menu::Action as ToolAction;
mod thumbnail;
pub(crate) use thumbnail::Thumbnail;
mod wires;
pub(crate) use selection::BoxDrag;

/// A popup owns a revision-bound list without retaining an old project or re-resolving every row.
#[derive(Clone)]
struct SymbolChoices {
    target: pcbcraft_engine::SheetTarget,
    revision: u64,
    entries: Vec<(String, String)>,
}

#[cfg(test)]
mod tests;

pub(crate) use crate::canvas_camera::Camera;
pub(crate) use wires::{Draft, JoinTarget, KeyClick, LegTarget, PreviewCache, ReshapeDrag, hatched_route, surface_underlay};

use crate::{canvas_camera::pointer_release, preferences::Navigation};
use egui::{Align2, FontId, Key, Painter, Pos2, Rect, Response, Sense, Stroke, Ui, Vec2, pos2, vec2};
use pcbcraft_chrome::{MenuItem, Tokens, grid as canvas_grid, menu, theme, workspace::ToolIcon};
use pcbcraft_engine::wire::Anchor;
use pcbcraft_engine::{
    Project,
    schematic::{GRID_NM, MAX_CENTER_NM, Point, QuarterTurn, Shape, SymbolDefinition, SymbolPlacement, TextAlign, WireEndpoint},
    selection::Selection,
};

/// The active canvas interaction, bound to the revision at which it began.
#[derive(Clone, Debug)]
pub(crate) enum Tool {
    NoConnect {
        revision: u64,
    },
    Field {
        drag: fields::Drag,
        revision: u64,
    },
    /// A local/global label preview moves its electrical anchor and complete text together.
    NetLabel {
        label: pcbcraft_engine::net_labels::Label,
        revision: u64,
        /// Follow a snapped pin until a new label's rotation is chosen explicitly.
        orient_to_pin: bool,
        /// Pointer-to-anchor offset for a held drag; keyboard pickup finishes on a click.
        drag: Option<Vec2>,
        /// Arrow-key travel added to the pointer-derived position, in nanometres; see [`Tool::nudge`].
        nudge: Point,
    },
    /// A new free text note follows the pointer until a click places it.
    Text {
        text: pcbcraft_engine::sheet_text::Text,
        revision: u64,
    },
    /// Drawing a new line or rectangle, or dragging a handle of an existing one.
    Graphic {
        draft: crate::sheet_graphics::Draft,
        revision: u64,
    },
    SheetGesture {
        drag: Box<crate::hierarchy::Drag>,
        revision: u64,
    },
    Hierarchy {
        kind: crate::hierarchy::Kind,
        id: Option<u64>,
        offset: Vec2,
        revision: u64,
        /// Moved by a held drag: the release places it. Otherwise a click places it.
        held: bool,
        /// A new hierarchical label named in its dialog before placement; `None` for a moved
        /// object and for a new sheet, whose dialog opens after the click.
        new_label: Option<crate::hierarchy::NewLabel>,
        /// Arrow-key travel added to the pointer-derived position, in nanometres; see [`Tool::nudge`].
        nudge: Point,
    },
    PlaceSymbol {
        definition: Arc<SymbolDefinition>,
        unit: String,
        component: Option<String>,
        /// Whether the component's other units follow this one. False for a unit chosen by itself.
        all_units: bool,
        part: Option<pcbcraft_engine::part_instances::Selection>,
        value: String,
        revision: u64,
        turns: u8,
    },
    Wire {
        revision: u64,
        start: Option<Anchor>,
    },
    BoxSelect {
        drag: BoxDrag,
        revision: u64,
    },
    MoveItems {
        items: Selection,
        origin: Point,
        revision: u64,
        /// Keyboard pickup follows hover and finishes on a click; held drags finish on release.
        pickup: bool,
        /// Move cuts selection-boundary contacts; Grab retains and stretches them.
        disconnect: bool,
    },
    Move {
        symbol: SymbolPlacement,
        /// Preview-only quarter turns relative to the symbol's starting orientation.
        turns: u8,
        offset: Vec2,
        revision: u64,
        /// Leave old wires at the original pins instead of stretching them when true.
        disconnect: bool,
        /// Keyboard/context pickup follows the pointer without holding a mouse button.
        pickup: bool,
        /// Arrow-key travel added to the pointer-derived position, in nanometres; see [`Tool::nudge`].
        nudge: Point,
    },
    /// Dragging a segment, corner or free end of the selected wire.
    Reshape {
        drag: wires::ReshapeDrag,
        revision: u64,
    },
    /// Drawing a bus: the clicked chain so far, empty before the first click.
    Bus {
        revision: u64,
        points: Vec<Point>,
    },
    /// Placing bus entries that leave their bus this way.
    BusEntry {
        revision: u64,
        direction: pcbcraft_engine::buses::Direction,
    },
    /// Dragging a bus or entry from this snapped point.
    BusMove {
        item: crate::bus::Item,
        origin: Point,
        revision: u64,
    },
}

impl Tool {
    /// Shift a move in progress by `step` nanometres, as if the pointer had travelled that far,
    /// and return true. Symbol, net label and hierarchy moves keep the travel in `nudge`; a group
    /// move takes it from its origin, and a sheet gesture keeps it in its drag. Placing a new net
    /// or hierarchical label and every other tool change nothing and return false.
    pub(crate) fn nudge(&mut self, step: Point) -> bool {
        match self {
            Self::NetLabel { label, nudge, .. } if label.id != 0 => *nudge = nudged(*nudge, step),
            Self::Move { nudge, .. } | Self::Hierarchy { id: Some(_), nudge, .. } => *nudge = nudged(*nudge, step),
            Self::MoveItems { origin, .. } => *origin = nudged(*origin, Point { x_nm: -step.x_nm, y_nm: -step.y_nm }),
            Self::SheetGesture { drag, .. } => drag.nudge = nudged(drag.nudge, step),
            _ => return false,
        }
        true
    }

    /// Whether an item follows the pointer until a click places it, so Enter places it too. False
    /// for held drags, which end on release, and for drawing tools, which give Enter their own use.
    pub(crate) fn places_on_click(&self) -> bool {
        match self {
            Self::Move { pickup, .. } | Self::MoveItems { pickup, .. } => *pickup,
            Self::Reshape { drag, .. } => drag.pickup,
            Self::SheetGesture { drag, .. } => drag.pickup,
            Self::Hierarchy { held, .. } => !held,
            Self::NetLabel { drag, .. } => drag.is_none(),
            Self::Text { .. } | Self::PlaceSymbol { .. } => true,
            _ => false,
        }
    }

    /// Whether this is a new item that is not in the project yet and follows the pointer, so
    /// Delete drops it. False while an existing item moves, and for the drawing tools, whose
    /// started shape [`Tool::without_drawing`] drops.
    pub(crate) fn places_new_item(&self) -> bool {
        match self {
            Self::NetLabel { label, .. } => label.id == 0,
            Self::Hierarchy { id, .. } => id.is_none(),
            Self::Text { .. } | Self::PlaceSymbol { .. } | Self::BusEntry { .. } => true,
            _ => false,
        }
    }

    /// The same drawing tool before its first click, when a wire, bus, line or rectangle has been
    /// started. `None` when nothing is drawn yet and for every other tool.
    pub(crate) fn without_drawing(&self) -> Option<Self> {
        match self {
            Self::Wire { revision, start: Some(_) } => Some(Self::Wire { revision: *revision, start: None }),
            Self::Bus { revision, points } if !points.is_empty() => Some(Self::Bus { revision: *revision, points: Vec::new() }),
            Self::Graphic { draft: crate::sheet_graphics::Draft::Draw { kind, points }, revision } if !points.is_empty() => {
                Some(Self::Graphic { draft: crate::sheet_graphics::Draft::Draw { kind: *kind, points: Vec::new() }, revision: *revision })
            }
            _ => None,
        }
    }

    /// Return the revision used to reject stale canvas actions.
    pub(crate) fn revision(&self) -> u64 {
        match self {
            Self::NoConnect { revision, .. }
            | Self::Field { revision, .. }
            | Self::NetLabel { revision, .. }
            | Self::Text { revision, .. }
            | Self::Graphic { revision, .. }
            | Self::SheetGesture { revision, .. }
            | Self::Hierarchy { revision, .. }
            | Self::PlaceSymbol { revision, .. }
            | Self::Wire { revision, .. }
            | Self::Move { revision, .. }
            | Self::BoxSelect { revision, .. }
            | Self::MoveItems { revision, .. }
            | Self::Reshape { revision, .. }
            | Self::Bus { revision, .. }
            | Self::BusEntry { revision, .. }
            | Self::BusMove { revision, .. } => *revision,
        }
    }
}

/// A placement, selection, move, edit or cancellation requested through the canvas.
pub(crate) enum Click {
    InspectPin(pcbcraft_engine::schematic::Terminal, egui::Modifiers),
    SelectWithInspection(Selection),
    BeginNoConnect,
    NoConnect(pcbcraft_engine::no_connect::Attachment, bool),
    InvalidNoConnect,
    CancelNoConnect,
    ToolAction(ToolAction, egui::Context),
    /// Open the library symbol pinned by this placed symbol beside the schematic.
    EditLibrarySymbol(String, egui::Context),
    /// Copy the symbol shared by these placed symbols into a Project-only draft for their part instances.
    EditSymbolInProject(Vec<String>),
    GrabField(fields::Drag),
    RotateField(fields::Drag, QuarterTurn),
    EditField(fields::Drag),
    FinishField(Option<pcbcraft_engine::schematic::fields::Layouts>),
    NetLabelCommit(pcbcraft_engine::net_labels::Label),
    SplitNetLabel(u64),
    NetLabelAction(pcbcraft_engine::net_labels::Label, crate::net_labels::Action),
    NetLabelDrag(pcbcraft_engine::net_labels::Label, Vec2),
    NetLabelCancel,
    NetLabelRotate(u16, QuarterTurn),
    TextCommit(pcbcraft_engine::sheet_text::Text),
    TextAction(pcbcraft_engine::sheet_text::Text, crate::sheet_text::Action),
    TextCancel,
    TextRotate(QuarterTurn),
    /// A clicked point for the active drawing tool; `true` when it was a double click.
    GraphicPoint(Point, bool),
    /// Commit the line drawn so far, or drop a lone first point.
    GraphicFinish,
    /// Remove the last point of the line being drawn.
    GraphicBack,
    /// Leave the drawing tool without drawing.
    GraphicCancel,
    /// A drag began on this handle of the selected drawing.
    GraphicHandle(pcbcraft_engine::sheet_graphics::SheetGraphic, usize),
    /// The handle drag ended at this snapped point, or `None` to cancel.
    GraphicReshape(Option<Point>),
    GraphicAction(pcbcraft_engine::sheet_graphics::SheetGraphic, crate::sheet_graphics::Action),
    GrabSheetGesture(Box<crate::hierarchy::Drag>),
    FinishSheetGesture(Option<crate::hierarchy::Geometry>),
    SelectHierarchy(crate::hierarchy::Kind, u64),
    HierarchyPlace(Point),
    /// R, X or Y gave the new hierarchical label preview this facing.
    HierarchyFacing(pcbcraft_engine::schematic::PinOrientation),
    /// A drag on a hierarchical label picks it up, keeping this pointer-to-anchor offset.
    HierarchyLabelDrag(u64, Vec2),
    HierarchyCancel,
    HierarchyClipboard(crate::hierarchy::Kind, u64, tool_menu::Action, egui::Context),
    HierarchyAction(crate::hierarchy::Kind, u64, crate::hierarchy::Action),
    Place(Point),
    StartBox(BoxDrag),
    SelectItems(Selection),
    /// Select one leg for direct deletion and reshaping.
    SelectLeg(LegTarget),
    /// Translate from this model point with explicit gesture and attachment behavior.
    MoveItems {
        items: Selection,
        origin: Point,
        pickup: bool,
        disconnect: bool,
    },
    FinishItems(Option<Point>),
    /// A drag started on a wire segment, corner or free end; the handler selects its target.
    GrabReshape(wires::ReshapeDrag),
    /// The reshape drag ended: a free position or explicit attachment target, or `None` to cancel.
    FinishReshape(Option<Anchor>),
    DeleteItems,
    WirePoint(Anchor, bool),
    /// A plain terminal/node click begins a fresh wire draft without a tool shortcut.
    StartWire(Anchor),
    CancelWire,
    Grab(SymbolPlacement, Vec2, bool),
    FinishMove(Option<Point>),
    /// Select a symbol by ID, or clear the selection after a click on empty canvas.
    Select(Option<String>),
    /// Draw, place, pick or move a bus or bus entry.
    Bus(crate::bus::Event),
    /// A row of the selected symbol's context menu.
    Edit(SymbolAction, String),
    /// A row of a wire's context menu, with the leg it was opened on.
    WireEdit(WireAction, wires::LegTarget),
    /// Join at Crossing from the menu of two selected wires, with the target it was opened on.
    JoinWires(wires::JoinTarget),
    ProbeNet(Option<WireEndpoint>),
    /// A native symbol template dragged from the catalog was released at this snapped point.
    Drop(PartDrag, Point),
    /// The click or box reached only objects behind these filter rows; apply the inner
    /// selection, then say so in the status bar.
    Excluded(Box<Click>, Vec<&'static str>),
}

/// A component/power catalog drag bound to its originating view, sheet and revision.
#[derive(Clone, Debug)]
pub(crate) struct PartDrag {
    pub(crate) placement: crate::parts_browser::Placement,
    pub(crate) source: crate::editor_view::ViewInput,
}

/// Draw a part's preview fitted inside `rect`, for the parts browser's thumbnails. The symbol
/// is drawn unrotated and without labels. A shared minimum preview extent keeps small symbols
/// from growing disproportionately large across the catalog.
pub(crate) fn paint_preview(painter: &Painter, definition: &SymbolDefinition, rect: Rect, color: egui::Color32) {
    paint_preview_transformed(painter, definition, rect, color, 1.0, egui::Vec2::ZERO, None);
}

/// The same fitted native symbol can be inspected through a view-only zoom and pan.
/// Geometry remains clipped by the caller; ordinary thumbnails retain the identity transform.
pub(crate) fn paint_preview_transformed(
    painter: &Painter,
    definition: &SymbolDefinition,
    rect: Rect,
    color: egui::Color32,
    zoom: f32,
    pan: egui::Vec2,
    reference: Option<&str>,
) {
    let bounds = grid_bounds(definition.default_unit(), 0, false);
    // Include the example label in Fit so it follows the symbol through pan and zoom.
    let mut fitted = bounds;
    if reference.is_some() {
        fitted.min.y -= 2.0;
    }
    let extent = fitted.size().max(theme::SCHEMATIC_PREVIEW_EXTENT);
    let step = (rect.width() / extent.x).min(rect.height() / extent.y).min(theme::SCHEMATIC_PREVIEW_MAX_STEP) * zoom;
    let center = rect.center() + pan - fitted.center().to_vec2() * step;
    if let Some(reference) = reference {
        let at = center + egui::vec2(bounds.center().x, bounds.min.y - 1.0) * step;
        painter.text(at, egui::Align2::CENTER_CENTER, reference, egui::FontId::proportional(step * 1.25), color);
    }
    paint_symbol(
        painter,
        definition.default_unit().graphics(),
        center,
        step,
        0,
        false,
        Stroke::new(theme::SCHEMATIC_PREVIEW_STROKE, color),
        Tokens::drawing().canvas,
    );
}

/// What a wire's context menu asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WireAction {
    /// Normalize selected wire geometry and exact pin contacts.
    Heal,
    /// Open the cleanup review for this wire.
    CleanUp,
    /// Split the wire at the grid point under the click, keeping it connected (KiCad's Slice).
    Slice,
    /// Detach the leg under the click from neighboring legs, pins and shared junctions.
    Break,
    /// Open the junction inspector at the junction the clicked leg ends at, to detach one branch.
    DetachBranch,
    /// Remove the leg under the click, leaving free ends.
    DeleteSegment,
    /// Remove the whole wire.
    Delete,
    /// Select the complete route for translation or deletion.
    SelectWire,
}

/// What the selected symbol's context menu asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SymbolAction {
    Grab,
    DisconnectMove,
    Rotate(QuarterTurn),
    Mirror(pcbcraft_engine::schematic::MirrorAxis),
    EditFields,
    AssignFootprint,
    LabelPins,
    SwapUnit,
    Delete,
}

/// Draw the schematic and its active preview, and report a requested tool action.
/// A primary drag reshapes one wire, grabs a symbol or moves an explicitly selected whole-wire/group; empty-space and secondary drags draw
/// selection boxes over components, wires and named-net anchors, including power/ground.
/// Drag previews end on release, with no edit outside the canvas or after focus loss.
/// Junction handles preview explicit pin/junction attachment through the engine before release.
///
/// Disconnect and Move follows the pointer until a primary click commits; Escape, a secondary
/// click or focus loss discards the preview without changing the document.
/// Active tool menus return `Click::ToolAction` and retain the preview while the popup owns
/// input. Empty canvas offers drawing, selection and navigation actions.
///
/// With canvas input enabled, a primary press during
/// placement returns `Click::Place` at a valid snapped point. A queued Enter request
/// (`Draft::finish_requested`) with the pointer over the canvas places the item that follows it
/// ([`Tool::places_on_click`]), as a click there does; elsewhere it leaves the item picked up.
/// Held drags still end on the mouse release. In Wire mode,
/// primary clicks return `Click::WirePoint` for pins, junctions or snapped free points;
/// double-click or a queued Enter request marks the route complete.
/// A browser part dragged over the canvas previews at the snapped pointer position; releasing
/// it returns `Click::Drop`. Blocked input or an out-of-bounds position suppresses both.
/// Return `None` for a preview without a valid click or placing Enter, an inactive tool, or
/// blocked or dragged canvas input when the wire menu did not cancel.
///
/// With no tool, double-click a body for properties or visible text for an in-place editor.
/// A primary click selects one wire leg or an item, or clears
/// selection on empty canvas. Shift/Ctrl combine those hits with the previous selection. A secondary click selects the symbol under it and opens its menu; a row
/// picked there returns `Click::Edit`. A secondary click on a wire selects it and opens Slice, Break, Delete Segment and Delete Wire for the leg under the click, returning `Click::WireEdit`
/// bound to `revision`. `selected_leg` limits blue ink and Delete to one leg; `whole_wire_drag`
/// opts out of handles and reshaping for explicit whole-route movement. In Wire mode the canvas
/// hides selected wire ink and net highlights while preserving selection for subsequent commands.
/// G over a wire starts
/// a reshape completed by the next click. Other `selected` items use the accent colour. Both mouse buttons can start a box;
/// direction chooses containment or crossing, and Shift/Ctrl add or toggle hits. A box commits on
/// release even over a floating panel; Escape, focus loss or disabled input cancel it. Group moves
/// preview the same bounded transformation used by the engine and commit only on valid release.
/// M picks up a multi-item selection or an explicitly selected wire and commits on a valid
/// primary click; Escape, right-click or focus loss cancels that preview.
/// M cuts contacts to unselected objects; G grabs a group with its external contacts retained,
/// matching held group dragging. Both preserve contacts within the selected group.
/// Symbol move previews also include their pending quarter turns; painted wire contacts use
/// that transformed snapshot, and cancellation discards both position and orientation.
/// Placing a symbol on the canvas returns `FinishMove(Some(point))` even without a preview, so
/// the command reports why the engine refuses it; cancelling returns `FinishMove(None)`.
/// `display` sets paper appearance and how the grid is drawn: its strength and whether it continues outside
/// the paper. It never changes where points snap. The camera's snap spacing sets both the drawn grid and every snapped point;
/// pins and junctions are picked by distance, so they stay reachable at any spacing.
/// `label` distinguishes simultaneously visible canvases in accessibility output.
/// `highlighted` marks counterparts selected in another view, and `counterparts` the exact pins
/// of another view's pin/pad inspection. They affect paint only; hit testing, group moves and
/// deletion use `selected`, which takes visual precedence on overlap.
/// Drawing-bound overlaps have persistent view-only markers and placement warnings; coincident
/// bodies remain allowed. The symbol context menu clarifies selection without authoring edits.
/// `filters` restricts item picking, boxes and context menus without disabling explicit drawing tools.
/// Navigation authority is separate from authoring input, allowing a read-only clipboard ghost
/// to pan/zoom without enabling picking, tools or model edits.
/// `variant_preview` is the ID of the previewed assembly variant, empty for Base; parts it does not
/// fit are marked. `library` decides whether a symbol's menu can open its library item; without it the row is left out.
#[allow(clippy::too_many_arguments)]
pub(crate) fn show(
    ui: &mut Ui,
    project: &Project,
    sources: &fields::SourceLabels,
    variant_preview: &str,
    revision: u64,
    view_id: crate::editor_view::ViewId,
    camera: &mut Camera,
    overlap_cache: &mut OverlapCache,
    preview_cache: &mut PreviewCache,
    tool: Option<Tool>,
    selected: &Selection,
    selected_leg: Option<&LegTarget>,
    whole_wire_drag: bool,
    selected_hierarchy: Option<(crate::hierarchy::Kind, u64)>,
    highlighted: &Selection,
    net: Option<&std::collections::BTreeSet<WireEndpoint>>,
    inspection: &[pcbcraft_engine::board::correspondence::Source],
    counterparts: &[pcbcraft_engine::board::correspondence::Source],
    filters: crate::selection_filters::Filters,
    input_enabled: bool,
    navigation_enabled: bool,
    nav_toggle: &mut crate::nav_mode::NavToggleState,
    nav_mode_enabled: bool,
    navigation: Navigation,
    display: Display,
    auto_heal: bool,
    repeat: bool,
    unit: pcbcraft_chrome::units::Unit,
    draft: &Draft,
    label: &str,
    editing: Option<&crate::inline_text::Target>,
    keymap: &crate::keymap::Keymap,
    library: Option<crate::library_editors::placed::Access<'_>>,
    preview_selection: bool,
    preview_hierarchy: &std::collections::BTreeSet<(crate::hierarchy::Kind, u64)>,
) -> Option<Click> {
    let rect = ui.available_rect_before_wrap();
    // Remember the committed snapshot before previews can shadow `project`, so a transient
    // transformed snapshot never reuses or pollutes the appearance cache.
    let base_project = project;
    let build = variant_preview::variant(project, variant_preview);
    // Keep the canvas from taking keyboard focus away from editor shortcuts.
    let response = ui.allocate_rect(rect, Sense::CLICK | Sense::DRAG);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Pane, true, label));
    let moving = matches!(
        tool,
        Some(
            Tool::Field { .. }
                | Tool::NetLabel { drag: Some(_), .. }
                | Tool::SheetGesture { .. }
                | Tool::Move { .. }
                | Tool::MoveItems { .. }
                | Tool::BoxSelect { .. }
                | Tool::Reshape { .. }
                | Tool::Graphic { draft: crate::sheet_graphics::Draft::Handle { .. }, .. }
                | Tool::BusMove { .. }
        )
    );
    camera.navigate(&response, rect, project, navigation_enabled && !moving, navigation, nav_toggle, nav_mode_enabled && !moving);

    let field_destination = if let Some(Tool::Field { drag, .. }) = &tool {
        ui.input(|i| i.pointer.hover_pos()).and_then(|p| fields::destination(project, camera, rect, drag, p))
    } else {
        None
    };
    let field_preview = if let (Some(Tool::Field { drag, .. }), Some(layouts)) = (&tool, &field_destination) {
        fields::preview(project, &drag.symbol, layouts.clone())
    } else {
        None
    };
    let group_delta = match &tool {
        Some(Tool::MoveItems { origin, pickup, .. }) => {
            let pointer = if *pickup { response.hover_pos().or_else(|| response.interact_pointer_pos()) } else { response.interact_pointer_pos() };
            pointer.map(|pointer| {
                let point = camera.snap(pointer, rect);
                Point { x_nm: point.x_nm - origin.x_nm, y_nm: point.y_nm - origin.y_nm }
            })
        }
        _ => None,
    };
    let reshape_target = match &tool {
        Some(Tool::Reshape { drag, .. }) => {
            ui.input(|input| input.pointer.hover_pos()).and_then(|pointer| drag.destination(project, camera, rect, pointer))
        }
        _ => None,
    };
    // Where a symbol move ends; only a point inside the sheet bounds gets a preview.
    let move_target = match &tool {
        Some(Tool::Move { symbol, offset, nudge, .. }) => response
            .hover_pos()
            .or_else(|| response.interact_pointer_pos())
            .filter(|pointer| rect.contains(*pointer))
            .map(|pointer| (symbol.clone(), nudged(camera.snap(pointer + *offset, rect), *nudge))),
        _ => None,
    };
    let moved = move_target.clone().filter(|(_, point)| valid_position(*point));
    // Building a drag candidate runs the engine's drag validation and optional healing, so reuse it while the snapped inputs are unchanged.
    let group_preview = match (&tool, group_delta, reshape_target) {
        (Some(Tool::Move { symbol, turns, disconnect, .. }), _, _) => moved.as_ref().and_then(|(_, point)| {
            let (id, turns, mirrored) = (symbol.id(), (symbol.turns() + turns) % 4, symbol.is_mirrored());
            let key = wires::PreviewKey::Symbol { id: id.clone(), to: *point, turns, mirrored, disconnect: *disconnect, auto_heal };
            preview_cache.get(project, revision, key, || {
                landing::Candidate::build(project, auto_heal, |healing| {
                    project.transformed_symbol(&id, *point, Some(turns), Some(mirrored), *disconnect, revision, healing)
                })
            })
        }),
        (Some(Tool::MoveItems { items, disconnect, .. }), Some(delta), _) => {
            let key = wires::PreviewKey::Items { items: items.clone(), delta, disconnect: *disconnect, auto_heal };
            preview_cache.get(project, revision, key, || {
                landing::Candidate::build(project, auto_heal, |healing| items.transformed(project, delta, *disconnect, revision, healing))
            })
        }
        (Some(Tool::Reshape { drag, .. }), _, Some(to)) => {
            let key = wires::PreviewKey::Reshape { edit: drag.edit.clone(), to, connection_ends: drag.connection_ends(), auto_heal };
            preview_cache.get(project, revision, key, || drag.preview(project, to, revision, auto_heal).map(landing::Candidate::plain))
        }
        _ => None,
    };
    let hierarchy_preview = if let Some(Tool::Hierarchy { kind, id: Some(id), offset, nudge, .. }) = &tool {
        response.hover_pos().and_then(|p| {
            project
                .moved_hierarchy(
                    &format!("{}-{id}", if *kind == crate::hierarchy::Kind::Sheet { "sheet-symbol" } else { "label" }),
                    nudged(camera.snap(p + *offset, rect), *nudge),
                )
                .ok()
        })
    } else {
        None
    };
    let sheet_preview = if let Some(Tool::SheetGesture { drag, .. }) = &tool {
        ui.input(|i| i.pointer.hover_pos()).and_then(|pointer| drag.preview(project, drag.geometry(project, camera, rect, pointer)))
    } else {
        None
    };
    let label_placement_at = |pointer| {
        use pcbcraft_engine::schematic::WireEndpoint;
        let Some(Tool::NetLabel { label, revision, drag, orient_to_pin, nudge }) = &tool else {
            return None;
        };
        let pointer = pointer + drag.unwrap_or(Vec2::ZERO);
        let ignore = (label.id != 0).then_some(WireEndpoint::NetLabel(label.id));
        let anchor = wires::label_anchor(project, camera, rect, pointer, draft, *revision, ignore);
        // Arrow travel shifts the snapped or anchored position, so each press is exactly one step.
        let at = nudged(anchor.position(project).unwrap_or_else(|| camera.snap(pointer, rect)), *nudge);
        let rotation = match anchor {
            Anchor::Existing(WireEndpoint::Terminal(pin)) if *orient_to_pin => {
                project.terminal_symbol(pin).and_then(|symbol| symbol.pin_outward_rotation(pin.number())).unwrap_or(label.rotation)
            }
            _ => label.rotation,
        };
        Some(crate::net_labels::Placement { at, rotation })
    };
    let label_placement = if matches!(&tool, Some(Tool::NetLabel { .. })) {
        ui.input(|i| i.pointer.hover_pos()).filter(|p| rect.contains(*p)).and_then(label_placement_at)
    } else {
        None
    };
    let graphic_pointer = if matches!(&tool, Some(Tool::Graphic { .. })) {
        ui.input(|i| i.pointer.hover_pos()).filter(|p| rect.contains(*p)).map(|p| camera.snap(p, rect))
    } else {
        None
    };
    let text_pointer = if matches!(&tool, Some(Tool::Text { .. })) {
        ui.input(|i| i.pointer.hover_pos()).filter(|p| rect.contains(*p)).map(|p| camera.snap(p, rect))
    } else {
        None
    };
    let net_label_preview = if let (Some(Tool::NetLabel { label, .. }), Some(pose)) = (&tool, label_placement)
        && label.id != 0
    {
        project.dragged_net_label(label.id, pose.at, pose.rotation, revision, auto_heal).ok()
    } else {
        None
    };
    let project = field_preview
        .as_ref()
        .or(net_label_preview.as_ref())
        .or(sheet_preview.as_ref())
        .or(hierarchy_preview.as_ref())
        .or(group_preview.as_ref().map(|candidate| &candidate.project))
        .unwrap_or(project);
    let painter = ui.painter_at(rect);
    let tokens = Tokens::drawing();
    let wiring = matches!(tool, Some(Tool::Wire { .. }));
    let net = net.filter(|_| !wiring);
    let overlap_index = overlap_cache.get(project, revision, &painter, camera.unit_step());
    let screen = |point| camera.screen(point, rect);
    let unit_step = camera.unit_step();
    let moving_items = matches!(tool, Some(Tool::MoveItems { .. }));
    // Keep wire selection for subsequent commands, but give the active draft the wire accent.
    let selected_leg_ink = selected_leg.filter(|_| !wiring);
    let mut whole_wires = if wiring { Default::default() } else { selected.wires.clone() };
    if let Some(leg) = selected_leg_ink {
        whole_wires.remove(&leg.wire);
    }
    // A transformed snapshot already contains the preview's pin positions and orientation.
    // Overriding them with the captured starting symbol would draw wires to its old rotation.
    let moves_wires = group_preview.is_none();
    let appearances: wires::Appearances = draft.appearances(project, revision, !std::ptr::eq(project, base_project));
    let no_highlight = Default::default();
    let highlighted_wires = if wiring { &no_highlight } else { &highlighted.wires };
    let mut preview_wires = std::collections::BTreeSet::new();
    if display.hatch_unconfirmed_previews {
        if preview_selection || moving_items {
            preview_wires.extend(selected.wires.iter().cloned());
        }
        if let Some(Tool::Reshape { drag, .. }) = &tool {
            preview_wires.insert(drag.wire.clone());
        }
        if !std::ptr::eq(project, base_project) {
            let base_paths: std::collections::BTreeMap<String, Vec<Point>> =
                base_project.wires().iter().map(|w| (w.id(), base_project.wire_path(w))).collect();
            for wire in project.wires() {
                let id = wire.id();
                if base_paths.get(&id).is_none_or(|old| *old != project.wire_path(wire)) {
                    preview_wires.insert(id);
                }
            }
        } else if let Some((moving_sym, _)) = moved.as_ref().filter(|_| moves_wires) {
            let terminals: std::collections::BTreeSet<_> = moving_sym.terminals().into_iter().collect();
            for wire in project.wires() {
                if wire.endpoints().iter().any(|end| matches!(end, WireEndpoint::Terminal(pin) if terminals.contains(pin))) {
                    preview_wires.insert(wire.id());
                }
            }
        }
    }
    let bus_pointer = response.hover_pos().or_else(|| response.interact_pointer_pos()).filter(|p| rect.contains(*p)).map(|p| camera.snap(p, rect));
    let mut preview_nc_symbols = std::collections::BTreeSet::new();
    let mut preview_nc_attachments = std::collections::BTreeSet::new();
    if display.hatch_unconfirmed_previews {
        if let Some((moving_sym, _)) = &moved {
            preview_nc_symbols.insert(moving_sym.id());
        }
        if preview_selection || moving_items {
            preview_nc_symbols.extend(selected.symbols.iter().cloned());
            let selected_wire_ends: std::collections::BTreeSet<_> =
                project.wires().iter().filter(|w| selected.wires.contains(&w.id())).flat_map(|w| w.endpoints()).collect();
            for (target, at, _) in project.wire_end_marks() {
                let selected_end = target.endpoint().is_some_and(|end| selected_wire_ends.contains(&end));
                let attachment = pcbcraft_engine::no_connect::Attachment::WireEnd(target);
                if selected_end || selected.no_connects.contains(&attachment) {
                    preview_nc_attachments.insert((attachment, at.x_nm, at.y_nm));
                }
            }
        }
        if !std::ptr::eq(project, base_project) {
            let base_symbols: std::collections::BTreeMap<_, _> =
                base_project.symbols().iter().map(|s| (s.id(), (s.position, s.turns(), s.is_mirrored()))).collect();
            for symbol in project.symbols() {
                if base_symbols.get(&symbol.id()) != Some(&(symbol.position, symbol.turns(), symbol.is_mirrored())) {
                    preview_nc_symbols.insert(symbol.id());
                }
            }
            let base_marks: std::collections::BTreeMap<_, Vec<Point>> = {
                let mut map: std::collections::BTreeMap<_, Vec<Point>> = std::collections::BTreeMap::new();
                for (target, at) in base_project.no_connect_appearances() {
                    map.entry(target).or_default().push(at);
                }
                map
            };
            for (target, at) in project.no_connect_appearances() {
                if !base_marks.get(&target).is_some_and(|points| points.contains(&at)) {
                    preview_nc_attachments.insert((target, at.x_nm, at.y_nm));
                }
            }
        }
    }
    let sheet = sheet::Sheet { painter: &painter, project, camera, rect, display, appearances: &appearances };
    let overlay = sheet::Overlay {
        tool: tool.as_ref(),
        preview_field: match &tool {
            Some(Tool::Field { drag, .. }) if field_preview.is_some() && display.hatch_unconfirmed_previews => Some(drag),
            _ => None,
        },
        moved: moved.as_ref(),
        moves_wires,
        preview_selection,
        preview_hierarchy,
        preview_wires: &preview_wires,
        preview_nc_symbols: &preview_nc_symbols,
        preview_nc_attachments: &preview_nc_attachments,
        selected,
        highlighted,
        selected_wires: &whole_wires,
        highlighted_wires,
        selected_hierarchy,
        net,
        editing,
        sources,
        build,
        graphic_at: graphic_pointer,
        bus_at: bus_pointer,
        label_at: label_placement,
        text_at: text_pointer,
        pointer: response.hover_pos().filter(|_| filters.sheets),
    };
    sheet.wiring(&overlay);
    if group_preview.is_some()
        && let Some(target) = reshape_target
        && !matches!(target, Anchor::Free(_))
    {
        wires::paint_attachment(&painter, rect, project, camera, target);
    }
    if let Some(leg) = selected_leg_ink {
        let offset = match (&tool, reshape_target) {
            (Some(Tool::Reshape { drag, .. }), Some(Anchor::Free(to))) if group_preview.is_some() => {
                Point { x_nm: to.x_nm - drag.grabbed.x_nm, y_nm: to.y_nm - drag.grabbed.y_nm }
            }
            _ => Point { x_nm: 0, y_nm: 0 },
        };
        wires::paint_selected_leg(
            &painter,
            rect,
            camera,
            leg,
            offset,
            &appearances,
            display.appearance,
            display.hatch_unconfirmed_previews && preview_wires.contains(&leg.wire),
        );
    }
    let grabs_text = input_enabled && filters.symbols && tool.is_none();
    sheet.symbols(&overlay, |bounds| {
        if grabs_text && ui.rect_contains_pointer(bounds) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            painter.rect_stroke(bounds.expand(2.), 2., Stroke::new(1., tokens.accent), egui::StrokeKind::Outside);
        }
    });
    crate::inspection_selection::paint_pins(&painter, camera, rect, project, inspection, counterparts);
    if let Some(net) = net {
        for &end in net {
            if matches!(end, WireEndpoint::Terminal(_) | WireEndpoint::Label(_) | WireEndpoint::SheetPin(_))
                && let Some(at) = project.endpoint_position(end)
                && rect.contains(screen(at))
            {
                painter.circle_stroke(screen(at), 4.0, Stroke::new(1.5, tokens.schematic_highlight));
            }
        }
    }
    overlap_index.paint(ui, response.id, project, camera, rect);
    if let Some(candidate) = &group_preview {
        landing::paint(&painter, rect, camera, candidate);
    }
    sheet.annotations(&overlay, |mark| mark.announce(ui));
    // Handles go over the symbols, so a corner under a symbol's outline can still be grabbed.
    if !whole_wire_drag
        && matches!(tool, None | Some(Tool::Reshape { .. }))
        && let Some(wire) = selected.single_wire()
    {
        wires::paint_handles(&painter, rect, project, camera, wire, display.appearance);
    }

    if input_enabled
        && tool.is_none()
        && !ui.ctx().egui_wants_keyboard_input()
        && let Some(pointer) = response.hover_pos()
        && keymap.consume(ui.ctx(), crate::keymap::VIEW_HIGHLIGHT_NET)
    {
        let endpoint = wires::leg_at(project, camera, rect, pointer, revision, &appearances)
            .and_then(|leg| project.wires().iter().find(|wire| wire.id() == leg.wire))
            .map(|wire| wire.endpoints()[0]);
        return Some(Click::ProbeNet(endpoint));
    }

    // A placement commits on press. Own the rest of that press/release even if one-shot
    // placement already returned to selection mode, so it cannot drag the newly placed part.
    let pressed_placement = response.id.with("placed_on_press");
    if ui.data(|data| data.get_temp::<bool>(pressed_placement).unwrap_or(false)) {
        if !ui.input(|input| input.pointer.primary_down())
            || ui.input(|input| input.events.iter().any(|event| matches!(event, egui::Event::WindowFocused(false))))
        {
            ui.data_mut(|data| data.remove::<bool>(pressed_placement));
        }
        return None;
    }

    if tool_menu::supports(tool.as_ref())
        && (input_enabled || response.context_menu_opened())
        && let Some(popup) = menu::named_context(&response, format!("canvas_menu:{}:schematic_tool", view_id.0), |ui| {
            let anchor = egui::Popup::position_of_id(ui.ctx(), egui::Popup::default_response_id(&response));
            (anchor, tool_menu::active(ui, tool.as_ref(), repeat, keymap))
        })
    {
        let (anchor, action) = popup.inner;
        if let Some(ToolAction::Rotate(turn)) = action
            && let Some(Tool::NetLabel { label, .. }) = &tool
        {
            let rotation = anchor.and_then(label_placement_at).map_or(label.rotation, |pose| pose.rotation);
            return Some(Click::NetLabelRotate(rotation, turn));
        }
        if let (Some(Tool::PlaceSymbol { definition, unit, value, turns, .. }), Some(at)) = (&tool, anchor)
            && let Some(drawing) = definition.unit(unit)
        {
            let at = wires::symbol_position(project, drawing, *turns, camera, rect, at, draft, revision);
            if valid_position(at)
                && let Some(preview) =
                    SymbolPlacement::preview_unit(definition.clone(), unit, *turns, definition.defaults.clone().unwrap_or_default().field_layout)
            {
                paint_unit_template(
                    &painter,
                    &preview,
                    value,
                    screen(at),
                    unit_step,
                    tokens.accent,
                    surface_at(project, at, display.appearance),
                    pcbcraft_chrome::preview_style::PreviewState::commit(display.hatch_unconfirmed_previews),
                );
                overlap_index.preview(ui, camera, rect, drawing, *turns, false, at);
            }
        }
        if let Some(Tool::Wire { start, .. }) = tool {
            wires::preview(
                &painter,
                rect,
                project,
                camera,
                start,
                draft,
                anchor,
                auto_heal,
                revision,
                display.appearance,
                display.hatch_unconfirmed_previews,
            );
            if matches!(action, Some(ToolAction::Cancel)) {
                return Some(Click::CancelWire);
            }
        }
        return action.map(|action| Click::ToolAction(action, ui.ctx().clone()));
    }

    // A part dragged from the browser previews under the pointer and places where it's released.
    // hover_pos is absent while another widget owns the drag. Read the pointer directly and
    // transform it into this canvas layer, matching the coordinates used by camera snapping.
    let drag_pointer = ui
        .input(|i| i.pointer.hover_pos())
        .map(|pointer| ui.ctx().layer_transform_from_global(response.layer_id).map_or(pointer, |from_global| from_global * pointer));
    if tool.is_none()
        && filters.pins
        && response.drag_started_by(egui::PointerButton::Primary)
        && let Some(origin) = ui.input(|input| input.pointer.press_origin())
        && crate::no_connect::pin_at(project, camera, rect, origin, selected).is_some()
    {
        return None;
    }
    if input_enabled
        && let Some(drag) = response.dnd_hover_payload::<PartDrag>()
        && let Some(pointer) = drag_pointer
    {
        let point = wires::symbol_position(project, drag.placement.definition.default_unit(), 0, camera, rect, pointer, draft, revision);
        if valid_position(point) {
            let defaults = drag.placement.definition.defaults.clone().unwrap_or_default();
            let preview = SymbolPlacement::preview(drag.placement.definition.clone(), 0, defaults.field_layout);
            paint_unit_template(
                &painter,
                &preview,
                &drag.placement.value,
                screen(point),
                unit_step,
                tokens.accent,
                surface_at(project, point, display.appearance),
                pcbcraft_chrome::preview_style::PreviewState::commit(display.hatch_unconfirmed_previews),
            );
            landing::paint_placement(&painter, rect, camera, project, &preview, point);
            overlap_index.preview(ui, camera, rect, drag.placement.definition.default_unit(), 0, false, point);
        }
    }
    if let Some(drag) = response.dnd_release_payload::<PartDrag>()
        && let Some(pointer) = drag_pointer
    {
        let point = wires::symbol_position(project, drag.placement.definition.default_unit(), 0, camera, rect, pointer, draft, revision);
        return (input_enabled && valid_position(point)).then(|| Click::Drop(PartDrag::clone(&drag), point));
    }

    // A sheet, hierarchical label or sheet pin picked alone joins a Shift or Ctrl click or box
    // as an ordinary selected item.
    let joined = match selected_hierarchy {
        Some((kind, id)) if kind.allowed(filters) && selected.is_empty() => std::borrow::Cow::Owned(match kind {
            crate::hierarchy::Kind::Sheet => Selection::one_sheet(id),
            crate::hierarchy::Kind::Label => Selection::one_hierarchical_label(id),
            crate::hierarchy::Kind::SheetPin => Selection::one_sheet_pin(id),
        }),
        _ => std::borrow::Cow::Borrowed(selected),
    };
    // Enter places the item that follows the pointer, as a click there does. Off the canvas it
    // does nothing: finishing without a position would cancel the move.
    let place = draft.finish_requested && response.contains_pointer() && tool.as_ref().is_some_and(Tool::places_on_click);
    if let Some(click) = crate::net_labels::input(
        ui,
        &response,
        view_id,
        rect,
        camera,
        project,
        tool.as_ref(),
        input_enabled,
        &joined,
        label_placement,
        filters,
        keymap,
        place,
    ) {
        return click;
    }
    if let Some(click) = crate::sheet_text::input(
        ui,
        &response,
        view_id,
        rect,
        camera,
        project,
        tool.as_ref(),
        input_enabled,
        &joined,
        text_pointer,
        filters,
        keymap,
        place,
    ) {
        return click;
    }
    if let Some(click) = crate::hierarchy::input(
        ui,
        &response,
        view_id,
        project,
        camera,
        rect,
        tool.as_ref(),
        input_enabled,
        selected_hierarchy,
        selected,
        filters,
        keymap,
        place,
    ) {
        return click;
    }
    // Only a right-click needs the drawing under the pointer, resolved with every object's
    // precedence so a symbol or wire over a drawing keeps its own menu.
    let picked_graphic = response
        .secondary_clicked()
        .then(|| response.interact_pointer_pos())
        .flatten()
        .and_then(|p| selection::at(ui, project, camera, rect, p, filters, &appearances).single_graphic())
        .and_then(|id| project.graphics().iter().find(|graphic| graphic.id == id));
    // A drawing's handle yields to a symbol body, field, pin or wire at the press origin, so a
    // handle lying over a symbol never turns that symbol's drag into a reshape.
    let handle_obstructed = response.drag_started_by(egui::PointerButton::Primary)
        && ui.input(|i| i.pointer.press_origin()).is_some_and(|origin| {
            let over = selection::at(ui, project, camera, rect, origin, filters, &appearances);
            (!over.is_empty() && over.single_graphic().is_none())
                || (filters.symbols && fields::at(ui, project, camera, rect, origin, sources).is_some())
                || (filters.pins && crate::no_connect::pin_at(project, camera, rect, origin, selected).is_some())
        });
    if let Some(click) = crate::sheet_graphics::input(
        ui,
        &response,
        view_id,
        rect,
        camera,
        project,
        tool.as_ref(),
        input_enabled,
        &joined,
        graphic_pointer,
        picked_graphic,
        handle_obstructed,
        filters,
    ) {
        return click;
    }
    // Wires, pins, labels, notes, symbols and symbol fields under the pointer keep their own
    // clicks and drags.
    let occupied = |p: Pos2| {
        !selection::at(ui, project, camera, rect, p, filters, &appearances).is_empty()
            || wires::node_at(project, camera, rect, p, draft, revision).is_some()
            || (filters.symbols && fields::at(ui, project, camera, rect, p, sources).is_some())
    };
    if let Some(click) =
        crate::bus::input(ui, &response, rect, camera, project, tool.as_ref(), input_enabled, filters.wires, bus_pointer, &joined, occupied)
    {
        return click;
    }
    // Inspection cannot turn a press on a pin into a drag of its owning definition.
    if input_enabled
        && tool.is_none()
        && filters.pins
        && response.drag_started_by(egui::PointerButton::Primary)
        && ui
            .input(|input| input.pointer.press_origin())
            .is_some_and(|pointer| crate::no_connect::pin_at(project, camera, rect, pointer, selected).is_some())
    {
        return None;
    }
    // Handle active rectangles before context menus: a secondary drag consumes its release.
    let lost_focus = ui.input(|i| i.events.iter().any(|event| matches!(event, egui::Event::WindowFocused(false))));
    if matches!(tool, Some(Tool::Field { .. })) {
        if lost_focus || response.secondary_clicked() {
            return Some(Click::FinishField(None));
        }
        if ui.input(|i| i.pointer.button_released(egui::PointerButton::Primary)) {
            return Some(Click::FinishField(field_destination.filter(|_| input_enabled && response.contains_pointer())));
        }
        return None;
    }
    if let Some(Tool::BoxSelect { drag, .. }) = &tool {
        if lost_focus {
            return Some(Click::SelectItems(drag.base.clone()));
        }
        // A box that started here clamps to the canvas and commits even when released over a floating panel.
        let release = pointer_release(&response, drag.button);
        let pointer = release.or_else(|| response.interact_pointer_pos()).or_else(|| ui.input(|i| i.pointer.interact_pos()));
        if let Some(pointer) = pointer {
            let pointer = rect.clamp(pointer);
            let hits = selection::boxed(ui, project, camera, rect, drag.start, pointer, filters);
            pcbcraft_chrome::selection::marquee(&painter, Rect::from_two_pos(drag.start, pointer), pointer.x < drag.start.x, hits.len());
            if release.is_some() {
                let click = Click::SelectItems(if input_enabled { drag.base.combine(&hits, drag.add, drag.toggle) } else { drag.base.clone() });
                if input_enabled && hits.is_empty() {
                    let excluded = selection::excluded_in_box(ui, project, camera, rect, drag.start, pointer);
                    if !excluded.is_empty() {
                        return Some(Click::Excluded(Box::new(click), excluded));
                    }
                }
                return Some(click);
            }
        }
        return None;
    }
    if let Some(Tool::Reshape { drag, .. }) = &tool {
        if lost_focus || response.secondary_clicked() {
            return Some(Click::FinishReshape(None));
        }
        if if drag.pickup {
            response.clicked_by(egui::PointerButton::Primary) || place
        } else {
            ui.input(|i| i.pointer.button_released(egui::PointerButton::Primary))
        } {
            return Some(Click::FinishReshape(reshape_target.filter(|_| input_enabled && response.contains_pointer() && group_preview.is_some())));
        }
        return None;
    }
    if let Some(Tool::MoveItems { pickup, .. }) = &tool {
        if lost_focus || response.secondary_clicked() {
            return Some(Click::FinishItems(None));
        }
        if if *pickup {
            response.clicked_by(egui::PointerButton::Primary) || place
        } else {
            ui.input(|i| i.pointer.button_released(egui::PointerButton::Primary))
        } {
            // Without a preview the engine refuses this move. It is sent all the same, so the
            // command reports the reason instead of the pickup ending in silence.
            return Some(Click::FinishItems(group_delta.filter(|_| input_enabled && response.contains_pointer())));
        }
        return None;
    }
    // Dragging a wire-end mark stretches its attached routes through the existing junction
    // edit. A pin mark stays with its symbol; drawing tools retain their own input priority.
    if input_enabled
        && !lost_focus
        && tool.is_none()
        && filters.no_connects
        && selected.len() <= 1
        && !ui.input(|i| i.modifiers.shift || i.modifiers.ctrl || i.modifiers.command)
        && response.drag_started_by(egui::PointerButton::Primary)
        && let Some(origin) = ui.input(|i| i.pointer.press_origin())
        && let Some(pcbcraft_engine::no_connect::Attachment::WireEnd(marker)) = crate::no_connect::marker_at(project, camera, rect, origin)
        && let Some(drag) = wires::marker_drag(project, marker, camera.snap(origin, rect))
    {
        return Some(Click::GrabReshape(drag));
    }
    // Endpoint and corner handles use their own hit area before the narrow stroke picker.
    // A ready wire tool allows a deliberate handle drag; a plain click still starts a wire.
    if input_enabled
        && !lost_focus
        && matches!(tool, None | Some(Tool::Wire { start: None, .. }))
        && selected.len() <= 1
        && !(filters.no_connects
            && ui.input(|i| i.pointer.press_origin()).is_some_and(|p| crate::no_connect::marker_at(project, camera, rect, p).is_some()))
        && !whole_wire_drag
        && filters.wires
        && !ui.input(|i| i.modifiers.shift || i.modifiers.ctrl || i.modifiers.command)
        && response.drag_started_by(egui::PointerButton::Primary)
        && let Some(origin) = ui.input(|i| i.pointer.press_origin())
        && (!filters.symbols || fields::at(ui, project, camera, rect, origin, sources).is_none())
    {
        let selected_drag =
            selected.single_wire().and_then(|wire| wires::reshape_at(project, camera, rect, wire, origin, camera.snap(origin, rect), &appearances));
        let drag = match selected_drag {
            Some(drag) => Some(drag),
            None => wires::handle_at(project, camera, rect, origin, camera.snap(origin, rect)).ok()?,
        };
        if let Some(drag) = drag {
            return Some(Click::GrabReshape(drag));
        }
    }
    let right_drag = response.drag_started_by(egui::PointerButton::Secondary) && !navigation.right_drag_pan;
    if input_enabled
        && !lost_focus
        && tool.is_none()
        && egui::DragAndDrop::payload::<PartDrag>(ui.ctx()).is_none()
        && let Some(origin) = ui.input(|i| i.pointer.press_origin())
        && (response.drag_started_by(egui::PointerButton::Primary) || right_drag)
    {
        let right = right_drag;
        let modifiers = ui.input(|i| i.modifiers);
        if !right
            && !modifiers.shift
            && !modifiers.ctrl
            && !modifiers.command
            && filters.symbols
            && let Some(field) = fields::at(ui, project, camera, rect, origin, sources)
        {
            return Some(Click::GrabField(field));
        }
        // A plain drag on the one selected wire reshapes it instead of moving it whole.
        if !right
            && !whole_wire_drag
            && !modifiers.shift
            && !modifiers.ctrl
            && !modifiers.command
            && let Some(wire) = selected.single_wire()
            && let Some(drag) = wires::reshape_at(project, camera, rect, wire, origin, camera.snap(origin, rect), &appearances)
        {
            return Some(Click::GrabReshape(drag));
        }
        let hit = selection::at(ui, project, camera, rect, origin, filters, &appearances);
        // Hierarchy input already took a drag it moves; one it left on a lone label or pin
        // outside the group, such as at a label's wire anchor, still starts a box, also when it is
        // the whole selection.
        let loose_hierarchy =
            (hit.single_hierarchical_label().is_some() || hit.single_sheet_pin().is_some()) && (selected.len() <= 1 || !hit.is_subset(selected));
        if right || hit.is_empty() || loose_hierarchy || modifiers.shift || modifiers.ctrl || modifiers.command {
            return Some(Click::StartBox(BoxDrag {
                start: origin,
                base: joined.clone().into_owned(),
                add: modifiers.shift,
                toggle: modifiers.ctrl || modifiers.command,
                button: if right { egui::PointerButton::Secondary } else { egui::PointerButton::Primary },
            }));
        }
        if !hit.no_connects.is_empty() && selected.symbols.is_empty() && selected.wires.is_empty() && selected.net_labels.is_empty() {
            return Some(Click::SelectItems(selected.combine(&hit, false, false)));
        }
        if hit.is_subset(selected) && (selected.len() > 1 || whole_wire_drag) {
            return Some(Click::MoveItems { items: selected.clone(), origin: camera.snap(origin, rect), pickup: false, disconnect: false });
        }
        if let Some(wire) = hit.single_wire()
            && let Some(drag) = wires::reshape_at(project, camera, rect, wire, origin, camera.snap(origin, rect), &appearances)
        {
            return Some(Click::GrabReshape(drag));
        }
        // A drawing carries no connections, so a drag moves it alone.
        if hit.single_graphic().is_some() {
            return Some(Click::MoveItems { items: hit, origin: camera.snap(origin, rect), pickup: false, disconnect: false });
        }
        return grab_symbol(project, camera, rect, origin, false, selected);
    }

    if tool.is_none() && (input_enabled || response.context_menu_opened()) {
        // A right-click names its symbol this frame; afterwards the menu follows the selection.
        let routed = input_enabled.then(|| crate::editor_workspace::routed_secondary(ui, rect)).flatten();
        let pressed = routed.or_else(|| response.secondary_clicked().then(|| response.interact_pointer_pos()).flatten());
        let choices_key = response.id.with("symbol_choices");
        if let Some(pointer) = pressed {
            let hits = if filters.symbols {
                symbols_at(project, camera, rect, pointer)
                    .into_iter()
                    .map(|(symbol, _)| (symbol.id(), format!("Select {}", symbol.display_reference(&project.reference(symbol)))))
                    .collect()
            } else {
                Vec::new()
            };
            ui.data_mut(|data| data.insert_temp(choices_key, Arc::new(SymbolChoices { target: project.sheet_target(), revision, entries: hits })));
        } else if !response.context_menu_opened() {
            ui.data_mut(|data| data.remove::<Arc<SymbolChoices>>(choices_key));
        }
        let captured_choices = ui
            .data(|data| data.get_temp::<Arc<SymbolChoices>>(choices_key))
            .filter(|choices| choices.target == project.sheet_target() && choices.revision == revision && filters.symbols);
        let choices = captured_choices.as_ref().map_or(&[][..], |choices| choices.entries.as_slice());
        let pin_key = response.id.with("no_connect_pin");
        if let Some(pointer) = pressed {
            let pin = crate::no_connect::target_at(project, camera, rect, pointer, selected).filter(|pick| {
                if project.has_no_connect_attachment(&pick.target) {
                    return filters.no_connects;
                }
                match pick.target {
                    pcbcraft_engine::no_connect::Attachment::Pin(_) => filters.symbols,
                    pcbcraft_engine::no_connect::Attachment::WireEnd(_) => filters.wires,
                }
            });
            ui.data_mut(|data| {
                data.remove::<(pcbcraft_engine::SheetTarget, u64, pcbcraft_engine::no_connect::Attachment, bool)>(pin_key);
                if let Some(pick) = pin {
                    let marked = project.has_no_connect_attachment(&pick.target);
                    data.insert_temp(pin_key, (project.sheet_target(), revision, pick.target, marked));
                }
            });
        }
        let pin = ui
            .data(|data| data.get_temp::<(pcbcraft_engine::SheetTarget, u64, pcbcraft_engine::no_connect::Attachment, bool)>(pin_key))
            .filter(|(sheet, captured_revision, target, marked)| {
                *sheet == project.sheet_target()
                    && *captured_revision == revision
                    && if *marked {
                        filters.no_connects
                    } else {
                        match target {
                            pcbcraft_engine::no_connect::Attachment::Pin(_) => filters.symbols,
                            pcbcraft_engine::no_connect::Attachment::WireEnd(_) => filters.wires,
                        }
                    }
            });
        // Use ordinary selection precedence here too: a wire must not become a symbol menu
        // just because its visible stroke crosses a generous body-selection box.
        let picked = pressed.map(|pointer| selection::at(ui, project, camera, rect, pointer, filters, &appearances));
        let wire_picked = picked.as_ref().is_some_and(|hit| hit.single_wire().is_some());
        let mut target = match pressed {
            Some(_) => picked.as_ref().and_then(Selection::single_symbol).map(str::to_owned),
            None => selected.single_symbol().filter(|_| filters.symbols).map(str::to_owned),
        };
        if !wire_picked && let Some(current) = selected.single_symbol().filter(|current| choices.iter().any(|(id, _)| id == current)) {
            target = Some(current.to_owned());
        }
        // A selected bus or entry under the pointer opens the group menu too; ordinary selection
        // picking never returns them, so check the bus pick only where nothing else is hit.
        let mut group = selected.len() > 1
            && (pressed.is_none()
                || pressed.is_some_and(|p| {
                    let hit = selection::at(ui, project, camera, rect, p, filters, &appearances);
                    if hit.is_empty() {
                        filters.wires && crate::bus::at(project, camera, rect, p).is_some_and(|item| item.is_selected(selected))
                    } else {
                        hit.is_subset(selected)
                    }
                }));
        // Capture the menu's hit once. An empty-space menu must not turn into the selected
        // symbol's menu on the next frame, or clear that selection just to keep its rows stable.
        let context_target = response.id.with("context_target");
        if pressed.is_some() {
            ui.data_mut(|data| data.insert_temp(context_target, (target.clone(), group)));
        } else if response.context_menu_opened()
            && let Some(captured) = ui.data(|data| data.get_temp::<(Option<String>, bool)>(context_target))
        {
            (target, group) = captured;
        }
        // A wire's menu keeps the leg it was opened on until it closes.
        let leg_id = response.id.with("wire_menu_leg");
        let origin_id = response.id.with("wire_menu_origin");
        if let Some(pointer) = pressed {
            ui.data_mut(|data| data.insert_temp(origin_id, pointer));
            let leg = (filters.wires && target.is_none() && !group)
                .then(|| wires::leg_at(project, camera, rect, pointer, revision, &appearances))
                .flatten();
            ui.data_mut(|data| match leg {
                Some(leg) => {
                    data.insert_temp(leg_id, leg);
                }
                None => data.remove::<wires::LegTarget>(leg_id),
            });
        }
        let leg = ui.data(|data| data.get_temp::<wires::LegTarget>(leg_id)).filter(|_| filters.wires && target.is_none() && !group);
        // Two selected wires keep the crossing their group menu was opened at until it closes.
        let join_id = response.id.with("join_menu_target");
        if let Some(pointer) = pressed {
            let join = group.then(|| wires::JoinTarget::at(project, camera, rect, pointer, selected, revision)).flatten();
            ui.data_mut(|data| match join {
                Some(join) => {
                    data.insert_temp(join_id, join);
                }
                None => data.remove::<wires::JoinTarget>(join_id),
            });
        }
        let join = ui.data(|data| data.get_temp::<wires::JoinTarget>(join_id)).filter(|_| group);
        let grab = leg.as_ref().filter(|leg| leg.revision == revision).and_then(|leg| {
            let pointer = ui.data(|data| data.get_temp::<Pos2>(origin_id))?;
            let mut drag = wires::reshape_at(project, camera, rect, &leg.wire, pointer, camera.snap(pointer, rect), &appearances)?;
            drag.pickup = true;
            Some(drag)
        });
        let scope = match (&target, &leg) {
            (Some(symbol), _) if !group => format!("canvas_menu:{}:schematic:symbol:{symbol}", view_id.0),
            (_, Some(leg)) => format!("canvas_menu:{}:schematic:wire:{}:{}", view_id.0, leg.wire, leg.leg),
            _ => format!("canvas_menu:{}:schematic", view_id.0),
        };
        let picked = menu::named_context_with_click(&response, scope.clone(), routed, |ui| {
            if let Some((_, _, target, marked)) = &pin {
                let no_connect_key = keymap.display_or_empty(crate::keymap::SCHEMATIC_NO_CONNECT);
                let row = if *marked {
                    MenuItem::new("Delete").tool_icon(ToolIcon::Delete).shortcut("Del").danger()
                } else {
                    MenuItem::new("Mark no connect").tool_icon(ToolIcon::NoConnect).shortcut(no_connect_key.as_str())
                };
                if (!marked || !group) && row.show(ui) {
                    return Some(Click::NoConnect(target.clone(), !marked));
                }
                if *marked && !group {
                    return None;
                }
                menu::separator(ui);
            }
            if target.is_some() && choices.len() > 1 {
                if let Some(chosen) = MenuItem::new("Select symbol")
                    .tool_icon(ToolIcon::Select)
                    .submenu(ui, |ui| {
                        let tokens = Tokens::get();
                        let height = tokens.control_height + tokens.space_2;
                        egui::ScrollArea::vertical()
                            .max_height(height * 8.)
                            .show_rows(ui, height, choices.len(), |ui, range| {
                                choices[range].iter().find_map(|(id, label)| {
                                    MenuItem::new(label)
                                        .named(&format!("{scope}:select_symbol:{id}"))
                                        .choice(selected.single_symbol() == Some(id.as_str()))
                                        .show(ui)
                                        .then(|| Click::Select(Some(id.clone())))
                                })
                            })
                            .inner
                    })
                    .and_then(|shown| shown.inner)
                {
                    return Some(chosen);
                }
                menu::separator(ui);
            }
            if let Some(action) = tool_menu::clipboard(ui, !selected.is_empty() || selected_hierarchy.is_some(), keymap) {
                return Some(Click::ToolAction(action, ui.ctx().clone()));
            }
            menu::separator(ui);
            if let Some(action) = tool_menu::split(
                ui,
                !selected.symbols.is_empty() || !selected.net_labels.is_empty(),
                !selected.is_empty() || selected_hierarchy.is_some(),
            ) {
                return Some(Click::ToolAction(action, ui.ctx().clone()));
            }
            menu::separator(ui);
            if group {
                // Two or more selected symbols add the Modify menu's align choices here.
                if let Some(action) = tool_menu::align(ui, selected.symbols.len()) {
                    return Some(Click::ToolAction(action, ui.ctx().clone()));
                }
                if let Some(join) = join.clone()
                    && let Some(click) = join_row(ui, &painter, rect, camera, join)
                {
                    return Some(click);
                }
                if library.is_some() && !selected.symbols.is_empty() {
                    crate::library_editors::placed::menu_row(ui, pcbcraft_engine::authoring::Kind::Symbol, Some("Select one symbol first."));
                    let mut definitions =
                        project.symbols().iter().filter(|symbol| selected.symbols.contains(&symbol.id())).map(|symbol| &symbol.definition);
                    let shared = definitions.next().is_some_and(|first| definitions.all(|definition| definition == first));
                    let refusal = (!shared).then_some("Select symbols that share one symbol.");
                    if crate::library_editors::placed::project_menu_row(ui, refusal) {
                        return Some(Click::EditSymbolInProject(selected.symbols.iter().cloned().collect()));
                    }
                }
                return MenuItem::new("Delete selected items")
                    .tool_icon(ToolIcon::Delete)
                    .shortcut("Del")
                    .danger()
                    .show(ui)
                    .then_some(Click::DeleteItems);
            }
            if let Some(leg) = leg.clone() {
                return wire_menu(ui, &painter, rect, camera, leg, grab, keymap);
            }
            let Some(id) = target.clone() else {
                return tool_menu::idle(ui, camera.snap_nm(), unit, keymap).map(|action| Click::ToolAction(action, ui.ctx().clone()));
            };
            let grab_key = keymap.display_or_empty(crate::keymap::SCHEMATIC_GRAB);
            let move_key = keymap.display_or_empty(crate::keymap::SCHEMATIC_MOVE);
            let rotate_key = keymap.display_or_empty(crate::keymap::SCHEMATIC_ROTATE);
            let rotate_cw_key = keymap.display_or_empty(crate::keymap::SCHEMATIC_ROTATE_CW);
            let mirror_x_key = keymap.display_or_empty(crate::keymap::SCHEMATIC_MIRROR_X);
            let mirror_y_key = keymap.display_or_empty(crate::keymap::SCHEMATIC_MIRROR_Y);
            let edit_key = keymap.display_or_empty(crate::keymap::SCHEMATIC_EDIT);
            let rows = [
                ("Grab (keep connected)", ToolIcon::Move, grab_key.as_str(), SymbolAction::Grab),
                ("Disconnect and Move", ToolIcon::Move, move_key.as_str(), SymbolAction::DisconnectMove),
                ("Rotate", ToolIcon::Rotate, rotate_key.as_str(), SymbolAction::Rotate(QuarterTurn::Counterclockwise)),
                ("Rotate Clockwise", ToolIcon::Rotate, rotate_cw_key.as_str(), SymbolAction::Rotate(QuarterTurn::Clockwise)),
                (
                    "Mirror Horizontally",
                    ToolIcon::Mirror,
                    mirror_x_key.as_str(),
                    SymbolAction::Mirror(pcbcraft_engine::schematic::MirrorAxis::Horizontal),
                ),
                (
                    "Mirror Vertically",
                    ToolIcon::MirrorVertical,
                    mirror_y_key.as_str(),
                    SymbolAction::Mirror(pcbcraft_engine::schematic::MirrorAxis::Vertical),
                ),
                ("Edit Fields…", ToolIcon::Settings, edit_key.as_str(), SymbolAction::EditFields),
                ("Assign Footprint…", ToolIcon::Footprint, "", SymbolAction::AssignFootprint),
                ("Label Pins…", ToolIcon::NetLabel, "", SymbolAction::LabelPins),
                ("Swap Unit…", ToolIcon::Symbol, "", SymbolAction::SwapUnit),
                ("Delete", ToolIcon::Delete, "Del", SymbolAction::Delete),
            ];
            rows.into_iter().find_map(|(label, icon, key, action)| {
                // Only a unit with an equivalent placed unit can be swapped.
                if action == SymbolAction::SwapUnit && project.swappable_units(&id).is_empty() {
                    return None;
                }
                if action == SymbolAction::Delete
                    && let Some(library) = library
                {
                    let refusal = library.symbol(project, &id).err();
                    if crate::library_editors::placed::menu_row(ui, pcbcraft_engine::authoring::Kind::Symbol, refusal.as_deref()) {
                        return Some(Click::EditLibrarySymbol(id.clone(), ui.ctx().clone()));
                    }
                    if crate::library_editors::placed::project_menu_row(ui, None) {
                        return Some(Click::EditSymbolInProject(vec![id.clone()]));
                    }
                }
                let row = MenuItem::new(label)
                    .tool_icon(icon)
                    .shortcut(key)
                    .enabled(action != SymbolAction::AssignFootprint || project.board_target().is_some());
                if action == SymbolAction::Delete { row.danger() } else { row }.show(ui).then(|| Click::Edit(action, id.clone()))
            })
        });
        if let Some(click) = picked.and_then(|shown| shown.inner) {
            return Some(click);
        }
        if pressed.is_some() && !group {
            if let Some((_, _, target, true)) = &pin {
                return Some(Click::SelectItems(Selection::one_no_connect(target.clone())));
            }
            if let Some(leg) = leg.filter(|_| target.is_none()) {
                return Some(Click::SelectLeg(leg));
            }
            if target.is_some() {
                return Some(Click::Select(target));
            }
        }
    }

    let symbol_move = matches!(tool, Some(Tool::Move { .. }));
    let pickup = matches!(tool, Some(Tool::Move { pickup: true, .. }));
    if symbol_move && (lost_focus || response.secondary_clicked()) {
        return Some(Click::FinishMove(None));
    }
    if (pickup && (response.clicked_by(egui::PointerButton::Primary) || place))
        || (symbol_move && !pickup && response.drag_stopped_by(egui::PointerButton::Primary))
    {
        // Without a preview the engine refuses this move. It is sent all the same, so the
        // command reports the reason instead of the symbol jumping back in silence.
        return Some(Click::FinishMove(move_target.map(|(_, point)| point).filter(|_| input_enabled && response.contains_pointer())));
    }

    if matches!(tool, Some(Tool::NoConnect { .. })) && lost_focus {
        return Some(Click::CancelNoConnect);
    }
    if !input_enabled || (response.dragged() && !matches!(tool, Some(Tool::PlaceSymbol { .. }))) {
        return None;
    }

    if !ui.ctx().egui_wants_keyboard_input()
        && response.contains_pointer()
        && tool.is_none()
        && keymap.consume(ui.ctx(), crate::keymap::SCHEMATIC_NO_CONNECT)
    {
        let target =
            response.hover_pos().and_then(|pointer| crate::no_connect::target_at(project, camera, rect, pointer, selected)).map(|pick| pick.target);
        return Some(target.map_or(Click::BeginNoConnect, |target| Click::NoConnect(target, true)));
    }
    if matches!(tool, Some(Tool::NoConnect { .. })) {
        if response.secondary_clicked() {
            return Some(Click::CancelNoConnect);
        }
        // Accessible marker labels may own hover without taking canvas editing input.
        // Keep the tool cursor over those labels while respecting panels on higher layers.
        let target = ui
            .input(|input| input.pointer.hover_pos())
            .filter(|_| ui.rect_contains_pointer(rect))
            .and_then(|pointer| crate::no_connect::preview(&painter, project, camera, rect, pointer, selected, display.hatch_unconfirmed_previews));
        return response.clicked().then(|| target.map_or(Click::InvalidNoConnect, |target| Click::NoConnect(target, true)));
    }
    // The Draw wire shortcut armed the tool from idle this frame: over a spot where a plain click
    // would start a wire, start it there instead so the next click places the first corner. With
    // the Wire tool already active, `wires::pick` handles W as a click instead.
    if matches!(tool, Some(Tool::Wire { start: None, .. }))
        && draft.click_requested == Some(KeyClick::Idle)
        && response.contains_pointer()
        && !ui.ctx().egui_wants_keyboard_input()
        && !ui.input(|input| input.modifiers.shift || input.modifiers.ctrl || input.modifiers.command)
        && let Some(pointer) = response.hover_pos()
        && let Some((anchor, _)) = click_wire_start(ui, project, camera, rect, pointer, filters, sources, draft, revision, selected, &appearances)
    {
        return Some(Click::StartWire(anchor));
    }
    if tool.is_none()
        && response.hovered()
        && !ui.ctx().egui_wants_keyboard_input()
        && !ui.input(|input| input.modifiers.shift || input.modifiers.ctrl || input.modifiers.command)
        && let Some(pointer) = response.hover_pos()
        && let Some((_, point)) = click_wire_start(ui, project, camera, rect, pointer, filters, sources, draft, revision, selected, &appearances)
    {
        ui.ctx().set_cursor_icon(egui::CursorIcon::None);
        pcbcraft_chrome::cursor::wire(&painter, pointer, screen(point), true);
    }
    if matches!(tool, None | Some(Tool::Wire { start: None, .. }))
        && response.contains_pointer()
        && !ui.ctx().egui_wants_keyboard_input()
        && keymap.consume(ui.ctx(), crate::keymap::SCHEMATIC_GRAB)
        && let Some(pointer) = response.hover_pos()
    {
        // A lone sheet, net label, hierarchical label or sheet pin from the selection moves
        // through the same group command.
        if selected.len() > 1
            || !selected.sheets.is_empty()
            || !selected.net_labels.is_empty()
            || !selected.hierarchical_labels.is_empty()
            || !selected.sheet_pins.is_empty()
            || grabs_alone(selected, filters)
        {
            return Some(Click::MoveItems { items: selected.clone(), origin: camera.snap(pointer, rect), pickup: true, disconnect: false });
        }
        if filters.symbols && fields::at(ui, project, camera, rect, pointer, sources).is_some() {
            return None;
        }
        if filters.wires {
            let selected_drag = selected
                .single_wire()
                .and_then(|wire| wires::reshape_at(project, camera, rect, wire, pointer, camera.snap(pointer, rect), &appearances));
            let mut drag = match selected_drag {
                Some(drag) => Some(drag),
                None => wires::handle_at(project, camera, rect, pointer, camera.snap(pointer, rect)).ok()?,
            }
            .or_else(|| {
                let hit = selection::at(ui, project, camera, rect, pointer, filters, &appearances);
                wires::reshape_at(project, camera, rect, hit.single_wire()?, pointer, camera.snap(pointer, rect), &appearances)
            });
            if let Some(drag) = &mut drag {
                drag.pickup = true;
            }
            if let Some(drag) = drag {
                return Some(Click::GrabReshape(drag));
            }
        }
        if filters.symbols && fields::at(ui, project, camera, rect, pointer, sources).is_none() {
            // Off every symbol, the selected one comes to the pointer, as M brings it.
            return grab_symbol(project, camera, rect, pointer, true, selected).or_else(|| {
                let symbol = project.symbols().iter().find(|symbol| selected.single_symbol() == Some(symbol.id().as_str()))?;
                Some(Click::Grab(symbol.clone(), Vec2::ZERO, true))
            });
        }
    }
    if tool.is_none()
        && filters.pins
        && response.clicked_by(egui::PointerButton::Primary)
        && let Some(pointer) = response.interact_pointer_pos()
        && !(filters.no_connects && crate::no_connect::marker_at(project, camera, rect, pointer).is_some())
        && let Some(pin) = crate::no_connect::pin_at(project, camera, rect, pointer, selected)
    {
        return Some(Click::InspectPin(pin, ui.input(|input| input.modifiers)));
    }
    // Field editing and body properties precede click-to-wire for enabled symbols.
    // Explicit placement/wiring tools retain their own double click.
    if tool.is_none()
        && response.double_clicked_by(egui::PointerButton::Primary)
        && filters.symbols
        && !ui.input(|i| i.modifiers.shift || i.modifiers.ctrl || i.modifiers.command)
    {
        let pointer = response.interact_pointer_pos()?;
        if let Some(field) = fields::at(ui, project, camera, rect, pointer, sources) {
            return Some(Click::EditField(field));
        }
        if (!filters.wires || wires::at(project, camera, rect, pointer, &appearances).is_none())
            && let Some((symbol, _)) = symbol_at(project, camera, rect, pointer)
        {
            return Some(Click::Edit(SymbolAction::EditFields, symbol.id()));
        }
    }
    if tool.is_none() && response.clicked_by(egui::PointerButton::Primary) {
        let pointer = response.interact_pointer_pos()?;
        let choose = |items| {
            if ui.input(|input| input.modifiers.shift || input.modifiers.ctrl || input.modifiers.command) {
                Click::SelectWithInspection(items)
            } else {
                Click::SelectItems(items)
            }
        };
        if let Some(target) = filters.no_connects.then(|| crate::no_connect::marker_at(project, camera, rect, pointer)).flatten() {
            let modifiers = ui.input(|i| i.modifiers);
            return Some(choose(joined.combine(&Selection::one_no_connect(target), modifiers.shift, modifiers.ctrl || modifiers.command)));
        }
        if filters.symbols
            && let Some(field) = fields::at(ui, project, camera, rect, pointer, sources)
        {
            let modifiers = ui.input(|i| i.modifiers);
            return Some(choose(joined.combine(&Selection::one_symbol(field.symbol), modifiers.shift, modifiers.ctrl || modifiers.command)));
        }
        let hit = selection::at(ui, project, camera, rect, pointer, filters, &appearances);
        let modifiers = ui.input(|i| i.modifiers);
        if !hit.no_connects.is_empty() {
            return Some(choose(joined.combine(&hit, modifiers.shift, modifiers.ctrl || modifiers.command)));
        }
        if !modifiers.shift
            && !modifiers.ctrl
            && !modifiers.command
            && let Some(anchor) = wires::node_at(project, camera, rect, pointer, draft, revision)
            && (hit.single_symbol().is_none()
                || anchor
                    .position(project)
                    .is_some_and(|at| camera.screen(at, rect).distance(pointer) <= theme::SCHEMATIC_PIN_RADIUS.min(camera.unit_step() / 2.)))
        {
            return Some(Click::StartWire(anchor));
        }
        if !modifiers.shift
            && !modifiers.ctrl
            && !modifiers.command
            && hit.single_wire().is_some()
            && let Some(leg) = wires::leg_at(project, camera, rect, pointer, revision, &appearances)
        {
            return Some(Click::SelectLeg(leg));
        }
        let click = choose(joined.combine(&hit, modifiers.shift, modifiers.ctrl || modifiers.command));
        if hit.is_empty() {
            let excluded = selection::excluded_at(ui, project, camera, rect, pointer, filters, &appearances, sources);
            if !excluded.is_empty() {
                return Some(Click::Excluded(Box::new(click), excluded));
            }
        }
        return Some(click);
    }
    match tool? {
        Tool::PlaceSymbol { definition, unit, value, turns, .. } => placement_preview(
            ui,
            rect,
            response,
            camera,
            tokens,
            &definition,
            &unit,
            &value,
            turns,
            project,
            draft,
            revision,
            &overlap_index,
            display.appearance,
            display.hatch_unconfirmed_previews,
        )
        .map(Click::Place),
        Tool::Wire { start, .. } => wires::pick(
            &painter,
            rect,
            &response,
            project,
            camera,
            start,
            draft,
            auto_heal,
            revision,
            display.appearance,
            display.hatch_unconfirmed_previews,
        )
        .map(|(anchor, finish)| Click::WirePoint(anchor, finish)),
        Tool::NoConnect { .. }
        | Tool::Field { .. }
        | Tool::NetLabel { .. }
        | Tool::Text { .. }
        | Tool::Graphic { .. }
        | Tool::SheetGesture { .. }
        | Tool::Hierarchy { .. }
        | Tool::Move { .. }
        | Tool::BoxSelect { .. }
        | Tool::MoveItems { .. }
        | Tool::Reshape { .. }
        | Tool::Bus { .. }
        | Tool::BusEntry { .. }
        | Tool::BusMove { .. } => None,
    }
}

/// The wire context menu offers Slice (when the leg
/// has a grid point to split at), Break (when the leg has any attachment), Detach Branch (when
/// the leg ends at a junction where two or more wire ends meet), Delete Segment
/// and Delete Wire, plus Select Wire for whole-route selection. The hovered row previews
/// its effect on the canvas.
fn wire_menu(
    ui: &mut Ui,
    painter: &Painter,
    rect: Rect,
    camera: &Camera,
    leg: wires::LegTarget,
    grab: Option<wires::ReshapeDrag>,
    keymap: &crate::keymap::Keymap,
) -> Option<Click> {
    let grab_key = keymap.display_or_empty(crate::keymap::SCHEMATIC_GRAB);
    if MenuItem::new("Grab").tool_icon(ToolIcon::Move).shortcut(&grab_key).enabled(grab.is_some()).show(ui) {
        return grab.map(Click::GrabReshape);
    }
    let rows = [
        (MenuItem::new("Slice").tool_icon(ToolIcon::Slice).enabled(leg.split.is_some()), WireAction::Slice),
        (MenuItem::new("Break").tool_icon(ToolIcon::Break).enabled(leg.breakable), WireAction::Break),
        (MenuItem::new("Detach Branch…").tool_icon(ToolIcon::Break).enabled(leg.junction.is_some()), WireAction::DetachBranch),
        (MenuItem::new("Heal Wire").tool_icon(ToolIcon::Heal), WireAction::Heal),
        (MenuItem::new("Clean Up Wire…").tool_icon(ToolIcon::Heal), WireAction::CleanUp),
        (MenuItem::new("Delete Segment").tool_icon(ToolIcon::Delete).shortcut("Del").danger(), WireAction::DeleteSegment),
        (MenuItem::new("Delete Wire").tool_icon(ToolIcon::Delete).danger(), WireAction::Delete),
        (MenuItem::new("Select Wire").tool_icon(ToolIcon::Select), WireAction::SelectWire),
    ];
    let mut hovered = None;
    let mut picked = None;
    for (row, action) in rows {
        let response = row.show_response(ui);
        if response.hovered() && row.enabled {
            hovered = Some(action);
        }
        if response.clicked() {
            picked = Some(action);
        }
    }
    wires::paint_leg_preview(painter, rect, camera, &leg, hovered);
    picked.map(|action| Click::WireEdit(action, leg))
}

/// The Join at Crossing row of two selected wires. Its tooltip says which nets would join, or why
/// the join is refused, in which case the row is disabled. Hovering an enabled row previews both
/// routes and the junction dot; a click returns the target captured when the menu opened.
fn join_row(ui: &mut Ui, painter: &Painter, rect: Rect, camera: &Camera, join: wires::JoinTarget) -> Option<Click> {
    let row = MenuItem::new("Join at Crossing").enabled(join.outcome.is_ok());
    let response = row.show_response(ui).on_hover_text(match &join.outcome {
        Ok(text) | Err(text) => text.as_str(),
    });
    if response.hovered() && row.enabled {
        wires::paint_join_preview(painter, rect, camera, &join);
    }
    response.clicked().then_some(Click::JoinWires(join))
}

/// Whether G picks up this lone selection as a group of one: a text note, a drawing, a bus or a
/// bus entry whose kind the selection filters allow. As for a group and for M on a lone drawing
/// or bus, it goes before a wire handle or symbol under the pointer. A sheet pin there takes the
/// key earlier, in `hierarchy::input`. A symbol and a wire have their own grab.
fn grabs_alone(selected: &Selection, filters: crate::selection_filters::Filters) -> bool {
    (filters.text && selected.single_text().is_some())
        || (filters.graphics && selected.single_graphic().is_some())
        || (filters.wires && (selected.single_bus().is_some() || selected.single_bus_entry().is_some()))
}

/// The wire start a plain primary click at `pointer` offers with no tool active, with its sheet
/// point. This is the decision behind the click-to-wire cursor hint and the Draw wire shortcut
/// over a target.
///
/// Returns `None` where a click would do something else first: inspect a pin (when pins are
/// selectable), select a no-connect marker or a symbol field, or select a sheet pin. It also
/// returns `None` over selectable net-label ink more than 6 px from that label's anchor, which a
/// click selects, and when no pin lead, open wire end or label anchor is under the pointer. Inside
/// a selectable symbol body the anchor must lie within the pin radius of the pointer, unless a
/// selectable wire is under the pointer: a click picks that wire before the body, as
/// `selection::at` does.
#[allow(clippy::too_many_arguments)]
fn click_wire_start(
    ui: &Ui,
    project: &Project,
    camera: &Camera,
    rect: Rect,
    pointer: Pos2,
    filters: crate::selection_filters::Filters,
    sources: &fields::SourceLabels,
    draft: &Draft,
    revision: u64,
    selected: &Selection,
    appearances: &wires::Appearances,
) -> Option<(Anchor, Point)> {
    if (filters.pins && crate::no_connect::pin_at(project, camera, rect, pointer, selected).is_some())
        || (filters.no_connects && crate::no_connect::marker_at(project, camera, rect, pointer).is_some())
        || (filters.symbols && fields::at(ui, project, camera, rect, pointer, sources).is_some())
        || crate::hierarchy::selects_pin(project, camera, ui.ctx(), rect, pointer, filters)
    {
        return None;
    }
    // Clicking a label's ink away from its anchor selects the label (`net_labels::pick`). As there,
    // only the topmost label under the pointer counts: at its own anchor, a click starts a wire.
    let top_label = project.net_labels().iter().rev().find(|label| {
        filters.allows_net_label(label.style) && crate::net_labels::bounds(project, ui.painter(), camera, rect, label).contains(pointer)
    });
    if top_label.is_some_and(|label| camera.screen(label.at, rect).distance(pointer) > 6.) {
        return None;
    }
    let anchor = wires::node_at(project, camera, rect, pointer, draft, revision)?;
    let point = anchor.position(project)?;
    let near_anchor = camera.screen(point, rect).distance(pointer) <= theme::SCHEMATIC_PIN_RADIUS.min(camera.unit_step() / 2.);
    let on_wire = || filters.wires && wires::at(project, camera, rect, pointer, appearances).is_some();
    (!filters.symbols || near_anchor || symbol_at(project, camera, rect, pointer).is_none() || on_wire()).then_some((anchor, point))
}

/// Preserve the chosen stacked symbol under the press, otherwise pick the nearest body.
/// The grab offset remains relative to that symbol so selection clarification also works for moves.
fn grab_symbol(project: &Project, camera: &Camera, rect: Rect, pointer: Pos2, pickup: bool, selected: &Selection) -> Option<Click> {
    let hits = symbols_at(project, camera, rect, pointer);
    let (symbol, center) =
        hits.iter().find(|(symbol, _)| selected.single_symbol() == Some(symbol.id().as_str())).or_else(|| hits.first()).copied()?;
    Some(Click::Grab(symbol.clone(), center - pointer, pickup))
}

/// The symbol whose body is under the pointer, nearest center first, with its screen center.
pub(super) fn symbol_at<'a>(project: &'a Project, camera: &Camera, rect: Rect, pointer: Pos2) -> Option<(&'a SymbolPlacement, Pos2)> {
    project
        .symbols()
        .iter()
        .rev()
        .map(|symbol| (symbol, camera.screen(symbol.position, rect)))
        .filter(|(symbol, center)| symbol_contains(symbol, *center, camera.unit_step(), pointer))
        .min_by(|(_, a), (_, b)| a.distance_sq(pointer).total_cmp(&b.distance_sq(pointer)))
}

/// Test the same drawn body area for ordinary picking and selection clarification.
fn symbol_contains(symbol: &SymbolPlacement, center: Pos2, step: f32, pointer: Pos2) -> bool {
    body(symbol.unit_definition(), symbol.turns(), symbol.is_mirrored())
        .translate(center.to_vec2() / step)
        .contains((pointer.to_vec2() / step).to_pos2())
}

/// Return all bodies under the pointer in nearest-center order, newest first for ties.
fn symbols_at<'a>(project: &'a Project, camera: &Camera, rect: Rect, pointer: Pos2) -> Vec<(&'a SymbolPlacement, Pos2)> {
    let mut hits: Vec<_> = project
        .symbols()
        .iter()
        .rev()
        .map(|symbol| (symbol, camera.screen(symbol.position, rect)))
        .filter(|(symbol, center)| symbol_contains(symbol, *center, camera.unit_step(), pointer))
        .collect();
    hits.sort_by(|(_, a), (_, b)| a.distance_sq(pointer).total_cmp(&b.distance_sq(pointer)));
    hits
}

/// Transform an offset in grid steps exactly as the engine does: reflect horizontally first,
/// then turn counterclockwise.
fn turn(x: f32, y: f32, turns: u8, mirrored: bool) -> (f32, f32) {
    let x = if mirrored { -x } else { x };
    match turns % 4 {
        0 => (x, y),
        1 => (y, -x),
        2 => (-x, -y),
        _ => (-y, x),
    }
}

/// A rectangle in grid steps after the same mirror and quarter turns as the drawing.
fn turn_rect(rect: Rect, turns: u8, mirrored: bool) -> Rect {
    let rect = if mirrored { Rect::from_min_max(pos2(-rect.max.x, rect.min.y), pos2(-rect.min.x, rect.max.y)) } else { rect };
    let (ax, ay) = turn(rect.min.x, rect.min.y, turns, false);
    let (bx, by) = turn(rect.max.x, rect.max.y, turns, false);
    Rect::from_two_pos(pos2(ax, ay), pos2(bx, by))
}

/// The arrow-key travel of a move that has not been nudged.
pub(crate) const NO_NUDGE: Point = Point { x_nm: 0, y_nm: 0 };

/// `point` shifted by the arrow-key travel `nudge` of a move in progress. Saturates instead of
/// overflowing; the command's coordinate check still refuses an out-of-range result.
pub(crate) fn nudged(point: Point, nudge: Point) -> Point {
    Point { x_nm: point.x_nm.saturating_add(nudge.x_nm), y_nm: point.y_nm.saturating_add(nudge.y_nm) }
}

/// Keep previews inside the same coordinate bounds the command validates.
fn valid_position(point: Point) -> bool {
    (-MAX_CENTER_NM..=MAX_CENTER_NM).contains(&point.x_nm) && (-MAX_CENTER_NM..=MAX_CENTER_NM).contains(&point.y_nm)
}

/// Place on the primary press so a fast release or incidental motion cannot discard the click.
/// Explicit placement owns this press; the following release never places a second symbol.
/// A queued Enter request (`draft.finish_requested`) also places, while the pointer is over the
/// canvas. Returns the snapped point in either case, else `None`.
#[allow(clippy::too_many_arguments)]
fn placement_preview(
    ui: &mut Ui,
    rect: Rect,
    response: Response,
    camera: &Camera,
    tokens: Tokens,
    definition: &Arc<SymbolDefinition>,
    unit: &str,
    value: &str,
    turns: u8,
    project: &Project,
    draft: &Draft,
    revision: u64,
    overlaps: &overlaps::Index,
    paper: pcbcraft_chrome::paper::Appearance,
    hatch_unconfirmed_previews: bool,
) -> Option<Point> {
    let screen = |point| camera.screen(point, rect);
    let pointer = response.hover_pos().or_else(|| response.interact_pointer_pos())?;
    let point = wires::symbol_position(project, definition.unit(unit)?, turns, camera, rect, pointer, draft, revision);
    if !valid_position(point) {
        return None;
    }
    let preview = SymbolPlacement::preview_unit(definition.clone(), unit, turns, definition.defaults.clone().unwrap_or_default().field_layout)?;
    paint_unit_template(
        &ui.painter_at(rect),
        &preview,
        value,
        screen(point),
        camera.unit_step(),
        tokens.accent,
        surface_at(project, point, paper),
        pcbcraft_chrome::preview_style::PreviewState::commit(hatch_unconfirmed_previews),
    );
    landing::paint_placement(&ui.painter_at(rect), rect, camera, project, &preview, point);
    overlaps.preview(ui, camera, rect, preview.unit_definition(), turns, false, point);
    let hovered = response.contains_pointer();
    let pressed = hovered && response.ctx.input(|input| input.pointer.primary_pressed());
    if pressed && response.ctx.input(|input| input.pointer.primary_down()) {
        response.ctx.data_mut(|data| data.insert_temp(response.id.with("placed_on_press"), true));
    }
    response.on_hover_cursor(egui::CursorIcon::Crosshair);
    (pressed || (draft.finish_requested && hovered)).then_some(point)
}

/// Preview the selected drawing with the same fields and geometry as its committed placement.
/// `background` is the surface under the preview, as for [`paint_symbol`].
#[allow(clippy::too_many_arguments)]
fn paint_unit_template(
    painter: &Painter,
    symbol: &SymbolPlacement,
    value: &str,
    center: Pos2,
    step: f32,
    color: egui::Color32,
    background: egui::Color32,
    preview_state: pcbcraft_chrome::preview_style::PreviewState,
) {
    paint_symbol_with_state(
        painter,
        symbol.unit_definition().graphics(),
        center,
        step,
        symbol.turns(),
        symbol.is_mirrored(),
        Stroke::new(theme::SCHEMATIC_SYMBOL_STROKE, color),
        background,
        preview_state,
    );
    let defaults = symbol.definition.defaults.clone().unwrap_or_default();
    fields::paint_labels(painter, symbol, fields::Content { reference: "", value, metadata: &defaults.metadata }, center, step, color);
}

/// The colour of the surface under `point` on the sheet: the paper inside the sheet's page, the
/// surround outside it, and the canvas on a sheet without paper.
pub(crate) fn surface_at(project: &Project, point: Point, paper: pcbcraft_chrome::paper::Appearance) -> egui::Color32 {
    let Some(page) = project.page() else { return paper.canvas };
    let [min, max] = page.corners();
    let on_paper = (min.x_nm..=max.x_nm).contains(&point.x_nm) && (min.y_nm..=max.y_nm).contains(&point.y_nm);
    if on_paper { paper.fill() } else { paper.surround }
}

/// Schematic paper and grid presentation, resolved from personal preferences. Snapping
/// follows the camera's spacing whatever this says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Display {
    /// Grid strength in percent; 0 hides the grid.
    pub opacity: u8,
    /// Whether the grid continues on the canvas outside the sheet's paper.
    pub outside_paper: bool,
    /// Paper fill and shadow, independent of the grid and page geometry.
    pub appearance: pcbcraft_chrome::paper::Appearance,
    /// Whether unconfirmed click-to-place previews render with diagonal hatching.
    pub hatch_unconfirmed_previews: bool,
}

/// The sheet's backdrop over `area` of a canvas whose viewport is `canvas`: the paper with its
/// frame, or the grid everywhere on a sheet without paper. The paper marks the export area, not
/// an editing boundary, so the canvas around it keeps the theme's colour wherever the drawing
/// lies. `painter` lays out the frame's texts, which are kept only within `text_area`, as for
/// [`pcbcraft_chrome::paper::backdrop`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn backdrop(
    painter: &Painter,
    project: &Project,
    camera: &Camera,
    canvas: Rect,
    area: Rect,
    text_area: Rect,
    display: Display,
) -> Vec<egui::Shape> {
    let screen = |point| camera.screen(point, canvas);
    let paper = project.page().zip(project.frame()).map(|(page, frame)| {
        let [min, max] = page.corners();
        pcbcraft_chrome::paper::Paper { sheet: Rect::from_two_pos(screen(min), screen(max)), frame: screen_frame(&frame, screen, camera.unit_step()) }
    });
    let grid = pcbcraft_chrome::paper::Grid {
        origin: screen(Point { x_nm: 0, y_nm: 0 }),
        step: camera.snap_step(),
        opacity: display.opacity,
        outside_paper: display.outside_paper,
    };
    pcbcraft_chrome::paper::backdrop(painter, area, text_area, paper.as_ref(), grid, display.appearance)
}

/// A sheet frame in screen coordinates. `screen` maps sheet points and `step` is the size of one
/// schematic grid unit in points, which scales the texts like component fields.
pub(crate) fn screen_frame(
    frame: &pcbcraft_engine::sheets::template::Frame,
    screen: impl Fn(Point) -> Pos2,
    step: f32,
) -> pcbcraft_chrome::paper::Frame {
    use pcbcraft_engine::sheets::template::{Align, TextStyle};
    pcbcraft_chrome::paper::Frame {
        lines: frame.lines.iter().map(|[a, b]| [screen(*a), screen(*b)]).collect(),
        texts: frame
            .texts
            .iter()
            .map(|text| pcbcraft_chrome::paper::FrameText {
                at: screen(text.at),
                size: step * text.size_nm as f32 / GRID,
                align: match text.align {
                    Align::Left => egui::Align::Min,
                    Align::Center => egui::Align::Center,
                    Align::Right => egui::Align::Max,
                },
                label: text.style == TextStyle::Label,
                text: text.text.clone(),
                unknown: text.unknown.clone(),
            })
            .collect(),
    }
}

/// One schematic grid step in nanometers, for converting library drawings to grid steps.
const GRID: f32 = GRID_NM as f32;

/// A library point in grid steps from the symbol's center, before rotation.
fn grid(point: Point) -> (f32, f32) {
    (point.x_nm as f32 / GRID, point.y_nm as f32 / GRID)
}

/// [`grid`] as a position, for bounds.
fn grid_pos(point: Point) -> Pos2 {
    let (x, y) = grid(point);
    pos2(x, y)
}

/// The area a symbol's drawing covers around its center, in grid steps, after its turns: its
/// pins and every stroke. Fit uses it so every part stays in view.
pub(super) fn grid_bounds(definition: &pcbcraft_engine::schematic::SymbolUnit, turns: u8, mirrored: bool) -> Rect {
    turn_rect(unturned_bounds(definition), turns, mirrored)
}

/// [`grid_bounds`] before rotation.
fn unturned_bounds(definition: &pcbcraft_engine::schematic::SymbolUnit) -> Rect {
    #[cfg(test)]
    UNTURNED_BOUNDS.set(UNTURNED_BOUNDS.get() + 1);
    let pins = definition.pins().iter().map(|pin| Rect::from_pos(grid_pos(pin.offset)));
    pins.fold(shape_bounds(definition.graphics().iter()), Rect::union)
}

#[cfg(test)]
thread_local! {
    /// Count bounds measurements, each of which builds the unit's pin graphics.
    pub(super) static UNTURNED_BOUNDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The bounds of a symbol's strokes alone, in grid steps before rotation, or nothing when it
/// has none.
fn drawing_bounds(definition: &pcbcraft_engine::schematic::SymbolUnit) -> Rect {
    shape_bounds(definition.drawing.iter())
}

/// Measure a chosen drawing set: Fit includes generated pin ink; body selection uses native drawing only.
fn shape_bounds<'a>(shapes: impl Iterator<Item = &'a Shape>) -> Rect {
    let point = |point: &Point| Rect::from_pos(grid_pos(*point));
    shapes.fold(Rect::NOTHING, |bounds, shape| {
        bounds.union(match shape {
            Shape::Graphic(graphic) => graphic.paths().iter().flatten().map(point).fold(Rect::NOTHING, Rect::union),
            Shape::Line(from, to) | Shape::Rect(from, to) => point(from).union(point(to)),
            Shape::Polyline(points) => points.iter().map(point).fold(Rect::NOTHING, Rect::union),
            Shape::Circle(center, radius) => point(center).expand(*radius as f32 / GRID),
            Shape::Text(at, _, _) => point(at),
        })
    })
}

/// Where an upright label sits on its anchor in the symbol's pose (see [`TextAlign::in_pose`]).
fn text_anchor(align: TextAlign, turns: u8, mirrored: bool) -> Align2 {
    match align.in_pose(turns, mirrored) {
        TextAlign::Start => Align2::LEFT_CENTER,
        TextAlign::Middle => Align2::CENTER_CENTER,
        TextAlign::End => Align2::RIGHT_CENTER,
    }
}

/// Use the same zoom cutoff and clamped font for native drawing text and its overlap bounds.
fn drawing_text_font(step: f32) -> Option<FontId> {
    (step >= theme::SCHEMATIC_MIN_GRID_SPACING)
        .then(|| FontId::proportional((step * 1.1).clamp(Tokens::drawing().font_small * 0.8, Tokens::drawing().font_button)))
}

/// The grabbable area of a symbol in grid steps around its center, after its turns: a 5 by 4
/// step box at the center, grown to the drawing's strokes so a large part can be picked by its
/// body. Pins stay outside it unless a stroke reaches them.
fn body(definition: &pcbcraft_engine::schematic::SymbolUnit, turns: u8, mirrored: bool) -> Rect {
    let core = Rect::from_center_size(Pos2::ZERO, vec2(5.0, 4.0));
    let drawing = drawing_bounds(definition);
    let unturned = if drawing.is_positive() { core.union(drawing.shrink2(vec2(1.0, 0.0)).intersect(drawing)) } else { core };
    turn_rect(unturned, turns, mirrored)
}

/// Draw the symbol's library strokes around its center, with one grid step of `step` points,
/// turned with the symbol. Background-filled library graphics take the shared symbol-body
/// colour. `background` is the colour of the surface under the symbol (see [`surface_at`]);
/// lettering anchored on one of the symbol's Solid fills is drawn in it, so it stays readable.
/// `graphics` are in library coordinates and get their pose here: native lettering is posed as a
/// whole ([`pcbcraft_engine::library_graphics::Graphic::in_pose`]), while plain text stays
/// horizontal and only its anchor and alignment follow the symbol.
/// Part instance fields are drawn separately so their layout never changes the body or pins.
#[allow(clippy::too_many_arguments)]
fn paint_symbol(
    painter: &Painter,
    graphics: Vec<Shape>,
    center: Pos2,
    step: f32,
    turns: u8,
    mirrored: bool,
    stroke: Stroke,
    background: egui::Color32,
) {
    paint_symbol_with_state(
        painter,
        graphics,
        center,
        step,
        turns,
        mirrored,
        stroke,
        background,
        pcbcraft_chrome::preview_style::PreviewState::Solid,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_symbol_with_state(
    painter: &Painter,
    graphics: Vec<Shape>,
    center: Pos2,
    step: f32,
    turns: u8,
    mirrored: bool,
    stroke: Stroke,
    background: egui::Color32,
    preview_state: pcbcraft_chrome::preview_style::PreviewState,
) {
    use pcbcraft_chrome::preview_style::{self, PreviewState};
    let color = stroke.color;
    let hatched = preview_state == PreviewState::CommitHatched;
    let xy = |point: &Point| {
        let (x, y) = grid(*point);
        let (x, y) = turn(x, y, turns, mirrored);
        pos2(center.x + x * step, center.y + y * step)
    };
    let is_background =
        |shape: &&Shape| matches!(shape, Shape::Graphic(graphic) if graphic.fill == pcbcraft_engine::library_graphics::Fill::Background);
    // Body fills sit behind the symbol's ink even when the source lists them later.
    let fill = Tokens::drawing().symbol_body;
    let ordered = || graphics.iter().filter(is_background).chain(graphics.iter().filter(|shape| !is_background(shape)));
    let fills = pcbcraft_engine::library_graphics::LetteringFills::new(ordered().filter_map(|shape| match shape {
        Shape::Graphic(graphic) if !hatched => Some(graphic),
        _ => None,
    }));
    let paint_lettering = |shape: &Shape| {
        let project = |point: Point| xy(&point);
        match shape {
            Shape::Graphic(graphic) => {
                let pcbcraft_engine::library_graphics::Geometry::Text { at, .. } = &graphic.geometry else { return false };
                if step >= theme::SCHEMATIC_MIN_GRID_SPACING {
                    let text = graphic.in_pose(turns, mirrored);
                    crate::definition_graphics::paint_lettering(painter, &fills, *at, project, color, background, |painter, ink| {
                        crate::definition_graphics::paint_with_state(
                            painter,
                            &text,
                            |p| center + vec2(p.x_nm as f32, p.y_nm as f32) * (step / GRID),
                            step / GRID,
                            ink,
                            fill,
                            preview_state,
                        );
                    });
                }
                true
            }
            Shape::Text(at, text, align) => {
                if let Some(font) = drawing_text_font(step) {
                    crate::definition_graphics::paint_lettering(painter, &fills, *at, project, color, background, |painter, ink| {
                        let bounds = pcbcraft_chrome::canvas_text::paint(
                            painter,
                            xy(at),
                            text_anchor(*align, turns, mirrored),
                            text.clone(),
                            font.clone(),
                            ink,
                        );
                        if hatched {
                            preview_style::hatched_rect(painter, bounds.expand(3.), ink, false);
                        }
                    });
                }
                true
            }
            _ => false,
        }
    };
    for shape in ordered() {
        let lettering = matches!(shape, Shape::Text(..))
            || matches!(shape, Shape::Graphic(graphic) if matches!(graphic.geometry, pcbcraft_engine::library_graphics::Geometry::Text { .. }));
        if lettering {
            if !fills.has_solid() {
                paint_lettering(shape);
            }
            continue;
        }
        match shape {
            Shape::Graphic(graphic) => {
                crate::definition_graphics::paint_with_state(painter, graphic, |p| xy(&p), step / GRID, color, fill, preview_state)
            }
            Shape::Line(from, to) => {
                if hatched {
                    preview_style::hatched_segment(painter, [xy(from), xy(to)], stroke.width, color);
                } else {
                    painter.line_segment([xy(from), xy(to)], stroke);
                }
            }
            Shape::Polyline(points) => {
                let pts: Vec<_> = points.iter().map(xy).collect();
                if hatched {
                    preview_style::hatched_polyline(painter, &pts, false, stroke.width, color);
                } else {
                    painter.add(egui::Shape::line(pts, stroke));
                }
            }
            Shape::Rect(min, max) => {
                let rect = Rect::from_two_pos(xy(min), xy(max));
                if hatched {
                    preview_style::hatched_rect(painter, rect, color, false);
                } else {
                    painter.rect_stroke(rect, 0, stroke, egui::StrokeKind::Middle);
                }
            }
            Shape::Circle(at, radius) => {
                let r = *radius as f32 / GRID * step;
                if hatched {
                    preview_style::hatched_circle(painter, xy(at), r, 0.0, color, None);
                } else {
                    painter.circle_stroke(xy(at), r, stroke);
                }
            }
            Shape::Text(..) => {}
        }
    }
    if fills.has_solid() {
        for shape in &graphics {
            paint_lettering(shape);
        }
    }
}

/// Project the placed symbol's graphics when either its native ink or its legacy canvas
/// lettering reaches the expanded viewport. Off-screen placements reuse unit geometry and
/// text measurements rather than regenerating their drawings.
pub(super) fn visible_symbol_graphics(
    ctx: &egui::Context,
    project: &Project,
    symbol: &SymbolPlacement,
    center: Pos2,
    visible: Rect,
    step: f32,
) -> Option<Vec<Shape>> {
    let key = UnitKey(&symbol.definition, symbol.unit_definition());
    let (unturned, legacy_text) = ctx.memory_mut(|memory| {
        let bounds = memory.caches.cache::<egui::cache::FrameCache<UnitBounds, UnitBoundsComputer>>().get(key);
        (bounds.0, bounds.1)
    });
    let bounds = turn_rect(unturned, symbol.turns(), symbol.is_mirrored());
    let drawn = Rect::from_min_max(center + bounds.min.to_vec2() * step, center + bounds.max.to_vec2() * step);
    let reaches_view = drawn.intersects(visible)
        || legacy_text && drawing_text_font(step).is_some_and(|font| legacy_text_reaches(ctx, key, symbol, center, visible, step, font));
    reaches_view.then(|| project.symbol_graphics(symbol))
}

/// Check legacy screen-font text with the same font, scale and alignment as the painter.
/// The layout cache is keyed by unit, font size and DPI, which may differ across views.
fn legacy_text_reaches(
    ctx: &egui::Context,
    key: UnitKey<'_>,
    symbol: &SymbolPlacement,
    center: Pos2,
    visible: Rect,
    step: f32,
    font: FontId,
) -> bool {
    let pixels_per_point = ctx.pixels_per_point().to_bits();
    let slot = ctx.memory_mut(|memory| {
        Arc::clone(
            &memory
                .caches
                .cache::<egui::cache::FrameCache<LegacyTextLayout, LegacyTextComputer>>()
                .get((key, font.size.to_bits(), pixels_per_point))
                .0,
        )
    });
    // Layout uses the context's fonts, so initialize only after releasing the egui memory lock.
    let labels = slot.get_or_init(|| {
        let painter = ctx.debug_painter();
        key.1
            .drawing
            .iter()
            .filter_map(|shape| {
                let Shape::Text(at, text, align) = shape else { return None };
                let galley = pcbcraft_chrome::canvas_text::layout_no_wrap(&painter, text.clone(), font.clone(), egui::Color32::WHITE);
                Some((grid_pos(*at), *align, galley.size()))
            })
            .collect()
    });
    labels.iter().any(|&(at, align, size)| {
        let (turns, mirrored) = (symbol.turns(), symbol.is_mirrored());
        let (x, y) = turn(at.x, at.y, turns, mirrored);
        text_anchor(align, turns, mirrored).anchor_size(center + vec2(x, y) * step, size).intersects(visible)
    })
}

/// Extend the default ink bounds to cover all selectable pin names on this unit. Pin
/// names use cardinal text angles. Include both sides of their baseline so readable
/// lettering stays covered after a mirror or a turn that reverses the glyphs.
fn unit_culling_bounds(unit: &pcbcraft_engine::schematic::SymbolUnit) -> Rect {
    use pcbcraft_engine::library_graphics::Geometry;

    let mut bounds = unturned_bounds(unit);
    for pin in unit.pins() {
        let Some(mut appearance) = pin.appearance.clone().filter(|appearance| appearance.show_name) else { continue };
        appearance.show_number = false;
        for alternate in &pin.alternates {
            for graphic in appearance.graphics(pin.offset, &pin.number, Some(&alternate.name)) {
                if let Geometry::Text { at, rotation, .. } = &graphic.geometry {
                    let anchor = grid_pos(*at);
                    for point in graphic.paths().iter().flatten() {
                        let ink = grid_pos(*point);
                        let reflected =
                            if rotation.is_multiple_of(180) { pos2(ink.x, 2. * anchor.y - ink.y) } else { pos2(2. * anchor.x - ink.x, ink.y) };
                        bounds = bounds.union(Rect::from_two_pos(ink, reflected));
                    }
                }
            }
        }
    }
    bounds
}

/// A symbol unit, identified by its address. [`UnitBounds`] holds its definition, so the address
/// cannot pass to another definition while the cache keeps the entry.
#[derive(Clone, Copy)]
struct UnitKey<'a>(&'a Arc<SymbolDefinition>, &'a pcbcraft_engine::schematic::SymbolUnit);

impl std::hash::Hash for UnitKey<'_> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::ptr::hash(self.1, state);
    }
}

/// A unit's geometry, whether its drawing includes legacy text, and the owning definition.
type UnitBounds = (Rect, bool, Arc<SymbolDefinition>);

#[derive(Default)]
struct UnitBoundsComputer;

impl egui::cache::ComputerMut<UnitKey<'_>, UnitBounds> for UnitBoundsComputer {
    fn compute(&mut self, UnitKey(definition, unit): UnitKey<'_>) -> UnitBounds {
        (unit_culling_bounds(unit), unit.drawing.iter().any(|shape| matches!(shape, Shape::Text(..))), Arc::clone(definition))
    }
}

/// Legacy text anchors, alignment and measured logical sizes, with the definition held alive
/// for the lifetime of the cache entry.
type LegacyTextLayout = (Arc<OnceLock<Vec<(Pos2, TextAlign, Vec2)>>>, Arc<SymbolDefinition>);

#[derive(Default)]
struct LegacyTextComputer;

impl egui::cache::ComputerMut<(UnitKey<'_>, u32, u32), LegacyTextLayout> for LegacyTextComputer {
    fn compute(&mut self, (UnitKey(definition, _), _, _): (UnitKey<'_>, u32, u32)) -> LegacyTextLayout {
        (Arc::new(OnceLock::new()), Arc::clone(definition))
    }
}

/// A part's correspondence preview uses the native symbol painter and the exact selected unit.
/// Highlighting never infers a logical terminal from display text or coordinates.
pub(crate) fn paint_part_preview(
    painter: &Painter,
    unit: &pcbcraft_engine::schematic::SymbolUnit,
    terminal: Option<&str>,
    rect: Rect,
    zoom: f32,
    pan: egui::Vec2,
) {
    let bounds = grid_bounds(unit, 0, false);
    let extent = bounds.size().max(theme::SCHEMATIC_PREVIEW_EXTENT);
    let step = (rect.width() / extent.x).min(rect.height() / extent.y).min(theme::SCHEMATIC_PREVIEW_MAX_STEP) * zoom;
    let center = rect.center() + pan - bounds.center().to_vec2() * step;
    let t = pcbcraft_chrome::Tokens::drawing();
    paint_symbol(painter, unit.graphics(), center, step, 0, false, Stroke::new(theme::SCHEMATIC_PREVIEW_STROKE, t.canvas_ink), t.canvas);
    if let Some(pin) = terminal.and_then(|terminal| unit.pins().iter().find(|pin| pin.number == terminal)) {
        let at = center + egui::vec2(pin.offset.x_nm as f32, pin.offset.y_nm as f32) * (step / pcbcraft_engine::schematic::GRID_NM as f32);
        painter.circle_stroke(at, 6., Stroke::new(2., pcbcraft_chrome::Tokens::drawing().accent));
    }
}
