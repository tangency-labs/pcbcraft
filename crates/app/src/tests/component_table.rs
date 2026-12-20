//! #83 component table: one row per physical component, display-only filter and sort, and a
//! grouped field edit previewed and applied through `part.set_fields` as one undo step.
use super::*;
use pcbcraft_engine::{PLACE_RESISTOR, PLACE_UNIT, persistence::encode_documents};

/// Four resistors and a two-unit amplifier with both units placed. R2 and R3 carry a
/// manufacturer; R1 carries a datasheet and a custom field, all set through commands.
fn editor() -> Harness<'static, PcbApp> {
    let mut app = PcbApp::default();
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({}));
    for i in 0..4 {
        app.run(PLACE_RESISTOR, &json!({"x_nm": i * 10_160_000, "y_nm": 0, "expected_revision": app.session.revision()}));
    }
    app.run(
        pcbcraft_engine::library::sources::LOAD,
        &json!({"source":"units","documents":{
            "library.json":include_str!("../../../../examples/native-parts/library.json"),
            "symbols/dual.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
        }}),
    );
    let definition = app.session.libraries().latest_symbol("parts-demo", "dual-amplifier").unwrap();
    let revision = app.session.revision();
    app.place_catalog_symbol(&definition, json!({"x_nm":0,"y_nm":25_400_000,"expected_revision":revision}));
    let amplifier = app.session.project().unwrap().symbols().last().unwrap().component_id();
    app.run(PLACE_UNIT, &json!({"component":amplifier,"unit":"b","x_nm":25_400_000,"y_nm":25_400_000,"expected_revision":app.session.revision()}));
    let ids: Vec<String> = app.session.project().unwrap().components().map(|part| part.id()).collect();
    let maker = json!({"manufacturer":{"name":"Manufacturer","value":"Old Maker"}});
    app.run(
        "part.set_fields",
        &json!({"edits":[
            {"component":ids[0],"fields":{"datasheet":{"name":"Datasheet","value":"https://example.com/r.pdf"},
                "6f9a2a3c-0c6b-4a55-9d2e-2b1d7f0c1a11":{"name":"Tolerance","value":"1%"}}},
            {"component":ids[1],"fields":maker},
            {"component":ids[2],"fields":maker},
        ],"expected_revision":app.session.revision()}),
    );
    assert!(app.message.is_none(), "{:?}", app.message);
    for view in app.views.all_mut() {
        view.filters_open = false;
    }
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h
}

/// Open the Modify menu on the schematic's Capture ribbon.
fn open(h: &mut Harness<'_, PcbApp>) {
    click(h, "Capture");
    click_ribbon(h, "Review and edit component fields in a table", "Modify", "Edit Component Fields");
}

/// Click a table row by its reference, with real modifier state for Shift and Ctrl.
fn row(h: &mut Harness<'_, PcbApp>, reference: &str, modifiers: Modifiers) {
    let at = h.get_by_label(reference).rect().center();
    h.hover_at(at);
    h.run();
    h.event(egui::Event::ModifiersChanged(modifiers));
    for pressed in [true, false] {
        h.event(egui::Event::PointerMoved(at));
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers });
        if pressed {
            h.run_steps(1);
        } else {
            h.run();
        }
    }
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    h.run();
}

/// Choose the grouped edit's field. The popup option is drawn after the same-named header.
fn field(h: &mut Harness<'_, PcbApp>, name: &str) {
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Field").click();
    h.run();
    h.query_all_by_label(name).last().unwrap().click();
    h.run();
}

/// Type the new value into the grouped edit.
fn value(h: &mut Harness<'_, PcbApp>, text: &str) {
    h.get_by_label("New value").click();
    h.run();
    h.get_by_label("New value").type_text(text);
    h.run();
}

/// The authored field of the component with this reference, or None when absent.
fn field_of(h: &Harness<'_, PcbApp>, reference: &str, id: &str) -> Option<String> {
    let project = h.state().session.project().unwrap();
    let part = project.components().find(|part| part.reference() == reference)?;
    part.metadata.fields.get(id).map(|field| field.value.clone())
}

/// Saved bytes of the current project.
fn bytes(h: &Harness<'_, PcbApp>) -> std::collections::BTreeMap<String, Vec<u8>> {
    encode_documents(h.state().session.snapshot().unwrap()).unwrap()
}

