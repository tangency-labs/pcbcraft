use super::{assembly_export::live_click, *};
use pcbcraft_engine::{PLACE_SYMBOL, no_connect, persistence::encode_documents};

/// Original multi-pin connector exercises several unused terminals at desktop and compact sizes.
fn editor(width: f32, dark: bool) -> Harness<'static, PcbApp> {
    let mut app = PcbApp::default();
    app.preferences.theme = if dark { crate::ThemeChoice::Dark } else { crate::ThemeChoice::Light };
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    app.run(PLACE_SYMBOL, &json!({"definition":"header-4","x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}));
    for view in app.views.all_mut() {
        view.filters_open = false;
    }
    let mut h = Harness::builder().with_size(egui::vec2(width, 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h
}

/// Resolve each click from the current real canvas camera rather than assuming screen geometry.
fn pin(h: &Harness<'_, PcbApp>, index: usize) -> egui::Pos2 {
    let p = h.state().session.project().unwrap();
    let canvas = h.get_by_label("Schematic canvas").rect();
    h.state().views.active.camera.screen(p.symbols()[0].pins()[index], canvas)
}

/// Q and the shared context menu edit one logical pin, with real marks, no-op and history behavior.
#[test]
fn no_connect_pin_actions_and_history_work_in_both_themes_and_widths() {
    for (width, dark) in [(1400., true), (1400., false), (700., true), (700., false)] {
        let mut h = editor(width, dark);
        for index in 0..3 {
            let at = pin(&h, index);
            h.hover_at(at);
            h.key_press(Key::Q);
            h.run();
            h.get_by_label(&format!("No connect J1 pin {}", index + 1));
        }
        let marked = h.state().session.snapshot().unwrap();
        assert_eq!(marked.check_no_connects(h.state().session.revision()).markers.len(), 3);
        let revision = h.state().session.revision();
        let at = pin(&h, 0);
        h.hover_at(at);
        h.key_press(Key::Q);
        h.run();
        assert_eq!(h.state().session.revision(), revision);
        assert!(Arc::ptr_eq(&marked, &h.state().session.snapshot().unwrap()));
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
            h.run();
        }
        click(&mut h, "Delete");
        assert!(h.query_by_label("No connect J1 pin 1").is_none());
        h.get_by_label("No connect J1 pin 2");
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        h.get_by_label("No connect J1 pin 1");
        h.state_mut().run("edit.redo", &json!({}));
        h.run();
        assert!(h.query_by_label("No connect J1 pin 1").is_none());
    }
}

/// Explicit marking cannot create free flags; cancelling leaves exact project bytes and history.
#[test]
fn no_connect_tool_cancel_and_empty_space_are_inert() {
    let mut h = editor(1400., true);
    let before = h.state().session.snapshot().unwrap();
    let bytes = encode_documents(before.clone()).unwrap();
    click(&mut h, "Mark unused pins or wire ends (Q)");
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::NoConnect { .. })));
    let canvas = h.get_by_label("Schematic canvas").rect();
    click_canvas_at(&mut h, canvas.right_bottom() - egui::vec2(30., 30.));
    h.key_press(Key::Escape);
    h.run();
    assert!(h.state().views.active.schematic.tool.is_none());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
}

/// The repeated ribbon tool authors visible marks on actual pin clicks, then remains armed
/// for the next pin. The Q shortcut must not be required to finish the toolbar interaction.
#[test]
fn no_connect_ribbon_tool_marks_clicked_pins_repeatedly() {
    for (width, dark) in [(1400., true), (700., false)] {
        let mut h = editor(width, dark);
        click(&mut h, "Mark unused pins or wire ends (Q)");
        for index in 0..3 {
            let at = pin(&h, index);
            click_canvas_at(&mut h, at);
            assert!(h.state().message.is_none(), "{:?}", h.state().message);
            h.get_by_label(&format!("No connect J1 pin {}", index + 1));
            assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::NoConnect { .. })));
            h.hover_at(at);
            h.run();
            assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::None);
        }
        assert_eq!(h.state().session.project().unwrap().check_no_connects(h.state().session.revision()).total_markers, 3);
    }
}

/// The no-connect glyph replaces the system arrow with its cross centered on the click point,
/// including exact pin snaps. Moving or canceling it leaves the authored document untouched.
#[test]
fn no_connect_tool_shows_a_cursor_before_finding_a_pin() {
    let mut h = editor(1400., true);
    let before = h.state().session.snapshot().unwrap();
    click(&mut h, "Mark unused pins or wire ends (Q)");
    let canvas = h.get_by_label("Schematic canvas").rect();
    let terminal = pin(&h, 0);
    for (pointer, target) in [
        (canvas.center() + egui::vec2(100., 80.), canvas.center() + egui::vec2(100., 80.)),
        (canvas.right_bottom() - egui::vec2(10., 10.), canvas.right_bottom() - egui::vec2(10., 10.)),
        (terminal + egui::vec2(3., 2.), terminal),
    ] {
        h.hover_at(pointer);
        h.run();
        let lines = h
            .output()
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::LineSegment { points, stroke }
                    if stroke.color == Tokens::drawing().accent && points.iter().all(|point| point.distance(pointer) < 90.) =>
                {
                    Some(*points)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(lines.len(), 2, "the armed cursor is a cross centered on its attachment point");
        let bounds = lines.iter().fold(egui::Rect::NOTHING, |bounds, points| bounds.union(egui::Rect::from_two_pos(points[0], points[1])));
        assert!(bounds.width() >= 32. && bounds.height() >= 32., "the cursor must remain legible");
        let diagonals = lines.iter().filter(|points| (points[1].x - points[0].x).abs() > 1. && (points[1].y - points[0].y).abs() > 1.);
        assert_eq!(diagonals.clone().count(), 2);
        for points in diagonals {
            assert!(points[0].lerp(points[1], 0.5).distance(target) < 0.1, "the cross must mark the click point");
        }
        assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::None);
    }
    h.hover_at(canvas.center() + egui::vec2(100., 80.));
    h.key_press(Key::Escape);
    h.run();
    assert_ne!(h.output().platform_output.cursor_icon, egui::CursorIcon::None);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.project().unwrap().check_no_connects(h.state().session.revision()).total_markers, 0);
}

/// Read-only report navigation and deliberate removal use stable addresses, and a stale
/// captured view action cannot mark a changed document.
#[test]
fn no_connect_report_and_stale_actions_keep_revision_authority() {
    let mut h = editor(1400., true);
    let at = pin(&h, 0);
    h.hover_at(at);
    h.key_press(Key::Q);
    h.run();
    let before = h.state().session.snapshot().unwrap();
    h.state_mut().run_erc();
    h.run();
    h.get_by_label("Electrical rules check");
    click(&mut h, "Show J1 pin 1");
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    let source = h.state().views.active.input(&h.state().session).unwrap();
    let p = h.state().session.project().unwrap();
    let target = p.no_connect_target(p.symbols()[0].terminals()[1]).unwrap();
    h.state_mut().run("project.rename", &json!({"name":"Changed"}));
    let changed = h.state().session.snapshot().unwrap();
    h.state_mut().view_click(source, Click::NoConnect(target.into(), true));
    h.run();
    assert!(Arc::ptr_eq(&changed, &h.state().session.snapshot().unwrap()));
    let report = h.state_mut().session.execute(no_connect::CHECK, &json!({})).unwrap();
    assert_eq!(report["no_connect_check"]["markers"].as_array().unwrap().len(), 1);
}

/// Mark geometry follows a real Grab/rotate preview, and cancelling restores both the drawn
/// endpoint and exact authored bytes without creating an extra marker transform record.
#[test]
fn no_connect_marks_follow_cancelled_grab_and_rotation_preview() {
    let mut h = editor(1400., true);
    let at = pin(&h, 0);
    h.hover_at(at);
    h.key_press(Key::Q);
    h.run();
    let before = h.state().session.snapshot().unwrap();
    let bytes = encode_documents(before.clone()).unwrap();
    let marker = h.get_by_label("No connect J1 pin 1").rect().center();
    let canvas = h.get_by_label("Schematic canvas").rect();
    let center = h.state().views.active.camera.screen(before.symbols()[0].position, canvas);
    h.hover_at(center);
    h.key_press(Key::G);
    h.run();
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Move { .. })));
    h.hover_at(center + egui::vec2(100., 60.));
    h.key_press(Key::R);
    h.run();
    assert_ne!(h.get_by_label("No connect J1 pin 1").rect().center(), marker);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(h.get_by_label("No connect J1 pin 1").rect().center(), marker);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
}

/// Real X/Y shortcuts carry the drawn cross to the same logical pin at every quarter turn;
/// Undo/Redo restores the mark position, and Q can still pick the mirrored pin without edits.
#[test]
fn no_connect_marks_follow_mirror_shortcuts_and_remain_pickable() {
    for turn in 0..4 {
        for key in [Key::X, Key::Y] {
            let mut h = editor(1400., true);
            let symbol = h.state().session.project().unwrap().symbols()[0].id();
            let revision = h.state().session.revision();
            h.state_mut().run(pcbcraft_engine::SET_SYMBOL_FIELDS, &json!({"symbol":symbol,"rotation":turn*90,"expected_revision":revision}));
            h.run();
            h.hover_at(pin(&h, 0));
            h.key_press(Key::Q);
            h.run();
            let before = h.state().session.snapshot().unwrap();
            let terminal = before.symbols()[0].terminals()[0];
            let target = before.no_connect_target(terminal).unwrap();
            let marker = h.get_by_label("No connect J1 pin 1").rect().center();
            let canvas = h.get_by_label("Schematic canvas").rect();
            let center = h.state().views.active.camera.screen(before.symbols()[0].position, canvas);
            h.hover_at(center);
            h.key_press(key);
            h.run();
            assert!(h.state().message.is_none(), "{:?}", h.state().message);
            assert!(h.state().session.project().unwrap().symbols()[0].is_mirrored());
            let mirrored = h.get_by_label("No connect J1 pin 1").rect().center();
            assert!(mirrored.distance(pin(&h, 0)) < 0.1);
            let report = h.state().session.project().unwrap().check_no_connects(h.state().session.revision());
            assert_eq!(report.markers[0].target, target);

            h.state_mut().run("edit.undo", &json!({}));
            h.run();
            assert_eq!(h.get_by_label("No connect J1 pin 1").rect().center(), marker);
            h.state_mut().run("edit.redo", &json!({}));
            h.run();
            assert_eq!(h.get_by_label("No connect J1 pin 1").rect().center(), mirrored);
            let snapshot = h.state().session.snapshot().unwrap();
            let revision = h.state().session.revision();
            h.hover_at(pin(&h, 0));
            h.key_press(Key::Q);
            h.run();
            assert_eq!(h.state().session.revision(), revision);
            assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
        }
    }
}

/// A supply pin repeated on separate sheets has one logical conflict color. Bare repeated
/// appearances stay normal; wiring either appearance colors both crosses as errors.
#[test]
fn no_connect_shared_terminal_color_matches_the_report_on_every_sheet() {
    let mut h = editor(1400., true);
    h.state_mut().run("project.new", &json!({}));
    h.state_mut().run(
        pcbcraft_engine::library::sources::LOAD,
        &json!({"source":"units","documents":{
            "library.json":include_str!("../../../../examples/native-parts/library.json"),
            "symbols/dual.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
        }}),
    );
    let definition = h.state().session.libraries().latest_symbol("parts-demo", "dual-amplifier").unwrap();
    let revision = h.state().session.revision();
    h.state_mut().place_catalog_symbol(&definition, json!({"x_nm":0,"y_nm":0,"expected_revision":revision}));
    let first = h.state().session.project().unwrap().symbols()[0].clone();
    let root = h.state().session.project().unwrap().sheet_target();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::sheets::CREATE_SHEET, &json!({"name":"Second","expected_revision":revision}));
    let second = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::PLACE_UNIT,
        &json!({"sheet":second.id(),"component":first.component_id(),"unit":"b","x_nm":0,"y_nm":0,"expected_revision":revision}),
    );
    let revision = h.state().session.revision();
    h.state_mut().run(no_connect::SET, &json!({"target":{"part":first.component_id(),"terminal":"3"},"marked":true,"expected_revision":revision}));
    for connected in [false, true] {
        if connected {
            let revision = h.state().session.revision();
            h.state_mut()
                .run(no_connect::SET, &json!({"target":{"part":first.component_id(),"terminal":"3"},"marked":false,"expected_revision":revision}));
            let p = h.state().session.project().unwrap().for_sheet(second).unwrap();
            let terminal = p.symbols()[0].terminals().into_iter().find(|pin| pin.number() == "3").unwrap();
            let at = p.terminal_position(terminal).unwrap();
            let revision = h.state().session.revision();
            h.state_mut().run(
                pcbcraft_engine::DRAW_WIRE,
                &json!({"sheet":second.id(),"from":terminal.inspect(),"to":{"x_nm":at.x_nm+12_700_000,"y_nm":at.y_nm},"bends":[],"expected_revision":revision}),
            );
            let revision = h.state().session.revision();
            h.state_mut()
                .run(no_connect::SET, &json!({"target":{"part":first.component_id(),"terminal":"3"},"marked":true,"expected_revision":revision}));
        }
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
        for sheet in [root, second] {
            let app = h.state_mut();
            app.views.active.open_document(crate::editor_view::DocumentTarget::Sheet(sheet), &app.session);
            h.run();
            let center = h.get_by_label("No connect U1 pin 3").rect().center();
            let expected = if connected { Tokens::get().error } else { Tokens::get().schematic_no_connect };
            let crosses = h
                .output()
                .shapes
                .iter()
                .filter(|shape| {
                    matches!(&shape.shape, egui::Shape::LineSegment { points, stroke }
                    if stroke.width == 2. && stroke.color == expected && points[0].lerp(points[1], 0.5).distance(center) < 0.1)
                })
                .count();
            assert_eq!(crosses, 2, "connected={connected}, sheet={sheet:?}");
            let report = h.state().session.project().unwrap().check_no_connects(h.state().session.revision());
            assert_eq!(report.markers[0].issues.contains(&"no_connect_connected"), connected);
        }
    }
}

