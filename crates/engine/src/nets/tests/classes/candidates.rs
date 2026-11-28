//! Net-name patterns only preview candidates; applying them is an ordinary explicit edit.
use super::*;
use crate::nets::{FIND_CLASS_CANDIDATES, SET_PROPERTIES};

/// Add independent labelled nets at separate positions, returning their registered UUIDs by name.
fn labelled(session: &mut Session, names: &[&str]) -> Vec<Uuid> {
    for (index, name) in names.iter().enumerate() {
        apply(session, crate::net_labels::ADD, json!({"name":name,"style":"local","x_nm":index as i64*25_400_000,"y_nm":127_000_000}));
    }
    let project = session.project().unwrap();
    let graph = graph::Graph::build(project).unwrap();
    names
        .iter()
        .map(|name| {
            let index = graph.networks.iter().position(|network| network.names.contains(*name)).unwrap();
            project
                .net_registry
                .records
                .iter()
                .find(|record| matches!(record.state, State::Active {}) && graph.network(&record.primary) == Some(index))
                .unwrap()
                .id
        })
        .collect()
}

/// The preview lists only case-sensitive authored-name matches with their complete class sets,
/// leaves the snapshot, bytes, revision and history untouched, and its targets feed the bulk
/// assignment. The result is byte-identical to the same explicit edit made without a preview.
#[test]
fn name_pattern_preview_feeds_explicit_bulk_assignment_and_saves_nothing() {
    for board in [false, true] {
        let (mut s, _) = circuit(0, board);
        let ids = labelled(&mut s, &["VBUS_A", "VBUS_B", "vbus_c", "GND"]);
        let existing = class(&mut s, "Existing", json!({}));
        let power = class(&mut s, "Power", json!({}));
        let assigned_target = address(&s, ids[0]);
        apply(&mut s, SET_CLASSES, json!({"target":assigned_target,"classes":[existing]}));
        apply(&mut s, "project.rename", json!({"name":"Redo"}));
        apply(&mut s, "edit.undo", json!({}));
        let mut explicit = Session::default();
        explicit.open_snapshot(s.snapshot().unwrap());

        let before = s.snapshot().unwrap();
        let bytes = encode_documents(before.clone()).unwrap();
        let state = (s.revision(), s.undo.len(), s.redo.len());
        let preview = s.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"VBUS*"})).unwrap();
        assert_eq!(s.apply(FIND_CLASS_CANDIDATES, &json!({"pattern":"VBUS*"})).unwrap(), state.0);
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
        assert_eq!((s.revision(), s.undo.len(), s.redo.len()), state);
        assert_eq!(preview["revision"], json!(state.0));
        assert_eq!(preview["pattern"], "VBUS*");
        assert_eq!(
            preview["candidates"],
            json!([
                {"target":address(&s,ids[0]),"names":["VBUS_A"],"classes":[existing]},
                {"target":address(&s,ids[1]),"names":["VBUS_B"],"classes":[]},
            ])
        );
        assert_eq!(preview["unregistered"], json!([]));

        // Apply only the reviewed targets, keeping classes already assigned to each net.
        let targets: Vec<_> = preview["candidates"].as_array().unwrap().iter().map(|candidate| candidate["target"].clone()).collect();
        let reviewed = json!({"targets":targets,"expected_revision":preview["revision"],"changes":{"add_classes":[power]}});
        assert_eq!(s.apply(SET_PROPERTIES, &reviewed).unwrap(), state.0 + 1);
        assert_eq!((s.undo.len(), s.redo.len()), (state.1 + 1, 0));

        let assigned = s.snapshot().unwrap();
        let edited_state = (s.revision(), s.undo.len(), s.redo.len());
        assert!(matches!(s.apply(SET_PROPERTIES, &reviewed), Err(crate::CommandError::StaleRevision { current }) if current == edited_state.0));
        assert!(Arc::ptr_eq(&assigned, &s.snapshot().unwrap()));
        assert_eq!((s.revision(), s.undo.len(), s.redo.len()), edited_state);

        let explicit_targets = [address(&explicit, ids[0]), address(&explicit, ids[1])];
        apply(&mut explicit, SET_PROPERTIES, json!({"targets":explicit_targets,"changes":{"add_classes":[power]}}));
        let saved = encode_documents(assigned).unwrap();
        assert_eq!(saved, encode_documents(explicit.snapshot().unwrap()).unwrap());
        apply(&mut s, "edit.undo", json!({}));
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
        apply(&mut s, "edit.redo", json!({}));
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
        assert_eq!(
            bindings(&s, ids[0]).into_iter().collect::<BTreeSet<_>>(),
            BTreeSet::from([ClassBinding { class: existing, origin: ids[0] }, ClassBinding { class: power, origin: ids[0] }])
        );
        assert_eq!(bindings(&s, ids[1]), vec![ClassBinding { class: power, origin: ids[1] }]);
        assert!(bindings(&s, ids[2]).is_empty() && bindings(&s, ids[3]).is_empty());
        round_trip(&s);

        // A later matching net is not added: membership stays what was explicitly applied.
        apply(&mut s, crate::net_labels::ADD, json!({"name":"VBUS_D","style":"local","x_nm":0,"y_nm":152_400_000}));
        let later = s.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"VBUS*"})).unwrap();
        assert_eq!(later["candidates"].as_array().unwrap().len(), 3);
        assert_eq!(later["candidates"][2]["names"], json!(["VBUS_D"]));
        assert_eq!(later["candidates"][2]["classes"], json!([]));
        let reopened = decode_documents(&encode_documents(s.snapshot().unwrap()).unwrap()).unwrap();
        let mut reopened_session = Session::default();
        reopened_session.open_snapshot(reopened);
        assert_eq!(reopened_session.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"VBUS*"})).unwrap()["candidates"], later["candidates"]);
    }
}

