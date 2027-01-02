//! Arrow keys nudge an idle schematic selection and shift an item being moved (#2135).
use super::*;
use pcbcraft_engine::{
    CONNECT_PINS, hierarchy as engine_hierarchy, net_labels,
    schematic::{GRID_NM, Point},
};

/// A resistor and an LED joined by one wire, built through the real placement controls.
fn wired_editor() -> Harness<'static, PcbApp> {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().browser.open = false;
    h.state_mut().properties_open = false;
    h.run();
    wiring_project(&mut h);
    let revision = h.state().session.revision();
    h.state_mut().run(
        CONNECT_PINS,
        &json!({"from":{"symbol":"symbol-2","terminal":"2"},"to":{"symbol":"symbol-3","terminal":"1"},"expected_revision":revision}),
    );
    h.run();
    assert_eq!(h.state().message, None);
    h
}

/// An empty project, ready for labels added through shared commands.
fn empty_editor() -> Harness<'static, PcbApp> {
    let mut h = harness();
    new_project(&mut h);
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().browser.open = false;
    h.state_mut().properties_open = false;
    h.run();
    h
}

/// Resolve model coordinates through the active canvas instead of assuming pixel positions.
fn screen(h: &Harness<'_, PcbApp>, at: Point) -> egui::Pos2 {
    h.state().views.active.camera.screen(at, h.get_by_label("Schematic canvas").rect())
}

/// Send a complete pointer click at a model-derived position, with explicit timing frames, so
/// a press on a label cannot become a drag.
fn point_click(h: &mut Harness<'_, PcbApp>, point: egui::Pos2) {
    h.hover_at(point);
    h.step();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: point, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.step();
    }
    h.run();
}

/// Give keys to the schematic canvas itself, not a panel beside it.
fn hover_canvas(h: &mut Harness<'_, PcbApp>) {
    let center = h.get_by_label("Schematic canvas").rect().center();
    h.hover_at(center);
    h.run();
}

fn grid(x: i64, y: i64) -> Point {
    Point { x_nm: x * GRID_NM, y_nm: y * GRID_NM }
}

fn shifted(at: Point, dx: i64, dy: i64) -> Point {
    Point { x_nm: at.x_nm + dx, y_nm: at.y_nm + dy }
}

fn first_symbol(h: &Harness<'_, PcbApp>) -> Point {
    h.state().session.project().unwrap().symbols()[0].position
}

/// Each wire's endpoints, which name the pins it is attached to.
fn wire_ends(h: &Harness<'_, PcbApp>) -> Vec<[pcbcraft_engine::schematic::WireEndpoint; 2]> {
    h.state().session.project().unwrap().wires().iter().map(|wire| wire.endpoints()).collect()
}

/// Enter places a symbol or a group where the arrows shifted it, not at the pointer itself.
#[test]
fn enter_places_a_moving_item_at_its_shifted_position() {
    for group in [false, true] {
        let mut h = wired_editor();
        let origin = first_symbol(&h);
        let step = h.state().views.active.camera.snap_nm();
        if group {
            h.state_mut().select_all_schematic();
        } else {
            let symbol = h.state().session.project().unwrap().symbols()[0].id();
            h.state_mut().select(Selection::one_symbol(symbol));
        }
        h.hover_at(screen(&h, origin));
        h.run();
        h.key_press(Key::G);
        h.run();
        h.hover_at(screen(&h, shifted(origin, 0, 6 * GRID_NM)));
        h.run();
        h.key_press(Key::ArrowRight);
        h.run();
        let revision = h.state().session.revision();
        h.key_press(Key::Enter);
        h.run();
        assert_eq!(h.state().message, None);
        assert!(h.state().views.active.schematic.tool.is_none(), "group {group}");
        assert_eq!(h.state().session.revision(), revision + 1, "group {group}");
        assert_eq!(first_symbol(&h), shifted(origin, step, 6 * GRID_NM), "group {group}");
    }
}

