//! Exercise the same capture and worker paths used by the headless and live commands.
use super::*;
use crate::{
    ADD_DRAWING, ADD_TRACKS, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_SYMBOL, SET_BOARD_SETUP,
    board::{
        arc::SET_ARCS,
        fill::UNFILL_ZONES,
        setup::LayerPurpose,
        track::tests::view,
        zones::{ADD_ZONE, Connection, Options, SET_ZONE},
    },
    persistence::encode_documents,
};

pub(super) mod mechanical;

const PROFILE: Uuid = Uuid::from_u128(0x2301);

/// Build three independent active nets and a straight track on physical L2 through commands.
pub(super) fn fixture() -> (Session, [Uuid; 4], [Uuid; 3]) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    edit(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":4}));
    for x in 0..6 {
        edit(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":x*25_400_000,"y_nm":0}));
    }
    let pins = pins(&s);
    for (a, b) in [(0, 1), (2, 3), (4, 5)] {
        edit(&mut s, CONNECT_PINS, json!({"from":pins[a],"to":pins[b]}));
    }
    let layers: [Uuid; 4] = view(&s).setup().unwrap().copper_stack().map(|copper| copper.layer).collect::<Vec<_>>().try_into().unwrap();
    let project = s.project().unwrap();
    let nets = [0, 2, 4].map(|i| {
        let component = project.symbols()[i].component;
        project.net_registry.records.iter().find(|record| record.anchors().any(|anchor| anchor.object == component)).unwrap().id
    });
    edit(&mut s, ADD_TRACKS, json!({"layer":layers[1],"width_nm":250_000,"points":[{"x_nm":0,"y_nm":0},{"x_nm":4_000_000,"y_nm":0}]}));
    (s, layers, nets)
}

/// Use resolved allocation identities rather than guessing symbol IDs across revisions.
fn pins(s: &Session) -> Vec<Value> {
    s.project().unwrap().symbols().iter().map(|symbol| json!({"symbol":symbol.id(),"terminal":"1"})).collect()
}

/// Use the same revision guard for each setup edit as GUI and MCP.
pub(super) fn edit(s: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.execute(command, &params).unwrap();
}

/// One closed rectangle suffices for both stock and the authored reference zone.
fn rectangle() -> [Value; 4] {
    [[-1_000_000, -1_000_000], [5_000_000, -1_000_000], [5_000_000, 3_000_000], [-1_000_000, 3_000_000]]
        .map(|[x_nm, y_nm]| json!({"x_nm":x_nm,"y_nm":y_nm}))
}

/// Add ordinary stock without starting derived work.
pub(super) fn add_stock(s: &mut Session) {
    let layer = view(s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    edit(s, ADD_DRAWING, json!({"layer":layer,"points":rectangle(),"closed":true}));
}

/// Add an ordinary solid zone with a current registered net, never a synthetic fill result.
pub(super) fn add_zone(s: &mut Session, layer: Uuid, net: Uuid) {
    let project = s.project().unwrap();
    let target = json!({"kind":"persistent","project":project.id,"scope":project.net_scope(),"net":net});
    let options = Options { connection: Connection::Solid, ..Options::default() };
    edit(s, ADD_ZONE, json!({"layer":layer,"target":target,"points":rectangle(),"options":options}));
}

/// Base is always an explicit board, straight track, and current authored revision.
pub(super) fn request(s: &Session) -> Value {
    let board = view(s);
    json!({"board":board.target.board,"track":board.tracks()[0].id,"expected_revision":s.revision()})
}

/// Request transient targets without reading or changing Board Setup.
pub(super) fn manual(s: &Session, references: Value) -> Value {
    let mut params = request(s);
    params["references"] = references;
    params
}

/// Check the whole capsule and both logical witnesses, not merely an uncovered status.
fn assert_known_empty(row: &Value) {
    assert_eq!(row["status"], "evaluated", "{row}");
    let geometry = &row["geometry"];
    assert_eq!(geometry["method"], "projected_track_capsule_no_authored_zones");
    assert_eq!(geometry["state"], "uncovered");
    // Kernel millimetre conversion may round the envelope outwards by one nanometre.
    let bounds: [f64; 4] = serde_json::from_value(geometry["projected_bounds_nm"].clone()).unwrap();
    for (actual, expected) in bounds.into_iter().zip([-125_000., -125_000., 4_125_000., 125_000.]) {
        assert!((actual - expected).abs() <= 1., "{bounds:?}");
    }
    assert_eq!(geometry["matching"], json!([]));
    assert_eq!(geometry["findings"].as_array().unwrap().len(), 2);
    for (index, kind) in ["missing_expected", "no_zone_fill"].into_iter().enumerate() {
        assert_eq!(geometry["findings"][index]["kind"], kind);
        assert_eq!(geometry["findings"][index]["bounds_nm"], geometry["projected_bounds_nm"]);
    }
}

/// Empty selected L1 has determinate evidence despite pending zones elsewhere. Leaving the
/// cache untouched includes the no-zones-at-all case and same-revision explicit unfill.
#[test]
fn empty_layer_does_not_need_or_schedule_fill() {
    let (mut s, layers, nets) = fixture();
    let target = view(&s).target;
    let refs = json!({"above":{"layer":layers[0],"net":nets[0]}});
    let status = |s: &Session| s.zone_fill_status(target).unwrap()["zone_fill"]["result"]["state"].clone();
    for expect in ["pending", "pending", "unfilled"] {
        let before = s.snapshot().unwrap();
        let params = manual(&s, refs.clone());
        assert_eq!(status(&s), expect);
        let result = s.execute(CHECK, &params).unwrap();
        let report = &result["reference_copper"];
        assert!(report.get("profile").is_none());
        assert!(report["fill_generation"].is_null());
        assert_known_empty(&report["references"][0]);
        assert_eq!(status(&s), expect);
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!(s.revision(), params["expected_revision"].as_u64().unwrap());
        if expect == "pending" && view(&s).zones().is_empty() {
            add_zone(&mut s, layers[3], nets[1]);
        } else if expect == "pending" {
            s.execute(UNFILL_ZONES, &json!({"board":target.board})).unwrap();
        }
    }
}

/// Capture a real automatic fill slot, leave it pending, and complete the same slot between
/// check capture and work. The earlier result must be explicitly historical; a new check sees
/// Ready at the same revision and the known-empty side never mistakes Pending for a gap.
#[test]
fn same_slot_pending_to_ready_is_a_historical_observation() {
    let (mut s, layers, nets) = fixture();
    add_stock(&mut s);
    add_zone(&mut s, layers[3], nets[0]);
    let setup = view(&s).setup().unwrap().clone();
    let refs = json!({"above":{"layer":layers[0],"net":nets[1]},"below":{"layer":layers[3],"net":nets[0]}});
    let mut mapping = refs.clone();
    mapping["signal_layer"] = json!(layers[1]);
    edit(&mut s, SET_BOARD_SETUP, json!({"setup":setup,"reference_intent":{"profiles":[{"id":PROFILE,"name":"Two sides","signals":[mapping]}]}}));
    let target = view(&s).target;
    let mut params = request(&s);
    params["profile"] = json!(PROFILE);
    let mut fill = s.prepare_zone_fill(target, false).unwrap();
    assert!(!fill.is_ready());
    let mut captured = s.reference_check_job(&params).unwrap();
    assert_eq!(captured.progress().total, 2);
    let pending = s.execute(CHECK, &params).unwrap();
    assert_eq!(pending["reference_copper"]["profile"], json!(PROFILE));
    assert_known_empty(&pending["reference_copper"]["references"][0]);
    let row = &pending["reference_copper"]["references"][1];
    assert_eq!(row["status"], "pending");
    assert!(row["reason"].as_str().unwrap().contains("when this check began"));
    assert!(row.get("geometry").is_none());
    assert!(pending["reference_copper"]["fill_generation"].is_null());
    assert!(!fill.is_ready());

    assert!(!captured.step());
    assert!(fill.step(1));
    assert!(fill.take_result().unwrap().is_some());
    assert!(fill.is_ready() && fill.source().is_current(&s) && captured.source().is_current(&s));
    assert!(captured.step());
    assert_eq!(captured.take_report().unwrap().reply(captured.source()), pending);
    let ready = s.execute(CHECK, &params).unwrap();
    let report = &ready["reference_copper"];
    assert_eq!(ready["revision"], pending["revision"]);
    assert_eq!(ready["history_root_revision"], pending["history_root_revision"]);
    assert!(report["fill_generation"].is_u64());
    assert_known_empty(&report["references"][0]);
    let row = &report["references"][1];
    assert_eq!(row["reference"], refs["below"]);
    assert_eq!(row["geometry"]["state"], "covered", "{row}");

    let mut ready_job = s.reference_check_job(&params).unwrap();
    s.execute(UNFILL_ZONES, &json!({"board":target.board})).unwrap();
    assert!(!ready_job.source().is_current(&s));
    assert!(ready_job.step());
    assert!(ready_job.take_report().is_none());

    // Retire the saved below-side UUID without losing its authored identity or affecting L1.
    let (pins, setup) = (pins(&s), view(&s).setup().unwrap().clone());
    edit(&mut s, CONNECT_PINS, json!({"from":pins[1],"to":pins[4]}));
    let mut params = request(&s);
    params["profile"] = json!(PROFILE);
    let retired = s.execute(CHECK, &params).unwrap();
    assert_eq!(view(&s).setup().unwrap(), &setup);
    assert_known_empty(&retired["reference_copper"]["references"][0]);
    let row = &retired["reference_copper"]["references"][1];
    assert_eq!(row["reference"], refs["below"]);
    assert_eq!(row["status"], "unavailable");
    assert!(row["reason"].as_str().unwrap().contains("saved reference binding is retired"), "{row}");
    assert!(row.get("geometry").is_none());
}

/// Releasing an obsolete native checker at its fill phase cannot replace the completed slot
/// for the edited schematic, even though the obsolete worker has not seen cancellation.
#[test]
fn late_design_check_cannot_reclaim_current_reference_fill() {
    let (mut s, layers, nets) = fixture();
    add_stock(&mut s);
    add_zone(&mut s, layers[0], nets[0]);
    let target = view(&s).target;
    let mut old = s.design_check_job(&json!({"board":target.board})).unwrap();
    while old.progress().stage != "Dimensions and shorts" {
        assert!(!old.step(4096));
    }
    edit(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":175_000_000,"y_nm":25_400_000}));
    assert!(!old.source().is_current(&s));
    let mut current = s.prepare_zone_fill(target, false).unwrap();
    assert!(current.step(1));
    let current_fill = current.take_result().unwrap().unwrap();
    let params = manual(&s, json!({"above":{"layer":layers[0],"net":nets[0]}}));
    let mut held = s.reference_check_job(&params).unwrap();
    let before = s.execute(CHECK, &params).unwrap();
    assert_eq!(before["reference_copper"]["references"][0]["geometry"]["state"], "covered");

    assert!(!old.step(4096));
    assert_eq!(old.progress().stage, "Copper clearance");
    assert_eq!(s.zone_fill_status(target).unwrap()["zone_fill"]["result"]["state"], "ready");
    let (generation, live_fill) = view(&s).completed_zone_fill().unwrap();
    assert_eq!(before["reference_copper"]["fill_generation"], generation);
    assert!(Arc::ptr_eq(&current_fill, &live_fill));
    assert!(held.source().is_current(&s));
    assert!(held.step());
    assert_eq!(held.take_report().unwrap().reply(held.source()), before);
    assert_eq!(s.execute(CHECK, &params).unwrap(), before);
}

/// Two sessions sharing the immutable history can disagree on the active fill input. A normal
/// request on the second session replaces the slot without an explicit unfill/repour on the first.
/// Never publish completed Ready evidence from the replaced slot, including after its source is refilled.
#[test]
fn ready_reference_authority_requires_exact_matching_slot() {
    let (mut s, layers, nets) = fixture();
    add_stock(&mut s);
    add_zone(&mut s, layers[0], nets[0]);
    let target = view(&s).target;
    let mut pour = s.prepare_zone_fill(target, false).unwrap();
    assert!(pour.step(1));
    let drc = s.design_check_job(&json!({"board":target.board})).unwrap();
    let params = manual(&s, json!({"above":{"layer":layers[0],"net":nets[0]}}));
    let mut completed = s.reference_check_job(&params).unwrap();
    let mut retained = s.reference_check_job(&params).unwrap();
    assert!(completed.step() && retained.step());
    let report = retained.take_report().unwrap();
    let generation = report.fill_generation.unwrap();
    assert!(retained.source().is_current(&s));

    let mut alternate = Session::default();
    alternate.open_snapshot(s.snapshot().unwrap());
    edit(&mut alternate, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":175_000_000,"y_nm":25_400_000}));
    alternate.prepare_zone_fill(target, false).unwrap();
    assert!(!pour.source().is_current(&s));
    assert!(!drc.source().is_current(&s));
    assert!(!s.fail_zone_fill(pour.source(), "Late host failure must not reclaim the slot".into()));
    assert!(!retained.source().is_current(&s));
    assert!(completed.take_report().is_none());
    assert_eq!(s.execute(CHECK, &params).unwrap()["reference_copper"]["references"][0]["status"], "pending");

    let mut replacement = s.prepare_zone_fill(target, false).unwrap();
    assert!(replacement.step(1));
    let fresh = s.execute(CHECK, &params).unwrap();
    assert_eq!(fresh["reference_copper"]["references"][0]["geometry"]["state"], "covered");
    assert_ne!(fresh["reference_copper"]["fill_generation"], generation);
    assert!(!retained.source().is_current(&s));
}

/// An authored layer cannot be interpreted as empty after a failed real fill or net retirement.
#[test]
fn failed_fill_and_unresolved_authored_zone_are_not_modeled_absences() {
    let (mut s, layers, nets) = fixture();
    edit(&mut s, crate::net_labels::ADD, json!({"style":"local","name":"DETACHED","x_nm":0,"y_nm":20_000_000}));
    let label = s.project().unwrap().net_labels().last().unwrap().object_id();
    edit(&mut s, crate::nets::PROMOTE, json!({"anchor":{"net_label":label}}));
    let nets_json = s.project().unwrap().inspect_net_registry().unwrap();
    let row = nets_json["nets"].as_array().unwrap().iter().find(|row| row["name"] == "DETACHED").unwrap();
    let detached = serde_json::from_value(row["id"].clone()).unwrap();
    add_zone(&mut s, layers[3], detached);
    let refs = json!({"above":{"layer":layers[0],"net":nets[2]},"below":{"layer":layers[3],"net":nets[2]}});
    // No Board Outline was authored: exercise the actual fill failure, not a stubbed slot.
    let mut fill = s.prepare_zone_fill(view(&s).target, false).unwrap();
    assert!(fill.step(1));
    let reason = fill.take_result().unwrap_err();
    let params = manual(&s, refs.clone());
    let failed = s.execute(CHECK, &params).unwrap();
    assert_known_empty(&failed["reference_copper"]["references"][0]);
    let row = &failed["reference_copper"]["references"][1];
    assert_eq!(row["status"], "unavailable");
    assert_eq!(row["reason"], reason);
    assert!(row.get("geometry").is_none());

    // Deleting a detached label has no unique successor to which the zone could migrate.
    edit(&mut s, crate::net_labels::DELETE, json!({"id":label}));
    assert_eq!(view(&s).zones()[0].net, detached);
    assert_eq!(view(&s).zone_net_state(detached), "retired");
    assert_eq!(view(&s).zone_net_state(nets[2]), "active");
    let params = manual(&s, refs);
    let unresolved = s.execute(CHECK, &params).unwrap();
    assert_known_empty(&unresolved["reference_copper"]["references"][0]);
    let row = &unresolved["reference_copper"]["references"][1];
    assert_eq!(row["status"], "unavailable");
    assert!(row["reason"].as_str().unwrap().contains("authored zone"));
    assert!(row.get("geometry").is_none());
    assert!(view(&s).filled_zones().is_none());
    let params = manual(&s, json!({"above":{"layer":layers[0],"net":detached}}));
    assert!(matches!(s.execute(CHECK, &params), Err(CommandError::InvalidParams(reason)) if reason.contains("retired")));
}

/// Reject an invalid explicit source without changing saved bytes, undo, or revision. A
/// straight track remains checkable even when unrelated modeled copper includes an arc.
#[test]
fn manual_conformance_and_straight_track_selection() {
    let (mut s, layers, nets) = fixture();
    let arc = Uuid::from_u128(0x2302);
    let target = view(&s).target;
    edit(
        &mut s,
        SET_ARCS,
        json!({"board":target.board,"arcs":[{"id":arc,"layer":layers[0],"width_nm":250_000,
        "center":{"x_nm":0,"y_nm":0},"start":{"x_nm":5_000_000,"y_nm":0},"end":{"x_nm":0,"y_nm":5_000_000},"direction":"clockwise"}]}),
    );
    let snapshot = s.snapshot().unwrap();
    let before = encode_documents(snapshot.clone()).unwrap();
    let valid = json!({"above":{"layer":layers[0],"net":nets[0]},"below":{"layer":layers[3],"net":nets[1]}});
    let manual_params = manual(&s, valid);
    let result = s.execute(CHECK, &manual_params).unwrap();
    assert!(result["reference_copper"].get("profile").is_none());
    for (index, side) in ["above", "below"].into_iter().enumerate() {
        let row = &result["reference_copper"]["references"][index];
        assert_eq!(row["side"], side);
        assert_eq!(row["reference"], manual_params["references"][side]);
        assert_known_empty(row);
    }
    let mut wrong_track = manual_params.clone();
    wrong_track["track"] = json!(arc);
    assert!(matches!(s.execute(CHECK, &wrong_track), Err(CommandError::NotFound(_))));
    let mut both = manual_params.clone();
    both["profile"] = json!(PROFILE);
    let neither = request(&s);
    assert!(matches!(s.execute(CHECK, &both), Err(CommandError::InvalidParams(_))));
    assert!(matches!(s.execute(CHECK, &neither), Err(CommandError::InvalidParams(_))));
    let technical = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    for invalid in [
        json!({}),
        json!(null),
        json!({"above": null}),
        json!({"above":{"layer":layers[0],"net":nets[0]},"left":{"layer":layers[3],"net":nets[1]}}),
        json!({"above":{"layer":layers[0]}}),
        json!({"above":{"layer":layers[0],"net":nets[0],"extra":true}}),
        json!({"above":{"layer":layers[1],"net":nets[0]}}),
        json!({"above":{"layer":layers[3],"net":nets[0]}}),
        json!({"above":{"layer":technical,"net":nets[0]}}),
        json!({"above":{"layer":Uuid::nil(),"net":nets[0]}}),
        json!({"above":{"layer":Uuid::from_u128(0x2303),"net":nets[0]}}),
        json!({"above":{"layer":layers[0],"net":Uuid::from_u128(0x2304)}}),
        json!({"above":{"layer":layers[0],"net":Uuid::nil()}}),
    ] {
        let params = manual(&s, invalid);
        assert!(matches!(s.execute(CHECK, &params), Err(CommandError::InvalidParams(_))), "{params}");
    }
    let mut stale = manual_params.clone();
    stale["expected_revision"] = json!(s.revision() - 1);
    assert!(matches!(s.execute(CHECK, &stale), Err(CommandError::StaleRevision { .. })));
    assert_eq!(s.revision(), manual_params["expected_revision"].as_u64().unwrap());
    assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// Select the finished-material method while keeping the legacy source parameters identical.
fn finished(s: &Session, signal: Uuid, references: Value) -> Value {
    let mut request = manual(s, references);
    request["track"] = json!(signal);
    request["method"] = json!(Method::FinishedMaterial);
    request
}

/// Build two accepted routed strips with no authored zones; all edits go through shared commands.
fn strip_fixture() -> (Session, [Uuid; 4], [Uuid; 2], Uuid, Uuid) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let board = view(&s).target.board;
    edit(&mut s, INITIALIZE_BOARD_SETUP, json!({"board":board,"copper_layers":4}));
    let layers: [Uuid; 4] = view(&s).setup().unwrap().copper_stack().map(|copper| copper.layer).collect::<Vec<_>>().try_into().unwrap();
    for i in 0..5 {
        edit(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":i*25_400_000,"y_nm":0}));
        let symbol = s.project().unwrap().symbols()[i as usize].id();
        edit(
            &mut s,
            "pcb.place_footprint",
            json!({"board":board,"symbol":symbol,"definition":"header-1x02-254",
            "mapping":{"1":"1","2":"2"},"x_nm":if i == 4 { 16_000_000 } else { 4_000_000+(i%2)*8_000_000 },"y_nm":if i == 4 { 11_000_000 } else { 4_000_000+(i/2)*6_000_000 }}),
        );
    }
    let pins = pins(&s);
    for (a, name) in [(0, "REF_A"), (2, "REF_B")] {
        edit(&mut s, CONNECT_PINS, json!({"from":pins[a],"to":pins[a+1]}));
        let project = s.project().unwrap();
        let at = project.terminal_position(project.symbols()[a].terminals()[0]).unwrap();
        edit(&mut s, "schematic.place_net_label", json!({"style":"local","name":name,"x_nm":at.x_nm,"y_nm":at.y_nm}));
    }
    edit(&mut s, "pcb.initialize_update_baseline", json!({"board":board}));
    let project = s.project().unwrap();
    let nets = [0, 2].map(|i| {
        let component = project.symbols()[i].component;
        project.net_registry.records.iter().find(|record| record.anchors().any(|anchor| anchor.object == component)).unwrap().id
    });
    let outline = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let points = [[0, 0], [20_000_000, 0], [20_000_000, 20_000_000], [0, 20_000_000]].map(|[x_nm, y_nm]| json!({"x_nm":x_nm,"y_nm":y_nm}));
    edit(&mut s, ADD_DRAWING, json!({"board":board,"layer":outline,"points":points,"closed":true}));
    for y in [4_000_000, 10_000_000] {
        edit(
            &mut s,
            ADD_TRACKS,
            json!({"board":board,"layer":layers[1],"width_nm":500_000,"points":[{"x_nm":2_730_000,"y_nm":y},{"x_nm":4_500_000,"y_nm":y}]}),
        );
    }
    edit(
        &mut s,
        ADD_TRACKS,
        json!({"board":board,"layer":layers[0],"width_nm":250_000,"points":[{"x_nm":3_600_000,"y_nm":4_000_000},{"x_nm":4_350_000,"y_nm":4_000_000}]}),
    );
    let tracks = view(&s).tracks();
    let signal = tracks.iter().find(|track| track.layer == layers[0]).unwrap().id;
    let strip = tracks.iter().find(|track| track.layer == layers[1] && track.start.y_nm == 4_000_000).unwrap().id;
    (s, layers, nets, signal, strip)
}

/// Run the exact explicit comparison and require a report from the finished-material method.
fn strip_geometry(s: &mut Session, signal: Uuid, layer: Uuid, net: Uuid) -> Value {
    let params = finished(s, signal, json!({"below":{"layer":layer,"net":net}}));
    let reply = s.execute(CHECK, &params).unwrap();
    let report = &reply["reference_copper"];
    let row = &report["references"][0];
    assert_eq!(report["method"], "finished_material", "{reply}");
    assert_eq!(report["track"], json!(signal));
    assert_eq!(row["reference"], params["references"]["below"]);
    assert_eq!(row["status"], "evaluated", "{reply}");
    assert_eq!(row["geometry"]["method"], "projected_track_capsule_finished_material");
    assert_eq!(row["geometry"]["net_basis"], "accepted_board");
    assert_eq!(row["geometry"]["fill_basis"], "not_required_no_authored_zones");
    row["geometry"].clone()
}

/// Optional attribution may omit an unsupported arc and its inherited strip, but not the
/// already proved deficit or the independently owned foreign pad.
#[test]
fn finished_foreign_arc_cannot_erase_proved_deficit() {
    let (mut s, layers, nets, signal, strip) = strip_fixture();
    let baseline = strip_geometry(&mut s, signal, layers[1], nets[1]);
    assert_eq!(baseline["state"], "uncovered");
    let board = view(&s).target.board;
    let arc = Uuid::from_u128(0x2308);
    let put_arc = |s: &mut Session, layer: Uuid, x: i64, radius: i64| {
        let y = 4_000_000 + radius;
        edit(
            s,
            SET_ARCS,
            json!({"board":board,"arcs":[{"id":arc,"layer":layer,"width_nm":75_000,
            "center":{"x_nm":x,"y_nm":y},"start":{"x_nm":x-radius,"y_nm":y},
            "end":{"x_nm":x,"y_nm":4_000_000},"direction":"clockwise"}]}),
        );
    };
    // Between the all-layer lands: this arc cannot inherit ownership across layers there.
    put_arc(&mut s, layers[2], 4_250_000, 350_000);
    assert_eq!(strip_geometry(&mut s, signal, layers[1], nets[1]), baseline);
    put_arc(&mut s, layers[1], 4_250_000, 350_000);
    let report = strip_geometry(&mut s, signal, layers[1], nets[1]);
    assert_eq!(report["state"], "uncovered");
    assert_eq!(report["projected_bounds_nm"], baseline["projected_bounds_nm"]);
    assert_eq!(report["evidence_truncated"], true);
    let baseline_findings = baseline["findings"].as_array().unwrap();
    assert!(baseline_findings.iter().any(|f| f["kind"] == "wrong_net_copper" && f["object"] == json!(strip)));
    // The cut pad's post-drill edge proof can reach the arc through the same group;
    // retain all findings that do not need the inherited strip's certificate.
    let retained: Vec<_> = baseline_findings.iter().filter(|f| f["object"] != json!(strip)).cloned().collect();
    assert_eq!(report["findings"], json!(retained));

    // Straight-track deletion requires a linear board. Remove the control arc first;
    // then make an arc the required matching material instead of the ordinary strip.
    edit(&mut s, SET_ARCS, json!({"board":board,"arcs":[]}));
    edit(&mut s, crate::board::track::DELETE_TRACKS, json!({"board":board,"tracks":[strip]}));
    edit(
        &mut s,
        SET_ARCS,
        json!({"board":board,"arcs":[{"id":arc,"layer":layers[1],"width_nm":250_000,
        "center":{"x_nm":3_200_000,"y_nm":5_000_000},"start":{"x_nm":3_200_000,"y_nm":4_000_000},
        "end":{"x_nm":4_200_000,"y_nm":5_000_000},"direction":"clockwise"}]}),
    );
    let reply = s.execute(CHECK, &finished(&s, signal, json!({"below":{"layer":layers[1],"net":nets[0]}}))).unwrap();
    let row = &reply["reference_copper"]["references"][0];
    assert_eq!(row["status"], "unavailable", "{row}");
    assert!(row["reason"].as_str().unwrap().contains("circular routed copper"));
}

/// The empty interior of a quarter arc's AABB is not copper. Ignore that arc only
/// when its actual stroke is clear of the entire projection, including the rounded caps.
#[test]
fn finished_excludes_a_disjoint_arc_inside_its_bounding_box() {
    let (mut s, layers, nets) = fixture();
    let board = view(&s).target.board;
    let [front, inner, _, back] = layers;
    let net = nets[0];
    let outline = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let point = |x_nm, y_nm| json!({"x_nm":x_nm,"y_nm":y_nm});
    edit(
        &mut s,
        ADD_DRAWING,
        json!({"board":board,"layer":outline,"closed":true,"points":[point(0,0),point(20_000_000,0),point(20_000_000,20_000_000),point(0,20_000_000)]}),
    );
    edit(
        &mut s,
        ADD_TRACKS,
        json!({"board":board,"layer":front,"width_nm":250_000,"points":[point(6_000_000,6_000_000),point(7_000_000,6_000_000)]}),
    );
    let signal = view(&s).tracks().iter().find(|track| track.layer == front).unwrap().id;
    let p = s.project().unwrap();
    let target = json!({"kind":"persistent","project":p.id,"scope":p.net_scope(),"net":net});
    edit(
        &mut s,
        "pcb.add_via",
        json!({"board":board,"at":point(5_000_000,15_000_000),"target":target,"via_diameter_nm":600_000,"via_drill_nm":300_000}),
    );
    let check = |s: &mut Session, method| {
        let mut params = finished(s, signal, json!({"below":{"layer":inner,"net":net}}));
        params["method"] = json!(method);
        s.execute(CHECK, &params).unwrap()["reference_copper"]["references"][0].clone()
    };
    let expected = check(&mut s, Method::FinishedMaterial);
    let zone_only = check(&mut s, Method::ZoneFill);
    assert_eq!(expected["geometry"]["state"], "uncovered", "{expected}");
    let [missing] = expected["geometry"]["findings"].as_array().unwrap().as_slice() else { panic!("only a single deficit: {expected}") };
    assert_eq!(missing["bounds_nm"], json!([5_875_000., 5_875_000., 7_125_000., 6_125_000.]));
    let area = 1_000_000. * 250_000. + std::f64::consts::PI * 125_000_f64.powi(2);
    assert!((missing["area_nm2"].as_f64().unwrap() - area).abs() < 5_000.);
    let put_arc = |s: &mut Session, layer, center, start, end| {
        edit(
            s,
            SET_ARCS,
            json!({"board":board,"arcs":[{"id":Uuid::from_u128(0x2343),"layer":layer,"width_nm":250_000,"direction":"counterclockwise","center":center,"start":start,"end":end}]}),
        );
    };
    let quarter = |s: &mut Session, layer| put_arc(s, layer, point(5_000_000, 5_000_000), point(5_000_000, 15_000_000), point(15_000_000, 5_000_000));
    quarter(&mut s, inner);
    assert_eq!(check(&mut s, Method::ZoneFill), zone_only);
    assert_eq!(check(&mut s, Method::FinishedMaterial), expected);
    quarter(&mut s, back);
    assert_eq!(check(&mut s, Method::FinishedMaterial), expected);

    // The nominal circle comes within 1 nm of external tangency to the left cap.
    // Moving only the authored endpoint outward by that permitted 1 nm closes the gap.
    edit(&mut s, SET_ARCS, json!({"board":board,"arcs":[]}));
    let center = point(3_750_000, 6_000_000);
    let start = point(3_750_000, 7_999_999);
    edit(&mut s, "pcb.add_via", json!({"board":board,"at":start,"target":target,"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    put_arc(&mut s, inner, center.clone(), start.clone(), point(5_749_999, 6_000_000));
    assert_eq!(check(&mut s, Method::FinishedMaterial), expected);
    put_arc(&mut s, inner, center, start, point(5_750_000, 6_000_000));
    let tangent = check(&mut s, Method::FinishedMaterial);
    assert_eq!(tangent["status"], "unavailable", "{tangent}");
    assert!(tangent["reason"].as_str().unwrap().contains("circular routed copper"));
    s.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(check(&mut s, Method::FinishedMaterial), expected);
}

/// A deferred retained zone and independently seeded strip can jointly prove coverage even
/// with overlapping circular copper. A bore remains a deficit after proving its surroundings,
/// but it cannot resolve a separate gap that might depend on the arc.
#[test]
fn finished_mixed_coverage_distinguishes_redundant_and_required_arc() {
    let (mut s, layers, nets, _, _) = strip_fixture();
    let board = view(&s).target.board;
    let [front, l2, ..] = layers;
    let net = nets[0];
    let project = s.project().unwrap();
    let target = json!({"kind":"persistent","project":project.id,"scope":project.net_scope(),"net":net});
    let point = |x_nm: i64, y_nm: i64| json!({"x_nm":x_nm,"y_nm":y_nm});
    let y = 16_000_000;
    for (layer, start, end, width) in [(front, 6_000_000, 10_000_000, 250_000), (l2, 9_000_000, 10_800_000, 500_000)] {
        edit(&mut s, ADD_TRACKS, json!({"board":board,"layer":layer,"width_nm":width,"points":[point(start,y),point(end,y)]}));
    }
    let signal = view(&s).tracks().iter().find(|track| track.layer == front && track.start.y_nm == y).unwrap().id;
    // The through bores are outside the projection; each via seeds only its own routed copper.
    for x in [5_000_000, 10_800_000] {
        edit(&mut s, "pcb.add_via", json!({"board":board,"at":point(x,y),"via_diameter_nm":600_000,"via_drill_nm":300_000,"target":target}));
    }
    let rectangle = |left, right| [point(left, 15_500_000), point(right, 15_500_000), point(right, 16_500_000), point(left, 16_500_000)];
    edit(
        &mut s,
        ADD_ZONE,
        json!({"board":board,"layer":l2,"target":target,"points":rectangle(5_600_000,9_100_000),
        "options":Options{connection:Connection::Solid,..Options::default()}}),
    );
    let zone = view(&s).zones()[0].id;
    let set_zone = |s: &mut Session, left, right| edit(s, SET_ZONE, json!({"board":board,"zone":zone,"points":rectangle(left,right)}));
    let check = |s: &mut Session| {
        let fill_status = s.execute("pcb.refill_zones", &json!({"board":board})).unwrap();
        assert_eq!(fill_status["zone_fill"]["result"]["state"], "ready", "{fill_status:#}");
        let (generation, _) = view(s).completed_zone_fill().unwrap();
        let params = finished(s, signal, json!({"below":{"layer":l2,"net":net}}));
        let run = |s: &mut Session, params: &Value| {
            let reply = s.execute(CHECK, params).unwrap();
            let report = &reply["reference_copper"];
            assert_eq!(reply["revision"], params["expected_revision"], "{reply:#}");
            assert_eq!(report["track"], json!(signal), "{report:#}");
            assert_eq!(report["fill_generation"], generation, "{report:#}");
            let rows = report["references"].as_array().unwrap();
            assert_eq!(rows.len(), 1, "{report:#}");
            assert_eq!(rows[0]["reference"], params["references"]["below"], "{report:#}");
            rows[0].clone()
        };
        let finished = run(s, &params);
        let mut zone_params = params;
        zone_params["method"] = json!(Method::ZoneFill);
        let zone = run(s, &zone_params);
        assert_eq!(zone["status"], "evaluated", "{zone:#}");
        assert_eq!(zone["geometry"]["method"], "projected_track_capsule_zone_fill", "{zone:#}");
        (finished, zone["geometry"].clone())
    };
    let evaluated = |row: &Value, state| {
        assert_eq!(row["status"], "evaluated", "{row:#}");
        assert_eq!(row["geometry"]["method"], "projected_track_capsule_finished_material", "{row:#}");
        assert_eq!(row["geometry"]["net_basis"], "accepted_board", "{row:#}");
        assert_eq!(row["geometry"]["fill_basis"], "ready", "{row:#}");
        assert_eq!(row["geometry"]["state"], state, "{row:#}");
    };
    let (no_arc, zone_only) = check(&mut s);
    assert_eq!(zone_only["state"], "uncovered", "{zone_only:#}");
    evaluated(&no_arc, "covered");
    assert_eq!(no_arc["geometry"]["findings"], json!([]));

    // Shifting only the left edge exposes the signal's left cap; no ordinary strip reaches it.
    set_zone(&mut s, 6_100_000, 9_100_000);
    let (left_gap, _) = check(&mut s);
    evaluated(&left_gap, "uncovered");
    let findings = left_gap["geometry"]["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{left_gap:#}");
    assert_eq!(findings[0]["kind"], "missing_expected", "{left_gap:#}");
    assert!((findings[0]["bounds_nm"][2].as_f64().unwrap() - 6_100_000.).abs() <= 1., "{left_gap:#}");

    // This 0.7 mm stroke overlaps the projection and reaches the missing cap. Add it last
    // because straight route commands require a linear board.
    let arc = json!({"id":Uuid::from_u128(0x2309),"layer":l2,"width_nm":700_000,
        "center":point(5_000_000,19_000_000),"start":point(5_000_000,y),"end":point(8_000_000,19_000_000),"direction":"clockwise"});
    let add_arc = |s: &mut Session| edit(s, SET_ARCS, json!({"board":board,"arcs":[arc]}));
    let set_zone_with_arc = |s: &mut Session, left, right| {
        // Existing zone edits require a linear board. Restore the same arc after editing.
        edit(s, SET_ARCS, json!({"board":board,"arcs":[]}));
        set_zone(s, left, right);
        add_arc(s);
    };
    add_arc(&mut s);
    let (required, shifted_zone_only) = check(&mut s);
    assert_eq!(shifted_zone_only["state"], "uncovered", "{shifted_zone_only:#}");
    assert_eq!(required["status"], "unavailable", "{required:#}");
    assert!(required["reason"].as_str().unwrap().contains("circular routed copper"), "{required:#}");
    assert!(required.get("geometry").is_none(), "{required:#}");

    // An enclosing zone covers before ordinary processing. Restore the partial zone next to
    // exercise the case where neither the retained zone nor the straight strip suffices alone.
    set_zone_with_arc(&mut s, 5_600_000, 10_400_000);
    let (enclosing, enclosing_zone_only) = check(&mut s);
    assert_eq!(enclosing_zone_only["state"], "covered", "{enclosing_zone_only:#}");
    evaluated(&enclosing, "covered");
    set_zone_with_arc(&mut s, 5_600_000, 9_100_000);
    let (redundant, redundant_zone_only) = check(&mut s);
    assert_eq!(redundant_zone_only["state"], "uncovered", "{redundant_zone_only:#}");
    assert_eq!(redundant, no_arc, "Adding a redundant overlapping arc must not erase the supported proof.");

    // Leave a gap beyond x=8.6 mm, clear of the full arc envelope ending at x=8.35 mm.
    set_zone_with_arc(&mut s, 5_600_000, 8_600_000);
    let (remote_gap, _) = check(&mut s);
    evaluated(&remote_gap, "uncovered");
    let findings = remote_gap["geometry"]["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{remote_gap:#}");
    assert_eq!(findings[0]["kind"], "missing_expected", "{remote_gap:#}");
    assert!(findings[0]["bounds_nm"][0].as_f64().unwrap() > 8_350_000., "{remote_gap:#}");

    // A same-net bore through the actual projection and circular stroke is a physical deficit
    // even when supported copper still proves the entire surviving projection. Its land starts
    // at x=6.16 mm, so it cannot cover the separate x<6.10 mm cap in the final control.
    edit(&mut s, SET_ARCS, json!({"board":board,"arcs":[]}));
    set_zone(&mut s, 5_600_000, 9_100_000);
    let bore_x = 6_400_000;
    edit(&mut s, "pcb.add_via", json!({"board":board,"at":point(bore_x,y),"via_diameter_nm":480_000,"via_drill_nm":180_000,"target":target}));
    let via = view(&s).vias().iter().find(|via| via.at.x_nm == bore_x && via.at.y_nm == y).unwrap().id;
    let (bore_only, _) = check(&mut s);
    evaluated(&bore_only, "uncovered");
    let findings = bore_only["geometry"]["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 2, "{bore_only:#}");
    let bore = findings.iter().find(|finding| finding["kind"] == "drill_opening").unwrap();
    let missing = findings.iter().find(|finding| finding["kind"] == "missing_expected").unwrap();
    assert_eq!(bore["object"], json!(via));
    assert_eq!(bore["bounds_nm"], json!([6_310_000., 15_910_000., 6_490_000., 16_090_000.]));
    let exact_area = std::f64::consts::PI * 90_000_f64.powi(2);
    assert!((bore["area_nm2"].as_f64().unwrap() - exact_area).abs() < 5_000., "{bore:#}");
    assert_eq!(missing["bounds_nm"], bore["bounds_nm"]);
    assert_eq!(missing["area_nm2"], bore["area_nm2"]);

    add_arc(&mut s);
    let (bore_with_arc, _) = check(&mut s);
    assert_eq!(bore_with_arc, bore_only, "The arc cannot fill the physical bore or erase its proved finding.");
    edit(&mut s, SET_ARCS, json!({"board":board,"arcs":[]}));
    set_zone(&mut s, 6_100_000, 9_100_000);
    let (bore_and_clear_cap, _) = check(&mut s);
    evaluated(&bore_and_clear_cap, "uncovered");
    let findings = bore_and_clear_cap["geometry"]["findings"].as_array().unwrap();
    let mut expected = bore_only["geometry"]["findings"].as_array().unwrap().clone();
    expected.push(left_gap["geometry"]["findings"][0].clone());
    assert_eq!(findings, &expected, "The physical drill and the ordinary copper gap are independent.");

    add_arc(&mut s);
    let (bore_and_uncertain_cap, _) = check(&mut s);
    assert_eq!(bore_and_uncertain_cap, required, "The physical bore does not resolve the separate unsupported gap.");
}

/// A retained island that alone covers the actual capsule needs no ordinary material proof.
/// The diagonal's wide box contains thousands of tracks that cannot change that verdict.
#[test]
fn finished_covering_zone_does_not_spend_budget_on_box_only_tracks() {
    let (mut s, layers, nets) = fixture();
    let board = view(&s).target.board;
    let outline = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let point = |x_nm, y_nm| json!({"x_nm":x_nm,"y_nm":y_nm});
    let rect = |lo, hi| [point(lo, lo), point(hi, lo), point(hi, hi), point(lo, hi)];
    edit(&mut s, ADD_DRAWING, json!({"board":board,"layer":outline,"points":rect(-2_000_000,20_000_000),"closed":true}));
    edit(
        &mut s,
        ADD_TRACKS,
        json!({"board":board,"layer":layers[1],"width_nm":250_000,"points":[point(2_000_000,2_000_000),point(18_000_000,18_000_000)]}),
    );
    let signal = view(&s).tracks().iter().find(|track| track.start.y_nm != 0).unwrap().id;
    // A belt around the diagonal. The nearest dense copper is over 6 mm from the
    // capsule and outside this belt, even though its AABB is wholly in the capsule's box.
    let points = [point(1_000_000, 0), point(19_400_000, 18_400_000), point(18_400_000, 19_400_000), point(0, 1_000_000)];
    edit(
        &mut s,
        ADD_ZONE,
        json!({"board":board,"layer":layers[2],"net":nets[0],"points":points,"options":Options{connection:Connection::Solid,..Options::default()}}),
    );
    let check = |s: &mut Session| {
        let fill = s.execute("pcb.refill_zones", &json!({"board":board})).unwrap();
        assert_eq!(fill["zone_fill"]["result"]["state"], "ready", "{fill}");
        let request = finished(s, signal, json!({"below":{"layer":layers[2],"net":nets[0]}}));
        let mut zone_only = request.clone();
        zone_only["method"] = json!(Method::ZoneFill);
        let zone = s.execute(CHECK, &zone_only).unwrap();
        assert_eq!(zone["reference_copper"]["references"][0]["geometry"]["state"], "covered", "{zone}");
        let result = s.execute(CHECK, &request).unwrap();
        result["reference_copper"]["references"][0].clone()
    };
    let baseline = check(&mut s);
    assert_eq!(baseline["geometry"]["state"], "covered", "{baseline}");
    // Give the serpentine the expected net so fill need not subtract thousands of remote
    // foreign clearances. Its single drill is also in the far corner, away from the capsule.
    let project = s.project().unwrap();
    let target = json!({"kind":"persistent","project":project.id,"scope":project.net_scope(),"net":nets[0]});
    let origin = point(2_500_000, 15_000_000);
    edit(&mut s, "pcb.add_via", json!({"board":board,"at":origin,"via_diameter_nm":600_000,"via_drill_nm":300_000,"target":target}));
    assert_eq!(check(&mut s), baseline, "the remote drill does not cut the projection");
    let mut last = origin;
    let first_x = 2_500_000;
    let last_x = first_x + 255 * 15_000;
    for row in 0..17 {
        let y = 15_000_000 + row * 150_000;
        let route = |col| point(if row % 2 == 0 { first_x + col * 15_000 } else { last_x - col * 15_000 }, y + (col % 2) * 1_000);
        if row != 0 {
            edit(&mut s, ADD_TRACKS, json!({"board":board,"layer":layers[2],"width_nm":20_000,"points":[last,route(0)]}));
        }
        let points: Vec<_> = (0..=255).map(route).collect();
        last = points[255].clone();
        edit(&mut s, ADD_TRACKS, json!({"board":board,"layer":layers[2],"width_nm":20_000,"points":points}));
    }
    assert_eq!(view(&s).tracks().iter().filter(|t| t.layer == layers[2]).count(), 4_351);
    assert_eq!(view(&s).vias().len(), 1);
    assert_eq!(check(&mut s), baseline, "only box-overlapping ordinary copper was added");

    // Now split the same belt into two overlapping retained zones. Neither envelope
    // encloses the whole track, but their exact union still covers the projection.
    let first_zone = view(&s).zones()[0].id;
    let second_half =
        |start| [point(start + 1_000_000, start), point(19_400_000, 18_400_000), point(18_400_000, 19_400_000), point(start, start + 1_000_000)];
    let first_half = [point(1_000_000, 0), point(11_500_000, 10_500_000), point(10_500_000, 11_500_000), point(0, 1_000_000)];
    edit(&mut s, SET_ZONE, json!({"board":board,"zone":first_zone,"points":first_half}));
    edit(
        &mut s,
        ADD_ZONE,
        json!({"board":board,"layer":layers[2],"net":nets[0],"points":second_half(10_000_000),"options":Options{connection:Connection::Solid,..Options::default()}}),
    );
    let second_zone = view(&s).zones().iter().find(|zone| zone.id != first_zone).unwrap().id;
    assert_eq!(check(&mut s), baseline, "two retained pieces cover the same capsule despite the dense ordinary candidates");

    // If that bounded alternative leaves material unaccounted for, the ordinary
    // search did not finish: do not conclude a gap merely from the pours.
    edit(&mut s, SET_ZONE, json!({"board":board,"zone":second_zone,"points":second_half(11_500_000)}));
    let fill = s.execute("pcb.refill_zones", &json!({"board":board})).unwrap();
    assert_eq!(fill["zone_fill"]["result"]["state"], "ready", "{fill}");
    let request = finished(&s, signal, json!({"below":{"layer":layers[2],"net":nets[0]}}));
    let result = s.execute(CHECK, &request).unwrap();
    assert_eq!(result["reference_copper"]["references"][0]["geometry"]["state"], "incomplete", "{result}");
    assert_eq!(result["reference_copper"]["references"][0]["geometry"]["findings"], json!([]));
    edit(&mut s, SET_ZONE, json!({"board":board,"zone":second_zone,"points":second_half(10_000_000)}));

    // The same covering retained fill cannot patch a real plated circular bore placed exactly
    // on the diagonal; the 90 µm radius is strictly inside the 125 µm capsule radius.
    let center = point(10_000_000, 10_000_000);
    edit(&mut s, "pcb.add_via", json!({"board":board,"at":center,"via_diameter_nm":480_000,"via_drill_nm":180_000,"target":target}));
    let bore = view(&s).vias().iter().find(|via| via.at.x_nm == 10_000_000).unwrap().id;
    let cut = check(&mut s);
    assert_eq!(cut["geometry"]["state"], "uncovered", "{cut}");
    let findings = cut["geometry"]["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 2, "{cut}");
    let opening = findings.iter().find(|finding| finding["kind"] == "drill_opening").unwrap();
    let missing = findings.iter().find(|finding| finding["kind"] == "missing_expected").unwrap();
    assert_eq!(opening["object"], json!(bore));
    for (actual, nominal) in opening["bounds_nm"].as_array().unwrap().iter().zip([9_910_000., 9_910_000., 10_090_000., 10_090_000.]) {
        assert!((actual.as_f64().unwrap() - nominal).abs() <= 1., "{opening}");
    }
    assert!((opening["area_nm2"].as_f64().unwrap() - std::f64::consts::PI * 90_000_f64.powi(2)).abs() < 5_000.);
    assert_eq!(missing["bounds_nm"], opening["bounds_nm"]);
    assert_eq!(missing["area_nm2"], opening["area_nm2"]);

    // Open the seam again with the independently measured bore still present at a
    // different point. Exhaustion must not erase its exact proof or invent another.
    edit(&mut s, SET_ZONE, json!({"board":board,"zone":second_zone,"points":second_half(11_500_000)}));
    let fill = s.execute("pcb.refill_zones", &json!({"board":board})).unwrap();
    assert_eq!(fill["zone_fill"]["result"]["state"], "ready", "{fill}");
    let request = finished(&s, signal, json!({"below":{"layer":layers[2],"net":nets[0]}}));
    let result = s.execute(CHECK, &request).unwrap();
    let row = &result["reference_copper"]["references"][0];
    assert_eq!(row["geometry"]["state"], "incomplete", "{row}");
    assert_eq!(row["geometry"]["findings"], json!([opening]), "the bore is proved, not the seam");
    assert_eq!(row["geometry"]["matching"], json!([]));
    assert_eq!(row["geometry"]["evidence_truncated"], false);
    assert_eq!(row["geometry"]["fill_basis"], "ready");
    assert_eq!(row["geometry"]["net_basis"], cut["geometry"]["net_basis"]);
    assert_eq!(result["reference_copper"]["fill_generation"], view(&s).completed_zone_fill().unwrap().0);
    assert_eq!(row["reference"], cut["reference"]);
    let mut canceled = s.reference_check_job(&request).unwrap();
    assert!(canceled.step());
    assert_eq!(canceled.progress().completed, 1);
    canceled.cancellation().store(true, std::sync::atomic::Ordering::Release);
    assert!(canceled.take_report().is_none(), "cancellation must suppress even proved physical findings");
    s.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(check(&mut s), cut);
}

/// Adding only reachable ordinary copper outside the projected track must not exhaust the
/// mechanical-cut check of an unchanged local track when no mechanical opening was added.
#[test]
fn finished_long_strip_does_not_spend_budget_on_nonmechanical_neighbors() {
    let (mut s, layers, nets, signal, _) = strip_fixture();
    let baseline = strip_geometry(&mut s, signal, layers[1], nets[0]);
    assert_eq!(baseline["state"], "covered");
    let board = view(&s).target.board;
    // Turn away from the neighboring unassigned through-hole land before extending. The
    // extension preserves accepted intent and introduces no bore or mechanical object.
    edit(
        &mut s,
        ADD_TRACKS,
        json!({"board":board,"layer":layers[1],"width_nm":150_000,"points":[{"x_nm":4_500_000,"y_nm":4_000_000},{"x_nm":4_500_000,"y_nm":2_500_000}]}),
    );
    for start in (0..1_275).step_by(255) {
        let points: Vec<_> = (start..=start + 255).map(|i| json!({"x_nm":4_500_000+i as i64*10_000,"y_nm":2_500_000+(i%2) as i64*1_000})).collect();
        edit(&mut s, ADD_TRACKS, json!({"board":board,"layer":layers[1],"width_nm":150_000,"points":points}));
    }
    assert!(view(&s).tracks().len() > 1_270);
    assert_eq!(strip_geometry(&mut s, signal, layers[1], nets[0]), baseline);
}

/// Cold material preparation must sample during contact work, not only before and after it.
/// Use legal command-authored tracks and deterministic cancellation without timing a thread.
#[test]
fn finished_cold_geometry_samples_during_contacts() {
    let (mut s, layers, _, _, _) = strip_fixture();
    let points: Vec<_> = (0..=180).map(|i| json!({"x_nm":1_000_000+i*80_000,"y_nm":8_000_000})).collect();
    edit(&mut s, ADD_TRACKS, json!({"layer":layers[2],"width_nm":20_000,"points":points}));
    let board = view(&s);
    let samples = std::cell::Cell::new(0);
    let error = BoardGeometry::cancellable_physical_islands(board, &|| {
        let n = samples.get() + 1;
        samples.set(n);
        if n == 5 { Err("Canceled during bounded contact scanning".into()) } else { Ok(()) }
    })
    .err()
    .unwrap();
    assert_eq!(error, "Canceled during bounded contact scanning");
    assert_eq!(samples.get(), 5);
    let cancellable = BoardGeometry::cancellable_physical_islands(board, &|| Ok(())).unwrap();
    let (ordinary, _, _) = BoardGeometry::try_with_physical_islands(board).unwrap();
    assert_eq!(cancellable.members, ordinary.members);
}

/// Native ordinary copper without zones can cover a strip; a genuine bore defeats that result
/// even on the same net. The old method remains zone-only and the new analysis does not pour.
#[test]
fn finished_strip_uses_accepted_copper_and_subtracts_a_same_net_bore() {
    let (mut s, layers, nets, signal, strip) = strip_fixture();
    let board = view(&s).target.board;
    let request = finished(&s, signal, json!({"below":{"layer":layers[1],"net":nets[0]}}));
    let mut zone_only = request.clone();
    zone_only["method"] = json!(Method::ZoneFill);
    let historic = s.execute(CHECK, &zone_only).unwrap();
    assert!(historic["reference_copper"].get("method").is_none());
    assert_eq!(historic["reference_copper"]["references"][0]["geometry"]["method"], "projected_track_capsule_no_authored_zones");
    assert_eq!(strip_geometry(&mut s, signal, layers[1], nets[0])["state"], "covered");
    let foreign = strip_geometry(&mut s, signal, layers[1], nets[1]);
    assert_eq!(foreign["state"], "uncovered");
    assert!(
        foreign["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["kind"] == "wrong_net_copper" && f["net"] == json!(nets[0]) && f["object"] == json!(strip))
    );
    // Same-net bore at the center of the signal capsule; via insertion remains a validated edit.
    edit(&mut s, "pcb.add_via", json!({"board":board,"at":{"x_nm":3_850_000,"y_nm":4_000_000},"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    let via = view(&s).vias()[0].id;
    let before = s.snapshot().unwrap();
    let geometry = strip_geometry(&mut s, signal, layers[1], nets[0]);
    assert_eq!(geometry["state"], "uncovered", "{geometry}");
    let cuts = geometry["findings"].as_array().unwrap();
    let bore = cuts.iter().find(|f| f["kind"] == "drill_opening").unwrap();
    assert_eq!(bore["object"], json!(via));
    assert!(cuts.iter().any(|f| f["kind"] == "missing_expected" && f["bounds_nm"] == bore["bounds_nm"]));
    // A through bore can also sever the narrower modeled signal track in this group. Any
    // resulting uncertainty cannot erase or change the independently measured drill witness.
    assert!(!cuts.iter().any(|f| f["kind"] == "wrong_net_copper"));
    let exact = 2. * (125_000_f64 * (150_000_f64.powi(2) - 125_000_f64.powi(2)).sqrt() + 150_000_f64.powi(2) * (125_000_f64 / 150_000_f64).asin());
    assert!((bore["area_nm2"].as_f64().unwrap() - exact).abs() < 5_000., "{bore}");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert!(view(&s).filled_zones().is_none());
}

/// An active merged schematic UUID cannot authenticate copper on either retained board net.
/// Scope remains accepted through a pending update and changes only on reviewed Apply.
#[test]
fn finished_strip_requires_reviewed_acceptance_for_merged_net() {
    let (mut s, layers, nets, signal, strip) = strip_fixture();
    let pins = pins(&s);
    edit(&mut s, CONNECT_PINS, json!({"from":pins[1],"to":pins[2]}));
    let merged = s
        .project()
        .unwrap()
        .net_registry
        .records
        .iter()
        .find(|record| view(&s).zone_net_state(record.id) == "active" && !nets.contains(&record.id))
        .unwrap()
        .id;
    let geometry = strip_geometry(&mut s, signal, layers[1], merged);
    assert_eq!(geometry["state"], "uncovered");
    assert!(geometry["findings"].as_array().unwrap().iter().any(|f| f["kind"] == "unresolved_copper" && f["object"] == json!(strip)));
    assert!(!geometry["findings"].as_array().unwrap().iter().any(|f| f["kind"] == "wrong_net_copper"));
    let board = view(&s).target.board;
    let plan = s.execute("pcb.preview_update", &json!({"board":board,"expected_revision":s.revision()})).unwrap();
    edit(&mut s, "pcb.apply_update", json!({"board":board,"plan_token":plan["board_update_preview"]["plan_token"]}));
    assert_eq!(strip_geometry(&mut s, signal, layers[1], merged)["state"], "covered");
    assert!(view(&s).filled_zones().is_none());
}

/// A closed outer contour does not excuse an open or crossing stock path. Legacy zone-fill
/// evidence may still be evaluated, but the finished method must reject the ambiguous input.
#[test]
fn finished_stock_rejects_unresolved_outline() {
    for closed in [false, true] {
        let (mut s, layers, nets, signal, _) = strip_fixture();
        let board = view(&s).target.board;
        let outline = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let points = if closed {
            [[6_000_000, -500_000], [7_000_000, -500_000], [7_000_000, 5_000_000], [6_000_000, 5_000_000]].as_slice()
        } else {
            [[6_000_000, 3_000_000], [6_000_000, 5_000_000]].as_slice()
        };
        let points: Vec<_> = points.iter().map(|[x_nm, y_nm]| json!({"x_nm":x_nm,"y_nm":y_nm})).collect();
        edit(&mut s, ADD_DRAWING, json!({"board":board,"layer":outline,"points":points,"closed":closed}));
        let request = finished(&s, signal, json!({"below":{"layer":layers[1],"net":nets[0]}}));
        let reply = s.execute(CHECK, &request).unwrap();
        let row = &reply["reference_copper"]["references"][0];
        assert_eq!(row["status"], "unavailable", "{row}");
        assert!(row["reason"].as_str().unwrap().contains(if closed { "touching or crossing" } else { "open paths" }), "{row}");
    }
}

/// A retained explicit assignment can seed an ordinary group only when its selected UUID is
/// not pending review. Use a physically isolated strip and a via outside the projection, so
/// neither accepted pads nor the drill could independently prevent an erroneous covered verdict.
#[test]
fn finished_split_survivor_via_does_not_prove_unreviewed_ownership() {
    let (mut s, layers, nets, _, _) = strip_fixture();
    let board = view(&s).target.board;
    let target = |s: &Session, net| {
        let p = s.project().unwrap();
        json!({"kind":"persistent","project":p.id,"scope":p.net_scope(),"net":net})
    };
    // Add another terminal to REF_A, then accept the complete three-pin group before making the split.
    let pins = pins(&s);
    let join_before: std::collections::BTreeSet<_> = s.project().unwrap().wires().iter().map(|wire| wire.id()).collect();
    edit(&mut s, CONNECT_PINS, json!({"from":pins[1],"to":pins[4]}));
    let new_wire = s.project().unwrap().wires().iter().find(|wire| !join_before.contains(&wire.id())).unwrap().id();
    let plan = s.execute("pcb.preview_update", &json!({"board":board,"expected_revision":s.revision()})).unwrap();
    edit(&mut s, "pcb.apply_update", json!({"board":board,"plan_token":plan["board_update_preview"]["plan_token"]}));
    let y = 16_000_000;
    edit(
        &mut s,
        ADD_TRACKS,
        json!({"board":board,"layer":layers[1],"width_nm":500_000,"points":[{"x_nm":4_000_000,"y_nm":y},{"x_nm":12_000_000,"y_nm":y}]}),
    );
    edit(
        &mut s,
        ADD_TRACKS,
        json!({"board":board,"layer":layers[0],"width_nm":250_000,"points":[{"x_nm":6_000_000,"y_nm":y},{"x_nm":10_000_000,"y_nm":y}]}),
    );
    let signal = view(&s).tracks().iter().find(|track| track.layer == layers[0] && track.start.y_nm == y).unwrap().id;
    let via_net = target(&s, nets[0]);
    edit(
        &mut s,
        "pcb.add_via",
        json!({"board":board,"at":{"x_nm":4_000_000,"y_nm":y},"via_diameter_nm":600_000,"via_drill_nm":300_000,"target":via_net}),
    );
    assert_eq!(strip_geometry(&mut s, signal, layers[1], nets[0])["state"], "covered");
    edit(&mut s, crate::DELETE_WIRE, json!({"wire":new_wire}));
    assert_eq!(view(&s).zone_net_state(nets[0]), "active");
    let memberships = s.project().unwrap().accepted_net_memberships();
    assert!(memberships.pending.contains(&memberships.ids[&nets[0]]));
    assert_eq!(strip_geometry(&mut s, signal, layers[1], nets[0])["state"], "uncovered");
}

/// On a reviewed board, an explicitly assigned via on a named schematic-only net cannot
/// lend accepted-board authority to an ordinary strip until the board accepts a real terminal.
#[test]
fn finished_named_net_without_accepted_terminal_cannot_seed_strip() {
    let (mut s, layers, _, _, _) = strip_fixture();
    let board = view(&s).target.board;
    edit(&mut s, crate::net_labels::ADD, json!({"name":"DISPOSABLE_REF","style":"local","x_nm":-20_320_000,"y_nm":0}));
    let project = s.project().unwrap();
    let new_net = project.inspect_net_registry().unwrap()["nets"].as_array().unwrap().iter().find(|entry| entry["name"] == "DISPOSABLE_REF").unwrap()
        ["id"]
        .clone();
    let net: Uuid = serde_json::from_value(new_net).unwrap();
    let target = json!({"kind":"persistent","project":project.id,"scope":project.net_scope(),"net":net});
    let y = 16_000_000;
    for (layer, width_nm, start, end) in [(layers[1], 500_000, 4_000_000, 12_000_000), (layers[0], 250_000, 6_000_000, 10_000_000)] {
        edit(&mut s, ADD_TRACKS, json!({"board":board,"layer":layer,"width_nm":width_nm,"points":[{"x_nm":start,"y_nm":y},{"x_nm":end,"y_nm":y}]}));
    }
    edit(
        &mut s,
        "pcb.add_via",
        json!({"board":board,"at":{"x_nm":4_000_000,"y_nm":y},"via_diameter_nm":600_000,"via_drill_nm":300_000,"target":target}),
    );
    let signal = view(&s).tracks().iter().find(|track| track.layer == layers[0] && track.start.y_nm == y).unwrap().id;
    let geometry = strip_geometry(&mut s, signal, layers[1], net);
    assert_eq!(geometry["state"], "uncovered", "{geometry}");
    assert!(geometry["findings"].as_array().unwrap().iter().any(|f| f["kind"] == "unresolved_copper"));
}

/// Intersecting through bores may alter a plated join which the planar check cannot prove,
/// even though both are distant from the selected projection.
#[test]
fn finished_overlapping_through_bores_do_not_prove_inherited_owner() {
    let (mut s, layers, nets, signal, strip) = strip_fixture();
    let board = view(&s).target.board;
    assert_eq!(strip_geometry(&mut s, signal, layers[1], nets[0])["state"], "covered");
    // The pad centered at 2.730 mm with an existing through bore gives the strip its only
    // accepted owner. A same-net via overlaps that bore away from the signal projection.
    edit(&mut s, "pcb.add_via", json!({"board":board,"at":{"x_nm":3_100_000,"y_nm":4_000_000},"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    let geometry = strip_geometry(&mut s, signal, layers[1], nets[0]);
    assert_eq!(geometry["state"], "uncovered", "{geometry}");
    let findings = geometry["findings"].as_array().unwrap();
    assert!(findings.iter().any(|f| f["kind"] == "unresolved_copper" && f["object"] == json!(strip)));
    assert!(!findings.iter().any(|f| f["kind"] == "drill_opening" || f["kind"] == "wrong_net_copper"));
}

/// A cutout away from the requested capsule can still sever its inherited conductor.
/// The affected strip is not proven same-net or wrong-net, and the local sample is in stock.
#[test]
fn finished_remote_cutout_revokes_inherited_strip_ownership() {
    let (mut s, layers, nets, signal, strip) = strip_fixture();
    assert_eq!(strip_geometry(&mut s, signal, layers[1], nets[0])["state"], "covered");
    let board = view(&s).target.board;
    let outline = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let points = [[3_320_000, 3_400_000], [3_420_000, 3_400_000], [3_420_000, 4_600_000], [3_320_000, 4_600_000]]
        .map(|[x_nm, y_nm]| json!({"x_nm":x_nm,"y_nm":y_nm}));
    edit(&mut s, ADD_DRAWING, json!({"board":board,"layer":outline,"points":points,"closed":true}));
    let geometry = strip_geometry(&mut s, signal, layers[1], nets[0]);
    assert_eq!(geometry["state"], "uncovered", "{geometry}");
    let findings = geometry["findings"].as_array().unwrap();
    assert!(findings.iter().any(|f| f["kind"] == "unresolved_copper" && f["object"] == json!(strip)));
    assert!(!findings.iter().any(|f| f["kind"] == "outside_stock" || f["kind"] == "wrong_net_copper"));
}

/// Saved defaults, profiles and reviewed generation are declarations, not copper semantics.
/// Stripping every saved binding and re-pouring leaves the authored zone record untouched and
/// reproduces the profile-driven verdict row exactly through a plain manual comparison.
#[test]
fn ordinary_zones_reproduce_generated_reference_artwork_and_verdicts() {
    use crate::board::plane_zone::{APPLY_PLANE_ZONE, PREVIEW_PLANE_ZONE};

    let (mut s, layers, nets) = fixture();
    add_stock(&mut s);
    let target = view(&s).target;
    let setup = view(&s).setup().unwrap().clone();
    let below = json!({"layer":layers[3],"net":nets[0]});
    let mapping = json!({"signal_layer":layers[1],"below":below});
    edit(
        &mut s,
        SET_BOARD_SETUP,
        json!({"setup":setup,"reference_intent":{
            "plane_defaults":[{"layer":layers[3],"net":nets[0]}],
            "profiles":[{"id":PROFILE,"name":"Below","signals":[mapping]}]}}),
    );
    let mut args = json!({"board":target.board,"layer":layers[3],"expected_revision":s.revision(),
        "options":serde_json::to_value(Options { connection: Connection::Solid, ..Options::default() }).unwrap()});
    let review = s.execute(PREVIEW_PLANE_ZONE, &args).unwrap();
    args["acceptance"] = review["acceptance"].clone();
    let created = s.execute(APPLY_PLANE_ZONE, &args).unwrap();
    assert_eq!(created["created"], true, "{created}");
    let zone = view(&s).zones()[0].clone();
    let mut pour = s.prepare_zone_fill(target, false).unwrap();
    assert!(pour.step(1) && pour.take_result().unwrap().is_some());
    let mut params = request(&s);
    params["profile"] = json!(PROFILE);
    let with_intent = s.execute(CHECK, &params).unwrap();
    let row = with_intent["reference_copper"]["references"][0].clone();
    assert_eq!(row["status"], "evaluated", "{row}");
    assert_eq!(row["geometry"]["state"], "covered", "{row}");
    assert_eq!(row["geometry"]["matching"][0]["zone"], json!(zone.id), "{row}");
    let generation = with_intent["reference_copper"]["fill_generation"].clone();

    // Remove the whole declaration layer: no defaults, no profiles, no generation shortcut.
    let setup = view(&s).setup().unwrap().clone();
    edit(&mut s, SET_BOARD_SETUP, json!({"setup":setup,"reference_intent":{}}));
    assert!(view(&s).zones().first().is_some_and(|authored| *authored == zone), "clearing intent retargeted the zone");
    let mut pour = s.prepare_zone_fill(target, false).unwrap();
    assert!(pour.step(1) && pour.take_result().unwrap().is_some());
    let params = manual(&s, json!({"below":below}));
    let plain = s.execute(CHECK, &params).unwrap();
    assert!(plain["reference_copper"].get("profile").is_none());
    assert_ne!(plain["reference_copper"]["fill_generation"], generation, "the second verdict reused the first pour");
    assert_eq!(plain["reference_copper"]["references"][0], row, "manual verdict differs from the profile verdict");
}

/// Authority follows history, not content: Undo and Redo revoke a captured reference report
/// even when the restored project is byte-identical to the one the report was captured from.
#[test]
fn undo_and_redo_revoke_a_captured_reference_report() {
    let (mut s, layers, nets) = fixture();
    add_stock(&mut s);
    add_zone(&mut s, layers[3], nets[0]);
    let target = view(&s).target;
    let mut pour = s.prepare_zone_fill(target, false).unwrap();
    assert!(pour.step(1) && pour.take_result().unwrap().is_some());
    let params = manual(&s, json!({"below":{"layer":layers[3],"net":nets[0]}}));
    let captured = encode_documents(s.snapshot().unwrap()).unwrap();
    let mut held = s.reference_check_job(&params).unwrap();
    assert!(held.source().is_current(&s));
    edit(
        &mut s,
        ADD_TRACKS,
        json!({"board":target.board,"layer":layers[1],"width_nm":250_000,
        "points":[{"x_nm":0,"y_nm":1_000_000},{"x_nm":4_000_000,"y_nm":1_000_000}]}),
    );
    assert!(!held.source().is_current(&s), "an authored edit must revoke the capture");
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), captured, "undo did not restore the capture state");
    assert!(!held.source().is_current(&s), "restored content must not restore authority");
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_ne!(encode_documents(s.snapshot().unwrap()).unwrap(), captured);
    assert!(!held.source().is_current(&s), "redo must keep the capture revoked");
    // No new pour started, so the captured slot is still owned and the engine can still hand
    // out its report; only the host-facing session check above stops that report publishing.
    assert!(held.step());
    assert!(held.take_report().is_some(), "the old slot stays owned until a new pour replaces it");
    assert!(!held.source().is_current(&s));
}
