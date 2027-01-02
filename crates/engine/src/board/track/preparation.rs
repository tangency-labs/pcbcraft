//! Resumable preparation of existing copper commands against one immutable board snapshot.
use super::*;
use crate::board::transform::{ALIGN_FOOTPRINTS, alignment_candidate};
use crate::board::{
    class_rules::{Context, NetRules},
    clearance::BoardGeometry,
    round_corners, teardrop,
    view::BoardTarget,
    work::{Progress, Source},
};
use std::sync::{
    Arc, Mutex, TryLockError,
    atomic::{AtomicBool, Ordering},
};

mod arc_contacts;
mod shove_cursor;
mod stop_cursor;
pub use shove_cursor::{ShoveCursor, ShoveLanding};
pub use stop_cursor::{StopCursor, StopLanding};

/// Whether an existing shared command can use copper preparation; no new router policy is implied.
pub fn is_copper_edit(command: &str) -> bool {
    matches!(
        command,
        super::super::via_nets::SET_VIA_NET
            | ADD_TRACKS
            | ADD_VIA
            | ADD_VIA_ARRAY
            | MOVE_TRACKS
            | RESHAPE_TRACKS
            | REPLACE_TRACK_PATH
            | super::straighten::STRAIGHTEN_TRACKS
            | super::tune::TUNE_TRACK_LENGTH
            | super::tune_pair::TUNE_PAIR_LENGTH
            | super::parallel_fix::PROPOSE_PARALLEL_RUN_FIX
            | super::pair_route::ROUTE_PAIR
            | super::bundle_route::ROUTE_BUNDLE
            | crate::board::radius_route::ROUTE_RADIUS
            | crate::board::circular_guide::ROUTE_GUIDE
            | SET_TRACK_WIDTH
            | SET_PROPERTY
            | SET_VIA_SIZE
            | SET_VIA_SPAN
            | DELETE_TRACKS
            | MERGE_TRACKS
            | GLOSS_TRACKS
            | RETRACE_TRACKS
            | unroute::UNROUTE_CONNECTION
            | unroute::part::UNROUTE_PART
            | crate::STITCH_ZONES
            | crate::FENCE_ROUTE
            | fanout::FANOUT_PADS
            | ESCAPE_PADS
    )
}

/// Unroute commands plan cooperatively instead of through the edit candidate phases.
fn is_unroute(command: &str) -> bool {
    matches!(command, unroute::UNROUTE_CONNECTION | unroute::part::UNROUTE_PART)
}

/// Keep the first short refusal for later when `defer` is set (compound diagnostic mode),
/// so compound validation can still name the stationary blockers; otherwise refuse now.
fn reject_short(defer: bool, deferred: &mut Option<CommandError>, error: CommandError) -> Result<(), CommandError> {
    if defer {
        deferred.get_or_insert(error);
        Ok(())
    } else {
        Err(error)
    }
}

/// Refuse an edit that would lose or remap a board relation, in the words of its command.
fn refuse_relation_loss(command: &str, disclosure: &crate::board::relations::Disclosure) -> Result<(), CommandError> {
    match command {
        MERGE_TRACKS => disclosure.refuse_decisions(merge::WOULD_LOSE, merge::REMAP_REQUIRED),
        GLOSS_TRACKS => disclosure.refuse_decisions(gloss::WOULD_LOSE, gloss::REMAP_REQUIRED),
        super::straighten::STRAIGHTEN_TRACKS => disclosure.refuse_decisions(super::straighten::WOULD_LOSE, super::straighten::REMAP_REQUIRED),
        _ => disclosure.require_no_decisions(),
    }
}

/// Pitch changes pad locations as well as copper. Keep other alignment modes on their existing path.
/// A pitch `dry_run` publishes nothing, so it takes the direct footprint-move path, which plans
/// the same distribution and reports it.
fn is_pitch_edit(command: &str, params: &Value) -> bool {
    command == ALIGN_FOOTPRINTS && params.get("pitch_nm").is_some() && !crate::board::transform::is_dry_run(params)
}

/// Verified placed net-tie pads of the candidate, so every direct pad pass omits the same
/// intentional tie edges as the short checks. Boards without placed ties get an empty policy.
fn direct_pad_ties(candidate: &Project, target: BoardTarget) -> DirectPadTies {
    candidate.board_view(target).map_or_else(DirectPadTies::default, DirectPadTies::capture)
}

/// Outer relation verification of a non-review copper edit needs final island contacts only
/// when a relation row of either revision names a footprint still placed on the candidate: it
/// checks only islands holding a land of a named footprint, so rows that name only removed
/// footprints need no routed or pad contact walk. Shared candidate preparation still runs.
fn relation_islands_needed(capturing_review: bool, stage: crate::board::relations::RelationStage, source: &Project, candidate: &Project) -> bool {
    !capturing_review
        && stage == crate::board::relations::RelationStage::Outer
        && [&source.board.relations, &candidate.board.relations]
            .into_iter()
            .flatten()
            .any(|relations| relations.names_a_footprint_on(&candidate.board))
}

/// Whether to capture an immutable copper-edit job for these command parameters: the copper
/// commands of [`is_copper_edit`], a pitch alignment, or a contact-preserving `pcb.move_items`
/// of tracks and vias only (`board::movement::is_copper_contact_move`).
pub fn can_prepare_copper_edit(command: &str, params: &Value) -> bool {
    is_copper_edit(command) || is_pitch_edit(command, params) || crate::board::movement::is_copper_contact_move(command, params)
}

#[derive(Default)]
struct BaseProjection {
    next: usize,
    /// The accepted terminal index, built on the first projection batch and kept for the rest.
    projection: crate::board::view::ProjectionIndex,
    lands: Vec<Land>,
    ready: Option<Arc<Vec<Land>>>,
}

/// Reusable immutable-source preparation. Partial footprint projection survives pointer
/// request replacement, avoiding starvation when browser work is coalesced every frame.
#[derive(Clone)]
pub struct CopperPreparation {
    source: Source,
    base: Arc<Mutex<BaseProjection>>,
    defer_net_reconciliation: bool,
    replacement_source: Arc<Mutex<crate::board::clearance::preparation::Preparation>>,
}

/// What to call `command` in a refusal, when it plans with through vias only and so needs a board
/// without blind or buried vias.
fn through_vias_only(command: &str) -> Option<&'static str> {
    Some(match command {
        super::pair_route::ROUTE_PAIR => "Differential pair routing",
        super::bundle_route::ROUTE_BUNDLE => "Group routing",
        super::tune::TUNE_TRACK_LENGTH | super::tune_pair::TUNE_PAIR_LENGTH => "Length tuning",
        crate::board::radius_route::ROUTE_RADIUS | crate::board::circular_guide::ROUTE_GUIDE => "Routing along a guide",
        _ => return None,
    })
}

impl std::fmt::Debug for CopperPreparation {
    /// Do not format project contents or lock a worker's projection state for diagnostics.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CopperPreparation").field("source", &self.source.target()).finish()
    }
}
impl CopperPreparation {
    /// Captured board, opening, revision and effective rules for all requests in this context.
    pub fn source(&self) -> &Source {
        &self.source
    }
}

// Internal job tag only. No command catalog or external dispatch accepts this value.
const REMOVE_LOOPS: &str = "editor.last_route_cleanup";

/// Editor-only placement policy; indices refer to the original route before rounding or splitting.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RouteHistory {
    /// Legs accepted with automatic removal off.
    pub preserved_segments: Vec<usize>,
    /// Layer changes in order: (vertex, cleanup disabled at placement).
    pub via_steps: Vec<(usize, bool)>,
    /// Only the final subedge of this leg may override a disabled landing on explicit Finish.
    pub terminal_segment: Option<usize>,
}

/// Opaque receipt issued only when a new route was published without cleanup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LastRoute {
    board: BoardTarget,
    revision: u64,
    copper: BTreeSet<Uuid>,
}

impl LastRoute {
    /// A subsequent edit (including Undo) invalidates this receipt.
    pub fn matches(&self, board: Option<BoardTarget>, revision: u64) -> bool {
        board == Some(self.board) && revision == self.revision
    }
}

/// One straight copper span that loop removal would delete on commit (either a full old track
/// segment or the removed portion of a split straight segment).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemovedSegment {
    pub track: Uuid,
    pub layer: Uuid,
    pub start: Point,
    pub end: Point,
    pub width_nm: i64,
}

/// Old copper segments and vias a prepared copper edit would remove on commit, ready for canvas
/// preview without duplicating loop-removal geometry in the desktop editor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoopRemovalPreview {
    /// Source track UUIDs deleted whole (not split).
    pub removed_tracks: BTreeSet<Uuid>,
    /// Circular tracks removed whole by the same plan.
    pub removed_arcs: BTreeSet<Uuid>,
    /// Source track UUIDs split at interior loop contacts, mapped to their surviving tail legs.
    pub split_tails: BTreeMap<Uuid, Vec<(Point, Point)>>,
    /// Exact straight spans to highlight as pending removal (whole tracks + cut spans of splits).
    pub removed_segments: Vec<RemovedSegment>,
    /// Source via UUIDs deleted along removed loops.
    pub removed_vias: BTreeSet<Uuid>,
}

impl LoopRemovalPreview {
    /// Whether this preview marks at least one segment or via for removal.
    pub fn has_removals(&self) -> bool {
        !self.removed_segments.is_empty() || !self.removed_arcs.is_empty() || !self.removed_vias.is_empty()
    }
}

/// How the joints between a new route and the tracks it continues are rounded, for drawing the
/// route before it is placed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct JointPreview {
    /// The arc at each rounded joint with the route vertex it replaces, 0 or the last one. An arc
    /// runs in the direction of the route.
    pub arcs: Vec<(usize, ArcTrack)>,
    /// The remaining ends of the board's tracks that the arcs shorten. A track that loop removal
    /// splits is not here; its shortened part is in [`LoopRemovalPreview::split_tails`].
    pub shortened: BTreeMap<Uuid, (Point, Point)>,
}

/// Compute the complement removed span(s) of a straight track `orig` after keeping `kept_legs`.
fn split_removed_spans(orig: &Track, kept_legs: &[(Point, Point)]) -> Vec<RemovedSegment> {
    let dx = (orig.end.x_nm - orig.start.x_nm) as f64;
    let dy = (orig.end.y_nm - orig.start.y_nm) as f64;
    let len2 = dx * dx + dy * dy;
    if len2 <= 0.0 {
        return Vec::new();
    }
    let project = |p: Point| ((((p.x_nm - orig.start.x_nm) as f64) * dx + ((p.y_nm - orig.start.y_nm) as f64) * dy) / len2).clamp(0.0, 1.0);
    let mut intervals: Vec<(f64, Point, f64, Point)> = kept_legs
        .iter()
        .map(|&(a, b)| {
            let (ta, tb) = (project(a), project(b));
            if ta <= tb { (ta, a, tb, b) } else { (tb, b, ta, a) }
        })
        .collect();
    intervals.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.2.total_cmp(&b.2)));
    let mut removed = Vec::new();
    let mut cursor_t = 0.0;
    let mut cursor_p = orig.start;
    for (t0, p0, t1, p1) in intervals {
        if p0 != cursor_p && t0 > cursor_t + 1e-6 {
            removed.push(RemovedSegment { track: orig.id, layer: orig.layer, start: cursor_p, end: p0, width_nm: orig.width_nm });
        }
        if t1 > cursor_t {
            cursor_t = t1;
            cursor_p = p1;
        }
    }
    if cursor_p != orig.end && 1.0 > cursor_t + 1e-6 {
        removed.push(RemovedSegment { track: orig.id, layer: orig.layer, start: cursor_p, end: orig.end, width_nm: orig.width_nm });
    }
    removed
}

/// An opaque engine-produced edit. Geometry and its successful validation cannot be supplied
/// by a client boolean; publication consumes this value and rechecks current source authority.
pub struct PreparedCopperEdit {
    shove_landing: Option<ShoveLanding>,
    stop_landing: Option<StopLanding>,
    displacements: Option<replacements::Changes>,
    clearance_collisions: BTreeSet<String>,
    source: Source,
    candidate: Option<Arc<Project>>,
    /// Highest ID allocated when worker preparation already validated, relation-finalized and
    /// size-checked `candidate` (including any teardrop regeneration), so commit only publishes it.
    prepared_highest: Option<u64>,
    command: &'static str,
    /// The parameters the edit was prepared with, reported with it once committed.
    params: Arc<Value>,
    class_rules: Option<crate::board::class_rules::Context>,
    report: Option<Value>,
    loop_removal: Option<LoopRemovalReport>,
    added_tracks: Vec<Uuid>,
    added_vias: Vec<Uuid>,
    dry_run: bool,
    via_inspection: Option<crate::board::via_nets::RoutedInspection>,
    /// Identities of tracks and vias a creating command adds when this edit is published.
    created: Option<CreatedCopper>,
}
impl PreparedCopperEdit {
    /// Reply fields naming the tracks and vias `pcb.add_tracks` or `pcb.add_via` adds once this
    /// edit is published: `track_ids` in path order, `via_ids` and `replacement_track_ids` for a
    /// route, or `via_id`.
    /// A dry run names no identities, only the `reduced_corners` of a route with a corner radius.
    /// `None` for other commands and for other edits that publish nothing.
    pub fn created_report(&self) -> Option<serde_json::Map<String, Value>> {
        let created = self.created.as_ref()?;
        if self.is_effectful() {
            return Some(created.report());
        }
        let reduced = created.reduced_corners().filter(|_| self.dry_run)?;
        Some(serde_json::Map::from_iter([("reduced_corners".to_owned(), reduced)]))
    }

    /// Move the created identities out before publication consumes the edit.
    pub(crate) fn take_created(&mut self) -> Option<CreatedCopper> {
        self.is_effectful().then(|| self.created.take()).flatten()
    }

    /// Position and dragged legs of a shove that stopped short of the requested cursor.
    pub fn shove_landing(&self) -> Option<&ShoveLanding> {
        self.shove_landing.as_ref()
    }
    /// Last verified offset and paths along the captured Stop sweep.
    pub fn stop_landing(&self) -> Option<&StopLanding> {
        self.stop_landing.as_ref()
    }
    /// Return displaced neighbors for a fully validated D-drag preview.
    pub fn drag_replacements(&self) -> &[replacements::Replacement] {
        self.displacements.as_ref().map_or(&[], |c| c.tracks.as_slice())
    }

    /// Via centers belonging to this validated drag preview.
    pub fn drag_vias(&self) -> &[replacements::ViaMove] {
        self.displacements.as_ref().map_or(&[], |c| c.vias.as_slice())
    }
    /// Highlighted source obstacles at a blocked drag boundary or under the clearance override.
    pub fn drag_clearance_collisions(&self) -> &BTreeSet<String> {
        &self.clearance_collisions
    }
    /// Captured policies explain changed-copper validation, with source identities and conflicts.
    /// Unchanged copper is not certified by this edit and may retain existing violations.
    pub fn class_rules(&self) -> Option<&crate::board::class_rules::Context> {
        self.class_rules.as_ref()
    }
    /// The board and revision validated during preparation.
    pub fn source(&self) -> &Source {
        &self.source
    }
    /// The existing shared command represented by this candidate.
    pub fn command(&self) -> &'static str {
        self.command
    }
    /// The command's report as prepared, before publication assigns `revision`: for example the
    /// `route_pair` report of a `pcb.route_pair` dry run, which an editor preview draws. `None`
    /// for commands that report nothing.
    pub fn report(&self) -> Option<&Value> {
        self.report.as_ref()
    }
    /// Whether publishing this prepared edit mutates the open project.
    pub fn is_effectful(&self) -> bool {
        !self.dry_run && self.candidate.is_some()
    }
    /// Loop-removal diff produced when `pcb.add_tracks` or `pcb.reshape_tracks` runs with
    /// `remove_loops` or `dry_run`, or when the editor cleans up its last route.
    pub fn loop_removal(&self) -> Option<&LoopRemovalReport> {
        self.loop_removal.as_ref()
    }
    /// Preview geometry of old segments (including cut portions of split tracks) and vias that
    /// committing this prepared edit would remove. Returns `None` when nothing would be removed.
    pub fn loop_removal_preview(&self) -> Option<LoopRemovalPreview> {
        self.removals_preview()
    }

    /// The rounded joints of a prepared `pcb.add_tracks` with `round_joints`, or `None` when it
    /// rounds none.
    pub fn joint_preview(&self) -> Option<JointPreview> {
        let joints = &self.created.as_ref()?.corners.as_ref()?.joints;
        if joints.is_empty() {
            return None;
        }
        let before = self.source.snapshot.board_view(self.source.target)?;
        let after = self.candidate.as_ref()?.board_view(self.source.target)?;
        let mut preview = JointPreview::default();
        for (vertex, arc, track) in joints {
            preview.arcs.extend(after.arc_tracks().iter().find(|found| found.id == *arc).map(|found| (*vertex, found.clone())));
            if before.tracks().iter().any(|old| old.id == *track)
                && let Some(kept) = after.tracks().iter().find(|kept| kept.id == *track)
            {
                preview.shortened.insert(*track, (kept.start, kept.end));
            }
        }
        Some(preview)
    }

    /// Collect [`Self::loop_removal_preview`] from the report and the prepared board.
    fn removals_preview(&self) -> Option<LoopRemovalPreview> {
        let report = self.loop_removal.as_ref()?;
        if report.removed_tracks.is_empty() && report.removed_arcs.is_empty() && report.removed_vias.is_empty() {
            return None;
        }
        let source_view = self.source.snapshot.board_view(self.source.target)?;
        let source_tracks = source_view.tracks();
        let cand_tracks = self.candidate.as_ref().and_then(|c| c.board_view(self.source.target)).map(|v| v.tracks()).unwrap_or(&[]);
        let split_map: BTreeMap<Uuid, &[Uuid]> = report.split_tracks.iter().map(|s| (s.original, s.kept_tracks.as_slice())).collect();
        let mut preview = LoopRemovalPreview {
            removed_arcs: report.removed_arcs.iter().copied().collect(),
            removed_vias: report.removed_vias.iter().copied().collect(),
            ..LoopRemovalPreview::default()
        };
        for &orig_id in &report.removed_tracks {
            let Ok(index) = source_tracks.binary_search_by_key(&orig_id, |t| t.id) else {
                continue;
            };
            let orig = &source_tracks[index];
            if let Some(&kept_ids) = split_map.get(&orig_id) {
                let kept_legs: Vec<(Point, Point)> = kept_ids
                    .iter()
                    .filter_map(|id| cand_tracks.binary_search_by_key(id, |t| t.id).ok().map(|i| (cand_tracks[i].start, cand_tracks[i].end)))
                    .collect();
                preview.removed_segments.extend(split_removed_spans(orig, &kept_legs));
                preview.split_tails.insert(orig_id, kept_legs);
            } else {
                preview.removed_tracks.insert(orig_id);
                preview.removed_segments.push(RemovedSegment {
                    track: orig.id,
                    layer: orig.layer,
                    start: orig.start,
                    end: orig.end,
                    width_nm: orig.width_nm,
                });
            }
        }
        preview.has_removals().then_some(preview)
    }
    /// Whether this prepared edit is a dry run that must not publish or touch history.
    pub fn dry_run(&self) -> bool {
        self.dry_run
    }
    /// Whether `Session::prepare_change_from_snapshot` already ran on the worker thread.
    #[cfg(test)]
    pub(super) fn is_worker_prepared(&self) -> bool {
        self.prepared_highest.is_some()
    }
}

const PHASE_LOOP_REMOVAL: u8 = 7;
const PHASE_DONE: u8 = 8;

