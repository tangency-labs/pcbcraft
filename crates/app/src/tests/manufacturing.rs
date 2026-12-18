use super::{
    assembly_export::{command, live_click},
    board_views::board_harness,
    *,
};

/// Open a real export beside its project, verify painted overlays and keep the project editable
/// from its own pane. A rejected replacement must leave the first package visible.
#[test]
fn manufacturing_reviews_export_beside_pcb_and_preserves_project() {
    let mut h = board_harness();
    let ctx = h.ctx.clone();
    let revision = h.state().session.revision();
    h.state_mut()
        .session
        .apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":revision}))
        .unwrap();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    let outline = h
        .state()
        .session
        .project()
        .and_then(|p| p.board_view(p.board_target()?))
        .unwrap()
        .layers()
        .iter()
        .find(|layer| layer.name == "Board Outline")
        .unwrap()
        .id;
    let at = |x_nm, y_nm| json!({"x_nm": x_nm, "y_nm": y_nm});
    let revision = h.state().session.revision();
    h.state_mut().session.apply(pcbcraft_engine::ADD_DRAWING, &json!({
        "layer": outline, "points": [at(-4_000_000, -3_000_000), at(4_000_000, -3_000_000), at(4_000_000, 3_000_000), at(-4_000_000, 3_000_000)],
        "closed": true, "expected_revision": revision,
    })).unwrap();
    let revision = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            pcbcraft_engine::ADD_VIA,
            &json!({"at":at(2_500_000,1_000_000),"via_diameter_nm":700_000,"via_drill_nm":356_000,"expected_revision":revision}),
        )
        .unwrap();
    h.run();
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    let board = h.state().views.active.id();
    click_tab(&mut h, "Manufacture");
    click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    assert!(h.state().fabrication_exports.captured.is_none());
    click(&mut h, "Generate ZIP");
    let archive = &h.state().fabrication_exports.captured.as_ref().unwrap().1;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("build.zip");
    std::fs::write(&path, archive.bytes()).unwrap();
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(path.clone()))).unwrap();
    h.run();
    assert_eq!(crate::window_commands::inspect_editor(h.state())["last_fabrication_export"], json!(path));

    click(&mut h, "Choose workspace");
    click(&mut h, "Open Manufacturing beside current view");
    let view = h.state().views.active.id();
    assert_ne!(view, board);
    assert!(h.state().views.active.input(&h.state().session).is_none());
    click(&mut h, "Open the last saved fabrication ZIP");
    let inspect = |app: &PcbApp| {
        app.views.view(view).unwrap().manufacturing.as_ref().unwrap().inspect(&app.manufacturing_files, &app.manufacturing_checks, view)
    };
    for _ in 0..120 {
        h.run();
        if !inspect(h.state())["package"].is_null() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let state = inspect(h.state());
    assert_eq!(state["package"]["filename"], "build.zip", "{state:#}");
    assert_eq!(state["package"]["selected_outputs"], true);
    assert!(
        state["package"]["layers"].as_array().unwrap().iter().any(|layer| {
            layer["role"] == "plated_drill"
                && layer["drill_tools"].as_array().unwrap().iter().any(|tool| tool["diameter_nm"] == 356_000 && tool["hits"] == 1)
        }),
        "{state:#}",
    );
    let layer = state["package"]["layers"].as_array().unwrap().iter().find(|layer| layer["role"] == "top_copper").unwrap();
    assert!(h.query_by_label("Top copper").is_some());
    // The review draws with the PCB canvas scheme in use.
    h.state_mut().run_window_command(&ctx, "app.set_preferences", &json!({"canvas_scheme": "light"})).unwrap();
    h.run();
    assert_ne!(pcbcraft_chrome::canvas_scheme::active().copper_front, pcbcraft_chrome::canvas_scheme::classic().copper_front);
    let has_copper = |h: &egui_kittest::Harness<'_, PcbApp>| {
        let color = pcbcraft_chrome::canvas_scheme::active().copper_front;
        let canvas = h.get_by_label("Fabrication canvas").rect();
        h.output().shapes.iter().any(|shape| {
            shape.clip_rect.intersect(canvas).width() > canvas.width() / 2.0
                && match &shape.shape {
                    egui::Shape::Circle(circle) => circle.fill == color,
                    egui::Shape::Rect(rect) => rect.fill == color,
                    _ => false,
                }
        })
    };
    assert!(has_copper(&h));
    // Its navigation bar steps and fits this canvas only; the artwork has no selection to frame.
    let zoom = |h: &egui_kittest::Harness<'_, PcbApp>| h.state().views.view(view).unwrap().manufacturing.as_ref().unwrap().zoom();
    let fitted = zoom(&h);
    let board_zoom = h.state().views.view(board).unwrap().camera.zoom();
    h.get_by_label_contains("Zoom in (Fabrication canvas").click();
    h.run();
    assert!((zoom(&h) - fitted * 1.25).abs() < 1e-4 * fitted, "{fitted} -> {}", zoom(&h));
    h.get_by_label_contains("Fit (Fabrication canvas").click();
    h.run();
    assert!((zoom(&h) - fitted).abs() < 1e-4 * fitted, "{fitted} -> {}", zoom(&h));
    assert!(h.query_by_label_contains("Zoom to selection (Fabrication canvas").is_none());
    assert_eq!(h.state().views.view(board).unwrap().camera.zoom(), board_zoom);
    // The Assistant drawer floats over this right-hand pane; in a window wide enough to leave
    // room beside it, the bar moves clear of it.
    h.set_size(egui::vec2(2400.0, 900.0));
    h.run();
    click(&mut h, "Assistant");
    h.run();
    let drawer = h.ctx.memory(|memory| memory.area_rect(egui::Id::unique("assistant_drawer"))).expect("the Assistant drawer is open");
    for label in ["Zoom out (Fabrication canvas", "Fit (Fabrication canvas"] {
        let button = h.get_by_label_contains(label).rect();
        assert!(!drawer.intersects(button), "{label} under the Assistant: {button:?} {drawer:?}");
    }
    h.state_mut()
        .run_window_command(&ctx, "app.set_fabrication_layer", &json!({"view":view.0,"filename":layer["filename"],"visible":false}))
        .unwrap();
    h.run();
    assert!(!has_copper(&h));
    let state = inspect(h.state());
    assert!(state["package"]["layers"].as_array().unwrap().iter().any(|layer| layer["role"] == "top_copper" && layer["visible"] == false));

    let invalid = dir.path().join("invalid.zip");
    std::fs::write(&invalid, b"invalid").unwrap();
    h.state_mut().run_window_command(&ctx, "app.open_fabrication_package", &json!({"view":view.0,"path":invalid})).unwrap();
    for _ in 0..120 {
        h.run();
        if !inspect(h.state())["error"].is_null() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let state = inspect(h.state());
    assert_eq!(state["package"]["filename"], "build.zip");
    assert!(state["error"].as_str().unwrap().contains("Invalid fabrication ZIP"));
    assert_eq!(h.state().session.revision(), revision);
    assert!(Arc::ptr_eq(&h.state().session.snapshot().unwrap(), &before));
    assert!(h.state().views.view(board).unwrap().input(&h.state().session).is_some());
}

