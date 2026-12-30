use super::*;
use pcbcraft_engine::Session;
use serde_json::json;

const MM: i64 = 1_000_000;

/// Run one edit at the current revision.
fn run(s: &mut Session, command: &str, mut params: serde_json::Value) {
    params["expected_revision"] = json!(s.revision());
    s.execute(command, &params).unwrap_or_else(|error| panic!("{command}: {error}"));
}

/// A sheet with every kind of object an agent has to see: parts with text, a wire, a net label, a
/// no-connect mark, a note and a drawn rectangle.
fn sheet() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name": "Picture"})).unwrap();
    let g = GRID_NM;
    run(&mut s, "schematic.place_symbol", json!({"definition": "resistor", "x_nm": 0, "y_nm": 0}));
    run(&mut s, "schematic.place_symbol", json!({"definition": "capacitor", "x_nm": 20 * g, "y_nm": 0, "rotation": 90}));
    let (pins, part) = {
        let project = s.project().unwrap();
        let [a, b] = project.symbols() else { panic!("two symbols") };
        ([a.id(), b.id()], b.component_id())
    };
    run(&mut s, "schematic.connect_pins", json!({"from": {"symbol": pins[0], "terminal": "2"}, "to": {"symbol": pins[1], "terminal": "1"}}));
    run(&mut s, "schematic.set_no_connect", json!({"target": {"part": part, "terminal": "2"}, "marked": true}));
    run(&mut s, "schematic.place_net_label", json!({"name": "OUT", "x_nm": 30 * g, "y_nm": 10 * g, "style": "global"}));
    run(&mut s, "schematic.place_text", json!({"text": "Check this", "x_nm": -10 * g, "y_nm": 12 * g}));
    let corner = |x: i64, y: i64| json!({"x_nm": x * g, "y_nm": y * g});
    run(&mut s, "schematic.place_graphic", json!({"shape": {"kind": "rectangle", "start": corner(-12, -8), "end": corner(28, 16)}}));
    s
}

fn begin(ctx: &egui::Context) -> egui::RawInput {
    pcbcraft_chrome::install(ctx);
    pcbcraft_chrome::theme::apply_theme(ctx, false, None);
    egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200., 800.))), ..Default::default() }
}

fn shapes(mut output: egui::FullOutput) -> Vec<egui::epaint::ClippedShape> {
    output.textures_delta.clear();
    output.shapes.retain(|shape| !matches!(shape.shape, egui::Shape::Noop));
    output.shapes
}

/// The picture is the editor's own drawing: for one view, the same shapes, text and arcs in the
/// same order as an editor canvas with nothing selected.
#[test]
fn a_picture_paints_what_the_editor_paints() {
    let session = sheet();
    let project = session.snapshot().unwrap();
    let mut camera = Camera::default();
    camera.frame_sheet(&project, None, Rect::from_min_size(Pos2::ZERO, vec2(1200., 800.)), 4.0);

    let editor = egui::Context::default();
    let input = begin(&editor);
    let display = Display { opacity: 0, outside_paper: false, appearance: Default::default(), hatch_unconfirmed_previews: false };
    let mut view = camera.clone();
    let mut canvas = Rect::NOTHING;
    let shown = shapes(editor.run_ui(input, |ui| {
        canvas = ui.available_rect_before_wrap();
        let _ = show(
            ui,
            &project,
            &Default::default(),
            "",
            session.revision(),
            crate::editor_view::ViewId(1),
            &mut view,
            &mut OverlapCache::default(),
            &mut PreviewCache::default(),
            None,
            &Selection::default(),
            None,
            false,
            None,
            &Selection::default(),
            None,
            &[],
            &[],
            Default::default(),
            true,
            true,
            &mut crate::nav_mode::NavToggleState::default(),
            false,
            Navigation::default(),
            display,
            true,
            false,
            pcbcraft_chrome::units::Unit::Mil,
            &Draft::default(),
            "Schematic canvas",
            None,
            &crate::keymap::Keymap::default(),
            None,
            false,
            &Default::default(),
        );
    }));

    let picture = egui::Context::default();
    picture.begin_pass(begin(&picture));
    paint(&picture.layer_painter(egui::LayerId::background()).with_clip_rect(canvas), &project, &camera, canvas);
    let painted = shapes(picture.end_pass());
    assert!(painted.len() > 40, "{} shapes", painted.len());
    assert_eq!(painted.len(), shown.len());
    for (index, (painted, shown)) in painted.iter().zip(&shown).enumerate() {
        assert_eq!(painted, shown, "shape {index}");
    }
}

