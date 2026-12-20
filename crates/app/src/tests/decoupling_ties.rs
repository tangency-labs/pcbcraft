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
    h.get_by_label_contains("over\u{a0}1");
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Pin");
    h.get_by_label("Limit (mm)");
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
    enter(&mut h, "Limit (mm)", "20");
    h.key_press(Key::Enter);
    h.run();
    assert_eq!((h.state().message.clone(), h.state().session.revision()), (None, revision + 1));
    let tie = h.state().session.project().unwrap().decoupling().ties[0].clone();
    assert_eq!((tie.pins, tie.max_distance_nm), (vec!["1".into(), "2".into()], Some(20_000_000)));
    assert!(h.query_by_label_contains("over\u{a0}").is_none(), "the new limit allows this distance");

    let revision = h.state().session.revision();
    click(&mut h, "Clear tie");
    assert_eq!(h.state().session.revision(), revision + 1);
    assert!(h.state().session.project().unwrap().decoupling().is_empty());
}

/// A limit typed in one display unit keeps its size when the unit changes before the field is left,
/// as it can from live MCP or another window, in both editors. Ctrl+U itself does nothing while a
/// field has focus.
#[test]
fn a_typed_limit_survives_a_unit_switch() {
    for workspace in [Workspace::Board, Workspace::Schematic] {
        let (mut h, parts, _) = properties_for(0);
        if workspace == Workspace::Schematic {
            let app = h.state_mut();
            app.views.active.switch(workspace, &app.session);
            app.properties_open = true;
            let project = h.state().session.snapshot().unwrap();
            let symbol = project.symbols().iter().find(|symbol| symbol.component_id() == parts[0]).unwrap().id();
            h.run();
            select_symbol_id(&mut h, &symbol);
        }
        let revision = h.state().session.revision();
        enter(&mut h, "Limit (mm)", "2");
        h.key_press_modifiers(Modifiers::COMMAND, Key::U);
        h.run();
        assert_eq!((h.state().preferences.units, h.state().session.revision()), (Unit::Mm, revision));
        h.state_mut().preferences.units = Unit::Mil;
        h.run();
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Limit (mil)");
        h.key_press(Key::Enter);
        h.run();
        assert_eq!((h.state().message.clone(), h.state().session.revision()), (None, revision + 1));
        assert_eq!(h.state().session.project().unwrap().decoupling().ties[0].max_distance_nm, Some(2_000_000));
    }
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

/// C1, R1 and R2 on a schematic, with a board only when `board` is set and nothing placed on it.
/// C1 pin 1 is joined to R1 pin 1. C1 pin 2, R1 pin 2 and R2 pin 2 share the largest net, which
/// counts as ground, so R1 pin 1 is the only pin offered. C1 is selected in Properties. Returns
/// the harness with the symbols' IDs, the parts' IDs and R1's reference.
fn schematic<'a>(board: bool) -> (Harness<'a, PcbApp>, Vec<String>, Vec<String>, String) {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 1000.));
    h.state_mut().preferences.units = Unit::Mm;
    h.state_mut().run("project.new", &json!({"create_board":board}));
    for (definition, x, y) in [("capacitor", 0, 0), ("resistor", 0, 10_160_000), ("resistor", 20_320_000, 20_320_000)] {
        let revision = h.state().session.revision();
        h.state_mut().run(PLACE_SYMBOL, &json!({"definition":definition,"x_nm":x,"y_nm":y,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
    }
    let project = h.state().session.snapshot().unwrap();
    let symbols: Vec<_> = project.symbols().iter().map(|symbol| symbol.id()).collect();
    let parts: Vec<_> = project.symbols().iter().map(|symbol| symbol.component_id()).collect();
    let reference = project.components().find(|part| part.id() == parts[1]).unwrap().reference().to_owned();
    for (from, to, terminal) in [(0, 1, "1"), (0, 1, "2"), (1, 2, "2")] {
        let revision = h.state().session.revision();
        let end = |symbol: usize| json!({"symbol":symbols[symbol],"terminal":terminal});
        h.state_mut().run(CONNECT_PINS, &json!({"from":end(from),"to":end(to),"expected_revision":revision}));
        assert_eq!(h.state().message, None);
    }
    h.state_mut().properties_open = true;
    select_symbol_id(&mut h, &symbols[0]);
    (h, symbols, parts, reference)
}

/// Select one symbol of the shown sheet, as a canvas click does.
fn select_symbol_id(h: &mut Harness<'_, PcbApp>, symbol: &str) {
    h.state_mut().select(pcbcraft_engine::selection::Selection::one_symbol(symbol.to_owned()));
    h.run();
}

/// From the schematic a capacitor is tied, gets a limit and loses its tie, each in one undo step,
/// with or without a board. Until a pin is chosen nothing is stored, and until both parts are
/// placed the distance reads "not placed".
#[test]
fn schematic_properties_edit_the_tie_one_step_at_a_time() {
    for board in [false, true] {
        let (mut h, _, parts, reference) = schematic(board);
        let ties = |h: &Harness<'_, PcbApp>| h.state().session.project().unwrap().decoupling().ties.clone();
        h.get_by_label("Placement constraints");
        h.get_by_label("Not set");
        assert!(ties(&h).is_empty(), "nothing is tied automatically");
        assert!(h.get_by_label("Clear tie").accesskit_node().is_disabled());

        let (before, revision) = (h.state().session.snapshot().unwrap(), h.state().session.revision());
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Pin").click();
        h.run();
        h.get_by_label_contains(&format!("{reference} pin 1")).click();
        h.run();
        assert_eq!((h.state().message.clone(), h.state().session.revision()), (None, revision + 1));
        let tie = ties(&h)[0].clone();
        let named = [tie.capacitor, tie.part].map(|id| format!("component-{id}"));
        assert_eq!((named.as_slice(), tie.pins, tie.max_distance_nm), (&parts[..2], vec!["1".to_owned()], None));
        h.get_by_label("not placed");
        h.state_mut().run("edit.undo", &json!({}));
        assert_same_content(&before, &h.state().session.snapshot().unwrap());
        h.state_mut().run("edit.redo", &json!({}));
        h.run();

        assert!(!h.state().views.active.has_pending_input(&h.state().session));
        let revision = h.state().session.revision();
        enter(&mut h, "Limit (mm)", "2");
        assert_eq!(h.state().session.revision(), revision, "typing stores nothing");
        assert!(h.state().views.active.has_pending_input(&h.state().session), "a typed limit is a pending edit");
        assert!(!h.state().views.active.board.editing_property);
        h.key_press(Key::Enter);
        h.run();
        assert_eq!((h.state().message.clone(), h.state().session.revision()), (None, revision + 1));
        assert_eq!(ties(&h)[0].max_distance_nm, Some(2_000_000));
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        assert_eq!(ties(&h)[0].max_distance_nm, None);

        let revision = h.state().session.revision();
        click(&mut h, "Clear tie");
        assert_eq!((h.state().message.clone(), h.state().session.revision()), (None, revision + 1));
        assert!(ties(&h).is_empty());
        h.get_by_label("Not set");
        h.state_mut().run("edit.undo", &json!({}));
        assert_eq!(ties(&h).len(), 1);
    }
}

/// The part a capacitor serves lists it, an unrelated part has no section, and the section is
/// read-only while the panel holds changes that are not applied. The pin picker of a capacitor
/// that shares no net with a part is disabled, as it has nothing to list.
#[test]
fn schematic_properties_follow_the_selected_part() {
    let (mut h, symbols, parts, _) = schematic(false);
    let revision = h.state().session.revision();
    let tie = json!([{"capacitor":parts[0],"part":parts[1],"pins":["1"]}]);
    h.state_mut().run(EDIT, &json!({"ties":tie,"expected_revision":revision}));
    select_symbol_id(&mut h, &symbols[1]);
    h.get_by_label("Placement constraints");
    h.get_by_label("Decoupled by");
    h.get_by_label("pin 1 · not placed");
    assert!(h.query_by_label("Clear tie").is_none(), "the part has no tie of its own to clear");
    select_symbol_id(&mut h, &symbols[2]);
    assert!(h.query_by_label("Placement constraints").is_none());

    select_symbol_id(&mut h, &symbols[0]);
    assert!(!h.get_by_label("Clear tie").accesskit_node().is_disabled());
    enter(&mut h, "Value", "100n");
    assert!(h.get_by_label("Clear tie").accesskit_node().is_disabled());
    click(&mut h, "Reset changes");
    assert!(!h.get_by_label("Clear tie").accesskit_node().is_disabled());

    let pin = |h: &Harness<'_, PcbApp>| h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Pin").accesskit_node().is_disabled();
    assert!(!pin(&h));
    let revision = h.state().session.revision();
    let place = json!({"definition":"capacitor","x_nm":40_640_000,"y_nm":0,"expected_revision":revision});
    h.state_mut().run(PLACE_SYMBOL, &place);
    let unwired = h.state().session.project().unwrap().symbols().last().unwrap().id();
    select_symbol_id(&mut h, &unwired);
    h.get_by_label("Not set");
    assert!(pin(&h), "an unwired capacitor has no pin to choose");
}

/// Once both parts are placed the schematic shows the distance measured on the board, for the
/// capacitor and for the part it serves.
#[test]
fn schematic_properties_show_the_distance_on_the_board() {
    let (mut h, parts, _) = properties_for(0);
    let project = h.state().session.snapshot().unwrap();
    let row = project.decoupling_rows().remove(0);
    let pcbcraft_engine::decoupling::State::Measured { distance_nm, .. } = row.state else { panic!("{row:?}") };
    let text = format!("{}, over\u{a0}1", pcbcraft_chrome::units::label(distance_nm, Unit::Mm));
    let app = h.state_mut();
    app.views.active.switch(Workspace::Schematic, &app.session);
    app.properties_open = true;
    h.run();
    for part in parts {
        let symbol = project.symbols().iter().find(|symbol| symbol.component_id() == part).unwrap().id();
        select_symbol_id(&mut h, &symbol);
        h.get_by_label("Placement constraints");
        h.get_by_label_contains(&text);
    }
}

/// Every unit of a part lists the capacitors tied to it, also from another sheet.
#[test]
fn schematic_properties_address_the_part_of_any_unit() {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 1000.));
    h.state_mut().run("project.new", &json!({}));
    h.state_mut().run(
        pcbcraft_engine::library::sources::LOAD,
        &json!({"source":"units","documents":{
            "library.json":include_str!("../../../../examples/native-parts/library.json"),
            "symbols/dual.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
        }}),
    );
    let definition = h.state().session.libraries().latest_symbol("parts-demo", "dual-amplifier").unwrap();
    let revision = h.state().session.revision();
    h.state_mut().place_catalog_symbol(&definition, json!({"x_nm":0,"y_nm":0,"expected_revision":revision}));
    let revision = h.state().session.revision();
    h.state_mut().run(PLACE_SYMBOL, &json!({"definition":"capacitor","x_nm":40_640_000,"y_nm":0,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    let project = h.state().session.snapshot().unwrap();
    let ids: Vec<_> = project.symbols().iter().map(|symbol| symbol.component_id()).collect();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::sheets::CREATE_SHEET, &json!({"name":"Second","expected_revision":revision}));
    let second = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
    let revision = h.state().session.revision();
    let unit = json!({"sheet":second.id(),"component":ids[0],"unit":"b","x_nm":0,"y_nm":0,"expected_revision":revision});
    h.state_mut().run(pcbcraft_engine::PLACE_UNIT, &unit);
    assert_eq!(h.state().message, None);
    let revision = h.state().session.revision();
    h.state_mut().run(EDIT, &json!({"ties":[{"capacitor":ids[1],"part":ids[0],"pins":["3"]}],"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    let app = h.state_mut();
    app.views.active.open_document(crate::editor_view::DocumentTarget::Sheet(second), &app.session);
    app.properties_open = true;
    let symbol = app.session.project().unwrap().for_sheet(second).unwrap().symbols()[0].id();
    select_symbol_id(&mut h, &symbol);
    h.get_by_label("Decoupled by");
    h.get_by_label("pin 3 · not placed");
}

/// A capacitor on a copied child sheet is a part of its own: clearing its tie there leaves the tie
/// of the sheet it was copied from.
#[test]
fn schematic_properties_address_the_capacitor_of_a_copied_sheet() {
    use pcbcraft_engine::{
        clipboard::{COPY, PASTE},
        hierarchy::CREATE_CHILD,
        schematic::GRID_NM,
    };
    let mut h = harness();
    h.set_size(egui::vec2(1400., 1000.));
    h.state_mut().run("project.new", &json!({}));
    let root = h.state().session.project().unwrap().sheet_target();
    let apply = |h: &mut Harness<'_, PcbApp>, id: &str, mut params: Value| {
        params["expected_revision"] = json!(h.state().session.revision());
        h.state_mut().session.execute(id, &params).unwrap()
    };
    apply(&mut h, CREATE_CHILD, json!({"sheet":root.id(),"name":"Power","x_nm":0,"y_nm":0}));
    let project = h.state().session.snapshot().unwrap();
    let block = project.sheet_symbols()[0].id;
    let child = project.child_sheet(block).unwrap();
    for (definition, x) in [("capacitor", 0), ("resistor", 40 * GRID_NM)] {
        apply(&mut h, PLACE_SYMBOL, json!({"sheet":child.id(),"definition":definition,"x_nm":x,"y_nm":0}));
    }
    let drawing = h.state().session.project().unwrap().for_sheet(child).unwrap();
    let parts: Vec<_> = drawing.symbols().iter().map(|symbol| symbol.component_id()).collect();
    apply(&mut h, EDIT, json!({"ties":[{"capacitor":parts[0],"part":parts[1],"pins":["1"]}]}));
    let items = json!(pcbcraft_engine::selection::Selection::default());
    let copied = apply(&mut h, COPY, json!({"items":items,"objects":[format!("sheet-symbol-{block}")],"sheet":root.id()}));
    let text = copied["clipboard"].as_str().unwrap();
    apply(&mut h, PASTE, json!({"text":text,"sheet":root.id(),"x_nm":50 * GRID_NM,"y_nm":50 * GRID_NM}));
    let project = h.state().session.snapshot().unwrap();
    assert_eq!(project.decoupling().ties.len(), 2);
    let pasted = project.sheet_symbols().iter().map(|block| project.child_sheet(block.id).unwrap()).find(|sheet| *sheet != child).unwrap();
    let copies = project.for_sheet(pasted).unwrap();
    let copy = copies.symbols().iter().find(|symbol| symbol.definition.reference_prefix() == "C").unwrap();
    assert_ne!(copy.component_id(), parts[0]);

    let app = h.state_mut();
    app.views.active.open_document(crate::editor_view::DocumentTarget::Sheet(pasted), &app.session);
    app.properties_open = true;
    select_symbol_id(&mut h, &copy.id());
    click(&mut h, "Clear tie");
    assert_eq!(h.state().message, None);
    let ties = &h.state().session.project().unwrap().decoupling().ties;
    assert_eq!(ties.iter().map(|tie| format!("component-{}", tie.capacitor)).collect::<Vec<_>>(), [parts[0].clone()]);
}

/// The section's controls stay inside the panel in a wide and a narrow window, and are published
/// under the view's own names.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn schematic_properties_fit_and_publish_their_targets() {
    let (mut h, _, parts, _) = schematic(false);
    let revision = h.state().session.revision();
    let tie = json!([{"capacitor":parts[0],"part":parts[1],"pins":["1","2"],"max_distance_nm":1_000_000}]);
    h.state_mut().run(EDIT, &json!({"ties":tie,"expected_revision":revision}));
    h.state_mut().automation.observing = true;
    h.run();
    let view = h.state().views.active.id().0;
    let targets = pcbcraft_chrome::automation::targets(&h.ctx);
    for key in ["pin", "limit", "clear"] {
        let name = format!("properties:decoupling:{view}:{key}");
        assert_eq!(targets.iter().filter(|target| target.name == name && target.enabled).count(), 1, "{name}");
    }
    for width in [1400., 420.] {
        h.set_size(egui::vec2(width, 1000.));
        h.run();
        let panel = h.state().views.active.schematic.properties.rect;
        let controls = [
            h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Pin").rect(),
            h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Limit (mm)").rect(),
            h.get_by_label("Clear tie").rect(),
            h.get_by_label("not placed").rect(),
        ];
        for rect in controls {
            assert!(rect.left() >= panel.left() && rect.right() <= panel.right(), "{width}: {rect:?} in {panel:?}");
        }
    }
}
