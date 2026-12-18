//! Layer activation/visibility use the existing controls and remain independent view choices.
use super::*;
use pcbcraft_engine::{INITIALIZE_BOARD_SETUP, persistence::encode_documents};

/// A configured board exercises copper and edge choices without authored placement side effects.
fn board<'a>() -> Harness<'a, PcbApp> {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let revision = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h
}

fn layer(h: &Harness<'_, PcbApp>, name: &str) -> String {
    h.state().session.project().unwrap().boards().next().unwrap().layers().into_iter().find(|layer| layer.name == name).unwrap().id.to_string()
}

/// Each disclosure remains independently addressable and toggles only its own persisted
/// section. Reusing the toolkit's default arrow ID loses nodes and paints clash warnings.
#[test]
fn layer_disclosures_have_independent_identities_and_state() {
    let mut h = board();
    h.state_mut().browser.open = false;
    h.run();
    let before = h.state().session.inspect();
    h.get_by_label("Collapse Copper");
    h.get_by_label("Collapse Board");
    h.get_by_label("Expand Part details");
    h.get_by_label("Expand Manufacturing");
    click(&mut h, "Collapse Copper");
    h.get_by_label("Expand Copper");
    h.get_by_label("Collapse Board");
    assert!(h.query_by_label("Activate layer Top").is_none());
    click(&mut h, "Expand Part details");
    h.get_by_label("Collapse Part details");
    h.get_by_label("Expand Copper");
    click(&mut h, "Expand Copper");
    h.get_by_label("Collapse Copper");
    h.get_by_label("Activate layer Top");
    h.get_by_label("Collapse Board");
    h.get_by_label("Expand Manufacturing");
    assert_eq!(h.state().session.inspect(), before);
}

/// Old default names display consistently after reopening, without rewriting layer identities,
/// drawings or saved bytes. Custom names remain visible as authored.
#[test]
fn legacy_outline_names_preserve_saved_geometry_and_custom_names() {
    for (saved_name, displayed_name) in [("Board Edge", "Board Outline"), ("Board outline", "Board Outline"), ("Panel perimeter", "Panel perimeter")]
    {
        let mut h = board();
        let outline = layer(&h, "Board Outline");
        let mut setup = h.state().session.inspect()["project"]["board"]["setup"].clone();
        for entry in setup["layers"].as_array_mut().unwrap() {
            if entry["id"] == outline {
                entry["name"] = json!(saved_name);
            }
        }
        let revision = h.state().session.revision();
        h.state_mut().session.apply(pcbcraft_engine::SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":revision})).unwrap();
        let revision = h.state().session.revision();
        h.state_mut()
            .session
            .apply(
                pcbcraft_engine::ADD_DRAWING,
                &json!({
                    "layer":outline,"points":[{"x_nm":0,"y_nm":0},{"x_nm":10_000_000,"y_nm":0}],
                    "closed":false,"expected_revision":revision
                }),
            )
            .unwrap();
        let saved = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        h.state_mut().session.open_snapshot(pcbcraft_engine::persistence::decode_documents(&saved).unwrap());
        let before = h.state().session.inspect();
        h.run();
        click(&mut h, &format!("Activate layer {displayed_name}"));
        click(&mut h, "Layout");
        click(&mut h, "Draw");
        click(&mut h, "Draw lines on active layer");
        h.get_by_label(&format!("Line · {displayed_name}"));
        assert_eq!(h.state().views.active.board.active_layer.as_deref(), Some(outline.as_str()));
        assert_eq!(layer(&h, saved_name), outline);
        assert_eq!(h.state().session.inspect(), before);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), saved);
    }
}

