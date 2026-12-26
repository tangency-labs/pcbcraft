//! Swapping a selected symbol with an equivalent unit through its context menu and form.
use super::*;
use pcbcraft_engine::{CONNECT_PINS, PLACE_RESISTOR, PLACE_SYMBOL, PLACE_UNIT, library::sources, selection::Selection};

/// A dual amplifier whose two units are declared equivalent and share pin 8.
fn dual_symbol() -> Value {
    let unit = |id: &str, out: &str, input: &str| {
        json!({"id":id,"drawing":[{"type":"rect","min_nm":[-2_540_000,-2_540_000],"max_nm":[2_540_000,2_540_000]}],
            "pins":[{"terminal":out,"at_nm":[5_080_000,0]},{"terminal":input,"at_nm":[-5_080_000,0]}]})
    };
    json!({"format":"pcbcraft-symbol/12","id":"dual-amp","revision":1,"name":"Dual amplifier","reference_prefix":"U","default_value":"Dual",
        "terminals":[{"id":"1","electrical_type":"output"},{"id":"2","electrical_type":"input"},
            {"id":"7","electrical_type":"output"},{"id":"6","electrical_type":"input"}],
        "units":[unit("a", "1", "2"), unit("b", "7", "6")],
        "swap_groups":{"gates":[[{"unit":"a","terminals":["1","2"]},{"unit":"b","terminals":["7","6"]}]]}})
}

/// Both units placed, a resistor wired to the output of unit a, and unit a selected.
fn amplifier<'a>() -> (Harness<'a, PcbApp>, [String; 2]) {
    let mut app = PcbApp::default();
    app.run("project.new", &json!({"name":"Swap"}));
    let manifest = r#"{"format":"pcbcraft-library/1","id":"units","name":"Unit tests","license":"MIT OR Apache-2.0"}"#;
    let documents = json!({"library.json":manifest,"symbols/dual.json":dual_symbol().to_string()});
    app.session.execute(sources::LOAD, &json!({"source":"units","documents":documents})).unwrap();
    let digest = sources::symbol_digest(&app.session.libraries().latest_symbol("units", "dual-amp").unwrap()).unwrap();
    let run = |app: &mut PcbApp, command: &str, mut params: Value| {
        params["expected_revision"] = json!(app.session.revision());
        app.run(command, &params);
        assert_eq!(app.message, None);
    };
    let place = json!({"library":"units","definition":"dual-amp","definition_revision":1,"definition_digest":digest,"x_nm":0,"y_nm":0});
    run(&mut app, PLACE_SYMBOL, place);
    let part = app.session.project().unwrap().symbols()[0].component_id();
    run(&mut app, PLACE_UNIT, json!({"component":part,"unit":"b","x_nm":0,"y_nm":20_320_000}));
    run(&mut app, PLACE_RESISTOR, json!({"x_nm":25_400_000,"y_nm":0}));
    let ids: Vec<_> = app.session.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    run(&mut app, CONNECT_PINS, json!({"from":{"symbol":ids[0],"terminal":"1"},"to":{"symbol":ids[2],"terminal":"1"}}));
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h.state_mut().select(Selection::one_symbol(ids[0].clone()));
    h.run();
    (h, [ids[0].clone(), ids[1].clone()])
}

/// The amplifier pin each wire ends on.
fn wired_pin(h: &Harness<'_, PcbApp>, symbol: &str) -> String {
    let project = h.state().session.project().unwrap();
    let ends = project.wires()[0].endpoints().map(|end| end.inspect());
    ends.iter().find(|end| end["symbol"] == symbol).unwrap()["terminal"].as_str().unwrap().to_owned()
}

/// The context menu opens a preview of the changed pins. Cancel edits nothing; Swap Units
/// changes the pins behind both drawings as one undo step.
#[test]
fn the_context_menu_previews_and_swaps_two_units() {
    let (mut h, [a, _]) = amplifier();
    let revision = h.state().session.revision();
    let open = |h: &mut Harness<'_, PcbApp>| {
        let canvas = h.get_by_label("Schematic canvas").rect();
        let at = h.state().views.active.camera.screen(pcbcraft_engine::schematic::Point { x_nm: 0, y_nm: 0 }, canvas);
        h.hover_at(at);
        h.run();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
            h.run();
        }
        click(h, "Swap Unit…");
        assert!(matches!(h.state().dialog, Dialog::UnitSwap(_)));
    };
    open(&mut h);
    h.get_by_label("Swap Unit U1 A");
    h.get_by_label("The drawings and wires stay in place. These pins change:");
    assert_eq!(h.get_all_by_label("Unconnected").count(), 3);
    click(&mut h, "Cancel");
    assert_eq!((h.state().session.revision(), wired_pin(&h, &a).as_str()), (revision, "1"));

    open(&mut h);
    click(&mut h, "Swap Units");
    assert!(matches!(h.state().dialog, Dialog::None), "{:?}", h.state().dialog);
    assert_eq!((h.state().session.revision(), wired_pin(&h, &a).as_str()), (revision + 1, "7"));
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(wired_pin(&h, &a), "1");
}

/// A refusal is shown instead of the pin list, and Swap Units stays disabled.
#[test]
fn a_locked_designator_is_explained_in_the_form() {
    let (mut h, [_, b]) = amplifier();
    let revision = h.state().session.revision();
    let fields = json!({"symbol":b,"reference":"U1","value":"Dual","designator_locked":true,"expected_revision":revision});
    h.state_mut().run(pcbcraft_engine::SET_SYMBOL_FIELDS, &fields);
    h.state_mut().begin_unit_swap();
    h.run();
    h.get_by_label_contains("U1 has a locked designator.");
    assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "Swap Units").accesskit_node().is_disabled());
}

/// An edit made while the form is open leaves only Cancel.
#[test]
fn a_changed_project_stops_the_unit_swap() {
    let (mut h, _) = amplifier();
    h.state_mut().begin_unit_swap();
    h.run();
    let revision = h.state().session.revision();
    h.state_mut().session.apply(PLACE_RESISTOR, &json!({"x_nm":50_800_000,"y_nm":0,"expected_revision":revision})).unwrap();
    h.run();
    h.get_by_label("View or project changed. Cancel, then choose Swap Unit again.");
    assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "Swap Units").accesskit_node().is_disabled());
}

/// Only a symbol with an equivalent placed unit opens the form.
#[test]
fn a_symbol_without_an_equivalent_unit_opens_nothing() {
    let (mut h, _) = amplifier();
    let resistor = h.state().session.project().unwrap().symbols()[2].id();
    h.state_mut().select(Selection::one_symbol(resistor));
    h.state_mut().begin_unit_swap();
    assert!(matches!(h.state().dialog, Dialog::None));
}
