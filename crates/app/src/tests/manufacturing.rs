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
    h.state_mut().preferences.open_manufacturing_after_export = false;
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
    let option = "Replace Gerber net names";
    assert_eq!(h.get_by_label(option).accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
    click(&mut h, option);
    assert_eq!(h.get_by_label(option).accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    click(&mut h, "Cancel");
    assert_eq!(h.state().session.revision(), revision);
    assert!(h.state().fabrication_exports.captured.is_none());

    click(&mut h, "Choose workspace");
    click(&mut h, "Open Manufacturing beside current view");
    click_ribbon(&mut h, "Configure fabrication outputs", "Package", "Output Setup");
    assert_eq!(h.get_by_label(option).accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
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

/// Ticking "Replace Gerber net names" on an unmodified saved recipe preserves the captured
/// recipe's `%TF.ProjectId` and `%TF.CreationDate` headers on copper and non-copper Gerbers,
/// changing only `.N` object net attributes (aside from any capture timestamp tick).
#[test]
fn output_setup_saved_recipe_neutral_net_names_preserves_headers_and_changes_only_net_attributes() {
    use std::io::Read as _;
    let (mut h, _, _) = connectivity_harness();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    click_ribbon(&mut h, "Configure fabrication outputs", "Board", "Output Setup");
    click(&mut h, "Save recipe");
    click(&mut h, "Cancel");

    let unpack = |bytes: &[u8]| -> std::collections::BTreeMap<String, Vec<u8>> {
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let mut members = std::collections::BTreeMap::new();
        for index in 0..archive.len() {
            let mut member = archive.by_index(index).unwrap();
            let mut contents = Vec::new();
            member.read_to_end(&mut contents).unwrap();
            members.insert(member.name().unwrap().into_owned(), contents);
        }
        members
    };

    click_ribbon(&mut h, "Configure fabrication outputs", "Board", "Output Setup");
    h.get_by_role_and_label(egui::Role::ComboBox, "Recipe").click();
    h.run();
    click(&mut h, "Fabrication");
    click(&mut h, "Generate ZIP");
    let off_bytes = h.state().fabrication_exports.captured.as_ref().unwrap().1.bytes().to_vec();
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Cancelled)).unwrap();
    h.run();

    click_ribbon(&mut h, "Configure fabrication outputs", "Board", "Output Setup");
    h.get_by_role_and_label(egui::Role::ComboBox, "Recipe").click();
    h.run();
    click(&mut h, "Fabrication");
    click(&mut h, "Replace Gerber net names");
    click(&mut h, "Generate ZIP");
    let on_bytes = h.state().fabrication_exports.captured.as_ref().unwrap().1.bytes().to_vec();

    let off = unpack(&off_bytes);
    let on = unpack(&on_bytes);
    let off_names: Vec<_> = off.keys().collect();
    let on_names: Vec<_> = on.keys().collect();
    assert_eq!(off_names, on_names);

    let off_manifest: Value = serde_json::from_slice(&off["manifest.json"]).unwrap();
    let on_manifest: Value = serde_json::from_slice(&on["manifest.json"]).unwrap();
    assert!(off_manifest.get("neutral_net_names").is_none());
    assert_eq!(on_manifest["neutral_net_names"], true);

    let mut saw_copper_net_change = false;
    let mut saw_non_copper_gerber = false;
    for (name, off_data) in &off {
        if name == "manifest.json" || name.ends_with(".drl") {
            continue;
        }
        let off_text = std::str::from_utf8(off_data).unwrap();
        let on_text = std::str::from_utf8(&on[name]).unwrap();
        assert!(off_text.contains("%TF.ProjectId,"), "{name} off missing ProjectId");
        assert!(off_text.contains("%TF.CreationDate,"), "{name} off missing CreationDate");
        assert!(on_text.contains("%TF.ProjectId,"), "{name} on missing ProjectId");
        assert!(on_text.contains("%TF.CreationDate,"), "{name} on missing CreationDate");

        let off_lines: Vec<_> = off_text.lines().collect();
        let on_lines: Vec<_> = on_text.lines().collect();
        assert_eq!(off_lines.len(), on_lines.len(), "{name} line count changed");
        let mut net_changed = false;
        for (off_line, on_line) in off_lines.iter().zip(on_lines.iter()) {
            if off_line == on_line {
                continue;
            }
            if off_line.starts_with("%TF.CreationDate,") && on_line.starts_with("%TF.CreationDate,") {
                continue;
            }
            assert!(off_line.starts_with("%TO.N,") && on_line.starts_with("%TO.N,"), "{name}: unexpected diff:\n  off: {off_line}\n  on:  {on_line}");
            net_changed = true;
        }
        if net_changed {
            saw_copper_net_change = true;
        } else {
            saw_non_copper_gerber = true;
        }
    }
    assert!(saw_copper_net_change, "expected at least one copper Gerber with replaced .N attributes");
    assert!(saw_non_copper_gerber, "expected at least one non-copper Gerber (mask/outline/silkscreen)");
}

/// Output Setup warns when both "Replace Gerber net names" and "IPC-D-356A test netlist" are
/// checked, clears the warning whenever either option is unchecked or reset on recipe load, and
/// leaves Generate ZIP enabled.
#[test]
fn output_setup_warns_when_neutral_net_names_and_test_netlist_are_both_checked() {
    let mut h = board_harness();
    let revision = h.state().session.revision();
    h.state_mut()
        .session
        .apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":revision}))
        .unwrap();
    let warning = crate::output_setup::NEUTRAL_TEST_NETLIST_WARNING;
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    click_ribbon(&mut h, "Configure fabrication outputs", "Board", "Output Setup");

    // Neither option checked: no warning.
    assert!(h.query_by_label(warning).is_none());

    // Only "Replace Gerber net names" checked: no warning.
    click(&mut h, "Replace Gerber net names");
    assert!(h.query_by_label(warning).is_none());
    click(&mut h, "Replace Gerber net names");

    // Only "IPC-D-356A test netlist" checked: no warning.
    click(&mut h, "IPC-D-356A test netlist");
    assert!(h.query_by_label(warning).is_none());

    // Both checked: warning appears while Generate ZIP stays enabled.
    click(&mut h, "Replace Gerber net names");
    assert!(h.query_by_label(warning).is_some());
    assert!(!h.get_by_label("Generate ZIP").accesskit_node().is_disabled());

    // Unchecking either option hides the warning immediately.
    click(&mut h, "IPC-D-356A test netlist");
    assert!(h.query_by_label(warning).is_none());
    click(&mut h, "IPC-D-356A test netlist");
    assert!(h.query_by_label(warning).is_some());
    click(&mut h, "Replace Gerber net names");
    assert!(h.query_by_label(warning).is_none());

    // Loading a saved recipe with the test netlist enabled keeps the warning hidden until
    // "Replace Gerber net names" is ticked again, and switching recipes clears it.
    click(&mut h, "Save recipe");
    click(&mut h, "Cancel");
    click_ribbon(&mut h, "Configure fabrication outputs", "Board", "Output Setup");
    h.get_by_role_and_label(egui::Role::ComboBox, "Recipe").click();
    h.run();
    click(&mut h, "Fabrication");
    assert!(h.query_by_label(warning).is_none());
    click(&mut h, "Replace Gerber net names");
    assert!(h.query_by_label(warning).is_some());
    h.get_by_role_and_label(egui::Role::ComboBox, "Recipe").click();
    h.run();
    click(&mut h, "New recipe");
    assert!(h.query_by_label(warning).is_none());
}

#[test]
fn output_setup_saves_a_panel_as_one_recipe_edit() {
    let mut h = board_harness();
    let revision = h.state().session.revision();
    h.state_mut()
        .session
        .apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":revision}))
        .unwrap();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    click_ribbon(&mut h, "Configure fabrication outputs", "Board", "Output Setup");
    click(&mut h, "Repeat board in a panel");
    click(&mut h, "Save recipe");
    let recipe = &h.state().session.project().unwrap().output_recipes()[0];
    let panel = recipe.content.panel.as_ref().unwrap();
    assert_eq!((panel.rows, panel.columns, panel.spacing_nm), (2, 2, 2_000_000));
    click(&mut h, "Cancel");
    h.state_mut().session.apply("edit.undo", &json!(null)).unwrap();
    assert!(h.state().session.project().unwrap().output_recipes().is_empty());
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

/// Through live MCP in the open app, `format: "zip"` returns both archives as base64 without a
/// save dialog or an edit. Each unpacks to the members its `manifest.json` lists, with their
/// sizes and SHA-256 values; they are the archives the desktop export saves. The fabrication
/// ZIP opens in Manufacturing review and the assembly ZIP holds the BOM and placement files.
#[test]
fn live_mcp_zip_exports_open_in_manufacturing_review() {
    use base64::Engine as _;
    use sha2::{Digest, Sha256};
    use std::io::Read as _;
    let (mut h, _, _) = connectivity_harness();
    let revision = h.state().session.revision();
    let mut archives = Vec::new();
    for (id, key) in [(pcbcraft_engine::EXPORT_FABRICATION, "fabrication"), (pcbcraft_engine::EXPORT_ASSEMBLY, "assembly")] {
        let plain = command(&mut h, id, json!({})).unwrap();
        assert!(plain[key]["files"].is_array() && plain[key].get("file").is_none(), "{plain}");
        let reply = command(&mut h, id, json!({"format":"zip"})).unwrap();
        let file = &reply[key]["file"];
        assert_eq!(file["encoding"], "base64", "{reply}");
        let name = file["name"].as_str().unwrap().to_owned();
        let bytes = base64::engine::general_purpose::STANDARD.decode(file["contents"].as_str().unwrap()).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes.as_slice())).unwrap();
        let mut members = std::collections::BTreeMap::new();
        for index in 0..archive.len() {
            let mut member = archive.by_index(index).unwrap();
            let mut contents = Vec::new();
            member.read_to_end(&mut contents).unwrap();
            members.insert(member.name().unwrap().into_owned(), contents);
        }
        let manifest: pcbcraft_engine::board::fabrication::Manifest = serde_json::from_slice(&members["manifest.json"]).unwrap();
        assert_eq!(manifest.files.len() + 1, members.len());
        for artifact in &manifest.files {
            let contents = &members[&artifact.name];
            assert_eq!(artifact.size_bytes, contents.len() as u64, "{}", artifact.name);
            assert_eq!(artifact.sha256, format!("{:x}", Sha256::digest(contents)), "{}", artifact.name);
        }
        let saved = h.state().session.export_board_archive(id, &json!({})).unwrap();
        assert_eq!(bytes, saved.bytes(), "{id}");
        archives.push((name, bytes, members));
    }
    assert_eq!(h.state().session.revision(), revision, "exporting edits nothing");
    assert!(h.state().fabrication_exports.captured.is_none(), "no save dialog was started");

    let (name, _, members) = &archives[1];
    let stem = name.strip_suffix("-assembly.zip").unwrap();
    for suffix in ["-BOM.csv", "-BOM_Grouped.csv", "-Placement.csv"] {
        assert!(!members[&format!("{stem}{suffix}")].is_empty(), "{suffix}");
    }

    let (name, bytes, _) = &archives[0];
    assert!(name.ends_with("-fabrication.zip"), "{name}");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    std::fs::write(&path, bytes).unwrap();
    click(&mut h, "Choose workspace");
    click(&mut h, "Open Manufacturing beside current view");
    let view = h.state().views.active.id();
    open_package(&mut h, view, &path);
    let state = inspect_pane(h.state(), view);
    assert_eq!(state["package"]["filename"], name.as_str(), "{state:#}");
    assert_eq!(h.state().session.revision(), revision);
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

/// Save a two-page print set on the harness board through the revision-checked command: top
/// copper and top silkscreen at 1:1, then bottom copper fitted and mirrored. With `missing`, the
/// first page also names a layer the board does not have. Returns the print set ID.
pub(super) fn save_print_set(h: &mut Harness<'_, PcbApp>, missing: Option<uuid::Uuid>) -> uuid::Uuid {
    use pcbcraft_engine::board::setup::{LayerPurpose, Side};
    let id = uuid::Uuid::from_u128(0x51);
    let session = &mut h.state_mut().session;
    let (board, layers) = {
        let project = session.project().unwrap();
        let target = project.board_target().unwrap();
        (target.board, project.board_view(target).unwrap().layers())
    };
    let find = |purpose, side| layers.iter().find(|layer| layer.purpose == purpose && layer.side == Some(side)).unwrap().id;
    let mut top = vec![find(LayerPurpose::Copper, Side::Front), find(LayerPurpose::Silkscreen, Side::Front)];
    top.extend(missing);
    let content = json!({"name":"Review","pages":[
        {"id":"00000000-0000-4000-8000-0000000000a1","board":board,"mirrored":false,"paper":"a4","orientation":"landscape","presentation":{"mode":"colour","line_weight_nm":180000},"layers":top,"side":"top","scale":"1:1","title_block":{"title":"Top"}},
        {"id":"00000000-0000-4000-8000-0000000000a2","board":board,"mirrored":true,"paper":"a4","orientation":"landscape","presentation":{"mode":"colour","line_weight_nm":180000},"layers":[find(LayerPurpose::Copper, Side::Back)],"side":"bottom","scale":"fit","title_block":{"title":"Bottom"}}
    ]});
    let revision = session.revision();
    session.apply(pcbcraft_engine::SET_PRINT_SET, &json!({"print_set":id,"content":content,"expected_revision":revision})).unwrap();
    h.run();
    id
}

/// Output Setup lists the board's saved print sets and draws the chosen one through the same
/// function as the `pcb.export_print_set` command MCP uses, handing the PDF to the export slot
/// without editing the project. A page naming a missing layer keeps the form open, saves
/// nothing and shows the engine's reason naming that layer.
#[test]
fn output_setup_generates_the_saved_print_set_pdf() {
    use base64::Engine as _;
    let mut h = board_harness();
    assembly_drawing_board(&mut h, true);
    let set = save_print_set(&mut h, None);
    let reply = h.state_mut().session.execute(pcbcraft_engine::EXPORT_PRINT_SET, &json!({"print_set":set})).unwrap();
    let expected = base64::engine::general_purpose::STANDARD.decode(reply["file"]["contents"].as_str().unwrap()).unwrap();
    let before = pcbcraft_engine::persistence::encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    click_tab(&mut h, "Manufacture");
    click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    assert!(h.query_by_role_and_label(egui::Role::ComboBox, "Print set").is_some(), "the saved set is offered");
    click(&mut h, "Generate print set PDF");
    assert_eq!(h.state().message, None);
    let (name, bytes) = h.state().fabrication_exports.captured_file.clone().expect("the PDF was handed to the save worker");
    assert_eq!(name, reply["file"]["name"].as_str().unwrap());
    assert_eq!(bytes, expected, "the editor draws the command's bytes");
    assert!(matches!(h.state().dialog, Dialog::None), "a started save closes Output Setup like Generate ZIP");
    assert_eq!(pcbcraft_engine::persistence::encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before, "generating edits nothing");
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(name.into()))).unwrap();
    h.run();
    assert!(h.query_by_label("Saved print set PDF").is_some(), "the status bar names the saved PDF");

    let missing = uuid::Uuid::from_u128(0xdead_beef);
    save_print_set(&mut h, Some(missing));
    h.state_mut().fabrication_exports.captured_file = None;
    click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    click(&mut h, "Generate print set PDF");
    assert!(h.state().fabrication_exports.captured_file.is_none());
    assert!(matches!(h.state().dialog, Dialog::OutputSetup(_)));
    let message = h.state().message.clone().unwrap_or_default();
    assert!(message.contains(&missing.to_string()), "{message}");
}

