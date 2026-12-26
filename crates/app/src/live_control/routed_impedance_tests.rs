//! Exercise the authenticated socket and deferred queue for `pcb.solve_routed_net` on a large
//! multi-group board. The performance harness runs the queue on the desktop worker thread.
use super::*;
use craft_control::loopback::Connection;
use pcbcraft_engine::{
    ADD_TRACKS, ADD_VIA, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR, SET_BOARD_SETUP,
    board::{
        impedance::SOLVE_ROUTED_NET,
        materials::{Construction, DielectricReport, DielectricValueKind, Material, MeasurementAxis, ReportBasis, Source as MaterialSource},
        setup::{BoardSetup, CopperRole, Stratum, ThicknessBasis},
    },
};

/// Build a board with 120 distinct width groups on one routed net so `pcb.solve_routed_net`
/// exercises both off-UI-thread geometry preparation and multi-page delivery.
fn large_board_fixture() -> (PcbApp, egui::Context, Value) {
    let mut app = PcbApp::default();
    let ctx = egui::Context::default();
    app.session.apply("project.new", &json!({"name":"Live routed impedance","create_board":true})).unwrap();
    let edit = |session: &mut Session, command, mut params: Value| {
        params["expected_revision"] = json!(session.revision());
        session.apply(command, &params).unwrap_or_else(|error| panic!("{command}: {error}"));
    };
    for x in [0, 25_400_000] {
        edit(&mut app.session, PLACE_RESISTOR, json!({"x_nm":x,"y_nm":0}));
    }
    let pins: Vec<_> = app.session.project().unwrap().symbols().iter().map(|s| json!({"symbol":s.id(),"terminal":"1"})).collect();
    edit(&mut app.session, CONNECT_PINS, json!({"from":pins[0],"to":pins[1]}));
    edit(&mut app.session, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));

    let mut material = Material::new("FR4-42".to_owned()).unwrap();
    material.dielectric = vec![DielectricReport {
        dk_millionths: Some(4_200_000),
        df_millionths: Some(18_000),
        frequency_hz: Some(1_000_000_000),
        method: Some("IPC-TM-650 2.5.5.9".to_owned()),
        value_kind: Some(DielectricValueKind::Test),
        basis: ReportBasis::Typical,
        source: MaterialSource {
            document: "Synthetic Laminate Datasheet".to_owned(),
            revision: Some("Rev A".to_owned()),
            locator: Some("Table 1".to_owned()),
        },
        temperature_milli_c: Some(23_000),
        axis: Some(MeasurementAxis::Z),
        glass_construction: Some("2116".to_owned()),
        resin_content_ppm: Some(540_000),
        specimen_thickness_nm: Some(120_000),
    }];
    let mat_ref = material.reference();
    let mut setup_json = serde_json::to_value(app.session.project().unwrap().board_setup().unwrap()).unwrap();
    setup_json["materials"] = json!([material]);
    setup_json["stackup"]["strata"][0]["thickness_nm"] = json!(35_000);
    setup_json["stackup"]["strata"][0]["thickness_basis"] = json!(ThicknessBasis::Nominal);
    setup_json["stackup"]["strata"][0]["role"] = json!(CopperRole::Signal);
    setup_json["stackup"]["strata"][1]["thickness_nm"] = json!(150_000);
    setup_json["stackup"]["strata"][1]["construction"] = json!(Construction::Core { material: Some(mat_ref), glass_construction: None });
    setup_json["stackup"]["strata"][2]["thickness_nm"] = json!(35_000);
    setup_json["stackup"]["strata"][2]["thickness_basis"] = json!(ThicknessBasis::Nominal);
    setup_json["stackup"]["strata"][2]["role"] = json!(CopperRole::Plane);
    setup_json["stackup"]["front_solder_mask"] = json!({"thickness_nm":20_000,"dk_millionths":3_800_000});
    let setup: BoardSetup = serde_json::from_value(setup_json).unwrap();
    edit(&mut app.session, SET_BOARD_SETUP, json!({"setup":setup}));

    let project = app.session.project().unwrap();
    let board = project.board_target().unwrap().board;
    let top = match &project.board_setup().unwrap().stackup().strata[0] {
        Stratum::Copper { layer, .. } => *layer,
        _ => panic!("expected front copper"),
    };
    let registry = project.inspect_net_registry().unwrap();
    let target = json!({"kind":"persistent","project":project.id(),"scope":registry["scope"],"net":registry["records"][0]["id"]});

    let mut x = 0_i64;
    edit(&mut app.session, ADD_VIA, json!({"board":board,"target":target,"at":{"x_nm":x,"y_nm":0},"via_diameter_nm":500_000,"via_drill_nm":300_000}));
    for i in 0..120_i64 {
        let next_x = x + 500_000;
        edit(
            &mut app.session,
            ADD_TRACKS,
            json!({
                "board":board,"layer":top,"width_nm":200_000 + i * 1_000,
                "points":[{"x_nm":x,"y_nm":0},{"x_nm":next_x,"y_nm":0}]
            }),
        );
        x = next_x;
    }

    app.live_control =
        Some(LiveControl::start_with_waits(&ctx, Waits { command: Duration::from_millis(100), deferred: Duration::from_secs(10) }).unwrap());
    let params = json!({"board":board,"target":target});
    (app, ctx, params)
}

