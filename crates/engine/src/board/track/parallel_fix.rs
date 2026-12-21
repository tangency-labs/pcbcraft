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
    },
    nets::ClassTarget,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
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
/// resolve, refusing missing violations and ambiguous multi-layer pairs.
fn select_violated_target(
    view: BoardView<'_>,
    analysis: &PairAnalysis,
    explicit_layer: Option<Uuid>,
    track_layers: &BTreeSet<Uuid>,
) -> Result<ViolationTarget, CommandError> {
    if analysis.is_differential_pair {
        return Err(CommandError::InvalidParams(
            "the two nets belong to one differential pair; parallel-run limits never apply between pair members".into(),
        ));
    }
    let violated: Vec<&LimitEvaluation> = analysis.evaluations.iter().filter(|eval| eval.violated).collect();
    if violated.is_empty() {
        if let Some(reason) = analysis.unavailable_limits.first() {
            return Err(CommandError::Unavailable(reason.clone()));
        }
        if analysis.applicable_limits.is_empty() {
            return Err(CommandError::InvalidParams("no saved parallel-run limit applies to these two nets".into()));
        }
        return Err(CommandError::InvalidParams("these two nets do not violate any saved parallel-run limit".into()));
    }
    let all_targets: BTreeSet<ViolationTarget> =
        violated.iter().map(|eval| ViolationTarget { layers: eval.limit.layers, layer_ids: eval.layer_ids }).collect();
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
        let names: Vec<String> = all_targets.into_iter().map(|target| describe_target(view, target)).collect();
        return Err(CommandError::InvalidParams(format!(
            "these two nets violate parallel-run limits on multiple layers ({}); pass `layer` or `tracks` to choose one",
            names.join(", ")
        )));
    }
    all_targets.into_iter().next().ok_or_else(|| CommandError::InvalidParams("these two nets do not violate any saved parallel-run limit".into()))
}

