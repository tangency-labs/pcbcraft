//! Deterministic headless 3D board snapshots built on the shared render workspace scene,
//! software rasterizer and `solidcraft_viewport::{Camera, StandardView}`.

use std::{io::Cursor, sync::Arc};

use base64::Engine as _;
use egui::Color32;
use pcbcraft_board_solid::display_board;
pub use pcbcraft_board_solid::{Thickness, measure, section};
use pcbcraft_chrome::render_workspace::Visibility;
use pcbcraft_engine::board::{fill::Fill, view::BoardView};
use solidcore_record::Vec3;
pub use solidcraft_viewport::StandardView;
use solidcraft_viewport::{Camera, vec::Vec3Ops};

use super::{
    copper::{MM_PER_NM, RASTER_OFFSET_MM},
    scene::{self, Detail, Selection},
    thumbnail::{CHORD_NM, MAX_RASTER_WORK, Raster, bounds},
};

/// Exact top-face drill centres, sorted in board/1 order for indexed measurements. They include
/// blind vias from the top, whose holes the board solid leaves out.
pub fn drill_centres(board: BoardView<'_>) -> Vec<[i64; 3]> {
    let blind =
        board.vias().iter().filter(|via| via.span.is_some() && board.via_on_face(via, false)).map(|via| pcbcraft_board_solid::board1_xy(via.at));
    let mut points: Vec<_> =
        pcbcraft_board_solid::round_drills(board).into_iter().map(|hole| hole.center.0).chain(blind).map(|[x, y]| [x, y, 0]).collect();
    points.sort_unstable();
    points
}

/// A display body's intersection and whether any of its vertices survive the cut.
pub struct BodyCut {
    pub segments_nm: Vec<[[f64; 3]; 2]>,
    pub has_kept_vertices: bool,
}

/// Cut the board first, then each available placed model in the shared board/1 frame.
/// Use an empty library catalog: headless inspection does not open external libraries.
pub fn section_board(
    project: &pcbcraft_engine::Project,
    target: pcbcraft_engine::board::view::BoardTarget,
    plane: section::Plane,
) -> Result<(Thickness, Vec<BodyCut>, usize), String> {
    use pcbcraft_engine::library::sources::Catalog;
    use pcbcraft_geometry::substrate::BoardMesh;
    let board = project.board_view(target).ok_or("Unknown board")?;
    let (stock, thickness) = display_board(board, super::copper::CHORD_NM).map_err(|error| error.to_string())?;
    let mut cuts = Vec::new();
    let mut remaining = 32_768;
    let mut cut = |mesh: &BoardMesh| -> Result<(), String> {
        let segments_nm = section::segments(mesh, &plane);
        if segments_nm.len() > remaining || cuts.len() >= 8192 {
            return Err("Section exceeds 32768 segments or 8192 bodies; choose a simpler scene or cut".into());
        }
        remaining -= segments_nm.len();
        let has_kept_vertices = mesh.positions_nm.iter().any(|p| plane.keeps(p.map(|v| v as f64)));
        cuts.push(BodyCut { segments_nm, has_kept_vertices });
        Ok(())
    };
    cut(&stock)?;
    let bodies = super::components::Bodies::build(project, Some(&Catalog::default()), &stock, thickness.nm(), None, None, |_| {});
    bodies.visit_meshes(cut)?;
    Ok((thickness, cuts, bodies.skipped))
}

/// Largest accepted snapshot dimension in pixels on either axis.
pub const MAX_SIDE: u32 = 4096;
/// Default headless snapshot dimensions in pixels.
pub const DEFAULT_SIZE: [u32; 2] = [800, 600];
/// Transparent background pixel emitted outside the board silhouette.
pub const BACKGROUND: [u8; 4] = [0, 0, 0, 0];

/// Every named view supported by headless snapshots, in deterministic order.
pub const ALL_VIEWS: [StandardView; 7] =
    [StandardView::Top, StandardView::Bottom, StandardView::Front, StandardView::Back, StandardView::Left, StandardView::Right, StandardView::Iso];

/// Parse a lowercase named-view identifier accepted by CLI and headless MCP snapshot commands.
pub fn parse_view(name: &str) -> Option<StandardView> {
    match name {
        "top" => Some(StandardView::Top),
        "bottom" => Some(StandardView::Bottom),
        "front" => Some(StandardView::Front),
        "back" => Some(StandardView::Back),
        "left" => Some(StandardView::Left),
        "right" => Some(StandardView::Right),
        "iso" | "isometric" => Some(StandardView::Iso),
        _ => None,
    }
}

