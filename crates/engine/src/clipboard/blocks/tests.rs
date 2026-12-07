use super::*;
use crate::{WireEndpoint, hierarchy, net_labels, schematic::GRID_NM, sheet_text};
use std::collections::BTreeSet;

/// Apply a fixture edit using the public catalog and current revision.
fn apply(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

/// Connect two named schematic endpoints using an explicit Manhattan path.
fn connect(session: &mut Session, sheet: SheetTarget, from: WireEndpoint, to: WireEndpoint) {
    let project = session.project().unwrap().for_sheet(sheet).unwrap();
    let a = project.endpoint_position(from).unwrap();
    let b = project.endpoint_position(to).unwrap();
    let bends = if a.x_nm != b.x_nm && a.y_nm != b.y_nm { vec![Point { x_nm: a.x_nm, y_nm: b.y_nm }] } else { Vec::new() };
    apply(session, crate::DRAW_WIRE, json!({"sheet":sheet.id(),"from":from.inspect(),"to":to.inspect(),"bends":bends,"auto_heal":false}));
}

/// Five resistors: two share an isolated local name, one local label joins a global label,
/// and another local label joins the exposed input without a wire between those markers.
fn fixture() -> (Session, SheetTarget) {
    let mut source = Session::default();
    source.apply("project.new", &json!({"name":"Source"})).unwrap();
    let root = source.project().unwrap().sheet_target();
    apply(&mut source, hierarchy::CREATE_CHILD, json!({"sheet":root.id(),"name":"Filter","x_nm":0,"y_nm":0}));
    let sheet = source.project().unwrap().sheets().find(|sheet| sheet.name == "Filter").unwrap().target;
    for index in 1..=5 {
        apply(&mut source, crate::PLACE_SYMBOL, json!({"sheet":sheet.id(),"definition":"resistor","x_nm":index*12*GRID_NM,"y_nm":0}));
    }
    for (index, name, style) in [(1, "SIGNAL", "local"), (2, "SIGNAL", "local"), (3, "COMMON", "global"), (4, "COMMON", "local"), (5, "VIN", "local")]
    {
        apply(&mut source, net_labels::ADD, json!({"sheet":sheet.id(),"name":name,"style":style,"x_nm":index*12*GRID_NM,"y_nm":-8*GRID_NM}));
    }
    apply(&mut source, hierarchy::ADD_LABEL, json!({"sheet":sheet.id(),"name":"VIN","direction":"input","x_nm":0,"y_nm":0}));
    let child = source.project().unwrap().for_sheet(sheet).unwrap();
    let pins: Vec<_> = child.symbols().iter().map(|symbol| symbol.terminals()).collect();
    let labels: Vec<_> = child.net_labels().iter().map(|label| label.id).collect();
    let port = child.labels[0].id;
    for (pin, label) in pins.iter().zip(labels) {
        connect(&mut source, sheet, WireEndpoint::Terminal(pin[1]), WireEndpoint::NetLabel(label));
    }
    connect(&mut source, sheet, WireEndpoint::Terminal(pins[0][0]), WireEndpoint::Label(port));
    let electrical = source.project().unwrap().electrical_connectivity();
    assert_eq!(electrical.net_index_for(pins[2][1]).unwrap(), electrical.net_index_for(pins[3][1]).unwrap());
    assert_eq!(electrical.net_index_for(pins[0][0]).unwrap(), electrical.net_index_for(pins[4][1]).unwrap());
    (source, sheet)
}

/// Capture through the public command and retain the `.pcblock` text separately from the source session.
fn saved_block(source: &mut Session, sheet: SheetTarget) -> String {
    let before = source.snapshot().unwrap();
    let revision = source.revision();
    let result = source.execute(CAPTURE, &json!({"name":"Filter block","sheet":sheet.id(),"expected_revision":revision})).unwrap();
    let text = result["block"].as_str().unwrap();
    let item: Value = serde_json::from_str(text).unwrap();
    assert_eq!(item["format"], FORMAT);
    assert_eq!(item["name"], "Filter block");
    assert_eq!(item["revision"], 1);
    assert!(item.get("kind").is_none());
    assert!(matches!(Fragment::from_text(text), Err(CommandError::InvalidParams(reason)) if reason.contains("design fragment")));
    assert_eq!(source.revision(), revision);
    assert!(Arc::ptr_eq(&before, &source.snapshot().unwrap()));
    text.to_owned()
}

/// Insert a saved five-part block twice. Prove local networks stay separate while both exposed
/// pins retain VIN and can connect through explicit parent wiring; verify dry-run parity and undo.
#[test]
fn reused_blocks_get_fresh_references_and_local_nets_but_keep_ports() {
    let (mut source, sheet) = fixture();
    let text = saved_block(&mut source, sheet);
    drop(source);
    let mut target = Session::default();
    target.apply("project.new", &json!({"name":"Destination"})).unwrap();
    let root = target.project().unwrap().sheet_target();
    let mut previews = Vec::new();
    let mut first = None;
    for x in [0, 80 * GRID_NM] {
        let before = target.snapshot().unwrap();
        let revision = target.revision();
        let mut params = json!({"sheet":root.id(),"text":text,"x_nm":x,"y_nm":0,"expected_revision":revision,"dry_run":true});
        let reply = target.execute(INSERT, &params).unwrap();
        assert!(Arc::ptr_eq(&before, &target.snapshot().unwrap()));
        assert_eq!(target.revision(), revision);
        assert_eq!(target.apply(INSERT, &params).unwrap(), revision);
        assert!(Arc::ptr_eq(&before, &target.snapshot().unwrap()));
        assert_eq!(target.revision(), revision);
        assert_eq!(reply["block_preview"]["name"], "Filter block");
        assert_eq!(reply["block_preview"]["references"].as_array().unwrap().len(), 5);
        assert_eq!(reply["block_preview"]["ports"][0]["name"], "VIN");
        assert_eq!(reply["block_preview"]["counts"]["symbols"], 5);
        assert_eq!(reply["block_preview"]["counts"]["wires"], 6);
        assert_eq!(reply["block_preview"]["counts"]["net_labels"], 5);
        assert_eq!(reply["block_preview"]["counts"]["ports"], 1);
        assert_eq!(reply["block_preview"]["counts"]["sheets"], 1);
        previews.push(reply["block_preview"]["labels"][0]["name"].clone());
        params["dry_run"] = json!(false);
        target.apply(INSERT, &params).unwrap();
        let applied: Vec<_> = target
            .project()
            .unwrap()
            .components
            .iter()
            .filter(|(id, _)| !before.components.contains_key(id))
            .map(|(_, part)| part.reference())
            .collect();
        assert_eq!(reply["block_preview"]["references"], json!(applied));
        if first.is_none() {
            first = Some(target.snapshot().unwrap());
        }
    }
    assert_ne!(previews[0], previews[1]);
    let project = target.project().unwrap();
    assert_eq!(project.components.len(), 10);
    assert_eq!(project.components.values().map(|part| part.reference()).collect::<BTreeSet<_>>().len(), 10);
    let children: Vec<_> = project.sheets().filter(|sheet| sheet.target != root).map(|sheet| project.for_sheet(sheet.target).unwrap()).collect();
    let groups: Vec<_> = children
        .iter()
        .map(|child| {
            assert_eq!(child.labels[0].name, "VIN");
            assert_eq!(child.net_labels()[0].name, child.net_labels()[1].name);
            assert_eq!(child.net_labels()[2].name, "COMMON");
            assert_eq!(child.net_labels()[3].name, "COMMON");
            assert_eq!(child.net_labels()[4].name, "VIN");
            let local = &child.net_labels()[0].name;
            let pins: Vec<_> = child.symbols().iter().map(|symbol| symbol.terminals()).collect();
            (local.clone(), pins, child.labels[0].id)
        })
        .collect();
    let electrical = project.electrical_connectivity();
    let net = |pin| electrical.net_index_for(pin).unwrap();
    for (index, (name, pins, _)) in groups.iter().enumerate() {
        assert_eq!(net(pins[0][1]), net(pins[1][1]));
        assert_eq!(net(pins[2][1]), net(pins[3][1]));
        assert_eq!(net(pins[0][0]), net(pins[4][1]));
        assert_eq!(*name, previews[index].as_str().unwrap());
    }
    assert_ne!(net(groups[0].1[0][1]), net(groups[1].1[0][1]));
    assert_eq!(net(groups[0].1[2][1]), net(groups[1].1[2][1]));
    assert_ne!(net(groups[0].1[0][0]), net(groups[1].1[0][0]));
    connect(&mut target, root, WireEndpoint::SheetPin(groups[0].2), WireEndpoint::SheetPin(groups[1].2));
    let electrical = target.project().unwrap().electrical_connectivity();
    let first_port = electrical.net_index_for(groups[0].1[0][0]).unwrap();
    assert_eq!(Some(first_port), electrical.net_index_for(groups[1].1[0][0]));
    target.apply("edit.undo", &Value::Null).unwrap();
    target.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&first.unwrap(), &target.snapshot().unwrap());
}

