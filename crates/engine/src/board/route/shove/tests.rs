//! Shove fixtures are authored with shared commands and checked by the final compound validator.
use super::*;
use crate::{
    ADD_TRACKS, INITIALIZE_BOARD_SETUP, SET_COPPER_LOCKED,
    board::track::tests::{copper_layers, view},
    persistence::{decode_documents, encode_documents},
};

mod arcs;
mod local_contact;

fn p(x: i64, y: i64) -> Point {
    Point { x_nm: x * 100_000, y_nm: y * 100_000 }
}
fn board() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    s
}
fn add(s: &mut Session, points: Vec<Point>, width: i64) -> Vec<Uuid> {
    let old: BTreeSet<_> = view(s).tracks().iter().map(|t| t.id).collect();
    s.apply(ADD_TRACKS, &json!({"layer":copper_layers(s)[0],"width_nm":width,"points":points,"expected_revision":s.revision()})).unwrap();
    view(s).tracks().iter().filter(|t| !old.contains(&t.id)).map(|t| t.id).collect()
}
fn request(s: &Session) -> Request {
    Request {
        head: p(20, 20),
        target: p(80, 1),
        origin: None,
        layer: copper_layers(s)[0],
        width_nm: 250_000,
        posture: Posture::Diagonal,
        flipped: false,
        previous: Vec::new(),
        mode: Mode::Shove,
        merge_same_net: false,
        fixed: Vec::new(),
        replacements: Vec::new(),
        via_moves: Vec::new(),
    }
}
fn query(s: &Session) -> ClearanceQuery {
    s.clearance_query_with_rules(view(s).target, &json!({})).unwrap()
}

/// Plan publication revalidates independently, preserves the complete contact graph, and gives
/// exactly one undo entry for incoming and displaced copper together.
fn commit(s: &mut Session, request: &Request, plan: &Plan) {
    assert_eq!(plan.outcome, Outcome::Reached, "{plan:?}");
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let rev = s.revision();
    let mut points = Vec::new();
    for piece in &request.fixed {
        if let FixedCopper::Segment { start, end, .. } = piece {
            if points.is_empty() {
                points.push(*start);
            }
            points.push(*end);
        }
    }
    if points.is_empty() {
        points = plan.points.clone();
    } else {
        points.extend(plan.points.iter().copied().skip(1));
    }
    s.apply(
        ADD_TRACKS,
        &json!({"board":view(s).target.board,"layer":request.layer,"width_nm":request.width_nm,
        "points":points,"via_moves":plan.via_moves,"replacements":plan.replacements,"merge_same_net":request.merge_same_net,"expected_revision":rev}),
    )
    .unwrap();
    assert_eq!(s.revision(), rev + 1);
    let after = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&after).unwrap()).unwrap(), after);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);
}

/// A parallel incoming route pushes one neighbor; the solver retains its endpoints and width.
#[test]
fn single_neighbor_is_displaced_without_live_mutation() {
    let mut s = board();
    let id = add(&mut s, vec![p(0, 0), p(100, 0)], 500_000)[0];
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let request = request(&s);
    let plan = s.plan_route(&query(&s), &request, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap());
    assert_eq!(plan.replacements.len(), 1, "{plan:?}");
    assert_eq!(plan.replacements[0].track, id);
    assert_eq!(plan.replacements[0].points.first(), Some(&p(0, 0)));
    assert_eq!(plan.replacements[0].points.last(), Some(&p(100, 0)));
    commit(&mut s, &request, &plan);
}

/// Displacement propagates to a second different-width neighbor with deterministic source order.
#[test]
fn cascades_and_branches_keep_their_connections() {
    for branch in [false, true] {
        let mut s = board();
        add(&mut s, vec![p(0, 0), p(100, 0)], 250_000);
        if branch {
            add(&mut s, vec![p(95, 0), p(95, -40)], 500_000);
        } else {
            add(&mut s, vec![p(0, -7), p(100, -7)], 500_000);
        }
        let request = request(&s);
        let query = query(&s);
        let plan = s.plan_route(&query, &request, DEFAULT_BUDGET, &|| false).unwrap();
        assert_eq!(plan, s.plan_route(&query, &request, DEFAULT_BUDGET, &|| false).unwrap());
        assert!(!plan.replacements.is_empty(), "{branch}: {plan:?}");
        if !branch {
            assert_eq!(plan.replacements.len(), 2, "{plan:?}");
        }
        commit(&mut s, &request, &plan);
    }
}

/// Locked direct and indirect neighbors remain byte-identical; the initial path may detour around them.
#[test]
fn direct_and_indirect_locks_stay_fixed() {
    for indirect in [false, true] {
        let mut s = board();
        let first = add(&mut s, vec![p(0, 0), p(100, 0)], 250_000)[0];
        let locked = if indirect { add(&mut s, vec![p(0, -7), p(100, -7)], 500_000)[0] } else { first };
        s.apply(SET_COPPER_LOCKED, &json!({"board":view(&s).target.board,"tracks":[locked],"locked":true,"expected_revision":s.revision()})).unwrap();
        let original = view(&s).tracks().iter().find(|t| t.id == locked).unwrap().clone();
        let request = request(&s);
        let plan = s.plan_route(&query(&s), &request, DEFAULT_BUDGET, &|| false).unwrap();
        assert!(plan.replacements.iter().all(|r| r.track != locked));
        if plan.outcome == Outcome::Reached {
            commit(&mut s, &request, &plan);
        } else {
            assert!(plan.replacements.is_empty());
        }
        if !indirect {
            // The target lies in the locked rail's clearance: the route meets it directly
            // and, since it never moves, the refusal names it.
            assert!(matches!(plan.outcome, Outcome::Blocked { .. }), "{plan:?}");
            assert_eq!(plan.blocker, Some(locked.to_string()), "{plan:?}");
        }
        assert_eq!(view(&s).tracks().iter().find(|t| t.id == locked), Some(&original));
    }
}

/// Cancellation, budget exhaustion, stale sources and dropping a suspended job leave bytes
/// and revision unchanged. Native/browser batches return the exact synchronous plan.
#[test]
fn bounded_jobs_cancel_and_match_the_synchronous_plan() {
    let mut s = board();
    add(&mut s, vec![p(0, 0), p(100, 0)], 250_000);
    let request = request(&s);
    let query = query(&s);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(s.plan_route(&query, &request, DEFAULT_BUDGET, &|| true).unwrap().outcome, Outcome::Canceled);
    let exhausted = s.plan_route(&query, &request, 1, &|| false).unwrap();
    assert_eq!(exhausted.outcome, Outcome::Incomplete);
    assert!(exhausted.replacements.is_empty());
    let expected = s.plan_route(&query, &request, DEFAULT_BUDGET, &|| false).unwrap();
    let context = s.route_planning(view(&s).target).unwrap();
    let revision = s.revision();
    let mut suspended = s.prepare_route_plan(&context, request.clone(), DEFAULT_BUDGET).unwrap();
    for _ in 0..256 {
        assert!(!suspended.step(1), "must still be pending after the first probe");
        if suspended.progress().completed > 0 {
            break;
        }
    }
    assert!(suspended.progress().completed > 0);
    drop(suspended);
    assert_eq!(s.revision(), revision);
    assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap());
    let mut job = s.prepare_route_plan(&context, request.clone(), DEFAULT_BUDGET).unwrap();
    assert!(!job.step(0));
    for i in 0..100_000 {
        let probes = job.progress().completed;
        if job.step(1) {
            break;
        }
        assert!(job.progress().completed >= probes);
        assert!(job.progress().completed <= probes + 1);
        assert!(i < 99_999);
    }
    assert_eq!(job.take_result().unwrap().unwrap(), expected);
    assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap());
    s.apply("project.rename", &json!({"name":"Changed"})).unwrap();
    assert_eq!(s.plan_route(&query, &request, DEFAULT_BUDGET, &|| false).unwrap().outcome, Outcome::Stale);
}

