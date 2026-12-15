//! Route both members of a saved differential pair along one centerline in one undo step.
//!
//! The caller gives the pair, its start pads, a centerline at multiples of 45°, the track
//! width and the edge-to-edge gap. [`geometry`] offsets the centerline into the two coupled
//! tracks at a constant pitch and fans each track in from its pad, and out to an optional end
//! pad. This module checks the pads against the pair's nets, checks both tracks against each
//! other at the clearance between the pair's nets and against all other copper and the board
//! edge with the clearance rules DRC uses, and builds the candidate the copper job then
//! validates and publishes like any `pcb.add_tracks` route.
use super::*;
use crate::board::{clearance, clearance::ClearanceQuery, route_length, work::Source};
use crate::nets::{ClassTarget, PairState};
use geometry::{Offset, Side};

pub(super) mod geometry;

/// Route both tracks of a saved differential pair along one centerline, with fan-in from
/// their start pads and optional fan-out to end pads, in one undo step.
pub const ROUTE_PAIR: &str = "pcb.route_pair";

/// Which member of a saved differential pair a board net is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairRole {
    /// The pair's positive net; its pads go in `start_positive` and `end_positive`.
    Positive,
    /// The pair's negative net; its pads go in `start_negative` and `end_negative`.
    Negative,
}

/// A saved differential pair as one board resolves it, for an interactive tool that picks the
/// pair from a pad before it calls [`ROUTE_PAIR`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardPair {
    /// The pair record's UUID, the command's `pair` parameter.
    pub id: Uuid,
    /// The pair's display name.
    pub name: String,
    /// Board net membership index of the positive member, in the index space of
    /// `PadView::net_membership`.
    pub positive: usize,
    /// Board net membership index of the negative member.
    pub negative: usize,
}

impl BoardPair {
    /// The membership of the member other than `role`.
    pub fn partner(&self, role: PairRole) -> usize {
        match role {
            PairRole::Positive => self.negative,
            PairRole::Negative => self.positive,
        }
    }

    /// The role of board net `membership` in this pair, or `None` when it is not a member.
    pub fn role(&self, membership: usize) -> Option<PairRole> {
        if membership == self.positive {
            Some(PairRole::Positive)
        } else if membership == self.negative {
            Some(PairRole::Negative)
        } else {
            None
        }
    }
}

/// Find the saved differential pair with a member on board net `membership`, resolving members
/// as `pcb.route_pair` does. Pairs whose members do not resolve on this board are skipped;
/// `Ok(None)` means no saved pair has a member on that net.
///
/// Errors, with a message for the status bar, when the matching pair awaits review (the command
/// would refuse it) or its two members resolve to the same board net.
pub fn pair_for_membership(view: BoardView<'_>, membership: usize) -> Result<Option<(BoardPair, PairRole)>, String> {
    let project = view.project();
    let resolve = |net: Uuid| {
        let target = ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net };
        crate::board::power::resolve_net_membership(project, view, &target).ok().map(|(membership, _)| membership)
    };
    for pair in project.differential_pairs() {
        let (Some(positive), Some(negative)) = (resolve(pair.positive), resolve(pair.negative)) else { continue };
        let found = BoardPair { id: pair.id, name: pair.name.clone(), positive, negative };
        let Some(role) = found.role(membership) else { continue };
        if let PairState::NeedsReview { reason } = &pair.state {
            return Err(format!("Differential pair {} needs review ({reason}); review it in Rules before routing it.", pair.name));
        }
        if positive == negative {
            return Err(format!("The nets of differential pair {} are connected to each other.", pair.name));
        }
        return Ok(Some((found, role)));
    }
    Ok(None)
}

/// One member of the pair as this route resolves it.
struct Member {
    /// `positive` or `negative`, for refusals and the report.
    role: &'static str,
    /// Persistent net UUID from the pair record.
    net: Uuid,
    /// The net's display name, or its UUID when it has none.
    name: String,
    /// Board net membership index, the index space of clearance-query `intended_nets`.
    membership: usize,
    /// Start pad centre and its `{footprint, pad}` address.
    start: (Point, Value),
    /// End pad centre and address, when end pads were given.
    end: Option<(Point, Value)>,
}

