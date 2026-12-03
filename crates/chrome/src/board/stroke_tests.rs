use super::*;
use egui::{Mesh, epaint::Primitive, pos2};

/// Tessellate what `paint` submits through egui's own pipeline and return the meshes.
fn meshes(paint: impl Fn(&Painter)) -> Vec<Mesh> {
    let ctx = egui::Context::default();
    crate::install(&ctx);
    let raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400., 400.))), ..Default::default() };
    let mut out = ctx.run_ui(raw, |ui| paint(ui.painter()));
    out.textures_delta.clear();
    ctx.tessellate(out.shapes, out.pixels_per_point)
        .into_iter()
        .filter_map(|clipped| match clipped.primitive {
            Primitive::Mesh(mesh) => Some(mesh),
            Primitive::Callback(_) => None,
        })
        .collect()
}

/// Distance from `point` to the segment `a`–`b`.
fn segment_distance(point: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let t = ((point - a).dot(ab) / ab.length_sq()).clamp(0., 1.);
    (point - (a + ab * t)).length()
}

/// Whether `point` lies in a triangle whose three vertices all carry the opaque ink.
fn covered(meshes: &[Mesh], point: Pos2, ink: Color32) -> bool {
    meshes.iter().any(|mesh| {
        mesh.indices.as_chunks::<3>().0.iter().any(|tri| {
            let v = tri.map(|i| mesh.vertices[i as usize]);
            if v.iter().any(|v| v.color != ink) {
                return false;
            }
            let side = |a: Pos2, b: Pos2| (b - a).x * (point - a).y - (b - a).y * (point - a).x;
            let s = [side(v[0].pos, v[1].pos), side(v[1].pos, v[2].pos), side(v[2].pos, v[0].pos)];
            s.iter().all(|s| *s >= 0.) || s.iter().all(|s| *s <= 0.)
        })
    })
}

/// A 90° turn painted at physical width matches the round Gerber aperture (#725): opaque ink
/// stays inside the swept stroke, with no miter corner beyond it, and the outer join and both
/// ends are filled close to the stroke radius.
#[test]
fn physical_stroke_turn_matches_the_round_aperture() {
    let ink = Color32::from_rgb(200, 190, 40);
    let points = [pos2(100., 300.), pos2(300., 300.), pos2(300., 100.)];
    let width = 20.;
    let radius = width / 2.;
    let meshes = meshes(|p| physical_stroke(p, &points, false, width, ink));
    let opaque: Vec<_> = meshes.iter().flat_map(|mesh| mesh.vertices.iter()).filter(|v| v.color == ink).collect();
    assert!(!opaque.is_empty());
    for vertex in opaque {
        let distance = segment_distance(vertex.pos, points[0], points[1]).min(segment_distance(vertex.pos, points[1], points[2]));
        assert!(distance <= radius + 0.01, "opaque ink at {:?} lies {distance} from the path, beyond the {radius} stroke radius", vertex.pos);
    }
    let outward = vec2(1., 1.).normalized() * radius * 0.9;
    assert!(covered(&meshes, points[1] + outward, ink), "outer join not filled");
    assert!(covered(&meshes, points[0] - vec2(radius * 0.9, 0.), ink), "start not rounded");
    assert!(covered(&meshes, points[2] - vec2(0., radius * 0.9), ink), "end not rounded");
}
