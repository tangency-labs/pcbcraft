use super::*;
use crate::{DRAW_WIRE, PLACE_SYMBOL, persistence, schematic::GRID_NM};
use serde_json::json;

/// Original fixtures use shared commands and discover IDs rather than editing native documents.
fn fixture() -> Session {
    schematic_fixture(false)
}

/// Optionally include a board for board-scoped project metadata.
fn schematic_fixture(create_board: bool) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Clipboard source","create_board":create_board})).unwrap();
    for x in [0, 20 * GRID_NM] {
        session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":x,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    }
    let symbols = session.project().unwrap().symbols();
    let from = symbols[0].terminals()[1].inspect();
    let to = symbols[1].terminals()[0].inspect();
    session.apply(DRAW_WIRE, &json!({"from":from,"to":to,"bends":[],"expected_revision":session.revision()})).unwrap();
    session
}

/// Select all ordinary objects in the source sheet.
fn all(s: &Session) -> Selection {
    let p = s.project().unwrap();
    Selection {
        symbols: p.symbols().iter().map(|s| s.id()).collect(),
        wires: p.wires().iter().map(|w| w.id()).collect(),
        net_labels: p.net_labels().iter().map(|l| l.object_id()).collect(),
        ..Default::default()
    }
}

/// Copy is a query, and a different session needs neither the source session nor its catalog.
/// Paste creates disjoint IDs/references, preserves the circuit and is one undo/redo step.
#[test]
fn portable_copy_paste_is_atomic_and_offline() {
    let mut source = fixture();
    let before = source.snapshot().unwrap();
    let revision = source.revision();
    let copied = source.execute(COPY, &json!({"items":all(&source),"expected_revision":revision})).unwrap();
    assert!(Arc::ptr_eq(&source.snapshot().unwrap(), &before));
    assert_eq!(source.revision(), revision);
    let text = copied["clipboard"].as_str().unwrap();
    let fragment = Fragment::from_text(text).unwrap();
    assert_eq!(fragment.counts(), (2, 1, 0));
    let mut target = fixture();
    let before = target.snapshot().unwrap();
    target.apply(PASTE, &json!({"text":text,"x_nm":0,"y_nm":20*GRID_NM,"expected_revision":target.revision()})).unwrap();
    let after = target.snapshot().unwrap();
    assert_eq!(after.symbols().len(), 4);
    assert_eq!(after.wires().len(), 2);
    let refs = after.components().map(|c| c.reference().to_owned()).collect::<BTreeSet<_>>();
    assert_eq!(refs.len(), 4);
    let old_ids = before.symbols().iter().map(|s| s.id()).collect::<BTreeSet<_>>();
    assert!(after.symbols()[2..].iter().all(|s| !old_ids.contains(&s.id())));
    let wire = &after.wires()[1];
    assert!(wire.terminals().iter().all(|pin| after.symbols()[2..].iter().any(|s| s.ordinal == pin.symbol)));
    let docs = persistence::encode_documents(after.clone()).unwrap();
    assert_eq!(persistence::encode_documents(persistence::decode_documents(&docs).unwrap()).unwrap(), docs);
    target.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&before, &target.snapshot().unwrap());
    target.apply("edit.redo", &Value::Null).unwrap();
    crate::assert_same_content(&after, &target.snapshot().unwrap());
}

/// Rules stay with the project, even when a clipboard sender injects a valid native rule.
#[test]
fn design_rules_do_not_travel_with_schematic_selections() {
    let mut source = schematic_fixture(true);
    crate::design_rules::tests::add_scoped_rules(&mut source);
    let copied = source.execute(COPY, &json!({"items":all(&source),"expected_revision":source.revision()})).unwrap();
    let text = copied["clipboard"].as_str().unwrap();
    assert!(!text.contains("design_rules"));
    let mut fragment = Fragment::from_text(text).unwrap();
    let mut sender = Session::default();
    sender.open_snapshot(fragment.project.clone());
    crate::design_rules::tests::add_project_rule(&mut sender);
    fragment.project = sender.snapshot().unwrap();
    let error = Fragment::from_text(&fragment.to_text().unwrap()).unwrap_err();
    assert!(error.to_string().contains("clipboard cannot transfer project-owned design rules"), "{error}");
}

