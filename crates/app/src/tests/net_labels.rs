use super::*;
use pcbcraft_engine::{
    net_labels::{self as engine, Style},
    persistence::{decode_packed, encode_documents, encode_packed},
    schematic::Point,
};

mod connected_drag;
mod vector_bus;

/// Exercise the real editor with room for labels; panel state changes only test presentation.
fn editor(width: f32) -> Harness<'static, PcbApp> {
    let mut h = harness();
    h.set_size(egui::vec2(width, 800.));
    new_project(&mut h);
    h.state_mut().parts.open = false;
    h.state_mut().browser.open = false;
    h.run();
    h
}
/// Replace the focused name through actual text input.
fn name(h: &mut Harness<'_, PcbApp>, name: &str) {
    let label = if h.state().views.active.schematic.text_edit.is_some() { "Edit Net name" } else { "Net name" };
    h.get_by_label(label).click();
    h.run();
    clear_name(h);
    h.get_by_label(label).type_text(name);
    h.run();
}
/// Pick a model-derived label anchor so canvas and toolbar dimensions may evolve independently.
fn at(h: &Harness<'_, PcbApp>, p: Point) -> egui::Pos2 {
    h.state().views.active.camera.screen(p, h.get_by_label("Schematic canvas").rect())
}

/// Place a resistor in the test canvas and return its placed symbol ID.
fn resistor(h: &mut Harness<'_, PcbApp>, definition: &str) -> String {
    let rect = h.get_by_label("Schematic canvas").rect();
    let center = h.state().views.active.camera.snap(rect.center(), rect);
    let revision = h.state().session.revision();
    h.state_mut()
        .run(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":definition,"x_nm":center.x_nm,"y_nm":center.y_nm,"expected_revision":revision}));
    h.run();
    h.state().session.project().unwrap().symbols()[0].id()
}

/// Read the canvas text's measured center and rendered angle without relying on a screenshot.
fn label_ink(h: &Harness<'_, PcbApp>, name: &str) -> (egui::Pos2, f32) {
    h.output()
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.job.text == name => Some((text.visual_bounding_rect().center(), text.angle)),
            _ => None,
        })
        .unwrap()
}

/// The preview and commit use the same pose on both ends of a horizontal resistor and on
/// transformed pins. History and the native archive keep that pose and the electrical contact.
#[test]
fn new_net_labels_face_away_from_snapped_pins() {
    for (definition, pin_index, turned, mirrored, rotation, outward) in [
        ("resistor", 0, false, false, 180, egui::vec2(-1., 0.)),
        ("resistor", 1, false, false, 0, egui::vec2(1., 0.)),
        ("resistor-iec", 0, true, false, 270, egui::vec2(0., 1.)),
        ("resistor", 0, false, true, 0, egui::vec2(1., 0.)),
    ] {
        let mut h = editor(1400.);
        h.state_mut().parts.set_repeat(false);
        let symbol = resistor(&mut h, definition);
        if turned {
            let revision = h.state().session.revision();
            h.state_mut().run(pcbcraft_engine::ROTATE_SYMBOL, &json!({"symbol":symbol,"expected_revision":revision}));
        }
        if mirrored {
            let revision = h.state().session.revision();
            h.state_mut().run(pcbcraft_engine::MIRROR_SYMBOL, &json!({"symbol":symbol,"axis":"horizontal","expected_revision":revision}));
        }
        h.run();
        let placed = &h.state().session.project().unwrap().symbols()[0];
        let pin = placed.pins()[pin_index];
        let terminal = placed.terminals()[pin_index];
        let revision = h.state().session.revision();
        h.key_press_modifiers(Modifiers::COMMAND, Key::L);
        h.run();
        name(&mut h, "CAN_H");
        click(&mut h, "Place");
        let pointer = at(&h, pin);
        h.hover_at(pointer);
        h.run();
        let preview = label_ink(&h, "CAN_H");
        assert!((preview.0 - pointer).dot(outward) > 0., "{definition}, rotation {rotation}: {preview:?}");
        assert_eq!(preview.1, -(f32::from(rotation % 180)).to_radians());
        assert_eq!(h.state().session.revision(), revision);

        click_canvas_at(&mut h, pointer);
        assert_eq!(label_ink(&h, "CAN_H"), preview);
        let after = h.state().session.snapshot().unwrap();
        let label = &after.net_labels()[0];
        assert_eq!((label.at, label.rotation), (pin, rotation));
        assert!(label.text.is_none());
        let graph = after.connectivity();
        assert_eq!(graph.net_name(graph.net_index_for(terminal).unwrap()), "CAN_H");
        click(&mut h, "Undo");
        assert!(h.state().session.project().unwrap().net_labels().is_empty());
        click(&mut h, "Redo");
        assert_eq!(h.state().session.project().unwrap().net_labels(), after.net_labels());
        let reopened = decode_packed(&encode_packed(after.clone()).unwrap()).unwrap().project;
        assert_eq!(reopened.net_labels(), after.net_labels());
        let graph = reopened.connectivity();
        assert_eq!(graph.net_name(graph.net_index_for(terminal).unwrap()), "CAN_H");
    }
}

