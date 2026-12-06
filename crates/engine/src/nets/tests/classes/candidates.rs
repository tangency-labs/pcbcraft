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

/// Malformed patterns are refused before matching without touching snapshot or history, the
/// published catalog schema matches runtime validation, and no project means unavailable.
#[test]
fn malformed_patterns_and_missing_projects_are_refused() {
    let schema = crate::command(FIND_CLASS_CANDIDATES).unwrap().to_json();
    let pattern_schema = &schema["params"]["properties"]["pattern"];
    assert_eq!(pattern_schema["type"], "string");
    assert_eq!(pattern_schema["minLength"], 1);
    assert_eq!(pattern_schema["maxLength"], crate::glob::MAX_PATTERN_CHARS);
    assert_eq!(pattern_schema["pattern"], "^[^\\u0000-\\u001f\\u007f-\\u009f]+(?![\\s\\S])");

    let (mut s, _) = circuit(1, false);
    let before = s.snapshot().unwrap();
    let before_state = (s.revision(), s.undo.len(), s.redo.len());
    for params in [
        json!({}),
        json!({"pattern":""}),
        json!({"pattern":"VBUS\n"}),
        json!({"pattern":"VBUS\u{007f}"}),
        json!({"pattern":"VBUS\u{0085}"}),
        json!({"pattern":"x".repeat(201)}),
        json!({"pattern":"é".repeat(201)}),
        json!({"pattern":7}),
    ] {
        assert!(matches!(s.execute(FIND_CLASS_CANDIDATES, &params), Err(crate::CommandError::InvalidParams(_))), "{params}");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()), "{params}");
        assert_eq!((s.revision(), s.undo.len(), s.redo.len()), before_state, "{params}");
    }
    for valid in ["x".repeat(200), "é".repeat(200)] {
        let reply = s.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":valid})).unwrap();
        assert_eq!(reply["candidates"], json!([]));
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!((s.revision(), s.undo.len(), s.redo.len()), before_state);
    }
    let mut empty = Session::default();
    assert!(matches!(
        empty.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"*"})),
        Err(crate::CommandError::Unavailable(ref msg)) if msg == "no project is open"
    ));
}

/// Equal local labels on separate sheets stay distinct and deterministically ordered; merging two
/// named nets retires one record and exposes only the surviving active net with both aliases;
/// deleting a label removes it from future previews.
#[test]
fn multi_sheet_same_name_labels_and_merged_or_deleted_nets_resolve_cleanly() {
    let (mut s, _) = circuit(0, false);
    let first_sheet = s.project().unwrap().sheet_target();
    apply(&mut s, crate::sheets::CREATE_SHEET, json!({"name":"Second"}));
    let second_sheet = s.project().unwrap().sheets().nth(1).unwrap().target;

    apply(&mut s, crate::net_labels::ADD, json!({"sheet":first_sheet.id(),"name":"VBUS","style":"local","x_nm":0,"y_nm":127_000_000}));
    apply(&mut s, crate::net_labels::ADD, json!({"sheet":second_sheet.id(),"name":"VBUS","style":"local","x_nm":0,"y_nm":127_000_000}));
    let same_name = s.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"VBUS"})).unwrap();
    let rows = same_name["candidates"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["names"], json!(["VBUS"]));
    assert_eq!(rows[1]["names"], json!(["VBUS"]));
    assert_ne!(rows[0]["target"]["net"], rows[1]["target"]["net"]);
    assert!(rows[0]["target"]["net"].as_str().unwrap() < rows[1]["target"]["net"].as_str().unwrap());

    // Place two separate named nets on the root sheet, then merge them with a wire.
    apply(&mut s, crate::net_labels::ADD, json!({"sheet":first_sheet.id(),"name":"M_A","style":"local","x_nm":25_400_000,"y_nm":127_000_000}));
    apply(&mut s, crate::net_labels::ADD, json!({"sheet":first_sheet.id(),"name":"M_B","style":"local","x_nm":50_800_000,"y_nm":127_000_000}));
    let before_merge = s.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"M_*"})).unwrap();
    assert_eq!(before_merge["candidates"].as_array().unwrap().len(), 2);

    apply(
        &mut s,
        crate::DRAW_WIRE,
        json!({"sheet":first_sheet.id(),"from":{"x_nm":25_400_000,"y_nm":127_000_000},"to":{"x_nm":50_800_000,"y_nm":127_000_000},"bends":[]}),
    );
    let retired_ids: BTreeSet<Uuid> =
        s.project().unwrap().net_registry.records.iter().filter(|record| !matches!(record.state, State::Active {})).map(|record| record.id).collect();
    assert!(!retired_ids.is_empty());

    let after_merge = s.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"M_*"})).unwrap();
    let merged = after_merge["candidates"].as_array().unwrap();
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0]["names"], json!(["M_A", "M_B"]));
    let surviving_id: Uuid = serde_json::from_value(merged[0]["target"]["net"].clone()).unwrap();
    assert!(!retired_ids.contains(&surviving_id));

    // Deleting a label removes it from subsequent matches without leaving a ghost candidate.
    let label_id = s.project().unwrap().for_sheet(second_sheet).unwrap().net_labels().iter().find(|label| label.name == "VBUS").unwrap().object_id();
    apply(&mut s, crate::net_labels::DELETE, json!({"sheet":second_sheet.id(),"id":label_id}));
    let after_delete = s.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"VBUS"})).unwrap();
    assert_eq!(after_delete["candidates"].as_array().unwrap().len(), 1);
}

/// Previewing 1,000 separate labelled nets across four sheets stays fast and linear even on a
/// worst-case 200-character alternating-star pattern.
#[test]
fn pattern_preview_scales_on_thousand_labelled_nets() {
    let (mut s, _) = circuit(0, false);
    let mut sheet_ids = vec![s.project().unwrap().sheet_target().id()];
    for sheet_index in 1..4 {
        apply(&mut s, crate::sheets::CREATE_SHEET, json!({"name":format!("Sheet{sheet_index}")}));
        sheet_ids.push(s.project().unwrap().sheets().nth(sheet_index).unwrap().target.id());
    }
    for (sheet_pos, sheet_id) in sheet_ids.iter().enumerate() {
        for local_index in 0..250usize {
            let global_index = sheet_pos * 250 + local_index;
            let col = (local_index % 25) as i64;
            let row = (local_index / 25) as i64;
            apply(
                &mut s,
                crate::net_labels::ADD,
                json!({
                    "sheet": sheet_id,
                    "name": format!("NET_{global_index:04}"),
                    "style": "local",
                    "x_nm": col * 10_000_000,
                    "y_nm": row * 10_000_000,
                }),
            );
        }
    }
    let before = s.snapshot().unwrap();
    let rev = s.revision();
    let start_prefix = std::time::Instant::now();
    let prefix = s.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"NET_05*"})).unwrap();
    let prefix_us = start_prefix.elapsed().as_micros();
    assert_eq!(prefix["candidates"].as_array().unwrap().len(), 100);
    assert_eq!(prefix["candidates"][0]["names"], json!(["NET_0500"]));
    assert_eq!(prefix["candidates"][99]["names"], json!(["NET_0599"]));

    let worst = "a*".repeat(crate::glob::MAX_PATTERN_CHARS / 2);
    let start_worst = std::time::Instant::now();
    let empty = s.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":worst})).unwrap();
    let worst_us = start_worst.elapsed().as_micros();
    assert_eq!(empty["candidates"], json!([]));
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), rev);
    eprintln!("bench: nets.find_class_candidates 1000_nets prefix_us={prefix_us} worst_200char_stars_us={worst_us}");
}
