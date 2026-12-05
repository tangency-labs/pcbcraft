//! Read-only finding ink. Small selections use ordinary shapes; larger ones rasterize and
//! upload into retained tiled textures in bounded steps for the current transform, clip and theme,
//! keeping the last ready tiles painted under the updated camera while replacements rebuild.
use egui::{Color32, ColorImage, Mesh, Painter, Pos2, Rect, Shape, Stroke, TextureHandle, TextureOptions, epaint::Vertex, pos2};
use pcbcraft_engine::schematic::{GRID_NM, Point};

use crate::canvas_camera::Camera;

const DIRECT_CUES: usize = 32;
const CUES_PER_BATCH: usize = 256;
const TILE_PX: usize = 256;
const MAX_TEX_DIM: usize = 2048;
const MAX_PIXELS_PER_PAINT: usize = 250_000;

#[derive(Debug, PartialEq)]
pub(super) enum Cue {
    Pad([Point; 4]),
    Track([Point; 2]),
    Via { at: Point, radius_nm: i64 },
}

impl Cue {
    fn shape(&self, screen: impl Fn(Point) -> Pos2, scale: f32, stroke: Stroke) -> Shape {
        match *self {
            Self::Pad(corners) => Shape::closed_line(corners.map(screen).to_vec(), stroke),
            Self::Track(ends) => Shape::line_segment(ends.map(screen), stroke),
            Self::Via { at, radius_nm } => Shape::circle_stroke(screen(at), (radius_nm as f32 * scale).max(3.), stroke),
        }
    }

    fn visible(&self, screen: impl Fn(Point) -> Pos2, scale: f32, clip: Rect) -> bool {
        let bounds = match *self {
            Self::Pad(corners) => Rect::from_points(&corners.map(screen)),
            Self::Track([start, end]) => Rect::from_two_pos(screen(start), screen(end)),
            Self::Via { at, radius_nm } => Rect::from_center_size(screen(at), egui::Vec2::splat(2. * (radius_nm as f32 * scale).max(3.))),
        };
        clip.expand(4.).intersects(bounds)
    }
}

#[derive(Debug, PartialEq)]
struct PaintKey {
    origin: Pos2,
    step: f32,
    mirrored: bool,
    clip: Rect,
    pixels_per_point: f32,
    colors: [Color32; 2],
}

struct ReadyOverlay {
    key: PaintKey,
    tiles: Vec<(Rect, TextureHandle)>,
}

impl std::fmt::Debug for ReadyOverlay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReadyOverlay").field("key", &self.key).field("tiles", &self.tiles.len()).finish()
    }
}

/// Map a tile rectangle captured under `from` into the screen coordinates of `to`.
fn map_tile_rect(rect: Rect, from: &PaintKey, to: &PaintKey) -> Option<Rect> {
    if !from.step.is_finite() || from.step <= 0.0 || !to.step.is_finite() || to.step <= 0.0 {
        return None;
    }
    let ratio = f64::from(to.step) / f64::from(from.step);
    if !ratio.is_finite() || ratio <= 0.0 {
        return None;
    }
    let map_y = |y: f32| (f64::from(to.origin.y) + (f64::from(y) - f64::from(from.origin.y)) * ratio) as f32;
    let (min_x, max_x) = if from.mirrored == to.mirrored {
        let map_x = |x: f32| (f64::from(to.origin.x) + (f64::from(x) - f64::from(from.origin.x)) * ratio) as f32;
        (map_x(rect.min.x), map_x(rect.max.x))
    } else {
        let map_x = |x: f32| (f64::from(to.origin.x) - (f64::from(x) - f64::from(from.origin.x)) * ratio) as f32;
        (map_x(rect.max.x), map_x(rect.min.x))
    };
    let mapped = Rect::from_min_max(pos2(min_x, map_y(rect.min.y)), pos2(max_x, map_y(rect.max.y)));
    (mapped.is_finite() && mapped.is_positive()).then_some(mapped)
}

fn paint_retained(painter: &Painter, retained: &ReadyOverlay, target: &PaintKey, clip: Rect) {
    let flip_x = retained.key.mirrored != target.mirrored;
    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    for (rect, handle) in &retained.tiles {
        let Some(mapped) = map_tile_rect(*rect, &retained.key, target) else { continue };
        if !mapped.intersects(clip) {
            continue;
        }
        if flip_x {
            let mut mesh = Mesh::with_texture(handle.id());
            mesh.vertices.extend([
                Vertex { pos: mapped.left_top(), uv: pos2(1.0, 0.0), color: Color32::WHITE },
                Vertex { pos: mapped.right_top(), uv: pos2(0.0, 0.0), color: Color32::WHITE },
                Vertex { pos: mapped.right_bottom(), uv: pos2(0.0, 1.0), color: Color32::WHITE },
                Vertex { pos: mapped.left_bottom(), uv: pos2(1.0, 1.0), color: Color32::WHITE },
            ]);
            mesh.indices.extend([0, 1, 2, 0, 2, 3]);
            painter.add(Shape::mesh(mesh));
        } else {
            painter.image(handle.id(), mapped, uv, Color32::WHITE);
        }
    }
}