/// The fabrication drawing in Output Setup is the PDF of `pcb.export_fabrication_drawing`.
#[test]
fn output_setup_generates_the_fabrication_drawing() {
    use base64::Engine as _;
    let mut h = board_harness();
    assembly_drawing_board(&mut h, true);
    let command = pcbcraft_engine::board::fabrication::drawing::EXPORT_FABRICATION_DRAWING;
    let reply = h.state_mut().session.execute(command, &json!({})).unwrap();
    let expected = base64::engine::general_purpose::STANDARD.decode(reply["file"]["contents"].as_str().unwrap()).unwrap();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    click_tab(&mut h, "Manufacture");
    click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    click(&mut h, "Generate fabrication drawing");
    assert_eq!(h.state().message, None);
    let (name, bytes) = h.state().fabrication_exports.captured_file.clone().expect("the PDF was handed to the save worker");
    assert!(name.ends_with("-Fabrication_Drawing.pdf"), "{name}");
    assert_eq!(bytes, expected);
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(name.into()))).unwrap();
    h.run();
    assert!(h.query_by_label("Saved fabrication drawing").is_some(), "the status bar names the saved PDF");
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

/// Folder saves and publication finish on workers. Poll through the same UI path as the
/// scenario and distinguish a stalled worker from an error returned by a completed job.
#[cfg(target_os = "linux")]
fn wait_for_output_job<'a, T>(
    h: &mut Harness<'a, PcbApp>,
    job: &str,
    busy: impl Fn(&PcbApp) -> bool,
    mut tick: impl FnMut(&mut Harness<'a, PcbApp>) -> T,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        tick(h);
        if !busy(h.state()) {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "{job} still busy after 60 seconds: {:?}", h.state().message);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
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
    wait_for_output_job(&mut h, "project save", |app| app.files.busy(), Harness::run);
    assert_eq!(h.state().files.archive_source(&h.state().session), Some(root.as_path()), "project save failed: {:?}", h.state().message);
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

    // A one-off ZIP option cannot silently fall back to design names in a folder.
    click(&mut h, "Replace Gerber net names");
    assert!(h.get_by_label("Publish as folder…").accesskit_node().is_disabled());
    h.get_by_label("Publish as folder…").hover();
    h.run();
    h.run();
    let reason = "Replace Gerber net names applies to Generate ZIP only.";
    assert!(h.query_by_label(reason).is_some());
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let Dialog::OutputSetup(draft) = std::mem::replace(&mut app.dialog, Dialog::None) else { panic!("expected Output Setup") };
    let content = app.session.project().unwrap().output_recipes()[0].content.clone();
    assert_eq!(app.publish_output_folder(&ctx, &draft, &content).unwrap_err(), reason);
    assert!(!app.fabrication_exports.busy());
    app.dialog = Dialog::OutputSetup(draft);
    click(&mut h, "Replace Gerber net names");
    assert!(!h.get_by_label("Publish as folder…").accesskit_node().is_disabled());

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
    crate::board_outputs::package::isolate_test_parent(&exports).unwrap();
    std::fs::set_permissions(&exports, std::fs::Permissions::from_mode(0o700)).unwrap();
    let destination = exports.join(&stem);

    let wait_idle = |h: &mut Harness<'_, PcbApp>| {
        wait_for_output_job(h, "folder publication", |app| app.fabrication_exports.busy(), Harness::run);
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
    let current_gen = crate::board_outputs::package::inspect_package_generation(&destination).unwrap();
    app.dialog = Dialog::About;
    let collision = crate::board_outputs::Outcome::PackageExists {
        view: app.views.active.id(),
        opening: app.session.history_root_revision(),
        destination: destination.clone(),
        generation: current_gen,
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

    // Cancelling Replace clears the copied Create error from the status bar without clearing an
    // unrelated newer status message.
    for (keep_unrelated, hidden_failure) in [(false, false), (true, false), (false, true)] {
        click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
        h.get_by_role_and_label(egui::Role::ComboBox, "Recipe").click();
        h.run();
        click(&mut h, "Fabrication");
        click(&mut h, "Publish as folder…");
        let app = h.state_mut();
        let (_, run, _) = app.fabrication_exports.captured_package.take().unwrap();
        let collision = crate::board_outputs::Outcome::PackageExists {
            view: app.views.active.id(),
            opening: app.session.history_root_revision(),
            destination: destination.clone(),
            generation: crate::board_outputs::package::PackageGeneration::dummy_for_test(),
            run: Box::new(run),
            error: "Package already exists".into(),
        };
        app.fabrication_exports.complete_captured(Ok(collision)).unwrap();
        if hidden_failure {
            app.native_project_tick(&egui::Context::default(), std::time::Duration::ZERO);
            assert!(app.pending_package.is_some());
            assert!(matches!(app.dialog, Dialog::None));
            // Inject the timed save failure delivered by project_file_tick before paint.
            app.message = Some("Timed save failed".into());
        }
        h.run();
        assert!(matches!(h.state().dialog, Dialog::ReplacePackage(_)));
        let expected = if hidden_failure { "Timed save failed" } else { "Package already exists" };
        assert_eq!(h.state().message.as_deref(), Some(expected));
        if keep_unrelated {
            h.state_mut().message = Some("Newer unrelated error".into());
        }
        click(&mut h, "Cancel");
        assert!(matches!(h.state().dialog, Dialog::None));
        if hidden_failure {
            assert_eq!(h.state().message.as_deref(), Some("Timed save failed"));
            h.state_mut().message = None;
        } else if keep_unrelated {
            assert_eq!(h.state().message.as_deref(), Some("Newer unrelated error"));
            h.state_mut().message = None;
        } else {
            assert_eq!(h.state().message, None);
        }
    }

    // A saved recipe with a non-canonical but API-valid stem (`rev--b`) stays enabled for folder
    // publish without forcing a save, and dispatches under that exact stored stem.
    let board_id = h.state().session.project().unwrap().board_target().unwrap().board;
    let preserved_id = uuid::Uuid::from_u128(0xbeef);
    let rev = h.state().session.revision();
    let copper_layer = h
        .state()
        .session
        .project()
        .and_then(|p| p.board_view(p.board_target()?))
        .unwrap()
        .layers()
        .iter()
        .find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper)
        .unwrap()
        .id;
    h.state_mut()
        .session
        .apply(
            pcbcraft_engine::SET_OUTPUT_RECIPE,
            &json!({
                "recipe": preserved_id,
                "expected_revision": rev,
                "content": {
                    "name": "Double Dash",
                    "board": board_id,
                    "units": "mm",
                    "file_stem": "rev--b",
                    "gerber_layers": [copper_layer],
                    "drill": true
                }
            }),
        )
        .unwrap();
    h.run();
    click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    h.get_by_role_and_label(egui::Role::ComboBox, "Recipe").click();
    h.run();
    click(&mut h, "Double Dash");
    assert!(
        !h.get_by_label("Publish as folder…").accesskit_node().is_disabled(),
        "saved recipe with stored stem `rev--b` must remain publishable without saving"
    );
    click(&mut h, "Publish as folder…");
    let (dispatched_stem, _, _) = h.state_mut().fabrication_exports.captured_package.take().unwrap();
    assert_eq!(dispatched_stem, "rev--b");
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Cancelled)).unwrap();
    h.run();

    // PublishedWithWarning keeps the saved notice plus the warning; Err shows the error.
    click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    h.get_by_role_and_label(egui::Role::ComboBox, "Recipe").click();
    h.run();
    click(&mut h, "Fabrication");
    click(&mut h, "Publish as folder…");
    assert!(h.state().fabrication_exports.busy());
    let warning = "Fabrication package published, but syncing the destination directory failed: io".to_owned();
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::SavedWithWarning(warning.clone()))).unwrap();
    // A hidden window can start and finish a live save before it paints the warning.
    let ctx = egui::Context::default();
    assert!(h.state().files.dirty(&h.state().session));
    h.state_mut().native_project_tick(&ctx, std::time::Duration::ZERO);
    assert!(!h.state().fabrication_exports.busy());
    h.state_mut().run_window_command(&ctx, "file.save", &json!({})).unwrap();
    assert!(h.state().files.busy());
    wait_for_output_job(
        &mut h,
        "live project save",
        |app| app.files.busy(),
        |h| {
            h.state_mut().native_project_tick(&ctx, std::time::Duration::ZERO);
        },
    );
    assert!(!h.state().files.dirty(&h.state().session), "{:?}", h.state().message);
    h.run();
    assert_eq!(h.state().message, None);
    let notice = h.state().file_notice.as_deref().expect("warning notice");
    assert!(notice.contains("Saved fabrication package folder") && notice.contains(&warning), "{notice}");

    // A hidden archive cleanup failure arrives as Update::Message, not an editor error.
    let archive = "Archive saved. Original folder kept. Permission denied";
    h.state_mut().package_status = Some(Ok(format!("Saved fabrication package folder. {warning}")));
    h.state_mut().file_notice = Some(archive.into());
    h.run();
    let notice = h.state().file_notice.as_deref().unwrap();
    assert!(notice.contains(archive) && notice.contains(&warning), "{notice}");

    click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    h.get_by_role_and_label(egui::Role::ComboBox, "Recipe").click();
    h.run();
    click(&mut h, "Fabrication");
    click(&mut h, "Publish as folder…");
    h.state_mut().fabrication_exports.complete_captured(Err("Fabrication package not published: permission denied".into())).unwrap();
    h.state_mut().native_project_tick(&ctx, std::time::Duration::ZERO);
    h.state_mut().message = Some("Project save failed".into());
    h.run();
    assert_eq!(h.state().message.as_deref(), Some("Project save failed"));
    assert_eq!(h.state().file_notice.as_deref(), Some("Fabrication package not published: permission denied"));
}

