use super::*;

#[test]
fn voltage_drop_pin_voltage_pairs_each_endpoint() {
    let sink = sink_voltage(5., 0.12, 0.25);
    assert_eq!(sink["optimistic"], json!({"value":"4.88","unit":"V"}));
    assert_eq!(sink["pessimistic"], json!({"value":"4.75","unit":"V"}));
}

/// Relative tolerance for the hand-derived expected values. It covers the
/// rounding of a manual derivation while still catching a wrong constant
/// or exponent, which shifts results far more than half a percent.
const TOLERANCE: f64 = 0.005;

/// Compare a calculated capacity with a value derived by hand from the
/// published relationship, using nanometre-to-mil conversion of
/// 1 mil = 25 400 nm.
fn close(actual: f64, expected: f64) -> bool {
    (actual - expected).abs() <= expected.abs() * TOLERANCE
}

/// Exercise the report independently of the solver: a branch can carry more
/// current relative to capacity in the thick-plating run than in the thin one.
#[test]
fn via_utilization_keeps_the_plating_run_in_rows_and_findings() {
    use voltage_drop::graph::{EdgeKind, GraphEdge, RoutedGraph};

    let object = Uuid::from_u128(1);
    let graph = RoutedGraph {
        node_count: 2,
        edges: vec![GraphEdge {
            from: 0,
            to: 1,
            pessimistic_ohm: 0.002,
            optimistic_ohm: 0.001,
            object,
            kind: EdgeKind::ViaBarrel,
            layer: Uuid::from_u128(2),
            barrel_to: Some(Uuid::from_u128(3)),
        }],
        pads: BTreeMap::new(),
        via_drills_nm: BTreeMap::from([(object, 300_000)]),
        refusals: vec![],
        reasons: vec![],
    };
    let voltage_drop::BarrelCapacity::Range { pessimistic_a, optimistic_a } = voltage_drop::via_barrel_capacity_bounds_a(300_000, 10.0) else {
        panic!("expected a feasible barrel");
    };
    let flow = |amps| voltage_drop::Flow { edge_currents_a: vec![amps], load_drops_v: vec![], has_cycle: false };
    for (ratio, status) in [(0.8, "straddles"), (1.1, "exceeded")] {
        let (rows, findings) = build_via_current_table(&graph, &flow(pessimistic_a * ratio), &flow(optimistic_a * 1.5), 10.0, [0, 1]);
        assert_eq!(rows[0]["status"], status);
        let utilization = &rows[0]["utilization"];
        assert!(close(utilization["optimistic"].as_f64().unwrap(), 1.5));
        assert!(close(utilization["pessimistic"].as_f64().unwrap(), ratio));
        assert_eq!(&findings[0]["detail"]["utilization"], utilization);
        assert!(findings[0]["message"].as_str().unwrap().contains("150% of optimistic"));
    }
}

#[test]
fn mixed_plating_can_overload_a_via_below_limit_in_both_uniform_scenarios() {
    use voltage_drop::graph::{EdgeKind, GraphEdge, RoutedGraph};
    use voltage_drop::{Barrel, BarrelCapacity, Load, NetworkEdge, solve_network};

    let [small, large, top, bottom] = [1, 2, 3, 4].map(Uuid::from_u128);
    let drills = BTreeMap::from([(small, 300_000), (large, 1_260_000)]);
    let mut edges = Vec::new();
    for (&object, &drill) in &drills {
        let Barrel::Range { pessimistic_ohm, optimistic_ohm } = voltage_drop::via_barrel_bounds_ohm(drill, 1_600_000, 10.) else {
            panic!("expected a feasible barrel");
        };
        edges.push(GraphEdge {
            from: 0,
            to: 1,
            object,
            kind: EdgeKind::ViaBarrel,
            layer: top,
            barrel_to: Some(bottom),
            pessimistic_ohm,
            optimistic_ohm,
        });
    }
    let graph = RoutedGraph { node_count: 2, edges, pads: BTreeMap::new(), via_drills_nm: drills, refusals: vec![], reasons: vec![] };
    let BarrelCapacity::Range { pessimistic_a, optimistic_a } = voltage_drop::via_barrel_capacity_bounds_a(300_000, 10.) else {
        panic!("expected a feasible barrel");
    };
    // At 20 µm the small via carries 1/5 of the total. Set it just below its limit.
    let solve = |small_thick: bool, large_thick: bool, ratio: f64| {
        let mut branches = Vec::new();
        for (edge, thick) in graph.edges.iter().zip([small_thick, large_thick]) {
            let resistance_ohm = if thick { edge.optimistic_ohm } else { edge.pessimistic_ohm };
            branches.push(NetworkEdge { from: 0, to: 1, is_via: true, resistance_ohm });
        }
        solve_network(2, &branches, 0, &[Load { node: 1, current_a: 5. * pessimistic_a * ratio }]).unwrap()
    };
    assert!(solve(true, false, 0.99).edge_currents_a[0] > optimistic_a);
    for (ratio, status) in [(0.99, "no_observed_overload"), (1.1, "over_one_scenario"), (2., "over_both_scenarios")] {
        let thin = solve(false, false, ratio);
        let thick = solve(true, true, ratio);
        let (rows, findings) = build_via_current_table(&graph, &thin, &thick, 10., [0, 1]);
        let row = rows.iter().find(|row| row["object"] == json!(small)).unwrap();
        assert_eq!(row["status"], status);
        let finding = findings.iter().find(|f| f["items"][0] == json!(small));
        if ratio < 1. {
            assert!(finding.is_none());
        } else {
            let finding = finding.unwrap();
            assert_eq!(finding["detail"]["status"], status);
            assert!(finding["message"].as_str().unwrap().contains("scenario"));
        }
    }
}

#[test]
fn unloaded_inner_stub_preserves_parallel_share_but_a_load_splits_the_transition() {
    use voltage_drop::graph::{EdgeKind, GraphEdge, RoutedGraph};
    let [via, other, stub, top, inner, bottom] = [1, 2, 3, 4, 5, 6].map(Uuid::from_u128);
    let edge = |object, from, to, layer, barrel_to: Option<Uuid>| GraphEdge {
        from,
        to,
        object,
        kind: if barrel_to.is_some() { EdgeKind::ViaBarrel } else { EdgeKind::Track },
        layer,
        barrel_to,
        pessimistic_ohm: 1.,
        optimistic_ohm: 0.6,
    };
    let graph = RoutedGraph {
        node_count: 4,
        edges: vec![
            edge(stub, 1, 3, inner, None),
            edge(via, 0, 1, top, Some(inner)),
            edge(via, 1, 2, inner, Some(bottom)),
            edge(other, 0, 2, top, Some(bottom)),
        ],
        pads: BTreeMap::new(),
        via_drills_nm: BTreeMap::from([(via, 300_000), (other, 300_000)]),
        refusals: vec![],
        reasons: vec![],
    };
    let flow = |tap| voltage_drop::Flow { edge_currents_a: vec![tap, 1. + tap, 1., 2.], load_drops_v: vec![], has_cycle: true };
    let table = |tap| {
        let loads = [voltage_drop::Load { node: 2, current_a: 3. }, voltage_drop::Load { node: 3, current_a: tap }];
        build_via_current_table(&graph, &flow(tap), &flow(tap), 10., share_terminals(0, &loads))
    };
    let (rows, _) = table(0.);
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert_eq!(row["parallel_vias"], 2);
        assert_eq!(row["from_layer"], json!(top));
        assert_eq!(row["to_layer"], json!(bottom));
        let expected = if row["object"] == json!(via) { 1. / 3. } else { 2. / 3. };
        for run in ["optimistic", "pessimistic"] {
            assert!(close(row["share"][run].as_f64().unwrap(), expected));
        }
    }
    let (rows, _) = table(9.);
    let tapped = rows.iter().find(|row| row["object"] == json!(via)).unwrap();
    assert_eq!(tapped["parallel_vias"], 1);
    assert_eq!(tapped["to_layer"], json!(inner));
    assert_eq!(tapped["status"], "over_both_scenarios");
}

/// The middle contact feeds both ends. Two lower barrels compete with a
/// fixed-resistance bypass, so only the thick run peaks on the lower segment.
#[test]
fn via_peak_moves_between_transitions_with_plating() {
    use voltage_drop::graph::{EdgeKind, GraphEdge, RoutedGraph};
    use voltage_drop::{Load, NetworkEdge, solve_network};

    let via = Uuid::from_u128(1);
    let other = Uuid::from_u128(2);
    let layers = [3, 4, 5].map(Uuid::from_u128);
    let barrel = |object, from: usize, to: usize| GraphEdge {
        from,
        to,
        object,
        kind: EdgeKind::ViaBarrel,
        layer: layers[from],
        barrel_to: Some(layers[to]),
        pessimistic_ohm: 1.,
        optimistic_ohm: 20. * 320. / (35. * 335.),
    };
    let graph = RoutedGraph {
        node_count: 3,
        edges: vec![
            barrel(via, 0, 1),
            barrel(via, 1, 2),
            barrel(other, 1, 2),
            GraphEdge {
                from: 1,
                to: 2,
                object: Uuid::from_u128(6),
                kind: EdgeKind::Track,
                layer: layers[1],
                barrel_to: None,
                pessimistic_ohm: 0.5,
                optimistic_ohm: 0.5,
            },
        ],
        pads: BTreeMap::new(),
        via_drills_nm: BTreeMap::from([(via, 300_000), (other, 300_000)]),
        refusals: vec![],
        reasons: vec![],
    };
    let solve = |thin: bool| {
        let edges: Vec<_> = graph
            .edges
            .iter()
            .map(|edge| NetworkEdge {
                from: edge.from,
                to: edge.to,
                is_via: edge.kind == EdgeKind::ViaBarrel,
                resistance_ohm: if thin { edge.pessimistic_ohm } else { edge.optimistic_ohm },
            })
            .collect();
        solve_network(3, &edges, 1, &[Load { node: 0, current_a: 1.98 }, Load { node: 2, current_a: 7.8 }]).unwrap()
    };
    let (rows, findings) = build_via_current_table(&graph, &solve(true), &solve(false), 10., [0, 1, 2]);
    let row = rows.iter().find(|row| row["object"] == json!(via)).unwrap();
    assert_eq!(row["status"], "over_both_scenarios");
    assert_eq!(row["from_layer"], json!(layers[0]));
    assert_eq!(row["parallel_vias"], 1);
    assert_eq!(row["optimistic_transition"], json!({"from_layer": layers[1], "to_layer": layers[2], "parallel_vias": 2}));
    assert_eq!(row["share"], json!({"optimistic": 0.5, "pessimistic": 1.0}));
    let detail = &findings.iter().find(|f| f["items"][0] == json!(via)).unwrap()["detail"];
    assert!(close(detail["current_a"]["pessimistic"].as_f64().unwrap(), 1.98));
    assert!(close(detail["current_a"]["optimistic"].as_f64().unwrap(), 2.5229));
    assert_eq!(detail["optimistic_transition"], row["optimistic_transition"]);
}

/// Equal barrels in series with unequal tracks push more current through
/// the shorter track as plating thickens. Its optimistic drop is larger.
#[test]
fn unequal_track_paths_keep_each_edge_drop_with_its_current() {
    use voltage_drop::graph::{EdgeKind, GraphEdge};
    use voltage_drop::{Load, NetworkEdge, solve_network};

    let track = GraphEdge {
        from: 0,
        to: 1,
        object: Uuid::from_u128(1),
        kind: EdgeKind::Track,
        layer: Uuid::from_u128(2),
        barrel_to: None,
        pessimistic_ohm: 0.002,
        optimistic_ohm: 0.002,
    };
    let solve = |barrel| {
        let edges = [
            NetworkEdge { from: 0, to: 1, resistance_ohm: 0.002, is_via: false },
            NetworkEdge { from: 0, to: 2, resistance_ohm: 0.004, is_via: false },
            NetworkEdge { from: 1, to: 3, resistance_ohm: barrel, is_via: true },
            NetworkEdge { from: 2, to: 3, resistance_ohm: barrel, is_via: true },
        ];
        solve_network(4, &edges, 0, &[Load { node: 3, current_a: 1. }]).unwrap().edge_currents_a[0]
    };
    let row = edge_row(&track, solve(0.002), solve(0.001));
    for (run, expected) in [("pessimistic", 0.6), ("optimistic", 0.625)] {
        let value = |field: &str| row[field][run]["value"].as_str().unwrap().parse::<f64>().unwrap();
        assert!((value("current_a") - expected).abs() < 1e-12);
        assert!((value("drop_v") - expected * 0.002).abs() < 1e-12);
    }
}

/// A 0.5 mm wide, 35 µm thick outer trace at a 10 K rise carries about
/// 1.447 A: area ≈ 27.125 mil², 10^0.44 ≈ 2.7542, 27.125^0.725 ≈ 10.945.
#[test]
fn outer_half_millimetre_one_ounce_at_ten_kelvin() {
    let capacity = ipc2221_capacity_a(500_000, 35_000, 10., CopperClass::Outer);
    assert!(close(capacity, 1.4470), "capacity was {capacity}");
}

/// Inner copper uses the halved constant, so the same cross-section
/// carries half the current.
#[test]
fn inner_layer_halves_capacity() {
    let capacity = ipc2221_capacity_a(500_000, 35_000, 10., CopperClass::Inner);
    assert!(close(capacity, 0.7235), "capacity was {capacity}");
}

/// The same 27.125 mil² area from a 0.25 mm wide, 70 µm thick trace at a
/// 20 K rise carries about 1.963 A: 20^0.44 ≈ 3.7364.
#[test]
fn doubled_rise_raises_capacity() {
    let capacity = ipc2221_capacity_a(250_000, 70_000, 20., CopperClass::Outer);
    assert!(close(capacity, 1.9628), "capacity was {capacity}");
}

/// A 1 mm wide, 35 µm thick outer trace at a 10 K rise carries about
/// 2.392 A: doubling the width doubles the area but scales capacity by
/// 2^0.725 ≈ 1.653, not by two.
#[test]
fn doubled_width_scales_sublinearly() {
    let capacity = ipc2221_capacity_a(1_000_000, 35_000, 10., CopperClass::Outer);
    assert!(close(capacity, 2.3915), "capacity was {capacity}");
}

/// A request exactly equal to the calculated capacity stays within it.
#[test]
fn request_at_capacity_is_within() {
    let capacity = ipc2221_capacity_a(500_000, 35_000, 10., CopperClass::Outer);
    let evaluation = evaluate(500_000, Some(35_000), 10., CopperClass::Outer, capacity);
    assert_eq!(evaluation.status, SegmentStatus::Within);
    assert_eq!(evaluation.thickness_nm, Some(35_000));
    let reported = evaluation.capacity_a.unwrap();
    assert!(close(reported, capacity));
}

/// A request above the calculated capacity is exceeded, and the reported
/// capacity names the value it was exceeded by.
#[test]
fn request_above_capacity_is_exceeded() {
    let evaluation = evaluate(500_000, Some(35_000), 10., CopperClass::Outer, 2.0);
    assert_eq!(evaluation.status, SegmentStatus::Exceeded);
    assert!(close(evaluation.capacity_a.unwrap(), 1.4470));
}

/// An unspecified or non-positive thickness reports unknown with no
/// capacity value, never a pass.
#[test]
fn unknown_or_implausible_thickness_is_unknown() {
    for thickness in [None, Some(0), Some(-35_000)] {
        let evaluation = evaluate(500_000, thickness, 10., CopperClass::Outer, 0.001);
        assert_eq!(evaluation.status, SegmentStatus::UnknownThickness, "thickness {thickness:?}");
        assert_eq!(evaluation.capacity_a, None);
        assert_eq!(evaluation.thickness_nm, None);
    }
}

/// Command-level fixture: one track routed between two same-net pads, so the
/// addressed net's island carries exactly that track.
pub(crate) mod command {
    use super::super::*;
    use super::close;
    use crate::{
        ADD_TRACKS,
        board::track::tests::{copper_layers, routed_fixture, view},
        nets::State,
    };
    use serde_json::json;

    /// Route one 0.2 mm track from a placed pad into free space, and return
    /// the session with the routed board in place. The track attaches to its
    /// pad's net, which is then the one net whose report covers it.
    fn routed_net() -> crate::Session {
        let mut session = routed_fixture();
        let board = view(&session).target.board;
        let layer = copper_layers(&session)[0];
        {
            // Give both copper strata a finished 35 µm nominal thickness through the
            // shared setup command, mirroring how the editor's preset chooser does it.
            let project = session.project().unwrap();
            let mut setup = serde_json::to_value(project.board.setup.as_ref().unwrap()).unwrap();
            for stratum in setup["stackup"]["strata"].as_array_mut().unwrap() {
                if stratum["kind"] == "copper" {
                    stratum["thickness_nm"] = json!(35_000);
                    stratum["thickness_basis"] = json!("nominal");
                }
            }
            if setup["stackup"].get("layer_groups").is_none() {
                setup["stackup"]["layer_groups"] = json!([]);
            }
            session.apply(crate::SET_BOARD_SETUP, &json!({"board":board,"setup":setup,"expected_revision":session.revision()})).unwrap();
        }
        let board_view = view(&session);
        let start = board_view
            .footprints()
            .flat_map(|footprint| footprint.pads.into_iter())
            .find(|pad| pad.net_membership.is_some())
            .expect("the fixture places pads on connected nets")
            .center;
        let end = crate::schematic::Point { x_nm: start.x_nm, y_nm: start.y_nm - 3_000_000 };
        session
            .apply(ADD_TRACKS, &json!({"board":board,"layer":layer,"points":[start,end],"width_nm":200_000,"expected_revision":session.revision()}))
            .unwrap();
        session
    }

