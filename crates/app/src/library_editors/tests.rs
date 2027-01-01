use super::*;
use std::sync::Arc;
/// Authoring histories never advance or dirty the project's document session.
#[test]
fn library_documents_are_independent_and_revision_checked() {
    let mut app = PcbApp::default();
    let revision = app.session.revision();
    let id = app.library_editors.open(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    let before = app.library_editors.documents[&id].session.snapshot();
    app.library_editors.edit(id, 0, Action::Delete { objects: vec![3] }).unwrap();
    assert!(app.library_editors.edit(id, 0, Action::Undo).is_err());
    app.library_editors.edit(id, 1, Action::Undo).unwrap();
    assert_eq!(app.library_editors.documents[&id].session.snapshot().native().unwrap(), before.native().unwrap());
    assert_eq!(app.session.revision(), revision);
    assert!(app.session.project().is_none());
    assert!(app.library_editors.close(id, false).is_err());
    app.library_editors.close(id, true).unwrap();
    let next = app.library_editors.open(Item::new(Kind::Symbol).unwrap(), false).unwrap();
    assert!(next > id);
    assert!(app.library_editors.edit(id, 0, Action::Undo).is_err());
}

use egui_kittest::{Harness, kittest::Queryable};

#[cfg(not(target_arch = "wasm32"))]
mod power_symbol;
#[cfg(not(target_arch = "wasm32"))]
mod remap;
#[cfg(not(target_arch = "wasm32"))]
mod remap_evidence;
mod zoom;

/// A semiconductor copy can be edited from the Symbol Editor ribbon and retains its model
/// through publication serialization. Invalid input preserves both the draft and the revision.
#[test]
fn symbol_editor_edits_semiconductor_parameters_as_one_revision() {
    use egui_kittest::kittest::NodeT as _;

    let mut app = PcbApp::default();
    let definition = app.session.libraries().latest_symbol("simulation", "npn").unwrap();
    let item = Item::from_symbol(&definition).unwrap();
    let id = app.library_editors.open(item, false).unwrap();
    app.place_library_document(&Context::default(), id, pcbcraft_chrome::workspace::Placement::Here).unwrap();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1400.0, 900.0))
        .with_context_setup(pcbcraft_chrome::install)
        .build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let revision = h.state().library_editors.documents[&id].session.revision();
    for flag in
        ["Do not populate", "Exclude from board", "Exclude from bill of materials", "Exclude from pick-and-place files", "Exclude from simulation"]
    {
        h.get_by_label(flag);
    }
    crate::tests::click_tab(&mut h, "Library");
    crate::tests::click(&mut h, "Edit the symbol's SPICE semiconductor parameters");
    assert!(matches!(h.state().dialog, Dialog::LibrarySimulationModel(_)));
    let edit_value = |h: &mut Harness<'_, PcbApp>, value: &str| {
        h.get_by_label("Parameter 1 value").click();
        h.run();
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.get_by_label("Parameter 1 value").type_text(value);
        h.run();
    };
    let apply = |h: &mut Harness<'_, PcbApp>| {
        h.get_all_by_label("Apply").into_iter().find(|button| !button.accesskit_node().is_disabled()).unwrap().click();
        h.run();
    };
    edit_value(&mut h, "invalid");
    apply(&mut h);
    h.get_by_label("Simulation model parameter BF needs a finite SPICE scalar.");
    assert_eq!(h.state().library_editors.documents[&id].session.revision(), revision);
    edit_value(&mut h, "150");
    apply(&mut h);
    assert!(matches!(h.state().dialog, Dialog::None));
    let doc = &h.state().library_editors.documents[&id];
    assert_eq!(doc.session.revision(), revision + 1);
    let updated = doc.session.snapshot();
    assert_eq!(updated.native().unwrap()["simulation"]["parameters"], json!({"BF":"150","CJC":"4p","CJE":"8p","IS":"10f"}));
    assert_eq!(updated.native().unwrap()["simulation"]["terminals"], json!(["C", "B", "E"]));
    assert_eq!(definition.simulation.as_ref().unwrap().parameters["BF"], "100");
    assert!(h.state().session.project().is_none());
    h.state_mut().library_editors.edit(id, revision + 1, Action::Undo).unwrap();
    assert_eq!(h.state().library_editors.documents[&id].session.snapshot().simulation, definition.simulation);
}

/// Explicit document close releases its captured project/report; reopening cannot reuse its token.
/// This shared editor lifecycle also applies to the WebAssembly test target.
#[test]
fn pin_remap_close_cancels_review_and_reopen_has_new_authority() {
    use pcbcraft_engine::authoring::remap::PinRemap;

    let mut app = PcbApp::default();
    app.new_library_item(Kind::Symbol);
    let id = app.library_editors.active.unwrap();
    let item = app.library_editors.documents[&id].session.snapshot();
    let pins = vec![PinRemap { unit: "main".into(), object: 1, number: "2".into() }, PinRemap { unit: "main".into(), object: 3, number: "1".into() }];
    let token = app.preview_library_pin_remap(id, 0, pins).unwrap();
    app.library_editors.close(id, true).unwrap();
    assert!(app.library_editors.pin_remap.is_none());
    let reopened = app.library_editors.open(item.as_ref().clone(), true).unwrap();
    assert_ne!(id, reopened);
    assert!(app.apply_library_pin_remap(reopened, 0, token).unwrap_err().contains("Preview"));
    assert_eq!(app.library_editors.documents[&reopened].session.revision(), 0);
}

/// Definition panes extend their own canvas palette through the exposed ribbon margins, down to
/// the pane's top edge, leaving no unpainted band between the ribbon and the canvas.
#[test]
fn definition_ribbon_backdrop_matches_the_document_canvas() {
    for kind in [Kind::Footprint, Kind::Symbol] {
        let mut app = PcbApp::default();
        app.new_library_item(kind);
        let mut h = Harness::builder().with_size(egui::vec2(1200., 800.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        let pane = h.state().views.hosts[&h.state().views.host].rects[0].1;
        let t = pcbcraft_chrome::Tokens::get();
        let fill = if kind == Kind::Footprint { pcbcraft_chrome::canvas_scheme::active().background } else { t.canvas };
        assert!(
            h.output().shapes.iter().any(|shape| match &shape.shape {
                egui::Shape::Vec(shapes) => shapes.iter().any(|shape| matches!(shape, egui::Shape::Rect(rect)
                if rect.fill == fill && (rect.rect.bottom() - pane.top()).abs() < 0.5
                    && (rect.rect.left() - pane.left()).abs() < 0.5
                    && (rect.rect.right() - pane.right()).abs() < 0.5)),
                _ => false,
            }),
            "{kind:?} must carry its canvas palette through the ribbon"
        );
    }
}

/// The 3D model section can push Apply below the visible part of the Properties panel
/// even when the button is still inside the window.
fn apply_footprint_properties(h: &mut Harness<'_, PcbApp>) {
    h.get_by_label("Apply").scroll_to_me();
    h.run();
    crate::tests::click(h, "Apply");
}

/// Definition properties author the default reference, and both editable and exported files
/// retain it without changing the active project or the library primitives.
#[test]
fn footprint_definition_properties_save_a_default_reference_offset() {
    let mut app = PcbApp::default();
    app.new_library_item(Kind::Footprint);
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let id = h.state().library_editors.active.unwrap();
    let before = h.state().library_editors.documents[&id].session.snapshot();
    crate::tests::click(&mut h, "Generate silkscreen reference");
    let field = "Reference X offset (mm)";
    h.get_by_label(field).click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label(field).type_text("2.5");
    h.run();
    apply_footprint_properties(&mut h);
    let after = h.state().library_editors.documents[&id].session.snapshot();
    let offset = pcbcraft_engine::schematic::Point { x_nm: 2_500_000, y_nm: 0 };
    assert_eq!(after.reference_offset, Some(offset));
    assert_eq!(after.objects, before.objects);
    assert!(h.state().session.project().is_none());
    let definition = after.footprint().unwrap();
    assert_eq!(definition.reference_offset, Some(offset));
    assert!(!definition.reference_paths("REF", Default::default(), pcbcraft_engine::board::DEFAULT_REFERENCE_OFFSET).is_empty());
    assert_eq!(Item::decode(&after.encode().unwrap()).unwrap().reference_offset, Some(offset));
    crate::tests::click(&mut h, "Undo Library Edit");
    assert_eq!(h.state().library_editors.documents[&id].session.snapshot().reference_offset, None);
}

/// The generated reference warns below its offset fields while the default pad clearance trims
/// it, here at the +0.1 mm Y offset from #613, and clears once it moves back out.
#[test]
fn footprint_reference_warns_while_the_pad_clearance_clips_it() {
    let mut app = PcbApp::default();
    app.new_library_item(Kind::Footprint);
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    crate::tests::click(&mut h, "Generate silkscreen reference");
    apply_footprint_properties(&mut h);
    let warning = super::form::REFERENCE_CLIPPED;
    assert!(h.query_by_label(warning).is_none(), "the default offset clears the pads");
    let set_y = |h: &mut Harness<'_, PcbApp>, value: &str| {
        let field = "Reference Y offset (mm)";
        h.get_by_label(field).click();
        h.run();
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.get_by_label(field).type_text(value);
        h.run();
        apply_footprint_properties(h);
    };
    set_y(&mut h, "0.1");
    assert!(h.query_by_label(warning).is_some(), "+0.1 mm Y enters the clearance");
    set_y(&mut h, "0");
    assert!(h.query_by_label(warning).is_none(), "moving back out clears the warning");
}

/// The assembly label controls in definition properties: a Custom checkbox inserts the current
/// default and unticking removes it, a typed value applies, re-enabling a cleared override starts
/// from the default again, and Reset returns to the defaults.
#[test]
fn footprint_definition_properties_set_and_reset_the_assembly_label() {
    let mut app = PcbApp::default();
    app.new_library_item(Kind::Footprint);
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let id = h.state().library_editors.active.unwrap();
    let draft = |h: &Harness<'_, PcbApp>| h.state().library_editors.documents[&id].draft.as_ref().unwrap().value()["assembly_label"].clone();
    let field = "Assembly label rotation (°)";
    assert_eq!(draft(&h), serde_json::json!({}));
    assert!(h.query_by_label(field).is_none());
    assert!(h.query_by_label("Reset assembly label").is_none());

    crate::tests::click(&mut h, "Custom label size");
    let size = pcbcraft_engine::board::definition::AssemblyLabel::DEFAULT_SIZE;
    assert_eq!(draft(&h), serde_json::json!({"size": size}), "a custom setting starts from its default");
    assert!(h.query_by_label("Assembly label height (mm)").is_some());
    crate::tests::click(&mut h, "Custom label size");
    assert_eq!(draft(&h), serde_json::json!({}), "unticking removes the setting");
    assert!(h.query_by_label("Assembly label height (mm)").is_none());

    crate::tests::click(&mut h, "Custom label rotation");
    assert_eq!(draft(&h), serde_json::json!({"rotation": 0}));
    h.get_by_label(field).click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label(field).type_text("90");
    h.run();
    apply_footprint_properties(&mut h);
    let applied = h.state().library_editors.documents[&id].session.snapshot();
    assert_eq!(applied.assembly_label.and_then(|label| label.rotation), Some(90));
    assert_eq!(applied.export_native().unwrap()["assembly_label"], serde_json::json!({"rotation": 90}));

    // Starting from the stored override, clearing and re-enabling it in one draft restores the
    // stated default rather than the old custom value.
    assert_eq!(draft(&h), serde_json::json!({"rotation": 90}));
    crate::tests::click(&mut h, "Custom label rotation");
    assert_eq!(draft(&h), serde_json::json!({}));
    crate::tests::click(&mut h, "Custom label rotation");
    assert_eq!(draft(&h), serde_json::json!({"rotation": 0}), "a re-enabled rotation starts from 0");
    crate::tests::click(&mut h, "Custom label size");
    assert_eq!(draft(&h), serde_json::json!({"rotation": 0, "size": size}));

    crate::tests::click(&mut h, "Reset assembly label");
    assert_eq!(draft(&h), serde_json::json!({}));
    apply_footprint_properties(&mut h);
    let reset = h.state().library_editors.documents[&id].session.snapshot();
    assert_eq!(reset.assembly_label, None);
    let native = reset.export_native().unwrap();
    assert_eq!(native["format"], "pcbcraft-footprint/22");
    assert!(native.get("assembly_label").is_none());
    assert!(h.query_by_label("Reset assembly label").is_none());
}

/// The assembly label checkboxes, fields and reset button publish stable live MCP targets
/// discoverable through `ui.handles` and usable through named UI input.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn named_assembly_label_controls_publish_and_apply_through_ui_handles() {
    let mut h = crate::tests::harness();
    h.set_size(egui::vec2(1600.0, 950.0));
    crate::tests::resistor_at_origin(&mut h);
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.state_mut().run_window_command(&ctx, "app.library_new", &json!({"kind":"footprint"})).unwrap();
    h.run();

    let command = |h: &mut Harness<'_, PcbApp>, id: &str, params: Value| -> Value {
        let ctx = h.ctx.clone();
        let result = pcbcraft_mcp::live::call_editor(
            &mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx },
            &json!({"method":"engine.execute","params":{"command":id,"params":params}}),
        )
        .unwrap();
        if let Some(live) = &h.state().live_control {
            let owner = live.automation_owner(false, live.current());
            h.state_mut().automation.authorize(owner);
        }
        result
    };
    let finish = |h: &mut Harness<'_, PcbApp>| {
        for _ in 0..130 {
            let ctx = h.ctx.clone();
            let mut input = std::mem::take(h.input_mut());
            h.state_mut().automation_input(&ctx, &mut input);
            *h.input_mut() = input;
            h.step();
            if !h.state().automation.busy() {
                assert_eq!(command(h, "ui.inspect", json!({}))["operation"]["state"], "completed");
                return;
            }
        }
        panic!("UI input did not finish");
    };
    let click_handle = |h: &mut Harness<'_, PcbApp>, handle: &str| {
        command(h, "ui.click", json!({"window":0,"target":{"handle":handle}}));
        finish(h);
        h.run();
    };

    let view = h.state().views.active.id().0;
    let id = h.state().library_editors.active.unwrap();
    let base = format!("definition_properties:{view}:main:definition");
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":format!("{base}:assembly_label:")}));
    let names: Vec<_> = handles["handles"].as_array().unwrap().iter().filter_map(|row| row["name"].as_str()).collect();
    for key in ["position", "rotation", "size"] {
        assert!(names.contains(&format!("{base}:assembly_label:{key}").as_str()), "missing {key} handle in {names:?}");
    }
    assert!(!names.contains(&format!("{base}:assembly_label:reset").as_str()), "reset handle appears only with custom settings");

    click_handle(&mut h, &format!("{base}:assembly_label:rotation"));
    click_handle(&mut h, &format!("{base}:field:assembly_label.rotation"));
    command(&mut h, "ui.key", json!({"window":0,"key":"A","modifiers":{"command":true}}));
    finish(&mut h);
    command(&mut h, "ui.text", json!({"window":0,"text":"90"}));
    finish(&mut h);
    h.run();
    click_handle(&mut h, &format!("{base}:apply"));
    assert_eq!(h.state().library_editors.documents[&id].session.snapshot().assembly_label.and_then(|label| label.rotation), Some(90));

    click_handle(&mut h, &format!("{base}:assembly_label:reset"));
    click_handle(&mut h, &format!("{base}:apply"));
    assert_eq!(h.state().library_editors.documents[&id].session.snapshot().assembly_label, None);
}

/// The Fill choice for closed silkscreen footprint artwork and its Unfilled and Solid options
/// publish stable live MCP targets, and named UI input fills the artwork through Apply.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn footprint_artwork_fill_publishes_and_applies_through_ui_handles() {
    let mut h = crate::tests::harness();
    h.set_size(egui::vec2(1600.0, 950.0));
    crate::tests::resistor_at_origin(&mut h);
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.state_mut().run_window_command(&ctx, "app.library_new", &json!({"kind":"footprint"})).unwrap();
    h.run();

    let command = |h: &mut Harness<'_, PcbApp>, id: &str, params: Value| -> Value {
        let ctx = h.ctx.clone();
        let result = pcbcraft_mcp::live::call_editor(
            &mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx },
            &json!({"method":"engine.execute","params":{"command":id,"params":params}}),
        )
        .unwrap();
        if let Some(live) = &h.state().live_control {
            let owner = live.automation_owner(false, live.current());
            h.state_mut().automation.authorize(owner);
        }
        result
    };
    let finish = |h: &mut Harness<'_, PcbApp>| {
        for _ in 0..130 {
            let ctx = h.ctx.clone();
            let mut input = std::mem::take(h.input_mut());
            h.state_mut().automation_input(&ctx, &mut input);
            *h.input_mut() = input;
            h.step();
            if !h.state().automation.busy() {
                assert_eq!(command(h, "ui.inspect", json!({}))["operation"]["state"], "completed");
                return;
            }
        }
        panic!("UI input did not finish");
    };
    let click_handle = |h: &mut Harness<'_, PcbApp>, handle: &str| {
        command(h, "ui.click", json!({"window":0,"target":{"handle":handle}}));
        finish(h);
        h.run();
    };

    let id = h.state().library_editors.active.unwrap();
    let revision = h.state().library_editors.documents[&id].session.revision();
    let mark = json!({"type":"artwork","artwork":{"purpose":"silkscreen","graphic":{
        "geometry":{"type":"polyline","closed":true,"points":[
            {"x_nm":-1_700_000,"y_nm":-1_500_000},{"x_nm":-1_100_000,"y_nm":-1_500_000},{"x_nm":-1_700_000,"y_nm":-900_000}]},
        "stroke_nm":120_000,"fill":"none"}}});
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_window_command(
            &ctx,
            "app.library_edit",
            &json!({"document":id,"expected_revision":revision,"action":{"operation":"insert","primitive":mark}}),
        )
        .unwrap();
    let object = *h.state().library_editors.documents[&id].session.snapshot().objects.keys().next_back().unwrap();
    h.state_mut().run_window_command(&ctx, "app.library_view", &json!({"document":id,"selected":object})).unwrap();
    h.run();

    let view = h.state().views.active.id().0;
    let fill = format!("definition_properties:{view}:main:{object}:field:artwork.graphic.fill");
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":fill}));
    let names: Vec<_> = handles["handles"].as_array().unwrap().iter().filter_map(|row| row["name"].as_str()).collect();
    assert!(names.contains(&fill.as_str()), "missing the Fill handle in {names:?}");

    click_handle(&mut h, &fill);
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":format!("{fill}:")}));
    let mut names: Vec<_> = handles["handles"].as_array().unwrap().iter().filter_map(|row| row["name"].as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, [format!("{fill}:none"), format!("{fill}:solid")], "Fill offers exactly None and Solid");
    click_handle(&mut h, &format!("{fill}:solid"));
    click_handle(&mut h, &format!("definition_properties:{view}:main:{object}:apply"));
    let snapshot = h.state().library_editors.documents[&id].session.snapshot();
    let pcbcraft_engine::authoring::Primitive::Artwork { artwork } = &snapshot.objects[&object] else { panic!("expected artwork") };
    assert_eq!(artwork.graphic.fill, pcbcraft_engine::library_graphics::Fill::Solid);
    assert_eq!(snapshot.export_native().unwrap()["format"], "pcbcraft-footprint/23");
}
/// Project and definition Browsers share row geometry and disclosure controls. Folding a
/// definition retains its selected primitive and both document histories at normal/compact widths.
#[test]
fn definition_browsers_use_shared_tree_rows_and_selection_safe_folding() {
    for width in [1200.0, 700.0] {
        let mut h = crate::tests::harness();
        h.state_mut().run("project.new", &json!({"name":"Browser comparison"}));
        h.set_size(egui::vec2(width, 900.0));
        h.run();
        let project = h.state().session.snapshot().unwrap();
        let row_height = h.get_by_label("Main").rect().height();
        let header_height = h.get_by_label("Collapse Browser").rect().height();
        for (workspace, primitive) in [("Symbol Editor", "Pin 1 · 1"), ("Footprint Editor", "Pad 1 · 1")] {
            choose_workspace(&mut h, workspace);
            let id = h.state().library_editors.active.unwrap();
            if workspace == "Symbol Editor" {
                crate::tests::click(&mut h, "Expand Browser");
            }
            let before = h.state().library_editors.documents[&id].session.snapshot();
            let root = h.get_by_role_and_label(egui::accesskit::Role::Button, "Definition").rect();
            let row = h.get_by_label(primitive).rect();
            assert_eq!(root.height(), row_height);
            assert_eq!(row.height(), row_height);
            // Rows span the card; the child's label is indented past its parent's.
            let label_x = |rect: egui::Rect| {
                h.output().shapes.iter().find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if rect.contains(text.pos) => Some(text.pos.x),
                    _ => None,
                })
            };
            assert!(label_x(row).unwrap() > label_x(root).unwrap());
            assert_eq!(h.get_by_label("Collapse Browser").rect().height(), header_height);
            crate::tests::click(&mut h, primitive);
            crate::tests::click(&mut h, "Collapse Definition");
            assert!(h.query_by_label(primitive).is_none());
            assert_eq!(h.state().library_editors.documents[&id].selected, Some(1));
            crate::tests::click(&mut h, "Expand Definition");
            h.get_by_label(primitive);
            assert_eq!(h.state().library_editors.documents[&id].selected, Some(1));
            assert!(Arc::ptr_eq(&before, &h.state().library_editors.documents[&id].session.snapshot()));
            assert!(Arc::ptr_eq(&project, &h.state().session.snapshot().unwrap()));
        }
    }
}

/// Visiting an editor creates a starter that nobody has to save or discard. An edit brings the
/// question back, and Undo takes it away again unless another document still needs it.
#[test]
fn visiting_an_editor_leaves_nothing_to_save() {
    for (workspace, other) in [("symbol_editor", "footprint_editor"), ("footprint_editor", "symbol_editor")] {
        let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), PcbApp::default());
        let ctx = h.ctx.clone();
        let enter = |h: &mut Harness<'_, PcbApp>, key: &str| {
            h.state_mut().enter_workspace(&ctx, key, pcbcraft_chrome::workspace::Placement::Here).unwrap();
            h.run();
            h.state().library_editors.active.unwrap()
        };
        let id = enter(&mut h, workspace);
        h.state_mut().library_editors.documents.get_mut(&id).unwrap().select(Some(1)).unwrap();
        h.run();
        let second = enter(&mut h, other);
        assert!(!h.state().library_editors.unsaved(), "{workspace}");
        let edit = |h: &mut Harness<'_, PcbApp>, id: u64, action: Action| {
            let session = &mut h.state_mut().library_editors.documents.get_mut(&id).unwrap().session;
            session.execute(session.revision(), action).unwrap();
            h.run();
        };
        edit(&mut h, id, Action::Delete { objects: vec![1] });
        edit(&mut h, second, Action::Delete { objects: vec![1] });
        edit(&mut h, id, Action::Undo);
        assert!(h.state().library_editors.unsaved(), "the other document is still edited");
        h.state_mut().begin_project_close(&ctx);
        assert!(matches!(h.state().dialog, Dialog::LibraryClose(None)));
        h.state_mut().dialog = Dialog::None;
        edit(&mut h, second, Action::Undo);
        assert!(!h.state().library_editors.unsaved());
        h.state_mut().run_window_command(&ctx, "app.library_close", &json!({"document": id})).unwrap();
        h.state_mut().begin_project_close(&ctx);
        assert!(!matches!(h.state().dialog, Dialog::LibraryClose(_)));
    }
}

/// The actual compact and expanded forms share one draft; a bad length is retained and cannot
/// change geometry, undo history or the project. Close and Quit both protect unapplied input.
#[test]
fn properties_forms_validate_atomically_and_protect_unsaved_fields() {
    let mut app = PcbApp::default();
    app.new_library_item(Kind::Footprint);
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let id = h.state().library_editors.active.unwrap();
    let before = h.state().library_editors.documents[&id].session.snapshot();
    crate::tests::click(&mut h, "Pad 1 · 1");
    assert!(h.query_by_label("Number").is_some());
    h.get_by_label("Width (mm)").click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label("Width (mm)").type_text("bad length");
    h.run();
    crate::tests::click(&mut h, "Apply");
    assert_eq!(h.state().library_editors.documents[&id].session.snapshot().native().unwrap(), before.native().unwrap());
    assert!(h.state().library_editors.documents[&id].pending());
    h.get_by_label("More properties…").scroll_to_me();
    h.run();
    crate::tests::click(&mut h, "More properties…");
    assert!(matches!(h.state().dialog, Dialog::LibraryProperties(..)));
    h.state_mut().begin_project_close(&Context::default());
    h.run();
    assert!(matches!(h.state().dialog, Dialog::LibraryClose(None)));
    crate::tests::click(&mut h, "Cancel");
    assert!(h.state().library_editors.unsaved());
    crate::tests::click(&mut h, "Reset");
    h.get_by_label("Width (mm)").click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label("Width (mm)").type_text("0.7 mm");
    h.run();
    crate::tests::click(&mut h, "Apply");
    let changed = h.state().library_editors.documents[&id].session.snapshot();
    assert_ne!(changed, before);
    crate::tests::click(&mut h, "Undo Library Edit");
    assert_eq!(h.state().library_editors.documents[&id].session.snapshot().native().unwrap(), before.native().unwrap());
    crate::tests::click(&mut h, "Redo Library Edit");
    assert_eq!(h.state().library_editors.documents[&id].session.snapshot(), changed);
    crate::tests::click(&mut h, "Pad type");
    crate::tests::click(&mut h, "Through hole");
    h.get_by_label("Drill (mm)").click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label("Drill (mm)").type_text("0.3");
    h.run();
    h.get_by_label("Apply").scroll_to_me();
    h.run();
    crate::tests::click(&mut h, "Apply");
    let item = h.state().library_editors.documents[&id].session.snapshot();
    let pcbcraft_engine::authoring::Primitive::Pad { pad } = &item.objects[&1] else { panic!("expected pad") };
    assert_eq!(pad.drill_nm, Some(300_000));
    assert_eq!(h.state().session.revision(), 0);
}
/// Live discovery exposes the same authoring actions, requires library revisions and preserves
/// project authority. Unknown IDs and malformed/extra fields fail before any mutation.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn live_library_commands_share_the_gui_documents() {
    let mut app = PcbApp::default();
    let ctx = Context::default();
    app.run_window_command(&ctx, "app.library_new", &json!({"kind":"symbol"})).unwrap();
    let id = app.library_editors.active.unwrap();
    app.run_window_command(&ctx, "app.library_edit", &json!({"document":id,"expected_revision":0,"action":{"operation":"delete","objects":[3]}}))
        .unwrap();
    assert!(app.run_window_command(&ctx, "app.library_edit", &json!({"document":id,"expected_revision":0,"action":{"operation":"undo"}})).is_err());
    app.run_window_command(&ctx, "app.library_edit", &json!({"document":id,"expected_revision":1,"action":{"operation":"undo"}})).unwrap();
    assert!(
        app.run_window_command(
            &ctx,
            "app.library_edit",
            &json!({"document":id,"expected_revision":2,"action":{"operation":"undo","unexpected":true}})
        )
        .is_err()
    );
    let inspected = crate::window_commands::inspect_editor(&app);
    assert_eq!(inspected["library_editors"]["documents"][0]["state"]["revision"], 2);
    assert!(app.run_window_command(&ctx, "app.library_close", &json!({"document":id})).is_err());
    app.run_window_command(&ctx, "app.library_focus", &json!({})).unwrap();
    assert_eq!(app.library_editors.active, None);
    assert!(app.library_editors.unsaved());
    app.run_window_command(&ctx, "app.library_close", &json!({"document":id,"discard":true})).unwrap();
    assert!(!app.library_editors.has_documents());
    assert_eq!(app.session.revision(), 0);
}

/// Exercise real native Close delivery and cancellation while an authoring document owns dirty
/// state. The ordinary UI tests verify decisions; this checks that the OS surface survives them.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "opens a native window; run with an available Wayland display"]
fn native_library_close_preserves_unsaved_authoring() -> eframe::Result {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::{Duration, Instant},
    };
    use winit::platform::wayland::EventLoopBuilderExtWayland as _;
    struct Native {
        app: PcbApp,
        stage: usize,
        due: Instant,
        started: Instant,
        passed: Arc<AtomicBool>,
    }
    impl eframe::App for Native {
        /// Render the real workspace, deliver Close, then verify cancellation on a later native frame.
        fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
            let ctx = ui.ctx().clone();
            let closing = ctx.input(|input| input.viewport().close_requested());
            self.app.frame(ui);
            assert!(self.started.elapsed() < Duration::from_secs(20), "native authoring close did not progress");
            match self.stage {
                0 if Instant::now() >= self.due => {
                    self.stage = 1;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                1 if closing => {
                    assert!(matches!(self.app.dialog, Dialog::LibraryClose(None)));
                    assert!(self.app.library_editors.unsaved());
                    assert!(!self.app.close_allowed);
                    self.stage = 2;
                    self.due = Instant::now() + Duration::from_millis(300);
                }
                2 if Instant::now() >= self.due => {
                    assert!(!closing, "native Close was not cancelled");
                    assert!(self.app.library_editors.active.is_some());
                    self.passed.store(true, Ordering::SeqCst);
                    self.app.close_allowed = true;
                    self.stage = 3;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                _ => {}
            }
            ctx.request_repaint_after(Duration::from_millis(30));
        }
    }
    let passed = Arc::new(AtomicBool::new(false));
    let evidence = passed.clone();
    eframe::run_native(
        "PCBcraft library close regression",
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default().with_inner_size([1200.0, 800.0]),
            persist_window: false,
            event_loop_builder: Some(Box::new(|builder| {
                builder.with_wayland().with_any_thread(true);
            })),
            ..Default::default()
        },
        Box::new(move |cc| {
            let mut app = PcbApp::new(cc);
            app.new_library_item(Kind::Footprint);
            Ok(Box::new(Native { app, stage: 0, due: Instant::now() + Duration::from_millis(500), started: Instant::now(), passed: evidence }))
        }),
    )?;
    assert!(passed.load(Ordering::SeqCst));
    Ok(())
}

