use super::*;
use crate::guard::guard;

/// The round-trip tolerance for bounding boxes: one micrometre.
const ROUND_TRIP_TOLERANCE_NM: u64 = 1_000;

/// A 12.5 x 8 x 1.6 mm block named `Block` off the origin, and the box it must have.
fn block() -> (Body, BoundingBox) {
    let origin = [-2_000_000, 3_500_000, 0];
    let size = [12_500_000, 8_000_000, 1_600_000];
    let expected = BoundingBox { min_nm: origin, max_nm: [10_500_000, 11_500_000, 1_600_000] };
    (Body::cuboid("Block", origin, size).unwrap(), expected)
}

/// The error codes keep the names that command replies rely on.
#[test]
fn error_codes_keep_their_names() {
    let names: Vec<&str> = [
        ErrorCode::InvalidParams,
        ErrorCode::ModelUnreadable,
        ErrorCode::ModelUnsupportedEntity,
        ErrorCode::OperationFailed,
        ErrorCode::KernelUnavailable,
        ErrorCode::KernelInternal,
    ]
    .into_iter()
    .map(ErrorCode::as_str)
    .collect();
    assert_eq!(
        names,
        ["invalid_params", "model_unreadable", "model_unsupported_entity", "operation_failed", "kernel_unavailable", "kernel_internal"]
    );
}

/// A block written as AP242 and read back keeps its name and its box within one micrometre.
#[test]
fn cuboid_round_trips_through_step_within_one_micrometre() {
    let (body, expected) = block();
    assert!(body.bounding_box().unwrap().max_deviation_nm(&expected) <= ROUND_TRIP_TOLERANCE_NM);

    let bytes = write_step("fixture", &[body]).unwrap();
    let text = std::str::from_utf8(&bytes).unwrap();
    assert!(text.starts_with("ISO-10303-21;"));
    assert!(text.contains("AP242_MANAGED_MODEL_BASED_3D_ENGINEERING_MIM_LF"));
    assert!(text.contains("MANIFOLD_SOLID_BREP('Block'"));

    let read = read_step(&bytes).unwrap();
    assert!(read.refused.is_empty(), "{:?}", read.refused);
    assert_eq!(read.bodies.len(), 1);
    assert_eq!(read.bodies[0].name(), "Block");
    let back = read.bodies[0].bounding_box().unwrap();
    assert!(back.max_deviation_nm(&expected) <= ROUND_TRIP_TOLERANCE_NM, "{back:?} against {expected:?}");
}

/// Overlapping drills and slots are cut as one opening: the board keeps its box, the openings
/// are open together, and a tilted pair that the kernel's own union broke still builds (#1962).
#[test]
fn overlapping_drills_and_slots_build_a_substrate() {
    use substrate::{BoardPoint, OutlinePath, RoundDrill, SlotDrill};
    let mm = NM_PER_MM;
    let outline = OutlinePath { points: [[0, 0], [30 * mm, 0], [30 * mm, 20 * mm], [0, 20 * mm]].map(BoardPoint).to_vec(), closed: true };
    let drill = |x, y, diameter_nm| RoundDrill { center: BoardPoint([x, y]), diameter_nm };
    let drills = [
        drill(14_811_095, 11_438_905, 200_000),
        drill(14_705_030, 11_544_970, 200_000),
        // One hole inside another, and one that crosses the slot's side.
        drill(5 * mm, 5 * mm, mm),
        drill(5 * mm + 100_000, 5 * mm, 300_000),
        drill(22 * mm, 5 * mm + 600_000, 800_000),
    ];
    let slot = SlotDrill { ends: [BoardPoint([20 * mm, 5 * mm]), BoardPoint([24 * mm, 5 * mm])], width_nm: mm };
    let body = substrate::build_with_slots(std::slice::from_ref(&outline), &drills, &[slot], 1_600_000).unwrap();
    let expected = BoundingBox { min_nm: [0; 3], max_nm: [30 * mm, 20 * mm, 1_600_000] };
    assert!(body.bounding_box().unwrap().max_deviation_nm(&expected) <= ROUND_TRIP_TOLERANCE_NM);

    let mesh = substrate::tessellate(&body, 100).unwrap();
    // The top face's area is the outline less the union of the openings.
    let top: f64 = mesh
        .triangles
        .iter()
        .map(|triangle| triangle.map(|index| mesh.positions_nm[index as usize]))
        .filter(|corners| corners.iter().all(|corner| corner[2] == 1_600_000))
        .map(|[a, b, c]| ((b[0] - a[0]) as f64 * (c[1] - a[1]) as f64 - (b[1] - a[1]) as f64 * (c[0] - a[0]) as f64).abs() / 2e12)
        .sum();
    let circle = |diameter: f64| std::f64::consts::PI * diameter * diameter / 4.0;
    // The area two circles of radius `r` share when their centres are `d` apart.
    let lens = |r: f64, d: f64| 2.0 * r * r * (d / (2.0 * r)).acos() - d / 2.0 * (4.0 * r * r - d * d).sqrt();
    // The part of the last drill beyond the slot's straight side, 0.1 mm below its centre.
    let (r, h) = (0.4_f64, 0.1_f64);
    let beyond = circle(0.8) - (r * r * (h / r).acos() - h * (r * r - h * h).sqrt());
    let openings = 2.0 * circle(0.2) - lens(0.1, 0.106_065 * 2.0_f64.sqrt()) + circle(1.0) + circle(1.0) + 4.0 + beyond;
    assert!((top - (600.0 - openings)).abs() < 0.003, "{top} mm² of board, expected {}", 600.0 - openings);
}

