use super::*;
use crate::tests::{click, harness};
use egui_kittest::kittest::Queryable;
use pcbcraft_engine::{PLACE_SYMBOL, schematic::GRID_NM, selection::Selection};
use std::sync::Arc;

/// Copy output is an OS clipboard request, not an application-local memory buffer.
fn copied_text(h: &mut egui_kittest::Harness<'_, PcbApp>) -> String {
    h.event(Event::Copy);
    h.step();
    h.output()
        .platform_output
        .commands
        .iter()
        .find_map(|command| match command {
            egui::OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        })
        .unwrap()
}

/// Create one selected native part through the same command as the canvas tool.
fn source() -> egui_kittest::Harness<'static, PcbApp> {
    let mut h = harness();
    h.state_mut().session.apply("project.new", &json!({"name":"Clipboard UI"})).unwrap();
    let revision = h.state().session.revision();
    h.state_mut().run(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":revision}));
    let id = h.state().session.project().unwrap().symbols()[0].id();
    h.state_mut().select(Selection::one_symbol(id));
    h.run();
    h
}

/// Exercise the same native key translation as the desktop app, without a window or OS data.
#[cfg(not(target_arch = "wasm32"))]
fn native_press(key: Key, modifiers: Modifiers) -> Event {
    use winit::keyboard::{Key as WinitKey, KeyCode, NamedKey, PhysicalKey};

    struct NoDisplay;
    impl winit::raw_window_handle::HasDisplayHandle for NoDisplay {
        fn display_handle(&self) -> Result<winit::raw_window_handle::DisplayHandle<'_>, winit::raw_window_handle::HandleError> {
            Err(winit::raw_window_handle::HandleError::NotSupported)
        }
    }

    let (_, code, logical) = [
        (Key::C, KeyCode::KeyC, WinitKey::Character("c".into())),
        (Key::X, KeyCode::KeyX, WinitKey::Character("x".into())),
        (Key::V, KeyCode::KeyV, WinitKey::Character("v".into())),
        (Key::Backspace, KeyCode::Backspace, WinitKey::Named(NamedKey::Backspace)),
        (Key::Delete, KeyCode::Delete, WinitKey::Named(NamedKey::Delete)),
    ]
    .into_iter()
    .find(|(candidate, _, _)| *candidate == key)
    .expect("native press requires a clipboard or deletion test key");
    let mut state = egui_winit::State::new(Context::default(), egui::ViewportId::ROOT, &NoDisplay, None, None, None);
    state.set_test_clipboard(None, None);
    state.set_modifiers_for_testing(modifiers);
    state.translate_keyboard_input_for_testing(PhysicalKey::Code(code), &logical, None, winit::event::ElementState::Pressed);
    let events = &state.egui_input().events;
    assert_eq!(events.len(), 1);
    events[0].clone()
}

/// Record through the Shortcuts page, including an optional modifier change while the key is
/// down, then release everything and advance past the recorder's settle delay.
#[cfg(not(target_arch = "wasm32"))]
fn record_wire(h: &mut egui_kittest::Harness<'_, PcbApp>, key: Key, modifiers: Modifiers, late: Option<Modifiers>) {
    h.state_mut().help_action(crate::Help::Shortcuts);
    h.run();
    h.state_mut().keymap.start_capture(crate::keymap::SCHEMATIC_DRAW_WIRE, 0);
    h.event(native_press(key, modifiers));
    h.step();
    if let Some(modifiers) = late {
        h.event(Event::ModifiersChanged(modifiers));
        h.step();
    }
    h.event(Event::Key { key, physical_key: Some(key), pressed: false, repeat: false, modifiers: Modifiers::NONE });
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.step();
    h.input_mut().time = Some(h.ctx.input(|i| i.time) + crate::keymap::RECORD_SETTLE_SECONDS + 0.1);
    h.step();
    h.input_mut().time = None;
    h.run();
    assert!(!h.state().keymap.capturing());
}