/// Group catalogs and memberships stay project-owned for both selected and unrelated parts;
/// Copy/Cut remain portable, Paste does not inherit groups, and Undo restores source membership.
#[test]
fn part_groups_stay_in_the_source_project_on_copy_and_cut() {
    for selected in [0, 1] {
        for command in [COPY, CUT] {
            let mut source = fixture();
            source.apply(crate::part_groups::CREATE, &json!({"name":"Source group","expected_revision":source.revision()})).unwrap();
            let group = source.project().unwrap().part_groups().groups[0].id;
            let grouped = source.project().unwrap().symbols()[1].component;
            source.apply(crate::part_groups::SET_GROUPS, &json!({"part_instance":crate::part_groups::part_instance_address(grouped),"groups":[group],"expected_revision":source.revision()})).unwrap();
            let before = source.snapshot().unwrap();
            let items = Selection::one_symbol(before.symbols()[selected].id());
            let result = source.execute(command, &json!({"items":items,"expected_revision":source.revision()})).unwrap();
            let text = result["clipboard"].as_str().unwrap();
            let fragment = Fragment::from_text(text).unwrap();
            assert!(fragment.project.part_groups().groups.is_empty());
            assert!(fragment.project.part_group_memberships().is_empty());
            let after_copy_or_cut = source.snapshot().unwrap();
            if command == COPY {
                assert!(Arc::ptr_eq(&before, &after_copy_or_cut));
            }
            let retained: Vec<_> = after_copy_or_cut.part_group_memberships().iter().collect();
            assert_eq!(retained.is_empty(), command == CUT && selected == 1);
            source.apply(PASTE, &json!({"text":text,"x_nm":0,"y_nm":20*GRID_NM,"expected_revision":source.revision()})).unwrap();
            let after_paste = source.snapshot().unwrap();
            assert_eq!(after_paste.part_groups(), before.part_groups());
            assert_eq!(after_paste.part_group_memberships().iter().collect::<Vec<_>>(), retained);
            let docs = persistence::encode_documents(after_paste).unwrap();
            assert_eq!(persistence::encode_documents(persistence::decode_documents(&docs).unwrap()).unwrap(), docs);
            source.apply("edit.undo", &Value::Null).unwrap();
            crate::assert_same_content(&after_copy_or_cut, &source.snapshot().unwrap());
            if command == CUT {
                source.apply("edit.undo", &Value::Null).unwrap();
                crate::assert_same_content(&before, &source.snapshot().unwrap());
            }
            let mut envelope: Value = serde_json::from_str(text).unwrap();
            let mut native: Value = serde_json::from_str(envelope["documents"][persistence::ENTRY_POINT].as_str().unwrap()).unwrap();
            native["format"] = json!("pcbcraft-project/24");
            native["part_groups"] = json!(before.part_groups());
            envelope["documents"][persistence::ENTRY_POINT] = json!(serde_json::to_string(&native).unwrap());
            let error = Fragment::from_text(&serde_json::to_string(&envelope).unwrap()).unwrap_err();
            assert!(matches!(error, CommandError::InvalidParams(_)), "{error:?}");
            assert!(error.to_string().contains("clipboard cannot transfer project-owned part groups"), "{error}");
        }
    }
}

/// Copying a wire alone retains its route and frees both absent component endpoints.
#[test]
fn partial_copy_detaches_absent_endpoints_and_preserves_branches() {
    let mut source = fixture();
    let end = source.project().unwrap().wires()[0].endpoints()[1].inspect();
    source.apply(DRAW_WIRE, &json!({"from":end,"to":{"x_nm":40*GRID_NM,"y_nm":0},"bends":[],"expected_revision":source.revision()})).unwrap();
    let items = Selection { wires: source.project().unwrap().wires().iter().map(|w| w.id()).collect(), ..Selection::default() };
    let fragment = Fragment::from_text(&Fragment::capture(source.project().unwrap(), &items).unwrap().to_text().unwrap()).unwrap();
    assert_eq!(fragment.project.symbols().len(), 0);
    assert_eq!(fragment.project.wires()[0].endpoints()[1], fragment.project.wires()[1].endpoints()[0]);
    for (a, b) in source.project().unwrap().wires().iter().zip(fragment.project.wires()) {
        assert_eq!(source.project().unwrap().wire_path(a), fragment.project.wire_path(b));
        assert!(b.terminals().is_empty());
    }
}

