//! PCB Layout outline dimensions (#763): Properties and direct canvas edits
//! drive `pcb.set_outline_dimension` in one undo step, refusals keep the accepted outline, the
//! canvas shows the selected outline's dimensions, and live clients reach the fields by name.

use super::*;
use pcbcraft_chrome::units::Unit;
use pcbcraft_engine::{ADD_DRAWING, persistence::encode_documents, schematic::Point};

const MM: i64 = 1_000_000;

/// Open PCB Layout with one closed Board Outline drawing, selected, in millimetres.
fn selected_outline<'a>(points: &[(i64, i64)]) -> (Harness<'a, PcbApp>, uuid::Uuid) {
    let mut h = harness();
    h.set_size(egui::vec2(1400.0, 850.0));
    h.state_mut().run("project.new", &json!({"create_board": true}));
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    click(&mut h, "Activate layer Board Outline");
    h.state_mut().preferences.units = Unit::Mm;
    h.state_mut().views.active.camera.set_zoom(1.0);
    h.state_mut().views.active.camera.center_on(Point { x_nm: 20 * MM, y_nm: 15 * MM });
    h.run();
    let layer = h.state().views.active.board.active_layer.clone().unwrap();
    let revision = h.state().session.revision();
    let points: Vec<Value> = points.iter().map(|&(x, y)| json!({"x_nm": x * MM, "y_nm": y * MM})).collect();
    h.state_mut().run(ADD_DRAWING, &json!({"layer": layer, "points": points, "closed": true, "expected_revision": revision}));
    h.run();
    let id = h.state().session.project().unwrap().boards().next().unwrap().drawings()[0].id;
    h.state_mut().views.active.board.drawing.select(Some(id.to_string()));
    h.run();
    (h, id)
}

fn outline(h: &Harness<'_, PcbApp>, id: uuid::Uuid) -> Vec<Point> {
    h.state().session.project().unwrap().boards().next().unwrap().drawings().into_iter().find(|d| d.id == id).unwrap().points
}

fn mm(points: &[(i64, i64)]) -> Vec<Point> {
    points.iter().map(|&(x, y)| Point { x_nm: x * MM, y_nm: y * MM }).collect()
}

/// Focus a labelled length field (which selects its text), type, and confirm with Enter.
fn enter(h: &mut Harness<'_, PcbApp>, label: &str, text: &str) {
    h.get_by_label(label).click();
    h.run();
    h.get_by_label(label).type_text(text);
    h.run();
    h.key_press(Key::Enter);
    h.run();
}

/// Every painted text on screen, to find the canvas dimension labels.
fn painted_text(h: &Harness<'_, PcbApp>) -> Vec<String> {
    h.output()
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        })
        .collect()
}

/// Width moves the right side and keeps the left, height the bottom; each entry is one undo step
/// and Undo restores the exact original bytes.
#[test]
fn width_and_height_fields_drive_the_outline_in_one_undo_step_each() {
    let (mut h, id) = selected_outline(&[(0, 0), (40, 0), (40, 30), (0, 30)]);
    let original = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    assert_eq!(h.get_by_label("Outline width").value().as_deref(), Some("40 mm"));

    enter(&mut h, "Outline width", "45");
    assert_eq!(h.state().message, None);
    assert_eq!(outline(&h, id), mm(&[(0, 0), (45, 0), (45, 30), (0, 30)]));
    assert_eq!(h.state().session.revision(), revision + 1);

    enter(&mut h, "Outline height", "25");
    assert_eq!(outline(&h, id), mm(&[(0, 0), (45, 0), (45, 25), (0, 25)]));
    assert_eq!(h.state().session.revision(), revision + 2);

    h.state_mut().run("edit.undo", &json!({}));
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), original);
}

fn pick(h: &mut Harness<'_, PcbApp>, x: i64, y: i64) {
    let at = h.state().views.active.camera.screen(Point { x_nm: x * MM, y_nm: y * MM }, h.get_by_label("PCB canvas").rect());
    click_canvas_at(h, at);
}

fn type_on_canvas(h: &mut Harness<'_, PcbApp>, label: &str, text: &str) {
    h.get_by_label(&format!("Edit {label}")).click();
    h.run();
    h.get_by_label(label).type_text(text);
    h.run();
}

