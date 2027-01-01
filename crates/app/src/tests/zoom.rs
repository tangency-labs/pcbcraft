//! Sample real canvas navigation frame by frame instead of waiting for motion to settle.
use super::*;

/// A new empty PCB has a useful physical drawing scale; empty Fit restores it, while pane
/// switching, saved-view restoration and ordinary edits preserve deliberate navigation.
#[test]
fn empty_boards_start_close_and_keep_remembered_navigation() {
    let mut h = harness();
    h.state_mut().start_new_project_in(Workspace::Board);
    h.run();
    assert_eq!(h.state().views.active.camera.zoom(), 4.0);
    let initial = h.state().session.snapshot().unwrap();
    h.state_mut().views.active.camera.set_zoom(12.0);
    h.state_mut().views.active.camera.center_on(pcbcraft_engine::schematic::Point { x_nm: 4_000_000, y_nm: -2_000_000 });
    let remembered = h.state().views.active.camera.saved_state();
    let app = h.state_mut();
    app.views.active.switch(Workspace::Schematic, &app.session);
    assert_eq!(h.state().views.active.camera.zoom(), 1.0);
    let app = h.state_mut();
    app.views.active.switch(Workspace::Board, &app.session);
    h.run();
    assert_eq!(h.state().views.active.camera.saved_state(), remembered);
    let saved = h.state().views.active.saved_state(&h.state().session).unwrap();
    let restored = crate::editor_view::EditorView::from_state(ViewId(99), &saved, &h.state().session);
    assert_eq!(restored.camera.saved_state(), remembered);
    assert!(std::sync::Arc::ptr_eq(&initial, &h.state().session.snapshot().unwrap()));
    h.state_mut().run("project.rename", &json!({"name":"Still empty"}));
    h.run();
    assert_eq!(h.state().views.active.camera.saved_state(), remembered);
    h.state_mut().views.active.camera.request_fit();
    h.run();
    assert_eq!(h.state().views.active.camera.zoom(), 4.0);
    assert_eq!(h.state().views.active.camera.center(), pcbcraft_engine::schematic::Point { x_nm: 0, y_nm: 0 });
    h.state_mut().start_new_project_in(Workspace::Board);
    h.run();
    assert_eq!(h.state().views.active.camera.zoom(), 4.0);
}

/// Wheel zoom traverses intermediate scales and keeps its anchor fixed in either workspace,
/// while a pinch follows the fingers in its input frame. Navigation never edits the project.
#[test]
fn wheel_zoom_is_continuous_and_pinch_is_immediate() {
    for workspace in [Workspace::Schematic, Workspace::Board] {
        for around in [ZoomAround::Pointer, ZoomAround::Center] {
            let mut app = PcbApp::default();
            app.start_new_project_in(workspace);
            app.preferences.navigation.zoom_around = around;
            let mut h = Harness::builder()
                .with_step_dt(1. / 60.)
                .with_max_steps(20)
                .with_size(egui::vec2(1400., 900.))
                .build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
            h.run();
            let before = h.state().session.snapshot().unwrap();
            let name = if workspace == Workspace::Board { "PCB canvas" } else { "Schematic canvas" };
            let rect = h.get_by_label(name).rect();
            let pointer = rect.center() + egui::vec2(31., -17.);
            h.hover_at(pointer);
            h.run();
            let anchor = if around == ZoomAround::Pointer { pointer } else { rect.center() };
            let model = h.state().views.active.camera.unsnapped(anchor, rect);
            let initial = h.state().views.active.camera.zoom();
            let target = initial * 0.32_f32.exp();
            h.event(wheel(2.));
            let mut previous = initial;
            for _ in 0..3 {
                h.step();
                let camera = &h.state().views.active.camera;
                assert!(
                    camera.zoom() > previous && camera.zoom() < target,
                    "{workspace:?} {around:?}: {previous} -> {} (target {target})",
                    camera.zoom()
                );
                assert!(camera.screen(model, rect).distance(anchor) < 0.002);
                previous = camera.zoom();
            }
            h.run();
            assert!((h.state().views.active.camera.zoom() - target).abs() < 1e-6);
            h.event(egui::Event::Zoom(1.2));
            h.step();
            assert!((h.state().views.active.camera.zoom() - target * 1.2).abs() < 1e-6);
            h.run();
            assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
        }
    }
}

