//! Length tuning of one straight track segment by a meander, applied through
//! [`super::REPLACE_TRACK_PATH`] so the change is one undo step.
//!
//! The geometry comes from [`super::meander::plan`]. This module resolves the request (a
//! length to add, a target routed length measured as `pcb.measure_routes` measures it, or a
//! matching-group member's target as `pcb.matching_group_report` computes it),
//! takes the default spacing from the clearance rule, refuses a meander whose bumps would come
//! within clearance of other copper or the board edge, and reports the result.
use super::meander::{self, Corners, Layout, PathArc, Side, Spec};
use super::*;
use crate::{
    board::{
        clearance,
        matching_groups::{self, MatchingGroup, Member, Tolerance},
        power::voltage_drop::graph::BoardCopper,
        route_length::{
            self,
            signal_path::{self, PlacedFootprints},
        },
        view::BoardTarget,
    },
    nets::ClassTarget,
};

/// Replace one straight segment with a meander that adds a length or reaches a target
/// routed length, in one undo step.
pub const TUNE_TRACK_LENGTH: &str = "pcb.tune_track_length";

/// The routed length a target refers to, before tuning.
struct Measured {
    /// `net` for the whole net's routed length, `path` for the routed length between two pads,
    /// `group_member` for a matching-group member's length.
    scope: &'static str,
    length_nm: i64,
    target_nm: i64,
    /// For `group_member`: the group, member, target basis and tolerance, echoed in the reply.
    group: Option<Value>,
    /// The track to meander: the requested one, or a path member's default segment.
    track: Uuid,
    /// `request` when the request named the track, `longest_path_segment` when
    /// [`default_tune_track`] chose it.
    track_source: &'static str,
}

/// The straight track the tuner meanders for a group member when the request names none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TuneTrack {
    /// The track's UUID.
    pub(crate) track: Uuid,
    /// Its centerline length.
    pub(crate) length_nm: i64,
    /// The index of the path segment (net crossed) the track is on, when the member is a path.
    pub(crate) segment: Option<usize>,
}

/// Choose the track `pcb.tune_track_length` meanders for `member` of `group` when the request
/// names none: the longest straight track on the member's measured path that is unlocked, used by
/// no other member of the group (so tuning it changes this member alone), and joined to other
/// copper only at its ends ([`on_member_path`]). Equal lengths keep walking order from the `from`
/// pad, so the choice is stable. `lengths` is the group's evaluation, as
/// [`matching_groups::report::evaluate_group`] returns it, and `copper` the board's prepared copper.
/// The measured object lists are whole paths, however long, so a track far along a long path is
/// still a candidate and a sibling's use of it is still seen. A member that is not measured lists
/// no objects where its route is unknown, so every track on such a net is treated as used by it
/// ([`unlisted_sibling_nets`]) and skipped. The member's nets are built once ([`member_pieces`])
/// for all candidates.
///
/// Returns the reason as text when the member is not measured or no track qualifies, including
/// when the member's net topology cannot be built.
pub(crate) fn default_tune_track(
    project: &Project,
    view: BoardView<'_>,
    copper: &BoardCopper<'_>,
    group: &MatchingGroup,
    lengths: &BTreeMap<Member, route_length::MemberLength>,
    member: &Member,
) -> Result<TuneTrack, String> {
    let measured = lengths.get(member).filter(|measured| measured.status == "measured").ok_or_else(|| "the member is not measured".to_owned())?;
    let shared: BTreeSet<Uuid> = group
        .members
        .iter()
        .filter(|other| *other != member)
        .filter_map(|other| lengths.get(other))
        .flat_map(|other| other.objects.iter().copied())
        .collect();
    let unlisted = unlisted_sibling_nets(project, view, group, lengths, member);
    let net_of = |id: &Uuid| measured.segments.iter().find(|segment| segment.objects.contains(id)).and_then(|segment| segment.net);
    let mut skipped_unlisted = false;
    let mut seen = BTreeSet::new();
    let mut candidates: Vec<&Track> = Vec::new();
    for id in &measured.objects {
        if shared.contains(id) || !seen.insert(*id) {
            continue;
        }
        // A track whose net is unknown cannot be cleared of an unlisted route either.
        if !unlisted.is_empty() && net_of(id).is_none_or(|net| unlisted.contains(&net)) {
            skipped_unlisted = true;
            continue;
        }
        if let Ok(index) = view.tracks().binary_search_by_key(id, |track| track.id) {
            let track = &view.tracks()[index];
            if !track.locked {
                candidates.push(track);
            }
        }
    }
    // A stable sort keeps walking order among equal lengths.
    candidates.sort_by_key(|track| std::cmp::Reverse(track.length_nm()));
    let pieces = if candidates.is_empty() { BTreeMap::new() } else { member_pieces(project, view, copper, measured).unwrap_or_default() };
    candidates
        .into_iter()
        .find(|track| whole_piece(&pieces, track.id).is_ok())
        .map(|track| TuneTrack {
            track: track.id,
            length_nm: track.length_nm(),
            segment: measured.segments.iter().find(|segment| segment.objects.contains(&track.id)).map(|segment| segment.index),
        })
        .ok_or_else(|| {
            let mut reason =
                "no unlocked straight track on the member's path, unused by other members, is joined to other copper only at its ends".to_owned();
            if skipped_unlisted {
                reason.push_str("; tracks on a net that another member runs on without a measured route are skipped, since that member may use them");
            }
            reason
        })
}