#[test]
fn edge_and_corner_fields_move_one_corner() {
    let (mut h, id) = selected_outline(&[(0, 0), (40, 0), (40, 30), (0, 30)]);
    let revision = h.state().session.revision();
    pick(&mut h, 40, 15);
    type_on_canvas(&mut h, "Outline edge 1 length", "10 mm + 10 mm");
    assert_eq!(h.state().session.revision(), revision);
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(outline(&h, id), mm(&[(0, 0), (40, 0), (40, 20), (0, 30)]));
    pick(&mut h, 0, 30);
    type_on_canvas(&mut h, "Outline corner 3 X", "5");
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(outline(&h, id), mm(&[(0, 0), (40, 0), (40, 20), (5, 30)]));
    assert_eq!(h.state().session.revision(), revision + 2);
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(outline(&h, id), mm(&[(0, 0), (40, 0), (40, 20), (0, 30)]));
}

#[test]
fn a_self_crossing_value_is_refused_and_keeps_the_outline() {
    let (mut h, id) = selected_outline(&[(0, 0), (40, 0), (40, 30), (0, 30)]);
    let before = outline(&h, id);
    let revision = h.state().session.revision();
    pick(&mut h, 40, 30);
    type_on_canvas(&mut h, "Outline corner 2 X", "-10");
    h.key_press(Key::Enter);
    h.run();
    assert!(painted_text(&h).iter().any(|t| t.contains("cross itself")));
    assert_eq!(outline(&h, id), before);
    assert_eq!(h.state().session.revision(), revision);
}

#[test]
fn canvas_width_draft_can_be_cancelled() {
    let (mut h, id) = selected_outline(&[(0, 0), (40, 0), (40, 30), (0, 30)]);
    let rev = h.state().session.revision();
    h.get_by_label("Edit Outline width").click();
    h.run();
    h.get_by_label("Canvas width").type_text("45");
    h.run();
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(h.state().session.revision(), rev);
    assert_eq!(h.state().views.active.board.drawing.selected, Some(id.to_string()));
    h.get_by_label("Edit Outline width");
}

#[test]
fn canvas_shows_only_the_picked_edge() {
    let (mut h, _) = selected_outline(&[(0, 0), (40, 0), (40, 30), (0, 30)]);
    assert!(h.query_by_label("Edit Outline edge 0 length").is_none());
    pick(&mut h, 20, 0);
    h.get_by_label("Edit Outline edge 0 length");
    assert!(h.query_by_label("Edit Outline edge 1 length").is_none());
    h.state_mut().views.active.board.drawing.select(None);
    h.run();
    assert!(h.query_by_label("Edit Outline width").is_none());
}

/// A concave outline resizes as a single operation, including features on the moving side.
#[test]
fn canvas_width_on_an_l_shape_moves_the_far_side_and_undoes() {
    let original = [(0, 0), (40, 0), (40, 15), (18, 15), (18, 30), (0, 30)];
    let (mut h, id) = selected_outline(&original);
    let revision = h.state().session.revision();
    h.get_by_label("Edit Outline width").click();
    h.run();
    h.get_by_label("Canvas width").type_text("2 in");
    h.run();
    assert_eq!(outline(&h, id), mm(&original));
    h.key_press(Key::Enter);
    h.run();
    let mut expected = mm(&original);
    for p in &mut expected[1..3] {
        p.x_nm = 50_800_000;
    }
    assert_eq!(outline(&h, id), expected);
    assert_eq!(h.state().session.revision(), revision + 1);
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(outline(&h, id), mm(&original));
}

#[test]
fn a_new_revision_discards_the_open_canvas_field() {
    let (mut h, id) = selected_outline(&[(0, 0), (40, 0), (40, 30), (0, 30)]);
    let revision = h.state().session.revision();
    pick(&mut h, 40, 15);
    type_on_canvas(&mut h, "Outline edge 1 length", "25");
    h.state_mut()
        .run(pcbcraft_engine::SET_OUTLINE_DIMENSION, &json!({"drawing":id,"dimension":"width","value_nm":45*MM,"expected_revision":revision}));
    h.run();
    assert!(h.query_by_label("Outline edge 1 length").is_none());
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(outline(&h, id), mm(&[(0, 0), (45, 0), (45, 30), (0, 30)]));
    assert_eq!(h.state().session.revision(), revision + 1);
}

