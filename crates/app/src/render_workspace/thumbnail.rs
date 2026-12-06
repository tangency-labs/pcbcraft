//! Card-sized still pictures from the same board surfaces as the native 3D workspace.

use std::{fmt, sync::Mutex};

use egui::{Color32, ColorImage, Painter, Pos2, Rect, TextureHandle, TextureOptions, vec2};
use pcbcraft_board_solid::display_board;
use pcbcraft_chrome::render_workspace::Visibility;
use pcbcraft_engine::{
    board::{
        setup::{Layer, LayerPurpose, Side},
        user_artwork::Artwork,
        view::BoardView,
    },
    library_graphics::Geometry,
};
use solidcore_record::Vec3;
use solidcraft_viewport::{
    Camera,
    vec::{Bounds, Vec3Ops},
};

use super::{
    copper::{MM_PER_NM, RASTER_OFFSET_MM},
    scene::{self, Detail, Selection},
};

const SIZE: [usize; 2] = [384, 216];
/// Twenty micrometers is below one pixel on a typical card-sized board.
const CHORD_NM: i64 = 20_000;
const MAX_BOARD_INPUT: usize = 12_000;
const MAX_BOARD_SILK_INPUT: usize = 2_048;
const MAX_RASTER_WORK: usize = 12_000_000;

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
    /// The fixed raster dimensions shared by Home's persistent image cache.
    pub(crate) const IMAGE_SIZE: [usize; 2] = SIZE;

    /// Prepare a still from an addressed immutable board on a preview worker. Missing or invalid
    /// stock, scene errors, and oversized inputs yield no image so Home can try the layout.
    pub(crate) fn new(board: BoardView<'_>) -> Option<Self> {
        let pixels = Self::build(board).map_err(|error| log::debug!("3D project thumbnail unavailable: {error}")).ok()?;
        Some(Self(Mutex::new(Picture::Pixels(pixels))))
    }

    /// Adopt a validated still loaded from the persistent Home cache.
    pub(crate) fn from_pixels(image: ColorImage) -> Self {
        Self(Mutex::new(Picture::Pixels(image)))
    }

    /// Copy worker-owned pixels before the card uploads them to the GPU.
    pub(crate) fn pixels_for_cache(&self) -> Option<ColorImage> {
        let image = self.0.lock().ok()?;
        match &*image {
            Picture::Pixels(pixels) => Some(pixels.clone()),
            Picture::Texture(_) => None,
        }
    }

    /// Preserve the geometry provider or preview budget failure for diagnostics.
    fn build(board: BoardView<'_>) -> Result<ColorImage, String> {
        let layers = scene::layers(board);
        let detail = thumbnail_detail(board, &layers).ok_or("board exceeds the preview input budget")?;
        let (stock, thickness) = display_board(board, detail.chord_nm).map_err(|error| format!("board substrate: {error}"))?;
        let camera = Camera::default().looking_from(Vec3::new(0.27, -0.68, 1.0));
        let (right, up, back) = camera.basis();
        let project = |point: Vec3| Vec3::new(point.dot(right), -point.dot(up), point.dot(back));
        let stock_points = || stock.positions_nm.iter().map(|&[x, y, z]| Vec3::new(x as f64, y as f64, z as f64) * MM_PER_NM);
        let origin = bounds(stock_points()).center();
        let mut raster = Raster::new(bounds(stock_points().map(|point| project(point - origin))))?;
        let light = Vec3::new(-0.4, -0.6, 1.0).normalized().unwrap_or(Vec3::Z);
        // The camera looks onto the front face. Inner and rear artwork are hidden by the stock.
        let layers =
            layers.iter().enumerate().filter(|(_, layer)| layer.side == Some(Side::Front)).fold(0, |mask, (index, _)| mask | scene::layer_bit(index));
        // Saved previews use authored geometry and never start or depend on a copper-pour job.
        let selection = Selection { layers, visibility: Visibility { pours: false, ..Visibility::ALL }, fill: None, artwork_only: false };
        scene::visit_with_detail(&stock, board, thickness.nm(), RASTER_OFFSET_MM, detail, selection, |material, _, points, normals| {
            let normal = (normals[0] + normals[1] + normals[2]) * (1.0 / 3.0);
            if normal.dot(back) <= 0.0 {
                return;
            }
            let [r, g, b, _] = material.rgba();
            let strength = 0.68 + 0.38 * normal.dot(light).max(0.0);
            let shade = |channel| (f64::from(channel) * strength).round().min(255.0) as u8;
            raster.draw(points.map(project), Color32::from_rgb(shade(r), shade(g), shade(b)));
        })?;
        raster.finish().map_err(str::to_owned)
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

/// Bound the work of the physical board independently of the optional front silkscreen.
/// Board-level ink can contain many separate clipped polygons, so a dense drawing may use
/// the same physical board and footprint ink with its board-level silkscreen hidden.
fn thumbnail_detail(board: BoardView<'_>, layers: &[Layer]) -> Option<Detail> {
    let footprint_ids = board.footprint_ids();
    let cost = board.tracks().len() + 4 * board.arc_tracks().len() + 4 * board.vias().len() + footprint_ids.len();
    let mut remaining = MAX_BOARD_INPUT.checked_sub(cost)?;
    let mut board_silk = 0usize;
    let front_mask = layers.iter().find(|layer| layer.side == Some(Side::Front) && layer.purpose == LayerPurpose::Mask).map(|layer| layer.id);
    let front_silk = layers.iter().find(|layer| layer.side == Some(Side::Front) && layer.purpose == LayerPurpose::Silkscreen).map(|layer| layer.id);
    let outline = board.layers().into_iter().filter(|layer| layer.purpose == LayerPurpose::Outline).map(|layer| layer.id).collect::<Vec<_>>();
    for drawing in board.drawings() {
        let drawing_cost = drawing.points.len().saturating_add(3usize.saturating_mul(drawing.arcs.len()));
        if Some(drawing.layer) == front_silk {
            board_silk =
                board_silk.saturating_add(drawing_cost).saturating_add(drawing.text.as_ref().map_or(0, |text| text_cost(text.content.len())));
        } else if Some(drawing.layer) == front_mask || outline.contains(&drawing.layer) {
            remaining = remaining.checked_sub(drawing_cost)?;
        }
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
                Artwork::Text { .. } => 0,
                Artwork::Dimension(_) => 8,
            })
            .sum::<usize>();
        remaining = remaining.checked_sub(cost)?;
        remaining = remaining.checked_sub(text_cost(board.footprint_artwork_text_bytes(&id)))?;
    }
    Some(Detail { chord_nm: CHORD_NM, footprint_references: false, board_silkscreen: board_silk <= MAX_BOARD_SILK_INPUT })
}

