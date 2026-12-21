//! Design check findings for matching groups.
//!
//! The findings are read from the same evaluation `pcb.matching_group_report` returns
//! ([`super::report::evaluate_groups`]), so a member the report fails is a finding and a member
//! the report cannot judge is listed as unchecked, never passed. Lengths are compared exactly as
//! the report compares them: routed track and arc length, without via barrels.

use super::{MatchingGroup, Member, Tolerance, report};
use crate::{
    board::{
        drc::{Kind, Measure, Origin, Violation},
        route_length::MemberLength,
        view::BoardView,
    },
    schematic::Point,
};
use serde_json::Value;
use std::collections::BTreeMap;

/// Every matching group of one board evaluated once, ready to give its design check findings
/// one at a time with [`Evaluation::for_each_finding`]. Holding the evaluation rather than a
/// list of findings keeps memory to the measured lengths: a caller can stream the findings
/// into a bounded collector, or replay them, without retaining every finding's route objects.
pub(crate) struct Evaluation<'a> {
    view: BoardView<'a>,
    groups: Vec<&'a MatchingGroup>,
    rows: Vec<Value>,
    lengths: BTreeMap<Member, MemberLength>,
}

impl<'a> BoardView<'a> {
    /// Evaluate every matching group on this board as `pcb.matching_group_report` does, but
    /// against the zone `fill` the caller captured (`None`: no completed fill, so zones take
    /// part by their authored outlines). A board without groups returns `None` and prepares no
    /// copper; otherwise the copper is prepared once for all groups.
    pub(crate) fn matching_group_evaluation(self, fill: Option<std::sync::Arc<crate::board::fill::Fill>>) -> Option<Evaluation<'a>> {
        let project = self.project();
        let groups: Vec<&MatchingGroup> = project.board.matching_groups.iter().collect();
        if groups.is_empty() {
            return None;
        }
        let (rows, lengths) = report::evaluate_groups(project, self, &report::ZoneFill::Captured(fill), &groups);
        Some(Evaluation { view: self, groups, rows, lengths })
    }
}

impl Evaluation<'_> {
    /// Give `sink` the design check findings of every group, group by group in board order and
    /// in the same order on every call: a member outside its group's length tolerance
    /// ([`Kind::MatchingGroupLength`]), a pair member over the group's skew limit
    /// ([`Kind::MatchingGroupPairSkew`]), and a member that could not be measured or a group
    /// without a settled target ([`Kind::MatchingGroupUnchecked`]). See [`group_findings`].
    pub(crate) fn for_each_finding(&self, sink: &mut dyn FnMut(Violation)) {
        let view = self.view;
        let locate = |name: &str| pad_center(view, name);
        for (group, row) in self.groups.iter().zip(&self.rows) {
            group_findings(group, row, &self.lengths, &locate, sink);
        }
    }
}

/// The centre of the pad `footprint-N:pad`, or `None` when the placement or pad is gone.
fn pad_center(view: BoardView<'_>, name: &str) -> Option<Point> {
    let (footprint, pad) = name.split_once(':')?;
    view.footprint(footprint)?.pads.into_iter().find(|candidate| candidate.number == pad).map(|candidate| candidate.center)
}

/// A length in millimetres with three decimals, as other design check messages give it.
fn mm(nm: i64) -> String {
    format!("{:.3} mm", nm as f64 / 1e6)
}

/// A signed length in millimetres, with `+` for a positive value.
fn signed_mm(nm: i64) -> String {
    if nm > 0 { format!("+{}", mm(nm)) } else { mm(nm) }
}

/// How a finding names one member: a net by its board name, a pair by its name, a path by its
/// end pads; a member without a name falls back to its UUID.
fn member_label(member: &Member, length: Option<&MemberLength>) -> String {
    match member {
        Member::Net { net } => match length.and_then(|length| length.name.as_deref()) {
            Some(name) => format!("net {name}"),
            None => format!("net {net}"),
        },
        Member::Path { from, to } => format!("path {} to {}", from.geometry_name(), to.geometry_name()),
        Member::Pair { pair } => match length.and_then(|length| length.pair.as_ref()).and_then(|detail| detail["name"].as_str()) {
            Some(name) => format!("pair {name}"),
            None => format!("pair {pair}"),
        },
    }
}

/// The pad names a member's finding lists: the measured end pads, or a path's authored end
/// pads when it has none.
fn member_pads(member: &Member, length: Option<&MemberLength>) -> Vec<String> {
    let measured: Vec<String> = length
        .map(|length| length.pads.iter().filter_map(|pad| Some(format!("{}:{}", pad["footprint"].as_str()?, pad["pad"].as_str()?))).collect())
        .unwrap_or_default();
    match member {
        Member::Path { from, to } if measured.is_empty() => vec![from.geometry_name(), to.geometry_name()],
        _ => measured,
    }
}

/// Where a member's finding points and the objects it names: the first of its pads that can be
/// found (the board origin when none can), and its pads followed by the tracks, arcs and vias of
/// its measured route.
fn member_place(member: &Member, length: Option<&MemberLength>, locate: &dyn Fn(&str) -> Option<Point>) -> (Point, Vec<String>) {
    let pads = member_pads(member, length);
    let at = pads.iter().find_map(|pad| locate(pad.as_str())).unwrap_or(Point { x_nm: 0, y_nm: 0 });
    let objects = length.map(|length| length.objects.iter().map(ToString::to_string).collect::<Vec<_>>()).unwrap_or_default();
    (at, pads.into_iter().chain(objects).collect())
}

