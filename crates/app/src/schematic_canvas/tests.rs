use super::*;
use pcbcraft_engine::Session;
use serde_json::json;

#[test]
fn symbol_body_fill_is_painted_behind_earlier_strokes() {
    use pcbcraft_engine::library_graphics::{Fill, Geometry, Graphic};
    let point = |x_nm, y_nm| Point { x_nm, y_nm };
    let ink = Shape::Graphic(Graphic {
        geometry: Geometry::Line { from: point(-500_000, 0), to: point(500_000, 0) },
        stroke_nm: 100_000,
        fill: Fill::None,
    });
    let body = Shape::Graphic(Graphic {
        geometry: Geometry::Rectangle { min: point(-1_270_000, -1_270_000), max: point(1_270_000, 1_270_000) },
        stroke_nm: 100_000,
        fill: Fill::Background,
    });
    let ctx = egui::Context::default();
    ctx.begin_pass(egui::RawInput::default());
    paint_symbol(
        &ctx.layer_painter(egui::LayerId::background()),
        vec![ink, body],
        pos2(100., 100.),
        20.,
        0,
        false,
        Stroke::new(1., egui::Color32::WHITE),
        egui::Color32::BLACK,
    );
    let mut output = ctx.end_pass();
    output.textures_delta.clear();
    let paths: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Path(path) => Some(path),
            _ => None,
        })
        .collect();
    let [body, ink] = paths.as_slice() else { panic!("expected symbol body and ink") };
    let expected_fill = egui::Color32::BLACK.lerp_to_gamma(Tokens::get().text, 0.18);
    assert_ne!(expected_fill, egui::Color32::BLACK);
    assert_eq!(body.fill, expected_fill);
    assert!(!ink.closed);
}

/// The rendered LED labels stay outside its strokes at every quarter turn and at
/// several detail zoom levels, including when the arrows point down after a half turn.
#[test]
fn rotated_led_labels_clear_the_drawing() {
    let mut session = Session::default();
    session.execute("project.new", &json!({"name": "LED labels"})).unwrap();
    session.execute("schematic.place_symbol", &json!({"definition": "led", "x_nm": 0, "y_nm": 0, "expected_revision": session.revision()})).unwrap();
    let project = session.snapshot().unwrap();
    let definition = project.symbols()[0].definition.clone();
    let ctx = egui::Context::default();
    pcbcraft_chrome::fonts::install(&ctx);

    for step in [5.0, 10.16, 20.0] {
        for turns in 0..4 {
            session
                .execute(
                    pcbcraft_engine::SET_SYMBOL_FIELDS,
                    &json!({"symbol":"symbol-2","reference":"D1","value":"LED","rotation":u16::from(turns)*90,"expected_revision":session.revision()}),
                )
                .unwrap();
            let project = session.snapshot().unwrap();
            let symbol = &project.symbols()[0];
            ctx.begin_pass(egui::RawInput::default());
            let painter = ctx.layer_painter(egui::LayerId::background());
            paint_symbol(
                &painter,
                definition.default_unit().graphics(),
                pos2(250.0, 250.0),
                step,
                turns,
                false,
                Stroke::new(theme::SCHEMATIC_SYMBOL_STROKE, egui::Color32::WHITE),
                pcbcraft_chrome::Tokens::get().canvas,
            );
            fields::paint_labels(
                &painter,
                symbol,
                fields::Content { reference: "D1", value: "LED", metadata: &project.component(symbol).unwrap().metadata },
                pos2(250., 250.),
                step,
                egui::Color32::WHITE,
            );
            let mut output = ctx.end_pass();
            output.textures_delta.clear();
            let drawing = output
                .shapes
                .iter()
                .filter(|shape| !matches!(shape.shape, egui::Shape::Text(_)))
                .fold(Rect::NOTHING, |bounds, shape| bounds.union(shape.shape.visual_bounding_rect()));
            let labels: Vec<_> = output.shapes.iter().filter(|shape| matches!(shape.shape, egui::Shape::Text(_))).collect();
            assert_eq!(labels.len(), 2);
            assert!(drawing.is_positive());
            for label in labels {
                assert!(
                    !label.shape.visual_bounding_rect().intersects(drawing),
                    "LED label overlaps its drawing at {turns} quarter turns and {step} points per grid step"
                );
            }
        }
    }
}

/// Pin labels affect Fit, but must not enlarge body selection into empty wire space.
#[test]
fn integrated_pin_labels_do_not_enlarge_the_symbol_body_hitbox() {
    use pcbcraft_engine::authoring::{Item, Kind, Primitive};
    let mut item = Item::new(Kind::Symbol).unwrap();
    let before = item.symbol().unwrap();
    if let Primitive::Pin { name, .. } = item.objects.get_mut(&1).unwrap() {
        *name = Some("LONG_PIN_NAME_WITH_THIRTY_CHARS".into());
    }
    let after = item.symbol().unwrap();
    for turns in 0..4 {
        assert_eq!(body(before.default_unit(), turns, false), body(after.default_unit(), turns, false));
    }
    assert!(grid_bounds(after.default_unit(), 0, false).width() > grid_bounds(before.default_unit(), 0, false).width());
}

