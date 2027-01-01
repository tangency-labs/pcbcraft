//! The Bus scope in the label form, the bus drawing on the canvas and refused bus names.
use super::*;

/// The open Scope menu's option with this text. The ribbon's disabled Bus wire tool shares the
/// word, so the option is the lowest match: the menu opens below the form's Scope field.
fn option<'h>(h: &'h Harness<'_, PcbApp>, text: &'h str) -> egui_kittest::Node<'h> {
    h.get_all_by_label(text).max_by(|a, b| a.rect().top().total_cmp(&b.rect().top())).unwrap()
}

/// Open the label form with a typed name and choose a scope through the real combo box.
fn form_with_scope(h: &mut Harness<'_, PcbApp>, text: &str, scope: &str) {
    h.key_press(Key::L);
    h.run();
    name(h, text);
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Scope").click();
    h.run();
    option(h, scope).click();
    h.run();
}

/// The Scope menu lists Bus after Local and Global. Choosing it edits nothing until Place arms
/// the placement tool with a bus label. The harness ends on the filled form with Bus chosen.
#[test]
fn bus_scope_is_offered_in_the_label_form() {
    let mut h = editor(1400.);
    let revision = h.state().session.revision();
    h.key_press(Key::L);
    h.run();
    name(&mut h, "D[0..7]");
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Scope").click();
    h.run();
    let local = option(&h, "Local").rect().top();
    let global = option(&h, "Global").rect().top();
    let bus = option(&h, "Bus").rect().top();
    assert!(local < global && global < bus, "Bus follows Local and Global");
    option(&h, "Bus").click();
    h.run();
    assert!(h.query_by_label("Local").is_none(), "the menu closes after a choice");
    assert!(matches!(h.state().dialog, Dialog::NetLabel(_)), "the label form stays open");
    assert!(h.state().views.active.schematic.tool.is_none());
    assert_eq!(h.state().session.revision(), revision, "choosing a scope edits nothing");
    click(&mut h, "Place");
    assert!(
        matches!(h.state().views.active.schematic.tool, Some(Tool::NetLabel { ref label, .. }) if label.style == Style::Bus && label.name == "D[0..7]")
    );
    h.key_press(Key::Escape);
    h.run();
    form_with_scope(&mut h, "D[0..7]", "Bus");
}

/// The open Scope menu lists Local, Global and Bus in that order, and
/// opening it edits nothing. The harness ends with the menu open.
#[test]
fn scope_menu_lists_local_global_and_bus() {
    let mut h = editor(1400.);
    let revision = h.state().session.revision();
    h.key_press(Key::L);
    h.run();
    name(&mut h, "D[0..7]");
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Scope").click();
    h.run();
    let tops = ["Local", "Global", "Bus"].map(|text| option(&h, text).rect().top());
    assert!(tops[0] < tops[1] && tops[1] < tops[2], "{tops:?}");
    assert!(matches!(h.state().dialog, Dialog::NetLabel(_)), "the label form stays open under the menu");
    assert_eq!(h.state().session.revision(), revision, "opening the menu edits nothing");
}

/// Placing a bus label from the form adds one bus label on the clicked point, and one Undo
/// removes it. The harness ends on the placed bus label.
#[test]
fn bus_label_placed_from_the_form_is_one_undo_step() {
    let mut h = editor(1400.);
    let revision = h.state().session.revision();
    form_with_scope(&mut h, "D[0..7]", "Bus");
    click(&mut h, "Place");
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::NetLabel { ref label, .. }) if label.style == Style::Bus));
    let target = Point { x_nm: 0, y_nm: 0 };
    let screen = at(&h, target);
    click_canvas_at(&mut h, screen);
    h.key_press(Key::Escape);
    h.run();
    let project = h.state().session.project().unwrap();
    let [label] = project.net_labels() else { panic!("exactly one label is placed") };
    assert_eq!((label.name.as_str(), label.style, label.at), ("D[0..7]", Style::Bus, target));
    assert_eq!(h.state().session.revision(), revision + 1);
    assert!(h.state().message.is_none());
    click(&mut h, "Undo");
    assert!(h.state().session.project().unwrap().net_labels().is_empty());
    click(&mut h, "Redo");
    assert_eq!(h.state().session.project().unwrap().net_labels().len(), 1);
}