/// Estimate the number of path points a parameterized graphic can contribute to the scene.
fn graphic_cost(geometry: &Geometry) -> usize {
    match geometry {
        Geometry::Line { .. } => 2,
        Geometry::Rectangle { .. } => 4,
        Geometry::Arc { .. } => 65,
        Geometry::Circle { .. } => 97,
        Geometry::Polyline { points, .. } => points.len(),
        Geometry::Text { text, .. } => text_cost(text.len()),
    }
}

/// Charge the same bounded work estimate for every source of lettering.
fn text_cost(bytes: usize) -> usize {
    bytes.saturating_mul(8)
}

/// Bounds in the supplied frame, ignoring any non-finite vertices.
fn bounds(points: impl IntoIterator<Item = Vec3>) -> Bounds {
    let mut bounds = Bounds::EMPTY;
    for point in points {
        bounds.add(point);
    }
    bounds
}

/// Fixed-size orthographic image with per-pixel depth so triangles can be consumed as the
/// 3D scene emits them. Raster work and retained memory are independent of triangle storage.
struct Raster {
    center: Vec3,
    pixels_per_mm: f64,
    colors: Vec<Color32>,
    depths: Vec<f64>,
    budget: Option<usize>,
}

impl Raster {
    /// Frame the complete stock silhouette with a margin for raised copper, mask and ink.
    fn new(bounds: Bounds) -> Result<Self, &'static str> {
        let [width, height] = SIZE.map(|dimension| dimension as f64);
        let pixels_per_mm = 0.88 * (width / (bounds.max.x - bounds.min.x)).min(height / (bounds.max.y - bounds.min.y));
        if bounds.is_empty() || !pixels_per_mm.is_finite() || pixels_per_mm <= 0.0 {
            return Err("no finite visible board surface");
        }
        let size = SIZE[0] * SIZE[1];
        Ok(Self {
            center: bounds.center(),
            pixels_per_mm,
            colors: vec![Color32::TRANSPARENT; size],
            depths: vec![f64::NEG_INFINITY; size],
            budget: Some(MAX_RASTER_WORK),
        })
    }

    /// Rasterize one orthographic triangle. Screen Y increases down and depth increases toward
    /// the eye. Once the work budget is consumed, no further pixels are tested.
    fn draw(&mut self, points: [Vec3; 3], color: Color32) {
        let Some(budget) = self.budget else { return };
        let [width, height] = SIZE.map(|dimension| dimension as f64);
        let [a, b, c] = points.map(|point| {
            Vec3::new(
                (point.x - self.center.x) * self.pixels_per_mm + width * 0.5,
                (point.y - self.center.y) * self.pixels_per_mm + height * 0.5,
                point.z,
            )
        });
        let xs = pixel_span([a.x, b.x, c.x], width);
        let ys = pixel_span([a.y, b.y, c.y], height);
        self.budget = budget.checked_sub(1 + xs.len() * ys.len());
        if self.budget.is_none() {
            return;
        }
        let area = edge(a, b, c.x, c.y);
        if area.abs() < 1e-9 {
            return;
        }
        let inverse_area = area.recip();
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
                if depth > self.depths[index] {
                    self.depths[index] = depth;
                    self.colors[index] = color;
                }
            }
        }
    }

    /// A completed image may be composited at any aspect ratio; incomplete data is discarded.
    fn finish(self) -> Result<ColorImage, &'static str> {
        if self.budget.is_none() {
            return Err("board exceeds the preview raster work budget");
        }
        if !self.colors.iter().any(|&color| color != Color32::TRANSPARENT) {
            return Err("board surface contains no visible pixels");
        }
        Ok(ColorImage::new(SIZE, self.colors))
    }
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
        let points = |z| [Vec3::new(-1.0, -1.0, z), Vec3::new(1.0, -1.0, z), Vec3::new(0.0, 1.0, z)];
        let scene = bounds(points(0.0));
        let mut front_first = Raster::new(scene).unwrap();
        front_first.draw(points(1.0), Color32::GREEN);
        front_first.draw(points(-1.0), Color32::RED);
        let mut rear_first = Raster::new(scene).unwrap();
        rear_first.draw(points(-1.0), Color32::RED);
        rear_first.draw(points(1.0), Color32::GREEN);
        let image = front_first.finish().unwrap();
        assert_eq!(image, rear_first.finish().unwrap());
        assert_eq!(image.pixels[SIZE[0] * (SIZE[1] / 2) + SIZE[0] / 2], Color32::GREEN);
        assert_eq!(image.pixels[0], Color32::TRANSPARENT);
    }

    /// Pathological overlap uses the same work limit as ordinary board geometry.
    #[test]
    fn raster_rejects_images_beyond_the_pixel_budget() {
        let points = [Vec3::ZERO, Vec3::X, Vec3::Y];
        let mut raster = Raster::new(bounds(points)).unwrap();
        for _ in 0..500 {
            raster.draw(points, Color32::GREEN);
        }
        assert_eq!(raster.finish(), Err("board exceeds the preview raster work budget"));
    }

    /// Dense physical boards can still produce a 3D card. Optional front artwork has its own
    /// budget, so it cannot force an otherwise usable board to fall back to layout.
    #[test]
    fn dense_board_admission_is_independent_of_board_silkscreen() {
        use std::fmt::Write;

        let schematic = "(kicad_sch (version 20231120) (lib_symbols))";
        let project = pcbcraft_engine::kicad_import::import(schematic, "Thumbnail capacity").unwrap();
        let mut source = String::from("(kicad_pcb (version 20260206) (gr_rect (start 0 0) (end 50 40) (layer \"Edge.Cuts\"))");
        for index in 0..1_100 {
            let (x, y) = (index % 44 + 2, index / 44 + 2);
            write!(source, "(via (at {x} {y}) (size 0.65) (drill 0.3) (layers \"F.Cu\" \"B.Cu\") (net 0))").unwrap();
        }
        let bare = pcbcraft_engine::kicad_import::board::import(project.clone(), &format!("{source})")).unwrap().project;
        let bare_board = bare.boards().next().unwrap();
        assert_eq!(bare_board.vias().len(), 1_100);
        assert!(thumbnail_detail(bare_board, &scene::layers(bare_board)).unwrap().board_silkscreen);

        for index in 0..40 {
            writeln!(source, r#"(gr_text "TEST ART" (at 46 {index}) (layer "F.SilkS") (effects (font (size 1 1) (thickness 0.15))))"#).unwrap();
        }
        source.push(')');
        let decorated = pcbcraft_engine::kicad_import::board::import(project, &source).unwrap().project;
        let board = decorated.boards().next().unwrap();
        assert!(!thumbnail_detail(board, &scene::layers(board)).unwrap().board_silkscreen);
    }

    /// Curved front silkscreen edges carry the same extra tessellation weight as arc tracks.
    #[test]
    fn thumbnail_budget_accounts_for_curved_drawing_arcs() {
        use serde_json::json;

        let schematic = "(kicad_sch (version 20231120) (lib_symbols))";
        let source = r#"(kicad_pcb (version 20260206) (gr_rect (start 0 0) (end 50 40) (layer "Edge.Cuts")))"#;
        let schematic = pcbcraft_engine::kicad_import::import(schematic, "Curved thumbnail budget").unwrap();
        let imported = pcbcraft_engine::kicad_import::board::import(schematic, source).unwrap();
        let make_board = |curved: bool| {
            let mut session = pcbcraft_engine::Session::default();
            session.open_snapshot(imported.project.clone());
            let silk = session
                .project()
                .unwrap()
                .boards()
                .next()
                .unwrap()
                .layers()
                .into_iter()
                .find(|layer| layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(Side::Front))
                .unwrap()
                .id;
            let points: Vec<_> = (0..20).map(|k| json!({"x_nm": (2 + 2 * k) * 1_000_000, "y_nm": 10_000_000})).collect();
            let arcs: Vec<_> = (0..19)
                .map(|edge| json!({"edge": edge, "center": {"x_nm": (3 + 2 * edge) * 1_000_000, "y_nm": 10_000_000}, "direction": "clockwise"}))
                .collect();
            for _ in 0..27 {
                let mut params = json!({
                    "layer": silk,
                    "points": points,
                    "closed": false,
                    "stroke_nm": 100_000,
                    "expected_revision": session.revision(),
                });
                if curved {
                    params["arcs"] = json!(arcs);
                }
                session.apply(pcbcraft_engine::ADD_DRAWING, &params).unwrap();
            }
            session.snapshot().unwrap()
        };
        let straight = make_board(false);
        let straight_board = straight.boards().next().unwrap();
        assert!(thumbnail_detail(straight_board, &scene::layers(straight_board)).unwrap().board_silkscreen);
        let curved = make_board(true);
        let curved_board = curved.boards().next().unwrap();
        assert!(!thumbnail_detail(curved_board, &scene::layers(curved_board)).unwrap().board_silkscreen);
    }

    /// Count placed annotations at their resolved length and reject excessive text before
    /// generating board or footprint geometry.
    #[test]
    fn thumbnail_budget_counts_placed_footprint_text() {
        let schematic = "(kicad_sch (version 20231120) (lib_symbols))";
        let project = pcbcraft_engine::kicad_import::import(schematic, "Thumbnail lettering").unwrap();
        for (literal, admitted) in [("X".to_owned(), true), ("X".repeat(128), false)] {
            let annotation = |text: &str, layer: &str| {
                format!(r#"(fp_text user "{text}" (at 0 0) (layer "{layer}") (effects (font (size 0.5 0.5) (thickness 0.1))))"#)
            };
            let literals = annotation(&literal, "Dwgs.User").repeat(16);
            let private = annotation(&"X".repeat(128), "User.1").repeat(16);
            let source = format!(
                r#"(kicad_pcb (version 20260206)
                    (gr_rect (start 0 0) (end 50 40) (layer "Edge.Cuts"))
                    (footprint "Original:Label" (layer "F.Cu") (at 25 20) (attr board_only)
                        (property "Reference" "H1")
                        (property "Value" "Holder" (at 0 0) (layer "Dwgs.User") (effects (font (size 0.5 0.5) (thickness 0.1))))
                        (private_layers "User.1") {} {} {literals} {private}))"#,
                annotation("${REFERENCE}", "Dwgs.User"),
                annotation("${VALUE}", "Dwgs.User"),
            );
            let imported = pcbcraft_engine::kicad_import::board::import(project.clone(), &source).unwrap().project;
            let board = imported.boards().next().unwrap();
            let id = board.footprint_ids().next().unwrap();
            assert_eq!(board.footprint_definition(&id).unwrap().layer_artwork.len(), 34);
            assert_eq!(board.footprint_artwork_text_bytes(&id), "H1HolderHolder".len() + 16 * literal.len());
            assert_eq!(thumbnail_detail(board, &scene::layers(board)).is_some(), admitted);
        }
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
    /// Optional local replay for user boards, preserving their saved documents.
    #[test]
    fn local_saved_board_pictures() {
        let Ok(paths) = std::env::var("PCBCRAFT_THUMBNAIL_PROJECTS") else { return };
        let paths: Vec<String> = serde_json::from_str(&paths).unwrap();
        for (index, path) in paths.iter().enumerate() {
            let project = pcbcraft_storage::preview(std::path::Path::new(path)).unwrap();
            let started = std::time::Instant::now();
            let first = crate::project_thumbnail::Thumbnail::new(&project).unwrap();
            let first_elapsed = started.elapsed();
            let crate::project_thumbnail::Thumbnail::ThreeD(first) = first else { panic!("{path}: no 3D thumbnail") };
            let image = first.pixels_for_cache().unwrap();
            let started = std::time::Instant::now();
            let second = crate::project_thumbnail::Thumbnail::new(&project).unwrap();
            let second_elapsed = started.elapsed();
            let crate::project_thumbnail::Thumbnail::ThreeD(second) = second else { panic!("{path}: cache did not return 3D") };
            assert_eq!(image, second.pixels_for_cache().unwrap());
            eprintln!("{path}: first {:?}, cached {:?}", first_elapsed, second_elapsed);
            if let Some(dir) = std::env::var_os("PCBCRAFT_THUMBNAIL_TEST_DIR") {
                let file = std::path::PathBuf::from(dir).join(format!("recent-{index}.png"));
                let rgba: Vec<_> = image.pixels.iter().flat_map(|color| color.to_array()).collect();
                image::save_buffer(file, &rgba, SIZE[0] as u32, SIZE[1] as u32, image::ColorType::Rgba8).unwrap();
            }
        }
    }
}
