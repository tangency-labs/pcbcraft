use super::*;
use egui_kittest::{Harness, kittest::Queryable};
use pcbcraft_engine::{Session, SessionScope, hierarchy, net_labels, schematic::Point, sheet_text};
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

const GRID_NM: i64 = 1_270_000;

/// Build a desktop test harness with an open project, live-control endpoint, and UI automation observer.
fn harness_with_project(name: &str) -> Harness<'static, PcbApp> {
    let mut app = PcbApp::default();
    app.session.apply("project.new", &json!({"name": name})).unwrap();
    app.views.bind_opened_project(&app.session);
    app.home = false;
    let mut harness = Harness::builder().with_size(egui::vec2(1280.0, 800.0)).build_ui_state(
        |ui, app: &mut PcbApp| {
            if app.views.host == app.views.main {
                app.frame(ui);
            } else {
                // Exercise one detached viewport without the outer frame rebinding to main.
                app.poll_reusable_block_files(ui.ctx());
                app.editor_host_frame(ui, false);
            }
        },
        app,
    );
    let ctx = harness.ctx.clone();
    harness.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    harness.state_mut().automation.observing = true;
    harness.run();
    harness
}

/// Build a test harness seeded from an exact shared project snapshot so multiple paths start identically.
fn harness_with_snapshot(snapshot: Arc<pcbcraft_engine::Project>) -> Harness<'static, PcbApp> {
    let mut app = PcbApp::default();
    app.session.open_snapshot(snapshot);
    app.views.bind_opened_project(&app.session);
    app.home = false;
    let mut harness = Harness::builder().with_size(egui::vec2(1280.0, 800.0)).build_ui_state(
        |ui, app: &mut PcbApp| {
            app.frame(ui);
        },
        app,
    );
    let ctx = harness.ctx.clone();
    harness.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    harness.state_mut().automation.observing = true;
    harness.run();
    harness
}

