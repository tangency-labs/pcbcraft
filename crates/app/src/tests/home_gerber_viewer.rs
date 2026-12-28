//! Home › Quick tools › Gerber Viewer (#1722): the card opens the Manufacturing package picker
//! from Home. Home stays up until a package has loaded, and neither the open project, its
//! history nor the recent projects change.

use super::*;

/// The live target of the Gerber Viewer card.
const TILE: &str = "home:gerber_viewer_tile";

/// Write a real fabrication ZIP, taken from a fixture board's own export, into `dir`.
fn package(dir: &std::path::Path) -> std::path::PathBuf {
    let h = super::manufacturing::pending_canvas_export();
    let path = dir.join("fabrication.zip");
    std::fs::write(&path, h.state().fabrication_exports.captured.as_ref().unwrap().1.bytes()).unwrap();
    path
}

/// Resolve a live handle to its displayed position and send an ordinary pointer click.
fn click_handle(h: &mut Harness<'_, PcbApp>, handle: &str) {
    let ctx = h.ctx.clone();
    let point = h.state_mut().automation_command(&ctx, "ui.at", &json!({"window":0,"handle":handle})).unwrap();
    let at = egui::pos2(point["x"].as_f64().unwrap() as f32, point["y"].as_f64().unwrap() as f32);
    h.hover_at(at);
    h.run_steps(1);
    let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.input_mut().events.extend([button(true), button(false)]);
    h.run_steps(2);
}

/// Click the Gerber Viewer card with the file picker answering `choice`, `None` for Cancel, and
/// run frames until the package worker has reported.
fn choose(h: &mut Harness<'_, PcbApp>, choice: Option<std::path::PathBuf>) {
    h.state().manufacturing_files.stand_in_pick(choice);
    click_handle(h, TILE);
    for _ in 0..500 {
        h.run();
        if h.state().manufacturing_files.idle() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(h.state().manufacturing_files.idle(), "the package worker did not finish");
    h.run();
}

/// What the focused view's Manufacturing review reports, or null when it shows something else.
fn shown(app: &PcbApp) -> Value {
    let id = app.views.active.id();
    app.views.active.manufacturing.as_ref().map_or(Value::Null, |state| state.inspect(&app.manufacturing_files, &app.manufacturing_checks, id))
}

/// From a fresh launch the card opens a PCBcraft package in Manufacturing. No project, recent
/// entry or save question appears, and Home and the review are both still there afterwards.
#[test]
fn gerber_viewer_opens_a_package_from_a_fresh_launch_without_a_project() {
    let dir = tempfile::tempdir().unwrap();
    let path = package(dir.path());
    let mut h = startup_harness();
    h.set_size(egui::vec2(1400.0, 900.0));
    h.state_mut().automation.observing = true;
    h.run();
    assert!(h.state().home && h.state().session.project().is_none());
    h.get_by_label("Quick tools");
    h.get_by_label("Gerber Viewer");
    let ctx = h.ctx.clone();
    let targets = h.state_mut().automation_command(&ctx, "ui.handles", &json!({"window":0,"prefix":TILE})).unwrap();
    assert_eq!(targets["handles"][0]["enabled"], true, "{targets}");
    let recents = h.state().files.recent.entries().len();

    choose(&mut h, Some(path));
    assert!(!h.state().home);
    assert_eq!(shown(h.state())["package"]["filename"], "fabrication.zip");
    assert!(shown(h.state())["error"].is_null());
    assert!(h.state().session.project().is_none());
    assert_eq!(h.state().files.recent.entries().len(), recents);
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    h.get_by_label("No project open");

    click(&mut h, "Home");
    assert!(h.state().home);
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(h.state().session.project().is_none());
    assert_eq!(h.state().files.recent.entries().len(), recents);
    h.get_by_label("Gerber Viewer");
    click(&mut h, "Back to the workspace");
    assert!(!h.state().home);
    assert_eq!(shown(h.state())["package"]["filename"], "fabrication.zip");
}

/// Cancelling the picker, or choosing a file that is not a PCBcraft package, keeps Home up with
/// the reason in the status bar and leaves the project's view as it was. The card works again.
#[test]
fn cancelling_or_a_bad_file_leaves_home_and_the_project_as_they_were() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness();
    h.state_mut().automation.observing = true;
    resistor_at_origin(&mut h);
    let view = h.state().views.active.id();
    open_home(&mut h);
    let before = h.state().session.snapshot().unwrap();

    choose(&mut h, None);
    assert!(h.state().home);
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    assert!(shown(h.state()).is_null());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));

    let invalid = dir.path().join("not-a-package.zip");
    std::fs::write(&invalid, b"invalid").unwrap();
    choose(&mut h, Some(invalid));
    assert!(h.state().home);
    assert!(h.state().message.as_deref().is_some_and(|message| message.contains("Invalid fabrication ZIP")), "{:?}", h.state().message);
    assert!(h.query_all_by_label_contains("Invalid fabrication ZIP").next().is_some(), "the reason shows on Home");
    assert!(shown(h.state()).is_null());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert!(h.state().files.recent.entries().is_empty());

    click(&mut h, "Back to Untitled");
    assert_eq!(h.state().views.active.id(), view);
    h.get_by_label("Fit schematic");

    open_home(&mut h);
    choose(&mut h, Some(package(dir.path())));
    assert!(!h.state().home);
    assert_eq!(shown(h.state())["package"]["filename"], "fabrication.zip");
}

