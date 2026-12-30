//! Named Board Setup acceptance on a command-authored four-copper-layer witness.
use super::*;
use pcbcraft_engine::{
    ADD_DRAWING, CONNECT_PINS, PLACE_RESISTOR,
    board::{
        plane_zone::{APPLY_PLANE_ZONE, PREVIEW_PLANE_ZONE, PlaneZoneReview},
        zones::{ADD_ZONE, Connection, Options, SET_ZONE},
    },
    nets::PROMOTE,
};
use serde_json::Value;
use uuid::Uuid;

const REF: &str = "board_setup:reference";

/// Keep IDs from the edited, addressed board. Use the original witness's 21 × 12 mm stock.
struct Fixture {
    board: Uuid,
    layers: [Uuid; 4],
    ground: Uuid,
    supply: Uuid,
}

fn fixture(width: f32) -> (Harness<'static, PcbApp>, Fixture) {
    let mut h = harness(width);
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let board = app.session.project().unwrap().board_target().unwrap().board;
    let edit = |app: &mut PcbApp, command, mut params: Value| {
        params["expected_revision"] = json!(app.session.revision());
        app.run(command, &params);
        assert_eq!(app.message, None, "{command}");
    };
    edit(app, INITIALIZE_BOARD_SETUP, json!({"board":board,"copper_layers":4}));
    let (layers, outline) = {
        let setup = app.session.project().unwrap().board_setup().unwrap();
        let layers = setup.copper_stack().map(|c| c.layer).collect::<Vec<_>>().try_into().unwrap();
        let outline = setup.layers().iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        (layers, outline)
    };
    let points = [(0, 0), (21_000_000, 0), (21_000_000, 12_000_000), (0, 12_000_000)];
    let points = points.map(|(x_nm, y_nm)| json!({"x_nm":x_nm, "y_nm":y_nm}));
    edit(app, ADD_DRAWING, json!({"board":board,"layer":outline,"points":points,"closed":true}));
    let mut pins = Vec::new();
    for (x, y) in [(0, 0), (25_400_000, 0), (0, 12_700_000), (25_400_000, 12_700_000)] {
        edit(app, PLACE_RESISTOR, json!({"x_nm":x,"y_nm":y}));
        pins.push(json!({"symbol":app.session.project().unwrap().symbols().last().unwrap().id(),"terminal":"1"}));
    }
    for (a, b, name) in [(0, 1, "GND"), (2, 3, "VCC")] {
        edit(app, CONNECT_PINS, json!({"from":pins[a],"to":pins[b]}));
        let symbol = app.session.project().unwrap().symbols().iter().find(|symbol| pins[a]["symbol"] == symbol.id()).unwrap();
        let at = symbol.pins()[symbol.unit_definition().pin_index("1").unwrap()];
        edit(app, pcbcraft_engine::net_labels::ADD, json!({"name":name,"style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
        edit(app, PROMOTE, json!({"board":board,"anchor":pins[a]}));
    }
    let registry = app.session.project().unwrap().inspect_net_registry().unwrap();
    let nets = registry["nets"].as_array().unwrap();
    let id = |name: &str| serde_json::from_value(nets.iter().find(|net| net["name"] == name).unwrap()["id"].clone()).unwrap();
    let (ground, supply) = (id("GND"), id("VCC"));
    app.live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    app.automation.observing = true;
    h.run();
    (h, Fixture { board, layers, ground, supply })
}

/// Use the production live dispatcher and the existing endpoint's authority, not a UI shortcut.
fn rpc(h: &mut Harness<'_, PcbApp>, command: &str, params: Value) -> Result<Value, String> {
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let result = pcbcraft_mcp::live::call_editor(
        &mut crate::live_control::LiveEditor { app, ctx: &ctx },
        &json!({"method":"engine.execute","params":{"command":command,"params":params}}),
    );
    let live = app.live_control.as_ref().unwrap();
    app.automation.authorize(live.automation_owner(false, live.current()));
    result.map_err(|error| error.to_string())
}

/// Feed input through eframe's ordinary raw-input hook and stop after the matching terminal state.
fn input(h: &mut Harness<'_, PcbApp>, command: &str, params: Value) {
    let ticket = rpc(h, command, params).unwrap()["ticket"].clone();
    let ctx = h.ctx.clone();
    for _ in 0..32 {
        let mut raw = std::mem::take(h.input_mut());
        h.state_mut().automation_input(&ctx, &mut raw);
        *h.input_mut() = raw;
        h.step();
        let operation = rpc(h, "ui.inspect", json!({})).unwrap()["operation"].clone();
        if operation["ticket"] == ticket && operation["state"] != "pending" {
            assert_eq!(operation["state"], "completed", "{command}: {operation}");
            h.run();
            return;
        }
    }
    panic!("{command} did not complete");
}

fn handles(h: &mut Harness<'_, PcbApp>, prefix: &str) -> Vec<Value> {
    rpc(h, "ui.handles", json!({"window":0,"prefix":prefix})).unwrap()["handles"].as_array().unwrap().clone()
}

/// A named click must first be discoverable with one enabled match in the visible window.
fn named(h: &mut Harness<'_, PcbApp>, name: &str) {
    let rows = handles(h, name);
    assert_eq!(rows.iter().filter(|row| row["name"] == name && row["enabled"] == true).count(), 1, "{name}: {rows:?}");
    input(h, "ui.click", json!({"window":0,"target":{"handle":name}}));
}

fn select(h: &mut Harness<'_, PcbApp>, handle: &str, choice: impl std::fmt::Display) {
    named(h, handle);
    named(h, &format!("{handle}:{choice}"));
}

fn open(h: &mut Harness<'_, PcbApp>) {
    let view = h.state().views.active.id().0;
    named(h, &format!("board_layers:{view}:setup"));
    if !handles(h, "board_setup:page").iter().any(|row| row["name"] == "board_setup:page:reference_planes") {
        named(h, "board_setup:page");
    }
    named(h, "board_setup:page:reference_planes");
}

/// The IPC preview must review the same explicit replacement as Apply, not refuse the saved
/// plane default for a layer that the incoming stack removes. Undo restores the default too.
#[test]
fn ipc2581_preview_reviews_removed_plane_default() {
    let (mut h, f) = fixture(1200.);
    let session = &h.state().session;
    let setup = session.project().unwrap().board_setup().unwrap();
    let inner = setup.layers().iter().find(|l| l.id == f.layers[1]).unwrap().name.clone();
    let params = json!({"board": f.board, "expected_revision": session.revision(), "setup": setup,
        "reference_intent": {"plane_defaults": [{"layer": f.layers[1], "net": f.ground}]}});
    rpc(&mut h, SET_BOARD_SETUP, params).unwrap();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    import_two_layers(&mut h);
    let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
    let preview = edit.ipc_preview.as_ref().unwrap();
    assert!(preview.can_apply, "{:?}", preview.refusal);
    assert!(preview.warnings.iter().any(|w| w.contains("plane default") && w.contains(&inner)));
    assert!(preview.replacement_params.get("reference_intent").is_some());
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    click(&mut h, "Apply board setup");
    assert!(matches!(h.state().dialog, Dialog::None));
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    assert_eq!(board.setup().unwrap().copper_stack().count(), 2);
    assert!(board.reference_intent().plane_defaults().is_empty());
    click(&mut h, "Undo");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Stage a two-layer stack that retires both inner layers of the reference fixture.
fn import_two_layers(h: &mut Harness<'_, PcbApp>) {
    let xml = r#"<IPC-2581 revision="C"><Ecad><CadHeader units="MM"/><CadData>
        <Layer name="Top" layerFunction="SIGNAL"/><Layer name="core" layerFunction="DIELCORE"/>
        <Layer name="Bottom" layerFunction="SIGNAL"/><Stackup name="two"><StackupGroup name="g">
        <StackupLayer layerOrGroupRef="Top" thickness="0.035"/><StackupLayer layerOrGroupRef="core" thickness="1.53"/>
        <StackupLayer layerOrGroupRef="Bottom" thickness="0.035"/></StackupGroup></Stackup></CadData></Ecad></IPC-2581>"#;
    click(h, "Board setup");
    page(h, "Profiles");
    h.state_mut().deliver_ipc2581_import_for_test(xml.into());
    h.run();
}

/// A valid reference edit after import must not silently drop the token and use ordinary Apply.
#[test]
fn ipc2581_changed_reference_requires_matching_review() {
    let (mut h, f) = fixture(1200.);
    let profile = Uuid::from_u128(0x26337);
    let session = &h.state().session;
    let params = json!({"board": f.board, "expected_revision": session.revision(), "setup": session.project().unwrap().board_setup().unwrap(),
        "reference_intent": {"profiles": [{"id": profile, "name": "Return", "signals": [{"signal_layer": f.layers[0],
            "below": {"layer": f.layers[3], "net": f.ground}}]}]}});
    rpc(&mut h, SET_BOARD_SETUP, params).unwrap();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    import_two_layers(&mut h);
    let original = h.state().session.board_setup_preview().unwrap();
    assert!(original.can_apply);
    let token = original.plan_token;
    page(&mut h, "Reference planes");
    click(&mut h, "Remove reference profile");
    assert!(h.get_by_role_and_label(egui::Role::Button, "Apply board setup").accesskit_node().is_disabled());
    page(&mut h, "Profiles");
    assert!(h.query_by_label("IPC-2581 stackup staged for review. Click Apply board setup to adopt.").is_none());
    click(&mut h, "Refresh IPC-2581 preview");
    let refreshed = h.state().session.board_setup_preview().unwrap();
    assert_ne!(refreshed.plan_token, token);
    assert!(refreshed.changes.reference_intent.as_ref().unwrap().is_empty());
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    click(&mut h, "Apply board setup");
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    assert_eq!(board.setup().unwrap().copper_stack().count(), 2);
    assert!(board.reference_intent().is_empty());
    click(&mut h, "Undo");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Reference profiles stage with physical setup; browsing, Cancel and no-op apply preserve
/// exact board bytes, and clearing the final records is explicit and undoable.
#[test]
fn named_reference_intent_is_atomic_and_browsing_is_read_only() {
    let (mut h, f) = fixture(700.);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let original_rev = h.state().session.revision();
    open(&mut h);
    named(&mut h, &format!("{REF}:tab:generate"));
    let preview = format!("{REF}:generate:preview");
    assert!(handles(&mut h, &preview).iter().any(|row| row["name"] == preview && row["enabled"] == false));
    named(&mut h, &format!("{REF}:tab:profiles"));
    named(&mut h, &format!("{REF}:profile:add"));
    let handles_with_profile = handles(&mut h, &format!("{REF}:profile:"));
    let name = handles_with_profile.iter().find_map(|row| row["name"].as_str().filter(|name| name.ends_with(":name"))).unwrap();
    let profile = name.strip_suffix(":name").unwrap();
    let profile_id: Uuid = profile.rsplit(':').next().unwrap().parse().unwrap();
    named(&mut h, name);
    input(&mut h, "ui.key", json!({"window":0,"key":"A","modifiers":{"command":true}}));
    input(&mut h, "ui.text", json!({"window":0,"text":"Signal return"}));
    select(&mut h, &format!("{profile}:signal"), f.layers[2]);
    let signal = format!("{profile}:{}", f.layers[2]);
    select(&mut h, &format!("{signal}:above:layer"), f.layers[1]);
    named(&mut h, "button:Apply board setup");
    assert_eq!(h.state().session.revision(), original_rev);
    assert!(matches!(&h.state().dialog, Dialog::BoardSetup(edit) if edit.error.as_deref().is_some_and(|error| error.contains("Choose a net"))));
    select(&mut h, &format!("{signal}:above:net"), f.ground);
    select(&mut h, &format!("{signal}:below:layer"), f.layers[3]);
    select(&mut h, &format!("{signal}:below:net"), f.ground);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    named(&mut h, "button:Apply board setup");
    let session = &h.state().session;
    assert_eq!(session.revision(), original_rev + 1);
    let board = session.project().unwrap().boards().next().unwrap();
    let intent = board.reference_intent();
    assert!(board.zones().is_empty());
    assert!(intent.plane_defaults().is_empty(), "the panel no longer stages layer-wide defaults");
    let profile_row = intent.profile(profile_id).unwrap();
    assert_eq!(profile_row.name, "Signal return");
    let mapping = profile_row.signal(f.layers[2]).unwrap();
    assert_eq!((mapping.above.unwrap().layer, mapping.above.unwrap().net), (f.layers[1], f.ground));
    assert_eq!((mapping.below.unwrap().layer, mapping.below.unwrap().net), (f.layers[3], f.ground));
    let adopted = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&adopted).unwrap()).unwrap(), adopted);
    open(&mut h);
    named(&mut h, "button:Cancel");
    open(&mut h);
    named(&mut h, "button:Apply board setup");
    assert_eq!(h.state().session.revision(), original_rev + 1);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), adopted);
    open(&mut h);
    named(&mut h, &format!("{profile}:remove"));
    named(&mut h, "button:Apply board setup");
    assert!(h.state().session.project().unwrap().boards().next().unwrap().reference_intent().is_empty());
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    rpc(&mut h, "edit.undo", json!({})).unwrap();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), adopted);
    rpc(&mut h, "edit.undo", json!({})).unwrap();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Resizing a board must not silently discard saved references. Explicitly remap the
