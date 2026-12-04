//! Card-sized still pictures from the same board surfaces as the native 3D workspace.

use std::{fmt, sync::Mutex};

use egui::{Color32, ColorImage, Painter, Pos2, Rect, TextureHandle, TextureOptions, vec2};
use pcbcraft_board_solid::display_board;
use pcbcraft_chrome::render_workspace::Visibility;
use pcbcraft_engine::{
    board::{setup::Side, user_artwork::Artwork, view::BoardView},
    library_graphics::Geometry,
};
use solidcore_record::Vec3;
use solidcraft_viewport::{Camera, vec::Vec3Ops};

use super::{
    copper::RASTER_OFFSET_MM,
    scene::{self, Detail, Selection},
};

const SIZE: [usize; 2] = [384, 216];
/// Twenty micrometers is below one pixel on a typical card-sized board, where reference
/// lettering is too small to read. All fixed silkscreen remains visible.
const DETAIL: Detail = Detail { chord_nm: 20_000, footprint_references: false };
const MAX_INPUT: usize = 4096;
const MAX_TRIANGLES: usize = 48_000;
const MAX_PIXEL_TESTS: usize = 12_000_000;

/// One transparent still image owned by the preview cache. Upload lazily on the UI thread.
pub(crate) struct Thumbnail(Mutex<Picture>);

enum Picture {
    Pixels(ColorImage),
    Texture(TextureHandle),
}

impl fmt::Debug for Thumbnail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("3D thumbnail").finish_non_exhaustive()
    }
}

impl Thumbnail {
    /// Prepare a still from an addressed immutable board on a preview worker. Missing or invalid
    /// stock, scene errors, and oversized inputs yield no image so Home can try the layout.
    pub(crate) fn new(board: BoardView<'_>) -> Option<Self> {
        let pixels = Self::build(board).map_err(|error| log::debug!("3D project thumbnail unavailable: {error}")).ok()?;
        Some(Self(Mutex::new(Picture::Pixels(pixels))))
    }

    /// Preserve the geometry provider or preview budget failure for diagnostics.
    fn build(board: BoardView<'_>) -> Result<ColorImage, String> {
        if !within_input_budget(board) {
            return Err("board exceeds the preview input budget".into());
        }
        let (stock, thickness) = display_board(board, DETAIL.chord_nm).map_err(|error| format!("board substrate: {error}"))?;
        if stock.triangles.len() > MAX_TRIANGLES {
            return Err("substrate exceeds the preview triangle budget".into());
        }
        let camera = Camera::default().looking_from(Vec3::new(0.27, -0.68, 1.0));
        let (right, up, back) = camera.basis();
        let light = Vec3::new(-0.4, -0.6, 1.0).normalized().unwrap_or(Vec3::Z);
        // The camera looks onto the front face. Inner and rear artwork are hidden by the stock.
        let layers = scene::layers(board)
            .iter()
            .enumerate()
            .filter(|(_, layer)| layer.side == Some(Side::Front))
            .fold(0, |mask, (index, _)| mask | scene::layer_bit(index));
        // Saved previews use authored geometry and never start or depend on a copper-pour job.
        let selection = Selection { layers, visibility: Visibility { pours: false, ..Visibility::ALL }, fill: None, artwork_only: false };
        let mut triangles = Vec::new();
        let mut exceeded = false;
        scene::visit_with_detail(&stock, board, thickness.nm(), RASTER_OFFSET_MM, DETAIL, selection, |material, _, points, normals| {
            if triangles.len() == MAX_TRIANGLES {
                exceeded = true;
                return;
            }
            let normal = (normals[0] + normals[1] + normals[2]) * (1.0 / 3.0);
            if normal.dot(back) <= 0.0 {
                return;
            }
            let points = points.map(|p| Vec3::new(p.dot(right), -p.dot(up), p.dot(back)));
            let [r, g, b, _] = material.rgba();
            let strength = 0.68 + 0.38 * normal.dot(light).max(0.0);
            let shade = |channel| (f64::from(channel) * strength).round().min(255.0) as u8;
            triangles.push(Triangle { points, color: Color32::from_rgb(shade(r), shade(g), shade(b)) });
        })?;
        if exceeded {
            return Err("board surfaces exceed the preview triangle budget".into());
        }
        rasterize(&triangles).map_err(str::to_owned)
    }

