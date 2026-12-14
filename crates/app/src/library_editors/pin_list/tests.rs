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
    assert_eq!(draft.editing, Some((added.key, 1)), "Add pin edits the added pin's Number");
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
    assert_eq!(draft.editing, Some((draft.rows[1].key, 1)), "Enter moves to the next row's Number");
    h.key_press(egui::Key::Escape);
    h.run();
    crate::tests::click(&mut h, "OK");
    assert_eq!(pins(h.state(), id)[0].1.as_deref(), Some("INV"));
}

/// A harness on the app with the pin table open, and the document ID.
fn table_harness() -> (Harness<'static, PcbApp>, u64) {
    let (app, id) = open_table();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1400.0, 900.0))
        .with_context_setup(pcbcraft_chrome::install)
        .build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    (h, id)
}

/// The open pin-table draft of a harness.
fn draft_of<'a>(h: &'a mut Harness<'_, PcbApp>) -> &'a mut Draft {
    match &mut h.state_mut().dialog {
        Dialog::LibraryPinList(draft) => draft,
        _ => panic!("pin table expected"),
    }
}

/// Type `text` into the focused editor and let the frame run.
fn type_text(h: &mut Harness<'_, PcbApp>, text: &str) {
    h.event(egui::Event::Text(text.into()));
    h.run();
}

/// Press `key` with `modifiers` and let the frame run.
fn press(h: &mut Harness<'_, PcbApp>, modifiers: egui::Modifiers, key: egui::Key) {
    h.key_press_modifiers(modifiers, key);
    h.run();
}

/// A pin is entered from the keyboard alone: typing replaces the opened Number, Tab moves to
/// Name and to the type dropdown, typed letters pick a type, and Enter moves to the next row's
/// Number. Tab never reaches the dialog's buttons.
#[test]
fn pin_table_enters_a_pin_from_the_keyboard() {
    use egui::{Key, Modifiers};
    let (mut h, _) = table_harness();
    let key = draft_of(&mut h).rows[0].key;
    draft_of(&mut h).begin_edit(key, 1);
    h.run();
    type_text(&mut h, "7");
    press(&mut h, Modifiers::NONE, Key::Tab);
    assert_eq!(draft_of(&mut h).editing, Some((key, 2)), "Tab moves to Name");
    type_text(&mut h, "CLK");
    press(&mut h, Modifiers::NONE, Key::Tab);
    assert_eq!(draft_of(&mut h).editing, Some((key, 3)), "Tab moves to the type");
    type_text(&mut h, "o");
    assert_eq!(TYPE_LABELS[draft_of(&mut h).rows[0].electrical_type], "Output", "a letter picks the first match");
    type_text(&mut h, "pen e");
    assert_eq!(TYPE_LABELS[draft_of(&mut h).rows[0].electrical_type], "Open emitter", "further letters narrow the search");
    type_text(&mut h, "b");
    assert_eq!(TYPE_LABELS[draft_of(&mut h).rows[0].electrical_type], "Bidirectional", "a letter that extends no match starts over");
    type_text(&mut h, "open e");
    press(&mut h, Modifiers::NONE, Key::ArrowUp);
    press(&mut h, Modifiers::NONE, Key::Enter);
    assert!(h.query_by_label("OK").is_none_or(|ok| !ok.is_focused()), "Tab and Enter stay in the table");
    let draft = draft_of(&mut h);
    let row = &draft.rows[0];
    assert_eq!((row.number.as_str(), row.name.as_str(), TYPE_LABELS[row.electrical_type]), ("7", "CLK", "Open collector"));
    assert_eq!(draft.editing, Some((draft.rows[1].key, 1)), "Enter edits the next row's Number");
    assert!(matches!(h.state().dialog, Dialog::LibraryPinList(_)), "the dialog stays open");
}

