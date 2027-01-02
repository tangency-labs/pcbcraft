//! Length tuning of a differential pair: both tracks of one straight coupled run meandered
//! together, keeping the pair's gap, in one [`super::REPLACE_TRACK_PATH`] edit.
//!
//! The two tracks are parallel straight segments of the pair's two nets. Their centerline over
//! the stretch where both run side by side is meandered by [`super::meander::plan`] as if it were
//! one track as wide as the pair's copper (two widths plus the gap), so neighbouring legs of the
//! meander keep the spacing between the pair's outer edges. Each track then follows that
//! centerline at half the pitch to its side, with its corners at the mitre points
//! ([`super::pair_route::geometry::mitres`]), so it stays exactly one half pitch from every
//! centerline segment and the gap holds through inner and outer corners alike. With round bumps
//! each track follows the centerline's arcs with arcs around the same centers, half the pitch
//! larger or smaller. The inner radius is half the track width plus half the spacing, so it never
//! vanishes.
//!
//! A bump turns left as often as right, so an offset track gains exactly the centerline's
//! added length: the outer track of one corner is the inner track of its partner corner. The
//! pair therefore lengthens without new skew, apart from rounding each vertex to the
//! nanometre grid, which the report gives.
//!
//! Offset vertices are rounded to whole nanometres away from the centerline. At angles other
//! than multiples of 45° rounding can still tilt a segment toward the other track, so the
//! negative track is moved out by whole nanometres until no part of it comes closer to the
//! positive track, centre to centre, than the original tracks' smaller end distance rounded
//! down to a whole nanometre. Each path's first and last offset vertex is replaced by its
//! projection onto the track's own line, or by the track's own end when that lies within
//! [`SNAP_NM`], so a path joins its unchanged ends without a short kink. This is plain plane
//! geometry; no other tool's code is used.
use super::meander::{self, Corners, Layout, Meander, PathArc, Side, Spec};
use super::pair_route::geometry;
use super::tune::{self as single, TunePlan};
use super::*;
use crate::{
    board::{
        arc::Direction,
        clearance,
        matching_groups::{self, Member},
        power::voltage_drop::graph::BoardCopper,
        route_length::MemberLength,
        work::Source,
    },
    nets::{ClassTarget, PairState},
};

/// Meander both tracks of a straight differential-pair run together, adding a length or
/// reaching a target for the pair's mean length, in one undo step.
pub const TUNE_PAIR_LENGTH: &str = "pcb.tune_pair_length";

/// Largest difference, in nanometres, between the negative track's distances from the positive
/// track's line at its two ends for the tracks to count as parallel. It covers the rounding of
/// 45° tracks to the nanometre grid and nothing more.
const PARALLEL_TOLERANCE_NM: f64 = 2.;

/// An offset track end projected within this many nanometres of the track's own end is replaced
/// by that end, so no segment shorter than 1 µm joins a run to the track's end. Both points lie
/// on the track's line and the next vertex is at least one meander pitch further along, so the
/// replacement only drops a collinear vertex.
const SNAP_NM: f64 = 1_000.;

/// Most whole nanometres the negative track is moved out to keep the pair's gap after rounding.
const MAX_WIDENING_NM: usize = 64;

/// Two parallel tracks whose edge-to-edge gap exceeds this many track widths, or
/// [`MIN_UNCOUPLED_GAP_NM`] if that is larger, are too far apart to be one coupled pair.
const MAX_GAP_WIDTHS: i64 = 4;

/// The smallest edge-to-edge gap refused as uncoupled, whatever the track width: 1 mm.
const MIN_UNCOUPLED_GAP_NM: i64 = 1_000_000;

/// The widest edge-to-edge gap, in nanometres, at which two parallel tracks `width_nm` wide
/// still count as one coupled pair for `pcb.tune_pair_length`: [`MAX_GAP_WIDTHS`] track widths
/// or [`MIN_UNCOUPLED_GAP_NM`], whichever is larger. A non-positive width gives the 1 mm floor.
pub fn widest_coupled_gap_nm(width_nm: i64) -> i64 {
    MAX_GAP_WIDTHS.saturating_mul(width_nm).max(MIN_UNCOUPLED_GAP_NM)
}

/// How far `negative`'s start and end lie to the left of `positive`'s line, in nanometres,
/// negative to the right. A zero-length `positive` has no line and gives `(0, 0)`.
fn across_nm(positive: &Track, negative: &Track) -> (f64, f64) {
    let normal = geometry::left_normal(geometry::direction(positive.start, positive.end));
    let relative = |point: Point| ((point.x_nm - positive.start.x_nm) as f64, (point.y_nm - positive.start.y_nm) as f64);
    (geometry::dot(relative(negative.start), normal), geometry::dot(relative(negative.end), normal))
}

/// The edge-to-edge gap, in nanometres, at which `pcb.tune_pair_length` would tune `positive`
/// and `negative` as one coupled run, measured as the command measures it: the mean distance of
/// `negative`'s two ends from `positive`'s line, less the track width. `None` whenever the command
/// refuses the two tracks as a run ([`coupled_run`]): other layers or widths, not parallel, a gap
/// under 1 nm (touching or overlapping), wider than [`widest_coupled_gap_nm`], or not side by
/// side. Clients picking a pair's tracks use this, so they never offer a pair the command refuses
/// for its geometry.
pub fn coupled_gap_nm(positive: &Track, negative: &Track) -> Option<f64> {
    coupled_run(positive, negative).ok().map(|run| run.offset_nm.abs() - positive.width_nm as f64)
}

