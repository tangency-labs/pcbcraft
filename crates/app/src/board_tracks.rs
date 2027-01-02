//! Copper track and via routing and selection. Previews are view-local; every completed edit is an engine command.
use crate::{
    board_appearance::{Appearance, Connectivity, CopperFocus, NetLoopOverride, RouteContact},
    board_drawing::Command,
    canvas_camera::{Camera, pointer_release_with_modifiers},
    editor_view::ViewInput,
    preferences::RoutingPreferences,
};
use egui::{PointerButton, Pos2, Rect, Response, Ui, Vec2};
use pcbcraft_chrome::{
    MenuItem,
    menu::{self, MenuIcon},
    units,
    workspace::ToolIcon,
};
use pcbcraft_engine::{
    CommandError,
    board::{
        arc::{ArcTrack, Direction, geometry::ArcGeometry},
        class_rules::Applied,
        route::{Mode, NarrowedLeg, Posture, ViaMove},
        setup::{LayerPurpose, Side},
        track::replacements::Replacement,
        track::{DEFAULT_VIA_DIAMETER_NM, DEFAULT_VIA_DRILL_NM, DEFAULT_WIDTH_NM, MAX_PATH_POINTS, Track, Via},
        view::{BoardTarget, BoardView, CopperLayers},
    },
    schematic::Point,
};
use serde_json::json;
use std::{collections::BTreeSet, sync::Arc};
use uuid::Uuid;

mod drag;
mod route_shape;

/// Dragging existing copper has two additional placement choices beyond route planning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DragPolicy {
    Route(Mode),
    Stop,
    Free,
}
impl DragPolicy {
    fn router(self) -> Mode {
        match self {
            Self::Route(mode) => mode,
            Self::Stop | Self::Free => Mode::Highlight,
        }
    }
}

mod course;
pub(crate) use course::EndPads;
use drag::{ClearanceStop, DragBoundary, DragDrop};
pub(crate) mod bundle;
mod open_pairs;
mod pad_lines;
pub(crate) mod pair;
mod planning;
mod preparation;
mod radius;
mod radius_step;
mod rounded;
pub(crate) mod tune;

/// Screen distance within which the pointer snaps to a pad center, track end or via.
const SNAP_PX: f32 = 8.;
/// A free routing point follows the pointer when the nearest grid point is farther away.
const GRID_SNAP_PX: f32 = 8.;
/// Minimum screen half-width used to pick a thin track or small via.
const PICK_PX: f32 = 4.;

/// Adopted displacements captured at one exact prefix geometry, effective copper dimensions, and
/// originating shove policy `(points, changes.len(), segment_widths, via_sizes, shove_mode)`.
#[derive(Clone, Debug)]
struct DisplacementSnapshot {
    points: Vec<Point>,
    changes: usize,
    segment_widths: Vec<i64>,
    via_sizes: (i64, i64),
    shove_mode: Option<Mode>,
    replacements: Vec<Replacement>,
    via_moves: Vec<ViaMove>,
}

impl DisplacementSnapshot {
    /// Create the initial empty snapshot anchored at the route's origin vertex.
    fn origin(point: Point) -> Self {
        Self {
            points: vec![point],
            changes: 0,
            segment_widths: Vec::new(),
            via_sizes: (0, 0),
            shove_mode: None,
            replacements: Vec::new(),
            via_moves: Vec::new(),
        }
    }
}

/// Combine two optional shove policies, preferring `ShoveVias` over `Shove`.
fn combine_shove_mode(a: Option<Mode>, b: Option<Mode>) -> Option<Mode> {
    match (a, b) {
        (Some(Mode::ShoveVias), _) | (_, Some(Mode::ShoveVias)) => Some(Mode::ShoveVias),
        (Some(Mode::Shove), _) | (_, Some(Mode::Shove)) => Some(Mode::Shove),
        _ => None,
    }
}

/// Electrical identity of the route in progress, used for same-net mid-segment snapping and
/// per-net loop-removal overrides.
#[derive(Clone, Debug, Default)]
struct RouteNet {
    net_id: Option<Uuid>,
    membership: Option<usize>,
    name: Option<String>,
    island: Option<usize>,
}

impl RouteNet {
    /// Resolve pad metadata or copper connectivity, leaving an absent contact unbound.
    fn from_contact(contact: Option<&RouteContact>, connectivity: Option<&Connectivity>) -> Self {
        let Some(contact) = contact else {
            return Self::default();
        };
        match contact {
            RouteContact::Copper(id) => {
                if let Some(conn) = connectivity {
                    Self {
                        net_id: conn.copper_net(id),
                        membership: conn.copper_membership(id),
                        name: conn.nets.get(id).cloned(),
                        island: conn.copper.island_for(id),
                    }
                } else {
                    Self::default()
                }
            }
            RouteContact::Pad { net: name, membership, footprint: fp, number: num } => {
                if let Some(conn) = connectivity {
                    let island = conn.copper.pads.get(&(fp.clone(), num.clone())).copied();
                    Self {
                        net_id: conn.pad_net(fp, num),
                        membership: membership.or_else(|| island.and_then(|i| conn.net_memberships.get(i).copied().flatten())),
                        name: name.clone(),
                        island,
                    }
                } else {
                    Self { name: name.clone(), membership: *membership, ..Self::default() }
                }
            }
        }
    }

    /// A physical island alone does not establish a named or assigned net.
    fn identified(&self) -> bool {
        self.net_id.is_some() || self.membership.is_some() || self.name.is_some()
    }

    /// Allow unidentified endpoints but reject conflicts between known identities.
    fn accepts_contact(&self, contact: &RouteContact, connectivity: Option<&Connectivity>) -> bool {
        if !self.identified() {
            return true;
        }
        let other = Self::from_contact(Some(contact), connectivity);
        !other.identified() || self.matches_net(other.net_id, other.membership, other.name.as_ref(), other.island)
    }

    /// A body snap needs connectivity evidence, unlike an unidentified endpoint.
    fn matches_track(&self, track_id: Uuid, connectivity: Option<&Connectivity>) -> bool {
        let Some(conn) = connectivity else {
            return false;
        };
        let track_net_id = conn.copper_net(&track_id);
        let track_membership = conn.copper_membership(&track_id);
        let track_name = conn.nets.get(&track_id);
        let track_island = conn.copper.island_for(&track_id);
        self.matches_net(track_net_id, track_membership, track_name, track_island)
    }

    /// Compare shared membership first, then persistent ID, then name. Only two
    /// unassigned items may fall back to the same physical island.
    fn matches_net(
        &self,
        track_net_id: Option<Uuid>,
        track_membership: Option<usize>,
        track_name: Option<&String>,
        track_island: Option<usize>,
    ) -> bool {
        let self_has_net = self.identified();
        let track_has_net = track_net_id.is_some() || track_membership.is_some() || track_name.is_some();
        if self_has_net || track_has_net {
            if let (Some(a), Some(b)) = (self.membership, track_membership) {
                return a == b;
            }
            if let (Some(a), Some(b)) = (self.net_id, track_net_id) {
                return a == b;
            }
            if let (Some(a), Some(b)) = (self.name.as_deref(), track_name.map(String::as_str)) {
                return a == b;
            }
            return false;
        }
        self.island.is_some() && self.island == track_island
    }
}

use pcbcraft_engine::board::track::preparation::LastRoute;

/// Resolve whether `pcb.add_tracks` should run loop removal for a finished route, honoring the
/// global Automatic toggle (and `Shift+D`), any per-net override, and the placement modifier.
pub(super) fn effective_loop_removal(routing: RoutingPreferences, net_override: NetLoopOverride, remove_loops_modifier: bool) -> (bool, bool) {
    let automatic_active = match net_override {
        NetLoopOverride::Default => routing.auto_remove_loops,
        NetLoopOverride::RemoveLoops => true,
        NetLoopOverride::AllowLoops => false,
    };
    let remove_loops = automatic_active || (routing.modifier_loop_removal && remove_loops_modifier);
    (remove_loops, routing.remove_loops_with_vias)
}

/// A later explicit Finish owns its own settings, not the pending leg's history.
#[derive(Clone, Copy, Default)]
struct FinishPolicy {
    automatic: bool,
    contact_automatic: bool,
    remove_vias: bool,
    modifier: bool,
}

/// An unfinished route captured with its input authority. Segment `i` runs from `points[i]` to
/// `points[i + 1]` on the layer in effect after every change at or before vertex `i`.
#[derive(Clone, Debug)]
struct Draft {
    source: ViewInput,
    mode: Mode,
    /// When Backspace splits a multi-segment shove adoption, stores the shove mode needed to
    /// recompute displacements before extending or finishing the shortened prefix.
    shove_prefix_dirty: Option<Mode>,
    merge_same_net: bool,
    replacements: Vec<Replacement>,
    via_moves: Vec<ViaMove>,
    /// Per-adoption displacement snapshots for exact Backspace rollback.
    displacement_history: Vec<DisplacementSnapshot>,
    /// Leading vertices protected from `slid_prefix` after a mid-route mode switch.
    locked_prefix: usize,
    /// Existing copper that stays emphasized until the draft ends.
    contact: Option<RouteContact>,
    /// Resolved net / copper island of this route for same-net snapping and per-net loop overrides.
    route_net: RouteNet,
    /// The layer the first segment runs on.
    start: String,
    /// The layer the next segment will run on.
    layer: String,
    points: Vec<Point>,
    /// Captured widths once the path has a narrowed leg; one width per fixed segment.
    segment_widths: Option<Vec<i64>>,
    /// Final vertex of each auto-narrowed step, whose two generated splits are not clicks.
    narrowed_steps: Vec<usize>,
    /// Click-time policy, adopted only if planning actually reaches this contact.
    pending_contact: Option<(Point, bool, RouteNet)>,
    /// Policy for an unsnapped landing, including a plan that stops short of its target.
    pending_preserve: bool,
    /// Captured with the landing, not sampled again when validation completes.
    pending_remove_vias: bool,
    /// Accepted legs placed with cleanup off. The engine determines which actually closed cycles.
    preserved_segments: Vec<usize>,
    /// Via placement is a separate action even when it adds no route points.
    via_steps: Vec<(usize, bool)>,
    /// Fixed contact vertices and identity before landing.
    contacts: Vec<(usize, RouteNet)>,
    /// Vias at vertex indices, in increasing order, each switching to the given layer.
    changes: Vec<(usize, String)>,
    /// Captured class spacing for the preview, invalidated with the originating revision.
    clearance_nm: i64,
    /// Source-contact via policy remains attached to this draft's revision. A track can start
    /// with unresolved via defaults, but each actual via must resolve them before changing layer.
    via_rules: Option<Arc<Applied>>,
}

/// The retained on-screen path, including fixed copper and only the via eligible for this tail.
/// Both the painter and the live ratsnest use this geometry, never the validation path.
struct DisplayedRoute<'a> {
    start: &'a str,
    path: Vec<Point>,
    changes: Vec<(usize, String)>,
    widths: Option<Vec<i64>>,
    width: i64,
}

impl DisplayedRoute<'_> {
    /// Resolve each segment's layer after the preceding via changes.
    fn layers(&self) -> Vec<&str> {
        segment_layers(self.start, &self.changes, self.path.len())
    }

    /// Use the route width except where the planner specified a per-segment width.
    fn width_at(&self, index: usize) -> i64 {
        self.widths.as_ref().map_or(self.width, |widths| widths[index])
    }
}

impl Draft {
    /// Resolve net identity from the draft's authored contact once current connectivity is ready.
    fn refresh_net(&mut self, connectivity: Option<&Connectivity>) {
        if self.contact.is_some() && !self.route_net.identified() && self.route_net.island.is_none() && connectivity.is_some() {
            self.route_net = RouteNet::from_contact(self.contact.as_ref(), connectivity);
        }
    }

    /// Attach a requested via only to a nonempty route without a via at that vertex already.
    fn changes_for_path(&self, points: usize, via_layer: Option<&str>) -> Vec<(usize, String)> {
        let mut changes = self.changes.clone();
        if let Some(next) = via_layer
            && points > 1
            && !changes.iter().any(|(at, _)| *at == points - 1)
        {
            changes.push((points - 1, next.to_owned()));
        }
        changes
    }

    /// A pending via belongs to the displayed path only once it reaches the requested target.
    fn displayed_route(&self, planning: &planning::Planning, width: i64) -> DisplayedRoute<'_> {
        let (path, widths) = planning.preview(self, width);
        let changes = self.changes_for_path(path.len(), planning.preview_via_layer(self, width));
        DisplayedRoute { start: &self.start, path, changes, widths, width }
    }

    /// Extend this path's captured widths with the current width and any certified exception.
    fn widths(&self, points: usize, width: i64, narrowed: Option<NarrowedLeg>) -> Option<Vec<i64>> {
        if self.segment_widths.is_none() && narrowed.is_none() {
            return None;
        }
        let prefix = self.points.len().saturating_sub(1);
        let mut widths = self.segment_widths.clone().unwrap_or_else(|| vec![width; prefix]);
        widths.resize(points.saturating_sub(1), width);
        if let Some(leg) = narrowed {
            widths[prefix + leg.index] = leg.width_nm;
        }
        Some(widths)
    }

    /// Capture live automatic and via settings for this placement and clear stale targets.
    fn stage_policy(&mut self, board: BoardTarget, appearance: &Appearance, routing: RoutingPreferences) {
        let policy = self.route_net.net_id.map_or(NetLoopOverride::Default, |id| appearance.net_loop_override(board, id));
        self.pending_preserve = !effective_loop_removal(routing, policy, false).0;
        self.pending_remove_vias = routing.remove_loops_with_vias;
        self.pending_contact = None;
    }

    /// Stage a contact without binding a free draft to a target the planner may not reach.
    fn stage_contact(&mut self, at: Point, net: Option<RouteNet>, board: BoardTarget, appearance: &Appearance, routing: RoutingPreferences) {
        self.stage_policy(board, appearance, routing);
        self.pending_contact = net.map(|net| {
            let id = self.route_net.net_id.or(net.net_id);
            let policy = id.map_or(NetLoopOverride::Default, |id| appearance.net_loop_override(board, id));
            (at, !effective_loop_removal(routing, policy, false).0, net)
        });
    }

    /// Snapshot both possible net policies and the enabled modifier at explicit Finish.
    fn finish_policy(&self, board: BoardTarget, appearance: &Appearance, routing: RoutingPreferences, held: bool) -> FinishPolicy {
        let automatic = |id: Option<Uuid>| {
            let policy = id.map_or(NetLoopOverride::Default, |id| appearance.net_loop_override(board, id));
            effective_loop_removal(routing, policy, false).0
        };
        let destination = self.pending_contact.as_ref().and_then(|(_, _, net)| net.net_id);
        FinishPolicy {
            automatic: automatic(self.route_net.net_id),
            contact_automatic: automatic(self.route_net.net_id.or(destination)),
            remove_vias: routing.remove_loops_with_vias,
            modifier: routing.modifier_loop_removal && held,
        }
    }

    /// Preview and publication choose the destination override only on a real landing.
    fn pending_cleanup(&self, path: &[Point], modifier: bool, finish: Option<FinishPolicy>) -> (bool, bool) {
        let contact = self.pending_contact.as_ref().filter(|(at, ..)| path.len() > self.points.len() && path.last() == Some(at));
        if let Some(finish) = finish {
            let automatic = if contact.is_some() { finish.contact_automatic } else { finish.automatic };
            return (automatic || finish.modifier, finish.remove_vias);
        }
        let preserve = contact.map_or(self.pending_preserve, |(_, preserve, _)| *preserve);
        (!preserve || modifier, self.pending_remove_vias)
    }

    /// Adopt resolved geometry and widths, returning whether to preserve this placement.
    /// Only an accepted landing saves the previous identity for Backspace.
    fn adopt_path(&mut self, points: Vec<Point>, width: i64, narrowed: Option<NarrowedLeg>) -> bool {
        self.segment_widths = self.widths(points.len(), width, narrowed);
        if narrowed.is_some() {
            self.narrowed_steps.push(points.len() - 1);
        }
        let mut preserve = std::mem::take(&mut self.pending_preserve);
        if let Some((at, contact_policy, net)) = self.pending_contact.take()
            && points.len() > self.points.len()
            && points.last() == Some(&at)
        {
            preserve = contact_policy;
            self.contacts.push((points.len() - 1, self.route_net.clone()));
            if self.route_net.net_id.is_none() && (net.identified() || (!self.route_net.identified() && net.island.is_some())) {
                self.route_net = net;
            }
        }
        if preserve && points.len() > self.points.len() {
            self.preserved_segments.extend(self.points.len() - 1..points.len() - 1);
        }
        self.points = points;
        preserve
    }

    /// Attach placement history; explicit Finish can reconsider only the last landing.
    fn route_command(&self, params: serde_json::Value, explicit_finish: bool) -> Command {
        let mut edit = Command::new(self.source, pcbcraft_engine::ADD_TRACKS, params);
        edit.history.preserved_segments.clone_from(&self.preserved_segments);
        edit.history.via_steps.clone_from(&self.via_steps);
        // A modifier finish at a fixed contact can revise that landing, not an earlier crossing.
        if explicit_finish && self.contacts.last().is_some_and(|(end, _)| *end + 1 == self.points.len()) {
            edit.history.terminal_segment = self.points.len().checked_sub(2);
        }
        edit
    }

    /// Record a repaired split-prefix boundary before adopting the continuation that built on it.
    fn adopt_repaired_prefix(&mut self, prefix: DisplacementSnapshot) {
        let shape = (prefix.points.len(), prefix.changes);
        if self.points.starts_with(&prefix.points) && shape <= (self.points.len(), self.changes.len()) {
            self.displacement_history.retain(|entry| (entry.points.len(), entry.changes) < shape && prefix.points.starts_with(&entry.points));
            self.displacement_history.push(prefix);
        }
    }

    /// Resolve the effective width of each fixed segment under the current global width.
    fn effective_segment_widths(&self, width_nm: i64) -> Vec<i64> {
        self.segment_widths.clone().unwrap_or_else(|| vec![width_nm; self.points.len().saturating_sub(1)])
    }

    /// Record the adopted displacements at the current prefix geometry and effective dimensions for
    /// exact Backspace rollback, invalidating any earlier snapshot whose vertices were moved by `slid_prefix`.
    fn adopt_displacements(&mut self, replacements: Vec<Replacement>, via_moves: Vec<ViaMove>, sizes: (i64, i64, i64)) {
        let shape = (self.points.len(), self.changes.len());
        self.replacements = replacements.clone();
        self.via_moves = via_moves.clone();
        // A head-only repair adds no new leg. Combine its prior policy with the current mode so a
        // repair performed in Walkaround retains the prior shove authority while a stronger shove
        // mode at the same boundary is not discarded.
        let current_shove = self.mode.shoves().then_some(self.mode);
        let shove_mode = self
            .displacement_history
            .last()
            .filter(|entry| entry.points == self.points && entry.changes == shape.1)
            .map_or(current_shove, |entry| combine_shove_mode(entry.shove_mode, current_shove));
        self.shove_prefix_dirty = None;
        self.displacement_history.retain(|entry| (entry.points.len(), entry.changes) < shape && self.points.starts_with(&entry.points));
        self.displacement_history.push(DisplacementSnapshot {
            points: self.points.clone(),
            changes: shape.1,
            segment_widths: self.effective_segment_widths(sizes.0),
            via_sizes: (sizes.1, sizes.2),
            shove_mode,
            replacements,
            via_moves,
        });
    }

    /// Clear all adopted displacements and reset history to the origin vertex.
    fn reset_displacements(&mut self) {
        self.replacements.clear();
        self.via_moves.clear();
        self.displacement_history.clear();
        if let Some(&origin) = self.points.first() {
            self.displacement_history.push(DisplacementSnapshot::origin(origin));
        }
        self.shove_prefix_dirty = None;
    }

    /// Roll displacements back to the latest snapshot matching a prefix of the retained path
    /// and its current effective copper dimensions. Landing on an exact adoption boundary
    /// (matching coordinates, via count, effective fixed segment widths, and via dimensions when
    /// fixed vias exist) restores its snapshot cleanly; splitting a multi-segment adoption or
    /// backing up onto a slid or resized prefix uses the prior valid displacements. Keep the
    /// policy of resized boundaries for subsequent Backspaces, not the selected continuation mode.
    fn rollback_displacements(&mut self, sizes: (i64, i64, i64)) {
        let shape = (self.points.len(), self.changes.len());
        if shape.0 <= 1 {
            self.reset_displacements();
            return;
        }
        let current_widths = self.effective_segment_widths(sizes.0);
        let mut repair = self.shove_prefix_dirty;
        while let Some(entry) = self.displacement_history.last() {
            if (entry.points.len(), entry.changes) <= shape && self.points.starts_with(&entry.points) {
                if (entry.points.len(), entry.changes) == shape {
                    // The removed step contributes no copper, even if it moved a track or via.
                    repair = None;
                }
                break;
            }
            // Inside a split adoption the remaining legs still belong to that adoption.
            repair = entry.shove_mode;
            self.displacement_history.pop();
        }
        for entry in self.displacement_history.iter().rev() {
            if current_widths.starts_with(&entry.segment_widths) && (entry.changes == 0 || entry.via_sizes == (sizes.1, sizes.2)) {
                self.replacements.clone_from(&entry.replacements);
                self.via_moves.clone_from(&entry.via_moves);
                self.shove_prefix_dirty = repair;
                return;
            }
            repair = combine_shove_mode(repair, entry.shove_mode);
        }
        self.replacements.clear();
        self.via_moves.clear();
        self.shove_prefix_dirty = repair;
    }

    /// Remove a clicked vertex and its automatic split vertices as a single routing step.
    fn back_vertex(&mut self) {
        if self.narrowed_steps.last().is_some_and(|end| *end + 1 == self.points.len()) {
            self.narrowed_steps.pop();
            self.points.truncate(self.points.len() - 3);
        } else {
            self.points.pop();
        }
        self.locked_prefix = if self.points.len() <= 1 { 0 } else { self.locked_prefix.min(self.points.len()) };
        self.pending_contact = None;
        self.pending_preserve = false;
        self.preserved_segments.retain(|i| *i + 1 < self.points.len());
        while self.contacts.last().is_some_and(|(end, ..)| *end >= self.points.len()) {
            if let Some((_, prior)) = self.contacts.pop() {
                self.route_net = prior;
            }
        }
        if let Some(widths) = &mut self.segment_widths {
            widths.truncate(self.points.len().saturating_sub(1));
        }
        if self.narrowed_steps.is_empty() {
            self.segment_widths = None;
        }
    }
}

/// The layer each segment of a `points`-vertex path runs on, starting on `start` and switching at
/// each change's vertex. Changes must be in increasing vertex order.
fn segment_layers<'a>(start: &'a str, changes: &'a [(usize, String)], points: usize) -> Vec<&'a str> {
    let mut layer = start;
    let mut changes = changes.iter().peekable();
    (0..points.saturating_sub(1))
        .map(|index| {
            if let Some((_, next)) = changes.next_if(|(at, _)| *at == index) {
                layer = next;
            }
            layer
        })
        .collect()
}

/// A route submitted this frame, painted until the next pass sees the engine's result.
#[derive(Clone, Debug)]
struct Committed {
    via_diameter_nm: i64,
    via_drill_nm: i64,
    segments: Vec<(String, Point, Point, i64)>,
    /// The route with rounded corners, as lines with their layer and width, in place of `segments`.
    rounded: Vec<(String, Vec<Point>, i64)>,
    vias: Vec<Point>,
}

/// A move of the selected tracks and vias, captured with its input authority. A drag
/// completes on release; an M move completes on the next click. Selected copper translates
/// rigidly; unselected track ends on a moving via follow it (see [`copper_move`]).
#[derive(Clone, Debug)]
struct MoveDraft {
    source: ViewInput,
    anchor: Point,
    offset: (i64, i64),
    drag: bool,
}

/// One completed solve supplies all the copper drawn together while the next request runs.
#[derive(Clone, Debug, Default)]
struct DragPreview {
    generation: Option<u64>,
    paths: Vec<Replacement>,
    tracks: Vec<Replacement>,
    vias: Vec<ViaMove>,
    blockers: BTreeSet<String>,
}

/// A keyboard or held-pointer segment drag owns the captured policy and proposed ends.
#[derive(Clone, Debug)]
struct SegmentDrag {
    source: ViewInput,
    layer: Option<String>,
    /// Electrical net of the dragged track for per-net loop-removal overrides.
    net_id: Option<Uuid>,
    geometry: Arc<pcbcraft_engine::board::movement::TrackDrag>,
    mode: Mode,
    free: bool,
    slide: bool,
    held: bool,
    placing: bool,
    /// Effective cleanup and via policy captured on the drop click.
    drop_cleanup: (bool, bool),
    last_clear: (i64, i64),
    boundary: Option<DragBoundary>,
    drop: Option<DragDrop>,
    stop: Option<ClearanceStop>,
    preview: DragPreview,
    pickup: Point,
    path_error: Option<String>,
    anchor: Point,
    offset: (i64, i64),
    paths: Vec<Replacement>,
}

impl SegmentDrag {
    fn paths_at(&self, offset: (i64, i64)) -> Result<Vec<Replacement>, CommandError> {
        self.geometry.paths_at(offset, self.slide, self.pickup)
    }

    fn shoving(&self) -> bool {
        matches!(self.mode, Mode::Shove | Mode::ShoveVias)
    }

    fn show_prepared_shove(&mut self, preparation: &preparation::Preparation) {
        let Some(generation) = preparation.ready_generation() else { return };
        if self.paths.is_empty() || self.preview.generation == Some(generation) {
            return;
        }
        let (tracks, vias) = preparation.drag_displacements();
        let landing = preparation.shove_landing();
        self.last_clear = landing.map_or(self.offset, |landing| landing.offset);
        let paths = landing.map_or(self.paths.as_slice(), |landing| &landing.paths);
        // The solver may have bent the grabbed span itself as well as its neighbors.
        let solved: std::collections::BTreeMap<_, _> = tracks.iter().map(|path| (path.track, path)).collect();
        self.preview = DragPreview {
            generation: Some(generation),
            paths: paths.iter().map(|path| solved.get(&path.track).copied().unwrap_or(path).clone()).collect(),
            tracks: tracks.to_vec(),
            vias: vias.to_vec(),
            blockers: preparation.collisions.clone(),
        };
    }

    fn drop_offset(&mut self, wanted: (i64, i64), ready: bool, refused: bool) -> (i64, i64) {
        if self.offset == (0, 0) || ready && !self.paths.is_empty() {
            self.last_clear = self.offset;
        }
        if !self.placing || wanted != self.offset || !(ready || refused) {
            return wanted;
        }
        if refused && self.boundary.is_none() {
            self.boundary = Some(DragBoundary { blocked: self.offset, remaining: 8 });
        }
        let Some(boundary) = &mut self.boundary else { return wanted };
        if refused {
            boundary.blocked = self.offset;
        }
        if let Some(next) = boundary.probe(self.last_clear) {
            return next;
        }
        self.boundary = None;
        self.last_clear
    }
}

#[derive(Clone, Debug)]
struct LatchedSnap {
    layer: String,
    point: Point,
    contact: RouteContact,
}

