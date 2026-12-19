//! Headless GUI tests for the interactive Preferences → Shortcuts editor: filtering,
//! click-to-record with settle timing, alternate chords, Remove/Reset, conflict resolution,
//! reserved-key refusals, Escape/Cancel/Apply/Restore defaults lifecycle, global search, and
//! live MCP automation targets.

use std::{collections::HashMap, sync::Arc, time::Duration};

use eframe::App as _;
use egui::{Key, Modifiers, ViewportId, accesskit::Toggled};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use pcbcraft_app::{PcbApp, keymap};
use pcbcraft_chrome::automation;

type TestResult = Result<(), Box<dyn std::error::Error>>;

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

fn click(h: &mut Harness<'_, PcbApp>, label: &str) {
    h.get_by_label(label).click();
    h.run();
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
        h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.step();
    }
    h.run();
    Ok(())
}

/// Replace the local query (empty clears it), then run twice to refresh the table and handles.
fn set_filter(h: &mut Harness<'_, PcbApp>, text: &str) -> TestResult {
    click_target(h, "keymap:filter")?;
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.key_press(Key::Backspace);
    if !text.is_empty() {
        h.event(egui::Event::Text(text.to_owned()));
    }
    h.run();
    h.run();
    Ok(())
}

/// Press and release the chord on separate frames, then advance twelve 100 ms frames.
fn record_and_settle(h: &mut Harness<'_, PcbApp>, modifiers: Modifiers, key: Key) {
    if !modifiers.is_none() {
        h.event(egui::Event::ModifiersChanged(modifiers));
    }
    h.event(egui::Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers });
    h.step();

    h.event(egui::Event::Key { key, physical_key: Some(key), pressed: false, repeat: false, modifiers: Modifiers::NONE });
    if !modifiers.is_none() {
        h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    }
    h.step();

    // Advance past RECORD_SETTLE_SECONDS (1.0 s) using the harness's 0.1 s step dt.
    for _ in 0..12 {
        h.step();
    }
    h.run();
}

fn open_shortcuts_on_schematic(h: &mut Harness<'_, PcbApp>) {
    click(h, "Home");
    click(h, "New Schematic");
    h.get_by_label("Schematic canvas");
    click(h, "Preferences");
    click(h, "Shortcuts");
}

fn is_toggled(h: &Harness<'_, PcbApp>, label: &str) -> bool {
    h.get_by_label(label).accesskit_node().toggled() == Some(Toggled::True)
}

#[test]
fn custom_shortcuts_filter_record_settle_ok_persists_and_dispatches_new_key() -> TestResult {
    let mut h = new_harness(PcbApp::default());
    open_shortcuts_on_schematic(&mut h);

    // Filter by label, canonical key, and platform modifier label.
    set_filter(&mut h, "Draw wire")?;
    assert!(find_target(&h, "keymap:capture:schematic.draw_wire").is_some());
    assert!(find_target(&h, "keymap:capture:file.save").is_none());

    set_filter(&mut h, "Ctrl+S")?;
    assert!(find_target(&h, "keymap:capture:file.save").is_some());

    set_filter(&mut h, "⌘")?;
    assert!(find_target(&h, "keymap:capture:file.save").is_some());

    set_filter(&mut h, "schematic.draw_wire")?;
    click_target(&mut h, "keymap:capture:schematic.draw_wire")?;
    h.get_by_label("Press a key...");
    h.get_by_label("Press a key combination…");

    // Record J and settle past RECORD_SETTLE_SECONDS.
    record_and_settle(&mut h, Modifiers::NONE, Key::J);
    assert_eq!(h.state().keymap().effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("J"));
    assert!(!h.get_by_label("Apply").accesskit_node().is_disabled());

    // Unapplied edits are held out of persistence while Preferences stays open.
    let mut unapplied_storage = MemoryStorage::default();
    h.state_mut().save(&mut unapplied_storage);
    assert_eq!(unapplied_storage.0.get(keymap::STORAGE_KEY).map(String::as_str), Some("{}"));

    // OK commits and closes Preferences; save persists sparse JSON.
    click(&mut h, "OK");
    let mut storage = MemoryStorage::default();
    h.state_mut().save(&mut storage);
    let saved = storage.0.get(keymap::STORAGE_KEY).cloned().unwrap_or_default();
    assert_eq!(keymap::Keymap::parse(&saved).effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("J"));

    // Live dispatch fires on new key J and stops firing on old default W.
    assert!(!is_toggled(&h, "Draw wire (J)"));
    h.key_press(Key::W);
    h.run();
    assert!(!is_toggled(&h, "Draw wire (J)"));
    h.key_press(Key::J);
    h.run();
    assert!(is_toggled(&h, "Draw wire (J)"));
    Ok(())
}

/// A filter click on the first eligible commit frame must beat the pending recording.
#[test]
fn custom_shortcuts_filter_click_on_settle_frame_cancels() -> TestResult {
    let mut h = new_harness(PcbApp::default());
    open_shortcuts_on_schematic(&mut h);
    set_filter(&mut h, "Draw wire")?;
    click_target(&mut h, "keymap:capture:schematic.draw_wire")?;
    h.key_press(Key::J);
    h.step();
    let pos = require_target(&h, "keymap:filter")?.rect.center();
    h.hover_at(pos);
    h.run_steps(9);
    h.get_by_label("Saving shortcut…");
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    }
    h.step();
    h.run_steps(3);
    assert_eq!(h.state().keymap().effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("W"));
    assert!(h.query_by_label("Saving shortcut…").is_none());
    Ok(())
}

/// A fixed gesture alone is a match; only an empty pair of lists should show the empty state.
#[test]
fn custom_shortcuts_filter_includes_fixed_keys() -> TestResult {
    let mut h = new_harness(PcbApp::default());
    open_shortcuts_on_schematic(&mut h);
    set_filter(&mut h, "mouse wheel")?;
    h.get_by_label("Zoom");
    assert!(h.query_by_label("No matching shortcuts").is_none());
    set_filter(&mut h, "no such gesture xyz")?;
    h.get_by_label("No matching shortcuts");
    Ok(())
}