/// Cutting a component must preserve unselected incident wiring and the removed component's
/// route coordinates. Undo restores both the component identity and terminal attachment.
#[test]
fn cut_keeps_unselected_incident_routes() {
    let mut source = fixture();
    let before = source.snapshot().unwrap();
    let items = Selection::one_symbol(before.symbols()[0].id());
    let result = source.execute(CUT, &json!({"items":items,"expected_revision":source.revision()})).unwrap();
    assert_eq!(Fragment::from_text(result["clipboard"].as_str().unwrap()).unwrap().counts(), (1, 0, 0));
    let after = source.snapshot().unwrap();
    assert_eq!(after.symbols().len(), 1);
    assert_eq!(after.wires().len(), 1);
    assert_eq!(before.wire_path(&before.wires()[0]), after.wire_path(&after.wires()[0]));
    assert!(matches!(after.wires()[0].endpoints()[0], WireEndpoint::Junction(_)));
    source.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&before, &source.snapshot().unwrap());
}

/// Stale requests, reference conflicts, corrupt/unsupported input and out-of-bounds placement
/// preserve the exact snapshot, revision, redo and allocation state.
#[test]
fn rejected_pastes_are_noops() {
    let mut source = fixture();
    let text = Fragment::capture(source.project().unwrap(), &all(&source)).unwrap().to_text().unwrap();
    let before = source.snapshot().unwrap();
    let revision = source.revision();
    for extra in [
        json!({"references":"preserve"}),
        json!({"x_nm":i64::MAX}),
        json!({"expected_revision":revision-1}),
        json!({"text":"plain external text"}),
        json!({"text":"{\"format\":\"pcbcraft-clipboard/99\"}"}),
    ] {
        let mut params = json!({"text":text,"x_nm":0,"y_nm":0,"expected_revision":revision});
        params.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        assert!(source.apply(PASTE, &params).is_err());
        assert!(Arc::ptr_eq(&before, &source.snapshot().unwrap()));
        assert_eq!(source.revision(), revision);
    }
    assert!(Fragment::from_text(&" ".repeat(MAX_BYTES + 1)).is_err());
}

/// Explicit destination sheets and reference preservation work across projects; missing targets
/// in multisheet projects are rejected rather than silently using the first sheet.
#[test]
fn paste_targets_the_requested_sheet_and_rotates_the_whole_fragment() {
    let source = fixture();
    let fragment = Fragment::capture(source.project().unwrap(), &all(&source)).unwrap();
    let text = fragment.to_text().unwrap();
    let mut target = Session::default();
    target.apply("project.new", &Value::Null).unwrap();
    target.apply(crate::sheets::CREATE_SHEET, &json!({"name":"Second","expected_revision":target.revision()})).unwrap();
    let second = target.project().unwrap().sheets().nth(1).unwrap().target;
    let params = json!({"text":text,"x_nm":0,"y_nm":0,"rotation":90,"references":"preserve","expected_revision":target.revision()});
    assert!(target.apply(PASTE, &params).is_err());
    let mut params = params;
    params["sheet"] = json!(second.id());
    target.apply(PASTE, &params).unwrap();
    assert!(target.project().unwrap().symbols().is_empty());
    let sheet = target.project().unwrap().for_sheet(second).unwrap();
    assert_eq!(sheet.symbols().len(), 2);
    assert_eq!(sheet.symbols()[1].position, Point { x_nm: 0, y_nm: -20 * GRID_NM });
    assert_eq!(sheet.symbols()[0].turns(), 1);
}