struct OverlayCache {
    key: PaintKey,
    overlay_rect: Rect,
    width: usize,
    height: usize,
    cols: usize,
    scale_x: f32,
    scale_y: f32,
    r_out: f32,
    r_in: f32,
    downscaled: bool,
    next_cue: usize,
    /// Sparse CPU staging tiles storing `(outer_coverage, inner_coverage)` per pixel.
    /// Dropped per tile immediately upon GPU texture upload.
    staging: Vec<Option<Vec<[u8; 2]>>>,
    next_upload: usize,
    tiles: Vec<(Rect, TextureHandle)>,
}

impl std::fmt::Debug for OverlayCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OverlayCache")
            .field("key", &self.key)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("next_cue", &self.next_cue)
            .field("next_upload", &self.next_upload)
            .field("tiles", &self.tiles.len())
            .finish()
    }
}

impl OverlayCache {
    fn new(key: PaintKey, overlay_rect: Rect) -> Self {
        let ppp = key.pixels_per_point.max(0.5);
        let raw_w = (overlay_rect.width() * ppp).ceil().max(1.0);
        let raw_h = (overlay_rect.height() * ppp).ceil().max(1.0);
        let downscale = (raw_w.max(raw_h) / MAX_TEX_DIM as f32).max(1.0);
        let scale = ppp / downscale;
        let width = ((overlay_rect.width() * scale).ceil().max(1.0) as usize).min(MAX_TEX_DIM);
        let height = ((overlay_rect.height() * scale).ceil().max(1.0) as usize).min(MAX_TEX_DIM);
        let cols = width.div_ceil(TILE_PX);
        let rows = height.div_ceil(TILE_PX);
        let scale_x = width as f32 / overlay_rect.width();
        let scale_y = height as f32 / overlay_rect.height();
        Self {
            key,
            overlay_rect,
            width,
            height,
            cols,
            scale_x,
            scale_y,
            r_out: (2.0 * scale).max(1.5),
            r_in: (1.0 * scale).max(0.75),
            downscaled: downscale > 1.0,
            next_cue: 0,
            staging: vec![None; cols * rows],
            next_upload: 0,
            tiles: Vec::new(),
        }
    }

    fn ready(&self, total_cues: usize) -> bool {
        self.next_cue >= total_cues && self.next_upload >= self.staging.len()
    }

    fn skip_empty_uploads(&mut self) {
        while self.next_upload < self.staging.len() && self.staging[self.next_upload].is_none() {
            self.next_upload += 1;
        }
    }

    fn to_bitmap(&self, p: Pos2) -> [f64; 2] {
        [f64::from(p.x - self.overlay_rect.min.x) * f64::from(self.scale_x), f64::from(p.y - self.overlay_rect.min.y) * f64::from(self.scale_y)]
    }

    fn write_pixel(&mut self, px: usize, py: usize, cov_out: u8, cov_in: u8) {
        if cov_out == 0 && cov_in == 0 {
            return;
        }
        let tx = px / TILE_PX;
        let ty = py / TILE_PX;
        let tile_idx = ty * self.cols + tx;
        let x0 = tx * TILE_PX;
        let y0 = ty * TILE_PX;
        let tw = (x0 + TILE_PX).min(self.width) - x0;
        let th = (y0 + TILE_PX).min(self.height) - y0;
        let buf = self.staging[tile_idx].get_or_insert_with(|| vec![[0, 0]; tw * th]);
        let cell = &mut buf[(py - y0) * tw + (px - x0)];
        cell[0] = cell[0].max(cov_out);
        cell[1] = cell[1].max(cov_in);
    }

    fn raster_cue(&mut self, cue: &Cue, screen: impl Fn(Point) -> Pos2, world_scale: f32) -> usize {
        match *cue {
            Cue::Track([start, end]) => self.raster_segment(self.to_bitmap(screen(start)), self.to_bitmap(screen(end))),
            Cue::Pad(corners) => {
                let pts = corners.map(|p| self.to_bitmap(screen(p)));
                self.raster_segment(pts[0], pts[1])
                    + self.raster_segment(pts[1], pts[2])
                    + self.raster_segment(pts[2], pts[3])
                    + self.raster_segment(pts[3], pts[0])
            }
            Cue::Via { at, radius_nm } => {
                let center = self.to_bitmap(screen(at));
                let radius_pt = (radius_nm as f32 * world_scale).max(3.0);
                let radius_px = f64::from(radius_pt) * f64::from(self.scale_x.max(self.scale_y));
                self.raster_ring(center, radius_px)
            }
        }
    }

