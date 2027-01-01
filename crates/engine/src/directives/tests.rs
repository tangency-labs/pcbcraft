use super::*;
use crate::{
    net_classes, net_labels,
    persistence::{ENTRY_POINT, decode_documents, decode_packed, encode_documents, encode_packed},
};
use serde_json::{Value, json};

/// Apply `command` against `s` at its current revision, panicking on refusal.
fn edit(s: &mut Session, command: &str, mut args: Value) {
    args["expected_revision"] = json!(s.revision());
    s.apply(command, &args).unwrap();
}

/// Build a schematic-only project with three named active nets (`D_P`, `D_N`, `GND`), one net
/// class (`Fast`), and a valid directive exercising all four entry kinds against those identities.
fn fixture() -> (Session, Directive, Uuid) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":false})).unwrap();
    for (x, name) in [(0, "D_P"), (25_400_000, "D_N"), (50_800_000, "GND")] {
        edit(&mut s, net_labels::ADD, json!({"name":name,"style":"local","x_nm":x,"y_nm":0}));
    }
    edit(&mut s, net_classes::CREATE, json!({"name":"Fast","rules":{}}));
    let p = s.project().unwrap();
    let class = p.net_classes().definitions[0].id;
    let net = |i: usize| p.net_registry.records.iter().find(|r| r.primary.object == p.net_labels()[i].id).unwrap().id;
    let directive = Directive {
        id: Uuid::from_u128(42),
        net: net(0),
        topology_changed: false,
        entries: vec![
            Entry::Rule { property: Property::ClearanceNm, value_nm: 150_000, priority: 5 },
            Entry::Class { class },
            Entry::Pair { negative: net(1), name: "D".into(), gap_nm: 200_000 },
            Entry::Reference { net: net(2) },
        ],
    };
    (s, directive, class)
}

/// Replace `s`'s schematic directives through the typed session API at the open project's revision.
fn set(s: &mut Session, list: Vec<Directive>) -> Result<(), CommandError> {
    s.set_schematic_directives(s.project().unwrap().id(), s.revision(), list)
}

/// Verify loose-folder and packed round trips, format `/89`, current-format detection and
/// `Session::inspect` output for a single directive.
fn round_trip(s: &Session, directive: &Directive) {
    let snapshot = s.snapshot().unwrap();
    let documents = encode_documents(snapshot.clone()).unwrap();
    assert_eq!(crate::persistence::document_format(&documents[ENTRY_POINT]).as_deref(), Some("pcbcraft-project/89"));
    let reopened = decode_documents(&documents).unwrap();
    assert!(crate::persistence::has_current_write_formats(&documents, &reopened));
    assert_eq!(reopened.schematic_directives(), std::slice::from_ref(directive));
    assert_eq!(encode_documents(reopened).unwrap(), documents);
    let packed = encode_packed(snapshot).unwrap();
    assert_eq!(decode_packed(&packed).unwrap().project.schematic_directives(), std::slice::from_ref(directive));
    assert_eq!(s.inspect()["project"]["schematic_directives"], json!([directive]));
}