/// Generated numbers are not authored names, so `*` lists only labelled nets; `?` takes exactly
/// one character and every alias of a net is tested.
#[test]
fn generated_numbers_never_match_and_question_mark_takes_one_character() {
    let (mut s, pins) = circuit(2, false);
    connect(&mut s, &pins[0], &pins[1]);
    let unnamed = promote(&mut s, &pins[0]);
    let ids = labelled(&mut s, &["D1", "D12"]);
    let all = s.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"*"})).unwrap();
    let listed: Vec<_> = all["candidates"].as_array().unwrap().iter().map(|candidate| candidate["target"]["net"].clone()).collect();
    assert_eq!(listed, vec![json!(ids[0]), json!(ids[1])]);
    assert!(!listed.contains(&json!(unnamed)));
    let one = s.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"D?"})).unwrap();
    assert_eq!(one["candidates"], json!([{"target":address(&s,ids[0]),"names":["D1"],"classes":[]}]));
    let none = s.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"d*"})).unwrap();
    assert_eq!(none["candidates"], json!([]));

    // Join D1 to a second authored name on the same wire, in reverse name order.
    apply(&mut s, crate::DRAW_WIRE, json!({"from":{"x_nm":0,"y_nm":127_000_000},"to":{"x_nm":12_700_000,"y_nm":127_000_000},"bends":[]}));
    apply(&mut s, crate::net_labels::ADD, json!({"name":"D0","style":"local","x_nm":12_700_000,"y_nm":127_000_000}));
    let aliases = s.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"D?"})).unwrap();
    assert_eq!(aliases["candidates"], json!([{"target":address(&s,ids[0]),"names":["D0","D1"],"classes":[]}]));
    let non_primary = s.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"D1"})).unwrap();
    assert_eq!(non_primary["candidates"], json!([{"target":address(&s,ids[0]),"names":["D1"],"classes":[]}]));
}

/// A matching net without a saved identity is listed separately with a derived target. Only the
/// explicit edit promotes it; the preview itself allocates nothing.
#[test]
fn unregistered_matches_are_listed_with_derived_targets_and_not_promoted() {
    let (mut s, _) = circuit(1, false);
    labelled(&mut s, &["VBUS"]);
    let class = class(&mut s, "Power", json!({}));
    let mut unregistered = s.project().unwrap().clone();
    unregistered.net_registry = Arc::default();
    s.open_snapshot(Arc::new(unregistered));
    let snapshot = s.snapshot().unwrap();
    let preview = s.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"VBUS"})).unwrap();
    assert_eq!(preview["candidates"], json!([]));
    let rows = preview["unregistered"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["names"], json!(["VBUS"]));
    assert_eq!(rows[0]["target"]["kind"], "derived");
    assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
    assert!(s.project().unwrap().net_registry.records.is_empty());
    let edit = json!({"targets":[rows[0]["target"]],"expected_revision":preview["revision"],"changes":{"add_classes":[class]}});
    s.apply(SET_PROPERTIES, &edit).unwrap();
    let after = s.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"VBUS"})).unwrap();
    assert_eq!(after["unregistered"], json!([]));
    assert_eq!(after["candidates"][0]["classes"], json!([class]));
}

/// Malformed patterns are refused before matching, and no project means no candidates.
#[test]
fn malformed_patterns_and_missing_projects_are_refused() {
    let (mut s, _) = circuit(1, false);
    for params in [json!({}), json!({"pattern":""}), json!({"pattern":"VBUS\n"}), json!({"pattern":"x".repeat(201)}), json!({"pattern":7})] {
        assert!(matches!(s.execute(FIND_CLASS_CANDIDATES, &params), Err(crate::CommandError::InvalidParams(_))), "{params}");
    }
    assert!(s.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"x".repeat(200)})).is_ok());
    let mut empty = Session::default();
    assert!(empty.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"*"})).is_err());
}
