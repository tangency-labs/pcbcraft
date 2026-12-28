use super::*;
use egui::{Painter, Stroke, pos2};

fn draw(paint: impl FnOnce(&Painter, Rect)) -> Image {
    render([64, 48], true, |ui| paint(ui.painter(), ui.max_rect())).unwrap()
}

/// Filled shapes cover exactly their pixels, clipping cuts them, and the rest keeps the backdrop.
#[test]
fn fills_cover_their_pixels_inside_the_clip() {
    let image = draw(|painter, _| {
        let half = painter.with_clip_rect(Rect::from_min_max(pos2(0., 0.), pos2(20., 48.)));
        half.rect_filled(Rect::from_min_max(pos2(10., 10.), pos2(30., 20.)), 0, Color32::RED);
    });
    let backdrop = pcbcraft_chrome::Tokens::get().backdrop.to_array();
    for (at, expected) in [((15, 15), [255, 0, 0, 255]), ((19, 12), [255, 0, 0, 255]), ((21, 15), backdrop), ((15, 25), backdrop)] {
        assert_eq!(image.pixel(at.0, at.1), Some(expected), "{at:?}");
    }
}

/// Two translucent triangles that share an edge blend every pixel once.
#[test]
fn shared_edges_have_no_seams_or_overlaps() {
    let mut mesh = Mesh::default();
    let color = Color32::from_white_alpha(128);
    for at in [pos2(4., 4.), pos2(60., 7.), pos2(57., 44.), pos2(2., 41.)] {
        mesh.colored_vertex(at, color);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    let mut pixels = Pixels::new([64, 48], Color32::BLACK);
    pixels.mesh(&mesh, Rect::EVERYTHING, None);
    let once = over(shade([&mesh.vertices[0]; 3], [1., 0., 0.], None), Color32::BLACK);
    assert!(pixels.colors.iter().all(|pixel| *pixel == Color32::BLACK || *pixel == once));
    let covered = pixels.colors.iter().filter(|pixel| **pixel == once).count();
    assert!((2000..2200).contains(&covered), "{covered}");
}

/// Text comes from the font texture, in the requested colour.
#[test]
fn text_is_drawn_from_the_font_texture() {
    let image = draw(|painter, rect| {
        painter.rect_filled(rect, 0, Color32::BLACK);
        painter.text(pos2(4., 4.), egui::Align2::LEFT_TOP, "IIII", egui::FontId::proportional(30.), Color32::GREEN);
    });
    let lit = image.rgba().as_chunks::<4>().0.iter().filter(|pixel| pixel[1] > 200).count();
    assert!((60..1500).contains(&lit), "{lit} pixels");
    assert!(image.rgba().as_chunks::<4>().0.iter().all(|[r, _, b, _]| *r == 0 && *b == 0));
}

/// Geometry far outside the image neither fails nor leaks into it, and bad sizes are refused.
#[test]
fn extreme_geometry_and_sizes_are_bounded() {
    let image = draw(|painter, rect| {
        painter.rect_filled(rect, 0, Color32::BLACK);
        painter.line_segment([pos2(-1e7, 24.), pos2(1e7, 24.)], Stroke::new(4., Color32::WHITE));
        painter.line_segment([pos2(-1e7, -1e7), pos2(1e7, -1e7)], Stroke::new(4., Color32::RED));
    });
    assert_eq!(image.pixel(32, 24), Some([255; 4]));
    assert_eq!(image.pixel(32, 40), Some([0, 0, 0, 255]));
    assert!(render([0, 10], true, |_| ()).is_err());
    assert!(render([10, 5000], true, |_| ()).is_err());
}

/// Repeating textures tile across negative and out-of-unit UVs and interpolate across the tile
/// seam, while ordinary clamped textures keep sampling their edge texel.
#[test]
fn texture_wrap_modes_repeat_across_seams_and_preserve_clamp() {
    let tile = ColorImage::new([2, 2], vec![Color32::RED, Color32::GREEN, Color32::BLUE, Color32::WHITE]);
    let repeat = Texture { image: tile.clone(), wrap_mode: TextureWrapMode::Repeat };
    let clamp = Texture { image: tile.clone(), wrap_mode: TextureWrapMode::ClampToEdge };

    // Exact texel centres in negative and >1 tile coordinates wrap periodically under Repeat.
    assert_eq!(sample(&repeat, -3.75, -2.75), [255.0, 0.0, 0.0, 255.0]);
    assert_eq!(sample(&repeat, -3.25, -2.75), [0.0, 255.0, 0.0, 255.0]);
    assert_eq!(sample(&repeat, -3.75, -2.25), [0.0, 0.0, 255.0, 255.0]);
    assert_eq!(sample(&repeat, 4.75, 5.75), [255.0, 255.0, 255.0, 255.0]);

    // At the seam (u = 0 or u = -3), bilinear sampling blends the last texel with texel 0.
    assert_eq!(sample(&repeat, 0.0, 0.25), [127.5, 127.5, 0.0, 255.0]);
    assert_eq!(sample(&repeat, -3.0, -2.75), [127.5, 127.5, 0.0, 255.0]);
    assert_eq!(sample(&repeat, 0.25, 0.0), [127.5, 0.0, 127.5, 255.0]);

    // Ordinary clamped textures keep clamping negative and >1 coordinates to the edge texel.
    assert_eq!(sample(&clamp, -3.25, -2.25), [255.0, 0.0, 0.0, 255.0]);
    assert_eq!(sample(&clamp, 0.0, 0.25), [255.0, 0.0, 0.0, 255.0]);
    assert_eq!(sample(&clamp, 4.25, 5.25), [255.0, 255.0, 255.0, 255.0]);

    // Uploaded textures preserve their wrap option through the egui pass.
    let render_quad = |options: egui::TextureOptions| {
        render([32, 16], true, |ui| {
            let texture = ui.ctx().load_texture("wrap-test", tile.clone(), options);
            let mut mesh = Mesh::with_texture(texture.id());
            let uv = Rect::from_min_max(pos2(-4.0, -2.0), pos2(-2.0, -1.0));
            mesh.add_rect_with_uv(ui.max_rect(), uv, Color32::WHITE);
            ui.painter().add(egui::Shape::mesh(mesh));
        })
        .unwrap()
    };
    let repeated = render_quad(egui::TextureOptions::LINEAR_REPEAT);
    let clamped = render_quad(egui::TextureOptions::LINEAR);
    // Repeated quad varies across the 32x16 area and matches one full tile period (16 px) later.
    assert_ne!(repeated.pixel(2, 2), repeated.pixel(10, 2));
    assert_eq!(repeated.pixel(2, 2), repeated.pixel(18, 2));
    assert_eq!(repeated.pixel(10, 10), repeated.pixel(26, 10));
    // Clamped quad with all-negative UVs stays flat at texel (0, 0) = RED.
    assert_eq!(clamped.pixel(2, 2), Some([255, 0, 0, 255]));
    assert_eq!(clamped.pixel(26, 10), Some([255, 0, 0, 255]));
}
