//! Via assignment acceptance uses ordinary placement/Properties controls and canvas input.
use super::board_tracks::{at, routable, vias};
use super::*;
use pcbcraft_engine::{persistence::encode_documents, schematic::Point};

/// Add a named singleton through the shared command so chooser rows use a stable readable name.
fn ground(h: &mut Harness<'_, PcbApp>) {
    let revision = h.state().session.revision();
    h.state_mut()
        .run(pcbcraft_engine::net_labels::ADD, &json!({"name":"GND","style":"global","x_nm":-50_000_000,"y_nm":0,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
}
/// Choose net intent through the shared searchable form, then explicitly confirm.
fn choose(h: &mut Harness<'_, PcbApp>, field: &str, option: &str) {
    click(h, field);
    assert!(
        matches!(h.state().dialog, Dialog::ViaNet(_)),
        "dialog={:?} message={:?} via={}",
        h.state().dialog,
        h.state().message,
        h.state().views.active.board.tracks.via_tool
    );
    if option == "Automatic" {
        click(h, "Choose automatic net");
    } else {
        h.get_by_label("Search nets").type_text(option);
        h.run();
        click(h, &format!("Choose net {option}"));
    }
    click(h, "Use net");
    if field == "Via net" {
        settle_properties(h);
    }
}

/// Wait for an existing-via Properties edit, including no-ops, to leave preparation before
/// inspecting state or sending Undo. A pre-existing via does not imply publication is complete.
fn settle_properties(h: &mut Harness<'_, PcbApp>) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while h.state().views.active.board.tracks.committing() {
        assert!(std::time::Instant::now() < deadline, "via Properties edit did not publish: {:?}", h.state().message);
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    h.run();
    assert_eq!(h.state().message, None);
}
/// Wait only for the already submitted bounded native preparation, without sending further input.
fn settle(h: &mut Harness<'_, PcbApp>) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while h.state().views.active.board.tracks.busy() && vias(h).is_empty() {
        assert!(std::time::Instant::now() < deadline, "via preparation did not settle");
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    h.run();
}
/// Place a via with real canvas input and end repeat placement so ordinary selection is available.
fn place(h: &mut Harness<'_, PcbApp>) {
    let p = at(h, Point { x_nm: 5_080_000, y_nm: 5_080_000 });
    click_canvas_at(h, p);
    settle(h);
    assert_eq!(vias(h).len(), 1, "{:?}", h.state().message);
    h.key_press(Key::Escape);
    h.run();
}

/// An Automatic click in a zone takes the net class's dimensions when no size was chosen.
#[test]
fn automatic_via_uses_inherited_zone_net_dimensions() {
    let mut h = routable();
    let project = h.state().session.project().unwrap();
    let registry = project.inspect_net_registry().unwrap();
    let target = json!({"kind":"derived","anchor":registry["nets"][0]["anchor"]});
    let layer = h.state().views.active.board.active_layer.clone().unwrap();
    let run = |h: &mut Harness<'_, PcbApp>, command, mut params: Value| {
        params["expected_revision"] = json!(h.state().session.revision());
        h.state_mut().run(command, &params);
        assert_eq!(h.state().message, None);
    };
    run(
        &mut h,
        pcbcraft_engine::net_classes::CREATE,
        json!({"name":"Ground vias","rules":{"min_via_diameter_nm":800_000,"preferred_via_diameter_nm":1_000_000,"preferred_via_drill_nm":400_000}}),
    );
    let class = h.state().session.project().unwrap().net_classes().definitions.iter().find(|class| class.name == "Ground vias").unwrap().id;
    run(&mut h, pcbcraft_engine::nets::SET_CLASSES, json!({"target":target,"classes":[class]}));
    run(
        &mut h,
        pcbcraft_engine::board::zones::ADD_ZONE,
        json!({"layer":layer,"target":target,"points":[
            {"x_nm":3_000_000,"y_nm":3_000_000},{"x_nm":8_000_000,"y_nm":3_000_000},
            {"x_nm":8_000_000,"y_nm":8_000_000},{"x_nm":3_000_000,"y_nm":8_000_000}
        ]}),
    );
    h.run();
    click(&mut h, "Place vias");
    assert_eq!(h.get_by_label("Via placement net").value().as_deref(), Some("Automatic"));
    place(&mut h);
    let via = &vias(&h)[0];
    let view = h.state().session.project().unwrap().boards().next().unwrap();
    assert_eq!(via.net_assignment.unwrap().net, view.zones()[0].net);
    assert_eq!((via.diameter_nm, via.drill_nm), (1_000_000, 400_000));
}

/// Choosing a placement net authors nothing until the click; Properties clears/sets one undo step.
#[test]
fn via_assignment_controls_place_clear_and_restore_history() {
    for theme in [ThemeChoice::Dark, ThemeChoice::Light] {
        let mut h = routable();
        h.state_mut().preferences.theme = theme;
        ground(&mut h);
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        h.state_mut().start_via();
        h.run();
        choose(&mut h, "Via placement net", "GND");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        place(&mut h);
        let via = vias(&h)[0].clone();
        assert!(via.net_assignment.is_some());
        let project = h.state().session.project().unwrap();
        let view = project.boards().next().unwrap();
        assert_eq!(view.copper_nets().unwrap()[&via.id], "GND");
        assert_eq!(view.inspect_vias()[0]["connected_to_pad"], false);
        h.state_mut().views.active.board.tracks.selected.insert(via.id);
        h.state_mut().views.active.board.properties_collapsed = false;
        h.run();
        let saved = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        choose(&mut h, "Via net", "Automatic");
        assert!(vias(&h)[0].net_assignment.is_none());
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), saved);
        choose(&mut h, "Via net", "GND");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), saved, "same identity is a no-op");
    }
}