#[test]
fn double_clicking_a_vertex_opens_the_corner_dialog() {
    let (mut h, _) = selected_outline(&[(0, 0), (40, 0), (40, 30), (0, 30)]);
    // Separate the last ribbon click from the double click, then send both within 100 ms.
    let at = h.state().views.active.camera.screen(Point { x_nm: 40 * MM, y_nm: 30 * MM }, h.get_by_label("PCB canvas").rect());
    let start = h.ctx.input(|i| i.time) + 1.;
    h.input_mut().time = Some(start);
    h.event(egui::Event::PointerMoved(at));
    h.step();
    for (index, pressed) in [true, false, true, false].into_iter().enumerate() {
        h.input_mut().time = Some(start + (index + 1) as f64 / 60.);
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        h.step();
    }
    h.run();
    assert!(matches!(h.state().dialog, Dialog::OutlineCorners(_)));
}

/// The chamfered outline from the #763 screenshot, in millimetres.
const CHAMFERED: [(i64, i64); 5] = [(-23, -17), (23, -17), (23, 13), (19, 17), (-23, 17)];

/// Overall width and height sit beyond every edge label on their side at any zoom and either
/// horizontal direction, so their chips never cover an edge label and their dimension lines never
/// cross one. The left edge label used to sit at the height dimension's offset and hide it.
#[test]
fn overall_dimensions_stay_clear_of_edge_labels() {
    use crate::board_outline_dimensions::layout;
    let points = mm(&CHAMFERED);
    // Roughly the small UI font: 7 px a character plus chip padding.
    let measure = |text: &str| egui::vec2(7.0 * text.chars().count() as f32 + 8.0, 18.0);
    // The screenshot showed 10 to 12.5 px per millimetre; also try closer in and mirrored x.
    for (px_per_mm, mirror) in [(10.0_f32, 1.0_f32), (12.5, 1.0), (40.0, 1.0), (12.5, -1.0), (120.0, -1.0)] {
        let to_screen = |p: Point| egui::pos2(400.0 + mirror * p.x_nm as f32 / MM as f32 * px_per_mm, 300.0 + p.y_nm as f32 / MM as f32 * px_per_mm);
        for index in 0..points.len() {
            let placed = layout(&points, Some(index), Unit::Mm, to_screen, measure);
            let case = format!("{px_per_mm} px/mm, mirror {mirror}");
            assert_eq!(placed.edges.iter().map(|edge| edge.edge).collect::<Vec<_>>(), vec![index], "{case}");
            for dimension in [placed.width.as_ref().expect("width"), placed.height.as_ref().expect("height")] {
                let (from, to) = (dimension.a + dimension.offset, dimension.b + dimension.offset);
                let line = egui::Rect::from_two_pos(from, to);
                for edge in &placed.edges {
                    assert!(!dimension.chip.intersects(edge.chip), "{case}: {} covers {}", dimension.text, edge.text);
                    assert!(!line.intersects(edge.chip), "{case}: the {} line crosses {}", dimension.text, edge.text);
                }
            }
        }
    }
}
/// Each long edge of a sliver thinner than its labels keeps its label on its own outer side, in
/// either drawing direction and in a mirrored view.
#[test]
fn edge_labels_of_a_thin_outline_stay_on_their_outer_side() {
    use crate::board_outline_dimensions::layout;
    let measure = |text: &str| egui::vec2(7.0 * text.chars().count() as f32 + 8.0, 18.0);
    let corners = [(0, 0), (40, 0), (40, 1), (0, 1)];
    let reversed = [(0, 1), (40, 1), (40, 0), (0, 0)];
    for (corners, mirror) in [(corners, 1.0_f32), (corners, -1.0), (reversed, 1.0), (reversed, -1.0)] {
        let to_screen = |p: Point| egui::pos2(400.0 + mirror * p.x_nm as f32 / MM as f32 * 8.0, 300.0 + p.y_nm as f32 / MM as f32 * 8.0);
        for index in [0, 2] {
            let placed = layout(&mm(&corners), Some(index), Unit::Mm, to_screen, measure);
            assert_eq!(placed.edges.len(), 1);
            for edge in &placed.edges {
                let top = corners[edge.edge].1 == 0;
                assert!(if top { edge.chip.max.y < 300.0 } else { edge.chip.min.y > 308.0 }, "{corners:?} {mirror}: {edge:?}");
            }
        }
    }
}
#[test]
fn chamfer_label_uses_the_exact_length() {
    let (mut h, _) = selected_outline(&CHAMFERED);
    h.state_mut().views.active.camera.center_on(Point { x_nm: 0, y_nm: 0 });
    h.run();
    pick(&mut h, 21, 15);
    assert!(painted_text(&h).iter().any(|t| t == "5.656854 mm"));
}

