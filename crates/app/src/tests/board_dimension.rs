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

/// The kind of every listed board dimension, in list order.
fn kinds(h: &mut Harness<'_, PcbApp>) -> Vec<String> {
    let rows = h.state_mut().session.execute("pcb.relations", &json!({})).unwrap();
    rows["relations"].as_array().unwrap().iter().map(|row| row["kind"].as_str().unwrap().to_owned()).collect()
}

/// The board id of each placed footprint, in board order.
fn footprints(h: &Harness<'_, PcbApp>) -> Vec<String> {
    h.state().session.project().unwrap().boards().next().unwrap().footprints().map(|f| f.id.to_string()).collect()
}

/// The middle of the first pad edge the engine offers for `fp`.
fn pad_edge(h: &mut Harness<'_, PcbApp>, fp: &str) -> Point {
    let catalog = h.state_mut().session.execute("pcb.feature_catalog", &json!({"fp":fp})).unwrap();
    let edge = catalog["features"].as_array().unwrap().iter().find(|row| row["reference"]["tag"] == "pad.edge").expect("a pad edge");
    let end = |key: &str| (edge["witness"][key]["x_nm"].as_i64().unwrap(), edge["witness"][key]["y_nm"].as_i64().unwrap());
    let ((ax, ay), (bx, by)) = (end("a"), end("b"));
    Point { x_nm: ax + (bx - ax) / 2, y_nm: ay + (by - ay) / 2 }
}

/// A click on a pad edge picks that edge even where it lies within the pad-centre snap reach,
/// and an edge pick adds a point-to-edge dimension. With Driving on, the engine's refusal of a
/// driving edge dimension offers Add as reference.
#[test]
fn edge_picks_are_ranked_from_the_pointer_and_add_edge_dimensions() {
    let mut h = routable();
    click_ribbon(&mut h, "Add a dimension between two features", "Place", "Dimension");
    let fps = footprints(&h);
    let edge = pad_edge(&mut h, &fps[0]);
    let [_, second] = pads(&h)[..] else { panic!("two footprints") };
    let centre = pads(&h)[0];
    // Zoom out until the edge is within the pad-centre snap reach on screen.
    while at(&h, edge).distance(at(&h, centre)) > 6. {
        h.state_mut().views.active.camera.zoom_step(-1);
        h.run();
    }
    pick(&mut h, edge);
    pick(&mut h, second);
    assert_eq!(h.state().message, None);
    assert_eq!(kinds(&mut h), ["point_edge"]);

    click_ribbon(&mut h, "Add dimensions as driving", "Place", "Driving");
    pick(&mut h, edge);
    pick(&mut h, second);
    let message = h.state().message.clone().unwrap_or_default();
    assert!(message.contains("Only horizontal and vertical dimensions can place a part"), "{message}");
    click(&mut h, "Add as reference");
    assert_eq!(h.state().message, None);
    assert_eq!(kinds(&mut h), ["point_edge", "point_edge"]);
}

/// Accept, Escape or supersede the offer to release review. The detached case installs the offer after detachment.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn automatic_review_waits_for_the_dimension_reference_offer() {
    for action in ["accept", "escape", "supersede", "detached"] {
        let dir = tempfile::tempdir().unwrap();
        let mut h = manufacturing::pending_canvas_export();
        let board = h.state().views.active.id();
        click_tab(&mut h, "Layout");
        click_ribbon(&mut h, "Add a dimension between two features", "Place", "Dimension");
        click_ribbon(&mut h, "Add dimensions as driving", "Place", "Driving");
        let fps = footprints(&h);
        let edge = pad_edge(&mut h, &fps[0]);
        let second = pads(&h)[1];
        pick(&mut h, edge);
        manufacturing::finish_canvas_export(&mut h, dir.path());
        pick(&mut h, second);
        let refusal = h.state().message.clone().unwrap();
        h.state_mut().package_status = Some(Ok("Saved fabrication package folder".into()));
        h.run_steps(3);
        assert_eq!(h.state().message.as_ref(), Some(&refusal));
        assert!(h.state().file_notice.as_deref().unwrap().contains("Saved fabrication package folder"));
        assert_eq!(h.state().views.active.id(), board);
        assert!(h.query_by_label("Add as reference").is_some());
        if action == "detached" {
            // Recreate the between-frames state: the child has the refused pair, but the
            // render slot is back on main. Detaching itself normally cancels gestures.
            let ctx = h.ctx.clone();
            let app = h.state_mut();
            let offer = std::mem::take(&mut app.views.active.board.dimension);
            let main = app.views.main;
            let child = app.views.detach_view(board).unwrap();
            app.bind_editor_host(child);
            app.views.active.board.dimension = offer;
            app.bind_editor_host(main);
            let root = app.views.active.id();
            app.open_saved_fabrication_when_ready(&ctx);
            assert!(app.fabrication_exports.auto_open_pending());
            assert_eq!(app.views.active.id(), root);
            app.bind_editor_host(child);
            assert!(app.views.active.board.dimension.offered(app.message.as_deref().unwrap()));
            assert!(app.dimension_escape());
            app.bind_editor_host(main);
            manufacturing::assert_canvas_review(&mut h, root);
            continue;
        }
        match action {
            "accept" => click(&mut h, "Add as reference"),
            "escape" => h.key_press(Key::Escape),
            _ => h.state_mut().message = Some("Unrelated message".into()),
        }
        manufacturing::assert_canvas_review(&mut h, board);
        assert_eq!(kinds(&mut h).len(), usize::from(action == "accept"));
    }
}