    /// Find the one active net whose capacity report covers routed tracks.
    fn query(session: &mut crate::Session, current: &str) -> serde_json::Value {
        let targets: Vec<_> = {
            let project = session.project().unwrap();
            let scope = project.net_scope();
            project
                .net_registry
                .records
                .iter()
                .filter(|record| matches!(record.state, State::Active {}))
                .map(|record| json!({"kind":"persistent","project":project.id,"scope":scope,"net":record.id}))
                .collect()
        };
        let mut found = None;
        for target in targets {
            let params = json!({
                "target":target,
                "current":{"value":current,"unit":"A"},
                "temperature_rise":{"value":"10","unit":"K"}
            });
            let Ok(reply) = session.execute(TRACK_CAPACITY, &params) else { continue };
            if !reply["track_capacity"]["segments"].as_array().is_some_and(Vec::is_empty) {
                found = Some(reply);
                break;
            }
        }
        found.expect("one net carries the routed track")
    }

    /// The command reports the routed track's width, the stackup's finished
    /// thickness, the outer class and a capacity matching the formula.
    #[test]
    fn reports_capacity_for_a_routed_net() {
        let mut session = routed_net();
        let before = crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
        let reply = query(&mut session, "0.5");
        let after = crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
        assert_eq!(before, after);
        let report = &reply["track_capacity"];
        let segments = report["segments"].as_array().unwrap();
        assert_eq!(segments.len(), 1);
        let segment = &segments[0];
        assert_eq!(segment["width_nm"], json!(200_000));
        assert_eq!(segment["thickness_nm"], json!(35_000));
        assert_eq!(segment["thickness_basis"], json!("nominal"));
        assert_eq!(segment["layer_class"], json!("outer"));
        assert_eq!(segment["status"], json!("within"));
        // 0.2 mm × 35 µm outer copper at a 10 K rise carries about 0.7446 A.
        let capacity: f64 = segment["capacity"]["value"].as_str().unwrap().parse().unwrap();
        assert!(close(capacity, 0.7446), "capacity was {capacity}");
        assert_eq!(segment["capacity"]["unit"], "A");
        assert!(report["findings"].as_array().unwrap().is_empty());
        assert_eq!(reply["revision"], json!(session.revision()));
        assert_eq!(report["version"], 1);
        assert_eq!(report["requested_current"]["provenance"], "request");
        assert_eq!(report["temperature_rise"]["provenance"], "request");
        assert!(!report["method"]["sources"].as_array().unwrap().is_empty());
        assert_eq!(report["segment_total"], 1);
        assert_eq!(report["segments_omitted"], 0);
        assert_eq!(report["finding_total"], 0);
        assert_eq!(report["findings_omitted"], 0);
    }

    /// Invented values exercise chart selection, exact comparison and the read-only command path.
    #[test]
    fn ipc2152_chart_uses_only_supplied_coverage() {
        let mut session = routed_net();
        let before = crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
        let default = query(&mut session, "1");
        let mut params = json!({
            "target":default["track_capacity"]["net"]["target"], "current":{"value":"1","unit":"A"},
            "temperature_rise":{"value":"10","unit":"K"}, "method":{"name":"ipc2221_v1"}
        });
        assert_eq!(session.execute(TRACK_CAPACITY, &params).unwrap(), default);
        params["method"] = json!({"name":"ipc2152_v1"});
        assert!(session.execute(TRACK_CAPACITY, &params).unwrap_err().to_string().contains("chart_file"));
        params["method"]["chart_file"] = json!({"source":"invented", "rise_k":"10", "rows":[
            {"layer_class":"outer","thickness_nm":35000,"width_nm":210000,"capacity_a":"2.123"},
            {"layer_class":"outer","thickness_nm":35000,"width_nm":190000,"capacity_a":"1"}
        ]});
        let reply = session.execute(TRACK_CAPACITY, &params).unwrap();
        let report = &reply["track_capacity"];
        assert_eq!(report["method"]["name"], "ipc2152_v1");
        assert_eq!(report["method"]["sources"], json!(["invented"]));
        assert_eq!(report["segments"][0]["capacity"]["value"], "1");
        assert_eq!(report["segments"][0]["status"], "within");
        params["current"]["value"] = json!("1.000000000000000001");
        let reply = session.execute(TRACK_CAPACITY, &params).unwrap();
        assert_eq!(reply["track_capacity"]["segments"][0]["status"], "exceeded");
        assert_eq!(reply["track_capacity"]["finding_total"], 1);
        assert_eq!(
            reply["track_capacity"]["findings"][0]["message"],
            "Requested 1.000000000000000001 A exceeds the 1 A user-supplied IPC-2152 chart capacity of a routed track."
        );
        for (key, value) in [("layer_class", json!("inner")), ("thickness_nm", json!(12345)), ("width_nm", json!(199999))] {
            let mut uncovered = params.clone();
            uncovered["method"]["chart_file"]["rows"][0][key] = value;
            let reply = session.execute(TRACK_CAPACITY, &uncovered).unwrap();
            let segment = &reply["track_capacity"]["segments"][0];
            assert_eq!(segment["status"], "outside_chart");
            assert!(segment["capacity"].is_null());
        }
        for (key, value) in [("capacity_a", json!("0")), ("capacity_a", json!("0.9")), ("width_nm", json!(190000)), ("layer_class", json!("other"))] {
            let mut invalid = params.clone();
            invalid["method"]["chart_file"]["rows"][0][key] = value;
            assert!(session.execute(TRACK_CAPACITY, &invalid).is_err());
        }
        params["method"]["chart_file"]["rise_k"] = json!("10.000000000000000001");
        assert!(session.execute(TRACK_CAPACITY, &params).is_err());
        assert_eq!(before, crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap());
    }

