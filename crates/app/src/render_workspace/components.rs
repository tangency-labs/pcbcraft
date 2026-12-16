//! Physical component surfaces shared by the desktop raster and ray-traced views.
use crate::model_preview::geometry;
use pcbcraft_engine::library::parts::{ModelRecord, Reference};
use pcbcraft_engine::{Project, board::model_states::ModelPlacement, library::sources::Catalog};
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

impl Bodies {
    /// Read each pinned record once on the scene worker. A failed model never leaves
    /// partial geometry behind or prevents the rest of the board from rendering.
    pub(super) fn build(project: &Project, catalog: &Catalog, stock: &BoardMesh, thickness: i64, previous: Option<&Self>) -> Self {
        let mut result = Self::default();
        let models = project.placed_models();
        if models.is_empty() {
            return result;
        }
        let mut bounds = Bounds::EMPTY;
        for &[x, y, z] in &stock.positions_nm {
            bounds.add(Vec3::new(x as f64, y as f64, z as f64) * 1e-6);
        }
        result.center = Some(bounds.center());
        result.thickness = thickness;
        let mut remaining = MAX_TRIANGLES;
        for model in models {
            let count = model.placements.len();
            if remaining == 0 {
                result.skipped += count;
                continue;
            }
            let Ok(bytes) = model.read(catalog) else {
                result.skipped += count;
                continue;
            };
            // Always verify current bytes first. Placement edits and undo can then
            // reuse tessellation if the entire record (including its source frame) matches.
            let key = model.record.reference();
            let local = if let Some(group) = previous.and_then(|old| old.groups.get(&key)).filter(|group| group.record == model.record) {
                Arc::clone(&group.local)
            } else {
                let mut local = Vec::new();
                if geometry::visit(&bytes, &model.record, |points, _, color| local.push((points, color))).is_err() {
                    result.skipped += count;
                    continue;
                }
                Arc::new(local)
            };
            let mut placements = model.placements;
            placements.truncate(remaining / local.len());
            result.skipped += count - placements.len();
            if !placements.is_empty() {
                remaining -= placements.len() * local.len();
                result.groups.insert(key, Group { record: model.record, local, placements });
            }
        }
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
