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

/// A mixed bus consumes labels on its child only. A parent one below the label cap
/// can accept the sheet symbol even though it could not accept the three labels.
#[test]
fn mixed_bus_checks_the_child_label_budget_not_the_parent() {
    let mut source = Session::default();
    source.apply("project.new", &json!({})).unwrap();
    for (index, (name, style)) in [("G[0..1]", "bus"), ("G0", "global"), ("G1", "local")].into_iter().enumerate() {
        apply(&mut source, net_labels::ADD, json!({"name":name,"style":style,"x_nm":index as i64*GRID_NM,"y_nm":0}));
    }
    let ids: Vec<_> = source.project().unwrap().net_labels().iter().map(|label| label.object_id()).collect();
    let capture = json!({"name":"Mixed bus","items":{"symbols":[],"wires":[],"net_labels":ids},"expected_revision":source.revision()});
    let block = source.execute(CAPTURE, &capture).unwrap();
    let mut target = Session::default();
    target.apply("project.new", &json!({})).unwrap();
    for index in 0..net_labels::MAX_LABELS - 1 {
        apply(&mut target, net_labels::ADD, json!({"name":format!("NET{index}"),"style":"local","x_nm":index as i64*GRID_NM,"y_nm":0}));
    }
    let before = target.snapshot().unwrap();
    let mut insert = json!({"text":block["block"],"x_nm":0,"y_nm":20*GRID_NM,"dry_run":true,"expected_revision":target.revision()});
    let preview = target.execute(INSERT, &insert).unwrap();
    assert_eq!(preview["block_preview"]["counts"]["sheets"], 1);
    assert_eq!(preview["block_preview"]["counts"]["net_labels"], 3);
    assert!(Arc::ptr_eq(&before, &target.snapshot().unwrap()));
    insert["dry_run"] = json!(false);
    target.execute(INSERT, &insert).unwrap();
    let after = target.snapshot().unwrap();
    assert_eq!(after.net_labels(), before.net_labels());
    assert_eq!(after.sheet_symbols().len(), 1);
    assert_eq!(after.sheets[1].net_labels.len(), 3);
    target.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&before, &target.snapshot().unwrap());
}

/// Capture only the selection: unlike a whole sheet, it has no explicit container.
/// The second anchor can resolve through a newly placed part or an included child.
fn late_bus(labels: [(&str, &str); 3], resistors: i64, child: bool) -> String {
    let mut source = Session::default();
    source.apply("project.new", &json!({})).unwrap();
    let root = source.project().unwrap().sheet_target();
    for index in 0..resistors {
        apply(&mut source, crate::PLACE_SYMBOL, json!({"definition":"resistor","x_nm":index*24*GRID_NM,"y_nm":0}));
    }
    for (index, (name, style)) in labels.into_iter().enumerate() {
        apply(&mut source, net_labels::ADD, json!({"name":name,"style":style,"x_nm":index as i64*24*GRID_NM,"y_nm":-16*GRID_NM}));
    }
    if child {
        apply(&mut source, hierarchy::CREATE_CHILD, json!({"sheet":root.id(),"name":"Included","x_nm":0,"y_nm":0}));
    }
    let view = source.project().unwrap().for_sheet(root).unwrap();
    let capture = json!({
        "name":"Late bus", "sheet":root.id(), "expected_revision":source.revision(),
        "objects":view.sheet_symbols().iter().map(|s| format!("sheet-symbol-{}",s.id)).collect::<Vec<_>>(),
        "items":{
            "symbols":view.symbols().iter().map(|s| s.id()).collect::<Vec<_>>(), "wires":[],
            "net_labels":view.net_labels().iter().map(|label| label.object_id()).collect::<Vec<_>>()
        }
    });
    source.execute(CAPTURE, &capture).unwrap()["block"].as_str().unwrap().to_owned()
}

/// Preview and commit must agree on scope and leave only one undoable edit.
fn insert_late_bus(target: &mut Session, text: &str, added_sheets: usize) -> Arc<Project> {
    let before = target.snapshot().unwrap();
    let revision = target.revision();
    let history = (target.undo.len(), target.redo.len());
    let mut params = json!({"text":text,"x_nm":0,"y_nm":40*GRID_NM,"expected_revision":revision,"dry_run":true});
    let preview = target.execute(INSERT, &params).unwrap();
    assert_eq!(preview["block_preview"]["counts"]["sheets"], added_sheets);
    assert_eq!(preview["block_preview"]["counts"]["net_labels"], 3);
    assert!(Arc::ptr_eq(&before, &target.snapshot().unwrap()));
    assert_eq!(target.revision(), revision);
    assert_eq!((target.undo.len(), target.redo.len()), history);
    params["dry_run"] = json!(false);
    target.execute(INSERT, &params).unwrap();
    let after = target.snapshot().unwrap();
    assert_eq!(after.sheets.len(), before.sheets.len() + added_sheets);
    assert_eq!(after.sheet_symbols().len(), added_sheets);
    assert_eq!(&after.net_labels()[..before.net_labels().len()], before.net_labels());
    let labels = if after.net_labels().len() > before.net_labels().len() {
        &after.net_labels()[before.net_labels().len()..]
    } else {
        after.sheets.last().unwrap().net_labels.as_slice()
    };
    assert_eq!(labels.len(), 3);
    for (i, label) in labels.iter().enumerate() {
        assert_eq!(preview["block_preview"]["labels"][i]["name"], label.name);
    }
    target.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&before, &target.snapshot().unwrap());
    after
}

/// An extra page would silently change the existing terminals from A=B to B=C.
#[test]
fn fresh_references_complete_anchors_without_changing_existing_nets() {
    let mut target = Session::default();
    target.apply("project.new", &json!({})).unwrap();
    let root = target.project().unwrap().sheet_target();
    for (i, name) in ["N1", "N${##}", "N2"].into_iter().enumerate() {
        let x = i as i64 * 24 * GRID_NM;
        apply(&mut target, crate::PLACE_SYMBOL, json!({"definition":"capacitor","x_nm":x,"y_nm":0}));
        apply(&mut target, net_labels::ADD, json!({"name":name,"style":"local","x_nm":x,"y_nm":-8*GRID_NM}));
        let view = target.snapshot().unwrap();
        connect(&mut target, root, WireEndpoint::Terminal(view.symbols()[i].terminals()[1]), WireEndpoint::NetLabel(view.net_labels()[i].id));
    }
    let check = |view: &Project| {
        let graph = view.electrical_connectivity();
        let net = |i: usize| graph.net_index_for(view.symbols()[i].terminals()[1]).unwrap();
        assert_eq!(net(0), net(1));
        assert_ne!(net(0), net(2));
    };
    check(&target.snapshot().unwrap());
    for first in ["R1", "R${#}"] {
        let text = late_bus([("R[1..2]", "bus"), (first, "global"), ("${R2:REFERENCE}", "global")], 2, false);
        let after = insert_late_bus(&mut target, &text, 0);
        check(&after);
        assert_eq!(after.resolved_net_name(&after.net_labels()[4].name), "R1");
        assert_eq!(after.resolved_net_name(&after.net_labels()[5].name), "R2");
    }
    // Even a genuinely mixed bus may not silently reconnect those existing terminals.
    let mixed = late_bus([("R[1..2]", "bus"), ("${R1:REFERENCE}", "global"), ("R2", "local")], 1, false);
    assert_existing_name_refusal(&mut target, &mixed);
}

/// Both paths must refuse before publishing or consuming an edit, including after undo.
fn assert_existing_name_refusal(target: &mut Session, text: &str) {
    assert_name_refusal(target, text, 0, "existing electrical name");
}

fn assert_name_refusal(target: &mut Session, text: &str, x: i64, expected: &str) {
    let sheet = target.project().unwrap().sheet_target();
    assert_name_refusal_on(target, sheet, text, x, expected);
}

/// Refusal must be atomic on a non-first destination too.
fn assert_name_refusal_on(target: &mut Session, sheet: SheetTarget, text: &str, x: i64, expected: &str) {
    let before = target.snapshot().unwrap();
    let revision = target.revision();
    let history = (target.undo.len(), target.redo.len());
    for dry_run in [true, false] {
        let params = json!({"sheet":sheet.id(),"text":text,"x_nm":x,"y_nm":40*GRID_NM,"expected_revision":revision,"dry_run":dry_run});
        assert!(matches!(target.execute(INSERT, &params), Err(CommandError::InvalidParams(reason)) if reason.contains(expected)));
        assert!(Arc::ptr_eq(&before, &target.snapshot().unwrap()));
        assert_eq!(target.revision(), revision);
        assert_eq!((target.undo.len(), target.redo.len()), history);
    }
}

/// Attach each local to a separate terminal of a two-pin part, extending away from the body.
fn wired_locals(definition: &str, names: &[&str]) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    apply(&mut session, crate::PLACE_SYMBOL, json!({"definition":definition,"x_nm":0,"y_nm":0}));
    let project = session.snapshot().unwrap();
    let symbol = &project.symbols()[0];
    for (i, name) in names.iter().enumerate() {
        let pin = symbol.pins()[i];
        let x = pin.x_nm + pin.x_nm.signum() * 8 * GRID_NM;
        let y = pin.y_nm + pin.y_nm.signum() * 8 * GRID_NM;
        apply(&mut session, net_labels::ADD, json!({"name":name,"style":"local","x_nm":x,"y_nm":y}));
        let label = session.project().unwrap().net_labels()[i].id;
        connect(&mut session, project.sheet_target(), WireEndpoint::Terminal(symbol.terminals()[i]), WireEndpoint::NetLabel(label));
    }
    session
}

/// The third copy would activate R3 in the first two copies, joining one terminal
/// to the host and another to a different copy despite all five wires being separate.
#[test]
fn repeated_flat_block_cannot_reconnect_earlier_copies() {
    let mut source = wired_locals("resistor", &["R3", "${R3:REFERENCE}"]);
    let view = source.snapshot().unwrap();
    let items = json!({
        "symbols":[view.symbols()[0].id()],
        "net_labels":view.net_labels().iter().map(|label| label.object_id()).collect::<Vec<_>>(),
        "wires":view.wires().iter().map(|wire| wire.id()).collect::<Vec<_>>()
    });
    let capture = json!({"name":"Flat pair","items":items,"expected_revision":source.revision()});
    let block = source.execute(CAPTURE, &capture).unwrap();
    let text = block["block"].as_str().unwrap();
    let mut target = wired_locals("capacitor", &["R3~1"]);
    for (x, reference) in [(40, "R1"), (80, "R2")] {
        let mut params = json!({"text":text,"x_nm":x*GRID_NM,"y_nm":0,"expected_revision":target.revision(),"dry_run":true});
        let preview = target.execute(INSERT, &params).unwrap();
        assert_eq!(preview["block_preview"]["references"], json!([reference]));
        params["dry_run"] = json!(false);
        target.execute(INSERT, &params).unwrap();
        let after = target.snapshot().unwrap();
        assert_eq!(after.reference(after.symbols().last().unwrap()), reference);
    }
    let view = target.snapshot().unwrap();
    let graph = view.electrical_connectivity();
    let mut nets = BTreeSet::new();
    for (i, pin) in [(0, 0), (1, 0), (1, 1), (2, 0), (2, 1)] {
        assert!(nets.insert(graph.net_index_for(view.symbols()[i].terminals()[pin]).unwrap()));
    }
    assert_existing_name_refusal(&mut target, text);
}

/// A resistor in the implicit child can complete a project-wide reference even
/// when the parent is too full to perform the flat trial. Without it the bus fits.
#[test]
fn mixed_bus_cannot_reconnect_parent_via_fresh_reference() {
    let labels = [("G[0..1]", "bus"), ("G0", "global"), ("G1", "local")];
    let safe = late_bus(labels, 0, false);
    let unsafe_block = late_bus(labels, 1, false);
    let mut target = wired_locals("capacitor", &["R1", "${R1:REFERENCE}"]);
    for load in [2, net_labels::MAX_LABELS - 1, net_labels::MAX_LABELS] {
        for i in target.project().unwrap().net_labels().len()..load {
            apply(&mut target, net_labels::ADD, json!({"name":format!("NET{i}"),"style":"local","x_nm":i as i64*GRID_NM,"y_nm":-32*GRID_NM}));
        }
        let after = insert_late_bus(&mut target, &safe, 1);
        let graph = after.electrical_connectivity();
        let pins = after.symbols()[0].terminals();
        assert_ne!(graph.net_index_for(pins[0]).unwrap(), graph.net_index_for(pins[1]).unwrap());
        assert_existing_name_refusal(&mut target, &unsafe_block);
    }
}

/// A copied child completes G2 on its own; an extra container would make it G3.
#[test]
fn included_descendant_completes_bus_anchors() {
    let text = late_bus([("G[1..2]", "bus"), ("G1", "global"), ("G${##}", "global")], 0, true);
    let mut target = Session::default();
    target.apply("project.new", &json!({})).unwrap();
    let after = insert_late_bus(&mut target, &text, 1);
    assert_eq!(after.net_labels().len(), 3);
    assert_eq!(after.resolved_net_name(&after.net_labels()[2].name), "G2");
}

