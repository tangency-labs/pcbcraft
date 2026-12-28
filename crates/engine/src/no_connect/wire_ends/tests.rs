use super::*;
use crate::{DRAW_WIRE, MOVE_JUNCTION, PLACE_SYMBOL, persistence};

/// Original resistor plus one authored open wire; both the pin and wire endpoint are real IDs.
fn stub() -> (Session, WireTarget) {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let pin = s.project().unwrap().symbols()[0].terminals()[0];
    s.apply(DRAW_WIRE, &json!({"from":pin.inspect(),"to":{"x_nm":-25_400_000,"y_nm":0},"bends":[],"expected_revision":s.revision()})).unwrap();
    let target = s.project().unwrap().wire_end_targets().next().unwrap().0;
    (s, target)
}

/// Use the public revision-checked command rather than mutating fixture data.
fn mark(s: &mut Session, target: &WireTarget, marked: bool) {
    s.apply(SET, &json!({"target":target,"marked":marked,"expected_revision":s.revision()})).unwrap();
}

/// A flag silences only its end's dangling warning, retaining unrelated unconnected pins and
/// the actual netlist. Invalid/stale commands are atomic; no-op, undo and redo retain identity.
#[test]
fn wire_no_connect_intent_controls_only_dangling_findings() {
    let (mut s, target) = stub();
    let before = s.snapshot().unwrap();
    let before_graph = before.electrical_connectivity().inspect();
    let report = before.check_no_connects(s.revision());
    assert_eq!(report.wire_findings.len(), 1);
    assert_eq!(report.wire_findings[0].rule, "dangling_wire");
    mark(&mut s, &target, true);
    let marked = s.snapshot().unwrap();
    let report = marked.check_no_connects(s.revision());
    assert_eq!(report.wire_markers.len(), 1);
    assert_eq!(report.wire_markers[0].target, target);
    assert!(report.wire_markers[0].issues.is_empty());
    assert!(report.wire_findings.is_empty());
    assert_eq!(report.findings.len(), 1, "the other unconnected resistor pin still needs attention");
    assert_eq!(marked.electrical_connectivity().inspect(), before_graph);
    let revision = s.revision();
    mark(&mut s, &target, true);
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&marked, &s.snapshot().unwrap()));
    for params in [
        json!({"target":target,"marked":false,"expected_revision":revision-1}),
        json!({"target":{"junction":"junction-999999"},"marked":true,"expected_revision":revision}),
        json!({"target":{"junction":target.junction,"extra":true},"marked":true,"expected_revision":revision}),
    ] {
        assert!(s.apply(SET, &params).is_err());
        assert!(Arc::ptr_eq(&marked, &s.snapshot().unwrap()));
        assert_eq!(s.revision(), revision);
    }
    s.apply("edit.undo", &json!({})).unwrap();
    crate::assert_same_content(&before, &s.snapshot().unwrap());
    s.apply("edit.redo", &json!({})).unwrap();
    crate::assert_same_content(&marked, &s.snapshot().unwrap());
}

/// Sheet/8 carries stable wire-end IDs together with project/19, with exact native round trips,
/// rejection of old headers/null/duplicates/foreign ends, and deterministic marker removal.
#[test]
fn wire_no_connect_storage_roundtrips_and_rejects_invalid_records() {
    let (mut s, target) = stub();
    let before = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    mark(&mut s, &target, true);
    let p = s.snapshot().unwrap();
    assert!(persistence::encode(p.clone()).is_err());
    let docs = persistence::encode_documents(p.clone()).unwrap();
    let sheet_path = docs.keys().find(|path| path.starts_with("sheets/")).unwrap().clone();
    let sheet: Value = serde_json::from_slice(&docs[&sheet_path]).unwrap();
    assert_eq!(sheet["format"], crate::persistence::CURRENT_SHEET_FORMAT);
    let entry: Value = serde_json::from_slice(&docs["project.json"]).unwrap();
    assert_eq!(entry["format"], crate::persistence::CURRENT_PROJECT_FORMAT);
    let folder = persistence::decode_documents(&docs).unwrap();
    let archive = persistence::decode_packed(&persistence::encode_packed(p).unwrap()).unwrap().project;
    for reopened in [folder, archive] {
        assert_eq!(persistence::encode_documents(reopened.clone()).unwrap(), docs);
        s.open_snapshot(reopened);
        assert_eq!(s.project().unwrap().check_no_connects(s.revision()).wire_markers[0].target, target);
        mark(&mut s, &target, false);
        assert_eq!(persistence::encode_documents(s.snapshot().unwrap()).unwrap()[&sheet_path], before[&sheet_path]);
    }
    for records in [Value::Null, json!([]), json!([target.ordinal().unwrap(), target.ordinal().unwrap()]), json!([999999])] {
        let mut bad = docs.clone();
        let mut value = sheet.clone();
        value["no_connect_ends"] = records;
        bad.insert(sheet_path.clone(), serde_json::to_vec(&value).unwrap());
        assert!(persistence::decode_documents(&bad).is_err());
    }
    // Sheet/6 needs neither paper nor generated legs, so the refusal must be the wire-end rule.
    let mut old = docs.clone();
    let mut value = sheet;
    value["format"] = json!("pcbcraft-sheet/6");
    value.as_object_mut().unwrap().remove("page").unwrap();
    old.insert(sheet_path.clone(), serde_json::to_vec(&value).unwrap());
    let error = persistence::decode_documents(&old).map(|_| ()).unwrap_err();
    assert!(error.to_string().contains("No-connect wire ends require sheet format 8"), "{error}");
}