/// Overlapping drills too small for the kernel are refused with their centres; a refusal that no
/// overlap caused names none.
#[test]
fn a_refused_overlap_names_its_drills() {
    use substrate::{BoardPoint, OutlinePath, RoundDrill};
    let mm = NM_PER_MM;
    let outline = OutlinePath { points: [[0, 0], [10 * mm, 0], [10 * mm, 10 * mm], [0, 10 * mm]].map(BoardPoint).to_vec(), closed: true };
    let centers = [BoardPoint([5 * mm, 5 * mm]), BoardPoint([5 * mm + 2, 5 * mm])];
    let drills = centers.map(|center| RoundDrill { center, diameter_nm: 4 });
    let error = substrate::build(std::slice::from_ref(&outline), &drills, mm).unwrap_err();
    assert_eq!(error.openings(), centers, "{error}");

    let everything = RoundDrill { center: BoardPoint([5 * mm, 5 * mm]), diameter_nm: 20 * mm };
    let error = substrate::build(&[outline], &[everything], mm).unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidParams);
    assert!(error.openings().is_empty());
}

/// Both bodies of a part read back by name, in the order written, in either order.
#[test]
fn every_body_of_a_part_reads_back() {
    let (first, _) = block();
    let second = Body::cuboid("Spacer", [20_000_000, 0, 0], [3_000_000, 3_000_000, 5_000_000]).unwrap();
    let bytes = write_step("fixture", &[first, second]).unwrap();
    let read = read_step(&bytes).unwrap();
    // The reader keeps the file's entity order, which is the order the bodies were written in.
    let names: Vec<&str> = read.bodies.iter().map(Body::name).collect();
    assert_eq!(names, ["Block", "Spacer"]);
    assert!(read.refused.is_empty());

    let (first, _) = block();
    let second = Body::cuboid("Spacer", [20_000_000, 0, 0], [3_000_000, 3_000_000, 5_000_000]).unwrap();
    let read = read_step(&write_step("fixture", &[second, first]).unwrap()).unwrap();
    let names: Vec<&str> = read.bodies.iter().map(Body::name).collect();
    assert_eq!(names, ["Spacer", "Block"]);
}

/// Writing the same bodies twice gives the same bytes, and the header's time stamp is empty, so
/// the bytes do not depend on when they were written.
#[test]
fn writing_the_same_bodies_twice_gives_the_same_bytes() {
    let (body, _) = block();
    let bodies = [body];
    let bytes = write_step("fixture", &bodies).unwrap();
    assert_eq!(bytes, write_step("fixture", &bodies).unwrap());
    // FILE_NAME(name, time_stamp, ...): two writes in the same second would match even with a clock.
    let text = std::str::from_utf8(&bytes).unwrap();
    assert!(text.contains("FILE_NAME('fixture','',"), "{text}");
}

