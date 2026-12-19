//! Part-field filters only preview candidates; adding them to a group is an ordinary explicit edit.
use super::*;

/// Set one part instance's optional fields by name, keeping its reference, value and the
/// identity of fields it already has.
fn set_fields(session: &mut Session, part_instance: &str, fields: &[(&str, &str)]) {
    let project = session.project().unwrap();
    let symbol = project.symbols().iter().find(|symbol| symbol.component_id() == part_instance).unwrap().id();
    let part = project.components().find(|part| part.id() == part_instance).unwrap();
    let (reference, value, mut metadata) = (part.reference().to_owned(), part.value().to_owned(), part.metadata.clone());
    for (name, text) in fields {
        let key = metadata.fields.iter().find(|(_, field)| field.name == *name).map(|(key, _)| key.clone());
        let key = key.unwrap_or_else(|| crate::schematic::fields::new_id().unwrap());
        metadata.fields.insert(key, crate::schematic::fields::Field { name: (*name).into(), value: (*text).into() });
    }
    apply(session, crate::SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":reference,"value":value,"metadata":metadata}));
}

/// The preview lists only exact-field, case-sensitive value matches with their complete explicit
/// group sets, leaves the snapshot, bytes, revision and history untouched, and its rows feed
/// ordinary `part_instances.set_groups` edits. The result is byte-identical to the same explicit
/// edits made without a preview, and a later field edit changes no membership.
#[test]
fn field_filter_preview_feeds_explicit_set_groups_and_saves_nothing() {
    for board in [false, true] {
        let (mut s, p) = parts(4, board);
        set_fields(&mut s, &p[0], &[("Rating", "HV")]);
        set_fields(&mut s, &p[1], &[("Rating", "HV-2"), ("Supplier", "X")]);
        set_fields(&mut s, &p[2], &[("rating", "HV")]);
        set_fields(&mut s, &p[3], &[("Rating", "hv")]);
        let existing = create(&mut s, "Existing");
        let high = create(&mut s, "High voltage");
        apply(&mut s, SET_GROUPS, json!({"part_instance":p[0],"groups":[existing]}));
        create(&mut s, "Undone");
        apply(&mut s, "edit.undo", json!({}));
        let mut explicit = Session::default();
        explicit.open_snapshot(s.snapshot().unwrap());

        let before = s.snapshot().unwrap();
        let bytes = encode_documents(before.clone()).unwrap();
        let state = (s.revision(), s.undo.len(), s.redo.len());
        let params = json!({"field":"Rating","pattern":"HV*"});
        let preview = s.execute(FIND_GROUP_CANDIDATES, &params).unwrap();
        assert_eq!(s.apply(FIND_GROUP_CANDIDATES, &params).unwrap(), state.0);
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
        assert_eq!((s.revision(), s.undo.len(), s.redo.len()), state);
        assert_eq!(preview["revision"], json!(state.0));
        assert_eq!((&preview["field"], &preview["pattern"]), (&json!("Rating"), &json!("HV*")));
        assert_eq!(
            preview["candidates"],
            json!([
                {"part_instance":p[0],"value":"HV","groups":[existing]},
                {"part_instance":p[1],"value":"HV-2","groups":[]},
            ])
        );

        // Apply the reviewed matches one part instance at a time: each complete set is the
        // current set plus the new group, and the first edit is checked against the preview's
        // revision.
        let rows: Vec<_> = preview["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|candidate| {
                let mut groups: Vec<Uuid> = serde_json::from_value(candidate["groups"].clone()).unwrap();
                groups.push(high);
                json!({"part_instance":candidate["part_instance"],"groups":groups})
            })
            .collect();
        let mut first = rows[0].clone();
        first["expected_revision"] = preview["revision"].clone();
        assert_eq!(s.apply(SET_GROUPS, &first).unwrap(), state.0 + 1);
        assert!(matches!(s.apply(SET_GROUPS, &first), Err(StaleRevision { current }) if current == state.0 + 1));
        for row in &rows[1..] {
            apply(&mut s, SET_GROUPS, row.clone());
        }
        assert_eq!((s.undo.len(), s.redo.len()), (state.1 + rows.len(), 0));
        for row in &rows {
            apply(&mut explicit, SET_GROUPS, row.clone());
        }
        let saved = round_trip(&s);
        assert_eq!(saved, encode_documents(explicit.snapshot().unwrap()).unwrap());
        let mut expected = vec![(p[0].clone(), existing), (p[0].clone(), high), (p[1].clone(), high)];
        expected.sort();
        let mut actual = memberships(s.project().unwrap());
        actual.sort();
        assert_eq!(actual, expected);
        assert!(saved.values().all(|bytes| !String::from_utf8_lossy(bytes).contains("HV*")), "no filter is saved");

        // Field edits after the edits move nobody in or out: membership is what was applied.
        set_fields(&mut s, &p[1], &[("Rating", "LV")]);
        set_fields(&mut s, &p[3], &[("Rating", "HV")]);
        let mut after = memberships(s.project().unwrap());
        after.sort();
        assert_eq!(after, expected);
        let later = s.execute(FIND_GROUP_CANDIDATES, &params).unwrap();
        assert_eq!(
            later["candidates"],
            json!([
                {"part_instance":p[0],"value":"HV","groups":s.project().unwrap().groups_of_part_instance(part_instance_key(&p[0]).unwrap()).collect::<Vec<_>>()},
                {"part_instance":p[3],"value":"HV","groups":[]},
            ])
        );
        let reopened = decode_documents(&encode_documents(s.snapshot().unwrap()).unwrap()).unwrap();
        let mut reopened_session = Session::default();
        reopened_session.open_snapshot(reopened);
        assert_eq!(reopened_session.execute(FIND_GROUP_CANDIDATES, &params).unwrap()["candidates"], later["candidates"]);
    }
}

