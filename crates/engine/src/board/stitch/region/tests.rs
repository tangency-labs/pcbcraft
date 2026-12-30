use super::*;
use crate::board::{
    drc::{CheckJob, Kind, Report, Rules},
    fill::{Island, worker},
    setup::LayerPurpose,
    stitch::verify::incomplete_verification_error,
    track::tests::{copper_layers, routed_fixture, view},
    zones::{ADD_ZONE, Options},
};
use pcbcraft_geometry::planar::DisplayMesh;
use std::{
    sync::atomic::Ordering,
    task::{Context, Poll, Waker},
};

/// A rectangle from (`x0`, `y0`) to (`x1`, `y1`) in millimeters.
fn rectangle(x0: i64, y0: i64, x1: i64, y1: i64) -> Vec<Point> {
    [[x0, y0], [x1, y0], [x1, y1], [x0, y1]].map(|[x, y]| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 }).to_vec()
}

/// The routed fixture inside a Board Outline, with two zones of one pad net: the front zone
/// covers the left of the board and the back zone the right, so they overlap from 8 to 14 mm.
fn two_zone_fixture() -> (Session, [Uuid; 2], Uuid) {
    let mut s = routed_fixture();
    crate::board::drc::tests::outline(&mut s);
    let pad = {
        let line = view(&s).ratsnest().unwrap().lines[0].clone();
        format!("{}:{}", line.from.footprint, line.from.pad.number.as_str())
    };
    let target = view(&s).net_class_target_for_copper(&pad).unwrap().unwrap();
    let layers = copper_layers(&s);
    let options = Options::default();
    s.apply(
        ADD_ZONE,
        &json!({"layer":layers[0],"target":target,"points":rectangle(-4, -4, 14, 34),"options":options,"expected_revision":s.revision()}),
    )
    .unwrap();
    let front = view(&s).zones()[0].id;
    let net = view(&s).zones()[0].net;
    s.apply(ADD_ZONE, &json!({"layer":layers[1],"net":net,"points":rectangle(8, -4, 24, 34),"options":options,"expected_revision":s.revision()}))
        .unwrap();
    let back = view(&s).zones().iter().find(|zone| zone.id != front).unwrap().id;
    (s, [front, back], net)
}