/// Leaving the canvas stops its wheel tail, and returning cannot replay scroll input from
/// a panel. Changed navigation settings, an editing click or focus loss stop it too.
#[test]
fn pending_zoom_does_not_cross_input_owners() {
    let mut h = harness();
    new_project(&mut h);
    let pointer = canvas_center(&h);
    h.hover_at(pointer);
    h.run();
    h.event(wheel(2.));
    h.step();
    let stopped = h.state().views.active.camera.zoom();
    let browser = h.get_by_label("Main").rect().center();
    h.hover_at(browser);
    h.run();
    h.event(wheel(3.));
    h.run();
    h.hover_at(pointer);
    h.run();
    assert_eq!(h.state().views.active.camera.zoom(), stopped);
    h.event(wheel(2.));
    h.step();
    let stopped = h.state().views.active.camera.zoom();
    h.state_mut().preferences.navigation.scroll = ScrollAction::Pan;
    h.run();
    assert_eq!(h.state().views.active.camera.zoom(), stopped);
    h.state_mut().preferences.navigation = Navigation::default();
    for focus_loss in [false, true] {
        h.event(wheel(2.));
        h.step();
        let stopped = h.state().views.active.camera.zoom();
        if focus_loss {
            h.input_mut().focused = false;
            h.event(egui::Event::WindowFocused(false));
        } else {
            h.event(egui::Event::PointerButton { pos: pointer, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
        }
        h.run();
        assert_eq!(h.state().views.active.camera.zoom(), stopped);
        if focus_loss {
            h.input_mut().focused = true;
            h.event(egui::Event::WindowFocused(true));
        } else {
            h.event(egui::Event::PointerButton { pos: pointer, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        }
        h.run();
        assert_eq!(h.state().views.active.camera.zoom(), stopped);
    }
}

/// Use the same line-based notch events delivered by an ordinary mouse wheel.
fn wheel(lines: f32) -> egui::Event {
    egui::Event::MouseWheel {
        source: egui::MouseWheelSource::Unknown,
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0., lines),
        phase: egui::TouchPhase::Move,
        modifiers: Modifiers::NONE,
    }
}

/// With middle-button drag set to zoom, dragging up magnifies about the press point and
/// dragging down shrinks again, in either workspace, without moving that point or editing.
#[test]
fn middle_drag_zooms_around_the_press_point_when_enabled() {
    for workspace in [Workspace::Schematic, Workspace::Board] {
        let mut app = PcbApp::default();
        app.start_new_project_in(workspace);
        app.preferences.navigation.middle_drag_zoom = true;
        let mut h = Harness::builder()
            .with_step_dt(1. / 60.)
            .with_max_steps(20)
            .with_size(egui::vec2(1400., 900.))
            .build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        let before = h.state().session.snapshot().unwrap();
        let name = if workspace == Workspace::Board { "PCB canvas" } else { "Schematic canvas" };
        let rect = h.get_by_label(name).rect();
        let start = rect.center() + egui::vec2(40., 0.);
        h.hover_at(start);
        h.run();
        let model = h.state().views.active.camera.unsnapped(start, rect);
        let initial = h.state().views.active.camera.zoom();
        let middle = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Middle, pressed, modifiers: Modifiers::NONE };
        h.event(middle(start, true));
        h.run();
        let up = start - egui::vec2(0., 48.);
        h.hover_at(up);
        h.run();
        let zoomed = h.state().views.active.camera.zoom();
        assert!(zoomed > initial, "{workspace:?}: {initial} -> {zoomed}");
        assert!(h.state().views.active.camera.screen(model, rect).distance(start) < 0.01, "{workspace:?}");
        h.event(middle(up, false));
        h.run();
        h.event(middle(start, true));
        h.run();
        let down = start + egui::vec2(0., 48.);
        h.hover_at(down);
        h.run();
        assert!(h.state().views.active.camera.zoom() < zoomed, "{workspace:?}");
        h.event(middle(down, false));
        h.run();
        assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    }
}

/// With right-button drag set to pan, dragging moves the view in either workspace without
/// starting a selection box or editing. A placed symbol stays unselected.
#[test]
fn right_drag_pans_without_selecting_when_enabled() {
    for workspace in [Workspace::Schematic, Workspace::Board] {
        let mut app = PcbApp::default();
        app.start_new_project_in(workspace);
        app.preferences.navigation.right_drag_pan = true;
        let mut h = Harness::builder()
            .with_step_dt(1. / 60.)
            .with_max_steps(20)
            .with_size(egui::vec2(1400., 900.))
            .build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        if workspace == Workspace::Schematic {
            let revision = h.state().session.revision();
            h.state_mut().session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":revision})).unwrap();
            h.run();
        }
        let before = h.state().session.snapshot().unwrap();
        let name = if workspace == Workspace::Board { "PCB canvas" } else { "Schematic canvas" };
        let rect = h.get_by_label(name).rect();
        let start = rect.center() + egui::vec2(-80., -60.);
        let end = start + egui::vec2(140., 90.);
        h.hover_at(start);
        h.run();
        let model = h.state().views.active.camera.unsnapped(start, rect);
        let secondary =
            |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE };
        h.event(secondary(start, true));
        h.run();
        h.hover_at(end);
        h.run();
        h.event(secondary(end, false));
        h.run();
        assert!(h.state().views.active.camera.screen(model, rect).distance(end) < 0.01, "{workspace:?}");
        if workspace == Workspace::Schematic {
            assert!(h.state().views.active.schematic.selection.is_empty());
        }
        assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    }
}

/// The Shortcuts page lists the wheel under Pan when it pans, and Ctrl+wheel under Zoom, so
/// the Pan row survives middle-drag zoom without right-drag pan. Trackpad detection and panning are
/// off here so these wheel-only rows read the same as before either existed; `shortcut_list_names_trackpad_gestures`
/// covers the rows it adds.
#[test]
fn shortcut_list_follows_wheel_scroll_mode() {
    let ctx = egui::Context::default();
    ctx.set_os(egui::os::OperatingSystem::Nix);
    let view_row = |navigation: Navigation, action: &str| {
        crate::preferences::navigation_shortcut_rows(&ctx, navigation, false).into_iter().find(|(row, _)| *row == action).map(|(_, keys)| keys)
    };
    let panning = Navigation { scroll: ScrollAction::Pan, middle_drag_zoom: true, trackpad_pan: false, ..Navigation::default() };
    assert_eq!(view_row(panning, "Pan").as_deref(), Some("mouse wheel"));
    assert_eq!(view_row(panning, "Zoom").as_deref(), Some("Ctrl+mouse wheel or middle-button drag"));
    let zooming = Navigation { middle_drag_zoom: true, trackpad_pan: false, ..Navigation::default() };
    assert_eq!(view_row(zooming, "Pan"), None);
    assert_eq!(view_row(zooming, "Zoom").as_deref(), Some("Mouse wheel or middle-button drag"));
}

/// With trackpad panning on (the default), the Shortcuts page adds a two-finger scroll to Pan
/// and a pinch to Zoom, alongside whatever the wheel already contributes. Turning the preference
/// off removes the two-finger scroll only: a pinch still zooms, so it stays listed.
/// `middle_drag_zoom` is turned on so the wheel contributes
/// nothing to Pan, isolating the trackpad's own addition the same way the zooming case above
/// isolates the wheel's.
#[test]
fn shortcut_list_names_trackpad_gestures() {
    let ctx = egui::Context::default();
    ctx.set_os(egui::os::OperatingSystem::Nix);
    let view_row = |navigation: Navigation, action: &str| {
        crate::preferences::navigation_shortcut_rows(&ctx, navigation, true).into_iter().find(|(row, _)| *row == action).map(|(_, keys)| keys)
    };
    let on = Navigation { middle_drag_zoom: true, ..Navigation::default() };
    assert!(view_row(on, "Pan").unwrap().contains("two-finger scroll"));
    assert!(view_row(on, "Zoom").unwrap().contains("pinch"));
    let off = Navigation { middle_drag_zoom: true, trackpad_pan: false, ..Navigation::default() };
    assert_eq!(view_row(off, "Pan"), None);
    assert!(view_row(off, "Zoom").unwrap().contains("pinch"));
}

/// With trackpad detection unavailable, such as on X11, the Shortcuts page drops the two-finger
/// scroll and pinch wording even though `trackpad_pan` itself is still on: the gesture can never
/// reach this launch, so naming it would be a false promise.
#[test]
fn shortcut_list_omits_trackpad_gestures_without_detection() {
    let ctx = egui::Context::default();
    ctx.set_os(egui::os::OperatingSystem::Nix);
    let navigation = Navigation { middle_drag_zoom: true, ..Navigation::default() };
    let view_row = |action: &str| {
        crate::preferences::navigation_shortcut_rows(&ctx, navigation, false).into_iter().find(|(row, _)| *row == action).map(|(_, keys)| keys)
    };
    assert_eq!(view_row("Pan"), None);
    assert!(!view_row("Zoom").unwrap().contains("pinch"));
}

/// Two free wires far apart on a new sheet, drawn through the shared command.
fn two_wires() -> Harness<'static, PcbApp> {
    let p = |x: i64, y: i64| json!({"x_nm":x * 1_270_000,"y_nm":y * 1_270_000});
    let mut app = PcbApp::default();
    app.run("project.new", &json!({"name":"Zoom"}));
    for (from, to) in [(p(4, 4), p(10, 4)), (p(64, 44), p(74, 44))] {
        app.run(pcbcraft_engine::DRAW_WIRE, &json!({"from":from,"to":to,"bends":[],"auto_heal":false,"expected_revision":app.session.revision()}));
    }
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h
}