/// Persistent nets on which a member of `group` other than `member` may run over copper that its
/// evaluation in `lengths` does not list, so any track on them may be on its route: a net member
/// that is not measured, each pair side that is not measured, and each path segment that is not
/// measured. Measured routes list their objects and are not included. A path that is not measured
/// and has no segments, because its series chain could not be chosen (for example two parts in
/// parallel), may take any candidate chain, so every net of `view` on any chain between its pads
/// counts ([`PlacedFootprints::chain_nets`]); when no chain joins the pads, or an end pad is gone
/// or off every net, the path has no route and adds nothing. A net without a registered identity
/// cannot be named and is left out, as is a pair that is no longer stored. A member missing from
/// `lengths` counts as not measured. The board's footprints and net identities are read only
/// when a path needs them.
fn unlisted_sibling_nets(
    project: &Project,
    view: BoardView<'_>,
    group: &MatchingGroup,
    lengths: &BTreeMap<Member, route_length::MemberLength>,
    member: &Member,
) -> BTreeSet<Uuid> {
    let mut nets = BTreeSet::new();
    let mut footprints: Option<PlacedFootprints<'_>> = None;
    let mut registered: Option<BTreeMap<usize, Uuid>> = None;
    for other in group.members.iter().filter(|other| *other != member) {
        let length = lengths.get(other);
        match other {
            Member::Net { net } => {
                if length.is_none_or(|length| length.status != "measured") {
                    nets.insert(*net);
                }
            }
            Member::Pair { .. } => {
                let detail = length.and_then(|length| length.pair.as_ref());
                for side in detail.into_iter().flat_map(|detail| [&detail["positive"], &detail["negative"]]) {
                    if side["status"] != "measured"
                        && let Some(net) = side["net"].as_str().and_then(|net| net.parse().ok())
                    {
                        nets.insert(net);
                    }
                }
            }
            Member::Path { from, to } if length.is_none_or(|length| length.status != "measured" && length.segments.is_empty()) => {
                let placed = footprints.get_or_insert_with(|| PlacedFootprints::new(view));
                let Ok(chain) = placed.chain_nets(&from.geometry_name(), &to.geometry_name()) else { continue };
                let registered = registered.get_or_insert_with(|| signal_path::persistent_nets(project, &view.net_counterparts()));
                nets.extend(chain.iter().filter_map(|membership| registered.get(membership).copied()));
            }
            Member::Path { .. } => {
                let segments = length.into_iter().flat_map(|length| &length.segments);
                nets.extend(segments.filter(|segment| segment.status != "measured").filter_map(|segment| segment.net));
            }
        }
    }
    nets
}

/// Whether a meander segment lies on the original segment's centerline, within 1 nm. Such
/// segments are copper the board already had, so only the bumps are checked.
pub(super) fn on_line(start: Point, end: Point, pair: &[Point]) -> bool {
    let (dx, dy) = ((end.x_nm - start.x_nm) as f64, (end.y_nm - start.y_nm) as f64);
    let length = dx.hypot(dy);
    pair.iter().all(|p| (((p.x_nm - start.x_nm) as f64 * dy - (p.y_nm - start.y_nm) as f64 * dx) / length).abs() <= 1.)
}

/// The default gap between parallel legs of one meander: the clearance rule between the
/// track's net and itself, or three track widths when that is larger, since legs one
/// clearance apart couple and shorten the effective delay. Returns the gap and which rule set
/// it (`clearance_rule` or `three_widths`); a tie reports the clearance rule.
pub(super) fn default_spacing(clearance_nm: i64, width_nm: i64) -> (i64, &'static str) {
    if 3 * width_nm > clearance_nm { (3 * width_nm, "three_widths") } else { (clearance_nm, "clearance_rule") }
}

/// Name a clearance-query object for a refusal by kind and net: `track <uuid>`, `via <uuid>`,
/// `pad 3 of U2` (the footprint's reference, or its ID when the reference is empty or the
/// footprint is not found), or the query's own name for other copper such as a net-tie bridge
/// or a non-plated opening. Copper with a resolved net adds `(net GND)`; other copper adds
/// `(no net)`, and mechanical openings add nothing.
pub(super) fn describe(view: BoardView<'_>, object: &clearance::Object) -> String {
    let what = match object.kind {
        clearance::ObjectKind::Track => format!("track {}", object.name),
        clearance::ObjectKind::Via => format!("via {}", object.name),
        clearance::ObjectKind::Pad => {
            let (footprint, pad) = object.name.split_once(':').unwrap_or((&object.name, ""));
            let reference = view.footprints().find(|f| f.id == footprint).map(|f| f.reference.to_string()).filter(|r| !r.is_empty());
            format!("pad {pad} of {}", reference.as_deref().unwrap_or(footprint))
        }
        clearance::ObjectKind::Other if object.mechanical => return format!("opening {}", object.name),
        clearance::ObjectKind::Other => format!("copper {}", object.name),
    };
    match &object.net {
        Some(net) => format!("{what} (net {net})"),
        None => format!("{what} (no net)"),
    }
}

/// The copper to name when a probe is refused. Copper that touches several nets puts all of them in
/// conflict, its `own` end pad included, so copper of other nets comes first and then the nearest.
/// `None` when nothing conflicts.
pub(super) fn blocking<'a>(
    query: &clearance::ClearanceQuery,
    decisions: &'a [clearance::Decision],
    own: &[usize],
) -> Option<&'a clearance::Decision> {
    let is_own = |decision: &clearance::Decision| query.objects()[decision.second].intended_nets.iter().any(|net| own.contains(net));
    decisions
        .iter()
        .filter(|decision| decision.conflicting_nets || decision.clearance_violation)
        .min_by(|a, b| is_own(a).cmp(&is_own(b)).then(a.gap_nm.total_cmp(&b.gap_nm)))
}

/// Phrase how close a bump comes to `what`: `overlap <what>` when the copper meets or
/// crosses it (gap at or below zero), otherwise `come <gap> nm from <what>` with the real
/// edge-to-edge gap rounded down to whole nanometres, so a gap below a rule never reads as equal.
pub(super) fn approach(gap_nm: f64, what: &str) -> String {
    if gap_nm <= 0. { format!("overlap {what}") } else { format!("come {} nm from {what}", crate::board::gap_text::whole_nm(gap_nm)) }
}

/// Refuse a member kind the tuner cannot reach a group target for. Net and path members are a
/// single routed line, so one segment's meander changes the member length the report compares.
/// A pair member is refused: meandering one side alone adds skew and only half its length to
/// the pair's mean, so it is tuned with `pcb.tune_pair_length`, both tracks
/// together. The match is exhaustive on purpose: a member kind added later fails to compile
/// here until it gets its own refusal or support.
fn check_tunable(member: &matching_groups::Member) -> Result<(), CommandError> {
    match member {
        matching_groups::Member::Net { .. } | matching_groups::Member::Path { .. } => Ok(()),
        matching_groups::Member::Pair { .. } => Err(CommandError::InvalidParams(
            "the member is a differential pair; tuning one side would add skew, so tune both tracks together with pcb.tune_pair_length".into(),
        )),
    }
}