/// Draw one Manhattan wire between two schematic endpoints.
fn connect(session: &mut Session, sheet: SheetTarget, from: Value, a: Point, to: Value, b: Point) {
    let bends = if a.x_nm != b.x_nm && a.y_nm != b.y_nm { vec![Point { x_nm: a.x_nm, y_nm: b.y_nm }] } else { Vec::new() };
    session
        .apply(
            pcbcraft_engine::DRAW_WIRE,
            &json!({
                "sheet": sheet.id(),
                "from": from,
                "to": to,
                "bends": bends,
                "auto_heal": false,
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
}

/// Build the 5-part fixture (parts, wires, local + global labels, hierarchical port, free text).
fn populate_five_part_block(session: &mut Session) -> SheetTarget {
    let sheet = session.project().unwrap().sheet_target();
    let defs = ["resistor", "resistor", "capacitor", "resistor", "capacitor"];
    for (index, def) in defs.iter().enumerate() {
        let x = (index as i64) * 20 * GRID_NM;
        session
            .apply(
                pcbcraft_engine::PLACE_SYMBOL,
                &json!({"sheet": sheet.id(), "definition": def, "x_nm": x, "y_nm": 0, "expected_revision": session.revision()}),
            )
            .unwrap();
    }
    session
        .apply(
            net_labels::ADD,
            &json!({"sheet": sheet.id(), "name": "SIG_LOCAL", "style": "local", "x_nm": 0, "y_nm": -8 * GRID_NM, "expected_revision": session.revision()}),
        )
        .unwrap();
    session
        .apply(
            net_labels::ADD,
            &json!({"sheet": sheet.id(), "name": "VCC_3V3", "style": "global", "x_nm": 40 * GRID_NM, "y_nm": -8 * GRID_NM, "expected_revision": session.revision()}),
        )
        .unwrap();
    session
        .apply(
            hierarchy::ADD_LABEL,
            &json!({"sheet": sheet.id(), "name": "PORT_OUT", "direction": "output", "x_nm": 80 * GRID_NM, "y_nm": -8 * GRID_NM, "expected_revision": session.revision()}),
        )
        .unwrap();
    session
        .apply(
            sheet_text::ADD,
            &json!({"sheet": sheet.id(), "text": "5-part analog stage", "x_nm": 10 * GRID_NM, "y_nm": 12 * GRID_NM, "expected_revision": session.revision()}),
        )
        .unwrap();

    let project = session.snapshot().unwrap();
    let view = project.for_sheet(sheet).unwrap();
    let syms: Vec<_> = view.symbols().iter().map(|s| (s.id(), s.terminals())).collect();
    let local = view.net_labels().iter().find(|l| l.name == "SIG_LOCAL").unwrap();
    let global = view.net_labels().iter().find(|l| l.name == "VCC_3V3").unwrap();
    let port = &view.hierarchical_labels()[0];
    let term_pt = |t| view.terminal_position(t).unwrap();
    connect(session, sheet, json!({"symbol": syms[0].0, "terminal": "1"}), term_pt(syms[0].1[0]), json!({"net_label": local.object_id()}), local.at);
    connect(
        session,
        sheet,
        json!({"symbol": syms[0].0, "terminal": "2"}),
        term_pt(syms[0].1[1]),
        json!({"symbol": syms[1].0, "terminal": "1"}),
        term_pt(syms[1].1[0]),
    );
    connect(
        session,
        sheet,
        json!({"symbol": syms[2].0, "terminal": "1"}),
        term_pt(syms[2].1[0]),
        json!({"net_label": global.object_id()}),
        global.at,
    );
    connect(
        session,
        sheet,
        json!({"symbol": syms[4].0, "terminal": "2"}),
        term_pt(syms[4].1[1]),
        json!({"label": crate::hierarchy::Kind::Label.object_id(port.id)}),
        port.at,
    );
    sheet
}

/// Seed a destination project that already contains a resistor and a colliding `SIG_LOCAL` local
/// net label so insertion tests exercise both reference renumbering and local-net isolation.
fn colliding_destination_snapshot(name: &str) -> Arc<pcbcraft_engine::Project> {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name": name})).unwrap();
    let sheet = session.project().unwrap().sheet_target();
    session
        .apply(
            pcbcraft_engine::PLACE_SYMBOL,
            &json!({"sheet": sheet.id(), "definition": "resistor", "x_nm": -40 * GRID_NM, "y_nm": 0, "expected_revision": session.revision()}),
        )
        .unwrap();
    session
        .apply(
            net_labels::ADD,
            &json!({"sheet": sheet.id(), "name": "SIG_LOCAL", "style": "local", "x_nm": -40 * GRID_NM, "y_nm": -8 * GRID_NM, "expected_revision": session.revision()}),
        )
        .unwrap();
    session.snapshot().unwrap()
}

/// Pump frames until any off-thread GUI `BlockJob` settles, failing if it exceeds a 5 s bound.
fn wait_for_block_job(harness: &mut Harness<'_, PcbApp>) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while harness.state().reusable_block_files.job_busy() {
        assert!(Instant::now() < deadline, "off-thread GUI BlockJob did not complete within 5s");
        harness.step();
        std::thread::sleep(Duration::from_millis(2));
    }
    harness.run();
}

/// Read the latest painted named UI handles for the bound editor window directly from the
/// automation observer snapshot (works even while an active block file op blocks external MCP).
fn ui_handles(harness: &mut Harness<'_, PcbApp>) -> Vec<(String, bool, egui::Pos2)> {
    let host = harness.state().views.host;
    harness.state().automation.test_targets(host)
}

/// Click a screen point with `button` using real multi-frame hover, press, and release events.
fn pointer_click_pos(harness: &mut Harness<'_, PcbApp>, pos: egui::Pos2, button: egui::PointerButton) {
    harness.hover_at(pos);
    harness.run();
    for pressed in [true, false] {
        harness.event(egui::Event::PointerButton { pos, button, pressed, modifiers: egui::Modifiers::NONE });
        harness.run();
    }
}

/// Left-click a visible, enabled named UI handle and run one frame without waiting for repaint settle
/// (use before `wait_for_block_job` when the click launches an off-thread `BlockJob`).
fn click_handle_step(harness: &mut Harness<'_, PcbApp>, handle: &str) {
    let (_, enabled, center) =
        ui_handles(harness).into_iter().find(|(name, _, _)| name == handle).unwrap_or_else(|| panic!("missing ui handle `{handle}`"));
    assert!(enabled, "ui handle `{handle}` is disabled");
    harness.hover_at(center);
    harness.step();
    harness.event(egui::Event::PointerButton { pos: center, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    harness.step();
    harness.event(egui::Event::PointerButton { pos: center, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    harness.step();
}

/// Left-click a visible, enabled named UI handle.
fn click_handle(harness: &mut Harness<'_, PcbApp>, handle: &str) {
    let (_, enabled, center) =
        ui_handles(harness).into_iter().find(|(name, _, _)| name == handle).unwrap_or_else(|| panic!("missing ui handle `{handle}`"));
    assert!(enabled, "ui handle `{handle}` is disabled");
    pointer_click_pos(harness, center, egui::PointerButton::Primary);
}

/// Right-click a visible named UI handle to open its real context menu.
fn right_click_handle(harness: &mut Harness<'_, PcbApp>, handle: &str) {
    let handles = ui_handles(harness);
    let center = handles.iter().find(|(name, _, _)| name == handle).map(|(_, _, center)| *center).unwrap_or_else(|| {
        let names: Vec<_> = handles.iter().map(|(n, _, _)| n.as_str()).collect();
        panic!("missing ui handle `{handle}`; available: {names:?}");
    });
    pointer_click_pos(harness, center, egui::PointerButton::Secondary);
}

/// Dismiss any open popup menu with Escape and flush one extra settle pass so egui prunes the
/// closed popup layer before `automation::targets` queries `layer_id_at`.
fn press_escape(harness: &mut Harness<'_, PcbApp>) {
    harness.key_press(egui::Key::Escape);
    harness.step();
    harness.run();
}

/// Dismiss an open `Dialog::SaveBlock` through its real Cancel button and run one extra frame so
/// egui prunes the closed modal backdrop before subsequent `ui_handles` queries.
fn dismiss_save_block(harness: &mut Harness<'_, PcbApp>) {
    let cancel = match &harness.state().dialog {
        Dialog::SaveBlock(draft) => draft.dismiss_target(),
        other => panic!("expected Dialog::SaveBlock to dismiss, got {other:?}"),
    };
    click_handle(harness, &cancel);
    assert!(matches!(harness.state().dialog, Dialog::None), "Cancel must close SaveBlock dialog");
    harness.step();
    harness.run();
}

/// Send one real authenticated loopback request to `harness`'s `LiveControl` endpoint while
/// pumping editor frames so `poll_live_control` and `poll_remote_block` complete it off-thread.
#[cfg(not(target_arch = "wasm32"))]
fn call_live_socket(harness: &mut Harness<'_, PcbApp>, request: Value) -> Value {
    use craft_control::loopback::{Connection, Token};
    let (port, secret) = {
        let live = harness.state().live_control.as_ref().expect("live_control must be running");
        (live.port(), live.secret().to_owned())
    };
    let token = Token::parse(&secret).expect("valid loopback token");
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("test-live-block-client".into())
        .spawn(move || {
            let result = (|| -> Result<Value, String> {
                let mut peer = Connection::connect(port, &token, request, Duration::from_secs(10)).map_err(|e| e.to_string())?;
                peer.receive(pcbcraft_mcp::live::MAX_REPLY_BYTES).map_err(|e| e.to_string())?.ok_or_else(|| "live socket closed without reply".into())
            })();
            let _ = tx.send(result);
        })
        .expect("spawn live test client");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match rx.try_recv() {
            Ok(Ok(reply)) => {
                harness.run();
                return reply;
            }
            Ok(Err(error)) => panic!("live socket request failed: {error}"),
            Err(mpsc::TryRecvError::Empty) => {
                assert!(Instant::now() < deadline, "live socket request timed out");
                harness.step();
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(mpsc::TryRecvError::Disconnected) => panic!("live test client thread disconnected"),
        }
    }
}

/// Replace `app.session` with a session at `scope` holding the same open project snapshot.
fn switch_session_scope(app: &mut PcbApp, scope: SessionScope) {
    let snap = app.session.snapshot().expect("open project");
    let mut session = Session::with_scope(scope);
    session.open_snapshot(snap);
    app.session = session;
    app.views.bind_opened_project(&app.session);
}

/// Extract the full inspected schematic state (components, netlist, sheets, symbols, wires, net
/// labels, hierarchical ports, free texts, and sheet symbols) while normalizing only randomly
/// generated child-sheet UUIDs to their resolved sheet names for exact cross-path parity checks.
fn semantic_schematic_state(session: &Session) -> Value {
    let project = session.inspect()["project"].clone();
    let sheet_names: std::collections::BTreeMap<String, String> = project["sheets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["id"].as_str().unwrap().to_owned(), s["name"].as_str().unwrap().to_owned()))
        .collect();
    let mut sheets: Vec<Value> = project["sheets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|sheet| {
            let parent_name = sheet["parent"].as_str().and_then(|id| sheet_names.get(id)).cloned();
            let sheet_symbols: Vec<Value> = sheet["schematic"]["sheet_symbols"]
                .as_array()
                .unwrap()
                .iter()
                .map(|sym| {
                    let mut normalized = sym.clone();
                    if let Some(child_id) = sym["child"].as_str()
                        && let Some(name) = sheet_names.get(child_id)
                    {
                        normalized["child"] = json!(name);
                    }
                    normalized
                })
                .collect();
            json!({
                "name": sheet["name"],
                "parent": parent_name,
                "symbols": sheet["schematic"]["symbols"],
                "wires": sheet["schematic"]["wires"],
                "net_labels": sheet["schematic"]["net_labels"],
                "hierarchical_labels": sheet["schematic"]["hierarchical_labels"],
                "texts": sheet["schematic"]["texts"],
                "sheet_symbols": sheet_symbols,
            })
        })
        .collect();
    sheets.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    json!({
        "components": project["components"],
        "netlist": project["netlist"],
        "sheets": sheets,
    })
}

/// Atomic `.pcblock` write/read enforces regular files, refuses symlinks/directories, enforces
/// the 8 MiB bound, and rejects non-UTF-8 content with specific refusal errors.
#[test]
fn block_file_io_enforces_atomic_regular_bounded_utf8() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(suggested_file_name("Analog Stage #1"));
    assert_eq!(path.file_name().unwrap(), "Analog-Stage-1.pcblock");

    write_block_file(&path, b"{\"format\":\"pcbcraft-block/1\"}").unwrap();
    assert_eq!(read_block_file(&path).unwrap(), "{\"format\":\"pcbcraft-block/1\"}");

    // Publish is create-only even for an existing regular file.
    assert!(write_block_file(&path, b"Updated").unwrap_err().contains("not overwritten"));
    assert_eq!(read_block_file(&path).unwrap(), "{\"format\":\"pcbcraft-block/1\"}");

    // Refuse directories with an explicit regular-file error.
    let write_dir_err = write_block_file(dir.path(), b"{}").unwrap_err();
    assert!(write_dir_err.contains("regular file"), "unexpected write dir error: {write_dir_err}");
    let read_dir_err = read_block_file(dir.path()).unwrap_err();
    assert!(read_dir_err.contains("regular file"), "unexpected read dir error: {read_dir_err}");

    // Refuse symlinks on Unix with an explicit regular-file error.
    #[cfg(unix)]
    {
        let link = dir.path().join("link.pcblock");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        let write_link_err = write_block_file(&link, b"{}").unwrap_err();
        assert!(write_link_err.contains("regular file"), "unexpected write symlink error: {write_link_err}");
        let read_link_err = read_block_file(&link).unwrap_err();
        assert!(read_link_err.contains("regular file"), "unexpected read symlink error: {read_link_err}");
    }

    // Refuse >8 MiB payloads on both write and read with an explicit size-limit error.
    let oversized = vec![b' '; MAX_BYTES + 1];
    let write_huge_err = write_block_file(&dir.path().join("huge.pcblock"), &oversized).unwrap_err();
    assert!(write_huge_err.contains("8 MiB"), "unexpected write size error: {write_huge_err}");
    let huge_path = dir.path().join("huge_on_disk.pcblock");
    std::fs::write(&huge_path, &oversized).unwrap();
    let read_huge_err = read_block_file(&huge_path).unwrap_err();
    assert!(read_huge_err.contains("8 MiB"), "unexpected read size error: {read_huge_err}");

    // Refuse invalid UTF-8 with an explicit UTF-8 error.
    let bad_utf8 = dir.path().join("bad.pcblock");
    std::fs::write(&bad_utf8, [0xff, 0xfe, 0x00]).unwrap();
    let utf8_err = read_block_file(&bad_utf8).unwrap_err();
    assert!(utf8_err.contains("UTF-8"), "unexpected invalid UTF-8 error: {utf8_err}");
}

/// Dispatch the typed command exactly as Enter in the search popup would.
fn search_block(h: &mut Harness<'_, PcbApp>, query: String) {
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.open_command_search(&ctx);
    let Dialog::CommandSearch(mut search) = std::mem::replace(&mut app.dialog, Dialog::None) else { panic!("search not open") };
    search.set_query(query);
    app.pick_command(&ctx, search, 0, false);
    assert!(app.reusable_block_files.job_busy(), "{:?}", app.message);
}

/// Search hands captures to the picker, shows dry runs and commits only after polling.
#[test]
fn command_search_delivers_block_and_defers_insert() {
    let mut h = harness_with_snapshot(colliding_destination_snapshot("Search"));
    let ctx = h.ctx.clone();
    let revision = h.state().session.revision();
    search_block(&mut h, r#"schematic.capture_block {"name":"Saved block"}"#.into());
    assert!(h.state().reusable_block_files.captured_save.is_none());
    wait_for_block_job(&mut h);
    let (name, bytes) = h.state_mut().reusable_block_files.captured_save.take().unwrap();
    assert_eq!(name, "Saved-block.pcblock");
    h.state_mut().reusable_block_files.complete_save_for_test(Ok(Outcome::Cancelled)).unwrap();
    h.state_mut().poll_reusable_block_files(&ctx);
    let text = String::from_utf8(bytes).unwrap();
    let params = json!({"text":text,"x_nm":25_400_000,"y_nm":0,"dry_run":true});
    search_block(&mut h, format!("schematic.insert_block {params}"));
    wait_for_block_job(&mut h);
    assert!(matches!(&h.state().dialog, Dialog::InsertBlock(d) if d.can_insert()));
    press_escape(&mut h);
    let mut params = params;
    params["dry_run"] = false.into();
    search_block(&mut h, format!("schematic.insert_block {params}"));
    assert_eq!(h.state().session.revision(), revision);
    wait_for_block_job(&mut h);
    assert!(h.state().session.revision() > revision);
}

/// A pending search belongs to its initiating view, not the window polling the result.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn detached_search_retires_only_the_owning_block_job() {
    use pcbcraft_engine::clipboard::blocks::CAPTURE;

    let mut h = harness_with_snapshot(colliding_destination_snapshot("Detached search"));
    let ctx = h.ctx.clone();
    let revision = h.state().session.revision();
    let capture = r#"schematic.capture_block {"name":"Saved block"}"#;
    let report = h.state_mut().session.execute(CAPTURE, &json!({"name":"Saved block","expected_revision":revision})).unwrap();
    let insert = format!("schematic.insert_block {}", json!({"text":report["block"],"x_nm":25_400_000,"y_nm":0}));
    let main = h.state().views.main;
    let view = h.state().views.active.id();
    for query in [capture, &insert] {
        for close_callback in [true, false] {
            let origin = h.state_mut().views.open_window(view).unwrap();
            let other = h.state_mut().views.open_window(view).unwrap();
            h.state_mut().bind_editor_host(origin);
            search_block(&mut h, query.into());
            let generation = h.state().reusable_block_files.search_generation().unwrap();
            h.state_mut().close_editor_host(other, &ctx);
            assert_eq!(h.state().reusable_block_files.search_generation(), Some(generation));
            if close_callback {
                h.state_mut().close_editor_host(origin, &ctx);
                assert!(!h.state().reusable_block_files.job_busy());
            } else {
                // Simulate an independently removed view before polling a ready result.
                h.state_mut().bind_editor_host(main);
                h.state_mut().views.close_host(origin);
            }
            wait_for_block_job(&mut h);
            assert!(matches!(h.state().dialog, Dialog::None));
            assert!(!h.state().reusable_block_files.busy());
            assert!(h.state().reusable_block_files.captured_save.is_none());
            assert_eq!(h.state().session.revision(), revision);
        }
    }
}

/// Keep the real result out of the editor until the test chooses the publication frame.
fn hold_block_result(app: &mut PcbApp) -> impl FnOnce() + use<> {
    let (tx, rx) = mpsc::sync_channel(1);
    let worker = std::mem::replace(&mut app.reusable_block_files.job.as_mut().unwrap().rx, rx);
    move || {
        let outcome = worker.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(outcome, Ok(Some(_))));
        assert!(tx.send(outcome).is_ok());
    }
}

/// Escape during capture withdraws Quit before the clean project's next close decision.
#[test]
fn block_search_escape_cancels_queued_quit() {
    let mut h = harness_with_snapshot(colliding_destination_snapshot("Quit during search"));
    let ctx = h.ctx.clone();
    search_block(&mut h, r#"schematic.capture_block {"name":"Saved block"}"#.into());
    let _held = hold_block_result(h.state_mut());
    h.state_mut().begin_project_close(&ctx);
    assert!(h.state().waiting.is_some());
    press_escape(&mut h);
    let app = h.state_mut();
    app.finish_waiting(&ctx);
    assert!(app.waiting.is_none() && !app.close_allowed && app.file_notice.is_none());
    assert!(matches!(app.dialog, Dialog::None));
    assert!(!app.reusable_block_busy() && app.reusable_block_files.captured_save.is_none());
}

/// Give Cancel a ready worker result to race on the very first input frame. Exercise the
/// actual automation queue for capture, preview and commit, without timing a real worker.
#[test]
fn block_dialog_automation_cancels_before_ready_result() {
    use crate::ui_automation::{finish_input, test_command};
    use pcbcraft_engine::clipboard::blocks::CAPTURE;

    for stage in ["save", "preview", "insert"] {
        for escape in [false, true] {
            let mut h = harness_with_snapshot(colliding_destination_snapshot("Automated cancellation"));
            let ctx = h.ctx.clone();
            let view = h.state().views.active.id();
            let sheet = h.state().session.project().unwrap().sheet_target();
            let revision = h.state().session.revision();
            if stage == "save" {
                h.state_mut().begin_save_block_for_sheet(&ctx, view, sheet);
                h.run();
                click_handle_step(&mut h, &format!("save_block:{}:{}:ok", view.0, sheet.id()));
            } else {
                let report = h.state_mut().session.execute(CAPTURE, &json!({"name":"Cancel","expected_revision":revision})).unwrap();
                let params = json!({"text":report["block"],"x_nm":25_400_000,"y_nm":0,"dry_run":true});
                search_block(&mut h, format!("schematic.insert_block {params}"));
                if stage == "insert" {
                    wait_for_block_job(&mut h);
                    click_handle_step(&mut h, &format!("insert_block:{}:{}:ok", view.0, sheet.id()));
                }
            }
            let release = hold_block_result(h.state_mut());
            for _ in 0..4 {
                h.step();
            }
            let dialog = crate::window_commands::inspect_editor(h.state())["dialog"].clone();
            let handle = dialog["dismiss"].as_str().unwrap();
            let click = json!({"window":dialog["window"],"target":{"handle":handle}});
            for (id, params) in [
                ("ui.key", json!({"window":0,"key":"Enter"})),
                ("ui.key", json!({"window":0,"key":"Escape","modifiers":{"ctrl":true}})),
                ("ui.click", json!({"window":0,"target":{"handle":"other:cancel"}})),
                ("ui.click", json!({"window":0,"target":{"handle":handle},"button":"right"})),
                ("ui.click", json!({"window":0,"target":{"x":10,"y":20}})),
            ] {
                assert!(test_command(&mut h, id, params).unwrap_err().contains("file operation"));
            }
            if escape {
                test_command(&mut h, "ui.key", json!({"window":dialog["window"],"key":"Escape"})).unwrap();
            } else {
                test_command(&mut h, "ui.click", click).unwrap();
            }
            release();
            let result = finish_input(&mut h);
            assert_eq!(result["state"], "completed", "{stage} escape={escape}: {result}");
            h.step();
            assert!(matches!(h.state().dialog, Dialog::None), "{stage} escape={escape}");
            assert!(!h.state().reusable_block_busy());
            assert!(h.state().reusable_block_files.captured_save.is_none());
            assert_eq!(h.state().session.revision(), revision);
        }
    }
}

/// An issued Cancel must still hold a ready insertion if the deadline expires between
/// raw input injection and the paint pass that delivers it.
#[test]
fn block_dialog_issued_cancel_holds_across_deadline_boundary() {
    use crate::ui_automation::test_command;
    use pcbcraft_engine::clipboard::blocks::CAPTURE;

    for escape in [false, true] {
        let mut h = harness_with_snapshot(colliding_destination_snapshot("Issued cancel deadline"));
        let ctx = h.ctx.clone();
        let view = h.state().views.active.id();
        let sheet = h.state().session.project().unwrap().sheet_target();
        let revision = h.state().session.revision();
        let report = h.state_mut().session.execute(CAPTURE, &json!({"name":"Cancel","expected_revision":revision})).unwrap();
        let params = json!({"text":report["block"],"x_nm":25_400_000,"y_nm":0,"dry_run":true});
        search_block(&mut h, format!("schematic.insert_block {params}"));
        wait_for_block_job(&mut h);
        click_handle_step(&mut h, &format!("insert_block:{}:{}:ok", view.0, sheet.id()));
        let release = hold_block_result(h.state_mut());
        for _ in 0..4 {
            h.step();
        }
        let dialog = crate::window_commands::inspect_editor(h.state())["dialog"].clone();
        let handle = dialog["dismiss"].as_str().unwrap();
        if escape {
            test_command(&mut h, "ui.key", json!({"window":dialog["window"],"key":"Escape"})).unwrap();
        } else {
            test_command(&mut h, "ui.click", json!({"window":dialog["window"],"target":{"handle":handle}})).unwrap();
            // Deliver the hover frame first so the next frame is the Cancel press/release.
            let mut input = std::mem::take(h.input_mut());
            h.state_mut().automation_input(&ctx, &mut input);
            *h.input_mut() = input;
            h.step();
        }
        // Inject the dismissal frame, expire the job before paint, then make the insertion ready.
        let mut input = std::mem::take(h.input_mut());
        h.state_mut().automation_input(&ctx, &mut input);
        *h.input_mut() = input;
        h.state_mut().automation.expire_job_for_test();
        release();
        h.step();
        assert!(matches!(h.state().dialog, Dialog::None), "escape={escape}");
        assert!(!h.state().reusable_block_busy(), "escape={escape}");
        assert_eq!(h.state().session.revision(), revision, "escape={escape}");
    }
}

/// A physical Escape, same-frame Cancel click, or held Cancel press across frames while a worker
/// result becomes ready must hold `poll_reusable_block_job` until dismissal (while releasing off
/// Cancel inside the dialog still publishes on the follow-up frame).
#[test]
fn block_dialog_physical_cancel_holds_ready_result() {
    use pcbcraft_engine::clipboard::blocks::CAPTURE;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Mode {
        Escape,
        SameFrameCancel,
        HeldCancel,
        HeldAbort,
    }

    for mode in [Mode::Escape, Mode::SameFrameCancel, Mode::HeldCancel, Mode::HeldAbort] {
        let mut h = harness_with_snapshot(colliding_destination_snapshot("Physical cancel"));
        let view = h.state().views.active.id();
        let sheet = h.state().session.project().unwrap().sheet_target();
        let revision = h.state().session.revision();
        let before = h.state().session.inspect()["project"].clone();
        let report = h.state_mut().session.execute(CAPTURE, &json!({"name":"Cancel","expected_revision":revision})).unwrap();
        let params = json!({"text":report["block"],"x_nm":25_400_000,"y_nm":0,"dry_run":true});
        search_block(&mut h, format!("schematic.insert_block {params}"));
        wait_for_block_job(&mut h);
        click_handle_step(&mut h, &format!("insert_block:{}:{}:ok", view.0, sheet.id()));
        let release = hold_block_result(h.state_mut());
        for _ in 0..4 {
            h.step();
        }
        let cancel_handle = format!("insert_block:{}:{}:cancel", view.0, sheet.id());
        let x_handle = format!("insert_block:{}:{}:x", view.0, sheet.id());
        let button =
            |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        match mode {
            Mode::Escape => {
                h.key_press(egui::Key::Escape);
                release();
            }
            Mode::SameFrameCancel => {
                let target = ui_handles(&mut h).into_iter().find(|(name, _, _)| name == &cancel_handle).unwrap().2;
                h.input_mut().events.extend([egui::Event::PointerMoved(target), button(target, true), button(target, false)]);
                release();
            }
            Mode::HeldCancel | Mode::HeldAbort => {
                let handles = ui_handles(&mut h);
                let target = handles.iter().find(|(name, _, _)| name == &cancel_handle).unwrap().2;
                let inside = handles.iter().find(|(name, _, _)| name == &x_handle).unwrap().2;
                h.input_mut().events.push(egui::Event::PointerMoved(target));
                h.step();
                // Make the worker result ready before the press frame, then verify both the
                // press frame and a subsequent held-down frame keep publication deferred.
                h.input_mut().events.push(button(target, true));
                release();
                for _ in 0..2 {
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        let ctx = h.ctx.clone();
                        h.state_mut().native_project_tick(&ctx, Duration::ZERO);
                        assert!(h.state().reusable_block_busy(), "{mode:?}");
                        assert_eq!(h.state().session.revision(), revision, "{mode:?}");
                    }
                    h.step();
                    assert!(matches!(h.state().dialog, Dialog::InsertBlock(_)), "{mode:?}");
                    assert!(h.state().reusable_block_busy(), "{mode:?}");
                    assert_eq!(h.state().session.revision(), revision, "{mode:?}");
                    assert_eq!(h.state().session.inspect()["project"], before, "{mode:?}");
                }
                if mode == Mode::HeldCancel {
                    h.input_mut().events.push(button(target, false));
                } else {
                    h.input_mut().events.extend([egui::Event::PointerMoved(inside), button(inside, false)]);
                }
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            // eframe retains unpainted root events for the next UI pass.
            let ctx = h.ctx.clone();
            h.state_mut().native_project_tick(&ctx, Duration::ZERO);
            assert!(h.state().reusable_block_busy(), "{mode:?}");
            assert_eq!(h.state().session.revision(), revision, "{mode:?}");
        }
        h.step();
        if mode == Mode::HeldAbort {
            // Releasing off Cancel inside the dialog holds the release frame and requests repaint,
            // then publishes on the follow-up frame without getting stuck.
            assert!(matches!(h.state().dialog, Dialog::InsertBlock(_)), "{mode:?}");
            assert!(h.state().reusable_block_busy(), "{mode:?}");
            assert_eq!(h.state().session.revision(), revision, "{mode:?}");
            assert!(h.ctx.has_requested_repaint(), "{mode:?}");
            h.step();
            assert!(matches!(h.state().dialog, Dialog::None), "{mode:?}");
            assert!(!h.state().reusable_block_busy(), "{mode:?}");
            assert!(h.state().session.revision() > revision, "{mode:?}");
            assert_eq!(h.state().session.project().unwrap().sheet_symbols().len(), 1);
            h.state_mut().session.apply("edit.undo", &Value::Null).unwrap();
        } else {
            assert!(matches!(h.state().dialog, Dialog::None), "{mode:?}");
            assert!(!h.state().reusable_block_busy(), "{mode:?}");
            assert_eq!(h.state().session.revision(), revision, "{mode:?}");
        }
        assert_eq!(h.state().session.inspect()["project"], before, "{mode:?}");
    }
}

/// Run the real immediate child callback with its own event stream. The root never sees the
/// dismissal, even though it polls file transfers before the child receives its input.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn detached_block_dialog_physical_cancel_precedes_ready_result() {
    use egui::{Event, Modifiers, PointerButton, ViewportId};
    use pcbcraft_engine::clipboard::blocks::CAPTURE;
    use std::{cell::RefCell, rc::Rc};

    for action in ["escape", "cancel", "held cancel", "search escape", "commit", "closed", "search closed"] {
        let mut h = harness_with_snapshot(colliding_destination_snapshot("Detached cancellation"));
        let ctx = h.ctx.clone();
        let main = h.state().views.main;
        let view = h.state().views.active.id();
        let child = h.state_mut().views.open_window(view).unwrap();
        let id = crate::editor_windows::viewport(child);
        let events = Rc::new(RefCell::new(Vec::new()));
        let pending = events.clone();
        egui::Context::set_immediate_viewport_renderer(move |ctx, mut viewport| {
            assert_eq!(viewport.ids.this, id);
            let mut input = egui::RawInput {
                viewport_id: id,
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1100.0, 760.0))),
                time: Some(ctx.input(|i| i.time)),
                events: std::mem::take(&mut *pending.borrow_mut()),
                focused: true,
                ..Default::default()
            };
            input.viewports.insert(id, egui::ViewportInfo { parent: Some(ViewportId::ROOT), focused: Some(true), ..Default::default() });
            ctx.run_ui(input, |ui| (viewport.viewport_ui_cb)(ui)).textures_delta.clear();
        });
        ctx.set_embed_viewports(false);
        h.input_mut().focused = false;
        h.run_steps(3);
        let revision = h.state().session.revision();
        let before = h.state().session.inspect()["project"].clone();
        let report = h.state_mut().session.execute(CAPTURE, &json!({"name":"Cancel","expected_revision":revision})).unwrap();
        let preview = !action.starts_with("search");
        let params = json!({"text":report["block"],"x_nm":25_400_000,"y_nm":0,"dry_run":preview});
        h.state_mut().bind_editor_host(child);
        search_block(&mut h, format!("schematic.insert_block {params}"));
        h.state_mut().bind_editor_host(main);
        if preview {
            // A dry run can still finish while the root is covered.
            let release_preview = hold_block_result(h.state_mut());
            release_preview();
            h.state_mut().native_project_tick(&ctx, Duration::ZERO);
            assert!(!h.state().reusable_block_busy());
            h.run();
            let Dialog::InsertBlock(draft) = std::mem::replace(&mut h.state_mut().dialog, Dialog::None) else { panic!("missing preview") };
            let point = draft.parsed_point().unwrap();
            h.state_mut().commit_block_at(&ctx, draft, point);
        }
        assert_eq!(h.state().dialog_host(), child);
        let mut release = Some(hold_block_result(h.state_mut()));
        h.run_steps(4);
        match action {
            "escape" | "search escape" => {
                events.borrow_mut().push(Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                });
            }
            "cancel" | "held cancel" => {
                let Dialog::InsertBlock(draft) = &h.state().dialog else { panic!("missing insert dialog") };
                let target = draft.dismiss_target();
                let pos = h.state().automation.test_targets(child).into_iter().find(|(name, _, _)| *name == target).unwrap().2;
                let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
                events.borrow_mut().push(Event::PointerMoved(pos));
                h.step();
                events.borrow_mut().push(button(true));
                if action == "held cancel" {
                    release.take().unwrap()();
                    // Hold through both the press frame and a subsequent held-down frame.
                    for _ in 0..2 {
                        h.step();
                        assert!(matches!(h.state().dialog, Dialog::InsertBlock(_)), "{action}");
                        assert!(h.state().reusable_block_busy(), "{action}");
                        assert_eq!(h.state().session.revision(), revision, "{action}");
                        assert_eq!(h.state().session.inspect()["project"], before, "{action}");
                    }
                } else {
                    h.step();
                }
                events.borrow_mut().push(button(false));
            }
            "closed" | "search closed" => h.state_mut().views.close_host(child),
            _ => assert_eq!(action, "commit"),
        }
        if let Some(release) = release {
            release();
        }
        // A root-only logic tick (e.g. covered root window) must not commit a detached insertion
        // before the owning child viewport can process its queued Escape or Cancel release.
        h.state_mut().native_project_tick(&ctx, Duration::ZERO);
        if action.ends_with("closed") {
            assert!(matches!(h.state().dialog, Dialog::None), "{action}");
            assert!(!h.state().reusable_block_busy(), "{action}");
        } else {
            assert!(h.state().reusable_block_busy(), "{action}");
        }
        assert_eq!(h.state().session.revision(), revision, "{action}");
        assert_eq!(h.state().session.inspect()["project"], before, "{action}");
        h.step();
        assert!(events.borrow().is_empty());
        assert!(matches!(h.state().dialog, Dialog::None), "{action}");
        assert!(!h.state().reusable_block_busy(), "{action}");
        if action == "commit" {
            // A single edit can advance the revision past several freshly allocated IDs.
            assert!(h.state().session.revision() > revision);
            assert_eq!(h.state().session.project().unwrap().sheet_symbols().len(), 1);
            h.state_mut().session.apply("edit.undo", &Value::Null).unwrap();
        } else {
            assert_eq!(h.state().session.revision(), revision, "{action}");
        }
        assert_eq!(h.state().session.inspect()["project"], before, "{action}");
    }
}