/// Enter on the last row adds a pin and edits its Number; Shift+Tab goes back to the previous
/// row's last cell; Escape restores only the current cell and keeps the dialog open.
#[test]
fn pin_table_enter_adds_a_pin_and_shift_tab_and_escape_go_back() {
    use egui::{Key, Modifiers};
    let (mut h, _) = table_harness();
    let last = draft_of(&mut h).rows[1].key;
    draft_of(&mut h).begin_edit(last, 2);
    h.run();
    press(&mut h, Modifiers::NONE, Key::Enter);
    let draft = draft_of(&mut h);
    assert_eq!(draft.rows.len(), 3, "Enter on the last row adds a pin");
    let added = draft.rows[2].key;
    assert_eq!((draft.rows[2].number.as_str(), draft.editing), ("3", Some((added, 1))));
    press(&mut h, Modifiers::SHIFT, Key::Tab);
    assert_eq!(draft_of(&mut h).editing, Some((last, 8)), "Shift+Tab goes to the previous row's Y");
    press(&mut h, Modifiers::SHIFT, Key::Tab);
    assert_eq!(draft_of(&mut h).editing, Some((last, 7)));
    let x = draft_of(&mut h).rows[1].x.clone();
    type_text(&mut h, "99");
    assert_eq!(draft_of(&mut h).rows[1].x, "99");
    press(&mut h, Modifiers::NONE, Key::Escape);
    let draft = draft_of(&mut h);
    assert_eq!((draft.rows[1].x.as_str(), draft.editing), (x.as_str(), None), "Escape restores the cell and ends the edit");
    assert!(matches!(h.state().dialog, Dialog::LibraryPinList(_)), "Escape cancels the cell, not the dialog");
}

/// Tab skips cells the table does not edit, such as the style and orientation of a pin without
/// a lead, and stays on the table's last cell.
#[test]
fn pin_table_tab_skips_read_only_cells() {
    let (mut app, _) = open_table();
    let mut draft = take_draft(&mut app);
    if let Some(Primitive::Pin { appearance, .. }) = &mut draft.rows[0].original {
        *appearance = None;
    }
    draft.rows[0].length.clear();
    let (first, second) = (draft.rows[0].key, draft.rows[1].key);
    draft.begin_edit(first, 3);
    draft.cell_key(CellKey::Next);
    assert_eq!(draft.editing, Some((first, 6)), "style and orientation are skipped");
    draft.begin_edit(second, 8);
    draft.cell_key(CellKey::Next);
    assert_eq!(draft.editing, Some((second, 8)), "Tab stays on the last cell");
    draft.begin_edit(second, 1);
    draft.cell_key(CellKey::Previous);
    assert_eq!(draft.editing, Some((first, 8)));
    draft.begin_edit(first, 1);
    draft.cell_key(CellKey::Previous);
    assert_eq!(draft.editing, Some((first, 1)), "Shift+Tab stays on the first cell");
}

/// Inserted pins sit next to their row in the table, take its unit and lead, the next free
/// number and a position one pin pitch above or below it, and start editing.
#[test]
fn pin_table_inserts_pins_above_and_below_a_row() {
    let (mut app, _) = open_table();
    let mut draft = take_draft(&mut app);
    let (first, second) = (draft.rows[0].clone(), draft.rows[1].clone());
    draft.row_action(second.key, RowAction::InsertAbove);
    let numbers: Vec<_> = draft.rows.iter().map(|row| row.number.as_str()).collect();
    assert_eq!(numbers, ["1", "3", "2"], "inserted above the second row with the next free number");
    let above = draft.rows[1].clone();
    assert_eq!(draft.editing, Some((above.key, 1)), "the inserted pin's Number is edited");
    assert_eq!((above.unit.as_str(), above.x.as_str(), above.orientation), (second.unit.as_str(), second.x.as_str(), second.orientation));
    let pitch = pcbcraft_engine::schematic::GRID_NM * 2;
    let y = |row: &Row| units::parse_length(&row.y, Unit::Mm).unwrap();
    assert_eq!(y(&above), y(&second) - pitch);
    draft.row_action(first.key, RowAction::InsertBelow);
    let numbers: Vec<_> = draft.rows.iter().map(|row| row.number.as_str()).collect();
    assert_eq!(numbers, ["1", "4", "3", "2"]);
    assert_eq!(y(&draft.rows[1]), y(&first) + pitch);
    draft.resort();
    let numbers: Vec<_> = draft.rows.iter().map(|row| row.number.as_str()).collect();
    assert_eq!(numbers, ["1", "4", "3", "2"], "an unsorted table keeps inserted rows in place");
}

