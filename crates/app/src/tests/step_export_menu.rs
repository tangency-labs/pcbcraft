//! File › Export STEP…: the form runs the export of `pcb.export_step` on a worker, then gives
//! the board assembly to the export slot, and a board it cannot export keeps the form open with
//! the reason.

use super::*;
use crate::render_workspace::step_export;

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
    h.run();
}

/// Run one engine command at the current revision.
fn apply(h: &mut Harness<'_, PcbApp>, id: &str, mut params: Value) {
    params["expected_revision"] = json!(h.state().session.revision());
    h.state_mut().run(id, &params);
    h.run();
}

/// Draw frames until the form's export worker has reported, for at most a minute. The worker
/// asks for a repaint when it reports; the next frame takes its result.
fn finish_export(h: &mut Harness<'_, PcbApp>) {
    for _ in 0..6000 {
        if !matches!(&h.state().dialog, Dialog::StepExport(edit) if edit.running()) {
            h.run();
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        h.run_steps(1);
    }
    panic!("the STEP export worker did not report within a minute");
}

/// The assembly the command writes for the open project.
fn expected(h: &Harness<'_, PcbApp>, options: step_export::Options) -> Vec<u8> {
    let session = &h.state().session;
    let project = session.project().unwrap();
    let board = project.board_view(project.board_target().unwrap()).unwrap();
    step_export::export(project, board, Some(&*session.model_catalog()), options).unwrap().step
}

/// Without an outline the form stays open with the reason and saves nothing. Once the board
/// has one and a finished thickness, Export runs on the worker and saves the command's bytes as
/// `<project>.step`.
#[test]
fn the_file_menu_exports_the_board_assembly() {
    let mut h = harness();
    h.state_mut().automation.observing = true;
    h.state_mut().run("project.new", &json!({"create_board": true}));
    h.run();
    apply(&mut h, pcbcraft_engine::INITIALIZE_BOARD_SETUP, json!({"copper_layers": 2}));

    click(&mut h, "File");
    click_handle(&mut h, "file:export_step");
    assert!(matches!(h.state().dialog, Dialog::StepExport(_)), "{:?}", h.state().dialog);
    click_handle(&mut h, "dialog:step_export:ok");
    finish_export(&mut h);
    let Dialog::StepExport(edit) = &h.state().dialog else { panic!("the form stays open") };
    assert!(format!("{edit:?}").contains("draw a closed Board Outline"), "{edit:?}");
    assert!(h.state().fabrication_exports.captured_file.is_none());
    click_handle(&mut h, "dialog:step_export:cancel");
    assert!(matches!(h.state().dialog, Dialog::None));

    let mut setup = h.state().session.inspect()["project"]["board"]["setup"].clone();
    setup["stackup"]["finished_thickness_nm"] = json!(1_600_000);
    apply(&mut h, pcbcraft_engine::SET_BOARD_SETUP, json!({"setup": setup}));
    let outline = {
        let session = &h.state().session;
        let project = session.project().unwrap();
        let board = project.board_view(project.board_target().unwrap()).unwrap();
        board.layers().iter().find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Outline).unwrap().id
    };
    let points: Vec<_> = [(0, 0), (20, 0), (20, 10), (0, 10)].iter().map(|(x, y)| json!({"x_nm": x * 1_000_000, "y_nm": y * 1_000_000})).collect();
    apply(&mut h, pcbcraft_engine::board::drawing::ADD_DRAWING, json!({"layer": outline, "points": points, "closed": true, "stroke_nm": 250_000}));
    let options = step_export::Options { origin_nm: [1_000_000, -2_000_000, 500_000], ..Default::default() };
    let bytes = expected(&h, options.clone());

    click(&mut h, "File");
    click_handle(&mut h, "file:export_step");
    let Dialog::StepExport(edit) = &mut h.state_mut().dialog else { panic!("expected export form") };
    edit.options.origin_nm = options.origin_nm;
    click_handle(&mut h, "dialog:step_export:ok");
    finish_export(&mut h);
    assert!(matches!(h.state().dialog, Dialog::None), "{:?}", h.state().dialog);
    let (name, saved) = h.state_mut().fabrication_exports.captured_file.take().expect("the STEP file was handed to the save worker");
    assert!(name.ends_with(".step"), "{name}");
    assert_eq!(saved, bytes);
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(name.into()))).unwrap();
    h.run();
    assert!(h.query_by_label("Saved STEP assembly").is_some(), "the status bar names the saved file");
}

#[test]
fn step_export_chooses_a_named_variant() {
    let (mut h, _) = harness_with_unbound_parts();
    let id = "11110000-0000-4000-8000-000000000001";
    apply(&mut h, "project.create_variant", json!({"variant": id, "name": "Lite"}));
    apply(&mut h, "project.set_variant_population", json!({"variant": id, "population": {"component-8": false, "component-25": false}}));
    let bytes = expected(&h, step_export::Options { variant: Some("Lite".into()), ..Default::default() });
    assert!(bytes != expected(&h, step_export::Options::default()));
    click(&mut h, "File");
    click_handle(&mut h, "file:export_step");
    click_handle(&mut h, "dialog:step_export:variant");
    click_handle(&mut h, "dialog:step_export:variant:Lite");
    click_handle(&mut h, "dialog:step_export:ok");
    finish_export(&mut h);
    let (_, saved) = h.state_mut().fabrication_exports.captured_file.take().unwrap();
    assert!(saved == bytes);
}

