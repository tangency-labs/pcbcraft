//! Load a temporary STEP reference into the board/1 frame. No project state is read or written.

use pcbcraft_engine::library::parts::{Geometry, GeometryKind};
use pcbcraft_geometry::{BoundingBox, StepReadLimits, Transform, read_step_bounded, substrate::BoardMesh};
use sha2::{Digest, Sha256};

/// Per-preview limits, not STEP format limits or engineering tolerances.
pub const MAX_STEP_BYTES: usize = 8 * 1024 * 1024;
const MAX_BODIES: usize = 128;
const MAX_TRIANGLES: usize = 150_000;
const DISPLAY_CHORD_NM: i64 = 50_000;
const VALIDATION_BATCH: usize = 1024;

/// A rigid placement from STEP world coordinates to the board/1 frame. The STEP reader supplies
/// the units; no independent file scale is applied. Translation is in board/1 nanometres.
#[derive(Clone, Copy, Debug, Default)]
pub struct Placement {
    pub y_up: bool,
    pub offset_nm: [i64; 3],
}

impl Placement {
    /// Convert the two supported up axes and offset to one right-handed placement.
    fn transform(self) -> Transform {
        // Turn +Y to +Z about +X without changing handedness.
        let axes = if self.y_up { [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]] } else { Transform::IDENTITY.axes };
        Transform { axes, translation_nm: self.offset_nm }
    }
}

/// Display-only evidence, not a clearance solid or part of a saved project.
#[derive(Debug)]
pub struct Preview {
    /// The same content identity as a STEP model record, independent of path or pose.
    pub source: Geometry,
    /// STEP world to board/1; applied after each file occurrence transform.
    pub board_transform: Transform,
    /// File body index and transform for each mesh, in the reader's occurrence order.
    pub occurrences: Vec<pcbcraft_geometry::Placement>,
    pub bounds: BoundingBox,
    pub meshes: Vec<BoardMesh>,
}

/// Read and place all supported bodies, then tessellate them. Refuse the whole file if the
/// reader reports an item it could not read, has no decoder for, or any mesh would be incomplete.
/// Body and placement caps are enforced before full B-rep decoding and placement expansion; the
/// display triangle cap is enforced during tessellation after placement transforms, with checks
/// before and after mesh welding.
pub fn preview(bytes: &[u8], placement: Placement) -> Result<Preview, String> {
    preview_cancellable(bytes, placement, &|| false)?.ok_or_else(|| "The STEP preview was cancelled.".into())
}

/// Read, place, and tessellate a temporary STEP reference while polling `cancelled` between
/// bodies, occurrences, and 1,024-triangle validation batches (single STEP parse, per-body
/// B-rep decode, and per-body plan/weld calls complete before cancellation is observed).
/// Returns `Ok(None)` when cancelled.
pub fn preview_cancellable(bytes: &[u8], placement: Placement, cancelled: &dyn Fn() -> bool) -> Result<Option<Preview>, String> {
    preview_with_limits(bytes, placement, MAX_BODIES, MAX_TRIANGLES, cancelled)
}