/// Read the optional `at_most` flag, which makes `add_length_nm` a cap: the meander adds the
/// most some bump count reaches up to that length within the amplitude limits, so where the
/// segment (or a pair's side-by-side stretch) cannot hold it, every bump is at full height
/// ([`meander::at_most`]). `adding` tells
/// whether `add_length_nm` was given; the flag is refused with the other modes, whose length is
/// fixed by a target.
pub(super) fn at_most(params: &Value, adding: bool) -> Result<bool, CommandError> {
    let at_most = params.get("at_most").map(|_| param::<bool>(params, "at_most")).transpose()?.unwrap_or(false);
    if at_most && !adding {
        return Err(CommandError::InvalidParams("at_most goes with add_length_nm only; a target sets the length to add".into()));
    }
    Ok(at_most)
}

/// A planned tune: the `pcb.replace_track_path` parameters that apply it, and the
/// `tune_track_length` report without the nested replacement report.
pub(crate) struct TunePlan {
    pub(crate) replace: Value,
    pub(crate) report: Value,
}

/// Measure the length a `target_length_nm` request refers to in `project`: the routed length
/// between `from` and `to` when both are given, otherwise the whole net's. The track must be part
/// of that net and, for a path, of the measured path, joined to other copper only at its two
/// ends so that the whole segment is on the path. A path that is not `measured`
/// (ambiguous, not connected, unsupported) is refused with its reasons.
fn tuning_baseline(project: &Project, params: &Value, track: Uuid) -> Result<Measured, CommandError> {
    let target_nm: i64 = param(params, "target_length_nm")?;
    let target = params.get("target").ok_or_else(|| CommandError::InvalidParams("target_length_nm needs a scoped net `target`".into()))?;
    let mut query = json!({"target": target});
    for key in ["board", "from", "to"] {
        if let Some(value) = params.get(key) {
            query[key] = value.clone();
        }
    }
    let view = project
        .board_view(project.resolve_board(params.get("board").and_then(Value::as_str))?)
        .ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let pieces = route_length::net_pieces(project, view, &BoardCopper::prepare(view)?, &ClassTarget::parse(target)?, track)?;
    if pieces == 0 {
        return Err(CommandError::InvalidParams(format!("track {track} is not routed copper of the target net")));
    }
    let report = &route_length::measure_routes(project, &query)?;
    if report["path"].is_null() {
        let length_nm = report["totals"]["length_nm"].as_i64().unwrap_or_default();
        return Ok(Measured { scope: "net", length_nm, target_nm, group: None, track, track_source: "request" });
    }
    let path = &report["path"];
    if path["status"] != "measured" {
        return Err(CommandError::InvalidParams(format!(
            "the pad-to-pad length is {}: {}",
            path["status"].as_str().unwrap_or("unknown"),
            path["reasons"].as_array().map(|r| r.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("; ")).unwrap_or_default()
        )));
    }
    // The internal report lists every path object; only the command reply caps the list.
    let listed = path["objects"].as_array().is_some_and(|objects| objects.iter().any(|object| object == &json!(track)));
    if !listed {
        return Err(CommandError::InvalidParams(format!("track {track} is not on the routed path between the two pads")));
    }
    // A segment that other copper meets partway along can be only partly on the path, and a
    // bump on the other part would not lengthen it.
    if pieces > 1 {
        return Err(CommandError::InvalidParams(format!(
            "other copper meets track {track} partway along, so the pad-to-pad path may use only part of it; tune a segment joined only at its ends"
        )));
    }
    Ok(Measured { scope: "path", length_nm: path["length_nm"].as_i64().unwrap_or_default(), target_nm, group: None, track, track_source: "request" })
}

/// Measure a matching-group member of `project`'s board `board` against its group's target,
/// both taken from the same evaluation `pcb.matching_group_report` makes, so the tuned length is
/// what the report will compare. The group is found by UUID only and `member` must be one of its
/// stored members. `track` is the requested track; without one, a path member's default segment
/// ([`default_tune_track`]) is tuned, the one the group report names.
///
/// Checks run in this order, so the first refusal names the most basic problem: the group is
/// unknown (`NotFound`); the member is not in it; the member's kind cannot be tuned
/// ([`check_tunable`]); the member is not `measured` ([`member_length`]); no track is named and the
/// member is not a path or has no default segment, or the named track is not on its measured path
/// ([`on_member_path`]); the group has no target, the member is already within tolerance or longer
/// than the target ([`group_target`]); the track also lengthens a longer member that decides the
/// target ([`moving_target`]). Runs before the meander parameters are checked.
fn group_baseline(project: &Project, board: BoardTarget, params: &Value, track: Option<Uuid>) -> Result<Measured, CommandError> {
    let id = matching_groups::group_id(params)?;
    let member = matching_groups::member_param(params)?;
    let view = project.board_view(board).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let group = matching_groups::report::find_group(project, id)?;
    if !group.members.contains(&member) {
        return Err(CommandError::InvalidParams(format!("member {} is not in matching group {id}", json!(member))));
    }
    check_tunable(&member)?;
    let (report, lengths) = matching_groups::report::evaluate_group(project, view, group);
    if report.get("membership_error").is_some() {
        return Err(CommandError::InvalidParams("The matching group includes a pair and one of its own nets. Remove one before tuning.".into()));
    }
    let measured = &lengths[&member];
    let length_nm = member_length(measured)?;
    let copper = BoardCopper::prepare(view)?;
    let (track, track_source) = match track {
        Some(track) => {
            on_member_path(project, view, &copper, measured, track)?;
            (track, "request")
        }
        None if matches!(member, Member::Path { .. }) => {
            let chosen = default_tune_track(project, view, &copper, group, &lengths, &member).map_err(|reason| {
                CommandError::InvalidParams(format!("the path has no segment to tune by default: {reason}; name one with track"))
            })?;
            (chosen.track, "longest_path_segment")
        }
        None => {
            return Err(CommandError::InvalidParams(
                "track is required unless the member is a signal path, whose longest segment is tuned by default".into(),
            ));
        }
    };
    let (target_nm, tolerance_nm) = group_target(group, &report, &lengths, length_nm)?;
    if let Some(shared) = moving_target(group, &lengths, &member, length_nm, tolerance_nm, &[track]) {
        return Err(CommandError::InvalidParams(format!(
            "track {track} is, or may be, also on the longer member {}, which would lengthen by the same amount; tune a segment that only this member uses",
            json!(shared)
        )));
    }
    let group = json!({"group": id, "member": member, "basis": report["target"]["basis"], "tolerance_nm": tolerance_nm});
    Ok(Measured { scope: "group_member", length_nm, target_nm, group: Some(group), track, track_source })
}