/// Parallel mixed-width rails sharing an interior branch, with either stable-ID ordering.
fn parallel_rails(reverse: bool) -> (Session, Uuid, Uuid) {
    let mut s = board();
    let ids = add(&mut s, vec![p(0, 0), p(1, 0), p(2, 0)], 250_000);
    let (a, b) = if reverse { (ids[1], ids[0]) } else { (ids[0], ids[1]) };
    s.apply(
        crate::RESHAPE_TRACKS,
        &json!({"tracks":[
        {"track":a,"start":Point{x_nm:-975_000,y_nm:5_000_000},"end":Point{x_nm:19_025_000,y_nm:5_000_000}},
        {"track":b,"start":Point{x_nm:0,y_nm:5_800_000},"end":Point{x_nm:20_000_000,y_nm:5_800_000}}],"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(crate::SET_TRACK_WIDTH, &json!({"tracks":[a],"width_nm":500_000,"expected_revision":s.revision()})).unwrap();
    add(&mut s, vec![Point { x_nm: 17_000_000, y_nm: 5_000_000 }, Point { x_nm: 17_000_000, y_nm: 8_000_000 }], 250_000);
    assert_eq!(view(&s).copper().expect("arc-free fixture copper").tracks[&a], view(&s).copper().expect("arc-free fixture copper").tracks[&b]);
    (s, a, b)
}

/// Parallel tracks joined through a branch still need spacing when displaced. Their shared
/// island must not authorize collapse of originally separated copper, in either work-queue order.
#[test]
fn connected_parallel_tracks_cannot_be_shoved_under_each_other() {
    use crate::board::geometry::Contour;
    for reverse in [false, true] {
        let (mut s, a, b) = parallel_rails(reverse);
        let original = view(&s).tracks().to_vec();
        let prefix = [
            Point { x_nm: 6_858_000, y_nm: 7_366_000 },
            Point { x_nm: 10_566_657, y_nm: 7_366_000 },
            Point { x_nm: 11_445_634, y_nm: 6_487_023 },
            Point { x_nm: 13_324_977, y_nm: 6_487_023 },
            Point { x_nm: 14_224_000, y_nm: 5_588_000 },
            Point { x_nm: 14_224_000, y_nm: 4_572_000 },
        ];
        let request = Request {
            head: prefix[5],
            origin: Some((prefix[0], copper_layers(&s)[0])),
            fixed: prefix
                .windows(2)
                .map(|p| FixedCopper::Segment { start: p[0], end: p[1], layer: copper_layers(&s)[0], width_nm: 250_000 })
                .collect(),
            target: Point { x_nm: 11_430_000, y_nm: 1_778_000 },
            ..request(&s)
        };
        let plan = s.plan_route(&query(&s), &request, DEFAULT_BUDGET, &|| false).unwrap();
        if plan.outcome != Outcome::Reached {
            assert!(plan.replacements.is_empty());
            continue;
        }
        let pieces = |id| {
            let track = original.iter().find(|t| t.id == id).unwrap();
            let points = plan.replacements.iter().find(|r| r.track == id).map_or_else(|| vec![track.start, track.end], |r| r.points.clone());
            points.windows(2).map(|p| Contour::segment(p[0], p[1], track.width_nm).unwrap()).collect::<Vec<_>>()
        };
        let (left, right) = (pieces(a), pieces(b));
        let gap = left.iter().flat_map(|a| right.iter().map(move |b| a.gap(b))).fold(f64::INFINITY, f64::min);
        assert!(gap >= 200_000., "shared-island displacement collapsed spacing to {gap} nm: {plan:?}");
        commit(&mut s, &request, &plan);
    }
    // The compact approach in the same branched fixture has space for both
    // returns. Use its separately accepted witness so this test cannot pass
    // by refusing every candidate.
    let (mut s, a, b) = parallel_rails(false);
    let head = Point { x_nm: 2_159_000, y_nm: 6_604_000 };
    let target = Point { x_nm: 13_970_000, y_nm: -1_016_000 };
    validate_clean_branch_return(&s, a, b, vec![head, Point { x_nm: 6_350_000, y_nm: 6_604_000 }, target]);
    let request = Request { head, target, ..request(&s) };
    let plan = s.plan_route(&query(&s), &request, request.mode.default_probe_budget(), &|| false).unwrap();
    assert_eq!(plan.replacements.len(), 2, "{plan:?}");
    let shapes = |id, width| {
        plan.replacements
            .iter()
            .find(|r| r.track == id)
            .unwrap()
            .points
            .windows(2)
            .map(|p| Contour::segment(p[0], p[1], width).unwrap())
            .collect::<Vec<_>>()
    };
    for left in shapes(a, 500_000) {
        for right in shapes(b, 250_000) {
            assert!(left.gap(&right) >= 200_000., "{plan:?}");
        }
    }
    commit(&mut s, &request, &plan);
}

/// A push from either side keeps the displaced rails ahead, including after fixing a vertex.
/// Interior anchors on the other rail must be reserved before the first displacement.
#[test]
fn parallel_rails_push_forward_from_free_space_and_an_advanced_prefix() {
    for reverse in [false, true] {
        for case in 0..4 {
            let (mut s, a, b) = parallel_rails(reverse);
            add(&mut s, vec![Point { x_nm: -975_000, y_nm: 0 }, Point { x_nm: -975_000, y_nm: 5_000_000 }], 500_000);
            let start = if case == 0 { Point { x_nm: 1_000_000, y_nm: 6_700_000 } } else { Point { x_nm: 975_000, y_nm: 0 } };
            let target = if case == 0 {
                Point { x_nm: 6_000_000, y_nm: 5_200_000 }
            } else if case == 3 {
                Point { x_nm: 8_000_000, y_nm: 6_500_000 }
            } else {
                Point { x_nm: 4_000_000, y_nm: 6_500_000 }
            };
            let mut prefix = vec![start];
            if case >= 2 {
                prefix.push(Point { x_nm: 975_000, y_nm: 3_475_000 });
            }
            if case == 3 {
                prefix.push(Point { x_nm: 4_000_000, y_nm: 6_500_000 });
            }
            let request = Request {
                head: *prefix.last().unwrap(),
                target,
                origin: Some((start, copper_layers(&s)[0])),
                fixed: prefix
                    .windows(2)
                    .map(|p| FixedCopper::Segment { start: p[0], end: p[1], layer: copper_layers(&s)[0], width_nm: 250_000 })
                    .collect(),
                ..request(&s)
            };
            let plan = s.plan_route(&query(&s), &request, DEFAULT_BUDGET, &|| false).unwrap();
            assert_eq!(plan.outcome, Outcome::Reached, "case {case}, reverse {reverse}: {plan:?}");
            for (id, y) in [(a, 5_000_000), (b, 5_800_000)] {
                let replacement = plan.replacements.iter().find(|r| r.track == id).expect("both rails must move");
                assert!(
                    replacement.points.iter().all(|p| if case == 0 { p.y_nm <= y } else { p.y_nm >= y }),
                    "track wrapped behind push, case{case}: {plan:?}"
                );
                assert!(replacement.points.iter().any(|p| if case == 0 { p.y_nm < y } else { p.y_nm > y }));
            }
            commit(&mut s, &request, &plan);
        }
    }
}

/// Displaced same-net copper starts the next shove at clearance, before the user's route
/// reaches that next track. The opt-in policy may deliberately exempt the same-net neighbor.
#[test]
fn same_net_clearance_alone_propagates_the_next_shove() {
    for reverse in [false, true] {
        for merging in [false, true] {
            let (mut s, a, b) = parallel_rails(reverse);
            let request = Request {
                head: Point { x_nm: 6_000_000, y_nm: 7_300_000 },
                target: Point { x_nm: 11_000_000, y_nm: 6_000_000 },
                merge_same_net: merging,
                ..request(&s)
            };
            let original = query(&s);
            let upper = original.objects().iter().find(|o| o.name == a.to_string()).unwrap();
            let plan = s.plan_route(&original, &request, DEFAULT_BUDGET, &|| false).unwrap();
            assert_eq!(plan.outcome, Outcome::Reached, "{plan:?}");
            for leg in plan.points.windows(2) {
                let incoming = Contour::segment(leg[0], leg[1], request.width_nm).unwrap();
                assert!(incoming.gap(&upper.contour) >= 200_000., "incoming leg {leg:?} directly hits the upper rail");
            }
            assert!(plan.replacements.iter().any(|r| r.track == b));
            if !merging {
                assert!(plan.replacements.iter().any(|r| r.track == a), "same-net clearance did not propagate: {plan:?}");
            }
            commit(&mut s, &request, &plan);
        }
    }
}

/// The mixed-width branch fixture with fixed side contacts and an upper locked rail/via.
fn locked_channel(reverse: bool) -> (Session, Uuid, Uuid) {
    let (mut s, upper, lower) = parallel_rails(reverse);
    add(&mut s, vec![Point { x_nm: -975_000, y_nm: 0 }, Point { x_nm: -975_000, y_nm: 5_000_000 }], 500_000);
    add(&mut s, vec![Point { x_nm: 19_025_000, y_nm: 5_000_000 }, Point { x_nm: 19_025_000, y_nm: 0 }], 500_000);
    let lock = add(&mut s, vec![Point { x_nm: 4_000_000, y_nm: -4_000_000 }, Point { x_nm: 16_000_000, y_nm: -4_000_000 }], 500_000)[0];
    s.apply(SET_COPPER_LOCKED, &json!({"board":view(&s).target.board,"tracks":[lock],"locked":true,"expected_revision":s.revision()})).unwrap();
    s.apply(
        crate::ADD_VIA,
        &json!({"board":view(&s).target.board,"at":Point{x_nm:12_000_000,y_nm:-4_000_000},"via_diameter_nm":1_000_000,"via_drill_nm":500_000,"expected_revision":s.revision()}),
    )
    .unwrap();
    (s, upper, lower)
}

/// Advancing a vertical draft through the rails must not abandon a valid shove near the
/// locked rail above. The remaining channel fits both displaced widths and their clearances.
#[test]
fn advancing_to_the_top_keeps_the_two_rail_shove() {
    for reverse in [false, true] {
        let (s, upper, lower) = locked_channel(reverse);
        // An independently specified legal path demonstrates that the locked channel fits;
        // a search refusal here is not an intentional clearance or anchor limit.
        let mut witness = Session::default();
        witness.open_snapshot(s.snapshot().unwrap());
        witness.apply(ADD_TRACKS,&json!({"board":view(&witness).target.board,"layer":copper_layers(&witness)[0],"width_nm":250_000,
            "points":[Point{x_nm:8_128_000,y_nm:9_398_000},Point{x_nm:8_128_000,y_nm:-2_159_000}],
            "replacements":[
                {"track":upper,"points":[Point{x_nm:-975_000,y_nm:5_000_000},p(48,50),p(48,-32),p(105,-32),p(105,40),p(170,40),p(170,50),Point{x_nm:19_025_000,y_nm:5_000_000}]},
                {"track":lower,"points":[p(0,58),p(54,58),Point{x_nm:5_400_000,y_nm:-2_620_000},Point{x_nm:9_900_000,y_nm:-2_620_000},p(99,58),p(200,58)]}
            ],"expected_revision":witness.revision()})).expect("a legal two-rail shove fits below the locked rail");
        let source = encode_documents(s.snapshot().unwrap()).unwrap();
        for y in [1_016_000, -1_524_000, -2_159_000] {
            let request = Request { head: Point { x_nm: 8_128_000, y_nm: 9_398_000 }, target: Point { x_nm: 8_128_000, y_nm: y }, ..request(&s) };
            let polls = std::cell::Cell::new(0usize);
            let plan = s
                .plan_route(&query(&s), &request, DEFAULT_BUDGET, &|| {
                    polls.set(polls.get() + 1);
                    false
                })
                .unwrap();
            assert_eq!(plan.outcome, Outcome::Reached, "y={y}: {plan:?}");
            assert_eq!(plan.replacements.len(), 2, "y={y}: abandoned shove: {plan:?}");
            if y == -2_159_000 {
                let context = s.route_planning(view(&s).target).unwrap();
                let mut job = s.prepare_route_plan(&context, request.clone(), DEFAULT_BUDGET).unwrap();
                let mut done = false;
                for _ in 0..100_000 {
                    if job.step(1) {
                        done = true;
                        break;
                    }
                }
                assert!(done, "bounded alternative continuation did not finish");
                assert_eq!(job.take_result().unwrap().unwrap(), plan);
                for cut in [polls.get() / 2, polls.get() - 1] {
                    let count = std::cell::Cell::new(0usize);
                    let canceled = s
                        .plan_route(&query(&s), &request, DEFAULT_BUDGET, &|| {
                            count.set(count.get() + 1);
                            count.get() >= cut
                        })
                        .unwrap();
                    assert_eq!(canceled.outcome, Outcome::Canceled);
                    assert!(canceled.replacements.is_empty());
                    assert_eq!(source, encode_documents(s.snapshot().unwrap()).unwrap());
                }
                let exhausted = s.plan_route(&query(&s), &request, 64, &|| false).unwrap();
                assert!(exhausted.probes <= 64);
                assert_eq!(exhausted.outcome, Outcome::Incomplete);
                assert!(exhausted.replacements.is_empty());
            }
            let mut candidate = Session::default();
            candidate.open_snapshot(decode_documents(&source).unwrap());
            commit(&mut candidate, &request, &plan);
        }
        // Near the locked rail, a successful route must still displace both neighbors.
        // A failed cascade must not change to walking around the original movable copper.
        for x in [8_128_000, 9_017_000] {
            let request = Request { head: Point { x_nm: 8_128_000, y_nm: 9_398_000 }, target: Point { x_nm: x, y_nm: -2_667_000 }, ..request(&s) };
            let blocked = s.plan_route(&query(&s), &request, DEFAULT_BUDGET, &|| false).unwrap();
            if blocked.outcome == Outcome::Reached {
                assert_eq!(blocked.replacements.len(), 2, "abandoned shove: {blocked:?}");
                let mut candidate = Session::default();
                candidate.open_snapshot(decode_documents(&source).unwrap());
                commit(&mut candidate, &request, &blocked);
            } else {
                assert!(matches!(blocked.outcome, Outcome::Blocked { .. } | Outcome::Incomplete));
                assert_eq!(blocked.points, vec![request.head]);
                assert!(blocked.replacements.is_empty());
            }
            assert_eq!(source, encode_documents(s.snapshot().unwrap()).unwrap());
        }
    }
}

/// Independently validate a clean return around the branch against the compound transaction.
fn validate_clean_branch_return(s: &Session, upper: Uuid, lower: Uuid, points: Vec<Point>) {
    let mut witness = Session::default();
    witness.open_snapshot(s.snapshot().unwrap());
    witness.apply(ADD_TRACKS,&json!({"board":view(&witness).target.board,"layer":copper_layers(&witness)[0],"width_nm":250_000,
        "points":points,
        "replacements":[
            {"track":upper,"points":[Point{x_nm:-975_000,y_nm:5_000_000},Point{x_nm:-13_176,y_nm:5_000_000},Point{x_nm:7_027_828,y_nm:-2_041_004},Point{x_nm:14_394_572,y_nm:-2_041_004},Point{x_nm:17_000_000,y_nm:564_424},Point{x_nm:17_000_000,y_nm:5_000_000},Point{x_nm:19_025_000,y_nm:5_000_000}]},
            {"track":lower,"points":[Point{x_nm:0,y_nm:5_800_000},Point{x_nm:7_266_002,y_nm:-1_466_002},Point{x_nm:14_156_398,y_nm:-1_466_002},Point{x_nm:16_424_998,y_nm:802_598},Point{x_nm:16_424_998,y_nm:5_238_174},Point{x_nm:16_986_824,y_nm:5_800_000},Point{x_nm:17_000_000,y_nm:5_800_000},Point{x_nm:20_000_000,y_nm:5_800_000}]}
        ],"expected_revision":witness.revision()})).expect("the lateral branch corridor has an independently validated witness");
}

/// A lateral push must keep a return corridor to the fixed branch instead of trapping
/// the second rail behind the first speculative replacement.
#[test]
fn lateral_shove_keeps_a_valid_return_to_the_branch() {
    for reverse in [false, true] {
        let (s, upper, lower) = locked_channel(reverse);
        validate_clean_branch_return(
            &s,
            upper,
            lower,
            vec![
                Point { x_nm: 2_159_000, y_nm: 6_604_000 },
                Point { x_nm: 6_350_000, y_nm: 6_604_000 },
                Point { x_nm: 13_970_000, y_nm: -1_016_000 },
            ],
        );
        for x in [11_176_000, 12_192_000, 13_208_000, 13_970_000] {
            let request = Request { head: Point { x_nm: 2_159_000, y_nm: 6_604_000 }, target: Point { x_nm: x, y_nm: -1_016_000 }, ..request(&s) };
            let polls = std::cell::Cell::new(0);
            let plan = s
                .plan_route(&query(&s), &request, DEFAULT_BUDGET, &|| {
                    polls.set(polls.get() + 1);
                    false
                })
                .unwrap();
            assert_eq!(plan.outcome, Outcome::Reached, "x={x}: {plan:?}");
            assert_eq!(plan.replacements.len(), 2);
            assert_eq!(plan.shove.as_ref().unwrap().attempts, 2);
            if x == 13_970_000 && !reverse {
                let before = encode_documents(s.snapshot().unwrap()).unwrap();
                let context = s.route_planning(view(&s).target).unwrap();
                let mut job = s.prepare_route_plan(&context, request.clone(), DEFAULT_BUDGET).unwrap();
                let mut done = false;
                for _ in 0..100_000 {
                    let progress = job.progress().completed;
                    if job.step(1) {
                        done = true;
                        break;
                    }
                    assert!(job.progress().completed <= progress + 1);
                }
                assert!(done);
                assert_eq!(job.take_result().unwrap().unwrap(), plan);
                let limited = s.plan_route(&query(&s), &request, plan.probes - 1, &|| false).unwrap();
                assert!(limited.probes < plan.probes);
                match limited.outcome {
                    Outcome::Reached => {
                        // A smaller allowance can skip optional refinements and still
                        // certify the same two-rail cascade within the available work.
                        assert_eq!(limited.replacements.len(), 2);
                        let mut candidate = Session::default();
                        candidate.open_snapshot(s.snapshot().unwrap());
                        commit(&mut candidate, &request, &limited);
                    }
                    Outcome::Incomplete => {
                        assert_eq!(limited.points, vec![request.head]);
                        assert!(limited.replacements.is_empty());
                    }
                    other => panic!("unexpected limited outcome: {other:?}"),
                }
                let count = std::cell::Cell::new(0);
                let canceled = s
                    .plan_route(&query(&s), &request, DEFAULT_BUDGET, &|| {
                        count.set(count.get() + 1);
                        count.get() >= polls.get() - 1
                    })
                    .unwrap();
                assert_eq!(canceled.outcome, Outcome::Canceled);
                assert!(canceled.replacements.is_empty());
                assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap());
            }
            let mut candidate = Session::default();
            candidate.open_snapshot(s.snapshot().unwrap());
            commit(&mut candidate, &request, &plan);
        }
    }
}

/// Returning to a fixed branch should not introduce a long hairpin beside the incoming route.
#[test]
fn displaced_return_does_not_backtrack_along_the_incoming_route() {
    for reverse in [false, true] {
        let (s, upper, lower) = locked_channel(reverse);
        let head = Point { x_nm: 3_556_000, y_nm: 7_366_000 };
        let target = Point { x_nm: 13_462_000, y_nm: 254_000 };
        validate_clean_branch_return(&s, upper, lower, vec![head, Point { x_nm: 6_350_000, y_nm: head.y_nm }, target]);
        let request = Request { head, target, ..request(&s) };
        let plan = s.plan_route(&query(&s), &request, DEFAULT_BUDGET, &|| false).unwrap();
        assert_eq!(plan.outcome, Outcome::Reached, "{plan:?}");
        let displaced = &plan.replacements.iter().find(|r| r.track == lower).unwrap().points;
        let retreat: i64 = displaced.windows(2).map(|p| (p[0].x_nm - p[1].x_nm).max(0)).sum();
        assert!(retreat <= 250_000, "unnecessary return backtracks{retreat}nm: {plan:?}");
        let mut candidate = Session::default();
        candidate.open_snapshot(s.snapshot().unwrap());
        commit(&mut candidate, &request, &plan);
    }
}

/// Unrelated tracks behind the push must not consume the forward-guide quota. Both
/// source orders, posture senses and cursor progressions retain a legal two-rail shove.
#[test]
fn bent_approach_below_the_rails_still_shoves() {
    for reverse in [false, true] {
        for flipped in [false, true] {
            for unrelated in [0, 12] {
                let (mut s, upper, lower) = locked_channel(reverse);
                let mut unchanged = Vec::new();
                for i in 0..unrelated {
                    let x = -12_000_000 + i * 500_000;
                    let id = add(&mut s, vec![Point { x_nm: x, y_nm: 9_000_000 }, Point { x_nm: x, y_nm: 14_000_000 }], 250_000)[0];
                    unchanged.push(view(&s).tracks().iter().find(|t| t.id == id).unwrap().clone());
                }
                let point = |x, y| Point { x_nm: x, y_nm: y };
                let prefix = [point(-3_556_000, 3_810_000), point(-3_556_000, 6_096_000), point(254_000, 9_906_000), point(4_318_000, 9_906_000)];
                let mut req = request(&s);
                req.head = *prefix.last().unwrap();
                req.origin = Some((prefix[0], req.layer));
                req.flipped = flipped;
                req.fixed = prefix
                    .windows(2)
                    .map(|pair| FixedCopper::Segment { start: pair[0], end: pair[1], layer: req.layer, width_nm: req.width_nm })
                    .collect();
                let before = encode_documents(s.snapshot().unwrap()).unwrap();
                let q = query(&s);
                let mut last = None;
                for y in [6_858_000, 6_604_000, 6_350_000, 6_096_000, 5_842_000, 5_588_000, 5_334_000, 5_080_000] {
                    req.target = point(7_874_000, y);
                    let result = s.plan_route(&q, &req, DEFAULT_BUDGET, &|| false).unwrap();
                    assert_eq!(result.outcome, Outcome::Reached, "reverse{reverse} flipped{flipped} unrelated{unrelated} y{y}: {result:?}");
                    assert!(result.probes <= DEFAULT_BUDGET);
                    if y <= 5_334_000 {
                        assert!(result.replacements.iter().any(|r| r.track == lower), "{result:?}");
                        assert!(result.replacements.iter().any(|r| r.track == upper), "{result:?}");
                    }
                    req.previous = result.points.clone();
                    last = Some(result);
                }
                assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap());
                let result = last.unwrap();
                commit(&mut s, &req, &result);
                for original in unchanged {
                    assert_eq!(view(&s).tracks().iter().find(|t| t.id == original.id), Some(&original));
                }
            }
        }
    }
}

/// A short push between long rails must localize their bends rather than sweep
/// distant hooked copper into the cascade. Rotation and source insertion order
/// change without changing the available channel or its clearance requirements.
#[test]
fn local_rail_displacements_leave_distant_hooks_untouched() {
    for turns in 0..4 {
        for reverse in [false, true] {
            let mut s = board();
            let point = |x: i64, y: i64| {
                let (mut x, mut y) = (x, y);
                for _ in 0..turns {
                    (x, y) = (-y, x);
                }
                Point { x_nm: x + 30_000_000, y_nm: y - 20_000_000 }
            };
            let mut paths = vec![
                (vec![point(-975_000, 5_000_000), point(19_025_000, 5_000_000)], 500_000),
                (vec![point(0, 5_800_000), point(20_000_000, 5_800_000)], 250_000),
                (vec![point(17_000_000, 5_000_000), point(17_000_000, 8_000_000)], 250_000),
                (
                    vec![
                        point(-400_000, 1_000_000),
                        point(-400_000, 4_400_000),
                        point(7_200_000, 4_400_000),
                        point(8_800_000, 2_800_000),
                        point(14_000_000, 2_800_000),
                    ],
                    250_000,
                ),
            ];
            // Additional legal source fragments supply fixed guide caps near the
            // far side of the channel, outside the requested local displacement.
            for i in 0..12 {
                let x = -3_000_000 - i * 700_000;
                paths.push((vec![point(x, 1_000_000), point(x, 4_000_000)], 250_000));
            }
            if reverse {
                paths.reverse();
            }
            for (points, width) in paths {
                add(&mut s, points, width);
            }
            let unchanged: Vec<_> = view(&s)
                .tracks()
                .iter()
                .filter(|t| {
                    t.start == point(-400_000, 1_000_000)
                        || t.start == point(-400_000, 4_400_000)
                        || t.start == point(7_200_000, 4_400_000)
                        || t.start == point(8_800_000, 2_800_000)
                })
                .cloned()
                .collect();
            let mut req = request(&s);
            let origin = point(4_826_000, 10_414_000);
            req.head = point(5_588_000, 10_414_000);
            req.origin = Some((origin, req.layer));
            req.flipped = turns % 2 == 0;
            req.fixed = vec![FixedCopper::Segment { start: origin, end: req.head, layer: req.layer, width_nm: req.width_nm }];
            let q = query(&s);
            let mut last = None;
            for y in [6_350_000, 5_842_000, 5_334_000, 4_826_000, 4_572_000] {
                req.target = point(11_176_000, y);
                let plan = s.plan_route(&q, &req, DEFAULT_BUDGET, &|| false).unwrap();
                assert_eq!(plan.outcome, Outcome::Reached, "rotation{turns} reverse{reverse} y{y}: {plan:?}");
                assert!(plan.probes <= DEFAULT_BUDGET);
                assert!(unchanged.iter().all(|t| plan.replacements.iter().all(|r| r.track != t.id)), "{plan:?}");
                req.previous = plan.points.clone();
                last = Some(plan);
            }
            commit(&mut s, &req, &last.unwrap());
            for track in unchanged {
                assert_eq!(view(&s).tracks().iter().find(|t| t.id == track.id), Some(&track));
            }
        }
    }
}

/// A chamfered trace yields its obstructed ordinary bends while an external
/// branch remains fixed. Every original record survives the atomic replacement.
#[test]
fn shove_moves_ordinary_bends_and_preserves_chain_contacts() {
    for flipped in [false, true] {
        for reverse in [false, true] {
            let mut s = board();
            let point = |x, y| Point { x_nm: x, y_nm: y };
            let mut shape = vec![
                point(0, 5_800_000),
                point(8_000_000, 5_800_000),
                point(8_254_000, 5_546_000),
                point(12_000_000, 5_546_000),
                point(12_254_000, 5_800_000),
                point(20_000_000, 5_800_000),
            ];
            if reverse {
                shape.reverse();
            }
            let originals = add(&mut s, shape, 250_000);
            let branch = add(&mut s, vec![point(17_000_000, 5_800_000), point(17_000_000, 9_000_000)], 500_000)[0];
            let old_branch = view(&s).tracks().iter().find(|t| t.id == branch).unwrap().clone();
            let req = Request { head: point(8_254_000, 10_000_000), target: point(8_254_000, 4_000_000), flipped, ..request(&s) };
            let q = query(&s);
            let before = encode_documents(s.snapshot().unwrap()).unwrap();
            let plan = s.plan_route(&q, &req, DEFAULT_BUDGET, &|| false).unwrap();
            assert_eq!(plan.outcome, Outcome::Reached, "reverse{reverse} flipped{flipped}: {plan:?}");
            assert!(plan.replacements.len() >= 2);
            assert!(plan.replacements.iter().all(|r| originals.contains(&r.track)));
            assert!(!plan.replacements.iter().flat_map(|r| &r.points).any(|p| *p == point(8_254_000, 5_546_000)), "blocked bend was retained");
            assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap());
            let context = s.route_planning(view(&s).target).unwrap();
            let mut job = s.prepare_route_plan(&context, req.clone(), DEFAULT_BUDGET).unwrap();
            let mut done = false;
            for _ in 0..100_000 {
                if job.step(1) {
                    done = true;
                    break;
                }
            }
            assert!(done);
            assert_eq!(job.take_result().unwrap().unwrap(), plan);
            let canceled = s.plan_route(&q, &req, DEFAULT_BUDGET, &|| true).unwrap();
            assert_eq!(canceled.outcome, Outcome::Canceled);
            assert!(canceled.replacements.is_empty());
            let exhausted = s.plan_route(&q, &req, 1, &|| false).unwrap();
            assert_eq!(exhausted.outcome, Outcome::Incomplete);
            assert!(exhausted.replacements.is_empty());
            commit(&mut s, &req, &plan);
            for id in &originals {
                assert!(view(&s).tracks().iter().any(|t| t.id == *id));
            }
            assert_eq!(view(&s).tracks().iter().find(|t| t.id == branch), Some(&old_branch));
        }
    }
}

/// A mixed-width cascade must move ordinary chamfers in a third trace rather
/// than pinning its bends. Both routing postures and original path orientations
/// publish through the same independently validated atomic command.
#[test]
fn rail_cascade_moves_a_neighboring_chamfered_trace() {
    for reverse in [false, true] {
        for flipped in [false, true] {
            let (mut s, upper, lower) = locked_channel(reverse);
            let point = |x, y| Point { x_nm: x, y_nm: y };
            let mut hook = vec![
                point(-375_000, 1_000_000),
                point(-375_000, 4_400_000),
                point(7_200_000, 4_400_000),
                point(8_800_000, 2_800_000),
                point(14_224_000, 2_800_000),
                point(14_478_000, 3_054_000),
                point(16_000_000, 3_054_000),
            ];
            if reverse {
                hook.reverse();
            }
            let originals = add(&mut s, hook, 250_000);
            let origin = point(4_826_000, 10_414_000);
            let req = Request {
                head: point(5_588_000, 10_414_000),
                target: point(11_176_000, 1_778_000),
                origin: Some((origin, copper_layers(&s)[0])),
                fixed: vec![FixedCopper::Segment {
                    start: origin,
                    end: point(5_588_000, 10_414_000),
                    layer: copper_layers(&s)[0],
                    width_nm: 250_000,
                }],
                flipped,
                ..request(&s)
            };
            let plan = s.plan_route(&query(&s), &req, DEFAULT_BUDGET, &|| false).unwrap();
            assert_eq!(plan.outcome, Outcome::Reached, "reverse{reverse} flipped{flipped}: {plan:?}");
            assert!(plan.replacements.iter().any(|r| r.track == upper));
            assert!(plan.replacements.iter().any(|r| r.track == lower));
            assert!(plan.replacements.iter().filter(|r| originals.contains(&r.track)).count() >= 2);
            assert!(plan.probes <= DEFAULT_BUDGET);
            commit(&mut s, &req, &plan);
            for id in originals {
                assert!(view(&s).tracks().iter().any(|t| t.id == id));
            }
        }
    }
}