/// A region fills the image and is reported with the margin its proportions leave; the whole
/// sheet is framed without one.
#[test]
fn a_region_is_framed_exactly_and_reported() {
    let project = sheet().snapshot().unwrap();
    let region = [Point { x_nm: -10 * MM, y_nm: -10 * MM }, Point { x_nm: 30 * MM, y_nm: 10 * MM }];
    let close = |shown: [Point; 2], expected: [i64; 4]| {
        let shown = [shown[0].x_nm, shown[0].y_nm, shown[1].x_nm, shown[1].y_nm];
        assert!(shown.iter().zip(expected).all(|(a, b)| a.abs_diff(b) < 20_000), "{shown:?} {expected:?}");
    };
    // Twice as wide as high, so a square image shows more above and below.
    let wide = render_sheet(&project, Some(region), [400, 200], false).unwrap();
    close(wide.region, [-10 * MM, -10 * MM, 30 * MM, 10 * MM]);
    assert!(wide.component_text);
    let square = render_sheet(&project, Some(region), [200, 200], false).unwrap();
    close(square.region, [-10 * MM, -20 * MM, 30 * MM, 20 * MM]);

    let whole = render_sheet(&project, None, DEFAULT_SIZE, false).unwrap();
    let [min, max] = project.page().unwrap().corners();
    assert!(whole.region[0].x_nm < min.x_nm && whole.region[0].y_nm < min.y_nm);
    assert!(whole.region[1].x_nm > max.x_nm && whole.region[1].y_nm > max.y_nm);
    assert!(whole.component_text, "the default size reads on A4");
    assert!(!render_sheet(&project, None, [400, 283], false).unwrap().component_text);

    for region in [[region[1], region[0]], [region[0], region[0]]] {
        assert!(render_sheet(&project, Some(region), [200, 200], false).is_err());
    }
}

/// However small the image is, it shows all of the requested area.
#[test]
fn small_pictures_show_everything() {
    let project = sheet().snapshot().unwrap();
    let page = project.page().unwrap().corners();
    let large = [Point { x_nm: -900 * MM, y_nm: -900 * MM }, Point { x_nm: 900 * MM, y_nm: 900 * MM }];
    for size in [[64, 64], [8, 8], [1, 1]] {
        for (region, all) in [(Some(large), large), (None, page)] {
            let [min, max] = render_sheet(&project, region, size, false).unwrap().region;
            // Single precision leaves the edges within a thousandth of the area.
            let slack = (max.x_nm - min.x_nm) / 1000;
            assert!(min.x_nm <= all[0].x_nm + slack && min.y_nm <= all[0].y_nm + slack, "{size:?} {min:?} {all:?}");
            assert!(max.x_nm >= all[1].x_nm - slack && max.y_nm >= all[1].y_nm - slack, "{size:?} {max:?} {all:?}");
        }
    }
}