/// Shared implementation so unit tests can exercise tight body and triangle limits directly.
fn preview_with_limits(
    bytes: &[u8],
    placement: Placement,
    max_bodies: usize,
    max_triangles: usize,
    cancelled: &dyn Fn() -> bool,
) -> Result<Option<Preview>, String> {
    if cancelled() {
        return Ok(None);
    }
    if bytes.len() > MAX_STEP_BYTES {
        return Err("The STEP preview exceeds the 8 MiB file limit.".into());
    }
    let limits = StepReadLimits { max_bodies: Some(max_bodies), max_placements: Some(max_bodies) };
    let body_limit_message = format!("STEP preview supports at most {max_bodies} bodies or occurrences.");
    let Some(read) = read_step_bounded(bytes, limits, cancelled).map_err(|error| {
        let message = error.message();
        if message.contains(&format!("more than {max_bodies} bodies"))
            || message.contains(&format!("more than {max_bodies} candidate bodies"))
            || message.contains(&format!("more than {max_bodies} candidate body placements"))
        {
            body_limit_message.clone()
        } else {
            error.to_string()
        }
    })?
    else {
        return Ok(None);
    };
    if cancelled() {
        return Ok(None);
    }
    if !read.refused.is_empty() {
        let examples: Vec<_> = read.refused.iter().take(4).map(|item| format!("#{}: {}", item.entity, item.message)).collect();
        return Err(format!("STEP preview refused {} item(s): {}", read.refused.len(), examples.join("; ")));
    }
    if read.bodies.is_empty() || read.placements.is_empty() {
        return Err("No supported bodies were found in the STEP file.".into());
    }
    if read.bodies.len().max(read.placements.len()) > max_bodies {
        return Err(body_limit_message);
    }
    let transform = placement.transform();
    let mut meshes = Vec::with_capacity(read.placements.len());
    let mut bounds: Option<BoundingBox> = None;
    let mut remaining = max_triangles;
    for occurrence in &read.placements {
        if cancelled() {
            return Ok(None);
        }
        if remaining == 0 {
            return Err("The STEP preview exceeds its triangle limit.".into());
        }
        let body = read.bodies.get(occurrence.body).ok_or("The STEP occurrence does not name an imported body.")?;
        let body = body.transformed(&occurrence.transform).and_then(|body| body.transformed(&transform)).map_err(|error| error.to_string())?;
        if cancelled() {
            return Ok(None);
        }
        let body_bounds = body.bounding_box().map_err(|error| error.to_string())?;
        let Some(mesh) = body.tessellate_bounded(DISPLAY_CHORD_NM, remaining, cancelled).map_err(|error| {
            if error.message().contains("triangle limit") { "The STEP preview exceeds its triangle limit.".to_owned() } else { error.to_string() }
        })?
        else {
            return Ok(None);
        };
        remaining = remaining.checked_sub(mesh.triangles.len()).ok_or("The STEP preview exceeds its triangle limit.")?;
        if mesh.positions_nm.len() > mesh.triangles.len() * 3 {
            return Err("The STEP preview contains an incomplete face at display precision.".into());
        }
        for (index, &indices) in mesh.triangles.iter().enumerate() {
            if index.is_multiple_of(VALIDATION_BATCH) && cancelled() {
                return Ok(None);
            }
            if !usable_triangle(&mesh, indices) {
                return Err("The STEP preview contains an incomplete face at display precision.".into());
            }
        }
        bounds = Some(bounds.map_or(body_bounds, |bounds| bounds.union(&body_bounds)));
        meshes.push(mesh);
    }
    Ok(Some(Preview {
        source: Geometry { kind: GeometryKind::Step, sha256: format!("{:x}", Sha256::digest(bytes)), size_bytes: bytes.len() as u64 },
        board_transform: transform,
        occurrences: read.placements,
        bounds: bounds.ok_or("No supported bodies were placed in the STEP preview.")?,
        meshes,
    }))
}