/// Exact modified clipboard and deletion keys on a sheet must arm Wire without copying,
/// cutting or deleting the selected resistor or requesting a paste.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn recorded_shortcuts_override_clipboard_and_delete_on_a_selected_symbol() {
    let command = Modifiers { command: true, mac_cmd: true, ..Modifiers::NONE };
    let shifted = Modifiers { shift: true, ..command };
    for (key, modifiers) in [
        (Key::C, shifted),
        (Key::X, shifted),
        (Key::V, Modifiers { alt: true, ..command }),
        (Key::Backspace, Modifiers::SHIFT),
        (Key::Delete, Modifiers::ALT),
        #[cfg(not(target_os = "windows"))] // Windows translates this to Cut, not a key press.
        (Key::Delete, Modifiers::SHIFT),
    ] {
        let mut h = source();
        record_wire(&mut h, key, modifiers, None);
        click(&mut h, "OK");
        assert!(matches!(h.state().dialog, Dialog::None));
        assert!(h.state().keymap.matches_chord(crate::keymap::SCHEMATIC_DRAW_WIRE, &crate::keymap::key_name(key, modifiers)));
        assert!(h.state().views.active.schematic.selection.single_symbol().is_some());
        let before = h.state().session.snapshot().unwrap();
        h.event(native_press(key, modifiers));
        h.step();
        assert!(matches!(h.state().views.active.schematic.tool, Some(crate::Tool::Wire { .. })));
        assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
        assert!(h.state().clipboard_request.is_none());
        assert!(!h.output().platform_output.commands.iter().any(|command| matches!(command, egui::OutputCommand::CopyText(_))));
    }
}

/// Application shortcuts win too, but a board-only binding cannot suppress deletion on a sheet.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn schematic_delete_fallback_respects_the_active_workspace() {
    let mut h = source();
    h.state_mut().keymap.bind(crate::keymap::FILE_PREFERENCES, "Alt+Delete", false).unwrap();
    let before = h.state().session.snapshot().unwrap();
    h.event(native_press(Key::Delete, Modifiers::ALT));
    h.step();
    assert!(matches!(h.state().dialog, Dialog::Preferences(_)));
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));

    for (key, modifiers) in [(Key::Delete, Modifiers::NONE), (Key::Backspace, Modifiers::NONE), (Key::Backspace, Modifiers::SHIFT)] {
        let mut h = source();
        h.state_mut().keymap.bind(crate::keymap::BOARD_VIA, "Shift+Backspace", false).unwrap();
        h.event(native_press(key, modifiers));
        h.step();
        assert!(h.state().session.project().unwrap().symbols().is_empty());
    }
}

/// Exact clipboard actions still take precedence over raw Copy and Paste.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn modified_clipboard_keys_keep_duplicate_and_paste_options() {
    let shifted = Modifiers { ctrl: true, command: true, shift: true, ..Modifiers::NONE };
    let mut h = source();
    h.state_mut().keymap.bind(crate::keymap::EDIT_DUPLICATE, "Ctrl+Shift+C", false).unwrap();
    h.event(native_press(Key::C, shifted));
    h.step();
    assert!(h.state().views.active.schematic.clipboard.active());
    assert!(!h.output().platform_output.commands.iter().any(|command| matches!(command, egui::OutputCommand::CopyText(_))));

    let mut h = source();
    h.event(native_press(Key::V, shifted));
    h.step();
    assert!(matches!(h.state().clipboard_request, Some((_, true))));
}

/// A late Command after physical Control+letter cannot create a dead shortcut: replay with
/// both modifiers already held produces a clipboard event, not a dispatchable key.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn late_command_cannot_bypass_native_clipboard_reservations() {
    let control = Modifiers { ctrl: true, ..Modifiers::NONE };
    let both = Modifiers { mac_cmd: true, command: true, ..control };
    for key in [Key::C, Key::X, Key::V] {
        assert!(matches!(native_press(key, control), Event::Key { pressed: true, .. }));
        assert!(matches!(native_press(key, both), Event::Copy | Event::Cut | Event::Paste(_)));
        let mut h = source();
        record_wire(&mut h, key, control, Some(both));
        h.get_by_label(&format!("Ctrl+Cmd+{} is reserved by PCBCraft", key.name()));
        click(&mut h, "OK");
        assert_eq!(h.state().keymap.effective(crate::keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("W"));
    }
}