/// Admit a versioned `pcb.solve_routed_net` call through the loopback socket and confirm the
/// editor defers it to the background check worker with the deferred timeout.
fn admit(app: &mut PcbApp, ctx: &egui::Context, params: &Value) -> Connection {
    let body = json!({"method":"engine.execute_versioned","params":{"command":SOLVE_ROUTED_NET,
        "version":pcbcraft_engine::command_api::COMMAND_API_VERSION,"inspect":false,"params":params}});
    let endpoint = app.live_control.as_ref().unwrap();
    let client = Connection::connect(endpoint.port(), &endpoint.token, body, Duration::from_secs(10)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        app.poll_live_control(ctx);
        if let Some(pending) = &app.remote_check.request {
            assert!(pending.request.deadline > deadline, "routed impedance solve must get the deferred wait");
            return client;
        }
        assert!(Instant::now() < deadline, "the editor did not defer pcb.solve_routed_net");
        thread::yield_now();
    }
}

/// Deferred live pages match direct execution and leave the project untouched.
#[test]
fn deferred_routed_impedance_pages_large_board() {
    let (mut app, ctx, base_params) = large_board_fixture();
    // Unit tests normally step the queue from poll(). Exercise the actual desktop worker
    // when available, sharing its capacity lock with the other native worker tests.
    #[cfg(feature = "performance-harness")]
    let _worker_lock = jobs::native_test_lock();
    #[cfg(feature = "performance-harness")]
    app.remote_check.queue.enable_native_worker();
    let before = app.session.snapshot().unwrap();
    // No direct call has run yet, so the worker must build the board geometry itself.
    let mut client0 = admit(&mut app, &ctx, &base_params);
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.remote_check.queue.busy() {
        app.native_project_tick(&ctx, Duration::ZERO);
        assert!(Instant::now() < deadline, "deferred pcb.solve_routed_net page 0 did not finish");
        thread::yield_now();
    }
    let reply0 = client0.receive(pcbcraft_mcp::live::MAX_REPLY_BYTES).unwrap().unwrap();
    let expected_p0 = app.session.execute(SOLVE_ROUTED_NET, &base_params).unwrap();
    assert_eq!(expected_p0["routed_impedance"]["group_count"], 120);
    assert_eq!(expected_p0["routed_impedance"]["returned_groups"], 100);
    assert_eq!(expected_p0["routed_impedance"]["next_offset"], 100);
    assert_eq!(expected_p0["routed_impedance"]["truncated"], true);
    assert_eq!(reply0["result"], expected_p0, "{reply0}");

    // Page 1 fetches the remaining 20 groups through the same deferred worker.
    let mut p1_params = base_params;
    p1_params["offset"] = json!(100);
    let expected_p1 = app.session.execute(SOLVE_ROUTED_NET, &p1_params).unwrap();
    assert_eq!(expected_p1["routed_impedance"]["returned_groups"], 20);
    assert!(expected_p1["routed_impedance"]["next_offset"].is_null());
    assert_eq!(expected_p1["routed_impedance"]["truncated"], false);

    let mut client1 = admit(&mut app, &ctx, &p1_params);
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.remote_check.queue.busy() {
        app.native_project_tick(&ctx, Duration::ZERO);
        assert!(Instant::now() < deadline, "deferred pcb.solve_routed_net page 1 did not finish");
        thread::yield_now();
    }
    let reply1 = client1.receive(pcbcraft_mcp::live::MAX_REPLY_BYTES).unwrap().unwrap();
    assert_eq!(reply1["result"], expected_p1, "{reply1}");
    assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
}