/// One track of the pair as the tuner resolves it.
struct Lane {
    /// `positive` or `negative`, for refusals and the report.
    role: &'static str,
    track: Track,
    /// The track's index in the clearance query.
    index: usize,
    /// The track's intended net memberships in the clearance query: the pair net's alone.
    nets: Vec<usize>,
}

/// The pair's measured length before tuning, for a target or group request.
struct Baseline {
    /// `pair` for a `target_length_nm` request, `group_member` for a group's target.
    scope: &'static str,
    /// The pair's length as a matching group compares it: the mean of both sides.
    length_nm: i64,
    target_nm: i64,
    /// Each side's routed length, positive then negative.
    sides: [Option<i64>; 2],
    /// For `group_member`: the group, member, target basis and tolerance, echoed in the reply.
    group: Option<Value>,
}

/// The positive and negative sides' lengths from a pair member's measurement detail.
fn side_lengths(measured: &MemberLength) -> [Option<i64>; 2] {
    let side = |role: &str| measured.pair.as_ref().and_then(|detail| detail[role]["length_nm"].as_i64());
    [side("positive"), side("negative")]
}

/// The pair's mean length after tuning as the reply reports it. With both sides' reported
/// lengths known it is their mean rounded down, the rule a matching group applies to a pair
/// member, so it agrees with the sides in the same reply; otherwise it is the measured mean
/// plus the mean added length, rounded to the nearest nanometre.
fn reported_mean(before_nm: i64, mean_added: f64, positive_after: Option<i64>, negative_after: Option<i64>) -> i64 {
    match positive_after.zip(negative_after) {
        Some((positive, negative)) => (positive + negative).div_euclid(2),
        None => (before_nm as f64 + mean_added).round() as i64,
    }
}

/// Measure the pair as a matching-group pair member and confirm both tracks lie wholly on their
/// sides' measured paths. Refuses a pair that is not `measured` and a track off its path or met
/// partway along by other copper (see [`single::on_member_path`]).
fn measure_pair(project: &Project, view: BoardView<'_>, member: Member, tracks: [Uuid; 2]) -> Result<(i64, MemberLength), CommandError> {
    let measured = matching_groups::report::measure_member(project, view, member)
        .ok_or_else(|| CommandError::Unavailable("the pair's length was not measured".into()))?;
    let length_nm = single::member_length(&measured)?;
    let copper = BoardCopper::prepare(view)?;
    for track in tracks {
        single::on_member_path(project, view, &copper, &measured, track)?;
    }
    Ok((length_nm, measured))
}

/// Measure the pair against a matching group's target, from the same evaluation
/// `pcb.matching_group_report` makes. Checks run in this order: the group is unknown
/// (`NotFound`); `member` is not one of its members; `member` is not this pair's pair member; the
/// pair is not `measured` or a track is not wholly on its side's measured path; the group has no
/// target, the pair is already within tolerance or longer than the target
/// ([`single::group_target`]); a track also lengthens a longer member that decides the target
/// ([`single::moving_target`]).
fn group_baseline(project: &Project, view: BoardView<'_>, params: &Value, pair: Uuid, tracks: [Uuid; 2]) -> Result<Baseline, CommandError> {
    let id = matching_groups::group_id(params)?;
    let member = matching_groups::member_param(params)?;
    let group = matching_groups::report::find_group(project, id)?;
    if !group.members.contains(&member) {
        return Err(CommandError::InvalidParams(format!("member {} is not in matching group {id}", json!(member))));
    }
    let own = Member::Pair { pair };
    if member != own {
        return Err(CommandError::InvalidParams(format!(
            "member {} is not the pair being tuned; give {} for pair {pair}",
            json!(member),
            json!(own)
        )));
    }
    let (report, lengths) = matching_groups::report::evaluate_group(project, view, group);
    let measured = lengths.get(&member).ok_or_else(|| CommandError::Unavailable("the pair's length was not measured".into()))?;
    let length_nm = single::member_length(measured)?;
    let copper = BoardCopper::prepare(view)?;
    for track in tracks {
        single::on_member_path(project, view, &copper, measured, track)?;
    }
    let (target_nm, tolerance_nm) = single::group_target(group, &report, &lengths, length_nm)?;
    if let Some(shared) = single::moving_target(group, &lengths, &member, length_nm, tolerance_nm, &tracks) {
        return Err(CommandError::InvalidParams(format!(
            "a track of the pair is, or may be, also on the longer member {}, which would lengthen by the same amount; tune a run that only this pair uses",
            json!(shared)
        )));
    }
    let echo = json!({"group": id, "member": member, "basis": report["target"]["basis"], "tolerance_nm": tolerance_nm});
    Ok(Baseline { scope: "group_member", length_nm, target_nm, sides: side_lengths(measured), group: Some(echo) })
}

