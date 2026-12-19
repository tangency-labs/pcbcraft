//! Geometric spacing proposal for same-layer parallel-run DRC violations, applied through
//! [`super::REPLACE_TRACK_PATH`] so the change is one undo step.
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
        class_rules::NetRules,
        clearance::{self, BoardGeometry, ClearanceQuery},
        drc::{
            self,
            parallel::{LimitEvaluation, PairAnalysis, TrackStretch},
        },
        footprint_rule_area::Restriction,
        power,
        rules::ParallelLayers,
    },
    nets::ClassTarget,
};

/// Propose or apply a single-undo-step geometric spacing fix for a same-layer parallel-run DRC
/// violation between two nets.
pub const PROPOSE_PARALLEL_RUN_FIX: &str = "pcb.propose_parallel_run_fix";

/// Most growth iterations when a rounded 45° transition leaves a small parallel remainder.
const MAX_STRETCH_GROWTH_STEPS: usize = 4;
/// Most whole-nanometre outward nudges to compensate for integer rounding on non-axis-aligned tracks.
const MAX_OFFSET_NUDGE_NM: i64 = 4;

/// Parsed request parameters resolved against the captured board snapshot.
struct ResolvedRequest {
    nets: [usize; 2],
    layer: Option<Uuid>,
    move_side: Option<usize>,
    dry_run: bool,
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
) -> Result<ResolvedRequest, CommandError> {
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
    let (nets, inferred_layer) = if has_nets {
        let raw = params["nets"].as_array().ok_or_else(|| CommandError::InvalidParams("`nets` must list two scoped net targets".into()))?;
        if raw.len() != 2 {
            return Err(CommandError::InvalidParams("`nets` must list exactly two scoped net targets".into()));
        }
        let a = power::resolve_net_membership(project, view, &ClassTarget::parse(&raw[0])?)?.0;
        let b = power::resolve_net_membership(project, view, &ClassTarget::parse(&raw[1])?)?.0;
        if a == b {
            return Err(CommandError::InvalidParams("`nets` must name two different nets".into()));
        }
        ([a, b], None)
    } else {
        let ids: Vec<Uuid> = param(params, "tracks")?;
        let unique: BTreeSet<Uuid> = ids.iter().copied().collect();
        if ids.len() < 2 || unique.len() != ids.len() {
            return Err(CommandError::InvalidParams("`tracks` must list at least two distinct track UUIDs".into()));
        }
        let mut found_nets: Vec<usize> = Vec::new();
        let mut found_layers: BTreeSet<Uuid> = BTreeSet::new();
        for id in &ids {
            if view.arc_tracks().binary_search_by_key(id, |arc| arc.id).is_ok() {
                return Err(CommandError::InvalidParams(format!(
                    "arc track {id} is in the parallel-run stretch; only straight tracks are supported for automatic spacing"
                )));
            }
            let track = view
                .tracks()
                .binary_search_by_key(id, |track| track.id)
                .map(|index| &view.tracks()[index])
                .map_err(|_| CommandError::NotFound(format!("unknown track {id}")))?;
            found_layers.insert(track.layer);
            let name = id.to_string();
            let object = query
                .objects()
                .iter()
                .find(|object| object.kind == clearance::ObjectKind::Track && object.name == name)
                .ok_or_else(|| CommandError::Unavailable(format!("track {id} has no copper in the clearance query")))?;
            let [net] = object.intended_nets[..] else {
                return Err(CommandError::InvalidParams(format!(
                    "track {id} does not belong to a single resolved net and cannot participate in a parallel-run fix"
                )));
            };
            if !found_nets.contains(&net) {
                found_nets.push(net);
            }
        }
        if found_nets.len() != 2 {
            return Err(CommandError::InvalidParams(format!(
                "`tracks` must name tracks belonging to exactly two different nets (found {})",
                found_nets.len()
            )));
        }
        let inferred = if found_layers.len() == 1 { found_layers.into_iter().next() } else { None };
        ([found_nets[0], found_nets[1]], inferred)
    };
    let layer = match (explicit_layer, inferred_layer) {
        (Some(explicit), Some(inferred)) if explicit != inferred => {
            return Err(CommandError::InvalidParams("`layer` does not match the layer of the named tracks".into()));
        }
        (Some(explicit), _) => Some(explicit),
        (None, inferred) => inferred,
    };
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
    Ok(ResolvedRequest { nets, layer, move_side, dry_run })
}

