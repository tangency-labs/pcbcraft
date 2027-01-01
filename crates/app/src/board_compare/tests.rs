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
    let report = session.execute(command, &params).unwrap();
    let accepted = report["teardrops"]["rejected"].as_array().is_none_or(Vec::is_empty);
    assert!(accepted, "{command}: {report}");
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

/// The card opens without a picker. Only a saved source needs a file.
#[test]
fn schematic_sources_do_not_change_the_open_board() {
    let (mut h, _folder, copy) = board_and_copy();
    let (ctx, view) = (h.ctx.clone(), h.state().views.active.id());
    let snapshot = h.state().session.snapshot().unwrap();
    h.state_mut().compare_board(&ctx, view, None).unwrap();
    click(&mut h, "board_compare:source");
    click(&mut h, "board_compare:source:outstanding");
    let pending = settle(&mut h);
    assert_eq!(pending["source"], "outstanding");
    assert!(pending["path"].is_null());
    assert!(pending["comparison"]["counts"].is_object() || pending["error"].as_str().is_some_and(|error| error.contains("baseline")));
    click(&mut h, "board_compare:source");
    click(&mut h, "board_compare:source:saved");
    h.state_mut().views.active.board.compare.read(&ctx, Some(copy), None).unwrap();
    let saved = settle(&mut h);
    assert_eq!(saved["source"], "saved");
    assert!(saved["comparison"]["counts"].is_object() || saved["error"].as_str().is_some_and(|error| error.contains("baseline")));
    assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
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

/// The Browser and direct requests must not propose changes from hidden current positions.
#[test]
fn board_batch_renumber_waits_for_the_current_board() {
    use egui_kittest::kittest::Queryable;

    let (mut h, _folder, copy) = board_and_copy();
    open(&mut h, &copy).unwrap();
    settle(&mut h);
    h.state_mut().views.active.board.compare.shown = Shown::Earlier;
    h.run();
    let view = h.state().views.active.id();
    assert!(h.state_mut().begin_board_renumber(view).is_err());
    assert!(matches!(h.state().dialog, Dialog::None));

    let project = h.state().session.project().unwrap();
    let board = project.board_view(project.board_target().unwrap()).unwrap();
    h.get_by_label(&format!("Board {}", board.name())).click_secondary();
    h.run();
    let targets = automation::targets(&h.ctx);
    let item = targets.iter().find(|item| item.name.ends_with(":renumber_references")).unwrap();
    assert!(!item.enabled);
}

/// Hold the report back to exercise the replacement interval without racing a worker.
#[test]
fn board_batch_renumber_blocks_pending_and_restored_earlier_reports() {
    use egui_kittest::kittest::{NodeT, Queryable};

    let (mut h, _folder, copy) = board_and_copy();
    edit(&mut h, SET_FOOTPRINT_TRANSFORM, |board| {
        let first = board.footprints().min_by_key(|fp| fp.position.x_nm).unwrap();
        json!({"footprint":first.id,"x_nm":0,"y_nm":4_000_000,"rotation":0,"side":"front"})
    });
    open(&mut h, &copy).unwrap();
    settle(&mut h);
    let view = h.state().views.active.id();
    let revision = h.state().session.revision();
    let compare = &mut h.state_mut().views.active.board.compare;
    compare.shown = Shown::Earlier;
    let report = compare.report.take().unwrap();
    assert!(!compare.shows_earlier());
    assert!(h.state_mut().begin_board_renumber(view).is_err());
    assert!(matches!(h.state().dialog, Dialog::None));

    h.state_mut().views.active.board.compare.shown = Shown::Current;
    h.state_mut().begin_board_renumber(view).unwrap();
    h.run();
    assert!(!h.get_by_label("Apply").accesskit_node().is_disabled());
    h.state_mut().views.active.board.compare.shown = Shown::Earlier;
    for next in [None, Some(report)] {
        h.state_mut().views.active.board.compare.report = next;
        h.run();
        assert!(h.get_by_label("Apply").accesskit_node().is_disabled());
        assert!(h.query_by_label("Preview again").is_none());
        assert_eq!(h.state().session.revision(), revision);
    }
    edit(&mut h, DELETE_TRACKS, |board| json!({"tracks":[board.tracks()[0].id]}));
    settle(&mut h);
    assert!(h.query_by_label("Preview again").is_none());
    assert!(h.get_by_label("Apply").accesskit_node().is_disabled());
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
/// clears the message. A copy that cannot be opened leaves the one before it in use, and its
/// message stays while that comparison catches up with an edit.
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

    open(&mut h, &folder.path().join("missing.pc")).unwrap();
    edit(&mut h, DELETE_TRACKS, |board| json!({"tracks":[board.tracks()[0].id]}));
    let state = settle(&mut h);
    assert_eq!(state["comparison"]["counts"]["removed"], 1, "{state}");
    assert!(state["error"].as_str().unwrap().contains("missing.pc"), "{state}");
}

/// A command can start a tool while the earlier board is shown. The canvas then returns to the
/// current board, and the earlier one cannot be chosen until the tool ends.
#[test]
fn a_tool_works_on_the_current_board() {
    let (mut h, _folder, copy) = board_and_copy();
    open(&mut h, &copy).unwrap();
    settle(&mut h);
    let shown = |h: &App| h.state().views.active.board.compare.shown;
    h.state_mut().views.active.board.compare.shown = Shown::Earlier;
    h.run();
    h.state_mut().start_measure();
    h.run();
    assert!(crate::board_clipboard::editing(&h.state().views.active.board));
    assert_eq!(shown(&h), Shown::Current);

    click(&mut h, "board_compare:shown");
    click(&mut h, "board_compare:shown:earlier");
    assert_eq!(shown(&h), Shown::Current);
    assert!(h.state().message.as_ref().unwrap().contains("current tool"));
    h.state_mut().views.active.cancel_gesture();
    click(&mut h, "board_compare:shown");
    click(&mut h, "board_compare:shown:earlier");
    assert_eq!(shown(&h), Shown::Earlier);
}

/// The Test Points form shows its points on the current board, so opening it leaves the earlier one.
#[test]
fn test_points_open_on_the_current_board() {
    let (mut h, _folder, copy) = board_and_copy();
    open(&mut h, &copy).unwrap();
    settle(&mut h);
    h.state_mut().views.active.board.compare.shown = Shown::Earlier;
    h.run();
    h.state_mut().begin_choose_test_points();
    h.run();
    assert!(matches!(h.state().dialog, crate::Dialog::TestPoints(_)));
    assert_eq!(h.state().views.active.board.compare.shown, Shown::Current);
}

/// A place chosen in a report of the current board returns the canvas to that board, so the
/// objects can be seen and are selected.
#[test]
fn a_reported_place_is_shown_on_the_current_board() {
    let (mut h, _folder, copy) = board_and_copy();
    open(&mut h, &copy).unwrap();
    settle(&mut h);
    h.state_mut().views.active.board.compare.shown = Shown::Earlier;
    h.run();
    let app = h.state_mut();
    let target = app.views.active.board.target.unwrap();
    let track = app.session.project().unwrap().board_view(target).unwrap().tracks()[0].clone();
    app.focus_reported_items(track.start, target, &[track.id.to_string()]);
    h.run();
    let board = &h.state().views.active.board;
    assert_eq!(board.compare.shown, Shown::Current);
    assert!(board.tracks.selected.contains(&track.id));
}

/// The Modify tools and their keys act on the selection of the current board, so they wait
/// while the canvas shows the earlier one.
#[test]
fn selected_parts_stay_put_while_the_earlier_board_is_shown() {
    let (mut h, _folder, copy) = board_and_copy();
    open(&mut h, &copy).unwrap();
    settle(&mut h);
    let parts: Vec<String> = {
        let project = h.state().session.project().unwrap();
        let board = project.board_view(project.board_target().unwrap()).unwrap();
        board.footprints().map(|footprint| footprint.id).take(2).collect()
    };
    assert_eq!(parts.len(), 2);
    h.state_mut().views.active.board.selection = parts.iter().cloned().collect();
    h.run();
    let enabled = |h: &mut App| -> Vec<bool> {
        click(h, "toolbar:Modify:menu");
        let ctx = h.ctx.clone();
        let targets = h.state_mut().automation_command(&ctx, "ui.handles", &json!({"window":0,"prefix":"toolbar:Modify:"})).unwrap();
        let targets = targets["handles"].as_array().unwrap().clone();
        let state = ["Move", "menu:Align to Left", "menu:Swap Parts", "menu:Tidy Reference Text"].map(|tool| {
            let name = format!("toolbar:Modify:{tool}");
            targets.iter().find(|target| target["name"] == name).unwrap_or_else(|| panic!("{name}: {targets:?}"))["enabled"] == true
        });
        h.key_press(egui::Key::Escape);
        h.run();
        state.to_vec()
    };
    assert_eq!(enabled(&mut h), [true; 4]);
    h.state_mut().views.active.board.selection = parts.iter().cloned().collect();
    h.state_mut().views.active.board.compare.shown = Shown::Earlier;
    h.run();
    assert_eq!(enabled(&mut h), [false; 4]);

    h.state_mut().views.active.board.selection = [parts[0].clone()].into();
    let revision = h.state().session.revision();
    for key in [egui::Key::R, egui::Key::F, egui::Key::M] {
        h.key_press(key);
        h.run();
    }
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().views.active.board.compare.shown, Shown::Earlier);
    h.state_mut().views.active.board.compare.shown = Shown::Current;
    h.run();
    h.key_press(egui::Key::R);
    h.run();
    assert_eq!(h.state().session.revision(), revision + 1, "the keys work again on the current board");
}