/// Exact package intent and terminal permutation survive a board-to-boardless copy without
/// introducing physical placements or consulting the receiving library catalog.
#[test]
fn copied_package_assignments_keep_the_pinned_mapping() {
    let mut source = fixture();
    let component = source.project().unwrap().components().next().unwrap().id();
    source.apply(crate::ASSIGN_FOOTPRINT,&json!({"component":component,"library":"basic-components","definition":"resistor-0402","definition_revision":4,"mapping":{"1":"2","2":"1"},"expected_revision":source.revision()})).unwrap();
    let text = Fragment::capture(source.project().unwrap(), &all(&source)).unwrap().to_text().unwrap();
    let mut target = Session::default();
    target.apply("project.new", &Value::Null).unwrap();
    target.apply(PASTE, &json!({"text":text,"x_nm":0,"y_nm":0,"expected_revision":target.revision()})).unwrap();
    let p = target.project().unwrap();
    assert!(p.board_target().is_none());
    assert_eq!(p.schematic_packages.assignments.len(), 1);
    assert_eq!(
        p.schematic_packages.assignments.values().next().unwrap().mapping,
        BTreeMap::from([("1".into(), "2".into()), ("2".into(), "1".into())])
    );
    assert_eq!(p.schematic_packages.definitions.len(), 1);
}

/// A package chosen by placing its footprint is reported like an assigned one, so Copy carries
/// it too: the pasted part keeps the package and mapping in another project and on the board.
#[test]
fn copied_placed_footprints_keep_their_package() {
    let mut source = fixture();
    source.apply(crate::board::identity::CREATE_BOARD, &json!({"expected_revision":source.revision()})).unwrap();
    let symbol = source.project().unwrap().symbols()[0].id();
    source
        .apply(
            crate::PLACE_FOOTPRINT,
            &json!({"symbol":symbol,"definition":"resistor-0805","pin_1_pad":2,"x_nm":0,"y_nm":0,"expected_revision":source.revision()}),
        )
        .unwrap();
    assert!(source.project().unwrap().board.assignments.is_empty());
    let items = Selection { symbols: BTreeSet::from([symbol]), ..Default::default() };
    let text = Fragment::capture(source.project().unwrap(), &items).unwrap().to_text().unwrap();
    let mut target = Session::default();
    target.apply("project.new", &Value::Null).unwrap();
    target.apply(PASTE, &json!({"text":text,"x_nm":0,"y_nm":0,"expected_revision":target.revision()})).unwrap();
    let p = target.project().unwrap();
    assert_eq!(p.schematic_packages.assignments.len(), 1);
    let assignment = p.schematic_packages.assignments.values().next().unwrap();
    assert_eq!(assignment.definition, "resistor-0805");
    assert_eq!(assignment.mapping, BTreeMap::from([("1".into(), "2".into()), ("2".into(), "1".into())]));
    source.apply(PASTE, &json!({"text":text,"x_nm":0,"y_nm":20*GRID_NM,"expected_revision":source.revision()})).unwrap();
    assert_eq!(source.project().unwrap().footprint_assignments().len(), 2);
}

/// A clipboard cannot replace an existing pinned library identity/revision with different content.
#[test]
fn conflicting_definition_content_cannot_be_pasted() {
    let mut source = fixture();
    let text = Fragment::capture(source.project().unwrap(), &all(&source)).unwrap().to_text().unwrap();
    let mut envelope: Envelope = serde_json::from_str(&text).unwrap();
    let definition = envelope.documents.iter_mut().find(|(path, _)| path.starts_with("library/symbols/")).unwrap().1;
    let mut data: Value = serde_json::from_str(definition).unwrap();
    data["name"] = json!("Different content with the same identity");
    *definition = data.to_string();
    let text = serde_json::to_string(&envelope).unwrap();
    assert!(Fragment::from_text(&text).is_ok());
    let before = source.snapshot().unwrap();
    assert!(source.apply(PASTE, &json!({"text":text,"x_nm":0,"y_nm":0,"expected_revision":source.revision()})).is_err());
    assert!(Arc::ptr_eq(&before, &source.snapshot().unwrap()));
}

