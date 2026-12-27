//! The Net Inspector search text of a detached window over live MCP (#61).
use super::*;

/// Each window's Net Inspector keeps its own search text. `window.set_net_inspector_query`
/// addressed to the detached window puts the text in that window's field, `inspect_editor`
/// reports each window's own text, and the main window's card and the shared document stay as
/// they were. While Home shows, the command still edits the detached window's text; that
/// window is disabled then, so nobody can type in its field. A window whose card is closed
/// and a window that has closed are refused.
#[test]
fn detached_net_inspector_query_command_edits_only_the_addressed_window() {
    let (mut h, peer) = multi_window();
    detach(&mut h);
    let ctx = h.ctx.clone();
    let before = h.state().session.snapshot().unwrap();
    let query = |h: &Harness<'_, PcbApp>, window: u64| {
        let inspected = crate::window_commands::inspect_editor(h.state());
        inspected["windows"].as_array().unwrap().iter().find(|entry| entry["id"] == window).unwrap()["net_inspector_query"].clone()
    };
    h.state_mut().run_window_command(&ctx, "window.set_panel", &json!({"window":1,"panel":"nets","open":true})).unwrap();
    h.run();
    h.state_mut().run_window_command(&ctx, "window.set_net_inspector_query", &json!({"window":1,"query":"R1"})).unwrap();
    h.run();
    assert!(peer.borrow().nodes.values().any(|node| node.value() == Some("R1")), "the detached field shows the text");
    assert_eq!((query(&h, 1), query(&h, 0)), (json!("R1"), json!("")), "each window reports its own text");
    assert!(!h.state().net_inspector.open, "the main window's Net Inspector stays closed");

    h.state_mut().run_window_command(&ctx, "app.set_home", &json!({"shown":true})).unwrap();
    h.run();
    h.state_mut().run_window_command(&ctx, "window.set_net_inspector_query", &json!({"window":1,"query":"R3"})).unwrap();
    h.run();
    assert_eq!(query(&h, 1), "R3", "Home covers only the main window");
    h.state_mut().run_window_command(&ctx, "app.set_home", &json!({"shown":false})).unwrap();
    h.run();

    let refused = h.state_mut().run_window_command(&ctx, "window.set_net_inspector_query", &json!({"window":0,"query":"R2"})).unwrap_err();
    assert!(refused.contains("Open the Net Inspector"), "{refused}");
    h.state_mut().run_window_command(&ctx, "window.close", &json!({"window":1})).unwrap();
    h.run();
    let refused = h.state_mut().run_window_command(&ctx, "window.set_net_inspector_query", &json!({"window":1,"query":"R2"})).unwrap_err();
    assert!(refused.contains("There is no open window 1"), "{refused}");
    assert_eq!(query(&h, 0), "");
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}