/// Invalid free pickups are checked against the original body at both ordinary
/// bends and segment interiors. A later clear pickup remains immediately usable.
#[test]
fn free_pickups_inside_original_clearance_are_refused_before_chain_preparation() {
    let mut s = board();
    let p = |x, y| Point { x_nm: x, y_nm: y };
    add(&mut s, vec![p(4_000_000, -7_620_000), p(4_000_000, -2_540_000), p(10_160_000, -2_540_000)], 500_000);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let q = query(&s);
    for y in [-2_540_000, -5_000_000] {
        let req = Request { head: p(3_500_000, y), target: p(1_270_000, -5_080_000), ..request(&s) };
        let plan = s.plan_route(&q, &req, DEFAULT_BUDGET, &|| false).unwrap();
        assert!(plan.start_blocked);
        assert!(matches!(plan.outcome, Outcome::Blocked { .. }));
        assert_eq!(plan.points, [req.head]);
        assert!(plan.replacements.is_empty());
        assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap());
    }
    let req = Request { head: p(1_270_000, -5_080_000), target: p(2_540_000, -5_080_000), ..request(&s) };
    let plan = s.plan_route(&q, &req, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!(plan.outcome, Outcome::Reached);
    commit(&mut s, &req, &plan);
}

/// Two off-angle centerlines can meet far from every projected endpoint and midpoint.
#[test]
fn shove_keeps_a_proper_crossing_as_a_protected_contact() {
    let mut s = board();
    let rail = add(&mut s, vec![p(0, 0), p(100, 0)], 250_000)[0];
    let crossing = add(&mut s, vec![p(20, -20), p(60, 60)], 250_000)[0];
    let request = Request { head: p(60, 20), target: p(80, 1), ..request(&s) };
    let plan = s.plan_route(&query(&s), &request, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!(plan.outcome, Outcome::Reached, "{plan:?}");
    let path = &plan.replacements.iter().find(|r| r.track == rail).expect("the intersecting rail should move").points;
    assert_ne!(path, &[p(0, 0), p(100, 0)]);
    let junction = p(30, 0);
    assert!(
        path.windows(2).any(|leg| leg[0].y_nm == 0
            && leg[1].y_nm == 0
            && (leg[0].x_nm.min(leg[1].x_nm)..=leg[0].x_nm.max(leg[1].x_nm)).contains(&junction.x_nm)),
        "missing original crossing: {path:?}"
    );
    let original = view(&s).tracks().iter().find(|t| t.id == crossing).unwrap().clone();
    commit(&mut s, &request, &plan);
    assert_eq!(view(&s).tracks().iter().find(|t| t.id == crossing), Some(&original));
}

/// A dense trace outside the active copper layer cannot invalidate a clear route.
#[test]
fn capped_back_trace_does_not_stop_a_clear_front_route() {
    let mut s = board();
    let back = copper_layers(&s)[1];
    let add_back = |s: &mut Session, points: Vec<Point>| {
        s.apply(ADD_TRACKS, &json!({"layer":back,"points":points,"width_nm":200_000,"expected_revision":s.revision()})).unwrap();
    };
    add_back(&mut s, vec![p(0, 0), p(1300, 0)]);
    let mut zigzag = vec![p(0, 30)];
    for i in 0..127 {
        zigzag.extend([p(10 * i + 5, 0), p(10 * i + 10, 30)]);
    }
    add_back(&mut s, zigzag);
    let request = request(&s);
    let plan = s.plan_route(&query(&s), &request, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!(plan.outcome, Outcome::Reached, "{plan:?}");
    assert!(plan.replacements.is_empty());
}

/// A prefix must remain inside the outline with clearance for every segment and via land.
#[test]
fn shove_checks_fixed_segments_and_vias_against_the_outline() {
    let mut s = board();
    crate::board::drc::tests::outline(&mut s);
    let query = query(&s);
    let layer = copper_layers(&s)[0];
    let head = p(20, 50);
    let target = p(40, 50);
    for (piece, valid) in [
        (FixedCopper::Segment { start: p(0, 50), end: head, layer, width_nm: 250_000 }, true),
        (FixedCopper::Segment { start: p(-60, 50), end: head, layer, width_nm: 250_000 }, false),
        (FixedCopper::Via { at: p(-41, 50), diameter_nm: 1_000_000 }, true),
        (FixedCopper::Via { at: p(-45, 50), diameter_nm: 1_000_000 }, false),
        (FixedCopper::Via { at: p(-55, 50), diameter_nm: 1_000_000 }, false),
    ] {
        let request = Request { head, target, origin: Some((p(0, 50), layer)), fixed: vec![piece.clone()], ..request(&s) };
        let plan = s.plan_route(&query, &request, DEFAULT_BUDGET, &|| false).unwrap();
        assert_eq!(plan.outcome == Outcome::Reached, valid, "{piece:?}: {plan:?}");
        assert!(plan.replacements.is_empty());
    }
}

/// A gesture via within clearance of an unlocked neighbor is left to the shove solver, which
/// pushes the neighbor clear, while Walkaround refuses the via and a locked neighbor still
/// blocks it before solving (#1927).
#[test]
fn shove_displaces_a_movable_neighbor_of_a_gesture_via() {
    for (mode, locked, moves) in
        [(Mode::Shove, false, true), (Mode::ShoveVias, false, true), (Mode::Walkaround, false, false), (Mode::Shove, true, false)]
    {
        let mut s = board();
        let id = add(&mut s, vec![p(0, 0), p(100, 0)], 250_000)[0];
        if locked {
            s.apply(SET_COPPER_LOCKED, &json!({"board":view(&s).target.board,"tracks":[id],"locked":true,"expected_revision":s.revision()})).unwrap();
        }
        let [front, back, ..] = copper_layers(&s)[..] else { panic!("two copper layers") };
        // A 0.6 mm via 0.5 mm above the 0.25 mm track leaves a 0.075 mm gap.
        let (start, via) = (p(50, 30), p(50, 5));
        let request = Request {
            head: via,
            target: p(80, 5),
            origin: Some((start, front)),
            layer: back,
            mode,
            fixed: vec![
                FixedCopper::Segment { start, end: via, layer: front, width_nm: 250_000 },
                FixedCopper::Via { at: via, diameter_nm: 600_000 },
            ],
            ..request(&s)
        };
        let plan = s.plan_route(&query(&s), &request, DEFAULT_BUDGET, &|| false).unwrap();
        if moves {
            assert!(!plan.start_blocked, "{mode:?}: {plan:?}");
            assert_eq!(plan.outcome, Outcome::Reached, "{mode:?}: {plan:?}");
            assert!(plan.replacements.iter().any(|replacement| replacement.track == id), "{mode:?}: {plan:?}");
            // The pushed track keeps the rule's clearance from the via.
            let clearance = query(&s).authority().rules().values.clearance_nm as f64;
            let via_copper = Contour::capsule(via, via, 300_000.);
            for replacement in plan.replacements.iter().filter(|replacement| replacement.track == id) {
                for leg in replacement.points.windows(2) {
                    assert!(Contour::capsule(leg[0], leg[1], 125_000.).gap(&via_copper) >= clearance, "{mode:?}: {replacement:?}");
                }
            }
        } else {
            assert!(plan.start_blocked, "{mode:?} locked {locked}: {plan:?}");
            assert_eq!(plan.points, vec![via], "{mode:?}");
        }
    }
}

/// A fixed prefix and the proposed leg share the normal placement vertex limit.
#[test]
fn shove_uses_the_combined_prefix_and_continuation_point_limit() {
    let mut s = board();
    let layer = copper_layers(&s)[0];
    let points: Vec<_> = (0..crate::board::track::MAX_PATH_POINTS).map(|i| p(i as i64, 0)).collect();
    let make_request = |s: &Session, count| Request {
        head: points[count - 1],
        target: p(300, 0),
        origin: Some((points[0], layer)),
        fixed: points[..count].windows(2).map(|p| FixedCopper::Segment { start: p[0], end: p[1], layer, width_nm: 250_000 }).collect(),
        ..request(s)
    };
    let cap = points.len();
    let overflow = make_request(&s, cap);
    let plan = s.plan_route(&query(&s), &overflow, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!(plan.outcome, Outcome::Incomplete, "{plan:?}");
    let fits = make_request(&s, cap - 1);
    let plan = s.plan_route(&query(&s), &fits, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!(plan.outcome, Outcome::Reached, "{plan:?}");
    commit(&mut s, &fits, &plan);
}

/// A wider continuation does not capture contacts the narrower pickup never touched.
#[test]
fn shove_captures_pickup_contacts_at_the_fixed_width() {
    let mut s = board();
    let at = |x_nm, y_nm| Point { x_nm, y_nm };
    add(&mut s, vec![at(-3_000_000, 450_000), at(3_000_000, 450_000)], 250_000);
    let layer = copper_layers(&s)[0];
    let origin = p(0, 0);
    let head = p(0, -20);
    let request = Request {
        head,
        origin: Some((origin, layer)),
        width_nm: 800_000,
        fixed: vec![FixedCopper::Segment { start: origin, end: head, layer, width_nm: 150_000 }],
        ..request(&s)
    };
    let query = query(&s);
    assert!(pickup(&query, &request).unwrap().islands.is_empty());
    assert_eq!(pickup(&query, &Request { fixed: Vec::new(), ..request }).unwrap().islands.len(), 1);
}

#[test]
fn shove_approaches_the_board_edge_and_recovers_when_the_cursor_returns() {
    let mut s = board();
    crate::board::drc::tests::outline(&mut s);
    let head = Point { x_nm: -4_550_000, y_nm: 13_223_000 };
    let target = Point { x_nm: -4_756_000, y_nm: 10_807_000 };
    let edge = Point { x_nm: -4_575_000, y_nm: 10_988_000 };
    let mut request = Request { head, target, ..request(&s) };
    for flipped in [false, true] {
        request.flipped = flipped;
        let plan = s.plan_route(&query(&s), &request, DEFAULT_BUDGET, &|| false).unwrap();
        assert_eq!(plan.outcome, Outcome::Blocked { last_legal: edge }, "{plan:?}");
        assert_eq!(plan.adjusted_target, Some(edge));
        assert_eq!(plan.points.last(), Some(&edge));
        assert!(!plan.start_blocked);
        request.previous = plan.points;
    }
    let recovered = Request { target: Point { x_nm: -4_400_000, y_nm: target.y_nm }, ..request.clone() };
    let plan = s.plan_route(&query(&s), &recovered, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!(plan.outcome, Outcome::Reached);
    assert_eq!(plan.adjusted_target, None);

    let plan = s.plan_route(&query(&s), &request, DEFAULT_BUDGET, &|| false).unwrap();
    s.apply(ADD_TRACKS, &json!({"layer":request.layer,"width_nm":request.width_nm,"points":plan.points,"expected_revision":s.revision()})).unwrap();
}

/// A short overlapping return on an existing trace is an anchored contact. Shove elsewhere
/// on the trace may move the adjacent rail while preserving the original return and its branch.
#[test]
fn a_distant_overlapping_return_does_not_block_a_rail_shove() {
    let mut s = board();
    let point = |x_nm, y_nm| Point { x_nm, y_nm };
    let (rail_end, bend) = (point(-11_430_000, 18_034_000), point(-11_430_000, 10_539_600));
    let overlap_end = point(-7_366_000, 13_208_000);
    let branch = point(-7_366_000, 12_446_000);
    add(
        &mut s,
        vec![rail_end, bend, point(-10_092_398, 9_201_998), point(-7_941_602, 9_201_998), point(-7_366_000, 9_777_600), overlap_end],
        250_000,
    );
    let overlap = add(&mut s, vec![overlap_end, branch], 250_000)[0];
    add(&mut s, vec![branch, point(-3_810_000, 8_890_000)], 250_000);
    for x in [-9_906_000, -8_890_000, -8_128_000] {
        add(&mut s, vec![point(x, 9_652_000), point(x, 20_320_000)], 250_000);
    }
    let rail = view(&s).tracks().iter().find(|t| [t.start, t.end] == [rail_end, bend]).unwrap().id;
    let original_overlap = view(&s).tracks().iter().find(|t| t.id == overlap).unwrap().clone();
    let request = Request { head: point(-12_192_000, 14_224_000), target: point(-11_430_000, 14_224_000), ..request(&s) };
    let plan = s.plan_route(&query(&s), &request, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!(plan.outcome, Outcome::Reached, "{plan:?}");
    assert!(plan.replacements.iter().any(|path| path.track == rail), "{plan:?}");
    commit(&mut s, &request, &plan);
    assert_eq!(view(&s).tracks().iter().find(|t| t.id == overlap), Some(&original_overlap));
}

/// A long trace that crosses its own return has an interior junction. Moving a remote
/// interval must preserve the junction, while the horizontal source is allowed to reach.
#[test]
fn a_self_crossing_trace_can_shove_away_from_its_junction() {
    let mut s = board();
    let ends = [p(-150, 180), p(-150, -250)];
    let rail = vec![p(0, 0), p(-20, 0), p(-160, 140), p(-160, 170), ends[0], ends[1], p(-60, -340)];
    add(&mut s, rail, 250_000);
    let original = view(&s).tracks().iter().find(|t| [t.start, t.end] == ends).unwrap().id;
    let request = Request { head: p(-130, -80), target: p(-180, -100), ..request(&s) };
    let plan = s.plan_route(&query(&s), &request, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!(plan.outcome, Outcome::Reached, "{plan:?}");
    assert!(plan.replacements.iter().any(|path| path.track == original), "{plan:?}");
    commit(&mut s, &request, &plan);
}

/// Once the other elbow reaches a new cursor target, turns needed by earlier
/// targets should not keep accumulating in the unfixed preview.
#[test]
fn shove_tries_both_elbows_before_carrying_previous_turns() {
    let mut session = board();
    let point = |x_nm, y_nm| Point { x_nm, y_nm };
    add(
        &mut session,
        vec![point(4_052_000, 11_938_000), point(8_636_000, 11_938_000), point(9_144_000, 12_446_000), point(12_046_000, 12_446_000)],
        250_000,
    );
    let head = point(4_826_000, 12_700_000);
    let previous =
        vec![head, point(5_501_000, 12_025_000), point(9_520_000, 12_025_000), point(9_630_000, 11_915_000), point(10_000_000, 11_915_000)];
    for (target, previous) in [(point(10_650_000, 11_915_000), previous), (point(8_890_000, 11_557_000), Vec::new())] {
        let request = Request { head, target, previous, flipped: true, ..request(&session) };
        let plan = session.plan_route(&query(&session), &request, DEFAULT_BUDGET, &|| false).unwrap();
        assert_eq!(plan.outcome, Outcome::Reached, "{plan:?}");
        assert!([false, true].into_iter().any(|flipped| plan.points == super::super::posture::elbow(head, target, request.posture, flipped)));
        assert!(!plan.replacements.is_empty());
        commit(&mut session, &request, &plan);
        session.apply("edit.undo", &Value::Null).unwrap();
    }
}

/// A cursor advance can reopen an earlier choice of approach. Retrying the last
/// legal guide retains its turns when both direct elbow senses trap the cascade.
#[test]
fn continuing_a_guide_retries_the_incoming_path() {
    for direction in [-1_i64, 1] {
        let point = |x_nm, y_nm| Point { x_nm: direction * x_nm, y_nm };
        let mut s = board();
        add(&mut s, vec![point(6_604_000, 8_636_000), point(-12_446_000, 8_636_000)], 250_000);
        add(&mut s, vec![point(761_422, 8_185_998), point(9_709_998, 8_185_998)], 250_000);
        add(&mut s, vec![point(-10_092_398, 9_201_998), point(-7_941_602, 9_201_998)], 250_000);
        add(&mut s, vec![point(-7_366_000, 12_446_000), point(-4_064_000, 9_144_000)], 250_000);
        let head = point(10_922_000, 10_668_000);
        let target = point(-8_128_000, 8_128_000);
        let previous = vec![
            head,
            point(10_859_329, 10_730_671),
            point(-953_329, 10_730_671),
            point(-3_810_000, 7_874_000),
            point(-5_080_000, 7_874_000),
            point(-5_588_000, 8_382_000),
        ];
        let request = Request { head, target, previous, ..request(&s) };
        let plan = s.plan_route(&query(&s), &request, DEFAULT_BUDGET, &|| false).unwrap();
        assert_eq!(plan.outcome, Outcome::Reached, "direction {direction}: {plan:?}");
        assert_eq!(plan.points.first(), Some(&head));
        assert_eq!(plan.points.last(), Some(&target));
        assert!(!plan.replacements.is_empty(), "{plan:?}");
        assert!(plan.probes <= DEFAULT_BUDGET);
        commit(&mut s, &request, &plan);
    }
}

/// A cached guide can fold as the cursor moves. Reusing its endpoint must
/// certify the incoming copper against itself before applying any displacement.
#[test]
fn shove_rebuilds_a_guide_that_folds_back_into_its_own_clearance() {
    let mut s = board();
    let head = p(0, 0);
    let target = p(12, 4);
    let previous = vec![head, p(10, 0), p(10, 2), p(2, 2), p(2, 4), target];
    let request = Request { head, target, previous, ..request(&s) };
    let result = s.plan_route(&query(&s), &request, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!(result.outcome, Outcome::Reached, "{result:?}");
    assert_eq!(result.points, super::super::posture::elbow(head, target, request.posture, request.flipped));
    commit(&mut s, &request, &result);
}

/// An incoming extension cannot run back into an earlier fixed leg of the same gesture.
#[test]
fn shove_refuses_to_overlap_an_earlier_fixed_vertex() {
    let s = board();
    let layer = copper_layers(&s)[0];
    let (origin, corner, head) = (p(0, 0), p(50, 0), p(50, 30));
    let fixed = [origin, corner, head].windows(2).map(|leg| FixedCopper::Segment { start: leg[0], end: leg[1], layer, width_nm: 250_000 }).collect();
    let request = Request { head, target: p(20, 0), origin: Some((origin, layer)), fixed, ..request(&s) };
    let plan = s.plan_route(&query(&s), &request, DEFAULT_BUDGET, &|| false).unwrap();
    assert_ne!(plan.outcome, Outcome::Reached, "{plan:?}");
    assert!(plan.replacements.is_empty());
}

/// Reserving all three returns together lets the gesture pass staggered bends
/// where individually certified displacements can trap the next run.
#[test]
fn shove_coordinates_returns_across_staggered_runs() {
    for sign in [-1, 1] {
        let mut session = board();
        let point = |(x, y): (i64, i64)| Point { x_nm: 1_000 * x, y_nm: sign * 1_000 * y };
        let rails: &[&[(i64, i64)]] = &[
            &[(-14_986, 18_034), (-14_986, -24_638)],
            &[(-4_064, -31_242), (-11_176, -24_130), (-11_176, -10_414)],
            &[(3_048, -36_830), (-6_350, -27_432), (-6_350, -18_796), (-7_874, -17_272), (-7_874, -14_224)],
        ];
        let tracks: BTreeSet<_> = rails.iter().flat_map(|rail| add(&mut session, rail.iter().copied().map(point).collect(), 250_000)).collect();
        let head = point((-25_400, -14_986));
        let mut previous =
            [(-25_400, -14_986), (-20_574, -14_986), (-16_764, -18_796), (-7_620, -18_796), (-7_366, -19_050)].into_iter().map(point).collect();
        for x in [-7_112, -5_080, -2_032] {
            let target = point((x, -19_050));
            let request = Request { head, target, previous, ..request(&session) };
            let budget = request.mode.default_probe_budget();
            let context = session.route_planning(view(&session).target).unwrap();
            let mut job = session.prepare_route_plan(&context, request.clone(), budget).unwrap();
            let mut before = 0;
            let mut done = false;
            for _ in 0..100_000 {
                done = job.step(1);
                let after = job.progress().completed;
                assert!((before..=before + 1).contains(&after), "a window rewound or overcharged the shared budget");
                before = after;
                if done {
                    break;
                }
            }
            assert!(done && before <= budget);
            let plan = job.take_result().unwrap().unwrap();
            assert_eq!(plan.points.last(), Some(&target), "{plan:?}");
            assert_eq!(plan.replacements.iter().map(|part| part.track).collect::<BTreeSet<_>>(), tracks);
            commit(&mut session, &request, &plan);
            session.apply("edit.undo", &Value::Null).unwrap();
            previous = plan.points;
        }
    }
}

/// An incoming route can carry a shove across a wide row of unlocked copper.
#[test]
fn shove_displaces_more_than_ninety_six_rails_in_one_edit() {
    let mut s = board();
    let first = add(&mut s, vec![p(-1500, 0), p(1500, 0)], 250_000)[0];
    for rail in 1..112 {
        add(&mut s, vec![p(-1500, rail * 8), p(1500, rail * 8)], 250_000);
    }
    let request = Request { head: p(0, -10), target: p(0, 111 * 8 + 1), ..request(&s) };
    let plan = s.plan_route(&query(&s), &request, request.mode.default_probe_budget(), &|| false).unwrap();
    assert_eq!(plan.outcome, Outcome::Reached, "large cascade stopped after {} probes", plan.probes);
    assert_eq!(plan.replacements.len(), 112);
    let displaced = plan.replacements.iter().find(|path| path.track == first).unwrap();
    assert!(displaced.points.iter().any(|point| point.y_nm > request.target.y_nm));
    assert_eq!(displaced.points.first(), Some(&p(-1500, 0)));
    assert_eq!(displaced.points.last(), Some(&p(1500, 0)));
    commit(&mut s, &request, &plan);
}

/// A through via and its endpoint tracks on both sides move together in one edit.
#[test]
fn a_route_moves_the_via_and_its_attached_segments() {
    let mut s = board();
    let at = p(50, 0);
    let layers = copper_layers(&s);
    s.apply(crate::ADD_VIA, &json!({"at":at,"expected_revision":s.revision()})).unwrap();
    let via = view(&s).vias()[0].id;
    let lone_at = p(35, 0);
    s.apply(crate::ADD_VIA, &json!({"at":lone_at,"expected_revision":s.revision()})).unwrap();
    let lone = view(&s).vias().iter().find(|v| v.at == lone_at).unwrap().id;
    for layer in &layers {
        s.apply(ADD_TRACKS, &json!({"layer":layer,"width_nm":250000,"points":[p(50,-30),at],"expected_revision":s.revision()})).unwrap();
    }
    let mut request = request(&s);
    request.head = p(20, 3);
    request.target = p(80, 3);
    request.mode = Mode::ShoveVias;
    let plan = s.plan_route(&query(&s), &request, MAX_BUDGET, &|| false).unwrap();
    assert_eq!(plan.points, vec![request.head, request.target]);
    assert_eq!(plan.via_moves.len(), 2, "{plan:?}");
    let fixed = Request {
        head: request.target,
        origin: Some((request.head, request.layer)),
        fixed: vec![FixedCopper::Segment { start: request.head, end: request.target, layer: request.layer, width_nm: request.width_nm }],
        ..request.clone()
    };
    let at_vertex = s.plan_route(&query(&s), &fixed, MAX_BUDGET, &|| false).unwrap();
    assert_eq!(at_vertex.outcome, Outcome::Reached, "{at_vertex:?}");
    assert_eq!(at_vertex.points, vec![fixed.head]);
    assert_eq!(at_vertex.via_moves, plan.via_moves);
    assert_eq!(at_vertex.replacements, plan.replacements);
    let moved = plan.via_moves.iter().find(|m| m.via == via).unwrap().at;
    let free = plan.via_moves.iter().find(|m| m.via == lone).unwrap().at;
    assert_eq!(free.x_nm, lone_at.x_nm);
    assert_eq!(free.y_nm, moved.y_nm);
    assert!(moved.y_nm < at.y_nm);
    assert_eq!(moved.x_nm, at.x_nm);
    assert_eq!(plan.replacements.len(), 2);
    commit(&mut s, &request, &plan);
    assert_eq!(view(&s).vias().iter().find(|v| v.id == via).unwrap().at, moved);
    assert_eq!(view(&s).vias().iter().find(|v| v.id == lone).unwrap().at, free);
    for layer in layers {
        assert!(view(&s).tracks().iter().any(|t| t.layer == layer && t.start == p(50, -30) && t.end == moved));
    }
    assert!(!query(&s).exhaustive_pairs().decisions.iter().any(|d| d.clearance_violation || d.conflicting_nets));
}

/// Shove on D stretches a connected neighbor and pushes an unrelated track atomically.
#[test]
fn connected_drag_pushes_a_neighbor() {
    let mut s = board();
    let a = add(&mut s, vec![p(20, 20), p(80, 20)], 250000)[0];
    let b = add(&mut s, vec![p(20, 40), p(20, 20)], 250000)[0];
    let obstacle = add(&mut s, vec![p(0, 0), p(100, 0)], 500000)[0];
    let tracks = json!([{"track":a,"start":p(20,1),"end":p(80,1)},{"track":b,"start":p(20,40),"end":p(20,1)}]);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    s.apply(crate::RESHAPE_TRACKS, &json!({"tracks":tracks,"mode":"shove","expected_revision":s.revision()})).unwrap();
    assert!(view(&s).tracks().iter().any(|t| t.id == a && t.start == p(20, 1) && t.end == p(80, 1)));
    assert!(view(&s).tracks().iter().any(|t| t.id == b && t.end == p(20, 1)));
    assert!(view(&s).tracks().iter().any(|t| t.id == obstacle && t.end != p(100, 0)));
    assert!(!query(&s).exhaustive_pairs().decisions.iter().any(|d| d.clearance_violation || d.conflicting_nets));
    let after = encode_documents(s.snapshot().unwrap()).unwrap();
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);
}

/// A single pointer sample may land beyond a rail with clearance on both
/// ends of the motion. The cursor must retain the rail on the far side of
/// the grabbed trace and may still push it while searching for a landing.
#[test]
fn shove_cursor_keeps_crossed_rails_ahead_of_the_dragged_span() {
    for mode in ["shove", "shove_vias"] {
        check_fast_shove(mode, false, false);
        check_fast_shove(mode, true, false);
        check_fast_shove(mode, false, true);
    }
}

/// Copper can cross during a drag even when the rail centerline stays beyond
/// the four sides of the sweep. Only a replacement with its full width clear can pass.
#[test]
fn sweep_checks_the_full_width_of_fixed_and_replacement_rails() {
    use crate::board::track::Ends;
    use std::task::{Context, Poll, Waker};
    let mut s = board();
    let grabbed = add(&mut s, vec![p(0, 0), p(100, 0)], 250_000)[0];
    let rail = add(&mut s, vec![p(102, 10), p(150, 10)], 250_000)[0];
    let query = query(&s);
    let pickup = pickup(&query, &Request { head: p(50, 0), ..request(&s) }).unwrap();
    let ends = [Ends { track: grabbed, start: p(0, 20), end: p(100, 20), bends: Vec::new() }];
    let dragged = BTreeSet::from([grabbed]);
    let blocker = Some(rail.to_string());
    for (replacements, expected) in [
        (vec![], blocker.clone()),
        (vec![Replacement { track: rail, points: vec![p(102, 12), p(150, 12)] }], blocker),
        (vec![Replacement { track: rail, points: vec![p(103, 12), p(150, 12)] }], None),
    ] {
        let mut probe = std::pin::pin!(sweep::obstruction(&query, view(&s).tracks(), &ends, &dragged, &replacements, &pickup));
        let mut context = Context::from_waker(Waker::noop());
        let result = (0..16).find_map(|_| match probe.as_mut().poll(&mut context) {
            Poll::Pending => None,
            Poll::Ready(result) => Some(result),
        });
        assert_eq!(result.expect("one rail completes within the work bound").unwrap(), expected);
    }
}

/// Opposite offsets produce a zero midpoint, but the last clear nonzero
/// offset is still available as a prepared edit.
#[test]
fn shove_cursor_retries_previous_clear_when_the_midpoint_is_zero() {
    use crate::board::{movement::TrackDrag, track::preparation::ShoveCursor};
    let mut s = board();
    let grabbed = add(&mut s, vec![p(25, 0), p(75, 0)], 250_000)[0];
    let rail = add(&mut s, vec![p(0, 10), p(100, 10)], 250_000)[0];
    s.apply(SET_COPPER_LOCKED, &json!({"board":view(&s).target.board,"tracks":[rail],"locked":true,"expected_revision":s.revision()})).unwrap();
    let geometry = Arc::new(TrackDrag::capture(view(&s), &BTreeSet::from([grabbed]), grabbed).unwrap());
    let previous_clear = (0, -2_000_000);
    let cursor = ShoveCursor { geometry, pickup: p(50, 0), target: (0, 2_000_000), slide: true, previous_clear, pixel_nm: 10_000 };
    let context = s.copper_preparation(view(&s).target).unwrap();
    let params = json!({"tracks":[{"track":grabbed,"start":p(25,20),"end":p(75,20)}],"mode":"shove","expected_revision":s.revision()});
    let mut job = s.prepare_shove_cursor_with(&context, &params, cursor).unwrap();
    while !job.step(64) {}
    let prepared = job.take_result().unwrap().unwrap();
    assert_eq!(prepared.shove_landing().unwrap().offset, previous_clear);
    assert!(prepared.drag_replacements().is_empty());
    s.commit_copper_edit(prepared).unwrap();
    assert!(view(&s).tracks().iter().any(|track| track.id == grabbed && [track.start, track.end] == [p(25, -20), p(75, -20)]));
}

/// A midpoint along a via-anchored track leaves its geometry unchanged, so a
/// blocked shove still needs to try the previous clear offset.
#[test]
fn shove_cursor_retries_previous_clear_when_the_midpoint_is_tangential() {
    use crate::board::{
        movement::TrackDrag,
        track::{Ends, preparation::ShoveCursor},
    };

    let mut s = board();
    let anchors = [p(0, 0), p(0, 100)];
    let grabbed = add(&mut s, anchors.to_vec(), 250_000)[0];
    for at in anchors {
        via_with_followers(&mut s, at, &[]);
    }
    let rail_points = [Point { x_nm: -650_000, y_nm: 2_500_000 }, Point { x_nm: -650_000, y_nm: 7_500_000 }];
    let rail = add(&mut s, rail_points.to_vec(), 250_000)[0];
    s.apply(SET_COPPER_LOCKED, &json!({"board":view(&s).target.board,"tracks":[rail],"locked":true,"expected_revision":s.revision()})).unwrap();

    let geometry = Arc::new(TrackDrag::capture(view(&s), &BTreeSet::from([grabbed]), grabbed).unwrap());
    let pickup = p(0, 50);
    let target = (-1_270_000, 300_000);
    let previous_clear = (1_270_000, 300_000);
    assert!(geometry.paths_at((0, 300_000), true, pickup).unwrap().is_empty());
    let blocked = geometry.paths_at(target, true, pickup).unwrap();
    let [path] = blocked.as_slice() else { panic!("expected one path for the blocked offset") };
    let row =
        Ends { track: grabbed, start: path.points[0], end: *path.points.last().unwrap(), bends: path.points[1..path.points.len() - 1].to_vec() };
    let params = json!({"tracks":[row],"mode":"shove","expected_revision":s.revision()});
    let context = s.copper_preparation(view(&s).target).unwrap();
    let cursor = ShoveCursor { geometry, pickup, target, slide: true, previous_clear, pixel_nm: 10_000 };
    let mut job = s.prepare_shove_cursor_with(&context, &params, cursor).unwrap();
    while !job.step(64) {}
    let prepared = job.take_result().unwrap().unwrap();
    let landing = prepared.shove_landing().unwrap();
    assert_eq!(landing.offset, previous_clear);
    assert!(prepared.drag_clearance_collisions().contains(&rail.to_string()));
    s.commit_copper_edit(prepared).unwrap();

    let board = view(&s);
    let copper = board.copper().unwrap();
    assert!(board.vias().iter().all(|via| copper.vias[&via.id] == copper.tracks[&grabbed]));
    assert!(board.tracks().iter().any(|track| track.start.x_nm == previous_clear.0 && track.end.x_nm == previous_clear.0));
}

/// Compare the same fast move against an unlocked, locked and other-layer
/// rail. A recent clear hover does not replace the gesture's source copper.
fn check_fast_shove(mode: &str, locked: bool, other_layer: bool) {
    use crate::board::{
        movement::TrackDrag,
        track::{Ends, preparation::ShoveCursor},
    };
    let mut s = board();
    let grabbed = add(&mut s, vec![p(25, 20), p(75, 20)], 250_000)[0];
    let rail = [p(0, 10), p(10, 0), p(90, 0), p(100, 10)];
    let layers = copper_layers(&s);
    s.apply(ADD_TRACKS, &json!({"layer":layers[usize::from(other_layer)],"width_nm":250_000,"points":rail,"expected_revision":s.revision()}))
        .unwrap();
    let source_rail = view(&s).tracks().iter().find(|track| track.start == rail[1] && track.end == rail[2]).unwrap().id;
    if locked {
        s.apply(SET_COPPER_LOCKED, &json!({"board":view(&s).target.board,"tracks":[source_rail],"locked":true,"expected_revision":s.revision()}))
            .unwrap();
    }
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let geometry = Arc::new(TrackDrag::capture(view(&s), &BTreeSet::from([grabbed]), grabbed).unwrap());
    let target = (0, -4_000_000);
    let pickup = p(50, 20);
    let paths = geometry.paths_at(target, true, pickup).unwrap();
    let rows: Vec<_> = paths.iter().map(|path| Ends { track: path.track, start: path.points[0], end: path.points[1], bends: Vec::new() }).collect();
    let context = s.copper_preparation(view(&s).target).unwrap();
    let revision = s.revision();
    let mut previous_clear = (0, -1_000_000);
    if !locked && !other_layer {
        let preceding = ShoveCursor { geometry: geometry.clone(), pickup, target: (0, -1_800_000), slide: true, previous_clear, pixel_nm: 10_000 };
        let preview = json!({"tracks":[{"track":grabbed,"start":p(25,2),"end":p(75,2)}],"mode":mode,"expected_revision":revision});
        let mut job = s.prepare_shove_cursor_with(&context, &preview, preceding).unwrap();
        while !job.step(64) {}
        let prepared = job.take_result().unwrap().unwrap();
        assert!(prepared.shove_landing().is_none());
        assert!(prepared.drag_replacements().iter().any(|path| path.track == source_rail));
        previous_clear = (0, -1_800_000);
    }
    let cursor = ShoveCursor { geometry, pickup, target, slide: true, previous_clear, pixel_nm: 10_000 };
    let params = json!({"tracks":rows,"mode":mode,"expected_revision":revision});
    let mut exact = s.prepare_copper_edit_with(&context, crate::RESHAPE_TRACKS, &params).unwrap();
    while !exact.step(64) {}
    assert!(exact.take_result().unwrap().unwrap().drag_replacements().is_empty());
    let mut job = s.prepare_shove_cursor_with(&context, &params, cursor).unwrap();
    while !job.step(64) {}
    let prepared = job.take_result().unwrap().unwrap();
    if other_layer {
        assert!(prepared.shove_landing().is_none());
        assert!(prepared.drag_replacements().is_empty());
    } else {
        let landing = prepared.shove_landing().expect("crossing a same-layer rail cannot keep the unreachable landing");
        assert!(landing.offset.1 > target.1);
        assert_eq!(prepared.drag_replacements().iter().any(|path| path.track == source_rail), !locked);
    }
    s.commit_copper_edit(prepared).unwrap();
    assert_eq!(s.revision(), revision + 1);
    let saved = view(&s);
    let placed = saved.tracks().iter().find(|track| track.id == grabbed).unwrap();
    let placed_rail = saved.tracks().iter().find(|track| track.id == source_rail).unwrap();
    if other_layer {
        assert_eq!(placed.start, p(25, -20));
        assert_eq!([placed_rail.start, placed_rail.end], [rail[1], rail[2]]);
    } else {
        assert!(placed.start.y_nm > placed_rail.start.y_nm);
    }
    assert!(!query(&s).exhaustive_pairs().decisions.iter().any(|d| d.clearance_violation || d.conflicting_nets));
    let after = encode_documents(s.snapshot().unwrap()).unwrap();
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);
}

/// A drag away from an existing tight gap can keep its requested offset.
#[test]
fn shove_cursor_can_drag_away_from_existing_clearance() {
    use crate::board::{movement::TrackDrag, track::preparation::ShoveCursor};
    let mut s = board();
    let grabbed = add(&mut s, vec![p(25, 4), p(75, 4)], 250_000)[0];
    add(&mut s, vec![p(0, 0), p(100, 0)], 250_000);
    assert!(query(&s).exhaustive_pairs().decisions.iter().any(|d| d.clearance_violation));
    let geometry = Arc::new(TrackDrag::capture(view(&s), &BTreeSet::from([grabbed]), grabbed).unwrap());
    let cursor = ShoveCursor { geometry, pickup: p(50, 4), slide: true, target: (0, 300_000), previous_clear: (0, 0), pixel_nm: 10_000 };
    let context = s.copper_preparation(view(&s).target).unwrap();
    let params = json!({"tracks":[{"track":grabbed,"start":p(25,7),"end":p(75,7)}],"mode":"shove","expected_revision":s.revision()});
    let mut job = s.prepare_shove_cursor_with(&context, &params, cursor).unwrap();
    while !job.step(64) {}
    let prepared = job.take_result().unwrap().unwrap();
    assert!(prepared.shove_landing().is_none());
    assert!(prepared.drag_replacements().is_empty());
    s.commit_copper_edit(prepared).unwrap();
    assert!(!query(&s).exhaustive_pairs().decisions.iter().any(|d| d.clearance_violation || d.conflicting_nets));
}

/// A parallel run can slide into the available clearance when a percentage of
/// pointer travel would overshoot it. The exact solution keeps both returns attached.
#[test]
fn connected_drag_shoves_a_parallel_run_to_its_clearance_boundary() {
    tight_parallel_drag(false, 340_000, -560_000, 110_000);
    tight_parallel_drag(true, 240_416, -395_982, 77_783);
}

/// Exercise the same corridor on axis and 45-degree lines. In the rotated
/// corridor the exact distance falls between lattice points and needs outward rounding.
fn tight_parallel_drag(diagonal: bool, dropped_y: i64, rail_y: i64, displacement: i64) {
    let mut s = board();
    let point = |x_nm, y_nm| if diagonal { Point { x_nm: x_nm - y_nm, y_nm: x_nm + y_nm } } else { Point { x_nm, y_nm } };
    let outline = view(&s).layers().into_iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id;
    s.apply(
        crate::ADD_DRAWING,
        &json!({"layer":outline,"closed":true,"points":[point(-2_000_000,-1_300_000),point(12_000_000,-1_300_000),
            point(12_000_000,3_000_000),point(-2_000_000,3_000_000)],"expected_revision":s.revision()}),
    )
    .unwrap();
    let picked = [point(1_000_000, 1_590_000), point(2_000_000, 590_000), point(8_000_000, 590_000), point(9_000_000, 1_590_000)];
    let neighbor = [point(-1_000_000, 1_000_000), point(0, 0), point(10_000_000, 0), point(11_000_000, 1_000_000)];
    add(&mut s, picked.to_vec(), 250_000);
    add(&mut s, neighbor.to_vec(), 250_000);
    let rail = add(&mut s, vec![point(-1_300_000, rail_y), point(11_300_000, rail_y)], 250_000)[0];
    s.apply(SET_COPPER_LOCKED, &json!({"board":view(&s).target.board,"tracks":[rail],"locked":true,"expected_revision":s.revision()})).unwrap();
    let original_rail = view(&s).tracks().iter().find(|track| track.id == rail).unwrap().clone();
    let id = |a, b| view(&s).tracks().iter().find(|track| track.start == a && track.end == b).unwrap().id;
    let neighbor_middle = id(neighbor[1], neighbor[2]);
    let slide = 590_000 - dropped_y;
    let dropped = [picked[0], point(2_000_000 + slide, dropped_y), point(8_000_000 - slide, dropped_y), picked[3]];
    let rows: Vec<_> = [1, 0, 2].into_iter().map(|i| json!({"track":id(picked[i],picked[i+1]),"start":dropped[i],"end":dropped[i+1]})).collect();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    s.apply(crate::RESHAPE_TRACKS, &json!({"tracks":rows,"mode":"shove","expected_revision":revision})).unwrap();
    let shifted = [neighbor[0], point(displacement, -displacement), point(10_000_000 - displacement, -displacement), neighbor[3]];
    assert_eq!(s.revision(), revision + 1);
    let saved = view(&s);
    assert!(saved.tracks().contains(&original_rail));
    assert!(saved.tracks().iter().any(|track| track.id == neighbor_middle && [track.start, track.end] == [shifted[1], shifted[2]]));
    assert!(shifted.windows(2).all(|leg| saved.tracks().iter().any(|track| [track.start, track.end] == [leg[0], leg[1]])));
    assert!(!query(&s).exhaustive_pairs().decisions.iter().any(|d| d.clearance_violation || d.conflicting_nets));
    let after = encode_documents(s.snapshot().unwrap()).unwrap();
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);
}

/// Shove bends the grabbed stroke around a fixed via and then displaces the
/// unlocked track in its new path. The via and locked track stay fixed.
#[test]
fn shove_drag_detours_a_fixed_via_before_pushing_a_movable_neighbor() {
    let mut s = board();
    let dragged = add(&mut s, vec![p(0, -20), p(100, -20)], 250_000)[0];
    let locked = add(&mut s, vec![p(25, -10), p(75, -10)], 250_000)[0];
    let rail = add(&mut s, vec![p(0, 9), p(100, 9)], 250_000)[0];
    let at = p(50, 0);
    s.apply(crate::ADD_VIA, &json!({"at":at,"expected_revision":s.revision()})).unwrap();
    let via = view(&s).vias()[0].id;
    s.apply(SET_COPPER_LOCKED, &json!({"board":view(&s).target.board,"tracks":[locked],"vias":[via],"locked":true,"expected_revision":s.revision()}))
        .unwrap();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let tracks = json!([{"track":dragged,"start":p(0,0),"end":p(100,0)}]);
    let strict = json!({"tracks":tracks,"mode":"highlight","expected_revision":s.revision()});
    assert!(s.apply(crate::RESHAPE_TRACKS, &strict).is_err());
    for mode in ["shove", "shove_vias"] {
        let shove = json!({"tracks":tracks,"mode":mode,"expected_revision":s.revision()});
        let mut job = s.prepare_copper_edit(crate::RESHAPE_TRACKS, &shove).unwrap();
        while !job.step(64) {}
        let prepared = job.take_result().unwrap_or_else(|error| panic!("{mode}: {error}")).unwrap();
        let drawn = prepared.drag_replacements();
        assert!(drawn.iter().any(|path| path.track == dragged && path.points.len() > 2));
        assert!(drawn.iter().any(|path| path.track == rail && path.points.len() > 2));
        assert!(!drawn.iter().any(|path| path.track == locked));
        assert!(prepared.drag_vias().is_empty());
        s.commit_copper_edit(prepared).unwrap();
        assert_eq!(view(&s).vias()[0].at, at);
        assert!(!query(&s).exhaustive_pairs().decisions.iter().any(|decision| decision.clearance_violation || decision.conflicting_nets));
        s.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }
}

/// A diagonal drag can move nearby bends of a routed neighbor while retaining its remote return.
#[test]
fn connected_diagonal_drag_preserves_the_neighbors_remote_return() {
    let mut s = board();
    let point = |x_nm, y_nm| Point { x_nm, y_nm };
    let source = [
        point(109_591_197, 81_731_595),
        point(110_250_000, 81_072_792),
        point(110_250_000, 80_712_394),
        point(111_812_394, 79_150_000),
        point(114_410_000, 79_150_000),
        point(116_135_000, 77_425_000),
    ];
    let neighbor = [
        point(109_198_538, 83_278_519),
        point(109_199_073, 83_277_984),
        point(109_199_073, 83_087_330),
        point(109_108_234, 82_748_315),
        point(109_108_234, 81_217_764),
        point(111_625_998, 78_700_000),
        point(113_590_000, 78_700_000),
        point(114_865_000, 77_425_000),
    ];
    add(&mut s, source.to_vec(), 250_000);
    add(&mut s, neighbor.to_vec(), 250_000);
    let track = |a, b| view(&s).tracks().iter().find(|t| t.start == a && t.end == b).unwrap().clone();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let remote = track(neighbor[1], neighbor[2]);
    let hit = track(neighbor[4], neighbor[5]);
    let shift = |p: Point| point(p.x_nm - 127_000, p.y_nm - 127_000);
    let primary = track(source[2], source[3]);
    let tracks = json!([
        {"track": primary.id, "start": shift(source[2]), "end": shift(source[3])},
        {"track": track(source[1], source[2]).id, "start": source[1], "end": shift(source[2])},
        {"track": track(source[3], source[4]).id, "start": shift(source[3]), "end": source[4]},
    ]);
    s.apply(crate::RESHAPE_TRACKS, &json!({"tracks":tracks,"mode":"shove","expected_revision":s.revision()})).unwrap();
    let saved = view(&s);
    assert!(saved.tracks().iter().any(|t| t.id == primary.id && t.start == shift(primary.start) && t.end == shift(primary.end)));
    assert!(saved.tracks().iter().any(|t| t.id == remote.id && t.start == remote.start && t.end == remote.end));
    assert!(saved.tracks().iter().any(|t| t.id == hit.id && (t.start != hit.start || t.end != hit.end)));
    assert!(!query(&s).exhaustive_pairs().decisions.iter().any(|d| d.clearance_violation || d.conflicting_nets));
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// A short connected return leaves overlapping rounded ends at separate fixed stations.
/// Repeated drags retain that contact without moving the far leg.
#[test]
fn connected_drag_preserves_overlapping_stationary_return_caps() {
    let mut s = board();
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let points = [p(0, 0), p(371_272, 0), p(868_631, 497_359), p(868_631, 2_095_981), p(1_006_646, 2_233_996), p(1_732_896, 2_233_996)];
    add(&mut s, points.to_vec(), 250_000);
    let tracks: Vec<_> = points.windows(2).map(|leg| view(&s).tracks().iter().find(|t| t.start == leg[0] && t.end == leg[1]).unwrap().id).collect();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();

    for (mode, clearance, overlap) in [("highlight", false, false), ("highlight", true, false), ("highlight", false, true), ("shove", false, false)] {
        for offset in [50_000, 75_000] {
            let start = p(points[1].x_nm - offset, points[1].y_nm);
            let end = p(points[2].x_nm, points[2].y_nm + offset);
            let params = json!({
                "tracks":[
                    {"track":tracks[1],"start":start,"end":end},
                    {"track":tracks[0],"start":points[0],"end":start},
                    {"track":tracks[2],"start":end,"end":points[3]},
                ],
                "mode":mode,
                "allow_clearance_violations":clearance,
                "allow_copper_collisions":overlap,
                "expected_revision":s.revision(),
            });
            s.apply(crate::RESHAPE_TRACKS, &params).unwrap();
            let board = view(&s);
            assert!(board.tracks().iter().any(|t| t.id == tracks[1] && t.start == start && t.end == end));
            assert!(board.tracks().iter().any(|t| t.id == tracks[4] && t.start == points[4] && t.end == points[5]));
        }
        s.apply("edit.undo", &Value::Null).unwrap();
        s.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }
}

/// A direct collision is visible to highlight mode. Walkaround moves the proposed track
/// around the fixed via and its followers, keeping the reshaped branch attached.
#[test]
fn fixed_drag_modes_keep_the_via_and_its_followers_fixed() {
    let mut s = board();
    let a = add(&mut s, vec![p(20, 20), p(80, 20)], 250_000)[0];
    let b = add(&mut s, vec![p(20, 40), p(20, 20)], 300_000)[0];
    let via = p(50, 0);
    s.apply(crate::ADD_VIA, &json!({"at":via,"expected_revision":s.revision()})).unwrap();
    let layers = copper_layers(&s);
    for layer in layers {
        s.apply(ADD_TRACKS, &json!({"layer":layer,"width_nm":250_000,"points":[p(50,-28),via],"expected_revision":s.revision()})).unwrap();
    }
    let fixed: Vec<_> = view(&s).tracks().iter().filter(|track| track.id != a && track.id != b).cloned().collect();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let params = |mode| {
        json!({"tracks":[{"track":a,"start":p(20,0),"end":p(80,0)},{"track":b,"start":p(20,40),"end":p(20,0)}],
               "mode":mode,"expected_revision":revision})
    };
    let error = s.apply(crate::RESHAPE_TRACKS, &params("highlight")).unwrap_err().to_string();
    assert!(error.contains("clearance"), "{error}");
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);

    s.apply(crate::RESHAPE_TRACKS, &params("walkaround")).unwrap();
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(view(&s).vias()[0].at, via);
    assert!(fixed.iter().all(|original| view(&s).tracks().contains(original)));
    assert!(view(&s).tracks().iter().any(|track| track.id == b && track.end == p(20, 0)));
    assert!(view(&s).tracks().len() > fixed.len() + 2);
    assert!(!query(&s).exhaustive_pairs().decisions.iter().any(|hit| hit.clearance_violation || hit.conflicting_nets));
    let after = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&after).unwrap()).unwrap(), after);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);
}

/// Highlight plans expose a blocked preferred path while walkaround detours and can be placed.
#[test]
fn highlight_route_keeps_the_preferred_path_on_collision() {
    let mut s = board();
    let via = p(50, 0);
    s.apply(crate::ADD_VIA, &json!({"at":via,"expected_revision":s.revision()})).unwrap();
    let request = Request { head: p(20, 0), target: p(80, 0), mode: Mode::Highlight, ..request(&s) };
    let snapshot = query(&s);
    let plan = s.plan_route(&snapshot, &request, DEFAULT_BUDGET, &|| false).unwrap();
    assert!(matches!(plan.outcome, Outcome::Blocked { .. }));
    assert_eq!(plan.points, [request.head, request.target]);
    assert!(plan.blocker.is_some() && plan.adjusted_target.is_none() && plan.replacements.is_empty() && plan.via_moves.is_empty());
    let route = s.plan_route(&snapshot, &Request { mode: Mode::Walkaround, ..request }, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!(route.outcome, Outcome::Reached);
    assert!(route.points.len() > 2);
}

/// The mouse-drag fixture can walk around the rail while retaining its perpendicular follower.
#[test]
fn walkaround_drag_clears_a_parallel_rail() {
    let mut s = board();
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let start = p(2_540_000, -5_080_000);
    let fixed = p(2_540_000, -2_540_000);
    let a = add(&mut s, vec![start, p(7_620_000, -5_080_000)], 250_000)[0];
    let b = add(&mut s, vec![fixed, start], 250_000)[0];
    add(&mut s, vec![p(4_200_000, -7_720_000), p(6_300_000, -7_720_000)], 250_000);
    let joint = p(2_540_000, -7_620_000);
    s.apply(
        crate::RESHAPE_TRACKS,
        &json!({"tracks":[{"track":a,"start":joint,"end":p(7_620_000,-7_620_000)},{"track":b,"start":fixed,"end":joint}],
               "mode":"walkaround","expected_revision":s.revision()}),
    )
    .unwrap();
}

/// A manual compound commit cannot omit or move a locked follower, including one on inner copper.
#[test]
fn a_locked_inner_layer_endpoint_pins_its_via() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":4,"expected_revision":s.revision()})).unwrap();
    let inner = view(&s)
        .layers()
        .into_iter()
        .find(|l| l.purpose == crate::board::setup::LayerPurpose::Copper && !copper_layers(&s).contains(&l.id))
        .unwrap()
        .id;
    let at = p(50, 0);
    s.apply(crate::ADD_VIA, &json!({"at":at,"expected_revision":s.revision()})).unwrap();
    let via = view(&s).vias()[0].id;
    s.apply(ADD_TRACKS, &json!({"layer":inner,"points":[p(50,-30),at],"expected_revision":s.revision()})).unwrap();
    let follower = view(&s).tracks()[0].id;
    let mut request = request(&s);
    request.head = p(20, 3);
    request.target = p(80, 3);
    request.mode = Mode::ShoveVias;
    let plan = s.plan_route(&query(&s), &request, MAX_BUDGET, &|| false).unwrap();
    assert_eq!(plan.via_moves.len(), 1);
    let params = |s: &Session| json!({"layer":request.layer,"points":plan.points,"via_moves":plan.via_moves,"replacements":plan.replacements,"expected_revision":s.revision()});
    let mut incomplete = params(&s);
    incomplete["replacements"] = json!([]);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(s.apply(ADD_TRACKS, &incomplete).is_err());
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    let original = params(&s);
    s.apply(SET_COPPER_LOCKED, &json!({"board":view(&s).target.board,"tracks":[follower],"locked":true,"expected_revision":s.revision()})).unwrap();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    assert!(s.apply(ADD_TRACKS, &original).is_err());
    assert!(s.apply(ADD_TRACKS, &params(&s)).is_err());
    assert!(s.plan_route(&query(&s), &request, MAX_BUDGET, &|| false).unwrap().via_moves.is_empty());
    assert_eq!(view(&s).vias().iter().find(|v| v.id == via).unwrap().at, at);
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// Shove-drag must preserve the original contact even when another path would keep the island connected.
#[test]
fn a_drag_cannot_pull_off_its_locked_neighbor() {
    let mut s = board();
    let moved = add(&mut s, vec![p(0, 0), p(40, 0)], 250000)[0];
    let locked = add(&mut s, vec![p(40, 0), p(80, 0)], 250000)[0];
    add(&mut s, vec![p(0, 0), p(0, -20), p(80, -20), p(80, 0)], 250000);
    s.apply(SET_COPPER_LOCKED, &json!({"board":view(&s).target.board,"tracks":[locked],"locked":true,"expected_revision":s.revision()})).unwrap();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let params = json!({"tracks":[{"track":moved,"start":p(0,0),"end":p(40,10)}],"mode":"shove","expected_revision":revision});
    let mut abandoned = s.prepare_copper_edit(crate::RESHAPE_TRACKS, &params).unwrap();
    assert!(!abandoned.step(1));
    drop(abandoned);
    let error = s.apply(crate::RESHAPE_TRACKS, &params).unwrap_err().to_string();
    assert!(error.contains("lose a protected copper contact"), "{error}");
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// A via follower may pivot while its unchanged endpoint stays inside an oval land, off the pad axis.
#[test]
fn via_shove_keeps_an_off_axis_oval_pad_contact() {
    use crate::board::{definition::PadShape, drc::contour_tests::fixture};

    let mut s = fixture(PadShape::Oval, 2_000_000, 1_000_000, p(100, 0), 200_000);
    let at = p(0, -50);
    let pad_end = Point { x_nm: 0, y_nm: -250_000 };
    s.apply(crate::ADD_VIA, &json!({"at":at,"expected_revision":s.revision()})).unwrap();
    let track = add(&mut s, vec![pad_end, at], 250_000)[0];
    let request = Request { head: p(-30, -47), target: p(30, -47), mode: Mode::ShoveVias, ..request(&s) };
    let snapshot = query(&s);
    let oval = snapshot.objects().iter().find(|item| item.at == p(0, 0)).unwrap();
    assert!(oval.contour.track_centerline().is_some(), "the oval must have a capsule core");
    let plan = s.plan_route(&snapshot, &request, MAX_BUDGET, &|| false).unwrap();
    assert_eq!(plan.via_moves.len(), 1, "{plan:?}");
    assert_eq!(plan.replacements, vec![Replacement { track, points: vec![pad_end, plan.via_moves[0].at] }]);
    commit(&mut s, &request, &plan);
}

/// A pad/via drag keeps both contacts and the source identity on the offset
/// span. A protected endpoint cannot be moved by supplying substitute bends.
#[test]
fn drag_offsets_middle_between_a_pad_and_via() {
    use crate::board::{definition::PadShape, drc::contour_tests::fixture, movement::TrackDrag};

    let mut s = fixture(PadShape::Oval, 2_000_000, 1_000_000, p(100, 0), 200_000);
    let pad = Point { x_nm: 0, y_nm: -250_000 };
    let via = p(0, -50);
    s.apply(crate::ADD_VIA, &json!({"at":via,"expected_revision":s.revision()})).unwrap();
    let track = add(&mut s, vec![pad, via], 250_000)[0];
    let pickup = p(0, -4);
    let drag = TrackDrag::capture(view(&s), &BTreeSet::from([track]), track).unwrap();
    assert!(drag.paths_at((0, 120_000), true, pickup).unwrap().is_empty());
    let paths = drag.paths_at((400_000, 0), true, pickup).unwrap();
    let path = &paths[0].points;
    assert_eq!(path.first(), Some(&pad));
    assert_eq!(path.last(), Some(&via));
    assert!(path.windows(2).all(|leg| Posture::Diagonal.allows(leg[0], leg[1])));
    let center = path.windows(2).find(|leg| leg[0].x_nm == 400_000 && leg[1].x_nm == 400_000).unwrap();
    assert!((center[1].y_nm..=center[0].y_nm).contains(&pickup.y_nm));
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let rev = s.revision();
    let row = json!({"track":track,"start":pad,"end":via,"bends":path[1..path.len()-1]});
    let mut edit = json!({"mode":"highlight","tracks":[row],"expected_revision":rev});

    let mut detached = edit.clone();
    detached["tracks"][0]["end"] = json!(p(0, -51));
    assert!(s.apply(crate::RESHAPE_TRACKS, &detached).is_err());
    assert_eq!(s.revision(), rev);
    for mode in ["highlight", "shove", "walkaround", "shove_vias"] {
        edit["mode"] = json!(mode);
        edit["expected_revision"] = json!(s.revision());
        assert!(s.apply(crate::RESHAPE_TRACKS, &edit).map_err(|e| panic!("{mode}: {e:?}")).is_ok());
        let tracks = view(&s).tracks();
        assert_eq!(tracks.len(), path.len() - 1);
        assert!(tracks.iter().any(|t| t.id == track && [t.start, t.end] == center));
        assert_eq!(view(&s).vias()[0].at, via);
        assert!(!query(&s).exhaustive_pairs().decisions.iter().any(|d| d.clearance_violation || d.conflicting_nets));
        s.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }
}

/// The two axis-aligned returns of an anchored 45-degree track can meet at a single corner.
#[test]
fn anchored_diagonal_drag_can_form_an_orthogonal_elbow() {
    use crate::board::{definition::PadShape, drc::contour_tests::fixture, movement::TrackDrag};

    let mut s = fixture(PadShape::Oval, 2_000_000, 1_000_000, p(100, 0), 200_000);
    let pad = Point { x_nm: 0, y_nm: -250_000 };
    let via = Point { x_nm: 3_000_000, y_nm: -3_250_000 };
    s.apply(crate::ADD_VIA, &json!({"at":via,"expected_revision":s.revision()})).unwrap();
    let track = add(&mut s, vec![pad, via], 250_000)[0];
    let drag = TrackDrag::capture(view(&s), &BTreeSet::from([track]), track).unwrap();
    let corner = Point { x_nm: via.x_nm, y_nm: pad.y_nm };
    let path = drag.paths_at((1_500_000, 1_500_000), false, p(8, -10)).unwrap();
    assert_eq!(path[0].points, [pad, corner, via]);
    let farther = drag.paths_at((1_500_001, 1_500_001), false, p(8, -10)).unwrap();
    let beyond = &farther[0].points[1..farther[0].points.len() - 1];
    assert!(beyond.len() > 1);
    assert!(beyond.iter().all(|point| point.x_nm.abs_diff(corner.x_nm) <= 2 && point.y_nm.abs_diff(corner.y_nm) <= 2));
    s.apply(
        crate::RESHAPE_TRACKS,
        &json!({"mode":"highlight","tracks":[{"track":track,"start":pad,"end":via,"bends":[corner]}],
            "expected_revision":s.revision()}),
    )
    .unwrap();
    let tracks = view(&s).tracks();
    assert_eq!(tracks.len(), 2);
    assert!(tracks.iter().any(|t| t.start == pad && t.end == corner));
    assert!(tracks.iter().any(|t| t.start == corner && t.end == via));
    s.apply("edit.undo", &Value::Null).unwrap();
    s.apply(
        crate::RESHAPE_TRACKS,
        &json!({"mode":"highlight","tracks":[{"track":track,"start":pad,"end":via,"bends":beyond}],
            "expected_revision":s.revision()}),
    )
    .unwrap();
}

/// A straight D-drag keeps its original angle even when neither routing elbow would hit the via.
#[test]
fn diagonal_drag_moves_a_via_on_the_actual_segment() {
    let mut s = board();
    let track = add(&mut s, vec![p(10, 40), p(90, 80)], 250_000)[0];
    let at = p(50, 20);
    s.apply(crate::ADD_VIA, &json!({"at":at,"expected_revision":s.revision()})).unwrap();
    let tracks = json!([{"track":track,"start":p(10,0),"end":p(90,40)}]);
    s.apply(crate::RESHAPE_TRACKS, &json!({"tracks":tracks,"mode":"shove_vias","expected_revision":s.revision()})).unwrap();
    let board = view(&s);
    assert_ne!(board.vias()[0].at, at);
    assert_eq!([board.tracks()[0].start, board.tracks()[0].end], [p(10, 0), p(90, 40)]);
    assert!(!query(&s).exhaustive_pairs().decisions.iter().any(|d| d.clearance_violation || d.conflicting_nets));
}

/// A via outside the conservative search region cannot exhaust the track solver's last probe.
#[test]
fn a_distant_via_leaves_the_track_shove_probe_budget_intact() {
    let mut s = board();
    s.apply(crate::ADD_VIA, &json!({"at":p(400, 400),"expected_revision":s.revision()})).unwrap();
    add(&mut s, vec![p(0, 0), p(100, 0)], 500_000);
    let request = request(&s);
    let snapshot = query(&s);
    let budget = s.plan_route(&snapshot, &request, MAX_BUDGET, &|| false).unwrap().probes;
    let track_only = s.plan_route(&snapshot, &request, budget, &|| false).unwrap();
    assert_eq!(track_only.outcome, Outcome::Reached);
    assert!(!track_only.replacements.is_empty());
    let plan = s.plan_route(&snapshot, &Request { mode: Mode::ShoveVias, ..request }, budget, &|| false).unwrap();
    assert_eq!(plan.outcome, Outcome::Reached, "{plan:?}");
    assert_eq!(plan.points, track_only.points);
    assert_eq!(plan.replacements, track_only.replacements);
    assert_eq!(plan.probes, track_only.probes);
    assert!(plan.via_moves.is_empty());
}

/// An unrelated lock can force walkaround even after a proposed via exit clears the preferred path.
#[test]
fn a_rejected_incoming_path_discards_its_via_move() {
    let mut s = board();
    let at = p(40, 0);
    s.apply(crate::ADD_VIA, &json!({"at":at,"expected_revision":s.revision()})).unwrap();
    let locked = add(&mut s, vec![p(58, -10), p(58, 10)], 250_000)[0];
    s.apply(SET_COPPER_LOCKED, &json!({"board":view(&s).target.board,"tracks":[locked],"locked":true,"expected_revision":s.revision()})).unwrap();
    let request = Request { head: p(0, 3), target: p(90, 3), mode: Mode::ShoveVias, ..request(&s) };
    let snapshot = query(&s);
    let tentative = joints::Motion::preview_for_test(&snapshot, &request);
    assert_eq!(tentative.len(), 1, "the rejected guide must propose a via move");
    assert_eq!(tentative[0].via, view(&s).vias()[0].id);
    assert_ne!(tentative[0].at, at);
    let plan = s.plan_route(&snapshot, &request, MAX_BUDGET, &|| false).unwrap();
    assert_ne!(plan.points, vec![request.head, request.target]);
    assert!(plan.via_moves.is_empty(), "{plan:?}");
    commit(&mut s, &request, &plan);
    assert_eq!(view(&s).vias()[0].at, at);
}

/// Highlight keeps a crossing preview visible and marks its fixed-stroke collision as blocked.
#[test]
fn highlight_refuses_crossing_fixed_track() {
    let session = board();
    let mut route = Request { head: p(100, 100), target: p(50, -50), mode: Mode::Highlight, posture: Posture::Orthogonal, ..request(&session) };
    route.fixed = [p(0, 0), p(100, 0), route.head]
        .windows(2)
        .map(|pair| FixedCopper::Segment { start: pair[0], end: pair[1], layer: route.layer, width_nm: route.width_nm })
        .collect();
    let query = query(&session);
    let clear = session.plan_route(&query, &Request { target: p(50, 50), ..route.clone() }, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!(clear.outcome, Outcome::Reached);
    let crossing = session.plan_route(&query, &route, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!(crossing.points, [p(100, 100), p(50, 100), p(50, -50)]);
    assert_eq!(crossing.outcome, Outcome::Blocked { last_legal: route.head });
}

/// A width change at the head must retain earlier draft copper in the crossing check.
#[test]
fn highlight_refuses_crossing_fixed_track_at_a_different_width() {
    let session = board();
    let mut route = Request {
        head: p(100, 100),
        target: p(50, -50),
        width_nm: 500_000,
        mode: Mode::Highlight,
        posture: Posture::Orthogonal,
        ..request(&session)
    };
    route.fixed = [p(0, 0), p(100, 0), route.head]
        .windows(2)
        .map(|pair| FixedCopper::Segment { start: pair[0], end: pair[1], layer: route.layer, width_nm: 250_000 })
        .collect();
    let query = query(&session);
    let clear = session.plan_route(&query, &Request { target: p(50, 50), ..route.clone() }, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!(clear.outcome, Outcome::Reached);
    let crossing = session.plan_route(&query, &route, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!(crossing.points, [p(100, 100), p(50, 100), p(50, -50)]);
    assert_eq!(crossing.outcome, Outcome::Blocked { last_legal: route.head });
}

/// A parallel return must keep the sum of the two leg radii and their clearance.
#[test]
fn highlight_mixed_width_return_uses_both_radii() {
    let session = board();
    let query = query(&session);
    let spacing = 375_000 + query.authority().clearance_nm();
    for (gap, reaches_target) in [(spacing - 1, false), (spacing, true)] {
        let mut route = Request {
            head: Point { x_nm: 10_000_000, y_nm: gap },
            target: Point { x_nm: 5_000_000, y_nm: gap },
            width_nm: 500_000,
            mode: Mode::Highlight,
            posture: Posture::Orthogonal,
            ..request(&session)
        };
        route.fixed = [p(0, 0), p(100, 0), route.head]
            .windows(2)
            .map(|pair| FixedCopper::Segment { start: pair[0], end: pair[1], layer: route.layer, width_nm: 250_000 })
            .collect();
        let plan = session.plan_route(&query, &route, DEFAULT_BUDGET, &|| false).unwrap();
        let expected = if reaches_target { Outcome::Reached } else { Outcome::Blocked { last_legal: route.head } };
        assert_eq!(plan.outcome, expected, "gap {gap}");
    }
}

/// Add a through via at `at` with one follower per entry, each ending on the via center, and
/// return the via ID with the followers in authored order.
fn via_with_followers(s: &mut Session, at: Point, followers: &[(Uuid, Point, i64)]) -> (Uuid, Vec<crate::board::track::Track>) {
    s.apply(crate::ADD_VIA, &json!({"at":at,"expected_revision":s.revision()})).unwrap();
    let via = view(s).vias().iter().find(|v| v.at == at).unwrap().id;
    let mut tracks = Vec::new();
    for &(layer, from, width) in followers {
        let ids = add_on(s, layer, vec![from, at], width);
        tracks.push(view(s).tracks().iter().find(|t| t.id == ids[0]).unwrap().clone());
    }
    (via, tracks)
}

/// Author one track chain on `layer` and return the new segment IDs.
fn add_on(s: &mut Session, layer: Uuid, points: Vec<Point>, width: i64) -> Vec<Uuid> {
    let old: BTreeSet<_> = view(s).tracks().iter().map(|t| t.id).collect();
    s.apply(ADD_TRACKS, &json!({"layer":layer,"width_nm":width,"points":points,"expected_revision":s.revision()})).unwrap();
    view(s).tracks().iter().filter(|t| !old.contains(&t.id)).map(|t| t.id).collect()
}

/// A same-net zone can supply the via's only contact. With pours active the
/// solver must keep that via in place even if a detour for the dragged track fits.
#[test]
fn shove_vias_preserves_a_vias_connection_to_its_own_pour() {
    let mut s = crate::board::track::tests::routed_fixture();
    let layer = copper_layers(&s)[0];
    let anchor = s.project().unwrap().inspect_net_registry().unwrap()["nets"][0]["anchor"].clone();
    let target = json!({"kind":"derived","anchor":anchor});
    let at = p(50, -200);
    s.apply(crate::ADD_VIA, &json!({"at":at,"target":target,"expected_revision":s.revision()})).unwrap();
    let via = view(&s).vias().iter().find(|via| via.at == at).unwrap().id;
    let track = add(&mut s, vec![p(20, -170), p(80, -170)], 250_000)[0];
    let params = json!({"tracks":[{"track":track,"start":p(20,-198),"end":p(80,-198)}],"mode":"shove_vias"});
    let prepare = |s: &Session| {
        let mut input = params.clone();
        input["expected_revision"] = json!(s.revision());
        let mut job = s.prepare_copper_edit(crate::RESHAPE_TRACKS, &input).unwrap();
        while !job.step(256) {}
        job.take_result()
    };
    assert!(prepare(&s).unwrap().unwrap().drag_vias().iter().any(|movement| movement.via == via));
    s.apply(
        crate::board::zones::ADD_ZONE,
        &json!({"layer":layer,"target":target,
        "points":[p(45,-205),p(55,-205),p(55,-195),p(45,-195)],"expected_revision":s.revision()}),
    )
    .unwrap();
    match prepare(&s) {
        Ok(Some(landing)) => assert!(landing.drag_vias().is_empty()),
        Err(crate::CommandError::CopperCollision { blockers }) => assert!(blockers.contains(&via.to_string())),
        _ => panic!("expected a checked detour or the pinned via"),
    }
    assert_eq!(view(&s).vias().iter().find(|v| v.id == via).unwrap().at, at);
}

/// A via drag can carry both layers with pours enabled. A new route moves a via that
/// no pour of its own net reaches, and repour revokes a prepared drag.
#[test]
fn connected_via_shove_on_a_zoned_board_preserves_followers_and_fill_authority() {
    let mut s = crate::board::track::tests::routed_fixture();
    let layers = copper_layers(&s);
    // The fixture footprints sit near the origin; the joint fixture stays 20 mm below them.
    let y = -200;
    let at = p(50, y);
    let (via, followers) = via_with_followers(&mut s, at, &[(layers[0], p(50, y - 30), 250_000), (layers[1], p(50, y - 30), 250_000)]);
    let a = add(&mut s, vec![p(20, y + 40), p(80, y + 40)], 250_000)[0];
    let b = add(&mut s, vec![p(20, y + 60), p(20, y + 40)], 250_000)[0];
    let request = Request { head: p(20, y + 3), target: p(80, y + 3), mode: Mode::ShoveVias, ..request(&s) };
    let without_zone = s.plan_route(&query(&s), &request, MAX_BUDGET, &|| false).unwrap();
    assert_eq!(without_zone.via_moves.len(), 1, "the same route moves the via before a zone exists: {without_zone:?}");

    let unzoned = encode_documents(s.snapshot().unwrap()).unwrap();
    let anchor = s.snapshot().unwrap().inspect_net_registry().unwrap()["nets"][0]["anchor"].clone();
    s.apply(
        crate::board::zones::ADD_ZONE,
        &json!({"layer":layers[0],"target":{"kind":"derived","anchor":anchor},
        "points":[{"x_nm":0,"y_nm":50_000_000},{"x_nm":10_000_000,"y_nm":50_000_000},{"x_nm":10_000_000,"y_nm":60_000_000}],
        "expected_revision":s.revision()}),
    )
    .unwrap();
    assert_eq!(view(&s).zones().len(), 1);
    let zoned = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();

    // A pour of another net clears around the moved via on refill, so it does not pin the via.
    let plan = s.plan_route(&query(&s), &request, MAX_BUDGET, &|| false).unwrap();
    assert_eq!(plan.via_moves, without_zone.via_moves, "{plan:?}");
    assert_eq!(view(&s).vias().iter().find(|v| v.id == via).unwrap().at, at);

    let params = json!({"tracks":[{"track":a,"start":p(20,y+1),"end":p(80,y+1)},{"track":b,"start":p(20,y+60),"end":p(20,y+1)}],
        "mode":"shove_vias","expected_revision":revision});
    let mut job = s.prepare_copper_edit(crate::RESHAPE_TRACKS, &params).unwrap();
    while !job.step(256) {}
    let prepared = job.take_result().unwrap().unwrap();
    let moved = prepared.drag_vias().iter().find(|m| m.via == via).expect("preview must displace the via").at;
    s.commit_copper_edit(prepared).unwrap();
    assert_ne!(moved, at);
    assert!(view(&s).zone_fill_enabled());
    assert_eq!(view(&s).vias().iter().find(|v| v.id == via).unwrap().at, moved);
    for follower in &followers {
        let laid = view(&s).tracks().iter().find(|track| track.id == follower.id).unwrap();
        assert_eq!((laid.start, laid.end, laid.layer), (follower.start, moved, follower.layer));
    }
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), zoned);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), unzoned);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), zoned);

    s.apply(crate::UNFILL_ZONES, &json!({})).unwrap();
    let zones = view(&s).zones().to_vec();
    let plan = s.plan_route(&query(&s), &request, MAX_BUDGET, &|| false).unwrap();
    assert_eq!(plan.via_moves, without_zone.via_moves);
    let routed_via = plan.via_moves[0].at;
    let revision = s.revision();
    s.apply(
        ADD_TRACKS,
        &json!({"layer":request.layer,"width_nm":request.width_nm,"points":plan.points,
        "via_moves":plan.via_moves,"replacements":plan.replacements,"expected_revision":revision}),
    )
    .unwrap();
    let board = view(&s);
    assert_eq!(board.vias().iter().find(|v| v.id == via).unwrap().at, routed_via);
    for follower in &followers {
        let moved = board.tracks().iter().find(|t| t.id == follower.id).unwrap();
        assert_eq!((moved.start, moved.end, moved.layer), (follower.start, routed_via, follower.layer));
    }
    assert_eq!(board.zones(), zones);
    assert_eq!(s.revision(), revision + 1);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), zoned);

    let revision = s.revision();
    let params = json!({"tracks":[{"track":a,"start":p(20,y+30),"end":p(80,y+30)},{"track":b,"start":p(20,y+60),"end":p(20,y+30)}],
        "mode":"shove_vias","expected_revision":revision});
    let mut job = s.prepare_copper_edit(crate::RESHAPE_TRACKS, &params).unwrap();
    while !job.step(256) {}
    let prepared = job.take_result().unwrap().unwrap();
    assert!(prepared.drag_vias().is_empty());
    let refill = s.prepare_zone_refill(&json!({})).unwrap();
    assert!(s.commit_copper_edit(prepared).unwrap_err().to_string().contains("stale"));
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), zoned);
    drop(refill);

    s.apply(crate::UNFILL_ZONES, &json!({})).unwrap();
    s.apply(crate::RESHAPE_TRACKS, &params).unwrap();
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(view(&s).zones(), zones);
    assert!(!view(&s).zone_fill_enabled());
    assert_eq!(view(&s).vias().iter().find(|v| v.id == via).unwrap().at, at);
    let moved = view(&s).tracks().iter().find(|t| t.id == a).unwrap();
    assert_eq!((moved.start, moved.end), (p(20, y + 30), p(80, y + 30)));
    let after = encode_documents(s.snapshot().unwrap()).unwrap();
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), zoned);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);
}

