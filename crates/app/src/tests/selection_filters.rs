//! Filter changes must govern every selection path without becoming document edits.
use super::*;
use crate::{
    editor_view::{ViewId, Workspace},
    selection_filters::Filters,
};
use pcbcraft_engine::{
    DRAW_WIRE,
    persistence::encode_documents,
    schematic::{GRID_NM, Point},
    selection::Selection,
};

/// The production startup path shows filters by default; coordinate-test fixtures opt out explicitly.
#[test]
fn a_new_project_shows_the_selection_filter_card_by_default() {
    let mut h = startup_harness();
    new_project_tile(&h).click();
    h.run();
    h.get_by_label("Collapse Selection filters");
    assert!(h.state().views.active.filters_open);
    assert_eq!(h.state().views.active.filters, Filters::default());
}

/// An original symbol and a distant wire keep selection tests independent of contact shortcuts.
fn fixture() -> Harness<'static, PcbApp> {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().views.active.filters_open = true;
    resistor_at_origin(&mut h);
    h.state_mut().browser.open = false;
    let revision = h.state().session.revision();
    h.state_mut().run(
        DRAW_WIRE,
        &json!({"from":{"x_nm":-10*GRID_NM,"y_nm":10*GRID_NM},"to":{"x_nm":10*GRID_NM,"y_nm":10*GRID_NM},"bends":[],"expected_revision":revision}),
    );
    h.run();
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    h
}

/// Use the current pane transform, since Fit accounts for the new filter card.
fn at(h: &Harness<'_, PcbApp>, x: i64, y: i64) -> egui::Pos2 {
    let label = if h.state().views.active.workspace == Workspace::Board { "PCB canvas" } else { "Schematic canvas" };
    h.state().views.active.camera.screen(Point { x_nm: x * GRID_NM, y_nm: y * GRID_NM }, h.get_by_label(label).rect())
}

/// The snapshot includes saved bytes, revision, dirty state and both directions of history.
#[derive(Debug, PartialEq)]
struct DocumentState {
    bytes: Vec<(String, Vec<u8>)>,
    revision: u64,
    dirty: bool,
    undo: bool,
    redo: bool,
}

/// Capture document state independently of any current view or selection.
fn document(h: &Harness<'_, PcbApp>) -> DocumentState {
    let app = h.state();
    DocumentState {
        bytes: encode_documents(app.session.snapshot().unwrap()).unwrap().into_iter().collect(),
        revision: app.session.revision(),
        dirty: app.files.dirty(&app.session),
        undo: app.session.available("edit.undo"),
        redo: app.session.available("edit.redo"),
    }
}

/// Select All includes every supported category, obeys view filters and leaves saved bytes,
/// revision, dirty state and both directions of document history untouched.
#[test]
fn select_all_shortcut_selects_mixed_schematic_items_through_filters() {
    for modifiers in [Modifiers::COMMAND, Modifiers { ctrl: true, command: true, ..Modifiers::NONE }] {
        let mut h = fixture();
        let part = h.state().session.project().unwrap().symbols()[0].component_id();
        let revision = h.state().session.revision();
        h.state_mut().run("schematic.set_no_connect", &json!({"target":{"part":part,"terminal":"1"},"marked":true,"expected_revision":revision}));
        let revision = h.state().session.revision();
        h.state_mut()
            .run("schematic.place_net_label", &json!({"name":"SENSE","style":"local","x_nm":0,"y_nm":10*GRID_NM,"expected_revision":revision}));
        h.run();
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
        let before = document(&h);
        h.key_press_modifiers(modifiers, Key::A);
        h.run();
        let selection = &h.state().views.active.schematic.selection;
        assert_eq!((selection.symbols.len(), selection.wires.len(), selection.net_labels.len(), selection.no_connects.len()), (1, 1, 1, 1));
        assert!(!h.state().parts.open);
        let view = h.state().views.active.id();
        h.state_mut().set_selection_filters(view, &json!({"symbols":false,"labels":false,"no_connects":false})).unwrap();
        h.key_press_modifiers(modifiers, Key::A);
        h.run();
        let selection = &h.state().views.active.schematic.selection;
        assert_eq!((selection.symbols.len(), selection.wires.len(), selection.net_labels.len(), selection.no_connects.len()), (0, 1, 0, 0));
        assert_eq!(document(&h), before);
    }
}

/// Select All takes buses and bus entries into the shared selection (#1901), the Wires filter
/// governs them as it governs wires, and Delete removes them with everything else in one undo step.
#[test]
fn select_all_includes_buses_and_entries() {
    let mut h = fixture();
    let g = GRID_NM;
    let revision = h.state().session.revision();
    h.state_mut()
        .run(pcbcraft_engine::buses::DRAW, &json!({"points":[{"x_nm":-20*g,"y_nm":-20*g},{"x_nm":20*g,"y_nm":-20*g}],"expected_revision":revision}));
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::buses::PLACE_ENTRY, &json!({"x_nm":0,"y_nm":-20*g,"direction":"down_right","expected_revision":revision}));
    h.run();
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    h.state_mut().select_all_schematic();
    let selection = &h.state().views.active.schematic.selection;
    assert_eq!((selection.buses.len(), selection.bus_entries.len()), (1, 1));
    assert_eq!(h.state().views.active.schematic.selected_bus(), None);
    let view = h.state().views.active.id();
    h.state_mut().set_selection_filters(view, &json!({"wires":false})).unwrap();
    let selection = &h.state().views.active.schematic.selection;
    assert!(selection.buses.is_empty() && selection.bus_entries.is_empty() && selection.wires.is_empty());
    h.state_mut().set_selection_filters(view, &json!({"wires":true})).unwrap();
    h.state_mut().select_all_schematic();
    h.state_mut().delete_selection();
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    let project = h.state().session.project().unwrap();
    assert!(project.buses().is_empty() && project.bus_entries().is_empty() && project.wires().is_empty());
    h.state_mut().run("edit.undo", &json!({}));
    let project = h.state().session.project().unwrap();
    assert_eq!((project.buses().len(), project.bus_entries().len(), project.wires().len()), (1, 1, 1));
}