/// Directives are undoable requests stored under project/89 without creating board rules or pairs,
/// block referenced class removal, follow net identity across rename and board creation, flag
/// review when a target is retired, and restore prior bytes when cleared.
#[test]
fn intent_is_undoable_and_follows_identity_not_spelling_or_registry_storage() {
    let (mut s, d, class) = fixture();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let rev = s.revision();
    set(&mut s, vec![d.clone()]).unwrap();
    set(&mut s, vec![d.clone()]).unwrap();
    assert_eq!(s.revision(), rev + 1);
    assert!(s.project().unwrap().design_rules().is_empty());
    assert!(s.project().unwrap().net_registry.pairs.is_empty());
    round_trip(&s, &d);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    s.apply("edit.redo", &Value::Null).unwrap();
    let error = s.apply(net_classes::REMOVE, &json!({"class":class,"expected_revision":s.revision()})).unwrap_err();
    assert!(error.to_string().contains(&d.id.to_string()));
    let label = s.project().unwrap().net_labels()[0].object_id();
    edit(&mut s, net_labels::SET, json!({"id":label,"name":"Renamed","style":"local","x_nm":0,"y_nm":0}));
    edit(&mut s, crate::board::identity::CREATE_BOARD, json!({}));
    assert!(!d.has_inactive_target(s.project().unwrap()));
    round_trip(&s, &d);
    edit(&mut s, net_labels::DELETE, json!({"id":label}));
    edit(&mut s, net_labels::ADD, json!({"name":"Renamed","style":"local","x_nm":0,"y_nm":0}));
    assert_eq!(s.inspect()["project"]["directives_needing_review"], json!([d.id]));
    round_trip(&s, &d);
    set(&mut s, vec![]).unwrap();
    let cleared = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(crate::persistence::document_format(&cleared[ENTRY_POINT]).as_deref(), Some("pcbcraft-project/68"));
    assert!(set(&mut s, vec![d]).is_err());
}

/// Read-only sessions, stale revisions, foreign project IDs, unsupported rule properties,
/// duplicate IDs and malformed entry lists are refused atomically with no snapshot or revision change.
#[test]
fn invalid_or_stale_edits_are_atomic_and_read_only_cannot_write() {
    let (mut s, d, _) = fixture();
    let before = s.snapshot().unwrap();
    let rev = s.revision();
    let mut read = Session::with_scope(crate::SessionScope::ReadOnly);
    read.open_snapshot(before.clone());
    assert!(matches!(set(&mut read, vec![d.clone()]), Err(CommandError::OutOfScope { .. })));
    assert!(s.set_schematic_directives(before.id(), rev - 1, vec![d.clone()]).is_err());
    assert!(s.set_schematic_directives(Uuid::nil(), rev, vec![d.clone()]).is_err());
    // Typed callers must not publish a net-class-only property the native decoder rejects.
    let mut unsupported = d.clone();
    unsupported.entries = vec![Entry::Rule { property: Property::MinPlatedDrillNm, value_nm: 150_000, priority: 0 }];
    assert!(set(&mut s, vec![unsupported]).is_err());
    assert!(set(&mut s, vec![d.clone(), d.clone()]).is_err());
    for entries in
        [vec![], vec![Entry::Reference { net: d.net }], vec![Entry::Class { class: Uuid::nil() }], vec![d.entries[0].clone(); MAX_ENTRIES + 1]]
    {
        assert!(set(&mut s, vec![Directive { entries, ..d.clone() }]).is_err());
    }
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(rev, s.revision());
}

/// The command boundary enforces read-only and revision authority and flags disagreements with
/// existing differential pairs or net-class bindings across reopen until reconciled.
#[test]
fn command_checks_authority_and_reports_registry_disagreements_after_reopen() {
    let (mut s, d, class) = fixture();
    let project = s.project().unwrap().id();
    let scope = s.project().unwrap().net_scope();
    let params = json!({"expected_revision":s.revision(),"project":project,"directives":[d]});
    let mut read = Session::with_scope(crate::SessionScope::ReadOnly);
    read.open_snapshot(s.snapshot().unwrap());
    assert!(matches!(read.apply(SET, &params), Err(CommandError::OutOfScope { .. })));
    s.execute(SET, &params).unwrap();
    assert!(matches!(s.apply(SET, &params), Err(CommandError::StaleRevision { .. })));
    assert_eq!(s.inspect()["project"]["directives_needing_review"], json!([]));
    let negative = &params["directives"][0]["entries"][2]["negative"];
    let pair = crate::nets::new_pair_id().unwrap();
    edit(&mut s, crate::nets::CREATE_PAIR, json!({"pair":pair,"positive":d.net,"negative":negative,"name":"Other"}));
    assert_eq!(s.inspect()["project"]["directives_needing_review"], json!([d.id]));
    let reopened = decode_documents(&encode_documents(s.snapshot().unwrap()).unwrap()).unwrap();
    assert!(reopened.schematic_directives()[0].needs_review(&reopened));
    edit(&mut s, crate::nets::UPDATE_PAIR, json!({"pair":pair,"positive":d.net,"negative":negative,"name":"D"}));
    assert!(!d.needs_review(s.project().unwrap()));
    edit(&mut s, net_classes::CREATE, json!({"name":"Slow","rules":{}}));
    let other = s.project().unwrap().net_classes().definitions.iter().find(|c| c.id != class).unwrap().id;
    let target = json!({"kind":"persistent","project":project,"scope":scope,"net":d.net});
    edit(&mut s, crate::nets::SET_CLASSES, json!({"target":target,"classes":[other]}));
    assert_eq!(s.inspect()["project"]["directives_needing_review"], json!([d.id]));
    edit(&mut s, crate::nets::SET_CLASSES, json!({"target":target,"classes":[class]}));
    assert!(!d.needs_review(s.project().unwrap()));
    round_trip(&s, &d);
}

