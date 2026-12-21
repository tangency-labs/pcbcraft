//! Retain supported raster artwork as an exact project-owned asset.

use super::{FootprintDefinition, local, source};
use crate::{
    board::{
        definition::MAX_OFFSET_NM,
        footprint_assets::{Asset, MediaType, ReferenceImage, Storage},
    },
    persistence::assets,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::io::Cursor;

/// Retain supported images, reporting each invalid payload without changing the footprint.
pub(super) fn convert(
    footprint: &source::Footprint,
    definition: &mut FootprintDefinition,
    bottom: bool,
    payloads: &mut assets::Payloads,
    report: &mut super::super::Report,
) {
    for (index, image) in footprint.images.iter().enumerate() {
        let result = read(image).and_then(|(bytes, size)| {
            let (path, sha256) = assets::store(payloads, bytes)?;
            Ok((path, sha256, size))
        });
        let (path, sha256, [width_nm, height_nm]) = match result {
            Ok(record) => record,
            Err(why) => {
                report.note(&format!("footprint {:?}, image {}: {why}; image left out", footprint.reference, index + 1));
                continue;
            }
        };
        let id = format!("image-{}", index + 1);
        let mdeg = image.rotation_mdeg;
        let rotation_mdeg = if bottom { (360_000 - mdeg) % 360_000 } else { mdeg };
        definition.reference_images.push(ReferenceImage {
            asset: id.clone(),
            source_layer: Some(image.layer.clone()),
            center: local(image.position, bottom),
            width_nm,
            height_nm,
            rotation_mdeg: Some(rotation_mdeg),
            opacity_ppm: None,
            visible: None,
        });
        definition.assets.push(Asset { id, sha256, media_type: MediaType::Png, storage: Storage::Packaged, path });
    }
}

/// Require a bounded local position and decodable raster before retaining the source bytes.
fn read(image: &source::assets::ReferenceImage) -> Result<(Vec<u8>, [i64; 2]), String> {
    if [image.position.x_nm, image.position.y_nm].iter().any(|axis| !(-MAX_OFFSET_NM..=MAX_OFFSET_NM).contains(axis)) {
        return Err("reference image center exceeds the footprint offset range".into());
    }
    let bytes = STANDARD.decode(&image.data_base64).map_err(|_| "the inline image is not valid base64")?;
    let [pixels, density] = png_size(&bytes)?;
    let mut size = [0; 2];
    for axis in 0..2 {
        let nm = (f64::from(pixels[axis]) * f64::from(image.scale_ppm) * 1_000.0 / f64::from(density[axis])).round();
        if !(1.0..=MAX_OFFSET_NM as f64).contains(&nm) {
            return Err("reference image exceeds the footprint size range".into());
        }
        size[axis] = nm as i64;
    }
    validate_png_pixels(&bytes).map_err(|_| "invalid PNG reference image pixel data")?;
    Ok((bytes, size))
}

/// Validate bounded scanlines and their checksums without retaining the expanded image.
fn validate_png_pixels(bytes: &[u8]) -> Result<(), png::DecodingError> {
    let mut options = png::DecodeOptions::default();
    options.set_ignore_checksums(false);
    options.set_skip_ancillary_crc_failures(false);
    options.set_ignore_text_chunk(true);
    options.set_ignore_iccp_chunk(true);
    let mut decoder = png::Decoder::new_with_options(Cursor::new(bytes), options);
    decoder.set_limits(png::Limits { bytes: 8 * 1024 * 1024 });
    let mut reader = decoder.read_info()?;
    while reader.next_row()?.is_some() {}
    reader.finish()
}

/// Read the size and authored physical density without decompressing the pixel data.
/// The PNG specification defines pHYs unit 1 as pixels per metre.
/// https://www.w3.org/TR/png-3/#11pHYs
fn png_size(bytes: &[u8]) -> Result<[[u32; 2]; 2], &'static str> {
    let payload = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n").ok_or("reference image is not PNG")?;
    let mut remaining = payload;
    let mut pixels = None;
    let mut density = None;
    let mut has_pixels = false;
    while !remaining.is_empty() {
        let size = word(remaining, 0).ok_or("truncated PNG image")? as usize;
        let kind = remaining.get(4..8).ok_or("truncated PNG image")?;
        let end = size.checked_add(8).ok_or("invalid PNG chunk length")?;
        let data = remaining.get(8..end).ok_or("truncated PNG image")?;
        let next = end.checked_add(4).ok_or("invalid PNG chunk length")?;
        remaining = remaining.get(next..).ok_or("truncated PNG image")?;
        match kind {
            b"IHDR" if data.len() == 13 && pixels.is_none() => pixels = Some(dimensions(data)?),
            b"pHYs" if data.len() == 9 && data[8] == 1 && density.is_none() => density = Some(dimensions(data)?),
            b"IDAT" => has_pixels = true,
            b"IEND" if data.is_empty() && has_pixels && remaining.is_empty() => {
                let pixels = pixels.ok_or("invalid PNG dimensions")?;
                if pixels.iter().any(|&count| count > 8192) || u64::from(pixels[0]) * u64::from(pixels[1]) > 16 * 1024 * 1024 {
                    return Err("PNG reference image exceeds the pixel limit");
                }
                return Ok([pixels, density.ok_or("PNG reference image has no physical pixel density")?]);
            }
            _ => {}
        }
    }
    Err("PNG reference image has an incomplete image body")
}