/// Layout captures a draft without publishing. Manufacturing can save that board's recipe and
/// reopen it, then export a deliberately partial package without a second document edit.
#[test]
fn output_setup_is_shared_and_generates_only_the_saved_selection() {
    let mut h = board_harness();
    let revision = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            pcbcraft_engine::INITIALIZE_BOARD_SETUP,
            &json!({
                "copper_layers":2, "resolve_existing_footprints":true, "expected_revision":revision
            }),
        )
        .unwrap();
    let revision = h.state().session.revision();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    click_ribbon(&mut h, "Configure fabrication outputs", "Board", "Output Setup");
    assert!(matches!(h.state().dialog, Dialog::OutputSetup(_)));
    click(&mut h, "Cancel");
    assert_eq!(h.state().session.revision(), revision);
    assert!(h.state().fabrication_exports.captured.is_none());

    click(&mut h, "Choose workspace");
    click(&mut h, "Open Manufacturing beside current view");
    click_ribbon(&mut h, "Configure fabrication outputs", "Package", "Output Setup");
    // Skip the only output requiring a closed board outline on this fixture.
    click(&mut h, "Clear layers");
    assert!(!h.get_by_label("Generate ZIP").accesskit_node().is_disabled(), "drill-only is a valid selection");
    click(&mut h, "Select all");
    click(&mut h, "Board Outline");
    click(&mut h, "Excellon drill files");
    let output_name = h.get_by_role_and_label(egui::Role::TextInput, "Output name");
    output_name.click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run();
    h.get_by_role_and_label(egui::Role::TextInput, "Output name").type_text("Proto Rev 2-fabrication.ZIP");
    h.run();
    assert!(h.query_by_label("proto-rev-2-fabrication.zip").is_some());
    click(&mut h, "Save recipe");
    let saved = h.state().session.project().unwrap().output_recipes();
    assert_eq!(saved.len(), 1);
    assert!(!saved[0].content.drill);
    assert_eq!(saved[0].content.file_stem, "proto-rev-2");
    assert!(h.state().fabrication_exports.captured.is_none());
    let saved_revision = h.state().session.revision();
    click(&mut h, "Cancel");
    click_ribbon(&mut h, "Configure fabrication outputs", "Package", "Output Setup");
    h.get_by_role_and_label(egui::Role::ComboBox, "Recipe").click();
    h.run();
    click(&mut h, "Fabrication");
    click(&mut h, "Generate ZIP");
    let (name, archive) = h.state().fabrication_exports.captured.as_ref().unwrap();
    assert_eq!(name, "proto-rev-2-fabrication.zip");
    let package = pcbcraft_engine::board::fabrication::review::Package::read(archive.bytes()).unwrap();
    assert!(package.selected_outputs);
    assert_eq!(package.layers.len(), 8);
    assert!(package.findings.is_empty());
    assert_eq!(h.state().session.revision(), saved_revision);
    assert!(matches!(h.state().dialog, Dialog::None));
}