/// surviving signal and clear the removed default in the same Board Setup transaction.
#[test]
fn named_referenced_layer_removal_requires_explicit_migration() {
    use pcbcraft_engine::{ADD_TRACKS, PREVIEW_BOARD_SETUP, REFILL_ZONES};

    let (mut h, f) = fixture(1600.);
    let [top, inner, _, bottom] = f.layers;
    let profile = Uuid::from_u128(0x26337);
    let board = f.board;
    let gnd = f.ground;
    let setup = h.state().session.project().unwrap().board_setup().unwrap().clone();
    let intent = |layer, defaults: Value| json!({"plane_defaults":defaults,"profiles":[{"id":profile,"name":"Signal return","signals":[{"signal_layer":top,"below":{"layer":layer,"net":gnd}}]}]});
    let revision = |h: &Harness<'_, PcbApp>| h.state().session.revision();
    let bytes = |h: &Harness<'_, PcbApp>| encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let rev = revision(&h);
    rpc(
        &mut h,
        SET_BOARD_SETUP,
        json!({"board":board,"expected_revision":rev,"setup":setup,"reference_intent":intent(inner,json!([{"layer":inner,"net":gnd}]))}),
    )
    .unwrap();
    let rev = revision(&h);
    rpc(&mut h, ADD_TRACKS, json!({"board":board,"expected_revision":rev,"layer":top,"width_nm":250000,"points":[{"x_nm":4000000,"y_nm":3000000},{"x_nm":8000000,"y_nm":3000000}]})).unwrap();
    let rev = revision(&h);
    let points =
        [(1000000, 1000000), (10000000, 1000000), (10000000, 6000000), (1000000, 6000000)].map(|(x_nm, y_nm)| json!({"x_nm":x_nm,"y_nm":y_nm}));
    rpc(&mut h, ADD_ZONE, json!({"board":board,"expected_revision":rev,"layer":bottom,"net":gnd,"points":points,"options":Options{connection:Connection::Solid,..Options::default()}})).unwrap();
    let target = h.state().session.project().unwrap().board_target().unwrap();
    let refill = |h: &mut Harness<'_, PcbApp>| {
        rpc(h, REFILL_ZONES, json!({"board":board})).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let observed = h.state().session.zone_fill_status(target).unwrap();
            let state = &observed["zone_fill"]["result"]["state"];
            if state == "ready" {
                break;
            }
            assert!(state == "pending" && std::time::Instant::now() < deadline, "{observed}");
            h.step();
            std::thread::yield_now();
        }
        h.run();
    };
    refill(&mut h);
    let rev = revision(&h);
    let opening = h.state().session.history_root_revision();
    let before = bytes(&h);
    let snapshot = h.state().session.snapshot().unwrap();
    let target = snapshot.board_target().unwrap();
    let view = snapshot.board_view(target).unwrap();
    let fill = view.completed_zone_fill().unwrap().0;
    // The live dispatcher intentionally refuses an independent setup preview while the
    // modal is open. Capture the shared validator's refusal before entering the modal.
    let expected =
        rpc(&mut h, PREVIEW_BOARD_SETUP, json!({"board":board,"expected_revision":rev,"setup":setup.with_copper_count(2).unwrap()})).unwrap();
    assert_eq!(expected["board_setup_preview"]["can_apply"], false, "{expected}");
    let message = expected["board_setup_preview"]["refusal"]["message"].as_str().unwrap();
    assert!(message.contains("absent or non-copper"), "{expected}");
    let view_id = h.state().views.active.id().0;
    named(&mut h, &format!("board_layers:{view_id}:setup"));
    select(&mut h, "board_setup:copper_count", 2);
    named(&mut h, "button:Apply board setup");
    assert!(matches!(&h.state().dialog, Dialog::BoardSetup(edit) if edit.error.as_deref().is_some_and(|error| error.contains(message))));
    assert_eq!(revision(&h), rev);
    assert_eq!(h.state().session.history_root_revision(), opening);
    assert_eq!(bytes(&h), before);
    assert_eq!(h.state().session.snapshot().unwrap().board_view(target).unwrap().completed_zone_fill().unwrap().0, fill);
    // Cancel the rejected draft before explicitly remapping the references.
    named(&mut h, "button:Cancel");

    named(&mut h, &format!("board_layers:{view_id}:setup"));
    select(&mut h, "board_setup:copper_count", 2);
    named(&mut h, "board_setup:page:reference_planes");
    let row = format!("{REF}:profile:{profile}:{top}:below");
    select(&mut h, &format!("{row}:layer"), bottom);
    select(&mut h, &format!("{row}:net"), gnd);
    assert_eq!(bytes(&h), before);
    named(&mut h, "button:Apply board setup");
    assert_eq!(revision(&h), rev + 1);
    assert_eq!(h.state().session.history_root_revision(), opening);
    let changed = bytes(&h);
    let saved = h.state().session.snapshot().unwrap();
    let two = saved.board_view(target).unwrap();
    assert_eq!(two.setup().unwrap().copper_stack().map(|c| c.layer).collect::<Vec<_>>(), [top, bottom]);
    let expected_intent: pcbcraft_engine::board::reference_intent::ReferenceIntent = serde_json::from_value(intent(bottom, json!([]))).unwrap();
    assert_eq!(two.reference_intent(), &expected_intent);
    assert_eq!(two.zones(), view.zones());
    assert_eq!(two.tracks(), view.tracks());
    named(&mut h, "button:Undo");
    assert_eq!(bytes(&h), before);
    named(&mut h, "button:Redo");
    assert_eq!(bytes(&h), changed);
}

