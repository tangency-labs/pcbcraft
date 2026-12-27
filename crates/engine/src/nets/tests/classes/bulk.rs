//! Bulk edits retain the single-target identity, origin and no-op rules.
use super::*;

/// A thousand independently named nets are authored through the shared label/sheet commands.
/// The bound is per sheet, so four sheets hold 250 labels each without bypassing validation.
fn thousand_nets() -> Session {
    let mut s = Session::default();
    apply(&mut s, "project.new", json!({"create_board":false}));
    for i in 1..4 {
        apply(&mut s, crate::sheets::CREATE_SHEET, json!({"name":format!("Bank {i}")}));
    }
    let sheets: Vec<_> = s.project().unwrap().sheets().map(|sheet| sheet.target).collect();
    for (bank, sheet) in sheets.into_iter().enumerate() {
        for index in 0..250 {
            apply(
                &mut s,
                crate::net_labels::ADD,
                json!({"sheet":sheet.id(),"name":format!("SIGNAL_{bank}_{index}"),"style":"local","x_nm":index*2_540_000_i64,"y_nm":0}),
            );
        }
    }
    assert_eq!(s.project().unwrap().net_registry.records.len(), 1000);
    s
}

/// One command changes a thousand explicit sets; one undo restores all saved memberships and
/// origins byte for byte. Generated numbers do not move, and one bad target refuses all entries.
#[test]
fn bulk_thousand_net_assignments_are_one_revision_and_one_exact_undo() {
    let mut s = thousand_nets();
    let old = class(&mut s, "Signal", json!({}));
    let pwr = class(&mut s, "PWR", json!({}));
    let ids: Vec<_> = s.project().unwrap().net_registry.records.iter().map(|record| record.id).collect();
    for id in &ids[..3] {
        let target = address(&s, *id);
        apply(&mut s, SET_CLASSES, json!({"target":target,"classes":[old]}));
    }
    let entries: Vec<_> =
        ids.iter().enumerate().map(|(i, id)| json!({"target":address(&s,*id),"classes":if i<3 {vec![old,pwr]} else {vec![pwr]}})).collect();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    // Reopen the command-authored fixture so setup's capped history does not hide a new step.
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&before).unwrap());
    s = reopened;
    let numbers: Vec<_> = s.project().unwrap().net_registry.records.iter().map(|record| (record.id, record.generated_number)).collect();
    let revision = s.revision();
    let undo = s.undo.len();
    let started = std::time::Instant::now();
    apply(&mut s, SET_CLASSES_BULK, json!({"targets":entries}));
    eprintln!("1000 net complete-set assignments: {:?}", started.elapsed());
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(s.undo.len(), undo + 1);
    assert_eq!(s.project().unwrap().net_registry.records.iter().map(|record| (record.id, record.generated_number)).collect::<Vec<_>>(), numbers);
    for (index, &id) in ids.iter().enumerate() {
        let mut expected = vec![ClassBinding { class: pwr, origin: id }];
        if index < 3 {
            expected.push(ClassBinding { class: old, origin: id });
        }
        expected.sort();
        assert_eq!(bindings(&s, id), expected, "bindings for {id}");
    }
    let after = encode_documents(s.snapshot().unwrap()).unwrap();
    let mut singles = Session::default();
    singles.open_snapshot(decode_documents(&before).unwrap());
    let started = std::time::Instant::now();
    for entry in &entries {
        apply(&mut singles, SET_CLASSES, entry.clone());
    }
    eprintln!("1000 single-target assignments on the same fixture: {:?}", started.elapsed());
    assert_eq!(encode_documents(singles.snapshot().unwrap()).unwrap(), after);
    drop(singles);
    apply(&mut s, "edit.undo", json!({}));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    apply(&mut s, "edit.redo", json!({}));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);
    let snapshot = s.snapshot().unwrap();
    let revision = s.revision();
    apply(&mut s, SET_CLASSES_BULK, json!({"targets":entries}));
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
    let mut invalid = entries.clone();
    // Every valid entry must actually change, so partial application cannot pass unnoticed.
    for entry in &mut invalid {
        entry["classes"] = json!([old]);
    }
    invalid[500]["target"]["net"] = json!(Uuid::from_u128(777));
    let undo = s.undo.len();
    let error = s.apply(SET_CLASSES_BULK, &json!({"expected_revision":s.revision(),"targets":invalid})).unwrap_err();
    assert!(matches!(&error, crate::CommandError::InvalidParams(_)));
    let error = error.to_string();
    assert!(error.contains("Target 500") && error.contains("Unknown or foreign scoped net identity"), "{error}");
    assert_eq!(s.undo.len(), undo);
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);
    round_trip(&s);
}