/// Independent route tool, sizes and track/via selection for one board view, never saved in files.
#[derive(Debug)]
pub(super) struct State {
    preparation: preparation::Preparation,
    planning: planning::Planning,
    mode: Mode,
    merge_same_net: bool,
    pub(super) drag_policy: DragPolicy,
    preview_target: Option<(Point, bool)>,
    /// The centres of the pads whose line the previewed free point lies on.
    lined_up: [Option<Point>; 2],
    last_preview_net: RouteNet,
    preview_next_section: bool,
    snap_source: Option<ViewInput>,
    retry_route: Option<Draft>,
    last_route_head: Option<(ViewInput, String, Point)>,
    rules_source: Option<(BoardTarget, Option<pcbcraft_engine::board::rules::Settings>)>,
    class_defaults: bool,
    width_override: Option<i64>,
    via_diameter_override: Option<i64>,
    via_drill_override: Option<i64>,
    pub(super) radius: radius::Radius,
    /// Enabled by default with a view-local opt-out; Ctrl retains free-position behavior.
    pub(super) auto_follow_circle: bool,
    auto_follow_suppressed: bool,
    auto_follow_released: bool,
    pub(super) tool: bool,
    /// Place › Via: each click places one standalone via until Esc or right-click.
    pub(super) via_tool: bool,
    pub(super) via_target: Option<pcbcraft_engine::nets::ClassTarget>,
    pub(super) via_choices: Option<(BoardTarget, u64, Vec<crate::board_net_choice::NetChoice>)>,
    /// The canvas rect of the last Via tool click, to show a zone net menu at the via's point.
    pub(super) via_canvas: Option<Rect>,
    pub(super) width_nm: i64,
    pub(super) via_diameter_nm: i64,
    pub(super) via_drill_nm: i64,
    /// Selected straight track, circular arc and via IDs; the engine keeps these kinds' IDs distinct.
    pub(super) selected: BTreeSet<Uuid>,
    pub(super) delete_requested: bool,
    pub(super) finish_requested: bool,
    pub(super) backspace_requested: bool,
    pub(super) posture_requested: bool,
    pub(super) corners_requested: bool,
    pub(super) next_section_requested: bool,
    /// Hovering the status-bar Place next section button keeps the preview visible with tail sections dimmed.
    pub(super) next_section_hovered: bool,
    /// Hovering the routing context menu's Place next section item dims tail sections over the anchored preview.
    next_section_menu_hovered: bool,
    pub(super) via_requested: bool,
    /// PgUp/PgDn mid-route: drop a via and continue on that side's copper.
    pub(super) via_side_requested: Option<Side>,
    /// M with copper selected and no footprint selected: move the selected tracks, arcs and vias.
    pub(super) move_requested: bool,
    /// U: select every track and via joined by copper to the hovered or selected copper.
    pub(super) connected_requested: bool,
    moving: Option<MoveDraft>,
    /// Track context captured when the move began, when it keeps track ends attached to a moved
    /// via; the preview reads it at each offset instead of scanning the board.
    contact: Option<pcbcraft_engine::board::movement::ContactPreview>,
    /// D over a segment: drag it with its attached neighbors stretching.
    pub(super) drag_segment_requested: bool,
    /// The key that armed the current route tool also asked for its first pick, this far from the
    /// middle of the canvas.
    start_requested: Option<Vec2>,
    segment: Option<SegmentDrag>,
    /// Paths submitted by a segment drag, painted until the engine applies them.
    committed_paths: Vec<Replacement>,
    /// The displacement just submitted for the selection, painted until the engine applies it.
    committed_move: Option<(i64, i64)>,
    /// Leave each vertex on a 45° diagonal first, then run straight. Toggled with `/`.
    diagonal_first: bool,
    /// Modifier held with Enter to trigger modifier-based loop removal when automatic is off.
    pub(super) finish_remove_loops_modifier: bool,
    /// Last interactive route placed without loop removal, cleared on any subsequent board edit or undo.
    pub(super) last_route: Option<LastRoute>,
    /// Whether new sections bend at 45° or at 90°. It may change within a route: the sections
    /// already placed stay as they are.
    pub(super) corners: Posture,
    /// The key that switches `corners`, as the routing menu shows it.
    pub(super) corners_key: String,
    pub(super) loop_toggle_key: String,
    /// Corner radius of new tracks, apart from the pair tool's.
    pub(crate) corner_radius: radius_step::CornerRadius,
    /// Ribbon field text of the corner radius and whether the field is being edited.
    pub(super) corner_radius_text: String,
    pub(super) corner_radius_editing: bool,
    pub(super) corner_radius_dirty: bool,
    /// The corners that the latest answer gave less than the requested radius, with that radius.
    reduced_corners: (Option<u64>, Vec<(usize, i64)>),
    /// What a key or the wheel just changed while routing a track.
    note: radius_step::Note,
    /// The keys of the larger and the smaller radius, as the routing menu shows them.
    radius_keys: [String; 2],
    draft: Option<Draft>,
    committed: Option<Committed>,
    /// Route › Pair (6): the differential-pair tool, sharing this view's copper worker.
    pub(crate) pair: pair::PairTool,
    /// The tool that routes several nets side by side.
    pub(crate) bundle: bundle::BundleTool,
    /// Route › Tune length: meanders a straight track or pair, sharing this view's copper worker.
    pub(crate) tune: tune::TuneTool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            preparation: Default::default(),
            planning: Default::default(),
            mode: Mode::default(),
            merge_same_net: false,
            drag_policy: DragPolicy::Route(Mode::Highlight),
            preview_target: None,
            lined_up: [None; 2],
            last_preview_net: RouteNet::default(),
            preview_next_section: false,
            snap_source: None,
            retry_route: None,
            last_route_head: None,
            rules_source: None,
            class_defaults: false,
            width_override: None,
            via_diameter_override: None,
            via_drill_override: None,
            radius: Default::default(),
            auto_follow_circle: true,
            auto_follow_suppressed: false,
            auto_follow_released: false,
            tool: false,
            via_tool: false,
            via_target: None,
            via_choices: None,
            via_canvas: None,
            width_nm: DEFAULT_WIDTH_NM,
            via_diameter_nm: DEFAULT_VIA_DIAMETER_NM,
            via_drill_nm: DEFAULT_VIA_DRILL_NM,
            selected: BTreeSet::new(),
            delete_requested: false,
            finish_requested: false,
            backspace_requested: false,
            posture_requested: false,
            corners_requested: false,
            next_section_requested: false,
            next_section_hovered: false,
            next_section_menu_hovered: false,
            via_requested: false,
            via_side_requested: None,
            move_requested: false,
            connected_requested: false,
            moving: None,
            contact: None,
            drag_segment_requested: false,
            start_requested: None,
            segment: None,
            committed_paths: Vec::new(),
            committed_move: None,
            diagonal_first: false,
            finish_remove_loops_modifier: false,
            last_route: None,
            corners: Posture::default(),
            corners_key: String::new(),
            loop_toggle_key: String::new(),
            corner_radius: Default::default(),
            corner_radius_text: String::new(),
            corner_radius_editing: false,
            corner_radius_dirty: false,
            reduced_corners: Default::default(),
            note: Default::default(),
            radius_keys: Default::default(),
            draft: None,
            committed: None,
            pair: Default::default(),
            bundle: Default::default(),
            tune: Default::default(),
        }
    }
}

/// What the canvas should do after routing input: whether it owned the input, any edit, and a
/// layer the view should make active because a via moved the route there.
#[derive(Default)]
pub(super) struct Interaction {
    pub(super) consumed: bool,
    pub(super) command: Option<Command>,
    pub(super) switch_layer: Option<String>,
    pub(super) error: Option<String>,
    pub(super) toggle_auto_remove_loops: bool,
    pub(super) toggle_remove_loops_with_vias: bool,
    /// The click was accepted into an unfinished route, so an earlier notice no longer applies.
    pub(super) advanced: bool,
    /// The tool's own earlier refusal that an accepted click makes stale; the host clears the
    /// status message only while it still shows this text.
    pub(super) clears_notice: Option<String>,
}

/// Track commands queued by shortcuts for one canvas frame, even when input is disabled.
pub(super) struct KeyRequests {
    delete: bool,
    posture: bool,
    corners: bool,
    backspace: bool,
    finish: bool,
    finish_remove_loops_modifier: bool,
    next_section: bool,
    via: bool,
    via_side: Option<Side>,
    move_copper: bool,
    select_connected: bool,
    drag_segment: bool,
    /// Make the armed route tool's first pick this far from the middle of the canvas. The canvas can
    /// have moved since the key was pressed, as arming a tool can make the ribbon taller.
    start: Option<Vec2>,
}

impl State {
    /// Take this frame's shortcut requests without changing the active tool or selection.
    pub(super) fn take_key_requests(&mut self) -> KeyRequests {
        KeyRequests {
            delete: std::mem::take(&mut self.delete_requested),
            posture: std::mem::take(&mut self.posture_requested),
            corners: std::mem::take(&mut self.corners_requested),
            backspace: std::mem::take(&mut self.backspace_requested),
            finish: std::mem::take(&mut self.finish_requested),
            finish_remove_loops_modifier: std::mem::take(&mut self.finish_remove_loops_modifier),
            next_section: std::mem::take(&mut self.next_section_requested),
            via: std::mem::take(&mut self.via_requested),
            via_side: self.via_side_requested.take(),
            move_copper: std::mem::take(&mut self.move_requested),
            select_connected: std::mem::take(&mut self.connected_requested),
            drag_segment: std::mem::take(&mut self.drag_segment_requested),
            start: self.start_requested.take(),
        }
    }

    /// Cancel any non-committing speculative copper preparation when loop-removal toggles change.
    pub(super) fn invalidate_preview_preparation(&mut self) {
        if !self.preparation.committing() && !self.planning.committing() && !self.segment.as_ref().is_some_and(|drag| drag.placing) {
            self.preparation.cancel();
        }
    }

    /// How the next planned section bends: at 45° or 90°, and which leg comes first.
    fn bend(&self) -> planning::Bend {
        planning::Bend { posture: self.corners, flipped: self.diagonal_first }
    }

    /// Apply this frame's corner radius steps for the armed track tool: those queued by the
    /// shortcuts and the menu, and the wheel turned with Alt held, also where holding Alt follows a
    /// circle. The ribbon field follows, also
    /// while it is being edited, and the new value shows at the pointer for a moment. Without the
    /// tool or with input disabled, queued steps are dropped.
    pub(super) fn step_corner_radius(&mut self, response: &Response, enabled: bool, unit: units::Unit, keymap: &crate::keymap::Keymap) {
        let routing = self.tool && !self.radius.active || self.radius.temporary();
        if !routing || self.pair.tool || self.bundle.tool || !enabled {
            self.corner_radius.forget_steps();
            return;
        }
        self.radius_keys = [crate::keymap::BOARD_RADIUS_UP, crate::keymap::BOARD_RADIUS_DOWN].map(|id| keymap.display_or_empty(id));
        if let Some(label) = self.corner_radius.step(response, self.width_nm, unit) {
            self.corner_radius_text = units::edit_label(self.corner_radius.nm, unit);
            self.note.show(label, &response.ctx);
        }
    }

    /// The corners known to get less than the current radius.
    fn known_corners(&self, points: &[Point]) -> &[(usize, i64)] {
        let (generation, corners) = &self.reduced_corners;
        if !corners.is_empty()
            && *generation == self.preparation.ready_generation()
            && self.preparation.ready_route_points_match(points, self.corner_radius.requested())
        {
            corners
        } else {
            &[]
        }
    }

    /// Draw a path with the reductions validated for these points and this radius.
    fn rounded(&self, points: &[Point], layers: &[&str], widths: Option<&[i64]>, tolerance_nm: f64) -> rounded::RoundedPath {
        let width = |index: usize| widths.map_or(self.width_nm, |widths| widths[index]);
        let path = rounded::RoundedPath::new(points, layers, width, self.corner_radius.nm, self.known_corners(points), tolerance_nm);
        let joints = self.preparation.ready_route_points_match(points, self.corner_radius.requested()).then(|| self.preparation.joint_preview());
        match joints.flatten() {
            Some(joints) => path.with_joints(&joints.arcs, tolerance_nm),
            None => path,
        }
    }

    /// Change between 45° and 90° corners for the sections that follow. Returns the new choice.
    pub(super) fn switch_corners(&mut self) -> Posture {
        self.corners = match self.corners {
            Posture::Diagonal => Posture::Orthogonal,
            Posture::Orthogonal => Posture::Diagonal,
        };
        self.corners
    }

    /// Change this view's routing mode. Existing plans and prepared candidates are revoked
    /// together; an active route keeps its fixed prefix and already-adopted displacements.
    pub(super) fn select_mode(&mut self, mode: Mode) -> bool {
        if !self.can_change_mode() {
            return false;
        }
        self.mode = mode;
        self.planning.cancel();
        self.preparation.cancel();
        if let Some(draft) = &mut self.draft {
            if draft.points.len() <= 1 {
                draft.mode = mode;
                draft.locked_prefix = 0;
                draft.reset_displacements();
            } else if draft.mode != mode {
                draft.mode = mode;
                draft.locked_prefix = draft.locked_prefix.max(draft.points.len());
            }
        }
        true
    }
    /// Revoke speculative work when the upcoming gesture's same-net policy changes.
    pub(super) fn select_same_net_merge(&mut self, merge: bool) -> bool {
        if !self.can_change_policy() {
            return false;
        }
        self.merge_same_net = merge;
        self.planning.cancel();
        self.preparation.cancel();
        if let Some(draft) = &mut self.draft {
            draft.merge_same_net = merge;
            draft.reset_displacements();
        }
        true
    }
    /// The current policy of this pane, independent of board document history.
    pub(super) fn policy(&self) -> (Mode, bool) {
        (self.mode, self.merge_same_net)
    }

    /// Find the pads that the pair or group route in progress can end on, once for each layer it
    /// is on.
    pub(super) fn find_end_pads(&mut self, view: BoardView<'_>) {
        self.pair.find_end_pads(view);
        self.bundle.find_end_pads(view);
    }

    /// The pads found by [`Self::find_end_pads`].
    pub(super) fn end_pads(&self) -> Option<&EndPads> {
        self.pair.end_pads().or_else(|| self.bundle.end_pads())
    }

    /// Existing board objects blocking the active Highlight route or a validated segment drag.
    pub(super) fn routing_collisions(&self) -> Option<&BTreeSet<String>> {
        if self.draft.as_ref().is_some_and(|draft| draft.mode == Mode::Highlight) {
            self.planning
                .collisions()
                .or_else(|| (self.planning.validation_current() && !self.preparation.collisions.is_empty()).then_some(&self.preparation.collisions))
        } else if let Some(stop) = self.segment.as_ref().and_then(|drag| drag.stop.as_ref()) {
            (!stop.blockers.is_empty()).then_some(&stop.blockers)
        } else if let Some(drag) = &self.segment
            && drag.shoving()
            && self.preparation.refusal().is_none()
        {
            (!drag.preview.blockers.is_empty()).then_some(&drag.preview.blockers)
        } else if self.segment.is_some() && !self.preparation.collisions.is_empty() {
            Some(&self.preparation.collisions)
        } else {
            None
        }
    }
    /// A held gesture or latched publication keeps its captured mode; an active route prefix
    /// may switch mode for subsequent legs while keeping its fixed copper and displacements.
    pub(super) fn can_change_mode(&self) -> bool {
        self.segment.is_none() && self.moving.is_none() && !self.preparation.committing() && !self.planning.committing()
    }
    /// A held gesture, fixed prefix or latched publication keeps its captured policy.
    pub(super) fn can_change_policy(&self) -> bool {
        self.can_change_mode() && self.draft.as_ref().is_none_or(|draft| draft.points.len() <= 1)
    }
    /// Prefer the pending gesture to live first-section key and menu previews.
    fn first_only(&self) -> bool {
        self.planning.pending_first_only().unwrap_or_else(|| {
            !self.preparation.committing() && (self.preview_next_section || self.next_section_hovered || self.next_section_menu_hovered)
        })
    }

    /// Refresh the keyboard preview and request repaint when a first-leg probe starts.
    pub(super) fn prepare_first_shove(&mut self, ctx: &egui::Context, routing: RoutingPreferences, hatch: bool) {
        self.preview_next_section = ctx.input(|input| places_next_section(input.modifiers, routing));
        if hatch && self.first_only() && self.draft.is_some() && self.planning.probe_first() {
            ctx.request_repaint();
        }
    }

    /// The visible gesture owns both its replacement tracks and moved via centers. A final
    /// route keeps its captured displacements until its single copper edit is published.
    pub(super) fn displacements(&self) -> (&[Replacement], &[ViaMove]) {
        if let Some(stop) = self.segment.as_ref().and_then(|drag| drag.stop.as_ref()) {
            return (&stop.paths, &[]);
        }
        if let Some(drag) = &self.segment
            && (drag.shoving() || (!self.preparation.ready() || drag.drop.is_some()) && !drag.paths.is_empty())
        {
            return (&drag.preview.tracks, &drag.preview.vias);
        }
        if self.segment.is_some() || !self.committed_paths.is_empty() {
            return self.preparation.drag_displacements();
        }
        let publishing = self.retry_route.as_ref().filter(|_| self.preparation.committing());
        self.draft.as_ref().or(publishing).map_or((&[], &[]), |draft| self.planning.displacements(draft, self.width_nm))
    }
    /// Dim the board context while a segment gesture owns the preview.
    pub(super) fn drag_active(&self) -> bool {
        self.segment.is_some()
    }

    /// Candidate positions used to search for a clear drop stay private until placement.
    pub(super) fn displayed_drag_paths(&self) -> &[Replacement] {
        match &self.segment {
            Some(drag) => match (&drag.stop, &drag.drop) {
                (Some(stop), _) => &stop.paths,
                (_, Some(drop)) => &drop.preview,
                _ if drag.shoving() => &drag.preview.paths,
                _ => &drag.paths,
            },
            None => &self.committed_paths,
        }
    }
    /// Expose the displayed track paths for editor geometry assertions.
    #[cfg(test)]
    pub(super) fn replacements(&self) -> &[Replacement] {
        self.displacements().0
    }
    /// Count all displaced copper objects in the completed preview for replay assertions.
    #[cfg(any(test, feature = "performance-harness"))]
    pub(super) fn displacement_preview(&self) -> usize {
        let (tracks, vias) = self.displacements();
        tracks.len() + vias.len()
    }
    /// A held drag is ready to release once a frame has displayed the validated candidate.
    #[cfg(feature = "performance-harness")]
    pub(super) fn held_drag_previewed(&self) -> bool {
        self.preparation.ready_generation().is_some_and(|generation| {
            self.segment.as_ref().is_some_and(|drag| {
                drag.held
                    && if let Some(stop) = &drag.stop {
                        stop.generation == Some(generation)
                    } else {
                        !drag.shoving() || drag.preview.generation == Some(generation)
                    }
            })
        })
    }
    /// Re-evaluate adopted displacements when copper dimensions change mid-route so a resized
    /// shoved prefix is repaired under its retained shove policy rather than submitted stale.
    fn sync_draft_dimensions(&mut self) {
        let sizes = (self.width_nm, self.via_diameter_nm, self.via_drill_nm);
        if let Some(draft) = &mut self.draft {
            let before_dirty = draft.shove_prefix_dirty;
            let before_replacements = draft.replacements.clone();
            let before_via_moves = draft.via_moves.clone();
            draft.rollback_displacements(sizes);
            if draft.shove_prefix_dirty != before_dirty || draft.replacements != before_replacements || draft.via_moves != before_via_moves {
                self.planning.cancel();
                self.preparation.cancel();
                self.planning.clear_contacts();
            }
        }
    }
    /// Retain an explicit ribbon width across pickups until board/default-rule replacement.
    pub(super) fn select_width(&mut self, width: i64) {
        self.width_nm = width;
        self.width_override = Some(width);
        self.sync_draft_dimensions();
    }
    /// The current paired via control explicitly chooses both operands independently of width.
    pub(super) fn select_via(&mut self, diameter: i64, drill: i64) {
        self.via_diameter_nm = diameter;
        self.via_drill_nm = drill;
        self.via_diameter_override = Some(diameter);
        self.via_drill_override = Some(drill);
        self.sync_draft_dimensions();
    }
    /// Adopt the contacted net's defaults once at route pickup, keeping geometry/rule traversal
    /// outside pointer-motion frames. Explicit dimensions retain priority and must meet hard
    /// limits; a later unclassified pickup restores only dimensions that still use defaults.
    fn contact_defaults(
        &mut self,
        board: BoardView<'_>,
        at: Point,
        layer: Option<Uuid>,
        via: bool,
    ) -> Result<(i64, Option<Arc<Applied>>), CommandError> {
        let base = board.effective_rules().values;
        let policy = if via && let Some(target) = &self.via_target { board.via_target_rules(target)? } else { board.route_rules_at(at, layer)? }
            .filter(|policy| policy.has_dimensions());
        let clearance = if let Some(policy) = &policy {
            if via {
                (self.via_diameter_nm, self.via_drill_nm) = policy.via_sizes(self.via_diameter_override, self.via_drill_override)?;
            } else {
                self.width_nm = policy.track_width(self.width_override)?;
                // Vias use explicit local sizes on commit; an unrelated via preference choice
                // does not prevent starting a track with a resolved width.
                if let Ok((diameter, drill)) = policy.via_sizes(self.via_diameter_override, self.via_drill_override) {
                    (self.via_diameter_nm, self.via_drill_nm) = (diameter, drill);
                }
            }
            policy.clearance_nm()?
        } else {
            if self.class_defaults {
                self.width_nm = self.width_override.unwrap_or(base.preferred_track_width_nm);
                self.via_diameter_nm = self.via_diameter_override.unwrap_or(base.preferred_via_diameter_nm);
                self.via_drill_nm = self.via_drill_override.unwrap_or(base.preferred_via_drill_nm);
            }
            base.clearance_nm
        };
        self.class_defaults = policy.is_some();
        Ok((clearance, policy.map(Arc::new)))
    }
    /// Refresh the shared board-net chooser once per source revision, outside repeated form painting.
    pub(super) fn refresh_net_choices(&mut self, board: BoardView<'_>, revision: u64) {
        if self.via_choices.as_ref().is_none_or(|(b, r, _)| *b != board.target || *r != revision) {
            self.via_choices =
                Some((board.target, revision, board.inspect_zone_nets().map(|rows| crate::board_net_choice::net_choices(&rows)).unwrap_or_default()));
        }
    }

    /// Refresh preferred sizes when switching boards or changing saved rules. Explicit local
    /// size choices survive ordinary edits; a rule change resets them and invalidates drafts.
    pub(super) fn sync_rules(&mut self, board: BoardView<'_>) {
        let key = (board.target, board.authored_rules().cloned());
        if self.rules_source.as_ref() == Some(&key) {
            return;
        }
        let target_changed = self.rules_source.as_ref().is_some_and(|(target, _)| *target != key.0);
        if target_changed {
            self.via_target = None;
            self.via_choices = None;
        }
        let reset = target_changed || key.1.is_some() || self.rules_source.as_ref().is_some_and(|(_, rules)| rules.is_some());
        if reset || self.rules_source.is_none() {
            // The pair tool starts from the board's preferred width and clearance until a pickup
            // reads the pair's class rules or the ribbon chooses explicit values.
            let values = board.effective_rules().values;
            if reset {
                self.pair.reset_sizes();
                self.bundle.reset_sizes();
            }
            self.pair.defaults(values.preferred_track_width_nm, values.clearance_nm);
            self.bundle.defaults(values.preferred_track_width_nm, values.clearance_nm);
        }
        if reset {
            let values = board.effective_rules().values;
            self.width_nm = values.preferred_track_width_nm;
            self.via_diameter_nm = values.preferred_via_diameter_nm;
            self.via_drill_nm = values.preferred_via_drill_nm;
            self.width_override = None;
            self.via_diameter_override = None;
            self.via_drill_override = None;
            self.class_defaults = false;
        }
        self.rules_source = Some(key);
    }
    /// Published endpoint retained for regression checks before a new tool clears it.
    #[cfg(test)]
    pub(crate) fn remembered_route_head(&self) -> Option<Point> {
        self.last_route_head.as_ref().map(|(_, _, p)| *p)
    }

    /// Arm the route tool with no authored changes; the first click captures revision and layer.
    pub(super) fn start(&mut self) {
        self.cancel();
        self.tool = true;
        self.corner_radius_editing = false;
        self.selected.clear();
    }
    /// Ask the route, pair, track group or tune tool that its key just armed to make its first pick at
    /// `pointer`, where the key was pressed, as a click there would. Over a spot without copper to
    /// start on, the tool only stays armed. Does nothing when no such tool is armed or a route is
    /// already in progress, or when `pointer` is not over `canvas`, where the board was last painted;
    /// the tune tool then still takes the selected track.
    pub(super) fn start_at_pointer(&mut self, ctx: &egui::Context, canvas: Option<Rect>, pointer: Option<Pos2>) {
        let pointer = pointer.filter(|pos| ctx.layer_id_at(*pos) == Some(egui::LayerId::background()));
        let aimed = canvas.zip(pointer).filter(|(canvas, pos)| canvas.contains(*pos)).map(|(canvas, pos)| pos - canvas.center());
        let armed = (self.tool && self.draft.is_none()) || self.pair.tool || self.bundle.tool;
        self.start_requested = aimed.filter(|_| armed);
        self.tune.aimed = aimed.filter(|_| self.tune.tool);
    }
    /// Arm Place › Via with no authored changes; each click captures the current revision.
    pub(super) fn start_via(&mut self) {
        self.cancel();
        self.via_tool = true;
        self.selected.clear();
    }
    /// Arm Route › Pair with no authored changes; the first click on a pad of a saved pair
    /// captures revision and layer.
    pub(super) fn start_pair(&mut self) {
        self.cancel();
        self.pair.start();
        self.selected.clear();
    }
    /// Arm Route › Track group with nothing picked and no authored changes.
    pub(super) fn start_bundle(&mut self) {
        self.cancel();
        self.bundle.start();
        self.selected.clear();
    }
    /// Arm Route › Tune length on the selected tracks, if any, its pointer label in `unit`.
    pub(super) fn start_tune(&mut self, unit: units::Unit) {
        self.cancel();
        let selected = self.selected.iter().copied().collect();
        self.tune.start(unit, selected);
        self.selected.clear();
    }
    /// Whether the single-track, circular, pair, group or tune tool is armed, so its canvas menu owns the right click.
    pub(super) fn route_tool_armed(&self) -> bool {
        self.tool || self.radius.active || self.pair.tool || self.bundle.tool || self.tune.tool
    }
    /// Drop the tool, any unfinished route and pending key requests. Selection and sizes remain.
    pub(super) fn cancel(&mut self) {
        self.corner_radius.forget_steps();
        self.radius.reset();
        self.radius.active = false;
        self.last_route_head = None;
        self.planning.clear_contacts();
        self.next_section_hovered = false;
        self.next_section_menu_hovered = false;
        self.planning.cancel();
        self.preparation.cancel();
        self.retry_route = None;
        self.committed = None;
        self.committed_paths.clear();
        self.committed_move = None;
        self.tool = false;
        self.via_tool = false;
        self.pair.cancel();
        self.bundle.cancel();
        self.tune.cancel();
        self.via_target = None;
        self.via_choices = None;
        self.draft = None;
        self.reduced_corners = Default::default();
        self.take_key_requests();
        self.moving = None;
        self.segment = None;
    }
    /// Escape drops an unfinished route first, then exits the tool, then clears the selection.
    /// Returns false when there was nothing to escape.
    pub(super) fn escape(&mut self) -> bool {
        self.corner_radius.forget_steps();
        if self.pair.tool {
            // A pending pair commit is withdrawn first and keeps its draft for another try.
            let committing = self.preparation.committing();
            self.preparation.cancel();
            return committing || self.pair.escape();
        }
        if self.bundle.tool {
            let committing = self.preparation.committing();
            self.preparation.cancel();
            return committing || self.bundle.escape();
        }
        if self.tune.tool {
            // A pending meander is withdrawn first; the next Escape leaves the tool.
            let committing = self.preparation.committing();
            self.preparation.cancel();
            return committing || self.tune.escape();
        }
        if self.radius.active {
            self.preparation.cancel();
            self.planning.cancel();
            let was_approaching = self.radius.approaching();
            if was_approaching && self.draft.is_none() {
                self.draft = self.retry_route.take();
            }
            self.retry_route = None;
            self.committed = None;
            if self.radius.temporary() {
                self.auto_follow_suppressed = true;
                return true;
            }
            let escaped = self.radius.escape();
            if was_approaching && !self.radius.active {
                self.radius.reset();
                self.tool = true;
            }
            return escaped;
        }
        self.last_route_head = None;
        self.planning.clear_contacts();
        self.next_section_hovered = false;
        self.next_section_menu_hovered = false;
        self.planning.cancel();
        if self.preparation.committing() {
            self.preparation.cancel();
            self.retry_route = None;
            self.committed = None;
            self.committed_paths.clear();
            self.committed_move = None;
            return true;
        }
        self.preparation.cancel();
        if self.draft.take().is_some() || self.moving.take().is_some() || self.segment.take().is_some() {
            return true;
        }
        if std::mem::take(&mut self.tool) | std::mem::take(&mut self.via_tool) {
            return true;
        }
        !std::mem::take(&mut self.selected).is_empty()
    }
    /// Reject a rule-invalid first click without disarming routing. A valid fixed prefix stays
    /// owned by its gesture even when the current head/target becomes obstructed. Revoking the
    /// planning and preparation generations prevents a late completion from adopting the click.
    /// Returns the blocker address for the host's message, empty when nothing is named.
    fn release_blocked_pickup(&mut self) -> Option<String> {
        let blocker = self.planning.start_blocker()?;
        if !self.draft.as_ref().is_some_and(|draft| draft.points.len() == 1) {
            return None;
        }
        self.draft = None;
        self.planning.clear_contacts();
        self.preview_target = None;
        self.planning.cancel();
        self.preparation.cancel();
        self.retry_route = None;
        self.committed = None;
        Some(blocker)
    }
    /// Explain a refused route start. A blocked head usually means the current width and clearance
    /// do not fit the copper around the click, so naming the point is misleading: name the width
    /// and the copper in the way instead, and let the user narrow the track or lower the clearance.
    fn blocked_start_message(blocker: &str, width_nm: i64, unit: pcbcraft_chrome::units::Unit) -> String {
        let width = units::label(width_nm, unit);
        if blocker.is_empty() {
            format!(
                "Track start is blocked: a {width} track cannot leave this point. Narrow the track, lower the clearance, or start from another point."
            )
        } else {
            format!(
                "Track start is blocked: a {width} track would be too close to {blocker}. Narrow the track, lower the clearance, or start from another point."
            )
        }
    }
    /// Whether a route is in progress, so layer keys should place a via instead.
    pub(super) fn routing(&self) -> bool {
        self.draft.is_some() && !self.radius.active
    }

    /// Fixed draft vertices, for regressions that distinguish placement from a guide preview.
    #[cfg(test)]
    pub(crate) fn fixed_route_points(&self) -> Option<&[Point]> {
        self.draft.as_ref().map(|draft| draft.points.as_slice())
    }

    /// Fixed moves only, excluding speculative repairs and pointer previews.
    #[cfg(test)]
    pub(crate) fn fixed_replacements(&self) -> &[Replacement] {
        self.draft.as_ref().map_or(&[], |draft| &draft.replacements)
    }

