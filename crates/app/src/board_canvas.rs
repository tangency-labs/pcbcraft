//! Board selection and transform previews over resolved engine geometry; commands own edits.
use crate::{
    board_appearance::{CopperFocus, FootprintColors},
    canvas_camera::{Camera, pointer_release},
    editor_view::{BoardState, ViewInput},
    preferences::Navigation,
};
use egui::{PointerButton, Pos2, Rect, Response, Sense, Ui, Vec2};
use pcbcraft_chrome::board;
use pcbcraft_engine::{
    board::{
        MAX_REFERENCE_OFFSET_NM, rotate as rotate_board,
        setup::{LayerPurpose, Side},
        view::{BoardView, CopperLayers, FootprintView, PadView},
    },
    schematic::{Point, rotate},
};
use std::collections::{BTreeMap, BTreeSet};

#[cfg(not(target_arch = "wasm32"))]
pub mod snapshot;

/// Contact-preserving moves cover straight copper only, so on an arc board a via leaves what is attached.
pub(super) const ARC_VIA_NOTICE: &str = "On a board with circular tracks, a moved via can't carry the track or arc attached to it. Select the attached copper as well, or select the connected copper with U.";
/// Drag Track reshapes straight tracks; a circular arc moves as a whole instead.
pub(super) const ARC_DRAG_NOTICE: &str = "Drag Track works on straight tracks. Press M to move a circular track.";

/// A local transform draft retains its originating input authority until completion or cancellation.
#[derive(Clone, Debug)]
pub(super) struct Draft {
    pub(super) source: ViewInput,
    pub(super) footprint: String,
    pub(super) position: Point,
    pub(super) rotation: u16,
    /// The side the footprint will be on; F flips it.
    pub(super) bottom: bool,
    origin: Point,
    anchor: Point,
    drag: bool,
}

/// A captured group of accepted assignments has preview geometry but no live placements.
/// The engine revalidates the same component set and revision when the canvas commits it.
#[derive(Clone, Debug)]
pub(super) struct Placement {
    pub(super) source: ViewInput,
    pub(super) components: Vec<String>,
    pub(super) candidate: std::sync::Arc<pcbcraft_engine::Project>,
    /// Await the originating native host's first focused frame without starting a gesture there.
    pub(super) handoff: bool,
    /// The anchor `candidate` was laid out at, unturned: its footprints are drawn moved from
    /// there to `position` and turned by `rotation` about it.
    pub(super) origin: Point,
    pub(super) position: Point,
    pub(super) rotation: u16,
}

/// A disposable marquee captures its view/revision and starting selection until release.
#[derive(Clone, Debug)]
pub(super) struct BoxDrag {
    pub(super) source: ViewInput,
    start: egui::Pos2,
    base: pcbcraft_engine::board::clipboard::BoardSelection,
    add: bool,
    toggle: bool,
    button: PointerButton,
}

/// A reference move owns input until its single release or placement click.
#[derive(Clone, Debug)]
pub(super) struct ReferenceDrag {
    pub(super) source: ViewInput,
    pub(super) footprint: String,
    pub(super) offset: Point,
    pub(super) appearance: Option<pcbcraft_engine::board::reference::Text>,
    original: Point,
    original_appearance: Option<pcbcraft_engine::board::reference::Text>,
    anchor: Point,
    rotation: u16,
    bottom: bool,
    dragging: bool,
    physical: bool,
}

impl ReferenceDrag {
    /// Capture local appearance and the pointer anchor independently of the footprint's physical pose.
    fn new(source: ViewInput, footprint: &FootprintView<'_>, anchor: Point, dragging: bool) -> Self {
        Self {
            source,
            footprint: footprint.id.clone(),
            offset: footprint.reference_offset,
            original: footprint.reference_offset,
            appearance: footprint.reference_text.clone(),
            original_appearance: footprint.reference_text.clone(),
            anchor,
            rotation: footprint.rotation,
            bottom: footprint.bottom,
            dragging,
            physical: footprint.physical_reference,
        }
    }

    /// Rotate generated print in board space, reversing the local turn for a mirrored bottom placement.
    /// Retain the change with an in-progress move so completing it remains one authored transaction.
    fn rotate_text(&mut self, degrees: u16) {
        if degrees != 0 && self.physical {
            let appearance = self.appearance.get_or_insert_with(Default::default);
            let local = if self.bottom { (360 - degrees) % 360 } else { degrees };
            appearance.rotation = Some((appearance.rotation.unwrap_or(0) + local) % 360);
        }
    }
}

/// The selected track, arc, via or footprint when it is the only one.
fn sole_selected(state: &BoardState) -> Option<String> {
    let mut selected = state.selection.iter().cloned().chain(state.tracks.selected.iter().map(ToString::to_string));
    selected.next().filter(|_| selected.next().is_none())
}

/// The exact board object whose contextual Properties card should open.
#[derive(Clone, Debug)]
pub(super) enum PropertiesTarget {
    Footprint(String),
    Pad(pcbcraft_engine::board::Pad),
}

impl PropertiesTarget {
    /// Name the command for the object targeted by the context click.
    fn menu_label(&self) -> &'static str {
        match self {
            Self::Footprint(_) => "Footprint Properties…",
            Self::Pad(_) => "Pad Properties…",
        }
    }

    /// ID of the targeted footprint, or of the one that owns the targeted pad.
    fn footprint(&self) -> Option<String> {
        match self {
            Self::Footprint(id) => Some(id.clone()),
            Self::Pad(pad) => pad.inspect()["footprint"].as_str().map(str::to_owned),
        }
    }
}

/// Selection and authored intent are handled after the renderer releases its view/session borrows.
#[derive(Default)]
pub(super) struct Interaction {
    pub(super) error: Option<(ViewInput, String)>,
    /// The view where a context-menu ratsnest filter change was applied, so the host clears a
    /// stale status message (such as the retained-net cap) as the Net Inspector path does.
    pub(super) clears_message: Option<ViewInput>,
    /// The view and the routing tool's own earlier refusal that a click accepted into an
    /// unfinished route made stale; the host clears the status message only while it shows it.
    pub(super) clears_notice: Option<(ViewInput, String)>,
    pub(super) clipboard: Option<crate::board_clipboard::Action>,
    pub(super) properties: Option<PropertiesTarget>,
    /// The placed footprint whose library item the context menu asked to edit.
    pub(super) library_footprint: Option<String>,
    pub(super) fanout: Option<serde_json::Value>,
    pub(super) drawing_edit: Option<crate::board_drawing::Command>,
    pub(super) zone_edit: Option<crate::board_drawing::Command>,
    pub(super) outline_corners: Option<crate::board_outline_corners::OpenRequest>,
    /// A validated outline command from the canvas's own open context menu.
    pub(super) vertex_menu_edit: bool,
    pub(super) track_edit: Option<crate::board_drawing::Command>,
    pub(super) selection: Option<BTreeSet<String>>,
    pub(super) inspection: Option<(pcbcraft_engine::board::Pad, egui::Modifiers)>,
    pub(super) extend_inspection: bool,
    pub(super) items: Option<pcbcraft_engine::board::clipboard::BoardSelection>,
    pub(super) edit: Option<Draft>,
    pub(super) reference_edit: Option<ReferenceDrag>,
    pub(super) reference_pick: Option<String>,
    pub(super) placement: Option<Placement>,
    pub(super) net_probe: Option<Option<usize>>,
    pub(super) connected: Option<pcbcraft_engine::board::connectivity_selection::Target>,
    pub(super) toggle_auto_remove_loops: bool,
    pub(super) toggle_remove_loops_with_vias: bool,
    pub(super) dimension: Option<crate::board_dimension::Click>,
}

/// Keep world-space footprint geometry across camera-only frames. The view input
/// includes the authored revision, current document, and project-opening epoch.
#[derive(Default)]
pub(super) struct FootprintCache {
    active_side: Option<Side>,
    source: Option<ViewInput>,
    items: std::sync::Arc<[FootprintView<'static>]>,
}

impl std::fmt::Debug for FootprintCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FootprintCache").field("items", &self.items.len()).finish()
    }
}

impl FootprintCache {
    /// Reuse geometry until the input or active face changes. Preserve placement order
    /// within a face and across all footprints when no outer copper layer is active.
    fn resolve(&mut self, project: BoardView<'_>, source: Option<ViewInput>, active_side: Option<Side>) -> std::sync::Arc<[FootprintView<'static>]> {
        if source.is_none() || self.source != source || self.active_side != active_side {
            self.active_side = active_side;
            self.source = source;
            self.items = project.footprints().map(FootprintView::into_owned).collect();
            // Paint back to front. Body, reference and pad hits walk this same list in reverse.
            if let Some(side) = active_side {
                std::sync::Arc::make_mut(&mut self.items).sort_by_key(|f| f.bottom == (side == Side::Back));
            }
        }
        self.items.clone()
    }
}

/// Validated view-only inspections to paint over the current board. Disposable previews use none.
#[derive(Default)]
pub(super) struct Overlays<'a> {
    pub(super) drc: &'a [(Point, bool)],
    /// Exact lands of another view's pin/pad inspection, lit like this view's inspected lands.
    pub(super) counterparts: &'a [pcbcraft_engine::board::correspondence::Source],
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) reference: Option<crate::board_reference_check::Location>,
    /// The test points that the open form would mark.
    pub(super) test_points: Option<&'a crate::board_test_points::Edit>,
    /// The new routes of an open Straighten Tracks review.
    pub(super) straighten: Option<&'a crate::board_straighten::Edit>,
    pub(super) fanout: Option<&'a crate::board_fanout::Edit>,
    /// Changes since an earlier version of the board.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) compare: Option<crate::board_compare::Overlay>,
    /// Workspace cards covering this canvas in the current frame, used to keep the copper
    /// warning legend clear of both cards and any focused island review target.
    pub(super) canvas_cards: &'a [Rect],
    /// The canvas only draws this board, so saved teardrops do not stop it.
    pub(super) read_only: bool,
}

/// Project the engine's outward-rounded AABB through the shared camera. Sorting the projected
/// corners preserves the same bounds when the board is viewed from below.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn reference_range_rect(camera: &Camera, canvas: Rect, bounds_nm: [f64; 4]) -> Rect {
    let [left, top, right, bottom] = bounds_nm;
    let a = camera.screen(Point { x_nm: left as i64, y_nm: top as i64 }, canvas);
    let b = camera.screen(Point { x_nm: right as i64, y_nm: bottom as i64 }, canvas);
    Rect::from_two_pos(a, b)
}

/// The referenced authored zone is a separate outline, never a selection or the geometry of the
/// gap. Trace its outer ring and holes without adding edit handles or changing hit-testing.
#[cfg(not(target_arch = "wasm32"))]
fn paint_reference_location(
    painter: &egui::Painter,
    camera: &Camera,
    canvas: Rect,
    board: BoardView<'_>,
    location: crate::board_reference_check::Location,
) {
    let tokens = pcbcraft_chrome::Tokens::get();
    if let Some(id) = location.zone
        && let Some(zone) = board.zones().iter().find(|zone| zone.id == id && zone.layers.contains(&location.layer))
    {
        for ring in std::iter::once(&zone.points).chain(&zone.holes) {
            let points = ring.iter().map(|&point| camera.screen(point, canvas)).collect();
            painter.add(egui::Shape::closed_line(points, egui::Stroke::new(2.5, tokens.accent)));
        }
    }
    // Outline the box without filling it or marking a point: matching copper can lie inside it.
    let bounds = reference_range_rect(camera, canvas, location.bounds_nm);
    if canvas.intersects(bounds) {
        let color = match location.marker {
            crate::board_reference_check::Marker::Finding => tokens.error,
            crate::board_reference_check::Marker::MaterialWitness => tokens.accent,
        };
        painter.rect_stroke(bounds, 0., egui::Stroke::new(3.5, pcbcraft_chrome::canvas_scheme::active().background), egui::StrokeKind::Middle);
        painter.rect_stroke(bounds, 0., egui::Stroke::new(1.5, color), egui::StrokeKind::Middle);
    }
}

