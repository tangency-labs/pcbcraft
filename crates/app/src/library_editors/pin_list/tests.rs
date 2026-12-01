use super::*;
use egui_kittest::{Harness, kittest::Queryable};

/// A new symbol's document ID with the pin table open on it.
fn open_table() -> (PcbApp, u64) {
    let mut app = PcbApp::default();
    app.new_library_item(Kind::Symbol);
    let id = app.library_editors.active.unwrap();
    app.begin_library_pin_list(id).unwrap();
    (app, id)
}

/// Take the open pin-table draft out of the app.
fn take_draft(app: &mut PcbApp) -> Box<Draft> {
    match std::mem::replace(&mut app.dialog, Dialog::None) {
        Dialog::LibraryPinList(draft) => draft,
        _ => panic!("pin table expected"),
    }
}

/// Pins of the active unit as (number, name, electrical type), in number order.
fn pins(app: &PcbApp, id: u64) -> Vec<(String, Option<String>, ElectricalType)> {
    let item = app.library_editors.documents[&id].session.snapshot();
    let mut pins: Vec<_> = item
        .objects
        .values()
        .filter_map(|primitive| match primitive {
            Primitive::Pin { number, name, electrical_type, .. } => Some((number.clone(), name.clone(), *electrical_type)),
            _ => None,
        })
        .collect();
    pins.sort_by(|a, b| a.0.cmp(&b.0));
    pins
}

/// A changed, an added and a deleted row apply as one revision that a single Undo reverts.
#[test]
fn pin_table_applies_changed_added_and_deleted_pins_as_one_undo_step() {
    let (mut app, id) = open_table();
    let before = pins(&app, id);
    let revision = app.library_editors.documents[&id].session.revision();
    let mut draft = take_draft(&mut app);
    assert_eq!(draft.summary(), (2, "1–2".into(), Vec::new()));
    draft.rows[0].name = "IN".into();
    draft.rows[0].electrical_type = index_of(&TYPES, &ElectricalType::Input);
    let second = draft.rows[1].key;
    draft.delete_row(second);
    draft.add_row();
    draft.rows[1].name = "OUT".into();
    assert!(app.apply_library_pin_list(&draft).unwrap(), "no renumbering, so the table is finished");
    let doc = &app.library_editors.documents[&id];
    assert_eq!(doc.session.revision(), revision + 1, "one transaction");
    assert_eq!(pins(&app, id), [("1".into(), Some("IN".into()), ElectricalType::Input), ("2".into(), Some("OUT".into()), ElectricalType::Passive)]);
    app.library_editors.edit(id, revision + 1, Action::Undo).unwrap();
    assert_eq!(pins(&app, id), before, "one Undo restores every pin");
}

/// A changed number of an existing pin is not applied by the table: it opens the remap review
/// with the new number entered, after the other changes were applied.
#[test]
fn pin_table_hands_changed_numbers_to_the_remap_review() {
    let (mut app, id) = open_table();
    let mut draft = take_draft(&mut app);
    draft.rows[0].number = "5".into();
    draft.rows[0].name = "A".into();
    assert!(!app.apply_library_pin_list(&draft).unwrap(), "the remap review follows");
    assert_eq!(pins(&app, id)[0], ("1".into(), Some("A".into()), ElectricalType::Passive), "the name applied, the number did not");
    let Dialog::LibraryPinRemap(remap) = &app.dialog else { panic!("remap review expected") };
    assert!(format!("{remap:?}").contains("number: \"5\""), "the new number is entered: {remap:?}");
}

/// Rows that do not parse, a missing number and a stale revision are refused without an edit.
#[test]
fn pin_table_refuses_invalid_rows_and_a_stale_revision() {
    let (mut app, id) = open_table();
    let revision = app.library_editors.documents[&id].session.revision();
    let mut draft = take_draft(&mut app);
    draft.rows[0].x = "wide".into();
    assert!(app.apply_library_pin_list(&draft).unwrap_err().contains("X of pin 1"));
    draft.rows[0].x = "0".into();
    draft.rows[1].number = " ".into();
    assert!(app.apply_library_pin_list(&draft).unwrap_err().contains("needs a number"));
    draft.rows[1].number = "2".into();
    let row = draft.rows[0].clone();
    app.library_editors.edit(id, revision, Action::Delete { objects: vec![row.object.unwrap()] }).unwrap();
    assert!(app.apply_library_pin_list(&draft).unwrap_err().contains("changed while the pin table was open"));
}

