use super::*;

fn shared(value: i64) -> Value {
    json!({"name":"Isolation","values":{"clearance_nm":value,"min_track_width_nm":250_000}})
}

fn add_set(session: &mut Session) -> Uuid {
    edit(session, CREATE, json!({"definition":shared(300_000)})).unwrap();
    let listed = session.execute(INSPECT, &json!({})).unwrap();
    serde_json::from_value(listed["sets"][0]["id"].clone()).unwrap()
}

fn reference(set: Uuid, scope: Value) -> Value {
    json!({"name":"Spacing","kind":"clearance_nm","scope":scope,"rule_set":set,"priority":1,"enabled":{"live":true,"full":true}})
}

/// Editing one named set changes both matrix cells and the unary rule that borrow from it, as one
/// undo step that advances only the set's revision. Undo, redo and reopening keep the values and
/// their sources, pair lookup is symmetric, and a board cell can lower an inherited value but not
/// a `clearance_to` minimum.
#[test]
fn one_set_edit_updates_two_cells_and_a_unary_scope_with_one_undo() {
    let mut s = board_fixture();
    let board = s.project().unwrap().board_target().unwrap();
    let a = class(&mut s, "A");
    let b = class(&mut s, "B");
    let c = class(&mut s, "C");
    let set = add_set(&mut s);
    let ab = create(&mut s, reference(set, json!({"class_pair":[b,a]})));
    let ac = create(&mut s, reference(set, json!({"class_pair":[a,c]})));
    let query = json!({"resolve":{"board":board.board,"kind":"clearance_nm","mode":"live"}});
    assert!(s.execute(INSPECT, &query).unwrap()["winner"].is_null());
    let unary = create(&mut s, reference(set, json!({"boards":[board.board]})));
    let check = |s: &mut Session, value: i64, revision: u32| {
        let result = s.execute(INSPECT, &query).unwrap();
        assert_eq!(result["winner"]["id"], json!(unary));
        assert_eq!(result["winner"]["value_nm"], value);
        assert_eq!(result["rule_set"]["name"], "Isolation");
        assert_eq!(result["level"], "board");
        let pair = s.execute(crate::net_classes::RESOLVE, &json!({"classes":[a],"other_classes":[b]})).unwrap();
        assert_eq!(pair["resolution"]["cells"][0]["rule"]["id"], json!(ab));
        assert_eq!(pair["resolution"]["cells"][0]["rule_set"]["id"], json!(set));
        assert_eq!(pair["resolution"]["clearance_nm"], value);
        let project = s.project().unwrap();
        for (other, id) in [(b, ab), (c, ac)] {
            let pair = project.resolve_class_clearance(&[a], &[other], Some(board)).unwrap();
            assert_eq!(pair, project.resolve_class_clearance(&[other], &[a], Some(board)).unwrap());
            assert_eq!(pair.clearance_nm, value);
            assert_eq!(pair.cells.len(), 1);
            let cell = &pair.cells[0];
            assert_eq!((cell.rule.id, cell.rule.revision, cell.value_nm), (id, 1, value));
            let source = cell.rule_set.as_ref().unwrap();
            assert_eq!((source.id, source.revision, source.name.as_str()), (set, revision, "Isolation"));
        }
        assert!(project.resolve_class_clearance(&[b], &[c], None).unwrap().cells.is_empty());
        assert_eq!(project.resolve_class_clearance(&[a, b], &[a, b], None).unwrap().cells.len(), 1);
    };
    check(&mut s, 300_000, 1);
    let before = s.revision();
    edit(&mut s, UPDATE, json!({"rule":set,"definition":shared(500_000)})).unwrap();
    assert_eq!(s.revision(), before + 1);
    check(&mut s, 500_000, 2);
    s.apply("edit.undo", &json!({})).unwrap();
    check(&mut s, 300_000, 1);
    s.apply("edit.redo", &json!({})).unwrap();
    check(&mut s, 500_000, 2);
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&encode_documents(s.snapshot().unwrap()).unwrap()).unwrap());
    check(&mut reopened, 500_000, 2);
    assert_eq!(reopen(&s), rules(&s));

    // A more specific cell can lower its inherited value but not a separate hard minimum.
    let local = create(&mut s, definition("Local", "clearance_nm", json!({"class_pair":[a,b],"boards":[board.board]}), 350_000));
    let project = s.project().unwrap();
    let pair = project.resolve_class_clearance(&[a], &[b], Some(board)).unwrap();
    assert_eq!(pair.cells[0].rule.id, local);
    assert_eq!(pair.clearance_nm, 350_000);
    assert_eq!(project.resolve_class_clearance(&[a], &[b], None).unwrap().clearance_nm, 500_000);
    assert_eq!(project.resolve_class_clearance(&[a], &[c], Some(board)).unwrap().clearance_nm, 500_000);
    assert_eq!(project.rule_sets()[0].values[&Property::ClearanceNm], 500_000);
    edit(&mut s, crate::net_classes::UPDATE, json!({"class":a,"name":"A","rules":{},"clearance_to":{(b.to_string()):600_000}})).unwrap();
    let pair = s.project().unwrap().resolve_class_clearance(&[a], &[b], Some(board)).unwrap();
    assert_eq!(pair.clearance_nm, 600_000);
    assert_eq!(pair.cells[0].value_nm, 350_000);
}