/// Check the native nanometre grid before either renderer sees the mesh. Wide arithmetic keeps
/// the cross product exact for the geometry provider's coordinate range (±10¹² nm).
fn usable_triangle(mesh: &BoardMesh, [a, b, c]: [u32; 3]) -> bool {
    let (Some(a), Some(b), Some(c)) = (mesh.positions_nm.get(a as usize), mesh.positions_nm.get(b as usize), mesh.positions_nm.get(c as usize))
    else {
        return false;
    };
    let [ux, uy, uz] = std::array::from_fn(|axis| i128::from(b[axis]) - i128::from(a[axis]));
    let [vx, vy, vz] = std::array::from_fn(|axis| i128::from(c[axis]) - i128::from(a[axis]));
    ux * vy != uy * vx || ux * vz != uz * vx || uy * vz != uz * vy
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use pcbcraft_geometry::{Body, read_step, write_step};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Check both exact and rendered bounds of the synthetic 100 × 60 × 20 mm enclosure.
    #[test]
    fn step_enclosure_box_imports_at_the_stated_board_transform() {
        const MM: i64 = 1_000_000;
        // The brief's 1 µm round-trip criterion is not a fabrication tolerance.
        const MAX_ERROR_NM: u64 = 1_000;
        let box_body = Body::cuboid("Enclosure", [0; 3], [100 * MM, 60 * MM, 20 * MM]).unwrap();
        let bytes = write_step("synthetic enclosure", &[box_body]).unwrap();
        let preview = preview(&bytes, Placement { y_up: true, offset_nm: [8 * MM, 24 * MM, 2 * MM] }).unwrap();
        let expected = BoundingBox { min_nm: [8 * MM, 4 * MM, 2 * MM], max_nm: [108 * MM, 24 * MM, 62 * MM] };
        assert!(preview.bounds.max_deviation_nm(&expected) <= MAX_ERROR_NM, "{:?}", preview.bounds);
        assert_eq!(preview.source.sha256, format!("{:x}", Sha256::digest(&bytes)));
        assert_eq!(preview.source.size_bytes, bytes.len() as u64);
        assert_eq!(preview.board_transform.translation_nm, [8 * MM, 24 * MM, 2 * MM]);
        assert_eq!(preview.occurrences.len(), 1);
        assert_eq!(preview.occurrences[0].body, 0);
        assert_eq!(preview.meshes.len(), 1);
        let mesh = &preview.meshes[0];
        assert!(mesh.triangles.len() >= 12);
        let min_nm = std::array::from_fn(|axis| mesh.positions_nm.iter().map(|p| p[axis]).min().unwrap());
        let max_nm = std::array::from_fn(|axis| mesh.positions_nm.iter().map(|p| p[axis]).max().unwrap());
        assert!(BoundingBox { min_nm, max_nm }.max_deviation_nm(&expected) <= MAX_ERROR_NM);
    }

    /// Reject mixed supported/unsupported solids and enforce the limit before decoding bytes.
    #[test]
    fn step_enclosure_rejects_partial_import_and_oversize_input() {
        let one = Body::cuboid("First", [0; 3], [1_000_000; 3]).unwrap();
        let two = Body::cuboid("Second", [3_000_000, 0, 0], [1_000_000; 3]).unwrap();
        let edited = String::from_utf8(write_step("two boxes", &[one, two]).unwrap()).unwrap().replacen("=PLANE(", "=UNKNOWN_SURFACE(", 1);
        let read = read_step(edited.as_bytes()).unwrap();
        assert_eq!((read.bodies.len(), read.refused.len()), (1, 1));
        let error = preview(edited.as_bytes(), Placement::default()).unwrap_err();
        assert!(error.contains("refused 1 item(s)") && error.contains("UNKNOWN_SURFACE"), "{error}");
        assert!(preview(&vec![0; MAX_STEP_BYTES + 1], Placement::default()).unwrap_err().contains("8 MiB"));
    }

    /// A pin cut at an angle has an edge with no closed-form curve on its side. The other 3D views
    /// fit that edge within the file's tolerance, so the reference must load too.
    #[test]
    fn step_enclosure_loads_solids_that_need_fitted_edge_trims() {
        let pin: &[u8] = include_bytes!("../../geometry/tests/fixtures/step-fitted/slanted_pin.step");
        assert_eq!(read_step(pin).unwrap().refused.len(), 1, "the exact reader still refuses it");
        let shown = preview(pin, Placement::default()).unwrap();
        assert_eq!(shown.meshes.len(), 1);
        // Radius 1 mm about Z, cut at 30 degrees through Z = 3 mm.
        let top = 3_000_000 + (1_000_000.0 * 30_f64.to_radians().tan()).round() as i64;
        let expected = BoundingBox { min_nm: [-1_000_000, -1_000_000, 0], max_nm: [1_000_000, 1_000_000, top] };
        assert!(shown.bounds.max_deviation_nm(&expected) <= 1_000, "{:?}", shown.bounds);
    }

    /// Geometry the reader has no decoder for refuses the file instead of disappearing from it.
    #[test]
    fn step_enclosure_refuses_unsupported_geometry_beside_a_supported_solid() {
        let text = include_str!("../../geometry/tests/fixtures/step/box.step");
        assert_eq!(preview(text.as_bytes(), Placement::default()).unwrap().meshes.len(), 1);
        for item in ["TESSELLATED_SOLID('mesh',(),$)", "EXTRUDED_AREA_SOLID('extrusion',$,$,$,1.)"] {
            let mixed = text
                .replace("('box',(#159,#167),#9)", "('box',(#159,#900,#167),#9)")
                .replace("#169=SHAPE_DEFINITION", &format!("#900={item};\n#169=SHAPE_DEFINITION"));
            let error = preview(mixed.as_bytes(), Placement::default()).unwrap_err();
            let name = item.split('(').next().unwrap();
            assert!(error.contains("refused 1 item(s)") && error.contains("#900") && error.contains(name), "{error}");
        }
    }

    /// Cancellation stops decoding/tessellation cleanly and returns `Ok(None)`; body and placement
    /// bounds are enforced before full decoding and expansion, and triangle bounds during
    /// tessellation before and after welding.
    #[test]
    fn step_enclosure_enforces_cancellation_and_pre_weld_bounds() {
        let one = Body::cuboid("First", [0; 3], [1_000_000; 3]).unwrap();
        let two = Body::cuboid("Second", [3_000_000, 0, 0], [1_000_000; 3]).unwrap();
        let bytes = write_step("two boxes", &[one, two]).unwrap();

        // Immediate cancellation skips decoding entirely.
        assert!(preview_cancellable(&bytes, Placement::default(), &|| true).unwrap().is_none());

        // Mid-pipeline cancellation stops between bounded steps and returns `Ok(None)`.
        let checks = AtomicUsize::new(0);
        let stopped = preview_cancellable(&bytes, Placement::default(), &|| checks.fetch_add(1, Ordering::Relaxed) >= 4).unwrap();
        assert!(stopped.is_none());
        assert!(checks.load(Ordering::Relaxed) >= 5);

        // Over-cap body count is rejected before decoding solids.
        let body_error = preview_with_limits(&bytes, Placement::default(), 1, MAX_TRIANGLES, &|| false).unwrap_err();
        assert!(body_error.contains("at most 1 bodies or occurrences"), "{body_error}");

        // Over-cap triangle count is rejected before welding a single 12-triangle cuboid.
        let single_box = write_step("one box", &[Body::cuboid("Box", [0; 3], [1_000_000; 3]).unwrap()]).unwrap();
        let tri_error = preview_with_limits(&single_box, Placement::default(), MAX_BODIES, 11, &|| false).unwrap_err();
        assert!(tri_error.contains("triangle limit"), "{tri_error}");

        // Over-cap bodies (>128) are rejected before full decoding and placement expansion.
        let mut many_bodies = Vec::with_capacity(MAX_BODIES + 1);
        for index in 0..=MAX_BODIES {
            many_bodies.push(Body::cuboid(format!("B{index}"), [index as i64 * 2_000_000, 0, 0], [1_000_000; 3]).unwrap());
        }
        let over_cap = write_step("many", &many_bodies).unwrap();
        assert!(over_cap.len() < MAX_STEP_BYTES);
        let cap_error = preview(&over_cap, Placement::default()).unwrap_err();
        assert!(cap_error.contains("at most 128 bodies or occurrences"), "{cap_error}");
    }

    /// Verify occurrence identity and order independently of scene placement and mesh bounds.
    #[test]
    fn step_enclosure_keeps_repeated_occurrences_in_the_board_frame() {
        use pcbcraft_geometry::{AssemblyPart, Occurrence, write_step_assembly};
        let body = Body::cuboid("Block", [0; 3], [1_000_000; 3]).unwrap();
        let parts = [AssemblyPart { name: "Block", bodies: &[&body] }];
        let uses = [
            Occurrence { part: 0, name: "left", transform: Transform::IDENTITY },
            Occurrence { part: 0, name: "right", transform: Transform::translation([3_000_000, 0, 0]) },
        ];
        let bytes = write_step_assembly("Pair", &parts, &uses).unwrap();
        let placed = preview(&bytes, Placement { offset_nm: [2_000_000, 0, 0], ..Placement::default() }).unwrap();
        assert_eq!(placed.meshes.len(), 2);
        assert_eq!(placed.occurrences.len(), 2);
        for (index, occurrence) in placed.occurrences.iter().enumerate() {
            assert_eq!(occurrence.body, 0);
            assert_eq!(occurrence.transform, uses[index].transform);
            let left = placed.meshes[index].positions_nm.iter().map(|p| p[0]).min().unwrap();
            assert_eq!(left, 2_000_000 + occurrence.transform.translation_nm[0]);
        }
        assert!(preview_with_limits(&bytes, Placement::default(), 1, MAX_TRIANGLES, &|| false).unwrap_err().contains("occurrences"));
    }

    /// Release-profile samples of single uncancellable steps under the preview caps:
    /// (1) `p21::parse` near the 8 MiB file cap, (2) per-body B-rep decode and single-body
    /// tessellation (`plan` + `welded`) near the 150,000-triangle cap, and (3) a 128-occurrence
    /// assembly preview.
    #[cfg(not(debug_assertions))]
    #[test]
    fn step_enclosure_release_worst_step_timings() {
        use pcbcraft_geometry::{
            AssemblyPart, Occurrence,
            substrate::{BoardPoint, OutlinePath, RoundDrill, build},
        };
        use std::time::Instant;

        // 1. Measure single uncancellable p21::parse on a ~7.95 MiB entity-heavy STEP file.
        let seed_box = Body::cuboid("Seed", [0; 3], [10_000_000; 3]).unwrap();
        let base_step = String::from_utf8(write_step("parse_bench", &[seed_box]).unwrap()).unwrap();
        let endsec = base_step.rfind("ENDSEC;").unwrap();
        let mut padded = String::with_capacity(MAX_STEP_BYTES);
        padded.push_str(&base_step[..endsec]);
        let mut entity_id: u64 = 100_000;
        while padded.len() + 64 < MAX_STEP_BYTES - (base_step.len() - endsec) - 1024 {
            use std::fmt::Write;
            let _ = writeln!(padded, "#{entity_id}=CARTESIAN_POINT('P',(1.0,2.0,3.0));");
            entity_id += 1;
        }
        padded.push_str(&base_step[endsec..]);
        let padded_bytes = padded.as_bytes();
        assert!(padded_bytes.len() <= MAX_STEP_BYTES && padded_bytes.len() > 7 * 1024 * 1024);
        // Cancel immediately after p21::parse returns (check #0 in read_step_bounded, #1 before parse, #2 right after parse).
        let parse_checks = AtomicUsize::new(0);
        let t_parse = Instant::now();
        let parsed = read_step_bounded(padded_bytes, StepReadLimits { max_bodies: Some(MAX_BODIES), max_placements: Some(MAX_BODIES) }, &|| {
            parse_checks.fetch_add(1, Ordering::Relaxed) >= 2
        })
        .unwrap();
        let parse_ms = t_parse.elapsed().as_secs_f64() * 1000.0;
        assert!(parsed.is_none(), "expected cancellation right after p21::parse");
        println!("BENCH p21_parse: bytes={} extra_entities={} elapsed_ms={parse_ms:.2}", padded_bytes.len(), entity_id - 100_000,);

        // 2a. Measure single-body B-rep decode and single-body tessellate_bounded near the
        // 150,000-triangle cap (8x8 = 64 round holes of diameter 600 mm on a 10 m x 10 m plate).
        const MM: i64 = 1_000_000;
        let outline = vec![OutlinePath {
            points: vec![BoardPoint([0, 0]), BoardPoint([10_000 * MM, 0]), BoardPoint([10_000 * MM, 10_000 * MM]), BoardPoint([0, 10_000 * MM])],
            closed: true,
        }];
        let mut drills = Vec::with_capacity(64);
        for row in 0..8 {
            for col in 0..8 {
                drills.push(RoundDrill { center: BoardPoint([(800 + col * 1_200) * MM, (800 + row * 1_200) * MM]), diameter_nm: 600 * MM });
            }
        }
        let plate = build(&outline, &drills, 20 * MM).unwrap();
        let plate_step = write_step("dense_plate_64", &[plate]).unwrap();
        assert!(plate_step.len() <= MAX_STEP_BYTES);

        let t_decode = Instant::now();
        let read = read_step_bounded(&plate_step, StepReadLimits { max_bodies: Some(MAX_BODIES), max_placements: Some(MAX_BODIES) }, &|| false)
            .unwrap()
            .unwrap();
        let decode_ms = t_decode.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(read.bodies.len(), 1);

        let t_tess = Instant::now();
        let mesh = read.bodies[0].tessellate_bounded(DISPLAY_CHORD_NM, MAX_TRIANGLES, &|| false).unwrap().unwrap();
        let tess_ms = t_tess.elapsed().as_secs_f64() * 1000.0;
        println!(
            "BENCH single_body_dense: step_bytes={} holes=64 triangles={} vertices={} decode_ms={decode_ms:.2} tessellate_ms={tess_ms:.2}",
            plate_step.len(),
            mesh.triangles.len(),
            mesh.positions_nm.len(),
        );
        assert!(mesh.triangles.len() >= 25_000 && mesh.triangles.len() <= MAX_TRIANGLES, "unexpected triangle count {}", mesh.triangles.len());

        // 2b. Measure single-body over-cap rejection before welding (12x12 = 144 round holes).
        let mut dense_drills = Vec::with_capacity(144);
        for row in 0..12 {
            for col in 0..12 {
                dense_drills.push(RoundDrill { center: BoardPoint([(600 + col * 800) * MM, (600 + row * 800) * MM]), diameter_nm: 600 * MM });
            }
        }
        let over_plate = build(&outline, &dense_drills, 20 * MM).unwrap();
        let over_step = write_step("dense_plate_144", &[over_plate]).unwrap();
        assert!(over_step.len() <= MAX_STEP_BYTES);
        let t_over_decode = Instant::now();
        let over_read = read_step_bounded(&over_step, StepReadLimits { max_bodies: Some(MAX_BODIES), max_placements: Some(MAX_BODIES) }, &|| false)
            .unwrap()
            .unwrap();
        let over_decode_ms = t_over_decode.elapsed().as_secs_f64() * 1000.0;
        let t_over_reject = Instant::now();
        let over_err = over_read.bodies[0].tessellate_bounded(DISPLAY_CHORD_NM, MAX_TRIANGLES, &|| false).unwrap_err();
        let over_reject_ms = t_over_reject.elapsed().as_secs_f64() * 1000.0;
        println!(
            "BENCH single_body_over_cap: step_bytes={} holes=144 decode_ms={over_decode_ms:.2} reject_ms={over_reject_ms:.2} err={}",
            over_step.len(),
            over_err,
        );
        assert!(over_err.to_string().contains("150000"), "unexpected error: {over_err}");

        // 3. Measure 128-occurrence assembly preview near the occurrence and triangle limits.
        let unit_outline = vec![OutlinePath {
            points: vec![BoardPoint([0, 0]), BoardPoint([400 * MM, 0]), BoardPoint([400 * MM, 400 * MM]), BoardPoint([0, 400 * MM])],
            closed: true,
        }];
        let unit_drills = vec![RoundDrill { center: BoardPoint([200 * MM, 200 * MM]), diameter_nm: 250 * MM }];
        let unit_body = build(&unit_outline, &unit_drills, 10 * MM).unwrap();
        let parts = [AssemblyPart { name: "Panel", bodies: &[&unit_body] }];
        let occ_names: Vec<String> = (0..MAX_BODIES).map(|i| format!("Occ{i}")).collect();
        let occurrences: Vec<Occurrence<'_>> = occ_names
            .iter()
            .enumerate()
            .map(|(i, name)| Occurrence {
                part: 0,
                name,
                transform: Transform { axes: Transform::IDENTITY.axes, translation_nm: [(i as i64) * 500 * MM, 0, 0] },
            })
            .collect();
        let asm_bytes = pcbcraft_geometry::write_step_assembly("assembly_128", &parts, &occurrences).unwrap();
        assert!(asm_bytes.len() <= MAX_STEP_BYTES);
        let t_asm = Instant::now();
        let asm_preview = preview(&asm_bytes, Placement::default()).unwrap();
        let asm_ms = t_asm.elapsed().as_secs_f64() * 1000.0;
        let asm_tris: usize = asm_preview.meshes.iter().map(|m| m.triangles.len()).sum();
        println!(
            "BENCH assembly_128: step_bytes={} occurrences={} total_triangles={} total_ms={asm_ms:.2}",
            asm_bytes.len(),
            asm_preview.meshes.len(),
            asm_tris,
        );
        assert_eq!(asm_preview.meshes.len(), MAX_BODIES);
        assert!(asm_tris <= MAX_TRIANGLES);
    }
}
