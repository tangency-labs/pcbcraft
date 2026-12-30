use super::*;
use crate::{
    Backend,
    live::{Editor, call_editor},
};
use pcbcraft_engine::{
    board::{
        arc::{SET_ARCS, TRANSFORM_ARCS},
        setup::LayerPurpose,
    },
    persistence::encode_documents,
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

/// Identical UUIDs and revision produce byte-identical authored copper through both adapters.
#[test]
fn circular_arc_diffs_and_native_bytes_match_live_and_headless() {
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    setup.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":setup.revision()})).unwrap();
    let board = setup.project().unwrap().board_target().unwrap();
    let layer = setup.project().unwrap().board_view(board).unwrap().layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper).unwrap().id;
    let snapshot = setup.snapshot().unwrap();
    let mut headless = Headless::with_project(snapshot.clone());
    let mut live = Session::default();
    live.open_snapshot(snapshot.clone());
    let mut editor = OpenEditor(live);
    let mut params = json!({"board":board.board,"expected_revision":editor.0.revision(),"dry_run":true,"arcs":[{
        "id":"00000000-0000-0000-0000-000000000001","layer":layer,"width_nm":250000,
        "center":{"x_nm":0,"y_nm":0},"start":{"x_nm":5000000,"y_nm":0},"end":{"x_nm":0,"y_nm":5000000},"direction":"clockwise"}]});
    let version = pcbcraft_engine::command_api::COMMAND_API_VERSION;
    let mismatch = json!({"command":SET_ARCS,"version":version+1,"params":params,"inspect":false});
    let headless_error = headless.call("engine.execute", mismatch.clone()).unwrap_err();
    let live_error = call_editor(&mut editor, &json!({"method":"engine.execute","params":mismatch})).unwrap_err();
    assert_eq!(headless_error, live_error);
    assert_eq!(live_error.code(), "version_mismatch");
    assert_eq!(encode_documents(editor.0.snapshot().unwrap()).unwrap(), encode_documents(snapshot.clone()).unwrap());
    for dry_run in [true, false] {
        params["dry_run"] = json!(dry_run);
        let payload = json!({"command":SET_ARCS,"version":version,"inspect":false,"params":params});
        let h = headless.call("engine.execute", payload.clone()).unwrap();
        let l = call_editor(&mut editor, &json!({"method":"engine.execute","params":payload})).unwrap();
        assert_eq!(h, l);
        assert_eq!(h["arc_tracks"]["after"], params["arcs"]);
        if dry_run {
            assert_eq!(encode_documents(editor.0.snapshot().unwrap()).unwrap(), encode_documents(snapshot.clone()).unwrap());
        }
    }
    let h = headless.call("project.inspect", json!({})).unwrap();
    assert_eq!(h, editor.0.inspect());
    // Inspection adds the resolved net to each exact record; this arc touches no copper.
    let mut inspected = h["project"]["boards"][0]["arcs"].clone();
    for arc in inspected.as_array_mut().unwrap() {
        let arc = arc.as_object_mut().unwrap();
        assert_eq!(
            (&arc["net"], &arc["net_id"], &arc["net_status"], &arc["connected_to_pad"]),
            (&Value::Null, &Value::Null, &json!("none"), &json!(false))
        );
        for derived in ["net", "net_id", "net_status", "connected_to_pad"] {
            arc.remove(derived);
        }
    }
    assert_eq!(inspected, params["arcs"]);
    let mut replay = Session::default();
    replay.open_snapshot(snapshot);
    replay.apply(SET_ARCS, &params).unwrap();
    assert_eq!(encode_documents(replay.snapshot().unwrap()).unwrap(), encode_documents(editor.0.snapshot().unwrap()).unwrap());

    // Transforming the arc through MCP matches live and headless Session::apply byte-for-byte.
    let transform_snapshot = editor.0.snapshot().unwrap();
    let mut transform_params = json!({
        "board": board.board,
        "expected_revision": editor.0.revision(),
        "arcs": ["00000000-0000-0000-0000-000000000001"],
        "anchor": {"x_nm": 1000000, "y_nm": -500000},
        "rotation": 90,
        "mirror": "horizontal",
        "dry_run": true
    });
    for dry_run in [true, false] {
        transform_params["dry_run"] = json!(dry_run);
        let payload = json!({"command": TRANSFORM_ARCS, "version": version, "inspect": false, "params": transform_params});
        let h = headless.call("engine.execute", payload.clone()).unwrap();
        let l = call_editor(&mut editor, &json!({"method": "engine.execute", "params": payload})).unwrap();
        assert_eq!(h, l);
        assert_eq!(h["arc_tracks"]["after"][0]["direction"], "counterclockwise");
        if dry_run {
            assert_eq!(encode_documents(editor.0.snapshot().unwrap()).unwrap(), encode_documents(transform_snapshot.clone()).unwrap());
        }
    }
    let mut replay_transform = Session::default();
    replay_transform.open_snapshot(transform_snapshot);
    transform_params["expected_revision"] = json!(replay_transform.revision());
    replay_transform.apply(TRANSFORM_ARCS, &transform_params).unwrap();
    assert_eq!(encode_documents(replay_transform.snapshot().unwrap()).unwrap(), encode_documents(editor.0.snapshot().unwrap()).unwrap());
}