/// A malformed bus name is refused in the form with the grammar's reason and starts no
/// placement; the same text is accepted as an ordinary local label, and the engine refuses it
/// as a bus for every caller. The harness ends on the form showing the refusal.
#[test]
fn malformed_bus_name_is_refused_with_its_reason() {
    let mut h = editor(1400.);
    let revision = h.state().session.revision();
    h.state_mut().run(engine::ADD, &json!({"name":"D[0..64]","style":"local","x_nm":0,"y_nm":0,"expected_revision":revision}));
    assert!(h.state().message.is_none());
    assert_eq!(h.state().session.project().unwrap().net_labels()[0].style, Style::Local);
    let before_refused = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.state_mut().run(engine::ADD, &json!({"name":"D[0..64]","style":"bus","x_nm":0,"y_nm":-2_540_000,"expected_revision":revision + 1}));
    h.run();
    assert!(h.state().message.as_deref().unwrap_or_default().contains("at most 64 members"));
    assert_eq!(h.state().session.project().unwrap().net_labels().len(), 1);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before_refused);
    click(&mut h, "Undo");
    assert!(h.state().session.project().unwrap().net_labels().is_empty());
    let after_undo = encode_documents(h.state().session.snapshot().unwrap()).unwrap();

    form_with_scope(&mut h, "D[0..64]", "Bus");
    click(&mut h, "Place");
    assert!(h.query_by_label_contains("Enter a bus name such as D[0..7]: a bus carries at most 64 members").is_some());
    assert!(matches!(h.state().dialog, Dialog::NetLabel(_)), "the form stays open on the refusal");
    assert!(h.state().views.active.schematic.tool.is_none(), "no placement starts");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), after_undo);
}

/// A wire started on a bus label's point starts on open canvas instead: the finished wire
/// exists but neither end is the label. Selecting the label then opens its name and Bus scope
/// in the properties panel, where the harness ends.
#[test]
fn bus_label_is_selectable_but_never_a_wire_end() {
    let mut h = editor(1400.);
    let revision = h.state().session.revision();
    h.state_mut().run(engine::ADD, &json!({"name":"A[3..0]","style":"bus","x_nm":0,"y_nm":0,"expected_revision":revision}));
    h.run();
    let point = at(&h, Point { x_nm: 0, y_nm: 0 });

    h.key_press(Key::W);
    h.run();
    click_canvas_at(&mut h, point);
    h.hover_at(point + egui::vec2(120., 0.));
    h.run();
    h.key_press(Key::Enter);
    h.run();
    h.key_press(Key::Escape);
    h.run();
    let project = h.state().session.project().unwrap();
    let [wire] = project.wires() else { panic!("one wire is drawn from the label's point") };
    assert!(
        !wire.endpoints().iter().any(|end| matches!(end, pcbcraft_engine::schematic::WireEndpoint::NetLabel(_))),
        "no wire ends on the bus label"
    );
    assert_eq!(project.net_labels()[0].style, Style::Bus);

    click_canvas_at(&mut h, point + egui::vec2(25., -10.));
    assert!(h.state().views.active.schematic.selection.single_net_label().is_some());
    h.state_mut().properties_open = true;
    h.run();
    assert_eq!(h.get_by_label("Net name").value().as_deref(), Some("A[3..0]"));
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Scope");
}

/// A bus label makes no contact, so sharing an anchor with an ordinary label leaves that label
/// open: its contact ring stays until a real wire reaches it. The bus is attached in neither case.
#[test]
fn coincident_bus_label_does_not_close_an_open_label() {
    let mut h = editor(1400.);
    for (name, style) in [("SIG", "local"), ("D[0..7]", "bus")] {
        let revision = h.state().session.revision();
        h.state_mut().run(engine::ADD, &json!({"name":name,"style":style,"x_nm":0,"y_nm":0,"expected_revision":revision}));
    }
    let project = h.state().session.project().unwrap();
    let [local, bus] = [0, 1].map(|index| project.net_labels()[index].id);
    assert_eq!(project.net_labels()[1].style, Style::Bus);
    assert!(crate::net_labels::attached(project).is_empty(), "a coincident bus is no contact");

    let revision = h.state().session.revision();
    let from = pcbcraft_engine::schematic::WireEndpoint::NetLabel(local).inspect();
    let to = json!({"x_nm":10*pcbcraft_engine::schematic::GRID_NM,"y_nm":0});
    h.state_mut().run(pcbcraft_engine::DRAW_WIRE, &json!({"from":from,"to":to,"bends":[],"expected_revision":revision}));
    let project = h.state().session.project().unwrap();
    assert_eq!(project.wires().len(), 1);
    let attached = crate::net_labels::attached(project);
    assert!(attached.contains(&local), "the wire closes the ordinary label");
    assert!(!attached.contains(&bus), "the bus stays unattached at the same point");
}