/// Native decoding rejects null, empty, duplicate, nil-UUID, invalid-property, out-of-range,
/// self-referencing, unknown-field, wrong-format, and omitted-in-89 `schematic_directives` records.
#[test]
fn malformed_or_dangling_native_records_are_refused() {
    let (mut s, d, _) = fixture();
    set(&mut s, vec![d.clone()]).unwrap();
    let mut docs = encode_documents(s.snapshot().unwrap()).unwrap();
    let stored: Value = serde_json::from_slice(&docs[ENTRY_POINT]).unwrap();
    assert_eq!(stored["format"], "pcbcraft-project/89");
    for earlier in ["pcbcraft-project/68", "pcbcraft-project/79", "pcbcraft-project/86", "pcbcraft-project/87", "pcbcraft-project/88"] {
        let mut wrong_format = stored.clone();
        wrong_format["format"] = json!(earlier);
        docs.insert(ENTRY_POINT.into(), serde_json::to_vec(&wrong_format).unwrap());
        let err = decode_documents(&docs).unwrap_err();
        assert!(err.contains("schematic_directives not allowed"), "{earlier}: {err}");
    }
    let mut missing = stored.clone();
    missing.as_object_mut().unwrap().remove("schematic_directives");
    docs.insert(ENTRY_POINT.into(), serde_json::to_vec(&missing).unwrap());
    let err = decode_documents(&docs).unwrap_err();
    assert!(err.contains("requires schematic_directives"), "{err}");

    for (path, value) in [
        ("", Value::Null),
        ("", json!([])),
        ("", json!([d, d])),
        ("/0/id", json!(Uuid::nil())),
        ("/0/net", json!(Uuid::nil())),
        ("/0/entries/0/property", json!({"clearance_nm":null})),
        ("/0/entries/0/value_nm", json!(-1)),
        ("/0/entries/1/class", json!(Uuid::nil())),
        ("/0/entries/2/negative", json!(d.net)),
        ("/0/entries/2/gap_nm", json!(0)),
        ("/0/entries/3/net", json!(d.net)),
        ("/0/entries/3", json!({"kind":"reference","net":d.net,"verified":true})),
    ] {
        let mut bad = stored.clone();
        *bad["schematic_directives"].pointer_mut(path).unwrap() = value;
        docs.insert(ENTRY_POINT.into(), serde_json::to_vec(&bad).unwrap());
        assert!(decode_documents(&docs).is_err(), "{path}: {bad}");
    }
}