/// A live client discovers the width field by name and sets it through ordinary named input.
#[test]
fn live_clients_set_the_width_through_named_input() {
    let (mut h, id) = selected_outline(&[(0, 0), (40, 0), (40, 30), (0, 30)]);
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    let command = |h: &mut Harness<'_, PcbApp>, command: &str, params: Value| -> Value {
        let ctx = h.ctx.clone();
        let result = pcbcraft_mcp::live::call_editor(
            &mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx },
            &json!({"method":"engine.execute","params":{"command":command,"params":params}}),
        )
        .unwrap();
        if let Some(live) = &h.state().live_control {
            let owner = live.automation_owner(false, live.current());
            h.state_mut().automation.authorize(owner);
        }
        result
    };
    let input = |h: &mut Harness<'_, PcbApp>, id: &str, params: Value| {
        command(h, id, params);
        for _ in 0..130 {
            let ctx = h.ctx.clone();
            let mut events = std::mem::take(h.input_mut());
            h.state_mut().automation_input(&ctx, &mut events);
            *h.input_mut() = events;
            h.step();
            if !h.state().automation.busy() {
                assert_eq!(command(h, "ui.inspect", json!({}))["operation"]["state"], "completed");
                h.run();
                return;
            }
        }
        panic!("UI input did not finish");
    };
    let width = format!("outline_dimension:{}:{id}:width", h.state().views.active.id().0);
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"outline_dimension:"}));
    let names: Vec<&str> = handles["handles"].as_array().unwrap().iter().filter_map(|target| target["name"].as_str()).collect();
    for suffix in ["width", "height"] {
        assert!(names.iter().any(|name| name.ends_with(&format!(":{id}:{suffix}"))), "{suffix} not in {names:?}");
    }
    input(&mut h, "ui.click", json!({"window":0,"target":{"handle":width}}));
    input(&mut h, "ui.text", json!({"window":0,"text":"42"}));
    input(&mut h, "ui.key", json!({"window":0,"key":"Enter"}));
    assert_eq!(h.state().message, None);
    assert_eq!(outline(&h, id), mm(&[(0, 0), (42, 0), (42, 30), (0, 30)]));
}

/// Positioning a dimension is a presentation edit, even over a selected board outline.
#[test]
fn drag_width_label_without_resizing_board() {
    let (mut h, id) = selected_outline(&[(0, 0), (40, 0), (40, 30), (0, 30)]);
    let before = outline(&h, id);
    let start = h.get_by_label("Edit Outline width").rect().center();
    let end = start + egui::vec2(41., 25.);
    h.drag_at(start);
    h.run();
    h.hover_at(end);
    h.run();
    h.drop_at(end);
    h.run();
    assert_eq!(before, outline(&h, id));
    let after = h.get_by_label("Edit Outline width").rect().center();
    assert!(after.distance(end) < 2., "{start:?} -> {after:?}, expected {end:?}");
}