/// A clean project's pending Quit must not swallow write or post-publish sync errors.
#[test]
fn failed_block_export_cancels_queued_quit() {
    for reason in ["Could not write block file", "Block saved, but syncing its directory failed"] {
        let mut h = harness_with_snapshot(colliding_destination_snapshot("Quit"));
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        app.reusable_block_files.start_save(&ctx, "test.pcblock".into(), Vec::new()).unwrap();
        app.begin_project_close(&ctx);
        assert!(app.waiting.is_some());
        app.reusable_block_files.complete_save_for_test(Err(reason.into())).unwrap();
        app.poll_reusable_block_files(&ctx);
        app.finish_waiting(&ctx);
        assert!(app.waiting.is_none() && !app.close_allowed && app.file_notice.is_none());
        assert_eq!(app.message.as_deref(), Some(reason));
        assert!(matches!(app.dialog, Dialog::None));
    }
}

/// The same note that a lossy browser decoder would manufacture must preview only when
/// the file actually contains the UTF-8 encoding of the replacement character.
#[test]
fn block_picker_rejects_malformed_note_bytes_before_preview() {
    use pcbcraft_engine::clipboard::blocks::CAPTURE;

    let mut source = Session::default();
    source.apply("project.new", &json!({"name": "Note source"})).unwrap();
    let sheet = populate_five_part_block(&mut source);
    let params = json!({"sheet": sheet.id(), "name": "Note block", "expected_revision": source.revision()});
    let capture = source.execute(CAPTURE, &params).unwrap();
    let block = capture["block"].as_str().unwrap();
    let offset = block.find("5-part analog stage").unwrap();
    let mut malformed = block.as_bytes().to_vec();
    malformed[offset] = 0xff;
    let valid = block.replacen("5-part analog stage", "\u{fffd}-part analog stage", 1);
    assert_eq!(String::from_utf8_lossy(&malformed), valid);

    let mut dest = harness_with_project("Note destination");
    let ctx = dest.ctx.clone();
    let before = dest.state().session.inspect();
    dest.state_mut().begin_insert_block_active(&ctx, None);
    let result = decode_block_text(malformed).map(|text| Outcome::Loaded { text });
    dest.state_mut().reusable_block_files.complete_open_for_test(result).unwrap();
    dest.state_mut().poll_reusable_block_files(&ctx);
    assert_eq!(dest.state().message.as_deref(), Some("Block file is not valid UTF-8 text."));
    assert!(matches!(dest.state().dialog, Dialog::None));
    assert!(!dest.state().reusable_block_busy());
    assert_eq!(dest.state().session.inspect(), before);

    dest.state_mut().begin_insert_block_active(&ctx, None);
    let result = decode_block_text(valid.into_bytes()).map(|text| Outcome::Loaded { text });
    dest.state_mut().reusable_block_files.complete_open_for_test(result).unwrap();
    dest.step();
    wait_for_block_job(&mut dest);
    let Dialog::InsertBlock(draft) = &dest.state().dialog else {
        panic!("expected a preview for a correctly encoded note");
    };
    assert!(draft.can_insert());
    assert_eq!(draft.preview.as_ref().unwrap().texts[0].text, "\u{fffd}-part analog stage");
    assert_eq!(dest.state().session.inspect(), before);
}