/// The two diagonals of a short dogleg occupy each other's clearance envelopes.
#[test]
fn connected_drag_does_not_highlight_its_own_forward_bend() {
    let mut s = board();
    let points = [p(20, 100), p(40, 120), p(40, 123), p(62, 145)];
    let ids = add(&mut s, points.to_vec(), 250_000);
    let shift = |p: Point| Point { x_nm: p.x_nm + 100_000, ..p };
    let tracks: Vec<_> =
        view(&s).tracks().iter().filter(|t| ids.contains(&t.id)).map(|t| json!({"track":t.id,"start":shift(t.start),"end":shift(t.end)})).collect();
    for warn in [true, false] {
        let params = json!({"tracks":tracks,"mode":"highlight","allow_clearance_violations":warn,"expected_revision":s.revision()});
        let mut job = s.prepare_copper_edit(crate::RESHAPE_TRACKS, &params).unwrap();
        while !job.step(256) {}
        assert!(job.take_result().unwrap().unwrap().drag_clearance_collisions().is_empty());
    }
}

/// With and without an unrelated arc, the foreign via is the only blocker while the
/// segment retains its own via/leg. The explicit collision override permits the short
/// as a warning and Undo restores the original board.
#[test]
fn highlight_drag_identifies_only_the_foreign_contact() {
    for with_arc in [false, true] {
        let mut s = crate::board::track::tests::routed_fixture();
        let layer = copper_layers(&s)[0];
        let joint = p(50, 100);
        let foreign = p(85, 150);
        let (own, legs) = via_with_followers(&mut s, joint, &[(layer, p(85, 100), 250_000), (layer, p(25, 100), 250_000)]);
        let (obstacle, _) = via_with_followers(&mut s, foreign, &[]);
        let registry = s.snapshot().unwrap().inspect_net_registry().unwrap();
        for (i, via) in [own, obstacle].into_iter().enumerate() {
            s.apply(
                crate::board::via_nets::SET_VIA_NET,
                &json!({"vias":[via],"target":{"kind":"derived","anchor":registry["nets"][i]["anchor"]},"expected_revision":s.revision()}),
            )
            .unwrap();
        }
        if with_arc {
            s.apply(
                crate::board::arc::SET_ARCS,
                &json!({"board":view(&s).target.board,"arcs":[{"id":Uuid::from_u128(17),"layer":layer,"width_nm":250_000,
        "center":p(200,200),"start":p(210,200),"end":p(200,210),"direction":"clockwise"}],"expected_revision":s.revision()}),
            )
            .unwrap();
        }
        for warn in [true, false] {
            let params = json!({"tracks":[{"track":legs[0].id,"start":foreign,"end":joint}],"mode":"highlight","allow_clearance_violations":warn,"expected_revision":s.revision()});
            assert!(
                matches!(s.apply(crate::RESHAPE_TRACKS, &params), Err(crate::CommandError::CopperCollision { blockers }) if blockers == BTreeSet::from([obstacle.to_string()]))
            );
        }
        let original = encode_documents(s.snapshot().unwrap()).unwrap();
        let free = json!({"tracks":[{"track":legs[0].id,"start":foreign,"end":joint}],"mode":"highlight","allow_copper_collisions":true,"expected_revision":s.revision()});
        let mut job = s.prepare_copper_edit(crate::RESHAPE_TRACKS, &free).unwrap();
        while !job.step(256) {}
        let candidate = job.take_result().unwrap().unwrap();
        assert_eq!(candidate.drag_clearance_collisions(), &BTreeSet::from([obstacle.to_string()]));
        s.commit_copper_edit(candidate).unwrap();
        let board = view(&s);
        assert_eq!(board.tracks().iter().find(|t| t.id == legs[0].id).unwrap().start, foreign);
        assert!(board.check_design(board.effective_rules().values).counts.contains_key(&crate::board::drc::Kind::Short));
        s.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), original);
    }
}