/// The compared length of a member measurement, or a refusal giving its status and reasons
/// when it is not `measured`.
pub(super) fn member_length(measured: &route_length::MemberLength) -> Result<i64, CommandError> {
    measured
        .length_nm
        .filter(|_| measured.status == "measured")
        .ok_or_else(|| CommandError::InvalidParams(format!("the member's length is {}: {}", measured.status, measured.reasons.join("; "))))
}

/// Refuse a `track` that is not wholly on a member's measured path: it is not among the path's
/// objects (or the object list is cut short, so that cannot be confirmed), it is on a net of the
/// path without a registered identity, or other copper meets it partway along, so that the path
/// may use only part of it and a bump on the rest would not lengthen it. The track is on one of
/// the measured nets, so it forms at least one piece of exactly one of them. `copper` is the
/// board's prepared copper, shared by a caller that checks several tracks. A net topology that
/// cannot be built fails as [`member_pieces`] does.
pub(super) fn on_member_path(
    project: &Project,
    view: BoardView<'_>,
    copper: &BoardCopper<'_>,
    measured: &route_length::MemberLength,
    track: Uuid,
) -> Result<(), CommandError> {
    if !measured.objects.contains(&track) {
        return Err(CommandError::InvalidParams(if measured.objects_complete {
            format!("track {track} is not on the member's measured path")
        } else {
            format!("the member's measured path is incomplete, so the tuner cannot confirm that track {track} is on it")
        }));
    }
    whole_piece(&member_pieces(project, view, copper, measured)?, track)
}

/// The piece count of every object over all of a member's measured nets
/// ([`route_length::net_piece_counts`]), summed per object, with each net's topology built once.
/// Fails when a net does not resolve or is over the copper cap.
fn member_pieces(
    project: &Project,
    view: BoardView<'_>,
    copper: &BoardCopper<'_>,
    measured: &route_length::MemberLength,
) -> Result<BTreeMap<Uuid, usize>, CommandError> {
    let mut pieces: BTreeMap<Uuid, usize> = BTreeMap::new();
    for net in &measured.nets {
        let net = ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net: *net };
        for (object, count) in route_length::net_piece_counts(project, view, copper, &net)? {
            *pieces.entry(object).or_default() += count;
        }
    }
    Ok(pieces)
}

/// Accept `track` when it is exactly one piece of the member's nets in `pieces`
/// ([`member_pieces`]); refuse it when it is on none of them with a registered identity, or when
/// other copper meets it partway along.
fn whole_piece(pieces: &BTreeMap<Uuid, usize>, track: Uuid) -> Result<(), CommandError> {
    match pieces.get(&track).copied().unwrap_or(0) {
        1 => Ok(()),
        0 => Err(CommandError::InvalidParams(format!(
            "track {track} is on a net of the member's path without a registered identity, so the tuner cannot confirm the whole segment is on the path"
        ))),
        _ => Err(CommandError::InvalidParams(format!(
            "other copper meets track {track} partway along, so the member's path may use only part of it; tune a segment joined only at its ends"
        ))),
    }
}

/// The first reason `length` is missing. A pair also carries notes about a side that was measured,
/// so its reason comes from the side that was not; the other reasons are used when neither side
/// explains it, as for a pair that needs review.
fn missing_reason(length: &route_length::MemberLength) -> Option<&str> {
    let side = length.pair.as_ref().and_then(|pair| {
        let side = ["positive", "negative"].into_iter().map(|side| &pair[side]).find(|side| side["status"] != "measured")?;
        side["reasons"][0].as_str()
    });
    side.or_else(|| length.reasons.first().map(String::as_str))
}

/// Why `group` has no target: its reference, or for a longest-member target the first unmeasured
/// member, by name with the reason its length is missing ([`missing_reason`]), and how many other members are
/// not measured either.
fn missing_target(group: &MatchingGroup, lengths: &BTreeMap<Member, route_length::MemberLength>, reference: bool) -> String {
    let describe = |member: &Member| {
        let length = lengths.get(member);
        let label = matching_groups::findings::member_label(member, length);
        match length.and_then(missing_reason) {
            Some(reason) => format!("{label} is not measured ({reason})"),
            None => format!("{label} is not measured"),
        }
    };
    if reference {
        return group
            .reference
            .as_ref()
            .map_or_else(|| "it has no reference member".to_owned(), |member| format!("its reference {}", describe(member)));
    }
    let mut unmeasured = group.members.iter().filter(|member| lengths.get(member).is_none_or(|length| length.status != "measured"));
    let first = unmeasured.next().map_or_else(|| "a member is not measured".to_owned(), describe);
    let more = match unmeasured.count() {
        0 => String::new(),
        1 => ", 1 other member is not measured either".to_owned(),
        count => format!(", {count} other members are not measured either"),
    };
    format!("{first}{more}, so the longest member is not known")
}

/// The target and tolerance of `group` from its `report` row, for a member measured at
/// `length_nm`. Refuses a group without a target (its reference is not measured, or an absolute
/// group has an unmeasured member, so its longest member is not known), a member already within
/// the tolerance of the target, and a member longer than the target by more than the tolerance,
/// since a meander only adds length. A missing target is explained with the group's name and the
/// unmeasured member that stands in the way ([`missing_target`]).
pub(super) fn group_target(
    group: &MatchingGroup,
    report: &Value,
    lengths: &BTreeMap<Member, route_length::MemberLength>,
    length_nm: i64,
) -> Result<(i64, i64), CommandError> {
    let unmeasured = report["unmeasured"].as_u64().unwrap_or_default();
    let basis = &report["target"]["basis"];
    let target_nm = match report["target"]["length_nm"].as_i64() {
        Some(_) if basis == "longest_member" && unmeasured > 0 => None,
        target => target,
    };
    let Some(target_nm) = target_nm else {
        return Err(CommandError::InvalidParams(format!(
            "matching group {} has no target length: {}",
            group.name,
            missing_target(group, lengths, basis == "reference")
        )));
    };
    let tolerance_nm = report["tolerance"]["length_nm"].as_i64().unwrap_or_default();
    let deviation = length_nm - target_nm;
    if deviation.abs() <= tolerance_nm {
        return Err(CommandError::InvalidParams(format!(
            "the member is already within the group's {tolerance_nm} nm tolerance ({length_nm} nm against the {target_nm} nm target); nothing to change"
        )));
    }
    if deviation > 0 {
        return Err(CommandError::InvalidParams(format!(
            "the member is {length_nm} nm, {deviation} nm longer than the group's {target_nm} nm target; a meander only adds length, so shorten it or tune the other members"
        )));
    }
    Ok((target_nm, tolerance_nm))
}