/// Select footprints by click or directional marquee; preview one footprint transform at a time.
/// Empty-space primary drags and secondary drags box-select visible footprint bounds; Shift adds
/// and Ctrl/Command toggles against the captured selection. A box clamps to the canvas and commits
/// on release even over a floating panel; Escape, focus loss, disabled input or stale authority cancel it.
/// Transform drags retain their grab offset; M moves the origin
/// to the pointer. R rotates counterclockwise on screen, including in a mirrored view or a move.
/// Only completion on the canvas emits an edit; secondary click, disabled input or stale
/// authority discards the draft.
/// Footprint moves retain placement clicks over edges. An existing edit or tool retains its
/// gesture, and exposed copper takes priority over the footprint envelope on a new drag.
/// Physical pad color/visibility follow engine-resolved copper membership; the active copper
/// layer changes display priority for spanning lands without rebinding any geometry.
/// Selection filters suppress picking and transform shortcuts, without hiding rendered geometry.
/// Net highlighting shares derived connectivity keyed to the view's board/revision authority.
/// Circular arcs are picked, box-selected, moved, rotated and deleted like other copper, beside
/// ordinary straight-track and via edits. On a board with arcs, footprint transforms are refused
/// with a notice, because the engine carries only straight copper there; saved teardrops refuse
/// all editing, and the canvas with it unless the overlays mark it read-only. Track placement publishes only through the checked copper job.
/// Pad presses cannot start footprint/track drags; captured reference moves retain their
/// ordinary source, enabled-input and focus checks while crossing pad copper.
/// Eligible pad presses take priority over owner/track picks, and idle Shift+Space cycles
/// through the visible selectable items at the pointer.
/// `navigation_enabled` grants pan and zoom alone, so an unfocused pane follows the pointer.
/// The wheel with Alt held steps the corner radius of an armed route tool before navigation reads the
/// wheel, so it does not zoom as well.
/// `library` decides whether a footprint's menu can open its library item; without it the row
/// is left out.
/// Inspection overlays are paint-only; they cannot select an object or take canvas input.
/// A footprint drag also takes every part that placement dimensions tie to the dragged parts,
/// selects them and hands the group to the group move; when a tied part is not visible it stays
/// the ordinary drag, whose native move keeps the dimensions where it can. A tied part that the
/// selection filters leave out as locked refuses the drag with that part named.
/// A choice in the zone menu that edits the board is returned in [`Interaction::zone_edit`] for the
/// owner to run. One that draws a shape first starts in `state` at once, held to the board
/// revision the menu was opened on and the layer active then; it returns no command until drawn.
#[allow(clippy::too_many_arguments)]
pub(super) fn show(
    ui: &mut Ui,
    project: BoardView<'_>,
    camera: &mut Camera,
    state: &mut BoardState,
    source: Option<ViewInput>,
    highlighted: &BTreeSet<String>,
    highlighted_net: Option<usize>,
    filters: crate::selection_filters::Filters,
    appearance: &crate::board_appearance::Appearance,
    owner_enabled: bool,
    navigation_enabled: bool,
    nav_toggle: &mut crate::nav_mode::NavToggleState,
    nav_mode_enabled: bool,
    navigation: Navigation,
    routing: crate::preferences::RoutingPreferences,
    opacity: u8,
    grid_style: pcbcraft_chrome::grid::Style,
    label: &str,
    inspection: &[pcbcraft_engine::board::correspondence::Source],
    overlays: Overlays<'_>,
    unit: pcbcraft_chrome::units::Unit,
    keymap: &crate::keymap::Keymap,
    library: Option<crate::library_editors::placed::Access<'_>>,
    outline_preview: Option<&crate::board_outline_corners::CanvasPreview<'_>>,
    hatch_unconfirmed_previews: bool,
) -> Interaction {
    if !overlays.read_only
        && let Err(error) = project.require_no_teardrops()
    {
        state.zones.delete_requested = false;
        state.drawing.delete_requested = false;
        state.tracks.take_key_requests();
        ui.label(error);
        ui.label("Remove the saved teardrop intents with pcb.edit_teardrops to resume board editing.");
        return Interaction::default();
    }
    let idle = !crate::board_clipboard::busy(state);
    let rect = ui.available_rect_before_wrap();
    let response = ui.allocate_rect(rect, Sense::CLICK | Sense::DRAG);
    let popup_open = egui::Popup::is_any_open(ui.ctx());
    let enabled = owner_enabled && !popup_open;
    let route_menu_open = (state.tracks.route_tool_armed() || state.tracks.dragging()) && response.context_menu_opened();
    let routed = enabled.then(|| crate::editor_workspace::routed_secondary(ui, rect)).flatten();
    if routed.is_some() || secondary_pressed_here(&response) {
        state.context_menu_allowed = idle;
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Pane, true, label));
    // A pending commit keeps the sizes it was made with, as the ribbon fields do.
    let radius_enabled = enabled && !state.tracks.committing();
    state.tracks.pair.step_radius(&response, radius_enabled, unit, keymap);
    state.tracks.bundle.step_sizes(&response, radius_enabled, unit, keymap);
    state.tracks.step_corner_radius(&response, radius_enabled, unit, keymap);
    camera.navigate_board(
        &response,
        rect,
        project,
        navigation_enabled && !egui::Popup::is_any_open(ui.ctx()),
        navigation,
        nav_toggle,
        nav_mode_enabled,
    );
    let placement_enabled = enabled;
    let enabled = enabled && state.placement.is_none();
    // The view-only ruler owns its clicks, so nothing else selects or edits while it is armed.
    let measuring = crate::board_measure::interact(ui, &response, camera, project, &mut state.measure, enabled && state.draft.is_none());
    let enabled = enabled && !measuring;
    let copper = project.setup().map(|setup| {
        setup
            .layers()
            .iter()
            .filter(|layer| layer.purpose == LayerPurpose::Copper && !state.hidden_layers.contains(&layer.id.to_string()))
            .min_by_key(|layer| state.active_layer.as_ref() != Some(&layer.id.to_string()))
    });
    let visible = copper.is_none_or(|layer| layer.is_some());
    let color = board::copper_color(copper.flatten().and_then(|layer| layer.side.map(|side| side == Side::Front)));
    let active_copper = state.active_layer.as_deref().and_then(|id| uuid::Uuid::try_parse(id).ok());
    let active_side = copper.flatten().filter(|layer| Some(layer.id) == active_copper).and_then(|layer| layer.side);
    let footprints = state.footprints.resolve(project, source, active_side);
    let footprints = footprints.as_ref();
    let colors = FootprintColors::new(appearance, project, state.active_layer.as_deref(), &state.hidden_layers);
    // Picking and painting use the same projected geometry. Only a footprint
    // whose preview changed its pose needs to be projected again in this frame.
    let mut projections: Vec<_> = footprints
        .iter()
        .map(|footprint| {
            let (pads, graphics) = drawing(footprint, camera, rect, visible, &colors);
            let bounds = visible_footprint_bounds(footprint, &pads, &graphics, camera, rect);
            // The last field records lands moved to the inactive-layer pass before the tracks.
            (pads, graphics, bounds, false)
        })
        .collect();
    let interactive = |footprint: &FootprintView<'_>| {
        visible
            || !footprint.non_plated_holes.is_empty()
            || !footprint.mechanical_slots.is_empty()
            || footprint.user_graphics.iter().any(|graphic| colors.user.contains_key(&graphic.layer))
    };
    let hit_bounds: Vec<_> = projections.iter().map(|(_, _, bounds, _)| *bounds).collect();
    let selectable = |footprint: &FootprintView<'_>| filters.footprints && filters.permits_lock(footprint.locked);
    let hit = |pointer: egui::Pos2| {
        footprints
            .iter()
            .zip(&hit_bounds)
            .rev()
            .find_map(|(footprint, bounds)| (selectable(footprint) && interactive(footprint) && bounds.contains(pointer)).then_some(footprint))
    };
    // The Dimension tool owns its clicks like the ruler; the workspace resolves them to features.
    let (dimensioning, dimension) =
        crate::board_dimension::interact(&response, camera, &mut state.dimension, enabled && state.draft.is_none(), source, |pointer| {
            hit(pointer).map(|footprint| footprint.id.clone())
        });
    let enabled = enabled && !dimensioning;
    let copper_kinds = crate::board_tracks::Kinds::from(filters);
    let lost_focus = ui.input(|i| i.events.iter().any(|event| matches!(event, egui::Event::WindowFocused(false))));
    if !enabled || lost_focus || state.box_drag.as_ref().is_some_and(|drag| Some(drag.source) != source) {
        state.box_drag = None;
    }
    state.zones.zone = true;
    let hovered = response.hover_pos().and_then(hit);
    // A click or the start of a drag replaces the hint left by the last gesture that selected nothing.
    if response.clicked() || response.drag_started() {
        state.filter_hint = None;
    }
    let modifiers = ui.input(|i| i.modifiers);
    let extend_selection = modifiers.shift || modifiers.ctrl || modifiers.command;
    let pads_at =
        |pointer| crate::inspection_selection::pads_at(project, footprints, &hit_bounds, camera, rect, pointer, (&state.hidden_layers, &colors));
    let pad_at = |pointer| pads_at(pointer).next();
    let properties_at = |pointer| {
        if let Some(pad) = filters.pads.then(|| pad_at(pointer)).flatten() {
            let address = pad.inspect();
            if address["footprint"]
                .as_str()
                .zip(address["pad"].as_str())
                .is_some_and(|(footprint, number)| project.pad_properties(footprint, number).is_some())
            {
                return Some(PropertiesTarget::Pad(pad));
            }
        }
        hit(pointer).map(|footprint| PropertiesTarget::Footprint(footprint.id.clone()))
    };
    let secondary_click = routed.is_some() || response.secondary_clicked();
    let double_click = enabled && idle && !extend_selection && !secondary_click && response.double_clicked_by(PointerButton::Primary);
    let context_click = secondary_click && idle && state.context_menu_allowed;
    let properties_pointer = if context_click { routed.or_else(|| response.interact_pointer_pos()) } else { response.interact_pointer_pos() };
    let properties_hit = (double_click || context_click).then(|| properties_pointer.and_then(properties_at)).flatten();
    let enabled = enabled && !(double_click && properties_hit.is_some());
    // The pad is offered with the default filters too, where a click selects its footprint.
    let test_pad = properties_pointer
        .filter(|_| context_click && (filters.pads || filters.footprints))
        .and_then(pad_at)
        .and_then(|pad| crate::board_test_points::marks::Object::pad(pad, project));
    let copper_pick = response.clicked() || state.tracks.connected_requested || state.tracks.drag_segment_requested;
    let over_pad = response.hover_pos().filter(|_| filters.pads || (copper_pick && hovered.is_some())).and_then(pad_at);
    let pad_hover = over_pad.filter(|_| filters.pads);
    // Classify the press before its first motion can leave the land and acquire owner authority.
    let primary_drag = response.drag_started_by(PointerButton::Primary);
    let press_on_pad =
        primary_drag && ui.input(|i| i.pointer.press_origin()).filter(|origin| filters.pads || hit(*origin).is_some()).and_then(pad_at).is_some();
    let pad_drag = filters.pads && press_on_pad;
    let copper_on_press = primary_drag
        && ui.input(|i| i.pointer.press_origin()).is_some_and(|point| {
            crate::board_tracks::copper_at(point, camera, rect, project, &state.hidden_layers, copper_kinds, state.active_layer.as_deref()).is_some()
        });
    let cycle_pick = response
        .hover_pos()
        .filter(|_| {
            enabled
                && idle
                && source.is_some()
                && !lost_focus
                && !ui.input(|i| i.pointer.any_down())
                && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::Space))
        })
        .and_then(|pointer| {
            cycle_selection(
                project,
                state,
                camera,
                rect,
                pointer,
                filters,
                inspection,
                footprints
                    .iter()
                    .zip(&hit_bounds)
                    .rev()
                    .filter(|(footprint, bounds)| selectable(footprint) && interactive(footprint) && bounds.contains(pointer))
                    .map(|(footprint, _)| footprint.id.clone()),
                pads_at(pointer).filter(|_| filters.pads),
            )
        });
    let enabled = enabled && cycle_pick.is_none();
    let drag_start = !pad_drag && primary_drag && !modifiers.shift && !modifiers.ctrl && !modifiers.command;
    let reference_press = response.contains_pointer()
        && ui.input(|i| i.pointer.button_pressed(PointerButton::Primary))
        && !modifiers.shift
        && !modifiers.ctrl
        && !modifiers.command;
    // Shift+Space may have selected a footprint below the first hit. M keeps
    // that choice inside its bounds, even over another part's reference.
    let selected_move = response.hover_pos().filter(|_| state.move_requested && state.selection.len() == 1).and_then(|pointer| {
        footprints.iter().zip(&hit_bounds).find_map(|(footprint, bounds)| {
            (bounds.contains(pointer) && selectable(footprint) && interactive(footprint) && state.selection.contains(&footprint.id))
                .then_some(footprint)
        })
    });
    let reference_enabled = (state.reference_drag.is_some() || pad_hover.is_none())
        && enabled
        && !lost_focus
        && filters.footprints
        && state.draft.is_none()
        && state.box_drag.is_none()
        && state.zones.tool.is_none()
        && state.zones.source().is_none()
        && state.drawing.tool.is_none()
        && state.drawing.source().is_none()
        && !state.tracks.busy();
    let start = if reference_enabled && state.reference_drag.is_none() {
        let pointer = if reference_press || drag_start {
            ui.input(|i| i.pointer.press_origin())
        } else {
            response.hover_pos().filter(|_| state.move_requested && selected_move.is_none())
        };
        pointer.and_then(|pointer| {
            let hovered = footprints
                .iter()
                .zip(&hit_bounds)
                .rev()
                .find(|(footprint, bounds)| {
                    selectable(footprint)
                        && reference_bounds(ui.painter(), camera, rect, project, state, footprint, **bounds, appearance).contains(pointer)
                })
                .map(|(footprint, _)| footprint);
            hovered
                .or_else(|| {
                    state
                        .move_requested
                        .then(|| footprints.iter().find(|footprint| state.reference.selected.as_ref() == Some(&footprint.id)))
                        .flatten()
                })
                .map(|footprint| (pointer, footprint))
        })
    } else {
        None
    };
    let reference_pick = start.map(|(_, footprint)| footprint.id.clone());
    if state.rotate_requested != 0 && state.drawing.rotate_code(camera.model_rotation(state.rotate_requested)) {
        state.rotate_requested = 0;
    }
    let reference_rotation = camera.model_rotation(state.rotate_requested);
    let (mut reference_consumed, mut reference_edit) =
        move_reference(&response, camera, state, source.filter(|_| reference_enabled), start, reference_press || drag_start, reference_rotation);
    if reference_enabled
        && !reference_consumed
        && reference_rotation != 0
        && let Some(footprint) = footprints.iter().find(|footprint| state.reference.selected.as_ref() == Some(&footprint.id))
        && footprint.physical_reference
        && let Some(source) = source
    {
        let mut edit = ReferenceDrag::new(source, footprint, Point { x_nm: 0, y_nm: 0 }, false);
        edit.rotate_text(reference_rotation);
        reference_edit = Some(edit);
        reference_consumed = true;
    }
    if reference_consumed || state.reference.selected.is_some() {
        state.flip_requested = false;
        state.rotate_requested = 0;
    }
    let enabled = enabled && !reference_consumed;
    // A footprint gesture owns its completion and overlapping drag origin. Explicit drawing
    // tools and existing drawing edits keep their own input even when crossing a footprint.
    let footprint_drag = drag_start
        && state.zones.tool.is_none()
        && state.zones.source().is_none()
        && state.drawing.tool.is_none()
        && state.drawing.source().is_none()
        && !state.tracks.busy()
        && ui.input(|i| i.pointer.press_origin()).is_some_and(|origin| hit(origin).is_some() && (press_on_pad || !copper_on_press));
    // M moves selected copper when no footprint is selected; otherwise it stays a footprint move.
    if state.move_requested && state.selection.is_empty() && !state.tracks.selected.is_empty() {
        state.move_requested = false;
        state.tracks.move_requested = true;
    }
    // Resolve cached connectivity with net IDs ahead of routing/shaping interaction so active
    // routes can snap mid-segment strictly onto same-net tracks and both routing and shaping
    // honor per-net loop overrides.
    let palette = appearance.net_palette(project.target, state.net_colors_visible());
    let route_connectivity = (state.tracks.tool
        || state.tracks.radius.active
        || state.tracks.dragging()
        || state.tracks.drag_segment_requested
        || !state.tracks.selected.is_empty()
        || primary_drag)
        .then(|| state.copper_connectivity(project, source, true));
    let route_connectivity = route_connectivity.as_ref();
    let route_copper = route_connectivity.and_then(|result| result.as_ref().ok()).map(AsRef::as_ref);
    // An actual pad can claim its click. The footprint envelope never masks exposed copper.
    let route_eligible = state.draft.is_none()
        && state.box_drag.is_none()
        && !footprint_drag
        && state.zones.tool.is_none()
        && state.zones.source().is_none()
        && state.drawing.tool.is_none()
        && state.drawing.source().is_none();
    state.tracks.corners_key = keymap.display_or_empty(crate::keymap::BOARD_ROUTE_CORNERS);
    state.tracks.loop_toggle_key = keymap.display_or_empty(crate::keymap::BOARD_TOGGLE_LOOP_REMOVAL);
    let route = crate::board_tracks::interact(
        ui,
        &response,
        camera,
        project,
        &mut state.tracks,
        state.active_layer.as_deref(),
        &state.hidden_layers,
        source,
        (enabled || owner_enabled && route_menu_open) && route_eligible,
        owner_enabled && popup_open && route_eligible,
        if primary_drag { press_on_pad } else { over_pad.is_some() },
        copper_kinds,
        routing,
        appearance,
        route_copper,
    );
    let suspend_for_last_route = enabled && state.tracks.is_last_route_commit(source);
    let zone = if suspend_for_last_route {
        state.zones.clear_key_requests();
        crate::board_drawing::Interaction::default()
    } else {
        crate::board_drawing::interact(
            ui,
            &response,
            camera,
            project,
            &mut state.zones,
            state.tracks.width_nm,
            state.active_layer.as_deref(),
            &state.hidden_layers,
            source,
            enabled
                && state.draft.is_none()
                && state.box_drag.is_none()
                && !footprint_drag
                && !route.consumed
                && !state.tracks.busy()
                && state.drawing.tool.is_none()
                && state.drawing.source().is_none(),
            state.move_requested,
            filters.zones,
        )
    };
    let drawing_enabled =
        enabled && state.draft.is_none() && state.box_drag.is_none() && !footprint_drag && !route.consumed && !zone.consumed && !state.tracks.busy();
    let edge = if suspend_for_last_route {
        state.drawing.clear_key_requests();
        crate::board_drawing::Interaction::default()
    } else {
        crate::board_drawing::interact(
            ui,
            &response,
            camera,
            project,
            &mut state.drawing,
            state.tracks.width_nm,
            state.active_layer.as_deref(),
            &state.hidden_layers,
            source,
            drawing_enabled,
            state.move_requested,
            filters.graphics,
        )
    };
    let enabled = enabled && !edge.consumed && !route.consumed && !zone.consumed;
    if secondary_click {
        // Exposed copper is above a footprint's body, and a footprint's own pads above copper.
        let on_pad = matches!(properties_hit, Some(PropertiesTarget::Pad(_)));
        let copper = properties_pointer.filter(|_| context_click && !on_pad).and_then(|pointer| {
            crate::board_tracks::copper_at(pointer, camera, rect, project, &state.hidden_layers, copper_kinds, state.active_layer.as_deref())
        });
        let via = || copper.filter(|id| project.vias().iter().any(|via| via.id == *id)).map(crate::board_test_points::marks::Object::Via);
        // Like picking: a via in a pad comes first unless pads are selectable.
        state.test_point_menu = source.zip(via().or(test_pad));
        let footprint = || properties_pointer.filter(|_| context_click).and_then(hit).map(|footprint| footprint.id.clone());
        state.matching_menu = source.zip(copper.map(|id| id.to_string()).or_else(footprint).or_else(|| sole_selected(state)));
    }
    let properties = if secondary_click {
        state.properties_menu = source.zip(properties_hit);
        None
    } else {
        properties_hit
    };
    let enabled = enabled && properties.is_none();
    let inspection_pick = (enabled && idle && response.clicked_by(PointerButton::Primary)).then_some(pad_hover).flatten();
    let enabled = enabled && inspection_pick.is_none();
    let mut out = Interaction {
        properties,
        inspection: inspection_pick.map(|pad| (pad, modifiers)),
        extend_inspection: extend_selection,
        error: source.zip(route.error.or(edge.error)),
        clears_notice: source.zip(route.clears_notice),
        drawing_edit: edge.command,
        zone_edit: zone.command,
        track_edit: route.command,
        reference_edit,
        reference_pick,
        toggle_auto_remove_loops: route.toggle_auto_remove_loops,
        toggle_remove_loops_with_vias: route.toggle_remove_loops_with_vias,
        dimension,
        ..Interaction::default()
    };
    if !extend_selection && (edge.consumed || route.consumed || zone.consumed) && (!state.selection.is_empty() || state.reference.selected.is_some())
    {
        out.selection = Some(BTreeSet::new());
    }
    if zone.consumed && !extend_selection {
        state.drawing.select(None);
        state.tracks.selected.clear();
    }
    if !extend_selection && (route.consumed || edge.consumed) {
        state.zones.select(None);
    }
    if route.consumed && !extend_selection {
        state.drawing.select(None);
    }
    // A via moved the route to another copper layer; follow it without cancelling the route.
    if let Some(layer) = route.switch_layer {
        state.active_layer = Some(layer);
    }
    if edge.consumed && !extend_selection {
        state.tracks.selected.clear();
    }
    if !enabled || state.draft.as_ref().is_some_and(|draft| Some(draft.source) != source) {
        state.draft = None;
    }
    let moving = std::mem::take(&mut state.move_requested);
    let rotation = camera.model_rotation(std::mem::take(&mut state.rotate_requested));
    let rotating = rotation != 0;
    let flipping = std::mem::take(&mut state.flip_requested);
    let cancelled = enabled && secondary_pressed_here(&response);
    if cancelled {
        state.draft = None;
    }
    // Selected circular arcs turn in place through the engine's exact quarter-turn transform when
    // no footprint is selected; a mixed copper selection or Flip is refused with a notice.
    let others = state.drawing.any_selected() || state.zones.any_selected();
    let arc_turn = (enabled && !cancelled && !lost_focus && state.draft.is_none() && state.selection.is_empty() && (rotating || flipping))
        .then(|| source.and_then(|source| crate::board_tracks::arc_turn(project, &state.tracks.selected, others, rotation, flipping, source)))
        .flatten();
    let (rotating, flipping) = if let Some(turn) = arc_turn {
        match turn {
            Ok(command) => out.track_edit = Some(command),
            Err(error) => out.error = source.map(|source| (source, error.to_owned())),
        }
        (false, false)
    } else {
        (rotating, flipping)
    };
    let box_with_secondary = !navigation.right_drag_pan && response.drag_started_by(PointerButton::Secondary);
    if enabled
        && !lost_focus
        && state.box_drag.is_none()
        && state.draft.is_none()
        && state.zones.tool.is_none()
        && state.zones.source().is_none()
        && state.drawing.tool.is_none()
        && state.drawing.source().is_none()
        && !state.tracks.busy()
        && let Some(source) = source
        && let Some(start) = ui.input(|i| i.pointer.press_origin())
        && (box_with_secondary || (response.drag_started_by(PointerButton::Primary) && hit(start).is_none() && !copper_on_press))
    {
        state.box_drag = Some(BoxDrag {
            source,
            start,
            base: crate::board_clipboard::selection_in(state, project),
            add: modifiers.shift,
            toggle: modifiers.ctrl || modifiers.command,
            button: if box_with_secondary { PointerButton::Secondary } else { PointerButton::Primary },
        });
    }
    if enabled && !cancelled && !lost_focus && state.box_drag.is_none() {
        if state.draft.is_none()
            && filters.footprints
            && let Some(source) = source
        {
            let drag_origin = footprint_drag.then(|| ui.input(|i| i.pointer.press_origin())).flatten();
            let picked = if footprint_drag {
                drag_origin.and_then(hit)
            } else if moving || rotating || flipping {
                selected_move.or(hovered).or_else(|| {
                    (state.selection.len() == 1).then(|| footprints.iter().find(|f| state.selection.contains(&f.id) && interactive(f))).flatten()
                })
            } else {
                None
            };
            // Dragging a member of a larger selection keeps it and moves the whole group, as Move does.
            // A drag also carries every part that placement dimensions tie to a dragged part, and
            // selects it, so the group moves as one body.
            let mut refusal = None;
            let group = if let Some(press) = drag_origin
                && let Some(footprint) = picked
            {
                let mut items = if state.selection.contains(&footprint.id) {
                    crate::board_clipboard::selection_in(state, project)
                } else {
                    pcbcraft_engine::board::clipboard::BoardSelection { footprints: BTreeSet::from([footprint.id.clone()]), ..Default::default() }
                };
                let tied = project.dimension_group(&items.footprints);
                let locked: Vec<&str> =
                    tied.iter().filter(|id| !filters.permits_lock(project.footprint_locked(id) == Some(true))).map(String::as_str).collect();
                // A locked tied part refuses the drag, as the group move refuses it, so the group keeps
                // its shape. The group move takes only visible parts (`all_visible`); a hidden tied
                // part keeps the ordinary drag instead of a group drag that would not start.
                if !locked.is_empty() {
                    refusal = Some(format!(
                        "Locked footprints: {}. A placement dimension ties them to the dragged part; unlock them before dragging it.",
                        locked.join(", ")
                    ));
                } else if tied != items.footprints && tied.is_subset(&all_visible(project, state, filters, appearance).footprints) {
                    items.footprints = tied;
                    out.items = Some(items.clone());
                }
                (items.len() > 1).then_some((press, items))
            } else {
                None
            };
            if let Some(message) = refusal {
                out.error = Some((source, message));
            } else if let Some((press, items)) = group {
                state.movement.request_drag(source, camera.snap(press, rect), items);
                ui.ctx().request_repaint();
            } else if let Some((footprint, message)) = picked.and_then(|footprint| {
                let moved = BTreeSet::from([footprint.id.clone()]);
                Some((footprint, project.require_no_attached_arcs(&moved).err()?))
            }) {
                // Refuse before a preview starts: the engine would refuse the finished move.
                out.selection = Some(BTreeSet::from([footprint.id.clone()]));
                out.error = Some((source, message));
            } else if let Some(footprint) = picked {
                state.drawing.select(None);
                out.selection = Some(BTreeSet::from([footprint.id.clone()]));
                let anchor = drag_origin.map_or(footprint.position, |p| camera.unsnapped(p, rect));
                let draft = Draft {
                    source,
                    footprint: footprint.id.clone(),
                    position: footprint.position,
                    origin: footprint.position,
                    anchor,
                    rotation: footprint.rotation,
                    bottom: footprint.bottom,
                    drag: footprint_drag,
                };
                if moving || footprint_drag {
                    state.draft = Some(draft);
                } else if rotating {
                    out.edit = Some(Draft { rotation: (draft.rotation + rotation) % 360, ..draft });
                } else if flipping {
                    out.edit = Some(Draft { bottom: !draft.bottom, ..draft });
                }
            }
        }
        if let Some(draft) = &mut state.draft {
            if rotating {
                draft.rotation = (draft.rotation + rotation) % 360;
            }
            if flipping {
                draft.bottom = !draft.bottom;
            }
            if let Some(pointer) = ui.input(|i| i.pointer.hover_pos()) {
                let pointer = camera.unsnapped(pointer, rect);
                let candidate = Point {
                    x_nm: draft.origin.x_nm.saturating_add(pointer.x_nm.saturating_sub(draft.anchor.x_nm)),
                    y_nm: draft.origin.y_nm.saturating_add(pointer.y_nm.saturating_sub(draft.anchor.y_nm)),
                };
                draft.position = camera.snap(camera.screen(candidate, rect), rect);
            }
            let completed = if draft.drag { response.drag_stopped_by(PointerButton::Primary) } else { response.clicked() && !moving };
            if completed {
                if response.contains_pointer() {
                    out.edit = state.draft.take();
                } else {
                    state.draft = None;
                }
            } else if draft.drag && !ui.input(|i| i.pointer.primary_down()) {
                state.draft = None;
            }
        } else if !moving && !rotating && !flipping && response.clicked() {
            let mut selection = if modifiers.shift || modifiers.ctrl || modifiers.command { state.selection.clone() } else { BTreeSet::new() };
            if let Some(footprint) = hovered {
                if (modifiers.ctrl || modifiers.command) && selection.contains(&footprint.id) {
                    selection.remove(&footprint.id);
                } else {
                    selection.insert(footprint.id.clone());
                }
            }
            if extend_selection {
                let mut items = crate::board_clipboard::selection_in(state, project);
                items.footprints = selection;
                out.items = Some(items);
            } else {
                out.selection = Some(selection);
            }
            // Copper, zone, graphic and pad picks consumed their click earlier, so nothing allowed was here.
            if hovered.is_none()
                && let Some(pointer) = response.interact_pointer_pos()
            {
                let excluded = excluded_at(
                    ui.painter(),
                    project,
                    state,
                    camera,
                    rect,
                    pointer,
                    filters,
                    footprints,
                    &hit_bounds,
                    interactive,
                    !extend_selection,
                    appearance,
                );
                state.filter_hint = filters.excluded_hint(crate::editor_view::Workspace::Board, excluded);
            }
        }
    }
    if let Some(pick) = cycle_pick {
        out.extend_inspection = false;
        match pick {
            Pick::Pad(pad) => out.inspection = Some((pad, egui::Modifiers::NONE)),
            Pick::Item(items) => out.items = Some(items),
        }
    }
    let p = ui.painter().with_clip_rect(rect);
    board::canvas(&p, rect, camera.screen(Point { x_nm: 0, y_nm: 0 }, rect), camera.snap_step(), opacity, grid_style);
    let ratsnest = state.ratsnest(project, source);
    let requested = std::mem::take(&mut state.net_highlight_requested) && enabled;
    // Per-net and per-class ratsnest filters and class colours resolve each airwire's persistent net.
    let style_airwires = ratsnest.is_some() && (!state.ratsnest_nets.is_default() || !state.ratsnest_classes.is_default());
    let live_routing = ratsnest.is_some() && state.tracks.routing();
    let live_moving = ratsnest.is_some() && (state.draft.is_some() || out.edit.is_some());
    let focus_zones = !project.zones().is_empty() && (requested || highlighted_net.is_some());
    let connectivity = (!state.hidden_layers.contains(crate::editor_view::NET_NAMES_KEY)
        || requested
        || palette.is_some()
        || style_airwires
        || live_routing
        || live_moving
        || highlighted_net.is_some()
        || state.tracks.route_contact().is_some()
        || state.tracks.tune.tool)
        // Routing always requests IDs, a superset of either render request. Keep errors too:
        // transient clipboard and move previews have no revision-keyed cache.
        .then(|| {
            let need_ids = palette.is_some() || style_airwires || state.tracks.tune.tool || focus_zones;
            route_connectivity.cloned().unwrap_or_else(|| state.copper_connectivity(project, source, need_ids))
        })
        .transpose();
    let connectivity = match connectivity {
        Ok(value) => value,
        Err(error) => {
            out.error = source.map(|source| (source, error));
            return out;
        }
    };
    if requested && let Some(connectivity) = &connectivity {
        out.net_probe = Some(response.hover_pos().and_then(|pointer| {
            net_under(pointer, camera, rect, project, footprints, (&state.hidden_layers, &colors), state.active_layer.as_deref(), connectivity)
        }));
    }
    let active_route_connectivity = route_copper.or(connectivity.as_deref());
    state.tracks.find_end_pads(project);
    if route.consumed {
        crate::board_tracks::prepare_preview(
            &response,
            camera,
            project,
            &mut state.tracks,
            state.active_layer.as_deref(),
            routing,
            appearance,
            active_route_connectivity,
            hatch_unconfirmed_previews,
        );
    }
    state.tracks.prepare_first_shove(ui.ctx(), routing, hatch_unconfirmed_previews);
    let net_colors = palette.zip(connectivity.as_deref()).map(|(palette, connectivity)| crate::board_appearance::NetColors { palette, connectivity });
    let focus =
        connectivity.as_deref().and_then(|data| CopperFocus::new(data, state.tracks.route_contact(), out.net_probe.unwrap_or(highlighted_net)));
    let drag_ends = state.tracks.drag_active().then(|| drag_pad_contacts(project, &state.tracks, &state.hidden_layers));
    let copper_focused = focus.is_some() || drag_ends.is_some();
    let context = board::context_painter(&p, copper_focused);
    // Copper off the active layer is painted first: inactive fills, tracks and single-layer lands,
    // then the active fill, active tracks and the remaining pads.
    let dim_inactive = state.dim_inactive_layers();
    let pour_highlight = state.pour_inspector.active_highlight().filter(|hl| {
        project.zones().iter().any(|zone| zone.id == hl.zone && zone.on_layer(hl.layer)) && project.layers().iter().any(|layer| layer.id == hl.layer)
    });
    let fill_highlight = state.pour_inspector.active_canvas_highlight().filter(|hl| {
        let (zone, layer) = match *hl {
            crate::board_fills::Highlight::Pour(zone, layer) | crate::board_fills::Highlight::Island { zone, layer, .. } => (zone, layer),
        };
        project.zones().iter().any(|z| z.id == zone && z.on_layer(layer)) && project.layers().iter().any(|l| l.id == layer)
    });
    let fill_pass = |on_active| crate::board_fills::Pass { active: active_copper, on_active, dim_inactive, highlighted: fill_highlight };
    let zone_painter = if focus.is_some() { &p } else { &context };
    let mut pour_warnings =
        crate::board_fills::paint(zone_painter, rect, camera, project, &state.hidden_layers, appearance, palette, fill_pass(false), focus);
    // A transform committed in this frame is painted at its new pose. The engine applies it after
    // this pass, so painting the stored pose here would make the footprint spring back for a frame.
    // Tracks on its pads are painted where the move carries them.
    let shown = state.draft.clone().or_else(|| out.edit.clone());
    let shown = shown.as_ref();
    let carried = match shown.map(|draft| project.carried_tracks(&draft.footprint, draft.position, draft.rotation, draft.bottom)).transpose() {
        Ok(value) => value.unwrap_or_default(),
        Err(error) => {
            out.error = source.map(|source| (source, error));
            return out;
        }
    };
    let names = connectivity.as_ref().filter(|_| !state.hidden_layers.contains(crate::editor_view::NET_NAMES_KEY)).map(|data| &data.nets);
    let mut edit_guides = Vec::new();
    let mut paint_tracks = |pass: crate::board_tracks::Pass, labels: &mut board::TrackLabels| {
        crate::board_tracks::paint(
            ui,
            rect,
            camera,
            project,
            &state.tracks,
            state.active_layer.as_deref(),
            &state.hidden_layers,
            appearance,
            focus,
            drag_ends.as_ref(),
            &carried,
            names,
            net_colors,
            dim_inactive,
            pass,
            labels,
            hatch_unconfirmed_previews,
            state.preview_selection,
            &state.preview_tracks,
            &mut edit_guides,
        );
    };
    let mut track_labels = board::TrackLabels::new(p.clone());
    paint_tracks(crate::board_tracks::Pass::Inactive, &mut track_labels);
    let selected_reference = out.reference_pick.clone().or_else(|| out.selection.is_none().then(|| state.reference.selected.clone()).flatten());
    // Without IDs every net is unknown, which hides airwires only while the view shows chosen nets.
    let airwire_nets = match (&ratsnest, &connectivity) {
        (Some(ratsnest), Some(connectivity)) if style_airwires => Some(state.airwire_nets.get(ratsnest, connectivity)),
        _ => None,
    };
    let inspected_pads = crate::inspection_selection::pad_numbers(project.target, inspection.iter().chain(overlays.counterparts));
    let mut pad_outlines = Vec::new();
    let inks = PadInk {
        copper: color,
        net_colors,
        inspected: &inspected_pads,
        copper_focused,
        focus,
        drag_ends: drag_ends.as_ref(),
        collisions: state.tracks.routing_collisions(),
        end_pads: state.tracks.end_pads(),
        camera,
        rect,
        net_names: !state.hidden_layers.contains(crate::editor_view::NET_NAMES_KEY),
    };
    if active_copper.is_some() {
        lower_inactive_geometry(
            &p,
            rect,
            footprints,
            &mut projections,
            &colors,
            active_copper,
            active_side,
            |footprint| {
                shown.is_some_and(|draft| draft.footprint == footprint.id)
                    || state.reference_drag.as_ref().or(out.reference_edit.as_ref()).is_some_and(|draft| draft.footprint == footprint.id)
                    || (hatch_unconfirmed_previews
                        && ((state.preview_selection && state.selection.contains(&footprint.id)) || state.preview_footprints.contains(&footprint.id)))
            },
            |footprint| {
                state.selection.contains(&footprint.id) || selected_reference.as_ref() == Some(&footprint.id) || highlighted.contains(&footprint.id)
            },
            &inks,
            dim_inactive,
            &mut pad_outlines,
            &mut track_labels,
        );
        pour_warnings.extend(crate::board_fills::paint(
            zone_painter,
            rect,
            camera,
            project,
            &state.hidden_layers,
            appearance,
            palette,
            fill_pass(true),
            focus,
        ));
    }
    crate::board_drawing::paint(
        zone_painter,
        rect,
        camera,
        project,
        &mut state.zones,
        state.tracks.width_nm,
        &state.hidden_layers,
        appearance,
        palette,
        focus,
        hatch_unconfirmed_previews,
        state.preview_selection,
    );
    let dimensioned = crate::board_drawing::paint(
        &context,
        rect,
        camera,
        project,
        &mut state.drawing,
        state.tracks.width_nm,
        &state.hidden_layers,
        appearance,
        None,
        None,
        hatch_unconfirmed_previews,
        state.preview_selection,
    );
    // Preview the authored boundary even when its zone has no completed pour.
    let hovered = state.zones.browser_hover.and_then(|id| {
        let zone = project.zones().iter().find(|zone| zone.id == id)?;
        let layer = zone
            .layers
            .iter()
            .copied()
            .filter(|layer| !state.hidden_layers.contains(&layer.to_string()))
            .max_by_key(|layer| Some(*layer) == active_copper)?;
        Some(crate::board_panels::pour_inspector::PourKey { zone: id, layer })
    });
    let mut focused_island_bounds = None;
    if hovered.is_none()
        && let Some((entry, edges)) = state.pour_inspector.active_island_edges()
        && project.completed_zone_fill_identity().is_some_and(|(id, _)| id == entry.target.authority.identity)
        && let Some(layer) = project.layers().into_iter().find(|layer| layer.id == entry.target.key.layer)
    {
        let base = palette.and_then(|palette| palette.get(&entry.net_id)).copied().unwrap_or_else(|| appearance.color(project, &layer));
        let screen_edges: Vec<[egui::Pos2; 2]> = edges
            .iter()
            .map(|&[a, b]| {
                [
                    camera.screen(Point { x_nm: a[0].round() as i64, y_nm: a[1].round() as i64 }, rect),
                    camera.screen(Point { x_nm: b[0].round() as i64, y_nm: b[1].round() as i64 }, rect),
                ]
            })
            .collect();
        let marker = entry.location.map(|location| camera.screen(location, rect));
        board::island_highlight_edges(&p, &screen_edges, marker, base);
        focused_island_bounds = crate::board_fills::island_painted_rect(camera, rect, entry.bounds_nm, entry.location, &screen_edges);
    } else if let Some(hl) = hovered.or(pour_highlight)
        && let Some(zone) = project.zones().iter().find(|zone| zone.id == hl.zone && zone.on_layer(hl.layer))
        && let Some(layer) = project.layers().into_iter().find(|layer| layer.id == hl.layer)
    {
        let base = palette.and_then(|palette| palette.get(&zone.net)).copied().unwrap_or_else(|| appearance.color(project, &layer));
        let outer: Vec<_> = zone.points.iter().map(|pt| camera.screen(*pt, rect)).collect();
        board::pour_highlight_outline(&p, outer, base);
        for hole in &zone.holes {
            let ring: Vec<_> = hole.iter().map(|pt| camera.screen(*pt, rect)).collect();
            board::pour_highlight_outline(&p, ring, base);
        }
    }
    if let Some(preview) = outline_preview {
        crate::board_outline_corners::paint_canvas_preview(&p, rect, camera, preview);
    }
    paint_tracks(crate::board_tracks::Pass::Active, &mut track_labels);
    if (!state.hidden_layers.contains(crate::editor_view::RATSNEST_KEY) || selected_reference.is_some())
        && let Some(ratsnest) = &ratsnest
    {
        let draft = shown.and_then(|draft| footprints.iter().find(|footprint| footprint.id == draft.footprint).map(|footprint| (draft, footprint)));
        let overlay = !state.hidden_layers.contains(crate::editor_view::RATSNEST_KEY);
        let catalog = project.net_classes();
        let has_class_style = !state.ratsnest_classes.is_default();
        let has_class_filter = state.ratsnest_classes.has_hidden_filter();
        let mut class_cache = BTreeMap::<uuid::Uuid, Vec<uuid::Uuid>>::new();
        // Selected references always draw their own footprint's airwires even when hidden or when
        // the Ratsnest overlay is off, so live preview builds must not skip those nets.
        let selected_reference_nets: Option<Option<BTreeSet<usize>>> = selected_reference.as_deref().map(|ref_id| {
            footprints.iter().find(|fp| fp.id == ref_id).map(|ref_fp| {
                let mut nets = BTreeSet::new();
                nets.extend(ref_fp.pads.iter().filter_map(|pad| pad.net_membership));
                if let Some(conn) = connectivity.as_deref() {
                    nets.extend(ref_fp.pads.iter().filter_map(|pad| conn.pad_membership(ref_id, &pad.number)));
                }
                nets.extend(ratsnest.lines.iter().filter(|line| line.from.footprint == ref_id || line.to.footprint == ref_id).map(|line| line.net));
                nets
            })
        });
        let net_needs_live_build = |net_idx: usize,
                                    ratsnest_nets: &crate::editor_view::RatsnestNets,
                                    ratsnest_classes: &crate::editor_view::RatsnestClasses,
                                    class_cache: &mut BTreeMap<uuid::Uuid, Vec<uuid::Uuid>>|
         -> bool {
            let needed_by_selected = match &selected_reference_nets {
                None => false,
                Some(Some(nets)) => nets.contains(&net_idx),
                Some(None) => true,
            };
            if needed_by_selected {
                return true;
            }
            if !overlay {
                return false;
            }
            if !style_airwires {
                return true;
            }
            let net_id = connectivity.as_deref().and_then(|conn| conn.membership_net(net_idx));
            if ratsnest_nets.hides(net_id) {
                return false;
            }
            if has_class_filter {
                let classes = net_id.map(|id| class_cache.entry(id).or_insert_with(|| project.net_class_ids(id)).as_slice()).unwrap_or(&[]);
                if ratsnest_classes.hides(classes) {
                    return false;
                }
            }
            true
        };

        // Build live airwire overrides when routing a track or dragging a footprint so MST
        // topology updates immediately before the edit is committed. Only substitute live route
        // airwires when the track painter will actually paint the draft on this frame.
        let route_draft_visible = route.consumed && state.tracks.route_draft_visible(&response);
        let live_route_lines = if route_draft_visible && let (Some(preview), Some(conn)) = (state.tracks.live_route_preview(), connectivity.as_ref())
        {
            // Opposite-side pads can share a centre. Keep the layer-aware snap's identity.
            let routed_net = match state.tracks.route_contact() {
                Some(crate::board_appearance::RouteContact::Copper(id)) => conn.copper_membership(id),
                Some(crate::board_appearance::RouteContact::Pad { membership, footprint, number, .. }) => {
                    membership.or_else(|| conn.pad_membership(footprint, number))
                }
                None => None,
            };
            routed_net.filter(|&net_idx| net_needs_live_build(net_idx, &state.ratsnest_nets, &state.ratsnest_classes, &mut class_cache)).and_then(
                |net_idx| {
                    let head = preview.tip;
                    state.live_ratsnest_cache.route_lines(project, source, conn, net_idx, preview).map(|lines| (net_idx, head, lines))
                },
            )
        } else {
            state.live_ratsnest_cache.clear_route();
            None
        };

        let live_move_lines = if let Some((draft, footprint)) = draft {
            let affected_nets = state.live_ratsnest_cache.move_affected_nets(project, source, connectivity.as_ref(), footprint, draft, ratsnest);
            let visible_nets: Vec<usize> = affected_nets
                .iter()
                .copied()
                .filter(|&net_idx| net_needs_live_build(net_idx, &state.ratsnest_nets, &state.ratsnest_classes, &mut class_cache))
                .collect();
            if visible_nets.is_empty() {
                None
            } else {
                state
                    .live_ratsnest_cache
                    .move_lines(project, source, connectivity.as_ref(), &footprint.id, draft, &visible_nets)
                    .map(|lines| (visible_nets, lines))
            }
        } else {
            state.live_ratsnest_cache.clear_move();
            None
        };

        let mut paint_line =
            |line: &pcbcraft_engine::board::ratsnest::Airwire, net_id: Option<uuid::Uuid>, transform_draft: bool, emphasized: bool| {
                let selected = airwire_selected(line, selected_reference.as_deref());
                let classes = if has_class_style {
                    net_id.map(|id| class_cache.entry(id).or_insert_with(|| project.net_class_ids(id)).as_slice()).unwrap_or(&[])
                } else {
                    &[]
                };
                let hidden = || style_airwires && (state.ratsnest_nets.hides(net_id) || (has_class_filter && state.ratsnest_classes.hides(classes)));
                if !airwire_drawn(overlay, selected, hidden) {
                    return;
                }
                let at = |endpoint: &pcbcraft_engine::board::ratsnest::Endpoint| {
                    let point = match draft {
                        Some((draft, footprint)) if transform_draft && endpoint.footprint == footprint.id => {
                            preview_point(endpoint.position, footprint.position, footprint.rotation, footprint.bottom, draft)
                        }
                        _ => endpoint.position,
                    };
                    camera.screen(point, rect)
                };
                if selected {
                    let painter = if drag_ends.is_some() { &context } else { &p };
                    board::selected_airwire(painter, at(&line.from), at(&line.to));
                } else {
                    let class_color = if has_class_style { state.ratsnest_classes.color(classes, catalog) } else { None };
                    let painter = if emphasized { &p } else { &context };
                    board::airwire_with_color(painter, at(&line.from), at(&line.to), class_color);
                }
            };

        for (index, line) in ratsnest.lines.iter().enumerate() {
            if live_route_lines.as_ref().is_some_and(|(net_idx, ..)| line.net == *net_idx) {
                continue;
            }
            if live_move_lines.as_ref().is_some_and(|(nets, _)| nets.binary_search(&line.net).is_ok()) {
                continue;
            }
            let net_id = airwire_nets.as_ref().and_then(|nets| nets.get(index).copied().flatten());
            paint_line(line, net_id, live_move_lines.is_none(), false);
        }
        if let Some((_, head, lines)) = &live_route_lines {
            // The dashed alignment line stands in for the airwire from the route's head to the same pad, which
            // would fill its gaps. The head can be a few frames behind the pointer the dashed line ends at.
            let aligned = state.tracks.alignment(&response).map(|[pad, _]| pad);
            let covered = |line: &&pcbcraft_engine::board::ratsnest::Airwire| {
                let ends = [line.from.position, line.to.position];
                aligned.is_some_and(|pad| ends == [pad, *head] || ends == [*head, pad])
            };
            for line in lines.iter().filter(|line| !covered(line)) {
                let net_id = connectivity.as_deref().and_then(|conn| conn.airwire_net(line));
                paint_line(line, net_id, false, true);
            }
        }
        if let Some((_, lines)) = &live_move_lines {
            for line in lines.iter() {
                let net_id = connectivity.as_deref().and_then(|conn| conn.airwire_net(line));
                paint_line(line, net_id, false, false);
            }
        }
    } else if state.force_vectors_visible() && ratsnest.is_some() && shown.is_some() {
        state.live_ratsnest_cache.clear_route();
    } else {
        state.live_ratsnest_cache.clear();
    }
    let (mut openings, mut slots) = (Vec::new(), Vec::new());
    let mut test_points = crate::board_test_points::rings::Rings::new(project, state, overlays.test_points.map(|edit| edit.purpose()));
    let marquee = state.box_drag.as_ref().and_then(|drag| {
        let release = pointer_release(&response, drag.button);
        let pointer = rect.clamp(release.or_else(|| ui.input(|i| i.pointer.interact_pos()))?);
        let window = egui::Rect::from_two_pos(drag.start, pointer);
        let crossing = pointer.x < drag.start.x;
        let mut hits = geometry_for_box(project, camera, rect, state, filters, window, crossing);
        hits.footprints = footprints_for_box(footprints, &hit_bounds, window, crossing, filters);
        Some((window, crossing, hits, release.is_some()))
    });
    for (footprint, (projected_pads, projected_graphics, projected_bounds, lowered)) in footprints.iter().zip(projections) {
        let pose = shown.filter(|d| d.footprint == footprint.id);
        let reference = state.reference_drag.as_ref().or(out.reference_edit.as_ref()).filter(|draft| draft.footprint == footprint.id);
        let mut footprint = std::borrow::Cow::Borrowed(footprint);
        if let Some(draft) = pose {
            let footprint = footprint.to_mut();
            preview(footprint, draft, project.setup());
            refresh_preview_readability(footprint, project, reference.is_none());
        }
        if let Some(draft) = reference {
            let footprint = footprint.to_mut();
            footprint.reference_offset = draft.offset;
            footprint.reference_text = draft.appearance.clone();
            if footprint.physical_reference {
                let reference = project.reference_preview(footprint, draft.offset);
                footprint.graphics.retain(|graphic| !graphic.reference);
                footprint.graphics.extend(reference);
            }
        }
        let center = camera.screen(footprint.position, rect);
        let (mut pads, graphics, bounds) = if pose.is_some() || reference.is_some() {
            let (pads, graphics) = drawing(&footprint, camera, rect, visible, &colors);
            let bounds = visible_footprint_bounds(&footprint, &pads, &graphics, camera, rect);
            (pads, graphics, bounds)
        } else {
            (projected_pads, projected_graphics, projected_bounds)
        };
        let editor_label = editor_reference(&footprint, camera, rect, project.silkscreen().text_readability);
        let label_visible = rect.intersects(bounds)
            || if footprint.physical_reference {
                graphics.iter().any(|graphic| graphic.reference && rect.intersects(graphic.bounds()))
            } else {
                rect.intersects(board::footprint_reference_bounds(&p, bounds, editor_label))
            };
        if (pads.is_empty() && !lowered && graphics.is_empty() && footprint.non_plated_holes.is_empty() && footprint.mechanical_slots.is_empty())
            || !label_visible
        {
            continue;
        }
        // Lands lowered beneath the tracks are already painted; a previewed footprint is the
        // working object and keeps full strength on top, as dragged tracks do.
        inks.apply(&footprint, &mut pads, false, &mut pad_outlines);
        if let Some(rings) = &mut test_points {
            rings.footprint(project, &footprint, state, camera, rect);
        }
        let reference_bounds = reference_bounds(&p, camera, rect, project, state, &footprint, bounds, appearance);
        let selected = selected_reference.as_ref() == Some(&footprint.id);
        let selected_footprint = state.selection.contains(&footprint.id) || pose.is_some() || selected;
        let emphasized = highlighted.contains(&footprint.id);
        let reference_color = graphics.iter().find(|graphic| graphic.reference).map_or_else(
            || pcbcraft_chrome::canvas_scheme::active().text,
            |graphic| graphic.color.unwrap_or_else(|| board::graphic_color(graphic.style)),
        );
        if selected {
            board::reference_owner_link(&p, reference_bounds, center, reference_color);
        }
        for pad in &pads {
            if let Some(corners) = pad.copper {
                track_labels.cover_rect(Rect::from_points(&corners));
            }
        }
        let reference_overview = if pose.is_none() && reference.is_none() {
            overview_reference(&p, &footprint, &graphics, camera, selected_footprint || emphasized, project.silkscreen().text_readability)
        } else {
            None
        };
        let reference_preview = reference.is_some();
        let preview_footprint = pose.is_some()
            || (state.preview_selection && state.selection.contains(&footprint.id))
            || state.preview_footprints.contains(&footprint.id);
        let fp_state = board::PreviewState::commit(hatch_unconfirmed_previews && preview_footprint);
        let ref_state = board::PreviewState::commit(hatch_unconfirmed_previews && (preview_footprint || reference_preview));
        board::footprint_in_bounds_with_reference_state(
            &p,
            &pads,
            &graphics,
            editor_label,
            center,
            color,
            selected_footprint,
            emphasized,
            copper_focused,
            bounds,
            reference_overview,
            Some(&mut slots),
            fp_state,
            ref_state,
        );
        collect_openings(&mut openings, &mut slots, &footprint, camera, rect, state.selection.contains(&footprint.id), fp_state);
        let reference_hovered =
            reference_enabled && selectable(&footprint) && response.hover_pos().is_some_and(|pointer| reference_bounds.contains(pointer));
        if reference_preview && hatch_unconfirmed_previews && !footprint.physical_reference {
            board::reference_outline_with_state(
                &p,
                reference_bounds,
                selected || reference_preview,
                reference_color,
                board::PreviewState::CommitHatched,
            );
        } else if selected || reference_hovered {
            board::reference_outline(&p, reference_bounds, selected, reference_color);
        }
    }
    p.extend(edit_guides);
    let mechanical_context = if drag_ends.is_some() { &context } else { &p };
    paint_openings(&p, mechanical_context, openings);
    if let Some(mut rings) = test_points {
        rings.vias(project, state, camera, rect);
        rings.paint(mechanical_context);
    }
    for (at, focused) in overlays.drc {
        let at = camera.screen(*at, rect);
        if rect.contains(at) {
            board::drc_marker(mechanical_context, at, *focused);
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(location) = overlays.reference {
        paint_reference_location(&p, camera, rect, project, location);
    }
    if let Some(edit) = overlays.test_points {
        edit.paint_canvas(&p, rect, camera);
    }
    if let Some(review) = overlays.fanout {
        review.paint_canvas(&p, rect, camera, &state.hidden_layers);
    }
    if let Some(review) = overlays.straighten {
        review.paint_canvas(&p, rect, camera, &state.hidden_layers);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(compare) = &overlays.compare {
        compare.paint(&p, camera, rect, &state.hidden_layers);
    }
    if let Some((window, crossing, hits, released)) = marquee
        && let Some(drag) = &state.box_drag
    {
        pcbcraft_chrome::selection::board_marquee(&p, window, crossing, hits.len());
        if released {
            let excluded = if enabled && hits.is_empty() {
                excluded_in_box(project, camera, rect, state, footprints, &hit_bounds, window, crossing, filters)
            } else {
                Vec::new()
            };
            if enabled {
                out.items = Some(combine_box(&drag.base, hits, drag.add, drag.toggle));
            }
            state.box_drag = None;
            state.filter_hint = filters.excluded_hint(crate::editor_view::Workspace::Board, excluded);
        } else if !ui.input(|i| i.pointer.button_down(drag.button)) {
            state.box_drag = None;
        }
    }
    crate::board_tracks::paint_loop_removal_preview(&p, rect, camera, project, &mut state.tracks);
    if route.consumed {
        crate::board_tracks::paint_draft(
            &p,
            &response,
            camera,
            project,
            &mut state.tracks,
            state.active_layer.as_deref(),
            appearance,
            active_route_connectivity,
            hatch_unconfirmed_previews,
        );
    }
    crate::board_tracks::paint_collisions(&p, rect, camera, project, &state.tracks, &state.hidden_layers);
    if !pad_outlines.is_empty() {
        p.extend(pad_outlines);
    }
    // Force vectors are advice over the placed parts, from each footprint's origin to where its
    // airwires would be shortest. A footprint being moved shows its live airwires instead.
    if state.force_vectors_visible()
        && let Some(ratsnest) = &ratsnest
    {
        let draft_footprint = shown.map(|draft| draft.footprint.as_str());
        let forces = state.placement_forces(project, ratsnest, footprints, draft_footprint);
        // A single-part draft leaves the accepted ratsnest unchanged. Stationary parts on any
        // net affected by the draft would otherwise keep stale arrows pointing at the old pose,
        // unlike those in a group preview.
        let mut dependents = BTreeSet::new();
        if let Some(draft) = shown {
            if let Some(footprint) = footprints.iter().find(|footprint| footprint.id == draft.footprint) {
                let affected = state.live_ratsnest_cache.move_affected_nets(project, source, connectivity.as_ref(), footprint, draft, ratsnest);
                if !affected.is_empty() {
                    for line in &ratsnest.lines {
                        if affected.binary_search(&line.net).is_ok() {
                            dependents.insert(line.from.footprint.as_str());
                            dependents.insert(line.to.footprint.as_str());
                        }
                    }
                    let conn = connectivity.as_deref();
                    for fp in footprints {
                        if fp.pads.iter().any(|pad| {
                            let hit = |net| affected.binary_search(&net).is_ok();
                            pad.net_membership.is_some_and(hit) || conn.and_then(|c| c.pad_membership(&fp.id, &pad.number)).is_some_and(hit)
                        }) {
                            dependents.insert(fp.id.as_str());
                        }
                    }
                }
            } else {
                state.live_ratsnest_cache.clear_move();
                for line in &ratsnest.lines {
                    if line.from.footprint == draft.footprint {
                        dependents.insert(line.to.footprint.as_str());
                    } else if line.to.footprint == draft.footprint {
                        dependents.insert(line.from.footprint.as_str());
                    }
                }
            }
        }
        for force in forces.iter() {
            if force.length_nm == 0 || state.is_moving_footprint(draft_footprint, &force.footprint) || dependents.contains(force.footprint.as_str()) {
                continue;
            }
            board::force_vector(&p, camera.screen(force.position, rect), camera.screen(force.target, rect));
        }
    }
    // Dimensions follow a moved footprint's shown pose, as its airwires do.
    let moved = shown.and_then(|draft| Some((draft, footprints.iter().find(|footprint| footprint.id == draft.footprint)?)));
    let pose =
        |point| moved.map_or(point, |(draft, footprint)| preview_point(point, footprint.position, footprint.rotation, footprint.bottom, draft));
    crate::board_dimensions::paint(
        &p,
        rect,
        camera,
        project,
        state,
        unit,
        moved.map(|(draft, _)| (draft.footprint.as_str(), &pose as &dyn Fn(Point) -> Point)),
    );
    // A tied capacitor shows how far it is from its pins while it or its part is selected or moved.
    let shown_at = |footprint: &FootprintView<'static>| {
        let draft = shown.filter(|draft| draft.footprint == footprint.id)?;
        let mut footprint = footprint.clone();
        preview(&mut footprint, draft, project.setup());
        Some(footprint)
    };
    crate::decoupling_ties::paint(&p, rect, camera, unit, project.decoupling_shown(footprints, &state.selection, shown_at));
    crate::board_measure::paint(ui, rect, camera, project, &state.measure, unit);
    crate::board_dimension::paint(ui, rect, camera, &state.dimension);
    if focused_island_bounds.is_none()
        && let Some(entry) = state.pour_inspector.active_island()
        && project.completed_zone_fill_identity().is_some_and(|(id, _)| id == entry.target.authority.identity)
    {
        focused_island_bounds = crate::board_fills::island_painted_rect(camera, rect, entry.bounds_nm, entry.location, &[]);
    }
    crate::board_fills::legend(&p, rect, &pour_warnings, focused_island_bounds, overlays.canvas_cards);
    if footprints.is_empty()
        && project.zones().is_empty()
        && project.drawings().is_empty()
        && project.tracks().is_empty()
        && project.arc_tracks().is_empty()
        && project.vias().is_empty()
        && state.zones.tool.is_none()
        && state.zones.source().is_none()
        && state.drawing.tool.is_none()
        && !state.tracks.busy()
        && state.placement.is_none()
    {
        board::empty(&p, rect);
    }
    out.placement = place_group(
        ui,
        &response,
        project,
        camera,
        state,
        source,
        appearance,
        placement_enabled,
        visible,
        color,
        rotation,
        hatch_unconfirmed_previews,
    );
    if let Some(source) = source.filter(|_| idle && state.context_menu_allowed && !crate::board_clipboard::busy(state)) {
        if let Some(pointer) = routed.or_else(|| response.secondary_clicked().then(|| response.interact_pointer_pos()).flatten()) {
            state.vertex_menu = {
                [(&state.zones, filters.zones), (&state.drawing, filters.graphics)]
                    .into_iter()
                    .filter(|(_, selectable)| *selectable)
                    .find_map(|(outline, _)| crate::board_drawing::vertex_menu(outline, project, &state.hidden_layers, pointer, camera, rect, source))
            };
            use pcbcraft_engine::board::connectivity_selection::Target;
            let layers = (&state.hidden_layers, &colors);
            let all_copper = crate::board_tracks::Kinds::ALL;
            let pad = crate::inspection_selection::pads_at(project, footprints, &hit_bounds, camera, rect, pointer, layers).next();
            let target = pad
                .map(Target::from)
                .or_else(|| {
                    crate::board_tracks::copper_at(pointer, camera, rect, project, layers.0, all_copper, state.active_layer.as_deref())
                        .map(|id| Target::Copper { id })
                })
                .or_else(|| {
                    crate::board_drawing::edge_choices(&state.zones, project, layers.0, pointer, camera, rect).next().map(|id| Target::Copper { id })
                })
                .or_else(|| highlighted_net.map(|index| Target::Net { index }));
            state.connectivity_menu = target.map(|target| (source, target));
            state.ratsnest_menu = None;
            if ratsnest.is_some()
                && let Ok(connectivity) = state.copper_connectivity(project, Some(source), true)
            {
                let drawn = DrawnAirwires {
                    ratsnest: ratsnest.as_deref(),
                    overlay: !state.hidden_layers.contains(crate::editor_view::RATSNEST_KEY),
                    selected: selected_reference.as_deref(),
                };
                let target = ratsnest_target(
                    project,
                    footprints,
                    &hit_bounds,
                    camera,
                    rect,
                    pointer,
                    (&state.hidden_layers, &colors),
                    state.active_layer.as_deref(),
                    (&*connectivity, drawn, &state.ratsnest_nets, &state.ratsnest_classes),
                );
                state.ratsnest_menu = target.map(|target| (source, target));
            }
        }
        let mut ratsnest_change = None;
        pcbcraft_chrome::menu::named_context_with_click(&response, format!("canvas_menu:{}:board", source.view().0), routed, |ui| {
            use crate::board_clipboard::Action;
            use pcbcraft_chrome::{menu::MenuItem, workspace::ToolIcon};
            if let Some(menu) = &state.vertex_menu {
                let (outline, selectable, edit) = if menu.zone() {
                    (&state.zones, filters.zones, &mut out.zone_edit)
                } else {
                    (&state.drawing, filters.graphics, &mut out.drawing_edit)
                };
                if let Some(command) = menu.show(ui, source, outline, &state.hidden_layers, selectable) {
                    *edit = Some(command);
                    out.vertex_menu_edit = true;
                    return;
                }
                if let Some(request) = menu.show_chamfer(ui, source, outline, &state.hidden_layers, selectable) {
                    out.outline_corners = Some(request);
                    out.vertex_menu_edit = true;
                    return;
                }
            }
            if let Some((owner, target)) = &state.properties_menu
                && *owner == source
            {
                if MenuItem::new(target.menu_label()).tool_icon(ToolIcon::Settings).show(ui) {
                    out.properties = Some(target.clone());
                    return;
                }
                if let Some(library) = library
                    && let Some(id) = target.footprint()
                {
                    let refusal = if state.selection.contains(&id) && crate::board_clipboard::single_footprint(state).is_none() {
                        Some("Select one footprint first.".to_owned())
                    } else {
                        library.footprint(project, &id).err()
                    };
                    if crate::library_editors::placed::menu_row(ui, pcbcraft_engine::authoring::Kind::Footprint, refusal.as_deref()) {
                        out.library_footprint = Some(id);
                        return;
                    }
                }
                pcbcraft_chrome::menu::separator(ui);
            }
            if let Some((owner, target)) = &state.connectivity_menu
                && *owner == source
            {
                let label = if matches!(target, pcbcraft_engine::board::connectivity_selection::Target::Net { .. }) {
                    "Select Whole Net"
                } else {
                    "Select Connected Copper"
                };
                if MenuItem::new(label).show(ui) {
                    out.connected = Some(target.clone());
                    return;
                }
            }
            if let Some(params) = crate::board_fanout::selection(state, project.target, inspection)
                && MenuItem::new("Fan out to planes").show(ui)
            {
                out.fanout = Some(params);
                return;
            }
            if let Some((owner, object)) = &state.test_point_menu
                && *owner == source
            {
                if let Some(mut params) = crate::board_test_points::marks::menu(ui, source.view(), object, project, footprints, active_side) {
                    params["expected_revision"] = serde_json::json!(source.revision);
                    out.track_edit = Some(crate::board_drawing::Command::new(source, pcbcraft_engine::SET_TEST_POINT, params));
                    return;
                }
                pcbcraft_chrome::menu::separator(ui);
            }
            if let Some((owner, target)) = &state.ratsnest_menu
                && *owner == source
            {
                ratsnest_change = ratsnest_menu(ui, source.view(), target, &state.ratsnest_nets, &state.ratsnest_classes);
                if ratsnest_change.is_some() {
                    return;
                }
                pcbcraft_chrome::menu::separator(ui);
            }
            if filters.zones
                && let Some(action) = crate::board_zones::menu(ui, project, &state.zones, &state.hidden_layers, source, unit)
            {
                match action {
                    crate::board_zones::MenuAction::Run(command) => {
                        out.zone_edit = Some(*command);
                        out.vertex_menu_edit = true;
                    }
                    crate::board_zones::MenuAction::Draw(zone, reshape) => {
                        let layer = state.active_layer.clone();
                        state.zones.start_reshape(zone, reshape, source, layer);
                    }
                }
                return;
            }
            let matching = state.matching_menu.as_ref().is_some_and(|(owner, _)| *owner == source);
            let zones = !state.zones.selection().is_empty();
            let portable = !zones && (!state.selection.is_empty() || !state.tracks.selected.is_empty() || !state.drawing.selection().is_empty());
            let copy_key = keymap.display_or_empty(crate::keymap::EDIT_COPY);
            let cut_key = keymap.display_or_empty(crate::keymap::EDIT_CUT);
            let paste_key = keymap.display_or_empty(crate::keymap::EDIT_PASTE);
            let paste_options_key = keymap.display_or_empty(crate::keymap::EDIT_PASTE_OPTIONS);
            let duplicate_key = keymap.display_or_empty(crate::keymap::EDIT_DUPLICATE);
            let select_all_key = keymap.display_or_empty(crate::keymap::EDIT_SELECT_ALL);
            // Clipboard rows share the schematic ribbon's sheet glyph; Delete matches the ribbon's.
            out.clipboard = [
                ("Copy", ToolIcon::Sheet, copy_key.as_str(), Action::Copy, portable),
                ("Cut", ToolIcon::Sheet, cut_key.as_str(), Action::Cut, portable),
                ("Paste", ToolIcon::Sheet, paste_key.as_str(), Action::Paste, true),
                ("Paste Options…", ToolIcon::Sheet, paste_options_key.as_str(), Action::Options, true),
                ("Duplicate", ToolIcon::Sheet, duplicate_key.as_str(), Action::Duplicate, portable),
                ("Delete", ToolIcon::Delete, "Del", Action::Delete, portable || zones),
                ("Select all", ToolIcon::Select, select_all_key.as_str(), Action::SelectAll, true),
                ("Select matching…", ToolIcon::Select, "", Action::SelectMatching, matching),
            ]
            .into_iter()
            .find_map(|(label, icon, key, action, available)| {
                let row = MenuItem::new(label).tool_icon(icon).shortcut(key).enabled(available);
                if matches!(action, Action::Delete) { row.danger() } else { row }.show(ui).then_some(action)
            });
        });
        // The same view-local handler as the Net Inspector and `view.set_ratsnest_net`.
        if let Some(change) = ratsnest_change {
            let show_all = matches!(change, crate::editor_view::RatsnestChange::All);
            match state.ratsnest_nets.apply(change) {
                Ok(_) => {
                    if show_all {
                        state.ratsnest_classes.show_all();
                    }
                    out.clears_message = Some(source);
                }
                Err(error) => out.error = Some((source, error)),
            }
        }
    }
    if let Some(drawing) = dimensioned {
        let editable = drawing_enabled
            && filters.graphics
            && !overlays.read_only
            && state.drawing.source().is_none()
            && out.drawing_edit.is_none()
            && state.drawing.tool.is_none()
            && outline_preview.is_none();
        state.drawing.dimensions.show(ui, &response, camera, project, &drawing, unit, source.filter(|_| editable), edge.handle, &mut out);
    } else {
        state.drawing.dimensions = Default::default();
    }
    if state.draft.is_some() || state.placement.is_some() || state.reference_drag.is_some() {
        response.on_hover_cursor(egui::CursorIcon::Grabbing);
    }
    out
}

/// At overview scales, draw ordinary references as atlas text at their ink's
/// center. Detailed, edited and mirrored lettering keeps its physical strokes.
fn overview_reference(
    painter: &egui::Painter,
    footprint: &FootprintView<'_>,
    graphics: &[board::GraphicDrawing],
    camera: &Camera,
    emphasized: bool,
    readability: pcbcraft_engine::board::silkscreen::TextReadability,
) -> Option<egui::Shape> {
    let appearance = &footprint.reference_appearance;
    let height = camera.unit_step() * appearance.size.height_nm as f32 / pcbcraft_engine::schematic::GRID_NM as f32;
    if height >= 48.
        || emphasized
        || footprint.reference_text.is_some()
        || footprint.reference_offset != pcbcraft_engine::board::DEFAULT_REFERENCE_OFFSET
        || footprint.bottom != camera.mirrored()
    {
        return None;
    }
    let mut lettering = graphics.iter().filter(|graphic| graphic.reference);
    let first = lettering.next()?;
    if height < 4. {
        return Some(egui::Shape::Noop);
    }
    let bounds = lettering.fold(first.bounds(), |bounds, graphic| bounds.union(graphic.bounds()));
    let base = first.color.unwrap_or_else(|| board::graphic_color(first.style));
    let color = base;
    let angle = overview_reference_angle(footprint.rotation, camera.mirrored(), appearance.rotation, footprint.bottom, readability);
    let font = egui::FontId::monospace(height.round().max(5.));
    let galley = pcbcraft_chrome::canvas_text::layout_no_wrap(painter, appearance.text.clone(), font, color);
    let at = bounds.center() - galley.rect.center().to_vec2();
    Some(egui::epaint::TextShape::new(at, galley, color).with_angle_and_anchor(angle, egui::Align2::CENTER_CENTER).into())
}

/// Screen angle (radians, egui clockwise) of overview reference text: the part's turn as seen
/// through the camera, less the text's local turn, plus a half turn when the board's text
/// readability setting flips this designator, exactly as Gerber and assembly drawings do.
fn overview_reference_angle(
    footprint_rotation: u16,
    mirrored: bool,
    local_rotation: u16,
    bottom: bool,
    readability: pcbcraft_engine::board::silkscreen::TextReadability,
) -> f32 {
    let view_rotation = f32::from(footprint_rotation) * if mirrored { 1. } else { -1. };
    let flip = if readability.flips_footprint_text(footprint_rotation, bottom, local_rotation) { 180. } else { 0. };
    (view_rotation - f32::from(local_rotation) + flip).to_radians()
}

/// Preview a new group using engine-resolved geometry. Until a click commits, cancellation,
/// focus loss or stale input discards only presentation state, retaining assignments. Inert render
/// passes retain the handoff but cannot commit it; opening a modal cancels gestures at the host.
#[allow(clippy::too_many_arguments)]
fn place_group(
    ui: &mut Ui,
    response: &egui::Response,
    project: BoardView<'_>,
    camera: &Camera,
    state: &mut BoardState,
    source: Option<ViewInput>,
    appearance: &crate::board_appearance::Appearance,
    enabled: bool,
    visible: bool,
    color: egui::Color32,
    rotation: u16,
    hatch_unconfirmed_previews: bool,
) -> Option<Placement> {
    let mut placement = state.placement.take()?;
    if Some(placement.source) != source {
        return None;
    }
    if placement.handoff && !ui.input(|input| input.focused) {
        state.placement = Some(placement);
        return None;
    }
    if secondary_pressed_here(response) || ui.input(|i| i.events.iter().any(|event| matches!(event, egui::Event::WindowFocused(false)))) {
        return None;
    }
    if !enabled {
        state.placement = Some(placement);
        return None;
    }
    placement.handoff = false;
    placement.rotation = (placement.rotation + rotation) % 360;
    if let Some(pointer) = ui.input(|i| i.pointer.hover_pos()).filter(|p| response.rect.contains(*p)) {
        placement.position = camera.snap(pointer, response.rect);
    }
    let transform = |point: Point| {
        let (x, y) = rotate(point.x_nm - placement.origin.x_nm, point.y_nm - placement.origin.y_nm, (placement.rotation / 90) as u8);
        Point { x_nm: placement.position.x_nm + x, y_nm: placement.position.y_nm + y }
    };
    if let Some(board) = placement.candidate.board_view(project.target) {
        let components: BTreeSet<_> = placement.components.iter().map(String::as_str).collect();
        let ids: BTreeSet<_> = board.footprints().filter(|f| components.contains(f.component.as_str())).map(|f| f.id).collect();
        if !state.hidden_layers.contains(crate::editor_view::RATSNEST_KEY)
            && let Ok(ratsnest) = board.ratsnest()
        {
            for line in ratsnest.lines.iter().filter(|line| ids.contains(&line.from.footprint) || ids.contains(&line.to.footprint)) {
                let point = |endpoint: &pcbcraft_engine::board::ratsnest::Endpoint| {
                    if ids.contains(&endpoint.footprint) { transform(endpoint.position) } else { endpoint.position }
                };
                pcbcraft_chrome::board::airwire(
                    ui.painter(),
                    camera.screen(point(&line.from), response.rect),
                    camera.screen(point(&line.to), response.rect),
                );
            }
        }
        let colors = FootprintColors::new(appearance, board, state.active_layer.as_deref(), &state.hidden_layers);
        let (mut openings, mut slots) = (Vec::new(), Vec::new());
        for mut footprint in board.footprints().filter(|f| ids.contains(&f.id)) {
            for pad in &mut footprint.pads {
                pad.transform_default_land(transform, placement.rotation, false);
                if let Some(stack) = &mut pad.stack {
                    stack.transform(transform, |layer| layer, placement.rotation, false);
                }
                pad.plated_slot = pad.plated_slot.map(|slot| slot.map_cap_centres(transform));
            }
            transform_preview_artwork(&mut footprint, transform);
            for hole in &mut footprint.non_plated_holes {
                hole.center = transform(hole.center);
            }
            for slot in &mut footprint.mechanical_slots {
                *slot = slot.map_cap_centres(transform);
            }
            footprint.position = transform(footprint.position);
            footprint.rotation = placement.rotation;
            refresh_preview_readability(&mut footprint, board, true);
            let (mut pads, graphics) = drawing(&footprint, camera, response.rect, visible, &colors);
            if state.hidden_layers.contains(crate::editor_view::NET_NAMES_KEY) {
                for pad in &mut pads {
                    pad.net = None;
                }
            }
            let bounds = visible_footprint_bounds(&footprint, &pads, &graphics, camera, response.rect);
            if !bounds.is_positive() {
                continue;
            }
            let preview_state = board::PreviewState::commit(hatch_unconfirmed_previews);
            pcbcraft_chrome::board::footprint_in_bounds_with_state(
                ui.painter(),
                &pads,
                &graphics,
                editor_reference(&footprint, camera, response.rect, board.silkscreen().text_readability),
                camera.screen(footprint.position, response.rect),
                color,
                true,
                false,
                false,
                bounds,
                None,
                Some(&mut slots),
                preview_state,
            );
            collect_openings(&mut openings, &mut slots, &footprint, camera, response.rect, true, preview_state);
        }
        paint_openings(ui.painter(), ui.painter(), openings);
    }
    if response.clicked() && response.contains_pointer() {
        return Some(placement);
    }
    state.placement = Some(placement);
    None
}

/// Select only visible footprint bounds, sharing the exact geometry used for click picking.
/// A window requires full containment; crossing requires overlap. Empty hidden bounds never hit.
/// `bounds` must contain one entry per footprint in the same order.
fn footprints_for_box(
    footprints: &[FootprintView<'_>],
    bounds: &[egui::Rect],
    window: egui::Rect,
    crossing: bool,
    filters: crate::selection_filters::Filters,
) -> BTreeSet<String> {
    footprints
        .iter()
        .zip(bounds)
        .filter(|(footprint, bounds)| {
            filters.footprints
                && filters.permits_lock(footprint.locked)
                && bounds.is_positive()
                && if crossing { window.intersects(**bounds) } else { window.contains_rect(**bounds) }
        })
        .map(|(footprint, _)| footprint.id.clone())
        .collect()
}

/// The filter row that left out one object of an allowed or excluded kind: the kind's own row
/// when it is off, otherwise Locked objects for a locked object.
fn excluded_row(kind_selectable: bool, key: &'static str, locked: bool, filters: crate::selection_filters::Filters) -> Option<&'static str> {
    if !kind_selectable {
        Some(key)
    } else if locked && !filters.include_locked {
        Some("include_locked")
    } else {
        None
    }
}

/// Name the filter rows that leave out objects under `pointer`, for the status-bar hint after a
/// click that selected nothing. It uses the click's own hit areas; reference labels count only
/// when `labels` is set, since Shift and Ctrl/Command clicks never pick a label. Pads are left
/// out because a pad click inspects and never selects.
#[allow(clippy::too_many_arguments)]
fn excluded_at(
    painter: &egui::Painter,
    project: BoardView<'_>,
    state: &BoardState,
    camera: &Camera,
    rect: Rect,
    pointer: Pos2,
    filters: crate::selection_filters::Filters,
    footprints: &[FootprintView<'_>],
    bounds: &[Rect],
    interactive: impl Fn(&FootprintView<'_>) -> bool,
    labels: bool,
    appearance: &crate::board_appearance::Appearance,
) -> Vec<&'static str> {
    let hidden = &state.hidden_layers;
    // A footprint is reached by its body or, as reference picking does, by its reference label.
    let mut excluded: Vec<_> = footprints
        .iter()
        .zip(bounds)
        .filter(|(footprint, bounds)| {
            interactive(footprint) && bounds.contains(pointer)
                || labels && reference_bounds(painter, camera, rect, project, state, footprint, **bounds, appearance).contains(pointer)
        })
        .filter_map(|(footprint, _)| excluded_row(filters.footprints, "footprints", footprint.locked, filters))
        .collect();
    let all = crate::board_tracks::Kinds::ALL;
    // As selection does, vias are reachable only while some copper layer is shown.
    let vias_visible = project.layers().iter().any(|layer| layer.purpose == LayerPurpose::Copper && !hidden.contains(&layer.id.to_string()));
    for id in crate::board_tracks::copper_choices(pointer, camera, rect, project, hidden, all, state.active_layer.as_deref()) {
        let via = project.vias().binary_search_by_key(&id, |via| via.id).ok().and_then(|index| project.vias().get(index));
        let row = match via {
            Some(_) if !vias_visible => None,
            Some(via) => excluded_row(filters.vias, "vias", via.locked, filters),
            None => {
                let track = project.tracks().binary_search_by_key(&id, |track| track.id).ok().and_then(|index| project.tracks().get(index));
                excluded_row(filters.tracks, "tracks", track.is_some_and(|track| track.locked), filters)
            }
        };
        excluded.extend(row);
    }
    for (outline, allowed, key) in [(&state.zones, filters.zones, "zones"), (&state.drawing, filters.graphics, "graphics")] {
        if !allowed && crate::board_drawing::edge_choices(outline, project, hidden, pointer, camera, rect).next().is_some() {
            excluded.push(key);
        }
    }
    excluded
}

/// Name the filter rows that leave out objects a box reached, for the status-bar hint after a
/// box that selected nothing. Called only then, so every object it finds was filtered out: by
/// its kind's row when that is off, otherwise by Locked objects.
#[allow(clippy::too_many_arguments)]
fn excluded_in_box(
    project: BoardView<'_>,
    camera: &Camera,
    rect: Rect,
    state: &BoardState,
    footprints: &[FootprintView<'_>],
    bounds: &[Rect],
    window: Rect,
    crossing: bool,
    filters: crate::selection_filters::Filters,
) -> Vec<&'static str> {
    use crate::selection_filters::Filters;
    let mut hits = geometry_for_box(project, camera, rect, state, Filters::ALL, window, crossing);
    hits.footprints = footprints_for_box(footprints, bounds, window, crossing, Filters::ALL);
    let row = |selectable, key| if selectable { "include_locked" } else { key };
    [
        (!hits.footprints.is_empty(), row(filters.footprints, "footprints")),
        (!hits.tracks.is_empty() || !hits.arcs.is_empty(), row(filters.tracks, "tracks")),
        (!hits.vias.is_empty(), row(filters.vias, "vias")),
        (!hits.zones.is_empty(), "zones"),
        (!hits.drawings.is_empty(), "graphics"),
    ]
    .into_iter()
    .filter_map(|(hit, key)| hit.then_some(key))
    .collect()
}

/// Whether a pad has visible copper; unconfigured bindings remain visible, while legacy markers
/// follow the board's overall copper visibility just as they do in normal footprint rendering.
pub(super) fn pad_visible(pad: &PadView, view: BoardView<'_>, hidden: &BTreeSet<String>) -> bool {
    match &pad.copper_layers {
        Some(CopperLayers::Resolved { layers, .. }) => layers.iter().any(|layer| !hidden.contains(&layer.to_string())),
        Some(CopperLayers::Unconfigured { .. }) => true,
        None => view
            .setup()
            .is_none_or(|setup| setup.layers().iter().any(|layer| layer.purpose == LayerPurpose::Copper && !hidden.contains(&layer.id.to_string()))),
    }
}

/// Match a visible copper hit to exact accepted membership, independent of its display name.
#[allow(clippy::too_many_arguments)]
fn net_under(
    pointer: egui::Pos2,
    camera: &Camera,
    rect: egui::Rect,
    view: BoardView<'_>,
    footprints: &[FootprintView<'_>],
    (hidden, colors): (&BTreeSet<String>, &FootprintColors),
    active: Option<&str>,
    connectivity: &crate::board_appearance::Connectivity,
) -> Option<usize> {
    let at = camera.unsnapped(pointer, rect);
    // Match pad picking, starting with the last painted footprint and land.
    footprints
        .iter()
        .rev()
        .flat_map(|footprint| footprint.pads.iter().rev())
        .find(|pad| pad.net_membership.is_some() && visible_pad_land(pad, colors).is_some_and(|(land, _)| land.contains_point(at)))
        .and_then(|pad| pad.net_membership)
        .or_else(|| {
            crate::board_tracks::copper_choices(pointer, camera, rect, view, hidden, crate::board_tracks::Kinds::ALL, active)
                .find_map(|id| connectivity.copper_membership(&id))
        })
}

/// The net a board context menu offers to hide or show in this view's ratsnest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RatsnestTarget {
    /// Persistent net identity; the filter never keys on the name or ratsnest index.
    pub(super) net: uuid::Uuid,
    /// The accepted net name shown in the menu rows.
    pub(super) name: String,
    class_ids: Vec<uuid::Uuid>,
}

/// How close, in screen points, a right click must be to an airwire to pick its net.
const AIRWIRE_PICK_PX: f32 = 4.;

/// Distance from `point` to the segment `a`–`b`, in screen points.
fn segment_distance(point: Pos2, a: Pos2, b: Pos2) -> f32 {
    let along = b - a;
    let length = along.length_sq();
    let t = if length > 0. { ((point - a).dot(along) / length).clamp(0., 1.) } else { 0. };
    point.distance(a + along * t)
}

/// Whether an airwire belongs to the selected reference's footprint, which always links to its
/// owner's airwires.
fn airwire_selected(line: &pcbcraft_engine::board::ratsnest::Airwire, selected: Option<&str>) -> bool {
    selected.is_some_and(|id| line.from.footprint == id || line.to.footprint == id)
}

/// Whether the canvas draws one airwire: a selected reference's airwire always, any other only
/// while the Ratsnest overlay is on and `hidden` (this view's per-net filter) says it is not
/// hidden. Drawing and right-click picking share this decision.
fn airwire_drawn(overlay: bool, selected: bool, hidden: impl FnOnce() -> bool) -> bool {
    selected || (overlay && !hidden())
}

/// The accepted airwires and what decides which of them the canvas draws.
#[derive(Clone, Copy)]
struct DrawnAirwires<'a> {
    /// `None` when the board has no accepted ratsnest.
    ratsnest: Option<&'a pcbcraft_engine::board::ratsnest::Ratsnest>,
    /// Whether the view's Ratsnest overlay is on.
    overlay: bool,
    /// The footprint whose reference is selected, whose airwires are drawn regardless.
    selected: Option<&'a str>,
}

/// Resolve the persistent net under a right click: a visible pad first, then routed copper,
/// then the nearest drawn airwire with a persistent net within [`AIRWIRE_PICK_PX`]. Only airwires the canvas draws
/// are picked, by the same [`airwire_drawn`] decision: a selected reference's airwires even
/// while the overlay is off or the filter hides their net. `None` when nothing there has a
/// persistent net, so the menu offers no ratsnest rows.
#[allow(clippy::too_many_arguments)]
fn ratsnest_target(
    project: BoardView<'_>,
    footprints: &[FootprintView<'_>],
    bounds: &[Rect],
    camera: &Camera,
    rect: Rect,
    pointer: Pos2,
    layers: (&BTreeSet<String>, &FootprintColors),
    active: Option<&str>,
    (connectivity, drawn, filter, classes): (
        &crate::board_appearance::Connectivity,
        DrawnAirwires<'_>,
        &crate::editor_view::RatsnestNets,
        &crate::editor_view::RatsnestClasses,
    ),
) -> Option<RatsnestTarget> {
    let pad = crate::inspection_selection::pads_at(project, footprints, bounds, camera, rect, pointer, layers).find_map(|pad| {
        let address = pad.inspect();
        connectivity.pad_identity(address["footprint"].as_str()?, address["pad"].as_str()?)
    });
    let mut class_hidden = classes.net_filter(project);
    let (net, membership) = pad
        .or_else(|| {
            crate::board_tracks::copper_choices(pointer, camera, rect, project, layers.0, crate::board_tracks::Kinds::ALL, active)
                .find_map(|id| connectivity.copper_identity(&id))
        })
        .or_else(|| {
            drawn
                .ratsnest?
                .lines
                .iter()
                .filter(|line| {
                    airwire_drawn(drawn.overlay, airwire_selected(line, drawn.selected), || {
                        let net = connectivity.airwire_net(line);
                        filter.hides(net) || class_hidden(net)
                    })
                })
                .map(|line| (segment_distance(pointer, camera.screen(line.from.position, rect), camera.screen(line.to.position, rect)), line))
                .filter(|(distance, _)| *distance <= AIRWIRE_PICK_PX)
                // An airwire without a net identity offers no actions, so it never shadows a
                // farther identified one within the tolerance.
                .filter_map(|(distance, line)| Some((distance, connectivity.airwire_identity(line)?)))
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .map(|(_, identity)| identity)
        })?;
    let name = project.net_membership_name(membership).unwrap_or_else(|| crate::board_appearance::unnamed_net(net));
    Some(RatsnestTarget { net, name, class_ids: project.net_class_ids(net) })
}

/// Offer hide or show, show-only and show-all for one net, with stable live handles under
/// `canvas_menu:{view}:board:ratsnest:*`. If a class filter blocks the net, explain why
/// and offer only the global reset. Returns the chosen change; the caller applies it.
fn ratsnest_menu(
    ui: &mut Ui,
    view: crate::ViewId,
    target: &RatsnestTarget,
    filter: &crate::editor_view::RatsnestNets,
    classes: &crate::editor_view::RatsnestClasses,
) -> Option<crate::editor_view::RatsnestChange> {
    use crate::editor_view::RatsnestChange;
    use pcbcraft_chrome::menu::MenuItem;
    let scope = format!("canvas_menu:{}:board:ratsnest", view.0);
    if classes.hides(&target.class_ids) {
        MenuItem::new(&format!("Ratsnest for {} hidden by class filter", target.name)).enabled(false).show(ui);
    } else {
        let hidden = filter.hides(Some(target.net));
        let (label, handle, change) = if hidden {
            (format!("Show ratsnest for {}", target.name), "show", RatsnestChange::Show(target.net))
        } else {
            (format!("Hide ratsnest for {}", target.name), "hide", RatsnestChange::Hide(target.net))
        };
        let toggle = format!("{scope}:{handle}");
        if MenuItem::new(&label).named(&toggle).show(ui) {
            return Some(change);
        }
        let only = format!("Show only ratsnest for {}", target.name);
        let only_handle = format!("{scope}:only");
        if MenuItem::new(&only).named(&only_handle).show(ui) {
            return Some(RatsnestChange::Only(target.net));
        }
    }
    let all_handle = format!("{scope}:all");
    MenuItem::new("Show all ratsnest")
        .named(&all_handle)
        .enabled(!filter.is_default() || classes.has_hidden_filter())
        .show(ui)
        .then_some(RatsnestChange::All)
}

enum Pick {
    Pad(pcbcraft_engine::board::Pad),
    Item(pcbcraft_engine::board::clipboard::BoardSelection),
}

/// Select the next visible object under the mouse, with a stable order for coincident hits.
/// The result goes through the ordinary board or pad selection handler after paint.
#[allow(clippy::too_many_arguments)]
fn cycle_selection(
    project: BoardView<'_>,
    state: &BoardState,
    camera: &Camera,
    rect: Rect,
    pointer: Pos2,
    filters: crate::selection_filters::Filters,
    inspection: &[pcbcraft_engine::board::correspondence::Source],
    footprints: impl Iterator<Item = String>,
    pads: impl Iterator<Item = pcbcraft_engine::board::Pad>,
) -> Option<Pick> {
    use pcbcraft_engine::board::{clipboard::BoardSelection, correspondence::Source};
    let hidden = &state.hidden_layers;
    let mut choices: Vec<_> = pads.map(Pick::Pad).collect();
    for id in crate::board_tracks::copper_choices(
        pointer,
        camera,
        rect,
        project,
        hidden,
        crate::board_tracks::Kinds::from(filters),
        state.active_layer.as_deref(),
    ) {
        let mut items = BoardSelection::default();
        if project.vias().binary_search_by_key(&id, |via| via.id).is_ok() {
            items.vias.insert(id);
        } else if project.arc_tracks().binary_search_by_key(&id, |arc| arc.id).is_ok() {
            items.arcs.insert(id);
        } else {
            items.tracks.insert(id);
        }
        choices.push(Pick::Item(items));
    }
    for (drawing, zones, allowed) in [(&state.zones, true, filters.zones), (&state.drawing, false, filters.graphics)] {
        if allowed {
            for id in crate::board_drawing::edge_choices(drawing, project, hidden, pointer, camera, rect) {
                let mut items = BoardSelection::default();
                if zones {
                    items.zones.insert(id);
                } else {
                    items.drawings.insert(id);
                }
                choices.push(Pick::Item(items));
            }
        }
    }
    for id in footprints {
        choices.push(Pick::Item(BoardSelection { footprints: BTreeSet::from([id]), ..Default::default() }));
    }
    if choices.len() < 2 {
        return None;
    }
    let current = crate::board_clipboard::selection_in(state, project);
    let selected = choices.iter().position(|choice| match choice {
        Pick::Pad(pad) => matches!(inspection, [Source::Pad(target)] if target.board==project.target && target.pad==*pad),
        Pick::Item(items) => *items == current,
    });
    let next = selected.map_or(0, |i| (i + 1) % choices.len());
    Some(choices.swap_remove(next))
}

/// Resolve the visible reference hit area, excluding pad, body and fixed silkscreen geometry.
#[allow(clippy::too_many_arguments)]
fn reference_bounds(
    painter: &egui::Painter,
    camera: &Camera,
    rect: Rect,
    project: BoardView<'_>,
    state: &BoardState,
    footprint: &FootprintView<'_>,
    bounds: Rect,
    appearance: &crate::board_appearance::Appearance,
) -> Rect {
    if !footprint.physical_reference {
        return if bounds.is_finite() {
            board::footprint_reference_bounds(painter, bounds, editor_reference(footprint, camera, rect, project.silkscreen().text_readability))
        } else {
            Rect::NOTHING
        };
    }
    let side = if footprint.bottom { Side::Back } else { Side::Front };
    if appearance.technical(project, LayerPurpose::Silkscreen, side, state.active_layer.as_deref(), &state.hidden_layers).is_none() {
        return Rect::NOTHING;
    }
    footprint.graphics.iter().filter(|graphic| graphic.reference).fold(Rect::NOTHING, |bounds, graphic| {
        let extent = graphic.points.iter().fold(Rect::NOTHING, |extent, point| extent.union(Rect::from_pos(camera.screen(*point, rect))));
        let half_stroke = graphic.stroke_nm.unwrap_or_default() as f32 / pcbcraft_engine::schematic::GRID_NM as f32 * camera.unit_step() / 2.0;
        bounds.union(extent.expand(half_stroke + 2.0))
    })
}

/// A secondary press on this canvas cancels its gesture. A press over another pane, such as a
/// right-drag pan there, or on a floating card or window above the canvas leaves this canvas's
/// tools and gestures running. Each press is judged where it happened, not where the pointer
/// moved to later in the same frame.
pub(super) fn secondary_pressed_here(response: &Response) -> bool {
    let presses: Vec<Pos2> = response.ctx.input(|input| {
        input
            .events
            .iter()
            .filter_map(|event| match event {
                egui::Event::PointerButton { pos, button: PointerButton::Secondary, pressed: true, .. } => Some(*pos),
                _ => None,
            })
            .collect()
    });
    presses.into_iter().any(|pos| {
        response.rect.contains(pos)
            && response.ctx.layer_id_at(pos).is_none_or(|layer| layer == response.layer_id || layer.order == egui::Order::Background)
    })
}

/// Project a local reference displacement into the editor-only label's screen coordinates.
fn reference_shift(footprint: &FootprintView<'_>, camera: &Camera, rect: Rect) -> Vec2 {
    let local = footprint.reference_offset;
    let (x_nm, y_nm) = repose(local.x_nm, local.y_nm, (0, false), (footprint.rotation, footprint.bottom));
    let origin = pcbcraft_engine::board::DEFAULT_REFERENCE_OFFSET;
    camera.screen(Point { x_nm, y_nm }, rect) - camera.screen(origin, rect)
}

/// The editor-only reference label of `footprint` at the camera's current zoom.
///
/// Its painter, hit bounds and visibility cull all take this value, so they agree at every zoom.
/// Footprints with generated silkscreen lettering get empty text: their physical lettering is
/// the visible reference and the editor label is not painted.
fn editor_reference<'a>(
    footprint: &'a FootprintView<'_>,
    camera: &Camera,
    rect: Rect,
    readability: pcbcraft_engine::board::silkscreen::TextReadability,
) -> board::EditorReference<'a> {
    let px_per_mm = camera.unit_step() * 1_000_000.0 / pcbcraft_engine::schematic::GRID_NM as f32;
    board::EditorReference {
        text: if footprint.physical_reference { "" } else { &footprint.reference },
        shift: reference_shift(footprint, camera, rect),
        size: board::editor_reference_size(px_per_mm),
        // Editor labels are never mirrored ink: read them as on the part's assembly page,
        // even when the camera is looking through the board from the opposite face.
        angle: if readability.is_default() || footprint.physical_reference {
            0.
        } else {
            overview_reference_angle(footprint.rotation, footprint.bottom, 0, footprint.bottom, readability)
        },
    }
}

/// Capture a visible reference on mouse-down or M, keeping the grab point stable under mirroring
/// and rotation. A mouse move commits only after a real drag; plain clicks discard the draft.
/// Completion requires a canvas release or click with the original edit authority.
fn move_reference(
    response: &Response,
    camera: &Camera,
    state: &mut BoardState,
    source: Option<ViewInput>,
    start: Option<(Pos2, &FootprintView<'_>)>,
    dragging: bool,
    rotation: u16,
) -> (bool, Option<ReferenceDrag>) {
    let rect = response.rect;
    let mut draft = if let Some(draft) = state.reference_drag.take() {
        if Some(draft.source) != source || secondary_pressed_here(response) {
            return (true, None);
        }
        draft
    } else if let (Some(source), Some((pointer, footprint))) = (source, start) {
        state.move_requested = false;
        let mut draft = ReferenceDrag::new(source, footprint, camera.unsnapped(pointer, rect), dragging);
        if footprint.physical_reference {
            draft.rotate_text(rotation);
        }
        state.reference_drag = Some(draft);
        return (true, None);
    } else {
        return (false, None);
    };
    draft.rotate_text(rotation);
    let complete = if draft.dragging { response.drag_stopped_by(PointerButton::Primary) } else { response.clicked() };
    let pointer = if complete || draft.dragging { response.interact_pointer_pos().or_else(|| response.hover_pos()) } else { response.hover_pos() };
    if let Some(pointer) = pointer.filter(|pointer| rect.contains(*pointer)) {
        let at = camera.unsnapped(pointer, rect);
        let (x, y) = repose(at.x_nm - draft.anchor.x_nm, at.y_nm - draft.anchor.y_nm, (draft.rotation, draft.bottom), (0, false));
        let limit = MAX_REFERENCE_OFFSET_NM;
        draft.offset = Point { x_nm: (draft.original.x_nm + x).clamp(-limit, limit), y_nm: (draft.original.y_nm + y).clamp(-limit, limit) };
    }
    if complete {
        return (
            true,
            (response.contains_pointer() && (draft.offset != draft.original || draft.appearance != draft.original_appearance)).then_some(draft),
        );
    }
    if !draft.dragging || response.ctx.input(|input| input.pointer.primary_down()) {
        state.reference_drag = Some(draft);
    }
    (true, None)
}

/// Refresh previewed reference lettering and placed layer artwork when readability is active.
fn refresh_preview_readability(footprint: &mut FootprintView<'_>, board: BoardView<'_>, refresh_reference: bool) {
    if board.silkscreen().text_readability.is_default() {
        return;
    }
    if refresh_reference && footprint.physical_reference {
        let reference = board.reference_preview(footprint, footprint.reference_offset);
        footprint.graphics.retain(|graphic| !graphic.reference);
        footprint.graphics.extend(reference);
    }
    footprint.user_graphics = board.user_graphics_preview(footprint);
}

/// Project a footprint form draft through the same geometry transform as a canvas move.
pub(super) fn preview_footprint(
    footprint: &mut FootprintView<'_>,
    source: ViewInput,
    board: BoardView<'_>,
    position: Point,
    rotation: u16,
    bottom: bool,
) {
    let draft = Draft {
        source,
        footprint: footprint.id.clone(),
        position,
        rotation,
        bottom,
        origin: footprint.position,
        anchor: footprint.position,
        drag: false,
    };
    preview(footprint, &draft, board.setup());
    refresh_preview_readability(footprint, board, true);
}

/// Transform resolved pads and openings only for painting; authored snapshots stay intact.
fn preview(footprint: &mut FootprintView<'_>, draft: &Draft, setup: Option<&pcbcraft_engine::board::setup::BoardSetup>) {
    use pcbcraft_engine::board::definition::CopperBinding;
    let (origin, rotation, bottom) = (footprint.position, footprint.rotation, footprint.bottom);
    let flip = draft.bottom != bottom;
    let mounting = flip.then(|| CopperLayers::resolve(setup, CopperBinding::ComponentSide, draft.bottom));
    let transform = |point| preview_point(point, origin, rotation, bottom, draft);
    let turn = if flip { (rotation + draft.rotation) % 360 } else { (360 + draft.rotation - rotation) % 360 };
    for pad in &mut footprint.pads {
        pad.transform_default_land(transform, turn, flip);
        if let Some(stack) = &mut pad.stack {
            let remap = |layer| {
                if !flip {
                    return layer;
                }
                match (&pad.copper_layers, &mounting) {
                    (Some(CopperLayers::Resolved { binding: CopperBinding::ComponentSide, .. }), Some(CopperLayers::Resolved { layers, .. })) => {
                        layers.first().copied().unwrap_or(layer)
                    }
                    (Some(CopperLayers::Resolved { layers, .. }), _) => {
                        layers.iter().position(|&candidate| candidate == layer).map_or(layer, |index| layers[layers.len() - 1 - index])
                    }
                    _ => layer,
                }
            };
            stack.transform(transform, remap, turn, flip);
        }
        if let Some(mounting) = &mounting
            && matches!(pad.copper_layers, Some(CopperLayers::Resolved { binding: CopperBinding::ComponentSide, .. }))
        {
            pad.copper_layers = Some(mounting.clone());
        }
        pad.plated_slot = pad.plated_slot.map(|slot| slot.map_cap_centres(transform));
    }
    for hole in &mut footprint.non_plated_holes {
        hole.center = transform(hole.center);
    }
    for slot in &mut footprint.mechanical_slots {
        *slot = slot.map_cap_centres(transform);
    }
    transform_preview_artwork(footprint, transform);
    if flip {
        let side = if draft.bottom { Side::Back } else { Side::Front };
        for graphic in &mut footprint.graphics {
            graphic.side = side;
        }
        if let Some(setup) = setup {
            flip_technical_artwork_layers(&mut footprint.user_graphics, setup.layers());
        }
    }
    footprint.position = draft.position;
    footprint.rotation = draft.rotation;
    footprint.bottom = draft.bottom;
}

/// Move the painted paths for both artwork collections. The caller resolves side changes
/// for technical layers separately.
fn transform_preview_artwork(footprint: &mut FootprintView<'_>, transform: impl Fn(Point) -> Point) {
    let points =
        footprint.graphics.iter_mut().map(|graphic| &mut graphic.points).chain(footprint.user_graphics.iter_mut().map(|graphic| &mut graphic.points));
    for point in points.flatten() {
        *point = transform(*point);
    }
}

/// Move technical artwork to the matching opposite board face. User and outline layers stay fixed.
fn flip_technical_artwork_layers(graphics: &mut Vec<pcbcraft_engine::board::view::UserGraphicView>, layers: &[pcbcraft_engine::board::setup::Layer]) {
    graphics.retain_mut(|graphic| {
        let Some(layer) = layers.iter().find(|layer| layer.id == graphic.layer) else { return true };
        if !matches!(layer.purpose, LayerPurpose::Mask | LayerPurpose::Paste | LayerPurpose::Fabrication) {
            return true;
        }
        let Some(other) = layers.iter().find(|other| other.purpose == layer.purpose && other.side != layer.side) else { return false };
        graphic.layer = other.id;
        true
    });
}

/// Match the footprint's disposable move/rotation/flip preview without changing pad identity.
/// Unchanged orientation keeps resolved offsets exact; pose changes use whole-degree geometry.
fn preview_point(point: Point, origin: Point, rotation: u16, bottom: bool, draft: &Draft) -> Point {
    let (x, y) = repose(point.x_nm - origin.x_nm, point.y_nm - origin.y_nm, (rotation, bottom), (draft.rotation, draft.bottom));
    Point { x_nm: draft.position.x_nm.saturating_add(x), y_nm: draft.position.y_nm.saturating_add(y) }
}

/// Move a resolved offset between validated whole-degree poses (rotation, bottom). Equal poses
/// preserve exact offsets. Same-side changes rotate by the angle difference; a side change
/// reflects X then rotates by the angle sum, applying the engine's rounding only once.
pub(super) fn repose(x: i64, y: i64, from: (u16, bool), to: (u16, bool)) -> (i64, i64) {
    if from == to {
        return (x, y);
    }
    let mirrored = from.1 != to.1;
    let degrees = if mirrored { (from.0 + to.0) % 360 } else { (to.0 + 360 - from.0) % 360 };
    rotate_board(if mirrored { -x } else { x }, y, degrees)
}

/// Project a finished opening with the same physical scale as its footprint lands.
fn hole_circle(hole: &pcbcraft_engine::board::definition::CircularNpth, camera: &Camera, rect: Rect) -> (Pos2, f32) {
    let center = camera.screen(hole.center, rect);
    let edge = camera.screen(Point { x_nm: hole.center.x_nm + hole.diameter_nm, y_nm: hole.center.y_nm }, rect);
    (center, (edge - center).length() / 2.)
}

/// Keep copper-layer visibility independent of the board's through openings.
fn visible_footprint_bounds(
    footprint: &FootprintView<'_>,
    pads: &[board::PadDrawing],
    graphics: &[board::GraphicDrawing],
    camera: &Camera,
    rect: Rect,
) -> Rect {
    let base = if pads.is_empty() && graphics.is_empty() {
        Rect::NOTHING
    } else {
        board::footprint_bounds(pads, graphics, camera.screen(footprint.position, rect))
    };
    let base = footprint.non_plated_holes.iter().fold(base, |bounds, hole| {
        let (center, radius) = hole_circle(hole, camera, rect);
        bounds.union(Rect::from_center_size(center, egui::Vec2::splat(radius * 2.)))
    });
    footprint.mechanical_slots.iter().fold(base, |bounds, &slot| {
        let (ends, radius) = slot_screen(slot, camera, rect);
        bounds.union(Rect::from_two_pos(ends[0], ends[1]).expand(radius))
    })
}

fn slot_screen(slot: pcbcraft_engine::board::slot::ResolvedPlatedSlot, camera: &Camera, rect: Rect) -> ([Pos2; 2], f32) {
    let radius = slot.width_nm() as f32 * camera.unit_step() / pcbcraft_engine::schematic::GRID_NM as f32 / 2.;
    (slot.cap_centres().map(|end| camera.screen(end, rect)), radius)
}

/// A through opening held back until every footprint in the pass has painted its copper.
enum Opening {
    /// Projected centre, radius, selection and preview state of a non-plated hole.
    Hole(Pos2, f32, bool, board::PreviewState),
    MechanicalSlot([Pos2; 2], f32, bool, board::PreviewState),
    /// A plated slot with its pad label, styled by its own footprint's pass.
    Slot(Box<board::SlotOpening>),
}

/// Capture projected openings from the same pose and selection used to paint this footprint:
/// first the plated slots its land pass held back, in pad order, then its non-plated holes.
fn collect_openings(
    openings: &mut Vec<Opening>,
    slots: &mut Vec<board::SlotOpening>,
    footprint: &FootprintView<'_>,
    camera: &Camera,
    rect: Rect,
    selected: bool,
    preview_state: board::PreviewState,
) {
    openings.extend(slots.drain(..).map(|slot| Opening::Slot(Box::new(slot))));
    openings.extend(footprint.non_plated_holes.iter().map(|hole| {
        let (center, radius) = hole_circle(hole, camera, rect);
        Opening::Hole(center, radius, selected, preview_state)
    }));
    openings.extend(footprint.mechanical_slots.iter().map(|&slot| {
        let (ends, radius) = slot_screen(slot, camera, rect);
        Opening::MechanicalSlot(ends, radius, selected, preview_state)
    }));
}

/// Paint openings after every footprint in this pass, including copper from other footprints.
fn paint_openings(painter: &egui::Painter, mechanical: &egui::Painter, openings: Vec<Opening>) {
    for opening in openings {
        match opening {
            Opening::Hole(center, radius, selected, state) => board::non_plated_hole_with_state(mechanical, center, radius, selected, state),
            Opening::MechanicalSlot(ends, radius, selected, state) => board::non_plated_slot_with_state(mechanical, ends, radius, selected, state),
            Opening::Slot(slot) => board::slot_opening(painter, &slot),
        }
    }
}

/// Find visible dragged and displaced track endpoints on each physical layer. Pads
/// only retain emphasis where those endpoints touch copper on that layer.
fn drag_pad_contacts(view: BoardView<'_>, state: &crate::board_tracks::State, hidden: &BTreeSet<String>) -> BTreeMap<uuid::Uuid, Vec<Point>> {
    let tracks = view.tracks();
    let (displaced, _) = state.displacements();
    let mut ends = BTreeMap::<_, Vec<_>>::new();
    let mut add = |id, pair: [Point; 2]| {
        let Ok(index) = tracks.binary_search_by_key(&id, |track| track.id) else { return };
        let layer = tracks[index].layer;
        if !hidden.contains(&layer.to_string()) {
            ends.entry(layer).or_default().extend(pair);
        }
    };
    let dragged = state.displayed_drag_paths();
    if dragged.is_empty() {
        for id in &state.selected {
            if let Ok(index) = tracks.binary_search_by_key(id, |track| track.id) {
                let track = &tracks[index];
                add(*id, [track.start, track.end]);
            }
        }
    }
    for path in dragged.iter().chain(displaced) {
        if let (Some(&start), Some(&end)) = (path.points.first(), path.points.last()) {
            add(path.track, [start, end]);
        }
    }
    for points in ends.values_mut() {
        points.sort_unstable_by_key(|point| (point.x_nm, point.y_nm));
        points.dedup();
    }
    ends
}

/// Per-frame pad inks shared by the inactive-land pass and the footprint pass.
#[derive(Clone, Copy)]
struct PadInk<'a> {
    /// Ink for pads without a resolved layer color.
    copper: egui::Color32,
    net_colors: Option<crate::board_appearance::NetColors<'a>>,
    inspected: &'a BTreeMap<String, BTreeSet<String>>,
    copper_focused: bool,
    focus: Option<CopperFocus<'a>>,
    drag_ends: Option<&'a BTreeMap<uuid::Uuid, Vec<Point>>>,
    collisions: Option<&'a BTreeSet<String>>,
    /// The pads a pair or group route in progress can end on.
    end_pads: Option<&'a crate::board_tracks::EndPads>,
    camera: &'a Camera,
    rect: Rect,
    net_names: bool,
}

impl PadInk<'_> {
    /// Apply personal net colors, the inactive-layer dim when `faded`, inspection, net-focus or
    /// track-drag emphasis, routing collisions and the net-name overlay to one footprint's drawn
    /// pads. `pads` may be any subsequence of the footprint's pads in physical order. The dim
    /// comes before emphasis, so a net highlight multiplies with it. Outlines of collisions and
    /// of the pads a route can end on are
    /// appended to `pad_outlines` for painting above all copper.
    fn apply(&self, footprint: &FootprintView<'_>, pads: &mut [board::PadDrawing], faded: bool, pad_outlines: &mut Vec<egui::Shape>) {
        if let Some(net_colors) = self.net_colors {
            for pad in pads.iter_mut() {
                if pad.copper.is_some()
                    && !pad.through_hole
                    && let Some(ink) = net_colors.pad(&footprint.id, &pad.number)
                {
                    pad.color = Some(ink);
                }
            }
        }
        if faded {
            for pad in pads.iter_mut() {
                pad.color = Some(board::copper_emphasis(pad.color.unwrap_or(self.copper), Some(false)));
            }
        }
        let inspected = self.inspected.get(&footprint.id);
        if inspected.is_some() || self.copper_focused {
            // Drawing filters hidden pads without reordering the physical pads.
            let mut physical_pads = footprint.pads.iter();
            for pad in pads.iter_mut() {
                if let Some(drag_ends) = self.drag_ends {
                    let attached =
                        physical_pads.find(|physical| physical.number == pad.number).is_some_and(|physical| pad_touches_drag(physical, drag_ends));
                    pad.color = Some(board::copper_emphasis(pad.color.unwrap_or(self.copper), Some(attached)));
                } else if inspected.is_some_and(|numbers| numbers.contains(&pad.number)) {
                    pad.color = Some(board::copper_emphasis(pad.color.unwrap_or(self.copper), Some(true)));
                } else if let Some(focus) = self.focus {
                    let membership = physical_pads.find(|physical| physical.number == pad.number).and_then(|physical| physical.net_membership);
                    let emphasized = focus.contains_pad(&footprint.id, &pad.number, pad.net.as_deref(), membership);
                    pad.color = Some(board::copper_emphasis(pad.color.unwrap_or(self.copper), Some(emphasized)));
                }
            }
        }
        if let Some(end_pads) = self.end_pads {
            for pad in pads.iter() {
                if end_pads.contains(&footprint.id, &pad.number, |middle| self.camera.screen(middle, self.rect) == pad.center) {
                    let accent = pcbcraft_chrome::canvas_scheme::active().selection;
                    let stroke = egui::Stroke::new(2., accent);
                    if pad.copper.is_some() {
                        pad_outlines.push(board::pad_outline(pad, stroke));
                    } else if pad.through_hole
                        && let Some(radius) = pad.drill_radius
                    {
                        pad_outlines.push(egui::Shape::circle_stroke(pad.center, radius.max(2.), stroke));
                    }
                }
            }
        }
        if let Some(collisions) = self.collisions {
            for pad in pads.iter_mut() {
                if pad.copper.is_some() && collisions.contains(&format!("{}:{}", footprint.id, pad.number)) {
                    let color = pcbcraft_chrome::canvas_scheme::active().collision;
                    pad.color = Some(color);
                    pad_outlines.push(board::pad_outline(pad, egui::Stroke::new(1.5, color)));
                }
            }
        }
        if !self.net_names {
            for pad in pads.iter_mut() {
                pad.net = None;
            }
        }
    }
}

/// The copper layer a single-layer land is drawn on, as [`visible_pad_land`] chooses it. None
/// for pads without resolved membership, such as unconfigured component-side pads.
fn land_layer(pad: &PadView, colors: &FootprintColors) -> Option<uuid::Uuid> {
    colors.copper(pad.copper_layers.as_ref()?)?.0
}

/// Paint opposite-side silk and courtyard paths and inactive single-layer lands between the inactive and
/// active track passes, so they never cover active-layer copper. Like footprint pads, they hide
/// earlier track names they overlap in `labels`. Each painted land is removed from its footprint's
/// projection, whose last field is then set, and the footprint pass paints the remainder.
/// Footprints off screen or `previewed` (moving, or with a reference drag) are left whole for
/// the footprint pass. `emphasized` selects the footprint selection tint and `faded` applies
/// Dim inactive layers. Picking uses separate bounds, so lowered lands stay selectable.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn lower_inactive_geometry(
    p: &egui::Painter,
    rect: Rect,
    footprints: &[FootprintView<'_>],
    projections: &mut [(Vec<board::PadDrawing>, Vec<board::GraphicDrawing>, Rect, bool)],
    colors: &FootprintColors,
    active: Option<uuid::Uuid>,
    active_side: Option<Side>,
    previewed: impl Fn(&FootprintView<'_>) -> bool,
    emphasized: impl Fn(&FootprintView<'_>) -> bool,
    ink: &PadInk<'_>,
    faded: bool,
    pad_outlines: &mut Vec<egui::Shape>,
    labels: &mut board::TrackLabels,
) {
    // One buffer for the frame; it grows to the largest footprint's lowered lands.
    let mut lowered = Vec::new();
    let context = board::context_painter(p, ink.copper_focused);
    for (footprint, (pads, graphics, bounds, any)) in footprints.iter().zip(projections.iter_mut()) {
        if !rect.intersects(*bounds) || previewed(footprint) {
            continue;
        }
        // Opposite-side silk and courtyards share the land pass. Keep reference paths
        // for the zoom-dependent text pass, and user artwork on its own layer.
        if active_side.is_some_and(|side| footprint.bottom != (side == Side::Back)) {
            let selected = emphasized(footprint);
            graphics.retain(|graphic| {
                if graphic.reference || matches!(graphic.style, board::GraphicStyle::Fabrication) {
                    return true;
                }
                graphic.paint(&context, selected);
                *any = true;
                false
            });
        }
        // Advance through physical pads for every drawn pad, so repeated numbers stay aligned.
        let mut physical = footprint.pads.iter();
        lowered.extend(pads.extract_if(.., |pad| {
            let layer = physical.find(|candidate| candidate.number == pad.number).and_then(|candidate| land_layer(candidate, colors));
            pad.copper.is_some() && !pad.through_hole && layer.is_some_and(|layer| Some(layer) != active)
        }));
        if lowered.is_empty() {
            continue;
        }
        *any = true;
        ink.apply(footprint, &mut lowered, faded, pad_outlines);
        for corners in lowered.iter().filter_map(|pad| pad.copper) {
            labels.cover_rect(Rect::from_points(&corners));
        }
        board::footprint_lands(p, &lowered, ink.copper, emphasized(footprint), ink.copper_focused);
        lowered.clear();
    }
}

/// Check exact physical-layer contact after pruning the x-sorted endpoints against each effective land's bounds.
fn pad_touches_drag(pad: &PadView, ends: &BTreeMap<uuid::Uuid, Vec<Point>>) -> bool {
    ends.iter().any(|(&layer, points)| {
        let Some(land) = pad.copper_land_on(layer) else { return false };
        // Outward rounding and a nanometre of slack retain the exact predicate's boundary tolerance.
        let [left, top, right, bottom] = land.contour().bounds();
        let (left, top) = (left.floor() as i64 - 1, top.floor() as i64 - 1);
        let (right, bottom) = (right.ceil() as i64 + 1, bottom.ceil() as i64 + 1);
        let first = points.partition_point(|point| point.x_nm < left);
        points[first..]
            .iter()
            .take_while(|point| point.x_nm <= right)
            .any(|&point| (top..=bottom).contains(&point.y_nm) && land.contains_point(point))
    })
}

/// Use the same visible copper layer for drawing and pad picking.
pub(super) fn visible_pad_land(pad: &PadView, colors: &FootprintColors) -> Option<(pcbcraft_engine::board::view::PadLand, egui::Color32)> {
    let (layer, color) = colors.copper(pad.copper_layers.as_ref()?)?;
    let land = match layer {
        Some(layer) => pad.copper_land_on(layer),
        None => pad.default_copper_land(),
    }?;
    Some((land, color))
}

/// Map physical pad geometry to the shared board painter without changing its dimensions.
pub(super) fn pad_ink(
    shape: &pcbcraft_engine::board::definition::PadShape,
    material: Option<&pcbcraft_geometry::planar::Regions>,
    corner_radius_nm: i64,
    scale: f32,
    at: impl Fn(Point) -> egui::Pos2,
) -> board::PadContour {
    let mesh = material.and_then(|material| material.display_mesh(500).ok());
    pad_ink_with_mesh(shape, mesh.as_ref(), corner_radius_nm, scale, at)
}

fn pad_ink_with_mesh(
    shape: &pcbcraft_engine::board::definition::PadShape,
    mesh: Option<&pcbcraft_geometry::planar::DisplayMesh>,
    corner_radius_nm: i64,
    scale: f32,
    at: impl Fn(Point) -> egui::Pos2,
) -> board::PadContour {
    use pcbcraft_engine::board::definition::PadShape;
    match shape {
        PadShape::Rectangle => board::PadContour::Rectangle,
        PadShape::RoundedRectangle => board::PadContour::RoundedRectangle { radius: corner_radius_nm as f32 * scale },
        PadShape::Circle => board::PadContour::Circle,
        PadShape::Oval => board::PadContour::Oval,
        PadShape::Compound { .. } | PadShape::ChamferedRectangle { .. } | PadShape::Trapezoid { .. } => {
            let empty = pcbcraft_geometry::planar::DisplayMesh::default();
            let mesh = mesh.unwrap_or(&empty);
            board::PadContour::Mesh {
                points: mesh.vertices_nm.iter().map(|&[x, y]| at(Point { x_nm: x.round() as i64, y_nm: y.round() as i64 })).collect(),
                triangles: mesh.triangles.clone(),
            }
        }
        PadShape::Polygon { points, stroke_nm } => {
            use pcbcraft_geometry::substrate::{BoardPoint, polygon_triangles};
            let triangles = if shape.needs_concave_format() {
                let local: Vec<_> = points.iter().map(|p| BoardPoint([p.x_nm, p.y_nm])).collect();
                Some(polygon_triangles(&local).unwrap_or_default())
            } else {
                None
            };
            board::PadContour::Polygon { points: points.iter().copied().map(at).collect(), radius: *stroke_nm as f32 * scale / 2., triangles }
        }
    }
}

/// Project physical geometry without deriving dimensions or copper membership from UI state.
/// Engine memberships drive pad color/visibility; technical graphics retain their layer-role visibility.
fn drawing(
    footprint: &FootprintView<'_>,
    camera: &Camera,
    rect: egui::Rect,
    legacy_visible: bool,
    colors: &FootprintColors,
) -> (Vec<board::PadDrawing>, Vec<board::GraphicDrawing>) {
    let pads = footprint
        .pads
        .iter()
        .filter_map(|pad| {
            let resolved = visible_pad_land(pad, colors);
            if pad.copper.is_some() && resolved.is_none() {
                let opening_visible = pad.through_hole && pad.copper_layers.as_ref().is_some_and(|membership| colors.copper(membership).is_some());
                if !opening_visible {
                    return None;
                }
            } else if pad.copper.is_none() && !legacy_visible {
                return None;
            }
            let shape = resolved.as_ref().map_or(&pad.shape, |(land, _)| &land.shape);
            let corner_radius = resolved.as_ref().map_or(pad.corner_radius_nm, |(land, _)| land.corner_radius_nm);
            Some(board::PadDrawing {
                number: pad.number.clone(),
                center: camera.screen(pad.center, rect),
                copper: resolved.as_ref().map(|(land, _)| land.corners.map(|point| camera.screen(point, rect))),
                color: resolved.as_ref().map(|(_, color)| *color),
                contour: pad_ink_with_mesh(
                    shape,
                    resolved.as_ref().and_then(|(land, _)| land.analytic_layout_mesh()),
                    corner_radius,
                    (camera.screen(Point { x_nm: pad.center.x_nm + 1_000_000, y_nm: pad.center.y_nm }, rect) - camera.screen(pad.center, rect))
                        .length()
                        / 1_000_000.,
                    |point| camera.screen(point, rect),
                ),
                drill_radius: pad.drill_nm.map(|diameter| {
                    (camera.screen(Point { x_nm: pad.center.x_nm + diameter, y_nm: pad.center.y_nm }, rect) - camera.screen(pad.center, rect))
                        .length()
                        / 2.
                }),
                plated_slot: pad.plated_slot.map(|slot| {
                    let screen = |point| camera.screen(point, rect);
                    let diameter_end = Point { x_nm: pad.center.x_nm + slot.width_nm(), y_nm: pad.center.y_nm };
                    (slot.cap_centres().map(screen), (screen(diameter_end) - screen(pad.center)).length() / 2.)
                }),
                through_hole: pad.through_hole,
                net: pad.net.clone(),
            })
        })
        .collect();
    let graphics = footprint
        .graphics
        .iter()
        .filter_map(|graphic| {
            use pcbcraft_engine::board::definition::GraphicPurpose;
            let (purpose, style) = match graphic.purpose {
                GraphicPurpose::Fabrication => (LayerPurpose::Fabrication, board::GraphicStyle::Fabrication),
                GraphicPurpose::Silkscreen => (LayerPurpose::Silkscreen, board::GraphicStyle::Silkscreen),
                GraphicPurpose::Courtyard => (LayerPurpose::Courtyard, board::GraphicStyle::Courtyard),
            };
            colors.technical(purpose, graphic.side).map(|color| board::GraphicDrawing {
                triangles: graphic.triangles.clone(),
                points: graphic.points.iter().map(|p| camera.screen(*p, rect)).collect(),
                style,
                color: Some(color),
                closed: graphic.closed,
                reference: graphic.reference,
                stroke_width: graphic
                    .stroke_nm
                    .map(|width| (camera.screen(Point { x_nm: width, y_nm: 0 }, rect) - camera.screen(Point { x_nm: 0, y_nm: 0 }, rect)).length()),
            })
        })
        .chain(footprint.user_graphics.iter().filter_map(|graphic| {
            let color = colors.user.get(&graphic.layer)?;
            let width = (camera.screen(Point { x_nm: graphic.stroke_nm, y_nm: 0 }, rect) - camera.screen(Point { x_nm: 0, y_nm: 0 }, rect)).length();
            Some(board::GraphicDrawing {
                triangles: graphic.triangles.clone(),
                points: graphic.points.iter().map(|point| camera.screen(*point, rect)).collect(),
                style: board::GraphicStyle::Fabrication,
                color: Some(*color),
                closed: graphic.closed,
                reference: false,
                stroke_width: (graphic.stroke_nm != 0 || !graphic.triangles.is_empty()).then_some(width),
            })
        }))
        .collect();
    (pads, graphics)
}

/// Clip an actual segment against a rectangle; an empty corner of a diagonal's bounds is not a hit.
fn segment_in_box(a: egui::Pos2, b: egui::Pos2, window: egui::Rect) -> bool {
    let (mut enter, mut leave) = (0_f32, 1_f32);
    for (start, end, min, max) in [(a.x, b.x, window.left(), window.right()), (a.y, b.y, window.top(), window.bottom())] {
        let delta = end - start;
        if delta == 0. {
            if start < min || start > max {
                return false;
            }
        } else {
            let (x, y) = ((min - start) / delta, (max - start) / delta);
            enter = enter.max(x.min(y));
            leave = leave.min(x.max(y));
            if enter > leave {
                return false;
            }
        }
    }
    true
}

/// Copper, zone and graphic marquee hits follow physical strokes, exact circular arcs and via circles,
/// respecting hidden layers and category filters. A containment box requires the complete object; crossing needs one contact.
#[allow(clippy::too_many_arguments)]
fn geometry_for_box(
    project: BoardView<'_>,
    camera: &Camera,
    rect: egui::Rect,
    state: &BoardState,
    filters: crate::selection_filters::Filters,
    window: egui::Rect,
    crossing: bool,
) -> pcbcraft_engine::board::clipboard::BoardSelection {
    use pcbcraft_engine::board::clipboard::BoardSelection;
    let radius = |nm| (camera.screen(Point { x_nm: nm, y_nm: 0 }, rect) - camera.screen(Point { x_nm: 0, y_nm: 0 }, rect)).length();
    let stroke = |points: Vec<egui::Pos2>, closed: bool, width: f32| {
        if crossing {
            let expanded = window.expand(width / 2.);
            let count = points.len().saturating_sub(usize::from(!closed));
            points.iter().copied().zip(points.iter().copied().cycle().skip(1)).take(count).any(|(a, b)| segment_in_box(a, b, expanded))
        } else {
            let inset = window.shrink(width / 2.);
            inset.is_positive() && points.iter().all(|p| inset.contains(*p))
        }
    };
    let drawings = project
        .drawings()
        .into_iter()
        .filter(|d| filters.graphics && !state.hidden_layers.contains(&d.layer.to_string()))
        .filter(|d| {
            let width = d.stroke_nm.map_or(0., radius);
            if d.text.is_some() {
                let paths = project.drawing_text_paths(d);
                let mut hits = paths.iter().map(|points| stroke(points.iter().map(|p| camera.screen(*p, rect)).collect(), points.len() == 1, width));
                return !paths.is_empty() && if crossing { hits.any(|hit| hit) } else { hits.all(|hit| hit) };
            }
            if let Some(area) = project.resolved_drawing(d).code_bounds() {
                let corners = area.corners().map(|p| camera.screen(p, rect));
                // A crossing box inside the square touches none of its edges.
                return (crossing && egui::Rect::from_points(&corners).intersects(window)) || stroke(corners.to_vec(), true, 0.);
            }
            stroke(d.points.iter().map(|p| camera.screen(*p, rect)).collect(), d.closed, width)
        })
        .map(|d| d.id)
        .collect();
    let tracks = project
        .tracks()
        .iter()
        .filter(|t| filters.tracks && filters.permits_lock(t.locked) && !state.hidden_layers.contains(&t.layer.to_string()))
        .filter(|t| stroke(vec![camera.screen(t.start, rect), camera.screen(t.end, rect)], false, radius(t.width_nm)))
        .map(|t| t.id)
        .collect();
    let arcs = project
        .arc_tracks()
        .iter()
        .filter(|a| filters.tracks && !state.hidden_layers.contains(&a.layer.to_string()))
        .filter(|a| crate::board_tracks::arc_in_box(a, camera, rect, window, crossing))
        .map(|a| a.id)
        .collect();
    let zones = project
        .zones()
        .iter()
        .filter(|z| filters.zones && z.layers.iter().any(|layer| !state.hidden_layers.contains(&layer.to_string())))
        .filter(|zone| {
            let mut rings = std::iter::once(zone.points.as_slice()).chain(zone.holes.iter().map(Vec::as_slice));
            let hits = |ring: &[Point]| stroke(ring.iter().map(|point| camera.screen(*point, rect)).collect(), true, 0.);
            if crossing { rings.any(hits) } else { rings.all(hits) }
        })
        .map(|z| z.id)
        .collect();
    let visible_copper = project.layers().iter().any(|l| l.purpose == LayerPurpose::Copper && !state.hidden_layers.contains(&l.id.to_string()));
    let vias = project
        .vias()
        .iter()
        .filter(|v| filters.vias && filters.permits_lock(v.locked) && visible_copper)
        .filter(|v| {
            let center = camera.screen(v.at, rect);
            let radius = radius(v.diameter_nm / 2);
            if crossing {
                window.clamp(center).distance(center) <= radius
            } else {
                window.contains_rect(egui::Rect::from_center_size(center, egui::Vec2::splat(radius * 2.)))
            }
        })
        .map(|v| v.id)
        .collect();
    BoardSelection { drawings, zones, tracks, vias, arcs, ..Default::default() }
}

/// Select every visible supported physical object through the same geometry/category policy as
/// a marquee, without requiring a schematic camera or changing the project.
pub(super) fn all_visible(
    project: BoardView<'_>,
    state: &BoardState,
    filters: crate::selection_filters::Filters,
    appearance: &crate::board_appearance::Appearance,
) -> pcbcraft_engine::board::clipboard::BoardSelection {
    let camera = Camera::default();
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100., 100.));
    let visible = project
        .setup()
        .is_none_or(|s| s.layers().iter().any(|l| l.purpose == LayerPurpose::Copper && !state.hidden_layers.contains(&l.id.to_string())));
    let mut selected = geometry_for_box(project, &camera, rect, state, filters, egui::Rect::EVERYTHING, false);
    if filters.footprints {
        let colors = FootprintColors::new(appearance, project, state.active_layer.as_deref(), &state.hidden_layers);
        selected.footprints = project
            .footprints()
            .filter(|f| filters.permits_lock(f.locked))
            .filter(|f| {
                let (pads, graphics) = drawing(f, &camera, rect, visible, &colors);
                visible_footprint_bounds(f, &pads, &graphics, &camera, rect).is_positive()
            })
            .map(|f| f.id)
            .collect();
    }
    selected
}

/// Modifier boxes combine each category independently against the original mixed selection.
fn combine_box(
    base: &pcbcraft_engine::board::clipboard::BoardSelection,
    hits: pcbcraft_engine::board::clipboard::BoardSelection,
    add: bool,
    toggle: bool,
) -> pcbcraft_engine::board::clipboard::BoardSelection {
    /// Combine one ordered category with toggle taking precedence over additive selection.
    fn combine<T: Ord + Clone>(base: &BTreeSet<T>, hits: BTreeSet<T>, add: bool, toggle: bool) -> BTreeSet<T> {
        let mut selection = if add || toggle { base.clone() } else { BTreeSet::new() };
        for id in hits {
            if !toggle || !selection.remove(&id) {
                selection.insert(id);
            }
        }
        selection
    }
    pcbcraft_engine::board::clipboard::BoardSelection {
        footprints: combine(&base.footprints, hits.footprints, add, toggle),
        drawings: combine(&base.drawings, hits.drawings, add, toggle),
        zones: combine(&base.zones, hits.zones, add, toggle),
        tracks: combine(&base.tracks, hits.tracks, add, toggle),
        vias: combine(&base.vias, hits.vias, add, toggle),
        arcs: combine(&base.arcs, hits.arcs, add, toggle),
    }
}

#[cfg(test)]
mod overview_reference_tests {
    use pcbcraft_engine::board::silkscreen::TextReadability;

    /// Screen direction (egui, Y down) the overview designator's baseline runs along.
    fn direction(rotation: u16, bottom: bool, local: u16, readability: TextReadability) -> (i32, i32) {
        // The overview label is drawn only when the camera looks at the part's own side.
        let angle = super::overview_reference_angle(rotation, bottom, local, bottom, readability);
        let (sin, cos) = angle.sin_cos();
        (cos.round() as i32, sin.round() as i32)
    }

    const RIGHT: (i32, i32) = (1, 0);
    const LEFT: (i32, i32) = (-1, 0);
    const UP: (i32, i32) = (0, -1);
    const DOWN: (i32, i32) = (0, 1);

    /// At overview zoom the atlas label follows the board's readability setting like the
    /// physical strokes, Gerber silkscreen and assembly drawing: 180 degree parts read from
    /// the bottom, 90 degree parts from the right (or the left with the option), on both faces.
    #[test]
    fn overview_label_obeys_text_readability_on_both_faces() {
        for bottom in [false, true] {
            // Off keeps today's drawing: the label follows the part's turn.
            assert_eq!(direction(0, bottom, 0, TextReadability::Off), RIGHT);
            assert_eq!(direction(180, bottom, 0, TextReadability::Off), LEFT);
            for readability in [TextReadability::BottomOrRight, TextReadability::BottomOrLeft] {
                assert_eq!(direction(0, bottom, 0, readability), RIGHT, "{readability:?} bottom={bottom}");
                assert_eq!(direction(180, bottom, 0, readability), RIGHT, "{readability:?} bottom={bottom}");
                // A stored 180 degree text turn on a 0 degree part is also kept readable.
                assert_eq!(direction(0, bottom, 180, readability), RIGHT, "{readability:?} bottom={bottom}");
            }
            for rotation in [90, 270] {
                assert_eq!(direction(rotation, bottom, 0, TextReadability::BottomOrRight), UP, "right rotation={rotation} bottom={bottom}");
                assert_eq!(direction(rotation, bottom, 0, TextReadability::BottomOrLeft), DOWN, "left rotation={rotation} bottom={bottom}");
            }
        }
        // Off on the front: 90 degrees counterclockwise runs up the screen, 270 runs down.
        assert_eq!(direction(90, false, 0, TextReadability::Off), UP);
        assert_eq!(direction(270, false, 0, TextReadability::Off), DOWN);
    }
}

#[cfg(test)]
mod clipboard_geometry_tests {
    use super::*;
    /// A diagonal crossing is a stroke hit only where the segment actually enters the window.
    #[test]
    fn diagonal_corner_and_exact_contact_are_distinct() {
        let a = egui::pos2(0., 0.);
        let b = egui::pos2(10., 10.);
        assert!(!segment_in_box(a, b, egui::Rect::from_min_max(egui::pos2(0., 8.), egui::pos2(2., 10.))));
        assert!(segment_in_box(a, b, egui::Rect::from_min_max(egui::pos2(4., 4.), egui::pos2(6., 6.))));
        assert!(segment_in_box(a, b, egui::Rect::from_min_max(egui::pos2(10., 10.), egui::pos2(12., 12.))));
        assert!(!segment_in_box(egui::pos2(0., 0.), egui::pos2(0., 10.), egui::Rect::from_min_max(egui::pos2(1., 0.), egui::pos2(2., 10.))));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn compound_pad_ink_tessellates_copper_without_filling_the_hole() {
        use pcbcraft_engine::board::{
            compound_pad::{Anchor, CompoundPad, Primitive},
            definition::PadShape,
        };
        use pcbcraft_engine::schematic::Point;
        let geometry = std::sync::Arc::new(CompoundPad {
            anchor: Anchor::Circle,
            primitives: vec![Primitive::Circle {
                center: Point { x_nm: 600_000, y_nm: 0 },
                end: Point { x_nm: 1_200_000, y_nm: 0 },
                stroke_nm: 160_000,
                filled: false,
            }],
        });
        let material = geometry.material([200_000; 2]).unwrap();
        let mesh = super::pad_ink(&PadShape::Compound { geometry, offset_nm: 0, paste_anchor_height_nm: None }, Some(&material), 0, 0.001, |p| {
            egui::pos2(p.x_nm as f32 * 0.001, p.y_nm as f32 * 0.001)
        });
        let pcbcraft_chrome::board::PadContour::Mesh { points, triangles } = mesh else { panic!("expected triangulated pad") };
        assert!(!triangles.is_empty());
        assert!(points.iter().any(|point| point.x > 1_200.));
        let probe = egui::pos2(600., 0.);
        assert!(triangles.iter().all(|indices| {
            let [a, b, c] = indices.map(|index| points[index as usize]);
            let cross = |from: egui::Pos2, to: egui::Pos2| {
                let edge = to - from;
                let ray = probe - from;
                edge.x * ray.y - edge.y * ray.x
            };
            let sides = [cross(a, b), cross(b, c), cross(c, a)];
            sides.iter().any(|&side| side > 0.) && sides.iter().any(|&side| side < 0.)
        }));
    }

    use super::*;
    use pcbcraft_engine::board::definition::CircularNpth;

    /// A reference overlay is the reported box, not filled evidence or a midpoint marker. Only
    /// the exact other-net zone is traced, with its hole and no edit handles, in either view orientation.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn reference_range_paints_unfilled_bounds_and_exact_zone_rings() {
        use crate::board_reference_check::Location;
        use serde_json::json;

        let mut h = crate::tests::fill_harness();
        let session = &mut h.state_mut().session;
        let board = session.project().unwrap().boards().next().unwrap();
        let target = board.target;
        let (zone, layer) = (board.zones()[0].id, board.zones()[0].layers[0]);
        let hole =
            [[3_000_000, 1_000_000], [4_000_000, 1_000_000], [4_000_000, 2_000_000], [3_000_000, 2_000_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
        session
            .execute(
                pcbcraft_engine::board::zones::SET_ZONE,
                &json!({"board":target.board,"expected_revision":session.revision(),"zone":zone,"holes":[hole]}),
            )
            .unwrap();
        let board = session.project().unwrap().board_view(target).unwrap();
        let location = Location {
            bounds_nm: [2_000_000., 500_000., 5_000_000., 2_500_000.],
            layer,
            zone: Some(zone),
            marker: crate::board_reference_check::Marker::Finding,
        };
        let canvas = Rect::from_min_size(Pos2::ZERO, egui::vec2(1000., 700.));
        let uncovered = Rect::from_min_max(egui::pos2(200., 0.), egui::pos2(700., 640.));
        for mirrored in [false, true] {
            let mut camera = Camera::board();
            camera.set_mirrored(mirrored);
            camera.set_uncovered(canvas, uncovered);
            let frame = reference_range_rect(&camera, Rect::ZERO, location.frame_bounds_nm(board));
            assert!(camera.frame_bounds(frame));
            assert!(board.zones()[0].points.iter().all(|&point| uncovered.contains(camera.screen(point, canvas))));
            assert!(uncovered.contains_rect(reference_range_rect(&camera, canvas, location.bounds_nm)));
            for local in [
                Location { marker: crate::board_reference_check::Marker::MaterialWitness, ..location },
                Location { zone: None, ..location },
                Location { layer: uuid::Uuid::nil(), ..location },
            ] {
                assert_eq!(local.frame_bounds_nm(board), location.bounds_nm);
            }
            let focus = reference_range_rect(&camera, Rect::ZERO, location.bounds_nm);
            assert!(camera.frame_bounds(focus));
            let first = camera.screen(Point { x_nm: 2_000_000, y_nm: 500_000 }, canvas);
            let last = camera.screen(Point { x_nm: 5_000_000, y_nm: 2_500_000 }, canvas);
            assert_eq!(first.x > last.x, mirrored);
            let expected = Rect::from_two_pos(first, last);
            assert!(expected.is_positive() && uncovered.contains_rect(expected));

            let ctx = egui::Context::default();
            let output = ctx.run_ui(egui::RawInput { screen_rect: Some(canvas), ..Default::default() }, |ui| {
                paint_reference_location(&ui.painter().with_clip_rect(canvas), &camera, canvas, board, location);
            });
            let shapes: Vec<_> = output.shapes.iter().filter(|shape| shape.clip_rect == canvas).map(|shape| &shape.shape).collect();
            let rings: Vec<_> = std::iter::once(&board.zones()[0].points)
                .chain(&board.zones()[0].holes)
                .map(|ring| ring.iter().map(|&point| camera.screen(point, canvas)).collect::<Vec<_>>())
                .collect();
            assert!(
                matches!(shapes.as_slice(), [egui::Shape::Path(outer), egui::Shape::Path(hole), egui::Shape::Rect(back), egui::Shape::Rect(front)]
                if outer.closed && hole.closed && outer.points == rings[0] && hole.points == rings[1]
                && outer.fill == egui::Color32::TRANSPARENT && hole.fill == egui::Color32::TRANSPARENT
                && back.fill == egui::Color32::TRANSPARENT && front.fill == egui::Color32::TRANSPARENT
                && back.rect == expected && front.rect == expected)
            );
            output.drop_without_applying_deltas();
        }
    }

    /// Crossing includes the visible edge of a physical graphic, while enclosure requires
    /// its full width rather than only its centerline.
    #[test]
    fn graphic_marquee_accounts_for_physical_stroke() {
        let mut h = crate::tests::harness();
        h.state_mut().run("project.new", &serde_json::json!({"create_board":true}));
        h.run();
        let view = h.state().session().project().unwrap().boards().next().unwrap();
        let layer = view.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let revision = h.state().session().revision();
        h.state_mut().run(pcbcraft_engine::ADD_DRAWING, &serde_json::json!({"layer":layer,"points":[{"x_nm":0,"y_nm":0},{"x_nm":10_000_000,"y_nm":0}],"closed":false,"stroke_nm":2_540_000,"expected_revision":revision}));
        let view = h.state().session().project().unwrap().boards().next().unwrap();
        let camera = &h.state().views.active.camera;
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000., 700.));
        let a = camera.screen(Point { x_nm: 0, y_nm: 0 }, rect);
        let b = camera.screen(Point { x_nm: 10_000_000, y_nm: 0 }, rect);
        let half = 2_540_000. * camera.unit_step() / pcbcraft_engine::schematic::GRID_NM as f32 / 2.;
        let state = BoardState::default();
        let filters = crate::selection_filters::Filters::default();
        let crossing = egui::Rect::from_min_max(egui::pos2(a.x + 1., a.y + half - 1.), egui::pos2(b.x - 1., a.y + half + 1.));
        assert_eq!(geometry_for_box(view, camera, rect, &state, filters, crossing, true).drawings.len(), 1);
        let narrow = egui::Rect::from_min_max(a - egui::vec2(half + 1., half - 1.), b + egui::vec2(half + 1., half - 1.));
        assert!(geometry_for_box(view, camera, rect, &state, filters, narrow, false).drawings.is_empty());
        assert_eq!(geometry_for_box(view, camera, rect, &state, filters, narrow.expand(2.), false).drawings.len(), 1);
    }

    const OFFSET_HOLE: CircularNpth =
        CircularNpth { center: Point { x_nm: 8_000_000, y_nm: -9_000_000 }, diameter_nm: 3_000_000, machining: Vec::new(), finished_hole: None };

    /// Publish and place a footprint with a hole; optionally center a later footprint's pad over it.
    fn offset_hole_fixture(overlap: bool) -> pcbcraft_engine::Session {
        use pcbcraft_engine::authoring::{Action, Item, Kind, Primitive};

        let center = OFFSET_HOLE.center;
        let hole = OFFSET_HOLE;
        let mut editor = pcbcraft_engine::authoring::Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
        editor.execute(editor.revision(), Action::Insert { primitive: Primitive::NonPlatedHole { hole } }).unwrap();
        let item = editor.snapshot();
        let pad = item.footprint().unwrap().pads[0].center;
        placed_fixture(&item, overlap, (center.x_nm - pad.x_nm, center.y_nm - pad.y_nm))
    }

    /// Make the default footprint's pad 1 a vertical plated slot and centre a later footprint's
    /// surface pad 2 over the earlier footprint's slot.
    fn slot_overlap_fixture() -> pcbcraft_engine::Session {
        use pcbcraft_engine::authoring::{Action, Item, Kind, Primitive};
        use pcbcraft_engine::board::{
            definition::{CopperBinding, PadShape},
            slot::PlatedSlot,
        };

        let mut editor = pcbcraft_engine::authoring::Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
        let Primitive::Pad { pad: mut slotted } = editor.snapshot().objects[&1].clone() else { panic!("expected pad 1") };
        slotted.shape = PadShape::Oval;
        slotted.width_nm = 800_000;
        slotted.height_nm = 1_700_000;
        slotted.corner_radius_nm = 0;
        slotted.copper = CopperBinding::AllCopper;
        slotted.drill_nm = None;
        slotted.plated_slot = Some(PlatedSlot::new(400_000, 1_200_000, 90_000).unwrap());
        editor.execute(editor.revision(), Action::Replace { object: 1, primitive: Primitive::Pad { pad: slotted } }).unwrap();
        let item = editor.snapshot();
        let pads = item.footprint().unwrap().pads;
        let center = |number: &str| pads.iter().find(|pad| pad.number == number).unwrap().center;
        let (slot, land) = (center("1"), center("2"));
        placed_fixture(&item, true, (slot.x_nm - land.x_nm, slot.y_nm - land.y_nm))
    }

    /// Drag emphasis follows a displaced land and honors suppressed copper and rounded ends.
    #[test]
    fn drag_pad_contact_uses_exact_layer_land() {
        use pcbcraft_engine::board::view::ResolvedPadStack;

        let session = slot_overlap_fixture();
        let view = session.project().unwrap().boards().next().unwrap();
        let footprint = view.footprints().next().unwrap();
        let mut pad = footprint.pads.iter().find(|pad| pad.number == "1").unwrap().clone();
        let Some(CopperLayers::Resolved { layers, .. }) = pad.copper_layers.as_ref() else { panic!("expected resolved copper") };
        let [front, back] = [layers[0], layers[1]];
        let original = pad.copper_land_on(front).unwrap();
        let mut stack = ResolvedPadStack::default();
        stack.copper.extend([(front, None), (back, Some(original.clone()))]);
        stack.transform(|point| Point { x_nm: point.x_nm + 5_000_000, ..point }, |layer| layer, 0, false);
        pad.stack = Some(Box::new(stack));

        let moved = pad.copper_land_on(back).unwrap();
        let [_, top, right, _] = moved.contour().bounds();
        let tangent = Point { x_nm: right as i64, y_nm: moved.center.y_nm };
        let corner = Point { y_nm: top as i64, ..tangent };
        assert!(moved.contains_point(tangent));
        assert!(!moved.contains_point(corner));
        assert!(!pad_touches_drag(&pad, &BTreeMap::from([(front, vec![original.center, tangent])])));
        assert!(!pad_touches_drag(&pad, &BTreeMap::from([(back, vec![original.center, corner])])));
        assert!(pad_touches_drag(&pad, &BTreeMap::from([(back, vec![original.center, corner, tangent])])));
    }

    /// Publish `item` and place it at the origin; with `overlap`, place a second copy at `second`.
    fn placed_fixture(item: &pcbcraft_engine::authoring::Item, overlap: bool, second: (i64, i64)) -> pcbcraft_engine::Session {
        use serde_json::json;

        let definition = item.footprint().unwrap();
        let manifest = json!({"format":pcbcraft_engine::library::LIBRARY_FORMAT,"id":definition.library,"name":"Synthetic fixture","license":definition.license}).to_string();
        let document = item.export_native().unwrap().to_string();
        let mut s = pcbcraft_engine::Session::default();
        s.apply("project.new", &json!({"create_board":true})).unwrap();
        s.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
        s.execute("library.load_source", &json!({"source":"fixture","documents":{"library.json":manifest,"footprints/mounting.json":document}}))
            .unwrap();
        for i in 0..if overlap { 2 } else { 1 } {
            s.apply(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":i*20_000_000,"y_nm":0,"expected_revision":s.revision()}))
                .unwrap();
        }
        let components: Vec<_> = s.project().unwrap().components().map(|component| component.id()).collect();
        for component in &components {
            s.apply(pcbcraft_engine::ASSIGN_FOOTPRINT, &json!({"component":component,"library":definition.library,"definition":definition.id,"definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":s.revision()})).unwrap();
        }
        s.apply(pcbcraft_engine::INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();
        for (component, (x, y)) in components.iter().zip([(0, 0), second]) {
            s.apply(pcbcraft_engine::PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":x,"y_nm":y,"expected_revision":s.revision()}))
                .unwrap();
        }
        s
    }

    /// A published offset hole remains available to picking and Select All with copper hidden.
    #[test]
    fn offset_hole_extends_visible_bounds_with_copper_hidden() {
        let hole = OFFSET_HOLE;
        let s = offset_hole_fixture(false);
        let view = s.project().unwrap().boards().next().unwrap();
        let mut footprint = view.footprints().next().unwrap();
        let mut state = BoardState::default();
        state.hidden_layers.extend(view.layers().into_iter().map(|layer| layer.id.to_string()));
        let appearance = crate::board_appearance::Appearance::default();
        let camera = Camera::default();
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(1000., 700.));
        let colors = FootprintColors::new(&appearance, view, None, &state.hidden_layers);
        let (pads, graphics) = drawing(&footprint, &camera, rect, false, &colors);
        assert!(pads.is_empty() && graphics.is_empty());
        let bounds = visible_footprint_bounds(&footprint, &pads, &graphics, &camera, rect);
        assert!(bounds.contains(camera.screen(hole.center, rect)));
        let all = all_visible(view, &state, crate::selection_filters::Filters::default(), &appearance);
        assert!(all.footprints.contains(&footprint.id));
        let (pads, graphics) = drawing(&footprint, &camera, rect, true, &FootprintColors::new(&appearance, view, None, &Default::default()));
        let with_hole = visible_footprint_bounds(&footprint, &pads, &graphics, &camera, rect);
        footprint.non_plated_holes.clear();
        let without = visible_footprint_bounds(&footprint, &pads, &graphics, &camera, rect);
        assert!(with_hole.top() < without.top());
    }

    /// The real board and rotated group-preview painters put the first drill over the second pad.
    #[test]
    fn earlier_footprint_opening_paints_over_later_copper() {
        use crate::editor_view::{EditorView, ViewId};
        use egui::{Color32, Shape};

        let s = offset_hole_fixture(true);
        let view = s.project().unwrap().boards().next().unwrap();
        let footprints: Vec<_> = view.footprints().collect();
        assert_eq!(footprints.len(), 2);
        let hole = &footprints[0].non_plated_holes[0];
        assert_eq!(hole.center, OFFSET_HOLE.center);
        assert!(footprints[1].pads.iter().any(|pad| pad.center == hole.center && pad.copper.is_some()));
        let mut editor = EditorView::new(ViewId(1));
        editor.sync(&s);
        let source = editor.input(&s).unwrap();
        let appearance = crate::board_appearance::Appearance::default();
        let shift = Point { x_nm: 3_000_000, y_nm: -2_000_000 };
        for preview in [false, true] {
            let ctx = egui::Context::default();
            pcbcraft_chrome::install(&ctx);
            let mut camera = Camera::board();
            let mut state = BoardState::default();
            let mut opening = hole.clone();
            if preview {
                state.placement = Some(Placement {
                    source,
                    components: footprints.iter().map(|f| f.component.clone()).collect(),
                    candidate: s.snapshot().unwrap(),
                    handoff: false,
                    origin: Point { x_nm: 0, y_nm: 0 },
                    position: shift,
                    rotation: 90,
                });
                let (x, y) = rotate(hole.center.x_nm, hole.center.y_nm, 1);
                opening.center = Point { x_nm: x + shift.x_nm, y_nm: y + shift.y_nm };
            }
            let mut projected = (Pos2::ZERO, 0.);
            let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(1000., 700.));
            let mut output = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
                let rect = ui.available_rect_before_wrap();
                show(
                    ui,
                    view,
                    &mut camera,
                    &mut state,
                    Some(source),
                    &BTreeSet::new(),
                    None,
                    Default::default(),
                    &appearance,
                    preview,
                    preview,
                    &mut crate::nav_mode::NavToggleState::default(),
                    false,
                    Navigation::default(),
                    crate::preferences::RoutingPreferences::default(),
                    0,
                    pcbcraft_chrome::grid::Style::Off,
                    "PCB canvas",
                    &[],
                    Overlays::default(),
                    pcbcraft_chrome::units::Unit::Mm,
                    &crate::keymap::Keymap::default(),
                    None,
                    None,
                    false,
                );
                projected = hole_circle(&opening, &camera, rect);
            });
            // This headless pass inspects shapes without a renderer to consume the font atlas updates.
            output.textures_delta.clear();
            let (center, radius) = projected;
            let s = pcbcraft_chrome::canvas_scheme::active();
            let ink = if preview { s.selection } else { s.text };
            let copper = output.shapes.iter().rposition(|shape| shape.clip_rect.contains(center) && matches!(&shape.shape,
                Shape::Path(path) if path.closed && path.fill != Color32::TRANSPARENT && Rect::from_points(&path.points).center().distance(center) < 0.1
            )).expect("later pad is painted centered on the opening");
            let opening = output
                .shapes
                .iter()
                .position(|shape| {
                    shape.clip_rect.contains(center)
                        && matches!(&shape.shape,
                            Shape::Circle(circle) if circle.center.distance(center) < 0.1 && (circle.radius - radius).abs() < 0.1
                                && circle.fill == s.non_plated_hole && circle.stroke.color == ink
                        )
                })
                .expect("earlier opening is painted with the correct selection outline");
            assert!(opening > copper, "the later pad would hide the earlier opening (preview={preview})");
        }
    }

    /// The real board and rotated group-preview painters put the first footprint's plated slot
    /// opening, outline and pad label over the second footprint's copper.
    #[test]
    fn earlier_footprint_slot_opening_paints_over_later_copper() {
        use crate::editor_view::{EditorView, ViewId};
        use egui::{Color32, Shape};

        let s = slot_overlap_fixture();
        let view = s.project().unwrap().boards().next().unwrap();
        let footprints: Vec<_> = view.footprints().collect();
        assert_eq!(footprints.len(), 2);
        let slot = footprints[0].pads.iter().find(|pad| pad.plated_slot.is_some()).expect("earlier footprint has a plated slot").center;
        assert!(footprints[1].pads.iter().any(|pad| pad.center == slot && pad.copper.is_some() && pad.plated_slot.is_none()));
        let mut editor = EditorView::new(ViewId(1));
        editor.sync(&s);
        let source = editor.input(&s).unwrap();
        let appearance = crate::board_appearance::Appearance::default();
        let shift = Point { x_nm: 3_000_000, y_nm: -2_000_000 };
        for preview in [false, true] {
            let ctx = egui::Context::default();
            pcbcraft_chrome::install(&ctx);
            let mut camera = Camera::board();
            let mut state = BoardState::default();
            let mut opening = slot;
            if preview {
                state.placement = Some(Placement {
                    source,
                    components: footprints.iter().map(|f| f.component.clone()).collect(),
                    candidate: s.snapshot().unwrap(),
                    handoff: false,
                    origin: Point { x_nm: 0, y_nm: 0 },
                    position: shift,
                    rotation: 90,
                });
                let (x, y) = rotate(slot.x_nm, slot.y_nm, 1);
                opening = Point { x_nm: x + shift.x_nm, y_nm: y + shift.y_nm };
            }
            let mut center = Pos2::ZERO;
            let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(1000., 700.));
            let mut output = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
                let rect = ui.available_rect_before_wrap();
                show(
                    ui,
                    view,
                    &mut camera,
                    &mut state,
                    Some(source),
                    &BTreeSet::new(),
                    None,
                    Default::default(),
                    &appearance,
                    preview,
                    preview,
                    &mut crate::nav_mode::NavToggleState::default(),
                    false,
                    Navigation::default(),
                    crate::preferences::RoutingPreferences::default(),
                    0,
                    pcbcraft_chrome::grid::Style::Off,
                    "PCB canvas",
                    &[],
                    Overlays::default(),
                    pcbcraft_chrome::units::Unit::Mm,
                    &crate::keymap::Keymap::default(),
                    None,
                    None,
                    false,
                );
                center = camera.screen(opening, rect);
            });
            // This headless pass inspects shapes without a renderer to consume the font atlas updates.
            output.textures_delta.clear();
            let s = pcbcraft_chrome::canvas_scheme::active();
            let centred = |path: &egui::epaint::PathShape| path.closed && Rect::from_points(&path.points).center().distance(center) < 0.1;
            let copper = output
                .shapes
                .iter()
                .rposition(|shape| {
                    shape.clip_rect.contains(center)
                        && matches!(&shape.shape,
                            Shape::Path(path) if centred(path) && path.fill != Color32::TRANSPARENT && path.fill != s.background
                        )
                })
                .expect("later pad is painted centered on the slot");
            let fill = output
                .shapes
                .iter()
                .position(|shape| matches!(&shape.shape, Shape::Path(path) if centred(path) && path.fill == s.background))
                .expect("earlier slot opening is painted");
            let outline = output
                .shapes
                .iter()
                .rposition(|shape| matches!(&shape.shape, Shape::Path(path) if centred(path) && path.fill == Color32::TRANSPARENT))
                .expect("earlier slot outline is painted");
            assert!(fill > copper, "the later pad would hide the earlier slot opening (preview={preview})");
            assert!(outline > fill, "the slot outline must stay above its opening (preview={preview})");
        }
    }

    const GUIDE_POINTS: [Point; 2] = [Point { x_nm: 1_000_000, y_nm: 3_000_000 }, Point { x_nm: 4_000_000, y_nm: 3_000_000 }];

    /// Import a connected footprint whose user-layer guide can be transformed independently of its pads.
    fn user_artwork_fixture() -> pcbcraft_engine::Session {
        let schematic = r#"(kicad_sch (version 20231120)
            (lib_symbols (symbol "Test:Guide" (property "Reference" "U")
                (symbol "Guide_1_1"
                    (pin passive line (at -2.54 0 0) (length 1.27) (name "~") (number "1")))))
            (symbol (lib_id "Test:Guide") (at 20 20 0) (unit 1) (property "Reference" "U1")))"#;
        let board = r#"(kicad_pcb (version 20260206)
            (footprint "Test:Guide" (layer "F.Cu") (at 0 0) (property "Reference" "U1")
                (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu" "F.Mask"))
                (fp_line (start 1 3) (end 4 3) (stroke (width 0.12) (type solid)) (layer "Dwgs.User"))
                (fp_rect (start 1 4) (end 3 5) (stroke (width 0) (type solid)) (fill solid) (layer "Dwgs.User"))))"#;
        let imported = pcbcraft_engine::kicad_import::import(schematic, "Footprint preview").unwrap();
        let imported = pcbcraft_engine::kicad_import::board::import(imported, board).unwrap();
        let mut session = pcbcraft_engine::Session::default();
        session.open_snapshot(imported.project);
        session
    }

    /// A drag or property edit shows the same guide pose that the committed transform produces.
    #[test]
    fn footprint_user_artwork_pose_preview_matches_commit() {
        use crate::editor_view::{EditorView, ViewId};
        use serde_json::json;

        let mut session = user_artwork_fixture();
        let mut editor = EditorView::new(ViewId(1));
        editor.sync(&session);
        let source = editor.input(&session).unwrap();
        let board = session.project().unwrap().boards().next().unwrap();
        let mut preview = board.footprints().next().unwrap().into_owned();
        let user = &preview.user_graphics[0];
        let layer = user.layer;
        let width = user.stroke_nm;
        assert_eq!(user.points, GUIDE_POINTS);
        let destination = Point { x_nm: 3_000_000, y_nm: -2_000_000 };
        preview_footprint(&mut preview, source, board, destination, 90, true);
        assert_eq!(session.project().unwrap().boards().next().unwrap().footprints().next().unwrap().user_graphics[0].points, GUIDE_POINTS);

        session
            .apply(
                pcbcraft_engine::SET_FOOTPRINT_TRANSFORM,
                &json!({
                    "footprint":preview.id, "x_nm":destination.x_nm, "y_nm":destination.y_nm, "rotation":90, "side":"back",
                    "expected_revision":session.revision()
                }),
            )
            .unwrap();
        let committed = session.project().unwrap().boards().next().unwrap().footprints().next().unwrap();
        let actual = &preview.user_graphics[0];
        assert_eq!(actual.points, committed.user_graphics[0].points);
        assert_ne!(actual.points, GUIDE_POINTS);
        assert_eq!((actual.layer, actual.stroke_nm, actual.closed), (layer, width, false));
    }

    /// A pose preview with text readability enabled matches the committed live Fabrication
    /// Reference strokes across 180° and 90° turns on both front and back faces.
    #[test]
    fn footprint_live_reference_artwork_pose_preview_matches_commit() {
        use crate::editor_view::{EditorView, ViewId};
        use pcbcraft_engine::board::silkscreen::{Settings, TextReadability};
        use serde_json::json;

        let schematic = r#"(kicad_sch (version 20231120)
            (lib_symbols (symbol "Test:Guide" (property "Reference" "U")
                (symbol "Guide_1_1"
                    (pin passive line (at -2.54 0 0) (length 1.27) (name "~") (number "1")))))
            (symbol (lib_id "Test:Guide") (at 20 20 0) (unit 1) (property "Reference" "U1")))"#;
        let board_sexpr = r#"(kicad_pcb (version 20260206)
            (footprint "Test:Guide" (layer "F.Cu") (at 0 0)
                (property "Reference" "U1" (at 0 1.5 0) (layer "F.Fab") (effects (font (size 1 1) (thickness 0.15))))
                (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu" "F.Mask"))))"#;
        let imported = pcbcraft_engine::kicad_import::import(schematic, "Fab ref preview").unwrap();
        let imported = pcbcraft_engine::kicad_import::board::import(imported, board_sexpr).unwrap();
        let mut session = pcbcraft_engine::Session::default();
        session.open_snapshot(imported.project);
        assert!(
            !session.project().unwrap().boards().next().unwrap().footprints().next().unwrap().user_graphics.is_empty(),
            "visible F.Fab Reference property should project into user_graphics"
        );

        let destination = Point { x_nm: 3_000_000, y_nm: -2_000_000 };
        for mode in [TextReadability::BottomOrRight, TextReadability::BottomOrLeft] {
            let settings = Settings { text_readability: mode, ..Settings::default() };
            session.apply(pcbcraft_engine::SET_SILKSCREEN, &json!({"settings": settings, "expected_revision": session.revision()})).unwrap();
            for (rotation, bottom) in [(180, false), (90, false), (180, true), (90, true)] {
                let mut editor = EditorView::new(ViewId(1));
                editor.sync(&session);
                let source = editor.input(&session).unwrap();
                let board = session.project().unwrap().boards().next().unwrap();
                let mut preview = board.footprints().next().unwrap().into_owned();
                preview_footprint(&mut preview, source, board, destination, rotation, bottom);

                let side = if bottom { "back" } else { "front" };
                session
                    .apply(
                        pcbcraft_engine::SET_FOOTPRINT_TRANSFORM,
                        &json!({
                            "footprint": preview.id,
                            "x_nm": destination.x_nm,
                            "y_nm": destination.y_nm,
                            "rotation": rotation,
                            "side": side,
                            "expected_revision": session.revision()
                        }),
                    )
                    .unwrap();
                let committed = session.project().unwrap().boards().next().unwrap().footprints().next().unwrap();
                let preview_points: Vec<_> = preview.user_graphics.iter().map(|g| (g.layer, g.points.as_slice())).collect();
                let committed_points: Vec<_> = committed.user_graphics.iter().map(|g| (g.layer, g.points.as_slice())).collect();
                assert_eq!(preview_points, committed_points, "pose preview mismatch for {mode:?} rot={rotation} bottom={bottom}");
                assert!(!preview_points.is_empty());
            }
        }
    }

    /// The placement painter draws the imported guide at its rotated group destination, moved
    /// from the anchor the candidate was laid out at: a large Update PCB group starts centred on
    /// the board origin rather than at it.
    #[test]
    fn footprint_user_artwork_moves_in_group_placement_preview() {
        use crate::editor_view::{EditorView, ViewId};

        let session = user_artwork_fixture();
        let view = session.project().unwrap().boards().next().unwrap();
        let footprint = view.footprints().next().unwrap();
        let mut editor = EditorView::new(ViewId(1));
        editor.sync(&session);
        let source = editor.input(&session).unwrap();
        let mut state = BoardState::default();
        let shift = Point { x_nm: 7_000_000, y_nm: -8_000_000 };
        let origin = Point { x_nm: 2_000_000, y_nm: -3_000_000 };
        state.placement = Some(Placement {
            source,
            components: vec![footprint.component],
            candidate: session.snapshot().unwrap(),
            handoff: false,
            origin,
            position: shift,
            rotation: 90,
        });
        let appearance = crate::board_appearance::Appearance::default();
        let ctx = egui::Context::default();
        pcbcraft_chrome::install(&ctx);
        let mut camera = Camera::board();
        let mut expected = [Pos2::ZERO; 2];
        let mut fill_vertices = Vec::new();
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(1000., 700.));
        let mut output = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            let rect = ui.available_rect_before_wrap();
            show(
                ui,
                view,
                &mut camera,
                &mut state,
                Some(source),
                &BTreeSet::new(),
                None,
                Default::default(),
                &appearance,
                true,
                true,
                &mut crate::nav_mode::NavToggleState::default(),
                false,
                Navigation::default(),
                crate::preferences::RoutingPreferences::default(),
                0,
                pcbcraft_chrome::grid::Style::Off,
                "PCB canvas",
                &[],
                Overlays::default(),
                pcbcraft_chrome::units::Unit::Mm,
                &crate::keymap::Keymap::default(),
                None,
                None,
                false,
            );
            let moved = |point: Point| {
                let (x, y) = rotate(point.x_nm - origin.x_nm, point.y_nm - origin.y_nm, 1);
                camera.screen(Point { x_nm: shift.x_nm + x, y_nm: shift.y_nm + y }, rect)
            };
            expected = GUIDE_POINTS.map(moved);
            fill_vertices = footprint.user_graphics[1].points.iter().copied().map(moved).collect();
        });
        output.textures_delta.clear();
        assert!(
            output.shapes.iter().any(|clipped| matches!(&clipped.shape,
                egui::Shape::LineSegment { points, .. } if points[0].distance(expected[0]) < 0.1 && points[1].distance(expected[1]) < 0.1
            )),
            "expected the guide at the rotated group position"
        );
        assert!(output.shapes.iter().any(|clipped| matches!(&clipped.shape, egui::Shape::Mesh(mesh)
            if mesh.indices.len() == 6 && mesh.vertices.len() == fill_vertices.len()
                && mesh.vertices.iter().zip(&fill_vertices).all(|(vertex, point)| vertex.pos.distance(*point) < 0.1))));
    }

    /// Whole-degree source poses move without changing their resolved offsets; side changes and
    /// rotations agree with canonical engine geometry within its nanometer rounding precision.
    #[test]
    fn repose_preserves_whole_degree_poses() {
        let local = (3_345_678, 1_234_567);
        for from_angle in [0, 17, 45, 127, 359] {
            for from_bottom in [false, true] {
                let point = rotate_board(if from_bottom { -local.0 } else { local.0 }, local.1, from_angle);
                let from = (from_angle, from_bottom);
                assert_eq!(repose(point.0, point.1, from, from), point, "unchanged pose {from:?}");
                for to_angle in [from_angle, (from_angle + 90) % 360, (from_angle + 37) % 360] {
                    for to_bottom in [false, true] {
                        let to = (to_angle, to_bottom);
                        let expected = rotate_board(if to_bottom { -local.0 } else { local.0 }, local.1, to_angle);
                        let actual = repose(point.0, point.1, from, to);
                        assert!(
                            (actual.0 - expected.0).abs() <= 1 && (actual.1 - expected.1).abs() <= 1,
                            "{from:?} -> {to:?}: {actual:?} vs {expected:?}"
                        );
                    }
                }
                assert_eq!(repose(point.0, point.1, from, ((from_angle + 90) % 360, from_bottom)), rotate(point.0, point.1, 1));
            }
        }
    }

    /// A side change mirrors local X about the origin; same-side moves match one combined turn.
    #[test]
    fn repose_mirrors_on_flip_and_composes_turns() {
        assert_eq!(repose(3, 1, (0, false), (0, true)), (-3, 1));
        assert_eq!(repose(3, 1, (0, false), (90, false)), rotate(3, 1, 1));
        assert_eq!(repose(3, 1, (90, false), (180, false)), rotate(3, 1, 1));
        let there = repose(3, 1, (90, false), (90, true));
        assert_eq!(repose(there.0, there.1, (90, true), (90, false)), (3, 1), "flipping back restores the offset");
    }
}
