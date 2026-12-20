use super::*;
use crate::{
    net_classes, net_labels,
    persistence::{ENTRY_POINT, decode_documents, decode_packed, encode_documents, encode_packed},
};
use serde_json::{Value, json};

fn edit(s: &mut Session, command: &str, mut args: Value) {
    args["expected_revision"] = json!(s.revision());
    s.apply(command, &args).unwrap();
}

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

fn set(s: &mut Session, list: Vec<Directive>) -> Result<(), CommandError> {
    s.set_schematic_directives(s.project().unwrap().id(), s.revision(), list)
}

fn round_trip(s: &Session, directive: &Directive) {
    let snapshot = s.snapshot().unwrap();
    let documents = encode_documents(snapshot.clone()).unwrap();
    let reopened = decode_documents(&documents).unwrap();
    assert_eq!(reopened.schematic_directives(), std::slice::from_ref(directive));
    assert_eq!(encode_documents(reopened).unwrap(), documents);
    let packed = encode_packed(snapshot).unwrap();
    assert_eq!(decode_packed(&packed).unwrap().project.schematic_directives(), std::slice::from_ref(directive));
    assert_eq!(s.inspect()["project"]["schematic_directives"], json!([directive]));
}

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
    assert!(set(&mut s, vec![d]).is_err());
}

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

#[test]
fn malformed_or_dangling_native_records_are_refused() {
    let (mut s, d, _) = fixture();
    set(&mut s, vec![d.clone()]).unwrap();
    let mut docs = encode_documents(s.snapshot().unwrap()).unwrap();
    let stored: Value = serde_json::from_slice(&docs[ENTRY_POINT]).unwrap();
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
