//! Headless integration tests verifying centralized keymap dispatch, dynamic UI hints,
//! read-only Preferences → Shortcuts rendering, workspace isolation, and sparse storage
//! persistence.

use std::collections::HashMap;

use eframe::App as _;
use egui::{Key, Modifiers, accesskit::Toggled};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use pcbcraft_app::{PcbApp, keymap};

#[derive(Default)]
struct MemoryStorage(HashMap<String, String>);

impl eframe::Storage for MemoryStorage {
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

fn click(h: &mut Harness<'_, PcbApp>, label: &str) {
    h.get_by_label(label).click();
    h.run();
}

fn new_harness(app: PcbApp) -> Harness<'static, PcbApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h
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

fn is_toggled(h: &Harness<'_, PcbApp>, label: &str) -> bool {
    h.get_by_label(label).accesskit_node().toggled() == Some(Toggled::True)
}

#[test]
fn remapped_app_shortcuts_fire_on_new_key_stop_on_old_and_show_in_preferences() -> Result<(), Box<dyn std::error::Error>> {
    let mut app = PcbApp::default();
    app.keymap_mut().bind(keymap::VIEW_SWITCH_UNITS, "Ctrl+Shift+U", false)?;
    app.keymap_mut().bind(keymap::FILE_PREFERENCES, "Ctrl+Shift+P", false)?;
    let mut h = new_harness(app);
    enter_new_schematic(&mut h);

    let initial_units = h.state().preferences().units;
    // Old Ctrl+U no longer toggles units.
    h.key_press_modifiers(Modifiers::COMMAND, Key::U);
    h.run();
    assert_eq!(h.state().preferences().units, initial_units);

    // New Ctrl+Shift+U toggles units.
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::U);
    h.run();
    assert_ne!(h.state().preferences().units, initial_units);

    // Old Ctrl+, no longer opens Preferences.
    h.key_press_modifiers(Modifiers::COMMAND, Key::Comma);
    h.run();
    assert!(h.query_by_label("Shortcuts").is_none());

    // New Ctrl+Shift+P opens Preferences and the Shortcuts page shows the remapped bindings.
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::P);
    h.run();
    click(&mut h, "Shortcuts");
    let expected_prefs = pcbcraft_chrome::chord_label("Ctrl+Shift+P");
    let expected_units = pcbcraft_chrome::chord_label("Ctrl+Shift+U");
    h.get_by_label(&expected_prefs);
    h.get_by_label(&expected_units);
    Ok(())
}

#[test]
fn remapped_schematic_shortcut_updates_ribbon_and_dispatch() -> Result<(), Box<dyn std::error::Error>> {
    let mut app = PcbApp::default();
    app.keymap_mut().bind(keymap::SCHEMATIC_DRAW_WIRE, "J", false)?;
    let mut h = new_harness(app);
    enter_new_schematic(&mut h);

    // Ribbon hint updates dynamically to the remapped key.
    assert!(h.query_by_label("Draw wire (W)").is_none());
    assert!(!is_toggled(&h, "Draw wire (J)"));

    // Old default W no longer arms Draw wire.
    h.key_press(Key::W);
    h.run();
    assert!(!is_toggled(&h, "Draw wire (J)"));

    // New binding J arms Draw wire.
    h.key_press(Key::J);
    h.run();
    assert!(is_toggled(&h, "Draw wire (J)"));
    Ok(())
}

#[test]
fn remapped_board_shortcuts_fire_on_new_key_and_stop_on_old() -> Result<(), Box<dyn std::error::Error>> {
    let mut app = PcbApp::default();
    app.keymap_mut().bind(keymap::BOARD_ROUTE, "J", false)?;
    app.keymap_mut().bind(keymap::BOARD_NEXT_LAYER, "F7", false)?;
    let mut h = new_harness(app);
    enter_new_board(&mut h);

    assert!(!is_toggled(&h, "Route tracks on the active copper layer"));
    // Old default X no longer starts routing.
    h.key_press(Key::X);
    h.run();
    assert!(!is_toggled(&h, "Route tracks on the active copper layer"));

    // New binding J starts routing.
    h.key_press(Key::J);
    h.run();
    assert!(is_toggled(&h, "Route tracks on the active copper layer"));

    // Escape exits routing; then verify remapped layer navigation.
    h.key_press(Key::Escape);
    h.run();
    assert!(!is_toggled(&h, "Route tracks on the active copper layer"));

    let top_active = |h: &Harness<'_, PcbApp>| h.get_by_label("Activate layer Top").accesskit_node().toggled() == Some(Toggled::True);
    assert!(top_active(&h), "board should start on Top layer");

    // Old default Plus / Shift+Equals no longer switches layers.
    h.key_press(Key::Plus);
    h.run();
    assert!(top_active(&h));
    h.key_press_modifiers(Modifiers::SHIFT, Key::Equals);
    h.run();
    assert!(top_active(&h));

    // New binding F7 switches to the next layer.
    h.key_press(Key::F7);
    h.run();
    assert!(!top_active(&h));
    Ok(())
}