#[test]
fn inline_enter_edits_only_one_cell_and_undo_restores_it() {
    let mut h = editor();
    let before = bytes(&h);
    open(&mut h);
    row(&mut h, "R1", Modifiers::NONE);
    h.key_press(Key::Enter);
    h.run();
    h.event(egui::Event::Text("R99".into()));
    h.run();
    assert_eq!(bytes(&h), before);
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(field_of(&h, "R99", "datasheet").as_deref(), Some("https://example.com/r.pdf"));
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(bytes(&h), before);
}

#[test]
fn rejected_inline_reference_can_be_corrected_without_reopening_the_cell() {
    let mut h = editor();
    let before = bytes(&h);
    open(&mut h);
    row(&mut h, "R1", Modifiers::NONE);
    h.key_press(Key::Enter);
    h.run();
    h.event(egui::Event::Text("R2".into()));
    h.run();
    h.key_press(Key::Enter);
    h.run();
    h.get_by_label_contains("another component is already R2");
    assert_eq!(bytes(&h), before);

    // Append to the rejected text rather than replacing it or starting a new edit.
    h.key_press(Key::End);
    h.run();
    h.event(egui::Event::Text("9".into()));
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(field_of(&h, "R29", "datasheet").as_deref(), Some("https://example.com/r.pdf"));
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(bytes(&h), before);
}

#[test]
fn inline_draft_survives_window_focus_loss_and_scrolling_off_screen() {
    let mut h = editor();
    for i in 4..34 {
        let revision = h.state().session.revision();
        h.state_mut().run(PLACE_RESISTOR, &json!({"x_nm": i * 10_160_000, "y_nm": 0, "expected_revision": revision}));
    }
    open(&mut h);
    row(&mut h, "R1", Modifiers::NONE);
    h.key_press(Key::Enter);
    h.run();
    h.event(egui::Event::Text("R99".into()));
    h.run();
    h.input_mut().focused = false;
    h.step();
    h.input_mut().focused = true;
    h.run();
    let at = h.get_by_label("R3").rect().center();
    h.hover_at(at);
    h.run();
    h.event(egui::Event::MouseWheel {
        source: egui::MouseWheelSource::Unknown,
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0., -30.),
        phase: egui::TouchPhase::Move,
        modifiers: Modifiers::NONE,
    });
    h.run();
    assert!(h.query_by_label("R2").is_none());
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(field_of(&h, "R99", "datasheet").as_deref(), Some("https://example.com/r.pdf"));
}

#[test]
fn inline_double_click_cancels_on_escape_and_refuses_a_stale_draft() {
    let mut h = editor();
    open(&mut h);
    let before = bytes(&h);
    let at = h.get_by_label("https://example.com/r.pdf").rect().center();
    // Harness idle frames exceed the double-click interval. Send both clicks within 100 ms.
    let start = h.ctx.input(|i| i.time) + 1.;
    h.input_mut().time = Some(start);
    h.event(egui::Event::PointerMoved(at));
    h.step();
    for (index, pressed) in [true, false, true, false].into_iter().enumerate() {
        h.input_mut().time = Some(start + (index + 1) as f64 / 60.);
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.step();
    }
    h.run();
    h.event(egui::Event::Text("cancelled".into()));
    h.run();
    assert!(h.query_by_label("https://example.com/r.pdf").is_none());
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(bytes(&h), before);
    row(&mut h, "R2", Modifiers::NONE);
    h.key_press(Key::Enter);
    h.run();
    h.event(egui::Event::Text("R88".into()));
    h.run();
    h.state_mut().run("project.rename", &json!({"name":"Renamed"}));
    let renamed = bytes(&h);
    h.key_press(Key::Enter);
    h.run();
    h.get_by_label_contains("project changed");
    assert_eq!(bytes(&h), renamed);

    // Remove the first refusal without changing the revision or reopening the editor.
    let Dialog::ComponentTable(table) = &mut h.state_mut().dialog else { panic!("component table closed") };
    table.clear_error();
    h.event(egui::Event::Text("R89".into()));
    h.run();
    assert!(h.query_by_label_contains("project changed").is_none());
    h.key_press(Key::Enter);
    h.run();
    h.get_by_label_contains("project changed");
    let editor = h.query_all_by_role(egui::accesskit::Role::TextInput).find(|node| node.is_focused()).expect("retry keeps the cell focused");
    assert_eq!(editor.value().as_deref(), Some("R89"));
    assert_eq!(bytes(&h), renamed);
}

