//! Original command-built boards cover the checker output independently of message formatting.
use super::*;
use crate::{
    board::track::tests::{copper_layers, routed_fixture, view},
    net_classes,
    nets::{Anchor, AnchorKind},
};
use std::{collections::BTreeSet, sync::Arc};

/// Author fixture edits at the current revision through the shared command path.
fn apply(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

/// Discover each command-created class by identity rather than by its display name.
fn class(session: &mut Session, name: &str, rules: Value) -> Uuid {
    let before: BTreeSet<_> = session.project().unwrap().net_classes().definitions.iter().map(|definition| definition.id).collect();
    apply(session, net_classes::CREATE, json!({"name":name,"rules":rules}));
    session.project().unwrap().net_classes().definitions.iter().find(|definition| !before.contains(&definition.id)).unwrap().id
}

/// Assign a real terminal from the fixture rather than authoring project JSON.
fn assign(session: &mut Session, classes: &[Uuid]) {
    let project = session.project().unwrap();
    let object = *project.components.keys().next().unwrap();
    let anchor =
        Anchor { kind: AnchorKind::Terminal, project: project.id, scope: project.net_scope(), occurrence: Uuid::nil(), object, terminal: "1".into() };
    apply(session, crate::nets::SET_CLASSES, json!({"target":{"kind":"derived","anchor":anchor},"classes":classes}));
}

/// Check each fixture through both read-only paths without changing bytes, revision or history.
fn report(session: &mut Session, params: Value) -> Report {
    let snapshot = session.snapshot().unwrap();
    let documents = crate::persistence::encode_documents(snapshot.clone()).unwrap();
    let revision = session.revision();
    let inspected = session.inspect();
    let response = session.execute(CHECK_DESIGN, &params).unwrap();
    assert_eq!(response["revision"], json!(revision));
    draft2020_12::validate(schema(), &response).unwrap();
    let expected = &response["design_check"];
    let mut result = None;
    for budget in [1, 1024] {
        let mut job = session.design_check_job(&params).unwrap();
        while !job.step(budget) {}
        let found = job.take_report().unwrap();
        assert_eq!(&json!(found), expected);
        assert!(job.take_report().is_none());
        result = Some(found);
    }
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert_eq!(session.inspect(), inspected);
    assert_eq!(crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap(), documents);
    result.unwrap()
}

/// Place an explicitly assigned via away from the command-built fixture's pads.
fn assigned_via(session: &mut Session, target: &Value, x_nm: i64) -> Uuid {
    let before: BTreeSet<_> = view(session).vias().iter().map(|via| via.id).collect();
    apply(session, crate::ADD_VIA, json!({"at":{"x_nm":x_nm,"y_nm":-30_000_000},"target":target}));
    view(session).vias().iter().find(|via| !before.contains(&via.id)).unwrap().id
}

/// Exercise retired via targets through commands, and diagnose a reopened via-only short.
/// Conflicting geometry is fault-injected after valid construction because edits refuse shorts.
fn via_reports() -> Vec<Report> {
    let mut session = routed_fixture();
    apply(&mut session, crate::net_labels::ADD, json!({"name":"DIAGNOSTIC","style":"global","x_nm":-50_000_000,"y_nm":0}));
    let project = session.project().unwrap();
    let label = project.net_labels().iter().find(|label| label.name == "DIAGNOSTIC").unwrap().object_id();
    let registry = project.inspect_net_registry().unwrap();
    let row = registry["nets"].as_array().unwrap().iter().find(|row| row["name"] == "DIAGNOSTIC").unwrap();
    let via = assigned_via(&mut session, &json!({"kind":"derived","anchor":row["anchor"]}), -30_000_000);
    let active = report(&mut session, json!({}));
    // The ratsnest lists only pad endpoints; the isolated via is not itself an unrouted pad.
    assert!(!active.counts.contains_key(&Kind::ViaNetUnresolved));
    apply(&mut session, crate::net_labels::DELETE, json!({"id":label}));
    let retired = report(&mut session, json!({}));
    let finding = retired.violations.iter().find(|finding| finding.kind == Kind::ViaNetUnresolved).unwrap();
    assert_eq!(finding.items, vec![via.to_string()]);
    assert!(finding.message.contains("retired"), "{}", finding.message);
    assert!(finding.measure.is_none());

    let mut conflicting = routed_fixture();
    let registry = conflicting.project().unwrap().inspect_net_registry().unwrap();
    let targets: Vec<_> = registry["nets"].as_array().unwrap().iter().map(|row| json!({"kind":"derived","anchor":row["anchor"]})).collect();
    assert!(targets.len() >= 2);
    let a = assigned_via(&mut conflicting, &targets[0], -30_000_000);
    let b = assigned_via(&mut conflicting, &targets[1], -28_000_000);
    let mut reopened = conflicting.project().unwrap().clone();
    Arc::make_mut(&mut reopened.board).vias.iter_mut().find(|via| via.id == b).unwrap().at.x_nm = -29_600_000;
    conflicting.open_snapshot(Arc::new(reopened));
    let shorted = report(&mut conflicting, json!({}));
    let short = shorted.violations.iter().find(|finding| finding.kind == Kind::Short).unwrap();
    assert!(short.items.contains(&a.to_string()) && short.items.contains(&b.to_string()));
    assert_eq!(short.nets.len(), 2);
    assert!(short.nets.iter().all(|net| net.terminals.is_empty()));
    vec![active, retired, shorted]
}

/// Teardrop copper is authored through the geometry command. The board-level checker emits
/// a typed diagnostic, while both command entry points refuse to start an incomplete check.
fn unsupported_geometry_report() -> Report {
    use crate::board::teardrop::{EDIT_TEARDROPS, Length, Parameters, Record};

    let mut session = routed_fixture();
    super::tests::outline(&mut session);
    let board = view(&session).target.board;
    let front = copper_layers(&session)[0];
    let at = Point { x_nm: 0, y_nm: 20_000_000 };
    let end = Point { x_nm: 600_000, y_nm: 20_000_000 };
    apply(&mut session, crate::ADD_VIA, json!({"board":board,"at":at,"via_diameter_nm":500_000,"via_drill_nm":300_000}));
    apply(&mut session, crate::ADD_TRACKS, json!({"layer":front,"width_nm":100_000,"points":[at,end]}));
    let via = view(&session).vias()[0].id;
    let track = view(&session).tracks()[0].id;
    let record = Record {
        id: Uuid::from_u128(0xd05),
        via,
        track,
        parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None },
    };
    let id = record.id.to_string();
    apply(&mut session, EDIT_TEARDROPS, json!({"board":board,"edits":{"add":[record],"remove":[]}}));
    assert!(matches!(session.check_design(&json!({"board":board})), Err(CommandError::Unavailable(_))));
    assert!(matches!(session.design_check_job(&json!({"board":board})), Err(CommandError::Unavailable(_))));
    let report = view(&session).check_design(Rules::default());
    let [finding] = report.violations.as_slice() else { panic!("expected one geometry finding") };
    assert_eq!(report.total, 1);
    assert_eq!(finding.kind, Kind::UnsupportedGeometry);
    assert_eq!(finding.items, [id]);
    report
}

