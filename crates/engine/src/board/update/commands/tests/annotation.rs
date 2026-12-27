use super::*;
use crate::{MOVE_SYMBOL, SET_FOOTPRINT_REFERENCE_TEXT, annotation};

/// Apply a scoped proposal with a new start; both steps use the public annotation commands.
fn renumber(session: &mut Session, start: usize) {
    let sheet = session.project().unwrap().sheet_target().id();
    let review = session
        .execute(annotation::PREVIEW, &json!({"sheet":sheet,"options":{"renumber_unlocked":true,"sheets":{(sheet.to_string()):{"start":start}}}}))
        .unwrap();
    assert_eq!(review["annotation_preview"]["errors"], json!([]));
    session.apply(annotation::APPLY, &json!({"token":review["token"]})).unwrap();
}

/// Swapping two live designators keeps the accepted net and both placements, even after reopening.
#[test]
fn annotation_keeps_placed_footprints_and_unnamed_net_in_the_accepted_board() {
    let mut session = super::super::super::tests::fixture();
    let fixture = session.snapshot().unwrap();
    let symbols: Vec<_> = fixture.symbols().iter().map(|unit| unit.id()).collect();
    let board = fixture.boards().next().unwrap();
    let footprints: Vec<_> = board.footprints().map(|footprint| footprint.id).collect();
    // The second symbol sorts before the first, so numbering from 1 exchanges their references.
    edit(&mut session, MOVE_SYMBOL, json!({"symbol":symbols[0],"x_nm":0,"y_nm":5_080_000}));
    let offset = json!({"x_nm":1_200_000,"y_nm":-800_000});
    edit(
        &mut session,
        SET_FOOTPRINT_REFERENCE_TEXT,
        json!({"footprint":footprints[0],"offset":offset,"appearance":{
        "align":"end","rotation":45,"visible":true,"size":{"height_nm":1_100_000,"stroke_width_nm":140_000}}}),
    );
    edit(&mut session, SET_FOOTPRINT_REFERENCE_TEXT, json!({"footprint":footprints[1],"appearance":{"text":"LOCAL"}}));
    edit(&mut session, CONNECT_PINS, json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[1],"terminal":"2"}}));
    edit(&mut session, INITIALIZE_UPDATE_BASELINE, json!({}));
    let before = session.snapshot().unwrap();
    let old_board = before.boards().next().unwrap();
    let old_footprints: Vec<_> = old_board.footprints().collect();
    assert_eq!(old_footprints.iter().map(|footprint| footprint.reference.as_ref()).collect::<Vec<_>>(), ["R1", "R2"]);
    let old_net_name = before.electrical_connectivity().net_name(0);
    assert!(old_net_name.starts_with("Net-"));
    assert!(old_footprints[0].pads.iter().any(|pad| pad.net.as_deref() == Some(old_net_name.as_str())));
    assert_eq!(old_footprints[0].reference_appearance.rotation, 45);
    assert_eq!(json!(old_footprints[0].reference_offset), offset);
    plan(&mut session);
    assert!(session.cached_board_update().unwrap().changes.is_noop());

    renumber(&mut session, 1);
    let after = session.snapshot().unwrap();
    let new_board = after.boards().next().unwrap();
    assert_eq!(new_board.target, old_board.target);
    assert_eq!(after.symbols(), before.symbols());
    assert_eq!(after.electrical_connectivity().net_name(0), old_net_name);
    assert_eq!(after.board.baseline, before.board.baseline);
    assert_eq!(new_board.inspect_netlist(), old_board.inspect_netlist());
    let new_footprints: Vec<_> = new_board.footprints().collect();
    assert_eq!(new_footprints.len(), old_footprints.len());
    for ((old, new), (reference, printed)) in old_footprints.iter().zip(new_footprints).zip([("R2", "R2"), ("R1", "LOCAL")]) {
        assert_eq!((&new.id, &new.component), (&old.id, &old.component));
        assert_eq!((new.position, new.rotation, new.bottom), (old.position, old.rotation, old.bottom));
        assert_eq!(new.pads, old.pads);
        assert_eq!(new.reference, reference);
        let part = after.components().find(|part| part.id() == new.component).unwrap();
        assert_eq!(part.reference(), new.reference);
        assert_eq!(new.reference_offset, old.reference_offset);
        assert_eq!(new.reference_text, old.reference_text);
        let mut expected = old.reference_appearance.clone();
        expected.text = printed.into();
        assert_eq!(new.reference_appearance, expected);
    }

    plan(&mut session);
    let changes = session.cached_board_update().unwrap().changes;
    assert!(changes.is_noop());
    assert!(changes.components.is_empty());
    assert!(changes.added_nets.is_empty());
    assert!(changes.removed_nets.is_empty());
    assert!(changes.blockers.is_empty());

    let documents = encode_documents(after.clone()).unwrap();
    let before_documents = encode_documents(before.clone()).unwrap();
    let board_path = before.board_document_path().unwrap();
    assert_eq!(documents[&board_path], before_documents[&board_path]);
    session.open_snapshot(decode_documents(&documents).unwrap());
    let reopened = session.project().unwrap().boards().next().unwrap();
    assert_eq!(reopened.footprint(&footprints[0]).unwrap().reference, "R2");
    assert_eq!(reopened.footprint(&footprints[1]).unwrap().reference, "R1");
    plan(&mut session);
    assert!(session.cached_board_update().unwrap().changes.is_noop());
}

