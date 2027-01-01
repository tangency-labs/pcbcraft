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

#[test]
fn logic_only_pass_completes_block_capture_preview_and_insert() {
    use pcbcraft_engine::clipboard::blocks::{CAPTURE, INSERT};

    let ctx = egui::Context::default();
    let mut app = PcbApp::default();
    app.session.apply("project.new", &json!({"create_board":true})).unwrap();
    app.session.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()})).unwrap();
    app.live_control = Some(LiveControl::start(&ctx).unwrap());
    let revision = app.session.revision();
    let sheet = app.session.project().unwrap().sheet_target().id();
    let capture = json!({"name":"Hidden window","sheet":sheet,"expected_revision":revision});
    let captured = execute_unpainted(&mut app, &ctx, CAPTURE, capture).unwrap();
    assert!(!app.remote_block.busy());
    assert_eq!(app.session.revision(), revision);
    for dry_run in [true, false] {
        let params = json!({"sheet":sheet,"text":captured["block"],"x_nm":25_400_000,"y_nm":0,"expected_revision":revision,"dry_run":dry_run});
        let result = execute_unpainted(&mut app, &ctx, INSERT, params).unwrap();
        assert!(!app.remote_block.busy());
        if dry_run {
            assert_eq!(result["block_preview"]["name"], "Hidden window");
            assert_eq!(app.session.revision(), revision);
        } else {
            // Inserting several objects can advance the revision to the highest allocated ID.
            assert!(app.session.revision() > revision);
            assert_eq!(result["revision"], app.session.revision());
            assert_eq!(app.session.project().unwrap().sheet_symbols().len(), 1);
        }
    }
}

/// A netlist comparison asked for while hidden runs on its worker and is answered without a
/// painted frame, leaving the project unchanged and the comparison slot free for the next one.
#[test]
fn logic_only_pass_answers_deferred_netlist_comparison() {
    let ctx = egui::Context::default();
    let mut app = PcbApp::default();
    app.session.apply("project.new", &json!({"create_board":true})).unwrap();
    let revision = app.session.revision();
    app.session.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":revision})).unwrap();
    app.live_control = Some(LiveControl::start(&ctx).unwrap());

    let revision = app.session.revision();
    let before = app.session.snapshot().unwrap();
    for _ in 0..2 {
        let answer = execute_unpainted(&mut app, &ctx, pcbcraft_engine::netlist::COMPARE_NETLIST, json!({"inputs":["open","open"]})).unwrap();
        assert_eq!(answer["comparison"]["matches"], true, "{answer}");
        assert_eq!(answer["revision"], revision, "{answer}");
        assert!(!app.remote_netlist_comparison.busy());
    }
    assert_eq!(app.session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
}

/// Tick only logic-only passes until `done`, as eframe does for a hidden window.
fn tick_unpainted(app: &mut PcbApp, ctx: &egui::Context, done: impl Fn(&PcbApp) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !done(app) {
        assert!(Instant::now() < deadline, "no logic-only pass finished the work");
        let now = app.autosave.now();
        app.native_project_tick(ctx, now);
        thread::yield_now();
    }
}

/// A library folder added while hidden is installed without waiting for a painted frame.
#[test]
fn logic_only_pass_installs_added_library_source() {
    let root = tempfile::tempdir().unwrap();
    for (path, text) in [
        ("library.json", include_str!("../../../../examples/native-parts/library.json")),
        ("symbols/resistor.json", include_str!("../../../../examples/native-parts/symbols/resistor.json")),
        ("footprints/resistor-0603.json", include_str!("../../../../examples/native-parts/footprints/resistor-0603.json")),
        ("categories/resistor.json", include_str!("../../../../examples/native-parts/categories/resistor.json")),
        ("parts/resistor.json", include_str!("../../../../examples/native-parts/parts/resistor.json")),
    ] {
        let path = root.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let ctx = egui::Context::default();
    let mut app = PcbApp::default();
    let generation = app.session.libraries().generation();
    app.library_sources.load_path("hidden-parts".into(), root.path().to_str().unwrap().into(), &ctx, generation).unwrap();
    tick_unpainted(&mut app, &ctx, |app| !app.library_sources.busy());
    assert_eq!(app.library_sources.statuses["hidden-parts"], "Available");
}

/// A refill asked for over live MCP while hidden is published without a painted frame.
#[test]
fn logic_only_pass_publishes_zone_refill() {
    let mut h = crate::tests::fill_harness();
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.live_control = Some(LiveControl::start(&ctx).unwrap());
    let target = app.views.active.board.target.unwrap();
    let answer = execute_unpainted(app, &ctx, pcbcraft_engine::REFILL_ZONES, json!({"board":target.board})).unwrap();
    assert_eq!(answer["zone_fill"]["result"]["state"], "pending", "{answer}");
    tick_unpainted(app, &ctx, |app| app.session.zone_fill_status(target).unwrap()["zone_fill"]["result"]["state"] != "pending");
    assert_eq!(app.session.zone_fill_status(target).unwrap()["zone_fill"]["result"]["state"], "ready");
}

/// Deferred library adoption commands complete and clear their slot on logic-only passes so a
/// hidden or minimized window still answers discovery, preview and apply without hanging or sticking `busy`.
#[test]
fn logic_only_pass_answers_library_adoption_commands() {
    use pcbcraft_engine::library::sources::{APPLY_ADOPTION, AVAILABLE_REVISIONS, PREVIEW_ADOPTION};
    let ctx = egui::Context::default();
    let mut app = PcbApp::default();
    app.session.apply("project.new", &json!({})).unwrap();
    crate::library_workspace::place_reviewable_symbol(&mut app, true);
    app.live_control = Some(LiveControl::start(&ctx).unwrap());

    let revision = app.session.revision();
    let instance = app.session.snapshot().unwrap().components().next().unwrap().id();

    let available = execute_unpainted(&mut app, &ctx, AVAILABLE_REVISIONS, json!({})).unwrap();
    assert_eq!(available["outdated_instances"], json!([instance]), "{available}");

    let preview = execute_unpainted(&mut app, &ctx, PREVIEW_ADOPTION, json!({"instances":[instance],"expected_revision":revision})).unwrap();
    assert_eq!(preview["applied"], false, "{preview}");
    assert!(preview["changes"][0].get("change").is_none(), "{preview}");
    assert_eq!(preview["changes"][0]["history"], 0, "{preview}");
    assert_eq!(preview["publisher_notes"][0][0]["note"], "Correct the shared symbol title", "{preview}");
    assert_eq!(app.session.revision(), revision);

    let applied =
        execute_unpainted(&mut app, &ctx, APPLY_ADOPTION, json!({"instances":[instance],"expected_revision":revision,"preview":preview["preview"]}))
            .unwrap();
    assert_eq!(applied["applied"], true, "{applied}");
    assert_eq!(applied["publisher_notes"], preview["publisher_notes"], "{applied}");
    assert_eq!(app.session.revision(), revision + 1);
    assert!(!app.remote_adoption.busy());
}
