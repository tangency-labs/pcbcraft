use super::*;
use crate::{
    Session,
    board::{
        arc,
        track::{
            self,
            tests::{copper_layers, route, routed_fixture, view},
        },
        update,
    },
    persistence::{decode_documents, encode_documents},
    schematic::Point,
};
use serde_json::{Value, json};
use std::sync::Arc;

/// Apply the same revision-checked commands that author the native fixtures in real clients.
fn edit(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

/// Cut the middle leg of a routed connection. Both remaining legs still touch a land, so the
/// loss is exactly the removed length; reversing the comparison reports a join and a gain.
#[test]
fn cut_reports_copper_split_and_routed_mm_after_reopen() {
    let mut session = routed_fixture();
    let layer = copper_layers(&session)[0];
    let line = view(&session).ratsnest().unwrap().lines.remove(0);
    let (a, b) = (line.from.position, line.to.position);
    assert_eq!(a.y_nm, b.y_nm);
    let y = a.y_nm + 2_000_000;
    let (start, end) = (Point { x_nm: a.x_nm, y_nm: y }, Point { x_nm: b.x_nm, y_nm: y });
    route(&mut session, layer, &[a, start, end, b]).unwrap();
    let bridge = view(&session).tracks().iter().find(|track| track.start == start && track.end == end).unwrap().id;
    let before = session.snapshot().unwrap();
    let board = before.board_target().unwrap();
    let terminal = before.component_terminal(line.from.terminal.component, &line.from.terminal.terminal).unwrap();
    let row = before.electrical_connectivity().net_index_for(terminal).unwrap();
    let address = NetAddress { project: board.project, scope: before.net_scope(), net: before.persistent_net_ids().unwrap()[row].unwrap() };
    edit(&mut session, track::DELETE_TRACKS, json!({"tracks":[bridge]}));
    let after = session.snapshot().unwrap();
    let revision = session.revision();
    let old_docs = encode_documents(before.clone()).unwrap();
    let new_docs = encode_documents(after.clone()).unwrap();
    let before_reopened = decode_documents(&old_docs).unwrap();
    let after_reopened = decode_documents(&new_docs).unwrap();

    let bridge_nm = (b.x_nm - a.x_nm).abs();
    assert!(bridge_nm > 0);
    let lost = bridge_nm as f64 / 1_000_000.;
    let routed = (bridge_nm + 4_000_000) as f64 / 1_000_000.;
    let cut = compare(&before, &after, board).unwrap();
    assert_eq!(cut, compare(&before_reopened, &after_reopened, board).unwrap());
    assert_eq!(
        cut.changes,
        [NetChange { net: address, before_length_mm: routed, after_length_mm: 4., length_delta_mm: -lost, split_islands: 1, joined_islands: 0 }]
    );
    assert!(cut.unmatched.is_empty() && cut.physical_only.is_empty());
    let join = compare(&after, &before, board).unwrap();
    assert_eq!(
        join.changes,
        [NetChange { net: address, before_length_mm: 4., after_length_mm: routed, length_delta_mm: lost, split_islands: 0, joined_islands: 1 }]
    );
    assert!(compare(&before, &before_reopened, board).unwrap().changes.is_empty());
    assert_eq!(super::super::compare(&before, &after, board, 1).unwrap().counts.removed, 1);
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&after, &session.snapshot().unwrap()));
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), old_docs);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), new_docs);
}

/// An unaccepted schematic disconnection cannot supply the retained physical net's identity.
#[test]
fn pending_schematic_cut_leaves_accepted_intent_unmatched_with_reason() {
    let mut session = routed_fixture();
    let before = session.snapshot().unwrap();
    let board = before.board_target().unwrap();
    let wire = before.wires()[0].id();
    edit(&mut session, crate::DELETE_WIRE, json!({"wire":wire}));
    let after = session.snapshot().unwrap();
    assert_eq!(before.board.baseline, after.board.baseline);
    let report = compare(&before, &after, board).unwrap();
    assert!(report.changes.is_empty());
    assert!(report.unmatched.iter().any(|row| row.side == RevisionSide::After
        && row.net.is_none()
        && row.terminals.len() == 3
        && row.reason == UnmatchedReason::AcceptedTopologyDiffers));
}

