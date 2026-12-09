//! Live requests on logic-only passes, the only passes eframe runs for a minimized, hidden or
//! fully covered window.
use super::*;
use pcbcraft_engine::{PLACE_RESISTOR, command_api::COMMAND_API_VERSION};
use pcbcraft_mcp::{Backend, live::Remote};

/// Send `command` over the real socket and let only the logic-only tick serve the editor side.
fn execute_unpainted(app: &mut PcbApp, ctx: &egui::Context, command: &'static str, params: Value) -> Result<Value, Failure> {
    let endpoint = app.live_control.as_ref().unwrap();
    let mut bridge = Remote::new(endpoint.port(), endpoint.secret()).unwrap();
    thread::scope(|scope| {
        let worker = scope.spawn(move || {
            bridge.execute(json!({"command":command,"params":params,"inspect":false,"version":COMMAND_API_VERSION})).map(|(value, _)| value)
        });
        let deadline = Instant::now() + Duration::from_secs(8);
        while !worker.is_finished() {
            assert!(Instant::now() < deadline, "the live request got no answer");
            let now = app.autosave.now();
            app.native_project_tick(ctx, now);
            thread::yield_now();
        }
        worker.join().unwrap()
    })
}

/// Edits are answered without a painted frame; UI input gets a typed refusal at once, and the
/// one-slot queue stays free for the next request instead of answering `busy`.
#[test]
fn logic_only_pass_answers_edits_and_refuses_ui_input() {
    let ctx = egui::Context::default();
    let mut app = PcbApp::default();
    app.session.apply("project.new", &json!({"create_board":true})).unwrap();
    app.live_control = Some(LiveControl::start(&ctx).unwrap());

    let revision = app.session.revision();
    execute_unpainted(&mut app, &ctx, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0,"expected_revision":revision})).unwrap();
    assert_eq!(app.session.revision(), revision + 1);

    let refused = execute_unpainted(&mut app, &ctx, "ui.key", json!({"window":0,"key":"W"})).unwrap_err();
    assert_eq!(refused.code(), "unavailable", "{}", refused.message());
    assert_eq!(refused.details()["blocker"], "window_not_visible", "{}", refused.message());

    let revision = app.session.revision();
    execute_unpainted(&mut app, &ctx, PLACE_RESISTOR, json!({"x_nm":5_080_000,"y_nm":0,"expected_revision":revision})).unwrap();
    assert_eq!(app.session.revision(), revision + 1);
}
