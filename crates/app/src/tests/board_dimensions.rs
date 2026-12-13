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

/// While a footprint is moved, its dimension is measured from the pose the canvas shows; Escape
/// brings back the committed value, and the design never changes.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_moved_footprint_carries_its_dimension_with_the_draft() {
    let mut h = super::board_ratsnest::board(true);
    relate(&mut h, "horizontal");
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let position = {
        let project = h.state().session.project().unwrap();
        project.board_view(project.board_target().unwrap()).unwrap().footprints().nth(1).unwrap().position
    };
    let canvas = h.get_by_label("PCB canvas").rect();
    let at = h.state().views.active.camera.screen(position, canvas);
    click_canvas_at(&mut h, at);
    h.key_press(Key::M);
    h.run();
    h.hover_at(at + egui::vec2(120., 0.));
    h.run();
    let shown = h.state().views.active.board.draft.as_ref().expect("the footprint is being moved").position;
    assert_ne!(shown, position);
    let label = format!("({})", pcbcraft_chrome::units::label(shown.x_nm.abs(), h.state().preferences.units));
    assert!(painted_text(&h, &ten_mm(&h, false)).is_empty(), "the committed value is not shown during the move");
    assert_eq!(painted_text(&h, &label).len(), 1, "the dimension shows the moved pose: {label}");
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(painted_text(&h, &ten_mm(&h, false)).len(), 1);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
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

/// The window command changes only the view it addresses, even when another board view is
/// active; each pane then draws by its own switches.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn relation_visibility_changes_only_the_addressed_view() {
    let mut h = super::board_ratsnest::board(true);
    relate(&mut h, "horizontal");
    click(&mut h, "View");
    click(&mut h, "Split editor views");
    {
        let app = h.state_mut();
        for pane in app.views.all_mut().filter(|pane| pane.workspace != Workspace::Board) {
            pane.switch(Workspace::Board, &app.session);
        }
    }
    h.run();
    let panes: Vec<ViewId> = (0..8).map(ViewId).filter(|id| h.query_by_label(&format!("PCB canvas {}", id.0 + 1)).is_some()).collect();
    assert_eq!(panes.len(), 2, "two board panes are painted: {panes:?}");
    let (addressed, active) = (panes[0], panes[1]);
    let ctx = h.ctx.clone();
    h.state_mut().activate_editor(&ctx, active);
    command(&mut h, "view.set_relation_visibility", json!({"view":addressed.0,"dimensions":false})).unwrap();
    h.run();
    assert_eq!(h.state().views.active.id(), active);
    assert!(!h.state().views.view(addressed).unwrap().board.dimensions_visible());
    assert!(h.state().views.view(active).unwrap().board.dimensions_visible());
    let label = ten_mm(&h, false);
    let in_pane = |h: &Harness<'_, PcbApp>, view: ViewId| {
        let canvas = h.get_by_label(&format!("PCB canvas {}", view.0 + 1)).rect();
        h.output()
            .shapes
            .iter()
            .filter(|shape| matches!(&shape.shape, egui::Shape::Text(text) if canvas.contains(text.pos) && text.galley.job.text == label))
            .count()
    };
    assert_eq!((in_pane(&h, addressed), in_pane(&h, active)), (0, 1));
    h.state_mut().activate_editor(&ctx, addressed);
    h.run();
    assert_eq!((in_pane(&h, addressed), in_pane(&h, active)), (0, 1), "activating a pane keeps each pane's switches");
}

/// Make dimension `id` driving at its current value over live MCP.
fn make_driving(h: &mut Harness<'_, PcbApp>, id: &Value) {
    let revision = h.state().session.revision();
    command(h, "pcb.edit_relation", json!({"id":id,"edit":{"driving":true},"expected_revision":revision})).unwrap();
    h.run();
}

/// Each footprint's board position, in board order.
fn positions(h: &Harness<'_, PcbApp>) -> Vec<pcbcraft_engine::schematic::Point> {
    let project = h.state().session.project().unwrap();
    project.board_view(project.board_target().unwrap()).unwrap().footprints().map(|f| f.position).collect()
}

/// Press on the `index`th footprint, drag it by `by` screen points and hold the button. Returns
/// the drop position.
fn hold_footprint_drag(h: &mut Harness<'_, PcbApp>, index: usize, by: egui::Vec2) -> egui::Pos2 {
    let canvas = h.get_by_label("PCB canvas").rect();
    let from = h.state().views.active.camera.screen(positions(h)[index], canvas);
    h.hover_at(from);
    h.run();
    h.drag_at(from);
    h.run();
    h.hover_at(from + by);
    h.run();
    from + by
}

/// Dragging a part on the canvas moves the part a driving dimension ties it to by the same
/// step on both axes, shown before release, in one undo step; the dimension keeps its value.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn dragging_a_dimensioned_part_moves_its_whole_group() {
    let mut h = super::board_ratsnest::board(true);
    let id = relate(&mut h, "horizontal");
    make_driving(&mut h, &id);
    let (before, revision) = (positions(&h), h.state().session.revision());
    let drop = hold_footprint_drag(&mut h, 0, egui::vec2(120., 80.));
    assert!(h.state().views.active.board.movement.active(), "the drag carries the whole group from the start");
    h.drop_at(drop);
    h.run();
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1, "one edit for the whole group");
    let after = positions(&h);
    let step = (after[0].x_nm - before[0].x_nm, after[0].y_nm - before[0].y_nm);
    assert!(step.0 != 0 && step.1 != 0, "the drag moved the part on both axes: {step:?}");
    assert_eq!((after[1].x_nm - before[1].x_nm, after[1].y_nm - before[1].y_nm), step, "the partner moves by the same step");
    assert_eq!(painted_text(&h, &ten_mm(&h, true)).len(), 1, "the dimension keeps its value");
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(positions(&h), before);
}

