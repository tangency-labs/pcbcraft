//! Verified reference images drawn behind the footprint geometry.

use crate::canvas_camera::Camera;
use pcbcraft_engine::{
    Project,
    authoring::Item,
    board::footprint_assets::{Asset, MediaType, ReferenceImage, Storage},
    library::sources::Catalog,
    schematic::Point,
};
use std::{collections::BTreeMap, io::Cursor};

const PIXEL_BUDGET: usize = 32 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Textures(BTreeMap<String, Texture>);

enum Texture {
    Ready(egui::TextureHandle),
    NeedsPixels(usize),
    Invalid,
}

#[derive(Debug)]
enum DecodeFailure {
    NeedsPixels(usize),
    Invalid,
}

impl std::fmt::Debug for Textures {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Textures").field("entries", &self.0.len()).finish()
    }
}

impl Textures {
    /// Load visible image textures within the current renderer's dimension and pixel budgets.
    pub(super) fn sync(&mut self, ctx: &egui::Context, item: &Item, project: Option<&Project>, sources: &Catalog) {
        let max_texture_side = ctx.input(|input| input.max_texture_side);
        if max_texture_side == 0 {
            return;
        }
        let bytes = |asset: &Asset| {
            project.and_then(|p| p.reference_image_payload(asset)).or_else(|| {
                (asset.storage == Storage::LibraryRelative).then_some(())?;
                sources.reference_image_payload(&asset.sha256)
            })
        };
        self.0.retain(|digest, _| visible_images(item).any(|(_, asset)| digest == &asset.sha256 && bytes(asset).is_some()));
        let used: usize = self
            .0
            .values()
            .filter_map(|texture| match texture {
                Texture::Ready(handle) => Some(handle.size().into_iter().product::<usize>()),
                _ => None,
            })
            .sum();
        let mut remaining = PIXEL_BUDGET - used;
        for (_, asset) in visible_images(item) {
            if let Some(bytes) = bytes(asset) {
                match self.0.get(&asset.sha256) {
                    Some(Texture::Ready(_) | Texture::Invalid) => continue,
                    Some(Texture::NeedsPixels(pixels)) if *pixels > remaining => continue,
                    _ => {}
                }
                let texture = match decode(bytes, remaining, max_texture_side) {
                    Ok(image) => {
                        remaining -= image.size.into_iter().product::<usize>();
                        Texture::Ready(ctx.load_texture(&asset.sha256, image, egui::TextureOptions::LINEAR))
                    }
                    Err(DecodeFailure::NeedsPixels(pixels)) => Texture::NeedsPixels(pixels),
                    Err(DecodeFailure::Invalid) => Texture::Invalid,
                };
                self.0.insert(asset.sha256.clone(), texture);
            }
        }
    }

    pub(super) fn extents<'a>(&'a self, item: &'a Item) -> impl Iterator<Item = Point> + 'a {
        visible_images(item).filter(|(_, asset)| matches!(self.0.get(&asset.sha256), Some(Texture::Ready(_)))).flat_map(|(image, _)| corners(image))
    }

