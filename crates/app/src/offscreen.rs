//! Paint egui draw output into pixels on the CPU, for pictures made without a window or a GPU.

use egui::{
    Color32, Pos2, Rect, TextureId,
    epaint::{
        ColorImage, ImageData, Mesh, Primitive, Vertex,
        textures::{TextureWrapMode, TexturesDelta},
    },
    vec2,
};
use pcbcraft_chrome::theme;
use std::collections::HashMap;

use crate::board_snapshot::{Image, check_size};

/// Subpixel positions per pixel, as GPUs snap vertices, so triangles that share an edge share its
/// pixels exactly.
const SUBPIXELS: f64 = 256.0;

/// Run `paint` once in a fresh interface context with PCBcraft's fonts and its own dark or light
/// theme, and return the pixels. One point is one pixel, and the `Ui` given to `paint` covers the
/// whole image. There is no input and only one pass. The theme is set for the calling thread, so do not call this on an editor's thread.
///
/// # Errors
/// Refuses a size outside [`check_size`]'s limits.
pub(crate) fn render(size: [u32; 2], dark: bool, paint: impl FnOnce(&mut egui::Ui)) -> Result<Image, String> {
    check_size(size)?;
    let ctx = egui::Context::default();
    pcbcraft_chrome::install(&ctx);
    theme::apply_theme(&ctx, dark, None);
    let rect = Rect::from_min_size(Pos2::ZERO, vec2(size[0] as f32, size[1] as f32));
    ctx.begin_pass(egui::RawInput { screen_rect: Some(rect), ..Default::default() });
    paint(&mut egui::Ui::new(
        ctx.clone(),
        egui::Id::unique("offscreen"),
        egui::UiBuilder::new().layer_id(egui::LayerId::background()).max_rect(rect),
    ));
    let output = ctx.end_pass();
    let textures = textures(output.textures_delta)?;
    let mut pixels = Pixels::new(size, pcbcraft_chrome::Tokens::get().backdrop);
    for primitive in ctx.tessellate(output.shapes, 1.0) {
        if let Primitive::Mesh(mesh) = &primitive.primitive {
            pixels.mesh(mesh, primitive.clip_rect, textures.get(&mesh.texture_id));
        }
    }
    Image::from_rgba(size, pixels.colors.iter().flat_map(|color| color.to_array()).collect())
}

/// One uploaded texture together with its addressing mode.
struct Texture {
    image: ColorImage,
    wrap_mode: TextureWrapMode,
}

/// The textures a single pass uploaded, with later patches applied.
fn textures(mut delta: TexturesDelta) -> Result<HashMap<TextureId, Texture>, String> {
    let mut textures = HashMap::new();
    let uploads = std::mem::take(&mut delta.set);
    delta.clear();
    for (id, patches) in uploads {
        for patch in patches {
            let ImageData::Color(image) = patch.image;
            let Some([left, top]) = patch.pos else {
                textures.insert(id, Texture { image: image.as_ref().clone(), wrap_mode: patch.options.wrap_mode });
                continue;
            };
            let texture = textures.get_mut(&id).ok_or("a texture patch has no texture")?;
            texture.wrap_mode = patch.options.wrap_mode;
            let [width, height] = image.size;
            if left + width > texture.image.size[0] || top + height > texture.image.size[1] {
                return Err("a texture patch lies outside its texture".to_owned());
            }
            for (row, source) in image.pixels.chunks_exact(width.max(1)).enumerate() {
                let start = (top + row) * texture.image.size[0] + left;
                texture.image.pixels[start..start + width].copy_from_slice(source);
            }
        }
    }
    Ok(textures)
}

/// An opaque image being painted, in row order.
struct Pixels {
    width: usize,
    height: usize,
    colors: Vec<Color32>,
}

impl Pixels {
    fn new([width, height]: [u32; 2], background: Color32) -> Self {
        let (width, height) = (width as usize, height as usize);
        Self { width, height, colors: vec![background.to_opaque(); width * height] }
    }