/// `?` takes exactly one character, `*` alone lists every part instance that has the field,
/// and a part instance without the field never matches.
#[test]
fn field_filters_match_whole_values_and_skip_parts_without_the_field() {
    let (mut s, p) = parts(3, false);
    set_fields(&mut s, &p[0], &[("Tolerance", "1%")]);
    set_fields(&mut s, &p[1], &[("Tolerance", "10%")]);
    let rows = |s: &mut Session, pattern: &str| -> Vec<Value> {
        let result = s.execute(FIND_GROUP_CANDIDATES, &json!({"field":"Tolerance","pattern":pattern})).unwrap();
        result["candidates"].as_array().unwrap().iter().map(|row| row["part_instance"].clone()).collect()
    };
    assert_eq!(rows(&mut s, "*"), vec![json!(p[0]), json!(p[1])]);
    assert_eq!(rows(&mut s, "?%"), vec![json!(p[0])]);
    assert_eq!(rows(&mut s, "?"), Vec::<Value>::new());
    assert_eq!(rows(&mut s, "1"), Vec::<Value>::new());
    let other = s.execute(FIND_GROUP_CANDIDATES, &json!({"field":"Missing","pattern":"*"})).unwrap();
    assert_eq!(other["candidates"], json!([]));
}

/// Malformed fields and patterns are refused before matching without mutating state, and no
/// project means `Unavailable`.
#[test]
fn malformed_filters_and_missing_projects_are_refused() {
    let schema = crate::command(FIND_GROUP_CANDIDATES).unwrap().to_json();
    let field_schema = &schema["params"]["properties"]["field"];
    assert_eq!(field_schema["type"], "string");
    assert_eq!(field_schema["minLength"], 1);
    assert_eq!(field_schema["maxLength"], MAX_FIELD_NAME_CHARS);
    assert!(field_schema["pattern"].as_str().unwrap().ends_with("(?![\\s\\S])"));
    let pattern_schema = &schema["params"]["properties"]["pattern"];
    assert_eq!(pattern_schema["type"], "string");
    assert_eq!(pattern_schema["minLength"], 1);
    assert_eq!(pattern_schema["maxLength"], crate::glob::MAX_PATTERN_CHARS);
    assert_eq!(pattern_schema["pattern"], "^[^\\u0000-\\u001f\\u007f-\\u009f]+(?![\\s\\S])");

    let (mut s, _) = parts(1, false);
    let before = s.snapshot().unwrap();
    let before_state = (s.revision(), s.undo.len(), s.redo.len());
    for params in [
        json!({}),
        json!({"field":"Rating"}),
        json!({"pattern":"HV"}),
        json!({"field":"","pattern":"HV"}),
        json!({"field":" Rating","pattern":"HV"}),
        json!({"field":"Rating ","pattern":"HV"}),
        json!({"field":"Rating\n","pattern":"HV"}),
        json!({"field":"Rat\ning","pattern":"HV"}),
        json!({"field":"x".repeat(65),"pattern":"HV"}),
        json!({"field":"é".repeat(65),"pattern":"HV"}),
        json!({"field":"Rating","pattern":""}),
        json!({"field":"Rating","pattern":"H\u{7}"}),
        json!({"field":"Rating","pattern":"x".repeat(201)}),
        json!({"field":"Rating","pattern":"é".repeat(201)}),
        json!({"field":7,"pattern":"HV"}),
        json!({"field":"Rating","pattern":"HV","selectors":[]}),
    ] {
        assert!(matches!(s.execute(FIND_GROUP_CANDIDATES, &params), Err(InvalidParams(_))), "{params}");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()), "{params}");
        assert_eq!((s.revision(), s.undo.len(), s.redo.len()), before_state, "{params}");
    }
    for (field, pattern) in [("x".repeat(64), "x".repeat(200)), ("é".repeat(64), "é".repeat(200))] {
        let reply = s.execute(FIND_GROUP_CANDIDATES, &json!({"field":field,"pattern":pattern})).unwrap();
        assert_eq!(reply["candidates"], json!([]));
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!((s.revision(), s.undo.len(), s.redo.len()), before_state);
    }
    let mut empty = Session::default();
    assert!(matches!(
        empty.execute(FIND_GROUP_CANDIDATES, &json!({"field":"Rating","pattern":"*"})),
        Err(crate::CommandError::Unavailable(ref msg)) if msg == "no project is open"
    ));
    assert!(empty.project().is_none());
    assert_eq!(empty.revision(), 0);
}

