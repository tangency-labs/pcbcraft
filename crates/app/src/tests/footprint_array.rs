//! Place Array through the Modify menu and its form: grid placement with exact 1 nm positions
//! and new schematic counterparts in one undo step, locked-part refusal by name, invalid field
//! handling, Cancel no-op, and window ownership.
use super::{board_tracks::routable, *};
use pcbcraft_chrome::units::Unit;
use pcbcraft_engine::persistence::{decode_documents, encode_documents};

/// One resistor selected, with the Place Array form open in millimetres.
fn open_one<'a>() -> (Harness<'a, PcbApp>, String) {
    let mut h = routable();
    h.state_mut().preferences.units = Unit::Mm;
    let first = h.state().session.project().unwrap().boards().next().unwrap().footprints().next().unwrap().id;
    h.state_mut().views.active.board.selection = [first.clone()].into();
    h.run();
    click(&mut h, "Modify menu");
    click(&mut h, "Place Array…");
    assert!(matches!(h.state().dialog, Dialog::FootprintArray(_)));
    (h, first)
}

fn enter(h: &mut Harness<'_, PcbApp>, field: &str, text: &str) {
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, field).click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, field).type_text(text);
    h.run();
}

/// Place a grid through the dialog and undo its five new parts together.
#[test]
fn grid_2x3_places_five_copies_in_one_undo_step() {
    let (mut h, source_id) = open_one();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    let initial_fp_ids: std::collections::BTreeSet<String> =
        h.state().session.project().unwrap().boards().next().unwrap().footprints().map(|fp| fp.id).collect();
    let initial_sym_count = h.state().session.project().unwrap().symbols().len();
    let source_pos = h.state().session.project().unwrap().boards().next().unwrap().footprint(&source_id).unwrap().position;

    // Default form is 2 x 3 at 5.08 mm x 2.54 mm from Top-left anchor.
    h.get_by_label_contains("Adds 5 footprints");
    assert_eq!(h.state().session.revision(), revision, "preview must not edit the project");

    click(&mut h, "Place");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().message, None);
    assert!(h.state().session.revision() > revision);

    let project = h.state().session.project().unwrap();
    let board = project.boards().next().unwrap();
    let all_fps: Vec<_> = board.footprints().collect();
    assert_eq!(all_fps.len(), initial_fp_ids.len() + 5);
    assert_eq!(project.symbols().len(), initial_sym_count + 5);
    let added_positions: std::collections::BTreeSet<(i64, i64)> =
        all_fps.iter().filter(|fp| !initial_fp_ids.contains(&fp.id)).map(|fp| (fp.position.x_nm, fp.position.y_nm)).collect();
    let expected: std::collections::BTreeSet<(i64, i64)> = [
        (source_pos.x_nm + 5_080_000, source_pos.y_nm),
        (source_pos.x_nm + 10_160_000, source_pos.y_nm),
        (source_pos.x_nm, source_pos.y_nm + 2_540_000),
        (source_pos.x_nm + 5_080_000, source_pos.y_nm + 2_540_000),
        (source_pos.x_nm + 10_160_000, source_pos.y_nm + 2_540_000),
    ]
    .into_iter()
    .collect();
    assert_eq!(added_positions, expected);

    // One undo restores the board and sheets byte-for-byte while retaining the monotonic ID watermark.
    h.state_mut().run("edit.undo", &json!({}));
    let undone = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    for (path, bytes) in &before {
        if path == "project.json" {
            let mut before_proj: Value = serde_json::from_slice(bytes).unwrap();
            let mut undone_proj: Value = serde_json::from_slice(&undone[path]).unwrap();
            before_proj["numeric_id_high_water"] = json!(0);
            undone_proj["numeric_id_high_water"] = json!(0);
            assert_eq!(undone_proj, before_proj);
        } else {
            assert_eq!(&undone[path], bytes, "undone document {path} must match pre-array bytes");
        }
    }
}

#[test]
fn circular_array_of_six_via_dialog() {
    let (mut h, _) = open_one();
    let initial_fp_count = h.state().session.project().unwrap().boards().next().unwrap().footprints().count();
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Pattern").click();
    h.run();
    click(&mut h, "Circular");
    h.run();
    h.get_by_label_contains("Adds 5 footprints");
    click(&mut h, "Place");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().footprints().count(), initial_fp_count + 5);
}