/// Ordered candidate target gaps (in nanometres) for limits matching `target.layers` covering this
/// pair, starting at the widest currently violated limit gap and continuing through any wider
/// applicable limit gap.
fn target_gap_bands(analysis: &PairAnalysis, target: ViolationTarget, violated_target: &[&LimitEvaluation]) -> Vec<i64> {
    let min_gap = violated_target.iter().map(|eval| eval.limit.gap_nm).max().unwrap_or(0);
    let bands: BTreeSet<i64> = analysis
        .applicable_limits
        .iter()
        .filter(|limit| limit.layers == target.layers && limit.gap_nm >= min_gap)
        .map(|limit| limit.gap_nm)
        .collect();
    bands.into_iter().collect()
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

/// Build candidate straight runs on `mover_side` from its participating stretches on the physical
/// layer(s) of `target`: for each participating physical layer, if all participating tracks on
/// that layer form a single unlocked collinear chain of uniform width, include that chain first;
/// also include individual participating tracks in descending order of their facing length.
/// Refuses if every participating track is locked.
fn candidate_runs(view: BoardView<'_>, target: ViolationTarget, stretches: &[TrackStretch]) -> Result<Vec<StraightRun>, CommandError> {
    // Map track UUID -> (geometry item index, min_from, max_to, total_stretch_len).
    let mut per_track: BTreeMap<Uuid, (usize, f64, f64, f64)> = BTreeMap::new();
    for stretch in stretches {
        let Some(track_id) = stretch.track_id else {
            return Err(CommandError::InvalidParams(
                "arc tracks in parallel-run stretches are not supported for automatic spacing; only straight tracks can be spaced".into(),
            ));
        };
        let entry = per_track.entry(track_id).or_insert((stretch.item, stretch.span[0], stretch.span[1], 0.));
        entry.1 = entry.1.min(stretch.span[0]);
        entry.2 = entry.2.max(stretch.span[1]);
        entry.3 += (stretch.span[1] - stretch.span[0]).max(0.);
    }
    if per_track.is_empty() {
        return Err(CommandError::InvalidParams("no straight track stretch was found to move".into()));
    }
    let target_layers: Vec<Uuid> = match target.layers {
        ParallelLayers::Same => vec![target.layer_ids[0]],
        ParallelLayers::Neighboring => vec![target.layer_ids[0], target.layer_ids[1]],
    };
    struct UnlockedTrack<'a> {
        track: &'a Track,
        item: usize,
        from: f64,
        to: f64,
        len: f64,
    }
    let tracks = view.tracks();
    let mut by_layer: BTreeMap<Uuid, Vec<UnlockedTrack<'_>>> = BTreeMap::new();
    let mut locked_layers: BTreeSet<Uuid> = BTreeSet::new();
    let mut first_locked: Option<Uuid> = None;
    for (&id, &(item, from, to, len)) in &per_track {
        let track = tracks
            .binary_search_by_key(&id, |t| t.id)
            .map(|index| &tracks[index])
            .map_err(|_| CommandError::NotFound(format!("unknown track {id}")))?;
        if !target_layers.contains(&track.layer) {
            continue;
        }
        if track.locked {
            first_locked.get_or_insert(track.id);
            locked_layers.insert(track.layer);
            continue;
        }
        by_layer.entry(track.layer).or_default().push(UnlockedTrack { track, item, from, to, len });
    }
    if by_layer.is_empty() {
        if let Some(id) = first_locked {
            return Err(locks::locked("Track", id));
        }
        return Err(CommandError::InvalidParams("no unlocked straight track on the violated layer was found to move".into()));
    }
    let mut runs = Vec::new();
    let mut singles: Vec<(f64, Uuid, StraightRun)> = Vec::new();
    for layer in target_layers {
        let Some(unlocked) = by_layer.remove(&layer) else { continue };
        // If all participating tracks on this layer are unlocked and form one collinear unbranched
        // chain of uniform width, try replacing the whole chain first so split segments work seamlessly.
        if !locked_layers.contains(&layer) && unlocked.len() > 1 {
            let ids: Vec<Uuid> = unlocked.iter().map(|entry| entry.track.id).collect();
            if let Ok(replace_path::ResolvedChain { order, ends: (start, end), width_nm: Some(width_nm) }) = replace_path::resolve_chain(tracks, &ids)
            {
                let collinear = order.iter().all(|id| {
                    tracks
                        .binary_search_by_key(id, |t| t.id)
                        .ok()
                        .is_some_and(|i| cross_i128(start, end, tracks[i].start) == 0 && cross_i128(start, end, tracks[i].end) == 0)
                });
                let total_len = dist_nm(start, end);
                if collinear && total_len > 1. {
                    let u = unit_dir(start, end);
                    let mut f_min = f64::INFINITY;
                    let mut f_max = f64::NEG_INFINITY;
                    let mut items = BTreeSet::new();
                    for entry in &unlocked {
                        items.insert(entry.item);
                        let tu = unit_dir(entry.track.start, entry.track.end);
                        for s in [entry.from, entry.to] {
                            let px = entry.track.start.x_nm as f64 + tu[0] * s;
                            let py = entry.track.start.y_nm as f64 + tu[1] * s;
                            let proj = (px - start.x_nm as f64) * u[0] + (py - start.y_nm as f64) * u[1];
                            f_min = f_min.min(proj);
                            f_max = f_max.max(proj);
                        }
                    }
                    let f_min = f_min.clamp(0., total_len);
                    let f_max = f_max.clamp(f_min, total_len);
                    runs.push(StraightRun { tracks: order, items, start, end, width_nm, layer, facing_span: [f_min, f_max], length_nm: total_len });
                }
            }
        }
        for entry in unlocked {
            let len = dist_nm(entry.track.start, entry.track.end);
            if len <= 1. {
                continue;
            }
            let f_min = entry.from.clamp(0., len);
            let f_max = entry.to.clamp(f_min, len);
            singles.push((
                entry.len,
                entry.track.id,
                StraightRun {
                    tracks: vec![entry.track.id],
                    items: BTreeSet::from([entry.item]),
                    start: entry.track.start,
                    end: entry.track.end,
                    width_nm: entry.track.width_nm,
                    layer,
                    facing_span: [f_min, f_max],
                    length_nm: len,
                },
            ));
        }
    }
    // Single-track candidates ordered by descending facing length across target layers, breaking ties by UUID.
    singles.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let remaining = MAX_CANDIDATE_RUNS.saturating_sub(runs.len());
    runs.extend(singles.into_iter().take(remaining).map(|(_, _, run)| run));
    Ok(runs)
}