/// With the view's snapping off a free net label lands at the pointer's exact position, while a
/// label dropped near a pin still takes the pin's exact position and net.
#[test]
fn snap_off_places_free_net_labels_at_the_pointer_and_keeps_pin_contact() {
    let mut h = editor(1400.);
    h.state_mut().parts.set_repeat(false);
    let symbol = resistor(&mut h, "resistor");
    let id = h.state().views.active.id();
    h.state_mut().set_view_snap(id, false);
    h.run();
    let placed = h.state().session.project().unwrap().symbols().iter().find(|s| s.id() == symbol).unwrap().clone();
    let (pin, terminal) = (placed.pins()[1], placed.terminals()[1]);
    let place = |h: &mut Harness<'_, PcbApp>, pointer: egui::Pos2| {
        h.key_press_modifiers(Modifiers::COMMAND, Key::L);
        h.run();
        name(h, "SNAP");
        click(h, "Place");
        h.hover_at(pointer);
        h.run();
        click_canvas_at(h, pointer);
    };
    let free = at(&h, Point { x_nm: pin.x_nm + 8 * pcbcraft_engine::schematic::GRID_NM, y_nm: pin.y_nm - 6 * pcbcraft_engine::schematic::GRID_NM })
        + egui::vec2(3.0, 2.0);
    place(&mut h, free);
    let exact = h.state().views.active.camera.unsnapped(free, h.get_by_label("Schematic canvas").rect());
    assert_eq!(h.state().session.project().unwrap().net_labels()[0].at, exact);
    assert_ne!(exact.x_nm % pcbcraft_engine::schematic::GRID_NM, 0);
    let near_pin = at(&h, pin) + egui::vec2(2.0, 1.0);
    place(&mut h, near_pin);
    let project = h.state().session.project().unwrap();
    assert!(project.net_labels().iter().any(|label| label.at == pin), "the pin still takes the label");
    let graph = project.connectivity();
    assert_eq!(graph.net_name(graph.net_index_for(terminal).unwrap()), "SNAP");
}

