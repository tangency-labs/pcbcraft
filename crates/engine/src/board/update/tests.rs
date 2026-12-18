use super::*;
use crate::{CONNECT_PINS, DELETE_SYMBOL, PLACE_RESISTOR, Session, persistence::encode_documents};
use serde_json::json;

/// Capture IDs deliberately differ while content digests can stay equal.
fn source(id: u128) -> SourceCapture {
    SourceCapture { capture_id: Uuid::from_u128(id), content_digest: "a".repeat(64) }
}

/// The serializer's sink refuses overflow before extending its retained byte buffer.
#[test]
fn baseline_serialization_enforces_its_limit_during_writes() {
    use std::io::Write;
    let mut writer = BaselineWriter { bytes: Vec::new() };
    let chunk = vec![b'x'; 64 * 1024];
    for _ in 0..MAX_BASELINE_BYTES / chunk.len() {
        writer.write_all(&chunk).unwrap();
    }
    assert_eq!(writer.bytes.len(), MAX_BASELINE_BYTES);
    assert!(writer.write_all(b"x").is_err());
    assert_eq!(writer.bytes.len(), MAX_BASELINE_BYTES);
}

/// Build all schematic and physical state through the existing shared commands.
pub(super) fn fixture() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    for x_nm in [0, 10_000_000] {
        session.apply(PLACE_RESISTOR, &json!({"x_nm":x_nm,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    }
    let ids: Vec<_> = session.project().unwrap().components.keys().copied().collect();
    for (index, id) in ids.into_iter().enumerate() {
        let name = if index == 0 { "resistor-0402" } else { "resistor-0603" };
        let definition = super::super::definition::basic_components(name).unwrap();
        session
            .apply(
                super::super::assignment::ASSIGN_FOOTPRINT,
                &json!({"component":format!("component-{id}"),"library":definition.library,
                    "definition":definition.id,"definition_revision":definition.revision,
                    "mapping":{"1":"1","2":"2"},"expected_revision":session.revision()}),
            )
            .unwrap();
        session
            .apply(
                super::super::assignment::PLACE_ASSIGNED_FOOTPRINT,
                &json!({"component":format!("component-{id}"),"x_nm":index as i64 * 8_000_000,
                    "y_nm":2_000_000,"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    session
}

/// A baseline uses stable logical terminals and never consumes the live model.
fn capture(project: &Project, id: u128) -> Baseline {
    Baseline::proposed(project, &Baseline::current_choices(project), source(id)).unwrap()
}

/// Separate captures of identical content remain distinct historical addresses,
/// but do not force a no-op update, package rewrite or fresh accepted capture.
#[test]
fn identical_capture_is_noop_and_history_addresses_remain_distinct() {
    let session = fixture();
    let project = session.project().unwrap();
    let accepted = capture(project, 1);
    let proposed = capture(project, 2);
    assert_eq!(accepted.source.content_digest, proposed.source.content_digest);
    assert_ne!(accepted.source.capture_id, proposed.source.capture_id);
    assert!(preview(&accepted, &proposed).unwrap().is_noop());
    let bytes = encode_documents(session.snapshot().unwrap()).unwrap();
    let (next, baseline) = apply_candidate(project, &accepted, &proposed).unwrap();
    assert_eq!(baseline, accepted);
    assert_eq!(encode_documents(Arc::new(next)).unwrap(), bytes);
    let encoded = accepted.encode().unwrap();
    assert_eq!(Baseline::decode(&encoded).unwrap(), accepted);
}

/// Added membership and names are resolved through the complete electrical graph,
/// while accepted physical positions and pinned packages stay unchanged.
#[test]
fn connection_changes_are_proposed_without_replacing_board_geometry() {
    let mut session = fixture();
    let accepted = capture(session.project().unwrap(), 1);
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| symbol.id()).collect();
    let before_board = encode_documents(session.snapshot().unwrap()).unwrap()[&session.project().unwrap().board_document_path().unwrap()].clone();
    session
        .apply(
            CONNECT_PINS,
            &json!({"from":{"symbol":symbols[0],"terminal":"1"},
                "to":{"symbol":symbols[1],"terminal":"2"},"expected_revision":session.revision()}),
        )
        .unwrap();
    let proposed = capture(session.project().unwrap(), 2);
    let plan = preview(&accepted, &proposed).unwrap();
    assert!(plan.components.is_empty());
    assert!(plan.removed_nets.is_empty());
    assert_eq!(plan.added_nets.len(), 1);
    let ids: Vec<_> = proposed.components.keys().copied().collect();
    assert_eq!(
        proposed.nets[0].terminals,
        vec![TerminalKey { component: ids[0], terminal: "1".into() }, TerminalKey { component: ids[1], terminal: "2".into() }]
    );
    let (next, adopted) = apply_candidate(session.project().unwrap(), &accepted, &proposed).unwrap();
    assert_eq!(adopted, proposed);
    let documents = encode_documents(Arc::new(next)).unwrap();
    let before: serde_json::Value = serde_json::from_slice(&before_board).unwrap();
    let after: serde_json::Value = serde_json::from_slice(&documents[&crate::persistence::test_board_path(&documents)]).unwrap();
    for field in ["footprints", "assignments", "setup", "graphics", "outline", "silkscreen"] {
        assert_eq!(after[field], before[field], "physical field {field}");
    }
    let reopened = crate::persistence::decode_documents(&documents).unwrap();
    assert_eq!(reopened.board.baseline.as_deref(), Some(&proposed));
    assert!(accepted.nets.is_empty());
}

/// Global labels across independent flat sheets must become one normalized
/// board connection even though each sheet inspection shows only its own pin.
#[test]
fn capture_uses_project_connectivity_instead_of_the_active_sheet_projection() {
    let mut session = fixture();
    let main = session.project().unwrap().sheet_target();
    session.apply(crate::sheets::CREATE_SHEET, &json!({"name":"Remote","expected_revision":session.revision()})).unwrap();
    let remote = session.project().unwrap().sheets().nth(1).unwrap().target;
    session.apply(PLACE_RESISTOR, &json!({"sheet":remote.id(),"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let mut expected = Vec::new();
    for sheet in [main, remote] {
        let projection = session.project().unwrap().for_sheet(sheet).unwrap();
        let symbol = &projection.symbols()[0];
        let terminal = symbol.terminals()[0];
        expected.push(TerminalKey { component: symbol.component, terminal: terminal.number().into() });
        let at = projection.terminal_position(terminal).unwrap();
        session
            .apply(
                crate::net_labels::ADD,
                &json!({"sheet":sheet.id(),"name":"SHARED","style":"global","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    expected.sort();
    let proposed = capture(session.project().unwrap(), 1);
    assert_eq!(
        proposed.nets,
        vec![NetState { display_name: Some("SHARED".into()), terminals: expected, names: vec!["SHARED".into()], origin: None }]
    );
    assert_eq!(session.project().unwrap().for_sheet(remote).unwrap().connectivity().nets[0].len(), 1);
}

/// Explicit replacements and remaps retain physical placement identities and do
/// not infer matching pin numbers from the new package's label.
#[test]
fn package_and_mapping_updates_preserve_placement_identity_and_pose() {
    let session = fixture();
    let project = session.project().unwrap();
    let accepted = capture(project, 1);
    let ids: Vec<_> = accepted.components.keys().copied().collect();
    let old = &project.board.footprints()[0];
    let expected_pose = (old.id, old.x_nm, old.y_nm, old.rotation);
    let mut choices = Baseline::current_choices(project);
    let replacement = choices[&ids[1]].clone();
    choices.insert(ids[0], replacement);
    let proposed = Baseline::proposed(project, &choices, source(2)).unwrap();
    assert!(preview(&accepted, &proposed).unwrap().components.contains(&ComponentChange::Package { component: ids[0] }));
    let (next, replaced) = apply_candidate(project, &accepted, &proposed).unwrap();
    let changed = &next.board.footprints()[0];
    assert_eq!((changed.id, changed.x_nm, changed.y_nm, changed.rotation), expected_pose);
    assert_eq!(changed.definition, "resistor-0603");
    choices.get_mut(&ids[0]).unwrap().mapping = BTreeMap::from([("1".into(), "2".into()), ("2".into(), "1".into())]);
    let proposed = Baseline::proposed(&next, &choices, source(3)).unwrap();
    assert!(preview(&replaced, &proposed).unwrap().components.contains(&ComponentChange::Mapping { component: ids[0] }));
    let (remapped, _) = apply_candidate(&next, &replaced, &proposed).unwrap();
    assert_eq!(remapped.board.footprints()[0].mapping.as_ref().unwrap()["1"], "2");
    assert_eq!(project.board.footprints()[0].definition, "resistor-0402");
}

/// A removed live component remains a valid historical record. The future deletion
/// command supplies this retained board snapshot; Apply removes only its approved
/// placement and package data, and source/current snapshots remain unchanged.
#[test]
fn retained_removal_does_not_require_a_live_schematic_component() {
    let mut session = fixture();
    let old_project = session.project().unwrap().clone();
    let accepted = capture(&old_project, 1);
    let symbol = old_project.symbols[0].id();
    session.apply(DELETE_SYMBOL, &json!({"symbol":symbol,"expected_revision":session.revision()})).unwrap();
    let mut pending = session.project().unwrap().clone();
    pending.board = old_project.board.clone();
    let proposed = capture(&pending, 2);
    let removed = old_project.symbols[0].component;
    assert!(preview(&accepted, &proposed).unwrap().components.contains(&ComponentChange::Removed { component: removed }));
    accepted.validate_assets(&pending).unwrap();
    assert_eq!(Baseline::decode(&accepted.encode().unwrap()).unwrap(), accepted);
    let (next, adopted) = apply_candidate(&pending, &accepted, &proposed).unwrap();
    assert_eq!(pending.board.footprints().len(), 2);
    assert_eq!(next.board.footprints().len(), 1);
    assert!(!adopted.components.contains_key(&removed));
    assert!(!next.board.assignments.contains_key(&removed));
    assert!(encode_documents(Arc::new(next)).is_ok());
}

/// Missing intent, invalid mappings, unavailable pinned definitions and stale
/// schematic inputs all fail before a cloned candidate can be published.
#[test]
fn invalid_and_stale_updates_leave_the_input_unchanged() {
    let mut session = fixture();
    let accepted = capture(session.project().unwrap(), 1);
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut choices = Baseline::current_choices(session.project().unwrap());
    let id = *choices.keys().next().unwrap();
    choices.remove(&id);
    let missing = Baseline::proposed(session.project().unwrap(), &choices, source(2)).unwrap();
    assert_eq!(preview(&accepted, &missing).unwrap().blockers, vec![Blocker::MissingPackage { component: id }]);
    assert!(apply_candidate(session.project().unwrap(), &accepted, &missing).is_err());
    choices = Baseline::current_choices(session.project().unwrap());
    choices.get_mut(&id).unwrap().mapping.insert("1".into(), "2".into());
    assert!(Baseline::proposed(session.project().unwrap(), &choices, source(2)).is_err());
    let proposed = capture(session.project().unwrap(), 2);
    let mut unavailable = session.project().unwrap().clone();
    Arc::make_mut(&mut unavailable.board).definitions.clear();
    assert!(apply_candidate(&unavailable, &accepted, &proposed).is_err());
    let symbol = session.project().unwrap().symbols[0].id();
    let reference = session.project().unwrap().components[&id].reference.clone();
    session
        .apply(crate::SET_SYMBOL_FIELDS, &json!({"symbol":symbol,"reference":reference,"value":"22k","expected_revision":session.revision()}))
        .unwrap();
    assert!(apply_candidate(session.project().unwrap(), &accepted, &proposed).is_err());
    let unchanged = before;
    let original = crate::persistence::decode_documents(&unchanged).unwrap();
    assert_eq!(capture(&original, 1), accepted);
}

/// Native inputs reject duplicate IDs, unknown source terminals, owner mismatches,
/// duplicate membership, invalid capture digests and oversized payloads explicitly.
#[test]
fn malformed_baselines_are_rejected_without_aliasing_history() {
    let session = fixture();
    let baseline = capture(session.project().unwrap(), 1);
    let id = *baseline.components.keys().next().unwrap();
    let bytes = baseline.encode().unwrap();
    let text = String::from_utf8(bytes).unwrap();
    let record = format!("\"{id}\":{}", serde_json::to_string(&baseline.components[&id]).unwrap());
    let duplicated = text.replacen(&record, &format!("{record},{record}"), 1);
    assert!(Baseline::decode(duplicated.as_bytes()).is_err());
    let noncanonical = text.replacen(&record, &record.replacen(&format!("\"{id}\":"), &format!("\"0{id}\":"), 1), 1);
    assert!(Baseline::decode(noncanonical.as_bytes()).is_err());
    let mut invalid = baseline.clone();
    invalid.source.content_digest = "A".repeat(64);
    assert!(invalid.validate().is_err());
    invalid = baseline.clone();
    invalid.nets.push(NetState {
        display_name: None,
        terminals: vec![TerminalKey { component: id, terminal: "1".into() }; 2],
        names: Vec::new(),
        origin: None,
    });
    assert!(invalid.validate().is_err());
    invalid = baseline.clone();
    invalid.board = Uuid::from_u128(999);
    assert!(preview(&baseline, &invalid).is_err());
    assert!(Baseline::decode(&vec![b' '; MAX_BASELINE_BYTES + 1]).is_err());
}

/// Repeating a mapping key cannot be hidden by a valid final overwritten value;
/// oversized maps are refused during deserialization before baseline adoption.
#[test]
fn duplicate_or_excessive_package_mappings_are_rejected_while_decoding() {
    let session = fixture();
    let baseline = capture(session.project().unwrap(), 1);
    let encoded = baseline.encode().unwrap();
    assert_eq!(Baseline::decode(&encoded).unwrap(), baseline);
    let package = baseline.components.values().find_map(|component| component.package.as_ref()).unwrap();
    let duplicate = duplicate_mapping(&encoded, &package.mapping);
    let refused = "duplicate, excessive or invalid accepted terminal mapping";
    assert!(Baseline::decode(&duplicate).unwrap_err().contains(refused));

    let limit = crate::library::MAX_TERMINALS;
    let mut excessive = serde_json::to_value(package).unwrap();
    excessive["mapping"] = json!((1..=limit).map(|number| (number.to_string(), number.to_string())).collect::<BTreeMap<_, _>>());
    let accepted = serde_json::from_value::<Package>(excessive.clone()).unwrap();
    assert_eq!(accepted.mapping.len(), limit);
    let extra = (limit + 1).to_string();
    assert!(PinNumber::new(&extra).is_some());
    assert!(!accepted.mapping.contains_key(&extra));
    assert!(accepted.mapping.values().all(|pads| !pads.pads().contains(&extra)));
    excessive["mapping"].as_object_mut().unwrap().insert(extra.clone(), json!(extra));
    assert!(serde_json::from_value::<Package>(excessive).unwrap_err().to_string().contains(refused));
}

/// Corrupt only a negative test payload by duplicating a mapping key with the
/// same value, so ordinary last-key-wins JSON decoding would conceal the error.
pub(super) fn duplicate_mapping(bytes: &[u8], mapping: &BTreeMap<String, crate::library::parts::PadIds>) -> Vec<u8> {
    let text = std::str::from_utf8(bytes).unwrap();
    let encoded = serde_json::to_string(mapping).unwrap();
    let (terminal, pad) = mapping.first_key_value().unwrap();
    let duplicate = format!("{{{}:{},{}", serde_json::to_string(terminal).unwrap(), serde_json::to_string(pad).unwrap(), &encoded[1..]);
    let corrupted = text.replacen(&format!("\"mapping\":{encoded}"), &format!("\"mapping\":{duplicate}"), 1);
    assert_ne!(corrupted, text);
    corrupted.into_bytes()
}

/// Standalone baseline codecs enforce the aggregate physical pad limit, including NC pads.
#[test]
fn baseline_total_pad_limit_includes_mapped_and_unconnected_pads() {
    let session = fixture();
    let mut baseline = capture(session.project().unwrap(), 1);
    baseline.format = "pcbcraft-board-baseline/2".into();
    let package = baseline.components.values_mut().next().unwrap().package.as_mut().unwrap();
    let limit = crate::board::definition::MAX_PADS;
    package.mapping = BTreeMap::from([
        ("1".into(), (1..limit - 1).map(|n| n.to_string()).collect::<Vec<_>>().into()),
        ("2".into(), (limit - 1).to_string().into()),
    ]);
    package.unconnected_pads = vec![limit.to_string()];
    assert_eq!(package.mapping.values().map(|pads| pads.pads().len()).sum::<usize>() + package.unconnected_pads.len(), limit);
    let extra = (limit + 1).to_string();
    assert!(PinNumber::new(&extra).is_some());
    assert!(package.mapping.values().flat_map(|pads| pads.pads()).chain(&package.unconnected_pads).all(|pad| pad != &extra));
    let encoded = baseline.encode().unwrap();
    assert_eq!(Baseline::decode(&encoded).unwrap(), baseline);
    baseline.components.values_mut().next().unwrap().package.as_mut().unwrap().unconnected_pads.push(extra.clone());
    let refused = "invalid accepted package identity or terminal mapping";
    assert_eq!(baseline.encode().unwrap_err(), refused);
    let mut invalid: serde_json::Value = serde_json::from_slice(&encoded).unwrap();
    let component = invalid["components"].as_object_mut().unwrap().values_mut().next().unwrap();
    component["package"]["unconnected_pads"].as_array_mut().unwrap().push(json!(extra));
    assert_eq!(Baseline::decode(&serde_json::to_vec(&invalid).unwrap()).unwrap_err(), refused);
}

/// A historical part instance keeps the symbol terminal limit: exactly `MAX_TERMINALS`
/// terminals encode and decode, one more is refused.
#[test]
fn baseline_part_instance_terminals_follow_the_symbol_terminal_limit() {
    let session = fixture();
    let mut baseline = capture(session.project().unwrap(), 1);
    let limit = crate::library::MAX_TERMINALS;
    let component = baseline.components.values_mut().next().unwrap();
    component.package = None;
    let mut terminals = (1..=limit).map(|number| number.to_string()).collect::<Vec<_>>();
    terminals.sort();
    component.terminals = terminals;
    let encoded = baseline.encode().unwrap();
    assert_eq!(Baseline::decode(&encoded).unwrap(), baseline);

    let component = baseline.components.values_mut().next().unwrap();
    component.terminals.push((limit + 1).to_string());
    component.terminals.sort();
    let over = component.terminals.clone();
    // The message is shared by several causes. The same record passed with 1,024 terminals, and
    // the added terminal is a valid pin number kept in sorted order, so the count is the only cause.
    let refused = "invalid historical component identity or terminal set";
    assert_eq!(baseline.encode().unwrap_err(), refused);
    let mut invalid: serde_json::Value = serde_json::from_slice(&encoded).unwrap();
    let record = invalid["components"].as_object_mut().unwrap().values_mut().next().unwrap();
    record["terminals"] = json!(over);
    assert_eq!(Baseline::decode(&serde_json::to_vec(&invalid).unwrap()).unwrap_err(), refused);
}

/// An accepted name is a frozen presentation baseline, including generated references and
/// project-wide scoped qualifications. Review, cancellation, Undo and reopen retain its owner.
#[test]
fn accepted_names_wait_for_review_and_survive_cancellation_history_and_native_codecs() {
    let mut session = fixture();
    let main = session.project().unwrap().sheet_target();
    session.apply(crate::sheets::CREATE_SHEET, &json!({"name":"Power","expected_revision":session.revision()})).unwrap();
    let child = session.project().unwrap().sheets().nth(1).unwrap().target;
    for sheet in [main, child] {
        session
            .apply(
                crate::net_labels::ADD,
                &json!({"sheet":sheet.id(),"name":"BUS","style":"local","x_nm":100_000_000,"y_nm":0,"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    session.apply(CONNECT_PINS,&json!({"sheet":main.id(),"from":{"symbol":"symbol-2","terminal":"2"},"to":{"symbol":"symbol-3","terminal":"1"},"expected_revision":session.revision()})).unwrap();
    session.apply(INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    let board = session.project().unwrap().board_target().unwrap();
    let names = |project: &Project| {
        project.board_view(board).unwrap().footprints().flat_map(|f| f.pads.into_iter().filter_map(|pad| pad.net)).collect::<BTreeSet<_>>()
    };
    assert_eq!(names(session.project().unwrap()), BTreeSet::from(["Net-0003".into()]));
    assert_eq!(session.project().unwrap().net_registry.records.len(), 3, "the two named nets and wired unnamed net already own identities");
    let at = session.project().unwrap().for_sheet(main).unwrap().symbols()[0].pins()[1];
    session
        .apply(
            crate::net_labels::ADD,
            &json!({"sheet":main.id(),"name":"UPDATED","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":session.revision()}),
        )
        .unwrap();
    let pending = session.snapshot().unwrap();
    assert_eq!(pending.for_sheet(main).unwrap().connectivity().net_name(0), "UPDATED");
    assert_eq!(names(&pending), BTreeSet::from(["Net-0003".into()]));
    let inspected = session.inspect();
    assert_eq!(inspected["project"]["board"]["netlist"]["basis"], "accepted");
    assert_eq!(inspected["project"]["board"]["netlist"]["nets"][0]["name"], "Net-0003");
    assert_eq!(inspected["project"]["board"]["netlist"]["names_pending"], true);
    assert!(pending.board_view(board).unwrap().net_names_pending());
    let before = encode_documents(pending.clone()).unwrap();
    session.apply(PREVIEW_UPDATE, &json!({"board":board.board,"expected_revision":session.revision()})).unwrap();
    let token = session.cached_board_update().unwrap().plan_token;
    session.apply(CANCEL_UPDATE, &json!({"plan_token":token})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    assert!(session.apply(APPLY_UPDATE, &json!({"board":board.board,"plan_token":token,"expected_revision":session.revision()})).is_err());
    let reopened = crate::persistence::decode_documents(&before).unwrap();
    assert_eq!(names(&reopened), BTreeSet::from(["Net-0003".into()]));
    session.apply(PREVIEW_UPDATE, &json!({"board":board.board,"expected_revision":session.revision()})).unwrap();
    let token = session.cached_board_update().unwrap().plan_token;
    session.apply(APPLY_UPDATE, &json!({"board":board.board,"plan_token":token,"expected_revision":session.revision()})).unwrap();
    assert_eq!(names(session.project().unwrap()), BTreeSet::from(["UPDATED".into()]));
    assert!(!session.project().unwrap().board_view(board).unwrap().net_names_pending());
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(names(session.project().unwrap()), BTreeSet::from(["Net-0003".into()]));
    session.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(names(session.project().unwrap()), BTreeSet::from(["UPDATED".into()]));
    assert!(!session.project().unwrap().board_view(board).unwrap().net_names_pending());
    let packed = crate::persistence::encode_packed(session.snapshot().unwrap()).unwrap();
    assert_eq!(names(&crate::persistence::decode_packed(&packed).unwrap().project), BTreeSet::from(["UPDATED".into()]));
}

/// Version guards reject display metadata under old vocabularies, including explicit nulls.
#[test]
fn accepted_display_metadata_requires_its_version_and_a_nonempty_record() {
    let mut session = fixture();
    session
        .apply(
            CONNECT_PINS,
            &json!({"from":{"symbol":"symbol-2","terminal":"2"},"to":{"symbol":"symbol-3","terminal":"1"},"expected_revision":session.revision()}),
        )
        .unwrap();
    let baseline = capture(session.project().unwrap(), 91);
    let encoded = serde_json::to_value(&baseline).unwrap();
    for format in [FORMAT, MULTIPAD_FORMAT, QUANTITY_FORMAT] {
        let mut old = encoded.clone();
        old["format"] = json!(format);
        assert!(Baseline::decode(&serde_json::to_vec(&old).unwrap()).is_err());
        old["nets"][0]["display_name"] = serde_json::Value::Null;
        assert!(Baseline::decode(&serde_json::to_vec(&old).unwrap()).is_err());
        old["nets"][0].as_object_mut().unwrap().remove("display_name");
        assert!(Baseline::decode(&serde_json::to_vec(&old).unwrap()).is_ok());
    }
    for bad in [json!(null), json!(""), json!("bad\nname"), json!("X".repeat(65_537))] {
        let mut invalid = encoded.clone();
        invalid["nets"][0]["display_name"] = bad;
        assert!(Baseline::decode(&serde_json::to_vec(&invalid).unwrap()).is_err());
    }
}

/// A baseline saved before accepted display names shows a named net under its authored
/// name, so reopening it proposes only nets whose shown name or membership would change.
#[test]
fn legacy_named_nets_without_display_names_are_not_proposed_again() {
    let mut session = fixture();
    for (from, to) in [("2", "1"), ("1", "2")] {
        session
            .apply(
                CONNECT_PINS,
                &json!({"from":{"symbol":"symbol-2","terminal":from},"to":{"symbol":"symbol-3","terminal":to},"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    let project = session.project().unwrap();
    let at = project.terminal_position(project.symbols[0].terminals()[0]).unwrap();
    session
        .apply(crate::net_labels::ADD, &json!({"name":"BUS","style":"global","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":session.revision()}))
        .unwrap();
    let current = capture(session.project().unwrap(), 1);
    let named: Vec<_> = current.nets.iter().filter(|net| !net.names.is_empty()).collect();
    assert_eq!(named.len(), 1);
    assert_eq!(named[0].display_name.as_deref(), Some("BUS"));
    let mut record = serde_json::to_value(&current).unwrap();
    record["format"] = json!(FORMAT);
    for net in record["nets"].as_array_mut().unwrap() {
        net.as_object_mut().unwrap().remove("display_name");
    }
    let legacy = Baseline::decode(&serde_json::to_vec(&record).unwrap()).unwrap();
    let changes = preview(&legacy, &capture(session.project().unwrap(), 2)).unwrap();
    let unnamed = legacy.nets.iter().position(|net| net.names.is_empty()).unwrap();
    assert_ne!(legacy.net_name(unnamed).as_deref(), current.nets[unnamed].display_name.as_deref());
    assert!(changes.removed_nets.is_empty() && changes.added_nets.is_empty());
    let [promoted] = changes.promoted_nets.as_slice() else { panic!("{changes:?}") };
    assert_eq!(promoted.terminals, legacy.nets[unnamed].terminals);
    assert_eq!(Some(&promoted.from), legacy.net_name(unnamed).as_ref());
    assert_eq!(Some(&promoted.to), current.nets[unnamed].display_name.as_ref());
    assert_eq!(promoted.records_origin, None);
    assert!(changes.components.is_empty() && changes.blockers.is_empty() && !changes.is_noop());

    // A stored name that changes, and a net that gets an authored name, are ordinary changes.
    let mut stored = current.clone();
    stored.nets[unnamed].display_name = Some("Net-0099".into());
    let mut labelled = current.clone();
    labelled.nets[unnamed].names = vec!["SIG".into()];
    for (accepted, proposed) in [(&stored, &current), (&legacy, &labelled)] {
        let changes = preview(accepted, proposed).unwrap();
        assert_eq!((changes.removed_nets.len(), changes.added_nets.len(), changes.promoted_nets.len()), (1, 1, 0));
    }
}

/// Opening and previewing a board with legacy names writes nothing. Apply renames the net in one
/// undo step and leaves its identity, its routing and its terminals alone.
#[test]
fn applying_a_promotion_keeps_the_net_and_its_tracks() {
    let mut session = fixture();
    session
        .apply(
            CONNECT_PINS,
            &json!({"from":{"symbol":"symbol-2","terminal":"2"},"to":{"symbol":"symbol-3","terminal":"1"},"expected_revision":session.revision()}),
        )
        .unwrap();
    // A track, so the comparisons below would notice Apply or Undo losing routing.
    session
        .apply("pcb.initialize_board_setup", &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
        .unwrap();
    let front = session
        .project()
        .unwrap()
        .board_setup()
        .unwrap()
        .layers()
        .iter()
        .find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Copper)
        .unwrap()
        .id;
    let points = [crate::schematic::Point { x_nm: 2_000_000, y_nm: 5_000_000 }, crate::schematic::Point { x_nm: 6_000_000, y_nm: 5_000_000 }];
    session.apply(crate::ADD_TRACKS, &json!({"layer":front,"width_nm":200_000,"points":points,"expected_revision":session.revision()})).unwrap();
    let mut project = session.project().unwrap().clone();
    let mut accepted = capture(&project, 1);
    accepted.format = FORMAT.into();
    for net in &mut accepted.nets {
        net.display_name = None;
    }
    Arc::make_mut(&mut project.board).baseline = Some(Arc::new(accepted.clone()));
    let saved = encode_documents(Arc::new(project)).unwrap();
    let mut session = Session::default();
    session.open_snapshot(crate::persistence::decode_documents(&saved).unwrap());
    let board = session.project().unwrap().board_target().unwrap().board;
    let state = |session: &Session| {
        let project = session.project().unwrap();
        (project.net_registry.clone(), project.board.footprints.clone(), project.board.tracks.clone())
    };
    let before = state(&session);
    assert!(!before.2.is_empty(), "the fixture has a track to keep");

    session.apply(PREVIEW_UPDATE, &json!({"board":board,"expected_revision":session.revision()})).unwrap();
    let report = session.board_update_report().unwrap();
    assert_eq!(report["changes"]["promoted_nets"].as_array().unwrap().len(), 1);
    assert_eq!((&report["changes"]["removed_nets"], &report["changes"]["added_nets"]), (&json!([]), &json!([])));
    assert_eq!(report["can_apply"], true);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);

    let (revision, token) = (session.revision(), report["plan_token"].clone());
    session.apply(APPLY_UPDATE, &json!({"board":board,"plan_token":token,"expected_revision":revision})).unwrap();
    assert_eq!(session.revision(), revision + 1);
    assert_eq!(state(&session), before);
    let baseline = session.project().unwrap().board.baseline.clone().unwrap();
    assert_eq!(baseline.nets[0].terminals, accepted.nets[0].terminals);
    assert_eq!(baseline.nets[0].display_name.as_deref(), report["changes"]["promoted_nets"][0]["to"].as_str());
    let reopened = crate::persistence::decode_documents(&encode_documents(session.snapshot().unwrap()).unwrap()).unwrap();
    assert!(preview(reopened.board.baseline.as_ref().unwrap(), &capture(&reopened, 3)).unwrap().is_noop());
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
}

/// An older unnamed net with one terminal does not say whether the schematic connected it. The
/// preview says so and names the origin Apply would record, whichever it is now.
#[test]
fn an_unknown_singleton_origin_is_reported_before_it_is_recorded() {
    use crate::library::parts::PadIds;
    let session = fixture();
    let mut baseline = capture(session.project().unwrap(), 1);
    let (&component, part) = baseline.components.iter_mut().next().unwrap();
    part.package.as_mut().unwrap().mapping.insert("2".into(), PadIds::Many(vec!["2".into(), "9".into()]));
    let terminals = vec![TerminalKey { component, terminal: "2".into() }];
    let net = |name: Option<&str>, origin| NetState { display_name: name.map(Into::into), terminals: terminals.clone(), names: Vec::new(), origin };
    let with = |format: &str, net: NetState| {
        let mut record = baseline.clone();
        (record.format, record.nets) = (format.into(), vec![net]);
        record.validate().unwrap();
        record
    };
    let fallback = with(MULTIPAD_FORMAT, net(None, None)).net_name(0).unwrap();
    for origin in [NetOrigin::Schematic, NetOrigin::PadOnly] {
        let name = if origin == NetOrigin::Schematic { "Net-0001" } else { "Unconnected" };
        let proposed = with(NET_ORIGIN_FORMAT, net(Some(name), Some(origin)));
        for (accepted, from) in [(with(MULTIPAD_FORMAT, net(None, None)), fallback.as_str()), (with(DISPLAY_FORMAT, net(Some(name), None)), name)] {
            let changes = preview(&accepted, &proposed).unwrap();
            let expected = NetPromotion { terminals: terminals.clone(), from: from.into(), to: name.into(), records_origin: Some(origin) };
            assert_eq!(changes.promoted_nets, [expected]);
            assert!(changes.removed_nets.is_empty() && changes.added_nets.is_empty() && !changes.is_noop());
        }
        assert!(preview(&proposed, &proposed).unwrap().is_noop());
    }
    // A known origin that changes is a connection change.
    let known = |name: &str, origin| with(NET_ORIGIN_FORMAT, net(Some(name), Some(origin)));
    let changes = preview(&known("Unconnected", NetOrigin::PadOnly), &known("Net-0001", NetOrigin::Schematic)).unwrap();
    assert_eq!((changes.removed_nets.len(), changes.added_nets.len(), changes.promoted_nets.len()), (1, 1, 0));
}

/// Pad reduction must refuse removing a schematic-origin unnamed singleton while still
/// retiring pad-only singletons and refusing unknown-origin singletons.
#[test]
fn replace_reviewed_package_refuses_removing_schematic_origin_singleton() {
    use crate::library::parts::PadIds;
    use crate::schematic::Point;

    let session = fixture();
    let project = session.project().unwrap();
    let mut baseline = capture(project, 92);
    let (&component, part) = baseline.components.iter_mut().next().unwrap();
    let two_pad = super::super::assignment::Assignment {
        component,
        library: part.package.as_ref().unwrap().library.clone().unwrap(),
        definition: part.package.as_ref().unwrap().definition.clone(),
        definition_revision: part.package.as_ref().unwrap().revision,
        mapping: BTreeMap::from([("1".into(), PadIds::One("1".into())), ("2".into(), PadIds::Many(vec!["2".into(), "9".into()]))]),
        unconnected_pads: Vec::new(),
    };
    let one_pad = super::super::assignment::Assignment {
        mapping: BTreeMap::from([("1".into(), PadIds::One("1".into())), ("2".into(), PadIds::One("2".into()))]),
        ..two_pad.clone()
    };
    let previous = two_pad.footprint(1, Point { x_nm: 0, y_nm: 0 });
    part.package = Some(Package::from_assignment(&two_pad));

    // Schematic-origin unnamed singleton must be refused when reducing from two pads to one.
    let mut schematic_baseline = baseline.clone();
    schematic_baseline.format = NET_ORIGIN_FORMAT.into();
    schematic_baseline.nets = vec![NetState {
        display_name: Some("Net-0001".into()),
        terminals: vec![TerminalKey { component, terminal: "2".into() }],
        names: Vec::new(),
        origin: Some(NetOrigin::Schematic),
    }];
    schematic_baseline.validate().unwrap();
    let before_schematic = schematic_baseline.clone();
    let error = schematic_baseline.replace_reviewed_package(&previous, &one_pad).unwrap_err();
    assert_eq!(error, "Cannot remove an accepted schematic connection through a footprint revision.");
    assert_eq!(schematic_baseline, before_schematic);

    // Keeping two pads on that terminal preserves the schematic-origin singleton intact.
    let still_two_pad = super::super::assignment::Assignment {
        mapping: BTreeMap::from([("1".into(), PadIds::One("1".into())), ("2".into(), PadIds::Many(vec!["2".into(), "10".into()]))]),
        ..two_pad.clone()
    };
    let mut kept_schematic = before_schematic.clone();
    kept_schematic.replace_reviewed_package(&previous, &still_two_pad).unwrap();
    assert_eq!(kept_schematic.nets, before_schematic.nets);

    // Unknown-origin unnamed singleton remains refused with the existing error.
    let mut unknown_baseline = baseline.clone();
    unknown_baseline.format = DISPLAY_FORMAT.into();
    unknown_baseline.nets = vec![NetState {
        display_name: Some("Net-0001".into()),
        terminals: vec![TerminalKey { component, terminal: "2".into() }],
        names: Vec::new(),
        origin: None,
    }];
    unknown_baseline.validate().unwrap();
    let before_unknown = unknown_baseline.clone();
    let error = unknown_baseline.replace_reviewed_package(&previous, &one_pad).unwrap_err();
    assert_eq!(error, "Cannot remove an accepted connection without explicit net origin.");
    assert_eq!(unknown_baseline, before_unknown);

    // Pad-only unnamed singleton is still retired when reducing from two pads to one.
    let mut pad_only_baseline = baseline;
    pad_only_baseline.format = NET_ORIGIN_FORMAT.into();
    pad_only_baseline.nets = vec![NetState {
        display_name: Some("Unconnected".into()),
        terminals: vec![TerminalKey { component, terminal: "2".into() }],
        names: Vec::new(),
        origin: Some(NetOrigin::PadOnly),
    }];
    pad_only_baseline.validate().unwrap();
    pad_only_baseline.replace_reviewed_package(&previous, &one_pad).unwrap();
    assert!(pad_only_baseline.nets.is_empty());
    assert_eq!(pad_only_baseline.format, DISPLAY_FORMAT);
}
