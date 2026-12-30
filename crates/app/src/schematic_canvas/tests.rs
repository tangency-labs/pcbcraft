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
    // Background fill uses the shared symbol-body colour, not the surface under the symbol (#732).
    assert_eq!(body.fill, Tokens::get().symbol_body);
    assert_ne!(body.fill, egui::Color32::BLACK);
    assert!(!ink.closed);
}

/// Lettering over a Solid rectangle is painted in the ink and again in the surface colour,
/// clipped to the rectangle, so a name that only partly overlaps the fill stays readable on
/// both sides; lettering beside the fill keeps only the ink where it shows (#732).
#[test]
fn lettering_on_a_solid_fill_uses_the_surface_colour() {
    use pcbcraft_engine::{
        library_graphics::{Fill, Geometry, Graphic},
        schematic::TextAlign,
    };
    let point = |x_nm, y_nm| Point { x_nm, y_nm };
    let text = |x_nm| {
        Shape::Graphic(Graphic {
            geometry: Geometry::Text { at: point(x_nm, 0), text: "OUT".into(), height_nm: 1_270_000, rotation: 0, align: TextAlign::Middle },
            stroke_nm: 120_000,
            fill: Fill::None,
        })
    };
    let solid = Shape::Graphic(Graphic {
        geometry: Geometry::Rectangle { min: point(-2_540_000, -2_540_000), max: point(2_540_000, 2_540_000) },
        stroke_nm: 100_000,
        fill: Fill::Solid,
    });
    let (ink, surface) = (egui::Color32::WHITE, egui::Color32::from_rgb(10, 20, 30));
    let ctx = egui::Context::default();
    ctx.begin_pass(egui::RawInput::default());
    // Inside the fill, straddling its right edge, and well beside it.
    paint_symbol(
        &ctx.layer_painter(egui::LayerId::background()),
        vec![solid, text(0), text(2_540_000), text(10_160_000)],
        pos2(200., 200.),
        20.,
        0,
        false,
        Stroke::new(1., ink),
        surface,
    );
    let mut output = ctx.end_pass();
    output.textures_delta.clear();
    // The fill spans 160..240 on screen (two grid steps of 20 points on each side).
    let fill = Rect::from_min_max(pos2(160., 160.), pos2(240., 240.));
    // Lettering is drawn as round-ended segments (#759): single segments and end discs.
    let lettering: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Path(path) if !path.closed => match path.stroke.color {
                egui::epaint::ColorMode::Solid(color) => Some((color, shape.clip_rect, Rect::from_points(&path.points))),
                _ => None,
            },
            egui::Shape::LineSegment { points, stroke } => Some((stroke.color, shape.clip_rect, Rect::from_points(points))),
            egui::Shape::Circle(circle) => {
                Some((circle.fill, shape.clip_rect, Rect::from_center_size(circle.center, egui::Vec2::splat(2. * circle.radius))))
            }
            _ => None,
        })
        .collect();
    let (light, dark): (Vec<&(egui::Color32, Rect, Rect)>, Vec<_>) = lettering.iter().partition(|(color, ..)| *color == surface);
    assert!(dark.iter().all(|(color, ..)| *color == ink));
    assert!(dark.iter().any(|(.., bounds)| bounds.min.x > fill.max.x), "lettering beside the fill keeps the ink");
    assert!(!light.is_empty(), "lettering on the fill is repeated in the surface colour");
    for (_, clip, _) in &light {
        assert!(fill.expand(0.5).contains_rect(*clip), "surface-coloured lettering is clipped to the fill: {clip:?}");
    }
    assert!(
        light.iter().any(|(.., bounds)| bounds.min.x < fill.max.x && bounds.max.x > fill.max.x),
        "the straddling name is repeated and clipped, so its part on the fill turns light"
    );
}