/// Picking the actual circumference must work away from either stored semicircle endpoint.
#[test]
fn select_circle_and_refuse_crossing_diameter() {
    let (mut h, _) = selected_outline(&[(0, 0), (40, 0), (40, 30), (0, 30)]);
    let layer = h.state().views.active.board.active_layer.clone().unwrap();
    let revision = h.state().session.revision();
    let arcs = [0, 1].map(|edge| json!({"edge":edge,"center":{"x_nm":20*MM,"y_nm":15*MM},"direction":"clockwise"}));
    h.state_mut().run(ADD_DRAWING, &json!({"layer":layer,"expected_revision":revision,"points":mm(&[(16,15),(24,15)]),"closed":true,"arcs":arcs}));
    h.run();
    pick(&mut h, 20, 11);
    h.get_by_label("Edit Outline diameter");
    assert!(painted_text(&h).iter().any(|t| t == "Ø 8 mm"));
    type_on_canvas(&mut h, "Outline diameter", "32 mm");
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state().session.revision(), revision + 1);
    assert!(painted_text(&h).iter().any(|t| t.contains("cross or touch")));
    assert!(h.query_by_label("Edit Outline width").is_none());
}

/// A grab along the main dimension line carries the label by the same displacement.
#[test]
fn drag_dimension_line_without_moving_the_outline() {
    let (mut h, _) = selected_outline(&[(0, 0), (40, 0), (40, 30), (0, 30)]);
    let before = h.state().session.revision();
    let label = h.get_by_label("Edit Outline width").rect().center();
    let from = label - egui::vec2(85., 0.);
    let delta = egui::vec2(0., -24.);
    h.hover_at(from);
    h.run_steps(3);
    h.drag_at(from);
    h.run_steps(2);
    h.hover_at(from + delta);
    h.run();
    h.drop_at(from + delta);
    h.run();
    let after = h.get_by_label("Edit Outline width").rect().center();
    assert!(after.distance(label + delta) < 2., "{label:?} -> {after:?}");
    assert_eq!(h.state().session.revision(), before);
}

/// Dimension a free line without changing its bearing or its start point.
#[test]
fn solve_free_line_length() {
    let (mut h, _) = selected_outline(&[(0, 0), (40, 0), (40, 30), (0, 30)]);
    let layer = h.state().views.active.board.active_layer.clone().unwrap();
    let revision = h.state().session.revision();
    h.state_mut().run(ADD_DRAWING, &json!({"layer":layer,"expected_revision":revision,"closed":false,"points":mm(&[(10,10),(16,18)])}));
    h.run();
    pick(&mut h, 13, 14);
    type_on_canvas(&mut h, "Outline length", "15 mm");
    h.key_press(Key::Enter);
    h.run();
    let line = h.state().session.project().unwrap().boards().next().unwrap().drawings().into_iter().find(|d| !d.closed).unwrap();
    assert_eq!(line.points, mm(&[(10, 10), (19, 22)]));
}

/// Place both curved primitives with the ribbon, then drive their size in one undo step.
#[test]
fn place_and_drive_curves() {
    for circle in [true, false] {
        let (mut h, _) = selected_outline(&[(0, 0), (40, 0), (40, 30), (0, 30)]);
        click(&mut h, "Draw");
        click(&mut h, if circle { "Draw circle on Board Outline" } else { "Draw arc by center, start and end direction" });
        pick(&mut h, 20, 15);
        pick(&mut h, 25, 15);
        if !circle {
            pick(&mut h, 20, 20);
        }
        let shape = |h: &Harness<'_, PcbApp>| {
            h.state().session.project().unwrap().boards().next().unwrap().drawings().into_iter().find(|d| !d.arcs.is_empty()).unwrap()
        };
        let original = shape(&h);
        let rev = h.state().session.revision();
        let name = if circle { "Outline diameter" } else { "Outline radius" };
        type_on_canvas(&mut h, name, if circle { "12 mm" } else { "6 mm" });
        h.key_press(Key::Enter);
        h.run();
        let next = shape(&h);
        assert_eq!(h.state().session.revision(), rev + 1, "{:?}", h.state().message);
        assert_eq!(original.arcs, next.arcs);
        let center = original.arcs[0].center;
        for p in next.points {
            assert!((pcbcraft_engine::board::drawing::dimensions::segment_length_nm(p, center) - 6 * MM).abs() <= 1);
        }
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        assert_eq!(original, shape(&h));
    }
}

/// Enter finishes a two-point profile with its dimension ready to edit.
#[test]
fn line_tool_leaves_one_length_target() {
    let (mut h, _) = selected_outline(&[(0, 0), (40, 0), (40, 30), (0, 30)]);
    click(&mut h, "Draw");
    click(&mut h, "Draw lines on active layer");
    pick(&mut h, 10, 10);
    h.run_steps(20);
    pick(&mut h, 20, 10);
    h.key_press(Key::Enter);
    h.run();
    h.get_by_label("Edit Outline length");
    assert!(h.query_by_label("Edit Outline width").is_none());
}

