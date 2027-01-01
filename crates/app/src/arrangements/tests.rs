//! Arrangement acceptance through the real UI, file adoption and presentation handlers.
use super::*;
use crate::{editor_view::Workspace, tests::click};
use egui_kittest::{Harness, kittest::Queryable};
use pcbcraft_engine::{persistence::encode_documents, schematic::Point};
use serde_json::json;

/// Missing visibility in old records adopts the new default; an explicit choice survives
/// decoding and restoration into the live host's controls.
#[test]
fn properties_visibility_defaults_and_saved_choices_restore_consistently() {
    assert!(PanelState::default().properties);
    let mut legacy = serde_json::to_value(PanelState::default()).unwrap();
    legacy.as_object_mut().unwrap().remove("properties");
    let mut panels: PanelState = serde_json::from_value(legacy).unwrap();
    assert!(panels.properties);
    let mut h = harness();
    let mut snapshot = h.state().arrangement_snapshot().unwrap();
    snapshot.hosts[0].panels = panels.clone();
    h.state_mut().restore_editor_panels(&snapshot);
    assert!(h.state().properties_open);

    panels.properties = false;
    let saved = serde_json::to_value(panels).unwrap();
    snapshot.hosts[0].panels = serde_json::from_value(saved).unwrap();
    h.state_mut().restore_editor_panels(&snapshot);
    assert!(!h.state().properties_open);
    assert!(!h.state().saved_editor_panels(h.state().views.host).properties);
}

/// Open an original project with one editable symbol through the shared commands.
fn harness() -> Harness<'static, PcbApp> {
    let mut app = PcbApp::default();
    app.run("project.new", &json!({"name":"Arrangement test","create_board":true}));
    app.run(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":1}));
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_max_steps(30).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h
}

/// Project views use the same manual range as definition editors, including real input and
/// restoration of both the active and parked camera without changing electrical state.
#[test]
fn shared_zoom_range_survives_workspace_switches_and_arrangement_restore() {
    let mut h = harness();
    let ctx = h.ctx.clone();
    let before = h.state().session.snapshot().unwrap();
    for workspace in ["schematic", "board"] {
        h.state_mut().run_window_command(&ctx, "app.set_workspace", &json!({"workspace":workspace})).unwrap();
        h.run();
        let view = h.state().views.active.id();
        h.state_mut().run_window_command(&ctx, "view.zoom", &json!({"view":view.0,"zoom_percent":102400})).unwrap();
        h.run();
        assert_eq!(h.state().views.active.camera.zoom(), 1024.);
        assert!(h.state_mut().run_window_command(&ctx, "view.zoom", &json!({"view":view.0,"zoom_percent":102401})).is_err());
        assert_eq!(h.state().views.active.camera.zoom(), 1024.);
        h.state_mut().run_window_command(&ctx, "view.zoom", &json!({"view":view.0,"zoom_percent":6400})).unwrap();
        h.run();
        let area = h.get_by_label(if workspace == "board" { "PCB canvas" } else { "Schematic canvas" }).rect();
        let camera = &h.state().views.active.camera;
        let pointer = camera.screen(camera.center(), area) + egui::vec2(17., -11.);
        let anchor = camera.unsnapped(pointer, area);
        h.hover_at(pointer);
        h.run();
        h.event(egui::Event::MouseWheel {
            source: egui::MouseWheelSource::Unknown,
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0., 4.),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        });
        h.run();
        assert!(h.state().views.active.camera.zoom() > 64.);
        for _ in 0..4 {
            h.event(egui::Event::Zoom(4.));
            h.run();
        }
        assert_eq!(h.state().views.active.camera.zoom(), 1024.);
        let after = h.state().views.active.camera.unsnapped(pointer, area);
        assert!((after.x_nm - anchor.x_nm).abs() <= 100 && (after.y_nm - anchor.y_nm).abs() <= 100);
    }
    let snapshot = h.state().arrangement_snapshot().unwrap();
    let encoded = serde_json::to_vec(&snapshot).unwrap();
    let restored = serde_json::from_slice(&encoded).unwrap();
    assert!(h.state_mut().restore_arrangement(&restored, &ctx));
    h.run();
    assert_eq!(h.state().views.active.camera.zoom(), 1024.);
    h.state_mut().run_window_command(&ctx, "app.set_workspace", &json!({"workspace":"schematic"})).unwrap();
    h.run();
    assert_eq!(h.state().views.active.camera.zoom(), 1024.);
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// Run an arrangement intent through the deferred path used by the tab strip and future MCP.
fn action(h: &mut Harness<'_, PcbApp>, action: Action) {
    h.state_mut().queue_arrangement(&egui::Context::default(), action);
    h.run();
}

/// Open a saved layout's context actions without activating its views.
fn layout_menu(h: &mut Harness<'_, PcbApp>, name: &str) {
    click(h, "File");
    h.get_by_label("Layouts").hover();
    h.run();
    h.get_by_role_and_label(egui::Role::RadioButton, name).hover();
    h.run();
}

/// Open the current layout's actions through File, independent of title-bar presentation.
#[allow(clippy::unwrap_used)]
fn active_tab_menu(h: &mut Harness<'_, PcbApp>) {
    let active = h.state().arrangements.active();
    let name = h.state().arrangements.tabs().into_iter().find(|(id, _)| *id == active).unwrap().1;
    layout_menu(h, &name);
}