/// A live edit between the two picks moves the first pick's part: the axis follows where the
/// first feature is now, not where it was picked.
#[test]
fn the_axis_follows_a_first_pick_moved_by_a_live_edit() {
    let mut h = routable();
    click_ribbon(&mut h, "Add a dimension between two features", "Place", "Dimension");
    let [first, second] = pads(&h)[..] else { panic!("two footprints") };
    pick(&mut h, first);
    let fp = footprints(&h)[0].clone();
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::board::movement::MOVE_ITEMS,
        &json!({"items":{"footprints":[fp]},"dx_nm":0,"dy_nm":20_000_000,"expected_revision":revision}),
    );
    assert_eq!(h.state().message, None);
    h.run();
    pick(&mut h, second);
    assert_eq!(h.state().message, None);
    assert_eq!(kinds(&mut h), ["vertical"]);
}

/// A long refusal in a narrow window still leaves Add as reference inside the status bar.
#[test]
fn add_as_reference_stays_visible_beside_a_long_refusal() {
    let mut h = routable();
    let board = h.state().session.project().unwrap().board_target().unwrap().board;
    let origin = Point { x_nm: 5_080_000, y_nm: 2_540_000 };
    let revision = h.state().session.revision();
    h.state_mut().run(
        "pcb.set_placement_origin",
        &json!({"board":board,"origin":{"kind":"point","x_nm":origin.x_nm,"y_nm":origin.y_nm},"expected_revision":revision}),
    );
    h.run();
    click_ribbon(&mut h, "Add a dimension between two features", "Place", "Dimension");
    click_ribbon(&mut h, "Add dimensions as driving", "Place", "Driving");
    let [first, second] = pads(&h)[..] else { panic!("two footprints") };
    pick(&mut h, origin);
    pick(&mut h, second);
    pick(&mut h, first);
    pick(&mut h, second);
    let message = h.state().message.clone().unwrap_or_default();
    assert!(h.query_by_label("Add as reference").is_some());
    // The left status row clips at the room it has; a truncated refusal fills that room, so the
    // button stays in it only when it is laid out ahead of the refusal.
    h.set_size(egui::vec2(520., 900.));
    h.run();
    let (button, refusal) = (h.get_by_label("Add as reference").rect(), h.get_by_label(&message).rect());
    assert!(button.max.x <= refusal.min.x, "{button:?} after the refusal {refusal:?}");
}

/// A refusal whose message another edit has cleared is no longer offered, so one Esc leaves the
/// tool instead of first dropping the hidden offer.
#[test]
fn escape_leaves_the_tool_once_the_refusal_is_no_longer_shown() {
    let mut h = routable();
    click_ribbon(&mut h, "Add a dimension between two features", "Place", "Dimension");
    click_ribbon(&mut h, "Add dimensions as driving", "Place", "Driving");
    let fp = footprints(&h)[0].clone();
    let edge = pad_edge(&mut h, &fp);
    let second = pads(&h)[1];
    pick(&mut h, edge);
    pick(&mut h, second);
    assert!(h.query_by_label("Add as reference").is_some());
    // A live edit from another client clears the status message.
    h.state_mut().message = None;
    h.run();
    assert!(h.query_by_label("Add as reference").is_none());
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(!h.state().views.active.board.dimension.tool);
}

/// The designator and the centre of pad `number` of each placed footprint, in board order.
fn pad_centres(h: &Harness<'_, PcbApp>, number: &str) -> Vec<(String, Point)> {
    let project = h.state().session.project().unwrap();
    let board = project.boards().next().unwrap();
    board.footprints().map(|f| (f.reference.to_string(), f.pads.iter().find(|pad| pad.number == number).unwrap().center)).collect()
}

