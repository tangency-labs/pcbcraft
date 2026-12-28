//! Folding schematic Net Inspector rows of a detached window over live MCP (#61).
use super::*;

/// Each window's Net Inspector keeps its own folds. With the card open in both windows,
/// `window.set_net_inspector_row` addressed to the detached window folds the net in that
/// window's card, `inspect_editor` reports each window's own rows, and the main window's row
/// stays open. The shared document stays as it was. A window whose card is closed and a window
/// that has closed are refused.
#[test]
fn detached_net_inspector_row_command_folds_only_the_addressed_window() {
    let (mut h, peer) = multi_window();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm": 20_000_000, "y_nm": 0, "expected_revision": revision}));
    let symbols: Vec<Value> =
        h.state().session.inspect()["project"]["schematic"]["symbols"].as_array().unwrap().iter().map(|symbol| symbol["id"].clone()).collect();
    let revision = h.state().session.revision();
    let wire = json!({"from": {"symbol": symbols[0], "terminal": "2"}, "to": {"symbol": symbols[1], "terminal": "1"}, "expected_revision": revision});
    h.state_mut().run(pcbcraft_engine::CONNECT_PINS, &wire);
    h.run();
    detach(&mut h);
    let ctx = h.ctx.clone();
    let before = h.state().session.snapshot().unwrap();
    let rows = |h: &Harness<'_, PcbApp>, window: u64| {
        let inspected = crate::window_commands::inspect_editor(h.state());
        inspected["windows"].as_array().unwrap().iter().find(|entry| entry["id"] == window).unwrap()["net_inspector_rows"].clone()
    };
    let labelled = |label: &str| peer.borrow().nodes.values().any(|node| node.label() == Some(label));
    for window in [0, 1] {
        h.state_mut().run_window_command(&ctx, "window.set_panel", &json!({"window":window,"panel":"nets","open":true})).unwrap();
    }
    h.run();
    let listed = rows(&h, 1);
    assert_eq!(listed.as_array().map(Vec::len), Some(1), "the detached card lists the wired net: {listed}");
    let net = listed[0]["net"].as_str().unwrap().to_owned();
    let open = json!([{"section":"connected","net":net,"open":true,"folded":false}]);
    assert_eq!((listed, rows(&h, 0)), (open.clone(), open.clone()), "both cards show the net open");
    assert!(labelled(&format!("Collapse {net}")));
    assert!(h.query_all_by_label(&format!("Collapse {net}")).next().is_some(), "the main card shows the net open");

    let fold = json!({"window":1,"section":"connected","net":net,"open":false});
    h.state_mut().run_window_command(&ctx, "window.set_net_inspector_row", &fold).unwrap();
    h.run();
    assert!(labelled(&format!("Expand {net}")), "the detached card shows the net folded");
    assert_eq!(rows(&h, 1), json!([{"section":"connected","net":net,"open":false,"folded":true}]), "its window reports the fold");
    assert_eq!(rows(&h, 0), open, "the main window's row stays open");
    assert!(h.query_all_by_label(&format!("Collapse {net}")).next().is_some(), "the main card still shows the net open");

    h.state_mut().run_window_command(&ctx, "window.set_panel", &json!({"window":0,"panel":"nets","open":false})).unwrap();
    h.run();
    let main = json!({"window":0,"section":"connected","net":net,"open":false});
    let refused = h.state_mut().run_window_command(&ctx, "window.set_net_inspector_row", &main).unwrap_err();
    assert!(refused.contains("Open the Net Inspector"), "{refused}");
    assert_eq!(rows(&h, 0), json!([]), "a closed card shows no rows");
    h.state_mut().run_window_command(&ctx, "window.close", &json!({"window":1})).unwrap();
    h.run();
    let refused = h.state_mut().run_window_command(&ctx, "window.set_net_inspector_row", &fold).unwrap_err();
    assert!(refused.contains("There is no open window 1"), "{refused}");
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// The Net Inspector rows of all windows share one byte budget, and a reply that still does not
/// fit its frame gives its rows up. With the card open in two windows that each show one net:
/// bytes for one row list the first window's row and count the second window's as omitted;
/// bytes for none count both; a reply that fits keeps its rows; a reply that does not fit, which
/// carries no counterpart report, lists no rows and counts each window's row as omitted, with
/// everything else in the reply kept. A reply without rows or reports is not measured.
#[test]
fn net_inspector_rows_of_all_windows_share_one_budget_and_leave_a_reply_that_does_not_fit() {
    let (mut h, _peer) = multi_window();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm": 20_000_000, "y_nm": 0, "expected_revision": revision}));
    let symbols: Vec<Value> =
        h.state().session.inspect()["project"]["schematic"]["symbols"].as_array().unwrap().iter().map(|symbol| symbol["id"].clone()).collect();
    let revision = h.state().session.revision();
    let wire = json!({"from": {"symbol": symbols[0], "terminal": "2"}, "to": {"symbol": symbols[1], "terminal": "1"}, "expected_revision": revision});
    h.state_mut().run(pcbcraft_engine::CONNECT_PINS, &wire);
    h.run();
    detach(&mut h);
    let ctx = h.ctx.clone();
    for window in [0, 1] {
        h.state_mut().run_window_command(&ctx, "window.set_panel", &json!({"window":window,"panel":"nets","open":true})).unwrap();
    }
    h.run();
    let whole = crate::window_commands::inspect_editor(h.state());
    let rows = |reply: &Value| -> Vec<(Value, Value)> {
        reply["windows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|window| (window["net_inspector_rows"].clone(), window["net_inspector_rows_omitted"].clone()))
            .collect()
    };
    let row = whole["windows"][0]["net_inspector_rows"][0].clone();
    assert_eq!(rows(&whole), [(json!([row]), json!(0)), (json!([row]), json!(0))], "both windows list the wired net");
    assert!(
        whole["views"].as_array().unwrap().iter().all(|view| view["inspection_counterparts"].is_null()),
        "the reply carries no counterpart report"
    );

    let bytes = row.to_string().len() + 1;
    let listed = |budget| crate::window_commands::net_inspector_rows(h.state(), budget);
    assert_eq!(listed(2 * bytes), [(vec![row.clone()], 0), (vec![row.clone()], 0)]);
    assert_eq!(listed(2 * bytes - 1), [(vec![row.clone()], 0), (Vec::new(), 1)], "the second window lists from the bytes the first left");
    assert_eq!(listed(bytes - 1), [(Vec::new(), 1), (Vec::new(), 1)]);

    let size = serde_json::to_vec(&whole).unwrap().len();
    let within = |limit: usize| move |reply: &Value| serde_json::to_vec(reply).unwrap().len() <= limit;
    let mut reply = whole.clone();
    crate::window_commands::fit_optional_detail(&mut reply, within(size));
    assert_eq!(reply, whole, "a reply that fits keeps its rows");
    crate::window_commands::fit_optional_detail(&mut reply, within(size - 1));
    assert_eq!(rows(&reply), [(json!([]), json!(1)), (json!([]), json!(1))], "a reply that does not fit lists no rows and counts them");
    let mut rest = whole.clone();
    for window in rest["windows"].as_array_mut().unwrap() {
        window["net_inspector_rows"] = json!([]);
        window["net_inspector_rows_omitted"] = json!(1);
    }
    assert_eq!(reply, rest, "everything else in the reply stays");
    let without = reply.clone();
    crate::window_commands::fit_optional_detail(&mut reply, |_| false);
    assert_eq!(reply, without, "a reply without rows or reports is not measured");
}