/// A late mixed anchor needs only a child; a late complete pair still needs room on the parent.
#[test]
fn late_references_charge_only_the_selected_scope() {
    let mut target = Session::default();
    target.apply("project.new", &json!({})).unwrap();
    for index in 0..net_labels::MAX_LABELS - 1 {
        apply(&mut target, net_labels::ADD, json!({"name":format!("NET{index}"),"style":"local","x_nm":index as i64*GRID_NM,"y_nm":0}));
    }
    let mixed = late_bus([("R[1..2]", "bus"), ("${R1:REFERENCE}", "global"), ("R2", "local")], 1, false);
    let after = insert_late_bus(&mut target, &mixed, 1);
    assert_eq!(after.net_labels().len(), net_labels::MAX_LABELS - 1);
    let child = after.for_sheet(after.sheets().nth(1).unwrap().target).unwrap();
    assert_eq!(child.resolved_net_name(&child.net_labels()[1].name), "R1");
    assert_eq!(child.net_labels()[2].name, "R2");
    let full = late_bus([("R[1..2]", "bus"), ("R1", "global"), ("${R2:REFERENCE}", "global")], 2, false);
    let before = target.snapshot().unwrap();
    let revision = target.revision();
    let history = (target.undo.len(), target.redo.len());
    for dry_run in [true, false] {
        let params = json!({"text":full,"x_nm":0,"y_nm":40*GRID_NM,"expected_revision":revision,"dry_run":dry_run});
        assert!(matches!(target.execute(INSERT, &params), Err(CommandError::CapExceeded(reason)) if reason.contains("named labels")));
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
        ("source_pages", json!({"total":65,"numbers":[2],"groups":[]}), "invalid reusable block source pages"),
        ("source_pages", json!({"total":1,"numbers":[2],"groups":[]}), "invalid reusable block source pages"),
        ("source_pages", json!({"total":2,"numbers":[0],"groups":[]}), "invalid reusable block source pages"),
        ("source_pages", json!({"total":2,"numbers":[1,2],"groups":[]}), "invalid reusable block source pages"),
        ("source_pages", json!({"total":2,"numbers":[2],"groups":[],"extra":1}), "invalid reusable block document"),
        ("source_pages", json!({"total":2,"numbers":[2]}), "invalid reusable block document"),
        ("source_pages", json!({"total":2,"numbers":[2],"groups":[1]}), "copied electrical group"),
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
    let positional = json!([
        item["format"],
        item["id"],
        item["revision"],
        item["name"],
        item["root_sheet"],
        item["anchor"],
        item["source_pages"],
        item["documents"]
    ])
    .to_string();
    assert_eq!(item["source_pages"], json!({"total":2,"numbers":[2],"groups":[]}));
    let duplicate_pages = text.replacen("\"source_pages\":", &format!("\"source_pages\":{},\"source_pages\":", item["source_pages"]), 1);
    item.as_object_mut().unwrap().remove("source_pages");
    assert!(text.contains("\"project.json\":"));
    let duplicate_docs = text.replacen("\"documents\":{", "\"documents\":{\"project.json\":\"{}\",", 1);
    assert_ne!(duplicate_docs, text);
    let mut unwrapped: Value = serde_json::from_str(&wrapped_text).unwrap();
    unwrapped["root_sheet"] = json!(sheet.id());
    for (raw, message) in [
        (positional, "invalid reusable block document"),
        (item.to_string(), "invalid reusable block document"),
        (duplicate_pages, "invalid reusable block document"),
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

/// Place both amplifier units with bare shared supplies 3 and 4.
fn dual_amplifier_source() -> Session {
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

    session
}

/// Contacting one appearance of a shared pin connects both units, but not a different pin.
#[test]
fn bare_shared_supply_is_one_copied_terminal() {
    let mut source = dual_amplifier_source();
    let root = source.project().unwrap().sheet_target();
    let text = capture_wired_selection(&mut source, root);
    for bridge in [false, true] {
        let mut target = bus_context("");
        let gnd = target.libraries.latest_symbol("power", "gnd").unwrap();
        for y in [0, 10_160_000].into_iter().take(if bridge { 2 } else { 1 }) {
            apply(
                &mut target,
                crate::PLACE_SYMBOL,
                json!({
                    "library":"power","definition":"gnd","definition_revision":gnd.revision(),
                    "definition_digest":crate::library::sources::symbol_digest(&gnd).unwrap(),"value":"GND","x_nm":0,"y_nm":y
                }),
            );
        }
        let before = target.snapshot().unwrap();
        let contact = before.symbols()[0].pins()[0];
        let mut params = json!({"text":text,"x_nm":contact.x_nm,"y_nm":contact.y_nm+5_080_000,"expected_revision":target.revision()});
        for dry_run in [true, false] {
            params["dry_run"] = json!(dry_run);
            let result = target.execute(INSERT, &params);
            if bridge {
                assert!(matches!(result, Err(CommandError::InvalidParams(reason)) if reason.contains("merge copied electrical groups")));
            } else {
                result.unwrap();
            }
            if dry_run || bridge {
                assert!(Arc::ptr_eq(&before, &target.snapshot().unwrap()));
            }
        }
        if !bridge {
            let docs = crate::persistence::encode_documents(target.snapshot().unwrap()).unwrap();
            let reopened = crate::persistence::decode_documents(&docs).unwrap();
            let graph = reopened.electrical_connectivity();
            let ground = graph.net_index_for(reopened.symbols()[0].terminals()[0]).unwrap();
            assert_eq!(reopened.symbols().len(), 3);
            for unit in &reopened.symbols()[1..] {
                let supply = unit.terminals().into_iter().find(|pin| pin.number() == "3").unwrap();
                assert_eq!(graph.net_index_for(supply).unwrap(), ground);
            }
            target.apply("edit.undo", &Value::Null).unwrap();
            assert_eq!(target.project().unwrap().symbols().len(), 1);
        }
    }
}

/// Capturing only one placed unit of a multi-unit part is refused without mutating state.
#[test]
fn capture_rejects_partial_multi_unit_part() {
    let mut session = dual_amplifier_source();
    let before = session.snapshot().unwrap();
    let first = &before.symbols()[0];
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

/// Flat selections with a mixed or overlapping anchored vector bus are wrapped into their own
/// child sheet scope on insertion (reflected in preview and commit) so unanchored local members
/// stay attached to their bus without shorting across copies or into pre-existing destination
/// nets (including templated labels), while global anchors still join and disjoint purely local
/// buses isolate. Fully anchored flat buses stay on the destination sheet without wrapping.
#[test]
fn flat_block_keeps_mixed_anchored_bus_members_and_isolates_disjoint_same_prefix_bus() {
    let mut source = Session::default();
    source.apply("project.new", &json!({"name":"Flat bus source"})).unwrap();
    let root = source.project().unwrap().sheet_target();
    for index in 0..3 {
        apply(&mut source, crate::PLACE_SYMBOL, json!({"sheet":root.id(),"definition":"resistor","x_nm":index*24*GRID_NM,"y_nm":0}));
    }
    apply(&mut source, net_labels::ADD, json!({"sheet":root.id(),"name":"G[0..1]","style":"bus","x_nm":0,"y_nm":-12*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":root.id(),"name":"G0","style":"global","x_nm":-10*GRID_NM,"y_nm":-6*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":root.id(),"name":"G1","style":"local","x_nm":10*GRID_NM,"y_nm":-6*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":root.id(),"name":"G[1..2]","style":"bus","x_nm":24*GRID_NM,"y_nm":-12*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":root.id(),"name":"G2","style":"local","x_nm":24*GRID_NM,"y_nm":-6*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":root.id(),"name":"G[3..4]","style":"bus","x_nm":48*GRID_NM,"y_nm":-12*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":root.id(),"name":"G3","style":"local","x_nm":42*GRID_NM,"y_nm":-6*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":root.id(),"name":"G4","style":"local","x_nm":58*GRID_NM,"y_nm":-6*GRID_NM}));

    let view = source.project().unwrap().for_sheet(root).unwrap();
    let pins: Vec<_> = view.symbols().iter().map(|symbol| symbol.terminals()).collect();
    let label_id = |name: &str| view.net_labels().iter().find(|label| label.name == name).unwrap().id;
    connect(&mut source, root, WireEndpoint::Terminal(pins[0][0]), WireEndpoint::NetLabel(label_id("G0")));
    connect(&mut source, root, WireEndpoint::Terminal(pins[0][1]), WireEndpoint::NetLabel(label_id("G1")));
    connect(&mut source, root, WireEndpoint::Terminal(pins[1][0]), WireEndpoint::NetLabel(label_id("G2")));
    connect(&mut source, root, WireEndpoint::Terminal(pins[2][0]), WireEndpoint::NetLabel(label_id("G3")));
    connect(&mut source, root, WireEndpoint::Terminal(pins[2][1]), WireEndpoint::NetLabel(label_id("G4")));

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

    // Destination project resolves `${PROJECTNAME}` to `G1` on the root sheet.
    let mut target = Session::default();
    target.apply("project.new", &json!({"name":"G1"})).unwrap();
    let dest_root = target.project().unwrap().sheet_target();
    apply(&mut target, crate::PLACE_SYMBOL, json!({"sheet":dest_root.id(),"definition":"resistor","x_nm":0,"y_nm":40*GRID_NM}));
    apply(&mut target, net_labels::ADD, json!({"sheet":dest_root.id(),"name":"${PROJECTNAME}","style":"local","x_nm":0,"y_nm":34*GRID_NM}));
    let dest_view = target.project().unwrap().for_sheet(dest_root).unwrap();
    let dest_g1_pin = dest_view.symbols()[0].terminals()[0];
    let dest_g1_label = dest_view.net_labels()[0].id;
    connect(&mut target, dest_root, WireEndpoint::Terminal(dest_g1_pin), WireEndpoint::NetLabel(dest_g1_label));

    let before_revision = target.revision();
    let preview = target
        .execute(INSERT, &json!({"sheet":dest_root.id(),"text":block_text,"x_nm":0,"y_nm":0,"dry_run":true,"expected_revision":before_revision}))
        .unwrap();
    assert_eq!(target.revision(), before_revision);
    assert_eq!(preview["block_preview"]["counts"]["sheets"], 1);
    let preview_sheet = preview["block_preview"]["sheets"][0].as_str().unwrap().to_owned();
    let preview_labels: Vec<(&str, &str)> = preview["block_preview"]["labels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| (entry["sheet"].as_str().unwrap(), entry["name"].as_str().unwrap()))
        .collect();
    assert!(preview_labels.iter().all(|(sheet, _)| *sheet == preview_sheet));
    assert_eq!(
        preview_labels.iter().map(|(_, name)| *name).collect::<Vec<_>>(),
        vec!["G[0..1]", "G0", "G1", "G[1..2]", "G2", "G~1_[3..4]", "G~1_3", "G~1_4"]
    );

    apply(&mut target, INSERT, json!({"sheet":dest_root.id(),"text":block_text,"x_nm":0,"y_nm":0}));
    apply(&mut target, INSERT, json!({"sheet":dest_root.id(),"text":block_text,"x_nm":60*GRID_NM,"y_nm":0}));

    let project = target.snapshot().unwrap();
    let children: Vec<_> = project.sheets().filter(|sheet| sheet.target != dest_root).collect();
    assert_eq!(children.len(), 2);
    assert_eq!(children[0].name, preview_sheet);
    assert_eq!(project.for_sheet(dest_root).unwrap().sheet_symbols().len(), 2);

    let mut g0_pins = Vec::new();
    let mut g1_pins = Vec::new();
    let mut g2_pins = Vec::new();
    let mut g0_nets = Vec::new();
    let mut g1_nets = Vec::new();
    let mut g2_nets = Vec::new();
    let mut isolated_bus_names = Vec::new();
    let mut isolated_member_nets = BTreeSet::new();
    for child in &children {
        let sheet = project.for_sheet(child.target).unwrap();
        let anchored = sheet.net_labels().iter().find(|l| l.style == net_labels::Style::Bus && l.name == "G[0..1]").unwrap();
        let overlap = sheet.net_labels().iter().find(|l| l.style == net_labels::Style::Bus && l.name == "G[1..2]").unwrap();
        let isolated = sheet.net_labels().iter().find(|l| l.style == net_labels::Style::Bus && l.name.starts_with("G~")).unwrap();
        isolated_bus_names.push(isolated.name.clone());

        let inspected = target.execute(net_labels::bus::INSPECT, &json!({"sheet":child.target.id(),"id":anchored.object_id()})).unwrap();
        assert_eq!(inspected["members"][0]["name"], "G0");
        assert_eq!(inspected["members"][1]["name"], "G1");
        let g0_net = inspected["members"][0]["net"].as_str().unwrap().to_owned();
        let g1_net = inspected["members"][1]["net"].as_str().unwrap().to_owned();
        assert_ne!(g0_net, g1_net);
        g0_nets.push(g0_net);
        g1_nets.push(g1_net.clone());

        let overlap_inspected = target.execute(net_labels::bus::INSPECT, &json!({"sheet":child.target.id(),"id":overlap.object_id()})).unwrap();
        assert_eq!(overlap_inspected["members"][0]["name"], "G1");
        assert_eq!(overlap_inspected["members"][1]["name"], "G2");
        assert_eq!(overlap_inspected["members"][0]["net"].as_str().unwrap(), g1_net);
        let g2_net = overlap_inspected["members"][1]["net"].as_str().unwrap().to_owned();
        assert_ne!(g1_net, g2_net);
        g2_nets.push(g2_net);

        let local_inspected = target.execute(net_labels::bus::INSPECT, &json!({"sheet":child.target.id(),"id":isolated.object_id()})).unwrap();
        for member in local_inspected["members"].as_array().unwrap() {
            assert!(isolated_member_nets.insert(member["net"].as_str().unwrap().to_owned()));
        }

        let child_pins: Vec<_> = sheet.symbols().iter().map(|symbol| symbol.terminals()).collect();
        g0_pins.push(child_pins[0][0]);
        g1_pins.push(child_pins[0][1]);
        g2_pins.push(child_pins[1][0]);
    }

    assert_eq!(isolated_bus_names, vec!["G~1_[3..4]", "G~2_[3..4]"]);
    assert_eq!(isolated_member_nets.len(), 4);
    assert_eq!(g0_nets[0], g0_nets[1]);
    assert_ne!(g1_nets[0], g1_nets[1]);
    assert_ne!(g2_nets[0], g2_nets[1]);

    let electrical = project.electrical_connectivity();
    let dest_g1_net = electrical.net_index_for(dest_g1_pin).unwrap();
    // Global G0 joins across copies; unanchored local G1 and G2 stay isolated across copies and
    // separate from the pre-existing `${PROJECTNAME}` (`G1`) net on the destination root sheet.
    assert_eq!(electrical.net_index_for(g0_pins[0]).unwrap(), electrical.net_index_for(g0_pins[1]).unwrap());
    assert_ne!(electrical.net_index_for(g1_pins[0]).unwrap(), electrical.net_index_for(g1_pins[1]).unwrap());
    assert_ne!(electrical.net_index_for(g1_pins[0]).unwrap(), dest_g1_net);
    assert_ne!(electrical.net_index_for(g1_pins[1]).unwrap(), dest_g1_net);
    assert_ne!(electrical.net_index_for(g2_pins[0]).unwrap(), electrical.net_index_for(g2_pins[1]).unwrap());

    // A fully anchored flat bus (every member is a real global/power anchor) remains flat.
    let mut full_source = Session::default();
    full_source.apply("project.new", &json!({"name":"Fully anchored bus"})).unwrap();
    let full_root = full_source.project().unwrap().sheet_target();
    apply(&mut full_source, crate::PLACE_SYMBOL, json!({"sheet":full_root.id(),"definition":"resistor","x_nm":0,"y_nm":0}));
    apply(&mut full_source, net_labels::ADD, json!({"sheet":full_root.id(),"name":"H[0..1]","style":"bus","x_nm":0,"y_nm":-12*GRID_NM}));
    apply(&mut full_source, net_labels::ADD, json!({"sheet":full_root.id(),"name":"H0","style":"global","x_nm":-10*GRID_NM,"y_nm":-6*GRID_NM}));
    apply(&mut full_source, net_labels::ADD, json!({"sheet":full_root.id(),"name":"H1","style":"global","x_nm":10*GRID_NM,"y_nm":-6*GRID_NM}));
    let full_view = full_source.project().unwrap().for_sheet(full_root).unwrap();
    let full_pins = full_view.symbols()[0].terminals();
    let full_id = |name: &str| full_view.net_labels().iter().find(|l| l.name == name).unwrap().id;
    connect(&mut full_source, full_root, WireEndpoint::Terminal(full_pins[0]), WireEndpoint::NetLabel(full_id("H0")));
    connect(&mut full_source, full_root, WireEndpoint::Terminal(full_pins[1]), WireEndpoint::NetLabel(full_id("H1")));
    let full_view = full_source.project().unwrap().for_sheet(full_root).unwrap();
    let full_items = json!({
        "symbols": full_view.symbols().iter().map(|s| s.id()).collect::<Vec<_>>(),
        "wires": full_view.wires().iter().map(|w| w.id()).collect::<Vec<_>>(),
        "net_labels": full_view.net_labels().iter().map(|l| l.object_id()).collect::<Vec<_>>(),
    });
    let full_block = full_source
        .execute(CAPTURE, &json!({"name":"Full global bus","sheet":full_root.id(),"items":full_items,"expected_revision":full_source.revision()}))
        .unwrap()["block"]
        .as_str()
        .unwrap()
        .to_owned();
    let sheets_before = target.project().unwrap().sheets().count();
    apply(&mut target, INSERT, json!({"sheet":dest_root.id(),"text":full_block,"x_nm":120*GRID_NM,"y_nm":0}));
    apply(&mut target, INSERT, json!({"sheet":dest_root.id(),"text":full_block,"x_nm":160*GRID_NM,"y_nm":0}));
    let project = target.snapshot().unwrap();
    assert_eq!(project.sheets().count(), sheets_before);
    let root_view = project.for_sheet(dest_root).unwrap();
    let root_symbols: Vec<_> = root_view.symbols().iter().map(|s| s.terminals()).collect();
    let electrical = project.electrical_connectivity();
    assert_eq!(electrical.net_index_for(root_symbols[1][0]).unwrap(), electrical.net_index_for(root_symbols[2][0]).unwrap());
    assert_eq!(electrical.net_index_for(root_symbols[1][1]).unwrap(), electrical.net_index_for(root_symbols[2][1]).unwrap());
}

/// Build the same flat source and destination name context. The page case needs no
/// parameters; the other cases exercise a sheet rename and a nested title reference.
fn bus_context(local: &str) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let sheet = session.project().unwrap().sheet_target().id();
    if local == "${SHEETNAME}" || local == "${TITLE}" {
        apply(&mut session, crate::sheets::RENAME_SHEET, json!({"sheet":sheet,"name":"G1"}));
    }
    if local == "${TITLE}" {
        apply(&mut session, crate::parameters::SET, json!({"scope":"sheet","sheet":sheet,"name":"Title","value":"${SHEETNAME}"}));
    }
    session
}

/// Three distinct wires: only name resolution joins the first two pins to G1.
fn wired_mixed_bus(global: &str, local: &str) -> String {
    let mut source = bus_context(local);
    let root = source.project().unwrap().sheet_target();
    apply(&mut source, net_labels::ADD, json!({"name":"G[1..2]","style":"bus","x_nm":0,"y_nm":-16*GRID_NM}));
    for (index, (name, style)) in [(global, "global"), (local, "local"), ("G2", "local")].into_iter().enumerate() {
        let x = index as i64 * 24 * GRID_NM;
        apply(&mut source, crate::PLACE_SYMBOL, json!({"definition":"resistor","x_nm":x,"y_nm":0}));
        apply(&mut source, net_labels::ADD, json!({"name":name,"style":style,"x_nm":x,"y_nm":-8*GRID_NM}));
        let view = source.snapshot().unwrap();
        connect(
            &mut source,
            root,
            WireEndpoint::Terminal(view.symbols()[index].terminals()[1]),
            WireEndpoint::NetLabel(view.net_labels()[index + 1].id),
        );
    }
    let view = source.snapshot().unwrap();
    let graph = view.electrical_connectivity();
    let net = |i: usize| graph.net_index_for(view.symbols()[i].terminals()[1]).unwrap();
    assert_eq!(net(0), net(1));
    assert_ne!(net(0), net(2));
    let items = json!({
        "symbols":view.symbols().iter().map(|symbol| symbol.id()).collect::<Vec<_>>(),
        "net_labels":view.net_labels().iter().map(|label| label.object_id()).collect::<Vec<_>>(),
        "wires":view.wires().iter().map(|wire| wire.id()).collect::<Vec<_>>()
    });
    let capture = json!({"name":"Wired bus","items":items,"expected_revision":source.revision()});
    source.execute(CAPTURE, &capture).unwrap()["block"].as_str().unwrap().to_owned()
}

/// Check both real terminal groups and bus inspection, including cross-copy isolation.
fn check_wired_copies(session: &mut Session) {
    let project = session.snapshot().unwrap();
    let graph = project.electrical_connectivity();
    let mut groups = Vec::new();
    for child in project.sheets().skip(1) {
        let view = project.for_sheet(child.target).unwrap();
        let net = |i: usize| graph.net_index_for(view.symbols()[i].terminals()[1]).unwrap();
        assert_eq!(net(0), net(1));
        assert_ne!(net(0), net(2));
        groups.push((net(0), net(2)));
        let inspect = json!({"sheet":child.target.id(),"id":view.net_labels()[0].object_id()});
        let bus = session.execute(net_labels::bus::INSPECT, &inspect).unwrap();
        assert_eq!(bus["members"][0]["name"], "G1");
        assert_eq!(bus["members"][1]["name"], "G2");
        assert_eq!(bus["members"][0]["net"], graph.net_name(net(0)));
        assert_eq!(bus["members"][1]["net"], graph.net_name(net(2)));
    }
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].0, groups[1].0);
    assert_ne!(groups[0].1, groups[1].1);
}

/// Binding an implicitly moved local preserves A=B≠C on pages two and three, in
/// the preview, in the committed project and after a native save and reopen.
#[test]
fn mixed_bus_wrap_preserves_copied_electrical_groups() {
    for local in ["G${#}", "${SHEETNAME}", "${TITLE}"] {
        let text = wired_mixed_bus("G1", local);
        let mut target = bus_context(local);
        let root = target.project().unwrap().sheet_target();
        let insert = |target: &mut Session, x: i64| {
            let before = target.snapshot().unwrap();
            let mut params = json!({"sheet":root.id(),"text":text,"x_nm":x,"y_nm":0,"expected_revision":target.revision(),"dry_run":true});
            let preview = target.execute(INSERT, &params).unwrap();
            assert!(Arc::ptr_eq(&before, &target.snapshot().unwrap()));
            assert_eq!(preview["block_preview"]["labels"][2]["name"], "G1");
            params["dry_run"] = json!(false);
            target.execute(INSERT, &params).unwrap();
            let after = target.snapshot().unwrap();
            let child = after.sheets.last().unwrap();
            let labels: Vec<_> =
                child.net_labels.iter().map(|label| json!({"sheet":child.sheet_name,"name":label.name,"style":label.style})).collect();
            assert_eq!(preview["block_preview"]["labels"], json!(labels));
        };
        insert(&mut target, 0);
        let before = target.snapshot().unwrap();
        insert(&mut target, 80 * GRID_NM);
        check_wired_copies(&mut target);
        let docs = crate::persistence::encode_documents(target.snapshot().unwrap()).unwrap();
        let mut reopened = Session::default();
        reopened.open_snapshot(crate::persistence::decode_documents(&docs).unwrap());
        check_wired_copies(&mut reopened);
        target.apply("edit.undo", &Value::Null).unwrap();
        crate::assert_same_content(&before, &target.snapshot().unwrap());
    }
}

/// Wire each marker to its own resistor so only named connections join the terminals.
fn wired_marker(source: &mut Session, sheet: SheetTarget, x: i64, name: &str, style: &str) {
    apply(source, crate::PLACE_SYMBOL, json!({"sheet":sheet.id(),"definition":"resistor","x_nm":x,"y_nm":0}));
    apply(source, net_labels::ADD, json!({"sheet":sheet.id(),"name":name,"style":style,"x_nm":x,"y_nm":-8*GRID_NM}));
    let view = source.project().unwrap().for_sheet(sheet).unwrap();
    let pin = view.symbols().last().unwrap().terminals()[1];
    connect(source, sheet, WireEndpoint::Terminal(pin), WireEndpoint::NetLabel(view.net_labels().last().unwrap().id));
}

/// Separate wires so only name equality can connect the first two terminals.
fn wired_markers(source: &mut Session, sheet: SheetTarget, names: [&str; 3]) {
    for (i, name) in names.into_iter().enumerate() {
        wired_marker(source, sheet, i as i64 * 24 * GRID_NM, name, if i == 1 { "global" } else { "local" });
    }
}

fn check_marker_group(project: &Project, sheet: SheetTarget) {
    let view = project.for_sheet(sheet).unwrap();
    assert_eq!(view.wires().len(), 3);
    let graph = project.electrical_connectivity();
    let net = |i: usize| graph.net_index_for(view.symbols()[i].terminals()[1]).unwrap();
    assert_eq!(net(0), net(1));
    assert_ne!(net(1), net(2));
}

/// Select the wired root and any child symbols without adding a container.
fn capture_wired_selection(source: &mut Session, sheet: SheetTarget) -> String {
    let view = source.project().unwrap().for_sheet(sheet).unwrap();
    let capture = json!({
        "name":"Page binding","sheet":sheet.id(),"expected_revision":source.revision(),
        "objects":view.sheet_symbols().iter().map(|s| format!("sheet-symbol-{}", s.id)).collect::<Vec<_>>(),
        "items":{"symbols":view.symbols().iter().map(|s| s.id()).collect::<Vec<_>>(),
                 "wires":view.wires().iter().map(|w| w.id()).collect::<Vec<_>>(),
                 "net_labels":view.net_labels().iter().map(|l| l.object_id()).collect::<Vec<_>>()}
    });
    source.execute(CAPTURE, &capture).unwrap()["block"].as_str().unwrap().to_owned()
}

/// Distinct names do not prevent a host wire from shorting two remapped terminals.
#[test]
fn flat_block_refuses_a_host_wire_bridge_but_inserts_clear_of_it() {
    let mut source = bus_context("");
    let sheet = source.project().unwrap().sheet_target();
    wired_marker(&mut source, sheet, 0, "A", "local");
    wired_marker(&mut source, sheet, 24 * GRID_NM, "B", "local");
    let text = capture_wired_selection(&mut source, sheet);
    let mut target = bus_context("");
    for x in [-12, 36] {
        apply(&mut target, net_labels::ADD, json!({"name":"HOST","style":"local","x_nm":x*GRID_NM,"y_nm":-8*GRID_NM}));
    }
    let host = target.snapshot().unwrap();
    let end = |i: usize| WireEndpoint::NetLabel(host.net_labels()[i].id);
    connect(&mut target, host.sheet_target(), end(0), end(1));
    let before = target.snapshot().unwrap();
    let revision = target.revision();
    for dry_run in [true, false] {
        let params = json!({"text":text,"x_nm":0,"y_nm":0,"expected_revision":revision,"dry_run":dry_run});
        let err = target.execute(INSERT, &params).unwrap_err();
        assert!(matches!(&err, CommandError::InvalidParams(reason) if reason.contains("merge copied electrical groups")), "{err:?}");
        assert!(Arc::ptr_eq(&before, &target.snapshot().unwrap()));
        assert_eq!(target.revision(), revision);
    }
    for dry_run in [true, false] {
        let params = json!({"text":text,"x_nm":0,"y_nm":40*GRID_NM,"expected_revision":revision,"dry_run":dry_run});
        target.execute(INSERT, &params).unwrap();
    }
    let docs = crate::persistence::encode_documents(target.snapshot().unwrap()).unwrap();
    let reopened = crate::persistence::decode_documents(&docs).unwrap();
    let graph = reopened.electrical_connectivity();
    let net = |i: usize| graph.net_index_for(reopened.symbols()[i].terminals()[1]).unwrap();
    assert_ne!(net(0), net(1));
    target.apply("edit.undo", &Value::Null).unwrap();
    assert!(target.project().unwrap().symbols().is_empty());
    assert_eq!(target.project().unwrap().wires().len(), 1);
}

/// On page two, a root local must not switch between its two global anchors.
/// Two locals moving together from page 1 of 1 to page 2 of 2 are safe.
#[test]
fn addressed_root_keeps_real_page_pairs() {
    let mut target = bus_context("");
    let parent = target.project().unwrap().sheet_target();
    apply(&mut target, hierarchy::CREATE_CHILD, json!({"sheet":parent.id(),"name":"Panel","x_nm":0,"y_nm":0}));
    let panel = target.project().unwrap().sheets().find(|s| s.name == "Panel").unwrap().target;
    apply(&mut target, crate::parameters::SET, json!({"scope":"sheet","sheet":panel.id(),"name":"Title","value":"P${#}"}));
    for alias in ["P${#}", "${TITLE}"] {
        let mut source = bus_context("");
        let root = source.project().unwrap().sheet_target();
        apply(&mut source, crate::sheets::RENAME_SHEET, json!({"sheet":root.id(),"name":"Panel"}));
        apply(&mut source, crate::parameters::SET, json!({"scope":"sheet","sheet":root.id(),"name":"Title","value":"P${#}"}));
        wired_marker(&mut source, root, 0, "P1", "global");
        wired_marker(&mut source, root, 24 * GRID_NM, alias, "local");
        wired_marker(&mut source, root, 48 * GRID_NM, "P2", "global");
        apply(&mut source, hierarchy::CREATE_CHILD, json!({"sheet":root.id(),"name":"Filter","x_nm":72*GRID_NM,"y_nm":0}));
        let child = source.project().unwrap().sheets().find(|s| s.name == "Filter").unwrap().target;
        wired_marker(&mut source, child, 0, "P1", "global");
        wired_marker(&mut source, child, 24 * GRID_NM, "P2", "global");
        check_marker_group(source.project().unwrap(), root);
        let text = capture_wired_selection(&mut source, root);
        assert_name_refusal_on(&mut target, panel, &text, 0, "copied electrical group");
    }
    let mut source = bus_context("");
    let root = source.project().unwrap().sheet_target();
    wired_marker(&mut source, root, 0, "P${#}", "local");
    wired_marker(&mut source, root, 24 * GRID_NM, "P${##}", "local");
    let text = capture_wired_selection(&mut source, root);
    let before = target.snapshot().unwrap();
    let mut params = json!({"sheet":panel.id(),"text":text,"x_nm":0,"y_nm":40*GRID_NM,"expected_revision":target.revision(),"dry_run":true});
    let preview = target.execute(INSERT, &params).unwrap();
    assert!(Arc::ptr_eq(&before, &target.snapshot().unwrap()));
    params["dry_run"] = json!(false);
    target.execute(INSERT, &params).unwrap();
    let view = target.project().unwrap().for_sheet(panel).unwrap();
    let graph = view.electrical_connectivity();
    let net = |i: usize| graph.net_index_for(view.symbols()[i].terminals()[1]).unwrap();
    assert_eq!(net(0), net(1));
    for (i, label) in view.net_labels().iter().enumerate() {
        assert_eq!(label.name, "P2~1");
        assert_eq!(preview["block_preview"]["labels"][i]["name"], label.name);
    }
    target.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&before, &target.snapshot().unwrap());
}

/// Select only the first marker and its terminal. The unrelated IO port
/// optionally forces a container without changing the source net.
fn capture_one_marker(source: &mut Session, sheet: SheetTarget, exposed: bool) -> String {
    let view = source.project().unwrap().for_sheet(sheet).unwrap();
    let mut args = json!({
        "name":"One marker", "sheet":sheet.id(), "expected_revision":source.revision(),
        "items":{"symbols":[view.symbols()[0].id()],"wires":[view.wires()[0].id()],"net_labels":[view.net_labels()[0].object_id()]}
    });
    if exposed {
        args["objects"] = json!([format!("label-{}", view.labels[0].id)]);
    }
    source.execute(CAPTURE, &args).unwrap()["block"].as_str().unwrap().to_owned()
}

/// An intended direct join must survive preview and commit even when the
/// portable selection itself has a different page number or count.
fn check_direct_join(target: &mut Session, sheet: SheetTarget, text: &str, alias: &str) {
    let before = target.snapshot().unwrap();
    let revision = target.revision();
    let history = (target.undo.len(), target.redo.len());
    let mut params = json!({"sheet":sheet.id(),"text":text,"x_nm":0,"y_nm":40*GRID_NM,"expected_revision":revision,"dry_run":true});
    let preview = target.execute(INSERT, &params).unwrap();
    assert_eq!(preview["block_preview"]["counts"]["sheets"], 0);
    assert_eq!(preview["block_preview"]["labels"][0]["name"], alias);
    assert!(Arc::ptr_eq(&before, &target.snapshot().unwrap()));
    assert_eq!(target.revision(), revision);
    assert_eq!((target.undo.len(), target.redo.len()), history);
    params["dry_run"] = json!(false);
    target.execute(INSERT, &params).unwrap();
    let view = target.project().unwrap().for_sheet(sheet).unwrap();
    assert_eq!(view.net_labels().last().unwrap().name, alias);
    let graph = view.electrical_connectivity();
    let net = |i: usize| graph.net_index_for(view.symbols()[i].terminals()[1]).unwrap();
    assert_eq!(net(0), net(view.symbols().len() - 1));
    target.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&before, &target.snapshot().unwrap());
}

/// Same project, same insertion sheet. Adding a wrapper must not redirect
/// the copied P1 pin to an unrelated host P2 pin, even on another root.
#[test]
fn host_binding_precedes_whole_sheet_and_exposed_capture() {
    for exposed in [false, true] {
        for alias in ["P${#}", "${TITLE}"] {
            let mut session = bus_context("");
            let sheet = session.project().unwrap().sheet_target();
            apply(&mut session, crate::parameters::SET, json!({"scope":"sheet","sheet":sheet.id(),"name":"Title","value":"P${#}"}));
            wired_marker(&mut session, sheet, 0, alias, "global");
            let host = if exposed {
                apply(&mut session, hierarchy::ADD_LABEL, json!({"sheet":sheet.id(),"name":"IO","direction":"input","x_nm":0,"y_nm":16*GRID_NM}));
                sheet
            } else {
                apply(&mut session, crate::sheets::CREATE_SHEET, json!({"name":"Other"}));
                session.project().unwrap().sheets().find(|s| s.name == "Other").unwrap().target
            };
            wired_marker(&mut session, host, 24 * GRID_NM, "P1", "global");
            wired_marker(&mut session, host, 48 * GRID_NM, "P2", "global");
            let before = session.snapshot().unwrap();
            let graph = before.electrical_connectivity();
            let net = |s, i: usize| graph.net_index_for(before.for_sheet(s).unwrap().symbols()[i].terminals()[1]).unwrap();
            assert_eq!(net(sheet, 0), net(host, usize::from(exposed)));
            assert_ne!(net(sheet, 0), net(host, usize::from(exposed) + 1));
            let text = if exposed { capture_one_marker(&mut session, sheet, true) } else { saved_block(&mut session, sheet) };
            let envelope: Value = serde_json::from_str(&text).unwrap();
            let groups = if exposed { vec![1, 1, 2] } else { vec![1, 1] };
            assert_eq!(envelope["source_pages"], json!({"total":before.sheets.len(),"numbers":[0,1],"groups":groups}));
            assert_name_refusal_on(&mut session, sheet, &text, 0, "would join an existing net");
            let flat = capture_one_marker(&mut session, sheet, false);
            check_direct_join(&mut session, sheet, &flat, alias);
        }
    }
}

/// A page-two selection has only one page in the file but its original
/// electrical name is P2. Repeating the flat copy is an intended join.
#[test]
fn direct_reinsertion_matches_the_actual_source_page_and_total() {
    for alias in ["P${#}", "P${##}", "${TITLE}"] {
        let mut session = bus_context("");
        let root = session.project().unwrap().sheet_target();
        apply(&mut session, hierarchy::CREATE_CHILD, json!({"sheet":root.id(),"name":"Panel","x_nm":0,"y_nm":0}));
        let panel = session.project().unwrap().sheets().find(|s| s.name == "Panel").unwrap().target;
        apply(&mut session, crate::parameters::SET, json!({"scope":"sheet","sheet":panel.id(),"name":"Title","value":"P${#}"}));
        wired_marker(&mut session, panel, 0, alias, "global");
        let text = capture_one_marker(&mut session, panel, false);
        let envelope: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(envelope["source_pages"], json!({"total":2,"numbers":[2],"groups":[1,1]}));
        check_direct_join(&mut session, panel, &text, alias);
    }
}

/// The source title is P1, as is the destination title on page two. Evaluating
/// the source title on page two instead would invent a P2 join or split.
#[test]
fn flat_title_uses_real_bindings_for_singletons_and_pairs() {
    for second in [None, Some("P1"), Some("P2")] {
        let mut source = bus_context("");
        let root = source.project().unwrap().sheet_target();
        apply(&mut source, crate::parameters::SET, json!({"scope":"sheet","sheet":root.id(),"name":"Title","value":"P${#}"}));
        wired_marker(&mut source, root, 0, "${TITLE}", "global");
        if let Some(name) = second {
            wired_marker(&mut source, root, 24 * GRID_NM, name, "local");
        }
        let text = capture_wired_selection(&mut source, root);
        let mut target = bus_context("");
        let parent = target.project().unwrap().sheet_target();
        apply(&mut target, hierarchy::CREATE_CHILD, json!({"sheet":parent.id(),"name":"Panel","x_nm":0,"y_nm":0}));
        let panel = target.project().unwrap().sheets().find(|s| s.name == "Panel").unwrap().target;
        for (i, name) in ["P1", "P2"].into_iter().enumerate() {
            wired_marker(&mut target, panel, i as i64 * 24 * GRID_NM, name, "global");
        }
        apply(&mut target, crate::parameters::SET, json!({"scope":"sheet","sheet":panel.id(),"name":"Title","value":"P1"}));
        let before = target.snapshot().unwrap();
        let mut args = json!({"sheet":panel.id(),"text":text,"x_nm":0,"y_nm":40*GRID_NM,"expected_revision":target.revision(),"dry_run":true});
        let preview = target.execute(INSERT, &args).unwrap();
        assert_eq!(preview["block_preview"]["labels"][0]["name"], "${TITLE}");
        assert!(Arc::ptr_eq(&before, &target.snapshot().unwrap()));
        args["dry_run"] = json!(false);
        target.execute(INSERT, &args).unwrap();
        let after = target.snapshot().unwrap();
        let docs = crate::persistence::encode_documents(after.clone()).unwrap();
        let reopened = crate::persistence::decode_documents(&docs).unwrap();
        for project in [after.as_ref(), &reopened] {
            let view = project.for_sheet(panel).unwrap();
            let graph = project.electrical_connectivity();
            let net = |i: usize| graph.net_index_for(view.symbols()[i].terminals()[1]).unwrap();
            assert_eq!(net(0), net(2));
            assert_ne!(net(1), net(2));
            if let Some(name) = second {
                assert_eq!(net(2) == net(3), name == "P1");
                assert_ne!(net(1), net(3));
            }
        }
        target.apply("edit.undo", &Value::Null).unwrap();
        crate::assert_same_content(&before, &target.snapshot().unwrap());
        apply(&mut target, crate::parameters::SET, json!({"scope":"sheet","sheet":panel.id(),"name":"Title","value":"P2"}));
        assert_name_refusal_on(&mut target, panel, &text, 0, "copied electrical group");
    }
}

/// The automatic child changes the count from one to two. A host global
/// contacts the power terminal across sheets, but a host local alone cannot.
#[test]
fn power_alias_uses_the_original_count_and_actual_contact_scope() {
    let mut source = bus_context("");
    let root = source.project().unwrap().sheet_target();
    let gnd = source.libraries.latest_symbol("power", "gnd").unwrap();
    apply(
        &mut source,
        crate::PLACE_SYMBOL,
        json!({
            "sheet":root.id(),"library":"power","definition":"gnd","definition_revision":gnd.revision(),
            "definition_digest":crate::library::sources::symbol_digest(&gnd).unwrap(),"value":"P${##}","x_nm":0,"y_nm":0
        }),
    );
    let text = saved_block(&mut source, root);
    for style in ["global", "local"] {
        let mut target = bus_context("");
        let sheet = target.project().unwrap().sheet_target();
        wired_marker(&mut target, sheet, 0, "P2", style);
        if style == "global" {
            assert_name_refusal_on(&mut target, sheet, &text, 0, "would join an existing net");
        } else {
            let before = target.snapshot().unwrap();
            let mut args = json!({"sheet":sheet.id(),"text":text,"x_nm":0,"y_nm":40*GRID_NM,"expected_revision":target.revision(),"dry_run":true});
            assert_eq!(target.execute(INSERT, &args).unwrap()["block_preview"]["counts"]["sheets"], 1);
            assert!(Arc::ptr_eq(&before, &target.snapshot().unwrap()));
            args["dry_run"] = json!(false);
            target.execute(INSERT, &args).unwrap();
            let after = target.snapshot().unwrap();
            let graph = after.electrical_connectivity();
            assert_ne!(
                graph.net_index_for(after.symbols()[0].terminals()[1]).unwrap(),
                graph.net_index_for(after.sheets[1].symbols[0].terminals()[0]).unwrap()
            );
            target.apply("edit.undo", &Value::Null).unwrap();
            crate::assert_same_content(&before, &target.snapshot().unwrap());
        }
    }
}

/// An omitted reference cannot be recovered from the portable documents.
#[test]
fn capture_refuses_electrical_references_to_omitted_parts() {
    let mut source = bus_context("");
    let sheet = source.project().unwrap().sheet_target();
    wired_marker(&mut source, sheet, 0, "${R1:REFERENCE}", "global");
    let label = source.project().unwrap().net_labels()[0].object_id();
    assert_capture_group_refusal(
        &mut source,
        json!({"name":"Missing part","sheet":sheet.id(),"items":{"symbols":[],"wires":[],"net_labels":[label]}}),
    );
    capture_one_marker(&mut source, sheet, false);
}

/// The first child may join Filter. A second child must not attach to an
/// unrelated host net just because its generated name is Filter copy 1.
#[test]
fn renamed_child_cannot_pick_up_an_existing_host_net() {
    let mut source = bus_context("");
    let root = source.project().unwrap().sheet_target();
    apply(&mut source, hierarchy::CREATE_CHILD, json!({"sheet":root.id(),"name":"Filter","x_nm":0,"y_nm":0}));
    let child = source.project().unwrap().sheets().find(|s| s.name == "Filter").unwrap().target;
    wired_marker(&mut source, child, 0, "${TITLE}", "global");
    let text = capture_wired_selection(&mut source, root);
    let mut target = bus_context("");
    let parent = target.project().unwrap().sheet_target();
    wired_marker(&mut target, parent, 0, "Filter", "global");
    wired_marker(&mut target, parent, 24 * GRID_NM, "Filter copy 1", "global");
    apply(&mut target, INSERT, json!({"sheet":parent.id(),"text":text,"x_nm":0,"y_nm":40*GRID_NM}));
    let first = target.snapshot().unwrap();
    let copied = first.for_sheet(SheetTarget { project: first.id(), sheet: first.sheet_symbols()[0].child }).unwrap();
    let graph = first.electrical_connectivity();
    let net = |sheet: &Project, i: usize| graph.net_index_for(sheet.symbols()[i].terminals()[1]).unwrap();
    assert_eq!(net(&first, 0), net(&copied, 0));
    assert_ne!(net(&first, 1), net(&copied, 0));
    assert_name_refusal_on(&mut target, parent, &text, 80 * GRID_NM, "copied electrical group");
}

/// A failed capture must not publish a block or change the source session.
fn assert_capture_group_refusal(source: &mut Session, mut params: Value) {
    let before = source.snapshot().unwrap();
    let revision = source.revision();
    let history = (source.undo.len(), source.redo.len());
    params["expected_revision"] = json!(revision);
    assert!(matches!(source.execute(CAPTURE, &params), Err(CommandError::InvalidParams(reason)) if reason.contains("copied electrical group")));
    assert!(Arc::ptr_eq(&before, &source.snapshot().unwrap()));
    assert_eq!(source.revision(), revision);
    assert_eq!((source.undo.len(), source.redo.len()), history);
}

/// A container would turn page one into page two and retarget the middle wire.
#[test]
fn whole_sheet_capture_checks_the_unwrapped_source() {
    for alias in ["P${#}", "P${##}"] {
        let mut source = bus_context("");
        let sheet = source.project().unwrap().sheet_target();
        for (i, name) in ["P1", alias, "P2"].into_iter().enumerate() {
            wired_marker(&mut source, sheet, i as i64 * 24 * GRID_NM, name, "global");
        }
        check_marker_group(source.project().unwrap(), sheet);
        assert_capture_group_refusal(&mut source, json!({"name":"Whole","sheet":sheet.id()}));
        check_marker_group(source.project().unwrap(), sheet);
    }
}

/// Excluding an earlier sibling renumbers the selected child from three to two,
/// whether captured through its parent, as a whole sheet, or with an exposed port.
#[test]
fn capture_checks_omitted_siblings_and_exposed_selections() {
    let mut source = bus_context("");
    let root = source.project().unwrap().sheet_target();
    for (x, name) in [(0, "Omitted"), (48, "Kept")] {
        apply(&mut source, hierarchy::CREATE_CHILD, json!({"sheet":root.id(),"name":name,"x_nm":x*GRID_NM,"y_nm":0}));
    }
    let child = source.project().unwrap().sheets().find(|s| s.name == "Kept").unwrap().target;
    wired_markers(&mut source, child, ["P3", "P${#}", "P2"]);
    apply(&mut source, hierarchy::ADD_LABEL, json!({"sheet":child.id(),"name":"Port","direction":"input","x_nm":0,"y_nm":16*GRID_NM}));
    let before = source.snapshot().unwrap();
    check_marker_group(&before, child);
    assert_capture_group_refusal(&mut source, json!({"name":"Whole child","sheet":child.id()}));
    let symbol = before.sheet_symbols().iter().find(|s| s.child == child.id()).unwrap();
    let selected = json!({
        "name":"Subtree","sheet":root.id(),"objects":[format!("sheet-symbol-{}",symbol.id)],
        "items":{"symbols":[],"wires":[],"net_labels":[]}
    });
    assert_capture_group_refusal(&mut source, selected);
    let view = before.for_sheet(child).unwrap();
    let exposed = json!({
        "name":"Exposed","sheet":child.id(),"objects":[format!("label-{}",view.labels[0].id)],
        "items":{"symbols":view.symbols().iter().map(|s| s.id()).collect::<Vec<_>>(),
                 "wires":view.wires().iter().map(|w| w.id()).collect::<Vec<_>>(),
                 "net_labels":view.net_labels().iter().map(|l| l.object_id()).collect::<Vec<_>>()}
    });
    assert_capture_group_refusal(&mut source, exposed);
}

/// A second selected descendant must not acquire a global (including a link to
/// the first copy) just because its page number now matches a literal anchor.
#[test]
fn repeat_descendant_cannot_join_local_to_global() {
    for (wrapped, load) in [(false, 0), (true, 0), (true, net_labels::MAX_LABELS)] {
        let mut source = bus_context("");
        let root = source.project().unwrap().sheet_target();
        if wrapped {
            for (i, (name, style)) in [("G[0..1]", "bus"), ("G0", "global"), ("G1", "local")].into_iter().enumerate() {
                apply(&mut source, net_labels::ADD, json!({"name":name,"style":style,"x_nm":i as i64*24*GRID_NM,"y_nm":-16*GRID_NM}));
            }
        }
        apply(&mut source, hierarchy::CREATE_CHILD, json!({"sheet":root.id(),"name":"Filter","x_nm":0,"y_nm":0}));
        let child = source.project().unwrap().sheets().find(|s| s.name == "Filter").unwrap().target;
        wired_marker(&mut source, child, 0, "P${#}", "local");
        wired_marker(&mut source, child, 24 * GRID_NM, if wrapped { "P4" } else { "P3" }, "global");
        let view = source.project().unwrap().for_sheet(root).unwrap();
        let capture = json!({
            "name":"Page alias","sheet":root.id(),"expected_revision":source.revision(),
            "objects":[format!("sheet-symbol-{}",view.sheet_symbols()[0].id)],
            "items":{"symbols":[],"wires":[],"net_labels":view.net_labels().iter().map(|l| l.object_id()).collect::<Vec<_>>()}
        });
        let block = source.execute(CAPTURE, &capture).unwrap();
        let mut target = bus_context("");
        for i in 0..load {
            apply(&mut target, net_labels::ADD, json!({"name":format!("NET{i}"),"style":"local","x_nm":i as i64*GRID_NM,"y_nm":0}));
        }
        let parent = target.project().unwrap().sheet_target();
        apply(&mut target, INSERT, json!({"sheet":parent.id(),"text":block["block"],"x_nm":0,"y_nm":40*GRID_NM}));
        let first = target.snapshot().unwrap();
        let filter = first.sheets().find(|s| s.name == "Filter").unwrap();
        let view = first.for_sheet(filter.target).unwrap();
        let graph = first.electrical_connectivity();
        let net = |i: usize| graph.net_index_for(view.symbols()[i].terminals()[1]).unwrap();
        assert_ne!(net(0), net(1));
        assert_name_refusal(&mut target, block["block"].as_str().unwrap(), 80 * GRID_NM, "copied electrical group");
    }
}

/// A collision with either the first copy or the host must not retarget B to C.
/// A safe rename that moves A and B together must still work, including the
/// implicit Title default, which resolves through the sheet name.
#[test]
fn whole_sheet_rename_checks_original_wired_groups() {
    for anchor in ["${SHEETNAME}", "${TITLE}"] {
        for safe in [false, true] {
            let mut source = bus_context("");
            let sheet = source.project().unwrap().sheet_target();
            apply(&mut source, crate::sheets::RENAME_SHEET, json!({"sheet":sheet.id(),"name":"Filter"}));
            let names = if safe { ["${TITLE}", anchor, "Other"] } else { ["Filter", anchor, "Filter copy 1"] };
            wired_markers(&mut source, sheet, names);
            check_marker_group(source.project().unwrap(), sheet);
            let text = saved_block(&mut source, sheet);
            let mut target = bus_context("");
            for x in [0, 80 * GRID_NM] {
                if x != 0 && !safe {
                    assert_name_refusal(&mut target, &text, x, "copied electrical group");
                    break;
                }
                let before = target.snapshot().unwrap();
                let mut params = json!({
                    "sheet":before.sheet_target().id(),"text":text,"x_nm":x,"y_nm":40*GRID_NM,"expected_revision":target.revision(),"dry_run":true
                });
                let preview = target.execute(INSERT, &params).unwrap();
                assert!(Arc::ptr_eq(&before, &target.snapshot().unwrap()));
                params["dry_run"] = json!(false);
                target.execute(INSERT, &params).unwrap();
                let after = target.snapshot().unwrap();
                let child = after.sheets().find(|s| before.for_sheet(s.target).is_none()).unwrap();
                assert_eq!(preview["block_preview"]["sheets"], json!([child.name]));
                assert_eq!(child.name, if x == 0 { "Filter" } else { "Filter copy 1" });
                check_marker_group(&after, child.target);
            }
            if !safe {
                let mut occupied = bus_context("");
                let root = occupied.project().unwrap().sheet_target();
                apply(&mut occupied, crate::sheets::RENAME_SHEET, json!({"sheet":root.id(),"name":"Filter"}));
                assert_name_refusal(&mut occupied, &text, 0, "copied electrical group");
            }
        }
    }
}

/// Select both root globals and the child symbol. The optional mixed bus forces
/// the root onto a wrapper, including when a flat trial exceeds the label cap.
fn root_global_block(wrapped: bool, child_name: &str) -> String {
    let mut source = bus_context("");
    let root = source.project().unwrap().sheet_target();
    wired_marker(&mut source, root, 0, "Filter", "global");
    wired_marker(&mut source, root, 24 * GRID_NM, "Filter copy 1", "global");
    if wrapped {
        for (i, (name, style)) in [("G[0..1]", "bus"), ("G0", "global"), ("G1", "local")].into_iter().enumerate() {
            apply(&mut source, net_labels::ADD, json!({"name":name,"style":style,"x_nm":i as i64*24*GRID_NM,"y_nm":-16*GRID_NM}));
        }
    }
    apply(&mut source, hierarchy::CREATE_CHILD, json!({"sheet":root.id(),"name":"Filter","x_nm":48*GRID_NM,"y_nm":0}));
    let child = source.project().unwrap().sheets().find(|s| s.name == "Filter").unwrap().target;
    wired_marker(&mut source, child, 0, child_name, "global");
    let view = source.project().unwrap().for_sheet(root).unwrap();
    check_latest_root_globals(&view);
    let capture = json!({
        "name":"Global joins", "sheet":root.id(), "expected_revision":source.revision(),
        "objects":[format!("sheet-symbol-{}", view.sheet_symbols()[0].id)],
        "items":{
            "symbols":view.symbols().iter().map(|s| s.id()).collect::<Vec<_>>(),
            "wires":view.wires().iter().map(|w| w.id()).collect::<Vec<_>>(),
            "net_labels":view.net_labels().iter().map(|l| l.object_id()).collect::<Vec<_>>()
        }
    });
    source.execute(CAPTURE, &capture).unwrap()["block"].as_str().unwrap().to_owned()
}

/// Follow the newest sheet symbol, not the display name of an earlier copy.
fn check_latest_root_globals(root: &Project) {
    let child = root.for_sheet(SheetTarget { project: root.id(), sheet: root.sheet_symbols().last().unwrap().child }).unwrap();
    let graph = root.electrical_connectivity();
    let net = |view: &Project, i: usize| graph.net_index_for(view.symbols()[i].terminals()[1]).unwrap();
    let first = root.symbols().len() - 2;
    assert_eq!(net(root, first), net(&child, 0));
    assert_ne!(net(root, first + 1), net(&child, 0));
}

/// A renamed child must not switch from one copied root global to the other.
/// A literal child anchor stays on the first global even through repeated renames.
#[test]
fn selected_root_and_descendant_share_global_groups() {
    for (wrapped, load) in [(false, 0), (true, 0), (true, net_labels::MAX_LABELS - 1)] {
        let dynamic = root_global_block(wrapped, "${SHEETNAME}");
        let mut occupied = bus_context("");
        let sheet = occupied.project().unwrap().sheet_target();
        apply(&mut occupied, crate::sheets::RENAME_SHEET, json!({"sheet":sheet.id(),"name":"Filter"}));
        assert_name_refusal(&mut occupied, &dynamic, 0, "copied electrical group");
        let mut target = bus_context("");
        for i in 0..load {
            apply(&mut target, net_labels::ADD, json!({"name":format!("NET{i}"),"style":"local","x_nm":i as i64*GRID_NM,"y_nm":0}));
        }
        let literal = root_global_block(wrapped, "Filter");
        for (x, text) in [(0, &dynamic), (96 * GRID_NM, &literal)] {
            let before = target.snapshot().unwrap();
            let mut params = json!({
                "sheet":before.sheet_target().id(),"text":text,"x_nm":x,"y_nm":40*GRID_NM,"expected_revision":target.revision(),"dry_run":true
            });
            let preview = target.execute(INSERT, &params).unwrap();
            assert!(Arc::ptr_eq(&before, &target.snapshot().unwrap()));
            assert_eq!(preview["block_preview"]["counts"]["sheets"], 1 + usize::from(wrapped));
            params["dry_run"] = json!(false);
            target.execute(INSERT, &params).unwrap();
            let after = target.snapshot().unwrap();
            let root = if wrapped {
                assert_eq!(after.net_labels(), before.net_labels());
                SheetTarget { project: after.id(), sheet: after.sheet_symbols().last().unwrap().child }
            } else {
                after.sheet_target()
            };
            check_latest_root_globals(&after.for_sheet(root).unwrap());
            assert_name_refusal(&mut target, &dynamic, x + 96 * GRID_NM, "copied electrical group");
        }
    }
}

/// The implicit child must not steal the explicit child's name. Only the global
/// `${SHEETNAME}` on B joins A; renaming the child would join B to C instead.
#[test]
fn mixed_bus_wrap_preserves_descendant_sheet_name_and_wired_nets() {
    let mut source = bus_context("${SHEETNAME}");
    let root = source.project().unwrap().sheet_target();
    for (i, (name, style)) in [("G[0..1]", "bus"), ("G0", "global"), ("G1", "local")].into_iter().enumerate() {
        apply(&mut source, net_labels::ADD, json!({"name":name,"style":style,"x_nm":i as i64*24*GRID_NM,"y_nm":-16*GRID_NM}));
    }
    apply(&mut source, hierarchy::CREATE_CHILD, json!({"sheet":root.id(),"name":"G1 copy 1","x_nm":0,"y_nm":0}));
    let child = source.project().unwrap().sheets().find(|s| s.name == "G1 copy 1").unwrap().target;
    wired_markers(&mut source, child, ["G1 copy 1", "${SHEETNAME}", "G1 copy 1 copy 1"]);
    check_marker_group(source.project().unwrap(), child);
    let view = source.project().unwrap().for_sheet(root).unwrap();
    let mut capture = json!({
        "name":"Named child", "sheet":root.id(), "expected_revision":source.revision(),
        "objects":[format!("sheet-symbol-{}", view.sheet_symbols()[0].id)],
        "items":{"symbols":[],"wires":[],"net_labels":view.net_labels().iter().map(|l| l.object_id()).collect::<Vec<_>>()}
    });
    let block = source.execute(CAPTURE, &capture).unwrap();
    // A genuinely shifting descendant anchor must still refuse atomically.
    apply(&mut source, net_labels::ADD, json!({"sheet":child.id(),"name":"P${##}","style":"global","x_nm":80*GRID_NM,"y_nm":0}));
    capture["expected_revision"] = json!(source.revision());
    let shifting = source.execute(CAPTURE, &capture).unwrap();
    for count in [0, net_labels::MAX_LABELS - 1, net_labels::MAX_LABELS] {
        let mut target = bus_context("${SHEETNAME}");
        for i in 0..count {
            apply(&mut target, net_labels::ADD, json!({"name":format!("NET{i}"),"style":"local","x_nm":i as i64*GRID_NM,"y_nm":0}));
        }
        let before = target.snapshot().unwrap();
        let revision = target.revision();
        let history = (target.undo.len(), target.redo.len());
        let unchanged = |target: &Session| {
            assert!(Arc::ptr_eq(&before, &target.snapshot().unwrap()));
            assert_eq!(target.revision(), revision);
            assert_eq!((target.undo.len(), target.redo.len()), history);
        };
        let mut params = json!({"text":shifting["block"],"x_nm":0,"y_nm":40*GRID_NM,"expected_revision":revision});
        for dry_run in [true, false] {
            params["dry_run"] = json!(dry_run);
            assert!(matches!(target.execute(INSERT, &params), Err(CommandError::InvalidParams(reason)) if reason.contains("copied electrical name")));
            unchanged(&target);
        }
        params["text"] = block["block"].clone();
        params["dry_run"] = json!(true);
        let reply = target.execute(INSERT, &params).unwrap();
        unchanged(&target);
        let preview = &reply["block_preview"];
        assert_eq!(preview["sheets"], json!(["G1 copy 2", "G1 copy 1"]));
        params["dry_run"] = json!(false);
        target.execute(INSERT, &params).unwrap();
        let after = target.snapshot().unwrap();
        assert_eq!(after.net_labels(), before.net_labels());
        let mut labels = Vec::new();
        for sheet in &after.sheets[1..] {
            labels.extend(sheet.net_labels.iter().map(|l| json!({"sheet":sheet.sheet_name,"name":l.name,"style":l.style})));
        }
        assert_eq!(preview["labels"], json!(labels));
        let wrapper = after.sheet_symbols().last().unwrap().child;
        let parent = after.for_sheet(SheetTarget { project: after.id(), sheet: wrapper }).unwrap();
        let copied = SheetTarget { project: after.id(), sheet: parent.sheet_symbols()[0].child };
        check_marker_group(&after, copied);
        assert_name_refusal(&mut target, block["block"].as_str().unwrap(), 80 * GRID_NM, "copied electrical group");
        check_marker_group(target.project().unwrap(), copied);
        target.apply("edit.undo", &Value::Null).unwrap();
        crate::assert_same_content(&before, &target.snapshot().unwrap());
    }
}

/// Rewriting a global would change its authored interface. Reject a shifting anchor
/// in preview and commit without publishing the disposable child or consuming history.
#[test]
fn mixed_bus_wrap_refuses_a_changed_global_anchor() {
    let text = wired_mixed_bus("G${#}", "G1");
    let mut target = bus_context("G1");
    let before = target.snapshot().unwrap();
    let revision = target.revision();
    let history = (target.undo.len(), target.redo.len());
    for dry_run in [true, false] {
        let params = json!({"text":text,"x_nm":0,"y_nm":0,"expected_revision":revision,"dry_run":dry_run});
        assert!(matches!(target.execute(INSERT, &params), Err(CommandError::InvalidParams(reason)) if reason.contains("electrical name")));
        assert!(Arc::ptr_eq(&before, &target.snapshot().unwrap()));
        assert_eq!(target.revision(), revision);
        assert_eq!((target.undo.len(), target.redo.len()), history);
    }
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

/// Plain schematic Copy/Paste keep their behaviour from before reusable blocks: a component whose
/// footprint needs a packaged asset, in a project with variants and project records, copies with
/// its payload and those records and pastes back, while only block capture refuses it.
#[test]
fn plain_copy_paste_keeps_packaged_assets_and_project_records() {
    use crate::board::{assignment::Assignment, footprint_assets::Storage};

    let mut source = Session::default();
    source.apply("project.new", &json!({"name":"Clipboard source","create_board":true})).unwrap();
    let root = source.project().unwrap().sheet_target();
    apply(&mut source, crate::PLACE_SYMBOL, json!({"sheet":root.id(),"definition":"resistor","x_nm":0,"y_nm":0}));
    apply(&mut source, crate::net_classes::CREATE, json!({"name":"Power","rules":{"min_track_width_nm":400_000}}));
    apply(&mut source, crate::parameters::SET, json!({"scope":"project","name":"Customer","value":"SecretCo"}));
    apply(&mut source, crate::CREATE_VARIANT, json!({"variant":Uuid::from_u128(0x789),"name":"Lite"}));

    let payload = b"packaged drawing".to_vec();
    let mut project = Project::clone(&source.snapshot().unwrap());
    let (path, digest) = crate::persistence::assets::store(Arc::make_mut(&mut project.asset_payloads), payload.clone()).unwrap();
    source.open_snapshot(Arc::new(project));
    let packaged = footprint_with_png_asset("r-packaged", Storage::Packaged, path.clone(), digest);
    let (symbol, component) = source.project().unwrap().symbols().iter().map(|s| (s.id(), s.component)).next().unwrap();
    let mapping = BTreeMap::from([("1".into(), vec!["1".into()].into()), ("2".into(), vec!["2".into()].into())]);
    source
        .assign_native_footprint(
            Assignment {
                component,
                library: packaged.library.clone(),
                definition: packaged.id.clone(),
                definition_revision: packaged.revision,
                mapping,
                unconnected_pads: Vec::new(),
            },
            packaged.clone(),
        )
        .unwrap();

    let items = json!({"symbols":[symbol],"wires":[]});
    let copied =
        source.execute(crate::clipboard::COPY, &json!({"sheet":root.id(),"items":items.clone(),"expected_revision":source.revision()})).unwrap();
    let text = copied["clipboard"].as_str().unwrap().to_owned();
    let fragment = Fragment::from_text(&text).unwrap();
    assert_eq!(fragment.project.asset_payload(&path), Some(payload.as_slice()), "Copy dropped the packaged asset payload");
    assert!(fragment.project.schematic_packages.definitions.contains_key(&packaged.key()));
    assert_eq!(fragment.project.assembly_variants().len(), 1, "Copy dropped the project variant");
    assert!(!fragment.project.parameters.is_empty(), "Copy dropped project parameters");
    assert!(!fragment.project.net_classes.definitions.is_empty(), "Copy dropped net classes");

    let before = source.project().unwrap().all_symbols().count();
    apply(&mut source, crate::clipboard::PASTE, json!({"sheet":root.id(),"text":text,"x_nm":24*GRID_NM,"y_nm":0}));
    let pasted = source.snapshot().unwrap();
    assert_eq!(pasted.all_symbols().count(), before + 1);
    assert!(pasted.all_symbols().all(|symbol| pasted.package_assignments()[&symbol.component].key() == packaged.key()));
    assert!(crate::persistence::encode_documents(pasted).is_ok());

    let err = source.execute(CAPTURE, &json!({"name":"Packaged","sheet":root.id(),"items":items,"expected_revision":source.revision()})).unwrap_err();
    assert!(matches!(&err, CommandError::InvalidParams(reason) if reason.contains("packaged footprint assets")), "{err:?}");
}

/// Destination net labels, hierarchical labels, and power terminals that use text variables
/// reserve their resolved electrical names in their own sheet context so local and bus-member
/// suffix allocation never collides with them on insertion.
#[test]
fn flat_block_reserves_resolved_destination_names_before_allocating_suffix() {
    let mut source = Session::default();
    source.apply("project.new", &json!({"name":"Flat source"})).unwrap();
    let src_root = source.project().unwrap().sheet_target();
    for index in 0..5 {
        apply(&mut source, crate::PLACE_SYMBOL, json!({"sheet":src_root.id(),"definition":"resistor","x_nm":index*20*GRID_NM,"y_nm":0}));
    }
    apply(&mut source, net_labels::ADD, json!({"sheet":src_root.id(),"name":"SIGNAL","style":"local","x_nm":0,"y_nm":-6*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":src_root.id(),"name":"PORT","style":"local","x_nm":20*GRID_NM,"y_nm":-6*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":src_root.id(),"name":"PWR","style":"local","x_nm":40*GRID_NM,"y_nm":-6*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":src_root.id(),"name":"D[0..1]","style":"bus","x_nm":60*GRID_NM,"y_nm":-12*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":src_root.id(),"name":"D0","style":"local","x_nm":60*GRID_NM,"y_nm":-6*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":src_root.id(),"name":"D1","style":"local","x_nm":80*GRID_NM,"y_nm":-6*GRID_NM}));

    let view = source.project().unwrap().for_sheet(src_root).unwrap();
    let pins: Vec<_> = view.symbols().iter().map(|symbol| symbol.terminals()).collect();
    let label_id = |name: &str| view.net_labels().iter().find(|label| label.name == name).unwrap().id;
    connect(&mut source, src_root, WireEndpoint::Terminal(pins[0][0]), WireEndpoint::NetLabel(label_id("SIGNAL")));
    connect(&mut source, src_root, WireEndpoint::Terminal(pins[1][0]), WireEndpoint::NetLabel(label_id("PORT")));
    connect(&mut source, src_root, WireEndpoint::Terminal(pins[2][0]), WireEndpoint::NetLabel(label_id("PWR")));
    connect(&mut source, src_root, WireEndpoint::Terminal(pins[3][0]), WireEndpoint::NetLabel(label_id("D0")));
    connect(&mut source, src_root, WireEndpoint::Terminal(pins[4][0]), WireEndpoint::NetLabel(label_id("D1")));

    let view = source.project().unwrap().for_sheet(src_root).unwrap();
    let items = json!({
        "symbols": view.symbols().iter().map(|s| s.id()).collect::<Vec<_>>(),
        "wires": view.wires().iter().map(|w| w.id()).collect::<Vec<_>>(),
        "net_labels": view.net_labels().iter().map(|l| l.object_id()).collect::<Vec<_>>(),
    });
    let block_text = source
        .execute(CAPTURE, &json!({"name":"Flat templated collision","sheet":src_root.id(),"items":items,"expected_revision":source.revision()}))
        .unwrap()["block"]
        .as_str()
        .unwrap()
        .to_owned();

    // Destination resolves templated net label, hierarchical label, power terminal and bus-member
    // label to the first candidate suffixes (`SIGNAL~1`, `PORT~1`, `PWR~1`, `D~1_0`).
    let mut target = Session::default();
    target.apply("project.new", &json!({"name":"SIGNAL~1"})).unwrap();
    let dest_root = target.project().unwrap().sheet_target();
    apply(&mut target, hierarchy::CREATE_CHILD, json!({"sheet":dest_root.id(),"name":"DestSheet","x_nm":0,"y_nm":0}));
    let dest_sheet = target.project().unwrap().sheets().find(|sheet| sheet.name == "DestSheet").unwrap().target;
    apply(&mut target, crate::parameters::SET, json!({"scope":"sheet","sheet":dest_sheet.id(),"name":"Title","value":"PORT~1"}));
    apply(&mut target, crate::parameters::SET, json!({"scope":"project","name":"PWR_NAME","value":"PWR~1"}));
    apply(&mut target, crate::parameters::SET, json!({"scope":"project","name":"BUS_HIT","value":"D~1_0"}));

    for index in 0..3 {
        apply(&mut target, crate::PLACE_SYMBOL, json!({"sheet":dest_sheet.id(),"definition":"resistor","x_nm":index*20*GRID_NM,"y_nm":40*GRID_NM}));
    }
    let gnd = target.libraries.latest_symbol("power", "gnd").unwrap();
    apply(
        &mut target,
        crate::PLACE_SYMBOL,
        json!({
            "sheet":dest_sheet.id(),
            "library":"power",
            "definition":"gnd",
            "definition_revision":gnd.revision(),
            "definition_digest":crate::library::sources::symbol_digest(&gnd).unwrap(),
            "value":"${PWR_NAME}",
            "x_nm":60*GRID_NM,
            "y_nm":40*GRID_NM,
        }),
    );
    apply(&mut target, net_labels::ADD, json!({"sheet":dest_sheet.id(),"name":"${PROJECTNAME}","style":"local","x_nm":0,"y_nm":34*GRID_NM}));
    apply(
        &mut target,
        hierarchy::ADD_LABEL,
        json!({"sheet":dest_sheet.id(),"name":"${TITLE}","direction":"input","x_nm":20*GRID_NM,"y_nm":34*GRID_NM}),
    );
    apply(&mut target, net_labels::ADD, json!({"sheet":dest_sheet.id(),"name":"${BUS_HIT}","style":"local","x_nm":40*GRID_NM,"y_nm":34*GRID_NM}));

    let view = target.project().unwrap().for_sheet(dest_sheet).unwrap();
    let dest_pins: Vec<_> = view.symbols().iter().map(|symbol| symbol.terminals()).collect();
    let dest_proj_label = view.net_labels().iter().find(|label| label.name == "${PROJECTNAME}").unwrap().id;
    let dest_bus_label = view.net_labels().iter().find(|label| label.name == "${BUS_HIT}").unwrap().id;
    let dest_port = view.labels[0].id;
    connect(&mut target, dest_sheet, WireEndpoint::Terminal(dest_pins[0][0]), WireEndpoint::NetLabel(dest_proj_label));
    connect(&mut target, dest_sheet, WireEndpoint::Terminal(dest_pins[1][0]), WireEndpoint::Label(dest_port));
    connect(&mut target, dest_sheet, WireEndpoint::Terminal(dest_pins[2][0]), WireEndpoint::NetLabel(dest_bus_label));

    let preview = target
        .execute(INSERT, &json!({"sheet":dest_sheet.id(),"text":block_text,"x_nm":0,"y_nm":0,"dry_run":true,"expected_revision":target.revision()}))
        .unwrap();
    let preview_names: Vec<&str> =
        preview["block_preview"]["labels"].as_array().unwrap().iter().map(|entry| entry["name"].as_str().unwrap()).collect();
    assert_eq!(preview_names, vec!["SIGNAL~2", "PORT~2", "PWR~2", "D~2_[0..1]", "D~2_0", "D~2_1"]);

    apply(&mut target, INSERT, json!({"sheet":dest_sheet.id(),"text":block_text,"x_nm":0,"y_nm":0}));
    let project = target.project().unwrap();
    let sheet = project.for_sheet(dest_sheet).unwrap();
    let added_names: Vec<&str> = sheet.net_labels().iter().skip(2).map(|label| label.name.as_str()).collect();
    assert_eq!(added_names, vec!["SIGNAL~2", "PORT~2", "PWR~2", "D~2_[0..1]", "D~2_0", "D~2_1"]);

    let electrical = project.electrical_connectivity();
    let all_pins: Vec<_> = sheet.symbols().iter().map(|symbol| symbol.terminals()).collect();
    // Pre-existing destination symbols occupy indices 0..4; inserted block resistors occupy 4..9.
    assert_ne!(electrical.net_index_for(all_pins[0][0]).unwrap(), electrical.net_index_for(all_pins[4][0]).unwrap());
    assert_ne!(electrical.net_index_for(all_pins[1][0]).unwrap(), electrical.net_index_for(all_pins[5][0]).unwrap());
    assert_ne!(electrical.net_index_for(all_pins[3][0]).unwrap(), electrical.net_index_for(all_pins[6][0]).unwrap());
    assert_ne!(electrical.net_index_for(all_pins[2][0]).unwrap(), electrical.net_index_for(all_pins[7][0]).unwrap());

    let bus = sheet.net_labels().iter().find(|label| label.style == net_labels::Style::Bus).unwrap();
    let inspected = target.execute(net_labels::bus::INSPECT, &json!({"sheet":dest_sheet.id(),"id":bus.object_id()})).unwrap();
    assert_eq!(inspected["members"][0]["name"], "D~2_0");
    assert_eq!(inspected["members"][1]["name"], "D~2_1");
    assert!(inspected["members"][0]["net"].is_string());
    assert!(inspected["members"][1]["net"].is_string());
}

/// Copied same-sheet anchors and local labels are grouped by resolved electrical name: a local
/// label matching a templated global label, power terminal or hierarchical port keeps its
/// connection, the authored global label stays intact, and unanchored local groups sharing a
/// resolved name isolate together.
#[test]
fn copied_same_sheet_anchors_match_by_resolved_electrical_name() {
    let mut source = Session::default();
    source.apply("project.new", &json!({"name":"SIGNAL"})).unwrap();
    let src_root = source.project().unwrap().sheet_target();
    apply(&mut source, crate::parameters::SET, json!({"scope":"project","name":"LOCAL_ALIAS","value":"UNANCHORED"}));
    for index in 0..4 {
        apply(&mut source, crate::PLACE_SYMBOL, json!({"sheet":src_root.id(),"definition":"resistor","x_nm":index*20*GRID_NM,"y_nm":0}));
    }
    apply(&mut source, net_labels::ADD, json!({"sheet":src_root.id(),"name":"SIGNAL","style":"local","x_nm":0,"y_nm":-6*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":src_root.id(),"name":"${PROJECTNAME}","style":"global","x_nm":20*GRID_NM,"y_nm":-6*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":src_root.id(),"name":"UNANCHORED","style":"local","x_nm":40*GRID_NM,"y_nm":-6*GRID_NM}));
    apply(&mut source, net_labels::ADD, json!({"sheet":src_root.id(),"name":"${LOCAL_ALIAS}","style":"local","x_nm":60*GRID_NM,"y_nm":-6*GRID_NM}));

    let view = source.project().unwrap().for_sheet(src_root).unwrap();
    let pins: Vec<_> = view.symbols().iter().map(|symbol| symbol.terminals()).collect();
    let label_id = |name: &str| view.net_labels().iter().find(|label| label.name == name).unwrap().id;
    connect(&mut source, src_root, WireEndpoint::Terminal(pins[0][0]), WireEndpoint::NetLabel(label_id("SIGNAL")));
    connect(&mut source, src_root, WireEndpoint::Terminal(pins[1][0]), WireEndpoint::NetLabel(label_id("${PROJECTNAME}")));
    connect(&mut source, src_root, WireEndpoint::Terminal(pins[2][0]), WireEndpoint::NetLabel(label_id("UNANCHORED")));
    connect(&mut source, src_root, WireEndpoint::Terminal(pins[3][0]), WireEndpoint::NetLabel(label_id("${LOCAL_ALIAS}")));

    // Confirm both pairs share nets in the source project.
    let src_project = source.project().unwrap();
    let src_electrical = src_project.electrical_connectivity();
    assert_eq!(src_electrical.net_index_for(pins[0][0]).unwrap(), src_electrical.net_index_for(pins[1][0]).unwrap());
    assert_eq!(src_electrical.net_index_for(pins[2][0]).unwrap(), src_electrical.net_index_for(pins[3][0]).unwrap());

    let view = source.project().unwrap().for_sheet(src_root).unwrap();
    let items = json!({
        "symbols": view.symbols().iter().map(|s| s.id()).collect::<Vec<_>>(),
        "wires": view.wires().iter().map(|w| w.id()).collect::<Vec<_>>(),
        "net_labels": view.net_labels().iter().map(|l| l.object_id()).collect::<Vec<_>>(),
    });
    let flat_block = source
        .execute(CAPTURE, &json!({"name":"SIGNAL","sheet":src_root.id(),"items":items,"expected_revision":source.revision()}))
        .unwrap()["block"]
        .as_str()
        .unwrap()
        .to_owned();

    // The destination cannot redefine which of the two source pairs the alias belongs to.
    for (name, alias) in [("SIGNAL", Some("SIGNAL")), ("SIGNAL", None), ("OTHER", Some("UNANCHORED"))] {
        let mut target = Session::default();
        target.apply("project.new", &json!({"name":name})).unwrap();
        if let Some(value) = alias {
            apply(&mut target, crate::parameters::SET, json!({"scope":"project","name":"LOCAL_ALIAS","value":value}));
        }
        assert_name_refusal(&mut target, &flat_block, 0, "copied electrical group");
    }

    // Flat insertion into destination named `SIGNAL` with matching `LOCAL_ALIAS`.
    let mut flat_target = Session::default();
    flat_target.apply("project.new", &json!({"name":"SIGNAL"})).unwrap();
    apply(&mut flat_target, crate::parameters::SET, json!({"scope":"project","name":"LOCAL_ALIAS","value":"UNANCHORED"}));
    let dest_root = flat_target.project().unwrap().sheet_target();
    apply(&mut flat_target, INSERT, json!({"sheet":dest_root.id(),"text":flat_block,"x_nm":0,"y_nm":0}));
    apply(&mut flat_target, INSERT, json!({"sheet":dest_root.id(),"text":flat_block,"x_nm":0,"y_nm":40*GRID_NM}));

    let project = flat_target.project().unwrap();
    let sheet = project.for_sheet(dest_root).unwrap();
    let names: Vec<&str> = sheet.net_labels().iter().map(|label| label.name.as_str()).collect();
    assert_eq!(names, vec!["SIGNAL", "${PROJECTNAME}", "UNANCHORED~1", "UNANCHORED~1", "SIGNAL", "${PROJECTNAME}", "UNANCHORED~2", "UNANCHORED~2"]);
    let electrical = project.electrical_connectivity();
    let dest_pins: Vec<_> = sheet.symbols().iter().map(|symbol| symbol.terminals()).collect();
    // Anchored pair stays connected to each other (and across insertions via the global label).
    assert_eq!(electrical.net_index_for(dest_pins[0][0]).unwrap(), electrical.net_index_for(dest_pins[1][0]).unwrap());
    assert_eq!(electrical.net_index_for(dest_pins[4][0]).unwrap(), electrical.net_index_for(dest_pins[5][0]).unwrap());
    assert_eq!(electrical.net_index_for(dest_pins[0][0]).unwrap(), electrical.net_index_for(dest_pins[4][0]).unwrap());
    // Unanchored resolved group stays internally connected inside each insertion, isolated across insertions.
    assert_eq!(electrical.net_index_for(dest_pins[2][0]).unwrap(), electrical.net_index_for(dest_pins[3][0]).unwrap());
    assert_eq!(electrical.net_index_for(dest_pins[6][0]).unwrap(), electrical.net_index_for(dest_pins[7][0]).unwrap());
    assert_ne!(electrical.net_index_for(dest_pins[2][0]).unwrap(), electrical.net_index_for(dest_pins[6][0]).unwrap());

    // Wrapped sheet insertion into destination named `SIGNAL` also preserves the anchored connection,
    // including templated power terminals and hierarchical ports on the same copied sheet.
    let mut wrapped_src = Session::default();
    wrapped_src.apply("project.new", &json!({"name":"SIGNAL"})).unwrap();
    let ws_root = wrapped_src.project().unwrap().sheet_target();
    apply(&mut wrapped_src, hierarchy::CREATE_CHILD, json!({"sheet":ws_root.id(),"name":"AnchoredChild","x_nm":0,"y_nm":0}));
    let ws_child = wrapped_src.project().unwrap().sheets().find(|sheet| sheet.name == "AnchoredChild").unwrap().target;
    apply(&mut wrapped_src, crate::parameters::SET, json!({"scope":"project","name":"LOCAL_ALIAS","value":"UNANCHORED"}));
    apply(&mut wrapped_src, crate::parameters::SET, json!({"scope":"project","name":"PWR_ANCHOR","value":"VDD_RAIL"}));
    apply(&mut wrapped_src, crate::parameters::SET, json!({"scope":"project","name":"PORT_ANCHOR","value":"PORT_SIG"}));
    for index in 0..6 {
        apply(&mut wrapped_src, crate::PLACE_SYMBOL, json!({"sheet":ws_child.id(),"definition":"resistor","x_nm":index*20*GRID_NM,"y_nm":0}));
    }
    let gnd = wrapped_src.libraries.latest_symbol("power", "gnd").unwrap();
    apply(
        &mut wrapped_src,
        crate::PLACE_SYMBOL,
        json!({
            "sheet":ws_child.id(),
            "library":"power",
            "definition":"gnd",
            "definition_revision":gnd.revision(),
            "definition_digest":crate::library::sources::symbol_digest(&gnd).unwrap(),
            "value":"${PWR_ANCHOR}",
            "x_nm":120*GRID_NM,
            "y_nm":0,
        }),
    );
    apply(&mut wrapped_src, net_labels::ADD, json!({"sheet":ws_child.id(),"name":"SIGNAL","style":"local","x_nm":0,"y_nm":-6*GRID_NM}));
    apply(
        &mut wrapped_src,
        net_labels::ADD,
        json!({"sheet":ws_child.id(),"name":"${PROJECTNAME}","style":"global","x_nm":20*GRID_NM,"y_nm":-6*GRID_NM}),
    );
    apply(&mut wrapped_src, net_labels::ADD, json!({"sheet":ws_child.id(),"name":"UNANCHORED","style":"local","x_nm":40*GRID_NM,"y_nm":-6*GRID_NM}));
    apply(
        &mut wrapped_src,
        net_labels::ADD,
        json!({"sheet":ws_child.id(),"name":"${LOCAL_ALIAS}","style":"local","x_nm":60*GRID_NM,"y_nm":-6*GRID_NM}),
    );
    apply(&mut wrapped_src, net_labels::ADD, json!({"sheet":ws_child.id(),"name":"VDD_RAIL","style":"local","x_nm":80*GRID_NM,"y_nm":-6*GRID_NM}));
    apply(&mut wrapped_src, net_labels::ADD, json!({"sheet":ws_child.id(),"name":"PORT_SIG","style":"local","x_nm":100*GRID_NM,"y_nm":-6*GRID_NM}));
    apply(
        &mut wrapped_src,
        hierarchy::ADD_LABEL,
        json!({"sheet":ws_child.id(),"name":"${PORT_ANCHOR}","direction":"input","x_nm":100*GRID_NM,"y_nm":12*GRID_NM}),
    );

    let ws_view = wrapped_src.project().unwrap().for_sheet(ws_child).unwrap();
    let ws_pins: Vec<_> = ws_view.symbols().iter().map(|symbol| symbol.terminals()).collect();
    let ws_label = |name: &str| ws_view.net_labels().iter().find(|label| label.name == name).unwrap().id;
    let ws_port = ws_view.labels[0].id;
    connect(&mut wrapped_src, ws_child, WireEndpoint::Terminal(ws_pins[0][0]), WireEndpoint::NetLabel(ws_label("SIGNAL")));
    connect(&mut wrapped_src, ws_child, WireEndpoint::Terminal(ws_pins[1][0]), WireEndpoint::NetLabel(ws_label("${PROJECTNAME}")));
    connect(&mut wrapped_src, ws_child, WireEndpoint::Terminal(ws_pins[2][0]), WireEndpoint::NetLabel(ws_label("UNANCHORED")));
    connect(&mut wrapped_src, ws_child, WireEndpoint::Terminal(ws_pins[3][0]), WireEndpoint::NetLabel(ws_label("${LOCAL_ALIAS}")));
    connect(&mut wrapped_src, ws_child, WireEndpoint::Terminal(ws_pins[4][0]), WireEndpoint::NetLabel(ws_label("VDD_RAIL")));
    connect(&mut wrapped_src, ws_child, WireEndpoint::Terminal(ws_pins[5][0]), WireEndpoint::NetLabel(ws_label("PORT_SIG")));
    connect(&mut wrapped_src, ws_child, WireEndpoint::Terminal(ws_pins[5][1]), WireEndpoint::Label(ws_port));
    let wrapped_block =
        wrapped_src.execute(CAPTURE, &json!({"name":"SIGNAL","sheet":ws_child.id(),"expected_revision":wrapped_src.revision()})).unwrap()["block"]
            .as_str()
            .unwrap()
            .to_owned();

    let mut wrapped_target = Session::default();
    wrapped_target.apply("project.new", &json!({"name":"SIGNAL"})).unwrap();
    apply(&mut wrapped_target, crate::parameters::SET, json!({"scope":"project","name":"LOCAL_ALIAS","value":"UNANCHORED"}));
    apply(&mut wrapped_target, crate::parameters::SET, json!({"scope":"project","name":"PWR_ANCHOR","value":"VDD_RAIL"}));
    apply(&mut wrapped_target, crate::parameters::SET, json!({"scope":"project","name":"PORT_ANCHOR","value":"PORT_SIG"}));
    let w_root = wrapped_target.project().unwrap().sheet_target();
    apply(&mut wrapped_target, INSERT, json!({"sheet":w_root.id(),"text":wrapped_block,"x_nm":0,"y_nm":0}));
    let w_project = wrapped_target.project().unwrap();
    let child = w_project.sheets().find(|sheet| sheet.target != w_root).unwrap().target;
    let child_sheet = w_project.for_sheet(child).unwrap();
    let child_names: Vec<&str> = child_sheet.net_labels().iter().map(|label| label.name.as_str()).collect();
    assert_eq!(child_names, vec!["SIGNAL", "${PROJECTNAME}", "UNANCHORED~1", "UNANCHORED~1", "VDD_RAIL", "PORT_SIG"]);
    let w_electrical = w_project.electrical_connectivity();
    let child_pins: Vec<_> = child_sheet.symbols().iter().map(|symbol| symbol.terminals()).collect();
    assert_eq!(w_electrical.net_index_for(child_pins[0][0]).unwrap(), w_electrical.net_index_for(child_pins[1][0]).unwrap());
    assert_eq!(w_electrical.net_index_for(child_pins[2][0]).unwrap(), w_electrical.net_index_for(child_pins[3][0]).unwrap());
    assert_eq!(w_electrical.net_index_for(child_pins[4][0]).unwrap(), w_electrical.net_index_for(child_pins[6][0]).unwrap());
    assert_eq!(w_electrical.net_index_for(child_pins[5][0]).unwrap(), w_electrical.net_index_for(child_pins[5][1]).unwrap());
}

/// The selected root terminal joins SIGA in the selected child, never Main.
fn check_parameter_join(root: &Project) {
    let child = root.for_sheet(SheetTarget { project: root.id(), sheet: root.sheet_symbols()[0].child }).unwrap();
    let graph = root.electrical_connectivity();
    let net = |view: &Project, i: usize| graph.net_index_for(view.symbols()[i].terminals()[1]).unwrap();
    assert_eq!(net(root, 0), net(&child, 0));
    assert_ne!(net(root, 0), net(&child, 1));
}

/// Changing a pair of project bindings together preserves the global group;
/// changing just one would split the copied terminals across sheets.
#[test]
fn project_aliases_keep_cross_sheet_groups_without_exporting_values() {
    let mut source = bus_context("");
    let root = source.project().unwrap().sheet_target();
    for name in ["ROOT_NET", "CHILD_NET"] {
        apply(&mut source, crate::parameters::SET, json!({"scope":"project","name":name,"value":"PRIVATE_SOURCE_VALUE"}));
    }
    wired_marker(&mut source, root, 0, "${ROOT_NET}", "global");
    apply(&mut source, hierarchy::CREATE_CHILD, json!({"sheet":root.id(),"name":"Filter","x_nm":48*GRID_NM,"y_nm":0}));
    let child = source.project().unwrap().sheets().find(|s| s.name == "Filter").unwrap().target;
    wired_marker(&mut source, child, 0, "${CHILD_NET}", "global");
    let text = capture_wired_selection(&mut source, root);
    assert!(!text.contains("PRIVATE_SOURCE_VALUE"));
    let mut target = bus_context("");
    apply(&mut target, crate::parameters::SET, json!({"scope":"project","name":"ROOT_NET","value":"NEW_NET"}));
    assert_name_refusal(&mut target, &text, 0, "copied electrical group");
    apply(&mut target, crate::parameters::SET, json!({"scope":"project","name":"CHILD_NET","value":"NEW_NET"}));
    let before = target.snapshot().unwrap();
    let mut args = json!({"text":text,"x_nm":0,"y_nm":40*GRID_NM,"expected_revision":target.revision(),"dry_run":true});
    let preview = target.execute(INSERT, &args).unwrap();
    assert_eq!(preview["block_preview"]["counts"]["sheets"], 1);
    assert!(Arc::ptr_eq(&before, &target.snapshot().unwrap()));
    args["dry_run"] = json!(false);
    target.execute(INSERT, &args).unwrap();
    let after = target.snapshot().unwrap();
    let docs = crate::persistence::encode_documents(after.clone()).unwrap();
    let reopened = crate::persistence::decode_documents(&docs).unwrap();
    for project in [after.as_ref(), &reopened] {
        let graph = project.electrical_connectivity();
        let net = |i: usize| graph.net_index_for(project.sheets[i].symbols[0].terminals()[1]).unwrap();
        assert_eq!(net(0), net(1));
        assert_eq!(project.net_labels()[0].name, "${ROOT_NET}");
        assert_eq!(project.resolved_net_name("${ROOT_NET}"), "NEW_NET");
    }
    target.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&before, &target.snapshot().unwrap());
}

/// A sheet-symbol selection must retain the source sheet's parameter map even
/// without ports. A conflicting flat parent cannot silently redirect a global;
/// a matching parent or a separate child retaining that context is safe.
#[test]
fn selected_sheet_symbol_keeps_root_parameter_bindings() {
    for (name, alias) in [("Title", "${TITLE}"), ("Revision", "${REVISION}")] {
        let mut source = bus_context("");
        let root = source.project().unwrap().sheet_target();
        apply(&mut source, crate::parameters::SET, json!({"scope":"sheet","sheet":root.id(),"name":name,"value":"SIGA"}));
        apply(&mut source, crate::parameters::SET, json!({"scope":"sheet","sheet":root.id(),"name":"Company","value":"Other"}));
        wired_marker(&mut source, root, 0, alias, "global");
        apply(&mut source, hierarchy::CREATE_CHILD, json!({"sheet":root.id(),"name":"Filter","x_nm":48*GRID_NM,"y_nm":0}));
        let child = source.project().unwrap().sheets().find(|s| s.name == "Filter").unwrap().target;
        wired_marker(&mut source, child, 0, "SIGA", "global");
        wired_marker(&mut source, child, 24 * GRID_NM, "Main", "global");
        apply(&mut source, hierarchy::ADD_LABEL, json!({"sheet":root.id(),"name":"Port","direction":"input","x_nm":0,"y_nm":16*GRID_NM}));
        let view = source.project().unwrap().for_sheet(root).unwrap();
        check_parameter_join(&view);
        for exposed in [false, true] {
            let mut objects = vec![format!("sheet-symbol-{}", view.sheet_symbols()[0].id)];
            if exposed {
                objects.push(format!("label-{}", view.labels[0].id));
            }
            let mut args = json!({
                "sheet":root.id(),"expected_revision":source.revision(),"objects":objects,
                "items":{"symbols":[view.symbols()[0].id()],"net_labels":[view.net_labels()[0].object_id()],
                         "wires":[view.wires()[0].id()]}
            });
            let ordinary = source.execute(crate::clipboard::COPY, &args).unwrap();
            assert!(Fragment::from_text(ordinary["clipboard"].as_str().unwrap()).unwrap().project.sheets[0].parameters.is_empty());
            args["name"] = json!("Root parameters");
            let block = source.execute(CAPTURE, &args).unwrap();
            let text = block["block"].as_str().unwrap();
            let (_, _, _, CapturedBlock { fragment, .. }) = BlockDocument::decode(text).unwrap();
            let saved = fragment.project.sheets.iter().find(|s| s.sheet_id == root.id()).unwrap();
            assert_eq!(saved.parameters, view.sheets[view.sheet_index].parameters);
            let mut target = bus_context("");
            let parent = target.project().unwrap().sheet_target();
            if !exposed {
                assert_name_refusal(&mut target, text, 0, "copied electrical group");
                apply(&mut target, crate::parameters::SET, json!({"scope":"sheet","sheet":parent.id(),"name":name,"value":"SIGA"}));
            }
            let before = target.snapshot().unwrap();
            let mut insert = json!({"sheet":parent.id(),"text":text,"x_nm":0,"y_nm":40*GRID_NM,"expected_revision":target.revision(),"dry_run":true});
            let preview = target.execute(INSERT, &insert).unwrap();
            assert_eq!(preview["block_preview"]["counts"]["sheets"], 1 + usize::from(exposed));
            assert!(Arc::ptr_eq(&before, &target.snapshot().unwrap()));
            insert["dry_run"] = json!(false);
            target.execute(INSERT, &insert).unwrap();
            let after = target.snapshot().unwrap();
            assert_eq!(after.sheets[0].parameters, before.sheets[0].parameters);
            let copied = if exposed { SheetTarget { project: after.id(), sheet: after.sheet_symbols()[0].child } } else { parent };
            check_parameter_join(&after.for_sheet(copied).unwrap());
        }
    }
}

/// A selection wrapped for an exposed port must resolve its title on the new child.
#[test]
fn exposed_selection_keeps_sheet_context_and_resolved_port_connection() {
    let mut source = Session::default();
    source.apply("project.new", &json!({"name":"Source"})).unwrap();
    let root = source.project().unwrap().sheet_target();
    apply(&mut source, hierarchy::CREATE_CHILD, json!({"sheet":root.id(),"name":"Filter","x_nm":0,"y_nm":0}));
    let sheet = source.project().unwrap().sheets().find(|sheet| sheet.name == "Filter").unwrap().target;
    apply(&mut source, "sheet.set_page", json!({"sheet":sheet.id(),"paper":"a2","orientation":"portrait"}));
    apply(&mut source, crate::parameters::SET, json!({"scope":"sheet","sheet":sheet.id(),"name":"Title","value":"SIGNAL"}));
    apply(&mut source, crate::PLACE_SYMBOL, json!({"sheet":sheet.id(),"definition":"resistor","x_nm":0,"y_nm":0}));
    apply(&mut source, net_labels::ADD, json!({"sheet":sheet.id(),"name":"SIGNAL","style":"local","x_nm":0,"y_nm":-6*GRID_NM}));
    apply(&mut source, hierarchy::ADD_LABEL, json!({"sheet":sheet.id(),"name":"${TITLE}","direction":"input","x_nm":0,"y_nm":6*GRID_NM}));
    let view = source.project().unwrap().for_sheet(sheet).unwrap();
    let pins = view.symbols()[0].terminals();
    connect(&mut source, sheet, WireEndpoint::Terminal(pins[0]), WireEndpoint::NetLabel(view.net_labels()[0].id));
    connect(&mut source, sheet, WireEndpoint::Terminal(pins[1]), WireEndpoint::Label(view.labels[0].id));
    let view = source.project().unwrap().for_sheet(sheet).unwrap();
    let graph = view.electrical_connectivity();
    assert_eq!(graph.net_index_for(pins[0]).unwrap(), graph.net_index_for(pins[1]).unwrap());
    let mut args = json!({
        "sheet":sheet.id(), "expected_revision":source.revision(), "objects":[format!("label-{}",view.labels[0].id)],
        "items":{"symbols":[view.symbols()[0].id()],"net_labels":[view.net_labels()[0].object_id()],
                 "wires":view.wires().iter().map(|wire| wire.id()).collect::<Vec<_>>()}
    });
    let copied = source.execute(crate::clipboard::COPY, &args).unwrap();
    let ordinary = Fragment::from_text(copied["clipboard"].as_str().unwrap()).unwrap();
    assert!(ordinary.project.sheets[0].parameters.is_empty());
    assert_ne!(ordinary.project.page(), view.page());
    args["name"] = json!("With port");
    let block = source.execute(CAPTURE, &args).unwrap();
    let mut target = Session::default();
    target.apply("project.new", &json!({"name":"Destination"})).unwrap();
    let before = target.snapshot().unwrap();
    let mut insert = json!({"text":block["block"],"x_nm":0,"y_nm":0,"expected_revision":target.revision(),"dry_run":true});
    let preview = target.execute(INSERT, &insert).unwrap();
    assert_eq!(preview["block_preview"]["labels"][0]["name"], "SIGNAL");
    assert_eq!(preview["block_preview"]["ports"][0]["name"], "${TITLE}");
    insert["dry_run"] = json!(false);
    target.execute(INSERT, &insert).unwrap();
    let after = target.snapshot().unwrap();
    assert_eq!(after.page(), before.page());
    assert_eq!(after.parameters(), before.parameters());
    assert_eq!(after.sheets[0].parameters, before.sheets[0].parameters);
    let child = &after.sheets[1];
    assert_eq!(child.page, view.page());
    assert_eq!(child.parameters, view.sheets[view.sheet_index].parameters);
    let pins = child.symbols[0].terminals();
    let graph = after.electrical_connectivity();
    assert_eq!(graph.net_index_for(pins[0]).unwrap(), graph.net_index_for(pins[1]).unwrap());
}

/// Even a bus alone has a whole-sheet origin. Child drawings and title context survive
/// repeated insertion without sharing identities or modifying parent settings.
#[test]
fn bus_only_and_mixed_block_sheets_keep_drawings_and_page_context() {
    let mut source = Session::default();
    source.apply("project.new", &json!({"name":"Drawing"})).unwrap();
    let root = source.project().unwrap().sheet_target();
    apply(&mut source, crate::buses::DRAW, json!({"sheet":root.id(),"points":[{"x_nm":0,"y_nm":0},{"x_nm":10*GRID_NM,"y_nm":0}]}));
    let bus_only = saved_block(&mut source, root);
    apply(&mut source, crate::buses::PLACE_ENTRY, json!({"sheet":root.id(),"x_nm":GRID_NM,"y_nm":0,"direction":"down_right"}));
    apply(&mut source, crate::PLACE_SYMBOL, json!({"sheet":root.id(),"definition":"resistor","x_nm":0,"y_nm":20*GRID_NM}));
    apply(&mut source, "sheet.set_page", json!({"sheet":root.id(),"paper":"a2","orientation":"portrait"}));
    apply(&mut source, crate::parameters::SET, json!({"scope":"sheet","sheet":root.id(),"name":"Title","value":"Private drawing"}));
    let mixed = saved_block(&mut source, root);
    let view = source.project().unwrap();
    for (bus, entry) in [(true, false), (false, true), (true, true)] {
        let mut block = capture(view, &json!({"items":{"symbols":[view.symbols()[0].id()],"wires":[]}})).unwrap();
        let flat = Arc::make_mut(&mut block.fragment.project).sheet_mut();
        if bus {
            flat.buses = view.buses.clone();
        }
        if entry {
            flat.bus_entries = view.bus_entries.clone();
        }
        let text = BlockDocument::encode("Flat drawing".into(), block).unwrap();
        assert!(matches!(BlockDocument::decode(&text), Err(CommandError::InvalidParams(reason)) if reason.contains("graphical buses")));
    }
    let mut dest = Session::default();
    dest.apply("project.new", &json!({"name":"Destination"})).unwrap();
    let before = dest.snapshot().unwrap();
    for (index, text) in [&bus_only, &mixed, &mixed].into_iter().enumerate() {
        apply(&mut dest, INSERT, json!({"sheet":before.sheet_target().id(),"text":text,"x_nm":index as i64 * 60 * GRID_NM,"y_nm":0}));
    }
    let after = dest.snapshot().unwrap();
    assert_eq!(before.page(), after.page());
    assert_eq!(before.parameters(), after.parameters());
    assert_eq!(before.sheets[0].parameters, after.sheets[0].parameters);
    let mut ids = BTreeSet::new();
    assert_eq!(after.sheets.len(), 4);
    for (index, sheet) in after.sheets.iter().enumerate().skip(1) {
        assert_eq!(sheet.buses.len(), 1);
        assert_eq!(sheet.buses[0].points, source.project().unwrap().buses[0].points);
        assert!(ids.insert(sheet.buses[0].id));
        if index == 1 {
            assert!(sheet.bus_entries.is_empty());
            continue;
        }
        assert_eq!(sheet.symbols.len(), 1);
        assert_eq!(sheet.bus_entries.len(), 1);
        assert!(ids.insert(sheet.bus_entries[0].id));
        assert_eq!(sheet.bus_entries[0].at, source.project().unwrap().bus_entries[0].at);
        assert_eq!(sheet.bus_entries[0].direction, crate::buses::Direction::DownRight);
        assert_eq!(sheet.page, source.project().unwrap().page());
        assert_eq!(sheet.parameters, source.project().unwrap().sheets[0].parameters);
        let target = SheetTarget { project: after.id(), sheet: sheet.sheet_id };
        assert_eq!(after.resolve_text(Some(target), "${TITLE}").text, "Private drawing");
    }
}

/// Native projects tolerate missing STEP data at canonical paths, but blocks must not.
fn reject_missing_packaged_step(text: &str) {
    use crate::board::footprint_assets::{Asset, BodyModel, MediaType, Storage};
    let (_, _, name, mut block) = BlockDocument::decode(text).unwrap();
    let project = Arc::make_mut(&mut block.fragment.project);
    let definition = Arc::make_mut(block_footprints_mut(project).next().unwrap());
    definition.format = crate::board::definition::USER_ARTWORK_FORMAT.into();
    let sha256 = "a".repeat(64);
    definition.assets = vec![Asset {
        id: "body".into(),
        path: crate::persistence::assets::model_asset_path(&sha256),
        sha256,
        media_type: MediaType::Step,
        storage: Storage::Packaged,
    }];
    definition.imported_body_models = vec![BodyModel {
        asset: Some("body".into()),
        source_path: None,
        offset: None,
        rotation_mdeg: None,
        scale_ppm: None,
        opacity_ppm: None,
        visible: None,
    }];
    let text = BlockDocument::encode(name, block).unwrap();
    assert!(matches!(BlockDocument::decode(&text), Err(CommandError::InvalidParams(reason)) if reason.contains("packaged footprint assets")));
}

/// Strip paths from assigned and variant models without mutating the source; refuse
/// injected paths on decode and retain local references in ordinary Copy/Paste.
#[test]
fn capture_strips_and_decode_rejects_footprint_body_model_source_paths() {
    use crate::board::{assignment::Assignment, footprint_assets::BodyModel};

    let mut source = Session::default();
    source.apply("project.new", &json!({"name":"Body model source","create_board":false})).unwrap();
    let root = source.project().unwrap().sheet_target();
    apply(&mut source, crate::PLACE_SYMBOL, json!({"sheet":root.id(),"definition":"resistor","x_nm":0,"y_nm":0}));
    apply(&mut source, crate::PLACE_SYMBOL, json!({"sheet":root.id(),"definition":"resistor","x_nm":24*GRID_NM,"y_nm":0}));

    let symbols: Vec<_> = source.project().unwrap().symbols().iter().map(|s| (s.id(), s.component)).collect();
    let mapping = BTreeMap::from([("1".into(), vec!["1".into()].into()), ("2".into(), vec!["2".into()].into())]);

    let clean_fp = crate::board::definition::basic_components("resistor-0402").unwrap();
    source
        .assign_native_footprint(
            Assignment {
                component: symbols[0].1,
                library: clean_fp.library.clone(),
                definition: clean_fp.id.clone(),
                definition_revision: clean_fp.revision,
                mapping: mapping.clone(),
                unconnected_pads: Vec::new(),
            },
            clean_fp.clone(),
        )
        .unwrap();

    let mut leaked_fp = (*clean_fp).clone();
    leaked_fp.format = crate::board::definition::USER_ARTWORK_FORMAT.into();
    leaked_fp.library = "local-lib".into();
    leaked_fp.id = "r-local-model".into();
    leaked_fp.imported_body_models = vec![BodyModel {
        asset: None,
        source_path: Some("/home/alice/private/body.step".into()),
        offset: None,
        rotation_mdeg: None,
        scale_ppm: None,
        opacity_ppm: None,
        visible: None,
    }];
    leaked_fp.assets.push(crate::board::footprint_assets::Asset {
        id: "body".into(),
        sha256: "a".repeat(64),
        media_type: crate::board::footprint_assets::MediaType::Step,
        storage: crate::board::footprint_assets::Storage::LibraryRelative,
        path: "models/body.step".into(),
    });
    let mut portable = leaked_fp.imported_body_models[0].clone();
    portable.asset = Some("body".into());
    portable.opacity_ppm = Some(750_000);
    leaked_fp.imported_body_models.push(portable.clone());
    portable.source_path = None;
    let leaked_fp = Arc::new(leaked_fp);
    source
        .assign_native_footprint(
            Assignment {
                component: symbols[1].1,
                library: leaked_fp.library.clone(),
                definition: leaked_fp.id.clone(),
                definition_revision: leaked_fp.revision,
                mapping,
                unconnected_pads: Vec::new(),
            },
            leaked_fp.clone(),
        )
        .unwrap();

    // Unrelated clean component R1 captures cleanly with no `source_path` in the output.
    let clean_block = source
        .execute(
            CAPTURE,
            &json!({"name":"Clean R1","sheet":root.id(),"items":{"symbols":[symbols[0].0],"wires":[]},"expected_revision":source.revision()}),
        )
        .unwrap()["block"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(!clean_block.contains("source_path"));
    reject_missing_packaged_step(&clean_block);

    // Selection and whole-sheet captures omit the path-only model and keep the portable one.
    let before = source.snapshot().unwrap();
    let revision = source.revision();
    let history = (source.undo.len(), source.redo.len());
    for params in [
        json!({"name":"Leaked R2","sheet":root.id(),"items":{"symbols":[symbols[1].0],"wires":[]},"expected_revision":revision}),
        json!({"name":"Leaked sheet","sheet":root.id(),"expected_revision":revision}),
    ] {
        let result = source.execute(CAPTURE, &params).unwrap();
        let text = result["block"].as_str().unwrap();
        assert!(!text.contains("source_path") && !text.contains("/home/alice"));
        let mut target = Session::default();
        target.apply("project.new", &json!({"name":"Portable","create_board":false})).unwrap();
        apply(&mut target, INSERT, json!({"text":text,"x_nm":0,"y_nm":0}));
        let docs = crate::persistence::encode_documents(target.snapshot().unwrap()).unwrap();
        let reopened = crate::persistence::decode_documents(&docs).unwrap();
        let pinned = &reopened.schematic_packages.definitions[&leaked_fp.key()];
        assert_eq!(pinned.imported_body_models.as_slice(), std::slice::from_ref(&portable));
        assert_eq!(pinned.assets, leaked_fp.assets);
        assert_eq!(before.schematic_packages.definitions[&leaked_fp.key()].imported_body_models.len(), 2);
        assert!(Arc::ptr_eq(&before, &source.snapshot().unwrap()));
        assert_eq!(source.revision(), revision);
        assert_eq!((source.undo.len(), source.redo.len()), history);
    }

    // Hand-edited `.pcblock` injecting a footprint `source_path` is rejected on decode (dry_run and commit).
    let mut tampered: Value = serde_json::from_str(&clean_block).unwrap();
    let fp_path = tampered["documents"].as_object().unwrap().keys().find(|path| path.starts_with("library/footprints/")).unwrap().clone();
    let mut fp_doc: Value = serde_json::from_str(tampered["documents"][&fp_path].as_str().unwrap()).unwrap();
    fp_doc["format"] = json!(crate::board::definition::USER_ARTWORK_FORMAT);
    fp_doc["imported_body_models"] = json!([{"source_path":"/home/alice/private/body.step"}]);
    tampered["documents"][&fp_path] = json!(serde_json::to_string(&fp_doc).unwrap());
    let tampered_text = serde_json::to_string(&tampered).unwrap();

    let mut target = Session::default();
    target.apply("project.new", &json!({"name":"Target"})).unwrap();
    let dest_root = target.project().unwrap().sheet_target();
    let dest_before = target.snapshot().unwrap();
    for dry_run in [true, false] {
        let err = target
            .execute(
                INSERT,
                &json!({"sheet":dest_root.id(),"text":tampered_text,"x_nm":0,"y_nm":0,"dry_run":dry_run,"expected_revision":target.revision()}),
            )
            .unwrap_err();
        assert!(matches!(&err, CommandError::InvalidParams(reason) if reason.contains("source paths")), "{err:?}");
        assert!(Arc::ptr_eq(&dest_before, &target.snapshot().unwrap()));
    }

    // A real portable difference still conflicts, but the exact projection reuses the original pin.
    let block = source
        .execute(CAPTURE, &json!({"name":"Back","sheet":root.id(),"items":{"symbols":[symbols[1].0],"wires":[]},"expected_revision":revision}))
        .unwrap();
    let text = block["block"].as_str().unwrap();
    let mut changed: Value = serde_json::from_str(text).unwrap();
    let documents = changed["documents"].as_object_mut().unwrap();
    let (_, footprint) = documents.iter_mut().find(|(path, _)| path.starts_with("library/footprints/")).unwrap();
    let mut definition: Value = serde_json::from_str(footprint.as_str().unwrap()).unwrap();
    definition["imported_body_models"][0]["opacity_ppm"] = json!(850_000);
    *footprint = json!(serde_json::to_string(&definition).unwrap());
    let different = serde_json::to_string(&changed).unwrap();
    for dry_run in [true, false] {
        let mut args = json!({"sheet":root.id(),"text":different,"x_nm":72*GRID_NM,"y_nm":0,"expected_revision":revision,"dry_run":dry_run});
        let err = source.execute(INSERT, &args).unwrap_err();
        assert!(matches!(&err, CommandError::InvalidParams(reason) if reason.contains("footprint conflicts")), "{err:?}");
        assert!(Arc::ptr_eq(&before, &source.snapshot().unwrap()));
        args["text"] = json!(text);
        source.execute(INSERT, &args).unwrap();
        if dry_run {
            assert!(Arc::ptr_eq(&before, &source.snapshot().unwrap()));
        }
    }
    let docs = crate::persistence::encode_documents(source.snapshot().unwrap()).unwrap();
    let reopened = crate::persistence::decode_documents(&docs).unwrap();
    assert_eq!(reopened.all_symbols().count(), 3);
    assert_eq!(reopened.schematic_packages.definitions[&leaked_fp.key()], leaked_fp);

    // Plain schematic Copy and Paste of R2 (with its `source_path`) remain completely unchanged.
    let copied = source
        .execute(
            crate::clipboard::COPY,
            &json!({"sheet":root.id(),"items":{"symbols":[symbols[1].0],"wires":[]},"expected_revision":source.revision()}),
        )
        .unwrap();
    let clip_text = copied["clipboard"].as_str().unwrap().to_owned();
    let before_count = source.project().unwrap().all_symbols().count();
    apply(&mut source, crate::clipboard::PASTE, json!({"sheet":root.id(),"text":clip_text,"x_nm":48*GRID_NM,"y_nm":0}));
    assert_eq!(source.project().unwrap().all_symbols().count(), before_count + 1);

    assert!(clip_text.contains("/home/alice/private/body.step"));
    assert_eq!(source.project().unwrap().schematic_packages.definitions[&leaked_fp.key()], leaked_fp);

    // The only model on a selected native part variant has no portable reference.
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
    part_source.apply("project.new", &json!({"name":"Variant source path","create_board":false})).unwrap();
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
    let mut part_project = Project::clone(&part_source.snapshot().unwrap());
    let comp_id = *part_project.components.keys().next().unwrap();
    let part_comp = Arc::make_mut(&mut part_project.components).get_mut(&comp_id).unwrap();
    let selection = part_comp.part.as_mut().unwrap();
    selection.package = None;
    let resolved_mut = Arc::make_mut(&mut selection.resolved);
    let variant = resolved_mut.footprints.get_mut("0603").unwrap();
    let mut updated_fp = (**variant).clone();
    updated_fp.format = crate::board::definition::USER_ARTWORK_FORMAT.into();
    updated_fp.imported_body_models = vec![BodyModel {
        asset: None,
        source_path: Some("/home/alice/private/variant.step".into()),
        offset: None,
        rotation_mdeg: None,
        scale_ppm: None,
        opacity_ppm: None,
        visible: None,
    }];
    *variant = Arc::new(updated_fp);
    Arc::make_mut(&mut part_project.schematic_packages).remove_component(comp_id);
    assert!(crate::persistence::encode_documents(Arc::new(part_project.clone())).is_ok());
    part_source.open_snapshot(Arc::new(part_project));

    let sheet = part_source.project().unwrap().sheet_target();
    let text = saved_block(&mut part_source, sheet);
    reject_missing_packaged_step(&text);
    assert!(!text.contains("source_path") && !text.contains("/home/alice"));
    let (_, _, _, CapturedBlock { fragment, .. }) = BlockDocument::decode(&text).unwrap();
    let part = fragment.project.components[&comp_id].part.as_ref().unwrap();
    assert!(part.resolved.footprints["0603"].imported_body_models.is_empty());
    let original = part_source.project().unwrap().components[&comp_id].part.as_ref().unwrap();
    assert_eq!(original.resolved.footprints["0603"].imported_body_models[0].source_path.as_deref(), Some("/home/alice/private/variant.step"));
    let expected = original.resolved.footprints["0603"].clone();
    for dry_run in [true, false] {
        let args = json!({"sheet":sheet.id(),"text":text,"x_nm":0,"y_nm":0,"expected_revision":part_source.revision(),"dry_run":dry_run});
        part_source.execute(INSERT, &args).unwrap();
    }
    let docs = crate::persistence::encode_documents(part_source.snapshot().unwrap()).unwrap();
    let reopened = crate::persistence::decode_documents(&docs).unwrap();
    assert_eq!(reopened.components.len(), 2);
    for component in reopened.components.values() {
        assert_eq!(component.part.as_ref().unwrap().resolved.footprints["0603"], expected);
    }
}