/// Candidate unit normal(s) perpendicular to `run`, ordered with the outward side away from
/// `other_tracks` first. For neighbouring-layer runs, also includes the opposite side as a
/// fallback because crossing the opposing track's planar projection on another layer does not
/// short copper.
fn candidate_normals(run: &StraightRun, other_tracks: &[&Track], layers: ParallelLayers) -> Vec<[f64; 2]> {
    let u = unit_dir(run.start, run.end);
    let left = [-u[1], u[0]];
    let right = [u[1], -u[0]];
    let mut signed_sum = 0.0_f64;
    let mut weight_sum = 0.0_f64;
    for track in other_tracks {
        let mx = (track.start.x_nm as f64 + track.end.x_nm as f64) / 2.;
        let my = (track.start.y_nm as f64 + track.end.y_nm as f64) / 2.;
        let dx = mx - run.start.x_nm as f64;
        let dy = my - run.start.y_nm as f64;
        let side = dx * left[0] + dy * left[1];
        let w = dist_nm(track.start, track.end).max(1.);
        signed_sum += side * w;
        weight_sum += w;
    }
    if weight_sum == 0. || (signed_sum / weight_sum).abs() < 1. {
        vec![left, right]
    } else if signed_sum > 0. {
        // Other net lies on `left`, so outward is `right`.
        if layers == ParallelLayers::Neighboring { vec![right, left] } else { vec![right] }
    } else if layers == ParallelLayers::Neighboring {
        vec![left, right]
    } else {
        vec![left]
    }
}

/// Minimum shift along `normal` (in whole nanometres, >= 1) so `run`'s facing span reaches at
/// least `target_gap_nm` planar copper-edge gap from every opposing track in `other_tracks`.
/// Handles separated same-layer runs as well as overlapping or offset neighbouring-layer runs.
fn base_shift_along_normal(run: &StraightRun, other_tracks: &[&Track], normal: [f64; 2], target_gap_nm: i64, fallback_gap_nm: f64) -> i64 {
    let u = unit_dir(run.start, run.end);
    let [f0, f1] = run.facing_span;
    let mut needed = 0.0_f64;
    let mut any = false;
    for other in other_tracks {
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
            continue;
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
        needed = needed.max(max_norm + half_sum + target_gap_nm as f64);
        any = true;
    }
    if !any {
        needed = target_gap_nm as f64 - fallback_gap_nm;
    }
    (needed.ceil() as i64).max(1)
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

/// Probe every moved segment of `jog` against the board outline, footprint rule areas, and
/// copper clearance on `run.layer`. Returns `Ok(())` when every moved segment fits cleanly, or a
/// named refusal.
fn check_candidate_space(
    view: BoardView<'_>,
    query: &ClearanceQuery,
    run: &StraightRun,
    mover_net: usize,
    other_net: usize,
    same_layer_target: bool,
    jog: &JogPath,
) -> Result<(), CommandError> {
    let outline = view.outline_edges();
    let base_rules = query.authority().rules().values;
    let run_contours: Vec<PadContour> = run.items.iter().filter_map(|&idx| query.objects().get(idx).map(|obj| obj.contour.clone())).collect();
    for (pair, &role) in jog.points.windows(2).zip(&jog.roles) {
        if role == SegmentRole::Unmoved {
            continue;
        }
        let contour = PadContour::capsule(pair[0], pair[1], run.width_nm as f64 / 2.);
        if let Some(area) = query.authority().restricted_area(&contour, &[run.layer], Restriction::Tracks, &[mover_net])? {
            return Err(CommandError::InvalidParams(format!("spacing track {} outward would enter restricted rule area {area}", run.tracks[0])));
        }
        let is_jog = role == SegmentRole::Jog;
        let probe = query.probe_membership_excluding(&contour, &[run.layer], &[mover_net], |idx| run.items.contains(&idx))?;
        // The edge clearance is the net class's when it has one, as in DRC.
        let edge_clearance = probe.probe_rules.as_ref().map_or(base_rules, |applied| applied.hard_values(base_rules)).edge_clearance_nm;
        if !outline.allows_copper(&contour, edge_clearance) {
            return Err(CommandError::InvalidParams(format!(
                "spacing track {} outward would leave the board or come within the {edge_clearance} nm edge clearance",
                run.tracks[0]
            )));
        }
        for decision in probe.decisions {
            let object = &query.objects()[decision.second];
            if decision.conflicting_nets {
                return Err(CommandError::InvalidParams(format!(
                    "no room to space track {} outward: the moved path would {}",
                    run.tracks[0],
                    tune::approach(decision.gap_nm, &tune::describe(view, object))
                )));
            }
            if decision.clearance_violation {
                // If same-layer tracks already stood closer than board clearance to the opposing
                // net, a 45° jog starting on the original centreline begins at that existing gap
                // and moves monotonically away; allow it only when it does not come closer than
                // the original track.
                let monotonic_jog_away = same_layer_target
                    && is_jog
                    && object.intended_nets.as_slice() == [other_net]
                    && run_contours.iter().map(|c| c.gap(&object.contour)).reduce(f64::min).is_some_and(|orig| decision.gap_nm + 1. >= orig);
                if !monotonic_jog_away {
                    return Err(CommandError::InvalidParams(format!(
                        "no room to space track {} outward: the moved path would {}, inside the {} nm clearance",
                        run.tracks[0],
                        tune::approach(decision.gap_nm, &tune::describe(view, object)),
                        decision.clearance_nm
                    )));
                }
            }
        }
    }
    Ok(())
}

/// Per-mover candidate data computed once per mover side (at most 2) before searching across gap
/// bands.
struct SideCandidates {
    mover_side: usize,
    mover_net: usize,
    other_net: usize,
    other_track_ids: Vec<Uuid>,
    runs: Vec<StraightRun>,
    preexisting_others: NetViolations,
}

/// Active candidate-run position for one mover side, retained across budgeted steps so movers
/// can be interleaved fairly at each verification trial.
struct ActiveRunCursor {
    target_gap_nm: i64,
    normals: Vec<[f64; 2]>,
    normal_idx: usize,
    shift: Option<(i64, i64)>,
    anchor_idx: usize,
    growth_step: usize,
    target_offset_len: f64,
    last_move_len: f64,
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
        active.growth_step = 0;
        active.target_offset_len = initial_excess_nm.max(1.);
        active.anchor_idx += 1;
        if active.anchor_idx >= 2 {
            active.anchor_idx = 0;
            active.normal_idx += 1;
            active.shift = None;
            if active.normal_idx >= active.normals.len() {
                self.advance_run(gap_bands_len, runs_len);
            }
        }
    }
}