/// Undoable project replacement (`project.new`) keeps `history_root_revision` and the active
/// view ID unchanged while replacing the project ID. Deferred, newly arrived, and already-open
/// `ReplacePackage` prompts must all be discarded without opening the modal or leaving a stale
/// error banner over the new project.
#[cfg(target_os = "linux")]
#[test]
fn project_new_discards_deferred_and_open_package_replacement_prompts() {
    let setup_captured = || {
        let mut h = board_harness();
        let revision = h.state().session.revision();
        let setup = json!({"copper_layers": 2, "resolve_existing_footprints": true, "expected_revision": revision});
        h.state_mut().session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &setup).unwrap();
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
        click(&mut h, "Save recipe");
        click(&mut h, "Publish as folder…");
        let app = h.state_mut();
        let (_, run, _) = app.fabrication_exports.captured_package.take().unwrap();
        let view = app.views.active.id();
        let opening = app.session.history_root_revision();
        (h, view, opening, run)
    };
    let destination = std::path::PathBuf::from("stale-replace-package");
    let error = "Package already exists";

    let generation = crate::board_outputs::package::PackageGeneration::dummy_for_test();

    // 1. Deferred prompt while another modal is open is discarded once `project.new` runs, and
    //    stays discarded even after closing the modal or undoing `project.new`.
    let (mut h, view, opening, run) = setup_captured();
    h.state_mut().dialog = Dialog::About;
    let collision = crate::board_outputs::Outcome::PackageExists {
        view,
        opening,
        destination: destination.clone(),
        generation: generation.clone(),
        run: Box::new(run),
        error: error.into(),
    };
    h.state_mut().fabrication_exports.complete_captured(Ok(collision)).unwrap();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::About));
    assert!(h.state().pending_package.is_some());
    assert_eq!(h.state().message, None);
    h.state_mut().run("project.new", &json!({"name": "Replacement", "create_board": true}));
    assert_eq!(h.state().session.history_root_revision(), opening);
    assert_eq!(h.state().views.active.id(), view);
    h.run();
    assert!(h.state().pending_package.is_none(), "deferred prompt must be discarded on project.new");
    assert!(matches!(h.state().dialog, Dialog::About));
    assert_eq!(h.state().message, None);
    h.state_mut().dialog = Dialog::None;
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().message, None);
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None), "undoing project.new must not revive a discarded prompt");
    assert_eq!(h.state().message, None);

    // 2. Collision arriving after `project.new` already replaced the project is discarded without
    //    opening the modal or setting `self.message`.
    let (mut h, view, opening, run) = setup_captured();
    h.state_mut().run("project.new", &json!({"name": "Replacement", "create_board": true}));
    assert_eq!(h.state().session.history_root_revision(), opening);
    assert_eq!(h.state().views.active.id(), view);
    let collision = crate::board_outputs::Outcome::PackageExists {
        view,
        opening,
        destination: destination.clone(),
        generation: generation.clone(),
        run: Box::new(run),
        error: error.into(),
    };
    h.state_mut().fabrication_exports.complete_captured(Ok(collision)).unwrap();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(h.state().pending_package.is_none());
    assert_eq!(h.state().message, None);

    // 3. An already-open `ReplacePackage` modal is dismissed and its stale error cleared when
    //    `project.new` replaces the project directly.
    let (mut h, view, opening, run) = setup_captured();
    let collision = crate::board_outputs::Outcome::PackageExists {
        view,
        opening,
        destination: destination.clone(),
        generation: generation.clone(),
        run: Box::new(run),
        error: error.into(),
    };
    h.state_mut().fabrication_exports.complete_captured(Ok(collision)).unwrap();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::ReplacePackage(_)));
    assert_eq!(h.state().message.as_deref(), Some(error));
    h.state_mut().session.apply("project.new", &json!({"name": "Replacement", "create_board": true})).unwrap();
    assert_eq!(h.state().session.history_root_revision(), opening);
    assert_eq!(h.state().views.active.id(), view);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None), "open ReplacePackage dialog must dismiss on project.new");
    assert_eq!(h.state().message, None, "dismissing stale ReplacePackage must clear its error banner");
    assert!(!h.state().fabrication_exports.busy());

    // 4. Logic-only pass window: after About closes and before the next painted frame, running
    //    `project.new` and `edit.undo` through `run_live_request` with no frame between them must
    //    discard the deferred prompt so the next painted frame never revives it.
    let (mut h, view, opening, run) = setup_captured();
    let collision = || crate::board_outputs::Outcome::PackageExists {
        view,
        opening,
        destination: destination.clone(),
        generation: generation.clone(),
        run: Box::new(run.clone()),
        error: error.into(),
    };
    h.state_mut().fabrication_exports.complete_captured(Ok(collision())).unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().native_project_tick(&ctx, std::time::Duration::ZERO);
    assert!(!h.state().fabrication_exports.package_busy());
    assert!(matches!(h.state().dialog, Dialog::None));
    h.state_mut().dialog = Dialog::About;
    h.run();
    assert!(matches!(h.state().dialog, Dialog::About));
    assert!(h.state().pending_package.is_some());
    // Save the project so live `project.new` is permitted rather than refused for unsaved edits.
    let saved_parent = tempfile::tempdir().unwrap();
    let saved_root = saved_parent.path().join("clean-project");
    let worker_parent = saved_root.join("test-exports");
    {
        let app = h.state_mut();
        app.files.save_to(&app.session, SaveFormat::Folder, saved_root, &egui::Context::default()).unwrap();
    }
    wait_for_output_job(&mut h, "project save", |app| app.files.busy(), Harness::run);
    assert!(!h.state().files.dirty(&h.state().session), "{:?}", h.state().message);
    assert!(matches!(h.state().dialog, Dialog::About));
    assert!(h.state().pending_package.is_some());
    // Close About without painting a frame, then dispatch `project.new` and `edit.undo` live.
    h.state_mut().dialog = Dialog::None;
    let (new_reply, _drop_new) = h.state_mut().begin_test_live_request(
        &ctx,
        json!({
            "method": "engine.execute",
            "params": {
                "command": "project.new",
                "params": {"name": "Replacement", "create_board": true},
                "inspect": false,
                "version": pcbcraft_engine::command_api::COMMAND_API_VERSION
            }
        }),
    );
    let new_value = new_reply.recv().unwrap();
    assert!(new_value.get("error").is_none(), "{new_value}");
    assert!(h.state().pending_package.is_none(), "logic-only project.new must discard deferred replacement prompt");
    // Pause at the worker's post-picker read lock while undo restores the saved project.
    h.state_mut().project_file_tick(&ctx);
    assert!(h.state().files.archive_source(&h.state().session).is_none());
    std::fs::create_dir(&worker_parent).unwrap();
    let boundary = h.state().fabrication_exports.package_test_boundary();
    let exclusion = boundary.read().unwrap();
    let (undo_reply, _drop_undo) = h.state_mut().begin_test_live_request(
        &ctx,
        json!({
            "method": "engine.execute",
            "params": {
                "command": "edit.undo",
                "params": {},
                "inspect": false,
                "version": pcbcraft_engine::command_api::COMMAND_API_VERSION
            }
        }),
    );
    let undo_value = undo_reply.recv().unwrap();
    assert!(undo_value.get("error").is_none(), "{undo_value}");
    assert!(h.state().files.archive_source(&h.state().session).is_some());
    use crate::board_outputs::package::{PackageMode, PublishError, publish_package_folder_checked};
    let result = publish_package_folder_checked(&worker_parent.join("fab"), &run, PackageMode::Create, None, exclusion.as_deref());
    assert!(matches!(result, Err(PublishError::Failed(error)) if error.contains("outside the open project")));
    assert_eq!(std::fs::read_dir(worker_parent).unwrap().count(), 0);
    drop(exclusion);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None), "next painted frame must not revive a prompt discarded before undo");
    assert!(h.state().pending_package.is_none());
    assert_eq!(h.state().message, None);

    // Repeat the live switch with the collision still in the channel or still owned by the worker.
    for queued in [true, false] {
        let app = h.state_mut();
        let root = app.files.archive_source(&app.session).map(std::path::Path::to_owned);
        app.fabrication_exports.start_package(&ctx, view, opening, "fab".into(), run.clone(), root).unwrap();
        if queued {
            app.fabrication_exports.complete_captured(Ok(collision())).unwrap();
        }
        for (command, params) in [("project.new", json!({"name": "Replacement", "create_board": true})), ("edit.undo", json!({}))] {
            let (reply, _guard) = app.begin_test_live_request(
                &ctx,
                json!({"method": "engine.execute", "params": {
                    "command": command, "params": params, "inspect": false, "version": pcbcraft_engine::command_api::COMMAND_API_VERSION
                }}),
            );
            let value = reply.recv().unwrap();
            assert!(value.get("error").is_none(), "{value}");
        }
        assert!(app.files.archive_source(&app.session).is_some());
        assert!(app.fabrication_exports.package_busy());
        if !queued {
            app.fabrication_exports.complete_captured(Ok(collision())).unwrap();
        }
        h.run();
        assert!(!h.state().fabrication_exports.busy());
        assert!(matches!(h.state().dialog, Dialog::None));
        assert!(h.state().pending_package.is_none());
        assert_eq!(h.state().message, None);
    }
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