/// Inherited explicit origins survive a changed bulk set. Preview, duplicate aliases, retired
/// targets, foreign addresses and multiple invalid targets cannot publish a partial candidate.
#[test]
fn bulk_origins_preview_and_refusals_share_single_target_semantics() {
    let (mut s, pins) = circuit(4, false);
    connect(&mut s, &pins[0], &pins[1]);
    let middle = connect(&mut s, &pins[1], &pins[2]);
    connect(&mut s, &pins[2], &pins[3]);
    let a = class(&mut s, "Signal", json!({}));
    let b = class(&mut s, "PWR", json!({}));
    let ancestor = assign(&mut s, &pins[0], &[a]);
    apply(&mut s, crate::DELETE_WIRE, json!({"wire":middle}));
    let child = id_for(&s, &pins[2]);
    assert_ne!(ancestor, child);
    let original = bindings(&s, child);
    assert_eq!(original, vec![ClassBinding { class: a, origin: ancestor }]);
    let entries = json!([{"target":address(&s,child),"classes":[a,b]},{"target":address(&s,ancestor),"classes":[a]}]);
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let undo = s.undo.len();
    let preview = s.execute(SET_CLASSES_BULK, &json!({"targets":entries,"dry_run":true,"expected_revision":revision})).unwrap();
    assert_eq!(preview["assignments"][0]["before"], json!(original));
    assert_eq!(preview["assignments"][0]["after"].as_array().unwrap().len(), 2);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(s.undo.len(), undo);
    apply(&mut s, SET_CLASSES_BULK, json!({"targets":entries}));
    assert!(bindings(&s, child).contains(&ClassBinding { class: a, origin: ancestor }));
    assert!(bindings(&s, child).contains(&ClassBinding { class: b, origin: child }));
    apply(&mut s, "edit.undo", json!({}));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), encode_documents(before).unwrap());
    let snapshot = s.snapshot().unwrap();
    let revision = s.revision();
    let mut foreign = serde_json::to_value(address(&s, ancestor)).unwrap();
    foreign["project"] = json!(Uuid::from_u128(123));
    let bad = json!([{"target":foreign,"classes":[a]},{"target":address(&s,child),"classes":[Uuid::from_u128(456)]}]);
    let error = s.apply(SET_CLASSES_BULK, &json!({"targets":bad,"expected_revision":revision})).unwrap_err();
    assert!(matches!(&error, crate::CommandError::InvalidParams(_)));
    let error = error.to_string();
    assert!(
        error.contains("Target 0")
            && error.contains("Unknown or foreign scoped net identity")
            && error.contains("Target 1")
            && error.contains("Unknown net class"),
        "{error}"
    );
    let mixed = json!({"expected_revision":revision,"targets":[
        {"target":address(&s,ancestor),"classes":[b]},
        {"target":address(&s,child)},
        {"target":address(&s,child),"classes":[Uuid::from_u128(456)]},
    ]});
    let error = s.apply(SET_CLASSES_BULK, &mixed).unwrap_err().to_string();
    assert!(!error.contains("Target 0"));
    assert!(
        error.contains("Target 1") && error.contains("complete target/classes") && error.contains("Target 2") && error.contains("Unknown net class"),
        "{error}"
    );
    assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), revision);
    let shape = "complete target/classes entries";
    for (params, reason) in [
        (
            json!({"targets":[{"target":address(&s,ancestor),"classes":[a]},{"target":target(&s,&pins[0]),"classes":[b]}]}),
            "Duplicate assignment target",
        ),
        (json!({"targets":entries,"target":address(&s,child),"classes":[a]}), "has no parameter"),
        (json!({"targets":[]}), shape),
        (json!({"targets":null}), shape),
        (json!({"targets":[{"target":address(&s,child)}]}), shape),
        (json!({"targets":[{"target":address(&s,child),"classes":[a,a]}]}), "unique non-nil"),
        (json!({"targets":[{"target":address(&s,child),"classes":[Uuid::nil()]}]}), "nil"),
        (json!({"targets":[{"target":address(&s,child),"classes":[a],"extra":true}]}), shape),
    ] {
        let mut params = params;
        params["expected_revision"] = json!(revision);
        let error = s.apply(SET_CLASSES_BULK, &params).unwrap_err();
        assert!(matches!(&error,crate::CommandError::InvalidParams(message) if message.contains(reason)), "{params}: {error}");
        assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
        assert_eq!(s.revision(), revision);
    }
    let error = s.apply(SET_CLASSES_BULK, &json!({"targets":entries,"expected_revision":revision-1})).unwrap_err();
    assert!(matches!(error, crate::CommandError::StaleRevision { current } if current == revision));
    connect(&mut s, &pins[1], &pins[2]);
    let snapshot = s.snapshot().unwrap();
    let error =
        s.apply(SET_CLASSES_BULK, &json!({"targets":[{"target":address(&s,child),"classes":[]}],"expected_revision":s.revision()})).unwrap_err();
    assert!(matches!(error,crate::CommandError::InvalidParams(message) if message.contains("active net identity")));
    assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
}

