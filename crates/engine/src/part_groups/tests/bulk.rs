//! Bulk membership requests use the same stable addresses and atomic history as single edits.
use super::*;

/// Boardless and board-owned projects share membership semantics. Empty sets clear only their
/// addressed instance; unchanged sets remain shared and all-no-op requests add no history.
#[test]
fn bulk_part_group_sets_preview_apply_and_undo_atomically() {
    for (board, compact) in [(false, false), (false, true), (true, false), (true, true)] {
        let (mut s, addresses) = parts(3, board);
        let a = create(&mut s, "Power");
        let b = create(&mut s, "Control");
        apply(&mut s, SET_GROUPS, json!({"part_instance":addresses[0],"groups":[a]}));
        apply(&mut s, SET_GROUPS, json!({"part_instance":addresses[1],"groups":[a,b]}));
        apply(&mut s, SET_GROUPS, json!({"part_instance":addresses[2],"groups":[b]}));
        if compact {
            let mut project = (*s.snapshot().unwrap()).clone();
            project.prefer_compact_part_groups = true;
            s.open_snapshot(Arc::new(project));
        }
        let entries = json!([
            {"part_instance": addresses[0], "groups": [a, b]},
            {"part_instance": addresses[1], "groups": []},
            {"part_instance": addresses[2], "groups": [b]},
        ]);
        let before = s.snapshot().unwrap();
        let bytes = encode_documents(before.clone()).unwrap();
        let entry = document(&bytes, ENTRY_POINT);
        assert_eq!(entry["format"], crate::persistence::CURRENT_PROJECT_FORMAT);
        let home = if board {
            assert!(entry.get("schematic_instances").is_none());
            let path = before.instances_document_path().unwrap();
            let instances = document(&bytes, &path);
            assert_eq!(instances["format"], crate::persistence::CURRENT_INSTANCES_FORMAT);
            instances
        } else {
            entry["schematic_instances"].clone()
        };
        let (present, absent) = if compact {
            ("compact_part_group_memberships", "part_group_memberships")
        } else {
            ("part_group_memberships", "compact_part_group_memberships")
        };
        assert!(home.get(present).is_some());
        assert!(home.get(absent).is_none());
        let revision = s.revision();
        let undo = s.undo.len();
        let preview = s.execute(SET_GROUPS_BULK, &json!({"part_instances":entries,"expected_revision":revision,"dry_run":true})).unwrap();
        assert_eq!(preview["assignments"][0]["before"], json!([a]));
        assert_eq!(preview["assignments"][1]["after"], json!([]));
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!(s.undo.len(), undo);
        apply(&mut s, SET_GROUPS_BULK, json!({"part_instances":entries}));
        assert_eq!(s.revision(), revision + 1);
        assert_eq!(s.undo.len(), undo + 1);
        let after = s.snapshot().unwrap();
        let untouched = part_instance_key(&addresses[2]).unwrap();
        assert!(Arc::ptr_eq(
            before.part_group_memberships.shared_set(untouched).unwrap(),
            after.part_group_memberships.shared_set(untouched).unwrap()
        ));
        assert!(after.groups_of_part_instance(part_instance_key(&addresses[1]).unwrap()).next().is_none());
        let saved = round_trip(&s);
        apply(&mut s, "edit.undo", json!({}));
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
        apply(&mut s, "edit.redo", json!({}));
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
        let revision = s.revision();
        apply(&mut s, SET_GROUPS_BULK, json!({"part_instances":entries}));
        assert_eq!(s.revision(), revision);
        assert!(Arc::ptr_eq(&after, &s.snapshot().unwrap()));
        let history = (s.undo.len(), s.redo.len());
        let bad = json!([
            {"part_instance":addresses[0],"groups":[]},
            {"part_instance":"component-999999","groups":[a]},
            {"part_instance":addresses[1],"groups":[Uuid::from_u128(1)]},
            {"part_instance":"component-9223372036854775808","groups":[a]},
        ]);
        let error = refuse(&mut s, SET_GROUPS_BULK, json!({"part_instances":bad}), InvalidParams, "Group assignments refused");
        assert!(
            !error.contains("Target 0")
                && error.contains("Target 1")
                && error.contains("Unknown part instance")
                && error.contains("Target 2")
                && error.contains("Unknown part group")
                && error.contains("Target 3")
                && error.contains("Invalid part-instance address"),
            "{error}"
        );
        assert!(Arc::ptr_eq(&after, &s.snapshot().unwrap()));
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
        assert_eq!((s.revision(), s.undo.len(), s.redo.len()), (revision, history.0, history.1));
        let shape = "complete part_instance/groups entries";
        for (params, reason) in [
            (
                json!({"part_instances":[{"part_instance":addresses[0],"groups":[a]},{"part_instance":addresses[0],"groups":[b]}]}),
                "Duplicate part-instance assignment",
            ),
            (json!({"part_instances":entries,"part_instance":addresses[0],"groups":[a]}), "has no parameter"),
            (json!({"part_instances":entries,"part_instance":addresses[0]}), "has no parameter `part_instance`"),
            (json!({"part_instances":[]}), shape),
            (json!({"part_instances":null}), shape),
            (json!({"part_instances":[{"part_instance":addresses[0]}]}), shape),
            (json!({"part_instances":[{"part_instance":addresses[0],"groups":[a,a]}]}), "unique non-nil"),
            (json!({"part_instances":[{"part_instance":addresses[0],"groups":[Uuid::nil()]}]}), "unique non-nil"),
            (json!({"part_instances":[{"part_instance":addresses[0],"groups":[a],"extra":true}]}), shape),
        ] {
            let mut params = params;
            params["expected_revision"] = json!(revision);
            let error = s.apply(SET_GROUPS_BULK, &params).unwrap_err();
            assert!(matches!(&error,crate::CommandError::InvalidParams(message) if message.contains(reason)), "{params}: {error}");
            assert!(Arc::ptr_eq(&after, &s.snapshot().unwrap()));
            assert_eq!(s.revision(), revision);
        }
        let error = s.apply(SET_GROUPS_BULK, &json!({"part_instances":entries,"expected_revision":revision-1})).unwrap_err();
        assert!(matches!(error, crate::CommandError::StaleRevision { current } if current == revision));
    }
}

