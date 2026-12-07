//! Net-name patterns only preview candidates; applying them is an ordinary explicit edit.
use super::*;
use crate::nets::{
    FIND_CLASS_CANDIDATES, SET_PROPERTIES,
    candidates::{DEFAULT_LIMIT, DEFAULT_MAX_BYTES, MAX_LIMIT, MAX_MAX_BYTES, MIN_MAX_BYTES},
};

/// Append a page's entries to `out`, merging consecutive split-alias slices of the same net while
/// checking `name_offset`/`total_names` continuity. Returns how many nets completed on this slice.
fn merge_page_entries(out: &mut Vec<Value>, in_progress: &mut Option<(Value, usize, usize)>, entries: &[Value]) -> usize {
    let mut completed = 0usize;
    for entry in entries {
        let slice_names = entry["names"].as_array().unwrap();
        assert!(!slice_names.is_empty(), "every returned entry must carry at least one matching name");
        if let Some(name_offset) = entry.get("name_offset") {
            let name_offset = name_offset.as_u64().unwrap() as usize;
            let total_names = entry["total_names"].as_u64().unwrap() as usize;
            assert!(name_offset + slice_names.len() <= total_names);
            if name_offset == 0 {
                assert!(in_progress.is_none(), "previous split net did not finish before a new split started");
                let mut merged = entry.clone();
                merged.as_object_mut().unwrap().remove("name_offset");
                merged.as_object_mut().unwrap().remove("total_names");
                if slice_names.len() == total_names {
                    out.push(merged);
                    completed += 1;
                } else {
                    *in_progress = Some((merged, slice_names.len(), total_names));
                }
            } else {
                let (mut merged, expected_offset, expected_total) =
                    in_progress.take().expect("nonzero name_offset must continue an in-progress split net");
                assert_eq!(name_offset, expected_offset);
                assert_eq!(total_names, expected_total);
                assert_eq!(entry["target"], merged["target"]);
                assert_eq!(entry.get("classes"), merged.get("classes"));
                merged["names"].as_array_mut().unwrap().extend(slice_names.iter().cloned());
                let new_len = expected_offset + slice_names.len();
                if new_len == expected_total {
                    out.push(merged);
                    completed += 1;
                } else {
                    *in_progress = Some((merged, new_len, expected_total));
                }
            }
        } else {
            assert!(in_progress.is_none(), "previous split net did not finish before a complete net appeared");
            assert!(entry.get("total_names").is_none());
            out.push(entry.clone());
            completed += 1;
        }
    }
    completed
}