/// A picked segment of an open chain has a local length and a chain-wide line width.
#[test]
fn edit_open_chain_width_and_second_length() {
    let (mut h, _) = selected_outline(&[(0, 0), (40, 0), (40, 30), (0, 30)]);
    let layer = h.state().views.active.board.active_layer.clone().unwrap();
    let revision = h.state().session.revision();
    h.state_mut().run(
        ADD_DRAWING,
        &json!({"layer":layer,"expected_revision":revision,"closed":false,"points":mm(&[(10,10),(20,10),(20,20)]),"stroke_nm":250000}),
    );
    h.run();
    pick(&mut h, 20, 15);
    enter(&mut h, "Drawing line width", "0.1 mm");
    let shape =
        |h: &Harness<'_, PcbApp>| h.state().session.project().unwrap().boards().next().unwrap().drawings().into_iter().find(|d| !d.closed).unwrap();
    let resized = shape(&h);
    assert_eq!(resized.stroke_nm, Some(100000));
    assert_eq!(resized.points, mm(&[(10, 10), (20, 10), (20, 20)]));
    pick(&mut h, 20, 15);
    type_on_canvas(&mut h, "Outline edge 1 length", "12 mm");
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(shape(&h).points, mm(&[(10, 10), (20, 10), (20, 22)]));
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(shape(&h), resized);
}

/// Leave the pointer held so the test can inspect the uncommitted frame.
fn drag_preview(h: &mut Harness<'_, PcbApp>, from: (i64, i64), to: (i64, i64)) -> egui::Pos2 {
    let screen = |(x, y)| h.state().views.active.camera.screen(Point { x_nm: x * MM, y_nm: y * MM }, h.get_by_label("PCB canvas").rect());
    let (a, b) = (screen(from), screen(to));
    h.hover_at(a);
    h.run_steps(3);
    h.drag_at(a);
    h.run_steps(2);
    h.hover_at(b);
    h.run();
    b
}

#[test]
/// Check live measurements and independent undo steps for radial edits and translation.
fn drag_curves_by_rim_and_center() {
    for circle in [true, false] {
        let (mut h, _) = selected_outline(&[(0, 0), (40, 0), (40, 30), (0, 30)]);
        h.state_mut().views.active.camera.set_snap_nm(100_000);
        click(&mut h, "Draw");
        click(&mut h, if circle { "Draw circle on Board Outline" } else { "Draw arc by center, start and end direction" });
        pick(&mut h, 20, 15);
        pick(&mut h, 25, 15);
        if !circle {
            pick(&mut h, 20, 20);
        }
        let rev = h.state().session.revision();
        let label = if circle { "Ø 14 mm" } else { "R 7 mm" };
        let end = drag_preview(&mut h, (25, 15), (27, 15));
        assert!(painted_text(&h).iter().any(|s| s == label), "{:?}", painted_text(&h));
        assert_eq!(rev, h.state().session.revision());
        h.drop_at(end);
        h.run();
        assert_eq!(rev + 1, h.state().session.revision(), "{:?}", h.state().message);
        let end = drag_preview(&mut h, (20, 15), (22, 16));
        assert!(painted_text(&h).iter().any(|s| s == label));
        h.drop_at(end);
        h.run();
        let d = h.state().session.project().unwrap().boards().next().unwrap().drawings().into_iter().find(|d| !d.arcs.is_empty()).unwrap();
        assert_eq!(d.arcs[0].center, mm(&[(22, 16)])[0]);
        assert_eq!(d.points[0], mm(&[(29, 16)])[0]);
        for _ in 0..2 {
            h.state_mut().run("edit.undo", &json!({}));
            h.run();
        }
        assert_eq!(outline(&h, d.id)[0], mm(&[(25, 15)])[0]);
    }
}