/// Stacking tracks is still a collision when they already connect elsewhere.
#[test]
fn highlight_track_drag_rejects_stacking_on_the_same_island() {
    let mut s = crate::board::track::tests::routed_fixture();
    let points = [p(80, 100), p(20, 100), p(0, 100), p(0, 140), p(90, 140)];
    add(&mut s, points.to_vec(), 250_000);
    let path: Vec<_> = points.windows(2).map(|leg| view(&s).tracks().iter().find(|t| [t.start, t.end] == leg).unwrap().id).collect();
    let revision = s.revision();
    let original = encode_documents(s.snapshot().unwrap()).unwrap();
    let params = json!({"mode":"highlight","allow_clearance_violations":true,"expected_revision":revision,"tracks":[
        {"track":path[0],"start":p(80,140),"end":p(20,140)},
        {"track":path[1],"start":p(20,140),"end":p(0,100)}
    ]});
    let error = s.apply(crate::RESHAPE_TRACKS, &params).unwrap_err();
    assert!(matches!(error, crate::CommandError::CopperCollision {ref blockers} if blockers.contains(&path[3].to_string())), "{error}");
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), original);
}

/// A direct drag can place with copper clearance below the rule on a filled
/// board. It retains the attached leg and still refuses a contact or lock.
#[test]
fn direct_track_drag_warns_and_commits_with_pours_enabled() {
    let mut s = crate::board::track::tests::routed_fixture();
    crate::board::drc::tests::outline(&mut s);
    let layer = copper_layers(&s)[0];
    let fixed = p(20, 120);
    let joint = p(20, 140);
    let follower = add(&mut s, vec![fixed, joint], 250_000)[0];
    let segment = add(&mut s, vec![joint, p(80, 140)], 250_000)[0];
    let obstacle = add(&mut s, vec![p(40, 173), p(60, 173)], 250_000)[0];
    let anchor = s.snapshot().unwrap().inspect_net_registry().unwrap()["nets"][0]["anchor"].clone();
    s.apply(
        crate::board::zones::ADD_ZONE,
        &json!({"layer":layer,"target":{"kind":"derived","anchor":anchor},
        "points":[p(0,50),p(100,50),p(100,90),p(0,90)],"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(crate::REFILL_ZONES, &json!({})).unwrap();
    assert!(view(&s).completed_zone_fill().is_some());
    let zones = view(&s).zones().to_vec();
    let original = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let mut params = json!({"mode":"highlight","expected_revision":revision,"tracks":[
        {"track":segment,"start":p(20,170),"end":p(80,170)},
        {"track":follower,"start":fixed,"end":p(20,170)}
    ]});
    assert!(
        matches!(s.apply(crate::RESHAPE_TRACKS, &params), Err(crate::CommandError::CopperCollision { blockers }) if blockers.contains(&obstacle.to_string()))
    );
    params["allow_clearance_violations"] = json!(true);
    let mut overlap = params.clone();
    overlap["tracks"][0]["start"] = json!(p(20, 173));
    overlap["tracks"][0]["end"] = json!(p(80, 173));
    overlap["tracks"][1]["end"] = json!(p(20, 173));
    assert!(s.apply(crate::RESHAPE_TRACKS, &overlap).is_err());
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), original);

    let mut job = s.prepare_copper_edit(crate::RESHAPE_TRACKS, &params).unwrap();
    while !job.step(256) {}
    let prepared = job.take_result().unwrap().unwrap();
    assert_eq!(prepared.drag_clearance_collisions(), &BTreeSet::from([obstacle.to_string()]));
    s.commit_copper_edit(prepared).unwrap();
    assert_eq!(s.revision(), revision + 1);
    let board = view(&s);
    let attached = board.tracks().iter().find(|track| track.id == follower).unwrap();
    assert_eq!((attached.start, attached.end), (fixed, p(20, 170)));
    assert!(board.zone_fill_enabled());
    assert_eq!(board.zones(), zones);
    let report = board.check_design(board.effective_rules().values);
    assert!(
        report
            .violations
            .iter()
            .any(|violation| { violation.kind == crate::board::drc::Kind::Clearance && violation.items.contains(&obstacle.to_string()) })
    );
    let mut strict = params.clone();
    strict["allow_clearance_violations"] = json!(false);
    strict["expected_revision"] = json!(s.revision());
    // Opening the existing 50 µm gap to 150 µm leaves it below the 200 µm rule.
    strict["tracks"][0]["start"] = json!(p(20, 169));
    strict["tracks"][0]["end"] = json!(p(80, 169));
    strict["tracks"][1]["end"] = json!(p(20, 169));
    s.apply(crate::RESHAPE_TRACKS, &strict).unwrap();
    strict["tracks"] = params["tracks"].clone();
    strict["expected_revision"] = json!(s.revision());
    assert!(matches!(s.apply(crate::RESHAPE_TRACKS, &strict), Err(crate::CommandError::CopperCollision { .. })));
    s.apply("edit.undo", &Value::Null).unwrap();
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), original);
    let revision = s.revision();
    let board = view(&s).target.board;
    s.apply(SET_COPPER_LOCKED, &json!({"board":board,"tracks":[follower],"locked":true,"expected_revision":revision})).unwrap();
    params["expected_revision"] = json!(s.revision());
    assert!(s.apply(crate::RESHAPE_TRACKS, &params).unwrap_err().to_string().contains("unlocked"));
    params["mode"] = json!("walkaround");
    assert!(s.apply(crate::RESHAPE_TRACKS, &params).unwrap_err().to_string().contains("Highlight collisions"));
}

