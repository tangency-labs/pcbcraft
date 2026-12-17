//! Physical component surfaces shared by the desktop raster and ray-traced views.
mod cache;
use crate::model_preview::geometry;
pub(super) use cache::Cache as MeshCache;
use pcbcraft_engine::library::parts::{ModelRecord, Reference};
use pcbcraft_engine::{
    Project,
    board::model_states::{ModelPlacement, PlacedModel},
    library::sources::Catalog,
};
use pcbcraft_geometry::substrate::BoardMesh;
use solidcore_record::Vec3;
use solidcraft_viewport::vec::{Bounds, Vec3Ops};
use std::{collections::BTreeMap, sync::Arc};

/// Cap expanded geometry across the board, including repeated placements.
const MAX_TRIANGLES: usize = 1_000_000;

type Triangle = ([Vec3; 3], Option<[u8; 4]>);

struct Group {
    record: Arc<ModelRecord>,
    local: Arc<Vec<Triangle>>,
    placements: Vec<ModelPlacement>,
}

#[derive(Default)]
pub(super) struct Bodies {
    groups: BTreeMap<Reference, Group>,
    center: Option<Vec3>,
    thickness: i64,
    pub(super) skipped: usize,
}

/// Read linked files even on cache hits. A removed or changed library asset must disappear.
fn local_mesh(
    model: &PlacedModel,
    catalog: &Catalog,
    previous: Option<&Bodies>,
    disk: Option<&cache::Cache>,
    before_import: impl FnOnce(),
) -> Option<Arc<Vec<Triangle>>> {
    let bytes = model.read(catalog).ok()?;
    if let Some(group) = previous.and_then(|old| old.groups.get(&model.record.reference())).filter(|group| group.record == model.record) {
        return Some(Arc::clone(&group.local));
    }
    if let Some(local) = disk.and_then(|cache| cache.get(&model.record)) {
        return Some(Arc::new(local));
    }
    before_import();
    let mut local = Vec::new();
    geometry::visit(&bytes, &model.record, |points, _, color| local.push((points, color))).ok()?;
    if let Some(cache) = disk {
        let _ = cache.put(&model.record, &local);
    }
    Some(Arc::new(local))
}

impl Bodies {
    /// Read each pinned record once on the scene worker. A failed model never leaves
    /// partial geometry behind or prevents the rest of the board from rendering.
    pub(super) fn build(
        project: &Project,
        catalog: Option<&Catalog>,
        stock: &BoardMesh,
        thickness: i64,
        previous: Option<&Self>,
        disk: Option<&MeshCache>,
        mut progress: impl FnMut(&Self),
    ) -> Self {
        let mut result = Self::default();
        let mut models = project.placed_models();
        let embedded = |m: &PlacedModel| {
            m.record.redistribution == pcbcraft_engine::library::parts::Redistribution::Allowed
                && project.model_storage().mode(&m.record.reference()) == pcbcraft_engine::part_instances::model_storage::ModelMode::Embed
        };
        // Home automatically visits recent files. Bound import work and never resolve external assets.
        let empty;
        let catalog = match catalog {
            Some(catalog) => catalog,
            None => {
                models.retain(embedded);
                if models.len() > 32 || models.iter().fold(0_u64, |sum, m| sum.saturating_add(m.record.geometry.size_bytes)) > 8 * 1024 * 1024 {
                    return result;
                }
                empty = Catalog::default();
                &empty
            }
        };
        if models.is_empty() {
            return result;
        }
        let mut bounds = Bounds::EMPTY;
        for &[x, y, z] in &stock.positions_nm {
            bounds.add(Vec3::new(x as f64, y as f64, z as f64) * 1e-6);
        }
        result.center = Some(bounds.center());
        result.thickness = thickness;
        // Overlap one expensive embedded import with earlier models. Never start
        // speculative library I/O, or change placement order at the triangle limit.
        let ahead = if previous.is_none() && std::thread::available_parallelism().is_ok_and(|n| n.get() > 1) {
            models
                .iter()
                .enumerate()
                .skip(1)
                .filter(|(_, m)| (128 * 1024..=2 * 1024 * 1024).contains(&m.record.geometry.size_bytes) && embedded(m))
                .max_by_key(|(_, m)| m.record.geometry.size_bytes)
        } else {
            None
        };
        std::thread::scope(|scope| {
            let mut pending = ahead.and_then(|(index, model)| {
                std::thread::Builder::new()
                    .name("pcbcraft-step-preview".into())
                    .spawn_scoped(scope, move || local_mesh(model, catalog, None, disk, || {}))
                    .ok()
                    .map(|job| (index, job))
            });
            let mut remaining = MAX_TRIANGLES;
            for (index, model) in models.iter().enumerate() {
                let count = model.placements.len();
                if remaining == 0 {
                    result.skipped += count;
                    continue;
                }
                let local = if let Some((_, job)) = pending.take_if(|(i, _)| *i == index) {
                    if !job.is_finished() {
                        progress(&result);
                    }
                    job.join().ok().flatten()
                } else {
                    local_mesh(model, catalog, previous, disk, || progress(&result))
                };
                let Some(local) = local else {
                    result.skipped += count;
                    continue;
                };
                let kept = count.min(remaining / local.len());
                result.skipped += count - kept;
                if kept > 0 {
                    remaining -= kept * local.len();
                    let placements = model.placements[..kept].to_vec();
                    result.groups.insert(model.record.reference(), Group { record: Arc::clone(&model.record), local, placements });
                }
            }
        });
        result
    }