/// A panic inside or outside the kernel's own guard is `kernel_internal`, and the kernel keeps working.
#[test]
fn a_kernel_panic_is_reported_as_kernel_internal() {
    let error = kernel_crash_test().unwrap_err();
    assert_eq!(error.code(), ErrorCode::KernelInternal);
    // solidcore's crash test panics with this text; only the panic, reported, carries it.
    assert!(error.message().contains("an internal error in the kernel"), "{error}");

    // A panic outside solidcore's own session guard, as in the STEP reader, is caught here.
    let error = guard("probe", || -> Result<()> { panic!("probe failure") }).unwrap_err();
    assert_eq!(error.code(), ErrorCode::KernelInternal);
    assert_eq!(error.message(), "probe: probe failure");

    // The kernel still works after both panics.
    let (body, expected) = block();
    assert!(body.bounding_box().unwrap().max_deviation_nm(&expected) <= ROUND_TRIP_TOLERANCE_NM);
}

/// Bytes that are not UTF-8, text that is not STEP and an empty input are `model_unreadable`.
#[test]
fn unreadable_bytes_are_model_unreadable() {
    // The message names the check that refused each input.
    let inputs: [(&[u8], &str); 3] = [
        (b"\xff\xfe\x00", "STEP text is not UTF-8"),
        (b"not a STEP file", "not a STEP file (no ISO-10303-21 header)"),
        (b"", "STEP syntax error at line 1: expected a keyword"),
    ];
    for (bytes, reason) in inputs {
        let error = read_step(bytes).unwrap_err();
        assert_eq!(error.code(), ErrorCode::ModelUnreadable, "{bytes:?}: {error}");
        assert!(error.message().contains(reason), "{bytes:?}: {error}");
    }
}

/// A STEP file with no solid item reads as no bodies and no refusals.
#[test]
fn a_file_without_solids_reads_as_empty() {
    let read = read_step(b"ISO-10303-21;DATA;#1=CARTESIAN_POINT('',(0.,0.,0.));ENDSEC;END-ISO-10303-21;").unwrap();
    assert!(read.bodies.is_empty());
    assert!(read.refused.is_empty());
}

/// A solid on a surface entity the reader does not know is refused alone, with its own entity
/// number and the surface's name: the other solid of the part is read and placed where it was
/// written.
#[test]
fn an_unsupported_surface_refuses_only_its_solid() {
    let (first, first_box) = block();
    let second_box = BoundingBox { min_nm: [20_000_000, 0, 0], max_nm: [21_000_000, 1_000_000, 1_000_000] };
    let second = Body::cuboid("Second", second_box.min_nm, [1_000_000; 3]).unwrap();
    let bytes = write_step("fixture", &[first, second]).unwrap();
    // The same file with its planes intact reads, so only the unknown surface refuses the solid.
    let intact = read_step(&bytes).unwrap();
    assert_eq!((intact.bodies.len(), intact.refused.len()), (2, 0));
    let text = String::from_utf8(bytes).unwrap();
    let planes: Vec<&str> = text.lines().filter(|line| line.contains("=PLANE(")).collect();
    assert_eq!(planes.len(), 12);
    // One face of the second solid only: the planes at x = 20 mm and beyond are its own, the
    // block's end at 10.5 mm.
    let theirs: Vec<&str> = planes.iter().copied().filter(|line| plane_origin_x_mm(&text, line) >= 20.0).collect();
    assert_eq!(theirs.len(), 6);
    let edited = text.replacen(theirs[0], &theirs[0].replacen("=PLANE(", "=UNKNOWN_SURFACE(", 1), 1);
    let second_solid = solid_lines(&edited).into_iter().find(|s| s.2 == "Second").unwrap().0;
    let read = read_step(edited.as_bytes()).unwrap();
    assert_eq!(read.refused.len(), 1);
    assert_eq!(read.refused[0].code, ErrorCode::ModelUnsupportedEntity, "{}", read.refused[0].message);
    assert!(read.refused[0].message.contains("not supported yet: surface UNKNOWN_SURFACE"), "{}", read.refused[0].message);
    assert_eq!(read.refused[0].entity, second_solid, "{}", read.refused[0].message);
    assert_eq!(read.bodies.len(), 1);
    assert_eq!(read.bodies[0].name(), "Block", "the solid left whole is the one read");
    assert_eq!(read.placements.len(), 1, "a refused solid is not placed");
    let kept = read.bounding_box().unwrap().unwrap();
    assert!(kept.max_deviation_nm(&first_box) <= ROUND_TRIP_TOLERANCE_NM, "the block, where it was written: {kept:?}");
    assert!(kept.max_deviation_nm(&second_box) > ROUND_TRIP_TOLERANCE_NM);
}