/// Verify a retained layout without requiring persistent title-bar chrome.
fn has_layout(h: &Harness<'_, PcbApp>, name: &str) {
    assert!(h.state().arrangements.tabs().iter().any(|(_, candidate)| candidate == name));
    assert!(h.query_by_label(&format!("Arrangement {name}")).is_none());
}

/// Save to a temporary project using the production writer with only the file picker bypassed.
fn save(h: &mut Harness<'_, PcbApp>, path: &std::path::Path, save_as: bool) {
    h.state_mut().files.use_stand_in();
    h.state_mut().save_project_file(save_as.then_some(crate::project_files::SaveFormat::Folder), &egui::Context::default());
    h.state_mut().files.finish_stand_in(path.to_owned());
    h.run();
}

/// Layout menu activation restores mixed panes with fresh input identities.
#[test]
fn arrangement_tabs_preserve_views_cameras_and_shared_edits() {
    let mut h = harness();
    assert!(h.query_by_label("Arrangement Views").is_none());
    click(&mut h, "Choose workspace");
    click(&mut h, "Open PCB Layout beside current view");
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h.state_mut().views.active.camera.center_on(Point { x_nm: 15_000_000, y_nm: 4_000_000 });
    h.run();
    let original = h.state().arrangement_snapshot().unwrap();
    let stale = h.state().views.active.input(&h.state().session).unwrap();
    let revision = h.state().session.revision();
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    active_tab_menu(&mut h);
    click(&mut h, "Duplicate…");
    click(&mut h, "Create");
    assert_eq!(h.state().arrangements.tabs().len(), 2);
    assert_eq!(h.state().arrangement_snapshot().unwrap(), original);
    assert!(h.state().views.view(stale.view()).is_some());
    action(&mut h, Action::Rename { id: 2, name: "Routing".into() });
    has_layout(&h, "Routing");
    h.state_mut().views.active.camera.center_on(Point { x_nm: -30_000_000, y_nm: 0 });
    h.run();
    let routing = h.state().arrangement_snapshot().unwrap();
    click(&mut h, "Arrangement Views");
    assert_eq!(h.state().arrangement_snapshot().unwrap(), original);
    click(&mut h, "Arrangement Routing");
    assert_eq!(h.state().arrangement_snapshot().unwrap(), routing);
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
}

/// A real save/open cycle restores the selected arrangement, native host membership and panels.
#[test]
fn saved_project_restores_arrangement_windows_and_panels_without_electrical_changes() {
    let mut h = harness();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("project");
    save(&mut h, &path, false);
    click(&mut h, "Choose workspace");
    click(&mut h, "Open PCB Layout beside current view");
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    let source = h.state().views.active.id();
    h.state_mut().views.open_window(source).unwrap();
    h.run();
    action(&mut h, Action::Create { name: "Review setup".into(), start: Start::Current });
    let id = h.state().arrangements.active();
    action(&mut h, Action::Rename { id, name: "Review".into() });
    h.state_mut().browser.open = false;
    h.state_mut().views.active.camera.center_on(Point { x_nm: 21_000_000, y_nm: -5_000_000 });
    h.run();
    let snapshot = h.state().arrangement_snapshot().unwrap();
    let storage = h.state().arrangements.storage_text().unwrap();
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let mut fresh = PcbApp { arrangements: Arrangements::from_storage(Some(storage)), ..PcbApp::default() };
    fresh.files.open_path_for_test(&path.join("project.json"), fresh.session.revision());
    let mut reopened =
        Harness::builder().with_size(egui::vec2(1400., 900.)).with_max_steps(30).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), fresh);
    reopened.run();
    assert_eq!(reopened.state().arrangements.tabs().len(), 2);
    assert_eq!(reopened.state().arrangement_snapshot().unwrap(), snapshot);
    assert!(!reopened.state().files.dirty(&reopened.state().session));
    assert_eq!(encode_documents(reopened.state().session.snapshot().unwrap()).unwrap(), bytes);
}

/// Failed and cancelled saves retain the old association; Save As copies, rather than moves, UI state.
#[test]
fn save_as_and_failed_open_preserve_arrangement_records() {
    let mut h = harness();
    let dir = tempfile::tempdir().unwrap();
    save(&mut h, &dir.path().join("original"), false);
    let old_key = h.state().arrangements.key.clone();
    let id = h.state().arrangements.active();
    action(&mut h, Action::Rename { id, name: "Review".into() });
    for error in [None, Some("disk unavailable")] {
        h.state_mut().save_project_file(Some(crate::project_files::SaveFormat::Folder), &egui::Context::default());
        h.state_mut().files.end_stand_in(error);
        h.run();
        assert_eq!(h.state().arrangements.key, old_key);
    }
    save(&mut h, &dir.path().join("copy"), true);
    assert_ne!(h.state().arrangements.key, old_key);
    assert_eq!(h.state().arrangements.store.projects.len(), 2);
    let before = h.state().arrangements.current.clone();
    let revision = h.state().session.revision();
    h.state_mut().files.open_path_for_test(&dir.path().join("missing"), revision);
    h.run();
    assert_eq!(h.state().arrangements.current, before);
}

