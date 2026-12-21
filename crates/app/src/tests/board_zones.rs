//! Zone acceptance uses real ribbon, net chooser, canvas and Properties controls.
use super::*;
use egui::accesskit::Role;
use pcbcraft_engine::{CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR, persistence::encode_documents, schematic::Point};
/// Build a current unnamed net and configured board without placing artificial project records.
fn fixture() -> Harness<'static, PcbApp> {
    let mut h = harness();
    h.set_size(egui::vec2(1600., 1000.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    for x in [0, 25_400_000] {
        run(&mut h, PLACE_RESISTOR, json!({"x_nm":x,"y_nm":0}));
    }
    run(&mut h, CONNECT_PINS, json!({"from":{"symbol":"symbol-2","terminal":"1"},"to":{"symbol":"symbol-3","terminal":"1"}}));
    run(&mut h, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h.state_mut().browser.open = false;
    h.state_mut().views.active.board.layers_collapsed = true;
    h.state_mut().views.active.board.properties_collapsed = true;
    h.state_mut().views.active.camera.set_zoom(1.0);
    h.state_mut().views.active.camera.center_on(Point { x_nm: 0, y_nm: 0 });
    h.run();
    h
}
fn run(h: &mut Harness<'_, PcbApp>, id: &str, mut params: Value) {
    if id != "project.rename" {
        params["expected_revision"] = json!(h.state().session.revision());
    }
    h.state_mut().run(id, &params);
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
}
fn at(h: &Harness<'_, PcbApp>, x: i64, y: i64) -> egui::Pos2 {
    h.state().views.active.camera.screen(Point { x_nm: x, y_nm: y }, h.get_by_label("PCB canvas").rect())
}
/// Shape/net selection authors nothing; only the completed outline promotes and adds one zone.
fn draw(h: &mut Harness<'_, PcbApp>, rectangle: bool) {
    click(h, "Draw zone outlines");
    assert!(matches!(h.state().dialog, Dialog::Zone(_)));
    if rectangle {
        click(h, "Rectangle");
    }
    h.get_by_role_and_label(Role::Button, "Draw").click();
    h.run();
    let points = if rectangle {
        vec![(0, 0), (10_160_000, 10_160_000)]
    } else {
        vec![(-20_320_000, -10_160_000), (-10_160_000, -10_160_000), (-10_160_000, 0)]
    };
    for (x, y) in points {
        let p = at(h, x, y);
        click_canvas_at(h, p);
    }
    if !rectangle {
        h.key_press(Key::Enter);
        h.run();
    }
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    h.key_press(Key::Escape);
    h.run();
}
/// Boards gain a Zones folder with their first outline and release its row on undo.
#[test]
fn zone_browser_folder_follows_the_first_outline() {
    let mut h = fixture();
    h.state_mut().browser.open = true;
    h.run();
    h.get_by_label("Collapse Footprints");
    assert!(h.query_by_label("Expand Zones").is_none());

    draw(&mut h, true);
    h.get_by_label("Expand Zones");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    h.get_by_label("Collapse Footprints");
    assert!(h.query_by_label("Expand Zones").is_none());
    h.key_press_modifiers(Modifiers::COMMAND, Key::Y);
    h.run();
    h.get_by_label("Expand Zones");
}

/// A multilayer outline is one named Browser target. Previewing, selecting and framing
/// it exercise the normal view selection and preserve the authored board.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn zone_browser_selects_one_multilayer_outline() {
    use super::assembly_export::{command, live_click};
    let mut h = fixture();
    draw(&mut h, true);
    let zone = zones(&h)[0].id;
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    let target = board.target;
    let layers: Vec<_> = board.setup().unwrap().copper_stack().map(|c| c.layer).collect();
    run(&mut h, pcbcraft_engine::board::zones::SET_ZONE, json!({"zone":zone,"layers":layers}));
    let before = h.state().session.snapshot().unwrap();
    let board = before.board_view(target).unwrap();
    let name = crate::board_net_choice::net_choices(&board.inspect_zone_nets().unwrap())
        .into_iter()
        .find(|item| item.id == Some(board.zones()[0].net))
        .unwrap()
        .label;
    let label = format!("Zone 1 · {name} · Top, Bottom · Priority {}", board.zones()[0].options.priority);
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    app.automation.observing = true;
    app.browser.open = true;
    app.views.active.board.properties_collapsed = false;
    app.views.active.board.zones.select(None);
    let view = app.views.active.id().0;
    h.run();
    click(&mut h, "Expand Zones");
    let prefix = format!("browser:{view}:zone:{}:", target.board);
    let handle = format!("{prefix}{zone}");
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":prefix})).unwrap();
    let rows = handles["handles"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{handles}");
    assert_eq!(rows[0]["name"], handle);
    let point = h.get_by_label(&label).rect().center();
    h.hover_at(point);
    h.run();
    assert_eq!(h.state().views.active.board.zones.browser_hover, Some(zone));
    assert!(!h.state().views.active.board.zones.any_selected());
    assert!(!crate::board_panels::pour_inspector::tests::painted_pour_highlights(&h).is_empty());
    live_click(&mut h, &handle);
    assert_eq!(h.state().views.active.board.zones.selection(), std::collections::BTreeSet::from([zone]));
    h.get_by_role_and_label(Role::TextInput, "Priority");
    let zoom = h.state().views.active.camera.zoom();
    open_browser_row(&mut h, &label, "Zoom to Selection");
    assert!(h.state().views.active.camera.zoom() > zoom);
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// Switching panes before the next Browser frame drops only the old preview, keeping selection.
#[test]
fn zone_browser_hover_expires_on_pane_switch() {
    let mut h = fixture();
    draw(&mut h, true);
    let zone = zones(&h)[0].id;
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.split_editors(&ctx, true);
    let owner = app.views.active.id();
    let next = app.views.other_mut().id();
    app.views.active.board.zones.select(Some(zone.to_string()));
    app.views.active.board.zones.browser_hover = Some(zone);
    app.activate_editor(&ctx, owner);
    assert_eq!(app.views.active.board.zones.browser_hover, Some(zone));
    app.activate_editor(&ctx, next);
    assert_eq!(app.views.active.id(), next);
    let previous = &app.views.view(owner).unwrap().board.zones;
    assert_eq!(previous.browser_hover, None);
    assert_eq!(previous.selection(), std::collections::BTreeSet::from([zone]));
}

/// Both shipped shapes create one transaction with promotion, preserve no-fill copper, and undo exactly.
#[test]
fn real_zone_rectangle_and_polygon_are_single_edits() {
    for rectangle in [true, false] {
        let mut h = fixture();
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let revision = h.state().session.revision();
        draw(&mut h, rectangle);
        let p = h.state().session.project().unwrap();
        let zone = p.boards().next().unwrap().zones();
        assert_eq!(zone.len(), 1);
        assert_eq!(zone[0].points.len(), if rectangle { 4 } else { 3 });
        assert_eq!(h.state().session.revision(), revision + 1);
        assert!(p.boards().next().unwrap().tracks().is_empty());
        let after = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        h.key_press_modifiers(Modifiers::COMMAND, Key::Y);
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), after);
    }
}
/// Zone edges select/move/delete through ordinary shortcuts; filters cancel and block edits.
#[test]
fn selected_zone_moves_deletes_and_respects_filters() {
    let mut h = fixture();
    draw(&mut h, true);
    let edge = at(&h, 5_080_000, 0);
    click_canvas_at(&mut h, edge);
    assert!(h.state().views.active.board.zones.selected.is_some());
    let before = h.state().session.snapshot().unwrap();
    let original = before.boards().next().unwrap().zones()[0].clone();
    let revision = h.state().session.revision();
    h.hover_at(edge);
    h.run();
    h.key_press(Key::M);
    h.run();
    assert!(h.state().views.active.board.zones.source().is_some());
    let end = at(&h, 10_160_000, 5_080_000);
    click_canvas_at(&mut h, end);
    assert_eq!(h.state().session.revision(), revision + 1);
    let next = h.state().session.project().unwrap().boards().next().unwrap().zones()[0].clone();
    assert_eq!(next.id, original.id);
    assert_eq!(next.points[0], Point { x_nm: 5_080_000, y_nm: 5_080_000 });
    h.key_press(Key::Delete);
    h.run();
    assert!(h.state().session.project().unwrap().boards().next().unwrap().zones().is_empty());
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    let id = h.state().views.active.id();
    h.state_mut().set_selection_filters(id, &json!({"zones":false})).unwrap();
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click_canvas_at(&mut h, end);
    h.key_press(Key::Delete);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}
/// Properties settings use shared fields and one authored command after committing a value.
#[test]
fn zone_properties_edit_the_shared_options() {
    let mut h = fixture();
    draw(&mut h, true);
    let edge = at(&h, 5_080_000, 0);
    click_canvas_at(&mut h, edge);
    h.state_mut().views.active.board.properties_collapsed = false;
    h.run();
    let revision = h.state().session.revision();
    let field = h.get_by_role_and_label(Role::TextInput, "Priority");
    field.scroll_to_me();
    h.run();
    h.get_by_role_and_label(Role::TextInput, "Priority").click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.get_by_role_and_label(Role::TextInput, "Priority").type_text("7");
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().zones()[0].options.priority, 7);
}

