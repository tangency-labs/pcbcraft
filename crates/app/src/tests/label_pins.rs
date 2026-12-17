//! Labelling the pins of a selected symbol through its form: opening it from the menus, names
//! from a list, joined-name warnings, one undo step, and a stale project.
use super::*;
use pcbcraft_engine::{CONNECT_PINS, PLACE_SYMBOL, selection::Selection};

/// A selected 8-pin header whose pins 1 and 2 are wired together. Its pins have no names.
fn header<'a>() -> Harness<'a, PcbApp> {
    let mut app = PcbApp::default();
    app.run("project.new", &json!({"name":"Labels"}));
    app.run(PLACE_SYMBOL, &json!({"definition":"header-8","x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}));
    let symbol = app.session.project().unwrap().symbols()[0].id();
    let pin = |number: &str| json!({"symbol":symbol,"terminal":number});
    app.run(CONNECT_PINS, &json!({"from":pin("1"),"to":pin("2"),"expected_revision":app.session.revision()}));
    assert_eq!(app.message, None);
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h.state_mut().select(Selection::one_symbol(symbol));
    h.run();
    h
}

fn open(h: &mut Harness<'_, PcbApp>) {
    click(h, "Modify menu");
    click(h, "Label Pins…");
    assert!(matches!(h.state().dialog, Dialog::LabelPins(_)));
}

/// Put `text` into the list and read it into the pins. The list stays open for the next form.
fn fill(h: &mut Harness<'_, PcbApp>, text: &str) {
    if h.query_by_label("Label names").is_none() {
        click(h, "Names from a list");
    }
    h.get_by_label("Label names").focus();
    h.run();
    h.get_by_label("Label names").type_text(text);
    h.run();
    click(h, "Use These Names");
}

/// Names from a list go to the free pins, a name on two pins is announced, and the labels are
/// added with their wires in one undo step. Cancel leaves the project as it was.
#[test]
fn names_from_a_list_label_the_free_pins_in_one_undo_step() {
    let mut h = header();
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    open(&mut h);
    assert_eq!(h.get_all_by_label("Connected").count(), 2, "wired pins are listed, not offered");
    h.get_by_label("Choose at least one pin with a name.");
    let number = h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "3").rect();
    assert!(number.width() > number.height(), "the pin number stands beside its checkbox");
    fill(&mut h, "8 GND\nSDA\nSCL\nGND");
    h.get_by_label("GND is on pins 5, 8. These pins will be joined.");
    // A list that is refused changes no names, so Add still joins the same pins and says so.
    fill(&mut h, "\n3 A\n3 B\n");
    h.get_by_label("The list names pin 3 twice.");
    h.get_by_label("GND is on pins 5, 8. These pins will be joined.");
    h.get_by_label("Add 4 Labels");
    click(&mut h, "Cancel");
    assert_eq!(h.state().session.revision(), revision);

    open(&mut h);
    fill(&mut h, "8 GND\nSDA\nSCL\nGND");
    click(&mut h, "Add 4 Labels");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(h.state().session.revision() > revision);
    let project = h.state().session.project().unwrap();
    let names: Vec<_> = project.net_labels().iter().map(|label| label.name.as_str()).collect();
    assert_eq!(names, ["SDA", "SCL", "GND", "GND"]);
    assert_eq!(project.wires().len(), 5);
    h.state_mut().run("edit.undo", &json!({}));
    let undone = h.state().session.project().unwrap();
    assert!(undone.net_labels().is_empty());
    assert_eq!(undone.wires(), before.wires());
}

/// An edit made while the form is open leaves only Cancel, as the listed pins may be wrong.
#[test]
fn a_changed_project_stops_the_form() {
    let mut h = header();
    open(&mut h);
    fill(&mut h, "SDA");
    let revision = h.state().session.revision();
    h.state_mut().session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":50_800_000,"y_nm":0,"expected_revision":revision})).unwrap();
    h.run();
    h.get_by_label("View or project changed. Cancel, then choose Label Pins again.");
    assert!(h.state().session.project().unwrap().net_labels().is_empty());
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
}

/// The form opens for exactly one selected symbol.
#[test]
fn the_form_needs_one_symbol() {
    let mut h = header();
    h.state_mut().select(Selection::default());
    h.state_mut().begin_label_pins();
    assert!(matches!(h.state().dialog, Dialog::None));
}