/// Reusing a Save As location must not overwrite a newer or invalid user-local record.
#[test]
fn save_as_preserves_unsupported_destination_arrangements() {
    for newer in [true, false] {
        let mut h = harness();
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("destination");
        save(&mut h, &destination, false);
        let destination_key = h.state().arrangements.key.clone().unwrap();
        let mut unsupported = h.state().arrangements.store.projects[&destination_key].clone();
        if newer {
            unsupported["version"] = json!(999);
        } else {
            unsupported["arrangements"][0]["snapshot"]["hosts"][0]["focused"] = json!(999);
        }
        save(&mut h, &dir.path().join("source"), true);
        let source_key = h.state().arrangements.key.clone().unwrap();
        h.state_mut().arrangements.store.projects.insert(destination_key.clone(), unsupported.clone());
        // The project folder may be removed independently of its retained local settings.
        std::fs::remove_dir_all(&destination).unwrap();
        let id = h.state().arrangements.active();
        action(&mut h, Action::Rename { id, name: "Current setup".into() });
        let source_record = h.state().arrangements.store.projects[&source_key].clone();
        let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        save(&mut h, &destination, true);
        assert_eq!(h.state().arrangements.key.as_ref(), Some(&destination_key));
        assert!(h.state().arrangements.protected_record);
        assert!(h.state().message.as_ref().is_some_and(|message| message.contains("destination's saved arrangements")));
        action(&mut h, Action::Rename { id, name: "Session-only setup".into() });
        let persisted: Value = serde_json::from_str(&h.state().arrangements.storage_text().unwrap()).unwrap();
        assert_eq!(persisted["projects"][&destination_key], unsupported);
        assert_eq!(persisted["projects"][&source_key], source_record);
        assert_eq!(h.state().arrangements.tabs(), vec![(id, "Session-only setup".into())]);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
        assert!(!h.state().files.dirty(&h.state().session));
    }
}