/// A package opened while the project has unsaved edits leaves the project, its edits and its
/// Undo history alone: back in the schematic, Undo still removes the last placed part.
#[test]
fn a_package_opened_beside_unsaved_edits_keeps_the_project_and_its_undo_history() {
    let dir = tempfile::tempdir().unwrap();
    let path = package(dir.path());
    let mut h = harness();
    h.state_mut().automation.observing = true;
    resistor_at_origin(&mut h);
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    open_home(&mut h);

    choose(&mut h, Some(path));
    assert!(!h.state().home);
    assert_eq!(shown(h.state())["package"]["filename"], "fabrication.zip");
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().session.project().unwrap().name, "Untitled");
    assert!(h.state().files.recent.entries().is_empty());
    assert!(matches!(h.state().dialog, Dialog::None));

    let ctx = h.ctx.clone();
    h.state_mut().enter_workspace(&ctx, "schematic", pcbcraft_chrome::workspace::Placement::Here).unwrap();
    h.run();
    h.get_by_label("Fit schematic");
    assert_eq!(h.state().session.project().unwrap().symbols().len(), 1);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(h.state().session.project().unwrap().symbols().len(), 0);
}

/// The Quick tools card stays inside the page at wide and narrow window widths, and still opens
/// a package from the narrowest one.
#[test]
fn quick_tools_stay_usable_at_narrow_widths() {
    let dir = tempfile::tempdir().unwrap();
    let path = package(dir.path());
    let mut h = startup_harness();
    h.state_mut().automation.observing = true;
    for width in [1920.0, 1000.0, 420.0, 320.0] {
        h.set_size(egui::vec2(width, 700.0));
        h.run();
        h.get_by_label("Quick tools");
        let tile = h.get_by_label("Gerber Viewer").rect();
        assert!(tile.left() >= 0.0 && tile.right() <= width, "{width}: {tile:?}");
        assert!(tile.width() <= Tokens::get().file_tile_max_width + 0.1 && tile.height() <= 68.1, "{width}: {tile:?}");
    }
    h.get_by_label("Gerber Viewer").scroll_to_me();
    h.run();
    choose(&mut h, Some(path));
    assert!(!h.state().home);
    assert_eq!(shown(h.state())["package"]["filename"], "fabrication.zip");
}

/// Deliver the export's save while Home is up and return where the ZIP was written.
fn save_export(h: &mut Harness<'_, PcbApp>, dir: &std::path::Path) -> std::path::PathBuf {
    let path = dir.join("canvas.zip");
    std::fs::write(&path, h.state().fabrication_exports.captured.as_ref().unwrap().1.bytes()).unwrap();
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(path.clone()))).unwrap();
    h.run();
    assert!(h.state().fabrication_exports.auto_open_pending(), "{:?}", h.state().message);
    path
}

/// A package that finishes loading after the user went back to the project does not take over
/// the editor: the schematic keeps its view, no package is installed and the status bar says why.
#[test]
fn a_package_that_loads_after_home_was_left_does_not_take_over_the_editor() {
    let dir = tempfile::tempdir().unwrap();
    let path = package(dir.path());
    let mut h = harness();
    h.state_mut().automation.observing = true;
    resistor_at_origin(&mut h);
    let view = h.state().views.active.id();
    open_home(&mut h);
    let ctx = h.ctx.clone();
    h.state().manufacturing_files.stand_in_pick(Some(path));
    h.state_mut().open_gerber_viewer(&ctx).unwrap();
    let deliver = h.state_mut().manufacturing_files.hold_ready_read().unwrap();
    click(&mut h, "Back to Untitled");
    assert!(!h.state().home);
    deliver();
    h.run();
    assert!(h.state().manufacturing_files.idle());
    assert!(!h.state().home);
    assert_eq!(h.state().views.active.id(), view);
    assert!(shown(h.state()).is_null(), "{}", shown(h.state()));
    assert!(h.state().message.as_deref().is_some_and(|message| message.contains("Home was closed")), "{:?}", h.state().message);
    h.get_by_label("Fit schematic");
}