/// Disposable geometry checks leave schematic directives out of their encoding, so a net the
/// temporary registry lacks refuses nothing, but they still count the directives' saved bytes
/// alongside design rules: a candidate whose entries would overflow `project.json` is refused
/// before publication, as the full encoding refuses it.
#[test]
fn geometry_checks_count_saved_directive_bytes_against_the_document_limits() {
    use crate::{
        persistence::{MAX_DOCUMENT_BYTES, design_rules_entry, schematic_directives_entry},
        schematic::{GRID_NM, fields::Field},
    };
    let (mut authored, directive, _) = fixture();
    let without = encode_documents(authored.snapshot().unwrap()).unwrap()[ENTRY_POINT].len();
    set(&mut authored, vec![directive.clone()]).unwrap();
    let with = encode_documents(authored.snapshot().unwrap()).unwrap()[ENTRY_POINT].len();
    let directive_bytes = schematic_directives_entry(std::slice::from_ref(&directive)).unwrap().len();
    assert_eq!(with - without, directive_bytes);
    assert_eq!(schematic_directives_entry(&[]).unwrap(), "");

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    let spacing = 12 * GRID_NM;
    for index in 0..MAX_DOCUMENT_BYTES.div_ceil(64 * 2048) {
        edit(&mut session, crate::PLACE_RESISTOR, json!({"x_nm":(index % 64) as i64 * spacing,"y_nm":(index / 64) as i64 * spacing}));
    }
    let mut base = Project::clone(session.project().unwrap());
    base.prepare_no_connect_metadata().unwrap();
    for part in Arc::make_mut(&mut base.components).values_mut() {
        for index in 1..=64 {
            part.metadata.fields.insert(Uuid::from_u128(index).to_string(), Field { name: format!("Padding {index}"), value: String::new() });
        }
    }
    let base_len = encode_documents(Arc::new(base.clone())).unwrap()[ENTRY_POINT].len();
    let pad = |project: &mut Project, target: usize| {
        let mut remaining = target.checked_sub(base_len).expect("project already exceeds target");
        for part in Arc::make_mut(&mut project.components).values_mut() {
            for field in part.metadata.fields.values_mut() {
                let count = remaining.min(2048);
                field.value = "x".repeat(count);
                remaining -= count;
            }
        }
        assert_eq!(remaining, 0);
    };
    let add_one_byte = |project: &mut Project| {
        Arc::make_mut(&mut project.components)
            .values_mut()
            .flat_map(|part| part.metadata.fields.values_mut())
            .find(|field| field.value.len() < 2048)
            .unwrap()
            .value
            .push('x');
    };
    let rule = Arc::new(design_rules::Rule::from_draft(
        Uuid::from_u128(1),
        1,
        design_rules::Draft {
            name: "Project clearance".into(),
            kind: Property::ClearanceNm,
            scope: design_rules::Scope::default(),
            value_nm: Some(100_000),
            rule_set: None,
            priority: 0,
            enabled: design_rules::Enabled { live: true, full: true },
        },
    ));
    let mut rules = design_rules::Catalog::default();
    rules.replace_rules(vec![rule]);
    let rule_bytes = design_rules_entry(&rules).unwrap().len();
    assert!(directive_bytes > 1 && rule_bytes > 1);

    // Directives alone count against MAX_DOCUMENT_BYTES: exact fit passes, +1 byte is refused.
    let mut solo = base.clone();
    pad(&mut solo, MAX_DOCUMENT_BYTES - directive_bytes);
    assert_eq!(encode_documents(Arc::new(solo.clone())).unwrap()[ENTRY_POINT].len(), MAX_DOCUMENT_BYTES - directive_bytes);
    solo.schematic_directives = Arc::new(vec![directive.clone()]);
    assert!(crate::clipboard::validate_candidate(solo.clone()).is_ok());
    add_one_byte(&mut solo);
    let error = crate::clipboard::validate_candidate(solo).unwrap_err();
    assert!(matches!(&error, CommandError::InvalidParams(message) if crate::limits::reports_document_overflow(message)), "{error:?}");

    // Directives and design rules sum together against MAX_DOCUMENT_BYTES.
    let mut combined = base;
    pad(&mut combined, MAX_DOCUMENT_BYTES - rule_bytes - directive_bytes);
    combined.design_rules = Arc::new(rules);
    combined.schematic_directives = Arc::new(vec![directive]);
    assert!(crate::clipboard::validate_candidate(combined.clone()).is_ok());
    add_one_byte(&mut combined);
    let error = crate::clipboard::validate_candidate(combined).unwrap_err();
    assert!(matches!(&error, CommandError::InvalidParams(message) if crate::limits::reports_document_overflow(message)), "{error:?}");
}

