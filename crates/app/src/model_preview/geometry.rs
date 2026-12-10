//! Disposable STEP surface geometry; no session, files, or viewport state live here.
use pcbcraft_engine::library::parts::{ModelRecord, UpAxis};
use solidcore_record::Vec3;
use solidcraft_viewport::vec::{Bounds, Vec3Ops};
use solidcraft_viewport_gpu::view::{GpuScene, Palette, PaletteIndex};

/// Limit packed preview output across all placed bodies, rather than displaying a partial model.
const MAX_TRIANGLES: usize = 500_000;

pub(super) struct Mesh {
    pub bounds: Bounds,
    pub scene: GpuScene,
    pub triangles: usize,
}

/// Read every supported solid and assembly placement, apply the record's source frame, then
/// tessellate at 10 µm chord error. Refused solids, excessive output and empty geometry are errors.
/// The caller verifies the bytes' size/hash before entering this CPU-only boundary.
pub(super) fn build(bytes: &[u8], record: &ModelRecord) -> Result<Mesh, String> {
    let read = pcbcraft_geometry::read_step(bytes).map_err(|error| error.to_string())?;
    if !read.refused.is_empty() {
        return Err(format!("STEP preview refused {} solid item(s): {}", read.refused.len(), read.refused[0].message));
    }
    let mut scene = GpuScene::with_palette(Palette::with_stable(vec![[180, 187, 197, 255]]));
    let mut bounds = Bounds::EMPTY;
    let mut count = 0usize;
    for body in read.placed_bodies().map_err(|error| error.to_string())? {
        let mesh = pcbcraft_geometry::substrate::tessellate(&body, 10_000).map_err(|error| error.to_string())?;
        count = count.checked_add(mesh.triangles.len()).ok_or("STEP preview is too complex.")?;
        if count > MAX_TRIANGLES {
            return Err(format!("STEP preview exceeds {MAX_TRIANGLES} triangles."));
        }
        for triangle in mesh.triangles {
            let points = triangle.map(|index| point(mesh.positions_nm[index as usize], record));
            let [a, b, c] = points;
            if let Some(normal) = (b - a).cross(c - a).normalized() {
                for point in points {
                    bounds.add(point);
                    scene.tri(array(point), array(normal), PaletteIndex(0));
                }
            }
        }
    }
    if bounds.is_empty() || scene.tris.is_empty() {
        return Err("The STEP file has no renderable solid geometry.".into());
    }
    Ok(Mesh { bounds, scene, triangles: count })
}

/// Apply F = T(offset) · Rx(+90°) for Y-up records, then convert nm to renderer millimetres.
fn point([x, y, z]: [i64; 3], record: &ModelRecord) -> Vec3 {
    let [x, y, z] = [x as f64, y as f64, z as f64];
    let frame = record.source_frame;
    let [x, y, z] = if frame.is_some_and(|frame| frame.up_axis == Some(UpAxis::Y)) { [x, -z, y] } else { [x, y, z] };
    let offset = frame.and_then(|frame| frame.origin_offset);
    Vec3::new(
        (x + offset.map_or(0, |offset| offset.x_nm) as f64) / 1_000_000.0,
        (y + offset.map_or(0, |offset| offset.y_nm) as f64) / 1_000_000.0,
        (z + offset.map_or(0, |offset| offset.z_nm) as f64) / 1_000_000.0,
    )
}

fn array(point: Vec3) -> [f32; 3] {
    [point.x as f32, point.y as f32, point.z as f32]
}