/// The form, keyboard and pointer menu can all override pin orientation. Explicit name text
/// still renders at its own angle when the glyph is rotated.
#[test]
fn manual_net_label_rotation_overrides_the_pin() {
    enum Control {
        Form,
        Keyboard,
        Menu,
    }
    for (control, rotation) in [(Control::Form, 0), (Control::Keyboard, 270), (Control::Menu, 270)] {
        let mut h = editor(1400.);
        h.state_mut().parts.set_repeat(false);
        resistor(&mut h, "resistor");
        let pin = h.state().session.project().unwrap().symbols()[0].pins()[0];
        h.key_press_modifiers(Modifiers::COMMAND, Key::L);
        h.run();
        name(&mut h, "MANUAL");
        if matches!(control, Control::Form) {
            h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Rotation").click();
            h.run();
            click(&mut h, "0°");
        }
        click(&mut h, "Place");
        let pointer = at(&h, pin);
        h.hover_at(pointer);
        h.run();
        match control {
            Control::Form => {}
            Control::Keyboard => {
                h.key_press(Key::R);
                h.run();
            }
            Control::Menu => {
                super::tool_modes::right_click(&mut h, pointer);
                click(&mut h, "Rotate");
            }
        }
        click_canvas_at(&mut h, pointer);
        let label = h.state().session.project().unwrap().net_labels()[0].clone();
        assert_eq!(label.rotation, rotation);
        let revision = h.state().session.revision();
        let text = pcbcraft_engine::schematic::fields::Layout { rotation: 180, ..Default::default() };
        h.state_mut()
            .session
            .apply(
                engine::SET,
                &json!({"id":label.object_id(),"name":label.name,"style":label.style,"x_nm":label.at.x_nm,"y_nm":label.at.y_nm,
                    "rotation":label.rotation,"text":text,"expected_revision":revision}),
            )
            .unwrap();
        h.run();
        assert_eq!(label_ink(&h, "MANUAL").1, -std::f32::consts::PI);
        let edited = &h.state().session.project().unwrap().net_labels()[0];
        assert_eq!((edited.at, edited.rotation), (label.at, label.rotation));
    }
}

/// Ordinary local/global labels keep style-owned text in both property presentations;
/// editing their name must not create a layout that changes alignment or orientation.
#[test]
fn ordinary_labels_do_not_offer_independent_text_appearance() {
    for style in ["local", "global"] {
        let mut h = editor(1200.);
        let revision = h.state().session.revision();
        h.state_mut().run(engine::ADD, &json!({"name":"SIGNAL","style":style,"x_nm":0,"y_nm":0,"rotation":90,"expected_revision":revision}));
        let label = h.state().session.project().unwrap().net_labels()[0].clone();
        h.state_mut().select(pcbcraft_engine::selection::Selection::one_net_label(label.id));
        h.state_mut().properties_open = true;
        h.run();
        h.get_by_label("Net name");
        assert!(h.query_by_label("Text appearance").is_none());
        click(&mut h, "More properties ↗");
        assert!(matches!(h.state().dialog, Dialog::NetLabel(_)));
        assert!(h.query_by_label("Text appearance").is_none());
        name(&mut h, "RENAMED");
        click(&mut h, "Apply");
        let project = h.state().session.project().unwrap();
        let edited = &project.net_labels()[0];
        assert_eq!(edited.name, "RENAMED");
        assert_eq!((edited.at, edited.style, edited.rotation), (label.at, label.style, label.rotation));
        assert!(edited.text.is_none());
    }
}

/// Power placement accepts a preset, previews rotation without editing, and commits once.
/// Hover hotkeys edit/move/delete the label instead of any component underneath its ink.
#[test]
fn power_placement_edit_move_delete_and_undo() {
    let mut h = editor(1400.);
    let revision = h.state().session.revision();
    h.key_press(Key::P);
    h.run();
    h.get_by_label("GND").scroll_to_me();
    h.run();
    click(&mut h, "GND");
    assert_eq!(h.get_by_label("Value").value().as_deref(), Some("GND"));
    click(&mut h, "Place");
    assert_eq!(h.state().session.revision(), revision);
    h.key_press(Key::R);
    h.run();
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::PlaceSymbol { turns: 1, .. })));
    let point = canvas_center(&h);
    click_canvas_at(&mut h, point);
    assert_eq!(h.state().session.revision(), revision + 1);
    let symbol = h.state().session.project().unwrap().symbols()[0].clone();
    assert_eq!(symbol.definition.id, "gnd");
    let hover = at(&h, symbol.position) + egui::vec2(17., -5.) * (h.state().views.active.camera.unit_step() / 10.);
    h.hover_at(hover);
    h.run();
    h.key_press(Key::E);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::EditFields(_)));
    h.get_by_label("Value").click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.get_by_label("Value").type_text("GNDA");
    h.run();
    click(&mut h, "OK");
    assert_eq!(h.state().session.project().unwrap().component(&symbol).unwrap().value(), "GNDA");
    h.hover_at(hover);
    h.run();
    h.key_press(Key::G);
    h.run();
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Move { .. })));
    click_canvas_at(&mut h, hover + egui::vec2(80., 40.));
    let moved = h.state().session.project().unwrap().symbols()[0].clone();
    assert_ne!(moved.position, symbol.position);
    let hover = at(&h, moved.position) + egui::vec2(17., -5.) * (h.state().views.active.camera.unit_step() / 10.);
    h.hover_at(hover);
    h.run();
    h.key_press(Key::Delete);
    h.run();
    assert!(h.state().session.project().unwrap().symbols().is_empty());
    click(&mut h, "Undo");
    assert_eq!(h.state().session.project().unwrap().symbols()[0], moved);
}