#[test]
fn fill_down_from_a_selected_cell_uses_one_undo_for_three_rows() {
    let mut h = editor();
    let before = bytes(&h);
    open(&mut h);
    click(&mut h, "https://example.com/r.pdf");
    row(&mut h, "R3", Modifiers::SHIFT);
    click(&mut h, "Preview fill-down");
    h.get_by_label("2 field changes on 2 components");
    assert_eq!(bytes(&h), before);
    click(&mut h, "Apply");
    for reference in ["R1", "R2", "R3"] {
        assert_eq!(field_of(&h, reference, "datasheet").as_deref(), Some("https://example.com/r.pdf"));
    }
    assert_eq!(field_of(&h, "R4", "datasheet"), None);
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(bytes(&h), before);
}

#[test]
fn fill_and_replace_keep_optional_field_whitespace() {
    let mut h = editor();
    set_field(&mut h, "R1", "manufacturer", "Manufacturer", " ACME ");
    open(&mut h);
    row(&mut h, "R1", Modifiers::NONE);
    row(&mut h, "R3", Modifiers::SHIFT);
    field(&mut h, "Manufacturer");
    click(&mut h, "Preview fill-down");
    click(&mut h, "Apply");
    for reference in ["R1", "R2", "R3"] {
        assert_eq!(field_of(&h, reference, "manufacturer").as_deref(), Some(" ACME "));
    }
    for label in ["Find", "Replace with"] {
        h.get_by_label(label).click();
        h.run();
        h.get_by_label(label).type_text("ACME");
        h.run();
    }
    click(&mut h, "Preview replacements in shown rows");
    h.get_by_label("No matching changes.");
    h.get_by_label("Replace with").click();
    h.run();
    h.key_press(Key::End);
    h.run();
    h.event(egui::Event::Text("2".into()));
    h.run();
    click(&mut h, "Preview replacements in shown rows");
    click(&mut h, "Apply");
    assert_eq!(field_of(&h, "R2", "manufacturer").as_deref(), Some(" ACME2 "));
}

/// A secondary click on the range endpoint keeps the anchor and uses the clicked column,
/// even if the grouped field picker points elsewhere.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn selected_cell_menu_previews_fill_and_set_without_reselecting() {
    use super::assembly_export::live_click;

    let mut h = editor();
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    let rows = h.state().session.project().unwrap().component_rows();
    let revision = h.state().session.revision();
    h.state_mut().run(
        "part.set_fields",
        &json!({"edits":[
            {"component":rows[0].component,"value":"1.23k"}, {"component":rows[1].component,"value":"2.34k"}
        ],"expected_revision":revision}),
    );
    h.run();
    let before = bytes(&h);
    open(&mut h);
    row(&mut h, "1.23k", Modifiers::NONE);
    row(&mut h, "2.34k", Modifiers::SHIFT);
    for action in ["fill", "set"] {
        field(&mut h, "Manufacturer");
        let pos = h.get_by_label("2.34k").rect().center();
        h.hover_at(pos);
        h.run();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
            h.step();
        }
        h.run();
        h.get_by_label("5 components · 5 shown · 2 selected");
        live_click(&mut h, &format!("component_table:{}/value:menu:{action}", rows[1].component));
        let expected = if action == "set" {
            h.event(egui::Event::Text("3k".into()));
            h.run();
            h.key_press(Key::Enter);
            h.run();
            h.get_by_label("2 field changes on 2 components");
            "3k"
        } else {
            h.get_by_label("1 field changes on 1 components");
            assert_eq!(h.query_all_by_label("1.23k").count(), 2);
            "1.23k"
        };
        assert_eq!(bytes(&h), before);
        click(&mut h, "Apply");
        let edited = h.state().session.project().unwrap().component_rows();
        assert_eq!(edited[0].value, expected);
        assert_eq!(edited[1].value, expected);
        assert_eq!(edited[2].value, rows[2].value);
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        assert_eq!(bytes(&h), before);
    }
}

