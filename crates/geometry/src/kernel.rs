//! The solidcore implementation of the kernel boundary. Nothing here is public: the crate root
//! converts between these millimetre values and its nanometre types.

use std::collections::{BTreeMap, BTreeSet};

use solidcore_record::step::product::{ItemKind, MAX_ASSEMBLY_DEPTH, MAX_VISITS, ProductStructure};
use solidcore_step::write::product::{ExportBody, ExportError, ExportProduct, Header};

use crate::guard::guard;
use crate::substrate::{BoardMesh, BoardPoint, DepthDrill, Recess, RecessProfile, Region, RoundDrill, SlotDrill};
use crate::{ErrorCode, GeometryError, NM_PER_MM, RefusedItem, Result, StepReadLimits, point_nm};

/// Written into the STEP header as the originating system.
const ORIGINATING_SYSTEM: &str = "PCBcraft";

/// Opaque STEP colors keyed by persistent kernel face identity.
type FaceColors = BTreeMap<solidcore::topology::FaceId, [u8; 4]>;

/// Transformed copies share the original face colors.
pub(crate) struct KernelBody(solidcore_ops::Body, std::sync::Arc<FaceColors>);

/// Resolve direct STEP surface styles by item, preferring rendering over fill.
/// Unsupported colors fall back to the body or the viewer's default material.
fn surface_colors(structure: &ProductStructure) -> BTreeMap<u64, [u8; 4]> {
    use solidcore_record::step::product::Colour;
    structure
        .styles
        .iter()
        .filter_map(|style| {
            let rgb = style.surface.iter().flat_map(|s| [s.rendering.as_ref(), s.fill.as_ref()]).flatten().find_map(|c| match c {
                Colour::Rgb { rgb, .. } | Colour::PreDefined { rgb: Some(rgb), .. } if rgb.iter().all(|v| v.is_finite()) => Some(*rgb),
                _ => None,
            })?;
            let [r, g, b] = rgb.map(|v| (255.0 * v.clamp(0., 1.)).round() as u8);
            Some((style.item, [r, g, b, 255]))
        })
        .collect()
}

/// An axis-aligned block from its least corner and positive sizes, in millimetres.
pub(crate) fn cuboid(origin: [f64; 3], size: [f64; 3]) -> Result<KernelBody> {
    guard("cuboid", || solidcore_ops::make_box(origin, size).map(|b| KernelBody(b, Default::default())).map_err(|e| ops_error("cuboid", e)))
}

/// Extrude the resolved material regions after subtracting the union of the drill and slot
/// profiles in the same XY plane, with overlapping openings joined first (see [`through`]).
/// Keep the circular boundaries analytic until tessellation.
pub(crate) fn substrate(regions: &[Region], drills: BTreeSet<RoundDrill>, slots: &[SlotDrill], thickness_nm: i64) -> Result<KernelBody> {
    use solidcore_record::{Loop2, Region2, Vec2};

    fn xy(BoardPoint([x, y]): BoardPoint) -> Vec2 {
        Vec2 { x: x as f64 / NM_PER_MM as f64, y: y as f64 / NM_PER_MM as f64 }
    }
    /// The kernel's region convention: outer loops counter-clockwise, holes clockwise. Callers
    /// may supply either winding, for example after mirroring Y, so orient each loop exactly.
    fn polygon(points: &[BoardPoint], counter_clockwise: bool) -> Loop2 {
        let twice_area: i128 = points
            .iter()
            .zip(points.iter().cycle().skip(1))
            .map(|(BoardPoint([ax, ay]), BoardPoint([bx, by]))| i128::from(*ax) * i128::from(*by) - i128::from(*bx) * i128::from(*ay))
            .sum();
        let mut pts: Vec<_> = points.iter().copied().map(xy).collect();
        if (twice_area > 0) != counter_clockwise {
            pts.reverse();
        }
        Loop2::polygon(&pts)
    }
    guard("build board substrate", || {
        let regions: Vec<_> =
            regions.iter().map(|r| Region2 { outer: polygon(&r.outer, true), holes: r.holes.iter().map(|h| polygon(h, false)).collect() }).collect();
        let slots: BTreeSet<_> = slots.iter().copied().collect();
        let openings =
            drills.into_iter().map(through::Through::round).chain(slots.into_iter().map(through::Through::slot)).collect::<Result<Vec<_>>>()?;
        through::cut(&regions, &openings, thickness_nm).map(|b| KernelBody(b, Default::default()))
    })
}

/// Extrude planar material between two heights in millimetres, keeping its curves analytic.
pub(crate) fn extrude(regions: &crate::planar::Regions, bottom: f64, top: f64) -> Result<KernelBody> {
    use solidcore_ops::prism;
    use solidcore_record::Plane;

    let profiles = regions.clone().into_profiles();
    guard("extrude planar material", || {
        prism::extrude_planar_regions(&Plane::XY, &profiles, bottom, top)
            .map(|b| KernelBody(b, Default::default()))
            .map_err(|e| ops_error("extrude planar material", e))
    })
}

/// Subtract each secondary tool from the drilled substrate. The tool crosses the stock face
/// and overlaps the round pilot, so the subtraction does not depend on coincident cap surfaces.
pub(crate) fn cut_recesses(body: KernelBody, recesses: &[Recess], thickness_nm: i64) -> Result<KernelBody> {
    use solidcore_ops::{BooleanOp, boolean::boolean, make_cone, make_cylinder};

    let mm = |nm: i64| nm as f64 / NM_PER_MM as f64;
    let thickness = mm(thickness_nm);
    guard("cut board recesses", || {
        let mut body = body.0;
        for recess in recesses {
            let [x, y] = recess.pilot.center.0.map(mm);
            let mouth_radius = mm(recess.diameter_nm) / 2.0;
            let pilot_radius = mm(recess.pilot.diameter_nm) / 2.0;
            // One percent of the mouth radius supplies overlap outside the stock.
            let overrun = mouth_radius * 0.01;
            let tool = match recess.profile {
                RecessProfile::Counterbore { depth_nm } => {
                    let depth = mm(depth_nm);
                    let base = if recess.from_bottom { -overrun } else { thickness - depth };
                    make_cylinder([x, y, base], mouth_radius, depth + overrun)
                }
                RecessProfile::Countersink { included_angle_mdeg } => {
                    let slope = (f64::from(included_angle_mdeg) / 2_000.0).to_radians().tan();
                    // Extend to a cap within the pilot while preserving the exact mouth radius at the board face.
                    let inside_radius = 0.5 * pilot_radius;
                    let inside_depth = (mouth_radius - inside_radius) / slope;
                    let outside_depth = overrun / slope;
                    let outside_radius = mouth_radius + overrun;
                    if recess.from_bottom {
                        make_cone([x, y, -outside_depth], outside_radius, inside_radius, inside_depth + outside_depth)
                    } else {
                        make_cone([x, y, thickness - inside_depth], inside_radius, outside_radius, inside_depth + outside_depth)
                    }
                }
            }
            .map_err(|error| ops_error("make board recess tool", error))?;
            body = boolean(body, tool, BooleanOp::Subtract)
                .map_err(|error| ops_error("subtract board recess", error))?
                .ok_or_else(|| GeometryError::new(ErrorCode::InvalidParams, "secondary drill removes all board material"))?;
        }
        Ok(KernelBody(body, Default::default()))
    })
}