/// Return exact circuit terminal tokens rather than depending on display labels or coordinates.
fn circuit(count: i64) -> (Session, Vec<Value>) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let mut terminals = Vec::new();
    for index in 0..count {
        edit(&mut session, crate::PLACE_RESISTOR, json!({"x_nm":index * 25_400_000,"y_nm":0}));
        let project = session.project().unwrap();
        let symbol = project.symbols().last().unwrap().id();
        terminals.push(json!({"symbol":symbol,"terminal":"1"}));
    }
    (session, terminals)
}

/// Return the new wire's command address on the synthetic circuit.
fn connect(session: &mut Session, from: &Value, to: &Value) -> String {
    edit(session, crate::CONNECT_PINS, json!({"from":from,"to":to}));
    let project = session.project().unwrap();
    project.wires().last().unwrap().id()
}

/// The anchored branch can retain the old net UUID, but it is not the sole correspondence
/// when another meaningful branch shares stable terminal evidence. Reverse also fails closed.
#[test]
fn logical_split_and_merge_are_ambiguous_even_for_surviving_id() {
    let (mut session, pins) = circuit(4);
    connect(&mut session, &pins[0], &pins[1]);
    let middle = connect(&mut session, &pins[1], &pins[2]);
    connect(&mut session, &pins[2], &pins[3]);
    let before = session.snapshot().unwrap();
    let board = before.board_target().unwrap();
    edit(&mut session, crate::DELETE_WIRE, json!({"wire":middle}));
    let after = session.snapshot().unwrap();
    for (left, right) in [(&before, &after), (&after, &before)] {
        let report = compare(left, right, board).unwrap();
        assert!(report.changes.is_empty());
        assert_eq!(report.unmatched.len(), 3);
        assert!(report.unmatched.iter().all(|row| row.net.is_some() && row.reason == UnmatchedReason::AmbiguousTopology));
        assert!(report.unmatched.iter().any(|a| report.unmatched.iter().any(|b| a.side != b.side && a.net == b.net)));
    }
}

/// A saved branch still vetoes matching after all its old terminals leave, both while it
/// survives directly and after a later merge retires its intermediate identity.
#[test]
fn split_lineage_remains_evidence_after_branch_rewiring_and_merge() {
    let (mut session, pins) = circuit(8);
    connect(&mut session, &pins[0], &pins[1]);
    let middle = connect(&mut session, &pins[1], &pins[2]);
    let branch = connect(&mut session, &pins[2], &pins[3]);
    connect(&mut session, &pins[6], &pins[7]);
    let before = session.snapshot().unwrap();
    let board = before.board_target().unwrap();
    edit(&mut session, crate::DELETE_WIRE, json!({"wire":middle}));
    let extension = connect(&mut session, &pins[3], &pins[4]);
    connect(&mut session, &pins[4], &pins[5]);
    edit(&mut session, crate::DELETE_WIRE, json!({"wire":branch}));
    edit(&mut session, crate::DELETE_WIRE, json!({"wire":extension}));
    let rewired = session.snapshot().unwrap();
    connect(&mut session, &pins[5], &pins[6]);
    let merged = session.snapshot().unwrap();
    for (later, expected_unmatched) in [(&rewired, 3), (&merged, 4)] {
        for (left, right) in [(&before, later), (later, &before)] {
            let report = compare(left, right, board).unwrap();
            assert!(report.changes.is_empty());
            assert_eq!(report.unmatched.len(), expected_unmatched);
            assert!(report.unmatched.iter().all(|row| row.reason == UnmatchedReason::AmbiguousTopology));
        }
    }
}

/// Independent additions can have identical terminal sets, names and row order. Neither a
/// matching display string nor a matching terminal set is a substitute for the saved net UUID.
#[test]
fn independently_created_nets_do_not_match_by_name_or_membership() {
    let (mut session, pins) = circuit(2);
    let base = session.snapshot().unwrap();
    connect(&mut session, &pins[0], &pins[1]);
    let before = session.snapshot().unwrap();
    session.open_snapshot(base);
    connect(&mut session, &pins[0], &pins[1]);
    let after = session.snapshot().unwrap();
    assert_eq!(before.electrical_connectivity().net_name(0), after.electrical_connectivity().net_name(0));
    let report = compare(&before, &after, before.board_target().unwrap()).unwrap();
    assert_eq!(report.unmatched.len(), 2);
    let a = &report.unmatched[0];
    let b = &report.unmatched[1];
    assert_eq!(a.terminals, b.terminals);
    assert_ne!(a.net.unwrap(), b.net.unwrap());
    assert!(report.changes.is_empty());
    assert!(report.unmatched.iter().all(|row| row.reason == UnmatchedReason::NoCounterpart));
}