/// Text fields, dialogs and active canvas gestures keep their input; Select All must not
/// replace a partial selection or publish the property draft while those owners are active.
#[test]
fn select_all_shortcut_respects_text_dialog_and_drawing_ownership() {
    let mut h = fixture();
    let symbol = h.state().session.project().unwrap().symbols()[0].id();
    h.state_mut().select(Selection::one_symbol(symbol));
    h.state_mut().properties_open = true;
    h.run();
    let selection = h.state().views.active.schematic.selection.clone();
    let before = document(&h);
    click(&mut h, "Value");
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.get_by_label("Value").type_text("22k");
    h.run();
    assert_eq!(h.get_by_label("Value").value().as_deref(), Some("22k"));
    assert_eq!(h.state().views.active.schematic.selection, selection);
    assert_eq!(document(&h), before);
    click(&mut h, "Reset changes");
    click(&mut h, "Preferences");
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run();
    assert_eq!(h.state().views.active.schematic.selection, selection);
    click(&mut h, "OK");
    h.key_press(Key::W);
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run();
    assert_eq!(h.state().views.active.schematic.selection, selection);
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Wire { start: None, .. })));
    assert_eq!(document(&h), before);
}

/// The menu advertises the platform shortcut without clipping, and both activation paths
/// produce the same selection in normal/compact dark/light layouts.
#[test]
fn select_all_menu_and_shortcut_match_in_both_themes_and_widths() {
    for (width, dark) in [(1400., true), (1400., false), (760., true), (760., false)] {
        let mut h = fixture();
        h.set_size(egui::vec2(width, 900.));
        h.state_mut().preferences.theme = if dark { ThemeChoice::Dark } else { ThemeChoice::Light };
        h.run();
        let before = document(&h);
        let at = h.get_by_label("Schematic canvas").rect().left_top() + egui::vec2(40., 40.);
        h.hover_at(at);
        h.run();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
            h.run();
        }
        let row = h.get_by_label("Select all").rect();
        assert!(h.ctx.content_rect().contains_rect(row));
        assert!(row.width() < 300.);
        let key = h.state().keymap.display_or_empty(crate::keymap::EDIT_SELECT_ALL);
        assert!(h.output().shapes.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::Text(text) if text.galley.job.text == key)));
        click(&mut h, "Select all");
        let selected = h.state().views.active.schematic.selection.clone();
        assert_eq!((selected.symbols.len(), selected.wires.len()), (1, 1));
        h.key_press(Key::Escape);
        h.run();
        assert!(h.state().views.active.schematic.selection.is_empty());
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.run();
        assert_eq!(h.state().views.active.schematic.selection, selected);
        assert_eq!(document(&h), before);
    }
}

/// A full canvas box selects only enabled categories; disabled symbols cannot be moved by hover M.
#[test]
fn checkbox_filters_click_box_and_hover_shortcuts_without_changing_the_document() {
    let mut h = fixture();
    let before = document(&h);
    click(&mut h, "Select symbols");
    assert!(!h.state().views.active.filters.symbols);
    let origin = at(&h, 0, 0);
    click_canvas_at(&mut h, origin);
    assert!(h.state().views.active.schematic.selection.is_empty());
    h.hover_at(origin);
    h.key_press(Key::M);
    h.run();
    assert!(h.state().views.active.schematic.tool.is_none());
    let from = at(&h, -15, -5);
    let to = at(&h, 15, 15);
    h.drag_at(from);
    h.run();
    h.hover_at(to);
    h.run();
    h.drop_at(to);
    h.run();
    assert_eq!(h.state().views.active.schematic.selection.wires.len(), 1);
    assert!(h.state().views.active.schematic.selection.symbols.is_empty());
    click(&mut h, "Select wires");
    assert!(h.state().views.active.schematic.selection.is_empty());
    let wire = at(&h, 0, 10);
    click_canvas_at(&mut h, wire);
    assert!(h.state().views.active.schematic.selected_leg.is_none());
    assert!(h.state().views.active.schematic.selection.is_empty());
    click(&mut h, "Reset");
    assert_eq!(h.state().views.active.filters, Filters { pins: true, ..Filters::default() });
    click(&mut h, "All items");
    assert!(
        !h.state().views.active.filters.symbols
            && !h.state().views.active.filters.wires
            && !h.state().views.active.filters.labels
            && !h.state().views.active.filters.sheets
    );
    click(&mut h, "All items");
    assert_eq!(h.state().views.active.filters, Filters { pins: true, ..Filters::default() });
    assert_eq!(document(&h), before);
    assert!(!h.get_by_label("Select pins").accesskit_node().is_disabled());
}

/// Disabling a category invalidates an existing move and clears its destructive edit selection.
#[test]
fn disabling_a_category_cancels_captured_input_before_its_release() {
    let mut h = fixture();
    let before = document(&h);
    let origin = at(&h, 0, 0);
    h.hover_at(origin);
    h.key_press(Key::M);
    h.run();
    assert!(h.state().views.active.schematic.tool.is_some());
    let id = h.state().views.active.id();
    h.state_mut().set_selection_filters(id, &json!({"symbols":false})).unwrap();
    let destination = at(&h, 20, 0);
    click_canvas_at(&mut h, destination);
    h.key_press(Key::Delete);
    h.run();
    assert!(h.state().views.active.schematic.tool.is_none());
    assert!(h.state().views.active.schematic.selection.is_empty());
    assert_eq!(document(&h), before);
}