/// The x coordinate, in millimetres, of the origin of the plane on `line` of `text`, which writes
/// one entity a line: `#n=PLANE('',#axis);`, `#axis=AXIS2_PLACEMENT_3D('',#point,..);` and
/// `#point=CARTESIAN_POINT('',(x,y,z));`.
fn plane_origin_x_mm(text: &str, line: &str) -> f64 {
    let first_reference =
        |line: &str| line.split_once('=').unwrap().1.split_once('#').unwrap().1.split(|c: char| !c.is_ascii_digit()).next().unwrap().to_owned();
    let entity = |id: &str| text.lines().find(|l| l.starts_with(&format!("#{id}="))).unwrap().to_owned();
    let axis = entity(&first_reference(line));
    let point = entity(&first_reference(&axis));
    point.split_once("',(").unwrap().1.split(',').next().unwrap().parse().unwrap()
}

/// Non-positive sizes, out-of-range corners and an empty write are `invalid_params`.
#[test]
fn bad_arguments_are_refused_before_the_kernel() {
    // Each call differs from an accepted one in one argument only, so only that argument's check
    // can refuse it, and the message names which check did.
    let mm = NM_PER_MM;
    let refused_for = |result: Result<Body>, reason: &str| {
        let error = result.unwrap_err();
        assert_eq!(error.code(), ErrorCode::InvalidParams, "{error}");
        assert!(error.message().contains(reason), "{error}");
    };
    assert!(Body::cuboid("x", [0; 3], [mm; 3]).is_ok());
    refused_for(Body::cuboid("x", [0; 3], [0, mm, mm]), "every cuboid size must be positive");
    refused_for(Body::cuboid("x", [0; 3], [mm, -mm, mm]), "every cuboid size must be positive");
    // The least corner is in range; only the far corner, one nanometre past the end, is not.
    assert!(Body::cuboid("x", [MAX_LENGTH_NM - mm, 0, 0], [mm; 3]).is_ok());
    refused_for(Body::cuboid("x", [MAX_LENGTH_NM - mm + 1, 0, 0], [mm; 3]), "a coordinate lies outside the supported range");
    refused_for(Body::cuboid("x", [i64::MAX, 0, 0], [mm; 3]), "cuboid corner overflows");

    let (body, _) = block();
    assert!(write_step("fixture", &[body]).is_ok());
    let error = write_step("fixture", &[]).unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidParams);
    assert!(error.message().contains("there are no bodies to write"), "{error}");
}

/// Millimetres convert to nanometres with one rounding, and non-finite or huge values are refused.
#[test]
fn millimetre_conversion_rounds_once_to_the_nanometre() {
    assert_eq!(point_nm(point_mm([1, -2_540_001, MAX_LENGTH_NM]).unwrap()).unwrap(), [1, -2_540_001, MAX_LENGTH_NM]);
    assert_eq!(point_nm([0.000_000_4, -0.000_000_6, 1.5]).unwrap(), [0, -1, 1_500_000]);
    for mm in [[f64::NAN, 0.0, 0.0], [0.0, f64::INFINITY, 0.0], [0.0, 0.0, f64::NEG_INFINITY], [2e6, 0.0, 0.0]] {
        let error = point_nm(mm).unwrap_err();
        assert_eq!(error.code(), ErrorCode::OperationFailed, "{error}");
        assert!(error.message().contains("the kernel gave a coordinate outside the supported range"), "{error}");
    }
}