/// Where a wire's two ends are drawn on the schematic canvas.
fn wire_ends(h: &Harness<'_, PcbApp>, index: usize) -> [egui::Pos2; 2] {
    let canvas = h.get_by_label("Schematic canvas").rect();
    let project = h.state().session.snapshot().unwrap();
    let path = project.wire_path(&project.wires()[index]);
    [path[0], path[1]].map(|point| h.state().views.active.camera.screen(point, canvas))
}

/// The View ribbon's Zoom to selection is unavailable with nothing selected. With a selection it
/// brings the selected objects close up without the paper frame: one short wire stops at the
/// selection limit, both wires fill the canvas between them. It never edits the project.
#[test]
fn zoom_to_selection_frames_the_selected_wires_without_editing() {
    use pcbcraft_engine::selection::Selection;
    let mut h = two_wires();
    let before = h.state().session.snapshot().unwrap();
    let fitted = h.state().views.active.camera.zoom();
    click(&mut h, "View");
    assert!(h.get_by_label("Zoom to selection").accesskit_node().is_disabled());
    h.state_mut().select(Selection::one_wire(before.wires()[0].id()));
    h.run();
    click(&mut h, "Zoom to selection");
    let canvas = h.get_by_label("Schematic canvas").rect();
    assert_eq!(h.state().views.active.camera.zoom(), 8.0);
    assert!(wire_ends(&h, 0).into_iter().all(|end| canvas.contains(end)));
    assert!(wire_ends(&h, 1).into_iter().all(|end| !canvas.contains(end)), "the other wire is out of view");
    h.state_mut().select(Selection { wires: before.wires().iter().map(|wire| wire.id()).collect(), ..Selection::default() });
    h.run();
    click(&mut h, "Zoom to selection");
    let zoom = h.state().views.active.camera.zoom();
    assert!(fitted < zoom && zoom < 8.0, "{fitted} < {zoom} < 8");
    let ends = [wire_ends(&h, 0), wire_ends(&h, 1)].concat();
    assert!(ends.iter().all(|end| canvas.contains(*end)), "{ends:?} inside {canvas:?}");
    let span = ends[3] - ends[0];
    assert!(span.x > canvas.width() / 2.0 || span.y > canvas.height() / 2.0, "the selection fills the view: {span:?}");
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert!(h.state().message.is_none());
}