    /// Whether an existing track segment is actively being shaped/dragged.
    pub(crate) fn dragging(&self) -> bool {
        self.segment.is_some()
    }

    /// Old segments and vias that committing the current prepared route or drag would remove.
    pub(super) fn loop_removal_preview(&self) -> Option<pcbcraft_engine::board::track::preparation::LoopRemovalPreview> {
        (self.draft.is_some() || self.segment.is_some() || self.committed.is_some() || !self.committed_paths.is_empty())
            .then(|| self.preparation.loop_removal_preview())
            .flatten()
    }

    /// The tracks that the rounded joints of the current route or its pending commit shorten.
    fn shortened_by_joints(&self) -> std::collections::BTreeMap<Uuid, (Point, Point)> {
        let routing = self.draft.is_some() || self.committed.is_some();
        routing.then(|| self.preparation.joint_preview()).flatten().map(|joints| joints.shortened).unwrap_or_default()
    }

    /// Whether a prepared removal overlay was actually painted in the test frame.
    #[cfg(test)]
    pub(crate) fn painted_loop_preview(&self) -> bool {
        self.preparation.painted_preview()
    }

    /// Whether the prepared removal overlay currently extends outside the visible canvas.
    #[cfg(test)]
    pub(crate) fn preview_clipped_for_test(&self) -> bool {
        self.preparation.preview_clipped()
    }

    /// Current loop-removal preview for interactive routing and shaping tests.
    #[cfg(test)]
    pub(crate) fn loop_removal_preview_for_test(&self) -> Option<pcbcraft_engine::board::track::preparation::LoopRemovalPreview> {
        self.loop_removal_preview()
    }

    /// The rounded joints of the current route, for interactive routing tests.
    #[cfg(test)]
    pub(crate) fn joint_preview_for_test(&self) -> Option<pcbcraft_engine::board::track::preparation::JointPreview> {
        self.preparation.joint_preview()
    }

    /// Current hover preview target and contact flag, for mid-segment snapping tests.
    #[cfg(test)]
    pub(crate) fn preview_target_for_test(&self) -> Option<(Point, bool)> {
        self.preview_target
    }

    /// Current displayed route path (fixed prefix plus previewed tail) for interactive tests.
    #[cfg(test)]
    pub(crate) fn preview_route_points(&self) -> Option<Vec<Point>> {
        self.draft.as_ref().map(|draft| self.planning.preview(draft, self.width_nm).0)
    }

    /// The contact at the start of the unfinished route, if it started on copper.
    pub(super) fn route_contact(&self) -> Option<&RouteContact> {
        self.draft.as_ref()?.contact.as_ref()
    }

    /// Whether `paint_draft` will paint the active route draft for `response` on this frame,
    /// including when hovering the status-bar Place next section button deliberately keeps the
    /// draft visible while the pointer is outside the canvas.
    pub(super) fn route_draft_visible(&self, response: &Response) -> bool {
        self.draft.is_some() && !self.pair.tool && !self.via_tool && (draft_pointer(response).is_some() || self.next_section_hovered)
    }

    /// The centre of each pad and the previewed point of a single track that lies on a line through it,
    /// while [`paint_draft`] shows the dashed line between them: not with the pointer outside the canvas or
    /// with the route menu open, nor while an arc around a circle is drawn or a clicked point awaits its
    /// plan, as the pointer may have moved on from that point. The canvas then leaves out the airwire from the route's head to that pad.
    pub(super) fn alignment(&self, response: &Response) -> Vec<[Point; 2]> {
        if self.draft.is_none()
            || self.radius.active
            || self.planning.committing()
            || menu_anchor(response).is_some()
            || draft_pointer(response).is_none()
        {
            return Vec::new();
        }
        let Some((at, _)) = self.preview_target else { return Vec::new() };
        self.lined_up.into_iter().flatten().map(|centre| [centre, at]).collect()
    }

    /// Current live route preview geometry for recomputing the routed net's MST ratsnest while
    /// routing. A blocked guide contributes neither a tail nor a pending via. With no fixed
    /// segment behind it, leave the accepted tree in place.
    pub(super) fn live_route_preview(&self) -> Option<pcbcraft_engine::board::ratsnest::RoutePreview> {
        let draft = self.draft.as_ref()?;
        let route = if self.planning.guide_only(draft, self.width_nm) {
            if draft.points.len() < 2 {
                return None;
            }
            DisplayedRoute {
                start: &draft.start,
                path: draft.points.clone(),
                changes: draft.changes.clone(),
                widths: draft.segment_widths.clone(),
                width: self.width_nm,
            }
        } else {
            draft.displayed_route(&self.planning, self.width_nm)
        };
        let tip = *route.path.last()?;
        let layers = route.layers();
        let segments = route
            .path
            .windows(2)
            .enumerate()
            .filter_map(|(i, ends)| {
                let layer = Uuid::try_parse(layers.get(i)?).ok()?;
                Some((layer, ends[0], ends[1], route.width_at(i)))
            })
            .collect();
        let vias = route.changes.iter().filter_map(|(at, _)| route.path.get(*at).copied().map(|pos| (pos, self.via_diameter_nm))).collect();
        let tip_layer = Uuid::try_parse(&draft.layer).ok();
        let mut preview = pcbcraft_engine::board::ratsnest::RoutePreview { segments, arcs: Vec::new(), vias, tip, tip_layer };
        if let Some(radius) = self.corner_radius.requested() {
            preview.round_corners(radius, self.known_corners(&route.path));
        }
        Some(preview)
    }
    /// Whether a tool, unfinished route or accepted pending commit owns canvas input.
    pub(super) fn busy(&self) -> bool {
        self.radius.active || self.tool || self.via_tool || self.pair.tool || self.bundle.tool || self.tune.tool || self.has_pending_edit()
    }
    /// Unlike an idle tool, unfinished gestures and typed pair or bundle sizes lose work if focus moves away.
    pub(super) fn has_pending_edit(&self) -> bool {
        self.radius.has_pending_input()
            || (self.corner_radius_editing && self.corner_radius_dirty)
            || self.draft.is_some()
            || self.pair.has_pending_edit()
            || self.bundle.routing()
            || (self.bundle.tool && self.bundle.editing.into_iter().zip(self.bundle.edited).any(|(editing, edited)| editing && edited))
            || self.tune.has_pending_edit()
            || self.moving.is_some()
            || self.segment.is_some()
            || self.preparation.committing()
            || self.planning.committing()
    }
    /// Measured uncoupled, coupled and skew lengths for the current validated pair preview or the
    /// just-finished pair route, formatted in `unit`.
    pub(crate) fn pair_readout(
        &self,
        source: Option<ViewInput>,
        active_layer: Option<&str>,
        target: Option<BoardTarget>,
        revision: u64,
        unit: units::Unit,
    ) -> Option<String> {
        if self.pair.routing()
            && !self.preparation.committing()
            && (self.backspace_requested || self.posture_requested || self.corners_requested || self.pair.radius.steps != 0)
        {
            return None;
        }
        self.pair.readout(
            (self.preparation.committing_params(), self.preparation.refusal().is_some()),
            (source, active_layer),
            (target, revision),
            unit,
        )
    }
    /// Current preparation state for the focused route's status bar.
    pub(super) fn preparation_status(&self) -> Option<String> {
        if self.preparation.preview_clipped() {
            self.preparation.status()
        } else if self.segment.is_some() && self.preparation.shove_landing().is_some() {
            Some("Shove reached the clearance limit".into())
        } else if self.planning.status().is_some() && !self.planning.current_ready() {
            self.planning.status()
        } else {
            self.preparation.status().or_else(|| self.planning.status())
        }
    }
    /// The tracks Route › Tune length's drawn meander replaces ([`tune::TuneTool::replaced`]),
    /// which copper painting leaves out; empty while the tool draws no meander.
    pub(super) fn tune_replaced(&self) -> Vec<Uuid> {
        self.tune.replaced(self.preparation.committing_params().is_some(), self.preparation.refusal().is_some())
    }
    /// What the status bar adds to Route › Tune length's prompt: why a click at the pointer adds
    /// nothing, in the pointer label's words ([`tune::TuneTool::refusal`]). The copper worker's
    /// own lifecycle text ("Route prepared") is not shown for this tool.
    pub(crate) fn tune_status(&self) -> Option<String> {
        self.tune.refusal(self.preparation.refusal())
    }
    /// Property controls remain read-only until the accepted copper edit is published or canceled.
    pub(super) fn committing(&self) -> bool {
        self.preparation.committing() || self.planning.committing()
    }
    /// Whether an in-flight post-placement last-route cleanup commit belongs to `source`.
    pub(super) fn is_last_route_commit(&self, source: Option<ViewInput>) -> bool {
        self.preparation.is_last_route_commit(source)
    }
    /// Whether a finished copper edit is prepared and held back by [`Self::pause_publication`].
    #[cfg(test)]
    pub(crate) fn publication_waits(&self) -> bool {
        self.preparation.publication_waits()
    }
    /// Hold back or release the publication of finished copper edits.
    #[cfg(test)]
    pub(crate) fn pause_publication(&mut self, paused: bool) {
        self.preparation.paused = paused;
    }
    /// New copper edits this view has handed to its preparation worker.
    #[cfg(test)]
    pub(crate) fn copper_requests(&self) -> usize {
        self.preparation.requests
    }
    /// Whether either route planning or copper preparation has an active job to advance.
    #[cfg(all(test, feature = "performance-harness"))]
    pub(crate) fn route_queue_busy(&self) -> bool {
        self.planning.queue_busy() || self.preparation.queue_busy()
    }

    /// The displacement to paint selected copper with: a move in progress, or one just submitted.
    fn shift(&self) -> Option<(i64, i64)> {
        self.moving.as_ref().map(|moving| moving.offset).or(self.committed_move)
    }

    /// Where the canvas draws `via`: where a drag or shove previews it, else where it is.
    pub(super) fn shown_via(&self, via: &Via) -> Point {
        if let Some(moved) = self.displacements().1.iter().find(|moved| moved.via == via.id) {
            return moved.at;
        }
        match self.shift().filter(|_| self.selected.contains(&via.id)) {
            Some((dx, dy)) => Point { x_nm: via.at.x_nm.saturating_add(dx), y_nm: via.at.y_nm.saturating_add(dy) },
            None => via.at,
        }
    }
}

impl State {
    /// The previewed point and the end pad's centre it is level with.
    #[cfg(test)]
    pub(crate) fn lined_up_for_test(&self) -> (Option<Point>, Option<Point>) {
        (self.preview_target.map(|(at, _)| at), self.lined_up[0])
    }
    /// A retained contact cannot survive an edit, reopen or input-owner replacement.
    fn sync_snap_source(&mut self, source: Option<ViewInput>) {
        if self.last_route_head.as_ref().is_some_and(|(captured, _, _)| Some(*captured) != source) {
            self.last_route_head = None;
        }
        if self.snap_source != source {
            self.planning.snap = None;
            self.snap_source = source;
        }
    }
    /// Keep a magnetic copper target through a wider release radius than its pickup radius.
    /// Revision/layer cancellation clears the latch, and free/grid points or continuous
    /// mid-segment track projections never latch so cursor movement along a track stays smooth.
    #[cfg(test)]
    fn snap_target(
        &mut self,
        candidate: (Point, Option<RouteContact>),
        pointer: Pos2,
        camera: &Camera,
        rect: Rect,
        layer: &str,
    ) -> (Point, Option<RouteContact>) {
        let snapped =
            self.snap_route_target(SnapResult { point: candidate.0, contact: candidate.1, mid_segment: false }, pointer, camera, rect, layer, None);
        (snapped.point, snapped.contact)
    }

    /// Return the active draft paired with its authoritative snapping displacements for the
    /// current posture and sizes. Returns `None` when no route draft is active; returns `Some`
    /// with `displacements: None` when a dirty split prefix is still awaiting repair so callers
    /// suppress displaced-copper snapping instead of falling back to stale geometry.
    fn snap_draft(&self) -> Option<SnapDraft<'_>> {
        let draft = self.draft.as_ref()?;
        let sizes = (self.width_nm, self.via_diameter_nm, self.via_drill_nm);
        Some(SnapDraft { draft, displacements: self.planning.snap_displacements(draft, self.bend(), sizes) })
    }

    /// Posture and size changes can invalidate the last repair before a new request is queued.
    fn latched_snap(&self) -> Option<&LatchedSnap> {
        let snap = self.planning.snap.as_ref()?;
        self.snap_draft().is_none_or(|fixed| fixed.displacements.is_some()).then_some(snap)
    }

    /// Read-only contact check matching ordinary routing's magnetic latch and `route_target`,
    /// used to give configured contact gestures precedence over automatic circle pickup.
    #[allow(clippy::too_many_arguments)]
    fn contact_under_pointer(
        &self,
        pointer: Pos2,
        camera: &Camera,
        rect: Rect,
        view: BoardView<'_>,
        layer: &str,
        snap_to_grid: bool,
        draft: &Draft,
        connectivity: Option<&Connectivity>,
    ) -> bool {
        if let Some(latched) = self.latched_snap()
            && latched.layer == layer
            && draft.route_net.accepts_contact(&latched.contact, connectivity)
            && camera.screen(latched.point, rect).distance(pointer) <= SNAP_PX * 1.5
        {
            return true;
        }
        route_target(pointer, camera, rect, view, layer, snap_to_grid, false, self.snap_draft(), connectivity).contact.is_some()
    }

    /// Retain compatible nearby point contacts on this layer; body targets slide freely.
    fn snap_route_target(
        &mut self,
        candidate: SnapResult,
        pointer: Pos2,
        camera: &Camera,
        rect: Rect,
        layer: &str,
        connectivity: Option<&Connectivity>,
    ) -> SnapResult {
        if let Some(latched) = self.latched_snap()
            && latched.layer == layer
            && self.draft.as_ref().is_none_or(|draft| draft.route_net.accepts_contact(&latched.contact, connectivity))
            && camera.screen(latched.point, rect).distance(pointer) <= SNAP_PX * 1.5
        {
            return SnapResult { point: latched.point, contact: Some(latched.contact.clone()), mid_segment: false };
        }
        self.planning.snap = (!candidate.mid_segment)
            .then(|| {
                candidate.contact.as_ref().map(|contact| LatchedSnap { layer: layer.to_owned(), point: candidate.point, contact: contact.clone() })
            })
            .flatten();
        candidate
    }
}

/// Which copper the selection filters allow picking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Kinds {
    pub(super) tracks: bool,
    vias: bool,
    include_locked: bool,
}

impl Kinds {
    /// Every kind, for lookups that are not selection, such as net highlighting.
    pub(super) const ALL: Self = Self { tracks: true, vias: true, include_locked: true };

    /// Copper kinds and lock states allowed by the addressed view.
    pub(super) fn from(filters: crate::selection_filters::Filters) -> Self {
        Self { tracks: filters.tracks, vias: filters.vias, include_locked: filters.include_locked }
    }

    /// Whether a track is selectable, independently of its layer visibility.
    fn track(self, track: &Track) -> bool {
        self.tracks && (self.include_locked || !track.locked)
    }

    /// Whether a via is selectable, independently of layer visibility.
    fn via(self, via: &Via) -> bool {
        self.vias && (self.include_locked || !via.locked)
    }
}

/// Check a selected ID in one ID-sorted kind. Disabled kinds need no record probes;
/// only a matched record needs its visibility or lock state checked.
fn selected_copper_is_selectable<T>(
    id: &Uuid,
    ordered: &[T],
    enabled: bool,
    id_of: impl FnMut(&T) -> Uuid,
    allowed: impl FnOnce(&T) -> bool,
) -> bool {
    enabled && ordered.binary_search_by_key(id, id_of).is_ok_and(|i| ordered.get(i).is_some_and(allowed))
}

/// Visible copper at a point, using paint order within each group and the active track layer first.
/// Circular arcs are picked along their swept centerline at their copper width and follow the
/// Tracks filter; within a layer group they come after the straight tracks.
pub(super) fn copper_choices(
    pointer: Pos2,
    camera: &Camera,
    rect: Rect,
    view: BoardView<'_>,
    hidden: &BTreeSet<String>,
    kinds: Kinds,
    active: Option<&str>,
) -> impl Iterator<Item = Uuid> {
    let active = active.and_then(|id| Uuid::try_parse(id).ok());
    let track_hits = move |on_active| {
        view.tracks()
            .iter()
            .rev()
            .filter(move |track| {
                (Some(track.layer) == active) == on_active
                    && kinds.track(track)
                    && !hidden.contains(&track.layer.to_string())
                    && hit(pointer, camera, rect, track)
            })
            .map(|track| track.id)
    };
    let arc_hits = move |on_active| {
        view.arc_tracks()
            .iter()
            .rev()
            .filter(move |arc| {
                (Some(arc.layer) == active) == on_active
                    && kinds.tracks
                    && !hidden.contains(&arc.layer.to_string())
                    && hit_arc(pointer, camera, rect, arc)
            })
            .map(|arc| arc.id)
    };
    view.vias()
        .iter()
        .rev()
        .filter(move |via| kinds.via(via) && hit_via(pointer, camera, rect, via))
        .map(|via| via.id)
        .chain(track_hits(true))
        .chain(arc_hits(true))
        .chain(track_hits(false))
        .chain(arc_hits(false))
}

/// Select the first visible copper candidate using the same order as keyboard cycling.
pub(super) fn copper_at(
    pointer: Pos2,
    camera: &Camera,
    rect: Rect,
    view: BoardView<'_>,
    hidden: &BTreeSet<String>,
    kinds: Kinds,
    active: Option<&str>,
) -> Option<Uuid> {
    copper_choices(pointer, camera, rect, view, hidden, kinds, active).next()
}

/// Every track, circular arc and via sharing a copper island with any of `seeds`.
fn connected(view: BoardView<'_>, seeds: &BTreeSet<Uuid>) -> Result<BTreeSet<Uuid>, String> {
    let copper = view.copper()?;
    let islands: BTreeSet<_> = seeds.iter().filter_map(|id| copper.island_for(id)).collect();
    Ok(copper.tracks.iter().chain(&copper.vias).chain(&copper.arcs).filter(|(_, island)| islands.contains(island)).map(|(id, _)| *id).collect())
}

/// Whether the standalone Via tool can edit the board and has two copper layers.
pub(super) fn can_place_via(view: BoardView<'_>) -> bool {
    view.teardrops().is_empty()
        && view.setup().is_some_and(|setup| setup.layers().iter().filter(|layer| layer.purpose == LayerPurpose::Copper).count() >= 2)
}

/// Snap to the nearest pad center, track end, circular arc end or midpoint, or via on any copper
/// layer within reach of the pointer, otherwise to this view's grid. Used to place vias and to measure.
pub(super) fn copper_target(pointer: Pos2, camera: &Camera, rect: Rect, view: BoardView<'_>) -> Point {
    view.footprints()
        .flat_map(|footprint| footprint.pads)
        .filter(|pad| matches!(pad.copper_layers, Some(CopperLayers::Resolved { .. })))
        .map(|pad| pad.center)
        .chain(view.tracks().iter().flat_map(|track| [track.start, track.end]))
        .chain(view.arc_tracks().iter().flat_map(arc_snap_points))
        .chain(view.vias().iter().map(|via| via.at))
        .filter_map(|point| {
            let distance = camera.screen(point, rect).distance(pointer);
            (distance <= SNAP_PX).then_some((distance, point))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map_or_else(|| camera.snap(pointer, rect), |(_, point)| point)
}

/// Whether the active layer is a visible copper layer of the board setup.
pub(super) fn can_route(view: BoardView<'_>, active: Option<&str>, hidden: &BTreeSet<String>) -> bool {
    view.setup().is_some_and(|setup| {
        setup.layers().iter().any(|layer| {
            layer.purpose == LayerPurpose::Copper && active == Some(layer.id.to_string().as_str()) && !hidden.contains(&layer.id.to_string())
        })
    })
}

/// The visible copper layer a via from `layer` leads to: back from front, otherwise front.
/// None when the board has no such distinct visible layer.
fn paired_layer(view: BoardView<'_>, layer: &str, hidden: &BTreeSet<String>) -> Option<String> {
    let layers = view.setup()?.layers();
    let side = |side| layers.iter().find(|record| record.purpose == LayerPurpose::Copper && record.side == Some(side));
    let current = layers.iter().find(|record| record.id.to_string() == layer)?;
    let target = if current.side == Some(Side::Front) { side(Side::Back) } else { side(Side::Front) }?;
    let id = target.id.to_string();
    (id != layer && !hidden.contains(&id)).then_some(id)
}

/// The visible copper layer on one side of the board, if the setup has one.
fn side_layer(view: BoardView<'_>, side: Side, hidden: &BTreeSet<String>) -> Option<String> {
    view.setup()?
        .layers()
        .iter()
        .find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(side))
        .map(|layer| layer.id.to_string())
        .filter(|id| !hidden.contains(id))
}

/// The routing grid attracts a pointer only within the visible snap radius.
fn grid_target(pointer: Pos2, camera: &Camera, rect: Rect, snap_to_grid: bool) -> Point {
    let grid = camera.snap(pointer, rect);
    if snap_to_grid && camera.screen(grid, rect).distance(pointer) <= GRID_SNAP_PX { grid } else { camera.unsnapped(pointer, rect) }
}

struct SnapResult {
    point: Point,
    contact: Option<RouteContact>,
    mid_segment: bool,
}

/// Recover the authored copper contact at a published route endpoint on `layer` so resumed
/// ordinary drafts resolve their net against current connectivity without reusing stale islands.
fn copper_contact_at(view: BoardView<'_>, layer: &str, point: Point) -> Option<RouteContact> {
    let layer = Uuid::try_parse(layer).ok()?;
    for footprint in view.footprints() {
        for pad in footprint.pads {
            if pad.contact_on(layer) == Some(point) {
                return Some(RouteContact::Pad { net: pad.net, membership: pad.net_membership, footprint: footprint.id, number: pad.number });
            }
        }
    }
    if let Some(via) = view.vias().iter().find(|via| via.at == point) {
        return Some(RouteContact::Copper(via.id));
    }
    if let Some(track) = view.tracks().iter().rev().find(|track| track.layer == layer && (track.start == point || track.end == point)) {
        return Some(RouteContact::Copper(track.id));
    }
    if let Some(arc) = view.arc_tracks().iter().rev().find(|arc| arc.layer == layer && (arc.start == point || arc.end == point)) {
        return Some(RouteContact::Copper(arc.id));
    }
    for footprint in view.footprints() {
        for pad in footprint.pads {
            if pad.copper_land_on(layer).is_some_and(|land| land.contains_point(point)) {
                return Some(RouteContact::Pad { net: pad.net, membership: pad.net_membership, footprint: footprint.id, number: pad.number });
            }
        }
    }
    if let Some(via) = view
        .vias()
        .iter()
        .find(|via| ((via.at.x_nm - point.x_nm) as f64).hypot((via.at.y_nm - point.y_nm) as f64) <= (via.diameter_nm as f64 / 2.).max(1.))
    {
        return Some(RouteContact::Copper(via.id));
    }
    if let Some(track) = view.tracks().iter().rev().find(|track| {
        track.layer == layer && {
            let (_, dist) = pcbcraft_engine::board::movement::track_projection(point, track);
            dist <= (track.width_nm as f64 / 2.).max(1.)
        }
    }) {
        return Some(RouteContact::Copper(track.id));
    }
    if let Some(arc) = view.arc_tracks().iter().rev().find(|arc| {
        arc.layer == layer
            && ArcGeometry::from_track(arc)
                .ok()
                .is_some_and(|geometry| geometry.distance_to_point((point.x_nm as f64, point.y_nm as f64)) <= geometry.half_width().max(1.))
    }) {
        return Some(RouteContact::Copper(arc.id));
    }
    None
}

/// Fixed copper only. A split prefix awaiting repair has no reliable straight tracks or via
/// centers yet, but stationary pads and arcs remain valid targets.
#[derive(Clone, Copy)]
struct SnapDraft<'a> {
    draft: &'a Draft,
    displacements: Option<(&'a [Replacement], &'a [ViaMove])>,
}

/// Resolve the click target for a route. Nearby pads and track ends on its layer and through
/// vias keep their exact positions. A new route can start along the body of any track on the
/// active layer, and an active route snaps mid-segment strictly onto same-net tracks so nearby
/// other-net tracks never pull the cursor off path. Free points use a nearby grid point unless
/// Ctrl is held.
#[allow(clippy::too_many_arguments)]
fn route_target(
    pointer: Pos2,
    camera: &Camera,
    rect: Rect,
    view: BoardView<'_>,
    layer: &str,
    snap_to_grid: bool,
    starting: bool,
    draft: Option<SnapDraft<'_>>,
    connectivity: Option<&Connectivity>,
) -> SnapResult {
    use std::collections::BTreeMap;

    let active_net = draft.map(|d| &d.draft.route_net);
    let layer = Uuid::try_parse(layer).ok();
    let free = camera.unsnapped(pointer, rect);
    let pads = view.footprints().flat_map(|footprint| {
        footprint.pads.into_iter().filter_map(move |pad| {
            let land = pad.copper_land_on(layer?)?;
            let corners = land.bounds_points().map(|corner| camera.screen(corner, rect));
            let over = egui::Rect::from_points(&corners).expand(1.).contains(pointer) && land.contains_point(free);
            let center = pad.contact_on(layer?)?;
            let distance = camera.screen(center, rect).distance(pointer);
            (over || distance <= SNAP_PX).then(|| {
                (
                    if over { 0. } else { distance },
                    center,
                    RouteContact::Pad { net: pad.net, membership: pad.net_membership, footprint: footprint.id.clone(), number: pad.number },
                )
            })
        })
    });
    // Only adopted copper is a target. The displayed plan may include a speculative tail
    // that moves again as the pointer moves. Keep source IDs for connectivity on every leg.
    let resolved = draft.is_none_or(|d| d.displacements.is_some());
    let (replacements, via_moves) = draft.and_then(|d| d.displacements).unwrap_or_default();
    let paths: BTreeMap<_, _> = replacements.iter().map(|r| (r.track, r.points.as_slice())).collect();
    let centers: BTreeMap<_, _> = via_moves.iter().map(|m| (m.via, m.at)).collect();
    let tracks = view.tracks().iter().filter(|track| resolved && Some(track.layer) == layer).flat_map(|track| {
        let points = paths.get(&track.id).copied().unwrap_or_default();
        let original = points.is_empty().then_some(track).cloned();
        original.into_iter().chain(points.windows(2).map(move |leg| Track { start: leg[0], end: leg[1], ..*track }))
    });
    let arcs = view.arc_tracks().iter().filter(|arc| Some(arc.layer) == layer).flat_map(|arc| arc_snap_points(arc).map(|point| (point, arc.id)));
    let ends = tracks.clone().flat_map(|track| [(track.start, track.id), (track.end, track.id)]).chain(arcs).filter_map(|(point, id)| {
        let distance = camera.screen(point, rect).distance(pointer);
        (distance <= SNAP_PX).then_some((distance, point, RouteContact::Copper(id)))
    });
    let vias = view.vias().iter().filter(|_| resolved).filter_map(|via| {
        let at = centers.get(&via.id).copied().unwrap_or(via.at);
        let distance = camera.screen(at, rect).distance(pointer);
        let radius = width_px(camera, rect, via.diameter_nm) / 2.;
        (distance <= SNAP_PX.max(radius)).then_some((if distance <= radius { 0. } else { distance }, at, RouteContact::Copper(via.id)))
    });
    // Filter before ranking or latching: an ineligible endpoint must not mask a body hit.
    let eligible = pads
        .chain(ends)
        .chain(vias)
        .filter(|(_, _, contact)| starting || active_net.is_none_or(|active| active.accepts_contact(contact, connectivity)));
    if let Some((_, point, contact)) = eligible.min_by(|a, b| a.0.total_cmp(&b.0)) {
        return SnapResult { point, contact: Some(contact), mid_segment: false };
    }
    let body_match = if starting {
        tracks.rev().find(|track| hit(pointer, camera, rect, track))
    } else if let Some(active_net) = active_net {
        tracks.filter(|track| active_net.matches_track(track.id, connectivity) && hit(pointer, camera, rect, track)).min_by(|a, b| {
            let (_, da) = pcbcraft_engine::board::movement::track_projection(free, a);
            let (_, db) = pcbcraft_engine::board::movement::track_projection(free, b);
            da.total_cmp(&db)
        })
    } else {
        None
    };
    if let Some(track) = body_match {
        let point = if snap_to_grid && track.start.y_nm == track.end.y_nm {
            let lo = track.start.x_nm.min(track.end.x_nm);
            let hi = track.start.x_nm.max(track.end.x_nm);
            let grid_x = camera.snap(pointer, rect).x_nm.clamp(lo, hi);
            let axis_x = if (camera.screen(Point { x_nm: grid_x, y_nm: track.start.y_nm }, rect).x - pointer.x).abs() <= GRID_SNAP_PX {
                grid_x
            } else {
                free.x_nm.clamp(lo, hi)
            };
            Point { x_nm: axis_x, y_nm: track.start.y_nm }
        } else if snap_to_grid && track.start.x_nm == track.end.x_nm {
            let lo = track.start.y_nm.min(track.end.y_nm);
            let hi = track.start.y_nm.max(track.end.y_nm);
            let grid_y = camera.snap(pointer, rect).y_nm.clamp(lo, hi);
            let axis_y = if (camera.screen(Point { x_nm: track.start.x_nm, y_nm: grid_y }, rect).y - pointer.y).abs() <= GRID_SNAP_PX {
                grid_y
            } else {
                free.y_nm.clamp(lo, hi)
            };
            Point { x_nm: track.start.x_nm, y_nm: axis_y }
        } else {
            let (along, _) = pcbcraft_engine::board::movement::track_projection(free, &track);
            let at = |a: i64, b: i64| a + ((b - a) as f64 * along).round() as i64;
            Point { x_nm: at(track.start.x_nm, track.end.x_nm), y_nm: at(track.start.y_nm, track.end.y_nm) }
        };
        return SnapResult { point, contact: Some(RouteContact::Copper(track.id)), mid_segment: true };
    }
    SnapResult { point: grid_target(pointer, camera, rect, snap_to_grid), contact: None, mid_segment: false }
}