/// The row shortcuts act on the edited row: Ctrl+Shift+= inserts above, Ctrl+= below, and
/// Ctrl+- deletes it and continues in the same column of the next row.
#[test]
fn pin_table_row_shortcuts_insert_and_delete_at_the_edited_row() {
    use egui::{Key, Modifiers};
    let (mut h, _) = table_harness();
    let (first, second) = (draft_of(&mut h).rows[0].key, draft_of(&mut h).rows[1].key);
    draft_of(&mut h).begin_edit(first, 2);
    h.run();
    press(&mut h, Modifiers::COMMAND | Modifiers::SHIFT, Key::Equals);
    let numbers: Vec<_> = draft_of(&mut h).rows.iter().map(|row| row.number.clone()).collect();
    assert_eq!(numbers, ["3", "1", "2"]);
    let inserted = draft_of(&mut h).rows[0].key;
    draft_of(&mut h).begin_edit(second, 2);
    h.run();
    press(&mut h, Modifiers::COMMAND, Key::Equals);
    let numbers: Vec<_> = draft_of(&mut h).rows.iter().map(|row| row.number.clone()).collect();
    assert_eq!(numbers, ["3", "1", "2", "4"]);
    draft_of(&mut h).begin_edit(inserted, 2);
    h.run();
    press(&mut h, Modifiers::COMMAND, Key::Minus);
    let draft = draft_of(&mut h);
    let numbers: Vec<_> = draft.rows.iter().map(|row| row.number.clone()).collect();
    assert_eq!(numbers, ["1", "2", "4"], "the edited row is deleted");
    assert_eq!(draft.editing, Some((first, 2)), "the edit continues on the next row");
    assert_eq!(h.ctx.zoom_factor(), 1.0, "the shortcuts do not zoom the interface");
}

/// A secondary click on a row opens its menu, whose items insert and delete pins.
#[test]
fn pin_table_row_menu_inserts_and_deletes_pins() {
    let (mut h, _) = table_harness();
    h.get_by_label("IN").click_secondary();
    h.run();
    crate::tests::click(&mut h, "Insert pin below");
    let numbers: Vec<_> = draft_of(&mut h).rows.iter().map(|row| row.number.clone()).collect();
    assert_eq!(numbers, ["1", "3", "2"]);
    draft_of(&mut h).end_edit();
    h.run();
    h.get_by_label("IN").click_secondary();
    h.run();
    crate::tests::click(&mut h, "Delete pin");
    let numbers: Vec<_> = draft_of(&mut h).rows.iter().map(|row| row.number.clone()).collect();
    assert_eq!(numbers, ["3", "2"]);
}

/// Escape on the Number of a pin inserted into a Number-sorted table resorts it, so the
/// restored pin does not stay out of place.
#[test]
fn pin_table_escape_resorts_an_inserted_pin() {
    let (mut app, _) = open_table();
    let mut draft = take_draft(&mut app);
    draft.sort = pcbcraft_chrome::library_workspace::ColumnSort::by(0, true);
    draft.resort();
    let second = draft.rows[1].key;
    draft.row_action(second, RowAction::InsertAbove);
    let numbers: Vec<_> = draft.rows.iter().map(|row| row.number.as_str()).collect();
    assert_eq!(numbers, ["1", "3", "2"], "inserted next to its row");
    assert!(draft.cell_key(CellKey::Cancel), "Escape in the sorted column asks for a resort");
    draft.resort();
    let numbers: Vec<_> = draft.rows.iter().map(|row| row.number.as_str()).collect();
    assert_eq!(numbers, ["1", "2", "3"]);
}

/// Text typed before Tab in the same frame goes to the cell that was edited when it was typed,
/// and Tab still moves on afterwards.
#[test]
fn pin_table_text_and_tab_in_one_frame_keep_their_order() {
    let (mut h, _) = table_harness();
    let (key, name) = {
        let draft = draft_of(&mut h);
        (draft.rows[0].key, draft.rows[0].name.clone())
    };
    draft_of(&mut h).begin_edit(key, 1);
    h.run();
    h.event(egui::Event::Text("7".into()));
    h.key_press(egui::Key::Tab);
    h.run();
    let draft = draft_of(&mut h);
    assert_eq!((draft.rows[0].number.as_str(), draft.rows[0].name.as_str()), ("7", name.as_str()), "the text went to Number");
    assert_eq!(draft.editing, Some((key, 2)), "Tab moved on to Name");
}