/// Removing an alternate preserves ordered survivors, even at capacity; reset restores defaults.
#[test]
fn custom_shortcuts_alternate_chords_up_to_max_remove_reset_and_changed_hint() -> TestResult {
    let mut h = new_harness(PcbApp::default());
    open_shortcuts_on_schematic(&mut h);
    set_filter(&mut h, "schematic.draw_wire")?;

    // Hovering the binding cell reveals the `+` alternate-chord button; add two alternates so
    // Draw wire has three bindings: [W, F6, J].
    for key in [Key::F6, Key::J] {
        let cap_rect = require_target(&h, "keymap:capture:schematic.draw_wire")?.rect;
        h.hover_at(cap_rect.center());
        h.run();
        click_target(&mut h, "keymap:add:schematic.draw_wire")?;
        record_and_settle(&mut h, Modifiers::NONE, key);
    }

    assert_eq!(h.state().keymap().keys(keymap::SCHEMATIC_DRAW_WIRE), vec!["W", "F6", "J"]);
    h.get_by_label("Changed by you");
    assert!(find_target(&h, "keymap:capture:schematic.draw_wire:1").is_some());
    assert!(find_target(&h, "keymap:capture:schematic.draw_wire:2").is_some());
    assert!(find_target(&h, "keymap:remove:schematic.draw_wire").is_some());
    assert!(find_target(&h, "keymap:remove:schematic.draw_wire:1").is_some());
    assert!(find_target(&h, "keymap:remove:schematic.draw_wire:2").is_some());
    assert!(find_target(&h, "keymap:clear:schematic.draw_wire").is_some());
    assert!(find_target(&h, "keymap:reset:schematic.draw_wire").is_some());

    // Removing the middle alternate (slot 1: F6) preserves the two survivors [W, J] in order.
    click_target(&mut h, "keymap:remove:schematic.draw_wire:1")?;
    assert_eq!(h.state().keymap().keys(keymap::SCHEMATIC_DRAW_WIRE), vec!["W", "J"]);
    assert!(find_target(&h, "keymap:capture:schematic.draw_wire:2").is_none());
    assert!(find_target(&h, "keymap:remove:schematic.draw_wire:2").is_none());
    assert!(find_target(&h, "keymap:remove:schematic.draw_wire:1").is_some());
    assert!(find_target(&h, "keymap:clear:schematic.draw_wire").is_some());

    // Confirm with OK: persisted JSON keeps [W, J] in order; both survivors dispatch and F6 stops.
    click(&mut h, "OK");
    let mut storage = MemoryStorage::default();
    h.state_mut().save(&mut storage);
    let saved = storage.0.get(keymap::STORAGE_KEY).cloned().unwrap_or_default();
    assert_eq!(keymap::Keymap::parse(&saved).keys(keymap::SCHEMATIC_DRAW_WIRE), vec!["W", "J"]);

    h.key_press(Key::F6);
    h.run();
    assert!(!is_toggled(&h, "Draw wire (W)"), "removed middle alternate F6 must not dispatch");
    h.key_press(Key::J);
    h.run();
    assert!(is_toggled(&h, "Draw wire (W)"), "surviving alternate J must dispatch");
    h.key_press(Key::Escape);
    h.run();
    assert!(!is_toggled(&h, "Draw wire (W)"));
    h.key_press(Key::W);
    h.run();
    assert!(is_toggled(&h, "Draw wire (W)"), "surviving primary W must dispatch");
    h.key_press(Key::Escape);
    h.run();

    // Remove slot 0 (W) leaving only [J], then remove the final remaining key J.
    click(&mut h, "Preferences");
    click(&mut h, "Shortcuts");
    set_filter(&mut h, "schematic.draw_wire")?;
    click_target(&mut h, "keymap:remove:schematic.draw_wire")?;
    assert_eq!(h.state().keymap().keys(keymap::SCHEMATIC_DRAW_WIRE), vec!["J"]);
    assert!(find_target(&h, "keymap:clear:schematic.draw_wire").is_none(), "single-key row uses Remove, not Clear all");
    assert!(find_target(&h, "keymap:remove:schematic.draw_wire").is_some());

    click_target(&mut h, "keymap:remove:schematic.draw_wire")?;
    assert!(h.state().keymap().keys(keymap::SCHEMATIC_DRAW_WIRE).is_empty());
    h.get_by_label("Not assigned");
    assert!(find_target(&h, "keymap:remove:schematic.draw_wire").is_none());
    assert!(find_target(&h, "keymap:clear:schematic.draw_wire").is_none());
    assert!(find_target(&h, "keymap:reset:schematic.draw_wire").is_some());

    click(&mut h, "OK");
    let mut unassigned_storage = MemoryStorage::default();
    h.state_mut().save(&mut unassigned_storage);
    let saved_empty = unassigned_storage.0.get(keymap::STORAGE_KEY).cloned().unwrap_or_default();
    assert!(keymap::Keymap::parse(&saved_empty).keys(keymap::SCHEMATIC_DRAW_WIRE).is_empty());
    for key in [Key::W, Key::J, Key::F6] {
        h.key_press(key);
        h.run();
        assert!(!is_toggled(&h, "Draw wire"), "unassigned action must not dispatch on {key:?}");
    }

    // Reset back to W, then fill up to MAX_KEYS (8) and verify `+` disappears at the cap,
    // per-slot removal drops one slot and re-enables `+`, and Clear all empties the rest.
    click(&mut h, "Preferences");
    click(&mut h, "Shortcuts");
    set_filter(&mut h, "schematic.draw_wire")?;
    click_target(&mut h, "keymap:reset:schematic.draw_wire")?;
    assert_eq!(h.state().keymap().keys(keymap::SCHEMATIC_DRAW_WIRE), vec!["W"]);
    assert!(h.query_by_label("Changed by you").is_none());
    assert!(find_target(&h, "keymap:reset:schematic.draw_wire").is_none());

    for key in [Key::F6, Key::F1, Key::F2, Key::F3, Key::F4, Key::F5, Key::F7] {
        let cap_rect = require_target(&h, "keymap:capture:schematic.draw_wire")?.rect;
        h.hover_at(cap_rect.center());
        h.run();
        click_target(&mut h, "keymap:add:schematic.draw_wire")?;
        record_and_settle(&mut h, Modifiers::NONE, key);
    }
    assert_eq!(h.state().keymap().keys(keymap::SCHEMATIC_DRAW_WIRE), vec!["W", "F6", "F1", "F2", "F3", "F4", "F5", "F7"]);
    assert_eq!(h.state().keymap().keys(keymap::SCHEMATIC_DRAW_WIRE).len(), keymap::MAX_KEYS);
    let cap_rect = require_target(&h, "keymap:capture:schematic.draw_wire")?.rect;
    h.hover_at(cap_rect.center());
    h.run();
    assert!(find_target(&h, "keymap:add:schematic.draw_wire").is_none());
    for slot in 0..keymap::MAX_KEYS {
        let name = if slot == 0 { "keymap:remove:schematic.draw_wire".to_owned() } else { format!("keymap:remove:schematic.draw_wire:{slot}") };
        assert!(find_target(&h, &name).is_some(), "missing per-slot remove target {name}");
    }
    assert!(find_target(&h, "keymap:clear:schematic.draw_wire").is_some(), "Clear all should stay visible at MAX_KEYS");

    // Remove one middle slot (slot 4: F3) from the 8-key row; 7 survive in order and `+` returns.
    click_target(&mut h, "keymap:remove:schematic.draw_wire:4")?;
    assert_eq!(h.state().keymap().keys(keymap::SCHEMATIC_DRAW_WIRE), vec!["W", "F6", "F1", "F2", "F4", "F5", "F7"]);
    let cap_rect = require_target(&h, "keymap:capture:schematic.draw_wire")?.rect;
    h.hover_at(cap_rect.center());
    h.run();
    assert!(find_target(&h, "keymap:add:schematic.draw_wire").is_some(), "`+` must reappear below MAX_KEYS");

    // Distinct Clear all removes every remaining binding and shows "Not assigned".
    click_target(&mut h, "keymap:clear:schematic.draw_wire")?;
    assert!(h.state().keymap().keys(keymap::SCHEMATIC_DRAW_WIRE).is_empty());
    h.get_by_label("Not assigned");
    assert!(find_target(&h, "keymap:remove:schematic.draw_wire").is_none());
    assert!(find_target(&h, "keymap:clear:schematic.draw_wire").is_none());
    assert!(find_target(&h, "keymap:reset:schematic.draw_wire").is_some());

    // Reset restores the default W and removes the "Changed by you" hint and Reset icon.
    click_target(&mut h, "keymap:reset:schematic.draw_wire")?;
    assert_eq!(h.state().keymap().keys(keymap::SCHEMATIC_DRAW_WIRE), vec!["W"]);
    assert!(h.query_by_label("Changed by you").is_none());
    assert!(find_target(&h, "keymap:reset:schematic.draw_wire").is_none());
    Ok(())
}