/// Forking, detach/dock and serialized local arrangements preserve policy with fresh input authority.
#[test]
fn filters_follow_the_view_and_restore_from_local_arrangements() {
    let mut h = fixture();
    let id = h.state().views.active.id();
    h.state_mut().set_selection_filters(id, &json!({"symbols":false,"collapsed":true})).unwrap();
    let state = h.state().views.active.saved_state(&h.state().session).unwrap();
    let json = serde_json::to_value(&state).unwrap();
    let restored: crate::editor_view::ViewState = serde_json::from_value(json.clone()).unwrap();
    let view = EditorView::from_state(ViewId(900), &restored, &h.state().session);
    assert!(!view.filters.symbols && view.filters_collapsed);
    let fork = h.state_mut().views.active.fork(ViewId(901));
    assert_eq!(fork.filters, view.filters);
    let app = h.state_mut();
    app.views.switch_workspace(id, Workspace::Board, &app.session);
    app.set_selection_filters(id, &json!({"footprints":false})).unwrap();
    let default = serde_json::to_value(app.views.active.saved_state(&app.session).unwrap()).unwrap();
    assert_eq!(default["filters"]["include_locked"], true);
    app.set_selection_filters(id, &json!({"include_locked":false})).unwrap();
    let current = serde_json::to_value(app.views.active.saved_state(&app.session).unwrap()).unwrap();
    assert_eq!(current["filters"]["include_locked"], false);
    let restored = serde_json::from_value(current.clone()).unwrap();
    assert!(!EditorView::from_state(ViewId(903), &restored, &app.session).filters.include_locked);
    let mut legacy = current;
    legacy["filters"].as_object_mut().unwrap().remove("include_locked");
    let restored = serde_json::from_value(legacy).unwrap();
    assert!(EditorView::from_state(ViewId(904), &restored, &app.session).filters.include_locked);
    let other = app.views.open_beside(id).unwrap();
    app.set_selection_filters(other, &json!({"include_locked":true})).unwrap();
    assert!(!app.views.view(id).unwrap().filters.include_locked);
    assert!(app.views.view(other).unwrap().filters.include_locked);
    app.views.close_view(other);
    app.views.switch_workspace(id, Workspace::Schematic, &app.session);
    assert!(!app.views.active.filters.symbols && !app.views.active.filters.footprints && app.views.active.filters_collapsed);
    app.views.active.bind_opened_project(&app.session);
    assert!(!app.views.active.filters.symbols && !app.views.active.filters.footprints);
    let child = h.state_mut().views.open_beside(id).unwrap();
    h.state_mut().set_selection_filters(child, &json!({"symbols":true})).unwrap();
    assert!(!h.state().views.view(id).unwrap().filters.symbols);
    assert!(h.state().views.view(child).unwrap().filters.symbols);
    let host = h.state_mut().views.detach_view(child).unwrap();
    assert_eq!(h.state().views.hosts[&host].focused, child);
    assert!(h.state().views.view(child).unwrap().filters.symbols);
    h.state_mut().views.dock_view(child);
    assert!(h.state().views.view(child).unwrap().filters.symbols);
    let mut legacy = json;
    legacy.as_object_mut().unwrap().remove("filters");
    legacy.as_object_mut().unwrap().remove("filters_collapsed");
    legacy.as_object_mut().unwrap().remove("filters_open");
    let legacy = serde_json::from_value(legacy).unwrap();
    assert_eq!(EditorView::from_state(ViewId(902), &legacy, &h.state().session).filters, Filters::default());
    assert!(EditorView::from_state(ViewId(902), &legacy, &h.state().session).filters_open);
}

/// View and live window toggles hide only the card, preserving filters and electrical history.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn filter_card_visibility_uses_view_and_live_panel_controls() {
    let mut h = fixture();
    let before = document(&h);
    click(&mut h, "Select symbols");
    click(&mut h, "View");
    click(&mut h, "Toggle Selection filters");
    assert!(h.query_by_label("Collapse Selection filters").is_none());
    assert!(!h.state().views.active.filters.symbols);
    click(&mut h, "Toggle Selection filters");
    h.get_by_label("Collapse Selection filters");
    let ctx = h.ctx.clone();
    let host = h.state().views.host.0;
    h.state_mut().run_window_command(&ctx, "window.set_panel", &json!({"window":host,"panel":"selection_filters","open":false})).unwrap();
    h.run();
    assert!(h.query_by_label("Collapse Selection filters").is_none());
    let view = h.state().views.active.id().0;
    h.state_mut().run_window_command(&ctx, "view.set_selection_filters", &json!({"view":view,"open":true})).unwrap();
    h.run();
    h.get_by_label("Collapse Selection filters");
    assert_eq!(document(&h), before);
}

/// Live MCP and GUI share state; a mixed invalid request fails atomically and disabled selection is refused.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn live_filters_match_the_card_and_refuse_unsupported_or_filtered_targets() {
    let mut h = fixture();
    let ctx = h.ctx.clone();
    let id = h.state().views.active.id().0;
    let before = document(&h);
    h.state_mut().run_window_command(&ctx, "view.set_selection_filters", &json!({"view":id,"symbols":false})).unwrap();
    h.run();
    assert_eq!(h.get_by_label("Select symbols").accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
    assert_eq!(crate::window_commands::inspect_editor(h.state())["views"][0]["selection_filters"]["symbols"], false);
    assert!(h.state_mut().run_window_command(&ctx, "view.select", &json!({"view":id,"items":{"symbols":["symbol-2"],"wires":[]}})).is_err());
    let filters = h.state().views.active.filters;
    for bad in [
        json!({"view":id,"symbols":true,"include_locked":false}),
        json!({"view":id,"symbols":true,"footprints":false}),
        json!({"view":id,"symbols":"false"}),
        json!({"view":999,"symbols":false}),
    ] {
        assert!(h.state_mut().run_window_command(&ctx, "view.set_selection_filters", &bad).is_err());
        assert_eq!(h.state().views.active.filters, filters);
    }
    h.state_mut().select(Selection::one_symbol("symbol-2".into()));
    assert!(h.state().views.active.schematic.selection.is_empty());
    click(&mut h, "Collapse Selection filters");
    h.get_by_label("Expand Selection filters");
    h.state_mut().run_window_command(&ctx, "view.set_selection_filters", &json!({"view":id,"collapsed":false,"symbols":true})).unwrap();
    h.run();
    h.get_by_label("Collapse Selection filters");
    assert!(h.state().views.active.filters.symbols);
    assert_eq!(document(&h), before);
}

/// Filtering footprints leaves their rendered pads visible and prevents clicks, hover moves and MCP picks.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn board_filters_prevent_footprint_selection_and_keep_graphics_independent() {
    let mut h = fixture();
    let revision = h.state().session.revision();
    h.state_mut().run("pcb.create_board", &json!({"expected_revision":revision}));
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::PLACE_FOOTPRINT,
        &json!({"symbol":"symbol-2","definition":"generic-through-hole-2","pin_1_pad":2,"x_nm":0,"y_nm":0,"expected_revision":revision}),
    );
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    let before = document(&h);
    let origin = at(&h, 0, 0);
    click_canvas_at(&mut h, origin);
    assert_eq!(h.state().views.active.board.selection.len(), 1);
    click(&mut h, "Select footprints");
    assert!(h.state().views.active.board.selection.is_empty());
    let origin = at(&h, 0, 0);
    click_canvas_at(&mut h, origin);
    h.hover_at(origin);
    h.key_press(Key::M);
    h.run();
    assert!(h.state().views.active.board.selection.is_empty() && h.state().views.active.board.draft.is_none());
    assert!(h.state().views.active.filters.graphics);
    assert!(!h.get_by_label("Select pads").accesskit_node().is_disabled());
    let ctx = h.ctx.clone();
    let id = h.state().views.active.id().0;
    let footprint = h.state().session.project().unwrap().boards().next().unwrap().footprints().next().unwrap().id;
    assert!(h.state_mut().run_window_command(&ctx, "view.select_footprints", &json!({"view":id,"footprints":[footprint]})).is_err());
    let board = h.state().views.active.id();
    let schematic = h.state_mut().views.open_beside(board).unwrap();
    let app = h.state_mut();
    app.views.switch_workspace(schematic, Workspace::Schematic, &app.session);
    app.views.bind(schematic);
    app.select(Selection::one_symbol("symbol-2".into()));
    assert!(!app.views.board_highlight_for(board, &app.session).is_empty());
    assert!(app.views.view(board).unwrap().board.selection.is_empty());
    app.views.bind(board);
    assert_eq!(document(&h), before);
}