/// Neither the scalar nor the length draft survives a hidden Properties pass.
/// Review must wait for Enter or Escape, then return focus to the editor only on request.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn automatic_review_waits_for_live_zone_property_edits() {
    for (label, text, key) in [("Priority", "7", Key::Enter), ("Thermal gap", "0.425 mm", Key::Escape)] {
        let dir = tempfile::tempdir().unwrap();
        let mut h = fixture();
        draw(&mut h, true);
        manufacturing::queue_canvas_export(&mut h);
        let editor = h.state().views.active.id();
        let edge = at(&h, 5_080_000, 0);
        click_canvas_at(&mut h, edge);
        h.state_mut().views.active.board.properties_collapsed = false;
        h.run();
        h.get_by_role_and_label(Role::TextInput, label).scroll_to_me();
        h.run();
        h.get_by_role_and_label(Role::TextInput, label).click();
        h.run();
        let revision = h.state().session.revision();
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.get_by_role_and_label(Role::TextInput, label).type_text(text);
        h.run();
        manufacturing::finish_canvas_export(&mut h, dir.path());
        assert_eq!(h.get_by_role_and_label(Role::TextInput, label).value().as_deref(), Some(text));
        h.key_press(key);
        manufacturing::assert_canvas_review(&mut h, editor);
        if key == Key::Enter {
            assert_eq!(h.state().session.revision(), revision + 1);
            assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().zones()[0].options.priority, 7);
        } else {
            assert_eq!(h.state().session.revision(), revision);
        }
    }
}

/// Escape belongs to each scalar field; it discards text and leaves the zone selected.
#[test]
fn zone_scalar_escape_discards_without_clearing_selection() {
    for (field, value) in [("Priority", "7"), ("Minimum island area", "0.25"), ("Unconnected island area limit", "2")] {
        let mut h = fixture();
        draw(&mut h, true);
        let edge = at(&h, 5_080_000, 0);
        click_canvas_at(&mut h, edge);
        h.state_mut().views.active.board.properties_collapsed = false;
        h.run();
        h.get_by_role_and_label(Role::TextInput, field).scroll_to_me();
        h.run();
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let revision = h.state().session.revision();
        h.get_by_role_and_label(Role::TextInput, field).click();
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.get_by_role_and_label(Role::TextInput, field).type_text(value);
        h.run();
        h.key_press(Key::Escape);
        h.run();
        assert_eq!(h.state().session.revision(), revision, "{field}");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        assert!(h.state().views.active.board.zones.selected.is_some());
        h.get_by_role_and_label(Role::TextInput, field).click();
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.get_by_role_and_label(Role::TextInput, field).type_text(value);
        h.key_press(Key::Enter);
        h.run();
        assert_eq!(h.state().session.revision(), revision + 1);
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Net, layer and connection choices each commit once, while Escape preserves exact bytes.
/// Checking a second copper layer in the Layers multi-select fills the zone on both (#1062).
#[test]
fn zone_properties_choices_commit_and_restore_exact_history() {
    for (field, option) in [("Connection", "Solid"), ("Layers", "Bottom"), ("Net", "Net 2")] {
        let mut h = fixture();
        if field == "Net" {
            let mut symbols = Vec::new();
            for x in [0, 25_400_000] {
                run(&mut h, PLACE_RESISTOR, json!({"x_nm":x,"y_nm":50_800_000}));
                symbols.push(h.state().session.project().unwrap().symbols().last().unwrap().id());
            }
            run(&mut h, CONNECT_PINS, json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[1],"terminal":"1"}}));
            h.run();
        }
        draw(&mut h, true);
        let edge = at(&h, 5_080_000, 0);
        click_canvas_at(&mut h, edge);
        h.state_mut().views.active.board.properties_collapsed = false;
        h.run();
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let revision = h.state().session.revision();
        let original = h.state().session.project().unwrap().boards().next().unwrap().zones()[0].clone();
        let nets = h.state().session.project().unwrap().inspect_net_registry().unwrap();
        let chosen_net = nets["nets"][1]["anchor"].clone();
        let option = if field == "Net" { nets["nets"][1]["name"].as_str().unwrap() } else { option };
        h.get_by_role_and_label(Role::ComboBox, field).scroll_to_me();
        h.run();
        h.get_by_role_and_label(Role::ComboBox, field).click();
        h.run();
        h.key_press(Key::Escape);
        h.run();
        assert!(!egui::Popup::is_any_open(&h.ctx), "{field}: Escape closes the options");
        assert!(!h.ctx.egui_wants_keyboard_input(), "{field}: Escape leaves editor shortcuts available");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        h.get_by_role_and_label(Role::ComboBox, field).click();
        h.run();
        click(&mut h, option);
        assert_eq!(h.state().session.revision(), revision + 1, "{field}");
        if field == "Layers" {
            // The multi-select stays open for further choices; Escape closes it without an edit.
            h.key_press(Key::Escape);
            h.run();
            assert_eq!(h.state().session.revision(), revision + 1);
            assert!(!egui::Popup::is_any_open(&h.ctx), "Escape closes the layer options");
            // Focus returned to the trigger would hide the next Ctrl/Cmd+Z from the editor.
            assert!(!h.ctx.egui_wants_keyboard_input(), "Escape releases keyboard focus");
        }
        let project = h.state().session.project().unwrap();
        let zone = project.boards().next().unwrap().zones()[0].clone();
        let mut expected = original;
        match field {
            "Connection" => expected.options.connection = pcbcraft_engine::board::zones::Connection::Solid,
            "Layers" => {
                expected.layers.push(project.boards().next().unwrap().layers().into_iter().find(|l| l.name == "Bottom").unwrap().id);
                expected.layers.sort();
                assert_eq!(expected.layers.len(), 2);
            }
            _ => {
                let rows = project.inspect_net_registry().unwrap();
                let row = rows["nets"].as_array().unwrap().iter().find(|r| r["anchor"] == chosen_net).unwrap();
                assert_eq!(row["id"], json!(zone.net));
                assert_ne!(zone.net, expected.net);
                expected.net = zone.net;
            }
        }
        assert_eq!(zone, expected, "{field}");
        let after = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        h.key_press_modifiers(Modifiers::COMMAND, Key::Y);
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), after);
    }
}

