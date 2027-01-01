//! Physical component surfaces shared by the desktop raster and ray-traced views.
#[cfg(not(target_arch = "wasm32"))]
mod cache;
#[cfg(not(target_arch = "wasm32"))]
use crate::model_preview::geometry;
#[cfg(not(target_arch = "wasm32"))]
pub(super) use cache::Cache as MeshCache;
#[cfg(not(target_arch = "wasm32"))]
use pcbcraft_engine::Project;
#[cfg(not(target_arch = "wasm32"))]
use pcbcraft_engine::library::parts::ModelRecord;
use pcbcraft_engine::{
    board::model_states::{ModelGroupKey, ModelPlacement, PlacedModel},
    library::sources::Catalog,
};
use pcbcraft_geometry::substrate::BoardMesh;
use solidcore_record::Vec3;
use solidcraft_viewport::vec::{Bounds, Vec3Ops};
use std::{collections::BTreeMap, sync::Arc};

/// Cap expanded geometry across the board, including repeated placements.
const MAX_TRIANGLES: usize = 1_000_000;

type Triangle = ([Vec3; 3], Option<[u8; 4]>);

#[derive(Clone)]
struct Group {
    #[cfg(not(target_arch = "wasm32"))]
    record: Arc<ModelRecord>,
    local: Arc<Vec<Triangle>>,
    /// The box around `local`, in the model's own frame, for culling picks and framing parts.
    #[cfg(not(target_arch = "wasm32"))]
    local_bounds: Bounds,
    placements: Vec<ModelPlacement>,
}

/// Progressive snapshots share each group's model and triangles through `Arc`.
#[derive(Clone, Default)]
pub(super) struct Bodies {
    groups: BTreeMap<ModelGroupKey, Group>,
    center: Option<Vec3>,
    thickness: i64,
    pub(super) skipped: usize,
}