/// Subtract a cylinder for each hole between two depths. A hole that opens on a face crosses it
/// slightly, so the subtraction does not depend on a coincident cap; a hole inside the stock
/// leaves a closed void.
pub(crate) fn cut_depth_drills(body: KernelBody, holes: &[DepthDrill], thickness_nm: i64) -> Result<KernelBody> {
    use solidcore_ops::{BooleanOp, boolean::boolean, make_cylinder};

    let mm = |nm: i64| nm as f64 / NM_PER_MM as f64;
    guard("cut depth drills", || {
        let mut body = body.0;
        for hole in holes {
            let [x, y] = hole.drill.center.0.map(mm);
            let radius = mm(hole.drill.diameter_nm) / 2.0;
            let overrun = radius * 0.01;
            // Kernel Z runs up from the bottom face, depths down from the top face.
            let low = mm(thickness_nm - hole.bottom_nm) - if hole.bottom_nm == thickness_nm { overrun } else { 0.0 };
            let high = mm(thickness_nm - hole.top_nm) + if hole.top_nm == 0 { overrun } else { 0.0 };
            let tool = make_cylinder([x, y, low], radius, high - low).map_err(|error| ops_error("make depth drill", error))?;
            body = boolean(body, tool, BooleanOp::Subtract)
                .map_err(|error| ops_error("subtract depth drill", error))?
                .ok_or_else(|| GeometryError::new(ErrorCode::InvalidParams, "a depth drill removes all board material"))?;
        }
        Ok(KernelBody(body, Default::default()))
    })
}

/// Tessellate in the kernel's units and refuse a partial or lenient mesh (a missing mesh face
/// is not a board cut-out). Round positions once at the public boundary.
pub(crate) fn substrate_mesh(body: &KernelBody, chord_nm: i64) -> Result<BoardMesh> {
    colored_mesh(body, chord_nm).map(|m| m.mesh)
}

/// Match each triangle to the face order of this export, which can differ from import order.
pub(crate) fn colored_mesh(body: &KernelBody, chord_nm: i64) -> Result<crate::substrate::ColoredMesh> {
    guard("tessellate board substrate", || {
        let (lo, hi) = body.0.bounds().map_err(|e| ops_error("board mesh bounds", e))?;
        let size = lo.into_iter().zip(hi).map(|(lo, hi)| hi - lo).fold(0.0, f64::max);
        // The mesher never plans finer than a millionth of `size`; refuse rather than coarsen.
        let chord = chord_nm as f64 / NM_PER_MM as f64;
        if chord < size * 1e-6 {
            let floor_nm = (size * 1e-6 * NM_PER_MM as f64).ceil();
            return Err(GeometryError::new(
                ErrorCode::InvalidParams,
                format!("mesh chord tolerance {chord_nm} nm is below the {floor_nm} nm the kernel supports for this board"),
            ));
        }
        let (record, order) = body.0.to_record().map_err(|e| ops_error("board mesh record", e))?;
        let tolerance = solidcore_tess::MeshTolerance::chord(chord);
        let (plan, stats) = solidcore_tess::plan(&record, &tolerance, size)
            .map_err(|e| GeometryError::new(ErrorCode::OperationFailed, format!("plan board mesh: {e}")))?;
        let (mesh, refused) = plan.welded().map_err(|e| GeometryError::new(ErrorCode::OperationFailed, format!("weld board mesh: {e}")))?;
        if !stats.unmeshed.is_empty() || !stats.lenient.is_empty() || !refused.is_empty() || mesh.triangles.is_empty() {
            return Err(GeometryError::new(ErrorCode::OperationFailed, "kernel could not tessellate every substrate face"));
        }
        let positions_nm = mesh.positions.into_iter().map(|p| point_nm([p.x, p.y, p.z])).collect::<Result<_>>()?;
        let colors = if body.1.is_empty() {
            Vec::new()
        } else {
            mesh.tri_face.iter().map(|&i| order.faces.get(i as usize).and_then(|id| body.1.get(id)).copied()).collect()
        };
        Ok(crate::substrate::ColoredMesh { mesh: BoardMesh { positions_nm, triangles: mesh.triangles }, colors })
    })
}

/// Tessellate with an explicit triangle cap checked before welding, polling `cancelled` between
/// stages and in 1,024-vertex conversion batches. The single `solidcore_tess::plan` and
/// `plan.welded` calls for this body run to completion before cancellation is observed.
pub(crate) fn body_mesh_bounded(body: &KernelBody, chord_nm: i64, max_triangles: usize, cancelled: &dyn Fn() -> bool) -> Result<Option<BoardMesh>> {
    const VERTEX_BATCH: usize = 1024;
    guard("tessellate body", || {
        if cancelled() {
            return Ok(None);
        }
        let (lo, hi) = body.0.bounds().map_err(|e| ops_error("body mesh bounds", e))?;
        let size = lo.into_iter().zip(hi).map(|(lo, hi)| hi - lo).fold(0.0, f64::max);
        // The mesher never plans finer than a millionth of `size`; refuse rather than coarsen.
        let chord = chord_nm as f64 / NM_PER_MM as f64;
        if chord < size * 1e-6 {
            let floor_nm = (size * 1e-6 * NM_PER_MM as f64).ceil();
            return Err(GeometryError::new(
                ErrorCode::InvalidParams,
                format!("mesh chord tolerance {chord_nm} nm is below the {floor_nm} nm the kernel supports for this body"),
            ));
        }
        if cancelled() {
            return Ok(None);
        }
        let (record, _) = body.0.to_record().map_err(|e| ops_error("body mesh record", e))?;
        // Every valid B-rep face produces at least one triangle; refuse over-budget bodies early.
        if record.faces.len() > max_triangles {
            return Err(GeometryError::new(ErrorCode::OperationFailed, format!("mesh exceeds the {max_triangles} triangle limit")));
        }
        if cancelled() {
            return Ok(None);
        }
        let tolerance = solidcore_tess::MeshTolerance::chord(chord);
        let (plan, stats) = solidcore_tess::plan(&record, &tolerance, size)
            .map_err(|e| GeometryError::new(ErrorCode::OperationFailed, format!("plan body mesh: {e}")))?;
        if cancelled() {
            return Ok(None);
        }
        if !stats.unmeshed.is_empty() || !stats.lenient.is_empty() {
            return Err(GeometryError::new(ErrorCode::OperationFailed, "kernel could not tessellate every body face"));
        }
        // Check the planned triangle budget before allocating and hashing welded vertices.
        let mut planned_triangles: usize = 0;
        for face in &plan.faces {
            if cancelled() {
                return Ok(None);
            }
            planned_triangles = planned_triangles.saturating_add(face.triangles.len());
            if planned_triangles > max_triangles {
                return Err(GeometryError::new(ErrorCode::OperationFailed, format!("mesh exceeds the {max_triangles} triangle limit")));
            }
        }
        if planned_triangles == 0 {
            return Err(GeometryError::new(ErrorCode::OperationFailed, "kernel could not tessellate every body face"));
        }
        let (mesh, refused) = plan.welded().map_err(|e| GeometryError::new(ErrorCode::OperationFailed, format!("weld body mesh: {e}")))?;
        if cancelled() {
            return Ok(None);
        }
        if !refused.is_empty() || mesh.triangles.is_empty() {
            return Err(GeometryError::new(ErrorCode::OperationFailed, "kernel could not tessellate every body face"));
        }
        if mesh.triangles.len() > max_triangles {
            return Err(GeometryError::new(ErrorCode::OperationFailed, format!("mesh exceeds the {max_triangles} triangle limit")));
        }
        let mut positions_nm = Vec::with_capacity(mesh.positions.len());
        for (index, p) in mesh.positions.into_iter().enumerate() {
            if index.is_multiple_of(VERTEX_BATCH) && cancelled() {
                return Ok(None);
            }
            positions_nm.push(point_nm([p.x, p.y, p.z])?);
        }
        Ok(Some(BoardMesh { positions_nm, triangles: mesh.triangles }))
    })
}