/// Preview/create uses the same ordinary zone plan and Undo as MCP, never an unapplied net
/// and never a stale acceptance. The authored result accepts the ordinary zone edit command.
#[test]
fn named_plane_review_is_read_only_and_creation_matches_the_command() {
    let (mut h, f) = fixture(1600.);
    let revision = h.state().session.revision();
    let setup = h.state().session.project().unwrap().board_setup().unwrap().clone();
    rpc(
        &mut h,
        SET_BOARD_SETUP,
        json!({"board":f.board,"expected_revision":revision,"setup":setup,
        "reference_intent":{"plane_defaults":[{"layer":f.layers[1],"net":f.ground}]}}),
    )
    .unwrap();
    h.run();
    let revision = h.state().session.revision();
    let snapshot = h.state().session.snapshot().unwrap();
    let before = encode_documents(snapshot.clone()).unwrap();
    let params = json!({"board":f.board,"layer":f.layers[1],"expected_revision":revision});
    let expected: PlaneZoneReview = serde_json::from_value(rpc(&mut h, PREVIEW_PLANE_ZONE, params.clone()).unwrap()).unwrap();
    let mut peer = pcbcraft_engine::Session::default();
    peer.open_snapshot(snapshot.clone());
    let peer_params = json!({"board":f.board,"layer":f.layers[1],"expected_revision":peer.revision()});
    let peer_preview = peer.execute(PREVIEW_PLANE_ZONE, &peer_params).unwrap();
    let mut peer_apply = peer_params.clone();
    peer_apply["acceptance"] = peer_preview["acceptance"].clone();
    peer.execute(APPLY_PLANE_ZONE, &peer_apply).unwrap();

    open(&mut h);
    named(&mut h, &format!("{REF}:tab:generate"));
    let preview = format!("{REF}:generate:preview");
    let create = format!("{REF}:generate:create");
    assert!(handles(&mut h, &create).is_empty());
    named(&mut h, &preview);
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    named(&mut h, &format!("{REF}:generate:discard"));
    assert!(handles(&mut h, &create).is_empty());
    named(&mut h, &preview);
    // Selecting a different net after a preview clears the stale plan immediately: the Create
    // button disappears with the review instead of refusing on a net mismatch later.
    select(&mut h, &format!("{REF}:generate:net"), f.supply);
    assert!(handles(&mut h, &create).is_empty(), "a changed net clears the reviewed plan");
    select(&mut h, &format!("{REF}:generate:net"), f.ground);
    named(&mut h, &preview);
    named(&mut h, &create);
    let session = &h.state().session;
    assert_eq!(session.revision(), revision + 1);
    let board = session.project().unwrap().boards().next().unwrap();
    assert_eq!(board.reference_intent().plane_default(f.layers[1]), Some(f.ground));
    let [zone] = board.zones() else { panic!("one ordinary authored zone expected") };
    let peer_zone = &peer.project().unwrap().boards().next().unwrap().zones()[0];
    assert_eq!(
        (&zone.points, &zone.options, zone.layers.as_slice(), zone.net),
        (&peer_zone.points, &peer_zone.options, peer_zone.layers.as_slice(), peer_zone.net)
    );
    assert_eq!(zone.points.as_slice(), expected.plan.points.as_slice());
    let zone = zone.id;
    named(&mut h, &preview);
    named(&mut h, &create);
    assert_eq!(h.state().session.revision(), revision + 1);
    named(&mut h, &preview);
    // A peer-driven revision may arrive out of band; the captured control cannot accept it.
    h.state_mut().session.apply("project.rename", &json!({"name":"A changed revision"})).unwrap();
    h.run();
    assert!(handles(&mut h, &create).is_empty());
    named(&mut h, "button:Cancel");
    rpc(&mut h, "edit.undo", json!({})).unwrap();
    let revision = h.state().session.revision();
    let mut options = expected.plan.options;
    options.priority = 7;
    rpc(&mut h, SET_ZONE, json!({"board":f.board,"zone":zone,"expected_revision":revision,"options":options})).unwrap();
    assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().zones()[0].options.priority, 7);
    rpc(&mut h, "edit.undo", json!({})).unwrap();
    rpc(&mut h, "edit.undo", json!({})).unwrap();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Explicit nondefault plan settings have the same shared-command result from the modal.
