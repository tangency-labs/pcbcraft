//! Headless UI tests for the bottom-right FPS counter, click-to-toggle details popover,
//! Preferences → Appearance toggles, automation handles, and theme compatibility.

use pcbcraft_chrome::automation;

use super::*;

/// Return the published automation target with `name`, if visible and uncovered on the last frame.
fn target(h: &Harness<'_, PcbApp>, name: &str) -> Option<automation::Target> {
    automation::targets(&h.ctx).into_iter().find(|target| target.name == name)
}

/// Click the center of a published automation target and advance frames to settle input and any
/// newly opened floating area.
fn click_target(h: &mut Harness<'_, PcbApp>, name: &str) {
    let at = target(h, name).unwrap_or_else(|| panic!("missing automation target {name}")).rect.center();
    h.hover_at(at);
    h.run_steps(1);
    let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.input_mut().events.extend([button(true), button(false)]);
    h.run_steps(3);
}

/// Click a visible labeled button without waiting for `Harness::run()` to drain long idle timers.
fn click_button(h: &mut Harness<'_, PcbApp>, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(3);
}

/// Enabling the FPS counter publishes `viewport:frame_rate` on Home and Editor, clicking toggles
/// `viewport:frame_details` on and off, and disabling resets the estimator and removes both handles.
#[test]
fn frame_rate_readout_publishes_on_home_and_editor_and_toggles_details() {
    let mut h = startup_harness();
    #[cfg(not(target_arch = "wasm32"))]
    {
        h.state_mut().automation.observing = true;
    }
    h.run_steps(2);
    assert!(h.state().home);
    assert!(!h.state().preferences.show_frame_rate);
    assert!(target(&h, "viewport:frame_rate").is_none(), "readout is off by default");
    assert!(target(&h, "viewport:frame_details").is_none());

    // Enable on Home and verify the readout publishes and click-toggles details.
    h.state_mut().preferences.show_frame_rate = true;
    h.run_steps(3);
    assert!(target(&h, "viewport:frame_rate").is_some(), "readout must publish on Home");
    assert!(target(&h, "viewport:frame_details").is_none());

    click_target(&mut h, "viewport:frame_rate");
    assert!(h.state().preferences.frame_rate_details);
    assert!(target(&h, "viewport:frame_details").is_some(), "click opens details popover on Home");

    click_target(&mut h, "viewport:frame_rate");
    assert!(!h.state().preferences.frame_rate_details);
    assert!(target(&h, "viewport:frame_details").is_none(), "second click hides details popover");

    // Enter Editor (Schematic) from Home and verify the readout and click-toggle work there too.
    new_project_tile(&h).click();
    h.run_steps(4);
    assert!(!h.state().home);
    assert!(target(&h, "viewport:frame_rate").is_some(), "readout must publish on Editor");
    assert!(target(&h, "viewport:frame_details").is_none());

    click_target(&mut h, "viewport:frame_rate");
    assert!(h.state().preferences.frame_rate_details);
    assert!(target(&h, "viewport:frame_details").is_some(), "click opens details popover on Editor");

    click_target(&mut h, "viewport:frame_rate");
    assert!(!h.state().preferences.frame_rate_details);
    assert!(target(&h, "viewport:frame_details").is_none());

    // Disabling clears state and removes published handles.
    h.state_mut().preferences.show_frame_rate = false;
    h.run_steps(2);
    assert!(h.state().frame_rate.label().is_none());
    assert_eq!(h.state().frame_rate.samples().len(), 0);
    assert!(target(&h, "viewport:frame_rate").is_none());
    assert!(target(&h, "viewport:frame_details").is_none());
}

/// The readout and details popover render cleanly and publish handles in both Dark and Light themes.
#[test]
fn frame_rate_works_in_dark_and_light_themes() {
    for theme in [ThemeChoice::Dark, ThemeChoice::Light] {
        let mut h = harness();
        #[cfg(not(target_arch = "wasm32"))]
        {
            h.state_mut().automation.observing = true;
        }
        h.state_mut().preferences.theme = theme;
        h.state_mut().preferences.show_frame_rate = true;
        h.state_mut().preferences.frame_rate_details = true;
        h.run_steps(3);
        assert!(target(&h, "viewport:frame_rate").is_some(), "{theme:?}");
        assert!(target(&h, "viewport:frame_details").is_some(), "{theme:?}");
    }
}