/// Named nets retain deliberate global joining by default, with an explicit suffix isolating a
/// pasted circuit. Invalid suffixes fail atomically rather than silently truncating names.
#[test]
fn pasted_label_names_and_rotations_follow_the_options() {
    let mut source = fixture();
    source
        .apply(
            crate::net_labels::ADD,
            &json!({"name":"SUPPLY","style":"global","x_nm":0,"y_nm":0,"rotation":90,"expected_revision":source.revision()}),
        )
        .unwrap();
    let text = Fragment::capture(source.project().unwrap(), &all(&source)).unwrap().to_text().unwrap();
    source
        .apply(PASTE, &json!({"text":text,"x_nm":0,"y_nm":30*GRID_NM,"rotation":90,"net_name_suffix":"_B","expected_revision":source.revision()}))
        .unwrap();
    let label = source.project().unwrap().net_labels().last().unwrap();
    assert_eq!(label.name, "SUPPLY_B");
    assert_eq!(label.rotation, 180);
    let before = source.snapshot().unwrap();
    assert!(source.apply(PASTE, &json!({"text":text,"x_nm":0,"y_nm":0,"net_name_suffix":"\n","expected_revision":source.revision()})).is_err());
    assert!(Arc::ptr_eq(&before, &source.snapshot().unwrap()));
}

/// The sheet format each sheet of a session's project is written with.
fn sheet_formats(s: &Session) -> Vec<String> {
    let documents = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    documents
        .iter()
        .filter(|(path, _)| path.starts_with("sheets/"))
        .map(|(_, bytes)| serde_json::from_slice::<Value>(bytes).unwrap()["format"].as_str().unwrap().to_owned())
        .collect()
}

/// A copied bus label pastes into another project as a bus, and the destination sheet keeps its
/// sheet format, because a bus label is an optional record. A net-name suffix cannot rename a
/// bus, so that paste is refused whole with a message that names the bus, and nothing changes.
#[test]
fn bus_labels_copy_and_paste_but_refuse_a_suffix() {
    let mut source = fixture();
    source
        .apply(crate::net_labels::ADD, &json!({"name":"D[0..7]","style":"bus","x_nm":0,"y_nm":-10*GRID_NM,"expected_revision":source.revision()}))
        .unwrap();
    let text = Fragment::capture(source.project().unwrap(), &all(&source)).unwrap().to_text().unwrap();
    let mut destination = Session::default();
    destination.apply("project.new", &json!({"name":"Clipboard destination"})).unwrap();
    assert_eq!(sheet_formats(&destination), [persistence::CURRENT_SHEET_FORMAT]);
    destination.apply(PASTE, &json!({"text":text,"x_nm":0,"y_nm":0,"expected_revision":destination.revision()})).unwrap();
    let project = destination.project().unwrap();
    let bus = project.net_labels().iter().find(|label| label.style == crate::net_labels::Style::Bus).unwrap();
    assert_eq!(bus.name, "D[0..7]");
    assert_eq!(sheet_formats(&destination), [persistence::CURRENT_SHEET_FORMAT]);

    let before = destination.snapshot().unwrap();
    let params = json!({"text":text,"x_nm":0,"y_nm":30*GRID_NM,"net_name_suffix":"_B","expected_revision":destination.revision()});
    let error = destination.apply(PASTE, &params).unwrap_err().to_string();
    assert!(error.contains("A net-name suffix cannot rename bus label D[0..7]; paste without a suffix, then rename the bus"), "{error}");
    assert!(Arc::ptr_eq(&before, &destination.snapshot().unwrap()));
}

/// Native power names use component values, so suffix isolation must cover them as well as text labels.
#[test]
fn copied_power_symbols_receive_the_net_name_suffix() {
    let mut source = Session::default();
    source.apply("project.new", &Value::Null).unwrap();
    let definition = source.libraries.latest_symbol("power", "gnd").unwrap();
    source.apply(PLACE_SYMBOL,&json!({"library":"power","definition":"gnd","definition_revision":definition.revision(),"definition_digest":crate::library::sources::symbol_digest(&definition).unwrap(),"x_nm":0,"y_nm":0,"value":"GND","expected_revision":source.revision()})).unwrap();
    let text = Fragment::capture(source.project().unwrap(), &all(&source)).unwrap().to_text().unwrap();
    source.apply(PASTE, &json!({"text":text,"x_nm":10*GRID_NM,"y_nm":0,"net_name_suffix":"_B","expected_revision":source.revision()})).unwrap();
    let project = source.project().unwrap();
    let pasted = project.symbols().last().unwrap();
    assert_eq!(project.value(pasted), "GND_B");
    assert_ne!(project.reference(&project.symbols()[0]), project.reference(pasted));
}

