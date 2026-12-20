//! Disposable STEP surface geometry; no session, files, or viewport state live here.
use crate::model_frame::{alignment_transform, point};
use pcbcraft_engine::library::parts::ModelRecord;
use solidcore_record::Vec3;
use solidcraft_viewport::vec::{Bounds, Vec3Ops};
use solidcraft_viewport_gpu::view::{GpuScene, Palette, PaletteIndex};

mod mount;

/// Limit packed preview output across all placed bodies, rather than displaying a partial model.
const MAX_TRIANGLES: usize = 500_000;

pub(super) struct Mesh {
    pub bounds: Bounds,
    pub scene: GpuScene,
    pub triangles: usize,
}

/// Keep one verified tessellation while editing offsets and rotations.
pub(super) struct Body {
    pub record: std::sync::Arc<ModelRecord>,
    faces: Vec<Face>,
}

struct Face {
    points: [Vec3; 3],
    normal: Vec3,
    color: Option<[u8; 4]>,
}

impl Body {
    pub fn read(bytes: &[u8], record: std::sync::Arc<ModelRecord>) -> Result<Self, String> {
        let mut faces = Vec::new();
        visit(bytes, &record, |points, normal, color| faces.push(Face { points, normal, color }))?;
        Ok(Self { record, faces })
    }
}

/// Compose mounting copper at Z=0 with the model in its aligned package frame.
pub(super) fn package_mesh(body: &Body, package: &super::PackagePreview) -> Result<Mesh, String> {
    let transform = alignment_transform(package.alignment);
    let [x, y, z] = transform.axes.map(|[x, y, z]| Vec3::new(x, y, z));
    let [tx, ty, tz] = transform.translation_nm.map(|v| v as f64 * 1e-6);
    let offset = Vec3::new(tx, ty, tz);
    let rotate = |p: Vec3| x * p.x + y * p.y + z * p.z;
    let mut scene =
        GpuScene::with_palette(Palette::with_stable(vec![[180, 187, 197, 255], [231, 175, 63, 255], [26, 115, 73, 255], [140, 108, 61, 255]]));
    let mut bounds = Bounds::EMPTY;
    let mut triangles = body.faces.len();
    for &Face { points, normal, color } in &body.faces {
        let slot = color.map_or(PaletteIndex(0), |rgba| scene.color(rgba));
        for point in points {
            let p = rotate(point) + offset;
            bounds.add(p);
            scene.tri(array(p), array(rotate(normal)), slot);
        }
    }
    mount::Mount { scene: &mut scene, bounds: &mut bounds, triangles: &mut triangles }.draw(&package.footprint)?;
    Ok(Mesh { bounds, scene, triangles })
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
    let read = pcbcraft_geometry::read_step_preview(bytes).map_err(|error| error.to_string())?;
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
