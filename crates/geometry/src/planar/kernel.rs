//! Kernel call recipes adapted from `solidcore-ops/src/prism.rs` at the workspace pin
//! (Apache-2.0, solidcore contributors). No clipping or offset algorithm is reimplemented.
//! Each call owns its kernel, avoiding the ops process-global session and fix configuration.
//! Unlike the pinned ops reader, the adapter handles a proved faceless result as empty
//! before calling the public face query, which deliberately refuses empty lists.

use solidcore::{
    Brep, Result, SolidError,
    boolean::api_brep::{Boolean2dOutcome, boolean_2d},
    kernel::{Kernel, KernelOptions, Tolerances},
    primitive::{api_trim_ops::create_planar_faces, primitive_creation::Boolean2d},
    prism::{profile, sheet},
    topology::{brep, face, loopuse, vertex, vertexuse},
};
use solidcore_record::{Loop2, Plane, Region2, Seg2, Vec2};

use super::{Operation, Regions, TOLERANCE_MM};
use std::sync::Mutex;

/// One immutable prepared operand. Copying may populate kernel geometry memos, so concurrent
/// readers serialize only the independent-body copy, never the Boolean or meshing work.
pub(super) enum Prepared {
    /// Prepared by the same recipe a decoded worker profile will use.
    Profile(Mutex<Brep>),
    /// Original kernel output retained for ordinary fill and meshing. The checked profile may
    /// have lost edge tolerances or point loops, so its memo is independent and allocated only
    /// if a profile-basis kernel fallback needs it.
    Readback { body: Mutex<Brep>, profile: std::sync::OnceLock<Box<ProfilePreparation>> },
}

type ProfilePreparation = crate::Result<Option<Mutex<Brep>>>;

impl Prepared {
    /// Return the preferred operand for legacy operations, without preparing another body.
    fn native_body(&self) -> &Mutex<Brep> {
        match self {
            Self::Profile(body) | Self::Readback { body, .. } => body,
        }
    }

    /// Reuse only a body that was actually built from the checked profile and mode.
    fn profile_body(&self, regions: &Regions) -> crate::Result<Option<&Mutex<Brep>>> {
        match self {
            Self::Profile(body) => Ok(Some(body)),
            Self::Readback { profile, .. } => {
                profile.get_or_init(|| Box::new(prepare_profile(regions))).as_ref().as_ref().map(Option::as_ref).map_err(Clone::clone)
            }
        }
    }
}

/// Build a transport-equivalent operand, keeping the enclosed-loop recipe when it applies.
fn prepare_profile(regions: &Regions) -> ProfilePreparation {
    let result = if regions.assembled { enclosed_body(&regions.regions).map(Some) } else { operand(&mut context(), &regions.regions) };
    result.map(|body| body.map(Mutex::new)).map_err(super::kernel_error)
}

/// Refuse an operand whose preferred body was interrupted, even if a legacy
/// operation could otherwise be evaluated from its analytic profile alone.
pub(super) fn check_operand_health(regions: &Regions) -> crate::Result<()> {
    if let Some(Ok(Some(prepared))) = regions.prepared.get()
        && prepared.native_body().is_poisoned()
    {
        return Err(interrupted_copy());
    }
    Ok(())
}

/// An unwound copy can leave geometry memos in an unusable state.
fn interrupted_copy() -> crate::GeometryError {
    crate::GeometryError::new(crate::ErrorCode::KernelInternal, "planar operand copy was interrupted")
}

/// Which operand is authoritative when analytic overlay delegates to the kernel.
#[derive(Clone, Copy)]
enum Basis {
    Native,
    Profile,
}