/// Unsupported records remain byte-equivalent as JSON values while the project still opens.
#[test]
fn invalid_newer_and_duplicate_placements_do_not_replace_saved_state() {
    let mut h = harness();
    let dir = tempfile::tempdir().unwrap();
    save(&mut h, &dir.path().join("project"), false);
    let key = h.state().arrangements.key.clone().unwrap();
    let original = h.state().arrangements.store.projects[&key].clone();
    for mutation in [0, 1, 2, 3] {
        let mut bad = original.clone();
        match mutation {
            0 => bad["version"] = json!(999),
            1 => bad["arrangements"][0]["snapshot"]["hosts"][0]["focused"] = json!(999),
            2 => bad["arrangements"][0]["snapshot"]["hosts"][0]["parked"] = json!([0]),
            _ => bad["arrangements"][0]["snapshot"]["views"][0]["target"]["Sheet"]["future_target_field"] = json!("preserve"),
        }
        let text = json!({"version":1,"projects":{key.clone():bad.clone()}}).to_string();
        let mut app = PcbApp { arrangements: Arrangements::from_storage(Some(text)), ..PcbApp::default() };
        app.files.open_path_for_test(&dir.path().join("project/project.json"), 0);
        let mut fresh = Harness::builder().with_size(egui::vec2(1000., 700.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        fresh.run();
        assert!(fresh.state().session.project().is_some());
        assert!(fresh.state().arrangements.protected_record);
        assert_eq!(fresh.state().arrangements.store.projects[&key], bad);
    }
    assert!(Arrangements::from_storage(Some("{bad json".into())).storage_text().is_none());
    assert!(Arrangements::from_storage(Some(json!({"version":999,"projects":{}}).to_string())).storage_text().is_none());
}

/// A missing board is retained as an unavailable view, never substituted with the current board.
#[test]
fn missing_target_is_not_rebound_and_can_be_explicitly_replaced() {
    let mut h = harness();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    let state = h.state().arrangement_snapshot().unwrap();
    let mut value = serde_json::to_value(&state).unwrap();
    value["views"][state.hosts[0].focused]["target"]["Board"]["board"] = json!("00000000-0000-4000-8000-000000000099");
    let state: Snapshot = serde_json::from_value(value).unwrap();
    assert!(h.state_mut().restore_arrangement(&state, &egui::Context::default()));
    h.run();
    assert!(h.state().views.active.unavailable());
    assert!(h.state().views.active.input(&h.state().session).is_none());
    h.get_by_label("This document is unavailable. Choose a workspace to replace this view.");
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    assert!(!h.state().views.active.unavailable());
    assert_eq!(h.state().views.active.workspace, Workspace::Board);
}

/// Browser navigation belongs to the focused pane, even when another pane shows that sheet.
#[test]
fn browser_sheet_switches_the_pane_without_adding_tabs_or_changing_arrangements() {
    let mut h = harness();
    let original = h.state().views.active.id();
    let arrangement = h.state().arrangements.active();
    let revision = h.state().session.revision();
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click(&mut h, "Choose workspace");
    click(&mut h, "Open PCB Layout beside current view");
    let companion = h.state().views.hosts[&h.state().views.main].layout.views()[1];
    let companion_camera = h.state().views.view(companion).unwrap().camera.saved_state();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    let board = h.state().views.active.id();
    assert_ne!(board, original);
    assert_ne!(board, companion);
    click(&mut h, "Choose workspace");
    click(&mut h, "Schematic");
    assert_eq!(h.state().views.active.id(), original);
    assert_eq!(h.state().arrangements.active(), arrangement);
    let group = h.state().views.hosts[&h.state().views.main].layout.group(original).unwrap().views();
    assert_eq!(group, vec![original, board]);
    assert_eq!(h.state().views.view(companion).unwrap().camera.saved_state(), companion_camera);
    crate::tests::hover_focused_header(&mut h);
    assert_eq!(h.query_all_by_label("Close view Arrangement test › Main").count(), 1);
    assert_eq!(h.query_all_by_label("Close view Arrangement test › Board").count(), 1);
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
    // The picker returns to the existing camera without exposing cached documents as tabs.
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    assert_eq!(h.state().views.active.id(), board);
    assert!(h.query_by_label("Close view Arrangement test › Main").is_none());
    crate::tests::hover_focused_header(&mut h);
    assert_eq!(h.query_all_by_label("Close view Arrangement test › Board").count(), 2);
    click(&mut h, "Choose workspace");
    click(&mut h, "Schematic");
    assert_eq!(h.state().views.hosts[&h.state().views.main].layout.group(original).unwrap().views(), group);
}

/// Single views have no document strip after workspace changes. Split headers address whole
/// panes, including cached navigation, so closing or detaching never uncovers a hidden document.
#[test]
fn workspace_switches_keep_single_views_clear_and_split_actions_address_whole_panes() {
    let mut h = harness();
    let sheet = h.state().views.active.id();
    let canvas_top = h.get_by_label("Schematic canvas").rect().top();
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    let board = h.state().views.active.id();
    assert!(h.query_by_label("Close view Arrangement test › Main").is_none());
    assert!(h.query_by_label("Close view Arrangement test › Board").is_none());
    assert_eq!(h.get_by_label("PCB canvas").rect().top(), canvas_top);
    click(&mut h, "Choose workspace");
    click(&mut h, "Schematic");
    assert_eq!(h.get_by_label("Schematic canvas").rect().top(), canvas_top);
    assert!(h.query_by_label("Close view Arrangement test › Main").is_none());
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    click(&mut h, "Choose workspace");
    click(&mut h, "Open Schematic beside current view");
    let group = h.state().views.hosts[&h.state().views.main].layout.group(board).unwrap().views();
    assert_eq!(group, vec![sheet, board]);
    let companion = h.state().views.hosts[&h.state().views.main].layout.visible_views()[1];
    crate::tests::hover_focused_header(&mut h);
    assert_eq!(h.query_all_by_label("Close view Arrangement test › Main").count(), 1);
    assert_eq!(h.query_all_by_label("Close view Arrangement test › Board").count(), 1);
    h.state_mut().split_editors(&egui::Context::default(), false);
    h.run();
    assert_eq!(h.state().views.hosts[&h.state().views.main].layout.views(), group);
    h.state_mut().split_editors(&egui::Context::default(), true);
    h.run();
    assert_eq!(h.state().views.hosts[&h.state().views.main].layout.group(board).unwrap().views(), group);
    h.state_mut().split_editors(&egui::Context::default(), false);
    h.run();
    let detached = h.state_mut().views.detach_view(board).unwrap();
    h.run();
    assert_eq!(h.state().views.hosts[&h.state().views.main].layout.views(), vec![companion]);
    assert_eq!(h.state().views.hosts[&detached].layout.views(), group);
    assert_eq!(h.state_mut().views.detach_view(board), Some(detached), "a sole detached pane stays in its window");
    assert!(h.state().arrangement_snapshot().unwrap().valid());
    h.state_mut().views.dock_view(board);
    h.run();
    assert!(!h.state().views.hosts.contains_key(&detached));
    assert_eq!(h.state().views.hosts[&h.state().views.main].layout.group(board).unwrap().views(), group);
    assert!(h.state().arrangement_snapshot().unwrap().valid());
    crate::tests::hover_focused_header(&mut h);
    click(&mut h, "Close view Arrangement test › Board");
    assert!(h.state().views.view(board).is_none());
    assert!(h.state().views.view(sheet).is_none());
    assert_eq!(h.state().views.active.id(), companion);
    assert!(!h.state().views.is_split());
    assert!(h.query_by_label("Close view Arrangement test › Main").is_none());
    assert!(h.state().arrangement_snapshot().unwrap().valid());
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
}

/// A queued arrangement intent cannot cross a project replacement or an owned modal.
#[test]
fn stale_or_modal_arrangement_intents_do_not_run() {
    let mut h = harness();
    h.state_mut().queue_arrangement(&egui::Context::default(), Action::Create { name: "Review setup".into(), start: Start::Current });
    h.state_mut().run("project.new", &json!({"name":"Replacement"}));
    h.run();
    assert_eq!(h.state().arrangements.tabs().len(), 1);
    h.state_mut().dialog = Dialog::About;
    h.state_mut().queue_arrangement(&egui::Context::default(), Action::Create { name: "Review setup".into(), start: Start::Current });
    h.run();
    assert_eq!(h.state().arrangements.tabs().len(), 1);
}

/// Oversized layouts keep the last valid saved record, report the limit once, and resume
/// checkpointing after the user closes the excess window without losing project edits.
#[test]
fn exceeding_host_limit_preserves_saved_arrangements_and_reports_once() {
    let mut h = harness();
    let dir = tempfile::tempdir().unwrap();
    save(&mut h, &dir.path().join("project"), false);
    let before = h.state().arrangements.storage_text().unwrap();
    let project = h.state().session.inspect();
    let source = h.state().views.active.id();
    let mut last = None;
    for _ in 0..16 {
        last = h.state_mut().views.open_window(source);
    }
    h.state_mut().checkpoint_arrangements();
    assert!(h.state_mut().arrangements.notice.take().unwrap().contains("limits"));
    assert_eq!(h.state().arrangements.storage_text().unwrap(), before);
    h.state_mut().checkpoint_arrangements();
    assert!(h.state().arrangements.notice.is_none());
    h.state_mut().views.close_host(last.unwrap());
    h.state_mut().checkpoint_arrangements();
    assert!(!h.state().arrangements.snapshot_limited);
    assert_ne!(h.state().arrangements.storage_text().unwrap(), before);
    assert_eq!(h.state().session.inspect(), project);
}

/// Creating and renaming use stable forms, and naming an existing setup preserves all live IDs.
#[test]
fn arrangement_forms_keep_windows_and_views_alive() {
    use egui::{Key, Modifiers};
    let mut h = harness();
    h.state_mut().integrated_titlebar = true;
    h.run();
    let view = h.state().views.active.id();
    let revision = h.state().session.revision();
    let before = h.state().arrangement_snapshot().unwrap();
    click(&mut h, "New arrangement");
    h.get_by_label("Arrangement name");
    h.get_by_label("Cancel").hover();
    h.run_steps(30);
    assert!(matches!(h.state().dialog, Dialog::Arrangement(_)));
    click(&mut h, "Cancel");
    assert_eq!(h.state().arrangements.tabs().len(), 1);
    assert_eq!(h.state().arrangement_snapshot().unwrap(), before);

    click(&mut h, "New arrangement");
    h.get_by_label("Arrangement name").type_text("Routing");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state().arrangements.tabs().len(), 2);
    has_layout(&h, "Routing");
    assert_eq!(h.state().views.active.id(), view);
    assert_eq!(h.state().arrangement_snapshot().unwrap(), before);

    active_tab_menu(&mut h);
    click(&mut h, "Rename…");
    h.get_by_label("Arrangement name").type_text("Review");
    h.run();
    // Enter commits the name; neither a native close nor a new-project shortcut may escape.
    h.key_press_modifiers(Modifiers::COMMAND, Key::Q);
    h.run();
    assert!(!h.state().windows.quit_requested);
    assert!(!h.state().close_allowed);
    h.get_by_label("Rename").click();
    h.step();
    assert!(!h.output().viewport_output.values().any(|output| output.commands.contains(&egui::ViewportCommand::Close)));
    h.run();
    has_layout(&h, "Review");
    assert_eq!(h.state().views.active.id(), view);
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().arrangement_snapshot().unwrap(), before);

    active_tab_menu(&mut h);
    click(&mut h, "Rename…");
    h.get_by_label("Arrangement name").type_text("Uncommitted");
    h.run();
    h.key_press(Key::Escape);
    h.run();
    has_layout(&h, "Review");
    assert!(matches!(h.state().dialog, Dialog::None));
}