/// Right-clicking a selected wire offers Zoom to Selection among its rows.
#[test]
fn the_wire_context_menu_zooms_to_the_selection() {
    let mut h = two_wires();
    let fitted = h.state().views.active.camera.zoom();
    let [start, end] = wire_ends(&h, 0);
    let point = start + (end - start) / 2.0;
    h.hover_at(point);
    h.run();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: point, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        h.run();
    }
    click(&mut h, "Zoom to Selection");
    assert!(h.state().views.active.camera.zoom() > fitted);
    let canvas = h.get_by_label("Schematic canvas").rect();
    assert!(wire_ends(&h, 0).into_iter().all(|end| canvas.contains(end)));
    assert!(wire_ends(&h, 1).into_iter().all(|end| !canvas.contains(end)));
}

/// The Navigate menu's Zoom in and Zoom out step the zoom about the view center in either editor
/// and leave the project alone. On a sheet, plus, its unshifted key and minus take the same
/// steps; on a board those keys keep changing the active layer.
#[test]
fn zoom_steps_keep_the_view_center_in_both_editors() {
    for workspace in [Workspace::Schematic, Workspace::Board] {
        let mut h = harness();
        h.state_mut().start_new_project_in(workspace);
        h.run();
        let before = h.state().session.snapshot().unwrap();
        let (zoom, center) = (h.state().views.active.camera.zoom(), h.state().views.active.camera.center());
        let near = |a: f32, b: f32| (a - b).abs() < 1e-4 * b;
        let step = if workspace == Workspace::Schematic { 1.25 } else { 1.0 };
        for (key, expected) in [(Key::Plus, zoom * step), (Key::Equals, zoom * step * step), (Key::Minus, zoom * step)] {
            h.key_press(key);
            h.run();
            assert!(near(h.state().views.active.camera.zoom(), expected), "{workspace:?} {key:?}");
        }
        if workspace == Workspace::Board {
            h.state_mut().views.active.camera.zoom_step(1);
        }
        click(&mut h, "View");
        click(&mut h, "Navigate menu");
        click(&mut h, "Zoom out");
        assert!(near(h.state().views.active.camera.zoom(), zoom));
        click(&mut h, "Navigate menu");
        click(&mut h, "Zoom in");
        assert!(near(h.state().views.active.camera.zoom(), zoom * 1.25));
        let moved = h.state().views.active.camera.center();
        assert!((moved.x_nm - center.x_nm).abs() < 1_000 && (moved.y_nm - center.y_nm).abs() < 1_000, "{center:?} -> {moved:?}");
        assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    }
}