#[test]
fn custom_shortcuts_conflict_resolution_banner_cancel_move_and_reserved_refusal() -> TestResult {
    let mut h = new_harness(PcbApp::default());
    open_shortcuts_on_schematic(&mut h);
    set_filter(&mut h, "schematic.draw_wire")?;

    // Recording R (bound to Rotate in Schematic scope) shows the conflict banner without mutating.
    click_target(&mut h, "keymap:capture:schematic.draw_wire")?;
    record_and_settle(&mut h, Modifiers::NONE, Key::R);
    h.get_by_label("Move R from Rotate to Draw wire");
    assert_eq!(h.state().keymap().effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("W"));
    assert_eq!(h.state().keymap().effective(keymap::SCHEMATIC_ROTATE).as_deref(), Some("R"));

    // Cancel clears the banner and leaves both bindings untouched.
    click_target(&mut h, "keymap:conflict:cancel")?;
    assert!(find_target(&h, "keymap:conflict:move").is_none());
    assert_eq!(h.state().keymap().effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("W"));
    assert_eq!(h.state().keymap().effective(keymap::SCHEMATIC_ROTATE).as_deref(), Some("R"));

    // Repeat and click Move to transfer R from Rotate to Draw wire.
    click_target(&mut h, "keymap:capture:schematic.draw_wire")?;
    record_and_settle(&mut h, Modifiers::NONE, Key::R);
    click_target(&mut h, "keymap:conflict:move")?;
    assert!(find_target(&h, "keymap:conflict:move").is_none());
    assert_eq!(h.state().keymap().effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("R"));
    assert_eq!(h.state().keymap().effective(keymap::SCHEMATIC_ROTATE), None);

    // Recording a RESERVED key shows an inline refusal and leaves bindings untouched.
    click_target(&mut h, "keymap:capture:schematic.draw_wire")?;
    record_and_settle(&mut h, Modifiers::NONE, Key::Enter);
    h.get_by_label("Enter is reserved by PCBCraft");
    assert_eq!(h.state().keymap().effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("R"));

    // Resetting Rotate while Draw wire holds its default R is refused with an inline reason and
    // leaves both rows as they are.
    set_filter(&mut h, "schematic.rotate")?;
    click_target(&mut h, "keymap:reset:schematic.rotate")?;
    h.get_by_label("R is already used by Draw wire");
    assert_eq!(h.state().keymap().effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("R"));
    assert_eq!(h.state().keymap().effective(keymap::SCHEMATIC_ROTATE), None);
    assert!(find_target(&h, "keymap:reset:schematic.rotate").is_some());
    Ok(())
}