/// Marked fragments adopt storage/occurrence metadata on the candidate before codec validation,
/// even when the destination is an unchanged project/14. Undo restores its old metadata.
#[test]
fn marked_paste_adopts_legacy_destination_before_validation() {
    for kind in ["pin", "wire", "both"] {
        let mut source = fixture();
        if kind != "wire" {
            let part = source.project().unwrap().symbols()[0].component_id();
            source
                .apply(crate::no_connect::SET, &json!({"target":{"part":part,"terminal":"1"},"marked":true,"expected_revision":source.revision()}))
                .unwrap();
        }
        if kind != "pin" {
            source.apply(DRAW_WIRE,&json!({"from":{"x_nm":-20*GRID_NM,"y_nm":20*GRID_NM},"to":{"x_nm":20*GRID_NM,"y_nm":20*GRID_NM},"bends":[],"expected_revision":source.revision()})).unwrap();
            let target = source.project().unwrap().wire_end_targets().find(|(_, at)| at.y_nm == 20 * GRID_NM).unwrap().0;
            source.apply(crate::no_connect::SET, &json!({"target":target,"marked":true,"expected_revision":source.revision()})).unwrap();
        }
        let copied = source.execute(COPY, &json!({"items":all(&source),"expected_revision":source.revision()})).unwrap();
        let legacy = persistence::decode(include_bytes!("../../../app/tests/fixtures/two-resistors.pc")).unwrap().with_board_folders(".").unwrap();
        let docs = persistence::historical_documents(Arc::new(legacy.clone()), "pcbcraft-project/14");
        assert_eq!(serde_json::from_slice::<Value>(&docs["project.json"]).unwrap()["format"], "pcbcraft-project/14");
        let mut target = Session::default();
        target.open_snapshot(Arc::new(legacy));
        let before = target.snapshot().unwrap();
        target.apply(PASTE, &json!({"text":copied["clipboard"],"x_nm":0,"y_nm":40*GRID_NM,"expected_revision":target.revision()})).unwrap();
        let after = target.snapshot().unwrap();
        assert!(after.has_sheet_occurrences());
        assert_eq!(after.no_connect_count(), if kind == "both" { 2 } else { 1 });
        let saved = persistence::encode_documents(after.clone()).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&saved["project.json"]).unwrap()["format"], crate::persistence::CURRENT_PROJECT_FORMAT);
        assert_eq!(persistence::encode_documents(persistence::decode_documents(&saved).unwrap()).unwrap(), saved);
        target.apply("edit.undo", &Value::Null).unwrap();
        crate::assert_same_content(&before, &target.snapshot().unwrap());
        assert!(!target.project().unwrap().has_sheet_occurrences());
        target.apply("edit.redo", &Value::Null).unwrap();
        crate::assert_same_content(&after, &target.snapshot().unwrap());
    }
}