/// Compact cards scroll to every supported category and retain working collapse/reset controls.
#[test]
fn compact_filter_rows_remain_reachable_and_do_not_overlap_properties() {
    let mut h = fixture();
    h.set_size(egui::vec2(420., 900.));
    h.state_mut().properties_open = true;
    h.run();
    let before = document(&h);
    let property = h.get_by_label("Collapse Properties").rect();
    let filters = h.get_by_label("Collapse Selection filters").rect();
    assert!(property.bottom() < filters.top());
    assert!(
        h.get_by_label("Reset").rect().right() <= h.get_by_label("Close Selection filters").rect().right() + 1.0,
        "Reset must stay inside the narrow card"
    );
    h.get_by_label("Select sheets").scroll_to_me();
    h.run();
    click(&mut h, "Select sheets");
    assert!(!h.state().views.active.filters.sheets);
    click(&mut h, "Collapse Selection filters");
    assert!(h.state().views.active.filters_collapsed);
    click(&mut h, "Expand Selection filters");
    h.get_by_label("Reset").scroll_to_me();
    h.run();
    click(&mut h, "Reset");
    assert_eq!(h.state().views.active.filters, Filters { pins: true, ..Filters::default() });
    assert_eq!(document(&h), before);
}

/// Full-row filter controls retain keyboard activation and checkbox state for assistive tools.
#[test]
fn filter_checkboxes_support_keyboard_activation() {
    let mut h = fixture();
    let before = document(&h);
    h.get_by_label("Select symbols").focus();
    h.run();
    h.key_press(Key::Space);
    h.run();
    assert!(!h.state().views.active.filters.symbols);
    assert_eq!(h.get_by_label("Select symbols").accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
    h.key_press(Key::Space);
    h.run();
    assert!(h.state().views.active.filters.symbols);
    assert_eq!(document(&h), before);
}

/// Named anchors follow their visible category, clear disabled selection and previews, and
/// ignore hover edit shortcuts without altering the electrical document.
#[test]
fn named_labels_follow_the_label_selection_category() {
    use pcbcraft_engine::net_labels::{self as engine, Style};
    for style in [Style::Local, Style::Global] {
        let mut h = fixture();
        let id = h.state().views.active.id();
        let revision = h.state().session.revision();
        h.state_mut().run(engine::ADD, &json!({"name":"FILTER_TEST","style":style,"x_nm":0,"y_nm":-8*GRID_NM,"expected_revision":revision}));
        h.run();
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
        let label = h.state().session.project().unwrap().net_labels()[0].clone();
        let before = document(&h);
        let (category, other) = ("labels", "symbols");
        h.state_mut().select(pcbcraft_engine::selection::Selection::one_net_label(label.id));
        h.state_mut().set_selection_filters(id, &json!({other:false})).unwrap();
        assert_eq!(h.state().views.active.schematic.selection.single_net_label(), Some(label.id));
        let revision = h.state().session.revision();
        h.state_mut().views.active.schematic.tool =
            Some(Tool::NetLabel { label: label.clone(), revision, drag: None, orient_to_pin: false, nudge: crate::schematic_canvas::NO_NUDGE });
        h.state_mut().set_selection_filters(id, &json!({category:false})).unwrap();
        assert!(h.state().views.active.schematic.selection.single_net_label().is_none());
        assert!(h.state().views.active.schematic.tool.is_none());
        let point = at(&h, 0, -8);
        h.hover_at(point);
        h.run();
        for key in [Key::E, Key::R, Key::M, Key::Delete] {
            h.key_press(key);
            h.run();
            assert!(matches!(h.state().dialog, Dialog::None), "{style:?} {key:?}");
            assert!(h.state().views.active.schematic.tool.is_none(), "{style:?} {key:?}");
            assert_eq!(document(&h), before);
        }
        h.state_mut().set_selection_filters(id, &json!({category:true})).unwrap();
        h.key_press(Key::E);
        h.run();
        assert!(matches!(h.state().dialog, Dialog::NetLabel(_)), "{style:?}");
        assert_eq!(document(&h), before);
    }
}

/// A mixed host exposes filter visibility only for its focused project pane. Definition-pane
/// show/hide requests fail atomically and preserve the parked project filter preference.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn definition_views_refuse_filter_panel_actions_and_report_the_card_hidden() {
    use crate::window_commands::{Panel, inspect_editor};
    for editor in ["Symbol Editor", "Footprint Editor"] {
        let mut h = fixture();
        let ctx = h.ctx.clone();
        let project_view = h.state().views.active.id().0;
        let host = h.state().views.host.0;
        click(&mut h, "Choose workspace");
        click(&mut h, &format!("Open {editor} beside current view"));
        let definition_view = h.state().views.active.id().0;
        assert_ne!(project_view, definition_view);
        assert!(h.state().views.is_split());
        assert!(h.state().views.active.definition.is_some());
        for stored in [true, false] {
            h.state_mut().views.active.filters_open = stored;
            h.run();
            assert!(h.query_by_label("Collapse Selection filters").is_none());
            assert!(!h.state().panel_open(Panel::Filters));
            let before = inspect_editor(h.state());
            let window = before["windows"].as_array().unwrap().iter().find(|window| window["id"] == host).unwrap();
            assert_eq!(window["panels"]["selection_filters"], false);
            let view = before["views"].as_array().unwrap().iter().find(|view| view["id"] == definition_view).unwrap();
            assert_eq!(view["selection_filters_open"], false);
            for open in [false, true] {
                let error =
                    h.state_mut().run_window_command(&ctx, "window.set_panel", &json!({"window":host,"panel":"selection_filters","open":open}));
                assert_eq!(error.unwrap_err(), "Selection filters require a project view");
                assert_eq!(h.state().views.active.filters_open, stored);
                assert_eq!(inspect_editor(h.state()), before);
            }
        }
        h.state_mut().run_window_command(&ctx, "view.focus", &json!({"view":project_view})).unwrap();
        for open in [false, true] {
            h.state_mut().run_window_command(&ctx, "window.set_panel", &json!({"window":host,"panel":"selection_filters","open":open})).unwrap();
            h.run();
            assert_eq!(h.state().panel_open(Panel::Filters), open);
            assert_eq!(h.query_by_label("Collapse Selection filters").is_some(), open);
        }
    }
}

