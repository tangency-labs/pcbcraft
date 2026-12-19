//! Tying capacitors to supply pins through Modify › Decoupling…: the offered part, the listed
//! distance, one undo step, and the ties taken away again.
use super::{board_tracks::routable, *};
use pcbcraft_chrome::units::Unit;
use pcbcraft_engine::{decoupling::EDIT, persistence::encode_documents};

/// The two joined resistors of the routable board, the first with a tie so that it counts as a
/// capacitor, and the form open for both.
fn open<'a>() -> (Harness<'a, PcbApp>, Vec<String>) {
    let mut h = routable();
    h.state_mut().preferences.units = Unit::Mm;
    let parts: Vec<_> = h.state().session.project().unwrap().symbols().iter().map(|symbol| symbol.component_id()).collect();
    let revision = h.state().session.revision();
    let tie = json!([{"capacitor":parts[0],"part":parts[1],"pins":["1"],"max_distance_nm":1_000_000}]);
    h.state_mut().run(EDIT, &json!({"ties":tie,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    open_form(&mut h);
    (h, parts)
}

/// Select every part and open the form from the Modify menu.
fn open_form(h: &mut Harness<'_, PcbApp>) {
    let ids = h.state().session.project().unwrap().boards().next().unwrap().footprints().map(|footprint| footprint.id).collect();
    h.state_mut().views.active.board.selection = ids;
    h.run();
    click(h, "Modify menu");
    click(h, "Decoupling…");
    assert!(matches!(h.state().dialog, Dialog::Decoupling(_)));
    h.run();
}

fn enter(h: &mut Harness<'_, PcbApp>, field: &str, text: &str) {
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, field).click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run();
    h.key_press(Key::Delete);
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, field).type_text(text);
    h.run();
}

#[test]
fn a_tie_is_edited_in_one_undo_step() {
    let (mut h, parts) = open();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    h.get_by_label_contains("over 1");
    enter(&mut h, "Max distance (mm)", "");
    enter(&mut h, "Default distance (mm)", "20");
    assert!(h.query_by_label_contains("over ").is_none(), "the default allows this distance");
    assert_eq!(h.state().session.revision(), revision, "the form changes nothing before OK");
    click(&mut h, "OK");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!((h.state().message.clone(), h.state().session.revision()), (None, revision + 1));
    let ties = h.state().session.project().unwrap().decoupling().clone();
    assert_eq!((ties.max_distance_nm, ties.ties[0].max_distance_nm, ties.ties[0].pins.clone()), (Some(20_000_000), None, vec!["1".into()]));
    assert_eq!(format!("component-{}", ties.ties[0].part), parts[1]);
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// A new default alone is applied although the capacitor's stored tie is left out of the request.
#[test]
fn only_the_default_changes() {
    let (mut h, _) = open();
    let before = h.state().session.project().unwrap().decoupling().ties.clone();
    let revision = h.state().session.revision();
    enter(&mut h, "Default distance (mm)", "20");
    click(&mut h, "OK");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!((h.state().message.clone(), h.state().session.revision()), (None, revision + 1));
    let after = h.state().session.project().unwrap().decoupling().clone();
    assert_eq!((after.max_distance_nm, after.ties), (Some(20_000_000), before));
}

/// "None", chosen in the Part list, takes the ties away. A distance that is not above zero or is
/// too long blocks OK, and Cancel changes nothing.
#[test]
fn ties_are_taken_away_and_bad_distances_refused() {
    let (mut h, _) = open();
    let revision = h.state().session.revision();
    enter(&mut h, "Max distance (mm)", "0");
    assert!(h.get_by_label("OK").accesskit_node().is_disabled());
    h.get_by_label_contains("Max distance must be greater than 0");
    enter(&mut h, "Max distance (mm)", "100000");
    assert!(h.get_by_label("OK").accesskit_node().is_disabled());
    h.get_by_label_contains("Max distance must be at most");
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().session.revision(), revision);

    h.state_mut().begin_decoupling();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Part").click();
    h.run();
    click(&mut h, "None");
    h.get_by_label("Not tied");
    click(&mut h, "OK");
    assert!(h.state().session.project().unwrap().decoupling().is_empty());
}

/// Capacitors with different limits and parts keep them while another field is edited, and an
/// edited limit goes to the ties they have.
#[test]
fn different_limits_are_kept_until_edited() {
    let mut h = routable();
    h.state_mut().preferences.units = Unit::Mm;
    let parts: Vec<_> = h.state().session.project().unwrap().symbols().iter().map(|symbol| symbol.component_id()).collect();
    let revision = h.state().session.revision();
    let ties = json!([
        {"capacitor":parts[0],"part":parts[1],"pins":["1"],"max_distance_nm":1_000_000},
        {"capacitor":parts[1],"part":parts[0],"pins":["2"],"max_distance_nm":2_000_000},
    ]);
    h.state_mut().run(EDIT, &json!({"ties":ties,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    let stored = |h: &Harness<'_, PcbApp>| h.state().session.project().unwrap().decoupling().ties.clone();
    let before = stored(&h);

    open_form(&mut h);
    enter(&mut h, "Default distance (mm)", "20");
    click(&mut h, "OK");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!((stored(&h), h.state().session.project().unwrap().decoupling().max_distance_nm), (before.clone(), Some(20_000_000)));

    open_form(&mut h);
    enter(&mut h, "Max distance (mm)", "3");
    click(&mut h, "OK");
    let after = stored(&h);
    assert!(after.iter().all(|tie| tie.max_distance_nm == Some(3_000_000)), "{after:?}");
    let target = |ties: &[pcbcraft_engine::decoupling::Tie]| ties.iter().map(|tie| (tie.capacitor, tie.part, tie.pins.clone())).collect::<Vec<_>>();
    assert_eq!(target(&after), target(&before));
}

/// Without a capacitor in the selection there is nothing to tie.
#[test]
fn other_parts_open_nothing() {
    let mut h = routable();
    let ids = h.state().session.project().unwrap().boards().next().unwrap().footprints().map(|footprint| footprint.id).collect();
    h.state_mut().views.active.board.selection = ids;
    h.state_mut().begin_decoupling();
    assert!(matches!(h.state().dialog, Dialog::None));
}

/// The two resistors joined pin 1 to pin 1 and pin 2 to pin 2, the first tied to both pins of the
/// second with a 1 mm limit so that it counts as a capacitor, and only `select` selected.
/// Returns the harness with the parts' IDs and references.
fn properties_for<'a>(select: usize) -> (Harness<'a, PcbApp>, Vec<String>, Vec<String>) {
    let mut h = super::board_tracks::routable_two_nets();
    h.state_mut().preferences.units = Unit::Mm;
    let project = h.state().session.project().unwrap();
    let parts: Vec<_> = project.symbols().iter().map(|symbol| symbol.component_id()).collect();
    let references: Vec<_> = parts.iter().map(|id| project.components().find(|part| part.id() == *id).unwrap().reference().to_owned()).collect();
    let revision = h.state().session.revision();
    let tie = json!([{"capacitor":parts[0],"part":parts[1],"pins":["1","2"],"max_distance_nm":1_000_000}]);
    h.state_mut().run(EDIT, &json!({"ties":tie,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    let project = h.state().session.project().unwrap();
    let board = project.board_view(project.board_target().unwrap()).unwrap();
    let ids = project.boards().next().unwrap().footprints().map(|footprint| footprint.id.clone()).collect();
    let footprint = board.footprints_for_ids(&ids).find(|footprint| footprint.component == parts[select]).unwrap().id;
    h.state_mut().views.active.board.selection = [footprint].into();
    h.run();
    (h, parts, references)
}

/// A selected capacitor shows what it decouples and the measured distance under Placement
/// constraints in Properties, with the pin picker, the limit and Clear tie.
#[test]
fn properties_show_the_tie_of_a_selected_capacitor() {
    let (h, _, references) = properties_for(0);
    h.get_by_label("Placement constraints");
    // The readout, and the picker showing the stored two-pin tie.
    assert!(h.query_all_by_label(&format!("{} pins 1, 2", references[1])).next().is_some());
    h.get_by_label_contains("over 1");
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Pin");
    h.get_by_label("Max distance (mm)");
    assert!(!h.get_by_label("Clear tie").accesskit_node().is_disabled());
}

/// A pin chosen in Properties replaces the tie in one undo step and keeps its limit; a new limit
/// and Clear tie are one step each too.
#[test]
fn properties_edit_the_tie_one_step_at_a_time() {
    let (mut h, parts, references) = properties_for(0);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Pin").click();
    h.run();
    h.get_by_label_contains(&format!("{} pin 1", references[1])).click();
    h.run();
    assert_eq!((h.state().message.clone(), h.state().session.revision()), (None, revision + 1));
    let tie = h.state().session.project().unwrap().decoupling().ties[0].clone();
    assert_eq!((format!("component-{}", tie.part), tie.pins, tie.max_distance_nm), (parts[1].clone(), vec!["1".into()], Some(1_000_000)));
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    h.run();

    let revision = h.state().session.revision();
    enter(&mut h, "Max distance (mm)", "20");
    h.key_press(Key::Enter);
    h.run();
    assert_eq!((h.state().message.clone(), h.state().session.revision()), (None, revision + 1));
    let tie = h.state().session.project().unwrap().decoupling().ties[0].clone();
    assert_eq!((tie.pins, tie.max_distance_nm), (vec!["1".into(), "2".into()], Some(20_000_000)));
    assert!(h.query_by_label_contains("over ").is_none(), "the new limit allows this distance");

    let revision = h.state().session.revision();
    click(&mut h, "Clear tie");
    assert_eq!(h.state().session.revision(), revision + 1);
    assert!(h.state().session.project().unwrap().decoupling().is_empty());
}

/// With the part selected, Properties lists the capacitors tied to its pins and their distances.
#[test]
fn properties_list_the_capacitors_of_a_part() {
    let (h, _, _) = properties_for(1);
    h.get_by_label("Placement constraints");
    h.get_by_label("Decoupled by");
    h.get_by_label_contains("pins 1, 2 · ");
    assert!(h.query_by_label("Clear tie").is_none(), "the part has no tie of its own to clear");
}