/// Drain every bounded page of `nets.find_class_candidates` starting from `initial`, asserting
/// revision pinning, exact byte accounting, strict page size bounds and forward progress on every
/// page, and reassembling any split-alias nets into complete deterministic records.
fn collect_all_pages(session: &mut Session, initial: Value, max_bytes: u64, limit: u64) -> (Vec<Value>, Vec<Value>, usize) {
    let mut params = initial;
    let expected_rev = session.revision();
    let mut candidates = Vec::new();
    let mut unregistered = Vec::new();
    let mut in_progress_cand: Option<(Value, usize, usize)> = None;
    let mut in_progress_unreg: Option<(Value, usize, usize)> = None;
    let mut expected_offset = 0u64;
    let mut expected_name_offset = 0u64;
    let mut pages = 0usize;
    let mut expected_totals: Option<(u64, u64, u64)> = None;
    loop {
        let page = session.execute(FIND_CLASS_CANDIDATES, &params).unwrap();
        pages += 1;
        let encoded_len = serde_json::to_vec(&page).unwrap().len() as u64;
        assert_eq!(page["bytes"], json!(encoded_len), "page {pages} bytes field matches compact JSON length");
        assert!(encoded_len <= max_bytes, "page {pages} compact JSON length {encoded_len} exceeded {max_bytes}");
        assert_eq!(page["revision"], json!(expected_rev));
        assert_eq!(page["offset"], json!(expected_offset));
        let totals = (page["total"].as_u64().unwrap(), page["total_candidates"].as_u64().unwrap(), page["total_unregistered"].as_u64().unwrap());
        assert_eq!(totals.0, totals.1 + totals.2);
        if let Some(prev) = expected_totals {
            assert_eq!(totals, prev);
        } else {
            expected_totals = Some(totals);
        }
        let page_candidates = page["candidates"].as_array().unwrap();
        let page_unregistered = page["unregistered"].as_array().unwrap();
        let returned = page["returned"].as_u64().unwrap();
        assert_eq!(returned, (page_candidates.len() + page_unregistered.len()) as u64);
        assert!(returned <= limit, "page {pages} returned {returned} > limit {limit}");
        if totals.0 > 0 {
            assert!(returned >= 1, "page {pages} made no progress");
        }
        let completed_cand = merge_page_entries(&mut candidates, &mut in_progress_cand, page_candidates);
        let completed_unreg = merge_page_entries(&mut unregistered, &mut in_progress_unreg, page_unregistered);
        assert!(!(in_progress_cand.is_some() && in_progress_unreg.is_some()));
        let next_expected_offset = expected_offset + (completed_cand + completed_unreg) as u64;
        let next_expected_name_offset =
            in_progress_cand.as_ref().or(in_progress_unreg.as_ref()).map_or(0, |(_, done, _)| *done as u64);
        let Some(next) = page["next"].as_object() else {
            assert_eq!(page["next"], Value::Null);
            assert!(in_progress_cand.is_none() && in_progress_unreg.is_none());
            assert_eq!(next_expected_offset, totals.0);
            break;
        };
        assert_eq!(next["offset"], json!(next_expected_offset));
        assert_eq!(next["expected_revision"], json!(expected_rev));
        assert!(
            next_expected_offset > expected_offset
                || (next_expected_offset == expected_offset && next_expected_name_offset > expected_name_offset),
            "page {pages} continuation did not make forward progress"
        );
        expected_offset = next_expected_offset;
        expected_name_offset = next_expected_name_offset;
        params["offset"] = next["offset"].clone();
        params["expected_revision"] = next["expected_revision"].clone();
        if next_expected_name_offset > 0 {
            assert_eq!(next.get("name_offset"), Some(&json!(next_expected_name_offset)));
            params["name_offset"] = json!(next_expected_name_offset);
        } else {
            assert!(next.get("name_offset").is_none());
            params.as_object_mut().unwrap().remove("name_offset");
        }
    }
    let (total, total_candidates, total_unregistered) = expected_totals.unwrap();
    assert_eq!(candidates.len() as u64, total_candidates);
    assert_eq!(unregistered.len() as u64, total_unregistered);
    assert_eq!((candidates.len() + unregistered.len()) as u64, total);
    (candidates, unregistered, pages)
}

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
    let properties = &schema["params"]["properties"];
    let pattern_schema = &properties["pattern"];
    assert_eq!(pattern_schema["type"], "string");
    assert_eq!(pattern_schema["minLength"], 1);
    assert_eq!(pattern_schema["maxLength"], crate::glob::MAX_PATTERN_CHARS);
    assert_eq!(pattern_schema["pattern"], "^[^\\u0000-\\u001f\\u007f-\\u009f]+(?![\\s\\S])");
    assert_eq!(properties["offset"]["type"], "integer");
    assert_eq!(properties["offset"]["minimum"], 0);
    assert_eq!(properties["offset"]["maximum"], u32::MAX);
    assert_eq!(properties["name_offset"]["type"], "integer");
    assert_eq!(properties["name_offset"]["minimum"], 0);
    assert_eq!(properties["name_offset"]["maximum"], u32::MAX);
    assert_eq!(properties["limit"]["type"], "integer");
    assert_eq!(properties["limit"]["minimum"], 1);
    assert_eq!(properties["limit"]["maximum"], MAX_LIMIT);
    assert_eq!(properties["max_bytes"]["type"], "integer");
    assert_eq!(properties["max_bytes"]["minimum"], MIN_MAX_BYTES);
    assert_eq!(properties["max_bytes"]["maximum"], MAX_MAX_BYTES);
    assert_eq!(properties["expected_revision"]["type"], "integer");
    assert_eq!(properties["expected_revision"]["minimum"], 0);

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
        json!({"pattern":"*","offset":1}),
        json!({"pattern":"*","offset":-1,"expected_revision":before_state.0}),
        json!({"pattern":"*","offset":u64::from(u32::MAX) + 1,"expected_revision":before_state.0}),
        json!({"pattern":"*","name_offset":1}),
        json!({"pattern":"*","name_offset":-1,"expected_revision":before_state.0}),
        json!({"pattern":"*","name_offset":u64::from(u32::MAX) + 1,"expected_revision":before_state.0}),
        json!({"pattern":"*","name_offset":1,"expected_revision":before_state.0}),
        json!({"pattern":"*","limit":0}),
        json!({"pattern":"*","limit":MAX_LIMIT + 1}),
        json!({"pattern":"*","max_bytes":MIN_MAX_BYTES - 1}),
        json!({"pattern":"*","max_bytes":MAX_MAX_BYTES + 1}),
        json!({"pattern":"*","expected_revision":-1}),
    ] {
        assert!(matches!(s.execute(FIND_CLASS_CANDIDATES, &params), Err(crate::CommandError::InvalidParams(_))), "{params}");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()), "{params}");
        assert_eq!((s.revision(), s.undo.len(), s.redo.len()), before_state, "{params}");
    }
    assert!(matches!(
        s.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"*","expected_revision":before_state.0 + 1})),
        Err(crate::CommandError::StaleRevision { current }) if current == before_state.0
    ));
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