/// Read linked files even on cache hits. A removed or changed library asset must disappear.
#[cfg(not(target_arch = "wasm32"))]
fn local_mesh(
    model: &PlacedModel,
    catalog: &Catalog,
    previous: Option<&Bodies>,
    disk: Option<&cache::Cache>,
    before_import: impl FnOnce(),
) -> Option<Arc<Vec<Triangle>>> {
    let bytes = model.read(catalog).ok()?;
    if let Some(group) = previous.and_then(|old| old.groups.get(&model.group_key())).filter(|group| group.record == model.record) {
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

/// Models taken from `jobs` ahead of the one being awaited. Taking a model starts its import,
/// so the depth bounds the imports in flight. Models still come out in placement order.
#[cfg(any(target_arch = "wasm32", test))]
struct Ahead<I: Iterator> {
    jobs: I,
    taken: std::collections::VecDeque<I::Item>,
    depth: usize,
}

#[cfg(any(target_arch = "wasm32", test))]
impl<I: Iterator> Ahead<I> {
    /// Keep `imports` models in flight, the awaited one included: two when it is absent or
    /// zero, and at most eight.
    fn new(jobs: I, imports: Option<u32>) -> Self {
        let depth = imports.filter(|&limit| limit > 0).map_or(2, |limit| limit.min(8) as usize);
        Self { jobs, taken: std::collections::VecDeque::new(), depth }
    }

    /// The next model in placement order, started earlier or taken now.
    fn next(&mut self) -> Option<I::Item> {
        self.taken.pop_front().or_else(|| self.jobs.next())
    }

    /// Start the models that follow the one about to be awaited, up to the depth. The count
    /// covers every following model, whether or not it needs an import.
    fn fill(&mut self) {
        while self.taken.len() + 1 < self.depth {
            let Some(job) = self.jobs.next() else { break };
            self.taken.push_back(job);
        }
    }

    /// The models already started and not yet consumed, for the caller to wait out.
    fn started(self) -> std::collections::VecDeque<I::Item> {
        self.taken
    }
}

#[cfg(target_arch = "wasm32")]
mod browser;

impl Bodies {
    /// Add a model's placements, to the ones it already has if it is both assigned and a default.
    fn place(&mut self, model: &PlacedModel, local: Arc<Vec<Triangle>>, kept: usize) {
        let group = self.groups.entry(model.group_key()).or_insert_with(|| Group {
            #[cfg(not(target_arch = "wasm32"))]
            record: Arc::clone(&model.record),
            #[cfg(not(target_arch = "wasm32"))]
            local_bounds: local.iter().flat_map(|(points, _)| points).fold(Bounds::EMPTY, |mut bounds, &point| {
                bounds.add(point);
                bounds
            }),
            local,
            placements: Vec::new(),
        });
        group.placements.extend_from_slice(&model.placements[..kept]);
    }

    /// Read each pinned record once on the scene worker. A failed model never leaves
    /// partial geometry behind or prevents the rest of the board from rendering.
    #[cfg(not(target_arch = "wasm32"))]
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
        let mut models = catalog.map_or_else(|| project.placed_models(), |catalog| project.placed_models_with_catalog(catalog));
        // Home automatically visits recent files. Bound import work and never resolve external assets.
        let empty;
        let catalog = match catalog {
            Some(catalog) => catalog,
            None => {
                models.retain(PlacedModel::is_embedded);
                let sizes: BTreeMap<_, _> = models.iter().map(|m| (m.group_key(), m.record.geometry.size_bytes)).collect();
                if sizes.len() > 32 || sizes.values().fold(0_u64, |sum, &size| sum.saturating_add(size)) > 8 * 1024 * 1024 {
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
            // A model used both ways is listed twice; importing it again ahead would gain nothing.
            let mut seen = std::collections::BTreeSet::new();
            models
                .iter()
                .enumerate()
                .filter(|(_, m)| seen.insert(m.group_key()))
                .skip(1)
                .filter(|(_, m)| (128 * 1024..=2 * 1024 * 1024).contains(&m.record.geometry.size_bytes) && m.is_embedded())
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
                } else if let Some(group) = result.groups.get(&model.group_key()) {
                    Some(Arc::clone(&group.local))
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
                    result.place(model, local, kept);
                }
            }
        });
        result
    }

    /// Visit one occurrence at a time in board/1, before viewport recentering.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn visit_meshes<E>(&self, mut visit: impl FnMut(&BoardMesh) -> Result<(), E>) -> Result<(), E> {
        for group in self.groups.values() {
            for &placement in &group.placements {
                let transform = pose(placement, self.thickness, Vec3::new(0., 0., 0.));
                let mut mesh = BoardMesh { positions_nm: Vec::new(), triangles: Vec::new() };
                for (triangle, _) in group.local.iter() {
                    // MAX_TRIANGLES keeps three indices per face within u32.
                    let first = mesh.positions_nm.len() as u32;
                    mesh.positions_nm.extend(triangle.map(|v| {
                        let p = transform(v);
                        [p.x, p.y, p.z].map(|mm| (mm * 1e6).round() as i64)
                    }));
                    mesh.triangles.push([first, first + 1, first + 2]);
                }
                visit(&mesh)?;
            }
        }
        Ok(())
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

#[cfg(not(target_arch = "wasm32"))]
impl Bodies {
    /// The footprints that show at least one body.
    pub(super) fn footprints(&self) -> std::collections::BTreeSet<u64> {
        self.groups
            .values()
            .filter(|group| !group.local_bounds.is_empty())
            .flat_map(|group| group.placements.iter().map(|placement| placement.footprint))
            .collect()
    }

    /// The scene-space box around a footprint's bodies: the box of each body's own corners as
    /// placed, which holds every triangle drawn for it. Empty when the footprint shows no body.
    pub(super) fn footprint_bounds(&self, footprint: u64) -> Bounds {
        let mut bounds = Bounds::EMPTY;
        let Some(center) = self.center else { return bounds };
        for group in self.groups.values().filter(|group| !group.local_bounds.is_empty()) {
            for &placement in group.placements.iter().filter(|placement| placement.footprint == footprint) {
                let transform = pose(placement, self.thickness, center);
                for corner in corners(&group.local_bounds) {
                    bounds.add(transform(corner));
                }
            }
        }
        bounds
    }

    /// The footprint whose body the ray from `origin` along the unit `direction` meets first, and
    /// how far along the ray. Both faces of a triangle count, since some models are open shells.
    /// A placement whose box the ray misses, or meets beyond a nearer hit, is not tested further.
    pub(super) fn pick(&self, origin: Vec3, direction: Vec3) -> Option<(u64, f64)> {
        let center = self.center?;
        let mut best: Option<(u64, f64)> = None;
        for group in self.groups.values().filter(|group| !group.local_bounds.is_empty()) {
            for &placement in &group.placements {
                let transform = pose(placement, self.thickness, center);
                let mut placed = Bounds::EMPTY;
                for corner in corners(&group.local_bounds) {
                    placed.add(transform(corner));
                }
                let Some((near, _)) = super::pick::ray_box(origin, direction, &placed) else { continue };
                if best.is_some_and(|(_, distance)| near > distance) {
                    continue;
                }
                for (triangle, _) in group.local.iter() {
                    if let Some(distance) = super::pick::ray_triangle(origin, direction, triangle.map(&transform))
                        && best.is_none_or(|(_, nearest)| distance < nearest)
                    {
                        best = Some((placement.footprint, distance));
                    }
                }
            }
        }
        best
    }
}

/// The eight corners of a non-empty box.
pub(super) fn corners(bounds: &Bounds) -> [Vec3; 8] {
    let Bounds { min, max } = *bounds;
    std::array::from_fn(|i| {
        Vec3::new(if i & 1 == 0 { min.x } else { max.x }, if i & 2 == 0 { min.y } else { max.y }, if i & 4 == 0 { min.z } else { max.z })
    })
}

/// The reader has applied the source frame. Apply T · Rz · side · alignment
/// in board/1 millimetres, then recenter exactly as for the substrate.
pub(super) fn pose(p: ModelPlacement, thickness: i64, center: Vec3) -> impl Fn(Vec3) -> Vec3 {
    let mut alignment = crate::model_frame::alignment_transform(p.alignment);
    if p.kicad_rotation {
        // KiCad's Rz(-z) · Ry(-y) · Rx(-x) is the transpose of the native
        // Rx(x) · Ry(y) · Rz(z). The offset stays in the footprint frame.
        let axes = alignment.axes;
        alignment.axes = std::array::from_fn(|i| std::array::from_fn(|j| axes[j][i]));
    }
    // Back-side KiCad models turn about X. The native assembly turns about Y,
    // so a half-turn about Z reconciles the frames, including the model offset.
    let rotation = if p.kicad_rotation && p.bottom { (p.rotation % 360 + 180) % 360 } else { p.rotation };
    let transform = pcbcraft_board_solid::assembly::component_pose(p.position, rotation, p.bottom, thickness, &alignment);
    let [x, y, z] = transform.axes.map(|[x, y, z]| Vec3::new(x, y, z));
    let [tx, ty, tz] = transform.translation_nm.map(|v| v as f64 * 1e-6);
    let origin = Vec3::new(tx, ty, tz) - center;
    let [sx, sy, sz] = p.scale_ppm.map_or([1.; 3], |s| [s.x, s.y, s.z].map(|v| f64::from(v) * 1e-6));
    move |v| origin + x * (v.x * sx) + y * (v.y * sy) + z * (v.z * sz)
}

/// Native alignment is Rx · Ry · Rz, before the side turn and footprint rotation.
/// Check the scene-space origin and three unequal edge vectors to within one nanometre.
#[test]
fn native_component_axes_follow_both_board_faces() {
    use pcbcraft_engine::library::parts::{Alignment, PointNm, RotationMdeg};
    let project = crate::example_projects::find("dual-led").unwrap().decode().unwrap();
    let mut placement = project.placed_models()[0].placements[0];
    placement.position.x_nm = 10_000_000;
    placement.position.y_nm = 8_000_000;
    placement.kicad_rotation = false;
    placement.scale_ppm = None;
    placement.alignment = Some(Alignment {
        offset: Some(PointNm { x_nm: 1_000_000, y_nm: 2_000_000, z_nm: 3_000_000 }),
        rotation_mdeg: Some(RotationMdeg { x: 90_000, y: 0, z: 90_000 }),
    });
    let center = Vec3::new(25., -15., -0.8);
    for (bottom, rotation, origin, sign) in [(false, 90, Vec3::new(-17., 8., 3.8), 1.), (true, 270, Vec3::new(-13., 8., -3.8), -1.)] {
        placement.bottom = bottom;
        placement.rotation = rotation;
        let transform = pose(placement, 1_600_000, center);
        let check = |point: Vec3, expected: Vec3| {
            let delta: Vec3 = transform(point) - expected;
            assert!(delta.dot(delta) < 1e-12, "{bottom:?}: {delta:?}");
        };
        check(Vec3::ZERO, origin);
        check(Vec3::X * 4., origin + Vec3::Z * (4. * sign));
        check(Vec3::Y * 2., origin - Vec3::Y * 2.);
        check(Vec3::Z, origin + Vec3::X * sign);
    }
}

/// A record that is assigned to some packages and the default of others keeps both placements.
#[test]
fn a_model_used_twice_keeps_all_its_placements() {
    let project = crate::example_projects::find("dual-led").unwrap().decode().unwrap();
    let models = project.placed_models();
    let (model, count) = (&models[0], models[0].placements.len());
    let mut bodies = Bodies::default();
    for _ in 0..2 {
        bodies.place(model, Arc::default(), count);
    }
    assert_eq!(bodies.groups.len(), 1);
    assert_eq!(bodies.groups[&model.group_key()].placements.len(), 2 * count);
}

/// The documented example: a body drawn lying along model +X stands up (its +X pointing away
/// from the board) with `rotation_mdeg.y = 90000` on an imported body and `270000` on a native
/// binding, and a turn about X tips model +Y onto the board normal in each convention.
#[test]
fn model_rotation_about_x_and_y_stands_bodies_up_in_both_conventions() {
    use pcbcraft_engine::library::parts::{Alignment, RotationMdeg};
    let project = crate::example_projects::find("dual-led").unwrap().decode().unwrap();
    let mut placement = project.placed_models()[0].placements[0];
    placement.rotation = 0;
    placement.bottom = false;
    placement.scale_ppm = None;
    let zero = Vec3::new(0., 0., 0.);
    for (kicad_rotation, rotation, model_axis, board_axis) in [
        (true, RotationMdeg { x: 0, y: 90_000, z: 0 }, Vec3::X, Vec3::Z),
        (false, RotationMdeg { x: 0, y: 270_000, z: 0 }, Vec3::X, Vec3::Z),
        (true, RotationMdeg { x: 270_000, y: 0, z: 0 }, Vec3::Y, Vec3::Z),
        (false, RotationMdeg { x: 90_000, y: 0, z: 0 }, Vec3::Y, Vec3::Z),
    ] {
        placement.kicad_rotation = kicad_rotation;
        placement.alignment = Some(Alignment { offset: None, rotation_mdeg: Some(rotation) });
        let transform = pose(placement, 1_600_000, zero);
        let delta: Vec3 = transform(model_axis) - transform(zero) - board_axis;
        assert!(delta.dot(delta) < 1e-12, "imported={kicad_rotation} {rotation:?}: {delta:?}");
    }
}

/// Exercise the desktop STEP reader and board placement path after the source disappears.
#[test]
fn kicad_import_builds_component_surfaces_offline() {
    use pcbcraft_storage::kicad::{ModelOptions, import_with_models};
    let source = tempfile::tempdir().unwrap();
    let path = source.path().join("Board.kicad_pcb");
    std::fs::write(source.path().join("body.step"), include_bytes!("../../../geometry/tests/fixtures/step/box.step")).unwrap();
    std::fs::write(
        &path,
        r#"(kicad_pcb (version 20260206)
        (footprint "Demo:Body" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "H1")
          (pad "1" smd circle (at 0 0) (size 0.4 0.4) (layers "F.Cu"))
          (model "body.step" (rotate (xyz -90 0 0)))))"#,
    )
    .unwrap();
    let project = import_with_models(&path, None, None, Some(&ModelOptions { embed: true, directories: Vec::new() })).unwrap().project;
    let linked = import_with_models(&path, None, None, None).unwrap().project;
    source.close().unwrap();
    let mut placement = project.placed_models()[0].placements[0];
    let zero = Vec3::new(0., 0., 0.);
    let transform = pose(placement, 1_600_000, zero);
    let up = transform(Vec3::new(0., 1., 0.)) - transform(zero);
    assert!((up.z - 1.).abs() < 1e-9);
    // A compound rotation distinguishes reversing the signs from reversing the order as well.
    placement.alignment.as_mut().unwrap().rotation_mdeg = Some(pcbcraft_engine::library::parts::RotationMdeg { x: 20_000, y: 30_000, z: 40_000 });
    let transform = pose(placement, 1_600_000, zero);
    let axis = transform(Vec3::new(1., 0., 0.)) - transform(zero);
    assert!((axis.x - 0.663413948).abs() < 1e-8 && (axis.y + 0.556670399).abs() < 1e-8 && (axis.z - 0.5).abs() < 1e-8);
    let stock = BoardMesh { positions_nm: vec![[0; 3], [20_000_000, 20_000_000, 1_600_000]], triangles: Vec::new() };
    let bodies = Bodies::build(&project, Some(&Catalog::default()), &stock, 1_600_000, None, None, |_| {});
    assert_eq!(bodies.skipped, 0);
    let mut cuts = Vec::new();
    bodies
        .visit_meshes::<()>(|mesh| {
            use pcbcraft_board_solid::section::{Axis, Keep, Plane, segments};
            let min = mesh.positions_nm.iter().map(|p| p[0]).min().unwrap();
            let max = mesh.positions_nm.iter().map(|p| p[0]).max().unwrap();
            let plane = Plane::new(Axis::X, min.midpoint(max), 0., Keep::Positive).unwrap();
            cuts.push(segments(mesh, &plane));
            Ok(())
        })
        .unwrap();
    assert_eq!(cuts.len(), 1);
    assert!(!cuts[0].is_empty());
    let thumbnail = Bodies::build(&project, None, &stock, 1_600_000, None, None, |_| {});
    assert_eq!(thumbnail.groups.len(), 1);
    let external = Bodies::build(&linked, Some(&Catalog::default()), &stock, 1_600_000, None, None, |_| {});
    assert_eq!(external.groups.len(), 1);
    assert!(Bodies::build(&linked, None, &stock, 1_600_000, None, None, |_| {}).groups.is_empty());
    let mut triangles = 0;
    bodies.visit(|_, _, _| triangles += 1);
    assert!(triangles >= 12);
}

