//! View-local mixed board pickup; geometry authority and publication belong to the engine.
use crate::{
    Dialog, PcbApp, ViewId,
    canvas_camera::pointer_release,
    editor_view::{BoardState, ForceVectorsCache, PreviewRatsnestCache, RatsnestCacheEntry, ViewInput},
};
use egui::{Context, PointerButton, Rect, Ui};
use pcbcraft_engine::{
    Project,
    board::{
        clipboard::BoardSelection,
        movement::{MOVE_ITEMS, MovePlan},
    },
    schematic::Point,
};
use std::{collections::BTreeSet, sync::Arc};

/// One group owns its input until placed or cancelled; a cancellation frame swallows release.
#[derive(Debug, Default)]
pub(super) struct State {
    draft: Option<Draft>,
    cancelled: bool,
    pending_drag: Option<DragPickup>,
    split_pan: Option<SplitPan>,
    /// Number of footprints solved by `placement_forces` during group-move preview draws.
    #[cfg(test)]
    pub(crate) force_vectors_solved: usize,
    /// Number of uncached ratsnest builds performed during group-move preview draws.
    #[cfg(test)]
    pub(crate) ratsnest_builds: usize,
}

#[derive(Clone, Copy, Debug)]
struct SplitPan {
    peer: ViewId,
    last: egui::Pos2,
    click: Option<(egui::Pos2, f64)>,
}

impl SplitPan {
    /// Preserve short taps; on the first real pan sample apply the full move from the press.
    fn sample(&mut self, pos: egui::Pos2, time: f64, click_dist: f32, click_duration: f64) -> egui::Vec2 {
        if let Some((origin, started)) = self.click {
            if pos.distance(origin) <= click_dist && time - started <= click_duration {
                return egui::Vec2::ZERO;
            }
            self.click = None;
        }
        let delta = pos - self.last;
        self.last = pos;
        delta
    }
}

/// The input, snapped press location and selection captured when the drag starts.
#[derive(Debug)]
struct DragPickup {
    source: ViewInput,
    anchor: Point,
    items: BoardSelection,
}
#[derive(Debug)]
struct Draft {
    source: ViewInput,
    pickup: bool,
    drag: bool,
    plan: MovePlan,
    /// An unselected track ends on a selected via, so preview and commit keep it attached.
    preserve: bool,
    items: BoardSelection,
    anchor: Point,
    delta: Point,
    shown: Arc<Project>,
    /// Snapshot-keyed ratsnest reused while `shown`, board target and ready zone fill stay unchanged.
    preview_ratsnest: Option<PreviewRatsnestCache>,
    /// Force vectors cached across preview draws so unchanged previews and stationary parts avoid
    /// re-solving on every repaint or release frame.
    preview_forces: Option<ForceVectorsCache>,
    error: Option<String>,
    hidden: BTreeSet<String>,
    layer: Option<String>,
    filters: crate::selection_filters::Filters,
}
impl State {
    /// Pending cancellation also owns the current release, preventing a new single-item gesture.
    pub(super) fn active(&self) -> bool {
        self.has_pending_edit() || self.cancelled
    }
    /// A cancelled pickup still owns a release, but has no preview left to protect.
    pub(super) fn has_pending_edit(&self) -> bool {
        self.draft.is_some() || self.pending_drag.is_some()
    }
    /// Discard preview geometry while preserving selection and the source project.
    pub(super) fn cancel(&mut self) {
        self.split_pan = None;
        let requested = self.pending_drag.take().is_some();
        self.cancelled |= self.draft.take().is_some() || requested;
    }
    /// Keep the press anchor, input and selection until the group takes over on the next pass.
    pub(super) fn request_drag(&mut self, source: ViewInput, anchor: Point, items: BoardSelection) {
        self.pending_drag = Some(DragPickup { source, anchor, items });
    }
    /// Drop a secondary capture when the editor can no longer grant pointer input.
    pub(super) fn clear_split_pan(&mut self) {
        self.split_pan = None;
    }