/// A member whose own length decides the target and grows with any of `tracks`, so lengthening
/// them cannot bring `member` within tolerance: the reference of a relative group, or any member
/// of an absolute group that is longer than `member` by more than the tolerance. Members can share
/// copper when one is a net and another a path through it. A member whose object list is cut
/// short counts as sharing the tracks, since that cannot be ruled out.
pub(super) fn moving_target(
    group: &MatchingGroup,
    lengths: &BTreeMap<Member, route_length::MemberLength>,
    member: &Member,
    length_nm: i64,
    tolerance_nm: i64,
    tracks: &[Uuid],
) -> Option<Member> {
    let decides = |other: &Member| match group.tolerance {
        Tolerance::Absolute { .. } => true,
        Tolerance::RelativeToReference { .. } => group.reference.as_ref() == Some(other),
    };
    group.members.iter().copied().filter(|other| other != member && decides(other)).find(|other| {
        lengths.get(other).is_some_and(|other| {
            other.length_nm.is_some_and(|other| other - length_nm > tolerance_nm)
                && (tracks.iter().any(|track| other.objects.contains(track)) || !other.objects_complete)
        })
    })
}

/// Whether a bump touching this copper, when the segment already joins it, would let the route
/// cut through it: a pad or via joins a track anywhere in its land. A track only joins where it
/// meets, so a same-net spur at a bump's base stays allowed.
pub(super) fn joins_through(object: &clearance::Object) -> bool {
    matches!(object.kind, clearance::ObjectKind::Pad | clearance::ObjectKind::Via)
}

/// The outline of each piece of a path of width `width_nm` on `layer`: straight between its points,
/// except for the `arcs`. Fails for an arc that does not resolve.
pub(super) fn outlines(points: &[Point], arcs: &[PathArc], layer: Uuid, width_nm: i64) -> Result<Vec<PadContour>, CommandError> {
    let curved: BTreeMap<usize, &PathArc> = arcs.iter().map(|arc| (arc.segment, arc)).collect();
    points
        .windows(2)
        .enumerate()
        .map(|(segment, pair)| match curved.get(&segment) {
            Some(&&PathArc { center, direction, .. }) => {
                let id = crate::fresh_id()?;
                PadContour::circular(&crate::board::arc::ArcTrack { id, layer, width_nm, center, start: pair[0], end: pair[1], direction })
            }
            None => Ok(PadContour::capsule(pair[0], pair[1], width_nm as f64 / 2.)),
        })
        .collect()
}

/// The first copper the segment touches now, other than what `skip` names, that the tuned path
/// with the outline `pieces` no longer touches: copper that joins the segment partway
/// along, where a bump lifts the track off it. Mechanical openings are not copper contacts and
/// may be left. `None` when the path still meets all of it.
pub(super) fn left_behind(
    query: &clearance::ClearanceQuery,
    touching: &BTreeSet<usize>,
    skip: impl Fn(usize) -> bool,
    pieces: &[PadContour],
) -> Option<usize> {
    touching
        .iter()
        .copied()
        .filter(|&index| !skip(index) && !query.objects()[index].mechanical)
        .find(|&index| pieces.iter().all(|piece| piece.gap(&query.objects()[index].contour) > 0.))
}

/// Whether a bump touching copper the segment already joins meets it away from that joint,
/// which would add a second route between the two junctions and make the member's route
/// ambiguous. The joint is where the segment's copper meets the object now; a contact within
/// one track width of it is the same junction, as a spur at a bump's base is.
pub(super) fn meets_elsewhere(segment: &PadContour, bump: &PadContour, object: &clearance::Object, width_nm: i64) -> bool {
    let joint = contact(segment, &object.contour);
    let away = |at: &Point| ((at.x_nm - joint.x_nm) as f64).hypot((at.y_nm - joint.y_nm) as f64) > width_nm as f64;
    bump_contacts(bump, &object.contour, width_nm).iter().any(|stretch| stretch.iter().all(away))
}

/// Where a bump's piece meets `other`, as [`contact`], one list for each unbroken stretch of the
/// piece that touches it, or the one point where they come nearest when none does. An arc is
/// measured on short chords along it, so the points move with the contact, and copper it meets at
/// its base and again farther round gives two stretches.
fn bump_contacts(bump: &PadContour, other: &PadContour, width_nm: i64) -> Vec<Vec<Point>> {
    let Some(arc) = bump.arc_geometry() else { return vec![vec![contact(bump, other)]] };
    // No longer than the track is wide, so that a break between two contacts shows however large the
    // arc is.
    let chords = ((arc.radius() * arc.sweep() / width_nm as f64).ceil() as usize).clamp(16, 2048);
    let step = arc.sweep() / chords as f64 * if arc.direction() == crate::board::arc::Direction::Clockwise { 1. } else { -1. };
    let ((cx, cy), start) = (arc.center(), arc.start_point());
    let from = (start.y_nm as f64 - cy).atan2(start.x_nm as f64 - cx);
    let at = |index: usize| {
        let angle = from + step * index as f64;
        Point { x_nm: (cx + arc.radius() * angle.cos()).round() as i64, y_nm: (cy + arc.radius() * angle.sin()).round() as i64 }
    };
    // A chord runs this far inside its arc, so it is that much wider, to touch all that the arc does.
    let inside = arc.radius() * (1. - (step / 2.).cos());
    let chords: Vec<(f64, Point)> = (0..chords)
        .map(|index| PadContour::capsule(at(index), at(index + 1), width_nm as f64 / 2. + inside))
        .map(|chord| (chord.gap(other), contact(&chord, other)))
        .collect();
    let stretches: Vec<Vec<Point>> = chords
        .chunk_by(|a, b| (a.0 <= 0.) == (b.0 <= 0.))
        .filter(|stretch| stretch[0].0 <= 0.)
        .map(|stretch| stretch.iter().map(|(_, at)| *at).collect())
        .collect();
    if stretches.is_empty() {
        return chords.iter().min_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, at)| vec![*at]).into_iter().collect();
    }
    stretches
}