/// A new pin may not take a number that is being renumbered, nor the number it leaves: the
/// remap review renumbers by terminal and would renumber the new pin too.
#[test]
fn pin_table_refuses_a_new_pin_on_a_renumbered_number() {
    for (renumbered, added) in [("5", "1"), ("3", "3")] {
        let (mut app, id) = open_table();
        let revision = app.library_editors.documents[&id].session.revision();
        let mut draft = take_draft(&mut app);
        draft.rows[0].number = renumbered.into();
        draft.add_row();
        draft.rows.last_mut().unwrap().number = added.into();
        let error = app.apply_library_pin_list(&draft).unwrap_err();
        assert!(error.contains("is being renumbered"), "{error}");
        assert_eq!(app.library_editors.documents[&id].session.revision(), revision, "nothing applied");
    }
}

/// An emptied lead length on a pin that has a lead is marked and refused, not silently applied.
#[test]
fn pin_table_marks_an_emptied_lead_length() {
    let (mut app, _) = open_table();
    let mut draft = take_draft(&mut app);
    draft.rows[0].length.clear();
    assert!(draft.rows[0].invalid(6), "the cell is marked");
    assert!(app.apply_library_pin_list(&draft).unwrap_err().contains("Length of pin 1"));
}

/// An added pin continues the last row: same X and orientation, one pin pitch below it.
#[test]
fn pin_table_adds_a_pin_below_the_last_one_facing_the_same_way() {
    let (mut app, _) = open_table();
    let mut draft = take_draft(&mut app);
    let last = draft.rows[1].clone();
    draft.add_row();
    let added = draft.rows.last().unwrap();
    assert_eq!((added.number.as_str(), added.unit.as_str()), ("3", last.unit.as_str()));
    assert_eq!((added.x.as_str(), added.orientation, added.length.as_str()), (last.x.as_str(), last.orientation, last.length.as_str()));
    assert_eq!(added.y, "2.54");
}

/// The duplicate check counts a number twice only within one unit, and CSV quotes commas.
#[test]
fn pin_table_reports_duplicates_and_exports_csv() {
    let (mut app, _) = open_table();
    let mut draft = take_draft(&mut app);
    draft.rows[1].number = "1".into();
    draft.rows[1].name = "A,B".into();
    assert_eq!(draft.summary(), (2, "1".into(), vec!["1".to_owned()]));
    let csv = draft.csv();
    assert!(csv.starts_with("Unit,Number,Name,Electrical type,Style,Orientation,Length (mm),X (mm),Y (mm)\n"), "{csv}");
    assert!(csv.contains(",1,\"A,B\",Passive,"), "{csv}");
}

/// A click on a value opens it in a field; typing and leaving the field changes the row, and OK
/// applies it.
#[test]
fn pin_table_cell_edits_a_name_in_place() {
    let (app, id) = open_table();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1400.0, 900.0))
        .with_context_setup(pcbcraft_chrome::install)
        .build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h.get_by_label("IN").click();
    h.run();
    h.event(egui::Event::Key { key: egui::Key::End, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE });
    h.event(egui::Event::Text("V".into()));
    h.run();
    h.key_press(egui::Key::Enter);
    h.run();
    let Dialog::LibraryPinList(draft) = &h.state().dialog else { panic!("pin table expected") };
    assert_eq!(draft.rows[0].name, "INV");
    assert_eq!(draft.editing, None, "leaving the field ends the edit");
    crate::tests::click(&mut h, "OK");
    assert_eq!(pins(h.state(), id)[0].1.as_deref(), Some("INV"));
}
/// One click on a choice value opens its list, and one click on an option changes the pin.
#[test]
fn pin_table_choice_cell_opens_its_list_on_the_first_click() {
    let (app, _) = open_table();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1400.0, 900.0))
        .with_context_setup(pcbcraft_chrome::install)
        .build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h.query_all_by_label("Passive").next().unwrap().click();
    h.run();
    h.get_by_label("Input").click();
    h.run();
    let Dialog::LibraryPinList(draft) = &h.state().dialog else { panic!("pin table expected") };
    assert_eq!(TYPE_LABELS[draft.rows[0].electrical_type], "Input");
    assert_eq!(draft.editing, None, "the pick ends the edit");
}

/// The Library menu's Pin table opens the table; Add pin and OK apply through the dialog.
#[test]
fn pin_table_opens_from_the_ribbon_and_applies_an_added_pin() {
    let mut app = PcbApp::default();
    app.new_library_item(Kind::Symbol);
    let id = app.library_editors.active.unwrap();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1400.0, 900.0))
        .with_context_setup(pcbcraft_chrome::install)
        .build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h.get_by_role_and_label(egui::Role::Button, "Library").click();
    h.run();
    crate::tests::click(&mut h, "Pin table…");
    assert!(matches!(h.state().dialog, Dialog::LibraryPinList(_)));
    h.get_by_label("Pins: 2");
    h.get_by_label("Add pin").click();
    h.run();
    h.get_by_label("Pins: 3");
    crate::tests::click(&mut h, "OK");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(pins(h.state(), id).len(), 3);
}