/// Stable orientation label matching live `view.set_render_orientation`.
pub const fn view_name(view: StandardView) -> &'static str {
    match view {
        StandardView::Top => "top",
        StandardView::Bottom => "bottom",
        StandardView::Front => "front",
        StandardView::Back => "back",
        StandardView::Left => "left",
        StandardView::Right => "right",
        StandardView::Iso => "isometric",
    }
}

/// Short filename slug for golden snapshots and CLI diagnostics.
pub const fn view_slug(view: StandardView) -> &'static str {
    match view {
        StandardView::Top => "top",
        StandardView::Bottom => "bottom",
        StandardView::Front => "front",
        StandardView::Back => "back",
        StandardView::Left => "left",
        StandardView::Right => "right",
        StandardView::Iso => "iso",
    }
}

/// Reject zero or oversized snapshot dimensions before opening or rendering a board.
pub fn check_size(size: [u32; 2]) -> Result<(), String> {
    if size.iter().all(|side| (1..=MAX_SIDE).contains(side)) {
        Ok(())
    } else {
        Err(format!("snapshot size {} × {} must be between 1 and {MAX_SIDE} pixels on each side", size[0], size[1]))
    }
}

/// An 8-bit unpremultiplied RGBA image with rows ordered top to bottom.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

/// Channel and pixel differences between two same-sized images.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Difference {
    /// Largest single-channel absolute delta across all pixels, in `0..=255`.
    pub max_channel: u8,
    /// Number of pixels with any differing channel.
    pub differing_pixels: usize,
    /// Total number of pixels compared.
    pub pixels: usize,
}

impl Difference {
    /// Whether no channel differs by more than `max_channel` and at most `max_fraction` of
    /// pixels differ at all.
    pub fn within(&self, max_channel: u8, max_fraction: f64) -> bool {
        self.max_channel <= max_channel && self.differing_pixels as f64 <= max_fraction * self.pixels as f64
    }
}

impl Image {
    /// Create a uniform RGBA image after validating `size`.
    pub fn filled(size: [u32; 2], rgba: [u8; 4]) -> Result<Self, String> {
        check_size(size)?;
        let pixels = (size[0] as usize).checked_mul(size[1] as usize).ok_or("snapshot pixel count overflow")?;
        Ok(Self { width: size[0], height: size[1], rgba: rgba.repeat(pixels) })
    }

    /// Take row-major RGBA pixels that fill `size` exactly.
    pub(crate) fn from_rgba(size: [u32; 2], rgba: Vec<u8>) -> Result<Self, String> {
        check_size(size)?;
        if rgba.len() != size[0] as usize * size[1] as usize * 4 {
            return Err("the pixels do not match the image size".to_owned());
        }
        Ok(Self { width: size[0], height: size[1], rgba })
    }