/// Closing the polygon commits one revision; Escape leaves revision zero. Both release review.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn automatic_review_waits_for_polygon_pad_vertices() {
    use crate::tests::manufacturing::{assert_canvas_review, finish_canvas_export, pending_canvas_export};
    use pcbcraft_engine::schematic::Point;

    for commit in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut h = pending_canvas_export();
        h.set_size(egui::vec2(1600., 900.));
        h.state_mut().new_library_item(Kind::Footprint);
        h.run();
        let editor = h.state().views.active.id();
        let id = h.state().library_editors.active.unwrap();
        h.state_mut().library_editors.documents.get_mut(&id).unwrap().camera.set_zoom(8.);
        crate::tests::click(&mut h, "Polygon pad");
        assert!(!h.state().has_library_gesture());
        let area = h.get_by_label("Library canvas").rect();
        let vertex = |h: &mut Harness<'_, PcbApp>, x_nm, y_nm| {
            let position = h.state().library_editors.documents[&id].camera.screen(Point { x_nm, y_nm }, area);
            crate::tests::same_frame_click(h, position);
        };
        vertex(&mut h, -600_000, -600_000);
        vertex(&mut h, 600_000, -600_000);
        vertex(&mut h, 600_000, 600_000);
        finish_canvas_export(&mut h, dir.path());
        assert!(matches!(&h.state().library_editors.documents[&id].tool, canvas::Tool::Polyline { points, .. } if points.len() == 3));
        if commit {
            vertex(&mut h, -600_000, 600_000);
            vertex(&mut h, -600_000, -600_000);
        } else {
            h.key_press(egui::Key::Escape);
        }
        assert_canvas_review(&mut h, editor);
        assert_eq!(h.state().library_editors.documents[&id].session.revision(), u64::from(commit));
    }
}

/// The shared toolbar arms a real pad placement and closing the outline commits one insertion.
#[test]
fn footprint_editor_draws_a_numbered_polygon_pad() {
    use pcbcraft_engine::authoring::Primitive;
    use pcbcraft_engine::schematic::Point;

    let mut app = PcbApp::default();
    app.new_library_item(Kind::Footprint);
    let mut h = Harness::builder().with_size(egui::vec2(1600.0, 900.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let id = h.state().library_editors.active.unwrap();
    h.state_mut().library_editors.documents.get_mut(&id).unwrap().camera.set_zoom(8.);
    crate::tests::click(&mut h, "Polygon pad");
    assert!(matches!(h.state().library_editors.documents[&id].tool, canvas::Tool::Draw { kind: canvas::Place::PolygonPad, .. }));
    let area = h.get_by_label("Library canvas").rect();
    let corners = [(-600_000, -600_000), (600_000, -600_000), (600_000, 600_000), (-600_000, 600_000)];
    let click_at = |h: &mut Harness<'_, PcbApp>, (x_nm, y_nm)| {
        let position = h.state().library_editors.documents[&id].camera.screen(Point { x_nm, y_nm }, area);
        crate::tests::same_frame_click(h, position);
    };
    for corner in &corners[..3] {
        click_at(&mut h, *corner);
    }
    click_at(&mut h, (300_000, 0));
    click_at(&mut h, corners[0]);
    let doc = &h.state().library_editors.documents[&id];
    assert!(matches!(&doc.tool, canvas::Tool::Polyline { points, .. } if points.len() == 4), "{:?}", doc.tool);
    assert_eq!(doc.session.revision(), 0);
    assert!(doc.error.is_some());
    h.key_press(egui::Key::Backspace);
    h.run();
    click_at(&mut h, corners[3]);
    click_at(&mut h, corners[0]);
    let doc = &h.state().library_editors.documents[&id];
    assert_eq!(doc.session.revision(), 1, "{:?}", doc.error);
    let item = doc.session.snapshot();
    let Some(Primitive::Pad { pad }) = item.objects.values().find(|obj| matches!(obj, Primitive::Pad { pad } if pad.shape.is_polygon())) else {
        panic!("expected numbered polygon pad");
    };
    assert_eq!(pad.number, "3");
    assert_eq!((pad.width_nm, pad.height_nm), (1_200_000, 1_200_000));
    assert_eq!(item.native().unwrap()["format"], "pcbcraft-footprint/22");
}

/// The rendered canvas selects copper ahead of an enclosing unfilled graphic, commits a move
/// once, and cancels a two-click drawing without consuming history.
#[test]
fn canvas_selection_move_and_cancel_use_library_history() {
    fn click_at(h: &mut Harness<'_, PcbApp>, point: egui::Pos2) {
        h.hover_at(point);
        h.run();
        h.drag_at(point);
        h.run();
        h.drop_at(point);
        h.run();
    }
    let mut app = PcbApp::default();
    app.new_library_item(Kind::Footprint);
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let id = h.state().library_editors.active.unwrap();
    // Keep this gesture fixture's 1 mm destination visible independently of automatic Fit.
    h.state_mut().library_editors.documents.get_mut(&id).unwrap().camera.set_zoom(8.);
    h.run();
    let area = h.get_by_label("Library canvas").rect();
    let start = h.state().library_editors.documents[&id].session.snapshot().objects[&1].anchor();
    let at = h.state().library_editors.documents[&id].camera.screen(start, area);
    click_at(&mut h, at);
    assert_eq!(h.state().library_editors.documents[&id].selected, Some(1));
    let before = h.state().library_editors.documents[&id].session.snapshot();
    crate::tests::click(&mut h, "Move");
    let target = pcbcraft_engine::schematic::Point { x_nm: 0, y_nm: 1_000_000 };
    let at = h.state().library_editors.documents[&id].camera.screen(target, area);
    h.hover_at(at);
    h.run();
    assert_eq!(h.state().library_editors.documents[&id].session.snapshot().native().unwrap(), before.native().unwrap());
    click_at(&mut h, at);
    assert_eq!(h.state().library_editors.documents[&id].session.snapshot().objects[&1].anchor(), target);
    assert_eq!(h.state().library_editors.documents[&id].session.revision(), 1);
    crate::tests::click(&mut h, "Undo Library Edit");
    assert_eq!(h.state().library_editors.documents[&id].session.snapshot().native().unwrap(), before.native().unwrap());
    h.state_mut().library_editors.documents.get_mut(&id).unwrap().tool =
        canvas::Tool::Draw { kind: canvas::Place::Rectangle, start: None, revision: 2 };
    click_at(&mut h, at);
    h.key_press(egui::Key::Escape);
    h.run();
    assert_eq!(h.state().library_editors.documents[&id].session.revision(), 2);
    assert_eq!(h.state().library_editors.documents[&id].session.snapshot().native().unwrap(), before.native().unwrap());
    assert_eq!(h.state().session.revision(), 0);
}

/// Both definition editors use the shared path handles, while their transactions preserve
/// the library object's style, identity and independent undo history.
#[test]
fn symbol_and_footprint_polygons_share_the_canvas_path_editor() {
    use pcbcraft_engine::{
        authoring::Primitive,
        board::definition::{Artwork, GraphicPurpose},
        library_graphics::{Fill, Geometry, Graphic},
        schematic::Point,
    };
    for kind in [Kind::Symbol, Kind::Footprint] {
        let point = |x_nm, y_nm| Point { x_nm, y_nm };
        let original = [point(5_080_000, -10_160_000), point(10_160_000, -10_160_000), point(10_160_000, -5_080_000), point(5_080_000, -5_080_000)];
        let graphic = |points: Vec<Point>| Graphic {
            geometry: Geometry::Polyline { points, closed: true },
            stroke_nm: 180_000,
            fill: if kind == Kind::Symbol { Fill::Solid } else { Fill::None },
        };
        let primitive = |points: Vec<Point>| {
            if kind == Kind::Symbol {
                Primitive::Graphic { graphic: graphic(points) }
            } else {
                Primitive::Artwork { artwork: Artwork::new(GraphicPurpose::Silkscreen, graphic(points)) }
            }
        };
        let mut app = PcbApp::default();
        app.new_library_item(kind);
        let doc_id = app.library_editors.active.unwrap();
        let doc = app.library_editors.documents.get_mut(&doc_id).unwrap();
        doc.execute(0, Action::Insert { primitive: primitive(original.to_vec()) }).unwrap();
        let object = doc.selected.unwrap();
        let mut h =
            Harness::builder().with_size(egui::vec2(1500., 950.)).with_max_steps(64).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        let doc = h.state_mut().library_editors.documents.get_mut(&doc_id).unwrap();
        assert!(doc.camera.set_snap_nm(10_000));
        doc.camera.set_zoom(3.);
        doc.camera.center_on(point(7_620_000, -7_620_000));
        h.run();
        let at = |h: &Harness<'_, PcbApp>, model| {
            let rect = h.get_by_label("Library canvas").rect();
            h.state().library_editors.documents[&doc_id].camera.screen(model, rect)
        };
        let edge = at(&h, point(7_620_000, -10_160_000));
        let resize = at(&h, point(8_890_000, -11_430_000));
        h.hover_at(edge);
        h.run();
        h.drag_at(edge);
        h.run();
        h.hover_at(resize);
        h.run();
        assert_eq!(h.state().library_editors.documents[&doc_id].session.revision(), 1);
        h.drop_at(resize);
        h.run();
        let mut resized = original.to_vec();
        resized[0].y_nm = -11_430_000;
        resized[1].y_nm = -11_430_000;
        let snapshot = |h: &Harness<'_, PcbApp>| h.state().library_editors.documents[&doc_id].session.snapshot();
        assert_eq!(snapshot(&h).objects[&object], primitive(resized.clone()));

        let vertex = point(7_620_000, -11_430_000);
        let edge = at(&h, vertex);
        for label in ["Add vertex", "Remove vertex"] {
            h.hover_at(edge);
            h.run();
            for pressed in [true, false] {
                h.event(egui::Event::PointerButton { pos: edge, button: egui::PointerButton::Secondary, pressed, modifiers: egui::Modifiers::NONE });
                h.run();
            }
            crate::tests::click(&mut h, label);
            let current = snapshot(&h);
            let authored = &current.objects[&object];
            let mut expected = resized.clone();
            if label == "Add vertex" {
                let geometry = match authored {
                    Primitive::Graphic { graphic } => &graphic.geometry,
                    Primitive::Artwork { artwork } => &artwork.graphic.geometry,
                    other => panic!("expected the original graphic type, got {other:?}"),
                };
                let Geometry::Polyline { points, .. } = geometry else { panic!("expected a vertex path") };
                assert!(points[1].x_nm.abs_diff(vertex.x_nm) <= 4);
                assert_eq!(points[1].y_nm, vertex.y_nm);
                expected.insert(1, points[1]);
            }
            assert_eq!(authored, &primitive(expected));
        }
        assert_eq!(h.state().library_editors.documents[&doc_id].session.revision(), 4);
        for _ in 0..3 {
            crate::tests::click(&mut h, "Undo Library Edit");
        }
        assert_eq!(snapshot(&h).objects[&object], primitive(original.to_vec()));
        assert_eq!(h.state().session.revision(), 0);
    }
}

/// A completed old save cannot clear newer edits, a busy owner's close is refused, and a lost
/// worker releases the slot so file handling remains usable after failure.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn file_completions_keep_their_owner_and_release_disconnected_workers() {
    let mut editors = Editors::default();
    let id = editors.open(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    let old = editors.documents[&id].session.snapshot();
    let send = editors.files.stand_in();
    assert!(editors.close(id, true).is_err());
    editors.edit(id, 0, Action::Delete { objects: vec![3] }).unwrap();
    let other = editors.open(Item::new(Kind::Symbol).unwrap(), false).unwrap();
    send.send(Ok(io::Outcome::Saved(id, old))).unwrap();
    editors.poll();
    assert!(!editors.busy());
    assert!(editors.documents[&id].session.dirty());
    assert!(editors.documents[&other].session.dirty());
    let send = editors.files.stand_in();
    drop(send);
    editors.poll();
    assert!(!editors.busy());
    assert!(editors.notice.as_ref().unwrap().contains("worker stopped"));
    let before = editors.documents[&id].session.snapshot();
    let send = editors.files.stand_in();
    send.send(Ok(io::Outcome::Opened(Box::new((*before).clone())))).unwrap();
    editors.poll();
    // The identity is already open: no second document, no failed open, the open one is shown
    // and its unsaved edit is untouched (the file was not loaded over it).
    assert_eq!(editors.documents.len(), 2);
    assert_eq!(editors.documents[&id].session.snapshot(), before);
    assert!(editors.documents[&id].session.dirty());
    assert_eq!(editors.active, Some(id));
    assert_eq!(editors.pending_document, Some(id));
    assert_eq!(editors.take_failed_open(), None);
    assert_eq!(editors.notice.as_deref(), Some("This library item is already open; switched to it. The file was not loaded."));
}

/// Explicit source view IDs select the correct immutable definition, preserve project bytes,
/// and focusing a project pane returns from authoring without discarding its documents.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn definition_forks_and_project_focus_keep_document_authority_separate() {
    let mut app = PcbApp::default();
    app.run("project.new", &json!({"name":"Library fork test"}));
    app.run(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":1}));
    app.select(pcbcraft_engine::selection::Selection::one_symbol("symbol-2".into()));
    let project = app.session.snapshot().unwrap();
    let view = app.views.active.id();
    let ctx = Context::default();
    app.run_window_command(&ctx, "app.library_fork_selected", &json!({"kind":"symbol","view":view.0})).unwrap();
    let id = app.library_editors.active.unwrap();
    assert_eq!(app.library_editors.documents[&id].session.snapshot().kind, Kind::Symbol);
    assert!(Arc::ptr_eq(&app.session.snapshot().unwrap(), &project));
    assert!(app.run_window_command(&ctx, "app.library_fork_selected", &json!({"kind":"footprint","view":view.0})).is_err());
    app.run_window_command(&ctx, "view.set_workspace", &json!({"view":view.0,"workspace":"schematic"})).unwrap();
    assert!(app.library_editors.active.is_none());
    assert!(app.library_editors.documents.contains_key(&id));
    app.run_window_command(&ctx, "app.library_focus", &json!({"document":id})).unwrap();
    app.run_window_command(&ctx, "app.set_home", &json!({"shown":true})).unwrap();
    assert!(app.library_editors.active.is_none());
    assert!(app.home);
    let send = app.library_editors.files.stand_in();
    use pcbcraft_mcp::live::Editor as _;
    assert!(crate::live_control::LiveEditor { app: &mut app, ctx: &ctx }.refusal("project.rename").is_none());
    drop(send);
}

/// The existing board ribbon opens the placement's pin even without a schematic assignment.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn board_only_reference_image_opens_from_its_offline_pinned_footprint() {
    use egui_kittest::kittest::NodeT as _;
    use pcbcraft_engine::{
        kicad_import,
        persistence::{decode_packed, encode_packed},
    };

    let schematic = kicad_import::import(include_str!("../../../kicad/tests/fixtures/divider.kicad_sch"), "Reference image").unwrap();
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAAECAIAAAArjXluAAAACXBIWXMAAA9hAAAPYQGoP6dpAAAAEklEQVR4nGNQaahXMOhkwEYBAG3oB/HmjYP0AAAAAElFTkSuQmCC";
    let source = format!(
        r#"(kicad_pcb (version 20260206)
         (footprint "Original:Reference" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "I1")
           (image (at 1 2) (scale 1.5) (layer "F.Fab") (data "{png}"))))"#
    );
    let imported = kicad_import::board::import(schematic, &source).unwrap();
    let saved = encode_packed(imported.project).unwrap();
    let project = decode_packed(&saved).unwrap().project;
    let board = project.boards().next().unwrap();
    let placement = board.footprints().find(|placement| placement.reference == "I1").unwrap();
    assert!(placement.component.is_empty());
    let pinned = board.footprint_definition(&placement.id).unwrap();

    let mut app = PcbApp::default();
    app.session.open_snapshot(project.clone());
    app.home = false;
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let view = h.state().views.active.id();
    let ctx = h.ctx.clone();
    h.state_mut().run_window_command(&ctx, "view.set_workspace", &json!({"view":view.0,"workspace":"board"})).unwrap();
    let view = h.state().views.active.id();
    h.state_mut().run_window_command(&ctx, "view.select_footprints", &json!({"view":view.0,"footprints":[placement.id]})).unwrap();
    h.run();
    crate::tests::click(&mut h, "Libraries");
    let edit_copy = "Edit the selected definition as an independent copy";
    assert!(!h.get_by_label(edit_copy).accesskit_node().is_disabled());
    crate::tests::click(&mut h, edit_copy);
    h.run();
    let editors = &h.state().library_editors;
    let editor = &editors.documents[&editors.active.unwrap()];
    assert!(editor.local_target.is_none());
    assert!(!h.state().can_apply_local_footprint(editors.active.unwrap()));
    let item = editor.session.snapshot();
    assert_eq!(item.assets, pinned.assets);
    assert_eq!(item.reference_images, pinned.reference_images);
    assert_eq!(editor.reference_images.extents(&item).count(), 4);
    assert!(Arc::ptr_eq(&h.state().session.snapshot().unwrap(), &project));
}

/// Live view actions share selection/navigation handlers while preserving definition bytes,
/// revisions and history; incompatible camera requests fail before changing selection.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn live_library_view_actions_leave_authored_data_unchanged() {
    let mut app = PcbApp::default();
    app.new_library_item(Kind::Footprint);
    let id = app.library_editors.active.unwrap();
    let before = app.library_editors.documents[&id].session.snapshot();
    let ctx = Context::default();
    app.run_window_command(&ctx, "app.library_view", &json!({"document":id,"selected":1,"zoom_percent":200,"grid_spacing_nm":50_000})).unwrap();
    assert_eq!(app.library_editors.documents[&id].selected, Some(1));
    assert_eq!(app.library_editors.documents[&id].camera.zoom(), 2.0);
    assert!(app.run_window_command(&ctx, "app.library_view", &json!({"document":id,"selected":999,"zoom_percent":100})).is_err());
    assert_eq!(app.library_editors.documents[&id].camera.zoom(), 2.0);
    assert!(app.run_window_command(&ctx, "app.library_view", &json!({"document":id,"definition":true,"selected":2})).is_err());
    assert!(app.run_window_command(&ctx, "app.library_view", &json!({"document":id,"fit":true,"zoom_percent":100})).is_err());
    assert!(Arc::ptr_eq(&before, &app.library_editors.documents[&id].session.snapshot()));
    assert_eq!(app.library_editors.documents[&id].session.revision(), 0);
}
/// A completed exact save can release the existing close request, while cancel leaves no
/// remembered approval that could close a later dirty document.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn completed_save_releases_close_without_reusing_a_cancelled_decision() {
    let mut app = PcbApp::default();
    let id = app.library_editors.open(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    let snapshot = app.library_editors.documents[&id].session.snapshot();
    let ctx = Context::default();
    let send = app.library_editors.files.stand_in();
    app.begin_project_close(&ctx);
    assert!(matches!(app.dialog, Dialog::LibraryClose(None)));
    app.dialog = Dialog::None;
    send.send(Ok(io::Outcome::Saved(id, snapshot))).unwrap();
    app.library_editors.poll();
    assert!(!app.close_allowed);
    app.library_close_dialog(&ctx, None);
    assert!(app.close_allowed);
    let mut app = PcbApp::default();
    let id = app.library_editors.open(Item::new(Kind::Footprint).unwrap(), true).unwrap();
    app.library_close_dialog(&ctx, Some(id));
    assert!(!app.library_editors.has_documents());
    assert!(!app.close_allowed);
}

/// The picker enters four real workspaces at both widths. Re-entering a definition workspace
/// resumes its last document instead of creating another; File contains no workspace launchers.
#[test]
fn library_workspaces_share_the_picker_with_schematic_and_pcb() {
    for width in [1200.0, 420.0] {
        let mut h = crate::tests::harness();
        h.state_mut().run("project.new", &json!({"name":"Workspace editors"}));
        h.set_size(egui::vec2(width, 900.0));
        h.run();
        let before = h.state().session.snapshot().unwrap();
        let revision = h.state().session.revision();
        for project in ["Schematic", "PCB Layout"] {
            choose_workspace(&mut h, project);
            assert!(h.state().library_editors.active.is_none());
            crate::tests::click(&mut h, "File");
            for label in ["New Symbol", "New Footprint", "Library Workspaces", "Open Library Item…"] {
                assert!(h.query_by_label(label).is_none(), "{label}");
            }
            h.key_press(egui::Key::Escape);
            h.run();
            for (workspace, kind, tool) in [("Symbol Editor", Kind::Symbol, "Pin"), ("Footprint Editor", Kind::Footprint, "Pad")] {
                choose_workspace(&mut h, workspace);
                assert_eq!(h.state().library_editors.active_kind(), Some(kind));
                assert!(crate::tests::ribbon_enabled(&mut h, tool, "Draw", tool));
                h.get_by_label("Library canvas");
                // Only the Symbol Editor starts with its Browser collapsed.
                h.get_by_label(if kind == Kind::Symbol { "Expand Browser" } else { "Collapse Browser" });
                h.get_by_label("Collapse Properties");
                h.get_by_label("More properties…").scroll_to_me();
                h.run();
                crate::tests::click(&mut h, "More properties…");
                assert!(matches!(h.state().dialog, Dialog::LibraryProperties(..)));
                crate::tests::click(&mut h, "Close");
                crate::tests::click(&mut h, "View");
                crate::tests::click(&mut h, "Fit");
                crate::tests::click(&mut h, "Draw");
                choose_workspace(&mut h, project);
            }
        }
        assert_eq!(h.state().library_editors.documents.len(), 2);
        assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
        assert_eq!(h.state().session.revision(), revision);
    }
}
/// Drive the same workspace tile in project and definition shells, including compact headers.
fn choose_workspace(h: &mut Harness<'_, PcbApp>, label: &str) {
    crate::tests::click(h, "Choose workspace");
    h.get_by_label(label).scroll_to_me();
    h.run();
    crate::tests::click(h, label);
}
/// A pending invalid field, selection, camera and ribbon tab remain owned by their definition;
/// workspace switching also preserves the project view and has no electrical undo effect.
#[test]
fn workspace_roundtrip_retains_definition_drafts_and_project_views() {
    let mut h = crate::tests::harness();
    crate::tests::resistor_at_origin(&mut h);
    let view = h.state().views.active.id();
    let revision = h.state().session.revision();
    choose_workspace(&mut h, "Footprint Editor");
    let id = h.state().library_editors.active.unwrap();
    crate::tests::click(&mut h, "Pad 1 · 1");
    h.get_by_label("Width (mm)").click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label("Width (mm)").type_text("bad length");
    h.run();
    crate::tests::click(&mut h, "View");
    h.state_mut().library_editors.documents.get_mut(&id).unwrap().camera.set_zoom(2.0);
    choose_workspace(&mut h, "Symbol Editor");
    choose_workspace(&mut h, "Schematic");
    assert_eq!(h.state().views.active.id(), view);
    assert_eq!(h.state().session.revision(), revision);
    choose_workspace(&mut h, "Footprint Editor");
    assert_eq!(h.state().library_editors.active, Some(id));
    let doc = &h.state().library_editors.documents[&id];
    assert!(doc.pending());
    assert_eq!(doc.selected, Some(1));
    assert_eq!(doc.ribbon_tab, 2);
    assert_eq!(doc.camera.zoom(), 2.0);
    crate::tests::click(&mut h, "Apply");
    assert!(h.state().library_editors.documents[&id].error.is_some());
    assert_eq!(h.state().session.revision(), revision);
}
/// Definition navigation belongs to the workspace picker, not the project Home menu;
/// selected-copy opens the matching workspace without modifying placed instances.
#[test]
fn home_has_no_editor_shortcuts_and_selected_copy_enters_the_workspace() {
    let mut home = crate::tests::startup_harness();
    assert!(home.query_by_label("Symbol Editor").is_none());
    assert!(home.query_by_label("Footprint Editor").is_none());
    crate::tests::click(&mut home, "New Project");
    choose_workspace(&mut home, "Footprint Editor");
    crate::tests::click(&mut home, "Home");
    assert!(home.state().home);
    assert!(home.query_by_label("Symbol Editor").is_none());
    assert!(home.query_by_label("Footprint Editor").is_none());
    let mut h = crate::tests::harness();
    crate::tests::resistor_at_origin(&mut h);
    h.state_mut().select(pcbcraft_engine::selection::Selection::one_symbol("symbol-2".into()));
    h.run();
    let before = h.state().session.snapshot().unwrap();
    crate::tests::click(&mut h, "Libraries");
    crate::tests::click(&mut h, "Edit the selected definition as an independent copy");
    assert_eq!(h.state().library_editors.active_kind(), Some(Kind::Symbol));
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}
/// Shared navigation rejects unavailable project workspaces, invalid placement/keys and a
/// first-entry document-limit failure before changing the active document or its draft.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn live_workspace_navigation_resumes_and_rejects_without_losing_focus() {
    let mut app = PcbApp::default();
    let ctx = Context::default();
    for _ in 0..4 {
        app.new_library_item(Kind::Symbol);
    }
    let active = app.library_editors.active;
    for workspace in ["board", "schematic", "footprint_editor", "unknown"] {
        assert!(app.run_window_command(&ctx, "app.set_workspace", &json!({"workspace":workspace})).is_err());
        assert_eq!(app.library_editors.active, active);
    }
    assert!(app.enter_workspace(&ctx, "unknown", pcbcraft_chrome::workspace::Placement::Window).is_err());
    assert_eq!(app.library_editors.active, active);
    app.run_window_command(&ctx, "app.set_home", &json!({"shown":true})).unwrap();
    app.run_window_command(&ctx, "app.set_workspace", &json!({"workspace":"symbol_editor"})).unwrap();
    assert_eq!(app.library_editors.active, active);
    assert!(!app.home);
    assert_eq!(app.library_editors.documents.len(), 4);
    assert_eq!(crate::window_commands::inspect_editor(&app)["workspace"], "symbol_editor");
    app.run_window_command(&ctx, "app.library_view", &json!({"document":active.unwrap(),"ribbon_tab":"view","browser":false,"properties":false}))
        .unwrap();
    let doc = &app.library_editors.documents[&active.unwrap()];
    assert_eq!(doc.ribbon_tab, 2);
    assert_eq!(doc.collapsed, [true, true]);
}

/// Picker placement mixes project and definition panes; the shared layout never changes
/// the project, and a definition pane cannot authorize commands against its parked sheet.
#[test]
fn picker_opens_definition_beside_project_without_changing_project_authority() {
    let mut h = crate::tests::harness();
    crate::tests::resistor_at_origin(&mut h);
    let project = h.state().session.snapshot().unwrap();
    let source = h.state().views.active.id();
    crate::tests::click(&mut h, "Choose workspace");
    crate::tests::click(&mut h, "Open Footprint Editor beside current view");
    assert!(h.state().views.is_split());
    let definition = h.state().views.active.id();
    assert_ne!(definition, source);
    assert!(h.state().views.view(source).unwrap().input(&h.state().session).is_some());
    assert!(h.state().views.view(definition).unwrap().input(&h.state().session).is_none());
    assert!(h.state().views.view(definition).unwrap().control_input(&h.state().session).is_some());
    h.get_by_label("Library canvas");
    assert!(Arc::ptr_eq(&project, &h.state().session.snapshot().unwrap()));
}
/// The drawing canvas has the navigation bar without Zoom to selection: it steps the zoom about
/// the canvas and Fit returns to the framed drawing, leaving the drawing's history alone.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn the_definition_canvas_navigation_bar_steps_and_fits() {
    let mut app = PcbApp::default();
    app.new_library_item(Kind::Footprint);
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let id = h.state().library_editors.active.unwrap();
    let zoom = |h: &Harness<'_, PcbApp>| h.state().library_editors.documents[&id].camera.zoom();
    let (fitted, revision) = (zoom(&h), h.state().library_editors.documents[&id].session.revision());
    crate::tests::click(&mut h, "Zoom in (Library canvas)");
    assert!((zoom(&h) - fitted * 1.25).abs() < 1e-4 * fitted, "{fitted} -> {}", zoom(&h));
    crate::tests::click(&mut h, "Zoom out (Library canvas)");
    crate::tests::click(&mut h, "Zoom out (Library canvas)");
    assert!((zoom(&h) - fitted / 1.25).abs() < 1e-4 * fitted);
    crate::tests::click(&mut h, "Fit (Library canvas)");
    assert!((zoom(&h) - fitted).abs() < 1e-4 * fitted);
    assert!(h.query_by_label("Zoom to selection (Library canvas)").is_none());
    assert_eq!(h.state().library_editors.documents[&id].session.revision(), revision);
}

/// In a split, the inactive pane's bar zooms that pane without taking focus, so a gesture in
/// the focused pane is not cancelled.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn the_inactive_definition_pane_bar_keeps_focus() {
    let mut h = crate::tests::harness();
    h.state_mut().run("project.new", &json!({"name":"Library split"}));
    h.run();
    choose_workspace(&mut h, "Footprint Editor");
    crate::tests::click(&mut h, "View");
    h.get_by_label("Split library workspace").scroll_to_me();
    h.run();
    crate::tests::click(&mut h, "Split library workspace");
    let panes = h.state().views.hosts[&h.state().views.main].layout.visible_views();
    let active = h.state().views.active.id();
    let other = *panes.iter().find(|id| **id != active).unwrap();
    let zoom = |h: &Harness<'_, PcbApp>| h.state().inspect_library_view(other).unwrap()["zoom_percent"].as_f64().unwrap();
    let before = zoom(&h);
    let at = h.get_by_label(&format!("Zoom in (Library canvas {})", other.0 + 1)).rect().center();
    crate::tests::same_frame_click(&mut h, at);
    assert_eq!(h.state().views.active.id(), active);
    assert!((zoom(&h) - (before * 1.25).round()).abs() <= 1.0, "{before} -> {}", zoom(&h));
}