#[derive(Default)]
struct PreferencesStorage(std::collections::BTreeMap<String, String>);

impl eframe::Storage for PreferencesStorage {
    fn get_string(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }
    fn set_string(&mut self, key: &str, value: String) {
        self.0.insert(key.to_owned(), value);
    }
    fn remove_string(&mut self, key: &str) {
        self.0.remove(key);
    }
    fn flush(&mut self) {}
}

/// Start a fresh board workspace through the real `PcbApp::new` constructor backed by `storage`.
fn board_with_storage<'a>(storage: &'a PreferencesStorage) -> Harness<'a, PcbApp> {
    let mut h = Harness::builder().with_max_steps(64).with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        cc.storage = Some(storage);
        let mut app = PcbApp::new(cc);
        app.home = false;
        app.properties_open = false;
        app.parts.set_repeat(false);
        for view in app.views.all_mut() {
            view.filters_open = false;
        }
        app
    });
    h.run();
    resistor_with_board_at_origin(&mut h);
    let app = h.state_mut();
    app.browser.open = false;
    app.run(
        pcbcraft_engine::PLACE_FOOTPRINT,
        &json!({"symbol":"symbol-2","definition":"generic-through-hole-2","pin_1_pad":2,"x_nm":0,"y_nm":0,"expected_revision":2}),
    );
    let revision = app.session.revision();
    app.session
        .apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":revision}))
        .unwrap();
    h.run();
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
            &json!({"at":at(2_500_000,1_000_000),"via_diameter_nm":700_000,"via_drill_nm":356_000,"expected_revision":revision}),
        )
        .unwrap();
    h.run();
    h
}

/// Output Setup's "Open in Manufacturing after an output run" option defaults ON on a fresh
/// profile, opens/focuses Manufacturing with all exported layers when ON, shows only the notice
/// when OFF, produces byte-identical fabrication ZIPs on vs off, persists across app restarts in
/// `eframe::Storage`, and never appears in project files or output recipes.
#[test]
fn output_setup_opens_manufacturing_after_export_by_default_and_persists_per_user() {
    let fresh_storage = PreferencesStorage::default();
    let mut h = board_with_storage(&fresh_storage);
    let ctx = h.ctx.clone();

    let board = h.state().views.active.id();
    let before_revision = h.state().session.revision();
    let before_docs = pcbcraft_engine::persistence::encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let option_label = "Open in Manufacturing after an output run";

    // Fresh profile defaults to ON: generating opens Manufacturing with every layer of the ZIP.
    assert!(h.state().preferences().open_manufacturing_after_export);
    click_tab(&mut h, "Manufacture");
    click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    assert_eq!(h.get_by_label(option_label).accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    click(&mut h, "Generate ZIP");
    let on_bytes = h.state().fabrication_exports.captured.as_ref().unwrap().1.bytes().to_vec();
    let expected_package = pcbcraft_engine::board::fabrication::review::Package::read(&on_bytes).unwrap();
    assert!(expected_package.layers.len() >= 10, "expected full 2-layer board outputs: {}", expected_package.layers.len());
    let expected_layers: Vec<(String, Value)> =
        expected_package.layers.iter().map(|layer| (layer.name.clone(), serde_json::to_value(layer.role).unwrap())).collect();

    let on_path = dir.path().join("on.zip");
    std::fs::write(&on_path, &on_bytes).unwrap();
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(on_path))).unwrap();
    h.run();
    let view = h.state().views.active.id();
    assert_ne!(view, board);
    assert!(h.state().views.active.manufacturing.is_some());
    assert!(h.state().views.view(board).is_some());
    assert!(h.query_by_label("Saved fabrication ZIP").is_some());
    assert_eq!(h.state().message, None);
    let inspect = |app: &PcbApp| inspect_pane(app, view);
    for _ in 0..120 {
        h.run();
        if !inspect(h.state())["package"].is_null() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let state = inspect(h.state());
    assert!(state["error"].is_null(), "{state:#}");
    assert_eq!(state["package"]["filename"], "on.zip", "{state:#}");
    let loaded_layers: Vec<(String, Value)> = state["package"]["layers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|layer| (layer["filename"].as_str().unwrap().to_owned(), layer["role"].clone()))
        .collect();
    assert_eq!(loaded_layers, expected_layers, "Manufacturing pane must load every layer of the run");
    for label in ["Top copper", "Bottom copper", "Board outline", "Plated drill"] {
        assert!(h.query_by_label(label).is_some(), "missing layer label {label}");
    }
    assert_eq!(h.state().session.revision(), before_revision);
    assert_eq!(pcbcraft_engine::persistence::encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before_docs);

    // Re-exporting while Manufacturing is already open reuses and focuses it; Cancel leaves the
    // saved preference untouched.
    h.state_mut().activate_editor(&ctx, board);
    h.run();
    assert_eq!(h.state().views.active.id(), board);
    click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    assert_eq!(h.get_by_label(option_label).accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    click(&mut h, option_label);
    click(&mut h, "Cancel");

    click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    assert_eq!(h.get_by_label(option_label).accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    click(&mut h, "Generate ZIP");
    let second_path = dir.path().join("second.zip");
    std::fs::write(&second_path, &on_bytes).unwrap();
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(second_path))).unwrap();
    for _ in 0..120 {
        h.run();
        if inspect(h.state())["package"]["filename"] == "second.zip" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(h.state().views.active.id(), view, "existing Manufacturing pane should be reused and focused");
    assert_eq!(h.state().views.hosts[&h.state().views.host].layout.visible_views().len(), 2, "must not open a duplicate Manufacturing pane");

    // Disabling the option leaves exported ZIP bytes identical, keeps focus on PCB Layout without
    // reloading Manufacturing, and never writes the preference into project files or recipes.
    h.state_mut().activate_editor(&ctx, board);
    h.run();
    click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    click(&mut h, option_label);
    assert_eq!(h.get_by_label(option_label).accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
    click(&mut h, "Generate ZIP");
    let off_bytes = h.state().fabrication_exports.captured.as_ref().unwrap().1.bytes().to_vec();
    assert_eq!(on_bytes, off_bytes, "viewer option must leave exported fabrication ZIP bytes identical");
    assert_eq!(h.state().session.revision(), before_revision);
    assert_eq!(pcbcraft_engine::persistence::encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before_docs);

    let off_path = dir.path().join("off.zip");
    std::fs::write(&off_path, &off_bytes).unwrap();
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(off_path))).unwrap();
    h.run();
    assert_eq!(h.state().views.active.id(), board);
    assert!(h.query_by_label("Saved fabrication ZIP").is_some());
    assert_eq!(h.state().message, None);
    assert_eq!(inspect(h.state())["package"]["filename"], "second.zip");

    // Saving an output recipe while the option is OFF still leaves the option out of every project file.
    click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    assert_eq!(h.get_by_label(option_label).accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
    click(&mut h, "Save recipe");
    click(&mut h, "Cancel");
    let project_docs = pcbcraft_engine::persistence::encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    assert!(project_docs.values().any(|bytes| String::from_utf8_lossy(bytes).contains("\"Fabrication\"")));
    for (file, bytes) in &project_docs {
        let text = String::from_utf8_lossy(bytes);
        assert!(!text.contains("open_manufacturing_after_export"), "{file} must not store the user setting");
        assert!(!text.contains("open_in_viewer"), "{file} must not store the user setting");
    }

    // Persist preferences to eframe::Storage and restart the app: OFF survives restart and opens no pane.
    let mut saved_off = PreferencesStorage::default();
    eframe::App::save(h.state_mut(), &mut saved_off);
    let saved_prefs = saved_off.0.get(crate::PREFERENCES_KEY).expect("preferences saved to app storage");
    assert!(saved_prefs.contains("\"open_manufacturing_after_export\":false"), "{saved_prefs}");
    drop(h);

    let mut restarted = board_with_storage(&saved_off);
    let restarted_board = restarted.state().views.active.id();
    assert!(!restarted.state().preferences().open_manufacturing_after_export);
    click_tab(&mut restarted, "Manufacture");
    click_ribbon(&mut restarted, "Configure fabrication outputs", "Fabrication", "Output Setup");
    assert_eq!(restarted.get_by_label(option_label).accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
    click(&mut restarted, "Generate ZIP");
    let restarted_off_bytes = restarted.state().fabrication_exports.captured.as_ref().unwrap().1.bytes().to_vec();
    let restarted_off_path = dir.path().join("off-after-restart.zip");
    std::fs::write(&restarted_off_path, &restarted_off_bytes).unwrap();
    restarted.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(restarted_off_path))).unwrap();
    restarted.run();
    assert_eq!(restarted.state().views.active.id(), restarted_board);
    assert!(restarted.state().views.active.manufacturing.is_none());
    assert!(!restarted.state().views.is_split());
    assert!(restarted.query_by_label("Saved fabrication ZIP").is_some());
    assert_eq!(restarted.state().message, None);

    // Turning it back ON also persists across a subsequent restart.
    click_ribbon(&mut restarted, "Configure fabrication outputs", "Fabrication", "Output Setup");
    click(&mut restarted, option_label);
    assert_eq!(restarted.get_by_label(option_label).accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    click(&mut restarted, "Generate ZIP");
    restarted.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Cancelled)).unwrap();
    restarted.run();
    let mut saved_on = PreferencesStorage::default();
    eframe::App::save(restarted.state_mut(), &mut saved_on);
    drop(restarted);

    let mut restarted_on = board_with_storage(&saved_on);
    assert!(restarted_on.state().preferences().open_manufacturing_after_export);
    click_tab(&mut restarted_on, "Manufacture");
    click_ribbon(&mut restarted_on, "Configure fabrication outputs", "Fabrication", "Output Setup");
    assert_eq!(restarted_on.get_by_label(option_label).accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
}

/// Running a saved fabrication recipe from Manufacture → Fabrication also honours the per-user
/// "Open in Manufacturing after an output run" setting (default ON opens Manufacturing; OFF shows
/// only the notice).
#[test]
fn manufacture_menu_recipe_export_respects_manufacturing_viewer_preference() {
    let storage = PreferencesStorage::default();
    let mut h = board_with_storage(&storage);
    let board = h.state().views.active.id();
    let dir = tempfile::tempdir().unwrap();

    click_tab(&mut h, "Manufacture");
    click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    click(&mut h, "Save recipe");
    click(&mut h, "Cancel");

    // Default ON: running the saved recipe opens Manufacturing with the saved ZIP's layers.
    click(&mut h, "Fabrication menu");
    click(&mut h, "Fabrication");
    let bytes = h.state().fabrication_exports.captured.as_ref().unwrap().1.bytes().to_vec();
    let path = dir.path().join("recipe-on.zip");
    std::fs::write(&path, &bytes).unwrap();
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(path))).unwrap();
    h.run();
    let view = h.state().views.active.id();
    assert_ne!(view, board);
    assert!(h.state().views.active.manufacturing.is_some());
    let inspect = |app: &PcbApp| inspect_pane(app, view);
    for _ in 0..120 {
        h.run();
        if !inspect(h.state())["package"].is_null() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(inspect(h.state())["package"]["filename"], "recipe-on.zip");

    // OFF: running the saved recipe leaves focus on PCB Layout and does not reload Manufacturing.
    let ctx = h.ctx.clone();
    h.state_mut().activate_editor(&ctx, board);
    h.state_mut().preferences.open_manufacturing_after_export = false;
    h.run();
    click(&mut h, "Fabrication menu");
    click(&mut h, "Fabrication");
    let off_path = dir.path().join("recipe-off.zip");
    std::fs::write(&off_path, &bytes).unwrap();
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(off_path))).unwrap();
    h.run();
    assert_eq!(h.state().views.active.id(), board);
    assert!(h.query_by_label("Saved fabrication ZIP").is_some());
    assert_eq!(inspect(h.state())["package"]["filename"], "recipe-on.zip");
}

