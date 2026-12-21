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

/// Confirmed buried edge-coupled stripline sections yield matching forward, inverse_gap and
/// refusal reports across direct, headless and live MCP without mutating state, while
/// edge_coupled_microstrip remains explicitly unsupported until follow-up work builds on #1235.
#[test]
fn edge_coupled_stripline_matches_direct_headless_and_live_and_microstrip_stays_unsupported() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Coupled stripline","create_board":true})).unwrap();
    session.apply("project.rename", &json!({"name":"Coupled stripline redo"})).unwrap();
    session.apply("edit.undo", &Value::Null).unwrap();
    let before = session.inspect();
    assert_eq!(before["can_undo"], true);
    assert_eq!(before["can_redo"], true);
    let snapshot = session.snapshot().unwrap();
    let mut headless = Server::new(Box::new(Headless::with_scope(SessionScope::ReadOnly, Some(snapshot.clone()))));
    let headless_before = body(&call(&mut headless, "inspect_project", json!({})));
    let mut live = OpenEditor(session);

    let section = json!({
        "topology": "edge_coupled_stripline",
        "signal_copper_thickness_nm": 17_500,
        "dk_millionths": 4_300_000,
        "reference_spans": [
            {"side": "front", "dielectric_thickness_nm": 250_000},
            {"side": "back", "dielectric_thickness_nm": 250_000}
        ]
    });

    let forward_params = json!({"mode": "forward", "width_nm": 225_000, "gap_nm": 120_000, "cross_section": section});
    let expected_forward = live.0.execute(CALCULATE_IMPEDANCE, &forward_params).unwrap();
    assert_eq!(expected_forward["impedance"]["status"], "estimated");
    assert_eq!(expected_forward["impedance"]["label"], UNVERIFIED_LABEL);
    assert_eq!(expected_forward["impedance"]["method"]["name"], "cohn-coupled-stripline");
    let odd = expected_forward["impedance"]["estimate"]["odd_ohms"].as_f64().unwrap();
    let even = expected_forward["impedance"]["estimate"]["even_ohms"].as_f64().unwrap();
    let zdiff = expected_forward["impedance"]["estimate"]["zdiff_ohms"].as_f64().unwrap();
    assert!(even > odd && odd > 0.0);
    assert!((zdiff / (2.0 * odd) - 1.0).abs() < 1e-14);

    let target = (zdiff * 1000.0).round() as u64;
    let inverse_params = json!({"mode": "inverse_gap", "width_nm": 225_000, "target_zdiff_milliohm": target, "cross_section": section});
    let refused_params = json!({"mode": "inverse_gap", "width_nm": 225_000, "target_zdiff_milliohm": 1, "cross_section": section});
    let microstrip_params = json!({
        "mode": "forward",
        "width_nm": 150_000,
        "gap_nm": 180_000,
        "cross_section": {
            "topology": "edge_coupled_microstrip",
            "signal_copper_thickness_nm": 35_000,
            "dk_millionths": 4_200_000,
            "reference_spans": [{"side": "back", "dielectric_thickness_nm": 200_000}],
            "cover": "uncoated"
        }
    });

    for (params, expected_status, expect_estimate) in [
        (forward_params, "estimated", true),
        (inverse_params, "estimated", true),
        (refused_params, "unsupported", false),
        (microstrip_params, "unsupported", false),
    ] {
        let expected = live.0.execute(CALCULATE_IMPEDANCE, &params).unwrap();
        assert_eq!(expected["impedance"]["status"], expected_status, "{params}");
        assert_eq!(expected["impedance"].get("estimate").is_some(), expect_estimate, "{params}");
        let call_params = json!({"command": CALCULATE_IMPEDANCE, "params": params, "inspect": false});
        // Headless opened the snapshot in a fresh session, without the live rename/undo history.
        let mut headless_expected = expected.clone();
        headless_expected["revision"] = headless_before["revision"].clone();
        let reply = call(&mut headless, "execute", call_params.clone());
        assert_ne!(reply["isError"], true, "{reply}");
        // Compare after the same JSON float round trip as the MCP text response.
        assert_eq!(body(&reply), serde_json::from_str::<Value>(&headless_expected.to_string()).unwrap());
        assert_eq!(call_editor(&mut live, &json!({"method": "engine.execute", "params": call_params})).unwrap(), expected);
        assert!(std::sync::Arc::ptr_eq(&snapshot, &live.0.snapshot().unwrap()));
        assert_eq!(live.0.inspect(), before);
        assert_eq!(body(&call(&mut headless, "inspect_project", json!({}))), headless_before);
    }
}