/// Resolve one of the pair's tracks: it must exist, be unlocked and carry the pair's `net` alone
/// in the clearance query. The refusal names the parameter, the track and both nets.
fn lane(
    project: &Project,
    view: BoardView<'_>,
    query: &clearance::ClearanceQuery,
    params: &Value,
    role: &'static str,
    net: Uuid,
) -> Result<Lane, CommandError> {
    let key = format!("{role}_track");
    let id: Uuid = param(params, &key)?;
    let track = view
        .tracks()
        .binary_search_by_key(&id, |t| t.id)
        .map(|i| view.tracks()[i].clone())
        .map_err(|_| CommandError::NotFound(format!("{key}: unknown track {id}")))?;
    if track.locked {
        return Err(locks::locked("Track", id));
    }
    let name = id.to_string();
    let index = query
        .objects()
        .iter()
        .position(|object| object.name == name)
        .ok_or_else(|| CommandError::Unavailable(format!("track {id} has no copper in the clearance query")))?;
    let target = ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net };
    let (membership, _) = crate::board::power::resolve_net_membership(project, view, &target)?;
    let object = &query.objects()[index];
    if object.intended_nets.as_slice() != [membership] {
        let wanted = view.net_membership_name(membership).unwrap_or_else(|| net.to_string());
        let on = object.net.as_deref().map_or_else(|| "no net".to_owned(), |net| format!("net {net}"));
        return Err(CommandError::InvalidParams(format!("{key}: track {id} is on {on}, not the pair's {role} net {wanted}")));
    }
    Ok(Lane { role, nets: object.intended_nets.clone(), track, index })
}

/// How the two tracks lie: the positive track's unit direction and left normal, the negative
/// track's signed left distance from the positive track's line (the mean of its two ends) and
/// the smaller of its two end distances, and the stretch, as distances along the positive track
/// from its start, where both run side by side.
struct Run {
    direction: geometry::Vector,
    normal: geometry::Vector,
    offset_nm: f64,
    least_pitch_nm: f64,
    from_nm: f64,
    to_nm: f64,
}

/// Check that the two tracks form one coupled run: one layer, one width, parallel, apart by
/// more than their width but by no more than a coupled gap ([`MAX_GAP_WIDTHS`] widths or
/// [`MIN_UNCOUPLED_GAP_NM`], whichever is larger, edge to edge), and side by side over some
/// stretch. Each refusal says what differs.
fn coupled_run(positive: &Track, negative: &Track) -> Result<Run, CommandError> {
    if positive.layer != negative.layer {
        return Err(CommandError::InvalidParams(format!(
            "the positive track is on layer {} and the negative track on layer {}; a pair is tuned on one layer",
            positive.layer, negative.layer
        )));
    }
    if positive.width_nm != negative.width_nm {
        return Err(CommandError::InvalidParams(format!(
            "the positive track is {} nm wide and the negative track {} nm; a pair is tuned at one width",
            positive.width_nm, negative.width_nm
        )));
    }
    let length = geometry::distance(positive.start, positive.end);
    if length < 1. {
        return Err(CommandError::InvalidParams("the positive track has no length".into()));
    }
    let direction = geometry::direction(positive.start, positive.end);
    let normal = geometry::left_normal(direction);
    let relative = |point: Point| ((point.x_nm - positive.start.x_nm) as f64, (point.y_nm - positive.start.y_nm) as f64);
    let (across_start, across_end) = across_nm(positive, negative);
    if (across_start - across_end).abs() > PARALLEL_TOLERANCE_NM {
        return Err(CommandError::InvalidParams(format!(
            "the tracks are not parallel: the negative track is {:.0} nm from the positive track's line at its start and {:.0} nm at its end",
            across_start.abs(),
            across_end.abs()
        )));
    }
    let offset_nm = (across_start + across_end) / 2.;
    if offset_nm.abs() - (positive.width_nm as f64) < 1. {
        return Err(CommandError::InvalidParams(format!(
            "the tracks are {:.0} nm apart centre to centre, no more than their {} nm width, so they touch or overlap",
            offset_nm.abs(),
            positive.width_nm
        )));
    }
    let gap_nm = offset_nm.abs() - positive.width_nm as f64;
    let widest_nm = widest_coupled_gap_nm(positive.width_nm);
    if gap_nm > widest_nm as f64 {
        return Err(CommandError::InvalidParams(format!(
            "the tracks are {gap_nm:.0} nm apart edge to edge, more than the {widest_nm} nm a coupled pair allows ({MAX_GAP_WIDTHS} track widths or 1 mm, whichever is larger); they are not one coupled run"
        )));
    }
    let (along_start, along_end) = (geometry::dot(relative(negative.start), direction), geometry::dot(relative(negative.end), direction));
    let (from_nm, to_nm) = (along_start.min(along_end).max(0.), along_start.max(along_end).min(length));
    if to_nm - from_nm < 1. {
        return Err(CommandError::InvalidParams(
            "the tracks do not run side by side: no part of the negative track lies beside the positive track".into(),
        ));
    }
    Ok(Run { direction, normal, offset_nm, least_pitch_nm: across_start.abs().min(across_end.abs()), from_nm, to_nm })
}