/// Dismissing the search form or placement leaves native bytes/history untouched; new projects reset intent.
#[test]
fn via_assignment_cancel_and_project_replacement_preserve_authority() {
    let mut h = routable();
    ground(&mut h);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    h.state_mut().start_via();
    h.run();
    click(&mut h, "Via placement net");
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    if !h.state().views.active.board.tracks.via_tool {
        h.state_mut().start_via();
        h.run();
    }
    choose(&mut h, "Via placement net", "GND");
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    h.state_mut().start_via();
    h.run();
    choose(&mut h, "Via placement net", "GND");
    assert!(h.state().views.active.board.tracks.via_tool);
    assert!(h.state().views.active.board.tracks.via_target.is_some());
    h.state_mut().run("project.new", &json!({"create_board":true}));
    h.run();
    assert!(!h.state().views.active.board.tracks.via_tool);
    assert!(h.state().views.active.board.tracks.via_target.is_none());
}

/// The fourth ribbon field participates in the existing compact wrapping layout in both themes.
#[test]
fn via_net_picker_fits_compact_and_wide_ribbons() {
    for (size, theme) in [(egui::vec2(1600., 1000.), ThemeChoice::Dark), (egui::vec2(700., 700.), ThemeChoice::Light)] {
        let mut h = routable();
        ground(&mut h);
        h.set_size(size);
        h.state_mut().preferences.theme = theme;
        h.run();
        h.state_mut().start_via();
        h.run();
        assert!(fully_visible(&h, "Via placement net"));
        choose(&mut h, "Via placement net", "GND");
        assert!(h.state().views.active.board.tracks.via_target.is_some());
        assert!(fully_visible(&h, "Via placement net"));
    }
}

/// A split peer keeps its own placement policy while both panes inspect the committed via identity.
#[test]
fn split_via_placement_choices_stay_view_local() {
    let mut h = routable();
    ground(&mut h);
    click(&mut h, "Choose workspace");
    click(&mut h, "Open PCB Layout beside current view");
    let views = h.state().views.hosts[&crate::editor_layout::HostId::ROOT].layout.visible_views();
    assert_eq!(views.len(), 2);
    let ctx = h.ctx.clone();
    h.state_mut().activate_editor(&ctx, views[0]);
    h.run();
    h.state_mut().start_via();
    h.run();
    choose(&mut h, "Via placement net", "GND");
    assert!(h.state().views.view(views[0]).unwrap().board.tracks.via_target.is_some());
    assert!(h.state().views.view(views[1]).unwrap().board.tracks.via_target.is_none());
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.state_mut().activate_editor(&ctx, views[1]);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    h.state_mut().start_via();
    h.run();
    assert!(h.state().views.active.board.tracks.via_target.is_none());
}

