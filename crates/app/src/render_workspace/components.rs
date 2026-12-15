//! Bound STEP component model loading, SHA-256 tessellation caching, and board/1 placement poses.
//!
//! Frame and pose definitions follow `docs/design/3d-model-records.md`:
//! - `F = T(origin_offset) · U` (`U = Rx(+90°)` for Y-up files, else `I`)
//! - `A = T(offset) · Rx(a) · Ry(b) · Rz(c)` (intrinsic X, then Y, then Z)
//! - `P = T(x, -y, 0) · Rz(r) · S · A · F` via [`pcbcraft_board_solid::assembly::component_pose`]
//!
//! Missing, unverified, or unreadable models never block rendering: they are skipped gracefully
//! while bound, verified bodies render.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::PathBuf,
    sync::{Arc, Mutex},
};

use pcbcraft_board_solid::assembly::component_pose;
use pcbcraft_engine::{
    Project,
    board::view::{BoardView, FootprintView},
    library::parts::{Alignment, GeometryKind, ModelBinding, ModelRecord, RotationMdeg, SourceFrame, UpAxis},
    schematic::PartInstance,
};
use pcbcraft_geometry::Transform;
use solidcore_record::Vec3;

/// Chord error for tessellating component STEP bodies (10 µm, matching library model preview).
const MODEL_CHORD_NM: i64 = 10_000;
/// Maximum triangles admitted for one tessellated STEP file (matching library model preview).
const MAX_MODEL_TRIANGLES: usize = 500_000;
/// Bounded total triangle budget retained across cached STEP models in memory.
const MAX_CACHED_TRIANGLES: usize = 4_000_000;
/// Maximum cumulative component triangles expanded across all placed instances in one 3D scene.
/// Bounds raster and ray-trace buffers and keeps vertex indices well within `u32` range.
pub(super) const MAX_SCENE_COMPONENT_TRIANGLES: usize = 2_000_000;
const MM_PER_NM: f64 = 1e-6;

/// One tessellated STEP model in its own file frame (nanometres), immutable and keyed by SHA-256.
#[derive(Debug)]
pub(super) struct TessellatedModel {
    pub(super) size_bytes: u64,
    pub(super) positions_nm: Vec<[i64; 3]>,
    pub(super) triangles: Vec<[u32; 3]>,
}

/// One placed component instance ready for scene emission in the board/1 frame.
#[derive(Clone, Debug)]
pub(super) struct ComponentInstance {
    #[allow(dead_code)]
    pub(super) footprint: String,
    pub(super) pose: Transform,
    pub(super) mesh: Arc<TessellatedModel>,
}

#[derive(Debug, Default)]
struct CacheState {
    entries: BTreeMap<String, Arc<TessellatedModel>>,
    order: VecDeque<String>,
    triangles: usize,
}

impl CacheState {
    fn get(&mut self, sha256: &str, size_bytes: u64) -> Option<Arc<TessellatedModel>> {
        let entry = self.entries.get(sha256)?;
        if entry.size_bytes != size_bytes {
            return None;
        }
        let cloned = Arc::clone(entry);
        self.touch(sha256);
        Some(cloned)
    }

    fn insert(&mut self, sha256: String, mesh: Arc<TessellatedModel>) -> Arc<TessellatedModel> {
        if let Some(existing) = self.entries.get(&sha256)
            && existing.size_bytes == mesh.size_bytes
        {
            let cloned = Arc::clone(existing);
            self.touch(&sha256);
            return cloned;
        }
        if let Some(previous) = self.entries.remove(&sha256) {
            self.triangles = self.triangles.saturating_sub(previous.triangles.len());
            self.order.retain(|key| key != &sha256);
        }
        while self.triangles.saturating_add(mesh.triangles.len()) > MAX_CACHED_TRIANGLES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(evicted) = self.entries.remove(&oldest) {
                self.triangles = self.triangles.saturating_sub(evicted.triangles.len());
            }
        }
        self.triangles = self.triangles.saturating_add(mesh.triangles.len());
        self.order.push_back(sha256.clone());
        self.entries.insert(sha256, Arc::clone(&mesh));
        mesh
    }

    fn touch(&mut self, sha256: &str) {
        if self.order.back().is_some_and(|back| back == sha256) {
            return;
        }
        self.order.retain(|key| key != sha256);
        self.order.push_back(sha256.to_owned());
    }
}

/// Thread-safe, bounded cache of tessellated STEP models keyed by exact SHA-256 digest.
///
/// Only verified, successfully tessellated models are retained so adding a library folder or
/// repairing a missing/corrupt asset takes effect immediately on the next render.
#[derive(Clone, Debug, Default)]
pub(super) struct ModelCache {
    state: Arc<Mutex<CacheState>>,
    #[cfg(test)]
    loads: Arc<std::sync::atomic::AtomicUsize>,
}

impl ModelCache {
    /// Return a cached tessellation for `record`'s SHA-256/size, or read, verify and tessellate
    /// its STEP asset from the registered library folders.
    fn get_or_load(&self, record: &ModelRecord, roots: &[PathBuf]) -> Option<Arc<TessellatedModel>> {
        if record.validate().is_err() || record.geometry.kind != GeometryKind::Step {
            return None;
        }
        if let Ok(mut guard) = self.state.lock()
            && let Some(cached) = guard.get(&record.geometry.sha256, record.geometry.size_bytes)
        {
            return Some(cached);
        }
        let bytes = roots.iter().find_map(|root| match pcbcraft_storage::library::model_assets::read(root, record) {
            Ok(bytes) => Some(bytes),
            Err(error) => {
                log::debug!("STEP model {} unavailable in {}: {error}", record.geometry.sha256, root.display());
                None
            }
        })?;
        let mesh = match tessellate_step(&bytes, record.geometry.size_bytes) {
            Ok(mesh) => Arc::new(mesh),
            Err(error) => {
                log::debug!("STEP model {} unreadable: {error}", record.geometry.sha256);
                return None;
            }
        };
        #[cfg(test)]
        self.loads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut guard) = self.state.lock() {
            return Some(guard.insert(record.geometry.sha256.clone(), mesh));
        }
        Some(mesh)
    }

    #[cfg(test)]
    pub(super) fn load_count(&self) -> usize {
        self.loads.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// Borrowed library folders, shared tessellation cache, and cumulative scene triangle budget
/// used to resolve component models.
#[derive(Clone, Copy)]
pub(super) struct ModelSource<'a> {
    pub(super) roots: &'a [PathBuf],
    pub(super) cache: &'a ModelCache,
    pub(super) max_scene_triangles: usize,
}

impl<'a> ModelSource<'a> {
    pub(super) const fn new(roots: &'a [PathBuf], cache: &'a ModelCache) -> Self {
        Self { roots, cache, max_scene_triangles: MAX_SCENE_COMPONENT_TRIANGLES }
    }

    #[cfg(test)]
    pub(super) const fn with_max_scene_triangles(mut self, max_scene_triangles: usize) -> Self {
        self.max_scene_triangles = max_scene_triangles;
        self
    }
}

/// Resolved component occurrences passed into `scene::visit`, paired with their cumulative
/// triangle budget so `scene::visit` enforces the same preflight limit before expanding geometry.
#[derive(Clone, Copy)]
pub(super) struct ComponentPass<'a> {
    pub(super) instances: &'a [ComponentInstance],
    pub(super) max_triangles: usize,
}

/// Deterministic order-sensitive fingerprint of active library root folders for copyable requests.
/// Caches additionally compare the exact root slices alongside the shared library generation.
pub(super) fn roots_key(roots: &[PathBuf]) -> [u64; 2] {
    const OFFSET_A: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME_A: u64 = 0x0000_0100_0000_01b3;
    const OFFSET_B: u64 = 0x8422_2325_cbf2_9ce4;
    const PRIME_B: u64 = 0x9e37_79b9_7f4a_7c15;
    let (mut a, mut b) = (OFFSET_A, OFFSET_B);
    let mut feed = |bytes: &[u8]| {
        for &byte in bytes {
            a ^= u64::from(byte);
            a = a.wrapping_mul(PRIME_A);
            b = b.rotate_left(7) ^ u64::from(byte);
            b = b.wrapping_mul(PRIME_B);
        }
    };
    feed(&(roots.len() as u64).to_le_bytes());
    for root in roots {
        let bytes = root.as_os_str().as_encoded_bytes();
        feed(&(bytes.len() as u64).to_le_bytes());
        feed(bytes);
    }
    [a, b]
}