#[test]
/// Keep the local dimension visible even when the overall board size stays unchanged.
fn drag_notch_keeps_local_measurements() {
    let (mut h, _) = selected_outline(&[(0, 0), (40, 0), (40, 12), (18, 12), (18, 30), (0, 30)]);
    h.state_mut().views.active.camera.set_snap_nm(100_000);
    let end = drag_preview(&mut h, (29, 12), (29, 14));
    assert!(painted_text(&h).iter().any(|s| s == "22 mm"), "{:?}", painted_text(&h));
    h.drop_at(end);
    h.run();
    let _ = drag_preview(&mut h, (18, 14), (17, 15));
    assert!(painted_text(&h).iter().any(|s| s == "X  17 mm"), "{:?}", painted_text(&h));
}

/// Closed artwork keeps precise edge and corner edits without changing the board perimeter.
#[test]
fn edit_closed_silkscreen_on_canvas() {
    let (mut h, outer) = selected_outline(&[(0, 0), (40, 0), (40, 30), (0, 30)]);
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
    h.run();
    let layer = h
        .state()
        .session
        .project()
        .unwrap()
        .boards()
        .next()
        .unwrap()
        .layers()
        .into_iter()
        .find(|l| l.purpose == pcbcraft_engine::board::setup::LayerPurpose::Silkscreen)
        .unwrap()
        .id;
    let revision = h.state().session.revision();
    h.state_mut().run(
        ADD_DRAWING,
        &json!({"layer":layer,"stroke_nm":150_000,"points":mm(&[(8,8),(32,8),(32,22),(8,22)]),"closed":true,"expected_revision":revision}),
    );
    h.run();
    let id = h.state().session.project().unwrap().boards().next().unwrap().drawings().into_iter().find(|d| d.layer == layer).unwrap().id;
    pick(&mut h, 32, 15);
    type_on_canvas(&mut h, "Outline edge 1 length", "12 mm");
    h.key_press(Key::Enter);
    h.run();
    pick(&mut h, 8, 22);
    type_on_canvas(&mut h, "Outline corner 3 X", "10 mm");
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(outline(&h, id), mm(&[(8, 8), (32, 8), (32, 20), (10, 22)]));
    assert_eq!(outline(&h, outer), mm(&[(0, 0), (40, 0), (40, 30), (0, 30)]));
}

/// Editing a fillet drives the two tangent joins, with the rest of the outline fixed.
#[test]
fn drive_rounded_corner_from_canvas() {
    let (mut h, id) = selected_outline(&[(0, 0), (40, 0), (40, 30), (0, 30)]);
    let rev = h.state().session.revision();
    click_tab(&mut h, "Draw");
    click(&mut h, "Round corners of a board outline");
    let field = h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Corner radius");
    field.click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Corner radius").type_text("4 mm");
    h.run();
    assert_eq!(h.state().session.revision(), rev);
    assert!(matches!(&h.state().dialog,Dialog::OutlineCorners(e) if e.canvas_preview().is_some_and(|p|p.after.len()>8)));
    click(&mut h, "Apply");
    let before = outline(&h, id);
    assert_eq!(before[..2], mm(&[(0, 4), (4, 0)]));
    let d = h.state().session.project().unwrap().boards().next().unwrap().drawings().remove(0);
    let at = d.arc_geometry(&d.arcs[0]).unwrap().midpoint();
    let pos = h.state().views.active.camera.screen(at, h.get_by_label("PCB canvas").rect());
    click_canvas_at(&mut h, pos);
    type_on_canvas(&mut h, "Outline corner radius", "6 mm");
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(outline(&h, id)[..2], mm(&[(0, 6), (6, 0)]), "{:?}", painted_text(&h));
    assert_eq!(outline(&h, id)[2..], before[2..]);
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(outline(&h, id), before);
}

