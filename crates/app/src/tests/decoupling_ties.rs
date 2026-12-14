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
    let parts: Vec<_> = h.state().session.project().unwrap().symbols().iter().map(|symbol| format!("component-{}", symbol.component)).collect();
    let revision = h.state().session.revision();
    let tie = json!([{"capacitor":parts[0],"part":parts[1],"pins":["1"],"max_distance_nm":1_000_000}]);
    h.state_mut().run(EDIT, &json!({"ties":tie,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    let ids = h.state().session.project().unwrap().boards().next().unwrap().footprints().map(|footprint| footprint.id).collect();
    h.state_mut().views.active.board.selection = ids;
    h.run();
    click(&mut h, "Modify menu");
    click(&mut h, "Decoupling…");
    assert!(matches!(h.state().dialog, Dialog::Decoupling(_)));
    h.run();
    (h, parts)
}

fn enter(h: &mut Harness<'_, PcbApp>, field: &str, text: &str) {
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, field).click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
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

/// "None" takes the ties away. A distance that cannot be read blocks OK, and Cancel changes nothing.
#[test]
fn ties_are_taken_away_and_bad_distances_refused() {
    let (mut h, _) = open();
    let revision = h.state().session.revision();
    enter(&mut h, "Max distance (mm)", "0");
    assert!(h.get_by_label("OK").accesskit_node().is_disabled());
    h.get_by_label_contains("Max distance must be greater than 0");
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().session.revision(), revision);

    h.state_mut().begin_decoupling();
    h.run();
    let Dialog::Decoupling(edit) = &mut h.state_mut().dialog else { panic!("the form is open") };
    edit.choose("none");
    h.run();
    h.get_by_label("Not tied");
    click(&mut h, "OK");
    assert!(h.state().session.project().unwrap().decoupling().is_empty());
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