/// Preflight cumulative component triangle and 32-bit vertex index counts with checked
/// arithmetic before expanding occurrence geometry into raster or ray-trace buffers.
pub(super) fn check_scene_budget(instances: &[ComponentInstance], max_triangles: usize) -> Result<usize, String> {
    let mut total_triangles: usize = 0;
    for instance in instances {
        total_triangles = add_scene_triangles(total_triangles, instance.mesh.triangles.len(), max_triangles)?;
    }
    Ok(total_triangles)
}

fn add_scene_triangles(current: usize, added: usize, max_triangles: usize) -> Result<usize, String> {
    let next = current.checked_add(added).ok_or_else(|| "Component 3D models exceed the scene triangle limit.".to_string())?;
    if next > max_triangles {
        return Err(format!("Component 3D models exceed the 3D scene budget ({next} triangles > {max_triangles} triangle limit)."));
    }
    next.checked_mul(3)
        .and_then(|vertices| u32::try_from(vertices).ok())
        .ok_or_else(|| "Component 3D models exceed the 32-bit vertex index limit.".to_string())?;
    Ok(next)
}

struct AssignmentState {
    library: String,
    definition: String,
    revision: u32,
    placed: bool,
    pending_update: bool,
    pending_removal: bool,
}

fn assignment_states(project: &Project) -> BTreeMap<String, AssignmentState> {
    project
        .footprint_assignments()
        .into_iter()
        .filter_map(|entry| {
            let component = entry["component"].as_str()?.to_owned();
            let library = entry["library"].as_str()?.to_owned();
            let definition = entry["definition"].as_str()?.to_owned();
            let revision = u32::try_from(entry["definition_revision"].as_u64()?).ok()?;
            Some((
                component,
                AssignmentState {
                    library,
                    definition,
                    revision,
                    placed: entry["placed"].as_bool() == Some(true),
                    pending_update: entry["pending_update"].as_bool() == Some(true),
                    pending_removal: entry["pending_removal"].as_bool() == Some(true),
                },
            ))
        })
        .collect()
}

/// Resolve all bound, available component STEP models for `board` at `thickness_nm`.
///
/// Unbound footprints, `no_body` bindings, pending package mismatches, missing pinned records,
/// missing/mismatched assets, and unreadable STEP files are skipped without failing the board
/// render. Exceeding the cumulative expanded triangle budget returns a recoverable error before
/// occurrence geometry is expanded.
pub(super) fn resolve(
    project: &Project,
    board: BoardView<'_>,
    thickness_nm: i64,
    models: ModelSource<'_>,
    mut cancelled: impl FnMut() -> Result<(), String>,
) -> Result<Vec<ComponentInstance>, String> {
    let parts: BTreeMap<String, &PartInstance> = project.components().map(|part| (part.id(), part)).collect();
    let assignments = assignment_states(project);
    let mut unavailable = BTreeSet::<(String, u64)>::new();
    let mut instances = Vec::new();
    let mut total_triangles: usize = 0;
    for footprint in board.footprints() {
        cancelled()?;
        let Some(bound) = bound_model(board, &parts, &assignments, &footprint) else {
            continue;
        };
        let key = (bound.record.geometry.sha256.clone(), bound.record.geometry.size_bytes);
        if unavailable.contains(&key) {
            continue;
        }
        let Some(mesh) = models.cache.get_or_load(bound.record, models.roots) else {
            unavailable.insert(key);
            continue;
        };
        total_triangles = add_scene_triangles(total_triangles, mesh.triangles.len(), models.max_scene_triangles)?;
        let pose = placement_pose(&footprint, thickness_nm, bound.record.source_frame, bound.alignment);
        instances.push(ComponentInstance { footprint: footprint.id, pose, mesh });
    }
    Ok(instances)
}

struct BoundModel<'a> {
    record: &'a ModelRecord,
    alignment: Option<Alignment>,
}

fn bound_model<'a>(
    board: BoardView<'_>,
    parts: &BTreeMap<String, &'a PartInstance>,
    assignments: &BTreeMap<String, AssignmentState>,
    footprint: &FootprintView<'_>,
) -> Option<BoundModel<'a>> {
    if footprint.component.is_empty() || footprint.pending_removal {
        return None;
    }
    // Verify the physically placed footprint definition and pending-update state so a live
    // schematic package edit never renders the proposed body onto the still-installed pads.
    let placed_def = board.footprint_definition(&footprint.id)?;
    let assignment = assignments.get(&footprint.component)?;
    if !assignment.placed
        || assignment.pending_update
        || assignment.pending_removal
        || assignment.library != placed_def.library
        || assignment.definition != placed_def.id
        || assignment.revision != placed_def.revision
    {
        return None;
    }
    let part = parts.get(&footprint.component)?;
    let selection = part.part.as_ref()?;
    let package_id = selection.package.as_deref()?;
    let package = selection.resolved.definition.packages.get(package_id)?;
    if package.footprint.library != placed_def.library
        || package.footprint.id != placed_def.id
        || package.footprint.revision != placed_def.revision
    {
        return None;
    }
    let ModelBinding::Library { definition, alignment } = package.model.as_ref()? else {
        return None;
    };
    let record = selection.resolved.models.get(definition)?.as_ref();
    (record.geometry.kind == GeometryKind::Step).then_some(BoundModel { record, alignment: *alignment })
}

/// Read every solid and assembly placement in a verified STEP file and tessellate in file-frame
/// nanometres. Refused solids, empty geometry, or exceeding the triangle budget reject the file.
fn tessellate_step(bytes: &[u8], size_bytes: u64) -> Result<TessellatedModel, String> {
    let read = pcbcraft_geometry::read_step(bytes).map_err(|error| error.to_string())?;
    if !read.refused.is_empty() {
        return Err(format!("STEP model refused {} solid item(s): {}", read.refused.len(), read.refused[0].message));
    }
    let mut positions_nm = Vec::new();
    let mut triangles = Vec::new();
    for placement in &read.placements {
        let body = read
            .bodies
            .get(placement.body)
            .ok_or_else(|| format!("STEP placement references missing body {}.", placement.body))?
            .transformed(&placement.transform)
            .map_err(|error| error.to_string())?;
        let mesh = pcbcraft_geometry::substrate::tessellate(&body, MODEL_CHORD_NM).map_err(|error| error.to_string())?;
        drop(body);
        let next_count = triangles.len().checked_add(mesh.triangles.len()).ok_or("STEP model triangle count overflow.")?;
        if next_count > MAX_MODEL_TRIANGLES {
            return Err(format!("STEP model exceeds {MAX_MODEL_TRIANGLES} triangles."));
        }
        let base = u32::try_from(positions_nm.len()).map_err(|_| "STEP model vertex count exceeds index range.")?;
        let vertex_count = mesh.positions_nm.len();
        positions_nm.extend(mesh.positions_nm);
        for tri in mesh.triangles {
            if tri.iter().any(|&index| (index as usize) >= vertex_count) {
                return Err("STEP tessellation produced an out-of-range vertex index.".into());
            }
            let shifted = [
                base.checked_add(tri[0]).ok_or("STEP vertex index overflow.")?,
                base.checked_add(tri[1]).ok_or("STEP vertex index overflow.")?,
                base.checked_add(tri[2]).ok_or("STEP vertex index overflow.")?,
            ];
            triangles.push(shifted);
        }
    }
    if triangles.is_empty() {
        return Err("The STEP file has no renderable solid geometry.".into());
    }
    Ok(TessellatedModel { size_bytes, positions_nm, triangles })
}

/// Correction from the STEP file's own frame to the model frame: `F = T(origin_offset) · U`.
pub(super) fn source_frame_transform(source_frame: Option<SourceFrame>) -> Transform {
    let axes = if source_frame.is_some_and(|frame| frame.up_axis == Some(UpAxis::Y)) {
        [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]]
    } else {
        Transform::IDENTITY.axes
    };
    let translation_nm = source_frame.and_then(|frame| frame.origin_offset).map_or([0; 3], |offset| [offset.x_nm, offset.y_nm, offset.z_nm]);
    Transform { axes, translation_nm }
}

