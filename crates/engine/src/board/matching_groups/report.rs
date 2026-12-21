//! Read-only evaluation of a board's matching groups against routed lengths.
//!
//! Each net member is measured between its two pads by
//! [`crate::board::route_length::measure_two_pad_net_in`], the same path measurement
//! `pcb.measure_routes` reports; each path member by
//! [`crate::board::route_length::measure_path_member`], as `pcb.measure_signal_path` reports it;
//! each pair member by measuring both sides as net members and combining them with
//! [`pair_length`]. The comparison itself, [`evaluate`], is a pure function of the
//! group, current pair membership and measured lengths, so it is tested without copper. A member that cannot be
//! measured is listed with its reason and never guessed; it leaves the group `incomplete`
//! unless the measured members already prove a mismatch.

use super::{MatchingGroup, Member, Tolerance};
use crate::{
    CommandError, Project, Session,
    board::{
        power::voltage_drop::graph::BoardCopper,
        route_length::{MemberLength, PathSegment},
        view::{BoardView, NetCounterparts},
    },
    nets::{Pair, PairState},
};
use serde_json::{Value, json};
use std::cell::OnceCell;
use std::collections::BTreeMap;
use uuid::Uuid;

/// Evaluate a board's matching groups, or one group, against the routed lengths.
pub const REPORT: &str = "pcb.matching_group_report";

/// A length-only report retains its original verdict semantics. In version 2
/// skew can independently fail a group even when every length passes.
const LENGTH_REPORT_VERSION: u8 = 1;
const PAIR_REPORT_VERSION: u8 = 2;

/// Whether one member meets the group's tolerance: proven within, proven out, or unknown
/// because a length it depends on is missing.
fn verdict(deviation: i64, tolerance: i64, certain: bool) -> Option<bool> {
    if deviation.abs() > tolerance {
        Some(false)
    } else if certain {
        Some(true)
    } else {
        None
    }
}