/// A Properties chooser cannot apply to a selection replaced while the form is open.
#[test]
fn via_net_properties_reject_replaced_selection() {
    let mut h = routable();
    ground(&mut h);
    h.state_mut().start_via();
    h.run();
    place(&mut h);
    let id = vias(&h)[0].id;
    h.state_mut().views.active.board.tracks.selected.insert(id);
    h.state_mut().views.active.board.properties_collapsed = false;
    h.run();
    click(&mut h, "Via net");
    click(&mut h, "Choose net GND");
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.state_mut().views.active.board.tracks.selected.clear();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// A focus-loss width commit wins a same-frame net-button click; reopening after publication
/// captures the resulting revision, so neither the numeric edit nor a stale chooser can win later.
#[test]
fn width_commit_precedes_same_frame_via_net_picker() {
    let mut h = routable();
    h.state_mut().preferences.units = pcbcraft_chrome::units::Unit::Mm;
    ground(&mut h);
    h.state_mut().start_via();
    h.run();
    place(&mut h);
    let layer = h.state().views.active.board.active_layer.clone().unwrap();
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_TRACKS,
        &json!({"layer":layer,"width_nm":250_000,
        "points":[{"x_nm":15_000_000,"y_nm":10_000_000},{"x_nm":20_000_000,"y_nm":10_000_000}],"expected_revision":revision}),
    );
    let via = vias(&h)[0].id;
    let track = super::board_tracks::tracks(&h)[0].id;
    h.state_mut().views.active.board.tracks.selected = std::collections::BTreeSet::from([track, via]);
    h.state_mut().views.active.board.properties_collapsed = false;
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    click(&mut h, "Selected track width");
    h.get_by_label("Selected track width").type_text("0.4");
    h.run();
    click(&mut h, "Via net");
    assert!(matches!(h.state().dialog, Dialog::None), "finish the numeric commit before opening a modal");
    settle_properties(&mut h);
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(super::board_tracks::tracks(&h)[0].width_nm, 400_000);
    let resized = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    choose(&mut h, "Via net", "GND");
    assert!(vias(&h)[0].net_assignment.is_some());
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), resized);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Add a global label for `name` and return the derived target of its net.
pub(super) fn named_net(h: &mut Harness<'_, PcbApp>, name: &str, y_nm: i64) -> Value {
    let revision = h.state().session.revision();
    h.state_mut()
        .run(pcbcraft_engine::net_labels::ADD, &json!({"name":name,"style":"global","x_nm":-50_000_000,"y_nm":y_nm,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    let rows = h.state().session.project().unwrap().inspect_net_registry().unwrap();
    let row = rows["nets"].as_array().unwrap().iter().find(|row| row["name"] == name).unwrap().clone();
    json!({"kind":"derived","anchor":row["anchor"]})
}

/// Copper layer names and IDs of the fixture board, in stack order.
pub(super) fn copper_layers(h: &Harness<'_, PcbApp>) -> Vec<(String, String)> {
    let project = h.state().session.project().unwrap();
    let board = project.boards().next().unwrap();
    board
        .layers()
        .into_iter()
        .filter(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper)
        .map(|layer| (layer.id.to_string(), layer.name))
        .collect()
}

/// Author a zone of `target` on `layer` around the placement point used by [`place`].
pub(super) fn zone_at_placement(h: &mut Harness<'_, PcbApp>, target: &Value, layer: &str) {
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::board::zones::ADD_ZONE,
        &json!({"layer":layer,"target":target,"expected_revision":revision,"points":[
            {"x_nm":3_000_000,"y_nm":3_000_000},{"x_nm":8_000_000,"y_nm":3_000_000},
            {"x_nm":8_000_000,"y_nm":8_000_000},{"x_nm":3_000_000,"y_nm":8_000_000}
        ]}),
    );
    assert_eq!(h.state().message, None);
    h.run();
}

/// A Via tool click inside zones of GND and VCC (on one layer or on both) opens a menu
/// with one row per net naming its zone layer, and leaves the board unchanged. With two
/// layers, VCC's zone is on a layer other than the active one, and that layer is hidden.
fn open_zone_chooser(h: &mut Harness<'_, PcbApp>, same_layer: bool) -> (String, String) {
    let gnd = named_net(h, "GND", 0);
    let vcc = named_net(h, "VCC", 10_000_000);
    let layers = copper_layers(h);
    let active = h.state().views.active.board.active_layer.clone().unwrap();
    let first = layers.iter().find(|layer| layer.0 == active).unwrap();
    let second = if same_layer { first } else { layers.iter().find(|layer| layer.0 != active).unwrap() };
    zone_at_placement(h, &gnd, &first.0);
    zone_at_placement(h, &vcc, &second.0);
    if !same_layer {
        h.state_mut().views.active.board.hidden_layers.insert(second.0.clone());
    }
    h.state_mut().start_via();
    h.run();
    let revision = h.state().session.revision();
    // Off the grid point, so the click pixel and the snapped via point differ.
    let p = at(h, Point { x_nm: 5_080_000, y_nm: 5_080_000 }) + egui::vec2(5., 4.);
    click_canvas_at(h, p);
    publish(h);
    assert!(vias(h).is_empty());
    assert_eq!(h.state().session.revision(), revision);
    let rows = (format!("GND ({} zone)", first.1), format!("VCC ({} zone)", second.1));
    for row in [&rows.0, &rows.1] {
        assert!(h.query_by_label(row).is_some(), "no chooser row {row}; message={:?}", h.state().message);
    }
    rows
}

/// Choosing a net in the zone chooser places the via on that net as one undoable edit.
#[test]
fn zone_chooser_places_the_chosen_net_as_one_edit() {
    for same_layer in [true, false] {
        let mut h = routable();
        let (gnd, vcc) = open_zone_chooser(&mut h, same_layer);
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let rows = [h.get_by_label(&gnd).rect(), h.get_by_label(&vcc).rect()];
        let first = if rows[0].top() < rows[1].top() { rows[0] } else { rows[1] };
        click(&mut h, &vcc);
        publish(&mut h);
        assert_eq!(vias(&h).len(), 1, "{:?}", h.state().message);
        let anchor = at(&h, vias(&h)[0].at);
        // The first row starts inside the menu frame's margin from the via point.
        let offset = first.min - anchor;
        assert!((0.0..10.0).contains(&offset.x) && (0.0..10.0).contains(&offset.y), "menu row {first:?} is not at the via point {anchor:?}");
        let project = h.state().session.project().unwrap();
        let view = project.boards().next().unwrap();
        assert_eq!(view.copper_nets().unwrap()[&vias(&h)[0].id], "VCC");
        assert!(vias(&h)[0].net_assignment.is_some());
        h.key_press(Key::Escape);
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Dismissing the zone chooser with Escape or a click outside it leaves the board and
/// history unchanged.
#[test]
fn dismissing_the_zone_chooser_changes_nothing() {
    for escape in [true, false] {
        let mut h = routable();
        let (gnd, _) = open_zone_chooser(&mut h, false);
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let revision = h.state().session.revision();
        if escape {
            h.key_press(Key::Escape);
        } else {
            let outside = at(&h, Point { x_nm: 25_000_000, y_nm: 25_000_000 });
            click_canvas_at(&mut h, outside);
            publish(&mut h);
        }
        h.run();
        assert!(h.query_by_label(&gnd).is_none());
        assert!(vias(&h).is_empty());
        assert_eq!(h.state().session.revision(), revision);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// A choice made stale by a board, zone or net change while the menu is open places nothing:
/// the menu closes with a notice, and a choice sent anyway keeps the click's revision and fails.
#[test]
fn a_stale_zone_choice_places_no_via() {
    for (change, direct) in [("board", false), ("zone", false), ("net", false), ("board", true), ("zone", true), ("net", true)] {
        let mut h = routable();
        let (_, vcc) = open_zone_chooser(&mut h, false);
        let revision = h.state().session.revision();
        let layer = copper_layers(&h)[0].0.clone();
        let zone = h.state().session.project().unwrap().boards().next().unwrap().zones()[0].id;
        let (command, params) = match change {
            "board" => (
                pcbcraft_engine::ADD_TRACKS,
                json!({"layer":layer,"width_nm":250_000,"points":[{"x_nm":15_000_000,"y_nm":10_000_000},{"x_nm":20_000_000,"y_nm":10_000_000}]}),
            ),
            "zone" => (pcbcraft_engine::board::zones::DELETE_ZONES, json!({"zones":[zone]})),
            _ => (pcbcraft_engine::net_labels::ADD, json!({"name":"VBUS","style":"global","x_nm":-50_000_000,"y_nm":20_000_000})),
        };
        let mut params = params;
        params["expected_revision"] = json!(revision);
        h.state_mut().session.apply(command, &params).unwrap();
        let after = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        if direct {
            let Dialog::ViaZoneNet(choice) = std::mem::take(&mut h.state_mut().dialog) else { panic!("{change}: no zone chooser") };
            h.state_mut().place_zone_choice(*choice, 1);
        } else {
            h.run();
            assert!(h.query_by_label(&vcc).is_none(), "{change}: the menu stayed open");
            assert_eq!(h.state().message.as_deref(), Some("The board changed; place the via again."));
        }
        publish(&mut h);
        assert!(vias(&h).is_empty(), "{change}: a stale choice placed a via");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), after, "{change}");
    }
}

/// Wait until a submitted via edit has been published or refused, with the Via tool still armed.
fn publish(h: &mut Harness<'_, PcbApp>) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while h.state().views.active.board.tracks.committing() {
        assert!(std::time::Instant::now() < deadline, "via edit did not publish");
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    h.run();
}
