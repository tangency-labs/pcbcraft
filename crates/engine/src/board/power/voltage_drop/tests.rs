use super::*;

/// Relative tolerance for hand-derived expected values: enough for manual rounding,
/// far too tight to hide a wrong constant, exponent or formula.
const TOLERANCE: f64 = 0.005;

fn close(actual: f64, expected: f64) -> bool {
    (actual - expected).abs() <= expected.abs() * TOLERANCE
}

fn edge(from: usize, to: usize, resistance_ohm: f64) -> ResistiveEdge {
    ResistiveEdge { from, to, resistance_ohm }
}

fn load(node: usize, current_a: f64) -> Load {
    Load { node, current_a }
}

/// A 10 mm, 0.2 mm wide, 35 µm thick track at 20 °C resists about 24.63 mΩ.
#[test]
fn straight_track_resistance_at_twenty_celsius() {
    let resistance = track_resistance_ohm(10_000_000, 200_000, 35_000, 0.);
    assert!(close(resistance, 0.024629), "resistance was {resistance}");
}

/// A 10 K rise scales the same track's resistance by 3.93%.
#[test]
fn resistance_scales_with_the_requested_rise() {
    let resistance = track_resistance_ohm(10_000_000, 200_000, 35_000, 10.);
    assert!(close(resistance, 0.025597), "resistance was {resistance}");
    assert!(close(copper_rho_ohm_m(10.), 1.7917e-8));
}

/// A 0.3 mm drill, 1.6 mm tall barrel is bounded between the two plating walls:
/// about 1.57 mΩ thin and 0.95 mΩ thick, with a 25 µm midpoint near 1.28 mΩ.
#[test]
fn via_barrel_bounds() {
    let Barrel::Range { pessimistic_ohm, optimistic_ohm } = via_barrel_bounds_ohm(300_000, 1_600_000, 0.) else {
        panic!("a 0.3 mm drill must support the plating range");
    };
    assert!(close(pessimistic_ohm, 0.0015678), "pessimistic was {pessimistic_ohm}");
    assert!(close(optimistic_ohm, 0.00094653), "optimistic was {optimistic_ohm}");
    assert!(optimistic_ohm < pessimistic_ohm);
}

/// Drills at or below twice the plating ceiling cannot carry that wall: the model's
/// minimum 50 µm drill would be plugged solid, so its barrel reports unknown rather
/// than a bound computed for a barrel that cannot exist.
#[test]
fn small_drills_report_an_unsupported_barrel() {
    for drill in [50_000, 70_000] {
        assert_eq!(via_barrel_bounds_ohm(drill, 1_600_000, 0.), Barrel::Unsupported, "drill {drill}");
    }
    assert!(matches!(via_barrel_bounds_ohm(70_001, 1_600_000, 0.), Barrel::Range { .. }));
}

/// A ladder accumulates shared-trunk current and per-path drops exactly.
#[test]
fn ladder_accumulates_currents_and_drops() {
    let flow = accumulate(3, &[edge(0, 1, 1.0), edge(1, 2, 2.0)], 0, &[load(1, 1.0), load(2, 2.0)]).unwrap();
    assert_eq!(flow.edge_currents_a, vec![3.0, 2.0]);
    assert_eq!(flow.load_drops_v, vec![3.0, 7.0]);
}

/// One load on a path reduces to the current times the path resistance.
#[test]
fn single_load_is_current_times_path_resistance() {
    let flow = accumulate(3, &[edge(0, 1, 1.0), edge(1, 2, 2.0)], 0, &[load(2, 0.5)]).unwrap();
    assert_eq!(flow.edge_currents_a, vec![0.5, 0.5]);
    assert_eq!(flow.load_drops_v, vec![1.5]);
}

/// Parallel copper is refused rather than approximated through a spanning tree.
#[test]
fn parallel_edges_are_refused() {
    let error = accumulate(2, &[edge(0, 1, 1.0), edge(0, 1, 2.0)], 0, &[load(1, 1.0)]).unwrap_err();
    assert_eq!(error, FlowError::ParallelPaths);
}

/// A ring of copper shares current around the loop and is refused.
#[test]
fn cycles_are_refused() {
    let error = accumulate(3, &[edge(0, 1, 1.0), edge(1, 2, 2.0), edge(2, 0, 3.0)], 0, &[load(1, 1.0)]).unwrap_err();
    assert_eq!(error, FlowError::ParallelPaths);
}

/// A load off the source's component is unreachable, not silently zero.
#[test]
fn unreachable_loads_are_refused() {
    let error = accumulate(4, &[edge(0, 1, 1.0)], 0, &[load(3, 1.0)]).unwrap_err();
    assert_eq!(error, FlowError::UnreachableLoad);
}

/// Copper beyond the loads carries no current and changes nothing, like a stub.
#[test]
fn unrouted_stubs_are_ignored() {
    let flow = accumulate(3, &[edge(0, 1, 1.0), edge(1, 2, 5.0)], 0, &[load(1, 2.0)]).unwrap();
    assert_eq!(flow.edge_currents_a, vec![2.0, 0.0]);
    assert_eq!(flow.load_drops_v, vec![2.0]);
}

/// Zone nodes join copper at zero resistance, so they add no drop.
#[test]
fn zero_resistance_edges_add_no_drop() {
    let flow = accumulate(3, &[edge(0, 1, 0.0), edge(1, 2, 2.0)], 0, &[load(2, 1.0)]).unwrap();
    assert_eq!(flow.load_drops_v, vec![2.0]);
}

/// A load at the source itself drops zero.
#[test]
fn load_at_the_source_drops_zero() {
    let flow = accumulate(2, &[edge(0, 1, 1.0)], 0, &[load(0, 1.0), load(1, 1.0)]).unwrap();
    assert_eq!(flow.load_drops_v, vec![0.0, 1.0]);
    assert_eq!(flow.edge_currents_a, vec![1.0]);
}

/// Independent branches accumulate their own currents and equal drops.
#[test]
fn star_branches_are_independent() {
    let flow = accumulate(4, &[edge(0, 1, 1.0), edge(0, 2, 1.0), edge(0, 3, 1.0)], 0, &[load(1, 1.0), load(2, 2.0), load(3, 3.0)]).unwrap();
    assert_eq!(flow.edge_currents_a, vec![1.0, 2.0, 3.0]);
    assert_eq!(flow.load_drops_v, vec![1.0, 2.0, 3.0]);
}