/// Delete pressed over the earlier board is dropped, not kept for the moment the current board
/// is shown again, and Keep layout waits like the other edits.
#[test]
fn delete_over_the_earlier_board_leaves_the_current_one_alone() {
    let (mut h, _folder, copy) = board_and_copy();
    open(&mut h, &copy).unwrap();
    settle(&mut h);
    let tracks = |h: &App| -> Vec<uuid::Uuid> {
        let project = h.state().session.project().unwrap();
        project.board_view(project.board_target().unwrap()).unwrap().tracks().iter().map(|track| track.id).collect()
    };
    let before = tracks(&h);
    let follow = "Turn parts with their dimension-connected group";
    assert!(crate::tests::ribbon_enabled(&mut h, follow, "Place", "Keep layout"));
    h.state_mut().views.active.board.compare.shown = Shown::Earlier;
    h.run();
    assert!(!crate::tests::ribbon_enabled(&mut h, follow, "Place", "Keep layout"));
    for key in [egui::Key::Delete, egui::Key::Backspace] {
        h.state_mut().views.active.board.tracks.selected = [before[0]].into();
        h.key_press(key);
        h.run();
    }
    h.state_mut().views.active.board.compare.shown = Shown::Current;
    h.run();
    assert_eq!(tracks(&h), before);
    h.state_mut().views.active.board.tracks.selected = [before[0]].into();
    h.run();
    h.key_press(egui::Key::Delete);
    h.run();
    assert_eq!(tracks(&h).len(), before.len() - 1, "Delete works again on the current board");
}