    /// Clip a segment in `f64` to the bitmap plus stroke margin, then walk its major axis
    /// in `O(length * radius)` pixel evaluations.
    fn raster_segment(&mut self, a: [f64; 2], b: [f64; 2]) -> usize {
        if !a[0].is_finite() || !a[1].is_finite() || !b[0].is_finite() || !b[1].is_finite() {
            return 0;
        }
        let pad = f64::from(self.r_out) + 1.0;
        let Some((p0, p1)) = clip_segment(a, b, -pad, self.width as f64 + pad, -pad, self.height as f64 + pad) else {
            return 0;
        };
        let dx = p1[0] - p0[0];
        let dy = p1[1] - p0[1];
        let len_sq = dx * dx + dy * dy;
        let r_out = f64::from(self.r_out);
        let r_in = f64::from(self.r_in);
        let mut pixels = 0usize;
        if dx.abs() >= dy.abs() {
            let (s, e) = if p0[0] <= p1[0] { (p0, p1) } else { (p1, p0) };
            let sdx = e[0] - s[0];
            let sdy = e[1] - s[1];
            let y_half = if sdx > 1e-6 { pad * (1.0 + (sdy / sdx).powi(2)).sqrt() } else { pad };
            let x_min = (s[0] - pad).floor().max(0.0) as usize;
            let x_max = ((e[0] + pad).ceil() as isize).min(self.width as isize - 1);
            if x_max < x_min as isize {
                return 0;
            }
            for px in x_min..=(x_max as usize) {
                let cx = px as f64 + 0.5;
                let t_line = if sdx > 1e-6 { ((cx - s[0]) / sdx).clamp(0.0, 1.0) } else { 0.0 };
                let y_center = s[1] + t_line * sdy;
                let y_min = (y_center - y_half).floor().max(0.0) as usize;
                let y_max = ((y_center + y_half).ceil() as isize).min(self.height as isize - 1);
                if y_max < y_min as isize {
                    continue;
                }
                for py in y_min..=(y_max as usize) {
                    let cy = py as f64 + 0.5;
                    let dist = dist_to_segment(cx, cy, p0, dx, dy, len_sq);
                    let cov_out = coverage(r_out, dist);
                    let cov_in = coverage(r_in, dist);
                    self.write_pixel(px, py, cov_out, cov_in);
                    pixels += 1;
                }
            }
        } else {
            let (s, e) = if p0[1] <= p1[1] { (p0, p1) } else { (p1, p0) };
            let sdx = e[0] - s[0];
            let sdy = e[1] - s[1];
            let x_half = if sdy > 1e-6 { pad * (1.0 + (sdx / sdy).powi(2)).sqrt() } else { pad };
            let y_min = (s[1] - pad).floor().max(0.0) as usize;
            let y_max = ((e[1] + pad).ceil() as isize).min(self.height as isize - 1);
            if y_max < y_min as isize {
                return 0;
            }
            for py in y_min..=(y_max as usize) {
                let cy = py as f64 + 0.5;
                let t_line = if sdy > 1e-6 { ((cy - s[1]) / sdy).clamp(0.0, 1.0) } else { 0.0 };
                let x_center = s[0] + t_line * sdx;
                let x_min = (x_center - x_half).floor().max(0.0) as usize;
                let x_max = ((x_center + x_half).ceil() as isize).min(self.width as isize - 1);
                if x_max < x_min as isize {
                    continue;
                }
                for px in x_min..=(x_max as usize) {
                    let cx = px as f64 + 0.5;
                    let dist = dist_to_segment(cx, cy, p0, dx, dy, len_sq);
                    let cov_out = coverage(r_out, dist);
                    let cov_in = coverage(r_in, dist);
                    self.write_pixel(px, py, cov_out, cov_in);
                    pixels += 1;
                }
            }
        }
        pixels
    }

    /// Rasterize only the visible ring arcs of a circle stroke in `O(min(radius, height) * stroke)`.
    fn raster_ring(&mut self, center: [f64; 2], radius: f64) -> usize {
        if !center[0].is_finite() || !center[1].is_finite() || !radius.is_finite() {
            return 0;
        }
        let pad = f64::from(self.r_out) + 1.0;
        let outer = radius + pad;
        let inner = (radius - pad).max(0.0);
        let y_min = (center[1] - outer).floor().max(0.0) as usize;
        let y_max = ((center[1] + outer).ceil() as isize).min(self.height as isize - 1);
        if y_max < y_min as isize {
            return 0;
        }
        let r_out = f64::from(self.r_out);
        let r_in = f64::from(self.r_in);
        let mut pixels = 0usize;
        for py in y_min..=(y_max as usize) {
            let cy = py as f64 + 0.5;
            let dy = cy - center[1];
            let dy_sq = dy * dy;
            let outer_sq = outer * outer;
            if dy_sq > outer_sq {
                continue;
            }
            let x_out = (outer_sq - dy_sq).sqrt();
            let spans = if inner > 0.0 && dy.abs() < inner {
                let x_in = (inner * inner - dy_sq).sqrt();
                [(center[0] - x_out, center[0] - x_in), (center[0] + x_in, center[0] + x_out)]
            } else {
                [(center[0] - x_out, center[0] + x_out), (1.0, 0.0)]
            };
            for (lo, hi) in spans {
                if hi < lo {
                    continue;
                }
                let x_min = lo.floor().max(0.0) as usize;
                let x_max = (hi.ceil() as isize).min(self.width as isize - 1);
                if x_max < x_min as isize {
                    continue;
                }
                for px in x_min..=(x_max as usize) {
                    let cx = px as f64 + 0.5;
                    let dist = ((cx - center[0]).hypot(dy) - radius).abs();
                    let cov_out = coverage(r_out, dist);
                    let cov_in = coverage(r_in, dist);
                    self.write_pixel(px, py, cov_out, cov_in);
                    pixels += 1;
                }
            }
        }
        pixels
    }

