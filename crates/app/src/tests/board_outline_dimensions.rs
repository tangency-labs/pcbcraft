//! PCB Layout outline dimensions (#763): Properties width, height, edge-length and corner fields
//! drive `pcb.set_outline_dimension` in one undo step, refusals keep the accepted outline, the
//! canvas shows the selected outline's dimensions, and live clients reach the fields by name.

use super::*;
use pcbcraft_chrome::units::Unit;
use pcbcraft_engine::{ADD_DRAWING, persistence::encode_documents, schematic::Point};

const MM: i64 = 1_000_000;

/// Open PCB Layout with one closed Board Outline drawing, selected, in millimetres.
fn selected_outline<'a>(points: &[(i64, i64)]) -> (Harness<'a, PcbApp>, uuid::Uuid) {
    let mut h = harness();
    // Tall enough that every Properties row of a four-corner outline is on screen.
    h.set_size(egui::vec2(1400.0, 1200.0));
    h.state_mut().run("project.new", &json!({"create_board": true}));
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    click(&mut h, "Activate layer Board Outline");
    h.state_mut().preferences.units = Unit::Mm;
    h.state_mut().views.active.camera.set_zoom(1.0);
    h.state_mut().views.active.camera.center_on(Point { x_nm: 0, y_nm: 0 });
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

/// An edge length moves only that edge's second corner; a corner field moves one coordinate.
#[test]
fn edge_and_corner_fields_move_one_corner() {
    let (mut h, id) = selected_outline(&[(0, 0), (40, 0), (40, 30), (0, 30)]);
    enter(&mut h, "Outline edge 1 length", "20");
    assert_eq!(outline(&h, id), mm(&[(0, 0), (40, 0), (40, 20), (0, 30)]));
    enter(&mut h, "Outline corner 3 X", "5");
    assert_eq!(outline(&h, id), mm(&[(0, 0), (40, 0), (40, 20), (5, 30)]));
    assert_eq!(h.state().message, None);
}

/// A value that would cross the outline over itself is refused with the reason, and the accepted
/// outline, revision and history stay as they were.
#[test]
fn a_self_crossing_value_is_refused_and_keeps_the_outline() {
    let (mut h, id) = selected_outline(&[(0, 0), (40, 0), (40, 30), (0, 30)]);
    let before = outline(&h, id);
    let revision = h.state().session.revision();
    enter(&mut h, "Outline corner 2 X", "-10");
    assert!(h.state().message.as_deref().is_some_and(|message| message.contains("cross itself")), "{:?}", h.state().message);
    assert_eq!(outline(&h, id), before);
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.get_by_label("Outline corner 2 X").value().as_deref(), Some("40 mm"), "the field shows the accepted value again");
}

/// The selected outline shows numbered edge lengths on the canvas; clearing the selection hides them.
#[test]
fn canvas_shows_dimensions_only_while_the_outline_is_selected() {
    let (mut h, _) = selected_outline(&[(0, 0), (40, 0), (40, 30), (0, 30)]);
    let shown = painted_text(&h);
    for label in ["0: 40 mm", "1: 30 mm", "2: 40 mm", "3: 30 mm"] {
        assert!(shown.iter().any(|text| text == label), "{label} missing from {shown:?}");
    }
    h.state_mut().views.active.board.drawing.select(None);
    h.run();
    assert!(!painted_text(&h).iter().any(|text| text == "0: 40 mm"));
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
        let placed = layout(&points, Unit::Mm, to_screen, measure);
        let case = format!("{px_per_mm} px/mm, mirror {mirror}");
        assert_eq!(placed.edges.iter().map(|edge| edge.edge).collect::<Vec<_>>(), vec![0, 1, 2, 3, 4], "{case}");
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
        let placed = layout(&mm(&corners), Unit::Mm, to_screen, measure);
        assert_eq!(placed.edges.len(), 2);
        for edge in &placed.edges {
            let top = corners[edge.edge].1 == 0;
            assert!(if top { edge.chip.max.y < 300.0 } else { edge.chip.min.y > 308.0 }, "{corners:?} {mirror}: {edge:?}");
        }
    }
}

/// End to end on the real canvas: the height dimension and the left edge label do not overlap,
/// and the canvas shows each value with the same text as its Properties field.
#[test]
fn canvas_dimensions_do_not_overlap_and_match_properties_text() {
    let (mut h, _) = selected_outline(&CHAMFERED);
    // 12 px per millimetre, so the 5.66 mm chamfer edge is long enough to be labelled.
    h.state_mut().views.active.camera.set_zoom(1.5);
    h.state_mut().views.active.camera.center_on(Point { x_nm: 0, y_nm: 0 });
    h.run();
    let painted: Vec<(String, egui::Rect)> = h
        .output()
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some((text.galley.text().to_owned(), text.visual_bounding_rect())),
            _ => None,
        })
        .collect();
    // Properties fields paint the same plain values, far from the canvas labels, so check them all.
    let at = |label: &str| -> Vec<egui::Rect> {
        let found: Vec<egui::Rect> = painted.iter().filter(|(text, _)| text == label).map(|(_, rect)| *rect).collect();
        assert!(!found.is_empty(), "{label} not painted in {painted:?}");
        found
    };
    for (overall, edge) in [("34 mm", "4: 34 mm"), ("46 mm", "0: 46 mm")] {
        let edge = at(edge)[0];
        assert!(at(overall).iter().all(|rect| !rect.intersects(edge)), "{overall} covers its edge label");
    }
    assert_eq!(h.get_by_label("Outline edge 2 length").value().as_deref(), Some("5.656854 mm"));
    at("2: 5.656854 mm");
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
    for suffix in ["width", "height", "edge:0", "corner:3:y"] {
        assert!(names.iter().any(|name| name.ends_with(&format!(":{id}:{suffix}"))), "{suffix} not in {names:?}");
    }
    input(&mut h, "ui.click", json!({"window":0,"target":{"handle":width}}));
    input(&mut h, "ui.text", json!({"window":0,"text":"42"}));
    input(&mut h, "ui.key", json!({"window":0,"key":"Enter"}));
    assert_eq!(h.state().message, None);
    assert_eq!(outline(&h, id), mm(&[(0, 0), (42, 0), (42, 30), (0, 30)]));
}