#[test]
fn locked_footprint_shows_refusal_by_name_and_blocks_place() {
    let mut h = routable();
    h.state_mut().preferences.units = Unit::Mm;
    let path = h.state().session.project().unwrap().board_document_path().unwrap();
    let mut documents = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let mut board: Value = serde_json::from_slice(&documents[&path]).unwrap();
    board["format"] = json!("pcbcraft-board/34");
    board["footprints"][0]["locked"] = json!(true);
    documents.insert(path, serde_json::to_vec(&board).unwrap());
    h.state_mut().session.open_snapshot(decode_documents(&documents).unwrap());
    h.run();

    let first = h.state().session.project().unwrap().boards().next().unwrap().footprints().next().unwrap();
    let (first_id, first_ref) = (first.id.clone(), first.reference.to_string());
    let locked_rev = h.state().session.revision();

    h.state_mut().views.active.board.selection = [first_id.clone()].into();
    h.run();
    click(&mut h, "Modify menu");
    click(&mut h, "Place Array…");
    assert!(matches!(h.state().dialog, Dialog::FootprintArray(_)));
    h.run();

    assert!(h.get_by_label("Place").accesskit_node().is_disabled());
    h.get_by_label_contains(&format!("{first_ref} ({first_id})"));

    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().session.revision(), locked_rev);
}

#[test]
fn invalid_fields_and_cancel_leave_board_unchanged() {
    let (mut h, _) = open_one();
    let revision = h.state().session.revision();
    let blocked = |h: &Harness<'_, PcbApp>| h.get_by_label("Place").accesskit_node().is_disabled();
    assert!(!blocked(&h));

    enter(&mut h, "Rows", "0");
    assert!(blocked(&h));
    h.get_by_label_contains("Rows must be a whole number");

    enter(&mut h, "Rows", "2");
    assert!(!blocked(&h));

    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().session.revision(), revision);
}

#[test]
fn stale_preview_refreshes_on_revision_change() {
    let (mut h, source_id) = open_one();
    let initial_fp_ids: std::collections::BTreeSet<String> =
        h.state().session.project().unwrap().boards().next().unwrap().footprints().map(|fp| fp.id).collect();
    let old_pos = h.state().session.project().unwrap().boards().next().unwrap().footprint(&source_id).unwrap().position;
    let shifted_y = old_pos.y_nm + 10_000_000;

    // Advance the session revision while the dialog is open by moving the source footprint.
    let rev = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            "pcb.set_footprint_transform",
            &json!({"footprint": source_id, "x_nm": old_pos.x_nm, "y_nm": shifted_y, "rotation": 0, "expected_revision": rev}),
        )
        .unwrap();
    let moved_rev = h.state().session.revision();
    assert!(moved_rev > rev);

    // Next frame refreshes the stale dry-run preview against the new revision.
    h.run();
    h.get_by_label_contains("Adds 5 footprints");

    click(&mut h, "Place");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().message, None);
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    let added_positions: std::collections::BTreeSet<(i64, i64)> =
        board.footprints().filter(|fp| !initial_fp_ids.contains(&fp.id)).map(|fp| (fp.position.x_nm, fp.position.y_nm)).collect();
    let expected: std::collections::BTreeSet<(i64, i64)> = [
        (old_pos.x_nm + 5_080_000, shifted_y),
        (old_pos.x_nm + 10_160_000, shifted_y),
        (old_pos.x_nm, shifted_y + 2_540_000),
        (old_pos.x_nm + 5_080_000, shifted_y + 2_540_000),
        (old_pos.x_nm + 10_160_000, shifted_y + 2_540_000),
    ]
    .into_iter()
    .collect();
    assert_eq!(added_positions, expected);
}

#[test]
fn the_form_owns_its_window_and_empty_selection_opens_nothing() {
    let (h, _) = open_one();
    assert_eq!(h.state().window_dialog_host(), Some(h.state().views.main));
    assert_eq!(h.state().dialog_host(), h.state().views.main);

    let mut empty = routable();
    empty.state_mut().views.active.board.selection.clear();
    empty.state_mut().begin_footprint_array();
    assert!(matches!(empty.state().dialog, Dialog::None));
}