/// A keyboard move to a row below the table's visible rows scrolls it into view and gives its
/// editor the keyboard.
#[test]
fn pin_table_keyboard_edit_reveals_an_off_screen_row() {
    let (mut h, _) = table_harness();
    for _ in 0..40 {
        draft_of(&mut h).add_row();
    }
    draft_of(&mut h).end_edit();
    h.run();
    let last = draft_of(&mut h).rows.last().unwrap().key;
    draft_of(&mut h).begin_edit(last, 2);
    h.run();
    type_text(&mut h, "FAR");
    assert_eq!(draft_of(&mut h).rows.last().unwrap().name, "FAR");
}

/// Escape with a row menu open closes the menu and keeps the cell edit and its typed value.
#[test]
fn pin_table_escape_closes_the_row_menu_before_the_edit() {
    let (mut h, _) = table_harness();
    let key = draft_of(&mut h).rows[0].key;
    draft_of(&mut h).begin_edit(key, 2);
    h.run();
    type_text(&mut h, "CLK");
    h.get(egui_kittest::kittest::By::new().role(egui::Role::TextInput).value("CLK")).click_secondary();
    h.run();
    assert!(h.query_by_label("Insert pin below").is_some(), "the row menu opened");
    assert_eq!(draft_of(&mut h).editing, Some((key, 2)), "a right-click in the editor keeps the edit");
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(h.query_by_label("Insert pin below").is_none(), "Escape closed the menu");
    let draft = draft_of(&mut h);
    assert_eq!((draft.editing, draft.rows[0].name.as_str()), (Some((key, 2)), "CLK"), "the edit and its text stay");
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

/// Add pin keeps the draft when the highest number has no successor, and finds the lowest pin
/// on the last row's X even when the X values are spelled differently.
#[test]
fn pin_table_add_pin_handles_the_last_number_and_equal_x_spellings() {
    let (mut app, _) = open_table();
    let mut draft = take_draft(&mut app);
    draft.rows[0].number = u64::MAX.to_string();
    draft.add_row();
    assert_eq!(draft.rows.len(), 2, "no row is added after the highest possible number");
    assert!(draft.error.as_deref().is_some_and(|error| error.contains("highest possible number")), "{:?}", draft.error);

    let mut draft = take_draft(&mut open_table().0);
    draft.rows[0].x = "0.0".into();
    draft.rows[0].y = "5.08".into();
    draft.rows[1].x = "0".into();
    draft.rows[1].y = "0".into();
    draft.add_row();
    assert_eq!(draft.rows[2].y, "7.62", "one pitch below the lowest pin at X 0, whichever spelling");
}

/// A sorted table stays sorted when a pin is added, and rows keep their keys.
#[test]
fn pin_table_keeps_the_selected_sort_after_adding_a_pin() {
    let (mut app, _) = open_table();
    let mut draft = take_draft(&mut app);
    // Sort by Number (display column 0 of a single-unit table), Z to A.
    draft.sort = pcbcraft_chrome::library_workspace::ColumnSort::by(0, false);
    draft.resort();
    draft.add_row();
    draft.resort();
    let numbers: Vec<_> = draft.rows.iter().map(|row| row.number.as_str()).collect();
    assert_eq!(numbers, ["3", "2", "1"]);
    let keys: Vec<_> = draft.rows.iter().map(|row| row.key).collect();
    assert_eq!(keys, [2, 1, 0], "rows keep the keys they were opened or added with");
}

/// Import waits while the table holds unapplied edits, so opening it cannot drop them; an
/// unchanged table, including one whose edit was typed back, may import.
#[test]
fn pin_table_import_waits_for_unapplied_edits() {
    let (mut app, _) = open_table();
    let mut draft = take_draft(&mut app);
    assert!(!draft.has_edits(), "a freshly opened table has no edits");
    let name = draft.rows[0].name.clone();
    draft.rows[0].name = "CLK".into();
    assert!(draft.has_edits(), "a changed name is an edit");
    draft.rows[0].name = name;
    assert!(!draft.has_edits(), "typing the old value back leaves nothing to apply");
    draft.rows[0].x = "wide".into();
    assert!(draft.has_edits(), "text that does not parse is kept as an edit");
    let mut draft = take_draft(&mut open_table().0);
    let key = draft.rows[0].key;
    draft.delete_row(key);
    assert!(draft.has_edits(), "a deleted row is an edit");
}

/// With several units, keyboard entry of a new pin starts at its Unit, which picks among the
/// symbol's units by typed letters; an existing pin's unit is fixed, so its row starts at Number.
#[test]
fn pin_table_multi_unit_entry_starts_at_unit() {
    let (mut app, id) = open_table();
    take_draft(&mut app);
    let revision = app.library_editors.documents[&id].session.revision();
    app.library_editors.edit(id, revision, Action::AddUnit { unit: "unit-b".into() }).unwrap();
    app.begin_library_pin_list(id).unwrap();
    let mut draft = take_draft(&mut app);
    assert_eq!(draft.first_column(), 0, "several units show the Unit column");
    let existing = draft.rows[0].key;
    draft.begin_row(existing);
    assert_eq!(draft.editing, Some((existing, 1)), "an existing pin starts at Number");
    let last = draft.rows.last().unwrap().key;
    draft.begin_edit(last, 2);
    assert!(draft.cell_key(CellKey::NextRow), "Enter on the last row adds a pin");
    let added = draft.rows.last().unwrap().key;
    assert_ne!(added, last);
    assert_eq!(draft.editing, Some((added, 0)), "the added pin starts at Unit");
    draft.type_to_select("unit-b", 0, 0.0);
    assert_eq!(draft.rows.last().unwrap().unit, "unit-b", "typed letters pick the unit");
    draft.cell_key(CellKey::Next);
    assert_eq!(draft.editing, Some((added, 1)), "Tab moves on to Number");
}

/// Under a unit filter, an added pin that picks another unit switches the filter to that unit,
/// so the edited row and Tab stay on shown rows; Escape on the Unit cell switches it back. Add
/// pin under a filter edits the added pin's Unit.
#[test]
fn pin_table_unit_filter_follows_an_added_pin_unit() {
    let (mut app, id) = open_table();
    take_draft(&mut app);
    let revision = app.library_editors.documents[&id].session.revision();
    app.library_editors.edit(id, revision, Action::AddUnit { unit: "unit-b".into() }).unwrap();
    app.begin_library_pin_list(id).unwrap();
    let mut draft = take_draft(&mut app);
    let first = draft.rows[0].unit.clone();
    let first_filter = draft.units.iter().position(|unit| *unit == first);
    let b_filter = draft.units.iter().position(|unit| unit == "unit-b");
    draft.unit_filter = first_filter;
    let last = *draft.shown_keys().last().unwrap();
    draft.begin_edit(last, 2);
    assert!(draft.cell_key(CellKey::NextRow), "Enter on the last row adds a pin");
    let added = draft.rows.last().unwrap().key;
    assert_eq!(draft.editing, Some((added, 0)));
    draft.type_to_select("unit-b", 0, 0.0);
    assert_eq!(draft.unit_filter, b_filter, "the filter follows the picked unit");
    assert!(draft.shown_keys().contains(&added), "the edited pin stays shown");
    draft.cell_key(CellKey::Cancel);
    assert_eq!(draft.rows.last().unwrap().unit, first, "Escape restores the unit");
    assert_eq!(draft.unit_filter, first_filter, "and the filter follows it back");
    assert!(draft.shown_keys().contains(&added));
    draft.begin_edit(added, 0);
    draft.type_to_select("unit-b", 0, 0.0);
    draft.cell_key(CellKey::Next);
    assert_eq!(draft.editing, Some((added, 1)), "Tab moves on to the shown pin's Number");
    draft.end_edit();
    draft.add_row();
    let added = draft.rows.last().unwrap();
    assert_eq!(added.unit, "unit-b", "Add pin uses the filtered unit");
    assert_eq!(draft.editing, Some((added.key, 0)), "Add pin edits the added pin's Unit");
}

/// CSV export follows the unit filter and the displayed order.
#[test]
fn pin_table_csv_exports_the_displayed_rows() {
    let (mut app, id) = open_table();
    take_draft(&mut app);
    let revision = app.library_editors.documents[&id].session.revision();
    app.library_editors.edit(id, revision, Action::AddUnit { unit: "unit-b".into() }).unwrap();
    app.begin_library_pin_list(id).unwrap();
    let mut draft = take_draft(&mut app);
    draft.unit_filter = draft.units.iter().position(|unit| unit == "unit-b");
    draft.add_row();
    let csv = draft.csv();
    let lines: Vec<_> = csv.lines().collect();
    assert_eq!(lines.len(), 2, "the header and the one pin of unit B: {csv}");
    assert!(lines[1].starts_with("unit-b,"), "{csv}");
}

/// Style and orientation of a pin without a native lead are read-only until a length is entered,
/// so OK cannot silently drop them; an existing pin's unit is read-only.
#[test]
fn pin_table_offers_lead_style_only_with_a_length() {
    let (mut app, _) = open_table();
    let mut draft = take_draft(&mut app);
    let row = &mut draft.rows[0];
    if let Some(Primitive::Pin { appearance, .. }) = &mut row.original {
        *appearance = None;
    }
    row.length.clear();
    assert!(!row.editable(0), "an existing pin's unit is never edited here");
    assert!(!row.editable(4) && !row.editable(5), "no lead, no style or orientation");
    assert!(row.editable(2) && row.editable(6), "name and length stay editable");
    row.length = "2.54".into();
    assert!(row.editable(4) && row.editable(5), "a length gives the pin a lead to style");
}

/// Issue #1039: seven pins down one side at 2.54 mm pitch put pin 8 at Y 15.24 mm, beyond the
/// format-5 reach. OK applies them, moving the draft to the exact-coordinate format in the same
/// Undo step.
#[test]
fn pin_table_applies_a_pin_beyond_twelve_point_seven_millimetres() {
    let (mut app, id) = open_table();
    let revision = app.library_editors.documents[&id].session.revision();
    let format = |app: &PcbApp| app.library_editors.documents[&id].session.snapshot().export_native().unwrap()["format"].clone();
    assert_eq!(format(&app), "pcbcraft-symbol/5");
    let mut draft = take_draft(&mut app);
    for _ in 3..=8 {
        draft.add_row();
    }
    assert_eq!((draft.rows[7].number.as_str(), draft.rows[7].y.as_str()), ("8", "15.24"));
    assert!(app.apply_library_pin_list(&draft).unwrap(), "{:?}", draft.error);
    assert_eq!(pins(&app, id).len(), 8);
    assert_eq!(format(&app), "pcbcraft-symbol/6");
    app.library_editors.edit(id, revision + 1, Action::Undo).unwrap();
    assert_eq!(pins(&app, id).len(), 2);
    assert_eq!(format(&app), "pcbcraft-symbol/5");
}

/// The pin table uses the kit's compact rows (#766): consecutive rows are one compact row
/// height apart, and the opened text editor fits inside its row.
#[test]
fn pin_table_shows_compact_rows_with_a_fitting_editor() {
    let (mut h, _) = table_harness();
    // The kit's compact row is exactly `control_height` tall; a regular row adds `space_8`.
    let row = pcbcraft_chrome::Tokens::get().control_height;
    let first = h.get_by_role_and_label(egui::Role::Button, "1").rect();
    let second = h.get_by_role_and_label(egui::Role::Button, "2").rect();
    assert!((second.center().y - first.center().y - row).abs() < 0.5, "row pitch {} instead of {row}", second.center().y - first.center().y);
    h.get_by_label("IN").click();
    h.run();
    let editor = h.get_all_by_role(egui::Role::TextInput).find(|node| node.is_focused()).expect("the opened Name editor has focus").rect();
    assert!(editor.height() < row, "editor {} tall in a {row} row", editor.height());
    assert!(editor.top() >= first.center().y - row / 2.0 && editor.bottom() <= first.center().y + row / 2.0, "editor {editor:?} leaves its row");
}

/// A pin table over the editor canvas in a 1400 x 900 window, with the camera moved so that the
/// symbol starts behind the dialog.
fn table_over_canvas(app: PcbApp, id: u64) -> Harness<'static, PcbApp> {
    let mut h = Harness::builder()
        .with_size(egui::vec2(1400.0, 900.0))
        .with_context_setup(pcbcraft_chrome::install)
        .build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    assert!(h.state_mut().begin_library_pin_list(id).is_ok());
    h.run();
    h
}

