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
    let mut scene = GpuScene::with_palette(Palette::with_stable(vec![[180, 187, 197, 255]]));
    let mut bounds = Bounds::EMPTY;
    let triangles = visit(bytes, record, |points, normal, color| {
        let slot = color.map_or(PaletteIndex(0), |rgba| scene.color(rgba));
        for point in points {
            bounds.add(point);
            scene.tri(array(point), array(normal), slot);
        }
    })?;
    Ok(Mesh { bounds, scene, triangles })
}

/// Deliver model-frame triangles to either viewport. Discard emitted geometry on error.
pub(crate) fn visit(bytes: &[u8], record: &ModelRecord, emit: impl FnMut([Vec3; 3], Vec3, Option<[u8; 4]>)) -> Result<usize, String> {
    let read = pcbcraft_geometry::read_step(bytes).map_err(|error| error.to_string())?;
    if !read.refused.is_empty() {
        return Err(format!("STEP preview refused {} solid item(s): {}", read.refused.len(), read.refused[0].message));
    }
    let bodies = read.placements.iter().map(|placement| {
        read.bodies
            .get(placement.body)
            .ok_or_else(|| format!("STEP placement references missing body {}.", placement.body))?
            .transformed(&placement.transform)
            .map_err(|error| error.to_string())
    });
    pack(bodies, record, MAX_TRIANGLES, emit)
}

/// Consume lazily transformed bodies: each occurrence is meshed and released before the
/// next is requested. Exceeding the cumulative budget discards the entire in-progress scene.
fn pack(
    bodies: impl IntoIterator<Item = Result<pcbcraft_geometry::Body, String>>,
    record: &ModelRecord,
    budget: usize,
    mut emit: impl FnMut([Vec3; 3], Vec3, Option<[u8; 4]>),
) -> Result<usize, String> {
    let mut rendered = false;
    let mut count = 0usize;
    for body in bodies {
        let body = body?;
        let pcbcraft_geometry::substrate::ColoredMesh { mesh, colors } =
            pcbcraft_geometry::substrate::tessellate_colored(&body, 10_000).map_err(|error| error.to_string())?;
        drop(body);
        count = count.checked_add(mesh.triangles.len()).ok_or("STEP preview is too complex.")?;
        if count > budget {
            return Err(format!("STEP preview exceeds {budget} triangles."));
        }
        for (i, triangle) in mesh.triangles.into_iter().enumerate() {
            let points = triangle.map(|index| point(mesh.positions_nm[index as usize], record));
            let [a, b, c] = points;
            if let Some(normal) = (b - a).cross(c - a).normalized() {
                rendered = true;
                emit(points, normal, colors.get(i).copied().flatten());
            }
        }
    }
    if !rendered {
        return Err("The STEP file has no renderable solid geometry.".into());
    }
    Ok(count)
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn triangle_budget_stops_before_transforming_later_occurrences() {
        let (_app, _temp, inputs) = super::super::tests::fixture();
        let read = pcbcraft_geometry::read_step(super::super::tests::BOX).unwrap();
        let transformed = std::cell::Cell::new(0usize);
        let bodies = std::iter::repeat_n(read.placements[0], 1_000).map(|placement| {
            transformed.set(transformed.get() + 1);
            read.bodies[placement.body].transformed(&placement.transform).map_err(|error| error.to_string())
        });
        let error = pack(bodies, &inputs[0].record, 12, |_, _, _| {}).err().unwrap();
        assert!(error.contains("exceeds 12 triangles"), "{error}");
        assert_eq!(transformed.get(), 2, "one box fits; the second exceeds the budget; no later copy is requested");
    }
}