#[test]
fn remapped_library_editor_shortcut_and_workspace_isolation() -> Result<(), Box<dyn std::error::Error>> {
    let mut app = PcbApp::default();
    app.keymap_mut().bind(keymap::LIBRARY_PLACE_LINE, "J", false)?;
    let mut h = new_harness(app);
    enter_new_schematic(&mut h);

    // Switch to Symbol Editor.
    click(&mut h, "Choose workspace");
    h.get_by_label("Symbol Editor").scroll_to_me();
    h.run();
    click(&mut h, "Symbol Editor");
    let canvas = h.get_by_label("Library canvas").rect();
    h.hover_at(canvas.center());
    h.run();

    assert!(!is_toggled(&h, "Line"));
    // Old default L no longer activates Line tool.
    h.key_press(Key::L);
    h.run();
    assert!(!is_toggled(&h, "Line"));

    // New binding J activates Line tool.
    h.key_press(Key::J);
    h.run();
    assert!(is_toggled(&h, "Line"));

    // Library isolation (#418): Ctrl+U stays unbound in Symbol Editor.
    let units_before = h.state().preferences().units;
    h.key_press_modifiers(Modifiers::COMMAND, Key::U);
    h.run();
    assert_eq!(h.state().preferences().units, units_before);
    Ok(())
}

#[test]
fn shortcuts_persist_in_separate_storage_key_without_touching_preferences() -> Result<(), Box<dyn std::error::Error>> {
    let mut app = PcbApp::default();
    app.keymap_mut().bind(keymap::SCHEMATIC_DRAW_WIRE, "J", false)?;
    app.keymap_mut().clear(keymap::BOARD_FLIP)?;

    let mut storage = MemoryStorage::default();
    app.save(&mut storage);

    let saved = storage.0.get(keymap::STORAGE_KEY).cloned().unwrap_or_default();
    assert!(!saved.is_empty());
    let restored = keymap::Keymap::parse(&saved);
    assert_eq!(restored, *app.keymap());
    assert_eq!(restored.effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("J"));
    assert_eq!(restored.effective(keymap::BOARD_FLIP), None);

    // `pcbcraft.preferences` stays valid and backward-compatible.
    let prefs_text = storage.0.get("pcbcraft.preferences").cloned().unwrap_or_default();
    assert_eq!(pcbcraft_app::Preferences::parse(&prefs_text), *app.preferences());
    Ok(())
}

#[test]
fn board_context_menu_displays_remapped_shortcuts() -> Result<(), Box<dyn std::error::Error>> {
    let mut app = PcbApp::default();
    app.keymap_mut().bind(keymap::EDIT_PASTE_OPTIONS, "Ctrl+Alt+V", false)?;
    app.keymap_mut().bind(keymap::EDIT_DUPLICATE, "Ctrl+Shift+D", false)?;
    app.keymap_mut().bind(keymap::EDIT_SELECT_ALL, "Ctrl+Shift+A", true)?;
    let mut h = new_harness(app);
    enter_new_board(&mut h);

    let center = h.get_by_label("PCB canvas").rect().center();
    h.hover_at(center);
    h.run();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: center, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        h.run();
    }

    let has_text =
        |needle: &str| h.output().shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.job.text == needle));
    assert!(has_text(&pcbcraft_chrome::chord_label("Ctrl+C")));
    assert!(has_text(&pcbcraft_chrome::chord_label("Ctrl+X")));
    assert!(has_text(&pcbcraft_chrome::chord_label("Ctrl+V")));
    assert!(has_text(&pcbcraft_chrome::chord_label("Ctrl+Alt+V")));
    assert!(has_text(&pcbcraft_chrome::chord_label("Ctrl+Shift+D")));
    assert!(has_text(&pcbcraft_chrome::chord_label("Ctrl+Shift+A")));
    assert!(!has_text(&pcbcraft_chrome::chord_label("Ctrl+D")));
    assert!(!has_text(&pcbcraft_chrome::chord_label("Ctrl+A")));
    Ok(())
}

#[test]
fn modifier_tolerant_schematic_shortcuts_and_exact_binding_precedence() -> Result<(), Box<dyn std::error::Error>> {
    let mut h = new_harness(PcbApp::default());
    enter_new_schematic(&mut h);

    // Extra Shift on W still arms Draw wire when nothing clashing owns Shift+W.
    assert!(!is_toggled(&h, "Draw wire (W)"));
    h.key_press_modifiers(Modifiers::SHIFT, Key::W);
    h.run();
    assert!(is_toggled(&h, "Draw wire (W)"));
    h.key_press(Key::Escape);
    h.run();
    assert!(!is_toggled(&h, "Draw wire (W)"));

    // Binding another schematic action onto Shift+W prevents Draw wire from stealing Shift+W.
    assert!(h.query_by_label("Place").is_none());
    h.state_mut().keymap_mut().bind(keymap::SCHEMATIC_ADD_TEXT, "Shift+W", false)?;
    h.run();
    h.key_press_modifiers(Modifiers::SHIFT, Key::W);
    h.run();
    assert!(!is_toggled(&h, "Draw wire (W)"));
    h.get_by_label("Place");
    Ok(())
}

#[test]
fn preferences_shortcuts_page_retains_non_keymap_rows() {
    let mut h = new_harness(PcbApp::default());
    enter_new_schematic(&mut h);

    h.key_press_modifiers(Modifiers::COMMAND, Key::Comma);
    h.run();
    click(&mut h, "Shortcuts");

    for label in [
        "Back from Home",
        "Cancel the current tool",
        "Zoom in",
        "Zoom out",
        "Delete selected items",
        "Cancel placement",
        "Bypass the routing grid",
        "Cycle overlapping items under the pointer",
        "Nudge selection one grid step",
        "Nudge selection ten grid steps",
        "Nudge selection one tenth of a grid step",
        "Flip track posture",
        "Place next section",
        "Place via and switch layer while routing",
        "Via to front or back copper while routing",
        "Finish track",
        "Remove last track vertex",
    ] {
        h.get_by_label(label);
    }
}