/// Edge cases: empty field values, literal whitespace in patterns, Unicode single-char `?`,
/// non-matching built-in Reference/Value, rejected duplicate field names and deleted parts.
#[test]
fn field_filter_edge_cases_and_deleted_parts() {
    let (mut s, p) = parts(3, false);
    set_fields(&mut s, &p[0], &[("Note", ""), ("Resistance", "10Ω"), ("Space", " HV ")]);
    set_fields(&mut s, &p[1], &[("Note", "ok"), ("Resistance", "100Ω"), ("Space", "HV")]);
    // A case-folded duplicate cannot reach the preview: the field edit itself must refuse it.
    set_fields(&mut s, &p[2], &[("Tag", "alpha")]);
    {
        let project = s.project().unwrap();
        let symbol = project.symbols().iter().find(|sym| sym.component_id() == p[2]).unwrap().id();
        let part = project.components().find(|part| part.id() == p[2]).unwrap();
        let (reference, value, mut metadata) = (part.reference().to_owned(), part.value().to_owned(), part.metadata.clone());
        metadata
            .fields
            .insert(crate::schematic::fields::new_id().unwrap(), crate::schematic::fields::Field { name: "tag".into(), value: "beta".into() });
        let before = s.snapshot().unwrap();
        let state = (s.revision(), s.undo.len(), s.redo.len());
        refuse(
            &mut s,
            crate::SET_SYMBOL_FIELDS,
            json!({"symbol":symbol,"reference":reference,"value":value,"metadata":metadata}),
            InvalidParams,
            "field names must be unique",
        );
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!((s.revision(), s.undo.len(), s.redo.len()), state);
    }

    // Empty field value matches `*`, not `?`.
    let star = s.execute(FIND_GROUP_CANDIDATES, &json!({"field":"Note","pattern":"*"})).unwrap();
    assert_eq!(
        star["candidates"],
        json!([
            {"part_instance":p[0],"value":"","groups":[]},
            {"part_instance":p[1],"value":"ok","groups":[]},
        ])
    );
    let qmark = s.execute(FIND_GROUP_CANDIDATES, &json!({"field":"Note","pattern":"?"})).unwrap();
    assert_eq!(qmark["candidates"], json!([]));

    // `?` matches one Unicode scalar value (`Ω`).
    let ohm = s.execute(FIND_GROUP_CANDIDATES, &json!({"field":"Resistance","pattern":"10?"})).unwrap();
    assert_eq!(ohm["candidates"], json!([{"part_instance":p[0],"value":"10Ω","groups":[]}]));

    // Leading/trailing whitespace in pattern is literal.
    let space = s.execute(FIND_GROUP_CANDIDATES, &json!({"field":"Space","pattern":" HV "})).unwrap();
    assert_eq!(space["candidates"], json!([{"part_instance":p[0],"value":" HV ","groups":[]}]));

    // Built-in reference/value are not optional fields.
    assert_eq!(s.execute(FIND_GROUP_CANDIDATES, &json!({"field":"Reference","pattern":"*"})).unwrap()["candidates"], json!([]));
    assert_eq!(s.execute(FIND_GROUP_CANDIDATES, &json!({"field":"Value","pattern":"*"})).unwrap()["candidates"], json!([]));

    let tag = s.execute(FIND_GROUP_CANDIDATES, &json!({"field":"Tag","pattern":"*"})).unwrap();
    assert_eq!(tag["candidates"], json!([{"part_instance":p[2],"value":"alpha","groups":[]}]));

    // Deleting a part instance removes it from subsequent candidate previews.
    let sym0 = s.project().unwrap().symbols().iter().find(|sym| sym.component_id() == p[0]).unwrap().id();
    apply(&mut s, crate::DELETE_SYMBOL, json!({"symbol":sym0}));
    let after_delete = s.execute(FIND_GROUP_CANDIDATES, &json!({"field":"Note","pattern":"*"})).unwrap();
    assert_eq!(after_delete["candidates"], json!([{"part_instance":p[1],"value":"ok","groups":[]}]));
}