/// Two resistors joined by one net on terminal 1, with an accepted netlist, a two-layer setup and
/// a closed outline, under live control. Returns the board's front copper layer and the pad
/// centres of the net's unrouted connection.
fn connectivity_harness<'a>() -> (Harness<'a, PcbApp>, Value, [pcbcraft_engine::schematic::Point; 2]) {
    use pcbcraft_engine::board::setup::{LayerPurpose, Side};
    let mut h = harness();
    h.set_size(egui::vec2(1550., 1000.));
    h.state_mut().browser.open = false;
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let edit = |h: &mut Harness<'_, PcbApp>, id: &str, mut params: Value| {
        params["expected_revision"] = json!(h.state().session.revision());
        h.state_mut().run(id, &params);
        assert!(h.state().message.is_none(), "{id}: {:?}", h.state().message);
    };
    let mut symbols = Vec::new();
    for x in [0, 10_000_000] {
        edit(&mut h, pcbcraft_engine::PLACE_SYMBOL, json!({"definition":"resistor","x_nm":x,"y_nm":0}));
        let symbol = h.state().session.project().unwrap().symbols().last().unwrap().id();
        edit(
            &mut h,
            pcbcraft_engine::PLACE_FOOTPRINT,
            json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"2","2":"1"},"x_nm":x,"y_nm":0}),
        );
        symbols.push(symbol);
    }
    edit(&mut h, pcbcraft_engine::CONNECT_PINS, json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[1],"terminal":"1"}}));
    edit(&mut h, pcbcraft_engine::board::update::INITIALIZE_BASELINE, json!({}));
    edit(&mut h, pcbcraft_engine::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    let (outline, front, ends) = {
        let project = h.state().session.project().unwrap();
        let board = project.board_view(project.board_target().unwrap()).unwrap();
        let outline = board.layers().iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let front = board.layers().iter().find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(Side::Front)).unwrap().id;
        let wire = board.ratsnest().unwrap().lines[0].clone();
        (json!(outline), json!(front), [wire.from.position, wire.to.position])
    };
    let at = |x_nm: i64, y_nm: i64| json!({"x_nm": x_nm, "y_nm": y_nm});
    edit(
        &mut h,
        pcbcraft_engine::ADD_DRAWING,
        json!({"layer": outline, "points": [at(-4_000_000, -3_000_000), at(14_000_000, -3_000_000), at(14_000_000, 3_000_000), at(-4_000_000, 3_000_000)], "closed": true}),
    );
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    (h, front, ends)
}

/// Write the board's fabrication files, as the export command returns them, to a ZIP at `path`
/// and return its bytes.
fn export_package(h: &mut Harness<'_, PcbApp>, path: &std::path::Path) -> Vec<u8> {
    let result = h.state_mut().session.execute(pcbcraft_engine::EXPORT_FABRICATION, &json!({})).unwrap();
    let files: Vec<pcbcraft_engine::board::fabrication::Output> = serde_json::from_value(result["fabrication"]["files"].clone()).unwrap();
    let bytes = pcbcraft_engine::board::fabrication::Archive::new(&files).unwrap().bytes().to_vec();
    std::fs::write(path, &bytes).unwrap();
    bytes
}

/// The Manufacturing pane `view`'s state as `inspect_editor` reports it.
fn inspect_pane(app: &PcbApp, view: ViewId) -> Value {
    app.views.view(view).unwrap().manufacturing.as_ref().unwrap().inspect(&app.manufacturing_files, &app.manufacturing_checks, view)
}