/// The status bar names the first pick. A second pick on the same part is refused with the
/// refused feature, the reason and the kept first pick named, and nothing is added; the next
/// second pick on another part then adds the dimension, confirmed with both features and its
/// value until the next edit.
#[test]
fn a_refused_second_pick_keeps_the_first_pick_for_a_retry_and_a_success_is_confirmed() {
    let mut h = routable();
    click_ribbon(&mut h, "Add a dimension between two features", "Place", "Dimension");
    let ones = pad_centres(&h, "1");
    let twos = pad_centres(&h, "2");
    let [(r1, first), (r2, second)] = &ones[..] else { panic!("two footprints") };
    let (_, same) = &twos[0];

    pick(&mut h, *first);
    let first_name = format!("{r1} pad 1 center");
    assert_eq!(h.state().message, None);
    assert!(h.query_by_label(&format!("Dimension · First pick: {first_name} · Click a feature of another part · Esc drops the pick")).is_some());

    // A second pick on the same part: refused, the first pick stays and nothing is added.
    let revision = h.state().session.revision();
    pick(&mut h, *same);
    let refusal = format!(
        "{r1} pad 2 center was not added: Both picks are on the same part. Pick a feature of a different part. The first pick, {first_name}, is still active."
    );
    assert_eq!(h.state().message.as_deref(), Some(refusal.as_str()));
    assert!(h.query_by_label(&refusal).is_some());
    assert_eq!((h.state().session.revision(), kinds(&mut h)), (revision, Vec::<String>::new()));

    // The retry on the other part adds the dimension from the kept first pick.
    pick(&mut h, *second);
    assert_eq!(h.state().message, None);
    assert_eq!(kinds(&mut h), ["horizontal"]);
    let value = pcbcraft_chrome::units::label((second.x_nm - first.x_nm).abs(), h.state().preferences.units);
    let added = format!("Added reference dimension: {first_name} to {r2} pad 1 center, horizontal {value}");
    assert!(h.query_by_label(&added).is_some(), "{added}");
    assert!(h.query_by_label(HINT).is_some());

    // Undo ends the confirmation.
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    assert!(h.query_by_label(&added).is_none());
}

/// Esc after a refused second pick drops the kept first pick and its refusal together, so the
/// status bar shows the two steps again and does not claim a dropped pick is still active.
#[test]
fn esc_after_a_refused_second_pick_clears_the_refusal_with_the_pick() {
    let mut h = routable();
    click_ribbon(&mut h, "Add a dimension between two features", "Place", "Dimension");
    let (first, same) = (pad_centres(&h, "1")[0].1, pad_centres(&h, "2")[0].1);
    pick(&mut h, first);
    pick(&mut h, same);
    let refusal = h.state().message.clone().unwrap_or_default();
    assert!(refusal.ends_with("is still active."), "{refusal}");

    h.key_press(egui::Key::Escape);
    h.run();
    assert_eq!(h.state().message, None);
    assert!(h.query_by_label(&refusal).is_none());
    assert!(h.query_by_label(HINT).is_some());
    assert!(h.state().views.active.board.dimension.tool);

    h.key_press(egui::Key::Escape);
    h.run();
    assert!(!h.state().views.active.board.dimension.tool);
}

/// Esc that dismisses a shown Add as reference offer also clears its refusal, so the status bar
/// shows the tool hint again; the tool stays armed until the next Esc.
#[test]
fn esc_that_dismisses_the_reference_offer_clears_its_refusal() {
    let mut h = routable();
    click_ribbon(&mut h, "Add a dimension between two features", "Place", "Dimension");
    click_ribbon(&mut h, "Add dimensions as driving", "Place", "Driving");
    let fp = footprints(&h)[0].clone();
    let edge = pad_edge(&mut h, &fp);
    let second = pads(&h)[1];
    pick(&mut h, edge);
    pick(&mut h, second);
    assert!(h.query_by_label("Add as reference").is_some());

    h.key_press(egui::Key::Escape);
    h.run();
    assert_eq!(h.state().message, None);
    assert!(h.query_by_label("Add as reference").is_none());
    assert!(h.query_by_label(HINT).is_some());
    assert!(h.state().views.active.board.dimension.tool);
}

/// Keep layout in the Place menu sets the board's follow mode through `pcb.set_dimension_follow`,
/// the command MCP clients use, as one undo step; a second click returns to Least movement.
#[test]
fn keep_layout_in_the_place_menu_sets_how_turns_keep_dimensions() {
    let mut h = routable();
    let keeps = |h: &Harness<'_, PcbApp>| {
        let project = h.state().session.project().unwrap();
        project.board_view(project.board_target().unwrap()).unwrap().keeps_layout()
    };
    assert!(!keeps(&h));
    click_ribbon(&mut h, "Turn parts with their dimension-connected group", "Place", "Keep layout");
    assert_eq!(h.state().message, None);
    assert!(keeps(&h));
    h.state_mut().run("edit.undo", &Value::Null);
    assert!(!keeps(&h));
    click_ribbon(&mut h, "Turn parts with their dimension-connected group", "Place", "Keep layout");
    click_ribbon(&mut h, "Turn parts with their dimension-connected group", "Place", "Keep layout");
    assert_eq!(h.state().message, None);
    assert!(!keeps(&h));
}