    /// Fit the still within the card without stretching it. Transparent pixels show the shared
    /// card's canvas color in either theme.
    pub(crate) fn paint(&self, painter: &Painter, rect: Rect) {
        if !rect.is_positive() {
            return;
        }
        let Ok(mut image) = self.0.lock() else { return };
        if let Picture::Pixels(pixels) = &mut *image {
            let texture = painter.ctx().load_texture("Home 3D board preview", std::mem::take(pixels), TextureOptions::LINEAR);
            *image = Picture::Texture(texture);
        }
        if let Picture::Texture(texture) = &*image {
            let size = vec2(SIZE[0] as f32, SIZE[1] as f32);
            let scale = (rect.width() / size.x).min(rect.height() / size.y);
            let destination = Rect::from_center_size(rect.center(), size * scale);
            let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
            painter.image(texture.id(), destination, uv, Color32::WHITE);
        }
    }
}

/// Bound tessellation admission using authored items and path complexity. Footprint definitions
/// can be inspected before resolving their placed pads, outlines and artwork.
fn within_input_budget(board: BoardView<'_>) -> bool {
    let footprint_ids = board.footprint_ids();
    let cost = board.tracks().len() + 4 * board.arc_tracks().len() + 4 * board.vias().len() + footprint_ids.len();
    let Some(mut remaining) = MAX_INPUT.checked_sub(cost) else { return false };
    for drawing in board.drawings() {
        let Some(left) = remaining.checked_sub(drawing.points.len() + drawing.text.as_ref().map_or(0, |text| 8 * text.content.len())) else {
            return false;
        };
        remaining = left;
    }
    for id in footprint_ids {
        let Some(definition) = board.footprint_definition(&id) else { continue };
        let mut cost =
            4 * (definition.pads.len() + definition.non_plated_holes.len() + definition.mechanical_slots.len()) + 4 * definition.graphics.len();
        cost += definition.outline_cutouts.iter().chain(&definition.outline_segments).map(Vec::len).sum::<usize>();
        cost += definition.silkscreen.iter().map(|path| path.points.len()).sum::<usize>();
        cost += definition.artwork.iter().map(|art| graphic_cost(&art.graphic.geometry)).sum::<usize>();
        cost += definition
            .layer_artwork
            .iter()
            .map(|art| match art {
                Artwork::Shape { shape, .. } => graphic_cost(&shape.geometry),
                _ => 8,
            })
            .sum::<usize>();
        let Some(left) = remaining.checked_sub(cost) else { return false };
        remaining = left;
    }
    true
}

/// Estimate the number of path points a parameterized graphic can contribute to the scene.
fn graphic_cost(geometry: &Geometry) -> usize {
    match geometry {
        Geometry::Line { .. } => 2,
        Geometry::Rectangle { .. } => 4,
        Geometry::Arc { .. } => 65,
        Geometry::Circle { .. } => 97,
        Geometry::Polyline { points, .. } => points.len(),
        Geometry::Text { text, .. } => 8 * text.len(),
    }
}

#[derive(Clone, Copy)]
struct Triangle {
    /// Orthographic coordinates, with screen Y down and depth increasing toward the eye.
    points: [Vec3; 3],
    color: Color32,
}

/// Fit projected geometry with breathing room, then use depth to preserve cutouts, plated
/// walls and overlapping surfaces. Return no partial image when the pixel work exceeds the cap.
fn rasterize(triangles: &[Triangle]) -> Result<ColorImage, &'static str> {
    let [width, height] = SIZE.map(|dimension| dimension as f64);
    let mut bounds = solidcraft_viewport::vec::Bounds::EMPTY;
    for &point in triangles.iter().flat_map(|triangle| &triangle.points) {
        bounds.add(point);
    }
    let pixels_per_mm = 0.88 * (width / (bounds.max.x - bounds.min.x)).min(height / (bounds.max.y - bounds.min.y));
    if bounds.is_empty() || !pixels_per_mm.is_finite() || pixels_per_mm <= 0.0 {
        return Err("no finite visible board surface");
    }

    let center = bounds.center();
    let size = SIZE[0] * SIZE[1];
    let mut colors = vec![Color32::TRANSPARENT; size];
    let mut depths = vec![f64::NEG_INFINITY; size];
    let mut budget = MAX_PIXEL_TESTS;
    for triangle in triangles {
        let [a, b, c] = triangle
            .points
            .map(|point| Vec3::new((point.x - center.x) * pixels_per_mm + width * 0.5, (point.y - center.y) * pixels_per_mm + height * 0.5, point.z));
        let area = edge(a, b, c.x, c.y);
        if area.abs() < 1e-9 {
            continue;
        }
        let inverse_area = area.recip();
        let xs = pixel_span([a.x, b.x, c.x], width);
        let ys = pixel_span([a.y, b.y, c.y], height);
        budget = budget.checked_sub(xs.len() * ys.len()).ok_or("board exceeds the preview raster work budget")?;
        for y in ys {
            for x in xs.clone() {
                let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
                let wa = edge(b, c, px, py) * inverse_area;
                let wb = edge(c, a, px, py) * inverse_area;
                let wc = edge(a, b, px, py) * inverse_area;
                if wa < -1e-9 || wb < -1e-9 || wc < -1e-9 {
                    continue;
                }
                let depth = wa * a.z + wb * b.z + wc * c.z;
                let index = y * SIZE[0] + x;
                if depth > depths[index] {
                    depths[index] = depth;
                    colors[index] = triangle.color;
                }
            }
        }
    }
    if !colors.iter().any(|&color| color != Color32::TRANSPARENT) {
        return Err("board surface contains no visible pixels");
    }
    Ok(ColorImage::new(SIZE, colors))
}