/// Every record that selects an earlier project format stays optional in project/89: a Simulation
/// setup, review comments, class drill limits, schematic matching groups, sizing targets and
/// BOM-only parts all round-trip beside directives, omitted-entry byte accounting covers dependent
/// `"comments": true` and `"simulation_setup": true` flags, and clearing directives restores the
/// exact earlier bytes.
#[test]
fn directives_keep_the_records_of_earlier_project_formats_and_account_for_flag_deltas() {
    use crate::persistence::{omitted_entry_bytes, omitted_instances_bytes, project_owns_comments, project_owns_simulation_setup};
    let (mut session, directive, class) = fixture();
    let second = match &directive.entries[2] {
        Entry::Pair { negative, .. } => *negative,
        _ => panic!("expected pair entry"),
    };
    let check = |session: &mut Session, format: &str, comments: bool, setup: bool| {
        let before = encode_documents(session.snapshot().unwrap()).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&before[ENTRY_POINT]).unwrap()["format"], format);
        set(session, vec![directive.clone()]).unwrap();
        let saved = encode_documents(session.snapshot().unwrap()).unwrap();
        let project = session.snapshot().unwrap();
        let mut stripped = (*project).clone();
        stripped.net_registry = Arc::default();
        stripped.schematic_directives = Arc::default();
        Arc::make_mut(&mut stripped.board).matching_groups = Arc::default();
        let entry_bytes = omitted_entry_bytes(&project, &stripped).unwrap();
        let registry_bytes = omitted_instances_bytes(&project, &stripped).unwrap();
        let stripped_docs = encode_documents(Arc::new(stripped)).unwrap();
        assert_eq!(entry_bytes + registry_bytes, saved[ENTRY_POINT].len() - stripped_docs[ENTRY_POINT].len(), "{format}");
        let entry: Value = serde_json::from_slice(&saved[ENTRY_POINT]).unwrap();
        assert_eq!(entry["format"], "pcbcraft-project/89");
        assert_eq!(entry["comments"], if comments { json!(true) } else { Value::Null });
        assert_eq!(entry["simulation_setup"], if setup { json!(true) } else { Value::Null });
        assert_eq!(project_owns_comments(&saved[ENTRY_POINT]), comments);
        assert_eq!(project_owns_simulation_setup(&saved[ENTRY_POINT]), setup);
        let reopened = decode_documents(&saved).unwrap();
        assert!(crate::persistence::has_current_write_formats(&saved, &reopened));
        assert_eq!(encode_documents(reopened).unwrap(), saved);
        set(session, vec![]).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    };

    check(&mut session, "pcbcraft-project/68", false, false);
    let sheet = session.project().unwrap().sheet_target();
    edit(&mut session, crate::simulation_setup::SET_SETUP, json!({"sheet":sheet.id(),"configuration":{"playback_speed":2.0}}));
    check(&mut session, "pcbcraft-project/74", false, true);
    let comment = json!({"expected_revision":session.revision(),"at":{"x_nm":0,"y_nm":0},"text":"Check directive","author":"Ada"});
    session.execute(crate::review_comments::ADD, &comment).unwrap();
    check(&mut session, "pcbcraft-project/79", true, true);
    edit(&mut session, net_classes::CREATE, json!({"name":"Power","rules":{"min_plated_drill_nm":300_000}}));
    check(&mut session, "pcbcraft-project/84", true, true);
    let member = |net: Uuid| json!({"kind":"net","net":net});
    let group = json!({
        "expected_revision":session.revision(), "name":"Pair",
        "members":[member(directive.net), member(second)], "reference":member(directive.net),
        "tolerance":{"kind":"relative_to_reference","length_nm":1_000_000},
    });
    session.execute(crate::board::matching_groups::CREATE, &group).unwrap();
    check(&mut session, "pcbcraft-project/85", true, true);
    let target = json!({"kind":"net_class","project":session.project().unwrap().id(),"class":class});
    edit(
        &mut session,
        crate::nets::intent::SET,
        json!({"version":1,"target":target,"intent":{"maximum_continuous_current":{"value":"2","unit":"A"}}}),
    );
    check(&mut session, "pcbcraft-project/86", true, true);
    edit(&mut session, crate::PLACE_RESISTOR, json!({"x_nm":0,"y_nm":25_400_000}));
    let component = session.project().unwrap().components().next().unwrap().id();
    edit(&mut session, crate::part_instances::SET_FIELDS, json!({"edits":[{"component":component,"bom_parts":[{"value":"M3 screw","quantity":2}]}]}));
    check(&mut session, "pcbcraft-project/88", true, true);
}