    fn build_tile_image(&self, tile_idx: usize, buf: &[[u8; 2]]) -> (Rect, ColorImage) {
        let tx = tile_idx % self.cols;
        let ty = tile_idx / self.cols;
        let x0 = tx * TILE_PX;
        let y0 = ty * TILE_PX;
        let x1 = (x0 + TILE_PX).min(self.width);
        let y1 = (y0 + TILE_PX).min(self.height);
        let tw = x1 - x0;
        let th = y1 - y0;
        let [outer, inner] = self.key.colors;
        let pixels = buf.iter().map(|&[outer_a, inner_a]| composite(outer, inner, outer_a, inner_a)).collect();
        let rect = Rect::from_min_max(
            pos2(self.overlay_rect.min.x + x0 as f32 / self.scale_x, self.overlay_rect.min.y + y0 as f32 / self.scale_y),
            pos2(self.overlay_rect.min.x + x1 as f32 / self.scale_x, self.overlay_rect.min.y + y1 as f32 / self.scale_y),
        );
        (rect, ColorImage::new([tw, th], pixels))
    }
}

fn dist_to_segment(px: f64, py: f64, p0: [f64; 2], dx: f64, dy: f64, len_sq: f64) -> f64 {
    let t = if len_sq > 1e-9 { (((px - p0[0]) * dx + (py - p0[1]) * dy) / len_sq).clamp(0.0, 1.0) } else { 0.0 };
    (px - (p0[0] + t * dx)).hypot(py - (p0[1] + t * dy))
}

fn coverage(radius: f64, dist: f64) -> u8 {
    ((radius + 0.5 - dist).clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Composite antialiased `inner` accent ink over `outer` halo ink in premultiplied RGBA.
fn composite(outer: Color32, inner: Color32, outer_a: u8, inner_a: u8) -> Color32 {
    if outer_a == 0 && inner_a == 0 {
        return Color32::TRANSPARENT;
    }
    let fo = f32::from(outer_a) / 255.0;
    let fi = f32::from(inner_a) / 255.0;
    let ao = fo * (f32::from(outer.a()) / 255.0);
    let ai = fi * (f32::from(inner.a()) / 255.0);
    let out_a = ai + ao * (1.0 - ai);
    if out_a <= 0.0 {
        return Color32::TRANSPARENT;
    }
    let blend = |oc: u8, ic: u8| -> u8 { (f32::from(ic) * fi + f32::from(oc) * fo * (1.0 - ai)).round().clamp(0.0, 255.0) as u8 };
    Color32::from_rgba_premultiplied(
        blend(outer.r(), inner.r()),
        blend(outer.g(), inner.g()),
        blend(outer.b(), inner.b()),
        (out_a * 255.0).round().clamp(0.0, 255.0) as u8,
    )
}

/// Liang-Barsky clip of segment `[a, b]` against `[min_x, max_x] x [min_y, max_y]`.
fn clip_segment(a: [f64; 2], b: [f64; 2], min_x: f64, max_x: f64, min_y: f64, max_y: f64) -> Option<([f64; 2], [f64; 2])> {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let mut t0 = 0.0_f64;
    let mut t1 = 1.0_f64;
    for (p, q) in [(-dx, a[0] - min_x), (dx, max_x - a[0]), (-dy, a[1] - min_y), (dy, max_y - a[1])] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return None;
                }
                t0 = t0.max(r);
            } else {
                if r < t0 {
                    return None;
                }
                t1 = t1.min(r);
            }
        }
    }
    Some(([a[0] + t0 * dx, a[1] + t0 * dy], [a[0] + t1 * dx, a[1] + t1 * dy]))
}

/// Exact board-local inspection geometry; it never contributes to edit selection.
#[derive(Debug, Default)]
pub(crate) struct FindingSelection {
    // Fixed-size cue chunks keep preparation allocations bounded as a row grows.
    chunks: Vec<Vec<Cue>>,
    cue_count: usize,
    bounds: Option<[Point; 2]>,
    cache: Option<OverlayCache>,
    retained: Option<ReadyOverlay>,
    #[cfg(test)]
    pub(crate) visits_this_paint: usize,
}

impl FindingSelection {
    pub(super) fn bounds(&self) -> Option<[Point; 2]> {
        self.bounds
    }

    pub(super) fn clear_cache(&mut self) {
        self.cache = None;
        self.retained = None;
    }

    fn total_cues(&self) -> usize {
        self.cue_count
    }

    #[cfg(test)]
    pub(super) fn cues(&self) -> impl Iterator<Item = &Cue> {
        self.chunks.iter().flatten()
    }

    #[cfg(test)]
    pub(crate) fn cue_count(&self) -> usize {
        self.total_cues()
    }

    #[cfg(test)]
    pub(crate) fn overlay_ready(&self) -> bool {
        self.cache.as_ref().is_some_and(|cache| cache.ready(self.total_cues()))
    }

