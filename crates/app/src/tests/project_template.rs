//! File › New from Template…: the picker, the form, the copy and the live command.

use super::{kicad_import::click_handle, recent_projects::finish_file, *};
use crate::{example_projects, unsaved::Then};

/// Home with live target collection on.
fn home() -> Harness<'static, PcbApp> {
    let mut h = harness();
    h.set_size(egui::vec2(1600.0, 1000.0));
    h.state_mut().automation.observing = true;
    h.state_mut().show_home();
    h.run();
    h
}

/// Save the sensor node example with title block values, as a person's template folder.
fn template(dir: &std::path::Path) -> std::path::PathBuf {
    let mut session = Session::default();
    session.open_snapshot(example_projects::find("sensor-node").unwrap().decode().unwrap());
    for (name, value) in [("Revision", "C"), ("Company", "Example")] {
        session.apply("parameter.set", &json!({"scope":"project","name":name,"value":value,"expected_revision":session.revision()})).unwrap();
    }
    let path = dir.join("Base board.pc");
    std::fs::write(&path, pcbcraft_engine::persistence::encode_packed(session.snapshot().unwrap()).unwrap()).unwrap();
    path
}

/// The form asks for a name, starts without the template's revision, and opens a copy that has
/// the template's content, its own project ID and no location. The template file is unchanged.
#[test]
fn the_form_starts_a_project_from_a_picked_template() {
    let dir = tempfile::tempdir().unwrap();
    let path = template(dir.path());
    let bytes = std::fs::read(&path).unwrap();
    let source = pcbcraft_storage::open(&path).unwrap();
    let mut h = home();
    h.state_mut().files.open_project_source = Some(path.clone());
    click_handle(&mut h, "home:new_from_template");
    finish_file(&mut h);
    assert!(matches!(h.state().dialog, Dialog::Template(_)));
    assert_eq!(h.state().files.template_directory.as_deref(), Some(dir.path()));
    assert!(h.state().session.project().is_none_or(|project| project.id() != source.id()), "reading a template opens nothing");
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Name").type_text("Motor driver");
    h.run();
    h.get_by_label("Create").click();
    h.run_steps(2);
    finish_file(&mut h);
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(!h.state().home);
    let project = h.state().session.snapshot().unwrap();
    assert_eq!(project.name, "Motor driver");
    assert_ne!(project.id(), source.id());
    assert_eq!(project.symbols(), source.symbols());
    assert_eq!(project.parameters().get("Company").map(String::as_str), Some("Example"));
    assert_eq!(project.parameters().get("Revision"), None);
    assert!(h.state().files.dirty(&h.state().session));
    assert!(!h.state().files.has_location(&h.state().session));
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
}

/// A refused name keeps the form and its values open with the reason, and Cancel leaves the
/// open project alone.
#[test]
fn a_refused_copy_returns_to_its_form() {
    let dir = tempfile::tempdir().unwrap();
    let path = template(dir.path());
    let mut h = home();
    h.state_mut().files.open_project_source = Some(path);
    click_handle(&mut h, "home:new_from_template");
    finish_file(&mut h);
    h.run();
    let before = h.state().session.snapshot();
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Name").type_text(&"x".repeat(500));
    h.run();
    h.get_by_label("Create").click();
    h.run_steps(2);
    finish_file(&mut h);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::Template(_)));
    assert!(h.state().message.is_none(), "the form shows the reason");
    h.get_by_label("Cancel").click();
    h.run_steps(2);
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().session.snapshot().map(|project| project.id()), before.map(|project| project.id()));
}