/// An armed chooser's captured net must expire even before the first drawing point exists.
#[test]
fn armed_zone_net_choice_expires_before_the_first_point() {
    let mut h = fixture();
    click(&mut h, "Draw zone outlines");
    h.get_by_role_and_label(Role::Button, "Draw").click();
    h.run();
    assert!(h.state().views.active.board.zones.tool.is_some());
    run(&mut h, "project.rename", json!({"name":"Changed after choosing the net"}));
    let changed = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.run();
    assert!(h.state().views.active.board.zones.tool.is_none());
    for (x, y) in [(0, 0), (10_160_000, 0), (10_160_000, 10_160_000)] {
        let point = at(&h, x, y);
        click_canvas_at(&mut h, point);
    }
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), changed);
}

/// Accepted repeated creations renew only their own net choice; an external edit expires it.
#[test]
fn repeated_zone_creation_keeps_its_net_until_an_external_edit() {
    let mut h = fixture();
    click(&mut h, "Draw zone outlines");
    click(&mut h, "Rectangle");
    h.get_by_role_and_label(Role::Button, "Draw").click();
    h.run();
    for offset in [0, 20_320_000] {
        let revision = h.state().session.revision();
        for (x, y) in [(offset, 0), (offset + 10_160_000, 10_160_000)] {
            let point = at(&h, x, y);
            click_canvas_at(&mut h, point);
        }
        assert_eq!(h.state().session.revision(), revision + 1);
        assert!(h.state().views.active.board.zones.tool.is_some());
    }
    let project = h.state().session.project().unwrap();
    let zones = project.boards().next().unwrap().zones();
    assert_eq!(zones.len(), 2);
    assert_eq!(zones[0].net, zones[1].net);
    run(&mut h, "project.rename", json!({"name":"Changed between repeated outlines"}));
    let changed = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.run();
    assert!(h.state().views.active.board.zones.tool.is_none());
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), changed);
}
/// Vertex reshapes use the common path editor, while stale commands and cancelled drafts author nothing.
#[test]
fn zone_reshape_cancel_and_stale_view_are_safe() {
    let mut h = fixture();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click(&mut h, "Draw zone outlines");
    h.get_by_role_and_label(Role::Button, "Draw").click();
    h.run();
    let p = at(&h, 0, 0);
    click_canvas_at(&mut h, p);
    h.key_press(Key::Escape);
    h.run();
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    draw(&mut h, true);
    let edge = at(&h, 5_080_000, 0);
    click_canvas_at(&mut h, edge);
    let revision = h.state().session.revision();
    let corner = at(&h, 0, 0);
    let end = at(&h, -5_080_000, -5_080_000);
    h.drag_at(corner);
    h.run();
    h.hover_at(end);
    h.run();
    assert_eq!(h.state().session.revision(), revision);
    h.drop_at(end);
    h.run();
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().zones()[0].points[0], Point { x_nm: -5_080_000, y_nm: -5_080_000 });
    let zone = h.state().session.project().unwrap().boards().next().unwrap().zones()[0].clone();
    h.drag_at(end);
    h.run();
    run(&mut h, "project.rename", json!({"name":"Changed elsewhere"}));
    h.run();
    h.hover_at(corner);
    h.run();
    h.drop_at(corner);
    h.run();
    assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().zones()[0], zone);
    let layer = zone.layers[0].to_string();
    let before = h.state().session.snapshot().unwrap();
    h.state_mut().views.active.board.set_layer(&layer, false, Some(false));
    h.run();
    assert!(h.state().views.active.board.zones.selected.is_none());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// Cancelling or invalidating the net chooser never creates a zone or promotes an identity.
#[test]
fn zone_chooser_cannot_author_after_a_revision_change() {
    let mut h = fixture();
    let before = h.state().session.snapshot().unwrap();
    click(&mut h, "Draw zone outlines");
    click(&mut h, "Cancel");
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    click(&mut h, "Draw zone outlines");
    run(&mut h, "project.rename", json!({"name":"Changed outside the chooser"}));
    let changed = h.state().session.snapshot().unwrap();
    h.run();
    h.get_by_role_and_label(Role::Button, "Draw").click();
    h.run();
    assert!(Arc::ptr_eq(&changed, &h.state().session.snapshot().unwrap()));
    assert!(h.state().session.project().unwrap().boards().next().unwrap().zones().is_empty());
    assert!(h.state().views.active.board.zones.tool.is_none());
}

/// Fit includes authored zone extents even when there are no placed footprints or filled copper.
#[test]
fn zone_extents_are_included_in_fit() {
    let mut h = fixture();
    draw(&mut h, true);
    let zone = h.state().session.project().unwrap().boards().next().unwrap().zones()[0].clone();
    let points: Vec<_> = zone.points.iter().map(|p| Point { x_nm: p.x_nm + 200_000_000, y_nm: p.y_nm + 100_000_000 }).collect();
    run(&mut h, pcbcraft_engine::board::zones::SET_ZONE, json!({"zone":zone.id,"points":points}));
    h.run();
    h.query_all_by_label("Fit board").next().unwrap().click();
    h.run();
    let rect = h.get_by_label("PCB canvas").rect().shrink(10.);
    for point in points {
        assert!(rect.contains(at(&h, point.x_nm, point.y_nm)));
    }
}

/// Separate authored rectangles expose real click and box selection without overlapping targets.
fn two_zones() -> Harness<'static, PcbApp> {
    let mut h = fixture();
    draw(&mut h, true);
    let zone = h.state().session.project().unwrap().boards().next().unwrap().zones()[0].clone();
    let points: Vec<_> = zone.points.iter().map(|p| Point { x_nm: p.x_nm - 20_320_000, y_nm: p.y_nm }).collect();
    run(&mut h, pcbcraft_engine::board::zones::SET_ZONE, json!({"zone":zone.id,"points":points}));
    h.run();
    draw(&mut h, true);
    h
}