/// The marker follows moved endpoints and copied IDs. New wires at the marked end are
/// rejected; deleting its owning wire removes the marker and Undo restores it.
#[test]
fn wire_no_connect_moves_copies_and_blocks_new_connections() {
    let (mut s, target) = stub();
    mark(&mut s, &target, true);
    s.apply(MOVE_JUNCTION, &json!({"junction":target.junction,"to":{"x_nm":-38_100_000,"y_nm":0},"expected_revision":s.revision()})).unwrap();
    let p = s.snapshot().unwrap();
    assert_eq!(p.check_no_connects(s.revision()).wire_markers[0].appearance.at.x_nm, -38_100_000);
    let wire = p.wires()[0].id();
    let text = crate::clipboard::Fragment::capture(&p, &crate::selection::Selection::one_wire(wire.clone())).unwrap().to_text().unwrap();
    s.apply(crate::clipboard::PASTE, &json!({"text":text,"x_nm":0,"y_nm":25_400_000,"rotation":90,"expected_revision":s.revision()})).unwrap();
    let report = s.project().unwrap().check_no_connects(s.revision());
    assert_eq!(report.wire_markers.len(), 2);
    assert_ne!(report.wire_markers[0].target, report.wire_markers[1].target);
    assert_eq!(report.wire_markers[0].target, target);
    s.apply("edit.undo", &json!({})).unwrap();
    let protected = s.snapshot().unwrap();
    assert!(
        s.apply(
            DRAW_WIRE,
            &json!({"from":{"junction":target.junction},"to":{"x_nm":-50_800_000,"y_nm":0},"bends":[],"expected_revision":s.revision()})
        )
        .is_err()
    );
    assert!(Arc::ptr_eq(&protected, &s.snapshot().unwrap()));
    s.apply(crate::DELETE_WIRE, &json!({"wire":wire,"expected_revision":s.revision()})).unwrap();
    assert_eq!(s.project().unwrap().check_no_connects(s.revision()).wire_markers.len(), 0);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(s.project().unwrap().check_no_connects(s.revision()).wire_markers.len(), 1);
}

