//! Voltage rating rules through the ERC dialog: a category without a rule, a refused percentage, one
//! undo step, and the check that runs again afterwards.
use super::*;
use pcbcraft_engine::{
    erc::voltage_rating::{CategoryKey, Rule},
    library::sources,
    part_instances::PLACE_PART,
};

const FIELD: &str = "fixture:voltage-rating";

/// The rating fixture's native records: a capacitor fixed at 6.3 V and its category.
fn documents() -> Value {
    let source = json!({"kind":"fixture","reference":"Rating test fixture","locator":"none"});
    let category = json!({"format":"pcbcraft-category/1","library":"rating-test","id":"capacitor","revision":1,"name":"Capacitor","license":"MIT",
        "fields":{(FIELD):{"name":"Voltage rating","value_type":{"type":"quantity","quantity":"voltage","unit":"V"}}}});
    let part = json!({"format":"pcbcraft-part/2","library":"rating-test","id":"rated","revision":1,"name":"Rated capacitor","license":"MIT","source":source,
        "symbol":{"library":"basic-components","id":"capacitor","revision":3},
        "category":{"definition":{"library":"rating-test","id":"capacitor","revision":1}},
        "fixed_parameters":{(FIELD):{"type":"quantity","value":"6.3","unit":"V"}},
        "packages":{"test":{"name":"Test","footprint":{"library":"basic-components","id":"capacitor-0603","revision":4},"mapping":{"1":["1"],"2":["2"]}}}});
    let library = json!({"format":"pcbcraft-library/1","id":"rating-test","name":"Rating test","license":"MIT"});
    json!({"library.json":library.to_string(),"categories/capacitor.json":category.to_string(),"parts/rated.json":part.to_string()})
}

/// A schematic with one rated capacitor, with the ERC dialog open.
fn open<'a>() -> Harness<'a, PcbApp> {
    let mut app = PcbApp::default();
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    let loaded = app.session.execute(sources::LOAD, &json!({"source":"rating-test","documents":documents()})).unwrap();
    let source = loaded.as_array().unwrap().iter().find(|source| source["source"] == "rating-test").unwrap();
    assert_eq!(source["problems"], json!([]));
    let address = json!({"library":"rating-test","definition":"rated","definition_revision":1});
    let resolved = app.session.execute(sources::RESOLVE_PART, &address).unwrap();
    let mut place = address;
    place["definition_digest"] = resolved["digest"].clone();
    (place["x_nm"], place["y_nm"], place["expected_revision"]) = (json!(0), json!(0), json!(app.session.revision()));
    app.run(PLACE_PART, &place);
    assert_eq!(app.message, None);
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    click(&mut h, "Analyze");
    click(&mut h, "Run electrical rules check");
    h
}

/// Replace the text of the percentage field by typing, as a person does.
fn type_percent(h: &mut Harness<'_, PcbApp>, percent: &str) {
    let input = egui::accesskit::Role::TextInput;
    h.get_by_role_and_label(input, "Use up to (%)").click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run();
    h.get_by_role_and_label(input, "Use up to (%)").type_text(percent);
    h.run();
}

fn rules(h: &Harness<'_, PcbApp>) -> Vec<Rule> {
    h.state().session.project().unwrap().rating_rules().to_vec()
}

/// The ERC dialog opens the rating form for the one capacitor category. A percentage of 0 is
/// refused with OK disabled; 50 % saves the rule in one step and runs the check again, which
/// lists the open capacitor as not checked. Cancel returns to the dialog without an edit, and
/// Undo removes the rule.
#[test]
fn a_rating_rule_is_chosen_from_the_erc_dialog() {
    let mut h = open();
    assert!(h.query_by_label_contains("not checked").is_none(), "without a rule no part is compared");
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::erc::RUN, &json!({"power_budget_margin_percent":70}));
    h.run();
    click(&mut h, "Strict (passive-only nets)");
    click(&mut h, "Voltage ratings…");
    h.get_by_label("Capacitor · 1 part");
    let trigger = h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Rating field").rect().center();
    same_frame_click(&mut h, trigger);
    let option = h.query_all_by_label("Voltage rating").last().unwrap().rect().center();
    same_frame_click(&mut h, option);
    assert_eq!(h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Rating field").value().as_deref(), Some("Voltage rating"));
    type_percent(&mut h, "0");
    h.get_by_label_contains("whole percentage from 1 to 100");
    assert!(h.get_by_label("OK").accesskit_node().is_disabled());
    type_percent(&mut h, "50 %");
    click(&mut h, "OK");
    let category = CategoryKey { library: "rating-test".into(), id: "capacitor".into() };
    assert_eq!(rules(&h), [Rule { category, field: FIELD.into(), percent: 50 }]);
    assert_eq!(h.state().session.revision(), revision + 1);
    // The check ran again: the capacitor's pins are open, so it is listed as not checked.
    assert!(matches!(h.state().dialog, Dialog::NoConnects(_)));
    h.run();
    let (report, status) = h.state().session.erc_report().unwrap();
    assert_eq!(status, pcbcraft_engine::erc::Status::Current);
    assert!(report.strict && report.passive_only_net().unwrap().enabled);
    assert_eq!(report.power_budget().unwrap().margin_percent, 70, "OK keeps the margin of the shown report");
    h.get_by_label("Voltage ratings: 0 within limit · 0 over · 1 not checked");
    h.get_by_label_contains("not checked: fewer than two pins are connected");

    click(&mut h, "Voltage ratings…");
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::NoConnects(_)));
    assert_eq!(h.state().session.revision(), revision + 1, "Cancel changes nothing");
    h.state_mut().run("edit.undo", &json!({}));
    assert!(rules(&h).is_empty());
}
