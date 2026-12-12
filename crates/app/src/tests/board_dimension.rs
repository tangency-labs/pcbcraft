//! Place › Dimension adds placement dimensions through the shared `pcb.add_relation` command.
use super::board_tracks::{at, routable};
use super::*;
use pcbcraft_engine::schematic::Point;

/// The status bar hint while the tool is armed.
const HINT: &str = "Dimension · Click a part feature or the board origin, then a feature of another part · Esc cancels";

/// The status of every listed board dimension, in list order.
fn statuses(h: &mut Harness<'_, PcbApp>) -> Vec<String> {
    let rows = h.state_mut().session.execute("pcb.relations", &json!({})).unwrap();
    rows["relations"].as_array().unwrap().iter().map(|row| row["status"].as_str().unwrap().to_owned()).collect()
}

/// The centre of pad 1 of each placed footprint, in board order.
fn pads(h: &Harness<'_, PcbApp>) -> Vec<Point> {
    let project = h.state().session.project().unwrap();
    project.boards().next().unwrap().footprints().map(|f| f.pads.iter().find(|pad| pad.number == "1").unwrap().center).collect()
}

/// Click one board point with the armed tool.
fn pick(h: &mut Harness<'_, PcbApp>, point: Point) {
    let pos = at(h, point);
    click_canvas_at(h, pos);
}

/// Driving on: the board origin to a part sets that part's axis, a second setter from the other
/// part is refused with the existing dimension named, Add as reference keeps it as a reference
/// in one undo step, and Esc leaves the tool with the board unchanged.
#[test]
fn the_dimension_tool_adds_driving_dimensions_and_offers_a_refused_one_as_reference() {
    let mut h = routable();
    let board = h.state().session.project().unwrap().board_target().unwrap().board;
    let origin = Point { x_nm: 5_080_000, y_nm: 2_540_000 };
    let revision = h.state().session.revision();
    h.state_mut().run(
        "pcb.set_placement_origin",
        &json!({"board":board,"origin":{"kind":"point","x_nm":origin.x_nm,"y_nm":origin.y_nm},"expected_revision":revision}),
    );
    assert_eq!(h.state().message, None);
    h.run();
    click_ribbon(&mut h, "Add a dimension between two features", "Place", "Dimension");
    click_ribbon(&mut h, "Add dimensions as driving", "Place", "Driving");
    let [first, second] = pads(&h)[..] else { panic!("two footprints") };

    // The board origin, then a pad of the second part: a driving dimension.
    pick(&mut h, origin);
    pick(&mut h, second);
    assert_eq!(h.state().message, None);
    assert_eq!(statuses(&mut h), ["driving"]);

    // The first part to the same pad sets that axis a second time: refused, naming the first.
    let revision = h.state().session.revision();
    pick(&mut h, first);
    pick(&mut h, second);
    let message = h.state().message.clone().unwrap_or_default();
    assert!(message.contains("already sets the x position"), "{message}");
    assert_eq!((h.state().session.revision(), statuses(&mut h)), (revision, vec!["driving".to_owned()]));

    // Add as reference sends the same picks without driving, as one undo step.
    click(&mut h, "Add as reference");
    assert_eq!(h.state().message, None);
    assert_eq!(statuses(&mut h), ["driving", "reference"]);
    assert!(h.query_by_label("Add as reference").is_none());
    h.state_mut().run("edit.undo", &Value::Null);
    assert_eq!(statuses(&mut h), ["driving"]);
    assert!(h.query_by_label(HINT).is_some());

    // The offer belongs to its refusal: a later click that picks nothing drops it.
    pick(&mut h, first);
    pick(&mut h, second);
    assert!(h.query_by_label("Add as reference").is_some());
    pick(&mut h, Point { x_nm: origin.x_nm, y_nm: -origin.y_nm });
    assert_eq!(h.state().message.as_deref(), Some("Click a feature of a part, or the board origin."));
    assert!(h.query_by_label("Add as reference").is_none());

    h.key_press(egui::Key::Escape);
    h.run();
    assert!(!h.state().views.active.board.dimension.tool);
}