/// Run frames until `done` holds for pane `view`, or about five seconds pass, and return its
/// last state.
fn wait_for_pane(h: &mut Harness<'_, PcbApp>, view: ViewId, done: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..500 {
        h.run();
        let state = inspect_pane(h.state(), view);
        if done(&state) {
            return state;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    inspect_pane(h.state(), view)
}

/// Open `path` in Manufacturing pane `view` and wait until it shows.
fn open_package(h: &mut Harness<'_, PcbApp>, view: ViewId, path: &std::path::Path) {
    let ctx = h.ctx.clone();
    h.state_mut().run_window_command(&ctx, "app.open_fabrication_package", &json!({"view":view.0,"path":path})).unwrap();
    let name = path.file_name().unwrap().to_str().unwrap();
    let state = wait_for_pane(h, view, |state| state["reading"] == false && state["package"]["filename"] == name);
    assert_eq!(state["package"]["filename"], name, "{state:#}");
}

/// Open `path` in Manufacturing pane `view`, press Check connectivity by its live handle, wait
/// for the worker and return the pane's connectivity state. The report must equal the one
/// `pcb.check_fabrication_connectivity` gives for the same bytes.
fn check_package(h: &mut Harness<'_, PcbApp>, view: ViewId, path: &std::path::Path, bytes: &[u8]) -> Value {
    use base64::Engine as _;
    open_package(h, view, path);
    assert!(inspect_pane(h.state(), view)["connectivity"].is_null(), "a new package clears the last check");
    live_click(h, "toolbar:Package:Check connectivity");
    let state = wait_for_pane(h, view, |state| state["checking"] == false && !state["connectivity"].is_null());
    assert_eq!(state["checking"], false, "{state:#}");
    let checked = state["connectivity"].clone();
    let package = base64::engine::general_purpose::STANDARD.encode(bytes);
    let command =
        h.state_mut().session.execute(pcbcraft_engine::board::fabrication::review::connectivity::CHECK_CONNECTIVITY, &json!({"package":package}));
    assert_eq!(checked["report"], command.unwrap()["connectivity"], "the pane and the command share one checker");
    checked
}

/// Check connectivity, pressed through its live handle, checks the open package against the
/// schematic nets: an export made before routing is an open on the two-pad net, whose row is a
/// named target that focuses the pad; after routing, the old result is marked out of date and
/// the new export matches. Checking edits nothing.
#[test]
fn manufacturing_checks_package_connectivity_through_named_input() {
    let (mut h, front, [from, to]) = connectivity_harness();
    let dir = tempfile::tempdir().unwrap();
    let unrouted = dir.path().join("unrouted.zip");
    let bytes = export_package(&mut h, &unrouted);
    click(&mut h, "Choose workspace");
    click(&mut h, "Open Manufacturing beside current view");
    let view = h.state().views.active.id();
    let revision = h.state().session.revision();

    let checked = check_package(&mut h, view, &unrouted, &bytes);
    assert_eq!(checked["revision"], revision);
    assert_eq!(checked["report"]["verdict"], "mismatch", "{checked:#}");
    assert_eq!(checked["report"]["opens"].as_array().unwrap().len(), 1, "{checked:#}");
    assert!(checked["report"]["shorts"].as_array().unwrap().is_empty(), "{checked:#}");
    assert_eq!(h.state().session.revision(), revision, "checking edits nothing");
    let scope = format!("manufacturing:{}:connectivity", view.0);
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":scope})).unwrap();
    let names: Vec<_> = handles["handles"].as_array().unwrap().iter().map(|item| (item["name"].clone(), item["enabled"].clone())).collect();
    assert!(names.contains(&(json!(scope), json!(true))), "{handles}");
    assert!(names.contains(&(json!(format!("{scope}:open:0")), json!(true))), "{handles}");
    assert!(h.query_by_label_contains("Mismatch · 1 open").is_some());
    live_click(&mut h, &format!("{scope}:open:0"));
    assert_eq!(h.state().session.revision(), revision);

    let target = h.state().session.project().unwrap().board_target().unwrap();
    // Detour above the parts: a straight track between the pads would cross a terminal 2 pad.
    let above = |point: pcbcraft_engine::schematic::Point| json!({"x_nm": point.x_nm, "y_nm": point.y_nm + 2_000_000});
    let points = json!([from, above(from), above(to), to]);
    let params = json!({"board":target.board,"layer":front,"width_nm":250_000,"points":points,"expected_revision":revision});
    h.state_mut().session.apply(pcbcraft_engine::ADD_TRACKS, &params).unwrap();
    h.run();
    assert!(h.query_by_label("The design changed after this check.").is_some());

    let routed = dir.path().join("routed.zip");
    let bytes = export_package(&mut h, &routed);
    let checked = check_package(&mut h, view, &routed, &bytes);
    assert_eq!(checked["report"]["verdict"], "match", "{checked:#}");
    assert!(h.query_by_label_contains("Match · 1 nets").is_some());
}

/// A check belongs to the package it started on. When another package opens while the check is
/// still running, its late report is dropped; when the check finished first, opening the other
/// package clears its report. A held worker fixes each order. Either way the pane can check again.
#[test]
fn a_connectivity_report_never_outlives_its_package() {
    let (mut h, _, _) = connectivity_harness();
    let dir = tempfile::tempdir().unwrap();
    let [first, second] = ["first.zip", "second.zip"].map(|name| dir.path().join(name));
    export_package(&mut h, &first);
    let bytes = export_package(&mut h, &second);
    click(&mut h, "Choose workspace");
    click(&mut h, "Open Manufacturing beside current view");
    let view = h.state().views.active.id();
    open_package(&mut h, view, &first);

    // The check is still running when the second package is installed, and reports afterwards.
    let release = h.state_mut().manufacturing_checks.hold_next();
    live_click(&mut h, "toolbar:Package:Check connectivity");
    assert_eq!(inspect_pane(h.state(), view)["checking"], true);
    open_package(&mut h, view, &second);
    let state = inspect_pane(h.state(), view);
    assert_eq!(state["checking"], true, "the first package's check is still held: {state:#}");
    assert!(state["connectivity"].is_null(), "{state:#}");
    drop(release);
    let state = wait_for_pane(&mut h, view, |state| state["checking"] == false);
    assert_eq!(state["checking"], false, "{state:#}");
    assert!(state["connectivity"].is_null(), "a late report from the first package is dropped: {state:#}");
    assert!(state["error"].is_null(), "{state:#}");

    // The check reports before the first package returns.
    let checked = check_package(&mut h, view, &second, &bytes);
    assert_eq!(checked["report"]["verdict"], "mismatch", "{checked:#}");
    open_package(&mut h, view, &first);
    let state = inspect_pane(h.state(), view);
    assert_eq!(state["checking"], false, "{state:#}");
    assert!(state["connectivity"].is_null(), "opening a package clears the finished report: {state:#}");
}

/// Manufacturing shows its notices and errors in the same bottom status bar as Schematic and
/// PCB Layout, not in a label under the ribbon.
#[test]
fn manufacturing_messages_are_in_the_bottom_status_bar() {
    let mut h = harness();
    h.set_size(egui::vec2(1400.0, 900.0));
    resistor_at_origin(&mut h);
    let ctx = h.ctx.clone();
    h.state_mut().place_manufacturing(&ctx, pcbcraft_chrome::workspace::Placement::Here).unwrap();
    h.state_mut().file_notice = Some("Undo through MCP".into());
    h.run();
    let notice = h.get_by_label("Undo through MCP").rect();
    assert!(notice.top() > 900. - 48., "notice drawn at {notice:?}, not in the bottom status bar");
    h.state_mut().message = Some("Manufacturing test error".into());
    h.run();
    let error = h.get_by_label("Manufacturing test error").rect();
    assert!(error.top() > 900. - 48., "error drawn at {error:?}, not in the bottom status bar");
    assert!(h.query_by_label("Undo through MCP").is_none(), "the error replaces the notice");
}

/// A project name as long as the status bar must not push the message out of view.
#[test]
fn a_long_project_name_does_not_hide_the_manufacturing_message() {
    let mut h = harness();
    h.set_size(egui::vec2(760.0, 560.0));
    resistor_at_origin(&mut h);
    h.state_mut().run("project.rename", &json!({"name":"A deliberately long project name that fills the status bar ".repeat(3).trim()}));
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    let ctx = h.ctx.clone();
    h.state_mut().place_manufacturing(&ctx, pcbcraft_chrome::workspace::Placement::Here).unwrap();
    h.state_mut().message = Some("Manufacturing test error".into());
    h.run();
    let error = h.get_by_label("Manufacturing test error").rect();
    assert!(error.width() > 100. && error.right() <= 760., "the error stays visible in the bar: {error:?}");
    let name = h.state().session.project().map(|project| project.name.clone()).unwrap();
    let before = h.query_all_by_label(&name).count();
    let in_bar = h.query_all_by_label(&name).find(|node| node.rect().top() > 560. - 48.).expect("the name is in the status bar");
    in_bar.hover();
    h.run();
    h.run();
    assert_eq!(h.query_all_by_label(&name).count(), before + 1, "the truncated name shows in full on hover");
}

/// A truncated status message shows its full text on hover even inside a disabled frame.
#[test]
fn a_disabled_status_message_still_shows_its_full_text_on_hover() {
    const TEXT: &str = "A long notice that does not fit in the narrow status bar of a busy window";
    let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(120.0, 40.0)).build_ui(|ui| {
        ui.add_enabled_ui(false, |ui| pcbcraft_chrome::shell::status_message(ui, None, Some(TEXT)));
    });
    h.run();
    h.get_by_label(TEXT).hover();
    h.run();
    h.run();
    assert_eq!(h.query_all_by_label(TEXT).count(), 2, "label plus its hover text");
}

