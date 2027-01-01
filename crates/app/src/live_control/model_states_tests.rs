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

/// Live desktop `model.align_face` and `model.align_auto` run on the deferred background worker
/// so STEP reading, hashing and geometry parsing never block the editor dispatch frame, return
/// the same draft/preview as headless execution, and invalidate cleanly when the project or
/// library catalog changes underneath them.
#[test]
fn deferred_model_align_runs_off_editor_thread_and_matches_headless() {
    use pcbcraft_engine::library::{
        model_align::{ALIGN_AUTO, ALIGN_FACE},
        parts::{BOUND_PART_FORMAT, Reference},
        sources::{self, NativeSource},
    };
    use sha2::{Digest, Sha256};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const BOX: &[u8] = include_bytes!("../../../geometry/tests/fixtures/step/box.step");

    // Socket wait policy classifies both helpers (preview and apply) as deferred jobs.
    let waits = Waits { command: Duration::from_millis(100), deferred: Duration::from_secs(30) };
    for command in [ALIGN_FACE, ALIGN_AUTO] {
        for dry_run in [true, false] {
            let body = json!({"method":"engine.execute","params":{"command":command,"params":{"dry_run":dry_run}}});
            assert!(is_deferred_job(&body), "{command} dry_run={dry_run}");
            assert_eq!(waits.for_request(&body), waits.deferred, "{command} dry_run={dry_run}");
        }
    }

    let reads = Arc::new(AtomicUsize::new(0));
    let reads_clone = Arc::clone(&reads);

    let mut app = PcbApp::default();
    let ctx = egui::Context::default();
    app.session.apply("project.new", &json!({"create_board": true})).unwrap();
    let edit = |session: &mut Session, command, mut params: Value| {
        params["expected_revision"] = json!(session.revision());
        session.apply(command, &params).unwrap_or_else(|error| panic!("{command}: {error}"));
    };
    let mut docs = sources::Documents::new();
    for path in ["library.json", "symbols/resistor.json", "footprints/resistor-0603.json", "categories/resistor.json", "parts/resistor.json"] {
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/native-parts").join(path);
        docs.insert(path.into(), std::fs::read_to_string(file).unwrap());
    }
    let mut part: Value = serde_json::from_str(&docs["parts/resistor.json"]).unwrap();
    part["format"] = json!(BOUND_PART_FORMAT);
    part["packages"]["0603"]["model"] = json!({
        "kind": "library",
        "definition": {"library": "parts-demo", "id": "box", "revision": 1}
    });
    docs.insert("parts/resistor.json".into(), part.to_string());
    docs.insert(
        "models/box.json".into(),
        json!({
            "format": "pcbcraft-model/1",
            "library": "parts-demo",
            "id": "box",
            "revision": 1,
            "name": "Box",
            "license": "CC0-1.0",
            "source": {"kind": "original", "reference": "pcbcraft", "locator": "tests"},
            "redistribution": "allowed",
            "geometry": {"kind": "step", "sha256": format!("{:x}", Sha256::digest(BOX)), "size_bytes": BOX.len()}
        })
        .to_string(),
    );
    let source = NativeSource::load(&docs).unwrap().with_model_reader(move |_| {
        reads_clone.fetch_add(1, Ordering::SeqCst);
        Ok(BOX.to_vec())
    });
    app.session.install_library_source("native-parts", Arc::new(source)).unwrap();

    let reference = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    let digest = sources::part_digest(app.session.libraries().resolve_part(&reference).unwrap());
    edit(
        &mut app.session,
        "schematic.place_part",
        json!({
            "library": "parts-demo",
            "definition": "resistor",
            "definition_revision": 1,
            "definition_digest": digest,
            "package": "0603",
            "x_nm": 0,
            "y_nm": 0
        }),
    );
    let component = app.session.project().unwrap().components().last().unwrap().id();
    edit(&mut app.session, "pcb.place_assigned_footprint", json!({"component": component, "x_nm": 0, "y_nm": 0}));
    let fp_id = {
        let project = app.session.project().unwrap();
        project.board_view(project.board_target().unwrap()).unwrap().footprints().last().unwrap().id
    };

    app.live_control =
        Some(LiveControl::start_with_waits(&ctx, Waits { command: Duration::from_millis(100), deferred: Duration::from_secs(10) }).unwrap());

    let before = app.session.snapshot().unwrap();
    let rev = app.session.revision();
    for (command, params) in [
        (ALIGN_FACE, json!({"footprint": fp_id, "face": "model_min_z", "expected_revision": rev})),
        (ALIGN_AUTO, json!({"footprint": fp_id, "expected_revision": rev})),
    ] {
        let expected = app.session.execute(command, &params).unwrap();
        reads.store(0, Ordering::SeqCst);
        let body = json!({
            "method": "engine.execute_versioned",
            "params": {
                "command": command,
                "version": pcbcraft_engine::command_api::COMMAND_API_VERSION,
                "inspect": false,
                "params": params
            }
        });
        let endpoint = app.live_control.as_ref().unwrap();
        let mut client = Connection::connect(endpoint.port(), &endpoint.token, body, Duration::from_secs(10)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.remote_model_align.request.is_none() {
            app.poll_live_control(&ctx);
            assert!(Instant::now() < deadline, "the editor did not defer {command}");
            thread::yield_now();
        }
        assert_eq!(reads.load(Ordering::SeqCst), 0, "{command} must not read STEP bytes on the editor dispatch frame");
        while app.remote_model_align.queue.busy() {
            app.native_project_tick(&ctx, Duration::ZERO);
            assert!(Instant::now() < deadline, "the deferred {command} did not finish");
            thread::yield_now();
        }
        assert_eq!(reads.load(Ordering::SeqCst), 1, "{command} worker must read STEP bytes once");
        let reply = client.receive(65_536).unwrap().unwrap();
        assert_eq!(reply["result"], expected, "{command}: {reply}");
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
    }

    // Mutating the library catalog while a deferred alignment is queued cancels it before reading STEP bytes.
    reads.store(0, Ordering::SeqCst);
    let body = json!({
        "method": "engine.execute_versioned",
        "params": {
            "command": ALIGN_AUTO,
            "version": pcbcraft_engine::command_api::COMMAND_API_VERSION,
            "inspect": false,
            "params": {"footprint": fp_id, "dry_run": true}
        }
    });
    let endpoint = app.live_control.as_ref().unwrap();
    let mut client = Connection::connect(endpoint.port(), &endpoint.token, body, Duration::from_secs(10)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.remote_model_align.request.is_none() {
        app.poll_live_control(&ctx);
        assert!(Instant::now() < deadline, "the editor did not defer {ALIGN_AUTO}");
        thread::yield_now();
    }
    let refreshed = NativeSource::load(&docs).unwrap().with_model_reader(|_| Ok(BOX.to_vec()));
    app.session.install_library_source("native-parts", Arc::new(refreshed)).unwrap();
    app.poll_remote_model_align(&ctx);
    let stale_reply = client.receive(4096).unwrap().unwrap();
    assert_eq!(stale_reply["code"], "stale_revision", "{stale_reply}");
    assert_eq!(reads.load(Ordering::SeqCst), 0, "stale deferred alignment must be canceled before STEP read");

    // Dry-run alignment without an open project also works through the deferred slot.
    let mut empty_app = PcbApp {
        live_control: Some(
            LiveControl::start_with_waits(&ctx, Waits { command: Duration::from_millis(100), deferred: Duration::from_secs(10) }).unwrap(),
        ),
        ..Default::default()
    };
    let dry_params = json!({"point_nm": {"x_nm": 0, "y_nm": 0, "z_nm": 500_000}, "normal": [0.0, 0.0, -1.0], "dry_run": true});
    let expected_dry = empty_app.session.execute(ALIGN_FACE, &dry_params).unwrap();
    let dry_body = json!({
        "method": "engine.execute_versioned",
        "params": {
            "command": ALIGN_FACE,
            "version": pcbcraft_engine::command_api::COMMAND_API_VERSION,
            "inspect": false,
            "params": dry_params
        }
    });
    let endpoint = empty_app.live_control.as_ref().unwrap();
    let mut client = Connection::connect(endpoint.port(), &endpoint.token, dry_body, Duration::from_secs(10)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while empty_app.remote_model_align.request.is_none() {
        empty_app.poll_live_control(&ctx);
        assert!(Instant::now() < deadline, "the editor did not defer projectless {ALIGN_FACE}");
        thread::yield_now();
    }
    while empty_app.remote_model_align.queue.busy() {
        empty_app.native_project_tick(&ctx, Duration::ZERO);
        assert!(Instant::now() < deadline, "projectless deferred {ALIGN_FACE} did not finish");
        thread::yield_now();
    }
    let dry_reply = client.receive(4096).unwrap().unwrap();
    assert_eq!(dry_reply["result"], expected_dry, "{dry_reply}");
}