    /// The captured authority for Primary, including the pickup before the draft is painted.
    pub(super) fn held_source(&self) -> Option<ViewInput> {
        self.draft.as_ref().filter(|draft| draft.drag).map(|draft| draft.source).or_else(|| self.pending_drag.as_ref().map(|pickup| pickup.source))
    }
    /// Escape leaves the complete selection intact for another pickup.
    pub(super) fn escape(&mut self) -> bool {
        let had = self.active();
        self.cancel();
        had
    }
}
/// Reuse the preview ratsnest while the preview `Project` snapshot, target board and ready zone
/// fill stay unchanged. When the preview still equals `original`, reuse the view's existing
/// ratsnest cache instead of rebuilding; otherwise build once for this preview snapshot.
fn resolve_preview_ratsnest(
    previous: Option<&PreviewRatsnestCache>,
    shown: &Arc<Project>,
    original: &Arc<Project>,
    view_input: Option<ViewInput>,
    view_ratsnest: Option<&RatsnestCacheEntry>,
    board: pcbcraft_engine::board::view::BoardView<'_>,
    #[cfg(test)] builds: &mut usize,
) -> PreviewRatsnestCache {
    let fill = board.filled_zones().and_then(Result::ok);
    if let Some(cached) = previous
        && Arc::ptr_eq(&cached.project, shown)
        && cached.board == board.target
        && cached.fill.as_ref().map(Arc::as_ptr) == fill.as_ref().map(Arc::as_ptr)
    {
        return cached.clone();
    }
    if Arc::ptr_eq(shown, original)
        && let Some((input, cached, cached_fill)) = view_ratsnest
        && Some(*input) == view_input
        && cached.board == board.target
        && cached_fill.as_ref().map(Arc::as_ptr) == fill.as_ref().map(Arc::as_ptr)
    {
        return PreviewRatsnestCache { project: Arc::clone(shown), board: board.target, fill, ratsnest: Some(Arc::clone(cached)) };
    }
    #[cfg(test)]
    {
        *builds += 1;
    }
    let ratsnest = board.ratsnest().ok().map(Arc::new);
    PreviewRatsnestCache { project: Arc::clone(shown), board: board.target, fill, ratsnest }
}

/// A captured mixed selection must remain completely visible and pickable, never reduced to a subset.
fn subset(a: &BoardSelection, b: &BoardSelection) -> bool {
    a.footprints.is_subset(&b.footprints)
        && a.drawings.is_subset(&b.drawings)
        && a.zones.is_subset(&b.zones)
        && a.tracks.is_subset(&b.tracks)
        && a.vias.is_subset(&b.vias)
        && a.arcs.is_subset(&b.arcs)
}
/// A secondary press on this canvas cancels the group move. A press over another pane or on a
/// floating card or window above the canvas is not handled here; each press is judged where it landed.
fn secondary_pressed_here(ui: &Ui, rect: Rect, held_drag: bool) -> bool {
    let presses: Vec<egui::Pos2> = ui.input(|input| {
        input
            .events
            .iter()
            // A held drag ends at the first Primary release; later presses belong to idle input.
            .take_while(|event| !held_drag || !matches!(event, egui::Event::PointerButton { button: PointerButton::Primary, pressed: false, .. }))
            .filter_map(|event| match event {
                egui::Event::PointerButton { pos, button: PointerButton::Secondary, pressed: true, .. } => Some(*pos),
                _ => None,
            })
            .collect()
    });
    presses.into_iter().any(|pos| {
        rect.contains(pos) && ui.ctx().layer_id_at(pos).is_none_or(|layer| layer == ui.layer_id() || layer.order == egui::Order::Background)
    })
}
impl PcbApp {
    /// A held group drag retains edit focus. egui has a single drag response, so a secondary
    /// pan beginning on a split peer is routed directly to that peer's camera while Primary owns it.
    pub(super) fn split_group_secondary_pan(&mut self, ctx: &Context) -> Vec<usize> {
        let owner = self.views.active.id();
        let source = self.views.active.input(&self.session);
        let movement = &mut self.views.active.board.movement;
        let mut pan = movement.split_pan.take();
        if !self.preferences.navigation.right_drag_pan
            || source.is_none()
            || source != movement.held_source()
            || self.files.busy()
            || self.project_action_pending()
        {
            return Vec::new();
        }
        let (time, focused, held, events) = ctx.input(|i| (i.time, i.focused, i.pointer.button_down(PointerButton::Secondary), i.events.clone()));
        if !focused
            || events.iter().any(|e| matches!(e, egui::Event::WindowFocused(false) | egui::Event::Key { key: egui::Key::Escape, pressed: true, .. }))
        {
            return Vec::new();
        }
        let (click_dist, click_duration) = ctx.options(|o| (o.input_options.max_click_dist, o.input_options.max_click_duration));
        let mut panned_releases = Vec::new();
        for (index, event) in events.into_iter().enumerate() {
            match event {
                egui::Event::PointerButton { pos, button: PointerButton::Secondary, pressed: true, .. } => {
                    pan = self.split_pan_peer(ctx, owner, pos).map(|peer| SplitPan { peer, last: pos, click: Some((pos, time)) });
                }
                egui::Event::PointerMoved(pos) | egui::Event::PointerButton { pos, button: PointerButton::Secondary, pressed: false, .. } => {
                    if let Some(capture) = &mut pan {
                        let delta = capture.sample(pos, time, click_dist, click_duration);
                        if delta != egui::Vec2::ZERO
                            && let Some(view) = self.views.view_mut(capture.peer)
                        {
                            view.camera.pan_by(delta);
                            ctx.request_repaint();
                        }
                        if matches!(event, egui::Event::PointerButton { .. }) {
                            if capture.click.is_none() {
                                panned_releases.push(index);
                            }
                            pan = None;
                        }
                    }
                }
                // Earlier peer samples have already been applied. Never pan on later samples
                // after Primary releases, even when all events arrive in one frame.
                egui::Event::PointerButton { button: PointerButton::Primary, pressed: false, .. } | egui::Event::PointerGone => {
                    pan = None;
                    break;
                }
                egui::Event::PointerButton { pressed: true, .. } => return panned_releases,
                _ => {}
            }
        }
        if held && ctx.input(|i| i.pointer.primary_down()) {
            self.views.active.board.movement.split_pan = pan;
        }
        // Suppress only the release that closed each actual pan, not a later click.
        panned_releases
    }