/// The body's exact box in millimetres, least corner first.
pub(crate) fn bounds(body: &KernelBody) -> Result<([f64; 3], [f64; 3])> {
    guard("bounding box", || body.0.bounds().map_err(|e| ops_error("bounding box", e)))
}

/// A copy of `body` moved by the affine `matrix` (rows 0 to 2 the images of x, y and z, row 3 the
/// translation in millimetres).
pub(crate) fn transformed(body: &KernelBody, matrix: &[[f64; 4]; 4]) -> Result<KernelBody> {
    guard("transform", || {
        let copy = body.0.copy().map_err(|e| ops_error("transform", e))?;
        copy.transform(matrix).map_err(|e| ops_error("transform", e))?;
        Ok(KernelBody(copy, body.1.clone()))
    })
}

/// STEP text of `bodies` as one AP242 part named `part_name`.
pub(crate) fn write(part_name: &str, bodies: &[(&str, &KernelBody)]) -> Result<String> {
    let header = Header { file_name: part_name.to_string(), originating_system: ORIGINATING_SYSTEM.to_string(), ..Header::default() };
    write_with(
        bodies,
        |body| body.0.to_record().map(|(record, _)| record),
        |records| {
            let list = records
                .iter()
                .map(|(name, record)| ExportBody { name: (*name).to_string(), record, color: None, faces: Vec::new(), layer: String::new() })
                .collect();
            solidcore_step::write::product::bodies(list, &header).map_err(export_error)
        },
    )
}

/// STEP text of an AP242 assembly named `name`: a root product placing `parts` by `occurrences`
/// (part index, rigid matrix in millimetres laid out as `Transform::matrix_mm`, name).
pub(crate) fn write_assembly(name: &str, parts: &[(&str, Vec<(&str, &KernelBody)>)], occurrences: &[(usize, [[f64; 4]; 4], &str)]) -> Result<String> {
    let header = Header { file_name: name.to_string(), originating_system: ORIGINATING_SYSTEM.to_string(), ..Header::default() };
    let flat: Vec<(&str, &KernelBody)> = parts.iter().flat_map(|(_, bodies)| bodies.iter().copied()).collect();
    write_with(
        &flat,
        |body| body.0.to_record().map(|(record, _)| record),
        |records| {
            // The root is product 0; part `i` is product `i + 1`.
            let children = occurrences.iter().map(|(part, matrix, occurrence)| (part + 1, *matrix, (*occurrence).to_string())).collect();
            let mut products = vec![ExportProduct { name: name.to_string(), bodies: Vec::new(), children }];
            let mut rest = records.iter();
            for (part, bodies) in parts {
                let bodies = rest
                    .by_ref()
                    .take(bodies.len())
                    .map(|(body, record)| ExportBody { name: (*body).to_string(), record, color: None, faces: Vec::new(), layer: String::new() })
                    .collect();
                products.push(ExportProduct { name: (*part).to_string(), bodies, children: Vec::new() });
            }
            solidcore_step::write::product::products(&products, 0, &header).map_err(export_error)
        },
    )
}

/// Makes each body's kernel record with `record`, then writes the records with `emit`, all under
/// one guard. A record that cannot be made keeps its kernel error's code, so a panic the kernel's
/// session caught stays [`ErrorCode::KernelInternal`]. solidcore-step's own `solidcore_bodies`
/// would fold that error into a writer refusal, which reads as `operation_failed`.
pub(crate) fn write_with<B, R>(
    bodies: &[(&str, B)],
    record: impl Fn(&B) -> solidcore_ops::Result<R>,
    emit: impl FnOnce(&[(&str, R)]) -> Result<String>,
) -> Result<String> {
    guard("STEP write", || {
        let mut records = Vec::with_capacity(bodies.len());
        for (name, body) in bodies {
            records.push((*name, record(body).map_err(|e| ops_error("STEP write", e))?));
        }
        emit(&records)
    })
}

type BodyPlacements = Vec<(usize, [[f64; 4]; 4])>;

/// What a file holds: its named bodies, their placements and the solid items refused.
pub(crate) struct Read {
    pub(crate) bodies: Vec<(String, KernelBody)>,
    /// Millimetres per file length unit of each body, in body order.
    pub(crate) length_units: Vec<f64>,
    /// Each use of a body (index into `bodies`) with its matrix into the world frame, in
    /// millimetres.
    pub(crate) placements: BodyPlacements,
    pub(crate) refused: Vec<RefusedItem>,
}

/// Most placements one file's product structure may expand to.
const MAX_PLACEMENTS: u64 = MAX_VISITS as u64;

/// Work reserved for expansion independently of input size. [`Expansion`] defines a step.
const BASE_EXPANSION_WORK: u64 = 10 * MAX_PLACEMENTS;

/// Additional work per parsed entity. This admits the flat 1,000-product qualification while
/// bounding work amplification linearly in input size, including the pinned walk's link scans.
const WORK_PER_ENTITY: u64 = 1_000;

mod through;
mod trims;
mod unsupported;

