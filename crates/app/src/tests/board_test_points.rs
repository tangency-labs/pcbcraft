//! Choose Test Points from the Manufacture tab: the points it offers, its limits, Cancel, and one
//! undo step that marks them.
use super::*;
use pcbcraft_engine::{CONNECT_PINS, INITIALIZE_BOARD_SETUP, INITIALIZE_UPDATE_BASELINE, PLACE_FOOTPRINT, PLACE_SYMBOL};
use std::collections::BTreeSet;

/// Run one edit at the current revision.
fn edit(h: &mut Harness<'_, PcbApp>, command: &str, mut params: serde_json::Value) {
    params["expected_revision"] = json!(h.state().session.revision());
    h.state_mut().run(command, &params);
    assert_eq!(h.state().message, None, "{command}");
}

/// Three surface resistors in a row on the top, joined at two nodes, in an open PCB view.
fn open_board<'a>() -> Harness<'a, PcbApp> {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().preferences.units = pcbcraft_chrome::units::Unit::Mm;
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let mut symbols = Vec::new();
    for index in 0..3 {
        edit(&mut h, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":index * 10_000_000,"y_nm":0}));
        let symbol = h.state().session.project().unwrap().symbols().last().unwrap().id();
        let place = json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":index * 10_000_000,"y_nm":0});
        edit(&mut h, PLACE_FOOTPRINT, place);
        symbols.push(symbol);
    }
    for pair in symbols.windows(2) {
        edit(&mut h, CONNECT_PINS, json!({"from":{"symbol":pair[0],"terminal":"2"},"to":{"symbol":pair[1],"terminal":"1"}}));
    }
    edit(&mut h, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    edit(&mut h, INITIALIZE_UPDATE_BASELINE, json!({}));
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    click_tab(&mut h, "Manufacture");
    h
}

fn open_form(h: &mut Harness<'_, PcbApp>) {
    click(h, "Choose test points for many nets from existing pads and vias");
    assert!(matches!(h.state().dialog, Dialog::TestPoints(_)), "{:?}", h.state().message);
    h.run();
}

/// Set a choice field by its label and the option's text.
fn choose(h: &mut Harness<'_, PcbApp>, field: &str, option: &str) {
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, field).click();
    h.run();
    click(h, option);
    h.run();
}

/// Replace the text of a labelled field.
fn retype(h: &mut Harness<'_, PcbApp>, label: &str, text: &str) {
    let role = egui::accesskit::Role::TextInput;
    h.get_by_role_and_label(role, label).click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run();
    h.get_by_role_and_label(role, label).type_text(text);
    h.run();
}

/// How many points the open form shows on the canvas.
fn shown(h: &Harness<'_, PcbApp>) -> usize {
    let Dialog::TestPoints(edit) = &h.state().dialog else { panic!("the form is open") };
    edit.points().len()
}

/// The number of pads with a test point mark.
fn marked(h: &Harness<'_, PcbApp>) -> usize {
    let state = h.state().session.inspect();
    let parts = state["project"]["board"]["footprints"].as_array().unwrap();
    parts.iter().flat_map(|part| part["pins"].as_array().unwrap()).filter(|pin| !pin["test_point"].is_null()).count()
}

#[test]
fn chosen_points_are_shown_and_marked_in_one_undo_step() {
    let mut h = open_board();
    let revision = h.state().session.revision();
    open_form(&mut h);
    let off = |h: &Harness<'_, PcbApp>| h.get_by_label("Mark Test Points").accesskit_node().is_disabled();
    // From the bottom nothing reaches surface pads on the top.
    assert!(off(&h));
    h.get_by_label("No pad or via fits these limits.");
    h.get_by_label("Nets that stay short: 2");

    choose(&mut h, "Test", "Bare board");
    choose(&mut h, "Probe from", "Top");
    retype(&mut h, "Smallest land (mm)", "0.1");
    retype(&mut h, "Probe spacing (mm)", "0.1");
    retype(&mut h, "To board edge (mm)", "0");
    h.get_by_label("Marks 2 test points. Nets checked: 2");
    assert_eq!((shown(&h), marked(&h), h.state().session.revision()), (2, 0, revision), "the form changes nothing");
    retype(&mut h, "Points per net", "0");
    h.get_by_label("Points per net: enter 1 to 100.");
    assert!(off(&h));
    assert_eq!(shown(&h), 0);
    retype(&mut h, "Points per net", "1");

    click(&mut h, "Mark Test Points");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!((h.state().message.clone(), h.state().session.revision(), marked(&h)), (None, revision + 1, 2));
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(marked(&h), 0);
}

/// With parts selected the form starts with their nets only. Cancel changes nothing, and the
/// window that shows the board owns the form.
#[test]
fn selected_parts_limit_the_nets() {
    let mut h = open_board();
    let revision = h.state().session.revision();
    let first = h.state().session.project().unwrap().boards().next().unwrap().footprints().next().unwrap().id;
    h.state_mut().views.active.board.selection = BTreeSet::from([first]);
    h.run();
    open_form(&mut h);
    assert_eq!(h.state().window_dialog_host(), Some(h.state().views.main));
    h.get_by_label("Nets that stay short: 1");
    choose(&mut h, "Nets", "All with two or more pads");
    h.get_by_label("Nets that stay short: 2");
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!((h.state().session.revision(), marked(&h)), (revision, 0));
}

/// A first Save adopts the project's new name in a new snapshot at the same revision. The name
/// can merge nets, so the shown proposal is computed again from that snapshot.
#[test]
fn a_saved_name_refreshes_the_proposal() {
    let mut h = open_board();
    open_form(&mut h);
    let revision = h.state().session.revision();
    let before = h.state().session.snapshot().unwrap();
    let Dialog::TestPoints(edit) = &h.state().dialog else { panic!("the form is open") };
    assert!(edit.previewed(&before));
    let renamed = std::sync::Arc::new(before.renamed("Merged").unwrap());
    assert!(h.state_mut().session.adopt_saved_name(&before, &renamed));
    h.run();
    assert_eq!(h.state().session.revision(), revision);
    let after = h.state().session.snapshot().unwrap();
    let Dialog::TestPoints(edit) = &h.state().dialog else { panic!("the form is open") };
    assert!(edit.previewed(&after) && !edit.previewed(&before));
}