/// The window command frames a selected footprint on the board, and refuses without moving the
/// camera when the view has nothing selected.
#[test]
fn the_view_command_zooms_to_a_board_selection() {
    let mut h = board_tracks::routable();
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id();
    let zoom = h.state().views.active.camera.zoom();
    let refused = h.state_mut().run_window_command(&ctx, "view.zoom_to_selection", &json!({"view":view.0})).unwrap_err();
    assert!(refused.to_string().contains("Select something"), "{refused}");
    assert_eq!(h.state().views.active.camera.zoom(), zoom);
    let (id, at) = {
        let project = h.state().session.project().unwrap();
        let footprint = project.boards().next().unwrap().footprints().next().unwrap();
        (footprint.id.to_owned(), footprint.position)
    };
    h.state_mut().select_board_items(pcbcraft_engine::board::clipboard::BoardSelection { footprints: [id].into(), ..Default::default() });
    h.run();
    h.state_mut().run_window_command(&ctx, "view.zoom_to_selection", &json!({"view":view.0})).unwrap();
    h.run();
    let camera = &h.state().views.active.camera;
    assert_eq!(camera.zoom(), 8.0);
    let center = camera.center();
    assert!((center.x_nm - at.x_nm).abs() < 2_000_000 && (center.y_nm - at.y_nm).abs() < 2_000_000, "{center:?} near {at:?}");
}