/// The pour buttons and keys wait too: pours would change the current board out of sight.
#[test]
fn pours_wait_for_the_current_board() {
    let (mut h, _folder, copy) = board_and_copy();
    open(&mut h, &copy).unwrap();
    settle(&mut h);
    let poured = |h: &App| {
        let project = h.state().session.project().unwrap();
        project.board_view(project.board_target().unwrap()).unwrap().zone_fill_enabled()
    };
    let fill = "Fill zone outlines with copper";
    assert!(crate::tests::ribbon_enabled(&mut h, fill, "Board", "Pour copper"));
    let before = poured(&h);
    h.state_mut().views.active.board.compare.shown = Shown::Earlier;
    h.run();
    assert!(!crate::tests::ribbon_enabled(&mut h, fill, "Board", "Pour copper"));
    assert!(!crate::tests::ribbon_enabled(&mut h, "Remove poured copper and keep zone outlines", "Board", "Remove pours"));
    h.key_press(egui::Key::B);
    h.run();
    assert!(matches!(h.state().dialog, crate::Dialog::None));
    h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::B);
    h.run();
    assert_eq!(poured(&h), before);
    h.state_mut().views.active.board.compare.shown = Shown::Current;
    h.run();
    assert!(matches!(h.state().dialog, crate::Dialog::None), "no pour was kept for later");
    assert!(crate::tests::ribbon_enabled(&mut h, fill, "Board", "Pour copper"));
}