/// Named clicks select an idle cell, then focus the two replacement inputs independently.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn named_cell_and_replacement_targets_edit_the_chosen_column() {
    use super::assembly_export::{command, live_click};

    let mut h = editor();
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    open(&mut h);
    let rows = h.state().session.project().unwrap().component_rows();
    let part = rows.iter().find(|row| row.reference == "R2").unwrap();
    let cell = format!("component_table/{}/field:manufacturer", part.component);
    let find = "dialog:component_table:find";
    let replace = "dialog:component_table:replace";
    let toggle = "dialog:component_table:toggle_replace";
    live_click(&mut h, toggle);
    assert!(h.query_by_label("Find").is_none());
    h.get_by_label("Find and Replace · All shown rows (5), regardless of selection");
    live_click(&mut h, toggle);
    let y = h.get_by_label("Find").rect().center().y;
    for label in ["Replace with", "Preview replacements in shown rows"] {
        assert!((h.get_by_label(label).rect().center().y - y).abs() <= 1., "{label} is misaligned");
    }
    for name in [cell.as_str(), find, replace] {
        let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":name})).unwrap();
        assert!(handles["handles"].as_array().unwrap().iter().any(|item| item["name"] == name && item["enabled"] == true), "{handles}");
    }
    live_click(&mut h, &cell);
    h.get_by_label("5 components · 5 shown · 1 selected");
    h.key_press(Key::Enter);
    h.run();
    h.event(egui::Event::Text("First Maker".into()));
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(field_of(&h, "R2", "manufacturer").as_deref(), Some("First Maker"));
    for (handle, text) in [(find, "Maker"), (replace, "Supplier")] {
        live_click(&mut h, handle);
        h.event(egui::Event::Text(text.into()));
        h.run();
    }
    live_click(&mut h, "button:Preview replacements in shown rows");
    h.get_by_label("2 field changes on 2 components");
    live_click(&mut h, "button:Apply");
    assert_eq!(field_of(&h, "R2", "manufacturer").as_deref(), Some("First Supplier"));
    assert_eq!(field_of(&h, "R3", "manufacturer").as_deref(), Some("Old Supplier"));
}

/// Even with no selection, the filter's input frame must already show the replacement scope.
#[test]
fn replacement_scope_updates_on_the_filter_input_frame() {
    let mut h = editor();
    open(&mut h);
    field(&mut h, "Manufacturer");
    for (label, text) in [("Find", "Old"), ("Replace with", "New")] {
        h.get_by_label(label).click();
        h.run();
        h.get_by_label(label).type_text(text);
        h.run();
    }
    h.get_by_label("Filter components").click();
    h.run();
    h.event(egui::Event::Text("R2".into()));
    h.step();
    h.get_by_label("5 components · 1 shown · 0 selected");
    h.get_by_label("Find and Replace · All shown rows (1), regardless of selection");
    click(&mut h, "Preview replacements in shown rows");
    h.get_by_label("1 field changes on 1 components");
    click(&mut h, "Apply");
    assert_eq!(field_of(&h, "R2", "manufacturer").as_deref(), Some("New Maker"));
    assert_eq!(field_of(&h, "R3", "manufacturer").as_deref(), Some("Old Maker"));
}

#[test]
fn replacements_preview_each_distinct_result_and_apply_together() {
    let mut h = editor();
    let before = bytes(&h);
    open(&mut h);
    field(&mut h, "Reference");
    for (label, text) in [("Find", "R"), ("Replace with", "RES")] {
        h.get_by_label(label).click();
        h.run();
        h.get_by_label(label).type_text(text);
        h.run();
    }
    click(&mut h, "Preview replacements in shown rows");
    h.get_by_label("4 field changes on 4 components");
    for n in 1..=4 {
        assert_eq!(h.query_all_by_label(&format!("R{n}")).count(), 3);
        h.get_by_label(&format!("RES{n}"));
    }
    assert_eq!(bytes(&h), before);
    click(&mut h, "Apply");
    let rows = h.state().session.project().unwrap().component_rows();
    assert_eq!(rows.iter().map(|row| row.reference.as_str()).collect::<Vec<_>>(), ["RES1", "RES2", "RES3", "RES4", "U1"]);
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(bytes(&h), before);
}

/// One field set on three selected parts is previewed with every change, applied as one undo
/// step, and leaves every other field and every unselected part untouched.
#[test]
fn a_field_edit_across_several_parts_is_previewed_and_applied_as_one_undo_step() {
    let mut h = editor();
    let before = bytes(&h);
    let revision = h.state().session.revision();
    open(&mut h);
    row(&mut h, "R1", Modifiers::NONE);
    row(&mut h, "R3", Modifiers::SHIFT);
    h.get_by_label("5 components · 5 shown · 3 selected");
    field(&mut h, "Manufacturer");
    value(&mut h, "Acme");
    click(&mut h, "Preview change to 3 selected");
    h.get_by_label("3 field changes on 3 components");
    assert_eq!(h.query_all_by_label("Old Maker").count(), 4, "two table cells and two old values in the preview");
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(bytes(&h), before);
    click(&mut h, "Apply");
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    assert_eq!(h.state().session.revision(), revision + 1);
    for reference in ["R1", "R2", "R3"] {
        assert_eq!(field_of(&h, reference, "manufacturer").as_deref(), Some("Acme"));
    }
    assert_eq!(field_of(&h, "R1", "datasheet").as_deref(), Some("https://example.com/r.pdf"));
    assert_eq!(field_of(&h, "R1", "6f9a2a3c-0c6b-4a55-9d2e-2b1d7f0c1a11").as_deref(), Some("1%"));
    assert_eq!(field_of(&h, "R4", "manufacturer"), None);
    let after = bytes(&h);
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(bytes(&h), before);
    h.state_mut().run("edit.redo", &json!({}));
    h.run();
    assert_eq!(bytes(&h), after);
}