/// Where a new route starts when the click misses all copper on the active `layer` but lands on
/// a pad that has copper only on other layers: the pad's contact on that layer, the layer to
/// start on, and the pad contact. A pad counts when the pointer is over its copper on a visible
/// copper layer or within [`SNAP_PX`] of its contact there; the nearest such pad wins.
/// `Ok(None)` when there is no such pad, or its copper is on hidden layers only, so the ordinary
/// free start applies. See [`pad_start_layer`] for a pad with copper on several visible layers.
fn other_layer_pad_start(
    pointer: Pos2,
    camera: &Camera,
    rect: Rect,
    view: BoardView<'_>,
    layer: &str,
    hidden: &BTreeSet<String>,
) -> Result<Option<(String, Point, RouteContact)>, String> {
    let (Some(setup), Ok(active)) = (view.setup(), Uuid::try_parse(layer)) else { return Ok(None) };
    let copper: Vec<_> = setup
        .layers()
        .iter()
        .filter(|record| record.purpose == LayerPurpose::Copper && record.id != active && !hidden.contains(&record.id.to_string()))
        .collect();
    let free = camera.unsnapped(pointer, rect);
    let nearest = view
        .footprints()
        .flat_map(|footprint| footprint.pads.into_iter().map(move |pad| (footprint.id.clone(), pad)))
        .filter(|(_, pad)| pad.contact_on(active).is_none() && pad.copper_land_on(active).is_none())
        .filter_map(|(footprint, pad)| {
            let mut distance = None::<f32>;
            let mut layers = Vec::new();
            for &record in &copper {
                let (Some(land), Some(center)) = (pad.copper_land_on(record.id), pad.contact_on(record.id)) else { continue };
                let corners = land.bounds_points().map(|corner| camera.screen(corner, rect));
                let over = egui::Rect::from_points(&corners).expand(1.).contains(pointer) && land.contains_point(free);
                let near = if over { 0. } else { camera.screen(center, rect).distance(pointer) };
                if over || near <= SNAP_PX {
                    distance = Some(distance.map_or(near, |best| best.min(near)));
                }
                layers.push((record.id.to_string(), record.name.as_str(), center));
            }
            Some((distance?, footprint, pad, layers))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0));
    let Some((_, footprint, pad, layers)) = nearest else { return Ok(None) };
    let active_name = setup.layers().iter().find(|record| record.id == active).map_or(layer, |record| record.name.as_str());
    let Some((start, at)) = pad_start_layer(&layers, active_name)? else { return Ok(None) };
    Ok(Some((start, at, RouteContact::Pad { net: pad.net, membership: pad.net_membership, footprint, number: pad.number })))
}

/// Choose the layer a route starts on from a pad's visible copper `layers` (ID, name, contact),
/// none of which is the active layer `active_name`. One layer is chosen; none gives `Ok(None)`.
/// Several are refused with a notice naming the active layer, since the start layer would be a guess.
fn pad_start_layer(layers: &[(String, &str, Point)], active_name: &str) -> Result<Option<(String, Point)>, String> {
    match layers {
        [] => Ok(None),
        [(id, _, at)] => Ok(Some((id.clone(), *at))),
        several => {
            let names = several.iter().map(|(_, name, _)| *name).collect::<Vec<_>>().join(", ");
            Err(format!("Track start is blocked: this pad has no copper on {active_name}. Make one of its layers ({names}) active to start from it."))
        }
    }
}

/// The target of the next click: [`route_target`], with a free point of a route in progress moved onto
/// a line through a pad when the pointer is within [`SNAP_PX`] of it ([`pad_lines::snap`]). The lines are
/// the horizontal and vertical ones through the pad the route can end on, so the track runs straight into
/// it, and for a pad turned at an angle the ones along and across that pad. Until the first point is
/// placed, a turned pad the route started on gives its own two as well. Also returns the centres of the
/// pads lined up with: two where a line of each crosses there. Held Ctrl, a pane with snapping off and
/// copper under the pointer leave the target as it is.
fn draft_target(
    draft: Option<SnapDraft<'_>>,
    pointer: Pos2,
    camera: &Camera,
    rect: Rect,
    view: BoardView<'_>,
    (layer, snap_to_grid): (&str, bool),
    connectivity: Option<&Connectivity>,
) -> (SnapResult, [Option<Point>; 2]) {
    let mut target = route_target(pointer, camera, rect, view, layer, snap_to_grid, draft.is_none(), draft, connectivity);
    if target.contact.is_some() || !snap_to_grid || !camera.snap_enabled() {
        return (target, [None; 2]);
    }
    let Some(fixed) = draft else { return (target, [None; 2]) };
    let lines = pad_lines::of_route(fixed.draft, pointer, camera, rect, view, layer);
    let Some((aligned, centres)) = pad_lines::snap(pointer, camera, rect, target.point, &lines) else { return (target, [None; 2]) };
    if fixed.draft.points.last() == Some(&aligned) {
        return (target, [None; 2]);
    }
    target.point = aligned;
    (target, centres)
}

/// The KiCad-style two-leg posture from `a` to `b`: one straight run along the major axis and one
/// 45° diagonal, or one horizontal and one vertical run, in either order. Returns the new vertices
/// after `a`, without duplicates.
fn leg(a: Point, b: Point, bend: planning::Bend) -> Vec<Point> {
    let (dx, dy) = (b.x_nm - a.x_nm, b.y_nm - a.y_nm);
    let (adx, ady) = (dx.abs(), dy.abs());
    if a == b {
        return Vec::new();
    }
    if bend.posture.allows(a, b) {
        return vec![b];
    }
    if bend.posture == Posture::Orthogonal {
        let corner = if bend.flipped { Point { x_nm: a.x_nm, y_nm: b.y_nm } } else { Point { x_nm: b.x_nm, y_nm: a.y_nm } };
        return vec![corner, b];
    }
    let diagonal = adx.min(ady);
    let diag = (dx.signum() * diagonal, dy.signum() * diagonal);
    let corner = if bend.flipped { (a.x_nm + diag.0, a.y_nm + diag.1) } else { (b.x_nm - diag.0, b.y_nm - diag.1) };
    vec![Point { x_nm: corner.0, y_nm: corner.1 }, b]
}

/// Extend fixed vertices with a leg, skipping repeated points.
fn extended(points: &[Point], to: Point, bend: planning::Bend) -> Vec<Point> {
    let mut path = points.to_vec();
    if let Some(&last) = points.last() {
        for point in leg(last, to, bend) {
            if path.last() != Some(&point) {
                path.push(point);
            }
        }
    }
    path
}

/// Whether the pointer lies on a track's painted copper, with a minimum pick width for thin tracks.
fn hit(pointer: Pos2, camera: &Camera, rect: Rect, track: &Track) -> bool {
    let (a, b) = (camera.screen(track.start, rect), camera.screen(track.end, rect));
    let delta = b - a;
    let t = if delta.length_sq() > 0. { ((pointer - a).dot(delta) / delta.length_sq()).clamp(0., 1.) } else { 0. };
    pointer.distance(a + t * delta) <= (width_px(camera, rect, track.width_nm) / 2.).max(PICK_PX)
}

/// Whether the pointer lies on a via's pad, with a minimum pick radius for small vias.
fn hit_via(pointer: Pos2, camera: &Camera, rect: Rect, via: &Via) -> bool {
    camera.screen(via.at, rect).distance(pointer) <= (width_px(camera, rect, via.diameter_nm) / 2.).max(PICK_PX)
}

/// Whether the pointer lies on a circular arc's painted copper, measured in board space against
/// the swept centerline with the same minimum pick width as a straight track. Invalid records never hit.
fn hit_arc(pointer: Pos2, camera: &Camera, rect: Rect, arc: &ArcTrack) -> bool {
    let Ok(geometry) = ArcGeometry::from_track(arc) else { return false };
    let at = camera.unsnapped(pointer, rect);
    // Screen points per millimetre; a vanishing scale makes the minimum pick reach the whole view.
    let px_per_mm = f64::from(width_px(camera, rect, 1_000_000)).max(f64::MIN_POSITIVE);
    let reach = geometry.half_width().max(f64::from(PICK_PX) / px_per_mm * 1e6);
    geometry.distance_to_point((at.x_nm as f64, at.y_nm as f64)) <= reach
}

/// The snap points of a circular arc: its two authored ends and its centerline midpoint.
/// An arc whose geometry does not resolve offers only its authored ends.
pub(super) fn arc_snap_points(arc: &ArcTrack) -> impl Iterator<Item = Point> {
    let midpoint = ArcGeometry::from_track(arc).ok().map(|geometry| geometry.midpoint());
    [arc.start, arc.end].into_iter().chain(midpoint)
}

/// Whether a selection box picks a circular arc by its exact copper: `crossing` needs one
/// contact with the box, otherwise the box must contain the whole arc. Never true for an arc
/// whose geometry does not resolve.
pub(super) fn arc_in_box(arc: &ArcTrack, camera: &Camera, rect: Rect, window: Rect, crossing: bool) -> bool {
    let Ok(geometry) = ArcGeometry::from_track(arc) else { return false };
    let [left, top, right, bottom] = geometry.bounds();
    let screen = |x: f64, y: f64| camera.screen(Point { x_nm: x.round() as i64, y_nm: y.round() as i64 }, rect);
    let bounds = Rect::from_two_pos(screen(left, top), screen(right, bottom));
    if !crossing {
        return window.contains_rect(bounds);
    }
    if !window.intersects(bounds) {
        return false;
    }
    let corners = [window.left_top(), window.right_top(), window.right_bottom(), window.left_bottom()].map(|corner| camera.unsnapped(corner, rect));
    // Copper that meets the box either crosses its edge or lies wholly inside it.
    window.contains(camera.screen(arc.start, rect)) || (0..4).any(|i| geometry.touches_segment_radius(corners[i], corners[(i + 1) % 4], 0.))
}

/// The point a canvas Rotate turns selected circular arcs about: the centre of their combined
/// copper bounds, rounded to the nanometre. `None` when no listed arc resolves.
pub(super) fn arc_rotation_anchor<'a>(arcs: impl IntoIterator<Item = &'a ArcTrack>) -> Option<Point> {
    let bounds = arcs
        .into_iter()
        .filter_map(|arc| ArcGeometry::from_track(arc).ok())
        .map(|geometry| geometry.bounds())
        .reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])?;
    Some(Point { x_nm: ((bounds[0] + bounds[2]) / 2.).round() as i64, y_nm: ((bounds[1] + bounds[3]) / 2.).round() as i64 })
}

/// The canvas Rotate/Flip of a copper selection that contains circular arcs. `None` when no arc
/// is selected, leaving the request to the footprint handler. An arcs-only selection rotates by
/// `rotation` degrees counterclockwise (a multiple of 90) about [`arc_rotation_anchor`] through
/// `pcb.transform_arc_tracks`, as one revision-checked edit. Flip, and a selection that also
/// holds straight tracks or vias, or graphics or zones (`others`), are refused with a notice
/// because no engine command turns them together.
pub(super) fn arc_turn(
    view: BoardView<'_>,
    selected: &BTreeSet<Uuid>,
    others: bool,
    rotation: u16,
    flipping: bool,
    source: ViewInput,
) -> Option<Result<Command, &'static str>> {
    let arcs: Vec<_> = view.arc_tracks().iter().filter(|arc| selected.contains(&arc.id)).collect();
    if arcs.is_empty() {
        return None;
    }
    if flipping {
        return Some(Err("Flip moves footprints to the other side; circular tracks can't be flipped yet."));
    }
    if others || arcs.len() != selected.len() {
        return Some(Err("Rotate turns circular tracks only when nothing else is selected: no straight tracks, vias, graphics or zones."));
    }
    let anchor = arc_rotation_anchor(arcs.iter().copied())?;
    let ids: Vec<_> = arcs.iter().map(|arc| arc.id).collect();
    let params = json!({"arcs":ids,"anchor":anchor,"rotation":rotation % 360,"expected_revision":source.revision});
    Some(Ok(Command::new(source, pcbcraft_engine::board::arc::TRANSFORM_ARCS, params)))
}

/// A board length in screen points at this view's zoom.
fn width_px(camera: &Camera, rect: Rect, width_nm: i64) -> f32 {
    (camera.screen(Point { x_nm: width_nm, y_nm: 0 }, rect) - camera.screen(Point { x_nm: 0, y_nm: 0 }, rect)).length()
}

/// Prefer modifiers on the latest primary release to the frame's final key state.
fn primary_release_modifiers(ui: &Ui) -> egui::Modifiers {
    ui.input(|input| {
        input
            .events
            .iter()
            .rev()
            .find_map(|event| match event {
                egui::Event::PointerButton { button: PointerButton::Primary, pressed: false, modifiers, .. } => Some(*modifiers),
                _ => None,
            })
            .unwrap_or(input.modifiers)
    })
}

/// Shift places the next previewed section unless the same click carries a routing modifier
/// that already includes Shift (continue past contact, or remove loops when finishing).
fn places_next_section(modifiers: egui::Modifiers, routing: RoutingPreferences) -> bool {
    modifiers.shift
        && !routing.continue_past_contact_modifier.matches(modifiers)
        && !(routing.modifier_loop_removal && routing.remove_loops_modifier.matches(modifiers))
}

/// Apply loop-removal flags to a `pcb.add_tracks` parameter payload when loop removal is active.
fn apply_loop_params(params: &mut serde_json::Value, remove_loops: bool, remove_vias: bool) {
    if remove_loops {
        params["remove_loops"] = json!(true);
        params["remove_vias"] = json!(remove_vias);
        // A rounded route also rounds the corners where it meets the track it continues.
        if params.get("corner_radius_nm").is_some() {
            params["round_joints"] = json!(true);
        }
    }
}