/// A definition needs exactly one valid value source and a valid scope, and a set or class in use
/// cannot be removed, nor can a set drop a borrowed dimension. Refused edits leave the project
/// unchanged, and opening a saved record with the same kinds of fault fails.
#[test]
fn reject_dangling_or_ambiguous_sources_before_publication_and_on_open() {
    let mut s = board_fixture();
    let a = class(&mut s, "A");
    let b = class(&mut s, "B");
    let set = add_set(&mut s);
    let cell = create(&mut s, reference(set, json!({"class_pair":[a,b]})));
    let before = s.snapshot().unwrap();
    let fields = &draft_schema()["properties"]["values"]["properties"];
    for kind in Property::ALL {
        assert_eq!(fields.get(kind.as_str()).is_some(), RULE_KINDS.contains(&kind));
        if !RULE_KINDS.contains(&kind) {
            let invalid = json!({"name":"Unsupported","values":{(kind.as_str()):kind.range().1}});
            assert!(edit(&mut s, CREATE, json!({"definition":invalid})).is_err(), "{kind:?}");
        }
    }
    let mut both = reference(set, json!({}));
    both["value_nm"] = json!(1);
    let mut disabled = reference(set, json!({"class_pair":[a,b]}));
    disabled["enabled"]["live"] = json!(false);
    for invalid in [
        both,
        disabled,
        shared(-1),
        json!({"name":"Empty","values":{}}),
        reference(set, json!({"class_pair":[a,a]})),
        reference(set, json!({"class_pair":[a,b],"net_classes":[a]})),
        reference(set, json!({"class_pair":[a,Uuid::from_u128(1)]})),
        reference(cell, json!({})),
    ] {
        assert!(edit(&mut s, CREATE, json!({"definition":invalid})).is_err(), "{invalid}");
    }
    assert!(edit(&mut s, REMOVE, json!({"rule":set})).is_err());
    assert!(edit(&mut s, UPDATE, json!({"rule":set,"definition":{"name":"Changed","values":{"min_track_width_nm":250_000}}})).is_err());
    assert!(edit(&mut s, crate::net_classes::REMOVE, json!({"class":b})).is_err());
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    let mut docs = encode_documents(before).unwrap();
    let entry: Value = serde_json::from_slice(&docs[ENTRY_POINT]).unwrap();
    for (path, value) in [
        ("/rules/0/rule_set", json!(cell)),
        ("/sets/0/id", json!(cell)),
        ("/sets/0/revision", json!(0)),
        ("/sets/0/values/clearance_nm", json!(-1)),
        ("/format", json!(FORMAT)),
        ("/sets", Value::Null),
    ] {
        let mut bad = entry.clone();
        *bad["design_rules"].pointer_mut(path).unwrap() = value;
        docs.insert(ENTRY_POINT.into(), serde_json::to_vec(&bad).unwrap());
        assert!(decode_documents(&docs).is_err(), "{path}");
    }
    edit(&mut s, REMOVE, json!({"rule":cell})).unwrap();
    assert!(reopen(&s).is_empty());
    edit(&mut s, REMOVE, json!({"rule":set})).unwrap();
    assert!(s.project().unwrap().rule_sets().is_empty());
}