/// The ordinary command refuses dense membership as a whole. A narrower pattern still
/// returns every group, without creating history or changing the saved snapshot.
#[test]
fn dense_field_preview_refuses_without_partial_memberships() {
    let (mut s, parts) = parts(27, false);
    let groups: Vec<_> = (0..MAX_GROUPS).map(|idx| create(&mut s, &format!("Group {idx}"))).collect();
    for (idx, part) in parts.iter().enumerate() {
        set_fields(&mut s, part, &[("Rating", if idx == 0 { "HV" } else { "LV" })]);
        apply(&mut s, SET_GROUPS, json!({"part_instance":part,"groups":groups}));
    }
    let before = s.snapshot().unwrap();
    let history = (s.revision(), s.undo.len(), s.redo.len());
    let err = s.execute(FIND_GROUP_CANDIDATES, &json!({"field":"Rating","pattern":"*"})).unwrap_err();
    assert!(matches!(err, CapExceeded(ref message) if message.contains("narrower")), "{err}");
    let fits = s.execute(FIND_GROUP_CANDIDATES, &json!({"field":"Rating","pattern":"LV"})).unwrap();
    let mut ordered = groups;
    ordered.sort();
    let expected: Vec<_> = parts[1..].iter().map(|part| json!({"part_instance":part,"value":"LV","groups":ordered})).collect();
    assert_eq!(fits["candidates"], Value::Array(expected));
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!((s.revision(), s.undo.len(), s.redo.len()), history);
}