    /// Image width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Image height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Raw 8-bit RGBA pixels in row-major order.
    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    /// Pixel at `(x, y)`, or `None` when outside the image.
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let at = (y as usize * self.width as usize + x as usize) * 4;
        self.rgba.get(at..at + 4).and_then(|pixel| pixel.try_into().ok())
    }

    /// Overwrite one pixel; out-of-bounds coordinates are ignored.
    pub fn set_pixel(&mut self, x: u32, y: u32, rgba: [u8; 4]) {
        if x < self.width && y < self.height {
            let at = (y as usize * self.width as usize + x as usize) * 4;
            if let Some(pixel) = self.rgba.get_mut(at..at + 4) {
                pixel.copy_from_slice(&rgba);
            }
        }
    }

    /// Encode as an 8-bit RGBA PNG.
    pub fn to_png(&self) -> Result<Vec<u8>, String> {
        let buffer = image::RgbaImage::from_raw(self.width, self.height, self.rgba.clone()).ok_or("PNG buffer does not match its size")?;
        let mut bytes = Cursor::new(Vec::new());
        buffer.write_to(&mut bytes, image::ImageFormat::Png).map_err(|error| format!("PNG: {error}"))?;
        Ok(bytes.into_inner())
    }

    /// Encode as a base64 PNG string for headless MCP image replies.
    pub fn to_png_base64(&self) -> Result<String, String> {
        Ok(base64::engine::general_purpose::STANDARD.encode(self.to_png()?))
    }

    /// Decode a bounded PNG into 8-bit RGBA pixels.
    pub fn from_png(bytes: &[u8]) -> Result<Self, String> {
        let dimensions = image::ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Png)
            .into_dimensions()
            .map_err(|error| format!("PNG: {error}"))?;
        check_size([dimensions.0, dimensions.1])?;
        let decoded = image::load_from_memory_with_format(bytes, image::ImageFormat::Png).map_err(|error| format!("PNG: {error}"))?.to_rgba8();
        let (width, height) = decoded.dimensions();
        check_size([width, height])?;
        Ok(Self { width, height, rgba: decoded.into_raw() })
    }

    /// Compare against another image of identical dimensions, or `None` when dimensions differ.
    pub fn difference(&self, other: &Self) -> Option<Difference> {
        if (self.width, self.height) != (other.width, other.height) {
            return None;
        }
        let mut difference = Difference { max_channel: 0, differing_pixels: 0, pixels: self.rgba.len() / 4 };
        for (a, b) in self.rgba.as_chunks::<4>().0.iter().zip(other.rgba.as_chunks::<4>().0) {
            let channel = a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0);
            difference.max_channel = difference.max_channel.max(channel);
            difference.differing_pixels += usize::from(channel > 0);
        }
        Some(difference)
    }
}

/// What a snapshot shows of the board's copper pours. Pours are derived, never saved, so a
/// snapshot fills them the way the desktop 3D view shows them: the same completed fill, or the
/// same fill calculation when none has completed yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pours {
    /// The board has no copper zones.
    None,
    /// The zones' current fill is drawn on its copper layers.
    Filled,
    /// The zones are filled, but no layer with a filled zone is shown.
    Hidden,
    /// Pours were removed with Remove pours; zone outlines stay unfilled until Pour copper.
    Removed,
    /// The fill could not be calculated, so the image has no pours; the message says why.
    Unavailable(String),
}

impl Pours {
    /// Stable lowercase name for CLI output and MCP metadata.
    pub const fn name(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Filled => "filled",
            Self::Hidden => "hidden",
            Self::Removed => "removed",
            Self::Unavailable(_) => "unavailable",
        }
    }
}

/// Rendered snapshot pixels paired with the board's resolved thickness provenance and what the
/// image shows of its copper pours.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub image: Image,
    pub thickness: Thickness,
    pub pours: Pours,
}

/// The board's current copper fill through the engine's shared fill path. A completed fill
/// (the one the desktop 3D view draws) is reused; otherwise the same calculation the desktop's
/// fill job runs is made here, synchronously, without saving anything. Removed pours stay
/// removed, as on the desktop.
pub(super) fn current_fill(board: BoardView<'_>) -> (Option<Arc<Fill>>, Pours) {
    if board.zones().is_empty() {
        return (None, Pours::None);
    }
    if !board.zone_fill_enabled() {
        return (None, Pours::Removed);
    }
    if let Some((_, fill)) = board.completed_zone_fill() {
        return (Some(fill), Pours::Filled);
    }
    match pcbcraft_engine::board::fill::compute(board) {
        Ok(fill) => (Some(fill), Pours::Filled),
        Err(message) => (None, Pours::Unavailable(message)),
    }
}

/// Render a deterministic headless PNG-ready snapshot of `board` from a named `StandardView`.
/// Reuses the shared 3D render workspace scene and software rasterizer without requiring a GPU
/// or mutating any saved project state. Copper pours are filled as in the desktop 3D view (see
/// [`Pours`]).
pub fn render_board(board: BoardView<'_>, view: StandardView, size: [u32; 2]) -> Result<Snapshot, String> {
    check_size(size)?;
    let (fill, pours) = current_fill(board);
    let (image, thickness) = render_with_fill(board, view, size, fill.as_deref())?;
    Ok(Snapshot { image, thickness, pours })
}

