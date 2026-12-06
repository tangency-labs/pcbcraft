//! Exercise the same capture and worker paths used by the headless and live commands.
use super::*;
use crate::{
    ADD_DRAWING, ADD_TRACKS, CONNECT_PINS, DELETE_ITEMS, INITIALIZE_BOARD_SETUP, PLACE_SYMBOL, SET_BOARD_SETUP,
    board::{
        arc::SET_ARCS,
        fill::UNFILL_ZONES,
        setup::LayerPurpose,
        track::tests::view,
        zones::{ADD_ZONE, Connection, Options},
    },
    persistence::encode_documents,
};

const PROFILE: Uuid = Uuid::from_u128(0x2301);

/// Build three independent active nets and a straight track on physical L2 through commands.
fn fixture() -> (Session, [Uuid; 4], [Uuid; 3]) {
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
    let nets = [0, 2, 4].map(|index| net(&s, index));
    edit(&mut s, ADD_TRACKS, json!({"layer":layers[1],"width_nm":250_000,"points":[{"x_nm":0,"y_nm":0},{"x_nm":4_000_000,"y_nm":0}]}));
    (s, layers, nets)
}

/// Use resolved allocation identities rather than guessing symbol IDs across revisions.
fn pins(s: &Session) -> Vec<Value> {
    s.project().unwrap().symbols().iter().map(|symbol| json!({"symbol":symbol.id(),"terminal":"1"})).collect()
}

/// Get the persistent net of an already anchored fixture resistor.
fn net(s: &Session, index: usize) -> Uuid {
    let project = s.project().unwrap();
    let component = project.symbols()[index].component;
    project.net_registry.records.iter().find(|record| record.anchors().any(|anchor| anchor.object == component)).unwrap().id
}

/// Use the same revision guard for each setup edit as GUI and MCP.
fn edit(s: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.execute(command, &params).unwrap();
}

/// One closed rectangle suffices for both stock and the authored reference zone.
fn rectangle() -> [Value; 4] {
    [[-1_000_000, -1_000_000], [5_000_000, -1_000_000], [5_000_000, 3_000_000], [-1_000_000, 3_000_000]]
        .map(|[x_nm, y_nm]| json!({"x_nm":x_nm,"y_nm":y_nm}))
}