/// PCB Selection filters card with the Locked objects row in its default checked state.
#[test]
fn pcb_selection_filters_card_shows_locked_objects_checked() {
    let mut h = fixture();
    let revision = h.state().session.revision();
    h.state_mut().run("pcb.create_board", &json!({"expected_revision":revision}));
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::PLACE_FOOTPRINT,
        &json!({"symbol":"symbol-2","definition":"generic-through-hole-2","pin_1_pad":2,"x_nm":0,"y_nm":0,"expected_revision":revision}),
    );
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    assert!(h.state().views.active.filters.include_locked);
    assert_eq!(h.get_by_label("Select locked objects").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
}

/// PCB Selection filters card with the Locked objects row cleared.
#[test]
fn pcb_selection_filters_card_shows_locked_objects_cleared() {
    let mut h = fixture();
    let revision = h.state().session.revision();
    h.state_mut().run("pcb.create_board", &json!({"expected_revision":revision}));
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::PLACE_FOOTPRINT,
        &json!({"symbol":"symbol-2","definition":"generic-through-hole-2","pin_1_pad":2,"x_nm":0,"y_nm":0,"expected_revision":revision}),
    );
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    click(&mut h, "Select locked objects");
    assert!(!h.state().views.active.filters.include_locked);
    assert_eq!(h.get_by_label("Select locked objects").accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
}

/// Float the filter card so its header covers `point`, then confirm that point lies on a
/// foreground layer above the canvas.
fn float_filters_over(h: &mut Harness<'_, PcbApp>, point: egui::Pos2) {
    use crate::workspace_panels::FILTERS;
    use pcbcraft_chrome::workspace::panels::Position;
    let label = if h.state().views.active.workspace == Workspace::Board { "PCB canvas" } else { "Schematic canvas" };
    let canvas = h.get_by_label(label).rect();
    h.state_mut().views.active.panels[FILTERS].set_position(Position::Floating, Some([point.x - canvas.left() - 20., point.y - canvas.top() - 12.]));
    h.run();
    h.get_by_label("Move Selection filters");
    assert!(h.ctx.layer_id_at(point).is_some_and(|layer| layer.order != egui::Order::Background));
}

/// The screen corners of a model-space box: bottom-left to start a window, top-right to end it.
fn window_corners(h: &Harness<'_, PcbApp>, min: (i64, i64), max: (i64, i64)) -> (egui::Pos2, egui::Pos2) {
    let (a, b) = (at(h, min.0, min.1), at(h, max.0, max.1));
    (egui::pos2(a.x.min(b.x), a.y.max(b.y)), egui::pos2(a.x.max(b.x), a.y.min(b.y)))
}

/// Input events around the release of a held box.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Interrupt {
    None,
    /// The cursor moves again before the frame processing the release.
    MoveAfterRelease,
    Escape,
    /// A dialog disables canvas input for one frame, then input is enabled again.
    Disabled,
}

/// Drag a primary box from the canvas and release it at `to`, after an optional interruption.
fn box_onto(h: &mut Harness<'_, PcbApp>, from: egui::Pos2, to: egui::Pos2, interrupt: Interrupt) {
    use egui::PointerButton::Primary;
    h.event(egui::Event::PointerMoved(from));
    h.event(egui::Event::PointerButton { pos: from, button: Primary, pressed: true, modifiers: Modifiers::NONE });
    h.run();
    h.event(egui::Event::PointerMoved(from + (to - from) * 0.5));
    h.run();
    h.event(egui::Event::PointerMoved(to));
    h.run();
    match interrupt {
        Interrupt::None | Interrupt::MoveAfterRelease => {}
        Interrupt::Escape => {
            h.key_press(Key::Escape);
            h.run();
        }
        Interrupt::Disabled => {
            h.state_mut().dialog = crate::Dialog::About;
            h.run();
            h.state_mut().dialog = crate::Dialog::None;
            h.run();
        }
    }
    let release = egui::Event::PointerButton { pos: to, button: Primary, pressed: false, modifiers: Modifiers::NONE };
    if interrupt == Interrupt::MoveAfterRelease {
        // Harness::event processes each event in a separate frame, so batch the raw input.
        h.input_mut().events.extend([release, egui::Event::PointerMoved(from)]);
    } else {
        h.event(release);
    }
    h.run();
}

/// A schematic box that starts on the canvas keeps its hits when released over the floating
/// filter card. Escape or a frame of disabled input still cancels it, and plain clicks still
/// select or clear.
#[test]
fn schematic_box_released_over_the_filter_card_selects_enclosed_items() {
    let mut h = fixture();
    let before = document(&h);
    let (from, to) = window_corners(&h, (-15, -5), (15, 15));
    let origin = at(&h, 0, 0);
    click_canvas_at(&mut h, origin);
    assert_eq!(h.state().views.active.schematic.selection.symbols.len(), 1);
    click_canvas_at(&mut h, from);
    assert!(h.state().views.active.schematic.selection.is_empty());
    float_filters_over(&mut h, to);
    for interrupt in [Interrupt::Escape, Interrupt::Disabled, Interrupt::MoveAfterRelease, Interrupt::None] {
        box_onto(&mut h, from, to, interrupt);
        assert!(h.state().views.active.schematic.tool.is_none());
        let selection = &h.state().views.active.schematic.selection;
        let expected = if matches!(interrupt, Interrupt::None | Interrupt::MoveAfterRelease) { (1, 1) } else { (0, 0) };
        assert_eq!((selection.symbols.len(), selection.wires.len()), expected, "{interrupt:?}");
    }
    assert_eq!(document(&h), before);
}