#[test]
fn custom_shortcuts_escape_cancel_defaults_page_switch_and_global_search_lifecycle() -> TestResult {
    let mut h = new_harness(PcbApp::default());
    open_shortcuts_on_schematic(&mut h);
    set_filter(&mut h, "schematic.draw_wire")?;

    // Escape cancels active recording without closing Preferences.
    click_target(&mut h, "keymap:capture:schematic.draw_wire")?;
    h.get_by_label("Press a key...");
    h.key_press(Key::Escape);
    h.run();
    assert!(h.query_by_label("Press a key...").is_none());
    assert!(find_target(&h, "keymap:capture:schematic.draw_wire").is_some(), "Preferences stays open");
    assert_eq!(h.state().keymap().effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("W"));

    // Switching pages stops active capture.
    click_target(&mut h, "keymap:capture:schematic.draw_wire")?;
    h.get_by_label("Press a key...");
    click(&mut h, "Appearance");
    click(&mut h, "Shortcuts");
    assert!(h.query_by_label("Press a key...").is_none());

    // Record J, verify Restore page defaults enables, Cancel reverts unsaved edit.
    click(&mut h, "Restore page defaults");
    assert!(h.state().keymap().custom.is_empty());
    click_target(&mut h, "keymap:capture:schematic.draw_wire")?;
    record_and_settle(&mut h, Modifiers::NONE, Key::J);
    assert!(!h.get_by_label("Restore page defaults").accesskit_node().is_disabled());
    click(&mut h, "Cancel");
    assert_eq!(h.state().keymap().effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("W"));
    assert!(h.state().keymap().custom.is_empty());

    // Apply persists snapshot; Restore page defaults resets all overrides and stays reversible via Cancel.
    click(&mut h, "Preferences");
    click(&mut h, "Shortcuts");
    set_filter(&mut h, "schematic.draw_wire")?;
    click_target(&mut h, "keymap:capture:schematic.draw_wire")?;
    record_and_settle(&mut h, Modifiers::NONE, Key::J);
    click(&mut h, "Apply");
    assert!(h.get_by_label("Apply").accesskit_node().is_disabled());
    click_target(&mut h, "preferences:search")?;
    h.event(egui::Event::Text("Draw wire".to_owned()));
    h.run();
    h.run();
    h.get_by_label("Changed by you");
    click(&mut h, "Restore page defaults");
    assert!(h.state().keymap().custom.is_empty());
    click(&mut h, "Cancel");
    assert_eq!(h.state().keymap().effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("J"));

    // Global Preferences search surfaces Shortcuts, allows rebinding, suppresses Escape from
    // clearing search while recording, and cancels recording when search is focused.
    click(&mut h, "Preferences");
    click_target(&mut h, "preferences:search")?;
    h.event(egui::Event::Text("Draw wire".to_owned()));
    h.run();
    h.run();
    click_target(&mut h, "keymap:capture:schematic.draw_wire")?;
    h.get_by_label("Press a key...");
    // Escape cancels capture without closing Preferences or clearing the global search query.
    h.key_press(Key::Escape);
    h.run();
    assert!(h.query_by_label("Press a key...").is_none());
    assert!(find_target(&h, "keymap:capture:schematic.draw_wire").is_some());

    // Focusing the search box cancels active recording.
    click_target(&mut h, "keymap:capture:schematic.draw_wire")?;
    h.get_by_label("Press a key...");
    click_target(&mut h, "preferences:search")?;
    assert!(h.query_by_label("Press a key...").is_none());

    // Rebinding directly from global search results works.
    click_target(&mut h, "keymap:capture:schematic.draw_wire")?;
    record_and_settle(&mut h, Modifiers::NONE, Key::F8);
    click(&mut h, "OK");
    assert_eq!(h.state().keymap().effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("F8"));
    Ok(())
}

#[test]
fn custom_shortcuts_mcp_automation_targets_cover_shortcuts_workflow() -> TestResult {
    let mut h = new_harness(PcbApp::default());
    open_shortcuts_on_schematic(&mut h);
    set_filter(&mut h, "schematic.draw_wire")?;

    // Base targets: filter, primary capture, remove (single-key row has no Clear all).
    assert!(find_target(&h, "keymap:filter").is_some_and(|t| t.enabled));
    let capture = require_target(&h, "keymap:capture:schematic.draw_wire")?;
    assert!(capture.enabled);
    assert!(find_target(&h, "keymap:remove:schematic.draw_wire").is_some_and(|t| t.enabled));
    assert!(find_target(&h, "keymap:clear:schematic.draw_wire").is_none());

    // Hovering publishes add; adding an alternate publishes slot :1 capture/remove, clear, and reset.
    h.hover_at(capture.rect.center());
    h.run();
    assert!(find_target(&h, "keymap:add:schematic.draw_wire").is_some_and(|t| t.enabled));
    click_target(&mut h, "keymap:add:schematic.draw_wire")?;
    record_and_settle(&mut h, Modifiers::NONE, Key::F9);
    assert!(find_target(&h, "keymap:capture:schematic.draw_wire:1").is_some_and(|t| t.enabled));
    assert!(find_target(&h, "keymap:remove:schematic.draw_wire").is_some_and(|t| t.enabled));
    assert!(find_target(&h, "keymap:remove:schematic.draw_wire:1").is_some_and(|t| t.enabled));
    assert!(find_target(&h, "keymap:clear:schematic.draw_wire").is_some_and(|t| t.enabled));
    assert!(find_target(&h, "keymap:reset:schematic.draw_wire").is_some_and(|t| t.enabled));

    // Conflict publishes both conflict action targets.
    click_target(&mut h, "keymap:capture:schematic.draw_wire")?;
    record_and_settle(&mut h, Modifiers::NONE, Key::R);
    assert!(find_target(&h, "keymap:conflict:move").is_some_and(|t| t.enabled));
    assert!(find_target(&h, "keymap:conflict:cancel").is_some_and(|t| t.enabled));
    Ok(())
}

