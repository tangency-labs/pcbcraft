//! Geometric spacing proposal for same-layer and neighbouring-layer parallel-run DRC violations,
//! applied through [`super::REPLACE_TRACK_PATH`] so the change is one undo step.
//!
//! This module builds directly on the saved [`crate::board::rules::ParallelRun`] limits and
//! [`crate::board::drc::parallel`] analysis. It proposes moving the excess parallel stretch of one
//! net's straight track run sideways (with 45° transitions) out to the smallest applicable gap at
//! which the violated limit(s) stop applying, checks clearance, board outline, rule areas and
//! contacts, and self-verifies the candidate board against [`crate::board::drc::parallel`] before
//! returning. It is a geometric spacing helper and estimates no coupling or crosstalk.
use super::{replace_path, tune, *};
use crate::{
    board::{
        clearance::{self, ClearanceQuery},
        drc::{
            self,
            parallel::{LimitEvaluation, NetViolations, NetViolationsStepper, PairAnalysis, PairAnalysisStepper, TrackStretch},
        },
        footprint_rule_area::Restriction,
        power,
        rules::ParallelLayers,
        view::NetCounterparts,
    },
    nets::ClassTarget,
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    vec::IntoIter,
};

/// Propose or apply a single-undo-step geometric spacing fix for a same-layer or
/// neighbouring-layer parallel-run DRC violation between two nets.
pub const PROPOSE_PARALLEL_RUN_FIX: &str = "pcb.propose_parallel_run_fix";

/// Most candidate straight runs considered per mover side (collinear chain(s) first, then longest facing tracks).
const MAX_CANDIDATE_RUNS: usize = 32;
/// Most full-board `verify_candidate` evaluations performed across all gap bands and mover sides.
const MAX_VERIFY_TRIALS: usize = 64;
/// Most growth iterations when a rounded 45° transition leaves a small parallel remainder.
const MAX_STRETCH_GROWTH_STEPS: usize = 4;
/// Most whole-nanometre outward nudges to compensate for integer rounding on non-axis-aligned tracks.
const MAX_OFFSET_NUDGE_NM: i64 = 4;

fn canceled_error() -> CommandError {
    CommandError::Unavailable("Parallel-run spacing was canceled.".into())
}

fn check_canceled(canceled: &AtomicBool) -> Result<(), CommandError> {
    if canceled.load(Ordering::Acquire) {
        return Err(canceled_error());
    }
    Ok(())
}

/// Parsed request parameters resolved against the captured board snapshot.
struct ResolvedRequest {
    nets: [usize; 2],
    explicit_layer: Option<Uuid>,
    track_layers: BTreeSet<Uuid>,
    move_side: Option<usize>,
    dry_run: bool,
}

/// One violated parallel-run layer scope: either a single copper layer (`Same`) or one adjacent
/// pair of copper layers in stack order (`Neighboring`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ViolationTarget {
    layers: ParallelLayers,
    /// `[layer, layer]` for `Same`, `[upper, lower]` for `Neighboring`.
    layer_ids: [Uuid; 2],
}

impl ViolationTarget {
    fn sort_key(&self) -> (u8, [Uuid; 2]) {
        let mode = match self.layers {
            ParallelLayers::Same => 0,
            ParallelLayers::Neighboring => 1,
        };
        (mode, self.layer_ids)
    }
}

impl Ord for ViolationTarget {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.sort_key().cmp(&other.sort_key())
    }
}

impl PartialOrd for ViolationTarget {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// One straight segment or collinear chain of straight tracks on the mover net that can be
/// replaced in one `pcb.replace_track_path` edit.
struct StraightRun {
    /// Track IDs in chain order from `start` to `end`.
    tracks: Vec<Uuid>,
    /// Indices into `query.objects()` for `tracks`.
    items: BTreeSet<usize>,
    start: Point,
    end: Point,
    width_nm: i64,
    layer: Uuid,
    /// `[from_nm, to_nm]` bounds of the violating stretches projected onto `start -> end`.
    facing_span: [f64; 2],
    /// Total length of `start -> end` in nanometres.
    length_nm: f64,
}

/// Which end of the facing stretch the shifted portion is anchored to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Anchor {
    End,
    Start,
}

/// Resolve either `nets` (`[ClassTarget; 2]`) or `tracks` (`Vec<Uuid>`) and optional `layer` /
/// `move_net` / `dry_run` against the captured snapshot.
#[cfg(test)]
fn resolve_request(
    project: &Project,
    view: BoardView<'_>,
    query: &ClearanceQuery,
    params: &Value,
    canceled: &AtomicBool,
) -> Result<ResolvedRequest, CommandError> {
    check_canceled(canceled)?;
    let has_nets = params.get("nets").is_some_and(|value| !value.is_null());
    let has_tracks = params.get("tracks").is_some_and(|value| !value.is_null());
    if has_nets == has_tracks {
        return Err(CommandError::InvalidParams("give either `nets` or `tracks` to identify the parallel-run violation".into()));
    }
    let explicit_layer: Option<Uuid> = params.get("layer").filter(|value| !value.is_null()).map(|_| param(params, "layer")).transpose()?;
    if let Some(layer) = explicit_layer
        && !copper_layer_ids(project).contains(&layer)
    {
        return Err(CommandError::InvalidParams("`layer` must name a copper layer of the board setup".into()));
    }
    let (nets, track_layers) = if has_nets {
        let raw = params["nets"].as_array().ok_or_else(|| CommandError::InvalidParams("`nets` must list two scoped net targets".into()))?;
        if raw.len() != 2 {
            return Err(CommandError::InvalidParams("`nets` must list exactly two scoped net targets".into()));
        }
        let a = power::resolve_net_membership(project, view, &ClassTarget::parse(&raw[0])?)?.0;
        let b = power::resolve_net_membership(project, view, &ClassTarget::parse(&raw[1])?)?.0;
        if a == b {
            return Err(CommandError::InvalidParams("`nets` must name two different nets".into()));
        }
        ([a, b], BTreeSet::new())
    } else {
        let ids: Vec<Uuid> = param(params, "tracks")?;
        if ids.len() < 2 {
            return Err(CommandError::InvalidParams("`tracks` must list at least two distinct track UUIDs".into()));
        }
        let mut unique: BTreeSet<Uuid> = BTreeSet::new();
        for (seen, &id) in ids.iter().enumerate() {
            if seen % drc::parallel::PAIR_ANALYSIS_CANCEL_BATCH == 0 {
                check_canceled(canceled)?;
            }
            if !unique.insert(id) {
                return Err(CommandError::InvalidParams("`tracks` must list at least two distinct track UUIDs".into()));
            }
        }
        let mut seen_nets: BTreeSet<usize> = BTreeSet::new();
        let mut found_nets: Vec<usize> = Vec::new();
        let mut found_layers: BTreeSet<Uuid> = BTreeSet::new();
        let track_base = query.geometry().lands.len();
        for (seen, id) in ids.iter().enumerate() {
            if seen % drc::parallel::PAIR_ANALYSIS_CANCEL_BATCH == 0 {
                check_canceled(canceled)?;
            }
            if view.arc_tracks().binary_search_by_key(id, |arc| arc.id).is_ok() {
                return Err(CommandError::InvalidParams(format!(
                    "arc track {id} is in the parallel-run stretch; only straight tracks are supported for automatic spacing"
                )));
            }
            let index =
                view.tracks().binary_search_by_key(id, |track| track.id).map_err(|_| CommandError::NotFound(format!("unknown track {id}")))?;
            let track = &view.tracks()[index];
            found_layers.insert(track.layer);
            let name = id.to_string();
            let object = query
                .objects()
                .get(track_base + index)
                .filter(|object| object.kind == clearance::ObjectKind::Track && object.name == name)
                .ok_or_else(|| CommandError::Unavailable(format!("track {id} has no copper in the clearance query")))?;
            let [net] = object.intended_nets[..] else {
                return Err(CommandError::InvalidParams(format!(
                    "track {id} does not belong to a single resolved net and cannot participate in a parallel-run fix"
                )));
            };
            if seen_nets.insert(net) {
                found_nets.push(net);
            }
        }
        if found_nets.len() != 2 {
            return Err(CommandError::InvalidParams(format!(
                "`tracks` must name tracks belonging to exactly two different nets (found {})",
                found_nets.len()
            )));
        }
        if found_layers.len() > 2 {
            return Err(CommandError::InvalidParams("`tracks` must lie on one copper layer or one pair of neighbouring copper layers".into()));
        }
        ([found_nets[0], found_nets[1]], found_layers)
    };
    if let Some(explicit) = explicit_layer
        && !track_layers.is_empty()
        && !track_layers.contains(&explicit)
    {
        return Err(CommandError::InvalidParams("`layer` does not match the layer of the named tracks".into()));
    }
    let move_side = if let Some(value) = params.get("move_net").filter(|value| !value.is_null()) {
        let net = power::resolve_net_membership(project, view, &ClassTarget::parse(value)?)?.0;
        let side = nets
            .iter()
            .position(|&candidate| candidate == net)
            .ok_or_else(|| CommandError::InvalidParams("`move_net` must be one of the two nets in the parallel-run violation".into()))?;
        Some(side)
    } else {
        None
    };
    let dry_run = params.get("dry_run").and_then(Value::as_bool).unwrap_or(true);
    Ok(ResolvedRequest { nets, explicit_layer, track_layers, move_side, dry_run })
}

/// Human-readable description of a violated layer or neighbouring layer pair.
fn describe_target(view: BoardView<'_>, target: ViolationTarget) -> String {
    let layer_label = |id: Uuid| {
        view.setup()
            .and_then(|setup| setup.layers().iter().find(|layer| layer.id == id))
            .map_or_else(|| id.to_string(), |layer| format!("{} ({id})", layer.name))
    };
    match target.layers {
        ParallelLayers::Same => layer_label(target.layer_ids[0]),
        ParallelLayers::Neighboring => format!("{} and {}", layer_label(target.layer_ids[0]), layer_label(target.layer_ids[1])),
    }
}

/// Select the single violated copper layer (`Same`) or adjacent layer pair (`Neighboring`) to
/// resolve from the pre-collected set of violated targets, refusing missing violations and
/// ambiguous multi-layer pairs.
fn select_violated_target(
    view: BoardView<'_>,
    analysis: &PairAnalysis,
    all_targets: &BTreeSet<ViolationTarget>,
    explicit_layer: Option<Uuid>,
    track_layers: &BTreeSet<Uuid>,
) -> Result<ViolationTarget, CommandError> {
    if analysis.is_differential_pair {
        return Err(CommandError::InvalidParams(
            "the two nets belong to one differential pair; parallel-run limits never apply between pair members".into(),
        ));
    }
    if all_targets.is_empty() {
        if let Some(reason) = analysis.unavailable_limits.first() {
            return Err(CommandError::Unavailable(reason.clone()));
        }
        if analysis.applicable_limits.is_empty() {
            return Err(CommandError::InvalidParams("no saved parallel-run limit applies to these two nets".into()));
        }
        return Err(CommandError::InvalidParams("these two nets do not violate any saved parallel-run limit".into()));
    }
    if track_layers.len() == 1
        && let Some(&layer) = track_layers.iter().next()
    {
        let target = ViolationTarget { layers: ParallelLayers::Same, layer_ids: [layer, layer] };
        if all_targets.contains(&target) {
            return Ok(target);
        }
        return Err(CommandError::InvalidParams(format!("these two nets have no same-layer parallel-run violation on layer {layer}")));
    }
    if track_layers.len() == 2 {
        if let Some(&target) = all_targets
            .iter()
            .find(|target| target.layers == ParallelLayers::Neighboring && target.layer_ids.iter().all(|id| track_layers.contains(id)))
        {
            return Ok(target);
        }
        return Err(CommandError::InvalidParams(
            "these two nets have no neighbouring-layer parallel-run violation on the named tracks' layers".into(),
        ));
    }
    if let Some(layer) = explicit_layer {
        let matching: Vec<ViolationTarget> = all_targets.iter().copied().filter(|target| target.layer_ids.contains(&layer)).collect();
        if matching.is_empty() {
            return Err(CommandError::InvalidParams(format!("these two nets have no parallel-run violation on layer {layer}")));
        }
        if matching.len() == 1 {
            return Ok(matching[0]);
        }
        let same: Vec<ViolationTarget> = matching.iter().copied().filter(|target| target.layers == ParallelLayers::Same).collect();
        if same.len() == 1 {
            return Ok(same[0]);
        }
        let names: Vec<String> = matching.into_iter().map(|target| describe_target(view, target)).collect();
        return Err(CommandError::InvalidParams(format!(
            "these two nets violate parallel-run limits on multiple layer pairs involving {layer} ({}); pass `tracks` from the DRC finding to choose one",
            names.join(", ")
        )));
    }
    if all_targets.len() > 1 {
        let names: Vec<String> = all_targets.iter().copied().map(|target| describe_target(view, target)).collect();
        return Err(CommandError::InvalidParams(format!(
            "these two nets violate parallel-run limits on multiple layers ({}); pass `layer` or `tracks` to choose one",
            names.join(", ")
        )));
    }
    all_targets.iter().next().copied().ok_or_else(|| CommandError::InvalidParams("these two nets do not violate any saved parallel-run limit".into()))
}