/// Right held with a repeat, then Shift+Down, move a selected symbol two and ten grid steps
/// with its wire still attached. The held key is one undo step and Shift+Down another.
#[test]
fn arrows_nudge_a_selected_symbol_with_its_wires_and_a_held_key_is_one_undo_step() {
    let mut h = wired_editor();
    let before = h.state().session.snapshot().unwrap();
    let ends = wire_ends(&h);
    let origin = first_symbol(&h);
    let step = h.state().views.active.camera.snap_nm();
    let symbol = before.symbols()[0].id();
    h.state_mut().select(Selection::one_symbol(symbol));
    hover_canvas(&mut h);
    h.key_down(Key::ArrowRight);
    h.run();
    h.key_down(Key::ArrowRight);
    h.run();
    h.key_up(Key::ArrowRight);
    h.run();
    assert_eq!(h.state().message, None);
    assert_eq!(first_symbol(&h), shifted(origin, 2 * step, 0));
    h.key_press_modifiers(Modifiers::SHIFT, Key::ArrowDown);
    h.run();
    assert_eq!(h.state().message, None);
    let after = h.state().session.snapshot().unwrap();
    assert_eq!(first_symbol(&h), shifted(origin, 2 * step, 10 * step));
    assert_eq!(wire_ends(&h), ends, "the wire stays on the same pins");
    assert!(before.same_connectivity(&after));
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(first_symbol(&h), shifted(origin, 2 * step, 0));
    h.state_mut().run("edit.undo", &json!({}));
    assert_same_content(&before, &h.state().session.snapshot().unwrap());
    h.state_mut().run("edit.redo", &json!({}));
    h.state_mut().run("edit.redo", &json!({}));
    assert_same_content(&after, &h.state().session.snapshot().unwrap());
}

/// A focused text field, an empty selection and a pointer outside the canvas keep the arrows.
#[test]
fn arrows_in_a_focused_text_field_move_nothing() {
    let mut h = wired_editor();
    let revision = h.state().session.revision();
    h.key_press(Key::ArrowRight);
    h.run();
    assert_eq!(h.state().session.revision(), revision, "an empty selection sends no move");
    let origin = first_symbol(&h);
    let symbol = h.state().session.project().unwrap().symbols()[0].id();
    h.state_mut().select(Selection::one_symbol(symbol));
    let ctx = h.ctx.clone();
    h.state_mut().parts.set_compact(&ctx, true);
    h.run();
    assert!(!h.state().parts.is_modal(), "the compact chooser leaves the canvas enabled");
    h.get_by_label("Search parts").focus();
    h.run();
    hover_canvas(&mut h);
    assert!(h.ctx.egui_wants_keyboard_input(), "the search field keeps keyboard focus");
    for key in [Key::ArrowRight, Key::ArrowDown, Key::ArrowLeft, Key::ArrowUp] {
        h.key_press(key);
        h.run();
    }
    assert_eq!(h.state().session.revision(), revision, "a focused text field keeps the arrows");
    assert_eq!(first_symbol(&h), origin);
    assert_eq!(h.state().message, None);
    let focused = h.ctx.memory(|memory| memory.focused()).unwrap();
    h.ctx.memory_mut(|memory| memory.surrender_focus(focused));
    h.run();
    h.key_press(Key::ArrowRight);
    h.run();
    let step = h.state().views.active.camera.snap_nm();
    assert_eq!(first_symbol(&h), shifted(origin, step, 0), "without the focus the same arrow moves the selection");
}