/// In-flight verification of one candidate `replace_track_path` edit, stepped within `budget`.
enum ActiveVerifyPhase {
    Contacts {
        candidate: Option<Project>,
        contacts: replace_path::ContactCheck,
    },
    CandidateQuery {
        candidate: Arc<Project>,
        prep: Box<clearance::preparation::Preparation>,
    },
    AnalyzePair {
        candidate: Arc<Project>,
        cand_query: Arc<ClearanceQuery>,
        stepper: PairAnalysisStepper,
    },
    CheckThirdNets {
        candidate: Arc<Project>,
        cand_query: Arc<ClearanceQuery>,
        after_length_nm: f64,
        after_gap_nm: Option<f64>,
        stepper: NetViolationsStepper,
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
    phase: ActiveVerifyPhase,
}

struct PendingSideSetup {
    mover_side: usize,
    mover_net: usize,
    other_net: usize,
    other_track_ids: Vec<Uuid>,
    runs: Vec<StraightRun>,
    stepper: NetViolationsStepper,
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
    pending: Option<PendingSideSetup>,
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
    next_side: usize,
    verify_trials: usize,
    first_error: Option<CommandError>,
    verifying: Option<Box<ActiveVerify>>,
}

impl SearchState {
    fn record_error(&mut self, error: CommandError) {
        if self.first_error.is_none() {
            self.first_error = Some(error);
        }
    }

