//! Size each change of layer, not the total number of vias on a net. Reuse
//! the voltage-drop contact graph before resistance or current solving.

use super::{MAX_LISTED, NetRow};
use crate::board::{
    fill::Fill,
    parallel::default_worker_count,
    power::voltage_drop::{
        BarrelCapacity, VIA_PLATING_RANGE_NM,
        graph::{BoardCopper, ZoneCopper, topology_in},
        via_barrel_capacity_bounds_a,
    },
    track::CopperPresentation,
    view::BoardView,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

const MAX_ITEMS: usize = 64;

/// The contact graph assumes intact copper, so an overlap leaves the net's layer changes unknown.
const CUT_COPPER: &str = "The net's copper touches a non-plated opening (drill, slot or recess) or crosses the board edge, or a cut-out could not be resolved. The via count assumes intact copper.";

#[derive(Default)]
pub(super) struct Summary {
    pub checked: usize,
    pub shortfalls: usize,
    pub unchecked: Option<String>,
}

pub(super) fn method() -> Value {
    json!({
        "area": "pi * t * (finished_hole_diameter + t), converted to square mils (Infineon AN52209 eq. 17)",
        "plating_bounds_nm": VIA_PLATING_RANGE_NM,
        "capacity": "IPC-2221 external coefficient applied per barrel at the authored rise, assuming ideal sharing in proportion to capacity",
        "grouping": "parallel barrels between the same non-barrel copper components and contacted layers; pads are potential loads, unloaded intermediate stubs are ignored",
        "count": "fewest installed barrels, largest first, meeting the target at thin plating; if short, keep all and add copies of the smallest drill",
    })
}

struct Sizing {
    required: usize,
    smallest_drill_nm: i64,
    pessimistic: f64,
    optimistic: f64,
}

/// Equal drills use one multiplication, including at exact integer boundaries.
/// For mixed drills, only installed barrels contribute to the reported capacity.
fn size(mut drills: Vec<i64>, current: f64, rise: f64) -> Option<Sizing> {
    if !current.is_finite() || current <= 0.0 {
        return None;
    }
    drills.sort_unstable_by(|a, b| b.cmp(a));
    let smallest_drill_nm = *drills.last()?;
    let mut required = None;
    let (mut pessimistic, mut optimistic) = (0.0, 0.0);
    let mut count = 0;
    while let Some(&drill) = drills.get(count) {
        let BarrelCapacity::Range { pessimistic_a, optimistic_a } = via_barrel_capacity_bounds_a(drill, rise) else { return None };
        let copies = drills[count..].partition_point(|&d| d == drill);
        let capacity = |n: usize| pessimistic + n as f64 * pessimistic_a;
        if required.is_none() && (capacity(copies) >= current || drill == smallest_drill_nm) {
            let needed = ((current - pessimistic) / pessimistic_a).ceil();
            // Keep integer counts exactly representable in the response and the comparison.
            if !needed.is_finite() || needed > u32::MAX as f64 - count as f64 - 1.0 {
                return None;
            }
            let n = needed as usize;
            let enough = (n.saturating_sub(1).max(1)..=n + 1).find(|&n| capacity(n) >= current)?;
            required = Some(count + enough);
        }
        pessimistic = capacity(copies);
        optimistic += copies as f64 * optimistic_a;
        count += copies;
    }
    Some(Sizing { required: required?, smallest_drill_nm, pessimistic, optimistic })
}

/// Count checked transitions and shortfalls in `rows` and append a `via_count` finding to
/// `findings` for each shortfall, even beyond the `MAX_LISTED / 2` transitions returned.
/// Preparation failure marks all mapped rows unchecked. Unsupported machining, cut copper,
/// uncertain topology or missing inputs leave the affected net unchecked with a reason.
/// If sizing fails for one transition, record the reason but still count the others.
pub(super) fn scan(
    view: BoardView<'_>,
    presentation: &CopperPresentation,
    fill: Option<Arc<Fill>>,
    by_membership: &BTreeMap<usize, usize>,
    rows: &mut [NetRow],
    findings: &mut Vec<Value>,
) -> Vec<Value> {
    let mut listed = Vec::new();
    if view.vias().is_empty() || by_membership.is_empty() {
        return listed;
    }
    let lookup: BTreeMap<_, _> = view.vias().iter().map(|via| (via.id, via)).collect();
    let memberships = by_membership.iter().map(|(&member, &index)| (rows[index].net, member)).collect();
    let prepared = BoardCopper::prepare_with_fill_and_workers(view, fill, default_worker_count()).and_then(|mut copper| {
        let via_nets = copper.index_via_nets(&memberships)?;
        Ok((copper, via_nets))
    });
    let (copper, via_nets) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            for &index in by_membership.values() {
                rows[index].vias.unchecked = Some(error.to_string());
            }
            return listed;
        }
    };
    // Straight-copper preparation does not check machining. A recess can cut a barrel or
    // disconnect its land, so no layer change is sized until every recess is supported.
    let machining = view.require_post_machining_support();
    let cut = if machining.is_ok() { copper.nets_with_cut_copper(&via_nets) } else { Default::default() };
    for member in via_nets {
        let Some(&index) = by_membership.get(&member) else { continue };
        let row = &mut rows[index];
        if let Err(reason) = &machining {
            row.vias.unchecked = Some(reason.clone());
            continue;
        }
        if cut.contains(&member) {
            row.vias.unchecked = Some(CUT_COPPER.into());
            continue;
        }
        let topology = match topology_in(&copper, member, Some(row.net), ZoneCopper::JoinFilled) {
            Ok(topology) => topology,
            Err(error) => {
                row.vias.unchecked = Some(error.to_string());
                continue;
            }
        };
        if let Some(reason) = topology.refusals().first().or_else(|| topology.reasons().first()) {
            row.vias.unchecked = Some(reason.clone());
            continue;
        }
        if topology.vias.iter().any(|via| {
            presentation.net_gaps.contains_key(&via.id)
                || presentation.routed_members.get(&via.id).is_some_and(|&owner| owner != member)
                || via.contacted.iter().any(|&layer| topology.stackup.copper_position(layer).is_none())
        }) {
            row.vias.unchecked = Some("Conflicting via membership or unknown layer order.".into());
            continue;
        }
        let parse = |text: Option<&str>| text?.parse::<f64>().ok();
        let (Some(current), Some(rise)) = (parse(row.current.as_deref()), parse(row.rise.as_deref())) else {
            row.vias.unchecked = Some("Missing current or temperature rise.".into());
            continue;
        };
        for ((from, to, _, _), mut items) in topology.via_transitions() {
            items.sort_unstable();
            let actual = items.len();
            let drills = items.iter().map(|id| lookup[id].drill_nm).collect();
            let Some(sizing) = size(drills, current, rise) else {
                row.vias.unchecked = Some("Unsupported barrel geometry, temperature rise or required count.".into());
                continue;
            };
            let short = sizing.required > actual;
            row.vias.checked += 1;
            row.vias.shortfalls += usize::from(short);
            if !short && listed.len() >= MAX_LISTED / 2 {
                continue;
            }
            items.truncate(MAX_ITEMS);
            let detail = json!({
                "net": row.net, "source": row.source, "basis": "current_intent",
                "from_layer": from, "to_layer": to, "location": lookup[&items[0]].at,
                "required_current_a": current, "actual_vias": actual, "required_vias": sizing.required,
                "additional_drill_nm": sizing.smallest_drill_nm,
                "capacity_a": {"pessimistic": sizing.pessimistic, "optimistic": sizing.optimistic},
                "items_omitted": actual - items.len(),
            });
            if listed.len() < MAX_LISTED / 2 {
                listed.push(json!({"items":items,"detail":detail,"status":if short {"shortfall"} else {"within"}}));
            }
            if short {
                findings.push(json!({
                    "kind":"via_count", "items":items, "detail":detail,
                    "message":format!("This layer change has {actual} via(s); the net's authored current needs {} (IPC-2221 estimate).", sizing.required),
                }));
            }
        }
    }
    listed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_at_exact_capacity_and_mixed_drill_boundaries() {
        let small = size(vec![120_000], 1.0, 10.0).unwrap();
        let large = size(vec![360_000], 1.0, 10.0).unwrap();
        let both = small.pessimistic + large.pessimistic;
        let drills = || vec![120_000, 360_000];
        let mix = size(drills(), both, 10.0).unwrap();
        assert_eq!(mix.required, 2);
        assert!((mix.pessimistic - both).abs() < 1e-12);
        assert!((mix.optimistic - (small.optimistic + large.optimistic)).abs() < 1e-12);
        assert_eq!(size(drills(), large.pessimistic, 10.0).unwrap().required, 1);
        assert_eq!(size(drills(), both.next_up(), 10.0).unwrap().required, 3);
        assert_eq!(size(drills(), both + 1.5 * small.pessimistic, 10.0).unwrap().required, 4);
        assert_eq!(size(vec![120_000; 5], 5.0 * small.pessimistic, 10.0).unwrap().required, 5);
    }

    /// Invalid current, rise, drill or an unrepresentable count must not produce an estimate.
    #[test]
    fn unsupported_barrels_and_counts_are_not_sized() {
        for invalid in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(size(vec![120_000], 1.0, invalid).is_none());
            assert!(size(vec![120_000], invalid, 10.0).is_none());
        }
        assert!(size(vec![120_000, 0], 0.1, 10.0).is_none());
        assert!(size(vec![120_000], 1e50, 10.0).is_none());
    }
}