/// Release a tab and press Undo in the same frame. Only the newly focused definition
/// should consume the shortcut, even when both histories have an edit to undo.
#[test]
fn definition_history_follows_same_frame_tab_focus() {
    let mut h = crate::tests::harness();
    h.set_size(egui::vec2(1600., 850.));
    let app = h.state_mut();
    app.new_library_item(Kind::Footprint);
    let first = app.library_editors.active.unwrap();
    let second = app.library_editors.open(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    app.place_library_document(&Context::default(), second, pcbcraft_chrome::workspace::Placement::Beside).unwrap();
    for id in [first, second] {
        app.library_editors.edit(id, 0, Action::Delete { objects: vec![3] }).unwrap();
    }
    h.run();
    assert_eq!(h.state().library_editors.active, Some(second));
    let chip = h.state().view_chips().into_iter().find(|chip| !chip.active).unwrap();
    let pos = h.get_by_label(&format!("Focus {}", chip.title)).rect().center();
    let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
    h.event(egui::Event::PointerMoved(pos));
    h.run();
    // The harness event queue normally advances one frame per event.
    let undo = |pressed| egui::Event::Key {
        key: egui::Key::Z,
        physical_key: Some(egui::Key::Z),
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::COMMAND,
    };
    h.input_mut().events.extend([button(true), button(false), undo(true), undo(false)]);
    h.run();
    let editors = &h.state().library_editors;
    assert_eq!(
        editors.active,
        Some(first),
        "tab at {pos:?}, blocked {}, active view {:?}, revisions {:?}",
        h.state().navigation_blocked(),
        h.state().views.active.id(),
        [first, second].map(|id| editors.documents[&id].session.revision())
    );
    assert!(editors.documents[&first].session.can_redo());
    assert_eq!(editors.documents[&second].session.revision(), 1);
}

/// Two views share one definition/history while selection, camera, panels and fields stay
/// independently addressed. Stale definition revisions remain invalid after a sibling edits.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn split_definition_views_share_history_with_independent_presentation() {
    let mut h = crate::tests::harness();
    h.state_mut().run("project.new", &json!({"name":"Library split"}));
    h.run();
    choose_workspace(&mut h, "Footprint Editor");
    let document = h.state().library_editors.active.unwrap();
    crate::tests::click(&mut h, "View");
    h.get_by_label("Split library workspace").scroll_to_me();
    h.run();
    crate::tests::click(&mut h, "Split library workspace");
    let panes = h.state().views.hosts[&h.state().views.main].layout.visible_views();
    assert_eq!(panes.len(), 2);
    assert!(panes.iter().all(|id| h.state().views.view(*id).unwrap().definition == Some(document)));
    assert_eq!(h.get_all_by_label("Library canvas").count(), 2);
    let ctx = Context::default();
    for (view, selected, zoom) in [(panes[0], 1, 200), (panes[1], 2, 100)] {
        h.state_mut()
            .run_window_command(&ctx, "app.library_view", &json!({"document":document,"view":view.0,"selected":selected,"zoom_percent":zoom}))
            .unwrap();
    }
    h.run();
    assert_eq!(h.state().inspect_library_view(panes[0]).unwrap()["zoom_percent"].as_f64(), Some(200.0));
    assert_eq!(h.state().inspect_library_view(panes[1]).unwrap()["zoom_percent"].as_f64(), Some(100.0));
    assert_eq!(h.state().inspect_library_view(panes[0]).unwrap()["selected"], 1);
    assert_eq!(h.state().inspect_library_view(panes[1]).unwrap()["selected"], 2);
    h.state_mut()
        .run_window_command(
            &ctx,
            "app.library_edit",
            &json!({"document":document,"expected_revision":0,"action":{"operation":"delete","objects":[3]}}),
        )
        .unwrap();
    assert!(
        h.state_mut()
            .run_window_command(&ctx, "app.library_edit", &json!({"document":document,"expected_revision":0,"action":{"operation":"undo"}}))
            .is_err()
    );
    h.state_mut()
        .run_window_command(&ctx, "app.library_edit", &json!({"document":document,"expected_revision":1,"action":{"operation":"undo"}}))
        .unwrap();
    assert_eq!(h.state().library_editors.documents[&document].session.snapshot().objects.len(), 3);
    assert_eq!(h.state().session.revision(), 1);
}
/// A closed pane's pending numeric input remains owned by the definition. Save and final
/// Close still protect it; Review recovers that input into a surviving pane.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn closing_a_library_pane_retains_pending_fields_for_review() {
    let mut h = crate::tests::harness();
    h.state_mut().new_library_item(Kind::Footprint);
    h.run();
    let document = h.state().library_editors.active.unwrap();
    crate::tests::click(&mut h, "Pad 1 · 1");
    h.get_by_label("Width (mm)").click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label("Width (mm)").type_text("bad length");
    h.run();
    let source = h.state().views.active.id();
    let ctx = Context::default();
    h.state_mut().run_window_command(&ctx, "view.open_beside", &json!({"view":source.0})).unwrap();
    h.run();
    h.state_mut().run_window_command(&ctx, "view.close", &json!({"view":source.0})).unwrap();
    h.run();
    assert!(h.state().views.view(source).is_none());
    assert!(h.state().library_editors.documents[&document].pending_any());
    assert!(h.state_mut().library_editors.save(&ctx, document, false).is_err());
    h.state_mut().begin_project_close(&ctx);
    h.run();
    crate::tests::click(&mut h, "Review edits");
    let doc = &h.state().library_editors.documents[&document];
    assert!(doc.pending());
    assert_eq!(doc.selected, Some(1));
    crate::tests::click(&mut h, "Apply");
    assert!(h.state().library_editors.documents[&document].error.is_some());
    assert!(!h.state().close_allowed);
}
/// Collapsing a split from the other pane parks the pane with pending fields outside the
/// displayed layout. Review must reveal those fields in a displayed pane, not do nothing.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn review_reveals_pending_fields_of_a_pane_parked_by_a_collapsed_split() {
    let mut h = crate::tests::harness();
    h.state_mut().new_library_item(Kind::Footprint);
    h.run();
    let document = h.state().library_editors.active.unwrap();
    crate::tests::click(&mut h, "Pad 1 · 1");
    h.get_by_label("Width (mm)").click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label("Width (mm)").type_text("bad length");
    h.run();
    let source = h.state().views.active.id();
    let ctx = Context::default();
    h.state_mut().run_window_command(&ctx, "view.open_beside", &json!({"view":source.0})).unwrap();
    h.run();
    let other = h.state().views.hosts[&h.state().views.main].layout.views().into_iter().find(|id| *id != source).unwrap();
    h.state_mut().run_window_command(&ctx, "view.split", &json!({"view":other.0,"split":false})).unwrap();
    h.run();
    assert!(h.state().views.view(source).is_some(), "the parked pane is retained");
    assert!(h.state().views.owner(source).is_none(), "but no longer displayed");
    assert!(h.state().library_editors.documents[&document].pending_any());
    h.state_mut().begin_project_close(&ctx);
    h.run();
    crate::tests::click(&mut h, "Review edits");
    let doc = &h.state().library_editors.documents[&document];
    let bound = doc.bound_view.expect("Review binds the document to a pane");
    assert!(h.state().views.owner(bound).is_some(), "the reviewed fields are in a displayed pane");
    assert!(doc.pending());
    assert_eq!(doc.selected, Some(1));
}
/// Detach/dock and original-host retirement preserve the same definition identity and
/// history; closing a non-last native host does not discard a hidden definition document.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn library_detach_dock_and_host_retirement_keep_the_document_owned() {
    let mut h = crate::tests::harness();
    h.state_mut().run("project.new", &json!({"name":"Library hosts"}));
    h.run();
    choose_workspace(&mut h, "Symbol Editor");
    let document = h.state().library_editors.active.unwrap();
    let original = h.state().views.active.id();
    let ctx = Context::default();
    // Only an edited starter asks before it is closed with the last host.
    let session = &mut h.state_mut().library_editors.documents.get_mut(&document).unwrap().session;
    session.execute(session.revision(), Action::Delete { objects: vec![1] }).unwrap();
    h.run();
    let snapshot = h.state().library_editors.documents[&document].session.snapshot();
    h.state_mut().run_window_command(&ctx, "view.detach", &json!({"view":original.0})).unwrap();
    h.run();
    let child = h.state().views.owner(original).unwrap();
    assert_ne!(child, h.state().views.main);
    assert_eq!(h.state().views.view(original).unwrap().definition, Some(document));
    h.state_mut().run_window_command(&ctx, "view.dock", &json!({"view":original.0})).unwrap();
    h.run();
    assert_eq!(h.state().views.owner(original), Some(h.state().views.main));
    h.state_mut().run_window_command(&ctx, "view.detach", &json!({"view":original.0})).unwrap();
    h.run();
    let child = h.state().views.owner(original).unwrap();
    let main = h.state().views.main;
    h.state_mut().close_editor_host(main, &ctx);
    h.run();
    assert_eq!(h.state().views.main, child);
    assert!(Arc::ptr_eq(&snapshot, &h.state().library_editors.documents[&document].session.snapshot()));
    h.state_mut().close_editor_host(child, &ctx);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::LibraryClose(None)));
    assert!(h.state().views.hosts.contains_key(&child));
    assert!(!h.state().close_allowed);
}

/// Another view's committed edit invalidates a field draft's revision but cannot erase its
/// pending input. Applying the old draft refuses atomically until the user resets it.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn sibling_edits_preserve_stale_property_input_until_reset() {
    let mut h = crate::tests::harness();
    h.state_mut().new_library_item(Kind::Footprint);
    h.run();
    let document = h.state().library_editors.active.unwrap();
    crate::tests::click(&mut h, "Pad 1 · 1");
    h.get_by_label("Width (mm)").click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label("Width (mm)").type_text("0.8");
    h.run();
    let source = h.state().views.active.id();
    h.state_mut().views.open_beside(source).unwrap();
    h.run();
    let mut primitive = h.state().library_editors.documents[&document].session.snapshot().objects[&2].clone();
    if let pcbcraft_engine::authoring::Primitive::Pad { pad } = &mut primitive {
        pad.width_nm = 800_000;
    }
    h.state_mut().library_editors.documents.get_mut(&document).unwrap().session.execute(0, Action::Replace { object: 2, primitive }).unwrap();
    h.run();
    assert!(h.state().library_editors.documents[&document].pending());
    assert!(h.state().library_editors.documents[&document].error.as_deref().unwrap().contains("reset"));
    assert!(h.state_mut().library_editors.edit(document, 0, Action::Undo).is_err());
    assert_eq!(h.state().library_editors.documents[&document].session.revision(), 1);
}

/// Exercise actual native surfaces, including retiring the original window, keeping the
/// definition host alive, and cancelling the final Close while that definition is unsaved.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "opens native windows; run with an available Wayland display"]
fn native_definition_window_survives_original_close() -> eframe::Result {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::{Duration, Instant},
    };
    use winit::platform::wayland::EventLoopBuilderExtWayland as _;
    struct Native {
        app: PcbApp,
        stage: u8,
        due: Instant,
        started: Instant,
        child: Option<crate::editor_layout::HostId>,
        passed: Arc<AtomicBool>,
    }
    impl eframe::App for Native {
        /// Native close events travel through the same host/unsaved controller used by the app.
        fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
            let ctx = ui.ctx().clone();
            eframe::App::ui(&mut self.app, ui, frame);
            assert!(self.started.elapsed() < Duration::from_secs(20), "native definition host did not progress");
            if Instant::now() >= self.due {
                match self.stage {
                    0 => {
                        self.app.enter_workspace(&ctx, "footprint_editor", pcbcraft_chrome::workspace::Placement::Window).unwrap();
                        self.child = self.app.views.detached_hosts().first().copied();
                        // Only an edited starter asks before its last window closes.
                        let id = self.app.library_editors.active.unwrap();
                        self.app.library_editors.edit(id, 0, Action::Delete { objects: vec![1] }).unwrap();
                        self.stage = 1;
                    }
                    1 => {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        self.stage = 2;
                    }
                    2 if !self.app.views.hosts.contains_key(&crate::editor_layout::HostId::ROOT) => {
                        let child = self.child.unwrap();
                        assert_eq!(self.app.views.main, child);
                        let view = self.app.views.hosts[&child].focused;
                        assert!(self.app.views.view(view).unwrap().definition.is_some());
                        ctx.send_viewport_cmd_to(crate::editor_windows::viewport(child), egui::ViewportCommand::Close);
                        self.stage = 3;
                    }
                    3 if matches!(self.app.dialog, Dialog::LibraryClose(None)) => {
                        assert!(!self.app.close_allowed);
                        assert!(self.app.views.hosts.contains_key(&self.child.unwrap()));
                        self.app.dialog = Dialog::None;
                        self.stage = 4;
                    }
                    4 => {
                        assert!(self.app.library_editors.unsaved());
                        assert!(self.app.views.hosts.contains_key(&self.child.unwrap()));
                        self.passed.store(true, Ordering::SeqCst);
                        self.app.close_allowed = true;
                        ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
                        self.stage = 5;
                    }
                    _ => {}
                }
                self.due = Instant::now() + Duration::from_millis(250);
            }
            ctx.request_repaint_after(Duration::from_millis(30));
        }
    }
    let passed = Arc::new(AtomicBool::new(false));
    let evidence = passed.clone();
    eframe::run_native(
        "PCBcraft definition window regression",
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default().with_inner_size([1200.0, 800.0]),
            persist_window: false,
            event_loop_builder: Some(Box::new(|builder| {
                builder.with_wayland().with_any_thread(true);
            })),
            ..Default::default()
        },
        Box::new(move |cc| {
            let mut app = PcbApp::new(cc);
            app.home = false;
            Ok(Box::new(Native {
                app,
                stage: 0,
                due: Instant::now() + Duration::from_millis(400),
                started: Instant::now(),
                child: None,
                passed: evidence,
            }))
        }),
    )?;
    assert!(passed.load(Ordering::SeqCst));
    Ok(())
}

/// Repainting an unfocused original window cancels its own preview without cancelling an
/// unfinished two-click tool in the focused definition window.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn unfocused_host_does_not_cancel_another_windows_definition_tool() {
    let mut app = PcbApp::default();
    app.new_library_item(Kind::Footprint);
    let document = app.library_editors.active.unwrap();
    let root = app.views.active.id();
    let host = app.views.open_window(root).unwrap();
    let child = app.views.hosts[&host].focused;
    app.bind_library_view(child);
    app.library_editors.documents.get_mut(&document).unwrap().tool =
        canvas::Tool::Draw { kind: canvas::Place::Pad, start: Some(pcbcraft_engine::schematic::Point { x_nm: 0, y_nm: 0 }), revision: 0 };
    app.bind_editor_host(app.views.main);
    app.cancel_library_host_gestures();
    app.bind_library_view(child);
    assert!(matches!(app.library_editors.documents[&document].tool, canvas::Tool::Draw { start: Some(_), .. }));
}

/// New Window gives each copied definition pane its own source pane's camera. A pane that is not
/// the bound one keeps its retained presentation instead of starting from the bound pane's
/// camera, and both source panes are left as they were.
#[test]
fn new_window_copies_each_definition_panes_own_camera() {
    let mut app = PcbApp::default();
    app.new_library_item(Kind::Footprint);
    let document = app.library_editors.active.unwrap();
    let root = app.views.active.id();
    let second = app.views.open_beside(root).unwrap();
    let navigate = |app: &mut PcbApp, zoom: f32, at: pcbcraft_engine::schematic::Point| {
        let camera = &mut app.library_editors.documents.get_mut(&document).unwrap().camera;
        camera.set_zoom(zoom);
        camera.center_on(at);
    };
    app.bind_library_view(root);
    navigate(&mut app, 2.0, pcbcraft_engine::schematic::Point { x_nm: 2_540_000, y_nm: 0 });
    app.bind_library_view(second);
    navigate(&mut app, 4.0, pcbcraft_engine::schematic::Point { x_nm: 0, y_nm: 5_080_000 });
    let saved = |app: &PcbApp, view: crate::ViewId| app.library_editors.view_camera(document, view).unwrap().saved_state();
    let (first, retained) = (saved(&app, root), saved(&app, second));
    assert_ne!(first, retained, "the two panes start on different cameras");

    app.apply_view_action(&Context::default(), root, crate::editor_windows::ViewAction::NewWindow);
    let host = app.views.hosts.keys().copied().max().unwrap();
    let mut panes = app.views.hosts[&crate::editor_layout::HostId::ROOT].layout.views();
    panes.extend(app.views.hosts[&host].layout.views());
    assert_eq!(panes.len(), 4, "the new window copies both panes");
    // Every placed pane binds again on the next frame, in host order.
    for view in &panes {
        app.bind_library_view(*view);
    }
    let copies = &panes[2..];
    assert_eq!(saved(&app, copies[0]), first, "the copy of the unbound pane keeps that pane's camera");
    assert_eq!(saved(&app, copies[1]), retained, "the copy of the bound pane keeps the bound camera");
    assert_eq!(saved(&app, root), first, "the source panes are unchanged");
    assert_eq!(saved(&app, second), retained);
}

/// New Window cancels a retained definition pane's pending Fit or centering on the source as well
/// as on the copy, as it does for the bound pane, and keeps the source's displayed transform, so
/// a request made before the copy cannot move that pane when it is shown again.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn new_window_cancels_pending_navigation_on_a_retained_definition_pane() {
    let mut app = PcbApp::default();
    app.new_library_item(Kind::Footprint);
    let document = app.library_editors.active.unwrap();
    let root = app.views.active.id();
    let second = app.views.open_beside(root).unwrap();
    app.bind_library_view(root);
    app.bind_library_view(second);
    app.bind_library_view(root);
    {
        let camera = &mut app.library_editors.documents.get_mut(&document).unwrap().camera;
        camera.set_zoom(2.0);
        camera.request_fit();
    }
    // The sibling keeps its own presentation, so binding it again parks the first pane with its
    // request still pending.
    app.bind_library_view(second);
    let pending = |app: &PcbApp, view: crate::ViewId| app.library_editors.view_camera(document, view).unwrap().navigation_pending();
    let shown = |app: &PcbApp, view: crate::ViewId| app.library_editors.view_camera(document, view).unwrap().saved_state();
    assert!(pending(&app, root), "the retained pane still waits to fit");
    let before = shown(&app, root);

    app.apply_view_action(&Context::default(), root, crate::editor_windows::ViewAction::NewWindow);
    let host = app.views.hosts.keys().copied().max().unwrap();
    let copy = app.views.hosts[&host].layout.views()[0];
    assert!(!pending(&app, root), "the source's pending Fit is cancelled");
    assert!(!pending(&app, copy), "the copy does not start with it");
    assert_eq!(shown(&app, root), before, "the source keeps its displayed transform");
    assert_eq!(shown(&app, copy), before, "and the copy starts from it");
}

/// A live runtime view can have switched to another definition. Review must restore the
/// requested document's pending fields, rather than trusting that old view ID alone.
#[test]
fn review_pending_fields_after_retargeting_their_original_pane() {
    let mut h = crate::tests::harness();
    h.state_mut().new_library_item(Kind::Footprint);
    h.run();
    let document = h.state().library_editors.active.unwrap();
    crate::tests::click(&mut h, "Pad 1 · 1");
    h.get_by_label("Width (mm)").click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label("Width (mm)").type_text("bad length");
    h.run();
    choose_workspace(&mut h, "Symbol Editor");
    let ctx = Context::default();
    h.state_mut().begin_project_close(&ctx);
    h.run();
    crate::tests::click(&mut h, "Review edits");
    assert_eq!(h.state().views.active.definition, Some(document));
    assert_eq!(h.state().library_editors.active_kind(), Some(Kind::Footprint));
    assert!(h.state().library_editors.documents[&document].pending());
    crate::tests::click(&mut h, "Apply");
    assert!(h.state().library_editors.documents[&document].error.is_some());
}

/// Ribbon arrays use the captured document revision and one undo entry; duplicate cancellation
/// and compact/expanded pin forms leave the project session independent.
#[test]
fn authoring_basics_ribbon_arrays_and_pin_properties() {
    let mut app = PcbApp::default();
    app.new_library_item(Kind::Symbol);
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let id = h.state().library_editors.active.unwrap();
    crate::tests::click(&mut h, "Expand Browser");
    crate::tests::click(&mut h, "Pin 1 · 1");
    assert!(h.query_by_label("Length (mm)").is_some());
    crate::tests::click(&mut h, "More properties…");
    assert!(matches!(h.state().dialog, Dialog::LibraryProperties(..)));
    crate::tests::click(&mut h, "Close");
    let before = h.state().library_editors.documents[&id].session.snapshot();
    crate::tests::click(&mut h, "Array");
    assert!(matches!(h.state().dialog, Dialog::LibraryArray(..)));
    for (label, value) in [("Columns", "1"), ("Rows", "4"), ("Row pitch (mm)", "2.54")] {
        h.get_by_label(label).click();
        h.run();
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.get_by_label(label).type_text(value);
        h.run();
    }
    h.state_mut().message = Some("Previous array error".into());
    h.state_mut().library_editors.notice = Some("Previous array notice".into());
    crate::tests::click(&mut h, "Create");
    assert!(h.state().message.is_none());
    assert!(h.state().library_editors.notice.is_none());
    let changed = h.state().library_editors.documents[&id].session.snapshot();
    assert_eq!(changed.objects.len(), before.objects.len() + 3);
    assert_eq!(h.state().library_editors.documents[&id].session.revision(), 1);
    crate::tests::click(&mut h, "Undo Library Edit");
    assert_eq!(h.state().library_editors.documents[&id].session.snapshot().native().unwrap(), before.native().unwrap());
    crate::tests::click(&mut h, "Pin 1 · 1");
    crate::tests::click(&mut h, "Duplicate");
    assert!(matches!(h.state().library_editors.documents[&id].tool, canvas::Tool::Paste { .. }));
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(matches!(h.state().library_editors.documents[&id].tool, canvas::Tool::Select));
    assert_eq!(h.state().library_editors.documents[&id].session.revision(), 2);
    assert_eq!(h.state().session.revision(), 0);
}

/// A stale array cannot overwrite edits from another pane; selection is available through the
/// same live contract and an invalid duplicate selection is refused before changing presentation.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn library_group_selection_and_stale_array_do_not_overwrite_edits() {
    let mut app = PcbApp::default();
    app.new_library_item(Kind::Footprint);
    let id = app.library_editors.active.unwrap();
    let view = app.views.active.id();
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let ctx = h.ctx.clone();
    h.state_mut().run_window_command(&ctx, "app.library_view", &json!({"document":id,"view":view.0,"selected_objects":[1,2]})).unwrap();
    assert_eq!(h.state().library_editors.documents[&id].selection.len(), 2);
    assert!(h.state_mut().run_window_command(&ctx, "app.library_view", &json!({"document":id,"view":view.0,"selected_objects":[1,1]})).is_err());
    let doc = &h.state().library_editors.documents[&id];
    let draft = editing::ArrayDraft::new(id, view, doc);
    h.state_mut().library_editors.edit(id, 0, Action::Delete { objects: vec![3] }).unwrap();
    h.state_mut().dialog = Dialog::LibraryArray(Box::new(draft));
    h.state_mut().message = Some("Previous array error".into());
    h.state_mut().library_editors.notice = Some("Previous array notice".into());
    h.run();
    crate::tests::click(&mut h, "Create");
    assert!(matches!(h.state().dialog, Dialog::LibraryArray(..)));
    assert_eq!(h.state().library_editors.documents[&id].session.revision(), 1);
    assert_eq!(h.state().library_editors.documents[&id].session.snapshot().objects.len(), 2);
    assert_eq!(h.state().message.as_deref(), Some("Previous array error"));
    assert_eq!(h.state().library_editors.notice.as_deref(), Some("Previous array notice"));
    crate::tests::click(&mut h, "Cancel");
}

/// Unit selection keeps the inactive drawings, while adding a draft never duplicates electrical pins.
#[test]
fn multiunit_symbol_editor_selects_and_adds_units_through_shared_actions() {
    for width in [1200.0, 420.0] {
        let definition =
            pcbcraft_engine::library::parse_symbol(include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json")).unwrap();
        let mut item = Item::from_symbol(&definition).unwrap();
        item.license = "MIT OR Apache-2.0".into();
        let mut app = PcbApp::default();
        let id = app.library_editors.open(item, false).unwrap();
        app.run_window_command(&Context::default(), "app.library_focus", &json!({"document":id})).unwrap();
        let mut h = Harness::builder().with_size(egui::vec2(width, 900.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        let before = h.state().library_editors.documents[&id].session.snapshot();
        h.get_by_role_and_label(egui::Role::ComboBox, "Unit").click();
        h.run();
        crate::tests::click(&mut h, "b");
        let selected = h.state().library_editors.documents[&id].session.snapshot();
        assert_eq!(selected.unit, "b");
        assert_eq!(selected.other_units["a"], before.objects);
        assert_eq!(selected.symbol().unwrap().units().len(), 2);
        crate::tests::click(&mut h, "Add unit");
        let added = h.state().library_editors.documents[&id].session.snapshot();
        assert_eq!(added.unit, "unit-1");
        assert!(added.objects.is_empty());
        assert_eq!(added.other_units.len(), 2);
        assert!(added.native().is_err());
        assert!(h.state().session.project().is_none());
    }
}

/// A pin placed with the Pin tool in an added unit takes a number no unit uses, so the
/// part-wide name and electrical type of the main unit's pin 1 stay as authored.
#[test]
fn pin_tool_in_added_unit_takes_a_number_unused_by_every_unit() {
    use pcbcraft_engine::{authoring::Primitive, schematic::ElectricalType};
    let mut app = PcbApp::default();
    let id = app.library_editors.open(Item::new(Kind::Symbol).unwrap(), false).unwrap();
    app.run_window_command(&Context::default(), "app.library_focus", &json!({"document":id})).unwrap();
    let Primitive::Pin { number, at, alternates, appearance, .. } = app.library_editors.documents[&id].session.snapshot().objects[&1].clone() else {
        panic!("pin 1 expected")
    };
    assert_eq!(number, "1");
    let vcc = Primitive::Pin {
        number,
        name: Some("VCC".into()),
        electrical_type: ElectricalType::PowerIn,
        alternates,
        internal_pull: None,
        pull_resistance_range: None,
        at,
        appearance,
    };
    app.library_editors.edit(id, 0, Action::Replace { object: 1, primitive: vcc.clone() }).unwrap();
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 900.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    crate::tests::click(&mut h, "Add unit");
    assert_eq!(h.state().library_editors.documents[&id].session.snapshot().unit, "unit-1");
    crate::tests::click(&mut h, "Pin");
    let area = h.get_by_label("Library canvas").rect();
    let at = h.state().library_editors.documents[&id].camera.screen(pcbcraft_engine::schematic::Point { x_nm: 0, y_nm: 0 }, area);
    h.hover_at(at);
    h.run();
    h.drag_at(at);
    h.run();
    h.drop_at(at);
    h.run();
    let item = h.state().library_editors.documents[&id].session.snapshot();
    let placed: Vec<_> =
        item.objects.values().filter_map(|p| if let Primitive::Pin { number, .. } = p { Some(number.as_str()) } else { None }).collect();
    assert_eq!(placed, ["3"], "the new pin must not reuse a number of the main unit");
    assert_eq!(item.other_units["main"][&1], vcc, "the main unit's pin 1 must keep its name and electrical type");
}

/// Normalized Copy/Paste events reach the same internal clipboard operations as the raw-key
/// path: canvas targeting still gates them, one event performs one operation and pending
/// property fields still refuse paste.
#[test]
fn normalized_clipboard_events_drive_library_copy_and_paste() {
    for kind in [Kind::Symbol, Kind::Footprint] {
        let mut app = PcbApp::default();
        app.new_library_item(kind);
        let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        let id = h.state().library_editors.active.unwrap();
        let first = *h.state().library_editors.documents[&id].session.snapshot().objects.keys().next().unwrap();
        h.state_mut().library_editors.documents.get_mut(&id).unwrap().selection = [first].into_iter().collect();
        let revision = h.state().library_editors.documents[&id].session.revision();
        // Away from the canvas the events keep their targeting gate.
        h.hover_at(egui::pos2(10.0, 10.0));
        h.event(egui::Event::Copy);
        h.event(egui::Event::Paste(String::new()));
        h.run();
        assert!(
            matches!(h.state().library_editors.documents[&id].tool, canvas::Tool::Select),
            "{kind:?} events away from the canvas must not arm paste"
        );
        let label = if kind == Kind::Symbol { "Pin 1 · 1" } else { "Pad 1 · 1" };
        if kind == Kind::Symbol {
            crate::tests::click(&mut h, "Expand Browser");
        }
        crate::tests::click(&mut h, label);
        let row = h.get_by_label(label).rect().center();
        h.hover_at(row);
        h.run();
        assert!(pcbcraft_chrome::workspace::browser_has_keyboard_focus(&h.ctx));
        h.event(egui::Event::Copy);
        h.run();
        h.event(egui::Event::Paste(String::new()));
        h.run();
        assert!(
            matches!(h.state().library_editors.documents[&id].tool, canvas::Tool::Paste { .. }),
            "{kind:?} Browser focus must allow clipboard events over its row"
        );
        h.key_press(egui::Key::Escape);
        h.run();
        let area = h.get_by_label("Library canvas").rect();
        h.hover_at(area.center());
        h.run();
        h.event(egui::Event::Copy);
        h.run();
        assert!(matches!(h.state().library_editors.documents[&id].tool, canvas::Tool::Select));
        h.event(egui::Event::Paste(String::new()));
        h.run();
        assert!(
            matches!(h.state().library_editors.documents[&id].tool, canvas::Tool::Paste { .. }),
            "{kind:?} normalized Paste must arm the preview"
        );
        assert_eq!(h.state().library_editors.documents[&id].session.revision(), revision, "{kind:?} copy/paste must not change authored state");
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(matches!(h.state().library_editors.documents[&id].tool, canvas::Tool::Select));
        // Raw-key presses still work when an extra modifier bypasses native translation.
        h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::C);
        h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::V);
        h.run();
        assert!(
            matches!(h.state().library_editors.documents[&id].tool, canvas::Tool::Paste { .. }),
            "{kind:?} raw-key path must still arm the preview"
        );
        // Same-frame input resolves in event order: an Escape after a paste
        // cancels it, while a paste after the frame's Escape still arms.
        h.event(egui::Event::Paste(String::new()));
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(
            matches!(h.state().library_editors.documents[&id].tool, canvas::Tool::Select),
            "{kind:?} Escape later in the frame must cancel the paste"
        );
        h.key_press(egui::Key::Escape);
        h.event(egui::Event::Paste(String::new()));
        h.run();
        assert!(
            matches!(h.state().library_editors.documents[&id].tool, canvas::Tool::Paste { .. }),
            "{kind:?} a paste after the frame's Escape must still arm"
        );
        // The raw shifted chord follows the same ordering.
        h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::V);
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(
            matches!(h.state().library_editors.documents[&id].tool, canvas::Tool::Select),
            "{kind:?} raw-key paste before a same-frame Escape must cancel"
        );
        // Ctrl+D arms the same preview and resolves in the same event order.
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::D);
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(
            matches!(h.state().library_editors.documents[&id].tool, canvas::Tool::Select),
            "{kind:?} Escape after a same-frame duplicate must cancel it"
        );
        h.key_press(egui::Key::Escape);
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::D);
        h.run();
        assert!(
            matches!(h.state().library_editors.documents[&id].tool, canvas::Tool::Paste { .. }),
            "{kind:?} a duplicate after the frame's Escape must still arm"
        );
        h.key_press(egui::Key::Escape);
        h.run();
        // Cut is copy + delete as one undoable edit; the cut selection still pastes.
        let count = h.state().library_editors.documents[&id].session.snapshot().objects.len();
        // Seed different content so Paste cannot pass using the preceding Copy's clipboard.
        let ctx = h.ctx.clone();
        let doc = h.state_mut().library_editors.documents.get_mut(&id).unwrap();
        let item = doc.session.snapshot();
        let expected = item.objects[&first].clone();
        let other = *item.objects.keys().find(|object| **object != first).unwrap();
        doc.selection = [other].into_iter().collect();
        doc.copy(&ctx);
        doc.selection = [first].into_iter().collect();
        h.event(egui::Event::Cut);
        h.run();
        let doc = &h.state().library_editors.documents[&id];
        assert_eq!(doc.session.snapshot().objects.len(), count - 1, "{kind:?} cut removes the selection");
        assert_eq!(doc.session.revision(), revision + 1, "{kind:?} cut is a single undoable edit");
        h.event(egui::Event::Paste(String::new()));
        h.run();
        assert!(
            matches!(&h.state().library_editors.documents[&id].tool, canvas::Tool::Paste { primitives, .. } if primitives == &[expected]),
            "{kind:?} the cut selection must reach the internal clipboard"
        );
        h.key_press(egui::Key::Escape);
        h.run();
        crate::tests::click(&mut h, "Undo Library Edit");
        h.run();
        assert_eq!(h.state().library_editors.documents[&id].session.snapshot().objects.len(), count, "{kind:?} one undo restores the cut objects");
        // The raw shifted chord reaches the same cut op (re-hover after the
        // Undo click moved the pointer off the canvas).
        h.state_mut().library_editors.documents.get_mut(&id).unwrap().selection = [first].into_iter().collect();
        h.hover_at(area.center());
        h.run();
        h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::X);
        h.run();
        assert_eq!(h.state().library_editors.documents[&id].session.snapshot().objects.len(), count - 1, "{kind:?} raw shifted X must cut as well");
    }
    // Pending property fields still refuse a normalized Paste.
    let mut app = PcbApp::default();
    app.new_library_item(Kind::Symbol);
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let id = h.state().library_editors.active.unwrap();
    crate::tests::click(&mut h, "Expand Browser");
    crate::tests::click(&mut h, "Pin 1 · 1");
    h.get_by_label("Length (mm)").click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label("Length (mm)").type_text("9.9");
    h.run();
    assert!(h.state().library_editors.documents[&id].pending(), "field input must leave the draft pending");
    // Reselecting the same pin releases the field without touching the draft or selection.
    crate::tests::click(&mut h, "Pin 1 · 1");
    let area = h.get_by_label("Library canvas").rect();
    h.hover_at(area.center());
    h.run();
    h.event(egui::Event::Paste(String::new()));
    h.run();
    let doc = &h.state().library_editors.documents[&id];
    assert!(doc.pending(), "unapplied fields must survive focus changes");
    assert!(matches!(doc.tool, canvas::Tool::Select));
    assert!(doc.error.is_some(), "pending property fields must refuse a normalized Paste");
    // A pending draft also refuses Cut rather than discarding unapplied fields.
    let revision = doc.session.revision();
    let count = doc.session.snapshot().objects.len();
    h.state_mut().library_editors.documents.get_mut(&id).unwrap().error = None;
    h.event(egui::Event::Cut);
    h.run();
    let doc = &h.state().library_editors.documents[&id];
    assert_eq!(doc.session.revision(), revision, "pending property fields must refuse a normalized Cut");
    assert_eq!(doc.session.snapshot().objects.len(), count);
    assert!(doc.error.is_some(), "cut must surface the pending-fields error");
}