/// Ground starts immediately from both ribbon layouts, with no catalog/form or history edit.
/// Rotation and cancellation are previews; placing and undoing use the shared named-net command.
#[test]
fn ground_ribbon_places_directly_and_cancels_without_edits() {
    for width in [1400., 420.] {
        let mut h = editor(width);
        let original = h.state().session.inspect();
        let revision = h.state().session.revision();
        h.key_press(Key::P);
        h.run();
        click(&mut h, "Dock Parts Catalog");
        assert!(h.state().parts.open);
        for cancel in [true, false] {
            if width < 1000. {
                click(&mut h, "Place menu");
                click(&mut h, "Ground");
            } else {
                click(&mut h, "Place ground");
            }
            assert!(!h.state().parts.open);
            assert!(matches!(h.state().dialog, Dialog::None));
            assert!(
                matches!(&h.state().views.active.schematic.tool,Some(Tool::PlaceSymbol {definition,value,turns:0,..}) if definition.id=="gnd" && value=="GND")
            );
            assert_eq!(h.state().session.inspect(), original);
            h.key_press(Key::R);
            h.run();
            if cancel {
                h.key_press(Key::Escape);
                h.run();
                assert!(h.state().views.active.schematic.tool.is_none());
                assert_eq!(h.state().session.inspect(), original);
            } else {
                let point = canvas_center(&h);
                click_canvas_at(&mut h, point);
                assert_eq!(h.state().session.revision(), revision + 1);
                let symbol = &h.state().session.project().unwrap().symbols()[0];
                assert_eq!((symbol.definition.id.as_str(), symbol.turns()), ("gnd", 1));
                click(&mut h, "Undo");
                assert!(h.state().session.project().unwrap().symbols().is_empty());
                click(&mut h, "Redo");
                assert_eq!(h.state().session.project().unwrap().symbols()[0].definition.id, "gnd");
            }
        }
    }
}

/// Local/global shortcuts and compact caption-menu controls reach the same form. Escape closes
/// the scope menu first. Dismissing a draft or preview leaves encoded bytes and history unchanged.
#[test]
fn label_tools_and_cancel_at_both_widths() {
    for width in [1400., 600.] {
        let mut h = editor(width);
        let original = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let revision = h.state().session.revision();
        let home = h.get_by_label("Home").rect().center();
        h.key_press(Key::L);
        h.run();
        name(&mut h, "DISCARD");
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Scope").click();
        h.run();
        h.get_by_label("Global");
        h.key_press(Key::Escape);
        h.run();
        assert!(matches!(h.state().dialog, Dialog::NetLabel(_)));
        assert!(h.query_by_label("Global").is_none());
        h.key_press(Key::Escape);
        h.run();
        assert!(matches!(h.state().dialog, Dialog::None));

        h.key_press(Key::L);
        h.run();
        name(&mut h, "DISCARD");
        h.event(egui::Event::PointerMoved(home));
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: home, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
            h.run();
        }
        assert!(matches!(h.state().dialog, Dialog::None));
        assert!(!h.state().home);
        assert!(h.state().views.active.schematic.tool.is_none());

        h.key_press(Key::L);
        h.run();
        name(&mut h, "RESET");
        click(&mut h, "Place");
        assert!(matches!(h.state().views.active.schematic.tool,Some(Tool::NetLabel {ref label,..}) if label.style==Style::Local));
        h.key_press(Key::Escape);
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::L);
        h.run();
        name(&mut h, "VBUS");
        click(&mut h, "Place");
        assert!(matches!(h.state().views.active.schematic.tool,Some(Tool::NetLabel {ref label,..}) if label.style==Style::Global));
        h.key_press(Key::Escape);
        h.run();
        h.get_by_label("Place menu").scroll_to_me();
        h.run();
        click(&mut h, "Place menu");
        click(&mut h, "Ground");
        assert!(!h.state().parts.open);
        assert!(matches!(h.state().views.active.schematic.tool,Some(Tool::PlaceSymbol {ref definition,..}) if definition.id=="gnd"));
        h.key_press(Key::Escape);
        h.run();
        assert_eq!(h.state().session.revision(), revision);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), original);
    }
}