/// Saved teardrops stop the canvas of a board that can be edited, but not this view of one.
#[test]
fn an_earlier_board_with_teardrops_is_drawn() {
    use egui_kittest::kittest::Queryable;
    use pcbcraft_engine::board::teardrop::{EDIT_TEARDROPS, Length, Parameters, Record};
    let (mut h, folder, _) = board_and_copy();
    let rules = pcbcraft_engine::board::rules::Values { clearance_nm: 35_000, ..Default::default() };
    edit(&mut h, pcbcraft_engine::SET_RULES, |board| json!({"board":board.target.board,"rules":rules}));
    edit(&mut h, pcbcraft_engine::ADD_VIA, |_| json!({"at":{"x_nm":2_000_000,"y_nm":2_000_000},"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    edit(&mut h, EDIT_TEARDROPS, |board| {
        let parameters = Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 100, max_width_nm: None };
        let record = Record { id: uuid::Uuid::from_u128(7), via: board.vias()[0].id, track: board.tracks()[0].id, parameters };
        json!({"board":board.target.board,"edits":{"add":[record],"remove":[]}})
    });
    let copy = std::fs::canonicalize(folder.path()).unwrap().join("teardrops.pc");
    pcbcraft_storage::conversion::create(h.state().session.snapshot().unwrap(), &copy, Encoding::Zip).unwrap();
    h.state_mut().session.apply("edit.undo", &Value::Null).unwrap();
    open(&mut h, &copy).unwrap();
    let state = settle(&mut h);
    assert_eq!(state["comparison"]["changes"][0]["kind"], "teardrop", "{state}");
    h.state_mut().views.active.board.compare.shown = Shown::Earlier;
    h.run();
    h.get_by_label("The earlier version has teardrops, which are not drawn.");
    assert!(h.query_by_label_contains("pcb.edit_teardrops").is_none());
}