/// A native input batch may end with different modifiers from its X press. Cut follows
/// the pressed event, retains focus gating, and runs once if both event forms arrive.
#[test]
fn library_cut_uses_the_pressed_event_modifiers() {
    for kind in [Kind::Symbol, Kind::Footprint] {
        for (command_at_press, command_at_end, focused, normalized, cuts) in
            [(true, false, true, false, true), (false, true, true, false, false), (true, false, false, false, false), (true, false, true, true, true)]
        {
            let mut app = PcbApp::default();
            app.new_library_item(kind);
            let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
            h.run();
            let id = h.state().library_editors.active.unwrap();
            let doc = h.state_mut().library_editors.documents.get_mut(&id).unwrap();
            let before = doc.session.snapshot();
            let first = *before.objects.keys().next().unwrap();
            doc.selection = [first].into_iter().collect();
            let revision = doc.session.revision();
            let area = h.get_by_label("Library canvas").rect();
            h.hover_at(area.center());
            h.run();
            let modifiers = |command| egui::Modifiers { ctrl: command, command, shift: true, ..Default::default() };
            // Harness::event gives each queued event its own frame. RawInput is needed
            // to reproduce a press and a later modifier change in one actual batch.
            h.input_mut().focused = focused;
            h.input_mut().events.extend([
                egui::Event::ModifiersChanged(modifiers(command_at_press)),
                egui::Event::Key {
                    key: egui::Key::X,
                    physical_key: Some(egui::Key::X),
                    pressed: true,
                    repeat: false,
                    modifiers: modifiers(command_at_press),
                },
                egui::Event::Key {
                    key: egui::Key::X,
                    physical_key: Some(egui::Key::X),
                    pressed: false,
                    repeat: false,
                    modifiers: modifiers(command_at_press),
                },
                egui::Event::ModifiersChanged(modifiers(command_at_end)),
            ]);
            if normalized {
                h.input_mut().events.push(egui::Event::Cut);
            }
            h.run();
            let doc = &h.state().library_editors.documents[&id];
            assert_eq!(
                doc.session.revision(),
                revision + u64::from(cuts),
                "{kind:?}: press={command_at_press}, end={command_at_end}, focus={focused}, normalized={normalized}"
            );
            assert_eq!(doc.session.snapshot().objects.len(), before.objects.len() - usize::from(cuts));
            if !cuts {
                assert_eq!(doc.session.snapshot().as_ref(), before.as_ref());
            }
        }
    }
}

/// A native input batch may end with different modifiers from its C press. Copy
/// follows the pressed event and retains focus gating. Both event forms store the
/// same immutable snapshot, so a duplicated chord cannot corrupt the clipboard.
#[test]
fn library_copy_uses_the_pressed_event_modifiers() {
    for kind in [Kind::Symbol, Kind::Footprint] {
        for (command_at_press, command_at_end, focused, copied) in
            [(true, false, true, true), (false, true, true, false), (true, false, false, false)]
        {
            let mut app = PcbApp::default();
            app.new_library_item(kind);
            let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
            h.run();
            let id = h.state().library_editors.active.unwrap();
            let ctx = h.ctx.clone();
            let doc = h.state_mut().library_editors.documents.get_mut(&id).unwrap();
            let item = doc.session.snapshot();
            let first = *item.objects.keys().next().unwrap();
            let expected = item.objects[&first].clone();
            // Seed the internal clipboard with a different object so a suppressed
            // copy still leaves observable, wrong clipboard content.
            let other = *item.objects.keys().find(|object| **object != first).unwrap();
            let seeded = item.objects[&other].clone();
            doc.selection = [other].into_iter().collect();
            doc.copy(&ctx);
            doc.selection = [first].into_iter().collect();
            let area = h.get_by_label("Library canvas").rect();
            h.hover_at(area.center());
            h.run();
            let modifiers = |command| egui::Modifiers { ctrl: command, command, shift: true, ..Default::default() };
            h.input_mut().focused = focused;
            h.input_mut().events.extend([
                egui::Event::ModifiersChanged(modifiers(command_at_press)),
                egui::Event::Key {
                    key: egui::Key::C,
                    physical_key: Some(egui::Key::C),
                    pressed: true,
                    repeat: false,
                    modifiers: modifiers(command_at_press),
                },
                egui::Event::Key {
                    key: egui::Key::C,
                    physical_key: Some(egui::Key::C),
                    pressed: false,
                    repeat: false,
                    modifiers: modifiers(command_at_press),
                },
                egui::Event::ModifiersChanged(modifiers(command_at_end)),
            ]);
            h.run();
            // The preview reveals exactly what the chord stored on the clipboard.
            h.input_mut().focused = true;
            h.event(egui::Event::Paste(String::new()));
            h.run();
            let expected_primitives = if copied { vec![expected.clone()] } else { vec![seeded.clone()] };
            assert!(
                matches!(&h.state().library_editors.documents[&id].tool, canvas::Tool::Paste { primitives, .. } if primitives == &expected_primitives),
                "{kind:?}: press={command_at_press}, end={command_at_end}, focus={focused} must copy={copied}"
            );
        }
    }
}

/// A native input batch may end with different modifiers from its command chord.
/// Select-all and duplicate follow the pressed event and retain focus gating —
/// a modifier released later in the batch cannot suppress them, a modifier only
/// appearing at batch end cannot fire them, and focus loss cannot arm them.
#[test]
fn library_command_chords_use_the_pressed_event_modifiers() {
    for kind in [Kind::Symbol, Kind::Footprint] {
        for key in [egui::Key::A, egui::Key::D] {
            for (command_at_press, command_at_end, focused, fires) in
                [(true, false, true, true), (false, true, true, false), (true, false, false, false)]
            {
                let mut app = PcbApp::default();
                app.new_library_item(kind);
                let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
                h.run();
                let id = h.state().library_editors.active.unwrap();
                let first = *h.state().library_editors.documents[&id].session.snapshot().objects.keys().next().unwrap();
                let count = h.state().library_editors.documents[&id].session.snapshot().objects.len();
                h.state_mut().library_editors.documents.get_mut(&id).unwrap().selection = [first].into_iter().collect();
                let area = h.get_by_label("Library canvas").rect();
                h.hover_at(area.center());
                h.run();
                // Alt is the extra modifier: Ctrl+Shift+A already belongs to the
                // Assistant toggle, which consumes the chord before the canvas.
                let modifiers = |command| egui::Modifiers { ctrl: command, command, alt: true, ..Default::default() };
                h.input_mut().focused = focused;
                h.input_mut().events.extend([
                    egui::Event::ModifiersChanged(modifiers(command_at_press)),
                    egui::Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers: modifiers(command_at_press) },
                    egui::Event::Key { key, physical_key: Some(key), pressed: false, repeat: false, modifiers: modifiers(command_at_press) },
                    egui::Event::ModifiersChanged(modifiers(command_at_end)),
                ]);
                h.run();
                let doc = &h.state().library_editors.documents[&id];
                match (key, fires) {
                    (egui::Key::A, true) => {
                        assert_eq!(doc.selection.len(), count, "{kind:?}: Ctrl+A at press must select all (end={command_at_end}, focus={focused})");
                    }
                    (egui::Key::D, true) => {
                        assert!(
                            matches!(doc.tool, canvas::Tool::Paste { .. }),
                            "{kind:?}: Ctrl+D at press must arm the preview (end={command_at_end}, focus={focused})"
                        );
                    }
                    _ => {
                        assert_eq!(
                            doc.selection.len(),
                            1,
                            "{kind:?}: {key:?} without command at press must not fire (end={command_at_end}, focus={focused})"
                        );
                        assert!(
                            matches!(doc.tool, canvas::Tool::Select),
                            "{kind:?}: {key:?} without command at press must not arm (end={command_at_end}, focus={focused})"
                        );
                    }
                }
            }
        }
    }
}

/// Tool letters and R's direction read the pressed event's own modifiers too: a
/// command released before batch end cannot leak a chord into a tool start, a
/// command arriving after the letter cannot suppress it, and a shift released
/// before batch end cannot flip the rotation direction.
#[test]
fn library_tool_keys_and_rotate_use_the_pressed_event_modifiers() {
    for kind in [Kind::Symbol, Kind::Footprint] {
        for key in [egui::Key::P, egui::Key::L, egui::Key::T] {
            for (command_at_press, command_at_end, focused, starts) in
                [(false, false, true, true), (true, false, true, false), (false, true, true, true), (false, false, false, false)]
            {
                let mut app = PcbApp::default();
                app.new_library_item(kind);
                let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
                h.run();
                let id = h.state().library_editors.active.unwrap();
                let area = h.get_by_label("Library canvas").rect();
                h.hover_at(area.center());
                h.run();
                let modifiers = |command| egui::Modifiers { ctrl: command, command, ..Default::default() };
                h.input_mut().focused = focused;
                h.input_mut().events.extend([
                    egui::Event::ModifiersChanged(modifiers(command_at_press)),
                    egui::Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers: modifiers(command_at_press) },
                    egui::Event::Key { key, physical_key: Some(key), pressed: false, repeat: false, modifiers: modifiers(command_at_press) },
                    egui::Event::ModifiersChanged(modifiers(command_at_end)),
                ]);
                h.run();
                assert_eq!(
                    matches!(h.state().library_editors.documents[&id].tool, canvas::Tool::Draw { .. }),
                    starts,
                    "{kind:?}: {key:?} tool start must follow the press (press={command_at_press}, end={command_at_end}, focus={focused})"
                );
            }
        }
        // The selection rotates around the first object's anchor, so the last
        // object's anchor lands in a different place for +90 and -90 turns.
        let anchor_after = |shift_at_press: bool, shift_at_end: bool, focused: bool| {
            let mut app = PcbApp::default();
            app.new_library_item(kind);
            let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
            h.run();
            let id = h.state().library_editors.active.unwrap();
            let all: Vec<u64> = h.state().library_editors.documents[&id].session.snapshot().objects.keys().copied().collect();
            let last = *all.last().unwrap();
            h.state_mut().library_editors.documents.get_mut(&id).unwrap().selection = all.into_iter().collect();
            let area = h.get_by_label("Library canvas").rect();
            h.hover_at(area.center());
            h.run();
            let modifiers = |shift| egui::Modifiers { shift, ..Default::default() };
            h.input_mut().focused = focused;
            h.input_mut().events.extend([
                egui::Event::ModifiersChanged(modifiers(shift_at_press)),
                egui::Event::Key {
                    key: egui::Key::R,
                    physical_key: Some(egui::Key::R),
                    pressed: true,
                    repeat: false,
                    modifiers: modifiers(shift_at_press),
                },
                egui::Event::Key {
                    key: egui::Key::R,
                    physical_key: Some(egui::Key::R),
                    pressed: false,
                    repeat: false,
                    modifiers: modifiers(shift_at_press),
                },
                egui::Event::ModifiersChanged(modifiers(shift_at_end)),
            ]);
            h.run();
            h.state().library_editors.documents[&id].session.snapshot().objects[&last].anchor()
        };
        assert_eq!(anchor_after(true, false, true), anchor_after(true, true, true), "{kind:?}: Shift+R direction must follow the press event");
        assert_eq!(anchor_after(false, true, true), anchor_after(false, false, true), "{kind:?}: R must ignore a shift arriving after the letter");
        assert_ne!(anchor_after(true, true, true), anchor_after(false, false, true), "{kind:?}: +90 and -90 quarter turns must land differently");
        assert_ne!(anchor_after(true, false, false), anchor_after(true, true, true), "{kind:?}: a focus-loss batch must not rotate");
    }
}

/// Click extend reads the release event's own modifiers too: a shift held at the
/// click still extends the selection even if released before batch end, and a
/// shift arriving after the release cannot fake an extend.
#[test]
fn library_click_extend_uses_the_release_event_modifiers() {
    for kind in [Kind::Symbol, Kind::Footprint] {
        // Click extend: release carries shift, the batch ends without it.
        let click = |release_shift: bool, end_shift: bool| {
            let mut app = PcbApp::default();
            app.new_library_item(kind);
            let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
            h.run();
            let id = h.state().library_editors.active.unwrap();
            let first = *h.state().library_editors.documents[&id].session.snapshot().objects.keys().next().unwrap();
            h.state_mut().library_editors.documents.get_mut(&id).unwrap().selection = [first].into_iter().collect();
            // Center on empty model space so the click hits no primitive or panel.
            h.state_mut()
                .library_editors
                .documents
                .get_mut(&id)
                .unwrap()
                .camera
                .center_on(pcbcraft_engine::schematic::Point { x_nm: 30_000_000, y_nm: 30_000_000 });
            h.run();
            let empty = h.get_by_label("Library canvas").rect().center();
            h.hover_at(empty);
            h.run();
            let modifiers = |shift| egui::Modifiers { shift, ..Default::default() };
            h.input_mut().events.extend([
                egui::Event::ModifiersChanged(modifiers(release_shift)),
                egui::Event::PointerButton { pos: empty, button: egui::PointerButton::Primary, pressed: true, modifiers: modifiers(release_shift) },
                egui::Event::PointerButton { pos: empty, button: egui::PointerButton::Primary, pressed: false, modifiers: modifiers(release_shift) },
                egui::Event::ModifiersChanged(modifiers(end_shift)),
            ]);
            h.run();
            h.state().library_editors.documents[&id].selection.clone()
        };
        assert_eq!(click(true, false), click(true, true), "{kind:?}: shift-click must extend when the release carries shift");
        assert_eq!(click(false, true), click(false, false), "{kind:?}: a shift arriving after the release must not extend");
        assert_eq!(click(true, true).len(), 1, "{kind:?}: extend keeps the selected object on empty space");
        assert!(click(false, false).is_empty(), "{kind:?}: a plain click on empty space clears the selection");
    }
}

/// Native keyboard→clipboard translation drives the library paste op for every OS
/// clipboard state: `egui-winit` emits `Paste("")` on an empty or unsupported read
/// and `PasteImage` on an image-only read. Both arm the same internal preview —
/// exactly one event per physical chord, cancellable without authored changes, and
/// the commit is a single undoable edit. Events come from the real
/// `egui_winit::State` translation (vendored seams), not from injected egui events.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn native_paste_translation_reaches_the_internal_library_paste() {
    use winit::event::ElementState;
    use winit::keyboard::{Key as WinitKey, KeyCode, PhysicalKey};

    struct NoDisplay;
    impl winit::raw_window_handle::HasDisplayHandle for NoDisplay {
        fn display_handle(&self) -> Result<winit::raw_window_handle::DisplayHandle<'_>, winit::raw_window_handle::HandleError> {
            Err(winit::raw_window_handle::HandleError::NotSupported)
        }
    }

    /// Drive the real egui-winit translation for one Cmd/Ctrl+key chord with a
    /// seeded OS clipboard payload (None/None = empty read).
    fn native_chord(code: KeyCode, ch: &str, text: Option<String>, image: Option<egui::ColorImage>) -> Vec<egui::Event> {
        let mut state = egui_winit::State::new(egui::Context::default(), egui::ViewportId::ROOT, &NoDisplay, None, None, None);
        state.set_modifiers_for_testing(egui::Modifiers { ctrl: true, command: true, ..Default::default() });
        state.set_test_clipboard(text, image);
        state.translate_keyboard_input_for_testing(PhysicalKey::Code(code), &WinitKey::Character(ch.into()), None, ElementState::Pressed);
        state.egui_input().events.clone()
    }

    let image_only = egui::ColorImage::new([1, 1], vec![egui::Color32::RED]);
    for kind in [Kind::Symbol, Kind::Footprint] {
        for (label, text, image) in [("empty", None, None), ("image-only", None, Some(image_only.clone()))] {
            let mut app = PcbApp::default();
            app.new_library_item(kind);
            let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
            h.run();
            let id = h.state().library_editors.active.unwrap();
            let first = *h.state().library_editors.documents[&id].session.snapshot().objects.keys().next().unwrap();
            h.state_mut().library_editors.documents.get_mut(&id).unwrap().selection = [first].into_iter().collect();
            let revision = h.state().library_editors.documents[&id].session.revision();
            let count = h.state().library_editors.documents[&id].session.snapshot().objects.len();

            let area = h.get_by_label("Library canvas").rect();
            h.hover_at(area.center());
            h.run();
            // Copy through the same native boundary: chord C → Event::Copy.
            for event in native_chord(KeyCode::KeyC, "c", None, None) {
                h.event(event);
            }
            h.run();
            // Ordinary Cmd/Ctrl+V: exactly one translated event per physical chord.
            let events = native_chord(KeyCode::KeyV, "v", text.clone(), image.clone());
            assert_eq!(events.len(), 1, "{kind:?}/{label}: one chord must produce one event");
            for event in events {
                h.event(event);
            }
            h.run();
            assert!(
                matches!(h.state().library_editors.documents[&id].tool, canvas::Tool::Paste { .. }),
                "{kind:?}/{label}: native paste chord must arm the internal preview"
            );
            assert_eq!(
                h.state().library_editors.documents[&id].session.revision(),
                revision,
                "{kind:?}/{label}: the preview leaves authored state untouched"
            );
            // Cancellation keeps authored state.
            h.key_press(egui::Key::Escape);
            h.run();
            assert!(matches!(h.state().library_editors.documents[&id].tool, canvas::Tool::Select));
            assert_eq!(h.state().library_editors.documents[&id].session.revision(), revision);
            // A second chord re-arms, placement commits exactly one undoable edit.
            for event in native_chord(KeyCode::KeyV, "v", text.clone(), image.clone()) {
                h.event(event);
            }
            h.run();
            h.get_by_label("Library canvas").click();
            h.run();
            let doc = &h.state().library_editors.documents[&id];
            assert!(matches!(doc.tool, canvas::Tool::Select), "{kind:?}/{label}: placement ends the tool");
            assert_eq!(doc.session.snapshot().objects.len(), count + 1, "{kind:?}/{label}: placement adds the copied objects");
            assert_eq!(doc.session.revision(), revision + 1);
            crate::tests::click(&mut h, "Undo Library Edit");
            assert_eq!(
                h.state().library_editors.documents[&id].session.snapshot().objects.len(),
                count,
                "{kind:?}/{label}: one undo restores the pre-paste document"
            );
        }
    }
}

/// A clipboard chord on the focused host arms only its bound document: a library
/// document detached into another window's view is left untouched — the `active`
/// ownership gate holds across split/detached view arrangements.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn native_paste_chord_only_arms_the_focused_library_view() {
    use winit::event::ElementState;
    use winit::keyboard::{Key as WinitKey, KeyCode, PhysicalKey};

    struct NoDisplay;
    impl winit::raw_window_handle::HasDisplayHandle for NoDisplay {
        fn display_handle(&self) -> Result<winit::raw_window_handle::DisplayHandle<'_>, winit::raw_window_handle::HandleError> {
            Err(winit::raw_window_handle::HandleError::NotSupported)
        }
    }

    let mut app = PcbApp::default();
    app.new_library_item(Kind::Symbol);
    let doc_a = app.library_editors.active.unwrap();
    let main_view = app.views.active.id();
    app.new_library_item(Kind::Footprint);
    let doc_b = app.library_editors.active.unwrap();
    // Detach doc B into another window's view, then refocus the main host on A.
    let host = app.views.open_window(main_view).unwrap();
    let child = app.views.hosts[&host].focused;
    app.bind_library_view(child);
    app.bind_editor_host(app.views.main);
    app.run_window_command(&Context::default(), "app.library_focus", &json!({ "document": doc_a })).unwrap();

    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    assert_eq!(h.state().library_editors.active, Some(doc_a));

    let first = *h.state().library_editors.documents[&doc_a].session.snapshot().objects.keys().next().unwrap();
    h.state_mut().library_editors.documents.get_mut(&doc_a).unwrap().selection = [first].into_iter().collect();
    // Two "Library canvas" nodes exist once a second host is open: hover the one
    // inside the active view's pane — only that canvas receives `active: true`.
    let active_view = h.state().views.active.id();
    let pane = h.state().views.hosts[&h.state().views.host].rects.iter().find(|(view, _)| *view == active_view).map(|(_, rect)| *rect).unwrap();
    // The detached window renders as an overlay layer above the main host, placed after the
    // layers drawn before it: hover a canvas spot it does not cover — the uncovered-point gate
    // is what the test checks.
    let spot = (0..100)
        .map(|i| egui::pos2(pane.min.x + pane.width() * ((i % 10) as f32 + 0.5) / 10.0, pane.min.y + pane.height() * ((i / 10) as f32 + 0.5) / 10.0))
        .find(|p| h.ctx.layer_id_at(*p).is_none_or(|layer| layer.order == egui::Order::Background))
        .expect("a canvas spot uncovered by the detached window must exist");
    h.hover_at(spot);
    h.run();

    let mut state = egui_winit::State::new(egui::Context::default(), egui::ViewportId::ROOT, &NoDisplay, None, None, None);
    state.set_modifiers_for_testing(egui::Modifiers { ctrl: true, command: true, ..Default::default() });
    state.set_test_clipboard(None, None);
    state.translate_keyboard_input_for_testing(PhysicalKey::Code(KeyCode::KeyC), &WinitKey::Character("c".into()), None, ElementState::Pressed);
    for event in state.egui_input().events.clone() {
        h.event(event);
    }
    state.translate_keyboard_input_for_testing(PhysicalKey::Code(KeyCode::KeyV), &WinitKey::Character("v".into()), None, ElementState::Pressed);
    for event in state.egui_input().events.clone() {
        h.event(event);
    }
    h.run();

    assert!(
        matches!(h.state().library_editors.documents[&doc_a].tool, canvas::Tool::Paste { .. }),
        "the focused document must arm its paste preview"
    );
    assert!(
        matches!(h.state().library_editors.documents[&doc_b].tool, canvas::Tool::Select),
        "the document bound to the detached view must not consume the chord"
    );
}