/// End-to-end 5-part block parity test: save via off-thread GUI `BlockJob` with named MCP handles,
/// persist to disk atomically, insert into colliding destination projects (with an existing
/// `SIG_LOCAL` net label) via GUI off-thread preview/commit, headless `schematic.insert_block`,
/// AND live MCP over the loopback socket, verifying identical `BlockPreview`, identical full
/// mutated schematic state, ordinary editability of inserted objects, inert Cancel, and 1-step Undo.
#[test]
fn five_part_gui_save_and_insert_matches_headless_and_live_mcp() {
    use pcbcraft_engine::clipboard::blocks::INSERT;

    // 1. Source project with 5 parts, wires, local/global labels, hierarchical port, free text.
    let mut source = harness_with_project("Five part source");
    let source_sheet = {
        let app = source.state_mut();
        let sheet = populate_five_part_block(&mut app.session);
        app.views.sync(&app.session);
        sheet
    };
    source.run();

    let source_rev = source.state().session.revision();
    let source_snap = source.state().session.snapshot().unwrap();
    let view_id = source.state().views.active.id().0;

    // Save the whole sheet through the Project Browser action without a selection.
    let ctx = source.ctx.clone();
    source.state_mut().begin_save_block_for_sheet(&ctx, ViewId(view_id), source_sheet);
    source.run();
    assert!(matches!(source.state().dialog, Dialog::SaveBlock(_)));

    let save_scope = format!("save_block:{view_id}:{}", source_sheet.id());
    let handles: BTreeSet<String> = ui_handles(&mut source).into_iter().map(|(name, _, _)| name).collect();
    assert!(handles.contains(&format!("{save_scope}:name")), "missing save name handle: {handles:?}");
    assert!(handles.contains(&format!("{save_scope}:ok")), "missing save ok handle");
    assert!(handles.contains(&format!("{save_scope}:cancel")), "missing save cancel handle");

    // Rename block in draft and click Save Block… via its named handle (runs off-thread BlockJob).
    if let Dialog::SaveBlock(draft) = &mut source.state_mut().dialog {
        draft.name = "Five Part Stage".into();
    }
    source.run();
    click_handle_step(&mut source, &format!("{save_scope}:ok"));
    wait_for_block_job(&mut source);

    // Source project revision, snapshot and history are completely untouched.
    assert_eq!(source.state().session.revision(), source_rev);
    assert!(Arc::ptr_eq(&source_snap, &source.state().session.snapshot().unwrap()));
    assert!(matches!(source.state().dialog, Dialog::None));
    assert!(source.state().reusable_block_files.busy());

    let (file_name, bytes) = source.state().reusable_block_files.captured_save.clone().expect("save bytes captured");
    assert_eq!(file_name, "Five-Part-Stage.pcblock");

    // Write & read through the real atomic file path.
    let dir = tempfile::tempdir().unwrap();
    let disk_path = dir.path().join(&file_name);
    write_block_file(&disk_path, &bytes).unwrap();
    let block_text = read_block_file(&disk_path).unwrap();

    source.state_mut().reusable_block_files.complete_save_for_test(Ok(Outcome::Saved(format!("Saved block {file_name}")))).unwrap();
    source.run();
    assert!(!source.state().reusable_block_files.busy());
    assert_eq!(source.state().file_notice.as_deref(), Some("Saved block Five-Part-Stage.pcblock"));

    // 2. Identical colliding destination snapshots for GUI, headless, and live MCP.
    let base_dest = colliding_destination_snapshot("Colliding destination");
    let mut dest = harness_with_snapshot(base_dest.clone());
    let dest_sheet = dest.state().session.project().unwrap().sheet_target();
    let dest_view_id = dest.state().views.active.id().0;
    let dest_rev = dest.state().session.revision();
    let dest_snap = dest.state().session.snapshot().unwrap();
    let dest_before_project = dest.state().session.inspect()["project"].clone();

    let ctx = dest.ctx.clone();
    dest.state_mut().begin_insert_block_active(&ctx, Some(Point { x_nm: 10_000_000, y_nm: 5_000_000 }));
    assert!(dest.state().reusable_block_files.busy());
    dest.state_mut().reusable_block_files.complete_open_for_test(Ok(Outcome::Loaded { text: block_text.clone() })).unwrap();
    dest.step();
    wait_for_block_job(&mut dest);

    // Edit X/Y coordinates in the dialog to prove superseding off-thread preview jobs work cleanly.
    if let Dialog::InsertBlock(draft) = &mut dest.state_mut().dialog {
        draft.x = "25.4".into();
        draft.y = "12.7".into();
    }
    dest.step();
    wait_for_block_job(&mut dest);

    let insert_scope = format!("insert_block:{dest_view_id}:{}", dest_sheet.id());
    let gui_preview = {
        let Dialog::InsertBlock(draft) = &dest.state().dialog else {
            panic!("expected InsertBlock dialog");
        };
        let preview = draft.preview.as_ref().expect("valid block preview").clone();
        assert_eq!(preview.name, "Five Part Stage");
        assert_eq!(preview.counts.symbols, 5);
        assert_eq!(preview.counts.wires, 4);
        assert_eq!(preview.counts.net_labels, 2);
        assert_eq!(preview.counts.ports, 1);
        assert_eq!(preview.counts.texts, 1);
        assert_eq!(preview.counts.sheets, 1);
        assert_eq!(preview.references.len(), 5);
        // Existing destination already had R1 and SIG_LOCAL: inserted local label must be isolated
        // while VCC_3V3 global label stays untouched.
        assert!(!preview.references.iter().any(|r| r == "R1"), "existing R1 must not collide: {:?}", preview.references);
        assert!(
            preview.labels.iter().any(|l| l.style == "local" && l.name.starts_with("SIG_LOCAL~")),
            "colliding local label must be isolated: {:?}",
            preview.labels
        );
        assert!(preview.labels.iter().any(|l| l.style == "global" && l.name == "VCC_3V3"), "global label must keep its name: {:?}", preview.labels);
        preview
    };
    let handles: BTreeSet<String> = ui_handles(&mut dest).into_iter().map(|(name, _, _)| name).collect();
    for suffix in ["x", "y", "ok", "cancel"] {
        assert!(handles.contains(&format!("{insert_scope}:{suffix}")), "missing {insert_scope}:{suffix}");
    }

    // Exercise the real preview pager with a final reference beyond the first 64 rows.
    if let Dialog::InsertBlock(draft) = &mut dest.state_mut().dialog {
        draft.preview.as_mut().unwrap().references = (1..=65).map(|i| format!("R{i}")).collect();
    }
    dest.run();
    let previous = format!("{insert_scope}:previous");
    let next = format!("{insert_scope}:next");
    assert!(ui_handles(&mut dest).iter().any(|(name, enabled, _)| name == &previous && !enabled));
    click_handle(&mut dest, &next);
    dest.get_by_label("References: R65");
    assert!(ui_handles(&mut dest).iter().any(|(name, enabled, _)| name == &next && !enabled));
    click_handle(&mut dest, &previous);
    dest.get_by_label("Page 1 of 2");

    // Cancel must be completely inert.
    click_handle(&mut dest, &format!("{insert_scope}:cancel"));
    assert!(matches!(dest.state().dialog, Dialog::None));
    assert_eq!(dest.state().session.revision(), dest_rev);
    assert!(Arc::ptr_eq(&dest_snap, &dest.state().session.snapshot().unwrap()));

    // Reopen and commit at (25.4 mm, 12.7 mm) via off-thread BlockJob + Session::commit_block.
    let ctx = dest.ctx.clone();
    dest.state_mut().begin_insert_block_active(&ctx, Some(Point { x_nm: 25_400_000, y_nm: 12_700_000 }));
    dest.state_mut().reusable_block_files.complete_open_for_test(Ok(Outcome::Loaded { text: block_text.clone() })).unwrap();
    dest.step();
    wait_for_block_job(&mut dest);
    click_handle_step(&mut dest, &format!("{insert_scope}:ok"));
    wait_for_block_job(&mut dest);

    assert!(matches!(dest.state().dialog, Dialog::None));
    assert!(dest.state().session.revision() > dest_rev);
    assert!(dest.state().views.active.schematic.selected_hierarchy.is_some());
    let gui_state = semantic_schematic_state(&dest.state().session);

    // 3. Headless `schematic.insert_block` dry-run preview and commit on the identical snapshot.
    let mut headless = Session::default();
    headless.open_snapshot(base_dest.clone());
    let headless_sheet = headless.project().unwrap().sheet_target();
    let headless_preview_val = headless
        .execute(
            INSERT,
            &json!({
                "sheet": headless_sheet.id(),
                "text": block_text,
                "x_nm": 25_400_000,
                "y_nm": 12_700_000,
                "expected_revision": headless.revision(),
                "dry_run": true,
            }),
        )
        .unwrap();
    let headless_preview: BlockPreview = serde_json::from_value(headless_preview_val["block_preview"].clone()).unwrap();
    assert_eq!(gui_preview, headless_preview, "GUI and headless BlockPreview must match exactly");

    headless
        .execute(
            INSERT,
            &json!({
                "sheet": headless_sheet.id(),
                "text": block_text,
                "x_nm": 25_400_000,
                "y_nm": 12_700_000,
                "expected_revision": headless.revision(),
            }),
        )
        .unwrap();
    let headless_state = semantic_schematic_state(&headless);
    assert_eq!(gui_state, headless_state, "GUI and headless mutated schematic state must match identically");

    // 4. Live MCP over real loopback socket (`LiveControl` -> `start_remote_block` -> `poll_remote_block`).
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut live = harness_with_snapshot(base_dest.clone());
        let live_sheet = live.state().session.project().unwrap().sheet_target();
        let live_rev = live.state().session.revision();
        let live_preview_reply = call_live_socket(
            &mut live,
            json!({
                "method": "engine.execute",
                "params": {
                    "command": INSERT,
                    "params": {
                        "sheet": live_sheet.id(),
                        "text": block_text,
                        "x_nm": 25_400_000,
                        "y_nm": 12_700_000,
                        "expected_revision": live_rev,
                        "dry_run": true,
                    },
                    "inspect": false,
                },
            }),
        );
        let live_preview: BlockPreview = serde_json::from_value(live_preview_reply["result"]["block_preview"].clone()).unwrap();
        assert_eq!(live_preview, gui_preview, "Live MCP and GUI BlockPreview must match exactly");
        assert_eq!(live.state().session.revision(), live_rev, "dry-run live MCP preview must not mutate revision");

        let live_commit_reply = call_live_socket(
            &mut live,
            json!({
                "method": "engine.execute",
                "params": {
                    "command": INSERT,
                    "params": {
                        "sheet": live_sheet.id(),
                        "text": block_text,
                        "x_nm": 25_400_000,
                        "y_nm": 12_700_000,
                        "expected_revision": live_rev,
                    },
                    "inspect": false,
                },
            }),
        );
        assert!(live_commit_reply.get("error").is_none(), "live MCP insert failed: {live_commit_reply}");
        let live_state = semantic_schematic_state(&live.state().session);
        assert_eq!(live_state, gui_state, "Live MCP and GUI mutated schematic state must match identically");
    }

    // 5. Ordinary editability: edit an inserted symbol and text on the inserted child sheet using
    // standard engine commands, then undo those edits and prove 1-step Undo reverts the whole block.
    let child_sheet =
        dest.state().session.project().unwrap().sheets().find(|s| s.target != dest_sheet).expect("inserted child sheet must exist").target;
    let inserted_symbol = dest.state().session.project().unwrap().for_sheet(child_sheet).unwrap().symbols()[0].id();
    let rev_before_edit = dest.state().session.revision();
    dest.state_mut()
        .session
        .apply(
            pcbcraft_engine::SET_SYMBOL_FIELDS,
            &json!({
                "sheet": child_sheet.id(),
                "symbol": inserted_symbol,
                "value": "4k7",
                "expected_revision": rev_before_edit,
            }),
        )
        .unwrap();
    assert_eq!(dest.state().session.revision(), rev_before_edit + 1);
    assert!(
        dest.state().session.project().unwrap().components().any(|part| part.value() == "4k7"),
        "ordinary SET_SYMBOL_FIELDS edit must update inserted component value"
    );

    // Undo the ordinary edit, then 1-step Undo reverts the entire GUI block insertion.
    // Session revisions never repeat across undo/redo, and undo preserves numeric ID watermarks,
    // so full project inspection equality proves complete 1-step rollback.
    dest.state_mut().session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(dest.state().session.revision(), rev_before_edit + 2);
    dest.state_mut().session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(dest.state().session.inspect()["project"], dest_before_project);
}