#[test]
fn named_plane_generation_reviews_nondefault_ordinary_options() {
    let (mut h, f) = fixture(1600.);
    h.set_size(egui::vec2(1600., 1500.));
    let layer = f.layers[1];
    let setup = json!(h.state().session.project().unwrap().board_setup().unwrap());
    let revision = h.state().session.revision();
    rpc(
        &mut h,
        SET_BOARD_SETUP,
        json!({"board":f.board,"expected_revision":revision,"setup":setup,"reference_intent":{"plane_defaults":[{"layer":layer,"net":f.ground}]}}),
    )
    .unwrap();
    let revision = h.state().session.revision();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let options = Options {
        priority: 19,
        connection: Connection::Solid,
        min_unconnected_island_area_nm2: 0,
        min_width_nm: pcbcraft_engine::board::zones::DEFAULT_MIN_WIDTH_NM,
        remove_unconnected_islands: true,
        clearance_nm: Some(350_001),
        thermal_gap_nm: 508_000,
        spoke_width_nm: 275_000,
        min_island_area_nm2: 999_999_999_999_999_999,
        hatch: None,
    };
    let args = json!({"board":f.board,"layer":layer,"expected_revision":revision,"options":options});
    let expected: PlaneZoneReview = serde_json::from_value(rpc(&mut h, PREVIEW_PLANE_ZONE, args.clone()).unwrap()).unwrap();
    assert_eq!(expected.plan.options, options);
    let mut peer = pcbcraft_engine::Session::default();
    peer.open_snapshot(h.state().session.snapshot().unwrap());
    let mut peer_args = args.clone();
    peer_args["expected_revision"] = json!(peer.revision());
    peer_args["acceptance"] = peer.execute(PREVIEW_PLANE_ZONE, &peer_args).unwrap()["acceptance"].clone();
    assert_eq!(peer.execute(APPLY_PLANE_ZONE, &peer_args).unwrap()["created"], true);
    h.run();
    open(&mut h);
    named(&mut h, &format!("{REF}:tab:generate"));
    let scope = format!("{REF}:generate:options");
    let preview = format!("{REF}:generate:preview");
    let create = format!("{REF}:generate:create");
    named(&mut h, &scope);
    select(&mut h, &format!("{scope}:connection"), "solid");
    h.get_by_label("Remove unconnected islands").scroll_to_me();
    h.run();
    named(&mut h, &format!("{scope}:remove_unconnected_islands"));
    h.get_by_label("Clearance override").scroll_to_me();
    h.run();
    named(&mut h, &format!("{scope}:clearance_override"));
    let replace_option = |h: &mut Harness<'_, PcbApp>, key, label, text| {
        h.get_by_role_and_label(egui::Role::TextInput, label).scroll_to_me();
        h.run();
        named(h, &format!("{scope}:{key}"));
        input(h, "ui.key", json!({"window":0,"key":"A","modifiers":{"command":true}}));
        input(h, "ui.text", json!({"window":0,"text":text}));
    };
    let tab = |h: &mut Harness<'_, PcbApp>| input(h, "ui.key", json!({"window":0,"key":"Tab"}));
    for (key, label, value) in [
        ("priority", "Priority", "19"),
        ("clearance", "Clearance", "0.350001 mm"),
        ("thermal_gap", "Thermal gap", "20 mil"),
        ("spoke_width", "Spoke width", "0.275 mm"),
        ("minimum_island_area", "Minimum island area", "999999.999999999999"),
    ] {
        replace_option(&mut h, key, label, value);
        tab(&mut h);
    }
    let preview_click = |h: &mut Harness<'_, PcbApp>| {
        h.get_by_label("Preview whole-board zone").scroll_to_me();
        h.run();
        named(h, &preview);
    };
    preview_click(&mut h);
    let clearance = units::edit_label(350_001, h.state().preferences.units);
    h.get_by_label(&format!("Priority 19 · Solid connection · Clearance: {clearance}"));
    let width = units::edit_label(pcbcraft_engine::board::zones::DEFAULT_MIN_WIDTH_NM, h.state().preferences.units);
    h.get_by_label(&format!("Minimum copper width: {width}"));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    replace_option(&mut h, "priority", "Priority", "1001");
    assert!(handles(&mut h, &create).is_empty());
    assert!(!handles(&mut h, &preview).iter().any(|row| row["name"] == preview && row["enabled"] == true));
    tab(&mut h);
    h.get_by_label("Enter a whole priority from 0 to 1000.");
    h.get_by_label("Zone settings").scroll_to_me();
    h.run();
    named(&mut h, &scope);
    assert!(h.query_by_role_and_label(egui::Role::TextInput, "Priority").is_none(), "settings must be fully collapsed");
    assert!(!handles(&mut h, &preview).iter().any(|row| row["name"] == preview && row["enabled"] == true));
    named(&mut h, &scope);
    assert_eq!(h.get_by_role_and_label(egui::Role::TextInput, "Priority").value().as_deref(), Some("1001"));
    h.get_by_label("Enter a whole priority from 0 to 1000.");
    replace_option(&mut h, "priority", "Priority", "19");
    tab(&mut h);
    for invalid in ["1000000.000000000001", "0.0000000000005"] {
        replace_option(&mut h, "minimum_island_area", "Minimum island area", invalid);
        tab(&mut h);
        h.get_by_label("Enter an area from 0 to 1000000 mm² in whole square nanometres.");
        assert!(!handles(&mut h, &preview).iter().any(|row| row["name"] == preview && row["enabled"] == true));
        assert_eq!(h.state().session.revision(), revision);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
    replace_option(&mut h, "minimum_island_area", "Minimum island area", "999999.999999999999");
    tab(&mut h);
    assert_eq!(h.get_by_role_and_label(egui::Role::TextInput, "Minimum island area").value().as_deref(), Some("999999.999999999999"));
    preview_click(&mut h);
    h.get_by_label("Minimum island area: 999999999999999999 nm²");
    h.get_by_label("Create plane zone").scroll_to_me();
    h.run();
    named(&mut h, &create);
    let session = &h.state().session;
    assert_eq!(session.revision(), revision + 1);
    let board = session.project().unwrap().boards().next().unwrap();
    let [zone] = board.zones() else { panic!("one ordinary zone expected") };
    assert_eq!(
        (zone.layers.as_slice(), zone.net, zone.points.as_slice(), &zone.options),
        (&[layer][..], f.ground, expected.plan.points.as_slice(), &options)
    );
    let peer_zone = &peer.project().unwrap().boards().next().unwrap().zones()[0];
    assert_eq!(
        (&zone.points, &zone.holes, &zone.options, zone.layers.as_slice(), zone.net),
        (&peer_zone.points, &peer_zone.holes, &peer_zone.options, peer_zone.layers.as_slice(), peer_zone.net)
    );
    let id = zone.id;
    let saved = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    preview_click(&mut h);
    h.get_by_label("Confirm existing zone").scroll_to_me();
    h.run();
    named(&mut h, &create);
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), saved);
    named(&mut h, "button:Cancel");
    let mut confirm = args;
    confirm["expected_revision"] = json!(revision + 1);
    let rereview = rpc(&mut h, PREVIEW_PLANE_ZONE, confirm.clone()).unwrap();
    assert_eq!(rereview["plan"]["existing_zone"], json!(id));
    confirm["acceptance"] = rereview["acceptance"].clone();
    assert_eq!(rpc(&mut h, APPLY_PLANE_ZONE, confirm).unwrap()["created"], false);
    rpc(&mut h, "edit.undo", json!({})).unwrap();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// A successful no-op rule save retains the exact open plane review. A real rule edit