/// Compare one group's members against its tolerance.
///
/// `lengths` holds the measurement of every member. With an `absolute` tolerance the
/// target is the longest measured member and each deviation is the member minus that target,
/// so it is zero or negative; a member is proven out when it is further than the tolerance
/// from a measured member, and proven within only when every member is measured. With
/// `relative_to_reference` the target is the reference member's length and a deviation is
/// signed; without a measured reference no member is judged.
///
/// With a `max_pair_skew_nm` limit, each pair member's |skew| is also checked: over the limit
/// fails the member, at or under it passes, and an unknown skew (an unmeasured side or a
/// removed pair) leaves it unjudged. Each row's `failures` names the checks it fails
/// (`length`, `pair_skew`). Without a limit, `pair_skew` is null and nothing changes.
///
/// A path member's row lists each `segments` entry (the nets it crosses, with their own routed
/// lengths) and a `tuning` object whose `needed_nm` is the length still missing to the target,
/// zero when the member already reaches it and null while the target is not settled (an
/// absolute group with an unmeasured member, or no measured reference). Its default `track` is
/// left null here; the report command fills it in. Net and pair rows have no segments and a null
/// `tuning`.
///
/// The group is `fail` when any member is proven out, `incomplete` when a member is unmeasured
/// or unjudged, and `pass` otherwise. Lengths compared are routed track and arc lengths, without
/// via barrels.
pub(crate) fn evaluate(group: &MatchingGroup, lengths: &BTreeMap<Member, MemberLength>, registry: &crate::nets::Registry) -> Value {
    // Pair UUIDs survive reassignment. Check group membership against today's sides.
    let overlaps = super::check_pair_nets(group, registry).is_err();
    let length = |member: &Member| lengths.get(member).and_then(|length| length.length_nm);
    let measured: Vec<i64> = group.members.iter().filter_map(length).collect();
    let all_measured = measured.len() == group.members.len();
    let spread = measured.iter().max().zip(measured.iter().min()).map(|(max, min)| max - min);
    let tolerance = group.tolerance.length_nm();
    let (target, basis) = match group.tolerance {
        Tolerance::Absolute { .. } => (measured.iter().copied().max(), "longest_member"),
        Tolerance::RelativeToReference { .. } => (group.reference.as_ref().and_then(length), "reference"),
    };
    let target = target.filter(|_| !overlaps);
    // The target a tune aims at is settled only once an absolute group's every member is measured.
    let settled = target.filter(|_| all_measured || matches!(group.tolerance, Tolerance::RelativeToReference { .. }));
    let mut proven_out = false;
    let mut unknown = overlaps;
    let members: Vec<Value> = group
        .members
        .iter()
        .map(|member| {
            let measurement = lengths.get(member);
            let own = length(member);
            let deviation = own.zip(target).map(|(own, target)| own - target);
            let within = deviation.and_then(|deviation| match group.tolerance {
                Tolerance::Absolute { .. } => verdict(deviation, tolerance, all_measured),
                Tolerance::RelativeToReference { .. } => verdict(deviation, tolerance, true),
            });
            let skew_check = pair_skew_check(member, measurement, group.max_pair_skew_nm);
            let skew_within = skew_check.as_ref().map(|check| check["within_limit"].as_bool());
            let mut failures = Vec::new();
            if within == Some(false) {
                failures.push("length");
            }
            if skew_within == Some(Some(false)) {
                failures.push("pair_skew");
            }
            proven_out |= !failures.is_empty();
            unknown |= within.is_none() || skew_within == Some(None);
            json!({
                "member": member,
                "reference": group.reference.as_ref() == Some(member),
                "net_name": measurement.and_then(|length| length.name.clone()),
                "status": measurement.map_or("unavailable", |length| length.status),
                "reasons": measurement.map_or_else(Vec::new, |length| length.reasons.clone()),
                "pads": measurement.map_or_else(Vec::new, |length| length.pads.clone()),
                "length_nm": own,
                "with_vias_nm": measurement.and_then(|length| length.with_vias_nm),
                "stubs": measurement.map_or(0, |length| length.stubs),
                "series_parts": measurement.map_or_else(Vec::new, |length| length.series_parts.clone()),
                "pair": measurement.and_then(|length| length.pair.clone()),
                "deviation_nm": deviation,
                "within_tolerance": within,
                "pair_skew": skew_check,
                "failures": failures,
                "segments": measurement.map_or_else(Vec::new, |length| length.segments.iter().map(PathSegment::to_json).collect()),
                "tuning": matches!(member, Member::Path { .. }).then(|| json!({
                    "needed_nm": own.zip(settled).map(|(own, target)| (target - own).max(0)),
                    "track": null,
                    "track_length_nm": null,
                    "segment": null,
                    "reason": null
                }))
            })
        })
        .collect();
    let status = if proven_out {
        "fail"
    } else if unknown {
        "incomplete"
    } else {
        "pass"
    };
    let mut report = json!({
        "group": group.id,
        "name": group.name,
        "tolerance": group.tolerance,
        "reference": group.reference,
        "max_pair_skew_nm": group.max_pair_skew_nm,
        "status": status,
        "target": {"basis": basis, "length_nm": target},
        "spread_nm": spread,
        "unmeasured": group.members.len() - measured.len(),
        "members": members
    });
    if overlaps {
        report["membership_error"] = json!("pair_net_in_group");
    }
    report
}

/// The skew check of one row: `None` unless the member is a pair and the group sets a limit;
/// otherwise the limit, the measured skew and `within_limit`, which is null when the skew is
/// unknown because a side is unmeasured or the pair was removed.
fn pair_skew_check(member: &Member, measurement: Option<&MemberLength>, limit: Option<i64>) -> Option<Value> {
    let limit = limit.filter(|_| matches!(member, Member::Pair { .. }))?;
    let skew = measurement.and_then(|length| length.pair.as_ref()).and_then(|pair| pair["skew_nm"].as_i64());
    Some(json!({"limit_nm": limit, "skew_nm": skew, "within_limit": skew.map(|skew| skew.abs() <= limit)}))
}

