//! Drive the same pinned-unit placement command from the real catalog on another sheet.
use super::*;
use crate::editor_view::DocumentTarget;
use pcbcraft_engine::{library::sources, persistence::encode_documents, sheets::CREATE_SHEET};

/// Start with one unit on Main and an empty second sheet addressed by the active view.
fn fixture(width: f32) -> (Harness<'static, PcbApp>, pcbcraft_engine::SheetTarget) {
    let mut app = PcbApp::default();
    app.run("project.new", &json!({}));
    app.run(
        sources::LOAD,
        &json!({"source":"units","documents":{
            "library.json":include_str!("../../../../examples/native-parts/library.json"),
            "symbols/dual.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
        }}),
    );
    assert!(app.message.is_none(), "{:?}", app.message);
    let definition = app.session.libraries().latest_symbol("parts-demo", "dual-amplifier").unwrap();
    let revision = app.session.revision();
    app.place_catalog_symbol(&definition, json!({"x_nm":0,"y_nm":0,"expected_revision":revision}));
    app.run(CREATE_SHEET, &json!({"name":"Second","expected_revision":app.session.revision()}));
    let target = app.session.project().unwrap().sheets().nth(1).unwrap().target;
    app.views.active.open_document(DocumentTarget::Sheet(target), &app.session);
    let mut harness =
        Harness::builder().with_size(egui::vec2(width, 900.0)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    harness.run();
    (harness, target)
}

/// The catalog lists pinned unplaced units on a sheet that has no existing drawing of the part.
#[test]
fn catalog_places_remaining_unit_on_another_sheet_without_duplicate_part() {
    for width in [1400.0, 700.0] {
        let (mut h, target) = fixture(width);
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        h.key_press(Key::A);
        h.run();
        click(&mut h, "Existing part units");
        click(&mut h, "U1 B · Illustrative dual amplifier");
        assert!(matches!(&h.state().views.active.schematic.tool,Some(Tool::PlaceSymbol { component:Some(_),unit,.. }) if unit == "b"));
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        let canvas = h.get_by_label("Schematic canvas").rect();
        let at = canvas.center() + egui::vec2(40., 40.);
        h.hover_at(at);
        h.run();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
            h.run();
        }
        h.run();
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
        let project = h.state().session.project().unwrap();
        assert_eq!(project.components().count(), 1);
        let second = project.for_sheet(target).unwrap();
        assert_eq!(second.symbols().len(), 1);
        assert_eq!(second.symbols()[0].unit_id(), "b");
        assert!(h.state().views.active.schematic.tool.is_none());
        assert!(h.output().shapes.iter().any(|shape| matches!(&shape.shape,egui::Shape::Text(text) if text.galley.job.text=="U1 B")));
        h.state_mut().run("edit.undo", &Value::Null);
        h.run();
        let restored = h.state().session.project().unwrap().for_sheet(target).unwrap();
        assert!(restored.symbols().is_empty());
        assert_eq!(restored.components().count(), 1);
        h.state_mut().run("edit.redo", &Value::Null);
        h.run();
        assert_eq!(h.state().session.project().unwrap().components().count(), 1);
    }
}

/// Each click places the next unit of the same part. Repeat placement then starts a new part, and
/// without it the tool ends. Esc leaves the remaining units unplaced.
#[test]
fn placing_a_multi_unit_part_continues_with_its_next_unit() {
    for repeat in [false, true] {
        let (mut h, _) = fixture(1400.0);
        h.state_mut().run("edit.undo", &Value::Null);
        h.state_mut().run("edit.undo", &Value::Null);
        let revision = h.state().session.revision();
        h.state_mut().run(CREATE_SHEET, &json!({"name":"Second","expected_revision":revision}));
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
        let target = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
        let app = h.state_mut();
        app.views.active.open_document(DocumentTarget::Sheet(target), &app.session);
        app.parts.set_repeat(repeat);
        let definition = app.session.libraries().latest_symbol("parts-demo", "dual-amplifier").unwrap();
        app.begin_template(crate::parts_browser::Placement::new(definition));
        h.key_press(Key::R);
        h.run();
        let center = h.get_by_label("Schematic canvas").rect().center();
        let placed = |h: &Harness<'_, PcbApp>| -> Vec<String> {
            let project = h.state().session.project().unwrap().for_sheet(target).unwrap();
            project.symbols().iter().map(|symbol| format!("{} {}", project.component(symbol).unwrap().reference(), symbol.unit_id())).collect()
        };
        crate::tests::click_canvas_at(&mut h, center + egui::vec2(-200., -100.));
        assert_eq!(placed(&h), ["U1 a"]);
        assert!(matches!(&h.state().views.active.schematic.tool,
            Some(Tool::PlaceSymbol { component: Some(_), unit, turns: 1, .. }) if unit == "b"));
        crate::tests::click_canvas_at(&mut h, center + egui::vec2(0., -100.));
        assert_eq!(placed(&h), ["U1 a", "U1 b"]);
        if !repeat {
            assert!(h.state().views.active.schematic.tool.is_none());
            continue;
        }
        crate::tests::click_canvas_at(&mut h, center + egui::vec2(200., -100.));
        assert_eq!(placed(&h), ["U1 a", "U1 b", "U2 a"]);
        h.key_press(Key::Escape);
        h.run();
        assert!(h.state().views.active.schematic.tool.is_none());
        let project = h.state().session.project().unwrap();
        assert_eq!(project.components().map(|part| project.available_units(&part.id()).len()).collect::<Vec<_>>(), [0, 1]);
        h.state_mut().run("edit.undo", &Value::Null);
        h.state_mut().run("edit.undo", &Value::Null);
        assert_eq!(placed(&h), ["U1 a"]);
    }
}