/// The shared GUI/MCP `app.library_edit` command supports dry-run change records, applies a
/// ball-grid array in one undo step, and orders pads naturally in the definition browser.
#[test]
fn ball_grid_command_supports_dry_run_single_undo_and_natural_browser_sort() {
    let mut app = PcbApp::default();
    let ctx = Context::default();
    app.run_window_command(&ctx, "app.library_new", &json!({"kind":"footprint"})).unwrap();
    let id = app.library_editors.active.unwrap();
    app.run_window_command(&ctx, "app.library_edit", &json!({"document":id,"expected_revision":0,"action":{"operation":"delete","objects":[2,3]}}))
        .unwrap();

    let action = json!({
        "operation": "array",
        "objects": [1],
        "columns": 12,
        "rows": 22,
        "column_step": {"x_nm": 800_000, "y_nm": 0},
        "row_step": {"x_nm": 0, "y_nm": 800_000},
        "numbering": {"mode": "ball_grid", "skip_jedec": true}
    });

    // Dry run validates and records a readable change summary without mutating state or revision.
    app.run_window_command(&ctx, "app.library_edit", &json!({"document":id,"expected_revision":1,"action":action,"dry_run":true})).unwrap();
    let inspected = crate::window_commands::inspect_editor(&app);
    let doc_state = &inspected["library_editors"]["documents"][0];
    assert_eq!(doc_state["state"]["revision"], 1);
    assert_eq!(doc_state["state"]["item"]["objects"].as_object().unwrap().len(), 1);
    assert_eq!(doc_state["last_change"]["dry_run"], true);
    assert_eq!(doc_state["last_change"]["changed"], true);
    assert_eq!(doc_state["last_change"]["renamed_pads"], json!(["1 -> A1"]));
    assert_eq!(doc_state["last_change"]["added_pads"].as_array().unwrap().len(), 263);

    // Applying executes in one undo step and keeps the browser in natural pad order.
    app.run_window_command(&ctx, "app.library_edit", &json!({"document":id,"expected_revision":1,"action":action})).unwrap();
    let inspected = crate::window_commands::inspect_editor(&app);
    let doc_state = &inspected["library_editors"]["documents"][0];
    assert_eq!(doc_state["state"]["revision"], 2);
    assert_eq!(doc_state["last_change"]["dry_run"], false);
    assert_eq!(doc_state["state"]["item"]["objects"].as_object().unwrap().len(), 264);

    let item = app.library_editors.documents[&id].session.snapshot();
    let browser_pads: Vec<&str> = super::browser_objects(&item)
        .into_iter()
        .filter_map(|(_, primitive)| match primitive {
            pcbcraft_engine::authoring::Primitive::Pad { pad } => Some(pad.number.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(browser_pads.len(), 264);
    let pos = |label: &str| browser_pads.iter().position(|pad| *pad == label).unwrap();
    assert!(pos("A2") < pos("A10"), "browser must sort A2 before A10");
    assert!(pos("Y12") < pos("AA1"), "browser must sort Y12 before AA1");
    assert_eq!(browser_pads.first().copied(), Some("A1"));
    assert_eq!(browser_pads.last().copied(), Some("AB12"));

    // One undo step restores the single seed pad.
    app.run_window_command(&ctx, "app.library_edit", &json!({"document":id,"expected_revision":2,"action":{"operation":"undo"}})).unwrap();
    assert_eq!(app.library_editors.documents[&id].session.snapshot().objects.len(), 1);
}

/// A batch from an unfocused viewport must not run any canvas keyboard command: the
/// destructive M/E/Delete/Enter keys stay inert, and the same keys still work focused.
#[test]
fn unfocused_batches_ignore_library_canvas_keyboard_commands() {
    for kind in [Kind::Symbol, Kind::Footprint] {
        for (key, focused, mutates) in
            [(egui::Key::Delete, false, false), (egui::Key::M, false, false), (egui::Key::E, false, false), (egui::Key::Delete, true, true)]
        {
            let mut app = PcbApp::default();
            app.new_library_item(kind);
            let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
            h.run();
            let id = h.state().library_editors.active.unwrap();
            let doc = h.state_mut().library_editors.documents.get_mut(&id).unwrap();
            let before = doc.session.snapshot();
            doc.selection = before.objects.keys().copied().collect();
            let area = h.get_by_label("Library canvas").rect();
            h.hover_at(area.center());
            h.run();
            h.input_mut().focused = focused;
            for pressed in [true, false] {
                h.input_mut().events.push(egui::Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            h.run();
            let doc = &h.state().library_editors.documents[&id];
            assert_eq!(doc.session.snapshot().as_ref() == before.as_ref(), !mutates, "{kind:?} {key:?} focus={focused}");
            assert!(!doc.details_requested, "{kind:?} {key:?} focus={focused}");
            assert!(mutates || matches!(doc.tool, canvas::Tool::Select), "{kind:?} {key:?}: an unfocused batch must not arm a tool");
            if mutates {
                assert!(doc.session.snapshot().objects.is_empty(), "{kind:?}: focused Delete clears the selection");
            }
        }
    }
}

/// Tool-start keys resolve against a same-batch Escape in event order: a press before
/// Escape stays cancelled, a press after it still arms — the same ordered resolution
/// the paste/duplicate preview chords use.
#[test]
fn library_tool_keys_resolve_against_same_batch_escape() {
    for kind in [Kind::Symbol, Kind::Footprint] {
        for (batch, armed) in [
            (vec![egui::Key::P, egui::Key::Escape], false),
            (vec![egui::Key::Escape, egui::Key::P], true),
            (vec![egui::Key::P, egui::Key::Escape, egui::Key::P], true),
            (vec![egui::Key::L, egui::Key::Escape], false),
            (vec![egui::Key::M, egui::Key::Escape], false),
        ] {
            let mut app = PcbApp::default();
            app.new_library_item(kind);
            let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
            h.run();
            let id = h.state().library_editors.active.unwrap();
            h.state_mut().library_editors.documents.get_mut(&id).unwrap().selection =
                h.state().library_editors.documents[&id].session.snapshot().objects.keys().copied().collect();
            let area = h.get_by_label("Library canvas").rect();
            h.hover_at(area.center());
            h.run();
            for key in &batch {
                h.input_mut().events.push(egui::Event::Key {
                    key: *key,
                    physical_key: Some(*key),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            h.run();
            let tool = &h.state().library_editors.documents[&id].tool;
            assert_eq!(matches!(tool, canvas::Tool::Select), !armed, "{kind:?} {batch:?}: tool={tool:?}");
            assert_eq!(armed, matches!(tool, canvas::Tool::Draw { .. } | canvas::Tool::Move { .. } | canvas::Tool::MoveGroup { .. }));
        }
        // The footprint courtyard letter resolves the same way.
        if kind == Kind::Footprint {
            for (batch, armed) in [(vec![egui::Key::C, egui::Key::Escape], false), (vec![egui::Key::Escape, egui::Key::C], true)] {
                let mut app = PcbApp::default();
                app.new_library_item(kind);
                let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
                h.run();
                let id = h.state().library_editors.active.unwrap();
                let area = h.get_by_label("Library canvas").rect();
                h.hover_at(area.center());
                h.run();
                for key in &batch {
                    h.input_mut().events.push(egui::Event::Key {
                        key: *key,
                        physical_key: Some(*key),
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
                h.run();
                let tool = &h.state().library_editors.documents[&id].tool;
                assert_eq!(matches!(tool, canvas::Tool::Select), !armed, "{batch:?}: tool={tool:?}");
                assert_eq!(armed, matches!(tool, canvas::Tool::Draw { kind: canvas::Place::Courtyard, .. }));
            }
        }
    }
}

/// Deletion follows the tool at the press, even when Escape or a tool start shares its batch.
#[test]
fn library_delete_keys_act_only_in_select_at_the_press() {
    use egui::Key::{Backspace, Delete, Escape, P};
    for kind in [Kind::Symbol, Kind::Footprint] {
        for key in [Delete, Backspace] {
            for (armed_before, batch, deleted, armed_after) in [
                (false, vec![P, key, Escape], false, false),
                (true, vec![key, Escape], false, false),
                (true, vec![Escape, key], true, false),
                (false, vec![key, P], true, true),
            ] {
                let mut app = PcbApp::default();
                app.new_library_item(kind);
                let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
                h.run();
                let id = h.state().library_editors.active.unwrap();
                let before = h.state().library_editors.documents[&id].session.snapshot();
                assert!(!before.objects.is_empty());
                let selection = before.objects.keys().copied().collect();
                h.state_mut().library_editors.documents.get_mut(&id).unwrap().selection = selection;
                let area = h.get_by_label("Library canvas").rect();
                h.hover_at(area.center());
                h.run();
                if armed_before {
                    h.key_press(P);
                    h.run();
                    assert!(matches!(h.state().library_editors.documents[&id].tool, canvas::Tool::Draw { .. }));
                }
                let revision = h.state().library_editors.documents[&id].session.revision();
                for key in &batch {
                    h.input_mut().events.push(egui::Event::Key {
                        key: *key,
                        physical_key: Some(*key),
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
                h.run();
                let document = &h.state().library_editors.documents[&id];
                assert_eq!(matches!(document.tool, canvas::Tool::Draw { .. }), armed_after, "{kind:?} {batch:?}");
                let after = document.session.snapshot();
                if deleted {
                    assert!(after.objects.is_empty(), "{kind:?} {batch:?}");
                    assert_eq!(document.session.revision(), revision + 1);
                } else {
                    assert_eq!(after.as_ref(), before.as_ref(), "{kind:?} {batch:?}");
                    assert_eq!(document.session.revision(), revision);
                    assert_eq!(document.selection, before.objects.keys().copied().collect());
                }
            }
        }
    }
}

/// Rotation follows the tool at each press, including a preview armed in an earlier batch.
#[test]
fn library_rotation_uses_the_tool_active_at_the_press() {
    use egui::Key::{Escape, M, P, R};
    for kind in [Kind::Symbol, Kind::Footprint] {
        for (start, batch, edits) in [
            (None, vec![P, R, Escape], 0),
            (Some(P), vec![R, Escape], 0),
            (Some(M), vec![R, Escape], 0),
            (Some(P), vec![Escape, R], 1),
            (Some(M), vec![Escape, R, R], 2),
        ] {
            let mut app = PcbApp::default();
            app.new_library_item(kind);
            let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
            h.run();
            let id = h.state().library_editors.active.unwrap();
            let doc = h.state_mut().library_editors.documents.get_mut(&id).unwrap();
            let object = *doc.session.snapshot().objects.keys().next().unwrap();
            doc.select(Some(object)).unwrap();
            let before = doc.session.snapshot();
            let revision = doc.session.revision();
            let area = h.get_by_label("Library canvas").rect();
            h.hover_at(area.center());
            h.run();
            if let Some(key) = start {
                h.key_press(key);
                h.run();
                assert!(!matches!(h.state().library_editors.documents[&id].tool, canvas::Tool::Select));
            }
            for key in &batch {
                h.input_mut().events.extend([true, false].map(|pressed| egui::Event::Key {
                    key: *key,
                    physical_key: Some(*key),
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }));
            }
            h.run();
            let doc = &h.state().library_editors.documents[&id];
            assert!(matches!(doc.tool, canvas::Tool::Select), "{kind:?} {start:?} {batch:?}");
            assert_eq!(doc.session.revision(), revision + edits, "{kind:?} {start:?} {batch:?}");
            assert_eq!(doc.session.snapshot().as_ref() == before.as_ref(), edits == 0, "{kind:?} {start:?} {batch:?}");
        }
    }
}

/// A rotation that commits the selection exits outline drawing before the next delete key.
#[test]
fn library_delete_keys_see_the_select_tool_after_rotation() {
    use egui::Key::{Backspace, Delete, R};
    use pcbcraft_engine::schematic::Point;
    for kind in [Kind::Symbol, Kind::Footprint] {
        for key in [Delete, Backspace] {
            for (batch, deleted) in [([R, key], true), ([key, R], false)] {
                let mut app = PcbApp::default();
                app.new_library_item(kind);
                let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
                h.run();
                let id = h.state().library_editors.active.unwrap();
                let doc = h.state_mut().library_editors.documents.get_mut(&id).unwrap();
                let object = *doc.session.snapshot().objects.keys().next().unwrap();
                doc.select(Some(object)).unwrap();
                let revision = doc.session.revision();
                doc.tool = canvas::Tool::Polyline { kind: canvas::Place::Polyline, points: vec![Point { x_nm: 0, y_nm: 0 }], revision };
                let area = h.get_by_label("Library canvas").rect();
                h.hover_at(area.center());
                h.run();
                for key in batch {
                    h.input_mut().events.push(egui::Event::Key {
                        key,
                        physical_key: Some(key),
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
                h.run();
                let doc = &h.state().library_editors.documents[&id];
                assert!(matches!(doc.tool, canvas::Tool::Select), "{kind:?} {batch:?}");
                assert_eq!(doc.session.snapshot().objects.contains_key(&object), !deleted, "{kind:?} {batch:?}");
                assert_eq!(doc.session.revision(), revision + if deleted { 2 } else { 1 }, "{kind:?} {batch:?}");
            }
        }
    }
}

/// The definition name stays in the app bar and the Library menu exposes applicable actions.
#[test]
fn definition_menus_separate_file_operations_from_library_actions() {
    for kind in [Kind::Symbol, Kind::Footprint] {
        let mut app = PcbApp::default();
        app.preferences.theme = if kind == Kind::Symbol { crate::ThemeChoice::Dark } else { crate::ThemeChoice::Light };
        app.new_library_item(kind);
        let id = app.library_editors.active.unwrap();
        let title = app.library_editors.documents[&id].session.snapshot().name.clone();
        let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_ui_state(|ui, app| app.frame(ui), app);
        h.run();
        let file = h.get_by_label("File").rect();
        assert!(
            h.query_all_by_label(title.as_str()).any(|node| file.y_range().contains(node.rect().center().y)),
            "the definition name belongs in the File menu's app bar row"
        );
        crate::tests::click(&mut h, "File");
        h.get_by_label(if IN_BROWSER { "Download Library Item…" } else { "Save Library Copy…" });
        assert!(h.query_by_label("Remap pins…").is_none());
        h.key_press(egui::Key::Escape);
        h.run();

        h.get_by_role_and_label(egui::Role::Button, "Library").click();
        h.run();
        h.get_by_label("Publish…");
        h.get_by_label("Edit copy");
        assert!(h.query_by_label("Save Library Copy…").is_none());
        for label in ["Preview pin table…", "Remap pins…"] {
            assert_eq!(h.query_by_label(label).is_some(), kind == Kind::Symbol, "{label}");
        }
        h.get_by_label("Apply to part instance");
    }
}

/// `app.library_edit` aligns courtyard height inputs across dry-run and apply: integral JSON
/// numbers (`1000000` and `1000000.0`) normalize to canonical integers, while fractional,
/// non-numeric, negative, above-100 mm, inverted, and non-courtyard height inputs are refused
/// on both paths without changing snapshot, revision, or Undo/Redo history.
#[test]
fn courtyard_height_command_aligns_integral_numbers_and_refusals_across_dry_run_and_apply() {
    let mut app = PcbApp::default();
    let ctx = Context::default();
    app.run_window_command(&ctx, "app.library_new", &json!({"kind": "footprint"})).unwrap();
    let id = app.library_editors.active.unwrap();

    // Object 3 is the seeded outline primitive; replace it with a courtyard outline.
    let courtyard_id = 3_u64;
    assert!(matches!(
        app.library_editors.documents[&id].session.snapshot().objects.get(&courtyard_id),
        Some(pcbcraft_engine::authoring::Primitive::Outline { .. })
    ));

    let outline_replace = |purpose: &str, min: Value, max: Value| {
        json!({
            "operation": "replace",
            "object": courtyard_id,
            "primitive": {
                "type": "outline",
                "graphic": {
                    "purpose": purpose,
                    "center": {"x_nm": 0, "y_nm": 0},
                    "width_nm": 2_000_000,
                    "height_nm": 1_000_000,
                    "rotation": 0,
                    "height_min_nm": min,
                    "height_max_nm": max
                }
            }
        })
    };

    // Dry-run with an integral float succeeds without mutating revision or snapshot.
    let valid_float = outline_replace("courtyard", serde_json::from_str("1000000.0").unwrap(), serde_json::from_str("2500000.0").unwrap());
    let snap0 = app.library_editors.documents[&id].session.snapshot();
    app.run_window_command(&ctx, "app.library_edit", &json!({"document": id, "expected_revision": 0, "action": valid_float, "dry_run": true}))
        .unwrap();
    assert_eq!(app.library_editors.documents[&id].session.revision(), 0);
    assert_eq!(app.library_editors.documents[&id].session.snapshot(), snap0);

    // Apply with the same integral float canonicalizes to plain integer nanometers.
    app.run_window_command(&ctx, "app.library_edit", &json!({"document": id, "expected_revision": 0, "action": valid_float})).unwrap();
    assert_eq!(app.library_editors.documents[&id].session.revision(), 1);
    let snap1 = app.library_editors.documents[&id].session.snapshot();
    let exported = snap1.export_native().unwrap();
    let exported_text = serde_json::to_string(&exported).unwrap();
    assert!(exported_text.contains("\"height_min_nm\":1000000"), "{exported_text}");
    assert!(exported_text.contains("\"height_max_nm\":2500000"), "{exported_text}");
    assert!(!exported_text.contains("1000000.0") && !exported_text.contains("2500000.0"), "{exported_text}");

    // Undo once to build a live Redo stack, then verify every invalid height input is refused
    // on both dry-run and apply while leaving snapshot, revision, and Undo/Redo intact.
    app.run_window_command(&ctx, "app.library_edit", &json!({"document": id, "expected_revision": 1, "action": {"operation": "undo"}})).unwrap();
    assert_eq!(app.library_editors.documents[&id].session.revision(), 2);
    let snap_before_refusals = app.library_editors.documents[&id].session.snapshot();

    let invalid_actions = [
        outline_replace("courtyard", serde_json::from_str("1000000.5").unwrap(), Value::Null),
        outline_replace("courtyard", json!("1000000"), Value::Null),
        outline_replace("courtyard", json!(-1), Value::Null),
        outline_replace("courtyard", serde_json::from_str("-1.0").unwrap(), Value::Null),
        outline_replace("courtyard", Value::Null, json!(100_000_001)),
        outline_replace("courtyard", Value::Null, serde_json::from_str("100000001.0").unwrap()),
        outline_replace("courtyard", json!(2_000_000), json!(1_000_000)),
        outline_replace("silkscreen", json!(0), json!(1_000_000)),
    ];
    for action in &invalid_actions {
        for dry_run in [true, false] {
            assert!(
                app.run_window_command(
                    &ctx,
                    "app.library_edit",
                    &json!({"document": id, "expected_revision": 2, "action": action, "dry_run": dry_run})
                )
                .is_err(),
                "expected refusal for dry_run={dry_run}: {action}"
            );
            assert_eq!(app.library_editors.documents[&id].session.revision(), 2);
            assert_eq!(app.library_editors.documents[&id].session.snapshot(), snap_before_refusals);
        }
    }

    // Redo still restores revision 1's canonical banded courtyard cleanly after all refusals.
    app.run_window_command(&ctx, "app.library_edit", &json!({"document": id, "expected_revision": 2, "action": {"operation": "redo"}})).unwrap();
    assert_eq!(app.library_editors.documents[&id].session.revision(), 3);
    assert_eq!(app.library_editors.documents[&id].session.snapshot(), snap1);

    // `metadata` supports `courtyard_required` on both dry-run and apply with Undo/Redo.
    let meta_action = json!({
        "operation": "metadata",
        "name": snap1.name,
        "license": snap1.license,
        "source": snap1.source,
        "reference_prefix": snap1.reference_prefix,
        "default_value": snap1.default_value,
        "courtyard_required": true
    });
    app.run_window_command(&ctx, "app.library_edit", &json!({"document": id, "expected_revision": 3, "action": meta_action, "dry_run": true}))
        .unwrap();
    assert_eq!(app.library_editors.documents[&id].session.revision(), 3);
    assert!(!app.library_editors.documents[&id].session.snapshot().courtyard_required);
    app.run_window_command(&ctx, "app.library_edit", &json!({"document": id, "expected_revision": 3, "action": meta_action})).unwrap();
    assert_eq!(app.library_editors.documents[&id].session.revision(), 4);
    assert!(app.library_editors.documents[&id].session.snapshot().courtyard_required);
    app.run_window_command(&ctx, "app.library_edit", &json!({"document": id, "expected_revision": 4, "action": {"operation": "undo"}})).unwrap();
    assert!(!app.library_editors.documents[&id].session.snapshot().courtyard_required);
}

/// Deleting the selection with Delete on the canvas is a successful edit that bypasses the
/// editor's intents; it still replaces an older open error and library notice in the status
/// bar (#729). A key that changes nothing keeps them.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn canvas_delete_replaces_an_old_library_message() {
    let open_error = "This is a published footprint, not an editable library item.";
    let mut app = PcbApp::default();
    app.new_library_item(Kind::Symbol);
    app.message = Some(open_error.into());
    app.library_editors.notice = Some("Old library notice".into());
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let id = h.state().library_editors.active.unwrap();
    let area = h.get_by_label("Library canvas").rect();
    h.hover_at(area.center());
    h.run();
    h.input_mut().focused = true;
    let press = |h: &mut Harness<'_, PcbApp>| {
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::Key {
                key: egui::Key::Delete,
                physical_key: Some(egui::Key::Delete),
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
        }
        h.run();
    };
    // Nothing selected: Delete changes nothing, so the old message stays.
    let revision = h.state().library_editors.documents[&id].session.revision();
    press(&mut h);
    assert_eq!(h.state().library_editors.documents[&id].session.revision(), revision);
    assert_eq!(h.state().message.as_deref(), Some(open_error));

    let doc = h.state_mut().library_editors.documents.get_mut(&id).unwrap();
    doc.selection = doc.session.snapshot().objects.keys().copied().collect();
    press(&mut h);
    assert!(h.state().library_editors.documents[&id].session.revision() > revision);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().library_editors.notice(), None);
    assert!(h.query_by_label_contains("published footprint").is_none());
    assert!(h.query_by_label("Old library notice").is_none());
}

/// A menu choice or shortcut in a symbol or footprint editor replaces an older shell message
/// and library notice, and the editor shows messages in its bottom status bar (#614).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn editor_messages_are_in_the_status_bar_and_replaced_by_the_next_intent() {
    let mut app = PcbApp::default();
    app.new_library_item(Kind::Symbol);
    app.message = Some("Open or create a project to use this workspace.".into());
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let message = h.get_by_label("Open or create a project to use this workspace.").rect();
    assert!(message.top() > 900. - 48., "message drawn at {message:?}, not in the bottom status bar");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.run();
    assert_eq!(h.state().message, None);
    assert!(h.query_by_label("Open or create a project to use this workspace.").is_none());
}

/// A picker open that fails while another workspace is active reports its error in that
/// workspace's status, not only as a library notice nobody sees there (#615). A failed
/// save or export, which has no open target, stays a library notice.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn failed_open_is_shown_in_the_active_workspace() {
    let error = "This is a published footprint, not an editable library item.";
    let mut app = PcbApp::default();
    app.session.apply("project.new", &serde_json::json!({})).unwrap();
    app.run_window_command(&egui::Context::default(), "app.set_workspace", &serde_json::json!({"workspace": "schematic"})).unwrap();
    let send = app.library_editors.files.stand_in();
    app.library_editors.open_target = Some(app.views.active.id());
    send.send(Err(error.into())).unwrap();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    assert_eq!(h.state().message.as_deref(), Some(error));
    assert!(h.query_by_label_contains("published footprint").is_some());

    h.state_mut().message = None;
    let send = h.state_mut().library_editors.files.stand_in();
    send.send(Err("Could not save".into())).unwrap();
    h.run();
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().library_editors.notice(), Some("Could not save"));
}

/// A picked file whose identity is already open switches to that document instead of failing:
/// no error reaches the shell and the document is untouched. A file the editor still refuses
/// (here: the document limit) is a failed open, so its error reaches the shell. The refusal
/// clears the open target, a later save error stays a library notice, and that newer result
/// replaces the shown open error instead of hiding behind it. An unrelated shell message is
/// never cleared by a library result.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn reopened_identity_switches_and_refused_open_is_reported_and_replaced() {
    let ctx = Context::default();
    let mut app = PcbApp::default();
    let item = Item::new(Kind::Footprint).unwrap();
    let id = app.library_editors.open(item.clone(), true).unwrap();
    // The frame loop places that first document before any later open completes.
    app.library_editors.pending_document = None;
    let send = app.library_editors.files.stand_in();
    app.library_editors.open_target = Some(app.views.active.id());
    send.send(Ok(io::Outcome::Opened(Box::new(item)))).unwrap();
    app.library_editors.poll();
    app.adopt_opened_library(&ctx);
    assert_eq!(app.message, None);
    assert_eq!(app.library_editors.open_target, None);
    assert_eq!(app.library_editors.documents.len(), 1);
    assert_eq!(app.views.active.definition, Some(id));
    assert_eq!(app.library_editors.notice(), Some("This library item is already open; switched to it. The file was not loaded."));

    // A new identity beyond the document limit is still refused and reported.
    for _ in 0..3 {
        app.library_editors.open(Item::new(Kind::Symbol).unwrap(), false).unwrap();
    }
    app.library_editors.pending_document = None;
    let send = app.library_editors.files.stand_in();
    app.library_editors.open_target = Some(app.views.active.id());
    send.send(Ok(io::Outcome::Opened(Box::new(Item::new(Kind::Symbol).unwrap())))).unwrap();
    app.library_editors.poll();
    app.adopt_opened_library(&ctx);
    let refused = "Close a library document before opening another (maximum four).";
    assert_eq!(app.message.as_deref(), Some(refused));
    assert_eq!(app.library_editors.open_target, None);

    let send = app.library_editors.files.stand_in();
    send.send(Err("Could not save".into())).unwrap();
    app.library_editors.poll();
    app.adopt_opened_library(&ctx);
    assert_eq!(app.message, None);
    assert_eq!(app.library_editors.notice(), Some("Could not save"));

    app.message = Some("Unrelated problem".into());
    let send = app.library_editors.files.stand_in();
    send.send(Ok(io::Outcome::Exported("Exported library item".into()))).unwrap();
    app.library_editors.poll();
    app.adopt_opened_library(&ctx);
    assert_eq!(app.message.as_deref(), Some("Unrelated problem"));
    assert_eq!(app.library_editors.notice(), Some("Exported library item"));
}

/// The expanded dialog commits after the canvas pass. It preserves previous status on a
/// refused Apply and clears that status once the valid edit changes the document.
#[test]
fn expanded_library_properties_clear_status_only_after_a_successful_apply() {
    use egui_kittest::kittest::NodeT;

    let mut app = PcbApp::default();
    app.new_library_item(Kind::Footprint);
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let id = h.state().library_editors.active.unwrap();
    crate::tests::click(&mut h, "Pad 1 · 1");
    crate::tests::click(&mut h, "More properties…");
    assert!(matches!(h.state().dialog, Dialog::LibraryProperties(..)));
    h.state_mut().message = Some("Old library error".into());
    h.state_mut().library_editors.notice = Some("Old library notice".into());
    let revision = h.state().library_editors.documents[&id].session.revision();

    let apply_width = |h: &mut Harness<'_, PcbApp>, value: &str| {
        h.query_all_by_label("Width (mm)").find(|node| !node.accesskit_node().is_disabled()).unwrap().click();
        h.run();
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.query_all_by_label("Width (mm)").find(|node| !node.accesskit_node().is_disabled()).unwrap().type_text(value);
        h.run();
        h.query_all_by_label("Apply").find(|node| !node.accesskit_node().is_disabled()).unwrap().click();
        h.run();
    };

    apply_width(&mut h, "bad length");
    assert_eq!(h.state().library_editors.documents[&id].session.revision(), revision);
    assert_eq!(h.state().message.as_deref(), Some("Old library error"));
    assert_eq!(h.state().library_editors.notice(), Some("Old library notice"));

    apply_width(&mut h, "0.7");
    assert!(h.state().library_editors.documents[&id].session.revision() > revision);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().library_editors.notice(), None);
    crate::tests::click(&mut h, "Close");
    assert!(h.query_by_label("Old library error").is_none());
    assert!(h.query_by_label("Old library notice").is_none());
}

/// Forking a placed footprint from the board layout remembers its part instance, applies the edited
/// local variant back in one undoable step, returns to the layout, and leaves sibling instances untouched.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn fork_and_apply_local_footprint_returns_to_layout_and_preserves_siblings() {
    let mut app = PcbApp::default();
    let ctx = Context::default();
    app.run("project.new", &json!({"name":"Local footprint test","create_board":true}));
    for x_nm in [0, 10_000_000] {
        app.run(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":x_nm,"y_nm":0,"expected_revision":app.session.revision()}));
        let component = app.session.project().unwrap().components().last().unwrap().id();
        app.run(
            pcbcraft_engine::ASSIGN_FOOTPRINT,
            &json!({
                "component": component,
                "library": "basic-components",
                "definition": "resistor-0603",
                "definition_revision": 4,
                "mapping": {"1": "1", "2": "2"},
                "expected_revision": app.session.revision(),
            }),
        );
        app.run(
            pcbcraft_engine::PLACE_ASSIGNED_FOOTPRINT,
            &json!({"component":component,"x_nm":x_nm,"y_nm":0,"expected_revision":app.session.revision()}),
        );
    }
    let view = app.views.active.id();
    app.run_window_command(&ctx, "view.set_workspace", &json!({"view":view.0,"workspace":"board"})).unwrap();
    let view = app.views.active.id();
    let footprints: Vec<_> = {
        let project = app.session.project().unwrap();
        let target = project.board_target().unwrap();
        project.board_view(target).unwrap().footprints().map(|fp| (fp.id, fp.component)).collect()
    };
    assert_eq!(footprints.len(), 2);
    app.run_window_command(&ctx, "view.select_footprints", &json!({"view":view.0,"footprints":[footprints[0].0]})).unwrap();

    let project_rev_before = app.session.revision();
    app.run_window_command(&ctx, "app.library_fork_selected", &json!({"kind":"footprint","view":view.0})).unwrap();
    let doc_id = app.library_editors.active.unwrap();
    assert!(app.library_editors.documents[&doc_id].local_target.is_some());

    // Edit pad "1" width inside the Footprint Editor.
    let (pad_obj, mut pad) = app.library_editors.documents[&doc_id]
        .session
        .snapshot()
        .objects
        .iter()
        .find_map(|(&id, primitive)| match primitive {
            pcbcraft_engine::authoring::Primitive::Pad { pad } if pad.number == "1" => Some((id, pad.clone())),
            _ => None,
        })
        .unwrap();
    let original_width = pad.width_nm;
    pad.width_nm += 350_000;
    let doc_rev = app.library_editors.documents[&doc_id].session.revision();
    app.run_window_command(
        &ctx,
        "app.library_edit",
        &json!({
            "document": doc_id,
            "expected_revision": doc_rev,
            "action": Action::Replace { object: pad_obj, primitive: pcbcraft_engine::authoring::Primitive::Pad { pad } },
        }),
    )
    .unwrap();

    // Independent Edit copy inside the Footprint Editor clears local_target so external publish stays separate.
    app.run_window_command(&ctx, "app.library_copy", &json!({"document":doc_id})).unwrap();
    let copy_id = app.library_editors.active.unwrap();
    assert_ne!(copy_id, doc_id);
    assert!(app.library_editors.documents[&copy_id].local_target.is_none());
    let copy_err = app.run_window_command(&ctx, "app.library_apply_local_footprint", &json!({"document":copy_id,"expected_revision":0})).unwrap_err();
    assert!(copy_err.contains("Fork a footprint from the layout with Edit copy"), "{copy_err}");
    app.run_window_command(&ctx, "app.library_close", &json!({"document":copy_id,"discard":true})).unwrap();

    // Apply the layout-forked document to its part instance; returns to the board layout.
    let doc_rev = app.library_editors.documents[&doc_id].session.revision();
    app.run_window_command(&ctx, "app.library_apply_local_footprint", &json!({"document":doc_id,"expected_revision":doc_rev})).unwrap();
    assert_eq!(app.session.revision(), project_rev_before + 1);
    assert_eq!(app.views.active.workspace, crate::Workspace::Board);
    assert!(app.views.active.definition.is_none());
    assert!(!app.library_editors.documents.contains_key(&doc_id));

    // Target instance received the project-local footprint; sibling retains the original.
    let project = app.session.project().unwrap();
    let assignments = project.footprint_assignments();
    let first_assignment = assignments.iter().find(|a| a["component"] == footprints[0].1).unwrap();
    let second_assignment = assignments.iter().find(|a| a["component"] == footprints[1].1).unwrap();
    assert!(first_assignment["library"].as_str().unwrap().starts_with("project-"));
    assert_eq!(second_assignment["library"], "basic-components");
    let local_def =
        project.footprint_catalog().into_iter().find(|d| d.library == first_assignment["library"] && d.id == first_assignment["definition"]).unwrap();
    assert_eq!(local_def.pads.iter().find(|p| p.number == "1").unwrap().width_nm, original_width + 350_000);

    // One project Undo restores the original footprint assignment.
    app.run("edit.undo", &json!({}));
    let assignments = app.session.project().unwrap().footprint_assignments();
    let restored = assignments.iter().find(|a| a["component"] == footprints[0].1).unwrap();
    assert_eq!(restored["library"], "basic-components");
}

/// Renaming the part instance after forking a footprint from the layout still reports
/// the live reference in the desktop status notice when the local variant is applied.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn apply_local_footprint_notice_uses_live_reference_after_rename() {
    let mut app = PcbApp::default();
    let ctx = Context::default();
    app.run("project.new", &json!({"name":"Local footprint rename test","create_board":true}));
    app.run(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}));
    let (component, symbol_id) = {
        let project = app.session.project().unwrap();
        let component = project.components().last().unwrap().id();
        let symbol_id = project.symbols().last().unwrap().id();
        (component, symbol_id)
    };
    app.run(
        pcbcraft_engine::ASSIGN_FOOTPRINT,
        &json!({
            "component": component,
            "library": "basic-components",
            "definition": "resistor-0603",
            "definition_revision": 4,
            "mapping": {"1": "1", "2": "2"},
            "expected_revision": app.session.revision(),
        }),
    );
    app.run(pcbcraft_engine::PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}));
    let view = app.views.active.id();
    app.run_window_command(&ctx, "view.set_workspace", &json!({"view":view.0,"workspace":"board"})).unwrap();
    let view = app.views.active.id();
    let footprint_id = {
        let project = app.session.project().unwrap();
        let target = project.board_target().unwrap();
        project.board_view(target).unwrap().footprints().next().unwrap().id
    };
    app.run_window_command(&ctx, "view.select_footprints", &json!({"view":view.0,"footprints":[footprint_id]})).unwrap();
    app.run_window_command(&ctx, "app.library_fork_selected", &json!({"kind":"footprint","view":view.0})).unwrap();
    let doc_id = app.library_editors.active.unwrap();
    assert_eq!(app.library_editors.documents[&doc_id].local_target.as_ref().unwrap().reference, "R1");

    // Edit pad "1" width inside the Footprint Editor, then rename the part instance before applying.
    let (pad_obj, mut pad) = app.library_editors.documents[&doc_id]
        .session
        .snapshot()
        .objects
        .iter()
        .find_map(|(&id, primitive)| match primitive {
            pcbcraft_engine::authoring::Primitive::Pad { pad } if pad.number == "1" => Some((id, pad.clone())),
            _ => None,
        })
        .unwrap();
    pad.width_nm += 250_000;
    let doc_rev = app.library_editors.documents[&doc_id].session.revision();
    app.run_window_command(
        &ctx,
        "app.library_edit",
        &json!({
            "document": doc_id,
            "expected_revision": doc_rev,
            "action": Action::Replace { object: pad_obj, primitive: pcbcraft_engine::authoring::Primitive::Pad { pad } },
        }),
    )
    .unwrap();
    app.run(
        pcbcraft_engine::SET_SYMBOL_FIELDS,
        &json!({
            "symbol": symbol_id,
            "reference": "R42",
            "value": "10k",
            "expected_revision": app.session.revision(),
        }),
    );
    assert_eq!(app.session.project().unwrap().components().last().unwrap().reference(), "R42");

    let doc_rev = app.library_editors.documents[&doc_id].session.revision();
    app.run_window_command(&ctx, "app.library_apply_local_footprint", &json!({"document":doc_id,"expected_revision":doc_rev})).unwrap();
    assert_eq!(app.message.as_deref(), Some("Applied Project-only footprint variant to R42."));
    let assignments = app.session.project().unwrap().footprint_assignments();
    let applied = assignments.iter().find(|a| a["component"] == component).unwrap();
    assert!(applied["library"].as_str().unwrap().starts_with("project-"));
}

/// Applying a layout-forked footprint from a detached board window via live MCP or from another
/// window's Footprint Editor frame must restore the caller's bound host and panels while returning
/// the detached view to its board layout, leaving Home and focusing its viewport.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn apply_local_footprint_in_detached_window_preserves_caller_host_and_panels() {
    let mut app = PcbApp::default();
    let ctx = Context::default();
    app.run("project.new", &json!({"name":"Detached local footprint test","create_board":true}));
    app.run(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}));
    let component = app.session.project().unwrap().components().last().unwrap().id();
    app.run(
        pcbcraft_engine::ASSIGN_FOOTPRINT,
        &json!({
            "component": component,
            "library": "basic-components",
            "definition": "resistor-0603",
            "definition_revision": 4,
            "mapping": {"1": "1", "2": "2"},
            "expected_revision": app.session.revision(),
        }),
    );
    app.run(pcbcraft_engine::PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}));

    // Keep the main window on Schematic with distinctive panel state, and detach a board view.
    let main_host = app.views.main;
    let main_view = app.views.active.id();
    assert_eq!(app.views.active.workspace, crate::Workspace::Schematic);
    app.properties_open = true;
    app.ribbon_tab = 2;

    let detached_view = app.views.open_beside(main_view).unwrap();
    app.run_window_command(&ctx, "view.detach", &json!({"view":detached_view.0})).unwrap();
    let detached_host = app.views.owner(detached_view).unwrap();
    assert_ne!(detached_host, main_host);
    assert_eq!(app.views.host, main_host);

    app.run_window_command(&ctx, "view.set_workspace", &json!({"view":detached_view.0,"workspace":"board"})).unwrap();
    let detached_view = app.views.hosts[&detached_host].focused;
    let footprint_id = {
        let project = app.session.project().unwrap();
        let target = project.board_target().unwrap();
        project.board_view(target).unwrap().footprints().next().unwrap().id
    };
    app.run_window_command(&ctx, "view.select_footprints", &json!({"view":detached_view.0,"footprints":[footprint_id]})).unwrap();

    // Fork from the detached board view; main host remains bound and intact.
    app.run_window_command(&ctx, "app.library_fork_selected", &json!({"kind":"footprint","view":detached_view.0})).unwrap();
    assert_eq!(app.views.host, main_host);
    assert_eq!(app.views.active.id(), main_view);
    let doc_id = app.views.view(detached_view).unwrap().definition.unwrap();
    assert_eq!(app.library_editors.documents[&doc_id].local_target.as_ref().unwrap().return_view, detached_view);

    // Edit pad "1" width inside the forked footprint document.
    let (pad_obj, mut pad) = app.library_editors.documents[&doc_id]
        .session
        .snapshot()
        .objects
        .iter()
        .find_map(|(&id, primitive)| match primitive {
            pcbcraft_engine::authoring::Primitive::Pad { pad } if pad.number == "1" => Some((id, pad.clone())),
            _ => None,
        })
        .unwrap();
    let original_width = pad.width_nm;
    pad.width_nm += 400_000;
    let doc_rev = app.library_editors.documents[&doc_id].session.revision();
    app.run_window_command(
        &ctx,
        "app.library_edit",
        &json!({
            "document": doc_id,
            "expected_revision": doc_rev,
            "action": Action::Replace { object: pad_obj, primitive: pcbcraft_engine::authoring::Primitive::Pad { pad } },
        }),
    )
    .unwrap();

    // Home in the main window disables detached workspaces until Apply returns to Layout.
    app.run_window_command(&ctx, "app.set_home", &json!({"shown":true})).unwrap();
    assert!(app.home);
    // Apply via live MCP while main_host is bound (detached return_view lives in detached_host).
    let doc_rev = app.library_editors.documents[&doc_id].session.revision();
    ctx.set_embed_viewports(false);
    let mut apply_result = None;
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        ui.ctx().show_viewport_deferred(crate::editor_windows::viewport(detached_host), egui::ViewportBuilder::default(), |_, _| {});
        let ui_ctx = ui.ctx().clone();
        apply_result = Some(pcbcraft_mcp::live::call_editor(
            &mut crate::live_control::LiveEditor { app: &mut app, ctx: &ui_ctx },
            &json!({
                "method": "engine.execute",
                "params": {
                    "command": "app.library_apply_local_footprint",
                    "params": {"document": doc_id, "expected_revision": doc_rev},
                },
            }),
        ));
    });
    output.textures_delta.clear();
    apply_result.unwrap().unwrap();
    assert!(!app.home, "the focused detached Layout must be usable");

    // Main host, its active view, and its panels must remain intact without leaking detached_host.
    assert_eq!(app.views.host, main_host);
    assert_eq!(app.views.active.id(), main_view);
    assert_eq!(app.views.active.workspace, crate::Workspace::Schematic);
    assert!(app.properties_open);
    assert_eq!(app.ribbon_tab, 2);

    // Detached return_view returned to Board without a definition binding and received Focus.
    let returned = app.views.view(detached_view).unwrap();
    assert_eq!(returned.workspace, crate::Workspace::Board);
    assert!(returned.definition.is_none());
    assert!(returned.library.is_none());
    assert_eq!(app.views.hosts[&detached_host].focused, detached_view);
    assert!(
        output
            .viewport_output
            .get(&crate::editor_windows::viewport(detached_host))
            .is_some_and(|vp| vp.commands.contains(&egui::ViewportCommand::Focus)),
        "expected Focus viewport command for detached host"
    );
    assert!(!app.library_editors.documents.contains_key(&doc_id));
    let project = app.session.project().unwrap();
    let assignments = project.footprint_assignments();
    let applied = assignments.iter().find(|a| a["component"] == component).unwrap();
    assert!(applied["library"].as_str().unwrap().starts_with("project-"));
    let local_def = project.footprint_catalog().into_iter().find(|d| d.library == applied["library"] && d.id == applied["definition"]).unwrap();
    assert_eq!(local_def.pads.iter().find(|p| p.number == "1").unwrap().width_nm, original_width + 400_000);

    // Also verify applying from a different host's live Footprint Editor frame (main window showing
    // a draft forked from detached_view) keeps the rendering host bound throughout the frame.
    app.run("edit.undo", &json!({}));
    let footprint_id = {
        let project = app.session.project().unwrap();
        let target = project.board_target().unwrap();
        project.board_view(target).unwrap().footprints().next().unwrap().id
    };
    app.run_window_command(&ctx, "view.select_footprints", &json!({"view":detached_view.0,"footprints":[footprint_id]})).unwrap();
    app.run_window_command(&ctx, "app.library_fork_selected", &json!({"kind":"footprint","view":detached_view.0})).unwrap();
    let second_doc = app.views.view(detached_view).unwrap().definition.unwrap();
    app.place_library_document(&ctx, second_doc, pcbcraft_chrome::workspace::Placement::Here).unwrap();
    assert_eq!(app.views.active.id(), main_view);
    assert_eq!(app.views.active.definition, Some(second_doc));

    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    egui::Context::set_immediate_viewport_renderer(|ctx, mut viewport| {
        let mut input = egui::RawInput {
            viewport_id: viewport.ids.this,
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1100.0, 760.0))),
            time: Some(ctx.input(|i| i.time)),
            ..Default::default()
        };
        input.viewports.insert(viewport.ids.this, egui::ViewportInfo { parent: Some(egui::ViewportId::ROOT), ..Default::default() });
        let mut output = ctx.run_ui(input, |ui| (viewport.viewport_ui_cb)(ui));
        output.textures_delta.clear();
    });
    h.ctx.set_embed_viewports(false);
    h.run();
    h.get_by_role_and_label(egui::Role::Button, "Library").click();
    h.run();
    crate::tests::click(&mut h, "Apply to part instance");
    h.run();

    assert_eq!(h.state().views.host, main_host);
    assert_eq!(h.state().views.active.id(), main_view);
    assert!(h.state().views.active.definition.is_none());
    assert!(h.state().properties_open);
    assert_eq!(h.state().ribbon_tab, 2);
    let returned = h.state().views.view(detached_view).unwrap();
    assert_eq!(returned.workspace, crate::Workspace::Board);
    assert!(returned.definition.is_none());
    assert!(!h.state().library_editors.documents.contains_key(&second_doc));
}

