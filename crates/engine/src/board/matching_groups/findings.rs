//! Design check findings for matching groups.
//!
//! The findings are read from the same evaluation `pcb.matching_group_report` returns
//! ([`super::report::evaluate`] over members measured by [`super::report::measure_member_with`]),
//! so a member the report fails is a finding and a member the report cannot judge is listed as
//! unchecked, never passed. Lengths are compared exactly as the report compares them: routed
//! track and arc length, without via barrels. [`GroupCheck`] measures the members a bounded
//! batch at a time, so the editor's resumable check yields between batches.

use super::{MatchingGroup, Member, Tolerance, report};
use crate::{
    CommandError,
    board::{
        drc::{Kind, Measure, Origin, Violation},
        power::voltage_drop::graph::{BoardCopper, PreparedCopper},
        route_length::MemberLength,
        view::{BoardView, NetCounterparts},
    },
    schematic::Point,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Work units of a check step that measuring one member costs: a step with budget `b` measures
/// at most `max(1, b / MEMBER_COST)` members.
const MEMBER_COST: usize = 64;

/// A resumable measurement of every matching group member on one board, against the zone fill
/// the design check captured. It borrows nothing, so a check job keeps it between steps:
/// the first [`GroupCheck::step`] prepares the board copper, and each later step measures a
/// bounded batch of the distinct members. [`GroupCheck::finish`] then evaluates the groups as
/// `pcb.matching_group_report` does. The lengths do not depend on how the work was split.
pub(crate) struct GroupCheck {
    /// Every distinct member of every group, in board order of first use.
    members: Vec<Member>,
    /// How many of `members` are measured.
    done: usize,
    lengths: BTreeMap<Member, MemberLength>,
    fill: Option<std::sync::Arc<crate::board::fill::Fill>>,
    workers: usize,
    /// The prepared copper, or why it could not be prepared, and the net correspondence;
    /// `None` until the first step.
    inputs: Option<(Result<PreparedCopper, CommandError>, NetCounterparts)>,
}

impl GroupCheck {
    /// The units of work for progress: one per distinct member plus one for preparing the copper.
    pub(crate) fn len(&self) -> usize {
        self.members.len() + 1
    }

    /// The units of [`Self::len`] already done.
    pub(crate) fn done(&self) -> usize {
        self.done + usize::from(self.inputs.is_some())
    }

    /// Advance the measurement on `view`, the board snapshot this check was created from.
    /// Without members it is done at once and prepares nothing. Otherwise the first call
    /// prepares the board copper once, an indivisible unit, and yields; each later call
    /// measures at most `max(1, budget / MEMBER_COST)` members. Returns whether every member
    /// is measured. Copper that could not be prepared leaves every member unavailable with
    /// that reason, as in the report.
    pub(crate) fn step(&mut self, view: BoardView<'_>, budget: usize) -> bool {
        if self.done >= self.members.len() {
            return true;
        }
        let Some((prepared, counterparts)) = self.inputs.take() else {
            let (copper, counterparts) = report::prepare_inputs_with_workers(view, &report::ZoneFill::Captured(self.fill.clone()), self.workers);
            self.inputs = Some((copper.map(BoardCopper::detach), counterparts));
            return false;
        };
        let project = view.project();
        let copper = prepared.map(|prepared| BoardCopper::attach(view, prepared));
        let end = self.done.saturating_add((budget / MEMBER_COST).max(1)).min(self.members.len());
        for &member in &self.members[self.done..end] {
            let length = report::measure_member_with(project, view, copper.as_ref(), &counterparts, member);
            self.lengths.insert(member, length);
        }
        self.done = end;
        self.inputs = Some((copper.map(BoardCopper::detach), counterparts));
        self.done >= self.members.len()
    }

    /// Evaluate every group on `view` from the measured lengths, ready to give its findings.
    /// Call it once [`Self::step`] has returned true; a member not measured yet is reported
    /// as unmeasured, never passed.
    pub(crate) fn finish(self, view: BoardView<'_>) -> Evaluation<'_> {
        let project = view.project();
        let groups: Vec<&MatchingGroup> = project.board.matching_groups.iter().collect();
        let rows = groups.iter().map(|group| report::evaluate(group, &self.lengths, &project.net_registry)).collect();
        let named: BTreeSet<String> = groups
            .iter()
            .flat_map(|group| group.members.iter().chain(group.reference.as_ref()))
            .flat_map(|member| member_pads(member, self.lengths.get(member)))
            .collect();
        let pads = pad_centers(view, &named);
        Evaluation { groups, rows, lengths: self.lengths, pads }
    }
}

/// Every matching group of one board evaluated once, ready to give its design check findings
/// one at a time with [`Evaluation::for_each_finding`]. Holding the evaluation rather than a
/// list of findings keeps memory to the measured lengths: a caller can stream the findings
/// into a bounded collector, or replay them, without retaining every finding's route objects.
pub(crate) struct Evaluation<'a> {
    groups: Vec<&'a MatchingGroup>,
    rows: Vec<Value>,
    lengths: BTreeMap<Member, MemberLength>,
    /// The centre of every pad a finding can point at, by its `footprint-N:pad` name, resolved
    /// once so emitting or replaying the findings resolves no placement.
    pads: BTreeMap<String, Point>,
}

impl BoardView<'_> {
    /// Start measuring every matching group on this board against the zone `fill` the caller
    /// captured (`None`: no completed fill, so zones take part by their authored outlines). A
    /// board without groups returns `None` and prepares no copper.
    pub(crate) fn matching_group_check(self, fill: Option<std::sync::Arc<crate::board::fill::Fill>>) -> Option<GroupCheck> {
        self.matching_group_check_with_workers(fill, crate::board::parallel::default_worker_count())
    }

    /// [`Self::matching_group_check`] using at most `workers` native threads when preparing board
    /// copper.
    pub(crate) fn matching_group_check_with_workers(
        self,
        fill: Option<std::sync::Arc<crate::board::fill::Fill>>,
        workers: usize,
    ) -> Option<GroupCheck> {
        let groups = &self.project().board.matching_groups;
        if groups.is_empty() {
            return None;
        }
        let mut seen = BTreeSet::new();
        let members = groups.iter().flat_map(|group| group.members.iter().copied()).filter(|member| seen.insert(*member)).collect();
        Some(GroupCheck { members, done: 0, lengths: BTreeMap::new(), fill, workers, inputs: None })
    }
}