/// A matrix pick selects both units but must not center the blank gap at high zoom.
#[test]
fn variant_matrix_reveals_a_unit_of_a_spread_out_part() {
    let mut h = editor();
    let before = bytes(&h);
    let app = h.state_mut();
    app.views.active.camera.set_zoom(32.);
    app.open_variants();
    h.run();
    click(&mut h, "U1");
    h.run();
    let app = h.state();
    let view = &app.views.active;
    assert_eq!(view.schematic.selection.symbols.len(), 2);
    let project = app.session.project().unwrap();
    assert!(project.symbols().iter().any(|unit| {
        project.reference(unit) == "U1" && view.camera.shows(egui::Rect::from_pos(view.camera.screen(unit.position, egui::Rect::ZERO)))
    }));
    assert_eq!(bytes(&h), before);
}

/// The two-unit amplifier is one row; editing its value changes the one component both units
/// share, in one change.
#[test]
fn a_multi_unit_component_is_one_row_and_edited_once() {
    let mut h = editor();
    open(&mut h);
    h.get_by_label("5 components · 5 shown · 0 selected");
    row(&mut h, "U1", Modifiers::NONE);
    field(&mut h, "Value");
    value(&mut h, "Dual op-amp");
    click(&mut h, "Preview change to 1 selected");
    h.get_by_label("1 field changes on 1 components");
    click(&mut h, "Apply");
    let project = h.state().session.project().unwrap();
    assert_eq!(project.components().count(), 5);
    let units: Vec<_> = project.symbols().iter().filter(|symbol| project.reference(symbol) == "U1").collect();
    assert_eq!(units.len(), 2);
    assert!(units.iter().all(|symbol| project.component(symbol).unwrap().value() == "Dual op-amp"));
}

/// The engine refuses a duplicate reference and an incompatible footprint mapping; the table
/// shows its message naming the component by its reference, offers no Apply and leaves the
/// project and history unchanged.
#[test]
fn duplicate_references_and_incompatible_footprints_are_refused_unchanged() {
    let mut h = editor();
    let before = bytes(&h);
    let revision = h.state().session.revision();
    open(&mut h);
    row(&mut h, "R1", Modifiers::NONE);
    row(&mut h, "R2", Modifiers::SHIFT);
    field(&mut h, "Reference");
    value(&mut h, "R9");
    click(&mut h, "Preview change to 2 selected");
    h.get_by_label_contains("another component is already R9");
    let named =
        |h: &Harness<'_, PcbApp>, reference: &str| h.query_by_label_contains(&format!("{reference}: another component is already R9")).is_some();
    assert!(named(&h, "R1") || named(&h, "R2"), "the refusal names the component by its reference");
    assert!(h.query_by_label("Apply").is_none());
    row(&mut h, "U1", Modifiers::NONE);
    field(&mut h, "Footprint");
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Footprint").click();
    h.run();
    h.get_by_label_contains("basic-components / resistor-0402").click();
    h.run();
    click(&mut h, "Preview change to 1 selected");
    h.get_by_label_contains("Package must");
    assert!(h.query_by_label("Apply").is_none());
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(bytes(&h), before);
}

/// Rows the filter hides are not edited even when selected, and the edited field is the only
/// field that changes on the shown rows.
#[test]
fn a_filtered_selection_edits_only_shown_rows_and_keeps_other_fields() {
    let mut h = editor();
    open(&mut h);
    row(&mut h, "R1", Modifiers::NONE);
    row(&mut h, "R3", Modifiers::SHIFT);
    h.get_by_label("Filter components").click();
    h.run();
    h.get_by_label("Filter components").type_text("old maker");
    h.run();
    h.get_by_label("5 components · 2 shown · 2 selected");
    field(&mut h, "Part number");
    value(&mut h, "PN-100");
    click(&mut h, "Preview change to 2 selected");
    click(&mut h, "Apply");
    assert_eq!(field_of(&h, "R1", "manufacturer_part_number"), None);
    for reference in ["R2", "R3"] {
        assert_eq!(field_of(&h, reference, "manufacturer_part_number").as_deref(), Some("PN-100"));
        assert_eq!(field_of(&h, reference, "manufacturer").as_deref(), Some("Old Maker"));
    }
    assert_eq!(field_of(&h, "R1", "datasheet").as_deref(), Some("https://example.com/r.pdf"));
}

