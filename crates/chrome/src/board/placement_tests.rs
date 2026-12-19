use super::*;
use egui::pos2;

/// Shapes `paint` submits on a 400 by 400 screen, before tessellation.
fn painted(paint: impl Fn(&Painter)) -> Vec<Shape> {
    let ctx = egui::Context::default();
    crate::install(&ctx);
    let raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400., 400.))), ..Default::default() };
    let mut out = ctx.run_ui(raw, |ui| paint(ui.painter()));
    out.textures_delta.clear();
    out.shapes.into_iter().map(|clipped| clipped.shape).collect()
}

/// The ends of each dash that lies wholly on the 400 point screen.
fn on_screen(shapes: &[Shape]) -> Vec<[Pos2; 2]> {
    shapes
        .iter()
        .filter_map(|shape| match shape {
            Shape::LineSegment { points, .. } if points.iter().all(|point| (0. ..=400.).contains(&point.x)) => Some(*points),
            _ => None,
        })
        .collect()
}

/// A relation far longer than the canvas, as between distant picks at deep zoom, makes only
/// the dashes near the screen.
#[test]
fn a_long_relation_dashes_only_its_visible_part() {
    let shapes = painted(|p| placement_relation(p, pos2(-3_686_400., 200.), pos2(3_686_400., 200.)));
    assert!(shapes.len() < 100, "{} dashes for a 400 point canvas", shapes.len());
}

/// Clipping keeps the dash pattern where the whole line puts it.
#[test]
fn a_clipped_relation_keeps_its_dash_phase() {
    let (a, b) = (pos2(-703.5, 200.), pos2(1_003., 200.));
    let clipped = on_screen(&painted(|p| placement_relation(p, a, b)));
    let whole = on_screen(&Shape::dashed_line(&[a, b], relation_stroke(), 4., 3.));
    assert!(!whole.is_empty());
    assert_eq!(clipped.len(), whole.len());
    for (clipped, whole) in clipped.iter().zip(&whole) {
        assert!(clipped[0].distance(whole[0]) < 0.01 && clipped[1].distance(whole[1]) < 0.01, "{clipped:?} against {whole:?}");
    }
}

/// The value backing comes from the canvas palette, as its ink does, so a light canvas in the dark
/// interface (the default) keeps the value readable.
#[test]
fn dimension_label_backing_follows_the_canvas_scheme() {
    canvas_scheme::apply(Some(canvas_scheme::light()));
    let line = [pos2(50., 200.), pos2(250., 200.)];
    let shapes = painted(|p| placement_dimension(p, line, line, vec2(0., -18.), "10 mm", true));
    let fill = shapes.iter().find_map(|shape| match shape {
        Shape::Rect(rect) => Some(rect.fill),
        _ => None,
    });
    canvas_scheme::apply(None);
    assert_eq!(fill, Some(canvas_scheme::light().background.gamma_multiply(0.85)));
}

/// Over copper in the error colour, the tie's dashes lie on an opaque strip and its label on an opaque chip,
/// both in the canvas background.
#[test]
fn a_decoupling_tie_stays_readable_over_copper() {
    let shapes = painted(|p| decoupling_tie(p, pos2(50., 200.), pos2(250., 200.), "1 mm", true));
    let background = canvas_scheme::active().background;
    assert!(background.is_opaque());
    let strip =
        shapes.iter().position(|shape| matches!(shape, Shape::LineSegment { stroke, .. } if stroke.color == background && stroke.width > 1.5));
    let dash =
        shapes.iter().position(|shape| matches!(shape, Shape::LineSegment { stroke, .. } if stroke.color == canvas_scheme::active().drc_error));
    assert!(strip.is_some() && strip < dash, "the strip lies behind the dashes");
    assert!(shapes.iter().any(|shape| matches!(shape, Shape::Rect(rect) if rect.fill == background)));
}