/// Preview and publication preserve existing bindings on addressed and unaddressed nets, and a
/// preview leaves the snapshot, bytes, revision and both history stacks untouched.
#[test]
fn bulk_assignment_preview_preserves_unaddressed_bindings_and_history() {
    for board in [false, true] {
        for groups in [false, true] {
            let (mut s, _) = circuit(1, board);
            let manual = class(&mut s, "Manual", json!({}));
            apply(&mut s, "part_groups.create", json!({"name":"Power"}));
            let group = s.project().unwrap().part_groups().groups[0].id;
            let instance = s.project().unwrap().part_instance_addresses().next().unwrap();
            for (index, name) in ["VBUS_A", "VBUS_B"].into_iter().enumerate() {
                apply(&mut s, crate::net_labels::ADD, json!({"name":name,"style":"local","x_nm":index as i64*25_400_000,"y_nm":25_400_000}));
            }
            let existing = class(&mut s, "Existing", json!({}));
            let ids: Vec<_> = s.project().unwrap().net_registry.records.iter().map(|record| record.id).collect();
            assert_eq!(ids.len(), 2);
            let rows: Vec<_> = ids.iter().map(|id| json!({"target":address(&s,*id),"classes":[existing]})).collect();
            apply(&mut s, SET_CLASSES_BULK, json!({"targets":rows}));
            let records = &s.project().unwrap().net_registry.records;
            let numbers: Vec<_> = records.iter().map(|record| (record.id, record.generated_number)).collect();
            let matched = bindings(&s, ids[0]);
            let unaddressed = bindings(&s, ids[1]);
            assert_eq!(matched.len(), 1);
            assert_eq!(unaddressed.len(), 1);
            let before = s.snapshot().unwrap();
            let bytes = encode_documents(before.clone()).unwrap();
            let revision = s.revision();
            let undo = s.undo.len();
            let redo = s.redo.len();
            let target = ClassTarget::Derived { anchor: s.project().unwrap().net_registry.record(ids[0]).unwrap().primary.clone() };
            let (command, mut params) = if groups {
                ("part_instances.set_groups_bulk", json!({"part_instances":[{"part_instance":instance,"groups":[]}]}))
            } else {
                (SET_CLASSES_BULK, json!({"targets":[{"target":target,"classes":[existing]}]}))
            };
            params["expected_revision"] = json!(revision);
            params["dry_run"] = json!(true);
            let unchanged = s.execute(command, &params).unwrap();
            assert_eq!(unchanged["assignments"][0]["before"], unchanged["assignments"][0]["after"]);
            if groups {
                params["part_instances"][0]["groups"] = json!([group]);
            } else {
                params["targets"][0]["classes"] = json!([existing, manual]);
            }
            let preview = s.execute(command, &params).unwrap();
            assert_eq!(s.apply(command, &params).unwrap(), revision);
            assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
            assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
            assert_eq!((s.revision(), s.undo.len(), s.redo.len()), (revision, undo, redo));

            params["dry_run"] = json!(false);
            s.execute(command, &params).unwrap();
            assert_eq!(s.revision(), revision + 1);
            assert_eq!(s.undo.len(), undo + 1);
            assert_eq!(bindings(&s, ids[1]), unaddressed);
            if groups {
                assert_eq!(preview["assignments"][0]["after"], json!([group]));
                assert_eq!(s.project().unwrap().part_group_memberships().len(), 1);
                assert_eq!(bindings(&s, ids[0]), matched);
            } else {
                let applied = bindings(&s, ids[0]);
                assert_eq!(preview["assignments"][0]["before"], json!(matched));
                assert_eq!(preview["assignments"][0]["after"], json!(applied));
                let mut expected = vec![matched[0].clone(), ClassBinding { class: manual, origin: ids[0] }];
                expected.sort();
                assert_eq!(applied, expected);
            }
            assert_eq!(
                s.project().unwrap().net_registry.records.iter().map(|record| (record.id, record.generated_number)).collect::<Vec<_>>(),
                numbers
            );
            let after = encode_documents(s.snapshot().unwrap()).unwrap();
            apply(&mut s, "edit.undo", json!({}));
            assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
            apply(&mut s, "edit.redo", json!({}));
            assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);
            round_trip(&s);
        }
    }
}