/// The named bodies of a STEP text, where its product structure places them, and the solid items
/// refused. An unwinding panic while one solid is handed to the kernel refuses that solid only.
/// A STEP item the reader lists more than once (a closed shell two surface models share) is one body.
pub(crate) fn read(text: &str, preview: bool) -> Result<Read> {
    guard("STEP read", || {
        let exchange = solidcore_step::p21::parse(text).map_err(|e| GeometryError::new(ErrorCode::ModelUnreadable, String::from(e)))?;
        let structure = solidcore_record::step::product::read(&exchange)
            .map_err(|e| GeometryError::new(ErrorCode::ModelUnreadable, format!("assembly structure: {e}")))?;
        let colors = surface_colors(&structure);
        let solids = if preview {
            solidcore_step::topology::read_solids_with(&exchange, &trims::Preview::default())
        } else {
            solidcore_step::topology::read_solids(&exchange)
        };
        let mut refused: Vec<RefusedItem> =
            solids.failures.into_iter().map(|f| RefusedItem { entity: f.item, code: reader_refusal(&f.message), message: f.message }).collect();
        // The reader lists a surface model's closed shells in the model's reference order and then
        // the model itself, so its list is not always in entity order; the stable sort makes it so.
        let mut solids = solids.solids;
        solids.sort_by_key(|s| s.item);
        let mut bodies = Vec::with_capacity(solids.len());
        let mut body_of_item = BTreeMap::new();
        let mut tried = BTreeSet::new();
        for solid in solids {
            if !tried.insert(solid.item) {
                continue;
            }
            let made = guard("STEP solid", || solidcore_ops::Body::from_record(&solid.brep, false).map_err(|e| ops_error("STEP solid", e)));
            match made {
                Ok((body, order)) => {
                    // Record indices can change on export. Preserve the kernel face identity.
                    let default = colors.get(&solid.item);
                    let faces = order
                        .faces
                        .into_iter()
                        .zip(&solid.face_origin)
                        .filter_map(|(face, origin)| colors.get(origin).or(default).map(|color| (face, *color)))
                        .collect();
                    body_of_item.insert(solid.item, bodies.len());
                    bodies.push((solid.name, KernelBody(body, std::sync::Arc::new(faces))));
                }
                Err(e) => {
                    let code = match e.code() {
                        ErrorCode::KernelInternal => ErrorCode::KernelInternal,
                        _ => ErrorCode::ModelUnsupportedEntity,
                    };
                    refused.push(RefusedItem { entity: solid.item, code, message: e.message().to_string() });
                }
            }
        }
        refused.sort_by_key(|r| r.entity);
        refused.dedup_by_key(|r| r.entity);
        let length_units = length_units(&exchange, &body_of_item, bodies.len());
        let placements = placements(&exchange, structure, &body_of_item, bodies.len())?;
        Ok(Read { bodies, length_units, placements, refused })
    })
}

/// Bounded and cancellable display read, with the same fitted edge trims as a preview [`read`].
/// Checks body and placement limits before decoding B-reps or expanding placements, and polls
/// `cancelled` between stages, entity/item batches, and individual bodies
/// (`solidcore_step::p21::parse` and each body's `read_solid_with`/`from_record` run to completion
/// before cancellation is observed). Geometry the reader cannot decode is refused by name.
pub(crate) fn read_bounded(text: &str, limits: StepReadLimits, cancelled: &dyn Fn() -> bool) -> Result<Option<Read>> {
    const ENTITY_BATCH: usize = 1024;
    const ITEM_BATCH: usize = 256;
    guard("STEP read", || {
        if cancelled() {
            return Ok(None);
        }
        let exchange = solidcore_step::p21::parse(text).map_err(|e| GeometryError::new(ErrorCode::ModelUnreadable, String::from(e)))?;
        if cancelled() {
            return Ok(None);
        }
        let mut solid_entities: Vec<u64> =
            exchange.entities.iter().filter(|(_, e)| solidcore_step::topology::is_solid_item(e.name())).map(|(id, _)| *id).collect();
        solid_entities.sort_unstable();
        let mut item_parent: BTreeMap<u64, u64> = BTreeMap::new();
        for (index, solid) in solid_entities.into_iter().enumerate() {
            if index.is_multiple_of(ITEM_BATCH) && cancelled() {
                return Ok(None);
            }
            for piece in solidcore_step::topology::items(&exchange, solid) {
                // Product names use the last parent, even if it supplies no unit context.
                item_parent.insert(piece, solid);
                if let Some(max_bodies) = limits.max_bodies
                    && item_parent.len() > max_bodies
                {
                    return Err(GeometryError::new(ErrorCode::ModelUnreadable, format!("the file has more than {max_bodies} candidate bodies")));
                }
            }
        }
        if cancelled() {
            return Ok(None);
        }
        let unreadable = |e: String| GeometryError::new(ErrorCode::ModelUnreadable, format!("assembly structure: {e}"));
        let structure = solidcore_record::step::product::read(&exchange).map_err(unreadable)?;
        if cancelled() {
            return Ok(None);
        }
        let placement_limit = limits.max_placements.map_or(MAX_PLACEMENTS, |limit| MAX_PLACEMENTS.min(limit as u64));
        let work_limit = BASE_EXPANSION_WORK.saturating_add((exchange.entities.len() as u64).saturating_mul(WORK_PER_ENTITY));
        // Enforce placement and work budgets before decoding any B-rep or calling `placed_bodies`.
        let mut candidate_items: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
        for representation in &structure.representations {
            for item in representation.items.iter().filter(|i| matches!(i.kind, ItemKind::Body(_))) {
                candidate_items.entry(item.entity).or_insert_with(|| {
                    solidcore_step::topology::items(&exchange, item.entity).into_iter().filter(|id| item_parent.contains_key(id)).collect()
                });
            }
        }
        let candidate_of = |entity: u64| candidate_items.get(&entity).map_or(0, |ids| ids.len() as u64);
        let mut pre_expansion = Expansion::new(&structure, &candidate_of, work_limit);
        let pre_cost = pre_expansion.total().map_err(unreadable)?;
        if pre_cost.placements > placement_limit {
            return Err(unreadable(format!("the assembly has more than {placement_limit} candidate body placements")));
        }
        if pre_cost.work > work_limit {
            return Err(unreadable(format!("the assembly takes more than {work_limit} steps to expand")));
        }
        let unplaced = unplaced_bodies(&structure, &pre_expansion, &candidate_items, item_parent.len());
        if pre_cost.placements.saturating_add(unplaced) > placement_limit {
            return Err(unreadable(format!("the assembly has more than {placement_limit} candidate body placements")));
        }
        if cancelled() {
            return Ok(None);
        }
        let Some(index) = step_index(&exchange, ENTITY_BATCH, cancelled) else {
            return Ok(None);
        };
        let Some(mut refused) = unsupported::find(&exchange, &structure, ENTITY_BATCH, cancelled) else {
            return Ok(None);
        };
        let mut contexts: BTreeMap<u64, solidcore_step::units::Context> = BTreeMap::new();
        let mut bodies = Vec::with_capacity(item_parent.len());
        let mut length_units = Vec::with_capacity(item_parent.len());
        let mut body_of_item = BTreeMap::new();
        // One instance for the file, so its projection limit covers all the solids together.
        let trims = trims::Preview::default();
        let mut total_faces: usize = 0;
        for (n, (item, parent)) in item_parent.into_iter().enumerate() {
            if cancelled() {
                return Ok(None);
            }
            if n >= solidcore_step::topology::MAX_SOLIDS {
                refused.push(RefusedItem {
                    entity: item,
                    code: ErrorCode::ModelUnreadable,
                    message: format!("more than {} solids in one file", solidcore_step::topology::MAX_SOLIDS),
                });
                continue;
            }
            let context = match index.context.get(&item).copied() {
                Some(id) => *contexts.entry(id).or_insert_with(|| solidcore_step::units::context(&exchange, id)),
                None => solidcore_step::units::Context::default(),
            };
            match solidcore_step::topology::read_solid_with(&exchange, item, context, &trims) {
                Ok(mut solid) => {
                    total_faces = total_faces.saturating_add(solid.brep.faces.len());
                    if total_faces > solidcore_step::topology::MAX_FILE_FACES {
                        refused.push(RefusedItem {
                            entity: item,
                            code: ErrorCode::ModelUnreadable,
                            message: format!("more than {} faces in one file", solidcore_step::topology::MAX_FILE_FACES),
                        });
                        continue;
                    }
                    if cancelled() {
                        return Ok(None);
                    }
                    if solid.name.is_empty()
                        && let Some(product) = index.product.get(&item).or_else(|| index.product.get(&parent))
                    {
                        solid.name = product.clone();
                    }
                    let made = guard("STEP solid", || {
                        solidcore_ops::Body::from_record(&solid.brep, false).map(|(body, _)| body).map_err(|e| ops_error("STEP solid", e))
                    });
                    match made {
                        Ok(body) => {
                            body_of_item.insert(item, bodies.len());
                            bodies.push((solid.name, KernelBody(body, Default::default())));
                            length_units.push(context.units.len);
                        }
                        Err(e) => {
                            let code = match e.code() {
                                ErrorCode::KernelInternal => ErrorCode::KernelInternal,
                                _ => ErrorCode::ModelUnsupportedEntity,
                            };
                            refused.push(RefusedItem { entity: item, code, message: e.message().to_string() });
                        }
                    }
                }
                Err(message) => {
                    refused.push(RefusedItem { entity: item, code: reader_refusal(&message), message });
                }
            }
        }
        refused.sort_by_key(|r| r.entity);
        refused.dedup_by_key(|r| r.entity);
        if cancelled() {
            return Ok(None);
        }
        let Some(placements) = placements_bounded(&exchange, &structure, &body_of_item, bodies.len(), placement_limit, work_limit, cancelled)? else {
            return Ok(None);
        };
        Ok(Some(Read { bodies, length_units, placements, refused }))
    })
}