/// Returning to a layout view that switched to Schematic while the footprint draft was open
/// must switch back through `EditorView::switch`, restoring the parked board camera and
/// preserving board view state such as hidden layers instead of triggering a binding reset.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn apply_local_footprint_restores_board_camera_and_hidden_layers_after_schematic_switch() {
    let mut app = PcbApp::default();
    let ctx = Context::default();
    app.run("project.new", &json!({"name":"Schematic switch return test","create_board":true}));
    app.run(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}));
    let component = app.session.project().unwrap().components().last().unwrap().id();
    app.run(
        pcbcraft_engine::ASSIGN_FOOTPRINT,
        &json!({
            "component": component,
            "library": "basic-components",
            "definition": "resistor-0603",
            "definition_revision": 4,
            "mapping": {"1": "1", "2": "2"},
            "expected_revision": app.session.revision(),
        }),
    );
    app.run(pcbcraft_engine::PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}));

    let return_view = app.views.active.id();
    app.run_window_command(&ctx, "view.set_workspace", &json!({"view":return_view.0,"workspace":"board"})).unwrap();
    let return_view = app.views.active.id();
    let hidden_layer = crate::editor_view::RATSNEST_KEY.to_owned();
    let board_center = pcbcraft_engine::schematic::Point { x_nm: 10_000_000, y_nm: -5_000_000 };
    let board_zoom = 2.5_f32;
    app.views.active.board.hidden_layers.insert(hidden_layer.clone());
    app.views.active.camera.set_zoom(board_zoom);
    app.views.active.camera.center_on(board_center);
    let saved_center = app.views.active.camera.center();
    let saved_zoom = app.views.active.camera.zoom();
    assert!((saved_center.x_nm - board_center.x_nm).abs() <= 100);
    assert!((saved_center.y_nm - board_center.y_nm).abs() <= 100);

    let footprint_id = {
        let project = app.session.project().unwrap();
        let target = project.board_target().unwrap();
        project.board_view(target).unwrap().footprints().next().unwrap().id
    };
    app.run_window_command(&ctx, "view.select_footprints", &json!({"view":return_view.0,"footprints":[footprint_id]})).unwrap();
    app.run_window_command(&ctx, "app.library_fork_selected", &json!({"kind":"footprint","view":return_view.0})).unwrap();
    let doc_id = app.views.view(return_view).unwrap().definition.unwrap();

    // Switch the return view itself to Schematic with a distinct camera while the forked draft stays open.
    app.views.switch_workspace(return_view, crate::Workspace::Schematic, &app.session);
    {
        let switched = app.views.view_mut(return_view).unwrap();
        assert_eq!(switched.workspace, crate::Workspace::Schematic);
        assert!(!switched.auxiliary());
        switched.camera.set_zoom(0.5);
        switched.camera.center_on(pcbcraft_engine::schematic::Point { x_nm: -40_000_000, y_nm: 30_000_000 });
        assert_ne!(switched.camera.center(), saved_center);
        assert_ne!(switched.camera.zoom().to_bits(), saved_zoom.to_bits());
    }

    let doc_rev = app.library_editors.documents[&doc_id].session.revision();
    app.run_window_command(&ctx, "app.library_apply_local_footprint", &json!({"document":doc_id,"expected_revision":doc_rev})).unwrap();

    assert_eq!(app.views.active.id(), return_view);
    let returned = app.views.view(return_view).unwrap();
    assert_eq!(returned.workspace, crate::Workspace::Board);
    assert!(!returned.auxiliary());
    assert!(returned.board.hidden_layers.contains(&hidden_layer));
    assert_eq!(returned.camera.center(), saved_center);
    assert_eq!(returned.camera.zoom().to_bits(), saved_zoom.to_bits());
}

/// Returning to a layout view that opened an auxiliary overlay (Manufacturing or 3D Render) or
/// Home while the footprint draft was open must clear those overlays through `EditorView::switch`
/// and show the board layout again without losing board layer visibility.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn apply_local_footprint_clears_auxiliary_overlays_on_return_view() {
    let mut app = PcbApp::default();
    let ctx = Context::default();
    app.run("project.new", &json!({"name":"Auxiliary overlay return test","create_board":true}));
    app.run(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}));
    let component = app.session.project().unwrap().components().last().unwrap().id();
    app.run(
        pcbcraft_engine::ASSIGN_FOOTPRINT,
        &json!({
            "component": component,
            "library": "basic-components",
            "definition": "resistor-0603",
            "definition_revision": 4,
            "mapping": {"1": "1", "2": "2"},
            "expected_revision": app.session.revision(),
        }),
    );
    app.run(pcbcraft_engine::PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}));

    let return_view = app.views.active.id();
    app.run_window_command(&ctx, "view.set_workspace", &json!({"view":return_view.0,"workspace":"board"})).unwrap();
    let return_view = app.views.active.id();
    let hidden_layer = crate::editor_view::RATSNEST_KEY.to_owned();
    app.views.active.board.hidden_layers.insert(hidden_layer.clone());

    let footprint_id = {
        let project = app.session.project().unwrap();
        let target = project.board_target().unwrap();
        project.board_view(target).unwrap().footprints().next().unwrap().id
    };
    app.run_window_command(&ctx, "view.select_footprints", &json!({"view":return_view.0,"footprints":[footprint_id]})).unwrap();
    app.run_window_command(&ctx, "app.library_fork_selected", &json!({"kind":"footprint","view":return_view.0})).unwrap();
    let doc_id = app.views.view(return_view).unwrap().definition.unwrap();

    // Open Manufacturing overlay and Home on the return view before applying the local variant.
    app.place_manufacturing(&ctx, pcbcraft_chrome::workspace::Placement::Here).unwrap();
    assert!(app.views.active.manufacturing.is_some());
    assert!(app.views.active.auxiliary());
    app.home = true;

    let doc_rev = app.library_editors.documents[&doc_id].session.revision();
    app.run_window_command(&ctx, "app.library_apply_local_footprint", &json!({"document":doc_id,"expected_revision":doc_rev})).unwrap();

    let returned = app.views.view(return_view).unwrap();
    assert_eq!(returned.workspace, crate::Workspace::Board);
    assert!(returned.manufacturing.is_none());
    assert!(returned.render.is_none());
    assert!(returned.library.is_none());
    assert!(returned.definition.is_none());
    assert!(!returned.auxiliary());
    assert!(!app.home);
    assert!(returned.board.hidden_layers.contains(&hidden_layer));

    #[cfg(not(target_arch = "wasm32"))]
    {
        app.run("edit.undo", &json!({}));
        let footprint_id = {
            let project = app.session.project().unwrap();
            let target = project.board_target().unwrap();
            project.board_view(target).unwrap().footprints().next().unwrap().id
        };
        app.run_window_command(&ctx, "view.select_footprints", &json!({"view":return_view.0,"footprints":[footprint_id]})).unwrap();
        app.run_window_command(&ctx, "app.library_fork_selected", &json!({"kind":"footprint","view":return_view.0})).unwrap();
        let second_doc = app.views.view(return_view).unwrap().definition.unwrap();

        app.place_render(&ctx, pcbcraft_chrome::workspace::Placement::Here).unwrap();
        assert!(app.views.active.render.is_some());
        assert!(app.views.active.auxiliary());

        let doc_rev = app.library_editors.documents[&second_doc].session.revision();
        app.run_window_command(&ctx, "app.library_apply_local_footprint", &json!({"document":second_doc,"expected_revision":doc_rev})).unwrap();

        let returned = app.views.view(return_view).unwrap();
        assert_eq!(returned.workspace, crate::Workspace::Board);
        assert!(returned.render.is_none());
        assert!(returned.manufacturing.is_none());
        assert!(returned.library.is_none());
        assert!(returned.definition.is_none());
        assert!(!returned.auxiliary());
        assert!(returned.board.hidden_layers.contains(&hidden_layer));
    }
}

/// Fork two independently addressed drafts of the same placed resistor, leaving the second active.
#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::unwrap_used)]
fn two_local_footprint_drafts() -> (PcbApp, Context, u64, u64) {
    let mut app = PcbApp::default();
    let ctx = Context::default();
    app.run("project.new", &json!({"name":"Local footprint drafts","create_board":true}));
    app.run(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}));
    let component = app.session.project().unwrap().components().last().unwrap().id();
    app.run(
        pcbcraft_engine::ASSIGN_FOOTPRINT,
        &json!({
            "component": component,
            "library": "basic-components",
            "definition": "resistor-0603",
            "definition_revision": 4,
            "mapping": {"1": "1", "2": "2"},
            "expected_revision": app.session.revision(),
        }),
    );
    app.run(pcbcraft_engine::PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}));

    let board_view = app.views.active.id();
    app.run_window_command(&ctx, "view.set_workspace", &json!({"view":board_view.0,"workspace":"board"})).unwrap();
    let board_view = app.views.active.id();
    let footprint_id = {
        let project = app.session.project().unwrap();
        let target = project.board_target().unwrap();
        project.board_view(target).unwrap().footprints().next().unwrap().id
    };

    // Fork two copies of footprint A for the same part instance.
    app.run_window_command(&ctx, "view.select_footprints", &json!({"view":board_view.0,"footprints":[footprint_id]})).unwrap();
    app.run_window_command(&ctx, "app.library_fork_selected", &json!({"kind":"footprint","view":board_view.0})).unwrap();
    let first_doc = app.library_editors.active.unwrap();
    app.run_window_command(&ctx, "app.library_focus", &json!({})).unwrap();
    app.run_window_command(&ctx, "view.select_footprints", &json!({"view":board_view.0,"footprints":[footprint_id]})).unwrap();
    app.run_window_command(&ctx, "app.library_fork_selected", &json!({"kind":"footprint","view":board_view.0})).unwrap();
    let second_doc = app.library_editors.active.unwrap();
    assert_ne!(first_doc, second_doc);
    (app, ctx, first_doc, second_doc)
}

/// An accepted baseline retains the old placement until Update PCB, not its deleted component.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn local_footprint_requires_a_live_component_before_and_after_fork() {
    let (mut app, ctx, _, id) = two_local_footprint_drafts();
    let view = app.library_editors.documents[&id].local_target.as_ref().unwrap().return_view;
    let symbol = app.session.project().unwrap().symbols().last().unwrap().id();
    app.session.apply(pcbcraft_engine::INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":app.session.revision()})).unwrap();
    assert!(app.can_apply_local_footprint(id));
    app.session.apply(pcbcraft_engine::DELETE_SYMBOL, &json!({"symbol":symbol,"expected_revision":app.session.revision()})).unwrap();
    assert!(!app.can_apply_local_footprint(id));
    let footprint = app.session.project().unwrap().boards().next().unwrap().footprints().next().unwrap().id;
    app.run_window_command(&ctx, "app.library_focus", &json!({})).unwrap();
    app.run_window_command(&ctx, "view.select_footprints", &json!({"view":view.0,"footprints":[footprint]})).unwrap();
    app.run_window_command(&ctx, "app.library_fork_selected", &json!({"kind":"footprint","view":view.0})).unwrap();
    let copy = app.library_editors.active.unwrap();
    assert!(app.library_editors.documents[&copy].local_target.is_none());
    assert!(!app.can_apply_local_footprint(copy));
}

/// A reopened snapshot has the same persistent IDs but is not the opening that authorized the draft.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn local_footprint_rejects_another_opening_of_the_same_project() {
    let (mut app, ctx, _, id) = two_local_footprint_drafts();
    assert!(app.can_apply_local_footprint(id));
    let before = app.session.snapshot().unwrap();
    app.session.open_snapshot(before.clone());
    assert!(!app.can_apply_local_footprint(id));
    let revision = app.library_editors.documents[&id].session.revision();
    let error = app.apply_local_footprint_document(&ctx, id, Some(revision)).unwrap_err();
    assert!(error.contains("reopened"), "{error}");
    assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
    assert!(app.library_editors.documents.contains_key(&id));
}

/// Moving a connected pad leaves the draft open until the displayed loss is approved.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn local_footprint_loose_ends_require_confirmation() {
    check_local_footprint_review(false);
    check_local_footprint_review(true);
}

/// Exercise a cap and an interior contact separately through live and interactive Apply.
#[cfg(not(target_arch = "wasm32"))]
fn check_local_footprint_review(shaft: bool) {
    let (mut app, ctx, _, id) = two_local_footprint_drafts();
    let (object, mut pad) = app.library_editors.documents[&id]
        .session
        .snapshot()
        .objects
        .iter()
        .find_map(|(&id, primitive)| match primitive {
            pcbcraft_engine::authoring::Primitive::Pad { pad } if pad.number == "1" => Some((id, pad.clone())),
            _ => None,
        })
        .unwrap();
    app.session
        .apply(
            pcbcraft_engine::INITIALIZE_BOARD_SETUP,
            &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":app.session.revision()}),
        )
        .unwrap();
    let top = app.session.project().unwrap().boards().next().unwrap().layers().into_iter().find(|layer| layer.name == "Top").unwrap().id;
    let mut start = pad.center;
    let mut end = pad.center;
    if shaft {
        start.x_nm -= 3_000_000;
        end.x_nm += 3_000_000;
    } else {
        end.y_nm -= 3_000_000;
    }
    app.session
        .apply(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":100_000,"points":[start,end],"expected_revision":app.session.revision()}))
        .unwrap();
    pad.center.y_nm += 3_000_000;
    let revision = app.library_editors.documents[&id].session.revision();
    app.library_editors.edit(id, revision, Action::Replace { object, primitive: pcbcraft_engine::authoring::Primitive::Pad { pad } }).unwrap();
    let before = app.session.snapshot().unwrap();
    let revision = app.library_editors.documents[&id].session.revision();
    let error = pcbcraft_mcp::live::call_editor(
        &mut crate::live_control::LiveEditor { app: &mut app, ctx: &ctx },
        &json!({"method":"engine.execute","params":{
            "command":"app.library_apply_local_footprint","inspect":false,"params":{"document":id,"expected_revision":revision}
        }}),
    )
    .unwrap_err();
    assert!(format!("{error:?}").contains("Review loose ends"), "{error:?}");
    assert!(matches!(app.dialog, Dialog::None));
    assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
    for confirm in [false, true] {
        app.apply_local_footprint_document(&ctx, id, None).unwrap();
        let Dialog::LocalFootprint(review) = std::mem::take(&mut app.dialog) else { panic!("missing loose-end review") };
        assert_eq!(review.rows.len(), 1);
        assert!(review.rows[0].contains(if shaft { "Pad 1: track_shaft" } else { "Pad 1: track_start" }));
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
        assert!(app.library_editors.documents.contains_key(&id));
        if confirm {
            app.review_local_footprint(&ctx, id, Some(review.draft_revision), Some(&review)).unwrap();
        }
    }
    assert!(!app.library_editors.documents.contains_key(&id));
    assert!(!Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
}

/// Local Apply must leave an uncertain external publication verifiable. Only the other draft can
/// commit, close and report its engine call to the desktop recovery timer.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn apply_local_footprint_preserves_unconfirmed_publication_and_times_only_the_commit() {
    use pcbcraft_engine::authoring::publishing as engine;

    let (mut app, ctx, other, id) = two_local_footprint_drafts();
    let draft = app.library_editors.documents[&id].session.snapshot();
    let revision = app.library_editors.documents[&id].session.revision();
    let manifest = engine::new_library("workshop", "Workshop", "MIT OR Apache-2.0").unwrap();
    let prepared = engine::prepare(draft.clone(), &manifest, 0, None, false).unwrap();
    assert!(app.can_apply_local_footprint(id));
    app.library_editors.publisher.recovery = Some(publishing::Request {
        document: id,
        source: "workshop-source".into(),
        path: "workshop".into(),
        generation: app.session.libraries().generation(),
        prepared: publishing::Capture::Drawing(prepared),
    });
    let captured = app.library_editors.publisher.inspect();
    assert!(!app.can_apply_local_footprint(id));
    assert!(app.can_apply_local_footprint(other));

    // Consume setup timings before checking the two commands, without waiting for a long edit.
    app.autosave_tick(&ctx, std::time::Duration::ZERO);
    let before = app.session.snapshot().unwrap();
    let project_revision = app.session.revision();
    let error = pcbcraft_mcp::live::call_editor(
        &mut crate::live_control::LiveEditor { app: &mut app, ctx: &ctx },
        &json!({"method":"engine.execute","params":{
            "command":"app.library_apply_local_footprint","params":{"document":id,"expected_revision":revision}
        }}),
    )
    .unwrap_err();
    assert!(error.message().contains("verify the captured publication"), "{error}");
    assert_eq!(app.session.revision(), project_revision);
    assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
    assert!(Arc::ptr_eq(&draft, &app.library_editors.documents[&id].session.snapshot()));
    assert_eq!(app.library_editors.publisher.inspect(), captured);
    assert!(app.autosave.pending_command_duration().is_zero());

    let other_revision = app.library_editors.documents[&other].session.revision();
    app.run_window_command(&ctx, "app.library_apply_local_footprint", &json!({"document":other,"expected_revision":other_revision})).unwrap();
    assert_eq!(app.session.revision(), project_revision + 1);
    assert!(!app.autosave.pending_command_duration().is_zero());
    assert!(!app.library_editors.documents.contains_key(&other));
    assert!(Arc::ptr_eq(&draft, &app.library_editors.documents[&id].session.snapshot()));
    assert_eq!(app.library_editors.publisher.inspect(), captured);
}

/// A draft forked from footprint A must be rejected without closing it if the part instance's
/// source footprint has since been replaced by variant B, while still allowing reference renames
/// and unrelated project edits when footprint A is still active.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn preview_and_apply_local_footprint_reject_stale_draft_when_source_footprint_changes() {
    let (mut app, ctx, first_doc, second_doc) = two_local_footprint_drafts();
    let (component, symbol_id) = {
        let project = app.session.project().unwrap();
        (project.components().last().unwrap().id(), project.symbols().last().unwrap().id())
    };

    // Give each draft a distinct pad 1 width while keeping the same pad numbers.
    let widen_pad = |app: &mut PcbApp, doc_id: u64, delta_nm: i64| -> i64 {
        let (pad_obj, mut pad) = app.library_editors.documents[&doc_id]
            .session
            .snapshot()
            .objects
            .iter()
            .find_map(|(&id, primitive)| match primitive {
                pcbcraft_engine::authoring::Primitive::Pad { pad } if pad.number == "1" => Some((id, pad.clone())),
                _ => None,
            })
            .unwrap();
        pad.width_nm += delta_nm;
        let next_width = pad.width_nm;
        let doc_rev = app.library_editors.documents[&doc_id].session.revision();
        app.run_window_command(
            &ctx,
            "app.library_edit",
            &json!({
                "document": doc_id,
                "expected_revision": doc_rev,
                "action": Action::Replace { object: pad_obj, primitive: pcbcraft_engine::authoring::Primitive::Pad { pad } },
            }),
        )
        .unwrap();
        next_width
    };
    let width_b = widen_pad(&mut app, first_doc, 200_000);
    let width_c = widen_pad(&mut app, second_doc, 500_000);

    // Apply the first copy -> creates variant B and closes first_doc.
    let first_rev = app.library_editors.documents[&first_doc].session.revision();
    app.run_window_command(&ctx, "app.library_apply_local_footprint", &json!({"document":first_doc,"expected_revision":first_rev})).unwrap();
    assert!(!app.library_editors.documents.contains_key(&first_doc));
    let rev_after_b = app.session.revision();
    let assignment_b = app.session.project().unwrap().footprint_assignments().into_iter().find(|a| a["component"] == component).unwrap();

    // The same Edit copy envelope must be rejected by both engine commands at B's current revision.
    let second_rev = app.library_editors.documents[&second_doc].session.revision();
    let draft = app.library_editors.documents[&second_doc].session.snapshot();
    let params = json!({"part_instance":component,"item":draft.as_ref(),"expected_revision":rev_after_b});
    let before = app.session.snapshot().unwrap();
    for command in ["library.preview_local_footprint", "library.apply_local_footprint"] {
        let error = app.session.execute(command, &params).unwrap_err();
        assert!(error.to_string().contains("stale"), "{command}: {error}");
        assert_eq!(app.session.revision(), rev_after_b);
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
        assert!(Arc::ptr_eq(&draft, &app.library_editors.documents[&second_doc].session.snapshot()));
    }

    // Applying through the editor must also leave the second draft open.
    let err = app
        .run_window_command(&ctx, "app.library_apply_local_footprint", &json!({"document":second_doc,"expected_revision":second_rev}))
        .unwrap_err();
    assert!(err.contains("stale"), "expected stale-draft error, got: {err}");
    assert!(app.library_editors.documents.contains_key(&second_doc), "stale draft must stay open");
    assert_eq!(app.session.revision(), rev_after_b);
    let project = app.session.project().unwrap();
    let still_b = project.footprint_assignments().into_iter().find(|a| a["component"] == component).unwrap();
    assert_eq!(still_b["library"], assignment_b["library"]);
    assert_eq!(still_b["definition"], assignment_b["definition"]);
    let def_b = project.footprint_catalog().into_iter().find(|d| d.library == still_b["library"] && d.id == still_b["definition"]).unwrap();
    assert_eq!(def_b.pads.iter().find(|p| p.number == "1").unwrap().width_nm, width_b);

    // Undoing variant B restores footprint A; renaming R1 -> R99 and placing an unrelated resistor
    // still lets second_doc apply cleanly because footprint A is active again.
    app.run("edit.undo", &json!({}));
    app.run(
        pcbcraft_engine::SET_SYMBOL_FIELDS,
        &json!({"symbol":symbol_id,"reference":"R99","value":"10k","expected_revision":app.session.revision()}),
    );
    app.run(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":20_000_000,"y_nm":0,"expected_revision":app.session.revision()}));
    let params = json!({"part_instance":component,"item":draft.as_ref(),"expected_revision":app.session.revision()});
    let preview = app.session.execute("library.preview_local_footprint", &params).unwrap();
    assert_eq!(preview["reference"], "R99");
    assert_eq!(preview["applied"], false);
    let second_rev = app.library_editors.documents[&second_doc].session.revision();
    app.run_window_command(&ctx, "app.library_apply_local_footprint", &json!({"document":second_doc,"expected_revision":second_rev})).unwrap();
    assert_eq!(app.message.as_deref(), Some("Applied Project-only footprint variant to R99."));
    assert!(!app.library_editors.documents.contains_key(&second_doc));
    let project = app.session.project().unwrap();
    let applied_c = project.footprint_assignments().into_iter().find(|a| a["component"] == component).unwrap();
    let def_c = project.footprint_catalog().into_iter().find(|d| d.library == applied_c["library"] && d.id == applied_c["definition"]).unwrap();
    assert_eq!(def_c.pads.iter().find(|p| p.number == "1").unwrap().width_nm, width_c);
}

/// Applying a forked footprint draft after its original split Layout pane has been closed must
/// still return to Layout in a surviving pane (preferring a surviving Layout pane and its camera
/// when one exists, or switching the surviving Schematic pane to Layout otherwise).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn apply_local_footprint_returns_to_layout_after_original_pane_closes() {
    let mut app = PcbApp::default();
    let ctx = Context::default();
    app.run("project.new", &json!({"name":"Closed return pane test","create_board":true}));
    app.run(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}));
    let component = app.session.project().unwrap().components().last().unwrap().id();
    app.run(
        pcbcraft_engine::ASSIGN_FOOTPRINT,
        &json!({
            "component": component,
            "library": "basic-components",
            "definition": "resistor-0603",
            "definition_revision": 4,
            "mapping": {"1": "1", "2": "2"},
            "expected_revision": app.session.revision(),
        }),
    );
    app.run(pcbcraft_engine::PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}));

    // Keep main_view on Schematic, open a split Layout pane, fork from it, then close the split pane.
    let main_view = app.views.active.id();
    assert_eq!(app.views.active.workspace, crate::Workspace::Schematic);
    let split_view = app.views.open_beside(main_view).unwrap();
    app.run_window_command(&ctx, "view.set_workspace", &json!({"view":split_view.0,"workspace":"board"})).unwrap();
    let split_view = app.views.hosts[&app.views.main].focused;
    let footprint_id = {
        let project = app.session.project().unwrap();
        let target = project.board_target().unwrap();
        project.board_view(target).unwrap().footprints().next().unwrap().id
    };
    app.run_window_command(&ctx, "view.select_footprints", &json!({"view":split_view.0,"footprints":[footprint_id]})).unwrap();
    app.run_window_command(&ctx, "app.library_fork_selected", &json!({"kind":"footprint","view":split_view.0})).unwrap();
    let doc_id = app.views.view(split_view).unwrap().definition.unwrap();
    assert_eq!(app.library_editors.documents[&doc_id].local_target.as_ref().unwrap().return_view, split_view);

    app.views.close_view(split_view);
    app.sync_library_bindings();
    assert!(app.views.owner(split_view).is_none());
    assert!(app.library_editors.documents.contains_key(&doc_id));
    assert_eq!(app.views.active.id(), main_view);
    assert_eq!(app.views.active.workspace, crate::Workspace::Schematic);

    let doc_rev = app.library_editors.documents[&doc_id].session.revision();
    app.run_window_command(&ctx, "app.library_apply_local_footprint", &json!({"document":doc_id,"expected_revision":doc_rev})).unwrap();
    assert!(!app.library_editors.documents.contains_key(&doc_id));
    assert_eq!(app.views.active.id(), main_view);
    assert_eq!(app.views.active.workspace, crate::Workspace::Board);
    assert!(!app.views.active.auxiliary());

    // When another surviving Layout pane exists beside a Schematic pane, closing the forked pane
    // returns to that surviving Layout pane and preserves its camera without switching Schematic.
    app.run("edit.undo", &json!({}));
    app.views.switch_workspace(main_view, crate::Workspace::Schematic, &app.session);
    let survivor_board = app.views.open_beside(main_view).unwrap();
    app.run_window_command(&ctx, "view.set_workspace", &json!({"view":survivor_board.0,"workspace":"board"})).unwrap();
    let survivor_board = app.views.hosts[&app.views.main].focused;
    let board_center = pcbcraft_engine::schematic::Point { x_nm: 12_000_000, y_nm: -4_000_000 };
    app.views.view_mut(survivor_board).unwrap().camera.set_zoom(2.0);
    app.views.view_mut(survivor_board).unwrap().camera.center_on(board_center);
    let saved_center = app.views.view(survivor_board).unwrap().camera.center();
    let saved_zoom = app.views.view(survivor_board).unwrap().camera.zoom();

    let forked_pane = app.views.open_beside(survivor_board).unwrap();
    let footprint_id = {
        let project = app.session.project().unwrap();
        let target = project.board_target().unwrap();
        project.board_view(target).unwrap().footprints().next().unwrap().id
    };
    app.run_window_command(&ctx, "view.select_footprints", &json!({"view":forked_pane.0,"footprints":[footprint_id]})).unwrap();
    app.run_window_command(&ctx, "app.library_fork_selected", &json!({"kind":"footprint","view":forked_pane.0})).unwrap();
    let second_doc = app.views.view(forked_pane).unwrap().definition.unwrap();

    app.views.close_view(forked_pane);
    app.sync_library_bindings();
    assert!(app.views.owner(forked_pane).is_none());

    let doc_rev = app.library_editors.documents[&second_doc].session.revision();
    app.run_window_command(&ctx, "app.library_apply_local_footprint", &json!({"document":second_doc,"expected_revision":doc_rev})).unwrap();
    assert_eq!(app.views.active.id(), survivor_board);
    assert_eq!(app.views.active.workspace, crate::Workspace::Board);
    assert_eq!(app.views.active.camera.center(), saved_center);
    assert_eq!(app.views.active.camera.zoom().to_bits(), saved_zoom.to_bits());
    assert_eq!(app.views.view(main_view).unwrap().workspace, crate::Workspace::Schematic);
}