/// A row-valid operation that would exceed the final registry byte cap cannot publish either
/// the edit or the preview, or discard the existing history.
#[test]
fn bulk_registry_budget_refusal_preserves_revision_history_and_bytes() {
    let mut s = thousand_nets();
    let classes: Vec<_> = (0..100).map(|i| class(&mut s, &format!("Explicit {i}"), json!({}))).collect();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    s.open_snapshot(decode_documents(&saved).unwrap());
    for name in ["Before failure", "Redo survives"] {
        apply(&mut s, "project.rename", json!({"name":name}));
    }
    apply(&mut s, "edit.undo", json!({}));
    let before = s.snapshot().unwrap();
    let bytes = encode_documents(before.clone()).unwrap();
    let state = (s.revision(), s.undo.len(), s.redo.len());
    assert_eq!((state.1, state.2), (1, 1));
    let entries: Vec<_> = before.net_registry.records.iter().map(|record| json!({"target":address(&s,record.id),"classes":classes})).collect();
    for preview in [true, false] {
        let params = json!({"expected_revision":state.0,"targets":entries,"dry_run":preview});
        let error = match preview {
            true => s.execute(SET_CLASSES_BULK, &params).unwrap_err(),
            false => s.apply(SET_CLASSES_BULK, &params).unwrap_err(),
        };
        let message = error.to_string();
        assert!(message.contains("Net registry exceeds its byte limit") && !message.contains("Target 0:"), "{message}");
        assert_eq!((s.revision(), s.undo.len(), s.redo.len()), state);
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
    }
}