    #[cfg(test)]
    pub(crate) fn overlay_texture_ids(&self) -> Vec<egui::TextureId> {
        let mut ids: Vec<_> = self.cache.as_ref().map(|cache| cache.tiles.iter().map(|(_, handle)| handle.id()).collect()).unwrap_or_default();
        if let Some(retained) = &self.retained {
            ids.extend(retained.tiles.iter().map(|(_, handle)| handle.id()));
        }
        ids
    }

    pub(super) fn add(&mut self, cue: Cue, points: impl IntoIterator<Item = Point>, inset: i64) {
        self.include(points, inset);
        if self.chunks.last().is_none_or(|last| last.len() == CUES_PER_BATCH) {
            self.chunks.push(Vec::with_capacity(CUES_PER_BATCH));
        }
        if let Some(chunk) = self.chunks.last_mut() {
            chunk.push(cue);
            self.cue_count += 1;
        }
    }

    /// Include physical stroke end caps and rotated pad extents before framing.
    pub(super) fn include(&mut self, points: impl IntoIterator<Item = Point>, inset: i64) {
        for at in points {
            let lo = Point { x_nm: at.x_nm.saturating_sub(inset), y_nm: at.y_nm.saturating_sub(inset) };
            let hi = Point { x_nm: at.x_nm.saturating_add(inset), y_nm: at.y_nm.saturating_add(inset) };
            let [min, max] = self.bounds.get_or_insert([lo, hi]);
            min.x_nm = min.x_nm.min(lo.x_nm);
            min.y_nm = min.y_nm.min(lo.y_nm);
            max.x_nm = max.x_nm.max(hi.x_nm);
            max.y_nm = max.y_nm.max(hi.y_nm);
        }
    }