/// A PCB box that starts on the canvas keeps its hits when released over the floating filter
/// card. Escape or a frame of disabled input still cancels it, and plain clicks still select or clear.
#[test]
fn board_box_released_over_the_filter_card_selects_enclosed_items() {
    let mut h = fixture();
    let revision = h.state().session.revision();
    h.state_mut().run("pcb.create_board", &json!({"expected_revision":revision}));
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::PLACE_FOOTPRINT,
        &json!({"symbol":"symbol-2","definition":"generic-through-hole-2","pin_1_pad":2,"x_nm":0,"y_nm":0,"expected_revision":revision}),
    );
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    let before = document(&h);
    let (from, to) = window_corners(&h, (-8, -8), (8, 8));
    let origin = at(&h, 0, 0);
    click_canvas_at(&mut h, origin);
    assert_eq!(h.state().views.active.board.selection.len(), 1);
    click_canvas_at(&mut h, from);
    assert!(h.state().views.active.board.selection.is_empty());
    float_filters_over(&mut h, to);
    for interrupt in [Interrupt::Escape, Interrupt::Disabled, Interrupt::MoveAfterRelease, Interrupt::None] {
        box_onto(&mut h, from, to, interrupt);
        assert!(h.state().views.active.board.box_drag.is_none());
        assert_eq!(
            h.state().views.active.board.selection.len(),
            usize::from(matches!(interrupt, Interrupt::None | Interrupt::MoveAfterRelease)),
            "{interrupt:?}"
        );
    }
    assert_eq!(document(&h), before);
}

/// Whether the status bar shows exactly this excluded-objects hint with its Reset filters button.
fn shows_hint(h: &Harness<'_, PcbApp>, text: &str) -> bool {
    h.query_by_label(text).is_some() && h.query_by_label("Reset filters").is_some()
}

/// Whether the status bar shows any excluded-objects hint.
fn shows_any_hint(h: &Harness<'_, PcbApp>) -> bool {
    h.query_by_label_contains("Selection filters exclude").is_some()
        || h.query_by_label("Every selection filter is off").is_some()
        || h.query_by_label("Reset filters").is_some()
}

/// A click on a symbol the filters leave out names Symbols in the status bar; a click on empty
/// canvas clears the hint and shows none, and the hint's Reset filters button restores selection.
#[test]
fn a_click_on_a_filtered_out_schematic_object_says_which_filter_excludes_it() {
    let mut h = fixture();
    let before = document(&h);
    click(&mut h, "Select symbols");
    let origin = at(&h, 0, 0);
    click_canvas_at(&mut h, origin);
    assert!(h.state().views.active.schematic.selection.is_empty());
    assert!(shows_hint(&h, "Selection filters exclude symbols"));
    let empty = at(&h, 25, -15);
    click_canvas_at(&mut h, empty);
    assert!(!shows_any_hint(&h), "a click on empty canvas reached nothing the filters exclude");
    click_canvas_at(&mut h, origin);
    assert!(shows_hint(&h, "Selection filters exclude symbols"));
    click(&mut h, "Reset filters");
    assert_eq!(h.state().views.active.filters, Filters { pins: true, ..Filters::default() });
    assert!(!shows_any_hint(&h), "a filter change clears the hint");
    click_canvas_at(&mut h, origin);
    assert_eq!(h.state().views.active.schematic.selection.symbols.len(), 1);
    assert!(!shows_any_hint(&h));
    assert_eq!(document(&h), before);
}

/// A box over only filtered-out objects says so; a box over a mix selects the allowed objects
/// and shows no hint, because the selection itself shows the box worked.
#[test]
fn a_schematic_box_over_only_filtered_out_objects_says_so() {
    let mut h = fixture();
    click(&mut h, "Select wires");
    let (from, to) = window_corners(&h, (-12, 8), (12, 12));
    box_onto(&mut h, from, to, Interrupt::None);
    assert!(h.state().views.active.schematic.selection.is_empty());
    assert!(shows_hint(&h, "Selection filters exclude wires"));
    let (from, to) = window_corners(&h, (-15, -5), (15, 15));
    box_onto(&mut h, from, to, Interrupt::None);
    let selection = &h.state().views.active.schematic.selection;
    assert_eq!((selection.symbols.len(), selection.wires.len()), (1, 0));
    assert!(!shows_any_hint(&h), "a box that selected something shows no hint");
    let (from, to) = window_corners(&h, (18, -15), (28, -8));
    box_onto(&mut h, from, to, Interrupt::None);
    assert!(!shows_any_hint(&h), "an empty box reached nothing the filters exclude");
}

/// With every filter off a click on any object says so, and a click on empty canvas still says nothing.
#[test]
fn every_filter_off_is_named_in_the_status_bar() {
    let mut h = fixture();
    // Pins start off, so the first click turns every category on and the second turns them all off.
    click(&mut h, "All items");
    click(&mut h, "All items");
    assert!(!h.state().views.active.filters.symbols && !h.state().views.active.filters.wires && !h.state().views.active.filters.pins);
    let origin = at(&h, 0, 0);
    click_canvas_at(&mut h, origin);
    assert!(shows_hint(&h, "Every selection filter is off"));
    let wire = at(&h, 5, 10);
    click_canvas_at(&mut h, wire);
    assert!(shows_hint(&h, "Every selection filter is off"));
    let empty = at(&h, 25, -15);
    click_canvas_at(&mut h, empty);
    assert!(!shows_any_hint(&h));
}

/// A board with one footprint at the origin and one via away from it, shown in PCB Layout.
fn board_fixture() -> Harness<'static, PcbApp> {
    let mut h = fixture();
    let revision = h.state().session.revision();
    h.state_mut().run("pcb.create_board", &json!({"expected_revision":revision}));
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::PLACE_FOOTPRINT,
        &json!({"symbol":"symbol-2","definition":"generic-through-hole-2","pin_1_pad":2,"x_nm":0,"y_nm":0,"expected_revision":revision}),
    );
    let board = h.state().session.project().and_then(|p| p.board_target()).map(|target| target.board);
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::ADD_VIA, &json!({"board":board,"at":{"x_nm":10*GRID_NM,"y_nm":0},"expected_revision":revision}));
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h
}