/// Copy an independent body into a fresh operation context. Never reuse a poisoned memo.
/// Checked-profile work can rebuild from immutable contours; native work still refuses because
/// its preferred body may carry topology not recoverable from those contours.
fn copy_operand(kernel: &mut Kernel, regions: &Regions, basis: Basis) -> crate::Result<Option<Brep>> {
    if regions.is_empty() {
        return Ok(None);
    }
    let prepared =
        regions.prepared.get_or_init(|| prepare_profile(regions).map(|body| body.map(Prepared::Profile))).as_ref().map_err(Clone::clone)?;
    let Some(prepared) = prepared else { return Ok(None) };
    let body = match basis {
        Basis::Native => prepared.native_body(),
        Basis::Profile => {
            let Some(body) = prepared.profile_body(regions)? else { return Ok(None) };
            body
        }
    };
    match body.lock() {
        Ok(body) => brep::p3::brep_copy(kernel, &body).map(Some).map_err(super::kernel_error),
        Err(poisoned) => {
            // Don't hold the abandoned memo lock while preparing an independent copy.
            drop(poisoned);
            if matches!(basis, Basis::Native) {
                return Err(interrupted_copy());
            }
            let Some(rebuilt) = prepare_profile(regions)? else { return Ok(None) };
            let rebuilt = rebuilt.into_inner().map_err(|_| interrupted_copy())?;
            brep::p3::brep_copy(kernel, &rebuilt).map(Some).map_err(super::kernel_error)
        }
    }
}

/// PCB model units are millimetres, so configure the B-rep/intersection defaults as well as
/// the profile reader. Passing a loop tolerance alone leaves the default 10 nm body tolerance.
pub(super) fn context() -> Kernel {
    Kernel::new(&KernelOptions {
        tolerances: Tolerances {
            zone_tol_3d: TOLERANCE_MM,
            xsect_tol_3d: 2. * TOLERANCE_MM,
            approx_tol_3d: TOLERANCE_MM / 2.,
            ..Tolerances::default()
        },
        ..KernelOptions::default()
    })
}

/// Clip material using a fresh kernel and propagate every error before returning any result.
pub(super) fn boolean(a: &Regions, b: &Regions, operation: Operation) -> crate::Result<Regions> {
    boolean_with(a, b, operation, Basis::Native)
}

/// The checked record and its enclosed-loop mode determine the operand across realms.
pub(super) fn profile_boolean(a: &Regions, b: &Regions, operation: Operation) -> crate::Result<Regions> {
    boolean_with(a, b, operation, Basis::Profile)
}

/// Copy both immutable sources before evaluating the same operation. Only the native path
/// retains its raw result body; chained profile operations prepare their checked output once.
fn boolean_with(a: &Regions, b: &Regions, operation: Operation, basis: Basis) -> crate::Result<Regions> {
    if a.is_empty() || b.is_empty() {
        return super::checked(match operation {
            Operation::Union => a.regions.iter().chain(&b.regions).cloned().collect(),
            Operation::Difference => a.regions.clone(),
            Operation::Intersection => Vec::new(),
        });
    }
    let mut kernel = context();
    let Some(a) = copy_operand(&mut kernel, a, basis)? else {
        return Err(super::kernel_error(refused("nonempty operand has no material")));
    };
    let Some(b) = copy_operand(&mut kernel, b, basis)? else {
        return Err(super::kernel_error(refused("nonempty operand has no material")));
    };
    let operation = match operation {
        Operation::Union => Boolean2d::Union,
        Operation::Difference => Boolean2d::Difference,
        Operation::Intersection => Boolean2d::Intersection,
    };
    let body = combine(&mut kernel, a, b, operation).map_err(super::kernel_error)?;
    match basis {
        Basis::Native => finish(&kernel, body),
        Basis::Profile => checked_readback(&kernel, &body),
    }
}

/// Read and validate the analytic output independently of whether its raw body is retained.
fn checked_readback(kernel: &Kernel, body: &Brep) -> crate::Result<Regions> {
    super::checked(read(kernel, body).map_err(super::kernel_error)?)
}

/// Validate analytic output before retaining its already constructed operand. The body belongs
/// only to this new value. Cache the original body, including when readback used a scratch
/// copy, so subsequent operations can copy the existing topology.
pub(super) fn finish(kernel: &Kernel, body: Brep) -> crate::Result<Regions> {
    let regions = checked_readback(kernel, &body)?;
    let _ = regions.prepared.set(Ok(Some(Prepared::Readback { body: Mutex::new(body), profile: std::sync::OnceLock::new() })));
    Ok(regions)
}