/// Round `value` to whole nanometres away from `from`, so a rounded offset vertex is never
/// nearer its centerline vertex than the exact one. Values within a micro-nanometre of a whole
/// number keep that number.
fn away_from(value: f64, from: f64) -> i64 {
    if value >= from { (value - 1e-6).ceil() as i64 } else { (value + 1e-6).floor() as i64 }
}

/// One offset vertex in board nanometres: the centerline vertex it belongs to, then its exact
/// offset position.
type OffsetVertex = ((f64, f64), (f64, f64));

/// A track's new path: its vertices, and the pieces of it that are arcs.
struct LanePath {
    points: Vec<Point>,
    arcs: Vec<PathArc>,
}

impl LanePath {
    /// The path's centerline length in nanometres.
    fn length(&self) -> f64 {
        meander::path_length(&self.points, &self.arcs)
    }
}

/// The left unit normal of a round meander's centerline at each vertex, which every arc there meets
/// at a right angle. A vertex between two straight pieces takes the normal of the first.
fn round_normals(plan: &Meander) -> Vec<geometry::Vector> {
    let mut sums = vec![(0., 0.); plan.points.len()];
    for arc in &plan.arcs {
        // The center of a counterclockwise arc lies to the left of its path.
        let turn = if arc.direction == Direction::Counterclockwise { -1. } else { 1. };
        for vertex in [arc.segment, arc.segment + 1] {
            let (x, y) = geometry::direction(arc.center, plan.points[vertex]);
            sums[vertex].0 += turn * x;
            sums[vertex].1 += turn * y;
        }
    }
    let last = plan.points.len() - 1;
    (0..=last)
        .map(|vertex| {
            let (x, y): geometry::Vector = sums[vertex];
            let length = x.hypot(y);
            if length > 0. {
                return (x / length, y / length);
            }
            let from = vertex.saturating_sub(1);
            geometry::left_normal(geometry::direction(plan.points[from], plan.points[from + 1]))
        })
        .collect()
}

/// The new path of one track: from its own end before the run, through `offset` (the meandered
/// centerline's vertices offset to this track's side, in the positive track's direction), to its
/// own end after the run, in the track's own start-to-end order. Every vertex is rounded away
/// from its centerline vertex ([`away_from`]). The first and last offset vertices lie on the
/// run's straight lead-in and lead-out, so each is replaced by its projection onto the track's
/// own line, or by the track's own end when the projection lies within [`SNAP_NM`] of it: the
/// path then starts and ends exactly at the track's ends and leaves them along the track's own
/// line, without a short odd-angle segment. `arcs` are the centerline's curved pieces, by their
/// place in `offset`, with their centers on the board; the track's arcs go around the same centers.
/// Fails when an arc does not fit the nanometre grid.
fn lane_path(track: &Track, run: &Run, offset: &[OffsetVertex], arcs: &[PathArc]) -> Result<LanePath, String> {
    let along_track = geometry::direction(track.start, track.end);
    let forward = geometry::dot(along_track, run.direction) >= 0.;
    let (low, high) = if forward { (track.start, track.end) } else { (track.end, track.start) };
    let round = |((cx, cy), (x, y)): OffsetVertex| Point { x_nm: away_from(x, cx), y_nm: away_from(y, cy) };
    let (sx, sy) = (track.start.x_nm as f64, track.start.y_nm as f64);
    let end = |(centre, (x, y)): OffsetVertex, own: Point| {
        let along = (x - sx) * along_track.0 + (y - sy) * along_track.1;
        let on_line = round((centre, (sx + along * along_track.0, sy + along * along_track.1)));
        if geometry::distance(on_line, own) <= SNAP_NM { own } else { on_line }
    };
    let mut points: Vec<Point> = Vec::with_capacity(offset.len() + 2);
    // For each vertex, the curved piece that leaves it.
    let mut leaving: Vec<Option<&PathArc>> = Vec::with_capacity(offset.len() + 2);
    // A piece without length is dropped with the arc it had.
    let mut add = |point: Point, arc| {
        if points.last() == Some(&point) {
            leaving.pop();
        } else {
            points.push(point);
        }
        leaving.push(arc);
    };
    let curved: BTreeMap<usize, &PathArc> = arcs.iter().map(|arc| (arc.segment, arc)).collect();
    add(low, None);
    for (vertex, &at) in offset.iter().enumerate() {
        let point = if vertex == 0 {
            end(at, low)
        } else if vertex + 1 == offset.len() {
            end(at, high)
        } else {
            round(at)
        };
        add(point, curved.get(&vertex).copied());
    }
    add(high, None);
    let mut placed = Vec::with_capacity(arcs.len());
    for (segment, pair) in points.windows(2).enumerate() {
        if let Some(arc) = leaving[segment] {
            placed.push(PathArc { segment, center: meander::grid_center(pair[0], pair[1], arc.center)?, direction: arc.direction });
        }
    }
    if !forward {
        points.reverse();
        placed.reverse();
        for arc in &mut placed {
            *arc = PathArc { segment: points.len() - 2 - arc.segment, center: arc.center, direction: arc.direction.flipped() };
        }
    }
    Ok(LanePath { points, arcs: placed })
}