/// Exceeding destination label capacity refuses insertion without mutating state or history.
#[test]
fn destination_label_cap_exceeded_leaves_project_unchanged() {
    let (mut source, sheet) = fixture();
    let projection = source.project().unwrap().for_sheet(sheet).unwrap();
    let label = projection.net_labels()[0].object_id();
    let text = source
        .execute(CAPTURE, &json!({"name":"One label","sheet":sheet.id(),"items":{"symbols":[],"wires":[],"net_labels":[label]},"expected_revision":source.revision()}))
        .unwrap()["block"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut target = Session::default();
    target.apply("project.new", &json!({})).unwrap();
    let root = target.project().unwrap().sheet_target();
    for index in 0..net_labels::MAX_LABELS {
        apply(
            &mut target,
            net_labels::ADD,
            json!({"sheet":root.id(),"name":format!("NET{index}"),"style":"local","x_nm":index as i64*GRID_NM,"y_nm":0}),
        );
    }
    let before = target.snapshot().unwrap();
    let revision = target.revision();
    let history = (target.undo.len(), target.redo.len());
    for dry_run in [true, false] {
        let params = json!({"sheet":root.id(),"text":text,"x_nm":80*GRID_NM,"y_nm":0,"expected_revision":revision,"dry_run":dry_run});
        let err = target.execute(INSERT, &params).unwrap_err();
        assert!(matches!(err, CommandError::CapExceeded(_)), "{err}");
        assert!(Arc::ptr_eq(&before, &target.snapshot().unwrap()));
        assert_eq!(target.revision(), revision);
        assert_eq!((target.undo.len(), target.redo.len()), history);
    }
}

/// A flat selection keeps its value and label, while invalid `.pcblock` documents, legacy
/// library-item envelopes, unknown fields and stale revisions leave the destination unchanged.
#[test]
fn flat_block_rejects_invalid_item_and_stale_revision() {
    let (mut source, sheet) = fixture();
    let wrapped_text = saved_block(&mut source, sheet);
    let projection = source.project().unwrap().for_sheet(sheet).unwrap();
    let params = json!({"name":"One part","sheet":sheet.id(),"items":{"symbols":[projection.symbols()[0].id()],"wires":[]},"expected_revision":source.revision()});
    let text = source.execute(CAPTURE, &params).unwrap()["block"].as_str().unwrap().to_owned();
    let mut target = Session::default();
    target.apply("project.new", &json!({"name":"Destination"})).unwrap();
    let before = target.snapshot().unwrap();
    let revision = target.revision();
    let history = (target.undo.len(), target.redo.len());
    let mut item: Value = serde_json::from_str(&text).unwrap();
    for (key, invalid, message) in [
        ("format", json!("pcbcraft-clipboard/1"), "unsupported reusable block"),
        ("format", json!("pcbcraft-library-item/6"), "unsupported reusable block"),
        ("revision", json!(0), "invalid reusable block document"),
        ("id", json!(Uuid::nil()), "invalid block identity"),
        ("root_sheet", json!(Uuid::nil()), "invalid block identity"),
        ("name", json!("  One part  "), "block name is not canonical"),
        ("kind", json!("reusable_block"), "invalid reusable block document"),
        ("cut_sheets", json!(true), "invalid reusable block document"),
    ] {
        let previous = item.as_object_mut().unwrap().insert(key.into(), invalid);
        let params = json!({"text":item.to_string(),"x_nm":0,"y_nm":0,"expected_revision":revision});
        assert!(matches!(target.execute(INSERT, &params), Err(CommandError::InvalidParams(reason)) if reason.contains(message)));
        if let Some(previous) = previous {
            item[key] = previous;
        } else {
            item.as_object_mut().unwrap().remove(key);
        }
        assert!(Arc::ptr_eq(&before, &target.snapshot().unwrap()));
        assert_eq!(target.revision(), revision);
        assert_eq!((target.undo.len(), target.redo.len()), history);
    }

    // Raw positional array form and duplicate document keys must be rejected by strict decoding.
    let positional =
        json!([item["format"], item["id"], item["revision"], item["name"], item["root_sheet"], item["anchor"], item["documents"]]).to_string();
    assert!(text.contains("\"project.json\":"));
    let duplicate_docs = text.replacen("\"documents\":{", "\"documents\":{\"project.json\":\"{}\",", 1);
    assert_ne!(duplicate_docs, text);
    let mut unwrapped: Value = serde_json::from_str(&wrapped_text).unwrap();
    unwrapped["root_sheet"] = json!(sheet.id());
    for (raw, message) in [
        (positional, "invalid reusable block document"),
        (duplicate_docs, "invalid reusable block document"),
        (unwrapped.to_string(), "containing sheet symbol"),
    ] {
        let params = json!({"text":raw,"x_nm":0,"y_nm":0,"expected_revision":revision});
        assert!(matches!(target.execute(INSERT, &params), Err(CommandError::InvalidParams(reason)) if reason.contains(message)));
        assert!(Arc::ptr_eq(&before, &target.snapshot().unwrap()));
        assert_eq!(target.revision(), revision);
        assert_eq!((target.undo.len(), target.redo.len()), history);
    }

    let oversized = json!({"text":" ".repeat(super::super::MAX_BYTES + 1),"x_nm":0,"y_nm":0,"expected_revision":revision});
    assert!(matches!(target.execute(INSERT, &oversized), Err(CommandError::InvalidParams(reason)) if reason.contains("8 MiB")));
    assert!(Arc::ptr_eq(&before, &target.snapshot().unwrap()));
    assert_eq!(target.revision(), revision);
    assert_eq!((target.undo.len(), target.redo.len()), history);
    let stale = json!({"text":text,"x_nm":0,"y_nm":0,"expected_revision":revision - 1});
    assert!(matches!(target.execute(INSERT, &stale), Err(CommandError::StaleRevision { current }) if current == revision));
    assert!(Arc::ptr_eq(&before, &target.snapshot().unwrap()));
    assert_eq!(target.revision(), revision);
    assert_eq!((target.undo.len(), target.redo.len()), history);
    apply(&mut target, INSERT, json!({"text":text,"x_nm":0,"y_nm":0}));
    assert_eq!(target.project().unwrap().symbols().len(), 1);
}

/// Read-only sessions allow block capture without mutating state or history, and refuse insert.
#[test]
fn read_only_session_allows_block_capture_and_refuses_insert() {
    let (source, sheet) = fixture();
    let mut reader = Session::with_scope(crate::SessionScope::ReadOnly);
    reader.open_snapshot(source.snapshot().unwrap());
    let before = reader.snapshot().unwrap();
    let revision = reader.revision();
    let history = (reader.undo.len(), reader.redo.len());

    let captured = reader.execute(CAPTURE, &json!({"name":"Read-only filter","sheet":sheet.id(),"expected_revision":revision})).unwrap();
    let text = captured["block"].as_str().unwrap().to_owned();
    let decoded: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(decoded["format"], FORMAT);
    assert!(Arc::ptr_eq(&before, &reader.snapshot().unwrap()));
    assert_eq!(reader.revision(), revision);
    assert_eq!((reader.undo.len(), reader.redo.len()), history);

    for dry_run in [true, false] {
        let params = json!({"text":text,"x_nm":0,"y_nm":0,"expected_revision":revision,"dry_run":dry_run});
        let err = reader.execute(INSERT, &params).unwrap_err();
        assert_eq!(err.code(), crate::error_codes::ErrorCode::OutOfScope);
        let err = reader.apply(INSERT, &params).unwrap_err();
        assert_eq!(err.code(), crate::error_codes::ErrorCode::OutOfScope);
        assert!(Arc::ptr_eq(&before, &reader.snapshot().unwrap()));
        assert_eq!(reader.revision(), revision);
        assert_eq!((reader.undo.len(), reader.redo.len()), history);
    }
}

/// Capturing only one placed unit of a multi-unit part is refused without mutating state.
#[test]
fn capture_rejects_partial_multi_unit_part() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Multi-unit source"})).unwrap();
    let symbol = include_str!("../../../../../examples/native-parts/symbols/dual-amplifier.json");
    session
        .execute(
            "library.load_source",
            &json!({"source":"units","documents":{
                "library.json":r#"{"format":"pcbcraft-library/1","id":"units","name":"Unit tests","license":"MIT OR Apache-2.0"}"#,
                "symbols/dual.json":symbol,
            }}),
        )
        .unwrap();
    let definition = session.libraries.symbol("units", "dual-amplifier", 1).unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    apply(
        &mut session,
        crate::PLACE_SYMBOL,
        json!({"library":"units","definition":"dual-amplifier","definition_revision":1,"definition_digest":digest,"x_nm":0,"y_nm":0}),
    );
    let first = session.project().unwrap().symbols()[0].clone();
    apply(&mut session, crate::PLACE_UNIT, json!({"component":first.component_id(),"unit":"b","x_nm":25_400_000,"y_nm":0}));

    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let history = (session.undo.len(), session.redo.len());
    let params = json!({"name":"Partial package","items":{"symbols":[first.id()],"wires":[]},"expected_revision":revision});
    assert!(matches!(session.execute(CAPTURE, &params), Err(CommandError::InvalidParams(reason)) if reason.contains("all placed units")));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert_eq!((session.undo.len(), session.redo.len()), history);
}