/// An end can belong to a named net without making the physical endpoint cease to be free.
/// Only a label exactly on the end supplies its own termination; naming does not hide an open end.
#[test]
fn wire_no_connect_named_net_and_open_end_remain_independent() {
    let (mut s, target) = stub();
    let pin_at = s.project().unwrap().symbols()[0].pins()[0];
    s.apply(crate::net_labels::ADD, &json!({"name":"SPARE","style":"global","x_nm":pin_at.x_nm,"y_nm":pin_at.y_nm,"expected_revision":s.revision()}))
        .unwrap();
    assert_eq!(s.project().unwrap().check_no_connects(s.revision()).wire_findings.len(), 1);
    let before = s.snapshot().unwrap();
    let graph = before.electrical_connectivity().inspect();
    mark(&mut s, &target, true);
    let after = s.snapshot().unwrap();
    assert!(after.check_no_connects(s.revision()).wire_markers[0].issues.is_empty());
    assert_eq!(after.electrical_connectivity().inspect(), graph);
    mark(&mut s, &target, false);
    s.apply(crate::net_labels::ADD, &json!({"name":"SPARE","style":"global","x_nm":-25_400_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    assert!(s.project().unwrap().check_no_connects(s.revision()).wire_findings.is_empty());
}

/// Root routes and every descendant retain their own marker IDs when an entire subtree is
/// duplicated. Ownership is remapped independently and remains exact through save and undo.
#[test]
fn wire_no_connect_hierarchy_clipboard_preserves_root_and_descendant_intent() {
    let (mut s, root_target) = stub();
    mark(&mut s, &root_target, true);
    let root = s.project().unwrap().sheet_target();
    s.apply(crate::hierarchy::CREATE_CHILD, &json!({"sheet":root.id(),"name":"Child","x_nm":50_800_000,"y_nm":0,"expected_revision":s.revision()}))
        .unwrap();
    let child = s.project().unwrap().sheets().find(|sheet| sheet.name == "Child").unwrap().target;
    s.apply(
        DRAW_WIRE,
        &json!({"sheet":child.id(),"from":{"x_nm":0,"y_nm":0},"to":{"x_nm":25_400_000,"y_nm":0},"bends":[],"expected_revision":s.revision()}),
    )
    .unwrap();
    let child_target = s.project().unwrap().for_sheet(child).unwrap().wire_end_targets().next().unwrap().0;
    mark(&mut s, &child_target, true);
    let p = s.snapshot().unwrap();
    let block = p.subsheets[0].id;
    let copied = s.execute(crate::clipboard::COPY, &json!({"sheet":root.id(),"items":crate::selection::Selection::one_wire(p.wires()[0].id()),"objects":[format!("sheet-symbol-{block}")],"expected_revision":s.revision()})).unwrap();
    s.apply(
        crate::clipboard::PASTE,
        &json!({"sheet":root.id(),"text":copied["clipboard"],"x_nm":0,"y_nm":50_800_000,"expected_revision":s.revision()}),
    )
    .unwrap();
    let after = s.snapshot().unwrap();
    let report = after.check_no_connects(s.revision());
    assert_eq!(report.wire_markers.len(), 4);
    let ids: BTreeSet<_> = report.wire_markers.iter().map(|marker| &marker.target.junction).collect();
    assert_eq!(ids.len(), 4);
    assert!(report.wire_markers.iter().all(|marker| marker.issues.is_empty()));
    assert_eq!(report.wire_markers.iter().filter(|marker| marker.appearance.sheet == root).count(), 2);
    let docs = persistence::encode_documents(after.clone()).unwrap();
    assert_eq!(persistence::encode_documents(persistence::decode_documents(&docs).unwrap()).unwrap(), docs);
    // A valid junction owned by another sheet must not be accepted as a local attachment.
    let root_path = format!("sheets/{}.json", root.id());
    let mut foreign = docs.clone();
    let mut value: Value = serde_json::from_slice(&foreign[&root_path]).unwrap();
    value["no_connect_ends"] = json!([child_target.ordinal().unwrap()]);
    foreign.insert(root_path, serde_json::to_vec(&value).unwrap());
    assert!(persistence::decode_documents(&foreign).is_err());
    s.apply("edit.undo", &json!({})).unwrap();
    crate::assert_same_content(&p, &s.snapshot().unwrap());
    s.apply("edit.redo", &json!({})).unwrap();
    crate::assert_same_content(&after, &s.snapshot().unwrap());
}

/// Pin and wire markers cannot hide existing physical board violations or change its netlist.
#[test]
fn wire_no_connect_and_pin_intent_preserve_physical_drc_findings() {
    let mut s = crate::board::track::tests::routed_fixture();
    s.apply(
        DRAW_WIRE,
        &json!({"from":{"x_nm":-100_000_000,"y_nm":0},"to":{"x_nm":-80_000_000,"y_nm":0},"bends":[],"expected_revision":s.revision()}),
    )
    .unwrap();
    let before = s.snapshot().unwrap();
    let wire_target = before.wire_end_targets().next().unwrap().0;
    let terminal = before.symbols()[0].terminals()[0];
    let pin_target = before.no_connect_target(terminal).unwrap();
    let board = before.board_target().unwrap();
    let drc = before.board_view(board).unwrap().check_design(Default::default());
    assert!(drc.total > 0);
    let graph = before.electrical_connectivity().inspect();
    mark(&mut s, &wire_target, true);
    s.apply(SET, &json!({"target":pin_target,"marked":true,"expected_revision":s.revision()})).unwrap();
    let after = s.snapshot().unwrap();
    assert_eq!(after.electrical_connectivity().inspect(), graph);
    assert_eq!(after.board_view(board).unwrap().check_design(Default::default()), drc);
    assert_eq!(after.check_no_connects(s.revision()).markers[0].issues, ["no_connect_connected"]);
}

/// A mixed marker selection deletes only intent in one history entry; stale, missing and
/// malformed selections fail atomically, and native saves retain the resulting marker removal.
#[test]
fn no_connect_selection_delete_preserves_owners_and_roundtrips() {
    use crate::selection::Selection;
    let (mut s, wire) = stub();
    mark(&mut s, &wire, true);
    let p = s.snapshot().unwrap();
    let pin = p.no_connect_target(p.symbols()[0].terminals()[1]).unwrap();
    s.apply(SET, &json!({"target":pin,"marked":true,"expected_revision":s.revision()})).unwrap();
    let before = s.snapshot().unwrap();
    let items = Selection { no_connects: [Attachment::Pin(pin.clone()), Attachment::WireEnd(wire.clone())].into(), ..Default::default() };
    assert_eq!(Selection::parse(&json!(items)), Some(items.clone()));
    assert_eq!(items.len(), 2);
    let revision = s.revision();
    for params in [
        json!({"items":items,"expected_revision":revision-1}),
        json!({"items":{"symbols":[],"wires":[],"no_connects":[pin.clone(),pin.clone()]},"expected_revision":revision}),
        json!({"items":{"symbols":[],"wires":[],"no_connects":[{"junction":"junction-99999"}]},"expected_revision":revision}),
        json!({"items":{"symbols":[],"wires":[],"no_connects":[{"part":pin.part,"terminal":pin.terminal,"extra":true}]},"expected_revision":revision}),
    ] {
        assert!(s.apply(crate::DELETE_ITEMS, &params).is_err());
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    }
    for command in [crate::MOVE_ITEMS, crate::clipboard::COPY] {
        assert!(s.execute(command, &json!({"items":items,"dx_nm":12_700_000,"dy_nm":0,"expected_revision":revision})).is_err());
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    }
    s.apply(crate::DELETE_ITEMS, &json!({"items":items,"expected_revision":revision})).unwrap();
    let after = s.snapshot().unwrap();
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(after.symbols(), before.symbols());
    assert_eq!(after.wires(), before.wires());
    assert_eq!(after.junctions, before.junctions);
    assert_eq!(after.electrical_connectivity().inspect(), before.electrical_connectivity().inspect());
    assert_eq!(after.check_no_connects(s.revision()).total_markers, 0);
    let docs = persistence::encode_documents(after.clone()).unwrap();
    let reopened = persistence::decode_documents(&docs).unwrap();
    assert_eq!(reopened.check_no_connects(0).total_markers, 0);
    assert_eq!(reopened.wires(), before.wires());
    assert_eq!(persistence::encode_documents(reopened).unwrap(), docs);
    s.apply("edit.undo", &json!({})).unwrap();
    crate::assert_same_content(&before, &s.snapshot().unwrap());
    s.apply("edit.redo", &json!({})).unwrap();
    crate::assert_same_content(&after, &s.snapshot().unwrap());
}

/// Marker selection stays within the addressed sheet; grouping with its owner keeps normal
/// copy/move behavior, while deletion of both an owner and its mark is still a single edit.
#[test]
fn no_connect_selection_respects_sheet_and_owner_scope() {
    use crate::selection::Selection;
    let (mut s, target) = stub();
    mark(&mut s, &target, true);
    let before = s.snapshot().unwrap();
    let mut items = Selection::one_no_connect(Attachment::WireEnd(target));
    items.wires.insert(before.wires()[0].id());
    s.apply(crate::MOVE_ITEMS, &json!({"items":items,"dx_nm":0,"dy_nm":12_700_000,"expected_revision":s.revision()})).unwrap();
    let moved = s.snapshot().unwrap();
    assert_eq!(moved.check_no_connects(0).wire_markers[0].appearance.at.y_nm, 12_700_000);
    let fragment = crate::clipboard::Fragment::capture(&moved, &items).unwrap();
    assert_eq!(crate::clipboard::Fragment::from_text(&fragment.to_text().unwrap()).unwrap().project.check_no_connects(0).total_markers, 1);
    let root = moved.sheet_target();
    s.apply(crate::sheets::CREATE_SHEET, &json!({"name":"Other","expected_revision":s.revision()})).unwrap();
    let other = s.project().unwrap().sheets().find(|sheet| sheet.target != root).unwrap().target;
    let snapshot = s.snapshot().unwrap();
    assert!(s.apply(crate::DELETE_ITEMS, &json!({"sheet":other.id(),"items":items,"expected_revision":s.revision()})).is_err());
    assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
    s.apply(crate::DELETE_ITEMS, &json!({"sheet":root.id(),"items":items,"expected_revision":s.revision()})).unwrap();
    assert!(s.project().unwrap().wires().is_empty());
    assert_eq!(s.project().unwrap().check_no_connects(0).total_markers, 0);
    s.apply("edit.undo", &json!({})).unwrap();
    crate::assert_same_content(&snapshot, &s.snapshot().unwrap());
}

/// All public wire-creation targets obey one point-based rule, preventing coordinate aliases
/// and wire/at endpoint targeting from bypassing pin or wire-end termination intent.
#[test]
fn no_connect_blocks_new_wire_commands_atomically_until_removed() {
    let (mut s, wire) = stub();
    let p = s.snapshot().unwrap();
    let pin = p.symbols()[0].terminals()[1];
    let pin_target = p.no_connect_target(pin).unwrap();
    mark(&mut s, &wire, true);
    s.apply(SET, &json!({"target":pin_target,"marked":true,"expected_revision":s.revision()})).unwrap();
    let before = s.snapshot().unwrap();
    let docs = persistence::encode_documents(before.clone()).unwrap();
    let revision = s.revision();
    let wire_at = before.check_no_connects(revision).wire_markers[0].appearance.at;
    let pin_at = before.terminal_position(pin).unwrap();
    for target in
        [pin.inspect(), json!(pin_at), json!({"junction":wire.junction}), json!(wire_at), json!({"wire":before.wires()[0].id(),"at":wire_at})]
    {
        for reverse in [false, true] {
            for auto_heal in [false, true] {
                let far = json!({"x_nm":-100_000_000,"y_nm":0});
                let (from, to) = if reverse { (far, target.clone()) } else { (target.clone(), far) };
                let error =
                    s.apply(DRAW_WIRE, &json!({"from":from,"to":to,"bends":[],"auto_heal":auto_heal,"expected_revision":revision})).unwrap_err();
                assert!(error.to_string().contains(WIRE_BLOCKED), "{error}");
                assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
                assert_eq!(s.revision(), revision);
            }
        }
    }
    let other = before.symbols()[0].terminals()[0];
    assert!(
        s.apply(crate::CONNECT_PINS, &json!({"from":pin.inspect(),"to":other.inspect(),"expected_revision":revision}))
            .unwrap_err()
            .to_string()
            .contains(WIRE_BLOCKED)
    );
    assert_eq!(persistence::encode_documents(s.snapshot().unwrap()).unwrap(), docs);
    s.apply(SET, &json!({"target":pin_target,"marked":false,"expected_revision":s.revision()})).unwrap();
    s.apply(DRAW_WIRE, &json!({"from":pin.inspect(),"to":{"x_nm":100_000_000,"y_nm":0},"bends":[],"expected_revision":s.revision()})).unwrap();
    assert_eq!(s.project().unwrap().check_no_connects(0).total_markers, 1);
}

/// Neither a marked moving source nor a marked destination may be attached by endpoint
/// dragging. A rejected drop preserves geometry, intent and history in either cleanup mode.
#[test]
fn no_connect_blocks_endpoint_attachment_in_both_directions() {
    let (mut s, target) = stub();
    s.apply(DRAW_WIRE, &json!({"from":{"x_nm":50_800_000,"y_nm":0},"to":{"x_nm":76_200_000,"y_nm":0},"bends":[],"expected_revision":s.revision()}))
        .unwrap();
    let other = s.project().unwrap().wire_end_targets().find(|(_, at)| at.x_nm == 50_800_000).unwrap().0;
    mark(&mut s, &target, true);
    let before = s.snapshot().unwrap();
    for auto_heal in [false, true] {
        for (source, to) in
            [(other.junction.clone(), json!({"junction":target.junction})), (target.junction.clone(), json!({"junction":other.junction}))]
        {
            let error = s
                .apply(crate::ATTACH_JUNCTION, &json!({"junction":source,"to":to,"auto_heal":auto_heal,"expected_revision":s.revision()}))
                .unwrap_err();
            assert!(error.to_string().contains(WIRE_BLOCKED), "{error}");
            assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        }
    }
    mark(&mut s, &target, false);
    s.apply(crate::ATTACH_JUNCTION, &json!({"junction":other.junction,"to":{"junction":target.junction},"expected_revision":s.revision()})).unwrap();
}

/// Older saved projects can retain a connected marker. Preserve and report that evidence on
/// reopen; the new editing policy must not silently erase it or accept additional attachments.
#[test]
fn legacy_wire_no_connect_conflicts_reopen_without_losing_intent() {
    let (mut s, target) = stub();
    mark(&mut s, &target, true);
    mark(&mut s, &target, false);
    s.apply(DRAW_WIRE,&json!({"from":{"junction":target.junction},"to":{"x_nm":-50_800_000,"y_nm":0},"bends":[],"auto_heal":false,"expected_revision":s.revision()})).unwrap();
    // Retain the intent bit as written by the prior editor policy; topology is command-built.
    let mut retained = (*s.snapshot().unwrap()).clone();
    Arc::make_mut(&mut retained.sheet_mut().no_connect_ends).insert(target.ordinal().unwrap());
    let docs = persistence::encode_documents(Arc::new(retained)).unwrap();
    let reopened = persistence::decode_documents(&docs).unwrap();
    let report = reopened.check_no_connects(0);
    assert_eq!(report.wire_markers[0].target, target);
    assert_eq!(report.wire_markers[0].issues, ["no_connect_not_dangling"]);
    assert_eq!(persistence::encode_documents(reopened).unwrap(), docs);
}

/// A label exactly on a marked end connects it, so the mark is reported as a conflict, as a
/// second wire on the end is; a label elsewhere on the net leaves the mark valid.
#[test]
fn a_label_on_a_marked_wire_end_is_a_conflict() {
    let (mut s, target) = stub();
    mark(&mut s, &target, true);
    let pin_at = s.project().unwrap().symbols()[0].pins()[0];
    s.apply(crate::net_labels::ADD, &json!({"name":"SPARE","style":"local","x_nm":pin_at.x_nm,"y_nm":pin_at.y_nm,"expected_revision":s.revision()}))
        .unwrap();
    let report = s.project().unwrap().check_no_connects(s.revision());
    assert!(report.wire_markers[0].issues.is_empty(), "{:?}", report.wire_markers);
    s.apply(crate::net_labels::ADD, &json!({"name":"SPARE","style":"local","x_nm":-25_400_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let report = s.project().unwrap().check_no_connects(s.revision());
    assert_eq!(report.wire_markers[0].issues, ["no_connect_not_dangling"], "{:?}", report.wire_markers);
    assert_eq!(report.wire_findings.len(), 1);
    assert_eq!(report.wire_findings[0].rule, "no_connect_not_dangling");
}

/// The canvas colours a wire-end mark from `wire_end_marks`, which must agree with ERC: no
/// conflict for a free marked end or a label elsewhere on the net, a conflict once a label sits
/// exactly on the end.
#[test]
fn wire_end_marks_flags_a_label_on_a_marked_end() {
    let (mut s, target) = stub();
    mark(&mut s, &target, true);
    let conflicts = |s: &Session| s.project().unwrap().wire_end_marks().map(|(end, _, conflict)| (end, conflict)).collect::<Vec<_>>();
    assert_eq!(conflicts(&s), [(target.clone(), false)]);
    let pin_at = s.project().unwrap().symbols()[0].pins()[0];
    s.apply(crate::net_labels::ADD, &json!({"name":"SPARE","style":"local","x_nm":pin_at.x_nm,"y_nm":pin_at.y_nm,"expected_revision":s.revision()}))
        .unwrap();
    assert_eq!(conflicts(&s), [(target.clone(), false)]);
    s.apply(crate::net_labels::ADD, &json!({"name":"SPARE","style":"local","x_nm":-25_400_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    assert_eq!(conflicts(&s), [(target, true)]);
}