/// During M, Left shifts the picked-up symbol one grid step; the pointer can still move it,
/// and a click places it one step left of the pointer.
#[test]
fn arrows_shift_a_symbol_picked_up_with_m() {
    let mut h = wired_editor();
    let step = h.state().views.active.camera.snap_nm();
    let origin = first_symbol(&h);
    let revision = h.state().session.revision();
    h.hover_at(screen(&h, origin));
    h.run();
    h.key_press(Key::M);
    h.run();
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Move { .. })));
    h.hover_at(screen(&h, shifted(origin, 0, 4 * GRID_NM)));
    h.run();
    h.key_press(Key::ArrowLeft);
    h.run();
    assert_eq!(h.state().session.revision(), revision, "a nudge during a move is only a preview");
    let target = shifted(origin, 0, 8 * GRID_NM);
    let at = screen(&h, target);
    click_canvas_at(&mut h, at);
    assert_eq!(h.state().message, None);
    assert!(h.state().views.active.schematic.tool.is_none());
    assert_eq!(first_symbol(&h), shifted(target, -step, 0));
}

/// M and an arrow in one frame pick the symbol or group up and shift the preview, as in two frames,
/// so Escape leaves the project as it was.
#[test]
fn an_arrow_in_the_frame_of_m_shifts_the_pickup() {
    for group in [false, true] {
        let mut h = wired_editor();
        let step = h.state().views.active.camera.snap_nm();
        let origin = first_symbol(&h);
        if group {
            h.state_mut().select_all_schematic();
        } else {
            let symbol = h.state().session.project().unwrap().symbols()[0].id();
            h.state_mut().select(Selection::one_symbol(symbol));
        }
        hover_canvas(&mut h);
        let canvas = h.get_by_label("Schematic canvas").rect();
        let under_pointer = h.state().views.active.camera.snap(canvas.center(), canvas);
        let revision = h.state().session.revision();
        for cancel in [true, false] {
            for (key, pressed) in [(Key::M, true), (Key::ArrowRight, true), (Key::M, false), (Key::ArrowRight, false)] {
                h.input_mut().events.push(egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE });
            }
            h.run();
            assert!(h.state().views.active.schematic.tool.is_some(), "group {group}");
            assert_eq!((h.state().session.revision(), first_symbol(&h)), (revision, origin), "group {group}: only the preview moves");
            h.key_press(if cancel { Key::Escape } else { Key::Enter });
            h.run();
            assert!(h.state().views.active.schematic.tool.is_none(), "group {group}");
            assert_eq!(h.state().message, None, "group {group}");
            if cancel {
                assert_eq!((h.state().session.revision(), first_symbol(&h)), (revision, origin), "group {group}");
            } else if group {
                assert_eq!(first_symbol(&h), shifted(origin, step, 0), "the arrow shifted the group");
            } else {
                assert_eq!(first_symbol(&h), shifted(under_pointer, step, 0), "the arrow shifted the symbol from the pointer");
            }
        }
    }
}

/// Press `key` and Right in one frame.
fn press_with_right(h: &mut Harness<'_, PcbApp>, key: Key) {
    for (key, pressed) in [(key, true), (Key::ArrowRight, true), (key, false), (Key::ArrowRight, false)] {
        h.input_mut().events.push(egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE });
    }
    h.run();
}

/// G and an arrow in one frame shift the picked-up symbol or group, so Escape leaves the project
/// as it was and Enter places it one step on.
#[test]
fn an_arrow_in_the_frame_of_g_shifts_the_pickup() {
    for group in [false, true] {
        let mut h = wired_editor();
        let step = h.state().views.active.camera.snap_nm();
        let origin = first_symbol(&h);
        if group {
            h.state_mut().select_all_schematic();
        } else {
            let symbol = h.state().session.project().unwrap().symbols()[0].id();
            h.state_mut().select(Selection::one_symbol(symbol));
        }
        h.hover_at(screen(&h, origin));
        h.run();
        let revision = h.state().session.revision();
        for cancel in [true, false] {
            press_with_right(&mut h, Key::G);
            assert!(h.state().views.active.schematic.tool.is_some(), "group {group}");
            assert_eq!((h.state().session.revision(), first_symbol(&h)), (revision, origin), "group {group}: only the preview moves");
            h.key_press(if cancel { Key::Escape } else { Key::Enter });
            h.run();
            assert_eq!(h.state().message, None, "group {group}");
            let expected = if cancel { (revision, origin) } else { (revision + 1, shifted(origin, step, 0)) };
            assert_eq!((h.state().session.revision(), first_symbol(&h)), expected, "group {group}");
        }
    }
}