/// A local net label matching a copied power terminal keeps its name and stays connected to it,
/// while an unrelated local label on the same sheet is renamed on insertion.
#[test]
fn local_label_matching_power_terminal_keeps_its_name() {
    let mut source = Session::default();
    source.apply("project.new", &json!({"name":"Power source"})).unwrap();
    let root = source.project().unwrap().sheet_target();
    apply(&mut source, hierarchy::CREATE_CHILD, json!({"sheet":root.id(),"name":"PowerStage","x_nm":0,"y_nm":0}));
    let sheet = source.project().unwrap().sheets().find(|sheet| sheet.name == "PowerStage").unwrap().target;
    apply(&mut source, crate::PLACE_SYMBOL, json!({"sheet":sheet.id(),"definition":"resistor","x_nm":12*GRID_NM,"y_nm":0}));
    let gnd = source.libraries.latest_symbol("power", "gnd").unwrap();
    apply(
        &mut source,
        crate::PLACE_SYMBOL,
        json!({
            "sheet":sheet.id(),
            "library":"power",
            "definition":"gnd",
            "definition_revision":gnd.revision(),
            "definition_digest":crate::library::sources::symbol_digest(&gnd).unwrap(),
            "value":"GND",
            "x_nm":30*GRID_NM,
            "y_nm":0,
        }),
    );
    apply(&mut source, net_labels::ADD, json!({"sheet":sheet.id(),"name":"GND","style":"local","x_nm":12*GRID_NM,"y_nm":-8*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":sheet.id(),"name":"LOCAL_SIG","style":"local","x_nm":24*GRID_NM,"y_nm":-8*GRID_NM}));
    let child = source.project().unwrap().for_sheet(sheet).unwrap();
    let resistor_pins = child.symbols()[0].terminals();
    let gnd_label = child.net_labels()[0].id;
    let local_label = child.net_labels()[1].id;
    connect(&mut source, sheet, WireEndpoint::Terminal(resistor_pins[1]), WireEndpoint::NetLabel(gnd_label));
    connect(&mut source, sheet, WireEndpoint::Terminal(resistor_pins[0]), WireEndpoint::NetLabel(local_label));
    let text = saved_block(&mut source, sheet);
    drop(source);

    let mut target = Session::default();
    target.apply("project.new", &json!({"name":"Destination"})).unwrap();
    let dest_root = target.project().unwrap().sheet_target();
    apply(&mut target, INSERT, json!({"sheet":dest_root.id(),"text":text,"x_nm":0,"y_nm":0}));
    let project = target.project().unwrap();
    let inserted = project.sheets().find(|sheet| sheet.target != dest_root).unwrap().target;
    let inserted_sheet = project.for_sheet(inserted).unwrap();
    assert_eq!(inserted_sheet.net_labels()[0].name, "GND");
    assert!(inserted_sheet.net_labels()[1].name.starts_with("LOCAL_SIG~"));
    let resistor_pins = inserted_sheet.symbols()[0].terminals();
    let gnd_pin = inserted_sheet.symbols()[1].terminals()[0];
    let electrical = project.electrical_connectivity();
    assert_eq!(electrical.net_index_for(resistor_pins[1]).unwrap(), electrical.net_index_for(gnd_pin).unwrap());
}

/// Free sheet text notes, no-connect markers, designator locks and maximum-length multi-byte
/// local net names survive block capture, dry-run preview and insertion cleanly.
#[test]
fn block_preserves_sheet_texts_no_connects_locks_and_long_utf8_names() {
    let mut source = Session::default();
    source.apply("project.new", &json!({"name":"Rich block"})).unwrap();
    let root = source.project().unwrap().sheet_target();
    apply(&mut source, crate::PLACE_SYMBOL, json!({"sheet":root.id(),"definition":"resistor","x_nm":0,"y_nm":0}));
    let symbol_id = source.project().unwrap().symbols()[0].id();
    let part_id = source.project().unwrap().components().next().unwrap().id();
    apply(&mut source, crate::SET_SYMBOL_FIELDS, json!({"symbol":symbol_id,"designator_locked":true}));
    apply(&mut source, crate::no_connect::SET, json!({"target":{"part":part_id,"terminal":"2"},"marked":true}));
    apply(&mut source, sheet_text::ADD, json!({"sheet":root.id(),"text":"Filter note","x_nm":0,"y_nm":10*GRID_NM}));
    let long_utf8: String = std::iter::repeat_n('Ω', crate::MAX_NAME).collect();
    apply(&mut source, net_labels::ADD, json!({"sheet":root.id(),"name":long_utf8,"style":"local","x_nm":0,"y_nm":-8*GRID_NM}));

    // Capture the entire sheet and verify texts, lock, no-connect and UTF-8 suffix truncation.
    let block_text =
        source.execute(CAPTURE, &json!({"name":"Rich circuit","sheet":root.id(),"expected_revision":source.revision()})).unwrap()["block"]
            .as_str()
            .unwrap()
            .to_owned();

    let mut target = Session::default();
    target.apply("project.new", &json!({"name":"Destination"})).unwrap();
    let dest_root = target.project().unwrap().sheet_target();
    let preview = target
        .execute(INSERT, &json!({"sheet":dest_root.id(),"text":block_text,"x_nm":0,"y_nm":0,"expected_revision":target.revision(),"dry_run":true}))
        .unwrap();
    assert_eq!(preview["block_preview"]["sheets"], json!(["Main copy 1"]));
    assert_eq!(preview["block_preview"]["texts"], json!([{"sheet":"Main copy 1","text":"Filter note"}]));
    assert_eq!(preview["block_preview"]["counts"]["texts"], 1);
    let renamed = preview["block_preview"]["labels"][0]["name"].as_str().unwrap();
    assert!(renamed.ends_with("~1"));
    assert_eq!(renamed.chars().count(), crate::MAX_NAME);

    apply(&mut target, INSERT, json!({"sheet":dest_root.id(),"text":block_text,"x_nm":0,"y_nm":0}));
    let project = target.project().unwrap();
    let inserted = project.sheets().find(|sheet| sheet.target != dest_root).unwrap().target;
    let inserted_sheet = project.for_sheet(inserted).unwrap();
    assert_eq!(inserted_sheet.texts().len(), 1);
    assert_eq!(inserted_sheet.texts()[0].text, "Filter note");
    let inserted_part = project.components().next().unwrap();
    assert!(inserted_part.designator_locked);
    assert!(inserted_part.no_connects.contains_key("2"));
}

/// Repeated insertions with many symbols and local labels scale cleanly without name collisions.
#[test]
fn repeated_large_block_insertions_preserve_unique_references_and_local_names() {
    let mut source = Session::default();
    source.apply("project.new", &json!({"name":"Block scale"})).unwrap();
    let root = source.project().unwrap().sheet_target();
    for index in 0..24 {
        apply(&mut source, crate::PLACE_SYMBOL, json!({"sheet":root.id(),"definition":"resistor","x_nm":index*10*GRID_NM,"y_nm":0}));
        apply(
            &mut source,
            net_labels::ADD,
            json!({"sheet":root.id(),"name":format!("NET_{}", index % 6),"style":"local","x_nm":index*10*GRID_NM,"y_nm":-6*GRID_NM}),
        );
    }
    let block_text =
        source.execute(CAPTURE, &json!({"name":"Scale block","sheet":root.id(),"expected_revision":source.revision()})).unwrap()["block"]
            .as_str()
            .unwrap()
            .to_owned();

    let mut target = Session::default();
    target.apply("project.new", &json!({"name":"Large destination"})).unwrap();
    let dest_root = target.project().unwrap().sheet_target();
    for step in 0..8 {
        apply(&mut target, INSERT, json!({"sheet":dest_root.id(),"text":block_text,"x_nm":step*60*GRID_NM,"y_nm":0}));
    }
    let project = target.project().unwrap();
    assert_eq!(project.components.len(), 24 * 8);
    assert_eq!(project.components.values().map(|part| part.reference()).collect::<BTreeSet<_>>().len(), 24 * 8);
    let unique_sheet_label_sets: BTreeSet<Vec<String>> = project
        .sheets()
        .filter(|sheet| sheet.target != dest_root)
        .map(|sheet| project.for_sheet(sheet.target).unwrap().net_labels().iter().map(|label| label.name.clone()).collect())
        .collect();
    assert_eq!(unique_sheet_label_sets.len(), 8);
}

/// Verify vector bus labels with purely local members isolate their prefix alongside
/// same-sheet local member labels, while buses with an anchored member (and any bus
/// overlapping them) retain both bus and member names and disjoint same-prefix purely local
/// buses still isolate cleanly.
#[test]
fn bus_labels_isolate_with_local_members_and_keep_anchored_buses() {
    let mut source = Session::default();
    source.apply("project.new", &json!({"name":"Bus block source"})).unwrap();
    let root = source.project().unwrap().sheet_target();
    for index in 0..4 {
        apply(&mut source, crate::PLACE_SYMBOL, json!({"sheet":root.id(),"definition":"resistor","x_nm":index*24*GRID_NM,"y_nm":0}));
    }
    apply(&mut source, net_labels::ADD, json!({"sheet":root.id(),"name":"D[0..1]","style":"bus","x_nm":0,"y_nm":-12*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":root.id(),"name":"D0","style":"local","x_nm":-10*GRID_NM,"y_nm":-6*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":root.id(),"name":"D1","style":"local","x_nm":10*GRID_NM,"y_nm":-6*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":root.id(),"name":"A[0..1]","style":"bus","x_nm":24*GRID_NM,"y_nm":-12*GRID_NM}));
    apply(&mut source, hierarchy::ADD_LABEL, json!({"sheet":root.id(),"name":"A0","direction":"input","x_nm":20*GRID_NM,"y_nm":-6*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":root.id(),"name":"A1","style":"local","x_nm":34*GRID_NM,"y_nm":-6*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":root.id(),"name":"A[1..2]","style":"bus","x_nm":48*GRID_NM,"y_nm":-12*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":root.id(),"name":"A2","style":"local","x_nm":54*GRID_NM,"y_nm":-6*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":root.id(),"name":"A[3..4]","style":"bus","x_nm":72*GRID_NM,"y_nm":-12*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":root.id(),"name":"A3","style":"local","x_nm":68*GRID_NM,"y_nm":-6*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":root.id(),"name":"A4","style":"local","x_nm":82*GRID_NM,"y_nm":-6*GRID_NM}));

    let view = source.project().unwrap().for_sheet(root).unwrap();
    let pins: Vec<_> = view.symbols().iter().map(|symbol| symbol.terminals()).collect();
    let label_id = |name: &str| view.net_labels().iter().find(|label| label.name == name).unwrap().id;
    let a0 = view.labels[0].id;
    connect(&mut source, root, WireEndpoint::Terminal(pins[0][0]), WireEndpoint::NetLabel(label_id("D0")));
    connect(&mut source, root, WireEndpoint::Terminal(pins[0][1]), WireEndpoint::NetLabel(label_id("D1")));
    connect(&mut source, root, WireEndpoint::Terminal(pins[1][0]), WireEndpoint::Label(a0));
    connect(&mut source, root, WireEndpoint::Terminal(pins[1][1]), WireEndpoint::NetLabel(label_id("A1")));
    connect(&mut source, root, WireEndpoint::Terminal(pins[2][0]), WireEndpoint::NetLabel(label_id("A2")));
    connect(&mut source, root, WireEndpoint::Terminal(pins[3][0]), WireEndpoint::NetLabel(label_id("A3")));
    connect(&mut source, root, WireEndpoint::Terminal(pins[3][1]), WireEndpoint::NetLabel(label_id("A4")));

    let block_text = source.execute(CAPTURE, &json!({"name":"Bus block","sheet":root.id(),"expected_revision":source.revision()})).unwrap()["block"]
        .as_str()
        .unwrap()
        .to_owned();

    let mut target = Session::default();
    target.apply("project.new", &json!({"name":"Bus block destination"})).unwrap();
    let dest_root = target.project().unwrap().sheet_target();
    apply(&mut target, INSERT, json!({"sheet":dest_root.id(),"text":block_text,"x_nm":0,"y_nm":0}));
    apply(&mut target, INSERT, json!({"sheet":dest_root.id(),"text":block_text,"x_nm":80*GRID_NM,"y_nm":0}));

    let project = target.snapshot().unwrap();
    let children: Vec<_> = project.sheets().filter(|sheet| sheet.target != dest_root).collect();
    assert_eq!(children.len(), 2);

    let mut d_bus_names = Vec::new();
    let mut a_local_bus_names = Vec::new();
    let mut a1_pins = Vec::new();
    let mut a2_pins = Vec::new();
    let mut a3_pins = Vec::new();
    for child in &children {
        let sheet = project.for_sheet(child.target).unwrap();
        let d_bus = sheet.net_labels().iter().find(|label| label.style == net_labels::Style::Bus && label.name.starts_with("D~")).unwrap();
        let a_anchored = sheet.net_labels().iter().find(|label| label.style == net_labels::Style::Bus && label.name == "A[0..1]").unwrap();
        let a_overlap = sheet.net_labels().iter().find(|label| label.style == net_labels::Style::Bus && label.name == "A[1..2]").unwrap();
        let a_local = sheet.net_labels().iter().find(|label| label.style == net_labels::Style::Bus && label.name.starts_with("A~")).unwrap();
        d_bus_names.push(d_bus.name.clone());
        a_local_bus_names.push(a_local.name.clone());

        let d_members = target.execute(net_labels::bus::INSPECT, &json!({"sheet":child.target.id(),"id":d_bus.object_id()})).unwrap();
        assert!(d_members["members"][0]["net"].is_string());
        assert!(d_members["members"][1]["net"].is_string());
        assert_ne!(d_members["members"][0]["net"], d_members["members"][1]["net"]);

        let a_members = target.execute(net_labels::bus::INSPECT, &json!({"sheet":child.target.id(),"id":a_anchored.object_id()})).unwrap();
        assert_eq!(a_members["members"][0]["name"], "A0");
        assert_eq!(a_members["members"][1]["name"], "A1");
        assert!(a_members["members"][0]["net"].is_string());
        assert!(a_members["members"][1]["net"].is_string());
        assert_ne!(a_members["members"][0]["net"], a_members["members"][1]["net"]);

        let overlap_members = target.execute(net_labels::bus::INSPECT, &json!({"sheet":child.target.id(),"id":a_overlap.object_id()})).unwrap();
        assert_eq!(overlap_members["members"][0]["name"], "A1");
        assert_eq!(overlap_members["members"][1]["name"], "A2");
        assert_eq!(overlap_members["members"][0]["net"], a_members["members"][1]["net"]);
        assert!(overlap_members["members"][1]["net"].is_string());
        assert_ne!(overlap_members["members"][0]["net"], overlap_members["members"][1]["net"]);

        let a_local_members = target.execute(net_labels::bus::INSPECT, &json!({"sheet":child.target.id(),"id":a_local.object_id()})).unwrap();
        assert!(a_local_members["members"][0]["net"].is_string());
        assert!(a_local_members["members"][1]["net"].is_string());
        assert_ne!(a_local_members["members"][0]["net"], a_local_members["members"][1]["net"]);

        let child_pins: Vec<_> = sheet.symbols().iter().map(|symbol| symbol.terminals()).collect();
        a1_pins.push(child_pins[1][1]);
        a2_pins.push(child_pins[2][0]);
        a3_pins.push(child_pins[3][0]);
    }
    assert_eq!(d_bus_names, vec!["D~1_[0..1]", "D~2_[0..1]"]);
    assert_eq!(a_local_bus_names, vec!["A~1_[3..4]", "A~2_[3..4]"]);
    let electrical = project.electrical_connectivity();
    assert_ne!(electrical.net_index_for(a1_pins[0]).unwrap(), electrical.net_index_for(a1_pins[1]).unwrap());
    assert_ne!(electrical.net_index_for(a2_pins[0]).unwrap(), electrical.net_index_for(a2_pins[1]).unwrap());
    assert_ne!(electrical.net_index_for(a3_pins[0]).unwrap(), electrical.net_index_for(a3_pins[1]).unwrap());
}

/// Flat selections with a global-anchored vector bus keep its non-anchored local member attached
/// while isolating a disjoint purely local bus sharing the same prefix across insertions.
#[test]
fn flat_block_keeps_mixed_anchored_bus_members_and_isolates_disjoint_same_prefix_bus() {
    let mut source = Session::default();
    source.apply("project.new", &json!({"name":"Flat bus source"})).unwrap();
    let root = source.project().unwrap().sheet_target();
    apply(&mut source, crate::PLACE_SYMBOL, json!({"sheet":root.id(),"definition":"resistor","x_nm":0,"y_nm":0}));
    apply(&mut source, crate::PLACE_SYMBOL, json!({"sheet":root.id(),"definition":"resistor","x_nm":24*GRID_NM,"y_nm":0}));
    apply(&mut source, net_labels::ADD, json!({"sheet":root.id(),"name":"G[0..1]","style":"bus","x_nm":0,"y_nm":-12*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":root.id(),"name":"G0","style":"global","x_nm":-10*GRID_NM,"y_nm":-6*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":root.id(),"name":"G1","style":"local","x_nm":10*GRID_NM,"y_nm":-6*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":root.id(),"name":"G[2..3]","style":"bus","x_nm":24*GRID_NM,"y_nm":-12*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":root.id(),"name":"G2","style":"local","x_nm":18*GRID_NM,"y_nm":-6*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":root.id(),"name":"G3","style":"local","x_nm":34*GRID_NM,"y_nm":-6*GRID_NM}));

    let view = source.project().unwrap().for_sheet(root).unwrap();
    let pins: Vec<_> = view.symbols().iter().map(|symbol| symbol.terminals()).collect();
    let label_id = |name: &str| view.net_labels().iter().find(|label| label.name == name).unwrap().id;
    connect(&mut source, root, WireEndpoint::Terminal(pins[0][0]), WireEndpoint::NetLabel(label_id("G0")));
    connect(&mut source, root, WireEndpoint::Terminal(pins[0][1]), WireEndpoint::NetLabel(label_id("G1")));
    connect(&mut source, root, WireEndpoint::Terminal(pins[1][0]), WireEndpoint::NetLabel(label_id("G2")));
    connect(&mut source, root, WireEndpoint::Terminal(pins[1][1]), WireEndpoint::NetLabel(label_id("G3")));

    let view = source.project().unwrap().for_sheet(root).unwrap();
    let items = json!({
        "symbols": view.symbols().iter().map(|s| s.id()).collect::<Vec<_>>(),
        "wires": view.wires().iter().map(|w| w.id()).collect::<Vec<_>>(),
        "net_labels": view.net_labels().iter().map(|l| l.object_id()).collect::<Vec<_>>(),
    });
    let block_text =
        source.execute(CAPTURE, &json!({"name":"Flat bus","sheet":root.id(),"items":items,"expected_revision":source.revision()})).unwrap()["block"]
            .as_str()
            .unwrap()
            .to_owned();

    let mut target = Session::default();
    target.apply("project.new", &json!({"name":"Flat bus destination"})).unwrap();
    let dest_root = target.project().unwrap().sheet_target();
    apply(&mut target, INSERT, json!({"sheet":dest_root.id(),"text":block_text,"x_nm":0,"y_nm":0}));
    apply(&mut target, INSERT, json!({"sheet":dest_root.id(),"text":block_text,"x_nm":60*GRID_NM,"y_nm":0}));

    let project = target.project().unwrap();
    assert_eq!(project.sheets().count(), 1);
    let sheet = project.for_sheet(dest_root).unwrap();
    let anchored: Vec<_> = sheet.net_labels().iter().filter(|l| l.style == net_labels::Style::Bus && l.name == "G[0..1]").collect();
    let isolated: Vec<_> = sheet.net_labels().iter().filter(|l| l.style == net_labels::Style::Bus && l.name.starts_with("G~")).collect();
    assert_eq!(anchored.len(), 2);
    assert_eq!(isolated.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), vec!["G~1_[2..3]", "G~2_[2..3]"]);

    for bus in anchored {
        let inspected = target.execute(net_labels::bus::INSPECT, &json!({"sheet":dest_root.id(),"id":bus.object_id()})).unwrap();
        assert_eq!(inspected["members"][0]["name"], "G0");
        assert_eq!(inspected["members"][1]["name"], "G1");
        assert!(inspected["members"][0]["net"].is_string());
        assert!(inspected["members"][1]["net"].is_string());
        assert_ne!(inspected["members"][0]["net"], inspected["members"][1]["net"]);
    }
    let mut isolated_member_nets = BTreeSet::new();
    for bus in isolated {
        let inspected = target.execute(net_labels::bus::INSPECT, &json!({"sheet":dest_root.id(),"id":bus.object_id()})).unwrap();
        for member in inspected["members"].as_array().unwrap() {
            assert!(isolated_member_nets.insert(member["net"].as_str().unwrap().to_owned()));
        }
    }
    assert_eq!(isolated_member_nets.len(), 4);
}

/// Build a native symbol source containing one published lifecycle assertion for adoption tests.
fn lifecycle_fixture() -> (crate::library::sources::Documents, crate::library::sources::lifecycle::Assertion) {
    use crate::authoring::{Item, Kind as DraftKind, publishing};
    use crate::library::{
        parts::Reference,
        sources::{Key, Kind, lifecycle},
    };

    let manifest = publishing::new_library("block-lifecycle", "Block lifecycle", "MIT OR Apache-2.0").unwrap();
    let native = publishing::prepare(Arc::new(Item::new(DraftKind::Symbol).unwrap()), &manifest, 0, None, false).unwrap();
    let symbol = native.item().symbol().unwrap();
    let assertion = lifecycle::Assertion {
        format: lifecycle::FORMAT.into(),
        address: Reference { library: symbol.library.clone(), id: "drawing-assessment".into(), revision: 1 },
        target: Key { library: symbol.library.clone(), kind: Kind::Symbol, id: symbol.id.clone(), revision: symbol.revision() },
        scheme: lifecycle::Policy::standard().scheme,
        state: "draft".into(),
        reason: "Pending review".into(),
        provenance: lifecycle::Provenance { publisher: "Block lifecycle".into() },
    };
    let mut documents = native.documents().clone();
    documents.insert("library.json".into(), manifest);
    documents.insert("lifecycle-assertions/drawing-assessment.r1.json".into(), assertion.encode().unwrap());
    (documents, assertion)
}

/// Capturing a block from a full board project with output recipes, non-default layout root,
/// assembly profiles, net classes, project parameters and lifecycle assertions succeeds for both
/// whole-sheet and selection capture, embeds none of that state or source identity, and inserts cleanly.
#[test]
fn capture_strips_board_output_recipes_project_metadata_and_lifecycle() {
    use crate::library::sources::{LOAD, lifecycle, symbol_digest};

    let (source_docs, assertion) = lifecycle_fixture();
    let mut source = Session::default();
    source.apply("project.new", &json!({"name":"Sensitive Product Rev3","create_board":true})).unwrap();
    let custom_layout = source.project().unwrap().with_board_folders("rev3-boards").unwrap();
    source.open_snapshot(Arc::new(custom_layout));
    source.execute(LOAD, &json!({"source":"fixture","documents":source_docs})).unwrap();

    let root = source.project().unwrap().sheet_target();
    let key = &assertion.target;
    let symbol = source.libraries().item(key).unwrap().symbol().unwrap();
    let digest = symbol_digest(&symbol).unwrap();
    apply(
        &mut source,
        crate::PLACE_SYMBOL,
        json!({"sheet":root.id(),"library":key.library,"definition":key.id,"definition_revision":key.revision,
            "definition_digest":digest,"x_nm":0,"y_nm":0}),
    );
    apply(&mut source, hierarchy::CREATE_CHILD, json!({"sheet":root.id(),"name":"PowerStage","x_nm":24*GRID_NM,"y_nm":0}));
    let child = source.project().unwrap().sheets().find(|sheet| sheet.name == "PowerStage").unwrap().target;
    apply(
        &mut source,
        crate::PLACE_SYMBOL,
        json!({"sheet":child.id(),"library":key.library,"definition":key.id,"definition_revision":key.revision,
            "definition_digest":digest,"x_nm":12*GRID_NM,"y_nm":0}),
    );

    let board = source.project().unwrap().boards().next().unwrap();
    let recipe_content = json!({
        "name": "Prototype",
        "board": board.target.board,
        "units": "mm",
        "file_stem": "prototype",
        "gerber_layers": [board.layers()[0].id],
        "drill": true,
        "origin": {"kind":"point","x_nm":100,"y_nm":-200},
    });
    apply(&mut source, crate::SET_OUTPUT_RECIPE, json!({"recipe":Uuid::from_u128(0x123),"content":recipe_content}));
    apply(
        &mut source,
        crate::SET_ASSEMBLY_PROFILE,
        json!({"profile":Uuid::from_u128(0x456),"content":{"name":"Line A","revision":1,"provenance":{"kind":"authored"}}}),
    );
    apply(&mut source, crate::net_classes::CREATE, json!({"name":"Power","rules":{"min_track_width_nm":400_000}}));
    apply(&mut source, crate::parameters::SET, json!({"scope":"project","name":"Customer","value":"SecretCo"}));
    // A project assembly variant with a choice for every source part, captured or not.
    apply(&mut source, crate::CREATE_VARIANT, json!({"variant":Uuid::from_u128(0x789),"name":"Secret Lite"}));
    let population: serde_json::Map<String, Value> =
        source.project().unwrap().components.keys().map(|ordinal| (format!("component-{ordinal}"), json!(false))).collect();
    assert_eq!(population.len(), 2);
    apply(&mut source, crate::SET_VARIANT_POPULATION, json!({"variant":Uuid::from_u128(0x789),"population":population}));
    source
        .execute(
            lifecycle::ADOPT,
            &json!({
                "library": assertion.address.library,
                "assertion": assertion.address.id,
                "assertion_revision": assertion.address.revision,
                "expected_revision": source.revision(),
                "digest": assertion.digest().unwrap(),
            }),
        )
        .unwrap();

    let source_snapshot = source.snapshot().unwrap();
    let source_id = source_snapshot.id();
    let source_circuit_use = source_snapshot.sheet_instances().circuit_uses[0].id;
    let source_saved = crate::persistence::encode_documents(source_snapshot).unwrap();
    let source_entry: Value = serde_json::from_slice(&source_saved["project.json"]).unwrap();
    assert!(source_saved.contains_key("library/lifecycle.json"));
    assert_eq!(source_entry["layout_root"], "rev3-boards");
    assert!(source_entry["output_recipes"].is_array());
    assert!(source_entry["assembly_profiles"].is_object());
    assert!(source_entry["net_classes"].is_object());
    assert!(source_entry["parameters"].is_object());
    assert_eq!(source_entry["assembly_variants"], json!([Uuid::from_u128(0x789)]));
    assert!(source_saved.keys().any(|path| path.starts_with("variants/")));

    let sheet_capture =
        source.execute(CAPTURE, &json!({"name":"Clean Stage","sheet":child.id(),"expected_revision":source.revision()})).unwrap()["block"]
            .as_str()
            .unwrap()
            .to_owned();
    let root_symbol = source.project().unwrap().for_sheet(root).unwrap().symbols()[0].id();
    let selection_capture = source
        .execute(
            CAPTURE,
            &json!({"name":"Clean Selection","sheet":root.id(),"items":{"symbols":[root_symbol],"wires":[]},"expected_revision":source.revision()}),
        )
        .unwrap()["block"]
        .as_str()
        .unwrap()
        .to_owned();
    drop(source);

    for (label, text) in [("sheet", sheet_capture), ("selection", selection_capture)] {
        let decoded: Value = serde_json::from_str(&text).unwrap();
        let documents = decoded["documents"].as_object().unwrap();
        assert!(!documents.contains_key("library/lifecycle.json"), "{label} leaked library/lifecycle.json");
        assert!(!documents.keys().any(|path| path.ends_with("board.json")), "{label} leaked board.json");

        let entry: Value = serde_json::from_str(documents["project.json"].as_str().unwrap()).unwrap();
        assert_eq!(entry["id"], decoded["id"], "{label} project id must match block id");
        assert_ne!(entry["id"], json!(source_id), "{label} leaked source project id");
        assert_eq!(entry["name"], decoded["name"], "{label} project name must match block name");
        assert_ne!(entry["name"], "Sensitive Product Rev3", "{label} leaked source project name");
        assert_eq!(entry["layout_root"], ".", "{label} leaked non-default layout_root");
        assert_eq!(entry["boards"], json!([]), "{label} leaked board metadata");
        assert!(entry.get("output_recipes").is_none(), "{label} leaked output_recipes");
        assert!(entry.get("assembly_profiles").is_none(), "{label} leaked assembly_profiles");
        assert!(entry.get("net_classes").is_none(), "{label} leaked net_classes");
        assert!(entry.get("parameters").is_none(), "{label} leaked parameters");
        assert!(entry.get("assembly_variants").is_none(), "{label} leaked assembly_variants");
        assert!(!documents.keys().any(|path| path.starts_with("variants/")), "{label} leaked variant documents");
        assert!(!text.contains("Secret Lite"), "{label} leaked a variant name");
        assert_ne!(entry["schematic_instances"]["circuit_uses"][0]["id"], json!(source_circuit_use), "{label} leaked source circuit_use");
        assert!(entry["schematic_instances"].get("net_registry").is_none(), "{label} leaked net_registry");

        let mut target = Session::default();
        target.apply("project.new", &json!({"name":"Offline destination"})).unwrap();
        apply(&mut target, INSERT, json!({"text":text,"x_nm":0,"y_nm":0}));
        assert_eq!(target.project().unwrap().all_symbols().count(), 1, "{label} insert failed");
        assert!(target.project().unwrap().assembly_variants().is_empty(), "{label} inserted source variants");
        assert!(crate::persistence::encode_documents(target.snapshot().unwrap()).is_ok(), "{label} save failed");
    }
}

/// Hand-crafted `.pcblock` payloads carrying assembly profiles, net classes, project parameters,
/// lifecycle assessments, non-default layout roots or net registries are rejected without mutation.
#[test]
fn insert_rejects_block_carrying_project_metadata_layout_root_net_registry_or_lifecycle() {
    use crate::library::sources::{LOAD, lifecycle, symbol_digest};

    let (source_docs, assertion) = lifecycle_fixture();
    let mut source = Session::default();
    source.apply("project.new", &json!({"name":"Tamper fixture"})).unwrap();
    source.execute(LOAD, &json!({"source":"fixture","documents":source_docs.clone()})).unwrap();
    let key = &assertion.target;
    let symbol = source.libraries().item(key).unwrap().symbol().unwrap();
    let digest = symbol_digest(&symbol).unwrap();
    apply(
        &mut source,
        crate::PLACE_SYMBOL,
        json!({"library":key.library,"definition":key.id,"definition_revision":key.revision,"definition_digest":digest,"x_nm":0,"y_nm":0}),
    );
    apply(&mut source, crate::PLACE_RESISTOR, json!({"x_nm":24*GRID_NM,"y_nm":0}));
    apply(&mut source, crate::PLACE_RESISTOR, json!({"x_nm":48*GRID_NM,"y_nm":0}));
    let symbols: Vec<_> = source.project().unwrap().symbols().iter().map(|s| s.id()).collect();
    apply(&mut source, crate::CONNECT_PINS, json!({"from":{"symbol":symbols[1],"terminal":"1"},"to":{"symbol":symbols[2],"terminal":"1"}}));
    let wires: Vec<_> = source.project().unwrap().wires().iter().map(|w| w.id()).collect();
    let clean_text = source
        .execute(CAPTURE, &json!({"name":"Tamper base","items":{"symbols":symbols,"wires":wires},"expected_revision":source.revision()}))
        .unwrap()["block"]
        .as_str()
        .unwrap()
        .to_owned();
    let clean_envelope: Value = serde_json::from_str(&clean_text).unwrap();
    let clean_docs: BTreeMap<String, Vec<u8>> = clean_envelope["documents"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(path, text)| (path.clone(), text.as_str().unwrap().as_bytes().to_vec()))
        .collect();
    let base_project = crate::persistence::decode_documents(&clean_docs).unwrap();

    let tamper = |mutate: &dyn Fn(&mut Session)| -> String {
        let mut s = Session::default();
        s.open_snapshot(base_project.clone());
        mutate(&mut s);
        let raw_docs = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
        assert!(crate::persistence::decode_documents(&raw_docs).is_ok());
        let mut envelope = clean_envelope.clone();
        envelope["documents"] =
            Value::Object(raw_docs.into_iter().map(|(path, bytes)| (path, Value::String(String::from_utf8(bytes).unwrap()))).collect());
        serde_json::to_string(&envelope).unwrap()
    };

    let cases: Vec<(&str, String)> = vec![
        (
            "layout_root",
            tamper(&|s| {
                let next = s.project().unwrap().with_board_folders("rev3-boards").unwrap();
                s.open_snapshot(Arc::new(next));
            }),
        ),
        (
            "assembly_profiles",
            tamper(&|s| {
                let mut donor = Session::default();
                donor.apply("project.new", &json!({"name":"Donor","create_board":true})).unwrap();
                apply(
                    &mut donor,
                    crate::SET_ASSEMBLY_PROFILE,
                    json!({"profile":Uuid::from_u128(0x456),"content":{"name":"Line A","revision":1,"provenance":{"kind":"authored"}}}),
                );
                let mut project = Project::clone(&s.snapshot().unwrap());
                project.assembly_profiles = donor.snapshot().unwrap().assembly_profiles.clone();
                s.open_snapshot(Arc::new(project));
            }),
        ),
        (
            "net_classes",
            tamper(&|s| {
                apply(s, crate::net_classes::CREATE, json!({"name":"Power","rules":{"min_track_width_nm":400_000}}));
            }),
        ),
        (
            "parameters",
            tamper(&|s| {
                apply(s, crate::parameters::SET, json!({"scope":"project","name":"Customer","value":"SecretCo"}));
            }),
        ),
        (
            "lifecycle",
            tamper(&|s| {
                s.execute(LOAD, &json!({"source":"fixture","documents":source_docs.clone()})).unwrap();
                s.execute(
                    lifecycle::ADOPT,
                    &json!({
                        "library": assertion.address.library,
                        "assertion": assertion.address.id,
                        "assertion_revision": assertion.address.revision,
                        "expected_revision": s.revision(),
                        "digest": assertion.digest().unwrap(),
                    }),
                )
                .unwrap();
            }),
        ),
        (
            "net_registry",
            tamper(&|s| {
                let sym = s.project().unwrap().symbols()[1].id();
                apply(s, crate::nets::PROMOTE, json!({"anchor":{"symbol":sym,"terminal":"1"}}));
            }),
        ),
        (
            "assembly_variants",
            tamper(&|s| {
                apply(s, crate::CREATE_VARIANT, json!({"variant":Uuid::from_u128(0x789),"name":"Lite"}));
                let ordinal = s.project().unwrap().symbols()[1].component;
                apply(
                    s,
                    crate::SET_VARIANT_POPULATION,
                    json!({"variant":Uuid::from_u128(0x789),"population":{format!("component-{ordinal}"): false}}),
                );
            }),
        ),
        (
            "asset_payloads",
            tamper(&|s| {
                let mut project = Project::clone(&s.snapshot().unwrap());
                crate::persistence::assets::store(Arc::make_mut(&mut project.asset_payloads), b"unreferenced utf8 asset".to_vec()).unwrap();
                s.open_snapshot(Arc::new(project));
            }),
        ),
    ];

    let mut target = Session::default();
    target.apply("project.new", &json!({"name":"Guarded destination"})).unwrap();
    let before = target.snapshot().unwrap();
    let revision = target.revision();
    let history = (target.undo.len(), target.redo.len());

    for (label, tampered) in cases {
        for dry_run in [true, false] {
            let params = json!({"text":tampered,"x_nm":0,"y_nm":0,"expected_revision":revision,"dry_run":dry_run});
            let exec_err = target.execute(INSERT, &params).unwrap_err();
            assert!(
                matches!(&exec_err, CommandError::InvalidParams(reason) if reason.contains("reusable block cannot carry")),
                "{label} execute dry_run={dry_run}: {exec_err:?}"
            );
            let apply_err = target.apply(INSERT, &params).unwrap_err();
            assert!(
                matches!(&apply_err, CommandError::InvalidParams(reason) if reason.contains("reusable block cannot carry")),
                "{label} apply dry_run={dry_run}: {apply_err:?}"
            );
            assert!(Arc::ptr_eq(&before, &target.snapshot().unwrap()), "{label} mutated snapshot");
            assert_eq!(target.revision(), revision, "{label} mutated revision");
            assert_eq!((target.undo.len(), target.redo.len()), history, "{label} mutated history");
        }
    }

    // Clipboard envelopes carrying unreferenced UTF-8 asset payloads are rejected too.
    let copied = Fragment::capture(&base_project, &Selection::one_symbol(base_project.symbols()[0].id())).unwrap().to_text().unwrap();
    let mut clipboard_env: Value = serde_json::from_str(&copied).unwrap();
    let mut payloads = crate::persistence::assets::Payloads::new();
    let (asset_path, _) = crate::persistence::assets::store(&mut payloads, b"clipboard utf8 asset".to_vec()).unwrap();
    clipboard_env["documents"].as_object_mut().unwrap().insert(asset_path, Value::String("clipboard utf8 asset".into()));
    let err = Fragment::from_text(&clipboard_env.to_string()).unwrap_err();
    assert!(matches!(&err, CommandError::InvalidParams(reason) if reason.contains("binary project assets")), "{err:?}");

    // Clipboard copy omits the source project's assembly variants, and a crafted clipboard
    // fragment listing a variant is refused.
    let mut variant_session = Session::default();
    variant_session.open_snapshot(base_project.clone());
    apply(&mut variant_session, crate::CREATE_VARIANT, json!({"variant":Uuid::from_u128(0x789),"name":"Lite"}));
    let variant_project = variant_session.snapshot().unwrap();
    assert_eq!(variant_project.assembly_variants().len(), 1);
    let copied = Fragment::capture(&variant_project, &Selection::one_symbol(variant_project.symbols()[0].id())).unwrap();
    assert!(copied.project.assembly_variants().is_empty(), "clipboard copy kept source variants");
    let crafted = Fragment { project: variant_project.clone(), anchor: copied.anchor, cut_sheets: false };
    let err = Fragment::from_text(&crafted.to_text().unwrap()).unwrap_err();
    assert!(matches!(&err, CommandError::InvalidParams(reason) if reason.contains("assembly variants")), "{err:?}");
}

/// Compare every touched net and added wire reported by `block_preview.electrical` against the
/// connectivity and wires produced when the same insertion is committed, and verify untouched
/// destination nets are omitted and one-step undo restores the original project.
#[test]
fn electrical_preview_matches_applied_connectivity() {
    let (mut source, sheet) = fixture();
    let child = source.project().unwrap().for_sheet(sheet).unwrap();
    let pins: Vec<_> = child.symbols().iter().map(|symbol| symbol.terminals()).collect();
    let p1 = child.endpoint_position(WireEndpoint::Terminal(pins[1][0])).unwrap();
    let p2 = child.endpoint_position(WireEndpoint::Terminal(pins[2][0])).unwrap();
    apply(
        &mut source,
        crate::DRAW_WIRE,
        json!({
            "sheet": sheet.id(),
            "from": WireEndpoint::Terminal(pins[1][0]).inspect(),
            "to": WireEndpoint::Terminal(pins[2][0]).inspect(),
            "bends": [{"x_nm": p1.x_nm, "y_nm": p1.y_nm + 4 * GRID_NM}, {"x_nm": p2.x_nm, "y_nm": p2.y_nm + 4 * GRID_NM}],
            "auto_heal": false,
        }),
    );
    let text = saved_block(&mut source, sheet);
    drop(source);

    let mut target = Session::default();
    target.apply("project.new", &json!({"name":"Electrical destination"})).unwrap();
    let root = target.project().unwrap().sheet_target();
    apply(&mut target, crate::PLACE_SYMBOL, json!({"sheet":root.id(),"definition":"resistor","x_nm":0,"y_nm":0}));
    apply(&mut target, crate::PLACE_SYMBOL, json!({"sheet":root.id(),"definition":"resistor","x_nm":30*GRID_NM,"y_nm":0}));
    apply(&mut target, net_labels::ADD, json!({"sheet":root.id(),"name":"COMMON","style":"global","x_nm":0,"y_nm":-8*GRID_NM}));
    apply(&mut target, net_labels::ADD, json!({"sheet":root.id(),"name":"KEEP_ME","style":"local","x_nm":30*GRID_NM,"y_nm":-8*GRID_NM}));
    let dest = target.project().unwrap().for_sheet(root).unwrap();
    let dest_pins: Vec<_> = dest.symbols().iter().map(|symbol| symbol.terminals()).collect();
    let dest_common = dest.net_labels().iter().find(|label| label.name == "COMMON").unwrap().id;
    let dest_keep = dest.net_labels().iter().find(|label| label.name == "KEEP_ME").unwrap().id;
    connect(&mut target, root, WireEndpoint::Terminal(dest_pins[0][0]), WireEndpoint::NetLabel(dest_common));
    connect(&mut target, root, WireEndpoint::Terminal(dest_pins[1][0]), WireEndpoint::NetLabel(dest_keep));

    let before = target.snapshot().unwrap();
    let watermark = before.allocation_high_water();
    let revision = target.revision();
    let mut params = json!({"sheet":root.id(),"text":text,"x_nm":40*GRID_NM,"y_nm":0,"expected_revision":revision,"dry_run":true});
    let reply = target.execute(INSERT, &params).unwrap();
    assert!(Arc::ptr_eq(&before, &target.snapshot().unwrap()));
    assert_eq!(target.revision(), revision);

    let preview = &reply["block_preview"]["electrical"];
    let preview_wires = preview["wires"].as_array().unwrap();
    let preview_symbols = preview["sheet_symbols"].as_array().unwrap();
    let preview_nets = preview["nets"].as_array().unwrap();
    assert_eq!(preview_wires.len(), 7);
    assert_eq!(preview_symbols.len(), 1);
    assert_eq!(preview_symbols[0]["parent_sheet"], "Main");
    assert_eq!(preview_symbols[0]["child_sheet"], "Filter");
    assert_eq!(preview_symbols[0]["pins"].as_array().unwrap().len(), 1);
    assert_eq!(preview_symbols[0]["pins"][0]["name"], "VIN");
    assert_eq!(preview_symbols[0]["pins"][0]["direction"], "input");
    assert!(preview_nets.iter().all(|net| net["name"] != "KEEP_ME"), "untouched destination net leaked into preview");
    let joined = preview_nets.iter().find(|net| net["name"] == "COMMON").unwrap();
    assert_eq!(joined["prior_nets"].as_array().unwrap().len(), 1);
    assert_eq!(joined["prior_nets"][0]["name"], "COMMON");
    assert_eq!(joined["existing_endpoints"].as_array().unwrap().len(), 2);
    assert!(!joined["added_endpoints"].as_array().unwrap().is_empty());
    assert!(preview_nets.iter().any(|net| net["names"].as_array().unwrap().is_empty()), "expected unnamed wire net in preview");

    params["dry_run"] = json!(false);
    target.apply(INSERT, &params).unwrap();
    let after = target.project().unwrap();
    let mut actual_wires = Vec::new();
    for sheet in after.sheets.iter() {
        for wire in sheet.wires.iter().filter(|wire| wire.ordinal() > watermark) {
            let mut row = wire.inspect();
            row.as_object_mut().unwrap().insert("sheet".into(), json!(sheet.sheet_name));
            actual_wires.push(row);
        }
    }
    assert_eq!(preview_wires, &actual_wires);

    let actual = after.electrical_connectivity();
    let mut actual_touched = Vec::new();
    for group in 0..actual.nets.len() {
        let mut added = Vec::new();
        let mut existing = Vec::new();
        for end in actual.endpoints(group) {
            let id = match end {
                WireEndpoint::Terminal(terminal) => terminal.symbol,
                WireEndpoint::Junction(id) | WireEndpoint::Label(id) | WireEndpoint::NetLabel(id) | WireEndpoint::SheetPin(id) => id,
            };
            if id > watermark {
                added.push(end.inspect());
            } else {
                existing.push(end.inspect());
            }
        }
        if !added.is_empty() {
            actual_touched.push((actual.net_name(group), actual.net_names(group).to_vec(), added, existing));
        }
    }
    let preview_touched: Vec<_> = preview_nets
        .iter()
        .map(|net| {
            (
                net["name"].as_str().unwrap().to_owned(),
                net["names"].as_array().unwrap().iter().map(|item| item.as_str().unwrap().to_owned()).collect::<Vec<_>>(),
                net["added_endpoints"].as_array().unwrap().clone(),
                net["existing_endpoints"].as_array().unwrap().clone(),
            )
        })
        .collect();
    assert_eq!(preview_touched, actual_touched);

    target.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&before, &target.snapshot().unwrap());
}

/// Exceeding the electrical preview response cap refuses `dry_run: true` cleanly without mutating
/// project state or history, and never prevents committing the same valid insertion.
#[test]
fn electrical_preview_cap_refuses_without_mutation_or_blocking_insert() {
    let (mut source, sheet) = fixture();
    let text = saved_block(&mut source, sheet);
    drop(source);

    let mut target = Session::default();
    target.apply("project.new", &json!({"name":"Cap destination"})).unwrap();
    let root = target.project().unwrap().sheet_target();
    let before = target.snapshot().unwrap();
    let revision = target.revision();
    let history = (target.undo.len(), target.redo.len());
    let mut params = json!({"sheet":root.id(),"text":text,"x_nm":0,"y_nm":0,"expected_revision":revision,"dry_run":true});

    let err = electrical::with_test_report_limit(160, || target.execute(INSERT, &params)).unwrap_err();
    assert!(matches!(err, CommandError::CapExceeded(ref msg) if msg.contains("Block electrical preview")), "{err:?}");
    assert!(Arc::ptr_eq(&before, &target.snapshot().unwrap()));
    assert_eq!(target.revision(), revision);
    assert_eq!((target.undo.len(), target.redo.len()), history);

    let err = electrical::with_test_report_limit(160, || target.apply(INSERT, &params)).unwrap_err();
    assert!(matches!(err, CommandError::CapExceeded(ref msg) if msg.contains("Block electrical preview")), "{err:?}");
    assert!(Arc::ptr_eq(&before, &target.snapshot().unwrap()));
    assert_eq!(target.revision(), revision);
    assert_eq!((target.undo.len(), target.redo.len()), history);

    params["dry_run"] = json!(false);
    electrical::with_test_report_limit(160, || target.execute(INSERT, &params)).unwrap();
    assert_ne!(target.revision(), revision);
    assert_eq!(target.project().unwrap().components.len(), 5);
    target.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&before, &target.snapshot().unwrap());
}

/// Cover multi-net joins, direct contact with a previously unconnected existing terminal, and an
/// insertion that adds no wires, ports or nets.
#[test]
fn electrical_preview_joins_multiple_prior_nets_and_unconnected_terminal() {
    let mut target = Session::default();
    target.apply("project.new", &json!({"name":"Edge destination"})).unwrap();
    let root = target.project().unwrap().sheet_target();
    for x in [0, 20 * GRID_NM, 40 * GRID_NM, 60 * GRID_NM] {
        apply(&mut target, crate::PLACE_SYMBOL, json!({"sheet":root.id(),"definition":"resistor","x_nm":x,"y_nm":0}));
    }
    apply(&mut target, net_labels::ADD, json!({"sheet":root.id(),"name":"NET_A","style":"global","x_nm":0,"y_nm":-8*GRID_NM}));
    apply(&mut target, net_labels::ADD, json!({"sheet":root.id(),"name":"NET_B","style":"global","x_nm":20*GRID_NM,"y_nm":-8*GRID_NM}));
    apply(&mut target, net_labels::ADD, json!({"sheet":root.id(),"name":"UNTOUCHED","style":"local","x_nm":40*GRID_NM,"y_nm":-8*GRID_NM}));
    let view = target.project().unwrap().for_sheet(root).unwrap();
    let pins: Vec<_> = view.symbols().iter().map(|symbol| symbol.terminals()).collect();
    let net_a = view.net_labels().iter().find(|label| label.name == "NET_A").unwrap().id;
    let net_b = view.net_labels().iter().find(|label| label.name == "NET_B").unwrap().id;
    let untouched = view.net_labels().iter().find(|label| label.name == "UNTOUCHED").unwrap().id;
    connect(&mut target, root, WireEndpoint::Terminal(pins[0][0]), WireEndpoint::NetLabel(net_a));
    connect(&mut target, root, WireEndpoint::Terminal(pins[1][0]), WireEndpoint::NetLabel(net_b));
    connect(&mut target, root, WireEndpoint::Terminal(pins[2][0]), WireEndpoint::NetLabel(untouched));
    let free_terminal = pins[3][0];
    let free_at = target.project().unwrap().for_sheet(root).unwrap().endpoint_position(WireEndpoint::Terminal(free_terminal)).unwrap();

    // Capture a selection that wires global NET_A to NET_B and places a local marker to land on R4 pin 1.
    let mut bridge_src = Session::default();
    bridge_src.apply("project.new", &json!({"name":"Bridge source"})).unwrap();
    let src_root = bridge_src.project().unwrap().sheet_target();
    apply(&mut bridge_src, net_labels::ADD, json!({"sheet":src_root.id(),"name":"NET_A","style":"global","x_nm":0,"y_nm":0}));
    apply(&mut bridge_src, net_labels::ADD, json!({"sheet":src_root.id(),"name":"NET_B","style":"global","x_nm":8*GRID_NM,"y_nm":0}));
    apply(&mut bridge_src, net_labels::ADD, json!({"sheet":src_root.id(),"name":"TOUCH_PIN","style":"local","x_nm":0,"y_nm":10*GRID_NM}));
    let src_view = bridge_src.project().unwrap().for_sheet(src_root).unwrap();
    let src_a = src_view.net_labels().iter().find(|label| label.name == "NET_A").unwrap().id;
    let src_b = src_view.net_labels().iter().find(|label| label.name == "NET_B").unwrap().id;
    let src_touch = src_view.net_labels().iter().find(|label| label.name == "TOUCH_PIN").unwrap();
    let src_touch_at = src_touch.at;
    let src_touch_id = src_touch.id;
    connect(&mut bridge_src, src_root, WireEndpoint::NetLabel(src_a), WireEndpoint::NetLabel(src_b));
    let wire_id = bridge_src.project().unwrap().for_sheet(src_root).unwrap().wires()[0].id();
    let bridge_text = bridge_src
        .execute(
            CAPTURE,
            &json!({
                "name": "Bridge and tap",
                "sheet": src_root.id(),
                "items": {
                    "symbols": [],
                    "wires": [wire_id],
                    "net_labels": [format!("net-label-{src_a}"), format!("net-label-{src_b}"), format!("net-label-{src_touch_id}")],
                },
                "expected_revision": bridge_src.revision(),
            }),
        )
        .unwrap()["block"]
        .as_str()
        .unwrap()
        .to_owned();
    let doc: Value = serde_json::from_str(&bridge_text).unwrap();
    let anchor_x = doc["anchor"]["x_nm"].as_i64().unwrap();
    let anchor_y = doc["anchor"]["y_nm"].as_i64().unwrap();
    let place_x = free_at.x_nm - (src_touch_at.x_nm - anchor_x);
    let place_y = free_at.y_nm - (src_touch_at.y_nm - anchor_y);

    let preview = target
        .execute(
            INSERT,
            &json!({"sheet":root.id(),"text":bridge_text,"x_nm":place_x,"y_nm":place_y,"expected_revision":target.revision(),"dry_run":true}),
        )
        .unwrap();
    let nets = preview["block_preview"]["electrical"]["nets"].as_array().unwrap();
    assert!(nets.iter().all(|net| net["name"] != "UNTOUCHED"));

    let merged = nets
        .iter()
        .find(|net| {
            let names = net["names"].as_array().unwrap();
            names.iter().any(|n| n == "NET_A") && names.iter().any(|n| n == "NET_B")
        })
        .expect("expected merged NET_A + NET_B group");
    let prior_names: BTreeSet<_> = merged["prior_nets"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect();
    assert_eq!(prior_names, BTreeSet::from(["NET_A", "NET_B"]));
    assert_eq!(merged["existing_endpoints"].as_array().unwrap().len(), 4);

    let tapped = nets.iter().find(|net| net["name"].as_str().unwrap().starts_with("TOUCH_PIN")).expect("expected tapped terminal group");
    assert_eq!(tapped["existing_endpoints"], json!([WireEndpoint::Terminal(free_terminal).inspect()]));
    assert!(tapped["prior_nets"].as_array().unwrap().is_empty(), "previously unconnected terminal must not appear in prior_nets");

    // A block containing only an unconnected part produces empty electrical lists.
    let mut bare_src = Session::default();
    bare_src.apply("project.new", &json!({"name":"Bare source"})).unwrap();
    let bare_root = bare_src.project().unwrap().sheet_target();
    apply(&mut bare_src, crate::PLACE_SYMBOL, json!({"sheet":bare_root.id(),"definition":"resistor","x_nm":0,"y_nm":0}));
    let bare_sym = bare_src.project().unwrap().for_sheet(bare_root).unwrap().symbols()[0].id();
    let bare_text = bare_src
        .execute(
            CAPTURE,
            &json!({"name":"Bare part","sheet":bare_root.id(),"items":{"symbols":[bare_sym],"wires":[]},"expected_revision":bare_src.revision()}),
        )
        .unwrap()["block"]
        .as_str()
        .unwrap()
        .to_owned();
    let bare_preview = target
        .execute(INSERT, &json!({"sheet":root.id(),"text":bare_text,"x_nm":80*GRID_NM,"y_nm":0,"expected_revision":target.revision(),"dry_run":true}))
        .unwrap();
    assert_eq!(bare_preview["block_preview"]["electrical"], json!({"wires":[],"sheet_symbols":[],"nets":[]}));
}

/// Previewing an insertion into a heavily populated schematic reports only newly touched nets and
/// matches committed connectivity endpoint-for-endpoint without scanning or leaking untouched nets.
#[test]
fn electrical_preview_scale_matches_applied_connectivity() {
    let mut source = Session::default();
    source.apply("project.new", &json!({"name":"Scale electrical block"})).unwrap();
    let root = source.project().unwrap().sheet_target();
    for index in 0..24 {
        apply(&mut source, crate::PLACE_SYMBOL, json!({"sheet":root.id(),"definition":"resistor","x_nm":index*10*GRID_NM,"y_nm":0}));
        let (name, style) = if index == 0 { ("COMMON".to_owned(), "global") } else { (format!("NET_{}", index % 6), "local") };
        apply(&mut source, net_labels::ADD, json!({"sheet":root.id(),"name":name,"style":style,"x_nm":index*10*GRID_NM,"y_nm":-6*GRID_NM}));
    }
    let view = source.project().unwrap().for_sheet(root).unwrap();
    let pins: Vec<_> = view.symbols().iter().map(|symbol| symbol.terminals()).collect();
    let labels: Vec<_> = view.net_labels().iter().map(|label| label.id).collect();
    for (pin, label) in pins.iter().zip(labels) {
        connect(&mut source, root, WireEndpoint::Terminal(pin[0]), WireEndpoint::NetLabel(label));
    }
    let block_text =
        source.execute(CAPTURE, &json!({"name":"Wired scale block","sheet":root.id(),"expected_revision":source.revision()})).unwrap()["block"]
            .as_str()
            .unwrap()
            .to_owned();

    let mut target = Session::default();
    target.apply("project.new", &json!({"name":"Scale electrical destination"})).unwrap();
    let dest_root = target.project().unwrap().sheet_target();
    for step in 0..8 {
        apply(&mut target, INSERT, json!({"sheet":dest_root.id(),"text":block_text,"x_nm":step*60*GRID_NM,"y_nm":0}));
    }

    let watermark = target.project().unwrap().allocation_high_water();
    let revision = target.revision();
    let mut params = json!({"sheet":dest_root.id(),"text":block_text,"x_nm":480*GRID_NM,"y_nm":0,"expected_revision":revision,"dry_run":true});
    let reply = target.execute(INSERT, &params).unwrap();
    let preview = &reply["block_preview"]["electrical"];
    assert_eq!(preview["wires"].as_array().unwrap().len(), 24);
    assert_eq!(preview["sheet_symbols"].as_array().unwrap().len(), 1);
    let preview_nets = preview["nets"].as_array().unwrap();
    // Only the 6 local nets of the new block plus the shared global COMMON net are touched.
    assert_eq!(preview_nets.len(), 7);
    let common = preview_nets.iter().find(|net| net["name"] == "COMMON").unwrap();
    assert_eq!(common["prior_nets"].as_array().unwrap().len(), 1);
    assert_eq!(common["existing_endpoints"].as_array().unwrap().len(), 16);

    params["dry_run"] = json!(false);
    target.apply(INSERT, &params).unwrap();
    let after = target.project().unwrap();
    assert_eq!(after.components.len(), 24 * 9);
    let actual = after.borrowed_electrical_connectivity();
    let touched_groups = (0..actual.nets.len())
        .filter(|&group| {
            actual.endpoints(group).any(|end| {
                let id = match end {
                    WireEndpoint::Terminal(terminal) => terminal.symbol,
                    WireEndpoint::Junction(id) | WireEndpoint::Label(id) | WireEndpoint::NetLabel(id) | WireEndpoint::SheetPin(id) => id,
                };
                id > watermark
            })
        })
        .count();
    assert_eq!(preview_nets.len(), touched_groups);
    assert!(actual.nets.len() > 50, "expected large untouched net population");
}

/// Minimal binary PNG header + IHDR bytes (non-UTF-8) for testing asset payload stripping and rejection.
const TEST_PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x02\x00\x00\x00\x90wS\xde";

/// Build a valid two-pad footprint carrying one PNG reference image asset.
fn footprint_with_png_asset(
    id: &str,
    storage: crate::board::footprint_assets::Storage,
    path: String,
    sha256: String,
) -> Arc<crate::board::definition::FootprintDefinition> {
    use crate::board::footprint_assets::{Asset, MediaType, ReferenceImage};
    let mut definition = (*crate::board::definition::basic_components("resistor-0402").unwrap()).clone();
    definition.format = crate::board::definition::USER_ARTWORK_FORMAT.into();
    definition.library = "asset-lib".into();
    definition.id = id.into();
    definition.revision = 1;
    definition.assets = vec![Asset { id: "drawing".into(), sha256, media_type: MediaType::Png, storage, path }];
    definition.reference_images = vec![ReferenceImage {
        asset: "drawing".into(),
        source_layer: None,
        center: Point { x_nm: 0, y_nm: 0 },
        width_nm: 1_000_000,
        height_nm: 1_000_000,
        rotation_mdeg: None,
        opacity_ppm: None,
        visible: None,
    }];
    Arc::new(definition)
}

/// Capturing a block from a project carrying binary PNG and UTF-8 `asset_payloads` strips every
/// payload from `.pcblock`, keeps `Storage::LibraryRelative` footprint definitions intact, and
/// inserts, saves and reopens cleanly offline (including into destinations that hold their own PNGs).
#[test]
fn capture_strips_binary_and_utf8_asset_payloads_and_keeps_library_relative_footprints() {
    use crate::board::{assignment::Assignment, footprint_assets::Storage};

    let mut source = Session::default();
    source.apply("project.new", &json!({"name":"Asset source","create_board":true})).unwrap();
    let root = source.project().unwrap().sheet_target();
    apply(&mut source, crate::PLACE_SYMBOL, json!({"sheet":root.id(),"definition":"resistor","x_nm":0,"y_nm":0}));
    apply(&mut source, hierarchy::CREATE_CHILD, json!({"sheet":root.id(),"name":"ChildStage","x_nm":24*GRID_NM,"y_nm":0}));
    let child = source.project().unwrap().sheets().find(|sheet| sheet.name == "ChildStage").unwrap().target;
    apply(&mut source, crate::PLACE_SYMBOL, json!({"sheet":child.id(),"definition":"resistor","x_nm":12*GRID_NM,"y_nm":0}));

    // Pin a binary PNG (referenced by a LibraryRelative footprint) and an unrelated UTF-8 payload.
    let mut project = Project::clone(&source.snapshot().unwrap());
    let (png_path, png_digest) = crate::persistence::assets::store(Arc::make_mut(&mut project.asset_payloads), TEST_PNG.to_vec()).unwrap();
    let (utf8_path, _) =
        crate::persistence::assets::store(Arc::make_mut(&mut project.asset_payloads), b"unrelated board text asset".to_vec()).unwrap();
    source.open_snapshot(Arc::new(project));

    let lib_fp = footprint_with_png_asset("r-lib-ref", Storage::LibraryRelative, "assets/drawing.png".into(), png_digest);
    let mapping = BTreeMap::from([("1".into(), vec!["1".into()].into()), ("2".into(), vec!["2".into()].into())]);
    for component in source.project().unwrap().components.keys().copied().collect::<Vec<_>>() {
        source
            .assign_native_footprint(
                Assignment {
                    component,
                    library: lib_fp.library.clone(),
                    definition: lib_fp.id.clone(),
                    definition_revision: lib_fp.revision,
                    mapping: mapping.clone(),
                    unconnected_pads: Vec::new(),
                },
                lib_fp.clone(),
            )
            .unwrap();
    }

    let source_docs = crate::persistence::encode_documents(source.snapshot().unwrap()).unwrap();
    assert!(std::str::from_utf8(&source_docs[&png_path]).is_err());
    assert!(source_docs.contains_key(&utf8_path));

    let sheet_block =
        source.execute(CAPTURE, &json!({"name":"Asset sheet","sheet":child.id(),"expected_revision":source.revision()})).unwrap()["block"]
            .as_str()
            .unwrap()
            .to_owned();
    let root_symbol = source.project().unwrap().for_sheet(root).unwrap().symbols()[0].id();
    let selection_block = source
        .execute(
            CAPTURE,
            &json!({"name":"Asset selection","sheet":root.id(),"items":{"symbols":[root_symbol],"wires":[]},"expected_revision":source.revision()}),
        )
        .unwrap()["block"]
        .as_str()
        .unwrap()
        .to_owned();
    drop(source);

    for (label, text) in [("sheet", sheet_block), ("selection", selection_block)] {
        let decoded: Value = serde_json::from_str(&text).unwrap();
        let documents = decoded["documents"].as_object().unwrap();
        assert!(!documents.keys().any(|path| path.starts_with("assets/")), "{label} leaked asset payloads into .pcblock");

        // Offline destination without source catalog: preview, insert, save, and reopen cleanly.
        let mut target = Session::default();
        target.apply("project.new", &json!({"name":"Offline destination"})).unwrap();
        let mut dest_project = Project::clone(&target.snapshot().unwrap());
        let (dest_png_path, _) = crate::persistence::assets::store(Arc::make_mut(&mut dest_project.asset_payloads), TEST_PNG.to_vec()).unwrap();
        target.open_snapshot(Arc::new(dest_project));

        let preview = target.execute(INSERT, &json!({"text":text,"x_nm":0,"y_nm":0,"expected_revision":target.revision(),"dry_run":true})).unwrap();
        assert_eq!(preview["block_preview"]["counts"]["symbols"], 1, "{label}");
        apply(&mut target, INSERT, json!({"text":text,"x_nm":0,"y_nm":0}));

        let after = target.snapshot().unwrap();
        assert_eq!(after.asset_payload(&dest_png_path), Some(TEST_PNG), "{label} must preserve destination assets");
        let saved = crate::persistence::encode_documents(after).unwrap();
        let reopened = crate::persistence::decode_documents(&saved).unwrap();
        assert_eq!(reopened.all_symbols().count(), 1, "{label} reopen symbol count");
        let pinned_fp = reopened.schematic_packages.definitions.get(&lib_fp.key()).expect("library-relative footprint preserved");
        assert_eq!(pinned_fp.assets[0].storage, Storage::LibraryRelative);
    }
}

/// Capturing a component whose assigned footprint or selected native part references a
/// `Storage::Packaged` asset is refused cleanly without mutating state, while capturing an
/// unrelated component from the same project still succeeds.
#[test]
fn capture_refuses_packaged_footprint_assets_on_captured_components_only() {
    use crate::board::{assignment::Assignment, footprint_assets::Storage};

    let mut source = Session::default();
    source.apply("project.new", &json!({"name":"Packaged asset source","create_board":true})).unwrap();
    let root = source.project().unwrap().sheet_target();
    apply(&mut source, crate::PLACE_SYMBOL, json!({"sheet":root.id(),"definition":"resistor","x_nm":0,"y_nm":0}));
    apply(&mut source, crate::PLACE_SYMBOL, json!({"sheet":root.id(),"definition":"resistor","x_nm":24*GRID_NM,"y_nm":0}));

    let mut project = Project::clone(&source.snapshot().unwrap());
    let (png_path, png_digest) = crate::persistence::assets::store(Arc::make_mut(&mut project.asset_payloads), TEST_PNG.to_vec()).unwrap();
    source.open_snapshot(Arc::new(project));

    let packaged_fp = footprint_with_png_asset("r-packaged", Storage::Packaged, png_path.clone(), png_digest.clone());
    let symbols: Vec<_> = source.project().unwrap().symbols().iter().map(|s| (s.id(), s.component)).collect();
    let mapping = BTreeMap::from([("1".into(), vec!["1".into()].into()), ("2".into(), vec!["2".into()].into())]);
    source
        .assign_native_footprint(
            Assignment {
                component: symbols[1].1,
                library: packaged_fp.library.clone(),
                definition: packaged_fp.id.clone(),
                definition_revision: packaged_fp.revision,
                mapping,
                unconnected_pads: Vec::new(),
            },
            packaged_fp,
        )
        .unwrap();

    // Capturing the unrelated component R1 succeeds despite R2's packaged binary PNG in project.asset_payloads.
    let r1_block = source
        .execute(
            CAPTURE,
            &json!({"name":"Clean R1","sheet":root.id(),"items":{"symbols":[symbols[0].0],"wires":[]},"expected_revision":source.revision()}),
        )
        .unwrap()["block"]
        .as_str()
        .unwrap()
        .to_owned();
    let r1_decoded: Value = serde_json::from_str(&r1_block).unwrap();
    assert!(!r1_decoded["documents"].as_object().unwrap().keys().any(|path| path.starts_with("assets/")));

    // Capturing R2 (by selection or whole-sheet) is refused cleanly without mutating state or history.
    let before = source.snapshot().unwrap();
    let revision = source.revision();
    let history = (source.undo.len(), source.redo.len());
    for params in [
        json!({"name":"Packaged R2","sheet":root.id(),"items":{"symbols":[symbols[1].0],"wires":[]},"expected_revision":revision}),
        json!({"name":"Packaged sheet","sheet":root.id(),"expected_revision":revision}),
    ] {
        let err = source.execute(CAPTURE, &params).unwrap_err();
        assert!(matches!(&err, CommandError::InvalidParams(reason) if reason.contains("packaged footprint assets")), "{err:?}");
        assert!(Arc::ptr_eq(&before, &source.snapshot().unwrap()));
        assert_eq!(source.revision(), revision);
        assert_eq!((source.undo.len(), source.redo.len()), history);
    }

    // Selected native part whose resolved footprint variant carries Storage::Packaged is also refused.
    let part_docs: crate::library::sources::Documents = [
        ("library.json", include_str!("../../../../../examples/native-parts/library.json")),
        ("symbols/resistor.json", include_str!("../../../../../examples/native-parts/symbols/resistor.json")),
        ("footprints/resistor-0603.json", include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json")),
        ("categories/resistor.json", include_str!("../../../../../examples/native-parts/categories/resistor.json")),
        ("parts/resistor.json", include_str!("../../../../../examples/native-parts/parts/resistor.json")),
        ("manufacturer-parts/test-resistor.json", include_str!("../../../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")),
    ]
    .into_iter()
    .map(|(path, text)| (path.into(), text.into()))
    .collect();
    let mut part_source = Session::default();
    part_source.apply("project.new", &json!({"name":"Part variant source","create_board":false})).unwrap();
    part_source.execute(crate::library::sources::LOAD, &json!({"source":"native-parts","documents":part_docs})).unwrap();
    let reference = crate::library::parts::Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    let digest = crate::library::sources::part_digest(part_source.libraries.resolve_part(&reference).unwrap());
    apply(
        &mut part_source,
        crate::part_instances::PLACE_PART,
        json!({
            "library": "parts-demo",
            "definition": "resistor",
            "definition_revision": 1,
            "definition_digest": digest,
            "x_nm": 0,
            "y_nm": 0,
        }),
    );

    // Attach a packaged PNG asset to the part's resolved footprint variant (even with no package assigned).
    let mut part_project = Project::clone(&part_source.snapshot().unwrap());
    crate::persistence::assets::store(Arc::make_mut(&mut part_project.asset_payloads), TEST_PNG.to_vec()).unwrap();
    let comp_id = *part_project.components.keys().next().unwrap();
    let part_comp = Arc::make_mut(&mut part_project.components).get_mut(&comp_id).unwrap();
    let selection = part_comp.part.as_mut().unwrap();
    selection.package = None;
    let resolved_mut = Arc::make_mut(&mut selection.resolved);
    let variant = resolved_mut.footprints.get_mut("0603").unwrap();
    let mut updated_fp = (**variant).clone();
    updated_fp.format = crate::board::definition::USER_ARTWORK_FORMAT.into();
    updated_fp.assets = vec![crate::board::footprint_assets::Asset {
        id: "drawing".into(),
        sha256: png_digest,
        media_type: crate::board::footprint_assets::MediaType::Png,
        storage: Storage::Packaged,
        path: png_path,
    }];
    updated_fp.reference_images = vec![crate::board::footprint_assets::ReferenceImage {
        asset: "drawing".into(),
        source_layer: None,
        center: Point { x_nm: 0, y_nm: 0 },
        width_nm: 1_000_000,
        height_nm: 1_000_000,
        rotation_mdeg: None,
        opacity_ppm: None,
        visible: None,
    }];
    *variant = Arc::new(updated_fp);
    Arc::make_mut(&mut part_project.schematic_packages).remove_component(comp_id);
    assert!(crate::persistence::encode_documents(Arc::new(part_project.clone())).is_ok());
    part_source.open_snapshot(Arc::new(part_project));

    let before = part_source.snapshot().unwrap();
    let revision = part_source.revision();
    let history = (part_source.undo.len(), part_source.redo.len());
    let err = part_source.execute(CAPTURE, &json!({"name":"Packaged variant","expected_revision":revision})).unwrap_err();
    assert!(matches!(&err, CommandError::InvalidParams(reason) if reason.contains("packaged footprint assets")), "{err:?}");
    assert!(Arc::ptr_eq(&before, &part_source.snapshot().unwrap()));
    assert_eq!(part_source.revision(), revision);
    assert_eq!((part_source.undo.len(), part_source.redo.len()), history);
}