/// Each catalog selects the oldest vocabulary that expresses it. A set, a set reference or a
/// class-pair cell needs the set vocabulary even beside a net scope, only that vocabulary
/// writes `sets`, and decoding refuses a label that understates or overstates the content.
#[test]
fn catalogs_select_the_oldest_vocabulary_that_expresses_them() {
    let inline = project_rule(1);
    let mut net_rule = Rule::clone(&project_rule(2));
    net_rule.scope.nets = Some(vec![Uuid::from_u128(9)]);
    let mut cell = Rule::clone(&project_rule(3));
    cell.scope.class_pair = Some([Uuid::from_u128(7), Uuid::from_u128(8)]);
    let mut borrowing = Rule::clone(&project_rule(4));
    borrowing.value_nm = None;
    borrowing.rule_set = Some(Uuid::from_u128(5));
    let set = Arc::new(RuleSet { id: Uuid::from_u128(5), revision: 1, name: "Isolation".into(), values: [(Property::ClearanceNm, 300_000)].into() });
    let catalog = |rules: Vec<Rule>, sets: Vec<Arc<RuleSet>>| Catalog { rules: rules.into_iter().map(Arc::new).collect(), sets };
    let round_trip = |catalog: &Catalog| -> String {
        let text = encode(catalog).unwrap();
        let record: Record = serde_json::from_str(&text).unwrap();
        assert_eq!(record.format, catalog.format());
        assert_eq!(record.sets.is_some(), catalog.format() == SET_FORMAT, "{text}");
        assert_eq!(&decode(record).unwrap(), catalog);
        text
    };
    let refuse = |text: String| decode(serde_json::from_str(&text).unwrap()).unwrap_err();

    let unary = catalog(vec![Rule::clone(&inline)], Vec::new());
    assert_eq!(content_format(&unary.rules), FORMAT);
    assert_eq!(unary.format(), FORMAT);
    let unary_text = round_trip(&unary);
    let netted = catalog(vec![Rule::clone(&inline), net_rule.clone()], Vec::new());
    assert_eq!(content_format(&netted.rules), NET_FORMAT);
    assert_eq!(netted.format(), NET_FORMAT);
    let netted_text = round_trip(&netted);
    assert_eq!(content_format(&[Arc::new(cell.clone())]), SET_FORMAT);
    let mut net_reference = borrowing.clone();
    net_reference.scope.nets.clone_from(&net_rule.scope.nets);
    assert_eq!(content_format(&[Arc::new(net_reference)]), SET_FORMAT);
    // A preceding net rule must not hide a later reference, even without the catalog's sets.
    assert_eq!(content_format(&[Arc::new(net_rule.clone()), Arc::new(borrowing.clone())]), SET_FORMAT);
    for (rules, sets) in [
        (Vec::new(), vec![set.clone()]),
        (vec![Rule::clone(&inline), cell.clone()], Vec::new()),
        (vec![Rule::clone(&inline), net_rule.clone(), cell.clone()], Vec::new()),
        (vec![net_rule.clone(), borrowing.clone()], vec![set.clone()]),
        (vec![Rule::clone(&inline)], vec![set.clone()]),
    ] {
        let shared = catalog(rules, sets);
        assert_eq!(shared.format(), SET_FORMAT);
        let text = round_trip(&shared);
        assert!(text.contains(",\"sets\":["), "{text}");
        // A `sets` array under an earlier label is refused as an unknown record shape.
        assert!(!refuse(text.replace(SET_FORMAT, NET_FORMAT)).is_empty());
        assert!(!refuse(text.replace(SET_FORMAT, FORMAT)).is_empty());
    }

    // A cell without the `sets` array under an earlier label names the vocabulary it needs.
    let cell_text = round_trip(&catalog(vec![Rule::clone(&inline), cell], Vec::new()));
    let understated = cell_text.replace(SET_FORMAT, NET_FORMAT).replace(",\"sets\":[]", "");
    assert!(refuse(understated).contains(SET_FORMAT));
    // The set vocabulary with an empty `sets` array but no cell or reference overstates the content.
    for (text, earlier) in [(unary_text, FORMAT), (netted_text, NET_FORMAT)] {
        let overstated = text.replace(earlier, SET_FORMAT).replacen("\n  ]}", "\n  ],\"sets\":[]}", 1);
        assert!(refuse(overstated).contains(SET_FORMAT));
    }
}