/// M or G over a selected hierarchical or net label with an arrow in the same frame moves only
/// the preview; Escape leaves the label in place.
#[test]
fn an_arrow_in_the_frame_of_a_label_pickup_moves_only_the_preview() {
    for (net, key) in [(false, Key::M), (false, Key::G), (true, Key::M), (true, Key::G)] {
        let case = format!("net label {net}, {key:?}");
        let mut h = empty_editor();
        let revision = h.state().session.revision();
        let (command, params) = if net {
            (net_labels::ADD, json!({"name":"SIG","style":"local","x_nm":0,"y_nm":0,"expected_revision":revision}))
        } else {
            (engine_hierarchy::ADD_LABEL, json!({"name":"DATA","direction":"input","x_nm":0,"y_nm":0,"expected_revision":revision}))
        };
        h.state_mut().run(command, &params);
        h.run();
        let over = if net { screen(&h, grid(0, 0)) + egui::vec2(10., 0.) } else { screen(&h, grid(-2, 0)) };
        point_click(&mut h, over);
        let before = h.state().session.snapshot().unwrap();
        press_with_right(&mut h, key);
        assert!(h.state().views.active.schematic.tool.is_some(), "{case}");
        assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()), "{case}: only the preview moves");
        h.key_press(Key::Escape);
        h.run();
        assert!(h.state().views.active.schematic.tool.is_none(), "{case}");
        assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()), "{case}");
    }
}

/// During M on a hierarchical label, Left and a click put its anchor one step left of the pointer.
#[test]
fn arrows_shift_a_hierarchical_label_picked_up_with_m() {
    let mut h = empty_editor();
    let step = h.state().views.active.camera.snap_nm();
    let revision = h.state().session.revision();
    h.state_mut().run(engine_hierarchy::ADD_LABEL, &json!({"name":"DATA","direction":"input","x_nm":0,"y_nm":0,"expected_revision":revision}));
    h.run();
    assert_eq!(h.state().message, None);
    h.hover_at(screen(&h, grid(-2, 0)));
    h.run();
    h.key_press(Key::M);
    h.run();
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Hierarchy { kind: crate::hierarchy::Kind::Label, .. })));
    h.key_press(Key::ArrowLeft);
    h.run();
    let target = grid(10, 6);
    let at = screen(&h, target);
    point_click(&mut h, at);
    assert_eq!(h.state().message, None);
    assert!(h.state().views.active.schematic.tool.is_none());
    assert_eq!(h.state().session.project().unwrap().hierarchical_labels()[0].at, shifted(target, -step, 0));
}

/// During M on a net label, Left and a click put its anchor one step left of the pointer.
#[test]
fn arrows_shift_a_net_label_picked_up_with_m() {
    let mut h = empty_editor();
    let step = h.state().views.active.camera.snap_nm();
    let revision = h.state().session.revision();
    let at = grid(0, 10);
    h.state_mut().run(net_labels::ADD, &json!({"name":"SIG","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":revision}));
    h.run();
    assert_eq!(h.state().message, None);
    h.hover_at(screen(&h, at) + egui::vec2(10., 0.));
    h.run();
    h.key_press(Key::M);
    h.run();
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::NetLabel { .. })));
    h.key_press(Key::ArrowLeft);
    h.run();
    let target = grid(12, 4);
    let at = screen(&h, target);
    point_click(&mut h, at);
    assert_eq!(h.state().message, None);
    assert!(h.state().views.active.schematic.tool.is_none());
    assert_eq!(h.state().session.project().unwrap().net_labels()[0].at, shifted(target, -step, 0));
}