/// Representation context and product name lookup matching `solidcore_step::topology`'s index.
struct StepIndex {
    context: BTreeMap<u64, u64>,
    product: BTreeMap<u64, String>,
}

/// Build the unit-context and product-name index in bounded entity batches.
fn step_index(ex: &solidcore_step::p21::Exchange, batch: usize, cancelled: &dyn Fn() -> bool) -> Option<StepIndex> {
    use solidcore_step::p21::Param;
    let mut ids: Vec<u64> = ex.entities.keys().copied().collect();
    ids.sort_unstable();
    let mut context = BTreeMap::new();
    let mut rep_of: BTreeMap<u64, u64> = BTreeMap::new();
    let mut shape_of: BTreeMap<u64, u64> = BTreeMap::new();
    let mut links: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    for (index, &id) in ids.iter().enumerate() {
        if index.is_multiple_of(batch) && cancelled() {
            return None;
        }
        let Some(e) = ex.get(id) else { continue };
        if let Some((items, ctx)) = representation(e) {
            for item in items {
                if let Some(c) = ctx {
                    context.entry(item).or_insert(c);
                }
                rep_of.entry(item).or_insert(id);
            }
        }
        let p = e.params();
        let rf = |i: usize| p.get(i).and_then(Param::as_ref_id);
        match e.name() {
            "SHAPE_DEFINITION_REPRESENTATION" => {
                if let (Some(d), Some(r)) = (rf(0), rf(1)) {
                    shape_of.entry(r).or_insert(d);
                }
            }
            "SHAPE_REPRESENTATION_RELATIONSHIP" | "REPRESENTATION_RELATIONSHIP" if !e.is_complex() => {
                if let (Some(a), Some(b)) = (rf(2), rf(3)) {
                    links.entry(a).or_default().push(b);
                    links.entry(b).or_default().push(a);
                }
            }
            _ => {}
        }
    }
    let name_of = |pds: u64| -> Option<String> {
        let pd = ex.get(pds)?.params().get(2)?.as_ref_id()?;
        let pdf = ex.get(pd)?.params().get(2)?.as_ref_id()?;
        let product = ex.get(pdf)?.params().get(2)?.as_ref_id()?;
        let p = ex.get(product)?;
        (p.name() == "PRODUCT").then(|| p.params().get(1).or(p.params().first())).flatten()?.as_str().map(str::to_string)
    };
    let mut product = BTreeMap::new();
    let mut inherited = BTreeMap::new();
    for (index, (&item, &rep)) in rep_of.iter().enumerate() {
        if index.is_multiple_of(batch) && cancelled() {
            return None;
        }
        if !ex.get(item).is_some_and(|e| solidcore_step::topology::is_solid_item(e.name())) {
            continue;
        }
        // As in `read_solids_in`, the last parent in entity order that supplies a context
        // overrides a shell's direct context. A later context-free parent changes only its name lookup.
        if let Some(&id) = context.get(&item) {
            for piece in solidcore_step::topology::items(ex, item) {
                if piece != item {
                    inherited.insert(piece, id);
                }
            }
        }
        let direct = shape_of.get(&rep).copied();
        let linked = || links.get(&rep).into_iter().flatten().find_map(|r| shape_of.get(r).copied());
        if let Some(name) = direct.or_else(linked).and_then(name_of) {
            product.insert(item, name);
        }
    }
    context.extend(inherited);
    Some(StepIndex { context, product })
}

/// Count candidate or decoded bodies (out of `total`) that no reached representation's body item emits.
fn unplaced_bodies<T: Copy + Ord>(structure: &ProductStructure, expansion: &Expansion<'_>, items: &BTreeMap<u64, Vec<T>>, total: usize) -> u64 {
    let mut visited = BTreeSet::new();
    let mut reached = BTreeSet::new();
    for (rep, representation) in structure.representations.iter().enumerate() {
        if !expansion.reached_representation(rep) {
            continue;
        }
        for item in representation.items.iter().filter(|i| matches!(i.kind, ItemKind::Body(_))) {
            if visited.insert(item.entity)
                && let Some(bodies) = items.get(&item.entity)
            {
                reached.extend(bodies.iter().copied());
            }
        }
        if reached.len() == total {
            break;
        }
    }
    total.saturating_sub(reached.len()) as u64
}