/// Preserve modifiers for the whole native-style press/release pair, then restore ordinary input.
fn zone_click(h: &mut Harness<'_, PcbApp>, point: egui::Pos2, modifiers: Modifiers) {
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

/// The canvas owns a directional window from press through release, including modifier state.
fn zone_box(h: &mut Harness<'_, PcbApp>, from: egui::Pos2, to: egui::Pos2, modifiers: Modifiers) {
    h.event(egui::Event::ModifiersChanged(modifiers));
    h.event(egui::Event::PointerMoved(from));
    h.event(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers });
    h.run();
    h.event(egui::Event::PointerMoved(from + (to - from) * 0.5));
    h.run();
    h.event(egui::Event::PointerMoved(to));
    h.run();
    h.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers });
    h.run();
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    h.run();
}

/// Ctrl/Command toggle zones independently; Shift adds, and selecting never changes documents.
#[test]
fn zone_modifier_clicks_keep_multiple_targets() {
    for modifier in [Modifiers::CTRL, Modifiers::COMMAND] {
        let mut h = two_zones();
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let a = at(&h, -15_240_000, 0);
        let b = at(&h, 5_080_000, 0);
        zone_click(&mut h, a, Modifiers::NONE);
        zone_click(&mut h, b, modifier);
        assert_eq!(h.state().views.active.board.zones.selection().len(), 2);
        zone_click(&mut h, a, modifier);
        assert_eq!(h.state().views.active.board.zones.selection().len(), 1);
        zone_click(&mut h, a, Modifiers::SHIFT);
        assert_eq!(h.state().views.active.board.zones.selection().len(), 2);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        let revision = h.state().session.revision();
        h.key_press(Key::Delete);
        h.run();
        assert_eq!(h.state().session.revision(), revision + 1);
        assert!(h.state().session.project().unwrap().boards().next().unwrap().zones().is_empty());
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// A hole edge can be crossed, while containment requires the entire zone.
#[test]
fn zone_box_distinguishes_hole_crossing_from_containment() {
    let mut h = fixture();
    draw(&mut h, true);
    let zone = h.state().session.project().unwrap().boards().next().unwrap().zones()[0].id;
    let hole =
        [[3_000_000, 3_000_000], [6_000_000, 3_000_000], [6_000_000, 6_000_000], [3_000_000, 6_000_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    run(&mut h, pcbcraft_engine::board::zones::SET_ZONE, json!({"zone":zone,"holes":[hole]}));
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();

    let top_left = at(&h, 2_000_000, 2_000_000);
    let bottom_right = at(&h, 7_000_000, 7_000_000);
    zone_box(&mut h, top_left, bottom_right, Modifiers::NONE);
    assert!(h.state().views.active.board.zones.selection().is_empty());

    zone_box(&mut h, bottom_right, top_left, Modifiers::NONE);
    assert!(h.state().views.active.board.zones.selection().contains(&zone));
    h.key_press(Key::Escape);
    h.run();
    assert!(h.state().views.active.board.zones.selection().is_empty());

    let top_left = at(&h, -1_000_000, -1_000_000);
    let bottom_right = at(&h, 11_000_000, 11_000_000);
    zone_box(&mut h, top_left, bottom_right, Modifiers::NONE);
    assert!(h.state().views.active.board.zones.selection().contains(&zone));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Left-to-right boxes contain whole zones, right-to-left crosses edges; modifier boxes combine.
#[test]
fn zone_boxes_follow_direction_modifiers_and_visibility() {
    let mut h = two_zones();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let from = at(&h, -22_860_000, -2_540_000);
    let to = at(&h, 12_700_000, 12_700_000);
    zone_box(&mut h, from, to, Modifiers::NONE);
    assert_eq!(h.state().views.active.board.zones.selection().len(), 2);
    let partial = at(&h, -15_240_000, 2_540_000);
    zone_box(&mut h, from, partial, Modifiers::NONE);
    assert!(h.state().views.active.board.zones.selection().is_empty());
    zone_box(&mut h, partial, from, Modifiers::NONE);
    assert_eq!(h.state().views.active.board.zones.selection().len(), 1);
    zone_box(&mut h, from, to, Modifiers::SHIFT);
    assert_eq!(h.state().views.active.board.zones.selection().len(), 2);
    zone_box(&mut h, partial, from, Modifiers::CTRL);
    assert_eq!(h.state().views.active.board.zones.selection().len(), 1);
    let id = h.state().views.active.id();
    h.state_mut().set_selection_filters(id, &json!({"zones":false})).unwrap();
    zone_box(&mut h, from, to, Modifiers::NONE);
    assert!(h.state().views.active.board.zones.selection().is_empty());
    h.state_mut().set_selection_filters(id, &json!({"zones":true})).unwrap();
    let layer = h.state().views.active.board.active_layer.clone().unwrap();
    h.state_mut().views.active.board.hidden_layers.insert(layer);
    zone_box(&mut h, from, to, Modifiers::NONE);
    assert!(h.state().views.active.board.zones.selection().is_empty());
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// The ordinary shared context menu enables Delete for zone-only groups in either theme.
#[test]
fn zone_context_menu_deletes_the_complete_selection() {
    for theme in [ThemeChoice::Dark, ThemeChoice::Light] {
        let mut h = two_zones();
        h.state_mut().preferences.theme = theme;
        h.run();
        let a = at(&h, -15_240_000, 0);
        let b = at(&h, 5_080_000, 0);
        zone_click(&mut h, a, Modifiers::NONE);
        zone_click(&mut h, b, Modifiers::CTRL);
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let revision = h.state().session.revision();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: b, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
            h.run();
        }
        assert!(!h.get_by_label("Delete").accesskit_node().is_disabled());
        click(&mut h, "Delete");
        assert_eq!(h.state().session.revision(), revision + 1);
        assert!(h.state().session.project().unwrap().boards().next().unwrap().zones().is_empty());
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// The shared context menu can split and remove vertices after drawing a zone. Both writes
/// retain its identity and fill options, and removing a fourth vertex is independently undoable.
#[test]
fn zone_vertex_menu_splits_and_removes_an_edge_point_in_both_themes() {
    for theme in [ThemeChoice::Dark, ThemeChoice::Light] {
        let mut h = fixture();
        h.state_mut().preferences.theme = theme;
        h.run();
        draw(&mut h, true);
        let edge = at(&h, 5_080_000, 0);
        click_canvas_at(&mut h, edge);
        let zones = |h: &Harness<'_, PcbApp>| h.state().session.project().unwrap().boards().next().unwrap().zones().to_vec();
        let original = zones(&h)[0].clone();
        let revision = h.state().session.revision();
        for label in ["Add vertex", "Remove vertex"] {
            for pressed in [true, false] {
                h.event(egui::Event::PointerButton { pos: edge, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
                h.run();
            }
            assert!(!h.get_by_label(label).accesskit_node().is_disabled());
            assert!(!h.get_by_label("Delete").accesskit_node().is_disabled());
            click(&mut h, label);
            let changed = zones(&h).remove(0);
            assert_eq!(changed.id, original.id);
            assert_eq!(changed.options, original.options);
            if label == "Add vertex" {
                assert_eq!(changed.points.len(), original.points.len() + 1);
                assert!(changed.points.contains(&Point { x_nm: 5_080_000, y_nm: 0 }));
            } else {
                assert_eq!(changed, original);
            }
        }
        assert_eq!(h.state().session.revision(), revision + 2);
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
        assert_eq!(zones(&h)[0].points.len(), original.points.len() + 1);
    }
}

/// Modifier clicks preserve other categories in either order; a shared mixed Delete is one edit.
#[test]
fn zones_join_mixed_selection_without_losing_footprints() {
    let mut h = two_zones();
    for (symbol, x) in [("symbol-2", 0), ("symbol-3", 25_400_000)] {
        run(
            &mut h,
            pcbcraft_engine::PLACE_FOOTPRINT,
            json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":x,"y_nm":0}),
        );
    }
    h.run();
    let footprint = h.state().session.project().unwrap().boards().next().unwrap().footprints().last().unwrap().position;
    let fp = at(&h, footprint.x_nm, footprint.y_nm);
    let zone = at(&h, -15_240_000, 0);
    zone_click(&mut h, zone, Modifiers::NONE);
    zone_click(&mut h, fp, Modifiers::CTRL);
    assert_eq!(h.state().views.active.board.selection.len(), 1);
    assert_eq!(h.state().views.active.board.zones.selection().len(), 1);
    zone_click(&mut h, zone, Modifiers::CTRL);
    assert_eq!(h.state().views.active.board.selection.len(), 1);
    assert!(h.state().views.active.board.zones.selection().is_empty());
    zone_click(&mut h, zone, Modifiers::CTRL);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    h.key_press(Key::Delete);
    h.run();
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    assert_eq!(board.zones().len(), 1);
    assert_eq!(board.footprints().count(), 1);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run();
    assert_eq!(h.state().views.active.board.zones.selection().len(), 2);
}

/// Multiple footprints and a full mixed selection move rigidly from an empty-space M pickup.
#[test]
fn board_group_m_moves_all_selected_categories() {
    for mixed in [false, true] {
        let mut h = two_zones();
        for (symbol, x) in [("symbol-2", 0), ("symbol-3", 25_400_000)] {
            run(
                &mut h,
                pcbcraft_engine::PLACE_FOOTPRINT,
                json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":x,"y_nm":0}),
            );
        }
        h.run();
        if mixed {
            let board = h.state().session.project().unwrap().boards().next().unwrap();
            let layer = board.zones()[0].layers[0];
            let outline = board.layers().into_iter().find(|l| l.purpose == pcbcraft_engine::board::setup::LayerPurpose::Outline).unwrap().id;
            run(
                &mut h,
                pcbcraft_engine::ADD_DRAWING,
                json!({"layer":outline,"closed":false,"points":[{"x_nm":0,"y_nm":15_240_000},{"x_nm":10_160_000,"y_nm":15_240_000}]}),
            );
            run(
                &mut h,
                pcbcraft_engine::ADD_TRACKS,
                json!({"layer":layer,"width_nm":250_000,"points":[{"x_nm":0,"y_nm":20_320_000},{"x_nm":10_160_000,"y_nm":20_320_000}]}),
            );
            run(&mut h, pcbcraft_engine::ADD_VIA, json!({"at":{"x_nm":10_160_000,"y_nm":20_320_000}}));
            h.run();
            h.state_mut().select_all_board();
        } else {
            let ids = h.state().session.project().unwrap().boards().next().unwrap().footprint_ids().collect();
            h.state_mut().views.active.board.selection = ids;
        }
        h.run();
        let before = h.state().session.snapshot().unwrap();
        let bytes = encode_documents(before.clone()).unwrap();
        let revision = h.state().session.revision();
        let start = at(&h, -5_080_000, -5_080_000);
        let end = at(&h, 0, -2_540_000);
        h.hover_at(start);
        h.run();
        h.key_press(Key::M);
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
        h.hover_at(end);
        h.run();
        click_canvas_at(&mut h, end);
        assert_eq!(h.state().message, None);
        assert_eq!(h.state().session.revision(), revision + 1);
        let after = h.state().session.snapshot().unwrap();
        let old = before.boards().next().unwrap();
        let new = after.boards().next().unwrap();
        for (a, b) in old.footprints().zip(new.footprints()) {
            assert_eq!(b.position, Point { x_nm: a.position.x_nm + 5_080_000, y_nm: a.position.y_nm + 2_540_000 }, "mixed={mixed}");
        }
        for (a, b) in old.zones().iter().zip(new.zones()) {
            for (a, b) in a.points.iter().zip(&b.points) {
                assert_eq!(*b, if mixed { Point { x_nm: a.x_nm + 5_080_000, y_nm: a.y_nm + 2_540_000 } } else { *a });
            }
        }
        if mixed {
            for (a, b) in old.drawings().iter().zip(new.drawings()) {
                for (a, b) in a.points.iter().zip(b.points) {
                    assert_eq!(b, Point { x_nm: a.x_nm + 5_080_000, y_nm: a.y_nm + 2_540_000 });
                }
            }
            for (a, b) in old.tracks().iter().zip(new.tracks()) {
                assert_eq!(b.start, Point { x_nm: a.start.x_nm + 5_080_000, y_nm: a.start.y_nm + 2_540_000 });
                assert_eq!(b.end, Point { x_nm: a.end.x_nm + 5_080_000, y_nm: a.end.y_nm + 2_540_000 });
            }
            for (a, b) in old.vias().iter().zip(new.vias()) {
                assert_eq!(b.at, Point { x_nm: a.at.x_nm + 5_080_000, y_nm: a.at.y_nm + 2_540_000 });
            }
        }
        assert_eq!(new.footprints().count(), old.footprints().count());
        let after_bytes = encode_documents(after.clone()).unwrap();
        assert_eq!(encode_documents(pcbcraft_engine::persistence::decode_documents(&after_bytes).unwrap()).unwrap(), after_bytes);
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
    }
}

/// View overlay toggles change presentation only, so a pending group Move survives them and
/// still places; hiding a physical layer remains a cancellation (see the test below).
#[test]
fn board_group_move_survives_view_overlay_toggles() {
    let mut h = two_zones();
    h.state_mut().select_all_board();
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let start = at(&h, -5_080_000, -5_080_000);
    let end = at(&h, 0, -2_540_000);
    h.hover_at(start);
    h.run();
    h.key_press(Key::M);
    h.run();
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    h.state_mut().run_window_command(&ctx, "view.set_dim_inactive_layers", &json!({"view":view,"dim":true})).unwrap();
    h.state_mut().views.active.board.set_net_colors_visible(false);
    h.hover_at(end);
    h.run();
    assert!(h.state().views.active.board.movement.active(), "overlay toggles keep the pickup");
    click_canvas_at(&mut h, end);
    assert_ne!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before, "the move still places");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn automatic_review_waits_for_group_pickup_but_not_a_hidden_cancelled_release() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = two_zones();
    manufacturing::queue_canvas_export(&mut h);
    h.state_mut().select_all_board();
    h.run();
    let start = at(&h, -5_080_000, -5_080_000);
    h.hover_at(start);
    h.run();
    h.key_press(Key::M);
    h.run();
    assert!(h.state().views.active.board.movement.has_pending_edit());
    manufacturing::finish_canvas_export(&mut h, dir.path());
    let board = h.state().views.active.id();
    h.state_mut().apply_workspace(board, Workspace::Schematic, pcbcraft_chrome::workspace::Placement::Here);
    let schematic = h.state().views.active.id();
    assert_ne!(board, schematic);
    let movement = &h.state().views.view(board).unwrap().board.movement;
    assert!(movement.active() && !movement.has_pending_edit());
    manufacturing::assert_canvas_review(&mut h, schematic);
}

/// Cancellation and authority changes discard the whole pickup; a fresh M at the same revision
/// captures its new pointer anchor rather than reusing the cancelled gesture's cached origin.
#[test]
fn board_group_move_cancellation_and_stale_authority_are_atomic() {
    for reason in ["escape", "secondary", "focus", "revision", "filter", "hidden"] {
        let mut h = two_zones();
        h.state_mut().select_all_board();
        h.run();
        let items = crate::board_clipboard::selection(&h.state().views.active.board, h.state().session.project().unwrap());
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let start = at(&h, -5_080_000, -5_080_000);
        let end = at(&h, 0, -2_540_000);
        h.hover_at(start);
        h.run();
        h.key_press(Key::M);
        h.run();
        assert!(h.state().views.active.board.movement.active(), "{reason}");
        h.hover_at(end);
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        match reason {
            "escape" => h.key_press(Key::Escape),
            "secondary" => {
                for pressed in [true, false] {
                    h.event(egui::Event::PointerButton { pos: end, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
                    h.run();
                }
            }
            "focus" => h.event(egui::Event::WindowFocused(false)),
            "revision" => run(&mut h, "project.rename", json!({"name":"Unrelated edit during group pickup"})),
            "filter" => {
                let id = h.state().views.active.id();
                h.state_mut().set_selection_filters(id, &json!({"zones":false})).unwrap();
            }
            "hidden" => {
                let layer = h.state().views.active.board.active_layer.clone().unwrap();
                h.state_mut().views.active.board.hidden_layers.insert(layer);
            }
            _ => panic!("Unknown test cancellation reason {reason}"),
        }
        h.run();
        let cancelled = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        h.event(egui::Event::WindowFocused(true));
        h.run();
        assert!(!h.state().views.active.board.movement.active(), "{reason}");
        click_canvas_at(&mut h, end);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), cancelled);
        if reason == "escape" {
            h.state_mut().select_board_items(items);
            h.run();
            h.hover_at(end);
            h.run();
            h.key_press(Key::M);
            h.run();
            assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
            let next = at(&h, 5_080_000, 0);
            h.hover_at(next);
            h.run();
            click_canvas_at(&mut h, next);
            let points = &h.state().session.project().unwrap().boards().next().unwrap().zones()[0].points;
            let old = pcbcraft_engine::persistence::decode_documents(&before).unwrap();
            assert_eq!(points[0].x_nm, old.boards().next().unwrap().zones()[0].points[0].x_nm + 5_080_000);
        }
    }
}

/// The shared ribbon exposes group pickup too; its off-canvas invocation uses a selected anchor.
#[test]
fn board_group_ribbon_move_places_the_whole_zone_selection() {
    let mut h = two_zones();
    h.state_mut().select_all_board();
    h.run();
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    let first = before.boards().next().unwrap().zones()[0].points[0];
    assert!(!h.get_by_label("Move selected PCB items or text").accesskit_node().is_disabled());
    click(&mut h, "Move selected PCB items or text");
    assert!(h.state().views.active.board.movement.active());
    let destination = at(&h, first.x_nm + 5_080_000, first.y_nm + 2_540_000);
    click_canvas_at(&mut h, destination);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    let after = h.state().session.project().unwrap().boards().next().unwrap();
    for (old, new) in before.boards().next().unwrap().zones().iter().zip(after.zones()) {
        assert_eq!(new.points[0], Point { x_nm: old.points[0].x_nm + 5_080_000, y_nm: old.points[0].y_nm + 2_540_000 });
    }
}

/// The island policy checkbox commits one authored edit, and Undo restores the exact bytes.
#[test]
fn zone_unconnected_island_checkbox_commits_once_and_undoes() {
    let mut h = fixture();
    draw(&mut h, true);
    let edge = at(&h, 5_080_000, 0);
    click_canvas_at(&mut h, edge);
    h.state_mut().views.active.board.properties_collapsed = false;
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    h.get_by_role_and_label(Role::CheckBox, "Remove unconnected islands").scroll_to_me();
    h.run();
    h.get_by_role_and_label(Role::CheckBox, "Remove unconnected islands").click();
    h.run();
    assert_eq!(h.state().session.revision(), revision + 1);
    assert!(h.state().session.project().unwrap().boards().next().unwrap().zones()[0].options.remove_unconnected_islands);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// The unconnected-island area limit commits in mm² through the shared field. Turning on removal
/// of every unconnected island hides the limit and clears it in the same edit.
#[test]
fn zone_unconnected_island_area_limit_clears_when_every_unconnected_island_is_removed() {
    let label = "Unconnected island area limit";
    let mut h = fixture();
    draw(&mut h, true);
    let edge = at(&h, 5_080_000, 0);
    click_canvas_at(&mut h, edge);
    h.state_mut().views.active.board.properties_collapsed = false;
    h.run();
    let options = |h: &Harness<'_, PcbApp>| h.state().session.project().unwrap().boards().next().unwrap().zones()[0].options.clone();
    let revision = h.state().session.revision();
    h.get_by_role_and_label(Role::TextInput, label).scroll_to_me();
    h.run();
    h.get_by_role_and_label(Role::TextInput, label).click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.get_by_role_and_label(Role::TextInput, label).type_text("2");
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(options(&h).min_unconnected_island_area_nm2, 2_000_000_000_000);
    let limited = encode_documents(h.state().session.snapshot().unwrap()).unwrap();

    h.get_by_role_and_label(Role::CheckBox, "Remove unconnected islands").scroll_to_me();
    h.run();
    h.get_by_role_and_label(Role::CheckBox, "Remove unconnected islands").click();
    h.run();
    assert_eq!(h.state().session.revision(), revision + 2);
    assert!(options(&h).remove_unconnected_islands);
    assert_eq!(options(&h).min_unconnected_island_area_nm2, 0);
    assert!(h.query_by_role_and_label(Role::TextInput, label).is_none());
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), limited);
}

/// A new zone has a 0.15 mm minimum width. The checkbox turns it off and on again at that value,
/// and the length field edits it. A width above the spoke width shows the spoke warning beside
/// the field, and Undo restores the exact bytes.
#[test]
fn zone_minimum_width_enables_edits_and_undoes() {
    let mut h = fixture();
    draw(&mut h, true);
    let edge = at(&h, 5_080_000, 0);
    click_canvas_at(&mut h, edge);
    h.state_mut().views.active.board.properties_collapsed = false;
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    let width = |h: &Harness<'_, PcbApp>| h.state().session.project().unwrap().boards().next().unwrap().zones()[0].options.min_width_nm;
    assert_eq!(width(&h), 150_000);
    h.get_by_role_and_label(Role::CheckBox, "Minimum copper width").scroll_to_me();
    h.run();
    for (step, expected) in [(1, 0), (2, 150_000)] {
        h.get_by_role_and_label(Role::CheckBox, "Minimum copper width").click();
        h.run();
        assert_eq!(h.state().session.revision(), revision + step);
        assert_eq!(width(&h), expected);
    }
    h.get_by_role_and_label(Role::TextInput, "Minimum copper width").scroll_to_me();
    h.run();
    h.get_by_role_and_label(Role::TextInput, "Minimum copper width").click();
    h.run();
    h.get_by_role_and_label(Role::TextInput, "Minimum copper width").type_text("0.2 mm");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state().message, None);
    assert_eq!(width(&h), 200_000);
    assert_eq!(h.state().session.revision(), revision + 3);
    let warning = pcbcraft_engine::board::zones::SettingWarning::MinWidthExceedsSpokeWidth.message();
    assert!(h.query_by_label(warning).is_none(), "0.2 mm keeps the 0.3 mm spoke width");
    h.get_by_role_and_label(Role::TextInput, "Minimum copper width").click();
    h.run();
    h.get_by_role_and_label(Role::TextInput, "Minimum copper width").type_text("0.4 mm");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(width(&h), 400_000);
    assert!(h.query_by_label(warning).is_some(), "0.4 mm draws the 0.3 mm spokes at 0.4 mm");
    for _ in 0..4 {
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
    }
    assert_eq!(width(&h), 150_000);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Choosing Hatched fills the zone with a grid whose width, gap and angle are then edited one
/// step at a time. Undo restores the exact bytes, which carry nothing of a solid fill.
#[test]
fn zone_fill_style_switches_to_a_hatch_and_back() {
    let mut h = fixture();
    draw(&mut h, true);
    let edge = at(&h, 5_080_000, 0);
    click_canvas_at(&mut h, edge);
    h.state_mut().views.active.board.properties_collapsed = false;
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let hatch = |h: &Harness<'_, PcbApp>| h.state().session.project().unwrap().boards().next().unwrap().zones()[0].options.hatch;
    h.get_by_role_and_label(Role::ComboBox, "Fill").scroll_to_me();
    h.run();
    h.get_by_role_and_label(Role::ComboBox, "Fill").click();
    h.run();
    click(&mut h, "Hatched");
    assert_eq!(json!(hatch(&h)), json!({"line_width_nm":250_000,"gap_nm":500_000,"angle_mdeg":0}));
    for (field, text) in [("Hatch line width", "0.3 mm"), ("Hatch gap", "0.9 mm"), ("Hatch angle", "45")] {
        h.get_by_role_and_label(Role::TextInput, field).scroll_to_me();
        h.run();
        h.get_by_role_and_label(Role::TextInput, field).click();
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.get_by_role_and_label(Role::TextInput, field).type_text(text);
        h.run();
        h.key_press(Key::Enter);
        h.run();
        assert_eq!(h.state().message, None, "{field}");
    }
    assert_eq!(json!(hatch(&h)), json!({"line_width_nm":300_000,"gap_nm":900_000,"angle_mdeg":45_000}));
    for _ in 0..4 {
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
    }
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// On a board whose minimum track width is wider than the usual 0.25 mm, choosing Hatched starts
/// at that minimum, so the engine accepts the first grid and the hatch fields stay visible.
#[test]
fn zone_hatch_starts_at_the_board_minimum_width() {
    let mut h = fixture();
    let board = h.state().session.project().unwrap().board_target().unwrap().board;
    let rules = pcbcraft_engine::board::rules::Values { min_track_width_nm: 400_000, preferred_track_width_nm: 500_000, ..Default::default() };
    run(&mut h, pcbcraft_engine::SET_RULES, json!({"board":board,"rules":rules}));
    draw(&mut h, true);
    let edge = at(&h, 5_080_000, 0);
    click_canvas_at(&mut h, edge);
    h.state_mut().views.active.board.properties_collapsed = false;
    h.run();
    let hatch = |h: &Harness<'_, PcbApp>| h.state().session.project().unwrap().boards().next().unwrap().zones()[0].options.hatch;
    h.get_by_role_and_label(Role::ComboBox, "Fill").scroll_to_me();
    h.run();
    h.get_by_role_and_label(Role::ComboBox, "Fill").click();
    h.run();
    click(&mut h, "Hatched");
    assert_eq!(h.state().message, None);
    assert_eq!(json!(hatch(&h)), json!({"line_width_nm":400_000,"gap_nm":500_000,"angle_mdeg":0}));
    h.run();
    h.get_by_role_and_label(Role::TextInput, "Hatch line width");
}

/// Open the canvas context menu at a canvas position.
fn zone_menu(h: &mut Harness<'_, PcbApp>, at: egui::Pos2) {
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        h.run();
    }
}

fn zones(h: &Harness<'_, PcbApp>) -> Vec<pcbcraft_engine::board::zones::Zone> {
    h.state().session.project().unwrap().boards().next().unwrap().zones().to_vec()
}

/// A line drawn after Split zone divides the selected zone in one undoable edit and leaves the tool.
#[test]
fn split_zone_divides_along_the_drawn_line() {
    let mut h = fixture();
    draw(&mut h, true);
    let edge = at(&h, 5_080_000, 0);
    click_canvas_at(&mut h, edge);
    let before = zones(&h);
    let revision = h.state().session.revision();
    zone_menu(&mut h, edge);
    click(&mut h, "Split zone");
    assert_eq!(h.state().session.revision(), revision, "choosing the tool changes nothing");
    for (x, y) in [(5_080_000, -2_540_000), (5_080_000, 12_700_000)] {
        let p = at(&h, x, y);
        click_canvas_at(&mut h, p);
    }
    h.key_press(Key::Enter);
    h.run();
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    assert_eq!(h.state().session.revision(), revision + 1);
    let after = zones(&h);
    assert_eq!(after.len(), 2);
    assert!(after.iter().any(|zone| zone.id == before[0].id));
    assert!(after.iter().all(|zone| zone.net == before[0].net && zone.options == before[0].options));
    assert!(h.state().views.active.board.zones.tool.is_none() && h.state().views.active.board.zones.reshape().is_none());
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(zones(&h), before);
}

/// A zone in view can be split while the active layer is another, hidden one. Hiding the zone's
/// own layer leaves the tool.
#[test]
fn split_zone_needs_the_zone_in_view_not_the_active_layer() {
    let mut h = fixture();
    draw(&mut h, true);
    let edge = at(&h, 5_080_000, 0);
    click_canvas_at(&mut h, edge);
    let before = zones(&h);
    let own = before[0].layers[0];
    let other = {
        let view = h.state().session.project().unwrap().boards().next().unwrap();
        view.setup().unwrap().copper_stack().map(|copper| copper.layer).find(|layer| *layer != own).unwrap()
    };
    let board = &mut h.state_mut().views.active.board;
    board.active_layer = Some(other.to_string());
    board.hidden_layers.insert(other.to_string());
    h.run();
    for hide in [true, false] {
        zone_menu(&mut h, edge);
        click(&mut h, "Split zone");
        for (x, y) in [(5_080_000, -2_540_000), (5_080_000, 12_700_000)] {
            let p = at(&h, x, y);
            click_canvas_at(&mut h, p);
        }
        assert!(h.state().views.active.board.zones.reshape().is_some());
        if hide {
            h.state_mut().views.active.board.hidden_layers.insert(own.to_string());
            h.run();
            assert!(h.state().views.active.board.zones.reshape().is_none());
            h.state_mut().views.active.board.hidden_layers.remove(&own.to_string());
            h.run();
            click_canvas_at(&mut h, edge);
        }
    }
    h.key_press(Key::Enter);
    h.run();
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    assert_eq!(zones(&h).len(), 2);
}

/// Subtract shape from zone closes the drawn corners, and a refused shape stays on the canvas.
#[test]
fn subtract_shape_removes_the_drawn_area() {
    let mut h = fixture();
    draw(&mut h, true);
    let edge = at(&h, 5_080_000, 0);
    click_canvas_at(&mut h, edge);
    let before = zones(&h);
    zone_menu(&mut h, edge);
    click(&mut h, "Subtract shape from zone");
    for (x, y) in [(2_540_000, 2_540_000), (7_620_000, 2_540_000), (7_620_000, 7_620_000)] {
        let p = at(&h, x, y);
        click_canvas_at(&mut h, p);
    }
    h.key_press(Key::Enter);
    h.run();
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    let after = zones(&h);
    assert_eq!((after.len(), after[0].id, after[0].holes.len()), (1, before[0].id, 1));

    let edge = at(&h, 5_080_000, 0);
    click_canvas_at(&mut h, edge);
    zone_menu(&mut h, edge);
    click(&mut h, "Subtract shape from zone");
    for (x, y) in [(-10_160_000, 2_540_000), (-5_080_000, 2_540_000), (-5_080_000, 7_620_000)] {
        let p = at(&h, x, y);
        click_canvas_at(&mut h, p);
    }
    h.key_press(Key::Enter);
    h.run();
    assert!(h.state().message.as_ref().is_some_and(|message| message.contains("does not overlap")), "{:?}", h.state().message);
    assert_eq!(zones(&h), after);
    assert!(h.state().views.active.board.zones.reshape().is_some(), "the shape can still be corrected");
}

/// Escape leaves the reshape tool without changing the zone, so the next zone drawn is a new one.
#[test]
fn escape_leaves_the_zone_shape_tool() {
    let mut h = fixture();
    draw(&mut h, true);
    let edge = at(&h, 5_080_000, 0);
    click_canvas_at(&mut h, edge);
    let before = zones(&h);
    zone_menu(&mut h, edge);
    click(&mut h, "Split zone");
    h.key_press(Key::Escape);
    h.run();
    assert!(h.state().views.active.board.zones.reshape().is_none());
    assert_eq!(zones(&h), before);
}

/// A zone can be copied to another copper layer and a zone on several layers taken apart.
#[test]
fn zones_copy_to_a_layer_and_split_by_layer() {
    let mut h = fixture();
    draw(&mut h, true);
    let copper: Vec<_> = {
        let view = h.state().session.project().unwrap().boards().next().unwrap();
        view.setup().unwrap().copper_stack().map(|copper| copper.layer).collect()
    };
    let edge = at(&h, 5_080_000, 0);
    click_canvas_at(&mut h, edge);
    let before = zones(&h);
    let other = *copper.iter().find(|layer| !before[0].on_layer(**layer)).unwrap();
    zone_menu(&mut h, edge);
    assert!(h.query_by_label("Split zone by layer").is_none());
    click(&mut h, "Copy zone to layer");
    let name = {
        let view = h.state().session.project().unwrap().boards().next().unwrap();
        view.layers().into_iter().find(|layer| layer.id == other).unwrap().name.clone()
    };
    h.get_all_by_label(&name).last().unwrap().click();
    h.run();
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    let copies = zones(&h);
    assert_eq!(copies.len(), 2);
    let copy = copies.iter().find(|zone| zone.id != before[0].id).unwrap();
    assert_eq!((&copy.layers, &copy.points, copy.net), (&vec![other], &before[0].points, before[0].net));
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(zones(&h), before);

    run(&mut h, pcbcraft_engine::board::zones::SET_ZONE, json!({"zone":before[0].id,"layers":copper}));
    h.run();
    click_canvas_at(&mut h, edge);
    zone_menu(&mut h, edge);
    click(&mut h, "Split zone by layer");
    let split = zones(&h);
    assert_eq!(split.len(), 2);
    assert!(split.iter().all(|zone| zone.layers.len() == 1 && zone.points == before[0].points));
}

/// Touching zones merge at once when their settings agree; otherwise the menu asks which to keep.
#[test]
fn merge_zones_asks_only_when_settings_differ() {
    for differing in [false, true] {
        let mut h = two_zones();
        let [one, two] = [zones(&h)[0].clone(), zones(&h)[1].clone()];
        // Two rectangles that share an edge: one spans 0–10.16 mm, the other ends where it starts.
        let left = if one.points.iter().any(|p| p.x_nm < 0) { one } else { two };
        let points: Vec<_> = left.points.iter().map(|p| Point { x_nm: p.x_nm + 10_160_000, y_nm: p.y_nm }).collect();
        run(&mut h, pcbcraft_engine::board::zones::SET_ZONE, json!({"zone":left.id,"points":points}));
        if differing {
            let mut options = serde_json::to_value(&left.options).unwrap();
            options["priority"] = json!(3);
            run(&mut h, pcbcraft_engine::board::zones::SET_ZONE, json!({"zone":left.id,"options":options}));
        }
        h.run();
        let (a, b) = (at(&h, -5_080_000, 0), at(&h, 5_080_000, 0));
        zone_click(&mut h, a, Modifiers::NONE);
        zone_click(&mut h, b, Modifiers::CTRL);
        let revision = h.state().session.revision();
        zone_menu(&mut h, b);
        click(&mut h, "Merge zones");
        if differing {
            assert_eq!(h.state().session.revision(), revision, "the settings to keep are chosen first");
            click(&mut h, "Keep priority 3");
        }
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
        assert_eq!(h.state().session.revision(), revision + 1);
        let merged = zones(&h);
        assert_eq!((merged.len(), merged[0].points.len()), (1, 4));
        assert_eq!(merged[0].options.priority, if differing { 3 } else { 0 });
    }
}
