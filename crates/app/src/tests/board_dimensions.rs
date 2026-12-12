//! Placement dimensions and relations drawn on the PCB canvas, with per-view Show Dimensions and
//! Show Relations switches shared by the View tab, live MCP and editor inspection.
use super::*;
use pcbcraft_engine::persistence::encode_documents;

/// Run an engine or window command through the live editor dispatcher, as the MCP endpoint does.
fn command(h: &mut Harness<'_, PcbApp>, id: &str, params: Value) -> Result<Value, String> {
    let ctx = h.ctx.clone();
    let answer = pcbcraft_mcp::live::call_editor(
        &mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx },
        &json!({"method":"engine.execute","params":{"command":id,"params":params}}),
    );
    answer.map_err(|error| error.to_string())
}

/// The origin pick of the fixture's `index`th footprint, as the feature catalog offers it.
fn origin_pick(h: &mut Harness<'_, PcbApp>, index: usize) -> Value {
    let id = {
        let project = h.state().session.project().unwrap();
        project.board_view(project.board_target().unwrap()).unwrap().footprints().nth(index).unwrap().id
    };
    let features = command(h, "pcb.feature_catalog", json!({"fp":id})).unwrap();
    features["features"].as_array().unwrap().iter().find(|row| row["reference"]["tag"] == "fp.origin").unwrap()["reference"].clone()
}

/// Add one relation of `kind` from the first footprint's origin to the second's over live MCP.
fn relate(h: &mut Harness<'_, PcbApp>, kind: &str) -> Value {
    let refs = json!([origin_pick(h, 0), origin_pick(h, 1)]);
    let revision = h.state().session.revision();
    let added = command(h, "pcb.add_relation", json!({"relation":{"kind":kind,"refs":refs},"expected_revision":revision})).unwrap();
    h.run();
    added["id"].clone()
}

/// Screen positions of a text label painted on the PCB canvas in the most recent frame.
fn painted_text(h: &Harness<'_, PcbApp>, text: &str) -> Vec<egui::Pos2> {
    let canvas = h.get_by_label("PCB canvas").rect();
    h.output()
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(shape) if canvas.contains(shape.pos) && shape.galley.job.text == text => Some(shape.pos),
            _ => None,
        })
        .collect()
}

/// The fixture's 10 mm distance as the canvas labels it in the app's display unit, plain for a
/// driving dimension and in brackets for a reference one.
fn ten_mm(h: &Harness<'_, PcbApp>, driving: bool) -> String {
    let label = pcbcraft_chrome::units::label(10_000_000, h.state().preferences.units);
    if driving { label } else { format!("({label})") }
}

/// Canvas strokes in the chrome-owned relation look.
fn relation_strokes(h: &Harness<'_, PcbApp>) -> usize {
    let canvas = h.get_by_label("PCB canvas").rect();
    let look = pcbcraft_chrome::board::relation_stroke();
    h.output()
        .shapes
        .iter()
        .filter(|shape| shape.clip_rect == canvas && matches!(&shape.shape, egui::Shape::LineSegment { stroke, .. } if *stroke == look))
        .count()
}

/// Pick a row of the View tab's Display menu.
fn display_menu(h: &mut Harness<'_, PcbApp>, label: &str) {
    click(h, "Display menu");
    click(h, label);
}

/// A reference dimension added over MCP is drawn with its value in brackets; making it driving
/// draws the plain value. The design is not changed by drawing it.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn placement_dimensions_are_drawn_with_driving_and_reference_looks() {
    let mut h = super::board_ratsnest::board(true);
    assert!(painted_text(&h, &ten_mm(&h, false)).is_empty());
    let id = relate(&mut h, "horizontal");
    assert_eq!(painted_text(&h, &ten_mm(&h, false)).len(), 1, "a reference dimension shows its value in brackets");
    let revision = h.state().session.revision();
    command(&mut h, "pcb.edit_relation", json!({"id":id,"edit":{"driving":true},"expected_revision":revision})).unwrap();
    h.run();
    assert_eq!(painted_text(&h, &ten_mm(&h, true)).len(), 1, "a driving dimension shows its plain value");
    assert!(painted_text(&h, &ten_mm(&h, false)).is_empty());
}

/// Show Dimensions and Show Relations are view-local: the Display menu, the live window command
/// and `inspect_editor` share them, a saved view restores them, and the design never changes.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn show_dimensions_and_relations_are_view_local_and_exposed_to_live_control() {
    let mut h = super::board_ratsnest::board(true);
    relate(&mut h, "horizontal");
    relate(&mut h, "align_h");
    let before = h.state().session.inspect();
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    assert_eq!(painted_text(&h, &ten_mm(&h, false)).len(), 1);
    assert!(relation_strokes(&h) > 0, "an alignment relation is drawn");
    click(&mut h, "View");
    display_menu(&mut h, "Show dimensions");
    assert!(painted_text(&h, &ten_mm(&h, false)).is_empty(), "Show dimensions off hides the dimension");
    assert!(relation_strokes(&h) > 0, "relations stay shown");
    display_menu(&mut h, "Show relations");
    assert_eq!(relation_strokes(&h), 0, "Show relations off hides the relation");
    let saved = h.state().views.active.saved_state(&h.state().session).unwrap();
    let mut restored = crate::editor_view::EditorView::from_state(ViewId(99), &saved, &h.state().session);
    restored.sync(&h.state().session);
    assert!(!restored.board.dimensions_visible() && !restored.board.relations_visible());
    let view = h.state().views.active.id().0;
    let inspect = crate::window_commands::inspect_editor(h.state());
    let board = inspect["views"].as_array().unwrap().iter().find(|view| view["workspace"] == "board").unwrap();
    assert_eq!((&board["board"]["dimensions_visible"], &board["board"]["relations_visible"]), (&json!(false), &json!(false)));
    command(&mut h, "view.set_relation_visibility", json!({"view":view,"dimensions":true})).unwrap();
    h.run();
    assert_eq!(painted_text(&h, &ten_mm(&h, false)).len(), 1);
    assert_eq!(relation_strokes(&h), 0, "an omitted switch keeps its state");
    command(&mut h, "view.set_relation_visibility", json!({"view":view,"relations":true})).unwrap();
    h.run();
    assert!(relation_strokes(&h) > 0);
    assert!(command(&mut h, "view.set_relation_visibility", json!({"view":999,"dimensions":false})).is_err());
    assert!(command(&mut h, "view.set_relation_visibility", json!({"view":view})).is_err(), "at least one switch is required");
    assert_eq!(h.state().session.inspect(), before);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
}
