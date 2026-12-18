//! MCP parity tests for read-only `pcb.census` (headless and live editor).

use pcbcraft_engine::{
    ADD_TRACKS, ADD_VIA, INITIALIZE_BOARD_SETUP, SET_COPPER_LOCKED, Session, SessionScope,
    board::{census::CENSUS, setup::LayerPurpose, track::DEFAULT_WIDTH_NM},
};
use serde_json::{Value, json};

use super::{body, call};
use crate::{
    Headless, Server,
    live::{Editor, call_editor},
};

/// Minimal live-editor adapter backed by an in-memory session for MCP parity checks.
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

/// Read-only headless MCP and live editor MCP expose the same board census as direct engine
/// execution without modifying the project or revision.
#[test]
fn headless_and_live_mcp_expose_matching_board_census() {
    let mut editor = Session::default();
    editor.apply("project.new", &json!({"name":"MCP census","create_board":true})).unwrap();
    editor.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":editor.revision()})).unwrap();
    let target = editor.project().unwrap().board_target().unwrap();
    let front =
        editor.project().unwrap().board_view(target).unwrap().layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Copper).unwrap().id;
    editor
        .apply(
            ADD_TRACKS,
            &json!({
                "board": target.board,
                "layer": front,
                "width_nm": DEFAULT_WIDTH_NM,
                "points": [{"x_nm": 0, "y_nm": 0}, {"x_nm": 5_000_000, "y_nm": 0}],
                "expected_revision": editor.revision(),
            }),
        )
        .unwrap();
    editor
        .apply(
            ADD_VIA,
            &json!({
                "board": target.board,
                "at": {"x_nm": 5_000_000, "y_nm": 0},
                "via_diameter_nm": 600_000,
                "via_drill_nm": 300_000,
                "expected_revision": editor.revision(),
            }),
        )
        .unwrap();
    let track_id = editor.project().unwrap().board_view(target).unwrap().tracks()[0].id;
    editor
        .apply(SET_COPPER_LOCKED, &json!({"board": target.board, "tracks": [track_id], "locked": true, "expected_revision": editor.revision()}))
        .unwrap();

    let snapshot = editor.snapshot().unwrap();
    let mut direct = Session::with_scope(SessionScope::ReadOnly);
    direct.open_snapshot(snapshot.clone());
    let expected = direct.execute(CENSUS, &json!({"board": target.board})).unwrap();

    let mut headless = Server::new(Box::new(Headless::with_scope(SessionScope::ReadOnly, Some(snapshot.clone()))));
    let before = body(&call(&mut headless, "inspect_project", json!({})));
    let result = call(&mut headless, "execute", json!({"command": CENSUS, "params": {"board": target.board}, "inspect": false}));
    assert_ne!(result["isError"], true, "{result}");
    let headless_reply = body(&result);
    assert_eq!(headless_reply, expected);
    assert_eq!(headless_reply["census"]["by_kind"], json!({"footprints": 0, "pads": 0, "tracks": 1, "vias": 1, "drawings": 0, "zones": 0}));
    assert_eq!(headless_reply["census"]["locked"], json!({"footprints": 0, "tracks": 1, "vias": 0, "total": 1}));
    assert_eq!(headless_reply["census"]["by_net"], json!({}));
    assert_eq!(headless_reply["census"]["unresolved"], json!({"pads": 0, "tracks": 1, "vias": 1, "zones": 0}));
    assert_eq!(body(&call(&mut headless, "inspect_project", json!({}))), before);

    let mut live_session = Session::default();
    live_session.open_snapshot(snapshot);
    let mut live = OpenEditor(live_session);
    let live_reply = call_editor(
        &mut live,
        &json!({
            "method": "engine.execute",
            "params": {"command": CENSUS, "params": {"board": target.board}, "inspect": false}
        }),
    )
    .unwrap();
    assert_eq!(live_reply, expected);
}