/// A transformed copy turns and moves the body without changing the original; a flat or
/// non-finite transform and a translation outside the coordinate range are refused.
#[test]
fn a_transformed_copy_moves_and_leaves_the_original() {
    let (body, expected) = block();
    // A quarter turn about z (x to y, y to -x), then a move.
    let turn = Transform { axes: [[0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]], translation_nm: [1_000_000, 0, 5_000_000] };
    let moved = body.transformed(&turn).unwrap();
    assert_eq!(moved.name(), "Block");
    let turned = BoundingBox { min_nm: [-10_500_000, -2_000_000, 5_000_000], max_nm: [-2_500_000, 10_500_000, 6_600_000] };
    let got = moved.bounding_box().unwrap();
    assert!(got.max_deviation_nm(&turned) <= ROUND_TRIP_TOLERANCE_NM, "{got:?}");
    assert!(body.bounding_box().unwrap().max_deviation_nm(&expected) <= ROUND_TRIP_TOLERANCE_NM);

    let flat = Transform { axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 0.0]], translation_nm: [0; 3] };
    let refused = |transform: Transform, reason: &str| {
        let error = body.transformed(&transform).unwrap_err();
        assert_eq!(error.code(), ErrorCode::InvalidParams, "{error}");
        assert!(error.to_string().contains(reason), "{reason}: {error}");
    };
    refused(flat, "transform: the kernel refused an argument");
    let not_finite = Transform { axes: [[f64::NAN, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], translation_nm: [0; 3] };
    refused(not_finite, "a transform axis is not finite");
    assert!(body.transformed(&Transform::translation([-MAX_LENGTH_NM, 0, MAX_LENGTH_NM])).is_ok());
    refused(Transform::translation([MAX_LENGTH_NM + 1, 0, 0]), "a coordinate lies outside the supported range");
    refused(Transform::translation([0, -MAX_LENGTH_NM - 1, 0]), "a coordinate lies outside the supported range");
}

/// A placement naming a body the read does not hold is `invalid_params` for the placed bodies
/// and the box; without it the read places its body.
#[test]
fn a_placement_of_a_missing_body_is_refused() {
    let (body, _) = block();
    let mut read = read_step(&write_step("fixture", &[body]).unwrap()).unwrap();
    read.placements.push(Placement { body: 1, transform: Transform::IDENTITY });
    for error in [read.placed_bodies().unwrap_err(), read.bounding_box().unwrap_err()] {
        assert_eq!(error.code(), ErrorCode::InvalidParams, "{error}");
        assert!(error.to_string().contains("placement of body 1 out of range"), "{error}");
    }
    read.placements.truncate(1);
    assert_eq!(read.placed_bodies().unwrap().len(), 1);
}

/// A body no product places is placed once by the identity; an empty file has no box.
#[test]
fn bodies_outside_any_assembly_are_placed_once_where_they_are() {
    let (body, expected) = block();
    let read = read_step(&write_step("fixture", &[body]).unwrap()).unwrap();
    assert_eq!(read.placements, [Placement { body: 0, transform: Transform::IDENTITY }]);
    let whole = read.bounding_box().unwrap().unwrap();
    assert!(whole.max_deviation_nm(&expected) <= ROUND_TRIP_TOLERANCE_NM, "{whole:?}");
    assert_eq!(read_step(b"ISO-10303-21;DATA;ENDSEC;END-ISO-10303-21;").unwrap().bounding_box().unwrap(), None);
}

/// The union of two boxes is the smallest box holding both.
#[test]
fn a_union_holds_both_boxes() {
    let a = BoundingBox { min_nm: [0, -5, 2], max_nm: [10, 0, 3] };
    let b = BoundingBox { min_nm: [-1, -2, 4], max_nm: [3, 7, 9] };
    assert_eq!(a.union(&b), BoundingBox { min_nm: [-1, -5, 2], max_nm: [10, 7, 9] });
}

/// Blocks touching either end of the coordinate range are made with exact boxes, and a point at
/// either end converts exactly; one nanometre past either end is refused.
#[test]
fn both_ends_of_the_coordinate_range_are_accepted_and_one_past_is_refused() {
    // One-millimetre blocks: a one-nanometre block a kilometre out is below the kernel's
    // tolerance there, and the kernel refuses its box.
    let mm = NM_PER_MM;
    let top = Body::cuboid("top", [MAX_LENGTH_NM - mm, 0, 0], [mm, mm, mm]).unwrap();
    let bottom = Body::cuboid("bottom", [-MAX_LENGTH_NM, 0, 0], [mm, mm, mm]).unwrap();
    assert_eq!(top.bounding_box().unwrap().max_nm[0], MAX_LENGTH_NM);
    assert_eq!(bottom.bounding_box().unwrap().min_nm[0], -MAX_LENGTH_NM);

    let range = "a coordinate lies outside the supported range";
    for (origin, size) in [([MAX_LENGTH_NM, 0, 0], [1, 1, 1]), ([-MAX_LENGTH_NM - 1, 0, 0], [1, 1, 1])] {
        let error = Body::cuboid("x", origin, size).unwrap_err();
        assert_eq!(error.code(), ErrorCode::InvalidParams, "{error}");
        assert!(error.message().contains(range), "{error}");
    }

    let limit_mm = MAX_LENGTH_NM as f64 / NM_PER_MM as f64;
    let one_nm_mm = 1.0 / NM_PER_MM as f64;
    assert_eq!(point_nm([limit_mm, -limit_mm, 0.0]).unwrap(), [MAX_LENGTH_NM, -MAX_LENGTH_NM, 0]);
    for mm in [[limit_mm + one_nm_mm, 0.0, 0.0], [0.0, -limit_mm - one_nm_mm, 0.0]] {
        let error = point_nm(mm).unwrap_err();
        assert_eq!(error.code(), ErrorCode::OperationFailed, "{error}");
        assert!(error.message().contains("the kernel gave a coordinate outside the supported range"), "{error}");
    }
}