/// Press an arrow and let the app adjust the next frame's raw input, as the windowing layer does.
fn press_arrow(h: &mut Harness<'_, PcbApp>, modifiers: Modifiers, key: Key) {
    h.key_press_modifiers(modifiers, key);
    h.run();
    let ctx = h.ctx.clone();
    let mut raw = egui::RawInput { focused: true, ..Default::default() };
    eframe::App::raw_input_hook(h.state_mut(), &ctx, &mut raw);
    h.input_mut().events.extend(raw.events);
    h.run();
}

/// Open a label form with `key`, name the label and confirm with Enter, so its preview follows the cursor.
fn name_label(h: &mut Harness<'_, PcbApp>, key: Key, field: &str, name: &str) {
    h.key_press(key);
    h.run();
    h.get_by_label(field).type_text(name);
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(h.state().views.active.schematic.tool.is_some(), "the preview of {name} follows the cursor");
}

/// Labels are named, moved and placed without the mouse: the preview follows the arrows, Enter
/// places it there, and the cursor stays for the next one two steps below.
#[test]
fn arrows_move_the_cursor_while_and_after_placing_labels() {
    let mut h = empty_editor();
    h.state_mut().parts.set_repeat(false);
    let step = h.state().views.active.camera.snap_nm();
    let start = grid(6, -4);
    h.hover_at(screen(&h, start) + egui::vec2(2., 1.));
    h.run();
    name_label(&mut h, Key::H, "Name", "DATA");
    let revision = h.state().session.revision();
    press_arrow(&mut h, Modifiers::NONE, Key::ArrowRight);
    press_arrow(&mut h, Modifiers::SHIFT, Key::ArrowDown);
    assert_eq!(h.state().session.revision(), revision, "moving the cursor edits nothing");
    h.key_press(Key::Enter);
    h.run();
    let first = shifted(start, step, 10 * step);
    assert_eq!(h.state().session.project().unwrap().hierarchical_labels()[0].at, first);
    for _ in 0..2 {
        press_arrow(&mut h, Modifiers::NONE, Key::ArrowDown);
    }
    name_label(&mut h, Key::L, "Net name", "CLK");
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.project().unwrap().net_labels()[0].at, shifted(first, 0, 2 * step));
}

/// A new symbol follows the cursor moved by the arrows, and a cursor that leaves the view pans it.
#[test]
fn arrows_move_the_cursor_with_a_new_symbol_and_pan_at_the_edge() {
    let mut h = empty_editor();
    h.state_mut().parts.set_repeat(false);
    let step = h.state().views.active.camera.snap_nm();
    click(&mut h, "Add symbol (A)");
    select_symbol(&mut h, "Resistor");
    let start = grid(0, 0);
    h.hover_at(screen(&h, start));
    h.run();
    for _ in 0..12 {
        press_arrow(&mut h, Modifiers::SHIFT, Key::ArrowRight);
    }
    let target = shifted(start, 120 * step, 0);
    assert!(h.get_by_label("Schematic canvas").rect().contains(screen(&h, target)), "the view follows the cursor");
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state().message, None);
    assert_eq!(first_symbol(&h), target);
}

/// Where the last frame drew a schematic text.
fn drawn_text(h: &Harness<'_, PcbApp>, wanted: &str) -> Vec<egui::Pos2> {
    /// Collect the positions of matching texts, also inside nested shape lists; other shapes are skipped.
    fn walk(shape: &egui::Shape, wanted: &str, out: &mut Vec<egui::Pos2>) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| walk(shape, wanted, out)),
            egui::Shape::Text(text) if text.galley.job.text == wanted => out.push(text.pos),
            _ => {}
        }
    }
    let canvas = h.get_by_label("Schematic canvas").rect();
    let mut out = Vec::new();
    h.output().shapes.iter().filter(|item| canvas.intersects(item.clip_rect)).for_each(|item| walk(&item.shape, wanted, &mut out));
    out
}