/// Place two resistors sharing one symbol and return the app, the context and their symbol and
/// part instance IDs in placement order.
#[cfg(not(target_arch = "wasm32"))]
fn two_shared_symbols(create_board: bool) -> (PcbApp, Context, Vec<(String, String)>) {
    let mut app = PcbApp::default();
    let ctx = Context::default();
    app.run("project.new", &json!({"name":"Project-only symbol test","create_board":create_board}));
    for x_nm in [0, 20_000_000] {
        app.run(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":x_nm,"y_nm":0,"expected_revision":app.session.revision()}));
    }
    let symbols: Vec<_> = app.session.project().unwrap().symbols().iter().map(|s| (s.id(), s.component_id())).collect();
    assert_eq!(symbols.len(), 2);
    (app, ctx, symbols)
}

/// Rename pin 1 of a symbol draft through the window command, as the Symbol Editor does.
#[cfg(not(target_arch = "wasm32"))]
fn rename_draft_pin(app: &mut PcbApp, ctx: &Context, doc_id: u64) {
    let (pin_obj, mut edited_pin) = app.library_editors.documents[&doc_id]
        .session
        .snapshot()
        .objects
        .iter()
        .find_map(|(&id, primitive)| match primitive {
            pcbcraft_engine::authoring::Primitive::Pin { number, .. } if number == "1" => Some((id, primitive.clone())),
            _ => None,
        })
        .unwrap();
    if let pcbcraft_engine::authoring::Primitive::Pin { name, .. } = &mut edited_pin {
        *name = Some("IN".into());
    }
    let doc_rev = app.library_editors.documents[&doc_id].session.revision();
    app.run_window_command(
        ctx,
        "app.library_edit",
        &json!({
            "document": doc_id,
            "expected_revision": doc_rev,
            "action": Action::Replace { object: pin_obj, primitive: edited_pin },
        }),
    )
    .unwrap();
}

/// Edit Symbol in This Project… on one placed symbol forks it in the Symbol Editor, remembers its
/// part instance, and applies the edited Project-only variant in one undoable step with origin and
/// revision recorded. It returns to the schematic and leaves the sibling instance and the library
/// symbol unchanged. An independent Edit copy has no target and cannot be applied.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn fork_and_apply_local_symbol_returns_to_schematic_and_preserves_siblings() {
    let (mut app, ctx, symbols) = two_shared_symbols(false);
    app.select(pcbcraft_engine::selection::Selection::one_symbol(symbols[0].0.clone()));
    let view = app.views.active.id();
    let project_rev_before = app.session.revision();

    app.run_window_command(&ctx, "app.library_fork_selected", &json!({"kind":"symbol","view":view.0})).unwrap();
    let doc_id = app.library_editors.active.unwrap();
    let target = app.library_editors.documents[&doc_id].local_target.clone().unwrap();
    assert_eq!(target.instances, vec![symbols[0].1.clone()]);
    assert_eq!(target.reference, "R1");
    assert_eq!(app.session.revision(), project_rev_before, "forking does not edit the project");
    rename_draft_pin(&mut app, &ctx, doc_id);

    // An independent Edit copy of the draft clears its target, so publishing stays separate.
    app.run_window_command(&ctx, "app.library_copy", &json!({"document":doc_id})).unwrap();
    let copy_id = app.library_editors.active.unwrap();
    assert_ne!(copy_id, doc_id);
    assert!(app.library_editors.documents[&copy_id].local_target.is_none());
    let copy_err = app.run_window_command(&ctx, "app.library_apply_local_symbol", &json!({"document":copy_id,"expected_revision":0})).unwrap_err();
    assert!(copy_err.contains("Edit Symbol in This Project"), "{copy_err}");
    app.run_window_command(&ctx, "app.library_close", &json!({"document":copy_id,"discard":true})).unwrap();

    // The footprint command refuses a symbol document.
    let doc_rev = app.library_editors.documents[&doc_id].session.revision();
    assert!(app.run_window_command(&ctx, "app.library_apply_local_footprint", &json!({"document":doc_id,"expected_revision":doc_rev})).is_err());

    app.run_window_command(&ctx, "app.library_apply_local_symbol", &json!({"document":doc_id,"expected_revision":doc_rev})).unwrap();
    assert_eq!(app.session.revision(), project_rev_before + 1);
    assert_eq!(app.views.active.workspace, crate::Workspace::Schematic);
    assert!(app.views.active.definition.is_none());
    assert!(!app.library_editors.documents.contains_key(&doc_id));
    assert_eq!(app.message.as_deref(), Some("Applied Project-only symbol variant to R1."));

    let project = app.session.project().unwrap();
    let first = project.symbols().iter().find(|s| s.component_id() == symbols[0].1).unwrap();
    let second = project.symbols().iter().find(|s| s.component_id() == symbols[1].1).unwrap();
    assert!(first.definition.library.starts_with("project-"));
    assert_eq!(first.definition.revision(), 1);
    assert_eq!(
        first.definition.provenance.as_ref().and_then(|p| p.origin.as_ref()),
        Some(&pcbcraft_engine::library::parts::Reference { library: "basic-components".into(), id: "resistor".into(), revision: 3 })
    );
    assert_eq!(first.definition.pins().iter().find(|pin| pin.number == "1").unwrap().name.as_deref(), Some("IN"));
    assert_eq!(second.definition.library, "basic-components");
    assert_eq!(second.definition.id, "resistor");
    assert_eq!(second.definition.revision(), 3);

    // One project Undo restores the original symbol, and Redo the variant.
    app.run("edit.undo", &json!({}));
    let restored = app.session.project().unwrap().symbols().iter().find(|s| s.component_id() == symbols[0].1).unwrap().definition.clone();
    assert_eq!((restored.library.as_str(), restored.id.as_str(), restored.revision()), ("basic-components", "resistor", 3));
    app.run("edit.redo", &json!({}));
    let redone = app.session.project().unwrap().symbols().iter().find(|s| s.component_id() == symbols[0].1).unwrap().definition.clone();
    assert!(redone.library.starts_with("project-"));
}

/// Selecting both placed symbols that share one symbol forks a single draft whose Apply gives both
/// part instances the same Project-only symbol in one undo step.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn edit_symbol_in_project_applies_to_every_selected_instance() {
    let (mut app, ctx, symbols) = two_shared_symbols(false);
    app.select(pcbcraft_engine::selection::Selection {
        symbols: symbols.iter().map(|(symbol, _)| symbol.clone()).collect(),
        ..pcbcraft_engine::selection::Selection::default()
    });
    let view = app.views.active.id();
    let revision = app.session.revision();
    app.run_window_command(&ctx, "app.library_fork_selected", &json!({"kind":"symbol","view":view.0})).unwrap();
    let doc_id = app.library_editors.active.unwrap();
    let target = app.library_editors.documents[&doc_id].local_target.clone().unwrap();
    assert_eq!(target.instances, symbols.iter().map(|(_, part)| part.clone()).collect::<Vec<_>>());
    rename_draft_pin(&mut app, &ctx, doc_id);
    let doc_rev = app.library_editors.documents[&doc_id].session.revision();
    app.run_window_command(&ctx, "app.library_apply_local_symbol", &json!({"document":doc_id,"expected_revision":doc_rev})).unwrap();
    assert_eq!(app.session.revision(), revision + 1);
    assert_eq!(app.message.as_deref(), Some("Applied Project-only symbol variant to R1, R2."));
    let project = app.session.project().unwrap();
    let placed = project.symbols();
    assert!(placed[0].definition.library.starts_with("project-"));
    assert_eq!(placed[0].definition, placed[1].definition);
    app.run("edit.undo", &json!({}));
    assert!(app.session.project().unwrap().symbols().iter().all(|s| s.definition.library == "basic-components"));
}

/// Right-clicking a placed symbol (even from a read-only library) offers "Edit Symbol in This
/// Project…". Selecting symbols that share one definition keeps it enabled, while mixed symbol
/// definitions disable it. Closing the forked draft without applying cancels cleanly with no
/// project edit.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn schematic_context_menu_offers_edit_symbol_in_project_and_cancel_leaves_project_unchanged() {
    let (mut app, _ctx, symbols) = two_shared_symbols(false);
    app.run(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"capacitor","x_nm":40_000_000,"y_nm":0,"expected_revision":app.session.revision()}));
    let capacitor = app.session.project().unwrap().symbols().last().unwrap().id();
    let before = app.session.snapshot().unwrap();
    let rev_before = app.session.revision();
    app.automation.observing = true;
    let mut h = Harness::builder().with_size(egui::vec2(1600.0, 900.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let at = |h: &Harness<'_, PcbApp>, id: &str| {
        let view = &h.state().views.active;
        let project = view.snapshot(&h.state().session).unwrap();
        view.camera.screen(project.symbol(id).unwrap().position, h.get_by_label("Schematic canvas").rect())
    };
    let right_click = |h: &mut Harness<'_, PcbApp>, pos: egui::Pos2| {
        h.hover_at(pos);
        h.run();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: egui::Modifiers::NONE });
            h.run();
        }
    };
    let menu_enabled = |h: &mut Harness<'_, PcbApp>, suffix: &str| -> Option<bool> {
        let ctx = h.ctx.clone();
        let handles = h.state_mut().automation_command(&ctx, "ui.handles", &json!({"window":0})).unwrap();
        let found = handles["handles"].as_array().unwrap().iter().find(|item| item["name"].as_str().unwrap().ends_with(suffix))?;
        found["enabled"].as_bool()
    };

    // Mixed definitions disable "Edit Symbol in This Project…".
    h.state_mut().select(pcbcraft_engine::selection::Selection {
        symbols: [symbols[0].0.clone(), capacitor].into(),
        ..pcbcraft_engine::selection::Selection::default()
    });
    h.run();
    let pos0 = at(&h, &symbols[0].0);
    right_click(&mut h, pos0);
    assert_eq!(menu_enabled(&mut h, ":Edit Symbol in This Project…"), Some(false));
    h.key_press(egui::Key::Escape);
    h.run();

    // Two symbols sharing one read-only built-in definition enable the row and target both.
    h.state_mut().select(pcbcraft_engine::selection::Selection {
        symbols: [symbols[0].0.clone(), symbols[1].0.clone()].into(),
        ..pcbcraft_engine::selection::Selection::default()
    });
    h.run();
    right_click(&mut h, pos0);
    assert_eq!(menu_enabled(&mut h, ":Edit Library Symbol…"), Some(false));
    assert_eq!(menu_enabled(&mut h, ":Edit Symbol in This Project…"), Some(true));
    crate::tests::click(&mut h, "Edit Symbol in This Project…");
    h.run();
    let doc_id = h.state().library_editors.active.unwrap();
    let target = h.state().library_editors.documents[&doc_id].local_target.clone().unwrap();
    assert_eq!(target.instances, vec![symbols[0].1.clone(), symbols[1].1.clone()]);

    // Cancelling by closing the draft without applying leaves the project untouched.
    let ctx = h.ctx.clone();
    h.state_mut().run_window_command(&ctx, "app.library_close", &json!({"document":doc_id,"discard":true})).unwrap();
    assert!(h.state().library_editors.documents.is_empty());
    assert_eq!(h.state().session.revision(), rev_before);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// A live project edit can replace a symbol without changing its unit or terminal IDs.
/// An earlier editor fork must not overwrite that replacement or claim to originate from it.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn stale_local_symbol_fork_keeps_the_replacement_and_its_origin() {
    use pcbcraft_engine::library::sources::APPLY_LOCAL_SYMBOL;

    let mut app = PcbApp::default();
    let ctx = Context::default();
    app.run("project.new", &json!({"name":"Stale symbol fork","create_board":false}));
    app.run(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}));
    let symbol = &app.session.project().unwrap().symbols()[0];
    let part = symbol.component_id();
    let original = symbol.definition.clone();
    app.select(pcbcraft_engine::selection::Selection::one_symbol(symbol.id()));
    let view = app.views.active.id();
    app.run_window_command(&ctx, "app.library_fork_selected", &json!({"kind":"symbol","view":view.0})).unwrap();
    let doc = app.library_editors.active.unwrap();
    let doc_rev = app.library_editors.documents[&doc].session.revision();

    let mut replacement = Item::from_symbol(&original).unwrap();
    replacement.name = "New live definition".into();
    app.session.execute(APPLY_LOCAL_SYMBOL, &json!({"instances":[part],"item":replacement,"expected_revision":app.session.revision()})).unwrap();
    let expected = app.session.project().unwrap().components().next().unwrap().definition.clone();
    let expected_origin =
        pcbcraft_engine::library::parts::Reference { library: original.library.clone(), id: original.id.clone(), revision: original.revision() };
    assert_eq!(expected.provenance.as_ref().and_then(|record| record.origin.as_ref()), Some(&expected_origin));
    let revision = app.session.revision();

    let error = app.run_window_command(&ctx, "app.library_apply_local_symbol", &json!({"document":doc,"expected_revision":doc_rev})).unwrap_err();
    assert!(error.contains("draft is stale"), "{error:?}");
    assert_eq!(app.session.revision(), revision);
    assert_eq!(app.session.project().unwrap().components().next().unwrap().definition, expected);
    assert!(app.library_editors.documents.contains_key(&doc));
}

/// Renaming the part instance after forking a symbol from the schematic still reports
/// the live reference in the desktop status notice when the local variant is applied.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn apply_local_symbol_notice_uses_live_reference_after_rename() {
    let mut app = PcbApp::default();
    let ctx = Context::default();
    app.run("project.new", &json!({"name":"Local symbol rename test","create_board":false}));
    app.run(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}));
    let symbol_id = app.session.project().unwrap().symbols().last().unwrap().id();
    app.select(pcbcraft_engine::selection::Selection::one_symbol(symbol_id.clone()));
    let view = app.views.active.id();
    app.run_window_command(&ctx, "app.library_fork_selected", &json!({"kind":"symbol","view":view.0})).unwrap();
    let doc_id = app.library_editors.active.unwrap();
    assert_eq!(app.library_editors.documents[&doc_id].local_target.as_ref().unwrap().reference, "R1");

    app.run(
        pcbcraft_engine::SET_SYMBOL_FIELDS,
        &json!({
            "symbol": symbol_id,
            "reference": "R77",
            "value": "4k7",
            "expected_revision": app.session.revision(),
        }),
    );
    let doc_rev = app.library_editors.documents[&doc_id].session.revision();
    app.run_window_command(&ctx, "app.library_apply_local_symbol", &json!({"document":doc_id,"expected_revision":doc_rev})).unwrap();
    assert_eq!(app.message.as_deref(), Some("Applied Project-only symbol variant to R77."));
}

/// Applying a schematic-forked symbol variant clears auxiliary overlays and Home on the return
/// view and preserves the caller's bound host when returning to a detached schematic window.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn apply_local_symbol_clears_overlays_and_restores_detached_host() {
    let mut app = PcbApp::default();
    let ctx = Context::default();
    app.run("project.new", &json!({"name":"Detached local symbol test","create_board":true}));
    app.run(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}));
    let symbol_id = app.session.project().unwrap().symbols().last().unwrap().id();

    let main_host = app.views.main;
    let main_view = app.views.active.id();
    app.properties_open = true;
    app.ribbon_tab = 1;

    let detached_view = app.views.open_beside(main_view).unwrap();
    app.run_window_command(&ctx, "view.detach", &json!({"view":detached_view.0})).unwrap();
    let detached_host = app.views.owner(detached_view).unwrap();
    assert_ne!(detached_host, main_host);
    app.views.view_mut(detached_view).unwrap().schematic.selection = pcbcraft_engine::selection::Selection::one_symbol(symbol_id);

    app.run_window_command(&ctx, "app.library_fork_selected", &json!({"kind":"symbol","view":detached_view.0})).unwrap();
    let doc_id = app.views.view(detached_view).unwrap().definition.unwrap();
    assert_eq!(app.views.host, main_host);

    // Open the Manufacturing overlay on the detached return view before applying the local symbol.
    app.bind_editor_host(detached_host);
    app.activate_editor(&ctx, detached_view);
    app.place_manufacturing(&ctx, pcbcraft_chrome::workspace::Placement::Here).unwrap();
    assert!(app.views.view(detached_view).unwrap().manufacturing.is_some());
    app.bind_editor_host(main_host);
    app.home = true;

    let doc_rev = app.library_editors.documents[&doc_id].session.revision();
    ctx.set_embed_viewports(false);
    let mut apply_result = None;
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        ui.ctx().show_viewport_deferred(crate::editor_windows::viewport(detached_host), egui::ViewportBuilder::default(), |_, _| {});
        apply_result =
            Some(app.run_window_command(ui.ctx(), "app.library_apply_local_symbol", &json!({"document":doc_id,"expected_revision":doc_rev})));
    });
    output.textures_delta.clear();
    apply_result.unwrap().unwrap();

    assert_eq!(app.views.host, main_host);
    assert_eq!(app.views.active.id(), main_view);
    assert!(app.properties_open);
    assert_eq!(app.ribbon_tab, 1);
    assert!(!app.home);
    let returned = app.views.view(detached_view).unwrap();
    assert_eq!(returned.workspace, crate::Workspace::Schematic);
    assert!(returned.manufacturing.is_none());
    assert!(returned.definition.is_none());
    assert!(!returned.auxiliary());
    assert!(
        output
            .viewport_output
            .get(&crate::editor_windows::viewport(detached_host))
            .is_some_and(|vp| vp.commands.contains(&egui::ViewportCommand::Focus)),
        "expected Focus viewport command for detached host"
    );
}

/// Read-only sessions disable Apply to part instance in both the Library menu and ribbon for
/// forked symbol and footprint drafts.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn apply_local_action_is_disabled_in_read_only_session() {
    use egui_kittest::kittest::NodeT;

    for kind in [Kind::Symbol, Kind::Footprint] {
        let mut app = PcbApp::default();
        let ctx = Context::default();
        app.run("project.new", &json!({"name":"Read-only local variant","create_board":true}));
        app.run(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}));
        let (component, symbol_id) = {
            let project = app.session.project().unwrap();
            (project.components().last().unwrap().id(), project.symbols().last().unwrap().id())
        };
        if kind == Kind::Footprint {
            app.run(
                pcbcraft_engine::ASSIGN_FOOTPRINT,
                &json!({
                    "component": component,
                    "library": "basic-components",
                    "definition": "resistor-0603",
                    "definition_revision": 4,
                    "mapping": {"1": "1", "2": "2"},
                    "expected_revision": app.session.revision(),
                }),
            );
            app.run(
                pcbcraft_engine::PLACE_ASSIGNED_FOOTPRINT,
                &json!({"component":component,"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}),
            );
            let view = app.views.active.id();
            app.run_window_command(&ctx, "view.set_workspace", &json!({"view":view.0,"workspace":"board"})).unwrap();
            let view = app.views.active.id();
            let fp_id = {
                let project = app.session.project().unwrap();
                let target = project.board_target().unwrap();
                project.board_view(target).unwrap().footprints().next().unwrap().id
            };
            app.run_window_command(&ctx, "view.select_footprints", &json!({"view":view.0,"footprints":[fp_id]})).unwrap();
            app.run_window_command(&ctx, "app.library_fork_selected", &json!({"kind":"footprint","view":view.0})).unwrap();
        } else {
            let view = app.views.active.id();
            app.select(pcbcraft_engine::selection::Selection::one_symbol(symbol_id));
            app.run_window_command(&ctx, "app.library_fork_selected", &json!({"kind":"symbol","view":view.0})).unwrap();
        }
        let snapshot = app.session.snapshot().unwrap();
        let mut read_only = pcbcraft_engine::Session::with_scope(pcbcraft_engine::SessionScope::ReadOnly);
        read_only.open_snapshot(snapshot);
        app.session = read_only;
        app.views.sync(&app.session);

        let doc_id = app.library_editors.active.unwrap();
        app.library_editors.documents.get_mut(&doc_id).unwrap().ribbon_tab = 1;
        let ribbon_name = if kind == Kind::Symbol {
            "Apply this Project-only symbol variant to its part instances and return to the schematic"
        } else {
            "Apply this Project-only footprint variant to its part instance and return to the layout"
        };
        let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        let ribbon_item = h.get_by_label(ribbon_name);
        assert!(ribbon_item.accesskit_node().is_disabled(), "{kind:?} ribbon Apply to part instance must be disabled in ReadOnly");
        h.state_mut().library_editors.documents.get_mut(&doc_id).unwrap().ribbon_tab = 0;
        h.run();
        h.get_by_role_and_label(egui::Role::Button, "Library").click();
        h.run();
        let menu_item = h.get_by_label("Apply to part instance");
        assert!(menu_item.accesskit_node().is_disabled(), "{kind:?} menu Apply to part instance must be disabled in ReadOnly");
    }
}

/// A symbol document opened from a saved file keeps its library identity without a published
/// address. It blocks deleting that symbol, as it already blocks opening a second copy (#707).
#[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
#[test]
fn saved_symbol_document_blocks_symbol_deletion() {
    let (_temp, mut app, key) = crate::native_sources::items::tests::symbol_fixture();
    let ctx = egui::Context::default();
    let mut saved = Item::new(Kind::Symbol).unwrap();
    saved.library = key.library.clone();
    saved.id = key.id.clone();
    let id = app.library_editors.open(saved, true).unwrap();
    assert!(app.library_editors.published_drawing(id).is_none(), "no published address");
    assert!(app.item_drafts_open(&key));
    assert!(app.begin_library_item_delete(&ctx, "deletable-symbol", &key).unwrap_err().contains("Symbol Editor"));
    assert!(!app.library_sources.mutating());
}

/// Preserves #418's Shift+Save Publish alias in Symbol and Footprint editors while honoring
/// user remaps of `FILE_SAVE` and explicit bindings of other active actions onto `Ctrl+Shift+S`.
#[test]
fn library_ctrl_shift_s_preserves_publish_alias_and_respects_remaps() {
    for kind in [Kind::Symbol, Kind::Footprint] {
        let mut app = PcbApp::default();
        app.new_library_item(kind);
        let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();

        h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::S);
        h.run();
        assert!(matches!(h.state().dialog, Dialog::LibraryPublish(_)), "{kind:?}: Ctrl+Shift+S must open Publish dialog");

        // Close dialog, remap FILE_SAVE to Ctrl+J: Ctrl+Shift+S stops publishing, Ctrl+Shift+J publishes.
        h.state_mut().dialog = Dialog::None;
        h.state_mut().keymap_mut().bind(crate::keymap::FILE_SAVE, "Ctrl+J", false).unwrap();
        h.run();
        h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::S);
        h.run();
        assert!(matches!(h.state().dialog, Dialog::None), "{kind:?}: old Ctrl+Shift+S must not publish after remapping FILE_SAVE");

        h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::J);
        h.run();
        assert!(matches!(h.state().dialog, Dialog::LibraryPublish(_)), "{kind:?}: Shift+remapped FILE_SAVE still opens Publish dialog");

        // Reset FILE_SAVE and bind FILE_PREFERENCES to Ctrl+Shift+S: Preferences wins over Publish.
        h.state_mut().dialog = Dialog::None;
        h.state_mut().keymap_mut().reset_all();
        h.state_mut().keymap_mut().bind(crate::keymap::FILE_PREFERENCES, "Ctrl+Shift+S", true).unwrap();
        h.run();
        h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::S);
        h.run();
        assert!(matches!(h.state().dialog, Dialog::Preferences(_)), "{kind:?}: active action bound to Ctrl+Shift+S must win over FILE_SAVE");
    }
}