/// A new label's name starts empty, with Place unavailable, so neither the button nor Enter
/// starts a placement; typing straight away (the field has focus) names the label, and the
/// placed label carries exactly that name (#2122).
#[test]
fn a_new_label_starts_without_a_name_and_takes_the_typed_one() {
    for (modifiers, style) in [(Modifiers::NONE, Style::Local), (Modifiers::COMMAND, Style::Global)] {
        let mut h = editor(1400.);
        h.state_mut().parts.set_repeat(false);
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        h.key_press_modifiers(modifiers, Key::L);
        h.run();
        assert_eq!(h.get_by_label("Net name").value().unwrap_or_default(), "", "{style:?}");
        assert!(h.get_by_label("Place").accesskit_node().is_disabled(), "{style:?}");
        click(&mut h, "Place");
        h.key_press(Key::Enter);
        h.run();
        assert!(matches!(h.state().dialog, Dialog::NetLabel(_)), "{style:?}: the form stays open");
        assert!(h.state().views.active.schematic.tool.is_none(), "{style:?}: no placement starts");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);

        click(&mut h, "Cancel");
        h.key_press_modifiers(modifiers, Key::L);
        h.run();
        h.get_by_label("Net name").type_text("I2C_SDA");
        h.run();
        assert!(!h.get_by_label("Place").accesskit_node().is_disabled(), "{style:?}");
        click(&mut h, "Place");
        let origin = at(&h, Point { x_nm: 0, y_nm: 0 });
        click_canvas_at(&mut h, origin);
        let project = h.state().session.project().unwrap();
        let [label] = project.net_labels() else { panic!("{style:?}: exactly one label is placed") };
        assert_eq!((label.name.as_str(), label.style), ("I2C_SDA", style));
    }
}

/// Properties of an existing label open with its whole name selected, so typing replaces it.
#[test]
fn label_properties_select_the_current_name() {
    let mut h = editor(1400.);
    let revision = h.state().session.revision();
    h.state_mut().run(engine::ADD, &json!({"name":"RESET","style":"local","x_nm":0,"y_nm":0,"expected_revision":revision}));
    h.run();
    let anchor = at(&h, Point { x_nm: 0, y_nm: 0 });
    h.hover_at(anchor);
    h.run();
    h.key_press(Key::E);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::NetLabel(_)));
    h.get_by_label("Net name").type_text("NRST");
    h.run();
    assert_eq!(h.get_by_label("Net name").value().as_deref(), Some("NRST"));
    click(&mut h, "Apply");
    assert_eq!(h.state().session.project().unwrap().net_labels()[0].name, "NRST");
}