    /// All placements preserve handedness, so the transformed winding gives the outward normal.
    pub(super) fn visit(&self, mut emit: impl FnMut([Vec3; 3], Vec3, Option<[u8; 4]>)) {
        let Some(center) = self.center else { return };
        for group in self.groups.values() {
            for &placement in &group.placements {
                let transform = pose(placement, self.thickness, center);
                for (triangle, color) in group.local.iter() {
                    let [a, b, c] = triangle.map(&transform);
                    if let Some(n) = (b - a).cross(c - a).normalized() {
                        emit([a, b, c], n, *color);
                    }
                }
            }
        }
    }
}

/// The reader has applied the source frame. Apply T · Rz · side · alignment
/// in board/1 millimetres, then recenter exactly as for the substrate.
fn pose(p: ModelPlacement, thickness: i64, center: Vec3) -> impl Fn(Vec3) -> Vec3 {
    let translation_nm = p.alignment.and_then(|a| a.offset).map_or([0; 3], |o| [o.x_nm, o.y_nm, o.z_nm]);
    let rotation = p.alignment.and_then(|a| a.rotation_mdeg).unwrap_or_default();
    let [(sx, cx), (sy, cy), (sz, cz)] = [rotation.x, rotation.y, rotation.z].map(|v| (f64::from(v) * 0.001).to_radians().sin_cos());
    // Columns of Rx · Ry · Rz, the images of the model's basis vectors.
    let axes = [
        [cy * cz, cx * sz + sx * sy * cz, sx * sz - cx * sy * cz],
        [-cy * sz, cx * cz - sx * sy * sz, sx * cz + cx * sy * sz],
        [sy, -sx * cy, cx * cy],
    ];
    let alignment = pcbcraft_geometry::Transform { axes, translation_nm };
    let transform = pcbcraft_board_solid::assembly::component_pose(p.position, p.rotation, p.bottom, thickness, &alignment);
    let [x, y, z] = transform.axes.map(|[x, y, z]| Vec3::new(x, y, z));
    let [tx, ty, tz] = transform.translation_nm.map(|v| v as f64 * 1e-6);
    let origin = Vec3::new(tx, ty, tz) - center;
    move |v| origin + x * v.x + y * v.y + z * v.z
}