/// A two-layer board with the harness part placed, an added "Assembly notes" User layer with
/// one note line on it and, when `outline` is set, a closed Board Outline. Returns the notes layer.
pub(super) fn assembly_drawing_board(h: &mut Harness<'_, PcbApp>, outline: bool) -> uuid::Uuid {
    let at = |x_nm: i64, y_nm: i64| json!({"x_nm": x_nm, "y_nm": y_nm});
    let session = &mut h.state_mut().session;
    let revision = session.revision();
    session
        .apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":revision}))
        .unwrap();
    let view = |session: &pcbcraft_engine::Session| {
        let project = session.project().unwrap();
        project.board_view(project.board_target().unwrap()).unwrap().layers()
    };
    let setup = {
        let project = session.project().unwrap();
        let board = project.board_view(project.board_target().unwrap()).unwrap();
        board.setup().unwrap().with_added_technical_layer("Assembly notes".into(), pcbcraft_engine::board::setup::LayerPurpose::User, None).unwrap()
    };
    let revision = session.revision();
    session.apply(pcbcraft_engine::SET_BOARD_SETUP, &json!({"setup":setup,"resolve_existing_footprints":true,"expected_revision":revision})).unwrap();
    let layers = view(session);
    let notes = layers.iter().find(|layer| layer.name == "Assembly notes").unwrap().id;
    let revision = session.revision();
    session
        .apply(
            pcbcraft_engine::ADD_DRAWING,
            &json!({"layer":notes,"points":[at(-3_000_000,2_000_000),at(3_000_000,2_000_000)],"closed":false,"stroke_nm":150_000,"expected_revision":revision}),
        )
        .unwrap();
    if outline {
        let outline = layers.iter().find(|layer| layer.name == "Board Outline").unwrap().id;
        let revision = session.revision();
        session.apply(pcbcraft_engine::ADD_DRAWING, &json!({
            "layer": outline, "points": [at(-4_000_000, -3_000_000), at(4_000_000, -3_000_000), at(4_000_000, 3_000_000), at(-4_000_000, 3_000_000)],
            "closed": true, "expected_revision": revision,
        })).unwrap();
    }
    h.run();
    notes
}

