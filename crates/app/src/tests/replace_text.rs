//! Find and Replace through its form: a search over several sheets, cleared rows, net warnings,
//! one undo step, and a project that changes while the form is open.
use super::*;
use pcbcraft_engine::{persistence::encode_documents, schematic::replace_text::REPLACE_TEXT};

/// Two sheets with a global `CLK` label each, and `SPI_A` and `SPI_B` on the first.
fn project<'a>() -> Harness<'a, PcbApp> {
    let mut app = PcbApp::default();
    app.run("project.new", &json!({"name":"Labels"}));
    app.run("sheet.create", &json!({"name":"Memory","expected_revision":app.session.revision()}));
    let sheets: Vec<_> = app.session.project().unwrap().sheets().map(|sheet| sheet.target.id()).collect();
    for (row, (sheet, name, style)) in
        [(0, "CLK", "global"), (1, "CLK", "global"), (0, "SPI_A", "local"), (0, "SPI_B", "local")].into_iter().enumerate()
    {
        let params = json!({"sheet":sheets[sheet],"name":name,"style":style,"x_nm":0,"y_nm":row as i64 * 5_080_000,
            "expected_revision":app.session.revision()});
        app.run("schematic.place_net_label", &params);
    }
    assert_eq!(app.message, None);
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h
}

fn open(h: &mut Harness<'_, PcbApp>) {
    click(h, "Modify menu");
    click(h, "Find and Replace…");
    assert!(matches!(h.state().dialog, Dialog::ReplaceText(_)));
}

fn enter(h: &mut Harness<'_, PcbApp>, field: &str, text: &str) {
    let input = egui::accesskit::Role::TextInput;
    h.get_by_role_and_label(input, field).focus();
    h.run();
    h.get_by_role_and_label(input, field).type_text(text);
    h.run();
}

fn names(h: &Harness<'_, PcbApp>) -> Vec<String> {
    let project = h.state().session.project().unwrap();
    let sheets: Vec<_> = project.sheets().map(|sheet| sheet.target).collect();
    sheets
        .into_iter()
        .flat_map(|sheet| project.for_sheet(sheet).unwrap().net_labels().iter().map(|label| label.name.clone()).collect::<Vec<_>>())
        .collect()
}

/// Cancel changes nothing. Clearing one of two rows announces the split net, and Replace changes
/// the other in one undo step.
#[test]
fn a_cleared_row_stays_and_the_split_is_announced() {
    let mut h = project();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    open(&mut h);
    enter(&mut h, "Find", "CLK");
    enter(&mut h, "Replace with", "MCLK");
    h.get_by_label("Replace 2");
    click(&mut h, "Cancel");
    assert_eq!(h.state().session.revision(), revision);

    open(&mut h);
    enter(&mut h, "Find", "CLK");
    enter(&mut h, "Replace with", "MCLK");
    h.get_all_by_label("Net label").nth(1).unwrap().click();
    h.run();
    assert!(h.query_by_label_contains("CLK splits into 2 nets").is_some());
    click(&mut h, "Replace 1");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(names(&h), ["MCLK", "SPI_A", "SPI_B", "CLK"]);
    assert_eq!(h.state().session.revision(), revision + 1);
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Joined nets are announced, and text that cannot change keeps Replace disabled.
#[test]
fn joins_are_announced_and_impossible_names_block_replace() {
    let mut h = project();
    open(&mut h);
    enter(&mut h, "Find", "SPI_B");
    h.get_by_label("1 of the ticked texts cannot change. Clear them or use other text.");
    click(&mut h, "Replace 1");
    assert!(matches!(h.state().dialog, Dialog::ReplaceText(_)), "an empty net name cannot be applied");
    enter(&mut h, "Replace with", "SPI_A");
    assert!(h.query_by_label_contains("2 nets become one").is_some());
    click(&mut h, "Replace 1");
    assert_eq!(names(&h), ["CLK", "SPI_A", "SPI_A", "CLK"]);
}

/// An edit made while the form is open leaves only Cancel, as the listed texts may be wrong.
#[test]
fn a_changed_project_stops_the_form() {
    let mut h = project();
    open(&mut h);
    enter(&mut h, "Find", "SPI_B");
    enter(&mut h, "Replace with", "X");
    let revision = h.state().session.revision();
    h.state_mut().session.apply(REPLACE_TEXT, &json!({"find":"SPI_B","replace":"Y","expected_revision":revision})).unwrap();
    h.run();
    h.get_by_label("View or project changed. Cancel, then choose Find and Replace again.");
    click(&mut h, "Replace 1");
    assert_eq!(names(&h)[2], "Y");
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
}

/// Text typed in the same frame as the click on Replace is not in the list yet, so nothing is
/// replaced; the form stays open and shows the new text.
#[test]
fn replace_waits_for_text_typed_in_the_same_frame() {
    let mut h = project();
    let revision = h.state().session.revision();
    open(&mut h);
    enter(&mut h, "Find", "SPI_B");
    enter(&mut h, "Replace with", "X");
    let pos = h.get_by_label("Replace 1").rect().center();
    h.hover_at(pos);
    h.run();
    let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    // The press takes the focus off the field, so it gets the focus back before the release.
    h.input_mut().events.push(button(true));
    h.step();
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Replace with").focus();
    h.step();
    // Queued harness events get a frame each; these two have to share one.
    h.input_mut().events.extend([egui::Event::Text("Y".into()), button(false)]);
    h.step();
    let Dialog::ReplaceText(edit) = &h.state().dialog else { panic!("the form closed") };
    assert!(format!("{edit:?}").contains("replace: \"XY\""), "{edit:?}");
    assert_eq!(h.state().session.revision(), revision);
    h.run();
    click(&mut h, "Replace 1");
    assert_eq!(names(&h)[2], "XY");
}

/// Text longer than the command takes is refused in the form, and Replace stays disabled.
#[test]
fn a_replacement_that_is_too_long_is_refused_in_the_form() {
    let mut h = project();
    open(&mut h);
    enter(&mut h, "Find", "SPI_B");
    enter(&mut h, "Replace with", &"x".repeat(201));
    h.get_by_label("Replace with takes one line of at most 200 characters.");
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Replace").click();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::ReplaceText(_)));
}