/// Add one zone over the whole outlined fixture on the net of the first unrouted pad.
fn zone_fixture(min_island_area_nm2: u64) -> Session {
    use crate::board::zones::{ADD_ZONE, Options};

    let mut session = routed_fixture();
    super::tests::outline(&mut session);
    let line = view(&session).ratsnest().unwrap().lines[0].clone();
    let pad = format!("{}:{}", line.from.footprint, line.from.pad.number.as_str());
    let target = view(&session).net_class_target_for_copper(&pad).unwrap().unwrap();
    let points = [[-5_000_000, -5_000_000], [25_000_000, -5_000_000], [25_000_000, 35_000_000], [-5_000_000, 35_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let options = Options { min_island_area_nm2, ..Options::default() };
    let layer = copper_layers(&session)[0];
    apply(&mut session, ADD_ZONE, json!({"layer":layer,"target":target,"points":points,"options":options}));
    session
}

/// Zone and outline diagnostics are authored through shared commands. Fill clearance and
/// board-edge findings come from exact region tests and carry only the request bound.
fn zone_and_outline_reports() -> Vec<Report> {
    use crate::board::{fill::UNFILL_ZONES, zones::ADD_ZONE};

    let mut session = zone_fixture(0);
    let stricter = report(&mut session, json!({"clearance_nm":500_000,"edge_clearance_nm":2_000_000}));
    for (kind, required) in [(Kind::Clearance, 500_000), (Kind::EdgeClearance, 2_000_000)] {
        let zone = view(&session).zones()[0].id.to_string();
        let finding = stricter
            .violations
            .iter()
            .find(|finding| finding.kind == kind && finding.items[0] == zone)
            .unwrap_or_else(|| panic!("{kind:?}: {stricter:#?}"));
        assert!(finding.measure.is_none() && !finding.can_be_waived());
        let row = json!(finding);
        assert_eq!(row["rule_source"], "zone_region");
        let property = row["rule_id"].as_str().unwrap();
        assert_eq!(json!(stricter.rules)[property], required);
        assert_eq!(stricter.sources[property], crate::board::rules::Source::Request);
    }
    session.execute(UNFILL_ZONES, &json!({})).unwrap();
    let unfilled = report(&mut session, json!({}));
    let finding = unfilled.violations.iter().find(|finding| finding.kind == Kind::ZoneFillUnavailable).unwrap();
    assert!(finding.measure.is_none());

    let disconnected = report(&mut zone_fixture(crate::board::zones::MAX_ISLAND_AREA_NM2), json!({}));
    let finding = disconnected.violations.iter().find(|finding| finding.kind == Kind::ZoneDisconnected).unwrap();
    assert!(finding.items.len() > 1 && finding.measure.is_none());

    let mut retired = routed_fixture();
    super::tests::outline(&mut retired);
    apply(&mut retired, crate::net_labels::ADD, json!({"name":"ZONE ONLY","style":"global","x_nm":-50_000_000,"y_nm":0}));
    let project = retired.project().unwrap();
    let label = project.net_labels().iter().find(|label| label.name == "ZONE ONLY").unwrap().object_id();
    let registry = project.inspect_net_registry().unwrap();
    let row = registry["nets"].as_array().unwrap().iter().find(|row| row["name"] == "ZONE ONLY").unwrap();
    let target = json!({"kind":"derived","anchor":row["anchor"]});
    let points = [[0, 20_000_000], [4_000_000, 20_000_000], [4_000_000, 24_000_000], [0, 24_000_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let layer = copper_layers(&retired)[0];
    apply(&mut retired, ADD_ZONE, json!({"layer":layer,"target":target,"points":points}));
    apply(&mut retired, crate::net_labels::DELETE, json!({"id":label}));
    let unavailable = report(&mut retired, json!({}));
    let finding = unavailable.violations.iter().find(|finding| finding.kind == Kind::ZoneNetUnavailable).unwrap();
    assert_eq!(finding.items, [view(&retired).zones()[0].id.to_string()]);

    let mut overlapping = routed_fixture();
    let mut drawings = [super::tests::outline_square(&mut overlapping, -5, -5, 40), super::tests::outline_square(&mut overlapping, 25, -5, 20)];
    drawings.sort();
    let ambiguous = report(&mut overlapping, json!({}));
    let finding = ambiguous.violations.iter().find(|finding| finding.kind == Kind::AmbiguousOutline).unwrap();
    assert_eq!(finding.items, drawings.iter().map(Uuid::to_string).collect::<Vec<_>>());
    vec![stricter, unfilled, disconnected, unavailable, ambiguous]
}

/// The first terminal has both a 6 mm drill and a 0.5 mm slot on different pads.
fn hole_reports() -> [Report; 3] {
    let mut s = super::tests::mixed_holes_board(true);
    let ranges = report(
        &mut s,
        json!({
            "min_plated_drill_nm":400_000, "max_plated_drill_nm":5_000_000,
            "min_plated_slot_width_nm":600_000,
            "min_non_plated_drill_nm":300_000, "max_non_plated_drill_nm":6_000_000,
            "min_non_plated_slot_width_nm":500_000, "max_non_plated_slot_width_nm":4_000_000
        }),
    );
    let narrow = report(&mut s, json!({"max_plated_slot_width_nm":400_000}));
    let pin = s.project().unwrap().symbols()[0].pins()[0];
    apply(&mut s, crate::net_labels::ADD, json!({"name":"SHIELD","style":"global","x_nm":pin.x_nm,"y_nm":pin.y_nm}));
    let id = class(&mut s, "Shield holes", json!({"max_plated_drill_nm":4_000_000,"min_plated_slot_width_nm":700_000}));
    assign(&mut s, &[id]);
    let classified = report(&mut s, json!({"max_plated_drill_nm":5_000_000,"min_plated_slot_width_nm":600_000}));
    for (kind, limit) in [(Kind::PlatedDrill, 4_000_000), (Kind::PlatedSlotWidth, 700_000)] {
        let row = classified.violations.iter().find(|v| v.kind == kind).unwrap();
        assert_eq!(row.measure.unwrap().limit, limit);
        assert_eq!(json!(row)["rule_source"], "class_rules");
    }
    [ranges, narrow, classified]
}

/// Commands construct the fixtures; unavailable class policy and conflicting via geometry are
/// fault-injected only after valid construction, since commands refuse those inconsistent states.
fn fixtures() -> Vec<Report> {
    let mut session = routed_fixture();
    let mut reports = vec![report(&mut session, json!({}))];
    super::tests::outline(&mut session);
    let layer = copper_layers(&session)[0];
    for (x, y) in [(30_000_000, 0), (0, -4_900_000)] {
        apply(
            &mut session,
            crate::ADD_TRACKS,
            json!({"layer":layer,"width_nm":100_000,"points":[{"x_nm":x,"y_nm":y},{"x_nm":x+1_000_000,"y_nm":y}]}),
        );
    }
    apply(&mut session, crate::ADD_VIA, json!({"at":{"x_nm":10_000_000,"y_nm":25_000_000},"via_diameter_nm":400_000,"via_drill_nm":300_000}));
    reports.push(report(&mut session, json!({"min_via_diameter_nm":500_000,"min_via_drill_nm":350_000})));
    reports.push(report(&mut session, json!({"max_via_diameter_nm":399_999,"max_via_drill_nm":299_999})));
    let board = view(&session).target.board;
    apply(
        &mut session,
        crate::board::rules::SET_RULES,
        json!({"board":board,"rules":Rules { min_track_width_nm:300_000, preferred_track_width_nm:350_000, ..Rules::default() }}),
    );
    reports.push(report(&mut session, json!({})));
    reports.push(report(
        &mut session,
        json!({
            "board": board,
            "fabrication_profile": {
                "format": crate::board::fabrication_profile::CURRENT_FORMAT,
                "id": Uuid::from_u128(0x1282),
                "revision": 1,
                "name": "Fixture profile",
                "version_date": "2026-12-13",
                "provenance": {"document": "Synthetic capability table"},
                "units": {"length": "nm", "ratio": "1"},
                "constraints": {"copper": {"min_copper_spacing_nm": 250_000}}
            }
        }),
    ));
    let placements: Vec<_> = view(&session).footprints().map(|footprint| (footprint.id.clone(), footprint.position)).collect();
    apply(
        &mut session,
        crate::SET_FOOTPRINT_TRANSFORM,
        json!({"footprint":placements[0].0,"x_nm":placements[1].1.x_nm+300_000,"y_nm":placements[1].1.y_nm,"rotation":0}),
    );
    reports.push(report(&mut session, json!({})));
    let mut touching = super::short_tests::coincident_named_pads(2, "local", false);
    reports.push(report(&mut touching, json!({})));

    let mut classified = routed_fixture();
    let project = classified.project().unwrap();
    let object = *project.components.keys().next().unwrap();
    let terminal = project.component_terminal(object, "1").unwrap();
    let pad = project.pad_for_terminal(terminal).unwrap();
    let at = project.board.pad_position(pad).unwrap();
    apply(&mut classified, crate::ADD_VIA, json!({"at":at}));
    let minimum = class(&mut classified, "Drill minimum", json!({"min_via_drill_nm":700_000}));
    let maximum = class(&mut classified, "Drill maximum", json!({"max_via_drill_nm":600_000}));
    assign(&mut classified, &[minimum, maximum]);
    reports.push(report(&mut classified, json!({})));

    let mut broken = classified.project().unwrap().clone();
    Arc::make_mut(&mut broken.net_classes).definitions.clear();
    classified.open_snapshot(Arc::new(broken));
    let snapshot = classified.snapshot().unwrap();
    let unavailable = view(&classified).check_design(Rules::default());
    let mut job = classified.design_check_job(&json!({})).unwrap();
    while !job.step(7) {}
    assert_eq!(job.take_report().unwrap(), unavailable);
    assert!(Arc::ptr_eq(&snapshot, &classified.snapshot().unwrap()));
    let finding = unavailable.violations.iter().find(|finding| finding.kind == Kind::UnsupportedNetClasses).unwrap();
    assert!(finding.message.contains("Unknown net class"), "{}", finding.message);
    reports.push(unavailable);
    reports.extend(via_reports());
    reports.extend(hole_reports());
    reports.push(unsupported_geometry_report());
    reports.extend(zone_and_outline_reports());

    reports.push(report(&mut crate::board::ratsnest::tests::fixture(), json!({})));
    reports.push(report(&mut crate::board::fill::tests::one_spoke_board(), json!({})));
    reports.push(report(&mut crate::board::footprint_rule_area::tests::report_board(), json!({})));
    reports.push(report(&mut super::jumper_tests::report_board(), json!({})));
    reports.push(report(&mut crate::board::matching_groups::report::tests::report_board(), json!({})));
    reports.push(report(&mut super::mask_bridge_tests::report_board(), json!({})));
    reports.push(report(
        &mut super::mask_tests::report_board(),
        json!({"min_mask_sliver_nm":100_000,"hole_to_hole_nm":500_000,"hole_to_copper_nm":500_000}),
    ));
    // Intentionally missing class: do not ask persistence to save this invalid snapshot.
    let parallel = super::parallel_tests::report_board();
    reports.push(view(&parallel).check_design(Rules::default()));
    let mut tied = routed_fixture();
    let ids: Vec<_> = tied.project().unwrap().symbols().iter().map(|symbol| format!("component-{}", symbol.component)).collect();
    apply(&mut tied, crate::decoupling::EDIT, json!({"default_max_distance_nm":1,"ties":[{"capacitor":ids[1],"part":ids[2],"pins":["2"]}]}));
    reports.push(report(&mut tied, json!({})));
    apply(&mut tied, crate::decoupling::EDIT, json!({"ties":[{"capacitor":ids[1],"part":ids[0],"pins":["2"]}]}));
    reports.push(report(&mut tied, json!({})));
    // Geometry failures ordinarily prevented by editing or export. Feed diagnostic rows
    // through the standard collector; none has a numeric comparison or a waiver.
    let mut found = Findings::default();
    for kind in [Kind::ZoneFabrication, Kind::MaskSliverUnavailable, Kind::SilkscreenUnavailable] {
        found.push(Violation {
            origin: Origin::Standard,
            kind,
            message: "fixture diagnostic".into(),
            at: Point { x_nm: 0, y_nm: 0 },
            items: vec!["footprint-1".into()],
            clearance: None,
            nets: Vec::new(),
            measure: None,
        });
    }
    let board = view(&session);
    reports.push(found.finish(board, board.effective_rules(), None));
    reports
}

/// Ring navigation must not alter the report, waiver measurement or fingerprint, even
/// when class rules rather than the board supply the minimum.
#[test]
fn ring_land_survives_rule_identification_without_changing_the_wire_finding() {
    let layer = Uuid::from_u128(23);
    let rules = Rules::default();
    for (limit, source) in [(rules.min_annular_ring_nm, "sources"), (rules.min_annular_ring_nm + 1, "class_rules")] {
        let mut base = Violation {
            origin: Origin::Standard,
            kind: Kind::AnnularRing,
            message: "Plated pad annular ring".into(),
            at: Point { x_nm: 0, y_nm: 0 },
            items: vec!["footprint-1:1".into()],
            clearance: None,
            nets: Vec::new(),
            measure: Some(Measure::new(50_000., limit)),
        };
        let mut other = Violation { origin: Origin::Land { layer, class: false }, ..base.clone() };
        base.identify(rules);
        other.identify(rules);
        assert_eq!(other.land_layer(), Some(layer));
        assert_eq!(other.measure.unwrap().layer, None);
        assert_eq!(json!(other)["rule_source"], source);
        assert_eq!(json!(base), json!(other));
        let mut first = Fingerprint::default();
        let mut second = Fingerprint::default();
        first.add(&base);
        second.add(&other);
        assert_eq!(first, second);
    }
}

/// A pad override and a class can each supply the clearance. Equal board limits still
/// use the board source. No navigation detail may leak into the wire or waiver comparison.
#[test]
fn clearance_land_survives_board_pad_and_class_attribution() {
    let layer = Uuid::from_u128(23);
    let rules = Rules::default();
    for (pad, extra, source) in [(false, 0, "sources"), (true, 0, "sources"), (true, 1, "pad"), (false, 1, "class_rules")] {
        let mut base = Violation {
            origin: if pad { Origin::Pad(None) } else { Origin::Standard },
            kind: Kind::Clearance,
            message: "Copper clearance".into(),
            at: Point { x_nm: 0, y_nm: 0 },
            items: vec!["footprint-1:1".into(), "footprint-2:1".into()],
            clearance: None,
            nets: Vec::new(),
            measure: Some(Measure::new(50_000., rules.clearance_nm + extra)),
        };
        let origin = if pad { Origin::Pad(Some(layer)) } else { Origin::Land { layer, class: false } };
        let mut other = Violation { origin, ..base.clone() };
        base.identify(rules);
        other.identify(rules);
        assert_eq!(other.land_layer(), Some(layer));
        assert_eq!(other.measure.unwrap().layer, None);
        assert_eq!(json!(other)["rule_source"], source);
        assert_eq!(json!(other), json!(base));
    }
}

/// Matching-group navigation metadata must survive rule identification for all three
/// matching-group kinds without altering the wire JSON or finding fingerprint.
#[test]
fn matching_group_origin_survives_identification_without_changing_the_wire_finding() {
    use crate::board::matching_groups::Member;
    let group = Uuid::from_u128(41);
    let net = Member::Net { net: Uuid::from_u128(42) };
    let pair = Member::Pair { pair: Uuid::from_u128(43) };
    let rules = Rules::default();
    let cases = [
        (Kind::MatchingGroupLength, Some(net), Some(Measure::new(800_000., 500_000)), "matching_groups"),
        (Kind::MatchingGroupPairSkew, Some(pair), Some(Measure::new(300_000., 100_000)), "matching_groups"),
        (Kind::MatchingGroupUnchecked, None, None, "implicit"),
        (Kind::MatchingGroupUnchecked, Some(net), None, "implicit"),
    ];
    for (kind, member, measure, source) in cases {
        let mut base = Violation {
            origin: Origin::Standard,
            kind,
            message: "Matching group \"Bus: A\" (id 00000000-0000-0000-0000-000000000029): net N1".into(),
            at: Point { x_nm: 0, y_nm: 0 },
            items: vec!["footprint-1:1".into()],
            clearance: None,
            nets: Vec::new(),
            measure,
        };
        let mut other = Violation { origin: Origin::MatchingGroup { group, member }, ..base.clone() };
        base.identify(rules);
        other.identify(rules);
        assert_eq!(base.matching_group(), None);
        assert_eq!(other.matching_group(), Some((group, member)));
        assert_eq!(json!(other)["rule_source"], source);
        assert_eq!(json!(other), json!(base));
        let mut first = Fingerprint::default();
        let mut second = Fingerprint::default();
        first.add(&base);
        second.add(&other);
        assert_eq!(first, second);
    }
}

/// A stronger class supplies the actual operand while source references retain both the
/// weaker baseline and exact class revision; a still-stronger request wins pair clearance.
#[test]
fn finding_class_limits_do_not_report_the_weaker_baseline_as_required() {
    let mut session = routed_fixture();
    let project = session.project().unwrap();
    let object = *project.components.keys().next().unwrap();
    let pad = project.pad_for_terminal(project.component_terminal(object, "1").unwrap()).unwrap();
    let at = project.board.pad_position(pad).unwrap();
    let layer = copper_layers(&session)[0];
    apply(&mut session, crate::ADD_TRACKS, json!({"layer":layer,"points":[at,Point {x_nm:at.x_nm,y_nm:at.y_nm+2_000_000}],"width_nm":250_000}));
    let id = class(&mut session, "Wide copper", json!({"min_track_width_nm":400_000,"preferred_track_width_nm":500_000,"clearance_nm":600_000}));
    assign(&mut session, &[id]);
    for (params, clearance) in [(json!({}), 600_000), (json!({"min_track_width_nm":300_000,"clearance_nm":700_000}), 700_000)] {
        let report = report(&mut session, params);
        let width = report.violations.iter().find(|finding| finding.kind == Kind::TrackWidth).unwrap();
        assert_eq!(width.measure, Some(Measure::new(250_000., 400_000)));
        assert_eq!(json!(width)["rule_source"], "class_rules");
        let policy = report.class_rules.as_ref().unwrap().rules_for(&width.items[0]).unwrap();
        assert!(policy.resolution.contributions[&net_classes::Property::MinTrackWidthNm].iter().any(|contribution| contribution.value_nm == 400_000
            && matches!(contribution.source, net_classes::Source::Class { rule, revision:1 } if rule == id)));
        assert!(report.violations.iter().any(|finding| finding.kind == Kind::Clearance && finding.measure.unwrap().limit == clearance));
    }
}

fn schema() -> &'static Value {
    static SCHEMA: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    SCHEMA.get_or_init(|| {
        let schema = serde_json::from_str(include_str!("../../../../../docs/schemas/drc-report-v1.schema.json")).unwrap();
        draft2020_12::check_schema(&schema, "https://pcbcraft.dev/schemas/drc-report-v1.schema.json");
        schema
    })
}

/// The review contract is independently addressable; saved reports still use v1.
fn review_schema() -> &'static Value {
    static SCHEMA: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    SCHEMA.get_or_init(|| {
        let schema = serde_json::from_str(include_str!("../../../../../docs/schemas/drc-report-v2.schema.json")).unwrap();
        draft2020_12::check_schema(&schema, "https://pcbcraft.dev/schemas/drc-report-v2.schema.json");
        schema
    })
}

/// Check the whole envelope using the contract selected by the presence of review fields.
pub(super) fn validate_report(report: &Value) {
    let contract = if report.get("filter").is_some() { review_schema() } else { schema() };
    draft2020_12::validate(contract, &json!({"revision":0,"design_check":report})).unwrap();
}

/// Without filter parameters both publishers keep the strict original shape. An explicit
/// empty list requests the new summary without changing which findings are returned.
#[test]
fn design_check_report_versions_agree_in_command_and_job() {
    let mut session = routed_fixture();
    let legacy = session.execute(CHECK_DESIGN, &json!({})).unwrap();
    draft2020_12::validate(schema(), &legacy).unwrap();
    assert!(draft2020_12::validate(review_schema(), &legacy).is_err());
    for params in [json!({}), json!({"severities":[]}), json!({"kinds":[]}), json!({"nets":[]}), json!({"nets":["missing"]})] {
        let response = session.execute(CHECK_DESIGN, &params).unwrap();
        let mut job = session.design_check_job(&params).unwrap();
        assert!((0..10_000).any(|_| job.step(16)));
        let report = job.take_report().unwrap();
        assert_eq!(json!(report), response["design_check"]);
        if params == json!({}) {
            assert_eq!(response, legacy);
            continue;
        }
        draft2020_12::validate(review_schema(), &response).unwrap();
        assert!(draft2020_12::validate(schema(), &response).is_err());
        assert_eq!(response["design_check"]["overall"]["counts"], legacy["design_check"]["counts"]);
        assert_eq!(response["design_check"]["overall"]["total"], legacy["design_check"]["total"]);
        if !report.review.filter.active() {
            let mut original = response.clone();
            let fields = original["design_check"].as_object_mut().unwrap();
            assert_eq!(fields.remove("filter"), Some(json!({"severities":[],"kinds":[],"nets":[]})));
            fields.remove("overall");
            assert_eq!(original, legacy);
        }
    }
}

#[test]
fn every_kind_has_a_valid_serialized_fixture() {
    let mut covered = BTreeSet::new();
    let mut via_rules = BTreeSet::new();
    let mut hole_rules = BTreeSet::new();
    for report in fixtures() {
        let envelope = json!({"revision":0,"design_check":report});
        draft2020_12::validate(schema(), &envelope).unwrap();
        for (i, finding) in report.violations.iter().enumerate() {
            covered.insert(finding.kind);
            let row = &envelope["design_check"]["violations"][i];
            let id = row["rule_id"].as_str().unwrap();
            assert!(row.get("measured").is_none() && row.get("required").is_none());
            match finding.kind {
                Kind::ViaDiameter | Kind::ViaDrill => {
                    let effective = report.class_rules.as_ref().map_or(report.rules, |context| context.limits_for(&finding.items[0], report.rules));
                    assert_eq!(row["measure"]["limit"], json!(effective)[id]);
                    if row["measure"]["limit"] == envelope["design_check"]["rules"][id] {
                        assert_eq!(row["rule_source"], "sources");
                        via_rules.insert(id.to_owned());
                    } else {
                        assert_eq!(row["rule_source"], "class_rules");
                    }
                }
                Kind::PlatedDrill | Kind::PlatedSlotWidth | Kind::NonPlatedDrill | Kind::NonPlatedSlotWidth => {
                    let m = finding.measure.unwrap();
                    let bound = if m.value < m.limit { "min" } else { "max" };
                    assert_eq!(id, format!("{bound}_{}_nm", row["kind"].as_str().unwrap()));
                    if row["rule_source"] == "sources" {
                        assert_eq!(envelope["design_check"]["rules"][id], m.limit);
                        hole_rules.insert(id.to_owned());
                    } else {
                        let effective = report.class_rules.as_ref().unwrap().limits_for(&finding.items[0], report.rules);
                        assert_eq!(json!(effective)[id], m.limit);
                    }
                }
                Kind::ThermalSpokes => {
                    assert_eq!(row["measure"]["value"], 1);
                    assert_eq!(row["measure"]["limit"], 2);
                    assert!(row["measure"]["layer"].is_string());
                }
                Kind::ParallelRun => {
                    assert_eq!(row["rule_index"], 1);
                    assert_eq!(row["measure"]["gap_limit"], 300_000);
                }
                Kind::ParallelRunUnavailable => assert_eq!(row["rule_index"], 0),
                Kind::JumperNets => {
                    assert_eq!(id, "jumper_net_consistency");
                    assert_eq!(row["rule_source"], "implicit");
                    assert!(row.get("measure").is_none());
                    let nets = row["nets"].as_array().unwrap();
                    assert_eq!(nets.len(), 2);
                    assert!(nets.iter().all(|net| !net["pads"].as_array().unwrap().is_empty() && net["network"].as_array().unwrap().len() == 32));
                }
                Kind::RuleBelowProfile => {
                    assert_eq!(id, "fabrication_profile_minimum");
                    assert_eq!(row["rule_source"], "implicit");
                    assert!(row.get("measure").is_none());
                    assert!(!report.below_profile.is_empty());
                }
                _ => {}
            }
        }
    }
    assert_eq!(hole_rules, crate::board::rules::HOLE_DRILL_LIMIT_FIELDS.iter().map(|id| (*id).to_owned()).collect());
    assert_eq!(covered, Kind::ALL.into_iter().collect());
    let declared: Vec<Kind> = serde_json::from_value(schema()["$defs"]["kind"]["enum"].clone()).unwrap();
    assert_eq!(declared.len(), Kind::ALL.len());
    assert_eq!(covered, declared.into_iter().collect());
    assert_eq!(
        via_rules,
        ["min_via_diameter_nm", "max_via_diameter_nm", "min_via_drill_nm", "max_via_drill_nm"].map(String::from).into_iter().collect()
    );
}

/// A fractional gap is rounded once for the finding's measure, with the rule set past the 3 nm
/// rounding slack so that the gap is reported; invalid results are rejected.
#[test]
fn fractional_gap_rounds_once_and_invalid_results_are_rejected() {
    let mut s = super::contour_tests::fixture(crate::board::definition::PadShape::Circle, 600_001, 600_001, Point { x_nm: 0, y_nm: 430_000 }, 60_000);
    // A gap within the 3 nm rounding slack of the rule is not reported, so the rule sits past it.
    let checked = report(&mut s, json!({"clearance_nm":100_004}));
    let gap = checked.violations.iter().find(|v| v.kind == Kind::Clearance).unwrap();
    assert_eq!(f64::from_bits(gap.clearance.unwrap().gap_nm_bits), 99_999.5);
    assert_eq!(json!(gap)["measure"], json!({"value":100_000,"limit":100_004}));
    let mut result = json!({"revision":s.revision(),"design_check":checked});
    result["design_check"]["violations"] = json!([gap]);
    for waived in [false, true] {
        let mut valid = result.clone();
        let path = if waived {
            valid["design_check"]["waived"] = json!([{"waiver":Uuid::nil(),"reason":"accepted","finding":gap}]);
            "/design_check/waived/0/finding"
        } else {
            "/design_check/violations/0"
        };
        draft2020_12::validate(schema(), &valid).unwrap();
        for field in ["rule_id", "measure", "measure/value", "measure/limit", "measure/extra", "measure/bad_type", "measure/crosses"] {
            let mut bad = valid.clone();
            let row = bad.pointer_mut(path).unwrap();
            match field {
                "measure/extra" => row["measure"]["unit"] = json!("nm"),
                "measure/bad_type" => row["measure"]["value"] = json!(0.5),
                "measure/crosses" => row["measure"]["crosses"] = json!(true),
                _ => {
                    let (object, key) = if let Some(key) = field.strip_prefix("measure/") { (&mut row["measure"], key) } else { (row, field) };
                    object.as_object_mut().unwrap().remove(key).unwrap();
                }
            }
            assert!(draft2020_12::validate(schema(), &bad).is_err(), "accepted {field} at {path}");
        }
    }
}

#[test]
fn jumper_reports_validate_active_waived_stale_and_reject_invalid_fields() {
    use crate::board::update::{APPLY_UPDATE, PREVIEW_UPDATE};
    type Mutation = (&'static str, fn(&mut Value));

    let mut s = super::jumper_tests::report_board();
    let board = view(&s).target.board;
    let active = report(&mut s, json!({}));
    let jumper_idx = active.violations.iter().position(|v| v.kind == Kind::JumperNets).unwrap();
    let finding = json!(&active.violations[jumper_idx]);
    assert_eq!(finding["rule_id"], "jumper_net_consistency");
    assert_eq!(finding["rule_source"], "implicit");
    assert!(finding.get("measure").is_none());

    apply(&mut s, waivers::WAIVE_FINDING, json!({"board":board,"finding":finding,"reason":"Reviewed"}));
    let waived = report(&mut s, json!({}));
    assert_eq!(json!(waived.waived[0].finding), finding);

    let label = s.project().unwrap().net_labels()[1].clone();
    let set = json!({"id":label.object_id(),"name":"GND_C","style":"global","x_nm":label.at.x_nm,"y_nm":label.at.y_nm});
    apply(&mut s, crate::net_labels::SET, set);
    apply(&mut s, PREVIEW_UPDATE, json!({"board":board}));
    let token = s.cached_board_update().unwrap().plan_token;
    apply(&mut s, APPLY_UPDATE, json!({"board":board,"plan_token":token}));
    let stale = report(&mut s, json!({}));
    assert_eq!(stale.counts.get(&Kind::JumperNets), Some(&1));
    let stale_envelope = json!({"revision":s.revision(),"design_check":stale});
    assert_eq!(stale_envelope["design_check"]["stale_waivers"][0]["status"], "nets_changed");
    assert_eq!(stale_envelope["design_check"]["stale_waivers"][0]["waiver"]["jumper_conflict"].as_array().unwrap().len(), 32);

    let finding_cases: [Mutation; 6] = [
        ("rule_id", |row| {
            row.as_object_mut().unwrap().remove("rule_id").unwrap();
        }),
        ("measure", |row| row["measure"] = json!({"value":0,"limit":0})),
        ("rule_index", |row| row["rule_index"] = json!(0)),
        ("empty_pads", |row| row["nets"][0]["pads"] = json!([])),
        ("short_network", |row| row["nets"][0]["network"] = json!(vec![0u8; 31])),
        ("bad_network_byte", |row| row["nets"][0]["network"][0] = json!(256)),
    ];
    let active_path = format!("/design_check/violations/{jumper_idx}");
    for (envelope, path) in [
        (json!({"revision":0,"design_check":active}), active_path.as_str()),
        (json!({"revision":0,"design_check":waived}), "/design_check/waived/0/finding"),
    ] {
        for (case, mutate) in finding_cases {
            let mut bad = envelope.clone();
            mutate(bad.pointer_mut(path).unwrap());
            assert!(draft2020_12::validate(schema(), &bad).is_err(), "accepted {case} at {path}");
        }
    }

    let stale_cases: [Mutation; 3] = [
        ("short_conflict", |entry| entry["waiver"]["jumper_conflict"] = json!(vec![0u8; 31])),
        ("bad_conflict_byte", |entry| entry["waiver"]["jumper_conflict"][0] = json!(256)),
        ("bad_status", |entry| entry["status"] = json!("unknown_status")),
    ];
    for (case, mutate) in stale_cases {
        let mut bad = stale_envelope.clone();
        mutate(&mut bad["design_check"]["stale_waivers"][0]);
        assert!(draft2020_12::validate(schema(), &bad).is_err(), "accepted stale {case}");
    }
}

#[test]
fn pages_preserve_totals_and_fingerprint_with_rule_metadata() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    apply(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    for i in 0..47 {
        apply(&mut s, crate::ADD_VIA, json!({"at":{"x_nm":(i%8)*500_000,"y_nm":(i/8)*500_000},"via_diameter_nm":400_000,"via_drill_nm":200_000}));
    }
    let first = s.check_design(&json!({"clearance_nm":5_000_000})).unwrap();
    assert_eq!(first["counts"]["clearance"], 1081);
    assert_eq!(first["violations"].as_array().unwrap().len(), MAX_LISTED);
    let next = s.check_design(&json!({"clearance_nm":5_000_000,"after":first["next"],"fingerprint":first["fingerprint"]})).unwrap();
    assert_eq!(next["stale"], false);
    for field in ["fingerprint", "total", "counts"] {
        assert_eq!(first[field], next[field]);
    }
    assert_eq!(next["offset"], MAX_LISTED);
    assert!(next["next"].is_null());
    assert_eq!(next["violations"].as_array().unwrap().len() + MAX_LISTED, first["total"].as_u64().unwrap() as usize);
    for page in [&first, &next] {
        let rows = page["violations"].as_array().unwrap();
        assert!(rows.len() <= MAX_LISTED && rows.iter().all(|row| row["rule_id"].is_string()));
    }
}

/// Fail-closed Draft 2020-12 subset evaluator for the checked-in DRC report schemas.
/// Any unrecognized keyword panics rather than silently passing.
mod draft2020_12 {
    use serde_json::Value;
    use uuid::Uuid;

    /// Verify schema meta-headers, keyword names, and `$ref` targets before validating instances.
    pub fn check_schema(root: &Value, id: &str) {
        let obj = root.as_object().expect("schema root must be an object");
        assert_eq!(obj.get("$schema").and_then(Value::as_str), Some("https://json-schema.org/draft/2020-12/schema"));
        assert_eq!(obj.get("$id").and_then(Value::as_str), Some(id));
        check_node(root, root);
    }

    fn resolve_ref<'a>(root: &'a Value, pointer: &str) -> &'a Value {
        let defs = root.get("$defs").expect("missing schema definitions");
        let path = pointer.strip_prefix("#/$defs").filter(|p| p.starts_with('/')).unwrap_or_else(|| panic!("unsupported $ref: {pointer}"));
        defs.pointer(path).unwrap_or_else(|| panic!("missing $ref target: {pointer}"))
    }

    /// Check nested schemas and reject keywords the fixture validator cannot enforce.
    fn check_node(root: &Value, node: &Value) {
        if node.is_boolean() {
            return;
        }
        let obj = node.as_object().unwrap_or_else(|| panic!("schema node must be object or bool: {node}"));
        for (key, value) in obj {
            match key.as_str() {
                "$defs" | "properties" => {
                    for sub in value.as_object().expect("schema map must be object").values() {
                        check_node(root, sub);
                    }
                }
                "$ref" => {
                    let _ = resolve_ref(root, value.as_str().expect("$ref must be string"));
                }
                "items" => check_node(root, value),
                "oneOf" => {
                    for sub in value.as_array().expect("oneOf must be array") {
                        check_node(root, sub);
                    }
                }
                "additionalProperties" => assert!(value.is_boolean(), "additionalProperties must be boolean"),
                "format" => assert_eq!(value.as_str(), Some("uuid"), "unsupported format: {value}"),
                "type" => assert!(matches!(value.as_str(), Some("object" | "string" | "array" | "integer" | "boolean")), "unsupported type: {value}"),
                "minimum" | "maximum" => assert!(as_i128(value).is_some(), "{key} must be integer"),
                "minItems" | "maxItems" | "maxProperties" => assert!(value.as_u64().is_some(), "{key} must be non-negative integer"),
                "uniqueItems" => assert!(value.is_boolean(), "uniqueItems must be boolean"),
                "required" => {
                    for item in value.as_array().expect("required must be array") {
                        assert!(item.is_string(), "required entries must be strings");
                    }
                }
                "enum" => assert!(!value.as_array().expect("enum must be array").is_empty()),
                "$schema" | "$id" | "title" | "const" => {}
                _ => panic!("unsupported schema keyword: {key}"),
            }
        }
    }

    /// Interpret signed, unsigned and integral floating-point JSON numbers for schema comparisons.
    fn as_i128(value: &Value) -> Option<i128> {
        let number = value.as_number()?;
        if let Some(n) = number.as_i64() {
            Some(i128::from(n))
        } else if let Some(n) = number.as_u64() {
            Some(i128::from(n))
        } else {
            let f = number.as_f64()?;
            (f.is_finite() && f.fract() == 0.0 && (-1e38..=1e38).contains(&f)).then_some(f as i128)
        }
    }

    /// Compare equivalent integer representations by value when checking enum or uniqueness constraints.
    fn json_equal(a: &Value, b: &Value) -> bool {
        if let (Some(x), Some(y)) = (as_i128(a), as_i128(b)) {
            return x == y;
        }
        a == b
    }

    fn is_rfc4122_uuid(text: &str) -> bool {
        text.len() == 36
            && text.as_bytes()[8] == b'-'
            && text.as_bytes()[13] == b'-'
            && text.as_bytes()[18] == b'-'
            && text.as_bytes()[23] == b'-'
            && Uuid::parse_str(text).is_ok()
    }

    /// Validate a serialized finding against the root schema, starting at the document path.
    pub fn validate(root: &Value, instance: &Value) -> Result<(), String> {
        validate_node(root, root, instance, "$")
    }

    /// Apply each supported constraint at the current path, following nested schemas and local references.
    fn validate_node(root: &Value, schema: &Value, instance: &Value, path: &str) -> Result<(), String> {
        if let Some(allowed) = schema.as_bool() {
            return if allowed { Ok(()) } else { Err(format!("{path}: forbidden by false schema")) };
        }
        let obj = schema.as_object().expect("schema node must be object");
        if let Some(reference) = obj.get("$ref").and_then(Value::as_str) {
            validate_node(root, resolve_ref(root, reference), instance, path)?;
        }
        if let Some(expected) = obj.get("type").and_then(Value::as_str) {
            let ok = match expected {
                "object" => instance.is_object(),
                "string" => instance.is_string(),
                "array" => instance.is_array(),
                "boolean" => instance.is_boolean(),
                "integer" => as_i128(instance).is_some(),
                other => panic!("unsupported type: {other}"),
            };
            if !ok {
                return Err(format!("{path}: expected {expected}, got {instance}"));
            }
        }
        if let Some(constant) = obj.get("const")
            && !json_equal(instance, constant)
        {
            return Err(format!("{path}: expected const {constant}, got {instance}"));
        }
        if let Some(variants) = obj.get("enum").and_then(Value::as_array)
            && !variants.iter().any(|variant| json_equal(instance, variant))
        {
            return Err(format!("{path}: value {instance} not in enum"));
        }
        if let Some(min) = obj.get("minimum").and_then(as_i128)
            && let Some(actual) = as_i128(instance)
            && actual < min
        {
            return Err(format!("{path}: {actual} < minimum {min}"));
        }
        if let Some(max) = obj.get("maximum").and_then(as_i128)
            && let Some(actual) = as_i128(instance)
            && actual > max
        {
            return Err(format!("{path}: {actual} > maximum {max}"));
        }
        if let Some(format) = obj.get("format").and_then(Value::as_str)
            && let Some(text) = instance.as_str()
        {
            match format {
                "uuid" if !is_rfc4122_uuid(text) => return Err(format!("{path}: invalid uuid format {text:?}")),
                "uuid" => {}
                other => panic!("unsupported format: {other}"),
            }
        }
        if let Some(map) = instance.as_object() {
            if let Some(required) = obj.get("required").and_then(Value::as_array) {
                for key in required {
                    let name = key.as_str().expect("required key must be string");
                    if !map.contains_key(name) {
                        return Err(format!("{path}: missing required key {name:?}"));
                    }
                }
            }
            if let Some(max_props) = obj.get("maxProperties").and_then(Value::as_u64)
                && map.len() as u64 > max_props
            {
                return Err(format!("{path}: object has {} properties, max is {max_props}", map.len()));
            }
            let props = obj.get("properties").and_then(Value::as_object);
            if let Some(props) = props {
                for (name, subschema) in props {
                    if let Some(value) = map.get(name) {
                        validate_node(root, subschema, value, &format!("{path}.{name}"))?;
                    }
                }
            }
            if obj.get("additionalProperties").and_then(Value::as_bool) == Some(false) {
                for key in map.keys() {
                    if props.is_none_or(|p| !p.contains_key(key)) {
                        return Err(format!("{path}: unexpected additional property {key:?}"));
                    }
                }
            }
        }
        if let Some(array) = instance.as_array() {
            if let Some(max_items) = obj.get("maxItems").and_then(Value::as_u64)
                && array.len() as u64 > max_items
            {
                return Err(format!("{path}: array length {} > maxItems {max_items}", array.len()));
            }
            if let Some(min_items) = obj.get("minItems").and_then(Value::as_u64)
                && (array.len() as u64) < min_items
            {
                return Err(format!("{path}: array length {} < minItems {min_items}", array.len()));
            }
            if obj.get("uniqueItems").and_then(Value::as_bool) == Some(true) {
                for (i, left) in array.iter().enumerate() {
                    for right in &array[i + 1..] {
                        if json_equal(left, right) {
                            return Err(format!("{path}: duplicate array item {left}"));
                        }
                    }
                }
            }
            if let Some(item_schema) = obj.get("items") {
                for (index, item) in array.iter().enumerate() {
                    validate_node(root, item_schema, item, &format!("{path}[{index}]"))?;
                }
            }
        }
        if let Some(branches) = obj.get("oneOf").and_then(Value::as_array) {
            let matches = branches.iter().filter(|branch| validate_node(root, branch, instance, path).is_ok()).count();
            if matches != 1 {
                return Err(format!("{path}: matched {matches} oneOf branches (expected 1)"));
            }
        }
        Ok(())
    }
}
