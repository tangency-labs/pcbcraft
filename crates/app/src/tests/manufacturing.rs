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

    // Opening another package while a check runs leaves no report from the old package,
    // whichever finishes first.
    live_click(&mut h, "toolbar:Package:Check connectivity");
    open_package(&mut h, view, &unrouted);
    let state = wait_for_pane(&mut h, view, |state| state["checking"] == false);
    assert_eq!(state["checking"], false, "{state:#}");
    assert!(state["connectivity"].is_null(), "{state:#}");
    assert!(state["error"].is_null(), "{state:#}");
}