/// Resolve one pad parameter on `layer`: where a track meets it and its address. The pad must exist, have
/// copper on the route's layer, and belong to `membership`; each refusal names the parameter,
/// the pad and its footprint reference, and the nets involved.
fn pad_on_net(
    view: BoardView<'_>,
    query: &ClearanceQuery,
    params: &Value,
    key: &str,
    layer: Uuid,
    (role, membership, net_name): (&str, usize, &str),
) -> Result<(Point, Value), CommandError> {
    let name = crate::board::power::pad_name(params, key)?;
    let (footprint_id, number) = name.split_once(':').unwrap_or((&name, ""));
    let footprint = view
        .footprints()
        .find(|footprint| footprint.id == footprint_id)
        .ok_or_else(|| CommandError::NotFound(format!("{key}: unknown footprint {footprint_id}")))?;
    let reference = if footprint.reference.is_empty() { footprint_id.to_owned() } else { footprint.reference.to_string() };
    let pad = footprint
        .pads
        .iter()
        .find(|pad| pad.number == number)
        .ok_or_else(|| CommandError::NotFound(format!("{key}: {reference} has no pad {number}")))?;
    let object = query
        .objects()
        .iter()
        .find(|object| object.kind == clearance::ObjectKind::Pad && object.name == name && object.layers.contains(&layer))
        .ok_or_else(|| CommandError::InvalidParams(format!("{key}: pad {number} of {reference} has no copper on the route's layer")))?;
    if object.intended_nets.as_slice() != [membership] {
        let on = object.net.as_deref().map_or_else(|| "no net".to_owned(), |net| format!("net {net}"));
        return Err(CommandError::InvalidParams(format!("{key}: pad {number} of {reference} is on {on}, not the pair's {role} net {net_name}")));
    }
    let at = pad
        .contact_on(layer)
        .ok_or_else(|| CommandError::InvalidParams(format!("{key}: pad {number} of {reference} has no copper a track can end on")))?;
    Ok((at, params[key].clone()))
}

/// Concatenate polyline pieces, dropping a point equal to the one before it.
pub(super) fn join(pieces: &[&[Point]]) -> Vec<Point> {
    let mut points: Vec<Point> = Vec::new();
    for point in pieces.iter().flat_map(|piece| piece.iter()) {
        if points.last() != Some(point) {
            points.push(*point);
        }
    }
    points
}

/// Where a fan may converge, as `start_converge` and `end_converge` name it: next to the pads, or
/// next to the coupled run.
pub const PAIR_CONVERGE: [&str; 2] = ["pads", "pair"];

/// The track a fan reaches: `onward` is the unit direction from `join` into the coupled track.
/// With `converge` given (`"pads"` or `"pair"`), the way that takes its 45° leg there, when the
/// fan has two legs; the later checks then name anything in its way. A two-leg fan without that
/// way is refused, and a straight fan, where the choice has no effect, is kept. Without, the way that
/// converges next to the pads when `clear` accepts it, then the other, else the first that
/// [`geometry::fans`] offers. Refuse a fan that would turn back by more than 90°, naming the pad
/// parameter.
fn fan_for(
    key: &str,
    (pad, converge): (Point, Option<&str>),
    join: Point,
    onward: geometry::Vector,
    clear: impl Fn(&[Point]) -> Result<bool, CommandError>,
) -> Result<Vec<Point>, CommandError> {
    let mut ways = geometry::fans(pad, join, onward);
    if let Some(converge) = converge
        && let Some(index) = ways.iter().position(|way| geometry::converges_at_pad(way) == (converge == "pads"))
    {
        return Ok(ways.swap_remove(index));
    }
    if let Some(converge) = converge
        && ways.iter().any(|way| way.len() > 2)
    {
        let place = if converge == "pads" { "next to the pads" } else { "next to the coupled run" };
        return Err(CommandError::InvalidParams(format!(
            "{key}: the fan cannot converge {place} here, because that way would turn back; choose the other convergence or move the join"
        )));
    }
    let mut order: Vec<usize> = (0..ways.len()).collect();
    order.sort_by_key(|index| !geometry::converges_at_pad(&ways[*index]));
    for index in order {
        if ways.len() == 1 || clear(&ways[index])? {
            return Ok(ways.swap_remove(index));
        }
    }
    ways.into_iter().next().ok_or_else(|| {
        CommandError::InvalidParams(format!(
            "{key}: the pad lies behind the pair's end of the centerline, so its fan-in would turn back; start or end the centerline farther from the pads"
        ))
    })
}