/// Expand placements from a pre-parsed product structure with explicit limits and cancellation.
fn placements_bounded(
    exchange: &solidcore_step::p21::Exchange,
    structure: &ProductStructure,
    body_of_item: &BTreeMap<u64, usize>,
    count: usize,
    placement_limit: u64,
    work_limit: u64,
    cancelled: &dyn Fn() -> bool,
) -> Result<Option<BodyPlacements>> {
    const PLACEMENT_BATCH: usize = 256;
    let unreadable = |e: String| GeometryError::new(ErrorCode::ModelUnreadable, format!("assembly structure: {e}"));
    let mut bodies: BTreeMap<u64, Vec<usize>> = BTreeMap::new();
    for representation in &structure.representations {
        for item in representation.items.iter().filter(|i| matches!(i.kind, ItemKind::Body(_))) {
            bodies.entry(item.entity).or_insert_with(|| {
                solidcore_step::topology::items(exchange, item.entity).iter().filter_map(|i| body_of_item.get(i).copied()).collect()
            });
        }
    }
    let bodies_of = |entity: u64| bodies.get(&entity).map_or(0, |list| list.len() as u64);
    let mut expansion = Expansion::new(structure, &bodies_of, work_limit);
    let cost = expansion.total().map_err(unreadable)?;
    if cost.placements > placement_limit {
        return Err(unreadable(format!("the assembly places more than {placement_limit} bodies")));
    }
    if cost.work > work_limit {
        return Err(unreadable(format!("the assembly takes more than {work_limit} steps to expand")));
    }
    let unplaced = unplaced_bodies(structure, &expansion, &bodies, count);
    if cost.placements.saturating_add(unplaced) > placement_limit {
        return Err(unreadable(format!("the assembly places more than {placement_limit} bodies")));
    }
    if cancelled() {
        return Ok(None);
    }
    let placed = solidcore_ops::placed_bodies(structure).map_err(unreadable)?;
    let mut out = Vec::with_capacity(placed.len().max(count));
    let mut seen = vec![false; count];
    for (index, p) in placed.into_iter().enumerate() {
        if index.is_multiple_of(PLACEMENT_BATCH) && cancelled() {
            return Ok(None);
        }
        for &body in bodies.get(&p.entity).into_iter().flatten() {
            out.push((body, p.transform));
            if let Some(s) = seen.get_mut(body) {
                *s = true;
            }
            if out.len() as u64 > placement_limit {
                return Err(unreadable(format!("the assembly places more than {placement_limit} bodies")));
            }
        }
    }
    let identity = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
    for (body, placed) in seen.iter().enumerate() {
        if !placed {
            out.push((body, identity));
            if out.len() as u64 > placement_limit {
                return Err(unreadable(format!("the assembly places more than {placement_limit} bodies")));
            }
        }
    }
    Ok(Some(out))
}

/// The items and the context of a representation entity, by the rule the STEP reader uses to
/// find a solid's units: a plain entity whose type ends in `REPRESENTATION`, or a complex one's
/// `REPRESENTATION` record, else its first such record with three parameters. `None` for any
/// other entity or one with no item list.
fn representation(entity: &solidcore_step::p21::Entity) -> Option<(Vec<u64>, Option<u64>)> {
    use solidcore_step::p21::Param;
    let params = if entity.is_complex() {
        let fallback = || entity.records.iter().find(|r| r.name.ends_with("REPRESENTATION") && r.params.len() >= 3).map(|r| r.params.as_slice());
        entity.record("REPRESENTATION").or_else(fallback)?
    } else if entity.name().ends_with("REPRESENTATION") {
        entity.params()
    } else {
        return None;
    };
    let items = params.get(1)?.as_list()?.iter().filter_map(Param::as_ref_id).collect();
    Some((items, params.get(2).and_then(Param::as_ref_id)))
}

/// Millimetres per file length unit of each read body, in body order, resolved as the reader
/// resolved it when it scaled the body: an item takes the context of the first representation
/// (in entity-number order) that lists it and names one, and a surface model's shells take the
/// model's context. The factor comes from the reader's own unit resolution, so a body with no
/// context or no usable length unit gives 1.0 (millimetres), as it was read.
fn length_units(exchange: &solidcore_step::p21::Exchange, body_of_item: &BTreeMap<u64, usize>, count: usize) -> Vec<f64> {
    let mut context_of: BTreeMap<u64, u64> = BTreeMap::new();
    for entity in exchange.entities.values() {
        if let Some((items, Some(context))) = representation(entity) {
            for item in items {
                context_of.entry(item).or_insert(context);
            }
        }
    }
    // Each item, then the pieces of each solid item, so a shared piece ends with the context
    // the reader indexed for it.
    let mut assigned: Vec<(u64, u64)> = context_of.iter().map(|(item, context)| (*item, *context)).collect();
    for (&item, &context) in &context_of {
        if exchange.get(item).is_some_and(|e| solidcore_step::topology::is_solid_item(e.name())) {
            assigned.extend(solidcore_step::topology::items(exchange, item).into_iter().filter(|piece| *piece != item).map(|piece| (piece, context)));
        }
    }
    let mut factors: BTreeMap<u64, f64> = BTreeMap::new();
    let mut out = vec![solidcore_step::read::Units::default().len; count];
    for (item, context) in assigned {
        if let Some(slot) = body_of_item.get(&item).and_then(|body| out.get_mut(*body)) {
            *slot = *factors.entry(context).or_insert_with(|| solidcore_step::units::context(exchange, context).units.len);
        }
    }
    out
}

/// Every use of a read body in the world frame: the product structure's, then each body it does
/// not place, by the identity. A refused item's placements are dropped with it. The expansion is
/// counted before it runs and refused past [`MAX_PLACEMENTS`] or its input-scaled work budget.
///
/// Which bodies a body item gives is worked out once for each item: `topology::items` reads a
/// surface model's whole shell list on every call, so calling it for each use would cost the
/// list's length again each time the item is placed.
fn placements(
    exchange: &solidcore_step::p21::Exchange,
    structure: ProductStructure,
    body_of_item: &BTreeMap<u64, usize>,
    count: usize,
) -> Result<BodyPlacements> {
    let unreadable = |e: String| GeometryError::new(ErrorCode::ModelUnreadable, format!("assembly structure: {e}"));

    let mut bodies: BTreeMap<u64, Vec<usize>> = BTreeMap::new();
    for representation in &structure.representations {
        for item in representation.items.iter().filter(|i| matches!(i.kind, ItemKind::Body(_))) {
            bodies.entry(item.entity).or_insert_with(|| {
                solidcore_step::topology::items(exchange, item.entity).iter().filter_map(|i| body_of_item.get(i).copied()).collect()
            });
        }
    }
    let bodies_of = |entity: u64| bodies.get(&entity).map_or(0, |list| list.len() as u64);
    let work_limit = BASE_EXPANSION_WORK.saturating_add((exchange.entities.len() as u64).saturating_mul(WORK_PER_ENTITY));
    let cost = Expansion::new(&structure, &bodies_of, work_limit).total().map_err(unreadable)?;
    if cost.placements > MAX_PLACEMENTS {
        return Err(unreadable(format!("the assembly places more than {MAX_PLACEMENTS} bodies")));
    }
    if cost.work > work_limit {
        return Err(unreadable(format!("the assembly takes more than {work_limit} steps to expand")));
    }
    let placed = solidcore_ops::placed_bodies(&structure).map_err(unreadable)?;
    let mut out = Vec::with_capacity(placed.len().max(count));
    let mut seen = vec![false; count];
    for p in placed {
        // A surface model holding closed shells beside open ones is read as one body per closed
        // shell and one for the rest; the model's placement places them all.
        for &body in bodies.get(&p.entity).into_iter().flatten() {
            out.push((body, p.transform));
            if let Some(s) = seen.get_mut(body) {
                *s = true;
            }
        }
    }
    let identity = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
    out.extend(seen.iter().enumerate().filter(|(_, s)| !**s).map(|(body, _)| (body, identity)));
    Ok(out)
}