/// Read analytic loops, accepting empty material only after the topology walk proves it has
/// no faces. If signed area and turning cannot classify a loop, retry on a scratch copy
/// after removing isolated vertex loops. Other errors propagate directly.
pub(super) fn read(kernel: &Kernel, body: &Brep) -> Result<Vec<Region2>> {
    if solidcore::topology::brep::p1::faces(body, None)?.is_empty() {
        return Ok(Vec::new());
    }
    let frame = solidcore_convert::plane(&Plane::XY);
    let sheet = match sheet::sheet_regions(kernel, body, &frame, TOLERANCE_MM) {
        Err(
            error @ SolidError::Unsupported { operation: "prism::sheet::sheet_regions", reason: "a loop whose turning its area does not decide" },
        ) => read_without_isolated_vertex_loops(body)?.ok_or(error)?,
        result => result?,
    };
    let mut regions: Vec<Region2> = sheet.regions.iter().map(solidcore_convert::record_region2).collect();
    // SolidCore resolves some crossings within its fixed internal zone tolerance (1e-5 mm, not
    // the configured one): a crossing 2 nm from an arc's end joins that end vertex while the
    // arc keeps its full sweep, and the edge records the tolerance it is held to. Read back
    // without that tolerance, such a loop is open by up to twice the largest edge tolerance.
    // The body is queried only when a loop is open: the result is cached as a later operand,
    // and a closed read must leave it exactly as the Boolean produced it.
    if !regions.iter().flat_map(Region2::loops).any(has_gap) {
        return Ok(regions);
    }
    let mut within = 0f64;
    for edge in solidcore::topology::brep::p1::edges(body, None)? {
        within = within.max(solidcore::topology::edge::tolerance(body, edge)?);
    }
    for region in &mut regions {
        close(&mut region.outer, 2. * within);
        region.holes.iter_mut().for_each(|hole| close(hole, 2. * within));
    }
    Ok(regions)
}

/// The pinned reader sends single-vertex loops through its signed-area classifier.
/// They enclose no material. Retry on an independent body after removing only
/// isolated point loops from faces with an edge boundary.
fn read_without_isolated_vertex_loops(body: &Brep) -> Result<Option<sheet::SheetRegions>> {
    let mut kernel = context();
    let mut copy = brep::p3::brep_copy(&mut kernel, body)?;
    let mut removable = Vec::new();
    for id in brep::p1::faces(&copy, None)? {
        let loops = face::loops(&copy, id, false, None)?;
        let Some((&outer, inner)) = loops.split_first() else { return Ok(None) };
        if !loopuse::is_edge_loopuse(&copy, loopuse::loop_loopuses(&copy, outer)?.0)? {
            return Ok(None);
        }
        for &inner in inner {
            let (primary, mate) = loopuse::loop_loopuses(&copy, inner)?;
            if !loopuse::is_vertex_loopuse(&copy, primary)? {
                continue;
            }
            let Some(mate) = mate else { return Ok(None) };
            let point = loopuse::vertices(&copy, primary, None)?;
            let [Some(vertex)] = point.as_slice() else { return Ok(None) };
            if !loopuse::is_vertex_loopuse(&copy, mate)? || loopuse::vertices(&copy, mate, None)? != point {
                return Ok(None);
            }
            for usage in vertex::vertexuses(&copy, *vertex)? {
                if !vertexuse::is_loop_vertexuse(&copy, usage)? {
                    return Ok(None);
                }
            }
            removable.push((id, inner));
        }
    }
    if removable.is_empty() {
        return Ok(None);
    }
    for (id, inner) in removable {
        face::delete_inner_loop_with_kernel_callbacks(&mut kernel, &mut copy, id, inner)?;
    }
    let frame = solidcore_convert::plane(&Plane::XY);
    sheet::sheet_regions(&kernel, &copy, &frame, TOLERANCE_MM).map(Some)
}

