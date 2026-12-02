//! The reference renderer: a deterministic software rasteriser that draws a scene through a
//! camera into an RGBA image, plus PNG encoding and the comparison used for golden snapshots.
//!
//! This headless renderer needs no graphics device. Its pixels depend on the scene, camera
//! and image size; the desktop workspace uses a separate GPU renderer.

use crate::{
    Error,
    camera::{Camera, NamedView, add, cross, dot, normalize, scale, sub},
    scene::Scene,
};

/// The largest snapshot side in pixels.
pub const MAX_SIDE: u32 = 4096;
/// The viewport background behind the board.
pub const BACKGROUND: [u8; 4] = [38, 41, 46, 255];
/// The light that every face receives whatever its direction.
const AMBIENT: f64 = 0.35;
/// The light added in proportion to how squarely a face meets the light.
const DIFFUSE: f64 = 0.65;

/// An RGBA image with 8 bits per channel, rows from the top, without premultiplied alpha.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

/// How far two images of the same size are apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Difference {
    /// The largest difference of any one channel of any pixel, out of 255.
    pub max_channel: u8,
    /// Pixels with any channel differing at all.
    pub differing_pixels: usize,
    /// Pixels compared.
    pub pixels: usize,
}

impl Difference {
    /// Whether no channel differs by more than `max_channel` and at most `max_fraction` of the
    /// pixels differ at all.
    pub fn within(&self, max_channel: u8, max_fraction: f64) -> bool {
        self.max_channel <= max_channel && self.differing_pixels as f64 <= max_fraction * self.pixels as f64
    }
}

impl Image {
    /// An image of `size` filled with one colour. The size must pass [`check_size`].
    pub fn filled(size: [u32; 2], rgba: [u8; 4]) -> Result<Self, Error> {
        check_size(size)?;
        let pixels = size[0] as usize * size[1] as usize;
        Ok(Self { width: size[0], height: size[1], rgba: rgba.repeat(pixels) })
    }