/// Distinct authored outline layers retain unique choices across the card, ribbon and status,
/// including when both old defaults coexist. Selecting either one leaves saved bytes unchanged.
#[test]
fn colliding_outline_defaults_remain_distinct_in_all_layer_controls() {
    for other_name in ["Board Outline", "Board outline"] {
        let mut h = board();
        let legacy = layer(&h, "Board Outline");
        let other = uuid::Uuid::from_u128(0x101).to_string();
        let mut setup = h.state().session.inspect()["project"]["board"]["setup"].clone();
        for entry in setup["layers"].as_array_mut().unwrap() {
            if entry["id"] == legacy {
                entry["name"] = json!("Board Edge");
            }
        }
        setup["layers"].as_array_mut().unwrap().push(json!({"id":other,"name":other_name,"purpose":"outline"}));
        let revision = h.state().session.revision();
        h.state_mut().session.apply(pcbcraft_engine::SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":revision})).unwrap();
        let saved = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        h.state_mut().session.open_snapshot(pcbcraft_engine::persistence::decode_documents(&saved).unwrap());
        h.run();
        for (name, id) in [("Board Edge", &legacy), (other_name, &other)] {
            h.get_by_label(&format!("Activate layer {name}"));
            click(&mut h, &format!("Activate layer {name}"));
            assert_eq!(h.state().views.active.board.active_layer.as_ref(), Some(id));
            click(&mut h, "Layout");
            click(&mut h, "Draw");
            click(&mut h, "Draw lines on active layer");
            h.get_by_label(&format!("Line · {name}"));
            h.key_press(Key::Escape);
            h.run();
        }
        for (name, id) in [("Board Edge", &legacy), (other_name, &other)] {
            click(&mut h, "Layout");
            click(&mut h, "Active layer");
            click(&mut h, name);
            assert_eq!(h.state().views.active.board.active_layer.as_ref(), Some(id));
        }
        assert_eq!(layer(&h, "Board Edge"), legacy);
        assert_eq!(layer(&h, other_name), other);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), saved);
    }
}

