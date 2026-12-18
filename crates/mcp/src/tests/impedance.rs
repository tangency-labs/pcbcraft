//! MCP parity tests for read-only `pcb.calculate_impedance` (headless and live editor).

use pcbcraft_engine::{
    INITIALIZE_BOARD_SETUP, Session, SessionScope,
    board::{
        impedance::{CALCULATE_IMPEDANCE, UNREGISTERED_METHOD, UNVERIFIED_LABEL},
        setup::Stratum,
    },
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

/// Headless read-only MCP and live editor MCP return identical unresolved impedance provenance
/// for a stack with missing Dk and leave revision and undo untouched.
#[test]
fn headless_and_live_mcp_expose_matching_impedance_query() {
    let mut editor = Session::default();
    editor.apply("project.new", &json!({"name":"MCP impedance","create_board":true})).unwrap();
    editor.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":editor.revision()})).unwrap();
    let project = editor.project().unwrap();
    let board = project.board_target().unwrap().board;
    let setup = project.board_setup().unwrap();
    let top = match &setup.stackup().strata[0] {
        Stratum::Copper { layer, .. } => *layer,
        _ => panic!("expected top copper stratum"),
    };
    let bottom = match &setup.stackup().strata[2] {
        Stratum::Copper { layer, .. } => *layer,
        _ => panic!("expected bottom copper stratum"),
    };
    let params = json!({
        "board": board,
        "signal_layer": top,
        "reference_layers": [bottom],
        "topology": "surface_microstrip",
        "mode": "forward",
        "width_nm": 300_000,
        "model": "Hammerstad-Jensen 1980",
    });

    let snapshot = editor.snapshot().unwrap();
    let mut direct = Session::with_scope(SessionScope::ReadOnly);
    direct.open_snapshot(snapshot.clone());
    let direct_before = direct.inspect();
    let (direct_rev, direct_root) = (direct.revision(), direct.history_root_revision());
    let expected = direct.execute(CALCULATE_IMPEDANCE, &params).unwrap();
    assert_eq!(direct.inspect(), direct_before);
    assert_eq!((direct.revision(), direct.history_root_revision()), (direct_rev, direct_root));
    assert!(std::sync::Arc::ptr_eq(&snapshot, &direct.snapshot().unwrap()));

    let mut headless = Server::new(Box::new(Headless::with_scope(SessionScope::ReadOnly, Some(snapshot.clone()))));
    let before = body(&call(&mut headless, "inspect_project", json!({})));
    let result = call(&mut headless, "execute", json!({"command": CALCULATE_IMPEDANCE, "params": params, "inspect": false}));
    assert_ne!(result["isError"], true, "{result}");
    let headless_reply = body(&result);
    assert_eq!(headless_reply, expected);
    assert_eq!(headless_reply["impedance"]["board"]["board"], json!(board));
    assert_eq!(headless_reply["impedance"]["status"], "missing_input");
    assert_eq!(headless_reply["impedance"]["unverified"], true);
    assert_eq!(headless_reply["impedance"]["label"], UNVERIFIED_LABEL);
    assert_eq!(headless_reply["impedance"]["method"]["name"], UNREGISTERED_METHOD);
    assert_eq!(headless_reply["impedance"]["requested_model"], "Hammerstad-Jensen 1980");
    assert!(headless_reply["impedance"].get("estimate").is_none());
    assert!(headless_reply["impedance"]["reasons"].as_array().is_some_and(|reasons| !reasons.is_empty()));
    assert_eq!(body(&call(&mut headless, "inspect_project", json!({}))), before);

    let mut live_session = Session::default();
    live_session.open_snapshot(snapshot);
    let mut live = OpenEditor(live_session);
    let live_reply = call_editor(
        &mut live,
        &json!({
            "method": "engine.execute",
            "params": {"command": CALCULATE_IMPEDANCE, "params": params, "inspect": false}
        }),
    )
    .unwrap();
    assert_eq!(live_reply, expected);
}

/// A confirmed buried section needs no board stackup and yields the same number on both MCP paths.
#[test]
fn stripline_estimate_matches_direct_headless_and_live() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Stripline","create_board":true})).unwrap();
    let snapshot = session.snapshot().unwrap();
    let mut headless = Server::new(Box::new(Headless::with_scope(SessionScope::ReadOnly, Some(snapshot.clone()))));
    let mut live_session = Session::default();
    live_session.open_snapshot(snapshot);
    let mut live = OpenEditor(live_session);
    for (topology, height) in [("symmetric_stripline", 150_000), ("asymmetric_stripline", 250_000)] {
        let params = json!({
            "mode":"forward", "width_nm":300_000,
            "cross_section": {
                "topology":topology, "signal_copper_thickness_nm":35_000, "dk_millionths":4_200_000,
                "reference_spans":[{"side":"front","dielectric_thickness_nm":150_000},{"side":"back","dielectric_thickness_nm":height}]
            }
        });
        let expected = live.0.execute(CALCULATE_IMPEDANCE, &params).unwrap();
        assert_eq!(expected["impedance"]["status"], "estimated");
        assert!(expected["impedance"]["estimate"]["z0_ohms"].as_f64().is_some_and(|z| z > 0.0));
        let call_params = json!({"command": CALCULATE_IMPEDANCE, "params": params, "inspect": false});
        assert_eq!(body(&call(&mut headless, "execute", call_params.clone())), expected);
        assert_eq!(call_editor(&mut live, &json!({"method":"engine.execute", "params":call_params})).unwrap(), expected);
    }
}