impl<'a> BoardView<'a> {
    /// Evaluate every matching group on this board as `pcb.matching_group_report` does, but
    /// against the zone `fill` the caller captured, in one call: [`Self::matching_group_check_with_workers`]
    /// stepped without a limit. A board without groups returns `None` and prepares no copper;
    /// otherwise the copper is prepared once for all groups using at most `workers` native threads.
    pub(crate) fn matching_group_evaluation_with_workers(
        self,
        fill: Option<std::sync::Arc<crate::board::fill::Fill>>,
        workers: usize,
    ) -> Option<Evaluation<'a>> {
        let mut check = self.matching_group_check_with_workers(fill, workers)?;
        while !check.step(self, usize::MAX) {}
        Some(check.finish(self))
    }
}

impl Evaluation<'_> {
    /// Net and pair measurements resolve board names before checking topology. Use those
    /// names even when there are no route objects or end pads to put on the wire finding.
    pub(crate) fn member_matches_net(&self, finding: &Violation, names: &BTreeSet<String>) -> bool {
        let Some((_, Some(member))) = finding.matching_group() else { return false };
        let Some(length) = self.lengths.get(&member) else { return false };
        match member {
            Member::Net { .. } => length.name.as_ref().is_some_and(|name| names.contains(name)),
            Member::Pair { .. } => length.pair.as_ref().is_some_and(|pair| {
                ["positive", "negative"].into_iter().any(|side| pair[side]["net_name"].as_str().is_some_and(|name| names.contains(name)))
            }),
            // Paths have authored endpoints rather than a declared net.
            Member::Path { .. } => false,
        }
    }

    /// Give `sink` the design check findings of every group, group by group in board order and
    /// in the same order on every call: a member outside its group's length tolerance
    /// ([`Kind::MatchingGroupLength`]), a pair member over the group's skew limit
    /// ([`Kind::MatchingGroupPairSkew`]), and a member that could not be measured or a group
    /// without a settled target ([`Kind::MatchingGroupUnchecked`]). See [`group_findings`].
    pub(crate) fn for_each_finding(&self, sink: &mut dyn FnMut(Violation)) {
        let locate = |name: &str| self.pads.get(name).copied();
        for (group, row) in self.groups.iter().zip(&self.rows) {
            group_findings(group, row, &self.lengths, &locate, sink);
        }
    }
}