/// Preferences → Appearance exposes both checkboxes with automation handles, enables the details
/// toggle only when `show_frame_rate` is on, restores prior values on Cancel, and resets both on
/// Appearance Defaults.
#[test]
fn preferences_appearance_controls_cancel_and_defaults_for_frame_rate() {
    let mut h = harness();
    #[cfg(not(target_arch = "wasm32"))]
    {
        h.state_mut().automation.observing = true;
    }
    h.state_mut().open_preferences();
    h.run();

    // Scroll the Performance section into view inside Appearance and check both handles.
    h.get_by_role_and_label(egui::Role::CheckBox, "Show frame rate").scroll_to_me();
    h.run();
    let show = target(&h, "prefs:show_frame_rate").expect("prefs:show_frame_rate published");
    assert!(show.enabled);

    h.get_by_role_and_label(egui::Role::CheckBox, "Frame rate details").scroll_to_me();
    h.run();
    let details = target(&h, "prefs:frame_rate_details").expect("prefs:frame_rate_details published");
    assert!(!details.enabled, "details checkbox stays disabled until show_frame_rate is on");

    // Toggle both on, then verify Cancel restores both to false.
    h.get_by_role_and_label(egui::Role::CheckBox, "Show frame rate").scroll_to_me();
    h.run();
    click_target(&mut h, "prefs:show_frame_rate");
    assert!(h.state().preferences.show_frame_rate);
    h.get_by_role_and_label(egui::Role::CheckBox, "Frame rate details").scroll_to_me();
    h.run();
    assert!(target(&h, "prefs:frame_rate_details").expect("details published").enabled);

    click_target(&mut h, "prefs:frame_rate_details");
    assert!(h.state().preferences.frame_rate_details);

    click_button(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(!h.state().preferences.show_frame_rate, "Cancel restores show_frame_rate");
    assert!(!h.state().preferences.frame_rate_details, "Cancel restores frame_rate_details");

    // Re-open, enable both, apply, then verify Restore page defaults resets both.
    h.state_mut().open_preferences();
    h.run();
    h.get_by_role_and_label(egui::Role::CheckBox, "Show frame rate").scroll_to_me();
    h.run();
    click_target(&mut h, "prefs:show_frame_rate");
    h.get_by_role_and_label(egui::Role::CheckBox, "Frame rate details").scroll_to_me();
    h.run();
    click_target(&mut h, "prefs:frame_rate_details");
    click_button(&mut h, "Apply");
    assert!(h.state().preferences.show_frame_rate && h.state().preferences.frame_rate_details);

    click_button(&mut h, "Restore page defaults");
    assert!(!h.state().preferences.show_frame_rate);
    assert!(!h.state().preferences.frame_rate_details);
}

/// Opening the expanded (modal) Parts Catalog disables the readout even while `self.dialog` is
/// `Dialog::None`, preventing clicks over the readout from toggling `frame_rate_details`.
#[test]
fn frame_rate_readout_ignores_clicks_while_parts_catalog_is_modal() {
    let mut h = harness();
    new_project(&mut h);
    #[cfg(not(target_arch = "wasm32"))]
    {
        h.state_mut().automation.observing = true;
    }
    h.state_mut().preferences.show_frame_rate = true;
    h.run_steps(3);
    let at = target(&h, "viewport:frame_rate").expect("readout published before modal").rect.center();

    // Open the expanded Parts Catalog (modal input owner while `dialog` stays `Dialog::None`).
    h.key_press(Key::A);
    h.run_steps(4);
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(h.state().parts.is_modal(), "expanded Parts Catalog must be modal");
    assert!(target(&h, "viewport:frame_rate").is_none(), "readout must not publish interactive target over modal catalog");

    // Clicking where the readout sits hits the modal backdrop (dismissing the catalog) rather than
    // toggling `frame_rate_details`.
    h.hover_at(at);
    h.run_steps(1);
    let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.input_mut().events.extend([button(true), button(false)]);
    h.run_steps(3);
    assert!(!h.state().preferences.frame_rate_details, "modal catalog must block readout click");
    assert!(!h.state().parts.is_modal(), "backdrop click dismisses the modal catalog");

    // With the modal catalog dismissed, readout interactivity resumes.
    assert!(target(&h, "viewport:frame_rate").is_some(), "readout becomes interactive again after closing modal");
    click_target(&mut h, "viewport:frame_rate");
    assert!(h.state().preferences.frame_rate_details);
}