/// Where the canvas draws the connection point of the highlighted pin, and the dialog's rectangle.
fn highlighted(h: &Harness<'_, PcbApp>, id: u64) -> Option<(u64, egui::Pos2, egui::Rect)> {
    let doc = &h.state().library_editors.documents[&id];
    let (object, dialog) = doc.pin_highlight.as_ref()?.place();
    let item = doc.session.snapshot();
    let pins = std::iter::once(&item.objects).chain(item.other_units.values());
    let Some(Primitive::Pin { at, .. }) = pins.flatten().find(|(id, _)| **id == object).map(|(_, pin)| pin) else { panic!("a pin") };
    Some((object, doc.camera.screen(*at, doc.camera.painted_rect().unwrap()), dialog))
}

/// Picking a row highlights its pin beside the dialog, without touching the symbol, the selection
/// or the table's edits; closing the table ends it (#1438).
#[test]
fn pin_table_highlights_the_picked_pin_beside_the_dialog() {
    let mut app = PcbApp::default();
    app.new_library_item(Kind::Symbol);
    let id = app.library_editors.active.unwrap();
    let mut h = table_over_canvas(app, id);
    let revision = h.state().library_editors.documents[&id].session.revision();
    assert!(highlighted(&h, id).is_none(), "nothing is highlighted before a row is picked");
    for (key, name) in [(0, "IN"), (1, "OUT")] {
        h.get_by_label(name).click();
        h.run();
        let Dialog::LibraryPinList(draft) = &h.state().dialog else { panic!("pin table expected") };
        assert!(!draft.has_edits());
        let expected = draft.rows.iter().find(|row| row.key == key).unwrap().object.unwrap();
        let (object, at, dialog) = highlighted(&h, id).unwrap();
        assert_eq!(object, expected);
        assert!(!dialog.contains(at), "pin at {at:?} is behind the dialog at {dialog:?}");
        assert!(h.ctx.content_rect().contains(at), "{at:?}");
    }
    let doc = &h.state().library_editors.documents[&id];
    assert_eq!((doc.session.revision(), doc.selection.len()), (revision, 0));
    crate::tests::click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(highlighted(&h, id).is_none());
}