/// Scope selection in Save as Block… publishes named scope buttons and captures only the chosen
/// subset; invalid block text and bad coordinates keep Insert Block open with clear errors.
#[test]
fn selection_scope_and_validation_errors_keep_dialogs_safe() {
    use pcbcraft_engine::clipboard::blocks::INSERT;

    let mut h = harness_with_project("Scope and errors");
    let sheet = {
        let app = h.state_mut();
        let sheet = populate_five_part_block(&mut app.session);
        app.views.sync(&app.session);
        sheet
    };
    let first_sym = h.state().session.project().unwrap().for_sheet(sheet).unwrap().symbols()[0].id();
    h.state_mut().select(Selection::one_symbol(first_sym));
    h.run();

    let view_id = h.state().views.active.id().0;
    let ctx = h.ctx.clone();
    h.state_mut().begin_save_block_active(&ctx);
    h.run();
    let save_scope = format!("save_block:{view_id}:{}", sheet.id());
    let handles: BTreeSet<String> = ui_handles(&mut h).into_iter().map(|(name, _, _)| name).collect();
    assert!(handles.contains(&format!("{save_scope}:scope")), "missing scope dropdown handle: {handles:?}");

    // Open scope dropdown and switch to Whole sheet via named handle, then back to Selection.
    click_handle(&mut h, &format!("{save_scope}:scope"));
    let open_handles: BTreeSet<String> = ui_handles(&mut h).into_iter().map(|(name, _, _)| name).collect();
    assert!(open_handles.contains(&format!("{save_scope}:scope:selection")));
    assert!(open_handles.contains(&format!("{save_scope}:scope:sheet")));
    click_handle(&mut h, &format!("{save_scope}:scope:sheet"));
    assert!(matches!(&h.state().dialog, Dialog::SaveBlock(d) if d.scope == CaptureScope::Sheet));
    click_handle(&mut h, &format!("{save_scope}:scope"));
    click_handle(&mut h, &format!("{save_scope}:scope:selection"));
    assert!(matches!(&h.state().dialog, Dialog::SaveBlock(d) if d.scope == CaptureScope::Selection));

    // Save selection only -> off-thread capture produces a block with 1 symbol, not 5.
    click_handle_step(&mut h, &format!("{save_scope}:ok"));
    wait_for_block_job(&mut h);
    let (_, bytes) = h.state().reusable_block_files.captured_save.clone().unwrap();
    let sel_text = String::from_utf8(bytes).unwrap();
    h.state_mut().reusable_block_files.complete_save_for_test(Ok(Outcome::Cancelled)).unwrap();
    h.run();

    let rev = h.state().session.revision();
    let preview = h
        .state_mut()
        .session
        .execute(INSERT, &json!({"sheet": sheet.id(), "text": sel_text, "x_nm": 0, "y_nm": 0, "dry_run": true, "expected_revision": rev}))
        .unwrap();
    assert_eq!(preview["block_preview"]["counts"]["symbols"], 1);

    // Invalid `.pcblock` text opens Insert Block with disabled ok button and clear error.
    let ctx = h.ctx.clone();
    h.state_mut().begin_insert_block_active(&ctx, None);
    h.state_mut().reusable_block_files.complete_open_for_test(Ok(Outcome::Loaded { text: "not valid json".into() })).unwrap();
    h.step();
    wait_for_block_job(&mut h);
    let insert_scope = format!("insert_block:{view_id}:{}", sheet.id());
    let (_, ok_enabled, _) = ui_handles(&mut h).into_iter().find(|(name, _, _)| name == &format!("{insert_scope}:ok")).unwrap();
    assert!(!ok_enabled, "invalid block preview must disable Insert Block button");
    click_handle(&mut h, &format!("{insert_scope}:cancel"));
    assert!(matches!(h.state().dialog, Dialog::None));

    for detached in [false, true] {
        exercise_block_cursor(&sel_text, detached);
    }
    check_invalid_coordinate(&mut h, sel_text, &insert_scope);
}