/// Both numeric and circular-guide radius routes return the same structured blocked refusal
/// on headless and live MCP when the centerline radius is below half the track width.
#[test]
fn radius_route_blocked_radius_matches_live_and_headless() {
    use pcbcraft_engine::board::circular_guide::{ROUTE_GUIDE, circles};
    use pcbcraft_engine::board::drawing::ADD_DRAWING;
    use pcbcraft_engine::board::radius_route::ROUTE_RADIUS;
    let mut setup = Session::default();
    setup.apply("project.new", &json!({"create_board":true})).unwrap();
    setup.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":setup.revision()})).unwrap();
    let board = setup.project().unwrap().board_target().unwrap();
    let view = setup.project().unwrap().board_view(board).unwrap();
    let copper = view.layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper).unwrap().id;
    let silk = view.layers().into_iter().find(|l| l.purpose == LayerPurpose::Silkscreen).unwrap().id;
    setup
        .apply(
            ADD_DRAWING,
            &json!({
                "board": board.board,
                "layer": silk,
                "closed": true,
                "stroke_nm": 100_000,
                "points": [{"x_nm": 7_000_000, "y_nm": 10_000_000}, {"x_nm": 13_000_000, "y_nm": 10_000_000}],
                "arcs": [
                    {"edge": 0, "center": {"x_nm": 10_000_000, "y_nm": 10_000_000}, "direction": "clockwise"},
                    {"edge": 1, "center": {"x_nm": 10_000_000, "y_nm": 10_000_000}, "direction": "clockwise"}
                ],
                "expected_revision": setup.revision()
            }),
        )
        .unwrap();
    let guide = circles(setup.project().unwrap().board_view(board).unwrap()).remove(0);
    let snapshot = setup.snapshot().unwrap();
    let expected_bytes = encode_documents(snapshot.clone()).unwrap();
    let mut headless = Headless::with_project(snapshot.clone());
    let mut live = Session::default();
    live.open_snapshot(snapshot);
    let mut editor = OpenEditor(live);
    let version = pcbcraft_engine::command_api::COMMAND_API_VERSION;
    let rev = editor.0.revision();
    let cases = [
        (
            ROUTE_RADIUS,
            json!({
                "board": board.board,
                "expected_revision": rev,
                "layer": copper,
                "start": {"x_nm": 10_000_000, "y_nm": 10_000_000},
                "tangent": {"x_nm": 11_000_000, "y_nm": 10_000_000},
                "toward": {"x_nm": 12_000_000, "y_nm": 12_000_000},
                "radius_nm": 150_000,
                "width_nm": 400_000,
            }),
        ),
        (
            ROUTE_GUIDE,
            json!({
                "board": board.board,
                "expected_revision": rev,
                "guide": guide.address,
                "layer": copper,
                "from": {"x_nm": 20_000_000, "y_nm": 10_000_000},
                "to": {"x_nm": 20_000_000, "y_nm": 20_000_000},
                "clearance_nm": 2_650_000,
                "width_nm": 400_000,
                "inside": true,
            }),
        ),
    ];
    for (command, mut params) in cases {
        for dry_run in [true, false] {
            params["dry_run"] = json!(dry_run);
            let payload = json!({"command": command, "version": version, "inspect": false, "params": params});
            let h = headless.call("engine.execute", payload.clone()).unwrap_err();
            let l = call_editor(&mut editor, &json!({"method": "engine.execute", "params": payload})).unwrap_err();
            assert_eq!(h, l);
            assert_eq!(h.code(), "invalid_params");
            assert!(h.message().contains("blocked"), "{}", h.message());
            assert!(h.message().contains("400000"), "{}", h.message());
            assert!(h.message().contains("150000"), "{}", h.message());
            assert_eq!(
                h.details(),
                &json!({
                    "reason": "radius_too_small",
                    "width_nm": 400_000,
                    "radius_nm": 150_000,
                    "min_radius_nm": 200_000,
                })
            );
            assert_eq!(editor.0.revision(), rev);
            assert_eq!(encode_documents(editor.0.snapshot().unwrap()).unwrap(), expected_bytes);
        }
    }
}