/// Clicking the visible pin lead snaps to its terminal at every mirrored/rotated pose, rather
/// than requiring a click on an invisible six-point target at the end of the lead.
#[test]
fn no_connect_clicks_the_drawn_pin_lead_at_every_pose() {
    use pcbcraft_engine::schematic::{Point, place};
    for turn in 0..4 {
        for mirrored in [false, true] {
            let mut h = editor(1400., true);
            h.state_mut().browser.open = false;
            let symbol = h.state().session.project().unwrap().symbols()[0].id();
            let revision = h.state().session.revision();
            h.state_mut().run(pcbcraft_engine::SET_SYMBOL_FIELDS, &json!({"symbol":symbol,"rotation":turn*90,"expected_revision":revision}));
            if mirrored {
                let revision = h.state().session.revision();
                h.state_mut().run(pcbcraft_engine::MIRROR_SYMBOL, &json!({"symbol":symbol,"axis":"horizontal","expected_revision":revision}));
            }
            h.run();
            click(&mut h, "Mark unused pins or wire ends (Q)");
            let p = h.state().session.project().unwrap();
            let symbol = &p.symbols()[0];
            let lead = &symbol.unit_definition().pins()[0];
            let end = lead.appearance.as_ref().unwrap().end(lead.offset);
            let (x_nm, y_nm) = place(
                lead.offset.x_nm + 3 * (end.x_nm - lead.offset.x_nm) / 4,
                lead.offset.y_nm + 3 * (end.y_nm - lead.offset.y_nm) / 4,
                symbol.turns(),
                symbol.is_mirrored(),
            );
            let canvas = h.get_by_label("Schematic canvas").rect();
            let point = h.state().views.active.camera.screen(Point { x_nm: symbol.position.x_nm + x_nm, y_nm: symbol.position.y_nm + y_nm }, canvas);
            assert!(point.distance(pin(&h, 0)) > 12.);
            click_canvas_at(&mut h, point);
            assert!(h.state().message.is_none(), "{:?}", h.state().message);
            h.get_by_label("No connect J1 pin 1");
            let report = h.state().session.project().unwrap().check_no_connects(h.state().session.revision());
            assert_eq!(report.total_markers, 1);
            assert_eq!(report.markers[0].target.terminal, "1");
        }
    }
}

/// The toolbar and Q both mark a real open wire end. Report navigation/removal share the same
/// address, while an interior click gets feedback instead of silently doing nothing.
#[test]
fn no_connect_wire_end_placement_report_and_removal_work() {
    use pcbcraft_engine::schematic::{GRID_NM, Point};
    for (width, dark) in [(1400., true), (700., false)] {
        let mut h = editor(width, dark);
        h.state_mut().browser.open = false;
        let p = h.state().session.project().unwrap();
        let terminal = p.symbols()[0].terminals()[1];
        let at = Point { x_nm: -13 * GRID_NM, y_nm: -GRID_NM };
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::DRAW_WIRE, &json!({"from":terminal.inspect(),"to":at,"bends":[],"expected_revision":revision}));
        h.run();
        let before = h.state().session.snapshot().unwrap();
        let graph = before.inspect_schematic()["netlist"].clone();
        let canvas = h.get_by_label("Schematic canvas").rect();
        let end = h.state().views.active.camera.screen(at, canvas);
        click(&mut h, "Mark unused pins or wire ends (Q)");
        click_canvas_at(&mut h, end + egui::vec2(5., 3.));
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
        h.get_by_label("No connect wire end");
        let report = h.state().session.project().unwrap().check_no_connects(h.state().session.revision());
        assert_eq!(report.wire_markers.len(), 1);
        assert!(report.wire_findings.is_empty());
        assert_eq!(report.wire_markers[0].appearance.at, at);
        assert_eq!(h.state().session.project().unwrap().inspect_schematic()["netlist"], graph);
        h.key_press(Key::Escape);
        h.run();
        h.state_mut().run_erc();
        h.run();
        click(&mut h, "Show wire end");
        assert!(h.state().views.active.schematic.selection.single_wire().is_some());
        h.state_mut().run_erc();
        h.run();
        click(&mut h, "Remove marker");
        assert!(h.query_by_label("No connect wire end").is_none());
        let current = h.get_by_label("Schematic canvas").rect();
        let end = h.state().views.active.camera.screen(at, current);
        h.hover_at(end);
        h.key_press(Key::Q);
        h.run();
        h.get_by_label("No connect wire end");
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        assert!(h.query_by_label("No connect wire end").is_none());
        click(&mut h, "Mark unused pins or wire ends (Q)");
        let p = h.state().session.project().unwrap();
        let midpoint = Point { x_nm: -9 * GRID_NM, y_nm: -GRID_NM };
        let current = h.get_by_label("Schematic canvas").rect();
        let middle = h.state().views.active.camera.screen(midpoint, current);
        let revision = h.state().session.revision();
        let snapshot = Arc::new(p.clone());
        click_canvas_at(&mut h, middle);
        assert!(h.state().message.as_ref().is_some_and(|message| message.contains("open wire end")));
        assert_eq!(h.state().session.revision(), revision);
        assert_same_content(&snapshot, &h.state().session.snapshot().unwrap());
    }
}

/// A marker placed by GUI input survives the native Save and Open completion paths, with
/// byte-identical repeat saves and a restored navigable ERC intent record.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn no_connect_wire_end_survives_native_save_and_reopen() {
    use pcbcraft_engine::schematic::{GRID_NM, Point};
    let mut h = editor(1400., true);
    h.state_mut().browser.open = false;
    let pin = h.state().session.project().unwrap().symbols()[0].terminals()[1];
    let at = Point { x_nm: -13 * GRID_NM, y_nm: -GRID_NM };
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::DRAW_WIRE, &json!({"from":pin.inspect(),"to":at,"bends":[],"expected_revision":revision}));
    h.run();
    let canvas = h.get_by_label("Schematic canvas").rect();
    let end = h.state().views.active.camera.screen(at, canvas);
    click(&mut h, "Mark unused pins or wire ends (Q)");
    click_canvas_at(&mut h, end);
    h.key_press(Key::Escape);
    h.run();
    h.get_by_label("No connect wire end");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("intentional-termination");
    h.state_mut().files.use_stand_in();
    h.key_press_modifiers(Modifiers::COMMAND, Key::S);
    h.run();
    assert!(h.state().files.stand_in_waiting());
    h.state_mut().files.finish_stand_in(path.clone());
    h.run();
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    let docs = pcbcraft_storage::load(&path).unwrap();
    h.key_press_modifiers(Modifiers::COMMAND, Key::S);
    h.run();
    h.state_mut().files.finish_stand_in(path.clone());
    h.run();
    assert_eq!(pcbcraft_storage::load(&path).unwrap(), docs);
    let revision = h.state().session.revision();
    h.state_mut().files.open_path_for_test(&path, revision);
    h.run();
    h.get_by_label("No connect wire end");
    let report = h.state().session.project().unwrap().check_no_connects(h.state().session.revision());
    assert_eq!(report.wire_markers.len(), 1);
    assert!(report.wire_findings.is_empty());
    assert_eq!(report.wire_markers[0].appearance.at, at);
}

/// Use actual pointer modifiers for additive/toggle selection without borrowing a tool's input.
fn marker_click(h: &mut Harness<'_, PcbApp>, at: egui::Pos2, modifiers: Modifiers) {
    h.hover_at(at);
    h.run();
    h.event(egui::Event::ModifiersChanged(modifiers));
    for pressed in [true, false] {
        h.event(egui::Event::PointerMoved(at));
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers });
        if pressed {
            h.run_steps(1);
        } else {
            h.run();
        }
    }
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    h.run();
}

/// Clicking an X takes precedence over starting a wire. Delete/Backspace remove only selected
/// intent; modifier selection, Undo/Redo and the dedicated filter all preserve the owners.
#[test]
fn no_connect_select_and_delete_preserves_pins_and_wires() {
    use pcbcraft_engine::schematic::{GRID_NM, Point};
    for (width, dark) in [(1400., true), (700., false)] {
        let mut h = editor(width, dark);
        h.state_mut().browser.open = false;
        for index in 0..2 {
            let at = pin(&h, index);
            h.hover_at(at);
            h.key_press(Key::Q);
            h.run();
        }
        let terminal = h.state().session.project().unwrap().symbols()[0].terminals()[2];
        let end = Point { x_nm: -13 * GRID_NM, y_nm: GRID_NM };
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::DRAW_WIRE, &json!({"from":terminal.inspect(),"to":end,"bends":[],"expected_revision":revision}));
        h.run();
        let canvas = h.get_by_label("Schematic canvas").rect();
        let wire_at = h.state().views.active.camera.screen(end, canvas);
        h.hover_at(wire_at);
        h.key_press(Key::Q);
        h.run();
        let before = h.state().session.snapshot().unwrap();
        assert_eq!(before.check_no_connects(0).total_markers, 3, "fixture markers={:?}", before.check_no_connects(0));
        let docs = encode_documents(before.clone()).unwrap();
        let revision = h.state().session.revision();
        let at = pin(&h, 0);
        assert!(crate::no_connect::marker_at(&before, &h.state().views.active.camera, canvas, at).is_some(), "missing geometric hit at {at:?}");
        marker_click(&mut h, at, Modifiers::NONE);
        assert_eq!(
            h.state().views.active.schematic.selection.no_connects.len(),
            1,
            "selection={:?},tool={:?},filter={},message={:?}",
            h.state().views.active.schematic.selection,
            h.state().views.active.schematic.tool,
            h.state().views.active.filters.no_connects,
            h.state().message
        );
        assert!(h.state().views.active.schematic.selection.symbols.is_empty());
        assert!(h.state().views.active.schematic.selection.wires.is_empty());
        assert!(h.state().views.active.schematic.selected_leg.is_none());
        assert_ne!(h.output().platform_output.cursor_icon, egui::CursorIcon::None, "a selectable X must not show the wiring cursor");
        assert!(h.state().views.active.schematic.tool.is_none(), "clicking X must not start a wire");
        assert_eq!(h.state().session.revision(), revision);
        h.key_press(Key::Delete);
        h.run();
        assert_eq!(h.state().session.project().unwrap().check_no_connects(0).total_markers, 2);
        assert_eq!(h.state().session.project().unwrap().wires(), before.wires());
        assert_eq!(h.state().session.project().unwrap().symbols(), before.symbols());
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), docs);
        let at = pin(&h, 0);
        marker_click(&mut h, at, Modifiers::NONE);
        let at = pin(&h, 1);
        marker_click(&mut h, at, Modifiers::SHIFT);
        assert_eq!(h.state().views.active.schematic.selection.no_connects.len(), 2);
        let at = pin(&h, 0);
        marker_click(&mut h, at, Modifiers::CTRL);
        assert_eq!(h.state().views.active.schematic.selection.no_connects.len(), 1);
        marker_click(&mut h, wire_at, Modifiers::SHIFT);
        assert_eq!(h.state().views.active.schematic.selection.no_connects.len(), 2);
        h.key_press(Key::Backspace);
        h.run();
        let after = h.state().session.snapshot().unwrap();
        assert_eq!(after.check_no_connects(0).total_markers, 1);
        assert_eq!(after.symbols(), before.symbols());
        assert_eq!(after.wires(), before.wires());
        assert_eq!(after.inspect_schematic()["netlist"], before.inspect_schematic()["netlist"]);
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        let id = h.state().views.active.id();
        h.state_mut().set_selection_filters(id, &json!({"symbols":false,"wires":false})).unwrap();
        h.run();
        let at = pin(&h, 0);
        marker_click(&mut h, at, Modifiers::NONE);
        assert_eq!(h.state().views.active.schematic.selection.no_connects.len(), 1);
        h.key_press(Key::Delete);
        h.run();
        assert_eq!(h.state().session.project().unwrap().check_no_connects(0).total_markers, 2);
        assert_eq!(h.state().session.project().unwrap().symbols(), before.symbols());
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        let at = pin(&h, 0);
        marker_click(&mut h, at, Modifiers::NONE);
        h.state_mut().set_selection_filters(id, &json!({"no_connects":false})).unwrap();
        h.run();
        assert!(h.state().views.active.schematic.selection.no_connects.is_empty());
        h.key_press(Key::Delete);
        h.run();
        assert_eq!(h.state().session.project().unwrap().check_no_connects(0).total_markers, 3);
        assert_eq!(h.state().session.project().unwrap().wires(), before.wires());
    }
}

/// A containment marquee can select only the mark, and Select All includes marks as distinct
/// objects. Marker selection and its filter never mutate the document.
#[test]
fn no_connect_marquee_and_select_all_include_markers() {
    let mut h = editor(1400., true);
    h.state_mut().browser.open = false;
    let at = pin(&h, 0);
    h.hover_at(at);
    h.key_press(Key::Q);
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let at = pin(&h, 0);
    let (from, to) = (at - egui::vec2(10., 9.), at + egui::vec2(10., 9.));
    h.event(egui::Event::PointerMoved(from));
    h.event(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Secondary, pressed: true, modifiers: Modifiers::NONE });
    h.run();
    h.event(egui::Event::PointerMoved(to));
    h.run();
    h.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Secondary, pressed: false, modifiers: Modifiers::NONE });
    h.run();
    assert_eq!(h.state().views.active.schematic.selection.no_connects.len(), 1);
    assert!(h.state().views.active.schematic.selection.symbols.is_empty());
    h.key_press(Key::Delete);
    h.run();
    assert!(h.query_by_label("No connect J1 pin 1").is_none());
    assert_eq!(h.state().session.project().unwrap().symbols().len(), 1);
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    h.state_mut().select_all_schematic();
    h.run();
    assert_eq!(h.state().views.active.schematic.selection.no_connects.len(), 1);
    assert_eq!(h.state().views.active.schematic.selection.symbols.len(), 1);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Explicit wiring is blocked at marked pins and wire ends in either direction. The draft