/// An accepted display rename updates the retained names but does not change the identity
/// association. Proposed names and accepted names cannot be used to pair net rows.
#[test]
fn rename_preserves_identity_without_matching_display_text() {
    let mut session = routed_fixture();
    let before = session.snapshot().unwrap();
    let label = &before.net_labels()[0];
    let id = format!("net-label-{}", label.id);
    edit(&mut session, crate::net_labels::SET, json!({"id":id,"name":"RENAMED","style":"global","x_nm":label.at.x_nm,"y_nm":label.at.y_nm}));
    edit(&mut session, update::PREVIEW_UPDATE, json!({}));
    let plan_token = session.board_update_report().unwrap()["plan_token"].clone();
    edit(&mut session, update::APPLY_UPDATE, json!({"plan_token":plan_token}));
    let after = session.snapshot().unwrap();
    assert_ne!(before.board.baseline.as_ref().unwrap().nets, after.board.baseline.as_ref().unwrap().nets);
    let board = before.board_target().unwrap();
    let report = compare(&before, &after, board).unwrap();
    assert!(report.changes.is_empty() && report.unmatched.is_empty());
}

/// A free track reports physical length without a net. An authored persistent via contacting
/// it can supply ordinary local intent, without assigning intent to the track record.
#[test]
fn detached_route_stays_physical_until_it_contacts_explicit_intent() {
    let mut session = routed_fixture();
    let layer = copper_layers(&session)[0];
    let a = Point { x_nm: 0, y_nm: -30_000_000 };
    let b = Point { x_nm: 5_000_000, ..a };
    route(&mut session, layer, &[a, b]).unwrap();
    let id = view(&session).tracks()[0].id;
    let board = view(&session).target;
    let net = intent::project_intent(view(&session))[0].address.unwrap();
    let before = session.snapshot().unwrap();
    edit(&mut session, track::ADD_VIA, json!({"at":a,"target":{"kind":"persistent","project":net.project,"scope":net.scope,"net":net.net}}));
    let after = session.snapshot().unwrap();
    let report = compare(&before, &after, board).unwrap();
    assert_eq!(
        report.physical_only,
        [PhysicalOnlyCopper { side: RevisionSide::Before, id, reason: PhysicalOnlyReason::NoNetIntent, length_mm: Some(5.) }]
    );
    assert_eq!(
        report.changes,
        [NetChange { net, before_length_mm: 0., after_length_mm: 5., length_delta_mm: 5., split_islands: 0, joined_islands: 0 }]
    );
}

/// Length follows the stored segments: splitting one segment into collinear pieces is no
/// change, while a stacked duplicate of the same centreline adds its full length again.
#[test]
fn collinear_split_is_unchanged_and_a_stacked_duplicate_counts_in_full() {
    let mut session = routed_fixture();
    let layer = copper_layers(&session)[0];
    let a = Point { x_nm: 0, y_nm: -30_000_000 };
    let m = Point { x_nm: 2_500_000, ..a };
    let b = Point { x_nm: 5_000_000, ..a };
    route(&mut session, layer, &[a, b]).unwrap();
    let whole = view(&session).tracks()[0].id;
    let board = view(&session).target;
    let net = intent::project_intent(view(&session))[0].address.unwrap();
    edit(&mut session, track::ADD_VIA, json!({"at":a,"target":{"kind":"persistent","project":net.project,"scope":net.scope,"net":net.net}}));
    let one = session.snapshot().unwrap();
    edit(&mut session, track::DELETE_TRACKS, json!({"tracks":[whole]}));
    route(&mut session, layer, &[a, m, b]).unwrap();
    assert_eq!(view(&session).tracks().len(), 2);
    let split = session.snapshot().unwrap();
    let report = compare(&one, &split, board).unwrap();
    assert!(report.changes.is_empty() && report.physical_only.is_empty(), "{report:?}");
    route(&mut session, layer, &[a, b]).unwrap();
    let stacked = session.snapshot().unwrap();
    let report = compare(&split, &stacked, board).unwrap();
    assert_eq!(
        report.changes,
        [NetChange { net, before_length_mm: 5., after_length_mm: 10., length_delta_mm: 5., split_islands: 0, joined_islands: 0 }]
    );
    assert!(report.physical_only.is_empty());
}

