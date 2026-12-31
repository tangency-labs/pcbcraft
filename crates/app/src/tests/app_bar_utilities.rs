//! #336: every workspace ends its app bar with the same application-wide utilities.

use super::*;

/// Switch the focused view through the workspace picker.
fn choose_workspace(h: &mut Harness<'_, PcbApp>, label: &str) {
    click(h, "Choose workspace");
    h.get_by_label(label).scroll_to_me();
    h.run();
    click(h, label);
}

/// The application-wide utilities in the app bar, left to right, with their left edges.
fn utilities(h: &Harness<'_, PcbApp>) -> Vec<(String, i32)> {
    let bar = h.get_by_label("File").rect().bottom();
    let version = format!("v{}", display_version());
    let mut found: Vec<_> = [version.as_str(), "Report a bug", "Help", "Preferences", "Assistant"]
        .into_iter()
        .filter_map(|label| {
            let node = h.query_all_by_label(label).find(|node| node.rect().center().y < bar)?;
            Some((label.to_owned(), node.rect().left().round() as i32))
        })
        .collect();
    found.sort_by_key(|(_, left)| *left);
    found
}

/// Home, Schematic, PCB Layout, both definition editors and the Parts Library show the same
/// utilities in the same places, at full and compact widths.
#[test]
fn every_workspace_shows_the_same_utilities_in_the_same_places() {
    let version = format!("v{}", display_version());
    for (width, expected) in
        [(1000.0, vec!["Assistant", "Preferences", "Help", "Report a bug", version.as_str()]), (360.0, vec!["Assistant", "Preferences"])]
    {
        let mut h = harness();
        h.set_size(egui::vec2(width, 700.0));
        h.run();
        let reference = utilities(&h);
        assert_eq!(reference.iter().map(|(label, _)| label.as_str()).collect::<Vec<_>>(), expected, "Schematic at {width}");
        click(&mut h, "Home");
        assert_eq!(utilities(&h), reference, "Home at {width}");
        h.key_press(Key::Escape);
        h.run();
        for workspace in ["PCB Layout", "Symbol Editor", "Footprint Editor", "Parts Library"] {
            choose_workspace(&mut h, workspace);
            assert_eq!(utilities(&h), reference, "{workspace} at {width}");
        }
    }
}

/// In the library workspaces the utilities reach the same actions and shortcuts as in a project
/// workspace: the Assistant opens over the workspace and Preferences and Help open their dialogs.
#[test]
fn library_workspace_utilities_open_the_assistant_preferences_and_help() {
    let mut h = harness();
    for workspace in ["Symbol Editor", "Parts Library"] {
        choose_workspace(&mut h, workspace);
        click(&mut h, "Assistant");
        assert!(h.state().assistant.toolbar_state().0, "{workspace}");
        h.get_by_label("Close Assistant");
        h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::A);
        h.run();
        assert!(!h.state().assistant.toolbar_state().0, "{workspace} toggles the Assistant from the keyboard");

        click(&mut h, "Preferences");
        assert!(matches!(h.state().dialog, Dialog::Preferences(_)), "{workspace}");
        h.state_mut().dialog = Dialog::None;
        h.key_press_modifiers(Modifiers::COMMAND, Key::Comma);
        h.run();
        assert!(matches!(h.state().dialog, Dialog::Preferences(_)), "{workspace} opens Preferences from the keyboard");
        h.state_mut().dialog = Dialog::None;
        h.run();

        choose(&mut h, "Help", "About PCBCraft");
        assert!(matches!(h.state().dialog, Dialog::About), "{workspace}");
        h.state_mut().dialog = Dialog::None;
        h.run();
        choose_workspace(&mut h, "Schematic");
    }
}

/// Both desktop entry points open the same dismissible dialog in either theme.
#[test]
fn update_check_opens_from_help_and_home_in_both_themes() {
    for theme in [crate::ThemeChoice::Dark, crate::ThemeChoice::Light] {
        let mut h = harness();
        h.state_mut().preferences.theme = theme;
        h.state_mut().updater.test_no_stable = true;
        h.run();
        choose(&mut h, "Help", "Check for Updates…");
        assert!(matches!(h.state().dialog, Dialog::Updates));
        h.get_by_label("No stable release has been published yet.");
        click(&mut h, "Close");
        assert!(matches!(h.state().dialog, Dialog::None));
        click(&mut h, "Home");
        click(&mut h, "Check for Updates…");
        assert!(matches!(h.state().dialog, Dialog::Updates));
        h.key_press(Key::Escape);
        h.run();
        assert!(matches!(h.state().dialog, Dialog::None));
        assert!(h.state().home);
    }
}

/// A cached stable offer is visible and actionable on Home at full and narrow widths.
#[test]
fn update_indicator_opens_the_available_release_from_home() {
    for (width, theme, integrated) in [(1000.0, crate::ThemeChoice::Dark, false), (360.0, crate::ThemeChoice::Light, true)] {
        let mut h = harness();
        h.state_mut().preferences.theme = theme;
        h.state_mut().integrated_titlebar = integrated;
        h.set_size(egui::vec2(width, 700.0));
        h.run();
        click(&mut h, "Home");
        assert!(h.query_by_label("Update available").is_none());
        h.state_mut().updater.test_offer();
        h.run();
        let indicator = h.get_by_label("Update available").rect();
        let file = h.get_by_label("File").rect();
        assert!(indicator.left() >= file.right());
        assert!(indicator.right() <= width);
        click(&mut h, "Update available");
        assert!(matches!(h.state().dialog, Dialog::Updates));
        h.get_by_label("PCBcraft 9.0.0 is available.");
        click(&mut h, "Close");
        assert!(h.state().home);
        assert!(h.query_by_label("Update available").is_some());
    }
}