/// Cancelling a preview or closing the table changes nothing and adds no history.
#[test]
fn cancel_and_close_leave_the_project_and_history_unchanged() {
    let mut h = editor();
    let before = h.state().session.snapshot().unwrap();
    open(&mut h);
    row(&mut h, "R4", Modifiers::NONE);
    field(&mut h, "Datasheet");
    value(&mut h, "https://example.com/new.pdf");
    click(&mut h, "Preview change to 1 selected");
    click(&mut h, "Cancel");
    assert!(h.query_by_label("Apply").is_none());
    click(&mut h, "Preview change to 1 selected");
    h.key_press(Key::Escape);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(field_of(&h, "R2", "manufacturer"), None, "undo reverts the fixture's own edit, not a table edit");
}

/// An edit made elsewhere after the preview makes Apply stale: the engine refuses it and the
/// table shows the refusal, leaving the other edit in place.
#[test]
fn a_preview_made_stale_by_another_edit_is_refused() {
    let mut h = editor();
    open(&mut h);
    row(&mut h, "R4", Modifiers::NONE);
    field(&mut h, "Value");
    value(&mut h, "22k");
    click(&mut h, "Preview change to 1 selected");
    h.state_mut().run("project.rename", &json!({"name":"Renamed"}));
    let renamed = h.state().session.snapshot().unwrap();
    click(&mut h, "Apply");
    h.get_by_label_contains("project changed");
    assert!(Arc::ptr_eq(&renamed, &h.state().session.snapshot().unwrap()));
    assert_ne!(h.state().session.project().unwrap().components().nth(3).unwrap().value(), "22k");
}

/// Sorting and filtering change only the display: saving afterwards gives the same bytes. An
/// applied edit survives native Save and Open, and saving the reopened project is byte-identical.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn sort_and_filter_keep_saved_bytes_and_an_edit_reopens_identically() {
    let mut h = editor();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("component-table");
    h.state_mut().files.use_stand_in();
    let save = |h: &mut Harness<'_, PcbApp>| {
        h.key_press_modifiers(Modifiers::COMMAND, Key::S);
        h.run();
        h.state_mut().files.finish_stand_in(path.clone());
        h.run();
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
        pcbcraft_storage::load(&path).unwrap()
    };
    let saved = save(&mut h);
    open(&mut h);
    let top = |h: &Harness<'_, PcbApp>, reference: &str| h.get_by_label(reference).rect().top();
    assert!(top(&h, "R1") < top(&h, "U1"));
    click(&mut h, "Reference");
    click(&mut h, "Reference");
    assert!(top(&h, "U1") < top(&h, "R1"), "Z to A puts U1 first");
    h.get_by_label("Filter components").click();
    h.run();
    h.get_by_label("Filter components").type_text("R");
    h.run();
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(save(&mut h), saved);
    open(&mut h);
    row(&mut h, "R2", Modifiers::NONE);
    field(&mut h, "Value");
    value(&mut h, "4.7k");
    click(&mut h, "Preview change to 1 selected");
    click(&mut h, "Apply");
    h.key_press(Key::Escape);
    h.run();
    let edited = save(&mut h);
    let revision = h.state().session.revision();
    h.state_mut().files.open_path_for_test(&path, revision);
    h.run();
    assert_eq!(h.state().session.project().unwrap().components().nth(1).unwrap().value(), "4.7k");
    assert_eq!(save(&mut h), edited);
}

/// A footprint chosen for two selected resistors is assigned to both with the catalog's default
/// pin mapping, as one change per part.
#[test]
fn a_footprint_is_assigned_to_selected_parts_with_their_default_mapping() {
    let mut h = editor();
    open(&mut h);
    row(&mut h, "R3", Modifiers::NONE);
    row(&mut h, "R4", Modifiers::SHIFT);
    field(&mut h, "Footprint");
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Footprint").click();
    h.run();
    h.get_by_label_contains("basic-components / resistor-0402").click();
    h.run();
    click(&mut h, "Preview change to 2 selected");
    h.get_by_label("2 field changes on 2 components");
    click(&mut h, "Apply");
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    let rows = h.state().session.project().unwrap().component_rows();
    let assigned: Vec<_> = rows.iter().filter(|row| row.footprint.is_some()).map(|row| row.reference.as_str()).collect();
    assert_eq!(assigned, ["R3", "R4"]);
    assert!(rows.iter().all(|row| row.footprint.as_ref().is_none_or(|footprint| footprint.definition == "resistor-0402")));
}