#[test]
fn kicad_back_connector_pins_follow_the_drill_row() {
    use pcbcraft_storage::kicad::{ModelOptions, import_with_models};
    let source = tempfile::tempdir().unwrap();
    let path = source.path().join("Connector.kicad_pcb");
    std::fs::write(source.path().join("body.step"), include_bytes!("../../../geometry/tests/fixtures/step/box.step")).unwrap();
    std::fs::write(
        &path,
        r#"(kicad_pcb (version 20260206)
        (footprint "Demo:Connector" (layer "B.Cu") (at 10 20 -90) (attr board_only) (property "Reference" "J1")
          (pad "1" thru_hole circle (at 0 0 270) (size 1.7 1.7) (drill 1) (layers "*.Cu" "*.Mask"))
          (pad "2" thru_hole circle (at 2.5 0 270) (size 1.7 1.7) (drill 1) (layers "*.Cu" "*.Mask"))
          (model "body.step" (offset (xyz 0.5 0 0)))))"#,
    )
    .unwrap();
    let project = import_with_models(&path, None, None, Some(&ModelOptions { embed: true, directories: Vec::new() })).unwrap().project;
    let placement = project.placed_models()[0].placements[0];
    let transform = pose(placement, 1_600_000, Vec3::new(0., 0., 0.));
    for x in [0., 2.5] {
        let pin = transform(Vec3::new(x - 0.5, 0., 0.));
        assert!((pin.x - 10.).abs() < 1e-8 && (pin.y + 20. + x).abs() < 1e-8 && (pin.z + 1.6).abs() < 1e-8, "{pin:?}");
    }
    let body = transform(Vec3::new(-0.5, 1., 1.));
    assert!((body.x - 9.).abs() < 1e-8 && (body.z + 2.6).abs() < 1e-8);
}