/// On four copper layers a moved through via carries followers of three widths on outer and
/// inner copper. Each keeps its ID, layer, width and far end, meets the new via center and stays
/// in the via's copper island, apart from the incoming route, with no clearance violation. The
/// via is assigned a known schematic net, and the via and all three followers keep that net.
#[test]
fn a_multilayer_via_move_keeps_mixed_width_followers() {
    // Placed resistors give the board real nets; the via is assigned one of them below.
    let mut s = crate::board::ratsnest::tests::fixture();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":4,"resolve_existing_footprints":true,"expected_revision":s.revision()})).unwrap();
    crate::board::drc::tests::outline(&mut s);
    let outer = copper_layers(&s);
    let inner: Vec<_> = view(&s)
        .layers()
        .into_iter()
        .filter(|l| l.purpose == crate::board::setup::LayerPurpose::Copper && !outer.contains(&l.id))
        .map(|l| l.id)
        .collect();
    assert_eq!(inner.len(), 2);
    let at = p(50, 0);
    let (via, followers) =
        via_with_followers(&mut s, at, &[(outer[0], p(50, -30), 250_000), (inner[0], p(20, -30), 400_000), (outer[1], p(80, -30), 200_000)]);
    let row = s.snapshot().unwrap().inspect_net_registry().unwrap()["nets"][0].clone();
    let target = json!({"kind":"derived","anchor":row["anchor"]});
    s.apply(crate::board::via_nets::SET_VIA_NET, &json!({"vias":[via],"target":target,"expected_revision":s.revision()})).unwrap();
    let assignment = view(&s).vias().iter().find(|v| v.id == via).unwrap().net_assignment;
    let net = row["name"].as_str().unwrap().to_owned();
    let members = std::iter::once(via).chain(followers.iter().map(|t| t.id)).collect::<Vec<_>>();
    let nets = |s: &Session| {
        let nets = view(s).copper_nets().unwrap();
        members.iter().map(|id| nets.get(id).cloned()).collect::<Vec<_>>()
    };
    assert!(assignment.is_some());
    assert_eq!(nets(&s), vec![Some(net.clone()); 4], "before the move");
    let request = Request { head: p(20, 3), target: p(80, 3), mode: Mode::ShoveVias, ..request(&s) };
    let plan = s.plan_route(&query(&s), &request, MAX_BUDGET, &|| false).unwrap();
    assert_eq!(plan.via_moves.len(), 1, "{plan:?}");
    assert_eq!(plan.replacements.len(), followers.len(), "{plan:?}");
    let moved = plan.via_moves[0].at;
    assert!(moved.y_nm < at.y_nm, "{plan:?}");
    commit(&mut s, &request, &plan);

    assert_eq!(view(&s).vias().iter().find(|v| v.id == via).unwrap().at, moved);
    for original in &followers {
        let track = view(&s).tracks().iter().find(|t| t.id == original.id).unwrap().clone();
        assert_eq!((track.layer, track.width_nm, track.start, track.end), (original.layer, original.width_nm, original.start, moved));
    }
    let snapshot = query(&s);
    let island = |id: Uuid| snapshot.objects().iter().find(|o| o.name == id.to_string()).unwrap().island;
    assert!(followers.iter().all(|t| island(t.id) == island(via)));
    let routed = view(&s).tracks().iter().find(|t| t.layer == request.layer && t.start == request.head).unwrap().id;
    assert_ne!(island(routed), island(via));
    assert!(!snapshot.exhaustive_pairs().decisions.iter().any(|d| d.clearance_violation || d.conflicting_nets));
    assert_eq!(view(&s).vias().iter().find(|v| v.id == via).unwrap().net_assignment, assignment);
    assert_eq!(nets(&s), vec![Some(net); 4], "after the move");
}