    /// Find an uncovered project canvas in the same host, excluding the drag owner and headers.
    pub(super) fn split_pan_peer(&self, ctx: &Context, owner: ViewId, pos: egui::Pos2) -> Option<ViewId> {
        if ctx.layer_id_at(pos).is_some_and(|layer| layer.order != egui::Order::Background) {
            return None;
        }
        let host = self.views.hosts.get(&self.views.host)?;
        host.rects.iter().find_map(|(id, rect)| {
            let canvas = Rect::from_min_max(rect.min + egui::vec2(0., pcbcraft_chrome::editor::header_height()), rect.max);
            (*id != owner
                && canvas.contains(pos)
                && self
                    .views
                    .view(*id)
                    .is_some_and(|view| view.input(&self.session).is_some() && !view.canvas_cards.iter().any(|card| card.contains(pos))))
            .then_some(*id)
        })
    }

    /// The shared egui drag response is already owned by Primary, not by Secondary (which
    /// might even have started off-canvas). Only the explicit peer route may pan with Secondary.
    pub(super) fn group_pan_navigation(&self) -> crate::preferences::Navigation {
        let mut navigation = self.preferences.navigation;
        if self.views.active.board.movement.held_source().is_some() {
            navigation.right_drag_pan = false;
        }
        navigation
    }