/// A footprint edit that keeps a row's package keeps the pads that package leaves unconnected,
/// so the row is unchanged instead of refused.
#[test]
fn a_footprint_edit_keeping_the_package_keeps_its_unconnected_pads() {
    let mut h = editor();
    let project = h.state().session.project().unwrap();
    let package = project.footprint_catalog().into_iter().find(|package| package.id == "header-1x03-254").unwrap();
    let component = project.components().find(|part| part.reference() == "R3").unwrap().id();
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ASSIGN_FOOTPRINT,
        &json!({"component":component,"library":package.library,"definition":package.id,"definition_revision":package.revision,
            "mapping":{"1":"1","2":"2"},"unconnected_pads":["3"],"expected_revision":revision}),
    );
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    h.run();
    open(&mut h);
    row(&mut h, "R3", Modifiers::NONE);
    field(&mut h, "Footprint");
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Footprint").click();
    h.run();
    h.get_by_label_contains("basic-components / header-1x03-254").click();
    h.run();
    click(&mut h, "Preview change to 1 selected");
    assert!(h.query_by_label("The selected components already have this value.").is_some(), "the unchanged package was not kept as it is");
}

/// Give the component with this reference one custom field through the shared edit command.
fn set_field(h: &mut Harness<'_, PcbApp>, reference: &str, id: &str, name: &str, value: &str) {
    let component = h.state().session.project().unwrap().components().find(|part| part.reference() == reference).unwrap().id();
    let revision = h.state().session.revision();
    h.state_mut()
        .run("part.set_fields", &json!({"edits":[{"component":component,"fields":{id:{"name":name,"value":value}}}],"expected_revision":revision}));
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    h.run();
}

/// Custom field names that differ only in non-ASCII case share one column, every row shows its
/// own value there, and an edit changes the existing field instead of adding a second one.
#[test]
fn custom_fields_differing_only_in_non_ascii_case_share_one_column_and_edit_in_place() {
    let mut h = editor();
    set_field(&mut h, "R2", "8b1e5c2d-3f4a-4b6c-9d7e-1a2b3c4d5e6f", "Étage", "upper");
    set_field(&mut h, "R3", "9c2f6d3e-4a5b-4c7d-8e9f-2b3c4d5e6f70", "étage", "lower");
    open(&mut h);
    assert!(h.query_by_label("lower").is_some(), "R3 shows its own value in the shared column");
    row(&mut h, "R3", Modifiers::NONE);
    field(&mut h, "Étage");
    value(&mut h, "middle");
    click(&mut h, "Preview change to 1 selected");
    click(&mut h, "Apply");
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    assert_eq!(field_of(&h, "R3", "9c2f6d3e-4a5b-4c7d-8e9f-2b3c4d5e6f70").as_deref(), Some("middle"));
    let part = h.state().session.project().unwrap().components().find(|part| part.reference() == "R3").unwrap();
    assert_eq!(part.metadata.fields.values().filter(|field| field.name.to_lowercase() == "étage").count(), 1, "no second field was added");
}

/// A custom field named like a standard column is its own field choice, told apart from the
/// standard one in the header, the field picker and the preview: editing it changes that field
/// and never writes the standard one.
#[test]
fn a_custom_field_named_like_a_standard_column_is_edited_as_itself() {
    const CUSTOM: &str = "Manufacturer (custom field)";
    let mut h = editor();
    set_field(&mut h, "R4", "a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d", "Manufacturer", "Custom Co");
    open(&mut h);
    assert_eq!(h.query_all_by_label(CUSTOM).count(), 1, "the custom column header is marked");
    assert_eq!(h.query_all_by_label("Manufacturer").count(), 1, "the standard column header keeps its name");
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Field").click();
    h.run();
    assert_eq!(h.query_all_by_label(CUSTOM).count(), 2, "the picker lists the custom field apart");
    assert_eq!(h.query_all_by_label("Manufacturer").count(), 2, "the picker lists the standard field by its own name");
    h.key_press(egui::Key::Escape);
    h.run();
    row(&mut h, "R4", Modifiers::NONE);
    field(&mut h, CUSTOM);
    value(&mut h, "New Co");
    let shown = h.query_all_by_label(CUSTOM).count();
    click(&mut h, "Preview change to 1 selected");
    assert_eq!(h.query_all_by_label(CUSTOM).count(), shown + 1, "the preview names the custom field");
    click(&mut h, "Apply");
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    assert_eq!(field_of(&h, "R4", "a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d").as_deref(), Some("New Co"));
    assert_eq!(field_of(&h, "R4", "manufacturer"), None, "the standard field stays absent");
}