/// The frame that takes the arrow already draws the moved symbol, not the one before it.
#[test]
fn the_nudging_frame_draws_the_new_position() {
    let mut h = wired_editor();
    let project = h.state().session.snapshot().unwrap();
    let (symbol, name) = (project.symbols()[0].id(), project.reference(&project.symbols()[0]));
    h.state_mut().select(Selection::one_symbol(symbol));
    hover_canvas(&mut h);
    let before = drawn_text(&h, &name);
    assert!(!before.is_empty());
    let revision = h.state().session.revision();
    h.key_down(Key::ArrowDown);
    h.step();
    assert_eq!(h.state().session.revision(), revision + 1);
    let first = drawn_text(&h, &name);
    h.run();
    assert_eq!(first.len(), before.len(), "the nudging frame still draws the symbol");
    assert_ne!(first, before);
    assert_eq!(first, drawn_text(&h, &name));
}

/// While a duplicate follows the pointer, the arrows leave the copied original where it is.
#[test]
fn arrows_leave_the_selection_alone_during_a_duplicate_preview() {
    let mut h = wired_editor();
    let symbol = h.state().session.project().unwrap().symbols()[0].id();
    h.state_mut().select(Selection::one_symbol(symbol));
    hover_canvas(&mut h);
    h.state_mut().duplicate_schematic_clipboard();
    h.run();
    assert!(h.state().views.active.schematic.clipboard.active());
    let before = h.state().session.snapshot().unwrap();
    h.key_press(Key::ArrowRight);
    h.run();
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert!(h.state().views.active.schematic.clipboard.active());
}

/// Hold `key` for one press and one repeat, then release it.
fn hold(h: &mut Harness<'_, PcbApp>, key: Key) {
    for _ in 0..2 {
        h.key_down(key);
        h.run();
    }
    h.key_up(key);
    h.run();
}

/// A clicked sheet symbol moves with its pins and a clicked sheet pin slides along its edge, each
/// with the wire still attached and a held key as one undo step. An arrow straight away from the edge
/// leaves the pin where it is, and a snap spacing finer than the drawing unit still moves it.
#[test]
fn arrows_nudge_a_clicked_sheet_and_a_clicked_sheet_pin() {
    use crate::hierarchy::Kind;
    use hierarchy::{movable_sheet, wired_sheet_pin};
    for fine in [false, true] {
        let mut h = movable_sheet(1400.);
        let pin = wired_sheet_pin(&mut h);
        let end = pcbcraft_engine::schematic::WireEndpoint::SheetPin(pin);
        if fine {
            assert!(h.state_mut().views.active.camera.set_snap_nm(GRID_NM / 2));
        }
        let step = h.state().views.active.camera.snap_nm();
        let sheet = h.state().session.project().unwrap().sheet_symbols()[0].id;
        let place = |h: &Harness<'_, PcbApp>| {
            let project = h.state().session.project().unwrap();
            (project.sheet_symbols()[0].at, project.endpoint_position(end).unwrap())
        };
        let before = h.state().session.snapshot().unwrap();
        let (at, pin_at) = place(&h);
        let ends = wire_ends(&h);
        assert!(ends[0].contains(&end));
        for (kind, id, key, moved) in [
            (Kind::Sheet, sheet, Key::ArrowLeft, (shifted(at, -2 * step, 0), shifted(pin_at, -2 * step, 0))),
            (Kind::SheetPin, pin, Key::ArrowDown, (at, shifted(pin_at, 0, 2 * GRID_NM))),
            (Kind::SheetPin, pin, Key::ArrowUp, (at, shifted(pin_at, 0, -2 * GRID_NM))),
            (Kind::SheetPin, pin, Key::ArrowRight, (at, pin_at)),
        ] {
            let case = format!("{} {key:?}, fine {fine}", kind.name());
            h.state_mut().select(Selection::default());
            h.state_mut().views.active.schematic.selected_hierarchy = Some((kind, id));
            hover_canvas(&mut h);
            hold(&mut h, key);
            assert_eq!(h.state().message, None, "{case}");
            assert_eq!(place(&h), moved, "{case}");
            assert_eq!(wire_ends(&h), ends, "{case}: the wire stays attached");
            assert_eq!(h.state().views.active.schematic.selected_hierarchy, Some((kind, id)), "{case}: it stays selected");
            if moved != (at, pin_at) {
                h.state_mut().run("edit.undo", &json!({}));
                h.run();
            }
            assert_same_content(&before, &h.state().session.snapshot().unwrap());
        }
    }
}