/// Authored lettering earlier in the drawing still appears above a later Solid circle.
#[test]
fn solid_circle_draws_before_earlier_lettering() {
    use pcbcraft_engine::library_graphics::{Fill, Geometry, Graphic};
    let origin = Point { x_nm: 0, y_nm: 0 };
    let text = Shape::Text(origin, "IN".into(), pcbcraft_engine::schematic::TextAlign::Middle);
    let circle =
        Shape::Graphic(Graphic { geometry: Geometry::Circle { center: origin, radius_nm: 2_540_000 }, stroke_nm: 100_000, fill: Fill::Solid });
    let (ink, surface) = (egui::Color32::WHITE, egui::Color32::from_rgb(10, 20, 30));
    let ctx = egui::Context::default();
    ctx.begin_pass(egui::RawInput::default());
    paint_symbol(&ctx.layer_painter(egui::LayerId::background()), vec![text, circle], pos2(200., 200.), 20., 0, false, Stroke::new(1., ink), surface);
    let mut output = ctx.end_pass();
    output.textures_delta.clear();
    let fill = output.shapes.iter().position(|item| matches!(&item.shape, egui::Shape::Path(p) if p.closed && p.fill == ink)).unwrap();
    let lettering = output
        .shapes
        .iter()
        .position(|item| matches!(&item.shape, egui::Shape::Text(text) if text.galley.job.text == "IN" && text.fallback_color == surface))
        .unwrap();
    assert!(fill < lettering);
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

/// The canvas draws each field text on the anchor and justification project inspection
/// reports, for library-default fields at every quarter turn, plain and mirrored. Only the
/// turned body's value carries the canvas's small screen nudge below its reported anchor.
#[test]
fn drawn_fields_match_inspected_effective_fields() {
    let mut session = Session::default();
    session.execute("project.new", &json!({"name": "Field anchors"})).unwrap();
    session
        .execute("schematic.place_symbol", &json!({"definition": "resistor", "x_nm": 0, "y_nm": 0, "expected_revision": session.revision()}))
        .unwrap();
    let ctx = egui::Context::default();
    pcbcraft_chrome::fonts::install(&ctx);
    let (center, step) = (pos2(250., 250.), 20.0);
    let mut poses = Vec::new();
    for mirror in [false, true] {
        if mirror {
            session
                .execute(
                    pcbcraft_engine::MIRROR_SYMBOL,
                    &json!({"symbol": "symbol-2", "axis": "horizontal", "expected_revision": session.revision()}),
                )
                .unwrap();
        }
        for turns in 0..4u16 {
            session
                .execute(
                    pcbcraft_engine::SET_SYMBOL_FIELDS,
                    &json!({"symbol": "symbol-2", "rotation": turns * 90, "expected_revision": session.revision()}),
                )
                .unwrap();
            let project = session.snapshot().unwrap();
            let symbol = &project.symbols()[0];
            poses.push((symbol.turns(), symbol.is_mirrored()));
            let inspected = session.inspect_with(pcbcraft_engine::board::projection::BoardProjection::default(), true);
            let fields = inspected["project"]["schematic"]["symbols"][0]["effective_fields"].as_array().cloned().unwrap_or_default();
            assert_eq!(fields.len(), 2);
            ctx.begin_pass(egui::RawInput::default());
            let painter = ctx.layer_painter(egui::LayerId::background());
            let component = project.component(symbol).unwrap();
            let value = component.display_value();
            fields::paint_labels(
                &painter,
                symbol,
                fields::Content { reference: component.reference(), value: &value, metadata: &component.metadata },
                center,
                step,
                egui::Color32::WHITE,
            );
            let mut output = ctx.end_pass();
            output.textures_delta.clear();
            for field in fields {
                let shape = output
                    .shapes
                    .iter()
                    .find_map(|item| match &item.shape {
                        egui::Shape::Text(text) if text.galley.job.text == field["text"] => Some(text),
                        _ => None,
                    })
                    .unwrap();
                let align = |name: &serde_json::Value| match name.as_str() {
                    Some("start" | "top") => egui::Align::Min,
                    Some("end" | "bottom") => egui::Align::Max,
                    _ => egui::Align::Center,
                };
                let drawn = Align2([align(&field["align"]), align(&field["vertical_align"])])
                    .pos_in_rect(&Rect::from_min_size(shape.pos, shape.galley.size()));
                let at = |key: &str| field[key].as_i64().unwrap() as f32 / GRID_NM as f32 * step;
                let nudge = if field["id"] == "value" && symbol.turns() % 2 == 1 { pcbcraft_chrome::Tokens::plain().space_2 } else { 0. };
                let expected = center + vec2(at("x_nm"), at("y_nm") + nudge);
                assert!(
                    drawn.distance(expected) < 0.01,
                    "{} drawn at {drawn:?}, inspected {expected:?}, pose {:?}",
                    field["id"],
                    (symbol.turns(), symbol.is_mirrored())
                );
            }
        }
    }
    assert_eq!(poses.iter().filter(|(_, mirrored)| *mirrored).count(), 4, "{poses:?}");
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
    let mut previews = PreviewCache::default();
    let mut result = None;
    let mut output = ctx.run_ui(egui::RawInput { focused: false, events: vec![egui::Event::WindowFocused(false)], ..Default::default() }, |ui| {
        result = show(
            ui,
            &project,
            &Default::default(),
            "",
            session.revision(),
            crate::editor_view::ViewId(1),
            &mut camera,
            &mut overlaps,
            &mut previews,
            Some(Tool::NoConnect { revision: session.revision() }),
            &Selection::default(),
            None,
            false,
            None,
            &Selection::default(),
            None,
            &[],
            &[],
            Default::default(),
            false,
            false,
            &mut crate::nav_mode::NavToggleState::default(),
            false,
            Navigation::default(),
            super::Display { opacity: 35, outside_paper: true, appearance: Default::default(), hatch_unconfirmed_previews: false },
            true,
            false,
            pcbcraft_chrome::units::Unit::Mil,
            &Draft::default(),
            "Schematic canvas",
            None,
            (true, true),
            &crate::keymap::Keymap::default(),
            None,
            false,
            &Default::default(),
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

/// A KiCad schematic with one symbol 236 mm tall: a body and two pins 118 mm above and below
/// its origin, written from the public KiCad file format description.
const TALL_SYMBOL: &str = r#"(kicad_sch (version 20230121) (generator eeschema)
(uuid 6f0e3c1a-0000-4000-8000-000000000001)
(paper "A2")
(lib_symbols
(symbol "demo:TALL" (in_bom yes) (on_board yes)
(property "Reference" "U" (at 0 123.19 0) (effects (font (size 1.27 1.27))))
(property "Value" "TALL" (at 0 -123.19 0) (effects (font (size 1.27 1.27))))
(symbol "TALL_0_1" (rectangle (start -10.16 120.65) (end 10.16 -120.65) (stroke (width 0.254) (type default)) (fill (type background))))
(symbol "TALL_1_1"
(pin passive line (at -12.7 118.11 0) (length 2.54) (name "TOP" (effects (font (size 1.27 1.27)))) (number "1" (effects (font (size 1.27 1.27)))))
(pin passive line (at -12.7 -118.11 0) (length 2.54) (name "BOTTOM" (effects (font (size 1.27 1.27)))) (number "2" (effects (font (size 1.27 1.27)))))
)))
(symbol (lib_id "demo:TALL") (at 209.55 295.91 0) (unit 1) (in_bom yes) (on_board yes) (dnp no) (uuid 6f0e3c1a-0000-4000-8000-000000000002)
(property "Reference" "U1" (at 209.55 172.72 0) (effects (font (size 1.27 1.27))))
(property "Value" "TALL" (at 209.55 419.1 0) (effects (font (size 1.27 1.27))))
(pin "1" (uuid 6f0e3c1a-0000-4000-8000-000000000003))
(pin "2" (uuid 6f0e3c1a-0000-4000-8000-000000000004))
(instances (project "demo" (path "/6f0e3c1a-0000-4000-8000-000000000001" (reference "U1") (unit 1))))
)
(sheet_instances (path "/" (page "1")))
)
"#;

/// A symbol taller than the view stays drawn while only its far end is on screen, at 60, 120
/// and 240 percent zoom: culling follows the placement's drawn bounds, not its origin.
#[test]
fn tall_symbol_is_drawn_while_only_its_far_end_is_in_view() {
    let mut session = Session::default();
    session.execute("project.import_kicad_schematic", &json!({"text": TALL_SYMBOL})).unwrap();
    let project = session.snapshot().unwrap();
    let symbol = &project.symbols()[0];
    let far = symbol.pins().into_iter().max_by_key(|pin| pin.y_nm).unwrap();
    let rect = Rect::from_min_size(Pos2::ZERO, vec2(1000., 700.));
    let ctx = egui::Context::default();
    for percent in [60_u16, 120, 240] {
        let step = theme::SCHEMATIC_GRID_SPACING * f32::from(percent) / 100.;
        let scale = step / pcbcraft_engine::schematic::GRID_NM as f32;
        // The view is centred on the bottom pin, so the origin lies far above the canvas.
        let center = rect.center() + vec2((symbol.position.x_nm - far.x_nm) as f32, (symbol.position.y_nm - far.y_nm) as f32) * scale;
        let visible = rect.expand((step * 5.0).max(theme::SCHEMATIC_FIT_MARGIN));
        assert!(!visible.contains(center), "the origin must be off screen at {percent}%");
        assert!(visible_symbol_graphics(&ctx, &project, symbol, center, visible, step).is_some(), "the tall symbol is not drawn at {percent}%");
    }
}

/// A turned or mirrored symbol longer than the view stays drawn while only its far end is on
/// screen: the cached bounds turn and mirror with the placement.
#[test]
fn turned_and_mirrored_tall_symbols_are_drawn_while_only_their_far_end_is_in_view() {
    let ctx = egui::Context::default();
    let rect = Rect::from_min_size(Pos2::ZERO, vec2(700., 700.));
    for placement in [
        "(at 209.55 295.91 90)",
        "(at 209.55 295.91 180)",
        "(at 209.55 295.91 270)",
        "(at 209.55 295.91 0) (mirror x)",
        "(at 209.55 295.91 90) (mirror y)",
    ] {
        let mut session = Session::default();
        let text = TALL_SYMBOL.replace("(at 209.55 295.91 0)", placement);
        session.execute("project.import_kicad_schematic", &json!({"text": text})).unwrap();
        let project = session.snapshot().unwrap();
        let symbol = &project.symbols()[0];
        assert!(symbol.turns() != 0 || symbol.is_mirrored(), "{placement} must import turned or mirrored");
        let reach = |pin: &&Point| (pin.x_nm - symbol.position.x_nm).abs().max((pin.y_nm - symbol.position.y_nm).abs());
        let pins = symbol.pins();
        let far = pins.iter().max_by_key(reach).unwrap();
        for percent in [120_u16, 240] {
            let step = theme::SCHEMATIC_GRID_SPACING * f32::from(percent) / 100.;
            let scale = step / pcbcraft_engine::schematic::GRID_NM as f32;
            let center = rect.center() + vec2((symbol.position.x_nm - far.x_nm) as f32, (symbol.position.y_nm - far.y_nm) as f32) * scale;
            let visible = rect.expand((step * 5.0).max(theme::SCHEMATIC_FIT_MARGIN));
            assert!(!visible.contains(center), "the origin must be off screen for {placement} at {percent}%");
            assert!(
                visible_symbol_graphics(&ctx, &project, symbol, center, visible, step).is_some(),
                "the symbol placed {placement} is not drawn at {percent}%"
            );
        }
    }
}

/// Rejecting placements outside the view measures each symbol unit once, not once per
/// placement: 120 off-screen copies of a 201-pin symbol build its pin graphics once.
#[test]
fn off_screen_placements_reuse_their_units_bounds() {
    let mut session = Session::default();
    session.execute("project.import_kicad_schematic", &json!({"text": wide_pin_sheet(120)})).unwrap();
    let project = session.snapshot().unwrap();
    assert_eq!(project.symbols().len(), 120);
    let step = theme::SCHEMATIC_GRID_SPACING;
    let visible = Rect::from_min_size(Pos2::ZERO, vec2(1000., 700.)).expand((step * 5.0).max(theme::SCHEMATIC_FIT_MARGIN));
    let ctx = egui::Context::default();
    UNTURNED_BOUNDS.set(0);
    for symbol in project.symbols() {
        assert!(visible_symbol_graphics(&ctx, &project, symbol, pos2(-1.0e6, -1.0e6), visible, step).is_none(), "an off-screen placement is drawn");
    }
    assert_eq!(UNTURNED_BOUNDS.get(), 1, "the unit's bounds must be measured once for all 120 placements");
}

/// A KiCad schematic with `placements` copies of one 201-pin symbol (101 pins on the left, 100 on
/// the right, 2.54 mm apart), on an A0 sheet in columns 24.13 mm apart, written from the public
/// KiCad file format description. Every copy shares one definition.
fn wide_pin_sheet(placements: usize) -> String {
    let font = "(effects (font (size 1.27 1.27)))";
    let mut pins = String::new();
    for n in 1..=201_u32 {
        let (x, angle, row) = if n <= 101 { (-12.7, 0, n - 1) } else { (12.7, 180, n - 102) };
        let y = 127.0 - 2.54 * f64::from(row);
        pins += &format!("(pin passive line (at {x} {y:.2} {angle}) (length 2.54) (name \"P{n}\" {font}) (number \"{n}\" {font}))\n");
    }
    let mut symbols = String::new();
    for i in 0..placements {
        let (x, y) = (24.13 * (i % 40) as f64 + 24.13, 279.4 * (i / 40) as f64 + 139.7);
        symbols += &format!(
            "(symbol (lib_id \"demo:WIDE\") (at {x:.2} {y:.2} 0) (unit 1) (in_bom yes) (on_board yes) (dnp no) (uuid 7a000000-0000-4000-8000-{i:012})\n\
             (property \"Reference\" \"U{r}\" (at {x:.2} {y:.2} 0) {font})\n(property \"Value\" \"WIDE\" (at {x:.2} {y:.2} 0) {font})\n\
             (instances (project \"demo\" (path \"/7a000000-0000-4000-8000-ffffffffffff\" (reference \"U{r}\") (unit 1)))))\n",
            r = i + 1
        );
    }
    format!(
        "(kicad_sch (version 20230121) (generator eeschema)\n(uuid 7a000000-0000-4000-8000-ffffffffffff)\n(paper \"A0\")\n(lib_symbols\n\
         (symbol \"demo:WIDE\" (in_bom yes) (on_board yes)\n(property \"Reference\" \"U\" (at 0 130 0) {font})\n(property \"Value\" \"WIDE\" (at 0 -130 0) {font})\n\
         (symbol \"WIDE_0_1\" (rectangle (start -10.16 128.27) (end 10.16 -128.27) (stroke (width 0.254) (type default)) (fill (type background))))\n\
         (symbol \"WIDE_1_1\"\n{pins})))\n{symbols}(sheet_instances (path \"/\" (page \"1\")))\n)\n"
    )
}

/// A legacy label is painted when its ink reaches the canvas but its anchor and the pin are
/// outside even the expanded culling rectangle. Below the text zoom cutoff it stays culled.
#[test]
fn legacy_label_ink_keeps_the_symbol_drawn_at_the_canvas_edge() {
    let label = "M".repeat(16);
    let definition = pcbcraft_engine::library::parse_symbol(
        &json!({
            "format": "pcbcraft-symbol/2", "id": "legacy-label", "revision": 1,
            "name": "Legacy label", "reference_prefix": "U", "default_value": "Legacy",
            "terminals": [{"id":"1","electrical_type":"passive"}],
            "units": [{"id":"main","pins":[{"terminal":"1","at_nm":[-6 * GRID_NM,0]}],
                       "drawing":[{"type":"text","at_nm":[-6 * GRID_NM,0],"text":label,"align":"start"}]}]
        })
        .to_string(),
    )
    .unwrap();
    let symbol = SymbolPlacement::preview(Arc::new(definition), 0, Default::default());
    let mut session = Session::default();
    session.execute("project.new", &json!({"name":"Legacy label culling"})).unwrap();
    let project = session.snapshot().unwrap();
    let ctx = egui::Context::default();
    pcbcraft_chrome::fonts::install(&ctx);
    let step = theme::SCHEMATIC_GRID_SPACING;
    let rect = Rect::from_min_size(Pos2::ZERO, vec2(400., 200.));
    let visible = rect.expand((step * 5.).max(theme::SCHEMATIC_FIT_MARGIN));
    let center = pos2(2., rect.center().y);
    assert!(center.x + grid_bounds(symbol.unit_definition(), 0, false).right() * step < visible.left());

    for _ in 0..2 {
        ctx.begin_pass(egui::RawInput::default());
        let painter = ctx.layer_painter(egui::LayerId::background()).with_clip_rect(rect);
        let graphics = visible_symbol_graphics(&ctx, &project, &symbol, center, visible, step).expect("label ink reaches the canvas");
        paint_symbol(&painter, graphics, center, step, 0, false, Stroke::new(1., egui::Color32::WHITE), egui::Color32::BLACK);
        let mut output = ctx.end_pass();
        output.textures_delta.clear();
        assert!(output.shapes.iter().any(|entry| matches!(&entry.shape, egui::Shape::Text(text)
            if text.galley.job.text == label && text.visual_bounding_rect().intersects(rect))));
    }
    let hidden_step = theme::SCHEMATIC_MIN_GRID_SPACING * 0.5;
    assert!(visible_symbol_graphics(&ctx, &project, &symbol, pos2(-100., center.y), visible, hidden_step).is_none());
}

/// A Do not populate part keeps its pose and wiring but is painted in dimmed ink, with a thin
/// cross in the full ink corner to corner over its body's pick bounds and a `DNP` tag after its
/// reference. The same part fitted gets none of these marks.
#[test]
fn do_not_populate_part_is_dimmed_crossed_and_tagged() {
    let mut session = Session::default();
    session.execute("project.new", &json!({"name": "Fitting"})).unwrap();
    session
        .execute("schematic.place_symbol", &json!({"definition": "resistor", "x_nm": 0, "y_nm": 0, "expected_revision": session.revision()}))
        .unwrap();
    let ctx = egui::Context::default();
    pcbcraft_chrome::fonts::install(&ctx);
    let rect = Rect::from_min_size(Pos2::ZERO, vec2(800., 600.));
    let paint = |project: &Project| {
        let mut camera = Camera::default();
        let region = [Point { x_nm: -10_160_000, y_nm: -7_620_000 }, Point { x_nm: 10_160_000, y_nm: 7_620_000 }];
        camera.frame_sheet(project, Some(region), rect, 4.0);
        assert!(camera.unit_step() >= theme::SCHEMATIC_MIN_GRID_SPACING, "fields are drawn at this zoom");
        ctx.begin_pass(egui::RawInput { screen_rect: Some(rect), ..Default::default() });
        let painter = ctx.layer_painter(egui::LayerId::background());
        let display = Display {
            opacity: 0,
            outside_paper: false,
            appearance: pcbcraft_chrome::paper::Appearance::default(),
            hatch_unconfirmed_previews: false,
        };
        let appearances = Draft::default().appearances(project, 0, true);
        sheet::Sheet { painter: &painter, project, camera: &camera, rect, display, appearances: &appearances }.saved();
        let mut output = ctx.end_pass();
        output.textures_delta.clear();
        let body = dnp::cross_rect(&project.symbols()[0], camera.screen(project.symbols()[0].position, rect), camera.unit_step());
        (output.shapes.into_iter().map(|clipped| clipped.shape).collect::<Vec<_>>(), body)
    };
    let text = Tokens::drawing().text;
    // Thin full-ink segments within the body; the paper frame lies far outside it.
    let crosses = |shapes: &[egui::Shape], body: Rect| -> Vec<[Pos2; 2]> {
        shapes
            .iter()
            .filter_map(|shape| match shape {
                egui::Shape::LineSegment { points, stroke }
                    if stroke.width == theme::SCHEMATIC_DNP_CROSS_STROKE
                        && stroke.color == text
                        && points.iter().all(|point| body.expand(1.).contains(*point)) =>
                {
                    Some(*points)
                }
                _ => None,
            })
            .collect()
    };
    let texts = |shapes: &[egui::Shape]| -> Vec<(String, egui::Color32, Rect)> {
        shapes
            .iter()
            .filter_map(|shape| match shape {
                egui::Shape::Text(text) => Some((text.galley.job.text.clone(), text.fallback_color, text.visual_bounding_rect())),
                _ => None,
            })
            .collect()
    };

    let fitted = session.snapshot().unwrap();
    let reference = fitted.component(&fitted.symbols()[0]).unwrap().reference().to_owned();
    let (shapes, body) = paint(&fitted);
    assert!(crosses(&shapes, body).is_empty(), "a fitted part is not crossed");
    assert!(texts(&shapes).iter().all(|(shown, ..)| shown != dnp::TAG), "a fitted part has no tag");
    assert!(texts(&shapes).iter().any(|(shown, color, _)| *shown == reference && *color == text), "a fitted reference keeps its ink");

    let symbol = fitted.symbols()[0].id();
    let part = fitted.component(&fitted.symbols()[0]).unwrap();
    let mut metadata = part.metadata.clone();
    metadata.attributes.do_not_populate = true;
    session
        .execute(
            pcbcraft_engine::SET_SYMBOL_FIELDS,
            &json!({"symbol": symbol, "reference": reference, "value": part.value(), "metadata": metadata, "expected_revision": session.revision()}),
        )
        .unwrap();
    let unfitted = session.snapshot().unwrap();
    let (shapes, body) = paint(&unfitted);
    let mut cross = crosses(&shapes, body);
    cross.sort_by(|a, b| a[0].y.total_cmp(&b[0].y));
    assert_eq!(cross, vec![[body.left_top(), body.right_bottom()], [body.left_bottom(), body.right_top()]], "a cross over the body");
    let texts = texts(&shapes);
    let dimmed = dnp::ink(text, true, false);
    assert_ne!(dimmed, text);
    let (_, _, shown) = texts.iter().find(|(shown, color, _)| *shown == reference && *color == dimmed).expect("the reference is dimmed");
    let (_, tag_color, tag) = texts.iter().find(|(shown, ..)| shown == dnp::TAG).expect("a DNP tag");
    assert_eq!(*tag_color, text, "the tag keeps the full ink");
    assert!(!tag.intersects(body) && !shown.intersects(body), "the cross {body:?} clears {shown:?} and {tag:?}");
    assert!(tag.left() >= shown.right() && (tag.center().y - shown.center().y).abs() < shown.height(), "{tag:?} follows {shown:?}");
}

/// A symbol of pins alone has no drawing to cross. Its cross takes the square that automatic
/// field placement assumes, so even a long reference and the value stay clear of it.
#[test]
fn the_cross_of_a_symbol_without_a_drawing_stays_off_its_text() {
    use pcbcraft_engine::library;
    let mut session = Session::default();
    session.execute("project.new", &json!({"name": "Pins only"})).unwrap();
    let manifest = json!({"format":"pcbcraft-library/1","id":"pins-only","name":"Pins only","license":"MIT OR Apache-2.0"});
    let symbol = json!({"format":library::SYMBOL_FORMAT_V4,"id":"bare","revision":1,"name":"Bare","reference_prefix":"U","default_value":"Bare value",
        "terminals":[{"id":"1","electrical_type":"passive"},{"id":"2","electrical_type":"passive"}],
        "units":[{"id":"main","drawing":[],"pins":[{"terminal":"1","at_nm":[-GRID_NM,0]},{"terminal":"2","at_nm":[GRID_NM,0]}]}]});
    let documents = json!({"library.json":manifest.to_string(),"symbols/bare.json":symbol.to_string()});
    session.execute("library.load_source", &json!({"source":"pins-only","documents":documents})).unwrap();
    let digest = library::sources::symbol_digest(&session.libraries().latest_symbol("pins-only", "bare").unwrap()).unwrap();
    session
        .execute(
            "schematic.place_symbol",
            &json!({"library":"pins-only","definition":"bare","definition_revision":1,"definition_digest":digest,"x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    let placed = session.snapshot().unwrap();
    let part = placed.component(&placed.symbols()[0]).unwrap();
    let mut metadata = part.metadata.clone();
    metadata.attributes.do_not_populate = true;
    session
        .execute(
            pcbcraft_engine::SET_SYMBOL_FIELDS,
            &json!({"symbol":placed.symbols()[0].id(),"reference":"U123456789","value":part.value(),"metadata":metadata,"expected_revision":session.revision()}),
        )
        .unwrap();
    let project = session.snapshot().unwrap();
    assert!(project.symbols()[0].unit_definition().drawing.is_empty());

    let ctx = egui::Context::default();
    pcbcraft_chrome::fonts::install(&ctx);
    let rect = Rect::from_min_size(Pos2::ZERO, vec2(800., 600.));
    let mut camera = Camera::default();
    let region = [Point { x_nm: -10_160_000, y_nm: -7_620_000 }, Point { x_nm: 10_160_000, y_nm: 7_620_000 }];
    camera.frame_sheet(&project, Some(region), rect, 4.0);
    ctx.begin_pass(egui::RawInput { screen_rect: Some(rect), ..Default::default() });
    let painter = ctx.layer_painter(egui::LayerId::background());
    let display =
        Display { opacity: 0, outside_paper: false, appearance: pcbcraft_chrome::paper::Appearance::default(), hatch_unconfirmed_previews: false };
    let appearances = Draft::default().appearances(&project, 0, true);
    sheet::Sheet { painter: &painter, project: &project, camera: &camera, rect, display, appearances: &appearances }.saved();
    let mut output = ctx.end_pass();
    output.textures_delta.clear();
    let cross = dnp::cross_rect(&project.symbols()[0], camera.screen(project.symbols()[0].position, rect), camera.unit_step());
    assert!(cross.width() > camera.unit_step() && cross.height() > camera.unit_step(), "the cross stays visible: {cross:?}");
    for diagonal in [[cross.left_top(), cross.right_bottom()], [cross.left_bottom(), cross.right_top()]] {
        let painted = output.shapes.iter().any(|clipped| {
            matches!(&clipped.shape, egui::Shape::LineSegment { points, stroke }
                if *points == diagonal && stroke.width == theme::SCHEMATIC_DNP_CROSS_STROKE)
        });
        assert!(painted, "{diagonal:?} is drawn");
    }
    for shown in ["U123456789", "Bare value", dnp::TAG] {
        let text = output.shapes.iter().find_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) if text.galley.job.text == shown => Some(text.visual_bounding_rect()),
            _ => None,
        });
        let text = text.unwrap_or_else(|| panic!("{shown} is drawn"));
        assert!(!text.intersects(cross), "{shown} at {text:?} clears {cross:?}");
    }
}