/// Reference-preserving paste allocates an unused destination-local internal reference number
/// when display-only annotation or renaming causes internal numbers to collide without a
/// displayed-reference collision, while still rejecting actual displayed-reference collisions.
#[test]
fn preserve_references_reallocates_colliding_internal_numbers_and_rejects_shown_collisions() {
    let mut source = Session::default();
    source.apply("project.new", &json!({"name":"Annotated source"})).unwrap();
    for x in [0, 20 * GRID_NM, 40 * GRID_NM] {
        source.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":x,"y_nm":0,"expected_revision":source.revision()})).unwrap();
    }
    let first = source.project().unwrap().symbols()[0].id();
    source.apply(CUT, &json!({"items":Selection::one_symbol(first),"expected_revision":source.revision()})).unwrap();
    let placeholder = source.project().unwrap().symbols()[0].id();
    source
        .apply(crate::SET_SYMBOL_FIELDS, &json!({"symbol":placeholder,"reference":"R?","value":"10k","expected_revision":source.revision()}))
        .unwrap();
    let preview = source.execute(crate::annotation::PREVIEW, &json!({})).unwrap();
    source.apply(crate::annotation::APPLY, &json!({"token":preview["token"]})).unwrap();
    let source_parts: Vec<_> = source.project().unwrap().components().map(|c| (c.reference().to_owned(), c.reference_number)).collect();
    assert_eq!(source_parts, vec![("R1".into(), 2), ("R3".into(), 3)]);
    let copied = source.execute(COPY, &json!({"items":all(&source),"expected_revision":source.revision()})).unwrap();
    let text = copied["clipboard"].as_str().unwrap();

    let mut destination = Session::default();
    destination.apply("project.new", &json!({"name":"Destination"})).unwrap();
    for x in [0, 20 * GRID_NM, 40 * GRID_NM] {
        destination.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":x,"y_nm":0,"expected_revision":destination.revision()})).unwrap();
    }
    let first = destination.project().unwrap().symbols()[0].id();
    destination.apply(CUT, &json!({"items":Selection::one_symbol(first),"expected_revision":destination.revision()})).unwrap();
    let dest_symbols: Vec<_> = destination.project().unwrap().symbols().iter().map(crate::SymbolPlacement::id).collect();
    for (symbol, reference) in dest_symbols.iter().zip(["R9", "R10"]) {
        let rev = destination.revision();
        destination.apply(crate::SET_SYMBOL_FIELDS, &json!({"symbol":symbol,"reference":reference,"value":"1k","expected_revision":rev})).unwrap();
    }
    let dest_before: Vec<_> = destination.project().unwrap().components().map(|c| (c.reference().to_owned(), c.reference_number)).collect();
    assert_eq!(dest_before, vec![("R9".into(), 2), ("R10".into(), 3)]);

    // Actual displayed-reference collisions are still refused even when the copied internal number is free.
    let mut collider = Session::default();
    collider.apply("project.new", &json!({"name":"Collider"})).unwrap();
    collider.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":collider.revision()})).unwrap();
    let collider_sym = collider.project().unwrap().symbols()[0].id();
    collider
        .apply(crate::SET_SYMBOL_FIELDS, &json!({"symbol":collider_sym,"reference":"R9","value":"1k","expected_revision":collider.revision()}))
        .unwrap();
    let collider_copied = collider.execute(COPY, &json!({"items":all(&collider),"expected_revision":collider.revision()})).unwrap();
    let collider_text = collider_copied["clipboard"].as_str().unwrap();
    let before_collision = destination.snapshot().unwrap();
    let err = destination
        .apply(PASTE, &json!({"text":collider_text,"x_nm":0,"y_nm":40*GRID_NM,"references":"preserve","expected_revision":destination.revision()}))
        .unwrap_err();
    assert!(err.to_string().contains("reference R9 already exists"), "{err}");
    assert!(Arc::ptr_eq(&before_collision, &destination.snapshot().unwrap()));

    destination
        .apply(PASTE, &json!({"text":text,"x_nm":0,"y_nm":20*GRID_NM,"references":"preserve","expected_revision":destination.revision()}))
        .unwrap();
    let after = destination.snapshot().unwrap();
    let mut parts: Vec<_> = after.components().map(|c| (c.reference().to_owned(), c.reference_number)).collect();
    parts.sort();
    assert_eq!(parts, vec![("R1".into(), 1), ("R10".into(), 3), ("R3".into(), 4), ("R9".into(), 2)]);
    let docs = persistence::encode_documents(after.clone()).unwrap();
    assert_eq!(persistence::encode_documents(persistence::decode_documents(&docs).unwrap()).unwrap(), docs);

    // Subsequent normal placement continues cleanly without colliding with preserved references or numbers.
    let rev = destination.revision();
    destination.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":60*GRID_NM,"y_nm":0,"expected_revision":rev})).unwrap();
    assert_eq!(destination.project().unwrap().components().last().unwrap().reference(), "R5");
}