/// The via land keeps its edge clearance on every layer it spans. In open board space a route
/// just above the via pushes it down; beside the bottom edge the same route moves it up, away
/// from the edge, and its followers on the other copper layer follow. Neither result leaves an
/// edge-clearance or outside-board finding.
#[test]
fn a_via_move_keeps_its_board_edge_clearance() {
    for (y, down) in [(100, true), (-42, false)] {
        let mut s = board();
        crate::board::drc::tests::outline(&mut s);
        let bottom = copper_layers(&s)[1];
        let at = p(50, y);
        let (via, followers) = via_with_followers(&mut s, at, &[(bottom, p(10, y), 250_000), (bottom, p(90, y), 250_000)]);
        let request = Request { head: p(20, y + 3), target: p(80, y + 3), mode: Mode::ShoveVias, ..request(&s) };
        let plan = s.plan_route(&query(&s), &request, MAX_BUDGET, &|| false).unwrap();
        assert_eq!(plan.via_moves.len(), 1, "y {y}: {plan:?}");
        let moved = plan.via_moves[0].at;
        assert_eq!(moved.y_nm < at.y_nm, down, "y {y}: {plan:?}");
        commit(&mut s, &request, &plan);
        assert_eq!(view(&s).vias().iter().find(|v| v.id == via).unwrap().at, moved);
        for original in &followers {
            let track = view(&s).tracks().iter().find(|t| t.id == original.id).unwrap().clone();
            assert_eq!((track.layer, track.width_nm, track.start, track.end), (original.layer, original.width_nm, original.start, moved));
        }
        let report = view(&s).check_design(crate::board::drc::Rules::default());
        let edge =
            report.violations.iter().filter(|v| matches!(v.kind, crate::board::drc::Kind::EdgeClearance | crate::board::drc::Kind::OutsideBoard));
        assert_eq!(edge.count(), 0, "y {y}: {report:#?}");
    }
}

/// A directly locked through via stays fixed. A compound commit that still names its earlier
/// move is refused without changing copper, the revision or history, and a new plan leaves it.
#[test]
fn a_directly_locked_via_stays_fixed() {
    let mut s = board();
    let at = p(50, 0);
    let layers = copper_layers(&s);
    let (via, followers) = via_with_followers(&mut s, at, &[(layers[0], p(50, -30), 250_000), (layers[1], p(50, -30), 250_000)]);
    let request = Request { head: p(20, 3), target: p(80, 3), mode: Mode::ShoveVias, ..request(&s) };
    let earlier = s.plan_route(&query(&s), &request, MAX_BUDGET, &|| false).unwrap();
    assert_eq!(earlier.via_moves.len(), 1, "{earlier:?}");
    let unlocked = encode_documents(s.snapshot().unwrap()).unwrap();
    s.apply(SET_COPPER_LOCKED, &json!({"board":view(&s).target.board,"vias":[via],"locked":true,"expected_revision":s.revision()})).unwrap();
    let locked = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();

    let stale = json!({"layer":request.layer,"width_nm":request.width_nm,"points":earlier.points,"via_moves":earlier.via_moves,
        "replacements":earlier.replacements,"expected_revision":revision});
    assert!(s.apply(ADD_TRACKS, &stale).is_err());
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), locked);

    let plan = s.plan_route(&query(&s), &request, MAX_BUDGET, &|| false).unwrap();
    assert!(plan.via_moves.is_empty(), "{plan:?}");
    assert!(plan.replacements.iter().all(|r| followers.iter().all(|f| f.id != r.track)), "{plan:?}");
    assert_eq!(s.revision(), revision);
    // The lock stays the latest Undo step: the refused commit recorded nothing.
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), unlocked);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), locked);
    if plan.outcome == Outcome::Reached {
        commit(&mut s, &request, &plan);
    }
    assert_eq!(view(&s).vias().iter().find(|v| v.id == via).unwrap().at, at);
    assert!(followers.iter().all(|f| view(&s).tracks().contains(f)));
}

