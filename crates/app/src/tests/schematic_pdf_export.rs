//! File › Export Schematic PDF…: the form gives the PDF of `schematic.export_pdf` to the export slot.

use super::*;
use base64::Engine as _;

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

/// Whether the open form lets the user choose the sheets.
fn offers_sheets(h: &mut Harness<'_, PcbApp>) -> bool {
    let ctx = h.ctx.clone();
    let found = h.state_mut().automation_command(&ctx, "ui.handles", &json!({"window":0,"prefix":"dialog:schematic_pdf:sheets"})).unwrap();
    !found["handles"].as_array().unwrap().is_empty()
}

/// What the command returns for `params`.
fn command(h: &mut Harness<'_, PcbApp>, params: Value) -> (String, Vec<u8>) {
    let reply = h.state_mut().session.execute(pcbcraft_engine::schematic_pdf::EXPORT_PDF, &params).unwrap();
    let bytes = base64::engine::general_purpose::STANDARD.decode(reply["file"]["contents"].as_str().unwrap()).unwrap();
    (reply["file"]["name"].as_str().unwrap().to_owned(), bytes)
}

/// Finish the captured save, as the save worker would.
fn saved(h: &mut Harness<'_, PcbApp>) -> (String, Vec<u8>) {
    let file = h.state_mut().fabrication_exports.captured_file.take().expect("the PDF was handed to the save worker");
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(file.0.clone().into()))).unwrap();
    h.run();
    file
}

/// With one sheet the form only asks for the colours. With more it also offers the open sheet,
/// and Cancel saves nothing.
#[test]
fn the_file_menu_exports_all_sheets_or_the_open_one() {
    let mut h = harness();
    h.state_mut().automation.observing = true;
    h.state_mut().run("project.new", &json!({}));
    h.run();
    click(&mut h, "File");
    click_handle(&mut h, "file:export_schematic_pdf");
    assert!(!offers_sheets(&mut h), "one sheet leaves nothing to choose");
    click_handle(&mut h, "dialog:schematic_pdf:cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(h.state().fabrication_exports.captured_file.is_none());

    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::sheets::CREATE_SHEET, &json!({"name":"Inputs","expected_revision":revision}));
    h.run();
    let expected = command(&mut h, json!({}));
    click(&mut h, "File");
    click_handle(&mut h, "file:export_schematic_pdf");
    assert!(offers_sheets(&mut h));
    click_handle(&mut h, "dialog:schematic_pdf:ok");
    assert!(matches!(h.state().dialog, Dialog::None), "{:?}", h.state().dialog);
    assert_eq!(saved(&mut h), expected);
    assert!(h.query_by_label("Saved schematic PDF").is_some(), "the status bar names the saved file");

    let open = h.state().views.active.snapshot(&h.state().session).unwrap().sheet_target().id();
    let expected = command(&mut h, json!({"sheet":open,"style":"color"}));
    h.state_mut().open_schematic_pdf();
    let Dialog::SchematicPdf(edit) = &mut h.state_mut().dialog else { panic!("the form is open") };
    edit.choose("open", "base", "color");
    h.run();
    click_handle(&mut h, "dialog:schematic_pdf:ok");
    assert_eq!(saved(&mut h), expected);

    let variant = uuid::Uuid::from_u128(0x1111_0000_0000_4000_8000_0000_0000_0001);
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::CREATE_VARIANT, &json!({"variant":variant,"name":"Lite","expected_revision":revision}));
    let expected = command(&mut h, json!({"variant":variant}));
    h.state_mut().open_schematic_pdf();
    h.run();
    assert!(h.query_by_label("Build").is_some());
    let Dialog::SchematicPdf(edit) = &mut h.state_mut().dialog else { panic!("the form is open") };
    edit.choose("all", &variant.to_string(), "monochrome");
    h.run();
    click_handle(&mut h, "dialog:schematic_pdf:ok");
    assert_eq!(saved(&mut h), expected);
}

/// PCB Layout has no active schematic sheet, so the form exports the entire project.
#[test]
fn board_export_omits_the_sheet_selector_and_saves_all_sheets() {
    let mut h = harness();
    h.state_mut().automation.observing = true;
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::sheets::CREATE_SHEET, &json!({"name":"Inputs","expected_revision":revision}));
    let app = h.state_mut();
    app.views.active.switch(Workspace::Board, &app.session);
    h.run();
    assert_eq!(h.state().views.active.workspace, Workspace::Board);
    let expected = command(&mut h, json!({}));
    click(&mut h, "File");
    click_handle(&mut h, "file:export_schematic_pdf");
    assert!(!offers_sheets(&mut h));
    click_handle(&mut h, "dialog:schematic_pdf:ok");
    assert_eq!(saved(&mut h), expected);
}