/// PCB clicks and boxes on filtered-out footprints name Footprints; empty canvas, Escape,
/// Select All and a filter change clear the hint.
#[test]
fn board_clicks_and_boxes_on_filtered_out_footprints_say_so() {
    let mut h = board_fixture();
    let before = document(&h);
    click(&mut h, "Select footprints");
    let origin = at(&h, 0, 0);
    click_canvas_at(&mut h, origin);
    assert!(h.state().views.active.board.selection.is_empty());
    assert!(shows_hint(&h, "Selection filters exclude footprints"));
    let empty = at(&h, -6, -4);
    click_canvas_at(&mut h, empty);
    assert!(!shows_any_hint(&h), "{:?}", h.state().views.active.board.filter_hint);
    for clear in [Key::Escape, Key::A] {
        click_canvas_at(&mut h, origin);
        assert!(shows_hint(&h, "Selection filters exclude footprints"));
        h.hover_at(empty);
        h.key_press_modifiers(if clear == Key::A { Modifiers::COMMAND } else { Modifiers::NONE }, clear);
        h.run();
        assert!(!shows_any_hint(&h), "{clear:?} replaces the hint");
    }
    h.key_press(Key::Escape);
    h.run();
    let (from, to) = window_corners(&h, (-8, -8), (8, 8));
    box_onto(&mut h, from, to, Interrupt::None);
    assert!(h.state().views.active.board.selection.is_empty());
    assert!(shows_hint(&h, "Selection filters exclude footprints"));
    click(&mut h, "Select footprints");
    assert!(!shows_any_hint(&h), "a filter change clears the hint");
    click(&mut h, "Select vias");
    let (from, to) = window_corners(&h, (-8, -8), (14, 8));
    box_onto(&mut h, from, to, Interrupt::None);
    assert_eq!(h.state().views.active.board.selection.len(), 1);
    assert!(h.state().views.active.board.tracks.selected.is_empty());
    assert!(!shows_any_hint(&h), "a box that selected something shows no hint");
    assert_eq!(document(&h), before);
}

/// A locked via names Locked objects when only the lock filter leaves it out, and every
/// filter off is named on the board too.
#[test]
fn board_clicks_on_locked_or_all_filtered_objects_say_so() {
    let mut h = board_fixture();
    let board = h.state().session.project().and_then(|p| p.board_target()).map(|target| target.board);
    let via = h.state().session.project().and_then(|p| p.boards().next()).map(|b| b.vias()[0].id);
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::SET_COPPER_LOCKED, &json!({"board":board,"vias":[via],"locked":true,"expected_revision":revision}));
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    h.run();
    click(&mut h, "Select locked objects");
    let via = at(&h, 10, 0);
    click_canvas_at(&mut h, via);
    assert!(h.state().views.active.board.tracks.selected.is_empty());
    assert!(shows_hint(&h, "Selection filters exclude locked objects"));
    click(&mut h, "Select locked objects");
    click(&mut h, "All items");
    click(&mut h, "All items");
    assert!(!h.state().views.active.filters.footprints && !h.state().views.active.filters.pads && !h.state().views.active.filters.include_locked);
    let origin = at(&h, 0, 0);
    click_canvas_at(&mut h, origin);
    assert!(shows_hint(&h, "Every selection filter is off"));
}

/// With every copper layer hidden a via cannot be selected whatever the filters say, so with
/// Vias off a click on it names no filter; with a copper layer shown again it names Vias.
#[test]
fn a_via_behind_hidden_copper_is_not_blamed_on_the_vias_filter() {
    let mut h = board_fixture();
    let copper: Vec<String> = h
        .state()
        .session
        .project()
        .and_then(|p| p.boards().next())
        .map(|board| {
            board
                .layers()
                .iter()
                .filter(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper)
                .map(|layer| layer.id.to_string())
                .collect()
        })
        .unwrap();
    assert_eq!(copper.len(), 2);
    h.state_mut().views.active.board.hidden_layers.extend(copper.iter().cloned());
    h.run();
    let via = at(&h, 10, 0);
    click_canvas_at(&mut h, via);
    assert!(h.state().views.active.board.tracks.selected.is_empty(), "hidden copper blocks the via with Vias on");
    click(&mut h, "Select vias");
    click_canvas_at(&mut h, via);
    assert!(!shows_any_hint(&h), "Reset filters could not make the via selectable: {:?}", h.state().views.active.board.filter_hint);
    h.state_mut().views.active.board.hidden_layers.remove(&copper[0]);
    h.run();
    click_canvas_at(&mut h, via);
    assert!(shows_hint(&h, "Selection filters exclude vias"));
}

/// The first of `points` where a plain click with every filter on picks something `picked` sees.
fn first_picked(h: &mut Harness<'static, PcbApp>, points: impl IntoIterator<Item = egui::Pos2>, picked: impl Fn(&PcbApp) -> bool) -> egui::Pos2 {
    for point in points {
        click_canvas_at(h, point);
        if picked(h.state()) {
            h.key_press(Key::Escape);
            h.run();
            return point;
        }
    }
    panic!("no point picked");
}

/// The board fixture with the footprint's reference label moved above its body, and the screen
/// point where a plain click with every filter on selects only that label.
fn labelled_board() -> (Harness<'static, PcbApp>, egui::Pos2) {
    let mut h = board_fixture();
    let board = h.state().session.project().and_then(|p| p.board_target()).map(|target| target.board);
    let footprint = h.state().session.project().and_then(|p| p.boards().next()).and_then(|b| b.footprints().next()).map(|f| f.id);
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::SET_FOOTPRINT_REFERENCE_OFFSET,
        &json!({"board":board,"footprint":footprint,"offset":{"x_nm":0,"y_nm":-4*GRID_NM},"expected_revision":revision}),
    );
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    h.run();
    let (origin, top) = (at(&h, 0, 0), at(&h, 0, -4));
    // The label sits above the body and four grid steps above its default place.
    let label = first_picked(&mut h, (0..30).map(|step| egui::pos2(origin.x, top.y + 12. - 3. * step as f32)), |app| {
        app.views.active.board.reference.selected.is_some() && app.views.active.board.selection.is_empty()
    });
    (h, label)
}

/// Press and release the primary button at `point` while `modifiers` are held.
fn modified_click(h: &mut Harness<'_, PcbApp>, point: egui::Pos2, modifiers: Modifiers) {
    h.event(egui::Event::ModifiersChanged(modifiers));
    h.event(egui::Event::PointerMoved(point));
    h.run();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: point, button: egui::PointerButton::Primary, pressed, modifiers });
        h.run();
    }
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    h.run();
}

/// With Footprints off, a click on a footprint's reference label, outside its body, names
/// Footprints like a click on the body does.
#[test]
fn a_click_on_a_filtered_out_footprint_reference_label_says_so() {
    let (mut h, label) = labelled_board();
    click(&mut h, "Select footprints");
    click_canvas_at(&mut h, label);
    assert!(h.state().views.active.board.reference.selected.is_none());
    assert!(shows_hint(&h, "Selection filters exclude footprints"));
}