/// Previewing 1,000 separate labelled nets across four sheets stays fast, linear and bounded:
/// a 100-match prefix fits on one page, `*` paginates deterministically within the default byte
/// budget so clients can retrieve all 1,000 nets across bounded pages against one revision, and
/// a worst-case 200-character alternating-star pattern completes linearly.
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
    assert_eq!(prefix["total"], 100);
    assert_eq!(prefix["returned"], 100);
    assert_eq!(prefix["next"], Value::Null);
    assert!(serde_json::to_vec(&prefix).unwrap().len() as u64 <= DEFAULT_MAX_BYTES);
    assert_eq!(prefix["candidates"][0]["names"], json!(["NET_0500"]));
    assert_eq!(prefix["candidates"][99]["names"], json!(["NET_0599"]));

    // Broad `*` query must return bounded pages that reassemble to all 1,000 nets deterministically.
    let start_all = std::time::Instant::now();
    let (all_default, unreg_default, default_pages) = collect_all_pages(&mut s, json!({"pattern":"*"}), DEFAULT_MAX_BYTES, DEFAULT_LIMIT);
    let all_us = start_all.elapsed().as_micros();
    assert!(default_pages > 1, "1,000 matches must be split across multiple bounded pages");
    assert_eq!(all_default.len(), 1000);
    assert!(unreg_default.is_empty());
    let expected_names: Vec<Value> = (0..1000).map(|i| json!([format!("NET_{i:04}")])).collect();
    let actual_names: Vec<Value> = all_default.iter().map(|row| row["names"].clone()).collect();
    assert_eq!(actual_names, expected_names);
    let distinct_nets: BTreeSet<String> = all_default.iter().map(|row| row["target"]["net"].as_str().unwrap().to_owned()).collect();
    assert_eq!(distinct_nets.len(), 1000);

    // Tighter byte budget and smaller record limit yield the exact same complete deterministic list.
    let (all_small_bytes, _, small_byte_pages) =
        collect_all_pages(&mut s, json!({"pattern":"*","limit":MAX_LIMIT,"max_bytes":MIN_MAX_BYTES}), MIN_MAX_BYTES, MAX_LIMIT);
    assert!(small_byte_pages > default_pages);
    assert_eq!(all_small_bytes, all_default);

    let (all_small_limit, _, small_limit_pages) = collect_all_pages(&mut s, json!({"pattern":"*","limit":77}), DEFAULT_MAX_BYTES, 77);
    assert_eq!(small_limit_pages, 13);
    assert_eq!(all_small_limit, all_default);

    // Offset past the end returns an empty final page without error when pinned to the current revision.
    let past_end = s.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"*","offset":5000,"expected_revision":rev})).unwrap();
    assert_eq!(past_end["candidates"], json!([]));
    assert_eq!(past_end["unregistered"], json!([]));
    assert_eq!(past_end["offset"], 1000);
    assert_eq!(past_end["returned"], 0);
    assert_eq!(past_end["next"], Value::Null);

    let worst = "a*".repeat(crate::glob::MAX_PATTERN_CHARS / 2);
    let start_worst = std::time::Instant::now();
    let empty = s.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":worst})).unwrap();
    let worst_us = start_worst.elapsed().as_micros();
    assert_eq!(empty["candidates"], json!([]));
    assert_eq!(empty["unregistered"], json!([]));
    assert_eq!(empty["total"], 0);
    assert_eq!(empty["next"], Value::Null);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), rev);
    eprintln!(
        "bench: nets.find_class_candidates 1000_nets prefix_us={prefix_us} all_star_pages={default_pages} all_star_us={all_us} worst_200char_stars_us={worst_us}"
    );
}