/// Output Setup offers the assembly drawing beside Gerber and drill. It gives the same PDF as
/// the `pcb.export_assembly_drawing` command MCP uses, with the chosen notes layer, and hands
/// the PDF to the export slot without editing the project.
#[test]
fn output_setup_generates_the_assembly_drawing_with_the_chosen_notes_layer() {
    use base64::Engine as _;
    let mut h = board_harness();
    let notes = assembly_drawing_board(&mut h, true);
    let drawing = pcbcraft_engine::board::assembly::drawing::EXPORT_ASSEMBLY_DRAWING;
    let pdf = |reply: Value| base64::engine::general_purpose::STANDARD.decode(reply["file"]["contents"].as_str().unwrap()).unwrap();
    let with_notes = pdf(h.state_mut().session.execute(drawing, &json!({"notes_layer":notes})).unwrap());
    let without_notes = pdf(h.state_mut().session.execute(drawing, &json!({})).unwrap());
    assert_ne!(with_notes, without_notes, "the fixture's note line changes the PDF");
    let before = pcbcraft_engine::persistence::encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    click_tab(&mut h, "Manufacture");
    click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    assert!(h.query_by_label("Assembly drawing").is_some(), "the output is listed next to Gerber and drill");
    h.get_by_role_and_label(egui::Role::ComboBox, "Notes layer").click();
    h.run();
    h.get_all_by_label("Assembly notes").last().unwrap().click();
    h.run();
    click(&mut h, "Generate assembly drawing");
    assert_eq!(h.state().message, None);
    let (name, bytes) = h.state().fabrication_exports.captured_file.clone().expect("the PDF was handed to the save worker");
    assert!(name.ends_with("-Assembly_Drawing.pdf"), "{name}");
    assert!(bytes.starts_with(b"%PDF"));
    assert_eq!(bytes, with_notes, "the chosen notes layer reaches the command");
    assert!(matches!(h.state().dialog, Dialog::None), "a started save closes Output Setup like Generate ZIP");
    assert_eq!(pcbcraft_engine::persistence::encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before, "generating edits nothing");
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(name.into()))).unwrap();
    h.run();
    assert!(h.query_by_label("Saved assembly drawing").is_some(), "the status bar names the saved PDF");
}

/// A board the engine refuses to draw keeps Output Setup open, saves nothing and shows the
/// engine's reason in the bottom status bar of the Manufacturing workspace.
#[test]
fn an_assembly_drawing_refusal_shows_the_engine_reason_in_the_status_bar() {
    let mut h = board_harness();
    assembly_drawing_board(&mut h, false);
    click(&mut h, "Choose workspace");
    click(&mut h, "Open Manufacturing beside current view");
    click_ribbon(&mut h, "Configure fabrication outputs", "Package", "Output Setup");
    click(&mut h, "Generate assembly drawing");
    assert!(h.state().fabrication_exports.captured_file.is_none());
    assert!(matches!(h.state().dialog, Dialog::OutputSetup(_)));
    let reason = "Draw a closed Board Outline before generating an assembly drawing.";
    let shown = h.get_by_label_contains(reason).rect();
    assert!(shown.top() > 900. - 48., "reason drawn at {shown:?}, not in the bottom status bar");
}