/// revokes it; only a new preview may create the zone, as a separate Undo step.
#[test]
fn named_plane_review_survives_noop_board_defaults_but_not_a_real_edit() {
    use pcbcraft_engine::board::rules::Values;

    let (mut h, f) = fixture(1600.);
    let view = h.state().views.active.id().0;
    let layer = f.layers[1];
    let revision = h.state().session.revision();
    let setup = json!(h.state().session.project().unwrap().board_setup().unwrap());
    rpc(
        &mut h,
        SET_BOARD_SETUP,
        json!({"board":f.board,"expected_revision":revision,"setup":setup,"reference_intent":{"plane_defaults":[{"layer":layer,"net":f.ground}]}}),
    )
    .unwrap();
    let values = Values { clearance_nm: 350_000, ..Values::default() };
    let revision = h.state().session.revision();
    rpc(&mut h, pcbcraft_engine::SET_RULES, json!({"board":f.board,"expected_revision":revision,"rules":values})).unwrap();
    let revision = h.state().session.revision();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let mut checked = json!({"board":f.board,"layer":layer,"expected_revision":revision});
    let old = rpc(&mut h, PREVIEW_PLANE_ZONE, checked.clone()).unwrap();
    checked["acceptance"] = old["acceptance"].clone();
    h.run();
    open(&mut h);
    named(&mut h, &format!("{REF}:tab:generate"));
    let preview = format!("{REF}:generate:preview");
    let create = format!("{REF}:generate:create");
    named(&mut h, &preview);
    h.get_by_label("Create plane zone");
    named(&mut h, "board_setup:page:board_defaults");
    named(&mut h, "button:Apply board defaults");
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    named(&mut h, "board_setup:page:reference_planes");
    assert!(
        handles(&mut h, &create).iter().any(|row| row["name"] == create && row["enabled"] == true),
        "unchanged rules must retain the enabled plane review action"
    );

    named(&mut h, "board_setup:page:board_defaults");
    named(&mut h, &format!("board_rules:{view}:{}:builtin", f.board));
    named(&mut h, "button:Apply board defaults");
    assert_eq!(h.state().session.revision(), revision + 1);
    let edited = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    assert_ne!(edited, before);
    named(&mut h, "board_setup:page:reference_planes");
    assert!(handles(&mut h, &create).is_empty(), "an actual rule edit must discard a prior review");
    named(&mut h, "button:Cancel");
    checked["expected_revision"] = json!(revision + 1);
    assert!(rpc(&mut h, APPLY_PLANE_ZONE, checked).unwrap_err().contains("preview changed"));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), edited);
    open(&mut h);
    named(&mut h, &format!("{REF}:tab:generate"));
    named(&mut h, &preview);
    named(&mut h, &create);
    assert_eq!(h.state().session.revision(), revision + 2);
    assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().zones().len(), 1);
    named(&mut h, "button:Cancel");
    rpc(&mut h, "edit.undo", json!({})).unwrap();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), edited);
    rpc(&mut h, "edit.undo", json!({})).unwrap();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Physical Setup Apply should retain a custom zone plan only when no revision changed.