    /// The width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// The height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// The pixels as RGBA bytes, row by row from the top.
    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    /// The pixel at column `x` and row `y`, or `None` outside the image.
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let at = (y as usize * self.width as usize + x as usize) * 4;
        self.rgba.get(at..at + 4).and_then(|pixel| pixel.try_into().ok())
    }

    /// Replace one pixel; a position outside the image changes nothing.
    pub fn set_pixel(&mut self, x: u32, y: u32, rgba: [u8; 4]) {
        if x < self.width && y < self.height {
            let at = (y as usize * self.width as usize + x as usize) * 4;
            if let Some(pixel) = self.rgba.get_mut(at..at + 4) {
                pixel.copy_from_slice(&rgba);
            }
        }
    }

    /// Encode as an 8-bit RGBA PNG.
    pub fn to_png(&self) -> Result<Vec<u8>, Error> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|error| Error::Png(error.to_string()))?;
        writer.write_image_data(&self.rgba).map_err(|error| Error::Png(error.to_string()))?;
        writer.finish().map_err(|error| Error::Png(error.to_string()))?;
        Ok(bytes)
    }

    /// Decode an 8-bit RGB or RGBA PNG no larger than [`MAX_SIDE`] on either side, preserving
    /// RGB transparency keys. Other source colour types and bit depths are refused.
    pub fn from_png(bytes: &[u8]) -> Result<Self, Error> {
        let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
        decoder.set_transformations(png::Transformations::EXPAND);
        let mut reader = decoder.read_info().map_err(|error| Error::Png(error.to_string()))?;
        let info = reader.info();
        let (color, depth) = (info.color_type, info.bit_depth);
        if !matches!(color, png::ColorType::Rgb | png::ColorType::Rgba) || depth != png::BitDepth::Eight {
            return Err(Error::Png(format!("unsupported PNG colour type {color:?} at depth {depth:?}")));
        }
        let (width, height) = info.size();
        check_size([width, height])?;
        let size = reader.output_buffer_size().ok_or_else(|| Error::Png("image too large".into()))?;
        let mut buffer = vec![0; size];
        let frame = reader.next_frame(&mut buffer).map_err(|error| Error::Png(error.to_string()))?;
        let data = buffer.get(..frame.buffer_size()).unwrap_or_default();
        let rgba = match (frame.color_type, frame.bit_depth) {
            (png::ColorType::Rgba, png::BitDepth::Eight) => data.to_vec(),
            (png::ColorType::Rgb, png::BitDepth::Eight) => data.as_chunks::<3>().0.iter().flat_map(|&[r, g, b]| [r, g, b, 255]).collect(),
            (color, depth) => return Err(Error::Png(format!("unsupported PNG colour type {color:?} at depth {depth:?}"))),
        };
        if rgba.len() != width as usize * height as usize * 4 {
            return Err(Error::Png("PNG data does not match its size".into()));
        }
        Ok(Self { width, height, rgba })
    }

    /// Compare with an image of the same size, or `None` when the sizes differ.
    pub fn difference(&self, other: &Image) -> Option<Difference> {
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

/// Refuse a snapshot size with a zero side or a side above [`MAX_SIDE`].
pub fn check_size(size: [u32; 2]) -> Result<(), Error> {
    if size.iter().all(|side| (1..=MAX_SIDE).contains(side)) { Ok(()) } else { Err(Error::InvalidSize { width: size[0], height: size[1] }) }
}

/// Fit the named view to the scene and draw the software snapshot at `size`.
pub fn snapshot(scene: &Scene, view: NamedView, size: [u32; 2]) -> Result<Image, Error> {
    render(scene, &Camera::named(view, &scene.bounds(), size), size)
}

/// Draw every body of the scene through the camera. Faces are flat-shaded from both sides by a
/// light fixed to the camera, and the nearest face wins each pixel centre. The same scene,
/// camera and size always give the same pixels.
pub fn render(scene: &Scene, camera: &Camera, size: [u32; 2]) -> Result<Image, Error> {
    match render_cancellable(scene, camera, size, || false)? {
        Some(image) => Ok(image),
        None => Image::filled(size, BACKGROUND),
    }
}

/// Draw every body of the scene through the camera, stopping early and returning `Ok(None)`
/// once `cancelled` returns `true`. When never cancelled, the pixels are identical to
/// [`render`].
pub fn render_cancellable(scene: &Scene, camera: &Camera, size: [u32; 2], cancelled: impl Fn() -> bool) -> Result<Option<Image>, Error> {
    check_size(size)?;
    if cancelled() {
        return Ok(None);
    }
    let mut image = Image::filled(size, BACKGROUND)?;
    let mut depth = vec![f64::NEG_INFINITY; image.rgba.len() / 4];
    let toward = camera.toward_viewer();
    let light = normalize(add(add(scale(camera.right(), -0.35), scale(camera.up(), 0.55)), toward)).unwrap_or(toward);
    for body in scene.bodies() {
        let positions = &body.mesh.positions_nm;
        for triangle in &body.mesh.triangles {
            if cancelled() {
                return Ok(None);
            }
            let [Some(a), Some(b), Some(c)] = triangle.map(|index| positions.get(index as usize).map(|p| p.map(|v| v as f64))) else {
                continue;
            };
            let Some(mut normal) = normalize(cross(sub(b, a), sub(c, a))) else { continue };
            if dot(normal, toward) < 0.0 {
                normal = scale(normal, -1.0);
            }
            let shade = AMBIENT + DIFFUSE * dot(normal, light).max(0.0);
            let color = body.color.map(|channel| (f64::from(channel) * shade).round().clamp(0.0, 255.0) as u8);
            let screen = [a, b, c].map(|corner| camera.project(corner, size));
            if !fill_triangle(&mut image, &mut depth, screen, [color[0], color[1], color[2], 255], &cancelled) {
                return Ok(None);
            }
        }
    }
    if cancelled() {
        return Ok(None);
    }
    Ok(Some(image))
}

/// Fill the pixels whose centres lie inside a projected triangle, either winding, where it is
/// nearer than what is already drawn. Returns `false` if cancelled mid-triangle.
fn fill_triangle(image: &mut Image, depth: &mut [f64], [a, b, c]: [[f64; 3]; 3], rgba: [u8; 4], cancelled: &impl Fn() -> bool) -> bool {
    let edge = |p: [f64; 3], q: [f64; 3], x: f64, y: f64| (q[0] - p[0]) * (y - p[1]) - (q[1] - p[1]) * (x - p[0]);
    let area = edge(a, b, c[0], c[1]);
    if area == 0.0 || !area.is_finite() {
        return true;
    }
    let (width, height) = (f64::from(image.width), f64::from(image.height));
    let low = |values: [f64; 3], limit: f64| (values.iter().copied().fold(f64::INFINITY, f64::min).floor().max(0.0)).min(limit);
    let high = |values: [f64; 3], limit: f64| (values.iter().copied().fold(f64::NEG_INFINITY, f64::max).ceil().min(limit)).max(0.0);
    let (x0, x1) = (low([a[0], b[0], c[0]], width) as u32, high([a[0], b[0], c[0]], width) as u32);
    let (y0, y1) = (low([a[1], b[1], c[1]], height) as u32, high([a[1], b[1], c[1]], height) as u32);
    if x0 >= x1 || y0 >= y1 {
        return true;
    }
    let positive = area > 0.0;
    for y in y0..y1 {
        if (y - y0).is_multiple_of(32) && cancelled() {
            return false;
        }
        let py = f64::from(y) + 0.5;
        for x in x0..x1 {
            let px = f64::from(x) + 0.5;
            let (ea, eb, ec) = (edge(b, c, px, py), edge(c, a, px, py), edge(a, b, px, py));
            if positive {
                if ea < 0.0 || eb < 0.0 || ec < 0.0 {
                    continue;
                }
            } else if ea > 0.0 || eb > 0.0 || ec > 0.0 {
                continue;
            }
            let (wa, wb, wc) = (ea / area, eb / area, ec / area);
            let z = wa * a[2] + wb * b[2] + wc * c[2];
            let index = y as usize * image.width as usize + x as usize;
            if let Some(nearest) = depth.get_mut(index)
                && z > *nearest
            {
                *nearest = z;
                image.set_pixel(x, y, rgba);
            }
        }
    }
    true
}