/// Where a straight track contour meets or comes nearest to `other`. A circular track is measured
/// on its own arc, so the point moves along it with the straight contour; the plain gap midpoint
/// would give the arc's fixed sweep midpoint for every contact.
fn contact(straight: &PadContour, other: &PadContour) -> Point {
    let Some(arc) = other.arc_geometry() else { return straight.gap_midpoint(other) };
    let (x, y) = arc.center();
    let edge = crate::board::geometry::ArcEdge {
        center: Point { x_nm: x.round() as i64, y_nm: y.round() as i64 },
        start: arc.start_point(),
        end: arc.end_point(),
        direction: arc.direction(),
    };
    straight.gap_midpoint_to_arc(edge)
}

/// Straight track to keep at the start and end of `spec`'s segment so that the nearest leg of a round
/// bump stays `spacing_nm` from what the segment joins there: at most one pitch, and nothing where
/// the route just goes straight on or bends away from the bumps. Copper in `touching` that does not
/// reach an end is left to the checks on the finished meander.
fn leads(spec: &Spec, query: &clearance::ClearanceQuery, touching: &BTreeSet<usize>) -> (i64, i64) {
    const STEPS: i64 = 20;
    let pitch = spec.width_nm + spec.spacing_nm;
    let radius = pitch as f64 / 2.;
    // What the bump's side runs from and to, along and across the segment from where the bump begins.
    let height = spec.amplitude_max_nm as f64;
    let reach = Corners::Round.reach(spec.amplitude_max_nm, (pitch + 1) / 2) as f64;
    let (foot, shoulder) = if height < pitch as f64 { ((reach, height / 2.), (2. * reach, height)) } else { ((radius, radius), (radius, height)) };
    let half = spec.width_nm as f64 / 2.;
    let signs: &[f64] = match spec.side {
        Side::Left => &[1.],
        Side::Right => &[-1.],
        Side::Both => &[1., -1.],
    };
    let (dx, dy) = ((spec.end.x_nm - spec.start.x_nm) as f64, (spec.end.y_nm - spec.start.y_nm) as f64);
    let length = dx.hypot(dy).max(1.);
    let (ux, uy) = (dx / length, dy / length);
    let lead = |end: Point, inward: f64| {
        // `along` runs into the segment from this end; `across` is positive on the left of the segment.
        let place = |along: f64, across: f64| Point {
            x_nm: end.x_nm + (along * inward * ux + across * uy).round() as i64,
            y_nm: end.y_nm + (along * inward * uy - across * ux).round() as i64,
        };
        let tip = PadContour::capsule(end, end, half);
        let near: Vec<_> = touching.iter().filter_map(|&other| query.objects().get(other)).filter(|object| object.contour.gap(&tip) <= 0.).collect();
        let clear = |lead: i64| {
            let along = lead as f64;
            signs.iter().all(|sign| {
                let leg = PadContour::capsule(place(along + foot.0, sign * foot.1), place(along + shoulder.0, sign * shoulder.1), half);
                // The bump's side of this end, starting where a track straight on has its edge.
                let reach = 4. * pitch as f64;
                let beside = PadContour::capsule(
                    place(-reach, sign * (reach + spec.width_nm as f64)),
                    place(reach, sign * (reach + spec.width_nm as f64)),
                    reach,
                );
                near.iter().all(|object| {
                    let turns_in = joins_through(object) || object.contour.gap(&beside) <= 0.;
                    !turns_in || object.contour.gap(&leg) >= spec.spacing_nm as f64
                })
            })
        };
        (0..STEPS).map(|step| pitch * step / STEPS).find(|&lead| clear(lead)).unwrap_or(pitch)
    };
    (lead(spec.start, 1.), lead(spec.end, -1.))
}

/// The segment being tuned and the copper around it, for [`check_clear`].
struct Placed<'a> {
    view: BoardView<'a>,
    query: &'a clearance::ClearanceQuery,
    /// The segment's object in `query`.
    index: usize,
    track: &'a Track,
    spacing_nm: i64,
    /// The objects in `query` the segment already touches.
    touching: &'a BTreeSet<usize>,
}

/// Check a planned meander's bumps against other copper and the board edge. Refuses, naming the
/// object, a meander that lifts the track off copper joined partway along, comes within the
/// clearance of another net or within the spacing of same-net copper, meets copper the segment
/// already joins in a second place, or comes within the edge clearance.
fn check_clear(placed: &Placed<'_>, plan: &meander::Meander) -> Result<(), CommandError> {
    let Placed { view, query, index, track, spacing_nm: spacing, touching } = *placed;
    let source = &query.objects()[index];
    let nets = &source.intended_nets;
    let pieces = outlines(&plan.points, &plan.arcs, track.layer, track.width_nm)?;
    let outline = view.outline_edges();
    let baseline = query.authority().rules().values;
    if let Some(joined) = left_behind(query, touching, |_| false, &pieces) {
        return Err(CommandError::InvalidParams(format!(
            "{} joins the segment partway along, and the meander would lift the track off it; set from_nm and to_nm to keep the bumps clear of it",
            describe(view, &query.objects()[joined])
        )));
    }
    // An arc is never the segment's own copper, even where both its ends are on the line.
    let bumps =
        pieces.iter().zip(plan.points.windows(2)).filter(|(piece, pair)| piece.arc_geometry().is_some() || !on_line(track.start, track.end, pair));
    for (contour, _) in bumps {
        let probe = query.probe(contour, &[track.layer], Some(index))?;
        // The edge clearance is the net class's when it has one, as in DRC.
        let edge_clearance = probe.probe_rules.as_ref().map_or(baseline, |applied| applied.hard_values(baseline)).edge_clearance_nm;
        let decisions = probe.decisions;
        if let Some(decision) = blocking(query, &decisions, &source.intended_nets) {
            return Err(CommandError::InvalidParams(format!(
                "the meander would {}, inside the {} nm clearance; lower amplitude_max_nm, change side, set from_nm and to_nm or tune another segment",
                approach(decision.gap_nm, &describe(view, &query.objects()[decision.second])),
                decision.clearance_nm
            )));
        }
        for decision in decisions {
            let object = &query.objects()[decision.second];
            // A pad or via the segment already joins would join a bump that reaches into it
            // too, and the route would then cut through its copper to that bump, so the
            // measured length would not grow by the planned amount.
            if decision.touches && touching.contains(&decision.second) && joins_through(object) {
                return Err(CommandError::InvalidParams(format!(
                    "the meander would reach into {}, which the segment already joins, so the route would bypass part of the meander; set from_nm and to_nm to keep the bumps clear of it",
                    describe(view, object)
                )));
            }
            // A track the segment already joins may meet a bump only where it joins now.
            if decision.touches
                && touching.contains(&decision.second)
                && !joins_through(object)
                && meets_elsewhere(&source.contour, contour, object, track.width_nm)
            {
                return Err(CommandError::InvalidParams(format!(
                    "the meander would touch {} away from where the segment joins it, making a second route; set from_nm and to_nm to keep the bumps clear of it",
                    describe(view, object)
                )));
            }
        }
        // Same-net copper is searched out to the spacing, which can exceed the clearance
        // the probe above reaches. Only copper sharing the track's one net counts: two
        // pieces of unassigned copper are not the same net.
        for other in query.candidates_within(contour, &[track.layer], spacing as f64)? {
            let object = &query.objects()[other];
            if other == index || touching.contains(&other) || nets.len() != 1 || object.intended_nets != *nets {
                continue;
            }
            let gap = contour.gap(&object.contour);
            if gap < spacing as f64 {
                return Err(CommandError::InvalidParams(format!(
                    "the meander would {}, inside the {spacing} nm spacing",
                    approach(gap, &format!("same-net {}", describe(view, object)))
                )));
            }
        }
        if !outline.allows_copper(contour, edge_clearance) {
            return Err(CommandError::InvalidParams(format!(
                "the meander would leave the board or come within the {edge_clearance} nm edge clearance"
            )));
        }
    }
    Ok(())
}