/// A topology edit (such as `schematic.cut` or `schematic.delete_wire`) whose net reconciliation
/// flips `topology_changed` to `true` on a retained directive must check the reconciled snapshot
/// against native document limits before publishing, refusing overflow atomically while allowing
/// an exact fit that saves and reopens cleanly.
#[test]
fn topology_edit_that_flags_directive_review_checks_storage_limits_before_publication() {
    check_split_storage_limits(true, false);
}

/// Without a board, the split grows the registry inside `project.json` even when the directive
/// already needs review and its serialized size does not change.
#[test]
fn split_of_already_flagged_net_checks_embedded_registry_before_publication() {
    check_split_storage_limits(false, true);
}

/// Split a promoted four-pin chain. Measure the actual growth before padding the project to
/// check atomic refusal for cut and delete-wire, and exact-fit save/reopen for cut.
fn check_split_storage_limits(create_board: bool, topology_changed: bool) {
    use crate::{
        persistence::MAX_DOCUMENT_BYTES,
        schematic::{GRID_NM, fields::Field},
    };
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":create_board})).unwrap();
    let mut pins = Vec::new();
    for index in 0..4 {
        edit(&mut session, crate::PLACE_RESISTOR, json!({"x_nm":index as i64 * 25_400_000,"y_nm":0}));
        pins.push(json!({"symbol":session.project().unwrap().symbols().last().unwrap().id(),"terminal":"1"}));
    }
    edit(&mut session, crate::CONNECT_PINS, json!({"from":pins[0],"to":pins[1]}));
    edit(&mut session, crate::CONNECT_PINS, json!({"from":pins[1],"to":pins[2]}));
    let middle = session.project().unwrap().wires().last().unwrap().id();
    edit(&mut session, crate::CONNECT_PINS, json!({"from":pins[2],"to":pins[3]}));
    edit(&mut session, crate::nets::PROMOTE, json!({"anchor":pins[0]}));
    let net = session.project().unwrap().net_registry.records[0].id;
    let directive = Directive {
        id: Uuid::from_u128(42),
        net,
        topology_changed,
        entries: vec![Entry::Rule { property: Property::ClearanceNm, value_nm: 150_000, priority: 1 }],
    };
    set(&mut session, vec![directive]).unwrap();

    let spacing = 12 * GRID_NM;
    for index in 0..MAX_DOCUMENT_BYTES.div_ceil(64 * 2048) {
        edit(&mut session, crate::PLACE_RESISTOR, json!({"x_nm":(index % 64) as i64 * spacing,"y_nm":(index / 64 + 1) as i64 * spacing}));
    }
    let mut base = Project::clone(session.project().unwrap());
    base.prepare_no_connect_metadata().unwrap();
    for part in Arc::make_mut(&mut base.components).values_mut().skip(4) {
        for index in 1..=64 {
            part.metadata.fields.insert(Uuid::from_u128(index).to_string(), Field { name: format!("Padding {index}"), value: String::new() });
        }
    }
    let base_len = encode_documents(Arc::new(base.clone())).unwrap()[ENTRY_POINT].len();
    let cut = |s: &mut Session| {
        let params = json!({"items":{"symbols":[],"wires":[middle]},"expected_revision":s.revision()});
        s.execute(crate::clipboard::CUT, &params)
    };
    let mut probe = Session::default();
    probe.open_snapshot(Arc::new(base.clone()));
    cut(&mut probe).unwrap();
    let split = probe.snapshot().unwrap();
    assert_eq!(split.net_registry.records.len(), base.net_registry.records.len() + 1);
    if topology_changed {
        assert_eq!(split.schematic_directives(), base.schematic_directives());
    }
    let growth = encode_documents(split).unwrap()[ENTRY_POINT].len() - base_len;
    assert!(growth > 1);

    let pad = |target: usize| {
        let mut project = base.clone();
        let mut remaining = target.checked_sub(base_len).expect("project already exceeds target");
        for part in Arc::make_mut(&mut project.components).values_mut().skip(4) {
            for field in part.metadata.fields.values_mut() {
                let count = remaining.min(2048);
                field.value = "x".repeat(count);
                remaining -= count;
            }
        }
        assert_eq!(remaining, 0);
        assert_eq!(encode_documents(Arc::new(project.clone())).unwrap()[ENTRY_POINT].len(), target);
        project
    };

    // The old registry and directives fit, but the reconciled project would overflow.
    let mut over_session = Session::default();
    let over = Arc::new(pad(MAX_DOCUMENT_BYTES - 1));
    over_session.open_snapshot(over.clone());
    let rev = over_session.revision();
    let cut_err = cut(&mut over_session).unwrap_err();
    assert!(matches!(&cut_err, CommandError::InvalidParams(msg) if crate::limits::reports_document_overflow(msg)), "{cut_err:?}");
    assert!(Arc::ptr_eq(&over, &over_session.snapshot().unwrap()));
    assert_eq!(over_session.revision(), rev);
    let del_err = over_session.apply(crate::DELETE_WIRE, &json!({"wire":middle,"expected_revision":rev})).unwrap_err();
    assert!(matches!(&del_err, CommandError::InvalidParams(msg) if crate::limits::reports_document_overflow(msg)), "{del_err:?}");
    assert!(Arc::ptr_eq(&over, &over_session.snapshot().unwrap()));
    assert_eq!(over_session.revision(), rev);

    // Exact headroom for the reconciled project succeeds and saves cleanly.
    let mut fit_session = Session::default();
    fit_session.open_snapshot(Arc::new(pad(MAX_DOCUMENT_BYTES - growth)));
    cut(&mut fit_session).unwrap();
    assert!(fit_session.project().unwrap().schematic_directives()[0].topology_changed);
    let saved = encode_documents(fit_session.snapshot().unwrap()).unwrap();
    assert_eq!(saved[ENTRY_POINT].len(), MAX_DOCUMENT_BYTES);
    let reopened = decode_documents(&saved).unwrap();
    assert!(reopened.schematic_directives()[0].topology_changed);
    assert_eq!(reopened.net_registry.records.len(), base.net_registry.records.len() + 1);
}