/// An independent pending rule draft keeps the same modal open across both outcomes.
#[test]
fn named_plane_preview_survives_only_unchanged_physical_apply() {
    let (mut h, f) = fixture(1600.);
    let view = h.state().views.active.id().0;
    let layer = f.layers[1];
    let before_snapshot = h.state().session.snapshot().unwrap();
    let setup = json!(before_snapshot.board_setup().unwrap());
    let revision = h.state().session.revision();
    rpc(
        &mut h,
        SET_BOARD_SETUP,
        json!({"board":f.board,"expected_revision":revision,"setup":setup,"reference_intent":{"plane_defaults":[{"layer":layer,"net":f.ground}]}}),
    )
    .unwrap();
    let revision = h.state().session.revision();
    let snapshot = h.state().session.snapshot().unwrap();
    let before = encode_documents(snapshot.clone()).unwrap();
    let options = Options { connection: Connection::Solid, ..Options::default() };
    let mut checked = json!({"board":f.board,"layer":layer,"expected_revision":revision,"options":options});
    checked["acceptance"] = rpc(&mut h, PREVIEW_PLANE_ZONE, checked.clone()).unwrap()["acceptance"].clone();
    let set_text = |h: &mut Harness<'_, PcbApp>, key: &str, label: &str, text: &str| {
        h.get_by_role_and_label(egui::Role::TextInput, label).scroll_to_me();
        h.run();
        named(h, key);
        input(h, "ui.key", json!({"window":0,"key":"A","modifiers":{"command":true}}));
        input(h, "ui.text", json!({"window":0,"text":text}));
    };
    h.run();
    open(&mut h);
    named(&mut h, &format!("{REF}:tab:generate"));
    let scope = format!("{REF}:generate:options");
    let create = format!("{REF}:generate:create");
    let solid = "Priority 0 · Solid connection · Clearance: board rules";
    named(&mut h, &scope);
    select(&mut h, &format!("{scope}:connection"), "solid");
    named(&mut h, &scope);
    named(&mut h, &format!("{REF}:generate:preview"));
    h.get_by_label(solid);

    named(&mut h, "board_setup:page:board_defaults");
    let rules = format!("board_rules:{view}:{}", f.board);
    named(&mut h, &format!("{rules}:builtin"));
    set_text(&mut h, &format!("{rules}:clearance_nm"), "Copper clearance", "0.42 mm");
    named(&mut h, "board_setup:page:reference_planes");
    named(&mut h, "button:Apply board setup");
    assert!(matches!(&h.state().dialog, Dialog::BoardSetup(_)));
    assert_eq!(h.state().session.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    assert!(
        handles(&mut h, &create).iter().any(|row| row["name"] == create && row["enabled"] == true),
        "unchanged physical setup lost the reviewed zone"
    );
    h.get_by_label(solid);

    named(&mut h, "board_setup:page:layers");
    let name = snapshot.board_setup().unwrap().layers().iter().find(|value| value.id == layer).unwrap().name.as_str();
    set_text(&mut h, &format!("board_setup:layer:{layer}:name"), &format!("Layer name {name}"), "Reference copper retained ID");
    named(&mut h, "button:Apply board setup");
    assert_eq!(h.state().session.revision(), revision + 1);
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    assert_eq!(board.reference_intent().plane_default(layer), Some(f.ground));
    assert!(board.setup().unwrap().layers().iter().any(|value| value.id == layer && value.name == "Reference copper retained ID"));
    assert!(board.authored_rules().is_none());
    assert!(board.zones().is_empty());
    named(&mut h, "board_setup:page:board_defaults");
    assert_eq!(h.get_by_role_and_label(egui::Role::TextInput, "Copper clearance").value().as_deref(), Some("0.42 mm"));
    named(&mut h, "board_setup:page:reference_planes");
    named(&mut h, &format!("{REF}:tab:generate"));
    assert!(handles(&mut h, &create).is_empty(), "a real setup revision must revoke the old review");
    named(&mut h, "button:Cancel");
    checked["expected_revision"] = json!(revision + 1);
    assert!(rpc(&mut h, APPLY_PLANE_ZONE, checked).unwrap_err().contains("preview changed"));
    rpc(&mut h, "edit.undo", json!({})).unwrap();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// The actual Board Setup action confirms an exact existing zone on a board with an
/// off-layer arc, and offers a new zone for the other saved layer.
#[test]
fn named_plane_review_confirms_existing_zone_with_a_remote_arc() {
    use pcbcraft_engine::board::arc::SET_ARCS;

    let (mut h, f) = fixture(1600.);
    let board = f.board;
    let [top, existing, empty, _] = f.layers;
    let setup = h.state().session.project().unwrap().board_setup().unwrap().clone();
    let revision = h.state().session.revision();
    rpc(&mut h, SET_BOARD_SETUP, json!({"board":board,"expected_revision":revision,"setup":setup,"reference_intent":{"plane_defaults":[{"layer":existing,"net":f.ground},{"layer":empty,"net":f.ground}]}})).unwrap();
    let args = |revision| json!({"board":board,"layer":existing,"expected_revision":revision});
    let mut create = args(h.state().session.revision());
    let review = rpc(&mut h, PREVIEW_PLANE_ZONE, create.clone()).unwrap();
    create["acceptance"] = review["acceptance"].clone();
    let created = rpc(&mut h, APPLY_PLANE_ZONE, create).unwrap();
    assert_eq!(created["created"], true);
    let zone = &created["zone"];
    let revision = h.state().session.revision();
    rpc(&mut h, SET_ARCS, json!({"board":board,"expected_revision":revision,"arcs":[{"id":Uuid::from_u128(0x26338),"layer":top,"width_nm":200000,"direction":"clockwise","center":{"x_nm":18000000,"y_nm":8000000},"start":{"x_nm":19000000,"y_nm":8000000},"end":{"x_nm":18000000,"y_nm":9000000}}]})).unwrap();
    let session = &h.state().session;
    let revision = session.revision();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut confirm = args(revision);
    let review = rpc(&mut h, PREVIEW_PLANE_ZONE, confirm.clone()).unwrap();
    assert_eq!(&review["plan"]["existing_zone"], zone);
    confirm["acceptance"] = review["acceptance"].clone();
    let confirmed = rpc(&mut h, APPLY_PLANE_ZONE, confirm).unwrap();
    assert_eq!(confirmed["created"], false);
    assert_eq!(&confirmed["zone"], zone);
    h.run();

    open(&mut h);
    named(&mut h, &format!("{REF}:tab:generate"));
    let layer = format!("{REF}:generate:layer");
    let preview = format!("{REF}:generate:preview");
    let confirm = format!("{REF}:generate:create");
    select(&mut h, &layer, empty);
    named(&mut h, &preview);
    assert!(!handles(&mut h, &confirm).is_empty(), "a new zone can be created beside the arc");
    assert!(matches!(&h.state().dialog, Dialog::BoardSetup(edit) if edit.error.is_none()));
    select(&mut h, &layer, existing);
    named(&mut h, &preview);
    h.get_by_label("Confirm existing zone");
    named(&mut h, &confirm);
    h.get_by_label("The reviewed zone already exists. No change made.");
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// A named default change must not retarget either region on an already split Mixed layer.
/// GUI and direct live MCP refuse both authored blockers, but can confirm an exact existing zone.
#[test]
fn named_plane_review_refuses_split_mixed_layer_and_confirms_exact_match_without_editing() {
    let (mut h, f) = fixture(1600.);
    let layer = f.layers[1];
    let revision = h.state().session.revision();
    let mut setup = json!(h.state().session.project().unwrap().board_setup().unwrap());
    let layer_id = json!(layer);
    let stratum = setup["stackup"]["strata"].as_array_mut().unwrap().iter_mut().find(|row| row["layer"] == layer_id).unwrap();
    stratum["role"] = json!("mixed");
    rpc(
        &mut h,
        SET_BOARD_SETUP,
        json!({"board":f.board,"expected_revision":revision,"setup":setup,
        "reference_intent":{"plane_defaults":[{"layer":layer,"net":f.ground},{"layer":f.layers[2],"net":f.ground}]}}),
    )
    .unwrap();
    let revision = h.state().session.revision();
    let params = json!({"board":f.board,"expected_revision":revision,"layer":layer});
    let initial = rpc(&mut h, PREVIEW_PLANE_ZONE, params).unwrap();
    let polygon =
        |left, right, top, bottom| [(left, top), (right, top), (right, bottom), (left, bottom)].map(|(x_nm, y_nm)| json!({"x_nm":x_nm,"y_nm":y_nm}));
    let local = Options { priority: 10, connection: Connection::None, ..Options::default() };
    let foreign = Options { priority: 5, connection: Connection::Solid, ..Options::default() };
    for (net, points, holes, options) in [
        (f.supply, polygon(1_000_000, 5_000_000, 1_000_000, 5_000_000), vec![polygon(2_000_000, 3_000_000, 2_000_000, 3_000_000)], local),
        (f.ground, polygon(7_000_000, 9_000_000, 1_000_000, 3_000_000), vec![], foreign),
    ] {
        let revision = h.state().session.revision();
        rpc(
            &mut h,
            ADD_ZONE,
            json!({"board":f.board,"expected_revision":revision,"layer":layer,"net":net,"points":points,"holes":holes,"options":options}),
        )
        .unwrap();
    }
    h.run();
    let session = &h.state().session;
    let revision = session.revision();
    let original = encode_documents(session.snapshot().unwrap()).unwrap();
    let zones = session.project().unwrap().boards().next().unwrap().zones().to_vec();

    rpc(&mut h, pcbcraft_engine::UNFILL_ZONES, json!({"board":f.board})).unwrap();
    let target = h.state().session.project().unwrap().board_target().unwrap();
    let unfilled = h.state().session.zone_fill_status(target).unwrap();
    assert_eq!(unfilled["zone_fill"]["result"]["state"], "unfilled");
    let setup = json!(h.state().session.project().unwrap().board_setup().unwrap());
    let ground_zone = zones.iter().find(|zone| zone.net == f.ground).unwrap().id;
    let supply_zone = zones.iter().find(|zone| zone.net == f.supply).unwrap().id;
    let preview_args = |rev, intent: Option<Value>| {
        let mut args = json!({"board":f.board,"expected_revision":rev,"setup":setup});
        if let Some(intent) = intent {
            args["reference_intent"] = intent;
        }
        args
    };
    let changed_intent = json!({"plane_defaults":[{"layer":layer,"net":f.supply},{"layer":f.layers[2],"net":f.ground}]});
    let mcp = |h: &mut Harness<'_, PcbApp>, args| rpc(h, pcbcraft_engine::PREVIEW_BOARD_SETUP, args).unwrap()["board_setup_preview"].clone();
    let proposed = mcp(&mut h, preview_args(revision, Some(changed_intent.clone())));
    assert_eq!(proposed["can_apply"], true, "{proposed}");
    assert_eq!(
        proposed["changes"]["plane_default_zone_differences"],
        json!([{"layer":layer,"default_net":f.supply,"zones":[{"zone":ground_zone,"net":f.ground}]}]),
        "{proposed}"
    );
    let saved = mcp(&mut h, preview_args(revision, None));
    assert_eq!(saved["can_apply"], true, "{saved}");
    assert!(saved["changes"].get("reference_intent").is_none());
    assert_eq!(
        saved["changes"]["plane_default_zone_differences"],
        json!([{"layer":layer,"default_net":f.ground,"zones":[{"zone":supply_zone,"net":f.supply}]}])
    );
    let cleared = mcp(&mut h, preview_args(revision, Some(json!({}))));
    assert_eq!(cleared["can_apply"], true, "{cleared}");
    assert!(cleared["changes"].get("plane_default_zone_differences").is_none());
    let invalid = mcp(&mut h, preview_args(revision, Some(json!({"plane_defaults":[{"layer":layer,"net":Uuid::from_u128(0x26345)}]}))));
    assert_eq!(invalid["can_apply"], false, "{invalid}");
    assert!(invalid["changes"].get("plane_default_zone_differences").is_none());
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), original);
    assert_eq!(h.state().session.zone_fill_status(target).unwrap(), unfilled);
    // The default change is engine-authored now that the panel no longer stages defaults:
    // retarget the layer to supply without touching either zone.
    let setup = json!(h.state().session.project().unwrap().board_setup().unwrap());
    rpc(
        &mut h,
        SET_BOARD_SETUP,
        json!({"board":f.board,"expected_revision":revision,"setup":setup,
        "reference_intent":{"plane_defaults":[{"layer":layer,"net":f.supply},{"layer":f.layers[2],"net":f.ground}]}}),
    )
    .unwrap();
    h.run();
    let session = &h.state().session;
    assert_eq!(session.revision(), revision + 1);
    let board = session.project().unwrap().boards().next().unwrap();
    assert_eq!(board.reference_intent().plane_default(layer), Some(f.supply));
    assert_eq!(board.zones(), zones);
    let revision = session.revision();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let params = json!({"board":f.board,"expected_revision":revision,"layer":layer});
    let error = rpc(&mut h, PREVIEW_PLANE_ZONE, params.clone()).unwrap_err();
    assert!(zones.iter().all(|zone| error.contains(&zone.id.to_string())) && error.contains("explicit boundaries or holes"));
    let mut stale = params;
    stale["acceptance"] = initial["acceptance"].clone();
    assert_eq!(rpc(&mut h, APPLY_PLANE_ZONE, stale).unwrap_err(), error);

    let preview = format!("{REF}:generate:preview");
    let create = format!("{REF}:generate:create");
    open(&mut h);
    named(&mut h, &format!("{REF}:tab:generate"));
    select(&mut h, &format!("{REF}:generate:layer"), layer);
    named(&mut h, &preview);
    assert!(handles(&mut h, &create).is_empty());
    assert!(handles(&mut h, &format!("{REF}:generate:discard")).is_empty());
    assert!(matches!(&h.state().dialog, Dialog::BoardSetup(edit) if edit.error.as_deref().is_some_and(|msg| {
        zones.iter().all(|zone| msg.contains(&zone.id.to_string())) && msg.contains("explicit boundaries or holes")
    })));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    named(&mut h, "button:Cancel");
    rpc(&mut h, "edit.undo", json!({})).unwrap();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), original);
    rpc(&mut h, "edit.redo", json!({})).unwrap();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);

    let revision = h.state().session.revision();
    rpc(&mut h, ADD_ZONE, json!({"board":f.board,"expected_revision":revision,"layer":layer,"net":f.supply,"points":initial["plan"]["points"]}))
        .unwrap();
    h.run();
    let session = &h.state().session;
    let revision = session.revision();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    open(&mut h);
    named(&mut h, &format!("{REF}:tab:generate"));
    named(&mut h, &preview);
    named(&mut h, &create);
    assert!(matches!(&h.state().dialog, Dialog::BoardSetup(edit) if edit.error.is_none()));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Named controls stage only the binding chosen by the user, and the modal's normal Apply