/// Build the one route transaction for a finished path, with its vias and the current sizes.
/// A path without a single segment produces nothing.
fn add(state: &mut State, draft: Draft, remove_loops: bool, remove_vias: bool, explicit_finish: bool) -> Option<Command> {
    state.planning.cancel();
    if draft.points.len() < 2 {
        return None;
    }
    state.retry_route = Some(draft.clone());
    let layers = segment_layers(&draft.start, &draft.changes, draft.points.len());
    let count = draft.points.len() - 1;
    let widths = draft.segment_widths.as_deref();
    let (straight, rounded) = if state.corner_radius.requested().is_some() {
        let lines = state.rounded(&draft.points, &layers, widths, 100.).lines(0..count).into_iter();
        (0, lines.map(|(first, line)| (layers[first].to_owned(), line, widths.map_or(state.width_nm, |widths| widths[first]))).collect())
    } else {
        (count, Vec::new())
    };
    state.committed = Some(Committed {
        via_diameter_nm: state.via_diameter_nm,
        via_drill_nm: state.via_drill_nm,
        rounded,
        segments: draft
            .points
            .windows(2)
            .zip(&layers)
            .take(straight)
            .enumerate()
            .map(|(i, (pair, layer))| {
                let width = draft.segment_widths.as_ref().map_or(state.width_nm, |widths| widths[i]);
                ((*layer).to_owned(), pair[0], pair[1], width)
            })
            .collect(),
        vias: draft.changes.iter().map(|(at, _)| draft.points[*at]).collect(),
    });
    let mut params = route_params(&draft, (state.width_nm, state.via_diameter_nm, state.via_drill_nm), state.corner_radius.requested());
    apply_loop_params(&mut params, remove_loops, remove_vias);
    Some(draft.route_command(params, explicit_finish))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RouteAction {
    FollowCircle,
    NextSection,
    Finish,
    Back,
    Via,
    Posture,
    Corners,
    /// Step the corner radius up or down.
    Radius(i32),
    Cancel,
    Highlight,
    Walkaround,
    Shove,
    ShoveVias,
    ToggleMerge,
    ToggleRemoveLoops,
    ToggleRemoveLoopsWithVias,
}

/// One canonical payload for ordinary publication and an atomic prefix followed by an arc.
fn route_params(draft: &Draft, sizes: (i64, i64, i64), corner_radius_nm: Option<i64>) -> serde_json::Value {
    let mut params = json!({"layer":draft.start,"width_nm":sizes.0,"points":draft.points,"expected_revision":draft.source.revision});
    if let Some(widths) = &draft.segment_widths {
        params["segment_widths_nm"] = json!(widths);
    }
    if draft.mode != Mode::Walkaround || !draft.replacements.is_empty() || !draft.via_moves.is_empty() {
        params["replacements"] = json!(draft.replacements);
        if !draft.via_moves.is_empty() {
            params["via_moves"] = json!(draft.via_moves);
        }
        params["merge_same_net"] = json!(draft.merge_same_net);
    }
    if !draft.changes.is_empty() {
        params["layer_changes"] = json!(draft.changes.iter().map(|(at, layer)| json!({"at":at,"layer":layer})).collect::<Vec<_>>());
        params["via_diameter_nm"] = json!(sizes.1);
        params["via_drill_nm"] = json!(sizes.2);
    }
    if let Some(radius_nm) = corner_radius_nm {
        params["corner_radius_nm"] = json!(radius_nm);
    }
    params
}

/// Present the route's existing commands. Escape cancels the same step as the canvas shortcut.
/// Show the live routing options and return the requested placement action, if any.
fn route_menu(ui: &mut Ui, state: &mut State, via: bool, routing: RoutingPreferences, per_net_remove_loops: bool) -> Option<RouteAction> {
    let draft = state.draft.as_ref();
    let (mode, merge_same_net) = (state.mode, state.merge_same_net);
    let (can_change_mode, can_change_policy) = (state.can_change_mode(), state.can_change_policy());
    let (corners, corners_key, radius_keys) = (state.corners, state.corners_key.as_str(), &state.radius_keys);
    let next_section_hovered = &mut state.next_section_menu_hovered;
    let keys = egui::Modifiers { ctrl: ui.input(|input| input.modifiers.ctrl), ..egui::Modifiers::NONE };
    if ui.input_mut(|input| input.consume_key(keys, egui::Key::Escape)) {
        ui.close();
        return Some(RouteAction::Cancel);
    }
    let next_section =
        MenuItem::new("Place next section").tool_icon(ToolIcon::Track).shortcut("Shift+Click").enabled(draft.is_some()).show_response(ui);
    *next_section_hovered = draft.is_some() && next_section.hovered();
    if next_section.clicked() {
        return Some(RouteAction::NextSection);
    }
    if MenuItem::new("Follow circle").tool_icon(ToolIcon::Track).show(ui) {
        return Some(RouteAction::FollowCircle);
    }
    if MenuItem::new("Finish track").tool_icon(ToolIcon::Track).enabled(draft.is_some()).show(ui) {
        return Some(RouteAction::Finish);
    }
    if MenuItem::new("Remove last vertex").icon(MenuIcon::Undo).shortcut("Backspace").enabled(draft.is_some()).show(ui) {
        return Some(RouteAction::Back);
    }
    if MenuItem::new("Place through via").tool_icon(ToolIcon::Via).shortcut("V").enabled(draft.is_some() && via).show(ui) {
        return Some(RouteAction::Via);
    }
    if MenuItem::new("Flip track posture").tool_icon(ToolIcon::Track).shortcut("/").show(ui) {
        return Some(RouteAction::Posture);
    }
    if MenuItem::new("90° corners").toggle(corners == Posture::Orthogonal).shortcut(corners_key).show(ui) {
        return Some(RouteAction::Corners);
    }
    for (label, shortcut, steps) in [("Larger corner radius", &radius_keys[0], 1), ("Smaller corner radius", &radius_keys[1], -1)] {
        if MenuItem::new(label).shortcut(shortcut).show(ui) {
            return Some(RouteAction::Radius(steps));
        }
    }
    menu::separator(ui);
    if MenuItem::new("Highlight collisions").choice(mode == Mode::Highlight).enabled(can_change_mode).show(ui) {
        return Some(RouteAction::Highlight);
    }
    if MenuItem::new("Walk around obstacles").choice(mode == Mode::Walkaround).enabled(can_change_mode).show(ui) {
        return Some(RouteAction::Walkaround);
    }
    if MenuItem::new("Shove tracks").choice(mode == Mode::Shove).enabled(can_change_mode).show(ui) {
        return Some(RouteAction::Shove);
    }
    if MenuItem::new("Shove tracks and vias").choice(mode == Mode::ShoveVias).enabled(can_change_mode).show(ui) {
        return Some(RouteAction::ShoveVias);
    }
    if mode.shoves() && MenuItem::new("Merge same-net copper").toggle(merge_same_net).enabled(can_change_policy).show(ui) {
        return Some(RouteAction::ToggleMerge);
    }
    menu::separator(ui);
    if MenuItem::new("Auto-clean up tracks").toggle(routing.auto_remove_loops).shortcut(&state.loop_toggle_key).show(ui) {
        return Some(RouteAction::ToggleRemoveLoops);
    }
    if MenuItem::new("Remove loops with vias")
        .toggle(routing.remove_loops_with_vias)
        .enabled(routing.via_loop_removal_applicable(per_net_remove_loops))
        .show(ui)
    {
        return Some(RouteAction::ToggleRemoveLoopsWithVias);
    }
    menu::separator(ui);
    MenuItem::new("Cancel").icon(MenuIcon::Close).shortcut("Esc").show(ui).then_some(RouteAction::Cancel)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ShapeAction {
    ToggleAutoCleanup,
    ToggleRemoveLoopsWithVias,
    Cancel,
}

/// Right-click menu while shaping an existing track, letting the user toggle Auto-clean up tracks
/// or Remove loops with vias without leaving the active drag.
fn shape_menu(ui: &mut Ui, routing: RoutingPreferences, loop_toggle_key: &str, per_net_remove_loops: bool) -> Option<ShapeAction> {
    let keys = egui::Modifiers { ctrl: ui.input(|input| input.modifiers.ctrl), ..egui::Modifiers::NONE };
    if ui.input_mut(|input| input.consume_key(keys, egui::Key::Escape)) {
        ui.close();
        return Some(ShapeAction::Cancel);
    }
    if MenuItem::new("Auto-clean up tracks").toggle(routing.auto_remove_loops).shortcut(loop_toggle_key).show(ui) {
        return Some(ShapeAction::ToggleAutoCleanup);
    }
    if MenuItem::new("Remove loops with vias")
        .toggle(routing.remove_loops_with_vias)
        .enabled(routing.via_loop_removal_applicable(per_net_remove_loops))
        .show(ui)
    {
        return Some(ShapeAction::ToggleRemoveLoopsWithVias);
    }
    menu::separator(ui);
    MenuItem::new("Cancel").icon(MenuIcon::Close).shortcut("Esc").show(ui).then_some(ShapeAction::Cancel)
}

/// Where the routing popup opened, in the same screen coordinates as the canvas response.
fn menu_anchor(response: &Response) -> Option<Pos2> {
    let pointer = egui::Popup::position_of_id(&response.ctx, egui::Popup::default_response_id(response))?;
    Some(response.ctx.layer_transform_from_global(response.layer_id).map_or(pointer, |transform| transform * pointer))
}

/// Route on the active copper layer, or select tracks and vias when no tool owns input. A click
/// starts a route on the copper under the pointer or at a free point. The tool's own key
/// ([`State::start_at_pointer`]) makes that first pick too, but only on copper: over a free point
/// the tool just stays armed. While the
/// pair or track group tool is armed it owns input (see [`pair::interact`] and [`bundle::interact`]). V drops a
/// via at the pointer and continues on the paired layer, reported through `switch_layer`.
/// Release over chrome, stale input, disabled input or a hidden/changed layer never
/// commits an unfinished route. Key requests (Delete, Enter, Backspace, `/`, V) are consumed every
/// frame and ignored while input is disabled. `over_pad` gives actual pad copper priority for picks.
/// Selection and connected copper selection honor `kinds`; routing uses the full board geometry.
/// The route popup owns input through dismissal and uses its opening point for via placement.
/// While Route › Pair is armed it owns all of this input instead: clicks pick the pair, fix its
/// vertices and finish on its pads, and V places a via for each track there and continues the pair
/// on the paired layer. See [`pair::interact`].
/// Circular arcs are selected like tracks. Straight tracks and vias keep their ordinary commands
/// beside arcs; a selection holding an arc is deleted with the mixed `pcb.delete_items` and moved
/// rigidly with `pcb.move_items`. Drag Track (D) reshapes straight tracks only.
#[allow(clippy::too_many_arguments)]
pub(super) fn interact(
    ui: &mut Ui,
    response: &Response,
    camera: &Camera,
    view: BoardView<'_>,
    state: &mut State,
    active: Option<&str>,
    hidden: &BTreeSet<String>,
    source: Option<ViewInput>,
    enabled: bool,
    popup_suspended: bool,
    over_pad: bool,
    kinds: Kinds,
    routing: RoutingPreferences,
    appearance: &Appearance,
    connectivity: Option<&Connectivity>,
) -> Interaction {
    state.sync_rules(view);
    state.sync_snap_source(source);
    if state.pair.tool {
        let keys = state.take_key_requests();
        let result = pair::interact(ui, response, camera, view, state, active, hidden, source, (enabled, popup_suspended), keys);
        if let Some(error) = &result.error {
            state.pair.notice = Some(error.clone());
        }
        return result;
    }
    if state.tune.tool {
        // The tune tool takes no routing keys; G and Escape reach it from the host.
        state.take_key_requests();
        return tune::interact(ui, response, view, state, active, hidden, source, (enabled, popup_suspended));
    }
    if state.bundle.tool {
        let keys = state.take_key_requests();
        let mut result = bundle::interact(ui, response, camera, view, state, active, hidden, source, (enabled, popup_suspended), keys);
        if let Some(error) = &result.error {
            state.bundle.notice = Some(error.clone());
        } else if result.advanced {
            result.clears_notice = state.bundle.notice.take();
        }
        return result;
    }
    if let Some(draft) = &mut state.draft
        && Some(draft.source) == source
    {
        draft.refresh_net(connectivity);
    }
    let per_net_remove_loops = appearance.has_remove_loops_override(view.target);
    match state.auto_circle(
        ui,
        response,
        camera,
        radius::Input { view, active, hidden, source, enabled, popup_suspended, connectivity, per_net_remove_loops },
        routing,
    ) {
        Ok(true) => {
            state.take_key_requests();
            return Interaction { consumed: true, ..Default::default() };
        }
        Err(error) => {
            state.take_key_requests();
            return Interaction { consumed: true, error: Some(error), ..Default::default() };
        }
        Ok(false) => {}
    }
    if state.radius.active {
        if !state.planning.committing()
            && let Some(draft) = &mut state.draft
        {
            // A guide approach has no destination net of its own.
            draft.stage_policy(view.target, appearance, routing);
        }
        // Unsupported shortcuts belong to this frame, never to a later tool or selection.
        state.take_key_requests();
        return radius::interact(
            ui,
            response,
            camera,
            state,
            radius::Input { view, active, hidden, source, enabled, popup_suspended, connectivity, per_net_remove_loops },
            routing,
        );
    }
    let mut out = Interaction::default();
    if !state.preparation.committing() {
        state.committed = None;
    }
    let rect = response.rect;
    let tracks = view.tracks();
    let vias = view.vias();
    let arcs = view.arc_tracks();
    let vias_visible =
        kinds.vias && view.layers().iter().any(|layer| layer.purpose == LayerPurpose::Copper && !hidden.contains(&layer.id.to_string()));
    let selectable = |id: &Uuid| {
        selected_copper_is_selectable(
            id,
            tracks,
            kinds.tracks,
            |track| track.id,
            |track| kinds.track(track) && !hidden.contains(&track.layer.to_string()),
        ) || selected_copper_is_selectable(id, vias, vias_visible, |via| via.id, |via| kinds.via(via))
            || selected_copper_is_selectable(id, arcs, kinds.tracks, |arc| arc.id, |arc| !hidden.contains(&arc.layer.to_string()))
    };
    state.selected.retain(selectable);
    // The straight-track commands refuse arc IDs, so a selection holding one uses the mixed board
    // commands. Picks below can change the selection, so this is asked again at each use.
    let holds_arc = |selected: &BTreeSet<Uuid>| arcs.iter().any(|arc| selected.contains(&arc.id));
    let stale_route = state.draft.as_ref().is_some_and(|draft| Some(draft.source) != source || Some(draft.layer.as_str()) != active);
    let route_available = !state.tool || can_route(view, active, hidden);
    if state.tool && (!enabled || source.is_none() || stale_route || !route_available) && response.context_menu_opened() {
        egui::Popup::close_id(ui.ctx(), egui::Popup::default_response_id(response));
    }
    if !enabled || stale_route {
        state.planning.cancel();
        if !state.preparation.is_last_route_commit(source) {
            state.preparation.cancel();
        }
        state.planning.clear_contacts();
        state.next_section_hovered = false;
        state.next_section_menu_hovered = false;
        state.draft = None;
        state.retry_route = None;
    }
    if !route_available {
        state.cancel();
    }
    // Key requests apply to this frame only. Taking them before the disabled-input return keeps
    // a Delete pressed while another gesture owned input from deleting on a later frame.
    let KeyRequests {
        delete,
        posture,
        corners,
        backspace,
        finish,
        finish_remove_loops_modifier,
        next_section,
        via,
        via_side,
        move_copper,
        select_connected,
        drag_segment,
        start,
    } = state.take_key_requests();
    if state.preparation.committing() || state.planning.committing() {
        let modifiers = primary_release_modifiers(ui);
        if finish || (response.double_clicked() && !places_next_section(modifiers, routing)) {
            let held = if finish { finish_remove_loops_modifier } else { routing.remove_loops_modifier.matches(modifiers) };
            if let Some(draft) = &state.draft {
                state.planning.finish_pending_vertex(draft.finish_policy(view.target, appearance, routing, held));
            }
        }
        if crate::board_canvas::secondary_pressed_here(response) {
            state.escape();
        }
        out.consumed = true;
        return out;
    }
    state.committed_move = None;
    state.committed_paths.clear();
    if state.segment.as_ref().is_some_and(|segment| {
        !enabled || Some(segment.source) != source || segment.layer.as_deref() != active || active.is_some_and(|layer| hidden.contains(layer))
    }) {
        state.segment = None;
        state.preparation.cancel();
    }
    if !enabled || state.moving.as_ref().is_some_and(|moving| Some(moving.source) != source) {
        state.moving = None;
    }
    let Some(source) = source.filter(|_| enabled) else { return out };
    if !state.tool && state.segment.is_none() && state.busy() && crate::board_canvas::secondary_pressed_here(response) {
        state.preparation.cancel();
        if state.moving.take().is_none() {
            state.via_tool = false;
        }
        out.consumed = true;
        return out;
    }
    if delete && holds_arc(&state.selected) {
        // `pcb.delete_tracks` covers straight tracks and vias only; the mixed delete also removes arcs.
        let items = copper_items(&state.selected, vias, arcs);
        out.command =
            Some(Command::new(source, pcbcraft_engine::board::clipboard::DELETE, json!({"items":items,"expected_revision":source.revision})));
        state.selected.clear();
        out.consumed = true;
        return out;
    }
    if delete && !state.selected.is_empty() {
        let (gone_vias, gone_tracks): (Vec<Uuid>, Vec<Uuid>) = state.selected.iter().partition(|id| vias.iter().any(|via| via.id == **id));
        let mut params = json!({"expected_revision":source.revision});
        if !gone_tracks.is_empty() {
            params["tracks"] = json!(gone_tracks);
        }
        if !gone_vias.is_empty() {
            params["vias"] = json!(gone_vias);
        }
        out.command = Some(Command::new(source, pcbcraft_engine::DELETE_TRACKS, params));
        state.selected.clear();
        out.consumed = true;
        return out;
    }
    let pointer = ui.input(|input| input.pointer.hover_pos()).filter(|point| rect.contains(*point));
    if state.via_tool {
        out.consumed = true;
        if !can_place_via(view) {
            state.cancel();
            return out;
        }
        if response.clicked()
            && let Some(pointer) = pointer
        {
            let at = copper_target(pointer, camera, rect, view);
            if let Err(error) = state.contact_defaults(view, at, None, true) {
                out.error = Some(error.to_string());
                return out;
            }
            state.committed = Some(Committed {
                via_diameter_nm: state.via_diameter_nm,
                via_drill_nm: state.via_drill_nm,
                segments: Vec::new(),
                rounded: Vec::new(),
                vias: vec![at],
            });
            state.via_canvas = Some(rect);
            // Leave defaults to the engine, which can discover a zone net during placement.
            let mut params = json!({"at":at,"expected_revision":source.revision});
            if let Some(diameter) = state.via_diameter_override {
                params["via_diameter_nm"] = json!(diameter);
            }
            if let Some(drill) = state.via_drill_override {
                params["via_drill_nm"] = json!(drill);
            }
            if let Some(target) = &state.via_target {
                params["target"] = json!(target);
            }
            out.command = Some(Command::new(source, pcbcraft_engine::ADD_VIA, params));
        }
        return out;
    }
    if state.tool {
        out.consumed = true;
        let Some(layer) = active else { return out };
        let menu_open = response.context_menu_opened();
        let anchor = menu_anchor(response);
        state.next_section_menu_hovered = false;
        let action = menu::named_context(response, format!("canvas_menu:{}:route", source.view().0), |ui| {
            route_menu(ui, state, paired_layer(view, layer, hidden).is_some(), routing, per_net_remove_loops)
        })
        .and_then(|menu| menu.inner);
        if let Some(mode) = match action {
            Some(RouteAction::Highlight) => Some(Mode::Highlight),
            Some(RouteAction::Walkaround) => Some(Mode::Walkaround),
            Some(RouteAction::Shove) => Some(Mode::Shove),
            Some(RouteAction::ShoveVias) => Some(Mode::ShoveVias),
            _ => None,
        } {
            state.select_mode(mode);
            return out;
        }
        if action == Some(RouteAction::FollowCircle) {
            state.follow_circle();
            return out;
        }
        if let Some(RouteAction::Radius(steps)) = action {
            state.corner_radius.steps += steps;
            ui.ctx().request_repaint();
            return out;
        }
        if action == Some(RouteAction::ToggleMerge) {
            state.select_same_net_merge(!state.merge_same_net);
            return out;
        }
        if action == Some(RouteAction::ToggleRemoveLoops) {
            out.toggle_auto_remove_loops = true;
            state.invalidate_preview_preparation();
            return out;
        }
        if action == Some(RouteAction::ToggleRemoveLoopsWithVias) {
            out.toggle_remove_loops_with_vias = true;
            state.invalidate_preview_preparation();
            return out;
        }
        if action == Some(RouteAction::Cancel) {
            state.escape();
            return out;
        }
        if action.is_none() && (menu_open || response.secondary_clicked()) {
            return out;
        }
        // Routing owns this gesture, so a release that exceeded the generic click tolerance
        // still fixes a vertex. Other canvas tools retain their ordinary drag behavior.
        let clicked = response.clicked() || response.drag_stopped_by(PointerButton::Primary);
        let key_start = start.filter(|_| !clicked && action.is_none() && state.draft.is_none()).map(|aimed| rect.center() + aimed);
        let place = clicked || key_start.is_some();
        let released = ((clicked && action.is_none()) || action == Some(RouteAction::Finish))
            .then(|| {
                ui.input(|input| {
                    input.events.iter().rev().find_map(|event| match event {
                        egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, modifiers } => Some((*pos, *modifiers)),
                        _ => None,
                    })
                })
            })
            .flatten();
        let pointer = if matches!(action, Some(RouteAction::Via | RouteAction::Finish | RouteAction::NextSection)) {
            anchor
        } else if clicked {
            released.map(|(pos, _)| pos).or_else(|| response.interact_pointer_pos())
        } else {
            response.hover_pos()
        };
        let pointer = key_start.or_else(|| pointer.filter(|point| rect.contains(*point)));
        let click_modifiers = released.map_or_else(|| ui.input(|input| input.modifiers), |(_, modifiers)| modifiers);
        let snap_to_grid = !click_modifiers.ctrl;
        let shift_place = places_next_section(click_modifiers, routing);
        if posture || action == Some(RouteAction::Posture) {
            state.diagonal_first = !state.diagonal_first;
        }
        if corners || action == Some(RouteAction::Corners) {
            let label = if state.switch_corners() == Posture::Orthogonal { "90° corners" } else { "45° corners" };
            state.note.show(label, ui.ctx());
        }
        if (backspace || action == Some(RouteAction::Back))
            && let Some(draft) = &mut state.draft
        {
            state.planning.cancel();
            state.preparation.cancel();
            state.planning.clear_contacts(); // Rollback can restore a displaced endpoint without a revision change.
            // Undo the most recent step: a via at the last vertex first, then the vertex itself.
            if draft.changes.last().is_some_and(|(at, _)| *at + 1 == draft.points.len()) {
                draft.changes.pop();
                draft.via_steps.pop();
                draft.layer = draft.changes.last().map_or_else(|| draft.start.clone(), |(_, layer)| layer.clone());
                out.switch_layer = Some(draft.layer.clone());
            } else {
                draft.back_vertex();
                if draft.points.is_empty() {
                    state.draft = None;
                }
            }
            if let Some(draft) = &mut state.draft {
                draft.rollback_displacements((state.width_nm, state.via_diameter_nm, state.via_drill_nm));
            }
        }
        if (next_section || action == Some(RouteAction::NextSection)) && state.draft.is_some() {
            let sizes = (state.width_nm, state.via_diameter_nm, state.via_drill_nm);
            if let Some(pointer) = pointer {
                let (candidate, _) = draft_target(state.snap_draft(), pointer, camera, rect, view, (layer, snap_to_grid), connectivity);
                let snapped = state.snap_route_target(candidate, pointer, camera, rect, layer, connectivity);
                let (at, contacted) = (snapped.point, snapped.contact.is_some());
                state.preview_target = Some((at, contacted));
                state.planning.last_preview = Some((at, contacted));
                let bend = state.bend();
                if let Some(draft) = &mut state.draft {
                    state.last_preview_net = RouteNet::from_contact(snapped.contact.as_ref(), connectivity);
                    draft.stage_contact(at, contacted.then(|| state.last_preview_net.clone()), view.target, appearance, routing);
                    state.planning.request(
                        draft,
                        view.target,
                        at,
                        bend,
                        sizes,
                        Some(planning::Action::NextSection { finish_if_single: contacted && routing.auto_finish_on_contact }),
                    );
                    if finish {
                        state.planning.finish_pending_vertex(draft.finish_policy(view.target, appearance, routing, finish_remove_loops_modifier));
                    }
                }
            } else if let Some(draft) = &state.draft {
                let last_preview = state.planning.last_preview.map(|(at, contacted)| (at, contacted && routing.auto_finish_on_contact));
                if state.planning.request_next_section_on_current(draft, sizes, state.bend(), last_preview) {
                    if let Some(draft) = &mut state.draft {
                        let (at, contacted) = state.planning.last_preview.unwrap_or((draft.points[0], false));
                        draft.stage_contact(at, contacted.then(|| state.last_preview_net.clone()), view.target, appearance, routing);
                        if finish {
                            state.planning.finish_pending_vertex(draft.finish_policy(view.target, appearance, routing, finish_remove_loops_modifier));
                        }
                    }
                } else {
                    out.error = Some("No previewed section to place.".into());
                }
            }
            return out;
        }
        if (via || via_side.is_some() || action == Some(RouteAction::Via))
            && let Some(pointer) = pointer
            && let Some(draft) = &state.draft
            && let Some(next) = via_side.map_or_else(|| paired_layer(view, &draft.layer, hidden), |side| side_layer(view, side, hidden))
            && next != draft.layer
        {
            let layer = draft.layer.clone();
            let (candidate, _) = draft_target(state.snap_draft(), pointer, camera, rect, view, (&layer, snap_to_grid), connectivity);
            let snapped = state.snap_route_target(candidate, pointer, camera, rect, &layer, connectivity);
            let at = snapped.point;
            state.preview_target = Some((at, snapped.contact.is_some()));
            let bend = state.bend();
            let Some(draft) = &mut state.draft else { return out };
            let net = snapped.contact.as_ref().map(|c| RouteNet::from_contact(Some(c), connectivity));
            draft.stage_contact(at, net, view.target, appearance, routing);
            if let Some(policy) = &draft.via_rules {
                match policy.via_sizes(state.via_diameter_override, state.via_drill_override) {
                    Ok((diameter, drill)) => {
                        state.via_diameter_nm = diameter;
                        state.via_drill_nm = drill;
                    }
                    Err(error) => {
                        out.error = Some(error.to_string());
                        return out;
                    }
                }
            }
            state.planning.request(
                draft,
                view.target,
                at,
                bend,
                (state.width_nm, state.via_diameter_nm, state.via_drill_nm),
                Some(planning::Action::Via(next)),
            );
            return out;
        }

        if action == Some(RouteAction::Finish)
            && let Some(pointer) = pointer
            && state.draft.is_some()
        {
            // The menu was opened on the canvas preview. Use the same target and
            // validation as a finishing click before adopting any displacements.
            let (candidate, _) = draft_target(state.snap_draft(), pointer, camera, rect, view, (layer, snap_to_grid), connectivity);
            let snapped = state.snap_route_target(candidate, pointer, camera, rect, layer, connectivity);
            let at = snapped.point;
            let remove_loops_modifier = routing.modifier_loop_removal && routing.remove_loops_modifier.matches(click_modifiers);
            let bend = state.bend();
            if let Some(draft) = &mut state.draft
                && draft.points.last() != Some(&at)
            {
                let net = snapped.contact.as_ref().map(|c| RouteNet::from_contact(Some(c), connectivity));
                draft.stage_contact(at, net, view.target, appearance, routing);
                state.planning.request(
                    draft,
                    view.target,
                    at,
                    bend,
                    (state.width_nm, state.via_diameter_nm, state.via_drill_nm),
                    Some(planning::Action::Vertex { finish: true, remove_loops_modifier }),
                );
                state.planning.mark_finishing_click();
                return out;
            }
        }

        if finish || action == Some(RouteAction::Finish) {
            if let Some(mut draft) = state.draft.take() {
                let sizes = (state.width_nm, state.via_diameter_nm, state.via_drill_nm);
                draft.rollback_displacements(sizes);
                let held = if finish { finish_remove_loops_modifier } else { routing.remove_loops_modifier.matches(click_modifiers) };
                let remove_loops_modifier = routing.modifier_loop_removal && held;
                if draft.shove_prefix_dirty.is_some()
                    && let Some(&head) = draft.points.last()
                {
                    draft.stage_policy(view.target, appearance, routing);
                    state.planning.request(
                        &draft,
                        view.target,
                        head,
                        state.bend(),
                        sizes,
                        Some(planning::Action::Vertex { finish: true, remove_loops_modifier }),
                    );
                    state.draft = Some(draft);
                } else {
                    let net_override = draft.route_net.net_id.map_or(NetLoopOverride::Default, |net| appearance.net_loop_override(view.target, net));
                    let (remove_loops, remove_vias) = effective_loop_removal(routing, net_override, remove_loops_modifier);
                    out.command = add(state, draft, remove_loops, remove_vias, remove_loops_modifier);
                }
            }
            return out;
        }
        let Some(pointer) = pointer else { return out };
        if action.is_some() || !place {
            return out;
        }
        let (candidate, _) = draft_target(state.snap_draft(), pointer, camera, rect, view, (layer, snap_to_grid), connectivity);
        let snapped = state.snap_route_target(candidate, pointer, camera, rect, layer, connectivity);
        let (at, contact) = (snapped.point, snapped.contact);
        match state.draft.take() {
            None => {
                // A click on a pad with copper only on another layer starts there and makes
                // that layer active, the way a via does mid-route.
                let pad_start = if contact.is_none() { other_layer_pad_start(pointer, camera, rect, view, layer, hidden) } else { Ok(None) };
                // Unlike a click, the tool's key never starts at a free point.
                if key_start.is_some() && contact.is_none() && matches!(pad_start, Ok(None)) {
                    return out;
                }
                let started = pad_start.and_then(|switched| {
                    let switch = switched.as_ref().map(|(start, ..)| start.clone());
                    let (start, at, contact) = switched.map_or_else(|| (layer.to_owned(), at, contact), |(start, at, pad)| (start, at, Some(pad)));
                    state.new_draft(view, source, &start, at, contact, connectivity).map(|draft| (draft, switch))
                });
                match started {
                    Ok((draft, switch)) => {
                        out.switch_layer = switch;
                        state.draft = Some(draft);
                    }
                    Err(error) => out.error = Some(error),
                }
            }
            // A click on the point where the route just started adds nothing, such as one made out of
            // habit after the key already started it.
            Some(draft) if draft.points == [at] && !shift_place && !response.double_clicked() => state.draft = Some(draft),
            Some(mut draft) => {
                let net = contact.as_ref().map(|c| RouteNet::from_contact(Some(c), connectivity));
                draft.stage_contact(at, net.clone(), view.target, appearance, routing);
                if shift_place {
                    state.last_preview_net = net.unwrap_or_default();
                    state.preview_target = Some((at, contact.is_some()));
                    state.planning.last_preview = Some((at, contact.is_some()));
                    state.planning.request(
                        &draft,
                        view.target,
                        at,
                        state.bend(),
                        (state.width_nm, state.via_diameter_nm, state.via_drill_nm),
                        Some(planning::Action::NextSection { finish_if_single: contact.is_some() && routing.auto_finish_on_contact }),
                    );
                } else {
                    let continue_past_contact = routing.continue_past_contact_modifier.matches(click_modifiers);
                    let remove_loops_modifier = routing.modifier_loop_removal && routing.remove_loops_modifier.matches(click_modifiers);
                    let auto_finish = contact.is_some() && routing.auto_finish_on_contact && !continue_past_contact;
                    let finish_route = auto_finish || response.double_clicked();
                    if contact.is_some() && click_modifiers.alt && (continue_past_contact || remove_loops_modifier) {
                        state.auto_follow_suppressed = true;
                    }
                    state.planning.request(
                        &draft,
                        view.target,
                        at,
                        state.bend(),
                        (state.width_nm, state.via_diameter_nm, state.via_drill_nm),
                        Some(planning::Action::Vertex { finish: finish_route, remove_loops_modifier: finish_route && remove_loops_modifier }),
                    );
                    if response.double_clicked() {
                        state.planning.mark_finishing_click();
                    }
                }
                state.draft = Some(draft);
            }
        }
        return out;
    }
    if select_connected {
        let seeds = pointer
            .filter(|_| !over_pad)
            .and_then(|pointer| copper_at(pointer, camera, rect, view, hidden, kinds, active))
            .map_or_else(|| state.selected.clone(), |id| BTreeSet::from([id]));
        if !seeds.is_empty() {
            match connected(view, &seeds) {
                Ok(selected) => state.selected = selected,
                Err(error) => {
                    out.error = Some(error);
                    return out;
                }
            }
            state.selected.retain(selectable);
            out.consumed = true;
            return out;
        }
    }
    let held_pick = if state.moving.is_none() && state.segment.is_none() && response.drag_started_by(PointerButton::Primary) && !over_pad {
        ui.input(|input| input.pointer.press_origin())
            .and_then(|origin| copper_at(origin, camera, rect, view, hidden, kinds, active).map(|id| (origin, id)))
    } else {
        None
    };
    let track_pick = if drag_segment && state.moving.is_none() && state.segment.is_none() {
        pointer
            .filter(|_| !over_pad)
            .and_then(|pointer| copper_at(pointer, camera, rect, view, hidden, Kinds { vias: false, ..kinds }, active).map(|id| (pointer, id)))
    } else {
        held_pick.filter(|(_, id)| tracks.binary_search_by_key(id, |track| track.id).is_ok())
    };
    if drag_segment && track_pick.is_some_and(|(_, id)| arcs.iter().any(|arc| arc.id == id)) {
        out.error = Some(crate::board_canvas::ARC_DRAG_NOTICE.into());
        out.consumed = true;
        return out;
    }
    if let Some((origin, track)) = track_pick {
        let grouped = state.selected.len() > 1 && state.selected.contains(&track);
        let selected_tracks = grouped && state.selected.iter().all(|id| tracks.binary_search_by_key(id, |t| t.id).is_ok());
        let connected_group = selected_tracks
            && connected(view, &BTreeSet::from([track])).is_ok_and(|island| state.selected.is_subset(&island))
            && tracks.iter().filter(|t| state.selected.contains(&t.id)).map(|t| t.layer).collect::<BTreeSet<_>>().len() == 1;
        if connected_group || !grouped || drag_segment {
            if !connected_group {
                state.selected = BTreeSet::from([track]);
            }
            let geometry = match pcbcraft_engine::board::movement::TrackDrag::capture(view, &state.selected, track) {
                Ok(geometry) => geometry,
                Err(error) => {
                    out.error = Some(error.to_string());
                    out.consumed = true;
                    return out;
                }
            };
            let slide = state.drag_policy == DragPolicy::Stop
                || matches!(state.drag_policy, DragPolicy::Route(Mode::Shove | Mode::ShoveVias)) && geometry.has_sliding_corners();
            state.segment = Some(SegmentDrag {
                source,
                layer: active.map(str::to_owned),
                net_id: connectivity.and_then(|conn| conn.copper_net(&track)),
                geometry: Arc::new(geometry),
                mode: state.drag_policy.router(),
                free: state.drag_policy == DragPolicy::Free,
                slide,
                held: !drag_segment,
                placing: false,
                drop_cleanup: (false, true),
                last_clear: (0, 0),
                boundary: None,
                drop: None,
                stop: (state.drag_policy == DragPolicy::Stop).then(ClearanceStop::default),
                preview: DragPreview::default(),
                pickup: camera.unsnapped(origin, rect),
                path_error: None,
                anchor: grid_target(origin, camera, rect, !slide && state.drag_policy != DragPolicy::Free),
                offset: (0, 0),
                paths: Vec::new(),
            });
        }
    }
    if state.segment.is_some() {
        let menu_open = response.context_menu_opened();
        let shape_action = menu::named_context(response, format!("canvas_menu:{}:shape", source.view().0), |ui| {
            shape_menu(ui, routing, &state.loop_toggle_key, per_net_remove_loops)
        })
        .and_then(|menu| menu.inner);
        if let Some(shape_action) = shape_action {
            out.consumed = true;
            match shape_action {
                ShapeAction::ToggleAutoCleanup => {
                    out.toggle_auto_remove_loops = true;
                    state.invalidate_preview_preparation();
                }
                ShapeAction::ToggleRemoveLoopsWithVias => {
                    out.toggle_remove_loops_with_vias = true;
                    state.invalidate_preview_preparation();
                }
                ShapeAction::Cancel => {
                    state.escape();
                }
            }
            return out;
        }
        if menu_open {
            if let Some(segment) = &mut state.segment {
                segment.held = false;
            }
            out.consumed = true;
            return out;
        }
    }
    if let Some(segment) = &mut state.segment {
        out.consumed = true;
        // A D placement can cross the toolkit's drag threshold between press and
        // release. It still belongs to this canvas and uses the released coordinate.
        let primary = PointerButton::Primary;
        let placed_by_mouse = response.clicked_by(primary) || response.drag_stopped_by(primary);
        let release = if segment.held || placed_by_mouse { pointer_release_with_modifiers(response, primary) } else { None };
        let click_modifiers = release.map_or_else(|| ui.input(|i| i.modifiers), |(_, modifiers)| modifiers);
        let target = release.or_else(|| pointer.map(|position| (position, ui.input(|i| i.modifiers))));
        let offset = target.filter(|_| !segment.placing).map_or_else(
            || segment.stop.as_ref().map_or(segment.offset, |stop| stop.target),
            |(pointer, modifiers)| {
                let snap = !segment.free && !segment.slide && !modifiers.ctrl;
                let at = grid_target(pointer, camera, rect, snap);
                let anchor = if snap { segment.anchor } else { segment.pickup };
                (at.x_nm - anchor.x_nm, at.y_nm - anchor.y_nm)
            },
        );
        let released = release.is_some();
        let lost_pointer = segment.held && !released && !ui.input(|input| input.pointer.primary_down());
        let release_over_canvas = release.is_some_and(|(position, _)| pointer_over_canvas(response, position));
        if lost_pointer || released && !release_over_canvas {
            state.segment = None;
            state.preparation.cancel();
            return out;
        }
        let drop_requested = !segment.placing && (released || !segment.held && response.clicked_by(primary));
        if !segment.placing {
            let held = routing.remove_loops_modifier.matches(click_modifiers);
            let net_override = segment.net_id.map_or(NetLoopOverride::Default, |net| appearance.net_loop_override(view.target, net));
            segment.drop_cleanup = effective_loop_removal(routing, net_override, held);
        }
        let (remove_loops, remove_vias) = segment.drop_cleanup;
        let sizes = (state.width_nm, state.via_diameter_nm, state.via_drill_nm);
        if segment.stop.is_some() {
            match segment.update_stop(&mut state.preparation, view.target, sizes, offset, drop_requested, (remove_loops, remove_vias)) {
                Ok(false) => {}
                Ok(true) if state.preparation.committing() => {
                    state.committed_paths = segment.stop.take().map_or_else(Vec::new, |stop| stop.paths);
                    state.segment = None;
                }
                result => {
                    out.error = result.err();
                    state.segment = None;
                    state.preparation.cancel();
                }
            }
            return out;
        }
        let shove = segment.shoving();
        // A latched drop keeps its offset even when a ribbon size or loop-toggle change
        // invalidates the request. Reprepare that offset just as we would a new pointer target.
        let needs_preview = !segment.paths.is_empty() && !state.preparation.requested_with_loop_flags(sizes, remove_loops, remove_vias);
        if shove {
            if !needs_preview {
                segment.show_prepared_shove(&state.preparation);
            }
        } else if !needs_preview && (offset != segment.offset || drop_requested) && state.preparation.ready() && !segment.placing {
            let (paths, vias) = state.preparation.drag_displacements();
            segment.preview.tracks = paths.iter().filter(|r| !segment.paths.iter().any(|path| path.track == r.track)).cloned().collect();
            segment.preview.vias = vias.to_vec();
        }
        if drop_requested {
            if !segment.free && !shove {
                let preview =
                    if offset == segment.offset { segment.paths.clone() } else { segment.paths_at(offset).unwrap_or_else(|_| segment.paths.clone()) };
                segment.drop = Some(DragDrop::new(offset, preview));
            }
            segment.held = false;
            segment.placing = true;
        }
        // Let one solve finish during motion. The next frame samples the current
        // pointer, while release always validates its own captured position.
        if shove
            && !segment.placing
            && !needs_preview
            && !segment.paths.is_empty()
            && offset != segment.offset
            && offset != (0, 0)
            && !state.preparation.ready()
            && state.preparation.refusal().is_none()
        {
            return out;
        }
        let no_change = segment.paths.is_empty() && segment.path_error.is_none();
        let ready = !needs_preview && state.preparation.ready() || no_change;
        let refusal = segment.path_error.as_deref().or_else(|| (!needs_preview).then(|| state.preparation.refusal()).flatten());
        let offset = if segment.placing
            && offset == segment.offset
            && (shove || segment.free || state.preparation.collisions.is_empty())
            && let Some(reason) = refusal
        {
            // A refusal without obstacle geometry has no boundary to search. Finish at
            // the verified preview if possible. Free requires the exact requested point.
            let clear = segment.last_clear;
            if segment.free || clear == (0, 0) || clear == segment.offset {
                out.error = Some(reason.to_owned());
                state.segment = None;
                state.preparation.cancel();
                return out;
            }
            segment.boundary = None;
            clear
        } else if segment.free || shove {
            offset
        } else {
            segment.drop_offset(offset, ready, refusal.is_some())
        };
        let changed = segment.offset != offset;
        if !segment.placing {
            segment.drop = None;
        }
        if changed {
            segment.offset = offset;
            segment.path_error = None;
            segment.paths = if offset == (0, 0) {
                Vec::new()
            } else {
                segment.paths_at(offset).unwrap_or_else(|error| {
                    segment.path_error = Some(error.to_string());
                    out.error.clone_from(&segment.path_error);
                    Vec::new()
                })
            };
        }
        let mut commit =
            segment.placing && segment.boundary.is_none() && (segment.paths.is_empty() && segment.path_error.is_none() || !changed && ready);
        if commit && let Some(drop) = &mut segment.drop {
            commit = drop.settle(ui, offset, &segment.geometry, segment.slide, segment.pickup);
        }
        if segment.placing
            && let Some(reason) = &segment.path_error
        {
            out.error = Some(reason.clone());
            state.segment = None;
            state.preparation.cancel();
            return out;
        }
        if commit || changed || needs_preview {
            if segment.paths.is_empty() {
                state.preparation.cancel();
                if shove && segment.path_error.is_none() {
                    segment.preview = DragPreview::default();
                    segment.last_clear = (0, 0);
                }
            } else {
                let tracks: Vec<_> = segment
                    .paths
                    .iter()
                    .map(|path| {
                        let last = path.points.len() - 1;
                        let mut row = json!({"track":path.track,"start":path.points[0],"end":path.points[last]});
                        if last > 1 {
                            row["bends"] = json!(&path.points[1..last]);
                        }
                        row
                    })
                    .collect();
                let mut params = json!({"board":view.target.board,"tracks":tracks,"mode":segment.mode,"expected_revision":segment.source.revision});
                if segment.free {
                    params["allow_copper_collisions"] = json!(true);
                } else if segment.mode == Mode::Highlight {
                    params["allow_clearance_violations"] = json!(true);
                }
                apply_loop_params(&mut params, remove_loops, remove_vias);
                let edit = Command::new(segment.source, pcbcraft_engine::RESHAPE_TRACKS, params);
                if commit {
                    state.committed_paths = if shove { std::mem::take(&mut segment.preview.paths) } else { std::mem::take(&mut segment.paths) };
                    out.command = Some(edit);
                } else {
                    if shove {
                        let center = rect.center();
                        let pixel_nm = camera.unsnapped(center + egui::vec2(1., 0.), rect).x_nm.abs_diff(camera.unsnapped(center, rect).x_nm);
                        let cursor = pcbcraft_engine::board::track::preparation::ShoveCursor {
                            geometry: segment.geometry.clone(),
                            pickup: segment.pickup,
                            slide: segment.slide,
                            target: offset,
                            previous_clear: segment.last_clear,
                            pixel_nm,
                        };
                        state.preparation.request_shove(edit, active.map(str::to_owned), sizes, cursor);
                    } else {
                        let _ = state.preparation.request(edit, active.map(str::to_owned), sizes, false);
                    }
                }
            }
            if commit {
                state.segment = None;
            }
        }
        return out;
    }
    if state.moving.is_none() && !state.selected.is_empty() && move_copper {
        // Without a pointer over the canvas (the ribbon was used), anchor on the selection itself.
        let anchor = pointer.map(|pointer| camera.snap(pointer, rect)).unwrap_or_else(|| {
            vias.iter()
                .find(|via| state.selected.contains(&via.id))
                .map(|via| via.at)
                .or_else(|| tracks.iter().find(|track| state.selected.contains(&track.id)).map(|track| track.start))
                .or_else(|| arcs.iter().find(|arc| state.selected.contains(&arc.id)).map(|arc| arc.start))
                .unwrap_or(Point { x_nm: 0, y_nm: 0 })
        });
        state.moving = Some(MoveDraft { source, anchor, offset: (0, 0), drag: false });
        state.contact = if holds_arc(&state.selected) { None } else { contact_preview(tracks, vias, &state.selected) };
    }
    if let Some((origin, id)) = held_pick.filter(|_| state.moving.is_none()) {
        if !state.selected.contains(&id) {
            state.selected = BTreeSet::from([id]);
        }
        state.moving = Some(MoveDraft { source, anchor: camera.snap(origin, rect), offset: (0, 0), drag: true });
        state.contact = if holds_arc(&state.selected) { None } else { contact_preview(tracks, vias, &state.selected) };
    }
    if state.moving.as_ref().is_some_and(|moving| moving.offset == (0, 0)) && detaches_via_track(view, &state.selected, None) {
        state.moving = None;
        state.contact = None;
        out.error = Some(crate::board_canvas::ARC_VIA_NOTICE.into());
        out.consumed = true;
        return out;
    }
    if let Some(moving) = &mut state.moving {
        out.consumed = true;
        if let Some(pointer) = ui.input(|input| input.pointer.hover_pos()) {
            let at = camera.snap(pointer, rect);
            moving.offset = (at.x_nm - moving.anchor.x_nm, at.y_nm - moving.anchor.y_nm);
        }
        let completed = if moving.drag { response.drag_stopped_by(PointerButton::Primary) } else { response.clicked() && !move_copper };
        let abandoned = !completed && moving.drag && !ui.input(|input| input.pointer.primary_down());
        // Copy the finished gesture out so the borrow ends before the move is cleared.
        if let Some(moving) = (completed || abandoned).then(|| moving.clone()) {
            state.moving = None;
            if completed && response.contains_pointer() && moving.offset != (0, 0) {
                state.committed_move = Some(moving.offset);
                out.command = Some(if !holds_arc(&state.selected) {
                    copper_move(&state.selected, tracks, vias, moving.source, moving.offset)
                } else {
                    let items = copper_items(&state.selected, vias, arcs);
                    let params = json!({"items":items,"dx_nm":moving.offset.0,"dy_nm":moving.offset.1,"expected_revision":moving.source.revision});
                    Command::new(moving.source, pcbcraft_engine::board::movement::MOVE_ITEMS, params)
                });
            }
        }
        return out;
    }
    if response.clicked()
        && let Some(pointer) = pointer
    {
        let picked = (!over_pad).then(|| copper_at(pointer, camera, rect, view, hidden, kinds, active)).flatten();
        let modifiers = ui.input(|input| input.modifiers);
        let extend = modifiers.shift || modifiers.ctrl || modifiers.command;
        if !extend {
            state.selected.clear();
        }
        if let Some(id) = picked {
            if (modifiers.ctrl || modifiers.command) && state.selected.contains(&id) {
                state.selected.remove(&id);
            } else {
                state.selected.insert(id);
            }
            out.consumed = true;
        }
    }
    out
}

/// Build the engine command for a finished mouse drag or `M` move of selected copper.
///
/// When an unselected track ends exactly on a selected via, the move goes through the
/// contact-preserving `pcb.move_items` (the arrow-nudge path): the attached track ends follow
/// the via, and a step that would detach copper or join nets is refused without an edit. Any
/// other selection keeps the rigid `pcb.move_tracks` translation through copper preparation.
/// The command is checked against the captured source revision either way.
fn copper_move(selected: &BTreeSet<Uuid>, tracks: &[Track], vias: &[Via], source: ViewInput, offset: (i64, i64)) -> Command {
    let (moved_vias, moved_tracks): (Vec<Uuid>, Vec<Uuid>) = selected.iter().partition(|id| vias.iter().any(|via| via.id == **id));
    if holds_track_end(&via_anchors(selected, vias), tracks, selected) {
        let items = json!({"tracks": moved_tracks, "vias": moved_vias});
        let params = json!({"items":items,"dx_nm":offset.0,"dy_nm":offset.1,"preserve_contacts":true,"expected_revision":source.revision});
        return Command::new(source, pcbcraft_engine::board::movement::MOVE_ITEMS, params);
    }
    let mut params = json!({"dx_nm":offset.0,"dy_nm":offset.1,"expected_revision":source.revision});
    if !moved_tracks.is_empty() {
        params["tracks"] = json!(moved_tracks);
    }
    if !moved_vias.is_empty() {
        params["vias"] = json!(moved_vias);
    }
    Command::new(source, pcbcraft_engine::MOVE_TRACKS, params)
}

/// Split a copper selection into tracks, vias and circular arcs for the mixed board commands.
/// IDs that match no via or arc stay tracks, so the engine refuses a stale ID instead of dropping it.
fn copper_items(selected: &BTreeSet<Uuid>, vias: &[Via], arcs: &[ArcTrack]) -> pcbcraft_engine::board::clipboard::BoardSelection {
    let mut items = pcbcraft_engine::board::clipboard::BoardSelection::default();
    for id in selected {
        if vias.binary_search_by_key(id, |via| via.id).is_ok() {
            items.vias.insert(*id);
        } else if arcs.binary_search_by_key(id, |arc| arc.id).is_ok() {
            items.arcs.insert(*id);
        } else {
            items.tracks.insert(*id);
        }
    }
    items
}

/// Original centres of the selected vias. Unselected track ends at these points follow a copper
/// move, matching the contact-preserving commit chosen by [`copper_move`].
pub(super) fn via_anchors(selected: &BTreeSet<Uuid>, vias: &[Via]) -> BTreeSet<(i64, i64)> {
    vias.iter().filter(|via| selected.contains(&via.id)).map(|via| (via.at.x_nm, via.at.y_nm)).collect()
}

/// The contact-preserving preview context for moving `selected` copper, captured once when the
/// move begins; `None` for a rigid move or a selection too large to index, which the committed
/// command still checks.
fn contact_preview(tracks: &[Track], vias: &[Via], selected: &BTreeSet<Uuid>) -> Option<pcbcraft_engine::board::movement::ContactPreview> {
    pcbcraft_engine::board::movement::ContactPreview::capture(tracks, vias, selected).ok().flatten()
}

/// Whether a track outside `moving` has an end exactly on one of the `anchors` (the centres of
/// moving vias). Only then does a move need the contact-preserving path to keep that end attached.
pub(super) fn holds_track_end(anchors: &BTreeSet<(i64, i64)>, tracks: &[Track], moving: &BTreeSet<Uuid>) -> bool {
    !anchors.is_empty()
        && tracks
            .iter()
            .filter(|track| !moving.contains(&track.id))
            .any(|track| anchors.contains(&(track.start.x_nm, track.start.y_nm)) || anchors.contains(&(track.end.x_nm, track.end.y_nm)))
}

/// Whether moving `moving` copper on a board with circular arcs would detach an unselected track
/// or arc from a moved via: one that ends on the via's centre, or one the via touches anywhere
/// along it and no longer touches after the move `by`. Without `by`, as when a drag begins, any
/// touch counts. `moving` holds the IDs of all moved copper, arcs too. The contact-preserving
/// move refuses such boards, so callers refuse the gesture with
/// [`crate::board_canvas::ARC_VIA_NOTICE`] instead of detaching that copper.
pub(super) fn detaches_via_track(board: BoardView<'_>, moving: &BTreeSet<Uuid>, by: Option<Point>) -> bool {
    if board.arc_tracks().is_empty() {
        return false;
    }
    let vias: Vec<&Via> = board.vias().iter().filter(|via| moving.contains(&via.id)).collect();
    let anchors = via_anchors(moving, board.vias());
    let ends_on_via = |ends: [Point; 2]| ends.iter().any(|end| anchors.contains(&(end.x_nm, end.y_nm)));
    // `touches` tests one via position and radius against the copper left behind.
    let loses = |touches: &dyn Fn(Point, f64) -> bool| {
        vias.iter().any(|via| {
            let radius = via.diameter_nm as f64 / 2.;
            touches(via.at, radius)
                && by
                    .is_none_or(|by| !touches(Point { x_nm: via.at.x_nm.saturating_add(by.x_nm), y_nm: via.at.y_nm.saturating_add(by.y_nm) }, radius))
        })
    };
    board.tracks().iter().filter(|track| !moving.contains(&track.id)).any(|track| {
        ends_on_via([track.start, track.end])
            || loses(&|at, radius| segment_distance_nm(at, track.start, track.end) <= radius + track.width_nm as f64 / 2.)
    }) || board.arc_tracks().iter().filter(|arc| !moving.contains(&arc.id)).any(|arc| {
        ends_on_via([arc.start, arc.end])
            || ArcGeometry::from_track(arc).is_ok_and(|geometry| loses(&|at, radius| geometry.touches_segment_radius(at, at, radius)))
    })
}

/// Distance in nanometres from `point` to the nearest point of the segment from `a` to `b`.
fn segment_distance_nm(point: Point, a: Point, b: Point) -> f64 {
    let delta = |from: Point, to: Point| ((to.x_nm - from.x_nm) as f64, (to.y_nm - from.y_nm) as f64);
    let ((x, y), (u, v)) = (delta(a, point), delta(a, b));
    let length = u * u + v * v;
    let along = if length > 0. { ((x * u + y * v) / length).clamp(0., 1.) } else { 0. };
    (x - along * u).hypot(y - along * v)
}

/// Resolve the layer's personal or default color, falling back to board ink for unknown IDs.
fn layer_color(view: BoardView<'_>, appearance: &Appearance, layer: &str) -> egui::Color32 {
    Uuid::try_parse(layer)
        .ok()
        .and_then(|id| view.setup()?.layers().iter().find(|record| record.id == id))
        .map_or_else(|| pcbcraft_chrome::canvas_scheme::active().text, |record| appearance.color(view, record))
}

/// Find the parts of a screen-space circle sweep inside the stroke-expanded viewport.
fn visible_arc_ranges(center: Pos2, radius: f64, start: f64, sweep: f64, rect: Rect) -> Vec<[f64; 2]> {
    use std::f64::consts::{PI, TAU};

    let mut cuts = vec![0., sweep.abs()];
    let mut add = |angle: f64| {
        let progress = ((angle - start) * sweep.signum()).rem_euclid(TAU);
        if progress > 0. && progress < sweep.abs() {
            cuts.push(progress);
        }
    };
    let relative = |edge: f32, origin: f32| (f64::from(edge) - f64::from(origin)) / radius;
    for x in [rect.left(), rect.right()] {
        let cosine = relative(x, center.x);
        if (-1. ..=1.).contains(&cosine) {
            add(cosine.acos());
            add(-cosine.acos());
        }
    }
    for y in [rect.top(), rect.bottom()] {
        let sine = relative(y, center.y);
        if (-1. ..=1.).contains(&sine) {
            add(sine.asin());
            add(PI - sine.asin());
        }
    }
    cuts.sort_by(f64::total_cmp);
    cuts.dedup();
    cuts.windows(2)
        .filter_map(|pair| {
            let [a, b] = [pair[0], pair[1]];
            let angle = start + (a + b) / 2. * sweep.signum();
            let point = egui::pos2((f64::from(center.x) + radius * angle.cos()) as f32, (f64::from(center.y) + radius * angle.sin()) as f32);
            rect.contains(point).then_some([a, b])
        })
        .collect()
}

/// Pair and bundle reports contain complete offset paths. Keep the portion that
/// coincides with the last accepted click solid, even across a merged straight leg.
fn paint_member(p: &egui::Painter, track: &[Point], fixed: &[Point], screen: impl Fn(Point) -> Pos2, width: f32, color: egui::Color32) {
    let common = track.iter().zip(fixed).take_while(|(a, b)| a == b).count();
    let mut solid: Vec<_> = track[..common].iter().copied().map(&screen).collect();
    let mut tail: Vec<_> = track[common.saturating_sub(1)..].iter().copied().map(&screen).collect();
    if let (Some(&start), Some(&end), Some(&old)) = (solid.last(), tail.get(1), fixed.get(common)) {
        let old = screen(old);
        let along = (old - start).dot(end - start);
        if along > 0. && (old - start).rot90().dot((end - start).normalized()).abs() < 0.01 {
            if along < (end - start).length_sq() {
                solid.push(old);
                tail[0] = old;
            } else {
                solid.push(end);
                tail.remove(0);
            }
        }
    }
    if solid.len() >= 2 {
        pcbcraft_chrome::board::routing_path(p, solid, width, None, color);
    }
    if tail.len() >= 2 {
        pcbcraft_chrome::preview_style::hatched_polyline(p, &tail, false, width, color);
    }
}

/// Paint the full-only landing underneath the immediate landing when one obstacle
/// moves twice. Compare geometry as well as identity, including the fixed prefix.
fn shove_ink<'a, T: Eq>(
    full: &'a [T],
    immediate: &'a [T],
    fixed: &[T],
    id: impl Fn(&T) -> Uuid,
    hatch: bool,
) -> std::collections::BTreeMap<Uuid, Vec<(&'a T, pcbcraft_chrome::board::PreviewState)>> {
    use pcbcraft_chrome::board::PreviewState;
    use std::collections::BTreeMap;
    let fixed: BTreeMap<_, _> = fixed.iter().map(|v| (id(v), v)).collect();
    let mut out: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for v in immediate {
        let ink = PreviewState::commit(hatch && fixed.get(&id(v)).copied() != Some(v));
        out.insert(id(v), vec![(v, ink)]);
    }
    for v in full {
        let variants = out.entry(id(v)).or_default();
        if variants.last().is_none_or(|(current, _)| *current != v) {
            variants.insert(0, (v, PreviewState::DeferredDimmed));
        }
    }
    out
}