/// The body names read back from one block named `body_name` in a part named `part_name`.
fn names_after_round_trip(part_name: &str, body_name: &str) -> Vec<String> {
    let body = Body::cuboid(body_name, [0; 3], [1_000_000; 3]).unwrap();
    let read = read_step(&write_step(part_name, &[body]).unwrap()).unwrap();
    assert!(read.refused.is_empty(), "{:?}", read.refused);
    read.bodies.iter().map(|b| b.name().to_string()).collect()
}

/// Body and part names survive the round trip, with the writer's rules for empty and suffixed names.
#[test]
fn names_read_back_unchanged() {
    let awkward = "O'Brien \\ bracket Ø 中 🚀";
    assert_eq!(names_after_round_trip("fixture", awkward), [awkward]);
    assert_eq!(names_after_round_trip("fixture", "  padded  "), ["  padded  "]);
    assert_eq!(names_after_round_trip(awkward, ""), [awkward]);
    assert_eq!(names_after_round_trip(awkward, "Block"), ["Block"]);
    assert_eq!(names_after_round_trip("", "Block"), ["Block"]);
    // A body without a name of its own takes its part's name, as Body::name says, and the writer
    // names a part without a name "Part".
    assert_eq!(names_after_round_trip("fixture", ""), ["fixture"]);
    assert_eq!(names_after_round_trip("", ""), ["Part"]);
    // The writer treats the part name as a file name: trailing STEP suffixes go, and a blank
    // result is "Part".
    assert_eq!(names_after_round_trip("board.STEP", ""), ["board"]);
    assert_eq!(names_after_round_trip("board.stp.STEP", ""), ["board"]);
    // `.step` suffixes go first, then `.stp` ones, so a `.step` before a `.stp` stays.
    assert_eq!(names_after_round_trip("board.step.stp", ""), ["board.step"]);
    assert_eq!(names_after_round_trip(".step", ""), ["Part"]);
    assert_eq!(names_after_round_trip("  ", ""), ["Part"]);
}

/// Names with ASCII control characters, which STEP strings cannot carry, are `invalid_params`.
#[test]
fn names_with_control_characters_are_refused() {
    // The other arguments are valid, so only the name can be refused, and the message says so.
    let mm = NM_PER_MM;
    assert!(Body::cuboid("clean", [0; 3], [mm; 3]).is_ok());
    for name in ["tab\there", "line\nbreak", "nul\0", "delete\u{7f}"] {
        let error = Body::cuboid(name, [0; 3], [mm; 3]).unwrap_err();
        assert_eq!(error.code(), ErrorCode::InvalidParams, "{name:?}");
        assert!(error.message().contains("the body name has a control character"), "{name:?}: {error}");
        let (body, _) = block();
        let error = write_step(name, &[body]).unwrap_err();
        assert_eq!(error.code(), ErrorCode::InvalidParams, "{name:?}");
        assert!(error.message().contains("the part name has a control character"), "{name:?}: {error}");
    }
}