/// A derived address can name a registered net, but new bulk and preview modes must not allocate one.
#[test]
fn bulk_and_preview_require_registered_net_identity() {
    let (mut s, pins) = circuit(2, false);
    connect(&mut s, &pins[0], &pins[1]);
    let class = class(&mut s, "Power", json!({}));
    let mut unregistered = s.project().unwrap().clone();
    unregistered.net_registry = Arc::default();
    s.open_snapshot(Arc::new(unregistered));
    apply(&mut s, "project.rename", json!({"name":"Available in Redo"}));
    apply(&mut s, "edit.undo", json!({}));
    let snapshot = s.snapshot().unwrap();
    assert!(snapshot.net_registry.records.is_empty());
    let saved = encode_documents(snapshot.clone()).unwrap();
    let state = (s.revision(), s.undo.len(), s.redo.len());
    assert_eq!(state.2, 1);
    let address = target(&s, &pins[0]);
    for params in [
        json!({"expected_revision":state.0,"targets":[{"target":address,"classes":[class]}]}),
        json!({"expected_revision":state.0,"dry_run":true,"targets":[{"target":address,"classes":[class]}]}),
        json!({"expected_revision":state.0,"dry_run":true,"target":address,"classes":[class]}),
    ] {
        let id = if params.get("targets").is_some() { SET_CLASSES_BULK } else { SET_CLASSES };
        let error = s.execute(id, &params).unwrap_err();
        assert!(error.to_string().contains("requires a registered net identity"), "{error}");
        let error = s.apply(id, &params).unwrap_err();
        assert!(error.to_string().contains("requires a registered net identity"), "{error}");
        assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
        assert_eq!((s.revision(), s.undo.len(), s.redo.len()), state);
    }
}

/// The last bounded array parses, the next refuses before project lookups; runtime duplicate
/// validation is separate. Discovery spells the bulk bounds and preserves the single form.
#[test]
fn bulk_target_bounds_and_discovery_are_explicit() {
    let (mut s, pins) = circuit(2, false);
    connect(&mut s, &pins[0], &pins[1]);
    let entry = json!({"target":address(&s,id_for(&s,&pins[0])),"classes":[]});
    let entries = vec![entry.clone(); crate::nets::bulk_classes::MAX_TARGETS];
    assert!(crate::nets::parse_class_assignments(&json!(entries)).is_ok());
    let mut too_many = entries;
    too_many.push(entry.clone());
    let error = crate::nets::parse_class_assignments(&json!(too_many)).unwrap_err();
    assert!(matches!(error,crate::CommandError::InvalidParams(message) if message.contains("1–4096 targets")));
    let schema = crate::command(SET_CLASSES_BULK).unwrap().to_json();
    assert_eq!(schema["params"]["properties"]["targets"]["maxItems"], 4096);
    assert_eq!(schema["params"]["required"], json!(["expected_revision", "targets"]));
    let single = crate::command(SET_CLASSES).unwrap().to_json();
    assert_eq!(single["params"]["required"], json!(["expected_revision", "target", "classes"]));
    assert!(single["params"]["properties"].get("targets").is_none());
    let set_schema = &schema["params"]["properties"]["targets"]["items"]["properties"]["classes"];
    assert_eq!(set_schema["maxItems"], 256);
    let mut float = json!(target(&s, &pins[0]));
    float["anchor"]["object"] = json!(1.0);
    let mut wide = json!(target(&s, &pins[0]));
    wide["anchor"]["terminal"] = json!("é".repeat(129));
    let mut zero = entry.clone();
    zero["target"]["net"] = json!(Uuid::nil());
    let ids: Vec<_> = (1..=257).map(Uuid::from_u128).collect();
    assert!(net_classes::parse_set(&json!(ids[..256])).is_ok());
    assert!(matches!(
        net_classes::parse_set(&json!(ids)),
        Err(crate::CommandError::InvalidParams(message)) if message.contains("catalog limit")
    ));
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    for (mut params, accepted) in [
        (entry.clone(), true),
        (json!({"targets":[entry]}), true),
        (json!({"targets":[entry],"target":null}), false),
        (json!({"targets":[entry],"classes":[]}), false),
        (json!({"target":entry["target"]}), false),
        (json!({"classes":[]}), false),
        (json!({"targets":null}), false),
        (json!({"target":null,"classes":[]}), false),
        (json!({"targets":[{"target":entry["target"],"classes":null}]}), false),
        (json!({"targets":[{"target":entry["target"],"classes":ids}]}), false),
        (json!({"targets":[{"target":float,"classes":[]}]}), false),
        (json!({"targets":[{"target":wide,"classes":[]}]}), false),
        (json!({"targets":[zero]}), false),
    ] {
        params["expected_revision"] = json!(revision);
        let id = if params.get("targets").is_some() { SET_CLASSES_BULK } else { SET_CLASSES };
        let result = s.apply(id, &params);
        assert_eq!(result.is_ok(), accepted, "{params}: {result:?}");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!(s.revision(), revision);
    }
}

