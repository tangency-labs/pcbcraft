use super::*;
use crate::{
    Session,
    board::{
        arc, teardrop,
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

#[test]
fn failed_pad_artwork_refuses_either_revision() {
    use crate::{
        board::{
            definition::USER_ARTWORK_FORMAT,
            user_artwork::{Artwork, CopperOwner, LayerRef, LocalSide},
        },
        library_graphics::{Fill, Geometry, Graphic},
    };
    let session = routed_fixture();
    let original = session.snapshot().unwrap();
    let target = original.board_target().unwrap();
    let mut changed = original.clone();
    let board = Arc::make_mut(&mut Arc::make_mut(&mut changed).board);
    let key = board.footprints()[0].key().unwrap();
    let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    definition.format = USER_ARTWORK_FORMAT.into();
    definition.layer_artwork.push(Artwork::Shape {
        layer: LayerRef::Copper { side: LocalSide::Mounting, owner: CopperOwner::Pad { number: "1".into() } },
        shape: Graphic {
            geometry: Geometry::Rectangle { min: Point { x_nm: 0, y_nm: 5_000_000 }, max: Point { x_nm: 500_000, y_nm: 5_500_000 } },
            stroke_nm: 0,
            fill: Fill::Solid,
        },
    });
    for (a, b) in [(&original, &changed), (&changed, &original)] {
        assert_eq!(compare(a, b, target), Err(ElectricalDiffError::UnresolvedPadGeometry));
    }
}

#[test]
fn counterbore_cutting_plating_refuses_either_revision() {
    use crate::board::{
        definition::{CopperBinding, USER_ARTWORK_FORMAT},
        post_machining::Operation,
        setup::{Stratum, ThicknessBasis},
        user_artwork::LocalSide,
    };
    let session = routed_fixture();
    let original = session.snapshot().unwrap();
    let target = original.board_target().unwrap();
    for depth_nm in [20_000, 40_000] {
        let mut changed = original.clone();
        let board = Arc::make_mut(&mut Arc::make_mut(&mut changed).board);
        let setup = board.setup.as_ref().unwrap();
        let mut stack = setup.stackup().clone();
        for stratum in &mut stack.strata {
            if let Stratum::Copper { thickness_nm, thickness_basis, .. } = stratum {
                *thickness_nm = Some(35_000);
                *thickness_basis = Some(ThicknessBasis::Minimum);
            }
        }
        board.setup = Some(setup.with_physical_stackup(stack, setup.materials().to_vec()).unwrap());
        let key = board.footprints()[0].key().unwrap();
        let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
        definition.format = USER_ARTWORK_FORMAT.into();
        let pad = &mut definition.pads[0];
        pad.copper = CopperBinding::AllCopper;
        pad.drill_nm = Some(200_000);
        pad.machining = vec![Operation::Counterbore { side: LocalSide::Mounting, diameter_nm: 300_000, depth_nm }];
        for (a, b) in [(&original, &changed), (&changed, &original)] {
            let result = compare(a, b, target);
            if depth_nm == 20_000 {
                result.unwrap();
            } else {
                assert_eq!(result, Err(ElectricalDiffError::UnsupportedPostMachining));
            }
        }
    }
}

#[test]
fn unmapped_jumper_member_inherits_the_accepted_net() {
    use crate::board::pad_groups::Group;
    let mut session = routed_fixture();
    let mut before = session.snapshot().unwrap();
    let board = Arc::make_mut(&mut Arc::make_mut(&mut before).board);
    let key = board.footprints()[0].key().unwrap();
    let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    let mut auxiliary = definition.pads[0].clone();
    auxiliary.number = "9".into();
    auxiliary.center.y_nm += 3_000_000;
    let start = board.footprints[0].point(auxiliary.center);
    definition.pads.push(auxiliary);
    definition.jumper_groups = vec![Group { id: "bridge".into(), pads: vec!["2".into(), "9".into()] }];
    let component = board.footprints[0].component;
    session.open_snapshot(before.clone());
    let net =
        intent::project_intent(view(&session)).into_iter().find(|row| row.tokens().any(|key| key == (component, "1"))).unwrap().address.unwrap();
    let layer = copper_layers(&session)[0];
    route(&mut session, layer, &[start, Point { y_nm: start.y_nm + 2_000_000, ..start }]).unwrap();
    let report = compare(&before, session.project().unwrap(), view(&session).target).unwrap();
    assert!(report.physical_only.is_empty(), "{report:?}");
    assert_eq!(
        report.changes,
        [NetChange { net, before_length_mm: 0., after_length_mm: 2., length_delta_mm: 2., split_islands: 0, joined_islands: 0 }]
    );
}

/// A verified set lends a net to its unmapped pad only when every mapped member agrees on it.
#[test]
fn jumper_members_on_different_nets_lend_no_intent() {
    use crate::board::pad_groups::Group;
    let session = routed_fixture();
    let mut project = session.snapshot().unwrap();
    let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
    let key = board.footprints()[0].key().unwrap();
    let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    let mut auxiliary = definition.pads[0].clone();
    auxiliary.number = "9".into();
    auxiliary.center.y_nm += 3_000_000;
    definition.pads.push(auxiliary);
    definition.jumper_groups = vec![Group { id: "bridge".into(), pads: vec!["1".into(), "2".into(), "9".into()] }];
    let (id, component) = (board.footprints[0].id, board.footprints[0].component);
    // Pads 1 and 2 map to terminals 2 and 1. Leaving terminal 2 out of the accepted rows
    // verifies the set through pad 2 alone, so the intent map decides what pad 9 inherits.
    let baseline = Arc::make_mut(board.baseline.as_mut().unwrap());
    for row in &mut baseline.nets {
        row.terminals.retain(|key| key.component != component || key.terminal != "2");
    }
    let view = project.board_view(project.board_target().unwrap()).unwrap();
    let inherited = |pads: &[(&'static str, usize)]| {
        let by_terminal: std::collections::BTreeMap<_, _> = pads.iter().map(|&(terminal, net)| ((component, terminal), net)).collect();
        super::copper::jumper_intent(view, &by_terminal).get(&(id, "9")).copied()
    };
    assert_eq!(inherited(&[("1", 4), ("2", 7)]), None);
    assert_eq!(inherited(&[("1", 4), ("2", 4)]), Some(4));
    assert_eq!(inherited(&[("1", 4)]), Some(4));
    assert_eq!(inherited(&[]), None);
}

#[test]
fn local_track_assignment_conflicts_with_a_contacted_schematic_pad() {
    use crate::board::local_nets::{LocalNets, Row};
    let mut session = routed_fixture();
    let layer = copper_layers(&session)[0];
    let start = view(&session).ratsnest().unwrap().lines[0].from.position;
    route(&mut session, layer, &[start, Point { y_nm: start.y_nm + 2_000_000, ..start }]).unwrap();
    let id = view(&session).tracks()[0].id;
    let before = session.snapshot().unwrap();
    let mut after = before.clone();
    let board = Arc::make_mut(&mut Arc::make_mut(&mut after).board);
    let rows = vec![Row::Net { id: 1, name: "ACCEPTED".into() }, Row::Copper { object: id, net: 1 }];
    board.local_nets = Arc::new(LocalNets::from_rows(rows, board).unwrap());
    let report = compare(&before, &after, view(&session).target).unwrap();
    assert_eq!(report.changes.len(), 1);
    assert_eq!(report.changes[0].length_delta_mm, -2.);
    assert_eq!(
        report.physical_only,
        [PhysicalOnlyCopper { side: RevisionSide::After, id, reason: PhysicalOnlyReason::ConflictingNetIntent, length_mm: Some(2.) }]
    );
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

/// Rounding the two halves separately would add a nanometre to this diagonal.
#[test]
fn diagonal_split_rounds_only_the_net_total() {
    let session = routed_fixture();
    let layer = copper_layers(&session)[0];
    let a = Point { x_nm: 0, y_nm: -30_000_000 };
    let m = Point { x_nm: 1_000_000, y_nm: -29_000_000 };
    let b = Point { x_nm: 2_000_000, y_nm: -28_000_000 };
    assert_split_unchanged(session, layer, a, m, b);
}

/// Summing two separately measured lengths can move the total just below a half-nm boundary.
#[test]
fn unequal_collinear_split_preserves_length_at_rounding_boundary() {
    let session = routed_fixture();
    let layer = copper_layers(&session)[0];
    let a = Point { x_nm: 0, y_nm: -30_000_000 };
    let m = Point { x_nm: 3_600_000, y_nm: -29_999_400 };
    let b = Point { x_nm: 36_000_000, y_nm: -29_994_000 };
    assert_split_unchanged(session, layer, a, m, b);
}

/// Anchor the route to a persistent net with a via and compare both revision orders.
fn assert_split_unchanged(mut session: Session, layer: Uuid, a: Point, m: Point, b: Point) {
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
    for (before, after) in [(&one, &split), (&split, &one)] {
        let report = compare(before, after, board).unwrap();
        assert!(report.changes.is_empty() && report.physical_only.is_empty(), "{report:?}");
    }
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
    assert_eq!(compare(foreign, own, board), Err(ElectricalDiffError::MissingBeforeBoard));
    assert_eq!(compare(own, foreign, board), Err(ElectricalDiffError::MissingAfterBoard));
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
        assert_eq!(compare(old, new, board), Err(ElectricalDiffError::UnsupportedArcs));
    }
    assert!(compare(&before, &before, board).is_ok());
}

/// Via teardrops are not covered by copper island or length measurement, so a revision storing
/// one is refused in either order rather than silently measured without the teardrop.
#[test]
fn boards_with_via_teardrops_are_refused_before_measuring_copper() {
    let mut session = routed_fixture();
    let layer = copper_layers(&session)[0];
    let a = Point { x_nm: 0, y_nm: -30_000_000 };
    route(&mut session, layer, &[a, Point { x_nm: 5_000_000, ..a }]).unwrap();
    let net = intent::project_intent(view(&session))[0].address.unwrap();
    edit(&mut session, track::ADD_VIA, json!({"at":a,"target":{"kind":"persistent","project":net.project,"scope":net.scope,"net":net.net}}));
    let before = session.snapshot().unwrap();
    let board = before.board_target().unwrap();
    let before_view = before.board_view(board).unwrap();
    let record = teardrop::Record {
        id: Uuid::from_u128(0x7ea4),
        via: before_view.vias()[0].id,
        track: before_view.tracks()[0].id,
        parameters: teardrop::Parameters { length: teardrop::Length::Percent(50), max_length_nm: None, width_pct: 80, max_width_nm: None },
    };
    let mut after = before.clone();
    Arc::make_mut(&mut Arc::make_mut(&mut after).board).teardrops.push(record);
    assert_eq!(after.board_view(board).unwrap().teardrops().len(), 1);
    for (old, new) in [(&before, &after), (&after, &before), (&after, &after)] {
        assert_eq!(compare(old, new, board), Err(ElectricalDiffError::UnsupportedTeardrops));
    }
    assert!(compare(&before, &before, board).is_ok());
}

/// Change one manufacturing attribute on a component through the shared symbol-fields command.
fn set_board_excluded(session: &mut Session, component: u64, excluded: bool) {
    let project = session.project().unwrap();
    let part = &project.components[&component];
    let symbol = project.all_symbols().find(|symbol| symbol.component == component).unwrap().id();
    let mut metadata = serde_json::to_value(&part.metadata).unwrap();
    metadata["attributes"]["exclude_from_board"] = json!(excluded);
    let params = json!({"symbol":symbol,"reference":part.reference,"value":part.value,"metadata":metadata});
    edit(session, crate::SET_SYMBOL_FIELDS, params);
}

/// Pad-only and legacy unknown-origin singleton baseline rows must fail closed instead of
/// adopting an unaccepted schematic net UUID that later appears on the same terminal.
#[test]
fn pad_only_and_unknown_origin_baseline_rows_never_adopt_unaccepted_schematic_nets() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    edit(&mut session, crate::PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    let mut footprint: Value = serde_json::from_str(include_str!("../../../../../../examples/native-parts/footprints/resistor-0603.json")).unwrap();
    let mut extra = footprint["pads"][0].clone();
    extra["number"] = json!("3");
    extra["center"] = json!({"x_nm":0,"y_nm":3_000_000});
    footprint["pads"].as_array_mut().unwrap().push(extra);
    session
        .execute(
            "library.load_source",
            &json!({"source":"three-pad","documents":{
                "library.json":include_str!("../../../../../../examples/native-parts/library.json"),
                "footprints/three.json":footprint.to_string()
            }}),
        )
        .unwrap();
    let symbol = session.project().unwrap().symbols()[0].clone();
    edit(
        &mut session,
        crate::ASSIGN_FOOTPRINT,
        json!({"component":symbol.component_id(),"library":"parts-demo","definition":"resistor-0603","definition_revision":1,
            "mapping":{"1":["1","3"],"2":"2"}}),
    );
    edit(&mut session, crate::board::assignment::PLACE_ASSIGNED_FOOTPRINT, json!({"component":symbol.component_id(),"x_nm":0,"y_nm":0}));
    edit(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    edit(&mut session, update::INITIALIZE_BASELINE, json!({}));

    let board = view(&session).target;
    let baseline = session.project().unwrap().board.baseline.as_ref().unwrap();
    assert_eq!(baseline.nets.len(), 1);
    assert_eq!(baseline.nets[0].accepted_origin(), Some(update::NetOrigin::PadOnly));
    let before = session.snapshot().unwrap();

    // Add an unaccepted schematic net label and promote its UUID on the pad-only terminal,
    // and route copper touching its pad without running a board update.
    let pin = before.symbols()[0].terminals()[0];
    let at = before.terminal_position(pin).unwrap();
    edit(&mut session, crate::net_labels::ADD, json!({"name":"SHIELD","style":"global","x_nm":at.x_nm,"y_nm":at.y_nm}));
    edit(&mut session, crate::nets::PROMOTE, json!({"anchor":{"symbol":symbol.id(),"terminal":"1"}}));
    let pad_center = track::lands(view(&session)).into_iter().find(|land| land.key.1 == "1").unwrap().center;
    let layer = copper_layers(&session)[0];
    route(&mut session, layer, &[pad_center, Point { x_nm: pad_center.x_nm - 5_000_000, y_nm: pad_center.y_nm }]).unwrap();
    let track_id = view(&session).tracks()[0].id;
    let after = session.snapshot().unwrap();
    assert_eq!(before.board.baseline, after.board.baseline);
    let row = after.electrical_connectivity().net_index_for(pin).unwrap();
    assert!(after.persistent_net_ids().unwrap()[row].is_some());

    let report = compare(&before, &after, board).unwrap();
    assert!(report.changes.is_empty(), "{report:?}");
    assert_eq!(report.unmatched.len(), 2);
    assert!(report.unmatched.iter().all(|row| row.net.is_none() && row.reason == UnmatchedReason::AcceptedTopologyDiffers));
    assert_eq!(
        report.physical_only,
        [PhysicalOnlyCopper { side: RevisionSide::After, id: track_id, reason: PhysicalOnlyReason::UnmatchedNet, length_mm: Some(5.) }]
    );

    // Legacy format-4 unnamed singletons have unknown origin (None) and must also fail closed.
    let to_legacy = |snapshot: &Arc<Project>| {
        let mut copy = snapshot.as_ref().clone();
        let baseline = Arc::make_mut(Arc::make_mut(&mut copy.board).baseline.as_mut().unwrap());
        baseline.format = update::DISPLAY_FORMAT.into();
        baseline.nets[0].origin = None;
        baseline.validate().unwrap();
        assert_eq!(baseline.nets[0].accepted_origin(), None);
        Arc::new(copy)
    };
    let legacy_before = to_legacy(&before);
    let legacy_after = to_legacy(&after);
    let legacy_report = compare(&legacy_before, &legacy_after, board).unwrap();
    assert!(legacy_report.changes.is_empty(), "{legacy_report:?}");
    assert_eq!(legacy_report.unmatched.len(), 2);
    assert!(legacy_report.unmatched.iter().all(|row| row.net.is_none() && row.reason == UnmatchedReason::AcceptedTopologyDiffers));
    assert_eq!(
        legacy_report.physical_only,
        [PhysicalOnlyCopper { side: RevisionSide::After, id: track_id, reason: PhysicalOnlyReason::UnmatchedNet, length_mm: Some(5.) }]
    );
}

/// An active schematic net whose only pins belong to board-excluded components (such as power
/// symbols) resolves as terminal-free intent for explicit vias, while excluding an already
/// accepted baseline component still fails closed until a reviewed board update removes it.
#[test]
fn excluded_only_net_via_contributes_routed_mm_on_baselined_board() {
    let mut session = routed_fixture();
    edit(&mut session, crate::PLACE_RESISTOR, json!({"x_nm":-50_000_000,"y_nm":0}));
    let excluded = session.project().unwrap().symbols().last().unwrap().clone();
    set_board_excluded(&mut session, excluded.component, true);
    let pin = excluded.terminals()[0];
    let pin_at = session.project().unwrap().terminal_position(pin).unwrap();
    edit(&mut session, crate::net_labels::ADD, json!({"name":"AUX_PWR","style":"global","x_nm":pin_at.x_nm,"y_nm":pin_at.y_nm}));

    let registry = session.project().unwrap().inspect_net_registry().unwrap();
    let row = registry["nets"].as_array().unwrap().iter().find(|r| r["name"] == "AUX_PWR").unwrap();
    let layer = copper_layers(&session)[0];
    let via_at = Point { x_nm: 0, y_nm: -30_000_000 };
    edit(&mut session, track::ADD_VIA, json!({"at":via_at,"target":{"kind":"derived","anchor":row["anchor"]}}));
    let before = session.snapshot().unwrap();
    let board = before.board_target().unwrap();
    let address = view(&session).vias()[0].net_assignment.unwrap();
    let electrical = before.electrical_connectivity();
    let net_index = electrical.net_index_for(pin).unwrap();
    assert!(!electrical.nets[net_index].is_empty());
    assert!(!before.component_is_board_eligible(excluded.component));

    route(&mut session, layer, &[via_at, Point { x_nm: 5_000_000, ..via_at }]).unwrap();
    let after = session.snapshot().unwrap();
    let report = compare(&before, &after, board).unwrap();
    assert_eq!(
        report.changes,
        [NetChange { net: address, before_length_mm: 0., after_length_mm: 5., length_delta_mm: 5., split_islands: 0, joined_islands: 0 }]
    );
    assert!(report.unmatched.is_empty() && report.physical_only.is_empty(), "{report:?}");

    // Excluding every component of an already-accepted baseline net must NOT convert it into
    // terminal-free intent while those components remain in baseline.components.
    let accepted_components: Vec<_> = after.board.baseline.as_ref().unwrap().components.keys().copied().collect();
    for component in accepted_components {
        set_board_excluded(&mut session, component, true);
    }
    let pending_removal = session.snapshot().unwrap();
    let pending_report = compare(&after, &pending_removal, board).unwrap();
    assert!(pending_report.changes.is_empty(), "{pending_report:?}");
    assert!(
        pending_report
            .unmatched
            .iter()
            .any(|row| row.side == RevisionSide::After && row.net.is_none() && row.reason == UnmatchedReason::AcceptedTopologyDiffers),
        "{pending_report:?}"
    );
    assert!(
        intent::project_intent(pending_removal.board_view(board).unwrap())
            .iter()
            .filter(|net| net.terminals.is_empty())
            .all(|net| net.address == Some(address))
    );
}

/// On a board with no accepted baseline, board-excluded components must never leak into
/// projected terminals, and an excluded-only net remains terminal-free across baseline adoption.
#[test]
fn board_excluded_components_never_leak_into_unbaselined_intent() {
    let (mut session, pins) = circuit(3);
    let components: Vec<_> = session.project().unwrap().symbols().iter().map(|symbol| symbol.component).collect();
    let excluded = components[2];
    set_board_excluded(&mut session, excluded, true);
    connect(&mut session, &pins[0], &pins[2]);
    connect(&mut session, &pins[2], &pins[1]);

    let excluded_symbol = session.project().unwrap().symbols()[2].clone();
    let pin2 = excluded_symbol.terminals()[1];
    let pin2_at = session.project().unwrap().terminal_position(pin2).unwrap();
    edit(&mut session, crate::net_labels::ADD, json!({"name":"SHIELD_ONLY","style":"global","x_nm":pin2_at.x_nm,"y_nm":pin2_at.y_nm}));
    edit(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    let registry = session.project().unwrap().inspect_net_registry().unwrap();
    let row = registry["nets"].as_array().unwrap().iter().find(|r| r["name"] == "SHIELD_ONLY").unwrap();
    let via_at = Point { x_nm: 0, y_nm: -30_000_000 };
    edit(&mut session, track::ADD_VIA, json!({"at":via_at,"target":{"kind":"derived","anchor":row["anchor"]}}));
    edit(&mut session, crate::nets::PROMOTE, json!({"anchor":pins[0]}));

    let before = session.snapshot().unwrap();
    assert!(before.board.baseline.is_none());
    let board = before.board_target().unwrap();
    let shield = view(&session).vias()[0].net_assignment.unwrap();
    let projected = intent::project_intent(before.board_view(board).unwrap());
    assert!(projected.iter().all(|net| net.terminals.iter().all(|key| key.component != excluded)), "excluded component leaked into terminals");
    assert!(
        projected.iter().any(|net| net.terminals
            == [TerminalKey { component: components[0], terminal: "1".into() }, TerminalKey { component: components[1], terminal: "1".into() }]),
        "eligible terminals connected through excluded symbol should stay joined"
    );
    assert!(projected.iter().any(|net| net.terminals.is_empty() && net.address == Some(shield)));

    let definition = crate::board::definition::basic_components("resistor-0402").unwrap();
    for component in [components[0], components[1]] {
        edit(
            &mut session,
            crate::ASSIGN_FOOTPRINT,
            json!({"component":format!("component-{component}"),"library":definition.library,"definition":definition.id,
                "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"}}),
        );
    }
    let layer = copper_layers(&session)[0];
    route(&mut session, layer, &[via_at, Point { x_nm: 5_000_000, ..via_at }]).unwrap();
    edit(&mut session, update::INITIALIZE_BASELINE, json!({}));
    let after = session.snapshot().unwrap();
    assert!(after.board.baseline.is_some());

    let report = compare(&before, &after, board).unwrap();
    assert_eq!(
        report.changes,
        [NetChange { net: shield, before_length_mm: 0., after_length_mm: 5., length_delta_mm: 5., split_islands: 0, joined_islands: 0 }]
    );
    assert!(report.unmatched.is_empty() && report.physical_only.is_empty(), "{report:?}");
}
