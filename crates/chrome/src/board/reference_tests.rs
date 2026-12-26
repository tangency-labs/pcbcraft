use super::*;
use egui::{epaint::ClippedShape, pos2};

/// Run `paint` once on a fresh, fully installed context and return the submitted shapes.
fn painted(mut paint: impl FnMut(&Painter)) -> Vec<ClippedShape> {
    let ctx = egui::Context::default();
    crate::install(&ctx);
    let raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800., 600.))), ..Default::default() };
    let mut out = ctx.run_ui(raw, |ui| paint(ui.painter()));
    out.textures_delta.clear();
    std::mem::take(&mut out.shapes)
}

/// Screen-space layout boxes (full line height, not glyph ink) of every text shape spelling `text`.
fn text_rects(shapes: &[ClippedShape], text: &str) -> Vec<Rect> {
    shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            egui::Shape::Text(shape) if shape.galley.text() == text => {
                let rotation = egui::emath::Rot2::from_angle(shape.angle);
                let rect = shape.galley.rect;
                let corners = [rect.left_top(), rect.right_top(), rect.left_bottom(), rect.right_bottom()];
                Some(Rect::from_points(&corners.map(|point| shape.pos + rotation * point.to_vec2())))
            }
            _ => None,
        })
        .collect()
}

/// The hover outline, hit area and visibility cull use the bounds the painter draws into, at
/// every zoom-dependent size, so a grown label is never clipped, missed or outlined off-text.
#[test]
fn reference_hit_bounds_follow_the_painted_label_at_every_size() {
    let body = Rect::from_min_size(pos2(300., 300.), vec2(60., 30.));
    for size in [12., 18., 27.] {
        for angle in [0., std::f32::consts::FRAC_PI_2, -std::f32::consts::FRAC_PI_2, 0.6] {
            let reference = EditorReference { text: "R20", shift: vec2(5., -3.), size, angle };
            let mut hit = Rect::NOTHING;
            let shapes = painted(|p| {
                hit = footprint_reference_bounds(p, body, reference);
                footprint_in_bounds(p, &[], &[], reference, body.center(), copper_color(Some(true)), false, false, false, body, None, None);
            });
            let drawn = text_rects(&shapes, "R20");
            assert_eq!(drawn.len(), 1, "size {size}: one reference label");
            let drawn = drawn[0];
            for (actual, expected) in [(hit.min, drawn.min), (hit.max, drawn.max)] {
                assert!((actual - expected).length() < 0.01, "size {size}: hit {hit:?} vs drawn {drawn:?}");
            }
            assert!(hit.height() >= size, "size {size}: the label must grow with its font, got {hit:?}");
        }
    }
}

/// The label never shrinks below the body font, grows with zoom up to a limit, and lands on
/// whole points so zoom steps reuse egui's laid-out text.
#[test]
fn editor_reference_size_is_bounded_whole_and_monotonic() {
    let body = Tokens::get().font_body;
    let mut previous = 0.;
    for step in 0..=400 {
        let px_per_mm = step as f32 * 0.5;
        let size = editor_reference_size(px_per_mm);
        assert!(size >= body, "{px_per_mm} px/mm: {size} is below the body font");
        assert_eq!(size, size.round(), "{px_per_mm} px/mm: {size} is not a whole point size");
        assert!(size >= previous, "{px_per_mm} px/mm: {size} shrank from {previous}");
        previous = size;
    }
    assert!(previous > body, "close zoom must enlarge the label");
    assert_eq!(editor_reference_size(10_000.), previous, "the size stops at its upper limit");
    assert_eq!(editor_reference_size(0.), body, "far zoom keeps the body font");
}