/// The preview and paste gesture must share a host, including after the dialog closes.
fn exercise_block_cursor(text: &str, detached: bool) {
    let mut dest = harness_with_project("Block cursor");
    if detached {
        let source = dest.state().views.active.id();
        let host = dest.state_mut().views.open_window(source).unwrap();
        dest.state_mut().bind_editor_host(host);
        dest.run();
    }
    let host = dest.state().views.host;
    assert_eq!(host != dest.state().views.main, detached);
    let target = dest.state().session.project().unwrap().sheet_target();
    let place = format!("insert_block:{}:{}:place", dest.state().views.active.id().0, target.id());
    let before = dest.state().session.snapshot().unwrap();
    for cancel in [true, false] {
        let ctx = dest.ctx.clone();
        dest.state_mut().begin_insert_block_active(&ctx, None);
        dest.state_mut().reusable_block_files.complete_open_for_test(Ok(Outcome::Loaded { text: text.to_owned() })).unwrap();
        dest.step();
        wait_for_block_job(&mut dest);
        assert_eq!(dest.state().dialog_host(), host);
        click_handle(&mut dest, &place);
        dest.step();
        assert_eq!(dest.state().views.host, host);
        assert!(dest.state().views.active.schematic.clipboard.active());
        assert!(Arc::ptr_eq(&before, &dest.state().session.snapshot().unwrap()));
        if cancel {
            press_escape(&mut dest);
            assert!(!dest.state().views.active.schematic.clipboard.active());
            assert!(Arc::ptr_eq(&before, &dest.state().session.snapshot().unwrap()));
        } else {
            let rect = dest.get_by_label("Schematic canvas").rect();
            let at = dest.state().views.active.camera.screen(Point { x_nm: 12 * GRID_NM, y_nm: 8 * GRID_NM }, rect);
            crate::tests::click_canvas_at(&mut dest, at);
            wait_for_block_job(&mut dest);
            assert!(!dest.state().views.active.schematic.clipboard.active());
            assert_eq!(dest.state().session.project().unwrap().symbols().len(), 1);
        }
    }
}

/// Valid `.pcblock` with unparseable X coordinate disables Insert Block button.
fn check_invalid_coordinate(h: &mut Harness<'_, PcbApp>, sel_text: String, insert_scope: &str) {
    let ctx = h.ctx.clone();
    h.state_mut().begin_insert_block_active(&ctx, None);
    h.state_mut().reusable_block_files.complete_open_for_test(Ok(Outcome::Loaded { text: sel_text })).unwrap();
    h.step();
    wait_for_block_job(h);
    if let Dialog::InsertBlock(draft) = &mut h.state_mut().dialog {
        draft.x = "not-a-length".into();
    }
    h.run();
    let (_, ok_enabled, _) = ui_handles(h).into_iter().find(|(name, _, _)| name == &format!("{insert_scope}:ok")).unwrap();
    assert!(!ok_enabled, "invalid coordinate must disable Insert Block button");
    click_handle(h, &format!("{insert_scope}:cancel"));
}

