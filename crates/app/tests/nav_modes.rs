//! Headless integration tests for toggleable Pan, Orbit, and Zoom navigation modes:
//! shortcut defaults and Preferences → Shortcuts binding, toggle/switch/Escape semantics,
//! start-area and chrome/popup/dialog guards, cross-chrome pointer motion and click yielding,
//! 2D canvases (Schematic, PCB Layout, Library Editor), 3D Render, and live MCP / Command Search.

use std::time::Duration;

use egui::{CursorIcon, Event, Key, Modifiers, PointerButton, Pos2, Vec2, accesskit::Toggled};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use pcbcraft_app::{PcbApp, ZoomAround, keymap, nav_mode::NavMode};
use pcbcraft_chrome::automation;
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn new_harness(mut app: PcbApp) -> Harness<'static, PcbApp> {
    app.set_automation_observing(true);
    let mut h = Harness::builder()
        .with_size(egui::vec2(1400.0, 900.0))
        .with_step_dt(0.1)
        .with_max_steps(40)
        .build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h
}

fn app_with_nav_keys() -> Result<PcbApp, Box<dyn std::error::Error>> {
    let mut app = PcbApp::default();
    app.keymap_mut().bind(keymap::VIEW_PAN_MODE, "F6", false)?;
    app.keymap_mut().bind(keymap::VIEW_ORBIT_MODE, "F7", false)?;
    app.keymap_mut().bind(keymap::VIEW_ZOOM_MODE, "F8", false)?;
    Ok(app)
}

fn click(h: &mut Harness<'_, PcbApp>, label: &str) {
    h.get_by_label(label).click();
    h.run();
}

fn enter_new_schematic(h: &mut Harness<'_, PcbApp>) {
    click(h, "Home");
    click(h, "New Schematic");
    h.get_by_label("Schematic canvas");
}

fn enter_new_board(h: &mut Harness<'_, PcbApp>) {
    click(h, "Home");
    click(h, "New PCB");
    click(h, "Board setup");
    click(h, "Apply board setup");
    h.get_by_label("PCB canvas");
}

fn switch_workspace(h: &mut Harness<'_, PcbApp>, label: &str) {
    click(h, "Choose workspace");
    click(h, label);
}

fn find_target(h: &Harness<'_, PcbApp>, name: &str) -> Option<automation::Target> {
    automation::targets(&h.ctx).into_iter().find(|target| target.name == name)
}

fn require_target(h: &Harness<'_, PcbApp>, name: &str) -> Result<automation::Target, String> {
    find_target(h, name).ok_or_else(|| {
        let names: Vec<_> = automation::targets(&h.ctx).into_iter().map(|t| t.name).collect();
        format!("automation target `{name}` not found in {names:?}")
    })
}

fn click_target(h: &mut Harness<'_, PcbApp>, name: &str) -> TestResult {
    let target = require_target(h, name)?;
    assert!(target.enabled, "automation target `{name}` should be enabled");
    let pos = target.rect.center();
    h.hover_at(pos);
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.step();
    }
    h.run();
    Ok(())
}

fn set_filter(h: &mut Harness<'_, PcbApp>, text: &str) -> TestResult {
    click_target(h, "keymap:filter")?;
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.key_press(Key::Backspace);
    if !text.is_empty() {
        h.event(Event::Text(text.to_owned()));
    }
    h.run();
    h.run();
    Ok(())
}

fn record_and_settle(h: &mut Harness<'_, PcbApp>, modifiers: Modifiers, key: Key) {
    if !modifiers.is_none() {
        h.event(Event::ModifiersChanged(modifiers));
    }
    h.event(Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers });
    h.step();
    h.event(Event::Key { key, physical_key: Some(key), pressed: false, repeat: false, modifiers: Modifiers::NONE });
    if !modifiers.is_none() {
        h.event(Event::ModifiersChanged(Modifiers::NONE));
    }
    h.step();
    for _ in 0..12 {
        h.step();
    }
    h.run();
}

fn is_toggled(h: &Harness<'_, PcbApp>, label: &str) -> bool {
    h.get_by_label(label).accesskit_node().toggled() == Some(Toggled::True)
}