/// Library canvas keys retain their pre-keymap modifier tolerance: M, E and R/Shift+R fire
/// regardless of extra held modifiers, P/L/T tolerate Shift/Alt (but not Command), and
/// Ctrl+Shift+D / Ctrl+Shift+A (when Assistant is not handling Ctrl+Shift+A) still fire.
#[test]
fn library_canvas_modifier_tolerant_keys_preserve_m_e_r_p_l_t_and_command_chords() {
    let shift = egui::Modifiers::SHIFT;
    let alt = egui::Modifiers::ALT;
    let ctrl = egui::Modifiers::COMMAND;
    let ctrl_shift = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;

    for kind in [Kind::Symbol, Kind::Footprint] {
        // M with Shift/Alt/Ctrl starts Move.
        for mods in [shift, alt, ctrl] {
            let mut app = PcbApp::default();
            app.new_library_item(kind);
            let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
            h.run();
            let id = h.state().library_editors.active.unwrap();
            let first = *h.state().library_editors.documents[&id].session.snapshot().objects.keys().next().unwrap();
            let doc = h.state_mut().library_editors.documents.get_mut(&id).unwrap();
            doc.selection = [first].into_iter().collect();
            doc.selected = Some(first);
            let area = h.get_by_label("Library canvas").rect();
            h.hover_at(area.center());
            h.run();
            h.key_press_modifiers(mods, egui::Key::M);
            h.run();
            assert!(matches!(h.state().library_editors.documents[&id].tool, canvas::Tool::Move { .. }), "{kind:?}: M with {mods:?} must start Move");
        }

        // E with Shift/Alt/Ctrl opens Properties when one object is selected.
        for mods in [shift, alt, ctrl] {
            let mut app = PcbApp::default();
            app.new_library_item(kind);
            let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
            h.run();
            let id = h.state().library_editors.active.unwrap();
            let first = *h.state().library_editors.documents[&id].session.snapshot().objects.keys().next().unwrap();
            let doc = h.state_mut().library_editors.documents.get_mut(&id).unwrap();
            doc.selection = [first].into_iter().collect();
            doc.selected = Some(first);
            let area = h.get_by_label("Library canvas").rect();
            h.hover_at(area.center());
            h.run();
            h.key_press_modifiers(mods, egui::Key::E);
            h.run();
            assert!(matches!(h.state().dialog, Dialog::LibraryProperties(..)), "{kind:?}: E with {mods:?} must open Properties");
        }

        // P/L/T tolerate Shift/Alt, reject Ctrl; Ctrl+Shift+D duplicates; Ctrl+Shift+A selects
        // all when Assistant does not intercept it.
        let mut app = PcbApp::default();
        app.new_library_item(kind);
        let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        let id = h.state().library_editors.active.unwrap();
        let area = h.get_by_label("Library canvas").rect();
        h.hover_at(area.center());
        h.run();

        for (key, mods, expected_place) in [
            (egui::Key::P, shift, if kind == Kind::Symbol { canvas::Place::Pin } else { canvas::Place::Pad }),
            (egui::Key::L, alt, canvas::Place::Line),
            (egui::Key::T, shift, canvas::Place::Text),
        ] {
            h.key_press_modifiers(mods, key);
            h.run();
            assert!(
                matches!(h.state().library_editors.documents[&id].tool, canvas::Tool::Draw { kind: place, .. } if place == expected_place),
                "{kind:?}: {key:?} with {mods:?} must arm {expected_place:?}"
            );
            h.key_press(egui::Key::Escape);
            h.run();
        }

        let first = *h.state().library_editors.documents[&id].session.snapshot().objects.keys().next().unwrap();
        let count = h.state().library_editors.documents[&id].session.snapshot().objects.len();
        h.state_mut().library_editors.documents.get_mut(&id).unwrap().selection = [first].into_iter().collect();
        h.run();
        h.key_press_modifiers(ctrl_shift, egui::Key::D);
        h.run();
        assert!(matches!(h.state().library_editors.documents[&id].tool, canvas::Tool::Paste { .. }), "{kind:?}: Ctrl+Shift+D must duplicate");
        h.key_press(egui::Key::Escape);
        h.run();

        // With default keymap and Assistant disabled, Ctrl+Shift+A reaches EDIT_SELECT_ALL on
        // the library canvas instead of being blocked by the inactive ASSISTANT_TOGGLE binding.
        #[cfg(not(target_arch = "wasm32"))]
        {
            h.state_mut().assistant = crate::assistant::Assistant::from_setting(None, Some(r#"{"show_features":false}"#));
        }
        h.key_press_modifiers(ctrl_shift, egui::Key::A);
        h.run();
        assert_eq!(
            h.state().library_editors.documents[&id].selection.len(),
            count,
            "{kind:?}: Ctrl+Shift+A must select all when Assistant does not consume it"
        );

        // Ctrl+R and Ctrl+Shift+R rotate CCW and CW respectively (opposite turns cancel out).
        let before_rotate = h.state().library_editors.documents[&id].session.snapshot();
        h.key_press_modifiers(ctrl, egui::Key::R);
        h.run();
        let after_ccw = h.state().library_editors.documents[&id].session.snapshot();
        assert_ne!(after_ccw.objects, before_rotate.objects, "{kind:?}: Ctrl+R must rotate CCW");
        // An object away from the pivot (the first selected object's anchor) must land where a
        // counterclockwise quarter turn (`quarter_turns: -1`) puts it, so swapped handlers fail.
        let pivot = h.state().library_editors.documents[&id]
            .selection
            .first()
            .and_then(|object| before_rotate.objects.get(object))
            .map(pcbcraft_engine::authoring::Primitive::anchor)
            .expect("a selected object provides the rotation pivot");
        let ccw = pcbcraft_engine::library_graphics::Transform {
            pivot,
            offset: pcbcraft_engine::schematic::Point { x_nm: 0, y_nm: 0 },
            quarter_turns: -1,
            mirror_x: false,
            mirror_y: false,
        };
        let (off_pivot, original) = before_rotate.objects.iter().find(|(_, p)| p.anchor() != pivot).expect("an object away from the rotation pivot");
        assert_eq!(
            after_ccw.objects.get(off_pivot),
            Some(&original.transformed(ccw).expect("quarter turn stays in range")),
            "{kind:?}: Ctrl+R must turn an off-pivot object counterclockwise"
        );
        h.key_press_modifiers(ctrl_shift, egui::Key::R);
        h.run();
        let after_cw = h.state().library_editors.documents[&id].session.snapshot();
        assert_eq!(after_cw.objects, before_rotate.objects, "{kind:?}: Ctrl+Shift+R must reverse Ctrl+R");
    }
}

/// One press runs at most one canvas action: with Move rebound to Alt+A, Ctrl+Alt+A selects
/// all without also starting a group move, while plain Ctrl+A still selects all and plain
/// Alt+A still moves only the original selection.
#[test]
fn library_canvas_select_all_event_does_not_also_start_move() {
    let ctrl = egui::Modifiers::COMMAND;
    let alt = egui::Modifiers::ALT;
    for kind in [Kind::Symbol, Kind::Footprint] {
        let mut app = PcbApp::default();
        app.new_library_item(kind);
        app.keymap_mut().bind(crate::keymap::LIBRARY_MOVE, "Alt+A", false).unwrap();
        let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        let id = h.state().library_editors.active.unwrap();
        let objects = h.state().library_editors.documents[&id].session.snapshot().objects.len();
        assert!(objects > 1, "{kind:?}: a new definition holds more than one object");
        let first = *h.state().library_editors.documents[&id].session.snapshot().objects.keys().next().unwrap();
        let select_first = |h: &mut Harness<'_, PcbApp>| {
            let doc = h.state_mut().library_editors.documents.get_mut(&id).unwrap();
            doc.tool = canvas::Tool::Select;
            doc.selection = [first].into_iter().collect();
            doc.selected = Some(first);
        };
        let area = h.get_by_label("Library canvas").rect();
        h.hover_at(area.center());
        h.run();

        select_first(&mut h);
        h.run();
        h.key_press_modifiers(ctrl | alt, egui::Key::A);
        h.run();
        let doc = &h.state().library_editors.documents[&id];
        assert_eq!(doc.selection.len(), objects, "{kind:?}: Ctrl+Alt+A must select all");
        assert!(matches!(doc.tool, canvas::Tool::Select), "{kind:?}: Ctrl+Alt+A must not also start Move");

        select_first(&mut h);
        h.run();
        h.key_press_modifiers(alt, egui::Key::A);
        h.run();
        let doc = &h.state().library_editors.documents[&id];
        assert_eq!(doc.selection.len(), 1, "{kind:?}: Alt+A must keep the original selection");
        assert!(matches!(doc.tool, canvas::Tool::Move { .. }), "{kind:?}: Alt+A must move the original selection");
        h.key_press(egui::Key::Escape);
        h.run();

        select_first(&mut h);
        h.run();
        h.key_press_modifiers(ctrl, egui::Key::A);
        h.run();
        let doc = &h.state().library_editors.documents[&id];
        assert_eq!(doc.selection.len(), objects, "{kind:?}: Ctrl+A must select all");
        assert!(matches!(doc.tool, canvas::Tool::Select), "{kind:?}: Ctrl+A must not start Move");
    }
}

/// The definition editors' Publish, Undo and Redo quick actions show the keys of the same keymap
/// entries their keyboard dispatch consumes, and follow a remap of those entries.
#[test]
fn library_quick_actions_show_the_keys_their_dispatch_uses() {
    fn shows_tooltip(h: &mut Harness<'_, PcbApp>, label: &str, tooltip: &str) -> bool {
        let at = h.get_by_role_and_label(egui::Role::Button, label).rect().center();
        h.hover_at(at);
        h.run_steps(3);
        h.output().shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(glyphs) if glyphs.galley.job.text == tooltip))
    }
    let publish = if IN_BROWSER { "Download Library Item" } else { "Publish Library Item" };
    for kind in [Kind::Symbol, Kind::Footprint] {
        let mut app = PcbApp::default();
        app.new_library_item(kind);
        let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.ctx.global_style_mut(|style| {
            style.interaction.tooltip_delay = 0.0;
            style.interaction.show_tooltips_only_when_still = false;
        });
        h.run();
        for (label, action) in
            [(publish, crate::keymap::FILE_SAVE), ("Undo Library Edit", crate::keymap::EDIT_UNDO), ("Redo Library Edit", crate::keymap::EDIT_REDO)]
        {
            let key = h.state().keymap.display_or_empty(action);
            assert!(!key.is_empty(), "{kind:?}: {action} has a default key");
            let tooltip = format!("{label} ({key})");
            assert!(shows_tooltip(&mut h, label, &tooltip), "{kind:?}: {label} must show {tooltip}");
        }
        h.state_mut().keymap_mut().bind(crate::keymap::EDIT_UNDO, "Ctrl+J", true).unwrap();
        h.run();
        let key = h.state().keymap.display_or_empty(crate::keymap::EDIT_UNDO);
        assert!(shows_tooltip(&mut h, "Undo Library Edit", &format!("Undo Library Edit ({key})")), "{kind:?}: Undo must follow the remap to {key}");
    }
}

/// Save, Undo and Redo pressed in a definition editor while a project is open act on the library
/// document only: the project's revision, undo and redo steps, symbols and save state stay as
/// they were. The same keys pressed in the project act on the project only.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn save_undo_and_redo_keys_keep_library_and_project_documents_apart() {
    library_and_project_history_keys_stay_apart(false);
}

/// With Save, Undo and Redo remapped, the new keys in a definition editor act on the library
/// document only and leave the open project unchanged, the same new keys in the project act on
/// the project only, and the old default keys no longer act in either.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn remapped_save_undo_and_redo_keys_keep_library_and_project_documents_apart() {
    library_and_project_history_keys_stay_apart(true);
}

#[cfg(not(target_arch = "wasm32"))]
/// Exercise default (`false`) or remapped (`true`) Save, Undo and Redo, checking that
/// library operations leave project contents and history alone and vice versa.
fn library_and_project_history_keys_stay_apart(remap: bool) {
    type ProjectState = (u64, Option<Arc<pcbcraft_engine::Project>>, bool, bool, bool);
    type Chord = (egui::Modifiers, egui::Key);
    fn project(h: &Harness<'_, PcbApp>) -> ProjectState {
        let app = h.state();
        (
            app.session.revision(),
            app.session.snapshot(),
            app.session.available("edit.undo"),
            app.session.available("edit.redo"),
            app.files.stand_in_waiting(),
        )
    }
    fn same_project(a: &ProjectState, b: &ProjectState) -> bool {
        a.0 == b.0 && a.2 == b.2 && a.3 == b.3 && a.4 == b.4 && matches!((&a.1, &b.1), (Some(x), Some(y)) if Arc::ptr_eq(x, y))
    }
    fn symbols(h: &Harness<'_, PcbApp>) -> usize {
        h.state().session.project().map_or(0, |project| project.symbols().len())
    }
    fn press(h: &mut Harness<'_, PcbApp>, (modifiers, key): Chord) {
        h.key_press_modifiers(modifiers, key);
        h.run();
    }

    let ctrl = egui::Modifiers::COMMAND;
    let defaults: [Chord; 4] = [(ctrl, egui::Key::S), (ctrl, egui::Key::Z), (ctrl, egui::Key::Y), (ctrl | egui::Modifiers::SHIFT, egui::Key::Z)];
    let (save, undo, redo): (Chord, Chord, Chord) = if remap {
        ((egui::Modifiers::NONE, egui::Key::F6), (egui::Modifiers::NONE, egui::Key::F7), (egui::Modifiers::NONE, egui::Key::F8))
    } else {
        (defaults[0], defaults[1], defaults[2])
    };

    let mut h = crate::tests::harness();
    h.state_mut().files.use_stand_in();
    crate::tests::resistor_at_origin(&mut h);
    // Give the project both an undo step and a redo step.
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":25_400_000,"y_nm":0,"expected_revision":revision}));
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(symbols(&h), 1);
    if remap {
        let keymap = h.state_mut().keymap_mut();
        keymap.bind(crate::keymap::FILE_SAVE, "F6", false).unwrap();
        keymap.bind(crate::keymap::EDIT_UNDO, "F7", false).unwrap();
        keymap.bind(crate::keymap::EDIT_REDO, "F8", false).unwrap();
        h.run();
        let keymap = &h.state().keymap;
        assert_eq!(keymap.keys(crate::keymap::FILE_SAVE), vec!["F6"]);
        assert_eq!(keymap.keys(crate::keymap::EDIT_UNDO), vec!["F7"]);
        assert_eq!(keymap.keys(crate::keymap::EDIT_REDO), vec!["F8"], "the remap replaces both default Redo keys");
    }

    choose_workspace(&mut h, "Footprint Editor");
    let id = h.state().library_editors.active.unwrap();
    let original = h.state().library_editors.documents[&id].session.snapshot();
    assert!(original.objects.contains_key(&3), "the new footprint has object 3");
    let revision = h.state().library_editors.documents[&id].session.revision();
    h.state_mut().library_editors.edit(id, revision, Action::Delete { objects: vec![3] }).unwrap();
    h.run();
    let edited = h.state().library_editors.documents[&id].session.snapshot();
    let project_before = project(&h);
    assert!(project_before.2 && project_before.3, "the project has undo and redo steps");

    let library = |h: &Harness<'_, PcbApp>| {
        let doc = &h.state().library_editors.documents[&id];
        (doc.session.revision(), doc.session.snapshot(), doc.session.can_undo(), doc.session.can_redo())
    };
    let same_library =
        |a: &(u64, Arc<_>, bool, bool), b: &(u64, Arc<_>, bool, bool)| a.0 == b.0 && Arc::ptr_eq(&a.1, &b.1) && a.2 == b.2 && a.3 == b.3;

    if remap {
        // The old default keys no longer act in the definition editor.
        let library_before = library(&h);
        for chord in defaults {
            press(&mut h, chord);
            assert!(same_library(&library(&h), &library_before), "old {chord:?} leaves the library document alone after the remap");
            assert!(matches!(h.state().dialog, Dialog::None), "old {chord:?} opens no dialog after the remap");
            assert!(same_project(&project(&h), &project_before), "old {chord:?} in the library editor leaves the project alone");
            assert!(!h.state().files.busy());
        }
    }

    press(&mut h, undo);
    let doc = &h.state().library_editors.documents[&id];
    assert_eq!(doc.session.snapshot().native().unwrap(), original.native().unwrap(), "Undo reverts the library edit");
    assert!(doc.session.can_redo());
    assert!(same_project(&project(&h), &project_before), "library Undo leaves the project alone");

    press(&mut h, redo);
    let doc = &h.state().library_editors.documents[&id];
    assert_eq!(doc.session.snapshot().native().unwrap(), edited.native().unwrap(), "Redo reapplies the library edit");
    assert!(same_project(&project(&h), &project_before), "library Redo leaves the project alone");

    press(&mut h, save);
    assert!(matches!(h.state().dialog, Dialog::LibraryPublish(_)), "library Save publishes the library item");
    assert!(same_project(&project(&h), &project_before), "library Save neither saves nor changes the project");
    assert!(!h.state().files.busy());
    h.state_mut().dialog = Dialog::None;
    h.run();

    // The reverse: the same keys in the project leave the library document alone.
    choose_workspace(&mut h, "Schematic");
    let library_before = library(&h);
    let unchanged = |h: &Harness<'_, PcbApp>| same_library(&library(h), &library_before);

    if remap {
        // The old default keys no longer act in the project either.
        let project_now = project(&h);
        for chord in defaults {
            press(&mut h, chord);
            assert!(same_project(&project(&h), &project_now), "old {chord:?} leaves the project alone after the remap");
            assert!(!h.state().files.busy(), "old {chord:?} starts no project save after the remap");
            assert!(unchanged(&h), "old {chord:?} in the project leaves the library document alone");
        }
    }
    let revision = h.state().session.revision();

    press(&mut h, undo);
    assert_eq!(symbols(&h), 0, "project Undo removes the first resistor");
    assert_ne!(h.state().session.revision(), revision);
    assert!(unchanged(&h), "project Undo leaves the library document alone");

    press(&mut h, redo);
    assert_eq!(symbols(&h), 1, "project Redo restores the first resistor");
    assert!(unchanged(&h), "project Redo leaves the library document alone");

    press(&mut h, save);
    assert!(h.state().files.stand_in_waiting(), "project Save starts a project save");
    assert!(!matches!(h.state().dialog, Dialog::LibraryPublish(_)), "project Save does not publish the library item");
    assert!(unchanged(&h), "project Save leaves the library document alone");
}

/// The footprint editor draws from the canvas colour scheme: choosing another scheme repaints
/// its canvas and pads at once.
#[test]
fn footprint_editor_repaints_in_the_chosen_canvas_scheme() {
    let mut app = PcbApp::default();
    app.new_library_item(Kind::Footprint);
    let mut h = Harness::builder().with_size(egui::vec2(1200., 800.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let scheme = |id: &str| pcbcraft_chrome::canvas_scheme::find(id, &[]).unwrap().clone();
    let (classic, realistic) = (scheme("classic"), scheme("realistic"));
    let shows = |h: &Harness<'_, PcbApp>, s: &pcbcraft_chrome::canvas_scheme::CanvasScheme| {
        let painted = crate::tests::painted_colors(h.output());
        (painted.contains(&s.background), [s.copper_front, s.through_hole_pad].iter().any(|c| painted.contains(c)))
    };
    assert_eq!(shows(&h, &classic), (true, true), "the editor starts in the classic scheme");
    assert_eq!(shows(&h, &realistic), (false, false));
    h.state_mut().preferences.select_canvas_scheme("realistic").unwrap();
    h.run();
    assert_eq!(shows(&h, &realistic), (true, true), "canvas and pads repaint in the chosen scheme");
    assert_eq!(shows(&h, &classic), (false, false));
}

/// Vertex and resize handles take the PCB scheme's selection colour only in the footprint
/// editor; the symbol editor keeps the plain accent whatever the PCB scheme.
#[test]
fn symbol_handles_keep_the_plain_accent_under_any_pcb_scheme() {
    let mut scheme = pcbcraft_chrome::canvas_scheme::classic().clone();
    scheme.selection = egui::Color32::from_rgb(0x2e, 0x34, 0x40);
    pcbcraft_chrome::canvas_scheme::apply(Some(&scheme));
    assert_eq!(super::canvas::handle_color(Kind::Footprint), scheme.selection);
    assert_eq!(super::canvas::handle_color(Kind::Symbol), pcbcraft_chrome::Tokens::plain().accent);
    pcbcraft_chrome::canvas_scheme::apply(None);
}

/// The views of the main window, in layout order.
#[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
fn main_views(app: &PcbApp) -> Vec<crate::ViewId> {
    app.views.hosts[&app.views.main].layout.views()
}

/// Browse from a published symbol's document opens Parts Library beside it with that symbol
/// selected. The document keeps its pane and its unsaved edit; a second Browse reuses the
/// Parts Library pane instead of opening another and expands its collapsed Preview (#619).
#[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
#[test]
fn browse_shows_the_published_item_beside_its_document() {
    let (_temp, mut app, key) = crate::native_sources::items::tests::symbol_fixture();
    let ctx = egui::Context::default();
    let pane = app.views.active.id();
    app.run_window_command(&ctx, "app.library_catalog_edit", &json!({"view":pane.0})).unwrap();
    let id = app.library_editors.active.unwrap();
    assert_eq!(app.views.view(pane).unwrap().definition, Some(id));
    let first = *app.library_editors.documents[&id].session.snapshot().objects.keys().next().unwrap();
    app.library_editors.edit(id, 0, Action::Delete { objects: vec![first] }).unwrap();
    let edited = app.library_editors.documents[&id].session.snapshot();

    app.run_window_command(&ctx, "app.library_document_browse", &json!({"view":pane.0})).unwrap();
    let views = main_views(&app);
    assert_eq!(views.len(), 2, "Parts Library opens beside the document");
    let library = *views.iter().find(|view| **view != pane).unwrap();
    assert_eq!(app.views.active.id(), library, "the Parts Library pane becomes active");
    assert_eq!(app.views.view(pane).unwrap().definition, Some(id), "the document keeps its pane");
    assert_eq!(app.library_editors.documents[&id].session.snapshot(), edited, "the unsaved edit is kept");
    assert!(app.library_editors.documents[&id].session.dirty());
    let state = app.views.view(library).unwrap().library.as_ref().unwrap();
    assert_eq!(state.source_id(), Some("deletable-symbol"));
    assert_eq!(state.selected_key(), Some(&key));

    app.views.view_mut(library).unwrap().library.as_mut().unwrap().collapse_preview();
    app.home = true;
    app.run_window_command(&ctx, "app.library_document_browse", &json!({"view":pane.0})).unwrap();
    assert_eq!(main_views(&app), views, "a second Browse reuses the Parts Library pane");
    assert!(!app.home, "reusing the pane leaves Home so the result is visible");
    let state = app.views.view(library).unwrap().library.as_ref().unwrap().inspect();
    assert_eq!(state["preview_collapsed"], false, "Browse expands the collapsed Preview to show the item");
    assert_eq!(state["selected"], json!(key));
}

/// A Parts Library tab in the document's own pane is not reused: switching to it would hide
/// the document. Browse opens Parts Library in a pane beside it instead, and the document stays
/// the active tab of its pane (#619).
#[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
#[test]
fn browse_does_not_reuse_a_library_tab_in_the_documents_pane() {
    let (_temp, mut app, key) = crate::native_sources::items::tests::symbol_fixture();
    let ctx = egui::Context::default();
    let pane = app.views.active.id();
    // The pane gets a second tab showing the root sheet, then that tab shows Parts Library.
    let root = app.session.project().unwrap().sheet_target();
    let tab = app.views.open_document(pane, crate::editor_view::DocumentTarget::Sheet(root), &app.session).unwrap();
    assert_ne!(tab, pane);
    app.run_window_command(&ctx, "app.set_workspace", &json!({"view":tab.0,"workspace":"library","placement":"here"})).unwrap();
    app.activate_editor(&ctx, pane);
    app.run_window_command(&ctx, "app.library_catalog_edit", &json!({"view":pane.0})).unwrap();
    let group = |app: &PcbApp| app.views.hosts[&app.views.main].layout.group(pane).unwrap().views();
    assert_eq!(group(&app), vec![pane, tab], "the document and a Parts Library tab share one pane");
    assert!(app.views.view(tab).unwrap().library.is_some());

    app.run_window_command(&ctx, "app.library_document_browse", &json!({"view":pane.0})).unwrap();
    assert_eq!(group(&app), vec![pane, tab], "the document's pane keeps its tabs");
    assert!(app.views.hosts[&app.views.main].layout.visible_views().contains(&pane), "the document stays visible");
    let views = main_views(&app);
    let library = *views.iter().find(|view| !group(&app).contains(view)).expect("Parts Library opens in another pane");
    assert_eq!(app.views.view(library).unwrap().library.as_ref().unwrap().selected_key(), Some(&key));
}

/// Browse from a new draft shows Parts Library with nothing selected, also when it reuses a
/// pane that had another item selected, and a pane without a definition document refuses it
/// (#619).
#[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
#[test]
fn browse_from_a_draft_selects_nothing_and_needs_a_document() {
    let (_temp, mut app, key) = crate::native_sources::items::tests::symbol_fixture();
    let ctx = egui::Context::default();
    let library = app.views.active.id();
    assert!(
        app.run_window_command(&ctx, "app.library_document_browse", &json!({"view":library.0})).unwrap_err().contains("Symbol or Footprint Editor")
    );
    let selected = |app: &PcbApp, view| app.views.view(view).unwrap().library.as_ref().unwrap().selected_key().cloned();
    app.new_library_item(Kind::Footprint);
    let pane = app.views.active.id();
    assert!(app.views.view(pane).unwrap().definition.is_some());
    app.run_window_command(&ctx, "app.library_document_browse", &json!({"view":pane.0})).unwrap();
    let views = main_views(&app);
    let library = *views.iter().find(|view| **view != pane).unwrap();
    assert_eq!(selected(&app, library), None);

    // A second Browse reuses that pane; an item chosen there meanwhile is unrelated to the draft.
    // Without a publish source (no writable library chosen) Browse has neither source nor item.
    let draft = app.views.view(pane).unwrap().definition.unwrap();
    app.library_editors.documents.get_mut(&draft).unwrap().publish_source = None;
    app.run_window_command(&ctx, "app.library_browse", &json!({"view":library.0,"source":"deletable-symbol","item":key.id})).unwrap();
    assert_eq!(selected(&app, library), Some(key));
    app.run_window_command(&ctx, "app.library_document_browse", &json!({"view":pane.0})).unwrap();
    assert_eq!(main_views(&app), views, "Browse reuses the Parts Library pane");
    assert_eq!(selected(&app, library), None, "the unrelated item is no longer selected");
}

/// **Library › Browse** is a named live target on the Library tab and opens Parts Library
/// beside the document when clicked (#619).
#[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
#[test]
fn browse_ribbon_tool_is_named_and_opens_parts_library() {
    let mut app = PcbApp::default();
    app.new_library_item(Kind::Symbol);
    app.automation.observing = true;
    let mut h = Harness::builder().with_size(egui::vec2(1600.0, 900.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    crate::tests::click_tab(&mut h, "Library");
    h.run();
    let ctx = h.ctx.clone();
    let handles = h.state_mut().automation_command(&ctx, "ui.handles", &json!({"window":0,"prefix":"toolbar:Parts Library:"})).unwrap();
    assert!(
        handles["handles"].as_array().unwrap().iter().any(|item| item["name"] == "toolbar:Parts Library:Browse" && item["enabled"] == true),
        "{handles}"
    );
    h.get_by_label("Show this item in Parts Library beside the document").click();
    h.run();
    let app = h.state();
    let views = main_views(app);
    assert_eq!(views.len(), 2);
    assert!(views.iter().any(|view| app.views.view(*view).unwrap().library.is_some()));
    assert!(views.iter().any(|view| app.views.view(*view).unwrap().definition.is_some()), "the document stays open");
}

/// When two loaded sources hold the same symbol identity at different revisions, Browse
/// selects the source holding the revision the document was published as, even when the
/// document's publish source holds only an older revision (#619).
#[cfg(all(any(unix, windows), not(target_arch = "wasm32")))]
#[test]
fn browse_prefers_the_source_holding_the_published_revision() {
    use pcbcraft_engine::authoring::publishing;
    use pcbcraft_engine::library::sources::{Documents, NativeSource};
    let manifest = publishing::new_library("dup", "Duplicate", "MIT OR Apache-2.0").unwrap();
    let item = Arc::new(Item::new(Kind::Symbol).unwrap());
    let source = |latest: u32| {
        let prepared = publishing::prepare(item.clone(), &manifest, latest, Some(latest), false).unwrap();
        let mut documents = Documents::from([("library.json".to_owned(), manifest.clone())]);
        documents.extend(prepared.documents().clone());
        Arc::new(NativeSource::load(&documents).unwrap())
    };
    let temp = tempfile::tempdir().unwrap();
    let mut app = PcbApp::default();
    app.session.apply("project.new", &json!({})).unwrap();
    app.session.install_library_source("a-old", source(0)).unwrap();
    app.session.install_library_source("b-new", source(1)).unwrap();
    app.library_sources.registered.push(crate::native_sources::Registration {
        source: "b-new".into(),
        path: temp.path().to_string_lossy().into_owned(),
        name: "Duplicate".into(),
        writable: true,
    });
    let ctx = egui::Context::default();
    app.place_library_workspace(&ctx, pcbcraft_chrome::workspace::Placement::Here).unwrap();
    let pane = app.views.active.id();
    app.run_window_command(&ctx, "app.library_browse", &json!({"view":pane.0,"source":"b-new","item":item.id})).unwrap();
    app.run_window_command(&ctx, "app.library_catalog_edit", &json!({"view":pane.0})).unwrap();
    let document = app.library_editors.active.unwrap();
    assert_eq!(app.library_editors.documents[&document].session.published().unwrap().revision, 2);
    assert_eq!(app.library_editors.documents[&document].publish_source.as_deref(), Some("b-new"), "Edit records its source");
    // The user picks another destination that holds only revision 1.
    app.library_editors.documents.get_mut(&document).unwrap().publish_source = Some("a-old".into());

    app.run_window_command(&ctx, "app.library_document_browse", &json!({"view":pane.0})).unwrap();
    let library = *main_views(&app).iter().find(|view| **view != pane).unwrap();
    let state = app.views.view(library).unwrap().library.as_ref().unwrap();
    assert_eq!(state.source_id(), Some("b-new"), "the source holding revision 2, although the publish source comes first");
    assert_eq!(state.selected_key().map(|key| key.revision), Some(2));
}