/// Pagination spans `candidates` then `unregistered` under one shared byte and record budget,
/// bounds large unregistered-only replies identically, and refuses stale continuations.
#[test]
fn pagination_spans_candidates_and_unregistered_and_refuses_stale_continuations() {
    let (mut s, _) = circuit(0, false);
    let names = ["A_0", "A_1", "A_2", "A_3", "A_4", "U_0", "U_1", "U_2", "U_3", "U_4"];
    let ids = labelled(&mut s, &names);
    let keep: BTreeSet<Uuid> = ids[..5].iter().copied().collect();
    let mut mixed = s.project().unwrap().clone();
    mixed.net_registry = Arc::new(crate::nets::Registry {
        records: Arc::new(mixed.net_registry.records.iter().filter(|record| keep.contains(&record.id)).cloned().collect()),
        pairs: Arc::clone(&mixed.net_registry.pairs),
    });
    s.open_snapshot(Arc::new(mixed));
    let rev = s.revision();

    let first = s.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"*","limit":3})).unwrap();
    assert_eq!(first["total"], 10);
    assert_eq!(first["total_candidates"], 5);
    assert_eq!(first["total_unregistered"], 5);
    assert_eq!(first["candidates"].as_array().unwrap().len(), 3);
    assert_eq!(first["unregistered"].as_array().unwrap().len(), 0);
    assert_eq!(first["next"], json!({"offset":3,"expected_revision":rev}));

    // Second page crosses from the tail of `candidates` into the head of `unregistered`.
    let crossing = s.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"*","limit":3,"offset":3,"expected_revision":rev})).unwrap();
    assert_eq!(crossing["candidates"].as_array().unwrap().len(), 2);
    assert_eq!(crossing["unregistered"].as_array().unwrap().len(), 1);
    assert_eq!(crossing["candidates"][0]["names"], json!(["A_3"]));
    assert_eq!(crossing["candidates"][1]["names"], json!(["A_4"]));
    assert_eq!(crossing["unregistered"][0]["names"], json!(["U_0"]));
    assert_eq!(crossing["next"], json!({"offset":6,"expected_revision":rev}));

    let (paged_candidates, paged_unregistered, pages) = collect_all_pages(&mut s, json!({"pattern":"*","limit":3}), DEFAULT_MAX_BYTES, 3);
    assert_eq!(pages, 4);
    let single = s.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"*","limit":100})).unwrap();
    assert_eq!(Value::Array(paged_candidates), single["candidates"]);
    assert_eq!(Value::Array(paged_unregistered), single["unregistered"]);

    // Editing the project invalidates any previously issued continuation token.
    let stale_next = first["next"].clone();
    apply(&mut s, crate::net_labels::ADD, json!({"name":"Z_NEW","style":"local","x_nm":0,"y_nm":203_200_000}));
    let stale = s.execute(
        FIND_CLASS_CANDIDATES,
        &json!({"pattern":"*","limit":3,"offset":stale_next["offset"],"expected_revision":stale_next["expected_revision"]}),
    );
    assert!(matches!(stale, Err(crate::CommandError::StaleRevision { current }) if current == s.revision()), "{stale:?}");
    let unanchored = s.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"*","limit":3,"offset":3}));
    assert!(matches!(unanchored, Err(crate::CommandError::InvalidParams(_))), "{unanchored:?}");

    // Large unregistered-only projects are bounded by the same byte budget and paginate cleanly.
    let (mut unreg_session, _) = circuit(0, false);
    let first_sheet = unreg_session.project().unwrap().sheet_target().id();
    apply(&mut unreg_session, crate::sheets::CREATE_SHEET, json!({"name":"Second"}));
    let second_sheet = unreg_session.project().unwrap().sheets().nth(1).unwrap().target.id();
    for (sheet_pos, sheet_id) in [first_sheet, second_sheet].into_iter().enumerate() {
        for local_index in 0..150usize {
            let global_index = sheet_pos * 150 + local_index;
            apply(
                &mut unreg_session,
                crate::net_labels::ADD,
                json!({
                    "sheet": sheet_id,
                    "name": format!("UNREG_{global_index:03}"),
                    "style": "local",
                    "x_nm": (local_index % 25) as i64 * 10_000_000,
                    "y_nm": (local_index / 25) as i64 * 10_000_000,
                }),
            );
        }
    }
    let mut legacy = unreg_session.project().unwrap().clone();
    legacy.net_registry = Arc::default();
    unreg_session.open_snapshot(Arc::new(legacy));
    let (cand, unreg, unreg_pages) = collect_all_pages(&mut unreg_session, json!({"pattern":"*"}), DEFAULT_MAX_BYTES, DEFAULT_LIMIT);
    assert!(cand.is_empty());
    assert!(unreg_pages > 1, "300 unregistered matches must split into bounded pages");
    assert_eq!(unreg.len(), 300);
    let expected_unreg: Vec<Value> = (0..300).map(|i| json!([format!("UNREG_{i:03}")])).collect();
    let actual_unreg: Vec<Value> = unreg.iter().map(|row| row["names"].clone()).collect();
    assert_eq!(actual_unreg, expected_unreg);
}