/// makes one shared edit. Reopening, plain Apply, and Cancel do not reaffirm a split net;
/// confirming an existing plane zone on a different net must preserve the pending choice.
#[test]
fn named_split_reaffirmation_is_explicit_per_binding() {
    use pcbcraft_engine::board::reference_intent::{ReferenceBinding, ReferenceBindingState, ReferenceSide};

    let (mut h, f) = fixture(1600.);
    let profile = Uuid::from_u128(71);
    let default = ReferenceBinding::PlaneDefault { layer: f.layers[1] };
    let below = ReferenceBinding::ProfileSide { profile, signal_layer: f.layers[0], side: ReferenceSide::Below };
    let binding_states = |h: &Harness<'_, PcbApp>| {
        let board = h.state().session.project().unwrap().boards().next().unwrap();
        (board.reference_binding_state(default).unwrap(), board.reference_binding_state(below).unwrap())
    };
    let app = h.state_mut();
    let project = app.session.project().unwrap();
    let old_wire = project.wires()[0].id();
    let from: Vec<_> = project.symbols().iter().take(2).map(|symbol| json!({"symbol":symbol.id(),"terminal":"1"})).collect();
    let setup = project.board_setup().unwrap().clone();
    let run = |app: &mut PcbApp, command, mut params: Value| {
        params["expected_revision"] = json!(app.session.revision());
        app.run(command, &params);
        assert_eq!(app.message, None, "{command}");
    };
    for (index, pin) in from.into_iter().enumerate() {
        run(app, PLACE_RESISTOR, json!({"x_nm":index as i64 * 25_400_000,"y_nm":-25_400_000}));
        let branch = app.session.project().unwrap().symbols().last().unwrap().id();
        run(app, CONNECT_PINS, json!({"from":pin,"to":{"symbol":branch,"terminal":"1"}}));
    }
    run(
        app,
        SET_BOARD_SETUP,
        json!({"board":f.board,"setup":setup,"reference_intent":{
        "plane_defaults":[{"layer":f.layers[1],"net":f.ground},{"layer":f.layers[2],"net":f.supply}],"profiles":[{"id":profile,"name":"Return",
        "signals":[{"signal_layer":f.layers[0],"below":{"layer":f.layers[1],"net":f.ground}}]}]}}),
    );
    let generation_args = |revision| json!({"board":f.board,"layer":f.layers[2],"expected_revision":revision});
    let mut create = generation_args(h.state().session.revision());
    create["acceptance"] = rpc(&mut h, PREVIEW_PLANE_ZONE, create.clone()).unwrap()["acceptance"].clone();
    let created = rpc(&mut h, APPLY_PLANE_ZONE, create).unwrap();
    assert_eq!(created["created"], true);
    assert_eq!(binding_states(&h), (ReferenceBindingState::Ready, ReferenceBindingState::Ready));
    run(h.state_mut(), pcbcraft_engine::DELETE_WIRE, json!({"wire":old_wire}));
    h.run();
    let split = (ReferenceBindingState::Split, ReferenceBindingState::Split);
    assert_eq!(binding_states(&h), split);
    let revision = h.state().session.revision();
    let reaffirm = format!("{REF}:profile:{profile}:{}:below:reaffirm", f.layers[0]);
    let mut confirm = generation_args(revision);
    let review = rpc(&mut h, PREVIEW_PLANE_ZONE, confirm.clone()).unwrap();
    assert_eq!(review["plan"]["existing_zone"], created["zone"]);
    confirm["acceptance"] = review["acceptance"].clone();
    let result = rpc(&mut h, APPLY_PLANE_ZONE, confirm).unwrap();
    assert_eq!(result["created"], false);
    assert_eq!(result["zone"], created["zone"]);
    open(&mut h);
    named(&mut h, "button:Apply board setup");
    assert_eq!(h.state().session.revision(), revision);
    open(&mut h);
    named(&mut h, &reaffirm);
    assert_eq!(h.state().session.revision(), revision);
    named(&mut h, "button:Cancel");
    assert_eq!(binding_states(&h), split);
    // An unrelated Bottom arc must not prevent the same saved reference recovery.
    run(
        h.state_mut(),
        pcbcraft_engine::board::arc::SET_ARCS,
        json!({"board":f.board,"arcs":[{
        "id":Uuid::from_u128(0x26363),"layer":f.layers[3],"width_nm":200000,"direction":"clockwise",
        "center":{"x_nm":18000000,"y_nm":8000000},"start":{"x_nm":19000000,"y_nm":8000000},"end":{"x_nm":18000000,"y_nm":9000000}}]}),
    );
    h.run();
    let revision = h.state().session.revision();
    let split_bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    assert_eq!(binding_states(&h), split);
    open(&mut h);
    named(&mut h, &reaffirm);
    let pending = "Reaffirmation pending. Apply board setup to save it.";
    h.get_by_label(pending);
    named(&mut h, &format!("{REF}:tab:generate"));
    select(&mut h, &format!("{REF}:generate:layer"), f.layers[2]);
    named(&mut h, &format!("{REF}:generate:preview"));
    h.get_by_label("Confirm existing zone");
    named(&mut h, &format!("{REF}:generate:create"));
    h.get_by_label("The reviewed zone already exists. No change made.");
    assert!(handles(&mut h, &format!("{REF}:generate:create")).is_empty());
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), split_bytes);
    assert_eq!(binding_states(&h), split);
    named(&mut h, &format!("{REF}:tab:profiles"));
    h.get_by_label(pending);
    named(&mut h, "button:Apply board setup");
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(binding_states(&h), (ReferenceBindingState::Split, ReferenceBindingState::Ready), "the profile side alone was reaffirmed");
    rpc(&mut h, "edit.undo", json!({})).unwrap();
    assert_eq!(binding_states(&h), split);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), split_bytes);
}

