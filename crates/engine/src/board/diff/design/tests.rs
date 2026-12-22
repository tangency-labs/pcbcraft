use super::*;
use crate::{CONNECT_PINS, DELETE_SYMBOL, INITIALIZE_UPDATE_BASELINE, PLACE_FOOTPRINT, PLACE_RESISTOR, SET_SYMBOL_FIELDS, Session, persistence};
use serde_json::{Value, json};
use std::sync::Arc;

/// Use the shared authoring path for fixtures, including allocation and revision checks.
fn edit(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

/// Start two logical parts before choosing their footprints or accepting board input.
fn schematic_with_board(create_board: bool) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":create_board})).unwrap();
    for (index, value) in ["1k", "2k"].into_iter().enumerate() {
        edit(&mut session, PLACE_RESISTOR, json!({"x_nm":index as i64 * 10_000_000,"y_nm":0}));
        let symbol = symbol_id(session.project().unwrap(), index);
        edit(&mut session, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":format!("R{}", index + 1),"value":value}));
    }
    session
}

/// Return the command handle used by schematic commands for a placed symbol.
fn symbol_id(project: &Project, index: usize) -> String {
    crate::schematic::symbol_id(project.symbols()[index].ordinal)
}

/// Start comparable schematic intent with a registered board.
fn schematic() -> Session {
    schematic_with_board(true)
}

/// Place each command-built component using a real built-in footprint.
fn place(session: &mut Session, footprint: &str) {
    let project = session.project().unwrap();
    let symbols: Vec<_> = (0..project.symbols().len()).map(|index| symbol_id(project, index)).collect();
    for (index, symbol) in symbols.into_iter().enumerate() {
        edit(session, PLACE_FOOTPRINT, json!({"symbol":symbol,"definition":footprint,"pin_1_pad":1,"x_nm":index as i64 * 10_000_000,"y_nm":0}));
    }
}

/// Assemble a board with known accepted values and one shared footprint definition.
fn accepted_board() -> Session {
    let mut session = schematic();
    place(&mut session, "resistor-0402");
    edit(&mut session, INITIALIZE_UPDATE_BASELINE, json!({}));
    session
}

/// Reload fixture bytes through the same decoder used for real revisions.
fn packed(session: &Session) -> (Vec<u8>, Arc<Project>) {
    let bytes = persistence::encode_packed(session.snapshot().unwrap()).unwrap();
    let parsed = persistence::decode_packed(&bytes).unwrap().project;
    (bytes, parsed)
}

/// A schematic-only value edit produces one row with that stable part ID and both values.
#[test]
fn one_value_change_reports_only_that_part_instance_without_mutation() {
    let mut session = accepted_board();
    let (before_bytes, before) = packed(&session);
    let target = before.board_target().unwrap();
    let symbol = symbol_id(session.project().unwrap(), 0);
    let id = *before.components.keys().next().unwrap();
    edit(&mut session, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":"R1","value":"22k"}));
    let revision = session.revision();
    let (after_bytes, after) = packed(&session);
    let report = compare(&before, &after, target).unwrap();
    assert_eq!(report.components.total, 1);
    assert_eq!(report.components.rows.len(), 1);
    let change = &report.components.rows[0];
    assert_eq!(change.id, id);
    assert_eq!(change.fields, ["value"]);
    assert_eq!(change.before.as_ref().unwrap().value, "1k");
    assert_eq!(change.after.as_ref().unwrap().value, "22k");
    let nets = report.connections;
    assert_eq!((nets.added.total, nets.removed.total, report.library.total, report.unresolved_board_part_instances.total), (0, 0, 0, 0));
    let same = compare(&before, &before, target).unwrap();
    assert_eq!((same.components.total, same.library.total), (0, 0));
    assert_eq!(session.revision(), revision);
    assert!(session.available("edit.undo"));
    assert_eq!(persistence::encode_packed(before).unwrap(), before_bytes);
    assert_eq!(persistence::encode_packed(after).unwrap(), after_bytes);
}

/// Dropping a captured quantity is a value change even when the plain text is canonical.
#[test]
fn typed_baseline_and_plain_schematic_with_identical_text_differ() {
    let mut session = schematic();
    let symbol = symbol_id(session.project().unwrap(), 0);
    edit(&mut session, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":"R1","value":"4700 Ohm"}));
    place(&mut session, "resistor-0402");
    edit(&mut session, INITIALIZE_UPDATE_BASELINE, json!({}));
    let (_, plain) = packed(&session);
    let mut before = (*plain).clone();
    let baseline = Arc::make_mut(Arc::make_mut(&mut before.board).baseline.as_mut().unwrap());
    baseline.format = crate::board::update::QUANTITY_FORMAT.into();
    let part = baseline.components.values_mut().find(|p| p.reference == "R1").unwrap();
    part.primary_quantity = Some(crate::library::parts::Value::Quantity { value: "4700".into(), unit: "Ohm".into() });
    baseline.validate().unwrap();
    let report = compare(&before, &before, before.board_target().unwrap()).unwrap();
    assert_eq!(report.components.total, 1);
    let row = &report.components.rows[0];
    assert_eq!(row.fields, ["value"]);
    assert_eq!(row.before.as_ref().unwrap().value, row.after.as_ref().unwrap().value);
    assert!(row.before.as_ref().unwrap().primary_quantity.is_some());
    assert!(row.after.as_ref().unwrap().primary_quantity.is_none());
}

/// A schematic wire creates a group of numbered terminals; the changed footprint
/// is separate, and the selected library's missing pin is counted only once.
#[test]
fn compares_connections_and_saved_library_without_substituting_another_footprint() {
    let mut session = schematic();
    let common = session.snapshot().unwrap();
    place(&mut session, "resistor-0402");
    edit(&mut session, INITIALIZE_UPDATE_BASELINE, json!({}));
    let before = session.snapshot().unwrap();
    session.open_snapshot(common);
    place(&mut session, "resistor-0603");
    let symbols = [0, 1].map(|index| symbol_id(session.project().unwrap(), index));
    edit(&mut session, CONNECT_PINS, json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[1],"terminal":"2"}}));
    let mut after = (*session.snapshot().unwrap()).clone();
    // Model a package edit on a copy that retained the accepted capture.
    Arc::make_mut(&mut after.board).baseline = before.board.baseline.clone();
    let report = compare(&before, &after, before.board_target().unwrap()).unwrap();
    assert_eq!(report.components.total, 2);
    assert!(report.components.rows.iter().all(|row| row.fields == ["footprint"]));
    let connections = report.connections;
    assert_eq!((connections.added.total, connections.removed.total), (1, 0));
    let group = &connections.added.rows[0];
    assert_eq!(group.terminal_count, 2);
    let expected = after.components.keys().copied().zip(["1", "2"]);
    for (id, number) in expected {
        assert!(group.terminals.iter().any(|pin| pin.component == id && pin.terminal == number));
    }
    assert_eq!(report.library.total, 1);
    assert_eq!(report.library.rows[0].footprint, "resistor-0402");
    assert!(matches!(report.library.rows[0].exact_pin, ExactPin::Missing));
    assert_eq!(report.library.rows[0].newest_saved_revision, None);
}