/// A single net carrying many long aliases (up to the full per-sheet label limit) stays strictly
/// within `max_bytes` on every page by splitting its matching `names` with `name_offset` and
/// `total_names`, both for registered and unregistered nets, and refuses stale or out-of-range
/// alias continuations.
#[test]
fn many_alias_nets_split_strictly_within_max_bytes_and_reassemble_deterministically() {
    let (mut s, _) = circuit(0, false);
    let prefix = "A".repeat(196);
    for alias in 0..crate::net_labels::MAX_LABELS {
        apply(&mut s, crate::net_labels::ADD, json!({"name":format!("{prefix}_{alias:03}"),"style":"local","x_nm":0,"y_nm":0}));
    }
    apply(&mut s, crate::sheets::CREATE_SHEET, json!({"name":"Second"}));
    let second_sheet = s.project().unwrap().sheets().nth(1).unwrap().target.id();
    apply(&mut s, crate::net_labels::ADD, json!({"sheet":second_sheet,"name":"ZZ_NEXT","style":"local","x_nm":0,"y_nm":0}));
    let expected_aliases: Vec<Value> = (0..crate::net_labels::MAX_LABELS).map(|alias| json!(format!("{prefix}_{alias:03}"))).collect();
    let rev = s.revision();

    // Even under the default 32 KB budget, a 256-alias net (~52 KB unsplit) splits strictly <= max_bytes.
    let (cand_default, unreg_default, default_pages) = collect_all_pages(&mut s, json!({"pattern":"*"}), DEFAULT_MAX_BYTES, DEFAULT_LIMIT);
    assert!(default_pages > 1, "256 long aliases (~52 KB) must split under DEFAULT_MAX_BYTES");
    assert!(unreg_default.is_empty());
    assert_eq!(cand_default.len(), 2);
    assert_eq!(cand_default[0]["names"], Value::Array(expected_aliases.clone()));
    assert_eq!(cand_default[1]["names"], json!(["ZZ_NEXT"]));

    // Under MIN_MAX_BYTES (16 KB), every page stays <= 16,000 bytes and reassembles identically.
    let first = s.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"*","max_bytes":MIN_MAX_BYTES})).unwrap();
    let first_bytes = serde_json::to_vec(&first).unwrap().len() as u64;
    assert_eq!(first["bytes"], json!(first_bytes));
    assert!(first_bytes <= MIN_MAX_BYTES, "first page {first_bytes} exceeded MIN_MAX_BYTES");
    assert_eq!(first["total"], 2);
    assert_eq!(first["returned"], 1);
    assert_eq!(first["candidates"][0]["name_offset"], 0);
    assert_eq!(first["candidates"][0]["total_names"], crate::net_labels::MAX_LABELS);
    let first_count = first["candidates"][0]["names"].as_array().unwrap().len();
    assert!(first_count > 0 && first_count < crate::net_labels::MAX_LABELS);
    assert_eq!(first["next"], json!({"offset":0,"name_offset":first_count,"expected_revision":rev}));

    let (cand_min, unreg_min, min_pages) =
        collect_all_pages(&mut s, json!({"pattern":"*","max_bytes":MIN_MAX_BYTES}), MIN_MAX_BYTES, DEFAULT_LIMIT);
    assert!(min_pages > default_pages);
    assert!(unreg_min.is_empty());
    assert_eq!(cand_min, cand_default);

    // Out-of-range and unanchored `name_offset` continuations are refused.
    assert!(matches!(
        s.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"*","offset":0,"name_offset":crate::net_labels::MAX_LABELS,"expected_revision":rev})),
        Err(crate::CommandError::InvalidParams(_))
    ));
    assert!(matches!(
        s.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"*","offset":1,"name_offset":1,"expected_revision":rev})),
        Err(crate::CommandError::InvalidParams(_))
    ));
    assert!(matches!(
        s.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"*","offset":0,"name_offset":first_count})),
        Err(crate::CommandError::InvalidParams(_))
    ));

    // Unregistered many-alias nets follow the same deferral and strict byte-bounded splitting.
    let mut legacy = s.project().unwrap().clone();
    let keep_zz: BTreeSet<Uuid> = legacy
        .net_registry
        .records
        .iter()
        .filter(|record| record.primary.occurrence == second_sheet)
        .map(|record| record.id)
        .collect();
    legacy.net_registry = Arc::new(crate::nets::Registry {
        records: Arc::new(legacy.net_registry.records.iter().filter(|record| keep_zz.contains(&record.id)).cloned().collect()),
        pairs: Arc::clone(&legacy.net_registry.pairs),
    });
    s.open_snapshot(Arc::new(legacy));
    let unreg_rev = s.revision();
    // Page 1 returns the small registered net and defers the oversized unregistered net cleanly.
    let page1 = s.execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"*","max_bytes":MIN_MAX_BYTES})).unwrap();
    assert!(serde_json::to_vec(&page1).unwrap().len() as u64 <= MIN_MAX_BYTES);
    assert_eq!(page1["candidates"].as_array().unwrap().len(), 1);
    assert_eq!(page1["unregistered"], json!([]));
    assert_eq!(page1["next"], json!({"offset":1,"expected_revision":unreg_rev}));
    let (mixed_cand, mixed_unreg, mixed_pages) =
        collect_all_pages(&mut s, json!({"pattern":"*","max_bytes":MIN_MAX_BYTES}), MIN_MAX_BYTES, DEFAULT_LIMIT);
    assert!(mixed_pages > 2);
    assert_eq!(mixed_cand.len(), 1);
    assert_eq!(mixed_cand[0]["names"], json!(["ZZ_NEXT"]));
    assert_eq!(mixed_unreg.len(), 1);
    assert_eq!(mixed_unreg[0]["names"], Value::Array(expected_aliases));

    // Editing the project invalidates an in-flight `name_offset` continuation.
    let page2 = s
        .execute(FIND_CLASS_CANDIDATES, &json!({"pattern":"*","max_bytes":MIN_MAX_BYTES,"offset":1,"expected_revision":unreg_rev}))
        .unwrap();
    let stale_next = page2["next"].clone();
    assert!(stale_next["name_offset"].as_u64().unwrap() > 0);
    apply(&mut s, crate::net_labels::ADD, json!({"sheet":second_sheet,"name":"EXTRA","style":"local","x_nm":25_400_000,"y_nm":0}));
    let stale = s.execute(
        FIND_CLASS_CANDIDATES,
        &json!({
            "pattern": "*",
            "max_bytes": MIN_MAX_BYTES,
            "offset": stale_next["offset"],
            "name_offset": stale_next["name_offset"],
            "expected_revision": stale_next["expected_revision"],
        }),
    );
    assert!(matches!(stale, Err(crate::CommandError::StaleRevision { current }) if current == s.revision()), "{stale:?}");
}