/// Close each junction gap the kernel holds within edge tolerance by trimming the segment left
/// untrimmed: the computed crossing lies on both curves, the stale end on only one, so the end
/// whose curve passes closer to the other's point moves. No connector is added; the kernel
/// would merge its ends within its zone tolerance when the profile is read back as an operand.
/// Larger gaps stay open for `checked` to refuse.
fn close(lp: &mut Loop2, within: f64) {
    let n = lp.segs.len();
    for i in 0..n {
        let j = (i + 1) % n;
        if i == j {
            continue;
        }
        let (Some((_, end)), Some((start, _))) = (ends(&lp.segs[i]), ends(&lp.segs[j])) else { continue };
        let gap = (start.x - end.x).hypot(start.y - end.y);
        if gap <= TOLERANCE_MM || gap > within {
            continue;
        }
        if off_curve(&lp.segs[i], start) <= off_curve(&lp.segs[j], end) {
            lp.segs[i] = moved(lp.segs[i], start, false);
        } else {
            lp.segs[j] = moved(lp.segs[j], end, true);
        }
    }
}

/// Whether any junction between consecutive lines/arcs is open by more than the read tolerance.
fn has_gap(lp: &Loop2) -> bool {
    let n = lp.segs.len();
    (0..n).filter(|&i| (i + 1) % n != i).any(|i| match (ends(&lp.segs[i]), ends(&lp.segs[(i + 1) % n])) {
        (Some((_, end)), Some((start, _))) => (start.x - end.x).hypot(start.y - end.y) > TOLERANCE_MM,
        _ => false,
    })
}

/// Start and end points of a line or arc; `None` for other curves, whose gaps stay open.
fn ends(seg: &Seg2) -> Option<(Vec2, Vec2)> {
    match *seg {
        Seg2::Line { a, b } => Some((a, b)),
        Seg2::Arc { center, radius, start, sweep } => {
            let at = |angle: f64| Vec2::new(center.x + radius * angle.cos(), center.y + radius * angle.sin());
            Some((at(start), at(start + sweep)))
        }
        _ => None,
    }
}

/// Distance from `p` to the segment's supporting line or circle.
fn off_curve(seg: &Seg2, p: Vec2) -> f64 {
    match *seg {
        Seg2::Line { a, b } => ((b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x)).abs() / (b.x - a.x).hypot(b.y - a.y),
        Seg2::Arc { center, radius, .. } => ((p.x - center.x).hypot(p.y - center.y) - radius).abs(),
        _ => f64::INFINITY,
    }
}

/// Move the segment's start (or end) to `p`; an arc keeps its circle and turns to `p`'s angle.
fn moved(seg: Seg2, p: Vec2, at_start: bool) -> Seg2 {
    let wrap = |d: f64| d - std::f64::consts::TAU * (d / std::f64::consts::TAU).round();
    match seg {
        Seg2::Line { a, b } => {
            if at_start {
                Seg2::Line { a: p, b }
            } else {
                Seg2::Line { a, b: p }
            }
        }
        Seg2::Arc { center, radius, start, sweep } => {
            let angle = (p.y - center.y).atan2(p.x - center.x);
            if at_start {
                let delta = wrap(angle - start);
                Seg2::Arc { center, radius, start: start + delta, sweep: sweep - delta }
            } else {
                Seg2::Arc { center, radius, start, sweep: sweep + wrap(angle - (start + sweep)) }
            }
        }
        other => other,
    }
}

/// Convert each completed offset region once, then combine its owned sheet in balanced
/// rounds. Previously a left fold rebuilt every earlier region on every added island.
pub(super) fn union(kernel: &mut Kernel, regions: &[Region2]) -> crate::Result<Regions> {
    match operand(kernel, regions).map_err(super::kernel_error)? {
        Some(body) => finish(kernel, body),
        None => Ok(Regions::default()),
    }
}

/// Consume two complete temporary sheets and retain only a successfully assigned result.
fn combine(kernel: &mut Kernel, a: Brep, b: Brep, operation: Boolean2d) -> Result<Brep> {
    match boolean_2d(kernel, a, b, operation)? {
        Boolean2dOutcome::Result(body) => Ok(body),
        Boolean2dOutcome::Unassigned { .. } => Err(refused("Boolean did not assign a result")),
    }
}

/// Unite sheets in balanced rounds, avoiding a left fold over progressively larger operands.
fn unite(kernel: &mut Kernel, mut sheets: Vec<Brep>) -> Result<Option<Brep>> {
    while sheets.len() > 1 {
        let mut next = Vec::new();
        let mut iter = sheets.into_iter();
        while let Some(a) = iter.next() {
            match iter.next() {
                Some(b) => next.push(combine(kernel, a, b, Boolean2d::Union)?),
                None => next.push(a),
            }
        }
        sheets = next;
    }
    Ok(sheets.pop())
}