    /// Blend a mesh inside `clip`, which is rounded to whole pixels as the GPU renderer's scissor
    /// is. A mesh without a texture is painted in its vertex colours.
    fn mesh(&mut self, mesh: &Mesh, clip: Rect, texture: Option<&Texture>) {
        let within = |at: f32, limit: usize| at.round().clamp(0.0, limit as f32) as usize;
        let columns = within(clip.min.x, self.width)..within(clip.max.x, self.width);
        let rows = within(clip.min.y, self.height)..within(clip.max.y, self.height);
        if columns.is_empty() || rows.is_empty() {
            return;
        }
        for corners in mesh.indices.as_chunks::<3>().0 {
            let [Some(a), Some(b), Some(c)] = corners.map(|index| mesh.vertices.get(index as usize)) else { continue };
            self.triangle([a, b, c], &columns, &rows, texture);
        }
    }

    /// Blend one triangle over the pixels whose centres it covers. A centre exactly on an edge
    /// belongs to one of the two triangles that share the edge, so translucent meshes have no
    /// seams.
    fn triangle(&mut self, corners: [&Vertex; 3], columns: &std::ops::Range<usize>, rows: &std::ops::Range<usize>, texture: Option<&Texture>) {
        let snap = |at: f32| (f64::from(at) * SUBPIXELS).round() / SUBPIXELS;
        let mut corners = corners.map(|vertex| (snap(vertex.pos.x), snap(vertex.pos.y), vertex));
        if corners.iter().any(|(x, y, _)| !x.is_finite() || !y.is_finite()) {
            return;
        }
        let area = |[a, b, c]: [(f64, f64, &Vertex); 3]| (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0);
        let mut doubled = area(corners);
        if doubled < 0.0 {
            corners.swap(1, 2);
            doubled = -doubled;
        }
        if doubled == 0.0 {
            return;
        }
        // The edge opposite each corner: its weight is `at_origin + across * x + down * y`.
        let edges = [0, 1, 2].map(|corner| {
            let ((ax, ay, _), (bx, by, _)) = (corners[(corner + 1) % 3], corners[(corner + 2) % 3]);
            let (across, down) = (ay - by, bx - ax);
            Edge { ax, ay, across, down, inclusive: across > 0.0 || across == 0.0 && down > 0.0 }
        });
        let bound = |pick: fn(f64, f64) -> f64, at: fn(&(f64, f64, &Vertex)) -> f64| corners.iter().map(at).reduce(pick).unwrap_or_default();
        let top = (bound(f64::min, |c| c.1).floor().max(rows.start as f64)) as usize;
        let bottom = (bound(f64::max, |c| c.1).ceil().clamp(0.0, rows.end as f64)) as usize;
        let (left, right) = (bound(f64::min, |c| c.0), bound(f64::max, |c| c.0));
        let vertices = corners.map(|(.., vertex)| vertex);
        for y in top..bottom {
            let center = y as f64 + 0.5;
            // Solve each edge for the row, then test the exact rule on the pixels that remain.
            let (mut from, mut to) = (left, right);
            for edge in &edges {
                if edge.across != 0.0 {
                    let crossing = edge.ax - edge.down * (center - edge.ay) / edge.across;
                    if edge.across > 0.0 { from = from.max(crossing) } else { to = to.min(crossing) }
                }
            }
            let from = (from - 1.0).floor().clamp(columns.start as f64, columns.end as f64) as usize;
            let to = (to + 1.0).ceil().clamp(columns.start as f64, columns.end as f64) as usize;
            for x in from..to {
                let weights = edges.each_ref().map(|edge| edge.weight(x as f64 + 0.5, center));
                if edges.iter().zip(weights).all(|(edge, weight)| weight > 0.0 || weight == 0.0 && edge.inclusive) {
                    let source = shade(vertices, weights.map(|weight| (weight / doubled) as f32), texture);
                    let pixel = &mut self.colors[y * self.width + x];
                    *pixel = over(source, *pixel);
                }
            }
        }
    }
}

