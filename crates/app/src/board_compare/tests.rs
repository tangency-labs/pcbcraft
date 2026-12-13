//! The comparison card over real copies on disk.
use super::*;
use egui_kittest::Harness;
use pcbcraft_engine::{ADD_TRACKS, DELETE_TRACKS, SET_FOOTPRINT_TRANSFORM, persistence::Encoding};

type App = Harness<'static, PcbApp>;

/// A board with one track, and a saved copy of it in a temporary folder.
fn board_and_copy() -> (App, tempfile::TempDir, PathBuf) {
    let mut h = crate::tests::fill_harness();
    h.set_size(egui::vec2(1600., 1050.));
    h.state_mut().automation.observing = true;
    edit(&mut h, ADD_TRACKS, |board| {
        let layer = board.setup().unwrap().copper_stack().last().unwrap().layer;
        json!({"layer":layer,"width_nm":250_000,"points":[{"x_nm":2_000_000,"y_nm":2_000_000},{"x_nm":5_000_000,"y_nm":2_000_000}]})
    });
    let folder = tempfile::tempdir().unwrap();
    let copy = std::fs::canonicalize(folder.path()).unwrap().join("earlier.pc");
    pcbcraft_storage::conversion::create(h.state().session.snapshot().unwrap(), &copy, Encoding::Zip).unwrap();
    (h, folder, copy)
}