/// Cancelling a fabrication save or exporting an assembly drawing PDF never opens Manufacturing,
/// even while "Open in Manufacturing after an output run" is on.
#[test]
fn output_setup_viewer_option_ignores_cancelled_exports_and_assembly_drawings() {
    let mut h = board_harness();
    assembly_drawing_board(&mut h, true);
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    let board = h.state().views.active.id();
    let option_label = "Open in Manufacturing after an output run";

    click_tab(&mut h, "Manufacture");
    click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    assert_eq!(h.get_by_label(option_label).accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    click(&mut h, "Generate assembly drawing");
    let (pdf_name, _) = h.state().fabrication_exports.captured_file.clone().expect("assembly drawing PDF captured");
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(pdf_name.into()))).unwrap();
    h.run();
    assert_eq!(h.state().views.active.id(), board);
    assert!(h.state().views.active.manufacturing.is_none());
    assert!(!h.state().views.is_split());
    assert_eq!(h.state().message, None);

    click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    assert_eq!(h.get_by_label(option_label).accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    click(&mut h, "Generate ZIP");
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Cancelled)).unwrap();
    h.run();
    assert_eq!(h.state().views.active.id(), board);
    assert!(h.state().views.active.manufacturing.is_none());
    assert!(!h.state().views.is_split());
    assert_eq!(h.state().message, None);
}

/// A fabrication save that finishes after New Project shows only the notice: the archive belongs
/// to the replaced project, so Manufacturing neither opens nor takes focus, and it is not the
/// new project's latest export. An ordinary edit to the same project during the save still opens
/// Manufacturing.
#[test]
fn a_fabrication_save_finished_after_new_project_does_not_open_manufacturing() {
    let dir = tempfile::tempdir().unwrap();

    // Same project, edited while the save runs: Manufacturing opens.
    let storage = PreferencesStorage::default();
    let mut h = board_with_storage(&storage);
    let board = h.state().views.active.id();
    click_tab(&mut h, "Manufacture");
    click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    click(&mut h, "Generate ZIP");
    let bytes = h.state().fabrication_exports.captured.as_ref().unwrap().1.bytes().to_vec();
    let revision = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            pcbcraft_engine::ADD_VIA,
            &json!({"at":{"x_nm":-2_500_000,"y_nm":-1_000_000},"via_diameter_nm":700_000,"via_drill_nm":356_000,"expected_revision":revision}),
        )
        .unwrap();
    let edited = dir.path().join("edited.zip");
    std::fs::write(&edited, &bytes).unwrap();
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(edited.clone()))).unwrap();
    h.run();
    assert_ne!(h.state().views.active.id(), board);
    assert!(h.state().views.active.manufacturing.is_some());
    assert_eq!(h.state().fabrication_exports.latest(&h.state().session), Some(edited.as_path()));
    drop(h);

    // New Project while the save runs: only the notice appears.
    let storage = PreferencesStorage::default();
    let mut h = board_with_storage(&storage);
    click_tab(&mut h, "Manufacture");
    click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    click(&mut h, "Generate ZIP");
    let bytes = h.state().fabrication_exports.captured.as_ref().unwrap().1.bytes().to_vec();
    let opening = h.state().session.history_root_revision();
    h.state_mut().run("project.new", &json!({"name":"Replacement","create_board":true}));
    h.run();
    assert_eq!(h.state().session.history_root_revision(), opening, "New Project keeps the opening revision");
    let focused = h.state().views.active.id();
    let stale = dir.path().join("stale.zip");
    std::fs::write(&stale, &bytes).unwrap();
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(stale))).unwrap();
    h.run();
    assert_eq!(h.state().views.active.id(), focused);
    assert!(h.state().views.active.manufacturing.is_none());
    assert!(!h.state().views.is_split());
    assert!(h.query_by_label("Saved fabrication ZIP").is_some());
    assert_eq!(h.state().fabrication_exports.latest(&h.state().session), None);
}

/// Start a save before switching to another tool or workspace.
pub(crate) fn pending_canvas_export() -> Harness<'static, PcbApp> {
    let mut h = super::board_tracks::routable();
    queue_canvas_export(&mut h);
    h
}

/// Place the starter resistor footprint and initialize 2-layer board setup so Output Setup can export.
pub(crate) fn prepare_resistor_board_for_export(h: &mut Harness<'_, PcbApp>) {
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::PLACE_FOOTPRINT,
        &json!({"symbol":"symbol-2","definition":"generic-through-hole-2","pin_1_pad":2,"x_nm":0,"y_nm":0,"expected_revision":revision}),
    );
    let revision = h.state().session.revision();
    h.state_mut()
        .session
        .apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":revision}))
        .unwrap();
    h.run();
}

/// Give a configured canvas fixture a closed outline and start its real fabrication save.
pub(crate) fn queue_canvas_export(h: &mut Harness<'_, PcbApp>) {
    let outline = super::board_tracks::layer_named(h, "Board Outline");
    let revision = h.state().session.revision();
    let p = |x: i64, y: i64| json!({"x_nm":x,"y_nm":y});
    h.state_mut().run(
        pcbcraft_engine::ADD_DRAWING,
        &json!({"layer":outline,"closed":true,"expected_revision":revision,"points":[
            p(-40_000_000,-30_000_000),p(40_000_000,-30_000_000),p(40_000_000,30_000_000),p(-40_000_000,30_000_000)
        ]}),
    );
    h.run();
    click_tab(h, "Manufacture");
    click_ribbon(h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    click(h, "Generate ZIP");
    assert!(h.state().fabrication_exports.captured.is_some(), "{:?}", h.state().message);
}

/// Deliver a real ZIP without advancing the frame that decides whether to open it.
fn deliver_canvas_export(h: &mut Harness<'_, PcbApp>, dir: &std::path::Path) {
    let path = dir.join("canvas.zip");
    std::fs::write(&path, h.state().fabrication_exports.captured.as_ref().unwrap().1.bytes()).unwrap();
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(path))).unwrap();
}

/// Deliver the save while a canvas gesture still owns focus.
pub(crate) fn finish_canvas_export(h: &mut Harness<'_, PcbApp>, dir: &std::path::Path) {
    let view = h.state().views.active.id();
    deliver_canvas_export(h, dir);
    h.run_steps(3);
    assert_eq!(h.state().views.active.id(), view);
    assert!(h.state().fabrication_exports.auto_open_pending());
}

/// Review consumes the request once; returning focus to the editor must stick.
pub(crate) fn assert_canvas_review(h: &mut Harness<'_, PcbApp>, editor: ViewId) {
    h.run_steps(3);
    let view = h.state().views.active.id();
    assert_ne!(view, editor);
    assert_eq!(wait_for_pane(h, view, |state| state["reading"] == false)["package"]["filename"], "canvas.zip");
    let ctx = h.ctx.clone();
    h.state_mut().activate_editor(&ctx, editor);
    h.run();
    assert_eq!(h.state().views.active.id(), editor);
}

/// Complete a real archive while Preferences owns focus and leave the modal open.
fn save_during_preferences(h: &mut Harness<'_, PcbApp>, path: &std::path::Path) {
    let board = h.state().views.active.id();
    click_tab(h, "Manufacture");
    click_ribbon(h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    click(h, "Generate ZIP");
    std::fs::write(path, h.state().fabrication_exports.captured.as_ref().unwrap().1.bytes()).unwrap();
    h.state_mut().open_preferences();
    h.run();
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(path.to_owned()))).unwrap();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::Preferences(_)));
    assert_eq!(h.state().views.active.id(), board);
    assert!(!h.state().views.is_split());
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().fabrication_exports.latest(&h.state().session), Some(path));
}

