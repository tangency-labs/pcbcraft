//! Arrange on Circle through the Modify menu and its form: the offered circle, fields that
//! cannot be read, Cancel, and one undo step that puts the parts where the form showed them.
use super::{board_tracks::routable, *};
use pcbcraft_chrome::units::Unit;
use pcbcraft_engine::persistence::encode_documents;

/// Two resistors 10.16 mm apart, both selected, with the form open in millimetres.
fn open<'a>() -> Harness<'a, PcbApp> {
    let mut h = routable();
    h.state_mut().preferences.units = Unit::Mm;
    let ids = h.state().session.project().unwrap().boards().next().unwrap().footprints().map(|footprint| footprint.id).collect();
    h.state_mut().views.active.board.selection = ids;
    h.run();
    click(&mut h, "Modify menu");
    click(&mut h, "Arrange on Circle…");
    assert!(matches!(h.state().dialog, Dialog::ArrangeCircle(_)));
    h
}

fn enter(h: &mut Harness<'_, PcbApp>, field: &str, text: &str) {
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, field).click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, field).type_text(text);
    h.run();
}

/// Each footprint's reference, position and rotation.
fn poses(h: &Harness<'_, PcbApp>) -> Vec<(String, i64, i64, u16)> {
    let project = h.state().session.project().unwrap();
    let mut poses: Vec<_> = project
        .boards()
        .next()
        .unwrap()
        .footprints()
        .map(|footprint| (footprint.reference.to_string(), footprint.position.x_nm, footprint.position.y_nm, footprint.rotation))
        .collect();
    poses.sort();
    poses
}

#[test]
fn selected_footprints_go_around_the_circle_in_one_undo_step() {
    let mut h = open();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    enter(&mut h, "Radius (mm)", "8");
    enter(&mut h, "Start angle (°)", "90");
    assert_eq!(h.state().session.revision(), revision, "the preview changes nothing");
    click(&mut h, "Arrange");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    // Around the middle of the two parts, the first reference on top.
    let center = 5_080_000;
    let placed = poses(&h);
    assert_eq!([placed[0].1, placed[0].2, placed[1].1, placed[1].2], [center, -8_000_000, center, 8_000_000]);
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// A field that cannot be read names itself and blocks Arrange; Cancel leaves the project alone.
#[test]
fn unreadable_fields_block_arranging() {
    let mut h = open();
    let revision = h.state().session.revision();
    let blocked = |h: &Harness<'_, PcbApp>| h.get_by_label("Arrange").accesskit_node().is_disabled();
    assert!(!blocked(&h), "the offered circle can be used as it is");
    enter(&mut h, "Radius (mm)", "0");
    assert!(blocked(&h));
    h.get_by_label_contains("Radius must be greater than 0");
    enter(&mut h, "Radius (mm)", "8");
    enter(&mut h, "Start angle (°)", "400");
    assert!(blocked(&h));
    h.get_by_label_contains("Start angle must be at least 0°");
    enter(&mut h, "Start angle (°)", "22.5");
    assert!(!blocked(&h));
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().session.revision(), revision);
}

/// While the form is open the other windows' bars are off, so nothing there can replace it.
#[test]
fn the_form_owns_its_window() {
    let h = open();
    assert_eq!(h.state().window_dialog_host(), Some(h.state().views.main));
    assert_eq!(h.state().dialog_host(), h.state().views.main);
}

/// The menu needs two footprints.
#[test]
fn one_footprint_opens_nothing() {
    let mut h = routable();
    let id = h.state().session.project().unwrap().boards().next().unwrap().footprints().next().unwrap().id;
    h.state_mut().views.active.board.selection = [id].into();
    h.state_mut().begin_arrange_circle();
    assert!(matches!(h.state().dialog, Dialog::None));
}