/// With a snap spacing finer than the drawing unit, a label selected with a loose sheet pin takes the
/// pin's whole steps, so the two stay together both ways. With the sheet selected too, the pin is
/// carried and the group keeps the fine step.
#[test]
fn a_mixed_selection_with_a_loose_sheet_pin_moves_together() {
    use hierarchy::{movable_sheet, wired_sheet_pin};
    let mut h = movable_sheet(1400.);
    let pin = wired_sheet_pin(&mut h);
    let end = pcbcraft_engine::schematic::WireEndpoint::SheetPin(pin);
    let revision = h.state().session.revision();
    h.state_mut()
        .run(engine_hierarchy::ADD_LABEL, &json!({"name":"DATA","direction":"input","x_nm":0,"y_nm":-8 * GRID_NM,"expected_revision":revision}));
    assert!(h.state_mut().views.active.camera.set_snap_nm(GRID_NM / 2));
    h.run();
    let place = |h: &Harness<'_, PcbApp>| {
        let project = h.state().session.project().unwrap();
        (project.hierarchical_labels()[0].at, project.endpoint_position(end).unwrap())
    };
    let (sheet, label) = {
        let project = h.state().session.project().unwrap();
        (project.sheet_symbols()[0].id, project.hierarchical_labels()[0].id)
    };
    let (label_at, pin_at) = place(&h);
    for (carried, step) in [(false, GRID_NM), (true, GRID_NM / 2)] {
        for (key, way) in [(Key::ArrowDown, 1), (Key::ArrowUp, -1)] {
            let items = Selection {
                sheet_pins: [format!("label-{pin}")].into(),
                hierarchical_labels: [format!("label-{label}")].into(),
                sheets: carried.then(|| format!("sheet-symbol-{sheet}")).into_iter().collect(),
                ..Selection::default()
            };
            h.state_mut().select(items);
            hover_canvas(&mut h);
            hold(&mut h, key);
            let case = format!("{key:?}, sheet selected {carried}");
            assert_eq!(h.state().message, None, "{case}");
            assert_eq!(place(&h), (shifted(label_at, 0, 2 * way * step), shifted(pin_at, 0, 2 * way * step)), "{case}");
            h.state_mut().run("edit.undo", &json!({}));
            h.run();
        }
    }
}

/// A clicked hierarchical label moves with the arrows, and not while the Selection filters leave
/// labels out.
#[test]
fn arrows_nudge_a_clicked_hierarchical_label() {
    use crate::hierarchy::Kind;
    let mut h = empty_editor();
    let step = h.state().views.active.camera.snap_nm();
    let revision = h.state().session.revision();
    h.state_mut().run(engine_hierarchy::ADD_LABEL, &json!({"name":"DATA","direction":"input","x_nm":0,"y_nm":0,"expected_revision":revision}));
    h.run();
    let place = |h: &Harness<'_, PcbApp>| h.state().session.project().unwrap().hierarchical_labels()[0].at;
    let (at, id) = (place(&h), h.state().session.project().unwrap().hierarchical_labels()[0].id);
    h.state_mut().views.active.schematic.selected_hierarchy = Some((Kind::Label, id));
    hover_canvas(&mut h);
    hold(&mut h, Key::ArrowRight);
    assert_eq!((h.state().message.as_ref(), place(&h)), (None, shifted(at, 2 * step, 0)));
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(place(&h), at, "a held key is one undo step");
    h.state_mut().views.active.filters.labels = false;
    hold(&mut h, Key::ArrowRight);
    assert_eq!(place(&h), at);
}