/// Sample visible parts only. The native contact and clearance queries use the exact circle.
/// `state` picks the preview style: `CommitHatched` paints the sampled pieces as one hatched
/// band each (an arc the next click places), `DeferredDimmed` paints them at deferred opacity,
/// and `Solid` is the placed-copper stroke.
fn paint_arc(
    painter: &egui::Painter,
    camera: &Camera,
    rect: Rect,
    arc: &ArcTrack,
    color: egui::Color32,
    labels: &mut pcbcraft_chrome::board::TrackLabels,
    state: pcbcraft_chrome::board::PreviewState,
) {
    paint_arc_with_guide(painter, camera, rect, arc, color, labels, state, None);
}

#[allow(clippy::too_many_arguments)]
/// Keep the editing guide aligned with the same clipped arc that was painted.
fn paint_arc_with_guide(
    painter: &egui::Painter,
    camera: &Camera,
    rect: Rect,
    arc: &ArcTrack,
    color: egui::Color32,
    labels: &mut pcbcraft_chrome::board::TrackLabels,
    state: pcbcraft_chrome::board::PreviewState,
    mut guides: Option<&mut Vec<egui::Shape>>,
) {
    use pcbcraft_chrome::board::PreviewState;
    let dimmed;
    let painter = if state == PreviewState::DeferredDimmed {
        dimmed = pcbcraft_chrome::board::deferred_preview_painter(painter);
        &dimmed
    } else {
        painter
    };
    let hatched = state == PreviewState::CommitHatched;
    let mut bands = Vec::new();
    const MAX_PIECES: usize = 256;
    let Ok(geometry) = ArcGeometry::from_track(arc) else { return };
    let scale = camera.unit_step() / pcbcraft_engine::schematic::GRID_NM as f32;
    let radius = geometry.radius() * f64::from(scale);
    let width = (arc.width_nm as f32 * scale).max(1.);
    let visible = rect.expand(width / 2. + 1.);
    let [left, top, right, bottom] = geometry.bounds();
    let screen = |x: f64, y: f64| camera.screen(Point { x_nm: x.round() as i64, y_nm: y.round() as i64 }, rect);
    if !visible.intersects(Rect::from_two_pos(screen(left, top), screen(right, bottom))) {
        return;
    }
    let start_angle = geometry.start_angle();
    let sweep = match geometry.direction() {
        Direction::Clockwise => geometry.sweep(),
        Direction::Counterclockwise => -geometry.sweep(),
    };
    let (screen_angle, screen_sweep) = if camera.mirrored() { (std::f64::consts::PI - start_angle, -sweep) } else { (start_angle, sweep) };
    let ranges = visible_arc_ranges(camera.screen(arc.center, rect), radius, screen_angle, screen_sweep, visible);
    let arc_length: f64 = ranges.iter().map(|[a, b]| b - a).sum();
    let sagitta_step = (2. * (1. - 0.125 / radius.max(1.)).acos()).min(std::f64::consts::FRAC_PI_4);
    let step = sagitta_step.max(arc_length / (MAX_PIECES + 1 - ranges.len()) as f64);
    let mut budget = MAX_PIECES;
    let start = camera.screen(arc.start, rect);
    let end = camera.screen(arc.end, rect);
    for (index, &[a, b]) in ranges.iter().enumerate() {
        let reserve = ranges.len() - index - 1;
        let pieces = (((b - a) / step).ceil() as usize).clamp(1, budget - reserve);
        budget -= pieces;
        let points: Vec<_> = (0..=pieces)
            .map(|i| {
                if i == 0 && a == 0. {
                    start
                } else if i == pieces && b == geometry.sweep() {
                    end
                } else {
                    let progress = a + (b - a) * i as f64 / pieces as f64;
                    let (x, y) = geometry.point_at_angle(start_angle + sweep.signum() * progress);
                    screen(x, y)
                }
            })
            .collect();
        for leg in points.windows(2) {
            labels.cover_track([leg[0], leg[1]], width);
        }
        if let Some(guides) = guides.as_deref_mut() {
            guides.push(egui::Shape::line(points.clone(), edit_stroke(width)));
        }
        if hatched {
            bands.push(points);
        } else {
            painter.add(egui::Shape::line(points, egui::Stroke::new(width, color)));
        }
    }
    if hatched {
        // Each visible piece is one round-capped band, so its ends need no separate discs.
        pcbcraft_chrome::preview_style::hatched_stroke_paths(painter, &bands, width, color);
        return;
    }
    for endpoint in [start, end].into_iter().filter(|&point| visible.contains(point)) {
        painter.circle_filled(endpoint, width / 2., color);
    }
}

/// Keep a narrow centerline visible across pads without hiding the pad outline.
fn edit_stroke(width: f32) -> egui::Stroke {
    egui::Stroke::new((width * 0.25).clamp(1., 2.), pcbcraft_chrome::canvas_scheme::active().selection)
}

/// One half of the track paint order relative to the view's active layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Pass {
    /// Tracks and arcs off the active layer that are neither selected nor being dragged; with
    /// no active layer, every such track.
    Inactive,
    /// Active-layer, selected and dragged tracks, then routes committed this frame and vias.
    Active,
}

/// Paint visible tracks and circular arcs with round ends at their physical width and draw the
/// active layer above other layers. Selected segments and arcs rise above ordinary tracks, take
/// the selection tint, and follow a pending move of the selection.
/// Via rings remain above track copper. A route committed this frame is
/// painted where it will land, and `carried` tracks (stretched by a footprint move preview)
/// are painted at their carried ends. Net focus takes precedence over selection tinting,
/// matching pads and avoiding a second brightening of selected copper. Optional names come
/// from the view's immutable connectivity cache; paint never traverses schematic connectivity.
/// Names go to the caller's `labels`, so later copper can suppress obscured names as whole words.
/// With `dim_inactive`, tracks and arcs off the active layer are dimmed; vias reach every
/// copper layer and keep full strength.
///
/// The canvas calls this once per [`Pass`], with inactive-layer pads and the active layer's fill
/// painted between the two calls. Each call collects only its own strokes.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint(
    ui: &Ui,
    rect: Rect,
    camera: &Camera,
    view: BoardView<'_>,
    state: &State,
    active: Option<&str>,
    hidden: &BTreeSet<String>,
    appearance: &Appearance,
    focus: Option<CopperFocus<'_>>,
    drag_ends: Option<&std::collections::BTreeMap<Uuid, Vec<Point>>>,
    carried: &[Track],
    names: Option<&std::collections::BTreeMap<Uuid, String>>,
    net_colors: Option<crate::board_appearance::NetColors<'_>>,
    dim_inactive: bool,
    pass: Pass,
    labels: &mut pcbcraft_chrome::board::TrackLabels,
    hatch_unconfirmed_previews: bool,
    preview_selection: bool,
    preview_tracks: &BTreeSet<Uuid>,
    guides: &mut Vec<egui::Shape>,
) {
    let painter = ui.painter().with_clip_rect(rect);
    let drag_active = drag_ends.is_some();
    let active_layer = active.and_then(|id| Uuid::try_parse(id).ok());
    let segment = |color, a: Point, b: Point, width_nm: i64, selected: bool, emphasized| {
        pcbcraft_chrome::board::track(
            &painter,
            [camera.screen(a, rect), camera.screen(b, rect)],
            width_px(camera, rect, width_nm),
            pcbcraft_chrome::board::copper_emphasis(color, emphasized),
            selected && emphasized.is_none(),
            false,
        );
    };
    let shift = state.shift();
    let preserved = shift.zip(state.contact.as_ref()).map(|(offset, contact)| contact.ends(offset)).unwrap_or_default();
    let moved = |point: Point, selected: bool| match shift.filter(|_| selected) {
        Some((dx, dy)) => Point { x_nm: point.x_nm.saturating_add(dx), y_nm: point.y_nm.saturating_add(dy) },
        None => point,
    };
    // Paint the proposed path through publication, including any bends between fixed ends.
    let removal_preview = state.loop_removal_preview();
    let shortened = state.shortened_by_joints();
    let dragged: std::collections::BTreeMap<_, _> = state.displayed_drag_paths().iter().map(|r| (r.track, r)).collect();
    let (replacements, visible_moves) = state.displacements();
    let draft = state.draft.as_ref().filter(|_| hatch_unconfirmed_previews && !drag_active);
    let (immediate, immediate_vias) =
        draft.map_or((replacements, visible_moves), |draft| state.planning.immediate(draft, state.width_nm, state.first_only()));
    let replacements = shove_ink(replacements, immediate, draft.map_or(&[], |d| d.replacements.as_slice()), |r| r.track, hatch_unconfirmed_previews);
    let working = |id: &Uuid, selected| dragged.contains_key(id) || dragged.is_empty() && selected || replacements.contains_key(id);
    // The tune tool draws its meander in place of these tracks.
    let tuned = state.tune_replaced();
    // Selected and dragged tracks keep rising above ordinary copper, so they join the active pass.
    let upper = |layer: Uuid, selected: bool, stroke: &Result<&Track, &ArcTrack>| {
        Some(layer) == active_layer || selected || drag_active && stroke.is_ok_and(|track| working(&track.id, selected))
    };
    let mut strokes: Vec<_> = view
        .tracks()
        .iter()
        .map(|track| (track.layer, state.selected.contains(&track.id), Ok(track)))
        .chain(view.arc_tracks().iter().map(|arc| (arc.layer, state.selected.contains(&arc.id), Err(arc))))
        .filter(|(layer, selected, stroke)| !hidden.contains(&layer.to_string()) && upper(*layer, *selected, stroke) == (pass == Pass::Active))
        .collect();
    if drag_active {
        // Draw the working tracks after stationary copper so overlapping context cannot dull them.
        strokes.sort_by_cached_key(|(layer, selected, stroke)| {
            let working = stroke.is_ok_and(|track| working(&track.id, *selected));
            (working, *selected, Some(*layer) == active_layer)
        });
    } else {
        strokes.sort_by_key(|(layer, selected, _)| (*selected, Some(*layer) == active_layer));
    }
    for (layer, selected, stroke) in strokes {
        let id = match stroke {
            Ok(track) => &track.id,
            Err(arc) => &arc.id,
        };
        if tuned.contains(id) {
            continue;
        }
        let ink = net_colors.and_then(|palette| palette.track(id)).unwrap_or_else(|| layer_color(view, appearance, &layer.to_string()));
        // Dim inactive layers fades copper off the active layer before any net emphasis, so a
        // highlight dim multiplies with it; names keep the base ink and use the faded painter.
        let faded = dim_inactive && active_layer.is_some_and(|active| active != layer);
        let color = if faded { pcbcraft_chrome::board::copper_emphasis(ink, Some(false)) } else { ink };
        let attached = dragged.get(id);
        let dimmed = drag_active && !working(id, selected);
        let emphasized = if drag_active { dimmed.then_some(false) } else { focus.map(|focus| focus.contains_copper(id)) };
        let track = match stroke {
            Ok(track) => track,
            Err(arc) => {
                // Selected arcs share the straight tracks' selection tint and follow a move preview.
                let ink = if selected && emphasized.is_none() {
                    pcbcraft_chrome::board::selected_copper(color, pcbcraft_chrome::canvas_scheme::active().selection)
                } else {
                    pcbcraft_chrome::board::copper_emphasis(color, emphasized)
                };
                let shifted = shift.filter(|_| selected).and_then(|(dx, dy)| arc.translated(dx, dy).ok());
                let is_preview_arc = ((preview_selection || shifted.is_some()) && selected) || preview_tracks.contains(&arc.id);
                paint_arc_with_guide(
                    &painter,
                    camera,
                    rect,
                    shifted.as_ref().unwrap_or(arc),
                    ink,
                    labels,
                    pcbcraft_chrome::board::PreviewState::commit(hatch_unconfirmed_previews && is_preview_arc),
                    selected.then_some(&mut *guides),
                );
                continue;
            }
        };
        let width = width_px(camera, rect, track.width_nm);
        let mut guide_leg = |ends| {
            if selected || attached.is_some() {
                guides.push(egui::Shape::line_segment(ends, edit_stroke(width)));
            }
        };
        if let Some(variants) = replacements.get(&track.id) {
            for &(replacement, preview_state) in variants {
                for leg in replacement.points.windows(2) {
                    let ends = [camera.screen(leg[0], rect), camera.screen(leg[1], rect)];
                    labels.cover_track(ends, width);
                    guide_leg(ends);
                    pcbcraft_chrome::board::track_with_state(&painter, ends, width, color, false, true, preview_state);
                }
            }
            continue;
        }
        if attached.is_none()
            && let Some(preview) = &removal_preview
        {
            if preview.removed_tracks.contains(&track.id) {
                let ends = [camera.screen(track.start, rect), camera.screen(track.end, rect)];
                let width = width_px(camera, rect, track.width_nm);
                labels.cover_track(ends, width);
                segment(color, track.start, track.end, track.width_nm, false, Some(false));
                continue;
            }
            if let Some(tails) = preview.split_tails.get(&track.id) {
                let width = width_px(camera, rect, track.width_nm);
                for &(start, end) in tails {
                    let ends = [camera.screen(start, rect), camera.screen(end, rect)];
                    labels.cover_track(ends, width);
                    segment(color, start, end, track.width_nm, selected, emphasized);
                    if let Some(name) = names.and_then(|names| names.get(&track.id)) {
                        labels.track(ends, width, name, ink, dimmed || faded);
                    }
                }
                continue;
            }
        }
        let carried_match = carried.iter().find(|t| t.id == track.id);
        let original = carried_match.unwrap_or(track);
        if attached.is_none()
            && let Some(&(start, end)) = shortened.get(&track.id)
        {
            labels.cover_track([camera.screen(start, rect), camera.screen(end, rect)], width);
            segment(color, start, end, track.width_nm, selected, emphasized);
            continue;
        }
        let fallback = preserved.get(&track.id).copied().unwrap_or([moved(original.start, selected), moved(original.end, selected)]);
        let points = attached.map_or(fallback.as_slice(), |path| &path.points);
        let is_preview = attached.is_some()
            || fallback != [track.start, track.end]
            || (shift.is_some() && selected)
            || carried_match.is_some()
            || (preview_selection && selected)
            || preview_tracks.contains(&track.id);
        for leg in points.windows(2) {
            let ends = [camera.screen(leg[0], rect), camera.screen(leg[1], rect)];
            labels.cover_track(ends, width);
            if hatch_unconfirmed_previews && is_preview {
                pcbcraft_chrome::board::track_with_state(
                    &painter,
                    ends,
                    width,
                    pcbcraft_chrome::board::copper_emphasis(color, emphasized),
                    selected && emphasized.is_none(),
                    false,
                    pcbcraft_chrome::board::PreviewState::CommitHatched,
                );
            } else {
                segment(color, leg[0], leg[1], track.width_nm, selected, emphasized);
            }
            guide_leg(ends);
            if let Some(name) = names.and_then(|names| names.get(&track.id)) {
                labels.track(ends, width, name, ink, dimmed || faded);
            }
        }
    }
    // Routes sent this frame and vias belong above all track copper.
    if pass == Pass::Inactive {
        return;
    }
    if let Some(committed) = &state.committed {
        for (layer, a, b, width) in &committed.segments {
            if !hidden.contains(layer) {
                labels.cover_track([camera.screen(*a, rect), camera.screen(*b, rect)], width_px(camera, rect, *width));
                pcbcraft_chrome::board::track(
                    &painter,
                    [camera.screen(*a, rect), camera.screen(*b, rect)],
                    width_px(camera, rect, *width),
                    // Sent but not yet drawn by the engine: a muted label colour, as before schemes.
                    pcbcraft_chrome::canvas_scheme::active().text.gamma_multiply(0.6),
                    false,
                    true,
                );
            }
        }
        for (_, line, width) in committed.rounded.iter().filter(|(layer, ..)| !hidden.contains(layer)) {
            let line: Vec<_> = line.iter().map(|at| camera.screen(*at, rect)).collect();
            for ends in line.windows(2) {
                labels.cover_track([ends[0], ends[1]], width_px(camera, rect, *width));
            }
            let color = pcbcraft_chrome::canvas_scheme::active().text.gamma_multiply(0.6);
            pcbcraft_chrome::board::routing_path(&painter, line, width_px(camera, rect, *width), None, color);
        }
        for at in &committed.vias {
            labels.cover_disc(camera.screen(*at, rect), width_px(camera, rect, committed.via_diameter_nm) / 2.);
            pcbcraft_chrome::board::via(
                &painter,
                camera.screen(*at, rect),
                width_px(camera, rect, committed.via_diameter_nm) / 2.,
                width_px(camera, rect, committed.via_drill_nm) / 2.,
                false,
                true,
                None,
            );
        }
    }
    let drag_via_contacts: BTreeSet<_> = drag_ends.into_iter().flat_map(|ends| ends.values().flatten()).map(|at| (at.x_nm, at.y_nm)).collect();
    let centers = shove_ink(visible_moves, immediate_vias, draft.map_or(&[], |d| d.via_moves.as_slice()), |m| m.via, hatch_unconfirmed_previews);
    for item in view.vias() {
        let selected = state.selected.contains(&item.id);
        let variants = centers.get(&item.id);
        let displaced = variants.and_then(|moves| moves.last());
        let center = displaced.map_or_else(|| moved(item.at, selected), |(m, _)| m.at);
        let dimmed = drag_active && displaced.is_none() && !drag_via_contacts.contains(&(center.x_nm, center.y_nm));
        let will_remove = removal_preview.as_ref().is_some_and(|preview| preview.removed_vias.contains(&item.id));
        let emphasized = if will_remove {
            Some(false)
        } else if drag_active {
            dimmed.then_some(false)
        } else {
            focus.map(|focus| focus.contains_copper(&item.id))
        };
        let screen = camera.screen(center, rect);
        let radius = width_px(camera, rect, item.diameter_nm) / 2.;
        let drill = width_px(camera, rect, item.drill_nm) / 2.;
        labels.cover_disc(screen, radius);
        if let Some(moves) = variants {
            for &(movement, ink) in moves.iter().take(moves.len() - 1) {
                let at = camera.screen(movement.at, rect);
                labels.cover_disc(at, radius);
                pcbcraft_chrome::board::via_with_state(&painter, at, radius, drill, selected, true, emphasized, ink);
            }
        }
        let is_preview_via =
            displaced.is_some() || (shift.is_some() && selected) || (preview_selection && selected) || preview_tracks.contains(&item.id);
        pcbcraft_chrome::board::via_with_state(
            &painter,
            screen,
            radius,
            drill,
            selected && !will_remove,
            displaced.is_some(),
            emphasized,
            displaced.map_or(pcbcraft_chrome::board::PreviewState::commit(hatch_unconfirmed_previews && is_preview_via), |(_, ink)| *ink),
        );
        let visible = view.layers().iter().any(|layer| layer.purpose == LayerPurpose::Copper && !hidden.contains(&layer.id.to_string()));
        if visible && let Some(name) = names.and_then(|names| names.get(&item.id)) {
            labels.via(screen, width_px(camera, rect, item.diameter_nm), name, dimmed || will_remove);
        }
    }
}