#[test]
fn closing_preferences_opens_the_saved_fabrication_once() {
    let dir = tempfile::tempdir().unwrap();
    let storage = PreferencesStorage::default();
    let mut h = board_with_storage(&storage);
    let board = h.state().views.active.id();
    save_during_preferences(&mut h, &dir.path().join("deferred.zip"));
    click(&mut h, "Cancel");
    h.run();
    let view = h.state().views.active.id();
    assert_ne!(view, board);
    let state = wait_for_pane(&mut h, view, |state| state["reading"] == false);
    assert_eq!(state["package"]["filename"], "deferred.zip");
    let ctx = h.ctx.clone();
    h.state_mut().activate_editor(&ctx, board);
    h.run();
    assert_eq!(h.state().views.active.id(), board, "later frames must not refocus Manufacturing");
}

/// Last export takes precedence even when the theme picker outlives Preferences.
#[test]
fn manual_last_export_prevents_deferred_reload_and_refocus() {
    let dir = tempfile::tempdir().unwrap();
    let storage = PreferencesStorage::default();
    let mut h = board_with_storage(&storage);
    let board = h.state().views.active.id();
    save_during_preferences(&mut h, &dir.path().join("manual.zip"));
    let sender = h.state_mut().theme_import.stand_in(1);
    click(&mut h, "Cancel");
    click(&mut h, "Choose workspace");
    click(&mut h, "Open Manufacturing beside current view");
    let view = h.state().views.active.id();
    assert!(h.state().fabrication_exports.auto_open_pending());
    click(&mut h, "Open the last saved fabrication ZIP");
    let state = wait_for_pane(&mut h, view, |state| state["reading"] == false);
    assert_eq!(state["package"]["filename"], "manual.zip");
    let layer = &state["package"]["layers"][0];
    let visible = !layer["visible"].as_bool().unwrap();
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_window_command(&ctx, "app.set_fabrication_layer", &json!({"view":view.0,"filename":layer["filename"],"visible":visible}))
        .unwrap();
    h.state_mut().activate_editor(&ctx, board);
    sender.send(Ok(None)).unwrap();
    h.run_steps(3);
    assert_eq!(h.state().views.active.id(), board);
    assert!(!h.state().fabrication_exports.auto_open_pending());
    let state = inspect_pane(h.state(), view);
    assert_eq!(state["reading"], false);
    assert_eq!(state["package"]["layers"][0]["visible"], visible);
}

#[test]
fn replacing_the_project_while_preferences_is_open_discards_the_saved_request() {
    let dir = tempfile::tempdir().unwrap();
    let storage = PreferencesStorage::default();
    let mut h = board_with_storage(&storage);
    save_during_preferences(&mut h, &dir.path().join("old.zip"));
    h.state_mut().run("project.new", &json!({"name":"Replacement","create_board":true}));
    click(&mut h, "Cancel");
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().fabrication_exports.latest(&h.state().session), None);
    assert!(h.state().views.active.manufacturing.is_none());
    assert!(!h.state().views.is_split());
}

/// Wait for comparison, project, library, theme, scheme and setup pickers, even after their receiver closes.
#[test]
fn native_pickers_keep_focus_until_dismissed_then_open_the_saved_zip_once() {
    enum Picker {
        Compare,
        ClosedCompare,
        AbandonedProject,
        Library,
        Theme,
        Scheme,
        OpenSetup,
        SaveSetup,
        AbandonedSetup,
    }
    use Picker::*;
    for picker in [Compare, ClosedCompare, AbandonedProject, Library, Theme, Scheme, OpenSetup, SaveSetup, AbandonedSetup] {
        let dir = tempfile::tempdir().unwrap();
        let storage = PreferencesStorage::default();
        let mut h = board_with_storage(&storage);
        let board = h.state().views.active.id();
        let path = dir.path().join("picker.zip");
        click_tab(&mut h, "Manufacture");
        click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
        click(&mut h, "Generate ZIP");
        std::fs::write(&path, h.state().fabrication_exports.captured.as_ref().unwrap().1.bytes()).unwrap();
        let dismiss: Box<dyn FnOnce()> = match picker {
            Compare | ClosedCompare => {
                let ctx = h.ctx.clone();
                let compare = &mut h.state_mut().views.active.board.compare;
                let finish = compare.hold_picker(&ctx);
                let closed = matches!(picker, ClosedCompare);
                if closed {
                    compare.close();
                }
                Box::new(move || assert_eq!(finish(), !closed))
            }
            AbandonedProject => {
                let ctx = h.ctx.clone();
                let app = h.state_mut();
                let finish = app.files.stall_open_picker(&ctx, app.session.revision());
                app.files.abandon(None).unwrap();
                assert!(!app.files.busy());
                Box::new(move || assert!(finish()))
            }
            Library => Box::new(h.state_mut().library_editors.hold_picker()),
            Theme => {
                let sender = h.state_mut().theme_import.stand_in(1);
                Box::new(move || assert!(sender.send(Ok(None)).is_ok()))
            }
            Scheme => {
                let sender = h.state_mut().canvas_scheme_files.stand_in(1);
                Box::new(move || assert!(sender.send(Ok(crate::canvas_scheme_files::Outcome::Cancelled)).is_ok()))
            }
            OpenSetup | SaveSetup | AbandonedSetup => {
                let ctx = h.ctx.clone();
                h.state_mut().place_simulation(&ctx, pcbcraft_chrome::workspace::Placement::Here).unwrap();
                let project = h.state().session.snapshot().unwrap();
                let flow = h.state_mut().views.active.simulation.as_mut().unwrap();
                let finish = flow.hold_setup_picker(&ctx, &project, matches!(picker, SaveSetup));
                if matches!(picker, AbandonedSetup) {
                    // The panel stops polling and drops its receiver before the worker exits.
                    assert!(flow.deactivate());
                    Box::new(move || drop(finish))
                } else {
                    Box::new(finish)
                }
            }
        };
        h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(path))).unwrap();
        h.run_steps(3);
        assert!(matches!(h.state().dialog, Dialog::None));
        assert!(h.state().fabrication_exports.auto_open_pending());
        assert_eq!(h.state().views.active.id(), board);
        assert!(!h.state().views.is_split());
        dismiss();
        h.run_steps(3);
        let view = h.state().views.active.id();
        assert_ne!(view, board);
        assert_eq!(wait_for_pane(&mut h, view, |state| state["reading"] == false)["package"]["filename"], "picker.zip");
        let ctx = h.ctx.clone();
        h.state_mut().activate_editor(&ctx, board);
        h.run();
        assert_eq!(h.state().views.active.id(), board);
    }
}

/// Review waits for QR placement to commit or be cancelled after the dialog closes.
#[test]
fn automatic_review_waits_for_qr_placement_after_the_dialog_closes() {
    for place in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let storage = PreferencesStorage::default();
        let mut h = board_with_storage(&storage);
        let board = h.state().views.active.id();
        let path = dir.path().join("code.zip");
        click_tab(&mut h, "Manufacture");
        click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
        click(&mut h, "Generate ZIP");
        std::fs::write(&path, h.state().fabrication_exports.captured.as_ref().unwrap().1.bytes()).unwrap();
        click_tab(&mut h, "Draw");
        click(&mut h, "Place a QR code on silkscreen");
        let role = egui::accesskit::Role::MultilineTextInput;
        h.get_by_role_and_label(role, "Text").click();
        h.run();
        clear_name(&mut h);
        h.get_by_role_and_label(role, "Text").type_text("A1");
        h.run();
        h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(path))).unwrap();
        h.run_steps(3);
        assert!(matches!(h.state().dialog, Dialog::Code(_)));
        click(&mut h, "Place");
        h.run_steps(3);
        assert!(matches!(h.state().dialog, Dialog::None));
        assert_eq!(h.state().views.active.id(), board);
        assert!(h.state().views.active.board.drawing.source().is_some());
        assert!(!h.state().views.is_split());
        if place {
            let cursor = h.get_by_label("PCB canvas").rect().center();
            click_canvas_at(&mut h, cursor);
        } else {
            h.key_press(Key::Escape);
        }
        h.run();
        let drawings = h.state().session.project().unwrap().boards().next().unwrap().drawings();
        let code = drawings.into_iter().find_map(|drawing| drawing.code);
        assert_eq!(code.map(|code| code.content), place.then(|| "A1".to_owned()));
        let view = h.state().views.active.id();
        assert_ne!(view, board);
        assert_eq!(wait_for_pane(&mut h, view, |state| state["reading"] == false)["package"]["filename"], "code.zip");
        let ctx = h.ctx.clone();
        h.state_mut().activate_editor(&ctx, board);
        h.run();
        assert_eq!(h.state().views.active.id(), board);
    }
}

/// Both compact and expanded catalogs keep the drag until the component lands.
#[test]
fn automatic_review_waits_for_a_catalog_drop() {
    for compact in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut h = pending_canvas_export();
        click(&mut h, "Choose workspace");
        click(&mut h, "Schematic");
        let editor = h.state().views.active.id();
        h.key_press(Key::A);
        h.run();
        if compact {
            click(&mut h, "Dock Parts Catalog");
        }
        h.get_by_label("Capacitor").scroll_to_me();
        h.run();
        let from = h.get_by_label("Capacitor").rect().center();
        let to = h.get_by_label("Schematic canvas").rect().center() + egui::vec2(100., 0.);
        h.drag_at(from);
        h.run();
        h.hover_at(from + egui::vec2(8., 0.));
        h.run();
        h.hover_at(to);
        h.run();
        let parts = h.state().session.project().unwrap().components().count();
        finish_canvas_export(&mut h, dir.path());
        assert_eq!(h.state().parts.open, compact);
        assert!(egui::DragAndDrop::payload::<crate::PartDrag>(&h.ctx).is_some());
        h.drop_at(to);
        assert_canvas_review(&mut h, editor);
        assert_eq!(h.state().session.project().unwrap().components().count(), parts + 1);
        // One edit: the part, with the wire to a pin that it landed on.
        h.state_mut().run("edit.undo", &json!({}));
        assert_eq!(h.state().session.project().unwrap().components().count(), parts);
    }
}

/// The first character must reach a pristine field before the save can switch panes.
#[test]
fn automatic_review_preserves_first_pair_keystroke_on_save() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = pending_canvas_export();
    let editor = h.state().views.active.id();
    h.state_mut().start_route_pair();
    h.run();
    h.get_by_label("Differential pair track width").focus();
    h.run();
    assert!(!h.state().views.active.board.tracks.has_pending_edit());
    h.input_mut().events.push(egui::Event::Text("7".into()));
    finish_canvas_export(&mut h, dir.path());
    assert!(h.state().views.active.board.tracks.pair.edited[0]);
    h.state_mut().views.active.board.tracks.cancel();
    assert_canvas_review(&mut h, editor);
}