/// Rounding one or all four corners keeps overall Width/Height editable on canvas and in
/// Properties, keeps straight-edge dragging working with live updated dimensions, explains and
/// preserves the last valid outline on impossible sizes, and supports Cancel, Undo and reopen
/// (#1719).
#[test]
fn rounded_rectangle_keeps_width_height_and_edge_resizing() {
    let (mut h, id) = selected_outline(&[(0, 0), (80, 0), (80, 50), (0, 50)]);
    h.state_mut().views.active.camera.set_zoom(0.75);
    h.state_mut().views.active.camera.center_on(Point { x_nm: 40 * MM, y_nm: 25 * MM });
    h.state_mut().views.active.camera.set_snap_nm(MM);
    h.run();

    // Round all four corners to 2 mm.
    let rev = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::EDIT_OUTLINE_CORNERS, &json!({"expected_revision": rev, "drawing": id, "style": "round", "size_nm": 2 * MM}));
    h.run();
    let rounded_original = encode_documents(h.state().session.snapshot().unwrap()).unwrap();

    // Overall width and height remain visible on canvas and in Properties, spanning the full board.
    assert_eq!(h.get_by_label("Outline width").value().as_deref(), Some("80 mm"));
    assert_eq!(h.get_by_label("Outline height").value().as_deref(), Some("50 mm"));
    h.get_by_label("Edit Outline width");
    h.get_by_label("Edit Outline height");

    // Properties width 80 -> 85 mm keeps left edge fixed, height 50 mm, and 2 mm radii intact.
    enter(&mut h, "Outline width", "85");
    assert_eq!(h.state().message, None);
    let d = h.state().session.project().unwrap().boards().next().unwrap().drawings()[0].clone();
    assert_eq!(pcbcraft_engine::board::drawing::dimensions::extent(&d.points, 0), Some((0, 85 * MM)));
    assert_eq!(pcbcraft_engine::board::drawing::dimensions::extent(&d.points, 1), Some((0, 50 * MM)));
    assert_eq!(d.arcs.len(), 4);
    for arc in &d.arcs {
        let g = d.arc_geometry(arc).unwrap();
        assert!((g.radius() - (2 * MM) as f64).abs() <= 1.0);
    }

    // One Undo restores the exact pre-resize rounded outline.
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), rounded_original);

    // Canvas width draft can be cancelled with Escape without modifying the board.
    let rev = h.state().session.revision();
    h.get_by_label("Edit Outline width").click();
    h.run();
    h.get_by_label("Canvas width").type_text("90");
    h.run();
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(h.state().session.revision(), rev);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), rounded_original);

    // Canvas width refuses an impossible size (<= 4 mm for two 2 mm corners) and explains why.
    h.get_by_label("Edit Outline width").click();
    h.run();
    h.get_by_label("Canvas width").type_text("3");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(painted_text(&h).iter().any(|t| t.contains("corner radii")), "{:?}", painted_text(&h));
    assert_eq!(h.state().session.revision(), rev);
    h.key_press(Key::Escape);
    h.run();

    // Dragging the right straight edge moves only the right side, shows updated width live, and
    // commits in one undo step.
    let end = drag_preview(&mut h, (80, 25), (85, 25));
    assert!(painted_text(&h).iter().any(|s| s == "85 mm"), "{:?}", painted_text(&h));
    assert_eq!(h.state().session.revision(), rev);
    h.drop_at(end);
    h.run();
    assert_eq!(h.state().session.revision(), rev + 1);
    let dragged = h.state().session.project().unwrap().boards().next().unwrap().drawings()[0].clone();
    assert_eq!(pcbcraft_engine::board::drawing::dimensions::extent(&dragged.points, 0), Some((0, 85 * MM)));
    assert_eq!(pcbcraft_engine::board::drawing::dimensions::extent(&dragged.points, 1), Some((0, 50 * MM)));
    assert!(pcbcraft_engine::board::drawing::dimensions::rounded_rect(&dragged).is_some());

    // Dragging past the corner radii explains why and keeps the last valid outline.
    let after_drag_rev = h.state().session.revision();
    let after_drag_bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let bad_end = drag_preview(&mut h, (85, 25), (3, 25));
    h.drop_at(bad_end);
    h.run();
    assert!(h.state().message.as_deref().is_some_and(|m| m.contains("corner radii")), "{:?}", h.state().message);
    assert_eq!(h.state().session.revision(), after_drag_rev);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), after_drag_bytes);

    // Selecting a rounded corner still allows corner radius edits after resizing.
    let at = dragged.arc_geometry(&dragged.arcs[0]).unwrap().midpoint();
    let pos = h.state().views.active.camera.screen(at, h.get_by_label("PCB canvas").rect());
    click_canvas_at(&mut h, pos);
    h.get_by_label("Edit Outline corner radius");
}