/// Real UI controls across Ribbon, Project Browser sheet context menu, Schematic canvas context
/// menu, and Hierarchy context menu wire to Save as Block… / Insert Block… and accurately disable
/// Insert Block… in ReadOnly mode and both actions while a block file operation is in flight.
#[test]
fn real_ui_menus_enforce_readonly_busy_and_open_addressed_dialogs() {
    let mut h = harness_with_project("Menu wiring");
    let root = h.state().session.project().unwrap().sheet_target();
    let rev = h.state().session.revision();
    let second_sheet = {
        let app = h.state_mut();
        app.session
            .apply(hierarchy::CREATE_CHILD, &json!({"sheet": root.id(), "name": "Power Stage", "x_nm": 0, "y_nm": 0, "expected_revision": rev}))
            .unwrap();
        let second = app.session.project().unwrap().sheets().find(|s| s.name == "Power Stage").unwrap().target;
        app.views.sync(&app.session);
        second
    };
    h.set_size(egui::vec2(1600.0, 1000.0));
    h.state_mut().parts.open = false;
    h.state_mut().browser.open = true;
    h.run();

    let view = h.state().views.active.id().0;
    let sheet_sym_id = h.state().session.project().unwrap().for_sheet(root).unwrap().sheet_symbols()[0].id;
    let ribbon_save = "toolbar:Clipboard:menu:Save as Block…";
    let ribbon_insert = "toolbar:Clipboard:menu:Insert Block…";
    let browser_row = format!("browser:{view}:sheet:{}", second_sheet.id());
    let browser_save = format!("{browser_row}:menu:save_block");
    let browser_insert = format!("{browser_row}:menu:insert_block");
    let canvas_save = format!("canvas_menu:{view}:schematic:Save as Block…");
    let canvas_insert = format!("canvas_menu:{view}:schematic:Insert Block…");
    let hierarchy_save = format!("canvas_menu:{view}:schematic:hierarchy:sheet-symbol-{sheet_sym_id}:Save as Block…");

    // Empty and sheet-pin-only selections cannot fall back to exporting the whole sheet.
    assert!(!h.state().can_save_block_selection());
    click_handle(&mut h, "toolbar:Clipboard:menu");
    assert!(ui_handles(&mut h).iter().any(|(n, e, _)| n == ribbon_save && !*e));
    press_escape(&mut h);
    h.state_mut().views.active.schematic.selected_hierarchy = Some((crate::hierarchy::Kind::SheetPin, 1));
    assert!(!h.state().can_save_block_selection());
    let ctx = h.ctx.clone();
    h.state_mut().begin_save_block_active(&ctx);
    assert!(matches!(h.state().dialog, Dialog::None));
    h.state_mut().select(Selection::one_sheet_pin(1));
    assert!(!h.state().can_save_block_selection());
    h.state_mut().begin_save_block_active(&ctx);
    assert!(matches!(h.state().dialog, Dialog::None));
    h.state_mut().select(Selection::default());
    h.state_mut().views.active.schematic.selected_hierarchy = Some((crate::hierarchy::Kind::Sheet, sheet_sym_id));

    // 1. Ribbon Clipboard extras menu: both enabled in Edit; clicking Save as Block… opens SaveBlock.
    click_handle(&mut h, "toolbar:Clipboard:menu");
    let handles = ui_handles(&mut h);
    assert!(handles.iter().any(|(n, e, _)| n == ribbon_save && *e), "ribbon Save as Block… must be enabled in Edit");
    assert!(handles.iter().any(|(n, e, _)| n == ribbon_insert && *e), "ribbon Insert Block… must be enabled in Edit");
    click_handle(&mut h, ribbon_save);
    assert!(matches!(h.state().dialog, Dialog::SaveBlock(_)));
    dismiss_save_block(&mut h);

    // 2. Project Browser sheet context menu: right-click row, verify enabled, click Save & Insert.
    h.state_mut().views.active.schematic.selected_hierarchy = None;
    right_click_handle(&mut h, &browser_row);
    let handles = ui_handles(&mut h);
    assert!(handles.iter().any(|(n, e, _)| n == &browser_save && *e), "browser Save as Block… must be enabled in Edit");
    assert!(handles.iter().any(|(n, e, _)| n == &browser_insert && *e), "browser Insert Block… must be enabled in Edit");
    click_handle(&mut h, &browser_save);
    match &h.state().dialog {
        Dialog::SaveBlock(draft) => {
            assert_eq!(draft.sheet, second_sheet);
            assert_eq!(draft.sheet_name, "Power Stage");
            assert_eq!(draft.scope, CaptureScope::Sheet);
        }
        other => panic!("expected SaveBlock from Browser menu, got {other:?}"),
    }
    dismiss_save_block(&mut h);

    right_click_handle(&mut h, &browser_row);
    click_handle(&mut h, &browser_insert);
    assert!(h.state().reusable_block_busy(), "Browser Insert Block… must start async open transfer");
    // While busy, Ribbon and Browser menu items must both report disabled.
    click_handle(&mut h, "toolbar:Clipboard:menu");
    let handles = ui_handles(&mut h);
    assert!(handles.iter().any(|(n, e, _)| n == ribbon_save && !*e), "ribbon Save must be disabled while busy");
    assert!(handles.iter().any(|(n, e, _)| n == ribbon_insert && !*e), "ribbon Insert must be disabled while busy");
    press_escape(&mut h);
    right_click_handle(&mut h, &browser_row);
    let handles = ui_handles(&mut h);
    assert!(handles.iter().any(|(n, e, _)| n == &browser_save && !*e), "browser Save must be disabled while busy");
    assert!(handles.iter().any(|(n, e, _)| n == &browser_insert && !*e), "browser Insert must be disabled while busy");
    press_escape(&mut h);
    h.state_mut().reusable_block_files.complete_open_for_test(Ok(Outcome::Cancelled)).unwrap();
    h.run();
    assert!(!h.state().reusable_block_busy());

    // 3. Schematic canvas blank area context menu & Hierarchy sheet-symbol context menu.
    let canvas_rect = h.get_by_label("Schematic canvas").rect();
    let blank_pos = egui::pos2(canvas_rect.right() - 120.0, canvas_rect.center().y);
    pointer_click_pos(&mut h, blank_pos, egui::PointerButton::Secondary);
    assert!(ui_handles(&mut h).iter().any(|(n, e, _)| n == &canvas_save && !*e));
    press_escape(&mut h);
    h.state_mut().views.active.schematic.selected_hierarchy = Some((crate::hierarchy::Kind::Sheet, sheet_sym_id));
    pointer_click_pos(&mut h, blank_pos, egui::PointerButton::Secondary);
    let handles = ui_handles(&mut h);
    assert!(handles.iter().any(|(n, e, _)| n == &canvas_save && *e), "canvas Save as Block… must be enabled in Edit");
    assert!(handles.iter().any(|(n, e, _)| n == &canvas_insert && *e), "canvas Insert Block… must be enabled in Edit");
    click_handle(&mut h, &canvas_save);
    assert!(matches!(h.state().dialog, Dialog::SaveBlock(_)));
    dismiss_save_block(&mut h);

    // Right-click directly on the placed sheet symbol to open the real Hierarchy context menu.
    let sym_model_center = {
        let project = h.state().session.project().unwrap();
        let view = project.for_sheet(root).unwrap();
        let block = &view.sheet_symbols()[0];
        let size = project.sheet_symbol_size(block);
        Point { x_nm: block.at.x_nm + size.x_nm / 2, y_nm: block.at.y_nm + size.y_nm / 2 }
    };
    let sym_center = h.state().views.active.camera.screen(sym_model_center, canvas_rect);
    pointer_click_pos(&mut h, sym_center, egui::PointerButton::Secondary);
    let handles = ui_handles(&mut h);
    assert!(handles.iter().any(|(n, e, _)| n == &hierarchy_save && *e), "hierarchy Save as Block… must be enabled in Edit");
    click_handle(&mut h, &hierarchy_save);
    match &h.state().dialog {
        Dialog::SaveBlock(draft) => {
            assert_eq!(draft.name, "Power Stage");
            assert!(draft.objects.contains(&format!("sheet-symbol-{sheet_sym_id}")));
            assert_eq!(draft.scope, CaptureScope::Selection);
        }
        other => panic!("expected SaveBlock from Hierarchy menu, got {other:?}"),
    }
    dismiss_save_block(&mut h);

    // 4. ReadOnly scope: Save as Block… stays enabled; Insert Block… is disabled on Ribbon, Browser, and Canvas.
    switch_session_scope(h.state_mut(), SessionScope::ReadOnly);
    h.state_mut().views.active.schematic.selected_hierarchy = Some((crate::hierarchy::Kind::Sheet, sheet_sym_id));
    h.run();
    click_handle(&mut h, "toolbar:Clipboard:menu");
    let handles = ui_handles(&mut h);
    assert!(handles.iter().any(|(n, e, _)| n == ribbon_save && *e), "ribbon Save stays enabled in ReadOnly");
    assert!(handles.iter().any(|(n, e, _)| n == ribbon_insert && !*e), "ribbon Insert must be disabled in ReadOnly");
    press_escape(&mut h);
    h.state_mut().views.active.schematic.selected_hierarchy = Some((crate::hierarchy::Kind::Sheet, sheet_sym_id));

    right_click_handle(&mut h, &browser_row);
    let handles = ui_handles(&mut h);
    assert!(handles.iter().any(|(n, e, _)| n == &browser_save && *e), "browser Save stays enabled in ReadOnly");
    assert!(handles.iter().any(|(n, e, _)| n == &browser_insert && !*e), "browser Insert must be disabled in ReadOnly");
    press_escape(&mut h);

    pointer_click_pos(&mut h, blank_pos, egui::PointerButton::Secondary);
    let handles = ui_handles(&mut h);
    assert!(handles.iter().any(|(n, e, _)| n == &canvas_save && *e), "canvas Save stays enabled in ReadOnly");
    assert!(handles.iter().any(|(n, e, _)| n == &canvas_insert && !*e), "canvas Insert must be disabled in ReadOnly");
    press_escape(&mut h);
}

/// Reusable-block busy state integrates with project save/close/autosave/inspect/automation gates,
/// `BlockSource::is_current` rejects same-revision project replacement, and `open_insert_block_dialog`
/// rechecks `SessionScope::ReadOnly` when an async file pick completes.
#[test]
fn reusable_block_gates_authority_and_readonly_rechecks() {
    let mut h = harness_with_snapshot(colliding_destination_snapshot("Authority gates"));
    let ctx = h.ctx.clone();

    // Start an async Insert Block… file pick so reusable_block_busy() is true.
    h.state_mut().begin_insert_block_active(&ctx, None);
    h.run();
    assert!(h.state().reusable_block_busy());
    assert!(!h.state().can_close_document(), "Close Project must be disabled while a block file op runs");
    let blocker = h.state().editor_blocker(false).unwrap();
    assert_eq!(blocker.details()["blocker"], "file_operation");
    let advice = blocker.message("view.fit");
    assert!(advice.contains("cancel the picker") && !advice.contains("file.abandon"));

    // editor.inspect must report file_operation = true while reusable_block_busy().
    let inspected =
        pcbcraft_mcp::live::call_editor(&mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx }, &json!({"method": "editor.inspect"}))
            .expect("editor.inspect succeeds");
    assert_eq!(inspected["file_operation"], json!(true));

    // close_discard_approved() must return false while reusable_block_busy().
    h.state_mut().close_allowed = true;
    h.state_mut().close_approved_revision = Some(h.state().session.revision());
    assert!(!h.state().close_discard_approved());
    h.state_mut().close_allowed = false;

    // Even Escape must be refused while the block picker owns the editor.
    let ui_err = pcbcraft_mcp::live::call_editor(
        &mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx },
        &json!({"method":"engine.execute","params":{"command":"ui.key","params":{"window":0,"key":"Escape"}}}),
    )
    .unwrap_err();
    assert!(ui_err.message().contains("file operation"), "unexpected automation refusal: {}", ui_err.message());

    // Switch session to ReadOnly while the async file pick is in flight -> completion must refuse.
    switch_session_scope(h.state_mut(), SessionScope::ReadOnly);
    h.state_mut().reusable_block_files.complete_open_for_test(Ok(Outcome::Loaded { text: "{}".into() })).unwrap();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None), "ReadOnly session must refuse opening InsertBlock after async pick");
    assert_eq!(h.state().message.as_deref(), Some("This project is read-only."));

    // Restore Edit scope on a fresh session, start a new async pick, then replace the session with
    // a DIFFERENT snapshot at the EXACT SAME revision to prove BlockSource::is_current catches
    // same-revision project replacement.
    let other_project = colliding_destination_snapshot("Different project same revision");
    let first_snapshot = colliding_destination_snapshot("First project");
    {
        let app = h.state_mut();
        app.session = Session::with_scope(SessionScope::Edit);
        app.session.open_snapshot(first_snapshot);
        app.views.bind_opened_project(&app.session);
    }
    h.run();
    let rev_before = h.state().session.revision();

    h.state_mut().begin_insert_block_active(&ctx, None);
    h.run();
    {
        let app = h.state_mut();
        app.session = Session::with_scope(SessionScope::Edit);
        app.session.open_snapshot(other_project);
        app.views.bind_opened_project(&app.session);
    }
    assert_eq!(h.state().session.revision(), rev_before, "replacement snapshot must share identical revision number");

    h.state_mut().reusable_block_files.complete_open_for_test(Ok(Outcome::Loaded { text: "{}".into() })).unwrap();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None), "same-revision project replacement must invalidate async InsertBlock open");
    assert!(
        h.state().message.as_deref().is_some_and(|m| m.contains("schematic changed")),
        "expected stale authority message, got {:?}",
        h.state().message
    );
}