/// The live adapter discovers and executes named-anchor commands; GUI history and both
/// inspectors use the same names. A form captured before a concurrent edit cannot overwrite it.
#[test]
fn live_commands_inspection_names_and_stale_form() {
    use crate::live_control::LiveEditor;
    use pcbcraft_mcp::live::call_editor;
    let mut h = editor(1400.);
    let ctx = h.ctx.clone();
    let revision = h.state().session.revision();
    let result = call_editor(
        &mut LiveEditor { app: h.state_mut(), ctx: &ctx },
        &json!({"method":"engine.execute","params":{"command":engine::ADD,"params":{"name":"+3V3","style":"global","x_nm":0,"y_nm":0,"expected_revision":revision}}}),
    );
    assert!(result.is_ok(), "{result:?}");
    h.run();
    toggle_net_inspector(&mut h);
    h.get_by_label("+3V3");
    let label = h.state().session.project().unwrap().net_labels()[0].clone();
    let p = at(&h, label.at);
    h.hover_at(p);
    h.run();
    h.key_press(Key::E);
    h.run();
    h.state_mut().session.apply("project.rename", &json!({"name":"Concurrent"})).unwrap();
    name(&mut h, "+5V");
    click(&mut h, "Apply");
    assert_eq!(h.state().session.project().unwrap().net_labels()[0].name, "+3V3");
    assert!(h.state().message.as_deref().unwrap_or_default().contains("changed"));
}

/// Text clicks select a label without opening its form. Selection supports properties and
/// toolbar actions away from the pointer, while clicking empty canvas releases it normally.
#[test]
fn label_selection_routes_toolbar_and_keyboard_without_mutating_data() {
    let mut h = editor(1400.);
    let revision = h.state().session.revision();
    h.state_mut().run(engine::ADD, &json!({"name":"RESET","style":"local","x_nm":0,"y_nm":0,"expected_revision":revision}));
    h.run();
    let point = at(&h, Point { x_nm: 0, y_nm: 0 });
    click_canvas_at(&mut h, point + egui::vec2(25., -10.));
    assert!(h.state().views.active.schematic.selection.single_net_label().is_some());
    assert!(matches!(h.state().dialog, Dialog::None));
    let revision = h.state().session.revision();
    h.hover_at(point + egui::vec2(200., 100.));
    h.run();
    h.key_press(Key::E);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::NetLabel(_)));
    click(&mut h, "Cancel");
    assert_eq!(h.state().session.revision(), revision);
    click(&mut h, "Rotate selected object");
    assert_eq!(h.state().session.project().unwrap().net_labels()[0].rotation, 90);
    h.get_by_label("Modify menu").scroll_to_me();
    h.run();
    click(&mut h, "Modify menu");
    click(&mut h, "Delete");
    assert!(h.state().session.project().unwrap().net_labels().is_empty());
    click(&mut h, "Undo");
    let point = at(&h, Point { x_nm: 0, y_nm: 0 });
    click_canvas_at(&mut h, point + egui::vec2(25., -10.));
    click_canvas_at(&mut h, point + egui::vec2(200., 100.));
    assert!(h.state().views.active.schematic.selection.single_net_label().is_none());
}

/// Marker placement uses magnetic contact coordinates even when the focused view's snap
/// spacing would otherwise pull an existing pin off its electrical anchor.
#[test]
fn power_placement_reaches_pins_between_grid_points() {
    let mut h = editor(1400.);
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":1_270_000,"y_nm":0,"expected_revision":revision}));
    h.state_mut().views.active.camera.set_snap_nm(2_540_000);
    h.run();
    let pin = h.state().session.project().unwrap().symbols()[0].terminals()[0];
    let point = h.state().session.project().unwrap().terminal_position(pin).unwrap();
    let screen = at(&h, point);
    assert_ne!(h.state().views.active.camera.snap(screen, h.get_by_label("Schematic canvas").rect()), point);
    h.key_press(Key::P);
    h.run();
    h.get_by_label("GND").scroll_to_me();
    h.run();
    click(&mut h, "GND");
    click(&mut h, "Place");
    click_canvas_at(&mut h, screen);
    let project = h.state().session.project().unwrap();
    assert_eq!(project.symbols()[1].position, point);
    let index = project.connectivity().net_index_for(pin).unwrap();
    assert_eq!(project.connectivity().net_name(index), "GND");
}