/// Generated stroke lettering follows the same zoom cutoff as ordinary schematic labels;
/// leads and body ink remain present at low zoom.
#[test]
fn integrated_pin_text_obeys_the_schematic_detail_threshold() {
    use pcbcraft_engine::authoring::{Item, Kind, Primitive};
    let item = Item::new(Kind::Symbol).unwrap();
    let visible = item.symbol().unwrap();
    let mut hidden = item.clone();
    for p in hidden.objects.values_mut() {
        if let Primitive::Pin { appearance: Some(a), .. } = p {
            a.show_name = false;
            a.show_number = false;
        }
    }
    let hidden = hidden.symbol().unwrap();
    let ctx = egui::Context::default();
    pcbcraft_chrome::fonts::install(&ctx);
    let count = |definition: &SymbolDefinition, step| {
        ctx.begin_pass(egui::RawInput::default());
        paint_symbol(
            &ctx.layer_painter(egui::LayerId::background()),
            definition.default_unit().graphics(),
            pos2(100., 100.),
            step,
            0,
            false,
            Stroke::new(1., egui::Color32::WHITE),
            pcbcraft_chrome::Tokens::get().canvas,
        );
        let mut output = ctx.end_pass();
        output.textures_delta.clear();
        output.shapes.len()
    };
    let low = theme::SCHEMATIC_MIN_GRID_SPACING - 0.1;
    assert!(count(&visible, low) > 0);
    assert_eq!(count(&visible, low), count(&hidden, low));
    assert!(count(&visible, theme::SCHEMATIC_MIN_GRID_SPACING) > count(&hidden, theme::SCHEMATIC_MIN_GRID_SPACING));
}

/// The canvas must return cancellation on a disabled focus-loss frame even when its caller
/// does not proactively release tools; input suppression must not swallow cleanup actions.
#[test]
fn disabled_no_connect_canvas_returns_focus_loss_cancellation() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let project = session.snapshot().unwrap();
    let ctx = egui::Context::default();
    pcbcraft_chrome::fonts::install(&ctx);
    let mut camera = Camera::default();
    let mut overlaps = OverlapCache::default();
    let mut result = None;
    let mut output = ctx.run_ui(egui::RawInput { focused: false, events: vec![egui::Event::WindowFocused(false)], ..Default::default() }, |ui| {
        result = show(
            ui,
            &project,
            session.revision(),
            &mut camera,
            &mut overlaps,
            Some(Tool::NoConnect { revision: session.revision() }),
            &Selection::default(),
            None,
            false,
            None,
            &Selection::default(),
            None,
            &[],
            Default::default(),
            false,
            false,
            Navigation::default(),
            super::Display { opacity: 35, outside_paper: true, appearance: Default::default() },
            true,
            false,
            pcbcraft_chrome::units::Unit::Mil,
            &Draft::default(),
            "Schematic canvas",
            None,
        );
    });
    output.textures_delta.clear();
    assert!(matches!(result, Some(Click::CancelNoConnect)));
}

/// Background-filled drawing takes the surface it sits on: the paper inside the sheet's page and
/// the canvas around it, in either theme.
#[test]
fn symbol_backgrounds_match_the_surface_under_them() {
    let mut session = Session::default();
    session.execute("project.new", &json!({"name": "Surfaces"})).unwrap();
    let project = session.snapshot().unwrap();
    let [min, max] = project.page().unwrap().corners();
    for dark in [true, false] {
        pcbcraft_chrome::theme::apply(&egui::Context::default(), dark);
        let t = Tokens::get();
        assert_eq!(
            surface_at(
                &project,
                Point { x_nm: 0, y_nm: 0 },
                pcbcraft_chrome::paper::Appearance { paper: Some(t.schematic_paper), ..Default::default() }
            ),
            t.schematic_paper
        );
        assert_eq!(
            surface_at(&project, min, pcbcraft_chrome::paper::Appearance { paper: Some(t.schematic_paper), ..Default::default() }),
            t.schematic_paper,
            "the paper's edge is on the paper"
        );
        assert_eq!(
            surface_at(
                &project,
                Point { x_nm: max.x_nm + GRID_NM, y_nm: 0 },
                pcbcraft_chrome::paper::Appearance { paper: Some(t.schematic_paper), ..Default::default() }
            ),
            t.canvas
        );
    }
}