    /// A current above the capacity produces an exceeded status and one
    /// finding that names the segment.
    #[test]
    fn current_above_capacity_is_exceeded_with_a_finding() {
        let mut session = routed_net();
        let reply = query(&mut session, "1");
        let report = &reply["track_capacity"];
        let segment = &report["segments"].as_array().unwrap()[0];
        assert_eq!(segment["status"], json!("exceeded"));
        let findings = report["findings"].as_array().unwrap();
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0]["kind"], json!("track_capacity"));
        assert_eq!(findings[0]["items"][0], segment["id"]);
        // The default method keeps its original wording: the requested current and a four-decimal capacity.
        let capacity: f64 = segment["capacity"]["value"].as_str().unwrap().parse().unwrap();
        assert_eq!(findings[0]["message"], format!("Requested 1 A exceeds the {capacity:.4} A IPC-2221 capacity of a routed track."));
        let detail = &findings[0]["detail"];
        assert_eq!(detail["capacity"]["unit"], json!("A"));
        assert_eq!(detail["layer_class"], json!("outer"));
        assert_eq!(report["finding_total"], 1);
        assert_eq!(report["findings_omitted"], 0);
    }

    /// The query refuses a foreign unit spelling and leaves nothing changed.
    #[test]
    fn refuses_non_base_units() {
        let mut session = routed_net();
        let params = {
            let project = session.project().unwrap();
            let record = project.net_registry.records.iter().find(|record| matches!(record.state, State::Active {})).unwrap();
            json!({
                "target":{"kind":"persistent","project":project.id,"scope":project.net_scope(),"net":record.id},
                "current":{"value":"500","unit":"mA"},
                "temperature_rise":{"value":"10","unit":"K"}
            })
        };
        assert!(session.execute(TRACK_CAPACITY, &params).is_err());
    }

    /// Arc tracks on the same net are evaluated too: capacity depends only on the
    /// cross-section, and the copper presentation accounts for circular arcs, so
    /// boards with arcs stay analyzable.
    #[test]
    fn arc_tracks_on_the_net_are_evaluated() {
        let mut session = routed_net();
        let board = view(&session).target.board;
        let layer = copper_layers(&session)[0];
        let (x, y) = {
            let board_view = view(&session);
            let pad = board_view.footprints().flat_map(|footprint| footprint.pads.into_iter()).find(|pad| pad.net_membership.is_some()).unwrap();
            (pad.center.x_nm, pad.center.y_nm)
        };
        let arc = json!({
            "id": uuid::Uuid::from_u128(0x72636170_0000_4000_8000_000000000001),
            "layer": layer,
            "width_nm": 300_000,
            "center": {"x_nm": x + 1_000_000, "y_nm": y},
            "start": {"x_nm": x, "y_nm": y},
            "end": {"x_nm": x + 2_000_000, "y_nm": y},
            "direction": "clockwise"
        });
        session.apply(crate::board::arc::SET_ARCS, &json!({"board":board,"arcs":[arc],"expected_revision":session.revision()})).unwrap();
        let reply = query(&mut session, "0.5");
        let segments = reply["track_capacity"]["segments"].as_array().unwrap();
        assert_eq!(segments.len(), 2);
        let widths: Vec<_> = segments.iter().map(|segment| segment["width_nm"].as_i64().unwrap()).collect();
        assert!(widths.contains(&200_000) && widths.contains(&300_000), "widths were {widths:?}");
        for segment in segments {
            assert_eq!(segment["status"], "within");
            assert_eq!(segment["thickness_nm"], json!(35_000));
        }
        // The 0.3 mm arc carries about 0.9989 A, distinct from the 0.2 mm track.
        let arc_segment = segments.iter().find(|segment| segment["width_nm"] == json!(300_000)).unwrap();
        let capacity: f64 = arc_segment["capacity"]["value"].as_str().unwrap().parse().unwrap();
        assert!(close(capacity, 0.9989), "capacity was {capacity}");
    }

    /// The reply names the net it analyzed. With two routed nets, each query
    /// reports its own net's registry name, so a mismatched index cannot pass
    /// silently by returning the other net's segments.
    #[test]
    fn reply_names_the_addressed_net() {
        let mut session = routed_net();
        let board = view(&session).target.board;
        let layer = copper_layers(&session)[0];
        {
            // Route a second track from a pad on a different net.
            let board_view = view(&session);
            let first = board_view.footprints().flat_map(|footprint| footprint.pads.into_iter()).find(|pad| pad.net_membership.is_some()).unwrap();
            let other = board_view
                .footprints()
                .flat_map(|footprint| footprint.pads.into_iter())
                .find(|pad| pad.net_membership.is_some_and(|membership| Some(membership) != first.net_membership))
                .unwrap();
            let end = crate::schematic::Point { x_nm: other.center.x_nm, y_nm: other.center.y_nm - 3_000_000 };
            session
                .apply(
                    crate::ADD_TRACKS,
                    &json!({"board":board,"layer":layer,"points":[other.center,end],"width_nm":200_000,"expected_revision":session.revision()}),
                )
                .unwrap();
        }
        let names: std::collections::BTreeMap<uuid::Uuid, String> = {
            let project = session.project().unwrap();
            project.inspect_net_registry().unwrap()["nets"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|net| net["id"].is_string())
                .map(|net| (serde_json::from_value(net["id"].clone()).unwrap(), net["name"].as_str().unwrap().to_owned()))
                .collect()
        };
        let targets: Vec<_> = {
            let project = session.project().unwrap();
            let scope = project.net_scope();
            project
                .net_registry
                .records
                .iter()
                .filter(|record| matches!(record.state, State::Active {}))
                .map(|record| json!({"kind":"persistent","project":project.id,"scope":scope,"net":record.id}))
                .collect()
        };
        let mut analyzed = 0;
        for target in targets {
            let net: uuid::Uuid = serde_json::from_value(target["net"].clone()).unwrap();
            let params = json!({
                "target":target,
                "current":{"value":"0.5","unit":"A"},
                "temperature_rise":{"value":"10","unit":"K"}
            });
            let Ok(reply) = session.execute(TRACK_CAPACITY, &params) else { continue };
            let segments = reply["track_capacity"]["segments"].as_array().unwrap();
            if segments.is_empty() {
                continue;
            }
            analyzed += 1;
            assert_eq!(reply["track_capacity"]["net"]["name"], json!(names[&net]), "the reply for {net} named another net");
        }
        assert_eq!(analyzed, 2, "both routed nets must report segments");
    }

    /// Machine-readable capacities carry the computed value at full round-trip
    /// precision, so a near-threshold exceeded result never reports a capacity that
    /// reads back equal to the request; the human message keeps its four decimals.
    #[test]
    fn machine_capacities_carry_full_precision() {
        let mut session = routed_net();
        // 0.7447 A sits just above the 0.2 mm track's 0.7446093 A capacity.
        let reply = query(&mut session, "0.7447");
        let report = &reply["track_capacity"];
        let segment = &report["segments"].as_array().unwrap()[0];
        assert_eq!(segment["status"], json!("exceeded"));
        let text = segment["capacity"]["value"].as_str().unwrap();
        let parsed: f64 = text.parse().unwrap();
        assert!((parsed - 0.7446092505049391).abs() < 1e-9, "capacity was {parsed}");
        assert_eq!(format!("{parsed}"), text, "the capacity text must round-trip");
        let finding = &report["findings"].as_array().unwrap()[0];
        let finding_text = finding["detail"]["capacity"]["value"].as_str().unwrap();
        let finding_parsed: f64 = finding_text.parse().unwrap();
        assert!((finding_parsed - 0.7446092505049391).abs() < 1e-9, "finding capacity was {finding_parsed}");
        assert_eq!(finding["message"], "Requested 0.7447 A exceeds the 0.7446 A IPC-2221 capacity of a routed track.");
    }

    /// A board with active teardrops refuses the analysis: the copper presentation
    /// cannot resolve them. The gate once survived an upstream merge only by manual
    /// inspection, so it is pinned here.
    #[test]
    fn teardrop_boards_are_refused() {
        use crate::board::teardrop::{EDIT_TEARDROPS, Length, Parameters, Record};
        let mut session = routed_net();
        let board = view(&session).target.board;
        let layer = copper_layers(&session)[0];
        // Teardrops require a closed Board Outline, which the routed fixture lacks.
        let edge = view(&session).layers().into_iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id;
        session
            .apply(
                crate::ADD_DRAWING,
                &json!({"layer":edge,"points":[
                    {"x_nm":-20_000_000,"y_nm":-20_000_000},{"x_nm":20_000_000,"y_nm":-20_000_000},
                    {"x_nm":20_000_000,"y_nm":20_000_000},{"x_nm":-20_000_000,"y_nm":20_000_000}],
                    "closed":true,"expected_revision":session.revision()}),
            )
            .unwrap();
        let at = crate::schematic::Point { x_nm: 0, y_nm: 10_000_000 };
        let end = crate::schematic::Point { x_nm: 600_000, y_nm: 10_000_000 };
        session
            .apply(crate::ADD_VIA, &json!({"at":at,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":session.revision()}))
            .unwrap();
        session
            .apply(crate::ADD_TRACKS, &json!({"layer":layer,"points":[at,end],"width_nm":100_000,"expected_revision":session.revision()}))
            .unwrap();
        let (via, track) = {
            let board_view = view(&session);
            let via = board_view.vias().iter().find(|via| via.at == at).unwrap().id;
            let track = board_view.tracks().iter().find(|track| track.start == at).unwrap().id;
            (via, track)
        };
        let record = Record {
            id: uuid::Uuid::from_u128(0x74656172_0000_4000_8000_000000000001),
            via,
            track,
            parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None },
        };
        session
            .apply(
                EDIT_TEARDROPS,
                &json!({"board":board,"expected_revision":session.revision(),
                    "edits":{"add":[serde_json::to_value(record).unwrap()],"remove":[]}}),
            )
            .unwrap();
        // The copper-geometry gate refuses before any target resolution.
        let target = {
            let project = session.project().unwrap();
            json!({"kind":"persistent","project":project.id,"scope":project.net_scope(),"net":uuid::Uuid::from_u128(9)})
        };
        let error = session
            .execute(TRACK_CAPACITY, &json!({"target":target,"current":{"value":"1","unit":"A"},"temperature_rise":{"value":"10","unit":"K"}}))
            .unwrap_err();
        assert!(error.to_string().contains("teardrops are stored but unsupported"), "error was {error}");
    }

    /// A net with more rows than the shared listing budget reports totals and omitted
    /// counts instead of an oversized reply.
    #[test]
    fn oversized_nets_report_totals_and_omissions() {
        let mut session = routed_net();
        let board = view(&session).target.board;
        let layer = copper_layers(&session)[0];
        let (x, y) = {
            let board_view = view(&session);
            let pad = board_view.footprints().flat_map(|footprint| footprint.pads.into_iter()).find(|pad| pad.net_membership.is_some()).unwrap();
            (pad.center.x_nm, pad.center.y_nm)
        };
        for index in 0..501 {
            let end = crate::schematic::Point { x_nm: x + (index % 3) as i64 * 254_000 - 254_000, y_nm: y - 3_000_000 - index as i64 * 300 };
            session
                .apply(
                    crate::ADD_TRACKS,
                    &json!({"board":board,"layer":layer,"points":[{"x_nm":x,"y_nm":y},end],"width_nm":200_000,"expected_revision":session.revision()}),
                )
                .unwrap();
        }
        // 1 A exceeds the 0.7446 A capacity of every 0.2 mm segment, so all 501 rows
        // are findings too and both lists draw from the shared budget.
        let reply = query(&mut session, "1");
        let report = &reply["track_capacity"];
        assert_eq!(report["segment_total"], 502);
        assert_eq!(report["finding_total"], 502);
        assert_eq!(report["segments"].as_array().unwrap().len(), 500);
        assert_eq!(report["findings"].as_array().unwrap().len(), 500);
        assert_eq!(report["segments_omitted"], 2);
        assert_eq!(report["findings_omitted"], 2);
    }

    /// Commands and fixtures for the voltage-drop analysis. All copper enters
    /// through the shared commands; thicknesses come from the setup command.
    pub(crate) mod drop_command {
        use crate::{
            ADD_TRACKS, REFILL_ZONES, SET_BOARD_SETUP,
            board::{
                power::{TRACK_CAPACITY, VOLTAGE_DROP, resolve_net_membership},
                track::tests::{copper_layers, routed_fixture, view},
            },
            nets::{ClassTarget, State},
        };
        use serde_json::{Value, json};

        /// Both copper strata at 35 µm and the dielectric at 1.55 mm, so tracks and
        /// barrel distances are all known.
        pub(crate) fn known_thickness(session: &mut crate::Session, board: uuid::Uuid) {
            let project = session.project().unwrap();
            let mut setup = serde_json::to_value(project.board.setup.as_ref().unwrap()).unwrap();
            for stratum in setup["stackup"]["strata"].as_array_mut().unwrap() {
                if stratum["kind"] == "copper" {
                    stratum["thickness_nm"] = json!(35_000);
                    stratum["thickness_basis"] = json!("nominal");
                } else {
                    stratum["thickness_nm"] = json!(1_550_000);
                }
            }
            if setup["stackup"].get("layer_groups").is_none() {
                setup["stackup"]["layer_groups"] = json!([]);
            }
            session.apply(SET_BOARD_SETUP, &json!({"board":board,"setup":setup,"expected_revision":session.revision()})).unwrap();
        }

        /// The pads of the fixture's three-pad nets, sorted along x, with their
        /// membership, their persistent target and their centers.
        pub(crate) fn net_pads(session: &crate::Session) -> (usize, Vec<(i64, Value, crate::schematic::Point)>, Value) {
            let mut by_net: std::collections::BTreeMap<usize, Vec<(i64, Value, crate::schematic::Point)>> = std::collections::BTreeMap::new();
            for footprint in view(session).footprints() {
                for pad in footprint.pads {
                    if let Some(membership) = pad.net_membership {
                        by_net.entry(membership).or_default().push((pad.center.x_nm, json!({"footprint":footprint.id,"pad":pad.number}), pad.center));
                    }
                }
            }
            let (membership, mut pads) = by_net.into_iter().find(|(_, pads)| pads.len() >= 3).expect("the fixture places a three-pad net");
            pads.sort_by_key(|(x, _, _)| *x);
            let project = session.project().unwrap();
            let board_view = view(session);
            let record = project
                .net_registry
                .records
                .iter()
                .filter(|record| matches!(record.state, State::Active {}))
                .find(|record| {
                    let target = json!({"kind":"persistent","project":project.id,"scope":project.net_scope(),"net":record.id});
                    let parsed = ClassTarget::parse(&target).unwrap();
                    matches!(resolve_net_membership(project, board_view, &parsed), Ok((resolved, _)) if resolved == membership)
                })
                .expect("the pads belong to an active net");
            let target = json!({"kind":"persistent","project":project.id,"scope":project.net_scope(),"net":record.id});
            (membership, pads, target)
        }

        /// Route a U-shaped 0.2 mm path between the outer pads of the chosen net.
        pub(crate) fn routed_path() -> (crate::Session, Value, Value, Value, Value) {
            let mut session = routed_fixture();
            let board = view(&session).target.board;
            let layer = copper_layers(&session)[0];
            known_thickness(&mut session, board);
            let (membership, pads, target) = net_pads(&session);
            let (source, load, spare) = (pads[0].1.clone(), pads[2].1.clone(), pads[1].1.clone());
            let (a, b) = (pads[0].2, pads[2].2);
            let low = a.y_nm - 3_000_000;
            session
                .apply(
                    ADD_TRACKS,
                    &json!({"board":board,"layer":layer,"points":[
                        {"x_nm":a.x_nm,"y_nm":a.y_nm},{"x_nm":a.x_nm,"y_nm":low},
                        {"x_nm":b.x_nm,"y_nm":low},{"x_nm":b.x_nm,"y_nm":b.y_nm}],
                        "width_nm":200_000,"expected_revision":session.revision()}),
                )
                .unwrap();
            let _ = membership;
            (session, source, load, target, spare)
        }

        fn drop_query(session: &mut crate::Session, target: &Value, source: &Value, loads: &[(Value, &str)]) -> Result<Value, crate::CommandError> {
            let load_values: Vec<Value> = loads.iter().map(|(pad, current)| json!({"target":pad,"current":{"value":current,"unit":"A"}})).collect();
            session.execute(
                crate::board::power::VOLTAGE_DROP,
                &json!({"target":target,"source":source,"loads":load_values,
                    "temperature_rise":{"value":"10","unit":"K"},"max_drop":{"value":"0.01","unit":"V"}}),
            )
        }

        #[test]
        fn voltage_drop_source_is_local_and_overrides_only_dc_intent() {
            let (mut session, source, load, target, _) = routed_path();
            let request = json!({"target":target,"source":source,"loads":[{"target":load,"current":{"value":"0.5","unit":"A"}}],
                "temperature_rise":{"value":"10","unit":"K"}});
            let mut address = target.clone();
            address.as_object_mut().unwrap().remove("kind");
            for basis in [None, Some("peak_ac"), Some("dc")] {
                if let Some(basis) = basis {
                    let intent = json!({"working_voltage":{"magnitude":{"value":"5","unit":"V"},"basis":basis,"reference":{"kind":"earth"}}});
                    let args = json!({"version":1,"expected_revision":session.revision(),"target":{"kind":"net","address":address},"intent":intent});
                    session.apply(crate::nets::intent::SET, &args).unwrap();
                }
                let snapshot = session.snapshot().unwrap();
                let history = (session.revision(), session.undo.len(), session.redo.len());
                let baseline = session.execute(VOLTAGE_DROP, &request).unwrap();
                let report = &baseline["voltage_drop"];
                assert_eq!(report["status"], "calculated");
                if basis == Some("dc") {
                    assert_eq!(report["source_voltage"], json!({"value":"5","unit":"V","provenance":"net_intent"}));
                    assert_pin_voltage(report, 5.);
                } else {
                    assert!(report.get("source_voltage").is_none());
                    assert!(report["loads"][0].get("sink_voltage_v").is_none());
                }
                let mut trial = request.clone();
                trial["source_voltage"] = json!({"value":"0","unit":"V"});
                let mut result = session.execute(VOLTAGE_DROP, &trial).unwrap();
                let report = &mut result["voltage_drop"];
                assert_eq!(report["source_voltage"]["provenance"], "request");
                assert_pin_voltage(report, 0.);
                if basis != Some("dc") {
                    report.as_object_mut().unwrap().remove("source_voltage");
                    report["loads"][0].as_object_mut().unwrap().remove("sink_voltage_v");
                    assert_eq!(serde_json::to_vec(&result).unwrap(), serde_json::to_vec(&baseline).unwrap());
                }
                assert_eq!(session.execute(VOLTAGE_DROP, &request).unwrap(), baseline);
                assert!(std::sync::Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
                assert_eq!((session.revision(), session.undo.len(), session.redo.len()), history);
            }
        }

        fn assert_pin_voltage(report: &Value, source: f64) {
            let rows = report["loads"].as_array().unwrap();
            assert!(!rows.is_empty());
            for row in rows {
                for endpoint in ["optimistic", "pessimistic"] {
                    let volts = |key: &str| row[key][endpoint]["value"].as_str().unwrap().parse::<f64>().unwrap();
                    assert_eq!(volts("sink_voltage_v"), source - volts("drop_v"));
                }
            }
        }

        /// The routed fixture with a fourth resistor whose first terminal joins ACCEPTED, so
        /// the net has one source pad and three sink pads in a row at the same height.
        fn four_pad_net() -> crate::Session {
            use crate::board::assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT};
            let mut session = crate::board::ratsnest::tests::fixture();
            let before: Vec<String> = session.project().unwrap().symbols.iter().map(|symbol| symbol.id()).collect();
            session.apply(crate::PLACE_RESISTOR, &json!({"x_nm":30_000_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
            let (symbol, component) = session
                .project()
                .unwrap()
                .symbols
                .iter()
                .find(|symbol| !before.contains(&symbol.id()))
                .map(|symbol| (symbol.id(), symbol.component_id()))
                .unwrap();
            let definition = crate::board::definition::basic_components("resistor-0402").unwrap();
            session
                .apply(
                    ASSIGN_FOOTPRINT,
                    &json!({"component":component,"library":definition.library,"definition":definition.id,
                    "definition_revision":definition.revision,"mapping":{"1":"2","2":"1"},"expected_revision":session.revision()}),
                )
                .unwrap();
            session
                .apply(
                    PLACE_ASSIGNED_FOOTPRINT,
                    &json!({"component":component,"x_nm":-8_000_000,"y_nm":2_000_000,"expected_revision":session.revision()}),
                )
                .unwrap();
            session
                .apply(
                    crate::CONNECT_PINS,
                    &json!({"from":{"symbol":before[0],"terminal":"1"},"to":{"symbol":symbol,"terminal":"1"},"expected_revision":session.revision()}),
                )
                .unwrap();
            session
                .apply(
                    crate::INITIALIZE_BOARD_SETUP,
                    &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}),
                )
                .unwrap();
            session.apply(crate::board::update::INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
            session
        }

        /// Three sink pins tap one uniform strip through equal stubs. Each row pairs its drop
        /// with its pin voltage, and the drops grow with distance from the source as the strip
        /// current steps down from three loads to one, each within 2 % of the analytic value.
        #[test]
        fn three_sink_pins_along_a_uniform_strip() {
            let mut session = four_pad_net();
            let board = view(&session).target.board;
            let layer = copper_layers(&session)[0];
            known_thickness(&mut session, board);
            let (_, pads, target) = net_pads(&session);
            assert_eq!(pads.len(), 4);
            let centers: Vec<crate::schematic::Point> = pads.iter().map(|(_, _, center)| *center).collect();
            assert!(centers.iter().all(|center| center.y_nm == centers[0].y_nm), "pads share one row: {centers:?}");
            let low = centers[0].y_nm - 3_000_000;
            let foot = |at: crate::schematic::Point| crate::schematic::Point { x_nm: at.x_nm, y_nm: low };
            // The strip runs below the pad row from the source's stub to the far sink's stub.
            session
                .apply(
                    ADD_TRACKS,
                    &json!({"board":board,"layer":layer,"points":[centers[0],foot(centers[0]),foot(centers[3]),centers[3]],
                        "width_nm":200_000,"expected_revision":session.revision()}),
                )
                .unwrap();
            for &center in &centers[1..3] {
                session
                    .apply(
                        ADD_TRACKS,
                        &json!({"board":board,"layer":layer,"points":[foot(center),center],"width_nm":200_000,"expected_revision":session.revision()}),
                    )
                    .unwrap();
            }

            let source = pads[0].1.clone();
            let sinks: Vec<Value> = pads[1..].iter().map(|(_, pad, _)| pad.clone()).collect();
            let loads: Vec<Value> = sinks.iter().map(|pad| json!({"target":pad,"current":{"value":"0.5","unit":"A"}})).collect();
            let mut request = json!({"target":target,"source":source,"loads":loads,
                "temperature_rise":{"value":"10","unit":"K"},"source_voltage":{"value":"5","unit":"V"}});
            let history = (session.revision(), session.undo.len(), session.redo.len());
            let reply = session.execute(VOLTAGE_DROP, &request).unwrap();
            let report = &reply["voltage_drop"];
            assert_eq!(report["status"], "calculated", "reasons: {}", report["reasons"]);
            assert_eq!(report["source_voltage"], json!({"value":"5","unit":"V","provenance":"request"}));
            let rows = report["loads"].as_array().unwrap();
            assert_eq!(rows.len(), 3);
            assert_pin_voltage(report, 5.);

            // The source stub carries all three loads, each strip span one load fewer than
            // the last, and every sink stub its own load.
            let rho = 1.724e-8 * 1.0393;
            let ohms = |nm: i64| rho * (nm as f64) * 1e-9 / (0.0002 * 0.000035);
            let stub = ohms(centers[0].y_nm - low);
            let mut strip = 1.5 * stub;
            let mut analytic = Vec::with_capacity(3);
            for (index, span) in centers.windows(2).enumerate() {
                strip += 0.5 * (3 - index) as f64 * ohms(span[1].x_nm - span[0].x_nm);
                analytic.push(strip + 0.5 * stub);
            }

            let mut previous = (0., 5.);
            for ((row, pad), expected) in rows.iter().zip(&sinks).zip(analytic.iter().copied()) {
                assert_eq!(row["target"]["footprint"].as_str(), pad["footprint"].as_str());
                assert_eq!(row["target"]["pad"].as_str(), pad["pad"].as_str());
                let volts = |key: &str, endpoint: &str| row[key][endpoint]["value"].as_str().unwrap().parse::<f64>().unwrap();
                for endpoint in ["optimistic", "pessimistic"] {
                    let drop = volts("drop_v", endpoint);
                    assert!((drop - expected).abs() <= 0.02 * expected, "{endpoint} drop was {drop}, analytic {expected}");
                    let pin = volts("sink_voltage_v", endpoint);
                    assert!((pin - (5. - expected)).abs() <= 0.02 * expected, "{endpoint} pin was {pin}, analytic {}", 5. - expected);
                }
                let (drop, pin) = (volts("drop_v", "pessimistic"), volts("sink_voltage_v", "pessimistic"));
                assert!(drop > previous.0 && pin < previous.1, "farther sinks drop more: {drop} V after {} V", previous.0);
                previous = (drop, pin);
            }

            // A negative rail is a signed supply: the same drops, measured down from -5 V.
            request["source_voltage"] = json!({"value":"-5","unit":"V"});
            let negative = session.execute(VOLTAGE_DROP, &request).unwrap();
            let report = &negative["voltage_drop"];
            assert_eq!(report["source_voltage"], json!({"value":"-5","unit":"V","provenance":"request"}));
            assert_pin_voltage(report, -5.);
            for (row, other) in rows.iter().zip(report["loads"].as_array().unwrap()) {
                assert_eq!(row["drop_v"], other["drop_v"]);
            }
            assert_eq!((session.revision(), session.undo.len(), session.redo.len()), history);
        }

        /// Discovery shows how to supply canonical inputs. Refusals identify the value to
        /// normalize without silently accepting alternate spellings or modifying history.
        #[test]
        fn power_quantity_discovery_and_refusal_preserve_canonical_inputs() {
            use crate::{CommandError, command, library::sources::PARSE_QUANTITY};

            let drop = command(VOLTAGE_DROP).unwrap().to_json();
            let params = &drop["params"]["properties"];
            let capacity = command(TRACK_CAPACITY).unwrap().to_json();
            let capacity_params = &capacity["params"]["properties"];
            let current = &params["loads"]["items"]["properties"]["current"];
            assert_eq!(current["examples"], capacity_params["current"]["examples"]);
            assert_eq!(params["temperature_rise"]["examples"], capacity_params["temperature_rise"]["examples"]);
            for (schema, unit, value) in [(current, "A", "0.3"), (&params["max_drop"], "V", "0.02"), (&params["temperature_rise"], "K", "10")] {
                assert_eq!(schema["examples"], json!([{"value":value, "unit":unit}]));
                let guidance = schema["properties"]["value"]["description"].as_str().unwrap();
                assert!(
                    guidance.contains("canonical decimal string")
                        && guidance.contains("trailing fractional zeros")
                        && guidance.contains(PARSE_QUANTITY)
                );
            }

            let (mut session, source, load, target, _) = routed_path();
            let before = session.inspect();
            let mut request = json!({
                "target": target, "source": source, "loads": [{"target":load,"current":{"value":"0.300","unit":"A"}}],
                "temperature_rise":{"value":"10","unit":"K"}, "max_drop":{"value":"0.020","unit":"V"}
            });
            let assert_refused = |session: &mut crate::Session, request: &Value, field: &str| {
                let Err(CommandError::InvalidParams(reason)) = session.execute(VOLTAGE_DROP, request) else {
                    panic!("expected invalid power input for {field}: {request}");
                };
                assert!(reason.contains(field) && reason.contains(PARSE_QUANTITY), "{reason}");
                assert_eq!(session.inspect(), before);
            };
            assert_refused(&mut session, &request, "`loads`");
            for invalid in [json!(0.3), json!("0.30"), json!("3e-1"), json!("+0.3"), json!("00.3"), json!("-0")] {
                request["loads"][0]["current"]["value"] = invalid;
                assert_refused(&mut session, &request, "`current`");
            }
            request["loads"][0]["current"] = json!({"value":"300","unit":"mA"});
            assert_refused(&mut session, &request, "`current`");

            let normalize = |session: &mut crate::Session, quantity: &str, text: &str| {
                let parsed = session.execute(PARSE_QUANTITY, &json!({"quantity":quantity,"value":text})).unwrap();
                json!({"value":parsed["value"],"unit":parsed["unit"]})
            };
            request["loads"][0]["current"] = normalize(&mut session, "current", "0.300 A");
            assert_refused(&mut session, &request, "`max_drop`");
            request["max_drop"] = normalize(&mut session, "voltage", "20 mV");
            request["temperature_rise"]["value"] = json!("10.0");
            assert_refused(&mut session, &request, "`temperature_rise`");
            request["temperature_rise"] = normalize(&mut session, "temperature", "10.0 K");

            let reply = session.execute(VOLTAGE_DROP, &request).unwrap();
            let report = &reply["voltage_drop"];
            assert_eq!(report["status"], "calculated");
            assert_eq!(report["loads"][0]["current"], json!({"value":"0.3", "unit":"A", "provenance":"request"}));
            assert_eq!(report["max_drop"], json!({"value":"0.02", "unit":"V", "provenance":"request"}));
            assert_eq!(session.inspect(), before);
        }

        /// A context supplies accepted pad identities, even for an unrouted pad. Its returned
        /// target and pad addresses feed the released solver without a name or physical-pad guess.
        #[test]
        fn voltage_drop_context_returns_same_net_physical_pads_and_keeps_history() {
            use crate::board::power::VOLTAGE_DROP_CONTEXT;
            let (mut session, source, load, target, spare) = routed_path();
            let board = view(&session).target;
            let track = view(&session).tracks()[0].id;
            let params = json!({"board":board.board,"track":track});
            let before = session.inspect();
            let snapshot = session.snapshot().unwrap();
            let reply = session.execute(VOLTAGE_DROP_CONTEXT, &params).unwrap();
            assert_eq!(reply["revision"], session.revision());
            let context = &reply["voltage_drop_context"];
            assert_eq!(context["board"], json!(board));
            assert_eq!(context["track"], json!(track));
            assert_eq!(context["net"], json!({"target":target,"name":"ACCEPTED"}));
            let pads = context["pads"].as_array().unwrap();
            assert_eq!(pads.len(), 3);
            for key in [&source, &load, &spare] {
                let candidate = pads.iter().find(|row| row["target"] == *key).unwrap();
                assert_eq!(candidate["target"]["pad"], "2");
                assert_eq!(candidate["terminal"], "1", "this fixture deliberately swaps the pads");
                assert!(candidate["reference"].as_str().unwrap().starts_with('R'));
                assert!(candidate["component"].as_str().unwrap().starts_with("component-"));
            }
            let address = |key: &Value| pads.iter().find(|row| row["target"] == *key).unwrap()["target"].clone();
            let report = drop_query(&mut session, &context["net"]["target"], &address(&source), &[(address(&load), "0.5")]).unwrap();
            assert_eq!(report["voltage_drop"]["status"], "calculated");
            assert_eq!(session.apply(VOLTAGE_DROP_CONTEXT, &params).unwrap(), session.revision());
            assert_eq!(session.inspect(), before);
            assert!(std::sync::Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
        }

        /// Whole-net identity is not a UUID promotion requirement. Net and physical pad
        /// membership can be rediscovered from a derived scoped anchor without changing storage.
        #[test]
        fn voltage_drop_context_preserves_derived_address_and_track_identity() {
            use crate::board::power::VOLTAGE_DROP_CONTEXT;
            let (session, _, _, _, _) = routed_path();
            let board = view(&session).target.board;
            let track = view(&session).tracks()[0].id;
            // Exercise an already-routed initial snapshot with no promoted identities.
            let mut unregistered = session.project().unwrap().clone();
            std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(&mut unregistered.net_registry).records).clear();
            let mut reader = crate::Session::with_scope(crate::SessionScope::ReadOnly);
            reader.open_snapshot(std::sync::Arc::new(unregistered));
            let reply = reader.execute(VOLTAGE_DROP_CONTEXT, &json!({"board":board,"track":track})).unwrap();
            let context = &reply["voltage_drop_context"];
            assert_eq!(context["net"]["target"]["kind"], "derived");
            assert_eq!(context["track"], json!(track));
            assert_eq!(context["pads"].as_array().unwrap().len(), 3);
            assert_eq!(
                reader.execute(VOLTAGE_DROP_CONTEXT, &json!({"track":track})).unwrap_err().code(),
                crate::error_codes::ErrorCode::InvalidParams
            );
            assert_eq!(
                reader.execute(VOLTAGE_DROP_CONTEXT, &json!({"board":board,"track":"not a uuid"})).unwrap_err().code(),
                crate::error_codes::ErrorCode::InvalidParams
            );
            assert_eq!(
                reader.execute(VOLTAGE_DROP_CONTEXT, &json!({"board":board,"track":uuid::Uuid::nil()})).unwrap_err().code(),
                crate::error_codes::ErrorCode::InvalidParams
            );
            assert_eq!(
                reader.execute(VOLTAGE_DROP_CONTEXT, &json!({"board":uuid::Uuid::from_u128(91),"track":track})).unwrap_err().code(),
                crate::error_codes::ErrorCode::NotFound
            );
            assert_eq!(
                reader.execute(VOLTAGE_DROP_CONTEXT, &json!({"board":board,"track":uuid::Uuid::from_u128(92)})).unwrap_err().code(),
                crate::error_codes::ErrorCode::NotFound
            );
        }

        /// An unfilled authored zone is already outside this entry's contract. Adding one for
        /// another net must not change the selected net or force the layout to wait for fill.
        #[test]
        fn voltage_drop_context_refuses_only_target_net_authored_zones() {
            use crate::board::{power::VOLTAGE_DROP_CONTEXT, zones::ADD_ZONE};
            let (mut session, source, load, target, _) = routed_path();
            let board = view(&session).target.board;
            let track = view(&session).tracks()[0].id;
            let layer = copper_layers(&session)[0];
            let other = session
                .project()
                .unwrap()
                .net_registry
                .records
                .iter()
                .find(|record| matches!(record.state, State::Active {}) && json!(record.id) != target["net"])
                .unwrap()
                .id;
            let points = json!([{ "x_nm":0,"y_nm":6_000_000 },{ "x_nm":5_000_000,"y_nm":6_000_000 },{ "x_nm":5_000_000,"y_nm":10_000_000 },{ "x_nm":0,"y_nm":10_000_000 }]);
            let params = json!({"board":board,"track":track});
            let baseline = session.execute(VOLTAGE_DROP_CONTEXT, &params).unwrap();
            session
                .apply(ADD_ZONE, &json!({"board":board,"layer":layer,"net":other,"points":points,"expected_revision":session.revision()}))
                .unwrap();
            let unaffected = session.execute(VOLTAGE_DROP_CONTEXT, &params).unwrap();
            assert_eq!(unaffected["voltage_drop_context"], baseline["voltage_drop_context"]);
            session
                .apply(ADD_ZONE, &json!({"board":board,"layer":layer,"net":target["net"],"points":points,"expected_revision":session.revision()}))
                .unwrap();
            let error = session.execute(VOLTAGE_DROP_CONTEXT, &params).unwrap_err();
            assert!(matches!(error, crate::CommandError::Unavailable(ref reason) if reason.contains("has an authored zone")));
            assert_eq!(drop_query(&mut session, &target, &source, &[(load, "0.5")]).unwrap()["voltage_drop"]["status"], "unknown");
        }

        /// The loop refuses a board with uneditable arc copper under Width's preflight,
        /// without tightening the standalone analyzer's arc support.
        #[test]
        fn voltage_drop_context_refuses_arcs_even_if_pick_is_straight() {
            use crate::board::{arc, power::VOLTAGE_DROP_CONTEXT};
            let (mut session, source, load, target, _) = routed_path();
            let board = view(&session).target.board;
            let straight = view(&session).tracks()[0].id;
            let layer = copper_layers(&session)[0];
            let arc_track = json!({"id":uuid::Uuid::from_u128(123),"layer":layer,"width_nm":200_000,"direction":"clockwise",
                "center":{"x_nm":5_000_000,"y_nm":9_000_000},"start":{"x_nm":4_000_000,"y_nm":9_000_000},"end":{"x_nm":6_000_000,"y_nm":9_000_000}});
            session.apply(arc::SET_ARCS, &json!({"board":board,"arcs":[arc_track],"expected_revision":session.revision()})).unwrap();
            for id in [json!(straight), arc_track["id"].clone()] {
                let error = session.execute(VOLTAGE_DROP_CONTEXT, &json!({"board":board,"track":id})).unwrap_err();
                assert!(matches!(error, crate::CommandError::Unavailable(ref reason) if reason == arc::UNSUPPORTED));
            }
            assert_eq!(drop_query(&mut session, &target, &source, &[(load, "0.5")]).unwrap()["voltage_drop"]["status"], "calculated");
        }

        /// An accepted split turns previously legal copper into an actual conflicting island.
        #[test]
        fn voltage_drop_context_rejects_competing_intended_nets() {
            use crate::board::{
                drc::short_tests::{Bridge, bridged_split},
                power::VOLTAGE_DROP_CONTEXT,
            };
            let mut session = bridged_split(Bridge::Track);
            let board = view(&session).target.board;
            let track = view(&session).tracks()[0].id;
            let error = session.execute(VOLTAGE_DROP_CONTEXT, &json!({"board":board,"track":track})).unwrap_err();
            assert!(matches!(error, crate::CommandError::Unavailable(ref reason) if reason.contains("distinct intended nets")));
        }

        /// The picked track can have a unique net even when a separate island on that net
        /// has a direct pad-to-pad short. Their individual object rows each name only one net.
        #[test]
        fn voltage_drop_context_rejects_remote_pad_only_short_on_target_net() {
            use crate::board::{
                clearance::{BoardGeometry, ObjectKind},
                drc::short_tests::{Bridge, bridged_split},
                power::VOLTAGE_DROP_CONTEXT,
                track::tests::route,
            };
            use std::collections::BTreeSet;
            let mut session = bridged_split(Bridge::Pads);
            let board = view(&session).target.board;
            let layer = copper_layers(&session)[0];
            let geometry = BoardGeometry::try_with_arcs(view(&session)).unwrap();
            let memberships =
                |nodes: &[usize]| nodes.iter().flat_map(|&node| geometry.items[node].intended_nets.iter().copied()).collect::<BTreeSet<_>>();
            let short = geometry.members.iter().find(|nodes| memberships(nodes).len() > 1).expect("the fixture has an accepted pad-only short");
            assert!(short.iter().all(|&node| geometry.items[node].intended_nets.len() == 1));
            let competing = memberships(short);
            let (member, start) = geometry
                .members
                .iter()
                .filter_map(|nodes| {
                    let group = memberships(nodes);
                    let member = *group.first()?;
                    if group.len() != 1 || !competing.contains(&member) {
                        return None;
                    }
                    let land = nodes.iter().filter_map(|&node| geometry.lands.get(node)).find(|land| land.layers.contains(&layer))?;
                    Some((member, land.center))
                })
                .next()
                .expect("a separate clean pad on one shorted net");
            let end = crate::schematic::Point { x_nm: start.x_nm, y_nm: start.y_nm - 2_000_000 };
            route(&mut session, layer, &[start, end]).unwrap();
            let track = view(&session).tracks()[0].id;
            let geometry = BoardGeometry::try_with_arcs(view(&session)).unwrap();
            let track_address = track.to_string();
            let selected = geometry.items.iter().find(|item| item.kind == ObjectKind::Track && item.name == track_address).unwrap();
            assert_eq!(selected.intended_nets, [member], "the selected segment does not belong to the shorted island");
            let error = session.execute(VOLTAGE_DROP_CONTEXT, &json!({"board":board,"track":track})).unwrap_err();
            assert!(matches!(error, crate::CommandError::Unavailable(ref reason) if reason.contains("shares a copper island")));
        }

        /// A validated tie is deliberately absent from ordinary logical islands. Even
        /// when the source and load remain on their one net, this entry must not ignore it.
        #[test]
        fn voltage_drop_context_refuses_placed_net_tie() {
            use crate::{
                board::{
                    clearance::BoardGeometry,
                    definition::USER_ARTWORK_FORMAT,
                    pad_groups::Group,
                    power::VOLTAGE_DROP_CONTEXT,
                    user_artwork::{Artwork, CopperOwner, LayerRef, LocalSide},
                },
                library_graphics::{Fill, Geometry, Graphic},
                schematic::Point,
            };
            use std::sync::Arc;
            let (mut session, _, _, _, _) = routed_path();
            let board = view(&session).target.board;
            let track = view(&session).tracks()[0].id;
            let params = json!({"board":board,"track":track});
            session.execute(VOLTAGE_DROP_CONTEXT, &params).unwrap();

            let mut snapshot = session.snapshot().unwrap();
            let physical = Arc::make_mut(&mut Arc::make_mut(&mut snapshot).board);
            let key = physical.footprints()[0].key().unwrap();
            let definition = Arc::make_mut(physical.definitions.get_mut(&key).unwrap());
            definition.format = USER_ARTWORK_FORMAT.into();
            let [a, b] = [definition.pads[0].center, definition.pads[1].center];
            definition.net_ties = vec![Group { id: "bridge".into(), pads: vec!["1".into(), "2".into()] }];
            definition.layer_artwork.push(Artwork::Shape {
                layer: LayerRef::Copper { side: LocalSide::Mounting, owner: CopperOwner::NetTie { id: "bridge".into() } },
                shape: Graphic {
                    geometry: Geometry::Rectangle {
                        min: Point { x_nm: a.x_nm.min(b.x_nm) - 10_000, y_nm: a.y_nm.min(b.y_nm) - 10_000 },
                        max: Point { x_nm: a.x_nm.max(b.x_nm) + 10_000, y_nm: a.y_nm.max(b.y_nm) + 10_000 },
                    },
                    stroke_nm: 0,
                    fill: Fill::Solid,
                },
            });
            session.open_snapshot(snapshot);
            let geometry = BoardGeometry::try_with_arcs(view(&session)).unwrap();
            assert!((0..geometry.items.len()).any(|node| geometry.is_tie_bridge(node)), "local geometry proved the bridge");
            let error = session.execute(VOLTAGE_DROP_CONTEXT, &params).unwrap_err();
            assert!(matches!(error, crate::CommandError::Unavailable(ref reason) if reason.contains("placed net tie")), "{error}");
        }

        /// Resolved contours can be placed with a display anchor far from the actual
        /// trace contact. Reject the selected net only, including pad-local overrides.
        #[test]
        fn voltage_drop_context_refuses_only_target_net_resolved_pad_regions() {
            use crate::board::{definition::PadShape, power::VOLTAGE_DROP_CONTEXT};
            use std::sync::Arc;
            let (mut session, _, _, _, _) = routed_path();
            let board = view(&session).target.board;
            let track = view(&session).tracks()[0].id;
            let params = json!({"board":board,"track":track});
            session.execute(VOLTAGE_DROP_CONTEXT, &params).unwrap();
            // The shared fixture maps physical pad 2 to the chosen ACCEPTED net;
            // changing only pad 1 must not suppress the ordinary pad loop.
            let original = session.snapshot().unwrap();
            for (pad, refused) in [("1", false), ("2", true)] {
                let mut snapshot = original.clone();
                let physical = Arc::make_mut(&mut Arc::make_mut(&mut snapshot).board);
                let key = physical.footprints()[0].key().unwrap();
                let definition = Arc::make_mut(physical.definitions.get_mut(&key).unwrap());
                let land = definition.pads.iter_mut().find(|row| row.number == pad).unwrap();
                land.corner_radius_nm = 0;
                land.shape = PadShape::Trapezoid { delta_nm: [100_000, 0], offset_nm: 0 };
                session.open_snapshot(snapshot);
                match session.execute(VOLTAGE_DROP_CONTEXT, &params) {
                    Err(crate::CommandError::Unavailable(reason)) if refused => assert!(reason.contains("resolved region outline"), "{reason}"),
                    actual => assert!(!refused && actual.is_ok(), "pad {pad}: {actual:?}"),
                }
            }
        }

        /// Failed artwork leaves ordinary pads present, but cancels the whole placement's
        /// overlay projection. Use the selected net's actual pad membership, not the owner
        /// text in the first error, and keep a separate valid net usable.
        #[test]
        fn voltage_drop_context_refuses_failed_pad_copper_only_on_target_placements() {
            use crate::{
                board::{
                    definition::USER_ARTWORK_FORMAT,
                    power::VOLTAGE_DROP_CONTEXT,
                    track::tests::route,
                    user_artwork::{Artwork, CopperOwner, LayerRef, LocalSide},
                },
                library_graphics::{Fill, Geometry, Graphic},
                schematic::Point,
            };
            use std::sync::Arc;

            let (mut session, source, load, target, _) = routed_path();
            let board = view(&session).target.board;
            let target_track = view(&session).tracks()[0].id;
            let layer = copper_layers(&session)[0];
            let first = view(&session).footprints().next().unwrap();
            let footprint = first.id.clone();
            let target_membership = first.pads.iter().find(|pad| pad.number == "2").unwrap().net_membership.unwrap();
            assert_eq!(first.pads.iter().find(|pad| pad.number == "1").unwrap().net_membership, None);
            let other_pad = view(&session)
                .footprints()
                .skip(1)
                .flat_map(|placed| placed.pads)
                .find(|pad| pad.net_membership.is_some_and(|membership| membership != target_membership))
                .expect("the fixture has two connected pad memberships");
            let start = other_pad.center;
            let end = Point { x_nm: start.x_nm, y_nm: start.y_nm + 3_000_000 };
            route(&mut session, layer, &[start, end]).unwrap();
            let other_track = view(&session).tracks().iter().find(|track| track.start == start || track.end == start).unwrap().id;
            let params = |track| json!({"board":board,"track":track});
            session.execute(VOLTAGE_DROP_CONTEXT, &params(target_track)).unwrap();
            let other_before = session.execute(VOLTAGE_DROP_CONTEXT, &params(other_track)).unwrap();

            // Pin a new definition only on this placement; put disconnected artwork far
            // from its owner pad so the actual projection produces a deterministic error.
            let mut snapshot = session.snapshot().unwrap();
            let physical = Arc::make_mut(&mut Arc::make_mut(&mut snapshot).board);
            let key = physical.footprints()[0].key().unwrap();
            let mut definition = physical.definitions[&key].as_ref().clone();
            definition.revision += 1;
            definition.format = USER_ARTWORK_FORMAT.into();
            definition.layer_artwork.push(Artwork::Shape {
                layer: LayerRef::Copper { side: LocalSide::Mounting, owner: CopperOwner::Pad { number: "1".into() } },
                shape: Graphic {
                    geometry: Geometry::Rectangle { min: Point { x_nm: 0, y_nm: 5_000_000 }, max: Point { x_nm: 500_000, y_nm: 5_500_000 } },
                    stroke_nm: 0,
                    fill: Fill::Solid,
                },
            });
            physical.footprints[0].definition_revision = definition.revision;
            physical.definitions.insert((key.0, key.1, definition.revision), Arc::new(definition));
            session.open_snapshot(snapshot);

            let placed = view(&session).footprint(&footprint).unwrap();
            let expected = placed.pad_copper_error.unwrap();
            assert!(expected.contains("pad 1: the artwork and pad land must form one connected copper region"), "{expected}");
            let before = session.snapshot().unwrap();
            let error = session.execute(VOLTAGE_DROP_CONTEXT, &params(target_track)).unwrap_err();
            assert!(matches!(error, crate::CommandError::Unavailable(ref reason) if reason == &expected), "{error}");
            let other_after = session.execute(VOLTAGE_DROP_CONTEXT, &params(other_track)).unwrap();
            assert_eq!(other_after["voltage_drop_context"], other_before["voltage_drop_context"]);
            assert_eq!(drop_query(&mut session, &target, &source, &[(load, "0.5")]).unwrap()["voltage_drop"]["status"], "calculated");
            assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        }

        /// The straight-only path must honor a plated recess that can sever a target pad's
        /// barrel connection. A shallower cut in the same pad leaves the context usable.
        #[test]
        fn voltage_drop_context_checks_post_machining_on_linear_boards() {
            use crate::board::{
                definition::{CopperBinding, USER_ARTWORK_FORMAT},
                post_machining::Operation,
                power::VOLTAGE_DROP_CONTEXT,
                setup::{Stratum, ThicknessBasis},
                user_artwork::LocalSide,
            };
            use std::sync::Arc;

            let (mut session, source, load, target, _) = routed_path();
            let board = view(&session).target.board;
            let track = view(&session).tracks()[0].id;
            let params = json!({"board":board,"track":track});
            let baseline = session.execute(VOLTAGE_DROP_CONTEXT, &params).unwrap();
            let original = session.snapshot().unwrap();
            let pad_number = source["pad"].as_str().unwrap();
            for depth_nm in [20_000, 40_000] {
                let mut snapshot = original.clone();
                let physical = Arc::make_mut(&mut Arc::make_mut(&mut snapshot).board);
                let setup = physical.setup.as_ref().unwrap();
                let mut stack = setup.stackup().clone();
                for stratum in &mut stack.strata {
                    if let Stratum::Copper { thickness_basis, .. } = stratum {
                        *thickness_basis = Some(ThicknessBasis::Minimum);
                    }
                }
                physical.setup = Some(setup.with_physical_stackup(stack, setup.materials().to_vec()).unwrap());
                let key = physical.footprints()[0].key().unwrap();
                let definition = Arc::make_mut(physical.definitions.get_mut(&key).unwrap());
                definition.format = USER_ARTWORK_FORMAT.into();
                let pad = definition.pads.iter_mut().find(|pad| pad.number == pad_number).unwrap();
                pad.copper = CopperBinding::AllCopper;
                pad.drill_nm = Some(200_000);
                pad.machining = vec![Operation::Counterbore { side: LocalSide::Mounting, diameter_nm: 300_000, depth_nm }];
                assert!(pad.valid(), "the operation is structurally valid before checking the board's copper depth");
                assert!(!definition.pads.iter().any(|pad| pad.has_analytic_lands()));
                session.open_snapshot(snapshot);
                assert!(view(&session).arc_tracks().is_empty());

                let before = session.snapshot().unwrap();
                let revision = session.revision();
                let machining = view(&session).require_post_machining_support();
                let context = session.execute(VOLTAGE_DROP_CONTEXT, &params);
                if depth_nm == 20_000 {
                    machining.unwrap();
                    assert_eq!(context.unwrap()["voltage_drop_context"], baseline["voltage_drop_context"]);
                } else {
                    let reason = machining.unwrap_err();
                    assert!(reason.contains("the recess may cut through the copper layer and disconnect it from the plated barrel"), "{reason}");
                    let error = context.expect_err("the layout context must not use a pad whose recess can disconnect its barrel");
                    assert!(matches!(error, crate::CommandError::Unavailable(ref actual) if actual == &reason), "{error}");
                }
                let standalone = drop_query(&mut session, &target, &source, &[(load.clone(), "0.5")]).unwrap();
                assert_eq!(standalone["voltage_drop"]["status"], "calculated");
                assert_eq!(session.revision(), revision);
                assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
            }
        }

        /// The pilot clears the entire route, but a front counterbore removes the full
        /// thickness of a remote segment on the selected net. Its back-side counterpart
        /// and an equally deep but distant front cut do not affect the route.
        #[test]
        fn voltage_drop_context_rejects_mechanical_contact_on_the_target_net() {
            use crate::{
                board::{
                    definition::{CircularNpth, USER_ARTWORK_FORMAT},
                    drc::{Kind, Rules},
                    post_machining::Operation,
                    power::VOLTAGE_DROP_CONTEXT,
                    user_artwork::LocalSide,
                },
                schematic::Point,
            };
            use std::sync::Arc;

            let (mut session, source, load, target, _) = routed_path();
            let board = view(&session).target.board;
            let tracks = view(&session).tracks();
            let crossed = tracks.iter().find(|track| track.start.y_nm == track.end.y_nm).unwrap();
            let selected = tracks.iter().find(|track| track.id != crossed.id).unwrap().id;
            let params = json!({"board":board,"track":selected});
            let crossed_id = crossed.id.to_string();
            // All three placements share the definition. A quarter-point keeps
            // every repeated opening away from the two vertical end segments.
            let center = Point { x_nm: (3 * crossed.start.x_nm + crossed.end.x_nm) / 4, y_nm: crossed.start.y_nm + 330_000 };
            let original = session.snapshot().unwrap();
            let baseline = session.execute(VOLTAGE_DROP_CONTEXT, &params).unwrap();
            for (side, offset, cut) in [(LocalSide::Mounting, 0, true), (LocalSide::Opposite, 0, false), (LocalSide::Mounting, -2_000_000, false)] {
                let mut snapshot = original.clone();
                let physical = Arc::make_mut(&mut Arc::make_mut(&mut snapshot).board);
                let placed = &physical.footprints()[0];
                let key = placed.key().unwrap();
                assert_eq!((placed.rotation, placed.bottom), (0, false));
                let local = Point { x_nm: center.x_nm - placed.x_nm, y_nm: center.y_nm + offset - placed.y_nm };
                let definition = Arc::make_mut(physical.definitions.get_mut(&key).unwrap());
                definition.format = USER_ARTWORK_FORMAT.into();
                definition.non_plated_holes.push(CircularNpth {
                    center: local,
                    diameter_nm: 400_000,
                    machining: vec![Operation::Counterbore { side, diameter_nm: 1_000_000, depth_nm: 300_000 }],
                    finished_hole: None,
                });
                session.open_snapshot(snapshot);
                view(&session).require_post_machining_support().unwrap();
                let design = view(&session).check_design(Rules { clearance_nm: 0, ..Rules::default() });
                assert_eq!(design.violations.iter().any(|v| v.kind == Kind::Clearance && v.items.contains(&crossed_id)), cut);
                let before = session.snapshot().unwrap();
                let revision = session.revision();
                let context = session.execute(VOLTAGE_DROP_CONTEXT, &params);
                if cut {
                    let error = context.expect_err("must refuse a remote segment cut by a non-plated recess");
                    assert!(matches!(error, crate::CommandError::Unavailable(ref reason) if reason.contains("non-plated opening")), "{error}");
                } else {
                    assert_eq!(context.unwrap()["voltage_drop_context"], baseline["voltage_drop_context"]);
                }
                let standalone = drop_query(&mut session, &target, &source, &[(load.clone(), "0.5")]).unwrap();
                assert_eq!(standalone["voltage_drop"]["status"], "calculated");
                assert_eq!(session.revision(), revision);
                assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
            }
        }

        /// The outer pad centers of the chosen net, for building routes.
        fn outer_centers(session: &crate::Session) -> (usize, crate::schematic::Point, crate::schematic::Point) {
            let (membership, pads, _) = net_pads(session);
            (membership, pads[0].2, pads[2].2)
        }

        /// The drop of the U path matches the analytic series resistance, and the
        /// report carries version, provenance, method sources and edge currents.
        #[test]
        fn reports_the_drop_of_a_routed_path() {
            let (mut session, source, load, target, _) = routed_path();
            let reply = drop_query(&mut session, &target, &source, &[(load.clone(), "0.5")]).unwrap();
            let report = &reply["voltage_drop"];
            assert_eq!(report["version"], 1);
            assert_eq!(report["status"], "calculated");
            assert_eq!(report["loads"][0]["current"]["provenance"], "request");
            assert_eq!(report["temperature_rise"]["provenance"], "request");
            assert!(report["method"]["resistivity"]["sources"].as_array().unwrap().len() >= 2);
            assert_eq!(report["method"]["via"]["plating_range_nm"], json!([20_000, 35_000]));
            let (_, a, b) = outer_centers(&session);
            let total = 6_000_000 + (b.x_nm - a.x_nm);
            let expected = 0.5 * 1.724e-8 * 1.0393 * (total as f64) * 1e-9 / (0.0002 * 0.000035);
            let drop: f64 = report["loads"][0]["drop_v"]["optimistic"]["value"].as_str().unwrap().parse().unwrap();
            assert!((drop - expected).abs() < 1e-9, "drop was {drop}, expected {expected}");
            let high: f64 = report["loads"][0]["drop_v"]["pessimistic"]["value"].as_str().unwrap().parse().unwrap();
            assert!((high - expected).abs() < 1e-9);
            let edges = report["edges"].as_array().unwrap();
            assert_eq!(edges.len(), 3);
            let mut contributed = 0.;
            for edge in edges {
                assert_eq!(edge["kind"], "track");
                assert_eq!(edge["current_a"]["optimistic"]["value"], "0.5");
                // Each edge's own drop contribution sums to the load's drop.
                contributed += edge["drop_v"]["optimistic"]["value"].as_str().unwrap().parse::<f64>().unwrap();
            }
            assert!((contributed - drop).abs() < 1e-9, "edges contributed {contributed}, load drop was {drop}");
            assert_eq!(report["edge_total"], 3);
            assert_eq!(report["edges_omitted"], 0);
        }

        /// The optimistic bound exceeding the limit is a finding with both bounds
        /// and the limit in its detail.
        #[test]
        fn finds_limit_exceedances() {
            let (mut session, source, load, target, _) = routed_path();
            let reply = drop_query(&mut session, &target, &source, &[(load.clone(), "0.5")]).unwrap();
            let report = &reply["voltage_drop"];
            assert_eq!(report["finding_total"], 1);
            let finding = &report["findings"][0];
            assert_eq!(finding["kind"], "voltage_drop");
            let name = format!("{}:{}", load["footprint"].as_str().unwrap(), load["pad"].as_str().unwrap());
            assert_eq!(finding["items"], json!([name]));
            assert_eq!(finding["detail"]["limit_v"], 0.01);
        }

        /// A via path reports both plating bounds around the track resistance.
        #[test]
        fn bounds_a_via_path() {
            let mut session = routed_fixture();
            let board = view(&session).target.board;
            let layers = copper_layers(&session);
            known_thickness(&mut session, board);
            let (_, pads, target) = net_pads(&session);
            let (source, load) = (pads[0].1.clone(), pads[2].1.clone());
            let (a, b) = (pads[0].2, pads[2].2);
            let mid_a = crate::schematic::Point { x_nm: a.x_nm, y_nm: 0 };
            let mid_b = crate::schematic::Point { x_nm: b.x_nm, y_nm: 0 };
            for at in [mid_a, mid_b] {
                session
                    .apply(
                        crate::ADD_VIA,
                        &json!({"board":board,"at":at,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":session.revision()}),
                    )
                    .unwrap();
            }
            session
                .apply(
                    ADD_TRACKS,
                    &json!({"board":board,"layer":layers[0],"points":[a,mid_a],"width_nm":200_000,"expected_revision":session.revision()}),
                )
                .unwrap();
            session
                .apply(
                    ADD_TRACKS,
                    &json!({"board":board,"layer":layers[1],"points":[mid_a,mid_b],"width_nm":200_000,"expected_revision":session.revision()}),
                )
                .unwrap();
            session
                .apply(
                    ADD_TRACKS,
                    &json!({"board":board,"layer":layers[0],"points":[mid_b,b],"width_nm":200_000,"expected_revision":session.revision()}),
                )
                .unwrap();
            let reply = drop_query(&mut session, &target, &source, &[(load.clone(), "0.5")]).unwrap();
            let report = &reply["voltage_drop"];
            assert_eq!(report["status"], "calculated", "reasons: {}", report["reasons"]);
            let rho = 1.724e-8 * 1.0393;
            let tracks = rho * ((2. * (a.y_nm as f64) + (b.x_nm - a.x_nm) as f64) * 1e-9) / (0.0002 * 0.000035);
            let barrel = |plating: f64| rho * 1.55e-3 / (std::f64::consts::PI * plating * (300e-6 + plating));
            let expected_low = 0.5 * (tracks + 2. * barrel(35e-6));
            let expected_high = 0.5 * (tracks + 2. * barrel(20e-6));
            let low: f64 = report["loads"][0]["drop_v"]["optimistic"]["value"].as_str().unwrap().parse().unwrap();
            let high: f64 = report["loads"][0]["drop_v"]["pessimistic"]["value"].as_str().unwrap().parse().unwrap();
            assert!((low - expected_low).abs() < 1e-12, "low was {low}, expected {expected_low}");
            assert!((high - expected_high).abs() < 1e-12, "high was {high}, expected {expected_high}");
            assert!(high > low);
            assert_eq!(report["method"]["via"]["barrel_formula"], "R = rho * h / (pi * t * (d + t))");
            let kinds: Vec<&str> = report["edges"].as_array().unwrap().iter().map(|edge| edge["kind"].as_str().unwrap()).collect();
            assert!(kinds.contains(&"via_barrel"));
            assert_eq!(report["islands"], json!([]));

            // From the isolated pad, both layers form one island. Each barrel
            // belongs to it once, even though it has two layer contacts.
            let reply = drop_query(&mut session, &target, &pads[1].1, &[(load, "0.5")]).unwrap();
            let islands = reply["voltage_drop"]["islands"].as_array().unwrap();
            assert_eq!(islands.len(), 2);
            let board = view(&session);
            let mut objects: Vec<_> = board.tracks().iter().map(|track| track.id).collect();
            objects.extend(board.vias().iter().map(|via| via.id));
            objects.sort();
            assert_eq!(islands[1]["objects"], json!(objects));
        }

        /// A minimum-size 50 um finished hole via is not rejected by an inward-plating
        /// cutoff and reports both resistance drop and barrel capacity from A = pi*t*(d+t).
        #[test]
        fn minimum_finished_hole_via_is_calculated() {
            let mut session = routed_fixture();
            let board = view(&session).target.board;
            let layers = copper_layers(&session);
            known_thickness(&mut session, board);
            let (_, pads, target) = net_pads(&session);
            let (source, load) = (pads[0].1.clone(), pads[2].1.clone());
            let (a, b) = (pads[0].2, pads[2].2);
            let mid_a = crate::schematic::Point { x_nm: a.x_nm, y_nm: 0 };
            let mid_b = crate::schematic::Point { x_nm: b.x_nm, y_nm: 0 };
            for at in [mid_a, mid_b] {
                session
                    .apply(
                        crate::ADD_VIA,
                        &json!({"board":board,"at":at,"via_diameter_nm":200_000,"via_drill_nm":50_000,"expected_revision":session.revision()}),
                    )
                    .unwrap();
            }
            session
                .apply(
                    ADD_TRACKS,
                    &json!({"board":board,"layer":layers[0],"points":[a,mid_a],"width_nm":200_000,"expected_revision":session.revision()}),
                )
                .unwrap();
            session
                .apply(
                    ADD_TRACKS,
                    &json!({"board":board,"layer":layers[1],"points":[mid_a,mid_b],"width_nm":200_000,"expected_revision":session.revision()}),
                )
                .unwrap();
            session
                .apply(
                    ADD_TRACKS,
                    &json!({"board":board,"layer":layers[0],"points":[mid_b,b],"width_nm":200_000,"expected_revision":session.revision()}),
                )
                .unwrap();
            let reply = drop_query(&mut session, &target, &source, &[(load.clone(), "0.5")]).unwrap();
            let report = &reply["voltage_drop"];
            assert_eq!(report["status"], "calculated", "reasons: {}", report["reasons"]);
            let rho = 1.724e-8 * 1.0393;
            let tracks = rho * ((2. * (a.y_nm as f64) + (b.x_nm - a.x_nm) as f64) * 1e-9) / (0.0002 * 0.000035);
            let barrel = |plating: f64| rho * 1.55e-3 / (std::f64::consts::PI * plating * (50e-6 + plating));
            let expected_low = 0.5 * (tracks + 2. * barrel(35e-6));
            let expected_high = 0.5 * (tracks + 2. * barrel(20e-6));
            let low: f64 = report["loads"][0]["drop_v"]["optimistic"]["value"].as_str().unwrap().parse().unwrap();
            let high: f64 = report["loads"][0]["drop_v"]["pessimistic"]["value"].as_str().unwrap().parse().unwrap();
            assert!((low - expected_low).abs() < 1e-12, "low was {low}, expected {expected_low}");
            assert!((high - expected_high).abs() < 1e-12, "high was {high}, expected {expected_high}");
            let vias = report["vias"].as_array().unwrap();
            assert_eq!(vias.len(), 2);
            let cap_pess: f64 = vias[0]["capacity_a"]["pessimistic"]["value"].as_str().unwrap().parse().unwrap();
            let cap_opt: f64 = vias[0]["capacity_a"]["optimistic"]["value"].as_str().unwrap().parse().unwrap();
            assert!((cap_pess - 0.53162921).abs() < 1e-6, "pessimistic capacity was {cap_pess}");
            assert!((cap_opt - 0.91821432).abs() < 1e-6, "optimistic capacity was {cap_opt}");
        }

        /// A load with no copper path from the source is unsupported, not zero.
        #[test]
        fn unreachable_load_is_unsupported() {
            let (mut session, source, _, target, spare) = routed_path();
            let reply = drop_query(&mut session, &target, &source, &[(spare.clone(), "0.5")]).unwrap();
            let report = &reply["voltage_drop"];
            assert_eq!(report["status"], "unsupported");
            assert!(report["reasons"][0].as_str().unwrap().contains("not reachable"));
            let pin = |pad: &Value| format!("{}:{}", pad["footprint"].as_str().unwrap(), pad["pad"].as_str().unwrap());
            // The unrequested outer pin belongs to the same U-shaped island.
            let (_, pads, _) = net_pads(&session);
            let mut pins = [pin(&pads[0].1), pin(&pads[2].1)];
            pins.sort();
            let objects: std::collections::BTreeSet<_> = view(&session).tracks().iter().map(|track| track.id).collect();
            let routed = |source: bool| json!({"source":source,"pins":pins,"objects":objects,"fills":[]});
            let isolated = |source: bool| json!({"source":source,"pins":[pin(&spare)],"objects":[],"fills":[]});
            assert_eq!(report["islands"], json!([routed(true), isolated(false)]));

            let reply = drop_query(&mut session, &target, &spare, &[(source, "0.5")]).unwrap();
            assert_eq!(reply["voltage_drop"]["islands"], json!([isolated(true), routed(false)]));
        }

        /// Include the source, the load and the island with no requested load.
        #[test]
        fn disconnected_unrequested_pad_is_also_reported() {
            let mut session = routed_fixture();
            let board = view(&session).target.board;
            known_thickness(&mut session, board);
            let (_, pads, target) = net_pads(&session);
            let reply = drop_query(&mut session, &target, &pads[0].1, &[(pads[1].1.clone(), "0.5")]).unwrap();
            let islands = reply["voltage_drop"]["islands"].as_array().unwrap();
            assert_eq!(islands.len(), 3);
            for (index, (_, pad, _)) in pads.iter().enumerate() {
                let pin = format!("{}:{}", pad["footprint"].as_str().unwrap(), pad["pad"].as_str().unwrap());
                assert!(islands.iter().any(|island| island["pins"] == json!([pin]) && island["source"] == (index == 0)));
            }
        }

        /// A second parallel route between the same pads refuses to split current.
        #[test]
        fn parallel_paths_are_refused() {
            let (mut session, source, load, target, _) = routed_path();
            let board = view(&session).target.board;
            let layer = copper_layers(&session)[0];
            let (_, a, b) = outer_centers(&session);
            // The second route jogs sideways before dropping, so none of its
            // segments overlaps the first route's copper: the refusal comes from
            // the genuine alternative path, not from a duplicated edge.
            let low = a.y_nm - 4_000_000;
            session
                .apply(
                    ADD_TRACKS,
                    &json!({"board":board,"layer":layer,"points":[
                        {"x_nm":a.x_nm,"y_nm":a.y_nm},{"x_nm":a.x_nm + 1_000_000,"y_nm":a.y_nm},
                        {"x_nm":a.x_nm + 1_000_000,"y_nm":low},{"x_nm":b.x_nm + 1_000_000,"y_nm":low},
                        {"x_nm":b.x_nm + 1_000_000,"y_nm":b.y_nm},{"x_nm":b.x_nm,"y_nm":b.y_nm}],
                        "width_nm":200_000,"expected_revision":session.revision()}),
                )
                .unwrap();
            let reply = drop_query(&mut session, &target, &source, &[(load.clone(), "0.5")]).unwrap();
            let report = &reply["voltage_drop"];
            assert_eq!(report["status"], "unsupported");
            assert!(report["reasons"][0].as_str().unwrap().contains("parallel"));
        }

        /// A track crossing a zone without an endpoint inside it refuses the
        /// analysis: the zone parallels only part of the track, so joining both
        /// ends would short resistance that is still there.
        #[test]
        fn zone_crossing_is_unsupported() {
            let mut session = routed_fixture();
            let board = view(&session).target.board;
            let layer = copper_layers(&session)[0];
            let (_, pads, target) = net_pads(&session);
            let (source, load) = (pads[0].1.clone(), pads[2].1.clone());
            let net = target["net"].as_str().unwrap();
            let net_uuid: uuid::Uuid = net.parse().unwrap();
            let edge = view(&session).layers().into_iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id;
            session
                .apply(
                    crate::ADD_DRAWING,
                    &json!({"board":board,"layer":edge,"points":[
                        {"x_nm":-20_000_000,"y_nm":-20_000_000},{"x_nm":20_000_000,"y_nm":-20_000_000},
                        {"x_nm":20_000_000,"y_nm":20_000_000},{"x_nm":-20_000_000,"y_nm":20_000_000}],
                        "closed":true,"expected_revision":session.revision()}),
                )
                .unwrap();
            session
                .apply(
                    crate::board::zones::ADD_ZONE,
                    &json!({"board":board,"layer":layer,"points":[
                        {"x_nm":200_000,"y_nm":1_000_000},{"x_nm":17_000_000,"y_nm":1_000_000},
                        {"x_nm":17_000_000,"y_nm":3_000_000},{"x_nm":200_000,"y_nm":3_000_000}],
                        "net":net_uuid,"expected_revision":session.revision()}),
                )
                .unwrap();
            // A via-assigned track crossing the zone with both endpoints outside it.
            let crossing_start = crate::schematic::Point { x_nm: 5_000_000, y_nm: 0 };
            let crossing_end = crate::schematic::Point { x_nm: 5_000_000, y_nm: 4_000_000 };
            session.apply(crate::ADD_VIA, &json!({"board":board,"target":target,"at":crossing_start,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":session.revision()})).unwrap();
            session.apply(ADD_TRACKS, &json!({"board":board,"layer":layer,"points":[crossing_start,crossing_end],"width_nm":200_000,"expected_revision":session.revision()})).unwrap();
            session.apply(crate::REFILL_ZONES, &json!({"board":board})).unwrap();
            let reply = drop_query(&mut session, &target, &source, &[(load.clone(), "0.5")]).unwrap();
            let report = &reply["voltage_drop"];
            assert_eq!(report["status"], "unsupported", "reasons: {}", report["reasons"]);
            assert!(report["reasons"][0].as_str().unwrap().contains("crosses a filled zone"));
        }

        /// A zone-fed net with its board outline, poured zone and pads resolved.
        pub(crate) fn zone_fed_net() -> (crate::Session, Value, Value, Value) {
            zone_strips(&[(200_000, 17_000_000)])
        }

        /// Pour horizontal strips across the fixture's row of pads.
        fn zone_strips(strips: &[(i64, i64)]) -> (crate::Session, Value, Value, Value) {
            let mut session = routed_fixture();
            let board = view(&session).target.board;
            let layer = copper_layers(&session)[0];
            let (_, pads, target) = net_pads(&session);
            let (source, load) = (pads[0].1.clone(), pads[2].1.clone());
            let net = target["net"].as_str().unwrap();
            let net_uuid: uuid::Uuid = net.parse().unwrap();
            let edge = view(&session).layers().into_iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id;
            session
                .apply(
                    crate::ADD_DRAWING,
                    &json!({"board":board,"layer":edge,"points":[
                        {"x_nm":-20_000_000,"y_nm":-20_000_000},{"x_nm":20_000_000,"y_nm":-20_000_000},
                        {"x_nm":20_000_000,"y_nm":20_000_000},{"x_nm":-20_000_000,"y_nm":20_000_000}],
                        "closed":true,"expected_revision":session.revision()}),
                )
                .unwrap();
            for &(left, right) in strips {
                session
                    .apply(
                        crate::board::zones::ADD_ZONE,
                        &json!({"board":board,"layer":layer,"points":[
                            {"x_nm":left,"y_nm":1_000_000},{"x_nm":right,"y_nm":1_000_000},
                            {"x_nm":right,"y_nm":3_000_000},{"x_nm":left,"y_nm":3_000_000}],
                            "net":net_uuid,"expected_revision":session.revision()}),
                    )
                    .unwrap();
            }
            session.apply(REFILL_ZONES, &json!({"board":board})).unwrap();
            (session, source, load, target)
        }

        /// The strips share only fill, not a pad or any routed object. The third pad is isolated.
        #[test]
        fn overlapping_fills_join_pins_before_reachability_and_island_reporting() {
            let (mut session, left, isolated, target) = zone_strips(&[(200_000, 5_000_000), (4_000_000, 10_000_000)]);
            let (_, pads, _) = net_pads(&session);
            let middle = &pads[1].1;
            let layer = copper_layers(&session)[0];
            let mut zones: Vec<_> = view(&session).zones().iter().map(|zone| zone.id).collect();
            zones.sort();
            assert_eq!(zones.len(), 2);
            let fills: Vec<_> = zones.iter().map(|id| (*id, layer, 0)).collect();
            let pin = |pad: &Value| format!("{}:{}", pad["footprint"].as_str().unwrap(), pad["pad"].as_str().unwrap());
            let mut pins = [pin(&left), pin(middle)];
            pins.sort();

            let reply = drop_query(&mut session, &target, &isolated, &[(left.clone(), "0.5")]).unwrap();
            let strips = |source: bool| json!({"source":source,"pins":pins,"objects":zones,"fills":fills});
            let spare = |source: bool| json!({"source":source,"pins":[pin(&isolated)],"objects":[],"fills":[]});
            assert_eq!(reply["voltage_drop"]["islands"], json!([spare(true), strips(false)]));
            let reply = drop_query(&mut session, &target, &left, &[(isolated.clone(), "0.5")]).unwrap();
            assert_eq!(reply["voltage_drop"]["islands"], json!([strips(true), spare(false)]));
            let reply = drop_query(&mut session, &target, &left, &[(middle.clone(), "0.5")]).unwrap();
            assert_eq!(reply["voltage_drop"]["status"], "calculated");
        }

        /// A zone-fed path is one equipotential node: the drop is exactly zero and
        /// the fill's contacts carry the connectivity.
        #[test]
        fn zone_path_reports_zero_drop() {
            let (mut session, source, load, target) = zone_fed_net();
            let reply = drop_query(&mut session, &target, &source, &[(load.clone(), "0.5")]).unwrap();
            let report = &reply["voltage_drop"];
            assert_eq!(report["status"], "calculated", "reasons: {}", report["reasons"]);
            let drop: f64 = report["loads"][0]["drop_v"]["optimistic"]["value"].as_str().unwrap().parse().unwrap();
            assert_eq!(drop, 0.);
        }

        /// Both address forms of one registered net analyze the same copper: a
        /// derived anchor resolves to the registry identity, so the zone-fed path
        /// reports the same zero drop as the persistent address.
        #[test]
        fn derived_target_matches_persistent_analysis() {
            let (mut session, source, load, target) = zone_fed_net();
            let derived = {
                let project = session.project().unwrap();
                let registry = project.inspect_net_registry().unwrap();
                let net = registry["nets"].as_array().unwrap().iter().find(|net| net["id"] == target["net"]).unwrap();
                json!({"kind":"derived","anchor":net["anchor"]})
            };
            let reply = drop_query(&mut session, &derived, &source, &[(load.clone(), "0.5")]).unwrap();
            let report = &reply["voltage_drop"];
            assert_eq!(report["status"], "calculated", "reasons: {}", report["reasons"]);
            let drop: f64 = report["loads"][0]["drop_v"]["optimistic"]["value"].as_str().unwrap().parse().unwrap();
            assert_eq!(drop, 0.);
        }

        /// Two branches meeting a wide trunk from opposite sides at the same
        /// position stay connected: the trunk's own copper joins the two contacts
        /// across their zero-length interval.
        #[test]
        fn opposite_side_taps_across_a_wide_trunk_stay_connected() {
            let mut session = routed_fixture();
            let board = view(&session).target.board;
            let layer = copper_layers(&session)[0];
            known_thickness(&mut session, board);
            let (_, pads, target) = net_pads(&session);
            let (source, load) = (pads[0].1.clone(), pads[1].1.clone());
            let (a, middle, b) = (pads[0].2, pads[1].2, pads[2].2);
            // A 0.5 mm trunk from the left pad to the right pad through y = 0.
            session
                .apply(
                    ADD_TRACKS,
                    &json!({"board":board,"layer":layer,"points":[
                        {"x_nm":a.x_nm,"y_nm":a.y_nm},{"x_nm":a.x_nm,"y_nm":0},
                        {"x_nm":b.x_nm,"y_nm":0},{"x_nm":b.x_nm,"y_nm":b.y_nm}],
                        "width_nm":500_000,"expected_revision":session.revision()}),
                )
                .unwrap();
            // The middle pad's branch ends inside the trunk from above; a
            // via-assigned branch ends inside it from below at the same position.
            session
                .apply(
                    ADD_TRACKS,
                    &json!({"board":board,"layer":layer,"points":[
                    {"x_nm":middle.x_nm,"y_nm":middle.y_nm},{"x_nm":middle.x_nm,"y_nm":100_000}],
                    "width_nm":200_000,"expected_revision":session.revision()}),
                )
                .unwrap();
            let below = crate::schematic::Point { x_nm: middle.x_nm, y_nm: -1_500_000 };
            session.apply(crate::ADD_VIA, &json!({"board":board,"target":target,"at":below,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":session.revision()})).unwrap();
            session
                .apply(
                    ADD_TRACKS,
                    &json!({"board":board,"layer":layer,"points":[
                    below,{"x_nm":middle.x_nm,"y_nm":-100_000}],
                    "width_nm":200_000,"expected_revision":session.revision()}),
                )
                .unwrap();
            let reply = drop_query(&mut session, &target, &source, &[(load.clone(), "0.5")]).unwrap();
            let report = &reply["voltage_drop"];
            assert_eq!(report["status"], "calculated", "reasons: {}", report["reasons"]);
            let rho = 1.724e-8 * 1.0393;
            let ohms = |nm: i64, width: i64| rho * (nm as f64) * 1e-9 / (width as f64 * 1e-9 * 0.000035);
            let expected = 0.5 * (ohms(a.y_nm, 500_000) + ohms(middle.x_nm - a.x_nm, 500_000) + ohms(middle.y_nm - 100_000, 200_000));
            let drop: f64 = report["loads"][0]["drop_v"]["optimistic"]["value"].as_str().unwrap().parse().unwrap();
            assert!((drop - expected).abs() < 1e-9, "drop was {drop}, expected {expected}");
        }

        /// The default preset leaves thickness unspecified, and the report says so
        /// instead of guessing a drop.
        #[test]
        fn unknown_thickness_reports_unknown() {
            let mut session = routed_fixture();
            let board = view(&session).target.board;
            let layer = copper_layers(&session)[0];
            let (_, pads, target) = net_pads(&session);
            let (source, load) = (pads[0].1.clone(), pads[2].1.clone());
            let (a, b) = (pads[0].2, pads[2].2);
            let low = a.y_nm - 3_000_000;
            session
                .apply(
                    ADD_TRACKS,
                    &json!({"board":board,"layer":layer,"points":[
                        {"x_nm":a.x_nm,"y_nm":a.y_nm},{"x_nm":a.x_nm,"y_nm":low},
                        {"x_nm":b.x_nm,"y_nm":low},{"x_nm":b.x_nm,"y_nm":b.y_nm}],
                        "width_nm":200_000,"expected_revision":session.revision()}),
                )
                .unwrap();
            let reply = drop_query(&mut session, &target, &source, &[(load.clone(), "0.5")]).unwrap();
            let report = &reply["voltage_drop"];
            assert_eq!(report["status"], "unknown");
            assert!(report["reasons"][0].as_str().unwrap().contains("thickness"));
        }

        /// A mid-span T-tap splits the trunk at the contact point: the shared
        /// trunk carries both loads' currents and each drop matches the analytic
        /// split, pinning the centroid approximation's arithmetic.
        #[test]
        fn t_tap_splits_the_trunk_and_resolves_branch_currents() {
            let mut session = routed_fixture();
            let board = view(&session).target.board;
            let layer = copper_layers(&session)[0];
            known_thickness(&mut session, board);
            let (_, pads, target) = net_pads(&session);
            let (source, middle, load) = (pads[0].1.clone(), pads[1].1.clone(), pads[2].1.clone());
            let (a, b) = (pads[0].2, pads[2].2);
            let low = a.y_nm - 3_000_000;
            let tap_root = crate::schematic::Point { x_nm: pads[1].2.x_nm, y_nm: low };
            session
                .apply(
                    ADD_TRACKS,
                    &json!({"board":board,"layer":layer,"points":[
                        {"x_nm":a.x_nm,"y_nm":a.y_nm},{"x_nm":a.x_nm,"y_nm":low},
                        {"x_nm":b.x_nm,"y_nm":low},{"x_nm":b.x_nm,"y_nm":b.y_nm}],
                        "width_nm":200_000,"expected_revision":session.revision()}),
                )
                .unwrap();
            session
                .apply(
                    ADD_TRACKS,
                    &json!({"board":board,"layer":layer,"points":[tap_root,pads[1].2],"width_nm":200_000,"expected_revision":session.revision()}),
                )
                .unwrap();
            let reply = drop_query(&mut session, &target, &source, &[(middle.clone(), "0.5"), (load.clone(), "0.5")]).unwrap();
            let report = &reply["voltage_drop"];
            assert_eq!(report["status"], "calculated", "reasons: {}", report["reasons"]);
            let rho = 1.724e-8 * 1.0393;
            let ohms = |nm: i64| rho * (nm as f64) * 1e-9 / (0.0002 * 0.000035);
            let trunk_to_tap = a.y_nm - low + (tap_root.x_nm - a.x_nm);
            let tap = pads[1].2.y_nm - low;
            let trunk_after_tap = (b.x_nm - tap_root.x_nm) + (b.y_nm - low);
            let expected_middle = 1.0 * ohms(trunk_to_tap) + 0.5 * ohms(tap);
            let expected_load = 1.0 * ohms(trunk_to_tap) + 0.5 * ohms(trunk_after_tap);
            let drop_middle: f64 = report["loads"][0]["drop_v"]["optimistic"]["value"].as_str().unwrap().parse().unwrap();
            let drop_load: f64 = report["loads"][1]["drop_v"]["optimistic"]["value"].as_str().unwrap().parse().unwrap();
            assert!((drop_middle - expected_middle).abs() < 1e-9, "middle was {drop_middle}, expected {expected_middle}");
            assert!((drop_load - expected_load).abs() < 1e-9, "load was {drop_load}, expected {expected_load}");
            // The shared trunk front carries both loads; the branches carry one each.
            let edges: Vec<(f64, f64)> = report["edges"]
                .as_array()
                .unwrap()
                .iter()
                .map(|edge| {
                    (
                        edge["current_a"]["optimistic"]["value"].as_str().unwrap().parse().unwrap(),
                        edge["current_a"]["pessimistic"]["value"].as_str().unwrap().parse().unwrap(),
                    )
                })
                .collect();
            assert_eq!(edges.iter().filter(|(low, _)| (*low - 1.0).abs() < 1e-12).count(), 2, "trunk edges: {edges:?}");
            assert_eq!(edges.iter().filter(|(low, _)| (*low - 0.5).abs() < 1e-12).count(), 3, "branch edges: {edges:?}");
        }

        /// An arc path between two pads reports its true swept length: the arc
        /// joins each pad at its endpoint, and the drop matches the analytic
        /// semicircle. Before the junction fix, any arc contact refused the net.
        #[test]
        fn arc_path_reports_true_swept_drop() {
            let mut session = routed_fixture();
            let board = view(&session).target.board;
            let layer = copper_layers(&session)[0];
            known_thickness(&mut session, board);
            let (_, pads, target) = net_pads(&session);
            let (source, load) = (pads[0].1.clone(), pads[2].1.clone());
            let (a, b) = (pads[0].2, pads[2].2);
            let center = crate::schematic::Point { x_nm: (a.x_nm + b.x_nm) / 2, y_nm: a.y_nm };
            let arc = json!({
                "id": uuid::Uuid::from_u128(0x72636170_0000_4000_8000_000000000002),
                "layer": layer,
                "width_nm": 200_000,
                "center": center,
                "start": a,
                "end": b,
                "direction": "clockwise"
            });
            session.apply(crate::board::arc::SET_ARCS, &json!({"board":board,"arcs":[arc],"expected_revision":session.revision()})).unwrap();
            let reply = drop_query(&mut session, &target, &source, &[(load.clone(), "0.5")]).unwrap();
            let report = &reply["voltage_drop"];
            assert_eq!(report["status"], "calculated", "reasons: {}", report["reasons"]);
            let radius = ((b.x_nm - a.x_nm) / 2) as f64;
            let swept = std::f64::consts::PI * radius;
            let expected = 0.5 * 1.724e-8 * 1.0393 * swept * 1e-9 / (0.0002 * 0.000035);
            let drop: f64 = report["loads"][0]["drop_v"]["optimistic"]["value"].as_str().unwrap().parse().unwrap();
            assert!((drop - expected).abs() < 1e-9, "drop was {drop}, expected {expected}");
            assert_eq!(report["edge_total"], 1);
            assert_eq!(report["edges"][0]["kind"], "arc");
        }

        /// A tap landing on an arc's centerline near its end splits the arc at that
        /// junction: the sub-arc lengths and the tap's own drop both match the
        /// analytic split, so a split placed at the wrong location fails.
        #[test]
        fn tap_near_the_end_of_an_arc_splits_at_the_junction() {
            let mut session = routed_fixture();
            let board = view(&session).target.board;
            let layer = copper_layers(&session)[0];
            known_thickness(&mut session, board);
            let (_, pads, target) = net_pads(&session);
            let (source, load) = (pads[0].1.clone(), pads[1].1.clone());
            let (a, b) = (pads[0].2, pads[2].2);
            let center = crate::schematic::Point { x_nm: (a.x_nm + b.x_nm) / 2, y_nm: a.y_nm };
            let arc = json!({
                "id": uuid::Uuid::from_u128(0x72636170_0000_4000_8000_000000000003),
                "layer": layer,
                "width_nm": 200_000,
                "center": center,
                "start": a,
                "end": b,
                "direction": "clockwise"
            });
            // A tap from the middle pad — the arc's center — landing on the arc's
            // centerline 0.3 rad before its end. The tap is routed before the arcs,
            // because board edits refuse arc boards.
            let angle = -0.3_f64;
            let radius = ((b.x_nm - a.x_nm) / 2) as f64;
            let landing = crate::schematic::Point {
                x_nm: (center.x_nm as f64 + radius * angle.cos()).round() as i64,
                y_nm: (center.y_nm as f64 + radius * angle.sin()).round() as i64,
            };
            session
                .apply(
                    ADD_TRACKS,
                    &json!({"board":board,"layer":layer,"points":[pads[1].2,landing],"width_nm":200_000,"expected_revision":session.revision()}),
                )
                .unwrap();
            session.apply(crate::board::arc::SET_ARCS, &json!({"board":board,"arcs":[arc],"expected_revision":session.revision()})).unwrap();
            let reply = drop_query(&mut session, &target, &source, &[(load.clone(), "0.5")]).unwrap();
            let report = &reply["voltage_drop"];
            assert_eq!(report["status"], "calculated", "reasons: {}", report["reasons"]);
            let rho = 1.724e-8 * 1.0393;
            let ohms = |nm: f64| rho * nm * 1e-9 / (0.0002 * 0.000035);
            // The tap runs from the arc's center to the circle, so its length is
            // the radius; the arc carries only the swept span before the junction.
            let offset = std::f64::consts::TAU - 0.3 - std::f64::consts::PI;
            let expected = 0.5 * (ohms(radius * offset) + ohms(radius));
            let drop: f64 = report["loads"][0]["drop_v"]["optimistic"]["value"].as_str().unwrap().parse().unwrap();
            // Sub-nanometre coordinate rounding moves the split by a similar scale.
            assert!((drop - expected).abs() < 1e-7, "drop was {drop}, expected {expected}");
        }

        /// A straight centerline crossing an arc meets it exactly at the crossing:
        /// both split there, the stub beyond carries no current, and the drop
        /// matches the sub-arc plus the live half of the straight. Without the
        /// line-circle witness this fixture refuses as a width-only overlap.
        #[test]
        fn crossing_an_arc_midspan_splits_both_at_the_junction() {
            let mut session = routed_fixture();
            let board = view(&session).target.board;
            let layer = copper_layers(&session)[0];
            known_thickness(&mut session, board);
            let (_, pads, target) = net_pads(&session);
            let (source, load) = (pads[0].1.clone(), pads[1].1.clone());
            let (a, b) = (pads[0].2, pads[2].2);
            let center = crate::schematic::Point { x_nm: (a.x_nm + b.x_nm) / 2, y_nm: a.y_nm };
            let arc = json!({
                "id": uuid::Uuid::from_u128(0x72636170_0000_4000_8000_000000000004),
                "layer": layer,
                "width_nm": 200_000,
                "center": center,
                "start": a,
                "end": b,
                "direction": "clockwise"
            });
            // A straight from the middle pad — the arc's center — through the arc
            // and beyond it, crossing the centerline 0.3 rad before the arc's end.
            let angle = -0.3_f64;
            let radius = ((b.x_nm - a.x_nm) / 2) as f64;
            let beyond = crate::schematic::Point {
                x_nm: (center.x_nm as f64 + 1.3 * radius * angle.cos()).round() as i64,
                y_nm: (center.y_nm as f64 + 1.3 * radius * angle.sin()).round() as i64,
            };
            session
                .apply(
                    ADD_TRACKS,
                    &json!({"board":board,"layer":layer,"points":[pads[1].2,beyond],"width_nm":200_000,"expected_revision":session.revision()}),
                )
                .unwrap();
            session.apply(crate::board::arc::SET_ARCS, &json!({"board":board,"arcs":[arc],"expected_revision":session.revision()})).unwrap();
            let reply = drop_query(&mut session, &target, &source, &[(load.clone(), "0.5")]).unwrap();
            let report = &reply["voltage_drop"];
            assert_eq!(report["status"], "calculated", "reasons: {}", report["reasons"]);
            let rho = 1.724e-8 * 1.0393;
            let ohms = |nm: f64| rho * nm * 1e-9 / (0.0002 * 0.000035);
            let offset = std::f64::consts::TAU - 0.3 - std::f64::consts::PI;
            let expected = 0.5 * (ohms(radius * offset) + ohms(radius));
            let drop: f64 = report["loads"][0]["drop_v"]["optimistic"]["value"].as_str().unwrap().parse().unwrap();
            assert!((drop - expected).abs() < 1e-7, "drop was {drop}, expected {expected}");
        }

        /// A tap landing within half a width of an arc's end still splits at the
        /// junction: the sub-arc beyond it carries no current. Endpoint absorption
        /// within the width would inflate the drop by the leftover sliver.
        #[test]
        fn a_tap_within_half_a_width_of_an_arcs_end_still_splits() {
            let mut session = routed_fixture();
            let board = view(&session).target.board;
            let layer = copper_layers(&session)[0];
            known_thickness(&mut session, board);
            let (_, pads, target) = net_pads(&session);
            let (source, load) = (pads[0].1.clone(), pads[1].1.clone());
            let (a, b) = (pads[0].2, pads[2].2);
            let center = crate::schematic::Point { x_nm: (a.x_nm + b.x_nm) / 2, y_nm: a.y_nm };
            let arc = json!({
                "id": uuid::Uuid::from_u128(0x72636170_0000_4000_8000_000000000005),
                "layer": layer,
                "width_nm": 200_000,
                "center": center,
                "start": a,
                "end": b,
                "direction": "clockwise"
            });
            // The tap lands 50 µm of arc before the end: within the half-width
            // endpoint absorption of the old rule, but a real split.
            let radius = ((b.x_nm - a.x_nm) / 2) as f64;
            let sliver = 50_000_f64;
            let angle = -(sliver / radius);
            let landing = crate::schematic::Point {
                x_nm: (center.x_nm as f64 + radius * angle.cos()).round() as i64,
                y_nm: (center.y_nm as f64 + radius * angle.sin()).round() as i64,
            };
            session
                .apply(
                    ADD_TRACKS,
                    &json!({"board":board,"layer":layer,"points":[pads[1].2,landing],"width_nm":200_000,"expected_revision":session.revision()}),
                )
                .unwrap();
            session.apply(crate::board::arc::SET_ARCS, &json!({"board":board,"arcs":[arc],"expected_revision":session.revision()})).unwrap();
            let reply = drop_query(&mut session, &target, &source, &[(load.clone(), "0.5")]).unwrap();
            let report = &reply["voltage_drop"];
            assert_eq!(report["status"], "calculated", "reasons: {}", report["reasons"]);
            let rho = 1.724e-8 * 1.0393;
            let ohms = |nm: f64| rho * nm * 1e-9 / (0.0002 * 0.000035);
            let swept_before_split = std::f64::consts::PI * radius - sliver;
            let expected = 0.5 * (ohms(swept_before_split) + ohms(radius));
            let drop: f64 = report["loads"][0]["drop_v"]["optimistic"]["value"].as_str().unwrap().parse().unwrap();
            assert!((drop - expected).abs() < 1e-6, "drop was {drop}, expected {expected}");
        }

        /// A straight chord crossing the same arc twice forms parallel copper
        /// paths between the two junctions: the tree refuses instead of
        /// estimating through a single junction, per the review round.
        #[test]
        fn a_straight_crossing_an_arc_twice_is_unsupported() {
            let mut session = routed_fixture();
            let board = view(&session).target.board;
            let layer = copper_layers(&session)[0];
            known_thickness(&mut session, board);
            let (_, pads, target) = net_pads(&session);
            let (source, load) = (pads[0].1.clone(), pads[2].1.clone());
            let (a, b) = (pads[0].2, pads[2].2);
            let center = crate::schematic::Point { x_nm: (a.x_nm + b.x_nm) / 2, y_nm: a.y_nm };
            let arc = json!({
                "id": uuid::Uuid::from_u128(0x72636170_0000_4000_8000_000000000006),
                "layer": layer,
                "width_nm": 200_000,
                "center": center,
                "start": a,
                "end": b,
                "direction": "clockwise"
            });
            // A via-assigned chord 4 mm above the arc's center crosses the
            // semicircle at two distinct angles inside the sweep.
            let radius = ((b.x_nm - a.x_nm) / 2) as f64;
            let chord_y = center.y_nm - 4_000_000;
            let half_chord = (radius * radius - 4_000_000_f64 * 4_000_000_f64).sqrt();
            let chord_start = crate::schematic::Point { x_nm: center.x_nm - half_chord as i64 - 500_000, y_nm: chord_y };
            let chord_end = crate::schematic::Point { x_nm: center.x_nm + half_chord as i64 + 500_000, y_nm: chord_y };
            session.apply(crate::ADD_VIA, &json!({"board":board,"target":target,"at":chord_start,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":session.revision()})).unwrap();
            session
                .apply(
                    ADD_TRACKS,
                    &json!({"board":board,"layer":layer,"points":[chord_start,chord_end],"width_nm":200_000,"expected_revision":session.revision()}),
                )
                .unwrap();
            session.apply(crate::board::arc::SET_ARCS, &json!({"board":board,"arcs":[arc],"expected_revision":session.revision()})).unwrap();
            let reply = drop_query(&mut session, &target, &source, &[(load.clone(), "0.5")]).unwrap();
            let report = &reply["voltage_drop"];
            assert_eq!(report["status"], "unsupported", "reasons: {}", report["reasons"]);
            assert!(report["reasons"][0].as_str().unwrap().contains("parallel copper paths"), "reasons: {}", report["reasons"]);
        }

        /// Two same-net arcs sharing an endpoint and crossing again inside both
        /// sweeps form parallel copper between the junctions, using the review's
        /// geometry: 5 mm radii, centers (0, 0) and (6, 0), both starting at
        /// (3, 4) and sweeping through (3, -4).
        #[test]
        fn two_arcs_crossing_twice_are_unsupported() {
            let mut session = routed_fixture();
            let board = view(&session).target.board;
            let layer = copper_layers(&session)[0];
            known_thickness(&mut session, board);
            let (_, pads, target) = net_pads(&session);
            let (source, load) = (pads[0].1.clone(), pads[2].1.clone());
            let shared_start = crate::schematic::Point { x_nm: 3_000_000, y_nm: 4_000_000 };
            session.apply(crate::ADD_VIA, &json!({"board":board,"target":target,"at":shared_start,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":session.revision()})).unwrap();
            let first = json!({
                "id": uuid::Uuid::from_u128(0x72636170_0000_4000_8000_000000000007),
                "layer": layer,
                "width_nm": 200_000,
                "center": {"x_nm": 0, "y_nm": 0},
                "start": shared_start,
                "end": {"x_nm": 0, "y_nm": -5_000_000},
                "direction": "counterclockwise"
            });
            let second = json!({
                "id": uuid::Uuid::from_u128(0x72636170_0000_4000_8000_000000000008),
                "layer": layer,
                "width_nm": 200_000,
                "center": {"x_nm": 6_000_000, "y_nm": 0},
                "start": shared_start,
                "end": {"x_nm": 6_000_000, "y_nm": -5_000_000},
                "direction": "clockwise"
            });
            session.apply(crate::board::arc::SET_ARCS, &json!({"board":board,"arcs":[first,second],"expected_revision":session.revision()})).unwrap();
            let reply = drop_query(&mut session, &target, &source, &[(load.clone(), "0.5")]).unwrap();
            let report = &reply["voltage_drop"];
            assert_eq!(report["status"], "unsupported", "reasons: {}", report["reasons"]);
            assert!(report["reasons"][0].as_str().unwrap().contains("parallel copper paths"), "reasons: {}", report["reasons"]);
        }

        /// A comb of one thousand teeth splits the spine at every contact and the
        /// shared listing budget reports the totals with the omitted remainder.
        #[test]
        fn edge_truncation_reports_totals() {
            let mut session = routed_fixture();
            let board = view(&session).target.board;
            let layer = copper_layers(&session)[0];
            known_thickness(&mut session, board);
            let (_, pads, target) = net_pads(&session);
            let (source, pad) = (pads[0].1.clone(), pads[0].2);
            let spine_y = pad.y_nm - 7_000_000;
            let start = crate::schematic::Point { x_nm: pad.x_nm, y_nm: pad.y_nm };
            let turn = crate::schematic::Point { x_nm: pad.x_nm, y_nm: spine_y };
            session
                .apply(
                    ADD_TRACKS,
                    &json!({"board":board,"layer":layer,"points":[start,turn],"width_nm":60_000,"expected_revision":session.revision()}),
                )
                .unwrap();
            let spine_end = crate::schematic::Point { x_nm: pad.x_nm + 250_500_000, y_nm: spine_y };
            session
                .apply(
                    ADD_TRACKS,
                    &json!({"board":board,"layer":layer,"points":[turn,spine_end],"width_nm":60_000,"expected_revision":session.revision()}),
                )
                .unwrap();
            for index in 0..1000 {
                let x = pad.x_nm + 250_000 + index * 250_000;
                let root = crate::schematic::Point { x_nm: x, y_nm: spine_y };
                let tip = crate::schematic::Point { x_nm: x, y_nm: spine_y + 1_000_000 };
                session
                    .apply(
                        ADD_TRACKS,
                        &json!({"board":board,"layer":layer,"points":[root,tip],"width_nm":60_000,"expected_revision":session.revision()}),
                    )
                    .unwrap();
            }
            // A load at the source itself keeps the tree valid while the comb lists.
            let reply = drop_query(&mut session, &target, &source, &[(source.clone(), "0.5")]).unwrap();
            let report = &reply["voltage_drop"];
            assert_eq!(report["status"], "calculated", "reasons: {}", report["reasons"]);
            assert_eq!(report["edge_total"], 2002);
            assert_eq!(report["edges"].as_array().unwrap().len(), 1000);
            assert_eq!(report["edges_omitted"], 1002);
        }

        /// Build a single layer-change fixture with the load footprint flipped to the
        /// back layer and 4 symmetric parallel vias connecting Top and Bottom.
        fn parallel_four_via_fixture(drills_nm: [i64; 4]) -> (crate::Session, Value, Value, Value, Vec<uuid::Uuid>) {
            let mut session = routed_fixture();
            let board = view(&session).target.board;
            let layers = copper_layers(&session);
            known_thickness(&mut session, board);
            let (_, pads_before, _) = net_pads(&session);
            let load_fp_name = pads_before[2].1["footprint"].as_str().unwrap().to_owned();
            let load_fp = view(&session).footprints().find(|fp| fp.id == load_fp_name).unwrap();
            let (fx, fy, frot) = (load_fp.position.x_nm, load_fp.position.y_nm, load_fp.rotation);
            session
                .apply(
                    crate::SET_FOOTPRINT_TRANSFORM,
                    &json!({
                        "board": board,
                        "footprint": load_fp_name,
                        "x_nm": fx,
                        "y_nm": fy,
                        "rotation": frot,
                        "side": "back",
                        "expected_revision": session.revision()
                    }),
                )
                .unwrap();
            let (_, pads, target) = net_pads(&session);
            let (source, load) = (pads[0].1.clone(), pads[2].1.clone());
            let (a, b) = (pads[0].2, pads[2].2);
            let hub = crate::schematic::Point { x_nm: a.x_nm.midpoint(b.x_nm), y_nm: 0 };
            let offsets = [(-2_000_000, -2_000_000), (2_000_000, -2_000_000), (-2_000_000, 2_000_000), (2_000_000, 2_000_000)];
            let mut via_ids = Vec::with_capacity(4);
            for ((dx, dy), drill_nm) in offsets.into_iter().zip(drills_nm) {
                let at = crate::schematic::Point { x_nm: hub.x_nm + dx, y_nm: hub.y_nm + dy };
                let before: std::collections::BTreeSet<_> = view(&session).vias().iter().map(|v| v.id).collect();
                session
                    .apply(
                        crate::ADD_VIA,
                        &json!({
                            "board": board,
                            "at": at,
                            "via_diameter_nm": drill_nm + 400_000,
                            "via_drill_nm": drill_nm,
                            "expected_revision": session.revision()
                        }),
                    )
                    .unwrap();
                let added = view(&session).vias().iter().find(|v| !before.contains(&v.id)).unwrap().id;
                via_ids.push(added);
            }
            // Top tree: source pad -> hub, plus 4 equal spokes from hub to each via.
            session
                .apply(
                    ADD_TRACKS,
                    &json!({"board":board,"layer":layers[0],"points":[a,hub],"width_nm":500_000,"expected_revision":session.revision()}),
                )
                .unwrap();
            // Bottom tree: hub -> load pad, plus 4 equal spokes from hub to each via.
            session
                .apply(
                    ADD_TRACKS,
                    &json!({"board":board,"layer":layers[1],"points":[hub,b],"width_nm":500_000,"expected_revision":session.revision()}),
                )
                .unwrap();
            for (dx, dy) in offsets {
                let at = crate::schematic::Point { x_nm: hub.x_nm + dx, y_nm: hub.y_nm + dy };
                for layer in [layers[0], layers[1]] {
                    session
                        .apply(
                            ADD_TRACKS,
                            &json!({"board":board,"layer":layer,"points":[hub,at],"width_nm":500_000,"expected_revision":session.revision()}),
                        )
                        .unwrap();
                }
            }
            (session, source, load, target, via_ids)
        }

        /// A 10 A net changing layer through 4 equal vias splits into 2.5 A +/- 2% per
        /// via within barrel limits; removing 3 vias leaves the remaining via carrying
        /// 10 A and flagged against its barrel limit. Also verifies the 2 A 4-via share sum.
        #[test]
        fn parallel_four_via_array_10a_and_single_via_over_limit() {
            let (mut session, source, load, target, via_ids) = parallel_four_via_fixture([800_000; 4]);
            let rev_before = session.revision();

            // Issue #1270 check: 2 A through 4 equal vias reports 4 shares summing to 2 A.
            let reply_2a = drop_query(&mut session, &target, &source, &[(load.clone(), "2")]).unwrap();
            assert_eq!(session.revision(), rev_before, "voltage drop analysis must be read-only");
            let report_2a = &reply_2a["voltage_drop"];
            assert_eq!(report_2a["status"], "calculated", "reasons: {}", report_2a["reasons"]);
            assert_eq!(report_2a["version"], 2, "calculated v1 promises bounds, not scenarios");
            assert_eq!(report_2a["uniform_plating_scenarios_only"], true);
            let request = json!({"target":target,"source":source,"loads":[{"target":load,"current":{"value":"2","unit":"A"}}],
                "temperature_rise":{"value":"10","unit":"K"},"source_voltage":{"value":"5","unit":"V"}});
            let supplied = session.execute(VOLTAGE_DROP, &request).unwrap();
            assert_pin_voltage(&supplied["voltage_drop"], 5.);
            assert_eq!(supplied["voltage_drop"]["loads"][0]["drop_v"], report_2a["loads"][0]["drop_v"]);
            let vias_2a = report_2a["vias"].as_array().unwrap();
            assert_eq!(vias_2a.len(), 4);
            let sum_2a: f64 = vias_2a.iter().map(|v| v["current_a"]["pessimistic"]["value"].as_str().unwrap().parse::<f64>().unwrap()).sum();
            let share_sum_2a: f64 = vias_2a.iter().map(|v| v["share"]["pessimistic"].as_f64().unwrap()).sum();
            assert!((sum_2a - 2.0).abs() < 1e-6, "sum was {sum_2a}");
            assert!((share_sum_2a - 1.0).abs() < 1e-9, "share sum was {share_sum_2a}");

            // Done test part 1: 10 A through 4 equal 0.8 mm vias -> 2.5 A +/- 2% each, no overload in either run.
            let reply_10a = drop_query(&mut session, &target, &source, &[(load.clone(), "10")]).unwrap();
            assert_eq!(session.revision(), rev_before);
            let report_10a = &reply_10a["voltage_drop"];
            assert_eq!(report_10a["status"], "calculated", "reasons: {}", report_10a["reasons"]);
            let low = report_10a["loads"][0]["drop_v"]["optimistic"]["value"].as_str().unwrap().parse::<f64>().unwrap();
            assert!(low > 0.01, "both scenarios exceed the requested budget");
            assert!(report_10a["findings"].as_array().unwrap().iter().all(|f| f["kind"] != "voltage_drop"));
            let vias = report_10a["vias"].as_array().unwrap();
            assert_eq!(vias.len(), 4);
            assert_eq!(report_10a["via_total"], 4);
            assert_eq!(report_10a["vias_omitted"], 0);
            for via in vias {
                let pess: f64 = via["current_a"]["pessimistic"]["value"].as_str().unwrap().parse().unwrap();
                let opt: f64 = via["current_a"]["optimistic"]["value"].as_str().unwrap().parse().unwrap();
                assert!((pess - 2.5).abs() <= 2.5 * 0.02, "pessimistic current was {pess}");
                assert!((opt - 2.5).abs() <= 2.5 * 0.02, "optimistic current was {opt}");
                assert_eq!(via["parallel_vias"], 4);
                assert!((via["share"]["pessimistic"].as_f64().unwrap() - 0.25).abs() < 1e-6);
                assert_eq!(via["status"], "no_observed_overload");
            }
            let via_findings_4: Vec<_> = report_10a["findings"].as_array().unwrap().iter().filter(|f| f["kind"] == "via_current").collect();
            assert!(via_findings_4.is_empty(), "4 equal 0.8 mm vias at 2.5 A should not be flagged: {via_findings_4:?}");

            // Done test part 2: remove 3 vias; the remaining via carries 10 A and is flagged.
            let board = view(&session).target.board;
            session
                .apply(
                    crate::board::clipboard::DELETE,
                    &json!({"board": board, "items": {"vias": &via_ids[1..]}, "expected_revision": session.revision()}),
                )
                .unwrap();
            let reply_1 = drop_query(&mut session, &target, &source, &[(load.clone(), "10")]).unwrap();
            let report_1 = &reply_1["voltage_drop"];
            assert_eq!(report_1["status"], "calculated", "reasons: {}", report_1["reasons"]);
            assert_eq!(report_1["version"], 1);
            assert_eq!(report_1["uniform_plating_scenarios_only"], false);
            let vias_1 = report_1["vias"].as_array().unwrap();
            assert_eq!(vias_1.len(), 1);
            let sole = &vias_1[0];
            assert_eq!(sole["object"].as_str().unwrap(), via_ids[0].to_string());
            let sole_cur: f64 = sole["current_a"]["pessimistic"]["value"].as_str().unwrap().parse().unwrap();
            assert!((sole_cur - 10.0).abs() < 1e-6, "sole via current was {sole_cur}");
            assert_eq!(sole["parallel_vias"], 1);
            assert!((sole["share"]["pessimistic"].as_f64().unwrap() - 1.0).abs() < 1e-9);
            assert_eq!(sole["status"], "exceeded");
            assert!(sole["utilization"]["optimistic"].as_f64().unwrap() > 2.0);
            assert!(sole["utilization"]["pessimistic"].as_f64().unwrap() > 3.0);
            let via_findings_1: Vec<_> = report_1["findings"].as_array().unwrap().iter().filter(|f| f["kind"] == "via_current").collect();
            assert_eq!(via_findings_1.len(), 1);
            assert_eq!(via_findings_1[0]["items"], json!([via_ids[0].to_string()]));
            assert_eq!(via_findings_1[0]["detail"]["status"], "exceeded");
        }

        /// Unequal parallel vias divide current by conductance, sort by descending
        /// pessimistic utilization, and distinguish straddling from exceeded status.
        #[test]
        fn unequal_parallel_vias_sort_by_utilization_and_flag_straddling() {
            // One 0.3 mm drill via and three 0.8 mm drill vias sharing a 7 A transition.
            let (mut session, source, load, target, via_ids) = parallel_four_via_fixture([300_000, 800_000, 800_000, 800_000]);
            let reply = drop_query(&mut session, &target, &source, &[(load.clone(), "7")]).unwrap();
            let report = &reply["voltage_drop"];
            assert_eq!(report["status"], "calculated", "reasons: {}", report["reasons"]);
            let vias = report["vias"].as_array().unwrap();
            assert_eq!(vias.len(), 4);
            // Total current sums to 7 A under both plating bounds.
            let sum_pess: f64 = vias.iter().map(|v| v["current_a"]["pessimistic"]["value"].as_str().unwrap().parse::<f64>().unwrap()).sum();
            let sum_opt: f64 = vias.iter().map(|v| v["current_a"]["optimistic"]["value"].as_str().unwrap().parse::<f64>().unwrap()).sum();
            assert!((sum_pess - 7.0).abs() < 1e-6, "pessimistic sum {sum_pess}");
            assert!((sum_opt - 7.0).abs() < 1e-6, "optimistic sum {sum_opt}");
            // Sorted by descending pessimistic utilization.
            for pair in vias.windows(2) {
                assert!(pair[0]["utilization"]["pessimistic"].as_f64().unwrap() >= pair[1]["utilization"]["pessimistic"].as_f64().unwrap());
            }
            // A 0.3 mm drill carries less absolute current than each 0.8 mm drill.
            let small = vias.iter().find(|v| v["object"] == via_ids[0].to_string()).unwrap();
            let large = vias.iter().find(|v| v["object"] == via_ids[1].to_string()).unwrap();
            let small_i: f64 = small["current_a"]["pessimistic"]["value"].as_str().unwrap().parse().unwrap();
            let large_i: f64 = large["current_a"]["pessimistic"]["value"].as_str().unwrap().parse().unwrap();
            assert!(large_i > small_i, "expected 0.8 mm via ({large_i}) to carry more than 0.3 mm via ({small_i})");

            // Now test straddling on a single 0.3 mm finished hole via (capacity 1.600 – 2.482 A at 10 K) at 1.7 A.
            let board = view(&session).target.board;
            session
                .apply(
                    crate::board::clipboard::DELETE,
                    &json!({"board": board, "items": {"vias": &via_ids[1..]}, "expected_revision": session.revision()}),
                )
                .unwrap();
            let reply_straddle = drop_query(&mut session, &target, &source, &[(load.clone(), "1.7")]).unwrap();
            let report_straddle = &reply_straddle["voltage_drop"];
            let sole = &report_straddle["vias"][0];
            assert_eq!(sole["status"], "straddles");
            let via_findings: Vec<_> = report_straddle["findings"].as_array().unwrap().iter().filter(|f| f["kind"] == "via_current").collect();
            assert_eq!(via_findings.len(), 1);
            assert_eq!(via_findings[0]["detail"]["status"], "straddles");
        }

        /// Two separate layer transitions on the same net (Top->Bottom via 4 vias, then
        /// Bottom->Top via 2 vias) report independent parallel group sizes and shares.
        #[test]
        fn separate_layer_transitions_keep_independent_parallel_shares() {
            let mut session = routed_fixture();
            let board = view(&session).target.board;
            let layers = copper_layers(&session);
            known_thickness(&mut session, board);
            let (_, pads, target) = net_pads(&session);
            let (source, load) = (pads[0].1.clone(), pads[2].1.clone());
            let (a, b) = (pads[0].2, pads[2].2);
            let hub_y = a.y_nm.min(b.y_nm) - 8_000_000;
            let hub_a = crate::schematic::Point { x_nm: a.x_nm - 4_000_000, y_nm: hub_y };
            let hub_b = crate::schematic::Point { x_nm: b.x_nm + 4_000_000, y_nm: hub_y };
            let off4 = [(-1_500_000, -1_500_000), (1_500_000, -1_500_000), (-1_500_000, 1_500_000), (1_500_000, 1_500_000)];
            let off2 = [(-1_500_000, -1_500_000), (1_500_000, -1_500_000)];
            for (dx, dy) in off4 {
                let at = crate::schematic::Point { x_nm: hub_a.x_nm + dx, y_nm: hub_a.y_nm + dy };
                session
                    .apply(
                        crate::ADD_VIA,
                        &json!({"board":board,"at":at,"via_diameter_nm":900_000,"via_drill_nm":500_000,"expected_revision":session.revision()}),
                    )
                    .unwrap();
                for layer in [layers[0], layers[1]] {
                    session
                        .apply(
                            ADD_TRACKS,
                            &json!({"board":board,"layer":layer,"points":[hub_a,at],"width_nm":400_000,"expected_revision":session.revision()}),
                        )
                        .unwrap();
                }
            }
            for (dx, dy) in off2 {
                let at = crate::schematic::Point { x_nm: hub_b.x_nm + dx, y_nm: hub_b.y_nm + dy };
                session
                    .apply(
                        crate::ADD_VIA,
                        &json!({"board":board,"at":at,"via_diameter_nm":900_000,"via_drill_nm":500_000,"expected_revision":session.revision()}),
                    )
                    .unwrap();
                for layer in [layers[0], layers[1]] {
                    session
                        .apply(
                            ADD_TRACKS,
                            &json!({"board":board,"layer":layer,"points":[hub_b,at],"width_nm":400_000,"expected_revision":session.revision()}),
                        )
                        .unwrap();
                }
            }
            let bend_a = crate::schematic::Point { x_nm: hub_a.x_nm, y_nm: a.y_nm - 4_000_000 };
            let bend_b = crate::schematic::Point { x_nm: hub_b.x_nm, y_nm: b.y_nm - 4_000_000 };
            session
                .apply(
                    ADD_TRACKS,
                    &json!({"board":board,"layer":layers[0],"points":[a,bend_a,hub_a],"width_nm":400_000,"expected_revision":session.revision()}),
                )
                .unwrap();
            session
                .apply(
                    ADD_TRACKS,
                    &json!({"board":board,"layer":layers[1],"points":[hub_a,hub_b],"width_nm":400_000,"expected_revision":session.revision()}),
                )
                .unwrap();
            session
                .apply(
                    ADD_TRACKS,
                    &json!({"board":board,"layer":layers[0],"points":[hub_b,bend_b,b],"width_nm":400_000,"expected_revision":session.revision()}),
                )
                .unwrap();

            let reply = drop_query(&mut session, &target, &source, &[(load.clone(), "4")]).unwrap();
            let report = &reply["voltage_drop"];
            assert_eq!(report["status"], "calculated", "reasons: {}", report["reasons"]);
            let vias = report["vias"].as_array().unwrap();
            assert_eq!(vias.len(), 6);
            let group2: Vec<_> = vias.iter().filter(|v| v["parallel_vias"] == 2).collect();
            let group4: Vec<_> = vias.iter().filter(|v| v["parallel_vias"] == 4).collect();
            assert_eq!(group2.len(), 2);
            assert_eq!(group4.len(), 4);
            for v in group2 {
                let i: f64 = v["current_a"]["pessimistic"]["value"].as_str().unwrap().parse().unwrap();
                assert!((i - 2.0).abs() < 1e-3, "2-via group current was {i}");
                assert!((v["share"]["pessimistic"].as_f64().unwrap() - 0.5).abs() < 1e-3);
            }
            for v in group4 {
                let i: f64 = v["current_a"]["pessimistic"]["value"].as_str().unwrap().parse().unwrap();
                assert!((i - 1.0).abs() < 1e-3, "4-via group current was {i}");
                assert!((v["share"]["pessimistic"].as_f64().unwrap() - 0.25).abs() < 1e-3);
            }
        }
    }
}

/// Both classes round-trip an exact width, meet the target at the first sufficient nanometre,
/// and reject zero rise, zero thickness and an unrepresentable width.
#[test]
fn inverse_width_is_minimal_for_both_layer_classes() {
    for class in [CopperClass::Outer, CopperClass::Inner] {
        let exact = ipc2221_capacity_a(500_000, 35_000, 10.0, class);
        assert_eq!(width_min(exact, 10.0, 35_000, class), Some(500_000));
        let width = width_min(1.0, 10.0, 35_000, class).unwrap();
        assert!(ipc2221_capacity_a(width, 35_000, 10.0, class) >= 1.0);
        assert!(ipc2221_capacity_a(width - 1, 35_000, 10.0, class) < 1.0);
        assert_eq!(width_min(1.0, 0.0, 35_000, class), None);
        assert_eq!(width_min(1.0, 10.0, 0, class), None);
        assert_eq!(width_min(1e30, 10.0, 35_000, class), None);
    }
}

/// 3 A at a 10 K rise on outer copper needs about 74.2 mil² (k = 0.048):
/// 3 / (0.048 × 10^0.44) ≈ 22.69, and 22.69^(1/0.725) ≈ 74.16. Over 35 µm
/// (1.378 mil) of stated copper that is about 53.8 mil, 1.367 mm; over a
/// fictional 46 µm minimum finished thickness it is about 40.95 mil, 1.040 mm.
#[test]
fn three_amps_at_ten_kelvin_on_outer_copper_matches_the_hand_derivation() {
    let within_one_percent = |actual: i64, expected: f64| (actual as f64 - expected).abs() <= expected * 0.01;
    let mil = pcbcraft_units::NM_PER_MIL as f64;
    let stated = width_min(3.0, 10.0, 35_000, CopperClass::Outer).unwrap();
    assert!(within_one_percent(stated, 1_367_000.), "width over 35 µm was {stated} nm");
    let area_mil_sq = stated as f64 / mil * (35_000. / mil);
    assert!((area_mil_sq - 74.2).abs() < 0.1, "cross-section was {area_mil_sq} mil²");
    let finished = width_min(3.0, 10.0, 46_000, CopperClass::Outer).unwrap();
    assert_eq!(finished, 1_040_134, "width over 46 µm was {finished} nm");
    // Thicker copper needs a narrower track for the same cross-section.
    assert!(finished < stated);
    // Inner copper has half the coefficient, so it needs 2^(1/0.725) ≈ 2.60 times the area.
    let inner = width_min(3.0, 10.0, 35_000, CopperClass::Inner).unwrap();
    let ratio = inner as f64 / stated as f64;
    assert!((ratio - 2f64.powf(AREA_EXPONENT.recip())).abs() < 1e-3, "inner to outer ratio was {ratio}");
}
