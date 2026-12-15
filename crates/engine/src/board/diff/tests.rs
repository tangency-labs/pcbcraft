use super::*;
use crate::{
    Session,
    board::{arc, drawing, setup::LayerPurpose, teardrop, test_points, track, zones},
    persistence::{decode_documents, encode_documents},
    schematic::Point,
};
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

/// Apply a production command against the current revision, as other clients do.
fn edit(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

/// A two-layer board with a two-segment route and a through via clear of other copper.
fn fixture() -> Session {
    let mut session = track::tests::routed_fixture();
    let front = track::tests::copper_layers(&session)[0];
    let points = [0, 5_000_000, 10_000_000].map(|x_nm| Point { x_nm, y_nm: 30_000_000 });
    track::tests::route(&mut session, front, &points).unwrap();
    edit(&mut session, track::ADD_VIA, json!({"at":{"x_nm":0,"y_nm":40_000_000},"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    session
}

/// Moving one via and deleting one track yields precisely two UUID-addressed changes,
/// including after reopening both revisions. Comparison leaves history and native bytes alone.
#[test]
fn moved_via_and_deleted_track_are_the_only_changes() {
    let mut session = fixture();
    let before = session.snapshot().unwrap();
    let board = before.board_target().unwrap();
    let view = before.board_view(board).unwrap();
    let track = &view.tracks()[0];
    let via = &view.vias()[0];
    let track_id = track.id;
    let via_id = via.id;
    edit(&mut session, track::MOVE_TRACKS, json!({"board":board.board,"vias":[via_id],"dx_nm":1_000_000,"dy_nm":0}));
    edit(&mut session, track::DELETE_TRACKS, json!({"board":board.board,"tracks":[track_id]}));
    let after = session.snapshot().unwrap();
    let revision = session.revision();
    let before_docs = encode_documents(before.clone()).unwrap();
    let after_docs = encode_documents(after.clone()).unwrap();

    let diff = compare(&before, &after, board, MAX_REPORTED_CHANGES).unwrap();
    let expected_track = json!({"id":track_id,"kind":"track","change":"removed","before":{
        "layer":track.layer,"width_nm":track::DEFAULT_WIDTH_NM,"start":track.start,"end":track.end
    }});
    let expected_via = json!({"id":via_id,"kind":"via","change":"changed","properties":{
        "at":{"before":{"x_nm":0,"y_nm":40_000_000},"after":{"x_nm":1_000_000,"y_nm":40_000_000}}
    }});
    let expected = if track_id < via_id { [expected_track, expected_via] } else { [expected_via, expected_track] };
    assert_eq!(
        serde_json::to_value(&diff).unwrap(),
        json!({"board":board,"counts":{"added":0,"removed":1,"changed":1},"truncated":false,"changes":expected,"also_changed":[]})
    );
    let reopened_before = decode_documents(&before_docs).unwrap();
    let reopened_after = decode_documents(&after_docs).unwrap();
    assert_eq!(compare(&reopened_before, &reopened_after, board, 2).unwrap(), diff);
    let reversed = compare(&after, &before, board, 2).unwrap();
    assert_eq!(reversed.counts, ChangeCounts { added: 1, removed: 0, changed: 1 });
    assert!(reversed.changes.iter().any(|entry| entry.id == ObjectId::Uuid(track_id) && matches!(entry.change, Change::Added { .. })));
    let same = compare(&after, &reopened_after, board, 0).unwrap();
    assert_eq!(same.counts, ChangeCounts::default());
    assert!(same.changes.is_empty() && !same.truncated);
    assert!(Arc::ptr_eq(&after, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert_eq!(encode_documents(before.clone()).unwrap(), before_docs);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(compare(&before, session.project().unwrap(), board, 2).unwrap().counts, ChangeCounts { added: 0, removed: 0, changed: 1 });
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), after_docs);
}

/// Marking and clearing one via keeps its identity. A missing property side represents no mark.
#[test]
fn via_test_point_set_and_clear_report_only_the_mark() {
    let mut session = fixture();
    let before = session.snapshot().unwrap();
    let board = before.board_target().unwrap();
    let via_id = before.board_view(board).unwrap().vias()[0].id;
    let target = json!({"kind":"via","via":via_id});
    edit(&mut session, test_points::SET_TEST_POINT, json!({"board":board.board,"target":target,"purpose":"assembly","sides":"top"}));
    let marked = session.snapshot().unwrap();
    let reopened_marked = decode_documents(&encode_documents(marked.clone()).unwrap()).unwrap();
    edit(&mut session, test_points::SET_TEST_POINT, json!({"board":board.board,"target":target,"purpose":"assembly","sides":null}));
    let cleared = session.project().unwrap();

    for (old, new, reopened_old, reopened_new, property) in [
        (&*before, &*marked, &*before, &*reopened_marked, json!({"after":{"assembly":"top"}})),
        (&*marked, cleared, &*reopened_marked, cleared, json!({"before":{"assembly":"top"}})),
    ] {
        let diff = compare(old, new, board, 1).unwrap();
        assert_eq!(compare(reopened_old, reopened_new, board, 1).unwrap(), diff);
        assert_eq!(
            serde_json::to_value(diff).unwrap(),
            json!({"board":board,"counts":{"added":0,"removed":0,"changed":1},"truncated":false,"changes":[
                {"id":via_id,"kind":"via","change":"changed","properties":{"test_point":property}}
            ],"also_changed":[]})
        );
    }
    assert_eq!(compare(&before, cleared, board, 1).unwrap().counts, ChangeCounts::default());
}

/// A comparison spanning creation or removal includes both authored test-point purposes.
#[test]
fn marked_via_addition_and_removal_include_test_point_properties() {
    let mut session = fixture();
    let board = session.project().unwrap().board_target().unwrap();
    let via_id = session.project().unwrap().board_view(board).unwrap().vias()[0].id;
    edit(&mut session, track::DELETE_TRACKS, json!({"board":board.board,"vias":[via_id]}));
    let absent = session.snapshot().unwrap();
    edit(
        &mut session,
        track::ADD_VIA,
        json!({"board":board.board,"at":{"x_nm":0,"y_nm":40_000_000},"via_diameter_nm":600_000,"via_drill_nm":300_000}),
    );
    let via_id = session.project().unwrap().board_view(board).unwrap().vias()[0].id;
    let target = json!({"kind":"via","via":via_id});
    edit(&mut session, test_points::SET_TEST_POINT, json!({"board":board.board,"target":target,"purpose":"assembly","sides":"top"}));
    edit(&mut session, test_points::SET_TEST_POINT, json!({"board":board.board,"target":target,"purpose":"fabrication","sides":"both"}));
    let marked = session.project().unwrap();
    let properties = json!({"at":{"x_nm":0,"y_nm":40_000_000},"diameter_nm":600_000,"drill_nm":300_000,
        "test_point":{"assembly":"top","fabrication":"both"}});

    let added = compare(&absent, marked, board, 1).unwrap();
    assert_eq!(added.counts, ChangeCounts { added: 1, removed: 0, changed: 0 });
    assert_eq!(serde_json::to_value(added.changes).unwrap(), json!([{"id":via_id,"kind":"via","change":"added","after":properties}]));
    let removed = compare(marked, &absent, board, 1).unwrap();
    assert_eq!(removed.counts, ChangeCounts { added: 0, removed: 1, changed: 0 });
    assert_eq!(serde_json::to_value(removed.changes).unwrap(), json!([{"id":via_id,"kind":"via","change":"removed","before":properties}]));
}

/// Geometry reuse does not merge UUIDs. A small report retains the deterministic prefix and still
/// counts every omitted row. Check both sides of the report cap and both absent-board errors.
#[test]
fn replacement_and_report_bounds() {
    let mut session = fixture();
    let before = session.snapshot().unwrap();
    let board = before.board_target().unwrap();
    let via = &before.board_view(board).unwrap().vias()[0];
    edit(&mut session, track::DELETE_TRACKS, json!({"board":board.board,"vias":[via.id]}));
    edit(&mut session, track::ADD_VIA, json!({"board":board.board,"at":via.at,"via_diameter_nm":via.diameter_nm,"via_drill_nm":via.drill_nm}));
    let after = session.project().unwrap();
    let full = compare(&before, after, board, MAX_REPORTED_CHANGES).unwrap();
    let replacement = &after.board_view(board).unwrap().vias()[0];
    assert_ne!(replacement.id, via.id);
    assert_eq!(full.counts, ChangeCounts { added: 1, removed: 1, changed: 0 });
    assert!(full.changes.iter().any(|entry| entry.id == ObjectId::Uuid(replacement.id) && matches!(entry.change, Change::Added { .. })));
    assert!(full.changes.iter().any(|entry| entry.id == ObjectId::Uuid(via.id) && matches!(entry.change, Change::Removed { .. })));
    assert!(!full.truncated);
    for limit in [0, 1] {
        let partial = compare(&before, after, board, limit).unwrap();
        assert_eq!(partial.counts, full.counts);
        assert_eq!(partial.changes, full.changes[..limit]);
        assert!(partial.truncated);
    }
    assert_eq!(compare(&before, after, board, MAX_REPORTED_CHANGES + 1), Err(BoardDiffError::LimitExceeded));
    let mut other = Session::default();
    other.apply("project.new", &json!({"create_board":true})).unwrap();
    let other = other.project().unwrap();
    assert_eq!(compare(other, after, board, 1), Err(BoardDiffError::MissingBeforeBoard));
    assert_eq!(compare(&before, other, board, 1), Err(BoardDiffError::MissingAfterBoard));
}

/// Save the earlier native rectangle representation, which current drawing commands no longer create.
fn saved_legacy_rectangle() -> Arc<Project> {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let mut project = session.snapshot().unwrap();
    Arc::make_mut(&mut Arc::make_mut(&mut project).board).outline =
        Some(crate::board::outline::Outline::rectangle(Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 10_000_000, y_nm: 10_000_000 }).unwrap());
    decode_documents(&encode_documents(project).unwrap()).unwrap()
}

/// Editing the retained rectangle materializes it with the same drawing ID and reports only the changed points.
#[test]
fn legacy_rectangle_edit_is_one_changed_drawing_after_reopen() {
    let before = saved_legacy_rectangle();
    let board = before.board_target().unwrap();
    let outline = before.board_view(board).unwrap().drawings().remove(0);
    let mut points = outline.points.clone();
    points[1].x_nm += 1_000_000;
    let mut session = Session::default();
    session.open_snapshot(before.clone());
    edit(&mut session, drawing::SET_DRAWING, json!({"drawing":outline.id,"points":points,"closed":true}));
    let after = decode_documents(&encode_documents(session.snapshot().unwrap()).unwrap()).unwrap();
    let diff = compare(&before, &after, board, 2).unwrap();
    assert_eq!(diff.counts, ChangeCounts { added: 0, removed: 0, changed: 1 });
    assert_eq!(
        serde_json::to_value(diff.changes).unwrap(),
        json!([{
            "id":outline.id,"kind":"drawing","change":"changed","properties":{"points":{"before":outline.points,"after":points}}
        }])
    );
}

/// Adding another graphic materializes the legacy rectangle, but the unchanged rectangle is not a difference.
#[test]
fn legacy_rectangle_materialized_by_other_edit_is_unchanged_after_reopen() {
    let before = saved_legacy_rectangle();
    let board = before.board_target().unwrap();
    let outline = before.board_view(board).unwrap().drawings().remove(0);
    let points = [Point { x_nm: 20_000_000, y_nm: 0 }, Point { x_nm: 20_000_000, y_nm: 10_000_000 }];
    let mut session = Session::default();
    session.open_snapshot(before.clone());
    edit(&mut session, drawing::ADD_DRAWING, json!({"layer":outline.layer,"points":points,"closed":false}));
    let after = decode_documents(&encode_documents(session.snapshot().unwrap()).unwrap()).unwrap();
    let drawings = after.board_view(board).unwrap().drawings();
    assert!(drawings.contains(&outline));
    let added = drawings.iter().find(|drawing| drawing.id != outline.id).unwrap();
    let diff = compare(&before, &after, board, 2).unwrap();
    assert_eq!(diff.counts, ChangeCounts { added: 1, removed: 0, changed: 0 });
    assert_eq!(
        serde_json::to_value(diff.changes).unwrap(),
        json!([{
            "id":added.id,"kind":"drawing","change":"added","after":{"layer":outline.layer,"points":points,"closed":false}
        }])
    );
}

/// Authored drawings and zone outlines use their own UUIDs. Adding a previously absent stroke
/// must not report it as null; the outline is compared as an authored object, not filled copper.
#[test]
fn drawings_and_zone_outlines_report_authored_properties() {
    let mut session = fixture();
    let view = track::tests::view(&session);
    let board = view.target;
    let outline_layer = view.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let copper_layer = track::tests::copper_layers(&session)[0];
    let points = [Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 10_000_000, y_nm: 0 }, Point { x_nm: 0, y_nm: 10_000_000 }];
    let nets = session.project().unwrap().inspect_net_registry().unwrap();
    edit(&mut session, zones::ADD_ZONE, json!({"layer":copper_layer,"points":points,"target":{"kind":"derived","anchor":nets["nets"][0]["anchor"]}}));
    edit(&mut session, drawing::ADD_DRAWING, json!({"layer":outline_layer,"points":points,"closed":true}));
    let before = session.snapshot().unwrap();
    let view = before.board_view(board).unwrap();
    let drawing = view.drawings().into_iter().find(|drawing| drawing.points == points).unwrap().id;
    let zone = view.zones()[0].id;
    edit(&mut session, drawing::SET_DRAWING, json!({"drawing":drawing,"points":points,"closed":true,"stroke_nm":150_000}));
    edit(&mut session, zones::DELETE_ZONES, json!({"zones":[zone]}));
    let diff = compare(&before, session.project().unwrap(), board, 2).unwrap();
    let rows = serde_json::to_value(&diff.changes).unwrap();
    let rows = rows.as_array().unwrap();
    assert_eq!(diff.counts, ChangeCounts { added: 0, removed: 1, changed: 1 });
    assert!(rows.contains(&json!({"id":drawing,"kind":"drawing","change":"changed","properties":{"stroke_nm":{"after":150_000}}})));
    assert!(
        rows.iter()
            .any(|row| row["id"] == json!(zone) && row["kind"] == "zone" && row["change"] == "removed" && row["before"]["points"] == json!(points))
    );
}

/// An arc is added, changed and removed like any other copper, wherever its record is stored.
#[test]
fn arcs_are_compared_by_id_in_any_stored_order() {
    let mut session = fixture();
    let before = session.snapshot().unwrap();
    let board = before.board_target().unwrap();
    let layer = track::tests::copper_layers(&session)[0];
    let arc = |id, x_nm| arc::ArcTrack {
        id: Uuid::from_u128(id),
        layer,
        width_nm: 250_000,
        center: Point { x_nm, y_nm: 60_000_000 },
        start: Point { x_nm: x_nm + 5_000_000, y_nm: 60_000_000 },
        end: Point { x_nm, y_nm: 65_000_000 },
        direction: arc::Direction::Clockwise,
    };
    let (first, second) = (arc(0xa11c, 0), arc(0xa11d, 20_000_000));
    edit(&mut session, arc::SET_ARCS, json!({"board":board.board,"arcs":[first, second]}));
    let after = session.snapshot().unwrap();
    let added = compare(&before, &after, board, MAX_REPORTED_CHANGES).unwrap();
    assert_eq!(added.counts, ChangeCounts { added: 2, removed: 0, changed: 0 });
    assert!(added.changes.iter().all(|entry| entry.kind == ObjectKind::Arc));
    assert_eq!(compare(&after, &before, board, 0).unwrap().counts, ChangeCounts { added: 0, removed: 2, changed: 0 });

    let mut reordered = after.clone();
    let arcs = &mut Arc::make_mut(&mut Arc::make_mut(&mut reordered).board).arcs;
    arcs.reverse();
    assert!(compare(&after, &reordered, board, 2).unwrap().is_empty());
    let mut widened = after.clone();
    let arcs = &mut Arc::make_mut(&mut Arc::make_mut(&mut widened).board).arcs;
    arcs.iter_mut().find(|arc| arc.id == first.id).unwrap().width_nm = 300_000;
    let diff = compare(&after, &widened, board, 2).unwrap();
    assert_eq!(
        serde_json::to_value(&diff.changes).unwrap(),
        json!([{"id":first.id,"kind":"arc","change":"changed","properties":{"width_nm":{"before":250_000,"after":300_000}}}])
    );
}

/// A teardrop is compared by the intent that is stored, not by its generated copper.
#[test]
fn teardrops_report_their_stored_intent() {
    let session = fixture();
    let before = session.snapshot().unwrap();
    let board = before.board_target().unwrap();
    let view = before.board_view(board).unwrap();
    let record = teardrop::Record {
        id: Uuid::from_u128(0x7ea4),
        via: view.vias()[0].id,
        track: view.tracks()[0].id,
        parameters: teardrop::Parameters { length: teardrop::Length::Percent(50), max_length_nm: None, width_pct: 80, max_width_nm: None },
    };
    let mut after = before.clone();
    Arc::make_mut(&mut Arc::make_mut(&mut after).board).teardrops.push(record);
    let added = compare(&before, &after, board, 1).unwrap();
    assert_eq!(added.counts, ChangeCounts { added: 1, removed: 0, changed: 0 });
    let row = serde_json::to_value(&added.changes[0]).unwrap();
    assert_eq!((&row["id"], &row["kind"], &row["after"]["via"]), (&json!(record.id), &json!("teardrop"), &json!(record.via)));
    let mut wider = after.clone();
    Arc::make_mut(&mut Arc::make_mut(&mut wider).board).teardrops[0].parameters.width_pct = 90;
    let diff = compare(&after, &wider, board, 1).unwrap();
    assert_eq!(diff.counts, ChangeCounts { added: 0, removed: 0, changed: 1 });
    assert!(matches!(&diff.changes[0].change, Change::Changed { properties } if properties.keys().eq(["parameters"])));
}

/// Moving, turning and flipping a part is one change under its designator, with the old and new
/// values. Removing a part, and putting it back, reports the whole placement.
#[test]
fn placements_report_moves_turns_flips_and_removal() {
    let mut session = fixture();
    let before = session.snapshot().unwrap();
    let board = before.board_target().unwrap();
    let placed = &before.board.footprints()[0];
    let (id, reference) = (format!("footprint-{}", placed.id), placed.reference_on(&before).unwrap().to_owned());
    let (x, y) = (placed.x_nm, placed.y_nm);
    edit(&mut session, crate::SET_FOOTPRINT_TRANSFORM, json!({"footprint":id,"x_nm":x,"y_nm":y - 20_000_000,"rotation":90,"side":"back"}));
    let moved = session.snapshot().unwrap();
    let diff = compare(&before, &moved, board, MAX_REPORTED_CHANGES).unwrap();
    assert_eq!(diff.counts, ChangeCounts { added: 0, removed: 0, changed: 1 });
    assert_eq!(diff.also_changed, []);
    assert_eq!(
        serde_json::to_value(&diff.changes).unwrap(),
        json!([{"id":id,"kind":"placement","reference":reference,"change":"changed","properties":{
            "y_nm":{"before":y,"after":y - 20_000_000},"rotation":{"after":90},"bottom":{"after":true}
        }}])
    );
    let reopened = decode_documents(&encode_documents(moved.clone()).unwrap()).unwrap();
    assert!(compare(&moved, &reopened, board, 1).unwrap().is_empty());

    edit(&mut session, crate::DELETE_FOOTPRINTS, json!({"footprints":[id]}));
    let deleted = session.snapshot().unwrap();
    let removed = compare(&moved, &deleted, board, MAX_REPORTED_CHANGES).unwrap();
    let row = removed.changes.iter().find(|entry| entry.kind == ObjectKind::Placement).unwrap();
    assert_eq!((row.id.to_string(), row.reference.as_deref()), (id, Some(reference.as_str())));
    let Change::Removed { before } = &row.change else { panic!("{row:?}") };
    assert_eq!(before["component"], json!(format!("component-{}", placed.component)));
    assert_eq!(before["reference"], json!(reference));
}

/// Data without rows is named, so a changed rule is not passed over on an otherwise equal board.
#[test]
fn other_board_data_is_named_when_it_differs() {
    let mut session = fixture();
    let before = session.snapshot().unwrap();
    let board = before.board_target().unwrap();
    let rules = crate::board::rules::Values { clearance_nm: 123_000, ..Default::default() };
    edit(&mut session, crate::SET_RULES, json!({"board":board.board,"rules":rules}));
    let diff = compare(&before, session.project().unwrap(), board, 1).unwrap();
    assert_eq!((diff.counts.clone(), diff.also_changed.clone()), (ChangeCounts::default(), vec![BoardData::Rules]));
    assert!(!diff.is_empty());
    assert_eq!(serde_json::to_value(&diff).unwrap()["also_changed"], json!(["rules"]));
}

/// A package chosen for a part that is not placed yet is a difference. Once the part is placed on
/// one side only, its row accounts for the choice.
#[test]
fn a_package_choice_without_a_placement_is_named() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    edit(&mut session, crate::PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    let bare = session.snapshot().unwrap();
    let board = bare.board_target().unwrap();
    let component = bare.components().next().unwrap().id();
    let definition = crate::board::definition::basic_components("resistor-0402").unwrap();
    let choice = json!({"component":component,"library":definition.library,"definition":definition.id,
        "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"}});
    edit(&mut session, crate::ASSIGN_FOOTPRINT, choice);
    let chosen = session.snapshot().unwrap();
    for (before, after) in [(&bare, &chosen), (&chosen, &bare)] {
        let diff = compare(before, after, board, 1).unwrap();
        assert_eq!((diff.counts.clone(), diff.also_changed.clone()), (ChangeCounts::default(), vec![BoardData::PackageChoices]));
        assert!(!diff.is_empty());
    }
    edit(&mut session, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":0,"y_nm":0}));
    let placed = compare(&bare, session.project().unwrap(), board, 1).unwrap();
    assert_eq!(placed.counts, ChangeCounts { added: 1, removed: 0, changed: 0 });
    assert!(!placed.also_changed.contains(&BoardData::PackageChoices), "{:?}", placed.also_changed);
}