/// Creating a Board-Outline-tied plane with 0.5 mm pullback through the Board Setup UI tracks
/// outline edits in the same undo step, and Zone Properties' Break outline tie detaches it.
#[test]
fn named_tied_plane_generation_and_properties_break_tie() {
    use pcbcraft_engine::{SET_DRAWING, board::zones::OutlineTie, schematic::Point};

    let (mut h, f) = fixture(1600.);
    h.set_size(egui::vec2(1600., 1500.));
    h.run();
    open(&mut h);
    named(&mut h, &format!("{REF}:tab:generate"));
    select(&mut h, &format!("{REF}:generate:layer"), f.layers[1]);
    select(&mut h, &format!("{REF}:generate:net"), f.ground);
    let scope = format!("{REF}:generate:options");
    named(&mut h, &scope);
    h.get_by_label("Tie to Board Outline").scroll_to_me();
    h.run();
    named(&mut h, &format!("{REF}:generate:tie_to_outline"));
    h.get_by_role_and_label(egui::Role::TextInput, "Outline pullback").scroll_to_me();
    h.run();
    named(&mut h, &format!("{REF}:generate:pullback"));
    input(&mut h, "ui.key", json!({"window":0,"key":"A","modifiers":{"command":true}}));
    input(&mut h, "ui.text", json!({"window":0,"text":"0.5 mm"}));
    input(&mut h, "ui.key", json!({"window":0,"key":"Tab"}));
    h.get_by_label("Preview whole-board zone").scroll_to_me();
    h.run();
    named(&mut h, &format!("{REF}:generate:preview"));
    let pullback_text = units::edit_label(500_000, h.state().preferences.units);
    h.get_by_label(&format!("Outline pullback: {pullback_text} · Tied to Board Outline")).scroll_to_me();
    h.run();
    h.get_by_label("Create plane zone").scroll_to_me();
    h.run();
    named(&mut h, &format!("{REF}:generate:create"));
    named(&mut h, "button:Cancel");

    let board = h.state().session.project().unwrap().boards().next().unwrap();
    let [zone] = board.zones() else { panic!("one tied plane expected") };
    let zone_id = zone.id;
    assert_eq!(zone.outline_tie, Some(OutlineTie { pullback_nm: 500_000 }));
    assert_eq!(
        zone.points,
        [
            Point { x_nm: 500_000, y_nm: 500_000 },
            Point { x_nm: 20_500_000, y_nm: 500_000 },
            Point { x_nm: 20_500_000, y_nm: 11_500_000 },
            Point { x_nm: 500_000, y_nm: 11_500_000 },
        ]
    );

    // Moving the right outline edge by +2 mm moves the tied plane edge by +2 mm in one undo step.
    let outline_id = board.drawings()[0].id;
    let expanded = [(0, 0), (23_000_000, 0), (23_000_000, 12_000_000), (0, 12_000_000)].map(|(x_nm, y_nm)| json!({"x_nm":x_nm,"y_nm":y_nm}));
    let rev = h.state().session.revision();
    rpc(&mut h, SET_DRAWING, json!({"board":f.board,"expected_revision":rev,"drawing":outline_id,"points":expanded,"closed":true})).unwrap();
    h.run();
    assert_eq!(h.state().session.revision(), rev + 1);
    let moved_plane = [
        Point { x_nm: 500_000, y_nm: 500_000 },
        Point { x_nm: 22_500_000, y_nm: 500_000 },
        Point { x_nm: 22_500_000, y_nm: 11_500_000 },
        Point { x_nm: 500_000, y_nm: 11_500_000 },
    ];
    assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().zones()[0].points, moved_plane);

    // Select the tied zone and break its tie in Properties.
    let view_id = h.state().views.active.id().0;
    h.state_mut().views.active.board.properties_collapsed = false;
    h.state_mut().views.active.board.zones.selected = Some(zone_id.to_string());
    h.run();
    h.get_by_label("Break outline tie").scroll_to_me();
    h.run();
    named(&mut h, &format!("zone_properties:{view_id}:{zone_id}:break_outline_tie"));
    assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().zones()[0].outline_tie, None);

    // Subsequent outline edit leaves the untied plane unchanged.
    let wider = [(0, 0), (25_000_000, 0), (25_000_000, 12_000_000), (0, 12_000_000)].map(|(x_nm, y_nm)| json!({"x_nm":x_nm,"y_nm":y_nm}));
    let rev = h.state().session.revision();
    rpc(&mut h, SET_DRAWING, json!({"board":f.board,"expected_revision":rev,"drawing":outline_id,"points":wider,"closed":true})).unwrap();
    h.run();
    assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().zones()[0].points, moved_plane);
}