/// An already pending removal keeps the last visible designator when live parts are renumbered.
#[test]
fn annotation_leaves_a_retained_footprint_and_its_pending_removal_unchanged() {
    let mut session = initialized();
    renumber(&mut session, 100);
    let project = session.snapshot().unwrap();
    let removed = &project.symbols()[1];
    let removed_id = removed.component;
    let symbol = removed.id();
    edit(&mut session, DELETE_SYMBOL, json!({"symbol":symbol}));
    let before = session.snapshot().unwrap();
    let old_view = before.boards().next().unwrap();
    let old = old_view.footprints().find(|footprint| footprint.pending_removal).unwrap();
    assert_eq!(old.reference, "R101");
    plan(&mut session);
    let pending = session.cached_board_update().unwrap().changes.clone();
    assert_eq!(pending.components, [ComponentChange::Removed { component: removed_id }]);

    renumber(&mut session, 200);
    let after = session.snapshot().unwrap();
    let view = after.boards().next().unwrap();
    let new = view.footprints().find(|footprint| footprint.id == old.id).unwrap();
    assert!(new.pending_removal);
    assert_eq!((new.reference, new.component), (old.reference, old.component));
    assert_eq!(new.reference_appearance, old.reference_appearance);
    assert_eq!(view.footprints().find(|footprint| !footprint.pending_removal).unwrap().reference, "R200");
    plan(&mut session);
    assert_eq!(session.cached_board_update().unwrap().changes, &pending);
}