/// Returning to a different page must cancel the search result's pending capture.
#[test]
fn custom_shortcuts_exiting_global_search_on_other_page_stops_capture() -> TestResult {
    let mut h = new_harness(PcbApp::default());
    click(&mut h, "Preferences");
    h.get_by_label("Theme");

    // Search for a shortcut while staying on Appearance, then start capturing.
    click_target(&mut h, "preferences:search")?;
    h.event(egui::Event::Text("Draw wire".to_owned()));
    h.run();
    h.run();
    click_target(&mut h, "keymap:capture:schematic.draw_wire")?;
    h.get_by_label("Press a key...");

    // Clicking the already-selected sidebar page (Appearance) clears global search without
    // changing state.page; capture must stop so Ctrl+F and Escape still work.
    click_target(&mut h, "preferences:page:Appearance")?;
    h.get_by_label("Theme");
    assert!(h.query_by_label("Press a key...").is_none());

    // Ctrl+F focuses preferences:search again (proving keys_captured is false).
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    h.run();
    h.event(egui::Event::Text("Draw wire".to_owned()));
    h.run();
    h.run();
    assert!(h.query_by_label("Press a key...").is_none());
    click_target(&mut h, "keymap:capture:schematic.draw_wire")?;
    h.get_by_label("Press a key...");

    // Clicking the search field's Clear button while capturing on Appearance also exits global
    // search and stops capture, leaving Escape free to close Preferences.
    let clear = h.query_by_label("Clear search").or_else(|| h.query_by_label("Clear")).ok_or_else(|| {
        let buttons: Vec<_> = h.query_all_by_role(egui::accesskit::Role::Button).filter_map(|node| node.accesskit_node().label()).collect();
        format!("search clear button not found among buttons: {buttons:?}")
    })?;
    clear.click();
    h.run();
    h.run();
    h.get_by_label("Theme");
    assert!(find_target(&h, "keymap:capture:schematic.draw_wire").is_none());
    assert!(h.query_by_label("Press a key...").is_none());

    // Escape now dismisses Preferences cleanly rather than being swallowed by stale capture.
    h.key_press(Key::Escape);
    h.run();
    assert!(find_target(&h, "preferences:search").is_none(), "Preferences should close on Escape");
    Ok(())
}

