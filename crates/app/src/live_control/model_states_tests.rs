//! Exercise the authenticated socket and editor handoff for native model state checks.
use super::*;
use craft_control::loopback::Connection;
use pcbcraft_engine::{PLACE_FOOTPRINT, PLACE_RESISTOR, board::model_states::INSPECT_MODEL_STATES};

/// Native live model state checks run in the deferred check slot and return the same read-only
/// report as headless execution, without editing the project.
#[test]
fn deferred_model_state_check_returns_the_shared_read_only_report() {
    let mut app = PcbApp::default();
    let ctx = egui::Context::default();
    app.session.apply("project.new", &json!({"create_board":true})).unwrap();
    let edit = |session: &mut Session, command, mut params: Value| {
        params["expected_revision"] = json!(session.revision());
        session.apply(command, &params).unwrap_or_else(|error| panic!("{command}: {error}"));
    };
    edit(&mut app.session, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    let symbol = app.session.project().unwrap().symbols()[0].id();
    edit(&mut app.session, PLACE_FOOTPRINT, json!({"symbol":symbol,"definition":"header-1x02-254","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":0}));
    app.live_control =
        Some(LiveControl::start_with_waits(&ctx, Waits { command: Duration::from_millis(100), deferred: Duration::from_secs(10) }).unwrap());
    let params = json!({});
    let before = app.session.snapshot().unwrap();
    let expected = app.session.execute(INSPECT_MODEL_STATES, &params).unwrap();
    let rows = expected["model_states"]["footprints"].as_array().unwrap();
    assert!(!rows.is_empty() && rows.iter().all(|row| row["state"] == "unbound"), "{expected}");

    let body = json!({"method":"engine.execute_versioned","params":{"command":INSPECT_MODEL_STATES,
        "version":pcbcraft_engine::command_api::COMMAND_API_VERSION,"inspect":false,"params":params}});
    let endpoint = app.live_control.as_ref().unwrap();
    let mut client = Connection::connect(endpoint.port(), &endpoint.token, body, Duration::from_secs(10)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.remote_check.request.is_none() {
        app.poll_live_control(&ctx);
        assert!(Instant::now() < deadline, "the editor did not defer the model state check");
        thread::yield_now();
    }
    while app.remote_check.queue.busy() {
        app.native_project_tick(&ctx, Duration::ZERO);
        assert!(Instant::now() < deadline, "the deferred model state check did not finish");
        thread::yield_now();
    }
    let reply = client.receive(4096).unwrap().unwrap();
    assert_eq!(reply["result"], expected, "{reply}");
    assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
}
