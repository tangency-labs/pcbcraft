use super::*;
use pcbcraft_engine::net_labels;

/// Deleting a net's last label through live MCP shows the same status-bar warning as deleting
/// it in the editor, next to the edit's MCP notice, and an MCP Undo hides it again.
#[test]
fn live_delete_of_the_last_label_warns_in_the_status_bar() {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 800.));
    new_project(&mut h);
    h.state_mut().parts.open = false;
    h.state_mut().browser.open = false;
    h.run();
    for x in [0, 20 * pcbcraft_engine::schematic::GRID_NM] {
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":x,"y_nm":0,"expected_revision":revision}));
    }
    let pins: Vec<_> = h.state().session.project().unwrap().symbols().iter().map(|symbol| symbol.terminals()[0]).collect();
    for pin in &pins {
        let at = h.state().session.project().unwrap().terminal_position(*pin).unwrap();
        let revision = h.state().session.revision();
        h.state_mut().run(net_labels::ADD, &json!({"name":"VIN","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":revision}));
    }
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::CONNECT_PINS, &json!({"from":pins[0].inspect(),"to":pins[1].inspect(),"expected_revision":revision}));
    let labels: Vec<_> = h.state().session.project().unwrap().net_labels().iter().map(|label| label.object_id()).collect();
    assert_eq!(labels.len(), 2);
    let revision = h.state().session.revision();
    h.state_mut().run(net_labels::DELETE, &json!({"id":labels[0],"expected_revision":revision}));
    h.run();
    assert!(h.state().message.is_none());
    assert!(h.query_by_label_contains("no longer has a label").is_none(), "another VIN label remains");

    let (port, token) = connect(&mut h);
    let connection = (port, token.as_str());
    let params = json!({"id":labels[1],"expected_revision":h.state().session.revision()});
    let reply = payload(tool(&mut h, connection, "execute", json!({"command":net_labels::DELETE,"inspect":false,"params":params})));
    assert_eq!(reply["net_names_lost"][0]["net"], "VIN", "{reply}");
    h.run();
    assert!(h.query_by_label_contains("Net VIN no longer has a label or power symbol").is_some());
    h.get_by_label("Delete Net Label through MCP");
    assert!(matches!(h.state().dialog, Dialog::None));

    // Copy and an edit that changes nothing leave the project, and so the warning, as they are.
    let symbol = h.state().session.project().unwrap().symbols()[0].id();
    let ctx = h.ctx.clone();
    h.state_mut().views.active.schematic.selection.symbols.insert(symbol);
    h.state_mut().copy_schematic_clipboard(&ctx, false);
    h.run();
    assert!(h.state().message.is_none());
    assert!(h.query_by_label_contains("Net VIN no longer has a label or power symbol").is_some());

    payload(tool(&mut h, connection, "execute", json!({"command":"edit.undo","inspect":false})));
    h.run();
    assert!(h.query_by_label_contains("no longer has a label").is_none());
}