/// A kernel failure while making a body's STEP record keeps its code: a caught panic is
/// `kernel_internal`, a refusal is `operation_failed`.
#[test]
fn a_body_record_the_kernel_cannot_make_keeps_its_code() {
    // A valid body cannot be made to fail its record here, so the record step is replaced.
    let bodies = [("Block", ())];
    let emit = |_: &[(&str, ())]| -> Result<String> { Ok(String::new()) };
    // With a record that can be made the write succeeds, so only the record step refuses below,
    // and each message carries its own probe text.
    assert!(kernel::write_with(&bodies, |_| Ok(()), emit).is_ok());
    let caught = kernel::write_with(&bodies, |_| Err(solidcore_ops::Error::Internal("caught probe".into())), emit).unwrap_err();
    assert_eq!(caught.code(), ErrorCode::KernelInternal);
    assert_eq!(caught.message(), "STEP write: caught probe");
    let panicked = kernel::write_with(&bodies, |_| -> solidcore_ops::Result<()> { panic!("panic probe") }, emit).unwrap_err();
    assert_eq!(panicked.code(), ErrorCode::KernelInternal);
    assert_eq!(panicked.message(), "STEP write: panic probe");
    let refused = kernel::write_with(&bodies, |_| Err(solidcore_ops::Error::Unsupported("unsupported probe")), emit).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::OperationFailed);
    assert!(refused.message().starts_with("STEP write: ") && refused.message().contains("unsupported probe"), "{refused}");
}

/// Each `#id=MANIFOLD_SOLID_BREP('name',#shell);` line of a STEP text: id, shell, name.
fn solid_lines(text: &str) -> Vec<(u64, u64, String)> {
    text.lines()
        .filter_map(|line| {
            let (id, body) = line.strip_prefix('#')?.split_once('=')?;
            let rest = body.strip_prefix("MANIFOLD_SOLID_BREP('")?;
            let (name, shell) = rest.rsplit_once("',#")?;
            Some((id.parse().ok()?, shell.strip_suffix(");")?.parse().ok()?, name.to_string()))
        })
        .collect()
}

/// A surface model lists closed-shell references in reverse entity order; the reader expands
/// those shells and returns them in ascending entity-number order.
#[test]
fn a_surface_model_with_shells_out_of_order_reads_back_in_entity_order() {
    let a = Body::cuboid("A", [0; 3], [1_000_000; 3]).unwrap();
    let b = Body::cuboid("B", [20_000_000, 0, 0], [1_000_000; 3]).unwrap();
    let text = String::from_utf8(write_step("fixture", &[a, b]).unwrap()).unwrap();
    let solids = solid_lines(&text);
    assert_eq!(solids.len(), 2, "{text}");
    let face = text
        .lines()
        .find_map(|line| {
            let (id, body) = line.strip_prefix('#')?.split_once('=')?;
            body.starts_with("ADVANCED_FACE(").then(|| id.to_string())
        })
        .unwrap();
    let (first, second) = (&solids[0], &solids[1]);
    let (low, high) = (first.1.min(second.1), first.1.max(second.1));
    // The first solid becomes an open shell of one face, and the second a surface model holding
    // both closed shells, the higher-numbered first, and that open shell. The reader gives the
    // closed shells lowest-numbered first; the first two bodies read are checked.
    let text: Vec<String> = text
        .lines()
        .map(|line| {
            if line.starts_with(&format!("#{}=", first.0)) {
                format!("#{}=OPEN_SHELL('',(#{face}));", first.0)
            } else if line.starts_with(&format!("#{}=", second.0)) {
                format!("#{}=SHELL_BASED_SURFACE_MODEL('',(#{high},#{low},#{}));", second.0, first.0)
            } else {
                line.to_string()
            }
        })
        .collect();
    let read = read_step(text.join("\n").as_bytes()).unwrap();
    assert!(read.bodies.len() >= 2, "{:?} {:?}", read.bodies, read.refused);
    let x_of = |shell: u64| if solids.iter().any(|s| s.1 == shell && s.2 == "A") { 0 } else { 20_000_000 };
    for (body, shell) in read.bodies.iter().zip([low, high]) {
        let min_x = body.bounding_box().unwrap().min_nm[0];
        assert!((min_x - x_of(shell)).abs() <= ROUND_TRIP_TOLERANCE_NM as i64, "{min_x} for shell #{shell}");
    }
}