/// Picker, full rows and status agree; the visibility eye never activates a different layer.
#[test]
fn active_layer_picker_and_rows_share_state_without_document_edits() {
    let mut h = board();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    let top = layer(&h, "Top");
    let edge = layer(&h, "Board Outline");
    assert_eq!(h.state().views.active.board.active_layer, Some(top.clone()));
    click(&mut h, "Layout");
    click(&mut h, "Active layer");
    click(&mut h, "Board Outline");
    assert_eq!(h.state().views.active.board.active_layer, Some(edge.clone()));
    assert_eq!(h.get_by_label("Activate layer Board Outline").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    click(&mut h, "Layout");
    click(&mut h, "Draw");
    click(&mut h, "Draw lines on active layer");
    h.get_by_label("Line · Board Outline");
    click(&mut h, "Show layer Board Outline");
    assert_eq!(h.state().views.active.board.active_layer, Some(edge.clone()));
    assert!(h.state().views.active.board.hidden_layers.contains(&edge));
    click(&mut h, "Layout");
    h.get_by_label("Board Outline (hidden)");
    click(&mut h, "Draw");
    assert!(h.get_by_label("Draw lines on active layer").accesskit_node().is_disabled());
    click(&mut h, "Activate layer Top");
    assert_eq!(h.state().views.active.board.active_layer, Some(top));
    assert!(h.state().views.active.board.hidden_layers.contains(&edge));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Visibility actions reveal the active layer and share the same handler with live control.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn isolate_and_show_all_remain_view_local_and_reject_invalid_targets() {
    let mut h = board();
    let before = h.state().session.inspect();
    let edge = layer(&h, "Board Outline");
    click(&mut h, "Activate layer Board Outline");
    click(&mut h, "Show layer Board Outline");
    click(&mut h, "Isolate active");
    let records = h.state().session.project().unwrap().boards().next().unwrap().layers();
    assert_eq!(h.state().views.active.board.hidden_layers.len(), records.len() - 1);
    assert!(!h.state().views.active.board.hidden_layers.contains(&edge));
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    h.state_mut().run_window_command(&ctx, "view.set_layer_visibility", &json!({"view":view,"mode":"all"})).unwrap();
    h.run();
    assert!(h.state().views.active.board.hidden_layers.is_empty());
    h.state_mut().run_window_command(&ctx, "view.set_layer_visibility", &json!({"view":view,"mode":"active"})).unwrap();
    h.run();
    assert_eq!(h.state().views.active.board.hidden_layers.len(), records.len() - 1);
    click(&mut h, "Show all");
    assert!(h.state().views.active.board.hidden_layers.is_empty());
    assert!(h.state_mut().run_window_command(&ctx, "view.set_layer_visibility", &json!({"view":999,"mode":"active"})).is_err());
    assert_eq!(h.state().session.inspect(), before);
}

/// Dim inactive layers is one view-local choice shared by the Layers card, its live target, the
/// window command and editor inspection. Layer actions and restore keep it; the design is unchanged.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn dim_inactive_layers_is_view_local_and_exposed_to_live_control() {
    let mut h = board();
    h.state_mut().automation.observing = true;
    h.run();
    let before = h.state().session.inspect();
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    assert!(!h.state().views.active.board.dim_inactive_layers(), "copper is not dimmed by default");
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    let handle = format!("board_layers:{view}:dim_inactive");
    let targets = h.state_mut().automation_command(&ctx, "ui.handles", &json!({"window":0,"prefix":handle})).unwrap();
    assert!(targets["handles"].as_array().unwrap().iter().any(|target| target["name"] == handle.as_str() && target["enabled"] == true), "{targets}");
    click(&mut h, "Dim inactive layers");
    assert!(h.state().views.active.board.dim_inactive_layers());
    for action in ["Isolate active", "Show all"] {
        click(&mut h, action);
        assert!(h.state().views.active.board.dim_inactive_layers(), "{action} keeps the dimming choice");
    }
    let saved = h.state().views.active.saved_state(&h.state().session).unwrap();
    let mut restored = crate::editor_view::EditorView::from_state(ViewId(99), &saved, &h.state().session);
    restored.sync(&h.state().session);
    assert!(restored.board.dim_inactive_layers());
    let inspect = crate::window_commands::inspect_editor(h.state());
    let board = inspect["views"].as_array().unwrap().iter().find(|view| view["workspace"] == "board").unwrap();
    assert_eq!(board["board"]["dim_inactive_layers"], true);
    h.state_mut().views.active.workspace = crate::editor_view::Workspace::Schematic;
    let inspect = crate::window_commands::inspect_editor(h.state());
    let schematic = inspect["views"].as_array().unwrap().iter().find(|view| view["workspace"] == "schematic").unwrap();
    assert!(schematic["board"].is_null(), "schematic views report no board: {schematic}");
    h.state_mut().views.active.workspace = crate::editor_view::Workspace::Board;
    h.state_mut().run_window_command(&ctx, "view.set_dim_inactive_layers", &json!({"view":view,"dim":false})).unwrap();
    h.run();
    assert!(!h.state().views.active.board.dim_inactive_layers());
    assert!(h.state_mut().run_window_command(&ctx, "view.set_dim_inactive_layers", &json!({"view":999,"dim":true})).is_err());
    assert_eq!(h.state().session.inspect(), before);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
}

/// A view preset saved from the Layers card brings back layers, overlays, selection filters and
/// the active layer in one click, marks itself while the view still shows it, and leaves the
/// project, its revision and undo alone.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn view_presets_save_apply_rename_and_delete_from_the_layers_card() {
    let mut h = board();
    let before = h.state().session.inspect();
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let (top, bottom) = (layer(&h, "Top"), layer(&h, "Bottom"));
    click(&mut h, "View presets");
    assert!(h.get_by_label("Inner copper").accesskit_node().is_disabled(), "a two-layer board has no inner copper");
    assert!(h.get_by_label("Update from this view").accesskit_node().is_disabled());
    click(&mut h, "Bottom side");
    let state = &h.state().views.active.board;
    assert_eq!(state.active_layer, Some(bottom.clone()));
    assert!(state.hidden_layers.contains(&top) && !state.hidden_layers.contains(&bottom));
    click(&mut h, "Dim inactive layers");
    click(&mut h, "Net names");
    let view = h.state().views.active.id();
    h.state_mut().set_selection_filters(view, &json!({"tracks":false})).unwrap();
    click(&mut h, "View presets");
    click(&mut h, "Save this view…");
    h.run();
    h.get_by_label("Name").focus();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run();
    h.get_by_label("Name").type_text("top side");
    h.run();
    click(&mut h, "Save");
    h.get_by_label("A built-in view preset has that name.");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run();
    h.get_by_label("Name").type_text("Bottom review");
    h.run();
    click(&mut h, "Save");
    assert!(matches!(h.state().dialog, Dialog::None));
    let saved = h.state().views.active.board.hidden_layers.clone();
    click(&mut h, "View presets");
    click(&mut h, "Top side");
    click(&mut h, "Dim inactive layers");
    h.state_mut().set_selection_filters(view, &json!({"tracks":true})).unwrap();
    h.run();
    assert_ne!(h.state().views.active.board.hidden_layers, saved);
    click(&mut h, "View presets");
    click(&mut h, "Bottom review");
    let active = &h.state().views.active;
    assert_eq!(active.board.hidden_layers, saved);
    assert_eq!(active.board.active_layer, Some(bottom));
    assert!(!active.filters.tracks);
    assert_eq!(h.state().session.inspect(), before);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
    let ctx = h.ctx.clone();
    let names = |h: &Harness<'_, PcbApp>| crate::window_commands::inspect_editor(h.state())["view_presets"]["saved"].clone();
    assert_eq!(names(&h), json!(["Bottom review"]));
    h.state_mut().run_window_command(&ctx, "view.rename_preset", &json!({"preset":"bottom review","name":"Back"})).unwrap();
    assert_eq!(names(&h), json!(["Back"]));
    click(&mut h, "View presets");
    click(&mut h, "Delete");
    click(&mut h, "Back…");
    click(&mut h, "Delete");
    assert_eq!(names(&h), json!([]));
    assert_eq!(h.state().views.active.board.hidden_layers, saved, "deleting a preset leaves the view as it is");
}