/// The look-ahead starts as many models as the import limit allows, keeps placement order and
/// hands back what it started so nothing is left running.
#[test]
fn look_ahead_starts_models_up_to_the_import_limit_in_placement_order() {
    use std::cell::Cell;
    let run = |imports: Option<u32>| {
        let pulled = Cell::new(0);
        let mut ahead = Ahead::new((0..12).inspect(|_| pulled.set(pulled.get() + 1)), imports);
        let mut order = Vec::new();
        let mut in_flight = Vec::new();
        for _ in 0..3 {
            order.extend(ahead.next());
            ahead.fill();
            in_flight.push(pulled.get() - order.len() + 1);
        }
        order.extend(ahead.started());
        (in_flight, order, pulled.get())
    };
    // Two unless told otherwise: the awaited model and the next one, as before.
    for imports in [None, Some(0), Some(2)] {
        assert_eq!(run(imports), (vec![2, 2, 2], vec![0, 1, 2, 3], 4), "{imports:?}");
    }
    assert_eq!(run(Some(1)), (vec![1, 1, 1], vec![0, 1, 2], 3));
    assert_eq!(run(Some(4)), (vec![4, 4, 4], vec![0, 1, 2, 3, 4, 5], 6));
    assert_eq!(run(Some(8)), (vec![8, 8, 8], (0..10).collect(), 10));
    assert_eq!(run(Some(99)).0, vec![8, 8, 8]);
    // The look-ahead stops at the last model.
    let mut short = Ahead::new(0..3, Some(8));
    assert_eq!(short.next(), Some(0));
    short.fill();
    assert_eq!(short.started(), [1, 2]);
}