/// An expansion's placements, work and greatest additional occurrence/mapping depth.
#[derive(Clone, Copy, Default)]
struct Cost {
    placements: u64,
    work: u64,
    height: usize,
}

impl Cost {
    /// Combines sibling work and placements, retaining their greatest relative depth.
    fn plus(self, other: Cost) -> Cost {
        Cost {
            placements: self.placements.saturating_add(other.placements),
            work: self.work.saturating_add(other.work),
            height: self.height.max(other.height),
        }
    }

    /// The same expansion reached through one occurrence or mapped item.
    fn nested(self) -> Cost {
        Cost { height: self.height + 1, ..self }
    }
}

/// Refuses a path past the walk's depth limit, including a previously counted subtree's height.
fn check_depth(depth: usize, height: usize) -> std::result::Result<(), String> {
    if depth.saturating_add(height) > MAX_ASSEMBLY_DEPTH {
        Err(format!("the assembly nests deeper than {MAX_ASSEMBLY_DEPTH} levels"))
    } else {
        Ok(())
    }
}

/// A memoised node of the count: not reached yet, being counted (a cycle if reached again), or
/// counted.
#[derive(Clone, Copy)]
enum Node {
    Unseen,
    Open,
    Done(Cost),
}

/// Counts what `solidcore_ops::placed_bodies` would emit without expanding anything: each
/// definition, representation and mapped target's companion set is counted once and its uses
/// multiply, so a file that places a body 2^20 times through 20 levels of two mapped items costs
/// 20 small sums. It follows the
/// walk's rules: a definition walks every representation its shapes reach through relationships
/// without a transformation, then its occurrences; a representation emits its bodies and walks
/// each mapped item's representation and those related to it, each once for that item.
///
/// A step is one unit of the walk's work, and every loop of the walk at the pinned revision is
/// counted:
/// - before the walk, for every definition in the file, each representation its shapes reach,
///   plus one for each relationship of the file checked against it (the walk scans them all for
///   each one);
/// - each definition visited, plus each representation its shapes reach;
/// - each representation walked, plus each of its items;
/// - each mapped item walked, one for each relationship of the file (the walk scans them all to
///   find the representations related to the mapped one).
struct Expansion<'a> {
    structure: &'a ProductStructure,
    /// The placements one body item gives: the read bodies of its STEP item.
    bodies_of: &'a dyn Fn(u64) -> u64,
    work_limit: u64,
    /// Representations related to each without a transformation, in relationship order.
    related: Vec<Vec<usize>>,
    /// Child definitions of each definition, in occurrence order.
    children: Vec<Vec<usize>>,
    definitions: Vec<Node>,
    representations: Vec<Node>,
    mapped_targets: Vec<Node>,
    /// Actual companion iterations, separate from the walk's modelled work.
    #[cfg(test)]
    companion_visits: usize,
}

impl<'a> Expansion<'a> {
    /// A count of `structure` not started yet, with each representation's relationships without
    /// a transformation and each definition's children gathered once. An occurrence whose parent
    /// is out of range is skipped, as the walk skips it; a relationship to a representation out
    /// of range is still listed under its other end, so the count reports it as the walk does.
    fn new(structure: &'a ProductStructure, bodies_of: &'a dyn Fn(u64) -> u64, work_limit: u64) -> Expansion<'a> {
        let mut related = vec![Vec::new(); structure.representations.len()];
        for link in structure.links.iter().filter(|l| l.transformation.is_none()) {
            if let Some(list) = related.get_mut(link.rep_1) {
                list.push(link.rep_2);
            }
            if let Some(list) = related.get_mut(link.rep_2) {
                list.push(link.rep_1);
            }
        }
        let mut children = vec![Vec::new(); structure.definitions.len()];
        for occurrence in &structure.occurrences {
            if let Some(list) = children.get_mut(occurrence.parent) {
                list.push(occurrence.child);
            }
        }
        Expansion {
            structure,
            bodies_of,
            work_limit,
            related,
            children,
            definitions: vec![Node::Unseen; structure.definitions.len()],
            representations: vec![Node::Unseen; structure.representations.len()],
            mapped_targets: vec![Node::Unseen; structure.representations.len()],
            #[cfg(test)]
            companion_visits: 0,
        }
    }

    /// The cost of expanding every root, after the representations reached from every
    /// definition are found; the first error any of them meets. The preliminary closure scan
    /// stops after its accumulated work exceeds the input-scaled budget.
    fn total(&mut self) -> std::result::Result<Cost, String> {
        let scan = self.structure.links.len() as u64;
        let mut cost = Cost::default();
        for definition in &self.structure.definitions {
            let reached = self.closure(&definition.shapes).len() as u64;
            cost = cost.plus(Cost { work: reached.saturating_mul(1 + scan), ..Cost::default() });
            if cost.work > self.work_limit {
                return Ok(cost);
            }
        }
        for &root in &self.structure.roots {
            cost = cost.plus(self.definition(root, 0)?);
        }
        Ok(cost)
    }

    /// True when the walk reached `representation` from at least one root.
    fn reached_representation(&self, representation: usize) -> bool {
        matches!(self.representations.get(representation), Some(Node::Done(_)))
    }

    /// The cost of expanding `definition` once: one step, one for each representation its
    /// shapes reach, those representations' costs and its occurrences' children's. An error for
    /// a definition met again inside its own expansion or a combined path deeper than the walk
    /// permits. A cached subtree's height is checked at each caller's depth.
    fn definition(&mut self, definition: usize, depth: usize) -> std::result::Result<Cost, String> {
        check_depth(depth, 0)?;
        match self.definitions.get(definition) {
            None => return Ok(Cost { work: 1, ..Cost::default() }),
            Some(Node::Open) => return Err("assembly cycle".into()),
            Some(Node::Done(cost)) => {
                check_depth(depth, cost.height)?;
                return Ok(*cost);
            }
            Some(Node::Unseen) => {}
        }
        self.definitions[definition] = Node::Open;
        let shapes = self.structure.definitions[definition].shapes.clone();
        let reached = self.closure(&shapes);
        let mut cost = Cost { work: 1 + reached.len() as u64, ..Cost::default() };
        for representation in reached {
            cost = cost.plus(self.representation(representation, depth)?);
        }
        for child in self.children[definition].clone() {
            cost = cost.plus(self.definition(child, depth + 1)?.nested());
        }
        self.definitions[definition] = Node::Done(cost);
        Ok(cost)
    }

    /// The representations `start` reaches through relationships without a transformation, each
    /// once.
    fn closure(&self, start: &[usize]) -> BTreeSet<usize> {
        let mut seen = BTreeSet::new();
        let mut stack = start.to_vec();
        while let Some(representation) = stack.pop() {
            if seen.insert(representation) {
                stack.extend(self.related.get(representation).into_iter().flatten());
            }
        }
        seen
    }

    /// The cost of walking `representation` once: one step and one for each item, a placement
    /// for each read body of each body item, and for each mapped item one step for each
    /// relationship of the file and the cost of its representation and of those related to it.
    /// An error for a missing representation or map, and for a representation met again inside
    /// its own walk or a combined path past the depth limit. A mapped target and its relationship
    /// companions share one increased depth; cached heights remain relative to their caller.
    fn representation(&mut self, representation: usize, depth: usize) -> std::result::Result<Cost, String> {
        check_depth(depth, 0)?;
        match self.representations.get(representation) {
            None => return Err(format!("missing representation #{representation}")),
            Some(Node::Open) => return Err("mapped items form a cycle".into()),
            Some(Node::Done(cost)) => {
                check_depth(depth, cost.height)?;
                return Ok(*cost);
            }
            Some(Node::Unseen) => {}
        }
        self.representations[representation] = Node::Open;
        let structure = self.structure;
        let items = &structure.representations[representation].items;
        let mut cost = Cost { work: 1 + items.len() as u64, ..Cost::default() };
        for item in items {
            match &item.kind {
                ItemKind::Body(_) => cost = cost.plus(Cost { placements: (self.bodies_of)(item.entity), ..Cost::default() }),
                ItemKind::Mapped { map, .. } => {
                    let Some(map) = structure.maps.get(*map) else {
                        return Err(format!("missing representation map #{}", item.entity));
                    };
                    cost = cost.plus(Cost { work: structure.links.len() as u64, ..Cost::default() });
                    cost = cost.plus(self.mapped_target(map.representation, depth + 1)?.nested());
                }
                ItemKind::Other(_) => {}
            }
        }
        self.representations[representation] = Node::Done(cost);
        Ok(cost)
    }

    /// Counts a mapped target and each plain companion once, in relationship order. Repeated
    /// mapped items reuse this sum, not its neighbor list; their full link-scan charges remain
    /// in `representation`. All companions share this depth, including on cached-height reuse.
    fn mapped_target(&mut self, representation: usize, depth: usize) -> std::result::Result<Cost, String> {
        check_depth(depth, 0)?;
        match self.mapped_targets.get(representation) {
            None => return Err(format!("missing representation #{representation}")),
            Some(Node::Open) => return Err("mapped items form a cycle".into()),
            Some(Node::Done(cost)) => {
                check_depth(depth, cost.height)?;
                return Ok(*cost);
            }
            Some(Node::Unseen) => {}
        }
        self.mapped_targets[representation] = Node::Open;
        let related = self.related[representation].clone();
        let mut walked = BTreeSet::new();
        let mut cost = Cost::default();
        for target in std::iter::once(representation).chain(related) {
            #[cfg(test)]
            {
                self.companion_visits += 1;
            }
            if walked.insert(target) {
                cost = cost.plus(self.representation(target, depth)?);
            }
        }
        self.mapped_targets[representation] = Node::Done(cost);
        Ok(cost)
    }
}