/// remains available after a rejected destination; removing the X allows the same route.
#[test]
fn no_connect_marks_block_explicit_wiring_until_removed() {
    use pcbcraft_engine::schematic::{GRID_NM, Point};
    for wire_end in [false, true] {
        let mut h = editor(1400., true);
        h.state_mut().browser.open = false;
        let mut target_at = pin(&h, 0);
        if wire_end {
            let terminal = h.state().session.project().unwrap().symbols()[0].terminals()[0];
            let end = Point { x_nm: -13 * GRID_NM, y_nm: -3 * GRID_NM };
            let revision = h.state().session.revision();
            h.state_mut().run(pcbcraft_engine::DRAW_WIRE, &json!({"from":terminal.inspect(),"to":end,"bends":[],"expected_revision":revision}));
            h.run();
            target_at = h.state().views.active.camera.screen(end, h.get_by_label("Schematic canvas").rect());
        }
        h.hover_at(target_at);
        h.key_press(Key::Q);
        h.run();
        let before = h.state().session.snapshot().unwrap();
        let revision = h.state().session.revision();
        // W only arms the tool; clicking a marked endpoint must not capture it as a source.
        h.hover_at(target_at);
        h.key_press(Key::W);
        h.run();
        assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Wire { start: None, .. })));
        assert!(h.state().message.is_none());
        click_canvas_at(&mut h, target_at);
        assert!(h.state().message.as_ref().is_some_and(|m| m.contains("Remove the no-connect")));
        assert_eq!(h.state().session.revision(), revision);
        h.key_press(Key::Escape);
        h.run();
        let from = pin(&h, 1);
        h.hover_at(from);
        h.key_press(Key::W);
        h.run();
        click_canvas_at(&mut h, from);
        h.hover_at(target_at + egui::vec2(0., -10.));
        h.run_steps(1);
        assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::NotAllowed);
        click_canvas_at(&mut h, target_at);
        assert!(h.state().message.as_ref().is_some_and(|m| m.contains("Remove the no-connect")));
        assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Wire { start: Some(_), .. })));
        assert_same_content(&before, &h.state().session.snapshot().unwrap());
        h.key_press(Key::Escape);
        h.run();
        h.key_press(Key::Escape);
        h.run();
        marker_click(&mut h, target_at, Modifiers::NONE);
        h.key_press(Key::Delete);
        h.run();
        let from = pin(&h, 1);
        h.hover_at(from);
        h.key_press(Key::W);
        h.run();
        click_canvas_at(&mut h, from);
        click_canvas_at(&mut h, target_at);
        h.key_press(Key::Escape);
        h.run();
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
        assert_eq!(h.state().session.project().unwrap().wires().len(), before.wires().len() + 1);
    }
}

/// Approach from outside the X's narrow ink hit area, checking each first frame and clicking
/// without a settled hover. Neither the magnetic preview nor an automatic wire may appear.
#[test]
fn no_connect_hover_approach_and_fast_click_do_not_start_wires() {
    use pcbcraft_engine::schematic::{GRID_NM, Point};
    for (width, dark) in [(1400., true), (700., false)] {
        let mut h = editor(width, dark);
        h.state_mut().browser.open = false;
        let at = pin(&h, 0);
        h.hover_at(at);
        h.key_press(Key::Q);
        h.run();
        let terminal = h.state().session.project().unwrap().symbols()[0].terminals()[2];
        let end = Point { x_nm: -13 * GRID_NM, y_nm: GRID_NM };
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::DRAW_WIRE, &json!({"from":terminal.inspect(),"to":end,"bends":[],"expected_revision":revision}));
        h.run();
        let canvas = h.get_by_label("Schematic canvas").rect();
        let wire_at = h.state().views.active.camera.screen(end, canvas);
        h.hover_at(wire_at);
        h.key_press(Key::Q);
        h.run();
        let before = h.state().session.snapshot().unwrap();
        let revision = h.state().session.revision();
        let docs = encode_documents(before.clone()).unwrap();
        for center in [pin(&h, 0), wire_at] {
            for offset in
                [egui::vec2(0., -13.), egui::vec2(12., 0.), egui::vec2(-12., 0.), egui::vec2(-9., -9.), egui::vec2(9., -9.), egui::Vec2::ZERO]
            {
                let point = center + offset;
                h.hover_at(point);
                h.run_steps(1);
                assert_ne!(h.output().platform_output.cursor_icon, egui::CursorIcon::None, "hover offset={offset:?}");
                assert!(
                    !h.output().shapes.iter().any(|shape| matches!(&shape.shape,egui::Shape::Circle(circle)
                    if (circle.radius-pcbcraft_chrome::theme::WIRE_CURSOR_TARGET_RADIUS).abs()<0.01
                    && circle.center.distance(center)<0.01 && circle.stroke.color==Tokens::get().schematic_wire)),
                    "connection ring at offset={offset:?}"
                );
                // Move back out, then press at the new location immediately: no settled frame.
                h.hover_at(canvas.center() + egui::vec2(150., 100.));
                h.run();
                h.drag_at(point);
                h.run_steps(1);
                h.drop_at(point);
                h.run();
                assert!(h.state().views.active.schematic.tool.is_none(), "fast click offset={offset:?}: {:?}", h.state().views.active.schematic.tool);
                assert_eq!(h.state().session.revision(), revision);
                assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), docs);
            }
        }
        let id = h.state().views.active.id();
        h.state_mut().set_selection_filters(id, &json!({"no_connects":false})).unwrap();
        h.run();
        let point = pin(&h, 0) + egui::vec2(0., -13.);
        click_canvas_at(&mut h, point);
        assert!(h.state().views.active.schematic.tool.is_none(), "hiding marker selection must not enable accidental wiring");
        assert_eq!(h.state().session.revision(), revision);
    }
}

/// Begin a physical marker drag with a held primary button, preserving its click offset.
fn start_marker_drag(h: &mut Harness<'_, PcbApp>, from: egui::Pos2, to: egui::Pos2) {
    h.hover_at(from);
    h.run();
    h.event(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.run_steps(1);
    h.event(egui::Event::PointerMoved(from.lerp(to, 0.5)));
    h.run_steps(1);
    h.event(egui::Event::PointerMoved(to));
    h.run_steps(1);
}

/// Release without PointerGone so the existing endpoint tool can resolve the final destination.
fn release_marker_drag(h: &mut Harness<'_, PcbApp>, at: egui::Pos2) {
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run();
}

/// The selected wire-end X stretches its attached route through the junction tool, retaining
/// identity and selection. Preview/cancel are read-only; commit, reopen and Undo retain intent.
#[test]
fn no_connect_wire_end_drag_moves_wire_and_keeps_marker_selected() {
    use pcbcraft_engine::schematic::{GRID_NM, Point};
    for (width, dark) in [(1400., true), (700., false)] {
        let mut h = editor(width, dark);
        h.state_mut().browser.open = false;
        let pin0 = h.state().session.project().unwrap().symbols()[0].terminals()[0];
        let (end, to) = (Point { x_nm: -13 * GRID_NM, y_nm: 5 * GRID_NM }, Point { x_nm: -18 * GRID_NM, y_nm: 9 * GRID_NM });
        let revision = h.state().session.revision();
        h.state_mut().run(
            pcbcraft_engine::DRAW_WIRE,
            &json!({"from":pin0.inspect(),"to":end,"bends":[{"x_nm":end.x_nm,"y_nm":-3*GRID_NM}],"expected_revision":revision}),
        );
        h.run();
        let canvas = h.get_by_label("Schematic canvas").rect();
        let at = h.state().views.active.camera.screen(end, canvas);
        h.hover_at(at);
        h.key_press(Key::Q);
        h.run();
        marker_click(&mut h, at, Modifiers::NONE);
        let before = h.state().session.snapshot().unwrap();
        let docs = encode_documents(before.clone()).unwrap();
        let target = before.check_no_connects(0).wire_markers[0].target.clone();
        let screen = h.state().views.active.camera.screen(to, canvas);
        start_marker_drag(&mut h, at + egui::vec2(3., 3.), screen + egui::vec2(3., 3.));
        assert!(matches!(h.state().views.active.schematic.tool,Some(Tool::Reshape{ref drag,..}) if drag.marker.as_ref()==Some(&target)));
        assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
        assert!(h.get_by_label("No connect wire end").rect().center().distance(screen) < 1.);
        release_marker_drag(&mut h, screen + egui::vec2(3., 3.));
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
        let moved = h.state().session.snapshot().unwrap();
        assert_eq!(moved.check_no_connects(0).wire_markers[0].appearance.at, to);
        assert_eq!(moved.check_no_connects(0).wire_markers[0].target, target);
        assert_ne!(moved.wire_path(&moved.wires()[0]), before.wire_path(&before.wires()[0]));
        assert_eq!(moved.inspect_schematic()["netlist"], before.inspect_schematic()["netlist"]);
        assert_eq!(h.state().views.active.schematic.selection.no_connects.len(), 1);
        assert!(h.state().views.active.schematic.selection.wires.is_empty());
        let moved_docs = encode_documents(moved.clone()).unwrap();
        assert_eq!(encode_documents(pcbcraft_engine::persistence::decode_documents(&moved_docs).unwrap()).unwrap(), moved_docs);
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), docs);
        h.state_mut().run("edit.redo", &json!({}));
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), moved_docs);
        // Cancel a second drag, then reject a connection drop onto an unmarked pin.
        let cancel = screen + egui::vec2(-35., 25.);
        start_marker_drag(&mut h, screen, cancel);
        h.key_press(Key::Escape);
        h.run();
        release_marker_drag(&mut h, cancel);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), moved_docs);
        let destination = pin(&h, 1);
        start_marker_drag(&mut h, screen, destination);
        release_marker_drag(&mut h, destination);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), moved_docs);
        h.key_press(Key::Delete);
        h.run();
        assert_eq!(h.state().session.project().unwrap().check_no_connects(0).total_markers, 0);
        assert_eq!(h.state().session.project().unwrap().wires(), moved.wires());
    }
}

/// Immediate Q placement, duplicate Q and Capture activation clear prior owner/segment
/// selection and counterpart highlights, so Delete cannot act on a previously selected item.
#[test]
fn no_connect_activation_clears_previous_selection_and_peer_highlights() {
    use pcbcraft_engine::schematic::{GRID_NM, Point};
    let mut h = editor(1400., true);
    h.state_mut().browser.open = false;
    let terminal = h.state().session.project().unwrap().symbols()[0].terminals()[1];
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::DRAW_WIRE,
        &json!({"from":terminal.inspect(),"to":{"x_nm":-13*GRID_NM,"y_nm":-GRID_NM},"bends":[],"expected_revision":revision}),
    );
    h.run();
    click(&mut h, "View");
    click(&mut h, "Split editor views");
    let source = h.state().views.active.id();
    let peer = h.state().views.hosts.values().flat_map(|host| host.layout.views()).find(|id| *id != source).unwrap();
    let p = h.state().session.snapshot().unwrap();
    let wire = p.wires()[0].id();
    let midpoint = Point { x_nm: -8 * GRID_NM, y_nm: -GRID_NM };
    let leg = schematic_canvas::LegTarget::at_model(&p, &wire, midpoint, h.state().session.revision()).unwrap();
    h.state_mut().select_leg(leg.clone());
    h.run();
    assert!(!h.state().views.highlight_for(peer, &h.state().session).is_empty());
    let canvas = h.get_by_label(&format!("Schematic canvas {}", source.0 + 1)).rect();
    let at = h.state().views.active.camera.screen(p.symbols()[0].pins()[0], canvas);
    h.hover_at(at);
    h.key_press(Key::Q);
    h.run();
    assert!(h.state().views.active.schematic.selection.is_empty());
    assert!(h.state().views.active.schematic.selected_leg.is_none());
    assert!(h.state().views.highlight_for(peer, &h.state().session).is_empty());
    let marked = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.state_mut().select(Selection::one_symbol(p.symbols()[0].id()));
    h.run();
    assert!(!h.state().views.highlight_for(peer, &h.state().session).is_empty());
    let revision = h.state().session.revision();
    h.hover_at(at);
    h.key_press(Key::Q);
    h.run();
    assert_eq!(h.state().session.revision(), revision);
    assert!(h.state().views.active.schematic.selection.is_empty());
    assert!(h.state().views.highlight_for(peer, &h.state().session).is_empty());
    h.state_mut().select_leg(leg);
    h.run();
    click(&mut h, "Capture");
    click(&mut h, "Mark unused pins or wire ends (Q)");
    assert!(h.state().views.active.schematic.selection.is_empty());
    assert!(h.state().views.active.schematic.selected_leg.is_none());
    assert!(h.state().views.highlight_for(peer, &h.state().session).is_empty());
    h.key_press(Key::Escape);
    h.run();
    h.key_press(Key::Delete);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), marked);
}

/// Native focus loss cancels an armed marker even though that frame disables canvas input;
/// returning to the window cannot turn an ordinary click into a delayed marker placement.
#[test]
fn no_connect_focus_loss_cancels_before_disabled_input() {
    let mut h = editor(1400., true);
    h.state_mut().browser.open = false;
    h.run();
    let empty = h.get_by_label("Schematic canvas").rect().right_bottom() - egui::vec2(70., 70.);
    h.hover_at(empty);
    h.key_press(Key::Q);
    h.run();
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::NoConnect { .. })));
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    h.event(egui::Event::WindowFocused(false));
    h.run();
    assert!(h.state().views.active.schematic.tool.is_none());
    h.event(egui::Event::WindowFocused(true));
    h.run();
    let at = pin(&h, 0);
    click_canvas_at(&mut h, at);
    assert_eq!(h.state().session.project().unwrap().check_no_connects(revision).total_markers, 0);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), revision);
}

/// Show on a finding from another sheet moves the whole editor there, as the Browser does:
/// the breadcrumb and page follow the canvas, and the Browser can switch back afterwards.
#[test]
fn no_connect_show_on_another_sheet_moves_the_editor_like_the_browser() {
    use crate::editor_view::DocumentTarget;
    let painted =
        |h: &Harness<'_, PcbApp>, text: &str| h.output().shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.job.text == text));
    let mut h = editor(1400., true);
    let main = h.state().session.project().unwrap().sheet_target();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::sheets::CREATE_SHEET, &json!({"name":"Second","expected_revision":revision}));
    let second = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
    let revision = h.state().session.revision();
    h.state_mut().run(PLACE_SYMBOL, &json!({"sheet":second.id(),"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":revision}));
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    h.run();
    assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(main)));
    h.state_mut().run_erc();
    h.run();
    click(&mut h, "Show R1 pin 2");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(second)));
    assert!(!h.state().views.active.schematic.selection.is_empty());
    assert!(painted(&h, "Untitled › Second") && painted(&h, "2 / 2"));
    click(&mut h, "Main");
    assert_eq!(h.state().views.active.target(), Some(DocumentTarget::Sheet(main)));
    assert!(painted(&h, "Untitled › Main") && painted(&h, "1 / 2"));
}

/// Mark J1 pin 1 with Q, leaving pins 2-4 as unconnected-pin findings.
fn marked_editor() -> Harness<'static, PcbApp> {
    let mut h = editor(1400., true);
    let at = pin(&h, 0);
    h.hover_at(at);
    h.key_press(Key::Q);
    h.run();
    h.key_press(Key::Escape);
    h.run();
    h
}