/// Binding alignment from the model frame to the footprint's mounting frame:
/// `A = T(offset) · Rx(a) · Ry(b) · Rz(c)` (intrinsic X, then Y, then Z).
pub(super) fn alignment_transform(alignment: Option<Alignment>) -> Transform {
    let Some(alignment) = alignment else {
        return Transform::IDENTITY;
    };
    let axes = alignment.rotation_mdeg.map_or(Transform::IDENTITY.axes, rotation_axes);
    let translation_nm = alignment.offset.map_or([0; 3], |offset| [offset.x_nm, offset.y_nm, offset.z_nm]);
    Transform { axes, translation_nm }
}

/// Compose `P = T(x, -y, 0) · Rz(r) · S · A · F` using [`pcbcraft_board_solid::assembly::component_pose`].
pub(super) fn placement_pose(
    footprint: &FootprintView<'_>,
    thickness_nm: i64,
    source_frame: Option<SourceFrame>,
    alignment: Option<Alignment>,
) -> Transform {
    let local = compose_transform(&alignment_transform(alignment), &source_frame_transform(source_frame));
    component_pose(footprint.position, footprint.rotation, footprint.bottom, thickness_nm, &local)
}

/// Transform one STEP file-frame point in nanometres into the `board/1` frame in millimetres.
pub(super) fn apply_pose_mm(pose: &Transform, [x, y, z]: [i64; 3]) -> Vec3 {
    let [ax, ay, az] = pose.axes;
    let [tx, ty, tz] = pose.translation_nm;
    let (x, y, z) = (x as f64, y as f64, z as f64);
    Vec3::new(
        (x * ax[0] + y * ay[0] + z * az[0] + tx as f64) * MM_PER_NM,
        (x * ax[1] + y * ay[1] + z * az[1] + ty as f64) * MM_PER_NM,
        (x * ax[2] + y * ay[2] + z * az[2] + tz as f64) * MM_PER_NM,
    )
}

fn sin_cos_mdeg(mdeg: u32) -> (f64, f64) {
    match mdeg % 360_000 {
        0 => (0.0, 1.0),
        90_000 => (1.0, 0.0),
        180_000 => (0.0, -1.0),
        270_000 => (-1.0, 0.0),
        other => (f64::from(other) / 1000.0).to_radians().sin_cos(),
    }
}

fn mul_axes(outer: [[f64; 3]; 3], inner: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let apply = |v: [f64; 3]| -> [f64; 3] {
        let [x, y, z] = outer;
        [0, 1, 2].map(|i| v[0] * x[i] + v[1] * y[i] + v[2] * z[i])
    };
    inner.map(apply)
}

fn rotation_axes(rotation: RotationMdeg) -> [[f64; 3]; 3] {
    let (sx, cx) = sin_cos_mdeg(rotation.x);
    let (sy, cy) = sin_cos_mdeg(rotation.y);
    let (sz, cz) = sin_cos_mdeg(rotation.z);
    let rx = [[1.0, 0.0, 0.0], [0.0, cx, sx], [0.0, -sx, cx]];
    let ry = [[cy, 0.0, -sy], [0.0, 1.0, 0.0], [sy, 0.0, cy]];
    let rz = [[cz, sz, 0.0], [-sz, cz, 0.0], [0.0, 0.0, 1.0]];
    mul_axes(rx, mul_axes(ry, rz))
}