/// The shortest centre-to-centre distance between any piece of `a` and any piece of `b`, two tracks
/// on `layer`. Fails for an arc that does not resolve.
fn closest_approach(a: &LanePath, b: &LanePath, layer: Uuid) -> Result<f64, CommandError> {
    let [ours, others] = [a, b].map(|path| single::outlines(&path.points, &path.arcs, layer, MIN_WIDTH_NM));
    let (ours, others) = (ours?, others?);
    let gap = ours.iter().flat_map(|piece| others.iter().map(move |other| piece.gap(other))).fold(f64::INFINITY, f64::min);
    Ok(gap + MIN_WIDTH_NM as f64)
}

/// Refuse a new track path whose bumps come within clearance of another net's copper, within
/// `spacing_nm` of same-net copper the track did not already touch, reach into a pad or via the
/// track already joins, or come within the edge clearance of the board outline, naming the track's
/// role and the object. Segments on the track's own line were copper already and are not
/// checked. Both of the pair's original tracks are being replaced, so neither is an obstacle nor
/// contributes its net to the probe, and the two new tracks keep the pair's gap by
/// construction, so they are not checked against each other.
fn check_lane(
    view: BoardView<'_>,
    query: &clearance::ClearanceQuery,
    lane: &Lane,
    path: &LanePath,
    pair_indexes: [usize; 2],
    spacing_nm: i64,
) -> Result<(), CommandError> {
    let track = &lane.track;
    let source = &query.objects()[lane.index];
    let touching: BTreeSet<usize> =
        query.probe(&source.contour, &source.layers, Some(lane.index))?.decisions.iter().filter(|d| d.touches).map(|d| d.second).collect();
    let outline = view.outline_edges();
    let baseline = query.authority().rules().values;
    let pieces = single::outlines(&path.points, &path.arcs, track.layer, track.width_nm)?;
    if let Some(joined) = single::left_behind(query, &touching, |index| pair_indexes.contains(&index), &pieces) {
        return Err(CommandError::InvalidParams(format!(
            "{} joins the {} track partway along, and its meander would lift the track off it; change side or tune another run",
            single::describe(view, &query.objects()[joined]),
            lane.role
        )));
    }
    // An arc is never the track's own copper, even where both its ends are on the line.
    let bumps = pieces
        .iter()
        .zip(path.points.windows(2))
        .filter(|(piece, pair)| piece.arc_geometry().is_some() || !single::on_line(track.start, track.end, pair));
    for (contour, _) in bumps {
        // Both original tracks leave the candidate set before contacted memberships are
        // combined, so a bump crossing the other side's old track does not merge its net into
        // the probe and report a short against copper that stays.
        let probe = query.probe_membership_excluding(contour, &[track.layer], &lane.nets, |index| pair_indexes.contains(&index))?;
        // The edge clearance is the net class's when it has one, as in DRC.
        let edge_clearance = probe.probe_rules.as_ref().map_or(baseline, |applied| applied.hard_values(baseline)).edge_clearance_nm;
        if let Some(decision) = single::blocking(query, &probe.decisions, &lane.nets) {
            return Err(CommandError::InvalidParams(format!(
                "the {} track's meander would {}, inside the {} nm clearance; lower amplitude_max_nm, change side or tune another run",
                lane.role,
                single::approach(decision.gap_nm, &single::describe(view, &query.objects()[decision.second])),
                decision.clearance_nm
            )));
        }
        for decision in probe.decisions {
            // As for one track: a pad or via the track already joins would join a bump that
            // reaches into it, and the route would bypass part of the meander.
            let object = &query.objects()[decision.second];
            if decision.touches && touching.contains(&decision.second) && single::joins_through(object) {
                return Err(CommandError::InvalidParams(format!(
                    "the {} track's meander would reach into {}, which the track already joins, so the route would bypass part of the meander; lower amplitude_max_nm, change side or tune another run",
                    lane.role,
                    single::describe(view, object)
                )));
            }
            // A track this side already joins may meet a bump only where it joins now.
            if decision.touches
                && touching.contains(&decision.second)
                && !single::joins_through(object)
                && single::meets_elsewhere(&source.contour, contour, object, track.width_nm)
            {
                return Err(CommandError::InvalidParams(format!(
                    "the {} track's meander would touch {} away from where the track joins it, making a second route; lower amplitude_max_nm, change side or tune another run",
                    lane.role,
                    single::describe(view, object)
                )));
            }
        }
        for other in query.candidates_within(contour, &[track.layer], spacing_nm as f64)? {
            let object = &query.objects()[other];
            if pair_indexes.contains(&other) || touching.contains(&other) || lane.nets.len() != 1 || object.intended_nets != lane.nets {
                continue;
            }
            let gap = contour.gap(&object.contour);
            if gap < spacing_nm as f64 {
                return Err(CommandError::InvalidParams(format!(
                    "the {} track's meander would {}, inside the {spacing_nm} nm spacing",
                    lane.role,
                    single::approach(gap, &format!("same-net {}", single::describe(view, object)))
                )));
            }
        }
        if !outline.allows_copper(contour, edge_clearance) {
            return Err(CommandError::InvalidParams(format!(
                "the {} track's meander would leave the board or come within the {edge_clearance} nm edge clearance",
                lane.role
            )));
        }
    }
    Ok(())
}