    fn build_plan(&self, view: BoardView<'_>, active: &ActiveVerify, after_length_nm: f64, after_gap_nm: Option<f64>) -> tune::TunePlan {
        let side = &self.sides[active.side_idx];
        let run = &side.runs[active.run_idx];
        let net_name = |net: usize| view.net_membership_name(net).unwrap_or_default();
        let layer_name = |id: Uuid| {
            view.setup()
                .and_then(|setup| setup.layers().iter().find(|l| l.id == id))
                .map_or_else(String::new, |l| l.name.clone())
        };
        let (layers_mode, violation_layers) = match self.target.layers {
            ParallelLayers::Same => ("same", vec![self.target.layer_ids[0]]),
            ParallelLayers::Neighboring => ("neighboring", vec![self.target.layer_ids[0], self.target.layer_ids[1]]),
        };
        let report = json!({
            "dry_run": self.req.dry_run,
            "proposal": {
                "net": {"net": side.mover_net, "name": net_name(side.mover_net)},
                "other_net": {"net": side.other_net, "name": net_name(side.other_net)},
                "layer": run.layer,
                "layer_name": layer_name(run.layer),
                "layers": layers_mode,
                "violation_layers": violation_layers,
                "tracks": run.tracks,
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
        tune::TunePlan { replace: active.replace.clone(), report }
    }
}

enum PlannerState {
    ResolveRequest,
    AnalyzeSourcePair {
        req: ResolvedRequest,
        stepper: PairAnalysisStepper,
    },
    PrepareSides(Box<SideSetupState>),
    Search(Box<SearchState>),
    Done,
}

/// Resumable parallel-run spacing planner owned by [`super::CopperEditJob`]. Advances request
/// resolution, source pair analysis, per-mover third-net baselines, interleaved candidate
/// search, candidate geometry projection, and candidate verification within each step's `budget`
/// so hosts can cancel or report progress between calls.
pub(crate) struct Planner {
    source: crate::board::work::Source,
    query: Arc<ClearanceQuery>,
    params: Arc<Value>,
    completed: usize,
    state: PlannerState,
}

impl Planner {
    pub(crate) fn new(source: crate::board::work::Source, query: Arc<ClearanceQuery>, params: Arc<Value>) -> Self {
        Self { source, query, params, completed: 0, state: PlannerState::ResolveRequest }
    }

    pub(crate) fn completed(&self) -> usize {
        self.completed
    }

    pub(crate) fn step(&mut self, budget: usize, canceled: &AtomicBool) -> Result<Option<tune::TunePlan>, CommandError> {
        if budget == 0 {
            return Ok(None);
        }
        check_canceled(canceled)?;
        let view = self.source.snapshot.board_view(self.source.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        match &mut self.state {
            PlannerState::ResolveRequest => {
                view.require_no_teardrops().map_err(CommandError::Unavailable)?;
                let req = resolve_request(&self.source.snapshot, view, &self.query, &self.params, canceled)?;
                let nets = req.nets;
                self.completed = self.completed.saturating_add(1);
                self.state = PlannerState::AnalyzeSourcePair { req, stepper: PairAnalysisStepper::new(nets) };
                Ok(None)
            }
            PlannerState::AnalyzeSourcePair { req, stepper } => {
                let Some(analysis) =
                    stepper.step(view, self.query.geometry(), self.query.authority().class_rules(), &self.source.effective.parallel_runs, budget)
                else {
                    self.completed = self.completed.saturating_add(budget);
                    return Ok(None);
                };
                self.completed = self.completed.saturating_add(1);
                let target = select_violated_target(view, &analysis, req.explicit_layer, &req.track_layers)?;
                let violated_target: Vec<&LimitEvaluation> = analysis
                    .evaluations
                    .iter()
                    .filter(|eval| eval.violated && eval.limit.layers == target.layers && eval.layer_ids == target.layer_ids)
                    .collect();
                if violated_target.iter().any(|eval| eval.stretches.iter().flatten().any(|s| s.arc_id.is_some())) {
                    return Err(CommandError::InvalidParams(
                        "arc tracks in parallel-run stretches are not supported for automatic spacing; only straight tracks can be spaced".into(),
                    ));
                }
                let before_length_nm = violated_target.iter().map(|eval| eval.length_nm).reduce(f64::max).unwrap_or(0.);
                let before_gap_nm = violated_target.iter().map(|eval| eval.gap_nm).reduce(f64::min).unwrap_or(0.);
                let initial_excess_nm =
                    violated_target.iter().map(|eval| (eval.length_nm - eval.limit.length_nm as f64).max(0.)).reduce(f64::max).unwrap_or(0.);
                let applicable_gaps: Vec<i64> = analysis
                    .applicable_limits
                    .iter()
                    .filter(|limit| limit.layers == target.layers)
                    .map(|limit| limit.gap_nm)
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect();
                let preexisting_other_pair: BTreeMap<(usize, ViolationTarget), f64> = analysis
                    .evaluations
                    .iter()
                    .filter(|eval| eval.violated && !(eval.limit.layers == target.layers && eval.layer_ids == target.layer_ids))
                    .map(|eval| ((eval.limit.index, ViolationTarget { layers: eval.limit.layers, layer_ids: eval.layer_ids }), eval.length_nm))
                    .collect();
                let gap_bands = target_gap_bands(&analysis, target, &violated_target);
                let mover_sides: Vec<usize> = match req.move_side {
                    Some(side) => vec![side],
                    None => vec![0, 1],
                };
                let violated_stretches = [
                    violated_target.iter().flat_map(|eval| eval.stretches[0].iter().copied()).collect(),
                    violated_target.iter().flat_map(|eval| eval.stretches[1].iter().copied()).collect(),
                ];
                let req_owned = ResolvedRequest {
                    nets: req.nets,
                    explicit_layer: req.explicit_layer,
                    track_layers: std::mem::take(&mut req.track_layers),
                    move_side: req.move_side,
                    dry_run: req.dry_run,
                };
                self.state = PlannerState::PrepareSides(Box::new(SideSetupState {
                    req: req_owned,
                    target,
                    before_length_nm,
                    before_gap_nm,
                    initial_excess_nm,
                    applicable_gaps,
                    preexisting_other_pair,
                    gap_bands,
                    mover_sides,
                    violated_stretches,
                    side_pos: 0,
                    pending: None,
                    sides: Vec::new(),
                    first_error: None,
                }));
                Ok(None)
            }
            PlannerState::PrepareSides(setup) => {
                if let Some(mut pending) = setup.pending.take() {
                    if let Some(preexisting_others) = pending.stepper.step(
                        view,
                        self.query.geometry(),
                        self.query.authority().class_rules(),
                        &self.source.effective.parallel_runs,
                        budget,
                    ) {
                        setup.sides.push(SideCandidates {
                            mover_side: pending.mover_side,
                            mover_net: pending.mover_net,
                            other_net: pending.other_net,
                            other_track_ids: pending.other_track_ids,
                            runs: pending.runs,
                            preexisting_others,
                        });
                        setup.side_pos += 1;
                        self.completed = self.completed.saturating_add(1);
                    } else {
                        setup.pending = Some(pending);
                        self.completed = self.completed.saturating_add(budget);
                    }
                    return Ok(None);
                }
                if setup.side_pos < setup.mover_sides.len() {
                    let mover_side = setup.mover_sides[setup.side_pos];
                    let mover_net = setup.req.nets[mover_side];
                    let other_net = setup.req.nets[1 - mover_side];
                    let other_track_ids: Vec<Uuid> = setup.violated_stretches[1 - mover_side]
                        .iter()
                        .filter_map(|s| s.track_id)
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .collect();
                    match candidate_runs(view, setup.target, &setup.violated_stretches[mover_side]) {
                        Ok(runs) => {
                            setup.pending = Some(PendingSideSetup {
                                mover_side,
                                mover_net,
                                other_net,
                                other_track_ids,
                                runs,
                                stepper: NetViolationsStepper::new(mover_net, other_net),
                            });
                        }
                        Err(error) => {
                            if setup.first_error.is_none() {
                                setup.first_error = Some(error);
                            }
                            setup.side_pos += 1;
                        }
                    }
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
                    next_side: 0,
                    verify_trials: 0,
                    first_error: setup.first_error,
                    verifying: None,
                }));
                Ok(None)
            }
            PlannerState::Search(search) => {
                let mut env = PlannerEnv {
                    source: &self.source,
                    query: &self.query,
                    params: &self.params,
                    completed: &mut self.completed,
                };
                if let Some(mut active) = search.verifying.take() {
                    match Self::step_verify(&mut env, view, search, &mut active, budget, canceled)? {
                        VerifyStep::Pending => {
                            search.verifying = Some(active);
                            return Ok(None);
                        }
                        VerifyStep::Finished => return Ok(None),
                        VerifyStep::Passed(after_length_nm, after_gap_nm) => {
                            let plan = search.build_plan(view, &active, after_length_nm, after_gap_nm);
                            self.state = PlannerState::Done;
                            return Ok(Some(plan));
                        }
                    }
                }
                Self::step_select_candidate(&mut env, view, search, budget, canceled)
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
                        Arc::new(candidate.take().ok_or_else(|| CommandError::Unavailable("spacing candidate produced no board".into()))?);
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
                        ActiveVerifyPhase::AnalyzePair { candidate, cand_query, stepper: PairAnalysisStepper::new(search.req.nets) };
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
                let cand_view =
                    candidate.board_view(env.source.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
                let Some(after) = stepper.step(
                    cand_view,
                    cand_query.geometry(),
                    cand_query.authority().class_rules(),
                    &env.source.effective.parallel_runs,
                    budget,
                ) else {
                    *env.completed = env.completed.saturating_add(budget);
                    return Ok(VerifyStep::Pending);
                };
                *env.completed = env.completed.saturating_add(1);
                let target_evals: Vec<&LimitEvaluation> = after
                    .evaluations
                    .iter()
                    .filter(|eval| eval.limit.layers == search.target.layers && eval.layer_ids == search.target.layer_ids)
                    .collect();
                let max_excess = target_evals
                    .iter()
                    .filter(|eval| eval.violated)
                    .map(|eval| (eval.length_nm - eval.limit.length_nm as f64).max(0.))
                    .reduce(f64::max);
                let after_length_nm = target_evals.iter().map(|eval| eval.length_nm).reduce(f64::max).unwrap_or(0.);
                let after_gap_nm = target_evals.iter().map(|eval| eval.gap_nm).reduce(f64::min);
                if let Some(excess_nm) = max_excess {
                    let run = &search.sides[active.side_idx].runs[active.run_idx];
                    let run_len = run.length_nm;
                    let first_track = run.tracks[0];
                    let cursor = &mut search.cursors[active.side_idx];
                    let maxed_out = cursor.active.as_ref().is_some_and(|a| a.last_move_len >= run_len - 1.);
                    if maxed_out {
                        search.record_error(CommandError::InvalidParams(format!(
                            "spacing track {first_track} to {} nm still leaves {after_length_nm:.0} nm of parallel run, exceeding the limit by {excess_nm:.0} nm",
                            active.target_gap_nm
                        )));
                        search.cursors[active.side_idx].advance_anchor(gap_bands_len, runs_len, search.initial_excess_nm);
                    } else if let Some(a) = &mut cursor.active {
                        a.growth_step += 1;
                        if a.growth_step >= MAX_STRETCH_GROWTH_STEPS {
                            search.cursors[active.side_idx].advance_anchor(gap_bands_len, runs_len, search.initial_excess_nm);
                        } else {
                            a.target_offset_len += excess_nm.ceil().max(1.);
                        }
                    }
                    return Ok(VerifyStep::Finished);
                }
                for eval in after
                    .evaluations
                    .iter()
                    .filter(|eval| eval.violated && !(eval.limit.layers == search.target.layers && eval.layer_ids == search.target.layer_ids))
                {
                    let key = (eval.limit.index, ViolationTarget { layers: eval.limit.layers, layer_ids: eval.layer_ids });
                    if search.preexisting_other_pair.get(&key).is_none_or(|&before_len| eval.length_nm > before_len + 1.) {
                        let kind = match eval.limit.layers {
                            ParallelLayers::Same => "same-layer",
                            ParallelLayers::Neighboring => "neighbouring-layer",
                        };
                        search.record_error(CommandError::InvalidParams(format!(
                            "no room to space outward: moving the track would violate a {kind} parallel-run limit with the paired net"
                        )));
                        search.cursors[active.side_idx].advance_anchor(gap_bands_len, runs_len, search.initial_excess_nm);
                        return Ok(VerifyStep::Finished);
                    }
                }
                let side = &search.sides[active.side_idx];
                let candidate = candidate.clone();
                let cand_query = cand_query.clone();
                active.phase = ActiveVerifyPhase::CheckThirdNets {
                    candidate,
                    cand_query,
                    after_length_nm,
                    after_gap_nm,
                    stepper: NetViolationsStepper::new(side.mover_net, side.other_net),
                };
                Ok(VerifyStep::Pending)
            }
            ActiveVerifyPhase::CheckThirdNets { candidate, cand_query, after_length_nm, after_gap_nm, stepper } => {
                let cand_view =
                    candidate.board_view(env.source.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
                let Some(after_others) = stepper.step(
                    cand_view,
                    cand_query.geometry(),
                    cand_query.authority().class_rules(),
                    &env.source.effective.parallel_runs,
                    budget,
                ) else {
                    *env.completed = env.completed.saturating_add(budget);
                    return Ok(VerifyStep::Pending);
                };
                *env.completed = env.completed.saturating_add(1);
                let preexisting_others = &search.sides[active.side_idx].preexisting_others;
                for (key, after_len) in after_others {
                    if preexisting_others.get(&key).is_none_or(|&before_len| after_len > before_len + 1.) {
                        let third = view.net_membership_name(key.1).filter(|n| !n.is_empty()).unwrap_or_else(|| format!("net #{}", key.1));
                        search.record_error(CommandError::InvalidParams(format!(
                            "no room to space outward: moving the track would violate a parallel-run limit with net {third}"
                        )));
                        search.cursors[active.side_idx].advance_anchor(gap_bands_len, runs_len, search.initial_excess_nm);
                        return Ok(VerifyStep::Finished);
                    }
                }
                Ok(VerifyStep::Passed(*after_length_nm, *after_gap_nm))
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
        while remaining > 0 {
            check_canceled(canceled)?;
            let Some(side_idx) = (0..num_sides).map(|offset| (search.next_side + offset) % num_sides).find(|&i| !search.cursors[i].exhausted) else {
                let error = search.first_error.take().unwrap_or_else(|| {
                    CommandError::InvalidParams("could not find a valid geometric spacing proposal that resolves the parallel-run violation".into())
                });
                return Err(error);
            };
            remaining -= 1;
            *env.completed = env.completed.saturating_add(1);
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
            let run_other_tracks: Vec<&Track> = search.sides[side_idx]
                .other_track_ids
                .iter()
                .filter_map(|id| view.tracks().binary_search_by_key(id, |t| t.id).ok().map(|i| &view.tracks()[i]))
                .filter(|t| t.layer == other_layer)
                .collect();
            if run_other_tracks.is_empty() {
                search.cursors[side_idx].advance_run(gap_bands_len, runs_len);
                continue;
            }
            if search.cursors[side_idx].active.is_none() {
                let normals = candidate_normals(run, &run_other_tracks, search.target.layers);
                search.cursors[side_idx].active = Some(ActiveRunCursor {
                    target_gap_nm,
                    normals,
                    normal_idx: 0,
                    shift: None,
                    anchor_idx: 0,
                    growth_step: 0,
                    target_offset_len: search.initial_excess_nm.max(1.),
                    last_move_len: 0.,
                });
            }
            let u = unit_dir(run.start, run.end);
            let (normal, shift_nm, jog_along, anchor, target_offset_len) = {
                let Some(active) = search.cursors[side_idx].active.as_mut() else { continue };
                let normal = active.normals[active.normal_idx];
                let (shift_nm, jog_along) = match active.shift {
                    Some(cached) => cached,
                    None => {
                        let mut shift_nm = base_shift_along_normal(run, &run_other_tracks, normal, active.target_gap_nm, search.before_gap_nm);
                        for _ in 0..MAX_OFFSET_NUDGE_NM {
                            let p_a = offset_point(run.start, u, run.facing_span[0], normal, shift_nm as f64);
                            let p_b = offset_point(run.start, u, run.facing_span[1], normal, shift_nm as f64);
                            let achieved = run_other_tracks
                                .iter()
                                .map(|other| shifted_edge_gap_to_track(p_a, p_b, run.width_nm, other))
                                .reduce(f64::min)
                                .unwrap_or(active.target_gap_nm as f64);
                            if achieved + 0.01 >= active.target_gap_nm as f64 {
                                break;
                            }
                            shift_nm += 1;
                        }
                        let jog_along = nominal_jog_along(run, shift_nm);
                        active.shift = Some((shift_nm, jog_along));
                        (shift_nm, jog_along)
                    }
                };
                let anchor = if active.anchor_idx == 0 { Anchor::End } else { Anchor::Start };
                (normal, shift_nm, jog_along, anchor, active.target_offset_len)
            };
            let move_len = (target_offset_len + 2. * jog_along as f64).min(run.length_nm);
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
            let side = &search.sides[side_idx];
            if let Err(error) = check_candidate_space(
                view,
                env.query,
                run,
                side.mover_net,
                side.other_net,
                search.target.layers == ParallelLayers::Same,
                &jog,
            ) {
                search.record_error(error);
                search.cursors[side_idx].advance_anchor(gap_bands_len, runs_len, search.initial_excess_nm);
                continue;
            }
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
            let mut replace = json!({
                "tracks": run.tracks,
                "points": jog.points,
                "dry_run": search.req.dry_run,
            });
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
            if let Some(active) = &mut search.cursors[side_idx].active {
                active.last_move_len = move_len;
            }
            let phase = match edit.contact_check {
                Some(contacts) => ActiveVerifyPhase::Contacts { candidate: Some(candidate), contacts },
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
