use super::*;
use crate::{
    ADD_TRACKS, ADD_VIA,
    board::{
        drc::tests::outline,
        padstack::{CopperOverride, CopperSelector, LayerFeature, PadStack, SET_PAD_PROPERTIES},
        track::tests::{copper_layers, routed_fixture, view},
    },
    persistence::encode_documents,
};
use std::sync::Arc;

/// A complete profile document with these constraint groups.
fn document(constraints: Value) -> Value {
    json!({"format":crate::board::fabrication_profile::CURRENT_FORMAT,"id":Uuid::from_u128(7),"revision":1,"name":"Standard",
        "version_date":"2026-12-13","provenance":{"document":"Synthetic capability table"},"units":{"length":"nm","ratio":"1"},
        "constraints":constraints})
}

fn read(constraints: Value) -> FabricationProfile {
    profile(&document(constraints)).unwrap()
}

/// The fixture inside a 30 by 40 mm outline, with one 0.1 mm track and one via with a 0.2 mm
/// hole, both away from other copper.
fn board() -> (Session, Uuid, Uuid) {
    let mut s = routed_fixture();
    outline(&mut s);
    let front = copper_layers(&s)[0];
    let points = json!([{"x_nm":0,"y_nm":30_000_000},{"x_nm":8_000_000,"y_nm":30_000_000}]);
    s.apply(ADD_TRACKS, &json!({"layer":front,"width_nm":100_000,"points":points,"expected_revision":s.revision()})).unwrap();
    s.apply(
        ADD_VIA,
        &json!({"at":{"x_nm":15_000_000,"y_nm":30_000_000},"via_diameter_nm":500_000,"via_drill_nm":200_000,"expected_revision":s.revision()}),
    )
    .unwrap();
    let (track, via) = (view(&s).tracks()[0].id, view(&s).vias()[0].id);
    (s, track, via)
}

fn verdict(report: &CapabilityReport, limit: Limit) -> &Verdict {
    &report.rows.iter().find(|row| row.limit == limit).unwrap().verdict
}