/// A preview is dropped when the filter hides its rows or the selection changes, so Apply can
/// only submit the edit for the rows the preview showed.
#[test]
fn a_preview_is_dropped_when_the_filter_or_selection_changes() {
    let mut h = editor();
    let before = bytes(&h);
    open(&mut h);
    row(&mut h, "R1", Modifiers::NONE);
    value(&mut h, "22k");
    click(&mut h, "Preview change to 1 selected");
    h.get_by_label("Apply");
    h.get_by_label("Filter components").click();
    h.run();
    h.get_by_label("Filter components").type_text("R2");
    h.run();
    assert!(h.query_by_label("Apply").is_none(), "a preview of a hidden row is still offered");
    click(&mut h, "Close");
    open(&mut h);
    row(&mut h, "R1", Modifiers::NONE);
    value(&mut h, "22k");
    click(&mut h, "Preview change to 1 selected");
    row(&mut h, "R2", Modifiers::NONE);
    assert!(h.query_by_label("Apply").is_none(), "a preview of a deselected row is still offered");
    assert_eq!(bytes(&h), before);
}

/// An empty New value removes an optional field, but a reference or value cannot be empty: the
/// engine refuses it and nothing changes.
#[test]
fn an_empty_reference_or_value_is_refused_unchanged() {
    let mut h = editor();
    let before = bytes(&h);
    open(&mut h);
    row(&mut h, "R1", Modifiers::NONE);
    field(&mut h, "Reference");
    click(&mut h, "Preview change to 1 selected");
    h.get_by_label_contains("reference` must be 1 to");
    assert!(h.query_by_label("Apply").is_none());
    field(&mut h, "Value");
    click(&mut h, "Preview change to 1 selected");
    h.get_by_label_contains("value` must be 1 to");
    assert!(h.query_by_label("Apply").is_none());
    assert_eq!(bytes(&h), before);
}

#[test]
fn component_table_field_dropdown_reopens_on_current_main() {
    let mut h = editor();
    open(&mut h);
    row(&mut h, "R1", Modifiers::NONE);
    let trigger = |h: &Harness<'_, PcbApp>| h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Field").rect().center();
    let at = trigger(&h);
    same_frame_click(&mut h, at);
    let option = h.query_all_by_label("Manufacturer").last().unwrap().rect().center();
    same_frame_click(&mut h, option);
    assert_eq!(h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Field").value().as_deref(), Some("Manufacturer"));
    let edit = h.get_by_label("New value").rect().center();
    same_frame_click(&mut h, edit);
    let at = trigger(&h);
    same_frame_click(&mut h, at);
    let option = h.query_all_by_label("Datasheet").last().unwrap().rect().center();
    same_frame_click(&mut h, option);
    assert!(matches!(h.state().dialog, Dialog::ComponentTable(_)));
    assert_eq!(h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Field").value().as_deref(), Some("Datasheet"));
}

#[test]
fn component_table_can_clear_a_field_with_saved_appearance() {
    use pcbcraft_engine::{SET_SYMBOL_FIELDS, schematic::fields::Layout};
    const FIELD: &str = "6f9a2a3c-0c6b-4a55-9d2e-2b1d7f0c1a11";
    let mut h = editor();
    let project = h.state().session.project().unwrap();
    let symbol = project.symbols().iter().find(|symbol| project.reference(symbol) == "R1").unwrap().id();
    let revision = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            SET_SYMBOL_FIELDS,
            &json!({
                "symbol": symbol, "reference": "R1", "value": "1k",
                "field_layout": {FIELD: Layout { visible: true, ..Layout::default() }},
                "expected_revision": revision,
            }),
        )
        .unwrap();
    h.run();
    open(&mut h);
    row(&mut h, "R1", Modifiers::NONE);
    field(&mut h, "Tolerance");
    click(&mut h, "Preview change to 1 selected");
    assert!(h.query_by_label("Apply").is_some(), "clearing the optional field should produce an applicable preview");
    click(&mut h, "Apply");
    assert_eq!(field_of(&h, "R1", FIELD), None);
}