/// Build faces from explicitly oriented loops after the adapter has proved that all
/// holes are inside the outer contour and separated. The kernel receives the grouping
/// directly and need not union the holes or rediscover containment.
pub(super) fn prepare_enclosed(regions: &[Region2]) -> Result<Prepared> {
    enclosed_body(regions).map(|body| Prepared::Profile(Mutex::new(body)))
}

/// Create the same oriented faces for eager enclosure and lazy profile preparation.
fn enclosed_body(regions: &[Region2]) -> Result<Brep> {
    use solidcore::{
        error::EntityRef,
        geom::{tol::USE_DEFAULT, vector3d::Vec3},
        nurbs::b_spline_surface_n_lib::p2::OrientType,
        surface::{plane::Plane as KernelPlane, surface::Surface},
        topology::{
            brep::{
                p2::ArenaNotifyState,
                p3::new_brep,
                p7::{FaceCurvesInput, make_face_with_curves},
            },
            loopuse::notify_ref,
        },
    };

    let mut kernel = context();
    let mut body = new_brep(&mut kernel, USE_DEFAULT, USE_DEFAULT)?;
    let frame = solidcore_convert::plane(&Plane::XY);
    for region in regions {
        let profile = solidcore_convert::region2(region);
        let loops = sheet::region_loops(&profile, TOLERANCE_MM)?;
        if loops.material.len() != 1 || loops.holes.len() != region.holes.len() {
            return Err(refused("enclosed loops must be simple"));
        }
        let loops = loops.material.into_iter().chain(loops.holes.into_iter().map(|hole| hole.reversed()));
        let mut input = FaceCurvesInput::default();
        let mut curves = Vec::new();
        for lp in loops {
            input.loops.push(lp.segs.len());
            for segment in &lp.segs {
                curves.push(Some(profile::curve_on_frame(&kernel, &frame, 0., segment)?));
            }
        }
        input.orientations = vec![OrientType::Same; curves.len()];
        input.curves_3d = Some(curves);
        let surface = Surface::from(KernelPlane::from_normal(Vec3::ZERO, Vec3::Z));
        let domain = surface.natural_uv_domain_with_nurb(&kernel)?;
        let mut notify = ArenaNotifyState::new(&body);
        let unbounded = body.infinite_region();
        let made = make_face_with_curves(
            &mut kernel,
            &mut body,
            unbounded,
            input,
            surface,
            &domain,
            OrientType::Same,
            None,
            &|face| notify_ref(EntityRef::Face(face)),
            &mut notify.env(None),
        )?;
        if made.face.is_none() {
            return Err(refused("enclosed loops did not make a planar face"));
        }
    }
    Ok(body)
}

/// Build one sheet per simple loop using the kernel's profile conversion and face constructor.
fn faces(kernel: &mut Kernel, loops: &[profile::Loop2]) -> Result<Vec<Brep>> {
    let frame = solidcore_convert::plane(&Plane::XY);
    loops
        .iter()
        .map(|lp| {
            let curves = lp.segs.iter().map(|seg| profile::curve_on_frame(kernel, &frame, 0., seg)).collect::<Result<Vec<_>>>()?;
            create_planar_faces(kernel, &curves)
        })
        .collect()
}

/// Make each region's material minus its own holes before uniting regions. This preserves a
/// separate island inside another region's hole instead of subtracting the hole from both.
fn operand(kernel: &mut Kernel, regions: &[Region2]) -> Result<Option<Brep>> {
    let mut sheets = Vec::new();
    for region in regions {
        let region = solidcore_convert::region2(region);
        let loops = sheet::region_loops(&region, TOLERANCE_MM)?;
        let material = faces(kernel, &loops.material)?;
        let Some(material) = unite(kernel, material)? else {
            return Err(refused("region has no material"));
        };
        let holes = faces(kernel, &loops.holes)?;
        sheets.push(match unite(kernel, holes)? {
            Some(holes) => combine(kernel, material, holes, Boolean2d::Difference)?,
            None => material,
        });
    }
    unite(kernel, sheets)
}