/// A standalone label has no accepted terminal row, but its promoted UUID can own routed
/// copper through a native explicit via.
#[test]
fn active_standalone_label_via_contributes_routed_mm() {
    let mut session = routed_fixture();
    edit(&mut session, crate::net_labels::ADD, json!({"name":"GND","style":"global","x_nm":-50_000_000,"y_nm":0}));
    let registry = session.project().unwrap().inspect_net_registry().unwrap();
    let row = registry["nets"].as_array().unwrap().iter().find(|r| r["name"] == "GND").unwrap();
    let layer = copper_layers(&session)[0];
    let a = Point { x_nm: 0, y_nm: -30_000_000 };
    edit(&mut session, track::ADD_VIA, json!({"at":a,"target":{"kind":"derived","anchor":row["anchor"]}}));
    let before = session.snapshot().unwrap();
    let board = before.board_target().unwrap();
    let address = view(&session).vias()[0].net_assignment.unwrap();
    route(&mut session, layer, &[a, Point { x_nm: 5_000_000, ..a }]).unwrap();
    let after = session.snapshot().unwrap();
    let report = compare(&before, &after, board).unwrap();
    assert_eq!(
        report.changes,
        [NetChange { net: address, before_length_mm: 0., after_length_mm: 5., length_delta_mm: 5., split_islands: 0, joined_islands: 0 }]
    );
    assert!(report.unmatched.is_empty() && report.physical_only.is_empty());
}

/// One explicit net owns the track; a reopened short between two valid targets owns nothing.
#[test]
fn competing_via_intents_never_claim_routed_length() {
    let mut session = routed_fixture();
    let ids: Vec<_> = view(&session).project().persistent_net_ids().unwrap().into_iter().flatten().collect();
    let board = view(&session).target;
    let scope = view(&session).project().net_scope();
    let a = Point { x_nm: -30_000_000, y_nm: -30_000_000 };
    let end = Point { x_nm: -25_000_000, ..a };
    let before = session.snapshot().unwrap();
    let far = Point { x_nm: -20_000_000, ..a };
    for (net, at) in [(ids[0], a), (ids[1], far)] {
        edit(&mut session, track::ADD_VIA, json!({"at":at,"target":{"kind":"persistent","project":board.project,"scope":scope,"net":net}}));
    }
    let second = view(&session).vias().iter().find(|via| via.at == far).unwrap().id;
    let layer = copper_layers(&session)[0];
    route(&mut session, layer, &[a, end]).unwrap();
    let track_id = view(&session).tracks()[0].id;
    let single = session.snapshot().unwrap();
    // Authored edits refuse the short. Exercise conflict diagnostics on reopened geometry.
    let mut competing = single.as_ref().clone();
    Arc::make_mut(&mut competing.board).vias.iter_mut().find(|via| via.id == second).unwrap().at = end;
    let competing = decode_documents(&encode_documents(Arc::new(competing)).unwrap()).unwrap();
    for (after, expected_length) in [(single.as_ref(), Some(5.)), (competing.as_ref(), None)] {
        let report = compare(&before, after, board).unwrap();
        assert_eq!(
            report.changes.iter().map(|change| (change.net.net, change.length_delta_mm)).collect::<Vec<_>>(),
            expected_length.map(|mm| (ids[0], mm)).into_iter().collect::<Vec<_>>()
        );
        assert_eq!(
            report.physical_only.iter().map(|item| item.reason).collect::<Vec<_>>(),
            if expected_length.is_some() { vec![] } else { vec![PhysicalOnlyReason::ConflictingNetIntent; 3] }
        );
        if expected_length.is_none() {
            assert!(report.physical_only.iter().any(|item| item.id == track_id && item.length_mm == Some(5.)));
        }
    }
}