/// Closing search must cancel capture even when the underlying page is Shortcuts.
#[test]
fn custom_shortcuts_exiting_global_search_on_shortcuts_stops_capture() -> TestResult {
    let mut h = new_harness(PcbApp::default());
    open_shortcuts_on_schematic(&mut h);
    set_filter(&mut h, "file.save")?;
    assert!(find_target(&h, "keymap:capture:file.save").is_some());
    assert!(find_target(&h, "keymap:capture:schematic.draw_wire").is_none());

    // Search globally for a command hidden by the local filter and start capturing it.
    click_target(&mut h, "preferences:search")?;
    h.event(egui::Event::Text("Draw wire".to_owned()));
    h.run();
    h.run();
    click_target(&mut h, "keymap:capture:schematic.draw_wire")?;
    h.get_by_label("Press a key...");

    // Clicking the already-selected Shortcuts sidebar item clears global search and returns to
    // the locally filtered Shortcuts page; capture must stop even though the row is now hidden.
    click_target(&mut h, "preferences:page:Shortcuts")?;
    assert!(find_target(&h, "keymap:capture:file.save").is_some());
    assert!(find_target(&h, "keymap:capture:schematic.draw_wire").is_none());
    assert!(h.query_by_label("Press a key...").is_none());

    // Typing and settling J must not rebind the hidden Draw wire action.
    record_and_settle(&mut h, Modifiers::NONE, Key::J);
    assert_eq!(h.state().keymap().effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("W"));

    // Escape must no longer be consumed by the recorder and should close Preferences.
    h.key_press(Key::Escape);
    h.run();
    assert!(find_target(&h, "preferences:search").is_none(), "Preferences should close on Escape");

    // Reopen Shortcuts with the same local filter hiding Draw wire, start capturing in global
    // search, press and release J so a settle timer is pending, then clear the global search
    // query via the Clear button before it settles.
    click(&mut h, "Preferences");
    click(&mut h, "Shortcuts");
    set_filter(&mut h, "file.save")?;
    assert!(find_target(&h, "keymap:capture:schematic.draw_wire").is_none());
    click_target(&mut h, "preferences:search")?;
    h.event(egui::Event::Text("Draw wire".to_owned()));
    h.run();
    h.run();
    click_target(&mut h, "keymap:capture:schematic.draw_wire")?;
    h.get_by_label("Press a key...");
    h.event(egui::Event::Key { key: Key::J, physical_key: Some(Key::J), pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.step();
    h.event(egui::Event::Key { key: Key::J, physical_key: Some(Key::J), pressed: false, repeat: false, modifiers: Modifiers::NONE });
    h.step();
    assert_eq!(h.state().keymap().effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("W"));

    let clear = h.query_by_label("Clear search").or_else(|| h.query_by_label("Clear")).ok_or_else(|| {
        let buttons: Vec<_> = h.query_all_by_role(egui::accesskit::Role::Button).filter_map(|node| node.accesskit_node().label()).collect();
        format!("search clear button not found among buttons: {buttons:?}")
    })?;
    clear.click();
    h.run();
    h.run();
    assert!(find_target(&h, "keymap:capture:file.save").is_some());
    assert!(find_target(&h, "keymap:capture:schematic.draw_wire").is_none());
    assert!(h.query_by_label("Press a key...").is_none());

    // Waiting past the settle window and typing/settling J again must leave Draw wire unchanged.
    for _ in 0..12 {
        h.step();
    }
    record_and_settle(&mut h, Modifiers::NONE, Key::J);
    assert_eq!(h.state().keymap().effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("W"));

    // Escape must close Preferences cleanly rather than being swallowed by stale capture.
    h.key_press(Key::Escape);
    h.run();
    assert!(find_target(&h, "preferences:search").is_none(), "Preferences should close on Escape");
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn custom_shortcuts_add_agent_from_preferences_holds_unapplied_edits() -> TestResult {
    let mut h = new_harness(PcbApp::default());
    open_shortcuts_on_schematic(&mut h);
    set_filter(&mut h, "schematic.draw_wire")?;

    // Edit a shortcut without applying it, then open Add agent from the AI page.
    click_target(&mut h, "keymap:capture:schematic.draw_wire")?;
    record_and_settle(&mut h, Modifiers::NONE, Key::J);
    assert_eq!(h.state().keymap().effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("J"));

    click(&mut h, "AI");
    h.get_by_label("Show AI features");
    click(&mut h, "Add agent…");
    h.get_by_label("Add agent");

    // While Dialog::Agent holds the suspended Preferences window, persistence must still write
    // the kept snapshot rather than the unapplied shortcut edit.
    let mut storage = MemoryStorage::default();
    h.state_mut().save(&mut storage);
    assert_eq!(storage.0.get(keymap::STORAGE_KEY).map(String::as_str), Some("{}"));

    // Returning from Add agent and cancelling Preferences restores the original binding.
    click(&mut h, "Cancel");
    h.get_by_label("Show AI features");
    let mut returned_storage = MemoryStorage::default();
    h.state_mut().save(&mut returned_storage);
    assert_eq!(returned_storage.0.get(keymap::STORAGE_KEY).map(String::as_str), Some("{}"));

    click(&mut h, "Cancel");
    assert_eq!(h.state().keymap().effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("W"));
    assert!(h.state().keymap().custom.is_empty());

    // Returning from Add agent and confirming with OK persists the edited shortcut.
    click(&mut h, "Preferences");
    click(&mut h, "Shortcuts");
    set_filter(&mut h, "schematic.draw_wire")?;
    click_target(&mut h, "keymap:capture:schematic.draw_wire")?;
    record_and_settle(&mut h, Modifiers::NONE, Key::J);
    click(&mut h, "AI");
    click(&mut h, "Add agent…");
    h.get_by_label("Add agent");
    click(&mut h, "Cancel");
    click(&mut h, "OK");

    let mut confirmed_storage = MemoryStorage::default();
    h.state_mut().save(&mut confirmed_storage);
    let saved = confirmed_storage.0.get(keymap::STORAGE_KEY).cloned().unwrap_or_default();
    assert_eq!(keymap::Keymap::parse(&saved).effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("J"));
    Ok(())
}

fn repaint_delay(h: &Harness<'_, PcbApp>) -> Duration {
    h.output().viewport_output[&ViewportId::ROOT].repaint_delay
}

/// Click an enabled automation target with one pointer-down step and one pointer-up step,
/// stopping on the exact release frame without forcing extra post-click frames.
fn click_target_once(h: &mut Harness<'_, PcbApp>, name: &str) -> TestResult {
    let target = require_target(h, name)?;
    assert!(target.enabled, "automation target `{name}` should be enabled");
    let pos = target.rect.center();
    h.hover_at(pos);
    h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.step();
    h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.step();
    Ok(())
}

/// Press and release `key`, then step frame-by-frame only until `committed(h)` becomes true,
/// verifying each waiting frame schedules a finite timer repaint and stopping on the exact
/// commit frame without extra forced post-settle steps.
fn settle_to_commit_frame(h: &mut Harness<'_, PcbApp>, key: Key, committed: impl Fn(&Harness<'_, PcbApp>) -> bool) {
    h.event(egui::Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.step();
    h.event(egui::Event::Key { key, physical_key: Some(key), pressed: false, repeat: false, modifiers: Modifiers::NONE });
    h.step();

    let mut settled = false;
    for _ in 0..16 {
        if committed(h) {
            settled = true;
            break;
        }
        assert!(repaint_delay(h) < Duration::MAX, "waiting settle frame must schedule a timer repaint");
        h.step();
    }
    assert!(settled, "shortcut recording did not commit within settle window");
}

#[test]
fn custom_shortcuts_timer_settle_updates_row_and_footer_without_extra_input() -> TestResult {
    let mut h = new_harness(PcbApp::default());
    open_shortcuts_on_schematic(&mut h);
    set_filter(&mut h, "schematic.draw_wire")?;

    // The shared window always offers page defaults. On a clean page this must leave Apply disabled.
    click_target(&mut h, "preferences:defaults")?;
    assert!(h.state().keymap().custom.is_empty());
    assert!(h.get_by_label("Apply").accesskit_node().is_disabled());
    assert!(!require_target(&h, "preferences:apply")?.enabled);
    assert!(require_target(&h, "preferences:defaults")?.enabled);

    // Record J and stop on the exact timer-triggered commit frame.
    click_target(&mut h, "keymap:capture:schematic.draw_wire")?;
    settle_to_commit_frame(&mut h, Key::J, |h| h.state().keymap().effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref() == Some("J"));

    // On the commit frame itself, the row must already show the new keycap, hint, and Reset button
    // (not stale "W"), and must request an immediate repaint so the footer catches up.
    h.get_by_label("J");
    assert!(h.query_by_label("W").is_none(), "stale pre-commit keycap should not render on commit frame");
    h.get_by_label("Changed by you");
    assert!(find_target(&h, "keymap:reset:schematic.draw_wire").is_some(), "Reset icon should render on commit frame");
    assert_eq!(repaint_delay(&h), Duration::ZERO, "commit frame must request immediate repaint for footer");

    // Honoring that single requested repaint enables Apply without extra input.
    h.step();
    assert!(!h.get_by_label("Apply").accesskit_node().is_disabled());
    assert!(require_target(&h, "preferences:apply")?.enabled);
    assert!(!h.get_by_label("Restore page defaults").accesskit_node().is_disabled());
    assert!(require_target(&h, "preferences:defaults")?.enabled);

    // Clicking Apply must request an immediate repaint so Apply disables on the next frame.
    click_target_once(&mut h, "preferences:apply")?;
    assert_eq!(repaint_delay(&h), Duration::ZERO, "Action::Apply must request immediate repaint");
    h.step();
    assert!(h.get_by_label("Apply").accesskit_node().is_disabled());
    assert!(!require_target(&h, "preferences:apply")?.enabled);
    assert!(!h.get_by_label("Restore page defaults").accesskit_node().is_disabled());

    // Clicking Restore page defaults must request an immediate repaint so both the row and footer refresh.
    click_target_once(&mut h, "preferences:defaults")?;
    assert!(h.state().keymap().custom.is_empty());
    assert_eq!(repaint_delay(&h), Duration::ZERO, "Action::Defaults must request immediate repaint");
    h.step();
    assert!(!h.get_by_label("Apply").accesskit_node().is_disabled());
    assert!(require_target(&h, "preferences:apply")?.enabled);
    assert!(require_target(&h, "preferences:defaults")?.enabled);
    h.get_by_label("W");
    assert!(h.query_by_label("Changed by you").is_none());
    assert!(find_target(&h, "keymap:reset:schematic.draw_wire").is_none());

    // Rebinding back to kept_keymap ("J") via timer settle updates the row on the commit frame
    // and requests an immediate repaint that disables Apply.
    click_target(&mut h, "keymap:capture:schematic.draw_wire")?;
    settle_to_commit_frame(&mut h, Key::J, |h| h.state().keymap().effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref() == Some("J"));
    h.get_by_label("J");
    h.get_by_label("Changed by you");
    assert!(find_target(&h, "keymap:reset:schematic.draw_wire").is_some());
    assert_eq!(repaint_delay(&h), Duration::ZERO);
    h.step();
    assert!(h.get_by_label("Apply").accesskit_node().is_disabled());
    assert!(!require_target(&h, "preferences:apply")?.enabled);
    assert!(!h.get_by_label("Restore page defaults").accesskit_node().is_disabled());
    assert!(require_target(&h, "preferences:defaults")?.enabled);

    // Adding an alternate chord via `+` renders the new slot on the exact commit frame too.
    let cap_rect = require_target(&h, "keymap:capture:schematic.draw_wire")?.rect;
    h.hover_at(cap_rect.center());
    h.run();
    click_target(&mut h, "keymap:add:schematic.draw_wire")?;
    settle_to_commit_frame(&mut h, Key::F6, |h| h.state().keymap().keys(keymap::SCHEMATIC_DRAW_WIRE) == vec!["J", "F6"]);
    h.get_by_label("J");
    h.get_by_label("F6");
    assert!(find_target(&h, "keymap:capture:schematic.draw_wire:1").is_some());
    assert_eq!(repaint_delay(&h), Duration::ZERO);
    h.step();
    assert!(!h.get_by_label("Apply").accesskit_node().is_disabled());
    assert!(require_target(&h, "preferences:apply")?.enabled);
    Ok(())
}

/// A long hold cannot shorten the release timer or suppress its scheduled repaint.
#[test]
fn custom_shortcuts_settle_period_measures_from_release_after_long_hold() -> TestResult {
    let mut h = new_harness(PcbApp::default());
    open_shortcuts_on_schematic(&mut h);
    set_filter(&mut h, "schematic.draw_wire")?;
    click_target(&mut h, "keymap:capture:schematic.draw_wire")?;

    // Hold J down for 1.5 s (15 steps of 0.1 s), longer than RECORD_SETTLE_SECONDS.
    h.event(egui::Event::Key { key: Key::J, physical_key: Some(Key::J), pressed: true, repeat: false, modifiers: Modifiers::NONE });
    for _ in 0..15 {
        h.step();
        assert_eq!(h.state().keymap().effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("W"));
    }

    // Releasing J must NOT commit immediately even though press happened 1.5 s earlier.
    h.event(egui::Event::Key { key: Key::J, physical_key: Some(Key::J), pressed: false, repeat: false, modifiers: Modifiers::NONE });
    h.step();
    assert_eq!(h.state().keymap().effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("W"));
    assert!(repaint_delay(&h) < Duration::MAX, "release frame must schedule a settle timer repaint");

    // 0.5 s after release: still waiting for the full 1.0 s post-release settle period.
    for _ in 0..5 {
        h.step();
        assert_eq!(h.state().keymap().effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("W"));
        assert!(repaint_delay(&h) < Duration::MAX);
    }

    // Advancing the remaining ~0.6 s after release commits J.
    let mut committed = false;
    for _ in 0..8 {
        h.step();
        if h.state().keymap().effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref() == Some("J") {
            committed = true;
            break;
        }
    }
    assert!(committed, "shortcut should commit 1.0 s after release");
    Ok(())
}

/// Keyboard selection and opening the result both bring the custom row into view.
#[test]
fn custom_shortcuts_global_search_cursor_and_enter_reveal_scroll_into_view() -> TestResult {
    let mut h = new_harness(PcbApp::default());
    click(&mut h, "Preferences");
    click(&mut h, "Shortcuts");

    // Near the bottom of the Shortcuts table, Pour copper starts scrolled below the viewport.
    assert!(find_target(&h, "keymap:filter").is_some(), "filter should start at the top of the Shortcuts viewport");
    assert!(find_target(&h, "keymap:capture:board.pour_copper").is_none(), "Pour copper should start below the scroll viewport");

    // Switch back to Appearance, search for Pour copper, and press Enter.
    click(&mut h, "Appearance");
    click_target(&mut h, "preferences:search")?;
    h.event(egui::Event::Text("Pour copper".to_owned()));
    h.run();
    h.run();
    assert!(find_target(&h, "keymap:capture:board.pour_copper").is_some());
    assert!(find_target(&h, "keymap:capture:board.remove_pours").is_none());

    h.key_press(Key::Enter);
    // Step 3 frames (~0.3 s, inside REVEAL_SECONDS) so scroll_to_rect settles while the reveal
    // outline is still active; h.run() would advance until the reveal expires.
    for _ in 0..3 {
        h.step();
    }

    // Enter must switch to Shortcuts, clear search (neighbor rows reappear), and scroll
    // Pour copper into the visible area (moving the top filter above the scroll viewport).
    assert!(find_target(&h, "keymap:capture:board.pour_copper").is_some(), "Pour copper must be scrolled into view after Enter reveal");
    assert!(find_target(&h, "keymap:capture:board.remove_pours").is_some(), "search should be cleared on the full Shortcuts page");
    assert!(find_target(&h, "keymap:filter").is_none(), "Shortcuts viewport should have scrolled down past the top filter");
    assert_eq!(repaint_delay(&h), Duration::ZERO, "active reveal outline should keep requesting repaint");
    h.run();

    // Arrow-key search selection across duplicate-label rows ("Rotate counterclockwise" in Board
    // and Library Editors): pressing ArrowDown once targets Library Editors rather than Board.
    click(&mut h, "Appearance");
    click_target(&mut h, "preferences:search")?;
    h.event(egui::Event::Text("Rotate counterclockwise".to_owned()));
    h.run();
    h.run();
    assert!(find_target(&h, "keymap:capture:board.rotate_ccw").is_some());
    assert!(find_target(&h, "keymap:capture:library.rotate_ccw").is_some());

    h.key_press(Key::ArrowDown);
    h.run();
    h.key_press(Key::Enter);
    for _ in 0..3 {
        h.step();
    }

    assert!(
        find_target(&h, "keymap:capture:library.rotate_ccw").is_some(),
        "Library Rotate counterclockwise must be scrolled into view after ArrowDown + Enter"
    );
    assert!(find_target(&h, "keymap:capture:library.properties").is_some(), "Library Editors neighbors should be visible once search clears");
    assert!(find_target(&h, "keymap:filter").is_none());
    assert_eq!(repaint_delay(&h), Duration::ZERO);
    Ok(())
}

/// Translated clipboard events refuse both fresh and settling captures without changing bindings.
#[test]
fn custom_shortcuts_translated_clipboard_events_refused_without_leaking_or_committing() -> TestResult {
    let mut h = new_harness(PcbApp::default());
    open_shortcuts_on_schematic(&mut h);
    set_filter(&mut h, "schematic.draw_wire")?;

    let image = Arc::new(egui::ColorImage::new([1, 1], vec![egui::Color32::WHITE]));
    let cases = [
        ("Copy", egui::Event::Copy, "Copy shortcut is reserved by PCBCraft"),
        ("Cut", egui::Event::Cut, "Cut shortcut is reserved by PCBCraft"),
        ("Paste text", egui::Event::Paste("secret-clipboard-never-leak".to_owned()), "Paste shortcut is reserved by PCBCraft"),
        ("Paste image", egui::Event::PasteImage(image), "Paste shortcut is reserved by PCBCraft"),
    ];

    for (label, event, expected_message) in &cases {
        // 1. Initial capture: translated clipboard event stops capture, shows inline refusal,
        // never leaks into the filter or UI, and leaves bindings untouched after settle.
        click_target(&mut h, "keymap:capture:schematic.draw_wire")?;
        h.get_by_label("Press a key...");
        h.event(egui::Event::ModifiersChanged(Modifiers::COMMAND));
        h.event(event.clone());
        h.step();
        h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
        for _ in 0..15 {
            h.step();
        }
        h.run();

        assert!(h.query_by_label("Press a key...").is_none(), "{label} idle should stop capture");
        h.get_by_label(expected_message);
        assert!(h.query_by_label("secret-clipboard-never-leak").is_none());
        assert_eq!(h.state().keymap().keys(keymap::SCHEMATIC_DRAW_WIRE), vec!["W"], "{label} idle must not mutate bindings");
        assert!(find_target(&h, "keymap:capture:schematic.draw_wire").is_some(), "{label} must not leak into filter");

        // 2. During J's post-release settle interval: holding a modifier and sending a translated
        // clipboard event cancels the pending J candidate so neither J nor Ctrl+J commits.
        click_target(&mut h, "keymap:capture:schematic.draw_wire")?;
        h.event(egui::Event::Key { key: Key::J, physical_key: Some(Key::J), pressed: true, repeat: false, modifiers: Modifiers::NONE });
        h.step();
        h.event(egui::Event::Key { key: Key::J, physical_key: Some(Key::J), pressed: false, repeat: false, modifiers: Modifiers::NONE });
        for _ in 0..3 {
            h.step();
        }
        h.get_by_label("Saving shortcut…");
        assert_eq!(h.state().keymap().keys(keymap::SCHEMATIC_DRAW_WIRE), vec!["W"]);

        h.event(egui::Event::ModifiersChanged(Modifiers::COMMAND));
        h.step();
        h.event(event.clone());
        h.step();
        h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
        for _ in 0..15 {
            h.step();
        }
        h.run();

        assert!(h.query_by_label("Press a key...").is_none(), "{label} settle should stop capture");
        h.get_by_label(expected_message);
        assert_eq!(h.state().keymap().keys(keymap::SCHEMATIC_DRAW_WIRE), vec!["W"], "{label} during settle must not commit J or Ctrl+J");
    }

    // 3. Non-recording clipboard handling remains intact: pasting into the local filter works
    // normally when capture is inactive.
    click_target(&mut h, "keymap:filter")?;
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.key_press(Key::Backspace);
    h.event(egui::Event::Paste("file.save".to_owned()));
    h.run();
    h.run();
    assert!(find_target(&h, "keymap:capture:file.save").is_some(), "non-recording Paste should still populate the filter");
    assert!(find_target(&h, "keymap:capture:schematic.draw_wire").is_none());
    Ok(())
}