#[cfg(test)]
thread_local! { pub(in crate::board) static VIA_RULE_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

struct PendingRegeneration {
    state: teardrop::Regeneration,
    highest: u64,
    class_rules: Option<Context>,
}

/// Bounded final validation before adopting an edit on a board with teardrops.
enum FinalCheck {
    /// Full native board byte-limit check (includes budgeted zone validation).
    /// Box its state so the smaller zone-only check need not reserve that space.
    Size(Box<crate::persistence::BoardSizeCheck>),
    /// Budgeted zone validation when the final board skips the native document-size check.
    Zones { steps: crate::board::zones::ZoneValidationSteps, completed: usize, total: usize },
}

struct PendingFinalize {
    project: Project,
    highest: u64,
    class_rules: Option<Context>,
    final_check: FinalCheck,
}

/// Candidate construction, reusable pad projection and bounded contact validation for a copper
/// command. Dropping unfinished work never changes the source project, revision or history.
pub struct CopperEditJob {
    cursor: Option<Box<shove_cursor::Search>>,
    stop: Option<Box<stop_cursor::Search>>,
    context: CopperPreparation,
    defer_net_reconciliation: bool,
    relation_stage: crate::board::relations::RelationStage,
    capturing_review: bool,
    command: &'static str,
    params: Arc<Value>,
    phase: u8,
    candidate: Option<Arc<Project>>,
    added: BTreeSet<Uuid>,
    displaced: BTreeSet<Uuid>,
    /// Where each added track and via sits on a requested route, to place a refused join.
    route: RouteIndex,
    /// The direct pad policy the island pass used, `None` when it joined no pad pairs.
    pad_ties: Option<DirectPadTies>,
    moved_footprints: BTreeSet<String>,
    carry: Option<CarryPass>,
    pitch_next: usize,
    /// The candidate's accepted terminal index, built on the first pitch batch and kept for the rest.
    pitch_projection: crate::board::view::ProjectionIndex,
    pitch_lands: Vec<Land>,
    lands: Option<Arc<Vec<Land>>>,
    builder: Option<IslandBuilder>,
    relation_only_contacts: bool,
    relation_pad_contacts: bool,
    relation_groups: Option<Vec<Vec<usize>>>,
    unroute: Option<unroute::Planner>,
    stitch: Option<crate::board::stitch::verify::Planner>,
    browser_fill: bool,
    merge: Option<merge::Planner>,
    fanout: Option<fanout::Planning>,
    parallel_fix: Option<Box<super::parallel_fix::Planner>>,
    /// The zone fills a straightening, gloss or retrace asks the browser for while it is planned.
    host_fill: super::host_fill::HostFill,
    /// The zone fill an isolated browser worker is calculating for this edit.
    fill_worker: Option<crate::board::fill::FillJob>,
    /// That worker's fill, or why the zones could not be filled.
    worker_fill: Option<Result<Arc<crate::board::fill::Fill>, String>>,
    merge_report_budget: usize,
    gloss: Option<gloss::Planner>,
    gloss_report_budget: usize,
    gloss_sweep_limit: usize,
    retrace: Option<retrace::Planner>,
    retrace_report_budget: usize,
    report: Option<Value>,
    created: Option<CreatedCopper>,
    /// Keep the sharp edit while the browser projects its contacts in bounded batches.
    rounding: Option<Box<(CandidateEdit, crate::board::clearance::preparation::Preparation)>>,
    /// The board after loop removal, while its copper is prepared for rounding the route's joints.
    joining: Option<Box<(Arc<Project>, LoopRemovalReport, crate::board::clearance::preparation::Preparation)>>,
    work: usize,
    result: Option<Result<PreparedCopperEdit, CommandError>>,
    class_islands: Option<(Copper, Vec<Vec<usize>>)>,
    loop_keep: BTreeSet<Uuid>,
    history: RouteHistory,
    loop_members: Option<Vec<Vec<usize>>>,
    loop_planner: Option<loops::Planner>,
    loop_removal: Option<LoopRemovalReport>,
    regeneration: Option<PendingRegeneration>,
    via_next: usize,
    assigned: BTreeMap<Uuid, crate::nets::NetAddress>,
    finalize: Option<PendingFinalize>,
    escape_documents: Option<Box<crate::persistence::DocumentsEncoder>>,
    drag: Option<crate::board::route::Search>,
    displacements: Option<replacements::Changes>,
    check_route_vias: bool,
    collect_collisions: bool,
    deferred_short: Option<CommandError>,
    /// Source obstacles highlighted by finished replacement validation, kept until publication.
    clearance_collisions: BTreeSet<String>,
    replacement_origins: Option<BTreeMap<Uuid, Uuid>>,
    /// A path replacement's pending contact check, stepped before contact building.
    contact_check: Option<super::replace_path::ContactCheck>,
    replacement_geometry: Option<Arc<crate::board::clearance::BoardGeometry>>,
    replacement_validation: Option<replacements::Validation>,
    first_segment_width_nm: Option<i64>,
    /// The normal prefix owns original contact/via intent in a compound circular route.
    circular_prefix: Option<Value>,
    class_rules: Option<crate::board::class_rules::Context>,
    /// The arc-board candidate's resumable contact build, kept between budgeted steps.
    arc_contacts: Option<arc_contacts::Build>,
    /// Host cancellation shared with indivisible work inside a step, such as the zone fill a
    /// fan-out computes for its plane check. Once set, the job finishes without a result.
    canceled: Arc<AtomicBool>,
    inspect_vias: bool,
    inspection_copper: Option<Copper>,
    via_inspection: Option<crate::board::via_nets::RoutedInspection>,
    /// A length tuning's reply key and report, set once [`super::tune::plan`] or
    /// [`super::tune_pair::plan`] has turned the job into its path replacement; the
    /// replacement's report is wrapped in it when the job finishes.
    tune: Option<(&'static str, Value)>,
}

// WASI uses the headless engine, not cooperative preparation on the browser frame thread.
const COOPERATIVE_BROWSER: bool = cfg!(all(target_arch = "wasm32", target_os = "unknown"));

/// Refuse jobs that could require unsupported browser teardrop regeneration before allocating work.
fn check_teardrop_preparation(has_teardrops: bool, refuse_regeneration: bool) -> Result<(), CommandError> {
    if has_teardrops && refuse_regeneration {
        return Err(CommandError::Unavailable("copper edits with active teardrops are not supported in the browser".into()));
    }
    Ok(())
}

impl Session {
    /// Capture a board's preparation context without projecting pads. Native jobs can check
    /// teardrops before publication; browser jobs refuse active intents up front. A board with
    /// circular arcs is captured too: supported ordinary track/via edits and radius routes use
    /// mixed-copper validation, while operations lacking that support refuse before contact building.
    pub fn copper_preparation(&self, target: BoardTarget) -> Result<CopperPreparation, CommandError> {
        self.capture_copper_preparation(target, COOPERATIVE_BROWSER)
    }

    /// Only a single admitted lock edit can waive the browser gate. Never expose its context
    /// for reuse with a later geometry command through `prepare_copper_edit_with`.
    fn copper_edit_context(&self, command: &str, params: &Value, cooperative: bool) -> Result<(&'static str, CopperPreparation), CommandError> {
        let (command, target) = self.admit_copper_edit(command, params)?;
        let context = self.capture_copper_preparation(target, cooperative && !property::is_lock_edit(command, params))?;
        Ok((command, context))
    }

    fn capture_copper_preparation(&self, target: BoardTarget, refuse_regeneration: bool) -> Result<CopperPreparation, CommandError> {
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let view = snapshot.board_view(target).ok_or_else(|| CommandError::NotFound("unknown board target".into()))?;
        check_teardrop_preparation(!view.teardrops().is_empty(), refuse_regeneration)?;
        let effective = view.effective_rules();
        let source = Source {
            fill_authority: snapshot.fill_authority(),
            fill_slot_stamp: None,
            snapshot,
            session: self.clearance_identity.clone(),
            opening: self.history_root_revision(),
            revision: self.revision(),
            target,
            effective,
        };
        Ok(CopperPreparation {
            replacement_source: Arc::new(Mutex::new(crate::board::clearance::preparation::Preparation::new(source.clone()))),
            source,
            base: Arc::default(),
            defer_net_reconciliation: self.defer_net_reconciliation,
        })
    }
    /// Validate catalog parameters, source and revision before queuing work. Reusing a context
    /// retains derived pads across pointer generations while every candidate is independently checked.
    /// Scope and stale revisions are checked in the same order as by [`Session::execute`].
    pub fn prepare_copper_edit_with(&self, context: &CopperPreparation, command: &str, params: &Value) -> Result<CopperEditJob, CommandError> {
        let (command, target) = self.admit_copper_edit(command, params)?;
        if target != context.source.target() || !context.source.is_current(self) {
            return Err(CommandError::InvalidParams("copper preparation source is stale or belongs to another board".into()));
        }
        Ok(Self::copper_job(self.copper_job_policy(), context, command, Arc::new(params.clone())))
    }

    /// Prepare an interactive route with all its layer transitions checked against mechanical
    /// openings at the sizes and net membership of the candidate that would be published.
    /// Direct authored commands retain their ordinary validation, including for DRC fixtures.
    pub fn prepare_interactive_route_with(&self, context: &CopperPreparation, params: &Value) -> Result<CopperEditJob, CommandError> {
        let mut job = self.prepare_copper_edit_with(context, ADD_TRACKS, params)?;
        job.collect_collisions = params.get("replacements").is_some();
        job.check_route_vias = params.get("layer_changes").and_then(Value::as_array).is_some_and(|changes| !changes.is_empty())
            && context.source.snapshot.board.definitions.values().any(|definition| !definition.non_plated_holes.is_empty());
        Ok(job)
    }

    /// Validate a copper edit on admission; for `MERGE_TRACKS` and `GLOSS_TRACKS` check only
    /// O(1) `tracks` array bounds here and defer per-element UUID/uniqueness/membership validation
    /// to the resumable planner so large selections do not stall the editor thread.
    fn validate_copper_admission(&self, command: &str, params: &Value) -> Result<(), CommandError> {
        if !matches!(command, MERGE_TRACKS | GLOSS_TRACKS) {
            return self.validate_project_command(command, params);
        }
        let Some(given) = params.as_object() else {
            return self.validate_project_command(command, params);
        };
        let allowed = |k: &str| {
            if command == GLOSS_TRACKS {
                matches!(k, "board" | "expected_revision" | "tracks" | "scope" | "strength" | "dry_run")
            } else {
                matches!(k, "board" | "expected_revision" | "tracks" | "dry_run")
            }
        };
        if let Some(extra) = given.keys().find(|k| !allowed(k.as_str())) {
            return Err(CommandError::InvalidParams(format!("`{command}` has no parameter `{extra}`")));
        }
        let Some(ids) = given.get("tracks").and_then(Value::as_array) else {
            return self.validate_project_command(command, params);
        };
        if ids.is_empty() {
            return self.validate_project_command(command, params);
        }
        let mut probe = serde_json::Map::with_capacity(given.len());
        for (key, value) in given {
            if key == "tracks" {
                probe.insert(key.clone(), json!(["00000000-0000-0000-0000-000000000001"]));
            } else {
                probe.insert(key.clone(), value.clone());
            }
        }
        self.validate_project_command(command, &Value::Object(probe))?;
        if ids.len() > MAX_TRACKS {
            return Err(CommandError::InvalidParams("`tracks` must list at most 65536 IDs".into()));
        }
        Ok(())
    }

    /// Check scope before stale revisions or resolving a preparation context.
    fn admit_copper_edit(&self, command: &str, params: &Value) -> Result<(&'static str, BoardTarget), CommandError> {
        self.authorize_command(command)?;
        self.refuse_stale(command, params)?;
        if !can_prepare_copper_edit(command, params) {
            return Err(CommandError::InvalidParams("command does not prepare copper".into()));
        }
        self.validate_copper_admission(command, params)?;
        self.check_revision(params)?;
        if command == ADD_TRACKS && params.get("segment_widths_nm").is_some() && params.get("expected_revision").is_none() {
            return Err(CommandError::InvalidParams("Segment widths require expected_revision.".into()));
        }
        if params["allow_copper_collisions"].as_bool() == Some(true) && (command != RESHAPE_TRACKS || params["mode"].as_str() != Some("highlight")) {
            return Err(CommandError::InvalidParams("Copper collision warnings require a connected Highlight collisions drag.".into()));
        }
        if params["allow_clearance_violations"].as_bool() == Some(true) && params["mode"].as_str() != Some("highlight") {
            return Err(CommandError::InvalidParams("Allowing clearance violations requires Highlight collisions mode.".into()));
        }
        if (command == RESHAPE_TRACKS && params.get("mode").is_some() || params["via_moves"].as_array().is_some_and(|moves| !moves.is_empty()))
            && params.get("expected_revision").is_none()
        {
            return Err(CommandError::InvalidParams("A joint displacement requires expected_revision.".into()));
        }
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        // These planners model straight segments only, even when other copper jobs can handle arcs.
        if matches!(command, GLOSS_TRACKS | RETRACE_TRACKS) {
            let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
            view.require_no_arcs().map_err(CommandError::Unavailable)?;
        }
        let command = crate::command(command).ok_or_else(|| CommandError::Unknown(command.into()))?.id;
        Ok((command, target))
    }

    /// The session settings a copper job carries: deferred net reconciliation, the relation
    /// stage and whether a relation preview is capturing this edit.
    pub(super) fn copper_job_policy(&self) -> (bool, crate::board::relations::RelationStage, bool) {
        (self.defer_net_reconciliation, self.relation_stage, self.relation_capture.is_some())
    }

    /// Construct work only for a validated command with a current preparation context.
    fn copper_job(
        (defer_net_reconciliation, relation_stage, capturing_review): (bool, crate::board::relations::RelationStage, bool),
        context: &CopperPreparation,
        command: &'static str,
        params: Arc<Value>,
    ) -> CopperEditJob {
        let collect_collisions =
            command == RESHAPE_TRACKS && matches!(params.get("mode").and_then(Value::as_str), Some("highlight" | "shove" | "shove_vias"));
        CopperEditJob {
            cursor: None,
            stop: None,
            context: context.clone(),
            defer_net_reconciliation,
            relation_stage,
            capturing_review,
            command,
            params,
            phase: 0,
            candidate: None,
            added: BTreeSet::new(),
            displaced: BTreeSet::new(),
            route: RouteIndex::new(),
            pad_ties: None,
            moved_footprints: BTreeSet::new(),
            carry: None,
            pitch_next: 0,
            pitch_projection: Default::default(),
            pitch_lands: Vec::new(),
            lands: None,
            builder: None,
            relation_only_contacts: false,
            relation_pad_contacts: false,
            relation_groups: None,
            unroute: None,
            stitch: None,
            browser_fill: cfg!(all(target_arch = "wasm32", target_os = "unknown")),
            merge: None,
            fanout: None,
            parallel_fix: None,
            host_fill: Default::default(),
            fill_worker: None,
            worker_fill: None,
            merge_report_budget: MERGE_REPORT_MAX_BYTES,
            gloss: None,
            gloss_report_budget: GLOSS_REPORT_MAX_BYTES,
            gloss_sweep_limit: gloss::MAX_STRONG_SWEEPS,
            retrace: None,
            retrace_report_budget: RETRACE_REPORT_MAX_BYTES,
            report: None,
            created: None,
            rounding: None,
            joining: None,
            work: 0,
            result: None,
            class_islands: None,
            loop_keep: BTreeSet::new(),
            history: RouteHistory::default(),
            loop_members: None,
            loop_planner: None,
            loop_removal: None,
            regeneration: None,
            via_next: 0,
            assigned: BTreeMap::new(),
            finalize: None,
            escape_documents: None,
            drag: None,
            displacements: None,
            check_route_vias: false,
            collect_collisions,
            deferred_short: None,
            clearance_collisions: BTreeSet::new(),
            replacement_origins: None,
            contact_check: None,
            replacement_geometry: None,
            replacement_validation: None,
            first_segment_width_nm: None,
            circular_prefix: None,
            class_rules: None,
            arc_contacts: None,
            canceled: Arc::new(AtomicBool::new(false)),
            inspect_vias: false,
            inspection_copper: None,
            via_inspection: None,
            tune: None,
        }
    }
    /// Prepare one existing copper command without adopting any authored state. Headless callers
    /// may drain the job; GUI/MCP hosts can schedule the same work and defer publication.
    /// Scope and a stale `expected_revision` are checked before resolving the board.
    pub fn prepare_copper_edit(&self, command: &str, params: &Value) -> Result<CopperEditJob, CommandError> {
        let (command, context) = self.copper_edit_context(command, params, COOPERATIVE_BROWSER)?;
        Ok(Self::copper_job(self.copper_job_policy(), &context, command, Arc::new(params.clone())))
    }

    /// Like [`Self::prepare_copper_edit`], taking ownership of `params` so large payloads such
    /// as `pcb.merge_tracks` selections move into the job without deep-cloning on the caller's
    /// thread.
    pub fn prepare_copper_edit_owned(&self, command: &str, params: Value) -> Result<CopperEditJob, CommandError> {
        let (command, context) = self.copper_edit_context(command, &params, COOPERATIVE_BROWSER)?;
        Ok(Self::copper_job(self.copper_job_policy(), &context, command, Arc::new(params)))
    }

    /// Prepare a track merge with an explicit report byte budget.
    pub(crate) fn prepare_merge_tracks_within(&self, params: &Value, report_budget: usize) -> Result<CopperEditJob, CommandError> {
        let mut job = self.prepare_copper_edit(MERGE_TRACKS, params)?;
        job.merge_report_budget = report_budget;
        Ok(job)
    }

    /// Prepare a track gloss with explicit report byte and sweep budgets.
    pub(super) fn prepare_gloss_tracks_with_limits(
        &self,
        params: &Value,
        report_budget: usize,
        sweep_limit: usize,
    ) -> Result<CopperEditJob, CommandError> {
        let mut job = self.prepare_copper_edit(GLOSS_TRACKS, params)?;
        job.gloss_report_budget = report_budget;
        job.gloss_sweep_limit = sweep_limit;
        Ok(job)
    }

    /// Prepare a track retrace with an explicit report byte budget.
    pub(super) fn prepare_retrace_tracks_within(&self, params: &Value, report_budget: usize) -> Result<CopperEditJob, CommandError> {
        let mut job = self.prepare_copper_edit(RETRACE_TRACKS, params)?;
        job.retrace_report_budget = report_budget;
        Ok(job)
    }

    /// Consume an engine-validated candidate in one shared history transaction. Another session,
    /// reopening, rule/geometry edit or Undo/Redo makes the prepared source stale before publication.
    /// A regenerated candidate is already validated; publication does not rebuild its geometry.
    pub fn commit_copper_edit(&mut self, prepared: PreparedCopperEdit) -> Result<u64, CommandError> {
        self.commit_copper_edit_with_report(prepared).map(|(revision, _)| revision)
    }

    /// Publish a canvas edit and optionally retain only its new route copper, not displaced neighbors.
    pub fn commit_canvas_edit(&mut self, prepared: PreparedCopperEdit, remember: bool) -> Result<Option<LastRoute>, CommandError> {
        let board = prepared.source.target();
        let copper = (remember
            && prepared.command == ADD_TRACKS
            && prepared.is_effectful()
            && prepared.loop_removal.is_none()
            && !prepared.added_tracks.is_empty())
        .then(|| prepared.added_tracks.iter().chain(&prepared.added_vias).copied().collect());
        let revision = self.commit_copper_edit(prepared)?;
        Ok(copper.map(|copper| LastRoute { board, revision, copper }))
    }

    /// Continue a published interactive edit as a separate Undo step. No caller-supplied IDs.
    pub fn prepare_last_route_cleanup(
        &self,
        context: &CopperPreparation,
        last: &LastRoute,
        remove_vias: bool,
    ) -> Result<CopperEditJob, CommandError> {
        self.authorize_command(ADD_TRACKS)?;
        if !context.source.is_current(self) || !last.matches(Some(context.source.target()), self.revision()) {
            return Err(CommandError::InvalidParams("Last route is no longer current.".into()));
        }
        let params = json!({"board": last.board.board, "expected_revision": last.revision, "remove_vias": remove_vias});
        let mut job = Self::copper_job(self.copper_job_policy(), context, REMOVE_LOOPS, Arc::new(params));
        job.loop_keep = last.copper.clone();
        job.candidate = Some(context.source.snapshot.clone());
        job.phase = 1;
        Ok(job)
    }

    /// Recheck command scope, then publish an edit or finish a preview and return its report, if any.
    pub fn commit_copper_edit_with_report(&mut self, mut prepared: PreparedCopperEdit) -> Result<(u64, Option<Value>), CommandError> {
        self.authorize_command(if prepared.command == REMOVE_LOOPS { ADD_TRACKS } else { prepared.command })?;
        if !prepared.source.is_current(self) {
            return Err(CommandError::InvalidParams("prepared copper edit is stale".into()));
        }
        if !prepared.dry_run
            && let Some(candidate) = prepared.candidate
        {
            if self.relation_capture.is_none()
                && let Some(highest) = prepared.prepared_highest
            {
                #[cfg(test)]
                crate::board::relations::probes::hit(crate::board::relations::probes::Op::Publish(self.relation_stage));
                self.adopt_change(candidate, highest);
            } else {
                // A captured pitch alignment discloses its whole validated selection, including the
                // fixed anchor, as the native Align handler does; other copper edits name no poses.
                let poses: Vec<u64> = if is_pitch_edit(prepared.command, &prepared.params) {
                    prepared.params["footprints"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|id| id.as_str().and_then(|id| crate::schematic::wiring::parse_id(id, "footprint-")))
                        .collect()
                } else {
                    Vec::new()
                };
                self.change_with_native_poses((*candidate).clone(), poses)?;
            }
            self.report_committed(prepared.command, &prepared.params);
        }
        let revision = self.revision();
        if let Some(report) = &mut prepared.report {
            report["revision"] = json!(revision);
        }
        Ok((revision, prepared.report))
    }

    /// Commit an effectful candidate and return ordinary document inspection without repeating
    /// its routed contact search. A missing projection (including a no-op edit) or a preview that
    /// publishes nothing (such as a `REPLACE_TRACK_PATH` dry run, whose captured inspection would
    /// name provisional copper) fails with `Unavailable` before any publication.
    pub fn commit_copper_edit_with_via_inspection(&mut self, mut prepared: PreparedCopperEdit) -> Result<Value, CommandError> {
        if !prepared.is_effectful() {
            return Err(CommandError::Unavailable("via inspection was not prepared: the edit publishes nothing".into()));
        }
        let routed = prepared.via_inspection.take().ok_or_else(|| CommandError::Unavailable("via inspection was not prepared".into()))?;
        let target = prepared.source.target();
        self.commit_copper_edit(prepared)?;
        Ok(self.inspect_with_prepared_vias(crate::board::projection::BoardProjection::default(), Some((target, routed))))
    }
}
impl CopperEditJob {
    /// Whether this copper edit is a dry run whose candidate (if any) is dropped
    /// before the result so committing it changes no board, revision or history.
    fn is_replacement_dry_run(&self) -> bool {
        matches!(
            self.command,
            ESCAPE_PADS
                | REPLACE_TRACK_PATH
                | SET_PROPERTY
                | super::straighten::STRAIGHTEN_TRACKS
                | super::pair_route::ROUTE_PAIR
                | super::bundle_route::ROUTE_BUNDLE
                | crate::board::radius_route::ROUTE_RADIUS
                | crate::board::circular_guide::ROUTE_GUIDE
                | crate::STITCH_ZONES
                | crate::FENCE_ROUTE
                | unroute::UNROUTE_CONNECTION
                | unroute::part::UNROUTE_PART
        ) && self.params["dry_run"].as_bool() == Some(true)
    }

    /// Take the finished report, wrapped in the tune's envelope when this job is a planned
    /// length tuning (see [`super::tune::wrap_report`]).
    fn take_report(&mut self) -> Option<Value> {
        let report = self.report.take();
        match self.tune.take() {
            Some((key, tune)) => Some(super::tune::wrap_report(key, tune, report)),
            None => report,
        }
    }

    /// The session settings this job was made with, for a follow-up job of the same edit.
    pub(super) fn policy(&self) -> (bool, crate::board::relations::RelationStage, bool) {
        (self.defer_net_reconciliation, self.relation_stage, self.capturing_review)
    }

    /// Whether this copper edit needs final island contacts (including direct pad contacts) for
    /// outer relation verification on the worker thread; see [`relation_islands_needed`].
    fn needs_relation_islands(&self, candidate: &Project) -> bool {
        relation_islands_needed(self.capturing_review, self.relation_stage, &self.context.source.snapshot, candidate)
    }

    /// Route an edit that skipped full copper validation into bounded contact phases when outer
    /// relation checks or requested via inspection need them. Returns `true` when phase 1 was
    /// entered, or `false` when the job can finish immediately.
    fn enter_post_edit_contacts(&mut self) -> Result<bool, CommandError> {
        let Some(candidate) = &self.candidate else { return Ok(false) };
        if self.inspect_vias && self.via_inspection.is_none() {
            let view = candidate.board_view(self.context.source.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
            if view.tracks().is_empty() && view.arc_tracks().is_empty() && view.vias().is_empty() {
                self.via_inspection = Some(crate::board::via_nets::RoutedInspection::default());
            } else if let Err(error) = view.require_no_teardrops() {
                self.via_inspection = Some(view.inspect_routed_with_contacts(Err(&error)));
            }
        }
        let needs_relations = self.needs_relation_islands(candidate);
        let needs_inspection = self.inspect_vias && self.via_inspection.is_none();
        if needs_relations || needs_inspection {
            self.relation_only_contacts = true;
            self.phase = 1;
            self.work = 0;
            return Ok(true);
        }
        Ok(false)
    }

    /// Observe the live planner in job tests without treating clearance preparation as planning.
    #[cfg(test)]
    pub(super) fn parallel_fix_planner(&self) -> Option<&super::parallel_fix::Planner> {
        self.parallel_fix.as_deref()
    }

    /// Prepare the shared clearance query and advance parallel-run spacing planning within
    /// `budget`, then continue as its path replacement.
    fn advance_parallel_fix(&mut self, budget: usize) -> Result<bool, CommandError> {
        if self.parallel_fix.is_none() {
            let step_budget = budget.min(crate::board::drc::parallel::PAIR_ANALYSIS_CANCEL_BATCH);
            let query = match self.context.replacement_source.try_lock() {
                Ok(mut pending) => pending.step(step_budget)?,
                Err(TryLockError::WouldBlock) => return Ok(false),
                Err(TryLockError::Poisoned(_)) => return Err(CommandError::Unavailable("Parallel-run obstacle preparation failed.".into())),
            };
            let Some(query) = query else { return Ok(false) };
            self.parallel_fix = Some(Box::new(super::parallel_fix::Planner::new(self.context.source.clone(), query, self.params.clone())));
            return Ok(false);
        }
        let Some(mut planner) = self.parallel_fix.take() else {
            return Err(CommandError::Unavailable("Missing parallel-run spacing planner.".into()));
        };
        match planner.step(budget, &self.canceled)? {
            None => {
                self.work = planner.completed();
                self.parallel_fix = Some(planner);
                Ok(false)
            }
            Some(plan) => {
                self.command = REPLACE_TRACK_PATH;
                self.params = Arc::new(plan.replace);
                self.tune = Some(("propose_parallel_run_fix", plan.report));
                self.work = 0;
                Ok(false)
            }
        }
    }

    /// Keep the unroute continuation private until the shared deletion checks finish.
    fn advance_unroute(&mut self, budget: usize) -> Result<bool, CommandError> {
        let source = &self.context.source;
        let planner =
            self.unroute.get_or_insert_with(|| unroute::Planner::new(self.command, source.snapshot.clone(), source.target(), (*self.params).clone()));
        let prepared = planner.step(budget);
        self.work = planner.completed();
        let Some(prepared) = prepared else { return Ok(false) };
        self.unroute = None;
        let (candidate, report) = prepared?;
        self.candidate = candidate.map(Arc::new);
        self.report = Some(report);
        if self.enter_post_edit_contacts()? {
            return Ok(false);
        }
        self.finish_prepared()?;
        Ok(true)
    }

    /// Resolve accepted placement policy against the realized candidate, including rounded corners.
    pub fn with_route_history(mut self, history: &RouteHistory) -> Self {
        self.history.clone_from(history);
        self
    }

    /// Retain routed inspection for an effectful copper edit (`PreparedCopperEdit::is_effectful`),
    /// using bounded contact batches during preparation. Call before stepping the job, and consume
    /// it with `commit_copper_edit_with_via_inspection`; no-op edits leave inspection unset so that
    /// commit path returns `Unavailable` before publishing.
    pub fn with_via_inspection(mut self) -> Self {
        self.inspect_vias = true;
        self
    }

    /// Advance merge planning in bounded units; if any survivor was reshaped, hand the validated
    /// candidate to the shared copper contact and class-rule phases before finishing.
    fn advance_merge(&mut self, budget: usize) -> Result<bool, CommandError> {
        let source = &self.context.source;
        let report_budget = self.merge_report_budget;
        if self.merge.is_none() && self.command == super::straighten::STRAIGHTEN_TRACKS {
            let query = match self.context.replacement_source.try_lock() {
                Ok(mut pending) => pending.step(budget)?,
                Err(TryLockError::WouldBlock) => return Ok(false),
                Err(TryLockError::Poisoned(_)) => return Err(CommandError::Unavailable("Track obstacle preparation failed.".into())),
            };
            let Some(query) = query else { return Ok(false) };
            self.merge = Some(merge::Planner::straighten(
                source.snapshot.clone(),
                source.target(),
                query,
                self.params.clone(),
                self.canceled.clone(),
                self.host_fill.clone(),
            ));
            return Ok(false);
        }
        let planner = self.merge.get_or_insert_with(|| {
            merge::Planner::new(source.snapshot.clone(), source.target(), source.revision(), self.params.clone(), report_budget)
        });
        let prepared = planner.step(budget);
        self.work = planner.completed();
        let Some(prepared) = prepared else { return Ok(false) };
        self.merge = None;
        let merge::PreparedMerge { candidate, added, report } = prepared?;
        self.candidate = candidate.map(Arc::new);
        self.added = added;
        self.report = Some(report);
        if self.candidate.is_none() {
            self.finish_prepared()?;
            return Ok(true);
        }
        if self.added.is_empty() && self.candidate.as_ref().is_some_and(|candidate| candidate.board.teardrops.is_empty()) {
            if self.enter_post_edit_contacts()? {
                return Ok(false);
            }
            self.finish_prepared()?;
            return Ok(true);
        }
        self.phase = 1;
        self.work = 0;
        Ok(false)
    }

    /// Advance pull-tight track glossing in bounded resumable units. Dropping the job cancels
    /// remaining sweeps cleanly; finished candidates undergo shared copper contact, class-rule
    /// and relation validation once before commit.
    fn advance_gloss(&mut self, budget: usize) -> Result<bool, CommandError> {
        let source = &self.context.source;
        let report_budget = self.gloss_report_budget;
        let sweep_limit = self.gloss_sweep_limit;
        let planner = self.gloss.get_or_insert_with(|| {
            gloss::Planner::new(source.clone(), self.params.clone(), report_budget, sweep_limit, self.canceled.clone(), self.host_fill.clone())
        });
        let prepared = planner.step(budget);
        self.work = planner.completed();
        let Some(prepared) = prepared else { return Ok(false) };
        self.gloss = None;
        let gloss::PreparedGloss { candidate, added, report } = prepared?;
        self.candidate = candidate.map(Arc::new);
        self.added = added;
        self.report = Some(report);
        if let Some(candidate) = &self.candidate
            && !self.added.is_empty()
            && has_placed_net_ties(candidate)
        {
            let view = candidate.board_view(self.context.source.target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
            view.require_pad_group_drc_support().map_err(CommandError::Unavailable)?;
        }
        if self.candidate.is_none() {
            self.finish_prepared()?;
            return Ok(true);
        }
        if self.added.is_empty()
            && self.candidate.as_ref().is_some_and(|candidate| candidate.board.teardrops.is_empty() && !has_placed_net_ties(candidate))
        {
            if self.enter_post_edit_contacts()? {
                return Ok(false);
            }
            self.finish_prepared()?;
            return Ok(true);
        }
        self.phase = 1;
        self.work = 0;
        Ok(false)
    }

    /// Advance fixed-centerline track retracing in bounded resumable units: first prepare
    /// the shared clearance query incrementally, then step the retrace/widen planner.
    fn advance_retrace(&mut self, budget: usize) -> Result<bool, CommandError> {
        if self.retrace.is_none() {
            let query = match self.context.replacement_source.try_lock() {
                Ok(mut pending) => pending.step(budget)?,
                Err(TryLockError::WouldBlock) => return Ok(false),
                Err(TryLockError::Poisoned(_)) => return Err(CommandError::Unavailable("Retrace obstacle preparation failed.".into())),
            };
            let Some(query) = query else { return Ok(false) };
            let source = &self.context.source;
            self.retrace = Some(retrace::Planner::new(
                source.clone(),
                query,
                self.params.clone(),
                self.retrace_report_budget,
                self.canceled.clone(),
                self.host_fill.clone(),
            ));
        }
        let planner = self.retrace.as_mut().ok_or_else(|| CommandError::Unavailable("Retrace planner unavailable.".into()))?;
        let prepared = planner.step(budget);
        self.work = planner.completed();
        let Some(prepared) = prepared else { return Ok(false) };
        self.retrace = None;
        let retrace::PreparedRetrace { candidate, report } = prepared?;
        self.candidate = candidate.map(Arc::new);
        self.report = Some(report);
        if self.enter_post_edit_contacts()? {
            return Ok(false);
        }
        self.finish_prepared()?;
        Ok(true)
    }

    /// Prepare the shared clearance query, then plan the fan-out in bounded units (one per
    /// candidate spot) so the host can cancel between batches. Hand candidates, including
    /// signal escape previews, to the shared contact and class-rule phases. Plane previews
    /// and edits with nothing to apply finish here with their report.
    fn advance_fanout(&mut self, budget: usize) -> Result<bool, CommandError> {
        if self.fanout.is_none() {
            let query = match self.context.replacement_source.try_lock() {
                Ok(mut pending) => pending.step(budget)?,
                Err(TryLockError::WouldBlock) => return Ok(false),
                Err(TryLockError::Poisoned(_)) => return Err(CommandError::Unavailable("Fan-out obstacle preparation failed.".into())),
            };
            let Some(query) = query else { return Ok(false) };
            let source = &self.context.source;
            let fill = self.worker_fill.take();
            self.fanout = Some(fanout::Planning::new(
                source.snapshot.clone(),
                source.target(),
                query,
                self.params.clone(),
                self.canceled.clone(),
                self.command,
                fill,
            ));
            return Ok(false);
        }
        let Some(planning) = self.fanout.as_mut() else { return Ok(false) };
        let prepared = planning.step(budget);
        self.work = planning.completed();
        let Some(prepared) = prepared else { return Ok(false) };
        self.fanout = None;
        let source = &self.context.source;
        let fanout::Prepared { candidate, added, report } = prepared?;
        self.candidate = candidate.map(Arc::new);
        self.added = added;
        self.report = Some(report);
        if let Some(candidate) = &self.candidate {
            let view = candidate.board_view(source.target()).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
            crate::board::footprint_rule_area::refuse_added_copper(view, &self.added)?;
        } else {
            self.finish_prepared()?;
            return Ok(true);
        }
        self.phase = 1;
        self.work = 0;
        Ok(false)
    }

    /// The zone fill a fan-out may need, as a request for an isolated browser worker, so that the
    /// browser never calculates it on the page's own thread. `None` when no fill is needed before
    /// planning: any other command, a board without a zone on an inner layer, or a fill that is
    /// already calculated. Call this once, before the first [`Self::step`], and then
    /// [`Self::next_browser_fill_request`] after every unfinished step.
    ///
    /// # Errors
    /// Why the board could not be encoded for the worker.
    pub fn browser_fill_request(&mut self) -> Option<Result<String, String>> {
        if matches!(self.command, super::straighten::STRAIGHTEN_TRACKS | GLOSS_TRACKS | RETRACE_TRACKS) {
            self.host_fill.serve();
            return None;
        }
        if self.command != fanout::FANOUT_PADS {
            return None;
        }
        let source = &self.context.source;
        if !source.snapshot.board_view(source.target()).is_some_and(fanout::has_plane) {
            return None;
        }
        let mut job = crate::board::fill::FillJob::for_source(source)?;
        let request = job.worker_request();
        self.fill_worker = request.is_ok().then_some(job);
        Some(request)
    }

    /// The zone fill a straightening now waits for, as a request for an isolated browser worker.
    /// It compares the fill of the board with the fill around the planned tracks, so it can ask
    /// several times. A board that can't be encoded for the worker, or is too large for it, is
    /// filled in a later step.
    pub fn next_browser_fill_request(&mut self) -> Option<String> {
        if matches!(self.command, crate::STITCH_ZONES | crate::FENCE_ROUTE) {
            return self.stitch.as_mut().and_then(crate::board::stitch::verify::Planner::next_browser_fill_request);
        }
        let mut snapshot = self.host_fill.take_wanted()?;
        // The planned board still lists the tracks it removes in these records, which publication
        // cleans up or refuses. The worker would not open such a board, and a fill needs no relations.
        let board = &snapshot.board;
        let local_nets = board.local_nets.without_deleted_objects(board);
        if local_nets.is_some() || board.relations.is_some() {
            let board = Arc::make_mut(&mut Arc::make_mut(&mut snapshot).board);
            board.relations = None;
            if let Some(nets) = local_nets {
                board.local_nets = Arc::new(nets);
            }
        }
        let source = Source { fill_authority: snapshot.fill_authority(), snapshot, ..self.context.source.clone() };
        let request = crate::board::fill::FillJob::for_source(&source).and_then(|mut job| job.worker_request().ok().map(|request| (job, request)));
        let Some((job, request)) = request else {
            self.host_fill.answer(None);
            return None;
        };
        self.fill_worker = Some(job);
        Some(request)
    }

    /// Keep the worker's fill for the planner, then [`Self::step`] as usual. Zones that could not
    /// be filled refuse a fan-out only if a pad's plane connection depends on them. A straightening
    /// leaves the tracks that reach a zone alone.
    ///
    /// # Errors
    /// A malformed, foreign or obsolete response, or no request.
    pub fn accept_browser_fill(&mut self, response: &str) -> Result<(), String> {
        if matches!(self.command, crate::STITCH_ZONES | crate::FENCE_ROUTE) {
            return self.stitch.as_mut().ok_or_else(|| "No isolated copper edit fill work was requested.".to_owned())?.accept_browser_fill(response);
        }
        let mut job = self.fill_worker.take().ok_or("No isolated zone fill was requested.")?;
        let fill = job.accept_worker_fill(response)?;
        if matches!(self.command, super::straighten::STRAIGHTEN_TRACKS | GLOSS_TRACKS | RETRACE_TRACKS) {
            self.host_fill.answer(Some(fill));
        } else {
            self.worker_fill = Some(fill);
        }
        Ok(())
    }

    /// Captured source authority; the host also owns and validates its input generation.
    pub fn source(&self) -> &Source {
        &self.context.source
    }
    /// Select the fill driver before the first step. Synchronous dispatch has no worker host.
    pub(crate) fn with_browser_fill(mut self, enabled: bool) -> Self {
        debug_assert!(self.stitch.is_none());
        self.browser_fill = enabled;
        self
    }
    /// Whether this copper edit uses isolated browser fill workers before completing.
    pub fn uses_browser_fill(&self) -> bool {
        self.browser_fill
            && (self.command == crate::STITCH_ZONES || (self.command == crate::FENCE_ROUTE && !self.context.source.snapshot.board.zones.is_empty()))
    }
    /// Report work progress without treating partial validation as a valid candidate.
    pub fn progress(&self) -> Progress {
        if self.escape_documents.is_some() {
            return Progress { stage: "Checking project size", completed: 0, total: 1 };
        }
        if self.command == super::straighten::STRAIGHTEN_TRACKS && self.phase == 0 {
            return Progress { stage: "Straightening tracks", completed: self.work, total: self.work.saturating_add(1) };
        }
        if self.command == super::parallel_fix::PROPOSE_PARALLEL_RUN_FIX && self.phase == 0 {
            return Progress { stage: "Planning parallel-run spacing", completed: self.work, total: self.work.saturating_add(1) };
        }
        if self.command == MERGE_TRACKS && self.phase == 0 {
            return Progress { stage: "Planning track merge", completed: self.work, total: self.work.saturating_add(1) };
        }
        if self.command == GLOSS_TRACKS && self.phase == 0 {
            return Progress { stage: "Glossing tracks", completed: self.work, total: self.work.saturating_add(1) };
        }
        if self.command == RETRACE_TRACKS && self.phase == 0 {
            return Progress { stage: "Retracing tracks", completed: self.work, total: self.work.saturating_add(1) };
        }
        if matches!(self.command, crate::STITCH_ZONES | crate::FENCE_ROUTE) && (self.phase == 0 || self.phase == PHASE_DONE) {
            let done = self.phase == PHASE_DONE;
            let active_stage = if self.command == crate::FENCE_ROUTE { "Planning via fence" } else { "Planning zone stitching" };
            return Progress {
                stage: if done { "Prepared" } else { active_stage },
                completed: self.work,
                total: self.work.saturating_add(usize::from(!done)),
            };
        }
        if self.phase == PHASE_LOOP_REMOVAL {
            return Progress { stage: "Removing redundant loops", completed: self.work, total: self.work.saturating_add(1) };
        }
        if matches!(self.command, fanout::FANOUT_PADS | ESCAPE_PADS) && self.phase == 0 {
            return Progress {
                stage: if self.command == ESCAPE_PADS { "Planning signal escapes" } else { "Planning fan-out" },
                completed: self.work,
                total: self.work.saturating_add(1),
            };
        }
        if is_unroute(self.command) && (self.phase == 0 || self.phase == PHASE_DONE) {
            let done = self.phase == PHASE_DONE;
            return Progress {
                stage: match (done, self.command) {
                    (true, _) => "Prepared",
                    (false, unroute::part::UNROUTE_PART) => "Planning part unroute",
                    _ => "Planning connection unroute",
                },
                completed: self.work,
                total: self.work.saturating_add(usize::from(!done)),
            };
        }
        if self.phase == 5
            && let Some(regeneration) = &self.regeneration
        {
            let (completed, total) = regeneration.state.progress();
            return Progress { stage: "Regenerating teardrops", completed, total };
        }
        if self.phase == 6
            && let Some(finalize) = &self.finalize
        {
            return match &finalize.final_check {
                FinalCheck::Size(check) => {
                    let (completed, total) = check.as_ref().progress(&finalize.project);
                    Progress { stage: "Checking board size", completed, total }
                }
                FinalCheck::Zones { completed, total, .. } => {
                    let (completed, total) = if *total == 0 { (1, 1) } else { ((*completed).min(*total), *total) };
                    Progress { stage: "Validating board zones", completed, total }
                }
            };
        }
        let total = if let Some(carry) = &self.carry {
            carry.total(&self.context.source.snapshot)
        } else {
            self.lands.as_ref().map_or(1, |lands| {
                let n = lands.len() + self.candidate.as_ref().map_or(0, |p| p.board.tracks.len() + p.board.vias.len());
                n.saturating_mul(n.saturating_sub(1)) / 2
            })
        };
        Progress {
            stage: match self.phase {
                0 if self.carry.is_some() => "Carrying attached tracks",
                0 => "Preparing copper edit",
                1 => "Preparing pad contacts",
                2 => "Checking copper contacts",
                3 => "Validating route",
                4 => "Checking route replacements",
                5 => "Regenerating teardrops",
                6 => "Checking board size",
                PHASE_LOOP_REMOVAL => "Removing redundant loops",
                _ => "Prepared",
            },
            completed: self.work.min(total),
            total,
        }
    }
    /// Shared cooperative cancellation. A host sets it to stop the job; work that cannot yield
    /// mid-step, such as a fan-out's zone fill, samples it too. Once it is set, the next step
    /// (or the one in progress) finishes the job with no result and no candidate.
    pub fn cancellation(&self) -> Arc<AtomicBool> {
        self.canceled.clone()
    }
    /// Finish a cancelled job: drop pending work and any result, so `take_result` returns
    /// `Ok(None)` like other cancelled snapshot jobs.
    fn finish_canceled(&mut self) -> bool {
        self.stitch = None;
        self.unroute = None;
        self.merge = None;
        self.gloss = None;
        self.retrace = None;
        self.fanout = None;
        self.parallel_fix = None;
        self.fill_worker = None;
        self.worker_fill = None;
        self.escape_documents = None;
        self.regeneration = None;
        self.finalize = None;
        self.loop_planner = None;
        self.replacement_validation = None;
        self.arc_contacts = None;
        self.inspection_copper = None;
        self.via_inspection = None;
        self.result = None;
        self.phase = PHASE_DONE;
        true
    }
    /// Advance bounded contact/placement batches, yielding between preparation phases. Errors
    /// terminate the job without a candidate; a zero budget performs no work. A set
    /// [`Self::cancellation`] finishes the job without a result, including when it was set while
    /// this step ran and the step failed or completed.
    pub fn step(&mut self, budget: usize) -> bool {
        if self.phase == PHASE_DONE && self.escape_documents.is_none() {
            return true;
        }
        if self.canceled.load(Ordering::Acquire) {
            return self.finish_canceled();
        }
        if budget == 0 {
            return false;
        }
        if let Some(search) = self.stop.take() {
            return search.step(self, budget);
        }
        // Both the ordinary and regenerated paths have now finalized the candidate. Check
        // the native folder in batches before exposing either a preview or an applied edit.
        let advanced = if let Some(encoder) = &mut self.escape_documents {
            encoder.step(budget).map(|documents| documents.is_some()).map_err(CommandError::InvalidParams)
        } else {
            self.advance(budget).map(|done| done && self.escape_documents.is_none())
        };
        if self.canceled.load(Ordering::Acquire) {
            return self.finish_canceled();
        }
        let done = match advanced {
            Ok(done) => done,
            Err(error) => {
                self.parallel_fix = None;
                self.stitch = None;
                self.regeneration = None;
                self.finalize = None;
                self.loop_keep.clear();
                self.loop_planner = None;
                self.loop_members = None;
                self.replacement_validation = None;
                self.arc_contacts = None;
                self.result = Some(Err(error));
                self.phase = PHASE_DONE;
                true
            }
        };
        if done {
            self.escape_documents = None;
        }
        if done && let Some(search) = self.cursor.take() {
            return search.advance(self);
        }
        done
    }
    /// Consume the complete validated candidate once. Pending work returns None and failed
    /// validation returns its ordinary command error, never a partially accepted route.
    pub fn take_result(&mut self) -> Result<Option<PreparedCopperEdit>, CommandError> {
        if self.escape_documents.is_some() {
            return Ok(None);
        }
        self.result.take().transpose()
    }
    /// Whether a connected Highlight collisions drag asked to keep overlapping copper as warnings.
    fn allows_copper_collisions(&self) -> bool {
        self.command == RESHAPE_TRACKS && self.params["allow_copper_collisions"].as_bool() == Some(true)
    }
    /// Capture and enforce class dimensions using the same candidate contacts as regeneration.
    /// With `defer_short`, a distinct-intended-nets refusal is returned beside the rules, so
    /// compound validation can still identify the stationary blockers.
    fn candidate_class_rules(
        &self,
        view: BoardView<'_>,
        geometry: &BoardGeometry,
        rules: Option<&NetRules>,
        defer_short: bool,
    ) -> Result<(Option<Context>, Option<CommandError>), CommandError> {
        let context = rules.map(|rules| rules.capture(view, geometry)).transpose()?;
        let mut deferred = None;
        if let Some(context) = &context {
            for item in &geometry.items {
                let Ok(id) = Uuid::parse_str(&item.name) else { continue };
                if !self.added.contains(&id) {
                    continue;
                }
                if !self.allows_copper_collisions() && item.intended_nets.len() > 1 {
                    reject_short(
                        defer_short,
                        &mut deferred,
                        CommandError::InvalidParams("This copper would connect distinct intended nets.".into()),
                    )?;
                }
                if let Some(policy) = context.rules_for(&item.name).filter(|policy| policy.has_dimensions()) {
                    if let Ok(index) = view.tracks().binary_search_by_key(&id, |track| track.id) {
                        policy.track_width(Some(view.tracks()[index].width_nm))?;
                    }
                    if let Ok(index) = view.arc_tracks().binary_search_by_key(&id, |arc| arc.id) {
                        policy.track_width(Some(view.arc_tracks()[index].width_nm))?;
                    }
                    if let Ok(index) = view.vias().binary_search_by_key(&id, |via| via.id) {
                        let via = &view.vias()[index];
                        policy.via_sizes(Some(via.diameter_nm), Some(via.drill_nm))?;
                    }
                }
            }
        }
        Ok((context, deferred))
    }

    /// For an interactive route with layer changes, refuse an added via land too close to a
    /// non-plated hole at the candidate's final sizes and resolved net clearance.
    fn check_route_via_holes(
        &self,
        land_count: usize,
        view: BoardView<'_>,
        geometry: &BoardGeometry,
        context: Option<&Context>,
    ) -> Result<(), CommandError> {
        if !self.check_route_vias {
            return Ok(());
        }
        let via_start = land_count + view.tracks().len();
        let baseline = self.context.source.effective.values.clearance_nm;
        for (offset, via) in view.vias().iter().enumerate().filter(|(_, via)| self.added.contains(&via.id)) {
            let index = via_start + offset;
            let clearance = context.and_then(|rules| rules.object(index)).map_or(Ok(baseline), |policy| policy.clearance_nm())?;
            if geometry.mechanical_violation(index, clearance) {
                return Err(CommandError::InvalidParams(format!(
                    "Via land at ({}, {}) is too close to a non-plated hole.",
                    via.at.x_nm, via.at.y_nm
                )));
            }
        }
        Ok(())
    }

    /// Collect newly added or reshaped track and via IDs, excluding displaced neighbors.
    fn collect_added_copper(&self, candidate: Option<&Project>) -> (Vec<Uuid>, Vec<Uuid>) {
        let Some(view) = candidate
            .filter(|_| matches!(self.command, ADD_TRACKS | RESHAPE_TRACKS))
            .and_then(|project| project.board_view(self.context.source.target))
        else {
            return (Vec::new(), Vec::new());
        };
        let mut added_tracks: Vec<Uuid> = view
            .tracks()
            .iter()
            .map(|t| t.id)
            .chain(view.arc_tracks().iter().map(|arc| arc.id))
            .filter(|id| self.added.contains(id) && !self.displaced.contains(id))
            .collect();
        added_tracks.sort_unstable();
        let mut added_vias: Vec<Uuid> =
            view.vias().iter().filter(|v| self.added.contains(&v.id) && !self.displaced.contains(&v.id)).map(|v| v.id).collect();
        added_vias.sort_unstable();
        (added_tracks, added_vias)
    }

    /// Take the loop-removal report (or synthesize the empty/added-only report when
    /// `remove_loops` or `dry_run` was requested without running the planner), reconciling
    /// `removed_teardrops` against the final regenerated board so dry runs match applied edits.
    fn take_loop_removal_report(&mut self, candidate: Option<&Project>) -> (Option<LoopRemovalReport>, Vec<Uuid>, Vec<Uuid>, bool) {
        let (remove_loops, mut dry_run, _) = loop_flags(self.command, &self.params);
        let synthesize_loop = remove_loops || dry_run;
        if matches!(self.command, MERGE_TRACKS | GLOSS_TRACKS | RETRACE_TRACKS) {
            dry_run = self.params["dry_run"].as_bool().unwrap_or(false);
        }
        let (added_tracks, added_vias) = self.collect_added_copper(candidate);
        let mut loop_removal = self.loop_removal.take().or_else(|| {
            if synthesize_loop {
                Some(LoopRemovalReport {
                    skipped_copper_collisions: remove_loops && self.allows_copper_collisions(),
                    added_tracks: added_tracks.clone(),
                    added_vias: added_vias.clone(),
                    ..LoopRemovalReport::default()
                })
            } else {
                None
            }
        });
        if let (Some(report), Some(project)) = (&mut loop_removal, candidate)
            && !self.context.source.snapshot.board.teardrops.is_empty()
        {
            let surviving: BTreeSet<Uuid> = project.board.teardrops.iter().map(|td| td.id).collect();
            let mut removed_teardrops: Vec<Uuid> =
                self.context.source.snapshot.board.teardrops.iter().filter(|td| !surviving.contains(&td.id)).map(|td| td.id).collect();
            removed_teardrops.sort_unstable();
            report.removed_teardrops = removed_teardrops;
        }
        (loop_removal, added_tracks, added_vias, dry_run || self.is_replacement_dry_run())
    }

    /// Finish the existing path immediately after its own checks. Compound routes reach this
    /// only after replacement validation, avoiding an extra browser batch for ordinary edits.
    /// Run shared candidate validation, relation finalization (reusing the budgeted island build
    /// when relations exist) and document-size checking here on the worker so dry runs match
    /// apply and committing on the editor thread only publishes the prepared snapshot.
    /// A replacement or pair-route dry run drops its candidate after those checks pass.
    fn finish_prepared(&mut self) -> Result<(), CommandError> {
        let mut candidate = self.candidate.take();
        let (loop_removal, added_tracks, added_vias, dry_run) = self.take_loop_removal_report(candidate.as_deref());
        let mut prepared_highest = None;
        let relation_groups = self.relation_groups.take();
        if !self.capturing_review
            && let Some(project) = candidate.take()
        {
            let contacts = self
                .lands
                .as_deref()
                .zip(relation_groups.as_deref())
                .map(|(lands, groups)| crate::board::relations::islands::Contacts { lands, groups });
            let command = self.command;
            let (prepared, highest) = Session::prepare_change_from_snapshot_with_contacts(
                Some(&self.context.source.snapshot),
                self.context.source.revision(),
                self.defer_net_reconciliation,
                self.relation_stage,
                Arc::unwrap_or_clone(project),
                Project::reconcile_nets,
                |disclosure| refuse_relation_loss(command, disclosure),
                contacts,
            )?;
            candidate = Some(Arc::new(prepared));
            prepared_highest = Some(highest);
        }
        if self.command == ESCAPE_PADS
            && let Some(project) = &candidate
        {
            self.escape_documents = Some(Box::new(crate::persistence::DocumentsEncoder::size_preflight(project.clone())));
        }
        // A dry run passes the same transaction checks as an applied replacement, then
        // publishes nothing: no revision, history or observer change.
        if self.is_replacement_dry_run() {
            (candidate, prepared_highest) = (None, None);
        }
        let clearance_collisions = std::mem::take(&mut self.clearance_collisions);
        self.result = Some(Ok(PreparedCopperEdit {
            shove_landing: None,
            stop_landing: None,
            displacements: if self.command == RESHAPE_TRACKS { self.displacements.take() } else { None },
            clearance_collisions,
            source: self.context.source.clone(),
            candidate,
            prepared_highest,
            command: self.command,
            params: self.params.clone(),
            class_rules: self.class_rules.take(),
            report: self.take_report(),
            loop_removal,
            added_tracks,
            added_vias,
            dry_run,
            via_inspection: self.via_inspection.take(),
            created: self.created.take(),
        }));
        self.phase = PHASE_DONE;
        self.work = 0;
        Ok(())
    }
    /// Finalize relations and schedule budgeted document validation on a board with active
    /// teardrops. Lock edits retain the original records, so the size check must validate them;
    /// regeneration already checked every surviving intent for a geometry edit.
    fn start_final_checks(&mut self, mut next: Project, highest: u64, class_rules: Option<Context>, regenerated: bool) -> Result<(), CommandError> {
        let source = &self.context.source;
        if !self.capturing_review && self.relation_stage == crate::board::relations::RelationStage::Outer {
            let relation_groups = self.relation_groups.take();
            let contacts = self
                .lands
                .as_deref()
                .zip(relation_groups.as_deref())
                .map(|(lands, groups)| crate::board::relations::islands::Contacts { lands, groups });
            let previous = Some(source.snapshot.as_ref()).filter(|p| p.same_document(&next));
            let disclosure = Session::finalize_relations_with_contacts(
                previous,
                &mut next,
                (source.revision() + 1).max(highest),
                &crate::board::relations::RelationInput::default(),
                contacts,
                true,
            )?;
            refuse_relation_loss(self.command, &disclosure)?;
        }
        let final_check = if Session::needs_board_size_check(Some(&source.snapshot), &next) {
            FinalCheck::Size(Box::new(crate::persistence::BoardSizeCheck::new(!regenerated)))
        } else {
            let total = crate::board::zones::ZoneValidationSteps::total(&next);
            FinalCheck::Zones { steps: crate::board::zones::ZoneValidationSteps::new(), completed: 0, total }
        };
        self.finalize = Some(PendingFinalize { project: next, highest, class_rules, final_check });
        self.phase = 6;
        self.work = 0;
        Ok(())
    }

    /// Whether this edit still needs a cleanup pass.
    fn needs_loop_removal(&self) -> bool {
        loop_flags(self.command, &self.params).0 && self.loop_removal.is_none() && !self.allows_copper_collisions()
    }
    /// Initialize the resumable loop-removal planner when [`Self::needs_loop_removal`] asks for it;
    /// returns `false` when no loop removal is requested.
    fn start_loop_removal(&mut self) -> bool {
        let remove_vias = loop_flags(self.command, &self.params).2;
        if !self.needs_loop_removal() {
            return false;
        }
        let (Some(candidate), Some(lands)) = (self.candidate.take(), self.lands.clone()) else {
            return false;
        };
        let members = self.loop_members.take().unwrap_or_default();
        let kept = if self.command == REMOVE_LOOPS { std::mem::take(&mut self.loop_keep) } else { self.added.clone() };
        // `replacements: []` also requests compound clearance, without displacing any IDs.
        let displaced = self.displacements.as_ref().map(|_| self.displaced.clone());
        let source = self.context.source.snapshot.clone();
        let mut preserved = BTreeMap::new();
        if !self.history.preserved_segments.is_empty() || self.history.via_steps.iter().any(|&(_, disabled)| disabled) {
            let legs: BTreeSet<_> = self.history.preserved_segments.iter().copied().collect();
            let vias: BTreeMap<_, _> = self.history.via_steps.iter().copied().collect();
            for (&id, &(kind, index)) in &self.route {
                // A vertex follows its incoming straight. Rounded corners inherit the leg's
                // policy; a layer change has its own accepted gesture, even at a fixed head.
                let vertex = kind == "vertex";
                let segment = if vertex { index.saturating_sub(1) } else { index };
                let disabled = if vertex { vias.get(&index).copied() } else { None }.unwrap_or_else(|| legs.contains(&segment));
                let terminal = !vertex && self.history.terminal_segment == Some(segment);
                preserved.insert(id, (2 * segment + usize::from(vertex), disabled, terminal));
            }
        }
        self.loop_planner = Some(loops::Planner::with_preserved(
            source,
            candidate,
            lands,
            members,
            kept,
            displaced,
            remove_vias,
            preserved,
            self.command == RESHAPE_TRACKS,
        ));
        true
    }
    /// Advance loop removal in bounded units; dropping the job cancels unfinished work cleanly.
    fn advance_loop_removal(&mut self, budget: usize) -> Result<bool, CommandError> {
        if let Some(mut pending) = self.joining.take() {
            let Some(query) = pending.2.step(budget)? else {
                self.joining = Some(pending);
                return Ok(false);
            };
            let (candidate, mut report, _) = *pending;
            let rounded = self.round_joints(&candidate, &mut report, &query)?;
            let changed = rounded.is_some();
            return self.settle_loop_removal(rounded.map_or(candidate, Arc::new), report, changed);
        }
        let Some(planner) = &mut self.loop_planner else {
            self.finish_prepared()?;
            return Ok(true);
        };
        let prepared = planner.step(budget);
        self.work = planner.completed();
        let Some(prepared) = prepared else {
            return Ok(false);
        };
        self.loop_planner = None;
        let (candidate, report) = prepared?;
        if self.command == REMOVE_LOOPS && !report.changed() {
            self.candidate = None;
            self.loop_removal = Some(report);
            self.finish_prepared()?;
            return Ok(true);
        }
        if let (Some(radius_nm), Some(created)) = (self.joint_radius_nm(), &self.created)
            && round_corners::route::has_joint(&candidate, &created.tracks, &self.displaced, radius_nm)
        {
            let mut source = self.context.source.clone();
            source.snapshot = candidate.clone();
            self.joining = Some(Box::new((candidate, report, crate::board::clearance::preparation::Preparation::new(source))));
            return Ok(false);
        }
        let changed = report.changed();
        self.settle_loop_removal(candidate, report, changed)
    }

    /// The radius for the joints of a new route, when the command asks to round them.
    fn joint_radius_nm(&self) -> Option<i64> {
        (self.command == ADD_TRACKS && self.params.get("round_joints").and_then(Value::as_bool) == Some(true))
            .then(|| self.params.get("corner_radius_nm").and_then(Value::as_i64))
            .flatten()
    }

    /// Round the joints of the new route on the board that loop removal left, and add the arcs to
    /// the route's copper and to `report`. Returns `None` when every joint stays as it is.
    fn round_joints(
        &mut self,
        candidate: &Project,
        report: &mut LoopRemovalReport,
        query: &Arc<crate::board::clearance::ClearanceQuery>,
    ) -> Result<Option<Project>, CommandError> {
        let last_vertex = self.params["points"].as_array().map_or(0, |points| points.len().saturating_sub(1));
        let (Some(radius_nm), Some(created)) = (self.joint_radius_nm(), self.created.as_mut()) else { return Ok(None) };
        let corners = created.corners.get_or_insert_with(Default::default);
        let rounded = round_corners::route::round_joints(
            &self.context.source,
            candidate,
            &created.tracks,
            &self.displaced,
            (radius_nm, last_vertex),
            query,
            corners,
        )?;
        for &(vertex, arc, _) in &corners.joints {
            self.added.insert(arc);
            self.route.insert(arc, ("vertex", vertex));
            report.added_tracks.push(arc);
        }
        created.tracks.retain(|id| !corners.removed.contains(id));
        report.added_tracks.retain(|id| !corners.removed.contains(id));
        report.added_tracks.sort_unstable();
        for id in &corners.removed {
            self.added.remove(id);
            self.route.remove(id);
        }
        Ok(rounded)
    }

    /// Take over the board after loop removal and joint rounding. `changed` tells that copper
    /// other than the validated route changed, so contacts computed before it no longer hold.
    fn settle_loop_removal(&mut self, candidate: Arc<Project>, report: LoopRemovalReport, changed: bool) -> Result<bool, CommandError> {
        // Rounded joints leave the report without a removal, and a removal can leave them sharp.
        let changed = changed || report.changed();
        if changed {
            self.relation_groups = None;
            self.via_inspection = None;
        }
        let needs_revalidation =
            !candidate.board.teardrops.is_empty() || (changed && (has_placed_net_ties(&candidate) || self.needs_relation_islands(&candidate)));
        let needs_via_inspection = self.inspect_vias && self.via_inspection.is_none();
        if (needs_revalidation || needs_via_inspection)
            && let Some(lands) = &self.lands
        {
            // Rebuild copper contacts and run teardrop regeneration, net-tie validation,
            // relation island checks, or routed via inspection against the post-loop-removal
            // board before finalizing.
            self.relation_groups = None;
            self.relation_only_contacts = !needs_revalidation;
            self.builder = Some(IslandBuilder::new(lands, &candidate.board.tracks, &candidate.board.vias));
            self.via_next = 0;
            self.assigned.clear();
            self.candidate = Some(candidate);
            self.loop_removal = Some(report);
            self.phase = 2;
            self.work = 0;
            return Ok(false);
        }
        self.candidate = Some(candidate);
        self.loop_removal = Some(report);
        self.finish_prepared()?;
        Ok(true)
    }
    /// Advance one bounded stage of connected-drag planning before constructing the private edit.
    /// Dropping the job discards the search, including any partial displacements.
    fn advance_drag(&mut self, budget: usize) -> Result<bool, CommandError> {
        if self.drag.is_none() {
            let query = match self.context.replacement_source.try_lock() {
                Ok(mut pending) => pending.step(budget)?,
                Err(std::sync::TryLockError::WouldBlock) => return Ok(false),
                Err(std::sync::TryLockError::Poisoned(_)) => return Err(CommandError::Unavailable("Drag obstacle preparation failed.".into())),
            };
            let Some(query) = query else { return Ok(false) };
            let merge_same_net = loop_flags(self.command, &self.params).0 && !self.allows_copper_collisions();
            self.drag = Some(crate::board::route::Search::drag(
                query,
                param(&self.params, "tracks")?,
                param(&self.params, "mode")?,
                self.cursor.is_some(),
                merge_same_net,
            ));
        }
        let Some(plan) = self.drag.as_mut().and_then(|s| s.step(budget.min(8))) else { return Ok(false) };
        self.drag = None;
        let plan = plan?;
        if plan.outcome != crate::board::route::Outcome::Reached {
            if let Some(blocker) = plan.blocker {
                return Err(CommandError::CopperCollision { blockers: BTreeSet::from([blocker]) });
            }
            return Err(CommandError::InvalidParams(format!("Segment drag refused ({:?}).", plan.outcome)));
        }
        self.displacements = Some(replacements::Changes { tracks: plan.replacements, vias: plan.via_moves });
        Ok(false)
    }
    /// Capture original pad lands incrementally for contact preservation on straight or arc boards.
    fn capture_source_lands(&mut self, budget: usize) -> Result<bool, CommandError> {
        let source = &self.context.source;
        let view = source.snapshot.board_view(source.target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let mut base = match self.context.base.try_lock() {
            Ok(base) => base,
            Err(TryLockError::WouldBlock) => return Ok(false),
            Err(TryLockError::Poisoned(_)) => return Err(CommandError::Unavailable("copper preparation state is unavailable".into())),
        };
        if base.ready.is_none() {
            let next = base.next;
            let count = budget.min(32);
            let projected = lands_from_footprints(view.footprints_batch(&mut base.projection, next, count));
            base.lands.extend(projected);
            base.next = base.next.saturating_add(count);
            if base.next < source.snapshot.board.footprints.len() {
                return Ok(false);
            }
            base.lands.iter().try_for_each(Land::validate_material).map_err(CommandError::Unavailable)?;
            base.ready = Some(Arc::new(std::mem::take(&mut base.lands)));
        }
        self.lands = base.ready.clone();
        Ok(true)
    }

    /// Validate a route candidate on a board with circular copper arcs, in place of the
    /// straight-only incremental contact phases. Supported ordinary track/via edits, pad fan-out,
    /// footprint pitch moves, and pair, bundle, radius and guide routes share this path, including compound
    /// displacements. Unsupported commands fail with the shared arc refusal before contact
    /// building. A pitch move checks its moved pads for shorts too and, as on a board without
    /// arcs, is not judged by class dimensions or via-hole spacing.
    ///
    /// Each call projects at most 32 footprints or advances the mixed pad, track, via and arc
    /// island walk by `budget` pair units and returns `Ok(false)`, so the host can repaint and
    /// observe cancellation between calls. Once the walk completes, one input-sized unit groups
    /// the islands, joins direct pad contacts and projects the arc-aware geometry, then runs
    /// every check against those same contacts: shorts, net-tie contacts, class dimensions and
    /// via-hole spacing as DRC sees them, plus requested routed via inspection. When a relation
    /// names a placed footprint, the lands and pad-joined groups are kept for relation
    /// finalization, so no stage rebuilds the islands outside the budget. Replacements
    /// continue to the shared compound validation in phase 4, which treats the arcs as
    /// stationary copper and keeps the inspection for the result. The job publishes nothing on
    /// failure, and the candidate arcs are accepted only after these checks pass.
    fn advance_arc_route(&mut self, budget: usize, defer_short: bool) -> Result<bool, CommandError> {
        if !matches!(
            self.command,
            ADD_TRACKS
                | ADD_VIA
                | ADD_VIA_ARRAY
                | MOVE_TRACKS
                | RESHAPE_TRACKS
                | REPLACE_TRACK_PATH
                | SET_TRACK_WIDTH
                | SET_PROPERTY
                | SET_VIA_SIZE
                | SET_VIA_SPAN
                | super::super::via_nets::SET_VIA_NET
                | crate::FENCE_ROUTE
                | crate::STITCH_ZONES
                | DELETE_TRACKS
                | REMOVE_LOOPS
                | super::straighten::STRAIGHTEN_TRACKS
                | super::pair_route::ROUTE_PAIR
                | super::bundle_route::ROUTE_BUNDLE
                | fanout::FANOUT_PADS
                | ESCAPE_PADS
                | ALIGN_FOOTPRINTS
                | crate::board::radius_route::ROUTE_RADIUS
                | crate::board::circular_guide::ROUTE_GUIDE
        ) {
            return Err(CommandError::Unavailable(crate::board::arc::UNSUPPORTED.into()));
        }
        if self.contact_check.is_some() {
            if !self.capture_source_lands(budget)? {
                return Ok(false);
            }
            let view = self
                .context
                .source
                .snapshot
                .board_view(self.context.source.target)
                .ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
            if let (Some(check), Some(lands)) = (self.contact_check.as_mut(), self.lands.as_deref())
                && check.step(view, lands, budget)?
            {
                self.contact_check = None;
            }
            self.work = self.work.saturating_add(budget);
            return Ok(false);
        }
        let candidate = self.candidate.clone().ok_or_else(|| CommandError::Unavailable("missing route candidate".into()))?;
        let source = &self.context.source;
        let view = candidate.board_view(source.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let build = self.arc_contacts.get_or_insert_with(Default::default);
        let walking = build.walking();
        let Some(contacts) = build.step(view, budget).map_err(CommandError::Unavailable)? else {
            if walking {
                self.work = self.work.saturating_add(budget);
            }
            return Ok(false);
        };
        self.arc_contacts = None;
        let arc_contacts::Contacts { lands, arcs, copper, members, merged } = contacts;
        // Direct pad contacts join islands for naming only when a via carries an explicit
        // assignment, and for shorts also when pads moved, as in the synchronous short check and
        // routed inspection.
        let moves_pads = !self.moved_footprints.is_empty();
        let assigned = view.vias().iter().any(|via| via.net_assignment.is_some());
        let named = if assigned { &merged } else { &members };
        let pad_ties = (assigned || moves_pads).then(|| DirectPadTies::capture(view));
        let joined = if pad_ties.is_some() { &merged } else { &members };
        if self.inspect_vias && self.via_inspection.is_none() {
            self.via_inspection = Some(match view.require_no_teardrops() {
                Ok(()) => {
                    let presentation = view.net_presentation_from_contacts(&lands, named, false, None);
                    view.inspect_routed_with_contacts(Ok((&copper, &presentation)))
                }
                Err(error) => view.inspect_routed_with_contacts(Err(&error)),
            });
        }
        if self.relation_only_contacts {
            let needs_relations = self.needs_relation_islands(&candidate);
            self.lands = needs_relations.then(|| Arc::new(lands));
            self.relation_groups = needs_relations.then_some(merged);
            self.relation_only_contacts = false;
            self.finish_prepared()?;
            return Ok(true);
        }
        let items = CopperItems { lands: &lands, tracks: view.tracks(), vias: view.vias(), arcs: view.arc_tracks() };
        if !self.allows_copper_collisions()
            && let Some(join) =
                short_from_members(&candidate, items, joined, &self.added, &self.moved_footprints, None, pad_ties.as_ref(), &RouteIndex::new())
        {
            let message = |a: &str, b: &str| {
                if moves_pads { format!("this move would connect nets {a} and {b}") } else { format!("This copper would connect nets {a} and {b}.") }
            };
            let error = join.refuse(message, &self.route);
            reject_short(defer_short, &mut self.deferred_short, error)?;
        }
        // Forward the completed lands and logical groups, in the lands, tracks, vias, arcs node
        // order, so relation finalization in `finish_prepared` reuses them instead of a second
        // unbudgeted mixed-island walk. Like the straight phases, keep them only when a relation
        // names a placed footprint; the groups describe this same candidate board.
        let (needs_relations, remove_loops) = (self.needs_relation_islands(&candidate), self.needs_loop_removal());
        self.lands = (needs_relations || remove_loops).then(|| Arc::new(lands.clone()));
        self.relation_groups = needs_relations.then(|| merged.clone());
        self.loop_members = remove_loops.then(|| merged.clone());
        let geometry = BoardGeometry::project_contacts(view, lands, copper, members, merged, arcs);
        if let Err(error) = validate_tie_contacts(&source.snapshot, view.target, &geometry, &self.added, &self.moved_footprints) {
            reject_short(defer_short, &mut self.deferred_short, error)?;
        }
        if !moves_pads {
            let rules = NetRules::new(view, source.effective.clone())?;
            let (class_rules, deferred) = self.candidate_class_rules(view, &geometry, rules.as_ref(), defer_short)?;
            if let Some(error) = deferred {
                self.deferred_short.get_or_insert(error);
            }
            self.check_route_via_holes(geometry.lands.len(), view, &geometry, class_rules.as_ref())?;
            self.class_rules = class_rules;
        }
        self.builder = None;
        if self.replacement_origins.is_some() {
            self.replacement_geometry = Some(Arc::new(geometry));
            self.phase = 4;
            self.work = 0;
            return Ok(false);
        }
        if let Some(error) = self.deferred_short.take() {
            return Err(error);
        }
        if self.start_loop_removal() {
            self.phase = PHASE_LOOP_REMOVAL;
            self.work = 0;
            return Ok(false);
        }
        self.finish_prepared()?;
        Ok(true)
    }

    /// Round the corners of a new route that asks for a corner radius, before the candidate is
    /// checked. The arcs join the added copper, and a segment that they use up leaves it.
    /// A route with a corner to round is refused on a board with teardrops, as every arc edit is;
    /// a route without one, such as a single straight segment, is added as drawn.
    fn round_route(
        &mut self,
        candidate: Option<Project>,
        query: Option<Arc<crate::board::clearance::ClearanceQuery>>,
    ) -> Result<Option<Project>, CommandError> {
        let radius_nm = match self.command {
            ADD_TRACKS => self.params.get("corner_radius_nm"),
            crate::board::circular_guide::ROUTE_GUIDE => self.params.get("prefix").and_then(|p| p.get("corner_radius_nm")),
            _ => None,
        }
        .and_then(Value::as_i64);
        let (Some(radius_nm), Some(created), Some(sharp)) = (radius_nm, self.created.as_mut(), candidate.as_ref()) else { return Ok(candidate) };
        // The shared classifier reports sharp width transitions even when no arc is needed.
        let (rounded, corners) = round_corners::route::round_route(
            &self.context.source,
            sharp,
            &created.tracks,
            radius_nm,
            self.command == crate::board::circular_guide::ROUTE_GUIDE,
            query,
        )?;
        created.tracks.retain(|id| !corners.removed.contains(id));
        for (arc, arriving) in &corners.arcs {
            self.added.insert(*arc);
            // A refusal names the arc by the route vertex that it replaces.
            if let Some(&(_, segment)) = self.route.get(arriving) {
                self.route.insert(*arc, ("vertex", segment + 1));
            }
        }
        for id in &corners.removed {
            self.added.remove(id);
            self.route.remove(id);
        }
        created.corners = Some(corners);
        Ok(rounded.or(candidate))
    }

    /// Shared native/browser phases use exactly the synchronous command's geometry and short policy.
    /// Added tracks and vias are refused first when they enter a footprint rule area forbidding them.
    /// A contact-preserving `pcb.move_items` builds and checks its candidate in one phase-0 step
    /// through the synchronous command's `move_candidate`, then needs only relation contacts.
    fn advance(&mut self, budget: usize) -> Result<bool, CommandError> {
        if matches!(self.command, crate::STITCH_ZONES | crate::FENCE_ROUTE) && self.phase == 0 {
            let source = &self.context.source;
            let canceled = self.canceled.clone();
            let planner = self.stitch.get_or_insert_with(|| {
                use crate::board::stitch::verify::Planner;
                let plan =
                    if self.command == crate::FENCE_ROUTE { Planner::fence_route_with_browser_isolation } else { Planner::with_browser_isolation };
                plan(source.snapshot.clone(), source.target(), self.params.clone(), canceled, self.browser_fill)
            });
            let result = planner.step(budget);
            self.work = planner.completed();
            let Some(result) = result else { return Ok(false) };
            let (candidate, report) = result?;
            self.stitch = None;
            self.candidate = candidate.map(Arc::new);
            self.report = Some(report);
            if self.enter_post_edit_contacts()? {
                return Ok(false);
            }
            self.finish_prepared()?;
            return Ok(true);
        }
        // Radius authoring reuses the source query across superseded pointer requests.
        if self.phase == 0
            && let Some(operation) = through_vias_only(self.command)
        {
            let source = &self.context.source;
            let view = source.snapshot.board_view(source.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
            view.require_through_vias(operation).map_err(CommandError::Unavailable)?;
        }
        if matches!(self.command, crate::board::radius_route::ROUTE_RADIUS | crate::board::circular_guide::ROUTE_GUIDE) && self.phase == 0 {
            let query = match self.context.replacement_source.try_lock() {
                Ok(mut pending) => pending.step(budget)?,
                Err(TryLockError::WouldBlock) => return Ok(false),
                Err(TryLockError::Poisoned(_)) => return Err(CommandError::Unavailable("Radius obstacle preparation failed.".into())),
            };
            let Some(query) = query else { return Ok(false) };
            let mut working = self.context.source.clone();
            let mut prefix_ids = None;
            if let Some(prefix) = self.params.get("prefix") {
                if self.command != crate::board::circular_guide::ROUTE_GUIDE {
                    return Err(CommandError::InvalidParams("Only guided routing accepts a prefix.".into()));
                }
                let last = prefix["points"].as_array().and_then(|p| p.last());
                let last_layer = prefix["layer_changes"].as_array().and_then(|c| c.last()).map(|c| &c["layer"]).unwrap_or(&prefix["layer"]);
                let parse_layer = |value: &Value| value.as_str().and_then(|s| Uuid::parse_str(s).ok());
                let prefix_layer = parse_layer(last_layer);
                let arc_layer = parse_layer(&self.params["layer"]);
                if last != Some(&self.params["from"]) || prefix_layer.is_none() || prefix_layer != arc_layer {
                    return Err(CommandError::InvalidParams("The ordinary prefix must end at the arc pickup on its layer.".into()));
                }
                self.displacements =
                    replacements::Changes::from_params(prefix)?.or(Some(replacements::Changes { tracks: Vec::new(), vias: Vec::new() }));
                let (edit, contacts) = if let Some(mut pending) = self.rounding.take() {
                    let Some(contacts) = pending.1.step(budget)? else {
                        self.rounding = Some(pending);
                        return Ok(false);
                    };
                    (pending.0, Some(contacts))
                } else {
                    let edit = edit_candidate(&self.context.source.snapshot, ADD_TRACKS, prefix, self.displacements.as_ref())?;
                    if prefix.get("corner_radius_nm").and_then(Value::as_i64).is_some()
                        && let (Some(sharp), Some(created)) = (&edit.candidate, &edit.created)
                        && sharp.board.teardrops.is_empty()
                        && round_corners::route::has_corner(sharp, &created.tracks)
                    {
                        let mut source = self.context.source.clone();
                        source.snapshot = Arc::new(sharp.clone());
                        self.rounding = Some(Box::new((edit, crate::board::clearance::preparation::Preparation::new(source))));
                        return Ok(false);
                    }
                    (edit, None)
                };
                let prefix = prefix.clone();
                self.added = edit.added;
                self.route = edit.route;
                self.created = edit.created;
                let candidate = self
                    .round_route(edit.candidate, contacts)?
                    .ok_or_else(|| CommandError::InvalidParams("The route prefix adds no copper.".into()))?;
                // The guide report owns all prefix IDs, including any newly rounded corners.
                self.created = None;
                self.first_segment_width_nm = edit.first_segment_width_nm;
                self.replacement_origins = Some(edit.replacements.unwrap_or_default());
                prefix_ids = Some(self.added.iter().copied().collect::<Vec<_>>());
                working.snapshot = Arc::new(candidate);
                self.circular_prefix = Some(prefix);
            }
            let (candidate, arc, mut report) = crate::board::radius_route::candidate(&working, &query, &self.params)?;
            if let Some(ids) = prefix_ids {
                report["guide_route"]["prefix_copper_ids"] = json!(ids);
            }
            self.added.insert(arc.id);
            if let Some(tracks) = report["guide_route"]["tracks"].as_array() {
                for track in tracks {
                    if let Ok(id) = serde_json::from_value(track["id"].clone()) {
                        self.added.insert(id);
                    }
                }
            }
            if self.circular_prefix.is_some() {
                let view = candidate.board_view(self.context.source.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
                crate::board::footprint_rule_area::refuse_added_copper(view, &self.added)?;
            }
            self.report = Some(report);
            self.candidate = Some(Arc::new(candidate));
            self.phase = 1;
            return Ok(false);
        }
        // A length tuning plans on this worker, then continues as its path replacement: one
        // run for a single track, both runs of a pair in the same replacement.
        if self.command == super::tune::TUNE_TRACK_LENGTH {
            let plan = super::tune::plan(&self.context.source, &self.params)?;
            self.command = REPLACE_TRACK_PATH;
            self.params = Arc::new(plan.replace);
            self.tune = Some(("tune_track_length", plan.report));
            return Ok(false);
        }
        if self.command == super::tune_pair::TUNE_PAIR_LENGTH {
            let plan = super::tune_pair::plan(&self.context.source, &self.params)?;
            self.command = REPLACE_TRACK_PATH;
            self.params = Arc::new(plan.replace);
            self.tune = Some(("tune_pair_length", plan.report));
            return Ok(false);
        }
        if self.command == super::parallel_fix::PROPOSE_PARALLEL_RUN_FIX {
            return self.advance_parallel_fix(budget);
        }
        if is_unroute(self.command) && self.phase == 0 {
            return self.advance_unroute(budget);
        }
        if matches!(self.command, MERGE_TRACKS | super::straighten::STRAIGHTEN_TRACKS) && self.phase == 0 {
            return self.advance_merge(budget);
        }
        if self.command == GLOSS_TRACKS && self.phase == 0 {
            return self.advance_gloss(budget);
        }
        if self.command == RETRACE_TRACKS && self.phase == 0 {
            return self.advance_retrace(budget);
        }
        if matches!(self.command, fanout::FANOUT_PADS | ESCAPE_PADS) && self.phase == 0 {
            return self.advance_fanout(budget);
        }
        if self.phase == 0 && self.command == RESHAPE_TRACKS && self.params.get("mode").is_some() && self.displacements.is_none() {
            return self.advance_drag(budget);
        }
        // Let compound validation identify the stationary blockers of a short in diagnostic mode.
        // Keep the original refusal for shorts that have no attributable pair.
        let allow_overlap = self.allows_copper_collisions();
        let defer_short = self.collect_collisions && self.replacement_origins.is_some();
        if (1..=3).contains(&self.phase) && self.candidate.as_ref().is_some_and(|candidate| !candidate.board.arcs.is_empty()) {
            return self.advance_arc_route(budget, defer_short);
        }
        match self.phase {
            0 if is_pitch_edit(self.command, &self.params) => {
                if self.carry.is_none() {
                    let Some((candidate, moved)) = alignment_candidate(&self.context.source.snapshot, &self.params)? else {
                        self.finish_prepared()?;
                        return Ok(true);
                    };
                    if let Some(view) = self.context.source.snapshot.board_view(self.context.source.target) {
                        view.require_no_attached_arcs(&moved).map_err(CommandError::InvalidParams)?;
                    }
                    if self.context.source.snapshot.board.tracks.is_empty() || moved.is_empty() {
                        self.moved_footprints = moved;
                        self.candidate = Some(Arc::new(candidate));
                    } else {
                        self.carry = Some(CarryPass::new(candidate, moved, self.context.source.target));
                    }
                }
                if let Some(mut pass) = self.carry.take() {
                    if !pass.step(&self.context.source.snapshot, budget)? {
                        self.work = pass.completed();
                        self.carry = Some(pass);
                        return Ok(false);
                    }
                    let (candidate, moved, added) = pass.finish();
                    self.added = added;
                    self.moved_footprints = moved;
                    self.candidate = Some(Arc::new(candidate));
                }
            }
            0 if self.command == crate::board::movement::MOVE_ITEMS => {
                // The synchronous move's own candidate and checks (locks, detachment, shorts),
                // computed here on the worker; only relation contacts remain for later phases.
                let Some((candidate, footprints)) = crate::board::movement::move_candidate(&self.context.source.snapshot, &self.params)? else {
                    self.finish_prepared()?;
                    return Ok(true);
                };
                if !footprints.is_empty() {
                    return Err(CommandError::Unavailable("footprint moves are not prepared as copper edits".into()));
                }
                let candidate = Arc::new(candidate);
                let relations = self.needs_relation_islands(&candidate);
                self.candidate = Some(candidate);
                if !relations {
                    self.finish_prepared()?;
                    return Ok(true);
                }
                self.relation_only_contacts = true;
            }
            0 => {
                let (edit, query) = if let Some(mut pending) = self.rounding.take() {
                    let Some(query) = pending.1.step(budget)? else {
                        self.rounding = Some(pending);
                        return Ok(false);
                    };
                    (pending.0, Some(query))
                } else {
                    if self.command == ADD_TRACKS {
                        if self.params.get("round_joints").and_then(Value::as_bool) == Some(true)
                            && (self.joint_radius_nm().is_none() || !loop_flags(self.command, &self.params).0)
                        {
                            return Err(CommandError::InvalidParams("round_joints needs corner_radius_nm and remove_loops: true".into()));
                        }
                        self.displacements = replacements::Changes::from_params(&self.params)?;
                    }
                    // A pair or bundle route plans and builds its candidate here, on the worker, from the snapshot.
                    let edit = if self.command == super::pair_route::ROUTE_PAIR {
                        super::pair_route::candidate(&self.context.source, &self.params)?
                    } else if self.command == super::bundle_route::ROUTE_BUNDLE {
                        super::bundle_route::candidate(&self.context.source, &self.params)?
                    } else {
                        edit_candidate(&self.context.source.snapshot, self.command, &self.params, self.displacements.as_ref())?
                    };
                    if self.command == ADD_TRACKS
                        && self.params.get("corner_radius_nm").and_then(Value::as_i64).is_some()
                        && let (Some(sharp), Some(created)) = (&edit.candidate, &edit.created)
                        && sharp.board.teardrops.is_empty()
                        && round_corners::route::has_corner(sharp, &created.tracks)
                    {
                        let mut source = self.context.source.clone();
                        source.snapshot = Arc::new(sharp.clone());
                        self.rounding = Some(Box::new((edit, crate::board::clearance::preparation::Preparation::new(source))));
                        return Ok(false);
                    }
                    (edit, None)
                };
                let CandidateEdit { candidate, added, displaced, route, replacements, report, first_segment_width_nm, contact_check, created } = edit;
                self.created = created;
                self.added = added;
                self.displaced = displaced;
                self.route = route;
                let candidate = self.round_route(candidate, query)?;
                self.report = report;
                self.contact_check = contact_check;
                self.replacement_origins = replacements;
                self.first_segment_width_nm = first_segment_width_nm;
                self.candidate = candidate.map(Arc::new);
                if matches!(
                    self.command,
                    ADD_TRACKS | ADD_VIA | ADD_VIA_ARRAY | REPLACE_TRACK_PATH | super::pair_route::ROUTE_PAIR | super::bundle_route::ROUTE_BUNDLE
                ) && let Some(candidate) = &self.candidate
                {
                    let view =
                        candidate.board_view(self.context.source.target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
                    crate::board::footprint_rule_area::refuse_added_copper(view, &self.added)?;
                }
                if let Some(candidate) = &self.candidate
                    && !self.added.is_empty()
                    && has_placed_net_ties(candidate)
                {
                    let view =
                        candidate.board_view(self.context.source.target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
                    view.require_pad_group_drc_support().map_err(CommandError::Unavailable)?;
                }
                if self.candidate.is_none() {
                    // No-op and unchanged-copper results report no displacements, as on main.
                    self.displacements = None;
                    self.finish_prepared()?;
                    return Ok(true);
                }
                if self.added.is_empty()
                    && self.candidate.as_ref().is_some_and(|candidate| {
                        candidate.board.teardrops.is_empty() && candidate.board.arcs.is_empty() && !has_placed_net_ties(candidate)
                    })
                {
                    // No-op and unchanged-copper results report no displacements, as on main.
                    self.displacements = None;
                    if self.enter_post_edit_contacts()? {
                        return Ok(false);
                    }
                    self.finish_prepared()?;
                    return Ok(true);
                }
            }
            1 if !self.moved_footprints.is_empty() => {
                // Project the moved candidate's footprints in bounded batches before building contacts.
                let candidate = self.candidate.as_ref().ok_or_else(|| CommandError::Unavailable("missing pitch candidate".into()))?;
                let view = candidate.board_view(self.context.source.target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
                let next = self.pitch_next;
                let count = budget.min(32);
                self.pitch_lands.extend(lands_from_footprints(view.footprints_batch(&mut self.pitch_projection, next, count)));
                self.pitch_next = next.saturating_add(count);
                if self.pitch_next < candidate.board.footprints.len() {
                    return Ok(false);
                }
                let projected = std::mem::take(&mut self.pitch_lands);
                projected.iter().try_for_each(Land::validate_material).map_err(CommandError::Unavailable)?;
                self.builder = Some(IslandBuilder::new(&projected, view.tracks(), view.vias()));
                self.lands = Some(Arc::new(projected));
            }
            1 => {
                if !self.capture_source_lands(budget)? {
                    return Ok(false);
                }
                if let (Some(lands), Some(candidate)) = (&self.lands, &self.candidate) {
                    self.builder = Some(IslandBuilder::new(lands, &candidate.board.tracks, &candidate.board.vias));
                }
            }
            2 if self.contact_check.is_some() => {
                // A path replacement first proves it keeps the run's contacts, within the budget.
                let (Some(check), Some(lands)) = (self.contact_check.as_mut(), self.lands.as_deref()) else {
                    return Err(CommandError::Unavailable("missing pad contacts".into()));
                };
                let source = &self.context.source;
                let view = source.snapshot.board_view(source.target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
                if check.step(view, lands, budget)? {
                    self.contact_check = None;
                }
                self.work = self.work.saturating_add(budget);
                return Ok(false);
            }
            2 => {
                if !self.builder.as_mut().is_some_and(|b| b.step(budget)) {
                    self.work = self.work.saturating_add(budget);
                    return Ok(false);
                }
                if !self.moved_footprints.is_empty() {
                    let (Some(builder), Some(lands), Some(candidate)) = (self.builder.take(), &self.lands, &self.candidate) else {
                        return Err(CommandError::Unavailable("missing pitch contacts".into()));
                    };
                    let ties = direct_pad_ties(candidate, self.context.source.target);
                    let builder = if has_placed_net_ties(candidate) {
                        let (tracks, vias) = (&candidate.board.tracks, &candidate.board.vias);
                        let (copper, members) = builder.finish(lands, tracks, vias);
                        let builder = IslandBuilder::pad_contacts(lands, tracks, vias, &members).with_direct_pad_ties(lands, &ties);
                        self.class_islands = Some((copper, members));
                        builder
                    } else {
                        let mut builder = builder;
                        if self.inspect_vias {
                            let (tracks, vias) = (&candidate.board.tracks, &candidate.board.vias);
                            let members = builder.members();
                            let copper = IslandBuilder::copper_from_members(lands, tracks, vias, &members);
                            self.class_islands = Some((copper, members));
                        }
                        builder.begin_pad_contacts();
                        builder
                    };
                    self.builder = Some(builder);
                    self.pad_ties = Some(ties);
                    self.phase = 3;
                    self.work = 0;
                    return Ok(false);
                }
                if self.relation_only_contacts {
                    let (Some(builder), Some(lands), Some(candidate)) = (&mut self.builder, &self.lands, &self.candidate) else {
                        return Err(CommandError::Unavailable("missing relation contacts".into()));
                    };
                    let needs_relations =
                        relation_islands_needed(self.capturing_review, self.relation_stage, &self.context.source.snapshot, candidate);
                    let needs_inspection = self.inspect_vias && self.via_inspection.is_none();
                    let needs_via_pads = needs_inspection && candidate.board.vias.iter().any(|via| via.net_assignment.is_some());
                    if needs_inspection {
                        let (tracks, vias) = (&candidate.board.tracks, &candidate.board.vias);
                        let members = builder.members();
                        let copper = IslandBuilder::copper_from_members(lands, tracks, vias, &members);
                        if needs_via_pads {
                            self.inspection_copper = Some(copper);
                        } else {
                            let inspected = Self::inspect_candidate_vias(self.context.source.target, candidate, lands, &copper, &members)?;
                            self.via_inspection = Some(inspected);
                        }
                    }
                    if needs_relations || needs_via_pads {
                        builder.begin_pad_contacts();
                        builder.install_direct_pad_ties(lands, &direct_pad_ties(candidate, self.context.source.target));
                        self.relation_only_contacts = false;
                        self.relation_pad_contacts = true;
                        self.phase = 3;
                        self.work = 0;
                        return Ok(false);
                    }
                    self.builder = None;
                    self.relation_only_contacts = false;
                    self.finish_prepared()?;
                    return Ok(true);
                }
                let needs_relations = self.candidate.as_ref().is_some_and(|candidate| {
                    relation_islands_needed(self.capturing_review, self.relation_stage, &self.context.source.snapshot, candidate)
                });
                let needs_loop_islands = self.needs_loop_removal();
                if let (Some(builder), Some(lands), Some(candidate)) = (&mut self.builder, &self.lands, &self.candidate) {
                    let (tracks, vias) = (&candidate.board.tracks, &candidate.board.vias);
                    let members = builder.members();
                    let skip_pre_loop_checks = self.command == REMOVE_LOOPS && self.loop_removal.is_none();
                    let items = CopperItems { lands, tracks, vias, arcs: &[] };
                    if !skip_pre_loop_checks
                        && !allow_overlap
                        && let Some(join) = short_from_members(candidate, items, &members, &self.added, &BTreeSet::new(), None, None, &self.route)
                    {
                        let error = join.refuse(|a, b| format!("this track would connect nets {a} and {b}"), &self.route);
                        reject_short(defer_short, &mut self.deferred_short, error)?;
                    }
                    let needs_class_islands = !skip_pre_loop_checks
                        && (self.check_route_vias
                            || self.replacement_origins.is_some()
                            || !candidate.board.teardrops.is_empty()
                            || candidate.has_dimensional_net_classes()
                            || vias.iter().any(|v| v.net_assignment.is_some())
                            || has_placed_net_ties(candidate));
                    if needs_class_islands {
                        let copper = IslandBuilder::copper_from_members(lands, tracks, vias, &members);
                        let ties = direct_pad_ties(candidate, self.context.source.target);
                        builder.begin_pad_contacts();
                        builder.install_direct_pad_ties(lands, &ties);
                        self.pad_ties = Some(ties);
                        self.class_islands = Some((copper, members));
                    } else if needs_loop_islands {
                        builder.begin_pad_contacts();
                        builder.install_direct_pad_ties(lands, &direct_pad_ties(candidate, self.context.source.target));
                    } else {
                        if self.inspect_vias {
                            let copper = IslandBuilder::copper_from_members(lands, tracks, vias, &members);
                            let inspected = Self::inspect_candidate_vias(self.context.source.target, candidate, lands, &copper, &members)?;
                            self.via_inspection = Some(inspected);
                        }
                        if needs_relations {
                            builder.begin_pad_contacts();
                            builder.install_direct_pad_ties(lands, &direct_pad_ties(candidate, self.context.source.target));
                            self.relation_pad_contacts = true;
                        } else {
                            self.builder = None;
                        }
                    }
                }
            }
            3 if !self.moved_footprints.is_empty() => {
                let (Some(builder), Some(lands), Some(candidate)) = (&mut self.builder, &self.lands, &self.candidate) else {
                    return Err(CommandError::Unavailable("missing pitch contacts".into()));
                };
                if !builder.step_pads(lands.len(), budget) {
                    self.work = self.work.saturating_add(budget);
                    return Ok(false);
                }
                let needs_relations = self.needs_relation_islands(candidate);
                if let Some(builder) = self.builder.take() {
                    let (tracks, vias) = (&candidate.board.tracks, &candidate.board.vias);
                    #[cfg(test)]
                    if needs_relations {
                        crate::board::relations::probes::hit(crate::board::relations::probes::Op::FinalPadWork {
                            pads: lands.len(),
                            units: builder.walk_work.units,
                            candidates: builder.walk_work.candidates,
                            contacts: builder.walk_work.contacts,
                        });
                    }
                    let mut members = builder.finish_members();
                    let items = CopperItems { lands, tracks, vias, arcs: &[] };
                    if let Some(join) =
                        short_from_members(candidate, items, &members, &self.added, &self.moved_footprints, None, self.pad_ties.as_ref(), &self.route)
                    {
                        return Err(join.refuse(|a, b| format!("this move would connect nets {a} and {b}"), &self.route));
                    }
                    if let Some((copper, routed)) = self.class_islands.take() {
                        let view =
                            candidate.board_view(self.context.source.target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
                        if self.inspect_vias {
                            self.via_inspection = Some(match view.require_no_teardrops() {
                                Ok(()) => {
                                    let via_assigned = view.vias().iter().any(|via| via.net_assignment.is_some());
                                    let inspection_members = if via_assigned { &members } else { &routed };
                                    let presentation = view.net_presentation_from_contacts(lands, inspection_members, false, None);
                                    view.inspect_routed_with_contacts(Ok((&copper, &presentation)))
                                }
                                Err(error) => view.inspect_routed_with_contacts(Err(&error)),
                            });
                        }
                        if has_placed_net_ties(candidate) {
                            let merged = if needs_relations { members.clone() } else { std::mem::take(&mut members) };
                            let geometry =
                                crate::board::clearance::BoardGeometry::from_contacts(view, lands.as_ref().clone(), copper, routed, merged);
                            validate_tie_contacts(&self.context.source.snapshot, view.target, &geometry, &self.added, &self.moved_footprints)?;
                        }
                    }
                    if needs_relations {
                        self.relation_groups = Some(members);
                    }
                }
                self.finish_prepared()?;
                return Ok(true);
            }
            3 if self.relation_pad_contacts => {
                let (Some(builder), Some(lands)) = (&mut self.builder, &self.lands) else {
                    return Err(CommandError::Unavailable("missing relation pad contacts".into()));
                };
                if !builder.step_pads(lands.len(), budget) {
                    self.work = self.work.saturating_add(budget);
                    return Ok(false);
                }
                let needs_relations = self.candidate.as_ref().is_some_and(|candidate| {
                    relation_islands_needed(self.capturing_review, self.relation_stage, &self.context.source.snapshot, candidate)
                });
                if let Some(builder) = self.builder.take() {
                    #[cfg(test)]
                    if needs_relations {
                        crate::board::relations::probes::hit(crate::board::relations::probes::Op::FinalPadWork {
                            pads: self.lands.as_ref().map_or(0, |lands| lands.len()),
                            units: builder.walk_work.units,
                            candidates: builder.walk_work.candidates,
                            contacts: builder.walk_work.contacts,
                        });
                    }
                    let merged = builder.finish_members();
                    if let (Some(copper), Some(candidate), Some(lands)) = (self.inspection_copper.take(), &self.candidate, &self.lands) {
                        let inspected = Self::inspect_candidate_vias(self.context.source.target, candidate, lands, &copper, &merged)?;
                        self.via_inspection = Some(inspected);
                    }
                    if needs_relations {
                        self.relation_groups = Some(merged);
                    }
                }
                self.relation_pad_contacts = false;
                self.relation_only_contacts = false;
                self.finish_prepared()?;
                return Ok(true);
            }
            3 => {
                let needs_loop_removal = self.needs_loop_removal();
                let skip_pre_loop_checks = self.command == REMOVE_LOOPS && self.loop_removal.is_none();
                // A via address is scoped to the project, not to a particular candidate track.
                // Enumerate local identities once in cancellable batches before resolving policy.
                if let Some(project) = &self.candidate
                    && !needs_loop_removal
                    && !project.board.teardrops.is_empty()
                    && self.via_next < project.board.vias.len()
                {
                    let end = self.via_next.saturating_add(budget).min(project.board.vias.len());
                    for via in &project.board.vias[self.via_next..end] {
                        #[cfg(test)]
                        VIA_RULE_VISITS.set(VIA_RULE_VISITS.get() + 1);
                        if let Some(address) = via.net_assignment
                            && address.project == project.id
                            && address.scope == project.net_scope()
                        {
                            self.assigned.insert(address.net, address);
                        }
                    }
                    self.via_next = end;
                    return Ok(false);
                }
                if let Some(lands) = &self.lands
                    && self.builder.is_some()
                    && !self.builder.as_mut().is_some_and(|builder| builder.step_pads(lands.len(), budget))
                {
                    self.work = self.work.saturating_add(budget);
                    return Ok(false);
                }
                let source = &self.context.source;
                let needs_relations = self
                    .candidate
                    .as_ref()
                    .is_some_and(|candidate| relation_islands_needed(self.capturing_review, self.relation_stage, &source.snapshot, candidate));
                let candidate = self.candidate.take();
                let mut class_rules = None;
                if let (Some(project), Some(lands), Some(builder)) = (&candidate, &self.lands, self.builder.take()) {
                    let view = project.board_view(source.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
                    #[cfg(test)]
                    if needs_relations {
                        crate::board::relations::probes::hit(crate::board::relations::probes::Op::FinalPadWork {
                            pads: lands.len(),
                            units: builder.walk_work.units,
                            candidates: builder.walk_work.candidates,
                            contacts: builder.walk_work.contacts,
                        });
                    }
                    let merged = builder.finish_members();
                    let items = CopperItems { lands, tracks: view.tracks(), vias: view.vias(), arcs: &[] };
                    if !skip_pre_loop_checks
                        && !allow_overlap
                        && let Some(join) =
                            short_from_members(project, items, &merged, &self.added, &BTreeSet::new(), None, self.pad_ties.as_ref(), &self.route)
                    {
                        let error = join.refuse(|a, b| format!("This copper would connect nets {a} and {b}."), &self.route);
                        reject_short(defer_short, &mut self.deferred_short, error)?;
                    }
                    if needs_relations {
                        self.relation_groups = Some(merged.clone());
                    }
                    if let Some((copper, members)) = self.class_islands.take() {
                        if view.teardrops().is_empty() || (needs_loop_removal && self.replacement_origins.is_some()) {
                            if self.inspect_vias {
                                let inspection_members = if view.vias().iter().any(|via| via.net_assignment.is_some()) { &merged } else { &members };
                                let presentation = view.net_presentation_from_contacts(lands, inspection_members, false, None);
                                self.via_inspection = Some(view.inspect_routed_with_contacts(Ok((&copper, &presentation))));
                            }
                            if needs_loop_removal {
                                self.loop_members = Some(merged.clone());
                            }
                            let geometry = BoardGeometry::from_contacts(view, lands.as_ref().clone(), copper, members, merged);
                            if let Err(error) = validate_tie_contacts(&source.snapshot, view.target, &geometry, &self.added, &self.moved_footprints) {
                                reject_short(defer_short, &mut self.deferred_short, error)?;
                            }
                            let deferred;
                            let rules = NetRules::new(view, source.effective.clone())?;
                            (class_rules, deferred) = self.candidate_class_rules(view, &geometry, rules.as_ref(), defer_short)?;
                            if let Some(error) = deferred {
                                self.deferred_short.get_or_insert(error);
                            }
                            self.check_route_via_holes(lands.len(), view, &geometry, class_rules.as_ref())?;
                            if self.replacement_origins.is_some() {
                                self.replacement_geometry = Some(Arc::new(geometry));
                            }
                        } else if needs_loop_removal {
                            // Run loop removal first, then re-enter contact building so teardrop
                            // regeneration and class/tie validation run on the final board.
                            self.loop_members = Some(merged);
                        } else {
                            // Reuse the worker's contact batches. Map candidate memberships after
                            // reconciliation and validate teardrops in bounded phase-5 batches.
                            let (next, highest) = Session::prepare_change_before_regeneration(
                                Some(&source.snapshot),
                                self.context.defer_net_reconciliation,
                                (**project).clone(),
                                true,
                            )?;
                            let view = next.board_view(source.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
                            if self.inspect_vias {
                                let inspection_members = if view.vias().iter().any(|via| via.net_assignment.is_some()) { &merged } else { &members };
                                let presentation = view.net_presentation_from_contacts(lands, inspection_members, false, None);
                                self.via_inspection = Some(view.inspect_routed_with_contacts(Ok((&copper, &presentation))));
                            }
                            let geometry = Arc::new(BoardGeometry::from_contacts(view, lands.as_ref().clone(), copper, members, merged));
                            if let Err(error) = validate_tie_contacts(&source.snapshot, view.target, &geometry, &self.added, &self.moved_footprints) {
                                reject_short(defer_short, &mut self.deferred_short, error)?;
                            }
                            let rules = NetRules::with_via_assignments(view, source.effective.clone(), self.assigned.values().copied())?;
                            if self.check_route_vias || self.replacement_origins.is_some() || rules.is_some() {
                                let deferred;
                                (class_rules, deferred) = self.candidate_class_rules(view, &geometry, rules.as_ref(), defer_short)?;
                                if let Some(error) = deferred {
                                    self.deferred_short.get_or_insert(error);
                                }
                            }
                            self.check_route_via_holes(lands.len(), view, &geometry, class_rules.as_ref())?;
                            if self.replacement_origins.is_some() {
                                self.replacement_geometry = Some(geometry.clone());
                            }
                            if property::is_lock_edit(self.command, &self.params) {
                                // Locks change no contact or taper. Keep validation and publication
                                // on the shared path without rebuilding or dropping any intent.
                                self.start_final_checks(next, highest, class_rules, false)?;
                                return Ok(false);
                            }
                            self.regeneration = Some(PendingRegeneration {
                                state: teardrop::Regeneration::new(next, source.clone(), geometry, rules),
                                highest,
                                class_rules,
                            });
                            self.phase = if self.replacement_origins.is_some() { 4 } else { 5 };
                            self.work = 0;
                            return Ok(false);
                        }
                    } else if needs_loop_removal {
                        self.loop_members = Some(merged);
                    }
                }
                self.candidate = candidate;
                self.class_rules = class_rules;
                if self.replacement_origins.is_none() {
                    if needs_loop_removal && self.start_loop_removal() {
                        self.phase = PHASE_LOOP_REMOVAL;
                        self.work = 0;
                        return Ok(false);
                    }
                    self.finish_prepared()?;
                    return Ok(true);
                }
            }
            4 => {
                if self.replacement_validation.is_none()
                    && let Some(origins) = self.replacement_origins.take()
                {
                    let geometry =
                        self.replacement_geometry.take().ok_or_else(|| CommandError::Unavailable("Missing final copper geometry.".into()))?;
                    let validation = replacements::Validation::new(
                        self.context.source.clone(),
                        self.context.replacement_source.clone(),
                        replacements::CandidateGeometry {
                            geometry,
                            origins,
                            changed: self.added.clone(),
                            first_segment_width_nm: self.first_segment_width_nm,
                        },
                        self.circular_prefix.as_ref().unwrap_or(&self.params),
                        self.displacements.as_ref().ok_or_else(|| CommandError::Unavailable("Missing compound displacements.".into()))?,
                    )?;
                    let validation = if self.command == crate::board::circular_guide::ROUTE_GUIDE && self.circular_prefix.is_some() {
                        validation.with_route_landing(param(&self.params, "to")?, param(&self.params, "layer")?, param(&self.params, "width_nm")?)
                    } else {
                        validation
                    };
                    self.replacement_validation = Some(validation.collect_collisions(self.collect_collisions));
                }
                if let Some(validation) = &mut self.replacement_validation
                    && !validation.step(budget)?
                {
                    return Ok(false);
                }
                if let Some(error) = self.deferred_short.take() {
                    return Err(error);
                }
                if let Some(mut validation) = self.replacement_validation.take() {
                    self.clearance_collisions = validation.take_clearance_collisions();
                }
                if self.regeneration.is_some() {
                    self.phase = 5;
                    self.work = 0;
                    return Ok(false);
                }
                if self.needs_loop_removal() && self.start_loop_removal() {
                    self.phase = PHASE_LOOP_REMOVAL;
                    self.work = 0;
                    return Ok(false);
                }
                self.finish_prepared()?;
                return Ok(true);
            }
            5 => {
                let Some(regeneration) = self.regeneration.as_mut() else {
                    return Err(CommandError::Unavailable("teardrop regeneration state is unavailable".into()));
                };
                if !regeneration.state.step(budget)? {
                    return Ok(false);
                }
                let Some(regeneration) = self.regeneration.take() else {
                    return Err(CommandError::Unavailable("teardrop regeneration state is unavailable".into()));
                };
                self.start_final_checks(regeneration.state.finish(), regeneration.highest, regeneration.class_rules, true)?;
                return Ok(false);
            }
            6 => {
                let Some(finalize) = self.finalize.as_mut() else {
                    return Err(CommandError::Unavailable("board finalization state is unavailable".into()));
                };
                let done = match &mut finalize.final_check {
                    FinalCheck::Size(size_check) => size_check.as_mut().step(&finalize.project, budget).map_err(CommandError::InvalidParams)?,
                    FinalCheck::Zones { steps, completed, .. } => {
                        let mut remaining = budget;
                        let done = steps.step(&finalize.project, &mut remaining).map_err(CommandError::InvalidParams)?;
                        *completed = completed.saturating_add(budget - remaining);
                        done
                    }
                };
                if !done {
                    return Ok(false);
                }
                let Some(finalize) = self.finalize.take() else {
                    return Err(CommandError::Unavailable("board finalization state is unavailable".into()));
                };
                let (loop_removal, added_tracks, added_vias, dry_run) = self.take_loop_removal_report(Some(&finalize.project));
                let source = &self.context.source;
                let via_inspection = if self.inspect_vias {
                    let view = finalize.project.board_view(source.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
                    match view.require_no_teardrops() {
                        Ok(()) => self.via_inspection.take(),
                        Err(error) => Some(view.inspect_routed_with_contacts(Err(&error))),
                    }
                } else {
                    None
                };
                // A replacement dry run that passed regeneration and the final checks publishes nothing.
                let keep = !self.is_replacement_dry_run();
                let project = Arc::new(finalize.project);
                if self.command == ESCAPE_PADS {
                    self.escape_documents = Some(Box::new(crate::persistence::DocumentsEncoder::size_preflight(project.clone())));
                }
                self.result = Some(Ok(PreparedCopperEdit {
                    shove_landing: None,
                    stop_landing: None,
                    displacements: if self.command == RESHAPE_TRACKS { self.displacements.take() } else { None },
                    clearance_collisions: std::mem::take(&mut self.clearance_collisions),
                    source: source.clone(),
                    candidate: keep.then_some(project),
                    prepared_highest: keep.then_some(finalize.highest),
                    command: self.command,
                    params: self.params.clone(),
                    class_rules: finalize.class_rules,
                    report: self.take_report(),
                    loop_removal,
                    added_tracks,
                    added_vias,
                    dry_run,
                    via_inspection,
                    created: self.created.take(),
                }));
                self.phase = PHASE_DONE;
                self.work = 0;
                return Ok(true);
            }
            PHASE_LOOP_REMOVAL => return self.advance_loop_removal(budget),
            _ => {}
        }
        self.phase += 1;
        self.work = 0;
        Ok(self.phase == PHASE_DONE)
    }

    /// Resolve the edited board's via response from the already validated contacts.
    fn inspect_candidate_vias(
        target: BoardTarget,
        candidate: &Project,
        lands: &[Land],
        copper: &Copper,
        members: &[Vec<usize>],
    ) -> Result<crate::board::via_nets::RoutedInspection, CommandError> {
        let view = candidate.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let presentation = view.net_presentation_from_contacts(lands, members, false, None);
        Ok(view.inspect_routed_with_contacts(Ok((copper, &presentation))))
    }
}

/// Read the loop-removal flags (`remove_loops`, `dry_run`, `remove_vias`) for `pcb.add_tracks`,
/// `pcb.reshape_tracks`, and last-route cleanup. `remove_vias` defaults to `true` when
/// omitted so loop removal removes redundant internal vias unless the caller opts out with
/// `remove_vias: false`.
fn loop_flags(command: &'static str, params: &Value) -> (bool, bool, bool) {
    match command {
        ADD_TRACKS => (
            params.get("remove_loops").and_then(Value::as_bool) == Some(true),
            params.get("dry_run").and_then(Value::as_bool) == Some(true),
            params.get("remove_vias").and_then(Value::as_bool) != Some(false),
        ),
        RESHAPE_TRACKS => (
            params.get("remove_loops").and_then(Value::as_bool) == Some(true),
            false,
            params.get("remove_vias").and_then(Value::as_bool) != Some(false),
        ),
        REMOVE_LOOPS => (true, false, params.get("remove_vias").and_then(Value::as_bool) != Some(false)),
        _ => (false, false, true),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::board::track::tests::{copper_layers, routed_fixture, view};
    use crate::persistence::encode_documents;

    /// Cooperative preparation only refuses boards that would need teardrop regeneration.
    /// Headless WASI coverage also runs the active-intent move through actual admission.
    #[test]
    fn cooperative_preparation_refuses_active_teardrops() {
        for (has_teardrops, cooperative, refused) in [(false, false, false), (true, false, false), (false, true, false), (true, true, true)] {
            let result = check_teardrop_preparation(has_teardrops, cooperative);
            if refused {
                assert!(matches!(result, Err(CommandError::Unavailable(message)) if message ==
                    "copper edits with active teardrops are not supported in the browser"));
            } else {
                assert!(result.is_ok());
            }
        }
    }

    /// Exercise browser admission on native test hosts, including the phase transition which
    /// keeps the teardrop intact without scheduling regeneration on the frame thread.
    #[test]
    fn cooperative_property_locks_skip_regeneration_but_sizes_stay_gated() {
        let (mut s, intent) = teardrop::tests::regeneration::checked_site();
        let revision = s.revision();
        let before = s.snapshot().unwrap();
        let ids = [intent.track, intent.via];
        for (id, property, value) in [(intent.track, "width_nm", 120_000), (intent.via, "diameter_nm", 600_000), (intent.via, "drill_nm", 250_000)] {
            let params = json!({"expected_revision":revision,"ids":[id],"property":property,"value":value});
            assert!(matches!(s.copper_edit_context(SET_PROPERTY, &params, true), Err(CommandError::Unavailable(_))));
            assert!(s.copper_edit_context(SET_PROPERTY, &params, false).is_ok());
        }
        let params = json!({"expected_revision":revision,"ids":ids,"property":"locked","value":true});
        let (command, context) = s.copper_edit_context(SET_PROPERTY, &params, true).unwrap();
        let make_job = || Session::copper_job(s.copper_job_policy(), &context, command, Arc::new(params.clone()));
        let mut job = make_job();
        let mut saw_size_check = false;
        while !job.step(1) {
            assert!(job.regeneration.is_none());
            saw_size_check |= job.finalize.is_some();
        }
        assert!(saw_size_check);
        let prepared = job.take_result().unwrap().unwrap();
        let mut cancelled = make_job();
        assert!(!cancelled.step(1));
        cancelled.cancellation().store(true, Ordering::Release);
        assert!(cancelled.step(1));
        assert!(cancelled.take_result().unwrap().is_none());
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!(s.commit_copper_edit(prepared).unwrap(), revision + 1);
        assert!(view(&s).tracks()[0].locked && view(&s).vias()[0].locked);
        assert_eq!(view(&s).teardrops(), &[teardrop::Record::from(intent)]);
    }

    /// A small off-board segment isolates publication and cancellation from pad geometry.
    fn params(s: &Session) -> Value {
        json!({"board":view(s).target.board,"layer":copper_layers(s)[0],"width_nm":250_000,
            "points":[{"x_nm":-20_000_000,"y_nm":-20_000_000},{"x_nm":-10_000_000,"y_nm":-20_000_000}],"expected_revision":s.revision()})
    }
    /// Drain with an intentionally small budget to exercise every yield boundary.
    fn finish(mut job: CopperEditJob) -> PreparedCopperEdit {
        let mut n = 0;
        assert!(!job.step(0));
        assert!(job.take_result().unwrap().is_none());
        while !job.step(1) {
            n += 1;
            assert!(n < 100_000);
        }
        let prepared = job.take_result().unwrap().unwrap();
        assert!(job.take_result().unwrap().is_none());
        prepared
    }

    /// The routed fixture with its first footprint's two pads joined by an authored net-tie
    /// bridge, and the clearance rule set to zero.
    pub(crate) fn tie_bridge_fixture() -> Session {
        tie_bridge_fixture_with(100_000)
    }

    /// The net-tie fixture with a 1.8 mm wide bridge of the given half height.
    fn tie_bridge_fixture_with(half_height_nm: i64) -> Session {
        use crate::board::{
            definition::USER_ARTWORK_FORMAT,
            pad_groups::Group,
            rules::SET_RULES,
            user_artwork::{Artwork, CopperOwner, LayerRef, LocalSide},
        };
        use crate::library_graphics::{Fill, Geometry, Graphic};

        let mut s = routed_fixture();
        let mut project = s.snapshot().unwrap();
        let point = |x_nm, y_nm| Point { x_nm, y_nm };
        let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
        let key = board.footprints()[0].key().unwrap();
        let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
        definition.format = USER_ARTWORK_FORMAT.to_owned();
        definition.pads[0].center = point(-1_000_000, 0);
        definition.pads[1].center = point(1_000_000, 0);
        definition.net_ties = vec![Group { id: "bridge".into(), pads: vec!["1".into(), "2".into()] }];
        definition.layer_artwork.push(Artwork::Shape {
            layer: LayerRef::Copper { side: LocalSide::Mounting, owner: CopperOwner::NetTie { id: "bridge".into() } },
            shape: Graphic {
                geometry: Geometry::Rectangle { min: point(-900_000, -half_height_nm), max: point(900_000, half_height_nm) },
                stroke_nm: 0,
                fill: Fill::Solid,
            },
        });
        s.open_snapshot(project);
        let mut rules = view(&s).effective_rules().values;
        rules.clearance_nm = 0;
        s.apply(SET_RULES, &json!({"board":view(&s).target.board,"rules":rules,"expected_revision":s.revision()})).unwrap();
        s
    }

    /// A bridge-only tangency at zero clearance cannot enter history via either entry point.
    /// A connected member may land on the bridge, but removing its independent pad contact
    /// while leaving its bridge contact behind is rejected by candidate validation.
    #[test]
    fn route_preparation_checks_tie_contacts_against_final_independent_intent() {
        let mut s = tie_bridge_fixture();
        let point = |x_nm, y_nm| Point { x_nm, y_nm };
        let board = view(&s);
        let footprint = board.footprints().next().unwrap();
        let at = footprint.position;
        let lead = footprint.pads.iter().find(|pad| pad.net_membership.is_some()).unwrap().center;
        let layer = copper_layers(&s)[0];
        let tangent = point(at.x_nm, at.y_nm + 225_000);
        let input = |s: &Session, points: &[Point]| json!({"layer":layer,"width_nm":250_000,"points":points,"expected_revision":s.revision()});
        let approach = point(at.x_nm, at.y_nm + 1_000_000);
        let crossing = input(&s, &[approach, tangent]);
        let query = s.clearance_query(board.target, 0).unwrap();
        let bridge_contact = |from| {
            let copper = crate::board::geometry::Contour::capsule(from, tangent, 125_000.);
            let result = query.probe(&copper, &[layer], None).unwrap();
            result.decisions.iter().find(|decision| query.is_tie_bridge(decision.second) && decision.touches).unwrap().clearance_violation
        };
        assert!(bridge_contact(approach));
        assert!(!bridge_contact(lead));
        let before = s.snapshot().unwrap();
        let mut job = s.prepare_interactive_route_with(&s.copper_preparation(board.target).unwrap(), &crossing).unwrap();
        while !job.step(1) {}
        let error = job.take_result().err().unwrap();
        assert!(error.to_string().contains("unauthorized contact with net tie"), "{error}");
        let error = s.apply(ADD_TRACKS, &crossing).unwrap_err();
        assert!(error.to_string().contains("unauthorized contact with net tie"), "{error}");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));

        let high = at.y_nm + 1_000_000;
        let via_lead = point(lead.x_nm, high);
        let above = point(at.x_nm, high);
        s.apply(ADD_TRACKS, &input(&s, &[lead, via_lead, above, tangent])).unwrap();
        let feeder = view(&s).tracks().iter().find(|track| track.start == lead || track.end == lead).unwrap().id;
        let before = s.snapshot().unwrap();
        let error = s.apply(DELETE_TRACKS, &json!({"tracks":[feeder],"expected_revision":s.revision()})).unwrap_err();
        assert!(error.to_string().contains("unauthorized contact with net tie"), "{error}");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));

        let at = view(&s).footprints().nth(1).unwrap().position;
        let mut imported = s.snapshot().unwrap();
        let tracks = &mut Arc::make_mut(&mut Arc::make_mut(&mut imported).board).tracks;
        tracks.push(Track {
            id: Uuid::from_u128(1),
            locked: false,
            layer,
            width_nm: 250_000,
            start: point(at.x_nm, at.y_nm + 1_000_000),
            end: point(at.x_nm, at.y_nm + 225_000),
        });
        tracks.sort_unstable_by_key(|track| track.id);
        s.open_snapshot(imported);
        let count = view(&s).tracks().len();
        s.apply(ADD_TRACKS, &params(&s)).unwrap();
        assert_eq!(view(&s).tracks().len(), count + 1, "untouched pre-existing violations must not block unrelated edits");

        let mut malformed = s.snapshot().unwrap();
        let board = Arc::make_mut(&mut Arc::make_mut(&mut malformed).board);
        let key = board.footprints()[0].key().unwrap();
        Arc::make_mut(board.definitions.get_mut(&key).unwrap()).layer_artwork.clear();
        s.open_snapshot(malformed);
        let context = s.copper_preparation(view(&s).target).unwrap();
        let mut projection = crate::board::clearance::preparation::Preparation::new(context.source().clone());
        assert!(projection.step(1).err().unwrap().to_string().contains("disconnected pads"));
        assert!(projection.cached().err().unwrap().to_string().contains("disconnected pads"));
        assert!(s.apply(ADD_TRACKS, &params(&s)).unwrap_err().to_string().contains("disconnected pads"));
    }

    /// An active teardrop sends copper edits through the regeneration branch, which applies the
    /// same tie-contact policy: a route onto the bridge and the deletion of a bridge member's
    /// feeder are refused by the stepped job and by apply without touching the snapshot,
    /// revision or history, while moving an unrelated teardropped via still publishes and
    /// Undo restores both the via and its teardrop.
    #[test]
    fn teardrop_boards_check_tie_contacts_before_regeneration() {
        use crate::board::{
            setup::LayerPurpose,
            teardrop::{EDIT_TEARDROPS, Length, Parameters, Record},
        };

        let mut s = tie_bridge_fixture();
        let point = |x_nm, y_nm| Point { x_nm, y_nm };
        let layer = copper_layers(&s)[0];
        let board = view(&s).target.board;
        let outline = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let corners = [point(-5_000_000, -5_000_000), point(25_000_000, -5_000_000), point(25_000_000, 45_000_000), point(-5_000_000, 45_000_000)];
        s.apply(crate::ADD_DRAWING, &json!({"board":board,"layer":outline,"points":corners,"closed":true,"expected_revision":s.revision()})).unwrap();
        let center = point(0, 20_000_000);
        s.apply(ADD_VIA, &json!({"at":center,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();
        let stub = [center, point(600_000, center.y_nm)];
        s.apply(ADD_TRACKS, &json!({"layer":layer,"width_nm":100_000,"points":stub,"expected_revision":s.revision()})).unwrap();
        let (via, track) = (view(&s).vias()[0].id, view(&s).tracks()[0].id);
        let parameters = Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None };
        let record = Record { id: Uuid::from_u128(0x7ea4), via, track, parameters };
        let edits = json!({"add":[record],"remove":[]});
        s.execute(EDIT_TEARDROPS, &json!({"board":board,"edits":edits,"expected_revision":s.revision()})).unwrap();
        assert_eq!(view(&s).teardrops(), &[record]);

        let (at, lead) = {
            let board = view(&s);
            let footprint = board.footprints().next().unwrap();
            (footprint.position, footprint.pads.iter().find(|pad| pad.net_membership.is_some()).unwrap().center)
        };
        let tangent = point(at.x_nm, at.y_nm + 225_000);
        let input = |s: &Session, points: &[Point]| json!({"layer":layer,"width_nm":250_000,"points":points,"expected_revision":s.revision()});
        let state = |s: &Session| (s.snapshot().unwrap(), s.revision(), s.undo.len(), s.redo.len());
        let unchanged = |s: &Session, (snapshot, revision, undo, redo): &(Arc<_>, u64, usize, usize)| {
            assert!(Arc::ptr_eq(snapshot, &s.snapshot().unwrap()));
            assert_eq!((s.revision(), s.undo.len(), s.redo.len()), (*revision, *undo, *redo));
        };
        let refused = |error: CommandError| assert!(error.to_string().contains("unauthorized contact with net tie"), "{error}");

        let crossing = input(&s, &[point(at.x_nm, at.y_nm + 1_000_000), tangent]);
        let before = state(&s);
        let mut job = s.prepare_interactive_route_with(&s.copper_preparation(view(&s).target).unwrap(), &crossing).unwrap();
        while !job.step(1) {}
        refused(job.take_result().err().unwrap());
        refused(s.apply(ADD_TRACKS, &crossing).unwrap_err());
        unchanged(&s, &before);

        let high = at.y_nm + 1_000_000;
        s.apply(ADD_TRACKS, &input(&s, &[lead, point(lead.x_nm, high), point(at.x_nm, high), tangent])).unwrap();
        assert_eq!(view(&s).teardrops(), &[record]);
        let feeder = view(&s).tracks().iter().find(|track| track.start == lead || track.end == lead).unwrap().id;
        let delete = json!({"tracks":[feeder],"expected_revision":s.revision()});
        let before = state(&s);
        let mut job = s.prepare_copper_edit(DELETE_TRACKS, &delete).unwrap();
        while !job.step(1) {}
        refused(job.take_result().err().unwrap());
        refused(s.apply(DELETE_TRACKS, &delete).unwrap_err());
        unchanged(&s, &before);

        let target = view(&s).target;
        let original = record.on(target).derive(view(&s)).unwrap();
        let bytes = encode_documents(s.snapshot().unwrap()).unwrap();
        let revision = s.revision();
        let (dx, dy) = (400_000, 200_000);
        s.apply(MOVE_TRACKS, &json!({"tracks":[track],"vias":[via],"dx_nm":dx,"dy_nm":dy,"expected_revision":revision})).unwrap();
        assert_eq!(s.revision(), revision + 1);
        assert_eq!(view(&s).vias()[0].at, point(center.x_nm + dx, center.y_nm + dy));
        assert_eq!(view(&s).teardrops(), &[record]);
        let moved = record.on(target).derive(view(&s)).unwrap();
        assert_eq!(moved.vertices, original.vertices.map(|p| point(p.x_nm + dx, p.y_nm + dy)));
        s.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
        assert_eq!(record.on(target).derive(view(&s)), Ok(original));
    }

    /// A Highlight collisions drag with clearance warnings allowed names the source copper it
    /// passes too close to. On a board with an active teardrop the same drag also passes through
    /// teardrop regeneration, and the warning must reach the prepared edit after that phase. The
    /// drag publishes, the teardrop keeps its record, and Undo restores the saved bytes.
    #[test]
    fn clearance_warnings_survive_teardrop_regeneration() {
        use crate::board::teardrop::{EDIT_TEARDROPS, Length, Parameters, Record};

        fn add(s: &mut Session, layer: Uuid, points: [Point; 2], width_nm: i64) -> Uuid {
            let old: BTreeSet<_> = view(s).tracks().iter().map(|track| track.id).collect();
            s.apply(ADD_TRACKS, &json!({"layer":layer,"width_nm":width_nm,"points":points,"expected_revision":s.revision()})).unwrap();
            view(s).tracks().iter().find(|track| !old.contains(&track.id)).unwrap().id
        }
        let p = |x: i64, y: i64| Point { x_nm: x * 100_000, y_nm: y * 100_000 };
        let mut s = routed_fixture();
        crate::board::drc::tests::outline(&mut s);
        let layer = copper_layers(&s)[0];
        let board = view(&s).target.board;
        let center = p(120, 250);
        s.apply(ADD_VIA, &json!({"at":center,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();
        let track = add(&mut s, layer, [center, p(126, 250)], 100_000);
        let via = view(&s).vias().iter().find(|via| via.at == center).unwrap().id;
        let parameters = Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None };
        let record = Record { id: Uuid::from_u128(0x7ea6), via, track, parameters };
        let edits = json!({"add":[record],"remove":[]});
        s.execute(EDIT_TEARDROPS, &json!({"board":board,"edits":edits,"expected_revision":s.revision()})).unwrap();
        assert_eq!(view(&s).teardrops(), &[record]);

        let (fixed, joint) = (p(20, 120), p(20, 140));
        let follower = add(&mut s, layer, [fixed, joint], 250_000);
        let segment = add(&mut s, layer, [joint, p(80, 140)], 250_000);
        let obstacle = add(&mut s, layer, [p(40, 173), p(60, 173)], 250_000);
        let bytes = encode_documents(s.snapshot().unwrap()).unwrap();
        let revision = s.revision();
        // The dragged segment ends 50 um from the obstacle, below the 200 um rule.
        let params = json!({"mode":"highlight","allow_clearance_violations":true,"expected_revision":revision,"tracks":[
            {"track":segment,"start":p(20,170),"end":p(80,170)},
            {"track":follower,"start":fixed,"end":p(20,170)}
        ]});
        let mut job = s.prepare_copper_edit(RESHAPE_TRACKS, &params).unwrap();
        let mut regenerated = false;
        while !job.step(1) {
            regenerated |= job.progress().stage == "Regenerating teardrops";
        }
        assert!(regenerated);
        let prepared = job.take_result().unwrap().unwrap();
        assert_eq!(prepared.drag_clearance_collisions(), &BTreeSet::from([obstacle.to_string()]));
        s.commit_copper_edit(prepared).unwrap();
        assert_eq!(s.revision(), revision + 1);
        assert_eq!(view(&s).teardrops(), &[record]);
        s.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
    }

    /// Drive a teardropped via toward the lower left corner of a 1.8 mm x 3 mm obstacle centred
    /// on the first footprint that requires 400,000 nm. At the near position only the taper is
    /// too close (309,511 nm; the via is 443,398 nm and the track 450,000 nm away). Authoring
    /// refuses that taper, the stepped job and apply refuse the move that would regenerate it
    /// with the same rule, object and requirement, and leave the snapshot, revision and history
    /// unchanged. A move 100,000 nm farther in x and y publishes and Undo restores the bytes.
    /// Returns the session and the blocking object's name.
    fn regenerated_taper_spacing_matches_authoring(mut s: Session) -> (Session, String) {
        use crate::board::{
            setup::LayerPurpose,
            teardrop::{EDIT_TEARDROPS, Length, Parameters, Record},
        };

        let point = |x_nm, y_nm| Point { x_nm, y_nm };
        let layer = copper_layers(&s)[0];
        let board = view(&s).target.board;
        let outline = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let corners = [point(-5_000_000, -5_000_000), point(25_000_000, -5_000_000), point(25_000_000, 45_000_000), point(-5_000_000, 45_000_000)];
        s.apply(crate::ADD_DRAWING, &json!({"board":board,"layer":outline,"points":corners,"closed":true,"expected_revision":s.revision()})).unwrap();
        let at = view(&s).footprints().next().unwrap().position;
        let start = point(at.x_nm - 1_700_000, at.y_nm - 2_150_000);
        s.apply(ADD_VIA, &json!({"at":start,"via_diameter_nm":1_000_000,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();
        let stub = [start, point(start.x_nm + 1_100_000, start.y_nm)];
        s.apply(ADD_TRACKS, &json!({"layer":layer,"width_nm":100_000,"points":stub,"expected_revision":s.revision()})).unwrap();
        let (via, track) = (view(&s).vias()[0].id, view(&s).tracks()[0].id);
        let parameters = Parameters { length: Length::Percent(50), max_length_nm: None, width_pct: 90, max_width_nm: None };
        let record = Record { id: Uuid::from_u128(0x7ea5), via, track, parameters };
        let add = |s: &mut Session| {
            let edits = json!({"add":[record],"remove":[]});
            s.execute(EDIT_TEARDROPS, &json!({"board":board,"edits":edits,"expected_revision":s.revision()})).unwrap()
        };
        let toward = |s: &Session| json!({"tracks":[track],"vias":[via],"dx_nm":0,"dy_nm":150_000,"expected_revision":s.revision()});

        // Without a teardrop the via and track may stand at the near position; authoring
        // then refuses the taper against the obstacle.
        s.apply(MOVE_TRACKS, &toward(&s)).unwrap();
        let revision = s.revision();
        let report = add(&mut s);
        assert_eq!(report["teardrops"]["added"], json!([]));
        let reason = &report["teardrops"]["rejected"][0]["reason"];
        assert_eq!((reason["kind"].as_str(), reason["detail"]["rule"].as_str()), (Some("rule"), Some("copper_clearance")), "{report}");
        assert_eq!(reason["detail"]["required_nm"], json!(400_000), "{report}");
        let gap = reason["detail"]["actual_nm"].as_f64().unwrap();
        assert!((309_000.0..310_000.0).contains(&gap), "{report}");
        let other = reason["detail"]["other_object"].as_str().unwrap().to_owned();
        assert!(view(&s).teardrops().is_empty());
        assert_eq!(s.revision(), revision);

        // From the start position the taper is clear; moving it to the near position is refused
        // by both entry points.
        s.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(add(&mut s)["teardrops"]["rejected"], json!([]));
        assert_eq!(view(&s).teardrops(), &[record]);
        let state = |s: &Session| (s.snapshot().unwrap(), s.revision(), s.undo.len(), s.redo.len());
        let unchanged = |s: &Session, (snapshot, revision, undo, redo): &(Arc<_>, u64, usize, usize)| {
            assert!(Arc::ptr_eq(snapshot, &s.snapshot().unwrap()));
            assert_eq!((s.revision(), s.undo.len(), s.redo.len()), (*revision, *undo, *redo));
        };
        let refused = |error: CommandError| {
            let message = error.to_string();
            let blocked = format!("blocked by copper_clearance at {other} (gap ");
            assert!(message.contains(&blocked) && message.ends_with("required 400000 nm)"), "{message}");
        };
        let near = toward(&s);
        let before = state(&s);
        let mut job = s.prepare_copper_edit(MOVE_TRACKS, &near).unwrap();
        while !job.step(1) {}
        refused(job.take_result().err().unwrap());
        refused(s.apply(MOVE_TRACKS, &near).unwrap_err());
        unchanged(&s, &before);

        let target = view(&s).target;
        let original = record.on(target).derive(view(&s)).unwrap();
        let bytes = encode_documents(s.snapshot().unwrap()).unwrap();
        let (dx, dy) = (-100_000, -100_000);
        s.apply(MOVE_TRACKS, &json!({"tracks":[track],"vias":[via],"dx_nm":dx,"dy_nm":dy,"expected_revision":s.revision()})).unwrap();
        assert_eq!(view(&s).teardrops(), &[record]);
        let moved = record.on(target).derive(view(&s)).unwrap();
        assert_eq!(moved.vertices, original.vertices.map(|p| point(p.x_nm + dx, p.y_nm + dy)));
        s.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
        (s, other)
    }

    /// A net-tie bridge carries no net of its own but is spaced by its member nets' classes.
    /// A regenerated taper must keep that spacing, as authoring does, rather than the baseline.
    #[test]
    fn regenerated_tapers_keep_net_tie_bridge_class_spacing() {
        let mut s = tie_bridge_fixture_with(1_500_000);
        s.apply(crate::net_classes::CREATE, &json!({"name":"Tie spacing","rules":{"clearance_nm":400_000},"expected_revision":s.revision()}))
            .unwrap();
        let class = s.project().unwrap().net_classes().definitions.last().unwrap().id;
        let targets: Vec<_> = s.project().unwrap().inspect_net_registry().unwrap()["nets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| json!({"kind":"derived","anchor":row["anchor"]}))
            .collect();
        assert!(!targets.is_empty());
        for target in targets {
            s.apply(crate::nets::SET_CLASSES, &json!({"target":target,"classes":[class],"expected_revision":s.revision()})).unwrap();
        }

        let (s, other) = regenerated_taper_spacing_matches_authoring(s);
        let query = s.teardrop_base_query(view(&s).target).unwrap();
        let bridge = query.objects().iter().position(|object| object.name == other).unwrap();
        assert!(query.is_tie_bridge(bridge), "{other}");
    }

    /// An authored pad clearance raises the requirement for that pad above the board rule.
    /// Regeneration must search far enough to find the pad and apply it, as authoring does.
    #[test]
    fn regenerated_tapers_keep_authored_pad_clearance() {
        use crate::board::{
            definition::{PadShape, USER_ARTWORK_FORMAT},
            pad_process::Process,
            rules::SET_RULES,
        };

        let mut s = routed_fixture();
        let mut project = s.snapshot().unwrap();
        let point = |x_nm, y_nm| Point { x_nm, y_nm };
        let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
        let key = board.footprints()[0].key().unwrap();
        let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
        definition.format = USER_ARTWORK_FORMAT.to_owned();
        let pad = &mut definition.pads[0];
        pad.center = point(0, 0);
        (pad.width_nm, pad.height_nm, pad.rotation, pad.corner_radius_nm) = (1_800_000, 3_000_000, 0, 0);
        pad.shape = PadShape::Rectangle;
        pad.process = Some(Process { clearance_nm: Some(400_000), ..Process::default() });
        let number = pad.number.clone();
        definition.pads[1].center = point(3_000_000, 0);
        s.open_snapshot(project);
        let mut rules = view(&s).effective_rules().values;
        rules.clearance_nm = 0;
        s.apply(SET_RULES, &json!({"board":view(&s).target.board,"rules":rules,"expected_revision":s.revision()})).unwrap();

        let (_, other) = regenerated_taper_spacing_matches_authoring(s);
        assert!(other.ends_with(&format!(":{number}")), "{other}");
    }

    /// Preparation and abandoned work preserve the exact snapshot, bytes and history; publication
    /// adopts the validated candidate once and ordinary Undo restores the original document.
    #[test]
    fn preparation_is_read_only_and_commit_is_one_transaction() {
        let mut s = routed_fixture();
        let before = s.snapshot().unwrap();
        let bytes = encode_documents(before.clone()).unwrap();
        let revision = s.revision();
        let mut abandoned = s.prepare_copper_edit(ADD_TRACKS, &params(&s)).unwrap();
        abandoned.step(1);
        drop(abandoned);
        let prepared = finish(s.prepare_copper_edit(ADD_TRACKS, &params(&s)).unwrap());
        assert_eq!(prepared.command(), ADD_TRACKS);
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!(bytes, encode_documents(s.snapshot().unwrap()).unwrap());
        assert_eq!(s.revision(), revision);
        s.commit_copper_edit(prepared).unwrap();
        assert_eq!(s.revision(), revision + 1);
        assert_eq!(view(&s).tracks().len(), 1);
        s.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(bytes, encode_documents(s.snapshot().unwrap()).unwrap());
    }
    /// A completion cannot authorize another session, a reopened project, changed rules, or an
    /// out-of-order mutation. Restoring content through Undo does not revive old authority.
    #[test]
    fn prepared_authority_rejects_stale_reopened_rules_and_out_of_order_results() {
        for mode in 0..5 {
            let mut s = routed_fixture();
            let snapshot = s.snapshot().unwrap();
            let older = finish(s.prepare_copper_edit(ADD_TRACKS, &params(&s)).unwrap());
            match mode {
                0 => {
                    let newer = finish(s.prepare_copper_edit(ADD_TRACKS, &params(&s)).unwrap());
                    s.commit_copper_edit(newer).unwrap();
                }
                1 => s.open_snapshot(snapshot),
                2 => {
                    s.apply(crate::SET_RULES, &json!({"board":view(&s).target.board,"rules":crate::board::rules::Values {min_track_width_nm:200_000,..Default::default()},"expected_revision":s.revision()})).unwrap();
                }
                3 => {
                    s.apply("project.rename", &json!({"name":"Changed"})).unwrap();
                    s.apply("edit.undo", &Value::Null).unwrap();
                }
                _ => {
                    let mut other = Session::default();
                    other.open_snapshot(snapshot);
                    s = other;
                }
            }
            let before = s.snapshot().unwrap();
            let revision = s.revision();
            assert!(s.commit_copper_edit(older).is_err());
            assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
            assert_eq!(s.revision(), revision);
        }
    }
    /// Derived pad batches survive obsolete pointer jobs; simultaneous access yields rather than
    /// waiting. A no-op preserves the live snapshot and adds no history entry.
    #[test]
    fn context_reuses_partial_projection_and_noop_preserves_snapshot() {
        let mut s = routed_fixture();
        let context = s.copper_preparation(view(&s).target).unwrap();
        let mut first = s.prepare_copper_edit_with(&context, ADD_TRACKS, &params(&s)).unwrap();
        assert!(!first.step(1));
        assert!(!first.step(1));
        assert_eq!(context.base.lock().unwrap().next, 1);
        drop(first);
        let mut next = s.prepare_copper_edit_with(&context, ADD_TRACKS, &params(&s)).unwrap();
        assert!(!next.step(1));
        {
            let _guard = context.base.lock().unwrap();
            assert!(!next.step(1));
        }
        assert!(!next.step(1));
        assert_eq!(context.base.lock().unwrap().next, 2);
        s.commit_copper_edit(finish(next)).unwrap();
        let id = view(&s).tracks()[0].id;
        let before = s.snapshot().unwrap();
        let revision = s.revision();
        let params = json!({"tracks":[id],"dx_nm":0,"dy_nm":0,"expected_revision":revision});
        let prepared = finish(s.prepare_copper_edit(MOVE_TRACKS, &params).unwrap());
        s.commit_copper_edit(prepared).unwrap();
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!(s.revision(), revision);
        let mut forged = params;
        forged["valid"] = json!(true);
        assert!(s.prepare_copper_edit(MOVE_TRACKS, &forged).is_err());
    }
    /// Deletions finish without projecting pads or traversing contacts, while still rejecting
    /// stale publication and retaining exact Undo behavior through the ordinary transaction.
    #[test]
    fn deletion_skips_contacts_but_retains_candidate_and_source_authority() {
        let mut s = routed_fixture();
        s.apply(ADD_TRACKS, &params(&s)).unwrap();
        let before = encode_documents(s.snapshot().unwrap()).unwrap();
        let revision = s.revision();
        let context = s.copper_preparation(view(&s).target).unwrap();
        let p = json!({"tracks":[view(&s).tracks()[0].id],"expected_revision":revision});
        let mut job = s.prepare_copper_edit_with(&context, DELETE_TRACKS, &p).unwrap();
        assert!(job.step(1), "deletion needs no contact-validation batches");
        assert_eq!(context.base.lock().unwrap().next, 0);
        let prepared = job.take_result().unwrap().unwrap();
        let stale = finish(s.prepare_copper_edit(DELETE_TRACKS, &p).unwrap());
        s.commit_copper_edit(prepared).unwrap();
        assert_eq!(s.revision(), revision + 1);
        assert!(view(&s).tracks().is_empty());
        assert!(s.commit_copper_edit(stale).is_err());
        s.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap());
    }

    /// Indexed reshape lookup handles shuffled selections, preserves exact command results and
    /// rejects unknown IDs without publishing any of the other endpoint changes.
    #[test]
    fn indexed_reshape_preserves_track_identity_and_unknown_id_atomicity() {
        let mut s = routed_fixture();
        let mut p = params(&s);
        p["points"] = json!((0..128).map(|x| Point { x_nm: x * 1_000_000, y_nm: -20_000_000 }).collect::<Vec<_>>());
        s.apply(ADD_TRACKS, &p).unwrap();
        let before = s.snapshot().unwrap();
        let ends: Vec<_> = view(&s)
            .tracks()
            .iter()
            .rev()
            .map(|track| {
                json!({"track":track.id,
            "start":Point {y_nm:track.start.y_nm - 1_000_000,..track.start},
            "end":Point {y_nm:track.end.y_nm - 1_000_000,..track.end}})
            })
            .collect();
        let p = json!({"tracks":ends,"expected_revision":s.revision()});
        let mut invalid = p.clone();
        invalid["tracks"][1]["track"] = json!(Uuid::from_u128(u128::MAX));
        let mut job = s.prepare_copper_edit(RESHAPE_TRACKS, &invalid).unwrap();
        while !job.step(256) {}
        assert!(job.take_result().err().unwrap().to_string().contains("unknown track"));
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        let mut reference = Session::default();
        reference.open_snapshot(before);
        let mut reference_params = p.clone();
        reference_params["expected_revision"] = json!(reference.revision());
        reference.apply(RESHAPE_TRACKS, &reference_params).unwrap();
        let prepared = finish(s.prepare_copper_edit(RESHAPE_TRACKS, &p).unwrap());
        s.commit_copper_edit(prepared).unwrap();
        assert_eq!(encode_documents(reference.snapshot().unwrap()).unwrap(), encode_documents(s.snapshot().unwrap()).unwrap());
    }

    /// Contact preparation uses the candidate's moved copper, excluding its old location.
    /// Both short failures and lock failures remain atomic under the prepared path.
    #[test]
    fn prepared_short_policy_agrees_with_independent_complete_contacts() {
        let mut s = routed_fixture();
        let pads = view(&s).footprints().flat_map(|f| f.pads).collect::<Vec<_>>();
        for (a, b) in pads.iter().flat_map(|a| pads.iter().map(move |b| (a, b))).filter(|(a, b)| a.center != b.center) {
            let p = json!({"layer":copper_layers(&s)[0],"width_nm":250_000,"points":[a.center,b.center],"expected_revision":s.revision()});
            let CandidateEdit { candidate, added, .. } = edit_candidate(s.project().unwrap(), ADD_TRACKS, &p, None).unwrap();
            let expected_short = short(candidate.as_ref().unwrap(), &added).is_some();
            let mut job = s.prepare_copper_edit(ADD_TRACKS, &p).unwrap();
            while !job.step(7) {}
            assert_eq!(job.take_result().is_err(), expected_short);
        }
        s.commit_copper_edit(finish(s.prepare_copper_edit(ADD_TRACKS, &params(&s)).unwrap())).unwrap();
        let id = view(&s).tracks()[0].id;
        let p = json!({"tracks":[id],"dx_nm":3_000_000,"dy_nm":3_000_000,"expected_revision":s.revision()});
        let prepared = finish(s.prepare_copper_edit(MOVE_TRACKS, &p).unwrap());
        assert_eq!(prepared.candidate.as_ref().unwrap().board.tracks.len(), 1);
        s.commit_copper_edit(prepared).unwrap();
        assert_eq!(view(&s).tracks().len(), 1);
        assert_eq!(view(&s).tracks()[0].start.x_nm, -17_000_000);
    }

    /// Build a strictly convex `count`-vertex polygon in nanometres for zone validation tests.
    fn regular_zone_polygon(count: usize, offset_x_nm: i64) -> Vec<Point> {
        const RADIUS_NM: f64 = 5_000_000.0;
        (0..count)
            .map(|index| {
                let angle = 2.0 * std::f64::consts::PI * (index as f64) / (count as f64);
                Point { x_nm: offset_x_nm + (RADIUS_NM * angle.cos()).round() as i64, y_nm: (RADIUS_NM * angle.sin()).round() as i64 }
            })
            .collect()
    }

    /// Deleting the final track and via on a zone-heavy board without assignments or mapped
    /// footprints skips `BoardSizeCheck` yet still validates all zones in bounded, cancellable
    /// batches before publishing the edit.
    #[test]
    fn deleting_final_copper_on_zone_heavy_board_validates_zones_in_bounded_cancellable_batches() {
        use crate::board::teardrop::{Length, Parameters, Record};
        use crate::board::zones::{ADD_ZONE, MAX_POINTS, ZONE_VALIDATION_EDGES_PER_UNIT, ZoneValidationSteps, take_zone_edges_stepped};
        use crate::persistence::decode_documents;

        const ZONES: usize = 32;
        let mut session = routed_fixture();
        let board = view(&session).target.board;
        let copper_layer = copper_layers(&session)[0];
        let nets = session.project().unwrap().inspect_net_registry().unwrap();
        let square = [
            Point { x_nm: 0, y_nm: 0 },
            Point { x_nm: 10_000_000, y_nm: 0 },
            Point { x_nm: 10_000_000, y_nm: 10_000_000 },
            Point { x_nm: 0, y_nm: 10_000_000 },
        ];
        session
            .apply(
                ADD_ZONE,
                &json!({
                    "board": board,
                    "layer": copper_layer,
                    "target": { "kind": "derived", "anchor": nets["nets"][0]["anchor"] },
                    "points": square,
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();

        let at = Point { x_nm: 10_000_000, y_nm: 20_000_000 };
        let via = Uuid::from_u128(0x10_0000);
        let track = Uuid::from_u128(0x20_0000);
        let teardrop_id = Uuid::from_u128(0x30_0000);
        let mut project = session.project().unwrap().clone();
        {
            let board_data = Arc::make_mut(&mut project.board);
            board_data.footprints.clear();
            board_data.assignments.clear();
            board_data.definitions.clear();
            board_data.baseline = None;
            board_data.vias = vec![Via {
                id: via,
                net_assignment: None,
                locked: false,
                at,
                diameter_nm: 500_000,
                drill_nm: 300_000,
                protection: None,
                span: None,
                test_points: Default::default(),
                stitch_group: None,
            }];
            board_data.tracks = vec![Track {
                id: track,
                locked: false,
                layer: copper_layer,
                width_nm: 100_000,
                start: at,
                end: Point { x_nm: at.x_nm + 600_000, y_nm: at.y_nm },
            }];
            board_data.teardrops = vec![Record {
                id: teardrop_id,
                via,
                track,
                parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None },
            }];
            let template = board_data.zones[0].clone();
            board_data.zones = (0..ZONES)
                .map(|index| {
                    let mut zone = template.clone();
                    zone.id = Uuid::from_u128(0x80_0000 + index as u128);
                    zone.points = regular_zone_polygon(MAX_POINTS, (index as i64) * 12_000_000);
                    zone
                })
                .collect();
        }
        let saved = encode_documents(Arc::new(project)).unwrap();
        session.open_snapshot(decode_documents(&saved).unwrap());
        session.apply("project.rename", &json!({ "name": "Zone-heavy empty-copper board" })).unwrap();

        let before = session.snapshot().unwrap();
        assert!(before.board.assignments.is_empty());
        assert!(before.board.footprints().is_empty());
        assert_eq!(before.board.tracks.len(), 1);
        assert_eq!(before.board.vias.len(), 1);
        assert_eq!(before.board.teardrops.len(), 1);
        assert_eq!(before.board.zones.len(), ZONES);
        let expected_zone_units = ZoneValidationSteps::total(&before);
        assert_eq!(expected_zone_units, ZONES * MAX_POINTS.div_ceil(ZONE_VALIDATION_EDGES_PER_UNIT));

        let before_bytes = encode_documents(before.clone()).unwrap();
        let revision = session.revision();
        let history = (session.undo.len(), session.redo.len());
        assert!(history.0 > 0);
        let delete_params = json!({ "tracks": [track], "vias": [via], "expected_revision": revision });

        // Cancel halfway through budgeted zone validation and drop the job.
        let mut canceled = session.prepare_copper_edit(DELETE_TRACKS, &delete_params).unwrap();
        let _ = take_zone_edges_stepped();
        for _ in 0..10_000 {
            if canceled.progress().stage == "Validating board zones" {
                break;
            }
            assert!(!canceled.step(1));
            assert_eq!(take_zone_edges_stepped(), 0);
        }
        let entered = canceled.progress();
        assert_eq!(entered.stage, "Validating board zones");
        assert_eq!(entered.completed, 0);
        assert_eq!(entered.total, expected_zone_units);

        assert!(!canceled.step(0));
        assert_eq!(take_zone_edges_stepped(), 0);
        assert_eq!(canceled.progress().completed, 0);

        for expected in 1..=(expected_zone_units / 2) {
            assert!(!canceled.step(1));
            let edges = take_zone_edges_stepped();
            assert!(edges > 0 && edges <= ZONE_VALIDATION_EDGES_PER_UNIT);
            let progress = canceled.progress();
            assert_eq!(progress.stage, "Validating board zones");
            assert_eq!(progress.completed, expected);
            assert_eq!(progress.total, expected_zone_units);
        }
        assert!(canceled.take_result().unwrap().is_none());
        drop(canceled);

        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);
        assert_eq!(session.revision(), revision);
        assert_eq!((session.undo.len(), session.redo.len()), history);

        // Drain a fresh job at budget 1: every zone-validation step stays within the per-unit
        // edge budget, all 8,192 edges are checked, and committing removes the final copper.
        let mut job = session.prepare_copper_edit(DELETE_TRACKS, &delete_params).unwrap();
        let _ = take_zone_edges_stepped();
        for _ in 0..10_000 {
            if job.progress().stage == "Validating board zones" {
                break;
            }
            assert!(!job.step(1));
            assert_eq!(take_zone_edges_stepped(), 0);
        }
        assert_eq!(job.progress().stage, "Validating board zones");
        let mut zone_steps = 0usize;
        let mut total_zone_edges = 0usize;
        loop {
            let done = job.step(1);
            let edges = take_zone_edges_stepped();
            assert!(edges > 0 && edges <= ZONE_VALIDATION_EDGES_PER_UNIT);
            zone_steps += 1;
            total_zone_edges += edges;
            if done {
                break;
            }
            let progress = job.progress();
            assert_eq!(progress.stage, "Validating board zones");
            assert_eq!(progress.completed, zone_steps);
            assert_eq!(progress.total, expected_zone_units);
        }
        assert_eq!(zone_steps, expected_zone_units);
        assert_eq!(total_zone_edges, ZONES * MAX_POINTS);

        let prepared = job.take_result().unwrap().unwrap();
        session.commit_copper_edit(prepared).unwrap();
        assert_eq!(session.revision(), revision + 1);
        let committed = session.snapshot().unwrap();
        assert!(!Session::needs_board_size_check(Some(&before), &committed));
        assert!(view(&session).tracks().is_empty());
        assert!(view(&session).vias().is_empty());
        assert!(view(&session).teardrops().is_empty());
        assert_eq!(view(&session).zones().len(), ZONES);
    }

    /// Pitch preparation projects moved footprints in bounded batches before building contacts.
    #[test]
    fn pitch_preparation_budgets_footprint_projection() {
        let mut s = routed_fixture();
        let footprints: Vec<_> = view(&s).footprint_ids().collect();
        assert_eq!(footprints.len(), 3);
        let p = json!({
            "board": view(&s).target.board,
            "footprints": footprints,
            "mode": "distribute_x",
            "pitch_nm": 15_000_000,
            "expected_revision": s.revision(),
        });
        let mut job = s.prepare_copper_edit(ALIGN_FOOTPRINTS, &p).unwrap();
        assert!(!job.step(1));
        assert_eq!(job.phase, 1);
        assert!(!job.step(1));
        assert_eq!(job.phase, 1);
        assert_eq!(job.pitch_next, 1);
        assert!(!job.step(1));
        assert_eq!(job.phase, 1);
        assert_eq!(job.pitch_next, 2);
        let prepared = finish(job);
        s.commit_copper_edit(prepared).unwrap();
        let mut xs: Vec<i64> = view(&s).footprints().map(|f| f.position.x_nm).collect();
        xs.sort_unstable();
        assert_eq!(xs, [0, 15_000_000, 30_000_000]);
    }

    /// Build a pitch fixture with both pad-attached tracks and unattached tracks so the
    /// attached-track pass requires multiple bounded batches.
    fn pitch_with_tracks_fixture() -> (Session, Value) {
        let mut s = routed_fixture();
        let layer = copper_layers(&s)[0];
        let pad_centers: Vec<Point> = view(&s).footprints().map(|f| f.pads[0].center).collect();
        for center in pad_centers {
            let tail = Point { x_nm: center.x_nm, y_nm: center.y_nm - 4_000_000 };
            s.apply(
                ADD_TRACKS,
                &json!({"board": view(&s).target.board, "layer": layer, "width_nm": 250_000, "points": [center, tail], "expected_revision": s.revision()}),
            )
            .unwrap();
        }
        let unattached: Vec<Point> = (0..21).map(|i| Point { x_nm: i * 1_000_000, y_nm: -20_000_000 }).collect();
        s.apply(
            ADD_TRACKS,
            &json!({"board": view(&s).target.board, "layer": layer, "width_nm": 250_000, "points": unattached, "expected_revision": s.revision()}),
        )
        .unwrap();
        let footprints: Vec<String> = view(&s).footprint_ids().collect();
        let params = json!({
            "board": view(&s).target.board,
            "footprints": footprints,
            "mode": "distribute_x",
            "pitch_nm": 15_000_000,
            "expected_revision": s.revision(),
        });
        (s, params)
    }

    /// Batched attached-track preparation yields across multiple steps and produces the exact
    /// same board bytes and carried tracks as a one-shot (unbounded) preparation.
    #[test]
    fn pitch_carried_tracks_batch_matches_one_shot() {
        let (mut batched, params) = pitch_with_tracks_fixture();
        let before = batched.snapshot().unwrap();
        let mut one_shot = Session::default();
        one_shot.open_snapshot(before.clone());
        let mut one_shot_params = params.clone();
        one_shot_params["expected_revision"] = json!(one_shot.revision());

        let mut batched_job = batched.prepare_copper_edit(ALIGN_FOOTPRINTS, &params).unwrap();
        let mut carry_batches = 0usize;
        while !batched_job.step(2) {
            if batched_job.phase == 0 && batched_job.carry.is_some() {
                assert_eq!(batched_job.progress().stage, "Carrying attached tracks");
                carry_batches += 1;
            }
        }
        assert!(carry_batches >= 5, "expected multiple attached-track batches, got {carry_batches}");
        let batched_prepared = batched_job.take_result().unwrap().unwrap();
        batched.commit_copper_edit(batched_prepared).unwrap();

        let mut huge_job = one_shot.prepare_copper_edit(ALIGN_FOOTPRINTS, &one_shot_params).unwrap();
        while !huge_job.step(usize::MAX) {}
        let huge_prepared = huge_job.take_result().unwrap().unwrap();
        one_shot.commit_copper_edit(huge_prepared).unwrap();

        assert_eq!(encode_documents(batched.snapshot().unwrap()).unwrap(), encode_documents(one_shot.snapshot().unwrap()).unwrap());
        assert_ne!(view(&batched).tracks(), before.boards().next().unwrap().tracks());
    }

    /// Add one front-copper arc to a pitch fixture and refresh the request's revision.
    fn add_pitch_arc(s: &mut Session, params: &mut Value, center: Point, start: Point, end: Point) {
        let arc = json!({"id":Uuid::from_u128(0xa11c),"layer":copper_layers(s)[0],"width_nm":250_000,"direction":"clockwise",
            "center":center,"start":start,"end":end});
        let request = json!({"board":view(s).target.board,"arcs":[arc],"expected_revision":s.revision()});
        s.apply(crate::board::arc::SET_ARCS, &request).unwrap();
        params["expected_revision"] = json!(s.revision());
    }

    /// Run a pitch edit that must fail, and check that it left the source snapshot alone.
    fn refused_pitch(s: &Session, params: &Value) -> CommandError {
        let before = s.snapshot().unwrap();
        let error = s.prepare_copper_edit(ALIGN_FOOTPRINTS, params).and_then(|mut job| {
            while !job.step(8) {}
            job.take_result()
        });
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        error.map(|_| ()).expect_err("the pitch edit must be refused")
    }

    /// A circular track elsewhere changes neither the new placements nor the carried tracks.
    #[test]
    fn pitch_beside_a_circular_track_matches_the_straight_board() {
        let (mut straight, mut params) = pitch_with_tracks_fixture();
        let mut curved = Session::default();
        curved.open_snapshot(straight.snapshot().unwrap());
        let prepared = finish(straight.prepare_copper_edit(ALIGN_FOOTPRINTS, &params).unwrap());
        straight.commit_copper_edit(prepared).unwrap();

        let at = |x_nm, y_nm| Point { x_nm, y_nm };
        add_pitch_arc(&mut curved, &mut params, at(-40_000_000, 0), at(-35_000_000, 0), at(-40_000_000, 5_000_000));
        let arcs = view(&curved).arc_tracks().to_vec();
        let prepared = finish(curved.prepare_copper_edit(ALIGN_FOOTPRINTS, &params).unwrap());
        curved.commit_copper_edit(prepared).unwrap();

        let poses = |s: &Session| view(s).footprints().map(|f| (f.id, f.position)).collect::<Vec<_>>();
        assert_eq!(poses(&curved), poses(&straight));
        assert_eq!(view(&curved).tracks(), view(&straight).tracks());
        assert_eq!(view(&curved).arc_tracks(), arcs);
    }

    /// A pitch edit refuses to leave an arc behind, and refuses to put a pad on an arc of
    /// another net. The parts sit at x = 0, 8 and 16 mm and the first one stays.
    #[test]
    fn pitch_refuses_attached_and_shorting_circular_tracks() {
        let pads = |s: &Session, x_nm: i64| {
            let part = view(s).footprints().find(|f| f.position.x_nm == x_nm).unwrap();
            ["1", "2"].map(|number| part.pads.iter().find(|pad| pad.number == number).unwrap().center)
        };
        let fixture = |pitch_nm: i64| {
            let s = routed_fixture();
            let footprints: Vec<_> = view(&s).footprint_ids().collect();
            let params = json!({"board":view(&s).target.board,"footprints":footprints,"mode":"distribute_x","pitch_nm":pitch_nm});
            (s, params)
        };

        let (mut s, mut params) = fixture(15_000_000);
        let [_, top] = pads(&s, 8_000_000);
        let below = |dy: i64| Point { y_nm: top.y_nm + dy, ..top };
        add_pitch_arc(&mut s, &mut params, below(5_000_000), top, below(10_000_000));
        let error = refused_pitch(&s, &params);
        assert!(matches!(&error, CommandError::InvalidParams(_)), "{error:?}");
        assert!(error.to_string().contains("a circular track ends on its pad 2"), "{error}");

        // The middle part goes to x = 12 mm, where its pad 2 meets an arc that starts on pad 1
        // of the first part.
        let (mut s, mut params) = fixture(12_000_000);
        let [start, _] = pads(&s, 0);
        let [_, pad] = pads(&s, 8_000_000);
        let end = Point { x_nm: pad.x_nm + 4_000_000, ..pad };
        let center = Point { x_nm: (start.x_nm + end.x_nm) / 2, ..start };
        add_pitch_arc(&mut s, &mut params, center, start, end);
        let error = refused_pitch(&s, &params);
        assert!(matches!(&error, CommandError::JoinsNets { .. }), "{error:?}");
        assert!(error.to_string().contains("this move would connect nets"), "{error}");
    }

    /// Abandoning a pitch job mid-way through its attached-track pass publishes no edit and
    /// leaves the source snapshot and revision untouched.
    #[test]
    fn pitch_carried_tracks_yields_and_drops_cleanly_mid_pass() {
        let (s, params) = pitch_with_tracks_fixture();
        let before = s.snapshot().unwrap();
        let bytes = encode_documents(before.clone()).unwrap();
        let revision = s.revision();

        let mut job = s.prepare_copper_edit(ALIGN_FOOTPRINTS, &params).unwrap();
        assert!(!job.step(2));
        assert_eq!(job.phase, 0);
        assert!(job.carry.is_some());
        assert_eq!(job.progress().stage, "Carrying attached tracks");
        assert!(job.work > 0);
        assert!(job.take_result().unwrap().is_none());
        drop(job);

        assert_eq!(s.revision(), revision);
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
    }

    /// Cancellation releases the suspended planner even while the host retains the finished job.
    #[test]
    fn canceling_pending_loop_removal_drops_planner_without_a_result() {
        let s = routed_fixture();
        let mut input = params(&s);
        input["remove_loops"] = json!(true);
        let mut job = s.prepare_copper_edit(ADD_TRACKS, &input).unwrap();
        while job.phase != PHASE_LOOP_REMOVAL {
            assert!(!job.step(1));
        }
        assert!(!job.step(1)); // Poll the planner through its first yield.
        assert!(job.loop_planner.is_some());

        job.cancellation().store(true, Ordering::Release);
        assert!(job.step(1));
        assert_eq!(job.phase, PHASE_DONE);
        assert!(job.loop_planner.is_none());
        assert!(job.take_result().unwrap().is_none());
    }

    /// Only add supports dry run; the last-route job is not a dispatchable command.
    #[test]
    fn loop_flags_distinguish_edit_kinds_and_private_cleanup() {
        let both = json!({"remove_loops": true, "dry_run": true});
        assert_eq!(loop_flags(ADD_TRACKS, &both), (true, true, true));
        assert_eq!(loop_flags(ADD_TRACKS, &json!({"remove_loops": true})), (true, false, true));
        assert_eq!(loop_flags(ADD_TRACKS, &json!({"remove_loops": true, "remove_vias": false})), (true, false, false));
        assert_eq!(loop_flags(ADD_TRACKS, &json!({"dry_run": true})), (false, true, true));
        assert_eq!(loop_flags(ADD_TRACKS, &json!({})), (false, false, true));
        assert_eq!(loop_flags(RESHAPE_TRACKS, &both), (true, false, true));
        assert_eq!(loop_flags(RESHAPE_TRACKS, &json!({"remove_loops": true, "remove_vias": false})), (true, false, false));
        assert_eq!(loop_flags(RESHAPE_TRACKS, &json!({})), (false, false, true));
        assert_eq!(loop_flags(REMOVE_LOOPS, &json!({})), (true, false, true));
        assert_eq!(loop_flags(REMOVE_LOOPS, &json!({"remove_vias": false})), (true, false, false));
        assert!(crate::command("pcb.remove_loops").is_none());
        assert!(!is_copper_edit(REMOVE_LOOPS));
        assert_eq!(loop_flags(MOVE_TRACKS, &both), (false, false, true));
    }
}