    /// Start Move or a held drag for an explicit group before category-specific handlers can consume it.
    /// Cancel if input expires or the selection changes before pickup or while moving. A group whose
    /// via holds an unselected track end is captured for the contact-preserving move on a board
    /// without circular arcs; on an arc board the group moves rigidly, and a group with such a via,
    /// or with a footprint that holds an arc end on a pad, is refused with a notice. Saved
    /// teardrops refuse every group move.
    pub(super) fn board_move_ready(&mut self, ctx: &Context, id: ViewId, enabled: bool) -> bool {
        let Some(project) = self.session.snapshot() else { return false };
        let Some(view) = self.views.view_mut(id) else { return false };
        if !view.board.movement.active() && !view.board.move_requested {
            return false;
        }
        if let Some(board) = view.board.target.and_then(|target| project.board_view(target))
            && let Err(error) = board.require_no_teardrops()
        {
            view.board.movement = State::default();
            view.board.move_requested = false;
            if enabled {
                self.message = Some(error);
            }
            return false;
        }
        let input = view.input(&self.session);
        let drag = view.board.movement.pending_drag.take();
        let moving = view.board.movement.active();
        if moving || drag.is_some() {
            let stale = drag.as_ref().is_some_and(|drag| input != Some(drag.source))
                || view.board.movement.draft.as_ref().is_some_and(|draft| {
                    input != Some(draft.source)
                        || draft.hidden != view.board.physical_hidden_layers()
                        || draft.layer != view.board.active_layer
                        || draft.filters != view.filters
                        || draft.items != crate::board_clipboard::selection(&view.board, &project)
                });
            if !enabled || stale || self.files.busy() || ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::WindowFocused(false)))) {
                view.board.movement.cancelled |= drag.is_some();
                view.board.movement.cancel();
                view.board.move_requested = false;
                return true;
            }
            if moving {
                view.board.move_requested = false;
                return true;
            }
        }
        if !enabled || view.board.reference.selected.is_some() {
            return false;
        }
        let items = crate::board_clipboard::selection(&view.board, &project);
        if drag.as_ref().is_some_and(|drag| drag.items != items) {
            view.board.movement.cancelled = true;
            view.board.move_requested = false;
            return true;
        }
        if items.len() < 2 {
            return false;
        }
        // Copper-only groups already have a bounded movement handler; leave its route lifecycle intact.
        if items.footprints.is_empty() && items.drawings.is_empty() && items.zones.is_empty() {
            return false;
        }
        view.board.move_requested = false;
        if crate::board_clipboard::busy(&view.board) || !matches!(self.dialog, Dialog::None) || self.files.busy() {
            return false;
        }
        let (Some(source), Some(target)) = (input, view.board.target) else { return false };
        let Some(board) = project.board_view(target) else { return false };
        if crate::board_tracks::detaches_via_track(board, &crate::board_clipboard::copper(&items), None) {
            self.message = Some(crate::board_canvas::ARC_VIA_NOTICE.into());
            return false;
        }
        let visible = crate::board_canvas::all_visible(board, &view.board, view.filters, &self.board_appearance);
        if !subset(&items, &visible) {
            return false;
        }
        let fallback = board
            .footprints()
            .find(|f| items.footprints.contains(&f.id))
            .map(|f| f.position)
            .or_else(|| board.zones().iter().find(|z| items.zones.contains(&z.id)).and_then(|z| z.points.first().copied()))
            .or_else(|| board.drawings().iter().find(|d| items.drawings.contains(&d.id)).and_then(|d| d.points.first().copied()))
            .or_else(|| board.tracks().iter().find(|t| items.tracks.contains(&t.id)).map(|t| t.start))
            .or_else(|| board.vias().iter().find(|v| items.vias.contains(&v.id)).map(|v| v.at))
            .or_else(|| board.arc_tracks().iter().find(|a| items.arcs.contains(&a.id)).map(|a| a.start))
            .unwrap_or(Point { x_nm: 0, y_nm: 0 });
        // Decided once per pickup: a selected via holding an unselected track end moves through
        // the contact-preserving path, as the arrow nudge and a copper-only drag do.
        let anchors = crate::board_tracks::via_anchors(&items.vias, board.vias());
        let preserve = crate::board_tracks::holds_track_end(&anchors, board.tracks(), &items.tracks);
        match MovePlan::new(project.clone(), target, items.clone()) {
            Ok(plan) => {
                view.board.movement.draft = Some(Draft {
                    source,
                    pickup: drag.is_none(),
                    drag: drag.is_some(),
                    plan,
                    preserve,
                    items,
                    anchor: drag.map_or(fallback, |drag| drag.anchor),
                    delta: Point { x_nm: 0, y_nm: 0 },
                    shown: project,
                    preview_ratsnest: None,
                    preview_forces: None,
                    error: None,
                    hidden: view.board.physical_hidden_layers(),
                    layer: view.board.active_layer.clone(),
                    filters: view.filters,
                })
            }
            Err(e) => {
                self.message = Some(e.to_string());
                return false;
            }
        }
        true
    }
    /// Paint disposable geometry from the captured source. A valid click or drag release
    /// dispatches one revision-checked command; a contact-preserving group previews and commits
    /// with its attached track ends following the moved vias. A secondary press on this canvas
    /// discards the preview and owns the release.
    pub(super) fn board_move_canvas(&mut self, ui: &mut Ui, id: ViewId, label: &str) {
        let Some(original) = self.session.snapshot() else { return };
        let navigation = self.group_pan_navigation();
        let view_input = self.views.view(id).and_then(|view| view.input(&self.session));
        let Some(view) = self.views.view_mut(id) else { return };
        let rect = ui.available_rect_before_wrap();
        let mut draft = view.board.movement.draft.take();
        if draft.as_ref().is_some_and(|draft| secondary_pressed_here(ui, rect, draft.drag)) {
            draft = None;
            view.board.movement.cancelled = true;
            view.board.context_menu_allowed = false;
        }
        let release = if draft.as_ref().is_some_and(|d| d.drag) && ui.input(|i| i.pointer.primary_released()) {
            pointer_release(&ui.response(), PointerButton::Primary)
        } else {
            None
        };
        let pointer = release.or_else(|| ui.input(|i| i.pointer.hover_pos())).filter(|p| rect.contains(*p));
        if let Some(d) = &mut draft {
            if view.board.move_requested {
                view.board.move_requested = false;
            }
            // Keyboard pickup takes its anchor from the first paint. Drags already have a press anchor.
            if d.pickup {
                if let Some(p) = pointer {
                    d.anchor = view.camera.snap(p, rect);
                }
                d.pickup = false;
            }
            if let Some(p) = pointer {
                let at = view.camera.snap(p, rect);
                let delta = Point { x_nm: at.x_nm - d.anchor.x_nm, y_nm: at.y_nm - d.anchor.y_nm };
                if delta != d.delta {
                    d.delta = delta;
                    let shown = if d.preserve { d.plan.connected_at(delta) } else { d.plan.at(delta) };
                    // The followers that keep driving dimensions show before release, as the command places them.
                    let shown = shown.and_then(|shown| d.plan.followed(shown));
                    match shown {
                        Ok(shown) => {
                            d.shown = shown;
                            d.error = None;
                        }
                        Err(e) => d.error = Some(e.to_string()),
                    }
                }
            }
        }
        let shown = Arc::clone(draft.as_ref().map_or(&original, |d| &d.shown));
        let Some(target) = view.board.target else { return };
        let Some(board) = shown.board_view(target) else { return };
        let items = draft.as_ref().map(|d| d.items.clone()).unwrap_or_else(|| crate::board_clipboard::selection(&view.board, &original));
        let preview_ratsnest = resolve_preview_ratsnest(
            draft.as_ref().and_then(|d| d.preview_ratsnest.as_ref()),
            &shown,
            &original,
            view_input,
            view.board.ratsnest_cache.as_ref(),
            board,
            #[cfg(test)]
            &mut view.board.movement.ratsnest_builds,
        );
        let preview_forces = if view.board.force_vectors_visible() {
            draft.as_mut().and_then(|d| d.preview_forces.take()).or_else(|| view.board.force_vectors_cache.clone())
        } else {
            None
        };
        let mut state = BoardState {
            target: Some(target),
            active_layer: view.board.active_layer.clone(),
            hidden_layers: view.board.hidden_layers.clone(),
            // Previews draw the same airwires the view does, per-net and per-class filters included.
            ratsnest_nets: view.board.ratsnest_nets.clone(),
            ratsnest_classes: view.board.ratsnest_classes.clone(),
            preview_ratsnest_cache: Some(preview_ratsnest.clone()),
            force_vectors_cache: preview_forces,
            selection: items.footprints,
            preview_selection: true,
            ..Default::default()
        };
        state.drawing.select_many(items.drawings);
        state.zones.zone = true;
        state.zones.select_many(items.zones);
        state.tracks.selected = items.tracks.iter().chain(&items.vias).chain(&items.arcs).copied().collect();
        if (self.preferences.hatch_unconfirmed_previews || state.force_vectors_visible())
            && !Arc::ptr_eq(&shown, &original)
            && let Some(orig_board) = original.board_view(target)
        {
            let orig_footprints: std::collections::BTreeMap<_, _> =
                orig_board.footprints().map(|fp| (fp.id, (fp.position, fp.rotation, fp.bottom))).collect();
            for fp in board.footprints() {
                if orig_footprints.get(&fp.id) != Some(&(fp.position, fp.rotation, fp.bottom)) {
                    state.preview_footprints.insert(fp.id);
                }
            }
            if self.preferences.hatch_unconfirmed_previews {
                let orig_tracks: std::collections::BTreeMap<_, _> =
                    orig_board.tracks().iter().map(|t| (t.id, (t.start, t.end, t.layer, t.width_nm))).collect();
                for track in board.tracks() {
                    if orig_tracks.get(&track.id) != Some(&(track.start, track.end, track.layer, track.width_nm)) {
                        state.preview_tracks.insert(track.id);
                    }
                }
                let orig_arcs: std::collections::BTreeMap<_, _> =
                    orig_board.arc_tracks().iter().map(|a| (a.id, (a.center, a.start, a.end, a.direction, a.layer, a.width_nm))).collect();
                for arc in board.arc_tracks() {
                    if orig_arcs.get(&arc.id) != Some(&(arc.center, arc.start, arc.end, arc.direction, arc.layer, arc.width_nm)) {
                        state.preview_tracks.insert(arc.id);
                    }
                }
                let orig_vias: std::collections::BTreeMap<_, _> =
                    orig_board.vias().iter().map(|v| (v.id, (v.at, v.diameter_nm, v.drill_nm))).collect();
                for via in board.vias() {
                    if orig_vias.get(&via.id) != Some(&(via.at, via.diameter_nm, via.drill_nm)) {
                        state.preview_tracks.insert(via.id);
                    }
                }
            }
        }
        let _ = crate::board_canvas::show(
            ui,
            board,
            &mut view.camera,
            &mut state,
            None,
            &Default::default(),
            None,
            view.filters,
            &self.board_appearance,
            true,
            true,
            &mut view.nav_toggle,
            false,
            navigation,
            self.preferences.routing,
            self.preferences.grid_opacity(true),
            self.preferences.board_grid_style,
            label,
            &[],
            Default::default(),
            self.preferences.units,
            &self.keymap,
            None,
            None,
            self.preferences.hatch_unconfirmed_previews,
        );
        #[cfg(test)]
        {
            view.board.movement.force_vectors_solved += state.force_vectors_solved;
            view.board.movement.ratsnest_builds += state.ratsnest_builds;
        }
        if let Some(d) = &mut draft {
            d.preview_ratsnest = Some(preview_ratsnest);
            d.preview_forces = state.force_vectors_cache.take();
        }
        view.board.rotate_requested = 0;
        view.board.flip_requested = false;
        if view.board.movement.cancelled {
            view.board.movement.cancelled = ui.input(|i| i.pointer.primary_down());
            return;
        }
        if let Some(d) = draft {
            ui.ctx().set_cursor_icon(if d.error.is_some() { egui::CursorIcon::NotAllowed } else { egui::CursorIcon::Grabbing });
            // A drag places on release over the canvas; a lost release, an off-canvas release or
            // an unchanged offset ends it without an edit.
            let place = if d.drag {
                let released = release.is_some();
                if !released && !ui.input(|i| i.pointer.primary_down()) {
                    return;
                }
                released
            } else {
                ui.input(|i| i.pointer.primary_clicked())
            };
            if place && d.drag && (pointer.is_none() || d.delta == Point { x_nm: 0, y_nm: 0 }) {
                return;
            }
            if pointer.is_some() && place {
                if let Some(error) = d.error {
                    self.message = Some(error);
                    return;
                }
                if self.views.active.accepts(d.source, &self.session) {
                    let mut params = serde_json::json!({"board":target.board,"items":d.items,"dx_nm":d.delta.x_nm,"dy_nm":d.delta.y_nm,"expected_revision":d.source.revision});
                    if d.preserve {
                        params["preserve_contacts"] = serde_json::json!(true);
                    }
                    self.run(MOVE_ITEMS, &params);
                }
            } else {
                if let Some(view) = self.views.view_mut(id) {
                    view.board.movement.draft = Some(d);
                }
            }
        }
    }
}