/// Deleting the last label of a wired net shows the engine's warning in the status bar, without
/// a dialog, and the next edit (here Undo) hides it.
#[test]
fn deleting_the_last_label_warns_in_the_status_bar() {
    let mut h = editor(1400.);
    for x in [0, 20 * pcbcraft_engine::schematic::GRID_NM] {
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":x,"y_nm":0,"expected_revision":revision}));
    }
    let pins: Vec<_> = h.state().session.project().unwrap().symbols().iter().map(|symbol| symbol.terminals()[0]).collect();
    for pin in &pins {
        let at = h.state().session.project().unwrap().terminal_position(*pin).unwrap();
        let revision = h.state().session.revision();
        h.state_mut().run(engine::ADD, &json!({"name":"VIN","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":revision}));
    }
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::CONNECT_PINS, &json!({"from":pins[0].inspect(),"to":pins[1].inspect(),"expected_revision":revision}));
    let labels: Vec<_> = h.state().session.project().unwrap().net_labels().iter().map(|label| label.object_id()).collect();
    for id in &labels {
        let revision = h.state().session.revision();
        h.state_mut().run(engine::DELETE, &json!({"id":id,"expected_revision":revision}));
        h.run();
        assert!(h.state().message.is_none());
    }
    assert!(h.query_by_label_contains("Net VIN no longer has a label or power symbol").is_some());
    assert!(matches!(h.state().dialog, Dialog::None));
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    assert!(h.query_by_label_contains("no longer has a label").is_none());
}

/// Y on a label preview puts its name below the wire before it is placed, and X and Y on the placed
/// label mirror it again; its anchor never moves. A moved label mirrored back loses its stored layout's effect.
#[test]
fn x_and_y_mirror_a_net_label_while_placing_and_after() {
    let mut h = editor(1400.);
    h.state_mut().parts.set_repeat(false);
    h.key_press(Key::L);
    h.run();
    h.get_by_label("Net name").type_text("CLK");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    let anchor = Point { x_nm: 0, y_nm: 0 };
    let screen = at(&h, anchor);
    h.hover_at(screen);
    h.run();
    assert!(label_ink(&h, "CLK").0.y < screen.y);
    h.key_press(Key::Y);
    h.run();
    assert!(label_ink(&h, "CLK").0.y > screen.y, "the preview's name goes below the wire");
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state().message, None);
    let side = |h: &Harness<'_, PcbApp>| {
        assert_eq!(h.state().session.project().unwrap().net_labels()[0].at, anchor);
        let ink = label_ink(h, "CLK").0 - screen;
        (ink.x > 0., ink.y > 0.)
    };
    assert_eq!(side(&h), (true, true));
    h.hover_at(label_ink(&h, "CLK").0);
    h.run();
    h.key_press(Key::X);
    h.run();
    assert_eq!(side(&h), (false, true));
    h.hover_at(label_ink(&h, "CLK").0);
    h.run();
    h.key_press(Key::Y);
    h.run();
    assert_eq!(side(&h), (false, false));
    let id = h.state().session.project().unwrap().net_labels()[0].id;
    h.state_mut().select(pcbcraft_engine::selection::Selection::one_net_label(id));
    h.run();
    h.state_mut().mirror_selected(pcbcraft_engine::schematic::MirrorAxis::Horizontal);
    h.run();
    assert_eq!(side(&h), (true, false), "the ribbon's Mirror X acts on the selected label");

    // A move preview mirrored back to the automatic place replaces the stored layout.
    h.state_mut().mirror_selected(pcbcraft_engine::schematic::MirrorAxis::Vertical);
    h.run();
    assert!(h.state().session.project().unwrap().net_labels()[0].text.is_some());
    h.hover_at(label_ink(&h, "CLK").0);
    h.run();
    h.key_press(Key::M);
    h.run();
    h.hover_at(screen);
    h.run();
    h.key_press(Key::Y);
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(side(&h), (true, false));
    assert_eq!(h.state().session.project().unwrap().net_labels()[0].text, None);
}