/// Portable OS text from one app instance starts a cancellable preview in another; clicking the
/// actual canvas creates fresh objects and one undo step, with no dependency on source memory.
#[test]
fn copy_between_independent_instances_uses_system_clipboard_events() {
    let mut from = source();
    let text = copied_text(&mut from);
    let mut to = source();
    let before = to.state().session.snapshot().unwrap();
    to.event(Event::Paste(text));
    to.run();
    assert!(to.state().views.active.schematic.clipboard.active());
    assert!(Arc::ptr_eq(&before, &to.state().session.snapshot().unwrap()));
    let rect = to.get_by_label("Schematic canvas").rect();
    let at = to.state().views.active.camera.screen(Point { x_nm: 12 * GRID_NM, y_nm: 8 * GRID_NM }, rect);
    crate::tests::click_canvas_at(&mut to, at);
    to.run();
    assert_eq!(to.state().message, None);
    assert_eq!(to.state().session.project().unwrap().symbols().len(), 2);
    assert!(!to.state().views.active.schematic.clipboard.active());
    click(&mut to, "Undo");
    crate::tests::assert_same_content(&before, &to.state().session.snapshot().unwrap());
}

/// Escape, a competing command, replacement opening and native focus loss discard previews.
#[test]
fn clipboard_previews_cancel_without_history() {
    let mut from = source();
    let text = copied_text(&mut from);
    for mode in 0..4 {
        let mut h = source();
        h.event(Event::Paste(text.clone()));
        h.run();
        match mode {
            0 => h.key_press(Key::Escape),
            1 => {
                h.state_mut().session.apply("project.rename", &json!({"name":"Changed"})).unwrap();
            }
            2 => {
                let p = h.state().session.snapshot().unwrap();
                h.state_mut().session.open_snapshot(p);
            }
            _ => h.event(Event::WindowFocused(false)),
        }
        h.run();
        let before = h.state().session.snapshot().unwrap();
        let rect = h.get_by_label("Schematic canvas").rect();
        crate::tests::click_canvas_at(&mut h, rect.center());
        h.run();
        assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()), "mode {mode}");
        assert!(!h.state().views.active.schematic.clipboard.active(), "mode {mode}");
    }
}

/// Paste Options retains its captured revision; conflicting references leave the complete design
/// unchanged. Duplicate creates a preview without overwriting the person's OS clipboard.
#[test]
fn paste_options_and_duplicate_share_the_validated_path() {
    let mut h = source();
    let text = copied_text(&mut h);
    h.run();
    h.state_mut().receive_schematic_clipboard(text, true);
    h.run();
    h.get_by_label("Keep original references").click();
    h.get_by_label("Paste at original position").click();
    h.run();
    let before = h.state().session.snapshot().unwrap();
    click(&mut h, "Paste");
    assert!(matches!(h.state().dialog, Dialog::PasteOptions(_)));
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    click(&mut h, "Cancel");
    h.state_mut().duplicate_schematic_clipboard();
    h.run();
    assert!(h.state().views.active.schematic.clipboard.active());
}

/// Text entry owns its Copy/Paste events; malformed design text fails without creating a tool.
#[test]
fn invalid_clipboard_text_is_rejected_without_a_partial_edit() {
    let mut h = source();
    let before = h.state().session.snapshot().unwrap();
    h.event(Event::Paste("{invalid native clipboard JSON}".into()));
    h.run();
    assert!(h.state().message.as_ref().is_some_and(|s| s.contains("supported PCBcraft")));
    assert!(!h.state().views.active.schematic.clipboard.active());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// A split-pane paste is owned by its destination view; the other camera and selection survive.
#[test]
fn paste_between_split_views_uses_the_destination_camera() {
    let mut h = source();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().browser.open = false;
    h.run();
    let text = copied_text(&mut h);
    h.run();
    click(&mut h, "View");
    click(&mut h, "Split editor views");
    let path = h.state().views.active.sheet_path(&h.state().session).unwrap();
    h.get_all_by_label(&path).nth(1).unwrap().click();
    h.run();
    let source_id = crate::ViewId(0);
    let camera_before = h
        .state()
        .views
        .view(source_id)
        .unwrap()
        .camera
        .screen(Point { x_nm: 0, y_nm: 0 }, egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100., 100.)));
    let selected = h.state().views.view(source_id).unwrap().schematic.selection.clone();
    h.event(Event::Paste(text));
    h.run();
    let id = h.state().views.active.id();
    let rect = h.get_by_label(&format!("Schematic canvas {}", id.0 + 1)).rect();
    let at = h.state().views.active.camera.screen(Point { x_nm: 8 * GRID_NM, y_nm: 8 * GRID_NM }, rect);
    crate::tests::click_canvas_at(&mut h, at);
    assert_eq!(h.state().session.project().unwrap().symbols().len(), 2);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().views.view(source_id).unwrap().schematic.selection, selected);
    assert_eq!(
        h.state()
            .views
            .view(source_id)
            .unwrap()
            .camera
            .screen(Point { x_nm: 0, y_nm: 0 }, egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100., 100.))),
        camera_before
    );
}