/// Combine a differential pair's two side measurements into one member length.
///
/// The member length is the mean of the sides' routed lengths, rounded down to a whole
/// nanometre, and `with_vias_nm` the mean of their via-inclusive lengths when both are known.
/// The member is `measured` only when both sides are; otherwise it takes the first unmeasured
/// side's status, positive side first, and has no length. Reasons are prefixed with their side,
/// and a pair that needs review is still measured with its review reason listed. `pads` lists
/// the positive side's two pads, then the negative side's, and `stubs` adds both sides. The
/// `pair` detail holds the pair's name, the signed skew (positive minus negative) when both
/// sides are measured, and each side's net, name, status, lengths and reasons. `objects` lists
/// the positive side's measured objects, then the negative side's, and is complete only when both
/// are; `nets` lists both sides' nets once the pair is measured.
pub(crate) fn pair_length(pair: &Pair, positive: MemberLength, negative: MemberLength) -> MemberLength {
    let both = |side: fn(&MemberLength) -> Option<i64>| side(&positive).zip(side(&negative));
    let lengths = both(|side| side.length_nm);
    let status = [&positive, &negative].into_iter().map(|side| side.status).find(|status| *status != "measured").unwrap_or("measured");
    let mut reasons = Vec::new();
    if let PairState::NeedsReview { reason } = &pair.state {
        reasons.push(format!("the pair needs review: {reason}"));
    }
    for (label, side) in [("positive", &positive), ("negative", &negative)] {
        reasons.extend(side.reasons.iter().map(|reason| format!("{label}: {reason}")));
    }
    let side = |net: uuid::Uuid, side: &MemberLength| {
        json!({"net": net, "net_name": side.name, "status": side.status, "length_nm": side.length_nm,
            "with_vias_nm": side.with_vias_nm, "reasons": side.reasons})
    };
    let detail = json!({
        "name": pair.name,
        "skew_nm": lengths.map(|(p, n)| p - n),
        "positive": side(pair.positive, &positive),
        "negative": side(pair.negative, &negative),
    });
    let measured = status == "measured";
    MemberLength {
        name: None,
        status,
        reasons,
        pads: positive.pads.iter().chain(&negative.pads).cloned().collect(),
        length_nm: lengths.filter(|_| measured).map(|(p, n)| (p + n).div_euclid(2)),
        with_vias_nm: both(|side| side.with_vias_nm).filter(|_| measured).map(|(p, n)| (p + n).div_euclid(2)),
        stubs: positive.stubs + negative.stubs,
        series_parts: Vec::new(),
        objects: positive.objects.iter().chain(&negative.objects).copied().collect(),
        objects_complete: positive.objects_complete && negative.objects_complete,
        nets: if measured { positive.nets.iter().chain(&negative.nets).copied().collect() } else { Vec::new() },
        pair: Some(detail),
        segments: Vec::new(),
    }
}

/// Measure a pair member by its stable UUID, each side as a net member with the request's shared
/// board `copper` and net `counterparts`. A pair no longer stored in the board's registry is
/// `unavailable` with no sides; otherwise see [`pair_length`].
fn measure_pair(
    project: &Project,
    view: BoardView<'_>,
    copper: Result<&crate::board::power::voltage_drop::graph::BoardCopper<'_>, &CommandError>,
    counterparts: &crate::board::view::NetCounterparts,
    id: uuid::Uuid,
) -> MemberLength {
    let Some(pair) = super::find_pair(&project.net_registry, id) else {
        return MemberLength {
            name: None,
            status: "unavailable",
            reasons: vec!["the differential pair is no longer stored on this board".into()],
            pads: Vec::new(),
            length_nm: None,
            with_vias_nm: None,
            stubs: 0,
            series_parts: Vec::new(),
            objects: Vec::new(),
            objects_complete: false,
            nets: Vec::new(),
            pair: Some(json!({"name": null, "skew_nm": null, "positive": null, "negative": null})),
            segments: Vec::new(),
        };
    };
    let measure = |net| crate::board::route_length::measure_two_pad_net_in(project, view, copper, counterparts, net);
    pair_length(pair, measure(pair.positive), measure(pair.negative))
}

/// The stated comparison conventions, repeated in every report.
fn conventions() -> Value {
    json!({
        "member_length": "a net member is the routed path between the net's only two pads, measured as pcb.measure_routes measures path; other pad counts are unsupported",
        "path_length": "a path member is measured as pcb.measure_signal_path measures it without through: each net crossed between its pads plus each series part's pad-centre span",
        "pair_length": "a pair member is the mean of its two sides, each measured as a net member, rounded down to a whole nm; pair.skew_nm is the positive side minus the negative side",
        "path_tuning": "a path member lists each net it crosses in segments; tuning.needed_nm is the group target minus the member's length, at least 0, and null until the target is settled; tuning.track is the straight track pcb.tune_track_length meanders when no track is named: the longest unlocked one on the path that no other member uses and other copper joins only at its ends",
        "pair_skew": "with the group's max_pair_skew_nm set, a pair member whose |pair.skew_nm| exceeds it fails with pair_skew in failures; an unknown skew leaves the group incomplete; without a limit the skew is reported, not compared",
        "compared_length": "routed track and arc length_nm; via barrels are reported in with_vias_nm but not compared",
        "absolute": "target is the longest measured member; deviation_nm is the member minus the target",
        "relative_to_reference": "target is the reference member's length; deviation_nm is the member minus the reference",
        "status": "fail when a member exceeds length tolerance or its pair skew limit, incomplete when a member is unmeasured or cannot be judged, pass otherwise"
    })
}