/// The shape of the bumps, chamfered when not given. Refuses `chamfer_nm` beside round ones.
pub(super) fn corners(params: &Value) -> Result<Corners, CommandError> {
    let corners: Corners = params.get("corners").map(|_| param(params, "corners")).transpose()?.unwrap_or_default();
    if corners == Corners::Round && params.get("chamfer_nm").is_some_and(|cut| !cut.is_null()) {
        return Err(CommandError::InvalidParams("chamfer_nm goes with corners chamfer; round bumps take their radius from the spacing".into()));
    }
    Ok(corners)
}

/// The `near_nm` that the `fit` layout puts its bumps closest to. Refuses it with another layout, and
/// `at_most` with `fit`, which looks for the height that reaches a given length.
pub(super) fn fit_near(params: &Value, at_most: bool) -> Result<Option<i64>, CommandError> {
    let fit = params["layout"] == "fit";
    if at_most && fit {
        return Err(CommandError::InvalidParams("layout fit needs the exact length; use at_most with spread or packed".into()));
    }
    let near = params.get("near_nm").filter(|near| !near.is_null()).map(|_| param(params, "near_nm")).transpose()?;
    if near.is_some() && !fit {
        return Err(CommandError::InvalidParams("near_nm goes with layout fit; use from_nm and to_nm with the others".into()));
    }
    Ok(near)
}

