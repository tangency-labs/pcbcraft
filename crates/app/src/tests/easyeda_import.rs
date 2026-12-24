//! Desktop EasyEDA Pro import entry points, progress, reports and project replacement boundary.

use super::{recent_projects::finish_file, *};
use std::path::{Path, PathBuf};

/// Minimal routed board used by the desktop import tests.
const BOARD: &str = concat!(
    r#"{"type":"DOCHEAD","ticket":1}||{"docType":"PCB","uuid":"0123456789abcdef"}|"#,
    "\n",
    r#"{"type":"LAYER_PHYS","ticket":2,"id":"[\"LAYER_PHYS\",1]"}||{"material":null,"thickness":1.4,"zIndex":1000}|"#,
    "\n",
    r#"{"type":"LAYER_PHYS","ticket":3,"id":"[\"LAYER_PHYS\",361]"}||{"material":"FR4","thickness":59,"permittivity":4.5,"lossTangent":0.02,"zIndex":1001}|"#,
    "\n",
    r#"{"type":"LAYER_PHYS","ticket":4,"id":"[\"LAYER_PHYS\",2]"}||{"material":null,"thickness":1.4,"zIndex":9000}|"#,
    "\n",
    r#"{"type":"LINE","ticket":5,"id":"line-main"}||{"layerId":1,"netName":"SIG","startX":10,"startY":10,"endX":30,"endY":10,"width":10}|"#,
    "\n",
    r#"{"type":"BOARD","ticket":6,"id":"BOARD"}||{"path":["R",0,50,100,50,0,0]}|"#,
    "\n",
);

fn source(dir: &Path) -> PathBuf {
    let path = dir.join("EasyEDA.epru");
    std::fs::write(&path, BOARD).unwrap();
    path
}

fn assert_handle(h: &mut Harness<'_, PcbApp>, handle: &str) {
    let ctx = h.ctx.clone();
    let targets = h.state_mut().automation_command(&ctx, "ui.handles", &json!({"window":0})).unwrap();
    assert!(targets["handles"].as_array().unwrap().iter().any(|target| target["name"] == handle), "missing {handle} in {targets}");
}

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

#[test]
fn desktop_entry_points_import_easyeda_and_close_the_report() {
    for from_home in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = source(dir.path());
        let before = std::fs::read(&path).unwrap();
        let mut h = harness();
        h.state_mut().automation.observing = true;
        h.state_mut().files.easyeda_import_source = Some(path.clone());
        if from_home {
            h.state_mut().show_home();
            h.run();
            assert_handle(&mut h, "home:import_easyeda");
            click_handle(&mut h, "home:import_easyeda");
        } else {
            click(&mut h, "File");
            assert_handle(&mut h, "file:import_easyeda");
            click_handle(&mut h, "file:import_easyeda");
        }
        finish_file(&mut h);
        assert!(matches!(h.state().dialog, Dialog::EasyEDAImport(crate::easyeda_import_ui::Status::Imported(_))), "{:?}", h.state().dialog);
        let project = h.state().session.project().unwrap();
        assert_eq!(project.name, "EasyEDA");
        assert_eq!(h.state().views.active.workspace, Workspace::Board);
        assert!(h.state().files.dirty(&h.state().session));
        assert!(!h.state().files.has_location(&h.state().session));
        assert_eq!(before, std::fs::read(&path).unwrap());
        let ctx = h.ctx.clone();
        h.state_mut().run_window_command(&ctx, crate::easyeda_import_ui::CLOSE_REPORT, &json!({})).unwrap();
        assert!(matches!(h.state().dialog, Dialog::None));
    }
}

#[test]
fn failed_and_stale_easyeda_imports_preserve_the_project() {
    let dir = tempfile::tempdir().unwrap();
    let path = source(dir.path());
    let mut h = harness();
    new_project(&mut h);
    let before = h.state().session.snapshot().unwrap();
    let ctx = h.ctx.clone();

    h.state_mut().request_easyeda_import(&ctx);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::SaveChanges(unsaved::Then::ImportEasyEDA)));
    h.state_mut().files.easyeda_import_source = Some(dir.path().join("Missing.epru"));
    click(&mut h, "Don't Save");
    finish_file(&mut h);
    assert!(matches!(&h.state().dialog, Dialog::EasyEDAImport(crate::easyeda_import_ui::Status::Failed(error)) if error.contains("Missing.epru")));
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    h.state_mut().run_window_command(&ctx, crate::easyeda_import_ui::CLOSE_REPORT, &json!({})).unwrap();

    h.state_mut().begin_easyeda_import(crate::project_files::EasyedaInput::Paths { source: path.clone() }, &ctx).unwrap();
    h.state_mut().session.apply("project.rename", &json!({"name":"Newer project"})).unwrap();
    let edited = h.state().session.snapshot().unwrap();
    finish_file(&mut h);
    assert!(
        matches!(&h.state().dialog, Dialog::EasyEDAImport(crate::easyeda_import_ui::Status::Failed(error)) if error.contains("changed during import"))
    );
    assert!(Arc::ptr_eq(&edited, &h.state().session.snapshot().unwrap()));

    let mut live = harness();
    let live_ctx = live.ctx.clone();
    live.state_mut().run_window_command(&live_ctx, "file.import_easyeda", &json!({"path": path.clone()})).unwrap();
    let state = live.state().files.inspect(&live.state().session);
    assert_eq!(state["operation"]["kind"], "import_easyeda");
    finish_file(&mut live);
    assert!(matches!(live.state().dialog, Dialog::EasyEDAImport(crate::easyeda_import_ui::Status::Imported(_))));
    live.state_mut().run_window_command(&live_ctx, crate::easyeda_import_ui::CLOSE_REPORT, &json!({})).unwrap();
    let imported_before = live.state().session.snapshot().unwrap();
    let error = live.state_mut().run_window_command(&live_ctx, "file.import_easyeda", &json!({"path": path.clone()})).unwrap_err();
    assert!(error.contains("Save"));
    assert!(Arc::ptr_eq(&imported_before, &live.state().session.snapshot().unwrap()));
}