/// A route started in Shove mode for 3 segments keeps those 3 segments and its shoved track
/// displacements after switching to Walkaround. Walkaround projects the displaced copper so
/// later legs avoid the moved copper without colliding with its stale position, and one atomic
/// `pcb.add_tracks` commits all legs and displacements together with no new DRC finding.
#[test]
fn mid_route_shove_to_walkaround_keeps_three_segments_and_displacements() {
    let mut s = board();
    let layer = copper_layers(&s)[0];
    let neighbor = add(&mut s, vec![p(0, 0), p(100, 0)], 250_000)[0];
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let before_drc = view(&s).check_design(crate::board::drc::Rules::default()).violations.len();
    let q = query(&s);

    // Three fixed segments placed in Shove mode: seg 1 approaches, seg 2 pushes `neighbor`
    // downward past y = 0, seg 3 advances along the pushed corridor.
    let segs = [(p(10, 15), p(25, 15)), (p(25, 15), p(45, 2)), (p(45, 2), p(60, 2))];
    let mut fixed = Vec::new();
    let mut points = vec![segs[0].0];
    let mut kept_replacements = Vec::new();
    for &(from, to) in &segs {
        let req = Request {
            head: from,
            target: to,
            origin: Some((segs[0].0, layer)),
            fixed: fixed.clone(),
            replacements: kept_replacements.clone(),
            mode: Mode::Shove,
            ..request(&s)
        };
        let plan = s.plan_route(&q, &req, MAX_BUDGET, &|| false).unwrap();
        assert_eq!(plan.outcome, Outcome::Reached, "shove leg {from:?}->{to:?}: {plan:?}");
        for leg in plan.points.windows(2) {
            fixed.push(FixedCopper::Segment { start: leg[0], end: leg[1], layer, width_nm: 250_000 });
            points.push(leg[1]);
        }
        kept_replacements = plan.replacements;
    }
    assert!(fixed.len() >= 3, "expected at least 3 fixed segments: {fixed:?}");
    assert!(kept_replacements.iter().any(|r| r.track == neighbor), "shove prefix should displace neighbor: {kept_replacements:?}");

    // Switch mid-route to Walkaround and route a 4th leg through y = 0 (vacated by `neighbor`)
    // toward (80, 12). Walkaround sees `neighbor` at its displaced position and preserves the
    // prior replacements.
    let head = *points.last().unwrap();
    let goal = p(80, 12);
    let walk_req = Request {
        head,
        target: goal,
        origin: Some((segs[0].0, layer)),
        fixed: fixed.clone(),
        replacements: kept_replacements.clone(),
        mode: Mode::Walkaround,
        ..request(&s)
    };
    let walk_plan = s.plan_route(&q, &walk_req, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!(walk_plan.outcome, Outcome::Reached, "walkaround continuation: {walk_plan:?}");
    assert_eq!(walk_plan.replacements, kept_replacements, "walkaround must retain prior shove replacements");
    assert_eq!(walk_plan.points.first(), Some(&head));
    assert_eq!(walk_plan.points.last(), Some(&goal));

    // Commit prefix + walkaround tail + kept displacements in one undo step.
    let mut full_points = points.clone();
    full_points.extend(walk_plan.points.iter().skip(1).copied());
    let rev = s.revision();
    s.apply(
        ADD_TRACKS,
        &json!({
            "layer": layer,
            "width_nm": 250_000,
            "points": full_points,
            "replacements": walk_plan.replacements,
            "merge_same_net": false,
            "expected_revision": rev
        }),
    )
    .unwrap();
    assert_eq!(s.revision(), rev + 1);
    let after_drc = view(&s).check_design(crate::board::drc::Rules::default()).violations.len();
    assert_eq!(after_drc, before_drc, "mixed-mode commit introduced DRC violations");

    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// Switching from ShoveVias to Walkaround and back to Shove keeps the already-moved via and its
/// attached follower tracks across every leg without duplicating track IDs, and commits cleanly.
#[test]
fn mid_route_shove_vias_to_walkaround_and_back_to_shove_keeps_via_move() {
    let mut s = board();
    let layers = copper_layers(&s);
    let at = p(50, 0);
    let (via, _followers) = via_with_followers(&mut s, at, &[(layers[0], p(50, -30), 250_000), (layers[1], p(50, -30), 250_000)]);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let q = query(&s);

    let leg1 = Request { head: p(20, 3), target: p(65, 3), mode: Mode::ShoveVias, ..request(&s) };
    let plan1 = s.plan_route(&q, &leg1, MAX_BUDGET, &|| false).unwrap();
    assert_eq!(plan1.outcome, Outcome::Reached, "{plan1:?}");
    assert_eq!(plan1.via_moves.len(), 1, "{plan1:?}");
    assert_eq!(plan1.via_moves[0].via, via);
    let moved_at = plan1.via_moves[0].at;
    assert_ne!(moved_at, at);

    let fixed1: Vec<FixedCopper> =
        plan1.points.windows(2).map(|w| FixedCopper::Segment { start: w[0], end: w[1], layer: layers[0], width_nm: 250_000 }).collect();
    let head1 = *plan1.points.last().unwrap();

    // Switch to Walkaround with prior via move + follower replacements.
    let leg2 = Request {
        head: head1,
        target: p(80, 12),
        origin: Some((p(20, 3), layers[0])),
        fixed: fixed1.clone(),
        replacements: plan1.replacements.clone(),
        via_moves: plan1.via_moves.clone(),
        mode: Mode::Walkaround,
        ..request(&s)
    };
    let plan2 = s.plan_route(&q, &leg2, DEFAULT_BUDGET, &|| false).unwrap();
    assert_eq!(plan2.outcome, Outcome::Reached, "{plan2:?}");
    assert_eq!(plan2.via_moves, plan1.via_moves);
    assert_eq!(plan2.replacements, plan1.replacements);

    let mut fixed2 = fixed1;
    fixed2.extend(plan2.points.windows(2).map(|w| FixedCopper::Segment { start: w[0], end: w[1], layer: layers[0], width_nm: 250_000 }));
    let head2 = *plan2.points.last().unwrap();

    // Switch back to Shove for a 3rd leg; prior via move stays preserved with unique track IDs.
    let leg3 = Request {
        head: head2,
        target: p(95, 12),
        origin: Some((p(20, 3), layers[0])),
        fixed: fixed2,
        replacements: plan2.replacements.clone(),
        via_moves: plan2.via_moves.clone(),
        mode: Mode::Shove,
        ..request(&s)
    };
    let plan3 = s.plan_route(&q, &leg3, MAX_BUDGET, &|| false).unwrap();
    assert_eq!(plan3.outcome, Outcome::Reached, "{plan3:?}");
    assert_eq!(plan3.via_moves, plan1.via_moves);
    let ids: BTreeSet<Uuid> = plan3.replacements.iter().map(|r| r.track).collect();
    assert_eq!(ids.len(), plan3.replacements.len(), "duplicate replacement track IDs: {:?}", plan3.replacements);

    let mut full_points = plan1.points;
    full_points.extend(plan2.points.into_iter().skip(1));
    full_points.extend(plan3.points.into_iter().skip(1));
    let rev = s.revision();
    s.apply(
        ADD_TRACKS,
        &json!({
            "layer": layers[0],
            "width_nm": 250_000,
            "points": full_points,
            "replacements": plan3.replacements,
            "via_moves": plan3.via_moves,
            "merge_same_net": false,
            "expected_revision": rev
        }),
    )
    .unwrap();
    assert_eq!(view(&s).vias().iter().find(|v| v.id == via).unwrap().at, moved_at);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// `pcb.plan_route` accepts optional `replacements` and `via_moves` for mid-route mode switches
/// and rejects unknown, locked, or incomplete via-follower displacements.
#[test]
fn plan_route_command_accepts_and_validates_prior_displacements() {
    let mut s = board();
    let layers = copper_layers(&s);
    let neighbor = add(&mut s, vec![p(0, 0), p(100, 0)], 250_000)[0];
    let (via, _followers) = via_with_followers(&mut s, p(50, -20), &[(layers[0], p(50, -40), 250_000)]);

    // Valid shove plan followed by walkaround `pcb.plan_route` carrying its replacements.
    let first = s
        .execute(
            PLAN_ROUTE,
            &json!({
                "from": p(20, 10),
                "to": p(50, 2),
                "layer": layers[0],
                "width_nm": 250_000,
                "mode": "shove",
                "expected_revision": s.revision()
            }),
        )
        .unwrap();
    let first_plan = &first["route_plan"];
    assert_eq!(first_plan["outcome"]["kind"], "reached");
    let repls = first_plan["replacements"].clone();
    assert!(!repls.as_array().unwrap().is_empty());

    let second = s
        .execute(
            PLAN_ROUTE,
            &json!({
                "from": p(50, 2),
                "to": p(80, 10),
                "layer": layers[0],
                "width_nm": 250_000,
                "mode": "walkaround",
                "replacements": repls,
                "expected_revision": s.revision()
            }),
        )
        .unwrap();
    assert_eq!(second["route_plan"]["outcome"]["kind"], "reached");
    assert_eq!(second["route_plan"]["replacements"], repls);

    // Returning to Shove or ShoveVias on a clear continuation without `fixed` must preserve
    // the carried displaced rail instead of dropping it.
    for mode in ["shove", "shove_vias"] {
        let third = s
            .execute(
                PLAN_ROUTE,
                &json!({
                    "from": p(80, 10),
                    "to": p(95, 10),
                    "layer": layers[0],
                    "width_nm": 250_000,
                    "mode": mode,
                    "replacements": second["route_plan"]["replacements"],
                    "expected_revision": s.revision()
                }),
            )
            .unwrap();
        assert_eq!(third["route_plan"]["outcome"]["kind"], "reached", "{mode}: {third:?}");
        assert_eq!(third["route_plan"]["replacements"], repls, "{mode} must preserve prior non-via replacements");
    }

    // Unknown track ID in replacements is rejected.
    let bad_track = s.execute(
        PLAN_ROUTE,
        &json!({
            "from": p(50, 2),
            "to": p(80, 10),
            "layer": layers[0],
            "width_nm": 250_000,
            "mode": "walkaround",
            "replacements": [{"track": Uuid::from_u128(999), "points": [p(0, 0), p(10, 0)]}]
        }),
    );
    assert!(matches!(bad_track, Err(CommandError::InvalidParams(_))));

    // Moving a via without moving its attached follower track is rejected.
    let missing_follower = s.execute(
        PLAN_ROUTE,
        &json!({
            "from": p(50, 2),
            "to": p(80, 10),
            "layer": layers[0],
            "width_nm": 250_000,
            "mode": "walkaround",
            "via_moves": [{"via": via, "at": p(55, -20)}]
        }),
    );
    assert!(matches!(missing_follower, Err(CommandError::InvalidParams(_))));

    // Locking the replacement track at R+1 makes a request carrying expected_revision R return
    // `stale` instead of `InvalidParams`, while a current-revision request still rejects it.
    let revision_before_lock = s.revision();
    s.apply(SET_COPPER_LOCKED, &json!({"board": view(&s).target.board, "tracks": [neighbor], "locked": true, "expected_revision": s.revision()}))
        .unwrap();
    let stale = s
        .execute(
            PLAN_ROUTE,
            &json!({
                "from": p(50, 2),
                "to": p(80, 10),
                "layer": layers[0],
                "width_nm": 250_000,
                "mode": "walkaround",
                "replacements": repls,
                "expected_revision": revision_before_lock
            }),
        )
        .unwrap();
    assert_eq!(stale["revision"], s.revision());
    assert_eq!(stale["route_plan"]["outcome"]["kind"], "stale");

    // Current-revision and omitted-revision requests still reject the locked track in replacements.
    for expected in [None, Some(s.revision())] {
        let mut params = json!({
            "from": p(50, 2),
            "to": p(80, 10),
            "layer": layers[0],
            "width_nm": 250_000,
            "mode": "walkaround",
            "replacements": repls
        });
        if let Some(rev) = expected {
            params["expected_revision"] = json!(rev);
        }
        let locked = s.execute(PLAN_ROUTE, &params);
        assert!(matches!(locked, Err(CommandError::InvalidParams(_))), "expected={expected:?}: {locked:?}");
    }
}

/// Both `Shove` and `ShoveVias` seed their obstacle view with prior non-via track replacements:
/// clear continuations preserve them, unrelated new shoves return the validated union by source ID,
/// hitting a prior displaced rail reshoves and supersedes it, and simultaneous moved vias preserve
/// both via followers and ordinary displaced rails.
#[test]
fn shove_and_shove_vias_preserve_union_and_reshove_prior_track_replacements() {
    let mut s = board();
    let layers = copper_layers(&s);
    let rail_a = add(&mut s, vec![p(0, 0), p(100, 0)], 250_000)[0];
    let rail_b = add(&mut s, vec![p(0, 30), p(100, 30)], 250_000)[0];
    let via_at = p(60, -25);
    let (via, followers) = via_with_followers(&mut s, via_at, &[(layers[0], p(60, -50), 250_000), (layers[1], p(60, -50), 250_000)]);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let before_drc = view(&s).check_design(crate::board::drc::Rules::default()).violations.len();
    let q = query(&s);

    // Leg 1 (Shove): cross rail_a so it is displaced away from y=0.
    let leg1 = Request { head: p(20, 10), target: p(50, 2), mode: Mode::Shove, ..request(&s) };
    let plan1 = s.plan_route(&q, &leg1, MAX_BUDGET, &|| false).unwrap();
    assert_eq!(plan1.outcome, Outcome::Reached, "{plan1:?}");
    let repl_a = plan1.replacements.iter().find(|r| r.track == rail_a).expect("leg 1 must displace rail_a").clone();
    let fixed1: Vec<FixedCopper> =
        plan1.points.windows(2).map(|w| FixedCopper::Segment { start: w[0], end: w[1], layer: layers[0], width_nm: 250_000 }).collect();
    let head1 = *plan1.points.last().unwrap();

    // Leg 2 (Shove and ShoveVias): clear continuation away from rail_a and rail_b keeps rail_a.
    for mode in [Mode::Shove, Mode::ShoveVias] {
        let clear = Request {
            head: head1,
            target: p(50, 12),
            origin: Some((p(20, 10), layers[0])),
            fixed: fixed1.clone(),
            replacements: plan1.replacements.clone(),
            mode,
            ..request(&s)
        };
        let plan = s.plan_route(&q, &clear, MAX_BUDGET, &|| false).unwrap();
        assert_eq!(plan.outcome, Outcome::Reached, "{mode:?}: {plan:?}");
        assert_eq!(plan.replacements, plan1.replacements, "{mode:?} must keep prior rail_a replacement");
    }

    // Leg 3 (Shove): displace unrelated rail_b while preserving prior rail_a in the union.
    let hit_b = Request {
        head: head1,
        target: p(50, 32),
        origin: Some((p(20, 10), layers[0])),
        fixed: fixed1.clone(),
        replacements: plan1.replacements.clone(),
        mode: Mode::Shove,
        ..request(&s)
    };
    let plan_b = s.plan_route(&q, &hit_b, MAX_BUDGET, &|| false).unwrap();
    assert_eq!(plan_b.outcome, Outcome::Reached, "{plan_b:?}");
    assert_eq!(plan_b.replacements.iter().find(|r| r.track == rail_a), Some(&repl_a), "untouched rail_a stays preserved");
    assert!(plan_b.replacements.iter().any(|r| r.track == rail_b), "new leg must displace rail_b");
    let ids: BTreeSet<Uuid> = plan_b.replacements.iter().map(|r| r.track).collect();
    assert_eq!(ids.len(), plan_b.replacements.len());
    commit(&mut s, &hit_b, &plan_b);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);

    // Leg 4 (Shove): cross rail_a's displaced position so rail_a is reshoved and superseded.
    let displaced_y = repl_a.points.iter().map(|pt| pt.y_nm).min().unwrap();
    let reshove_target = Point { x_nm: 6_500_000, y_nm: displaced_y - 200_000 };
    let reshove_req = Request {
        head: head1,
        target: reshove_target,
        origin: Some((p(20, 10), layers[0])),
        fixed: fixed1.clone(),
        replacements: plan1.replacements.clone(),
        mode: Mode::Shove,
        ..request(&s)
    };
    let reshoved = s.plan_route(&query(&s), &reshove_req, MAX_BUDGET, &|| false).unwrap();
    assert_eq!(reshoved.outcome, Outcome::Reached, "{reshoved:?}");
    let updated_a = reshoved.replacements.iter().find(|r| r.track == rail_a).expect("rail_a must stay present after reshove");
    assert_ne!(updated_a, &repl_a, "crossing displaced rail_a must supersede its prior path");
    assert_eq!(reshoved.replacements.iter().filter(|r| r.track == rail_a).count(), 1, "no duplicate rail_a entries");
    commit(&mut s, &reshove_req, &reshoved);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);

    // Simultaneous moved via + ordinary displaced rail: move via in ShoveVias while carrying rail_a,
    // then continue in both Shove and ShoveVias and verify all displacements survive and commit.
    let via_leg = Request { head: p(40, -22), target: p(80, -22), replacements: plan1.replacements.clone(), mode: Mode::ShoveVias, ..request(&s) };
    let via_plan = s.plan_route(&query(&s), &via_leg, MAX_BUDGET, &|| false).unwrap();
    assert_eq!(via_plan.outcome, Outcome::Reached, "{via_plan:?}");
    assert_eq!(via_plan.via_moves.len(), 1, "{via_plan:?}");
    assert_eq!(via_plan.via_moves[0].via, via);
    assert_ne!(via_plan.via_moves[0].at, via_at);
    assert_eq!(via_plan.replacements.iter().find(|r| r.track == rail_a), Some(&repl_a), "ShoveVias must retain prior rail_a");
    for follower in &followers {
        assert!(via_plan.replacements.iter().any(|r| r.track == follower.id), "moved via follower missing");
    }
    let fixed_via: Vec<FixedCopper> =
        via_plan.points.windows(2).map(|w| FixedCopper::Segment { start: w[0], end: w[1], layer: layers[0], width_nm: 250_000 }).collect();
    let via_head = *via_plan.points.last().unwrap();

    for mode in [Mode::Shove, Mode::ShoveVias] {
        let cont = Request {
            head: via_head,
            target: p(95, -22),
            origin: Some((p(40, -22), layers[0])),
            fixed: fixed_via.clone(),
            replacements: via_plan.replacements.clone(),
            via_moves: via_plan.via_moves.clone(),
            mode,
            ..request(&s)
        };
        let cont_plan = s.plan_route(&query(&s), &cont, MAX_BUDGET, &|| false).unwrap();
        assert_eq!(cont_plan.outcome, Outcome::Reached, "{mode:?}: {cont_plan:?}");
        assert_eq!(cont_plan.via_moves, via_plan.via_moves, "{mode:?} must keep prior via move");
        assert_eq!(cont_plan.replacements, via_plan.replacements, "{mode:?} must keep both via followers and rail_a");
        let ids: BTreeSet<Uuid> = cont_plan.replacements.iter().map(|r| r.track).collect();
        assert_eq!(ids.len(), cont_plan.replacements.len());
        commit(&mut s, &cont, &cont_plan);
        assert_eq!(view(&s).check_design(crate::board::drc::Rules::default()).violations.len(), before_drc);
        s.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }
}