/// A source's value is drawn beside it, as in an editor without simulation settings.
#[test]
fn source_values_are_drawn() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name": "Source"})).unwrap();
    let source = s.libraries().latest_symbol("simulation", "voltage-source").unwrap();
    let digest = pcbcraft_engine::library::sources::symbol_digest(&source).unwrap();
    run(
        &mut s,
        "schematic.place_symbol",
        json!({"library": "simulation", "definition": "voltage-source", "definition_revision": source.revision(),
            "definition_digest": digest, "x_nm": 0, "y_nm": 0}),
    );
    let project = s.snapshot().unwrap();
    let ctx = egui::Context::default();
    ctx.begin_pass(begin(&ctx));
    let rect = Rect::from_min_size(Pos2::ZERO, vec2(400., 400.));
    paint(&ctx.layer_painter(egui::LayerId::background()), &project, &Camera::default(), rect);
    let drawn = shapes(ctx.end_pass());
    assert!(drawn.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text().contains("Pulse 0–5 V"))));
}

/// Both themes draw ink on their own paper, and the same input gives the same pixels.
#[test]
fn pictures_are_repeatable_in_both_themes() {
    let project = sheet().snapshot().unwrap();
    let region = Some([Point { x_nm: -15 * MM, y_nm: -10 * MM }, Point { x_nm: 45 * MM, y_nm: 20 * MM }]);
    let [light, dark] = [false, true].map(|dark| render_sheet(&project, region, [600, 300], dark).unwrap().image);
    assert_eq!(render_sheet(&project, region, [600, 300], false).unwrap().image, light);
    let brightness =
        |image: &Image| image.rgba().as_chunks::<4>().0.iter().map(|[r, g, b, _]| u64::from(*r) + u64::from(*g) + u64::from(*b)).sum::<u64>();
    assert!(brightness(&light) > brightness(&dark));
}

/// A region as wide as the coordinate range is framed whole: each edge lands on the picture's.
#[test]
fn the_widest_region_is_framed_whole() {
    let session = sheet();
    let project = session.snapshot().unwrap();
    let rect = Rect::from_min_size(Pos2::ZERO, vec2(400., 400.));
    let corner = |nm| Point { x_nm: nm, y_nm: nm };
    let mut camera = Camera::default();
    camera.frame_sheet(&project, Some([corner(-REGION_LIMIT_NM), corner(REGION_LIMIT_NM)]), rect, 4.0);
    for (nm, edge) in [(-REGION_LIMIT_NM, 0.), (REGION_LIMIT_NM, 400.)] {
        let at = camera.screen(corner(nm), rect);
        assert!((at.x - edge).abs() < 1. && (at.y - edge).abs() < 1., "{at:?}");
    }
}

/// A name moved far from its label or symbol is in the picture, whichever way its owner is turned.
#[test]
fn names_far_from_their_owner_are_framed() {
    let offset = json!({"x_nm": 900 * MM, "y_nm": 300 * MM});
    let text = json!({"offset": offset, "visible": true, "show_name": false, "rotation": 0, "align": "start", "height_nm": 5 * MM});
    let rect = Rect::from_min_size(Pos2::ZERO, vec2(1200., 800.));
    let framed = |session: &Session| {
        let project = session.snapshot().unwrap();
        let mut camera = Camera::default();
        camera.frame_sheet(&project, None, rect, 4.0);
        (project, camera)
    };
    // The last name is a short variable for a long text.
    for (rotation, written) in [(0, "FAR_AWAY"), (90, "FAR_AWAY"), (180, "FAR_AWAY"), (270, "FAR_AWAY"), (0, "${SIGNAL}")] {
        let mut session = sheet();
        run(&mut session, pcbcraft_engine::parameters::SET, json!({"scope": "project", "name": "SIGNAL", "value": "W".repeat(100)}));
        let label = json!({"name": written, "x_nm": 0, "y_nm": 20 * GRID_NM, "style": "local", "rotation": rotation, "text": text});
        run(&mut session, "schematic.place_net_label", label);
        let (project, camera) = framed(&session);
        let label = project.net_labels().iter().find(|label| label.name == written).unwrap();
        let ctx = egui::Context::default();
        let mut name = None;
        shapes(ctx.run_ui(begin(&ctx), |ui| {
            let (at, step) = (camera.screen(label.at, rect), camera.unit_step());
            let (style, text) = (crate::net_labels::visual(label), crate::net_labels::visual_text(label, step));
            name =
                pcbcraft_chrome::net_label::name_ink(ui.painter(), at, &project.resolved_net_name(&label.name), style, rotation, step, text.as_ref());
        }));
        let bounds = name.unwrap().bounds;
        assert!(rect.contains_rect(bounds), "{written} turned {rotation}: {bounds:?}");
    }
    let mut session = sheet();
    let symbol = session.project().unwrap().symbols()[0].id();
    run(&mut session, pcbcraft_engine::SET_SYMBOL_FIELDS, json!({"symbol": symbol, "field_layout": {"reference": text}}));
    let (project, camera) = framed(&session);
    let at = project.symbols()[0].position;
    let moved = camera.screen(Point { x_nm: at.x_nm + 900 * MM, y_nm: at.y_nm + 300 * MM }, rect);
    assert!(rect.contains(moved), "{moved:?}");
}