/// Signed cross product of `(b - a)` and `(c - a)`.
fn cross_i128(a: Point, b: Point, c: Point) -> i128 {
    let (abx, aby) = (i128::from(b.x_nm) - i128::from(a.x_nm), i128::from(b.y_nm) - i128::from(a.y_nm));
    let (acx, acy) = (i128::from(c.x_nm) - i128::from(a.x_nm), i128::from(c.y_nm) - i128::from(a.y_nm));
    abx * acy - aby * acx
}

/// Distance between two points in nanometres.
fn dist_nm(a: Point, b: Point) -> f64 {
    ((b.x_nm - a.x_nm) as f64).hypot((b.y_nm - a.y_nm) as f64)
}

/// Unit direction vector from `a` to `b`.
fn unit_dir(a: Point, b: Point) -> [f64; 2] {
    let (dx, dy) = ((b.x_nm - a.x_nm) as f64, (b.y_nm - a.y_nm) as f64);
    let len = dx.hypot(dy);
    [dx / len, dy / len]
}

/// Maintain a bounded top-K list (descending facing length, tie-breaking by ascending UUID)
/// of at most `MAX_CANDIDATE_RUNS` single-track candidates without sorting all tracks first.
fn insert_top_single(top: &mut Vec<(f64, Uuid, StraightRun)>, candidate: (f64, Uuid, StraightRun)) {
    let pos =
        top.binary_search_by(|existing| candidate.0.total_cmp(&existing.0).then_with(|| existing.1.cmp(&candidate.1))).unwrap_or_else(|idx| idx);
    if pos < MAX_CANDIDATE_RUNS {
        top.insert(pos, candidate);
        if top.len() > MAX_CANDIDATE_RUNS {
            top.pop();
        }
    }
}

/// Choose candidate unit normal(s) perpendicular to `run` from accumulated signed side weights.
fn normals_from_side_sum(run: &StraightRun, signed_sum: f64, weight_sum: f64, layers: ParallelLayers) -> Vec<[f64; 2]> {
    let u = unit_dir(run.start, run.end);
    let left = [-u[1], u[0]];
    let right = [u[1], -u[0]];
    if weight_sum == 0. || (signed_sum / weight_sum).abs() < 1. {
        vec![left, right]
    } else if signed_sum > 0. {
        if layers == ParallelLayers::Neighboring { vec![right, left] } else { vec![right] }
    } else if layers == ParallelLayers::Neighboring {
        vec![left, right]
    } else {
        vec![left]
    }
}

/// Contribute one opposing track to the minimum outward shift calculation along `normal`.
fn accumulate_shift_for_other(run: &StraightRun, other: &Track, u: [f64; 2], normal: [f64; 2], target_gap_nm: i64, needed: &mut f64, any: &mut bool) {
    let [f0, f1] = run.facing_span;
    let half_sum = (run.width_nm as f64 + other.width_nm as f64) / 2.;
    let project = |p: Point| {
        let dx = p.x_nm as f64 - run.start.x_nm as f64;
        let dy = p.y_nm as f64 - run.start.y_nm as f64;
        (dx * u[0] + dy * u[1], dx * normal[0] + dy * normal[1])
    };
    let (a_along, a_norm) = project(other.start);
    let (b_along, b_norm) = project(other.end);
    let lo = a_along.min(b_along);
    let hi = a_along.max(b_along);
    if hi < f0 - 1. || lo > f1 + 1. {
        return;
    }
    let max_norm = if (b_along - a_along).abs() <= 1e-6 {
        a_norm.max(b_norm)
    } else {
        let t_lo = ((f0 - a_along) / (b_along - a_along)).clamp(0., 1.);
        let t_hi = ((f1 - a_along) / (b_along - a_along)).clamp(0., 1.);
        let n0 = a_norm + (b_norm - a_norm) * t_lo;
        let n1 = a_norm + (b_norm - a_norm) * t_hi;
        n0.max(n1)
    };
    *needed = needed.max(max_norm + half_sum + target_gap_nm as f64);
    *any = true;
}

/// Planar copper-edge distance between a shifted straight segment `(p0, p1)` and `other`.
fn shifted_edge_gap_to_track(p0: Point, p1: Point, width_nm: i64, other: &Track) -> f64 {
    let seg = PadContour::capsule(p0, p1, width_nm as f64 / 2.);
    let other_cap = PadContour::capsule(other.start, other.end, other.width_nm as f64 / 2.);
    seg.gap(&other_cap)
}

/// Point at distance `along` from `start` toward `end`, plus `shift` along `normal`, rounded to
/// whole nanometres.
fn offset_point(start: Point, u: [f64; 2], along: f64, normal: [f64; 2], shift: f64) -> Point {
    Point {
        x_nm: (start.x_nm as f64 + u[0] * along + normal[0] * shift).round() as i64,
        y_nm: (start.y_nm as f64 + u[1] * along + normal[1] * shift).round() as i64,
    }
}

/// Nominal along-track length of one 45° transition leg for `shift_nm`. For non-axis-aligned
/// tracks, shrinking by 1 nm keeps the jog strictly steeper than 45° after integer rounding.
fn nominal_jog_along(run: &StraightRun, shift_nm: i64) -> i64 {
    let axis_aligned = run.start.x_nm == run.end.x_nm || run.start.y_nm == run.end.y_nm;
    if !axis_aligned && shift_nm > 1 { shift_nm - 1 } else { shift_nm }
}

/// Role of each segment `(points[i], points[i + 1])` in a [`JogPath`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SegmentRole {
    /// Unmoved lead-in or lead-out on the original track's centreline.
    Unmoved,
    /// Transition leg between the original centreline and the shifted stretch.
    Jog,
    /// Straight segment placed at the target offset.
    Shifted,
}

/// A candidate jogged replacement polyline together with the role of each segment and the actual
/// length of the straight segment placed at the target gap (excluding both transitions).
struct JogPath {
    points: Vec<Point>,
    roles: Vec<SegmentRole>,
    at_gap_length_nm: i64,
}

/// Build the 45°-jogged polyline for shifting `[s0, s1]` along `run` outward by `shift_nm`.
/// Returns `None` if the interval is too narrow for valid distinct points or leaves board bounds.
fn build_jog_path(run: &StraightRun, s0: f64, s1: f64, normal: [f64; 2], shift_nm: i64) -> Option<JogPath> {
    let span = s1 - s0;
    if shift_nm <= 0 || span <= 2. {
        return None;
    }
    let u = unit_dir(run.start, run.end);
    // Use the nominal 45° jog when it fits inside the shifted span; otherwise clamp the jog leg so
    // the transitions stay strictly steeper than 45° (and therefore never count as parallel).
    let max_jog = ((span - 2.) / 2.).floor() as i64;
    if max_jog < 1 {
        return None;
    }
    let jog_along = nominal_jog_along(run, shift_nm).min(max_jog);
    let j0 = s0;
    let j1 = s0 + jog_along as f64;
    let j2 = s1 - jog_along as f64;
    let j3 = s1;
    if j2 < j1 {
        return None;
    }
    let p_j1 = offset_point(run.start, u, j1, normal, shift_nm as f64);
    let p_j2 = offset_point(run.start, u, j2, normal, shift_nm as f64);
    let mut points = Vec::with_capacity(6);
    let mut roles = Vec::with_capacity(5);
    points.push(run.start);
    let mut push_segment = |point: Point, role: SegmentRole| {
        if points.last() != Some(&point) {
            points.push(point);
            roles.push(role);
            true
        } else {
            false
        }
    };
    if j0 > 0.5 {
        push_segment(offset_point(run.start, u, j0, normal, 0.), SegmentRole::Unmoved);
    }
    if !push_segment(p_j1, SegmentRole::Jog) {
        return None;
    }
    let at_gap_length_nm = if j2 > j1 + 0.5 && p_j2 != p_j1 {
        push_segment(p_j2, SegmentRole::Shifted);
        dist_nm(p_j1, p_j2).round() as i64
    } else {
        0
    };
    let jog_in_target = if j3 < run.length_nm - 0.5 { offset_point(run.start, u, j3, normal, 0.) } else { run.end };
    if !push_segment(jog_in_target, SegmentRole::Jog) {
        return None;
    }
    if jog_in_target != run.end {
        push_segment(run.end, SegmentRole::Unmoved);
    }
    if points.len() < 3 || points.len() > MAX_PATH_POINTS || points.iter().any(|p| !crate::wire::valid_point(p)) {
        return None;
    }
    debug_assert_eq!(roles.len() + 1, points.len());
    Some(JogPath { points, roles, at_gap_length_nm })
}

/// Net targets still to be resolved for a request. The whole-project net correspondence is built
/// once and shared by every target.
struct NetTargets {
    counterparts: Option<NetCounterparts>,
    /// The two `nets` targets, or empty when `tracks` already named the nets.
    named: IntoIter<ClassTarget>,
    move_net: Option<ClassTarget>,
    nets: Vec<usize>,
    move_side: Option<usize>,
    explicit_layer: Option<Uuid>,
    track_layers: BTreeSet<Uuid>,
    dry_run: bool,
}

impl NetTargets {
    /// Build the net correspondence or resolve one target. Each of these is a shared call that may
    /// read the whole project, so the caller ends its step after every advance.
    fn advance(&mut self, project: &Project, view: BoardView<'_>) -> Result<(), CommandError> {
        let Some(counterparts) = &self.counterparts else {
            self.counterparts = Some(view.net_counterparts());
            return Ok(());
        };
        let resolve = |target: &ClassTarget| -> Result<usize, CommandError> {
            Ok(power::resolve_net_membership_using(project, target, |index| counterparts.schematic_to_board(index))?.0)
        };
        if let Some(target) = self.named.next() {
            let net = resolve(&target)?;
            if self.nets.contains(&net) {
                return Err(CommandError::InvalidParams("`nets` must name two different nets".into()));
            }
            self.nets.push(net);
        } else if let Some(target) = self.move_net.take() {
            let net = resolve(&target)?;
            let side = self
                .nets
                .iter()
                .position(|&candidate| candidate == net)
                .ok_or_else(|| CommandError::InvalidParams("`move_net` must be one of the two nets in the parallel-run violation".into()))?;
            self.move_side = Some(side);
        }
        Ok(())
    }

    /// The resolved request once no target is left.
    fn finish(&mut self) -> Option<ResolvedRequest> {
        if self.named.len() > 0 || self.move_net.is_some() {
            return None;
        }
        let [a, b] = self.nets[..] else { return None };
        Some(ResolvedRequest {
            nets: [a, b],
            explicit_layer: self.explicit_layer,
            track_layers: std::mem::take(&mut self.track_layers),
            move_side: self.move_side,
            dry_run: self.dry_run,
        })
    }
}

/// Resumable request resolver charging one unit per track UUID when `tracks` is provided, and
/// ending its step after each shared net resolution.
enum RequestResolvePhase {
    Init,
    ResolveNets(Box<NetTargets>),
    ScanTracks {
        idx: usize,
        explicit_layer: Option<Uuid>,
        unique: BTreeSet<Uuid>,
        seen_nets: BTreeSet<usize>,
        found_nets: Vec<usize>,
        found_layers: BTreeSet<Uuid>,
    },
}