/// A part placed twice is written once and read back as one body with two placements, each
/// where the assembly put it; a second part keeps its own placement.
#[test]
fn an_assembly_writes_each_part_once_and_places_every_occurrence() {
    let (block, expected) = block();
    let pin = Body::cuboid("Pin", [0; 3], [1_000_000; 3]).unwrap();
    let quarter = Transform { axes: [[0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]], translation_nm: [20_000_000, 0, 0] };
    let parts = [AssemblyPart { name: "block", bodies: &[&block] }, AssemblyPart { name: "pin", bodies: &[&pin] }];
    let occurrences = [
        Occurrence { part: 0, name: "first", transform: Transform::IDENTITY },
        Occurrence { part: 0, name: "second", transform: quarter },
        Occurrence { part: 1, name: "pin", transform: Transform::translation([0, 0, 5_000_000]) },
    ];
    let bytes = write_step_assembly("fixture", &parts, &occurrences).unwrap();
    assert_eq!(bytes, write_step_assembly("fixture", &parts, &occurrences).unwrap());
    let read = read_step(&bytes).unwrap();
    assert_eq!(read.bodies.len(), 2);
    let mut placed: Vec<_> = read.placements.iter().map(|p| (read.bodies[p.body].name().to_owned(), p.transform.translation_nm)).collect();
    placed.sort();
    assert_eq!(placed, [("Block".to_owned(), [0, 0, 0]), ("Block".to_owned(), [20_000_000, 0, 0]), ("Pin".to_owned(), [0, 0, 5_000_000])]);
    let boxes: Vec<_> = read.placed_bodies().unwrap().iter().map(|b| b.bounding_box().unwrap()).collect();
    assert!(boxes.iter().any(|b| b.max_deviation_nm(&expected) <= ROUND_TRIP_TOLERANCE_NM));
    // The quarter turn takes x to y and y to −x: [−11.5, −3.5] mm on X before the 20 mm move.
    let turned = BoundingBox { min_nm: [8_500_000, -2_000_000, 0], max_nm: [16_500_000, 10_500_000, 1_600_000] };
    assert!(boxes.iter().any(|b| b.max_deviation_nm(&turned) <= ROUND_TRIP_TOLERANCE_NM), "{boxes:?}");
}

/// No occurrence, an occurrence of a missing part, a part without bodies and a placement that
/// scales are refused as invalid parameters.
#[test]
fn bad_assemblies_are_refused() {
    let (block, _) = block();
    let parts = [AssemblyPart { name: "block", bodies: &[&block] }];
    let at = |part, transform| [Occurrence { part, name: "o", transform }];
    let scaled = Transform { axes: [[2.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], translation_nm: [0; 3] };
    for (parts, occurrences) in [
        (&parts[..], &[][..]),
        (&parts[..], &at(1, Transform::IDENTITY)[..]),
        (&[AssemblyPart { name: "empty", bodies: &[] }][..], &at(0, Transform::IDENTITY)[..]),
        (&parts[..], &at(0, scaled)[..]),
    ] {
        assert_eq!(write_step_assembly("fixture", parts, occurrences).unwrap_err().code(), ErrorCode::InvalidParams);
    }
}

/// Planar material extrudes between the given heights with its round holes kept, and empty
/// material, a flat or inverted range and a bad name are refused before the kernel runs.
#[test]
fn planar_material_extrudes_between_two_heights() {
    use crate::planar::{Operation, Regions};
    let plate = Regions::polygon(&[[0, 0], [10_000_000, 0], [10_000_000, 4_000_000], [0, 4_000_000]]).unwrap();
    let hole = Regions::circle([5_000_000, 2_000_000], 1_000_000).unwrap();
    let material = plate.boolean(&hole, Operation::Difference).unwrap();
    let slab = Body::extruded("Copper top", &material, 0, 35_000).unwrap();
    assert_eq!(slab.name(), "Copper top");
    let expected = BoundingBox { min_nm: [0, 0, 0], max_nm: [10_000_000, 4_000_000, 35_000] };
    assert!(slab.bounding_box().unwrap().max_deviation_nm(&expected) <= ROUND_TRIP_TOLERANCE_NM);
    let read = read_step(&write_step("slab", &[slab]).unwrap()).unwrap();
    assert_eq!(read.bodies.len(), 1);
    for (regions, bottom, top) in [(&Regions::default(), 0, 1), (&material, 5, 5), (&material, 5, -5)] {
        assert_eq!(Body::extruded("slab", regions, bottom, top).unwrap_err().code(), ErrorCode::InvalidParams);
    }
    assert_eq!(Body::extruded("bad\nname", &material, 0, 1).unwrap_err().code(), ErrorCode::InvalidParams);
}