/// Which zone fill a matching group measurement reads.
#[derive(Clone)]
pub(crate) enum ZoneFill {
    /// The board's current completed fill, as `pcb.matching_group_report` reads it.
    Current,
    /// A fill captured by the caller, such as the design check's, so the measurement agrees
    /// with its other checks even if pours change meanwhile. `None` is no completed fill:
    /// zones then take part by their authored outlines.
    Captured(Option<std::sync::Arc<crate::board::fill::Fill>>),
}

/// Board-wide measurement inputs, prepared on first use and shared by every member of a request.
type Inputs<'v> = OnceCell<(Result<BoardCopper<'v>, CommandError>, NetCounterparts)>;

/// Prepare the board-wide measurement inputs of `view` with the zone `fill` given: the board
/// copper, or why it could not be prepared, and the net correspondence.
pub(crate) fn prepare_inputs<'v>(view: BoardView<'v>, fill: &ZoneFill) -> (Result<BoardCopper<'v>, CommandError>, NetCounterparts) {
    let copper = match fill {
        ZoneFill::Current => BoardCopper::prepare(view),
        ZoneFill::Captured(fill) => BoardCopper::prepare_with_fill(view, fill.clone()),
    };
    (copper, view.net_counterparts())
}

/// Measure each distinct member once, a net between its two pads, a path through its
/// series parts and a pair as the mean of its two sides ([`measure_pair`]), on the board
/// `view` shows with its current zone fill. The board copper and net correspondence are
/// prepared once, on the first member, and shared by every member; no members prepare nothing.
fn measure_members<'a>(project: &Project, view: BoardView<'_>, members: impl Iterator<Item = &'a Member>) -> BTreeMap<Member, MemberLength> {
    measure_members_in(project, view, &ZoneFill::Current, &OnceCell::new(), members)
}

/// [`measure_members`] with the zone `fill` given and the caller's `inputs`, so a caller that
/// needs the prepared copper again after measuring reuses the same preparation. `fill` is used
/// only when `inputs` is still empty.
fn measure_members_in<'a, 'v>(
    project: &Project,
    view: BoardView<'v>,
    fill: &ZoneFill,
    inputs: &Inputs<'v>,
    members: impl Iterator<Item = &'a Member>,
) -> BTreeMap<Member, MemberLength> {
    let mut lengths: BTreeMap<Member, MemberLength> = BTreeMap::new();
    for member in members {
        lengths.entry(*member).or_insert_with(|| {
            let (copper, counterparts) = inputs.get_or_init(|| prepare_inputs(view, fill));
            measure_member_with(project, view, copper.as_ref(), counterparts, *member)
        });
    }
    lengths
}

/// Measure one `member` with board-wide inputs already prepared: a net between its two pads, a
/// path through its series parts and a pair as the mean of its two sides ([`measure_pair`]).
/// Copper that could not be prepared leaves the member unavailable with that reason.
pub(crate) fn measure_member_with(
    project: &Project,
    view: BoardView<'_>,
    copper: Result<&BoardCopper<'_>, &CommandError>,
    counterparts: &NetCounterparts,
    member: Member,
) -> MemberLength {
    match member {
        Member::Net { net } => crate::board::route_length::measure_two_pad_net_in(project, view, copper, counterparts, net),
        Member::Path { from, to } => {
            crate::board::route_length::measure_path_member(project, view, copper, counterparts, &from.geometry_name(), &to.geometry_name())
        }
        Member::Pair { pair } => measure_pair(project, view, copper, counterparts, pair),
    }
}

/// Fill in each path member row's `tuning` with the segment `pcb.tune_track_length` meanders when
/// the request names no track ([`crate::board::track::default_tune_track`]): its track, length
/// and path segment index, or the `reason` none qualifies. `report` is the group's row from
/// [`evaluate`] over `lengths`; net and pair rows are left as they are. Copper that could not be
/// prepared is the reason for every path row.
fn add_tune_tracks(
    project: &Project,
    view: BoardView<'_>,
    copper: Result<&BoardCopper<'_>, &CommandError>,
    group: &MatchingGroup,
    lengths: &BTreeMap<Member, MemberLength>,
    report: &mut Value,
) {
    for (member, row) in group.members.iter().zip(report["members"].as_array_mut().into_iter().flatten()) {
        if !matches!(member, Member::Path { .. }) {
            continue;
        }
        let chosen = copper
            .map_err(CommandError::to_string)
            .and_then(|copper| crate::board::track::default_tune_track(project, view, copper, group, lengths, member));
        let tuning = &mut row["tuning"];
        match chosen {
            Ok(chosen) => {
                tuning["track"] = json!(chosen.track);
                tuning["track_length_nm"] = json!(chosen.length_nm);
                tuning["segment"] = json!(chosen.segment);
            }
            Err(reason) => tuning["reason"] = json!(reason),
        }
    }
}