/// The first other copper, or board edge, that a track along `points` would come within
/// clearance of, described for a refusal; `None` when the way is clear. The edge clearance is
/// the net class's when one applies to the copper a segment joins, as DRC resolves it.
fn obstacle(
    (view, query, outline): (BoardView<'_>, &ClearanceQuery, &crate::board::drc::Outline),
    rules: crate::board::rules::Values,
    (layer, membership, radius): (Uuid, usize, f64),
    points: &[Point],
) -> Result<Option<String>, CommandError> {
    for pair in points.windows(2) {
        let contour = PadContour::capsule(pair[0], pair[1], radius);
        let probe = query.probe_membership(&contour, &[layer], &[membership], None)?;
        let edge_clearance = probe.probe_rules.as_ref().map_or(rules, |applied| applied.hard_values(rules)).edge_clearance_nm;
        if let Some(decision) = probe.decisions.iter().find(|decision| decision.conflicting_nets || decision.clearance_violation) {
            let object = &query.objects()[decision.second];
            return Ok(Some(format!(
                "would {}, inside the {} nm clearance; route the centerline around it",
                super::tune::approach(decision.gap_nm, &super::tune::describe(view, object)),
                decision.clearance_nm
            )));
        }
        if !outline.allows_copper(&contour, edge_clearance) {
            return Ok(Some(format!("would leave the board or come within the {edge_clearance} nm edge clearance")));
        }
    }
    Ok(None)
}

/// The `pcb.measure_routes` result for one member net on the candidate board: the net's
/// routed length and, with end pads, the pad-to-pad path status and length. A measurement the
/// candidate cannot make is reported as `{"error": …}` rather than refusing the route.
fn measured(candidate: &Project, board: Uuid, target: &Value, member: &Member) -> Value {
    let mut query = json!({"board": board, "target": target});
    if let Some((_, end)) = &member.end {
        query["from"] = member.start.1.clone();
        query["to"] = end.clone();
    }
    match route_length::measure_routes(candidate, &query) {
        Ok(report) => {
            let path = &report["path"];
            json!({
                "net_length_nm": report["totals"]["length_nm"],
                "path": if path.is_null() { Value::Null } else { json!({"status": path["status"], "length_nm": path["length_nm"], "reasons": path["reasons"]}) },
            })
        }
        Err(error) => json!({"error": error.to_string()}),
    }
}

/// Plan the pair route against the copper job's captured snapshot and build its candidate:
/// both full tracks (fan-in, coupled run, fan-out) added on `layer` at `width_nm`, with the
/// `route_pair` report. Nothing is published here; the copper job validates the candidate's
/// contacts and nets and publishes it, or drops it for a `dry_run`.
///
/// Refused, with the board unchanged, when: the pair is unknown or awaiting review; the layer
/// is not a copper layer; `width_nm` is below the board minimum; `gap_nm` is zero or below the
/// clearance between the pair's nets; only one end pad is given; a pad is missing, has no
/// copper on the layer, or is not on its member's net; the centerline is malformed (see
/// [`geometry::check_centerline`]) or a bend is too tight for the pitch; a fan would turn back;
/// the two tracks come within their clearance of each other; or either track would come within
/// clearance of other copper or the board edge (the net class's edge clearance when one
/// applies, as DRC resolves it), the obstacle named.
pub(super) fn candidate(source: &Source, params: &Value) -> Result<CandidateEdit, CommandError> {
    let project = source.snapshot.as_ref();
    let view = project.board_view(source.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let pair_id: Uuid = param(params, "pair")?;
    let layer: Uuid = param(params, "layer")?;
    let width_nm: i64 = param(params, "width_nm")?;
    let gap_nm: i64 = param(params, "gap_nm")?;
    let centerline: Vec<Point> = param(params, "centerline")?;
    let dry_run = params["dry_run"].as_bool() == Some(true);
    if params.get("end_positive").is_some() != params.get("end_negative").is_some() {
        return Err(CommandError::InvalidParams("give both end_positive and end_negative, or neither".into()));
    }
    let pair = project
        .differential_pairs()
        .binary_search_by_key(&pair_id, |pair| pair.id)
        .map(|index| project.differential_pairs()[index].clone())
        .map_err(|_| CommandError::NotFound(format!("unknown differential pair {pair_id}")))?;
    if let PairState::NeedsReview { reason } = &pair.state {
        return Err(CommandError::InvalidParams(format!("pair {} needs review ({reason}); review it before routing", pair.name)));
    }
    if !copper_layer_ids(project).contains(&layer) {
        return Err(CommandError::InvalidParams("layer must be a copper layer of the board setup".into()));
    }
    let rules = source.effective.values;
    if width_nm < rules.min_track_width_nm {
        return Err(CommandError::InvalidParams(format!(
            "width_nm {width_nm} is below the board's {} nm minimum track width",
            rules.min_track_width_nm
        )));
    }
    if gap_nm <= 0 {
        return Err(CommandError::InvalidParams("gap_nm must be above zero; the two tracks may not touch".into()));
    }
    geometry::check_centerline(&centerline).map_err(CommandError::InvalidParams)?;

    let query = ClearanceQuery::for_source(source)?;
    let resolve = |role: &'static str, net: Uuid| -> Result<(usize, String, Value), CommandError> {
        let target = ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net };
        let (membership, _) = crate::board::power::resolve_net_membership(project, view, &target)?;
        let name = view.net_membership_name(membership).unwrap_or_else(|| net.to_string());
        let target = serde_json::to_value(&target).map_err(|error| CommandError::Unavailable(format!("{role} net target: {error}")))?;
        Ok((membership, name, target))
    };
    let (positive_membership, positive_name, positive_target) = resolve("positive", pair.positive)?;
    let (negative_membership, negative_name, negative_target) = resolve("negative", pair.negative)?;
    if positive_membership == negative_membership {
        return Err(CommandError::InvalidParams(format!("the pair's nets {positive_name} and {negative_name} are connected to each other")));
    }
    let between = query.membership_clearance(&[positive_membership], &[negative_membership]);
    if gap_nm < between {
        return Err(CommandError::InvalidParams(format!(
            "gap_nm {gap_nm} is below the {between} nm clearance between {positive_name} and {negative_name}; widen the gap or relax the rule"
        )));
    }
    let mut members = Vec::with_capacity(2);
    for (role, net, membership, name) in
        [("positive", pair.positive, positive_membership, positive_name), ("negative", pair.negative, negative_membership, negative_name)]
    {
        let start = pad_on_net(view, &query, params, &format!("start_{role}"), layer, (role, membership, &name))?;
        let end_key = format!("end_{role}");
        let end = params.get(&end_key).map(|_| pad_on_net(view, &query, params, &end_key, layer, (role, membership, &name))).transpose()?;
        members.push(Member { role, net, name, membership, start, end });
    }

    // Offset both sides; a bend too tight on either side refuses the pair.
    let half_pitch = (gap_nm + width_nm) as f64 / 2.;
    let offset = |side: Side| match geometry::offset(&centerline, side, half_pitch) {
        Offset::Track(points) => Ok(points),
        Offset::TooTight { segment, length_nm, needed_nm } => Err(CommandError::InvalidParams(format!(
            "the bend at centerline segment {segment} (points {segment} and {}) is too tight for a {} nm pitch: the segment is {length_nm} nm and needs at least {needed_nm} nm; lengthen it or reduce width_nm or gap_nm",
            segment + 1,
            gap_nm + width_nm
        ))),
    };
    let (left, right) = (offset(Side::Left)?, offset(Side::Right)?);
    // The positive track takes the side that keeps both fans shortest.
    let cost = |positive: &[Point], negative: &[Point]| {
        let ends = |member: &Member, track: &[Point]| {
            geometry::distance(member.start.0, track[0]) + member.end.as_ref().map_or(0., |(at, _)| geometry::distance(*at, track[track.len() - 1]))
        };
        ends(&members[0], positive) + ends(&members[1], negative)
    };
    let positive_side = if cost(&right, &left) < cost(&left, &right) { Side::Right } else { Side::Left };
    let coupled = |side: Side| if side == Side::Left { &left } else { &right };

    // Full tracks: fan-in, coupled run, fan-out. Where a fan's diagonal next to the pad would come
    // too close to other copper, such as the partner's pad, it leaves the pad straight and
    // converges next to the coupled run instead.
    let radius = width_nm as f64 / 2.;
    let outline = view.outline_edges();
    let mut tracks = Vec::with_capacity(2);
    for (member, side) in members.iter().zip([positive_side, positive_side.other()]) {
        let run = coupled(side);
        let last = run.len() - 1;
        let clear = |points: &[Point]| Ok(obstacle((view, &query, &outline), rules, (layer, member.membership, radius), points)?.is_none());
        let fan_in = fan_for(
            &format!("start_{}", member.role),
            (member.start.0, params["start_converge"].as_str()),
            run[0],
            geometry::direction(run[0], run[1]),
            clear,
        )?;
        let fan_out = match &member.end {
            Some((at, _)) => {
                let mut out = fan_for(
                    &format!("end_{}", member.role),
                    (*at, params["end_converge"].as_str()),
                    run[last],
                    geometry::direction(run[last], run[last - 1]),
                    clear,
                )?;
                out.reverse();
                out
            }
            None => vec![run[last]],
        };
        tracks.push((join(&[fan_in.as_slice(), run.as_slice(), fan_out.as_slice()]), fan_in, fan_out));
    }

    // The two tracks against each other, at the clearance between the pair's nets.
    let capsules = |points: &[Point]| points.windows(2).map(|pair| PadContour::capsule(pair[0], pair[1], radius)).collect::<Vec<_>>();
    let (positive_copper, negative_copper) = (capsules(&tracks[0].0), capsules(&tracks[1].0));
    for a in &positive_copper {
        for b in &negative_copper {
            let gap = a.gap(b);
            if gap + 1e-3 < between as f64 {
                let at = a.gap_midpoint(b);
                let how = if gap <= 0. { "touch".to_owned() } else { format!("come {gap:.0} nm apart") };
                return Err(CommandError::InvalidParams(format!(
                    "the positive and negative tracks would {how} near ({}, {}), inside the {between} nm clearance between them; move the centerline's ends or the pads' approach",
                    at.x_nm, at.y_nm
                )));
            }
        }
    }

    // Both tracks against all other copper and the board edge, as DRC checks them.
    for (member, (points, _, _)) in members.iter().zip(&tracks) {
        if let Some(obstacle) = obstacle((view, &query, &outline), rules, (layer, member.membership, radius), points)? {
            return Err(CommandError::InvalidParams(format!("the {} track {obstacle}", member.role)));
        }
    }
    drop(query);

    // The candidate: both tracks appended in path order, positive first.
    let mut board_tracks = project.board.tracks.clone();
    let mut vias = project.board.vias.clone();
    validate_counts(board_tracks.len() + tracks.iter().map(|(points, _, _)| points.len() - 1).sum::<usize>(), vias.len())
        .map_err(CommandError::InvalidParams)?;
    let mut added = BTreeSet::new();
    let mut ids: [Vec<Uuid>; 2] = Default::default();
    for ((points, _, _), ids) in tracks.iter().zip(&mut ids) {
        for pair in points.windows(2) {
            let id = crate::fresh_id()?;
            added.insert(id);
            ids.push(id);
            board_tracks.push(Track { id, locked: false, layer, width_nm, start: pair[0], end: pair[1] });
        }
    }
    validate(project, &mut board_tracks, &mut vias).map_err(CommandError::InvalidParams)?;
    let mut next = project.clone();
    std::sync::Arc::make_mut(&mut next.board).tracks = board_tracks;

    // Coupled gap, measured edge to edge between matching coupled segments.
    let (positive_run, negative_run) = (coupled(positive_side), coupled(positive_side.other()));
    let coupled_gaps: Vec<f64> = positive_run
        .windows(2)
        .zip(negative_run.windows(2))
        .map(|(a, b)| PadContour::capsule(a[0], a[1], radius).gap(&PadContour::capsule(b[0], b[1], radius)))
        .collect();
    let board = source.target.board;
    let report_member = |index: usize, target: &Value, run: &[Point]| {
        let member = &members[index];
        let (points, fan_in, fan_out) = &tracks[index];
        json!({
            "net": member.net,
            "name": member.name,
            "start": member.start.1,
            "end": member.end.as_ref().map(|(_, address)| address.clone()),
            "points": points,
            "length_nm": geometry::path_length(points).round() as i64,
            "coupled_nm": geometry::path_length(run).round() as i64,
            "fan_in_nm": {
                "start": geometry::path_length(fan_in).round() as i64,
                "end": member.end.as_ref().map(|_| geometry::path_length(fan_out).round() as i64),
            },
            "track_ids": if dry_run { Vec::new() } else { ids[index].clone() },
            "routed": measured(&next, board, target, member),
        })
    };
    let positive = report_member(0, &positive_target, positive_run);
    let negative = report_member(1, &negative_target, negative_run);
    let skew = positive["length_nm"].as_i64().unwrap_or_default() - negative["length_nm"].as_i64().unwrap_or_default();
    let report = json!({"route_pair": {
        "dry_run": dry_run,
        "board": board,
        "pair": pair.id,
        "name": pair.name,
        "layer": layer,
        "width_nm": width_nm,
        "gap_nm": gap_nm,
        "pitch_nm": gap_nm + width_nm,
        "clearance_nm": between,
        "positive_side": positive_side.name(),
        "coupled": {
            "centerline_nm": geometry::path_length(&centerline).round() as i64,
            "gap_nm": {
                "min": coupled_gaps.iter().copied().reduce(f64::min).map(|gap| gap.round() as i64),
                "max": coupled_gaps.iter().copied().reduce(f64::max).map(|gap| gap.round() as i64),
            },
        },
        "positive": positive,
        "negative": negative,
        "skew_nm": skew,
    }});
    Ok(CandidateEdit {
        candidate: Some(next),
        added,
        displaced: Default::default(),
        route: RouteIndex::new(),
        replacements: None,
        report: Some(report),
        first_segment_width_nm: None,
        contact_check: None,
        created: None,
    })
}

impl Session {
    /// Route both tracks of a saved differential pair along one centerline; see [`candidate`]
    /// for the inputs and refusals. Every refusal leaves board, revision and history unchanged;
    /// `dry_run` plans and validates the same way and publishes nothing. The reply carries
    /// `revision` and `route_pair` with both tracks' points, coupled and fan-in lengths, each
    /// net's routed length as `pcb.measure_routes` measures it on the routed board, and the new
    /// track IDs (empty on a dry run).
    ///
    /// Planning and validation run as one copper job, the job the live editor runs on its
    /// worker; this drains it and publishes through the same guarded commit, in one undo step.
    pub(crate) fn route_pair(&mut self, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.prepare_copper_edit(ROUTE_PAIR, params)?;
        while !job.step(usize::MAX) {}
        let prepared = job.take_result()?.ok_or_else(|| CommandError::Unavailable("Pair routing returned no result.".into()))?;
        self.commit_copper_edit_with_report(prepared)?.1.ok_or_else(|| CommandError::Unavailable("Pair routing returned no report.".into()))
    }
}

#[cfg(test)]
mod tests;