/// Run ERC the way a person does: Analyze, then the ERC button.
fn open_erc(h: &mut Harness<'_, PcbApp>) {
    click(h, "Analyze");
    click(h, "Run electrical rules check");
}

/// The ERC button runs the shared read-only check and lists the session's report: findings
/// first, then intentional markers, under the rule title and the revision it ran on. Running it
/// changes no project data or revision. Close keeps the report; the button always reruns.
#[test]
fn erc_dialog_current_state_lists_the_session_report() {
    let mut h = marked_editor();
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    assert!(h.state().session.erc_report().is_none());
    open_erc(&mut h);
    h.get_by_label("Electrical rules check");
    let (report, status) = h.state().session.erc_report().unwrap();
    assert_eq!(status, pcbcraft_engine::erc::Status::Current);
    assert_eq!(report.revision, revision);
    let check = report.no_connect().unwrap();
    assert_eq!((check.total_markers, check.total_findings), (1, 3));
    h.get_by_label(&format!("Checked revision {revision}"));
    h.get_by_label("No-connect markers: 1 · Findings: 3");
    assert!(h.query_by_label("No problems found.").is_none());
    for pin in ["2", "3", "4", "1"] {
        h.get_by_label(&format!("Show J1 pin {pin}"));
    }
    assert_eq!(h.query_all_by_label("Remove marker").count(), 1, "only the intentional marker can be removed");
    h.get_by_label("Run again");
    h.ctx.global_style_mut(|style| {
        style.interaction.tooltip_delay = 0.0;
        style.interaction.show_tooltips_only_when_still = false;
    });
    let row_text = "J1 pin 2 · Unconnected pin";
    let row_rect = h.get_by_label(row_text).rect();
    h.hover_at(row_rect.center());
    h.run_steps(3);
    assert_eq!(
        h.output().shapes.iter().filter(|shape| matches!(&shape.shape, egui::Shape::Text(glyphs) if glyphs.galley.job.text == row_text)).count(),
        2,
        "hovering a finding row label shows its full tooltip"
    );
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), revision);
    click(&mut h, "Close");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(Arc::ptr_eq(&report, &h.state().session.erc_report().unwrap().0), "closing keeps the report in the session");
    open_erc(&mut h);
    assert!(!Arc::ptr_eq(&report, &h.state().session.erc_report().unwrap().0), "the button always runs a fresh check");
    h.get_by_label("No-connect markers: 1 · Findings: 3");
}

/// A pair of outputs is visible from Analyze without opening MCP. Editing hides the stale conflict.
#[test]
fn erc_dialog_shows_current_pin_conflicts_only() {
    let mut app = PcbApp::default();
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    for x in [0, 50_800_000] {
        app.run(PLACE_SYMBOL, &json!({"definition":"op-amp","x_nm":x,"y_nm":0,"expected_revision":app.session.revision()}));
    }
    let project = app.session.project().unwrap();
    let output = |index: usize| project.symbols()[index].terminals().into_iter().find(|pin| pin.number() == "OUT").unwrap().inspect();
    app.run(pcbcraft_engine::CONNECT_PINS, &json!({"from":output(0),"to":output(1),"expected_revision":app.session.revision()}));
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    open_erc(&mut h);
    let (ran, _) = h.state().session.erc_report().unwrap();
    let conflicts = ran.pin_conflict().unwrap();
    assert_eq!((conflicts.error_count, conflicts.warning_count), (1, 0));
    let revision = ran.revision;
    h.get_by_label(&format!("Checked revision {revision}"));
    let label = format!("error · output:output · {}", conflicts.findings[0].net);
    h.get_by_label_contains(&label);
    h.get_by_label("Pin conflicts · Errors: 1 · Warnings: 0");
    assert!(h.query_by_label("No problems found.").is_none());
    let pcbcraft_engine::erc::pin_conflict::Endpoint::Pin { appearances, .. } = &conflicts.findings[0].members[0].endpoint else {
        panic!("expected an output pin");
    };
    let expected = &appearances[0];
    click(&mut h, "Show pin conflict 1");
    assert!(matches!(h.state().dialog, Dialog::None));
    let active = &h.state().views.active;
    assert_eq!(active.target(), Some(crate::editor_view::DocumentTarget::Sheet(expected.sheet)));
    assert!(active.schematic.selection.symbols.contains(&expected.symbol));
    let center = active.camera.center();
    assert!(center.x_nm.abs_diff(expected.at.x_nm) < 100 && center.y_nm.abs_diff(expected.at.y_nm) < 100);
    assert_eq!(h.state().session.revision(), revision);
    open_erc(&mut h);
    h.state_mut().run("project.rename", &json!({"name":"Changed"}));
    h.run();
    assert!(h.query_by_label_contains(&label).is_none());
    assert!(h.query_by_label("Show pin conflict 1").is_none());
    h.get_by_label("The schematic changed since this check. Run again to refresh.");
}

/// An edit while the dialog is open makes the report stale: no finding rows, navigation or
/// removal remain, the dialog says in dim ink that the schematic changed, and Run again stays
/// the one action, as on the board DRC card.
#[test]
fn erc_dialog_stale_state_hides_findings_and_offers_rerun() {
    let mut h = marked_editor();
    open_erc(&mut h);
    let ran = h.state().session.revision();
    h.state_mut().run("project.rename", &json!({"name":"Changed"}));
    h.run();
    assert_eq!(h.state().session.erc_report().unwrap().1, pcbcraft_engine::erc::Status::Stale);
    h.get_by_label("The schematic changed since this check. Run again to refresh.");
    h.get_by_label(&format!("Checked revision {ran} · current revision {}", h.state().session.revision()));
    for gone in ["Show J1 pin 1", "Show J1 pin 2", "Remove marker", "No-connect markers: 1 · Findings: 3"] {
        assert!(h.query_by_label(gone).is_none(), "{gone}");
    }
    assert!(!h.get_by_label("Run again").accesskit_node().is_disabled());
}

/// Run again from the stale state runs the check on the current revision through the same shared
/// command, restores the rows and navigation, and still changes no project data.
#[test]
fn erc_dialog_rerun_refreshes_the_report_on_the_current_revision() {
    let mut h = marked_editor();
    open_erc(&mut h);
    h.state_mut().run("project.rename", &json!({"name":"Changed"}));
    h.run();
    let changed = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    click(&mut h, "Run again");
    h.run();
    let (report, status) = h.state().session.erc_report().unwrap();
    assert_eq!((report.revision, status), (revision, pcbcraft_engine::erc::Status::Current));
    assert!(Arc::ptr_eq(&changed, &h.state().session.snapshot().unwrap()));
    assert!(h.query_by_label_contains("The schematic changed").is_none());
    h.get_by_label("No-connect markers: 1 · Findings: 3");
    h.get_by_label("Run again");
    click(&mut h, "Show J1 pin 2");
    assert!(matches!(h.state().dialog, Dialog::None), "navigation works again on the fresh report");
    assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some(changed.symbols()[0].id().as_str()));
    open_erc(&mut h);
    h.get_by_label("Run again");
}

/// Two wired inputs produce a navigable warning even when no-connect is clear.
#[test]
fn erc_dialog_shows_undriven_warning_without_no_connect_findings() {
    check_driver_row("input", "No driver for 2 input pin(s) (warning)");
}

#[test]
fn erc_dialog_navigates_to_conflicting_outputs() {
    check_driver_row("output", "2 conflicting drivers (error)");
}

fn check_driver_row(kind: &str, summary: &str) {
    use pcbcraft_engine::{CONNECT_PINS, library::sources};

    let mut app = PcbApp::default();
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    let library = json!({"format":"pcbcraft-library/1","id":"erc-fixture","name":"ERC fixture","license":"MIT OR Apache-2.0"});
    let symbol = json!({
        "format":"pcbcraft-symbol/1","id":"input-pin","revision":1,"name":"Input pin",
        "reference_prefix":"U","default_value":"Input",
        "terminals":[{"id":"1","electrical_type":kind}],
        "units":[{"id":"main","drawing":[{"type":"circle","center_nm":[0,-1_905_000],"radius_nm":635_000}],
                 "pins":[{"terminal":"1","at_nm":[0,0]}]}]
    });
    app.run(sources::LOAD, &json!({"source":"custom","documents":{"library.json":library.to_string(),"symbols/input.json":symbol.to_string()}}));
    let definition = app.session.libraries().latest_symbol("erc-fixture", "input-pin").unwrap();
    for x_nm in [0, 12_700_000] {
        let revision = app.session.revision();
        app.place_catalog_symbol(&definition, json!({"x_nm":x_nm,"y_nm":0,"expected_revision":revision}));
    }
    let symbols = app.session.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect::<Vec<_>>();
    app.run(
        CONNECT_PINS,
        &json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[1],"terminal":"1"},"expected_revision":app.session.revision()}),
    );
    assert!(app.message.is_none(), "{:?}", app.message);
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    open_erc(&mut h);
    finish_erc(&mut h);
    let (report, status) = h.state().session.erc_report().unwrap();
    assert_eq!(status, pcbcraft_engine::erc::Status::Current);
    assert_eq!(report.no_connect().unwrap().total_findings, 0);
    let expected = if kind == "input" { 1 } else { 2 };
    assert_eq!(report.total_findings, expected);
    let name = if kind == "input" {
        &report.undriven_input().unwrap().findings[0].net_name
    } else {
        &report.multiply_driven().unwrap().findings[0].net_name
    };
    h.get_by_label(&format!("No-connect markers: 0 · Findings: {expected}"));
    h.get_by_label(&format!("{name} · {summary}"));
    assert!(h.query_by_label("No problems found.").is_none());
    click(&mut h, &format!("Show {name}"));
    assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some(symbols[0].as_str()));
}

/// A schematic with nothing to report says so plainly instead of showing an empty list.
#[test]
fn erc_dialog_empty_state_says_no_problems_found() {
    let mut app = PcbApp::default();
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    open_erc(&mut h);
    h.get_by_label("No-connect markers: 0 · Findings: 0");
    h.get_by_label("No problems found.");
    let (report, _) = h.state().session.erc_report().unwrap();
    assert_eq!((report.total_findings, report.no_connect().unwrap().total_markers), (0, 0));
    assert!(h.query_by_label("Remove marker").is_none());
    h.get_by_label("Run again");
}

/// Verify the ERC dialog displays the reversed capacitor message, matches live MCP `erc.report`,
/// and selects the affected symbol when Show is clicked.
#[test]
fn capacitor_polarity_dialog_and_live_report_navigate_to_the_part() {
    let mut app = PcbApp::default();
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    app.run(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"capacitor-polarized","x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}));
    let symbol = &app.session.project().unwrap().symbols()[0];
    let (id, pins) = (symbol.id(), symbol.pins());
    for ((name, value), pin) in [("GND", "0"), ("VCC", "12")].into_iter().zip(pins) {
        app.run(
            pcbcraft_engine::net_labels::ADD,
            &json!({"name":name,"style":"local","x_nm":pin.x_nm,"y_nm":pin.y_nm,"expected_revision":app.session.revision()}),
        );
        let project = app.session.project().unwrap();
        let registry = project.inspect_net_registry().unwrap();
        let net = registry["nets"].as_array().unwrap().iter().find(|row| row["name"] == name).unwrap();
        let address = json!({"project":project.id(),"scope":registry["scope"],"net":net["id"]});
        let voltage = json!({"magnitude":{"value":value,"unit":"V"},"reference":{"kind":"earth"},"basis":"dc"});
        app.run("electrical_intent.set", &json!({"expected_revision":app.session.revision(),"version":1,"target":{"kind":"net","address":address},"intent":{"working_voltage":voltage}}));
    }
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    open_erc(&mut h);
    let (shown, _) = h.state().session.erc_report().unwrap();
    let finding = &shown.capacitor_polarity().unwrap().findings[0];
    h.get_by_label(&finding.message);
    let ctx = h.ctx.clone();
    let request = json!({"method":"engine.execute","params":{"command":pcbcraft_engine::erc::REPORT,"params":{},"inspect":false}});
    let mut editor = crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx };
    let read = pcbcraft_mcp::live::call_editor(&mut editor, &request).unwrap();
    assert_eq!(read["erc_report"], json!(&*shown));
    click(&mut h, &format!("Show {}", finding.reference));
    assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some(id.as_str()));
}