    pub(super) fn paint(&self, item: &Item, painter: &egui::Painter, camera: &Camera, area: egui::Rect) {
        for (image, asset) in visible_images(item) {
            let Some(Texture::Ready(texture)) = self.0.get(&asset.sha256) else { continue };
            let mut mesh = egui::Mesh::with_texture(texture.id());
            let color = egui::Color32::from_white_alpha((image.opacity_ppm.unwrap_or(1_000_000) * 255 / 1_000_000) as u8);
            mesh.indices.extend([0, 1, 2, 0, 2, 3]);
            for (point, (u, v)) in corners(image).into_iter().zip([(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]) {
                mesh.vertices.push(egui::epaint::Vertex { pos: camera.screen(point, area), uv: egui::pos2(u, v), color });
            }
            painter.add(egui::Shape::mesh(mesh));
        }
    }
}

fn visible_images(item: &Item) -> impl Iterator<Item = (&ReferenceImage, &Asset)> {
    item.reference_images.iter().filter_map(|image| {
        if image.visible == Some(false) || image.opacity_ppm == Some(0) {
            return None;
        }
        let asset = item.assets.iter().find(|asset| asset.id == image.asset && asset.media_type == MediaType::Png)?;
        Some((image, asset))
    })
}

/// Decode bounded PNGs and fit the upload to the renderer without changing its drawing bounds.
fn decode(bytes: &[u8], pixel_budget: usize, max_texture_side: usize) -> Result<egui::ColorImage, DecodeFailure> {
    let reader = || image::ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Png);
    let (width, height) = reader().into_dimensions().map_err(|_| DecodeFailure::Invalid)?;
    if width > 8192 || height > 8192 || u64::from(width) * u64::from(height) > 16 * 1024 * 1024 || max_texture_side == 0 {
        return Err(DecodeFailure::Invalid);
    }
    let longest_side = width.max(height);
    let texture_side = (max_texture_side.min(longest_side as usize)) as u32;
    let fit = |side: u32| ((side * texture_side + longest_side / 2) / longest_side).max(1);
    let (texture_width, texture_height) = (fit(width), fit(height));
    let pixels = texture_width as usize * texture_height as usize;
    if pixels > pixel_budget {
        return Err(DecodeFailure::NeedsPixels(pixels));
    }
    let mut reader = reader();
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader.decode().map_err(|_| DecodeFailure::Invalid)?;
    let pixels = if (texture_width, texture_height) == (width, height) {
        decoded.into_rgba8()
    } else {
        decoded.resize_exact(texture_width, texture_height, image::imageops::FilterType::Triangle).into_rgba8()
    };
    Ok(egui::ColorImage::from_rgba_unmultiplied([texture_width as usize, texture_height as usize], pixels.as_raw()))
}

fn corners(image: &ReferenceImage) -> [Point; 4] {
    let (sin, cos) = (f64::from(image.rotation_mdeg.unwrap_or_default()) / 1000.0).to_radians().sin_cos();
    [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)].map(|(x, y)| {
        let x = x * image.width_nm as f64;
        let y = y * image.height_nm as f64;
        Point { x_nm: image.center.x_nm + (x * cos - y * sin).round() as i64, y_nm: image.center.y_nm + (x * sin + y * cos).round() as i64 }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_decode_respects_the_texture_budget() {
        let mut png = Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(2, 4).write_to(&mut png, image::ImageFormat::Png).unwrap();
        assert!(decode(png.get_ref(), 7, 8192).is_err());
        assert_eq!(decode(png.get_ref(), 8, 8192).unwrap().size, [2, 4]);
        assert!(decode(b"broken PNG", PIXEL_BUDGET, 8192).is_err());
    }

    #[test]
    fn texture_upload_fits_renderer_limit_at_source_aspect_ratio() {
        let mut png = Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(6, 12).write_to(&mut png, image::ImageFormat::Png).unwrap();
        assert_eq!(decode(png.get_ref(), 18, 6).unwrap().size, [3, 6]);
        assert!(decode(png.get_ref(), 17, 6).is_err());
        assert!(decode(png.get_ref(), PIXEL_BUDGET, 0).is_err());
    }

    #[test]
    fn fit_and_image_mesh_share_rotated_corners() {
        let image = ReferenceImage {
            asset: "image-1".into(),
            source_layer: None,
            center: Point { x_nm: 10, y_nm: -20 },
            width_nm: 600,
            height_nm: 200,
            rotation_mdeg: Some(90_000),
            opacity_ppm: None,
            visible: None,
        };
        assert_eq!(corners(&image), [(110, -320), (110, 280), (-90, 280), (-90, -320)].map(|(x_nm, y_nm)| Point { x_nm, y_nm }));
    }
}