/// The acceptance case: one finding for the thin track and one for the small hole, none against a
/// profile that allows both, and a project that stays as it was.
#[test]
fn a_thin_track_and_a_small_hole_give_one_finding_each() {
    let (mut s, track, via) = board();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let strict = document(json!({"copper":{"min_trace_width_nm":127_000},"holes":{"min_finished_plated_hole_nm":250_000}}));
    let reply = s.execute(CHECK_CAPABILITY, &json!({"profile":strict})).unwrap();
    let report = &reply["capability_check"];
    assert_eq!((&report["passed"], &report["total"]), (&json!(false), &json!(2)));
    let found = |index: usize| (&report["findings"][index]["limit"], &report["findings"][index]["items"]);
    assert_eq!(found(0), (&json!("copper.min_trace_width_nm"), &json!([track])));
    assert_eq!(found(1), (&json!("holes.min_finished_plated_hole_nm"), &json!([via])));
    assert_eq!(report["findings"][1]["message"], "Via hole is 0.200 mm, below the 0.250 mm minimum");
    assert_eq!(report["findings"][1]["at"], json!({"x_nm":15_000_000,"y_nm":30_000_000}));
    let row = |limit: &str| report["rows"].as_array().unwrap().iter().find(|row| row["limit"] == limit).unwrap();
    let hole = "holes.min_finished_plated_hole_nm";
    assert_eq!(row(hole), &json!({"limit":hole,"value":250_000,"result":"failed","count":1}));
    let spacing = "copper.min_copper_spacing_nm";
    assert_eq!(row(spacing), &json!({"limit":spacing,"result":"not_checked"}));

    let loose = read(json!({"copper":{"min_trace_width_nm":100_000},"holes":{"min_finished_plated_hole_nm":200_000}}));
    let loose = view(&s).check_capability(&loose);
    assert_eq!((loose.passed, loose.total), (Some(true), 0));
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// The board's own rules take no part: a strict rule adds no finding, and a loose one hides none.
#[test]
fn the_boards_own_rules_are_not_used() {
    let (mut s, ..) = board();
    let limits = read(json!({"copper":{"min_copper_spacing_nm":100_000,"min_trace_width_nm":127_000}}));
    let expected = view(&s).check_capability(&limits);
    assert_eq!(verdict(&expected, Limit::TraceWidth), &Verdict::Failed { count: 1 });
    let strict = Rules { clearance_nm: 2_000_000, min_track_width_nm: 200_000, preferred_track_width_nm: 250_000, ..Rules::default() };
    let board = view(&s).target.board;
    s.apply(crate::board::rules::SET_RULES, &json!({"board":board,"rules":strict,"expected_revision":s.revision()})).unwrap();
    assert_eq!(view(&s).check_capability(&limits), expected);
}

/// A clearance set on the pads of a footprint is not the fabricator's: only the profile's value
/// decides, below and above the distance on the board.
#[test]
fn pad_clearances_are_not_used() {
    use crate::board::{definition::USER_ARTWORK_FORMAT, pad_process::Process};
    let (s, ..) = board();
    let with_pads = |clearance_nm: Option<i64>| {
        let mut project = s.snapshot().unwrap().as_ref().clone();
        for definition in Arc::make_mut(&mut project.board).definitions.values_mut() {
            let definition = Arc::make_mut(definition);
            definition.format = USER_ARTWORK_FORMAT.into();
            definition.process = clearance_nm.map(|_| Process { clearance_nm, ..Process::default() });
        }
        let mut session = Session::default();
        session.open_snapshot(Arc::new(project));
        session
    };
    let (plain, wide) = (with_pads(None), with_pads(Some(1_000_000)));
    let rules = Rules { clearance_nm: 100_000, ..Rules::default() };
    let clearances = |s: &Session| view(s).check_design(rules).counts.get(&Kind::Clearance).copied().unwrap_or(0);
    assert!(clearances(&wide) > clearances(&plain), "the design check uses the pads' own clearance");
    for spacing in [100_000, 1_000_000] {
        let limits = read(json!({"copper":{"min_copper_spacing_nm":spacing}}));
        assert_eq!(view(&wide).check_capability(&limits), view(&plain).check_capability(&limits), "{spacing}");
    }
    let limits = read(json!({"copper":{"min_copper_spacing_nm":1_000_000}}));
    assert!(matches!(verdict(&view(&wide).check_capability(&limits), Limit::CopperSpacing), Verdict::Failed { .. }));
}

/// The ring of an ordinary plated pad is measured: the header's 1.7 mm lands around 1 mm holes
/// leave 0.35 mm.
#[test]
fn rings_of_ordinary_plated_pads_are_measured() {
    const MM: i64 = 1_000_000;
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    s.apply(crate::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let component = s.project().unwrap().components().next().unwrap().id();
    let definition = crate::board::definition::basic_components("header-1x02-254").unwrap();
    s.apply(
        crate::ASSIGN_FOOTPRINT,
        &json!({"component":component,"library":definition.library,"definition":definition.id,
        "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(crate::PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":10 * MM,"y_nm":10 * MM,"expected_revision":s.revision()})).unwrap();
    let check = |s: &Session, least: i64| view(s).check_capability(&read(json!({"holes":{"min_annular_ring_nm":least}})));
    for least in [0, 350_000] {
        assert_eq!(verdict(&check(&s, least), Limit::AnnularRing), &Verdict::Passed);
    }
    let report = check(&s, 400_000);
    assert_eq!(verdict(&report, Limit::AnnularRing), &Verdict::Failed { count: 2 });
    assert_eq!(report.findings[0].message, "Plated pad annular ring is 0.350 mm, below the 0.400 mm minimum");

    // Without copper on any layer the first pad has no ring to measure.
    let footprint = view(&s).footprints().next().unwrap().id;
    let mut properties = view(&s).pad_properties(&footprint, "1").unwrap().effective.clone();
    let copper = [CopperSelector::Mounting, CopperSelector::Opposite].map(|layer| CopperOverride { layer, feature: LayerFeature::Omitted });
    properties.pad_stack = Some(Box::new(PadStack { copper: copper.into(), ..PadStack::default() }));
    let request = json!({"footprint":footprint,"pad":"1","properties":properties,"expected_revision":s.revision()});
    s.apply(SET_PAD_PROPERTIES, &request).unwrap();
    for least in [0, 350_000] {
        let report = check(&s, least);
        assert!(
            matches!(verdict(&report, Limit::AnnularRing), Verdict::Incomplete { count: 0, reason } if reason.contains(&format!("{footprint}:1")))
        );
        assert_eq!(report.passed, None);
    }
}

/// The distance from silkscreen to a mask opening is compared with the profile's value, not with
/// the board's own 0.25 mm setting.
#[test]
fn silkscreen_is_measured_against_the_profile() {
    let schematic = r#"(kicad_sch (version 20231120)
      (lib_symbols (symbol "Test:R" (property "Reference" "R") (property "Value" "R")
        (symbol "R_1_1" (pin passive line (at -2.54 0 0) (length 1.27) (name "~") (number "1")))))
      (symbol (lib_id "Test:R") (at 20 20 0) (unit 1) (property "Reference" "R1")))"#;
    let board = r#"(kicad_pcb (version 20260206)
      (gr_rect (start 0 0) (end 25 25) (layer "Edge.Cuts"))
      (footprint "Test:Mask" (at 10 10) (layer "F.Cu") (attr board_only) (property "Reference" "R2")
        (pad "1" smd circle (at 0 0) (size 1 1) (layers "F.Cu" "F.Mask") (solder_mask_margin 0.1))))"#;
    let imported = crate::kicad_import::import(schematic, "Legend distance").unwrap();
    let mut s = Session::default();
    s.open_snapshot(crate::kicad_import::board::import(imported, board).unwrap().project);
    let silkscreen = |layer: &crate::board::setup::Layer| {
        layer.purpose == crate::board::setup::LayerPurpose::Silkscreen && layer.side == Some(crate::board::setup::Side::Front)
    };
    let layer = view(&s).layers().into_iter().find(silkscreen).unwrap().id;
    let points = [9_900_000, 10_100_000].map(|y_nm| Point { x_nm: 10_800_000, y_nm });
    s.apply(crate::ADD_DRAWING, &json!({"layer":layer,"points":points,"closed":false,"stroke_nm":100_000,"expected_revision":s.revision()})).unwrap();
    assert_eq!(view(&s).silkscreen().pad_clearance_nm, 250_000);
    for (least, expected) in [(0, Verdict::Passed), (140_000, Verdict::Passed), (160_000, Verdict::Failed { count: 1 })] {
        let limits = read(json!({"silkscreen":{"min_pad_or_mask_clearance_nm":least}}));
        assert_eq!(verdict(&view(&s).check_capability(&limits), Limit::SilkscreenClearance), &expected, "{least}");
    }
}