/// One bounded edit assigns 1,000 command-placed parts and restores the native bytes in one Undo.
#[test]
fn bulk_thousand_placed_parts_have_exact_memberships_and_history() {
    const COUNT: usize = 1000;
    let (mut s, _) = parts(0, false);
    let spacing = 12 * crate::schematic::GRID_NM;
    for index in 0..COUNT {
        apply(&mut s, crate::PLACE_RESISTOR, json!({"x_nm":(index % 40) as i64*spacing,"y_nm":(index / 40) as i64*spacing}));
        if index % 40 == 39 {
            s.open_snapshot(s.snapshot().unwrap());
        }
    }
    let a = create(&mut s, "Signal");
    let b = create(&mut s, "Power");
    let before = round_trip(&s);
    let source = decode_documents(&before).unwrap();
    assert!(source.part_group_memberships().is_empty());
    let addresses: Vec<_> = source.part_instance_addresses().collect();
    assert_eq!(addresses.len(), COUNT);
    let expected: BTreeSet<_> =
        addresses.iter().enumerate().map(|(i, address)| (part_instance_key(address).unwrap(), if i % 2 == 0 { a } else { b })).collect();
    let entries: Vec<_> = addresses
        .iter()
        .zip(expected.iter())
        .map(|(address, &(key, group))| {
            assert_eq!(part_instance_key(address), Some(key));
            json!({"part_instance":address,"groups":[group]})
        })
        .collect();
    s.open_snapshot(source);
    let revision = s.revision();
    apply(&mut s, SET_GROUPS_BULK, json!({"part_instances":entries}));
    assert_eq!((s.revision(), s.undo.len(), s.redo.len()), (revision + 1, 1, 0));
    let memberships = s.project().unwrap().part_group_memberships();
    assert_eq!(memberships.len(), COUNT);
    assert_eq!(memberships.iter().map(|m| (m.part_instance, m.group)).collect::<BTreeSet<_>>(), expected);
    let after = round_trip(&s);
    apply(&mut s, "edit.undo", json!({}));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    apply(&mut s, "edit.redo", json!({}));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);
}