/// Produce complete display triangles from the same analytic region sheet. The mesher's
/// refusal/cap reports are checked before handing a mesh to the canvas.
pub(super) fn display_mesh(regions: &Regions, chord_nm: i64) -> crate::Result<super::DisplayMesh> {
    let mut kernel = context();
    let Some(mut body) = copy_operand(&mut kernel, regions, Basis::Native)? else {
        return Ok(super::DisplayMesh::default());
    };
    let fail = |e: String| crate::GeometryError::new(crate::ErrorCode::OperationFailed, e);
    let (record, _) = solidcore_convert::brep::to_record(&mut kernel, &mut body).map_err(|e| fail(e.to_string()))?;
    let (plan, stats) =
        solidcore_tess::plan(&record, &solidcore_tess::MeshTolerance::display(chord_nm as f64 / 1e6), 1.).map_err(|e| fail(e.to_string()))?;
    if !stats.unmeshed.is_empty() || !stats.lenient.is_empty() || !stats.over_tolerance.is_empty() || !stats.edges_capped.is_empty() {
        return Err(fail("SolidCore could not produce a complete planar display mesh at the requested tolerance".into()));
    }
    let (mesh, refused) = plan.evaluate();
    if !refused.is_empty() {
        return Err(fail("SolidCore refused planar display evaluation".into()));
    }
    Ok(super::DisplayMesh { vertices_nm: mesh.positions.into_iter().map(|p| [p.x * 1e6, p.y * 1e6]).collect(), triangles: mesh.triangles })
}

