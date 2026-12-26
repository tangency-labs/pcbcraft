//! Exercise the authenticated socket and editor handoff for native reference checks.
use super::*;
use craft_control::loopback::Connection;
use pcbcraft_engine::{ADD_TRACKS, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR, UNFILL_ZONES, board::view::BoardTarget};

/// Author one straight signal track and an active reference net on the other copper layer.
fn fixture() -> (PcbApp, egui::Context, BoardTarget, Value) {
    let mut app = PcbApp::default();
    let ctx = egui::Context::default();
    app.session.apply("project.new", &json!({"create_board":true})).unwrap();
    let board = app.session.project().unwrap().board_target().unwrap();
    let edit = |session: &mut Session, command, mut params: Value| {
        params["expected_revision"] = json!(session.revision());
        session.apply(command, &params).unwrap_or_else(|error| panic!("{command}: {error}"));
    };
    edit(&mut app.session, INITIALIZE_BOARD_SETUP, json!({"board":board.board,"copper_layers":2}));
    for x in [0, 25_400_000] {
        edit(&mut app.session, PLACE_RESISTOR, json!({"x_nm":x,"y_nm":0}));
    }
    let project = app.session.project().unwrap();
    let pins: Vec<_> = project.symbols().iter().map(|symbol| json!({"symbol":symbol.id(),"terminal":"1"})).collect();
    edit(&mut app.session, CONNECT_PINS, json!({"from":pins[0],"to":pins[1]}));
    let project = app.session.project().unwrap();
    let net = project.inspect_net_registry().unwrap()["nets"][0]["id"].clone();
    assert!(!net.is_null());
    let layers: Vec<_> = project.board_setup().unwrap().copper_stack().map(|copper| copper.layer).collect();
    edit(
        &mut app.session,
        ADD_TRACKS,
        json!({"board":board.board,"layer":layers[0],"width_nm":250_000,"points":[{"x_nm":0,"y_nm":0},{"x_nm":4_000_000,"y_nm":0}]}),
    );
    let track = app.session.project().unwrap().board_view(board).unwrap().tracks()[0].id;
    let params = json!({"board":board.board,"track":track,"expected_revision":app.session.revision(),"references":{
        "below":{"layer":layers[1],"net":net}
    }});
    app.live_control =
        Some(LiveControl::start_with_waits(&ctx, Waits { command: Duration::from_millis(100), deferred: Duration::from_secs(10) }).unwrap());
    (app, ctx, board, params)
}

/// Admit a versioned call through the socket and actual editor router, without polling its job.
fn admit(app: &mut PcbApp, ctx: &egui::Context, params: &Value) -> Connection {
    let body = json!({"method":"engine.execute_versioned","params":{"command":reference_check::CHECK,
        "version":pcbcraft_engine::command_api::COMMAND_API_VERSION,"inspect":false,"params":params}});
    let endpoint = app.live_control.as_ref().unwrap();
    let client = Connection::connect(endpoint.port(), &endpoint.token, body, Duration::from_secs(10)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        app.poll_live_control(ctx);
        if let Some(pending) = &app.remote_check.request {
            assert!(pending.request.deadline > deadline, "reference check must get the deferred wait");
            return client;
        }
        assert!(Instant::now() < deadline, "the editor did not defer the reference check");
        thread::yield_now();
    }
}

/// Native live checks return the engine report, not a UI ticket, and do not edit or refill.
#[test]
fn deferred_reference_check_returns_the_shared_read_only_report() {
    let (mut app, ctx, board, params) = fixture();
    let before = app.session.snapshot().unwrap();
    let fill = app.session.zone_fill_status(board).unwrap();
    let expected = app.session.execute(reference_check::CHECK, &params).unwrap();
    let mut client = admit(&mut app, &ctx, &params);
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.remote_check.queue.busy() {
        app.native_project_tick(&ctx, Duration::ZERO);
        assert!(Instant::now() < deadline, "the deferred reference check did not finish");
        thread::yield_now();
    }
    let reply = client.receive(4096).unwrap().unwrap();
    assert_eq!(reply["result"], expected, "{reply}");
    assert_eq!(reply["result"]["reference_copper"]["references"][0]["geometry"]["state"], "uncovered");
    assert_eq!(app.session.revision(), params["expected_revision"].as_u64().unwrap());
    assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
    assert_eq!(app.session.zone_fill_status(board).unwrap(), fill);
}

/// Each blocking check can capture and deliver its own report while a swap occupies its
/// slot. Disconnect the swap peer before polling so cancellation cannot consume the check.
#[test]
fn swap_proposal_leaves_blocking_check_admission_available() {
    let (mut app, ctx, _, reference) = fixture();
    let swap = json!({"method":"engine.execute","params":{"command":swap_proposal::PROPOSE_SWAPS,"params":{"limit":1}}});
    for (command, params, report) in [
        (reference_check::CHECK, reference, "reference_copper"),
        (model_states::INSPECT_MODEL_STATES, json!({}), "model_states"),
        (pcbcraft_engine::CHECK_DESIGN, json!({}), "design_check"),
    ] {
        let (preview, disconnect) = app.begin_test_live_request(&ctx, swap.clone());
        assert!(app.remote_check.swap_queue.busy() && !app.remote_check.queue.busy());
        let body = json!({"method":"engine.execute","params":{"command":command,"params":params}});
        let (check, _) = app.begin_test_live_request(&ctx, body);
        assert!(app.remote_check.queue.busy() && check.try_recv().is_err());
        disconnect();
        for _ in 0..100 {
            app.poll_remote_check(&ctx);
        }
        assert_eq!(preview.try_recv().unwrap()["code"], "cancelled");
        let reply = check.try_recv().unwrap();
        assert!(reply["result"].get(report).is_some(), "{command}: {reply}");
        assert!(app.remote_check.idle());
    }
}

/// Explicit unfill revokes a queued observation even when the typed revision pin still matches.
#[test]
fn deferred_reference_check_rejects_same_revision_fill_revocation() {
    let (mut app, ctx, board, params) = fixture();
    let revision = app.session.revision();
    let mut client = admit(&mut app, &ctx, &params);
    app.session.execute(UNFILL_ZONES, &json!({"board":board.board})).unwrap();
    assert_eq!(app.session.revision(), revision);
    app.poll_remote_check(&ctx);
    let reply = client.receive(4096).unwrap().unwrap();
    assert_eq!(reply["code"], "stale_revision", "{reply}");
    assert_eq!(reply["details"], json!({"current_revision":revision}));
    assert!(reply.get("result").is_none());
    assert!(app.remote_check.request.is_none());
}