/// Dragging a part of a group that a dimension holds to the board origin is refused with that
/// dimension named, and nothing moves.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn dragging_a_group_held_to_the_board_origin_is_refused_with_the_dimension_named() {
    let mut h = super::board_ratsnest::board(true);
    let first = {
        let project = h.state().session.project().unwrap();
        project.board_view(project.board_target().unwrap()).unwrap().footprints().next().unwrap().id.clone()
    };
    // The first part leaves the board origin so a dimension from the origin has a length.
    let revision = h.state().session.revision();
    command(&mut h, "pcb.move_items", json!({"items":{"footprints":[first]},"dx_nm":-5_000_000,"dy_nm":0,"expected_revision":revision})).unwrap();
    let id = relate(&mut h, "horizontal");
    make_driving(&mut h, &id);
    let (revision, pick) = (h.state().session.revision(), origin_pick(&mut h, 0));
    let held = command(
        &mut h,
        "pcb.add_relation",
        json!({"relation":{"kind":"horizontal","refs":[{"tag":"board.origin"},pick]},"expected_revision":revision}),
    )
    .unwrap()["id"]
        .clone();
    h.run();
    make_driving(&mut h, &held);
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let drop = hold_footprint_drag(&mut h, 1, egui::vec2(120., 80.));
    assert!(h.state().views.active.board.movement.active(), "the drag takes the whole group");
    h.drop_at(drop);
    h.run();
    let message = h.state().message.clone().unwrap_or_default();
    assert!(message.contains(held.as_str().unwrap()), "the refusal names the dimension: {message}");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes, "nothing moves");
}

/// A part tied to the dragged one but hidden (every back-side layer off) cannot join a canvas
/// group move, so the drag moves the dragged part as a single-part drag does, and the native
/// move keeps the driving dimension by carrying the hidden partner along its axis.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn dragging_a_part_tied_to_a_hidden_part_still_moves() {
    let mut h = super::board_tracks::routable();
    let (second, at) = {
        let project = h.state().session.project().unwrap();
        let footprint = project.board_view(project.board_target().unwrap()).unwrap().footprints().nth(1).unwrap();
        (footprint.id.clone(), footprint.position)
    };
    let revision = h.state().session.revision();
    command(
        &mut h,
        pcbcraft_engine::SET_FOOTPRINT_TRANSFORM,
        json!({"footprint":second,"x_nm":at.x_nm,"y_nm":at.y_nm,"rotation":0,"side":"back","expected_revision":revision}),
    )
    .unwrap();
    h.run();
    let id = relate(&mut h, "horizontal");
    make_driving(&mut h, &id);
    let back: Vec<String> = {
        let project = h.state().session.project().unwrap();
        let setup = project.board_view(project.board_target().unwrap()).unwrap().setup().unwrap();
        setup.layers().iter().filter(|l| l.side == Some(pcbcraft_engine::board::setup::Side::Back)).map(|l| l.id.to_string()).collect()
    };
    h.state_mut().views.active.board.hidden_layers.extend(back);
    h.run();
    let (before, revision) = (positions(&h), h.state().session.revision());
    let drop = hold_footprint_drag(&mut h, 0, egui::vec2(120., 80.));
    h.drop_at(drop);
    h.run();
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1, "the drag is not dropped");
    let after = positions(&h);
    let step = (after[0].x_nm - before[0].x_nm, after[0].y_nm - before[0].y_nm);
    assert!(step.0 != 0 && step.1 != 0, "the drag moved the part on both axes: {step:?}");
    assert_eq!(after[1].x_nm - before[1].x_nm, step.0, "the hidden partner keeps the horizontal dimension");
}

/// With locked placements left out of selection, a drag of a part that a driving dimension ties
/// to a locked part is refused with the locked part named, and nothing moves, so the group never
/// loses its shape; a drag along the free axis is refused too.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn dragging_a_part_tied_to_a_locked_part_is_refused_when_locked_parts_are_not_selectable() {
    let mut h = super::board_ratsnest::board(true);
    let id = relate(&mut h, "horizontal");
    make_driving(&mut h, &id);
    let path = h.state().session.project().unwrap().board_document_path().unwrap();
    let mut documents = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let mut board: Value = serde_json::from_slice(&documents[&path]).unwrap();
    // There is no footprint lock command; seed the native flag on the second placement.
    board["footprints"][1]["locked"] = json!(true);
    let locked = format!("footprint-{}", board["footprints"][1]["id"]);
    documents.insert(path, serde_json::to_vec(&board).unwrap());
    h.state_mut().session.open_snapshot(pcbcraft_engine::persistence::decode_documents(&documents).unwrap());
    h.state_mut().views.active.filters.include_locked = false;
    h.run();
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let drop = hold_footprint_drag(&mut h, 0, egui::vec2(0., 80.));
    h.drop_at(drop);
    h.run();
    let message = h.state().message.clone().unwrap_or_default();
    assert!(message.contains("Locked footprints") && message.contains(&locked), "the refusal names the locked part: {message}");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes, "nothing moves");
}