/// Live MCP can read the revision and findings shown in the open ERC dialog without rerunning
/// the check or relaxing other modal refusals. An MCP rerun is what the dialog shows next;
/// after an MCP edit both say the report is stale. `check_no_connects` is unchanged.
#[test]
fn erc_dialog_and_live_mcp_read_the_same_report() {
    use pcbcraft_engine::erc;
    let mut h = marked_editor();
    open_erc(&mut h);
    h.get_by_label("Electrical rules check");
    assert!(matches!(h.state().dialog, Dialog::NoConnects(_)));
    let (shown, _) = h.state().session.erc_report().unwrap();
    let ctx = h.ctx.clone();
    let call = |h: &mut Harness<'static, PcbApp>, command: &str, params: Value| {
        let request = json!({"method":"engine.execute","params":{"command":command,"params":params,"inspect":false}});
        let mut editor = crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx };
        pcbcraft_mcp::live::call_editor(&mut editor, &request)
    };
    let read = call(&mut h, erc::REPORT, json!({})).unwrap();
    assert_eq!(read, json!({"revision":shown.revision,"status":"current","erc_report":serde_json::to_value(&*shown).unwrap()}));
    assert!(Arc::ptr_eq(&shown, &h.state().session.erc_report().unwrap().0), "reading never reruns");
    let check = &read["erc_report"]["rules"][0]["result"]["no_connect_check"];
    h.get_by_label(&format!("Checked revision {}", read["revision"]));
    h.get_by_label(&format!("No-connect markers: {} · Findings: {}", check["total_markers"], read["erc_report"]["total_findings"]));
    let findings = check["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 3);
    for (finding, pin) in findings.iter().zip(["2", "3", "4"]) {
        assert_eq!(finding["target"]["terminal"], pin);
        assert_eq!(finding["rule"], "unconnected_pin");
        h.get_by_label(&format!("J1 pin {pin} · Unconnected pin"));
    }
    assert!(matches!(h.state().dialog, Dialog::NoConnects(_)));
    let before_refusals = h.state().session.snapshot().unwrap();
    let inspected_before_refusals = h.state().session.inspect();
    for (command, params) in [
        ("project.rename", json!({"name":"Changed"})),
        ("file.save", json!({})),
        (erc::RUN, json!({})),
        (pcbcraft_engine::no_connect::CHECK, json!({})),
    ] {
        let error = call(&mut h, command, params).unwrap_err();
        assert_eq!(error.code(), "unavailable");
        assert_eq!(
            error.message(),
            format!(
                "The Electrical rules check dialog is open in window 0; close it (`dialog:no_connect_check:close`) or finish it before running `{command}`"
            ),
            "{command}"
        );
        assert!(Arc::ptr_eq(&before_refusals, &h.state().session.snapshot().unwrap()));
        assert_eq!(h.state().session.revision(), shown.revision);
        assert_eq!(h.state().session.inspect(), inspected_before_refusals, "{command}: modal refusal must not alter history");
    }
    assert!(Arc::ptr_eq(&shown, &h.state().session.erc_report().unwrap().0), "the modal still prevents a rerun");
    click(&mut h, "Close");

    let check = shown.no_connect().unwrap();
    let focused = call(&mut h, pcbcraft_engine::no_connect::CHECK, json!({})).unwrap();
    assert_eq!(focused["no_connect_check"], serde_json::to_value(check).unwrap());

    let rerun = call(&mut h, erc::RUN, json!({})).unwrap();
    let (latest, _) = h.state().session.erc_report().unwrap();
    assert!(!Arc::ptr_eq(&shown, &latest));
    assert_eq!(rerun["erc_report"], serde_json::to_value(&*latest).unwrap());
    assert_eq!(rerun["erc_report"], read["erc_report"], "same revision, same bytes");
    let source = h.state().views.active.input(&h.state().session).unwrap();
    h.state_mut().dialog = Dialog::NoConnects(Box::new(crate::no_connect::Inspection::new(source)));
    h.run();
    h.get_by_label("No-connect markers: 1 · Findings: 3");
    assert!(Arc::ptr_eq(&latest, &h.state().session.erc_report().unwrap().0), "showing the dialog reads, it does not rerun");
    click(&mut h, "Close");

    let revision = h.state().session.revision();
    call(&mut h, "project.rename", json!({"name":"Changed"})).unwrap();
    let stale = call(&mut h, erc::REPORT, json!({})).unwrap();
    assert_eq!(stale, json!({"revision":h.state().session.revision(),"status":"stale","report_revision":revision,"rerun":erc::RUN}));
    let source = h.state().views.active.input(&h.state().session).unwrap();
    h.state_mut().dialog = Dialog::NoConnects(Box::new(crate::no_connect::Inspection::new(source)));
    h.run();
    h.get_by_label("The schematic changed since this check. Run again to refresh.");
    h.get_by_label("Run again");
    assert!(h.query_by_label("Show J1 pin 2").is_none());

    let before_about = h.state().session.snapshot().unwrap();
    let rev_before_about = h.state().session.revision();
    let inspected_before_about = h.state().session.inspect();
    h.state_mut().dialog = Dialog::About;
    let error = call(&mut h, erc::REPORT, json!({})).unwrap_err();
    assert_eq!(error.code(), "unavailable");
    assert!(error.message().starts_with("The About PCBCraft dialog is open in window 0;"), "{error}");
    assert!(Arc::ptr_eq(&before_about, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), rev_before_about);
    assert_eq!(h.state().session.inspect(), inspected_before_about);
}

/// Releasing the source view's input (focus, layout or host changes do this) at an unchanged
/// revision leaves the report current: the dialog keeps its rows and wording, as MCP does, and
/// Show still navigates with the view's new input.
#[test]
fn erc_dialog_keeps_a_current_report_when_the_view_releases_input() {
    let mut h = marked_editor();
    open_erc(&mut h);
    let Dialog::NoConnects(inspection) = &h.state().dialog else { panic!("the ERC dialog is open") };
    let view = inspection.source.view();
    let (shown, _) = h.state().session.erc_report().unwrap();
    h.state_mut().views.view_mut(view).unwrap().release_input();
    h.run();
    assert_eq!(h.state().session.erc_report().unwrap().1, pcbcraft_engine::erc::Status::Current);
    assert!(Arc::ptr_eq(&shown, &h.state().session.erc_report().unwrap().0));
    assert!(h.query_by_label_contains("The schematic changed").is_none());
    h.get_by_label("No-connect markers: 1 · Findings: 3");
    assert!(!h.get_by_label("Show J1 pin 2").accesskit_node().is_disabled());
    click(&mut h, "Show J1 pin 2");
    assert!(matches!(h.state().dialog, Dialog::None), "navigation uses the view's new input");
}

/// With no view able to take input, the dialog stays open with its report, says why actions
/// are unavailable, and disables Show, Remove marker and Run again instead of vanishing.
#[test]
fn erc_dialog_without_a_schematic_view_disables_actions_and_stays_open() {
    let mut h = marked_editor();
    open_erc(&mut h);
    let (shown, _) = h.state().session.erc_report().unwrap();
    h.state_mut().views.active.library = Some(Default::default());
    h.run();
    assert!(matches!(h.state().dialog, Dialog::NoConnects(_)));
    h.get_by_label("No-connect markers: 1 · Findings: 3");
    h.get_by_label("Open a schematic view to navigate.");
    for disabled in ["Show J1 pin 2", "Remove marker", "Run again"] {
        assert!(h.get_by_label(disabled).accesskit_node().is_disabled(), "{disabled}");
    }
    h.get_by_label("Run again").click();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::NoConnects(_)), "a disabled Run again leaves the dialog open");
    assert!(Arc::ptr_eq(&shown, &h.state().session.erc_report().unwrap().0));
}

/// Tab moves through findings, the severity choice, Run again, Voltage ratings and Close.
/// Escape closes the dialog and keeps the session's report.
#[test]
fn erc_dialog_keyboard_focus_moves_through_rows_then_actions() {
    let mut h = marked_editor();
    open_erc(&mut h);
    let (shown, _) = h.state().session.erc_report().unwrap();
    h.get_by_label("Show J1 pin 2").focus();
    h.run();
    assert!(h.get_by_label("Show J1 pin 2").is_focused());
    let waive = "Waive…";
    for next in [waive, "Show J1 pin 3", waive, "Show J1 pin 4", waive, "Show J1 pin 1", "Remove marker"] {
        h.key_press(Key::Tab);
        h.run();
        assert!(h.get_all_by_label(next).any(|node| node.is_focused()), "Tab reaches {next}");
    }
    h.key_press(Key::Tab);
    h.run();
    assert!(h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Lone global label").is_focused());
    for next in ["Run again", "Voltage ratings…", "Close"] {
        h.key_press(Key::Tab);
        h.run();
        assert!(h.get_all_by_label(next).any(|node| node.is_focused()), "Tab reaches {next}");
    }
    h.key_press(Key::Escape);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(Arc::ptr_eq(&shown, &h.state().session.erc_report().unwrap().0), "Escape keeps the report");
}

/// Waive… asks for a reason and takes the finding out of the count, and the waived finding can be
/// shown or counted again. Connecting the pin makes the waiver stale. Cancel changes nothing.
#[test]
fn an_erc_finding_is_waived_with_a_reason_and_restored() {
    let mut h = marked_editor();
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    open_erc(&mut h);
    let key = h.state().session.erc_report().unwrap().0.no_connect().unwrap().findings[0].key.clone();
    let waive = format!("dialog:no_connect_check:waive:{key}");
    let revision = h.state().session.revision();

    live_click(&mut h, &waive);
    h.get_by_label("J1 pin 2 · Unconnected pin");
    assert!(h.get_by_label("Waive").accesskit_node().is_disabled(), "a reason is required");
    live_click(&mut h, "dialog:waive_erc_finding:cancel");
    h.get_by_label("No-connect markers: 1 · Findings: 3");
    assert_eq!(h.state().session.revision(), revision);

    live_click(&mut h, &waive);
    h.event(egui::Event::Text("Spare pin".into()));
    h.run();
    live_click(&mut h, "dialog:waive_erc_finding:waive");
    h.get_by_label("No-connect markers: 1 · Findings: 2");
    h.get_by_label("Waived: 1 · Stale waivers: 0");
    h.get_by_label("Waived · J1 pin 2 · Unconnected pin");
    h.get_by_label("Spare pin");
    h.get_by_label("Show J1 pin 2");
    assert_eq!(h.state().session.revision(), revision + 1);

    live_click(&mut h, &format!("dialog:no_connect_check:remove_waiver:{key}"));
    h.get_by_label("No-connect markers: 1 · Findings: 3");
    assert!(h.query_by_label_contains("Waived").is_none());

    // Marking the pin ends its finding, so the waiver restored by Undo has nothing to accept.
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    click(&mut h, "Run again");
    h.run();
    h.get_by_label("Waived: 1 · Stale waivers: 0");
    let target = h.state().session.erc_report().unwrap().0.waived[0].finding.clone();
    let pcbcraft_engine::erc::waivers::Finding::Pin(finding) = target else { panic!("a pin was waived") };
    let mark = json!({"target":finding.target,"marked":true,"expected_revision":h.state().session.revision()});
    h.state_mut().run(pcbcraft_engine::no_connect::SET, &mark);
    assert_eq!(h.state().message, None);
    h.run();
    click(&mut h, "Run again");
    h.run();
    h.get_by_label("Waived: 0 · Stale waivers: 1");
    h.get_by_label("Waived finding no longer found · J1 pin 2 · Unconnected pin");
    h.get_by_label("Spare pin");
}

/// A save that renames the project changes the net name of a `${PROJECTNAME}` label and drops the
/// check. An open Waive form is then refused, without an edit, instead of binding its reason to a
/// circuit that was not reviewed.
#[test]
fn a_waiver_is_refused_after_a_save_changes_net_names() {
    let mut h = marked_editor();
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    let sheet = h.state().session.project().unwrap().sheet_target().id();
    let label =
        json!({"sheet":sheet,"name":"${PROJECTNAME}","style":"local","x_nm":0,"y_nm":40_000_000,"expected_revision":h.state().session.revision()});
    h.state_mut().run(pcbcraft_engine::net_labels::ADD, &label);
    assert_eq!(h.state().message, None);
    h.run();
    open_erc(&mut h);
    let key = h.state().session.erc_report().unwrap().0.no_connect().unwrap().findings[0].key.clone();
    live_click(&mut h, &format!("dialog:no_connect_check:waive:{key}"));
    h.event(egui::Event::Text("Spare pin".into()));
    h.run();

    let original = h.state().session.snapshot().unwrap();
    let saved = Arc::new(original.renamed("Saved copy").unwrap());
    assert!(h.state_mut().session.adopt_saved_name(&original, &saved));
    assert!(h.state().session.erc_report().is_none(), "the renamed label drops the check");
    let revision = h.state().session.revision();
    // The dialog behind the form redraws without the report, so publish the new handles first.
    h.run();
    live_click(&mut h, "dialog:waive_erc_finding:waive");
    assert!(h.query_by_label_contains("The check results changed since this finding was listed").is_some());
    assert_eq!(h.state().session.revision(), revision);
    assert!(h.state().session.project().unwrap().erc_waivers().is_empty());
}

/// Showing the dialog before any run says "Not run" and offers Run again.
#[test]
fn erc_dialog_not_run_state_offers_run_again() {
    let mut h = marked_editor();
    assert!(h.state().session.erc_report().is_none());
    let source = h.state().views.active.input(&h.state().session).unwrap();
    h.state_mut().dialog = Dialog::NoConnects(Box::new(crate::no_connect::Inspection::new(source)));
    h.run();
    h.get_by_label("Not run");
    assert!(h.query_by_label_contains("No-connect markers").is_none());
    click(&mut h, "Run again");
    h.run();
    assert_eq!(h.state().session.erc_report().unwrap().1, pcbcraft_engine::erc::Status::Current);
    h.get_by_label("No-connect markers: 1 · Findings: 3");
}

/// The ERC dialog lists a wired library `no_connect`-type pin without offering marker removal,
/// navigates to it via Show, and clears it after the wire is removed and ERC runs again.
#[test]
fn erc_dialog_reports_wired_no_connect_pin_and_clears_when_unwired() {
    use pcbcraft_engine::{CONNECT_PINS, DELETE_WIRE, erc, library::sources::symbol_digest};
    let mut app = PcbApp::default();
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    app.session
        .execute(
            "library.load_source",
            &json!({
                "source": "app-nc",
                "documents": {
                    "library.json": r#"{"format":"pcbcraft-library/1","id":"app-nc","name":"App NC tests","license":"MIT OR Apache-2.0"}"#,
                    "symbols/nc-device.json": r#"{"format":"pcbcraft-symbol/1","id":"nc-device","revision":1,"name":"NC device","reference_prefix":"U","default_value":"U","terminals":[{"id":"1","electrical_type":"passive"},{"id":"2","electrical_type":"no_connect"}],"units":[{"id":"main","drawing":[{"type":"rect","min_nm":[-2540000,-2540000],"max_nm":[2540000,2540000]}],"pins":[{"terminal":"1","at_nm":[-5080000,0]},{"terminal":"2","at_nm":[5080000,0]}]}]}"#
                }
            }),
        )
        .unwrap();
    let definition = app.session.libraries().symbol("app-nc", "nc-device", 1).unwrap();
    let digest = symbol_digest(&definition).unwrap();
    app.run(
        PLACE_SYMBOL,
        &json!({
            "library": "app-nc",
            "definition": "nc-device",
            "definition_revision": 1,
            "definition_digest": digest,
            "x_nm": 0,
            "y_nm": 0,
            "expected_revision": app.session.revision()
        }),
    );
    app.run(PLACE_SYMBOL, &json!({"definition": "resistor", "x_nm": 0, "y_nm": 25_400_000, "expected_revision": app.session.revision()}));
    let (u1_id, u1_p1, u1_p2, r1_p1, r1_p2) = {
        let p = app.session.project().unwrap();
        let u1 = &p.symbols()[0];
        let r1 = &p.symbols()[1];
        (u1.id(), u1.terminals()[0], u1.terminals()[1], r1.terminals()[0], r1.terminals()[1])
    };
    app.run(CONNECT_PINS, &json!({"from": u1_p1.inspect(), "to": r1_p1.inspect(), "expected_revision": app.session.revision()}));
    app.run(CONNECT_PINS, &json!({"from": u1_p2.inspect(), "to": r1_p2.inspect(), "expected_revision": app.session.revision()}));
    let nc_wire = app.session.project().unwrap().wires()[1].id();
    for view in app.views.all_mut() {
        view.filters_open = false;
    }
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();

    open_erc(&mut h);
    h.get_by_label(&format!("Checked revision {}", h.state().session.revision()));
    h.get_by_label("No-connect markers: 0 · Findings: 2");
    h.get_by_label("Pin conflicts · Errors: 1 · Warnings: 0");
    h.get_by_label("U1 pin 2 · No-connect pin is connected");
    assert!(h.query_by_label("Remove marker").is_none(), "library no_connect pin error has no marker to remove");
    click(&mut h, "Show U1 pin 2");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some(u1_id.as_str()));

    let rev = h.state().session.revision();
    h.state_mut().run(DELETE_WIRE, &json!({"wire": nc_wire, "expected_revision": rev}));
    h.run();
    open_erc(&mut h);
    let (report, _) = h.state().session.erc_report().unwrap();
    assert_eq!(report.rule_pin_findings(erc::NO_CONNECT_PIN_CONNECTED.id).unwrap().total_findings, 0);
    assert!(h.query_by_label("U1 pin 2 · No-connect pin is connected").is_none());
}

