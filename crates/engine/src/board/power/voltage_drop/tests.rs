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

/// Relative tolerance for exact hand-derived regression values (0.0001%):
/// catches any geometry, sign or constant change immediately.
const EXACT_TOLERANCE: f64 = 1e-6;

fn close_exact(actual: f64, expected: f64) -> bool {
    (actual - expected).abs() <= expected.abs() * EXACT_TOLERANCE
}

/// A 0.30 mm finished hole, 1.60 mm tall barrel has copper from radius 0.15 mm to
/// 0.15 mm + t (A = pi*t*(d + t)):
/// - 20 um plating: A = 0.02010619 mm^2 -> 1.3719156 mOhm at 20 C, 1.4258319 mOhm at +10 K
/// - 35 um plating: A = 0.03683517 mm^2 -> 0.7488495 mOhm at 20 C, 0.7782792 mOhm at +10 K
#[test]
fn via_barrel_bounds() {
    let Barrel::Range { pessimistic_ohm, optimistic_ohm } = via_barrel_bounds_ohm(300_000, 1_600_000, 0.) else {
        panic!("a 0.30 mm finished hole must support the plating range");
    };
    assert!(close_exact(pessimistic_ohm, 0.0013719156), "20 um at 20 C was {pessimistic_ohm}");
    assert!(close_exact(optimistic_ohm, 0.0007488495), "35 um at 20 C was {optimistic_ohm}");
    assert!(optimistic_ohm < pessimistic_ohm);

    let Barrel::Range { pessimistic_ohm: pess_10k, optimistic_ohm: opt_10k } = via_barrel_bounds_ohm(300_000, 1_600_000, 10.) else {
        panic!("a 0.30 mm finished hole at +10 K must support the plating range");
    };
    assert!(close_exact(pess_10k, 0.0014258319), "20 um at +10 K was {pess_10k}");
    assert!(close_exact(opt_10k, 0.0007782792), "35 um at +10 K was {opt_10k}");
}

