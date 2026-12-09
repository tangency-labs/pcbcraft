//! Home's bundled example projects (#600): live targets, unsaved copies without a location,
//! the unsaved-changes question and fresh reopening, through the real file job and Save path.

use super::{recent_projects::finish_file, *};
use crate::{example_projects, unsaved::Then};

/// Show Home with live target collection on, large enough that the example cards are visible.
fn home_with_targets() -> Harness<'static, PcbApp> {
    let mut h = harness();
    h.set_size(egui::vec2(1600.0, 1000.0));
    h.state_mut().automation.observing = true;
    h.state_mut().show_home();
    h.run();
    h
}

/// The named live targets the last frame published, with whether each is enabled.
fn handles(h: &mut Harness<'_, PcbApp>) -> Vec<(String, bool)> {
    let ctx = h.ctx.clone();
    let targets = h.state_mut().automation_command(&ctx, "ui.handles", &json!({"window": 0, "prefix": "home:example:"})).unwrap();
    targets["handles"].as_array().unwrap().iter().map(|target| (target["name"].as_str().unwrap().to_owned(), target["enabled"] == true)).collect()
}

/// The accessible name of an example's Home card.
fn card(id: &str) -> String {
    format!("Open example {}", example_projects::find(id).unwrap().title)
}

/// Each example card is a live target named by its stable ID, and it is disabled while a file
/// job runs, as Open Project is.
#[test]
fn home_example_cards_publish_stable_live_targets() {
    let mut h = home_with_targets();
    let published = handles(&mut h);
    for example in &example_projects::EXAMPLES {
        assert!(published.contains(&(example.target(), true)), "missing {} in {published:?}", example.target());
        h.get_by_label(&card(example.id));
    }
    let revision = h.state().session.revision();
    let _release = h.state_mut().files.stall("open", None, revision);
    h.run_steps(2);
    let mut disabled = handles(&mut h);
    disabled.sort_unstable();
    let mut expected: Vec<_> = example_projects::EXAMPLES.iter().map(|example| (example.target(), false)).collect();
    expected.sort_unstable();
    assert_eq!(disabled, expected);
}

/// Clicking a card opens an unsaved copy with no location, like an Untitled project: Save is
/// refused to live clients, the editor's Save asks for a destination, and saving there gives the
/// copy a location; the saved folder holds the edited copy, not the compiled-in archive.
#[test]
fn opening_an_example_gives_an_unsaved_copy_that_save_asks_to_place() {
    let mut h = home_with_targets();
    h.get_by_label(&card("sensor-node")).click();
    h.run_steps(2);
    finish_file(&mut h);
    assert!(!h.state().home);
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().session.project().unwrap().name, "Sensor node · MCU and I²C");
    assert!(!h.state().files.dirty(&h.state().session));
    assert!(!h.state().files.has_location(&h.state().session));
    assert_eq!(h.state().file_notice.as_deref(), Some(example_projects::notice()));
    let files = h.state().files.inspect(&h.state().session);
    assert_eq!(files["last"]["operation"], "open_example", "{files}");
    assert_eq!(files["last"]["status"], "succeeded", "{files}");
    assert_eq!(files["last"]["path"], "example:sensor-node", "{files}");
    assert!(files["location"].is_null(), "{files}");
    assert!(h.state().files.recent.entries().is_empty(), "an example has no path to remember");

    let ctx = h.ctx.clone();
    let refused = h.state_mut().run_window_command(&ctx, "file.save", &json!({})).unwrap_err();
    assert!(refused.contains("hasn't been saved"), "{refused}");

    h.state_mut().run("project.rename", &json!({"name":"My edited sensor node"}));
    assert!(h.state().files.dirty(&h.state().session));
    let copy = h.state().session.snapshot().unwrap();
    h.state_mut().files.use_stand_in();
    h.state_mut().save_project_file(None, &ctx);
    assert!(h.state().files.stand_in_waiting());
    let files = h.state().files.inspect(&h.state().session);
    assert!(files["operation"]["destination"].is_null(), "a first save picks its destination: {files}");
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("My sensor node");
    h.state_mut().files.finish_stand_in(output.clone());
    finish_file(&mut h);
    assert!(!h.state().files.dirty(&h.state().session));
    assert!(h.state().files.has_location(&h.state().session));
    let saved = pcbcraft_storage::open(&output).unwrap();
    assert_eq!(saved.name, "My edited sensor node");
    crate::tests::assert_same_content(&copy, &saved);
    assert_eq!(example_projects::find("sensor-node").unwrap().decode().unwrap().name, "Sensor node · MCU and I²C");
    h.state_mut().run("edit.undo", &json!({}));
    assert!(h.state().files.dirty(&h.state().session), "Undo after saving differs from the saved user copy");
}