/// Invalid and duplicate names stay editable; removal needs an explicit confirmation.
#[test]
fn arrangement_form_validation_and_removal_preserve_cancelled_work() {
    use egui::{Key, Modifiers};
    let mut h = harness();
    let original = h.state().arrangements.active();
    click(&mut h, "New arrangement");
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.key_press(Key::Backspace);
    h.run();
    click(&mut h, "Create");
    h.get_by_label("Use a name of 1–80 characters on one line.");
    h.get_by_label("Arrangement name").type_text("Views");
    h.run();
    click(&mut h, "Create");
    h.get_by_label("An arrangement already uses that name.");
    click(&mut h, "Cancel");
    assert_eq!(h.state().arrangements.tabs().len(), 1);

    active_tab_menu(&mut h);
    click(&mut h, "Duplicate…");
    click(&mut h, "Create");
    has_layout(&h, "Views copy");
    let target = h.state().arrangements.active();
    assert_ne!(target, original);
    let before = h.state().arrangement_snapshot().unwrap();
    active_tab_menu(&mut h);
    click(&mut h, "Delete…");
    click(&mut h, "Cancel");
    assert_eq!(h.state().arrangements.tabs().iter().map(|(id, _)| *id).collect::<Vec<_>>(), vec![original, target]);
    assert_eq!(h.state().arrangement_snapshot().unwrap(), before);
    active_tab_menu(&mut h);
    click(&mut h, "Delete…");
    click(&mut h, "Delete");
    assert!(!h.state().arrangements.tabs().iter().any(|(id, _)| *id == target));
    assert_eq!(h.state().arrangements.tabs().iter().map(|(id, _)| *id).collect::<Vec<_>>(), vec![original]);
    assert_eq!(h.state().arrangements.active(), original);
}