/// Repairing duplicate displayed designators keeps board identity, placements, silkscreen
/// overrides, unnamed nets and accepted history, and undoes/redoes in one step.
#[test]
fn duplicate_repair_keeps_placed_footprints_and_accepted_board() {
    let mut session = super::super::super::tests::fixture();
    let fixture = session.snapshot().unwrap();
    let symbols: Vec<_> = fixture.symbols().iter().map(|unit| unit.id()).collect();
    let board = fixture.boards().next().unwrap();
    let footprints: Vec<_> = board.footprints().map(|footprint| footprint.id).collect();
    let offset = json!({"x_nm":1_200_000,"y_nm":-800_000});
    edit(
        &mut session,
        SET_FOOTPRINT_REFERENCE_TEXT,
        json!({"footprint":footprints[0],"offset":offset,"appearance":{
        "align":"end","rotation":45,"visible":true,"size":{"height_nm":1_100_000,"stroke_width_nm":140_000}}}),
    );
    edit(&mut session, SET_FOOTPRINT_REFERENCE_TEXT, json!({"footprint":footprints[1],"appearance":{"text":"LOCAL"}}));
    edit(&mut session, CONNECT_PINS, json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[1],"terminal":"2"}}));
    edit(&mut session, INITIALIZE_UPDATE_BASELINE, json!({}));

    let mut docs = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut entry: Value = serde_json::from_slice(&docs[crate::persistence::ENTRY_POINT]).unwrap();
    entry["components"][1]["reference"] = json!("R1");
    docs.insert(crate::persistence::ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
    session.open_snapshot(decode_documents(&docs).unwrap());

    let before = session.snapshot().unwrap();
    assert_eq!(before.duplicate_references().len(), 1);
    assert_eq!(before.duplicate_references()[0].reference, "R1");
    let old_board = before.boards().next().unwrap();
    let old_footprints: Vec<_> = old_board.footprints().collect();
    assert_eq!(old_footprints.iter().map(|footprint| footprint.reference.as_ref()).collect::<Vec<_>>(), ["R1", "R1"]);
    let old_net_name = before.electrical_connectivity().net_name(0);
    assert!(old_net_name.starts_with("Net-"));
    plan(&mut session);
    assert!(session.cached_board_update().unwrap().changes.is_noop());

    let review = session.execute(annotation::PREVIEW, &json!({"options":{"reset_duplicates":true}})).unwrap();
    assert_eq!(review["annotation_preview"]["errors"], json!([]));
    let rows = review["annotation_preview"]["rows"].as_array().unwrap();
    assert_eq!(
        rows.iter().map(|row| (row["current"].as_str().unwrap(), row["proposed"].as_str().unwrap())).collect::<Vec<_>>(),
        [("R1", "R1"), ("R1", "R2")]
    );
    session.apply(annotation::APPLY, &json!({"token":review["token"]})).unwrap();

    let after = session.snapshot().unwrap();
    assert!(after.duplicate_references().is_empty());
    let new_board = after.boards().next().unwrap();
    assert_eq!(new_board.target, old_board.target);
    assert_eq!(after.symbols(), before.symbols());
    assert_eq!(after.electrical_connectivity().net_name(0), old_net_name);
    assert_eq!(after.board.baseline, before.board.baseline);
    assert_eq!(new_board.inspect_netlist(), old_board.inspect_netlist());
    let new_footprints: Vec<_> = new_board.footprints().collect();
    assert_eq!(new_footprints.len(), old_footprints.len());
    for ((old, new), (reference, printed)) in old_footprints.iter().zip(new_footprints).zip([("R1", "R1"), ("R2", "LOCAL")]) {
        assert_eq!((&new.id, &new.component), (&old.id, &old.component));
        assert_eq!((new.position, new.rotation, new.bottom), (old.position, old.rotation, old.bottom));
        assert_eq!(new.pads, old.pads);
        assert_eq!(new.reference, reference);
        let part = after.components().find(|part| part.id() == new.component).unwrap();
        assert_eq!(part.reference(), new.reference);
        assert_eq!(new.reference_offset, old.reference_offset);
        assert_eq!(new.reference_text, old.reference_text);
        let mut expected = old.reference_appearance.clone();
        expected.text = printed.into();
        assert_eq!(new.reference_appearance, expected);
    }

    plan(&mut session);
    let changes = session.cached_board_update().unwrap().changes;
    assert!(changes.is_noop());
    assert!(changes.components.is_empty());
    assert!(changes.added_nets.is_empty());
    assert!(changes.removed_nets.is_empty());
    assert!(changes.blockers.is_empty());

    let documents = encode_documents(after.clone()).unwrap();
    let before_documents = encode_documents(before.clone()).unwrap();
    let board_path = before.board_document_path().unwrap();
    assert_eq!(documents[&board_path], before_documents[&board_path]);

    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(session.project().unwrap().duplicate_references().len(), 1);
    assert_eq!(session.project().unwrap().boards().next().unwrap().footprints().map(|f| f.reference).collect::<Vec<_>>(), ["R1", "R1"]);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert!(session.project().unwrap().duplicate_references().is_empty());
    assert_eq!(session.project().unwrap().boards().next().unwrap().footprints().map(|f| f.reference).collect::<Vec<_>>(), ["R1", "R2"]);

    session.open_snapshot(decode_documents(&documents).unwrap());
    let reopened = session.project().unwrap().boards().next().unwrap();
    for (id, reference) in footprints.iter().zip(["R1", "R2"]) {
        let saved = new_board.footprint(id).unwrap();
        let restored = reopened.footprint(id).unwrap();
        assert_eq!(restored.reference, reference);
        assert_eq!(restored.component, saved.component);
        assert_eq!(restored.reference_offset, saved.reference_offset);
        assert_eq!(restored.reference_appearance, saved.reference_appearance);
    }
    plan(&mut session);
    assert!(session.cached_board_update().unwrap().changes.is_noop());
}