/// Select the single violated same-layer copper layer UUID to resolve, refusing missing
/// violations, neighbouring-layer-only violations, and ambiguous multi-layer pairs.
fn select_violated_layer(view: BoardView<'_>, analysis: &PairAnalysis, requested_layer: Option<Uuid>) -> Result<Uuid, CommandError> {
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
    let same_layers: BTreeSet<Uuid> =
        violated.iter().filter(|eval| eval.limit.layers == ParallelLayers::Same).map(|eval| eval.layer_ids[0]).collect();
    if let Some(layer) = requested_layer {
        if same_layers.contains(&layer) {
            return Ok(layer);
        }
        let has_neighboring_on_layer = violated
            .iter()
            .any(|eval| eval.limit.layers == ParallelLayers::Neighboring && eval.layer_ids.contains(&layer));
        if has_neighboring_on_layer {
            return Err(CommandError::InvalidParams(
                "neighbouring-layer parallel-run violations are not supported for automatic spacing; move one net manually or change its layer".into(),
            ));
        }
        return Err(CommandError::InvalidParams(format!("these two nets have no same-layer parallel-run violation on layer {layer}")));
    }
    if same_layers.is_empty() {
        return Err(CommandError::InvalidParams(
            "neighbouring-layer parallel-run violations are not supported for automatic spacing; move one net manually or change its layer".into(),
        ));
    }
    if same_layers.len() > 1 {
        let names: Vec<String> = same_layers
            .iter()
            .map(|id| {
                view.setup()
                    .and_then(|setup| setup.layers().iter().find(|layer| layer.id == *id))
                    .map_or_else(|| id.to_string(), |layer| format!("{} ({id})", layer.name))
            })
            .collect();
        return Err(CommandError::InvalidParams(format!(
            "these two nets violate parallel-run limits on multiple layers ({}); pass `layer` to choose one",
            names.join(", ")
        )));
    }
    same_layers
        .iter()
        .next()
        .copied()
        .ok_or_else(|| CommandError::InvalidParams("these two nets do not violate any same-layer parallel-run limit".into()))
}