/// With the destination view's snapping off, a paste lands where the pointer clicks, off the grid.
#[test]
fn paste_with_snapping_off_lands_at_the_pointer() {
    let mut h = source();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().browser.open = false;
    h.run();
    let text = copied_text(&mut h);
    h.run();
    let id = h.state().views.active.id();
    h.state_mut().set_view_snap(id, false);
    h.event(Event::Paste(text));
    h.run();
    let rect = h.get_by_label("Schematic canvas").rect();
    let at = h.state().views.active.camera.screen(Point { x_nm: 8 * GRID_NM, y_nm: 8 * GRID_NM }, rect) + egui::vec2(3.0, 2.0);
    let exact = h.state().views.active.camera.unsnapped(at, rect);
    crate::tests::click_canvas_at(&mut h, at);
    let symbols = h.state().session.project().unwrap().symbols();
    assert_eq!(symbols.len(), 2);
    assert_eq!(symbols[1].position, exact);
    assert_ne!(exact.x_nm % GRID_NM, 0);
}

/// A delayed platform response may never move a captured menu request into a newer revision.
#[test]
fn late_clipboard_reads_do_not_retarget_after_a_competing_edit() {
    let mut h = source();
    let text = copied_text(&mut h);
    h.run();
    let ctx = h.ctx.clone();
    h.state_mut().request_clipboard(&ctx, false);
    h.state_mut().session.apply("project.rename", &json!({"name":"New revision"})).unwrap();
    h.run();
    let before = h.state().session.snapshot().unwrap();
    h.event(Event::Paste(text));
    h.run();
    assert!(!h.state().views.active.schematic.clipboard.active());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// A visible paste ghost does not grant Cut authority over the retained source selection.
#[test]
fn cut_and_duplicate_ignore_source_selection_during_preview() {
    let mut h = source();
    let text = copied_text(&mut h);
    h.event(Event::Paste(text));
    h.run();
    let before = h.state().session.snapshot().unwrap();
    h.event(Event::Cut);
    h.run();
    h.state_mut().duplicate_schematic_clipboard();
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert!(h.state().views.active.schematic.clipboard.active());
}

/// Native menu reads belong to the initiating canvas, even if a text dialog opens before delivery.
#[test]
fn pending_canvas_read_cannot_paste_native_json_into_a_dialog() {
    let mut h = source();
    let text = copied_text(&mut h);
    h.run();
    let ctx = h.ctx.clone();
    h.state_mut().request_clipboard(&ctx, false);
    h.state_mut().dialog = Dialog::Name { command: "project.rename", text: "Keep this draft".into(), error: None, focused: false };
    h.run();
    let before = h.state().session.snapshot().unwrap();
    h.event(Event::Paste(text));
    h.run();
    assert!(matches!(&h.state().dialog, Dialog::Name { text, .. } if text == "Keep this draft"));
    assert!(h.state().clipboard_request.is_none());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert!(!h.state().views.active.schematic.clipboard.active());
}

/// An empty platform result retires its options request, without marking a later direct paste.
#[test]
fn empty_clipboard_completion_clears_pending_options() {
    let mut h = source();
    let text = copied_text(&mut h);
    h.run();
    let ctx = h.ctx.clone();
    h.state_mut().request_clipboard(&ctx, true);
    h.event(Event::Paste(String::new()));
    h.run();
    assert!(h.state().clipboard_request.is_none());
    assert!(matches!(h.state().dialog, Dialog::None));
    h.event(Event::Paste(text));
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(h.state().views.active.schematic.clipboard.active());
}

/// An egui 0.37 image-only result completes a captured text read without editing the project
/// or applying its Paste Options authority to the next ordinary clipboard event.
#[test]
fn image_only_clipboard_completion_clears_pending_options() {
    let mut h = source();
    let text = copied_text(&mut h);
    h.run();
    let before = h.state().session.snapshot().unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().request_clipboard(&ctx, true);
    h.event(Event::PasteImage(Arc::new(egui::ColorImage::new([1, 1], vec![egui::Color32::WHITE]))));
    h.run();
    assert!(h.state().clipboard_request.is_none());
    assert!(!h.state().views.active.schematic.clipboard.active());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    h.event(Event::Paste(text));
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(h.state().views.active.schematic.clipboard.active());
}

/// A detached initiating pane keeps its own Paste Options form and placement authority.
#[test]
fn paste_options_are_hosted_in_the_initiating_window() {
    let mut h = source();
    let text = copied_text(&mut h);
    let source = h.state().views.active.id();
    let host = h.state_mut().views.open_window(source).unwrap();
    h.state_mut().bind_editor_host(host);
    h.state_mut().receive_schematic_clipboard(text, true);
    assert_eq!(h.state().paste_options_host(), Some(host));
    let origin = h.state().views.active.id();
    let main = h.state().views.main;
    h.state_mut().bind_editor_host(main);
    assert_ne!(h.state().views.active.id(), origin);
    h.state_mut().bind_editor_host(host);
    h.run();
    click(&mut h, "Paste");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(h.state().views.view(origin).unwrap().schematic.clipboard.active());
}

/// A paste that joins two nets finishes after its review as it does without one: the new part is selected
/// and the preview is gone. Cancel keeps the earlier selection.
#[test]
fn a_reviewed_paste_selects_what_it_added() {
    use pcbcraft_engine::{DRAW_WIRE, net_labels};
    for accept in [false, true] {
        let mut h = source();
        // Pin 2 of the part is wired, and so is pin 1 of the copy through the copied wire.
        for (number, x, y) in [(2, 4, -4), (1, -4, 4)] {
            let pin = h.state().session.project().unwrap().symbols()[0].terminals()[number - 1];
            let params = json!({"from":pin.inspect(),"to":{"x_nm":x * GRID_NM,"y_nm":y * GRID_NM},"bends":[],"expected_revision":h.state().session.revision()});
            h.state_mut().session.apply(DRAW_WIRE, &params).unwrap();
        }
        for (name, x, y) in [("OUT", 4, -4), ("IN", -4, 4)] {
            let params = json!({"name":name,"style":"local","x_nm":x * GRID_NM,"y_nm":y * GRID_NM,"expected_revision":h.state().session.revision()});
            h.state_mut().session.apply(net_labels::ADD, &params).unwrap();
        }
        let project = h.state().session.snapshot().unwrap();
        let original = project.symbols()[0].id();
        let wires = project.wires().iter().map(|wire| wire.id()).collect();
        h.state_mut().select(Selection { wires, ..Selection::one_symbol(original.clone()) });
        h.run();
        let text = copied_text(&mut h);
        h.state_mut().select(Selection::one_symbol(original.clone()));
        let anchor = pcbcraft_engine::clipboard::Fragment::from_text(&text).unwrap().anchor();
        h.event(Event::Paste(text));
        h.run();
        let rect = h.get_by_label("Schematic canvas").rect();
        let at = h.state().views.active.camera.screen(Point { x_nm: anchor.x_nm + 8 * GRID_NM, y_nm: anchor.y_nm }, rect);
        crate::tests::click_canvas_at(&mut h, at);
        assert!(matches!(h.state().dialog, Dialog::NetJoin(_)), "{:?}", h.state().message);
        assert!(!h.state().views.active.schematic.clipboard.active());
        click(&mut h, if accept { "Join Nets" } else { "Cancel" });
        let project = h.state().session.snapshot().unwrap();
        let selected = &h.state().views.active.schematic.selection;
        if accept {
            assert_eq!(project.symbols().len(), 2);
            assert_eq!(selected.symbols, [project.symbols()[1].id()].into());
            assert!(!selected.wires.is_empty());
        } else {
            assert_eq!(project.symbols().len(), 1);
            assert_eq!(*selected, Selection::one_symbol(original));
        }
    }
}