struct RequestResolver {
    phase: RequestResolvePhase,
}

impl RequestResolver {
    fn new() -> Self {
        Self { phase: RequestResolvePhase::Init }
    }

    fn net_targets(
        params: &Value,
        named: Vec<ClassTarget>,
        nets: Vec<usize>,
        explicit_layer: Option<Uuid>,
        track_layers: BTreeSet<Uuid>,
    ) -> Result<Box<NetTargets>, CommandError> {
        Ok(Box::new(NetTargets {
            counterparts: None,
            named: named.into_iter(),
            move_net: params.get("move_net").filter(|value| !value.is_null()).map(ClassTarget::parse).transpose()?,
            nets,
            move_side: None,
            explicit_layer,
            track_layers,
            dry_run: params.get("dry_run").and_then(Value::as_bool).unwrap_or(true),
        }))
    }

    fn step(
        &mut self,
        project: &Project,
        view: BoardView<'_>,
        query: &ClearanceQuery,
        params: &Value,
        remaining: &mut usize,
    ) -> Result<Option<ResolvedRequest>, CommandError> {
        while *remaining > 0 {
            match &mut self.phase {
                RequestResolvePhase::Init => {
                    *remaining -= 1;
                    view.require_no_teardrops().map_err(CommandError::Unavailable)?;
                    let has_nets = params.get("nets").is_some_and(|value| !value.is_null());
                    let has_tracks = params.get("tracks").is_some_and(|value| !value.is_null());
                    if has_nets == has_tracks {
                        return Err(CommandError::InvalidParams("give either `nets` or `tracks` to identify the parallel-run violation".into()));
                    }
                    let explicit_layer: Option<Uuid> =
                        params.get("layer").filter(|value| !value.is_null()).map(|_| param(params, "layer")).transpose()?;
                    if let Some(layer) = explicit_layer
                        && !copper_layer_ids(project).contains(&layer)
                    {
                        return Err(CommandError::InvalidParams("`layer` must name a copper layer of the board setup".into()));
                    }
                    if has_nets {
                        let raw =
                            params["nets"].as_array().ok_or_else(|| CommandError::InvalidParams("`nets` must list two scoped net targets".into()))?;
                        if raw.len() != 2 {
                            return Err(CommandError::InvalidParams("`nets` must list exactly two scoped net targets".into()));
                        }
                        let named = vec![ClassTarget::parse(&raw[0])?, ClassTarget::parse(&raw[1])?];
                        let targets = Self::net_targets(params, named, Vec::new(), explicit_layer, BTreeSet::new())?;
                        self.phase = RequestResolvePhase::ResolveNets(targets);
                        continue;
                    }
                    self.phase = RequestResolvePhase::ScanTracks {
                        idx: 0,
                        explicit_layer,
                        unique: BTreeSet::new(),
                        seen_nets: BTreeSet::new(),
                        found_nets: Vec::new(),
                        found_layers: BTreeSet::new(),
                    };
                }
                RequestResolvePhase::ResolveNets(targets) => {
                    targets.advance(project, view)?;
                    *remaining = 0;
                    return Ok(targets.finish());
                }
                RequestResolvePhase::ScanTracks { idx, explicit_layer, unique, seen_nets, found_nets, found_layers } => {
                    // Decode one ID per unit rather than cloning and parsing the entire finding at entry.
                    let ids = params["tracks"]
                        .as_array()
                        .filter(|ids| ids.len() >= 2)
                        .ok_or_else(|| CommandError::InvalidParams("`tracks` must list at least two distinct track UUIDs".into()))?;
                    let track_base = query.geometry().lands.len();
                    while *remaining > 0 && *idx < ids.len() {
                        *remaining -= 1;
                        let id = Uuid::deserialize(&ids[*idx]).map_err(|error| CommandError::InvalidParams(format!("tracks: {error}")))?;
                        *idx += 1;
                        if !unique.insert(id) {
                            return Err(CommandError::InvalidParams("`tracks` must list at least two distinct track UUIDs".into()));
                        }
                        if view.arc_tracks().binary_search_by_key(&id, |arc| arc.id).is_ok() {
                            return Err(CommandError::InvalidParams(format!(
                                "arc track {id} is in the parallel-run stretch; only straight tracks are supported for automatic spacing"
                            )));
                        }
                        let index = view
                            .tracks()
                            .binary_search_by_key(&id, |track| track.id)
                            .map_err(|_| CommandError::NotFound(format!("unknown track {id}")))?;
                        let track = &view.tracks()[index];
                        found_layers.insert(track.layer);
                        let name = id.to_string();
                        let object = query
                            .objects()
                            .get(track_base + index)
                            .filter(|object| object.kind == clearance::ObjectKind::Track && object.name == name)
                            .ok_or_else(|| CommandError::Unavailable(format!("track {id} has no copper in the clearance query")))?;
                        let [net] = object.intended_nets[..] else {
                            return Err(CommandError::InvalidParams(format!(
                                "track {id} does not belong to a single resolved net and cannot participate in a parallel-run fix"
                            )));
                        };
                        if seen_nets.insert(net) {
                            found_nets.push(net);
                        }
                    }
                    if *idx >= ids.len() {
                        if found_nets.len() != 2 {
                            return Err(CommandError::InvalidParams(format!(
                                "`tracks` must name tracks belonging to exactly two different nets (found {})",
                                found_nets.len()
                            )));
                        }
                        if found_layers.len() > 2 {
                            return Err(CommandError::InvalidParams(
                                "`tracks` must lie on one copper layer or one pair of neighbouring copper layers".into(),
                            ));
                        }
                        if let Some(explicit) = *explicit_layer
                            && !found_layers.contains(&explicit)
                        {
                            return Err(CommandError::InvalidParams("`layer` does not match the layer of the named tracks".into()));
                        }
                        let nets = std::mem::take(found_nets);
                        let layers = std::mem::take(found_layers);
                        let mut targets = Self::net_targets(params, Vec::new(), nets, *explicit_layer, layers)?;
                        if let Some(resolved) = targets.finish() {
                            return Ok(Some(resolved));
                        }
                        self.phase = RequestResolvePhase::ResolveNets(targets);
                    }
                }
            }
        }
        Ok(None)
    }
}

/// Resumable inspection of the source `PairAnalysis`, charging one unit per evaluation, stretch,
/// and applicable limit so post-analysis setup never scans unbounded arrays in one step.
struct SourceInspectState {
    req: ResolvedRequest,
    analysis: PairAnalysis,
    stage: u8,
    eval_idx: usize,
    stretch_side: usize,
    stretch_idx: usize,
    limit_idx: usize,
    all_targets: BTreeSet<ViolationTarget>,
    target: Option<ViolationTarget>,
    before_length_nm: f64,
    before_gap_nm: f64,
    initial_excess_nm: f64,
    min_violated_gap_nm: i64,
    applicable_gaps: BTreeSet<i64>,
    gap_bands: BTreeSet<i64>,
    preexisting_other_pair: BTreeMap<(usize, ViolationTarget), f64>,
    violated_stretches: [Vec<TrackStretch>; 2],
}

impl SourceInspectState {
    fn new(req: ResolvedRequest, analysis: PairAnalysis) -> Self {
        Self {
            req,
            analysis,
            stage: 0,
            eval_idx: 0,
            stretch_side: 0,
            stretch_idx: 0,
            limit_idx: 0,
            all_targets: BTreeSet::new(),
            target: None,
            before_length_nm: 0.,
            before_gap_nm: f64::INFINITY,
            initial_excess_nm: 0.,
            min_violated_gap_nm: 0,
            applicable_gaps: BTreeSet::new(),
            gap_bands: BTreeSet::new(),
            preexisting_other_pair: BTreeMap::new(),
            violated_stretches: [Vec::new(), Vec::new()],
        }
    }