fn compose_transform(outer: &Transform, inner: &Transform) -> Transform {
    let apply = |v: [f64; 3]| -> [f64; 3] {
        let [x, y, z] = outer.axes;
        [0, 1, 2].map(|i| v[0] * x[i] + v[1] * y[i] + v[2] * z[i])
    };
    let axes = inner.axes.map(apply);
    let moved = apply(inner.translation_nm.map(|v| v as f64));
    let mut translation_nm = [0; 3];
    for ((target, moved), outer) in translation_nm.iter_mut().zip(moved).zip(outer.translation_nm) {
        *target = (moved.round() as i64).saturating_add(outer);
    }
    Transform { axes, translation_nm }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::{
        ViewId,
        render_workspace::{
            copper, gpu,
            native::Request,
            raytrace,
            scene::{self, Colors, Material, Selection},
        },
    };
    use pcbcraft_board_solid::display_board;
    use pcbcraft_chrome::render_workspace::Visibility;
    use pcbcraft_engine::{
        APPLY_UPDATE, INITIALIZE_BOARD_SETUP, INITIALIZE_UPDATE_BASELINE, PLACE_ASSIGNED_FOOTPRINT, PREVIEW_UPDATE, SET_BOARD_SETUP,
        SET_FOOTPRINT_TRANSFORM, Session,
        board::{drawing::ADD_DRAWING, setup::LayerPurpose},
        library::{
            parts::{BOUND_PART_FORMAT, Geometry, MODEL_FORMAT, PointNm, Redistribution, Reference},
            sources::part_digest,
        },
        part_instances::{PLACE_PART, SET_PART},
    };
    use pcbcraft_geometry::{Body, write_step};
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use solidcraft_render::job::CancelToken;
    use solidcraft_viewport::vec::{Bounds, Vec3Ops};
    use std::path::Path;

    /// Asymmetric 4 × 2 × 1 mm STEP cuboid with one corner at the exact file origin `(0, 0, 0)`.
    /// Its distinct edge lengths (4 mm on +X, 2 mm on +Y, 1 mm on +Z) uniquely identify the origin
    /// and all three axis vectors from tessellated triangles alone.
    const BOX_SIZE_NM: [i64; 3] = [4_000_000, 2_000_000, 1_000_000];
    const BOX_SIZE_MM: [f64; 3] = [4.0, 2.0, 1.0];

    fn asymmetric_step_bytes() -> Vec<u8> {
        let body = Body::cuboid("asymmetric-body", [0, 0, 0], BOX_SIZE_NM).unwrap();
        write_step("asymmetric-body", &[body]).unwrap()
    }

    fn apply(session: &mut Session, command: &str, mut params: Value) {
        params["expected_revision"] = json!(session.revision());
        session.apply(command, &params).unwrap();
    }

    fn make_model_record(id: &str, bytes: &[u8], source_frame: Option<SourceFrame>) -> ModelRecord {
        ModelRecord {
            format: MODEL_FORMAT.into(),
            library: "parts-demo".into(),
            id: id.into(),
            revision: 1,
            name: format!("Model {id}"),
            license: "CC0-1.0".into(),
            source: pcbcraft_engine::board::definition::Source { kind: "original".into(), reference: "pcbcraft".into(), locator: "tests".into() },
            redistribution: Redistribution::Allowed,
            geometry: Geometry { kind: GeometryKind::Step, sha256: format!("{:x}", Sha256::digest(bytes)), size_bytes: bytes.len() as u64 },
            source_frame,
        }
    }

    /// Copy the example native-parts library into a temp folder so tests can attach STEP models
    /// and package bindings using the real `pcbcraft_storage::library::load` and `model_assets::read` paths.
    fn temp_library_with_parts(models: &[(&ModelRecord, Option<&[u8]>)], parts: &[(&str, Value)]) -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("parts-demo");
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/native-parts");
        for rel in ["library.json", "symbols/resistor.json", "footprints/resistor-0603.json", "categories/resistor.json"] {
            let dst = root.join(rel);
            std::fs::create_dir_all(dst.parent().unwrap()).unwrap();
            std::fs::copy(src.join(rel), dst).unwrap();
        }
        std::fs::create_dir_all(root.join("models/assets")).unwrap();
        std::fs::create_dir_all(root.join("parts")).unwrap();
        for (record, bytes) in models {
            std::fs::write(root.join(format!("models/{}.r{}.json", record.id, record.revision)), record.encode().unwrap()).unwrap();
            if let Some(bytes) = bytes {
                std::fs::write(root.join(format!("models/assets/{}.step", record.geometry.sha256)), bytes).unwrap();
            }
        }
        let template: Value = serde_json::from_str(&std::fs::read_to_string(src.join("parts/resistor.json")).unwrap()).unwrap();
        for (part_id, model_binding) in parts {
            let mut part = template.clone();
            part["format"] = json!(BOUND_PART_FORMAT);
            part["id"] = json!(part_id);
            part["packages"]["0603"]["model"] = model_binding.clone();
            std::fs::write(root.join(format!("parts/{part_id}.json")), serde_json::to_string_pretty(&part).unwrap()).unwrap();
        }
        (temp, root)
    }

    fn board_session(root: &Path, thickness_nm: i64) -> Session {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board": true})).unwrap();
        apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers": 2}));
        let mut setup = session.inspect()["project"]["board"]["setup"].clone();
        setup["stackup"]["finished_thickness_nm"] = json!(thickness_nm);
        setup["stackup"]["declared_minimum_thickness_nm"] = json!(thickness_nm - 100_000);
        apply(&mut session, SET_BOARD_SETUP, json!({"setup": setup}));
        let outline_layer =
            session.project().unwrap().boards().next().unwrap().layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        apply(
            &mut session,
            ADD_DRAWING,
            json!({
                "layer": outline_layer,
                "points": [
                    {"x_nm": 0, "y_nm": 0},
                    {"x_nm": 50_000_000, "y_nm": 0},
                    {"x_nm": 50_000_000, "y_nm": 30_000_000},
                    {"x_nm": 0, "y_nm": 30_000_000}
                ],
                "closed": true,
                "stroke_nm": 250_000
            }),
        );
        let source = Arc::new(pcbcraft_storage::library::load(root).unwrap());
        session.install_library_source("parts-demo-src", source).unwrap();
        session
    }

    fn place_part_on_board(session: &mut Session, part_id: &str, sch_x: i64, board_xy: [i64; 2], rotation: u16, side: &str) -> String {
        let reference = Reference { library: "parts-demo".into(), id: part_id.into(), revision: 1 };
        let resolved = session.libraries().resolve_part(&reference).unwrap();
        let digest = part_digest(resolved);
        apply(
            session,
            PLACE_PART,
            json!({
                "library": "parts-demo",
                "definition": part_id,
                "definition_revision": 1,
                "definition_digest": digest,
                "package": "0603",
                "x_nm": sch_x,
                "y_nm": 0
            }),
        );
        let component = session.project().unwrap().components().last().unwrap().id();
        apply(session, PLACE_ASSIGNED_FOOTPRINT, json!({"component": component, "x_nm": board_xy[0], "y_nm": board_xy[1]}));
        let footprint = session.project().unwrap().boards().next().unwrap().footprints().last().unwrap().id;
        apply(
            session,
            SET_FOOTPRINT_TRANSFORM,
            json!({"footprint": footprint, "x_nm": board_xy[0], "y_nm": board_xy[1], "rotation": rotation, "side": side}),
        );
        footprint
    }

    #[derive(Clone, Copy)]
    struct PlacementCase {
        board_xy_nm: [i64; 2],
        rotation_deg: f64,
        bottom: bool,
        thickness_nm: i64,
        source_frame: Option<SourceFrame>,
        alignment: Option<Alignment>,
    }

    fn vec_len(v: Vec3) -> f64 {
        v.dot(v).sqrt()
    }

    /// Independent analytic `board/1` matrix computation directly from `docs/design/3d-model-records.md`:
    /// `P = T(x, -y, 0) · Rz(r) · S · T(a_off) · Rx(ax) · Ry(ay) · Rz(az) · T(f_off) · U`.
    fn analytic_board1_point_mm(p_file_mm: [f64; 3], case: PlacementCase) -> Vec3 {
        let [mut x, mut y, mut z] = p_file_mm;
        // 1. Source frame U: Rx(+90°) for Y-up -> (x, -z, y)
        if case.source_frame.is_some_and(|f| f.up_axis == Some(UpAxis::Y)) {
            (x, y, z) = (x, -z, y);
        }
        // 2. Source frame origin offset
        if let Some(off) = case.source_frame.and_then(|f| f.origin_offset) {
            x += off.x_nm as f64 * MM_PER_NM;
            y += off.y_nm as f64 * MM_PER_NM;
            z += off.z_nm as f64 * MM_PER_NM;
        }
        // 3. Alignment intrinsic X, then Y, then Z: Rx(a) · Ry(b) · Rz(c) = Z then Y then X about fixed axes
        if let Some(rot) = case.alignment.and_then(|a| a.rotation_mdeg) {
            let (sz, cz) = (f64::from(rot.z) / 1000.0).to_radians().sin_cos();
            (x, y) = (cz * x - sz * y, sz * x + cz * y);
            let (sy, cy) = (f64::from(rot.y) / 1000.0).to_radians().sin_cos();
            (x, z) = (cy * x + sy * z, -sy * x + cy * z);
            let (sx, cx) = (f64::from(rot.x) / 1000.0).to_radians().sin_cos();
            (y, z) = (cx * y - sx * z, sx * y + cx * z);
        }
        // 4. Alignment offset
        if let Some(off) = case.alignment.and_then(|a| a.offset) {
            x += off.x_nm as f64 * MM_PER_NM;
            y += off.y_nm as f64 * MM_PER_NM;
            z += off.z_nm as f64 * MM_PER_NM;
        }
        // 5. Side turn-over S = T(0, 0, -t) · Ry(180°) on bottom
        if case.bottom {
            (x, y, z) = (-x, y, -z - case.thickness_nm as f64 * MM_PER_NM);
        }
        // 6. Footprint rotation Rz(r)
        let (sr, cr) = case.rotation_deg.to_radians().sin_cos();
        (x, y) = (cr * x - sr * y, sr * x + cr * y);
        // 7. Footprint board translation T(bx, -by, 0)
        x += case.board_xy_nm[0] as f64 * MM_PER_NM;
        y -= case.board_xy_nm[1] as f64 * MM_PER_NM;
        Vec3::new(x, y, z)
    }

    /// Reconstruct the placed model's origin and `(ex, ey, ez)` unit axis vectors purely from the
    /// emitted triangles of the asymmetric 4 × 2 × 1 mm cuboid (in `board/1` mm), and verify every
    /// vertex and outward normal against the analytic pose within 1 nm (`1e-6` mm).
    fn assert_box_triangles_match_analytic(label: &str, triangles: &[([Vec3; 3], [Vec3; 3])], case: PlacementCase) {
        const TOL_MM: f64 = 1e-6; // 1 nm
        assert_eq!(triangles.len(), 12, "{label}: cuboid should emit 12 triangles");

        let expected = |p| analytic_board1_point_mm(p, case);
        let expected_origin = expected([0.0, 0.0, 0.0]);
        let expected_x_tip = expected([BOX_SIZE_MM[0], 0.0, 0.0]);
        let expected_y_tip = expected([0.0, BOX_SIZE_MM[1], 0.0]);
        let expected_z_tip = expected([0.0, 0.0, BOX_SIZE_MM[2]]);
        let expected_ex = (expected_x_tip - expected_origin) * (1.0 / BOX_SIZE_MM[0]);
        let expected_ey = (expected_y_tip - expected_origin) * (1.0 / BOX_SIZE_MM[1]);
        let expected_ez = (expected_z_tip - expected_origin) * (1.0 / BOX_SIZE_MM[2]);

        // Deduplicate the 8 unique vertices emitted by the scene for this cuboid.
        let mut unique: Vec<Vec3> = Vec::new();
        for (pts, _) in triangles {
            for &p in pts {
                if !unique.iter().any(|&q| vec_len(p - q) < 1e-9) {
                    unique.push(p);
                }
            }
        }
        assert_eq!(unique.len(), 8, "{label}: cuboid should have 8 distinct corners");

        // Identify the 8 expected corners and verify a 1-to-1 bijection within 1 nm.
        let corners = [
            [0.0, 0.0, 0.0],
            [BOX_SIZE_MM[0], 0.0, 0.0],
            [0.0, BOX_SIZE_MM[1], 0.0],
            [0.0, 0.0, BOX_SIZE_MM[2]],
            [BOX_SIZE_MM[0], BOX_SIZE_MM[1], 0.0],
            [BOX_SIZE_MM[0], 0.0, BOX_SIZE_MM[2]],
            [0.0, BOX_SIZE_MM[1], BOX_SIZE_MM[2]],
            [BOX_SIZE_MM[0], BOX_SIZE_MM[1], BOX_SIZE_MM[2]],
        ];
        let mut matched_corners = Vec::with_capacity(8);
        for corner in corners {
            let want = expected(corner);
            let found = unique.iter().copied().min_by(|a, b| (*a - want).dot(*a - want).total_cmp(&(*b - want).dot(*b - want))).unwrap();
            let err_mm = vec_len(found - want);
            assert!(err_mm < TOL_MM, "{label}: corner {corner:?} differed by {:.3} nm (got {found:?}, want {want:?})", err_mm * 1e6);
            matched_corners.push(found);
        }

        // Recover model origin and unit axis vectors directly from the emitted scene geometry.
        let actual_origin = matched_corners[0];
        let actual_ex = (matched_corners[1] - actual_origin) * (1.0 / BOX_SIZE_MM[0]);
        let actual_ey = (matched_corners[2] - actual_origin) * (1.0 / BOX_SIZE_MM[1]);
        let actual_ez = (matched_corners[3] - actual_origin) * (1.0 / BOX_SIZE_MM[2]);

        let origin_err_nm = vec_len(actual_origin - expected_origin) * 1e6;
        assert!(origin_err_nm < 1.0, "{label}: origin error {origin_err_nm:.3} nm >= 1 nm");
        for (axis_name, actual, want) in [("X", actual_ex, expected_ex), ("Y", actual_ey, expected_ey), ("Z", actual_ez, expected_ez)] {
            let axis_err = vec_len(actual - want);
            assert!(axis_err < 1e-9, "{label}: axis {axis_name} error {axis_err:.3e} (got {actual:?}, want {want:?})");
        }
        let det = actual_ex.cross(actual_ey).dot(actual_ez);
        assert!((det - 1.0).abs() < 1e-9, "{label}: placement frame must be right-handed (det={det})");

        // Verify all 12 triangle normals point strictly outward from the box centroid.
        let centroid = unique.iter().copied().fold(Vec3::ZERO, |acc, p| acc + p) * (1.0 / 8.0);
        for (pts, normals) in triangles {
            let face_center = (pts[0] + pts[1] + pts[2]) * (1.0 / 3.0);
            for &n in normals {
                assert!(n.dot(face_center - centroid) > 0.0, "{label}: inward normal {n:?} at {face_center:?}");
            }
        }
    }

    /// Automated scene transform test: one top part at 90° and one bottom part at 270° with Y-up
    /// `source_frame`, origin offset, and binding alignment. Verifies model origin and axis vectors
    /// match the analytic `board/1` pose within 1 nm in `scene::visit`, `gpu::PreviewCache`, and
    /// `raytrace::build_scene`.
    #[test]
    fn top_90_and_bottom_270_placements_match_analytic_board1_pose_within_1nm() {
        let thickness_nm = 1_600_000;
        let step = asymmetric_step_bytes();
        let top_frame = Some(SourceFrame { up_axis: Some(UpAxis::Y), origin_offset: Some(PointNm { x_nm: 500_000, y_nm: -250_000, z_nm: 100_000 }) });
        let bottom_frame = Some(SourceFrame { up_axis: Some(UpAxis::Y), origin_offset: Some(PointNm { x_nm: -200_000, y_nm: 300_000, z_nm: 0 }) });
        let top_model = make_model_record("top-body", &step, top_frame);
        let bottom_model = make_model_record("bottom-body", &step, bottom_frame);

        let top_alignment = Alignment::new(PointNm { x_nm: 300_000, y_nm: 400_000, z_nm: 50_000 }, RotationMdeg { x: 0, y: 0, z: 90_000 }).unwrap();
        let bottom_alignment =
            Alignment::new(PointNm { x_nm: 150_000, y_nm: -100_000, z_nm: 0 }, RotationMdeg { x: 90_000, y: 0, z: 90_000 }).unwrap();

        let top_binding = json!({
            "kind": "library",
            "definition": {"library": "parts-demo", "id": "top-body", "revision": 1},
            "alignment": top_alignment
        });
        let bottom_binding = json!({
            "kind": "library",
            "definition": {"library": "parts-demo", "id": "bottom-body", "revision": 1},
            "alignment": bottom_alignment
        });
        let (_temp, root) = temp_library_with_parts(
            &[(&top_model, Some(&step)), (&bottom_model, Some(&step))],
            &[("resistor-top", top_binding), ("resistor-bottom", bottom_binding)],
        );

        let mut session = board_session(&root, thickness_nm);
        let top_xy = [10_000_000, 8_000_000];
        let bottom_xy = [38_000_000, 20_000_000];
        place_part_on_board(&mut session, "resistor-top", 0, top_xy, 90, "front");
        place_part_on_board(&mut session, "resistor-bottom", 10_000_000, bottom_xy, 270, "back");

        let project = session.snapshot().unwrap();
        let board = project.boards().next().unwrap();
        let (stock, thickness) = display_board(board, copper::CHORD_NM).unwrap();
        assert_eq!(thickness.nm(), thickness_nm);

        // Compute substrate center identically to scene::visit to convert emitted vertices back to board/1 mm.
        let mut stock_bounds = Bounds::EMPTY;
        for &[x, y, z] in &stock.positions_nm {
            stock_bounds.add(Vec3::new(x as f64, y as f64, z as f64) * MM_PER_NM);
        }
        let center = stock_bounds.center();

        let roots = vec![root.clone()];
        let cache = ModelCache::default();
        let models = ModelSource::new(&roots, &cache);
        let resolved = resolve(&project, board, thickness.nm(), models, || Ok(())).unwrap();
        assert_eq!(resolved.len(), 2);
        // Both ModelRecords share the same STEP bytes (same SHA-256) with different source_frames:
        // STEP parsing and tessellation must run only once.
        assert_eq!(cache.load_count(), 1);

        let mut top_tris = Vec::new();
        let mut bottom_tris = Vec::new();
        let scene_bounds = scene::visit(
            &stock,
            board,
            thickness.nm(),
            copper::RASTER_OFFSET_MM,
            Selection {
                layers: u128::MAX,
                visibility: Visibility::ALL,
                fill: None,
                components: Some(ComponentPass { instances: &resolved, max_triangles: models.max_scene_triangles }),
                artwork_only: false,
            },
            |material, _, pts, normals| {
                if material == Material::Component {
                    let world = pts.map(|p| p + center);
                    if world[0].x < 25.0 {
                        top_tris.push((world, normals));
                    } else {
                        bottom_tris.push((world, normals));
                    }
                }
            },
        )
        .unwrap();

        let top_case =
            PlacementCase { board_xy_nm: top_xy, rotation_deg: 90.0, bottom: false, thickness_nm, source_frame: top_frame, alignment: top_alignment };
        let bottom_case = PlacementCase {
            board_xy_nm: bottom_xy,
            rotation_deg: 270.0,
            bottom: true,
            thickness_nm,
            source_frame: bottom_frame,
            alignment: bottom_alignment,
        };
        assert_box_triangles_match_analytic("top 90 deg", &top_tris, top_case);
        assert_box_triangles_match_analytic("bottom 270 deg", &bottom_tris, bottom_case);

        // Scene bounds must expand vertically beyond the bare board [-0.8, +0.8] mm to contain the placed bodies.
        let bare_bounds = Bounds { min: stock_bounds.min - center, max: stock_bounds.max - center };
        assert!(scene_bounds.max.z > bare_bounds.max.z + 1.0, "top body should expand +Z bounds: {scene_bounds:?}");
        assert!(scene_bounds.min.z < bare_bounds.min.z - 0.5, "bottom body should expand -Z bounds: {scene_bounds:?}");

        // Verify GPU raster path (`gpu::PreviewCache`) produces component triangles, expands bounds,
        // and reuses the SHA-256 model cache with zero reloads.
        let request = Request {
            view: ViewId(0),
            target: board.target,
            revision: session.revision(),
            fill_generation: None,
            color_generation: 0,
            library_generation: session.libraries().generation(),
            model_roots_key: roots_key(&roots),
            visible_layers: u128::MAX,
            visibility: Visibility::ALL,
        };
        let colors = Colors::default();
        let mut preview = gpu::PreviewCache::new(&project, board, request.revision).unwrap();
        let (gpu_bounds, with_models) = preview.scene(&project, board, request, None, &colors, models).unwrap();
        let empty_cache = ModelCache::default();
        let empty_models = ModelSource::new(&[], &empty_cache);
        let mut bare_preview = gpu::PreviewCache::new(&project, board, request.revision).unwrap();
        let (bare_gpu_bounds, without_models) = bare_preview.scene(&project, board, request, None, &colors, empty_models).unwrap();
        assert!(with_models.tris.len() > without_models.tris.len());
        assert!(gpu_bounds.max.z > bare_gpu_bounds.max.z + 1.0);
        assert!(gpu_bounds.min.z < bare_gpu_bounds.min.z - 0.5);
        assert_eq!(cache.load_count(), 1, "GPU preview must hit SHA-256 cache");

        // Verify raytrace path (`raytrace::build_scene`) emits a "Component" ProductMesh whose
        // vertices match the exact same analytic board/1 poses within 1 nm, with zero reloads.
        let traced = raytrace::build_scene(&project, request, None, &colors, models, &CancelToken::default()).unwrap();
        assert_eq!(cache.load_count(), 1, "raytrace scene must hit SHA-256 cache");
        let comp_mesh = traced.meshes.iter().find(|mesh| mesh.name == "Component").expect("raytrace scene missing Component mesh");
        assert_eq!(comp_mesh.mesh.triangles.len(), 24);
        let mut rt_top = Vec::new();
        let mut rt_bottom = Vec::new();
        for &[i0, i1, i2] in &comp_mesh.mesh.triangles {
            let pts = [i0, i1, i2].map(|i| comp_mesh.mesh.positions[i as usize] + center);
            let normals = [i0, i1, i2].map(|i| comp_mesh.mesh.normals[i as usize]);
            if pts[0].x < 25.0 {
                rt_top.push((pts, normals));
            } else {
                rt_bottom.push((pts, normals));
            }
        }
        assert_box_triangles_match_analytic("raytrace top 90 deg", &rt_top, top_case);
        assert_box_triangles_match_analytic("raytrace bottom 270 deg", &rt_bottom, bottom_case);
    }

    #[test]
    fn step_cache_reuses_sha256_across_revisions_and_rejects_mismatched_size() {
        let step = asymmetric_step_bytes();
        let record_a = make_model_record("shared-a", &step, None);
        let record_b = make_model_record("shared-b", &step, Some(SourceFrame { up_axis: Some(UpAxis::Y), origin_offset: None }));
        let (_temp, root) = temp_library_with_parts(
            &[(&record_a, Some(&step)), (&record_b, None)],
            &[
                ("part-a", json!({"kind": "library", "definition": {"library": "parts-demo", "id": "shared-a", "revision": 1}})),
                ("part-b", json!({"kind": "library", "definition": {"library": "parts-demo", "id": "shared-b", "revision": 1}})),
            ],
        );
        let mut session = board_session(&root, 1_600_000);
        let fp1 = place_part_on_board(&mut session, "part-a", 0, [10_000_000, 10_000_000], 0, "front");
        place_part_on_board(&mut session, "part-a", 10_000_000, [20_000_000, 10_000_000], 90, "front");
        place_part_on_board(&mut session, "part-b", 20_000_000, [30_000_000, 10_000_000], 180, "back");

        let cache = ModelCache::default();
        let roots = vec![root.clone()];
        let models = ModelSource::new(&roots, &cache);
        let project = session.snapshot().unwrap();
        let instances = resolve(&project, project.boards().next().unwrap(), 1_600_000, models, || Ok(())).unwrap();
        assert_eq!(instances.len(), 3);
        assert_eq!(cache.load_count(), 1);
        assert!(Arc::ptr_eq(&instances[0].mesh, &instances[1].mesh));
        assert!(Arc::ptr_eq(&instances[0].mesh, &instances[2].mesh));

        // Moving a footprint bumps revision; the same ModelCache still serves the SHA-256 without reloading.
        apply(
            &mut session,
            SET_FOOTPRINT_TRANSFORM,
            json!({"footprint": fp1, "x_nm": 12_000_000, "y_nm": 10_000_000, "rotation": 45, "side": "front"}),
        );
        let moved = session.snapshot().unwrap();
        let moved_instances = resolve(&moved, moved.boards().next().unwrap(), 1_600_000, models, || Ok(())).unwrap();
        assert_eq!(moved_instances.len(), 3);
        assert_eq!(cache.load_count(), 1);

        // A record claiming the same SHA-256 with a mismatched size_bytes must never hit the cache.
        let mut wrong_size = record_a.clone();
        wrong_size.geometry.size_bytes += 1;
        assert!(cache.get_or_load(&wrong_size, &roots).is_none());
    }

    #[test]
    fn missing_tampered_unreadable_and_no_body_models_skip_gracefully() {
        let valid_step = asymmetric_step_bytes();
        let corrupt_step = b"not a valid STEP file".to_vec();
        let valid_model = make_model_record("valid", &valid_step, None);
        let missing_model = make_model_record("missing", b"missing payload bytes", None);
        let tampered_model = make_model_record("tampered", b"expected payload bytes", None);
        let unreadable_model = make_model_record("unreadable", &corrupt_step, None);

        let (_temp, root) = temp_library_with_parts(
            &[
                (&valid_model, Some(&valid_step)),
                (&missing_model, None),
                (&tampered_model, Some(b"tampered payload bytes")),
                (&unreadable_model, Some(&corrupt_step)),
            ],
            &[
                ("p-valid", json!({"kind": "library", "definition": {"library": "parts-demo", "id": "valid", "revision": 1}})),
                ("p-missing", json!({"kind": "library", "definition": {"library": "parts-demo", "id": "missing", "revision": 1}})),
                ("p-tampered", json!({"kind": "library", "definition": {"library": "parts-demo", "id": "tampered", "revision": 1}})),
                ("p-unreadable", json!({"kind": "library", "definition": {"library": "parts-demo", "id": "unreadable", "revision": 1}})),
                ("p-nobody", json!({"kind": "no_body"})),
            ],
        );
        let mut session = board_session(&root, 1_600_000);
        for (index, part_id) in ["p-valid", "p-missing", "p-tampered", "p-unreadable", "p-nobody"].into_iter().enumerate() {
            let x = (index as i64 + 1) * 8_000_000;
            place_part_on_board(&mut session, part_id, x, [x, 12_000_000], 0, "front");
        }
        let project = session.snapshot().unwrap();
        let board = project.boards().next().unwrap();
        let cache = ModelCache::default();
        let roots = vec![root];
        let models = ModelSource::new(&roots, &cache);
        let resolved = resolve(&project, board, 1_600_000, models, || Ok(())).unwrap();
        assert_eq!(resolved.len(), 1, "only the valid bound model should render");
        assert_eq!(cache.load_count(), 1);

        let request = Request {
            view: ViewId(0),
            target: board.target,
            revision: session.revision(),
            fill_generation: None,
            color_generation: 0,
            library_generation: session.libraries().generation(),
            model_roots_key: roots_key(&roots),
            visible_layers: u128::MAX,
            visibility: Visibility::ALL,
        };
        let mut preview = gpu::PreviewCache::new(&project, board, request.revision).unwrap();
        assert!(preview.scene(&project, board, request, None, &Colors::default(), models).is_ok());
        let traced = raytrace::build_scene(&project, request, None, &Colors::default(), models, &CancelToken::default()).unwrap();
        let comp_mesh = traced.meshes.iter().find(|mesh| mesh.name == "Component").unwrap();
        assert_eq!(comp_mesh.mesh.triangles.len(), 12);
    }

    #[test]
    fn intrinsic_xyz_rotation_order_matches_contract() {
        // Contract: (90°, 0, 90°) gives Rx(90°) · Rz(90°), distinct from Rz(90°) · Rx(90°).
        let alignment = Alignment::new(PointNm { x_nm: 0, y_nm: 0, z_nm: 0 }, RotationMdeg { x: 90_000, y: 0, z: 90_000 }).unwrap();
        let t = alignment_transform(alignment);
        assert_eq!(t.axes, [[0.0, 0.0, 1.0], [-1.0, 0.0, 0.0], [0.0, -1.0, 0.0]]);
        assert_eq!(t.translation_nm, [0, 0, 0]);
    }

    fn cuboid_step_bytes(name: &str, size_nm: [i64; 3]) -> Vec<u8> {
        let body = Body::cuboid(name, [0, 0, 0], size_nm).unwrap();
        write_step(name, &[body]).unwrap()
    }

    /// Pending package edits (`part.set_selection` before Update PCB) must never render the
    /// proposed package's STEP body onto the still-placed pads, whether the alternate package
    /// changes the footprint definition or only its terminal-to-pad mapping. Applying Update PCB
    /// adopts the new body, and undoing reverts cleanly.
    #[test]
    fn pending_package_update_does_not_render_proposed_body_until_applied_and_reverts_on_undo() {
        let thickness_nm = 1_600_000;
        let step_a = cuboid_step_bytes("body-a", [2_000_000, 1_000_000, 500_000]);
        let step_b = cuboid_step_bytes("body-b", [5_000_000, 3_000_000, 1_500_000]);
        let step_c = cuboid_step_bytes("body-c", [3_000_000, 2_000_000, 1_000_000]);
        let model_a = make_model_record("model-a", &step_a, None);
        let model_b = make_model_record("model-b", &step_b, None);
        let model_c = make_model_record("model-c", &step_c, None);

        let (_temp, root) = temp_library_with_parts(
            &[(&model_a, Some(&step_a)), (&model_b, Some(&step_b)), (&model_c, Some(&step_c))],
            &[],
        );
        // Add a second distinct footprint definition (`resistor-0805`) and a part with three
        // package variants: `0603` (body A), `0805` (distinct footprint, body B), and `swapped`
        // (same `resistor-0603` footprint with swapped terminal mapping, body C).
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/native-parts");
        let mut fp_0805: Value = serde_json::from_str(&std::fs::read_to_string(src.join("footprints/resistor-0603.json")).unwrap()).unwrap();
        fp_0805["id"] = json!("resistor-0805");
        fp_0805["name"] = json!("Resistor 0805");
        std::fs::write(root.join("footprints/resistor-0805.json"), serde_json::to_string_pretty(&fp_0805).unwrap()).unwrap();

        let mut part: Value = serde_json::from_str(&std::fs::read_to_string(src.join("parts/resistor.json")).unwrap()).unwrap();
        part["format"] = json!(BOUND_PART_FORMAT);
        part["id"] = json!("resistor-multi");
        part["packages"]["0603"]["model"] = json!({"kind": "library", "definition": {"library": "parts-demo", "id": "model-a", "revision": 1}});
        let mut pkg_0805 = part["packages"]["0603"].clone();
        pkg_0805["name"] = json!("0805");
        pkg_0805["footprint"]["id"] = json!("resistor-0805");
        pkg_0805["model"] = json!({"kind": "library", "definition": {"library": "parts-demo", "id": "model-b", "revision": 1}});
        let mut pkg_swapped = part["packages"]["0603"].clone();
        pkg_swapped["name"] = json!("0603 Swapped");
        pkg_swapped["mapping"] = json!({"1": ["2"], "2": ["1"]});
        pkg_swapped["model"] = json!({"kind": "library", "definition": {"library": "parts-demo", "id": "model-c", "revision": 1}});
        part["packages"]["0805"] = pkg_0805;
        part["packages"]["swapped"] = pkg_swapped;
        std::fs::write(root.join("parts/resistor-multi.json"), serde_json::to_string_pretty(&part).unwrap()).unwrap();

        let mut session = board_session(&root, thickness_nm);
        place_part_on_board(&mut session, "resistor-multi", 0, [10_000_000, 10_000_000], 0, "front");
        let comp_diff_fp = session.project().unwrap().components().last().unwrap().id();
        place_part_on_board(&mut session, "resistor-multi", 10_000_000, [30_000_000, 10_000_000], 0, "front");
        let comp_same_fp = session.project().unwrap().components().last().unwrap().id();
        apply(&mut session, INITIALIZE_UPDATE_BASELINE, json!({}));

        let cache = ModelCache::default();
        let roots = vec![root];
        let models = ModelSource::new(&roots, &cache);
        let mesh_extent_nm = |mesh: &TessellatedModel| -> [i64; 3] {
            let mut min = [i64::MAX; 3];
            let mut max = [i64::MIN; 3];
            for &[x, y, z] in &mesh.positions_nm {
                for axis in 0..3 {
                    let v = [x, y, z][axis];
                    min[axis] = min[axis].min(v);
                    max[axis] = max[axis].max(v);
                }
            }
            [max[0] - min[0], max[1] - min[1], max[2] - min[2]]
        };
        let resolve_extents = |session: &Session| -> BTreeMap<String, [i64; 3]> {
            let project = session.snapshot().unwrap();
            let board = project.boards().next().unwrap();
            resolve(&project, board, thickness_nm, models, || Ok(()))
                .unwrap()
                .into_iter()
                .map(|instance| (instance.footprint, mesh_extent_nm(&instance.mesh)))
                .collect()
        };

        let fp_ids: Vec<String> = session.project().unwrap().boards().next().unwrap().footprint_ids().collect();
        let (fp_diff, fp_same) = (&fp_ids[0], &fp_ids[1]);

        // Initially both placed footprints match `0603` (body A).
        let initial = resolve_extents(&session);
        assert_eq!(initial.get(fp_diff), Some(&[2_000_000, 1_000_000, 500_000]));
        assert_eq!(initial.get(fp_same), Some(&[2_000_000, 1_000_000, 500_000]));

        // Change schematic selections without running Update PCB:
        // - `comp_diff_fp` selects `0805` (different footprint, body B)
        // - `comp_same_fp` selects `swapped` (same `resistor-0603` footprint, different mapping, body C)
        apply(&mut session, SET_PART, json!({"component": comp_diff_fp, "package": "0805"}));
        apply(&mut session, SET_PART, json!({"component": comp_same_fp, "package": "swapped"}));
        let pending = resolve_extents(&session);
        assert!(pending.is_empty(), "pending package changes must not render proposed bodies before Update PCB: {pending:?}");

        // Apply Update PCB: both installed footprints now match their selected packages (B and C).
        let report = session.execute(PREVIEW_UPDATE, &json!({"expected_revision": session.revision()})).unwrap()["board_update_preview"].clone();
        apply(&mut session, APPLY_UPDATE, json!({"plan_token": report["plan_token"]}));
        let applied = resolve_extents(&session);
        assert_eq!(applied.get(fp_diff), Some(&[5_000_000, 3_000_000, 1_500_000]));
        assert_eq!(applied.get(fp_same), Some(&[3_000_000, 2_000_000, 1_000_000]));

        // Undo Update PCB: installed footprints revert to `0603` while selections remain pending;
        // neither proposed body B nor C may render onto the reverted pads.
        session.execute("edit.undo", &Value::Null).unwrap();
        let after_undo_apply = resolve_extents(&session);
        assert!(after_undo_apply.is_empty(), "undoing Update PCB must not render proposed bodies: {after_undo_apply:?}");

        // Undo both `part.set_selection` edits: selections and installed footprints match `0603` (body A) again.
        session.execute("edit.undo", &Value::Null).unwrap();
        session.execute("edit.undo", &Value::Null).unwrap();
        let restored = resolve_extents(&session);
        assert_eq!(restored.get(fp_diff), Some(&[2_000_000, 1_000_000, 500_000]));
        assert_eq!(restored.get(fp_same), Some(&[2_000_000, 1_000_000, 500_000]));
    }

    /// Restoring a missing STEP asset at the exact same library path and refreshing the source
    /// without editing the board must invalidate stale empty/partial passes in both GPU raster
    /// and raytrace while retaining already-verified SHA-256 tessellations in `ModelCache`.
    #[test]
    fn restored_missing_asset_renders_after_same_path_library_refresh_without_board_edit() {
        let thickness_nm = 1_600_000;
        let step_present = cuboid_step_bytes("present", [2_000_000, 1_000_000, 500_000]);
        let step_restored = cuboid_step_bytes("restored", [4_000_000, 2_000_000, 1_500_000]);
        let present_model = make_model_record("present", &step_present, None);
        let restored_model = make_model_record("restored", &step_restored, None);

        let (_temp, root) = temp_library_with_parts(
            &[(&present_model, Some(&step_present)), (&restored_model, None)],
            &[
                ("p-present", json!({"kind": "library", "definition": {"library": "parts-demo", "id": "present", "revision": 1}})),
                ("p-restored", json!({"kind": "library", "definition": {"library": "parts-demo", "id": "restored", "revision": 1}})),
            ],
        );
        let mut session = board_session(&root, thickness_nm);
        place_part_on_board(&mut session, "p-present", 0, [10_000_000, 10_000_000], 0, "front");
        place_part_on_board(&mut session, "p-restored", 10_000_000, [30_000_000, 10_000_000], 0, "front");

        let revision = session.revision();
        let gen_before = session.libraries().generation();
        let project = session.snapshot().unwrap();
        let board = project.boards().next().unwrap();
        let roots = vec![root.clone()];
        let cache = ModelCache::default();
        let models = ModelSource::new(&roots, &cache);
        let colors = Colors::default();

        let request_before = Request {
            view: ViewId(0),
            target: board.target,
            revision,
            fill_generation: None,
            color_generation: 0,
            library_generation: gen_before,
            model_roots_key: roots_key(&roots),
            visible_layers: u128::MAX,
            visibility: Visibility::ALL,
        };
        assert!(request_before.source_is_current(&session));

        let mut preview = gpu::PreviewCache::new(&project, board, revision).unwrap();
        let (_, gpu_before) = preview.scene(&project, board, request_before, None, &colors, models).unwrap();
        let traced_before = raytrace::build_scene(&project, request_before, None, &colors, models, &CancelToken::default()).unwrap();
        let comp_before = traced_before.meshes.iter().find(|mesh| mesh.name == "Component").unwrap();
        assert_eq!(comp_before.mesh.triangles.len(), 12, "only the present STEP file renders initially");
        assert_eq!(cache.load_count(), 1);

        // A different root list at the same `library_generation` must never reuse the cached pass.
        let empty_models = ModelSource::new(&[], &cache);
        let request_empty_roots = Request { model_roots_key: roots_key(&[]), ..request_before };
        let (_, gpu_empty_roots) = preview.scene(&project, board, request_empty_roots, None, &colors, empty_models).unwrap();
        assert!(gpu_empty_roots.tris.len() < gpu_before.tris.len());
        // Restore the original root pass before refreshing.
        let (_, gpu_again) = preview.scene(&project, board, request_before, None, &colors, models).unwrap();
        assert_eq!(gpu_again.tris.len(), gpu_before.tris.len());
        assert_eq!(cache.load_count(), 1, "verified SHA-256 mesh stayed cached across root switch");

        // Repair the missing asset at the exact same library path and refresh the source with NO board edit.
        std::fs::write(root.join(format!("models/assets/{}.step", restored_model.geometry.sha256)), &step_restored).unwrap();
        let refreshed = Arc::new(pcbcraft_storage::library::load(&root).unwrap());
        session.install_library_source("parts-demo-src", refreshed).unwrap();
        assert_eq!(session.revision(), revision, "refresh must not modify board revision");
        let gen_after = session.libraries().generation();
        assert_ne!(gen_after, gen_before, "same-path refresh must increment shared library generation");
        assert!(!request_before.source_is_current(&session), "old request must be invalidated by library refresh");

        let request_after = Request { library_generation: gen_after, ..request_before };
        assert!(request_after.source_is_current(&session));
        let (_, gpu_after) = preview.scene(&project, board, request_after, None, &colors, models).unwrap();
        assert!(gpu_after.tris.len() > gpu_before.tris.len(), "GPU raster pass must include the restored model after refresh");
        let traced_after = raytrace::build_scene(&project, request_after, None, &colors, models, &CancelToken::default()).unwrap();
        let comp_after = traced_after.meshes.iter().find(|mesh| mesh.name == "Component").unwrap();
        assert_eq!(comp_after.mesh.triangles.len(), 24, "raytrace must include both models after refresh");
        assert_eq!(cache.load_count(), 2, "only the newly restored STEP asset should be loaded; the earlier SHA-256 stays cached");
    }

    /// Repeated placements of one cached STEP model must be preflighted with checked arithmetic
    /// and rejected before expanding triangles into raster or ray-trace buffers when over budget.
    #[test]
    fn repeated_component_instances_reject_before_expansion_when_budget_exceeded() {
        let thickness_nm = 1_600_000;
        let step = asymmetric_step_bytes();
        let model = make_model_record("shared", &step, None);
        let (_temp, root) = temp_library_with_parts(
            &[(&model, Some(&step))],
            &[("p-shared", json!({"kind": "library", "definition": {"library": "parts-demo", "id": "shared", "revision": 1}}))],
        );
        let mut session = board_session(&root, thickness_nm);
        for index in 0..4 {
            let x = (index as i64 + 1) * 10_000_000;
            place_part_on_board(&mut session, "p-shared", x, [x, 12_000_000], 0, "front");
        }

        let project = session.snapshot().unwrap();
        let board = project.boards().next().unwrap();
        let (stock, thickness) = display_board(board, copper::CHORD_NM).unwrap();
        let roots = vec![root];
        let cache = ModelCache::default();
        let colors = Colors::default();
        let request = Request {
            view: ViewId(0),
            target: board.target,
            revision: session.revision(),
            fill_generation: None,
            color_generation: 0,
            library_generation: session.libraries().generation(),
            model_roots_key: roots_key(&roots),
            visible_layers: u128::MAX,
            visibility: Visibility::ALL,
        };

        // 4 instances × 12 triangles = 48 triangles. Injecting a 36-triangle budget rejects before expansion.
        let tight = ModelSource::new(&roots, &cache).with_max_scene_triangles(36);
        let resolve_err = resolve(&project, board, thickness.nm(), tight, || Ok(())).unwrap_err();
        assert!(resolve_err.contains("36"), "unexpected resolve error: {resolve_err}");
        assert_eq!(cache.load_count(), 1);

        let mut preview = gpu::PreviewCache::new(&project, board, request.revision).unwrap();
        let gpu_err = preview.scene(&project, board, request, None, &colors, tight).err().expect("GPU preview should reject over-budget scene");
        assert!(gpu_err.contains("36"), "unexpected GPU error: {gpu_err}");
        let rt_err = raytrace::build_scene(&project, request, None, &colors, tight, &CancelToken::default())
            .err()
            .expect("raytrace should reject over-budget scene");
        assert!(rt_err.contains("36"), "unexpected raytrace error: {rt_err}");

        // Calling `scene::visit` directly with resolved instances over budget must reject before emitting a single component triangle.
        let fit = ModelSource::new(&roots, &cache).with_max_scene_triangles(48);
        let resolved = resolve(&project, board, thickness.nm(), fit, || Ok(())).unwrap();
        assert_eq!(resolved.len(), 4);
        let mut emitted_component_tris = 0usize;
        let visit_err = scene::visit(
            &stock,
            board,
            thickness.nm(),
            copper::RASTER_OFFSET_MM,
            Selection {
                layers: u128::MAX,
                visibility: Visibility::ALL,
                fill: None,
                components: Some(ComponentPass { instances: &resolved, max_triangles: 36 }),
                artwork_only: false,
            },
            |material, _, _, _| {
                if material == Material::Component {
                    emitted_component_tris += 1;
                }
            },
        )
        .unwrap_err();
        assert!(visit_err.contains("36"), "unexpected visit error: {visit_err}");
        assert_eq!(emitted_component_tris, 0, "scene::visit must reject before expanding any component triangle");

        // Both consumers recover cleanly on the same cache when the scene fits within budget.
        let (_, gpu_ok) = preview.scene(&project, board, request, None, &colors, fit).unwrap();
        assert!(!gpu_ok.tris.is_empty());
        let rt_ok = raytrace::build_scene(&project, request, None, &colors, fit, &CancelToken::default()).unwrap();
        let comp_mesh = rt_ok.meshes.iter().find(|mesh| mesh.name == "Component").unwrap();
        assert_eq!(comp_mesh.mesh.triangles.len(), 48);
        assert_eq!(cache.load_count(), 1);

        // Checked arithmetic rejects both `usize` wrap-around and `u32` vertex index overflow.
        assert!(add_scene_triangles(usize::MAX - 5, 10, usize::MAX).is_err());
        assert!(add_scene_triangles(0, (u32::MAX as usize / 3) + 1, usize::MAX).is_err());
    }
}
