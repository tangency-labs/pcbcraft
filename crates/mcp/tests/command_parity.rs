//! Exercise the same placement height request on both MCP dispatchers.
#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::unwrap_used, clippy::panic)]

use pcbcraft_engine::Session;
use pcbcraft_mcp::{
    Backend, Failure, Headless,
    live::{Editor, call_editor},
};
use serde_json::{Value, json};

struct TestEditor(Session);

impl Editor for TestEditor {
    fn session(&mut self) -> &mut Session {
        &mut self.0
    }
    fn refusal(&self, _: &str) -> Option<String> {
        None
    }
    fn window_commands(&self) -> Vec<Value> {
        Vec::new()
    }
    fn inspect(&self) -> Value {
        panic!("height checks do not inspect the window")
    }
    fn run_window_command(&mut self, _: &str, _: &Value) -> Result<(), Failure> {
        panic!("height checks are project commands")
    }
}

#[test]
fn height_check_matches_in_live_and_headless_sessions() {
    let mut fixture = Session::default();
    fixture.apply("project.new", &json!({"create_board":true})).unwrap();
    let project = fixture.snapshot().unwrap();
    let mut live = TestEditor(Session::default());
    live.0.open_snapshot(project.clone());
    let mut headless = Headless::with_project(project);
    let params = json!({"command":"pcb.check_heights","params":{"max_nm":2_000_000,"heights":{}},"inspect":false});
    let report = call_editor(&mut live, &json!({"method":"engine.execute","params":params})).unwrap();
    assert_eq!(report["height_check"]["rows"], json!([]));
    assert_eq!(report, headless.call("engine.execute", params).unwrap());
}