/// Tracks one representative off-screen point per clipped viewport side (`[left, right, top,
/// bottom]`) so opposite-side clipping draws outward edge indicators on each clipped edge instead
/// of averaging an off-screen bounding box back into the interior of the canvas.
#[derive(Default)]
struct OffscreenRemovalEdges {
    sides: [Option<(f32, Pos2)>; 4],
}

impl OffscreenRemovalEdges {
    /// Record an off-screen point under its dominant clipped viewport side, keeping the furthest
    /// overshoot seen on that side.
    fn note(&mut self, clip: Rect, pos: Pos2) {
        if !clip.is_positive() || !pos.x.is_finite() || !pos.y.is_finite() {
            return;
        }
        let overshoots = [(clip.min.x - pos.x).max(0.), (pos.x - clip.max.x).max(0.), (clip.min.y - pos.y).max(0.), (pos.y - clip.max.y).max(0.)];
        let (side, over) =
            overshoots.into_iter().enumerate().fold((0usize, 0.0f32), |(best_i, best_o), (i, o)| if o > best_o { (i, o) } else { (best_i, best_o) });
        if over > 0. && self.sides[side].is_none_or(|(best, _)| over > best) {
            self.sides[side] = Some((over, pos));
        }
    }

    /// Return up to four `(anchor, unit_dir)` edge indicators clamped to the inset viewport
    /// boundary and pointing strictly outward toward each clipped side's representative point.
    fn indicators(&self, clip: Rect) -> [Option<(Pos2, egui::Vec2)>; 4] {
        if !clip.is_positive() {
            return [None; 4];
        }
        let inset = if clip.width() > 20. && clip.height() > 20. { clip.shrink(10.) } else { clip };
        self.sides.map(|entry| {
            let (_, target) = entry?;
            let anchor = inset.clamp(target);
            let delta = target - anchor;
            let scale = delta.x.abs().max(delta.y.abs());
            if !scale.is_finite() || scale <= 0. {
                return None;
            }
            let dir = (delta / scale).normalized();
            dir.is_finite().then_some((anchor, dir))
        })
    }
}

/// Highlight old track spans (including cut spans of split tracks) and vias that automatic
/// cleanup would remove when the active route or track-shaping edit commits.
/// Removal ink is independent of ordinary layer visibility: even a hidden detour is at risk.
/// Publication is authorized only when every removed segment's endpoints, every removed arc's
/// projected bounding-box corners, and every removed via's center lie inside the visible canvas;
/// any off-screen point holds publication and shows outward edge indicator(s) on the clipped
/// side(s).
pub(super) fn paint_loop_removal_preview(painter: &egui::Painter, rect: Rect, camera: &Camera, view: BoardView<'_>, state: &mut State) {
    let was_clipped = state.preparation.preview_clipped();
    paint_removal_overlay(painter, rect, camera, view, state);
    // The status bar was drawn before the canvas. Refresh it on either transition, including
    // hover and unresolved copper, without keeping a held commit repainting while idle.
    if was_clipped != state.preparation.preview_clipped() {
        painter.ctx().request_repaint();
    }
}

fn paint_removal_overlay(painter: &egui::Painter, rect: Rect, camera: &Camera, view: BoardView<'_>, state: &mut State) {
    let Some(preview) = state.loop_removal_preview() else { return };
    let clip = painter.clip_rect().intersect(rect);
    let mut all_visible = clip.is_positive();
    let mut has_item = false;
    let mut offscreen = OffscreenRemovalEdges::default();
    let mut note_point = |pos: Pos2| {
        if !clip.contains(pos) {
            all_visible = false;
            offscreen.note(clip, pos);
        }
    };
    for span in &preview.removed_segments {
        has_item = true;
        let a = camera.screen(span.start, rect);
        let b = camera.screen(span.end, rect);
        note_point(a);
        note_point(b);
        pcbcraft_chrome::board::removal_track(painter, [a, b], width_px(camera, rect, span.width_nm));
    }
    let arcs = view.arc_tracks();
    for id in &preview.removed_arcs {
        if let Ok(index) = arcs.binary_search_by_key(id, |arc| arc.id) {
            has_item = true;
            let arc = &arcs[index];
            let Ok(geometry) = ArcGeometry::from_track(arc) else {
                state.preparation.clipped_removals();
                return;
            };
            let [left, top, right, bottom] = geometry.bounds();
            let screen = |x: f64, y: f64| camera.screen(Point { x_nm: x.round() as i64, y_nm: y.round() as i64 }, rect);
            for corner in [screen(left, top), screen(right, top), screen(right, bottom), screen(left, bottom)] {
                note_point(corner);
            }
            let color = pcbcraft_chrome::canvas_scheme::active().collision;
            paint_arc(
                painter,
                camera,
                rect,
                arc,
                color,
                &mut pcbcraft_chrome::board::TrackLabels::new(painter.clone()),
                pcbcraft_chrome::board::PreviewState::commit(false),
            );
        } else {
            state.preparation.clipped_removals();
            return;
        }
    }
    let vias = view.vias();
    for id in &preview.removed_vias {
        if let Ok(index) = vias.binary_search_by_key(id, |via| via.id) {
            has_item = true;
            let via = &vias[index];
            let center = camera.screen(via.at, rect);
            note_point(center);
            pcbcraft_chrome::board::removal_via(
                painter,
                center,
                width_px(camera, rect, via.diameter_nm) / 2.,
                width_px(camera, rect, via.drill_nm) / 2.,
            );
        } else {
            state.preparation.clipped_removals();
            return;
        }
    }
    if all_visible && has_item {
        state.preparation.painted_removals(painter.ctx().cumulative_frame_nr());
    } else {
        let color = pcbcraft_chrome::canvas_scheme::active().collision;
        for (anchor, dir) in offscreen.indicators(clip).into_iter().flatten() {
            let perp = egui::vec2(-dir.y, dir.x);
            let tip = anchor + dir * 6.;
            let left = anchor - dir * 4. + perp * 5.;
            let right = anchor - dir * 4. - perp * 5.;
            painter.add(egui::Shape::convex_polygon(vec![tip, left, right], color, egui::Stroke::NONE));
        }
        state.preparation.clipped_removals();
    }
}

/// Paint fixed blockers over the proposal so even a coincident route cannot cover the highlight.
pub(super) fn paint_collisions(painter: &egui::Painter, rect: Rect, camera: &Camera, view: BoardView<'_>, state: &State, hidden: &BTreeSet<String>) {
    let Some(collisions) = state.routing_collisions() else { return };
    let dragged = state.displayed_drag_paths();
    let (paths, moved_vias) = state.displacements();
    let (tracks, vias) = (view.tracks(), view.vias());
    let color = pcbcraft_chrome::canvas_scheme::active().collision;
    for id in collisions.iter().filter_map(|address| Uuid::try_parse(address).ok()) {
        if let Ok(index) = tracks.binary_search_by_key(&id, |track| track.id) {
            let track = &tracks[index];
            if !hidden.contains(&track.layer.to_string()) {
                let stroke = |start, end| {
                    pcbcraft_chrome::board::track(
                        painter,
                        [camera.screen(start, rect), camera.screen(end, rect)],
                        width_px(camera, rect, track.width_nm),
                        color,
                        false,
                        false,
                    )
                };
                if let Some(path) = paths.iter().chain(dragged).find(|r| r.track == id) {
                    for leg in path.points.windows(2) {
                        stroke(leg[0], leg[1]);
                    }
                } else {
                    stroke(track.start, track.end);
                }
            }
        } else if let Ok(index) = vias.binary_search_by_key(&id, |via| via.id) {
            let via = &vias[index];
            pcbcraft_chrome::board::collision_via(
                painter,
                camera.screen(moved_vias.iter().find(|v| v.via == id).map_or(via.at, |v| v.at), rect),
                width_px(camera, rect, via.diameter_nm) / 2.,
                width_px(camera, rect, via.drill_nm) / 2.,
            );
        }
    }
}

/// A release can be inside the canvas rectangle but over a floating card.
fn pointer_over_canvas(response: &Response, position: Pos2) -> bool {
    let ctx = &response.ctx;
    let global = ctx.layer_transform_to_global(response.layer_id).map_or(position, |transform| transform * position);
    response.interact_rect.contains(position) && ctx.layer_id_at(global) == Some(response.layer_id)
}

/// The armed pair, track group or tune tool owns its preview before single-track planning runs.
/// Resolve requests before copper painting, keeping displaced originals and replacement
/// paths in the same frame. Cold work stays in the bounded snapshot queue. `connectivity` names
/// the nets of copper for the tune tool's pairs and matching groups.
#[allow(clippy::too_many_arguments)]
pub(super) fn prepare_preview(
    response: &Response,
    camera: &Camera,
    view: BoardView<'_>,
    state: &mut State,
    active: Option<&str>,
    routing: RoutingPreferences,
    appearance: &Appearance,
    connectivity: Option<&Connectivity>,
    hatch: bool,
) {
    if state.tune.tool {
        tune::prepare_preview(response, camera, view, state, active, connectivity);
        return;
    }
    if state.pair.tool {
        pair::prepare_preview(response, camera, view, state, active, hatch);
        return;
    }
    if state.bundle.tool {
        bundle::prepare_preview(response, camera, view, state, active, hatch);
        return;
    }
    if state.radius.active && !state.radius.approaching() {
        return;
    }
    if !state.radius.active {
        state.preview_target = None;
        state.lined_up = [None; 2];
    }
    let rect = response.rect;
    if let Some(draft) = &mut state.draft {
        draft.refresh_net(connectivity);
    }
    let Some(draft) = &state.draft else {
        return;
    };
    if !state.radius.active {
        if let Some(pointer) = menu_anchor(response).or_else(|| response.hover_pos()).filter(|p| rect.contains(*p)) {
            let layer = draft.layer.clone();
            let snap_to_grid = !response.ctx.input(|input| input.modifiers.ctrl);
            let (candidate, centres) = draft_target(state.snap_draft(), pointer, camera, rect, view, (&layer, snap_to_grid), connectivity);
            let snapped = state.snap_route_target(candidate, pointer, camera, rect, &layer, connectivity);
            state.last_preview_net = RouteNet::from_contact(snapped.contact.as_ref(), connectivity);
            let at = snapped.point;
            state.preview_target = Some((at, snapped.contact.is_some()));
            state.lined_up = if snapped.contact.is_none() { centres } else { [None; 2] };
            state.planning.last_preview = Some((at, snapped.contact.is_some()));
            if let Some(draft) = &state.draft {
                state.planning.request(draft, view.target, at, state.bend(), (state.width_nm, state.via_diameter_nm, state.via_drill_nm), None);
            }
        } else if !state.planning.committing() {
            return;
        }
    }
    if let Some(draft) = &state.draft {
        let Some(path) = state.planning.current_path() else {
            if !state.preparation.committing() {
                state.preparation.cancel();
            }
            return;
        };
        // Validation targets the current request even when the painter retains an older tail.
        let changes = draft.changes_for_path(path.len(), state.planning.via_layer());
        if let Some(plan) = state.planning.current_plan()
            && (2..=MAX_PATH_POINTS).contains(&path.len())
            && Some(draft.layer.as_str()) == active
        {
            let mut params = json!({"board":view.target.board,"layer":draft.start,"width_nm":state.width_nm,"points":path,"expected_revision":draft.source.revision});
            if let Some(widths) = draft.widths(path.len(), state.width_nm, plan.narrowed) {
                params["segment_widths_nm"] = json!(widths);
            }
            if draft.mode != Mode::Walkaround || !plan.replacements.is_empty() || !plan.via_moves.is_empty() {
                params["replacements"] = json!(plan.replacements);
                if !plan.via_moves.is_empty() {
                    params["via_moves"] = json!(plan.via_moves);
                }
                params["merge_same_net"] = json!(draft.merge_same_net);
            }
            if !changes.is_empty() {
                params["layer_changes"] = json!(changes.iter().map(|(at, layer)| json!({"at":at,"layer":layer})).collect::<Vec<_>>());
                params["via_diameter_nm"] = json!(state.via_diameter_nm);
                params["via_drill_nm"] = json!(state.via_drill_nm);
            }
            if let Some(radius_nm) = state.corner_radius.requested() {
                params["corner_radius_nm"] = json!(radius_nm);
            }
            let remove_loops_modifier = state
                .planning
                .pending_modifier()
                .unwrap_or_else(|| routing.modifier_loop_removal && response.ctx.input(|i| routing.remove_loops_modifier.matches(i.modifiers)));
            // A captured click can outlive the hover, or the planner can stop short of it.
            let (remove_loops, remove_vias) = if state.planning.committing() {
                draft.pending_cleanup(&path, remove_loops_modifier, state.planning.deferred_finish())
            } else {
                let destination = state.preview_target.filter(|(at, contact)| *contact && Some(at) == path.last()).and(state.last_preview_net.net_id);
                let net_override =
                    draft.route_net.net_id.or(destination).map_or(NetLoopOverride::Default, |net| appearance.net_loop_override(view.target, net));
                effective_loop_removal(routing, net_override, remove_loops_modifier)
            };
            apply_loop_params(&mut params, remove_loops, remove_vias);
            let edit = if state.planning.deferred_finish().is_some() {
                // Replay the captured click exactly as adoption will, before applying Enter.
                let mut landed = draft.clone();
                landed.adopt_path(path, state.width_nm, plan.narrowed);
                landed.route_command(params, remove_loops_modifier)
            } else {
                draft.route_command(params, remove_loops_modifier && !state.radius.approaching() && path.len() == draft.points.len())
            };
            if state.preparation.request(edit, active.map(str::to_owned), (state.width_nm, state.via_diameter_nm, state.via_drill_nm), false).is_ok()
            {
                state.planning.mark_preparation_requested();
            }
            if let Some(generation) = state.preparation.ready_generation()
                && state.reduced_corners.0 != Some(generation)
            {
                state.reduced_corners = (Some(generation), state.preparation.ready_reduced_corners().unwrap_or_default());
            }
        } else if !state.preparation.committing() {
            state.preparation.cancel();
        }
    }
}

/// Partition of an active route draft into three paint groups so follow-up preview styles
/// (such as hatched unconfirmed previews) can style each group independently:
/// - `fixed`: already-placed segments and vias (`draft.points`)
/// - `active_preview`: unconfirmed preview section(s) (and any via at their end) that click will place
/// - `deferred_tail`: unconfirmed preview sections (and any trailing previewed via) that will not be placed on click
#[derive(Clone, Debug, PartialEq, Eq)]
struct DraftPaintGroups {
    fixed_segments: std::ops::Range<usize>,
    active_preview_segments: std::ops::Range<usize>,
    deferred_tail_segments: std::ops::Range<usize>,
    fixed_vias: Vec<usize>,
    active_preview_vias: Vec<usize>,
    deferred_tail_vias: Vec<usize>,
}

impl DraftPaintGroups {
    fn new(fixed_points: usize, total_points: usize, changes: &[(usize, String)], dim_tail: bool) -> Self {
        let total_segments = total_points.saturating_sub(1);
        let fixed_segments = fixed_points.saturating_sub(1).min(total_segments);
        let active_end = if dim_tail { (fixed_segments + 1).min(total_segments) } else { total_segments };
        let mut fixed_vias = Vec::new();
        let mut active_preview_vias = Vec::new();
        let mut deferred_tail_vias = Vec::new();
        for &(index, _) in changes {
            if index >= total_points {
                continue;
            }
            if index <= fixed_segments {
                fixed_vias.push(index);
            } else if index <= active_end {
                active_preview_vias.push(index);
            } else {
                deferred_tail_vias.push(index);
            }
        }
        Self {
            fixed_segments: 0..fixed_segments,
            active_preview_segments: fixed_segments..active_end,
            deferred_tail_segments: active_end..total_segments,
            fixed_vias,
            active_preview_vias,
            deferred_tail_vias,
        }
    }
}

/// The lines to draw for a range of segments of a route with rounded corners, each with the index of
/// its first segment.
type RoundedLines<'a> = dyn Fn(std::ops::Range<usize>) -> Vec<(usize, Vec<Pos2>)> + 'a;

/// Paint one draft's clearance envelopes, copper segments and vias split cleanly across:
/// (a) already-fixed segments (`draft.points`), (b) active-commit preview section(s), and
/// (c) deferred/unplaced tail sections (rendered at reduced opacity when `dim_tail` is true).
/// When `hatch_unconfirmed_previews` is true, already-fixed segments/vias render solid, active
/// click-to-commit segments/vias render hatched, and deferred tail segments/vias render dimmed
/// without hatching. When false, legacy preview rendering is preserved verbatim.
/// With rounded corners, `rounded` gives the lines to draw for a range of segments instead, each
/// with the index of its first segment.
#[allow(clippy::too_many_arguments)]
fn paint_draft_groups(
    painter: &egui::Painter,
    (path, rounded): (&[Pos2], Option<&RoundedLines>),
    layers: &[&str],
    changes: &[(usize, String)],
    fixed_points: usize,
    width_at: impl Fn(usize) -> f32,
    clearance: f32,
    via_width: f32,
    via_drill: f32,
    dim_tail: bool,
    hatch_unconfirmed_previews: bool,
    color_of: impl Fn(&str) -> egui::Color32,
) {
    use pcbcraft_chrome::board::PreviewState;
    let groups = DraftPaintGroups::new(fixed_points, path.len(), changes, dim_tail);
    let deferred = pcbcraft_chrome::board::deferred_preview_painter(painter);

    let paint_clearance_group = |p: &egui::Painter, segments: std::ops::Range<usize>, vias: &[usize]| {
        if let Some(lines) = rounded {
            let end = segments.end;
            let mut paths = lines(segments).into_iter().peekable();
            while let Some((first, line)) = paths.next() {
                let last = paths.peek().map_or(end, |(next, _)| *next);
                // At a sharp split the incoming span owns the cap. A rounded
                // split ends at the tangent instead of the original vertex.
                let cap_end = last + 1 == path.len() || line.last() == path.get(last);
                pcbcraft_chrome::board::routing_path_section(
                    p,
                    line,
                    width_at(first),
                    Some(clearance),
                    color_of(layers[first]),
                    [first == 0, cap_end],
                );
            }
        } else {
            for index in segments {
                pcbcraft_chrome::board::routing_clearance(p, [path[index], path[index + 1]], width_at(index), clearance);
            }
        }
        for &index in vias {
            pcbcraft_chrome::board::routing_clearance(p, [path[index]; 2], via_width.max(4.0), clearance);
        }
    };
    paint_clearance_group(&deferred, groups.deferred_tail_segments.clone(), &groups.deferred_tail_vias);
    paint_clearance_group(painter, groups.active_preview_segments.clone(), &groups.active_preview_vias);
    paint_clearance_group(painter, groups.fixed_segments.clone(), &groups.fixed_vias);

    let paint_copper_group = |p: &egui::Painter, segments: std::ops::Range<usize>, vias: &[usize], preview: bool, state: PreviewState| {
        if let Some(lines) = rounded {
            let end = segments.end;
            let mut paths = lines(segments).into_iter().peekable();
            while let Some((first, line)) = paths.next() {
                let last = paths.peek().map_or(end, |(next, _)| *next);
                // At a sharp split the incoming span owns the cap. A rounded
                // split ends at the tangent instead of the original vertex.
                let cap_end = last + 1 == path.len() || line.last() == path.get(last);
                if state == PreviewState::CommitHatched {
                    pcbcraft_chrome::preview_style::hatched_polyline(p, &line, false, width_at(first), color_of(layers[first]));
                } else {
                    let dimmed = pcbcraft_chrome::board::deferred_preview_painter(p);
                    let p = if state == PreviewState::DeferredDimmed { &dimmed } else { p };
                    pcbcraft_chrome::board::routing_path_section(p, line, width_at(first), None, color_of(layers[first]), [first == 0, cap_end]);
                }
            }
        } else {
            for index in segments {
                pcbcraft_chrome::board::track_with_state(
                    p,
                    [path[index], path[index + 1]],
                    width_at(index),
                    color_of(layers[index]),
                    false,
                    preview,
                    state,
                );
            }
        }
        for &index in vias {
            pcbcraft_chrome::board::via_with_state(p, path[index], via_width / 2., via_drill / 2., false, preview, None, state);
        }
    };
    paint_copper_group(painter, groups.deferred_tail_segments, &groups.deferred_tail_vias, true, PreviewState::DeferredDimmed);
    paint_copper_group(painter, groups.active_preview_segments, &groups.active_preview_vias, true, PreviewState::commit(hatch_unconfirmed_previews));
    paint_copper_group(painter, groups.fixed_segments, &groups.fixed_vias, true, PreviewState::Solid);
}

/// Active canvas pointer driving route-draft visibility, anchored while a context menu is open.
fn draft_pointer(response: &Response) -> Option<Pos2> {
    menu_anchor(response).or_else(|| response.hover_pos()).filter(|point| response.rect.contains(*point))
}