/// A deliberately single-view setup can be created without losing the original split layout.
#[test]
fn new_single_view_arrangement_keeps_the_previous_setup() {
    let mut h = harness();
    click(&mut h, "Choose workspace");
    click(&mut h, "Open PCB Layout beside current view");
    let before = h.state().arrangement_snapshot().unwrap();
    click(&mut h, "New arrangement");
    click(&mut h, "Single view in one window");
    click(&mut h, "Create");
    assert!(!h.state().views.is_split());
    click(&mut h, "Arrangement Views");
    assert_eq!(h.state().arrangement_snapshot().unwrap(), before);
}

/// Compact title bars keep the plus reachable and tab context menus clear of native controls.
#[test]
fn compact_arrangement_controls_stay_reachable() {
    let mut h = harness();
    h.state_mut().integrated_titlebar = true;
    action(&mut h, Action::Create { name: "A deliberately long arrangement name for board review".into(), start: Start::Current });
    for width in [640.0, 760.0, 1280.0] {
        h.set_size(egui::vec2(width, 600.0));
        h.run();
        assert!(h.query_by_label("Arrangement options").is_none());
        assert!(h.query_by_label("New arrangement").is_none());
        assert!(h.get_by_label("Close window").rect().right() <= width);
        active_tab_menu(&mut h);
        click(&mut h, "Rename…");
        h.get_by_label("Arrangement name");
        click(&mut h, "Cancel");
        click(&mut h, "New arrangement");
        click(&mut h, "Cancel");
    }
}

/// Layout submenus address inactive layouts without activating them; duplication uses their own setup.
#[test]
fn inactive_tab_context_actions_preserve_the_working_arrangement() {
    let mut h = harness();
    let target = h.state().arrangements.active();
    let design = h.state().arrangement_snapshot().unwrap();
    action(&mut h, Action::Create { name: "Review".into(), start: Start::Current });
    click(&mut h, "Choose workspace");
    click(&mut h, "Open PCB Layout beside current view");
    let review = h.state().arrangement_snapshot().unwrap();
    let active = h.state().arrangements.active();
    let view = h.state().views.active.id();
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();

    layout_menu(&mut h, "Views");
    assert_eq!(h.state().arrangements.active(), active);
    click(&mut h, "Rename…");
    h.get_by_label("Arrangement name").type_text("Capture");
    h.run();
    click(&mut h, "Rename");
    has_layout(&h, "Capture");
    assert_eq!(h.state().arrangements.active(), active);
    assert_eq!(h.state().views.active.id(), view);
    assert_eq!(h.state().arrangement_snapshot().unwrap(), review);

    layout_menu(&mut h, "Capture");
    click(&mut h, "Duplicate…");
    click(&mut h, "Create");
    has_layout(&h, "Capture copy");
    assert_eq!(h.state().arrangement_snapshot().unwrap(), design);
    click(&mut h, "Arrangement Review");
    assert_eq!(h.state().arrangement_snapshot().unwrap(), review);
    let view = h.state().views.active.id();
    let expected: Vec<_> = h.state().arrangements.tabs().iter().filter(|(id, _)| *id != target).map(|(id, _)| *id).collect();
    layout_menu(&mut h, "Capture");
    click(&mut h, "Delete…");
    click(&mut h, "Delete");
    assert!(!h.state().arrangements.tabs().iter().any(|(id, _)| *id == target));
    assert_eq!(h.state().arrangements.tabs().iter().map(|(id, _)| *id).collect::<Vec<_>>(), expected);
    assert_eq!(h.state().arrangements.active(), active);
    assert_eq!(h.state().views.active.id(), view);
    assert_eq!(h.state().arrangement_snapshot().unwrap(), review);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
}

/// Arrangement window commands take the tab strip's path: create, rename, switch and delete by
/// ID, with each refusal naming its reason before anything changes and the project untouched.
#[test]
#[allow(clippy::unwrap_used)]
fn arrangement_window_commands_follow_the_tabs() {
    let mut h = harness();
    let ctx = h.ctx.clone();
    let revision = h.state().session.revision();
    let run = |h: &mut Harness<'_, PcbApp>, id: &str, params: serde_json::Value| {
        let result = h.state_mut().run_window_command(&ctx, id, &params);
        h.run();
        result
    };
    let inspected = |h: &Harness<'_, PcbApp>| crate::window_commands::inspect_editor(h.state())["arrangements"].clone();
    let first = h.state().arrangements.active();
    assert_eq!(inspected(&h), json!({"active": first, "tabs": [{"id": first, "name": "Views"}]}));
    assert!(run(&mut h, "arrangement.delete", json!({"arrangement": first})).unwrap_err().contains("only arrangement"));
    assert!(run(&mut h, "arrangement.create", json!({"name": "views"})).unwrap_err().contains("already uses that name"));
    assert!(run(&mut h, "arrangement.create", json!({"name": " "})).unwrap_err().contains("1–80 characters"));
    assert!(run(&mut h, "arrangement.select", json!({"arrangement": 99})).unwrap_err().contains("no arrangement 99"));

    let view = h.state().views.active.id().0;
    run(&mut h, "view.set_workspace", json!({"view": view, "workspace": "board", "placement": "beside"})).unwrap();
    let split = h.state().arrangement_snapshot().unwrap();
    run(&mut h, "arrangement.create", json!({"name": "Focus", "single_view": true})).unwrap();
    let focus = h.state().arrangements.active();
    assert_ne!(focus, first);
    assert!(!h.state().views.is_split(), "a single-view arrangement shows only the focused view");
    let copy = json!({"name": "Both", "single_view": true, "copy_of": first});
    assert!(run(&mut h, "arrangement.create", copy).unwrap_err().contains("not both"));

    run(&mut h, "arrangement.select", json!({"arrangement": first})).unwrap();
    assert_eq!(h.state().arrangements.active(), first);
    assert_eq!(h.state().arrangement_snapshot().unwrap(), split, "the first arrangement's views come back");
    run(&mut h, "arrangement.rename", json!({"arrangement": focus, "name": "Board only"})).unwrap();
    assert_eq!(inspected(&h)["tabs"][1], json!({"id": focus, "name": "Board only"}));
    assert_eq!(h.state().arrangement_snapshot().unwrap(), split, "renaming another tab keeps the views");
    run(&mut h, "arrangement.delete", json!({"arrangement": first})).unwrap();
    assert_eq!(inspected(&h), json!({"active": focus, "tabs": [{"id": focus, "name": "Board only"}]}));
    assert_eq!(h.state().session.revision(), revision);
}