fn wide_erc_app(parts: usize) -> PcbApp {
    use pcbcraft_engine::library::sources::symbol_digest;

    const PINS: usize = 128;
    let half = PINS / 2;
    let mut terminals = Vec::with_capacity(PINS);
    let mut pins = Vec::with_capacity(PINS);
    for i in 0..PINS {
        let id = (i + 1).to_string();
        let (x, row) = if i < half { (-5_080_000i64, i as i64) } else { (5_080_000i64, (i - half) as i64) };
        let y = (row - (half as i64 / 2)) * 2_540_000;
        terminals.push(json!({"id": id, "electrical_type": "no_connect"}));
        pins.push(json!({"terminal": (i + 1).to_string(), "at_nm": [x, y]}));
    }
    let wide_symbol = json!({
        "format": pcbcraft_engine::library::SYMBOL_FORMAT_V7,
        "id": "wide-nc",
        "revision": 1,
        "name": "Wide NC",
        "reference_prefix": "U",
        "default_value": "U",
        "terminals": terminals,
        "units": [{
            "id": "main",
            "drawing": [{"type": "rect", "min_nm": [-2_540_000, -2_540_000], "max_nm": [2_540_000, 2_540_000]}],
            "pins": pins,
        }]
    })
    .to_string();

    let mut app = PcbApp::default();
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    app.session
        .execute(
            "library.load_source",
            &json!({
                "source": "app-wide-nc",
                "documents": {
                    "library.json": r#"{"format":"pcbcraft-library/1","id":"app-wide-nc","name":"App wide NC","license":"MIT OR Apache-2.0"}"#,
                    "symbols/wide-nc.json": wide_symbol,
                }
            }),
        )
        .unwrap();
    let definition = app.session.libraries().symbol("app-wide-nc", "wide-nc", 1).unwrap();
    let digest = symbol_digest(&definition).unwrap();
    for idx in 0..parts {
        app.run(
            PLACE_SYMBOL,
            &json!({
                "library": "app-wide-nc",
                "definition": "wide-nc",
                "definition_revision": 1,
                "definition_digest": digest,
                "x_nm": ((idx % 16) as i64 - 4) * 50_800_000,
                "y_nm": (idx / 16) as i64 * 203_200_000,
                "expected_revision": app.session.revision()
            }),
        );
    }
    for view in app.views.all_mut() {
        view.filters_open = false;
    }
    app
}

/// The dialog must not start a third snapshot worker or publish on admission failure.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn erc_dialog_shares_snapshot_capacity() {
    use crate::{board_drc::jobs, no_connect::ErcPoll};
    let _lock = jobs::native_test_lock();
    let _slots = jobs::occupy_snapshot_workers();
    let mut app = wide_erc_app(1);
    app.erc_runner.enable_native_worker();
    app.erc_runner.start(app.session.prepare_erc(&json!({})).unwrap());
    assert!(matches!(app.erc_runner.poll(&mut app.session), ErcPoll::Error(message) if message.contains("capacity")));
    assert!(!app.erc_runner.busy());
    assert!(app.session.erc_report().is_none());
}

/// Exercise each browser discard entry point after both placement and logical pin indexing.
#[test]
fn erc_runner_detaches_populated_jobs_and_drains_before_replacement() {
    use crate::no_connect::ErcPoll;
    let mut app = wide_erc_app(64);
    for action in ["cancel", "stale", "restart"] {
        app.erc_runner.start(app.session.prepare_erc(&json!({})).unwrap());
        while app.erc_runner.progress().unwrap().completed < 2 {
            assert!(matches!(app.erc_runner.poll(&mut app.session), ErcPoll::Running));
        }
        match action {
            "cancel" => app.erc_runner.cancel("Check canceled"),
            "stale" => {
                app.run("project.rename", &json!({"name":"Changed mid-check"}));
                assert!(matches!(app.erc_runner.poll(&mut app.session), ErcPoll::Finished));
            }
            _ => {
                // The second replacement is still cold: it must not displace the populated retiree.
                for _ in 0..2 {
                    app.erc_runner.start(app.session.prepare_erc(&json!({})).unwrap());
                }
                app.erc_runner.cancel("Check canceled");
            }
        }
        assert!(!app.erc_runner.busy());
        let before = app.session.snapshot().unwrap();
        let history = app.session.inspect();
        let mut batches = 0;
        while matches!(app.erc_runner.poll(&mut app.session), ErcPoll::Running) {
            batches += 1;
            assert!(batches <= 33);
        }
        assert_eq!(batches, (8192usize + 64 + 1 + 1).div_ceil(256));
        assert!(app.session.erc_report().is_none());
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
        assert_eq!(app.session.inspect(), history);
    }
}

/// Interactive ERC runs across bounded batches off the synchronous command path: while in flight
/// the dialog shows progress and Cancel check without publishing, canceling leaves the session
/// untouched, and an edit before completion discards the stale check instead of publishing it.
#[test]
fn erc_dialog_cancels_in_flight_check_and_discards_stale_edit_before_publish() {
    use pcbcraft_engine::erc;
    let app = wide_erc_app(8);
    let mut h = Harness::builder().with_max_steps(64).with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();

    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    let inspected = h.state().session.inspect();

    // Start ERC and settle the fresh modal's sizing pass: the check stays in flight with progress.
    h.state_mut().run_erc();
    h.run_steps(2);
    assert!(h.state().erc_pending(), "wide schematic check should still be running after bounded steps");
    assert!(h.state().session.erc_report().is_none(), "in-flight ERC must not publish prematurely");
    assert!(h.query_by_label_contains(&format!("Checking revision {revision}")).is_some());
    h.get_by_label("Cancel check");

    // Cancel mid-flight: no report is published and session state/history remain untouched.
    click(&mut h, "Cancel check");
    assert!(!h.state().erc_pending());
    assert!(h.state().session.erc_report().is_none(), "canceled check must never publish a report");
    h.get_by_label("Check canceled");
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().session.inspect(), inspected);

    // Start again, then edit mid-flight: the stale job is discarded instead of publishing.
    h.state_mut().run_erc();
    h.step();
    assert!(h.state().erc_pending());
    h.state_mut().run("project.rename", &json!({"name": "Changed mid-ERC"}));
    let after_edit = h.state().session.snapshot().unwrap();
    let edit_rev = h.state().session.revision();
    let edit_inspected = h.state().session.inspect();
    h.run();
    assert!(!h.state().erc_pending());
    assert!(h.state().session.erc_report().is_none(), "edit-before-publish must discard stale ERC result");
    h.get_by_label("Schematic changed; check canceled.");
    assert!(Arc::ptr_eq(&after_edit, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), edit_rev);
    assert_eq!(h.state().session.inspect(), edit_inspected);

    // Rerunning on the edited revision completes and publishes the current clean report.
    click(&mut h, "Run again");
    assert!(!h.state().erc_pending());
    let (report, status) = h.state().session.erc_report().unwrap();
    assert_eq!((report.revision, status, report.total_findings), (edit_rev, erc::Status::Current, 0));
    h.get_by_label("No problems found.");
}

