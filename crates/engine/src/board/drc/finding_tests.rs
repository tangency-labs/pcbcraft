//! Original command-built boards cover the checker output independently of message formatting.
use super::*;
use crate::{
    board::{
        setup::LayerPurpose,
        track::tests::{copper_layers, routed_fixture, view},
    },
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
    let expected = &response["design_check"];
    let mut result = None;
    for budget in [1, 7, 1024] {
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
    assert_eq!(finding.rule_id, RuleId::ViaNetResolution);
    assert!(finding.measured.is_none() && finding.required.is_none());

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
    assert_eq!(finding.rule_id, RuleId::LinearCopperSupport);
    assert_eq!(finding.items, [id]);
    assert_eq!(finding.rule_source, RuleSource::default());
    assert!(finding.measured.is_none() && finding.required.is_none());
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
        assert!(finding.measured.is_none(), "{finding:?}");
        assert_eq!(finding.bound_basis, Some(BoundBasis::ZoneRegion));
        assert_eq!(finding.required.unwrap(), Required { value: required, unit: Unit::Nanometres, comparator: Comparator::Min });
        assert_eq!(finding.rule_source.baseline, Some(crate::board::rules::Source::Request));
    }
    session.execute(UNFILL_ZONES, &json!({})).unwrap();
    let unfilled = report(&mut session, json!({}));
    let finding = unfilled.violations.iter().find(|finding| finding.kind == Kind::ZoneFillUnavailable).unwrap();
    assert_eq!((finding.rule_id, finding.measured, finding.required), (RuleId::ZoneFillCompletion, None, None));

    let disconnected = report(&mut zone_fixture(crate::board::zones::MAX_ISLAND_AREA_NM2), json!({}));
    let finding = disconnected.violations.iter().find(|finding| finding.kind == Kind::ZoneDisconnected).unwrap();
    assert_eq!(finding.rule_id, RuleId::ZonePadConnectivity);
    assert!(finding.items.len() > 1 && finding.measured.is_none());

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
    assert_eq!(finding.rule_id, RuleId::ZoneNetResolution);

    let mut overlapping = routed_fixture();
    let mut drawings = [super::tests::outline_square(&mut overlapping, -5, -5, 40), super::tests::outline_square(&mut overlapping, 25, -5, 20)];
    drawings.sort();
    let ambiguous = report(&mut overlapping, json!({}));
    let finding = ambiguous.violations.iter().find(|finding| finding.kind == Kind::AmbiguousOutline).unwrap();
    assert_eq!(finding.items, drawings.iter().map(Uuid::to_string).collect::<Vec<_>>());
    assert_eq!((finding.rule_id, finding.measured, finding.required), (RuleId::OutlineNesting, None, None));

    let mut sliver = routed_fixture();
    super::tests::outline(&mut sliver);
    let front = copper_layers(&sliver)[0];
    let clearance = view(&sliver).effective_rules().values.clearance_nm + crate::board::fill::CLEARANCE_RESERVE_NM;
    let width = 250_000_i64;
    let x1 = 4_000_000_i64;
    let x2 = x1 + width + 2 * clearance + 500;
    for x in [x1, x2] {
        apply(&mut sliver, crate::ADD_TRACKS, json!({"layer":front,"width_nm":width,"points":[{"x_nm":x,"y_nm":0},{"x_nm":x,"y_nm":10_000_000}]}));
    }
    let line = view(&sliver).ratsnest().unwrap().lines[0].clone();
    let pad = format!("{}:{}", line.from.footprint, line.from.pad.number.as_str());
    let target = view(&sliver).net_class_target_for_copper(&pad).unwrap().unwrap();
    let points = [[-5_000_000, -5_000_000], [25_000_000, -5_000_000], [25_000_000, 35_000_000], [-5_000_000, 35_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    apply(&mut sliver, ADD_ZONE, json!({"layer":front,"target":target,"points":points}));
    sliver.execute(crate::board::fill::REFILL_ZONES, &json!({})).unwrap();
    let fabrication = report(&mut sliver, json!({}));
    let finding = fabrication.violations.iter().find(|finding| finding.kind == Kind::ZoneFabrication).unwrap();
    assert_eq!((finding.rule_id, finding.measured, finding.required), (RuleId::ZoneFabricationExport, None, None));

    let mut silk = routed_fixture();
    super::tests::outline(&mut silk);
    let front_silk = view(&silk)
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(crate::board::setup::Side::Front))
        .unwrap()
        .id;
    let pad_center = view(&silk).footprints().next().unwrap().pads[0].center;
    apply(
        &mut silk,
        crate::ADD_DRAWING,
        json!({"layer":front_silk,"points":[pad_center,Point { x_nm: pad_center.x_nm + 500_000, y_nm: pad_center.y_nm }],"closed":false,"stroke_nm":100_000}),
    );
    let silk_clearance = report(&mut silk, json!({}));
    let finding = silk_clearance.violations.iter().find(|finding| finding.kind == Kind::SilkscreenClearance).unwrap();
    assert_eq!(finding.rule_id, RuleId::SilkscreenPadClearance);
    assert!(finding.measured.is_some() && finding.required.is_some());
    assert!(finding.rule_source.baseline.is_none());

    let mut silk_no_setup = routed_fixture();
    let mut reopened = silk_no_setup.project().unwrap().clone();
    Arc::make_mut(&mut reopened.board).setup = None;
    silk_no_setup.open_snapshot(Arc::new(reopened));
    let silk_unavailable = report(&mut silk_no_setup, json!({}));
    let finding = silk_unavailable.violations.iter().find(|finding| finding.kind == Kind::SilkscreenUnavailable).unwrap();
    assert_eq!((finding.rule_id, finding.measured, finding.required), (RuleId::SilkscreenClearanceSupport, None, None));

    let mut restricted = routed_fixture();
    super::tests::outline(&mut restricted);
    let front = copper_layers(&restricted)[0];
    apply(
        &mut restricted,
        crate::ADD_TRACKS,
        json!({"layer":front,"width_nm":250_000,"points":[{"x_nm":0,"y_nm":25_000_000},{"x_nm":2_000_000,"y_nm":25_000_000}]}),
    );
    let mut reopened = restricted.project().unwrap().clone();
    let placement = reopened.board.footprints[0].clone();
    let (ox, oy) = (placement.x_nm, placement.y_nm);
    let key = placement.key().unwrap();
    let definition = Arc::make_mut(Arc::make_mut(&mut reopened.board).definitions.get_mut(&key).unwrap());
    definition.rule_areas.push(crate::board::footprint_rule_area::RuleArea {
        id: "keepout-1".into(),
        name: Some("Track exclusion".into()),
        boundary: [
            Point { x_nm: -ox - 1_000_000, y_nm: 24_000_000 - oy },
            Point { x_nm: 3_000_000 - ox, y_nm: 24_000_000 - oy },
            Point { x_nm: 3_000_000 - ox, y_nm: 26_000_000 - oy },
            Point { x_nm: -ox - 1_000_000, y_nm: 26_000_000 - oy },
        ]
        .into(),
        holes: Vec::new(),
        layers: vec![crate::board::padstack::CopperSelector::Mounting],
        disallow: vec![crate::board::footprint_rule_area::Restriction::Tracks],
    });
    definition.format = crate::board::definition::CURRENT_FORMAT.into();
    restricted.open_snapshot(Arc::new(reopened));
    let rule_area = report(&mut restricted, json!({}));
    let finding = rule_area.violations.iter().find(|finding| finding.kind == Kind::RuleArea).unwrap();
    assert_eq!((finding.rule_id, finding.measured, finding.required), (RuleId::RuleAreaRestriction, None, None));

    vec![stricter, unfilled, disconnected, unavailable, ambiguous, fabrication, silk_clearance, silk_unavailable, rule_area]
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
    // Only the low-level checker accepts raw signed limits; preserve the bound it compared.
    assert_eq!(
        session.check_design(&json!({"max_via_drill_nm":-1})),
        Err(CommandError::InvalidParams("max_via_drill_nm must be integer nanometres from 0 to the board coordinate range".into()))
    );
    let raw = view(&session).check_design(Rules { max_via_drill_nm: -1, ..Rules::default() });
    let drill = raw.violations.iter().find(|finding| finding.rule_id == RuleId::MaxViaDrillNm).unwrap();
    assert_eq!(json!(drill)["required"], json!({"value":-1,"unit":"nm","comparator":"max"}));
    reports.push(raw);
    let board = view(&session).target.board;
    apply(
        &mut session,
        crate::board::rules::SET_RULES,
        json!({"board":board,"rules":Rules { min_track_width_nm:300_000, preferred_track_width_nm:350_000, ..Rules::default() }}),
    );
    reports.push(report(&mut session, json!({})));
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
    reports.push(unsupported_geometry_report());
    reports.extend(zone_and_outline_reports());
    reports
}

/// Fail-closed Draft 2020-12 subset evaluator for the checked-in `drc-finding-v1.schema.json`.
/// Any unrecognized keyword panics rather than silently passing.
mod draft2020_12 {
    use serde_json::Value;
    use uuid::Uuid;

    const KNOWN_KEYWORDS: &[&str] = &[
        "$schema",
        "$id",
        "title",
        "$defs",
        "$ref",
        "type",
        "const",
        "enum",
        "minimum",
        "maximum",
        "format",
        "required",
        "properties",
        "additionalProperties",
        "maxProperties",
        "items",
        "minItems",
        "maxItems",
        "uniqueItems",
        "oneOf",
    ];

    /// Verify schema meta-headers, keyword names, and `$ref` targets before validating instances.
    pub fn check_schema(root: &Value) {
        let obj = root.as_object().expect("schema root must be an object");
        assert_eq!(obj.get("$schema").and_then(Value::as_str), Some("https://json-schema.org/draft/2020-12/schema"));
        assert_eq!(obj.get("$id").and_then(Value::as_str), Some("https://pcbcraft.dev/schemas/drc-finding-v1.schema.json"));
        check_node(root, root);
    }

    fn resolve_ref<'a>(root: &'a Value, pointer: &str) -> &'a Value {
        let name = pointer.strip_prefix("#/$defs/").unwrap_or_else(|| panic!("unsupported $ref: {pointer}"));
        root.get("$defs").and_then(Value::as_object).and_then(|defs| defs.get(name)).unwrap_or_else(|| panic!("missing $ref target: {pointer}"))
    }

    /// Check nested schemas and reject keywords the fixture validator cannot enforce.
    fn check_node(root: &Value, node: &Value) {
        if node.is_boolean() {
            return;
        }
        let obj = node.as_object().unwrap_or_else(|| panic!("schema node must be object or bool: {node}"));
        for (key, value) in obj {
            assert!(KNOWN_KEYWORDS.contains(&key.as_str()), "unsupported schema keyword: {key}");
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
                "type" => assert!(matches!(value.as_str(), Some("object" | "string" | "array" | "integer")), "unsupported type: {value}"),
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
                other => panic!("unsupported schema keyword: {other}"),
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
            if let Some(min_items) = obj.get("minItems").and_then(Value::as_u64)
                && (array.len() as u64) < min_items
            {
                return Err(format!("{path}: array length {} < minItems {min_items}", array.len()));
            }
            if let Some(max_items) = obj.get("maxItems").and_then(Value::as_u64)
                && (array.len() as u64) > max_items
            {
                return Err(format!("{path}: array length {} > maxItems {max_items}", array.len()));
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

/// The fixture inventory names the current kinds, including diagnostics for incomplete checks.
#[test]
fn finding_fixtures_cover_the_current_kind_inventory() {
    let found: BTreeSet<_> = fixtures().into_iter().flat_map(|report| report.violations.into_iter().map(|finding| finding.kind)).collect();
    assert_eq!(
        found,
        BTreeSet::from([
            Kind::NetClassConflict,
            Kind::ViaNetUnresolved,
            Kind::UnsupportedNetClasses,
            Kind::UnsupportedGeometry,
            Kind::Short,
            Kind::Clearance,
            Kind::TrackWidth,
            Kind::ViaDiameter,
            Kind::ViaDrill,
            Kind::AnnularRing,
            Kind::Unconnected,
            Kind::NoOutline,
            Kind::OutsideBoard,
            Kind::EdgeClearance,
            Kind::CourtyardOverlap,
            Kind::ZoneNetUnavailable,
            Kind::ZoneDisconnected,
            Kind::ZoneFillUnavailable,
            Kind::ZoneFabrication,
            Kind::AmbiguousOutline,
            Kind::SilkscreenClearance,
            Kind::SilkscreenUnavailable,
            Kind::RuleArea,
        ])
    );
}

/// Validate actual serialized findings, including each emitted kind and distinct zone bounds.
/// A missing numeric operand or zone discriminator must fail even if the rest of the row is valid.
#[test]
fn serialized_command_findings_validate_against_draft_2020_12_schema() {
    let schema: Value = serde_json::from_str(include_str!("../../../../../docs/schemas/drc-finding-v1.schema.json")).unwrap();
    draft2020_12::check_schema(&schema);
    let mut covered = BTreeSet::new();
    let mut ordinary_gaps = BTreeSet::new();
    let mut zone_bounds = BTreeSet::new();
    for report in fixtures() {
        for finding in &report.violations {
            let row: Value = serde_json::from_str(&serde_json::to_string(finding).unwrap()).unwrap();
            if let Err(error) = draft2020_12::validate(&schema, &row) {
                panic!("{error}: {row}");
            }
            covered.insert(row["kind"].as_str().unwrap().to_owned());
            let reject = |mutated: Value, expected: &str| {
                let error = draft2020_12::validate(&schema, &mutated).expect_err("invalid mutation must be rejected");
                assert!(error.starts_with(expected), "unexpected failure {error:?} for {mutated}");
            };
            let no_kind_matches = "$: matched 0 oneOf branches";
            let mut extra = row.clone();
            extra["unexpected_field"] = json!(true);
            reject(extra, "$: unexpected additional property \"unexpected_field\"");
            if row.get("measured").is_some() {
                let mut missing = row.clone();
                missing.as_object_mut().unwrap().remove("measured");
                reject(missing, no_kind_matches);
                let mut marked = row.clone();
                marked["bound_basis"] = json!("zone_region");
                reject(marked, no_kind_matches);
                if matches!(finding.kind, Kind::Clearance | Kind::EdgeClearance) {
                    ordinary_gaps.insert(finding.kind);
                }
            } else if finding.bound_basis == Some(BoundBasis::ZoneRegion) {
                zone_bounds.insert(finding.kind);
                let mut missing = row.clone();
                missing.as_object_mut().unwrap().remove("bound_basis");
                reject(missing, no_kind_matches);
                let mut wrong_rule = row.clone();
                wrong_rule["rule_source"]["baseline"] = json!({"kind":"builtin"});
                reject(wrong_rule, no_kind_matches);
                let mut measured_bound = row.clone();
                measured_bound["measured"] = json!({"value":0,"unit":"nm"});
                reject(measured_bound, no_kind_matches);
            } else {
                let mut unexpected = row.clone();
                unexpected["required"] = json!({"value":0,"unit":"nm","comparator":"min"});
                reject(unexpected, no_kind_matches);
            }
            if let Some(required) = finding.required {
                let mut missing = row.clone();
                missing.as_object_mut().unwrap().remove("required");
                reject(missing, no_kind_matches);
                let mut wrong_unit = row.clone();
                wrong_unit["required"]["unit"] = json!("mm");
                reject(wrong_unit, "$.required.unit: expected const \"nm\"");
                let mut wrong_direction = row.clone();
                wrong_direction["required"]["comparator"] = json!(if required.comparator == Comparator::Min { "max" } else { "min" });
                reject(wrong_direction, no_kind_matches);
            }
            if row["rule_source"]["baseline"]["kind"] == "board" {
                let mut bad_uuid = row.clone();
                bad_uuid["rule_source"]["baseline"]["rule"] = json!("not-a-uuid");
                reject(bad_uuid, "$.rule_source.baseline: matched 0 oneOf branches");
            }
            if !finding.rule_source.class_policies.is_empty() {
                let mut duplicate = row.clone();
                let first = duplicate["rule_source"]["class_policies"][0].clone();
                duplicate["rule_source"]["class_policies"].as_array_mut().unwrap().push(first);
                reject(duplicate, "$.rule_source.class_policies: duplicate array item");
            }
        }
    }
    let declared: BTreeSet<_> = schema["properties"]["kind"]["enum"].as_array().unwrap().iter().map(|s| s.as_str().unwrap().to_owned()).collect();
    assert_eq!(covered, declared);
    let gaps = BTreeSet::from([Kind::Clearance, Kind::EdgeClearance]);
    assert_eq!(ordinary_gaps, gaps);
    assert_eq!(zone_bounds, gaps);
}

/// Circular arc tracks supported by DRC emit typed track-width and clearance metadata that
/// satisfies the published schema through both synchronous and incremental paths.
#[test]
fn finding_arc_track_emits_typed_width_and_clearance_metadata() {
    use crate::board::arc::{ArcTrack, Direction, SET_ARCS};

    let mut session = routed_fixture();
    super::tests::outline(&mut session);
    let board = view(&session).target.board;
    let layer = copper_layers(&session)[0];
    let arc = ArcTrack {
        id: Uuid::from_u128(0xa1c0),
        layer,
        width_nm: 120_000,
        center: Point { x_nm: 10_000_000, y_nm: 25_000_000 },
        start: Point { x_nm: 12_000_000, y_nm: 25_000_000 },
        end: Point { x_nm: 10_000_000, y_nm: 27_000_000 },
        direction: Direction::Counterclockwise,
    };
    let arc_id = arc.id.to_string();
    apply(
        &mut session,
        crate::ADD_TRACKS,
        json!({"layer":layer,"width_nm":200_000,"points":[{"x_nm":12_300_000,"y_nm":24_500_000},{"x_nm":12_300_000,"y_nm":25_500_000}]}),
    );
    apply(&mut session, SET_ARCS, json!({"board":board,"arcs":[arc]}));
    let track_id = view(&session).tracks()[0].id.to_string();
    let checked = report(&mut session, json!({"min_track_width_nm":200_000,"clearance_nm":200_000}));
    let width = checked
        .violations
        .iter()
        .find(|finding| finding.kind == Kind::TrackWidth && finding.items == [arc_id.as_str()])
        .unwrap_or_else(|| panic!("expected arc width finding: {checked:#?}"));
    assert_eq!(width.schema, FindingSchema::V1);
    assert_eq!(width.rule_id, RuleId::MinTrackWidthNm);
    assert_eq!(width.measured, Some(Measured { value: 120_000, unit: Unit::Nanometres }));
    assert_eq!(width.required, Some(Required { value: 200_000, unit: Unit::Nanometres, comparator: Comparator::Min }));
    assert_eq!(width.rule_source.baseline, Some(crate::board::rules::Source::Request));
    let clearance = checked
        .violations
        .iter()
        .find(|finding| finding.kind == Kind::Clearance && finding.items.contains(&arc_id) && finding.items.contains(&track_id))
        .unwrap_or_else(|| panic!("expected arc clearance finding: {checked:#?}"));
    assert_eq!(clearance.rule_id, RuleId::ClearanceNm);
    assert_eq!(clearance.measured, Some(Measured { value: 140_000, unit: Unit::Nanometres }));
    assert_eq!(clearance.required, Some(Required { value: 200_000, unit: Unit::Nanometres, comparator: Comparator::Min }));
    assert_eq!(clearance.rule_source.baseline, Some(crate::board::rules::Source::Request));
    let schema: Value = serde_json::from_str(include_str!("../../../../../docs/schemas/drc-finding-v1.schema.json")).unwrap();
    draft2020_12::validate(&schema, &json!(width)).unwrap();
    draft2020_12::validate(&schema, &json!(clearance)).unwrap();
}

/// Native copper addresses and their schematic terminal mappings still resolve after reopening
/// the same documents; the finding adds no new addressing scheme.
#[test]
fn finding_object_references_survive_native_reopen() {
    use crate::{board::Pad, persistence};

    let mut session = routed_fixture();
    let layer = copper_layers(&session)[0];
    apply(
        &mut session,
        crate::ADD_TRACKS,
        json!({"layer":layer,"width_nm":100_000,"points":[{"x_nm":0,"y_nm":25_000_000},{"x_nm":1_000_000,"y_nm":25_000_000}]}),
    );
    apply(&mut session, crate::ADD_VIA, json!({"at":{"x_nm":10_000_000,"y_nm":25_000_000},"via_diameter_nm":400_000,"via_drill_nm":300_000}));
    let params = json!({"min_track_width_nm":300_000,"min_via_diameter_nm":500_000});
    let checked = report(&mut session, params.clone());
    for (kind, id) in [(Kind::TrackWidth, view(&session).tracks()[0].id), (Kind::ViaDiameter, view(&session).vias()[0].id)] {
        let finding = checked.violations.iter().find(|finding| finding.kind == kind).unwrap();
        assert_eq!(finding.items, [id.to_string()]);
    }

    let saved = persistence::encode_documents(session.snapshot().unwrap()).unwrap();
    let mut reopened = Session::default();
    reopened.open_snapshot(persistence::decode_documents(&saved).unwrap());
    assert_eq!(report(&mut reopened, params), checked);

    let original = session.project().unwrap();
    let restored = reopened.project().unwrap();
    let board = original.board_target().unwrap().board;
    assert_eq!(restored.board_target().unwrap().board, board);
    let finding = checked.violations.iter().find(|finding| finding.kind == Kind::Unconnected).unwrap();
    assert_eq!(finding.items.len(), 2);
    for item in &finding.items {
        let (owner, number) = item.split_once(':').unwrap();
        let pad = Pad::parse(owner, number).unwrap().on_board(board);
        let terminal = original.terminal_for_pad(pad).unwrap();
        assert_eq!(restored.terminal_for_pad(pad), Some(terminal));
        assert_eq!(restored.pad_for_terminal(terminal), Some(pad));
    }
}

/// Minimum and maximum dimension comparisons keep inclusive limits and distinguish a one-nanometre shortfall.
#[test]
fn finding_dimension_boundaries_remain_inclusive() {
    let mut session = routed_fixture();
    let layer = copper_layers(&session)[0];
    apply(
        &mut session,
        crate::ADD_TRACKS,
        json!({"layer":layer,"width_nm":250_000,"points":[{"x_nm":0,"y_nm":25_000_000},{"x_nm":1_000_000,"y_nm":25_000_000}]}),
    );
    apply(&mut session, crate::ADD_VIA, json!({"at":{"x_nm":10_000_000,"y_nm":25_000_000},"via_diameter_nm":600_001,"via_drill_nm":300_000}));
    for (kind, property, value) in [
        (Kind::TrackWidth, net_classes::Property::MinTrackWidthNm, 250_000),
        (Kind::ViaDiameter, net_classes::Property::MinViaDiameterNm, 600_001),
        (Kind::ViaDiameter, net_classes::Property::MaxViaDiameterNm, 600_001),
        (Kind::ViaDrill, net_classes::Property::MinViaDrillNm, 300_000),
        (Kind::ViaDrill, net_classes::Property::MaxViaDrillNm, 300_000),
        (Kind::AnnularRing, net_classes::Property::MinAnnularRingNm, 150_000),
    ] {
        for delta in [-1, 0, 1] {
            let mut rules = json!(Rules::default());
            rules[property.as_str()] = json!(value + delta);
            let report = view(&session).check_design(serde_json::from_value(rules).unwrap());
            let failures: Vec<_> = report.violations.iter().filter(|finding| finding.kind == kind).collect();
            let expected = if property.is_maximum() { delta < 0 } else { delta > 0 };
            assert_eq!(failures.len(), usize::from(expected), "{property:?} {delta}: {report:#?}");
            if let Some(finding) = failures.first() {
                assert_eq!(finding.rule_id.property(), Some(property));
                assert_eq!(finding.measured.unwrap(), Measured { value, unit: Unit::Nanometres });
                assert_eq!(
                    finding.required.unwrap(),
                    Required {
                        value: value + delta,
                        unit: Unit::Nanometres,
                        comparator: if property.is_maximum() { Comparator::Max } else { Comparator::Min }
                    }
                );
            }
        }
    }
}

/// Current kind semantics agree with their typed metadata and snapshot-local source references.
#[test]
fn finding_metadata_preserves_operands_and_policy_provenance() {
    let reports = fixtures();
    let mut baselines = BTreeSet::new();
    for report in reports {
        for finding in &report.violations {
            let has_rule_property = match finding.kind {
                Kind::Clearance | Kind::TrackWidth | Kind::ViaDiameter | Kind::ViaDrill | Kind::AnnularRing | Kind::EdgeClearance => true,
                Kind::NetClassConflict
                | Kind::ViaNetUnresolved
                | Kind::UnsupportedNetClasses
                | Kind::UnsupportedGeometry
                | Kind::Short
                | Kind::Unconnected
                | Kind::NoOutline
                | Kind::OutsideBoard
                | Kind::CourtyardOverlap
                | Kind::ZoneNetUnavailable
                | Kind::ZoneDisconnected
                | Kind::ZoneFillUnavailable
                | Kind::ZoneFabrication
                | Kind::AmbiguousOutline
                | Kind::SilkscreenClearance
                | Kind::SilkscreenUnavailable
                | Kind::RuleArea => false,
            };
            let numeric = has_rule_property || finding.kind == Kind::SilkscreenClearance;
            // Fill clearance and board-edge region tests report the request bound without a distance.
            let fill_bound = finding.bound_basis == Some(BoundBasis::ZoneRegion);
            assert_eq!(finding.schema, FindingSchema::V1);
            assert_eq!(finding.measured.is_some(), numeric && !fill_bound);
            assert_eq!(finding.required.is_some(), numeric);
            assert_eq!(finding.rule_id.property().is_some(), has_rule_property);
            let mut policies: Vec<_> = finding.items.iter().filter_map(|item| report.class_rules.as_ref()?.objects.get(item).copied()).collect();
            policies.sort_unstable();
            policies.dedup();
            assert_eq!(finding.rule_source.class_policies, policies);
            if let Some(property) = finding.rule_id.property() {
                assert_eq!(finding.rule_source.baseline.as_ref(), report.sources.get(property.as_str()));
                baselines.insert(json!(finding.rule_source.baseline)["kind"].as_str().unwrap().to_owned());
                let values = finding.items.iter().map(|item| {
                    let rules = report.class_rules.as_ref().map_or(report.rules, |context| context.limits_for(item, report.rules));
                    property.value(&rules)
                });
                let required = if property.is_maximum() { values.min() } else { values.max() }.unwrap();
                if fill_bound {
                    assert_eq!(finding.required.unwrap().value, property.value(&report.rules));
                } else {
                    assert_eq!(finding.required.unwrap().value, required);
                    assert_eq!(finding.measured.unwrap().unit, Unit::Nanometres);
                }
            } else {
                assert!(finding.rule_source.baseline.is_none());
                if finding.kind == Kind::SilkscreenClearance {
                    assert_eq!(finding.measured.unwrap().unit, Unit::Nanometres);
                    assert_eq!(finding.required.unwrap().comparator, Comparator::Min);
                }
            }
        }
    }
    assert_eq!(baselines, BTreeSet::from(["builtin".into(), "board".into(), "request".into()]));
}

/// Fractional and penetrating contour gaps retain a conservative signed nanometre bound;
/// exact threshold equality still passes and one nanometre below it still fails.
#[test]
fn finding_contour_values_keep_subnanometre_and_penetration_semantics() {
    use crate::board::definition::PadShape;
    for (width, y, required, measured) in
        [(600_001, 430_000, 100_000, 99_999), (600_000, 200_000, 200_000, -130_000), (600_000, 429_999, 100_000, 99_999)]
    {
        let session = super::contour_tests::fixture(PadShape::Circle, width, width, Point { x_nm: 0, y_nm: y }, 60_000);
        let report = view(&session).check_design(Rules { clearance_nm: required, ..Rules::default() });
        let finding = report.violations.iter().find(|finding| finding.kind == Kind::Clearance).unwrap();
        assert_eq!(finding.measured.unwrap().value, measured);
        assert_eq!(finding.required.unwrap().value, required);
    }
    for y in [430_000, 430_001] {
        let session = super::contour_tests::fixture(PadShape::Circle, 600_000, 600_000, Point { x_nm: 0, y_nm: y }, 60_000);
        let report = view(&session).check_design(Rules { clearance_nm: 100_000, ..Rules::default() });
        assert!(!report.counts.contains_key(&Kind::Clearance));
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
        assert_eq!(width.measured.unwrap().value, 250_000);
        assert_eq!(width.required.unwrap().value, 400_000);
        assert_eq!(width.rule_source.class_policies.len(), 1);
        let policy = &report.class_rules.as_ref().unwrap().policies[width.rule_source.class_policies[0]];
        assert!(policy.resolution.contributions[&net_classes::Property::MinTrackWidthNm].iter().any(|contribution| contribution.value_nm == 400_000
            && matches!(contribution.source, net_classes::Source::Class { rule, revision:1 } if rule == id)));
        assert!(report.violations.iter().any(|finding| finding.kind == Kind::Clearance && finding.required.unwrap().value == clearance));
    }
}

/// Board-edge quantities use the same floor convention, retaining equality and a one-nanometre shortfall.
#[test]
fn finding_edge_values_use_the_computed_contour_gap() {
    use crate::board::definition::PadShape;
    for (width, edge, expected) in [(600_000, -430_000, None), (600_000, -429_999, Some(129_999)), (600_001, -430_000, Some(129_999))] {
        let mut session = super::contour_tests::fixture(PadShape::Circle, width, width, Point { x_nm: 0, y_nm: 10_000_000 }, 60_000);
        let layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        apply(
            &mut session,
            crate::ADD_DRAWING,
            json!({"layer":layer,"closed":true,"points":[
            Point {x_nm:-5_000_000,y_nm:edge}, Point {x_nm:5_000_000,y_nm:edge},
            Point {x_nm:5_000_000,y_nm:5_000_000}, Point {x_nm:-5_000_000,y_nm:5_000_000}]}),
        );
        let report = view(&session).check_design(Rules { edge_clearance_nm: 130_000, ..Rules::default() });
        let finding = report.violations.iter().find(|finding| finding.kind == Kind::EdgeClearance);
        assert_eq!(finding.map(|finding| finding.measured.unwrap().value), expected, "{report:?}");
        if let Some(finding) = finding {
            assert_eq!(finding.required.unwrap(), Required { value: 130_000, unit: Unit::Nanometres, comparator: Comparator::Min });
        }
    }
}

/// Typed integer serialization does not round values above the floating-point exact-integer range.
#[test]
fn finding_quantities_serialize_signed_integers_exactly() {
    for value in [i64::MIN, i64::MAX - 1, i64::MAX, (1_i64 << 53) + 1] {
        let encoded = json!(Measured { value, unit: Unit::Nanometres });
        assert_eq!(encoded["value"].as_i64(), Some(value));
    }
}

/// The current report lists typed findings in canonical order and reports exact kind counts.
#[test]
fn finding_report_orders_typed_rows_and_counts_every_kind() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let board = view(&session).target.board;
    apply(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"board":board,"copper_layers":2}));
    let layer = copper_layers(&session)[0];
    let mut ids = Vec::new();
    for x in [3_000_000, -4_000_000] {
        apply(
            &mut session,
            crate::ADD_TRACKS,
            json!({"layer":layer,"width_nm":250_000,"points":[{"x_nm":x,"y_nm":12_000_000},{"x_nm":x+1_000_000,"y_nm":12_000_000}]}),
        );
        let track = view(&session).tracks().iter().find(|track| track.start.x_nm.min(track.end.x_nm) == x).unwrap();
        ids.push(track.id.to_string());
    }
    let encoded = session.check_design(&json!({"min_track_width_nm":300_000})).unwrap();
    let width = |x, id: &str| {
        json!({
            "schema":"finding/1","kind":"track_width","message":"Track is 0.250 mm wide, below the 0.300 mm minimum",
            "at":{"x_nm":x,"y_nm":12_000_000},"items":[id],"rule_id":"min_track_width_nm",
            "rule_source":{"baseline":{"kind":"request"}},"measured":{"value":250_000,"unit":"nm"},
            "required":{"value":300_000,"unit":"nm","comparator":"min"}
        })
    };
    assert_eq!(encoded["counts"], json!({"track_width":2,"no_outline":1}));
    assert_eq!(encoded["total"], 3);
    assert_eq!(
        encoded["violations"],
        json!([
            width(-3_500_000_i64, &ids[1]),
            width(3_500_000_i64, &ids[0]),
            {"schema":"finding/1","kind":"no_outline","message":"The board has no closed Board Outline",
             "at":{"x_nm":0,"y_nm":0},"items":[],"rule_id":"closed_outline","rule_source":{}}
        ])
    );
}