/// Ordered candidate target gaps (in nanometres) for `same` limits covering this pair, starting at
/// the widest currently violated limit gap and continuing through any wider applicable limit gap.
fn target_gap_bands(analysis: &PairAnalysis, violated_same: &[&LimitEvaluation]) -> Vec<i64> {
    let min_gap = violated_same.iter().map(|eval| eval.limit.gap_nm).max().unwrap_or(0);
    let bands: BTreeSet<i64> = analysis
        .applicable_limits
        .iter()
        .filter(|limit| limit.layers == ParallelLayers::Same && limit.gap_nm >= min_gap)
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

/// Build candidate straight runs on `mover_side` from its participating stretches: if all
/// participating tracks form a single unlocked collinear chain of one width and layer, include
/// that chain first; also include individual participating tracks in descending order of their
/// facing length. Refuses if every participating track is locked.
fn candidate_runs(
    view: BoardView<'_>,
    layer: Uuid,
    stretches: &[TrackStretch],
) -> Result<Vec<StraightRun>, CommandError> {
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
    let tracks = view.tracks();
    let mut unlocked: Vec<(&Track, usize, f64, f64, f64)> = Vec::new();
    let mut first_locked: Option<Uuid> = None;
    for (&id, &(item, from, to, len)) in &per_track {
        let track = tracks
            .binary_search_by_key(&id, |t| t.id)
            .map(|index| &tracks[index])
            .map_err(|_| CommandError::NotFound(format!("unknown track {id}")))?;
        if track.layer != layer {
            continue;
        }
        if track.locked {
            first_locked.get_or_insert(track.id);
            continue;
        }
        unlocked.push((track, item, from, to, len));
    }
    if unlocked.is_empty() {
        if let Some(id) = first_locked {
            return Err(locks::locked("Track", id));
        }
        return Err(CommandError::InvalidParams("no unlocked straight track on the violated layer was found to move".into()));
    }
    let mut runs = Vec::new();
    // If all participating tracks on this net are unlocked and form one collinear unbranched chain
    // of uniform width, try replacing the whole chain first so collinear split segments work seamlessly.
    if first_locked.is_none() && unlocked.len() > 1 {
        let ids: Vec<Uuid> = unlocked.iter().map(|(t, ..)| t.id).collect();
        if let Ok(replace_path::ResolvedChain { order, ends: (start, end), width_nm: Some(width_nm) }) = replace_path::resolve_chain(tracks, &ids) {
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
                for (track, item, from, to, _) in &unlocked {
                    items.insert(*item);
                    let tu = unit_dir(track.start, track.end);
                    for s in [*from, *to] {
                        let px = track.start.x_nm as f64 + tu[0] * s;
                        let py = track.start.y_nm as f64 + tu[1] * s;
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
    // Single-track candidates ordered by descending facing length, breaking ties deterministically by UUID.
    unlocked.sort_by(|a, b| b.4.total_cmp(&a.4).then_with(|| a.0.id.cmp(&b.0.id)));
    for (track, item, from, to, _) in unlocked {
        let len = dist_nm(track.start, track.end);
        if len <= 1. {
            continue;
        }
        let f_min = from.clamp(0., len);
        let f_max = to.clamp(f_min, len);
        runs.push(StraightRun {
            tracks: vec![track.id],
            items: BTreeSet::from([item]),
            start: track.start,
            end: track.end,
            width_nm: track.width_nm,
            layer,
            facing_span: [f_min, f_max],
            length_nm: len,
        });
    }
    Ok(runs)
}

/// Outward unit normal(s) perpendicular to `run` pointing away from `other_tracks`, ordered with
/// the outward side first.
fn outward_normals(run: &StraightRun, other_tracks: &[&Track]) -> Vec<[f64; 2]> {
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
        vec![right]
    } else {
        vec![left]
    }
}

/// Perpendicular copper-edge distance from a point on `run` shifted by `shift * normal` to `other`,
/// or `None` if the shifted segment does not project near `other`.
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

/// Build the 45°-jogged polyline for shifting `[s0, s1]` along `run` outward by `shift_nm`.
/// Returns `None` if the interval is too narrow for valid distinct points or leaves board bounds.
fn build_jog_path(run: &StraightRun, s0: f64, s1: f64, normal: [f64; 2], shift_nm: i64) -> Option<Vec<Point>> {
    let span = s1 - s0;
    if shift_nm <= 0 || span <= 2. {
        return None;
    }
    let u = unit_dir(run.start, run.end);
    // Use an exact 45° jog when it fits inside the shifted span; otherwise clamp the jog leg so
    // the transitions stay strictly steeper than 45° (and therefore never count as parallel).
    let max_jog = ((span - 2.) / 2.).floor() as i64;
    if max_jog < 1 {
        return None;
    }
    let mut jog_along = shift_nm.min(max_jog);
    // For non-axis-aligned tracks, shrinking `jog_along` by 1 nm makes the jog angle slightly
    // above 45° so integer-nanometre rounding cannot drop the angle below 45°.
    let axis_aligned = run.start.x_nm == run.end.x_nm || run.start.y_nm == run.end.y_nm;
    if !axis_aligned && jog_along == shift_nm && jog_along > 1 {
        jog_along -= 1;
    }
    let j0 = s0;
    let j1 = s0 + jog_along as f64;
    let j2 = s1 - jog_along as f64;
    let j3 = s1;
    if j2 < j1 {
        return None;
    }
    let mut points = Vec::with_capacity(6);
    let push_distinct = |points: &mut Vec<Point>, point: Point| {
        if points.last() != Some(&point) {
            points.push(point);
        }
    };
    push_distinct(&mut points, run.start);
    if j0 > 0.5 {
        push_distinct(&mut points, offset_point(run.start, u, j0, normal, 0.));
    }
    push_distinct(&mut points, offset_point(run.start, u, j1, normal, shift_nm as f64));
    if j2 > j1 + 0.5 {
        push_distinct(&mut points, offset_point(run.start, u, j2, normal, shift_nm as f64));
    }
    if j3 < run.length_nm - 0.5 {
        push_distinct(&mut points, offset_point(run.start, u, j3, normal, 0.));
    }
    push_distinct(&mut points, run.end);
    if points.len() < 3 || points.len() > MAX_PATH_POINTS || points.iter().any(|p| !crate::wire::valid_point(p)) {
        return None;
    }
    Some(points)
}

/// Probe every moved segment of `points` against the board outline, footprint rule areas, and
/// copper clearance. Returns `Ok(())` when every moved segment fits cleanly, or a named refusal.
fn check_candidate_space(
    view: BoardView<'_>,
    query: &ClearanceQuery,
    run: &StraightRun,
    mover_net: usize,
    other_net: usize,
    points: &[Point],
) -> Result<(), CommandError> {
    let outline = view.outline_edges();
    let edge_clearance = query.authority().rules().values.edge_clearance_nm;
    let run_contours: Vec<PadContour> = run
        .items
        .iter()
        .filter_map(|&idx| query.objects().get(idx).map(|obj| obj.contour.clone()))
        .collect();
    for pair in points.windows(2).filter(|pair| !tune::on_line(run.start, run.end, pair)) {
        let contour = PadContour::capsule(pair[0], pair[1], run.width_nm as f64 / 2.);
        if !outline.allows_copper(&contour, edge_clearance) {
            return Err(CommandError::InvalidParams(format!(
                "spacing track {} outward would leave the board or come within the {edge_clearance} nm edge clearance",
                run.tracks[0]
            )));
        }
        if let Some(area) = query.authority().restricted_area(&contour, &[run.layer], Restriction::Tracks, &[mover_net])? {
            return Err(CommandError::InvalidParams(format!(
                "spacing track {} outward would enter restricted rule area {area}",
                run.tracks[0]
            )));
        }
        let is_jog = tune::on_line(run.start, run.end, &[pair[0]]) || tune::on_line(run.start, run.end, &[pair[1]]);
        let probe = query.probe_membership_excluding(&contour, &[run.layer], &[mover_net], |idx| run.items.contains(&idx))?;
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
                // If the tracks already stood closer than board clearance to the opposing net, a
                // 45° jog starting on the original centreline begins at that existing gap and moves
                // monotonically away; allow it only when it does not come closer than the original track.
                let monotonic_jog_away = is_jog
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

/// Self-verify a candidate `replace_track_path` edit in memory: run contact preservation, project
/// the candidate board's geometry, verify that every same-layer parallel-run limit between `nets`
/// on `layer` passes, and ensure no third-net parallel-run violation is introduced or worsened.
/// Returns `Ok(Some(after_length_nm))` on pass, `Ok(None)` with remaining excess if only the target
/// pair still has a small parallel remainder (so the caller can grow the shifted span), or `Err` on
/// contact / third-net / structural failure.
enum VerifyOutcome {
    Pass { after_length_nm: f64, after_gap_nm: Option<f64> },
    StillExceeds { excess_nm: f64, after_length_nm: f64 },
}

struct VerifyTarget<'a> {
    nets: [usize; 2],
    mover_side: usize,
    layer: Uuid,
    preexisting_neighboring: &'a BTreeMap<(usize, Uuid, Uuid), f64>,
    preexisting_others: &'a BTreeMap<(usize, usize, Uuid, Uuid), f64>,
}

fn verify_candidate(
    source: &crate::board::work::Source,
    view: BoardView<'_>,
    query: &ClearanceQuery,
    replace: &Value,
    target: &VerifyTarget<'_>,
) -> Result<VerifyOutcome, CommandError> {
    let edit = edit_candidate(&source.snapshot, REPLACE_TRACK_PATH, replace, None)?;
    if let Some(mut contacts) = edit.contact_check {
        while !contacts.step(view, &query.geometry().lands, usize::MAX)? {}
    }
    let candidate = edit.candidate.ok_or_else(|| CommandError::Unavailable("spacing candidate produced no board".into()))?;
    let cand_view = candidate.board_view(source.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let cand_geom = BoardGeometry::try_with_arcs(cand_view).map_err(CommandError::Unavailable)?;
    let cand_net_rules = NetRules::new(cand_view, source.effective.clone())?;
    let cand_class_rules = cand_net_rules.as_ref().map(|r| r.capture(cand_view, &cand_geom)).transpose()?;
    let after = drc::parallel::analyze_pair(cand_view, &cand_geom, cand_class_rules.as_ref(), &source.effective.parallel_runs, target.nets);
    let same_evals: Vec<&LimitEvaluation> =
        after.evaluations.iter().filter(|eval| eval.limit.layers == ParallelLayers::Same && eval.layer_ids[0] == target.layer).collect();
    let max_excess = same_evals
        .iter()
        .filter(|eval| eval.violated)
        .map(|eval| (eval.length_nm - eval.limit.length_nm as f64).max(0.))
        .reduce(f64::max);
    let after_length_nm = same_evals.iter().map(|eval| eval.length_nm).reduce(f64::max).unwrap_or(0.);
    let after_gap_nm = same_evals.iter().map(|eval| eval.gap_nm).reduce(f64::min);
    if let Some(excess_nm) = max_excess {
        return Ok(VerifyOutcome::StillExceeds { excess_nm, after_length_nm });
    }
    for eval in after.evaluations.iter().filter(|eval| eval.violated && eval.limit.layers == ParallelLayers::Neighboring) {
        let key = (eval.limit.index, eval.layer_ids[0], eval.layer_ids[1]);
        let before_len = target.preexisting_neighboring.get(&key).copied().unwrap_or(0.);
        if eval.length_nm > before_len + 1. {
            return Err(CommandError::InvalidParams(
                "no room to space outward: moving the track would violate a neighbouring-layer parallel-run limit with the paired net".into(),
            ));
        }
    }
    let mover_net = target.nets[target.mover_side];
    let other_net = target.nets[1 - target.mover_side];
    let after_others = drc::parallel::net_violations_excluding(
        cand_view,
        &cand_geom,
        cand_class_rules.as_ref(),
        &source.effective.parallel_runs,
        mover_net,
        other_net,
    );
    for (key, after_len) in after_others {
        let before_len = target.preexisting_others.get(&key).copied().unwrap_or(0.);
        if after_len > before_len + 1. {
            let third = view.net_membership_name(key.1).filter(|n| !n.is_empty()).unwrap_or_else(|| format!("net #{}", key.1));
            return Err(CommandError::InvalidParams(format!(
                "no room to space outward: moving the track would violate a parallel-run limit with net {third}"
            )));
        }
    }
    Ok(VerifyOutcome::Pass { after_length_nm, after_gap_nm })
}

/// Plan a geometric parallel-run spacing proposal against the snapshot a copper job captured, on
/// the job's worker: resolve the violated pair, choose the target gap band and minimal shifted
/// stretch, check clearance/outline/rule-area/contacts, and self-verify against
/// [`crate::board::drc::parallel`]. Returns the `pcb.replace_track_path` parameters and the
/// proposal report; nothing is published here.
pub(crate) fn plan(source: &crate::board::work::Source, params: &Value) -> Result<tune::TunePlan, CommandError> {
    let view = source.snapshot.board_view(source.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let query = ClearanceQuery::for_source(source)?;
    let req = resolve_request(&source.snapshot, view, &query, params)?;
    let analysis = drc::parallel::analyze_pair(view, query.geometry(), query.authority().class_rules(), &source.effective.parallel_runs, req.nets);
    let layer = select_violated_layer(view, &analysis, req.layer)?;
    let violated_same: Vec<&LimitEvaluation> = analysis
        .evaluations
        .iter()
        .filter(|eval| eval.violated && eval.limit.layers == ParallelLayers::Same && eval.layer_ids[0] == layer)
        .collect();
    // Refuse if either net's participating stretch contains an arc track (v1 straight tracks only).
    if violated_same.iter().any(|eval| eval.stretches.iter().flatten().any(|s| s.arc_id.is_some())) {
        return Err(CommandError::InvalidParams(
            "arc tracks in parallel-run stretches are not supported for automatic spacing; only straight tracks can be spaced".into(),
        ));
    }
    let before_length_nm = violated_same.iter().map(|eval| eval.length_nm).reduce(f64::max).unwrap_or(0.);
    let before_gap_nm = violated_same.iter().map(|eval| eval.gap_nm).reduce(f64::min).unwrap_or(0.);
    let initial_excess_nm = violated_same
        .iter()
        .map(|eval| (eval.length_nm - eval.limit.length_nm as f64).max(0.))
        .reduce(f64::max)
        .unwrap_or(0.);
    let applicable_same_gaps: Vec<i64> = analysis
        .applicable_limits
        .iter()
        .filter(|limit| limit.layers == ParallelLayers::Same)
        .map(|limit| limit.gap_nm)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let preexisting_neighboring: BTreeMap<(usize, Uuid, Uuid), f64> = analysis
        .evaluations
        .iter()
        .filter(|eval| eval.violated && eval.limit.layers == ParallelLayers::Neighboring)
        .map(|eval| ((eval.limit.index, eval.layer_ids[0], eval.layer_ids[1]), eval.length_nm))
        .collect();
    let gap_bands = target_gap_bands(&analysis, &violated_same);
    let mover_sides: Vec<usize> = match req.move_side {
        Some(side) => vec![side],
        None => vec![0, 1],
    };

    let mut first_error: Option<CommandError> = None;
    let mut record_error = |error: CommandError| {
        if first_error.is_none() {
            first_error = Some(error);
        }
    };

    for target_gap_nm in gap_bands {
        for &mover_side in &mover_sides {
            let mover_net = req.nets[mover_side];
            let other_net = req.nets[1 - mover_side];
            let mover_stretches: Vec<TrackStretch> = violated_same.iter().flat_map(|eval| eval.stretches[mover_side].iter().copied()).collect();
            let other_track_ids: BTreeSet<Uuid> =
                violated_same.iter().flat_map(|eval| eval.stretches[1 - mover_side].iter().filter_map(|s| s.track_id)).collect();
            let other_tracks: Vec<&Track> =
                other_track_ids.iter().filter_map(|id| view.tracks().binary_search_by_key(id, |t| t.id).ok().map(|i| &view.tracks()[i])).collect();

            let runs = match candidate_runs(view, layer, &mover_stretches) {
                Ok(runs) => runs,
                Err(error) => {
                    record_error(error);
                    continue;
                }
            };
            let preexisting_others = drc::parallel::net_violations_excluding(
                view,
                query.geometry(),
                query.authority().class_rules(),
                &source.effective.parallel_runs,
                mover_net,
                other_net,
            );

            for run in &runs {
                let normals = outward_normals(run, &other_tracks);
                let run_gap = other_tracks
                    .iter()
                    .map(|other| shifted_edge_gap_to_track(run.start, run.end, run.width_nm, other))
                    .reduce(f64::min)
                    .unwrap_or(before_gap_nm);
                let base_shift_nm = ((target_gap_nm as f64 - run_gap).ceil() as i64).max(1);
                let u = unit_dir(run.start, run.end);

                for normal in normals {
                    // Compensate for integer rounding on diagonal tracks so the shifted centreline
                    // genuinely reaches at least `target_gap_nm` edge-to-edge against `other_tracks`.
                    let mut shift_nm = base_shift_nm;
                    for _ in 0..MAX_OFFSET_NUDGE_NM {
                        let p_a = offset_point(run.start, u, run.facing_span[0], normal, shift_nm as f64);
                        let p_b = offset_point(run.start, u, run.facing_span[1], normal, shift_nm as f64);
                        let achieved = other_tracks
                            .iter()
                            .map(|other| shifted_edge_gap_to_track(p_a, p_b, run.width_nm, other))
                            .reduce(f64::min)
                            .unwrap_or(target_gap_nm as f64);
                        if achieved + 0.01 >= target_gap_nm as f64 {
                            break;
                        }
                        shift_nm += 1;
                    }

                    for anchor in [Anchor::End, Anchor::Start] {
                        let mut move_len = initial_excess_nm.max(2. * shift_nm as f64 + 2.).min(run.length_nm);
                        for _step in 0..MAX_STRETCH_GROWTH_STEPS {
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
                            let Some(points) = build_jog_path(run, s0, s1, normal, shift_nm) else {
                                record_error(CommandError::InvalidParams(format!(
                                    "track {} is too short to accommodate a 45-degree spacing transition of {} nm",
                                    run.tracks[0], shift_nm
                                )));
                                break;
                            };
                            if let Err(error) = check_candidate_space(view, &query, run, mover_net, other_net, &points) {
                                record_error(error);
                                break;
                            }
                            let mut replace = json!({
                                "tracks": run.tracks,
                                "points": points,
                                "dry_run": req.dry_run,
                            });
                            for key in ["board", "expected_revision"] {
                                if let Some(value) = params.get(key) {
                                    replace[key] = value.clone();
                                }
                            }
                            let verify_target = VerifyTarget {
                                nets: req.nets,
                                mover_side,
                                layer,
                                preexisting_neighboring: &preexisting_neighboring,
                                preexisting_others: &preexisting_others,
                            };
                            match verify_candidate(source, view, &query, &replace, &verify_target) {
                                Ok(VerifyOutcome::Pass { after_length_nm, after_gap_nm }) => {
                                    let moved_length_nm = (s1 - s0).round() as i64;
                                    let net_name = |net: usize| view.net_membership_name(net).unwrap_or_default();
                                    let layer_name = view
                                        .setup()
                                        .and_then(|setup| setup.layers().iter().find(|l| l.id == layer))
                                        .map_or_else(String::new, |l| l.name.clone());
                                    let report = json!({
                                        "dry_run": req.dry_run,
                                        "proposal": {
                                            "net": {"net": mover_net, "name": net_name(mover_net)},
                                            "other_net": {"net": other_net, "name": net_name(other_net)},
                                            "layer": layer,
                                            "layer_name": layer_name,
                                            "tracks": run.tracks,
                                            "points": points,
                                            "moved_length_nm": moved_length_nm,
                                            "offset_nm": shift_nm,
                                            "target_gap_nm": target_gap_nm,
                                            "gap_bands_nm": applicable_same_gaps,
                                            "before": {
                                                "length_nm": before_length_nm.round() as i64,
                                                "gap_nm": before_gap_nm.round() as i64,
                                            },
                                            "after": {
                                                "length_nm": after_length_nm.round() as i64,
                                                "gap_nm": after_gap_nm.map(|g| g.round() as i64),
                                                "passes": true,
                                            },
                                        },
                                    });
                                    return Ok(tune::TunePlan { replace, report });
                                }
                                Ok(VerifyOutcome::StillExceeds { excess_nm, after_length_nm }) => {
                                    if move_len >= run.length_nm - 1. {
                                        record_error(CommandError::InvalidParams(format!(
                                            "spacing track {} to {} nm still leaves {:.0} nm of parallel run, exceeding the limit by {:.0} nm",
                                            run.tracks[0], target_gap_nm, after_length_nm, excess_nm
                                        )));
                                        break;
                                    }
                                    move_len = (move_len + excess_nm.ceil() + 2. * shift_nm as f64).min(run.length_nm);
                                }
                                Err(error) => {
                                    record_error(error);
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    Err(first_error.unwrap_or_else(|| {
        CommandError::InvalidParams("could not find a valid geometric spacing proposal that resolves the parallel-run violation".into())
    }))
}

impl Session {
    /// Plan or apply a geometric spacing proposal for a same-layer parallel-run DRC violation;
    /// see [`plan`]. Runs as one copper job through [`REPLACE_TRACK_PATH`] so applying is one
    /// undo step and `dry_run` (default `true`) validates and self-checks without changing the
    /// board, revision or history.
    pub(crate) fn propose_parallel_run_fix(&mut self, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.prepare_copper_edit(PROPOSE_PARALLEL_RUN_FIX, params)?;
        while !job.step(usize::MAX) {}
        let prepared = job.take_result()?.ok_or_else(|| CommandError::Unavailable("Parallel-run spacing returned no result.".into()))?;
        self.commit_copper_edit_with_report(prepared)?
            .1
            .ok_or_else(|| CommandError::Unavailable("Parallel-run spacing returned no report.".into()))
    }
}

#[cfg(test)]
mod tests;