/// Legacy View=1 and the additional tab slots survive the actual arrangement restore path.
#[test]
fn saved_ribbon_tabs_keep_the_legacy_view_slot() {
    let mut h = harness();
    for (name, slot) in [("View", 1), ("Analyze", 2), ("Libraries", 3), ("Sheets", 4)] {
        crate::tests::click_tab(&mut h, name);
        let saved = h.state().arrangement_snapshot().unwrap();
        assert_eq!(saved.hosts[0].panels.ribbon, slot);
        let decoded: Snapshot = serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
        assert!(decoded.valid());
        click(&mut h, "Capture");
        assert!(h.state_mut().restore_arrangement(&decoded, &egui::Context::default()));
        h.run();
        assert_eq!(h.state().ribbon_tab, slot);
        assert_eq!(h.state().arrangement_snapshot().unwrap(), saved);
    }
    let mut invalid = h.state().arrangement_snapshot().unwrap();
    invalid.hosts[0].panels.ribbon = 8;
    assert!(!invalid.valid());
}

/// The new PCB task slots survive serialization and arrangement restore; switching to
/// schematic from a PCB-only tab falls back to Capture without changing the project.
#[test]
fn pcb_task_tabs_restore_and_fall_back_in_other_workspaces() {
    let mut h = harness();
    h.state_mut().start_new_project_in(Workspace::Board);
    h.run();
    let before = h.state().session.snapshot().unwrap();
    for (name, slot) in [("Draw", 7), ("Analyze", 2), ("Manufacture", 6), ("Libraries", 3), ("View", 1)] {
        crate::tests::click_tab(&mut h, name);
        let saved = h.state().arrangement_snapshot().unwrap();
        assert_eq!(saved.hosts[0].panels.ribbon, slot);
        let decoded: Snapshot = serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
        assert!(decoded.valid());
        click(&mut h, "Layout");
        let ctx = h.ctx.clone();
        assert!(h.state_mut().restore_arrangement(&decoded, &ctx));
        h.run();
        assert_eq!(h.state().ribbon_tab, slot);
        assert_eq!(h.state().arrangement_snapshot().unwrap(), saved);
    }
    click(&mut h, "Draw");
    click(&mut h, "Choose workspace");
    click(&mut h, "Schematic");
    assert_eq!(h.state().ribbon_tab, 0);
    h.get_by_label("Clipboard menu");
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// UI/live arrangement changes and already queued actions cannot erase independent definition panes.
#[test]
fn library_panes_refuse_arrangement_actions_without_losing_navigation() {
    let mut h = harness();
    action(&mut h, Action::Create { name: "Other".into(), start: Start::Current });
    let ctx = h.ctx.clone();
    let tabs = h.state().arrangements.tabs();
    let active = h.state().arrangements.active();
    h.state_mut().views.active.camera.center_on(Point { x_nm: 25_400_000, y_nm: 12_700_000 });
    let center = h.state().views.active.camera.center();
    h.state_mut().queue_arrangement(&ctx, Action::Select(tabs[0].0));
    h.state_mut().new_library_item(pcbcraft_engine::authoring::Kind::Symbol);
    let document = h.state().views.active.definition;
    h.state_mut().finish_arrangement_action(&ctx);
    assert_eq!(h.state().views.active.definition, document);
    for (command, params) in [
        ("arrangement.select", json!({"arrangement":tabs[0].0})),
        ("arrangement.create", json!({"name":"New"})),
        ("arrangement.rename", json!({"arrangement":active,"name":"Renamed"})),
        ("arrangement.delete", json!({"arrangement":active})),
    ] {
        assert!(h.state_mut().run_window_command(&ctx, command, &params).unwrap_err().contains("Return library editor panes"));
    }
    h.state_mut().arrangement_intent(&ctx, pcbcraft_chrome::arrangements::Intent::New);
    assert!(matches!(h.state().dialog, Dialog::None));
    h.state_mut().queue_arrangement(&ctx, Action::Remove(active));
    assert!(h.state().arrangements.pending.is_none());
    assert_eq!(h.state().arrangements.tabs(), tabs);
    assert_eq!(h.state().arrangements.active(), active);
    h.state_mut().run_window_command(&ctx, "app.set_workspace", &json!({"workspace":"schematic"})).unwrap();
    h.run();
    assert_eq!(h.state().views.active.camera.center(), center);
    assert_eq!(h.state().arrangements.tabs(), tabs);
}

/// Project adoption while a library pane is open binds arrangements immediately and never
/// restores a saved layout later merely because the user leaves the definition workspace.
#[test]
fn project_open_with_library_panes_does_not_defer_layout_restoration() {
    let mut h = harness();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("project");
    save(&mut h, &path, false);
    let ctx = h.ctx.clone();
    h.state_mut().new_library_item(pcbcraft_engine::authoring::Kind::Footprint);
    h.run();
    let view = h.state().views.active.id();
    let document = h.state().views.active.definition;
    let revision = h.state().session.revision();
    h.state_mut().files.open_path_for_test(&path.join("project.json"), revision);
    h.run();
    assert_eq!(h.state().views.view(view).unwrap().definition, document);
    assert_eq!(h.state().arrangements.opening, h.state().session.history_root_revision());
    h.state_mut().run_window_command(&ctx, "app.set_workspace", &json!({"workspace":"schematic"})).unwrap();
    h.run();
    assert_eq!(h.state().views.active.id(), view);
    assert!(h.state().views.active.input(&h.state().session).is_some());
}

/// A user-supplied layout name may match a menu action without sharing its widget identity.
#[test]
fn layout_names_do_not_collide_with_menu_actions() {
    let mut h = harness();
    let before = h.state().session.inspect();
    action(&mut h, Action::Create { name: "New arrangement".into(), start: Start::Current });
    click(&mut h, "File");
    h.get_by_label("Layouts").hover();
    h.run();
    let layout = h.get_by_role_and_label(egui::Role::RadioButton, "New arrangement");
    let create = h.get_by_role_and_label(egui::Role::Button, "New arrangement");
    assert_ne!(layout.rect(), create.rect());
    layout.hover();
    h.run();
    click(&mut h, "Rename…");
    h.get_by_label("Arrangement name").type_text("Named layout");
    h.run();
    click(&mut h, "Rename");
    has_layout(&h, "Named layout");
    assert_eq!(h.state().session.inspect(), before);
}

/// A short viewport can scroll to and activate its last saved layout and create another one.
#[test]
fn large_layout_menu_keeps_last_layout_and_new_action_reachable() {
    for theme in [crate::ThemeChoice::Dark, crate::ThemeChoice::Light] {
        let mut h = harness();
        h.state_mut().preferences.theme = theme;
        h.state_mut().integrated_titlebar = true;
        let first = h.state().arrangements.active();
        for index in 1..24 {
            action(&mut h, Action::Create { name: format!("Saved layout {index:02}"), start: Start::Current });
        }
        let last = h.state().arrangements.active();
        action(&mut h, Action::Select(first));
        h.set_size(egui::vec2(640., 600.));
        h.run();
        let before = h.state().session.inspect();
        click(&mut h, "File");
        if !crate::tests::fully_visible(&h, "Layouts") {
            h.get_by_label("Layouts").scroll_to_me();
            h.run();
        }
        h.get_by_label("Layouts").hover();
        h.run();
        h.get_by_role_and_label(egui::Role::RadioButton, "Saved layout 23").scroll_to_me();
        h.run();
        assert!(crate::tests::fully_visible(&h, "Saved layout 23"));
        assert!(h.get_by_label("Saved layout 23").rect().width() <= h.get_by_label("New Project").rect().width() + 1.);
        h.get_by_role_and_label(egui::Role::RadioButton, "Saved layout 23").hover();
        h.run();
        click(&mut h, "Activate");
        assert_eq!(h.state().arrangements.active(), last);
        click(&mut h, "File");
        if !crate::tests::fully_visible(&h, "Layouts") {
            h.get_by_label("Layouts").scroll_to_me();
            h.run();
        }
        h.get_by_label("Layouts").hover();
        h.run();
        h.get_by_label("New arrangement").scroll_to_me();
        h.run();
        assert!(crate::tests::fully_visible(&h, "New arrangement"));
        click(&mut h, "New arrangement");
        h.get_by_label("Arrangement name");
        click(&mut h, "Cancel");
        assert_eq!(h.state().arrangements.tabs().len(), 24);
        assert_eq!(h.state().session.inspect(), before);
    }
}

#[test]
fn invalid_project_entry_recovers_earlier_layout_without_overwriting_it() {
    let mut h = harness();
    let dir = tempfile::tempdir().unwrap();
    save(&mut h, &dir.path().join("recover"), false);
    let id = h.state().arrangements.active();
    action(&mut h, Action::Rename { id, name: "Earlier setup".into() });
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let key = app.arrangements.key.clone().unwrap();
    app.arrangements.legacy = app.arrangements.storage_text();
    let rejected = json!({"version":999});
    app.arrangements.store.projects.insert(key.clone(), rejected.clone());
    app.arrangements.release_project();
    app.sync_arrangements(&ctx);
    assert!(app.arrangements.protected_record);
    assert_eq!(app.arrangements.tabs(), vec![(id, "Earlier setup".to_owned())]);
    app.checkpoint_arrangements();
    assert_eq!(app.arrangements.store.projects[&key], rejected);
}