/// A 4-layer board with two resistors on net A (front and back overlapping zones) and two
/// resistors on net B so inner-layer obstacles or narrow foreign pours can be placed cleanly.
fn four_layer_fixture() -> (Session, [Uuid; 2], Vec<Uuid>, Value) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":4,"expected_revision":s.revision()})).unwrap();
    for (x, y) in [(0, 0), (10_000_000, 0), (4_000_000, 6_000_000), (16_000_000, 6_000_000)] {
        s.apply("schematic.place_symbol", &json!({"definition":"resistor","x_nm":x,"y_nm":y,"expected_revision":s.revision()})).unwrap();
        let symbol = s.project().unwrap().symbols().last().unwrap().id();
        s.apply(
            crate::PLACE_FOOTPRINT,
            &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":x,"y_nm":y,"expected_revision":s.revision()}),
        )
        .unwrap();
    }
    let symbols: Vec<_> = s.project().unwrap().symbols().iter().map(|sym| sym.id()).collect();
    s.apply(
        "schematic.connect_pins",
        &json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[1],"terminal":"1"},"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(
        "schematic.connect_pins",
        &json!({"from":{"symbol":symbols[2],"terminal":"1"},"to":{"symbol":symbols[3],"terminal":"1"},"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(crate::INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();
    let layers = view(&s).layers();
    let outline = layers.iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let copper: Vec<_> = view(&s).setup().unwrap().copper_stack().map(|layer| layer.layer).collect();
    assert_eq!(copper.len(), 4);
    s.apply(crate::ADD_DRAWING, &json!({"layer":outline,"points":rectangle(-5, -5, 25, 35),"closed":true,"expected_revision":s.revision()})).unwrap();
    let fps: Vec<_> = view(&s).footprints().map(|fp| fp.id.clone()).collect();
    let gnd_target = view(&s).net_class_target_for_copper(&format!("{}:1", fps[0])).unwrap().unwrap();
    let vcc_target = view(&s).net_class_target_for_copper(&format!("{}:1", fps[2])).unwrap().unwrap();
    s.apply(
        ADD_ZONE,
        &json!({"layer":copper[0],"target":gnd_target,"points":rectangle(-4, -4, 14, 34),"options":Options::default(),"expected_revision":s.revision()}),
    )
    .unwrap();
    let front = view(&s).zones()[0].id;
    let net = view(&s).zones()[0].net;
    s.apply(
        ADD_ZONE,
        &json!({"layer":copper[3],"net":net,"points":rectangle(8, -4, 24, 34),"options":Options::default(),"expected_revision":s.revision()}),
    )
    .unwrap();
    let back = view(&s).zones().iter().find(|zone| zone.id != front).unwrap().id;
    (s, [front, back], copper, json!(vcc_target))
}

/// Run the stitching command at the current revision on the fixture board.
fn stitch(s: &mut Session, zones: [Uuid; 2], extra: Value) -> Result<Value, CommandError> {
    let mut params = json!({"board":view(s).target.board,"expected_revision":s.revision(),"zones":zones,"pitch_nm":2_000_000,"group":Uuid::from_u128(0x0057_17c4)});
    for (key, value) in extra.as_object().unwrap() {
        params[key] = value.clone();
    }
    s.execute(STITCH_ZONES, &params)
}

/// Findings of one rule kind that name any of the given copper items.
fn findings(report: &crate::board::drc::Report, kind: Kind, items: &BTreeSet<String>) -> usize {
    report.violations.iter().filter(|v| v.kind == kind && v.items.iter().any(|item| items.contains(item))).count()
}

/// The done test: two overlapping zones of one net get vias only inside their overlap, the
/// board's clearance check stays clean for every placed via, and the count is reported.
#[test]
fn vias_land_only_in_the_overlap_and_keep_the_design_check_clean() {
    let (mut s, zones, net) = two_zone_fixture();
    let before = view(&s).check_design(view(&s).effective_rules().values);
    let revision = s.revision();
    let result = stitch(&mut s, zones, json!({})).unwrap();
    let report = &result["stitching"];
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(result["revision"], s.revision());

    let group = Uuid::from_u128(0x0057_17c4);
    let placed: Vec<_> = view(&s).vias().iter().filter(|via| via.stitch_group == Some(group)).cloned().collect();
    assert!(placed.len() >= 10, "{report:#}");
    assert_eq!(report["placed"], placed.len());
    assert_eq!(report["vias"].as_array().unwrap().len(), placed.len());
    assert_eq!(report["sites"].as_u64().unwrap() as usize, placed.len() + report["skipped"].as_array().unwrap().len());
    let radius = placed[0].diameter_nm / 2;
    let project = s.project().unwrap();
    for via in &placed {
        assert_eq!(via.net_assignment.map(|address| address.net), Some(net));
        assert_eq!((via.diameter_nm, via.drill_nm), (600_000, 300_000));
        assert!(via.at.x_nm - radius >= 8_000_000 && via.at.x_nm + radius <= 14_000_000, "{:?} is outside the overlap", via.at);
        assert!(via.at.y_nm - radius >= -4_000_000 && via.at.y_nm + radius <= 34_000_000, "{:?} is outside the overlap", via.at);
        assert_eq!(project.via_net_state(via.net_assignment.unwrap()), "active");
    }

    let v = view(&s);
    let after = v.check_design(v.effective_rules().values);
    let ids: BTreeSet<String> = placed.iter().map(|via| via.id.to_string()).collect();
    for kind in [Kind::Clearance, Kind::Short, Kind::EdgeClearance, Kind::OutsideBoard, Kind::ViaNetUnresolved] {
        assert_eq!(findings(&after, kind, &ids), 0, "{kind:?}: {after:#?}");
        assert_eq!(after.counts.get(&kind), before.counts.get(&kind), "{kind:?}");
    }
    assert_eq!(after.total, after.violations.len());

    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(view(&s).vias().iter().all(|via| via.stitch_group.is_none()));
}

/// Same-net stitched vias closer than `via_diameter_nm + clearance_nm` are exempt from
/// copper-clearance violations against each other and are placed cleanly.
#[test]
fn tight_same_net_pitch_places_vias_without_clearance_skips() {
    let (mut s, zones, _) = two_zone_fixture();
    let clearance = view(&s).effective_rules().values.clearance_nm;
    assert_eq!(clearance, 200_000);
    // 600_000 < 700_000 < 600_000 + 200_000: gap between adjacent stitched vias is 100_000 < clearance.
    let result = stitch(&mut s, zones, json!({"via_diameter_nm":600_000,"via_drill_nm":300_000,"pitch_nm":700_000})).unwrap();
    let report = &result["stitching"];
    let placed = report["placed"].as_u64().unwrap();
    assert!(placed >= 50, "{report:#}");
    let skipped = report["skipped"].as_array().unwrap();
    assert!(skipped.iter().all(|entry| entry["rule"] != "clearance"), "{report:#}");
    let v = view(&s);
    let after = v.check_design(v.effective_rules().values);
    let ids: BTreeSet<String> = v.vias().iter().filter(|via| via.stitch_group.is_some()).map(|via| via.id.to_string()).collect();
    assert_eq!(ids.len() as u64, placed);
    assert_eq!(findings(&after, Kind::Clearance, &ids), 0, "{after:#?}");
    assert_eq!(findings(&after, Kind::Short, &ids), 0, "{after:#?}");
}

/// Sites inside both zones' filled copper that hit an inner-layer foreign obstacle are skipped
/// with their rule, while clean sites still pass.
#[test]
fn blocked_sites_are_skipped_with_their_rule() {
    let (mut s, zones, copper, vcc_target) = four_layer_fixture();
    // Place a VCC via outside the [8..14] mm overlap and run an In1.Cu track across the overlap.
    s.apply(
        crate::ADD_VIA,
        &json!({"at":{"x_nm":20_000_000,"y_nm":10_300_000},"target":vcc_target,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(
        crate::ADD_TRACKS,
        &json!({
            "layer": copper[1],
            "width_nm": 250_000,
            "points": [{"x_nm":20_000_000,"y_nm":10_300_000},{"x_nm":9_000_000,"y_nm":10_300_000}],
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    let result = stitch(&mut s, zones, json!({})).unwrap();
    let skipped = result["stitching"]["skipped"].as_array().unwrap();
    assert!(!skipped.is_empty(), "{result:#}");
    assert!(skipped.iter().all(|entry| entry["rule"].is_string()));
    let v = view(&s);
    let after = v.check_design(v.effective_rules().values);
    let ids: BTreeSet<String> = v.vias().iter().filter(|via| via.stitch_group.is_some()).map(|via| via.id.to_string()).collect();
    assert!(!ids.is_empty());
    assert!(after.violations.iter().all(|violation| !violation.items.iter().any(|item| ids.contains(item))), "{after:#?}");
}

/// A higher-priority foreign-net zone covering part of the authored overlap removes the
/// second zone's filled copper there, so no stitched via is placed inside the foreign zone.
#[test]
fn higher_priority_foreign_zone_excludes_sites_without_carving_it() {
    let (mut s, zones, _) = two_zone_fixture();
    let layers = copper_layers(&s);
    let other = label_target(&mut s, "OTHER");
    let high = Options { priority: 10, ..Default::default() };
    s.apply(ADD_ZONE, &json!({"layer":layers[1],"target":other,"points":rectangle(8, -4, 11, 34),"options":high,"expected_revision":s.revision()}))
        .unwrap();
    let result = stitch(&mut s, zones, json!({"pitch_nm":1_000_000})).unwrap();
    let report = &result["stitching"];
    let placed = report["placed"].as_u64().unwrap();
    assert!(placed > 0, "{report:#}");
    let clearance = view(&s).effective_rules().values.clearance_nm;
    let radius = 300_000;
    let min_x = 11_000_000 + clearance + radius;
    for via in view(&s).vias().iter().filter(|via| via.stitch_group.is_some()) {
        assert!(via.at.x_nm >= min_x, "via {:?} landed inside the higher-priority foreign zone region (min_x={min_x})", via.at);
    }
    let v = view(&s);
    let after = v.check_design(v.effective_rules().values);
    let ids: BTreeSet<String> = v.vias().iter().filter(|via| via.stitch_group.is_some()).map(|via| via.id.to_string()).collect();
    assert_eq!(findings(&after, Kind::Clearance, &ids), 0, "{after:#?}");
    assert_eq!(findings(&after, Kind::Short, &ids), 0, "{after:#?}");
}

/// When a zone's island is dropped by `remove_unconnected_islands`, that area has no filled
/// copper and receives no stitching vias.
#[test]
fn dropped_islands_do_not_receive_stitching_vias() {
    let (mut s, zones, _) = two_zone_fixture();
    let opts = Options { remove_unconnected_islands: true, ..Default::default() };
    // The back zone touches no pad or via yet, so its entire fill is dropped.
    s.apply(crate::board::zones::SET_ZONE, &json!({"zone":zones[1],"options":opts,"expected_revision":s.revision()})).unwrap();
    let revision = s.revision();
    let result = stitch(&mut s, zones, json!({})).unwrap();
    assert_eq!(result["stitching"]["sites"], 0, "{result:#}");
    assert_eq!(result["stitching"]["placed"], 0, "{result:#}");
    assert_eq!(s.revision(), revision);
}

/// A board without a closed outline cannot be verified and refuses stitching as unavailable.
#[test]
fn missing_outline_refuses_stitching_as_unavailable() {
    let (mut s, zones, _) = two_zone_fixture();
    let outline_ids: Vec<_> = view(&s)
        .drawings()
        .iter()
        .filter(|drawing| view(&s).layers().iter().any(|layer| layer.id == drawing.layer && layer.purpose == LayerPurpose::Outline))
        .map(|drawing| drawing.id)
        .collect();
    assert!(!outline_ids.is_empty());
    for id in outline_ids {
        s.apply("pcb.delete_drawing", &json!({"drawing":id,"expected_revision":s.revision()})).unwrap();
    }
    let revision = s.revision();
    let error = stitch(&mut s, zones, json!({})).unwrap_err();
    assert!(matches!(error, CommandError::Unavailable(_)), "{error:?}");
    assert_eq!(s.revision(), revision);
}

/// If candidate vias would sever a narrow inner-layer foreign zone and introduce a non-via
/// `Unconnected` regression, those vias are isolated and skipped while safe vias stay placed.
#[test]
fn inner_layer_foreign_zone_disconnect_is_prevented() {
    let (mut s, zones, copper, vcc_target) = four_layer_fixture();
    // Connect the two VCC pads at (4, 6) mm and (16, 6) mm with through-vias to a narrow
    // 0.9 mm-tall In1.Cu VCC zone strip centered on the y = 6.3 mm stitch row ([5.85..6.75] mm).
    let fps: Vec<_> = view(&s).footprints().map(|fp| fp.id.clone()).collect();
    let lands = crate::board::track::lands_from_footprints(view(&s).footprints());
    for fp_id in [&fps[2], &fps[3]] {
        let land = lands.iter().find(|l| l.key.0 == *fp_id && l.key.1 == "1").unwrap();
        s.apply(
            crate::ADD_VIA,
            &json!({"at":land.center,"target":vcc_target,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()}),
        )
        .unwrap();
    }
    let vcc_strip = vec![
        Point { x_nm: 2_000_000, y_nm: 5_850_000 },
        Point { x_nm: 18_000_000, y_nm: 5_850_000 },
        Point { x_nm: 18_000_000, y_nm: 6_750_000 },
        Point { x_nm: 2_000_000, y_nm: 6_750_000 },
    ];
    let solid = Options { connection: crate::board::zones::Connection::Solid, ..Default::default() };
    s.apply(ADD_ZONE, &json!({"layer":copper[1],"target":vcc_target,"points":vcc_strip,"options":solid,"expected_revision":s.revision()})).unwrap();
    let baseline = view(&s).check_design(view(&s).effective_rules().values);
    let baseline_unconnected = baseline.counts.get(&Kind::Unconnected).copied().unwrap_or(0);
    let has_vcc = |item: &String| item.starts_with(&fps[2]) || item.starts_with(&fps[3]);
    assert!(!baseline.violations.iter().any(|v| v.kind == Kind::Unconnected && v.items.iter().any(has_vcc)), "{baseline:#?}");

    // Grid origin y0 = -4.0 + 0.3 = -3.7 mm; with pitch 2.0 mm a row lands at y = 6.3 mm, whose
    // 0.5 mm clearance cutout ([5.8..6.8] mm) completely severs the [5.85..6.75] mm VCC strip.
    let result = stitch(&mut s, zones, json!({"pitch_nm":2_000_000})).unwrap();
    let report = &result["stitching"];
    assert!(report["placed"].as_u64().unwrap() > 0, "{report:#}");
    let skipped = report["skipped"].as_array().unwrap();
    assert!(skipped.iter().any(|entry| entry["rule"] == "unconnected"), "expected unconnected regression skip: {report:#}");

    let after = view(&s).check_design(view(&s).effective_rules().values);
    let after_unconnected = after.counts.get(&Kind::Unconnected).copied().unwrap_or(0);
    assert!(after_unconnected <= baseline_unconnected, "stitching introduced Unconnected regression: {after:#?}");
}

/// A dry run reports the same sites without changing the revision or the board.
#[test]
fn dry_run_reports_without_editing() {
    let (mut s, zones, _) = two_zone_fixture();
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let can_undo = s.inspect()["can_undo"].clone();
    let preview = stitch(&mut s, zones, json!({"dry_run": true})).unwrap();
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(s.inspect()["can_undo"], can_undo);
    assert_eq!(preview["stitching"]["dry_run"], true);
    let applied = stitch(&mut s, zones, json!({})).unwrap();
    assert_eq!(preview["stitching"]["placed"], applied["stitching"]["placed"]);
    let vias = applied["stitching"]["vias"].as_array().unwrap();
    assert!(!vias.is_empty());
    let positions: Vec<_> = vias.iter().map(|via| json!({"at": via["at"]})).collect();
    assert_eq!(preview["stitching"]["vias"], json!(positions));
    let board = view(&s);
    for via in vias {
        let id = Uuid::parse_str(via["id"].as_str().unwrap()).unwrap();
        let committed = board.vias().iter().find(|v| v.id == id).unwrap();
        assert_eq!(via["at"], json!(committed.at));
    }
}

/// Prepared zone stitching reports `dry_run()` according to the request flag without publishing previews.
#[test]
fn prepared_stitch_dry_run_flag_matches_request() {
    let (mut s, zones, _) = two_zone_fixture();
    let board_id = view(&s).target.board;
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let can_undo = s.inspect()["can_undo"].clone();
    for dry_run in [Some(true), Some(false), None] {
        let mut params = json!({
            "board": board_id,
            "expected_revision": revision,
            "zones": zones,
            "pitch_nm": 2_000_000,
            "group": Uuid::from_u128(12),
        });
        if let Some(flag) = dry_run {
            params["dry_run"] = json!(flag);
        }
        let mut job = s.synchronous_stitch_job(&params).unwrap();
        while !job.step(128) {}
        let prepared = job.take_result().unwrap().unwrap();
        let expected_dry_run = dry_run == Some(true);
        assert_eq!(prepared.dry_run(), expected_dry_run, "dry_run={dry_run:?}");
        assert_eq!(prepared.is_effectful(), !expected_dry_run, "dry_run={dry_run:?}");
        if expected_dry_run {
            let (after_rev, report) = s.commit_copper_edit_with_report(prepared).unwrap();
            assert_eq!(after_rev, revision);
            assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
            assert_eq!(s.inspect()["can_undo"], can_undo);
            assert_eq!(report.unwrap()["stitching"]["dry_run"], true);
        }
    }
}

/// Pad a board with a routed fixture baseline to within 32..36 bytes of `MAX_DOCUMENT_BYTES`
/// while keeping the embedded accepted baseline under its separate 16 MiB cap.
fn pad_stitch_board_near_document_limit(session: &mut Session) {
    let mut project = session.project().unwrap().clone();
    crate::board::track::capacity_tests::add_unrouted_board_padding(&mut project, 36);
    let path = project.board_document_path().unwrap();
    let bytes = crate::persistence::encode_documents(Arc::new(project.clone())).unwrap()[&path].len();
    let baseline = Arc::make_mut(Arc::make_mut(&mut project.board).baseline.as_mut().unwrap());
    let nets: Vec<_> = baseline.nets.iter_mut().filter(|net| net.terminals.len() >= 2).take(2).collect();
    let mut nets: [&mut crate::board::update::NetState; 2] = nets.try_into().unwrap();
    let suffix = "🟦".repeat(185);
    let mut remaining = crate::persistence::MAX_DOCUMENT_BYTES - bytes - 32;
    for i in 0.. {
        let net = &mut nets[i % 2];
        let name = format!("budget-{i:05}-{suffix}");
        let framing = if net.names.is_empty() { 2 } else { 3 };
        if remaining < name.len() + framing {
            if remaining >= 4 {
                let len = remaining - framing - 1;
                net.names.push(format!("z{}{}", "🟦".repeat(len / 4), "x".repeat(len % 4)));
            }
            break;
        }
        remaining -= name.len() + framing;
        net.names.push(name);
    }
    let saved = crate::persistence::encode_documents(Arc::new(project)).unwrap();
    let len = saved[&path].len();
    assert!((32..36).contains(&(crate::persistence::MAX_DOCUMENT_BYTES - len)));
    session.open_snapshot(crate::persistence::decode_documents(&saved).unwrap());
}

/// Stitch preview (`dry_run: true`) and Apply (`dry_run: false`) run the same native document
/// size check at the same revision, refusing placements that exceed the save limit while leaving
/// the board, revision, and undo state untouched.
#[test]
fn dry_run_and_apply_share_document_size_limit() {
    let mut s = routed_fixture();
    let outline_layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    // Enclose both the overlapping zones and the far-away unrouted padding footprints so baseline
    // DRC stays clean and the document-size guard is what refuses the candidate.
    s.apply(
        crate::ADD_DRAWING,
        &json!({"layer":outline_layer,"points":rectangle(-750, -650, 50, 50),"closed":true,"expected_revision":s.revision()}),
    )
    .unwrap();
    let pad = {
        let line = view(&s).ratsnest().unwrap().lines[0].clone();
        format!("{}:{}", line.from.footprint, line.from.pad.number.as_str())
    };
    let target = view(&s).net_class_target_for_copper(&pad).unwrap().unwrap();
    let layers = copper_layers(&s);
    let options = Options::default();
    s.apply(
        ADD_ZONE,
        &json!({"layer":layers[0],"target":target,"points":rectangle(-4, -4, 14, 34),"options":options,"expected_revision":s.revision()}),
    )
    .unwrap();
    let front = view(&s).zones()[0].id;
    let net = view(&s).zones()[0].net;
    s.apply(ADD_ZONE, &json!({"layer":layers[1],"net":net,"points":rectangle(8, -4, 24, 34),"options":options,"expected_revision":s.revision()}))
        .unwrap();
    let back = view(&s).zones().iter().find(|zone| zone.id != front).unwrap().id;
    let zones = [front, back];

    pad_stitch_board_near_document_limit(&mut s);

    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let can_undo = s.inspect()["can_undo"].clone();
    for dry_run in [true, false] {
        let err = stitch(&mut s, zones, json!({"pitch_nm": 4_000_000, "dry_run": dry_run})).unwrap_err();
        assert!(matches!(&err, CommandError::InvalidParams(msg) if crate::limits::reports_document_overflow(msg)), "dry_run={dry_run}: {err:?}");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()), "dry_run={dry_run} mutated board");
        assert_eq!(s.revision(), revision, "dry_run={dry_run} changed revision");
        assert_eq!(s.inspect()["can_undo"], can_undo, "dry_run={dry_run} changed undo state");
    }
}

/// The derived target of a new global net label, placed in the schematic away from the circuit.
fn label_target(s: &mut Session, name: &str) -> Value {
    s.apply(crate::net_labels::ADD, &json!({"name":name,"style":"global","x_nm":-50_000_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let registry = s.project().unwrap().inspect_net_registry().unwrap();
    let row = registry["nets"].as_array().unwrap().iter().find(|row| row["name"] == name).unwrap().clone();
    json!({"kind":"derived","anchor":row["anchor"]})
}

/// Add a zone of the given net target and return its ID.
fn add_zone(s: &mut Session, layer: Uuid, target: &Value, points: Vec<Point>) -> Uuid {
    let before: BTreeSet<Uuid> = view(s).zones().iter().map(|zone| zone.id).collect();
    s.apply(ADD_ZONE, &json!({"layer":layer,"target":target,"points":points,"options":Options::default(),"expected_revision":s.revision()})).unwrap();
    view(s).zones().iter().map(|zone| zone.id).find(|id| !before.contains(id)).unwrap()
}

/// Requests that cannot stitch are refused with the exact error kind and reason, without editing.
#[test]
fn unsuitable_requests_are_refused() {
    let (mut s, zones, _) = two_zone_fixture();
    let refused = |s: &mut Session, zones: [Uuid; 2], extra: Value, code: &str, reason: &str| {
        let revision = s.revision();
        let snapshot = s.snapshot().unwrap();
        let error = stitch(s, zones, extra).unwrap_err();
        assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
        let message = match &error {
            CommandError::InvalidParams(message) | CommandError::NotFound(message) => message.clone(),
            other => panic!("{reason}: unexpected {other:?}"),
        };
        assert_eq!(error.code().as_str(), code, "{reason}: {message}");
        assert!(message.contains(reason), "{reason}: {message}");
        assert_eq!(s.revision(), revision, "{reason}");
    };
    for (extra, code, reason) in [
        (json!({"zones":[zones[0], zones[0]]}), "invalid_params", "at least two distinct zones"),
        (json!({"zones":[zones[0]]}), "invalid_params", "at least two distinct zones"),
        (json!({"zones":[zones[0], Uuid::from_u128(77)]}), "not_found", "unknown zone"),
        (json!({"pitch_nm": 500_000}), "invalid_params", "pitch_nm must exceed the via diameter"),
        (json!({"group": Uuid::nil()}), "invalid_params", "must be a non-nil UUID"),
        (json!({"via_diameter_nm":600_000,"via_drill_nm":600_000}), "invalid_params", "smaller than its diameter"),
        (json!({"via_diameter_nm":600_000,"via_drill_nm":700_000}), "invalid_params", "smaller than its diameter"),
    ] {
        refused(&mut s, zones, extra, code, reason);
    }

    // A zone of another net on the other layer.
    let layers = copper_layers(&s);
    let other = label_target(&mut s, "OTHER");
    let back_other = add_zone(&mut s, layers[1], &other, rectangle(8, -4, 24, 34));
    refused(&mut s, [zones[0], back_other], json!({}), "invalid_params", "must share one net");

    // Two zones of a net whose label is deleted, so the net is retired.
    let front_other = add_zone(&mut s, layers[0], &other, rectangle(8, -4, 14, 34));
    let label = s.project().unwrap().net_labels().iter().find(|label| label.name == "OTHER").unwrap().id;
    s.apply(crate::net_labels::DELETE, &json!({"id":format!("net-label-{label}"),"expected_revision":s.revision()})).unwrap();
    let net = view(&s).zones().iter().find(|zone| zone.id == front_other).unwrap().net;
    let address = crate::nets::NetAddress { project: s.project().unwrap().id, scope: s.project().unwrap().net_scope(), net };
    assert_eq!(s.project().unwrap().via_net_state(address), "retired");
    refused(&mut s, [front_other, back_other], json!({}), "invalid_params", "is not active");

    let layer = view(&s).zones().iter().find(|zone| zone.id == zones[1]).unwrap().layers[0];
    s.apply(crate::board::zones::SET_ZONE, &json!({"zone":zones[0],"layer":layer,"expected_revision":s.revision()})).unwrap();
    refused(&mut s, zones, json!({}), "invalid_params", "at least two copper layers");
}

/// A site that already holds a via at its exact position is counted as occupied, not placed again.
#[test]
fn sites_that_hold_a_via_are_reported_as_occupied() {
    let (mut s, zones, _) = two_zone_fixture();
    let preview = stitch(&mut s, zones, json!({"dry_run": true})).unwrap();
    assert_eq!(preview["stitching"]["occupied"], 0);
    let at = preview["stitching"]["vias"][0]["at"].clone();
    s.apply(crate::ADD_VIA, &json!({"at":at,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();
    let result = stitch(&mut s, zones, json!({})).unwrap();
    let report = &result["stitching"];
    assert_eq!(report["occupied"], 1, "{report:#}");
    let (sites, placed, skipped) =
        (report["sites"].as_u64().unwrap(), report["placed"].as_u64().unwrap(), report["skipped"].as_array().unwrap().len() as u64);
    assert_eq!(sites, placed + skipped + 1, "{report:#}");
    assert_eq!(view(&s).vias().iter().filter(|via| via.at.x_nm == at["x_nm"] && via.at.y_nm == at["y_nm"]).count(), 1);
}

/// A pitch that yields more sites than one request may place is refused without editing.
#[test]
fn too_many_sites_exceed_the_cap() {
    let (mut s, zones, _) = two_zone_fixture();
    let revision = s.revision();
    // The 6 by 38 mm overlap at a 0.11 mm pitch holds about 54 by 345 sites.
    let error = stitch(&mut s, zones, json!({"via_diameter_nm":100_000,"via_drill_nm":50_000,"pitch_nm":110_000})).unwrap_err();
    assert!(matches!(&error, CommandError::CapExceeded(message) if message.contains(&MAX_STITCH_SITES.to_string())), "{error:?}");
    assert_eq!(s.revision(), revision);
}

/// When the board already has more design findings than the check lists, the new vias cannot
/// be verified, so the request is refused as unavailable and the board is left alone.
#[test]
fn a_truncated_design_report_refuses_stitching() {
    let (mut s, zones, _) = two_zone_fixture();
    // Off-board vias, 2 mm apart so each adds only its own outside-board finding.
    let mut project = (*s.snapshot().unwrap()).clone();
    let board = Arc::make_mut(&mut project.board);
    for index in 0..1_100_u128 {
        let at = Point { x_nm: 100_000_000 + (index % 40) as i64 * 2_000_000, y_nm: 100_000_000 + (index / 40) as i64 * 2_000_000 };
        let id = Uuid::from_u128((1 << 100) + index);
        board.vias.push(Via {
            id,
            net_assignment: None,
            locked: false,
            stitch_group: None,
            protection: None,
            at,
            diameter_nm: 600_000,
            drill_nm: 300_000,
            span: None,
            test_points: Default::default(),
        });
    }
    board.vias.sort_by_key(|via| via.id);
    s.open_snapshot(Arc::new(project));
    let report = view(&s).check_design(view(&s).effective_rules().values);
    assert!(report.violations.len() < report.total, "{} of {}", report.violations.len(), report.total);
    let revision = s.revision();
    let error = stitch(&mut s, zones, json!({})).unwrap_err();
    assert!(matches!(&error, CommandError::Unavailable(message) if message.contains("too many design findings")), "{error:?}");
    assert_eq!(s.revision(), revision);
}

/// Stitching that would exceed the board via cap reports the named `vias` limit before DRC or mutation.
#[test]
fn exceeding_via_limit_reports_named_limit() {
    let (mut s, zones, _) = two_zone_fixture();
    let preview = stitch(&mut s, zones, json!({"pitch_nm": 4_000_000, "dry_run": true})).unwrap();
    let sites = preview["stitching"]["sites"].as_u64().unwrap() as usize;
    let occupied = preview["stitching"]["occupied"].as_u64().unwrap() as usize;
    let free = sites - occupied;
    assert!(free > 0);

    let max_vias = crate::board::track::MAX_VIAS;
    let mut project = (*s.snapshot().unwrap()).clone();
    let board = Arc::make_mut(&mut project.board);
    let existing = board.vias.len();
    for index in 0..(max_vias - existing) as u128 {
        let at = Point { x_nm: 100_000_000 + (index % 200) as i64 * 2_000_000, y_nm: 100_000_000 + (index / 200) as i64 * 2_000_000 };
        let id = Uuid::from_u128((1 << 101) + index);
        board.vias.push(Via {
            id,
            net_assignment: None,
            locked: false,
            stitch_group: None,
            protection: None,
            at,
            diameter_nm: 600_000,
            drill_nm: 300_000,
            span: None,
            test_points: Default::default(),
        });
    }
    board.vias.sort_by_key(|via| via.id);
    assert_eq!(board.vias.len(), max_vias);
    s.open_snapshot(Arc::new(project));

    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let can_undo = s.inspect()["can_undo"].clone();
    let expected = format!("limit vias ({max_vias}) exceeded: count {}", max_vias + free);
    for dry_run in [true, false] {
        let err = stitch(&mut s, zones, json!({"pitch_nm": 4_000_000, "dry_run": dry_run})).unwrap_err();
        assert!(matches!(&err, CommandError::CapExceeded(msg) if msg == &expected), "dry_run={dry_run}: {err:?}");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()), "dry_run={dry_run} mutated board");
        assert_eq!(s.revision(), revision, "dry_run={dry_run} changed revision");
        assert_eq!(s.inspect()["can_undo"], can_undo, "dry_run={dry_run} changed undo state");
    }
}

/// Disjoint zones have no overlap, so nothing is placed and history is untouched.
#[test]
fn disjoint_zones_place_nothing() {
    let (mut s, zones, _) = two_zone_fixture();
    s.apply(crate::board::zones::SET_ZONE, &json!({"zone":zones[1],"points":rectangle(15, -4, 24, 34),"expected_revision":s.revision()})).unwrap();
    let revision = s.revision();
    let result = stitch(&mut s, zones, json!({})).unwrap();
    assert_eq!(result["stitching"]["placed"], 0);
    assert_eq!(result["stitching"]["sites"], 0);
    assert_eq!(s.revision(), revision);
}

/// Even when there are no free candidate sites (such as disjoint zones), an incomplete or
/// truncated baseline design check still refuses both preview and apply without editing.
#[test]
fn disjoint_zones_still_refuse_truncated_and_incomplete_baselines() {
    let (mut s, zones, _) = two_zone_fixture();
    s.apply(crate::board::zones::SET_ZONE, &json!({"zone":zones[1],"points":rectangle(15, -4, 24, 34),"expected_revision":s.revision()})).unwrap();
    let mut project = (*s.snapshot().unwrap()).clone();
    let board = Arc::make_mut(&mut project.board);
    for index in 0..1_100_u128 {
        let at = Point { x_nm: 100_000_000 + (index % 40) as i64 * 2_000_000, y_nm: 100_000_000 + (index / 40) as i64 * 2_000_000 };
        let id = Uuid::from_u128((1 << 101) + index);
        board.vias.push(Via {
            id,
            net_assignment: None,
            locked: false,
            stitch_group: None,
            protection: None,
            at,
            diameter_nm: 600_000,
            drill_nm: 300_000,
            span: None,
            test_points: Default::default(),
        });
    }
    board.vias.sort_by_key(|via| via.id);
    s.open_snapshot(Arc::new(project));
    let report = view(&s).check_design(view(&s).effective_rules().values);
    assert!(report.violations.len() < report.total, "{} of {}", report.violations.len(), report.total);
    let revision = s.revision();
    for dry_run in [true, false] {
        let error = stitch(&mut s, zones, json!({"dry_run": dry_run})).unwrap_err();
        assert!(matches!(&error, CommandError::Unavailable(message) if message.contains("too many design findings")), "{error:?}");
        assert_eq!(s.revision(), revision);
    }

    // Disjoint zones on a board with an incomplete check (missing outline) also refuse preview and apply.
    let (mut s, zones, _) = two_zone_fixture();
    s.apply(crate::board::zones::SET_ZONE, &json!({"zone":zones[1],"points":rectangle(15, -4, 24, 34),"expected_revision":s.revision()})).unwrap();
    let outline_ids: Vec<_> = view(&s)
        .drawings()
        .iter()
        .filter(|drawing| view(&s).layers().iter().any(|layer| layer.id == drawing.layer && layer.purpose == LayerPurpose::Outline))
        .map(|drawing| drawing.id)
        .collect();
    assert!(!outline_ids.is_empty());
    for id in outline_ids {
        s.apply("pcb.delete_drawing", &json!({"drawing":id,"expected_revision":s.revision()})).unwrap();
    }
    let revision = s.revision();
    for dry_run in [true, false] {
        let error = stitch(&mut s, zones, json!({"dry_run": dry_run})).unwrap_err();
        assert!(matches!(error, CommandError::Unavailable(_)), "{error:?}");
        assert_eq!(s.revision(), revision);
    }
}

/// A partially planned request cannot change copper. Read-only sessions are refused on both
/// direct execution and copper preparation, removing pours refuses stitching, and reopening
/// the source revokes a completed candidate even if the same project is reopened unchanged.
#[test]
fn prepared_stitch_is_private_and_bound_to_its_opening() {
    let (mut s, zones, _) = two_zone_fixture();
    let source = s.snapshot().unwrap();
    let params =
        json!({"zones":zones,"board":view(&s).target.board,"expected_revision":s.revision(),"pitch_nm":2_000_000,"group":Uuid::from_u128(7)});
    let mut read_only = Session::with_scope(crate::SessionScope::ReadOnly);
    read_only.open_snapshot(source.clone());
    let ro_params = json!({"zones":zones,"board":view(&read_only).target.board,"expected_revision":read_only.revision(),"pitch_nm":2_000_000,"group":Uuid::from_u128(7)});
    assert!(matches!(read_only.execute(STITCH_ZONES, &ro_params), Err(CommandError::OutOfScope { .. })));
    assert!(matches!(read_only.prepare_copper_edit(STITCH_ZONES, &ro_params), Err(CommandError::OutOfScope { .. })));

    let mut job = s.synchronous_stitch_job(&params).unwrap();
    assert!(!job.step(1));
    assert!(Arc::ptr_eq(&source, &s.snapshot().unwrap()));
    while !job.step(16) {}
    let candidate = job.take_result().unwrap().unwrap();
    assert!(candidate.is_effectful());
    s.open_snapshot(source.clone());
    let rev = s.revision();
    assert!(s.commit_copper_edit(candidate).is_err());
    assert_eq!(s.revision(), rev);
    assert!(Arc::ptr_eq(&source, &s.snapshot().unwrap()));

    s.execute(crate::UNFILL_ZONES, &json!({"board":view(&s).target.board})).unwrap();
    assert!(matches!(stitch(&mut s, zones, json!({})), Err(CommandError::Unavailable(_))));
    assert_eq!(s.revision(), rev);
}

/// Full-path stitching steps incrementally in bounded units, reports stitch planning progress,
/// and stops cleanly when canceled via its shared cancellation flag.
#[test]
fn full_stitch_path_steps_incrementally_reports_progress_and_cancels() {
    let (s, zones, _) = two_zone_fixture();
    let params =
        json!({"zones":zones,"board":view(&s).target.board,"expected_revision":s.revision(),"pitch_nm":2_000_000,"group":Uuid::from_u128(9)});

    let job = s.prepare_copper_edit(STITCH_ZONES, &params).unwrap();
    assert_eq!(job.uses_browser_fill(), cfg!(all(target_arch = "wasm32", target_os = "unknown")));
    // The synchronous driver must finish without servicing any worker, including on the web.
    let mut job = s.synchronous_stitch_job(&params).unwrap();
    assert!(!job.uses_browser_fill());
    assert_eq!(job.progress().stage, "Planning zone stitching");
    let mut steps = 0usize;
    let mut max_completed = 0usize;
    while !job.step(1) {
        steps += 1;
        let progress = job.progress();
        if progress.stage == "Planning zone stitching" {
            assert!(progress.completed >= max_completed);
            max_completed = progress.completed;
        }
        assert!(steps < 100_000);
    }
    assert!(steps > 20, "expected bounded incremental stepping across fill + overlap + DRC, got {steps}");
    assert_eq!(job.progress().stage, "Prepared");
    assert!(job.take_result().unwrap().is_some());

    // Cancel mid-flight via the shared cancellation flag: terminates immediately with no result.
    let mut canceled_job = s.prepare_copper_edit(STITCH_ZONES, &params).unwrap();
    let flag = canceled_job.cancellation();
    assert!(!canceled_job.step(3));
    flag.store(true, Ordering::Release);
    assert!(canceled_job.step(1));
    assert!(canceled_job.take_result().unwrap().is_none());
}

/// Isolated browser-worker fill mode executes all zone pours through `fill::worker::execute`
/// and produces the exact same placement and skip counts as native stitching.
#[test]
fn browser_worker_isolation_matches_native_stitching() {
    let (mut s, zones, _) = two_zone_fixture();
    let params =
        json!({"zones":zones,"board":view(&s).target.board,"expected_revision":s.revision(),"pitch_nm":2_000_000,"group":Uuid::from_u128(11)});
    let mut job = s.prepare_copper_edit(STITCH_ZONES, &params).unwrap().with_browser_fill(true);
    assert!(job.uses_browser_fill());
    let mut worker_round_trips = 0usize;
    let mut steps = 0;
    while !job.step(16) {
        steps += 1;
        assert!(steps < 100_000);
        if let Some(request) = job.next_browser_fill_request() {
            let response = worker::execute(&request);
            job.accept_browser_fill(&response).unwrap();
            worker_round_trips += 1;
        }
    }
    let prepared = job.take_result().unwrap().unwrap();
    assert!(worker_round_trips >= 2, "expected baseline + candidate isolated fill workers, got {worker_round_trips}");
    let native = stitch(&mut s, zones, json!({"group":Uuid::from_u128(11),"dry_run":true})).unwrap();
    let report = s.commit_copper_edit_with_report(prepared).unwrap().1.unwrap();
    assert_eq!(report["stitching"]["placed"], native["stitching"]["placed"]);
    assert_eq!(report["stitching"]["skipped"], native["stitching"]["skipped"]);
}

/// The overlap grid keeps the whole via disk inside every filled zone island, including around holes.
#[test]
fn overlap_sites_keep_the_disk_inside_every_filled_zone() {
    let filled = |points: Vec<Point>, hole: Option<Regions>| {
        let mut region = Regions::polygon(&points.iter().map(|p| [p.x_nm, p.y_nm]).collect::<Vec<_>>()).unwrap();
        if let Some(cutout) = hole {
            region = region.boolean(&cutout, Operation::Difference).unwrap();
        }
        ZoneFill {
            id: Uuid::from_u128(1),
            net: Uuid::from_u128(3),
            layer: Uuid::from_u128(2),
            islands: vec![Island { region, mesh: DisplayMesh::default(), contacts: Vec::new() }],
            dropped: 0,
            removed: Vec::new(),
            clearance_nm: 200_000,
            edge_clearance_nm: 0,
        }
    };
    let collect = |zones: &[&ZoneFill]| {
        let canceled = AtomicBool::new(false);
        let mut work = std::pin::pin!(overlap_sites(zones, 1_000_000, 600_000, &canceled));
        let mut cx = Context::from_waker(Waker::noop());
        loop {
            if let Poll::Ready(result) = Future::poll(work.as_mut(), &mut cx) {
                break result.unwrap();
            }
        }
    };
    let a = filled(rectangle(0, 0, 10, 10), None);
    let b = filled(rectangle(5, 0, 15, 10), None);
    let sites = collect(&[&a, &b]);
    assert_eq!(sites.len(), 5 * 10);
    assert!(sites.iter().all(|p| (5_300_000..=9_700_000).contains(&p.x_nm) && (300_000..=9_700_000).contains(&p.y_nm)));
    assert!(collect(&[&a, &filled(rectangle(11, 0, 15, 10), None)]).is_empty());

    // A circular cutout around (7_300_000, 5_300_000) of diameter 1_600_000 (radius 800_000)
    // excludes both the center site inside the hole and its four cardinal neighbors 1_000_000 nm
    // away, whose centers lie in copper (200_000 nm from the cutout edge) while their 600_000 nm
    // via disks (radius 300_000 nm) clip the cutout.
    let cutout = Regions::circle([7_300_000, 5_300_000], 1_600_000).unwrap();
    let b_with_hole = filled(rectangle(5, 0, 15, 10), Some(cutout));
    let hole_region = &b_with_hole.islands[0].region;
    let clipping_neighbors = [
        Point { x_nm: 6_300_000, y_nm: 5_300_000 },
        Point { x_nm: 8_300_000, y_nm: 5_300_000 },
        Point { x_nm: 7_300_000, y_nm: 4_300_000 },
        Point { x_nm: 7_300_000, y_nm: 6_300_000 },
    ];
    let filtered = collect(&[&a, &b_with_hole]);
    assert_eq!(filtered.len(), sites.len() - 5);
    assert!(!filtered.contains(&Point { x_nm: 7_300_000, y_nm: 5_300_000 }));
    for site in clipping_neighbors {
        assert_eq!(hole_region.contains([site.x_nm, site.y_nm]).unwrap(), Some(true));
        assert!(!filtered.contains(&site));
    }
    let clear_diagonal = Point { x_nm: 6_300_000, y_nm: 4_300_000 };
    assert!(filtered.contains(&clear_diagonal));

    // Exercise the free-form curve fallback (`boundaries: None`) directly: a site 200_000 nm from
    // the cutout edge would pass a half-radius (150_000 nm) disk check, so rejecting it verifies
    // the full 600_000 nm diameter (300_000 nm radius) via disk is tested.
    let fallback_island = PreparedIsland { region: hole_region, bounds: hole_region.bounds_nm().unwrap(), boundaries: None };
    assert!(!island_covers_disk(&fallback_island, clipping_neighbors[0], 600_000).unwrap());
    assert!(island_covers_disk(&fallback_island, clear_diagonal, 600_000).unwrap());
}

/// `pcb.stitch_zones` publishes non-nil UUID schemas for both `group` and `zones[]`, matching
/// runtime validation.
#[test]
fn stitch_zones_schema_excludes_nil_uuid() {
    let expected = crate::non_nil_uuid_schema();
    let params = crate::command(STITCH_ZONES).unwrap().to_json()["params"].clone();
    let mut group_schema = params["properties"]["group"].clone();
    group_schema.as_object_mut().unwrap().remove("description");
    assert_eq!(group_schema, expected, "pcb.stitch_zones `group` schema should exclude the nil UUID");
    assert_eq!(params["properties"]["zones"]["items"], expected, "pcb.stitch_zones `zones[]` items should exclude the nil UUID");
}

/// Committing `pcb.stitch_zones` retains the session's shared fill-cache slot so unfilling
/// pours after stitching stays unfilled across `edit.undo`.
#[test]
fn stitching_keeps_shared_fill_cache_across_undo() {
    let (mut s, zones, _) = two_zone_fixture();
    let result = stitch(&mut s, zones, json!({})).unwrap();
    assert!(result["stitching"]["placed"].as_u64().unwrap() > 0);
    s.execute(crate::UNFILL_ZONES, &json!({"board":view(&s).target.board})).unwrap();
    assert!(!view(&s).zone_fill_enabled());
    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(!view(&s).zone_fill_enabled(), "undoing stitch_zones must not clear session-wide unfill_zones");
}

/// Run `CheckJob::for_snapshot_with_fill` to completion on the session's current snapshot using
/// the same precomputed fill and diagnostics path used by zone stitching.
fn snapshot_drc_report(s: &Session) -> Report {
    let snapshot = s.snapshot().unwrap();
    let target = snapshot.board_target().unwrap();
    let (effective, fill, problems) = {
        let board = snapshot.board_view(target).unwrap();
        let effective = board.effective_rules();
        let fill = crate::board::fill::compute(board).unwrap();
        let canceled = AtomicBool::new(false);
        let problems = {
            let mut work = std::pin::pin!(diagnostics_for_fill_incremental(board, &fill, &canceled));
            let mut cx = Context::from_waker(Waker::noop());
            loop {
                if let Poll::Ready(result) = Future::poll(work.as_mut(), &mut cx) {
                    break result.unwrap();
                }
            }
        };
        (effective, fill, problems)
    };
    let mut job = CheckJob::for_snapshot_with_fill(snapshot, target, effective, Some(fill), problems);
    while !job.step(1) {}
    job.take_report().unwrap()
}

/// Inject an unrepresentable relative paste ratio on a polygon pad so pad mask-opening
/// derivation fails while copper fill still succeeds.
fn inject_pad_aperture_error(s: &mut Session, clear_silkscreen: bool) {
    let mut project = (*s.snapshot().unwrap()).clone();
    let board = Arc::make_mut(&mut project.board);
    for def in board.definitions.values_mut() {
        let def = Arc::make_mut(def);
        if clear_silkscreen {
            def.silkscreen.clear();
            def.reference = None;
        }
        def.format = crate::board::definition::POLYGON_PAD_FORMAT.into();
        def.pads[0].shape = crate::board::definition::PadShape::Polygon {
            points: Arc::from([Point { x_nm: -500_000, y_nm: -500_000 }, Point { x_nm: 500_000, y_nm: -500_000 }, Point { x_nm: 0, y_nm: 500_000 }]),
            stroke_nm: 0,
        };
        def.pads[0].corner_radius_nm = 0;
        def.pads[0].update_polygon_envelope();
        def.pads[0].process = Some(crate::board::pad_process::Process { paste_ratio_ppm: Some(-100_000), ..Default::default() });
    }
    s.open_snapshot(Arc::new(project));
}

/// `incomplete_verification_error` uses the shared `Kind::is_incomplete` predicate for every
/// incomplete DRC kind (with a specific reason for each) and ignores every complete kind.
#[test]
fn incomplete_verification_guard_covers_all_incomplete_drc_kinds() {
    let (s, _, _) = two_zone_fixture();
    let mut report = view(&s).check_design(view(&s).effective_rules().values);
    let mut incomplete_count = 0usize;
    for kind in Kind::ALL {
        report.counts.clear();
        report.counts.insert(kind, 1);
        let error = incomplete_verification_error(&report);
        if kind.is_incomplete() {
            incomplete_count += 1;
            let Some(CommandError::Unavailable(msg)) = error else {
                panic!("{kind:?}: expected Unavailable, got {error:?}");
            };
            assert!(msg.starts_with("cannot verify stitching vias: "), "{kind:?}: {msg}");
            assert!(!msg.contains("design checking was incomplete"), "{kind:?}: {msg}");
        } else {
            assert!(error.is_none(), "{kind:?} should not fail incomplete verification: {error:?}");
        }
    }
    assert_eq!(incomplete_count, 11);
}

/// Every incomplete DRC kind previously omitted from the stitch guard (`UnconnectedUnavailable`,
/// `ParallelRunUnavailable`, `DecouplingUnavailable`, `SilkscreenUnavailable`, and
/// `MaskSliverUnavailable`) refuses stitching as `Unavailable` and leaves the revision unchanged.
#[test]
fn all_omitted_incomplete_drc_kinds_refuse_stitching_without_editing() {
    let incomplete_kinds = |s: &Session| {
        let report = view(s).check_design(view(s).effective_rules().values);
        report.counts.iter().filter_map(|(&kind, &count)| (count > 0 && kind.is_incomplete()).then_some(kind)).collect::<Vec<_>>()
    };

    // 1. UnconnectedUnavailable: board with footprints and no accepted connectivity baseline.
    {
        let (mut s, zones, _) = two_zone_fixture();
        let mut project = (*s.snapshot().unwrap()).clone();
        Arc::make_mut(&mut project.board).baseline = None;
        s.open_snapshot(Arc::new(project));
        assert_eq!(incomplete_kinds(&s), vec![Kind::UnconnectedUnavailable]);
        let revision = s.revision();
        let error = stitch(&mut s, zones, json!({})).unwrap_err();
        assert!(matches!(&error, CommandError::Unavailable(msg) if msg.contains("unrouted connections could not be checked")), "{error:?}");
        assert_eq!(s.revision(), revision);
    }

    // 2. ParallelRunUnavailable: saved parallel-run rule referencing a missing net class.
    {
        let (mut s, zones, _) = two_zone_fixture();
        let board = view(&s).target.board;
        s.apply(crate::SET_RULES, &json!({"board":board,"rules":Rules::default(),"expected_revision":s.revision()})).unwrap();
        let mut project = (*s.snapshot().unwrap()).clone();
        Arc::make_mut(&mut project.board).rules.as_mut().unwrap().parallel_runs.push(crate::board::rules::ParallelRun {
            classes: [Some(Uuid::from_u128(0xdead)), None],
            layers: crate::board::rules::ParallelLayers::Same,
            gap_nm: 300_000,
            length_nm: 1_000_000,
        });
        s.open_snapshot(Arc::new(project));
        assert_eq!(incomplete_kinds(&s), vec![Kind::ParallelRunUnavailable]);
        let revision = s.revision();
        let error = stitch(&mut s, zones, json!({})).unwrap_err();
        assert!(matches!(&error, CommandError::Unavailable(msg) if msg.contains("parallel run limits could not be checked")), "{error:?}");
        assert_eq!(s.revision(), revision);
    }

    // 3. DecouplingUnavailable: decoupling tie targeting a pin on no net.
    {
        let (mut s, zones, _) = two_zone_fixture();
        let ids: Vec<_> = s.project().unwrap().symbols().iter().map(|sym| format!("component-{}", sym.component)).collect();
        s.apply(crate::decoupling::EDIT, &json!({"ties":[{"capacitor":ids[1],"part":ids[0],"pins":["2"]}],"expected_revision":s.revision()}))
            .unwrap();
        assert_eq!(incomplete_kinds(&s), vec![Kind::DecouplingUnavailable]);
        let revision = s.revision();
        let error = stitch(&mut s, zones, json!({})).unwrap_err();
        assert!(matches!(&error, CommandError::Unavailable(msg) if msg.contains("decoupling ties could not be checked")), "{error:?}");
        assert_eq!(s.revision(), revision);
    }

    // 4. SilkscreenUnavailable: legend ink present with an unresolvable pad process aperture.
    {
        let (mut s, zones, _) = two_zone_fixture();
        inject_pad_aperture_error(&mut s, false);
        let kinds = incomplete_kinds(&s);
        assert!(kinds.contains(&Kind::SilkscreenUnavailable), "{kinds:?}");
        assert!(!kinds.contains(&Kind::MaskSliverUnavailable), "{kinds:?}");
        let revision = s.revision();
        let error = stitch(&mut s, zones, json!({})).unwrap_err();
        assert!(matches!(error, CommandError::Unavailable(_)), "{error:?}");
        assert_eq!(s.revision(), revision);
    }

    // 5. MaskSliverUnavailable: min_mask_sliver_nm configured with no legend ink and an
    //    unresolvable pad process aperture.
    {
        let (mut s, zones, _) = two_zone_fixture();
        let board = view(&s).target.board;
        s.apply(
            crate::SET_RULES,
            &json!({"board":board,"rules":Rules::default(),"solder_mask":{"min_mask_sliver_nm":100_000},"expected_revision":s.revision()}),
        )
        .unwrap();
        inject_pad_aperture_error(&mut s, true);
        let kinds = incomplete_kinds(&s);
        assert!(kinds.contains(&Kind::MaskSliverUnavailable), "{kinds:?}");
        assert!(!kinds.contains(&Kind::SilkscreenUnavailable), "{kinds:?}");
        let revision = s.revision();
        let error = stitch(&mut s, zones, json!({})).unwrap_err();
        assert!(matches!(error, CommandError::Unavailable(_)), "{error:?}");
        assert_eq!(s.revision(), revision);
    }
}

/// `CheckJob::for_snapshot_with_fill` applies board waivers identically to ordinary `check_design`
/// (both active and stale waivers), and stitching compares active findings cleanly.
#[test]
fn snapshot_check_job_matches_ordinary_drc_with_active_and_stale_waivers() {
    use crate::board::drc::waivers::{Stale, WAIVE_FINDING};

    let (mut s, zones, _) = two_zone_fixture();
    let board = view(&s).target.board;
    let [via_a, via_b] = [10_000_000, 14_000_000].map(|y_nm| {
        let at = Point { x_nm: 20_000_000, y_nm };
        s.apply(crate::ADD_VIA, &json!({"at":at,"via_diameter_nm":600_000,"via_drill_nm":450_000,"expected_revision":s.revision()})).unwrap();
        view(&s).vias().iter().find(|via| via.at == at).unwrap().id.to_string()
    });

    let initial = s.check_design(&json!({})).unwrap();
    let find_ring = |report: &Value, item: &str| {
        report["violations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["kind"] == "annular_ring" && v["items"] == json!([item]))
            .cloned()
            .unwrap_or_else(|| panic!("missing annular_ring for {item}: {report:#}"))
    };
    let finding_a = find_ring(&initial, &via_a);
    let finding_b = find_ring(&initial, &via_b);
    for finding in [&finding_a, &finding_b] {
        s.apply(WAIVE_FINDING, &json!({"board":board,"finding":finding,"reason":"Accepted ring","expected_revision":s.revision()})).unwrap();
    }
    // Make `via_b` worse (65 um ring < accepted 75 um ring) so its waiver becomes stale.
    s.apply(crate::SET_VIA_SIZE, &json!({"vias":[via_b],"via_diameter_nm":580_000,"via_drill_nm":450_000,"expected_revision":s.revision()})).unwrap();

    let ordinary = s.check_design(&json!({})).unwrap();
    let snapshot_report = snapshot_drc_report(&s);
    assert_eq!(json!(snapshot_report), ordinary);
    assert_eq!(snapshot_report.waived.len(), 1);
    assert_eq!(snapshot_report.waived[0].finding.items, vec![via_a.clone()]);
    assert_eq!(snapshot_report.stale_waivers.len(), 1);
    assert_eq!(snapshot_report.stale_waivers[0].status, Stale::Worse);
    assert_eq!(snapshot_report.stale_waivers[0].waiver.items, vec![via_b.clone()]);
    assert_eq!(snapshot_report.counts.get(&Kind::AnnularRing).copied().unwrap_or(0), 1);

    let result = stitch(&mut s, zones, json!({})).unwrap();
    assert!(result["stitching"]["placed"].as_u64().unwrap() > 0, "{result:#}");
    let after = s.check_design(&json!({})).unwrap();
    assert_eq!(after["waived"].as_array().unwrap().len(), 1);
    assert_eq!(after["stale_waivers"].as_array().unwrap().len(), 1);
    assert_eq!(after["stale_waivers"][0]["status"], "worse");
    assert_eq!(after["counts"]["annular_ring"], 1);
}

/// With `MAX_WAIVERS` (= `MAX_LISTED` = 1,000) waived findings and one active off-board finding,
/// both ordinary DRC and snapshot checking list only the active findings without truncation, so
/// stitching succeeds instead of refusing as truncated.
#[test]
fn waived_findings_at_listing_limit_do_not_truncate_stitching() {
    use crate::board::drc::{
        MAX_LISTED,
        waivers::{MAX_WAIVERS, Waiver},
    };

    assert_eq!(MAX_WAIVERS, 1_000);
    assert_eq!(MAX_LISTED, 1_000);
    let (mut s, zones, _) = two_zone_fixture();
    let base_total = view(&s).check_design(view(&s).effective_rules().values).total;

    let mut project = (*s.snapshot().unwrap()).clone();
    let board = Arc::make_mut(&mut project.board);
    let mut waivers = Vec::with_capacity(MAX_WAIVERS);
    for index in 0..=(MAX_WAIVERS as u128) {
        let at = Point { x_nm: 100_000_000 + (index % 40) as i64 * 2_000_000, y_nm: 100_000_000 + (index / 40) as i64 * 2_000_000 };
        let via_id = Uuid::from_u128((1 << 100) + index);
        board.vias.push(Via {
            id: via_id,
            net_assignment: None,
            locked: false,
            stitch_group: None,
            protection: None,
            at,
            diameter_nm: 600_000,
            drill_nm: 300_000,
            span: None,
            test_points: Default::default(),
        });
        if (index as usize) < MAX_WAIVERS {
            waivers.push(Waiver {
                id: Uuid::from_u128((2 << 100) + index),
                kind: Kind::OutsideBoard,
                items: vec![via_id.to_string()],
                measure: None,
                jumper_conflict: None,
                at,
                reason: "Accepted off-board fixture via".into(),
            });
        }
    }
    board.vias.sort_by_key(|via| via.id);
    board.waivers = Arc::new(waivers);
    s.open_snapshot(Arc::new(project));

    let ordinary = s.check_design(&json!({})).unwrap();
    let snapshot_report = snapshot_drc_report(&s);
    assert_eq!(json!(snapshot_report), ordinary);
    assert_eq!(snapshot_report.waived.len(), MAX_WAIVERS);
    assert!(snapshot_report.stale_waivers.is_empty());
    assert_eq!(snapshot_report.counts.get(&Kind::OutsideBoard).copied().unwrap_or(0), 1);
    assert_eq!(snapshot_report.total, base_total + 1);
    assert_eq!(snapshot_report.violations.len(), snapshot_report.total);

    let result = stitch(&mut s, zones, json!({})).unwrap();
    assert!(result["stitching"]["placed"].as_u64().unwrap() > 0, "{result:#}");
    let after = view(&s).check_design(view(&s).effective_rules().values);
    assert_eq!(after.waived.len(), MAX_WAIVERS);
    assert!(after.stale_waivers.is_empty());
    assert_eq!(after.counts.get(&Kind::OutsideBoard).copied().unwrap_or(0), 1);
    assert!(after.total <= snapshot_report.total, "stitching introduced new findings: {after:#?}");
}

/// Stitching succeeds on a board that combines circular copper arcs with an outer board relation
/// naming a placed footprint, and also preserves `with_via_inspection()` both with and without
/// relations.
#[test]
fn stitching_succeeds_on_board_with_arc_track_and_outer_relation() {
    let (mut s, zones, _) = two_zone_fixture();
    let layer = copper_layers(&s)[0];
    let target = view(&s).target;
    let a = crate::board::relations::tests::pick(&mut s, 0, "fp.origin", None);
    crate::board::relations::tests::add(&mut s, "horizontal", crate::board::relations::tests::origin(), a);
    s.apply(
        crate::board::arc::SET_ARCS,
        &json!({
            "board": target.board,
            "expected_revision": s.revision(),
            "arcs": [{
                "id": Uuid::from_u128(0xabc1),
                "layer": layer,
                "width_nm": 250_000,
                "center": {"x_nm": 20_000_000, "y_nm": 20_000_000},
                "start": {"x_nm": 22_000_000, "y_nm": 20_000_000},
                "end": {"x_nm": 20_000_000, "y_nm": 22_000_000},
                "direction": "clockwise",
            }]
        }),
    )
    .unwrap();

    let group = Uuid::from_u128(0xabc2);
    let params = json!({"zones":zones,"board":target.board,"expected_revision":s.revision(),"pitch_nm":2_000_000,"group":group});
    let mut job = s.synchronous_stitch_job(&params).unwrap().with_via_inspection();
    while !job.step(128) {}
    let prepared = job.take_result().unwrap().unwrap();
    let inspected = s.commit_copper_edit_with_via_inspection(prepared).unwrap();
    assert_eq!(inspected, s.inspect());
    let placed = s.project().unwrap().board.vias.iter().filter(|via| via.stitch_group == Some(group)).count();
    assert!(placed > 0);
    assert!(inspected["project"]["boards"][0]["vias"].as_array().unwrap().len() >= placed);

    // `with_via_inspection()` must also work when no relations are present.
    let (mut plain, plain_zones, _) = two_zone_fixture();
    let plain_target = view(&plain).target;
    let plain_group = Uuid::from_u128(0xabc3);
    let plain_params =
        json!({"zones":plain_zones,"board":plain_target.board,"expected_revision":plain.revision(),"pitch_nm":2_000_000,"group":plain_group});
    let mut plain_job = plain.synchronous_stitch_job(&plain_params).unwrap().with_via_inspection();
    while !plain_job.step(128) {}
    let plain_prepared = plain_job.take_result().unwrap().unwrap();
    let plain_inspected = plain.commit_copper_edit_with_via_inspection(plain_prepared).unwrap();
    assert_eq!(plain_inspected, plain.inspect());
    let plain_placed = plain.project().unwrap().board.vias.iter().filter(|via| via.stitch_group == Some(plain_group)).count();
    assert!(plain_placed > 0);
    assert!(plain_inspected["project"]["boards"][0]["vias"].as_array().unwrap().len() >= plain_placed);
}

/// Sender-side request encoding enforces the same worker size bound as `worker::execute`.
#[test]
fn browser_snapshot_request_enforces_worker_size_bound() {
    struct Reset(usize);
    impl Drop for Reset {
        fn drop(&mut self) {
            worker::TEST_REQUEST_LIMIT.set(self.0);
        }
    }
    let (s, _, _) = two_zone_fixture();
    let snapshot = s.snapshot().unwrap();
    let target = view(&s).target;
    let rules = view(&s).effective_rules().values;
    let _reset = Reset(worker::TEST_REQUEST_LIMIT.replace(128));
    let error = worker::encode_snapshot_request(&snapshot, target, Some(rules)).unwrap_err();
    assert_eq!(error, "Fill worker request exceeds its bound.");
}

/// Incremental zone fills and diagnostics used by `pcb.stitch_zones` enforce the same
/// curved-outline and open Board Outline path clearances as `fill::compute` and
/// `diagnostics_for_fill`.
#[test]
fn incremental_fill_and_diagnostics_enforce_curved_and_open_outline_clearance() {
    use crate::board::{
        arc::Direction,
        drawing::DrawingArc,
        fill::{ProblemKind, compute_incremental},
    };
    for curved in [false, true] {
        let (mut s, zones, _) = two_zone_fixture();
        let outline_layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        // Open straight Board Outline path inside the zone overlap at x = 11 mm, y in [10, 14] mm.
        let open_line = [Point { x_nm: 11_000_000, y_nm: 10_000_000 }, Point { x_nm: 11_000_000, y_nm: 14_000_000 }];
        s.apply(crate::ADD_DRAWING, &json!({"layer":outline_layer,"points":open_line,"closed":false,"expected_revision":s.revision()})).unwrap();
        if curved {
            // Closed circular Board Outline cut-out centered at (11, 22) mm, radius 2 mm.
            let cutout_pts = [Point { x_nm: 9_000_000, y_nm: 22_000_000 }, Point { x_nm: 13_000_000, y_nm: 22_000_000 }];
            let cutout_arcs = [
                DrawingArc { edge: 0, center: Point { x_nm: 11_000_000, y_nm: 22_000_000 }, direction: Direction::Clockwise },
                DrawingArc { edge: 1, center: Point { x_nm: 11_000_000, y_nm: 22_000_000 }, direction: Direction::Clockwise },
            ];
            s.apply(
                crate::ADD_DRAWING,
                &json!({"layer":outline_layer,"points":cutout_pts,"closed":true,"arcs":cutout_arcs,"expected_revision":s.revision()}),
            )
            .unwrap();
        }

        let board = view(&s);
        let clearance = board.effective_rules().values.edge_clearance_nm;
        let canceled = AtomicBool::new(false);
        let fill = {
            let mut work = std::pin::pin!(compute_incremental(board, &canceled, false));
            let mut cx = Context::from_waker(Waker::noop());
            loop {
                if let Poll::Ready(result) = Future::poll(work.as_mut(), &mut cx) {
                    break result.unwrap();
                }
            }
        };
        assert!(!fill.zones.is_empty());
        for zone in &fill.zones {
            assert!(!zone.islands.is_empty(), "curved={curved}: expected filled islands");
            for island in &zone.islands {
                assert!(
                    board.outline_edges().clears_open_edges(&island.region, clearance).unwrap(),
                    "curved={curved}: incremental fill must keep edge clearance from open outline paths"
                );
                assert_eq!(island.region.contains([11_000_000, 12_000_000]).unwrap(), Some(false));
                if curved {
                    assert!(
                        board.outline_edges().clears_copper(&island.region, clearance).unwrap(),
                        "incremental fill must keep edge clearance from curved Board Outline"
                    );
                    assert_eq!(island.region.contains([11_000_000, 22_000_000]).unwrap(), Some(false));
                }
            }
        }
        let valid_problems = {
            let mut work = std::pin::pin!(diagnostics_for_fill_incremental(board, &fill, &canceled));
            let mut cx = Context::from_waker(Waker::noop());
            loop {
                if let Poll::Ready(result) = Future::poll(work.as_mut(), &mut cx) {
                    break result.unwrap();
                }
            }
        };
        assert!(valid_problems.iter().all(|p| p.kind != ProblemKind::BoardEdge), "curved={curved}: {valid_problems:?}");

        // Tampering an island to cross the open outline path (or curved cut-out) must trigger BoardEdge.
        let mut tampered = (*fill).clone();
        tampered.zones.truncate(1);
        tampered.zones[0].islands.truncate(1);
        tampered.zones[0].islands[0].region = if curved {
            Regions::polygon(&[[10_000_000, 21_000_000], [12_000_000, 21_000_000], [12_000_000, 23_000_000], [10_000_000, 23_000_000]]).unwrap()
        } else {
            Regions::polygon(&[[10_000_000, 11_000_000], [12_000_000, 11_000_000], [12_000_000, 13_000_000], [10_000_000, 13_000_000]]).unwrap()
        };
        let tampered_problems = {
            let mut work = std::pin::pin!(diagnostics_for_fill_incremental(board, &tampered, &canceled));
            let mut cx = Context::from_waker(Waker::noop());
            loop {
                if let Poll::Ready(result) = Future::poll(work.as_mut(), &mut cx) {
                    break result.unwrap();
                }
            }
        };
        assert!(
            tampered_problems.iter().any(|p| p.kind == ProblemKind::BoardEdge),
            "curved={curved}: expected BoardEdge on tampered island, got {tampered_problems:?}"
        );

        // Stitching on the same board must succeed cleanly without placing a via on the open path.
        let result = stitch(&mut s, zones, json!({"dry_run": true})).unwrap();
        let vias = result["stitching"]["vias"].as_array().unwrap();
        assert!(!vias.is_empty(), "curved={curved}: expected valid stitch sites outside the exclusions");
        for via in vias {
            let x = via["at"]["x_nm"].as_i64().unwrap();
            let y = via["at"]["y_nm"].as_i64().unwrap();
            assert!(!(x == 11_000_000 && (10_000_000..=14_000_000).contains(&y)), "curved={curved}: via placed on open outline path");
        }
    }
}