/// Preview routing or standalone via placement while the tool owns the hovered canvas. Routing
/// replaces the system pointer with a live crosshair and marks the target used by the route leg.
/// While the menu is open the preview stays at its opening point and the system pointer returns.
/// Hovering the status-bar Place next section button keeps the draft preview visible with tail
/// sections dimmed while leaving the pointer outside the canvas unhidden.
/// Paint the clearance envelope behind the draft copper at the same width used by DRC.
/// A single track's draft retains its layer color while preparation is pending; readiness is
/// status, not a different copper material that flashes on every pointer change. Validation uses
/// the current reached path and its endpoint via, independently of the retained display preview.
/// The pair tool shows the tracks of its last validated request instead, dimmed while a newer one
/// is pending or was refused (see [`pair::paint`]).
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_draft(
    painter: &egui::Painter,
    response: &Response,
    camera: &Camera,
    view: BoardView<'_>,
    state: &mut State,
    active: Option<&str>,
    appearance: &Appearance,
    connectivity: Option<&Connectivity>,
    hatch_unconfirmed_previews: bool,
) {
    if state.pair.tool {
        pair::paint(painter, response, camera, view, state, appearance, hatch_unconfirmed_previews);
        return;
    }
    if state.bundle.tool {
        bundle::paint(painter, response, camera, view, state, active, appearance, hatch_unconfirmed_previews);
        return;
    }
    if state.tune.tool {
        tune::paint(painter, response, camera, view, state, appearance);
        return;
    }
    if state.radius.active {
        radius::paint(painter, response, camera, view, state, appearance, hatch_unconfirmed_previews);
        if !state.radius.approaching() && state.draft.is_none() {
            return;
        }
    }
    let rect = response.rect;
    let menu_anchor = menu_anchor(response);
    let pointer = draft_pointer(response);
    if state.via_tool {
        let Some(pointer) = pointer else { return };
        let at = camera.screen(copper_target(pointer, camera, rect, view), rect);
        pcbcraft_chrome::board::via_with_state(
            painter,
            at,
            width_px(camera, rect, state.via_diameter_nm) / 2.,
            width_px(camera, rect, state.via_drill_nm) / 2.,
            false,
            true,
            None,
            pcbcraft_chrome::board::PreviewState::commit(hatch_unconfirmed_previews),
        );
        pcbcraft_chrome::board::drawing_target(painter, at);
        return;
    }
    if pointer.is_none() && !state.route_draft_visible(response) {
        return;
    }
    let Some(layer) = state.draft.as_ref().map(|draft| draft.layer.as_str()).or(active.filter(|_| state.tool)) else { return };
    let layer = layer.to_owned();
    let cursor_target = pointer.map(|pointer| {
        let (at, contacted) = state.preview_target.filter(|_| state.draft.is_some()).unwrap_or_else(|| {
            let snap_to_grid = !painter.ctx().input(|input| input.modifiers.ctrl);
            let (candidate, _) = draft_target(state.snap_draft(), pointer, camera, rect, view, (&layer, snap_to_grid), connectivity);
            let snapped = state.snap_route_target(candidate, pointer, camera, rect, &layer, connectivity);
            (snapped.point, snapped.contact.is_some())
        });
        (pointer, at, contacted)
    });
    if let Some(draft) = &state.draft {
        let route = draft.displayed_route(&state.planning, state.width_nm);
        let layers = route.layers();
        let rounded = state.corner_radius.requested().map(|_| {
            state.rounded(&route.path, &layers, route.widths.as_deref(), 250_000. / f64::from(width_px(camera, rect, 1_000_000).max(0.001)))
        });
        let lines = rounded.as_ref().map(|rounded| {
            move |part: std::ops::Range<usize>| -> Vec<(usize, Vec<Pos2>)> {
                let screen = |line: Vec<Point>| line.into_iter().map(|at| camera.screen(at, rect)).collect();
                rounded.lines(part).into_iter().map(|(first, line)| (first, screen(line))).collect()
            }
        });
        let path: Vec<_> = route.path.iter().map(|&point| camera.screen(point, rect)).collect();
        let width_at = |i: usize| width_px(camera, rect, route.width_at(i));
        let clearance = width_px(camera, rect, draft.clearance_nm);
        let via_width = width_px(camera, rect, state.via_diameter_nm);
        let via_drill = width_px(camera, rect, state.via_drill_nm);
        let dim_tail = state.first_only();
        let lines = lines.as_ref().map(|lines| lines as &RoundedLines);
        paint_draft_groups(
            painter,
            (&path, lines),
            &layers,
            &route.changes,
            draft.points.len(),
            width_at,
            clearance,
            via_width,
            via_drill,
            dim_tail,
            hatch_unconfirmed_previews,
            |layer| layer_color(view, appearance, layer),
        );
    }
    if menu_anchor.is_none()
        && let Some((pointer, at, contacted)) = cursor_target
    {
        for points in state.alignment(response) {
            pcbcraft_chrome::board::drawing_alignment(painter, points.map(|point| camera.screen(point, rect)));
        }
        painter.ctx().set_cursor_icon(egui::CursorIcon::None);
        pcbcraft_chrome::cursor::track(painter, pointer, camera.screen(at, rect), contacted);
        state.note.paint(painter, pointer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn shove_replacements_compare_geometry_and_preserve_the_fixed_prefix() {
        use pcbcraft_chrome::board::PreviewState::*;
        let replacement = |id, x_nm| Replacement { track: Uuid::from_u128(id), points: vec![Point { x_nm, y_nm: 0 }] };
        let fixed = [replacement(1, 1)];
        let now = [replacement(1, 1), replacement(2, 2)];
        let full = [replacement(1, 1), replacement(2, 3), replacement(3, 4)];
        let ink = shove_ink(&full, &now, &fixed, |r| r.track, true);
        assert_eq!(ink[&full[0].track], [(&now[0], Solid)]);
        assert_eq!(ink[&full[1].track], [(&full[1], DeferredDimmed), (&now[1], CommitHatched)]);
        assert_eq!(ink[&full[2].track], [(&full[2], DeferredDimmed)]);
    }

    #[test]
    fn large_arc_clips_to_visible_sweep_in_both_directions() {
        use std::f64::consts::{FRAC_PI_2, PI};
        let rect = Rect::from_min_max(egui::pos2(-2., 0.), egui::pos2(400., 400.));
        let center = egui::pos2(-1_000_000., 200.);
        for direction in [1., -1.] {
            let ranges = visible_arc_ranges(center, 1_000_000., -direction * FRAC_PI_2, direction * PI, rect);
            let [[start, end]] = ranges.as_slice() else { panic!("expected one visible arc interval") };
            assert!(start < &FRAC_PI_2 && end > &FRAC_PI_2);
            assert!(end - start < 0.001);
        }
        assert!(visible_arc_ranges(center, 1_000_000., FRAC_PI_2, PI, rect).is_empty());
    }

    /// At high zoom a small crossing box still meets the curve itself, and nothing beside it.
    #[test]
    fn a_small_box_on_a_large_zoomed_arc_picks_it() {
        const RADIUS: f64 = 100_000_000.;
        let arc: ArcTrack = serde_json::from_value(json!({"id":Uuid::from_u128(1),"layer":Uuid::from_u128(2),"width_nm":100_000,
            "center":{"x_nm":0,"y_nm":0},"start":{"x_nm":100_000_000,"y_nm":0},"end":{"x_nm":0,"y_nm":-100_000_000},"direction":"clockwise"}))
        .unwrap();
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(800., 600.));
        let at = |radius: f64| {
            let angle = 1.58_f64;
            Point { x_nm: (radius * angle.cos()) as i64, y_nm: (radius * angle.sin()) as i64 }
        };
        let mut camera = Camera::default();
        camera.center_on(at(RADIUS));
        camera.set_zoom(128.);
        let boxed = |radius: f64, crossing: bool| {
            arc_in_box(&arc, &camera, rect, Rect::from_center_size(camera.screen(at(radius), rect), egui::vec2(10., 10.)), crossing)
        };
        assert!(boxed(RADIUS, true));
        assert!(!boxed(RADIUS, false), "a window box must contain the whole arc");
        assert!(!boxed(RADIUS * 0.99, true) && !boxed(RADIUS * 1.01, true));
        assert!(arc_in_box(&arc, &camera, rect, Rect::EVERYTHING, false));
    }

    /// The frame keeper must not probe a disabled kind or scan an enabled kind's sorted slice.
    #[test]
    fn frame_selection_probes_only_enabled_copper_by_id() {
        let copper: Vec<_> = (1..=4096).map(Uuid::from_u128).collect();
        let probes = Cell::new(0);
        let permissions = Cell::new(0);
        let keep = |id, enabled| {
            probes.set(0);
            permissions.set(0);
            selected_copper_is_selectable(
                &id,
                copper.as_slice(),
                enabled,
                |item| {
                    probes.set(probes.get() + 1);
                    *item
                },
                |item| {
                    permissions.set(permissions.get() + 1);
                    *item != Uuid::from_u128(4095)
                },
            )
        };

        assert!(!keep(Uuid::from_u128(4096), false));
        assert_eq!((probes.get(), permissions.get()), (0, 0), "a disabled kind must not be traversed");
        assert!(keep(Uuid::from_u128(4096), true));
        assert!((1..=16).contains(&probes.get()));
        assert_eq!(permissions.get(), 1);
        assert!(!keep(Uuid::from_u128(4095), true), "an existing item can be disallowed");
        assert!((1..=16).contains(&probes.get()));
        assert_eq!(permissions.get(), 1);
        assert!(!keep(Uuid::from_u128(4097), true), "an ID can belong to the other kind");
        assert!((1..=16).contains(&probes.get()));
        assert_eq!(permissions.get(), 0);
    }

    #[test]
    fn route_pick_rejects_empty_corners_of_rotated_pad_bounds() {
        let mut session = pcbcraft_engine::Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        for (command, mut params) in [
            (pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0})),
            (pcbcraft_engine::PLACE_FOOTPRINT, json!({"symbol":"symbol-2","definition":"header-1x02-254","pin_1_pad":1,"x_nm":0,"y_nm":0})),
            (pcbcraft_engine::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true})),
            (pcbcraft_engine::SET_FOOTPRINT_TRANSFORM, json!({"footprint":"footprint-3","x_nm":0,"y_nm":0,"rotation":45})),
        ] {
            params["expected_revision"] = json!(session.revision());
            session.apply(command, &params).unwrap();
        }
        let view = session.project().unwrap().boards().next().unwrap();
        let footprint = view.footprints().next().unwrap();
        let pad = &footprint.pads[0];
        let Some(CopperLayers::Resolved { layers, .. }) = &pad.copper_layers else { panic!("expected physical layers") };
        let layer = layers[0];
        let land = pad.copper_land_on(layer).unwrap();
        let mut camera = Camera::default();
        camera.set_zoom(4.);
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(1000., 800.));
        let corners = land.corners.map(|corner| camera.screen(corner, rect));
        let bounds = Rect::from_points(&corners);
        let edge = bounds.right_top() - egui::vec2(1., -1.);
        assert!(edge.distance(camera.screen(land.center, rect)) > SNAP_PX);
        assert!(!land.contains_point(camera.unsnapped(edge, rect)));
        assert!(route_target(edge, &camera, rect, view, &layer.to_string(), false, false, None, None).contact.is_none());
        let center = camera.screen(land.center, rect);
        assert!(matches!(
            route_target(center, &camera, rect, view, &layer.to_string(), false, false, None, None).contact,
            Some(RouteContact::Pad { .. })
        ));
    }

    /// #1883: with Bottom active, a click on a front-only SMD pad starts on Top from the pad's
    /// contact instead of a free Bottom point under it. A pad with copper on the active layer, or
    /// whose only copper layer is hidden, keeps the ordinary start.
    #[test]
    fn a_route_started_on_a_pad_without_active_copper_starts_on_the_pad_layer() {
        let mut session = pcbcraft_engine::Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        let documents = pcbcraft_engine::library::sources::Documents::from([
            ("library.json".into(), include_str!("../../../examples/native-parts/library.json").into()),
            ("footprints/resistor-0603.json".into(), include_str!("../../../examples/native-parts/footprints/resistor-0603.json").into()),
        ]);
        session.execute("library.load_source", &json!({"source":"resistor-0603","documents":documents})).unwrap();
        session.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        let component = session.project().unwrap().components().last().unwrap().id();
        for (command, params) in [
            (
                pcbcraft_engine::ASSIGN_FOOTPRINT,
                json!({"component":component,"library":"parts-demo","definition":"resistor-0603","definition_revision":1,"mapping":{"1":"1","2":"2"}}),
            ),
            (pcbcraft_engine::PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":0,"y_nm":0})),
            (pcbcraft_engine::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true})),
        ] {
            let mut params = params;
            params["expected_revision"] = json!(session.revision());
            session.apply(command, &params).unwrap();
        }
        let view = session.project().unwrap().boards().next().unwrap();
        let copper =
            |side| view.setup().unwrap().layers().iter().find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(side)).unwrap().id;
        let (top, bottom) = (copper(Side::Front), copper(Side::Back));
        let pad = view.footprints().next().unwrap().pads.into_iter().next().unwrap();
        assert!(pad.copper_land_on(bottom).is_none(), "the fixture pad is front-only");
        let contact = pad.contact_on(top).unwrap();
        let mut camera = Camera::default();
        camera.set_zoom(4.);
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(1000., 800.));
        let pointer = camera.screen(contact, rect);
        let none = BTreeSet::new();
        assert!(
            route_target(pointer, &camera, rect, view, &bottom.to_string(), false, true, None, None).contact.is_none(),
            "Bottom has no copper here"
        );

        let (layer, at, start) = other_layer_pad_start(pointer, &camera, rect, view, &bottom.to_string(), &none).unwrap().unwrap();
        assert_eq!(layer, top.to_string());
        assert_eq!(at, contact);
        assert!(matches!(start, RouteContact::Pad { ref number, .. } if *number == pad.number));

        assert!(other_layer_pad_start(pointer, &camera, rect, view, &top.to_string(), &none).unwrap().is_none(), "Top copper starts normally");
        let top_hidden = BTreeSet::from([top.to_string()]);
        assert!(other_layer_pad_start(pointer, &camera, rect, view, &bottom.to_string(), &top_hidden).unwrap().is_none());
        let far = pointer + egui::vec2(10. * SNAP_PX, 10. * SNAP_PX);
        assert!(other_layer_pad_start(far, &camera, rect, view, &bottom.to_string(), &none).unwrap().is_none());
    }

    /// A pad with copper on one other visible layer starts there; on several, the start is
    /// refused with a notice that names the active layer and the pad's layers.
    #[test]
    fn a_pad_start_layer_is_chosen_only_when_it_is_unambiguous() {
        let at = Point { x_nm: 1, y_nm: 2 };
        assert_eq!(pad_start_layer(&[], "Bottom"), Ok(None));
        assert_eq!(pad_start_layer(&[("top".into(), "Top", at)], "Bottom"), Ok(Some(("top".into(), at))));
        let error = pad_start_layer(&[("top".into(), "Top", at), ("in1".into(), "Inner 1", at)], "Bottom").unwrap_err();
        assert!(error.contains("no copper on Bottom") && error.contains("Top, Inner 1"), "{error}");
    }

    /// Point targets hold through the release band; layer changes release the latch.
    #[test]
    fn magnetic_route_target_has_pickup_and_release_hysteresis() {
        let camera = Camera::default();
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(1000., 800.));
        let a = Point { x_nm: 0, y_nm: 0 };
        let b = Point { x_nm: 1_000_000, y_nm: 0 };
        let at = camera.screen(a, rect);
        let mut state = State::default();
        let pad = |net| Some(RouteContact::Pad { net, membership: None, footprint: "footprint-1".into(), number: "1".into() });
        state.snap_target((a, pad(Some("Net A".into()))), at, &camera, rect, "front");
        assert_eq!(state.snap_target((b, None), at + egui::vec2(10., 0.), &camera, rect, "front").0, a);
        assert_eq!(state.snap_target((b, None), at + egui::vec2(13., 0.), &camera, rect, "front").0, b);
        state.snap_target((a, pad(None)), at, &camera, rect, "front");
        assert_eq!(state.snap_target((b, None), at, &camera, rect, "back").0, b);
        state.snap_target((a, pad(None)), at, &camera, rect, "front");
        state.escape();
        assert_eq!(state.snap_target((b, None), at, &camera, rect, "front").0, b);
        let mut session = pcbcraft_engine::Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        let mut view = crate::editor_view::EditorView::new(crate::editor_view::ViewId(10));
        view.bind_opened_project(&session);
        state.sync_snap_source(view.input(&session));
        state.snap_target((a, pad(None)), at, &camera, rect, "front");
        session.apply("project.rename", &json!({"name":"Changed while hovering"})).unwrap();
        state.sync_snap_source(view.input(&session));
        assert_eq!(state.snap_target((b, None), at, &camera, rect, "front").0, b);
    }

    /// Board transitions reset local sizes without authored rules; initial synchronization and
    /// ordinary edits on the same board preserve an explicitly selected upcoming size.
    #[test]
    fn board_target_changes_reset_sizes_and_same_board_edits_preserve_choices() {
        let mut first = pcbcraft_engine::Session::default();
        let mut second = pcbcraft_engine::Session::default();
        for session in [&mut first, &mut second] {
            session.apply("project.new", &json!({"create_board":true})).unwrap();
        }
        let mut state = State { width_nm: 750_000, via_diameter_nm: 800_000, via_drill_nm: 400_000, ..Default::default() };
        let target = first.project().unwrap().board_target().unwrap();
        state.sync_rules(first.project().unwrap().board_view(target).unwrap());
        assert_eq!((state.width_nm, state.via_diameter_nm, state.via_drill_nm), (750_000, 800_000, 400_000));
        first.apply("project.rename", &json!({"name":"Same board"})).unwrap();
        state.sync_rules(first.project().unwrap().board_view(target).unwrap());
        assert_eq!((state.width_nm, state.via_diameter_nm, state.via_drill_nm), (750_000, 800_000, 400_000));
        let target = second.project().unwrap().board_target().unwrap();
        state.sync_rules(second.project().unwrap().board_view(target).unwrap());
        assert_eq!((state.width_nm, state.via_diameter_nm, state.via_drill_nm), (DEFAULT_WIDTH_NM, DEFAULT_VIA_DIAMETER_NM, DEFAULT_VIA_DRILL_NM));
        state.width_nm = 500_000;
        state.sync_rules(second.project().unwrap().board_view(target).unwrap());
        assert_eq!(state.width_nm, 500_000);
    }

    /// Legs are straight when aligned or exactly diagonal, and otherwise turn once at 45°.
    #[test]
    fn posture_legs_turn_once() {
        let [straight, diagonal] = [false, true].map(|flipped| planning::Bend { posture: Posture::Diagonal, flipped });
        let p = |x, y| Point { x_nm: x, y_nm: y };
        assert_eq!(leg(p(0, 0), p(10, 0), straight), vec![p(10, 0)]);
        assert_eq!(leg(p(0, 0), p(10, 10), straight), vec![p(10, 10)]);
        assert_eq!(leg(p(0, 0), p(10, 4), straight), vec![p(6, 0), p(10, 4)]);
        assert_eq!(leg(p(0, 0), p(10, 4), diagonal), vec![p(4, 4), p(10, 4)]);
        assert_eq!(leg(p(0, 0), p(-3, -10), straight), vec![p(0, -7), p(-3, -10)]);
        assert_eq!(extended(&[p(0, 0)], p(0, 0), straight), vec![p(0, 0)], "a repeated click adds nothing");
        let [across, down] = [false, true].map(|flipped| planning::Bend { posture: Posture::Orthogonal, flipped });
        assert_eq!(leg(p(0, 0), p(10, 4), across), vec![p(10, 0), p(10, 4)]);
        assert_eq!(leg(p(0, 0), p(-10, 10), down), vec![p(0, 10), p(-10, 10)]);
        assert_eq!(leg(p(0, 0), p(0, 10), across), vec![p(0, 10)]);
    }

    /// A refused route start names the width and the copper in the way, so the user does not
    /// chase another start point that cannot work either.
    #[test]
    fn blocked_start_message_names_the_width_and_blocker() {
        assert_eq!(
            State::blocked_start_message("footprint-601:1", 250_000, pcbcraft_chrome::units::Unit::Mm),
            "Track start is blocked: a 0.25 mm track would be too close to footprint-601:1. Narrow the track, lower the clearance, or start from another point."
        );
        assert_eq!(
            State::blocked_start_message("", 150_000, pcbcraft_chrome::units::Unit::Mil),
            "Track start is blocked: a 5.9055 mil track cannot leave this point. Narrow the track, lower the clearance, or start from another point."
        );
    }

    /// Each segment takes the layer of the most recent via at or before its start vertex.
    #[test]
    fn segments_follow_their_layer_changes() {
        let changes = vec![(1, "bottom".to_owned()), (3, "top".to_owned())];
        assert_eq!(segment_layers("top", &changes, 5), vec!["top", "bottom", "bottom", "top"]);
        assert_eq!(segment_layers("top", &changes, 1), Vec::<&str>::new());
    }

    /// Draft painting separates fixed segments, active-commit preview sections, and dimmed tail
    /// sections (including clearance bands and trailing previewed vias after section 1).
    #[test]
    fn draft_paint_groups_separate_fixed_active_preview_and_dimmed_tail_vias() {
        let changes = vec![(1, "bottom".to_owned()), (2, "top".to_owned()), (4, "bottom".to_owned())];
        let full = DraftPaintGroups::new(2, 5, &changes, false);
        assert_eq!(full.fixed_segments, 0..1);
        assert_eq!(full.active_preview_segments, 1..4);
        assert_eq!(full.deferred_tail_segments, 4..4);
        assert_eq!(full.fixed_vias, vec![1]);
        assert_eq!(full.active_preview_vias, vec![2, 4]);
        assert!(full.deferred_tail_vias.is_empty());

        let dimmed = DraftPaintGroups::new(2, 5, &changes, true);
        assert_eq!(dimmed.fixed_segments, 0..1);
        assert_eq!(dimmed.active_preview_segments, 1..2);
        assert_eq!(dimmed.deferred_tail_segments, 2..4);
        assert_eq!(dimmed.fixed_vias, vec![1]);
        assert_eq!(dimmed.active_preview_vias, vec![2]);
        assert_eq!(dimmed.deferred_tail_vias, vec![4]);

        let ctx = egui::Context::default();
        pcbcraft_chrome::install(&ctx);
        let path = [egui::pos2(10.0, 10.0), egui::pos2(40.0, 10.0), egui::pos2(70.0, 10.0), egui::pos2(100.0, 40.0), egui::pos2(140.0, 40.0)];
        let layers = segment_layers("top", &changes, path.len());
        let color = pcbcraft_chrome::canvas_scheme::active().copper_front;
        let full_track = pcbcraft_chrome::board::copper_emphasis(color, Some(true));
        let dim_track = full_track.gamma_multiply(pcbcraft_chrome::board::DEFERRED_PREVIEW_OPACITY);
        let full_via = pcbcraft_chrome::canvas_scheme::active().route_preview.gamma_multiply(0.6);
        let dim_via = full_via.gamma_multiply(pcbcraft_chrome::board::DEFERRED_PREVIEW_OPACITY);
        let full_clearance = pcbcraft_chrome::canvas_scheme::active().text.gamma_multiply(0.19);
        let dim_clearance = full_clearance.gamma_multiply(pcbcraft_chrome::board::DEFERRED_PREVIEW_OPACITY);

        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let painter = ui.painter();
            paint_draft_groups(painter, (&path, None), &layers, &changes, 2, |_| 4.0, 4.0, 10.0, 5.0, true, false, |_| color);
        });
        output.textures_delta.clear();
        let segment_color = |a: Pos2, b: Pos2| {
            output.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::LineSegment { points, stroke } if points[0].distance(a) < 0.01 && points[1].distance(b) < 0.01 => Some(stroke.color),
                _ => None,
            })
        };
        assert_eq!(segment_color(path[0], path[1]), Some(full_track), "fixed segment stays full visibility");
        assert_eq!(segment_color(path[1], path[2]), Some(full_track), "section 1 stays full visibility");
        assert_eq!(segment_color(path[2], path[3]), Some(dim_track), "section 2 drops to deferred opacity");
        assert_eq!(segment_color(path[3], path[4]), Some(dim_track), "section 3 drops to deferred opacity");

        let via_color = |center: Pos2| {
            output.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Circle(circle) if circle.center.distance(center) < 0.01 && (circle.radius - 5.0).abs() < 0.01 => Some(circle.fill),
                _ => None,
            })
        };
        assert_eq!(via_color(path[1]), Some(full_via), "fixed via stays full visibility");
        assert_eq!(via_color(path[2]), Some(full_via), "via at end of section 1 stays full visibility");
        assert_eq!(via_color(path[4]), Some(dim_via), "trailing previewed via after section 1 drops to deferred opacity");

        let has_via_clearance = |center: Pos2, expected: egui::Color32| {
            output.shapes.iter().any(|s| match &s.shape {
                egui::Shape::Circle(circle) if circle.center.distance(center) < 0.01 && (circle.radius - 9.0).abs() < 0.01 => circle.fill == expected,
                _ => false,
            })
        };
        assert!(has_via_clearance(path[1], full_clearance), "fixed via clearance stays full visibility");
        assert!(has_via_clearance(path[2], full_clearance), "section-1 via clearance stays full visibility");
        assert!(has_via_clearance(path[4], dim_clearance), "trailing previewed via clearance drops to deferred opacity");
    }

    /// With hatched previews enabled, fixed segments/vias render solid, the immediate click
    /// section and its via render hatched, and Shift-deferred tail sections/vias stay dimmed
    /// and unhatched.
    #[test]
    fn draft_paint_groups_render_solid_hatched_and_dimmed_when_preference_enabled() {
        let changes = vec![(1, "bottom".to_owned()), (2, "top".to_owned()), (4, "bottom".to_owned())];
        let ctx = egui::Context::default();
        pcbcraft_chrome::install(&ctx);
        let path = [egui::pos2(10.0, 20.0), egui::pos2(60.0, 20.0), egui::pos2(110.0, 20.0), egui::pos2(160.0, 60.0), egui::pos2(210.0, 60.0)];
        let layers = segment_layers("top", &changes, path.len());
        let color = pcbcraft_chrome::canvas_scheme::active().copper_front;
        let legacy_fixed = pcbcraft_chrome::board::copper_emphasis(color, Some(true));
        let through = pcbcraft_chrome::canvas_scheme::active().via;
        let legacy_fixed_via = pcbcraft_chrome::canvas_scheme::active().route_preview.gamma_multiply(0.6);
        let dim_track = legacy_fixed.gamma_multiply(pcbcraft_chrome::board::DEFERRED_PREVIEW_OPACITY);
        let dim_via = legacy_fixed_via.gamma_multiply(pcbcraft_chrome::board::DEFERRED_PREVIEW_OPACITY);

        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let painter = ui.painter().with_clip_rect(Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(300.0, 120.0)));
            paint_draft_groups(&painter, (&path, None), &layers, &changes, 2, |_| 8.0, 4.0, 12.0, 5.0, true, true, |_| color);
        });
        output.textures_delta.clear();

        let segment_color = |a: Pos2, b: Pos2| {
            output.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::LineSegment { points, stroke } if points[0].distance(a) < 0.01 && points[1].distance(b) < 0.01 => Some(stroke.color),
                _ => None,
            })
        };
        // 1. Already-fixed segment and fixed via render solid identically to OFF (unchanged).
        assert_eq!(segment_color(path[0], path[1]), Some(legacy_fixed), "fixed segment keeps identical OFF solid color");
        let solid_fixed_via = output.shapes.iter().any(|s| match &s.shape {
            egui::Shape::Circle(c) => c.center.distance(path[1]) < 0.01 && (c.radius - 6.0).abs() < 0.01 && c.fill == legacy_fixed_via,
            _ => false,
        });
        assert!(solid_fixed_via, "fixed via keeps identical OFF solid color");

        // 2. Active click-to-commit section [path[1], path[2]] renders hatched (diagonal hatch segments inside its bounds, no solid full-width line).
        assert_eq!(segment_color(path[1], path[2]), None, "active preview section is hatched, not a solid line segment");
        let active_box = Rect::from_two_pos(path[1], path[2]).expand(5.0);
        let active_hatches = output
            .shapes
            .iter()
            .filter(|s| match &s.shape {
                egui::Shape::LineSegment { points, stroke } => {
                    stroke.color == color
                        && (stroke.width - pcbcraft_chrome::preview_style::HATCH_STROKE_WIDTH).abs() < 0.05
                        && active_box.contains(points[0])
                        && active_box.contains(points[1])
                }
                _ => false,
            })
            .count();
        assert!(active_hatches >= 4, "active preview section should have diagonal hatch strokes, got {active_hatches}");

        let active_via_box = Rect::from_center_size(path[2], egui::vec2(14.0, 14.0));
        let active_via_hatches = output
            .shapes
            .iter()
            .filter(|s| match &s.shape {
                egui::Shape::LineSegment { points, stroke } => {
                    stroke.color == through
                        && (stroke.width - pcbcraft_chrome::preview_style::HATCH_STROKE_WIDTH).abs() < 0.05
                        && active_via_box.contains(points[0])
                        && active_via_box.contains(points[1])
                }
                _ => false,
            })
            .count();
        assert!(active_via_hatches >= 1, "active preview via should have diagonal hatch strokes, got {active_via_hatches}");

        // 3. Deferred tail sections and trailing via render dimmed and unhatched.
        assert_eq!(segment_color(path[2], path[3]), Some(dim_track), "deferred section 2 renders dimmed unhatched");
        assert_eq!(segment_color(path[3], path[4]), Some(dim_track), "deferred section 3 renders dimmed unhatched");
        let dim_tail_via = output.shapes.iter().any(|s| match &s.shape {
            egui::Shape::Circle(c) => c.center.distance(path[4]) < 0.01 && (c.radius - 6.0).abs() < 0.01 && c.fill == dim_via,
            _ => false,
        });
        assert!(dim_tail_via, "deferred trailing via renders dimmed unhatched");
    }

    /// Opposite-side and opposite-corner clipping must place each indicator on the inset viewport
    /// edge pointing strictly outward rather than averaging points back into the canvas interior.
    #[test]
    fn clipped_loop_removal_edge_indicators_handle_opposite_sides_and_corners() {
        let clip = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(100.0, 100.0));

        // Symmetric top and bottom clipping: two outward edge arrows (up and down), never center.
        let mut top_bottom = OffscreenRemovalEdges::default();
        top_bottom.note(clip, egui::pos2(50.0, -20.0));
        top_bottom.note(clip, egui::pos2(50.0, 120.0));
        let [left, right, top, bottom] = top_bottom.indicators(clip);
        assert!(left.is_none() && right.is_none());
        let (top_anchor, top_dir) = top.expect("top indicator");
        assert!(top_anchor.distance(egui::pos2(50.0, 10.0)) < 0.01, "got {top_anchor:?}");
        assert!(top_dir.y < -0.99 && top_dir.x.abs() < 0.01, "got {top_dir:?}");
        let (bot_anchor, bot_dir) = bottom.expect("bottom indicator");
        assert!(bot_anchor.distance(egui::pos2(50.0, 90.0)) < 0.01, "got {bot_anchor:?}");
        assert!(bot_dir.y > 0.99 && bot_dir.x.abs() < 0.01, "got {bot_dir:?}");

        // Symmetric left and right clipping.
        let mut left_right = OffscreenRemovalEdges::default();
        left_right.note(clip, egui::pos2(-20.0, 50.0));
        left_right.note(clip, egui::pos2(120.0, 50.0));
        let [left, right, top, bottom] = left_right.indicators(clip);
        assert!(top.is_none() && bottom.is_none());
        let (left_anchor, left_dir) = left.expect("left indicator");
        assert!(left_anchor.distance(egui::pos2(10.0, 50.0)) < 0.01);
        assert!(left_dir.x < -0.99 && left_dir.y.abs() < 0.01);
        let (right_anchor, right_dir) = right.expect("right indicator");
        assert!(right_anchor.distance(egui::pos2(90.0, 50.0)) < 0.01);
        assert!(right_dir.x > 0.99 && right_dir.y.abs() < 0.01);

        // Opposite corners and non-finite points.
        let mut corners = OffscreenRemovalEdges::default();
        corners.note(clip, egui::pos2(-20.0, -30.0));
        corners.note(clip, egui::pos2(120.0, 130.0));
        corners.note(clip, egui::pos2(f32::NAN, f32::INFINITY));
        let active: Vec<_> = corners.indicators(clip).into_iter().flatten().collect();
        assert_eq!(active.len(), 2);
        assert!(active.iter().any(|(a, d)| a.distance(egui::pos2(10.0, 10.0)) < 0.01 && d.x < 0.0 && d.y < 0.0));
        assert!(active.iter().any(|(a, d)| a.distance(egui::pos2(90.0, 90.0)) < 0.01 && d.x > 0.0 && d.y > 0.0));
    }
}