/// Read-only sessions refuse bulk net-class edits and job preparation before touching targets;
/// canceled background jobs leave snapshot, revision, Undo and Redo untouched.
#[test]
fn bulk_net_class_jobs_respect_read_only_scope_and_cancellation() {
    use std::sync::atomic::AtomicBool;
    let (mut s, pins) = circuit(2, false);
    connect(&mut s, &pins[0], &pins[1]);
    let pwr = class(&mut s, "Power", json!({}));
    let id = id_for(&s, &pins[0]);
    let undo = s.snapshot().unwrap();
    apply(&mut s, "project.rename", json!({"name":"Before"}));
    let before = s.snapshot().unwrap();
    apply(&mut s, "project.rename", json!({"name":"Redo survives"}));
    let redo = s.snapshot().unwrap();
    apply(&mut s, "edit.undo", json!({}));
    let revision = s.revision();
    let params = json!({"expected_revision":revision,"targets":[{"target":address(&s,id),"classes":[pwr]}]});
    let preview_params = json!({"expected_revision":revision,"dry_run":true,"targets":[{"target":address(&s,id),"classes":[pwr]}]});

    let mut reader = Session::with_scope(crate::SessionScope::ReadOnly);
    reader.open_snapshot(before.clone());
    for refused in [
        reader.apply(SET_CLASSES_BULK, &params).map(|_| ()),
        reader.execute(SET_CLASSES_BULK, &preview_params).map(|_| ()),
        reader.prepare_net_class_bulk(&params).map(|_| ()),
        reader.prepare_net_class_bulk(&preview_params).map(|_| ()),
    ] {
        assert!(matches!(refused, Err(crate::CommandError::OutOfScope { command: SET_CLASSES_BULK })), "{refused:?}");
    }

    let canceled = s.prepare_net_class_bulk(&params).unwrap().run_cancellable(&AtomicBool::new(true)).unwrap();
    assert!(canceled.is_none());
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    apply(&mut s, "edit.redo", json!({}));
    assert!(Arc::ptr_eq(&redo, &s.snapshot().unwrap()));
    apply(&mut s, "edit.undo", json!({}));
    apply(&mut s, "edit.undo", json!({}));
    assert!(Arc::ptr_eq(&undo, &s.snapshot().unwrap()));
    apply(&mut s, "edit.redo", json!({}));

    let fresh = json!({"expected_revision":s.revision(),"targets":[{"target":address(&s,id),"classes":[pwr]}]});
    let job = s.prepare_net_class_bulk(&fresh).unwrap();
    // WASI runs the same job inline because the test runner has no OS threads.
    #[cfg(target_arch = "wasm32")]
    let prepared = job.finish().unwrap();
    #[cfg(not(target_arch = "wasm32"))]
    let prepared = std::thread::spawn(move || job.finish()).join().unwrap().unwrap();
    assert!(prepared.is_effectful());
    assert!(s.commit_net_class_bulk(prepared).unwrap().is_none());
    assert_eq!(bindings(&s, id), vec![ClassBinding { class: pwr, origin: id }]);
    apply(&mut s, "edit.undo", json!({}));
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}