    pub(crate) fn paint(&mut self, painter: &Painter, camera: &Camera, canvas: Rect) {
        #[cfg(test)]
        {
            self.visits_this_paint = 0;
        }
        let screen = |point| camera.screen(point, canvas);
        let clip = painter.clip_rect();
        // Include minimum on-screen via radius and stroke/antialiasing in the rejection.
        let Some([lo, hi]) = self.bounds else {
            self.clear_cache();
            return;
        };
        let overlay_rect = Rect::from_two_pos(screen(lo), screen(hi)).expand(8.).intersect(clip);
        if !overlay_rect.is_positive() || !overlay_rect.is_finite() {
            self.clear_cache();
            return;
        }
        let tokens = pcbcraft_chrome::Tokens::get();
        let strokes = [Stroke::new(4., tokens.board_canvas), Stroke::new(2., tokens.accent)];
        let scale = camera.unit_step() / GRID_NM as f32;
        let total_cues = self.total_cues();
        if total_cues <= DIRECT_CUES {
            self.clear_cache();
            if let Some(chunk) = self.chunks.first() {
                for cue in chunk {
                    #[cfg(test)]
                    {
                        self.visits_this_paint += 1;
                    }
                    if cue.visible(screen, scale, clip) {
                        painter.extend(strokes.map(|stroke| cue.shape(screen, scale, stroke)));
                    }
                }
            }
            return;
        }
        let ppp = painter.ctx().pixels_per_point();
        if !ppp.is_finite() || ppp <= 0.0 {
            self.clear_cache();
            return;
        }
        let key = PaintKey {
            origin: screen(Point { x_nm: 0, y_nm: 0 }),
            step: camera.unit_step(),
            mirrored: camera.mirrored(),
            clip,
            pixels_per_point: ppp,
            colors: strokes.map(|s| s.color),
        };
        if self.cache.as_ref().is_none_or(|cache| cache.key != key) {
            if let Some(prev) = self.cache.take()
                && prev.ready(total_cues)
            {
                self.retained = (!prev.tiles.is_empty()).then_some(ReadyOverlay { key: prev.key, tiles: prev.tiles });
            }
            self.cache = Some(OverlayCache::new(key, overlay_rect));
        }
        let Some(cache) = &mut self.cache else { return };
        if cache.next_cue < total_cues {
            let mut cues_done = 0usize;
            let mut pixels_done = 0usize;
            while cache.next_cue < total_cues {
                if cues_done >= CUES_PER_BATCH || (cues_done > 0 && pixels_done >= MAX_PIXELS_PER_PAINT) {
                    break;
                }
                let idx = cache.next_cue;
                cache.next_cue += 1;
                cues_done += 1;
                if let Some(cue) = self.chunks.get(idx / CUES_PER_BATCH).and_then(|c| c.get(idx % CUES_PER_BATCH))
                    && cue.visible(screen, scale, clip)
                {
                    pixels_done += cache.raster_cue(cue, screen, scale);
                }
            }
            #[cfg(test)]
            {
                self.visits_this_paint = cues_done;
            }
            if cache.next_cue >= total_cues {
                cache.skip_empty_uploads();
            }
        } else if cache.next_upload < cache.staging.len() {
            // Upload at most one non-empty tile (<= 256 KiB) per frame and drop its CPU staging.
            cache.skip_empty_uploads();
            if cache.next_upload < cache.staging.len() {
                let idx = cache.next_upload;
                cache.next_upload += 1;
                if let Some(buf) = cache.staging[idx].take() {
                    let (rect, image) = cache.build_tile_image(idx, &buf);
                    let options = if cache.downscaled { TextureOptions::LINEAR } else { TextureOptions::NEAREST };
                    let handle = painter.ctx().load_texture(format!("drc_overlay_tile_{idx}"), image, options);
                    cache.tiles.push((rect, handle));
                }
                cache.skip_empty_uploads();
            }
        }
        if cache.ready(total_cues) {
            self.retained = None;
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            for (rect, handle) in &cache.tiles {
                painter.image(handle.id(), *rect, uv, Color32::WHITE);
            }
        } else {
            if let Some(retained) = &self.retained {
                paint_retained(painter, retained, &cache.key, clip);
            }
            // Keep the ordinary focus marker (and any transformed last ready tiles) while
            // rasterizing and uploading the tiled overlay.
            painter.ctx().request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ops::Deref;
    use std::time::Instant;

    /// Clear `egui::TexturesDelta` on drop so `debug_assertions` builds (`--profile ci`)
    /// do not panic on unapplied font/tile deltas after test inspection.
    struct ScopedOutput(egui::FullOutput);

    impl Deref for ScopedOutput {
        type Target = egui::FullOutput;

        fn deref(&self) -> &Self::Target {
            &self.0
        }
    }

    impl Drop for ScopedOutput {
        fn drop(&mut self) {
            self.0.textures_delta.clear();
        }
    }

    /// Prove that even at 32,768 visible tracks, rasterization, tile upload, first-ready handoff,
    /// and steady-frame framework tessellation stay O(retained tiles) with zero steady uploads.
    #[test]
    fn overlay_handoff_stays_bounded_at_32768_visible_tracks() {
        const TRACKS: i64 = 32_768;
        let mut selection = FindingSelection::default();
        for i in 0..TRACKS {
            let x = (i % 256) * 200_000;
            let y = (i / 256) * 200_000;
            let ends = [Point { x_nm: x, y_nm: y }, Point { x_nm: x + 150_000, y_nm: y + 50_000 }];
            selection.add(Cue::Track(ends), ends, 125_000);
        }
        assert_eq!(selection.cue_count(), TRACKS as usize);

        let canvas = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(1400.0, 900.0));
        let mut camera = Camera::board();
        camera.request_frame_bounds(selection.bounds().unwrap());
        camera.set_uncovered(canvas, canvas);
        camera.set_uncovered(canvas, canvas);

        let ctx = egui::Context::default();
        let mut max_raster_ms = 0.0_f64;
        let mut max_upload_ms = 0.0_f64;
        let mut first_ready_ms = 0.0_f64;
        let mut first_ready_upload_bytes = 0usize;
        let mut raster_frames = 0usize;
        let mut upload_frames = 0usize;

        let tess_counts = |output: &egui::FullOutput, ids: &[egui::TextureId]| -> (usize, usize, usize) {
            let prims = ctx.tessellate(output.shapes.clone(), output.pixels_per_point);
            prims.into_iter().fold((0, 0, 0), |(p, v, i), clipped| match clipped.primitive {
                egui::epaint::Primitive::Mesh(mesh) if ids.contains(&mesh.texture_id) => (p + 1, v + mesh.vertices.len(), i + mesh.indices.len()),
                _ => (p, v, i),
            })
        };

        let run_frame = |selection: &mut FindingSelection, camera: &Camera| -> ScopedOutput {
            ScopedOutput(ctx.run_ui(egui::RawInput { screen_rect: Some(canvas), ..Default::default() }, |ui| {
                let painter = ui.painter_at(canvas);
                selection.paint(&painter, camera, canvas);
            }))
        };

        let mut first_ready_output = None;
        for _ in 0..512 {
            let t0 = Instant::now();
            let output = run_frame(&mut selection, &camera);
            let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
            assert!(selection.visits_this_paint <= CUES_PER_BATCH);
            let ids = selection.overlay_texture_ids();
            let mut uploaded_tiles = 0usize;
            let mut uploaded_bytes = 0usize;
            for (id, deltas) in &output.textures_delta.set {
                if ids.contains(id) {
                    uploaded_tiles += 1;
                    for delta in deltas {
                        let egui::ImageData::Color(image) = &delta.image;
                        uploaded_bytes += image.pixels.len() * 4;
                    }
                }
            }
            assert!(uploaded_tiles <= 1, "at most 1 tile uploaded per frame, got {uploaded_tiles}");
            assert!(uploaded_bytes <= TILE_PX * TILE_PX * 4);
            if selection.visits_this_paint > 0 {
                raster_frames += 1;
                max_raster_ms = max_raster_ms.max(elapsed_ms);
            } else if uploaded_tiles > 0 {
                upload_frames += 1;
                max_upload_ms = max_upload_ms.max(elapsed_ms);
            }
            if selection.overlay_ready() {
                first_ready_ms = elapsed_ms;
                first_ready_upload_bytes = uploaded_bytes;
                first_ready_output = Some(output);
                break;
            }
        }
        assert!(selection.overlay_ready(), "32,768-track overlay should finish within bounded frames");
        let tile_ids = selection.overlay_texture_ids();
        assert!(!tile_ids.is_empty() && tile_ids.len() <= 64);
        let first_output = first_ready_output.unwrap();
        let (prims, verts, indices) = tess_counts(&first_output, &tile_ids);
        assert_eq!(prims, tile_ids.len());
        assert_eq!(verts, tile_ids.len() * 4);
        assert_eq!(indices, tile_ids.len() * 6);

        // Measure 5 steady frames including full framework tessellation.
        let mut max_steady_ms = 0.0_f64;
        for _ in 0..5 {
            let t0 = Instant::now();
            let output = run_frame(&mut selection, &camera);
            let (sp, sv, si) = tess_counts(&output, &tile_ids);
            let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
            max_steady_ms = max_steady_ms.max(elapsed_ms);
            assert_eq!(selection.visits_this_paint, 0);
            assert_eq!(output.textures_delta.set.iter().filter(|(id, _)| tile_ids.contains(id)).count(), 0);
            assert_eq!((sp, sv, si), (prims, verts, indices));
        }

        let tess_bounds = |output: &egui::FullOutput, ids: &[egui::TextureId]| -> Rect {
            let prims = ctx.tessellate(output.shapes.clone(), output.pixels_per_point);
            prims.into_iter().fold(Rect::NOTHING, |acc, clipped| match clipped.primitive {
                egui::epaint::Primitive::Mesh(mesh) if ids.contains(&mesh.texture_id) => {
                    mesh.vertices.iter().fold(acc, |bounds, v| bounds.union(Rect::from_pos(v.pos)))
                }
                _ => acc,
            })
        };

        let uploaded_for = |output: &egui::FullOutput, ids: &[egui::TextureId]| -> (usize, usize) {
            let mut tiles = 0usize;
            let mut bytes = 0usize;
            for (id, deltas) in &output.textures_delta.set {
                if ids.contains(id) {
                    tiles += 1;
                    for delta in deltas {
                        let egui::ImageData::Color(image) = &delta.image;
                        bytes += image.pixels.len() * 4;
                    }
                }
            }
            (tiles, bytes)
        };

        // Pan by a few points: the very next frame must keep painting the transformed last ready
        // tiles (never blanking), even across consecutive pan frames before rebuild completes.
        let before_pan_bounds = tess_bounds(&first_output, &tile_ids);
        let before_origin = camera.screen(Point { x_nm: 0, y_nm: 0 }, canvas);
        let center = camera.center();
        let pan_delta_nm = Point { x_nm: center.x_nm + 500_000, y_nm: center.y_nm + 250_000 };
        camera.center_on(pan_delta_nm);
        let after_origin = camera.screen(Point { x_nm: 0, y_nm: 0 }, canvas);
        let expected_shift = after_origin - before_origin;
        assert!(expected_shift.length() > 1.0, "expected visible screen shift from pan");

        let t0 = Instant::now();
        let pan_output = run_frame(&mut selection, &camera);
        let post_pan_ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert!(!selection.overlay_ready(), "rebuild should still be in progress on first pan frame");
        assert!(selection.visits_this_paint <= CUES_PER_BATCH);
        let (pan_prims, pan_verts, pan_indices) = tess_counts(&pan_output, &tile_ids);
        assert!(pan_prims > 0 && pan_prims <= tile_ids.len(), "first pan frame must keep painting retained tiles, got {pan_prims}");
        assert_eq!((pan_verts, pan_indices), (pan_prims * 4, pan_prims * 6));
        let pan_bounds = tess_bounds(&pan_output, &tile_ids);
        assert!((pan_bounds.min - (before_pan_bounds.min + expected_shift)).length() < 0.5);

        // A second pan before rebuild finishes must preserve the same retained ready tiles.
        let pan_delta_2 = Point { x_nm: pan_delta_nm.x_nm + 1_000_000, y_nm: pan_delta_nm.y_nm };
        camera.center_on(pan_delta_2);
        let pan2_output = run_frame(&mut selection, &camera);
        assert!(!selection.overlay_ready());
        let (pan2_prims, _, _) = tess_counts(&pan2_output, &tile_ids);
        assert!(pan2_prims > 0 && pan2_prims <= tile_ids.len(), "continuous pan must keep painting retained tiles");

        // Finish rebuild after pan: replacement tiles swap in atomically and drop old textures.
        let mut post_pan_output = None;
        for _ in 0..512 {
            let output = run_frame(&mut selection, &camera);
            let ids = selection.overlay_texture_ids();
            let (uploaded_tiles, uploaded_bytes) = uploaded_for(&output, &ids);
            assert!(uploaded_tiles <= 1);
            assert!(uploaded_bytes <= TILE_PX * TILE_PX * 4);
            if selection.overlay_ready() {
                post_pan_output = Some(output);
                break;
            }
            assert!(tess_counts(&output, &tile_ids).0 > 0, "retained tiles must stay visible until swap");
        }
        assert!(selection.overlay_ready(), "post-pan overlay rebuild should finish within bounded frames");
        let post_pan_ids = selection.overlay_texture_ids();
        assert!(!post_pan_ids.is_empty() && post_pan_ids.len() <= 64);
        assert!(post_pan_ids.iter().all(|id| !tile_ids.contains(id)), "replacement tiles must have fresh texture IDs");
        let post_pan_ready = post_pan_output.unwrap();
        assert_eq!(tess_counts(&post_pan_ready, &tile_ids), (0, 0, 0));
        assert_eq!(tess_counts(&post_pan_ready, &post_pan_ids), (post_pan_ids.len(), post_pan_ids.len() * 4, post_pan_ids.len() * 6));

        // Zoom by a wheel-sized step: the very next frame must keep painting scaled retained tiles.
        let old_zoom = camera.zoom();
        camera.set_zoom(old_zoom * 1.15);
        assert!(camera.zoom() > old_zoom);
        let t0 = Instant::now();
        let zoom_output = run_frame(&mut selection, &camera);
        let post_zoom_ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert!(!selection.overlay_ready());
        assert!(selection.visits_this_paint <= CUES_PER_BATCH);
        let (zoom_prims, zoom_verts, zoom_indices) = tess_counts(&zoom_output, &post_pan_ids);
        assert!(zoom_prims > 0 && zoom_prims <= post_pan_ids.len(), "first zoom frame must keep painting retained tiles");
        assert_eq!((zoom_verts, zoom_indices), (zoom_prims * 4, zoom_prims * 6));
        for _ in 0..512 {
            let output = run_frame(&mut selection, &camera);
            let ids = selection.overlay_texture_ids();
            let (uploaded_tiles, uploaded_bytes) = uploaded_for(&output, &ids);
            assert!(uploaded_tiles <= 1);
            assert!(uploaded_bytes <= TILE_PX * TILE_PX * 4);
            if selection.overlay_ready() {
                break;
            }
            assert!(tess_counts(&output, &post_pan_ids).0 > 0);
        }
        assert!(selection.overlay_ready(), "post-zoom overlay rebuild should finish within bounded frames");
        let post_zoom_ids = selection.overlay_texture_ids();
        assert!(post_zoom_ids.iter().all(|id| !post_pan_ids.contains(id)));

        // Mirror flip: the very next frame paints horizontally flipped quads until rebuilt.
        camera.set_mirrored(true);
        let mirror_output = run_frame(&mut selection, &camera);
        assert!(!selection.overlay_ready());
        let mirror_prims = ctx.tessellate(mirror_output.shapes.clone(), mirror_output.pixels_per_point);
        let mut flipped_quads = 0usize;
        for clipped in mirror_prims {
            if let egui::epaint::Primitive::Mesh(mesh) = clipped.primitive
                && post_zoom_ids.contains(&mesh.texture_id)
            {
                assert_eq!(mesh.vertices.len(), 4);
                assert_eq!(mesh.indices.len(), 6);
                let left = mesh.vertices.iter().min_by(|a, b| a.pos.x.total_cmp(&b.pos.x)).unwrap();
                let right = mesh.vertices.iter().max_by(|a, b| a.pos.x.total_cmp(&b.pos.x)).unwrap();
                assert!((left.uv.x - 1.0).abs() < 1e-6 && right.uv.x.abs() < 1e-6, "mirrored fallback must flip horizontal UV");
                flipped_quads += 1;
            }
        }
        assert!(flipped_quads > 0, "first mirror-flip frame must keep painting horizontally flipped retained tiles");

        #[cfg(not(debug_assertions))]
        eprintln!(
            "MEASURE 32768_tracks: tiles={} raster_frames={} max_raster_ms={:.3} upload_frames={} max_upload_ms={:.3} first_ready_ms={:.3} first_ready_upload_bytes={} steady_max_ms={:.3} post_pan_ms={:.3} post_zoom_ms={:.3} steady_verts={} steady_indices={}",
            tile_ids.len(),
            raster_frames,
            max_raster_ms,
            upload_frames,
            max_upload_ms,
            first_ready_ms,
            first_ready_upload_bytes,
            max_steady_ms,
            post_pan_ms,
            post_zoom_ms,
            verts,
            indices
        );
        #[cfg(debug_assertions)]
        let _ = (
            raster_frames,
            max_raster_ms,
            upload_frames,
            max_upload_ms,
            first_ready_ms,
            first_ready_upload_bytes,
            max_steady_ms,
            post_pan_ms,
            post_zoom_ms,
        );
    }

    /// `total_cues` stays exact in O(1) as cues span multiple chunks, while bounds-only `include`
    /// updates leave the cue count unchanged.
    #[test]
    fn cue_count_tracks_add_without_counting_bounds_only_include() {
        let mut selection = FindingSelection::default();
        assert_eq!(selection.total_cues(), 0);
        for i in 0..300_i64 {
            let a = Point { x_nm: i * 100_000, y_nm: 0 };
            let b = Point { x_nm: i * 100_000 + 50_000, y_nm: 100_000 };
            selection.add(Cue::Track { from: a, to: b, width_nm: 100_000 }, [a, b], 50_000);
        }
        assert_eq!(selection.total_cues(), 300);
        selection.include([Point { x_nm: -50_000_000, y_nm: -50_000_000 }, Point { x_nm: 50_000_000, y_nm: 50_000_000 }], 0);
        assert_eq!(selection.total_cues(), 300);
        assert_eq!(selection.bounds(), Some([Point { x_nm: -50_000_000, y_nm: -50_000_000 }, Point { x_nm: 50_000_000, y_nm: 50_000_000 }]));
    }
}
