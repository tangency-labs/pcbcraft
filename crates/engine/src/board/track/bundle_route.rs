//! Route several nets side by side along one centerline in one undo step.
//!
//! The caller gives one start per net, a centerline at multiples of 45°, a copper layer and the
//! edge-to-edge gap between neighbouring tracks. The tracks take their places across the bundle
//! in the order their starts lie across its first segment, so they never have to cross;
//! [`geometry`], shared with the pair router, offsets the centerline into one lane per net and
//! fans each lane in from its start and out to an optional end. The tracks are checked against
//! each other at the clearance between their nets, then against all other copper and the board
//! edge with the rules DRC uses, before the copper job validates and publishes the candidate
//! like any `pcb.add_tracks` route.
use super::pair_route::geometry::{self, Vector};
use super::*;
use crate::board::{clearance, clearance::ClearanceQuery, work::Source};

/// Route 2 to [`MAX_NETS`] nets side by side along one centerline in one undo step.
pub const ROUTE_BUNDLE: &str = "pcb.route_bundle";
/// Most nets one command routes together.
pub const MAX_NETS: usize = 32;

/// Which end of a stored track a bundle joins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum TrackEnd {
    Start,
    End,
}

/// Existing copper a lane starts from or ends at: a pad, a via or one end of a track.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
enum Joint {
    Pad(PadJoint),
    Via(ViaJoint),
    Track(TrackJoint),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PadJoint {
    footprint: String,
    pad: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ViaJoint {
    via: Uuid,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TrackJoint {
    track: Uuid,
    at: TrackEnd,
}

/// The schema of `starts` and `ends`.
pub(crate) fn joints_schema() -> Value {
    let id = crate::ParamKind::TrackId.schema();
    json!({"type":"array","minItems":2,"maxItems":MAX_NETS,"uniqueItems":true,"items":{"oneOf":[
        pad_address_schema(),
        {"type":"object","additionalProperties":false,"required":["via"],"properties":{"via":id}},
        {"type":"object","additionalProperties":false,"required":["track","at"],"properties":{"track":id,"at":{"enum":["start","end"]}}}
    ]}})
}

/// Parse a distinct `starts` or `ends` list; the copper itself is resolved on the board later.
fn joints(value: &Value) -> Option<Vec<Joint>> {
    let items = value.as_array().filter(|items| (2..=MAX_NETS).contains(&items.len()))?;
    let distinct = items.iter().enumerate().all(|(index, item)| !items[..index].contains(item));
    let valid = |item: &Value| match serde_json::from_value::<Joint>(item.clone()).ok()? {
        Joint::Pad(_) if pad_address(item).is_none() => None,
        joint => Some(joint),
    };
    distinct.then(|| items.iter().map(valid).collect()).flatten()
}

/// Whether `value` is a well-formed `starts` or `ends` list.
pub(crate) fn valid_joints(value: &Value) -> bool {
    joints(value).is_some()
}

/// One resolved joint: where the lane meets the copper and the net that copper is on.
struct Resolved {
    at: Point,
    membership: usize,
    /// The net's name, or a description of the copper for a net without one.
    label: String,
}

/// Resolve a joint on `layer`. Refuses, naming the parameter and the copper, when the object
/// does not exist, has no copper on the layer, or is on no net or on several.
fn resolve(view: BoardView<'_>, query: &ClearanceQuery, key: &str, joint: &Joint, layer: Uuid) -> Result<Resolved, CommandError> {
    let unknown = |what: String| CommandError::NotFound(format!("{key}: unknown {what}"));
    let (kind, name, at) = match joint {
        Joint::Pad(PadJoint { footprint, pad }) => {
            let placed = view.footprints().find(|candidate| candidate.id == *footprint).ok_or_else(|| unknown(format!("footprint {footprint}")))?;
            let land = placed.pads.iter().find(|candidate| candidate.number == *pad).ok_or_else(|| unknown(format!("pad {pad} of {footprint}")))?;
            (clearance::ObjectKind::Pad, format!("{footprint}:{pad}"), land.center)
        }
        Joint::Via(ViaJoint { via }) => {
            let found = view.vias().iter().find(|candidate| candidate.id == *via).ok_or_else(|| unknown(format!("via {via}")))?;
            (clearance::ObjectKind::Via, via.to_string(), found.at)
        }
        Joint::Track(TrackJoint { track, at }) => {
            let found = view.tracks().iter().find(|candidate| candidate.id == *track).ok_or_else(|| unknown(format!("track {track}")))?;
            (clearance::ObjectKind::Track, track.to_string(), if *at == TrackEnd::Start { found.start } else { found.end })
        }
    };
    let object = query
        .objects()
        .iter()
        .find(|object| object.kind == kind && object.name == name && object.layers.contains(&layer))
        .ok_or_else(|| CommandError::InvalidParams(format!("{key}: that copper is not on the route's layer")))?;
    let what = super::tune::describe(view, object);
    match object.intended_nets.as_slice() {
        [membership] => {
            let label = view.net_membership_name(*membership).unwrap_or(what);
            Ok(Resolved { at, membership: *membership, label })
        }
        [] => Err(CommandError::InvalidParams(format!("{key}: {what} is on no net"))),
        _ => Err(CommandError::InvalidParams(format!("{key}: {what} joins several nets; fix that contact first"))),
    }
}

/// One net's place in the bundle, in lane order from the left of the centerline to its right.
struct Lane {
    /// This net's position in the request's `starts`.
    index: usize,
    start: Resolved,
    end: Option<Resolved>,
    width_nm: i64,
}

/// One net's finished track.
struct Routed {
    fan_in: Vec<Point>,
    run: Vec<Point>,
    fan_out: Vec<Point>,
    points: Vec<Point>,
}

/// How far `at` lies to the left of the line through `origin` along `onward`.
fn lateral(origin: Point, onward: Vector, at: Point) -> f64 {
    let normal = geometry::left_normal(onward);
    geometry::dot(normal, ((at.x_nm - origin.x_nm) as f64, (at.y_nm - origin.y_nm) as f64))
}

/// Put the lanes in the order their starts lie across the bundle's first segment, leftmost
/// first. Starts level with each other follow their ends, then the order given. Refuses, naming
/// both nets, when two ends lie the other way round across the last segment, because those
/// tracks would have to cross.
fn arrange(lanes: &mut [Lane], centerline: &[Point]) -> Result<(), CommandError> {
    let last = centerline.len() - 1;
    let onward = geometry::direction(centerline[0], centerline[1]);
    let arriving = geometry::direction(centerline[last - 1], centerline[last]);
    let start = |lane: &Lane| lateral(centerline[0], onward, lane.start.at);
    let end = |lane: &Lane| lane.end.as_ref().map_or(0., |end| lateral(centerline[last], arriving, end.at));
    // Whole nanometres: two starts on one 45° line may differ by rounding alone.
    let key = |value: f64| value.round() as i64;
    lanes.sort_by_key(|lane| (-key(start(lane)), -key(end(lane)), lane.index));
    for pair in lanes.windows(2) {
        if key(end(&pair[0])) < key(end(&pair[1])) {
            return Err(CommandError::InvalidParams(format!(
                "{} and {} would cross: their ends lie in the opposite order to their starts across the route; swap the ends or route them separately",
                pair[0].start.label, pair[1].start.label
            )));
        }
    }
    Ok(())
}

/// Two lanes that come too close to each other.
struct Conflict {
    lanes: [usize; 2],
    gap_nm: f64,
    at: Point,
    clearance_nm: i64,
}

/// The first pair of tracks that come within the clearance between their nets, if any.
/// Bounding boxes settle most segment pairs without measuring them.
fn conflict(lanes: &[Lane], tracks: &[Routed], between: impl Fn(usize, usize) -> i64) -> Option<Conflict> {
    let copper: Vec<Vec<([f64; 4], PadContour)>> = lanes
        .iter()
        .zip(tracks)
        .map(|(lane, track)| {
            let capsule = |pair: &[Point]| PadContour::capsule(pair[0], pair[1], lane.width_nm as f64 / 2.);
            track.points.windows(2).map(capsule).map(|contour| (contour.bounds(), contour)).collect()
        })
        .collect();
    for (first, left) in copper.iter().enumerate() {
        for (second, right) in copper.iter().enumerate().skip(first + 1) {
            let clearance_nm = between(first, second);
            let reach = clearance_nm as f64;
            for (a, left) in left {
                for (b, right) in right {
                    if a[0] > b[2] + reach || b[0] > a[2] + reach || a[1] > b[3] + reach || b[1] > a[3] + reach {
                        continue;
                    }
                    let gap_nm = left.gap(right);
                    if gap_nm + 1e-3 < reach {
                        return Some(Conflict { lanes: [first, second], gap_nm, at: left.gap_midpoint(right), clearance_nm });
                    }
                }
            }
        }
    }
    None
}

/// Join every lane to its start and end, taking each fan's 45° leg at the pads or, when
/// `late` is set for that end, at the bundle. Starts further apart than the lanes close up
/// best at the pads, and starts closer together spread best at the bundle.
fn fan_lanes(lanes: &[Lane], runs: &[Vec<Point>], late: [bool; 2]) -> Result<Vec<Routed>, CommandError> {
    let fan = |key: &str, lane: &Lane, at: Point, run: [Point; 2], late: bool| {
        geometry::fan_with(at, run[0], geometry::direction(run[0], run[1]), late).ok_or_else(|| {
            CommandError::InvalidParams(format!(
                "{key}[{}]: {} lies behind that end of the centerline, so its track would turn back; start or end the centerline farther from it",
                lane.index, lane.start.label
            ))
        })
    };
    lanes
        .iter()
        .zip(runs)
        .map(|(lane, run)| {
            let last = run.len() - 1;
            let fan_in = fan("starts", lane, lane.start.at, [run[0], run[1]], late[0])?;
            let fan_out = match &lane.end {
                Some(end) => {
                    let mut out = fan("ends", lane, end.at, [run[last], run[last - 1]], late[1])?;
                    out.reverse();
                    out
                }
                None => vec![run[last]],
            };
            let points = super::pair_route::join(&[fan_in.as_slice(), run.as_slice(), fan_out.as_slice()]);
            Ok(Routed { fan_in, run: run.clone(), fan_out, points })
        })
        .collect()
}

/// Plan the bundle against the copper job's captured snapshot and build its candidate: one
/// track per net (fan-in, parallel run, fan-out) added on `layer`, with the `route_bundle`
/// report. Nothing is published here; the copper job validates the candidate's contacts and
/// nets and publishes it, or drops it for a `dry_run`.
///
/// Refused, with the board unchanged, when: the layer is not a copper layer; `ends` does not
/// match `starts` in number; a joint is missing, not on the layer or not on exactly one net;
/// two starts share a net, or an end is on another net than its start; `gap_nm` is below the
/// clearance between two neighbouring nets; a width breaks a net-class or board minimum; the
/// centerline is malformed (see [`geometry::check_centerline`]) or a bend too tight for the
/// bundle; two nets would have to cross; a fan would turn back; or a track would come within
/// clearance of another one, of other copper or of the board edge, which is named.
pub(super) fn candidate(source: &Source, params: &Value) -> Result<CandidateEdit, CommandError> {
    let project = source.snapshot.as_ref();
    let view = project.board_view(source.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let layer: Uuid = param(params, "layer")?;
    let gap_nm: i64 = param(params, "gap_nm")?;
    let width_nm: Option<i64> = params.get("width_nm").map(|_| param(params, "width_nm")).transpose()?;
    let centerline: Vec<Point> = param(params, "centerline")?;
    let dry_run = params["dry_run"].as_bool() == Some(true);
    let list = |key: &str| joints(&params[key]).ok_or_else(|| CommandError::InvalidParams(format!("{key} must list 2 to {MAX_NETS} places to join")));
    let starts = list("starts")?;
    let ends = params.get("ends").map(|_| list("ends")).transpose()?;
    if ends.as_ref().is_some_and(|ends| ends.len() != starts.len()) {
        return Err(CommandError::InvalidParams("ends must have one entry for each entry of starts, in the same order".into()));
    }
    if !copper_layer_ids(project).contains(&layer) {
        return Err(CommandError::InvalidParams("layer must be a copper layer of the board setup".into()));
    }
    if gap_nm <= 0 {
        return Err(CommandError::InvalidParams("gap_nm must be above zero; the tracks may not touch".into()));
    }
    geometry::check_centerline(&centerline).map_err(CommandError::InvalidParams)?;

    let rules = source.effective.values;
    let query = ClearanceQuery::for_source(source)?;
    let mut lanes: Vec<Lane> = Vec::with_capacity(starts.len());
    for (index, joint) in starts.iter().enumerate() {
        let start = resolve(view, &query, &format!("starts[{index}]"), joint, layer)?;
        if let Some(other) = lanes.iter().find(|lane| lane.start.membership == start.membership) {
            return Err(CommandError::InvalidParams(format!("starts[{}] and starts[{index}] are both on {}", other.index, start.label)));
        }
        let end = match &ends {
            Some(ends) => {
                let key = format!("ends[{index}]");
                let end = resolve(view, &query, &key, &ends[index], layer)?;
                if end.membership != start.membership {
                    return Err(CommandError::InvalidParams(format!("{key} is on {}, but starts[{index}] is on {}", end.label, start.label)));
                }
                Some(end)
            }
            None => None,
        };
        let width_nm = match query.probe_policy(&[start.membership])? {
            Some(policy) => policy.track_width(width_nm)?,
            None => width_nm.unwrap_or(rules.preferred_track_width_nm),
        };
        if width_nm < rules.min_track_width_nm {
            return Err(CommandError::InvalidParams(format!(
                "a {width_nm} nm track for {} is below the board's {} nm minimum track width",
                start.label, rules.min_track_width_nm
            )));
        }
        lanes.push(Lane { index, start, end, width_nm });
    }
    arrange(&mut lanes, &centerline)?;
    let between = |first: usize, second: usize| query.membership_clearance(&[lanes[first].start.membership], &[lanes[second].start.membership]);
    for first in 0..lanes.len() - 1 {
        let clearance = between(first, first + 1);
        if gap_nm < clearance {
            return Err(CommandError::InvalidParams(format!(
                "gap_nm {gap_nm} is below the {clearance} nm clearance between {} and {}; widen the gap or relax the rule",
                lanes[first].start.label,
                lanes[first + 1].start.label
            )));
        }
    }

    let pitches: Vec<f64> = lanes.windows(2).map(|pair| gap_nm as f64 + (pair[0].width_nm + pair[1].width_nm) as f64 / 2.).collect();
    let runs = geometry::lanes(&centerline, &pitches).map_err(|tight| {
        CommandError::InvalidParams(format!(
            "the bend at centerline segment {} (points {} and {}) is too tight for {} tracks: the segment is {} nm and needs at least {} nm; lengthen it, or use a smaller gap or width",
            tight.segment,
            tight.segment,
            tight.segment + 1,
            lanes.len(),
            tight.length_nm,
            tight.needed_nm
        ))
    })?;
    // Where the 45° legs fit depends on how far apart the pads are, so try both ends of the fan.
    let mut first_conflict = None;
    let mut planned = None;
    for late in [[false, false], [true, false], [false, true], [true, true]] {
        if late[1] && ends.is_none() {
            continue;
        }
        let tracks = fan_lanes(&lanes, &runs, late)?;
        match conflict(&lanes, &tracks, between) {
            None => {
                planned = Some(tracks);
                break;
            }
            Some(found) => first_conflict = first_conflict.or(Some(found)),
        }
    }
    let tracks = match (planned, first_conflict) {
        (Some(tracks), _) => tracks,
        (None, Some(Conflict { lanes: [first, second], gap_nm, at, clearance_nm })) => {
            let how = if gap_nm <= 0. { "touch".to_owned() } else { format!("come {gap_nm:.0} nm apart") };
            return Err(CommandError::InvalidParams(format!(
                "the tracks of {} and {} would {how} near ({}, {}), inside the {clearance_nm} nm clearance between them; start the centerline farther from the pads, or across them",
                lanes[first].start.label, lanes[second].start.label, at.x_nm, at.y_nm
            )));
        }
        (None, None) => return Err(CommandError::Unavailable("The bundle could not be planned.".into())),
    };

    // Every track against all other copper and the board edge, as DRC checks them.
    let outline = view.outline_edges();
    for (lane, track) in lanes.iter().zip(&tracks) {
        for pair in track.points.windows(2) {
            let contour = PadContour::capsule(pair[0], pair[1], lane.width_nm as f64 / 2.);
            let probe = query.probe_membership(&contour, &[layer], &[lane.start.membership], None)?;
            let edge_clearance = probe.probe_rules.as_ref().map_or(rules, |applied| applied.hard_values(rules)).edge_clearance_nm;
            if let Some(decision) = probe.decisions.iter().find(|decision| decision.conflicting_nets || decision.clearance_violation) {
                return Err(CommandError::InvalidParams(format!(
                    "the track of {} would {}, inside the {} nm clearance; route the centerline around it",
                    lane.start.label,
                    super::tune::approach(decision.gap_nm, &super::tune::describe(view, &query.objects()[decision.second])),
                    decision.clearance_nm
                )));
            }
            if !outline.allows_copper(&contour, edge_clearance) {
                return Err(CommandError::InvalidParams(format!(
                    "the track of {} would leave the board or come within the {edge_clearance} nm edge clearance",
                    lane.start.label
                )));
            }
        }
    }

    // The candidate: the tracks appended in path order, one net after the other.
    let mut board_tracks = project.board.tracks.clone();
    let mut vias = project.board.vias.clone();
    let count: usize = tracks.iter().map(|track| track.points.len() - 1).sum();
    validate_counts(board_tracks.len() + count, vias.len()).map_err(CommandError::InvalidParams)?;
    let mut added = BTreeSet::new();
    let mut reports = Vec::with_capacity(lanes.len());
    for (place, (lane, track)) in lanes.iter().zip(&tracks).enumerate() {
        let mut ids = Vec::with_capacity(track.points.len() - 1);
        for pair in track.points.windows(2) {
            let id = crate::fresh_id()?;
            added.insert(id);
            ids.push(id);
            board_tracks.push(Track { id, locked: false, layer, width_nm: lane.width_nm, start: pair[0], end: pair[1] });
        }
        let length = |points: &[Point]| geometry::path_length(points).round() as i64;
        reports.push(json!({
            "index": lane.index,
            "lane": place,
            "net": view.net_membership_name(lane.start.membership),
            "start": starts[lane.index],
            "end": ends.as_ref().map(|ends| &ends[lane.index]),
            "width_nm": lane.width_nm,
            "points": track.points,
            "length_nm": length(&track.points),
            "parallel_nm": length(&track.run),
            "fan_in_nm": {"start": length(&track.fan_in), "end": lane.end.as_ref().map(|_| length(&track.fan_out))},
            "track_ids": if dry_run { Vec::new() } else { ids },
        }));
    }
    reports.sort_by_key(|report| report["index"].as_u64());
    let lengths = || reports.iter().filter_map(|report| report["length_nm"].as_i64());
    let report = json!({"route_bundle": {
        "dry_run": dry_run,
        "board": source.target.board,
        "layer": layer,
        "gap_nm": gap_nm,
        "centerline_nm": geometry::path_length(&centerline).round() as i64,
        "length_spread_nm": lengths().max().zip(lengths().min()).map(|(longest, shortest)| longest - shortest),
        "nets": reports,
    }});
    drop(query);
    validate(project, &mut board_tracks, &mut vias).map_err(CommandError::InvalidParams)?;
    let mut next = project.clone();
    std::sync::Arc::make_mut(&mut next.board).tracks = board_tracks;
    Ok(CandidateEdit {
        candidate: Some(next),
        added,
        route: RouteIndex::new(),
        replacements: None,
        report: Some(report),
        first_segment_width_nm: None,
        contact_check: None,
        created: None,
    })
}

impl Session {
    /// Route several nets side by side; see [`candidate`] for the inputs and refusals. Every
    /// refusal leaves board, revision and history unchanged; `dry_run` plans and validates the
    /// same way and publishes nothing. The reply carries `revision` and `route_bundle` with one
    /// entry per net in the order of `starts`: its lane counted from the left of the
    /// centerline, points, lengths and the new track IDs (empty on a dry run).
    ///
    /// Planning and validation run as one copper job, the job the live editor runs on its
    /// worker; this drains it and publishes through the same guarded commit, in one undo step.
    pub(crate) fn route_bundle(&mut self, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.prepare_copper_edit(ROUTE_BUNDLE, params)?;
        while !job.step(usize::MAX) {}
        let prepared = job.take_result()?.ok_or_else(|| CommandError::Unavailable("Bundle routing returned no result.".into()))?;
        self.commit_copper_edit_with_report(prepared)?.1.ok_or_else(|| CommandError::Unavailable("Bundle routing returned no report.".into()))
    }
}

#[cfg(test)]
mod tests;