/// Open the bundled dual-LED example with a declared thickness and one embedded model asset
/// removed, so at least one placed footprint is unbound. Returns the harness and the unbound
/// references in board order.
fn harness_with_unbound_parts() -> (Harness<'static, PcbApp>, Vec<String>) {
    let mut h = harness();
    h.state_mut().automation.observing = true;
    let project = crate::example_projects::find("dual-led").unwrap().decode().unwrap();
    let mut session = pcbcraft_engine::Session::default();
    session.open_snapshot(project);
    let mut setup = session.inspect()["project"]["board"]["setup"].clone();
    setup["stackup"]["finished_thickness_nm"] = json!(1_600_000);
    session.apply(pcbcraft_engine::SET_BOARD_SETUP, &json!({"setup": setup, "expected_revision": session.revision()})).unwrap();
    let mut documents = pcbcraft_engine::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
    let asset = documents.keys().find(|path| pcbcraft_engine::persistence::is_model_asset_path(path)).cloned().unwrap();
    documents.remove(&asset);
    let damaged = pcbcraft_engine::persistence::decode_documents(&documents).unwrap();
    let board = damaged.board_view(damaged.board_target().unwrap()).unwrap();
    let report = step_export::export(&damaged, board, Some(&*h.state().session.model_catalog()), step_export::Options::default()).unwrap();
    let unbound: Vec<_> = report.unbound.into_iter().map(|part| part.reference).collect();
    assert!(!unbound.is_empty(), "removing {asset} leaves at least one part unbound");
    h.state_mut().session.open_snapshot(damaged);
    h.run();
    (h, unbound)
}

/// When an exported board has unbound footprints, the note is shown alongside "Saved STEP
/// assembly" only after saving completes (never shadowing it in the error slot), and
/// cancellation or save failure clears the pending note without showing it.
#[test]
fn unbound_parts_appear_only_after_saving_and_not_after_cancelling() {
    let (mut h, unbound) = harness_with_unbound_parts();
    let saved_notice = format!("Saved STEP assembly. No 3D model was written for {} (", unbound.join(", "));

    // Save completes: nothing appears while the Save dialog is open; once saved, both
    // "Saved STEP assembly" and the unbound note appear in the status bar with no error.
    click(&mut h, "File");
    click_handle(&mut h, "file:export_step");
    click_handle(&mut h, "dialog:step_export:ok");
    finish_export(&mut h);
    assert!(matches!(h.state().dialog, Dialog::None), "{:?}", h.state().dialog);
    let (name, _) = h.state_mut().fabrication_exports.captured_file.take().expect("the STEP file was handed to the save worker");
    assert!(h.state().message.is_none(), "unbound parts must not use the error slot: {:?}", h.state().message);
    assert!(h.query_by_label_contains("No 3D model was written").is_none(), "notice waits until saving completes");
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(name.into()))).unwrap();
    h.state_mut().collect_export_completion();
    h.state_mut().file_notice = Some("Saved project".into());
    h.run();
    assert!(h.state().file_notice.as_deref().unwrap().contains("Saved project"));
    assert!(h.state().message.is_none(), "error slot stays clear after save: {:?}", h.state().message);
    assert!(h.state().step_export_note.is_none());
    assert!(h.query_by_label_contains(&saved_notice).is_some(), "expected `{saved_notice}` in status bar, got {:?}", h.state().file_notice);

    // Save cancelled: quiet, with neither "Saved STEP assembly" nor "No 3D model was written".
    click(&mut h, "File");
    click_handle(&mut h, "file:export_step");
    click_handle(&mut h, "dialog:step_export:ok");
    finish_export(&mut h);
    let _ = h.state_mut().fabrication_exports.captured_file.take().expect("the STEP file was handed to the save worker");
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Cancelled)).unwrap();
    h.run();
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    assert!(h.state().file_notice.is_none(), "{:?}", h.state().file_notice);
    assert!(h.state().step_export_note.is_none());
    assert!(h.query_by_label_contains("No 3D model was written").is_none());
    assert!(h.query_by_label_contains("Saved STEP assembly").is_none());

    // Save fails: shows only the save error and drops the pending unbound note so a later
    // board-only save shows only its own exclusions, not stale missing-model warnings.
    click(&mut h, "File");
    click_handle(&mut h, "file:export_step");
    click_handle(&mut h, "dialog:step_export:ok");
    finish_export(&mut h);
    let _ = h.state_mut().fabrication_exports.captured_file.take().expect("the STEP file was handed to the save worker");
    h.state_mut().fabrication_exports.complete_captured(Err("disk full".into())).unwrap();
    h.run();
    assert!(h.state().step_export_note.is_none());
    assert!(h.query_by_label("disk full").is_some());
    assert!(h.query_by_label_contains("No 3D model was written").is_none());

    click(&mut h, "File");
    click_handle(&mut h, "file:export_step");
    click_handle(&mut h, "dialog:step_export:components");
    click_handle(&mut h, "dialog:step_export:ok");
    finish_export(&mut h);
    let (name, _) = h.state_mut().fabrication_exports.captured_file.take().expect("board-only STEP handed to save worker");
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(name.into()))).unwrap();
    h.run();
    assert!(h.state().message.is_none());
    assert!(h.query_by_label_contains("Saved STEP assembly. Left out J1, J2").is_some(), "{:?}", h.state().file_notice);
    assert!(h.query_by_label_contains("component models disabled").is_some());
    assert!(h.query_by_label_contains("No 3D model was written").is_none());
}