fn press_key(h: &mut Harness<'_, PcbApp>, key: Key) {
    h.event(Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.step();
    h.event(Event::Key { key, physical_key: Some(key), pressed: false, repeat: false, modifiers: Modifiers::NONE });
    h.step();
}

fn move_pointer(h: &mut Harness<'_, PcbApp>, pos: Pos2) {
    h.event(Event::PointerMoved(pos));
    h.step();
}

fn cursor_icon(h: &Harness<'_, PcbApp>) -> CursorIcon {
    h.output().platform_output.cursor_icon
}

fn nav_bar_zoom_in_pos(h: &Harness<'_, PcbApp>) -> Result<Pos2, String> {
    let view = h.state().active_view_id();
    Ok(require_target(h, &format!("canvas_navigation:{view}:zoom_in"))?.rect.center())
}

#[test]
fn nav_mode_no_default_keys_and_assignable_in_preferences_shortcuts() -> TestResult {
    let default_app = PcbApp::default();
    for (id, label) in [(keymap::VIEW_PAN_MODE, "Pan Mode"), (keymap::VIEW_ORBIT_MODE, "Orbit Mode"), (keymap::VIEW_ZOOM_MODE, "Zoom Mode")] {
        let entry = keymap::SHORTCUTS.iter().find(|entry| entry.id == id).expect("shortcut registered");
        assert_eq!(entry.section, "View");
        assert_eq!(entry.label, label);
        assert_eq!(entry.scope, keymap::Scope::Everywhere);
        assert!(entry.defaults.is_empty(), "{id} must have no default key");
        assert!(default_app.keymap().keys(id).is_empty(), "{id} must start unassigned");
    }

    let mut h = new_harness(default_app);
    enter_new_schematic(&mut h);
    click(&mut h, "Preferences");
    click(&mut h, "Shortcuts");

    for (id, query, key, expected) in [
        (keymap::VIEW_PAN_MODE, "Pan Mode", Key::F6, "F6"),
        (keymap::VIEW_ORBIT_MODE, "Orbit Mode", Key::F7, "F7"),
        (keymap::VIEW_ZOOM_MODE, "Zoom Mode", Key::F8, "F8"),
    ] {
        set_filter(&mut h, query)?;
        click_target(&mut h, &format!("keymap:capture:{id}"))?;
        record_and_settle(&mut h, Modifiers::NONE, key);
        assert_eq!(h.state().keymap().effective(id).as_deref(), Some(expected));
    }

    click(&mut h, "OK");

    let canvas_center = h.get_by_label("Schematic canvas").rect().center();
    move_pointer(&mut h, canvas_center);
    press_key(&mut h, Key::F6);
    assert_eq!(h.state().active_nav_mode(), Some(NavMode::Pan));
    press_key(&mut h, Key::F6);
    assert_eq!(h.state().active_nav_mode(), None);
    Ok(())
}

#[test]
fn nav_mode_toggle_repeat_suppression_switch_and_escape_priority() -> TestResult {
    let mut h = new_harness(app_with_nav_keys()?);
    enter_new_schematic(&mut h);

    let rect = h.get_by_label("Schematic canvas").rect();
    let start = rect.center();
    move_pointer(&mut h, start);

    // Toggle Pan Mode on, verify OS key repeat while key stays held does not turn it back off.
    h.event(Event::Key { key: Key::F6, physical_key: Some(Key::F6), pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.step();
    assert_eq!(h.state().active_nav_mode(), Some(NavMode::Pan));
    h.event(Event::Key { key: Key::F6, physical_key: Some(Key::F6), pressed: true, repeat: true, modifiers: Modifiers::NONE });
    h.step();
    assert_eq!(h.state().active_nav_mode(), Some(NavMode::Pan));

    // A repeat must not swallow a fresh Zoom press in the same frame.
    let shifted = start + Vec2::new(60.0, -30.0);
    move_pointer(&mut h, shifted);
    h.event(Event::Key { key: Key::F6, physical_key: Some(Key::F6), pressed: true, repeat: true, modifiers: Modifiers::NONE });
    h.event(Event::Key { key: Key::F8, physical_key: Some(Key::F8), pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.step();
    assert_eq!(h.state().active_nav_mode(), Some(NavMode::Zoom));
    h.event(Event::Key { key: Key::F6, physical_key: Some(Key::F6), pressed: false, repeat: false, modifiers: Modifiers::NONE });
    h.event(Event::Key { key: Key::F8, physical_key: Some(Key::F8), pressed: false, repeat: false, modifiers: Modifiers::NONE });
    h.step();
    assert_eq!(h.state().active_nav_mode(), Some(NavMode::Zoom));

    // Pressing the same key again exits.
    press_key(&mut h, Key::F8);
    assert_eq!(h.state().active_nav_mode(), None);

    // Arm Draw wire, start Pan Mode, and confirm Escape exits Pan Mode before Draw wire.
    press_key(&mut h, Key::W);
    h.run();
    assert!(is_toggled(&h, "Draw wire (W)"));

    move_pointer(&mut h, start);
    press_key(&mut h, Key::F6);
    assert_eq!(h.state().active_nav_mode(), Some(NavMode::Pan));

    press_key(&mut h, Key::Escape);
    h.run();
    assert_eq!(h.state().active_nav_mode(), None);
    assert!(is_toggled(&h, "Draw wire (W)"), "Escape should end nav mode without cancelling Draw wire");

    // Second Escape cancels Draw wire as usual.
    press_key(&mut h, Key::Escape);
    h.run();
    assert!(!is_toggled(&h, "Draw wire (W)"));
    Ok(())
}

#[test]
fn nav_mode_starts_only_over_canvas_or_nav_bar_not_over_chrome_popups_dialogs_or_pointer_gone() -> TestResult {
    let mut h = new_harness(app_with_nav_keys()?);
    enter_new_schematic(&mut h);

    let canvas_center = h.get_by_label("Schematic canvas").rect().center();
    let ribbon_pos = h.get_by_label("Choose workspace").rect().center();
    let nav_bar_pos = nav_bar_zoom_in_pos(&h)?;

    // Over ribbon: starts nothing.
    move_pointer(&mut h, ribbon_pos);
    press_key(&mut h, Key::F6);
    assert_eq!(h.state().active_nav_mode(), None);

    // PointerGone: starts nothing.
    h.event(Event::PointerGone);
    h.step();
    press_key(&mut h, Key::F6);
    assert_eq!(h.state().active_nav_mode(), None);

    // Over bottom navigation bar: starts Pan Mode.
    move_pointer(&mut h, nav_bar_pos);
    press_key(&mut h, Key::F6);
    assert_eq!(h.state().active_nav_mode(), Some(NavMode::Pan));
    press_key(&mut h, Key::F6);
    assert_eq!(h.state().active_nav_mode(), None);

    // Popup open (workspace switcher): starts nothing even over canvas.
    click(&mut h, "Choose workspace");
    move_pointer(&mut h, canvas_center);
    press_key(&mut h, Key::F6);
    assert_eq!(h.state().active_nav_mode(), None);
    press_key(&mut h, Key::Escape);
    h.run();

    // Active mode clears when a dialog opens, and cannot start while dialog is open.
    move_pointer(&mut h, canvas_center);
    press_key(&mut h, Key::F6);
    assert_eq!(h.state().active_nav_mode(), Some(NavMode::Pan));
    click(&mut h, "Preferences");
    assert_eq!(h.state().active_nav_mode(), None);
    move_pointer(&mut h, canvas_center);
    press_key(&mut h, Key::F6);
    assert_eq!(h.state().active_nav_mode(), None);
    press_key(&mut h, Key::Escape);
    h.run();
    Ok(())
}

#[test]
fn nav_mode_does_not_start_while_a_text_field_has_keyboard_focus() -> TestResult {
    let mut h = new_harness(app_with_nav_keys()?);
    enter_new_schematic(&mut h);

    // Open the Parts Catalog and dock it: the compact catalog is not modal and opens no dialog,
    // so only its focused search field can keep a mode from starting.
    press_key(&mut h, Key::A);
    h.run();
    click_target(&mut h, "catalog:dock")?;
    require_target(&h, "catalog:collapse")?;
    assert!(find_target(&h, "catalog:dock").is_none(), "the catalog should be docked (compact), not the modal chooser");
    click_target(&mut h, "catalog:search")?;
    assert!(h.ctx.text_edit_focused(), "the catalog search field should own the keyboard");

    let rect = h.get_by_label("Schematic canvas").rect();
    let over_canvas = rect.center() + Vec2::new(rect.width() * 0.1, 0.0);
    move_pointer(&mut h, over_canvas);
    for key in [Key::F6, Key::F7, Key::F8] {
        press_key(&mut h, key);
        assert_eq!(h.state().active_nav_mode(), None, "{key:?} must not start a mode while a text field is focused");
    }
    assert!(h.ctx.text_edit_focused(), "the mode keys must leave the search field focused");

    // Same pointer position once the field lets go of the keyboard: the mode starts.
    let focused = h.ctx.memory(|memory| memory.focused()).ok_or("a widget should be focused")?;
    h.ctx.memory_mut(|memory| memory.surrender_focus(focused));
    h.run();
    assert!(!h.ctx.text_edit_focused());
    move_pointer(&mut h, over_canvas);
    press_key(&mut h, Key::F6);
    assert_eq!(h.state().active_nav_mode(), Some(NavMode::Pan));

    // Card coverage prevents a start, not motion once the canvas owns the gesture.
    let search = require_target(&h, "catalog:search")?.rect.center();
    move_pointer(&mut h, search);
    let (_, before) = h.state().active_camera_2d().expect("2D camera");
    move_pointer(&mut h, search + Vec2::new(8.0, 0.0));
    let (_, after) = h.state().active_camera_2d().expect("2D camera");
    assert!((after[0] - before[0] - 8.0).abs() < 1e-3);
    assert_eq!(cursor_icon(&h), CursorIcon::Move);
    press_key(&mut h, Key::F6);
    assert_eq!(h.state().active_nav_mode(), None);
    Ok(())
}

#[test]
fn nav_mode_continues_across_chrome_yields_to_clicks_and_stops_after_exit() -> TestResult {
    let mut h = new_harness(app_with_nav_keys()?);
    enter_new_schematic(&mut h);

    let canvas_center = h.get_by_label("Schematic canvas").rect().center();
    let ribbon_pos = h.get_by_label("Choose workspace").rect().center();
    let nav_bar_pos = nav_bar_zoom_in_pos(&h)?;

    // Start Pan Mode over canvas.
    move_pointer(&mut h, canvas_center);
    press_key(&mut h, Key::F6);
    assert_eq!(h.state().active_nav_mode(), Some(NavMode::Pan));

    // Seed last_pos over the ribbon, then pan across the ribbon.
    move_pointer(&mut h, ribbon_pos);
    assert_eq!(cursor_icon(&h), CursorIcon::Move);
    let (_, before_ribbon_pan) = h.state().active_camera_2d().expect("2D camera");
    let ribbon_next = ribbon_pos + Vec2::new(24.0, 6.0);
    move_pointer(&mut h, ribbon_next);
    let (_, after_ribbon_pan) = h.state().active_camera_2d().expect("2D camera");
    assert!((after_ribbon_pan[0] - before_ribbon_pan[0] - 24.0).abs() < 1e-3);
    assert!((after_ribbon_pan[1] - before_ribbon_pan[1] - 6.0).abs() < 1e-3);
    assert_eq!(cursor_icon(&h), CursorIcon::Move);

    // Continue across the bottom navigation bar.
    move_pointer(&mut h, nav_bar_pos);
    assert_eq!(cursor_icon(&h), CursorIcon::Move);

    // Normal pointer press/drag/release yields motion ownership and resets last_pos so release never jumps.
    let drag_start = canvas_center;
    move_pointer(&mut h, drag_start);
    let (_, before_drag) = h.state().active_camera_2d().expect("2D camera");
    h.event(Event::PointerButton { pos: drag_start, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.step();
    let drag_end = drag_start + Vec2::new(80.0, 50.0);
    move_pointer(&mut h, drag_end);
    h.event(Event::PointerButton { pos: drag_end, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.step();
    let (_, after_release) = h.state().active_camera_2d().expect("2D camera");
    assert!(
        (after_release[0] - before_drag[0]).abs() < 1e-3 && (after_release[1] - before_drag[1]).abs() < 1e-3,
        "button drag should yield Pan Mode without moving camera: {before_drag:?} -> {after_release:?}"
    );
    // First plain move after release only re-seeds last_pos (no jump across the 80x50 drag).
    let resume_seed = drag_end + Vec2::new(5.0, 0.0);
    move_pointer(&mut h, resume_seed);
    let (_, after_seed) = h.state().active_camera_2d().expect("2D camera");
    assert!(
        (after_seed[0] - after_release[0]).abs() < 1e-3 && (after_seed[1] - after_release[1]).abs() < 1e-3,
        "first move after button release must re-seed without jumping"
    );
    // Next plain move pans by only the new delta (12, -8).
    move_pointer(&mut h, resume_seed + Vec2::new(12.0, -8.0));
    let (_, after_resume) = h.state().active_camera_2d().expect("2D camera");
    assert!((after_resume[0] - after_seed[0] - 12.0).abs() < 1e-3);
    assert!((after_resume[1] - after_seed[1] + 8.0).abs() < 1e-3);

    // Switch to Zoom Mode over chrome, confirm ResizeVertical cursor, then exit via key over ribbon.
    move_pointer(&mut h, ribbon_pos);
    press_key(&mut h, Key::F8);
    assert_eq!(h.state().active_nav_mode(), Some(NavMode::Zoom));
    move_pointer(&mut h, ribbon_pos + Vec2::new(0.0, 2.0));
    assert_eq!(cursor_icon(&h), CursorIcon::ResizeVertical);

    press_key(&mut h, Key::F8);
    assert_eq!(h.state().active_nav_mode(), None);

    // Further plain motion moves nothing.
    let before_idle = h.state().active_camera_2d().expect("2D camera");
    move_pointer(&mut h, canvas_center);
    move_pointer(&mut h, canvas_center + Vec2::new(30.0, -40.0));
    let after_idle = h.state().active_camera_2d().expect("2D camera");
    assert_eq!(before_idle, after_idle);
    Ok(())
}

fn verify_2d_canvas_nav_modes(h: &mut Harness<'_, PcbApp>, canvas_label: &str) -> TestResult {
    let rev_before = h.state().session().revision();
    let snapshot_before = h.state().session().snapshot();
    let undo_before = h.state().session().next_undo_is_authored();
    let rect = h.get_by_label(canvas_label).rect();
    let start = rect.center() + Vec2::new(40.0, -25.0);

    // 1. Pan Mode: pans by pointer delta, keeps zoom, Move cursor.
    move_pointer(h, start);
    press_key(h, Key::F6);
    assert_eq!(h.state().active_nav_mode(), Some(NavMode::Pan));
    let (zoom0, off0) = h.state().active_camera_2d().ok_or("2D camera unavailable")?;
    move_pointer(h, start + Vec2::new(18.0, -14.0));
    let (zoom1, off1) = h.state().active_camera_2d().ok_or("2D camera unavailable")?;
    assert!((zoom1 - zoom0).abs() < 1e-6, "{canvas_label}: Pan Mode should not zoom");
    assert!((off1[0] - off0[0] - 18.0).abs() < 1e-2, "{canvas_label}: Pan dx mismatch");
    assert!((off1[1] - off0[1] + 14.0).abs() < 1e-2, "{canvas_label}: Pan dy mismatch");
    assert_eq!(cursor_icon(h), CursorIcon::Move, "{canvas_label}: Pan cursor");
    press_key(h, Key::F6);

    // 2. Zoom Mode (reverse_zoom = false, ZoomAround::Pointer):
    //    sideways ignored, up zooms in, down zooms out, ResizeVertical cursor.
    h.state_mut().preferences_mut().navigation.reverse_zoom = false;
    h.state_mut().preferences_mut().navigation.zoom_speed_percent = 100;
    h.state_mut().preferences_mut().navigation.zoom_around = ZoomAround::Pointer;

    move_pointer(h, start);
    press_key(h, Key::F8);
    assert_eq!(h.state().active_nav_mode(), Some(NavMode::Zoom));
    let (z_before, off_before) = h.state().active_camera_2d().ok_or("2D camera unavailable")?;

    // Sideways motion only: camera unchanged.
    move_pointer(h, start + Vec2::new(25.0, 0.0));
    let (z_sideways, off_sideways) = h.state().active_camera_2d().ok_or("2D camera unavailable")?;
    assert!((z_sideways - z_before).abs() < 1e-6, "{canvas_label}: sideways motion must not zoom");
    assert_eq!(off_sideways, off_before, "{canvas_label}: sideways motion must not shift offset");
    assert_eq!(cursor_icon(h), CursorIcon::ResizeVertical, "{canvas_label}: Zoom cursor");

    // Upward motion (dy = -20): zooms IN by exp(0.20) around starting pointer.
    move_pointer(h, start + Vec2::new(25.0, -20.0));
    let (z_up, off_pointer_zoom) = h.state().active_camera_2d().ok_or("2D camera unavailable")?;
    let expected_factor = 0.20_f32.exp();
    assert!(
        (z_up / z_before - expected_factor).abs() < 1e-3,
        "{canvas_label}: Zoom up factor mismatch: got {} expected {}",
        z_up / z_before,
        expected_factor
    );
    // Downward motion back to start y: returns zoom to z_before.
    move_pointer(h, start + Vec2::new(25.0, 0.0));
    let (z_back, _) = h.state().active_camera_2d().ok_or("2D camera unavailable")?;
    assert!((z_back - z_before).abs() < 1e-3, "{canvas_label}: Zoom down should reverse Zoom up");
    press_key(h, Key::F8);

    // 3. Zoom Mode with ZoomAround::Center anchors at canvas center (different offset than off-center Pointer).
    h.state_mut().preferences_mut().navigation.zoom_around = ZoomAround::Center;
    move_pointer(h, start);
    press_key(h, Key::F8);
    let (z_center_before, off_center_before) = h.state().active_camera_2d().ok_or("2D camera unavailable")?;
    move_pointer(h, start + Vec2::new(0.0, -20.0));
    let (z_center, off_center_zoom) = h.state().active_camera_2d().ok_or("2D camera unavailable")?;
    assert!((z_center / z_before - expected_factor).abs() < 1e-3);
    // The offset is measured from the canvas center, so keeping that center fixed on screen
    // scales the offset by exactly the zoom factor; any other anchor adds a constant shift.
    for (after, before) in off_center_zoom.into_iter().zip(off_center_before) {
        let expected = before * z_center / z_center_before;
        assert!((after - expected).abs() < 1e-2, "{canvas_label}: Center zoom must keep the canvas center fixed: got {after} expected {expected}");
    }
    assert!(
        (off_center_zoom[0] - off_pointer_zoom[0]).abs() > 1.0 || (off_center_zoom[1] - off_pointer_zoom[1]).abs() > 1.0,
        "{canvas_label}: Center anchor ({off_center_zoom:?}) should differ from off-center Pointer anchor ({off_pointer_zoom:?})"
    );
    press_key(h, Key::F8);

    // 4. Zoom Mode with reverse_zoom = true and zoom_speed_percent = 200: upward zooms OUT twice as fast.
    h.state_mut().preferences_mut().navigation.reverse_zoom = true;
    h.state_mut().preferences_mut().navigation.zoom_speed_percent = 200;
    move_pointer(h, start);
    press_key(h, Key::F8);
    let (z_rev_before, _) = h.state().active_camera_2d().ok_or("2D camera unavailable")?;
    move_pointer(h, start + Vec2::new(0.0, -10.0));
    let (z_rev_after, _) = h.state().active_camera_2d().ok_or("2D camera unavailable")?;
    let expected_rev = (-0.20_f32).exp();
    assert!(
        (z_rev_after / z_rev_before - expected_rev).abs() < 1e-3,
        "{canvas_label}: reversed 200% zoom mismatch: got {} expected {}",
        z_rev_after / z_rev_before,
        expected_rev
    );
    press_key(h, Key::F8);

    // 5. Orbit Mode on 2D canvases is a no-op: no camera move and no Grab cursor.
    move_pointer(h, start);
    press_key(h, Key::F7);
    assert_eq!(h.state().active_nav_mode(), Some(NavMode::Orbit));
    let before_orbit = h.state().active_camera_2d().ok_or("2D camera unavailable")?;
    move_pointer(h, start + Vec2::new(30.0, 20.0));
    let after_orbit = h.state().active_camera_2d().ok_or("2D camera unavailable")?;
    assert_eq!(before_orbit, after_orbit, "{canvas_label}: Orbit Mode must be a no-op on 2D");
    assert_ne!(cursor_icon(h), CursorIcon::Grab, "{canvas_label}: Orbit Mode must not set Grab cursor on 2D");
    press_key(h, Key::F7);

    // Zero project or undo mutation.
    assert_eq!(h.state().session().revision(), rev_before, "{canvas_label}: navigation must not mutate project");
    assert_eq!(h.state().session().next_undo_is_authored(), undo_before, "{canvas_label}: navigation must not push undo");
    if let (Some(before), Some(after)) = (snapshot_before, h.state().session().snapshot()) {
        assert!(std::sync::Arc::ptr_eq(&before, &after), "{canvas_label}: navigation must not clone or mutate project");
    }
    Ok(())
}

#[test]
fn nav_mode_two_d_canvases_schematic_board_and_library_editor() -> TestResult {
    // Schematic
    let mut h = new_harness(app_with_nav_keys()?);
    enter_new_schematic(&mut h);
    verify_2d_canvas_nav_modes(&mut h, "Schematic canvas")?;

    // PCB Layout
    let mut h = new_harness(app_with_nav_keys()?);
    enter_new_board(&mut h);
    verify_2d_canvas_nav_modes(&mut h, "PCB canvas")?;

    // Symbol Library Editor
    let mut h = new_harness(app_with_nav_keys()?);
    enter_new_schematic(&mut h);
    switch_workspace(&mut h, "Symbol Editor");
    h.get_by_label("Library canvas");
    verify_2d_canvas_nav_modes(&mut h, "Library canvas")?;
    Ok(())
}

#[test]
fn nav_mode_three_d_render_pan_orbit_and_zoom() -> TestResult {
    let mut h = new_harness(app_with_nav_keys()?);
    click(&mut h, "Home");
    h.get_by_label("Open example Dual LED flasher").click();
    for _ in 0..500 {
        h.step();
        if h.state().session().project().is_some_and(|project| project.name == "Dual LED · transistor flasher") {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    h.run();
    click(&mut h, "Choose workspace");
    h.get_by_label("3D render").click();

    for _ in 0..500 {
        h.step();
        if h.state().active_render_camera().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let initial = h.state().active_render_camera().ok_or("3D Render preview geometry should load")?;

    // Center of 1400x900 window sits on the open 3D canvas away from ribbon, cards, and nav bar.
    let center = Pos2::new(700.0, 480.0);
    move_pointer(&mut h, center);

    // 1. Pan Mode: moves camera target, preserves yaw/pitch/distance, Move cursor.
    press_key(&mut h, Key::F6);
    assert_eq!(h.state().active_nav_mode(), Some(NavMode::Pan));
    move_pointer(&mut h, center + Vec2::new(40.0, -25.0));
    let after_pan = h.state().active_render_camera().expect("3D camera");
    let target_moved = (0..3).any(|i| (after_pan.0[i] - initial.0[i]).abs() > 1e-4);
    assert!(target_moved, "3D Pan Mode should move target: {initial:?} -> {after_pan:?}");
    assert!((after_pan.1 - initial.1).abs() < 1e-6 && (after_pan.2 - initial.2).abs() < 1e-6);
    assert!((after_pan.3 - initial.3).abs() < 1e-6);
    assert_eq!(cursor_icon(&h), CursorIcon::Move);

    // 2. Orbit Mode: changes yaw and pitch, preserves target and distance, Grab cursor.
    press_key(&mut h, Key::F7);
    assert_eq!(h.state().active_nav_mode(), Some(NavMode::Orbit));
    move_pointer(&mut h, center + Vec2::new(70.0, -5.0));
    let after_orbit = h.state().active_render_camera().expect("3D camera");
    assert!((after_orbit.1 - after_pan.1).abs() > 1e-4 || (after_orbit.2 - after_pan.2).abs() > 1e-4);
    assert_eq!(after_orbit.0, after_pan.0);
    assert!((after_orbit.3 - after_pan.3).abs() < 1e-6);
    assert_eq!(cursor_icon(&h), CursorIcon::Grab);

    // A vertical sweep past the poles and back should not lose pitch at a clamp.
    for y in [20.0, 880.0, 475.0] {
        move_pointer(&mut h, Pos2::new(770.0, y));
    }
    let returned = h.state().active_render_camera().expect("3D camera");
    assert!((returned.2 - after_orbit.2).abs() < 1e-6);

    // 3. Zoom Mode (reverse_zoom = false): moving up (dy < 0) zooms in (smaller distance), ResizeVertical cursor.
    h.state_mut().preferences_mut().navigation.zoom_around = ZoomAround::Pointer;
    h.state_mut().preferences_mut().navigation.reverse_zoom = false;
    h.state_mut().preferences_mut().navigation.zoom_speed_percent = 100;
    press_key(&mut h, Key::F8);
    assert_eq!(h.state().active_nav_mode(), Some(NavMode::Zoom));
    move_pointer(&mut h, center + Vec2::new(70.0, -35.0));
    let after_zoom_in = h.state().active_render_camera().expect("3D camera");
    assert_ne!(after_zoom_in.0, after_orbit.0, "off-center pointer zoom shifts the target");
    assert!(after_zoom_in.3 < after_orbit.3, "3D Zoom Mode up should decrease camera distance: {} -> {}", after_orbit.3, after_zoom_in.3);
    assert_eq!(cursor_icon(&h), CursorIcon::ResizeVertical);

    // 4. Zoom Mode (reverse_zoom = true): moving up zooms out (larger distance).
    h.state_mut().preferences_mut().navigation.reverse_zoom = true;
    move_pointer(&mut h, center + Vec2::new(70.0, -65.0));
    let after_zoom_rev = h.state().active_render_camera().expect("3D camera");
    assert!(
        after_zoom_rev.3 > after_zoom_in.3,
        "3D Zoom Mode with reverse_zoom=true moving up should increase distance: {} -> {}",
        after_zoom_in.3,
        after_zoom_rev.3
    );

    for (actual, original) in after_zoom_rev.0.into_iter().zip(after_orbit.0) {
        assert!((actual - original).abs() < 1e-6, "reverse zoom should reuse the captured anchor");
    }
    h.state_mut().preferences_mut().navigation.zoom_around = ZoomAround::Center;
    move_pointer(&mut h, center + Vec2::new(70.0, -35.0));
    let centered = h.state().active_render_camera().expect("3D camera");
    assert_eq!(centered.0, after_zoom_rev.0);
    assert!(centered.3 < after_zoom_rev.3);

    press_key(&mut h, Key::F8);
    assert_eq!(h.state().active_nav_mode(), None);
    Ok(())
}

#[test]
fn nav_mode_survives_shift_enter_and_closing_command_search() -> TestResult {
    for board in [false, true] {
        let mut h = new_harness(app_with_nav_keys()?);
        if board {
            enter_new_board(&mut h);
        } else {
            enter_new_schematic(&mut h);
        }
        h.key_press_modifiers(Modifiers::COMMAND, Key::K);
        h.run();
        h.event(Event::Text("Pan Mode".to_owned()));
        h.run();
        h.key_press_modifiers(Modifiers::SHIFT, Key::Enter);
        h.run();
        assert!(h.ctx.text_edit_focused(), "Command Search should stay open");
        assert_eq!(h.state().active_nav_mode(), Some(NavMode::Pan));
        h.key_press(Key::Escape);
        h.run();
        assert!(!h.ctx.text_edit_focused());
        assert_eq!(h.state().active_nav_mode(), Some(NavMode::Pan));
    }
    Ok(())
}

#[test]
fn nav_mode_window_commands_and_ctrl_k_command_search() -> TestResult {
    let mut h = new_harness(app_with_nav_keys()?);
    enter_new_schematic(&mut h);

    let ctx = h.ctx.clone();
    let view = h.state().active_view_id();

    // Omitted `on` toggles on and off.
    h.state_mut().run_window_command(&ctx, "view.pan_mode", &json!({"view": view}))?;
    assert_eq!(h.state().active_nav_mode(), Some(NavMode::Pan));
    h.state_mut().run_window_command(&ctx, "view.pan_mode", &json!({"view": view}))?;
    assert_eq!(h.state().active_nav_mode(), None);

    // `on: true` sets; `on: false` clears only when that mode is active.
    h.state_mut().run_window_command(&ctx, "view.zoom_mode", &json!({"view": view, "on": true}))?;
    assert_eq!(h.state().active_nav_mode(), Some(NavMode::Zoom));
    h.state_mut().run_window_command(&ctx, "view.pan_mode", &json!({"view": view, "on": false}))?;
    assert_eq!(h.state().active_nav_mode(), Some(NavMode::Zoom));
    h.state_mut().run_window_command(&ctx, "view.zoom_mode", &json!({"view": view, "on": false}))?;
    assert_eq!(h.state().active_nav_mode(), None);
    h.state_mut().run_window_command(&ctx, "view.orbit_mode", &json!({"view": view, "on": true}))?;
    assert_eq!(h.state().active_nav_mode(), Some(NavMode::Orbit));

    // Ctrl+K clears active nav mode while opening Command Search, then running Pan Mode activates it.
    h.key_press_modifiers(Modifiers::COMMAND, Key::K);
    h.run();
    assert_eq!(h.state().active_nav_mode(), None);
    h.event(Event::Text("Pan Mode".to_owned()));
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state().active_nav_mode(), Some(NavMode::Pan));
    press_key(&mut h, Key::Escape);
    assert_eq!(h.state().active_nav_mode(), None);
    Ok(())
}

/// Verify that Pan, Orbit and Zoom Mode are refused on the Parts Library browser (both via the
/// window dispatcher and via Command Search, with Escape closing the search cleanly), while
/// activating them from Command Search and exiting with Escape continues to work on every
/// editable canvas (Schematic, PCB Layout, Symbol Editor, and Footprint Editor).
#[test]
fn nav_mode_refuses_parts_library_browser_and_allows_editable_canvases() -> TestResult {
    // Parts Library browser refuses every mode via window command and Command Search.
    let mut h = new_harness(app_with_nav_keys()?);
    enter_new_schematic(&mut h);
    switch_workspace(&mut h, "Parts Library");
    let ctx = h.ctx.clone();
    let view = h.state().active_view_id();

    for id in [keymap::VIEW_PAN_MODE, keymap::VIEW_ORBIT_MODE, keymap::VIEW_ZOOM_MODE] {
        let toggle = h.state_mut().run_window_command(&ctx, id, &json!({"view": view}));
        assert!(toggle.is_err(), "{id} toggle should be refused on Parts Library browser");
        let set = h.state_mut().run_window_command(&ctx, id, &json!({"view": view, "on": true}));
        assert!(set.is_err(), "{id} on=true should be refused on Parts Library browser");
        assert_eq!(h.state().active_nav_mode(), None);
    }

    for title in ["Pan Mode", "Orbit Mode", "Zoom Mode"] {
        h.key_press_modifiers(Modifiers::COMMAND, Key::K);
        h.run();
        h.event(Event::Text(title.to_owned()));
        h.run();
        h.key_press(Key::Enter);
        h.run();
        assert!(h.ctx.text_edit_focused(), "{title} refusal should keep Command Search open on Parts Library");
        assert_eq!(h.state().active_nav_mode(), None);
        h.key_press(Key::Escape);
        h.run();
        assert!(!h.ctx.text_edit_focused(), "Escape should close Command Search on Parts Library");
        assert_eq!(h.state().active_nav_mode(), None);
    }

    // Editable canvases accept Pan Mode and Zoom Mode from Command Search and exit on Escape.
    for canvas in ["Schematic", "PCB Layout", "Symbol Editor", "Footprint Editor"] {
        let mut h = new_harness(app_with_nav_keys()?);
        match canvas {
            "Schematic" => enter_new_schematic(&mut h),
            "PCB Layout" => enter_new_board(&mut h),
            editor => {
                enter_new_schematic(&mut h);
                switch_workspace(&mut h, editor);
                h.get_by_label("Library canvas");
            }
        }
        for (title, expected) in [("Pan Mode", NavMode::Pan), ("Zoom Mode", NavMode::Zoom)] {
            h.key_press_modifiers(Modifiers::COMMAND, Key::K);
            h.run();
            h.event(Event::Text(title.to_owned()));
            h.run();
            h.key_press(Key::Enter);
            h.run();
            assert!(!h.ctx.text_edit_focused(), "{canvas}: Command Search should close after running {title}");
            assert_eq!(h.state().active_nav_mode(), Some(expected), "{canvas}: {title} should activate from Command Search");
            press_key(&mut h, Key::Escape);
            assert_eq!(h.state().active_nav_mode(), None, "{canvas}: Escape should exit {title}");
        }
    }
    Ok(())
}