/// The window commands take presets by name, refuse what the menu refuses without changing the
/// view, and an assigned shortcut applies the same preset.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn view_presets_follow_commands_and_assigned_shortcuts() {
    let mut h = board();
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    let run = |h: &mut Harness<'_, PcbApp>, id: &str, params: serde_json::Value| h.state_mut().run_window_command(&ctx, id, &params);
    let initial = h.state().views.active.board.hidden_layers.clone();
    for (id, params) in [
        ("view.apply_preset", json!({"view":view,"preset":"Inner copper"})),
        ("view.apply_preset", json!({"view":view,"preset":"Missing"})),
        ("view.apply_preset", json!({"view":999,"preset":"Top side"})),
        ("view.save_preset", json!({"view":view,"name":"All layers"})),
        ("view.rename_preset", json!({"preset":"Top side","name":"Front"})),
        ("view.delete_preset", json!({"preset":"Missing"})),
    ] {
        assert!(run(&mut h, id, params.clone()).is_err(), "{id} {params}");
    }
    assert_eq!(h.state().views.active.board.hidden_layers, initial);
    run(&mut h, "view.save_preset", json!({"view":view,"name":"Start"})).unwrap();
    run(&mut h, "view.apply_preset", json!({"view":view,"preset":"top assembly"})).unwrap();
    assert!(run(&mut h, "view.save_preset", json!({"view":view,"name":"start"})).is_err(), "replacing needs to be asked for");
    run(&mut h, "view.save_preset", json!({"view":view,"name":"start","replace":true})).unwrap();
    let assembly = h.state().views.active.board.hidden_layers.clone();
    h.state_mut().keymap.bind(crate::keymap::BOARD_VIEW_PRESET_TOP, "F7", false).unwrap();
    h.state_mut().keymap.bind(crate::keymap::BOARD_VIEW_PRESET_SAVED_1, "F8", false).unwrap();
    h.key_press(egui::Key::F7);
    h.run();
    assert_eq!(h.state().views.active.board.active_layer, Some(layer(&h, "Top")));
    assert_ne!(h.state().views.active.board.hidden_layers, assembly);
    h.key_press(egui::Key::F8);
    h.run();
    assert_eq!(h.state().views.active.board.hidden_layers, assembly, "the first saved preset kept its place when replaced");
}