/// A fabrication ZIP saved after the card was chosen keeps its automatic review: once the
/// chosen package has opened, the newly saved ZIP opens in Manufacturing as it would have.
#[test]
fn an_export_saved_after_the_card_was_chosen_keeps_its_automatic_review() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = super::manufacturing::pending_canvas_export();
    let path = dir.path().join("fabrication.zip");
    std::fs::write(&path, h.state().fabrication_exports.captured.as_ref().unwrap().1.bytes()).unwrap();
    open_home(&mut h);
    let ctx = h.ctx.clone();
    h.state().manufacturing_files.stand_in_pick(Some(path));
    h.state_mut().open_gerber_viewer(&ctx).unwrap();
    let deliver = h.state_mut().manufacturing_files.hold_ready_read().unwrap();
    save_export(&mut h, dir.path());
    assert!(h.state().home);
    deliver();
    h.run();
    assert!(!h.state().home);
    for _ in 0..500 {
        h.run();
        if shown(h.state())["package"]["filename"] == "canvas.zip" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(shown(h.state())["package"]["filename"], "canvas.zip", "{:?}", h.state().message);
    assert!(!h.state().fabrication_exports.auto_open_pending());
}

/// A review that was already waiting is superseded only when the chosen package opens. A
/// cancelled picker leaves it waiting, and Last export still knows the saved ZIP afterwards.
#[test]
fn a_waiting_review_is_superseded_only_when_the_chosen_package_opens() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = super::manufacturing::pending_canvas_export();
    h.state_mut().automation.observing = true;
    let path = dir.path().join("fabrication.zip");
    std::fs::write(&path, h.state().fabrication_exports.captured.as_ref().unwrap().1.bytes()).unwrap();
    open_home(&mut h);
    let saved = save_export(&mut h, dir.path());

    choose(&mut h, None);
    assert!(h.state().home);
    assert!(h.state().fabrication_exports.auto_open_pending(), "a cancelled picker keeps the waiting review");

    choose(&mut h, Some(path));
    assert!(!h.state().home);
    assert_eq!(shown(h.state())["package"]["filename"], "fabrication.zip");
    assert!(!h.state().fabrication_exports.auto_open_pending());
    assert_eq!(h.state().fabrication_exports.latest(&h.state().session), Some(saved.as_path()));
    h.run_steps(3);
    assert_eq!(shown(h.state())["package"]["filename"], "fabrication.zip");
}

/// Going back to Home does not revive a request from an earlier visit: a package that loads
/// then is not opened, Home stays up, the status bar says why and the card works again.
#[test]
fn a_package_from_an_earlier_visit_to_home_is_not_opened_on_a_later_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = package(dir.path());
    let mut h = harness();
    h.state_mut().automation.observing = true;
    resistor_at_origin(&mut h);
    open_home(&mut h);
    let ctx = h.ctx.clone();
    h.state().manufacturing_files.stand_in_pick(Some(path.clone()));
    h.state_mut().open_gerber_viewer(&ctx).unwrap();
    let deliver = h.state_mut().manufacturing_files.hold_ready_read().unwrap();
    click(&mut h, "Back to Untitled");
    open_home(&mut h);
    deliver();
    h.run();
    assert!(h.state().manufacturing_files.idle());
    assert!(h.state().home);
    assert!(shown(h.state()).is_null(), "{}", shown(h.state()));
    assert!(h.state().message.as_deref().is_some_and(|message| message.contains("Home was closed")), "{:?}", h.state().message);

    choose(&mut h, Some(path));
    assert!(!h.state().home);
    assert_eq!(shown(h.state())["package"]["filename"], "fabrication.zip");
}

/// A project that opens in the same tick as the package wins: the project is shown, the package
/// is not opened over it and the reason is still in the status bar after the project's own reset.
#[test]
fn a_project_opened_in_the_same_tick_keeps_the_package_out() {
    let dir = tempfile::tempdir().unwrap();
    let path = package(dir.path());
    let incoming = dir.path().join("incoming");
    let mut source = pcbcraft_engine::Session::default();
    source.apply("project.new", &json!({"name":"Incoming","create_board":true})).unwrap();
    let docs = pcbcraft_engine::persistence::encode_documents(source.snapshot().unwrap()).unwrap();
    pcbcraft_storage::save(&incoming, None, &docs, &mut |_| Ok(())).unwrap();
    let mut h = startup_harness();
    h.state_mut().automation.observing = true;
    h.run();
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.manufacturing_files.stand_in_pick(Some(path));
    app.open_gerber_viewer(&ctx).unwrap();
    // Both workers have finished before a single tick can poll either one.
    app.files.open_path_for_test(&incoming.join("project.json"), app.session.revision());
    app.manufacturing_files.wait_for_ready_read().unwrap();
    app.project_file_tick(&ctx);
    assert_eq!(app.session.project().unwrap().name, "Incoming");
    assert!(!app.home);
    assert!(app.manufacturing_files.idle());
    assert!(shown(app).is_null(), "{}", shown(app));
    assert!(app.message.as_deref().is_some_and(|message| message.contains("Home was closed")), "{:?}", app.message);
    h.run();
    assert!(shown(h.state()).is_null());
    assert_eq!(h.state().session.project().unwrap().name, "Incoming");
}