/// #1829: a running AppImage offers its application menu entry once at startup. Don’t Ask Again
/// stops the offer, and Help still adds the entry, updates it after a move and removes it.
#[test]
fn appimage_menu_entry_is_offered_once_and_managed_from_help() {
    const WARNING: &str =
        "The launcher runs whatever file is at this path. Keep the AppImage in a folder only you or a trusted administrator can change.";
    use crate::menu_entry::{Folders, MenuEntry};
    let root = tempfile::tempdir().unwrap();
    let folders = Folders::new(root.path().join("share"), Vec::new());
    let entry = root.path().join("share/applications/io.tangencylabs.pcbcraft.desktop");
    let image = root.path().join("Downloads/".repeat(12)).join("PCBcraft.AppImage");
    let mut h = harness();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None), "no offer outside an AppImage");
    click(&mut h, "Help");
    assert!(h.query_by_label("Application Menu Entry…").is_none());
    h.key_press(Key::Escape);
    h.run();

    h.state_mut().menu_entry = MenuEntry::with_target(image.clone(), folders.clone());
    h.run();
    assert!(matches!(h.state().dialog, Dialog::MenuEntry), "the first launch offers the entry");
    h.get_by_label("Add PCBcraft to your application menu to start this AppImage from the launcher.");
    let warning = h.get_by_label(WARNING).rect();
    assert!(warning.height() > h.get_by_label("Add to Menu").rect().height(), "the warning wraps");
    click(&mut h, "Don’t Ask Again");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(!h.state().preferences.offer_appimage_menu_entry);
    assert!(!entry.exists());
    h.state_mut().menu_entry = MenuEntry::with_target(image.clone(), folders.clone());
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None), "a declined offer is not repeated");

    choose(&mut h, "Help", "Application Menu Entry…");
    click(&mut h, "Add to Menu");
    h.get_by_label("PCBcraft is now in your application menu.");
    assert!(h.query_by_label(WARNING).is_none());
    h.get_by_label("PCBcraft is in your application menu and starts this AppImage.");
    assert!(entry.exists());
    click(&mut h, "Close");
    assert!(matches!(h.state().dialog, Dialog::None));

    let moved = root.path().join("Applications/".repeat(12)).join("PCBcraft.AppImage");
    h.state_mut().menu_entry = MenuEntry::with_target(moved.clone(), folders.clone());
    choose(&mut h, "Help", "Application Menu Entry…");
    h.get_by_label(&format!("The application menu entry starts {}. Update it to start this AppImage.", image.display()));
    let warning = h.get_by_label(WARNING).rect();
    assert!(warning.height() > h.get_by_label("Update Menu Entry").rect().height(), "the warning wraps");
    click(&mut h, "Update Menu Entry");
    h.get_by_label("PCBcraft is in your application menu and starts this AppImage.");
    assert_eq!(crate::menu_entry::status(&folders, &moved), crate::menu_entry::Status::Current);
    click(&mut h, "Remove from Menu");
    h.get_by_label("PCBcraft was removed from your application menu.");
    assert!(!entry.exists());
    click(&mut h, "Close");
    assert!(matches!(h.state().dialog, Dialog::None));
}

/// #1829: the startup offer waits while a library picker or library folder job runs, so it never
/// opens over that operation, and opens once the job is done.
#[test]
fn appimage_menu_entry_offer_waits_for_library_jobs() {
    use crate::menu_entry::{Folders, MenuEntry};
    let root = tempfile::tempdir().unwrap();
    let folders = Folders::new(root.path().join("share"), Vec::new());
    let image = root.path().join("PCBcraft.AppImage");

    let mut h = harness();
    h.run();
    let release_picker = h.state_mut().library_editors.hold_picker();
    h.state_mut().menu_entry = MenuEntry::with_target(image.clone(), folders.clone());
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None), "no offer over a library picker");
    release_picker();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::MenuEntry), "the offer opens after the picker");

    let mut h = harness();
    h.run();
    let generation = h.state().session.libraries().generation();
    let release_refresh = h.state_mut().library_sources.hold_refresh_for_test("example-parts", generation);
    h.state_mut().menu_entry = MenuEntry::with_target(image, folders);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None), "no offer over a library folder job");
    release_refresh();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::MenuEntry), "the offer opens after the folder job");
}

/// #1829: a library deletion inspection runs in its own slot; the startup offer waits for it too,
/// so the deletion's confirmation is not refused because a dialog is already open.
#[test]
fn appimage_menu_entry_offer_waits_for_library_deletion() {
    use crate::menu_entry::{Folders, MenuEntry};
    let root = tempfile::tempdir().unwrap();
    let mut h = harness();
    h.run();
    let release = h.state_mut().library_sources.hold_mutation_for_test();
    h.state_mut().menu_entry = MenuEntry::with_target(root.path().join("PCBcraft.AppImage"), Folders::new(root.path().join("share"), Vec::new()));
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None), "no offer over a library deletion");
    release();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::MenuEntry), "the offer opens after the deletion");
}