/// A selected net label is framed with its drawn name, so a long name stays readable inside the
/// canvas instead of being cut off at the selection limit. A selected sheet symbol, which lives
/// outside the item selection, enables the action and is framed too.
#[test]
fn zoom_to_selection_fits_a_long_label_name_and_a_sheet_symbol() {
    use pcbcraft_engine::selection::Selection;
    let mut h = two_wires();
    let at = 20 * 1_270_000;
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::net_labels::ADD,
        &json!({"name":"A_VERY_LONG_NET_NAME_THAT_NEEDS_ROOM_TO_READ","style":"local","x_nm":at,"y_nm":at,"expected_revision":revision}),
    );
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::hierarchy::CREATE_CHILD, &json!({"name":"Child","x_nm":-at,"y_nm":-at,"expected_revision":revision}));
    h.run();
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    let sheet = h.state().views.active.snapshot(&h.state().session).unwrap();
    let label = &sheet.net_labels()[0];
    click(&mut h, "View");
    h.state_mut().select(Selection::one_net_label(label.id));
    h.run();
    click(&mut h, "Zoom to selection");
    let canvas = h.get_by_label("Schematic canvas").rect();
    let camera = &h.state().views.active.camera;
    let name = crate::net_labels::bounds(&sheet, &h.ctx.debug_painter(), camera, canvas, label);
    assert!(camera.zoom() < 8.0, "a long name needs a wider view than the selection limit: {}", camera.zoom());
    assert!(canvas.contains_rect(name), "{name:?} inside {canvas:?}");
    assert!(name.width() > canvas.width() / 3.0, "the name fills the view: {name:?}");

    let block = &sheet.sheet_symbols()[0];
    h.state_mut().select(Selection::default());
    h.state_mut().views.active.schematic.selected_hierarchy = Some((crate::hierarchy::Kind::Sheet, block.id));
    h.run();
    assert!(!h.get_by_label("Zoom to selection").accesskit_node().is_disabled());
    click(&mut h, "Zoom to selection");
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    let size = sheet.sheet_symbol_size(block);
    let camera = &h.state().views.active.camera;
    let far = pcbcraft_engine::schematic::Point { x_nm: block.at.x_nm + size.x_nm, y_nm: block.at.y_nm + size.y_nm };
    let drawn = egui::Rect::from_two_pos(camera.screen(block.at, canvas), camera.screen(far, canvas));
    assert!(canvas.contains_rect(drawn), "{drawn:?} inside {canvas:?}");
    assert!(drawn.width() > canvas.width() / 4.0 || drawn.height() > canvas.height() / 4.0, "the sheet symbol fills the view: {drawn:?}");
    let titled = crate::hierarchy::bounds(&h.ctx.debug_painter(), &sheet, camera, canvas, crate::hierarchy::Kind::Sheet, block.id);
    assert!(titled.top() < drawn.top() - 1.0, "the title above the box is part of the frame: {titled:?} over {drawn:?}");
    assert!(canvas.contains_rect(titled), "{titled:?} inside {canvas:?}");
}

/// A hierarchical label is framed with its name at any zoom. Its name is hidden when zoomed far
/// out, and a 200-character name only fits a narrow view at such a zoom: the frame must then
/// settle on the name's extent instead of zooming back in on the marker and cutting the name off.
#[test]
fn zoom_to_selection_keeps_a_long_hierarchical_label_name_in_view() {
    let mut app = PcbApp::default();
    app.run("project.new", &json!({"name":"Zoom"}));
    let revision = app.session.revision();
    let name = "N".repeat(200);
    app.run(pcbcraft_engine::hierarchy::ADD_LABEL, &json!({"name":name,"direction":"input","x_nm":0,"y_nm":0,"expected_revision":revision}));
    assert!(app.message.is_none(), "{:?}", app.message);
    let mut h = Harness::builder().with_size(egui::vec2(700.0, 700.0)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id();
    let sheet = h.state().views.active.snapshot(&h.state().session).unwrap();
    let label = sheet.hierarchical_labels()[0].id;
    let extent = |h: &Harness<'_, PcbApp>| {
        let canvas = h.get_by_label("Schematic canvas").rect();
        let camera = &h.state().views.active.camera;
        (canvas, crate::hierarchy::bounds(&h.ctx.debug_painter(), &sheet, camera, canvas, crate::hierarchy::Kind::Label, label))
    };
    // The extent includes the name where it is hidden too, and scales with the zoom.
    h.state_mut().views.active.camera.set_zoom(1.0);
    let shown = extent(&h).1.width();
    h.state_mut().views.active.camera.set_zoom(0.1);
    let hidden = extent(&h).1.width();
    assert!((hidden - shown / 10.0).abs() < shown / 200.0, "{hidden} is a tenth of {shown}");
    // Picked by a plain click, then as the item selection a box or a Ctrl click makes.
    for (start, item) in [(0.1, false), (1.0, false), (8.0, false), (1.0, true), (8.0, true)] {
        h.state_mut().views.active.camera.set_zoom(start);
        let schematic = &mut h.state_mut().views.active.schematic;
        schematic.selected_hierarchy = (!item).then_some((crate::hierarchy::Kind::Label, label));
        schematic.selection = if item { crate::Selection::one_hierarchical_label(label) } else { Default::default() };
        h.run();
        h.state_mut().run_window_command(&ctx, "view.zoom_to_selection", &json!({"view":view.0})).unwrap();
        h.run();
        let (canvas, name) = extent(&h);
        assert!(canvas.contains_rect(name), "from {start}: {name:?} inside {canvas:?}");
        assert!(name.width() > canvas.width() / 4.0, "from {start}: the name fills the view: {name:?}");
    }
}