/// Even the worst-case combination of all `MAX_CLASSES` (256) classes, a 200-char 4-byte UTF-8
/// pattern, and multiple 200-char 4-byte UTF-8 aliases stays strictly within `MIN_MAX_BYTES`
/// (16,000) on every page and reassembles every alias and class deterministically.
#[test]
fn maximal_class_set_and_utf8_aliases_fit_within_min_max_bytes() {
    let (mut s, _) = circuit(0, false);
    let prefix = "😀".repeat(196);
    let alias_count = 16usize;
    for alias in 0..alias_count {
        apply(&mut s, crate::net_labels::ADD, json!({"name":format!("{prefix}{alias:04}"),"style":"local","x_nm":0,"y_nm":0}));
    }
    let mut all_classes = Vec::with_capacity(crate::net_classes::MAX_CLASSES);
    for index in 0..crate::net_classes::MAX_CLASSES {
        all_classes.push(class(&mut s, &format!("Class_{index:03}"), json!({})));
    }
    let net_id = s.project().unwrap().net_registry.records[0].id;
    let target = address(&s, net_id);
    apply(&mut s, SET_CLASSES, json!({"target":target,"classes":all_classes}));
    all_classes.sort();

    // 196 4-byte UTF-8 chars + "00?*" = 200 chars (~790 bytes in the serialized envelope).
    let pattern = format!("{}00?*", "😀".repeat(196));
    let (candidates, unregistered, pages) =
        collect_all_pages(&mut s, json!({"pattern":pattern,"max_bytes":MIN_MAX_BYTES}), MIN_MAX_BYTES, DEFAULT_LIMIT);
    assert!(pages > 1, "256 classes + 16 4-byte UTF-8 200-char aliases must span multiple 16 KB pages");
    assert!(unregistered.is_empty());
    assert_eq!(candidates.len(), 1);
    let expected_names: Vec<Value> = (0..alias_count).map(|alias| json!(format!("{prefix}{alias:04}"))).collect();
    assert_eq!(candidates[0]["names"], Value::Array(expected_names));
    assert_eq!(candidates[0]["classes"], json!(all_classes));
}