/// Add ordinary stock without starting derived work.
fn add_stock(s: &mut Session) {
    let layer = view(s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    edit(s, ADD_DRAWING, json!({"layer":layer,"points":rectangle(),"closed":true}));
}

/// Add an ordinary solid zone with a current registered net, never a synthetic fill result.
fn add_zone(s: &mut Session, layer: Uuid, net: Uuid) {
    let project = s.project().unwrap();
    let target = json!({"kind":"persistent","project":project.id,"scope":project.net_scope(),"net":net});
    let options = Options { connection: Connection::Solid, ..Options::default() };
    edit(s, ADD_ZONE, json!({"layer":layer,"target":target,"points":rectangle(),"options":options}));
}

/// Base is always an explicit board, straight track, and current authored revision.
fn request(s: &Session) -> Value {
    let board = view(s);
    json!({"board":board.target.board,"track":board.tracks()[0].id,"expected_revision":s.revision()})
}

/// Request transient targets without reading or changing Board Setup.
fn manual(s: &Session, references: Value) -> Value {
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
    assert!(captured.take_report().is_none());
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
    let suppressed = s.execute(CHECK, &params).unwrap();
    assert!(suppressed["reference_copper"]["fill_generation"].is_null());
    assert_known_empty(&suppressed["reference_copper"]["references"][0]);
    let row = &suppressed["reference_copper"]["references"][1];
    assert_eq!(row["status"], "unavailable");
    assert!(row["reason"].as_str().unwrap().contains("Copper pours are removed"));
    assert!(row.get("geometry").is_none());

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

/// An authored layer cannot be interpreted as empty after a failed real fill.
#[test]
fn failed_fill_is_not_a_modeled_absence() {
    let (mut s, layers, nets) = fixture();
    add_zone(&mut s, layers[3], nets[0]);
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
    assert!(failed["reference_copper"]["fill_generation"].is_null());

    let mut held = s.reference_check_job(&params).unwrap();
    while !held.step() {}
    assert!(held.source().is_current(&s));
    let mut alternate = Session::default();
    alternate.open_snapshot(s.snapshot().unwrap());
    add_stock(&mut alternate);
    alternate.prepare_zone_fill(view(&s).target, false).unwrap();
    assert!(!held.source().is_current(&s));
    assert!(held.take_report().is_none(), "a failed slot is not timeless evidence");
    assert_eq!(s.execute(CHECK, &params).unwrap()["reference_copper"]["references"][1]["status"], "pending");
}

/// Losing both zone-net anchors produces an ambiguous competitor on the selected layer.
/// Even a successful fill that omitted that contender cannot establish a void or a cover.
#[test]
fn unresolved_competitor_in_ready_fill_is_not_a_modeled_absence() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    edit(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":4}));
    for x in 0..8 {
        edit(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":x*25_400_000,"y_nm":if x < 6 { 0 } else { 25_400_000 }}));
    }
    let pins = pins(&s);
    for (a, b) in [(0, 1), (6, 7)] {
        edit(&mut s, CONNECT_PINS, json!({"from":pins[a],"to":pins[b]}));
    }
    let (competitor, expected) = (net(&s, 0), net(&s, 6));
    let layers: Vec<_> = view(&s).setup().unwrap().copper_stack().map(|copper| copper.layer).collect();
    edit(&mut s, ADD_TRACKS, json!({"layer":layers[1],"width_nm":250_000,"points":[{"x_nm":0,"y_nm":0},{"x_nm":4_000_000,"y_nm":0}]}));
    add_stock(&mut s);
    add_zone(&mut s, layers[3], competitor);
    for (a, b) in [(0, 2), (2, 3), (0, 4), (4, 5)] {
        edit(&mut s, CONNECT_PINS, json!({"from":pins[a],"to":pins[b]}));
    }
    let selection = crate::selection::Selection {
        symbols: [pins[0]["symbol"].as_str().unwrap().into(), pins[1]["symbol"].as_str().unwrap().into()].into(),
        ..Default::default()
    };
    edit(&mut s, DELETE_ITEMS, json!({"items":selection}));
    assert_eq!(view(&s).zones()[0].net, competitor);
    assert_eq!(view(&s).zone_net_state(competitor), "ambiguous");
    assert_eq!(view(&s).zone_net_state(expected), "active");

    let target = view(&s).target;
    let mut fill = s.prepare_zone_fill(target, false).unwrap();
    assert!(fill.step(1));
    let completed = fill.take_result().unwrap().unwrap();
    assert!(completed.zones.is_empty());
    assert!(completed.problems.iter().any(|problem| problem.kind == ProblemKind::NetUnavailable));
    let params = manual(&s, json!({"above":{"layer":layers[0],"net":expected},"below":{"layer":layers[3],"net":expected}}));
    let report = s.execute(CHECK, &params).unwrap();
    assert_known_empty(&report["reference_copper"]["references"][0]);
    let row = &report["reference_copper"]["references"][1];
    assert_eq!(row["status"], "unavailable");
    assert!(row["reason"].as_str().unwrap().contains("authored zone"));
    assert!(row.get("geometry").is_none());
    let params = manual(&s, json!({"above":{"layer":layers[0],"net":competitor}}));
    assert!(matches!(s.execute(CHECK, &params), Err(CommandError::InvalidParams(reason)) if reason.contains("ambiguous")));
}

/// Teardrop intent blocks the side that would need a pour, not independent proof that the
/// other layer has no authored zones. Exercise the normal command path with a real teardrop.
#[test]
fn teardrop_refusal_is_local_to_fill_dependent_evidence() {
    use crate::{
        ADD_VIA,
        board::teardrop::{EDIT_TEARDROPS, Length, Parameters, Record, UNSUPPORTED},
        schematic::Point,
    };
    let (mut s, layers, nets) = fixture();
    add_stock(&mut s);
    add_zone(&mut s, layers[3], nets[0]);
    let board = view(&s).target.board;
    let center = Point { x_nm: 0, y_nm: 2_000_000 };
    let end = Point { x_nm: 600_000, y_nm: 2_000_000 };
    edit(&mut s, ADD_VIA, json!({"at":center,"via_diameter_nm":500_000,"via_drill_nm":300_000}));
    edit(&mut s, ADD_TRACKS, json!({"layer":layers[1],"width_nm":100_000,"points":[center,end]}));
    let track = view(&s).tracks().iter().find(|track| track.start == center).unwrap().id;
    let record = Record {
        id: Uuid::from_u128(0x2305),
        via: view(&s).vias()[0].id,
        track,
        parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None },
    };
    let applied = s.execute(EDIT_TEARDROPS, &json!({"board":board,"expected_revision":s.revision(),"edits":{"add":[record],"remove":[]}})).unwrap();
    assert_eq!(applied["teardrops"]["added"], json!([record]), "{applied}");
    assert_eq!(view(&s).teardrops(), &[record]);
    // The teardrop track's fresh UUID may sort before the fixture's track, so name the
    // teardrop-free track explicitly instead of relying on `tracks()[0]`.
    let plain = view(&s).tracks().iter().find(|track| track.start.y_nm == 0).unwrap().id;
    let mut params = request(&s);
    params["track"] = json!(plain);
    params["references"] = json!({"above":{"layer":layers[0],"net":nets[0]},"below":{"layer":layers[3],"net":nets[0]}});
    let report = s.execute(CHECK, &params).unwrap();
    assert_known_empty(&report["reference_copper"]["references"][0]);
    let row = &report["reference_copper"]["references"][1];
    assert_eq!(row["status"], "unavailable");
    assert_eq!(row["reason"], UNSUPPORTED);
    assert!(row.get("geometry").is_none());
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
    assert!(result["reference_copper"].get("method").is_none());
    let mut explicit = manual_params.clone();
    explicit["method"] = json!("zone_fill");
    assert_eq!(s.execute(CHECK, &explicit).unwrap(), result);
    explicit["method"] = json!("finished_material");
    assert!(matches!(s.execute(CHECK, &explicit), Err(CommandError::InvalidParams(_))));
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