/// An unsupported topology construction is explicit instead of an inferred empty region.
fn refused(reason: &'static str) -> SolidError {
    SolidError::Unsupported { operation: "pcbcraft::planar", reason }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    /// Point loops may share an isolated vertex but cannot change a face's material.
    #[test]
    fn readback_ignores_only_isolated_inner_vertex_loops() {
        use solidcore_record::brep::{Loop, Vertex};

        let mut kernel = context();
        let square = Loop2::polygon(&[Vec2::new(0., 0.), Vec2::new(2., 0.), Vec2::new(2., 2.), Vec2::new(0., 2.)]);
        let frame = solidcore_convert::plane(&Plane::XY);
        let curves = solidcore_convert::loop2(&square)
            .segs
            .iter()
            .map(|segment| profile::curve_on_frame(&kernel, &frame, 0., segment))
            .collect::<Result<Vec<_>>>()
            .unwrap();
        let mut square_body = create_planar_faces(&mut kernel, &curves).unwrap();
        let expected = read(&kernel, &square_body).unwrap();
        let (mut record, _) = solidcore_convert::brep::to_record(&mut kernel, &mut square_body).unwrap();
        let vertex = u32::try_from(record.vertices.len()).unwrap();
        record.vertices.push(Vertex { point: [1., 1., 0.], tolerance: record.tolerance });
        record.faces[0].loops.extend([Loop::Vertex { vertex }, Loop::Vertex { vertex }]);
        let (body, _) = solidcore_convert::brep::to_kernel(&mut kernel, &record, true).unwrap();

        assert_eq!(read(&kernel, &body).unwrap(), expected);
        let faces = brep::p1::faces(&body, None).unwrap();
        assert_eq!(face::loops(&body, faces[0], false, None).unwrap().len(), 3);
    }

    /// A cold profile and an eagerly assembled face each share one body between the two
    /// bases, even across clones and subsequent fallback calls.
    #[test]
    fn profile_preparation_is_shared_when_both_bases_build_the_same_body() {
        let stock = Regions::polygon(&[[0, 0], [3_000_000, 0], [3_000_000, 3_000_000], [0, 3_000_000]]).unwrap();
        let hole = Regions::circle([1_500_000, 1_500_000], 500_000).unwrap();
        let assembled = stock.subtract_enclosed(&[hole.clone()]).unwrap().unwrap();
        let mut bytes = Vec::new();
        assembled.write_exact_worker(&mut bytes).unwrap();
        let decoded = Regions::from_exact_worker_bytes(&bytes).unwrap();
        let canonical = |input: &Regions| {
            let Prepared::Profile(body) = input.prepared.get().unwrap().as_ref().unwrap().as_ref().unwrap() else {
                panic!("expected a shared profile body");
            };
            std::ptr::from_ref(body)
        };
        let eager = canonical(&assembled);
        for _ in 0..2 {
            let warm = profile_boolean(&hole, &assembled.clone(), Operation::Difference).unwrap();
            let cold = profile_boolean(&hole, &decoded, Operation::Difference).unwrap();
            assert!(warm.has_same_worker_profile(&cold));
            assert!(warm.prepared.get().is_none());
            assert_eq!(eager, canonical(&assembled));
            let ordinary = canonical(&hole);
            let _ = boolean(&stock, &hole.clone(), Operation::Difference).unwrap();
            assert_eq!(ordinary, canonical(&hole));
        }
    }

    /// A poisoned memo originally shared by both bases cannot make checked-profile work
    /// behave differently from a cold operand decoded from the same exact bytes.
    #[test]
    fn poisoned_profile_memo_does_not_poison_checked_profile_fallback() {
        let region = Regions::polygon(&[[0, 0], [1_000_000, 0], [1_000_000, 1_000_000], [0, 1_000_000]]).unwrap();
        let _ = boolean(&region, &region, Operation::Intersection).unwrap();
        let Prepared::Profile(body) = region.prepared.get().unwrap().as_ref().unwrap().as_ref().unwrap() else {
            panic!("expected a shared profile body");
        };
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _guard = body.lock().unwrap();
                panic!("simulated interrupted operand copy");
            }))
            .is_err()
        );
        let mut bytes = Vec::new();
        region.write_exact_worker(&mut bytes).unwrap();
        let cold = Regions::from_exact_worker_bytes(&bytes).unwrap();
        let other = Regions::polygon(&[[500_000, 0], [1_500_000, 0], [1_500_000, 1_000_000], [500_000, 1_000_000]]).unwrap();
        let expected = profile_boolean(&cold, &other, Operation::Difference).unwrap();
        assert!(!expected.is_empty());
        assert_eq!(region.boolean(&other, Operation::Difference).unwrap_err().code(), crate::ErrorCode::KernelInternal);
        let recovered = profile_boolean(&region, &other, Operation::Difference).unwrap();
        assert!(recovered.has_same_worker_profile(&expected));
        assert!(body.is_poisoned(), "native readers must still refuse the interrupted body");
    }

    /// An interrupted copy poisons only its own body. Refuse legacy access, but let the
    /// profile-basis fallback build once and keep independent copies off the raw body.
    #[test]
    fn poisoned_operand_is_refused_without_poisoning_an_independent_source() {
        let region = Regions::polygon(&[[0, 0], [1_000_000, 0], [1_000_000, 1_000_000], [0, 1_000_000]]).unwrap();
        let result = boolean(&region, &region, Operation::Intersection).unwrap();
        let bytes = result.worker_bytes().unwrap();
        let prepared = result.prepared.get().unwrap().as_ref().unwrap().as_ref().unwrap();
        let Prepared::Readback { body, profile } = prepared else { panic!("kernel result must retain its raw body") };
        assert!(profile.get().is_none());
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _guard = body.lock().unwrap();
                panic!("simulated interrupted operand copy");
            }))
            .is_err()
        );
        assert_eq!(result.boolean(&region, Operation::Intersection).unwrap_err().code(), crate::ErrorCode::KernelInternal);
        let independent = Regions::from_worker_bytes(&bytes).unwrap();
        let expected = profile_boolean(&independent, &region, Operation::Intersection).unwrap();
        assert!(!expected.is_empty());
        assert!(profile.get().is_none());
        let first = profile_boolean(&result, &region, Operation::Intersection).unwrap();
        assert!(first.has_same_worker_profile(&expected));
        let memo = std::ptr::from_ref(profile.get().unwrap().as_ref());
        let again = profile_boolean(&result.clone(), &region, Operation::Intersection).unwrap();
        assert!(again.has_same_worker_profile(&expected));
        assert_eq!(memo, std::ptr::from_ref(profile.get().unwrap().as_ref()));
        assert_eq!(result.boolean(&region, Operation::Intersection).unwrap_err().code(), crate::ErrorCode::KernelInternal);
    }
}