/// A live client gets the card in place of the other checks, also from a hidden window, and
/// each pad of a moved part hides with its layer.
#[test]
fn a_hidden_window_finishes_the_comparison() {
    let (mut h, _folder, copy) = board_and_copy();
    edit(&mut h, SET_FOOTPRINT_TRANSFORM, |board| {
        let footprint = board.footprints().next().unwrap();
        json!({"footprint":footprint.id,"x_nm":footprint.position.x_nm,"y_nm":footprint.position.y_nm + 1_000_000,"rotation":90,"side":"front"})
    });
    h.state_mut().views.active.board.drc.open = true;
    open(&mut h, &copy).unwrap();
    assert!(!h.state().views.active.board.drc.open);
    let ctx = h.ctx.clone();
    for _ in 0..500 {
        h.state_mut().native_project_tick(&ctx, std::time::Duration::ZERO);
        if h.state().views.active.board.compare.report.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let report = h.state().views.active.board.compare.report.clone().unwrap();
    let project = h.state().session.project().unwrap();
    let board = project.board_view(project.board_target().unwrap()).unwrap();
    let hidden = board.layers().iter().map(|layer| layer.id.to_string()).collect();
    let marks = &report.rows[0].after;
    assert!(marks.len() > 1);
    assert_eq!(marks.iter().filter(|mark| !mark.hidden(&hidden)).count(), 1, "only the box around the part is left");
    assert!(marks.iter().all(|mark| !mark.hidden(&Default::default())));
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

/// Ordinary desktop saves must retain pre-upgrade accepted footprint pins until a later board
/// acceptance replaces the live baseline.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn saved_design_retains_original_accepted_pins_across_desktop_save() {
    use pcbcraft_engine::{
        APPLY_UPDATE, ASSIGN_FOOTPRINT, INITIALIZE_UPDATE_BASELINE, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR, PLACE_SYMBOL, PREVIEW_UPDATE,
        library::sources,
        persistence::{encode_documents, encode_packed, encode_packed_documents},
    };
    let mut base = Session::default();
    base.apply("project.new", &json!({"create_board":true})).unwrap();
    let symbol = base.libraries().symbol("starter", "led", 2).unwrap();
    let digest = sources::symbol_digest(&symbol).unwrap();
    base.apply(
        PLACE_SYMBOL,
        &json!({"library":"starter","definition":"led","definition_revision":2,"definition_digest":digest,
            "x_nm":0,"y_nm":0,"expected_revision":base.revision()}),
    )
    .unwrap();
    let id = base.project().unwrap().components().next().unwrap().id();
    base.apply(
        ASSIGN_FOOTPRINT,
        &json!({"component":id,"library":"starter","definition":"led-0402","definition_revision":4,
            "mapping":{"1":"2","2":"1"},"expected_revision":base.revision()}),
    )
    .unwrap();
    base.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":id,"x_nm":0,"y_nm":0,"expected_revision":base.revision()})).unwrap();
    base.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":base.revision()})).unwrap();
    let original = base.snapshot().unwrap();

    // Build a saved copy with altered content at the original `starter:led-0402 v4` pin.
    let mut docs = encode_documents(original.clone()).unwrap();
    let pin_path = "library/footprints/starter/led-0402.r4.json";
    let mut footprint: Value = serde_json::from_slice(docs.get(pin_path).unwrap()).unwrap();
    let width = footprint["pads"][0]["width_nm"].as_i64().unwrap();
    footprint["pads"][0]["width_nm"] = json!(width + 100_000);
    docs.insert(pin_path.to_owned(), serde_json::to_vec(&footprint).unwrap());

    let folder = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(folder.path()).unwrap();
    let legacy = root.join("legacy.pc");
    let changed = root.join("changed.pc");
    std::fs::write(&legacy, encode_packed(original).unwrap()).unwrap();
    std::fs::write(&changed, encode_packed_documents(docs).unwrap()).unwrap();

    let mut h = crate::tests::fill_harness();
    h.set_size(egui::vec2(1600., 1050.));
    h.state_mut().automation.observing = true;
    let ctx = h.ctx.clone();
    let finish_file = |h: &mut App| {
        for _ in 0..500 {
            h.run_steps(1);
            if !h.state().files.busy() {
                h.run_steps(2);
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("file worker did not finish");
    };

    let revision = h.state().session.revision();
    h.state_mut().files.open_path(legacy, revision, &ctx).unwrap();
    finish_file(&mut h);
    assert!(h.state().files.design_upgrade().is_some(), "opening migrated legacy pins");
    {
        let app = h.state_mut();
        app.views.active.switch(crate::editor_view::Workspace::Board, &app.session);
    }
    h.run();

    // Perform an ordinary desktop Save; `self.saved` is replaced without a new board acceptance.
    h.state_mut().save_project_file(None, &ctx);
    finish_file(&mut h);
    assert!(!h.state().files.dirty(&h.state().session));
    assert!(h.state().files.design_upgrade().is_some(), "ordinary save must retain pre-upgrade pins");

    // Rebuilding a Saved schematic comparison after Save still checks the original `starter` pin.
    let view = h.state().views.active.id();
    h.state_mut().compare_board(&ctx, view, None).unwrap();
    click(&mut h, "board_compare:source");
    click(&mut h, "board_compare:source:saved");
    h.state_mut().views.active.board.compare.read(&ctx, Some(changed), None).unwrap();
    let after_save = settle(&mut h);
    assert_eq!(after_save["comparison"]["counts"]["Footprint definitions"], 1, "{after_save}");
    let rows = h.state().views.active.board.compare.review.as_ref().unwrap().category_rows("Footprint definitions");
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].0, "starter:led-0402 v4", "{rows:?}");
    assert!(rows[0].1.contains("\"different_content\""), "{rows:?}");

    // A subsequent board acceptance publishes a new baseline and retires the opening pin override.
    {
        let session = &mut h.state_mut().session;
        let rev = session.revision();
        session.apply(PLACE_RESISTOR, &json!({"x_nm":20_000_000,"y_nm":0,"expected_revision":rev})).unwrap();
        let added = session.project().unwrap().components().last().unwrap().id();
        let rev = session.revision();
        session
            .apply(
                ASSIGN_FOOTPRINT,
                &json!({"component":added,"library":"basic-components","definition":"resistor-0402","definition_revision":4,
                    "mapping":{"1":"1","2":"2"},"expected_revision":rev}),
            )
            .unwrap();
        let rev = session.revision();
        let preview = session.execute(PREVIEW_UPDATE, &json!({"expected_revision":rev})).unwrap();
        let token = preview["board_update_preview"]["plan_token"].clone();
        let rev = session.revision();
        session.apply(APPLY_UPDATE, &json!({"plan_token":token,"expected_revision":rev})).unwrap();
    }
    let after_accept = settle(&mut h);
    assert!(after_accept["comparison"]["counts"]["Footprint definitions"].as_u64().unwrap() >= 1, "{after_accept}");
    let rows = h.state().views.active.board.compare.review.as_ref().unwrap().category_rows("Footprint definitions");
    assert!(rows.iter().all(|(label, _)| !label.starts_with("starter:")), "{rows:?}");
}