fn word(data: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(offset..offset + 4)?.try_into().ok()?))
}

fn dimensions(data: &[u8]) -> Result<[u32; 2], &'static str> {
    let width = word(data, 0).filter(|&value| value > 0).ok_or("invalid PNG dimensions")?;
    let height = word(data, 4).filter(|&value| value > 0).ok_or("invalid PNG dimensions")?;
    Ok([width, height])
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_PNG: &str =
        "iVBORw0KGgoAAAANSUhEUgAAAAIAAAAECAIAAAArjXluAAAACXBIWXMAAA9hAAAPYQGoP6dpAAAAEklEQVR4nGNQaahXMOhkwEYBAG3oB/HmjYP0AAAAAElFTkSuQmCC";

    fn source_image() -> source::assets::ReferenceImage {
        source::assets::ReferenceImage {
            position: pcbcraft_kicad::Point { x_nm: 0, y_nm: 0 },
            rotation_mdeg: 0,
            layer: "F.Fab".into(),
            scale_ppm: 1_000_000,
            data_base64: VALID_PNG.into(),
        }
    }

    #[test]
    fn rejects_corrupt_pixel_data_with_valid_image_dimensions_and_density() {
        let mut png = STANDARD.decode(VALID_PNG).unwrap();
        let mut source = source_image();
        assert!(read(&source).is_ok());
        let idat = png.windows(4).position(|chunk| chunk == b"IDAT").unwrap();
        let checksum = idat + 4 + word(&png, idat - 4).unwrap() as usize;
        png[checksum] ^= 1;
        source.data_base64 = STANDARD.encode(&png);
        assert_eq!(read(&source).unwrap_err(), "invalid PNG reference image pixel data");
        png[checksum] ^= 1;
        png[idat + 4] = 0;
        assert_eq!(png_size(&png), Ok([[2, 4], [3937, 3937]]));
        source.data_base64 = STANDARD.encode(&png);
        assert_eq!(read(&source).unwrap_err(), "invalid PNG reference image pixel data");
    }

    #[test]
    fn rejects_image_centers_outside_native_footprint_offsets() {
        let mut source = source_image();
        source.position = pcbcraft_kicad::Point { x_nm: MAX_OFFSET_NM, y_nm: -MAX_OFFSET_NM };
        assert!(read(&source).is_ok());
        source.position.x_nm += 1;
        assert_eq!(read(&source).unwrap_err(), "reference image center exceeds the footprint offset range");
        source.position.x_nm -= 1;
        source.position.y_nm -= 1;
        assert_eq!(read(&source).unwrap_err(), "reference image center exceeds the footprint offset range");
    }
}