/// Run one command with the parameters `params` builds from the current board.
fn edit(h: &mut App, command: &str, params: impl FnOnce(BoardView<'_>) -> Value) {
    let session = &mut h.state_mut().session;
    let project = session.project().unwrap();
    let mut params = params(project.board_view(project.board_target().unwrap()).unwrap());
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

/// Start a comparison with `path` as a live client does.
fn open(h: &mut App, path: &Path) -> Result<(), String> {
    let (ctx, view) = (h.ctx.clone(), h.state().views.active.id());
    h.state_mut().run_window_command(&ctx, "app.compare_board", &json!({"view":view.0,"path":path}))
}

/// Run frames until no worker is left and the card has caught up with the board.
fn settle(h: &mut App) -> Value {
    for _ in 0..500 {
        h.step();
        let state = h.state().views.active.board.compare.inspect();
        let current = state["comparison"].is_null() || state["comparison"]["revision"] == h.state().session.revision();
        if state["busy"] == false && current {
            h.run();
            return state;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the comparison did not finish");
}

/// Click the control with a live handle.
fn click(h: &mut App, handle: &str) {
    h.run();
    let ctx = h.ctx.clone();
    let point = h.state_mut().automation_command(&ctx, "ui.at", &json!({"window":0,"handle":handle})).unwrap();
    let pos = egui::pos2(point["x"].as_f64().unwrap() as f32, point["y"].as_f64().unwrap() as f32);
    h.hover_at(pos);
    h.run_steps(1);
    let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
    h.input_mut().events.extend([button(true), button(false)]);
    h.run_steps(2);
}

/// A copy of the open board has no changes. Each later edit shows up without opening the copy
/// again, Undo takes it away, and neither version is changed by the comparison.
#[test]
fn the_card_follows_the_board_as_it_is_edited() {
    let (mut h, _folder, copy) = board_and_copy();
    let saved = std::fs::read(&copy).unwrap();
    open(&mut h, &copy).unwrap();
    let state = settle(&mut h);
    assert_eq!(state["comparison"]["counts"], json!({"added":0,"removed":0,"changed":0}), "{state}");
    assert_eq!(state["comparison"]["also_changed"], json!([]));

    edit(&mut h, SET_FOOTPRINT_TRANSFORM, |board| {
        let footprint = board.footprints().next().unwrap();
        json!({"footprint":footprint.id,"x_nm":footprint.position.x_nm,"y_nm":footprint.position.y_nm + 1_000_000,"rotation":90,"side":"front"})
    });
    edit(&mut h, DELETE_TRACKS, |board| json!({"tracks":[board.tracks()[0].id]}));
    let state = settle(&mut h);
    assert_eq!(state["comparison"]["counts"], json!({"added":0,"removed":1,"changed":1}), "{state}");
    let report = h.state().views.active.board.compare.report.clone().unwrap();
    let names: Vec<_> = report.rows.iter().map(|row| change_name(&row.change)).collect();
    assert_eq!(names, ["removed", "moved, turned"]);
    assert!(report.rows.iter().all(|row| !row.before.is_empty()));
    assert_eq!(report.rows.iter().map(|row| row.after.is_empty()).collect::<Vec<_>>(), [true, false]);

    let revision = h.state().session.revision();
    let session = &mut h.state_mut().session;
    session.apply("edit.undo", &Value::Null).unwrap();
    session.apply("edit.undo", &Value::Null).unwrap();
    assert!(h.state().session.revision() != revision);
    let state = settle(&mut h);
    assert_eq!(state["comparison"]["counts"], json!({"added":0,"removed":0,"changed":0}), "{state}");
    assert_eq!(std::fs::read(&copy).unwrap(), saved);
}

/// Choosing a row brings its object into view. While the canvas shows the earlier version,
/// editing waits; closing the card ends that.
#[test]
fn a_row_moves_the_view_and_the_earlier_board_cannot_be_edited() {
    let (mut h, _folder, copy) = board_and_copy();
    edit(&mut h, DELETE_TRACKS, |board| json!({"tracks":[board.tracks()[0].id]}));
    open(&mut h, &copy).unwrap();
    let state = settle(&mut h);
    let row = &state["comparison"]["changes"][0];
    assert_eq!((&row["kind"], &row["change"]), (&json!("track"), &json!("removed")));
    let before = h.state().views.active.camera.center();
    click(&mut h, &format!("board_compare:change:track:{}", row["id"].as_str().unwrap()));
    let center = h.state().views.active.camera.center();
    assert_ne!(center, before);
    assert!((center.x_nm - 3_500_000).abs() < 100_000 && (center.y_nm - 2_000_000).abs() < 100_000, "{center:?}");

    let idle = |h: &App| !crate::board_clipboard::busy(&h.state().views.active.board);
    assert!(idle(&h));
    h.state_mut().views.active.board.compare.shown = Shown::Earlier;
    h.run();
    assert!(!idle(&h));
    assert_eq!(h.state().views.active.board.compare.inspect()["shown"], "earlier");
    click(&mut h, "board_compare:close");
    assert!(idle(&h));
    assert_eq!(h.state().views.active.board.compare.inspect(), Value::Null);
}

/// A missing file and a project without this board are explained in the card. A later good copy
/// clears the message.
#[test]
fn copies_that_cannot_be_compared_are_explained() {
    let (mut h, folder, copy) = board_and_copy();
    open(&mut h, &folder.path().join("missing.pc")).unwrap();
    assert!(open(&mut h, &copy).unwrap_err().contains("Finish opening"), "one copy is read at a time");
    let state = settle(&mut h);
    assert!(state["error"].as_str().unwrap().contains("missing.pc"), "{state}");

    let mut other = Session::default();
    other.apply("project.new", &json!({"create_board":true})).unwrap();
    let unrelated = std::fs::canonicalize(folder.path()).unwrap().join("unrelated.pc");
    pcbcraft_storage::conversion::create(other.snapshot().unwrap(), &unrelated, Encoding::Zip).unwrap();
    open(&mut h, &unrelated).unwrap();
    let state = settle(&mut h);
    assert!(state["error"].as_str().unwrap().contains("does not have this board"), "{state}");
    assert_eq!(state["comparison"], Value::Null);

    open(&mut h, &copy).unwrap();
    let state = settle(&mut h);
    assert_eq!((&state["error"], &state["comparison"]["counts"]["changed"]), (&Value::Null, &json!(0)), "{state}");
}

/// Arcs in an outline are marked along their curve, and a value reads in the display unit.
#[test]
fn marks_follow_arcs_and_values_use_the_display_unit() {
    use pcbcraft_engine::{
        board::{arc::Direction, drawing::DrawingArc},
        schematic::Point,
    };
    let at = |x_nm, y_nm| Point { x_nm, y_nm };
    let (id, layer) = (uuid::Uuid::from_u128(1), uuid::Uuid::from_u128(2));
    let mut drawing: pcbcraft_engine::board::drawing::Drawing =
        serde_json::from_value(json!({"id":id,"layer":layer,"points":[at(1_000_000, 0), at(-1_000_000, 0)],"closed":true})).unwrap();
    drawing.arcs = vec![DrawingArc { edge: 0, center: at(0, 0), direction: Direction::Clockwise }];
    let outline = marks::outline_for_test(&drawing);
    assert!(outline.len() > 30, "{outline:?}");
    let radius = |point: &Point| (point.x_nm as f64).hypot(point.y_nm as f64);
    assert!(outline[..outline.len() - 1].iter().all(|point| (radius(point) - 1e6).abs() < 2.), "{outline:?}");
    assert_eq!((outline.first(), outline.last()), (Some(&at(1_000_000, 0)), Some(&at(1_000_000, 0))));

    let h = crate::tests::fill_harness();
    let project = h.state().session.project().unwrap();
    let board = project.board_view(project.board_target().unwrap()).unwrap();
    let text = |name: &str, value: Value| value_text(name, &value, board, Unit::Mm);
    assert_eq!(text("width_nm", json!(250_000)), "0.25 mm");
    assert_eq!(text("at", json!({"x_nm":1_500_000,"y_nm":-200_000})), "1.5 mm, -0.2 mm");
    assert_eq!(text("rotation", json!(90)), "90°");
    assert_eq!(text("points", json!([1, 2, 3])), "3 points");
    let front = board.layers()[0].clone();
    assert_eq!(text("layer", json!(front.id)), front.name);
    assert_eq!(property_name("diameter_nm"), "Diameter");
}

#[test]
fn the_card_names_the_copy_by_its_folder_and_file() {
    let copy = Path::new("backup").join("monday").join("board.pc");
    assert_eq!(short_path(&copy), Path::new("monday").join("board.pc").display().to_string());
    assert_eq!(short_path(Path::new("board.pc")), "board.pc");
}
