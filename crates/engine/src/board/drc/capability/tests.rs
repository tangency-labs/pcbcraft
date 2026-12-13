use super::*;
use crate::{
    ADD_TRACKS, ADD_VIA,
    board::{
        drc::tests::outline,
        track::tests::{copper_layers, routed_fixture, view},
    },
    persistence::encode_documents,
};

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