/// Output Setup publishes a saved, unmodified recipe as an atomic fabrication package folder on
/// Linux: Create succeeds on a fresh destination, a second publish to the same destination shows
/// the error and offers Replace, Replace atomically updates the package, and warning/error
/// outcomes surface in the same status bar as ZIP exports.
#[cfg(target_os = "linux")]
#[test]
fn output_setup_publishes_and_replaces_fabrication_package_folder() {
    use std::os::unix::fs::PermissionsExt;

    let mut h = board_harness();
    let parent = tempfile::Builder::new().permissions(std::fs::Permissions::from_mode(0o700)).tempdir().unwrap();
    std::fs::set_permissions(parent.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let root = parent.path().join("working-project");
    let app = h.state_mut();
    app.files.save_to(&app.session, SaveFormat::Folder, root.clone(), &egui::Context::default()).unwrap();
    for _ in 0..200 {
        h.run();
        if !h.state().files.busy() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(h.state().files.archive_source(&h.state().session), Some(root.as_path()));
    let revision = h.state().session.revision();
    h.state_mut()
        .session
        .apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":revision}))
        .unwrap();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    let outline = h
        .state()
        .session
        .project()
        .and_then(|p| p.board_view(p.board_target()?))
        .unwrap()
        .layers()
        .iter()
        .find(|layer| layer.name == "Board Outline")
        .unwrap()
        .id;
    let at = |x_nm, y_nm| json!({"x_nm": x_nm, "y_nm": y_nm});
    let revision = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            pcbcraft_engine::ADD_DRAWING,
            &json!({
                "layer": outline,
                "points": [at(-4_000_000, -3_000_000), at(4_000_000, -3_000_000), at(4_000_000, 3_000_000), at(-4_000_000, 3_000_000)],
                "closed": true,
                "expected_revision": revision,
            }),
        )
        .unwrap();
    let revision = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            pcbcraft_engine::ADD_VIA,
            &json!({"at": at(2_500_000, 1_000_000), "via_diameter_nm": 700_000, "via_drill_nm": 356_000, "expected_revision": revision}),
        )
        .unwrap();
    h.run();

    click_tab(&mut h, "Manufacture");
    click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    assert!(h.get_by_label("Publish as folder…").accesskit_node().is_disabled(), "unsaved draft cannot publish as folder");
    h.get_by_label("Publish as folder…").hover();
    h.run();
    h.run();
    assert!(h.query_by_label("Save the recipe first.").is_some(), "unsaved draft explains why folder publish is disabled");

    click(&mut h, "Save recipe");
    assert!(!h.get_by_label("Publish as folder…").accesskit_node().is_disabled(), "saved unmodified recipe enables folder publish");

    // Modifying a field disables folder publish until saved again.
    click(&mut h, "Excellon drill files");
    assert!(h.get_by_label("Publish as folder…").accesskit_node().is_disabled(), "modified recipe disables folder publish");
    h.get_by_label("Publish as folder…").hover();
    h.run();
    h.run();
    assert!(h.query_by_label("Save the recipe first.").is_some());
    click(&mut h, "Excellon drill files");
    assert!(!h.get_by_label("Publish as folder…").accesskit_node().is_disabled(), "reverting the edit re-enables folder publish");

    let first_revision = h.state().session.revision();
    let stem = h.state().session.project().unwrap().output_recipes()[0].content.file_stem.clone();
    // The default stem is the project folder name. Publishing directly under its parent
    // would target the project itself, so choose a separate sibling export directory.
    let exports = parent.path().join("exports");
    std::fs::create_dir(&exports).unwrap();
    std::fs::set_permissions(&exports, std::fs::Permissions::from_mode(0o700)).unwrap();
    let destination = exports.join(&stem);

    let wait_idle = |h: &mut Harness<'_, PcbApp>| {
        for _ in 0..200 {
            h.run();
            if !h.state().fabrication_exports.busy() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!h.state().fabrication_exports.busy(), "export worker did not finish in time");
    };

    // A managed subtree is not an export location, even when the picker returns it directly.
    let before = pcbcraft_storage::load(&root).unwrap();
    let sheets = root.join("sheets");
    assert!(sheets.is_dir());
    h.state_mut().fabrication_exports.next_package_parent = Some(Some(sheets.clone()));
    click(&mut h, "Publish as folder…");
    wait_idle(&mut h);
    assert!(h.state().message.as_deref().unwrap().contains("outside the open project"));
    assert!(!sheets.join(&stem).exists());
    assert_eq!(pcbcraft_storage::load(&root).unwrap(), before);
    click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    h.get_by_role_and_label(egui::Role::ComboBox, "Recipe").click();
    h.run();
    click(&mut h, "Fabrication");

    // First publish uses PackageMode::Create into <chosen>/<file_stem>.
    h.state_mut().fabrication_exports.next_package_parent = Some(Some(exports.clone()));
    click(&mut h, "Publish as folder…");
    assert!(matches!(h.state().dialog, Dialog::None), "starting folder publish closes Output Setup");
    wait_idle(&mut h);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().file_notice.as_deref(), Some("Saved fabrication package folder"));
    let first_manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(destination.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(first_manifest["revision"], json!(first_revision));

    // Edit the board so the second publish has a new revision.
    let revision = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            pcbcraft_engine::ADD_VIA,
            &json!({"at": at(-2_000_000, -1_000_000), "via_diameter_nm": 700_000, "via_drill_nm": 356_000, "expected_revision": revision}),
        )
        .unwrap();
    let second_revision = h.state().session.revision();
    assert_ne!(second_revision, first_revision);
    h.run();

    // Second publish to the same destination refuses Create, shows the error, and offers Replace.
    click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    h.get_by_role_and_label(egui::Role::ComboBox, "Recipe").click();
    h.run();
    click(&mut h, "Fabrication");
    assert!(!h.get_by_label("Publish as folder…").accesskit_node().is_disabled());
    h.state_mut().fabrication_exports.next_package_parent = Some(Some(exports));
    click(&mut h, "Publish as folder…");
    wait_idle(&mut h);
    assert!(matches!(h.state().dialog, Dialog::ReplacePackage(_)), "existing package opens the Replace prompt");
    assert!(
        h.state().message.as_deref().is_some_and(|error| error.contains("Atomic directory rename (Create) failed")),
        "unexpected error: {:?}",
        h.state().message
    );
    assert!(
        h.query_all_by_label_contains("Atomic directory rename (Create) failed").any(|node| !node.accesskit_node().is_disabled()),
        "Replace dialog shows the Create error"
    );
    let still_first: serde_json::Value = serde_json::from_slice(&std::fs::read(destination.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(still_first["revision"], json!(first_revision), "Create refusal leaves the prior package intact");

    // Clicking Replace runs PackageMode::Replace and atomically swaps in the second revision.
    click(&mut h, "Replace");
    assert!(matches!(h.state().dialog, Dialog::None));
    wait_idle(&mut h);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().file_notice.as_deref(), Some("Saved fabrication package folder"));
    let replaced_manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(destination.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(replaced_manifest["revision"], json!(second_revision));

    // Deliver a collision while About owns the modal, independently of worker scheduling.
    click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    h.get_by_role_and_label(egui::Role::ComboBox, "Recipe").click();
    h.run();
    click(&mut h, "Fabrication");
    click(&mut h, "Publish as folder…");
    let app = h.state_mut();
    let (_, run, _) = app.fabrication_exports.captured_package.take().unwrap();
    app.dialog = Dialog::About;
    let collision = crate::board_outputs::Outcome::PackageExists {
        view: app.views.active.id(),
        opening: app.session.history_root_revision(),
        destination: destination.clone(),
        run: Box::new(run),
        error: "Package already exists".into(),
    };
    app.fabrication_exports.complete_captured(Ok(collision)).unwrap();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::About));
    assert!(h.state().pending_package.is_some());
    h.state_mut().dialog = Dialog::None;
    h.run();
    assert!(matches!(h.state().dialog, Dialog::ReplacePackage(_)));
    assert!(h.state().pending_package.is_none());
    click(&mut h, "Replace");
    wait_idle(&mut h);
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().file_notice.as_deref(), Some("Saved fabrication package folder"));

    // PublishedWithWarning keeps the saved notice plus the warning; Err shows the error.
    click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    h.get_by_role_and_label(egui::Role::ComboBox, "Recipe").click();
    h.run();
    click(&mut h, "Fabrication");
    click(&mut h, "Publish as folder…");
    assert!(h.state().fabrication_exports.busy());
    let warning = "Fabrication package published, but syncing the destination directory failed: io".to_owned();
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::SavedWithWarning(warning.clone()))).unwrap();
    h.run();
    assert_eq!(h.state().message, None);
    let notice = h.state().file_notice.as_deref().expect("warning notice");
    assert!(notice.contains("Saved fabrication package folder") && notice.contains(&warning), "{notice}");

    click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    h.get_by_role_and_label(egui::Role::ComboBox, "Recipe").click();
    h.run();
    click(&mut h, "Fabrication");
    click(&mut h, "Publish as folder…");
    h.state_mut().fabrication_exports.complete_captured(Err("Fabrication package not published: permission denied".into())).unwrap();
    h.run();
    assert_eq!(h.state().message.as_deref(), Some("Fabrication package not published: permission denied"));
}

/// On non-Linux native targets, Output Setup keeps "Publish as folder…" visible but disabled
/// with the platform stub's exact refusal reason as its tooltip, while Generate ZIP stays usable.
#[cfg(all(not(target_os = "linux"), not(target_arch = "wasm32")))]
#[test]
fn output_setup_disables_folder_publish_with_platform_reason_on_other_targets() {
    let mut h = board_harness();
    let revision = h.state().session.revision();
    h.state_mut()
        .session
        .apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":revision}))
        .unwrap();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    click_tab(&mut h, "Manufacture");
    click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    click(&mut h, "Save recipe");
    assert!(!h.get_by_label("Generate ZIP").accesskit_node().is_disabled());
    assert!(h.get_by_label("Publish as folder…").accesskit_node().is_disabled());
    h.get_by_label("Publish as folder…").hover();
    h.run();
    h.run();
    assert!(
        h.query_by_label(crate::board_outputs::package::UNSUPPORTED_PLATFORM_REASON).is_some(),
        "disabled action shows the platform stub reason as its tooltip"
    );
}