/// Over unsaved work an example card asks first: Cancel keeps the project and Home, and Don't
/// Save opens the original example, discarding the edits made to an earlier copy of it.
#[test]
fn reopening_an_example_over_edits_asks_then_restores_the_original() {
    let mut h = home_with_targets();
    let ctx = h.ctx.clone();
    h.state_mut().run_window_command(&ctx, "file.open_example", &json!({"example": "dual-led"})).unwrap();
    finish_file(&mut h);
    let original = example_projects::find("dual-led").unwrap().decode().unwrap();
    crate::tests::assert_same_content(&original, &h.state().session.snapshot().unwrap());
    assert!(!h.state().files.dirty(&h.state().session));
    h.state_mut().run_window_command(&ctx, "file.open_example", &json!({"example":"sensor-node"})).unwrap();
    finish_file(&mut h);
    h.state_mut().run_window_command(&ctx, "file.open_example", &json!({"example":"dual-led"})).unwrap();
    finish_file(&mut h);
    h.state_mut().run("project.rename", &json!({"name": "Edited flasher"}));
    assert!(h.state().files.dirty(&h.state().session));
    h.state_mut().run("edit.undo", &json!({}));
    assert!(!h.state().files.dirty(&h.state().session));
    h.state_mut().run("edit.redo", &json!({}));
    assert!(h.state().files.dirty(&h.state().session));
    let edited = h.state().session.snapshot().unwrap();
    assert_eq!(edited.name, "Edited flasher");

    h.state_mut().show_home();
    h.run();
    h.get_by_label(&card("dual-led")).click();
    h.run_steps(2);
    assert!(matches!(h.state().dialog, Dialog::SaveChanges(Then::OpenExample("dual-led"))));
    h.get_by_label("Cancel").click();
    h.run_steps(2);
    assert!(h.state().home);
    assert!(Arc::ptr_eq(&h.state().session.snapshot().unwrap(), &edited));
    assert!(!h.state().files.busy());

    h.get_by_label(&card("dual-led")).click();
    h.run_steps(2);
    h.get_by_label("Don't Save").click();
    h.run_steps(2);
    finish_file(&mut h);
    let reopened = h.state().session.snapshot().unwrap();
    assert!(!Arc::ptr_eq(&reopened, &edited));
    assert_eq!(reopened.name, "Dual LED · transistor flasher");
    crate::tests::assert_same_content(&original, &reopened);
    assert!(!h.state().files.dirty(&h.state().session));
    assert!(!h.state().files.has_location(&h.state().session));
}

/// Reopening the same bundled example after allocating a new object retains the raised
/// allocation watermark without leaving the reopened example marked dirty.
#[test]
fn reopening_an_example_after_allocation_stays_clean() {
    let mut h = home_with_targets();
    let ctx = h.ctx.clone();
    h.state_mut().run_window_command(&ctx, "file.open_example", &json!({"example": "dual-led"})).unwrap();
    finish_file(&mut h);
    let initial_symbols = h.state().session.project().unwrap().symbols().len();
    let revision = h.state().session.revision();
    let place = json!({"definition": "resistor", "x_nm": 25_400_000, "y_nm": 0, "expected_revision": revision});
    h.state_mut().run(pcbcraft_engine::PLACE_SYMBOL, &place);
    h.run();
    assert!(h.state().files.dirty(&h.state().session));
    assert_eq!(h.state().session.project().unwrap().symbols().len(), initial_symbols + 1);

    h.state_mut().show_home();
    h.run();
    h.get_by_label(&card("dual-led")).click();
    h.run_steps(2);
    assert!(matches!(h.state().dialog, Dialog::SaveChanges(Then::OpenExample("dual-led"))));
    h.get_by_label("Don't Save").click();
    h.run_steps(2);
    finish_file(&mut h);

    assert_eq!(h.state().session.project().unwrap().symbols().len(), initial_symbols);
    assert!(!h.state().files.dirty(&h.state().session), "reopened example must start clean even with a raised allocation watermark");
    assert!(!h.state().files.has_location(&h.state().session));

    h.state_mut().show_home();
    h.run();
    h.get_by_label(&card("sensor-node")).click();
    h.run_steps(2);
    assert!(matches!(h.state().dialog, Dialog::None), "clean reopened example must not ask to save again");
    finish_file(&mut h);
    assert_eq!(h.state().session.project().unwrap().name, "Sensor node · MCU and I²C");
}

/// The live command takes only a stable ID and, like `file.open`, refuses to replace unsaved
/// work instead of asking; a refused request changes nothing.
#[test]
fn live_open_example_refuses_unknown_ids_and_unsaved_work() {
    let mut h = home_with_targets();
    let ctx = h.ctx.clone();
    for example in [json!("Sensor node"), json!(0), json!("")] {
        assert!(h.state_mut().run_window_command(&ctx, "file.open_example", &json!({"example": example})).is_err());
    }
    assert!(h.state().session.project().is_none());
    assert!(!h.state().files.busy());

    h.state_mut().run("project.new", &json!({}));
    let before = h.state().session.snapshot().unwrap();
    let refused = h.state_mut().run_window_command(&ctx, "file.open_example", &json!({"example": "sensor-node"})).unwrap_err();
    assert!(refused.contains("unsaved changes"), "{refused}");
    assert!(!h.state().files.busy());
    assert!(Arc::ptr_eq(&h.state().session.snapshot().unwrap(), &before));
}