/// Put a local label on pin 1 of a command-built component.
fn local_label(session: &mut Session, symbol_index: usize, name: &str) -> String {
    let project = session.project().unwrap();
    let pin = project.symbols()[symbol_index].terminals().into_iter().find(|pin| pin.number() == "1").unwrap();
    let at = project.terminal_position(pin).unwrap();
    edit(session, crate::net_labels::ADD, json!({"name":name,"style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
    let project = session.project().unwrap();
    let label = project.net_labels().iter().find(|label| label.at == at).unwrap();
    label.object_id()
}

/// Adding or removing one label is not a pin-to-pin change; matching names on distinct
/// pins really do connect the pair, and removing one of those labels breaks that pair.
#[test]
fn isolated_labels_do_not_change_connections_but_same_name_joins_do() {
    let mut session = schematic();
    place(&mut session, "resistor-0402");
    let placed = session.snapshot().unwrap();
    edit(&mut session, INITIALIZE_UPDATE_BASELINE, json!({}));
    let plain_board = session.snapshot().unwrap();
    session.open_snapshot(Arc::clone(&placed));
    let first_label = local_label(&mut session, 0, "Signal");
    edit(&mut session, INITIALIZE_UPDATE_BASELINE, json!({}));
    let singleton_board = session.snapshot().unwrap();
    assert_eq!(singleton_board.board.baseline.as_ref().unwrap().nets[0].terminals.len(), 1);
    edit(&mut session, crate::net_labels::DELETE, json!({"id":first_label}));
    let unlabeled = session.snapshot().unwrap();

    session.open_snapshot(placed);
    local_label(&mut session, 0, "Signal");
    let second_label = local_label(&mut session, 1, "Signal");
    edit(&mut session, INITIALIZE_UPDATE_BASELINE, json!({}));
    let joined_board = session.snapshot().unwrap();
    edit(&mut session, crate::net_labels::DELETE, json!({"id":second_label}));
    let split = session.snapshot().unwrap();
    for (case, board, schematic, expected) in [
        ("add isolated label", &plain_board, &singleton_board, (0, 0)),
        ("remove isolated label", &singleton_board, &unlabeled, (0, 0)),
        ("join two labeled pins", &singleton_board, &joined_board, (1, 0)),
        ("break a two-pin join", &joined_board, &split, (0, 1)),
    ] {
        let mut selected = (**schematic).clone();
        Arc::make_mut(&mut selected.board).baseline = board.board.baseline.clone();
        let report = compare(board, &selected, board.board_target().unwrap()).unwrap();
        assert_eq!(report.components.total, 0, "{case}");
        let nets = report.connections;
        assert_eq!((nets.added.total, nets.removed.total), expected, "{case}");
        for group in nets.added.rows.iter().chain(&nets.removed.rows) {
            assert_eq!(group.terminal_count, 2, "{case}");
            let pins: BTreeSet<_> = schematic.components.keys().copied().collect();
            assert_eq!(group.terminals.iter().map(|pin| pin.component).collect::<BTreeSet<_>>(), pins, "{case}");
            assert!(group.terminals.iter().all(|pin| pin.terminal == "1"), "{case}");
        }
    }
}

/// Only the selected watermark can distinguish a deletion from an unknown number.
#[test]
fn deletion_and_older_or_unmarked_save_are_distinct() {
    let mut session = schematic();
    let symbols = [0, 1].map(|index| symbol_id(session.project().unwrap(), index));
    edit(&mut session, CONNECT_PINS, json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[1],"terminal":"2"}}));
    place(&mut session, "resistor-0402");
    edit(&mut session, INITIALIZE_UPDATE_BASELINE, json!({}));
    let still_live = session.snapshot().unwrap();
    let symbol = symbol_id(&still_live, 0);
    edit(&mut session, DELETE_SYMBOL, json!({"symbol":symbol}));
    let retired = session.snapshot().unwrap();
    let target = retired.board_target().unwrap();
    let mut selected = (*retired).clone();
    selected.numeric_id_high_water = still_live.numeric_id_high_water;
    let report = compare(&still_live, &selected, target).unwrap();
    assert_eq!(report.components.total, 1);
    assert!(report.components.rows[0].after.is_none());
    assert_eq!(report.connections.removed.total, 1);
    selected.numeric_id_high_water = None;
    let unknown = compare(&still_live, &selected, target).unwrap();
    assert_eq!(unknown.unresolved_board_part_instances.total, 1);
    assert_eq!(unknown.components.total, 0);
    let mut earlier = Session::default();
    earlier.apply("project.new", &json!({"create_board":true})).unwrap();
    let empty = earlier.snapshot().unwrap();
    edit(&mut earlier, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    place(&mut earlier, "resistor-0402");
    edit(&mut earlier, INITIALIZE_UPDATE_BASELINE, json!({}));
    let board = earlier.snapshot().unwrap();
    let report = compare(&board, &empty, board.board_target().unwrap()).unwrap();
    assert_eq!((report.components.total, report.unresolved_board_part_instances.total), (0, 1));
}

/// Missing history or an unrelated revision is a refusal, not a zero-difference report.
#[test]
fn refuses_missing_baseline_or_wrong_project_or_board() {
    let no_baseline = schematic().snapshot().unwrap();
    let accepted = accepted_board().snapshot().unwrap();
    let board = accepted.board_target().unwrap();
    assert!(compare(&no_baseline, &no_baseline, no_baseline.board_target().unwrap()).unwrap_err().contains("no accepted schematic baseline"));
    assert!(compare(&accepted, &no_baseline, board).unwrap_err().contains("different project"));
    assert!(compare(&accepted, &accepted, no_baseline.board_target().unwrap()).unwrap_err().contains("absent from the board revision"));
    assert_eq!(compare(&accepted, &accepted, board).unwrap().components.total, 0);
}

/// Select a schematic-only revision from the same project, but never substitute package
/// intent belonging to a different physical board independently created in that project.
#[test]
fn schematic_only_revision_is_supported_but_another_board_is_not() {
    let mut session = schematic_with_board(false);
    let schematic = session.snapshot().unwrap();
    edit(&mut session, "pcb.create_board", json!({}));
    place(&mut session, "resistor-0402");
    edit(&mut session, INITIALIZE_UPDATE_BASELINE, json!({}));
    let accepted = session.snapshot().unwrap();
    let target = accepted.board_target().unwrap();
    let report = compare(&accepted, &schematic, target).unwrap();
    assert!(!report.matching.shared_history);
    assert_eq!((report.components.total, report.uncertain.total), (0, 2));
    assert!(report.uncertain.rows.iter().all(|row| row.reason == "unverified_history"));
    session.open_snapshot(schematic);
    edit(&mut session, "pcb.create_board", json!({}));
    let other = session.snapshot().unwrap();
    assert_ne!(other.board_target(), Some(target));
    assert!(compare(&accepted, &other, target).unwrap_err().contains("package intent for a different board"));
}

/// Each sibling removes a different inherited part, then reuses the same new number.
#[test]
fn independently_created_part_instances_are_not_matched_by_counter_or_reference() {
    let root = schematic().snapshot().unwrap();
    let mut session = Session::default();
    let mut sibling = Session::default();
    for (index, branch) in [&mut session, &mut sibling].into_iter().enumerate() {
        branch.open_snapshot(Arc::clone(&root));
        edit(branch, DELETE_SYMBOL, json!({"symbol":symbol_id(&root, index)}));
        edit(branch, PLACE_RESISTOR, json!({"x_nm":20_000_000,"y_nm":0}));
        let symbol = symbol_id(branch.project().unwrap(), 1);
        edit(branch, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":"R3","value":format!("{index}k")}));
        place(branch, "resistor-0402");
        edit(branch, INITIALIZE_UPDATE_BASELINE, json!({}));
    }
    let before = session.snapshot().unwrap();
    let after = sibling.snapshot().unwrap();
    let report = compare(&before, &after, before.board_target().unwrap()).unwrap();
    assert_eq!(report.matching.divergence_detected, Some(true));
    assert_eq!(report.uncertain.total, 1);
    assert_eq!(report.uncertain.rows[0].reason, "divergent_saves");
    assert_eq!(report.uncertain.rows[0].candidates.fields, ["value"]);
    assert_eq!(report.components.total, 0);
    assert_eq!(report.unresolved_board_part_instances.total, 1);
    assert_eq!(report.unresolved_selected_parts.total, 1);
}

/// Opening history must never mask a subsequent board acceptance in the same session.
#[test]
fn saved_addresses_follow_only_the_baseline_upgraded_on_open() {
    let original = accepted_board().snapshot().unwrap();
    let target = original.board_target().unwrap();
    let mut opened = (*original).clone();
    let baseline = Arc::make_mut(Arc::make_mut(&mut opened.board).baseline.as_mut().unwrap());
    baseline.components.values_mut().next().unwrap().package.as_mut().unwrap().library = Some("renamed".into());
    let saved = SavedDesign::before_upgrade(&original, &opened).unwrap();
    let initial = compare_saved(&opened, &original, target, Some(&saved)).unwrap();
    assert_eq!(initial.library.total, 0);
    // A made-up address is not a recognized migration for component matching.
    assert!(!initial.matching.shared_history);
    assert_eq!(initial.components.total, 0);
    assert_eq!(initial.uncertain.rows[0].candidates.fields, ["footprint"]);
    let baseline = Arc::make_mut(Arc::make_mut(&mut opened.board).baseline.as_mut().unwrap());
    baseline.components.values_mut().next().unwrap().value = "33k".into();
    let updated = compare_saved(&opened, &original, target, Some(&saved)).unwrap();
    assert_eq!(updated.components.total, 0);
    assert_eq!(updated.uncertain.rows[0].candidates.fields, ["value", "footprint"]);
    assert_eq!(updated.library.rows[0].library, "renamed");
    assert!(matches!(updated.library.rows[0].exact_pin, ExactPin::Missing));
}

/// Preserve both candidates and the shared group even if only identity evidence changed.
#[test]
fn symbol_and_reference_change_is_uncertain_without_divergence() {
    let mut session = schematic();
    local_label(&mut session, 0, "Signal");
    local_label(&mut session, 1, "Signal");
    place(&mut session, "resistor-0402");
    edit(&mut session, INITIALIZE_UPDATE_BASELINE, json!({}));
    let selected = session.snapshot().unwrap();
    let mut before = (*selected).clone();
    let baseline = Arc::make_mut(Arc::make_mut(&mut before.board).baseline.as_mut().unwrap());
    let part = baseline.components.values_mut().next().unwrap();
    part.reference = "R9".into();
    part.revision += 1;
    let report = compare(&before, &before, before.board_target().unwrap()).unwrap();
    assert_eq!((report.components.total, report.uncertain.total), (0, 1));
    let pair = &report.uncertain.rows[0];
    assert_eq!(pair.reason, "symbol_and_reference");
    assert_eq!(pair.candidates.before.as_ref().unwrap().reference, "R9");
    assert_eq!(pair.candidates.after.as_ref().unwrap().reference, "R1");
    assert_eq!((pair.accepted_groups.total, pair.selected_groups.total), (1, 1));
}

/// Even matching project, board, counters, references and source provenance cannot
/// rescue a conflicting accepted record.
#[test]
fn conflicting_capture_with_equal_counters_is_not_an_edit() {
    let mut session = accepted_board();
    let before = session.snapshot().unwrap();
    let symbol = symbol_id(&before, 0);
    edit(&mut session, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":"R1","value":"12k"}));
    let mut selected = (*session.snapshot().unwrap()).clone();
    let baseline = Arc::make_mut(Arc::make_mut(&mut selected.board).baseline.as_mut().unwrap());
    baseline.components.values_mut().next().unwrap().value = "10k".into();
    let report = compare(&before, &selected, before.board_target().unwrap()).unwrap();
    assert!(!report.matching.shared_history);
    assert_eq!((report.components.total, report.uncertain.total), (0, 2));
    assert_eq!(report.uncertain.rows[0].reason, "unverified_history");
}

/// A reused designator is only a hint, never a pairing key.
#[test]
fn replacement_keeps_two_rows_with_reciprocal_hints() {
    let mut session = accepted_board();
    let before = session.snapshot().unwrap();
    let old = *before.components.keys().next().unwrap();
    edit(&mut session, DELETE_SYMBOL, json!({"symbol":symbol_id(&before, 0)}));
    edit(&mut session, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    let symbol = symbol_id(session.project().unwrap(), 1);
    edit(&mut session, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":"R1","value":"1k"}));
    let selected = session.snapshot().unwrap();
    let new = *selected.components.keys().next_back().unwrap();
    let report = compare(&before, &selected, before.board_target().unwrap()).unwrap();
    assert_eq!(report.components.total, 2);
    assert_eq!(report.components.rows[0].possible_matches.rows, [new]);
    assert_eq!(report.components.rows[1].possible_matches.rows, [old]);
}

/// Check the last complete and first truncated result without long or timing-sensitive fixtures.
#[test]
fn connection_detail_limits_keep_full_group_and_terminal_counts() {
    let groups: Vec<Group<'_>> = (1..=ROW_LIMIT + 1).map(|i| vec![(i as u64, "1"); TERMINAL_LIMIT + usize::from(i > 1)]).collect();
    let complete = group_changes(groups.iter().take(ROW_LIMIT));
    assert_eq!((complete.total, complete.rows.len()), (ROW_LIMIT, ROW_LIMIT));
    let truncated = group_changes(groups.iter());
    assert_eq!((truncated.total, truncated.rows.len()), (ROW_LIMIT + 1, ROW_LIMIT));
    for (row, terminals) in truncated.rows.iter().zip(&groups) {
        assert_eq!(row.terminal_count, terminals.len());
        assert_eq!(row.terminals.len(), TERMINAL_LIMIT);
    }
}

/// Detect same-revision footprint content drift, newer embedded revisions alongside an exact
/// pin, reference changes and pin-to-pad mapping changes without substituting another pin.
#[test]
fn saved_library_reports_content_drift_and_newer_revision_and_mapping_changes() {
    let mut session = accepted_board();
    let before = session.snapshot().unwrap();
    let target = before.board_target().unwrap();
    let (key, original) = before.board.definitions.iter().next().unwrap();
    let key = key.clone();
    let original = Arc::clone(original);

    let mut drifted = (*before).clone();
    let mut modified = (*original).clone();
    modified.pads[0].width_nm += 100_000;
    Arc::make_mut(&mut drifted.board).definitions.insert(key.clone(), Arc::new(modified));
    let drift = compare(&before, &drifted, target).unwrap();
    assert_eq!(drift.library.total, 1);
    assert!(matches!(drift.library.rows[0].exact_pin, ExactPin::DifferentContent));
    assert_eq!(drift.library.rows[0].board_revision, key.2);
    assert_eq!(drift.library.rows[0].newest_saved_revision, Some(key.2));

    let mut newer = (*before).clone();
    let mut bumped = (*original).clone();
    bumped.revision = key.2 + 1;
    Arc::make_mut(&mut newer.board).definitions.insert((key.0.clone(), key.1.clone(), key.2 + 1), Arc::new(bumped));
    let with_newer = compare(&before, &newer, target).unwrap();
    assert_eq!(with_newer.library.total, 1);
    assert!(matches!(with_newer.library.rows[0].exact_pin, ExactPin::Same));
    assert_eq!(with_newer.library.rows[0].newest_saved_revision, Some(key.2 + 1));

    let symbol = symbol_id(session.project().unwrap(), 0);
    edit(&mut session, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":"R10","value":"1k"}));
    let renamed = compare(&before, session.project().unwrap(), target).unwrap();
    assert_eq!(renamed.components.total, 1);
    assert_eq!(renamed.components.rows[0].fields, ["reference"]);

    let baseline = before.board.baseline.as_ref().unwrap();
    let accepted_part = baseline.components.values().next().unwrap();
    let mut swapped = accepted_part.clone();
    let package = swapped.package.as_mut().unwrap();
    let pad_1 = package.mapping["1"].clone();
    let pad_2 = package.mapping["2"].clone();
    package.mapping.insert("1".into(), pad_2);
    package.mapping.insert("2".into(), pad_1);
    assert_eq!(changed_fields(accepted_part, &swapped, baseline.supports_primary_quantity()), ["mapping"]);
}
