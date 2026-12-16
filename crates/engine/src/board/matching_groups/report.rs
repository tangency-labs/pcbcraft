//! Read-only evaluation of a board's matching groups against routed lengths.
//!
//! Each net member is measured between its two pads by
//! [`crate::board::route_length::measure_two_pad_net_in`], the same path measurement
//! `pcb.measure_routes` reports; each path member by
//! [`crate::board::route_length::measure_path_member`], as `pcb.measure_signal_path` reports it. The comparison itself, [`evaluate`], is a pure function of the
//! group and its members' lengths, so it is tested without copper. A member that cannot be
//! measured is listed with its reason and never guessed; it leaves the group `incomplete`
//! unless the measured members already prove a mismatch.

use super::{MatchingGroup, Member, Tolerance};
use crate::{
    CommandError, Project, Session,
    board::{route_length::MemberLength, view::BoardView},
};
use serde_json::{Value, json};
use std::cell::OnceCell;
use std::collections::BTreeMap;
use uuid::Uuid;

/// Evaluate a board's matching groups, or one group, against the routed lengths.
pub const REPORT: &str = "pcb.matching_group_report";

/// Version of the matching-group report contract, raised when the report shape changes.
pub(crate) const REPORT_VERSION: u8 = 1;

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
/// signed; without a measured reference no member is judged. The group is `fail` when any
/// member is proven out, `incomplete` when a member is unmeasured or unjudged, and `pass`
/// otherwise. Lengths compared are routed track and arc lengths, without via barrels.
pub(crate) fn evaluate(group: &MatchingGroup, lengths: &BTreeMap<Member, MemberLength>) -> Value {
    let length = |member: &Member| lengths.get(member).and_then(|length| length.length_nm);
    let measured: Vec<i64> = group.members.iter().filter_map(length).collect();
    let all_measured = measured.len() == group.members.len();
    let spread = measured.iter().max().zip(measured.iter().min()).map(|(max, min)| max - min);
    let tolerance = group.tolerance.length_nm();
    let (target, basis) = match group.tolerance {
        Tolerance::Absolute { .. } => (measured.iter().copied().max(), "longest_member"),
        Tolerance::RelativeToReference { .. } => (group.reference.as_ref().and_then(length), "reference"),
    };
    let mut proven_out = false;
    let mut unknown = false;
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
            proven_out |= within == Some(false);
            unknown |= within.is_none();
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
                "deviation_nm": deviation,
                "within_tolerance": within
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
    json!({
        "group": group.id,
        "name": group.name,
        "tolerance": group.tolerance,
        "reference": group.reference,
        "status": status,
        "target": {"basis": basis, "length_nm": target},
        "spread_nm": spread,
        "unmeasured": group.members.len() - measured.len(),
        "members": members
    })
}

/// The stated comparison conventions, repeated in every report.
fn conventions() -> Value {
    json!({
        "member_length": "a net member is the routed path between the net's only two pads, measured as pcb.measure_routes measures path; other pad counts are unsupported",
        "path_length": "a path member is measured as pcb.measure_signal_path measures it without through: each net crossed between its pads plus each series part's pad-centre span",
        "compared_length": "routed track and arc length_nm; via barrels are reported in with_vias_nm but not compared",
        "absolute": "target is the longest measured member; deviation_nm is the member minus the target",
        "relative_to_reference": "target is the reference member's length; deviation_nm is the member minus the reference",
        "status": "fail when a member is proven out of tolerance, incomplete when a member is unmeasured or cannot be judged, pass otherwise"
    })
}

/// Measure each distinct member once, a net between its two pads and a path through its
/// series parts, on the board `view` shows. The board copper and net correspondence are prepared
/// once, on the first member, and shared by every member; no members prepare nothing.
fn measure_members<'a>(project: &Project, view: BoardView<'_>, members: impl Iterator<Item = &'a Member>) -> BTreeMap<Member, MemberLength> {
    let inputs = OnceCell::new();
    let mut lengths: BTreeMap<Member, MemberLength> = BTreeMap::new();
    for member in members {
        lengths.entry(*member).or_insert_with(|| {
            let (copper, counterparts) =
                inputs.get_or_init(|| (crate::board::power::voltage_drop::graph::BoardCopper::prepare(view), view.net_counterparts()));
            match *member {
                Member::Net { net } => crate::board::route_length::measure_two_pad_net_in(project, view, copper.as_ref(), counterparts, net),
                Member::Path { from, to } => crate::board::route_length::measure_path_member(
                    project,
                    view,
                    copper.as_ref(),
                    counterparts,
                    &from.geometry_name(),
                    &to.geometry_name(),
                ),
            }
        });
    }
    lengths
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
    (evaluate(group, &lengths), lengths)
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
        let lengths = measure_members(project, view, groups.iter().flat_map(|group| group.members.iter()));
        let reports: Vec<Value> = groups.iter().map(|group| evaluate(group, &lengths)).collect();
        Ok(json!({
            "revision": self.revision(),
            "matching_group_report": {
                "version": REPORT_VERSION,
                "board": target.board,
                "groups": reports,
                "conventions": conventions()
            }
        }))
    }
}

#[cfg(test)]
mod tests;