/// A raw document without schematic component UUIDs keeps its net UUIDs, but its terminals
/// cannot be followed across revisions, so its nets are reported instead of matched.
#[test]
fn terminals_without_persistent_component_ids_are_unmatched_with_reason() {
    let session = routed_fixture();
    let before = session.snapshot().unwrap();
    let board = before.board_target().unwrap();
    let mut raw = before.as_ref().clone();
    raw.object_ids = Arc::default();
    let report = compare(&raw, &raw, board).unwrap();
    assert!(report.changes.is_empty());
    assert!(report.unmatched.iter().any(|row| row.net.is_some() && row.reason == UnmatchedReason::MissingPersistentTerminalId), "{report:?}");
    let held = compare(&before, &before, board).unwrap();
    assert!(held.unmatched.iter().all(|row| row.reason != UnmatchedReason::MissingPersistentTerminalId), "{held:?}");
}

/// If the authored via's net retires, no track on that island should inherit its old net,
/// even though the same copper UUIDs are still physically present.
#[test]
fn historical_via_intent_cannot_own_a_detached_track() {
    let (mut session, pins) = circuit(2);
    let wire = connect(&mut session, &pins[0], &pins[1]);
    edit(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    let layer = copper_layers(&session)[0];
    let point = Point { x_nm: 0, y_nm: -30_000_000 };
    route(&mut session, layer, &[point, Point { x_nm: 3_000_000, ..point }]).unwrap();
    let net = view(&session).project().persistent_net_ids().unwrap().into_iter().flatten().next().unwrap();
    let board = view(&session).target;
    let scope = view(&session).project().net_scope();
    edit(&mut session, track::ADD_VIA, json!({"at":point,"target":{"kind":"persistent","project":board.project,"scope":scope,"net":net}}));
    let before = session.snapshot().unwrap();
    edit(&mut session, crate::DELETE_WIRE, json!({"wire":wire}));
    let after = session.snapshot().unwrap();
    let report = compare(&before, &after, board).unwrap();
    assert!(report.changes.is_empty());
    assert_eq!(report.physical_only.len(), 4);
    assert!(report.physical_only[..2].iter().all(|item| item.side == RevisionSide::Before && item.reason == PhysicalOnlyReason::UnmatchedNet));
    assert!(report.physical_only[2..].iter().all(|item| item.side == RevisionSide::After && item.reason == PhysicalOnlyReason::UnresolvedViaIntent));
}

/// The requested board must resolve in both revisions; an unrelated project is not a fallback.
#[test]
fn foreign_board_targets_are_refused_on_both_sides() {
    let (session, _) = circuit(0);
    let (other, _) = circuit(0);
    let own = session.project().unwrap();
    let foreign = other.project().unwrap();
    let board = own.board_target().unwrap();
    assert_eq!(compare(foreign, own, board), Err(BoardDiffError::MissingBeforeBoard));
    assert_eq!(compare(own, foreign, board), Err(BoardDiffError::MissingAfterBoard));
}

/// An arc joining two straight tracks would change their islands, so a board that stores one
/// is refused in either order rather than measured without it.
#[test]
fn boards_with_arc_tracks_are_refused_before_measuring_copper() {
    let mut session = routed_fixture();
    let before = session.snapshot().unwrap();
    let board = before.board_target().unwrap();
    let arc = arc::ArcTrack {
        id: Uuid::from_u128(0xa11c),
        layer: copper_layers(&session)[0],
        width_nm: 250_000,
        center: Point { x_nm: 0, y_nm: 0 },
        start: Point { x_nm: 5_000_000, y_nm: 0 },
        end: Point { x_nm: 0, y_nm: 5_000_000 },
        direction: arc::Direction::Clockwise,
    };
    edit(&mut session, arc::SET_ARCS, json!({"board":board.board,"arcs":[arc]}));
    let after = session.snapshot().unwrap();
    for (old, new) in [(&before, &after), (&after, &before), (&after, &after)] {
        assert_eq!(compare(old, new, board), Err(BoardDiffError::UnsupportedArcs));
    }
    assert!(compare(&before, &before, board).is_ok());
}