/// Dispatch Delete to the selected copper before opening the saved archive once.
#[test]
fn automatic_review_preserves_delete_on_save() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = pending_canvas_export();
    let editor = h.state().views.active.id();
    let top = h.state().views.active.board.active_layer.clone().unwrap();
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_TRACKS,
        &json!({"layer":top,"width_nm":250_000,"points":[{"x_nm":0,"y_nm":2_540_000},{"x_nm":7_620_000,"y_nm":2_540_000}],"expected_revision":revision}),
    );
    h.run();
    let id = super::board_tracks::tracks(&h)[0].id;
    h.state_mut().views.active.board.tracks.selected.insert(id);
    h.key_press(Key::Delete);
    deliver_canvas_export(&mut h, dir.path());
    assert_canvas_review(&mut h, editor);
    assert!(super::board_tracks::tracks(&h).is_empty());
}

/// An outstanding menu Paste retains its destination until the empty response releases it.
#[test]
fn automatic_review_waits_for_clipboard_response() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = pending_canvas_export();
    let editor = h.state().views.active.id();
    let ctx = h.ctx.clone();
    h.state_mut().request_clipboard(&ctx, false);
    finish_canvas_export(&mut h, dir.path());
    assert!(h.state().clipboard_request.is_some());
    h.input_mut().events.push(egui::Event::Paste(String::new()));
    assert_canvas_review(&mut h, editor);
    assert!(h.state().clipboard_request.is_none());
}

/// A pristine inspector is idle; an unapplied symbol Value survives completion until Apply.
#[test]
fn automatic_review_waits_for_schematic_properties() {
    let dir = tempfile::tempdir().unwrap();
    let storage = PreferencesStorage::default();
    let mut h = board_with_storage(&storage);
    click_tab(&mut h, "Manufacture");
    click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    click(&mut h, "Generate ZIP");
    click(&mut h, "Choose workspace");
    click(&mut h, "Schematic");
    let editor = h.state().views.active.id();
    h.state_mut().properties_open = true;
    h.state_mut().select(pcbcraft_engine::selection::Selection::one_symbol("symbol-2".into()));
    h.run();
    assert!(!h.state().views.active.has_pending_input(&h.state().session));
    h.get_by_label("Value").click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
    h.get_by_label("Value").type_text("4.7k");
    h.run();
    finish_canvas_export(&mut h, dir.path());
    assert_eq!(h.get_by_label("Value").value().as_deref(), Some("4.7k"));
    click(&mut h, "Apply changes");
    assert_canvas_review(&mut h, editor);
    assert_eq!(h.state().session.inspect()["project"]["schematic"]["symbols"][0]["value"], "4.7k");
}

/// Switching tabs expires a dirty Value. Review must open once without repainting the hidden inspector.
#[test]
fn automatic_review_ignores_expired_properties_in_a_hidden_tab() {
    let dir = tempfile::tempdir().unwrap();
    let storage = PreferencesStorage::default();
    let mut h = board_with_storage(&storage);
    click(&mut h, "Choose workspace");
    click(&mut h, "Schematic");
    let schematic = h.state().views.active.id();
    h.state_mut().properties_open = true;
    h.state_mut().select(pcbcraft_engine::selection::Selection::one_symbol("symbol-2".into()));
    h.run();
    h.get_by_label("Value").click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
    h.get_by_label("Value").type_text("4.7k");
    h.run();
    assert!(h.state().views.active.has_pending_input(&h.state().session));
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    let board = h.state().views.active.id();
    assert_ne!(board, schematic);
    assert!(h.state().views.view(schematic).is_some());
    click_tab(&mut h, "Manufacture");
    click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    click(&mut h, "Generate ZIP");
    deliver_canvas_export(&mut h, dir.path());
    assert_canvas_review(&mut h, board);
}

/// Focus alone is idle, but review must wait for changed radius text to commit before cancelling Track.
#[test]
fn automatic_review_waits_for_changed_track_radius() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = pending_canvas_export();
    let editor = h.state().views.active.id();
    click(&mut h, "Layout");
    click(&mut h, "Route tracks on the active copper layer");
    h.get_by_label("Track corner radius").focus();
    h.run();
    assert!(!h.state().views.active.board.tracks.has_pending_edit());
    clear_name(&mut h);
    h.get_by_label("Track corner radius").type_text("0.425 mm");
    h.run();
    finish_canvas_export(&mut h, dir.path());
    h.key_press(Key::Enter);
    assert_canvas_review(&mut h, editor);
    assert_eq!(h.state().views.active.board.tracks.corner_radius.requested(), Some(425_000));
}

/// Turning Split off remembers the review pane; a save should restore that exact pane.
#[test]
fn automatic_review_reuses_parked_manufacturing() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = pending_canvas_export();
    let ctx = h.ctx.clone();
    let editor = h.state().views.active.id();
    h.state_mut().place_manufacturing(&ctx, pcbcraft_chrome::workspace::Placement::Beside).unwrap();
    let pane = h.state().views.active.id();
    let host = h.state().views.host;
    let original = h.state().views.hosts[&host].layout.views();
    h.state_mut().activate_editor(&ctx, editor);
    h.state_mut().split_editors(&ctx, false);
    assert!(h.state().views.owner(pane).is_none());
    deliver_canvas_export(&mut h, dir.path());
    h.run_steps(3);
    assert_eq!(h.state().views.active.id(), pane);
    assert_eq!(h.state().views.hosts[&host].layout.views(), original);
    assert_eq!(h.state().views.hosts[&host].layout.visible_views().len(), 2);
    assert_canvas_review(&mut h, editor);
}

/// Pair can own uncommitted ribbon text before the first pad. Enter must apply it
/// before review disarms the tool; explicit cancellation must not resurrect it.
#[test]
fn automatic_review_waits_for_pair_size_edits_before_pickup() {
    use crate::board_tracks::pair::Size;
    for (index, size, label) in [(0, Size::Width, "Differential pair track width"), (1, Size::Gap, "Differential pair gap")] {
        for cancel in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let mut h = pending_canvas_export();
            let editor = h.state().views.active.id();
            h.state_mut().start_route_pair();
            h.run();
            h.get_by_label(label).focus();
            h.run();
            let focus = h.ctx.memory(|memory| memory.focused()).expect("pair size field has focus");
            let pair = &h.state().views.active.board.tracks.pair;
            assert!(pair.tool && !pair.routing() && pair.editing[index]);
            assert!(!h.state().views.active.board.tracks.has_pending_edit(), "focus alone is idle");
            clear_name(&mut h);
            h.get_by_label(label).type_text("0.425 mm");
            h.run();
            finish_canvas_export(&mut h, dir.path());
            assert_eq!(h.ctx.memory(|memory| memory.focused()), Some(focus));
            let pair = &h.state().views.active.board.tracks.pair;
            assert!(pair.tool && !pair.routing() && pair.editing[index] && pair.edited[index]);
            assert_eq!(pair.text[index], "0.425 mm");
            assert_eq!(pair.chosen(size), None);
            if cancel {
                h.state_mut().views.active.board.tracks.cancel();
            } else {
                h.key_press(Key::Enter);
            }
            assert_canvas_review(&mut h, editor);
            assert_eq!(h.state().views.active.board.tracks.pair.chosen(size), (!cancel).then_some(425_000));
            assert!(!h.state().fabrication_exports.auto_open_pending());
        }
    }
}

/// An old edit on one field and focus on the other are not a pending edit.
#[test]
fn automatic_review_opens_with_an_idle_pair_tool() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = pending_canvas_export();
    let editor = h.state().views.active.id();
    h.state_mut().start_route_pair();
    h.run();
    let width = "Differential pair track width";
    h.get_by_label(width).focus();
    h.run();
    clear_name(&mut h);
    h.get_by_label(width).type_text("0.425 mm");
    h.run();
    h.get_by_label("Differential pair gap").focus();
    h.run();
    let pair = &h.state().views.active.board.tracks.pair;
    assert!(pair.tool && pair.edited[0] && pair.editing[1] && !pair.edited[1]);
    assert_eq!(pair.chosen(crate::board_tracks::pair::Size::Width), Some(425_000));
    deliver_canvas_export(&mut h, dir.path());
    assert_canvas_review(&mut h, editor);
}

#[test]
fn automatic_review_waits_for_a_typed_inline_reference_to_commit() {
    let dir = tempfile::tempdir().unwrap();
    let storage = PreferencesStorage::default();
    let mut h = board_with_storage(&storage);
    let path = dir.path().join("inline.zip");
    click_tab(&mut h, "Manufacture");
    click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    click(&mut h, "Generate ZIP");
    std::fs::write(&path, h.state().fabrication_exports.captured.as_ref().unwrap().1.bytes()).unwrap();
    click(&mut h, "Choose workspace");
    click(&mut h, "Schematic");
    let schematic = h.state().views.active.id();
    let source = h.state().views.active.input(&h.state().session).unwrap();
    h.state_mut().begin_inline_text(source, crate::inline_text::Target::Symbol { symbol: "symbol-2".into(), field: "reference".into() });
    h.run();
    clear_name(&mut h);
    h.get_by_label("Edit Reference").type_text("R42");
    h.run();
    let focus = h.ctx.memory(|memory| memory.focused()).expect("inline draft has focus");
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(path))).unwrap();
    h.run_steps(3);
    assert_eq!(h.ctx.memory(|memory| memory.focused()), Some(focus));
    assert!(h.state().views.editing_text());
    assert_eq!(h.state().views.active.id(), schematic);
    assert!(!h.state().views.is_split());
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state().session.project().unwrap().components().next().unwrap().reference(), "R42");
    let view = h.state().views.active.id();
    assert_ne!(view, schematic);
    assert_eq!(wait_for_pane(&mut h, view, |state| state["reading"] == false)["package"]["filename"], "inline.zip");
    let ctx = h.ctx.clone();
    h.state_mut().activate_editor(&ctx, schematic);
    h.run();
    assert_eq!(h.state().views.active.id(), schematic);
}

#[test]
fn modal_catalog_keeps_search_focus_until_it_becomes_compact() {
    let dir = tempfile::tempdir().unwrap();
    let storage = PreferencesStorage::default();
    let mut h = board_with_storage(&storage);
    let path = dir.path().join("catalog.zip");
    click_tab(&mut h, "Manufacture");
    click_ribbon(&mut h, "Configure fabrication outputs", "Fabrication", "Output Setup");
    click(&mut h, "Generate ZIP");
    std::fs::write(&path, h.state().fabrication_exports.captured.as_ref().unwrap().1.bytes()).unwrap();
    click(&mut h, "Choose workspace");
    click(&mut h, "Schematic");
    h.key_press(egui::Key::A);
    h.run_steps(4);
    let schematic = h.state().views.active.id();
    let focus = h.ctx.memory(|memory| memory.focused()).expect("catalog search has focus");
    assert!(h.state().parts.is_modal());
    assert!(matches!(h.state().dialog, Dialog::None));
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(path))).unwrap();
    h.run();
    assert_eq!(h.ctx.memory(|memory| memory.focused()), Some(focus));
    assert_eq!(h.state().views.active.id(), schematic);
    assert!(!h.state().views.is_split());
    let ctx = h.ctx.clone();
    h.state_mut().parts.set_compact(&ctx, true);
    h.run();
    let view = h.state().views.active.id();
    assert_ne!(view, schematic);
    assert_eq!(wait_for_pane(&mut h, view, |state| state["reading"] == false)["package"]["filename"], "catalog.zip");
    h.state_mut().activate_editor(&ctx, schematic);
    h.run();
    assert_eq!(h.state().views.active.id(), schematic);
}