/// Shift and Ctrl/Command clicks never pick a reference label, so with Footprints off the same
/// clicks name no filter; a plain click on the label still does.
#[test]
fn a_modified_click_on_a_filtered_out_reference_label_follows_the_label_pick_rules() {
    let (mut h, label) = labelled_board();
    for modifiers in [Modifiers::SHIFT, Modifiers::COMMAND] {
        modified_click(&mut h, label, modifiers);
        let board = &h.state().views.active.board;
        assert!(board.reference.selected.is_none() && board.selection.is_empty(), "{modifiers:?} does not pick the label");
    }
    click(&mut h, "Select footprints");
    for modifiers in [Modifiers::SHIFT, Modifiers::COMMAND] {
        modified_click(&mut h, label, modifiers);
        assert!(!shows_any_hint(&h), "{modifiers:?} reached nothing a filter excludes: {:?}", h.state().views.active.board.filter_hint);
    }
    click_canvas_at(&mut h, label);
    assert!(shows_hint(&h, "Selection filters exclude footprints"));
}

/// In a 760-point window a long project name and the hint truncate before Reset filters, which
/// stays whole inside the status bar, clear of the grid control, and answers a real pointer click.
#[test]
fn reset_filters_stays_reachable_in_a_crowded_status_bar() {
    let mut h = board_fixture();
    h.state_mut().run("project.rename", &json!({"name":"A deliberately long project name that fills the status bar ".repeat(3).trim()}));
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    click(&mut h, "Select footprints");
    let origin = at(&h, 0, 0);
    click_canvas_at(&mut h, origin);
    assert!(shows_hint(&h, "Selection filters exclude footprints"));
    let size = egui::vec2(760., 560.);
    h.set_size(size);
    h.run();
    let button = h.get_by_label("Reset filters").rect();
    let grid = h.get_by(|node| node.label().is_some_and(|label| label.starts_with("Grid "))).rect();
    let canvas = h.get_by_label("PCB canvas").rect();
    assert!(egui::Rect::from_min_size(egui::Pos2::ZERO, size).contains_rect(button), "{button:?}");
    assert!(button.min.y >= canvas.max.y, "in the status bar: {button:?} vs {canvas:?}");
    assert!(button.right() <= grid.left(), "clear of the grid control: {button:?} vs {grid:?}");
    click_canvas_at(&mut h, button.center());
    assert!(h.state().views.active.filters.footprints, "the pointer click reset the filters");
    assert!(!shows_any_hint(&h));
}

/// A Shift-click on a filtered-out wire keeps the selected symbol and still shows the hint,
/// ahead of the selected-symbol summary, until the next click.
#[test]
fn a_shift_click_on_a_filtered_out_wire_keeps_the_selection_and_shows_the_hint() {
    let mut h = fixture();
    let origin = at(&h, 0, 0);
    click_canvas_at(&mut h, origin);
    assert_eq!(h.state().views.active.schematic.selection.symbols.len(), 1);
    click(&mut h, "Select wires");
    let wire = at(&h, 5, 10);
    h.event(egui::Event::ModifiersChanged(Modifiers::SHIFT));
    h.event(egui::Event::PointerMoved(wire));
    h.run();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: wire, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::SHIFT });
        h.run();
    }
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    h.run();
    assert_eq!(h.state().views.active.schematic.selection.symbols.len(), 1, "Shift keeps the selected symbol");
    assert!(shows_hint(&h, "Selection filters exclude wires"));
    click_canvas_at(&mut h, origin);
    assert!(!shows_any_hint(&h));
}

/// With Symbols off, a click on a symbol's reference text, away from its body, names Symbols.
#[test]
fn a_click_on_a_filtered_out_symbol_field_says_so() {
    let mut h = fixture();
    let (symbol, reference, value) = {
        let project = h.state().session.project().unwrap();
        let placement = &project.symbols()[0];
        let component = project.component(placement).unwrap();
        (placement.id(), component.reference().to_owned(), component.value().to_owned())
    };
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::SET_SYMBOL_FIELDS,
        &json!({"symbol":symbol,"reference":reference,"value":value,
            "field_layout":{"reference":{"offset":{"x_nm":0,"y_nm":-10*GRID_NM},"visible":true,"show_name":false,"rotation":0,"align":"start","height_nm":GRID_NM}},
            "expected_revision":revision}),
    );
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    h.run();
    let anchor = at(&h, 0, -10);
    // Ten grid steps above the body, a pick can only be the moved reference text.
    let points = (-4..=4).flat_map(|dy| [4., 8., 12.].map(|dx| anchor + egui::vec2(dx, 3. * dy as f32)));
    let text = first_picked(&mut h, points, |app| app.views.active.schematic.selection.symbols.len() == 1);
    click(&mut h, "Select symbols");
    click_canvas_at(&mut h, text);
    assert!(h.state().views.active.schematic.selection.is_empty());
    assert!(shows_hint(&h, "Selection filters exclude symbols"));
}

/// A schematic tool started after an excluded click owns the status bar: the hint goes away so
/// the tool's instructions show, for the wire and net label entry points alike.
#[test]
fn a_schematic_tool_started_after_an_excluded_click_replaces_the_hint() {
    let mut h = fixture();
    click(&mut h, "Select symbols");
    let origin = at(&h, 0, 0);
    let empty = at(&h, 25, -15);
    for (modifiers, key) in [(Modifiers::NONE, Key::W), (Modifiers::NONE, Key::L)] {
        click_canvas_at(&mut h, origin);
        assert!(shows_hint(&h, "Selection filters exclude symbols"));
        h.hover_at(empty);
        h.key_press_modifiers(modifiers, key);
        h.run();
        h.run();
        assert!(!shows_any_hint(&h), "{key:?} starts a tool, so the hint goes away");
        if key == Key::W {
            assert!(h.query_by_label("Wire · Click a start point").is_some());
        }
        h.key_press(Key::Escape);
        h.run();
        h.key_press(Key::Escape);
        h.run();
    }
}

/// A PCB tool started after an excluded click clears the hint, for routing and the ruler.
#[test]
fn a_board_tool_started_after_an_excluded_click_replaces_the_hint() {
    let mut h = board_fixture();
    click(&mut h, "Select footprints");
    let origin = at(&h, 0, 0);
    let empty = at(&h, -6, -4);
    for (modifiers, key) in [(Modifiers::NONE, Key::X), (Modifiers::COMMAND | Modifiers::SHIFT, Key::M)] {
        click_canvas_at(&mut h, origin);
        assert!(shows_hint(&h, "Selection filters exclude footprints"));
        h.hover_at(empty);
        h.key_press_modifiers(modifiers, key);
        h.run();
        h.run();
        assert!(!shows_any_hint(&h), "{key:?} starts a tool, so the hint goes away");
        h.key_press(Key::Escape);
        h.run();
        h.key_press(Key::Escape);
        h.run();
    }
}