/// Post-insert selection from a detached window selects into the originating detached view even
/// when `frame_inner` starts with the main view active, and closing the detached host dismisses
/// its `Dialog::InsertBlock` and cancels any in-flight block job.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn detached_insert_selection_targets_origin_and_close_dismisses_dialog() {
    use pcbcraft_engine::clipboard::blocks::CAPTURE;

    let mut source = harness_with_project("Detached source");
    let source_sheet = {
        let app = source.state_mut();
        let sheet = populate_five_part_block(&mut app.session);
        app.views.sync(&app.session);
        sheet
    };
    let first_sym = source.state().session.project().unwrap().for_sheet(source_sheet).unwrap().symbols()[0].id();
    let source_rev = source.state().session.revision();
    let capture = source
        .state_mut()
        .session
        .execute(
            CAPTURE,
            &json!({
                "sheet": source_sheet.id(),
                "name": "Single Part",
                "items": Selection::one_symbol(first_sym),
                "expected_revision": source_rev,
            }),
        )
        .unwrap();
    let block_text = capture["block"].as_str().unwrap().to_owned();

    // 1. Insert started from a detached window selects into that detached view even when the
    // main window is active before the detached editor polls the job.
    let mut dest = harness_with_project("Detached selection");
    let main_host = dest.state().views.main;
    let main_view = dest.state().views.active.id();
    let detached_host = dest.state_mut().views.open_window(main_view).unwrap();
    dest.state_mut().bind_editor_host(detached_host);
    dest.run();
    let detached_view = dest.state().views.active.id();
    assert_ne!(detached_view, main_view);

    let ctx = dest.ctx.clone();
    dest.state_mut().begin_insert_block_active(&ctx, None);
    dest.state_mut().reusable_block_files.complete_open_for_test(Ok(Outcome::Loaded { text: block_text.clone() })).unwrap();
    dest.step();
    wait_for_block_job(&mut dest);
    let target = dest.state().session.project().unwrap().sheet_target();
    let ok_handle = format!("insert_block:{}:{}:ok", detached_view.0, target.id());
    click_handle_step(&mut dest, &ok_handle);
    // Start the full frame with the main window's view bound.
    dest.state_mut().bind_editor_host(main_host);
    assert_eq!(dest.state().views.active.id(), main_view);
    wait_for_block_job(&mut dest);
    assert_eq!(dest.state().views.active.id(), main_view, "polling must restore the previously bound view");
    assert_eq!(
        dest.state().views.view(detached_view).unwrap().schematic.selection.symbols.len(),
        1,
        "inserted symbol must be selected in the originating detached view"
    );
    assert!(
        dest.state().views.view(main_view).unwrap().schematic.selection.is_empty(),
        "main view selection must remain untouched by detached-window insert"
    );

    // 2. Closing a detached host while `Dialog::InsertBlock` is open dismisses the dialog and
    // cancels any in-flight preview job.
    dest.state_mut().bind_editor_host(detached_host);
    dest.run();
    let ctx = dest.ctx.clone();
    dest.state_mut().begin_insert_block_active(&ctx, None);
    dest.state_mut().reusable_block_files.complete_open_for_test(Ok(Outcome::Loaded { text: block_text.clone() })).unwrap();
    dest.step();
    assert!(matches!(dest.state().dialog, Dialog::InsertBlock(_)));
    dest.state_mut().close_editor_host(detached_host, &ctx);
    assert!(matches!(dest.state().dialog, Dialog::None), "closing detached host must dismiss Dialog::InsertBlock");
    assert!(!dest.state().reusable_block_files.job_busy(), "closing detached host must cancel any in-flight block job");

    // 3. Closing a detached host after starting Insert Block… but before the async picker returns
    // discards the late result without opening a dialog, starting a job, mutating, or sticking busy.
    let detached_host_2 = dest.state_mut().views.open_window(main_view).unwrap();
    dest.state_mut().bind_editor_host(detached_host_2);
    dest.run();
    let rev_before = dest.state().session.revision();
    let symbols_before = dest.state().session.project().unwrap().symbols().len();
    let ctx = dest.ctx.clone();
    dest.state_mut().begin_insert_block_active(&ctx, None);
    assert!(dest.state().reusable_block_files.busy());
    assert!(matches!(dest.state().dialog, Dialog::None));
    dest.state_mut().close_editor_host(detached_host_2, &ctx);
    dest.state_mut().reusable_block_files.complete_open_for_test(Ok(Outcome::Loaded { text: block_text })).unwrap();
    dest.step();
    assert!(matches!(dest.state().dialog, Dialog::None), "late open after host close must not open Dialog::InsertBlock");
    assert!(!dest.state().reusable_block_files.job_busy(), "late open after host close must not start a preview job");
    assert!(!dest.state().reusable_block_files.busy(), "late open after host close must clear busy flag");
    assert_eq!(dest.state().session.revision(), rev_before, "late open after host close must not mutate session");
    assert_eq!(dest.state().session.project().unwrap().symbols().len(), symbols_before, "late open after host close must not insert symbols");
    assert!(dest.state().message.is_none(), "late open after host close must not leave an error message");
}

/// Clicking Place in `Dialog::InsertBlock` on a detached editor window for a sheet other than
/// the detached window's focused document must keep `views.host` on the detached host through
/// `project_dialogs`, arm the paste cursor on that target sheet, and preserve per-window panels
/// when `bind_editor_host(main)` restores the main window.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn detached_place_for_other_sheet_preserves_host_and_panels() {
    use pcbcraft_engine::{clipboard::blocks::CAPTURE, sheets::CREATE_SHEET};

    let mut source = harness_with_project("Detached place source");
    let source_sheet = {
        let app = source.state_mut();
        let sheet = populate_five_part_block(&mut app.session);
        app.views.sync(&app.session);
        sheet
    };
    let first_sym = source.state().session.project().unwrap().for_sheet(source_sheet).unwrap().symbols()[0].id();
    let source_rev = source.state().session.revision();
    let capture = source
        .state_mut()
        .session
        .execute(
            CAPTURE,
            &json!({
                "sheet": source_sheet.id(),
                "name": "Single Part",
                "items": Selection::one_symbol(first_sym),
                "expected_revision": source_rev,
            }),
        )
        .unwrap();
    let block_text = capture["block"].as_str().unwrap().to_owned();

    let mut dest = harness_with_project("Detached place dest");
    let create_rev = dest.state().session.revision();
    dest.state_mut().session.apply(CREATE_SHEET, &json!({"name": "Power", "expected_revision": create_rev})).unwrap();
    let root_sheet = dest.state().session.project().unwrap().sheet_target();
    let other_sheet = dest.state().session.project().unwrap().sheets().find(|row| row.target != root_sheet).expect("second sheet exists").target;
    {
        let app = dest.state_mut();
        app.views.sync(&app.session);
    }
    dest.run();

    let main_host = dest.state().views.main;
    let main_view = dest.state().views.active.id();
    let detached_host = dest.state_mut().views.open_window(main_view).unwrap();

    // Give main and detached hosts distinct panel state so any missed swap_editor_panels is caught.
    dest.state_mut().properties_open = true;
    dest.state_mut().ribbon_tab = 0;
    dest.state_mut().bind_editor_host(detached_host);
    dest.state_mut().properties_open = false;
    dest.state_mut().ribbon_tab = 2;
    dest.run();

    let detached_view = dest.state().views.active.id();
    assert_eq!(dest.state().views.host, detached_host);
    assert_eq!(dest.state().views.active.snapshot(&dest.state().session).unwrap().sheet_target(), root_sheet);

    let ctx = dest.ctx.clone();
    dest.state_mut().begin_insert_block_for_sheet(&ctx, detached_view, other_sheet, None);
    dest.state_mut().reusable_block_files.complete_open_for_test(Ok(Outcome::Loaded { text: block_text })).unwrap();
    dest.step();
    wait_for_block_job(&mut dest);
    assert!(matches!(dest.state().dialog, Dialog::InsertBlock(_)));

    let place_handle = format!("insert_block:{}:{}:place", detached_view.0, other_sheet.id());
    click_handle_step(&mut dest, &place_handle);

    assert_eq!(dest.state().views.host, detached_host, "project_dialogs must keep views.host on the detached host");
    assert!(matches!(dest.state().dialog, Dialog::None), "Place must dismiss Dialog::InsertBlock");
    assert_eq!(
        dest.state().views.active.snapshot(&dest.state().session).unwrap().sheet_target(),
        other_sheet,
        "detached host must now focus the target sheet"
    );
    assert!(dest.state().views.active.schematic.clipboard.block.is_some(), "paste cursor must be armed on the target sheet in the detached host");
    assert!(!dest.state().properties_open, "detached host panels must stay bound after Place");
    assert_eq!(dest.state().ribbon_tab, 2, "detached host ribbon tab must stay bound after Place");

    // Restore main host just as `detached_editor` does after `editor_host_frame` returns.
    dest.state_mut().bind_editor_host(main_host);
    assert_eq!(dest.state().views.host, main_host);
    assert!(dest.state().properties_open, "main host properties_open must be preserved after detached Place");
    assert_eq!(dest.state().ribbon_tab, 0, "main host ribbon_tab must be preserved after detached Place");

    // Switching back to the detached host must recover its own panels intact.
    dest.state_mut().bind_editor_host(detached_host);
    assert!(!dest.state().properties_open, "detached host properties_open must survive round-trip");
    assert_eq!(dest.state().ribbon_tab, 2, "detached host ribbon_tab must survive round-trip");
}