/// One side of a triangle, positive on the inside.
struct Edge {
    ax: f64,
    ay: f64,
    across: f64,
    down: f64,
    /// Whether a point exactly on the line counts as inside. Opposite directions answer
    /// differently.
    inclusive: bool,
}

impl Edge {
    fn weight(&self, x: f64, y: f64) -> f64 {
        self.across * (x - self.ax) + self.down * (y - self.ay)
    }
}

/// The premultiplied colour, in `0.0..=255.0`, at the given corner weights: the corner colours
/// times the texture, as egui's shader multiplies them.
fn shade(corners: [&Vertex; 3], weights: [f32; 3], texture: Option<&Texture>) -> [f32; 4] {
    let mix = |value: fn(&Vertex) -> f32| corners.iter().zip(weights).map(|(vertex, weight)| value(vertex) * weight).sum::<f32>();
    let color = [mix(|v| f32::from(v.color.r())), mix(|v| f32::from(v.color.g())), mix(|v| f32::from(v.color.b())), mix(|v| f32::from(v.color.a()))];
    let Some(texture) = texture else { return color };
    let texel = sample(texture, mix(|v| v.uv.x), mix(|v| v.uv.y));
    std::array::from_fn(|channel| color[channel] * texel[channel] / 255.0)
}

/// A bilinear texture sample honoring the texture's wrap mode, including negative coordinates
/// and wrap-around interpolation across the tile seam.
fn sample(texture: &Texture, u: f32, v: f32) -> [f32; 4] {
    let [width, height] = texture.image.size;
    if width == 0 || height == 0 {
        return [255.0; 4];
    }
    let place = |at: f32, size: usize| {
        if !at.is_finite() {
            return (0, 0, 0.0);
        }
        match texture.wrap_mode {
            TextureWrapMode::ClampToEdge => {
                let at = (at * size as f32 - 0.5).clamp(0.0, (size - 1) as f32);
                (at as usize, (at as usize + 1).min(size - 1), at.fract())
            }
            TextureWrapMode::Repeat => {
                let size_f = size as f64;
                let wrapped = (f64::from(at) * size_f - 0.5).rem_euclid(size_f);
                let (first, frac) = if !wrapped.is_finite() || wrapped >= size_f { (0, 0.0) } else { (wrapped as usize, wrapped.fract() as f32) };
                (first, (first + 1) % size, frac)
            }
            TextureWrapMode::MirroredRepeat => {
                let wrapped = f64::from(at).rem_euclid(2.0);
                let mirrored = if wrapped <= 1.0 { wrapped } else { 2.0 - wrapped };
                let at = (mirrored * size as f64 - 0.5).clamp(0.0, (size - 1) as f64);
                (at as usize, (at as usize + 1).min(size - 1), at.fract() as f32)
            }
        }
    };
    let ((left, right, across), (top, bottom, down)) = (place(u, width), place(v, height));
    let texel = |x: usize, y: usize| texture.image.pixels[y * width + x].to_array().map(f32::from);
    let (a, b, c, d) = (texel(left, top), texel(right, top), texel(left, bottom), texel(right, bottom));
    let lerp = |from: f32, to: f32, t: f32| from + (to - from) * t;
    std::array::from_fn(|channel| lerp(lerp(a[channel], b[channel], across), lerp(c[channel], d[channel], across), down))
}

/// Blend a premultiplied colour over an opaque pixel.
fn over(source: [f32; 4], under: Color32) -> Color32 {
    let keep = 1.0 - source[3] / 255.0;
    let [r, g, b] = [under.r(), under.g(), under.b()].map(f32::from);
    let blend = |source: f32, under: f32| (source + under * keep).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgb(blend(source[0], r), blend(source[1], g), blend(source[2], b))
}

#[cfg(test)]
mod tests;