    fn step(&mut self, view: BoardView<'_>, remaining: &mut usize) -> Result<bool, CommandError> {
        while *remaining > 0 {
            match self.stage {
                0 => {
                    while *remaining > 0 && self.eval_idx < self.analysis.evaluations.len() {
                        *remaining -= 1;
                        let eval = &self.analysis.evaluations[self.eval_idx];
                        self.eval_idx += 1;
                        if eval.violated {
                            self.all_targets.insert(ViolationTarget { layers: eval.limit.layers, layer_ids: eval.layer_ids });
                        }
                    }
                    if self.eval_idx >= self.analysis.evaluations.len() {
                        let target =
                            select_violated_target(view, &self.analysis, &self.all_targets, self.req.explicit_layer, &self.req.track_layers)?;
                        self.target = Some(target);
                        self.eval_idx = 0;
                        self.stretch_side = 0;
                        self.stretch_idx = 0;
                        self.stage = 1;
                    }
                }
                1 => {
                    let target = self.target.ok_or_else(|| CommandError::Unavailable("missing violation target".into()))?;
                    while *remaining > 0 && self.eval_idx < self.analysis.evaluations.len() {
                        let eval = &self.analysis.evaluations[self.eval_idx];
                        if !eval.violated {
                            *remaining -= 1;
                            self.eval_idx += 1;
                            continue;
                        }
                        if eval.limit.layers == target.layers && eval.layer_ids == target.layer_ids {
                            if self.stretch_side == 0 && self.stretch_idx == 0 {
                                self.before_length_nm = self.before_length_nm.max(eval.length_nm);
                                self.before_gap_nm = self.before_gap_nm.min(eval.gap_nm);
                                self.initial_excess_nm = self.initial_excess_nm.max((eval.length_nm - eval.limit.length_nm as f64).max(0.));
                                self.min_violated_gap_nm = self.min_violated_gap_nm.max(eval.limit.gap_nm);
                            }
                            while *remaining > 0 && self.stretch_side < 2 {
                                let list = &eval.stretches[self.stretch_side];
                                if self.stretch_idx < list.len() {
                                    *remaining -= 1;
                                    let stretch = list[self.stretch_idx];
                                    self.stretch_idx += 1;
                                    if stretch.arc_id.is_some() {
                                        return Err(CommandError::InvalidParams(
                                            "arc tracks in parallel-run stretches are not supported for automatic spacing; only straight tracks can be spaced"
                                                .into(),
                                        ));
                                    }
                                    self.violated_stretches[self.stretch_side].push(stretch);
                                } else {
                                    self.stretch_side += 1;
                                    self.stretch_idx = 0;
                                }
                            }
                            if self.stretch_side >= 2 {
                                self.eval_idx += 1;
                                self.stretch_side = 0;
                                self.stretch_idx = 0;
                            }
                        } else {
                            *remaining -= 1;
                            let key = (eval.limit.index, ViolationTarget { layers: eval.limit.layers, layer_ids: eval.layer_ids });
                            self.preexisting_other_pair.insert(key, eval.length_nm);
                            self.eval_idx += 1;
                        }
                    }
                    if self.eval_idx >= self.analysis.evaluations.len() {
                        if !self.before_gap_nm.is_finite() {
                            self.before_gap_nm = 0.;
                        }
                        self.stage = 2;
                    }
                }
                _ => {
                    let target = self.target.ok_or_else(|| CommandError::Unavailable("missing violation target".into()))?;
                    while *remaining > 0 && self.limit_idx < self.analysis.applicable_limits.len() {
                        *remaining -= 1;
                        let limit = self.analysis.applicable_limits[self.limit_idx];
                        self.limit_idx += 1;
                        if limit.layers == target.layers {
                            self.applicable_gaps.insert(limit.gap_nm);
                            if limit.gap_nm >= self.min_violated_gap_nm {
                                self.gap_bands.insert(limit.gap_nm);
                            }
                        }
                    }
                    if self.limit_idx >= self.analysis.applicable_limits.len() {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }
}

/// Unlocked participating track info retained while building per-layer candidate runs.
struct UnlockedEntry {
    track_idx: usize,
    item: usize,
    from: f64,
    to: f64,
    len: f64,
}

enum ChainWork {
    BuildEndpoints {
        idx: usize,
        width_nm: Option<i64>,
        at_point: BTreeMap<(i64, i64), Vec<usize>>,
    },
    FindFreeEnds {
        width_nm: i64,
        at_point: BTreeMap<(i64, i64), Vec<usize>>,
        last_pt: Option<(i64, i64)>,
        free: Vec<Point>,
    },
    WalkChain {
        start: Point,
        end: Point,
        width_nm: i64,
        total_len: f64,
        at_point: BTreeMap<(i64, i64), Vec<usize>>,
        visited: BTreeSet<usize>,
        order: Vec<Uuid>,
        point: Point,
    },
    Project {
        order: Vec<Uuid>,
        start: Point,
        end: Point,
        width_nm: i64,
        total_len: f64,
        proj_idx: usize,
        f_min: f64,
        f_max: f64,
        items: BTreeSet<usize>,
    },
}

struct LayerRunWork {
    layer: Uuid,
    unlocked: Vec<UnlockedEntry>,
    chain: Option<Box<ChainWork>>,
    single_idx: usize,
}

enum CandidateRunsPhase {
    AccumulateStretches {
        stretch_idx: usize,
        per_track: BTreeMap<Uuid, (usize, f64, f64, f64)>,
    },
    ClassifyTracks {
        entries: std::collections::btree_map::IntoIter<Uuid, (usize, f64, f64, f64)>,
        target_layers: Vec<Uuid>,
        by_layer: BTreeMap<Uuid, Vec<UnlockedEntry>>,
        locked_layers: BTreeSet<Uuid>,
        first_locked: Option<Uuid>,
    },
    ProcessLayers {
        target_layers: IntoIter<Uuid>,
        by_layer: BTreeMap<Uuid, Vec<UnlockedEntry>>,
        locked_layers: BTreeSet<Uuid>,
        runs: Vec<StraightRun>,
        top_singles: Vec<(f64, Uuid, StraightRun)>,
        layer_work: Option<LayerRunWork>,
    },
}

struct CandidateRunsBuilder {
    target: ViolationTarget,
    phase: CandidateRunsPhase,
}

impl CandidateRunsBuilder {
    fn new(target: ViolationTarget) -> Self {
        Self { target, phase: CandidateRunsPhase::AccumulateStretches { stretch_idx: 0, per_track: BTreeMap::new() } }
    }

    fn step(&mut self, view: BoardView<'_>, stretches: &[TrackStretch], remaining: &mut usize) -> Result<Option<Vec<StraightRun>>, CommandError> {
        let tracks = view.tracks();
        while *remaining > 0 {
            match &mut self.phase {
                CandidateRunsPhase::AccumulateStretches { stretch_idx, per_track } => {
                    while *remaining > 0 && *stretch_idx < stretches.len() {
                        *remaining -= 1;
                        let stretch = stretches[*stretch_idx];
                        *stretch_idx += 1;
                        let Some(track_id) = stretch.track_id else {
                            return Err(CommandError::InvalidParams(
                                "arc tracks in parallel-run stretches are not supported for automatic spacing; only straight tracks can be spaced"
                                    .into(),
                            ));
                        };
                        let entry = per_track.entry(track_id).or_insert((stretch.item, stretch.span[0], stretch.span[1], 0.));
                        entry.1 = entry.1.min(stretch.span[0]);
                        entry.2 = entry.2.max(stretch.span[1]);
                        entry.3 += (stretch.span[1] - stretch.span[0]).max(0.);
                    }
                    if *stretch_idx >= stretches.len() {
                        if per_track.is_empty() {
                            return Err(CommandError::InvalidParams("no straight track stretch was found to move".into()));
                        }
                        let entries = std::mem::take(per_track).into_iter();
                        let target_layers = match self.target.layers {
                            ParallelLayers::Same => vec![self.target.layer_ids[0]],
                            ParallelLayers::Neighboring => vec![self.target.layer_ids[0], self.target.layer_ids[1]],
                        };
                        self.phase = CandidateRunsPhase::ClassifyTracks {
                            entries,
                            target_layers,
                            by_layer: BTreeMap::new(),
                            locked_layers: BTreeSet::new(),
                            first_locked: None,
                        };
                    }
                }
                CandidateRunsPhase::ClassifyTracks { entries, target_layers, by_layer, locked_layers, first_locked } => {
                    while *remaining > 0 {
                        let Some((id, (item, from, to, len))) = entries.next() else {
                            if by_layer.is_empty() {
                                if let Some(id) = *first_locked {
                                    return Err(locks::locked("Track", id));
                                }
                                return Err(CommandError::InvalidParams("no unlocked straight track on the violated layer was found to move".into()));
                            }
                            let target_layers = std::mem::take(target_layers);
                            let by_layer = std::mem::take(by_layer);
                            let locked_layers = std::mem::take(locked_layers);
                            self.phase = CandidateRunsPhase::ProcessLayers {
                                target_layers: target_layers.into_iter(),
                                by_layer,
                                locked_layers,
                                runs: Vec::new(),
                                top_singles: Vec::with_capacity(MAX_CANDIDATE_RUNS + 1),
                                layer_work: None,
                            };
                            break;
                        };
                        *remaining -= 1;
                        let track_idx =
                            tracks.binary_search_by_key(&id, |t| t.id).map_err(|_| CommandError::NotFound(format!("unknown track {id}")))?;
                        let track = &tracks[track_idx];
                        if !target_layers.contains(&track.layer) {
                            continue;
                        }
                        if track.locked {
                            first_locked.get_or_insert(track.id);
                            locked_layers.insert(track.layer);
                            continue;
                        }
                        by_layer.entry(track.layer).or_default().push(UnlockedEntry { track_idx, item, from, to, len });
                    }
                }
                CandidateRunsPhase::ProcessLayers { target_layers, by_layer, locked_layers, runs, top_singles, layer_work } => {
                    if let Some(work) = layer_work.as_mut() {
                        if let Some(chain) = work.chain.as_deref_mut() {
                            let mut clear_chain = false;
                            match chain {
                                ChainWork::BuildEndpoints { idx, width_nm, at_point } => {
                                    while *remaining > 0 && *idx < work.unlocked.len() {
                                        *remaining -= 1;
                                        let pos = *idx;
                                        *idx += 1;
                                        let track = &tracks[work.unlocked[pos].track_idx];
                                        match *width_nm {
                                            None => *width_nm = Some(track.width_nm),
                                            Some(w) if w != track.width_nm => {
                                                clear_chain = true;
                                                break;
                                            }
                                            Some(_) => {}
                                        }
                                        for pt in [track.start, track.end] {
                                            let touching = at_point.entry((pt.x_nm, pt.y_nm)).or_default();
                                            touching.push(pos);
                                            if touching.len() > 2 {
                                                clear_chain = true;
                                                break;
                                            }
                                        }
                                        if clear_chain {
                                            break;
                                        }
                                    }
                                    if !clear_chain && *idx >= work.unlocked.len() {
                                        if let Some(width_nm) = *width_nm {
                                            let at_point = std::mem::take(at_point);
                                            *chain = ChainWork::FindFreeEnds { width_nm, at_point, last_pt: None, free: Vec::new() };
                                        } else {
                                            clear_chain = true;
                                        }
                                    }
                                }
                                ChainWork::FindFreeEnds { width_nm, at_point, last_pt, free } => {
                                    while *remaining > 0 {
                                        let next = match *last_pt {
                                            None => at_point.first_key_value().map(|(&k, v)| (k, v.len())),
                                            Some(prev) => at_point
                                                .range((std::ops::Bound::Excluded(prev), std::ops::Bound::Unbounded))
                                                .next()
                                                .map(|(&k, v)| (k, v.len())),
                                        };
                                        let Some(((x_nm, y_nm), deg)) = next else {
                                            if free.len() == 2 {
                                                let (start, end) = (free[0], free[1]);
                                                let total_len = dist_nm(start, end);
                                                if total_len > 1. {
                                                    let at_point = std::mem::take(at_point);
                                                    let width_nm = *width_nm;
                                                    *chain = ChainWork::WalkChain {
                                                        start,
                                                        end,
                                                        width_nm,
                                                        total_len,
                                                        at_point,
                                                        visited: BTreeSet::new(),
                                                        order: Vec::with_capacity(work.unlocked.len()),
                                                        point: start,
                                                    };
                                                } else {
                                                    clear_chain = true;
                                                }
                                            } else {
                                                clear_chain = true;
                                            }
                                            break;
                                        };
                                        *remaining -= 1;
                                        *last_pt = Some((x_nm, y_nm));
                                        if deg == 1 {
                                            free.push(Point { x_nm, y_nm });
                                            if free.len() > 2 {
                                                clear_chain = true;
                                                break;
                                            }
                                        }
                                    }
                                }
                                ChainWork::WalkChain { start, end, width_nm, total_len, at_point, visited, order, point } => {
                                    while *remaining > 0 {
                                        *remaining -= 1;
                                        let next = at_point
                                            .get(&(point.x_nm, point.y_nm))
                                            .and_then(|touching| touching.iter().copied().find(|i| !visited.contains(i)));
                                        if let Some(next) = next {
                                            visited.insert(next);
                                            let track = &tracks[work.unlocked[next].track_idx];
                                            if cross_i128(*start, *end, track.start) != 0 || cross_i128(*start, *end, track.end) != 0 {
                                                clear_chain = true;
                                                break;
                                            }
                                            order.push(track.id);
                                            *point = if track.start == *point { track.end } else { track.start };
                                        } else {
                                            if order.len() != work.unlocked.len() {
                                                clear_chain = true;
                                            } else {
                                                let order = std::mem::take(order);
                                                let (start, end, width_nm, total_len) = (*start, *end, *width_nm, *total_len);
                                                *chain = ChainWork::Project {
                                                    order,
                                                    start,
                                                    end,
                                                    width_nm,
                                                    total_len,
                                                    proj_idx: 0,
                                                    f_min: f64::INFINITY,
                                                    f_max: f64::NEG_INFINITY,
                                                    items: BTreeSet::new(),
                                                };
                                            }
                                            break;
                                        }
                                    }
                                }
                                ChainWork::Project { order, start, end, width_nm, total_len, proj_idx, f_min, f_max, items } => {
                                    let u = unit_dir(*start, *end);
                                    while *remaining > 0 && *proj_idx < work.unlocked.len() {
                                        *remaining -= 1;
                                        let entry = &work.unlocked[*proj_idx];
                                        *proj_idx += 1;
                                        items.insert(entry.item);
                                        let track = &tracks[entry.track_idx];
                                        let tu = unit_dir(track.start, track.end);
                                        for s in [entry.from, entry.to] {
                                            let px = track.start.x_nm as f64 + tu[0] * s;
                                            let py = track.start.y_nm as f64 + tu[1] * s;
                                            let proj = (px - start.x_nm as f64) * u[0] + (py - start.y_nm as f64) * u[1];
                                            *f_min = f_min.min(proj);
                                            *f_max = f_max.max(proj);
                                        }
                                    }
                                    if *proj_idx >= work.unlocked.len() {
                                        let f_min = f_min.clamp(0., *total_len);
                                        let f_max = f_max.clamp(f_min, *total_len);
                                        runs.push(StraightRun {
                                            tracks: std::mem::take(order),
                                            items: std::mem::take(items),
                                            start: *start,
                                            end: *end,
                                            width_nm: *width_nm,
                                            layer: work.layer,
                                            facing_span: [f_min, f_max],
                                            length_nm: *total_len,
                                        });
                                        clear_chain = true;
                                    }
                                }
                            }
                            if clear_chain {
                                work.chain = None;
                            }
                        } else if work.single_idx < work.unlocked.len() {
                            while *remaining > 0 && work.single_idx < work.unlocked.len() {
                                *remaining -= 1;
                                let entry = &work.unlocked[work.single_idx];
                                work.single_idx += 1;
                                let track = &tracks[entry.track_idx];
                                let len = dist_nm(track.start, track.end);
                                if len <= 1. {
                                    continue;
                                }
                                let f_min = entry.from.clamp(0., len);
                                let f_max = entry.to.clamp(f_min, len);
                                insert_top_single(
                                    top_singles,
                                    (
                                        entry.len,
                                        track.id,
                                        StraightRun {
                                            tracks: vec![track.id],
                                            items: BTreeSet::from([entry.item]),
                                            start: track.start,
                                            end: track.end,
                                            width_nm: track.width_nm,
                                            layer: work.layer,
                                            facing_span: [f_min, f_max],
                                            length_nm: len,
                                        },
                                    ),
                                );
                            }
                        } else {
                            *layer_work = None;
                        }
                    } else if let Some(layer) = target_layers.next() {
                        *remaining -= 1;
                        let Some(unlocked) = by_layer.remove(&layer) else { continue };
                        let chain = (!locked_layers.contains(&layer) && unlocked.len() > 1)
                            .then(|| Box::new(ChainWork::BuildEndpoints { idx: 0, width_nm: None, at_point: BTreeMap::new() }));
                        *layer_work = Some(LayerRunWork { layer, unlocked, chain, single_idx: 0 });
                    } else {
                        let keep = MAX_CANDIDATE_RUNS.saturating_sub(runs.len());
                        let mut out = std::mem::take(runs);
                        out.extend(std::mem::take(top_singles).into_iter().take(keep).map(|(_, _, run)| run));
                        return Ok(Some(out));
                    }
                }
            }
        }
        Ok(None)
    }
}

/// Resumable monotonic-jog gap scan across `SpaceCheckWork::run_contours`.
struct MonotonicCheck {
    decision: clearance::Decision,
    contour_idx: usize,
    min_orig_gap: Option<f64>,
}

/// Resumable candidate-space check over a `JogPath`'s moved segments and probe decisions.
struct SpaceCheckWork {
    jog: JogPath,
    move_len: f64,
    seg_idx: usize,
    run_contours: Vec<PadContour>,
    contours_done: bool,
    last_item: Option<usize>,
    decisions: Option<IntoIter<clearance::Decision>>,
    monotonic_check: Option<MonotonicCheck>,
    is_jog: bool,
}

impl SpaceCheckWork {
    fn new(jog: JogPath, move_len: f64, run: &StraightRun) -> Self {
        Self {
            jog,
            move_len,
            seg_idx: 0,
            run_contours: Vec::with_capacity(run.items.len()),
            contours_done: false,
            last_item: None,
            decisions: None,
            monotonic_check: None,
            is_jog: false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn step(
        &mut self,
        view: BoardView<'_>,
        query: &ClearanceQuery,
        outline: &drc::Outline,
        run: &StraightRun,
        mover_net: usize,
        other_net: usize,
        same_layer_target: bool,
        remaining: &mut usize,
    ) -> Result<bool, CommandError> {
        while *remaining > 0 {
            if !self.contours_done {
                let next = match self.last_item {
                    None => run.items.first().copied(),
                    Some(prev) => run.items.range((std::ops::Bound::Excluded(prev), std::ops::Bound::Unbounded)).next().copied(),
                };
                if let Some(idx) = next {
                    *remaining -= 1;
                    self.last_item = Some(idx);
                    if let Some(obj) = query.objects().get(idx) {
                        self.run_contours.push(obj.contour.clone());
                    }
                    continue;
                }
                self.contours_done = true;
            }
            if let Some(check) = self.monotonic_check.as_mut() {
                if check.contour_idx < self.run_contours.len() {
                    *remaining -= 1;
                    let object = &query.objects()[check.decision.second];
                    let gap = self.run_contours[check.contour_idx].gap(&object.contour);
                    check.min_orig_gap = Some(check.min_orig_gap.map_or(gap, |cur| cur.min(gap)));
                    check.contour_idx += 1;
                    continue;
                }
                if let Some(done) = self.monotonic_check.take()
                    && !done.min_orig_gap.is_some_and(|orig| done.decision.gap_nm + 1. >= orig)
                {
                    let object = &query.objects()[done.decision.second];
                    return Err(CommandError::InvalidParams(format!(
                        "no room to space track {} outward: the moved path would {}, inside the {} nm clearance",
                        run.tracks[0],
                        tune::approach(done.decision.gap_nm, &tune::describe(view, object)),
                        done.decision.clearance_nm
                    )));
                }
                continue;
            }
            if let Some(decisions) = self.decisions.as_mut() {
                if let Some(decision) = decisions.next() {
                    *remaining -= 1;
                    let object = &query.objects()[decision.second];
                    if decision.conflicting_nets {
                        return Err(CommandError::InvalidParams(format!(
                            "no room to space track {} outward: the moved path would {}",
                            run.tracks[0],
                            tune::approach(decision.gap_nm, &tune::describe(view, object))
                        )));
                    }
                    if decision.clearance_violation {
                        if same_layer_target && self.is_jog && object.intended_nets.as_slice() == [other_net] {
                            self.monotonic_check = Some(MonotonicCheck { decision, contour_idx: 0, min_orig_gap: None });
                            continue;
                        }
                        return Err(CommandError::InvalidParams(format!(
                            "no room to space track {} outward: the moved path would {}, inside the {} nm clearance",
                            run.tracks[0],
                            tune::approach(decision.gap_nm, &tune::describe(view, object)),
                            decision.clearance_nm
                        )));
                    }
                    continue;
                }
                self.decisions = None;
            }
            if self.seg_idx >= self.jog.roles.len() {
                return Ok(true);
            }
            let role = self.jog.roles[self.seg_idx];
            let pair = [self.jog.points[self.seg_idx], self.jog.points[self.seg_idx + 1]];
            self.seg_idx += 1;
            if role == SegmentRole::Unmoved {
                continue;
            }
            *remaining -= 1;
            let contour = PadContour::capsule(pair[0], pair[1], run.width_nm as f64 / 2.);
            if let Some(area) = query.authority().restricted_area(&contour, &[run.layer], Restriction::Tracks, &[mover_net])? {
                return Err(CommandError::InvalidParams(format!("spacing track {} outward would enter restricted rule area {area}", run.tracks[0])));
            }
            let is_jog = role == SegmentRole::Jog;
            let probe = query.probe_membership_excluding(&contour, &[run.layer], &[mover_net], |idx| run.items.contains(&idx))?;
            let base_rules = query.authority().rules().values;
            let edge_clearance = probe.probe_rules.as_ref().map_or(base_rules, |applied| applied.hard_values(base_rules)).edge_clearance_nm;
            if !outline.allows_copper(&contour, edge_clearance) {
                return Err(CommandError::InvalidParams(format!(
                    "spacing track {} outward would leave the board or come within the {edge_clearance} nm edge clearance",
                    run.tracks[0]
                )));
            }
            self.is_jog = is_jog;
            self.decisions = Some(probe.decisions.into_iter());
        }
        Ok(false)
    }
}

/// Per-mover candidate data computed once per mover side (at most 2) before searching across gap
/// bands.
struct SideCandidates {
    mover_net: usize,
    other_net: usize,
    other_track_ids: BTreeSet<Uuid>,
    runs: Vec<StraightRun>,
    preexisting_others: NetViolations,
}

enum ShiftPrepPhase {
    Base { idx: usize, needed: f64, any: bool },
    Nudge { shift_nm: i64, step: i64, idx: usize, achieved: f64 },
}

/// Encode a checked chain incrementally. Both the edit and the report own their track lists,
/// so neither starting verification nor returning the plan needs to copy the full chain.
struct ReadyJog {
    shift_nm: i64,
    jog: JogPath,
    move_len: f64,
    replace_tracks: Vec<Value>,
    report_tracks: Vec<Value>,
}

enum RunPrepPhase {
    CollectOthers {
        last_id: Option<Uuid>,
        other_indices: Vec<usize>,
        signed_sum: f64,
        weight_sum: f64,
    },
    Ready {
        other_indices: Vec<usize>,
        normals: Vec<[f64; 2]>,
        normal_idx: usize,
        shift: Option<(i64, i64)>,
        shift_prep: Option<ShiftPrepPhase>,
        space_check: Option<Box<SpaceCheckWork>>,
        ready_jog: Option<Box<ReadyJog>>,
        anchor_idx: usize,
        growth_step: usize,
        target_offset_len: f64,
        last_move_len: f64,
    },
}

/// Active candidate-run position for one mover side, retained across budgeted steps so movers
/// can be interleaved fairly within each gap band without unbudgeted opposing-track loops.
struct ActiveRunCursor {
    target_gap_nm: i64,
    phase: RunPrepPhase,
}

struct SideCursor {
    band_idx: usize,
    run_idx: usize,
    active: Option<ActiveRunCursor>,
    exhausted: bool,
}

impl SideCursor {
    fn new(gap_bands_len: usize, runs_len: usize) -> Self {
        Self { band_idx: 0, run_idx: 0, active: None, exhausted: gap_bands_len == 0 || runs_len == 0 }
    }

    fn advance_run(&mut self, gap_bands_len: usize, runs_len: usize) {
        self.active = None;
        self.run_idx += 1;
        if self.run_idx >= runs_len {
            self.run_idx = 0;
            self.band_idx += 1;
            if self.band_idx >= gap_bands_len {
                self.exhausted = true;
            }
        }
    }

    fn advance_anchor(&mut self, gap_bands_len: usize, runs_len: usize, initial_excess_nm: f64) {
        let Some(active) = &mut self.active else {
            self.advance_run(gap_bands_len, runs_len);
            return;
        };
        let RunPrepPhase::Ready {
            normals, normal_idx, shift, shift_prep, space_check, ready_jog, anchor_idx, growth_step, target_offset_len, ..
        } = &mut active.phase
        else {
            self.advance_run(gap_bands_len, runs_len);
            return;
        };
        *space_check = None;
        *ready_jog = None;
        *growth_step = 0;
        *target_offset_len = initial_excess_nm.max(1.);
        *anchor_idx += 1;
        if *anchor_idx >= 2 {
            *anchor_idx = 0;
            *normal_idx += 1;
            *shift = None;
            *shift_prep = None;
            if *normal_idx >= normals.len() {
                self.advance_run(gap_bands_len, runs_len);
            }
        }
    }
}

/// In-flight verification of one candidate `replace_track_path` edit, stepped within `budget`.
enum ActiveVerifyPhase {
    Contacts {
        candidate: Option<Box<Project>>,
        contacts: Box<replace_path::ContactCheck>,
    },
    CandidateQuery {
        candidate: Arc<Project>,
        prep: Box<clearance::preparation::Preparation>,
    },
    AnalyzePair {
        candidate: Arc<Project>,
        cand_query: Arc<ClearanceQuery>,
        stepper: Box<PairAnalysisStepper>,
    },
    InspectPairAfter {
        candidate: Arc<Project>,
        cand_query: Arc<ClearanceQuery>,
        evaluations: IntoIter<LimitEvaluation>,
        max_excess: Option<f64>,
        after_length_nm: f64,
        after_gap_nm: Option<f64>,
        other_pair_regression: Option<ParallelLayers>,
    },
    CheckThirdNets {
        candidate: Arc<Project>,
        cand_query: Arc<ClearanceQuery>,
        after_length_nm: f64,
        after_gap_nm: Option<f64>,
        stepper: Box<NetViolationsStepper>,
    },
    InspectThirdNetsAfter {
        after_length_nm: f64,
        after_gap_nm: Option<f64>,
        after_others: NetViolations,
    },
}

struct ActiveVerify {
    side_idx: usize,
    run_idx: usize,
    target_gap_nm: i64,
    shift_nm: i64,
    at_gap_length_nm: i64,
    points: Vec<Point>,
    replace: Value,
    report_tracks: Vec<Value>,
    phase: ActiveVerifyPhase,
}

enum PendingSidePhase {
    CollectOtherIds { stretch_idx: usize, ids: BTreeSet<Uuid> },
    BuildRuns { other_track_ids: BTreeSet<Uuid>, builder: CandidateRunsBuilder },
    BaselineThirdNets { other_track_ids: BTreeSet<Uuid>, runs: Vec<StraightRun>, stepper: Box<NetViolationsStepper> },
}

struct PendingSideSetup {
    mover_side: usize,
    mover_net: usize,
    other_net: usize,
    phase: PendingSidePhase,
}

struct SideSetupState {
    req: ResolvedRequest,
    target: ViolationTarget,
    before_length_nm: f64,
    before_gap_nm: f64,
    initial_excess_nm: f64,
    applicable_gaps: Vec<i64>,
    preexisting_other_pair: BTreeMap<(usize, ViolationTarget), f64>,
    gap_bands: Vec<i64>,
    mover_sides: Vec<usize>,
    violated_stretches: [Vec<TrackStretch>; 2],
    side_pos: usize,
    pending: Option<Box<PendingSideSetup>>,
    sides: Vec<SideCandidates>,
    first_error: Option<CommandError>,
}

struct SearchState {
    req: ResolvedRequest,
    target: ViolationTarget,
    before_length_nm: f64,
    before_gap_nm: f64,
    initial_excess_nm: f64,
    applicable_gaps: Vec<i64>,
    preexisting_other_pair: BTreeMap<(usize, ViolationTarget), f64>,
    gap_bands: Vec<i64>,
    sides: Vec<SideCandidates>,
    cursors: Vec<SideCursor>,
    /// Global active gap-band index: movers alternate within `current_band` and never jump ahead
    /// to a wider band until every mover has finished `current_band`.
    current_band: usize,
    next_side: usize,
    verify_trials: usize,
    first_error: Option<CommandError>,
    verifying: Option<Box<ActiveVerify>>,
    /// Board outline shared by every candidate's space check, built once before the first one.
    outline: Option<drc::Outline>,
}

impl SearchState {
    fn record_error(&mut self, error: CommandError) {
        if self.first_error.is_none() {
            self.first_error = Some(error);
        }
    }

    fn build_plan(&self, view: BoardView<'_>, active: ActiveVerify, after_length_nm: f64, after_gap_nm: Option<f64>) -> tune::TunePlan {
        let side = &self.sides[active.side_idx];
        let run = &side.runs[active.run_idx];
        let net_name = |net: usize| view.net_membership_name(net).unwrap_or_default();
        let layer_name =
            |id: Uuid| view.setup().and_then(|setup| setup.layers().iter().find(|l| l.id == id)).map_or_else(String::new, |l| l.name.clone());
        let (layers_mode, violation_layers) = match self.target.layers {
            ParallelLayers::Same => ("same", vec![self.target.layer_ids[0]]),
            ParallelLayers::Neighboring => ("neighboring", vec![self.target.layer_ids[0], self.target.layer_ids[1]]),
        };
        let mut report = json!({
            "dry_run": self.req.dry_run,
            "proposal": {
                "net": {"net": side.mover_net, "name": net_name(side.mover_net)},
                "other_net": {"net": side.other_net, "name": net_name(side.other_net)},
                "layer": run.layer,
                "layer_name": layer_name(run.layer),
                "layers": layers_mode,
                "violation_layers": violation_layers,
                "points": active.points,
                "moved_length_nm": active.at_gap_length_nm,
                "offset_nm": active.shift_nm,
                "target_gap_nm": active.target_gap_nm,
                "gap_bands_nm": self.applicable_gaps,
                "before": {
                    "length_nm": self.before_length_nm.round() as i64,
                    "gap_nm": self.before_gap_nm.round() as i64,
                },
                "after": {
                    "length_nm": after_length_nm.round() as i64,
                    "gap_nm": after_gap_nm.map(|g| g.round() as i64),
                    "passes": true,
                },
            },
        });
        report["proposal"]["tracks"] = Value::Array(active.report_tracks);
        tune::TunePlan { replace: active.replace, report }
    }
}

enum PlannerState {
    ResolveRequest(Box<RequestResolver>),
    AnalyzeSourcePair { req: ResolvedRequest, stepper: Box<PairAnalysisStepper> },
    InspectSource(Box<SourceInspectState>),
    PrepareSides(Box<SideSetupState>),
    Search(Box<SearchState>),
    Done,
}

/// Resumable parallel-run spacing planner owned by [`super::CopperEditJob`]. Advances request
/// resolution, source pair analysis, per-mover candidate setup and third-net baselines,
/// band-ordered interleaved candidate search, candidate geometry projection, and candidate
/// verification within `min(budget, PAIR_ANALYSIS_CANCEL_BATCH)` bounded units per step so hosts
/// can cancel or report progress between calls.
pub(crate) struct Planner {
    source: crate::board::work::Source,
    query: Arc<ClearanceQuery>,
    params: Arc<Value>,
    completed: usize,
    state: PlannerState,
}

impl Planner {
    pub(crate) fn new(source: crate::board::work::Source, query: Arc<ClearanceQuery>, params: Arc<Value>) -> Self {
        Self { source, query, params, completed: 0, state: PlannerState::ResolveRequest(Box::new(RequestResolver::new())) }
    }

    pub(crate) fn completed(&self) -> usize {
        self.completed
    }

    pub(crate) fn step(&mut self, budget: usize, canceled: &AtomicBool) -> Result<Option<tune::TunePlan>, CommandError> {
        if budget == 0 {
            return Ok(None);
        }
        check_canceled(canceled)?;
        // Enforce the documented cancellation batch even when callers pass `usize::MAX`.
        let step_budget = budget.min(drc::parallel::PAIR_ANALYSIS_CANCEL_BATCH);
        let view = self.source.snapshot.board_view(self.source.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        match &mut self.state {
            PlannerState::ResolveRequest(resolver) => {
                let mut remaining = step_budget;
                let resolved = resolver.step(&self.source.snapshot, view, &self.query, &self.params, &mut remaining)?;
                self.completed = self.completed.saturating_add(step_budget - remaining);
                if let Some(req) = resolved {
                    let nets = req.nets;
                    self.state = PlannerState::AnalyzeSourcePair { req, stepper: Box::new(PairAnalysisStepper::new(nets)) };
                }
                Ok(None)
            }
            PlannerState::AnalyzeSourcePair { req, stepper } => {
                let Some(analysis) = stepper.step(
                    view,
                    self.query.geometry(),
                    self.query.authority().class_rules(),
                    &self.source.effective.parallel_runs,
                    step_budget,
                ) else {
                    self.completed = self.completed.saturating_add(step_budget);
                    return Ok(None);
                };
                self.completed = self.completed.saturating_add(1);
                let req_owned = ResolvedRequest {
                    nets: req.nets,
                    explicit_layer: req.explicit_layer,
                    track_layers: std::mem::take(&mut req.track_layers),
                    move_side: req.move_side,
                    dry_run: req.dry_run,
                };
                self.state = PlannerState::InspectSource(Box::new(SourceInspectState::new(req_owned, analysis)));
                Ok(None)
            }
            PlannerState::InspectSource(inspect) => {
                let mut remaining = step_budget;
                let done = inspect.step(view, &mut remaining)?;
                self.completed = self.completed.saturating_add(step_budget - remaining);
                if !done {
                    return Ok(None);
                }
                let PlannerState::InspectSource(inspect) = std::mem::replace(&mut self.state, PlannerState::Done) else {
                    return Ok(None);
                };
                let mover_sides = match inspect.req.move_side {
                    Some(side) => vec![side],
                    None => vec![0, 1],
                };
                self.state = PlannerState::PrepareSides(Box::new(SideSetupState {
                    req: inspect.req,
                    target: inspect.target.ok_or_else(|| CommandError::Unavailable("missing violation target".into()))?,
                    before_length_nm: inspect.before_length_nm,
                    before_gap_nm: inspect.before_gap_nm,
                    initial_excess_nm: inspect.initial_excess_nm,
                    applicable_gaps: inspect.applicable_gaps.into_iter().collect(),
                    preexisting_other_pair: inspect.preexisting_other_pair,
                    gap_bands: inspect.gap_bands.into_iter().collect(),
                    mover_sides,
                    violated_stretches: inspect.violated_stretches,
                    side_pos: 0,
                    pending: None,
                    sides: Vec::new(),
                    first_error: None,
                }));
                Ok(None)
            }
            PlannerState::PrepareSides(setup) => {
                let mut remaining = step_budget;
                if let Some(mut pending) = setup.pending.take() {
                    let mut keep_pending = true;
                    match &mut pending.phase {
                        PendingSidePhase::CollectOtherIds { stretch_idx, ids } => {
                            let stretches = &setup.violated_stretches[1 - pending.mover_side];
                            while remaining > 0 && *stretch_idx < stretches.len() {
                                remaining -= 1;
                                if let Some(track_id) = stretches[*stretch_idx].track_id {
                                    ids.insert(track_id);
                                }
                                *stretch_idx += 1;
                            }
                            if *stretch_idx >= stretches.len() {
                                let other_track_ids = std::mem::take(ids);
                                pending.phase = PendingSidePhase::BuildRuns { other_track_ids, builder: CandidateRunsBuilder::new(setup.target) };
                            }
                        }
                        PendingSidePhase::BuildRuns { other_track_ids, builder } => {
                            match builder.step(view, &setup.violated_stretches[pending.mover_side], &mut remaining) {
                                Ok(Some(runs)) => {
                                    let other_track_ids = std::mem::take(other_track_ids);
                                    pending.phase = PendingSidePhase::BaselineThirdNets {
                                        other_track_ids,
                                        runs,
                                        stepper: Box::new(NetViolationsStepper::new(pending.mover_net, pending.other_net)),
                                    };
                                }
                                Ok(None) => {}
                                Err(error) => {
                                    if setup.first_error.is_none() {
                                        setup.first_error = Some(error);
                                    }
                                    setup.side_pos += 1;
                                    keep_pending = false;
                                }
                            }
                        }
                        PendingSidePhase::BaselineThirdNets { other_track_ids, runs, stepper } => {
                            if let Some(preexisting_others) = stepper.step(
                                view,
                                self.query.geometry(),
                                self.query.authority().class_rules(),
                                &self.source.effective.parallel_runs,
                                remaining,
                            ) {
                                setup.sides.push(SideCandidates {
                                    mover_net: pending.mover_net,
                                    other_net: pending.other_net,
                                    other_track_ids: std::mem::take(other_track_ids),
                                    runs: std::mem::take(runs),
                                    preexisting_others,
                                });
                                setup.side_pos += 1;
                                keep_pending = false;
                            }
                            remaining = 0;
                        }
                    }
                    if keep_pending {
                        setup.pending = Some(pending);
                    }
                    self.completed = self.completed.saturating_add((step_budget - remaining).max(1));
                    return Ok(None);
                }
                if setup.side_pos < setup.mover_sides.len() {
                    let mover_side = setup.mover_sides[setup.side_pos];
                    let mover_net = setup.req.nets[mover_side];
                    let other_net = setup.req.nets[1 - mover_side];
                    setup.pending = Some(Box::new(PendingSideSetup {
                        mover_side,
                        mover_net,
                        other_net,
                        phase: PendingSidePhase::CollectOtherIds { stretch_idx: 0, ids: BTreeSet::new() },
                    }));
                    self.completed = self.completed.saturating_add(1);
                    return Ok(None);
                }
                let PlannerState::PrepareSides(setup) = std::mem::replace(&mut self.state, PlannerState::Done) else {
                    return Ok(None);
                };
                let cursors: Vec<SideCursor> = setup.sides.iter().map(|side| SideCursor::new(setup.gap_bands.len(), side.runs.len())).collect();
                self.state = PlannerState::Search(Box::new(SearchState {
                    req: setup.req,
                    target: setup.target,
                    before_length_nm: setup.before_length_nm,
                    before_gap_nm: setup.before_gap_nm,
                    initial_excess_nm: setup.initial_excess_nm,
                    applicable_gaps: setup.applicable_gaps,
                    preexisting_other_pair: setup.preexisting_other_pair,
                    gap_bands: setup.gap_bands,
                    sides: setup.sides,
                    cursors,
                    current_band: 0,
                    next_side: 0,
                    verify_trials: 0,
                    first_error: setup.first_error,
                    verifying: None,
                    outline: None,
                }));
                Ok(None)
            }
            PlannerState::Search(search) => {
                let mut env = PlannerEnv { source: &self.source, query: &self.query, params: &self.params, completed: &mut self.completed };
                if let Some(mut active) = search.verifying.take() {
                    match Self::step_verify(&mut env, view, search, &mut active, step_budget, canceled)? {
                        VerifyStep::Pending => {
                            search.verifying = Some(active);
                            return Ok(None);
                        }
                        VerifyStep::Finished => return Ok(None),
                        VerifyStep::Passed(after_length_nm, after_gap_nm) => {
                            let plan = search.build_plan(view, *active, after_length_nm, after_gap_nm);
                            self.state = PlannerState::Done;
                            return Ok(Some(plan));
                        }
                    }
                }
                Self::step_select_candidate(&mut env, view, search, step_budget, canceled)
            }
            PlannerState::Done => Ok(None),
        }
    }

    fn step_verify(
        env: &mut PlannerEnv<'_>,
        view: BoardView<'_>,
        search: &mut SearchState,
        active: &mut ActiveVerify,
        budget: usize,
        canceled: &AtomicBool,
    ) -> Result<VerifyStep, CommandError> {
        let gap_bands_len = search.gap_bands.len();
        let runs_len = search.sides[active.side_idx].runs.len();
        match &mut active.phase {
            ActiveVerifyPhase::Contacts { candidate, contacts } => match contacts.step(view, &env.query.geometry().lands, budget) {
                Ok(false) => {
                    *env.completed = env.completed.saturating_add(budget);
                    Ok(VerifyStep::Pending)
                }
                Ok(true) => {
                    *env.completed = env.completed.saturating_add(1);
                    let candidate =
                        Arc::new(*candidate.take().ok_or_else(|| CommandError::Unavailable("spacing candidate produced no board".into()))?);
                    let mut cand_source = env.source.clone();
                    cand_source.snapshot = candidate.clone();
                    let prep = Box::new(clearance::preparation::Preparation::new(cand_source));
                    active.phase = ActiveVerifyPhase::CandidateQuery { candidate, prep };
                    Ok(VerifyStep::Pending)
                }
                Err(error) => {
                    check_canceled(canceled)?;
                    search.record_error(error);
                    search.cursors[active.side_idx].advance_anchor(gap_bands_len, runs_len, search.initial_excess_nm);
                    Ok(VerifyStep::Finished)
                }
            },
            ActiveVerifyPhase::CandidateQuery { candidate, prep } => match prep.step(budget) {
                Ok(None) => {
                    *env.completed = env.completed.saturating_add(budget);
                    Ok(VerifyStep::Pending)
                }
                Ok(Some(cand_query)) => {
                    *env.completed = env.completed.saturating_add(1);
                    let candidate = candidate.clone();
                    active.phase =
                        ActiveVerifyPhase::AnalyzePair { candidate, cand_query, stepper: Box::new(PairAnalysisStepper::new(search.req.nets)) };
                    Ok(VerifyStep::Pending)
                }
                Err(error) => {
                    check_canceled(canceled)?;
                    search.record_error(error);
                    search.cursors[active.side_idx].advance_anchor(gap_bands_len, runs_len, search.initial_excess_nm);
                    Ok(VerifyStep::Finished)
                }
            },
            ActiveVerifyPhase::AnalyzePair { candidate, cand_query, stepper } => {
                let cand_view = candidate.board_view(env.source.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
                let Some(after) =
                    stepper.step(cand_view, cand_query.geometry(), cand_query.authority().class_rules(), &env.source.effective.parallel_runs, budget)
                else {
                    *env.completed = env.completed.saturating_add(budget);
                    return Ok(VerifyStep::Pending);
                };
                *env.completed = env.completed.saturating_add(1);
                let candidate = candidate.clone();
                let cand_query = cand_query.clone();
                active.phase = ActiveVerifyPhase::InspectPairAfter {
                    candidate,
                    cand_query,
                    evaluations: after.evaluations.into_iter(),
                    max_excess: None,
                    after_length_nm: 0.,
                    after_gap_nm: None,
                    other_pair_regression: None,
                };
                Ok(VerifyStep::Pending)
            }
            ActiveVerifyPhase::InspectPairAfter {
                candidate,
                cand_query,
                evaluations,
                max_excess,
                after_length_nm,
                after_gap_nm,
                other_pair_regression,
            } => {
                let mut remaining = budget;
                let mut finished = false;
                while remaining > 0 {
                    let Some(eval) = evaluations.next() else {
                        finished = true;
                        break;
                    };
                    remaining -= 1;
                    if eval.limit.layers == search.target.layers && eval.layer_ids == search.target.layer_ids {
                        *after_length_nm = after_length_nm.max(eval.length_nm);
                        *after_gap_nm = Some(after_gap_nm.map_or(eval.gap_nm, |known| known.min(eval.gap_nm)));
                        if eval.violated {
                            let excess = (eval.length_nm - eval.limit.length_nm as f64).max(0.);
                            *max_excess = Some(max_excess.map_or(excess, |known| known.max(excess)));
                        }
                    } else if eval.violated && other_pair_regression.is_none() {
                        let key = (eval.limit.index, ViolationTarget { layers: eval.limit.layers, layer_ids: eval.layer_ids });
                        if search.preexisting_other_pair.get(&key).is_none_or(|&before_len| eval.length_nm > before_len + 1.) {
                            *other_pair_regression = Some(eval.limit.layers);
                        }
                    }
                }
                *env.completed = env.completed.saturating_add((budget - remaining).max(1));
                if !finished {
                    return Ok(VerifyStep::Pending);
                }
                if let Some(excess_nm) = *max_excess {
                    let run = &search.sides[active.side_idx].runs[active.run_idx];
                    let run_len = run.length_nm;
                    let first_track = run.tracks[0];
                    let cursor = &mut search.cursors[active.side_idx];
                    let maxed_out = cursor.active.as_ref().is_some_and(|a| match &a.phase {
                        RunPrepPhase::Ready { last_move_len, .. } => *last_move_len >= run_len - 1.,
                        RunPrepPhase::CollectOthers { .. } => false,
                    });
                    if maxed_out {
                        search.record_error(CommandError::InvalidParams(format!(
                            "spacing track {first_track} to {} nm still leaves {:.0} nm of parallel run, exceeding the limit by {excess_nm:.0} nm",
                            active.target_gap_nm, *after_length_nm
                        )));
                        search.cursors[active.side_idx].advance_anchor(gap_bands_len, runs_len, search.initial_excess_nm);
                    } else if let Some(a) = &mut cursor.active
                        && let RunPrepPhase::Ready { growth_step, target_offset_len, .. } = &mut a.phase
                    {
                        *growth_step += 1;
                        if *growth_step >= MAX_STRETCH_GROWTH_STEPS {
                            search.cursors[active.side_idx].advance_anchor(gap_bands_len, runs_len, search.initial_excess_nm);
                        } else {
                            *target_offset_len += excess_nm.ceil().max(1.);
                        }
                    }
                    return Ok(VerifyStep::Finished);
                }
                if let Some(layers) = *other_pair_regression {
                    let kind = match layers {
                        ParallelLayers::Same => "same-layer",
                        ParallelLayers::Neighboring => "neighbouring-layer",
                    };
                    search.record_error(CommandError::InvalidParams(format!(
                        "no room to space outward: moving the track would violate a {kind} parallel-run limit with the paired net"
                    )));
                    search.cursors[active.side_idx].advance_anchor(gap_bands_len, runs_len, search.initial_excess_nm);
                    return Ok(VerifyStep::Finished);
                }
                let side = &search.sides[active.side_idx];
                let candidate = candidate.clone();
                let cand_query = cand_query.clone();
                let after_len = *after_length_nm;
                let after_gap = *after_gap_nm;
                active.phase = ActiveVerifyPhase::CheckThirdNets {
                    candidate,
                    cand_query,
                    after_length_nm: after_len,
                    after_gap_nm: after_gap,
                    stepper: Box::new(NetViolationsStepper::new(side.mover_net, side.other_net)),
                };
                Ok(VerifyStep::Pending)
            }
            ActiveVerifyPhase::CheckThirdNets { candidate, cand_query, after_length_nm, after_gap_nm, stepper } => {
                let cand_view = candidate.board_view(env.source.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
                let Some(after_others) =
                    stepper.step(cand_view, cand_query.geometry(), cand_query.authority().class_rules(), &env.source.effective.parallel_runs, budget)
                else {
                    *env.completed = env.completed.saturating_add(budget);
                    return Ok(VerifyStep::Pending);
                };
                *env.completed = env.completed.saturating_add(1);
                let after_len = *after_length_nm;
                let after_gap = *after_gap_nm;
                active.phase = ActiveVerifyPhase::InspectThirdNetsAfter { after_length_nm: after_len, after_gap_nm: after_gap, after_others };
                Ok(VerifyStep::Pending)
            }
            ActiveVerifyPhase::InspectThirdNetsAfter { after_length_nm, after_gap_nm, after_others } => {
                let mut remaining = budget;
                let preexisting_others = &search.sides[active.side_idx].preexisting_others;
                while remaining > 0 {
                    let Some((key, after_len)) = after_others.pop_first() else {
                        *env.completed = env.completed.saturating_add((budget - remaining).max(1));
                        return Ok(VerifyStep::Passed(*after_length_nm, *after_gap_nm));
                    };
                    remaining -= 1;
                    if preexisting_others.get(&key).is_none_or(|&before_len| after_len > before_len + 1.) {
                        let third = view.net_membership_name(key.1).filter(|n| !n.is_empty()).unwrap_or_else(|| format!("net #{}", key.1));
                        search.record_error(CommandError::InvalidParams(format!(
                            "no room to space outward: moving the track would violate a parallel-run limit with net {third}"
                        )));
                        search.cursors[active.side_idx].advance_anchor(gap_bands_len, runs_len, search.initial_excess_nm);
                        *env.completed = env.completed.saturating_add((budget - remaining).max(1));
                        return Ok(VerifyStep::Finished);
                    }
                }
                *env.completed = env.completed.saturating_add(budget);
                Ok(VerifyStep::Pending)
            }
        }
    }

    fn step_select_candidate(
        env: &mut PlannerEnv<'_>,
        view: BoardView<'_>,
        search: &mut SearchState,
        budget: usize,
        canceled: &AtomicBool,
    ) -> Result<Option<tune::TunePlan>, CommandError> {
        let mut remaining = budget;
        let num_sides = search.cursors.len();
        let gap_bands_len = search.gap_bands.len();
        let tracks = view.tracks();
        while remaining > 0 {
            check_canceled(canceled)?;
            // Rotate only among movers still at `search.current_band`; advance the global band
            // only once every mover has finished the current (narrower) band.
            let side_idx = loop {
                if search.current_band >= gap_bands_len || num_sides == 0 {
                    let error = search.first_error.take().unwrap_or_else(|| {
                        CommandError::InvalidParams(
                            "could not find a valid geometric spacing proposal that resolves the parallel-run violation".into(),
                        )
                    });
                    return Err(error);
                }
                if let Some(idx) = (0..num_sides)
                    .map(|offset| (search.next_side + offset) % num_sides)
                    .find(|&i| !search.cursors[i].exhausted && search.cursors[i].band_idx == search.current_band)
                {
                    break idx;
                }
                search.current_band += 1;
            };
            let runs_len = search.sides[side_idx].runs.len();
            let band_idx = search.cursors[side_idx].band_idx;
            let run_idx = search.cursors[side_idx].run_idx;
            let target_gap_nm = search.gap_bands[band_idx];
            let run = &search.sides[side_idx].runs[run_idx];
            let other_layer = match search.target.layers {
                ParallelLayers::Same => run.layer,
                ParallelLayers::Neighboring => {
                    if run.layer == search.target.layer_ids[0] {
                        search.target.layer_ids[1]
                    } else {
                        search.target.layer_ids[0]
                    }
                }
            };
            if search.cursors[side_idx].active.is_none() {
                remaining -= 1;
                *env.completed = env.completed.saturating_add(1);
                search.cursors[side_idx].active = Some(ActiveRunCursor {
                    target_gap_nm,
                    phase: RunPrepPhase::CollectOthers { last_id: None, other_indices: Vec::new(), signed_sum: 0., weight_sum: 0. },
                });
                continue;
            }
            let u = unit_dir(run.start, run.end);
            let left = [-u[1], u[0]];
            let ready_jog = {
                let Some(active) = search.cursors[side_idx].active.as_mut() else { continue };
                match &mut active.phase {
                    RunPrepPhase::CollectOthers { last_id, other_indices, signed_sum, weight_sum } => {
                        let other_ids = &search.sides[side_idx].other_track_ids;
                        let start_rem = remaining;
                        let mut finished = false;
                        while remaining > 0 {
                            let next = match *last_id {
                                None => other_ids.first().copied(),
                                Some(prev) => other_ids.range((std::ops::Bound::Excluded(prev), std::ops::Bound::Unbounded)).next().copied(),
                            };
                            let Some(id) = next else {
                                finished = true;
                                break;
                            };
                            remaining -= 1;
                            *last_id = Some(id);
                            if let Ok(idx) = tracks.binary_search_by_key(&id, |t| t.id) {
                                let track = &tracks[idx];
                                if track.layer == other_layer {
                                    other_indices.push(idx);
                                    let mx = (track.start.x_nm as f64 + track.end.x_nm as f64) / 2.;
                                    let my = (track.start.y_nm as f64 + track.end.y_nm as f64) / 2.;
                                    let dx = mx - run.start.x_nm as f64;
                                    let dy = my - run.start.y_nm as f64;
                                    let side_val = dx * left[0] + dy * left[1];
                                    let w = dist_nm(track.start, track.end).max(1.);
                                    *signed_sum += side_val * w;
                                    *weight_sum += w;
                                }
                            }
                        }
                        *env.completed = env.completed.saturating_add(start_rem - remaining);
                        if !finished {
                            continue;
                        }
                        if other_indices.is_empty() {
                            search.cursors[side_idx].advance_run(gap_bands_len, runs_len);
                            continue;
                        }
                        let normals = normals_from_side_sum(run, *signed_sum, *weight_sum, search.target.layers);
                        let indices = std::mem::take(other_indices);
                        active.phase = RunPrepPhase::Ready {
                            other_indices: indices,
                            normals,
                            normal_idx: 0,
                            shift: None,
                            shift_prep: None,
                            space_check: None,
                            ready_jog: None,
                            anchor_idx: 0,
                            growth_step: 0,
                            target_offset_len: search.initial_excess_nm.max(1.),
                            last_move_len: 0.,
                        };
                        continue;
                    }
                    RunPrepPhase::Ready {
                        other_indices,
                        normals,
                        normal_idx,
                        shift,
                        shift_prep,
                        space_check,
                        ready_jog,
                        anchor_idx,
                        target_offset_len,
                        ..
                    } => {
                        if let Some(ready) = ready_jog.as_mut() {
                            remaining -= 1;
                            *env.completed = env.completed.saturating_add(1);
                            if let Some(id) = run.tracks.get(ready.replace_tracks.len()) {
                                let track = json!(id);
                                ready.replace_tracks.push(track.clone());
                                ready.report_tracks.push(track);
                                continue;
                            }
                            ready_jog.take()
                        } else {
                            let normal = normals[*normal_idx];
                            if shift.is_none() {
                                let prep = shift_prep.get_or_insert(ShiftPrepPhase::Base { idx: 0, needed: 0., any: false });
                                let start_rem = remaining;
                                match prep {
                                    ShiftPrepPhase::Base { idx, needed, any } => {
                                        while remaining > 0 && *idx < other_indices.len() {
                                            remaining -= 1;
                                            let other = &tracks[other_indices[*idx]];
                                            *idx += 1;
                                            accumulate_shift_for_other(run, other, u, normal, active.target_gap_nm, needed, any);
                                        }
                                        if *idx >= other_indices.len() {
                                            let raw = if *any { *needed } else { active.target_gap_nm as f64 - search.before_gap_nm };
                                            let shift_nm = (raw.ceil() as i64).max(1);
                                            *prep = ShiftPrepPhase::Nudge { shift_nm, step: 0, idx: 0, achieved: active.target_gap_nm as f64 };
                                        }
                                    }
                                    ShiftPrepPhase::Nudge { shift_nm, step, idx, achieved } => {
                                        while remaining > 0 && *step < MAX_OFFSET_NUDGE_NM {
                                            if *idx < other_indices.len() {
                                                remaining -= 1;
                                                let other = &tracks[other_indices[*idx]];
                                                *idx += 1;
                                                let p_a = offset_point(run.start, u, run.facing_span[0], normal, *shift_nm as f64);
                                                let p_b = offset_point(run.start, u, run.facing_span[1], normal, *shift_nm as f64);
                                                let g = shifted_edge_gap_to_track(p_a, p_b, run.width_nm, other);
                                                *achieved = achieved.min(g);
                                            } else if *achieved + 0.01 >= active.target_gap_nm as f64 {
                                                *step = MAX_OFFSET_NUDGE_NM;
                                                break;
                                            } else {
                                                *shift_nm += 1;
                                                *step += 1;
                                                *idx = 0;
                                                *achieved = active.target_gap_nm as f64;
                                            }
                                        }
                                        if *step >= MAX_OFFSET_NUDGE_NM {
                                            let final_shift = *shift_nm;
                                            let jog_along = nominal_jog_along(run, final_shift);
                                            *shift = Some((final_shift, jog_along));
                                            *shift_prep = None;
                                        }
                                    }
                                }
                                *env.completed = env.completed.saturating_add(start_rem - remaining);
                                continue;
                            }
                            let Some((shift_nm, jog_along)) = *shift else { continue };
                            if space_check.is_none() {
                                remaining -= 1;
                                *env.completed = env.completed.saturating_add(1);
                                let anchor = if *anchor_idx == 0 { Anchor::End } else { Anchor::Start };
                                let move_len = (*target_offset_len + 2. * jog_along as f64).min(run.length_nm);
                                let (s0, s1) = match anchor {
                                    Anchor::End => {
                                        let s1 = run.facing_span[1].min(run.length_nm);
                                        let s0 = (s1 - move_len).max(0.);
                                        let s1 = (s0 + move_len).min(run.length_nm);
                                        (s0, s1)
                                    }
                                    Anchor::Start => {
                                        let s0 = run.facing_span[0].max(0.);
                                        let s1 = (s0 + move_len).min(run.length_nm);
                                        let s0 = (s1 - move_len).max(0.);
                                        (s0, s1)
                                    }
                                };
                                let Some(jog) = build_jog_path(run, s0, s1, normal, shift_nm) else {
                                    let first_track = run.tracks[0];
                                    search.record_error(CommandError::InvalidParams(format!(
                                        "track {first_track} is too short to accommodate a 45-degree spacing transition of {shift_nm} nm"
                                    )));
                                    search.cursors[side_idx].advance_anchor(gap_bands_len, runs_len, search.initial_excess_nm);
                                    continue;
                                };
                                *space_check = Some(Box::new(SpaceCheckWork::new(jog, move_len, run)));
                                continue;
                            }
                            let Some(outline) = &search.outline else {
                                // One shared call walks the whole outline, so it ends the step.
                                search.outline = Some(view.outline_edges());
                                *env.completed = env.completed.saturating_add(1);
                                return Ok(None);
                            };
                            let side = &search.sides[side_idx];
                            let start_rem = remaining;
                            let Some(check) = space_check.as_mut() else { continue };
                            let check_res = check.step(
                                view,
                                env.query,
                                outline,
                                run,
                                side.mover_net,
                                side.other_net,
                                search.target.layers == ParallelLayers::Same,
                                &mut remaining,
                            );
                            *env.completed = env.completed.saturating_add(start_rem - remaining);
                            match check_res {
                                Ok(false) => continue,
                                Ok(true) => {
                                    *ready_jog = space_check.take().map(|done| {
                                        Box::new(ReadyJog {
                                            shift_nm,
                                            jog: done.jog,
                                            move_len: done.move_len,
                                            replace_tracks: Vec::with_capacity(run.tracks.len()),
                                            report_tracks: Vec::with_capacity(run.tracks.len()),
                                        })
                                    });
                                    continue;
                                }
                                Err(error) => {
                                    search.record_error(error);
                                    search.cursors[side_idx].advance_anchor(gap_bands_len, runs_len, search.initial_excess_nm);
                                    continue;
                                }
                            }
                        }
                    }
                }
            };
            let Some(ready) = ready_jog else { continue };
            let ReadyJog { shift_nm, jog, move_len, replace_tracks, report_tracks } = *ready;
            if search.verify_trials >= MAX_VERIFY_TRIALS {
                let detail = match search.first_error.take() {
                    Some(err) => format!(
                        "parallel-run spacing search reached its {MAX_VERIFY_TRIALS}-trial verification limit without finding a passing proposal ({err})"
                    ),
                    None => format!(
                        "parallel-run spacing search reached its {MAX_VERIFY_TRIALS}-trial verification limit without finding a passing proposal"
                    ),
                };
                return Err(CommandError::InvalidParams(detail));
            }
            search.verify_trials += 1;
            let mut replace = json!({"points": jog.points, "dry_run": search.req.dry_run});
            replace["tracks"] = Value::Array(replace_tracks);
            for key in ["board", "expected_revision"] {
                if let Some(value) = env.params.get(key) {
                    replace[key] = value.clone();
                }
            }
            let edit = match edit_candidate(&env.source.snapshot, REPLACE_TRACK_PATH, &replace, None) {
                Ok(edit) => edit,
                Err(error) => {
                    search.record_error(error);
                    search.cursors[side_idx].advance_anchor(gap_bands_len, runs_len, search.initial_excess_nm);
                    search.next_side = (side_idx + 1) % num_sides;
                    return Ok(None);
                }
            };
            let Some(candidate) = edit.candidate else {
                search.record_error(CommandError::Unavailable("spacing candidate produced no board".into()));
                search.cursors[side_idx].advance_anchor(gap_bands_len, runs_len, search.initial_excess_nm);
                search.next_side = (side_idx + 1) % num_sides;
                return Ok(None);
            };
            if let Some(active) = &mut search.cursors[side_idx].active
                && let RunPrepPhase::Ready { last_move_len, .. } = &mut active.phase
            {
                *last_move_len = move_len;
            }
            let phase = match edit.contact_check {
                Some(contacts) => ActiveVerifyPhase::Contacts { candidate: Some(Box::new(candidate)), contacts: Box::new(contacts) },
                None => {
                    let candidate = Arc::new(candidate);
                    let mut cand_source = env.source.clone();
                    cand_source.snapshot = candidate.clone();
                    ActiveVerifyPhase::CandidateQuery { candidate, prep: Box::new(clearance::preparation::Preparation::new(cand_source)) }
                }
            };
            search.verifying = Some(Box::new(ActiveVerify {
                side_idx,
                run_idx,
                target_gap_nm,
                shift_nm,
                at_gap_length_nm: jog.at_gap_length_nm,
                points: jog.points,
                replace,
                report_tracks,
                phase,
            }));
            search.next_side = (side_idx + 1) % num_sides;
            return Ok(None);
        }
        Ok(None)
    }
}

struct PlannerEnv<'a> {
    source: &'a crate::board::work::Source,
    query: &'a ClearanceQuery,
    params: &'a Value,
    completed: &'a mut usize,
}

enum VerifyStep {
    Pending,
    Finished,
    Passed(f64, Option<f64>),
}

/// Drive [`Planner`] to completion synchronously in bounded cancellation batches.
#[cfg(test)]
pub(crate) fn plan(source: &crate::board::work::Source, params: &Value, canceled: &AtomicBool) -> Result<tune::TunePlan, CommandError> {
    check_canceled(canceled)?;
    let mut prep = clearance::preparation::Preparation::new(source.clone());
    let query = loop {
        check_canceled(canceled)?;
        if let Some(query) = prep.step(drc::parallel::PAIR_ANALYSIS_CANCEL_BATCH)? {
            break query;
        }
    };
    let mut planner = Planner::new(source.clone(), query, Arc::new(params.clone()));
    loop {
        check_canceled(canceled)?;
        if let Some(plan) = planner.step(drc::parallel::PAIR_ANALYSIS_CANCEL_BATCH, canceled)? {
            return Ok(plan);
        }
    }
}

impl Session {
    /// Plan or apply a geometric spacing proposal for a same-layer or neighbouring-layer
    /// parallel-run DRC violation; see [`plan`]. Runs as one copper job through
    /// [`REPLACE_TRACK_PATH`] so applying is one undo step and `dry_run` (default `true`)
    /// validates and self-checks without changing the board, revision or history.
    pub(crate) fn propose_parallel_run_fix(&mut self, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.prepare_copper_edit(PROPOSE_PARALLEL_RUN_FIX, params)?;
        while !job.step(usize::MAX) {}
        let prepared = job.take_result()?.ok_or_else(|| CommandError::Unavailable("Parallel-run spacing returned no result.".into()))?;
        self.commit_copper_edit_with_report(prepared)?.1.ok_or_else(|| CommandError::Unavailable("Parallel-run spacing returned no report.".into()))
    }
}

#[cfg(test)]
mod tests;