/// A full project can query the last standard field, then exhaust the exact worst-case
/// input budget with 64 maximum-width names and one maximum-width value on every part.
#[test]
fn sparse_field_previews_cover_the_full_project() {
    use crate::schematic::fields::{Field, Metadata, STANDARD};

    let mut s = maximum_parts(false);
    let mut project = s.snapshot().unwrap();
    let mut metadata = Metadata::default();
    for (key, name) in STANDARD {
        metadata.fields.insert(key.into(), Field { name: name.into(), value: "ABC-12345678900".into() });
    }
    metadata.validate().unwrap();
    let parts = Arc::make_mut(&mut Arc::make_mut(&mut project).components);
    assert_eq!(parts.len(), crate::schematic::MAX_SYMBOLS);
    for part in parts.values_mut() {
        part.metadata = metadata.clone();
    }
    let last = parts.values_mut().next_back().unwrap();
    last.metadata.fields.get_mut("manufacturer_part_number").unwrap().value = "XYZ-12345678900".into();
    let id = last.id();
    s.open_snapshot(project);
    let sparse = json!({"field":"Manufacturer part number","pattern":"XYZ*"});
    let result = s.execute(FIND_GROUP_CANDIDATES, &sparse).unwrap();
    assert_eq!(result["candidates"], json!([{"part_instance":id,"value":"XYZ-12345678900","groups":[]}]));

    metadata.fields.clear();
    for i in 1..=64 {
        let name = char::from_u32(0x1f600 + i).unwrap().to_string().repeat(64);
        let value = if i == 64 { "😀".repeat(2048) } else { String::new() };
        metadata.fields.insert(Uuid::from_u128(u128::from(i)).to_string(), Field { name, value });
    }
    metadata.validate().unwrap();
    let mut project = s.snapshot().unwrap();
    for part in Arc::make_mut(&mut Arc::make_mut(&mut project).components).values_mut() {
        part.metadata = metadata.clone();
    }
    s.open_snapshot(project);
    let field = &metadata.fields.values().next_back().unwrap().name;
    let none = json!({"field":field,"pattern":"*x"});
    assert_eq!(s.execute(FIND_GROUP_CANDIDATES, &none).unwrap()["candidates"], json!([]));
}

/// A prefix selects one hundred of a thousand rows; an alternating-star pattern at the length
/// limit consumes the full shared suffix on every row and returns the complete selection.
#[test]
fn field_filter_preview_scales_on_thousand_parts() {
    let (mut s, p) = parts(1_000, false);
    let grp = create(&mut s, "High voltage");
    let suffix = "a".repeat(crate::glob::MAX_PATTERN_CHARS / 2);
    for (idx, part_id) in p.iter().enumerate() {
        set_fields(&mut s, part_id, &[("Rating", &format!("HV_{idx:04}{suffix}"))]);
        if idx % 10 == 0 {
            apply(&mut s, SET_GROUPS, json!({"part_instance":part_id,"groups":[grp]}));
        }
    }
    let before = s.snapshot().unwrap();
    let rev = s.revision();
    let prefix = s.execute(FIND_GROUP_CANDIDATES, &json!({"field":"Rating","pattern":"HV_05*"})).unwrap();
    let rows = prefix["candidates"].as_array().unwrap();
    assert_eq!(rows.len(), 100);
    assert_eq!(rows[0]["value"], json!(format!("HV_0500{suffix}")));
    assert_eq!(rows[0]["groups"], json!([grp]));
    assert_eq!(rows[99]["value"], json!(format!("HV_0599{suffix}")));
    assert_eq!(rows[99]["groups"], json!([]));

    let pattern = "*a".repeat(suffix.len());
    let all = s.execute(FIND_GROUP_CANDIDATES, &json!({"field":"Rating","pattern":pattern})).unwrap();
    let ids: Vec<_> = all["candidates"].as_array().unwrap().iter().map(|row| row["part_instance"].as_str().unwrap()).collect();
    assert_eq!(ids, p);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), rev);
}