/// Render `board` with exactly the given copper `fill` (none draws no pours).
fn render_with_fill(board: BoardView<'_>, view: StandardView, size: [u32; 2], fill: Option<&Fill>) -> Result<(Image, Thickness), String> {
    check_size(size)?;
    let layers = scene::layers(board);
    let detail = Detail { chord_nm: CHORD_NM, footprint_references: true, board_silkscreen: true };
    let (stock, thickness) = display_board(board, detail.chord_nm).map_err(|error| format!("board substrate: {error}"))?;
    let mut camera = Camera::default();
    camera.set_view(view);
    let (right, up, back) = camera.basis();
    let project = |point: Vec3| Vec3::new(point.dot(right), -point.dot(up), point.dot(back));
    let stock_points = || stock.positions_nm.iter().map(|&[x, y, z]| Vec3::new(x as f64, y as f64, z as f64) * MM_PER_NM);
    let origin = bounds(stock_points()).center();
    let pixel_size = [size[0] as usize, size[1] as usize];
    let pixel_count = pixel_size[0].checked_mul(pixel_size[1]).ok_or("snapshot pixel count overflow")?;
    let budget = pixel_count.saturating_mul(64).max(MAX_RASTER_WORK);
    let mut best_subpixel: Option<(f64, [usize; 2], Color32)> = None;
    let mut raster = Raster::new_sized(bounds(stock_points().map(|point| project(point - origin))), pixel_size, budget)?;
    let light = (right * -0.35 + up * 0.55 + back).normalized().unwrap_or(back);
    let visible_layers =
        layers.iter().enumerate().filter(|(_, layer)| layer.side.is_some()).fold(0, |mask, (index, _)| mask | scene::layer_bit(index));
    let selection = Selection { layers: visible_layers, visibility: Visibility::ALL, fill, artwork_only: false };
    scene::visit_with_detail(&stock, board, thickness.nm(), RASTER_OFFSET_MM, detail, selection, |material, _, points, normals| {
        let normal = (normals[0] + normals[1] + normals[2]) * (1.0 / 3.0);
        if normal.dot(back) <= 0.0 {
            return;
        }
        let [r, g, b, _] = material.rgba();
        let strength = 0.68 + 0.38 * normal.dot(light).max(0.0);
        let shade = |channel| (f64::from(channel) * strength).round().min(255.0) as u8;
        let color = Color32::from_rgb(shade(r), shade(g), shade(b));
        let projected = points.map(project);
        raster.draw(projected, color);
        let centroid = (projected[0] + projected[1] + projected[2]) * (1.0 / 3.0);
        if centroid.z.is_finite()
            && let Some(pixel) = raster.nearest_pixel(centroid)
            && best_subpixel.is_none_or(|(best_z, _, _)| centroid.z > best_z)
        {
            best_subpixel = Some((centroid.z, pixel, color));
        }
    })?;
    let mut image = raster.finish_unchecked().map_err(str::to_owned)?;
    if !image.pixels.iter().any(|&color| color != Color32::TRANSPARENT) {
        let Some((_, [sx, sy], color)) = best_subpixel else {
            return Err("board surface contains no visible pixels".to_owned());
        };
        if let Some(pixel) = image.pixels.get_mut(sy * pixel_size[0] + sx) {
            *pixel = color;
        }
    }
    let rgba = image.pixels.iter().flat_map(|color| color.to_array()).collect();
    Ok((Image { width: size[0], height: size[1], rgba }, thickness))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use pcbcraft_engine::{
        INITIALIZE_BOARD_SETUP, SET_BOARD_SETUP, Session,
        board::{drawing::ADD_DRAWING, setup::LayerPurpose, view::BoardView},
    };
    use serde_json::{Value, json};

    use super::*;

    /// Size of the committed golden PNGs across all seven named views.
    const GOLDEN_SIZE: [u32; 2] = [240, 160];
    /// Maximum allowed channel delta (out of 255) and differing pixel ratio (0.5%).
    const MAX_CHANNEL: u8 = 8;
    const MAX_FRACTION: f64 = 0.005;

    fn apply(session: &mut Session, command: &str, mut params: Value) {
        params["expected_revision"] = json!(session.revision());
        session.apply(command, &params).unwrap();
    }

    fn board_view(session: &Session) -> BoardView<'_> {
        let project = session.project().unwrap();
        project.board_view(project.board_target().unwrap()).unwrap()
    }

    fn draw_outline(session: &mut Session, points: &[[i64; 2]]) {
        let layer = board_view(session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let points: Vec<_> = points.iter().map(|[x, y]| json!({"x_nm": x, "y_nm": y})).collect();
        apply(session, ADD_DRAWING, json!({"layer": layer, "points": points, "closed": true, "stroke_nm": 250_000}));
    }

    /// Asymmetric 50 × 30 mm two-layer board built strictly through shared commands, with an
    /// off-center cutout, a 3 mm plated through via and a top copper track so every named view
    /// has distinct silhouette and material detail.
    fn fixture(thickness_nm: Option<i64>) -> Session {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board": true})).unwrap();
        apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers": 2}));
        if let Some(nm) = thickness_nm {
            let mut setup = session.inspect()["project"]["board"]["setup"].clone();
            setup["stackup"]["finished_thickness_nm"] = json!(nm);
            setup["stackup"]["declared_minimum_thickness_nm"] = json!(nm - 100_000);
            apply(&mut session, SET_BOARD_SETUP, json!({"setup": setup}));
        }
        draw_outline(&mut session, &[[5_000_000, -3_000_000], [55_000_000, -3_000_000], [55_000_000, 27_000_000], [5_000_000, 27_000_000]]);
        draw_outline(&mut session, &[[36_000_000, 8_000_000], [42_000_000, 8_000_000], [42_000_000, 12_000_000], [36_000_000, 12_000_000]]);
        apply(
            &mut session,
            "pcb.add_via",
            json!({"at": {"x_nm": 12_000_000, "y_nm": 6_000_000}, "via_diameter_nm": 4_000_000, "via_drill_nm": 3_000_000}),
        );
        let top_copper = board_view(&session)
            .layers()
            .into_iter()
            .find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(pcbcraft_engine::board::setup::Side::Front))
            .unwrap()
            .id;
        apply(
            &mut session,
            pcbcraft_engine::ADD_TRACKS,
            json!({
                "layer": top_copper,
                "width_nm": 1_000_000,
                "points": [{"x_nm": 12_000_000, "y_nm": 6_000_000}, {"x_nm": 28_000_000, "y_nm": 20_000_000}],
            }),
        );
        session
    }

    /// Up to 32 pixels whose channels differ by more than [`MAX_CHANNEL`], as
    /// `(x, y) golden -> rendered`, so a failure shows exactly which pixels changed.
    fn changed_pixels(golden: &Image, rendered: &Image) -> String {
        let mut lines = String::new();
        let mut listed = 0;
        for y in 0..golden.height().min(rendered.height()) {
            for x in 0..golden.width().min(rendered.width()) {
                let (Some(a), Some(b)) = (golden.pixel(x, y), rendered.pixel(x, y)) else { continue };
                if a.iter().zip(b).any(|(a, b)| a.abs_diff(b) > MAX_CHANNEL) && listed < 32 {
                    listed += 1;
                    lines.push_str(&format!("\n  ({x}, {y}) {a:?} -> {b:?}"));
                }
            }
        }
        lines
    }

    fn golden_path(view: StandardView) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/board_3d").join(format!("{}.png", view_slug(view)))
    }

    fn update_snapshots(value: Option<&std::ffi::OsStr>) -> bool {
        value == Some(std::ffi::OsStr::new("1"))
    }

    #[test]
    fn golden_rewrites_require_an_explicit_one() {
        for (value, rewrite) in [(None, false), (Some(""), false), (Some("0"), false), (Some("1"), true)] {
            assert_eq!(update_snapshots(value.map(std::ffi::OsStr::new)), rewrite);
        }
    }

    /// Every named view renders deterministically and matches its committed golden PNG within
    /// <= 8/255 channel delta and <= 0.5% differing pixels. `UPDATE_SNAPSHOTS=1` regenerates
    /// the committed goldens.
    #[test]
    fn named_view_snapshots_match_committed_goldens() {
        let session = fixture(Some(1_600_000));
        let board = board_view(&session);
        let update = update_snapshots(std::env::var_os("UPDATE_SNAPSHOTS").as_deref());
        let mut failures = Vec::new();
        for view in ALL_VIEWS {
            let rendered = render_board(board, view, GOLDEN_SIZE).unwrap();
            let repeat = render_board(board, view, GOLDEN_SIZE).unwrap();
            assert_eq!(rendered, repeat, "non-deterministic render for {}", view_name(view));
            let png = rendered.image.to_png().unwrap();
            assert_eq!(png, repeat.image.to_png().unwrap(), "non-deterministic PNG for {}", view_name(view));
            let path = golden_path(view);
            if update {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, &png).unwrap();
                continue;
            }
            let Ok(bytes) = std::fs::read(&path) else {
                failures.push(format!("missing golden snapshot {} (re-run with UPDATE_SNAPSHOTS=1)", path.display()));
                continue;
            };
            let golden = Image::from_png(&bytes).unwrap();
            match rendered.image.difference(&golden) {
                Some(difference) if difference.within(MAX_CHANNEL, MAX_FRACTION) => {}
                difference => failures.push(format!("{}: {difference:?}{}", view_slug(view), changed_pixels(&golden, &rendered.image))),
            }
        }
        assert!(failures.is_empty(), "snapshots differ from committed goldens:\n{}", failures.join("\n"));
    }

    /// Top and bottom views render visible board surfaces, leave openings and exterior margins
    /// transparent, differ from each other, and never mutate the project.
    #[test]
    fn named_views_render_material_and_openings_without_mutating_project() {
        let session = fixture(Some(1_600_000));
        let revision = session.revision();
        let before = pcbcraft_engine::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
        let board = board_view(&session);
        let top = render_board(board, StandardView::Top, GOLDEN_SIZE).unwrap();
        let bottom = render_board(board, StandardView::Bottom, GOLDEN_SIZE).unwrap();
        let iso = render_board(board, StandardView::Iso, GOLDEN_SIZE).unwrap();
        assert_eq!(top.thickness, Thickness::SpecifiedFinishedNm(1_600_000));
        assert_eq!(top.image.pixel(0, 0), Some(BACKGROUND), "outside board margin is transparent");
        let opaque = |img: &Image| img.rgba().as_chunks::<4>().0.iter().filter(|px| **px != BACKGROUND).count();
        assert!(opaque(&top.image) > 10_000, "top view should cover most of the board");
        assert!(opaque(&bottom.image) > 10_000, "bottom view should cover most of the board");
        assert!(opaque(&iso.image) > 5_000, "isometric view should render visible board geometry");
        assert_ne!(top.image, bottom.image);
        assert_ne!(top.image, iso.image);
        assert_eq!(session.revision(), revision);
        assert_eq!(pcbcraft_engine::persistence::encode_documents(session.snapshot().unwrap()).unwrap(), before);
    }

    /// A board with a copper pour renders that pour, as the desktop 3D view does: the completed
    /// fill visibly changes the snapshot, a saved copy reopened without any fill (as the CLI and
    /// headless MCP open it) calculates the same fill and the same image, and after Remove pours
    /// the snapshot matches the pour-free rendering.
    #[test]
    fn copper_pours_appear_in_snapshots_as_in_the_desktop_view() {
        let mut h = crate::tests::fill_harness();
        let ctx = h.ctx.clone();
        let (target, filled, bare, reopened) = {
            let project = h.state().session.snapshot().unwrap();
            let target = project.board_target().unwrap();
            let board = project.board_view(target).unwrap();
            assert!(!board.zones().is_empty());
            assert!(board.completed_zone_fill().is_some(), "the desktop fill completed");
            let filled = render_board(board, StandardView::Top, GOLDEN_SIZE).unwrap();
            let bare = render_with_fill(board, StandardView::Top, GOLDEN_SIZE, None).unwrap().0;
            let documents = pcbcraft_engine::persistence::encode_documents(Arc::clone(&project)).unwrap();
            let saved = pcbcraft_engine::persistence::prepare_opened(pcbcraft_engine::persistence::decode_documents(&documents).unwrap()).unwrap();
            let saved_board = saved.board_view(target).unwrap();
            assert!(saved_board.completed_zone_fill().is_none(), "fills are not saved");
            let reopened = render_board(saved_board, StandardView::Top, GOLDEN_SIZE).unwrap();
            (target, filled, bare, reopened)
        };
        assert_eq!(filled.pours, Pours::Filled);
        let difference = filled.image.difference(&bare).unwrap();
        assert!(!difference.within(MAX_CHANNEL, MAX_FRACTION), "the pour must visibly change the snapshot: {difference:?}");
        assert_eq!(reopened, filled);

        h.state_mut().queue_zone_unfill(&ctx, &json!({"board": target.board})).unwrap();
        let project = h.state().session.snapshot().unwrap();
        let removed = render_board(project.board_view(target).unwrap(), StandardView::Top, GOLDEN_SIZE).unwrap();
        assert_eq!(removed.pours, Pours::Removed);
        assert_eq!(removed.image, bare);
    }

    /// A board without zones reports no pours.
    #[test]
    fn boards_without_zones_report_no_pours() {
        let session = fixture(Some(1_600_000));
        assert_eq!(render_board(board_view(&session), StandardView::Top, GOLDEN_SIZE).unwrap().pours, Pours::None);
    }

    /// Undeclared board thickness renders with the nominal 1.6 mm fallback provenance.
    #[test]
    fn undeclared_thickness_reports_nominal_fallback() {
        let session = fixture(None);
        let snapshot = render_board(board_view(&session), StandardView::Front, GOLDEN_SIZE).unwrap();
        assert_eq!(snapshot.thickness, Thickness::NominalFallback);
        assert!(snapshot.image.rgba().as_chunks::<4>().0.iter().any(|px| *px != BACKGROUND));
    }

    /// Golden tolerance accepts channel delta 8 and 0.5% differing pixels, rejecting 9 or 1 extra pixel.
    #[test]
    fn golden_tolerance_enforces_exact_channel_and_fraction_bounds() {
        let base = Image::filled([100, 100], [100, 100, 100, 255]).unwrap();
        let with = |pixels: u32, offset: u8| {
            let mut image = base.clone();
            for index in 0..pixels {
                image.set_pixel(index % 100, index / 100, [100 + offset, 100, 100, 255]);
            }
            image.difference(&base).unwrap()
        };
        assert!(with(1, 8).within(MAX_CHANNEL, MAX_FRACTION));
        assert!(!with(1, 9).within(MAX_CHANNEL, MAX_FRACTION));
        assert!(with(50, 1).within(MAX_CHANNEL, MAX_FRACTION));
        assert!(!with(51, 1).within(MAX_CHANNEL, MAX_FRACTION));
        assert_eq!(base.difference(&Image::filled([100, 99], [0; 4]).unwrap()), None);
    }

    /// View name parsing accepts the lowercase standard view names and refuses unknown spellings.
    #[test]
    fn named_view_parsing_matches_standard_views() {
        for view in ALL_VIEWS {
            assert_eq!(parse_view(view_name(view)), Some(view));
            assert_eq!(parse_view(view_slug(view)), Some(view));
        }
        assert_eq!(parse_view("iso"), Some(StandardView::Iso));
        assert_eq!(parse_view("isometric"), Some(StandardView::Iso));
        for bad in ["Top", "ISO", "section", "home", ""] {
            assert_eq!(parse_view(bad), None, "{bad}");
        }
    }

    /// Snapshot dimensions are bounded to 1..=4096 pixels per side and round-trip PNG lossless.
    #[test]
    fn snapshot_size_bounds_and_png_round_trip() {
        assert!(check_size([1, 1]).is_ok());
        assert!(check_size([MAX_SIDE, 1]).is_ok());
        assert!(check_size([0, 10]).is_err());
        assert!(check_size([10, 0]).is_err());
        assert!(check_size([MAX_SIDE + 1, 1]).is_err());
        let mut image = Image::filled([3, 2], [1, 2, 3, 255]).unwrap();
        image.set_pixel(2, 1, [250, 0, 7, 128]);
        assert_eq!(Image::from_png(&image.to_png().unwrap()).unwrap(), image);
        assert!(Image::from_png(b"not a png").is_err());
    }

    /// Tiny supported aspect ratios (such as `1x2` for a 50x30 mm board in Top view, where the
    /// fitted board falls between pixel-center rows `0.5` and `1.5`) still render a valid PNG.
    #[test]
    fn tiny_subpixel_snapshot_sizes_render_png() {
        let session = fixture(Some(1_600_000));
        let board = board_view(&session);
        for view in ALL_VIEWS {
            for size in [[1, 1], [1, 2], [2, 1], [1, 8], [8, 1]] {
                let snapshot = render_board(board, view, size).unwrap();
                assert_eq!([snapshot.image.width(), snapshot.image.height()], size);
                assert!(
                    snapshot.image.rgba().as_chunks::<4>().0.iter().any(|px| *px != BACKGROUND),
                    "expected visible board pixel for {} at {size:?}",
                    view_name(view)
                );
                let png = snapshot.image.to_png().unwrap();
                assert_eq!(Image::from_png(&png).unwrap(), snapshot.image);
            }
        }
    }
}