/// A region that reaches past where anything can be placed is refused on either axis.
#[test]
fn a_region_off_the_sheet_is_refused() {
    let session = sheet();
    let project = session.snapshot().unwrap();
    let at = |x_nm, y_nm| Point { x_nm, y_nm };
    let past = REGION_LIMIT_NM + 1;
    for region in [[at(0, 0), at(past, 1)], [at(0, -past), at(1, 0)], [at(i64::MAX - 1_000_000, 0), at(i64::MAX, 1)], [at(i64::MIN, 0), at(0, 1)]] {
        let refused = render_sheet(&project, Some(region), [40, 40], false).unwrap_err();
        assert!(refused.contains("within 1000 mm"), "{refused}");
    }
}

/// A drawn shape without its place on the screen: its kind, colours, widths, text and size.
fn appearance(shape: &egui::Shape) -> String {
    match shape {
        egui::Shape::Text(text) => format!("text {:?} {:?} {:?}", text.galley.text(), text.galley.size(), text.angle),
        other => {
            let bounds = other.visual_bounding_rect();
            format!("{:?} {:.0} {:.0}", std::mem::discriminant(other), bounds.width(), bounds.height())
        }
    }
}

/// For every bundled symbol, the picture of its definition has the shapes that a sheet paints for a
/// new placement of it, in
/// the same order.
#[test]
fn a_symbol_picture_paints_what_a_new_placement_shows() {
    for definition in pcbcraft_engine::library::basic_components().symbols().iter().map(|symbol| symbol.id.as_str()) {
        let mut s = Session::default();
        s.apply("project.new", &json!({"name": "Symbol"})).unwrap();
        run(&mut s, "schematic.place_symbol", json!({"definition": definition, "x_nm": 0, "y_nm": 0}));
        let project = s.snapshot().unwrap();
        let placed = &project.symbols()[0];
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(1600., 1600.));
        let mut camera = Camera::default();
        camera.frame_sheet(&project, Some([Point { x_nm: -80 * MM, y_nm: -80 * MM }, Point { x_nm: 80 * MM, y_nm: 80 * MM }]), rect, 4.0);
        let step = camera.unit_step();
        let draw = |paint: &dyn Fn(&Painter)| {
            let ctx = egui::Context::default();
            ctx.begin_pass(begin(&ctx));
            paint(&ctx.layer_painter(egui::LayerId::background()).with_clip_rect(rect));
            shapes(ctx.end_pass()).iter().map(|shape| appearance(&shape.shape)).collect::<Vec<_>>()
        };
        let editor = draw(&|painter| super::paint(painter, &project, &camera, rect));
        let reference = project.component(placed).unwrap().reference().to_owned();
        let picture = draw(&|painter| paint_definition(painter, placed, &reference, rect.center(), step));
        assert!(picture.len() > 3, "{definition}: {picture:?}");
        assert!(editor.windows(picture.len()).any(|shapes| shapes == picture), "{definition}: {picture:?}\n{editor:?}");
    }
}

