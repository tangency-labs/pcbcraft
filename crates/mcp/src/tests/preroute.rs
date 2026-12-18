//! MCP parity tests for read-only `pcb.preroute_check` (headless and live editor).

use pcbcraft_engine::{INITIALIZE_BOARD_SETUP, Session, SessionScope, board::preroute::PREROUTE_CHECK};
use serde_json::{Value, json};

use super::{body, call};
use crate::{
    Headless, Server,
    live::{Editor, call_editor},
};

struct OpenEditor(Session);

impl Editor for OpenEditor {
    fn session(&mut self) -> &mut Session {
        &mut self.0
    }
    fn refusal(&self, _command: &str) -> Option<String> {
        None
    }
    fn window_commands(&self) -> Vec<Value> {
        vec![]
    }
    fn inspect(&self) -> Value {
        json!({})
    }
    fn run_window_command(&mut self, _id: &str, _params: &Value) -> Result<(), crate::Failure> {
        Err("not a window command".into())
    }
}

/// Headless read-only MCP and live editor MCP expose identical `pcb.preroute_check` reports
/// without modifying revision or undo history.
#[test]
fn headless_and_live_mcp_expose_matching_preroute_check() {
    let mut editor = Session::default();
    editor.apply("project.new", &json!({"name":"MCP preroute","create_board":true})).unwrap();
    editor.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":editor.revision()})).unwrap();
    let board = editor.project().unwrap().board_target().unwrap().board;
    let params = json!({"board": board});

    let snapshot = editor.snapshot().unwrap();
    let mut direct = Session::with_scope(SessionScope::ReadOnly);
    direct.open_snapshot(snapshot.clone());
    let expected = direct.execute(PREROUTE_CHECK, &params).unwrap();

    let mut headless = Server::new(Box::new(Headless::with_scope(SessionScope::ReadOnly, Some(snapshot.clone()))));
    let before = body(&call(&mut headless, "inspect_project", json!({})));
    let result = call(&mut headless, "execute", json!({"command": PREROUTE_CHECK, "params": params, "inspect": false}));
    assert_ne!(result["isError"], true, "{result}");
    let headless_reply = body(&result);
    assert_eq!(headless_reply, expected);
    let omitted = call(&mut headless, "execute", json!({"command": PREROUTE_CHECK, "inspect": false}));
    assert_eq!(body(&omitted), expected);
    assert_eq!(headless_reply["preroute_check"]["counts"], json!({"error": 1, "warning": 0, "info": 0, "total": 1}));
    assert_eq!(headless_reply["preroute_check"]["findings"][0]["rule_id"], "board.no_outline");
    assert_eq!(body(&call(&mut headless, "inspect_project", json!({}))), before);

    let mut live_session = Session::default();
    live_session.open_snapshot(snapshot);
    let mut live = OpenEditor(live_session);
    let live_reply = call_editor(
        &mut live,
        &json!({
            "method": "engine.execute",
            "params": {"command": PREROUTE_CHECK, "params": params, "inspect": false}
        }),
    )
    .unwrap();
    assert_eq!(live_reply, expected);
}