/// Measure one member as `pcb.matching_group_report` measures it, on the board `view` shows.
/// `None` never happens in practice: [`measure_members`] measures every member it is given.
pub(crate) fn measure_member(project: &Project, view: BoardView<'_>, member: Member) -> Option<MemberLength> {
    measure_members(project, view, std::iter::once(&member)).remove(&member)
}

/// The group with UUID `id` on the project's board, or `NotFound`. Groups are found by their
/// stable UUID only, never by name.
pub(crate) fn find_group(project: &Project, id: Uuid) -> Result<&MatchingGroup, CommandError> {
    project.board.matching_groups.iter().find(|group| group.id == id).ok_or_else(|| CommandError::NotFound("Unknown matching group.".into()))
}

/// Evaluate one group exactly as `pcb.matching_group_report` does, returning its report row
/// and the measurement of each member, so a caller such as the length tuner reads the same
/// target and member lengths the report shows.
pub(crate) fn evaluate_group(project: &Project, view: BoardView<'_>, group: &MatchingGroup) -> (Value, BTreeMap<Member, MemberLength>) {
    let lengths = measure_members(project, view, group.members.iter());
    (evaluate(group, &lengths, &project.net_registry), lengths)
}

/// Evaluate `groups` exactly as `pcb.matching_group_report` does, with the zone `fill` given,
/// returning each group's report row in the given order and the measurement of every member.
/// Each distinct member is measured once even when several groups share it, and the board
/// copper is prepared once, only when there is a member to measure. The design check reads its
/// matching group findings from here with its captured fill, so the report and the findings
/// agree on the same copper.
pub(crate) fn evaluate_groups(
    project: &Project,
    view: BoardView<'_>,
    fill: &ZoneFill,
    groups: &[&MatchingGroup],
) -> (Vec<Value>, BTreeMap<Member, MemberLength>) {
    let lengths = measure_members_in(project, view, fill, &OnceCell::new(), groups.iter().flat_map(|group| group.members.iter()));
    let reports = groups.iter().map(|group| evaluate(group, &lengths, &project.net_registry)).collect();
    (reports, lengths)
}

impl Session {
    /// Evaluate every matching group on the addressed board, or one `group`, against routed
    /// lengths without changing revision, history or saved bytes.
    ///
    /// Each member is measured once per request even when several groups share it, from
    /// board-wide inputs prepared once per request. An
    /// unknown `group` is `NotFound`; members that cannot be measured are reported with their
    /// status and reasons rather than refused. A board without groups reports an empty list.
    pub(crate) fn matching_group_report(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let groups: Vec<&MatchingGroup> = match params.get("group").filter(|group| !group.is_null()) {
            Some(_) => {
                let id = super::group_id(params)?;
                vec![find_group(project, id)?]
            }
            None => project.board.matching_groups.iter().collect(),
        };
        let version = if groups.iter().any(|group| super::has_pair_matching(std::slice::from_ref(*group))) {
            PAIR_REPORT_VERSION
        } else {
            LENGTH_REPORT_VERSION
        };
        let inputs = OnceCell::new();
        let lengths = measure_members_in(project, view, &ZoneFill::Current, &inputs, groups.iter().flat_map(|group| group.members.iter()));
        let reports: Vec<Value> = groups
            .iter()
            .map(|group| {
                let mut report = evaluate(group, &lengths, &project.net_registry);
                if let Some((copper, _)) = inputs.get() {
                    add_tune_tracks(project, view, copper.as_ref(), group, &lengths, &mut report);
                }
                report
            })
            .collect();
        Ok(json!({
            "revision": self.revision(),
            "matching_group_report": {
                "version": version,
                "board": target.board,
                "groups": reports,
                "conventions": conventions()
            }
        }))
    }
}

#[cfg(test)]
pub(crate) mod tests;