/// Every pin of every bundled unit is inside the picture, whose region uses the
/// definition's coordinates.
#[test]
fn every_bundled_symbol_is_framed_whole() {
    let definitions = pcbcraft_engine::library::basic_components().symbols();
    assert!(definitions.len() > 20);
    for definition in definitions {
        for unit in definition.units() {
            let picture = render_symbol(definition, unit.unit_id(), [200, 150], false).unwrap();
            let [min, max] = picture.region;
            assert!(
                unit.pins()
                    .iter()
                    .all(|pin| { (min.x_nm..=max.x_nm).contains(&pin.offset.x_nm) && (min.y_nm..=max.y_nm).contains(&pin.offset.y_nm) }),
                "{} {}: {:?}",
                definition.id,
                unit.unit_id(),
                picture.region
            );
            let (width, height) = ((max.x_nm - min.x_nm) as f64, (max.y_nm - min.y_nm) as f64);
            assert!((width / height - 200. / 150.).abs() < 1e-3, "{}", definition.id);
        }
    }
}

/// A small picture says that it has no text, and an unknown unit is refused with the known ones.
#[test]
fn a_symbol_picture_reports_missing_text_and_units() {
    let definition = pcbcraft_engine::library::basic_components().symbol("resistor").unwrap();
    let unit = definition.unit_id();
    assert!(render_symbol(definition, unit, DEFAULT_SYMBOL_SIZE, false).unwrap().symbol_text);
    assert!(!render_symbol(definition, unit, [20, 20], false).unwrap().symbol_text);
    let refused = render_symbol(definition, "gate-z", [20, 20], false).unwrap_err();
    assert!(refused.contains("gate-z") && refused.contains(unit), "{refused}");
    assert!(render_symbol(definition, unit, [0, 20], false).is_err());
}

/// Long drawing text, whose font has a minimum size, still fits at the scale that is painted. When
/// no readable scale fits it, the picture says that it has no text.
#[test]
fn long_drawing_text_fits_at_the_painted_scale() {
    let file = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../libraries/basic-components/symbols/op-amp.json"));
    let manifest = json!({"format": "pcbcraft-library/1", "id": "long-text", "name": "Long text", "license": "CC0-1.0"}).to_string();
    let mut readable = Vec::new();
    for length in [1, 8, 16] {
        let long = file.replace(r#""text": "+""#, &format!(r#""text": "{}""#, "W".repeat(length)));
        let library = pcbcraft_engine::library::Library::load(&manifest, &[("op-amp.json", &long)]);
        let definition = library.symbols().first().unwrap_or_else(|| panic!("{:?}", library.problems()));
        let symbol = SymbolPlacement::preview_unit(definition.clone(), "main", 0, Default::default()).unwrap();
        for size in [vec2(800., 600.), vec2(120., 600.), vec2(300., 60.)] {
            let ctx = egui::Context::default();
            ctx.begin_pass(begin(&ctx));
            let painter = ctx.layer_painter(egui::LayerId::background());
            let (step, extent) = fit_symbol(&painter, &symbol, "U?", size);
            assert_eq!(symbol_extent(&painter, &symbol, "U?", step), extent, "{length} {size:?}");
            assert!(extent.width() * step <= size.x && extent.height() * step <= size.y, "{length} {size:?}: {extent:?} at {step}");
            let _ = shapes(ctx.end_pass());
            let picture = render_symbol(definition, "main", [size.x as u32, size.y as u32], false).unwrap();
            assert_eq!(picture.symbol_text, step >= theme::SCHEMATIC_MIN_GRID_SPACING, "{length} {size:?}");
            readable.push(picture.symbol_text);
        }
    }
    assert!(readable.contains(&true) && readable.contains(&false), "{readable:?}");
}