/// Queue another save of the captured board with automatic review disabled.
fn queue_off_save(h: &mut Harness<'_, PcbApp>) {
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let source = crate::board_outputs::Source {
        board: app.session.project().unwrap().board_target().unwrap(),
        opening: app.session.history_root_revision(),
        kind: crate::board_outputs::Kind::Fabrication,
    };
    let (name, archive) = app.fabrication_exports.captured.clone().unwrap();
    app.fabrication_exports.start(&ctx, source, name, archive, None, false).unwrap();
}

/// Cancelling the second save releases the first review; replacing the ZIP with review off discards it.
#[test]
fn pending_save_defers_review_until_replacement_or_cancellation() {
    use crate::board_outputs::Outcome;
    for cancel in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let storage = PreferencesStorage::default();
        let mut h = board_with_storage(&storage);
        let board = h.state().views.active.id();
        let path = dir.path().join("pending.zip");
        save_during_preferences(&mut h, &path);
        h.state_mut().dialog = Dialog::None;
        queue_off_save(&mut h);
        h.run();
        assert!(h.state().fabrication_exports.busy());
        assert_eq!(h.state().views.active.id(), board);
        assert!(!h.state().views.is_split());
        let outcome = if cancel { Outcome::Cancelled } else { Outcome::Saved(path) };
        h.state_mut().fabrication_exports.complete_captured(Ok(outcome)).unwrap();
        h.run();
        if cancel {
            let view = h.state().views.active.id();
            assert_eq!(wait_for_pane(&mut h, view, |state| state["reading"] == false)["package"]["filename"], "pending.zip");
        } else {
            assert_eq!(h.state().views.active.id(), board);
            assert!(!h.state().views.is_split());
            assert!(h.query_by_label("Saved fabrication ZIP").is_some());
        }
    }
}

/// Hold delivery across New Project or a reopen with the pane and its previous package still live.
/// An expired save remains automatic; a manual read is independent of the project.
#[test]
fn project_switch_discards_automatic_package_and_error_but_not_manual_reads() {
    use crate::board_outputs::Outcome;
    enum Read {
        Success,
        Failure,
        SupersededFailure,
        SameBoardReopened,
        SameTickOpen,
        Manual,
    }
    use Read::*;
    for read in [Success, Failure, SupersededFailure, SameBoardReopened, SameTickOpen, Manual] {
        let dir = tempfile::tempdir().unwrap();
        let mut h = pending_canvas_export();
        let ctx = h.ctx.clone();
        let board = h.state().views.active.id();
        let previous = dir.path().join("previous.zip");
        let next = dir.path().join("next.zip");
        std::fs::write(&previous, h.state().fabrication_exports.captured.as_ref().unwrap().1.bytes()).unwrap();
        if matches!(read, Failure | SupersededFailure) {
            std::fs::create_dir(&next).unwrap();
        } else {
            std::fs::copy(&previous, &next).unwrap();
        }
        h.state_mut().place_manufacturing(&ctx, pcbcraft_chrome::workspace::Placement::Beside).unwrap();
        let view = h.state().views.active.id();
        open_package(&mut h, view, &previous);
        let app = h.state_mut();
        if matches!(read, Manual) {
            app.fabrication_exports.complete_captured(Ok(Outcome::Cancelled)).unwrap();
            app.fabrication_exports.poll().unwrap();
            app.open_fabrication_package(&ctx, view, Some(next.clone())).unwrap();
        } else {
            app.fabrication_exports.complete_captured(Ok(Outcome::Saved(next.clone()))).unwrap();
            app.fabrication_exports.poll().unwrap();
            app.open_saved_fabrication_when_ready(&ctx);
        }
        assert_eq!(inspect_pane(app, view)["reading"], true);
        if matches!(read, SupersededFailure) {
            queue_off_save(&mut h);
            h.state_mut().fabrication_exports.complete_captured(Ok(Outcome::Saved(next))).unwrap();
            h.state_mut().fabrication_exports.poll().unwrap();
        }
        // No frame (and therefore no reader poll) between dispatch and replacement.
        let app = h.state_mut();
        app.activate_editor(&ctx, board);
        if matches!(read, SameTickOpen) {
            // Both workers have succeeded before a single tick can poll either one.
            let incoming = dir.path().join("incoming");
            let mut source = pcbcraft_engine::Session::default();
            source.apply("project.new", &json!({"name":"Incoming","create_board":true})).unwrap();
            let docs = pcbcraft_engine::persistence::encode_documents(source.snapshot().unwrap()).unwrap();
            pcbcraft_storage::save(&incoming, None, &docs, &mut |_| Ok(())).unwrap();
            app.files.open_path_for_test(&incoming.join("project.json"), app.session.revision());
            app.manufacturing_files.wait_for_ready_read().unwrap();
            app.project_file_tick(&ctx);
            assert_eq!(app.session.project().unwrap().name, "Incoming");
            let state = inspect_pane(app, view);
            assert_eq!(state["reading"], false);
            assert_eq!(state["package"]["filename"], "previous.zip");
            assert!(app.fabrication_exports.latest(&app.session).is_none());
            continue;
        }
        if matches!(read, SameBoardReopened) {
            app.session.open_snapshot(app.session.snapshot().unwrap());
            app.views.bind_opened_project(&app.session);
        } else {
            app.run("project.new", &json!({"name":"Replacement","create_board":true}));
            assert_eq!(app.session.project().unwrap().name, "Replacement");
        }
        app.message = Some("Replacement status".into());
        assert_eq!(inspect_pane(app, view)["reading"], true);
        let state = wait_for_pane(&mut h, view, |state| state["reading"] == false);
        assert_eq!(state["reading"], false);
        assert_eq!(state["package"]["filename"], if matches!(read, Manual) { "next.zip" } else { "previous.zip" });
        assert!(state["error"].is_null());
        assert_eq!(h.state().message.as_deref(), Some("Replacement status"));
    }
}

/// Delivery checks the project opening and board identity, not the edit revision.
#[test]
fn automatic_package_read_survives_an_edit_after_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let storage = PreferencesStorage::default();
    let mut h = board_with_storage(&storage);
    save_during_preferences(&mut h, &dir.path().join("edited.zip"));
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.dialog = Dialog::None;
    app.open_saved_fabrication_when_ready(&ctx);
    let view = app.views.active.id();
    assert_eq!(inspect_pane(app, view)["reading"], true);
    let revision = app.session.revision();
    app.session
        .apply(
            pcbcraft_engine::ADD_VIA,
            &json!({"at":{"x_nm":-2_500_000,"y_nm":-1_000_000},"via_diameter_nm":700_000,"via_drill_nm":356_000,"expected_revision":revision}),
        )
        .unwrap();
    let state = wait_for_pane(&mut h, view, |state| state["reading"] == false);
    assert_eq!(state["package"]["filename"], "edited.zip");
}

/// Reproduce a late reader deterministically by replacing the destination after the
/// ON save but before the worker can open it. The replacement is itself a valid ZIP.
#[test]
fn automatic_read_ignores_another_runs_archive_at_the_same_path() {
    let dir = tempfile::tempdir().unwrap();
    let storage = PreferencesStorage::default();
    let mut h = board_with_storage(&storage);
    let path = dir.path().join("same.zip");
    save_during_preferences(&mut h, &path);
    let revision = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            pcbcraft_engine::ADD_VIA,
            &json!({"at":{"x_nm":-2_500_000,"y_nm":-1_000_000},"via_diameter_nm":700_000,"via_drill_nm":356_000,"expected_revision":revision}),
        )
        .unwrap();
    let replacement = export_package(&mut h, &path);
    assert_ne!(replacement, h.state().fabrication_exports.captured.as_ref().unwrap().1.bytes());
    pcbcraft_engine::board::fabrication::review::Package::read(&replacement).unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().dialog = Dialog::None;
    h.state_mut().open_saved_fabrication_when_ready(&ctx);
    let view = h.state().views.active.id();
    assert_eq!(inspect_pane(h.state(), view)["reading"], true);
    let state = wait_for_pane(&mut h, view, |state| state["reading"] == false);
    assert!(state["package"].is_null());
    assert!(state["error"].is_null());
}

#[test]
fn superseded_read_failure_stays_in_its_pane_after_a_same_path_off_save() {
    let dir = tempfile::tempdir().unwrap();
    let storage = PreferencesStorage::default();
    let mut h = board_with_storage(&storage);
    let path = dir.path().join("same.zip");
    save_during_preferences(&mut h, &path);
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().dialog = Dialog::None;
    // Start the reader but do not poll it until the next save is ready to deliver.
    h.state_mut().open_saved_fabrication_when_ready(&ctx);
    let view = h.state().views.active.id();
    assert_eq!(inspect_pane(h.state(), view)["reading"], true);
    queue_off_save(&mut h);
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(path.clone()))).unwrap();
    h.run();
    let state = wait_for_pane(&mut h, view, |state| state["reading"] == false);
    assert_eq!(state["error"], "Choose a regular fabrication ZIP file.");
    assert!(h.get_by_label("Saved fabrication ZIP").rect().top() > 900. - 48.);
    queue_off_save(&mut h);
    h.state_mut().message = Some("Unrelated error".into());
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(path))).unwrap();
    h.run();
    assert!(h.query_by_label("Unrelated error").is_some());
}

#[test]
fn automatic_open_failure_shows_both_results_in_the_status_bar() {
    let dir = tempfile::tempdir().unwrap();
    let storage = PreferencesStorage::default();
    let mut h = board_with_storage(&storage);
    let path = dir.path().join("replaced.zip");
    save_during_preferences(&mut h, &path);
    // A directory replacing the saved ZIP gives a deterministic native reader error.
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    click(&mut h, "Cancel");
    h.run();
    let view = h.state().views.active.id();
    let state = wait_for_pane(&mut h, view, |state| state["reading"] == false);
    assert_eq!(state["reading"], false);
    let status = h.get_by_label("Saved fabrication ZIP. Manufacturing could not open it: Choose a regular fabrication ZIP file.").rect();
    assert!(status.top() > 900. - 48., "expected the combined message in the bottom status bar: {status:?}");
    queue_off_save(&mut h);
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(path))).unwrap();
    h.run();
    assert!(h.get_by_label("Saved fabrication ZIP").rect().top() > 900. - 48.);
    assert_eq!(inspect_pane(h.state(), view)["reading"], false);
    assert_eq!(h.state().message, None);
}