/// The request bound matches the project instance bound without requiring a giant authored
/// fixture. Discovery publishes the bulk bound and preserves the original single form.
#[test]
fn bulk_part_group_bounds_match_discovery() {
    let entry = json!({"part_instance":"component-1","groups":[]});
    let entries = vec![entry.clone(); crate::part_groups::bulk::MAX_TARGETS];
    assert!(crate::part_groups::parse_assignments(&json!(entries)).is_ok());
    let mut too_many = entries;
    too_many.push(entry);
    let error = crate::part_groups::parse_assignments(&json!(too_many)).unwrap_err();
    assert!(matches!(error,crate::CommandError::InvalidParams(message) if message.contains("1–4096 part instances")));
    let schema = crate::command(SET_GROUPS_BULK).unwrap().to_json();
    assert_eq!(schema["params"]["properties"]["part_instances"]["maxItems"], 4096);
    assert_eq!(schema["params"]["required"], json!(["expected_revision", "part_instances"]));
    let single = crate::command(SET_GROUPS).unwrap().to_json();
    assert_eq!(single["params"]["required"], json!(["expected_revision", "part_instance", "groups"]));
    assert!(single["params"]["properties"].get("part_instances").is_none());
    let set_schema = &schema["params"]["properties"]["part_instances"]["items"]["properties"]["groups"];
    assert_eq!(set_schema["maxItems"], 256);
    let (mut s, addresses) = parts(1, false);
    let address = &addresses[0];
    let entry = json!({"part_instance":address,"groups":[]});
    let ids: Vec<_> = (1..=257).map(Uuid::from_u128).collect();
    assert!(crate::net_classes::parse_set(&json!(ids[..256])).is_ok());
    assert!(matches!(
        crate::net_classes::parse_set(&json!(ids)),
        Err(crate::CommandError::InvalidParams(message)) if message.contains("catalog limit")
    ));
    assert!(part_instance_key("component-9223372036854775807").is_some());
    assert!(part_instance_key("component-9223372036854775808").is_none());
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    for (mut params, accepted) in [
        (entry.clone(), true),
        (json!({"part_instances":[entry]}), true),
        (json!({"part_instances":[entry],"part_instance":null}), false),
        (json!({"part_instances":[entry],"groups":[]}), false),
        (json!({"part_instance":address}), false),
        (json!({"groups":[]}), false),
        (json!({"part_instances":null}), false),
        (json!({"part_instance":null,"groups":[]}), false),
        (json!({"part_instances":[{"part_instance":address,"groups":null}]}), false),
        (json!({"part_instances":[{"part_instance":address,"groups":ids}]}), false),
        (json!({"part_instances":[{"part_instance":"component-9223372036854775808","groups":[]}]}), false),
    ] {
        params["expected_revision"] = json!(revision);
        let id = if params.get("part_instances").is_some() { SET_GROUPS_BULK } else { SET_GROUPS };
        let result = s.apply(id, &params);
        assert_eq!(result.is_ok(), accepted, "{params}: {result:?}");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!(s.revision(), revision);
    }
}

/// Read-only sessions refuse bulk part-group edits and job preparation before touching targets;
/// canceled background jobs leave snapshot, revision, Undo and Redo untouched.
#[test]
fn bulk_part_group_jobs_respect_read_only_scope_and_cancellation() {
    use std::sync::atomic::AtomicBool;
    let (mut s, addresses) = parts(2, false);
    let group = create(&mut s, "Power");
    let undo = s.snapshot().unwrap();
    apply(&mut s, "project.rename", json!({"name":"Before"}));
    let before = s.snapshot().unwrap();
    apply(&mut s, "project.rename", json!({"name":"Redo survives"}));
    let redo = s.snapshot().unwrap();
    apply(&mut s, "edit.undo", json!({}));
    let revision = s.revision();
    let params = json!({"expected_revision":revision,"part_instances":[{"part_instance":addresses[0],"groups":[group]}]});
    let preview_params = json!({"expected_revision":revision,"dry_run":true,"part_instances":[{"part_instance":addresses[0],"groups":[group]}]});

    let mut reader = Session::with_scope(crate::SessionScope::ReadOnly);
    reader.open_snapshot(before.clone());
    for refused in [
        reader.apply(SET_GROUPS_BULK, &params).map(|_| ()),
        reader.execute(SET_GROUPS_BULK, &preview_params).map(|_| ()),
        reader.prepare_part_group_bulk(&params).map(|_| ()),
        reader.prepare_part_group_bulk(&preview_params).map(|_| ()),
    ] {
        assert!(matches!(refused, Err(crate::CommandError::OutOfScope { command: SET_GROUPS_BULK })), "{refused:?}");
    }

    let canceled = s.prepare_part_group_bulk(&params).unwrap().run_cancellable(&AtomicBool::new(true)).unwrap();
    assert!(canceled.is_none());
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    apply(&mut s, "edit.redo", json!({}));
    assert!(Arc::ptr_eq(&redo, &s.snapshot().unwrap()));
    apply(&mut s, "edit.undo", json!({}));
    apply(&mut s, "edit.undo", json!({}));
    assert!(Arc::ptr_eq(&undo, &s.snapshot().unwrap()));
    apply(&mut s, "edit.redo", json!({}));

    let fresh = json!({"expected_revision":s.revision(),"part_instances":[{"part_instance":addresses[0],"groups":[group]}]});
    let job = s.prepare_part_group_bulk(&fresh).unwrap();
    let prepared = std::thread::spawn(move || job.finish()).join().unwrap().unwrap();
    assert!(prepared.is_effectful());
    assert!(s.commit_part_group_bulk(prepared).unwrap().is_none());
    let key = part_instance_key(&addresses[0]).unwrap();
    assert_eq!(s.project().unwrap().part_group_memberships().groups_of(key), &[group]);
    apply(&mut s, "edit.undo", json!({}));
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}