/// Compact resizing reveals the active row without requiring a hunt through the scrolling card.
#[test]
fn compact_layers_reveal_the_active_row_after_resize() {
    let mut h = board();
    click(&mut h, "Layout");
    click(&mut h, "Active layer");
    click(&mut h, "Board Outline");
    h.set_size(egui::vec2(760., 560.));
    h.run();
    let header = h.get_by_label("Collapse Layers").rect();
    let setup = h.get_by_label("Board setup…").rect();
    assert!(setup.top() >= header.bottom(), "setup action scrolled beneath the header: {setup:?}");
    assert!(setup.height() >= pcbcraft_chrome::Tokens::get().control_height);
    let visibility = h.get_by_label("Show all").rect();
    assert!(visibility.top() >= setup.bottom());
    let row = h.get_by_label("Activate layer Board Outline").rect();
    assert!(row.center().y > visibility.bottom());
    assert!(row.bottom() < 528., "active row is outside the compact card: {row:?}");
    h.get_by_label("Active layer").scroll_to_me();
    h.run();
    let selector = h.get_by_label("Active layer").rect();
    let ribbon_bottom = h.get_by_label("PCB canvas").rect().top();
    assert!(egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(760., ribbon_bottom)).contains_rect(selector));
}

/// Eyes have separate hit targets and toggle semantics; keyboard visibility changes never activate a row.
#[test]
fn visibility_eye_is_separate_from_layer_activation_and_keyboard_operable() {
    let mut h = board();
    click(&mut h, "Activate layer Board Outline");
    let active = h.state().views.active.board.active_layer.clone();
    let top = layer(&h, "Top");
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let row = h.get_by_label("Activate layer Top").rect();
    let eye = h.get_by_label("Show layer Top").rect();
    assert!(eye.left() >= row.right(), "eye overlaps the activation target");
    h.get_by_label("Show layer Top").focus();
    h.run();
    h.key_press(Key::Space);
    h.run();
    assert!(h.state().views.active.board.hidden_layers.contains(&top));
    assert_eq!(h.state().views.active.board.active_layer, active);
    assert_eq!(h.get_by_label("Show layer Top").accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
    click(&mut h, "Activate layer Top");
    assert_eq!(h.state().views.active.board.active_layer, Some(top.clone()));
    assert!(h.state().views.active.board.hidden_layers.contains(&top));
    click(&mut h, "Show layer Top");
    assert!(!h.state().views.active.board.hidden_layers.contains(&top));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Manual-based PCB shortcuts share picker order, wrap through hidden/technical layers and
/// resolve copper by side without changing visibility, authored bytes or another view.
#[test]
fn keyboard_layer_navigation_matches_the_picker_and_preserves_history() {
    let mut h = board();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let top = layer(&h, "Top");
    let bottom = layer(&h, "Bottom");
    let edge = layer(&h, "Board Outline");
    click(&mut h, "Show layer Bottom");
    let hidden = h.state().views.active.board.hidden_layers.clone();
    h.key_press(Key::Plus);
    h.run();
    assert_eq!(h.state().views.active.board.active_layer, Some(bottom.clone()));
    h.key_press(Key::Plus);
    h.run();
    assert_eq!(h.state().views.active.board.active_layer, Some(edge.clone()));
    h.key_press(Key::Minus);
    h.run();
    assert_eq!(h.state().views.active.board.active_layer, Some(bottom.clone()));
    h.key_press(Key::PageUp);
    h.run();
    assert_eq!(h.state().views.active.board.active_layer, Some(top.clone()));
    h.key_press(Key::PageDown);
    h.run();
    assert_eq!(h.state().views.active.board.active_layer, Some(bottom));
    h.key_press_modifiers(Modifiers::SHIFT, Key::Equals);
    h.run();
    assert_eq!(h.state().views.active.board.active_layer, Some(edge));
    h.key_press(Key::PageUp);
    h.run();
    let order = crate::board_panels::ordered_layers(h.state().session.project().unwrap().boards().next().unwrap());
    for _ in 0..order.len() {
        h.key_press(Key::Plus);
        h.run();
    }
    assert_eq!(h.state().views.active.board.active_layer, Some(top));
    assert_eq!(h.state().views.active.board.hidden_layers, hidden);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Text entry, open pickers and modal forms own their keys; layer switching expires edge drafts.
#[test]
fn layer_shortcuts_respect_fields_popups_and_discard_old_layer_gestures() {
    let mut h = board();
    let top = layer(&h, "Top");
    let edge = layer(&h, "Board Outline");
    click(&mut h, "Layout");
    click(&mut h, "Active layer");
    h.key_press(Key::Plus);
    h.run();
    assert_eq!(h.state().views.active.board.active_layer, Some(top.clone()));
    h.key_press(Key::Escape);
    h.run();
    click(&mut h, "Layout");
    super::board_views::open_silkscreen(&mut h);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Text height").click();
    h.run();
    h.key_press(Key::Minus);
    h.run();
    h.key_press(Key::PageDown);
    h.run();
    assert_eq!(h.state().views.active.board.active_layer, Some(top.clone()));
    click(&mut h, "Cancel");
    click(&mut h, "Activate layer Board Outline");
    click(&mut h, "Draw");
    click(&mut h, "Draw rectangle on active layer");
    let canvas = h.get_by_label("PCB canvas").rect();
    click_canvas_at(&mut h, canvas.center());
    assert!(h.state().views.active.board.drawing.source().is_some());
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.key_press(Key::PageUp);
    h.run();
    assert!(h.state().views.active.board.drawing.source().is_none());
    assert_eq!(h.state().views.active.board.active_layer, Some(top));
    assert_ne!(h.state().views.active.board.active_layer, Some(edge));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Live layer navigation reaches the keyboard's view-local handler and refuses stale addresses.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn live_layer_navigation_targets_only_the_addressed_view() {
    let mut h = board();
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    let before = h.state().session.inspect();
    click(&mut h, "Choose workspace");
    click(&mut h, "Open PCB Layout beside current view");
    let other = h.state().views.hosts[&h.state().views.main].layout.visible_views()[1];
    let old = h.state().views.view(other).unwrap().board.active_layer.clone();
    h.state_mut().run_window_command(&ctx, "view.navigate_layer", &json!({"view":view,"direction":"back"})).unwrap();
    h.run();
    assert_eq!(h.state().views.view(other).unwrap().board.active_layer, old);
    assert_eq!(h.state().views.view(crate::ViewId(view)).unwrap().board.active_layer, Some(layer(&h, "Bottom")));
    assert!(h.state_mut().run_window_command(&ctx, "view.navigate_layer", &json!({"view":999,"direction":"next"})).is_err());
    assert_eq!(h.state().session.inspect(), before);
}

/// Initial setup promotes the temporary outline default to copper while honoring an explicit
/// choice of the outline before setup. The stable outline ID is retained in both cases.
#[test]
fn board_setup_replaces_only_the_temporary_outline_selection() {
    for explicit in [false, true] {
        let mut h = harness();
        h.state_mut().run("project.new", &json!({"create_board":true}));
        h.run();
        click(&mut h, "Choose workspace");
        click(&mut h, "PCB Layout");
        let outline = layer(&h, "Board Outline");
        assert_eq!(h.state().views.active.board.active_layer.as_deref(), Some(outline.as_str()));
        if explicit {
            click(&mut h, "Activate layer Board Outline");
        }
        let revision = h.state().session.revision();
        h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
        h.run();
        assert_eq!(layer(&h, "Board Outline"), outline);
        let expected = if explicit { outline } else { layer(&h, "Top") };
        assert_eq!(h.state().views.active.board.active_layer.as_deref(), Some(expected.as_str()));
    }
}

/// The other layers of one side, by name, for side-offer assertions.
fn side(h: &Harness<'_, PcbApp>, prefix: &str) -> std::collections::BTreeSet<String> {
    h.state()
        .session
        .project()
        .unwrap()
        .boards()
        .next()
        .unwrap()
        .layers()
        .into_iter()
        .filter(|layer| layer.name.starts_with(prefix))
        .map(|layer| layer.id.to_string())
        .collect()
}

/// Hiding outer copper offers the rest of that side that is still visible; accepting hides
/// exactly that set. Showing the copper offers back only what the offer hid and is still
/// hidden, so default-hidden and user-hidden layers stay hidden and the other side, the board
/// outline and the document never change.
#[test]
fn hiding_copper_offers_its_side_and_showing_it_restores_only_that_offer() {
    let mut h = board();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let bottom = layer(&h, "Bottom");
    let edge = layer(&h, "Board Outline");
    let back = side(&h, "Back ");
    let front = side(&h, "Front ");
    let default_hidden: std::collections::BTreeSet<String> =
        back.iter().filter(|id| h.state().views.active.board.hidden_layers.contains(*id)).cloned().collect();
    let front_hidden = |h: &Harness<'_, PcbApp>| -> std::collections::BTreeSet<String> {
        front.iter().filter(|id| h.state().views.active.board.hidden_layers.contains(*id)).cloned().collect()
    };
    let front_before = front_hidden(&h);
    let visible_back: std::collections::BTreeSet<String> = back.difference(&default_hidden).cloned().collect();
    assert_eq!((back.len(), visible_back.len()), (5, 3), "two-layer setup: five back layers, fabrication and courtyard hidden by default");

    click(&mut h, "Show layer Bottom");
    let offer = h.state().views.active.board.side_offer.clone().expect("hiding Bottom raises an offer");
    assert!(offer.hide);
    assert_eq!(offer.layers, visible_back);
    h.get_by_label("Bottom hidden. Also hide the other back layers (3)?");
    click(&mut h, "Hide 3");
    let hidden = &h.state().views.active.board.hidden_layers;
    assert!(back.iter().all(|id| hidden.contains(id)));
    assert_eq!(front_hidden(&h), front_before, "the front side is untouched");
    assert!(!hidden.contains(&edge));
    assert!(h.state().views.active.board.side_offer.is_none());

    // A back layer the user shows again is no longer the offer's to restore.
    let mask = layer(&h, "Back mask");
    click(&mut h, "Expand Manufacturing");
    click(&mut h, "Show layer Back mask");
    assert!(!h.state().views.active.board.hidden_layers.contains(&mask));
    click(&mut h, "Show layer Bottom");
    let offer = h.state().views.active.board.side_offer.clone().expect("showing Bottom offers the hidden set back");
    assert!(!offer.hide);
    let restored: std::collections::BTreeSet<String> = visible_back.iter().filter(|id| **id != mask).cloned().collect();
    assert_eq!(offer.layers, restored);
    click(&mut h, "Show 2");
    let hidden = &h.state().views.active.board.hidden_layers;
    assert!(!hidden.contains(&bottom));
    assert!(visible_back.iter().all(|id| !hidden.contains(id)));
    assert!(default_hidden.iter().all(|id| hidden.contains(id)), "default-hidden layers stay hidden");
    assert_eq!(front_hidden(&h), front_before, "the front side is untouched");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Keeping as is changes nothing and leaves nothing to restore; technical and outline toggles
/// raise no offer; any other visibility change, Show all, or a live command withdraws one.
#[test]
fn side_offers_are_dismissable_and_withdrawn_by_other_visibility_changes() {
    let mut h = board();
    let top = layer(&h, "Top");
    click(&mut h, "Show layer Top");
    let hidden = h.state().views.active.board.hidden_layers.clone();
    click(&mut h, "Keep as is");
    assert!(h.state().views.active.board.side_offer.is_none());
    assert_eq!(h.state().views.active.board.hidden_layers, hidden);
    click(&mut h, "Show layer Top");
    assert!(h.state().views.active.board.side_offer.is_none(), "nothing was hidden by an offer");

    click(&mut h, "Show layer Board Outline");
    assert!(h.state().views.active.board.side_offer.is_none());
    click(&mut h, "Show layer Board Outline");

    click(&mut h, "Show layer Top");
    assert!(h.state().views.active.board.side_offer.is_some());
    click(&mut h, "Show layer Bottom");
    assert!(h.state().views.active.board.side_offer.as_ref().is_some_and(|offer| offer.copper != top), "the newer toggle owns the offer");
    click(&mut h, "Show all");
    assert!(h.state().views.active.board.side_offer.is_none());

    click(&mut h, "Show layer Top");
    assert!(h.state().views.active.board.side_offer.is_some());
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    h.state_mut().run_window_command(&ctx, "view.set_layer", &json!({"view":view,"layer":top,"visible":true})).unwrap();
    h.run();
    assert!(h.state().views.active.board.side_offer.is_none(), "a live visibility change withdraws the offer and raises none");
}

/// The record of what a hide offer hid follows later visibility choices. A layer the user
/// shows leaves it, so hiding that layer again by hand keeps it hidden on restore. A restore
/// offer withdrawn by another toggle keeps the record for the next one, and accepting it
/// forgets the record. A view forked after the hide can offer the restore on its own.
#[test]
fn side_records_follow_manual_toggles_withdrawn_offers_and_forked_views() {
    let mut h = board();
    let bottom = layer(&h, "Bottom");
    let mask = layer(&h, "Back mask");
    let back = side(&h, "Back ");
    let visible_back: std::collections::BTreeSet<String> =
        back.iter().filter(|id| !h.state().views.active.board.hidden_layers.contains(*id)).cloned().collect();
    click(&mut h, "Expand Manufacturing");

    click(&mut h, "Show layer Bottom");
    click(&mut h, "Hide 3");
    click(&mut h, "Show layer Back mask");
    click(&mut h, "Show layer Back mask");
    assert!(h.state().views.active.board.hidden_layers.contains(&mask));
    click(&mut h, "Show layer Bottom");
    let offer = h.state().views.active.board.side_offer.clone().expect("showing Bottom offers the rest back");
    let without_mask: std::collections::BTreeSet<String> = visible_back.iter().filter(|id| **id != mask).cloned().collect();
    assert_eq!(offer.layers, without_mask, "a layer hidden again by hand is the user's choice");
    click(&mut h, "Show 2");
    assert!(h.state().views.active.board.hidden_layers.contains(&mask));
    assert!(h.state().views.active.board.side_hidden.is_empty(), "an accepted restore forgets the record");
    click(&mut h, "Show layer Back mask");

    click(&mut h, "Show layer Bottom");
    click(&mut h, "Hide 3");
    click(&mut h, "Show layer Bottom");
    assert!(h.state().views.active.board.side_offer.is_some());
    click(&mut h, "Show layer Board Outline");
    assert!(h.state().views.active.board.side_offer.is_none());
    click(&mut h, "Show layer Board Outline");
    click(&mut h, "Show layer Bottom");
    click(&mut h, "Show layer Bottom");
    let offer = h.state().views.active.board.side_offer.clone().expect("a withdrawn restore is offered again");
    assert_eq!(offer.layers, visible_back);

    let layers = h.state().session.project().unwrap().boards().next().unwrap().layers();
    let copper = layers.iter().find(|layer| layer.id.to_string() == bottom).unwrap().clone();
    let mut fork = h.state_mut().views.active.fork(ViewId(901));
    assert_eq!(fork.board.side_hidden, h.state().views.active.board.side_hidden);
    fork.board.set_layer(&bottom, false, Some(false));
    fork.board.set_layer(&bottom, false, Some(true));
    fork.board.offer_side(&copper, &layers);
    assert_eq!(fork.board.side_offer.as_ref().map(|offer| offer.layers.clone()), Some(visible_back.clone()));
    fork.board.accept_side_offer();
    assert!(visible_back.iter().all(|id| !fork.board.hidden_layers.contains(id)));
    assert!(visible_back.iter().all(|id| h.state().views.active.board.hidden_layers.contains(id)), "the source view keeps its own choice");
}

/// A narrow pane stacks the actions and checkboxes instead of clipping their second column.
#[test]
fn narrow_layers_stack_controls() {
    let mut h = board();
    h.state_mut().browser.open = false;
    h.set_size(egui::vec2(540., 900.));
    h.run();
    for (first, second) in [("Board setup…", "View presets"), ("Show all", "Isolate active"), ("Net names", "Net colors")] {
        let a = h.get_by_label(first).rect();
        let b = h.get_by_label(second).rect();
        assert!(b.top() >= a.bottom(), "{second} should appear below {first}: {b:?}, {a:?}");
    }
}