/// Plan one tune against the snapshot a copper job captured, on the job's worker: resolve the
/// length to add, plan the meander and check its bumps against other copper and the board
/// edge. Returns the replacement that applies it and the report; see
/// [`Session::tune_track_length`] for the refusals. Nothing is published here.
pub(crate) fn plan(source: &crate::board::work::Source, params: &Value) -> Result<TunePlan, CommandError> {
    let present = |key: &str| params.get(key).is_some_and(|value| !value.is_null());
    let requested: Option<Uuid> = if present("track") { Some(param(params, "track")?) } else { None };
    let modes = ["add_length_nm", "target_length_nm", "group"].map(present);
    if modes.iter().filter(|given| **given).count() != 1 {
        return Err(CommandError::InvalidParams("give exactly one of add_length_nm, target_length_nm and group".into()));
    }
    if present("member") != present("group") {
        return Err(CommandError::InvalidParams("group and member must be given together".into()));
    }
    if params.get("target_length_nm").is_none() && ["target", "from", "to"].iter().any(|key| params.get(*key).is_some()) {
        return Err(CommandError::InvalidParams("target, from and to describe a target_length_nm measurement".into()));
    }
    let at_most = at_most(params, modes[0])?;
    let near = fit_near(params, at_most)?;
    let required =
        || requested.ok_or_else(|| CommandError::InvalidParams("track is required unless group and member name a signal path member".into()));
    let (add, target) = match modes {
        [true, _, _] => (param::<i64>(params, "add_length_nm")?, None),
        _ => {
            let measured = if modes[1] {
                tuning_baseline(&source.snapshot, params, required()?)?
            } else {
                group_baseline(&source.snapshot, source.target, params, requested)?
            };
            if measured.target_nm <= measured.length_nm {
                return Err(CommandError::InvalidParams(format!(
                    "the {} is already {} nm, at or above the {} nm target; a meander only adds length",
                    match measured.scope {
                        "net" => "net's routed length",
                        "path" => "pad-to-pad length",
                        _ => "member's length",
                    },
                    measured.length_nm,
                    measured.target_nm
                )));
            }
            (measured.target_nm - measured.length_nm, Some(measured))
        }
    };
    let (id, track_source) = match &target {
        Some(measured) => (measured.track, measured.track_source),
        None => (required()?, "request"),
    };
    let view = source.snapshot.board_view(source.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let track = view
        .tracks()
        .binary_search_by_key(&id, |t| t.id)
        .map(|i| view.tracks()[i].clone())
        .map_err(|_| CommandError::NotFound(format!("unknown track {id}")))?;
    if track.locked {
        return Err(locks::locked("Track", id));
    }
    let query = clearance::ClearanceQuery::for_source(source)?;
    let name = id.to_string();
    let index = query
        .objects()
        .iter()
        .position(|object| object.name == name)
        .ok_or_else(|| CommandError::Unavailable(format!("track {id} has no copper in the clearance query")))?;
    let nets = query.objects()[index].intended_nets.clone();
    let (spacing, spacing_from) = match params.get("spacing_nm") {
        Some(_) => (param::<i64>(params, "spacing_nm")?, "spacing_nm"),
        None => default_spacing(query.membership_clearance(&nets, &nets), track.width_nm),
    };
    let side: Side = params.get("side").map(|_| param(params, "side")).transpose()?.unwrap_or_default();
    let layout: Layout = params.get("layout").map(|_| param(params, "layout")).transpose()?.unwrap_or_default();
    let corners = corners(params)?;
    let mut spec = Spec {
        start: track.start,
        end: track.end,
        width_nm: track.width_nm,
        spacing_nm: spacing,
        corners,
        chamfer_nm: params.get("chamfer_nm").map(|_| param(params, "chamfer_nm")).transpose()?,
        amplitude_min_nm: params.get("amplitude_min_nm").map(|_| param(params, "amplitude_min_nm")).transpose()?,
        amplitude_max_nm: param(params, "amplitude_max_nm")?,
        bump_pitch_nm: params.get("bump_pitch_nm").map(|_| param(params, "bump_pitch_nm")).transpose()?,
        from_nm: params.get("from_nm").map(|_| param(params, "from_nm")).transpose()?,
        to_nm: params.get("to_nm").map(|_| param(params, "to_nm")).transpose()?,
        leads_nm: None,
        side,
        layout,
        add_nm: add,
        max_points: MAX_PATH_POINTS,
    };
    // Copper the segment already touches (its end pads, a via) may stay touching it.
    let source = &query.objects()[index];
    let touching: BTreeSet<usize> =
        query.probe(&source.contour, &source.layers, Some(index))?.decisions.iter().filter(|d| d.touches).map(|d| d.second).collect();
    // Without a net the tracks joined there need their clearance from the bumps.
    let short_leads = corners == Corners::Round && nets.len() == 1;
    spec.leads_nm = short_leads.then(|| leads(&spec, &query, &touching));
    if at_most {
        spec.add_nm = meander::at_most(&spec, add).map_err(CommandError::InvalidParams)?;
    }
    let add = spec.add_nm;
    let placed = Placed { view, query: &query, index, track: &track, spacing_nm: spacing, touching: &touching };
    let attempt = |spec: &Spec| -> Result<_, CommandError> {
        let plan = meander::plan(spec).map_err(CommandError::InvalidParams)?;
        check_clear(&placed, &plan)?;
        Ok(plan)
    };
    let plan = if layout == Layout::Fit {
        meander::fitting(&spec, near, |spec| short_leads.then(|| leads(spec, &query, &touching)), attempt)
    } else {
        attempt(&spec)
    }?;
    drop(query);

    let dry_run = params["dry_run"].as_bool() == Some(true);
    let mut replace = json!({"tracks": [id], "points": plan.points, "dry_run": dry_run});
    if !plan.arcs.is_empty() {
        replace["arcs"] = json!(plan.arcs);
    }
    for key in ["board", "expected_revision"] {
        if let Some(value) = params.get(key) {
            replace[key] = value.clone();
        }
    }
    let added = plan.added_nm;
    let length = target.map(|measured| {
        let after = measured.length_nm as f64 + added;
        let mut length = json!({"scope": measured.scope, "before_nm": measured.length_nm, "target_nm": measured.target_nm,
                "after_nm": after.round() as i64, "error_nm": (after - measured.target_nm as f64).round() as i64});
        if let Some(group) = measured.group {
            length["matching_group"] = group;
        }
        length
    });
    let report = json!({
        "dry_run": dry_run,
        "track": id,
        "track_source": track_source,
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
        "segment": {"start": track.start, "end": track.end},
        "segment_length_nm": track.length_nm(),
        // The new path, so a live preview can draw exactly what the replacement places.
        "points": plan.points,
        // Its curved pieces: the piece from the point at `segment` to the next is an arc.
        "arcs": plan.arcs,
        "from_nm": params.get("from_nm").cloned().unwrap_or(json!(0)),
        "to_nm": params.get("to_nm").cloned().unwrap_or(json!(track.length_nm())),
        "requested_added_nm": add,
        "added_nm": added.round() as i64,
        "error_nm": (added - add as f64).round() as i64,
        "length": length,
    });
    Ok(TunePlan { replace, report })
}

/// Wrap a finished replacement report (`{"replace_track_path": …}`) of a planned tune in the
/// tune's reply envelope under `key`, such as `{"tune_track_length": {…, "replace_track_path": …}}`.
pub(crate) fn wrap_report(key: &str, mut tune: Value, replaced: Option<Value>) -> Value {
    tune["replace_track_path"] = replaced.map_or(Value::Null, |mut replaced| replaced["replace_track_path"].take());
    let mut envelope = serde_json::Map::new();
    envelope.insert(key.to_owned(), tune);
    Value::Object(envelope)
}

impl Session {
    /// Exactly one of `add_length_nm`, `target_length_nm` and `group` (with `member`) is
    /// required, and `target`, `from` and `to` only go with `target_length_nm`. `at_most` (with
    /// `add_length_nm` only) caps the addition at what the segment holds ([`at_most`]), and the
    /// report's `requested_added_nm` is then the capped length. A group member
    /// is resolved by [`group_baseline`] against the job's snapshot, before the meander is
    /// planned. `track` is required, except that a group's path member without one is tuned on
    /// its default segment ([`default_tune_track`]); the reply's `track_source` says which. A
    /// target at or below the current length is refused. `spacing_nm` defaults to
    /// [`default_spacing`]; `layout` defaults to spread. A bump that would come within the pair
    /// clearance of another net's copper, within `spacing_nm` of same-net copper the segment did not already
    /// touch, reach into a pad or via the segment already joins (which would shortcut the
    /// meander), or come within the edge clearance of the board outline is refused
    /// and the object named.
    /// Every refusal leaves board, revision and history unchanged; `dry_run` plans and checks
    /// the same way and publishes nothing. The reply carries `revision` and
    /// `tune_track_length` with the plan, the length added and the error, and the nested
    /// `replace_track_path` report.
    ///
    /// Planning and the replacement both run as one copper job ([`plan`] first, then the
    /// replacement against the same snapshot), the job the live editor runs on its worker;
    /// this drains it and publishes through the same guarded commit.
    pub(crate) fn tune_track_length(&mut self, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.prepare_copper_edit(TUNE_TRACK_LENGTH, params)?;
        while !job.step(usize::MAX) {}
        let prepared = job.take_result()?.ok_or_else(|| CommandError::Unavailable("Length tuning returned no result.".into()))?;
        self.commit_copper_edit_with_report(prepared)?.1.ok_or_else(|| CommandError::Unavailable("Length tuning returned no report.".into()))
    }
}

#[cfg(test)]
mod tests;