/// A bus label does not address a single logical net, so its Properties inspector omits single-net
/// rules and opening Rules directly while it is selected produces no endpoint lookup error.
#[test]
fn bus_label_inspector_and_rules_omit_single_net_actions() {
    let mut h = editor(1400.);
    for (name, style, x_nm) in [("D[0..7]", "bus", 0), ("SIG", "local", 25_400_000)] {
        let revision = h.state().session.revision();
        h.state_mut().run(engine::ADD, &json!({"name":name,"style":style,"x_nm":x_nm,"y_nm":0,"expected_revision":revision}));
    }
    let labels: Vec<_> = h.state().session.project().unwrap().net_labels().iter().map(|label| label.object_id()).collect();

    let app = h.state_mut();
    app.properties_open = true;
    app.views.active.schematic.selection = pcbcraft_engine::selection::Selection::default();
    app.views.active.schematic.selection.net_labels.insert(labels[0].clone());
    h.run();
    assert_eq!(h.get_by_label("Net name").value().as_deref(), Some("D[0..7]"));
    assert!(h.query_by_label("More properties ↗").is_some());
    assert!(h.query_by_label("Net rules…").is_none(), "single-net rules are omitted for a bus label");

    h.state_mut().begin_net_rules();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::Rules(_)));
    assert!(h.state().message.is_none());
    assert!(h.query_by_label_contains("Unknown or foreign selected endpoint").is_none());
    assert!(h.query_by_label("No supported net selected").is_some());
    click_footer_close(&mut h);

    let app = h.state_mut();
    app.views.active.schematic.selection = pcbcraft_engine::selection::Selection::default();
    app.views.active.schematic.selection.net_labels.insert(labels[1].clone());
    h.run();
    assert!(h.query_by_label("Net rules…").is_some(), "ordinary contact net labels still expose Net rules");
    click(&mut h, "Net rules…");
    assert!(matches!(h.state().dialog, Dialog::Rules(_)));
    assert!(h.state().message.is_none());
    assert!(h.query_by_label("No supported net selected").is_none());
    assert!(h.query_by_label("ASSIGNED CLASSES").is_some());
    assert!(h.query_by_label("No class definitions").is_some());
}

/// Selecting multiple bus labels never surfaces bogus net controls or endpoint errors, and
/// box-selecting a bus label alongside a wire still edits that wire's net appearance and rules.
#[test]
fn properties_and_rules_ignore_bus_labels_in_multi_selection() {
    let mut h = editor(1400.);
    for x_nm in [0, 25_400_000] {
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":x_nm,"y_nm":0,"expected_revision":revision}));
    }
    let pins: Vec<Value> = h
        .state()
        .session
        .project()
        .unwrap()
        .symbols()
        .iter()
        .zip(["2", "1"])
        .map(|(symbol, terminal)| json!({"symbol":symbol.id(),"terminal":terminal}))
        .collect();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::CONNECT_PINS, &json!({"from":pins[0],"to":pins[1],"expected_revision":revision}));
    for (name, y_nm) in [("D[0..7]", 10_160_000), ("A[0..3]", 15_240_000)] {
        let revision = h.state().session.revision();
        h.state_mut().run(engine::ADD, &json!({"name":name,"style":"bus","x_nm":0,"y_nm":y_nm,"expected_revision":revision}));
    }
    let project = h.state().session.project().unwrap();
    let wire = project.wires()[0].id();
    let bus_a = project.net_labels()[0].object_id();
    let bus_b = project.net_labels()[1].object_id();

    let app = h.state_mut();
    app.properties_open = true;
    app.views.active.schematic.selection = pcbcraft_engine::selection::Selection::default();
    app.views.active.schematic.selection.net_labels.insert(bus_a.clone());
    app.views.active.schematic.selection.net_labels.insert(bus_b);
    h.run();
    assert!(h.query_by_label("2 items selected").is_some());
    assert!(h.query_by_label("Net rules…").is_none());
    assert!(h.query_by_label("Manage net classes…").is_none());
    assert!(h.query_by_label("Set wire color").is_none());
    assert!(h.query_by_label_contains("Unknown or foreign selected endpoint").is_none());
    assert!(h.state().views.active.schematic.properties.wire_appearance.is_none());

    let mut wire_and_bus = pcbcraft_engine::selection::Selection::one_wire(wire);
    wire_and_bus.net_labels.insert(bus_a);
    h.state_mut().views.active.schematic.selection = wire_and_bus;
    h.run();
    assert!(h.query_by_label("2 items selected").is_some());
    assert!(h.query_by_label_contains("Unknown or foreign selected endpoint").is_none());
    assert!(h.query_by_label("Set wire color").is_some());
    assert!(h.query_by_label("Net rules…").is_some());

    click(&mut h, "Set wire color");
    click(&mut h, "Apply changes");
    assert!(h.state().message.is_none());
    assert_eq!(h.state().session.project().unwrap().wire_appearances().unwrap().len(), 1);

    click(&mut h, "Net rules…");
    assert!(matches!(h.state().dialog, Dialog::Rules(_)));
    assert!(h.state().message.is_none());
    assert!(h.query_by_label_contains("Unknown or foreign selected endpoint").is_none());
    assert!(h.query_by_label("Selection includes geometry without a supported current net.").is_none());
    assert!(h.query_by_label("No supported net selected").is_none());
    assert!(h.query_by_label("ASSIGNED CLASSES").is_some());
    assert!(h.query_by_label("No class definitions").is_some());
}
