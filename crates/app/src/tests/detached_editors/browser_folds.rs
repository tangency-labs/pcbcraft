//! Folding Project Browser rows of a detached window over live MCP (#61).
use super::*;

/// Each window's Browser keeps its own folds. `window.set_browser_node` addressed to the
/// detached window expands the row in that window's tree, `inspect_editor` reports each
/// window's own rows, and the main window's closed Browser and the shared document stay as
/// they were. A window whose Browser is closed and a window that has closed are refused.
#[test]
fn detached_browser_node_command_folds_only_the_addressed_window() {
    let (mut h, peer) = multi_window();
    detach(&mut h);
    let ctx = h.ctx.clone();
    let before = h.state().session.snapshot().unwrap();
    let nodes = |h: &Harness<'_, PcbApp>, window: u64| {
        let inspected = crate::window_commands::inspect_editor(h.state());
        inspected["windows"].as_array().unwrap().iter().find(|entry| entry["id"] == window).unwrap()["browser_nodes"].clone()
    };
    let labelled = |label: &str| peer.borrow().nodes.values().any(|node| node.label() == Some(label));
    let symbols = nodes(&h, 1)
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["node"].as_str().is_some_and(|node| node.starts_with("symbols:"))).cloned())
        .expect("the detached Browser lists its sheet's Symbols row");
    assert_eq!((symbols["open"].clone(), nodes(&h, 0)), (json!(false), json!([])), "the main window's Browser is closed");
    assert!(labelled("Expand Symbols"));

    h.state_mut().run_window_command(&ctx, "window.set_browser_node", &json!({"window":1,"node":symbols["node"],"open":true})).unwrap();
    h.run();
    assert!(labelled("Collapse Symbols"), "the detached tree shows the row expanded");
    assert!(nodes(&h, 1).as_array().unwrap().contains(&json!({"node": symbols["node"], "open": true})), "its window reports the row expanded");
    assert_eq!(nodes(&h, 0), json!([]));
    assert!(!h.state().browser.open, "the main window's Browser stays closed");

    let refused =
        h.state_mut().run_window_command(&ctx, "window.set_browser_node", &json!({"window":0,"node":symbols["node"],"open":true})).unwrap_err();
    assert!(refused.contains("Open the Browser"), "{refused}");
    h.state_mut().run_window_command(&ctx, "window.close", &json!({"window":1})).unwrap();
    h.run();
    let refused =
        h.state_mut().run_window_command(&ctx, "window.set_browser_node", &json!({"window":1,"node":symbols["node"],"open":false})).unwrap_err();
    assert!(refused.contains("There is no open window 1"), "{refused}");
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}