/// The live command makes the copy without the form, and refuses to replace unsaved work, which
/// the Home row asks about instead.
#[test]
fn a_live_client_starts_a_project_from_a_template() {
    let dir = tempfile::tempdir().unwrap();
    let path = template(dir.path());
    let mut h = home();
    let ctx = h.ctx.clone();
    let params = json!({"path": path, "name": "Motor driver"});
    h.state_mut().run_window_command(&ctx, "file.new_from_template", &params).unwrap();
    finish_file(&mut h);
    let files = h.state().files.inspect(&h.state().session);
    assert_eq!(files["last"]["operation"], "new_from_template", "{files}");
    assert_eq!(files["last"]["status"], "succeeded", "{files}");
    assert!(files["location"].is_null(), "{files}");
    let project = h.state().session.snapshot().unwrap();
    assert_eq!(project.name, "Motor driver");
    assert_eq!(project.parameters().get("Revision"), None);
    let refused = h.state_mut().run_window_command(&ctx, "file.new_from_template", &params).unwrap_err();
    assert!(refused.contains("unsaved changes"), "{refused}");
    h.state_mut().show_home();
    h.run();
    click_handle(&mut h, "home:new_from_template");
    assert!(matches!(h.state().dialog, Dialog::SaveChanges(Then::NewFromTemplate)));
}

/// A template folder named through a path ending in `..` is read like the folder itself.
#[test]
fn a_live_client_names_a_template_folder_through_dot_dot() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Base board");
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Base board"})).unwrap();
    let documents = pcbcraft_engine::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
    pcbcraft_storage::save(&root, None, &documents, &mut |_| Ok(())).unwrap();
    std::fs::create_dir(root.join("child")).unwrap();
    let mut h = home();
    let ctx = h.ctx.clone();
    let params = json!({"path": root.join("child").join(".."), "name": "Motor driver"});
    h.state_mut().run_window_command(&ctx, "file.new_from_template", &params).unwrap();
    finish_file(&mut h);
    let files = h.state().files.inspect(&h.state().session);
    assert_eq!(files["last"]["status"], "succeeded", "{files}");
    assert_eq!(h.state().session.snapshot().unwrap().name, "Motor driver");
}

/// An edit made while the template is read, after the unsaved-work question, refuses the form, so
/// Create cannot replace work that question did not cover. The job reports failed with the reason.
#[test]
fn an_edit_while_the_template_is_read_refuses_the_form() {
    let dir = tempfile::tempdir().unwrap();
    let path = template(dir.path());
    let mut h = home();
    let ctx = h.ctx.clone();
    h.state_mut().session.apply("project.new", &json!({"name":"Current"})).unwrap();
    h.state_mut().files.open_project_source = Some(path);
    h.state_mut().pick_template(&ctx);
    assert!(h.state().files.busy());
    let revision = h.state().session.revision();
    let edit = json!({"scope":"project","name":"Company","value":"Edited","expected_revision":revision});
    h.state_mut().session.apply("parameter.set", &edit).unwrap();
    finish_file(&mut h);
    assert!(matches!(h.state().dialog, Dialog::None));
    let files = h.state().files.inspect(&h.state().session);
    assert_eq!((&files["last"]["operation"], &files["last"]["status"]), (&json!("pick_template"), &json!("failed")), "{files}");
    let message = h.state().message.clone().unwrap_or_default();
    assert!(message.contains("changed while the template was being read"), "{message}");
    assert_eq!(h.state().session.project().unwrap().name, "Current");
}

/// A template folder with an interrupted save is refused with a reason that says how to recover
/// it, and choosing it writes nothing: its journal and documents stay as they were.
#[test]
fn a_template_awaiting_recovery_is_refused_without_writing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Base board");
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Base board"})).unwrap();
    let documents = pcbcraft_engine::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
    pcbcraft_storage::save(&root, None, &documents, &mut |_| Ok(())).unwrap();
    let journal = root.join(".pcbcraft-save");
    std::fs::write(&journal, b"interrupted").unwrap();
    let listing = |root: &std::path::Path| {
        let mut names: Vec<_> = std::fs::read_dir(root).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        names.sort();
        names
    };
    let before = listing(&root);
    let mut h = home();
    h.state_mut().files.open_project_source = Some(root.clone());
    click_handle(&mut h, "home:new_from_template");
    finish_file(&mut h);
    assert!(matches!(h.state().dialog, Dialog::None));
    let message = h.state().message.clone().unwrap_or_default();
    assert!(message.contains("has an interrupted save. Open it with File › Open to recover it"), "{message}");
    assert_eq!(std::fs::read(&journal).unwrap(), b"interrupted");
    assert_eq!(listing(&root), before);
}