/// Exercises the kernel's session guard with a deliberate unwinding panic. Where a panic
/// aborts, refuse the test instead of ending the program.
pub(crate) fn crash_test() -> Result<()> {
    if cfg!(panic = "abort") {
        return Err(GeometryError::new(ErrorCode::OperationFailed, "crash test: a panic ends this build, so the guard cannot catch it"));
    }
    guard("crash test", || solidcore_ops::session::crash_test().map_err(|e| ops_error("crash test", e)))
}

/// The reader's refusal of a solid as a code: what it does not support yet, or a malformed file.
fn reader_refusal(message: &str) -> ErrorCode {
    if message.contains("not supported yet") { ErrorCode::ModelUnsupportedEntity } else { ErrorCode::ModelUnreadable }
}

/// A solidcore-ops failure as ours: a panic its session caught stays an internal error.
fn ops_error(what: &str, e: solidcore_ops::Error) -> GeometryError {
    match e {
        solidcore_ops::Error::Internal(message) => GeometryError::new(ErrorCode::KernelInternal, format!("{what}: {message}")),
        solidcore_ops::Error::Argument => GeometryError::new(ErrorCode::InvalidParams, format!("{what}: the kernel refused an argument")),
        other => GeometryError::new(ErrorCode::OperationFailed, format!("{what}: {other}")),
    }
}

/// The STEP writer's refusal as ours.
fn export_error(e: ExportError) -> GeometryError {
    let code = match e {
        ExportError::Nothing | ExportError::NotRigid => ErrorCode::InvalidParams,
        _ => ErrorCode::OperationFailed,
    };
    GeometryError::new(code, format!("STEP write: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use solidcore_record::step::product::Link;

    /// A styled face retains its override across the placement and mesh conversion.
    #[test]
    fn face_color_overrides_body_after_step_placement() {
        use solidcore_step::write::product::{Colour, bodies};
        let color = |rgb| Colour { rgb, opacity: 1., name: String::new() };
        let block = cuboid([0.; 3], [1., 2., 3.]).unwrap();
        let (record, _) = block.0.to_record().unwrap();
        let part = ExportBody {
            name: "block".into(),
            record: &record,
            color: Some(color([0., 0., 1.])),
            faces: vec![(0, color([1., 0., 0.]))],
            layer: String::new(),
        };
        let step = bodies(vec![part], &Header::default()).unwrap();
        let read = crate::read_step(step.as_bytes()).unwrap();
        let placed = read.placed_bodies().unwrap();
        let colored = crate::substrate::tessellate_colored(&placed[0], 10000).unwrap();
        assert_eq!(colored.colors.len(), colored.mesh.triangles.len());
        assert_eq!(colored.colors.iter().filter(|c| **c == Some([255, 0, 0, 255])).count(), 2);
        assert_eq!(colored.colors.iter().filter(|c| **c == Some([0, 0, 255, 255])).count(), 10);
        assert!(colored_mesh(&block, 10000).unwrap().colors.is_empty());
    }

    /// Fifty thousand uses of a target with fifty thousand duplicate plain links enumerate
    /// those links once, not uses times links, while retaining a body placement for every use.
    #[test]
    fn repeated_mapped_targets_count_their_companions_once() {
        const USES: usize = 50_000;
        const LINKS: usize = 50_000;
        let exchange = solidcore_step::p21::parse(include_str!("../tests/fixtures/step/box.step")).unwrap();
        let mut structure = solidcore_record::step::product::read(&exchange).unwrap();
        assert_eq!(structure.representations.len(), 1);
        let mut empty = structure.representations[0].clone();
        empty.entity = 1000;
        empty.items.clear();
        structure.representations.push(empty);
        structure.links.extend((0..LINKS).map(|i| Link { entity: 2000 + i as u64, rep_1: 1, rep_2: 0, transformation: None }));
        let bodies_of = |entity| u64::from(entity == 159);
        let mut expansion = Expansion::new(&structure, &bodies_of, u64::MAX);
        let mut cost = Cost::default();
        for _ in 0..USES {
            cost = cost.plus(expansion.mapped_target(1, 1).unwrap());
        }
        assert_eq!(expansion.companion_visits, LINKS + 1);
        assert_eq!(cost.placements, USES as u64);
        assert_eq!(cost.work, 4 * USES as u64);
        assert_eq!(cost.height, 0);
    }
}