/// The centre of each pad of `names`, given as `footprint-N:pad`. The named placements are
/// resolved together in one traversal that shares the accepted terminal index, rather than one
/// resolution per name. A name whose placement or pad is gone is left out; where a placement has
/// two pads of one number, the first one gives the centre.
pub(crate) fn pad_centers(view: BoardView<'_>, names: &BTreeSet<String>) -> BTreeMap<String, Point> {
    let footprints: BTreeSet<String> = names.iter().filter_map(|name| name.split_once(':')).map(|(footprint, _)| footprint.to_owned()).collect();
    let mut centers = BTreeMap::new();
    for footprint in view.footprints_for_ids(&footprints) {
        for pad in footprint.pads {
            let name = format!("{}:{}", footprint.id, pad.number);
            if names.contains(&name) {
                centers.entry(name).or_insert(pad.center);
            }
        }
    }
    centers
}

/// How a finding names a group: its name, which need not be unique, and its UUID, which
/// `matching_groups.update` takes.
fn group_label(group: &MatchingGroup) -> String {
    format!("Matching group \"{}\" (id {})", group.name, group.id)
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
pub(crate) fn member_label(member: &Member, length: Option<&MemberLength>) -> String {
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

/// Where a member's finding points and the objects it names: the place that stops its measurement
/// when one is known, otherwise the first of its pads that can be found (the board origin when
/// none can), and its pads followed by the tracks, arcs and vias of its measured route or of
/// that place.
fn member_place(member: &Member, length: Option<&MemberLength>, locate: &dyn Fn(&str) -> Option<Point>) -> (Point, Vec<String>) {
    let pads = member_pads(member, length);
    let faults = length.map_or(&[][..], |length| &length.faults);
    let at = faults
        .iter()
        .find_map(|fault| serde_json::from_value(fault["points"][0].clone()).ok())
        .or_else(|| pads.iter().find_map(|pad| locate(pad.as_str())))
        .unwrap_or(Point { x_nm: 0, y_nm: 0 });
    let measured = length.into_iter().flat_map(|length| length.objects.iter().map(ToString::to_string));
    let stopped = faults.iter().filter_map(|fault| fault["objects"].as_array()).flatten().filter_map(|object| object.as_str().map(str::to_owned));
    let objects: Vec<String> = measured.chain(stopped).collect();
    (at, pads.into_iter().chain(objects).collect())
}

/// A finding without nets or clearance detail, carrying its group and optional member identity
/// as non-wire navigation metadata.
fn finding(
    group: uuid::Uuid,
    member: Option<Member>,
    kind: Kind,
    message: String,
    (at, items): (Point, Vec<String>),
    measure: Option<Measure>,
) -> Violation {
    Violation { origin: Origin::MatchingGroup { group, member }, kind, message, at, items, clearance: None, nets: Vec::new(), measure }
}

/// The findings of one group from its report `row`, as [`report::evaluate`] returns it,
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
    let name = group_label(group);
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
        found(finding(group.id, None, Kind::MatchingGroupUnchecked, format!("{name} is not checked: {reason}"), group_place(), None));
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
            let message = format!("{name}: {label} is not checked ({why})");
            found(finding(group.id, Some(*member), Kind::MatchingGroupUnchecked, message, member_place(member, length, locate), None));
            continue;
        }
        let failures: Vec<&str> =
            entry["failures"].as_array().map(|failures| failures.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        if let (true, Some(own), Some(deviation), Some(target)) =
            (failures.contains(&"length"), entry["length_nm"].as_i64(), entry["deviation_nm"].as_i64(), target)
        {
            let message = format!(
                "{name}: {label} is {}, {} from the target {} ({basis}), outside the {} tolerance",
                mm(own),
                signed_mm(deviation),
                mm(target),
                mm(tolerance)
            );
            let measure = Measure::new(deviation.saturating_abs() as f64, tolerance);
            found(finding(group.id, Some(*member), Kind::MatchingGroupLength, message, member_place(member, length, locate), Some(measure)));
        }
        if let (true, Some(skew), Some(limit)) =
            (failures.contains(&"pair_skew"), entry["pair_skew"]["skew_nm"].as_i64(), entry["pair_skew"]["limit_nm"].as_i64())
        {
            let message = format!("{name}: {label} has {} skew (positive minus negative side), over the {} limit", signed_mm(skew), mm(limit));
            let measure = Measure::new(skew.saturating_abs() as f64, limit);
            found(finding(group.id, Some(*member), Kind::MatchingGroupPairSkew, message, member_place(member, length, locate), Some(measure)));
        }
    }
}