/// The copper, hole and edge passes measure as the design check does, for each limit alone.
#[test]
fn distances_match_the_design_check() {
    let (mut s, ..) = board();
    let front = copper_layers(&s)[0];
    let points = json!([{"x_nm":10_000_000,"y_nm":34_800_000},{"x_nm":14_600_000,"y_nm":34_800_000}]);
    s.apply(ADD_TRACKS, &json!({"layer":front,"width_nm":200_000,"points":points,"expected_revision":s.revision()})).unwrap();
    let rules = Rules { clearance_nm: 1_000_000, edge_clearance_nm: 300_000, min_annular_ring_nm: 200_000, ..Rules::default() };
    let checked = view(&s).check_design(rules);
    for (limit, constraints, kinds) in [
        (Limit::CopperSpacing, json!({"copper":{"min_copper_spacing_nm":rules.clearance_nm}}), &[Kind::Clearance][..]),
        (Limit::CopperToEdge, json!({"copper":{"copper_to_edge_clearance_nm":rules.edge_clearance_nm}}), &[Kind::EdgeClearance, Kind::OutsideBoard]),
        (Limit::AnnularRing, json!({"holes":{"min_annular_ring_nm":rules.min_annular_ring_nm}}), &[Kind::AnnularRing]),
    ] {
        let expected: usize = kinds.iter().filter_map(|kind| checked.counts.get(kind)).sum();
        let report = view(&s).check_capability(&read(constraints));
        assert!(expected > 0, "{limit:?}: the fixture has nothing to find");
        assert_eq!(verdict(&report, limit), &Verdict::Failed { count: expected }, "{limit:?}");
        assert_eq!(report.total, expected, "{limit:?} alone");
    }
}