/// Plan one pair tuning against the snapshot a copper job captured, on the job's worker: resolve
/// the pair and its two tracks, the length to add, the meander and both offset tracks, and check
/// the bumps. Returns the two-run replacement that applies it and the report; see
/// [`Session::tune_pair_length`] for the refusals. Nothing is published here.
pub(crate) fn plan(source: &Source, params: &Value) -> Result<TunePlan, CommandError> {
    let present = |key: &str| params.get(key).is_some_and(|value| !value.is_null());
    let modes = ["add_length_nm", "target_length_nm", "group"].map(present);
    if modes.iter().filter(|given| **given).count() != 1 {
        return Err(CommandError::InvalidParams("give exactly one of add_length_nm, target_length_nm and group".into()));
    }
    if present("member") != present("group") {
        return Err(CommandError::InvalidParams("group and member must be given together".into()));
    }
    let at_most = single::at_most(params, modes[0])?;
    let near = single::fit_near(params, at_most)?;
    let project = source.snapshot.as_ref();
    let view = project.board_view(source.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let pair_id: Uuid = param(params, "pair")?;
    let pair = project
        .differential_pairs()
        .binary_search_by_key(&pair_id, |pair| pair.id)
        .map(|index| project.differential_pairs()[index].clone())
        .map_err(|_| CommandError::NotFound(format!("unknown differential pair {pair_id}")))?;
    if let PairState::NeedsReview { reason } = &pair.state {
        return Err(CommandError::InvalidParams(format!("pair {} needs review ({reason}); review it before tuning", pair.name)));
    }
    let query = clearance::ClearanceQuery::for_source(source)?;
    let lanes = [lane(project, view, &query, params, "positive", pair.positive)?, lane(project, view, &query, params, "negative", pair.negative)?];
    if lanes[0].track.id == lanes[1].track.id {
        return Err(CommandError::InvalidParams("positive_track and negative_track must be two different tracks".into()));
    }
    let run = coupled_run(&lanes[0].track, &lanes[1].track)?;
    let tracks = [lanes[0].track.id, lanes[1].track.id];

    let (add, baseline) = match modes {
        [true, _, _] => (param::<i64>(params, "add_length_nm")?, None),
        _ => {
            let baseline = if modes[1] {
                let (length_nm, measured) = measure_pair(project, view, Member::Pair { pair: pair.id }, tracks)?;
                Baseline { scope: "pair", length_nm, target_nm: param(params, "target_length_nm")?, sides: side_lengths(&measured), group: None }
            } else {
                group_baseline(project, view, params, pair.id, tracks)?
            };
            if baseline.target_nm <= baseline.length_nm {
                return Err(CommandError::InvalidParams(format!(
                    "the pair's mean length is already {} nm, at or above the {} nm target; a meander only adds length",
                    baseline.length_nm, baseline.target_nm
                )));
            }
            (baseline.target_nm - baseline.length_nm, Some(baseline))
        }
    };

    let width_nm = lanes[0].track.width_nm;
    let pitch_nm = run.offset_nm.abs();
    let (spacing, spacing_from) = match params.get("spacing_nm") {
        Some(_) => (param::<i64>(params, "spacing_nm")?, "spacing_nm"),
        None => {
            let rule = |lane: &Lane| single::default_spacing(query.membership_clearance(&lane.nets, &lane.nets), width_nm);
            let (positive, negative) = (rule(&lanes[0]), rule(&lanes[1]));
            if negative.0 > positive.0 { negative } else { positive }
        }
    };
    let side: Side = params.get("side").map(|_| param(params, "side")).transpose()?.unwrap_or_default();
    let layout: Layout = params.get("layout").map(|_| param(params, "layout")).transpose()?.unwrap_or_default();
    let corners = single::corners(params)?;
    // The centerline is planned in a local frame: x along the positive track from the run's
    // start, y across it with y growing to the right, as the meander planner draws a segment from
    // the origin along +x.
    let run_nm = (run.to_nm - run.from_nm).floor() as i64;
    let mut spec = Spec {
        start: Point { x_nm: 0, y_nm: 0 },
        end: Point { x_nm: run_nm, y_nm: 0 },
        width_nm: width_nm + pitch_nm.round() as i64,
        spacing_nm: spacing,
        corners,
        chamfer_nm: params.get("chamfer_nm").map(|_| param(params, "chamfer_nm")).transpose()?,
        amplitude_min_nm: params.get("amplitude_min_nm").map(|_| param(params, "amplitude_min_nm")).transpose()?,
        amplitude_max_nm: param(params, "amplitude_max_nm")?,
        bump_pitch_nm: params.get("bump_pitch_nm").map(|_| param(params, "bump_pitch_nm")).transpose()?,
        from_nm: None,
        to_nm: None,
        leads_nm: None,
        side,
        layout,
        add_nm: add,
        max_points: MAX_PATH_POINTS - 2,
    };
    // The planner speaks of one segment; here its segment is the stretch both tracks share.
    let stretch = |reason: String| {
        CommandError::InvalidParams(
            reason.replace("a longer segment", "a longer side-by-side stretch").replace("the segment", "the side-by-side stretch of the two tracks"),
        )
    };
    if at_most {
        spec.add_nm = meander::at_most(&spec, add).map_err(stretch)?;
    }
    let add = spec.add_nm;
    let positive_start = lanes[0].track.start;
    let origin = (
        positive_start.x_nm as f64 + run.from_nm * run.direction.0 + run.offset_nm / 2. * run.normal.0,
        positive_start.y_nm as f64 + run.from_nm * run.direction.1 + run.offset_nm / 2. * run.normal.1,
    );
    // Local x runs along the positive track and local y to its right, so a local vector turns
    // onto the board by the track's direction.
    let (ux, uy) = run.direction;
    let rotate = |x: f64, y: f64| (x * ux - y * uy, x * uy + y * ux);
    let centre = |point: &Point| {
        let (x, y) = rotate(point.x_nm as f64, point.y_nm as f64);
        (origin.0 + x, origin.1 + y)
    };
    let to_board = |x: f64, y: f64| {
        let (x, y) = rotate(x, y);
        Point { x_nm: (origin.0 + x).round() as i64, y_nm: (origin.1 + y).round() as i64 }
    };
    // One height: its centerline meander and both tracks' new paths, checked.
    let attempt = |spec: &Spec| -> Result<_, CommandError> {
        let plan = meander::plan(spec).map_err(stretch)?;
        let round = corners == Corners::Round;
        let mitres = if round { round_normals(&plan) } else { geometry::mitres(&plan.points) };
        // The inner track of a round bump always keeps a radius.
        let bends = |left: f64| if round { Ok(()) } else { geometry::check_bends(&plan.points, &mitres, left, 2.) };
        for left in [pitch_nm / 2., -pitch_nm / 2.] {
            bends(left).map_err(|tight| {
                CommandError::InvalidParams(format!(
                    "the corner cut is too small for the pair: the inner track would vanish at meander segment {} ({} nm, needs {} nm); raise chamfer_nm or leave it unset",
                    tight.segment, tight.length_nm, tight.needed_nm
                ))
            })?;
        }
        let arcs: Vec<PathArc> =
            plan.arcs.iter().map(|arc| PathArc { center: to_board(arc.center.x_nm as f64, arc.center.y_nm as f64), ..*arc }).collect();
        // Each vertex moves `left` to the left of the centerline, to the mitre point or along the
        // arcs' radius; `lane_path` rounds it away from the centerline vertex.
        let offset = |left: f64| -> Vec<OffsetVertex> {
            plan.points
                .iter()
                .zip(&mitres)
                .map(|(point, mitre)| {
                    let (cx, cy) = centre(point);
                    let (ox, oy) = rotate(mitre.0 * left, mitre.1 * left);
                    ((cx, cy), (cx + ox, cy + oy))
                })
                .collect()
        };
        // The positive track lies -offset/2 to the left of the centerline, the negative +offset/2.
        // Rounding can tilt a segment of either track toward the other by a fraction of a
        // nanometre, so the negative track moves out a whole nanometre at a time until the two new
        // paths are nowhere closer than the original tracks, rounded down to a whole nanometre.
        let path = |lane: &Lane, left: f64| lane_path(&lane.track, &run, &offset(left), &arcs).map_err(CommandError::InvalidParams);
        let positive_path = path(&lanes[0], -run.offset_nm / 2.)?;
        let floor_nm = run.least_pitch_nm.floor();
        let mut negative_path = None;
        for widened in 0..=MAX_WIDENING_NM {
            let left = run.offset_nm / 2. + run.offset_nm.signum() * widened as f64;
            if bends(left).is_err() {
                break;
            }
            let path = path(&lanes[1], left)?;
            if closest_approach(&positive_path, &path, lanes[0].track.layer)? >= floor_nm - 1e-6 {
                negative_path = Some(path);
                break;
            }
        }
        let negative_path = negative_path.ok_or_else(|| {
            CommandError::InvalidParams(format!(
                "rounding the meander to whole nanometres would bring the two tracks closer than their {floor_nm:.0} nm centre-to-centre distance; change amplitude_max_nm, the corners or the spacing"
            ))
        })?;
        let paths = [positive_path, negative_path];
        if let Some(path) = paths.iter().find(|path| path.points.len() > MAX_PATH_POINTS) {
            return Err(CommandError::InvalidParams(format!(
                "the meander needs {} path points; a path holds at most {MAX_PATH_POINTS}",
                path.points.len()
            )));
        }
        let pair_indexes = [lanes[0].index, lanes[1].index];
        for (lane, path) in lanes.iter().zip(&paths) {
            check_lane(view, &query, lane, path, pair_indexes, spacing)?;
        }
        Ok((plan, paths))
    };
    let (plan, paths) = if layout == Layout::Fit {
        meander::fitting(&spec, near.map(|near| (near - run.from_nm.round() as i64).max(0)), |_| None, attempt)
    } else {
        attempt(&spec)
    }?;
    drop(query);

    let dry_run = params["dry_run"].as_bool() == Some(true);
    let side_run = |i: usize| json!({"tracks": [tracks[i]], "points": paths[i].points, "arcs": paths[i].arcs});
    let mut replace = json!({
        "runs": [side_run(0), side_run(1)],
        "dry_run": dry_run,
    });
    for key in ["board", "expected_revision"] {
        if let Some(value) = params.get(key) {
            replace[key] = value.clone();
        }
    }
    let added: [f64; 2] = [0, 1].map(|i| paths[i].length() - geometry::distance(lanes[i].track.start, lanes[i].track.end));
    let mean_added = (added[0] + added[1]) / 2.;
    let length = baseline.map(|baseline| {
        let after = |before: Option<i64>, added: f64| before.map(|before| (before as f64 + added).round() as i64);
        let (positive_after, negative_after) = (after(baseline.sides[0], added[0]), after(baseline.sides[1], added[1]));
        let skew = |positive: Option<i64>, negative: Option<i64>| positive.zip(negative).map(|(positive, negative)| positive - negative);
        let mean_after = reported_mean(baseline.length_nm, mean_added, positive_after, negative_after);
        let mut length = json!({
            "scope": baseline.scope,
            "before_nm": baseline.length_nm,
            "target_nm": baseline.target_nm,
            "after_nm": mean_after,
            "error_nm": mean_after - baseline.target_nm,
            "positive": {"before_nm": baseline.sides[0], "after_nm": positive_after},
            "negative": {"before_nm": baseline.sides[1], "after_nm": negative_after},
            "skew_nm": {"before": skew(baseline.sides[0], baseline.sides[1]), "after": skew(positive_after, negative_after)},
        });
        if let Some(group) = baseline.group {
            length["matching_group"] = group;
        }
        length
    });
    // Each side's new path, so a live preview can draw exactly what the replacement places.
    let side_report = |i: usize| json!({"track": tracks[i], "added_nm": added[i].round() as i64, "points": paths[i].points, "arcs": paths[i].arcs});
    let report = json!({
        "dry_run": dry_run,
        "pair": pair.id,
        "name": pair.name,
        "layer": lanes[0].track.layer,
        "width_nm": width_nm,
        "gap_nm": (pitch_nm - width_nm as f64).round() as i64,
        "side": side,
        "layout": layout,
        "bumps": plan.bumps,
        "amplitude_nm": {"min": plan.amplitude_nm.0, "max": plan.amplitude_nm.1},
        "pitch_nm": plan.pitch_nm,
        "bump_pitch_nm": plan.bump_pitch_nm,
        "corners": corners,
        "chamfer_nm": (corners == Corners::Chamfer).then_some(plan.chamfer_nm),
        "radius_nm": (corners == Corners::Round).then_some(plan.chamfer_nm),
        "spacing_nm": spacing,
        "spacing_from": spacing_from,
        "run": {"start": to_board(0., 0.), "end": to_board(run_nm as f64, 0.), "length_nm": run_nm},
        "requested_added_nm": add,
        "added_nm": mean_added.round() as i64,
        "error_nm": (mean_added - add as f64).round() as i64,
        "positive": side_report(0),
        "negative": side_report(1),
        "skew_added_nm": (added[0] - added[1]).round() as i64,
        "length": length,
    });
    Ok(TunePlan { replace, report })
}

impl Session {
    /// Meander both tracks of a straight differential-pair run together; see [`plan`].
    ///
    /// `pair` is a saved pair's UUID and `positive_track` and `negative_track` two straight
    /// segments of its positive and negative nets, unlocked, on one layer, of one width, parallel
    /// and side by side. Exactly one of `add_length_nm`, `target_length_nm` (the pair's mean
    /// length as a matching group measures it) and `group` with the pair's `member` is required;
    /// `at_most` makes `add_length_nm` a cap at what the run holds ([`single::at_most`]).
    /// `spacing_nm` defaults to [`single::default_spacing`] for the pair's nets; `side` is seen
    /// looking along the positive track from its start point. A pair that needs review, a track
    /// off its net, tracks that do not form one coupled run (including tracks further apart than a
    /// coupled gap; see [`coupled_run`]), a target at or below the current
    /// mean, or a bump within clearance of other copper, within the spacing of same-net copper
    /// or within the board's edge clearance is refused, the object named. Every refusal leaves
    /// board, revision and history unchanged; `dry_run` plans and checks the same way and
    /// publishes nothing. Both tracks are replaced in one undo step. The reply carries
    /// `revision` and `tune_pair_length` with the plan, each track's added length, the skew it
    /// adds, the lengths before and after for a target, and the nested `replace_track_path`
    /// report.
    ///
    /// Planning and the replacement run as one copper job, the job the live editor runs on its
    /// worker; this drains it and publishes through the same guarded commit.
    pub(crate) fn tune_pair_length(&mut self, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.prepare_copper_edit(TUNE_PAIR_LENGTH, params)?;
        while !job.step(usize::MAX) {}
        let prepared = job.take_result()?.ok_or_else(|| CommandError::Unavailable("Pair length tuning returned no result.".into()))?;
        self.commit_copper_edit_with_report(prepared)?.1.ok_or_else(|| CommandError::Unavailable("Pair length tuning returned no report.".into()))
    }
}

#[cfg(test)]
mod tests;