/// Equal-specificity, equal-priority matrix cells tighten to the strictest clearance instead of
/// letting UUID order pick a looser rule; UUID order breaks ties only among equal clearances.
#[test]
fn equal_rank_matrix_cells_tighten_minimum_clearance_before_uuid_tie_break() {
    let mut s = board_fixture();
    let board = s.project().unwrap().board_target().unwrap();
    let a = class(&mut s, "A");
    let b = class(&mut s, "B");
    let set = add_set(&mut s);
    let pair_scope = json!({"class_pair":[a,b]});
    let inline = |name: &str, scope: Value, value_nm: i64, priority: u32| json!({"name":name,"kind":"clearance_nm","scope":scope,"value_nm":value_nm,"priority":priority,"enabled":{"live":true,"full":true}});

    // Order two equal-priority project cells by UUID and give the higher UUID the stricter value.
    let first = create(&mut s, inline("First", pair_scope.clone(), 250_000, 1));
    let second = create(&mut s, inline("Second", pair_scope.clone(), 250_000, 1));
    let (low, high) = if first < second { (first, second) } else { (second, first) };
    edit(&mut s, UPDATE, json!({"rule":low,"definition":inline("Looser", pair_scope.clone(), 250_000, 1)})).unwrap();
    edit(&mut s, UPDATE, json!({"rule":high,"definition":inline("Stricter", pair_scope.clone(), 450_000, 1)})).unwrap();

    let resolved = s.project().unwrap().resolve_class_clearance(&[a], &[b], Some(board)).unwrap();
    assert_eq!(resolved.clearance_nm, 450_000);
    assert_eq!(resolved.cells.len(), 1);
    assert_eq!((resolved.cells[0].rule.id, resolved.cells[0].value_nm), (high, 450_000));

    // A higher-UUID named-set cell with a stricter value also beats a looser lower-UUID inline cell.
    edit(&mut s, UPDATE, json!({"rule":high,"definition":reference(set, pair_scope.clone())})).unwrap();
    let resolved = s.project().unwrap().resolve_class_clearance(&[a], &[b], Some(board)).unwrap();
    assert_eq!(resolved.clearance_nm, 300_000);
    assert_eq!((resolved.cells[0].rule.id, resolved.cells[0].value_nm), (high, 300_000));
    assert_eq!(resolved.cells[0].rule_set.as_ref().unwrap().id, set);

    // When effective clearances match at equal specificity and priority, lowest UUID breaks the tie.
    edit(&mut s, UPDATE, json!({"rule":set,"definition":shared(250_000)})).unwrap();
    let resolved = s.project().unwrap().resolve_class_clearance(&[a], &[b], Some(board)).unwrap();
    assert_eq!(resolved.clearance_nm, 250_000);
    assert_eq!((resolved.cells[0].rule.id, resolved.cells[0].value_nm), (low, 250_000));
    assert!(resolved.cells[0].rule_set.is_none());

    // Higher priority still outranks a stricter lower-priority cell at the same specificity.
    edit(&mut s, UPDATE, json!({"rule":set,"definition":shared(500_000)})).unwrap();
    edit(&mut s, UPDATE, json!({"rule":low,"definition":inline("Higher priority", pair_scope, 220_000, 2)})).unwrap();
    let resolved = s.project().unwrap().resolve_class_clearance(&[a], &[b], Some(board)).unwrap();
    assert_eq!(resolved.clearance_nm, 220_000);
    assert_eq!((resolved.cells[0].rule.id, resolved.cells[0].value_nm), (low, 220_000));

    // Board-specific equal-priority cells also tighten to the stricter clearance before UUID order.
    let board_scope = json!({"class_pair":[a,b],"boards":[board.board]});
    let b1 = create(&mut s, inline("Board A", board_scope.clone(), 260_000, 0));
    let b2 = create(&mut s, inline("Board B", board_scope.clone(), 260_000, 0));
    let (board_low, board_high) = if b1 < b2 { (b1, b2) } else { (b2, b1) };
    edit(&mut s, UPDATE, json!({"rule":board_low,"definition":inline("Board looser", board_scope.clone(), 260_000, 0)})).unwrap();
    edit(&mut s, UPDATE, json!({"rule":board_high,"definition":inline("Board stricter", board_scope, 380_000, 0)})).unwrap();
    let resolved = s.project().unwrap().resolve_class_clearance(&[a], &[b], Some(board)).unwrap();
    assert_eq!(resolved.clearance_nm, 380_000);
    assert_eq!((resolved.cells[0].rule.id, resolved.cells[0].value_nm), (board_high, 380_000));
}