/// The signed 2D cross product for a pixel relative to an oriented triangle edge.
fn edge(a: Vec3, b: Vec3, x: f64, y: f64) -> f64 {
    (b.x - a.x) * (y - a.y) - (b.y - a.y) * (x - a.x)
}

/// Restrict the triangle's bounding rectangle to the allocated image.
fn pixel_span(axis: [f64; 3], extent: f64) -> std::ops::Range<usize> {
    let low = axis.into_iter().fold(f64::INFINITY, f64::min).floor().clamp(0.0, extent);
    let high = axis.into_iter().fold(f64::NEG_INFINITY, f64::max).ceil().clamp(0.0, extent);
    low as usize..high as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Depth wins in either submission order and empty areas remain transparent.
    #[test]
    fn raster_keeps_nearer_surface_and_clear_background() {
        let triangle = |z, color| Triangle { points: [Vec3::new(-1.0, -1.0, z), Vec3::new(1.0, -1.0, z), Vec3::new(0.0, 1.0, z)], color };
        let front = triangle(1.0, Color32::GREEN);
        let rear = triangle(-1.0, Color32::RED);
        let image = rasterize(&[front, rear]).unwrap();
        assert_eq!(image, rasterize(&[rear, front]).unwrap());
        assert_eq!(image.pixels[SIZE[0] * (SIZE[1] / 2) + SIZE[0] / 2], Color32::GREEN);
        assert_eq!(image.pixels[0], Color32::TRANSPARENT);
    }

    /// Pathological overlap uses the same work limit as ordinary board geometry.
    #[test]
    fn raster_rejects_images_beyond_the_pixel_budget() {
        let triangle = Triangle { points: [Vec3::ZERO, Vec3::X, Vec3::Y], color: Color32::GREEN };
        let triangles = vec![triangle; 500];
        assert_eq!(rasterize(&triangles), Err("board exceeds the preview raster work budget"));
    }

    /// Both original bundled boards produce visible material and transparent margins. Asset
    /// capture is opt-in for inspecting the view and never changes the bundled archives.
    #[test]
    fn bundled_boards_make_3d_pictures() {
        for example in &crate::example_projects::EXAMPLES {
            let project = example.decode().unwrap();
            let board = project.boards().next().unwrap();
            let started = std::time::Instant::now();
            let schematic = crate::schematic_canvas::Thumbnail::new(&project).unwrap();
            assert!(!schematic.is_empty());
            let schematic_time = started.elapsed();
            let started = std::time::Instant::now();
            let image = Thumbnail::build(board).unwrap_or_else(|error| panic!("missing 3D picture for {}: {error}", example.id));
            eprintln!("{} preview preparation, schematic {:?}, 3D {:?}", example.id, schematic_time, started.elapsed());
            assert_eq!(image.size, SIZE);
            assert_eq!(image.pixels[0], Color32::TRANSPARENT);
            let green_pixels = image.pixels.iter().filter(|color| color.g() > color.r() && color.g() > color.b()).count();
            assert!(green_pixels > 1_000, "{} rendered only {green_pixels} green mask pixels", example.id);
            if let Some(dir) = std::env::var_os("PCBCRAFT_THUMBNAIL_TEST_DIR") {
                let file = std::path::PathBuf::from(dir).join(format!("{}.png", example.id));
                let rgba: Vec<_> = image.pixels.iter().flat_map(|color| color.to_array()).collect();
                image::save_buffer(file, &rgba, SIZE[0] as u32, SIZE[1] as u32, image::ColorType::Rgba8).unwrap();
            }
        }
    }
}