/// Because `via.drill_nm` is the finished hole diameter after plating, plating
/// sits outside the hole and small positive finished holes (including the 50 um
/// board minimum and 70 um) are not plugged; only non-positive holes or heights
/// are unsupported.
#[test]
fn small_finished_holes_are_supported_and_nonpositive_rejected() {
    // 50 um finished hole, 1.60 mm tall:
    // - 20 um: A = pi * 0.02 * 0.07 = 0.00439823 mm^2 (6.817270 mil^2) -> 6.2716142 mOhm at 20 C, 0.5316292 A at +10 K
    // - 35 um: A = pi * 0.035 * 0.085 = 0.00934624 mm^2 (14.486698 mil^2) -> 2.9513479 mOhm at 20 C, 0.9182143 A at +10 K
    let Barrel::Range { pessimistic_ohm, optimistic_ohm } = via_barrel_bounds_ohm(50_000, 1_600_000, 0.) else {
        panic!("a 50 um finished hole must be supported");
    };
    assert!(close_exact(pessimistic_ohm, 0.0062716142), "50 um 20 um resistance was {pessimistic_ohm}");
    assert!(close_exact(optimistic_ohm, 0.0029513479), "50 um 35 um resistance was {optimistic_ohm}");
    let BarrelCapacity::Range { pessimistic_a, optimistic_a } = via_barrel_capacity_bounds_a(50_000, 10.0) else {
        panic!("a 50 um finished hole must have valid barrel capacity");
    };
    assert!(close_exact(pessimistic_a, 0.53162921), "50 um 20 um capacity was {pessimistic_a}");
    assert!(close_exact(optimistic_a, 0.91821432), "50 um 35 um capacity was {optimistic_a}");
    assert!(matches!(via_barrel_bounds_ohm(70_000, 1_600_000, 0.), Barrel::Range { .. }));
    assert!(matches!(via_barrel_capacity_bounds_a(70_000, 10.0), BarrelCapacity::Range { .. }));

    for drill in [0, -1, -50_000] {
        assert_eq!(via_barrel_bounds_ohm(drill, 1_600_000, 0.), Barrel::Unsupported, "drill {drill}");
        assert_eq!(via_barrel_capacity_bounds_a(drill, 10.0), BarrelCapacity::Unsupported, "drill {drill}");
    }
    for height in [0, -1] {
        assert_eq!(via_barrel_bounds_ohm(300_000, height, 0.), Barrel::Unsupported, "height {height}");
    }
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

fn net_edge(from: usize, to: usize, resistance_ohm: f64, is_via: bool) -> NetworkEdge {
    NetworkEdge { from, to, resistance_ohm, is_via }
}

/// Via barrel IPC-2221 ampacity bounds use the finished-hole cross-section
/// A = pi * t * (d + t) over the 20–35 um plating range:
/// - 0.30 mm finished hole at +10 K:
///   - 20 um: A = 31.164661 mil^2 -> 1.6000977 A
///   - 35 um: A = 57.094634 mil^2 -> 2.4818345 A
/// - 0.07 mm finished hole at +10 K:
///   - 20 um: A = 8.765061 mil^2 -> 0.6378794 A
///   - 35 um: A = 17.895333 mil^2 -> 1.0702311 A
#[test]
fn via_barrel_capacity_bounds_match_ipc2221() {
    let BarrelCapacity::Range { pessimistic_a, optimistic_a } = via_barrel_capacity_bounds_a(300_000, 10.0) else {
        panic!("0.30 mm finished hole must have valid barrel capacity bounds");
    };
    assert!(close_exact(pessimistic_a, 1.60009765), "20 um capacity was {pessimistic_a}");
    assert!(close_exact(optimistic_a, 2.48183453), "35 um capacity was {optimistic_a}");
    assert!(pessimistic_a < optimistic_a);

    let BarrelCapacity::Range { pessimistic_a: small_pess, optimistic_a: small_opt } = via_barrel_capacity_bounds_a(70_000, 10.0) else {
        panic!("0.07 mm finished hole must have valid barrel capacity bounds");
    };
    assert!(close_exact(small_pess, 0.63787939), "70 um 20 um capacity was {small_pess}");
    assert!(close_exact(small_opt, 1.07023113), "70 um 35 um capacity was {small_opt}");

    for drill in [0, -10_000] {
        assert_eq!(via_barrel_capacity_bounds_a(drill, 10.0), BarrelCapacity::Unsupported);
    }
    for rise in [0.0, -10.0, f64::NAN, f64::INFINITY] {
        assert_eq!(via_barrel_capacity_bounds_a(300_000, rise), BarrelCapacity::Unsupported);
    }
}

/// Four equal parallel vias split 10 A evenly into 2.5 A each and quarter the drop.
#[test]
fn solve_network_splits_equal_parallel_vias() {
    let edges = [net_edge(0, 1, 0.004, true), net_edge(0, 1, 0.004, true), net_edge(0, 1, 0.004, true), net_edge(0, 1, 0.004, true)];
    let flow = solve_network(2, &edges, 0, &[load(1, 10.0)]).unwrap();
    assert!((flow.load_drops_v[0] - 0.01).abs() < 1e-12);
    for current in flow.edge_currents_a {
        assert!((current - 2.5).abs() < 1e-12, "via carried {current}");
    }
}

/// Unequal parallel vias divide current inversely with resistance.
#[test]
fn solve_network_splits_unequal_parallel_vias() {
    let edges = [net_edge(0, 1, 1.0, true), net_edge(0, 1, 3.0, true)];
    let flow = solve_network(2, &edges, 0, &[load(1, 4.0)]).unwrap();
    assert!((flow.edge_currents_a[0] - 3.0).abs() < 1e-12);
    assert!((flow.edge_currents_a[1] - 1.0).abs() < 1e-12);
    assert!((flow.load_drops_v[0] - 3.0).abs() < 1e-12);
}

/// Parallel vias stitched along finite-resistance top and bottom track buses obey KCL.
#[test]
fn solve_network_solves_track_stitched_via_ladder() {
    // Top bus: 0-1-2-3, Bottom bus: 4-5-6-7, 4 vias: (0,4), (1,5), (2,6), (3,7).
    let edges = [
        net_edge(0, 1, 0.0002, false),
        net_edge(1, 2, 0.0002, false),
        net_edge(2, 3, 0.0002, false),
        net_edge(4, 5, 0.0002, false),
        net_edge(5, 6, 0.0002, false),
        net_edge(6, 7, 0.0002, false),
        net_edge(0, 4, 0.004, true),
        net_edge(1, 5, 0.004, true),
        net_edge(2, 6, 0.004, true),
        net_edge(3, 7, 0.004, true),
    ];
    let flow = solve_network(8, &edges, 0, &[load(7, 10.0)]).unwrap();
    let via_sum: f64 = flow.edge_currents_a[6..10].iter().sum();
    assert!((via_sum - 10.0).abs() < 1e-10, "via sum was {via_sum}");
    assert!(flow.load_drops_v[0] > 0.0);
}

/// Same-layer non-via cycles remain refused even when the network solver is used.
#[test]
fn solve_network_refuses_non_via_cycles() {
    let parallel_tracks = [net_edge(0, 1, 1.0, false), net_edge(0, 1, 2.0, false)];
    assert_eq!(solve_network(2, &parallel_tracks, 0, &[load(1, 1.0)]).unwrap_err(), FlowError::ParallelPaths);
    assert_eq!(solve_network(3, &parallel_tracks, 0, &[load(1, 1.0), load(2, 1.0)]).unwrap_err(), FlowError::UnreachableLoad);

    let track_ring = [net_edge(0, 1, 1.0, false), net_edge(1, 2, 1.0, false), net_edge(2, 0, 1.0, false), net_edge(2, 3, 0.5, true)];
    assert_eq!(solve_network(4, &track_ring, 0, &[load(3, 1.0)]).unwrap_err(), FlowError::ParallelPaths);
}

/// Zero-resistance series edges contract cleanly alongside parallel vias, while
/// parallel zero-resistance edges are refused as an undefined current split.
#[test]
fn solve_network_handles_zero_ohm_series_and_refuses_parallel_shorts() {
    let series_zero = [net_edge(0, 1, 0.0, false), net_edge(1, 2, 1.0, true), net_edge(1, 2, 1.0, true)];
    let flow = solve_network(3, &series_zero, 0, &[load(2, 4.0)]).unwrap();
    assert!((flow.edge_currents_a[0] - 4.0).abs() < 1e-12);
    assert!((flow.edge_currents_a[1] - 2.0).abs() < 1e-12);
    assert!((flow.edge_currents_a[2] - 2.0).abs() < 1e-12);
    assert!((flow.load_drops_v[0] - 2.0).abs() < 1e-12);

    let parallel_zero = [net_edge(0, 1, 0.0, true), net_edge(0, 1, 0.0, true)];
    assert_eq!(solve_network(2, &parallel_zero, 0, &[load(1, 1.0)]).unwrap_err(), FlowError::DegenerateNetwork);
}

#[test]
fn invalid_resistance_is_not_a_parallel_copper_loop() {
    for resistance in [-1.0, f64::NAN, f64::INFINITY] {
        let edges = [net_edge(0, 1, resistance, true)];
        assert_eq!(solve_network(2, &edges, 0, &[load(1, 1.0)]).unwrap_err(), FlowError::DegenerateNetwork);
    }
}