/// A finding without nets or clearance detail.
fn finding(kind: Kind, message: String, (at, items): (Point, Vec<String>), measure: Option<Measure>) -> Violation {
    Violation { origin: Origin::Standard, kind, message, at, items, clearance: None, nets: Vec::new(), measure }
}

/// The findings of one group from its report `row`, as [`report::evaluate_groups`] returns it,
/// and the measured `lengths`. `locate` finds a pad's centre by its `footprint-N:pad` name.
///
/// - A group whose pair nets overlap its net members, or whose target is unknown (no measured
///   member, or an unmeasured reference), gives one group-level unchecked finding with the reason.
/// - Each member that is not `measured` gives an unchecked finding with its status and reasons.
/// - Each member the report fails on length gives a length finding with its length, the target,
///   the signed deviation and the tolerance; its measure is |deviation| against the tolerance.
/// - Each pair member the report fails on skew gives a skew finding; its measure is |skew|
///   against the group's limit.
///
/// A measured member whose verdict waits on an unmeasured member gives no finding of its own:
/// that member's unchecked finding already keeps the group from passing.
///
/// Findings go to `found` one at a time, in that order, so none is kept here.
pub(super) fn group_findings(
    group: &MatchingGroup,
    row: &Value,
    lengths: &BTreeMap<Member, MemberLength>,
    locate: &dyn Fn(&str) -> Option<Point>,
    found: &mut dyn FnMut(Violation),
) {
    let name = &group.name;
    let tolerance = group.tolerance.length_nm();
    let target = row["target"]["length_nm"].as_i64();
    let reference = group.reference.as_ref().map(|member| (member, lengths.get(member)));
    let group_place = || match reference {
        Some((member, length)) => member_place(member, length, locate),
        None => group.members.first().map_or((Point { x_nm: 0, y_nm: 0 }, Vec::new()), |member| member_place(member, lengths.get(member), locate)),
    };
    let unsettled = if row.get("membership_error").is_some() {
        Some("a net of one of its pairs is also listed as a member".to_owned())
    } else if target.is_none() {
        Some(match (group.tolerance, reference) {
            (Tolerance::RelativeToReference { .. }, Some((member, length))) => {
                format!("its reference {} is not measured, so it has no target", member_label(member, length))
            }
            (Tolerance::RelativeToReference { .. }, None) => "it names no reference member, so it has no target".to_owned(),
            (Tolerance::Absolute { .. }, _) => "no member is measured, so it has no target".to_owned(),
        })
    } else {
        None
    };
    if let Some(reason) = unsettled {
        found(finding(Kind::MatchingGroupUnchecked, format!("Matching group \"{name}\" is not checked: {reason}"), group_place(), None));
    }
    let basis = match group.tolerance {
        Tolerance::Absolute { .. } => "the longest member",
        Tolerance::RelativeToReference { .. } => "the reference",
    };
    let rows = row["members"].as_array().map(Vec::as_slice).unwrap_or_default();
    for (member, entry) in group.members.iter().zip(rows) {
        let length = lengths.get(member);
        let label = member_label(member, length);
        let status = entry["status"].as_str().unwrap_or("unavailable");
        if status != "measured" {
            let reasons: Vec<&str> =
                entry["reasons"].as_array().map(|reasons| reasons.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
            let why = if reasons.is_empty() { status.replace('_', " ") } else { format!("{}: {}", status.replace('_', " "), reasons.join("; ")) };
            let message = format!("Matching group \"{name}\": {label} is not checked ({why})");
            found(finding(Kind::MatchingGroupUnchecked, message, member_place(member, length, locate), None));
            continue;
        }
        let failures: Vec<&str> =
            entry["failures"].as_array().map(|failures| failures.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        if let (true, Some(own), Some(deviation), Some(target)) =
            (failures.contains(&"length"), entry["length_nm"].as_i64(), entry["deviation_nm"].as_i64(), target)
        {
            let message = format!(
                "Matching group \"{name}\": {label} is {}, {} from the target {} ({basis}), outside the {} tolerance",
                mm(own),
                signed_mm(deviation),
                mm(target),
                mm(tolerance)
            );
            let measure = Measure::new(deviation.saturating_abs() as f64, tolerance);
            found(finding(Kind::MatchingGroupLength, message, member_place(member, length, locate), Some(measure)));
        }
        if let (true, Some(skew), Some(limit)) =
            (failures.contains(&"pair_skew"), entry["pair_skew"]["skew_nm"].as_i64(), entry["pair_skew"]["limit_nm"].as_i64())
        {
            let message = format!(
                "Matching group \"{name}\": {label} has {} skew (positive minus negative side), over the {} limit",
                signed_mm(skew),
                mm(limit)
            );
            let measure = Measure::new(skew.saturating_abs() as f64, limit);
            found(finding(Kind::MatchingGroupPairSkew, message, member_place(member, length, locate), Some(measure)));
        }
    }
}