/// A command in another window can replace the table. Its highlight ends with it.
#[test]
fn pin_highlight_ends_when_another_window_closes_the_table() {
    let mut app = PcbApp::default();
    app.new_library_item(Kind::Symbol);
    let id = app.library_editors.active.unwrap();
    let mut h = table_over_canvas(app, id);
    h.get_by_label("IN").click();
    h.run();
    assert!(highlighted(&h, id).is_some());
    h.state_mut().dialog = Dialog::About;
    h.step();
    assert!(highlighted(&h, id).is_none());
}

/// A pin too long for the canvas keeps its connection point in view beside the dialog.
#[test]
fn a_pin_larger_than_the_canvas_shows_where_it_connects() {
    let mut app = PcbApp::default();
    app.new_library_item(Kind::Symbol);
    let id = app.library_editors.active.unwrap();
    let mut h = table_over_canvas(app, id);
    h.get_by_label("OUT").click();
    h.run();
    h.state_mut().library_editors.documents.get_mut(&id).unwrap().camera.zoom_step(100);
    h.run();
    let (_, at, dialog) = highlighted(&h, id).unwrap();
    assert!(h.ctx.content_rect().contains(at) && !dialog.contains(at), "{at:?}");
}

/// A row of another unit shows that unit's drawing while it is picked, and the active unit stays.
/// A pin added in the table has nothing to highlight.
#[test]
fn pin_table_highlights_a_pin_of_another_unit() {
    let (mut app, id) = open_table();
    take_draft(&mut app);
    let first = app.library_editors.documents[&id].session.snapshot().unit.clone();
    let revision = app.library_editors.documents[&id].session.revision();
    app.library_editors.edit(id, revision, Action::AddUnit { unit: "unit-b".into() }).unwrap();
    let mut h = table_over_canvas(app, id);
    // The Unit column is the first one in the dialog.
    let dialog = shell::dialog_rect(&h.ctx, HANDLE).unwrap();
    let at = egui::pos2(dialog.left() + 40.0, h.get_by_label("IN").rect().center().y);
    h.hover_at(at);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        h.step();
    }
    h.run();
    let doc = &h.state().library_editors.documents[&id];
    assert!(highlighted(&h, id).is_some(), "a click on the read-only Unit cell picks the row");
    let Dialog::LibraryPinList(draft) = &h.state().dialog else { panic!("pin table expected") };
    assert_eq!((draft.editing, draft.picked), (None, Some(0)));
    assert_eq!(doc.session.snapshot().unit, "unit-b");
    assert_eq!(doc.pin_highlight.as_ref().unwrap().shown_unit(), Some(first.as_str()));
    h.get_by_label("Add pin").click();
    h.run();
    assert!(highlighted(&h, id).is_none(), "the added pin is not on the symbol yet");
}