/// Via limits: sizes and the aspect ratio are compared, a drill limit the finished hole does not
/// prove stays open, and a process without through vias fails every via.
#[test]
fn through_vias_are_compared_with_their_own_limits() {
    let (mut s, _, via) = board();
    let through = |limits: Value| read(json!({"via_capabilities":{"through":limits}}));
    let sizes = through(json!({"supported":true,"min_drill_nm":200_000,"min_finished_hole_nm":200_000,"min_land_diameter_nm":600_000,
        "min_annular_ring_nm":160_000,"max_aspect_ratio":"8"}));
    let report = view(&s).check_capability(&sizes);
    assert_eq!(verdict(&report, Limit::ThroughVias), &Verdict::Passed);
    assert_eq!(verdict(&report, Limit::ThroughTool), &Verdict::Passed);
    assert_eq!(verdict(&report, Limit::ThroughHole), &Verdict::Passed);
    assert_eq!(verdict(&report, Limit::ThroughLand), &Verdict::Failed { count: 1 });
    assert_eq!(verdict(&report, Limit::ThroughRing), &Verdict::Failed { count: 1 });
    assert!(matches!(verdict(&report, Limit::ThroughAspect), Verdict::Incomplete { count: 0, .. }), "the thickness is not set");

    let drill = view(&s).check_capability(&through(json!({"supported":true,"min_drill_nm":250_000})));
    assert!(matches!(verdict(&drill, Limit::ThroughTool), Verdict::Incomplete { count: 0, reason } if reason.starts_with("1 plated hole has")));
    assert_eq!(drill.passed, None);

    let refused = view(&s).check_capability(&through(json!({"supported":false})));
    assert_eq!(refused.findings[0].items, [via.to_string()]);
    assert_eq!(verdict(&refused, Limit::ThroughVias), &Verdict::Failed { count: 1 });

    let mut setup = json!(view(&s).setup().unwrap());
    setup["stackup"]["finished_thickness_nm"] = json!(1_600_000);
    s.apply(crate::SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":s.revision()})).unwrap();
    for (ratio, expected) in [("8", Verdict::Passed), ("7.9", Verdict::Failed { count: 1 })] {
        let report = view(&s).check_capability(&through(json!({"supported":true,"max_aspect_ratio":ratio})));
        assert_eq!(verdict(&report, Limit::ThroughAspect), &expected, "{ratio}");
    }
}

/// Offered stackups are compared by copper layers and thickness, and what the board does not
/// state, or this check does not measure, is incomplete instead of passed.
#[test]
fn stackups_are_compared_and_unknown_limits_stay_open() {
    let (s, ..) = board();
    let with = |offered: Value| {
        let mut document = document(json!({}));
        document["offered_stackups"] = offered;
        view(&s).check_capability(&profile(&document).unwrap())
    };
    let own = json!(view(&s).setup().unwrap());
    let four = {
        let mut s = Session::default();
        s.apply("project.new", &json!({"create_board":true})).unwrap();
        s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":4,"expected_revision":s.revision()})).unwrap();
        json!(s.project().unwrap().board_setup().unwrap())
    };
    let (first, second) = (Uuid::from_u128(1), Uuid::from_u128(2));
    let report = with(json!([{"id":first,"name":"Four","setup":four}]));
    assert_eq!(report.findings[0].message, "No offered stackup has 2 copper layers");
    assert_eq!(report.findings[0].at, None);
    let report = with(json!([{"id":first,"name":"Four","setup":four},{"id":second,"name":"Two","setup":own}]));
    assert_eq!((verdict(&report, Limit::Stackup), report.passed), (&Verdict::Passed, Some(true)));
    let report = with(json!([{"id":second,"name":"Two","setup":own,"max_finished_thickness_nm":1_600_000}]));
    assert!(matches!(verdict(&report, Limit::Stackup), Verdict::Incomplete { count: 0, .. }));

    let bare = routed_fixture();
    let limits = json!({"copper":{"copper_to_edge_clearance_nm":200_000},"silkscreen":{"min_text_height_nm":800_000}});
    let report = view(&bare).check_capability(&read(limits));
    assert_eq!(report.passed, None);
    assert!(matches!(verdict(&report, Limit::CopperToEdge), Verdict::Incomplete { count: 0, .. }));
    assert!(matches!(verdict(&report, Limit::SilkscreenText), Verdict::Incomplete { count: 0, .. }));
}

/// The command refuses what the profile's own decoder refuses.
#[test]
fn an_invalid_profile_is_refused() {
    let mut s = routed_fixture();
    let mut unknown = document(json!({}));
    unknown["limits"] = json!({});
    for profile in [unknown, document(json!({"copper":{"min_trace_width_nm":0}})), json!({}), json!("Standard")] {
        assert!(matches!(s.execute(CHECK_CAPABILITY, &json!({"profile":profile})), Err(CommandError::InvalidParams(_))), "{profile}");
    }
    assert!(s.execute(CHECK_CAPABILITY, &json!({})).is_err());
}

/// A blind via is compared with the blind and buried entries instead of the through ones: whether
/// they are offered, between which layers, and how small. A span offered for microvias stays open.
#[test]
fn blind_vias_are_compared_with_their_own_limits() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":4,"expected_revision":s.revision()})).unwrap();
    let stack: Vec<Uuid> = view(&s).setup().unwrap().copper_stack().map(|copper| copper.layer).collect();
    let params = json!({"at":{"x_nm":0,"y_nm":0},"span":{"start":stack[0],"end":stack[1]},
        "via_diameter_nm":500_000,"via_drill_nm":200_000,"expected_revision":s.revision()});
    s.apply(ADD_VIA, &params).unwrap();
    let check = |vias: Value| view(&s).check_capability(&read(json!({"via_capabilities":vias})));
    let blind = |start: u16, end: u16, hole: i64| {
        json!({"supported":true,"permitted_spans":[{"start_copper_index":start,"end_copper_index":end}],
            "min_finished_hole_nm":hole,"min_land_diameter_nm":400_000})
    };

    let through = check(json!({"through":{"supported":false}}));
    assert_eq!(verdict(&through, Limit::ThroughVias), &Verdict::Passed, "{through:?}");
    assert!(matches!(verdict(&through, Limit::BlindVias), Verdict::Incomplete { count: 0, .. }), "the profile does not mention them");
    assert_eq!(through.passed, None);
    let refused = check(json!({"blind_buried":{"supported":false}}));
    assert_eq!(verdict(&refused, Limit::BlindVias), &Verdict::Failed { count: 1 });
    let fits = check(json!({"blind_buried":blind(1, 2, 200_000)}));
    assert!([Limit::BlindVias, Limit::BlindSpans, Limit::BlindHole, Limit::BlindLand].iter().all(|limit| verdict(&fits, *limit) == &Verdict::Passed));
    let other = check(json!({"blind_buried":blind(2, 3, 250_000)}));
    for limit in [Limit::BlindSpans, Limit::BlindHole] {
        assert_eq!(verdict(&other, limit), &Verdict::Failed { count: 1 }, "{limit:?}");
    }
    let micro = json!({"supported":true,"permitted_spans":[{"start_copper_index":1,"end_copper_index":2}],
        "min_diameter_nm":100_000,"min_land_diameter_nm":250_000,"max_aspect_ratio":"1"});
    let open = check(json!({"blind_buried":blind(2, 3, 200_000),"microvia":micro}));
    for limit in [Limit::BlindSpans, Limit::BlindHole, Limit::BlindLand] {
        assert!(matches!(verdict(&open, limit), Verdict::Incomplete { count: 0, .. }), "{limit:?}");
    }
}
