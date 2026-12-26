use super::*;
use crate::schematic::ElectricalType;
use crate::{CONNECT_PINS, PLACE_RESISTOR, PLACE_SYMBOL, SET_FOOTPRINT_TRANSFORM, Session, error_codes::ErrorCode};
use serde_json::json;

/// Two resistors, R2 directly above R1, with pin 1 joined to pin 1 and pin 2 to pin 2, placed
/// and accepted through the shared production commands. Returns the session and both
/// footprint IDs in placement order.
fn two_resistors() -> (Session, [String; 2]) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    for index in 0..2 {
        session.apply(PLACE_RESISTOR, &json!({"x_nm":index * 10_000_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    }
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let definition = super::super::definition::basic_components("resistor-0402").unwrap();
    for (index, (_, component)) in symbols.iter().enumerate() {
        session
            .apply(
                super::super::assignment::ASSIGN_FOOTPRINT,
                &json!({"component":format!("component-{component}"),"library":definition.library,"definition":definition.id,
                "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":session.revision()}),
            )
            .unwrap();
        session
            .apply(
                super::super::assignment::PLACE_ASSIGNED_FOOTPRINT,
                &json!({"component":format!("component-{component}"),"x_nm":0,"y_nm":index as i64 * 4_000_000,"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    for terminal in ["1", "2"] {
        session
            .apply(
                CONNECT_PINS,
                &json!({"from":{"symbol":symbols[0].0,"terminal":terminal},"to":{"symbol":symbols[1].0,"terminal":terminal},
                "expected_revision":session.revision()}),
            )
            .unwrap();
    }
    session.apply(super::super::update::INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    let ids: Vec<String> = session.project().unwrap().board.footprints().iter().map(|footprint| format!("footprint-{}", footprint.id)).collect();
    (session, [ids[0].clone(), ids[1].clone()])
}

/// Move or rotate one footprint through the shared transform command.
fn transform(session: &mut Session, footprint: &str, y_nm: i64, rotation: u16) {
    session
        .apply(
            SET_FOOTPRINT_TRANSFORM,
            &json!({"footprint":footprint,"x_nm":0,"y_nm":y_nm,"rotation":rotation,"expected_revision":session.revision()}),
        )
        .unwrap();
}

fn report(session: &mut Session, params: Value) -> Value {
    let before = session.revision();
    let reply = session.execute(PLACEMENT_REPORT, &params).unwrap();
    assert_eq!(session.revision(), before, "the report must not edit");
    assert_eq!(reply["revision"], before);
    reply["placement_report"].clone()
}

/// Parallel airwires have exact lengths and no crossing; turning R2 half way swaps its pads
/// so the two airwires cross once, and turning it back restores the original figures.
#[test]
fn known_two_part_layout_gives_exact_lengths_and_crossings() {
    let (mut session, [_, upper]) = two_resistors();
    let straight = report(&mut session, json!({}));
    assert_eq!((straight["airwires"].as_u64(), straight["length_nm"].as_i64(), straight["crossings"].as_u64()), (Some(2), Some(8_000_000), Some(0)));
    assert_eq!(straight["version"], 1);
    assert_eq!(straight["missing_endpoints"], 0);
    assert_eq!(straight["crossing_net_pairs"]["rows"], json!([]));
    for row in straight["nets"]["rows"].as_array().unwrap() {
        assert_eq!((row["airwires"].as_u64(), row["length_nm"].as_i64(), row["crossings"].as_u64()), (Some(1), Some(4_000_000), Some(0)));
    }
    for row in straight["footprints"]["rows"].as_array().unwrap() {
        assert_eq!((row["airwires"].as_u64(), row["length_nm"].as_i64()), (Some(2), Some(8_000_000)));
    }
    // Pads sit at x = ±0.525 mm, so each crossed airwire spans 1.05 mm by 4 mm.
    transform(&mut session, &upper, 4_000_000, 180);
    let crossed = report(&mut session, json!({}));
    let diagonal = (1_050_000_f64).hypot(4_000_000.).round() as i64;
    assert_eq!(diagonal, 4_135_517);
    assert_eq!((crossed["airwires"].as_u64(), crossed["length_nm"].as_i64(), crossed["crossings"].as_u64()), (Some(2), Some(2 * diagonal), Some(1)));
    let pair = &crossed["crossing_net_pairs"]["rows"][0];
    assert_eq!(pair["crossings"], 1);
    assert_ne!(pair["nets"][0], pair["nets"][1]);
    assert!(crossed["nets"]["rows"].as_array().unwrap().iter().all(|row| row["crossings"] == 1));
    transform(&mut session, &upper, 4_000_000, 0);
    assert_eq!(report(&mut session, json!({})), straight);
}

/// Moving a part away lengthens its airwires by the distance moved; listing order and
/// limits stay stable for the same placement.
#[test]
fn moving_a_part_changes_lengths_and_output_order_is_stable() {
    let (mut session, [lower, upper]) = two_resistors();
    transform(&mut session, &upper, 6_000_000, 0);
    let moved = report(&mut session, json!({}));
    assert_eq!((moved["length_nm"].as_i64(), moved["crossings"].as_u64()), (Some(12_000_000), Some(0)));
    // Equal totals rank by footprint ID; equal airwires keep ratsnest order.
    let parts: Vec<_> = moved["footprints"]["rows"].as_array().unwrap().iter().map(|row| row["footprint"].clone()).collect();
    assert_eq!(parts, [json!(lower), json!(upper)]);
    assert_eq!(report(&mut session, json!({})), moved);
    let first = report(&mut session, json!({"limit":1}));
    assert_eq!(first["limit"], 1);
    for list in ["nets", "footprints", "longest_airwires"] {
        assert_eq!(first[list]["rows"].as_array().unwrap().len(), 1, "{list}");
        assert_eq!(first[list]["omitted"], 1, "{list}");
        assert_eq!(first[list]["rows"][0], moved[list]["rows"][0], "{list}");
    }
    let longest = &moved["longest_airwires"]["rows"][0];
    assert_eq!(longest["length_nm"], 6_000_000);
    assert_eq!(longest["from"]["position"]["y_nm"], 0);
    assert_eq!(longest["to"]["position"]["y_nm"], 6_000_000);
    assert_eq!(longest["from"]["footprint"], json!(lower));
    assert!(longest["from"]["reference"].is_string());
}

/// A footprint filter keeps airwires touching those placements and lists only them; unknown
/// IDs, and boards without accepted connectivity, are refused without editing.
#[test]
fn footprint_filter_and_refusals() {
    let (mut session, [lower, _]) = two_resistors();
    let scoped = report(&mut session, json!({"footprints":[lower]}));
    assert_eq!((scoped["airwires"].as_u64(), scoped["length_nm"].as_i64()), (Some(2), Some(8_000_000)));
    assert_eq!(scoped["footprints"]["rows"].as_array().unwrap().len(), 1);
    assert_eq!(scoped["footprint_filter"], json!([lower]));
    let error = session.execute(PLACEMENT_REPORT, &json!({"footprints":["footprint-999"]})).unwrap_err();
    assert_eq!(error.code(), ErrorCode::NotFound);
    let error = session.execute(PLACEMENT_REPORT, &json!({"limit":0})).unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidParams);
    let mut fresh = Session::default();
    fresh.apply("project.new", &json!({"create_board":true})).unwrap();
    let error = fresh.execute(PLACEMENT_REPORT, &json!({})).unwrap_err();
    assert_eq!((error.code(), error.to_string().contains("accepted connectivity")), (ErrorCode::Unavailable, true));
}

/// Only interiors that cross count: shared ends, touching ends and collinear overlap do not.
#[test]
fn crossing_test_excludes_touching_and_collinear_segments() {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    assert!(segments_cross((p(0, 0), p(10, 10)), (p(0, 10), p(10, 0))));
    assert!(!segments_cross((p(0, 0), p(10, 10)), (p(10, 10), p(20, 0))));
    assert!(!segments_cross((p(0, 0), p(10, 0)), (p(5, 0), p(5, 10))));
    assert!(!segments_cross((p(0, 0), p(10, 0)), (p(5, 0), p(15, 0))));
    assert!(!segments_cross((p(0, 0), p(0, 0)), (p(-1, -1), p(1, 1))));
    assert!(!segments_cross((p(0, 0), p(10, 0)), (p(0, 1), p(10, 1))));
}

/// The sweep finds exactly the pairs an all-pairs check finds, in the same order.
#[test]
fn sweep_matches_all_pairs() {
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % 2_000) as i64 - 1_000
    };
    let segments: Vec<(Point, Point)> =
        (0..300).map(|_| (Point { x_nm: next(), y_nm: next() }, Point { x_nm: next() / 4, y_nm: next() / 4 })).collect();
    let mut brute = Vec::new();
    for i in 0..segments.len() {
        for j in i + 1..segments.len() {
            if segments_cross(segments[i], segments[j]) {
                brute.push((i, j));
            }
        }
    }
    assert!(!brute.is_empty());
    let mut swept = Vec::new();
    let full = for_each_crossing(&segments, |i, j| {
        swept.push((i, j));
        ControlFlow::Continue(())
    });
    assert!(full.is_continue());
    swept.sort_unstable();
    assert_eq!(swept, brute);
    // A break from the visitor ends the sweep: no further pair is visited.
    let mut visits = 0;
    let stopped = for_each_crossing(&segments, |_, _| {
        visits += 1;
        if visits == 3 { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
    });
    assert!(stopped.is_break());
    assert_eq!(visits, 3);
}

/// Parallel airwires that share one X range but have disjoint Y ranges are never paired:
/// the counted candidate work stays far below n² and the result is complete. This is the
/// sweep that was quadratic when the active set was pruned in X only.
#[test]
fn disjoint_y_airwires_sharing_an_x_range_are_not_candidates() {
    let count = 20_000_i64;
    for rise in [0, 5_000] {
        let segments: Vec<(Point, Point)> =
            (0..count).map(|index| (Point { x_nm: 0, y_nm: index * 10_000 }, Point { x_nm: 100_000_000, y_nm: index * 10_000 + rise })).collect();
        let mut visits = 0;
        let outcome = sweep_crossings(&segments, MAX_CROSSING_CANDIDATES, |_, _| {
            visits += 1;
            ControlFlow::Continue(())
        });
        assert_eq!((outcome.stop, visits), (None, 0), "rise {rise}");
        assert!(outcome.candidates <= count as u64, "rise {rise}: {} candidates", outcome.candidates);
    }
}

/// Airwires whose boxes all overlap are each a candidate; a budget below that count stops
/// the sweep after exactly the budgeted candidates, and an ample one completes it.
#[test]
fn dense_overlapping_boxes_stop_at_the_candidate_budget() {
    // Parallel diagonals: every pair of boxes overlaps, and none cross.
    let segments: Vec<(Point, Point)> = (0..200).map(|index| (Point { x_nm: index, y_nm: 0 }, Point { x_nm: 1_000 + index, y_nm: 1_000 })).collect();
    let all_pairs = 200 * 199 / 2;
    let full = sweep_crossings(&segments, u64::MAX, |_, _| ControlFlow::Continue(()));
    assert_eq!(full, SweepOutcome { candidates: all_pairs, stop: None });
    let exact = sweep_crossings(&segments, all_pairs, |_, _| ControlFlow::Continue(()));
    assert_eq!(exact, SweepOutcome { candidates: all_pairs, stop: None });
    let cut = sweep_crossings(&segments, 1_000, |_, _| ControlFlow::Continue(()));
    assert_eq!(cut, SweepOutcome { candidates: 1_000, stop: Some(SweepStop::WorkBudget) });
}

/// A report whose crossing sweep runs out of budget keeps exact lengths, reports the
/// crossings found so far and says they are incomplete; within budget it is complete.
#[test]
fn report_marks_crossings_incomplete_when_the_budget_runs_out() {
    let (mut session, [_, upper]) = two_resistors();
    transform(&mut session, &upper, 4_000_000, 180);
    let project = session.project().unwrap();
    let view = project.board_view(project.resolve_board(None).unwrap()).unwrap();
    let complete = view.placement_report_within(None, DEFAULT_LIMIT, 1, &|_| None).unwrap();
    assert_eq!((complete.crossings, complete.crossings_complete, complete.crossings_incomplete_reason.as_deref()), (1, true, None));
    let cut = view.placement_report_within(None, DEFAULT_LIMIT, 0, &|_| None).unwrap();
    assert_eq!((cut.crossings, cut.crossings_complete), (0, false));
    assert!(cut.crossings_incomplete_reason.as_deref().is_some_and(|reason| reason.contains("lower bound")));
    assert_eq!((cut.airwires, cut.length_nm), (complete.airwires, complete.length_nm));
    assert!(cut.crossing_net_pairs.rows.is_empty());
    let reply = report(&mut session, json!({}));
    assert_eq!((reply["crossings_complete"].as_bool(), reply["crossings_incomplete_reason"].is_null()), (Some(true), true));
}

/// The orientation test is exact at the ends of the `i64` range, where differences and
/// their products no longer fit the coordinate type.
#[test]
fn crossing_test_is_exact_over_the_whole_coordinate_range() {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    assert!(segments_cross((p(i64::MIN, 0), p(i64::MAX, 0)), (p(1, -1), p(1, 1))));
    assert!(segments_cross((p(i64::MIN, i64::MIN), p(i64::MAX, i64::MAX)), (p(i64::MIN, i64::MAX), p(i64::MAX, i64::MIN))));
    assert!(!segments_cross((p(i64::MIN, 0), p(i64::MAX, 0)), (p(i64::MIN, 1), p(i64::MAX, 1))));
}

/// Tied net pairs rank by their names, not by accepted net index, and each pair names the
/// smaller name first.
#[test]
fn tied_net_pairs_rank_by_name_not_index() {
    let names = ["Z", "M", "A"];
    let pairs: BTreeMap<(usize, usize), usize> = [((0, 1), 2), ((0, 2), 2), ((1, 2), 2), ((0, 0), 5)].into_iter().collect();
    let rows = rank_net_pairs(pairs, |net| names[net].to_owned());
    let ranked: Vec<_> = rows.iter().map(|row| (row.nets.clone(), row.crossings)).collect();
    let pair = |a: &str, b: &str| [a.to_owned(), b.to_owned()];
    assert_eq!(ranked, [(pair("Z", "Z"), 5), (pair("A", "M"), 2), (pair("A", "Z"), 2), (pair("M", "Z"), 2)]);
}

/// An op-amp U1 whose supply pins V+ and V- sit on SOIC-8 pads 8 and 4, two 0402 capacitors
/// across V+ and V- in line with pad 8, and a third capacitor between the signal pins + and
/// OUT, placed and accepted through the shared production commands.
fn decoupled_amplifier() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    for (index, definition) in ["op-amp", "capacitor", "capacitor", "capacitor"].into_iter().enumerate() {
        session
            .apply(PLACE_SYMBOL, &json!({"definition":definition,"x_nm":index as i64 * 25_400_000,"y_nm":0,"expected_revision":session.revision()}))
            .unwrap();
    }
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let soic = super::super::definition::basic_components("soic8").unwrap();
    let chip = super::super::definition::basic_components("capacitor-0402").unwrap();
    let pins = json!({"1":"1","2":"2"});
    let parts = [
        (&soic, json!({"+":"3","-":"2","OUT":"1","V+":"8","V-":"4"}), json!(["5", "6", "7"]), (0, 0)),
        (&chip, pins.clone(), json!([]), (5_000_000, -1_905_000)),
        (&chip, pins.clone(), json!([]), (10_000_000, -1_905_000)),
        (&chip, pins, json!([]), (0, 10_000_000)),
    ];
    for ((_, component), (definition, mapping, unconnected, (x_nm, y_nm))) in symbols.iter().zip(parts) {
        session
            .apply(
                super::super::assignment::ASSIGN_FOOTPRINT,
                &json!({"component":format!("component-{component}"),"library":definition.library,"definition":definition.id,
                "definition_revision":definition.revision,"mapping":mapping,"unconnected_pads":unconnected,"expected_revision":session.revision()}),
            )
            .unwrap();
        session
            .apply(
                super::super::assignment::PLACE_ASSIGNED_FOOTPRINT,
                &json!({"component":format!("component-{component}"),"x_nm":x_nm,"y_nm":y_nm,"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    for (capacitor, terminal, pin) in [(1, "1", "V+"), (2, "1", "V+"), (1, "2", "V-"), (2, "2", "V-"), (3, "1", "+"), (3, "2", "OUT")] {
        session
            .apply(
                CONNECT_PINS,
                &json!({"from":{"symbol":symbols[capacitor].0,"terminal":terminal},"to":{"symbol":symbols[0].0,"terminal":pin},
                "expected_revision":session.revision()}),
            )
            .unwrap();
    }
    session.apply(super::super::update::INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    session
}

/// Every capacitor pad on a net that reaches an IC supply pin is listed with its straight
/// distance to the nearest pad of that IC on the same net, worst first. A capacitor between
/// signal pins is not listed; `limit` and `footprints` cut the list like the other rankings.
#[test]
fn decoupling_lists_capacitor_pads_on_supply_nets_by_distance_to_each_ic() {
    let mut session = decoupled_amplifier();
    let reply = report(&mut session, json!({}));
    assert!(reply["decoupling"].is_object(), "no decoupling section: {reply}");
    let rows = reply["decoupling"]["rows"].as_array().unwrap();
    let summary: Vec<_> = rows
        .iter()
        .map(|row| {
            let end = |side: &str| format!("{}.{}", row[side]["reference"].as_str().unwrap(), row[side]["pad"].as_str().unwrap());
            (end("capacitor"), end("ic"), row["distance_nm"].as_i64().unwrap())
        })
        .collect();
    let far = |dx: f64, dy: f64| dx.hypot(dy).round() as i64;
    let row = |capacitor: &str, ic: &str, distance_nm| (capacitor.to_owned(), ic.to_owned(), distance_nm);
    assert_eq!(
        summary,
        [
            row("C2.2", "U1.4", far(13_100_000., 3_810_000.)),
            row("C1.2", "U1.4", far(8_100_000., 3_810_000.)),
            row("C2.1", "U1.8", 6_900_000),
            row("C1.1", "U1.8", 1_900_000),
        ]
    );
    assert_eq!(reply["decoupling"]["omitted"], 0);
    assert_eq!(rows[2]["net"], rows[3]["net"]);
    assert_ne!(rows[0]["net"], rows[2]["net"]);
    assert_eq!(report(&mut session, json!({})), reply);
    let first = report(&mut session, json!({"limit":1}));
    assert_eq!((first["decoupling"]["rows"][0].clone(), first["decoupling"]["omitted"].clone()), (rows[0].clone(), json!(3)));
    let near = rows[3]["capacitor"]["footprint"].clone();
    let scoped = report(&mut session, json!({"footprints":[near]}));
    let scoped: Vec<_> = scoped["decoupling"]["rows"].as_array().unwrap().iter().map(|row| row["capacitor"]["reference"].clone()).collect();
    assert_eq!(scoped, [json!("C1"), json!("C1")]);
}

/// Deleting a capacitor's or an IC's symbol after the baseline is accepted keeps its footprint
/// and airwires until Update PCB accepts the removal, so its decoupling rows stay too.
#[test]
fn a_part_retired_from_the_schematic_keeps_its_decoupling_rows_until_update_pcb() {
    for reference in ["C1", "U1"] {
        let mut session = decoupled_amplifier();
        let before = report(&mut session, json!({}))["decoupling"].clone();
        let symbol = {
            let project = session.project().unwrap();
            project.symbols.iter().find(|symbol| project.reference(symbol) == reference).unwrap().id()
        };
        session.apply(crate::DELETE_SYMBOL, &json!({"symbol":symbol,"expected_revision":session.revision()})).unwrap();
        assert_eq!(report(&mut session, json!({}))["decoupling"], before, "after deleting {reference}");
        let revision = session.revision();
        let review = session.execute(crate::board::update::PREVIEW_UPDATE, &json!({"expected_revision":revision})).unwrap();
        let token = review["board_update_preview"]["plan_token"].clone();
        session.apply(crate::board::update::APPLY_UPDATE, &json!({"plan_token":token,"expected_revision":revision})).unwrap();
        let after = report(&mut session, json!({}))["decoupling"].clone();
        let listed: Vec<_> =
            after["rows"].as_array().unwrap().iter().flat_map(|row| [&row["capacitor"]["reference"], &row["ic"]["reference"]]).collect();
        assert!(!listed.contains(&&json!(reference)), "{reference} is still listed after Update PCB: {after}");
    }
}

/// Publishes and places a one-pin symbol with the given primary type and an `ALT` function
/// of the given alternate type. Returns the placed symbol ID.
fn switchable_supply_part(session: &mut Session, primary: ElectricalType, alternate: ElectricalType) -> String {
    use crate::authoring::{Action, Item, Kind, Primitive};
    let item = Item::new(Kind::Symbol).unwrap();
    let mut primitive = item.objects[&1].clone();
    let Primitive::Pin { name, electrical_type, alternates, .. } = &mut primitive else { panic!("expected starter pin") };
    *name = Some("IN".into());
    *electrical_type = primary;
    *alternates = vec![crate::schematic::AlternatePinFunction { name: "ALT".into(), electrical_type: alternate }];
    let mut editor = crate::authoring::Session::new(item, false).unwrap();
    editor.execute(0, Action::Replace { object: 1, primitive }).unwrap();
    let manifest = crate::authoring::publishing::new_library("synthetic", "Synthetic", "MIT OR Apache-2.0").unwrap();
    let published = crate::authoring::publishing::prepare_copy(editor.snapshot(), &manifest).unwrap();
    let item = published.item();
    let mut documents = published.documents().clone();
    documents.insert("library.json".into(), manifest);
    session.execute("library.load_source", &json!({"source":"supply","documents":documents})).unwrap();
    let definition = session.libraries.symbol(&item.library, &item.id, item.revision).unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    session
        .apply(
            PLACE_SYMBOL,
            &json!({"library":item.library,"definition":item.id,"definition_revision":item.revision,"definition_digest":digest,
            "x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    session.project().unwrap().symbols().last().unwrap().id()
}

/// Connects a capacitor to a part with the given primary and alternate pin types. Selects
/// `ALT` before accepting the baseline and returns the session and the part's symbol ID.
fn switched_supply_pair(primary: ElectricalType, alternate: ElectricalType) -> (Session, String) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let ic = switchable_supply_part(&mut session, primary, alternate);
    session.apply(PLACE_SYMBOL, &json!({"definition":"capacitor","x_nm":25_400_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let chip = super::super::definition::basic_components("capacitor-0402").unwrap();
    for ((_, component), (mapping, unconnected, x_nm)) in
        symbols.iter().zip([(json!({"1":"1","2":"2"}), json!([]), 0), (json!({"1":"1","2":"2"}), json!([]), 3_000_000)])
    {
        session
            .apply(
                super::super::assignment::ASSIGN_FOOTPRINT,
                &json!({"component":format!("component-{component}"),"library":chip.library,"definition":chip.id,
                "definition_revision":chip.revision,"mapping":mapping,"unconnected_pads":unconnected,"expected_revision":session.revision()}),
            )
            .unwrap();
        session
            .apply(
                super::super::assignment::PLACE_ASSIGNED_FOOTPRINT,
                &json!({"component":format!("component-{component}"),"x_nm":x_nm,"y_nm":0,"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    session
        .apply(
            CONNECT_PINS,
            &json!({"from":{"symbol":symbols[1].0,"terminal":"1"},"to":{"symbol":ic,"terminal":"1"},"expected_revision":session.revision()}),
        )
        .unwrap();
    let part = session.project().unwrap().symbols().iter().find(|symbol| symbol.id() == ic).unwrap().component_id();
    session
        .apply(crate::pin_functions::SET, &json!({"target":{"part":part,"terminal":"1"},"function":"ALT","expected_revision":session.revision()}))
        .unwrap();
    session.apply(super::super::update::INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    (session, ic)
}

/// A part whose pin is an input by default but is switched to its power-input alternate
/// before the baseline is accepted counts as an IC on that supply net.
#[test]
fn a_selected_power_input_alternate_makes_the_part_an_ic() {
    let (mut session, _) = switched_supply_pair(ElectricalType::Input, ElectricalType::PowerIn);
    let reply = report(&mut session, json!({}));
    assert_eq!(reply["decoupling"]["rows"].as_array().map(Vec::len), Some(1), "{reply}");
    assert_eq!((reply["decoupling_complete"].as_bool(), reply["decoupling_incomplete_reason"].is_null()), (Some(true), true));
}

/// A pin that defaults to power input but has its signal alternate selected is no supply pin;
/// deleting the part's symbol must not turn it into one by falling back to the primary type.
/// The report leaves the pin out of the rows and says it could not classify it.
#[test]
fn a_retired_pin_with_a_selected_signal_alternate_is_not_promoted_to_a_supply_pin() {
    let (mut session, ic) = switched_supply_pair(ElectricalType::PowerIn, ElectricalType::Input);
    let live = report(&mut session, json!({}));
    assert_eq!((live["decoupling"]["rows"].as_array().map(Vec::len), live["decoupling_complete"].as_bool()), (Some(0), Some(true)), "{live}");
    session.apply(crate::DELETE_SYMBOL, &json!({"symbol":ic,"expected_revision":session.revision()})).unwrap();
    let retired = report(&mut session, json!({}));
    assert_eq!(
        (retired["decoupling"]["rows"].as_array().map(Vec::len), retired["decoupling_complete"].as_bool()),
        (Some(0), Some(false)),
        "{retired}"
    );
}

/// Every function on the retired pin has the same supply role, so its row stays available.
#[test]
fn a_retired_pin_with_only_power_input_functions_keeps_its_decoupling_row() {
    let (mut session, ic) = switched_supply_pair(ElectricalType::PowerIn, ElectricalType::PowerIn);
    let before = report(&mut session, json!({}))["decoupling"].clone();
    assert_eq!(before["rows"].as_array().map(Vec::len), Some(1), "{before}");
    session.apply(crate::DELETE_SYMBOL, &json!({"symbol":ic,"expected_revision":session.revision()})).unwrap();
    let retired = report(&mut session, json!({}));
    assert_eq!(retired["decoupling"], before);
    assert_eq!(retired["decoupling_complete"], true);
    assert!(retired["decoupling_incomplete_reason"].is_null());
}

/// A capacitor renamed away from the `C` prefix whose symbol is deleted and whose definition is
/// no longer loaded cannot be told from an IC, so the report must not call itself complete.
#[test]
fn an_unclassifiable_retired_part_not_named_like_a_capacitor_still_flags_the_report() {
    let (mut session, _) = switched_supply_pair(ElectricalType::Input, ElectricalType::PowerIn);
    let symbol = {
        let project = session.project().unwrap();
        project.symbols.iter().find(|symbol| project.reference(symbol) == "C1").unwrap().id()
    };
    session.apply(crate::SET_SYMBOL_FIELDS, &json!({"symbol":symbol,"reference":"X1","expected_revision":session.revision()})).unwrap();
    let revision = session.revision();
    let review = session.execute(crate::board::update::PREVIEW_UPDATE, &json!({"expected_revision":revision})).unwrap();
    let token = review["board_update_preview"]["plan_token"].clone();
    session.apply(crate::board::update::APPLY_UPDATE, &json!({"plan_token":token,"expected_revision":revision})).unwrap();
    session.apply(crate::DELETE_SYMBOL, &json!({"symbol":symbol,"expected_revision":session.revision()})).unwrap();
    let resolved = report(&mut session, json!({}));
    assert_eq!(resolved["decoupling"]["rows"][0]["capacitor"]["reference"], "X1");
    let project = session.project().unwrap();
    let view = project.board_view(project.resolve_board(None).unwrap()).unwrap();
    let report = view.placement_report_within(None, DEFAULT_LIMIT, MAX_CROSSING_CANDIDATES, &|_| None).unwrap();
    assert!(!report.decoupling_complete, "{report:?}");
    assert!(report.decoupling.rows.is_empty(), "{report:?}");
}

/// A part whose symbol was deleted keeps no pin function choice, so a pin whose supply role
/// depends on that choice cannot be classified: the report says its decoupling rows may be
/// missing instead of passing for a complete report. A part that classifies cleanly, or a
/// symbol the catalog still holds with a fixed pin type, leaves the report complete.
#[test]
fn decoupling_says_so_when_a_retired_part_cannot_be_classified() {
    let (mut session, ic) = switched_supply_pair(ElectricalType::Input, ElectricalType::PowerIn);
    session.apply(crate::DELETE_SYMBOL, &json!({"symbol":ic,"expected_revision":session.revision()})).unwrap();
    let reply = report(&mut session, json!({}));
    assert_eq!(reply["decoupling_complete"], false, "{reply}");
    assert!(reply["decoupling_incomplete_reason"].as_str().is_some_and(|reason| reason.contains("Update PCB")), "{reply}");

    let mut session = decoupled_amplifier();
    let symbol = {
        let project = session.project().unwrap();
        project.symbols.iter().find(|symbol| project.reference(symbol) == "U1").unwrap().id()
    };
    session.apply(crate::DELETE_SYMBOL, &json!({"symbol":symbol,"expected_revision":session.revision()})).unwrap();
    assert_eq!(report(&mut session, json!({}))["decoupling_complete"], true);
    let project = session.project().unwrap();
    let view = project.board_view(project.resolve_board(None).unwrap()).unwrap();
    let report = view.placement_report_within(None, DEFAULT_LIMIT, MAX_CROSSING_CANDIDATES, &|_| None).unwrap();
    assert!(!report.decoupling_complete && report.decoupling.rows.is_empty(), "{report:?}");
}

/// Create a net class and return its ID.
fn net_class(session: &mut Session, name: &str) -> uuid::Uuid {
    let revision = session.revision();
    session.apply(crate::net_classes::CREATE, &json!({"name":name,"rules":{},"expected_revision":revision})).unwrap();
    session.project().unwrap().net_classes().definitions.iter().find(|class| class.name == name).unwrap().id
}

/// Give the net at `terminal` of the first resistor exactly `classes`.
fn assign_classes(session: &mut Session, terminal: &str, classes: &[uuid::Uuid]) {
    let project = session.project().unwrap();
    let component = project.symbols[0].component;
    let index = *project.board.baseline.as_ref().unwrap().terminal_net_index().get(&(component, terminal)).unwrap();
    let target = project.net_class_target_for_board_membership(index).unwrap().unwrap();
    session.apply(crate::nets::SET_CLASSES, &json!({"target":target,"classes":classes,"expected_revision":session.revision()})).unwrap();
}

/// Without classes every net is unclassified. A net counts in each of its classes, the limit cuts
/// the list, and a net split off by a pending schematic change is
/// reported as unresolved.
#[test]
fn net_class_rows_add_up_the_nets_of_each_class() {
    let (mut session, [_, upper]) = two_resistors();
    let row = |group: &str, class: Option<(uuid::Uuid, &str)>, nets: usize, length: i64| json!({"group":group,"class":class.map(|class| class.0),"name":class.map(|class| class.1),"nets":nets,"airwires":nets,"length_nm":length});
    let classes = |report: &Value| report["net_classes"].clone();
    assert_eq!(classes(&report(&mut session, json!({}))), json!({"rows":[row("unclassified", None, 2, 8_000_000)],"omitted":0}));

    let (power, signal) = (net_class(&mut session, "Power"), net_class(&mut session, "Signal"));
    assign_classes(&mut session, "1", &[power, signal]);
    let mixed = report(&mut session, json!({}));
    let expected = [
        row("class", Some((power, "Power")), 1, 4_000_000),
        row("class", Some((signal, "Signal")), 1, 4_000_000),
        row("unclassified", None, 1, 4_000_000),
    ];
    assert_eq!(classes(&mixed), json!({"rows":expected,"omitted":0}));
    assert_eq!(mixed["length_nm"], 8_000_000, "a net in two classes counts once in the total");
    assert_eq!(classes(&report(&mut session, json!({"limit":1}))), json!({"rows":[expected[0].clone()],"omitted":2}));

    assign_classes(&mut session, "2", &[signal]);
    let expected = [row("class", Some((signal, "Signal")), 2, 8_000_000), row("class", Some((power, "Power")), 1, 4_000_000)];
    assert_eq!(classes(&report(&mut session, json!({}))), json!({"rows":expected,"omitted":0}));
    transform(&mut session, &upper, 6_000_000, 0);
    assert_eq!(report(&mut session, json!({}))["net_classes"]["rows"][0]["length_nm"], 12_000_000);
    transform(&mut session, &upper, 4_000_000, 0);

    // Deleting a wire leaves the accepted board as it is until Update PCB.
    let wire = session.project().unwrap().wires()[0].id();
    session.apply(crate::DELETE_WIRE, &json!({"wire":wire,"expected_revision":session.revision()})).unwrap();
    let pending = report(&mut session, json!({}));
    assert_eq!(pending["airwires"], 2);
    assert!(pending["net_classes"]["rows"].as_array().unwrap().contains(&row("unresolved", None, 1, 4_000_000)), "{}", pending["net_classes"]);
}

/// Without any net class, a net split off by a pending schematic change is still told apart from
/// the unclassified ones.
#[test]
fn a_pending_net_is_unresolved_without_any_class() {
    let (mut session, _) = two_resistors();
    let wire = session.project().unwrap().wires()[0].id();
    session.apply(crate::DELETE_WIRE, &json!({"wire":wire,"expected_revision":session.revision()})).unwrap();
    let rows = report(&mut session, json!({}))["net_classes"]["rows"].clone();
    let groups: Vec<_> = rows.as_array().unwrap().iter().map(|row| (row["group"].clone(), row["length_nm"].clone())).collect();
    assert_eq!(groups, [(json!("unclassified"), json!(4_000_000)), (json!("unresolved"), json!(4_000_000))]);
}

/// A footprint filter leaves the airwires of other parts out of the class rows.
#[test]
fn a_footprint_filter_narrows_the_class_rows() {
    let mut session = decoupled_amplifier();
    let whole = report(&mut session, json!({}));
    let narrowed = whole["footprints"]["rows"].as_array().unwrap().iter().map(|row| row["footprint"].clone()).any(|footprint| {
        let scoped = report(&mut session, json!({"footprints":[footprint]}));
        let sum = |report: &Value| report["net_classes"]["rows"].as_array().unwrap().iter().map(|row| row["airwires"].as_u64().unwrap()).sum::<u64>();
        assert_eq!(json!(sum(&scoped)), scoped["airwires"], "without classes the rows add up to the total");
        sum(&scoped) < sum(&whole)
    });
    assert!(narrowed, "no part of the fixture leaves out an airwire: {whole}");
}

/// An older project can have accepted connectivity without persistent net records. Its nets still
/// match the schematic, so they are unclassified rather than unresolved.
#[test]
fn matched_nets_without_a_registry_are_unclassified() {
    let (mut session, _) = two_resistors();
    std::sync::Arc::make_mut(session.project.as_mut().unwrap()).net_registry = Default::default();
    let rows = report(&mut session, json!({}))["net_classes"]["rows"].clone();
    assert_eq!(rows.as_array().unwrap().len(), 1, "{rows}");
    assert_eq!((&rows[0]["group"], &rows[0]["nets"]), (&json!("unclassified"), &json!(2)));
}