/// A short wire left of a global label with a long name stays in view together with the whole
/// label from any starting zoom. Far out, the label's outline keeps a minimum size while the gap
/// between the objects keeps shrinking, so a framing that assumes everything scales with the
/// zoom overshoots and cuts off one side.
#[test]
fn zoom_to_selection_keeps_a_wire_and_a_long_global_label_in_view() {
    use pcbcraft_engine::selection::Selection;
    let mut app = PcbApp::default();
    app.run("project.new", &json!({"name":"Zoom"}));
    let p = |x: i64| json!({"x_nm":x * 1_270_000,"y_nm":0});
    app.run(pcbcraft_engine::DRAW_WIRE, &json!({"from":p(-40),"to":p(-38),"bends":[],"auto_heal":false,"expected_revision":app.session.revision()}));
    let name = "G".repeat(60);
    app.run(pcbcraft_engine::net_labels::ADD, &json!({"name":name,"style":"global","x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}));
    assert!(app.message.is_none(), "{:?}", app.message);
    let mut h = Harness::builder().with_size(egui::vec2(600.0, 700.0)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id();
    let sheet = h.state().views.active.snapshot(&h.state().session).unwrap();
    let selection =
        Selection { wires: [sheet.wires()[0].id()].into(), net_labels: [sheet.net_labels()[0].object_id()].into(), ..Selection::default() };
    for start in [0.01, 0.1, 1.0, 8.0] {
        h.state_mut().views.active.camera.set_zoom(start);
        h.state_mut().select(selection.clone());
        h.run();
        h.state_mut().run_window_command(&ctx, "view.zoom_to_selection", &json!({"view":view.0})).unwrap();
        h.run();
        // Canvas-relative, as the usable region clear of the cards is.
        let camera = &h.state().views.active.camera;
        let label = crate::net_labels::bounds(&sheet, &h.ctx.debug_painter(), camera, egui::Rect::ZERO, &sheet.net_labels()[0]);
        let path = sheet.wire_path(&sheet.wires()[0]);
        let ends = [path[0], path[1]].map(|point| camera.screen(point, egui::Rect::ZERO));
        assert!(camera.shows(label), "from {start}: label {label:?} clear of the cards");
        assert!(camera.shows(egui::Rect::from_two_pos(ends[0], ends[1])), "from {start}: wire {ends:?} clear of the cards");
    }
}

/// Zoom to selection frames a board track, a pair of vias and a board graphic with their drawn
/// extent: the track's width and the via lands stay clear of the cards, and so does each graphic
/// corner. Each selection is wide enough to be limited by the canvas, not by the zoom limit.
#[test]
fn zoom_to_selection_frames_board_objects_with_their_widths() {
    use pcbcraft_engine::{ADD_DRAWING, ADD_TRACKS, ADD_VIA, board::clipboard::BoardSelection, board::setup::LayerPurpose, schematic::Point};
    let mut h = board_tracks::routable();
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id();
    let layer = h.state().views.active.board.active_layer.clone().unwrap();
    let (half, length) = (4_000_000, 40_000_000);
    let [start, end] = [0, length].map(|x_nm| Point { x_nm, y_nm: 30_000_000 });
    let session = &mut h.state_mut().session;
    let target = session.project().unwrap().board_target().unwrap();
    let outline =
        session.project().unwrap().board_view(target).unwrap().layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    session.apply(ADD_TRACKS, &json!({"layer":layer,"width_nm":2 * half,"points":[start,end],"expected_revision":session.revision()})).unwrap();
    for at in [start, end].map(|at| Point { y_nm: at.y_nm + 20_000_000, ..at }) {
        session.apply(ADD_VIA, &json!({"at":at,"via_diameter_nm":2 * half,"via_drill_nm":1_000_000,"expected_revision":session.revision()})).unwrap();
    }
    let corners = [(0, -40_000_000), (length, -40_000_000), (length / 2, -10_000_000)].map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    session
        .apply(ADD_DRAWING, &json!({"board":target.board,"layer":outline,"points":corners,"closed":true,"expected_revision":session.revision()}))
        .unwrap();
    let board = session.project().unwrap().board_view(target).unwrap();
    let vias: Vec<_> = board.vias().iter().map(|via| (via.id, via.at)).collect();
    let selections = [
        (BoardSelection { tracks: [board.tracks()[0].id].into(), ..Default::default() }, vec![start, end], half),
        (BoardSelection { vias: vias.iter().map(|via| via.0).collect(), ..Default::default() }, vias.iter().map(|via| via.1).collect(), half),
        (BoardSelection { drawings: [board.drawings()[0].id].into(), ..Default::default() }, corners.to_vec(), 0),
    ];
    for (selection, points, half) in selections {
        h.state_mut().select_board_items(selection);
        h.run();
        h.state_mut().run_window_command(&ctx, "view.zoom_to_selection", &json!({"view":view.0})).unwrap();
        h.run();
        let camera = &h.state().views.active.camera;
        assert!(camera.zoom() < 8.0, "limited by the canvas: {}", camera.zoom());
        let drawn = points
            .iter()
            .flat_map(|at| [(-half, -half), (half, half)].map(|(dx, dy)| Point { x_nm: at.x_nm + dx, y_nm: at.y_nm + dy }))
            .fold(egui::Rect::NOTHING, |rect, point| rect.union(egui::Rect::from_pos(camera.screen(point, egui::Rect::ZERO))));
        assert!(camera.shows(drawn), "{drawn:?} clear of the cards");
    }
}

/// Each canvas pane's navigation bar steps, fits and frames only its own view, under a real
/// pointer click that neither focuses that pane nor reaches its canvas. Zoom to selection waits
/// for a selection in that view, and the bar is a card Fit frames above. The project stays as it was.
#[test]
fn the_navigation_bar_moves_only_its_own_pane() {
    use pcbcraft_engine::selection::Selection;
    let mut h = harness();
    h.set_size(egui::vec2(1400.0, 900.0));
    resistor_at_origin(&mut h);
    h.state_mut().browser.open = false;
    click(&mut h, "View");
    click(&mut h, "Split editor views");
    let ctx = h.ctx.clone();
    h.state_mut().activate_editor(&ctx, ViewId(0));
    h.run();
    let before = h.state().session.snapshot().unwrap();
    let zoom = |h: &Harness<'_, PcbApp>, id: u64| h.state().views.view(ViewId(id)).unwrap().camera.zoom();
    let near = |a: f32, b: f32| (a - b).abs() < 1e-4 * b;
    click(&mut h, "Fit (Schematic canvas 2)");
    let (first, fitted) = (zoom(&h, 0), zoom(&h, 1));
    let button = h.get_by_label("Zoom in (Schematic canvas 2)").rect();
    let cards = &h.state().views.view(ViewId(1)).unwrap().canvas_cards;
    assert!(cards.iter().any(|card| card.contains_rect(button)), "the bar is one of the pane's cards: {cards:?}");
    same_frame_click(&mut h, button.center());
    assert!(near(zoom(&h, 1), fitted * 1.25), "{} after one step from {fitted}", zoom(&h, 1));
    assert_eq!(zoom(&h, 0), first);
    assert_eq!(h.state().views.active.id(), ViewId(0));
    assert!(h.state().views.view(ViewId(1)).unwrap().schematic.selection.is_empty());
    click(&mut h, "Zoom out (Schematic canvas 2)");
    click(&mut h, "Zoom out (Schematic canvas 2)");
    assert!(near(zoom(&h, 1), fitted / 1.25));
    click(&mut h, "Fit (Schematic canvas 2)");
    assert_eq!(zoom(&h, 1), fitted);
    assert!(h.get_by_label("Zoom to selection (Schematic canvas 2)").accesskit_node().is_disabled());
    let symbol = before.symbols()[0].id().to_owned();
    h.state_mut().views.view_mut(ViewId(1)).unwrap().schematic.selection = Selection::one_symbol(symbol);
    h.run();
    assert!(h.get_by_label("Zoom to selection (Schematic canvas 1)").accesskit_node().is_disabled());
    click(&mut h, "Zoom to selection (Schematic canvas 2)");
    assert!(zoom(&h, 1) > fitted);
    assert_eq!(zoom(&h, 0), first);
    assert!(h.state().message.is_none());
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}