/// Build a 1,000-component schematic whose first 744 parts are clean (NoConnect pins) and
/// whose last 256 parts each carry one unconnected pin finding.
fn late_target_erc_project(total_components: usize, late_findings: usize) -> Arc<pcbcraft_engine::Project> {
    use pcbcraft_engine::{
        Session,
        authoring::{Action, Item, Kind, Primitive, publishing},
        persistence::{ENTRY_POINT, decode_documents},
        schematic::{ElectricalType, GRID_NM, MAX_CENTER_NM},
    };
    const SIDE: usize = 32;
    let publish_one = |lib_name: &str, electrical: ElectricalType| {
        let item = Item::new(Kind::Symbol).unwrap();
        let mut pin_one = item.objects[&1].clone();
        let Primitive::Pin { electrical_type, .. } = &mut pin_one else { panic!("expected starter pin 1") };
        *electrical_type = electrical;
        let mut pin_two = item.objects[&3].clone();
        let Primitive::Pin { electrical_type, .. } = &mut pin_two else { panic!("expected starter pin 2") };
        *electrical_type = ElectricalType::NoConnect;
        let mut editor = pcbcraft_engine::authoring::Session::new(item, false).unwrap();
        editor.execute(0, Action::ReplaceMany { primitives: std::collections::BTreeMap::from([(1, pin_one), (3, pin_two)]) }).unwrap();
        let manifest = publishing::new_library(lib_name, "Synthetic ERC fixture", "MIT OR Apache-2.0").unwrap();
        let published = publishing::prepare_copy(editor.snapshot(), &manifest).unwrap();
        let item = published.item().clone();
        let mut library = published.documents().clone();
        library.insert("library.json".into(), manifest);
        (item, library)
    };
    let (clean_item, clean_lib) = publish_one("erc-fixture-clean", ElectricalType::NoConnect);
    let (open_item, open_lib) = publish_one("erc-fixture-open", ElectricalType::Passive);
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    for (source, library, item, x_nm) in [("erc-fixture-clean", clean_lib, &clean_item, 0), ("erc-fixture-open", open_lib, &open_item, 10 * GRID_NM)]
    {
        session.execute("library.load_source", &json!({"source":source,"documents":library})).unwrap();
        let symbol = session.libraries().symbol(&item.library, &item.id, item.revision).unwrap();
        let digest = pcbcraft_engine::library::sources::symbol_digest(&symbol).unwrap();
        session
            .apply(
                PLACE_SYMBOL,
                &json!({"library":item.library,"definition":item.id,"definition_revision":item.revision,"definition_digest":digest,"x_nm":x_nm,"y_nm":0,"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    let mut docs = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut entry: Value = serde_json::from_slice(&docs[ENTRY_POINT]).unwrap();
    let path = entry["sheets"][0]["file"].as_str().unwrap().to_owned();
    let mut sheet: Value = serde_json::from_slice(&docs[&path]).unwrap();
    let clean_comp = entry["components"][0].clone();
    let open_comp = entry["components"][1].clone();
    let clean_sym = sheet["symbols"][0].clone();
    let open_sym = sheet["symbols"][1].clone();
    let prefix = clean_comp["reference"].as_str().unwrap().trim_end_matches(|c: char| c.is_ascii_digit()).to_owned();
    let clean_count = total_components - late_findings;
    let mut components = Vec::with_capacity(total_components);
    let mut symbols = Vec::with_capacity(total_components);
    for index in 0..total_components {
        let component_id = 2 * index + 1;
        let (base_comp, base_sym) = if index < clean_count { (&clean_comp, &clean_sym) } else { (&open_comp, &open_sym) };
        let mut part = base_comp.clone();
        part["id"] = json!(component_id);
        part["reference_number"] = json!(index + 1);
        part["reference"] = json!(format!("{prefix}{}", index + 1));
        components.push(part);
        let mut placement = base_sym.clone();
        placement["id"] = json!(component_id + 1);
        placement["component"] = json!(component_id);
        let x = (index % SIDE) as i64 * 10 * GRID_NM;
        let y = (index / SIDE) as i64 * 10 * GRID_NM;
        assert!(x.max(y) <= MAX_CENTER_NM);
        placement["x_nm"] = json!(x);
        placement["y_nm"] = json!(y);
        symbols.push(placement);
    }
    entry["components"] = Value::Array(components);
    sheet["symbols"] = Value::Array(symbols);
    entry["numeric_id_high_water"] = json!(2 * total_components);
    docs.insert(ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
    docs.insert(path, serde_json::to_vec(&sheet).unwrap());
    decode_documents(&docs).unwrap()
}

/// With 1,000 components and 256 findings on the last 256 components, the ERC dialog resolves
/// each finding's label once via keyed lookup and performs zero component lookups on a second
/// unchanged frame, rebuilding once on Run again and clearing its cache when stale.
#[test]
fn erc_dialog_uses_keyed_component_lookups_once_per_report_for_late_targets() {
    let project = late_target_erc_project(1000, 256);
    assert_eq!(project.components().count(), 1000);
    let mut app = PcbApp::default();
    app.parts.open = false;
    app.properties_open = false;
    app.browser.open = false;
    app.home = false;
    app.session.open_snapshot(project);
    let sheet = app.session.project().unwrap().sheet_target();
    app.views.active.open_document(crate::editor_view::DocumentTarget::Sheet(sheet), &app.session);
    for view in app.views.all_mut() {
        view.filters_open = false;
    }
    let mut h = Harness::builder().with_max_steps(128).with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();

    crate::no_connect::ERC_ROW_COMPONENT_LOOKUPS.set(0);
    open_erc(&mut h);
    let (report, status) = h.state().session.erc_report().unwrap();
    assert_eq!(status, pcbcraft_engine::erc::Status::Current);
    let check = report.no_connect().unwrap();
    assert_eq!((check.total_markers, check.total_findings, check.findings.len()), (0, 256, 256));
    assert!(!check.truncated, "all 256 late-target findings fit without truncation");
    assert_eq!(check.findings.first().unwrap().target, no_connect::Target { part: "component-1489".into(), terminal: "1".into() });
    assert_eq!(check.findings.last().unwrap().target, no_connect::Target { part: "component-1999".into(), terminal: "1".into() });
    let snapshot = h.state().session.project().unwrap();
    assert_eq!(snapshot.component_by_id("component-1489").unwrap().reference(), "U745");
    assert_eq!(snapshot.component_by_id("component-1999").unwrap().reference(), "U1000");
    assert_eq!(crate::no_connect::ERC_ROW_COMPONENT_LOOKUPS.get(), 256, "first report resolves each finding once via keyed lookup");
    h.get_by_label("No-connect markers: 0 · Findings: 256");
    h.get_by_label("Show U745 pin 1");

    crate::no_connect::ERC_ROW_COMPONENT_LOOKUPS.set(0);
    h.step();
    assert_eq!(crate::no_connect::ERC_ROW_COMPONENT_LOOKUPS.get(), 0, "an unchanged frame reuses cached rows with zero component lookups");
    h.get_by_label("Show U745 pin 1");

    crate::no_connect::ERC_ROW_COMPONENT_LOOKUPS.set(0);
    click(&mut h, "Run again");
    assert_eq!(crate::no_connect::ERC_ROW_COMPONENT_LOOKUPS.get(), 256, "Run again rebuilds rows once for the fresh report");

    crate::no_connect::ERC_ROW_COMPONENT_LOOKUPS.set(0);
    h.step();
    assert_eq!(crate::no_connect::ERC_ROW_COMPONENT_LOOKUPS.get(), 0, "unchanged frame after Run again reuses cached rows");

    crate::no_connect::ERC_ROW_COMPONENT_LOOKUPS.set(0);
    h.state_mut().run("project.rename", &json!({"name":"Changed"}));
    h.run();
    assert_eq!(crate::no_connect::ERC_ROW_COMPONENT_LOOKUPS.get(), 0, "stale report drops cached rows without querying components");
    h.get_by_label("The schematic changed since this check. Run again to refresh.");
    assert!(h.query_by_label("Show U745 pin 1").is_none());
}

/// Drive the editor frame loop until the in-flight ERC runner finishes, then settle layout.
fn finish_erc(h: &mut Harness<'_, PcbApp>) {
    for _ in 0..1024 {
        if !h.state().erc_pending() {
            break;
        }
        h.step();
    }
    assert!(!h.state().erc_pending(), "ERC did not finish within bounded frames");
    h.run();
}

/// Generate independent authored conflicts across four sheets using the shared commands.
fn named_pairs(pairs_per_sheet: i64) -> Harness<'static, PcbApp> {
    use pcbcraft_engine::{DRAW_WIRE, net_labels, schematic::GRID_NM, sheets::CREATE_SHEET};
    let mut app = PcbApp::default();
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    let mut add = |command, mut params: Value| {
        params["expected_revision"] = json!(app.session.revision());
        app.session.apply(command, &params).unwrap();
    };
    for sheet in 1..4 {
        add(CREATE_SHEET, json!({"name":format!("Sheet {sheet}")}));
    }
    let sheets: Vec<_> = app.session.project().unwrap().sheets().map(|info| info.target).collect();
    for (page, sheet) in (0..).zip(sheets) {
        for pair in 0..pairs_per_sheet {
            let address = 4 * pairs_per_sheet - 1 - (page * pairs_per_sheet + pair);
            let mut ends = Vec::new();
            let (x, y) = ((pair % 16) * 5 * GRID_NM, (pair / 16) * 3 * GRID_NM);
            for (prefix, dx) in [('A', 0), ('B', GRID_NM)] {
                let revision = app.session.revision();
                app.session
                    .apply(
                        net_labels::ADD,
                        &json!({"sheet":sheet.id(),"name":format!("{prefix}{address:03}"),"style":"local","x_nm": x + dx,"y_nm": y,"expected_revision":revision}),
                    )
                    .unwrap();
                let own = app.session.project().unwrap().for_sheet(sheet).unwrap();
                ends.push(own.net_labels().last().unwrap().inspect()["endpoint"].clone());
            }
            let revision = app.session.revision();
            app.session.apply(DRAW_WIRE, &json!({"sheet":sheet.id(),"from":ends[0],"to":ends[1],"bends":[],"expected_revision":revision})).unwrap();
        }
    }
    for view in app.views.all_mut() {
        view.filters_open = false;
    }
    let mut h = Harness::builder().with_max_steps(512).with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h
}

/// Analyze → ERC sees 500 conflicts in reverse key order, but builds only 256 details. Editing
/// mid-run withholds that result; Cancel withholds the next one even on an unchanged head.
#[test]
fn erc_editor_bounds_detail_work_and_rejects_canceled_or_obsolete_runs() {
    let mut h = named_pairs(125);
    let rev_before = h.state().session.revision();
    h.state_mut().run_erc();
    h.run_steps(2);
    assert!(h.state().erc_pending(), "500-conflict check must stay in flight across frames");
    assert!(h.state().session.erc_report().is_none());
    assert!(h.query_by_label_contains(&format!("Checking revision {rev_before}")).is_some());
    h.get_by_label("Cancel check");

    h.state_mut().run("project.rename", &json!({"name":"Changed during check"}));
    let snapshot = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    let inspected = h.state().session.inspect();
    finish_erc(&mut h);
    assert!(h.state().session.erc_report().is_none());
    h.get_by_label("Schematic changed; check canceled.");
    assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().session.inspect(), inspected);

    queue_click(&mut h, "Run again");
    h.step();
    h.step();
    assert!(h.state().erc_pending(), "rerun on 500 conflicts stays in flight");
    queue_click(&mut h, "Cancel check");
    h.step();
    h.step();
    assert!(!h.state().erc_pending());
    h.get_by_label("Check canceled");
    assert!(h.state().session.erc_report().is_none());
    assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().session.inspect(), inspected);

    queue_click(&mut h, "Run again");
    h.step();
    h.step();
    finish_erc(&mut h);
    assert_eq!(h.state().erc_last_name_details_built(), Some(256), "discarded conflicts must not construct detail");
    let (report, status) = h.state().session.erc_report().unwrap();
    assert_eq!((report.revision, status), (revision, pcbcraft_engine::erc::Status::Current));
    let names = report.net_names().unwrap();
    assert_eq!((names.total_findings, names.findings.len()), (500, 256));
    for (index, finding) in names.findings.iter().enumerate() {
        assert_eq!(finding.key, format!("multiple_net_names/A{index:03}"));
        assert_eq!(finding.names.len(), 2);
        assert!(finding.names.iter().all(|name| name.total_placements == 1 && name.placements.len() == 1));
    }
    h.step();
    assert!(Arc::ptr_eq(&report, &h.state().session.erc_report().unwrap().0), "no duplicate publish on refresh");
    assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
}

/// Count the exact render path across repeated frames. The first visible conflicts come from
/// the final project sheet, where a linear lookup would visit all four sheets for each row.
#[test]
fn erc_editor_indexes_sheet_names_once_across_repeat_renders() {
    let mut h = named_pairs(1);
    let (before, _) = crate::no_connect::sheet_work();
    open_erc(&mut h);
    finish_erc(&mut h);
    let (indexed, mut looked_up) = crate::no_connect::sheet_work();
    assert_eq!(indexed - before, 4);
    h.get_by_label("Show A000");
    assert!(h.query_by_label_contains("A000 · Sheet 3 ·").is_some());
    for _ in 0..4 {
        h.step();
        let (index_next, lookup_next) = crate::no_connect::sheet_work();
        assert_eq!(indexed, index_next, "unchanged reports must not rebuild their lookup");
        assert!((1..=16).contains(&(lookup_next - looked_up)), "one lookup per visible placement");
        looked_up = lookup_next;
    }
}

/// One conflict shows the resolved name, rule and both locations in the display unit.
/// Visiting either location leaves the revision and saved report unchanged.
#[test]
fn erc_dialog_shows_the_resolution_and_visits_both_conflicting_labels() {
    use pcbcraft_engine::{DRAW_WIRE, net_labels, schematic::GRID_NM};
    let mut app = PcbApp::default();
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    let project = app.session.project().unwrap();
    let target = project.sheet_target();
    let sheet = target.id();
    let sheet_name = project.sheet_name().to_owned();
    let placements = [("SDA", 0), ("I2C_DATA", 10 * GRID_NM)];
    let mut ends = Vec::new();
    for (name, x) in placements {
        app.run(net_labels::ADD, &json!({"sheet":sheet,"name":name,"style":"local","x_nm":x,"y_nm":0,"expected_revision":app.session.revision()}));
        let label = app.session.project().unwrap().for_sheet(target).unwrap().net_labels().last().unwrap().clone();
        ends.push((label.inspect()["endpoint"].clone(), label.id));
    }
    app.run(DRAW_WIRE, &json!({"sheet":sheet,"from":ends[0].0,"to":ends[1].0,"bends":[],"expected_revision":app.session.revision()}));
    let revision = app.session.revision();
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    open_erc(&mut h);
    finish_erc(&mut h);
    let (report, _) = h.state().session.erc_report().unwrap();
    assert_eq!(report.net_names().unwrap().total_findings, 1);
    h.get_by_label("Net name conflicts: 1");
    h.get_by_label("Net has more than one name · net I2C_DATA");
    h.get_by_label("Resolved name: I2C_DATA · Rule: UTF-8 bytewise smallest name");
    assert!(h.query_by_label("No problems found.").is_none());
    assert!(h.query_by_label("Remove marker").is_none(), "a name conflict has no marker to remove");
    h.get_by_label(&format!("SDA · {sheet_name} · (0.00, 0.00) mil"));
    h.get_by_label(&format!("I2C_DATA · {sheet_name} · (500.00, 0.00) mil"));
    click(&mut h, "Close");
    click(&mut h, "Units: mil");
    h.get_by_label("Units: mm");
    let mm = ["0.0000", "12.7000"];
    for (((name, x), (_, label)), x_mm) in placements.into_iter().zip(ends).zip(mm) {
        if matches!(h.state().dialog, Dialog::None) {
            let source = h.state().views.active.input(&h.state().session).unwrap();
            h.state_mut().dialog = Dialog::NoConnects(Box::new(crate::no_connect::Inspection::new(source)));
            h.run();
        }
        h.get_by_label(&format!("{name} · {sheet_name} · ({x_mm}, 0.0000) mm"));
        click(&mut h, &format!("Show {name}"));
        assert!(matches!(h.state().dialog, Dialog::None));
        let view = &h.state().views.active;
        assert_eq!(view.schematic.selection.single_net_label(), Some(label), "Show selects {name}");
        #[cfg(not(target_arch = "wasm32"))]
        {
            let center = view.camera.center();
            assert!(center.x_nm.abs_diff(x) <= 100 && center.y_nm.abs_diff(0) <= 100, "Show centers on {name}: {center:?}");
        }
        assert_eq!(h.state().session.revision(), revision, "checking and showing edit nothing");
        assert!(Arc::ptr_eq(&report, &h.state().session.erc_report().unwrap().0), "Show uses the kept report");
    }
}

/// Labels CLK and clk show one label name row with the count line; Show selects the first
/// spelling's label, and the row has no Remove marker.
#[test]
fn erc_dialog_lists_a_case_only_label_conflict() {
    use pcbcraft_engine::net_labels;
    let mut app = PcbApp::default();
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    let target = app.session.project().unwrap().sheet_target();
    let mut ids = Vec::new();
    for (name, x) in [("clk", 0), ("CLK", 10 * pcbcraft_engine::schematic::GRID_NM)] {
        app.run(
            net_labels::ADD,
            &json!({"sheet":target.id(),"name":name,"style":"local","x_nm":x,"y_nm":0,"expected_revision":app.session.revision()}),
        );
        ids.push(app.session.project().unwrap().for_sheet(target).unwrap().net_labels().last().unwrap().id);
    }
    let revision = app.session.revision();
    let snapshot = app.session.snapshot().unwrap();
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    open_erc(&mut h);
    finish_erc(&mut h);
    h.get_by_label("Label name conflicts: 1");
    h.get_by_label("Net name conflicts: 0");
    assert!(h.query_by_label_contains("Names differ only in case").is_some(), "the row names the rule");
    assert!(h.query_by_label("Remove marker").is_none());
    click(&mut h, "Show CLK");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().views.active.schematic.selection.single_net_label(), Some(ids[1]), "the CLK label is selected");
    assert_eq!(h.state().session.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
}

/// A local EN label and a global EN label on different sheets show one local/global row;
/// Show visits the first listed placement without editing the project.
#[test]
fn erc_dialog_lists_a_local_global_label_conflict() {
    use pcbcraft_engine::{net_labels, sheets::CREATE_SHEET};
    let mut app = PcbApp::default();
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    app.run(CREATE_SHEET, &json!({"name":"Second","expected_revision":app.session.revision()}));
    let sheets: Vec<_> = app.session.project().unwrap().sheets().map(|sheet| sheet.target).collect();
    app.run(
        net_labels::ADD,
        &json!({"sheet":sheets[0].id(),"name":"EN","style":"local","x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}),
    );
    let local_id = app.session.project().unwrap().for_sheet(sheets[0]).unwrap().net_labels().last().unwrap().id;
    app.run(
        net_labels::ADD,
        &json!({"sheet":sheets[1].id(),"name":"EN","style":"global","x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}),
    );
    let revision = app.session.revision();
    let snapshot = app.session.snapshot().unwrap();
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    open_erc(&mut h);
    finish_erc(&mut h);
    h.get_by_label("Label name conflicts: 1");
    assert!(h.query_by_label_contains("Same name used by local and global labels").is_some());
    assert!(h.query_by_label("Remove marker").is_none());
    click(&mut h, "Show EN");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().views.active.schematic.selection.single_net_label(), Some(local_id), "the local EN label is selected");
    assert_eq!(h.state().session.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
}

/// A 64-spelling case-only finding with a long label name stays within the 540px dialog width,
/// keeps single-line button height, shows the full button label on hover, preserves its
/// revision-scoped handle, and navigates to the first placement without editing the project.
#[test]
fn erc_dialog_bounds_long_label_conflict_show_button() {
    use pcbcraft_engine::{net_labels, schematic::GRID_NM};
    const PREFIX: &str = "signal_clock_distribution_bus_channel_alpha_beta_gamma_delta_epsilon_zeta_eta_theta_iota_kappa_";
    const TAIL: [char; 6] = ['a', 'b', 'c', 'd', 'e', 'f'];
    let mut app = PcbApp::default();
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    let target = app.session.project().unwrap().sheet_target();
    let mut first_name = String::new();
    let mut first_id = None;
    for bits in 0u8..64 {
        let mut name = String::from(PREFIX);
        for (bit, ch) in TAIL.into_iter().enumerate() {
            name.push(if (bits & (1 << bit)) != 0 { ch.to_ascii_uppercase() } else { ch });
        }
        let x = i64::from(bits % 16) * 4 * GRID_NM;
        let y = i64::from(bits / 16) * 4 * GRID_NM;
        app.run(
            net_labels::ADD,
            &json!({"sheet":target.id(),"name":name,"style":"local","x_nm":x,"y_nm":y,"expected_revision":app.session.revision()}),
        );
        assert!(app.message.is_none(), "{:?}", app.message);
        let id = app.session.project().unwrap().for_sheet(target).unwrap().net_labels().last().unwrap().id;
        if bits == 63 {
            first_name = name;
            first_id = Some(id);
        }
    }
    let revision = app.session.revision();
    let snapshot = app.session.snapshot().unwrap();
    let mut h = Harness::builder().with_max_steps(128).with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    #[cfg(not(target_arch = "wasm32"))]
    {
        h.state_mut().automation.observing = true;
    }
    h.run();
    open_erc(&mut h);
    finish_erc(&mut h);
    let (report, _) = h.state().session.erc_report().unwrap();
    let label_report = report.label_names().unwrap();
    assert_eq!(label_report.findings.len(), 1);
    assert_eq!(label_report.findings[0].names.len(), 64);
    assert_eq!(label_report.findings[0].names[0].name, first_name);
    h.get_by_label("Label name conflicts: 1");
    let button_label = format!("Show {first_name}");
    let button_rect = h.get_by_label(&button_label).rect();
    assert!(button_rect.width() <= 540., "Show button must stay inside the 540px dialog: {button_rect:?}");
    assert!(
        button_rect.height() <= Tokens::get().control_height + 1.,
        "Show button must stay single-line inside fixed-height scroll rows: {button_rect:?}"
    );
    #[cfg(not(target_arch = "wasm32"))]
    {
        let handle = format!("erc_report:report:{revision}:label:0:show");
        assert!(
            pcbcraft_chrome::automation::targets(&h.ctx).iter().any(|target| target.name == handle && target.enabled),
            "bounded Show button must keep its revision-scoped automation handle {handle}"
        );
    }
    h.ctx.global_style_mut(|style| {
        style.interaction.tooltip_delay = 0.0;
        style.interaction.show_tooltips_only_when_still = false;
    });
    let painted = |h: &Harness<'_, PcbApp>, text: &str| {
        h.output().shapes.iter().filter(|shape| matches!(&shape.shape, egui::Shape::Text(glyphs) if glyphs.galley.job.text == text)).count()
    };
    h.hover_at(egui::Pos2::ZERO);
    h.run_steps(2);
    let before_hover = painted(&h, &button_label);
    h.hover_at(button_rect.center());
    h.run_steps(3);
    assert_eq!(painted(&h, &button_label), before_hover + 1, "hovering the bounded Show button displays its full tooltip");
    h.get_by_role_and_label(egui::Role::Button, &button_label).click();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().views.active.schematic.selection.single_net_label(), first_id);
    assert_eq!(h.state().session.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
}

/// The ERC dialog resolves component references via a single index pass and caches the built rows
/// for the current report snapshot: steady-state frames do not rebuild rows, edits drop the cache,
/// and Run again rebuilds it once for the new report.
#[test]
fn erc_dialog_caches_indexed_rows_across_frames_and_large_schematics() {
    let mut app = PcbApp::default();
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    for index in 0..200 {
        let revision = app.session.revision();
        app.run(
            PLACE_SYMBOL,
            &json!({"definition":"header-4","x_nm":(index % 20) * 40_000_000,"y_nm":(index / 20) * 40_000_000,"expected_revision":revision}),
        );
        assert!(app.message.is_none(), "{:?}", app.message);
    }
    for view in app.views.all_mut() {
        view.filters_open = false;
    }
    let mut h = Harness::builder().with_max_steps(128).with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    open_erc(&mut h);
    let Dialog::NoConnects(inspection) = &h.state().dialog else { panic!("the ERC dialog is open") };
    assert_eq!(inspection.row_builds, 1);
    assert!(inspection.has_cached_rows());
    h.get_by_label("No-connect markers: 0 · Findings: 800");
    h.get_by_label("J1 pin 1 · Unconnected pin");

    for _ in 0..5 {
        h.run();
    }
    let Dialog::NoConnects(inspection) = &h.state().dialog else { panic!("the ERC dialog stays open") };
    assert_eq!(inspection.row_builds, 1, "steady-state frames reuse cached rows without rebuilding");

    h.state_mut().run("project.rename", &json!({"name":"Changed"}));
    h.run();
    let Dialog::NoConnects(inspection) = &h.state().dialog else { panic!("the stale ERC dialog stays open") };
    assert!(!inspection.has_cached_rows(), "a stale report drops cached rows");
    assert_eq!(inspection.row_builds, 1);

    click(&mut h, "Run again");
    h.run();
    let Dialog::NoConnects(inspection) = &h.state().dialog else { panic!("the refreshed ERC dialog stays open") };
    assert!(inspection.has_cached_rows());
    assert_eq!(inspection.row_builds, 2, "Run again rebuilds cached rows once for the fresh report");

    for _ in 0..3 {
        h.run();
    }
    let Dialog::NoConnects(inspection) = &h.state().dialog else { panic!("the refreshed ERC dialog stays open") };
    assert_eq!(inspection.row_builds, 2);
}

/// Long ERC finding summaries that truncate in a narrow dialog reveal their full text on hover.
#[test]
fn erc_dialog_truncated_finding_label_shows_full_text_on_hover() {
    let mut h = editor(300., true);
    h.ctx.global_style_mut(|style| {
        style.interaction.tooltip_delay = 0.0;
        style.interaction.show_tooltips_only_when_still = false;
    });
    let symbol = h.state().session.project().unwrap().symbols()[0].id();
    let revision = h.state().session.revision();
    let long_ref = "CONNECTOR_MAIN_BOARD_HEADER_0001";
    h.state_mut()
        .run(pcbcraft_engine::SET_SYMBOL_FIELDS, &json!({"symbol":symbol,"reference":long_ref,"value":"Header","expected_revision":revision}));
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    h.run();

    h.state_mut().run_erc();
    h.run();

    let summary = format!("{long_ref} pin 1 · Unconnected pin");
    let painted_full = |h: &Harness<'_, PcbApp>| {
        h.output()
            .shapes
            .iter()
            .filter(|shape| matches!(&shape.shape, egui::Shape::Text(glyphs) if glyphs.galley.job.text == summary && !glyphs.galley.elided))
            .count()
    };
    let painted_truncated = |h: &Harness<'_, PcbApp>| {
        h.output()
            .shapes
            .iter()
            .any(|shape| matches!(&shape.shape, egui::Shape::Text(glyphs) if glyphs.galley.job.text == summary && glyphs.galley.elided))
    };
    assert!(painted_truncated(&h), "long finding summary should truncate in the narrow dialog");
    assert_eq!(painted_full(&h), 0, "full untruncated summary is not painted before hover");

    let row_label = h.get_by_label(summary.as_str()).rect();
    h.hover_at(row_label.center());
    h.run_steps(3);
    assert_eq!(painted_full(&h), 1, "hovering the truncated finding label shows the full summary tooltip");
}

/// Unmatched hierarchical label findings appear in the ERC dialog with Show navigation and no
/// Remove marker action, opening the sheet that owns the label, and clear once placed on a parent.
#[test]
fn erc_dialog_lists_hierarchy_pairing_findings_and_navigates() {
    use pcbcraft_engine::{
        hierarchy::{ADD_LABEL, PLACE_SHEET},
        sheets::CREATE_SHEET,
    };
    let mut app = PcbApp::default();
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    let main = app.session.project().unwrap().sheet_target();
    app.run(CREATE_SHEET, &json!({"name": "Sub", "expected_revision": app.session.revision()}));
    let sub = app.session.project().unwrap().sheets().find(|sheet| sheet.name == "Sub").unwrap().target;
    app.run(ADD_LABEL, &json!({"sheet": sub.id(), "name": "CLK", "direction": "input", "x_nm": 5_080_000, "y_nm": 2_540_000, "expected_revision": app.session.revision()}));
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    open_erc(&mut h);
    h.get_by_label("No-connect markers: 0 · Findings: 1");
    h.get_by_label("CLK (Sub) · Hierarchical label has no parent sheet placement");
    assert!(h.query_by_label("Remove marker").is_none());
    click(&mut h, "Show CLK (Sub)");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().views.active.target(), Some(crate::editor_view::DocumentTarget::Sheet(sub)));

    let revision = h.state().session.revision();
    h.state_mut().run(PLACE_SHEET, &json!({"sheet": main.id(), "child": sub.id(), "x_nm": 10_160_000, "y_nm": 0, "expected_revision": revision}));
    h.run();
    open_erc(&mut h);
    h.get_by_label("No-connect markers: 0 · Findings: 0");
    h.get_by_label("No problems found.");
}

/// The dialog starts at Ignore, applies a new severity on Run again, and navigates to the
/// finding without publishing an edit or replacing the shared report on selection alone.
#[test]
fn erc_dialog_reruns_with_the_selected_lone_label_severity() {
    use pcbcraft_engine::{erc::Severity, net_labels};
    let mut app = PcbApp::default();
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    let target = app.session.project().unwrap().sheet_target();
    let sheet = target.id();
    app.run(net_labels::ADD, &json!({"sheet":sheet,"name":"SPARE","style":"global","x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}));
    let id = app.session.project().unwrap().for_sheet(target).unwrap().net_labels().last().unwrap().id;
    let revision = app.session.revision();
    let snapshot = app.session.snapshot().unwrap();
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    open_erc(&mut h);
    finish_erc(&mut h);
    let ignored = h.state().session.erc_report().unwrap().0;
    assert_eq!(ignored.severities.lone_global_label, Severity::Ignore);
    h.get_by_label("No problems found.");
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Lone global label").click();
    h.run();
    click(&mut h, "Warning");
    assert!(Arc::ptr_eq(&ignored, &h.state().session.erc_report().unwrap().0));
    click(&mut h, "Run again");
    finish_erc(&mut h);
    let raised = h.state().session.erc_report().unwrap().0;
    assert_eq!(raised.severities.lone_global_label, Severity::Warning);
    h.get_by_label("name SPARE · Warning: Global label used only once");
    click(&mut h, "Show SPARE");
    assert_eq!(h.state().views.active.schematic.selection.single_net_label(), Some(id));
    assert_eq!(h.state().session.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
}

/// Rerunning ERC after submitting a waiver or saving Voltage Ratings keeps the lone global label
/// severity that the ERC dialog ran with instead of resetting it to Ignore.
#[test]
fn erc_dialog_keeps_lone_label_severity_across_waiver_and_rating_reruns() {
    use pcbcraft_engine::{erc::Severity, net_labels};
    let mut h = marked_editor();
    let sheet = h.state().session.project().unwrap().sheet_target().id();
    let rev = h.state().session.revision();
    h.state_mut().run(net_labels::ADD, &json!({"sheet":sheet,"name":"SPARE","style":"global","x_nm":0,"y_nm":10_160_000,"expected_revision":rev}));
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();

    click(&mut h, "Analyze");
    queue_click(&mut h, "Run electrical rules check");
    h.step();
    finish_erc(&mut h);
    assert_eq!(h.state().session.erc_report().unwrap().0.severities.lone_global_label, Severity::Ignore);
    assert!(h.query_by_label("name SPARE · Warning: Global label used only once").is_none());

    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Lone global label").click();
    h.run();
    click(&mut h, "Warning");
    queue_click(&mut h, "Run again");
    h.step();
    finish_erc(&mut h);
    let raised = h.state().session.erc_report().unwrap().0;
    assert_eq!(raised.severities.lone_global_label, Severity::Warning);
    h.get_by_label("name SPARE · Warning: Global label used only once");

    let key = raised.no_connect().unwrap().findings[0].key.clone();
    live_click(&mut h, &format!("dialog:no_connect_check:waive:{key}"));
    h.event(egui::Event::Text("Spare pin".into()));
    h.run();
    queue_click(&mut h, "Waive");
    h.step();
    finish_erc(&mut h);
    let after_waive = h.state().session.erc_report().unwrap().0;
    assert_eq!(after_waive.severities.lone_global_label, Severity::Warning);
    assert_eq!(after_waive.waived.len(), 1);
    assert!(after_waive.label_names().unwrap().findings.iter().any(|f| f.key == "lone_global_label/SPARE"));
    h.get_by_label("name SPARE · Warning: Global label used only once");

    click(&mut h, "Voltage ratings…");
    queue_click(&mut h, "OK");
    h.step();
    finish_erc(&mut h);
    let after_ratings = h.state().session.erc_report().unwrap().0;
    assert_eq!(after_ratings.severities.lone_global_label, Severity::Warning);
    assert!(after_ratings.label_names().unwrap().findings.iter().any(|f| f.key == "lone_global_label/SPARE"));
    h.get_by_label("name SPARE · Warning: Global label used only once");
}

/// A run whose only finding a waiver accepts says how many findings were waived instead of
/// claiming that nothing was found.
#[test]
fn erc_dialog_counts_waived_findings_instead_of_no_problems() {
    use pcbcraft_engine::{erc, hierarchy::ADD_LABEL, sheets::CREATE_SHEET};
    let mut app = PcbApp::default();
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    app.run(CREATE_SHEET, &json!({"name": "Sub", "expected_revision": app.session.revision()}));
    let sub = app.session.project().unwrap().sheets().find(|sheet| sheet.name == "Sub").unwrap().target;
    app.run(ADD_LABEL, &json!({"sheet": sub.id(), "name": "CLK", "direction": "input", "x_nm": 5_080_000, "y_nm": 2_540_000, "expected_revision": app.session.revision()}));
    app.run(erc::RUN, &json!({}));
    let key = app.session.erc_report().unwrap().0.hierarchy_pairing().unwrap().findings[0].key.clone();
    app.run(
        erc::waivers::WAIVE,
        &json!({"finding": {"key": key}, "reason": "Driven by the test fixture", "expected_revision": app.session.revision()}),
    );
    assert_eq!(app.message, None);
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    open_erc(&mut h);
    h.get_by_label("No-connect markers: 0 · Findings: 0");
    h.get_by_label("Waived: 1 · Stale waivers: 0");
    assert!(h.query_by_label("No problems found.").is_none(), "an accepted finding is still reported");
    assert_eq!(h.state().session.erc_report().unwrap().0.waived[0].reason, "Driven by the test fixture");
}