/// In a schematic-only project, directives, the net registry and net classes share `project.json`.
/// Direct `electrical_intent.set` edits (including dry runs) must preflight the shared native
/// document size limit when directives are present, refusing overflow atomically while allowing an
/// exact fit that saves and reopens cleanly.
#[test]
fn direct_net_intent_edit_checks_shared_document_limits_when_directives_present() {
    use crate::{
        nets::{NetAddress, intent},
        persistence::MAX_DOCUMENT_BYTES,
        schematic::{GRID_NM, fields::Field},
    };
    let (mut session, directive, class) = fixture();
    set(&mut session, vec![directive.clone()]).unwrap();

    let spacing = 12 * GRID_NM;
    for index in 0..MAX_DOCUMENT_BYTES.div_ceil(64 * 2048) {
        edit(&mut session, crate::PLACE_RESISTOR, json!({"x_nm":(index % 64) as i64 * spacing,"y_nm":(index / 64 + 1) as i64 * spacing}));
    }
    let mut base = Project::clone(session.project().unwrap());
    base.prepare_no_connect_metadata().unwrap();
    for part in Arc::make_mut(&mut base.components).values_mut() {
        for index in 1..=64 {
            part.metadata.fields.insert(Uuid::from_u128(index).to_string(), Field { name: format!("Padding {index}"), value: String::new() });
        }
    }
    let base_arc = Arc::new(base.clone());
    let base_len = encode_documents(base_arc).unwrap()[ENTRY_POINT].len();

    let pad = |target: usize| {
        let mut project = base.clone();
        let mut remaining = target.checked_sub(base_len).expect("project already exceeds target");
        for part in Arc::make_mut(&mut project.components).values_mut() {
            for field in part.metadata.fields.values_mut() {
                let count = remaining.min(2048);
                field.value = "x".repeat(count);
                remaining -= count;
            }
        }
        assert_eq!(remaining, 0);
        let project = Arc::new(project);
        assert_eq!(encode_documents(project.clone()).unwrap()[ENTRY_POINT].len(), target);
        project
    };

    let address = NetAddress { project: base.id(), scope: base.net_scope(), net: directive.net };
    let net_target = json!({"kind":"net","address":address});
    let class_target = json!({"kind":"net_class","project":base.id(),"class":class});
    let values = json!({"working_voltage":{"magnitude":{"value":"24","unit":"V"},"basis":"dc","reference":{"kind":"earth"}}});

    for target in [net_target, class_target] {
        let params =
            |s: &Session, dry_run: bool| json!({"version":1,"expected_revision":s.revision(),"target":target,"intent":values,"dry_run":dry_run});

        let mut probe = Session::default();
        probe.open_snapshot(Arc::new(base.clone()));
        let probe_params = params(&probe, false);
        probe.apply(intent::SET, &probe_params).unwrap();
        let growth = encode_documents(probe.snapshot().unwrap()).unwrap()[ENTRY_POINT].len() - base_len;
        assert!(growth > 1);

        // Overflow is refused on both dry-run and real writes without touching snapshot, revision or history.
        let mut over_session = Session::default();
        let over = pad(MAX_DOCUMENT_BYTES - 1);
        over_session.open_snapshot(over.clone());
        let rev = over_session.revision();
        let undo = over_session.undo.len();
        for dry_run in [true, false] {
            let err = over_session.apply(intent::SET, &params(&over_session, dry_run)).unwrap_err();
            assert!(matches!(&err, CommandError::InvalidParams(msg) if crate::limits::reports_document_overflow(msg)), "{err:?}");
            assert!(Arc::ptr_eq(&over, &over_session.snapshot().unwrap()));
            assert_eq!(over_session.revision(), rev);
            assert_eq!(over_session.undo.len(), undo);
        }

        // Exact headroom passes dry run without publishing, then publishes, saves and reopens cleanly.
        let mut fit_session = Session::default();
        let fit = pad(MAX_DOCUMENT_BYTES - growth);
        fit_session.open_snapshot(fit.clone());
        let rev = fit_session.revision();
        assert_eq!(fit_session.apply(intent::SET, &params(&fit_session, true)).unwrap(), rev);
        assert!(Arc::ptr_eq(&fit, &fit_session.snapshot().unwrap()));
        assert_eq!(fit_session.apply(intent::SET, &params(&fit_session, false)).unwrap(), rev + 1);
        let saved = encode_documents(fit_session.snapshot().unwrap()).unwrap();
        assert_eq!(saved[ENTRY_POINT].len(), MAX_DOCUMENT_BYTES);
        let reopened = decode_documents(&saved).unwrap();
        assert_eq!(reopened.schematic_directives(), std::slice::from_ref(&directive));
        assert_eq!(reopened.inspect_electrical_intent(&target).unwrap()["intent"], values);
    }
}
