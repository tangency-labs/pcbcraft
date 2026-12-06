//! Exercise the native reference check and ordinary zone repair in a cold editor.
use super::*;

/// Author a known split-plane control with real registered signal and ground nets.
fn reference_fixture(session: &mut pcbcraft_engine::Session) -> (uuid::Uuid, uuid::Uuid) {
    use pcbcraft_engine::{
        ADD_DRAWING, ADD_TRACKS, ADD_VIA, INITIALIZE_BOARD_SETUP, INITIALIZE_UPDATE_BASELINE, PLACE_FOOTPRINT, PLACE_SYMBOL, SET_BOARD_SETUP,
        SET_FOOTPRINT_TRANSFORM, board::zones::ADD_ZONE, net_labels, nets,
    };
    let edit = |session: &mut pcbcraft_engine::Session, id, mut params: Value| {
        params["expected_revision"] = json!(session.revision());
        session.execute(id, &params).unwrap_or_else(|error| panic!("{id}: {error}"))
    };
    let point = |x_nm, y_nm| json!({"x_nm":x_nm,"y_nm":y_nm});
    let rectangle = |x0, y0, x1, y1| [point(x0, y0), point(x1, y0), point(x1, y1), point(x0, y1)];
    let project = session.inspect()["project"].clone();
    let board = &project["boards"][0]["id"];
    let sheet = &project["sheets"][0]["id"];
    let scope = json!({"kind":"board","id":board});
    edit(session, INITIALIZE_BOARD_SETUP, json!({"board":board,"copper_layers":4}));
    let setup = session.inspect()["project"]["board"]["setup"].clone();
    let layers: Vec<_> =
        setup["stackup"]["strata"].as_array().unwrap().iter().filter(|row| row["kind"] == "copper").map(|row| &row["layer"]).collect();
    let [front, plane_a, plane_b, back] = layers.as_slice() else { panic!("four copper layers expected") };
    let outline = &setup["layers"].as_array().unwrap().iter().find(|row| row["purpose"] == "outline").unwrap()["id"];
    edit(session, ADD_DRAWING, json!({"board":board,"layer":outline,"points":rectangle(0, 0, 30_000_000, 20_000_000),"closed":true}));
    for (index, (x, y, pth)) in
        [(5_000_000, 10_000_000, false), (25_000_000, 10_000_000, false), (7_000_000, 12_000_000, true)].into_iter().enumerate()
    {
        edit(session, PLACE_SYMBOL, json!({"sheet":sheet,"definition":"resistor","x_nm":0,"y_nm":index as i64 * 12_700_000}));
        let current = session.inspect();
        let reference = format!("R{}", index + 1);
        let symbol = current["project"]["schematic"]["symbols"].as_array().unwrap().iter().find(|symbol| symbol["reference"] == reference).unwrap();
        let center_x = x + if index == 1 {
            525_000
        } else if pth {
            -1_270_000
        } else {
            -525_000
        };
        edit(
            session,
            PLACE_FOOTPRINT,
            json!({"board":board,"sheet":sheet,"symbol":symbol["id"],"definition":if pth { "header-1x02-254" } else { "resistor-0402" },"mapping":{"1":"2","2":"1"},"x_nm":center_x,"y_nm":y}),
        );
        if index == 1 {
            let placed = session.inspect();
            let footprint =
                placed["project"]["board"]["footprints"].as_array().unwrap().iter().find(|fp| fp["component"] == symbol["component_id"]).unwrap();
            edit(
                session,
                SET_FOOTPRINT_TRANSFORM,
                json!({"board":board,"footprint":footprint["id"],"x_nm":center_x,"y_nm":y,"rotation":0,"side":"back"}),
            );
        }
        let pin = symbol["pins"].as_array().unwrap().iter().find(|pin| pin["number"] == "1").unwrap();
        edit(
            session,
            net_labels::ADD,
            json!({"sheet":sheet,"style":"local","name":if pth { "GND" } else { "SIG" },"x_nm":pin["x_nm"],"y_nm":pin["y_nm"]}),
        );
        if index != 0 {
            edit(session, nets::PROMOTE, json!({"board":board,"sheet":sheet,"anchor":{"symbol":symbol["id"],"terminal":"1"}}));
        }
    }
    let net_state = session.inspect();
    let gnd = &net_state["project"]["net_registry"]["nets"].as_array().unwrap().iter().find(|net| net["name"] == "GND").unwrap()["id"];
    edit(session, INITIALIZE_UPDATE_BASELINE, json!({"board":board}));
    let signal_at = point(15_000_000, 10_000_000);
    let nominee_at = point(15_000_000, 11_500_000);
    edit(
        session,
        ADD_TRACKS,
        json!({"board":board,"layer":front,"points":[point(5_000_000,10_000_000),signal_at,point(25_000_000,10_000_000)],"width_nm":250_000,"layer_changes":[{"at":1,"layer":back}],"via_diameter_nm":600_000,"via_drill_nm":300_000}),
    );
    for (layer, points) in
        [(plane_a, rectangle(4_000_000, 9_000_000, 23_000_000, 13_000_000)), (plane_b, rectangle(12_000_000, 7_000_000, 27_000_000, 13_000_000))]
    {
        edit(
            session,
            ADD_ZONE,
            json!({"board":board,"layer":layer,"net":gnd,"points":points,"options":{"connection":"solid","priority":0,"thermal_gap_nm":300_000,"spoke_width_nm":300_000,"min_island_area_nm2":0,"remove_unconnected_islands":false}}),
        );
    }
    let net_target = json!({"kind":"persistent","project":project["id"],"scope":scope,"net":gnd});
    edit(session, ADD_VIA, json!({"board":board,"at":nominee_at,"target":net_target,"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    let profile = uuid::Uuid::from_u128(1);
    edit(
        session,
        SET_BOARD_SETUP,
        json!({"board":board,"setup":setup,"reference_intent":{"profiles":[{"id":profile,"name":"Signal references","signals":[{"signal_layer":front,"below":{"layer":plane_a,"net":gnd}},{"signal_layer":back,"above":{"layer":plane_b,"net":gnd}}]}]}}),
    );
    (serde_json::from_value(board.clone()).unwrap(), profile)
}

/// Open a packed board in a fresh editor, reveal an actual wrong-net outline, and repair
/// it through ordinary Properties. Auto-pour must not silently refresh the reference report.
#[test]
fn cold_reference_reveal_repairs_wrong_net_zone_through_properties() {
    use pcbcraft_engine::{
        ADD_TRACKS, Session,
        board::{
            reference_check::CHECK,
            zones::{ADD_ZONE, Connection, Options, SET_ZONE},
        },
        net_labels, nets,
        persistence::{encode_documents, encode_packed},
    };

    let mut source = Session::default();
    source.execute("project.new", &json!({"name":"Reference zone repair","create_board":true})).unwrap();
    let (board, profile) = reference_fixture(&mut source);
    let target = source.project().unwrap().board_target().unwrap();
    let view = source.project().unwrap().board_view(target).unwrap();
    let front = view.setup().unwrap().copper_stack().next().unwrap().layer;
    let reference = view.reference_intent().profile(profile).unwrap().signal(front).unwrap().below.unwrap();
    let ground = view.zones().iter().find(|zone| zone.layer == reference.layer).unwrap().clone();
    let edit = |s: &mut Session, id, mut params: Value| {
        params["expected_revision"] = json!(s.revision());
        s.execute(id, &params).unwrap();
    };
    edit(&mut source, net_labels::ADD, json!({"style":"local","name":"VCC","x_nm":30000000,"y_nm":30000000}));
    let label = source.project().unwrap().net_labels().last().unwrap().object_id();
    edit(&mut source, nets::PROMOTE, json!({"anchor":{"net_label":label}}));
    let nets = source.project().unwrap().inspect_net_registry().unwrap();
    let net = nets["nets"].as_array().unwrap().iter().find(|row| row["name"] == "VCC").unwrap()["id"].clone();
    let point = |x_nm, y_nm| json!({"x_nm":x_nm,"y_nm":y_nm});
    edit(&mut source, SET_ZONE, json!({"board":board,"zone":ground.id,"options":Options {priority:1,..ground.options}}));
    edit(&mut source, ADD_TRACKS, json!({"board":board,"layer":front,"width_nm":250000,"points":[point(8000000,10700000),point(12000000,10700000)]}));
    edit(
        &mut source,
        ADD_ZONE,
        json!({"board":board,"layer":reference.layer,"net":net,
        "points":[point(9500000,2000000),point(10750000,2000000),point(10750000,18000000),point(9500000,18000000)],
        "options":Options{connection:Connection::Solid,priority:10,..Options::default()}}),
    );
    let snapshot = source.snapshot().unwrap();
    let view = snapshot.board_view(target).unwrap();
    let zone = view.zones().iter().find(|zone| json!(zone.net) == net).unwrap().id;
    let track = view.tracks().iter().find(|track| track.layer == front && track.start.y_nm == 10700000).unwrap().id;
    let original = encode_documents(snapshot.clone()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = pcbcraft_storage::plain_path_if_equivalent(dir.path().canonicalize().unwrap()).join("reference-split.pc");
    let archive = encode_packed(snapshot).unwrap();
    std::fs::write(&path, &archive).unwrap();

    let mut h = crate::tests::startup_harness();
    h.set_size(egui::vec2(1600., 1050.));
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    command(&mut h, "file.open", json!({"path":path})).unwrap();
    let wait = |h: &mut Harness<'_, PcbApp>, condition: &dyn Fn(&PcbApp) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !condition(h.state()) {
            assert!(Instant::now() < deadline, "editor operation did not finish");
            tick(h);
            std::thread::yield_now();
        }
        h.run();
    };
    wait(&mut h, &|app| !app.files.busy());
    assert_eq!(h.state().files.inspect(&h.state().session)["last"]["status"], "succeeded");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), original);
    let view = h.state().views.active.id().0;
    command(&mut h, "view.set_workspace", json!({"view":view,"workspace":"board"})).unwrap();
    h.run();
    let view = h.state().views.active.id().0;
    let opening = h.state().session.history_root_revision();
    let revision = h.state().session.revision();
    let pick = |h: &mut Harness<'_, PcbApp>, x, y| {
        let at = project(h, view, x, y).unwrap();
        assert_eq!(at["uncovered"], true, "{at}");
        command(h, "ui.click", json!({"window":0,"layout":at["layout"],"target":{"x":at["x"],"y":at["y"]}})).unwrap();
        assert_eq!(finish(h)["state"], "completed");
        h.run();
    };
    let fresh = |app: &PcbApp| app.session.project().unwrap().board_view(target).unwrap().completed_zone_fill().is_some();
    wait(&mut h, &fresh);
    let see_reference = format!("board_layer:{view}:{}:visibility", reference.layer);
    click_handle(&mut h, &see_reference);
    assert!(h.state().views.active.board.hidden_layers.contains(&reference.layer.to_string()));
    pick(&mut h, 9000000, 10700000);
    assert_eq!(h.state().views.active.board.tracks.selected, [track].into());
    click_handle(&mut h, "tab:Analyze");
    click_handle(&mut h, "toolbar:Checks:Reference copper");
    click_handle(&mut h, "reference_copper:profile");
    click_handle(&mut h, &format!("reference_copper:profile:{profile}"));
    let check = |h: &mut Harness<'_, PcbApp>| {
        click_handle(h, "reference_copper:check");
        wait(h, &|app| !app.views.active.board.reference_check.pending());
    };
    // The generic live dispatcher deliberately refuses synchronous checks. Use the
    // engine oracle against the same current fill; named input drives the actual card.
    let oracle = |h: &mut Harness<'_, PcbApp>| {
        let session = &mut h.state_mut().session;
        let params = json!({"board":board,"track":track,"profile":profile,"expected_revision":session.revision()});
        session.execute(CHECK, &params).unwrap()["reference_copper"].clone()
    };
    check(&mut h);
    let before = oracle(&mut h);
    let row = &before["references"][0];
    assert_eq!(row["reference"], json!(reference));
    assert_eq!(row["geometry"]["state"], "uncovered", "{before}");
    let findings = row["geometry"]["findings"].as_array().unwrap();
    let wrong = findings.iter().position(|f| f["kind"] == "wrong_net" && f["zone"] == json!(zone)).unwrap();
    let locate = format!("reference_copper:locate:{}:{wrong}", reference.layer);
    h.get_by_label("Reveal VCC zone");
    click_handle(&mut h, &locate);
    let location = |app: &PcbApp| {
        let view = &app.views.active.board;
        let board = app.session.project().unwrap().board_view(target).unwrap();
        view.reference_check.location(&app.session, target, PcbApp::reference_check_selection(&app.views.active, board))
    };
    let marker = location(h.state()).unwrap();
    assert_eq!(marker.zone, Some(zone));
    assert_eq!(json!(marker.bounds_nm), findings[wrong]["bounds_nm"]);
    assert_eq!(h.state().views.active.board.tracks.selected, [track].into());
    assert!(!h.state().views.active.board.hidden_layers.contains(&reference.layer.to_string()));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), original);
    // Pick the far edge, not an edge adjacent to the local gap. A witness-only zoom
    // cannot expose this editable outline without additional camera movement.
    let far_edge = (10_125_000, 2_000_000);
    pick(&mut h, far_edge.0, far_edge.1);
    assert!(h.state().views.active.board.zones.selection().contains(&zone));
    let priority = format!("zone_properties:{view}:{zone}:priority");
    replace_named_text(&mut h, &priority, "0");
    assert_eq!(h.state().session.revision(), revision);
    command(&mut h, "ui.key", json!({"window":0,"key":"Enter"})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(h.state().session.history_root_revision(), opening);
    wait(&mut h, &fresh);
    // Compare authored documents to the result of precisely one ordinary zone change.
    let mut expected = Session::default();
    expected.open_snapshot(source.snapshot().unwrap());
    let mut options = expected.project().unwrap().board_view(target).unwrap().zones().iter().find(|row| row.id == zone).unwrap().options.clone();
    options.priority = 0;
    edit(&mut expected, SET_ZONE, json!({"board":board,"zone":zone,"options":options}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), encode_documents(expected.snapshot().unwrap()).unwrap());
    pick(&mut h, 9000000, 10700000);
    assert_eq!(h.state().views.active.board.tracks.selected, [track].into());
    assert!(location(h.state()).is_none());
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":locate})).is_err());
    h.get_by_label("The board or fill changed. Check again before using the result.");
    check(&mut h);
    h.get_by_label("Retained zone fill spans the whole projection.");
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":locate})).is_err());
    let after = oracle(&mut h);
    assert_eq!(after["profile"], json!(profile));
    assert_eq!(after["references"][0]["reference"], json!(reference));
    assert_eq!(after["references"][0]["geometry"]["state"], "covered", "{after}");
    assert_ne!(before["fill_generation"], after["fill_generation"]);
    click_handle(&mut h, "button:Undo");
    wait(&mut h, &fresh);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), original);
    assert!(location(h.state()).is_none());
    check(&mut h);
    h.get_by_label("Reveal VCC zone");
    assert_eq!(oracle(&mut h)["references"], before["references"]);
    assert_eq!(std::fs::read(&path).unwrap(), archive);
}
