use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::*;
use crate::{
    Session, SessionScope,
    board::model_pose::component_pose,
    library::{
        parts::{Alignment, PointNm, SourceFrame},
        sources::{Documents, NativeSource},
    },
    schematic::Point,
};

fn parse_alignment(result: &Value) -> Option<Alignment> {
    if result["alignment"].is_null() { None } else { Some(serde_json::from_value(result["alignment"].clone()).unwrap()) }
}

/// Acceptance test 1: `model.align_face` seats cardinal normals (+Z, -Z, +X, -X, +Y, -Y),
/// an arbitrary tilted normal, `face: "model_min_z"` / `"model_max_z"` / `{"pick": ...}`,
/// and a Y-up + origin_offset SourceFrame face onto Z = 0 within 1 nm, omitting the alignment
/// canonically when the face is already seated.
#[test]
fn align_face_seats_cardinal_tilted_and_source_framed_faces_on_z_zero() {
    let mut session = Session::default();

    // Already seated face (normal = -Z, z = 0) -> canonical null alignment.
    let identity = session
        .execute(ALIGN_FACE, &json!({"point_nm":{"x_nm":1_000_000,"y_nm":-2_000_000,"z_nm":0},"normal":[0.0,0.0,-1.0],"dry_run":true}))
        .unwrap();
    assert!(identity["alignment"].is_null(), "{identity}");
    assert_eq!(identity["normal_error_mdeg"], 0);
    assert_eq!(identity["seated_z_nm"], 0);
    assert_eq!(identity["dry_run"], true);
    assert_eq!(identity["applied"], false);

    // Every cardinal normal + a tilted 45-degree face seats onto Z = 0 with outward normal -> (0, 0, -1).
    let cases: &[([i64; 3], [f64; 3])] = &[
        ([2_000_000, 3_000_000, 1_500_000], [0.0, 0.0, 1.0]),
        ([1_000_000, -500_000, 750_000], [0.0, 1.0, 0.0]),
        ([1_000_000, -500_000, 750_000], [0.0, -1.0, 0.0]),
        ([1_200_000, 400_000, -300_000], [1.0, 0.0, 0.0]),
        ([1_200_000, 400_000, -300_000], [-1.0, 0.0, 0.0]),
        ([2_500_000, 1_000_000, 500_000], [0.0, 1.0, 1.0]),
    ];
    for &(pt, normal) in cases {
        let result =
            session.execute(ALIGN_FACE, &json!({"point_nm":{"x_nm":pt[0],"y_nm":pt[1],"z_nm":pt[2]},"normal":normal,"dry_run":true})).unwrap();
        let alignment = parse_alignment(&result).unwrap();
        alignment.validate().unwrap();
        let tf = alignment.to_transform();
        let seated = tf.apply_point_nm(pt);
        assert!(seated[2].abs() <= 1, "face {pt:?} / {normal:?} not seated: {seated:?}");
        let n_out = tf.apply_vector(normalize(normal).unwrap());
        assert!((n_out[2] + 1.0).abs() < 1e-4, "normal {normal:?} -> {n_out:?}");
        assert!(result["normal_error_mdeg"].as_u64().unwrap() <= 2);
    }

    // `face: "model_min_z"` and `face: {"pick": [0, 0, 1]}` with explicit `model_bounds`.
    let bounds = json!({"min_nm":{"x_nm":-1_000_000,"y_nm":-1_000_000,"z_nm":300_000},"max_nm":{"x_nm":1_000_000,"y_nm":1_000_000,"z_nm":1_800_000}});
    let min_z = session.execute(ALIGN_FACE, &json!({"face":"model_min_z","model_bounds":bounds,"dry_run":true})).unwrap();
    assert_eq!(min_z["seated_z_nm"], 0);
    assert_eq!(parse_alignment(&min_z).unwrap().offset, Some(PointNm { x_nm: 0, y_nm: 0, z_nm: -300_000 }));
    let pick_top = session.execute(ALIGN_FACE, &json!({"face":{"pick":[0.0,0.0,1.0]},"model_bounds":bounds,"dry_run":true})).unwrap();
    assert_eq!(pick_top["seated_z_nm"], 0);
    assert_eq!(pick_top["normal_error_mdeg"], 0);

    // Y-up + origin_offset source frame: a file face at (0, 0.8, 0) with file normal (0, -1, 0)
    // becomes model point (0, 0, 0.45) with model normal (0, 0, -1) after F = T(0, 0, -0.35) * Rx(+90°).
    // Seating it onto Z = 0 needs offset.z = -450_000 nm and zero rotation.
    let sf = json!({"up_axis":"y","origin_offset":{"x_nm":0,"y_nm":0,"z_nm":-350_000}});
    let result = session
        .execute(ALIGN_FACE, &json!({"point_nm":{"x_nm":0,"y_nm":800_000,"z_nm":0},"normal":[0.0,-1.0,0.0],"source_frame":sf,"dry_run":true}))
        .unwrap();
    let alignment = parse_alignment(&result).unwrap();
    assert_eq!(alignment.rotation_mdeg, None);
    assert_eq!(alignment.offset, Some(PointNm { x_nm: 0, y_nm: 0, z_nm: -450_000 }));
    let sf_parsed: SourceFrame = serde_json::from_value(sf).unwrap();
    let composed = model_to_footprint_transform(Some(&alignment), Some(&sf_parsed));
    assert_eq!(composed.apply_point_nm([0, 800_000, 0]), [0, 0, 0]);
}

/// Acceptance test 2: `model.align_face` rejects zero normals and out-of-range offsets, and
/// supports explicit `target_z_nm`, `target_point_nm`, and `in_plane_rotation_mdeg`.
#[test]
fn align_face_rejects_degenerate_normal_and_out_of_range_offset_and_supports_target_point() {
    let mut session = Session::default();

    // Zero normal refused.
    let zero = session.execute(ALIGN_FACE, &json!({"point_nm":{"x_nm":0,"y_nm":0,"z_nm":0},"normal":[0.0,0.0,0.0],"dry_run":true})).unwrap_err();
    assert_eq!(zero.code(), crate::error_codes::ErrorCode::InvalidParams);

    // Resulting offset exceeding ±100 mm refused.
    let overflow = session
        .execute(
            ALIGN_FACE,
            &json!({"point_nm":{"x_nm":0,"y_nm":0,"z_nm":-80_000_000},"normal":[0.0,0.0,-1.0],"target_z_nm":80_000_000,"dry_run":true}),
        )
        .unwrap_err();
    assert_eq!(overflow.code(), crate::error_codes::ErrorCode::InvalidParams);

    // Explicit target_point_nm + 90-degree in-plane rotation aligns both normal and 3D point within 1 nm.
    let result = session
        .execute(
            ALIGN_FACE,
            &json!({
                "point_nm": {"x_nm": 2_000_000, "y_nm": 1_000_000, "z_nm": 500_000},
                "normal": [0.0, 0.0, -1.0],
                "target_point_nm": {"x_nm": 5_000_000, "y_nm": -3_000_000, "z_nm": 250_000},
                "in_plane_rotation_mdeg": 90_000,
                "dry_run": true
            }),
        )
        .unwrap();
    let alignment = parse_alignment(&result).unwrap();
    assert_eq!(alignment.rotation_mdeg, Some(RotationMdeg { x: 0, y: 0, z: 90_000 }));
    let landed = alignment.to_transform().apply_point_nm([2_000_000, 1_000_000, 500_000]);
    assert_eq!(landed, [5_000_000, -3_000_000, 250_000]);
}

#[test]
fn align_face_rejects_conflicting_points_and_normals() {
    let mut session = Session::default();
    let point = json!({"x_nm": 2_000_000, "y_nm": 1_000_000, "z_nm": 0});
    let target = json!({"x_nm": 5_000_000, "y_nm": -3_000_000, "z_nm": 0});
    let bounds = json!({"min_nm": {"x_nm": 0, "y_nm": 0, "z_nm": 0}, "max_nm": {"x_nm": 3_000_000, "y_nm": 2_000_000, "z_nm": 500_000}});
    for face in [json!("model_min_z"), json!("model_max_z"), json!({"pick": [0, 0, -1]})] {
        let mut params = json!({"face": face, "model_bounds": bounds, "target_point_nm": target, "dry_run": true, "normal": [1, 0, 0]});
        assert_eq!(session.execute(ALIGN_FACE, &params).unwrap_err().code(), crate::error_codes::ErrorCode::InvalidParams);
        params.as_object_mut().unwrap().remove("normal");
        params["point_nm"] = point.clone();
        if face.is_string() {
            assert_eq!(session.execute(ALIGN_FACE, &params).unwrap_err().code(), crate::error_codes::ErrorCode::InvalidParams);
        } else {
            let result = session.execute(ALIGN_FACE, &params).unwrap();
            assert_eq!(parse_alignment(&result).unwrap().to_transform().apply_point_nm([2_000_000, 1_000_000, 0]), [5_000_000, -3_000_000, 0]);
        }
    }
}

/// A face normal encodes direction, not a distance in model units.
#[test]
fn align_face_preserves_direction_across_finite_normal_magnitudes() {
    let mut session = Session::default();
    let mut params = json!({"point_nm": {"x_nm": 0, "y_nm": 0, "z_nm": 0}, "normal": [1.0, 0.0, 0.0], "dry_run": true});
    let unit = session.execute(ALIGN_FACE, &params).unwrap();
    assert_eq!(parse_alignment(&unit).unwrap().to_transform().apply_point_nm([1000, 0, 0]), [0, 0, -1000]);
    for scale in [f64::from_bits(1), 1e-10, 1e200, f64::MAX] {
        params["normal"] = json!([scale, 0.0, 0.0]);
        let result = session.execute(ALIGN_FACE, &params).unwrap();
        assert_eq!(result["alignment"], unit["alignment"]);
        assert_eq!(result["normal_error_mdeg"], 0);
    }

    params.as_object_mut().unwrap().remove("normal");
    params["face"] = json!({"pick": [1e-10, 0.0, 0.0]});
    params["target_normal"] = json!([0.0, 0.0, -1e-10]);
    assert_eq!(session.execute(ALIGN_FACE, &params).unwrap()["alignment"], unit["alignment"]);
}

/// Acceptance test 3: `model.align_two_points` registers two model pins onto two target pads
/// within 1 nm for quarter turns, arbitrary angles, and Y-up + origin_offset SourceFrame models.
#[test]
fn align_two_points_registers_pins_to_pads_for_quarter_arbitrary_and_source_framed_models() {
    let mut session = Session::default();

    // Exact 90-degree yaw + translation: pins along +X -> pads along +Y.
    let quarter = session
        .execute(
            ALIGN_TWO_POINTS,
            &json!({
                "model_points": [{"x_nm": -1_000_000, "y_nm": 0, "z_nm": 200_000}, {"x_nm": 1_000_000, "y_nm": 0, "z_nm": 200_000}],
                "target_points": [{"x_nm": 500_000, "y_nm": -1_000_000, "z_nm": 0}, {"x_nm": 500_000, "y_nm": 1_000_000, "z_nm": 0}],
                "dry_run": true
            }),
        )
        .unwrap();
    let alignment = parse_alignment(&quarter).unwrap();
    assert_eq!(alignment.rotation_mdeg, Some(RotationMdeg { x: 0, y: 0, z: 90_000 }));
    assert_eq!(alignment.offset, Some(PointNm { x_nm: 500_000, y_nm: 0, z_nm: -200_000 }));
    assert_eq!(quarter["distance_mismatch_nm"], 0);
    assert_eq!(quarter["max_residual_nm"], 0);

    // Arbitrary 30-degree yaw with exact rigid match.
    let angle = 30.0_f64.to_radians();
    let (s, c) = angle.sin_cos();
    let dx = (2_540_000.0 * c).round() as i64;
    let dy = (2_540_000.0 * s).round() as i64;
    let arbitrary = session
        .execute(
            ALIGN_TWO_POINTS,
            &json!({
                "model_points": [{"x_nm": 0, "y_nm": 0, "z_nm": 0}, {"x_nm": 2_540_000, "y_nm": 0, "z_nm": 0}],
                "target_points": [{"x_nm": 1_000_000, "y_nm": -500_000, "z_nm": 0}, {"x_nm": 1_000_000 + dx, "y_nm": -500_000 + dy, "z_nm": 0}],
                "dry_run": true
            }),
        )
        .unwrap();
    let alignment = parse_alignment(&arbitrary).unwrap();
    assert_eq!(alignment.rotation_mdeg, Some(RotationMdeg { x: 0, y: 0, z: 30_000 }));
    assert!(arbitrary["max_residual_nm"].as_i64().unwrap() <= 1, "{arbitrary}");

    // With Y-up + origin_offset SourceFrame: file pins at (0, 0.5, 0) and (0, 0.5, -2) become
    // model points (0, 0, 0.5) and (0, 2, 0.5); register onto target pads at (0, 0, 0) and (2, 0, 0) -> Rz(270°).
    let sf = json!({"up_axis":"y","origin_offset":{"x_nm":0,"y_nm":0,"z_nm":-500_000}});
    let with_sf = session
        .execute(
            ALIGN_TWO_POINTS,
            &json!({
                "model_points": [{"x_nm": 0, "y_nm": 500_000, "z_nm": 0}, {"x_nm": 0, "y_nm": 500_000, "z_nm": -2_000_000}],
                "target_points": [{"x_nm": 0, "y_nm": 0, "z_nm": 0}, {"x_nm": 2_000_000, "y_nm": 0, "z_nm": 0}],
                "source_frame": sf,
                "dry_run": true
            }),
        )
        .unwrap();
    let alignment = parse_alignment(&with_sf).unwrap();
    let sf_parsed: SourceFrame = serde_json::from_value(sf).unwrap();
    let composed = model_to_footprint_transform(Some(&alignment), Some(&sf_parsed));
    assert_eq!(composed.apply_point_nm([0, 500_000, 0]), [0, 0, 0]);
    assert_eq!(composed.apply_point_nm([0, 500_000, -2_000_000]), [2_000_000, 0, 0]);
    assert_eq!(with_sf["max_residual_nm"], 0);
}

#[test]
fn align_two_points_keeps_up_when_swapping_pads_with_a_small_height_difference() {
    let (mut session, fp_id) = bound_resistor_0603();
    let result = session
        .execute(
            ALIGN_TWO_POINTS,
            &json!({
                "footprint": fp_id, "pads": ["2", "1"], "dry_run": true,
                "model_points": [{"x_nm": -750_000, "y_nm": 0, "z_nm": 0}, {"x_nm": 750_000, "y_nm": 0, "z_nm": 1_000}]
            }),
        )
        .unwrap();
    let tf = parse_alignment(&result).unwrap().to_transform();
    assert!(tf.apply_vector([0., 0., 1.])[2] > 0.999_999, "{result}");
    assert!(tf.apply_vector([1., 0., 0.])[0] < -0.999_999, "{result}");
    assert!(result["max_residual_nm"].as_i64().unwrap() <= 7, "{result}");
}

#[test]
fn align_two_points_corrects_inclination_even_when_z_deltas_nearly_match() {
    let mut session = Session::default();
    let origin = json!({"x_nm": 0, "y_nm": 0, "z_nm": 0});
    for (mx, mz, tx, tz, mismatch) in [(10_000, 10_000_000, 1_000_000, 10_000_000, 49_871), (1, 8_000_000, 4_000, 7_999_999, 0)] {
        // Both rotations are about Y only. Allow half a millidegree of rounding over
        // the model span, plus 3 nm for translation, endpoint and distance rounding.
        let slack = (mx as f64).hypot(mz as f64) * 0.0005_f64.to_radians() + 3.0;
        for anchor in ["midpoint", "first"] {
            let result = session
                .execute(
                    ALIGN_TWO_POINTS,
                    &json!({
                        "model_points": [origin, {"x_nm": mx, "y_nm": 0, "z_nm": mz}],
                        "target_points": [origin, {"x_nm": tx, "y_nm": 0, "z_nm": tz}],
                        "anchor": anchor,
                        "dry_run": true
                    }),
                )
                .unwrap();
            assert_eq!(result["distance_mismatch_nm"], mismatch);
            let transform = parse_alignment(&result).unwrap().to_transform();
            let p0 = transform.apply_point_nm([0; 3]);
            let p1 = transform.apply_point_nm([mx, 0, mz]);
            let r0 = vec_len(p0.map(|v| v as f64));
            let r1 = vec_len([(p1[0] - tx) as f64, p1[1] as f64, (p1[2] - tz) as f64]);
            assert_eq!(result["residuals_nm"], json!([r0.round() as i64, r1.round() as i64]));
            if anchor == "first" {
                assert_eq!(p0, [0; 3]);
                assert!(r1 <= f64::from(mismatch) + slack, "{result}");
            } else {
                assert!(r0.max(r1) <= f64::from(mismatch) / 2.0 + slack, "{result}");
            }
        }
    }
}

/// Acceptance test 4: `model.align_two_points` refuses span mismatch beyond `tolerance_nm`
/// (default 0.05 mm), splits pitch mismatch symmetrically under `midpoint` when within tolerance,
/// pins point 1 to 0 nm under `first`, and refuses coincident model or target points.
#[test]
fn align_two_points_handles_pitch_mismatch_tolerance_anchors_and_rejects_coincident_points() {
    let mut session = Session::default();

    // Model pitch = 2.00 mm, target pitch = 2.10 mm (100_000 nm mismatch > default 50_000 nm tolerance).
    let refused = session
        .execute(
            ALIGN_TWO_POINTS,
            &json!({
                "model_points": [{"x_nm": 0, "y_nm": 0, "z_nm": 0}, {"x_nm": 2_000_000, "y_nm": 0, "z_nm": 0}],
                "target_points": [{"x_nm": 0, "y_nm": 0, "z_nm": 0}, {"x_nm": 2_100_000, "y_nm": 0, "z_nm": 0}],
                "dry_run": true
            }),
        )
        .unwrap_err();
    assert_eq!(refused.code(), crate::error_codes::ErrorCode::InvalidParams);

    // Explicit tolerance_nm = 100_000 allows the mismatch and splits residuals per `anchor`.
    let base_params = |anchor: &str| {
        json!({
            "model_points": [{"x_nm": 0, "y_nm": 0, "z_nm": 0}, {"x_nm": 2_000_000, "y_nm": 0, "z_nm": 0}],
            "target_points": [{"x_nm": 0, "y_nm": 0, "z_nm": 0}, {"x_nm": 2_100_000, "y_nm": 0, "z_nm": 0}],
            "tolerance_nm": 100_000,
            "anchor": anchor,
            "dry_run": true
        })
    };

    let mid = session.execute(ALIGN_TWO_POINTS, &base_params("midpoint")).unwrap();
    assert_eq!(mid["distance_mismatch_nm"], 100_000);
    assert_eq!(mid["residuals_nm"], json!([50_000, 50_000]));
    assert_eq!(mid["max_residual_nm"], 50_000);

    let first = session.execute(ALIGN_TWO_POINTS, &base_params("first")).unwrap();
    assert_eq!(first["distance_mismatch_nm"], 100_000);
    assert_eq!(first["residuals_nm"], json!([0, 100_000]));
    assert!(first["alignment"].is_null(), "point 1 already at origin with 0 yaw");

    // Coincident model points refused.
    let bad_model = session
        .execute(
            ALIGN_TWO_POINTS,
            &json!({
                "model_points": [{"x_nm": 1_000_000, "y_nm": 0, "z_nm": 0}, {"x_nm": 1_000_000, "y_nm": 0, "z_nm": 0}],
                "target_points": [{"x_nm": 0, "y_nm": 0, "z_nm": 0}, {"x_nm": 2_000_000, "y_nm": 0, "z_nm": 0}],
                "dry_run": true
            }),
        )
        .unwrap_err();
    assert_eq!(bad_model.code(), crate::error_codes::ErrorCode::InvalidParams);

    // Coincident target points refused.
    let bad_target = session
        .execute(
            ALIGN_TWO_POINTS,
            &json!({
                "model_points": [{"x_nm": 0, "y_nm": 0, "z_nm": 0}, {"x_nm": 2_000_000, "y_nm": 0, "z_nm": 0}],
                "target_points": [{"x_nm": 5_000_000, "y_nm": 5_000_000, "z_nm": 0}, {"x_nm": 5_000_000, "y_nm": 5_000_000, "z_nm": 0}],
                "dry_run": true
            }),
        )
        .unwrap_err();
    assert_eq!(bad_target.code(), crate::error_codes::ErrorCode::InvalidParams);
}

#[test]
fn align_auto_matches_aspect_even_when_both_model_dimensions_exceed_the_footprint() {
    let mut session = Session::default();
    // Both orientations have 7 mm summed size error, but only a quarter turn puts the long axis along Y.
    let auto = session
        .execute(
            ALIGN_AUTO,
            &json!({
                "model_bounds": {"min_nm": {"x_nm": 0, "y_nm": 0, "z_nm": 0}, "max_nm": {"x_nm": 8_000_000, "y_nm": 4_000_000, "z_nm": 1_000_000}},
                "footprint_bounds": {"min_x_nm": 0, "max_x_nm": 2_000_000, "min_y_nm": 0, "max_y_nm": 3_000_000},
                "dry_run": true
            }),
        )
        .unwrap();
    assert_eq!(auto["rotation_deg"], 90);
    assert_eq!(auto["size_mismatch_nm"], json!([2_000_000, 5_000_000]));
}

/// Acceptance test 5: `model.align_auto` centers, seats onto Z = 0, selects the best 90° aspect
/// and pin-1 orientation from both explicit bounds and real STEP geometry, and is idempotent on
/// already-aligned bounds.
#[test]
fn align_auto_centers_seats_and_orients_from_step_geometry_and_explicit_bounds_with_pin1() {
    let mut session = Session::default();

    // Case A: Explicit bounds — 2x6 mm body (long along Y) on a 6x2 mm footprint (long along X),
    // lifted 0.4 mm off Z = 0, with pin 1 at (1, +2.5, 0.4) targeting (-2.5, 0) -> requires +90° Z.
    let auto = session
        .execute(
            ALIGN_AUTO,
            &json!({
                "model_bounds": {"min_nm": {"x_nm": 0, "y_nm": -3_000_000, "z_nm": 400_000}, "max_nm": {"x_nm": 2_000_000, "y_nm": 3_000_000, "z_nm": 1_900_000}},
                "footprint_bounds": {"min_x_nm": -3_000_000, "max_x_nm": 3_000_000, "min_y_nm": -1_000_000, "max_y_nm": 1_000_000},
                "model_pin1_nm": {"x_nm": 1_000_000, "y_nm": 2_500_000, "z_nm": 400_000},
                "footprint_pin1_nm": {"x_nm": -2_500_000, "y_nm": 0},
                "dry_run": true
            }),
        )
        .unwrap();
    assert_eq!(auto["rotation_deg"], 90);
    assert_eq!(auto["seated_z_nm"], 0);
    assert_eq!(auto["size_mismatch_nm"], json!([0, 0]));
    let alignment = parse_alignment(&auto).unwrap();
    assert_eq!(alignment.rotation_mdeg, Some(RotationMdeg { x: 0, y: 0, z: 90_000 }));
    assert_eq!(alignment.offset, Some(PointNm { x_nm: 0, y_nm: -1_000_000, z_nm: -400_000 }));

    // Re-running align_auto on the already-aligned bounds is idempotent -> null alignment.
    let again = session
        .execute(
            ALIGN_AUTO,
            &json!({
                "model_bounds": auto["model_bounds_nm"],
                "footprint_bounds": {"min_x_nm": -3_000_000, "max_x_nm": 3_000_000, "min_y_nm": -1_000_000, "max_y_nm": 1_000_000},
                "dry_run": true
            }),
        )
        .unwrap();
    assert!(again["alignment"].is_null(), "already aligned should return null: {again}");
    assert_eq!(again["rotation_deg"], 0);
    assert_eq!(again["seated_z_nm"], 0);

    // Case B: Real STEP body loaded in a library and resolved via `model` + `footprint_bounds`
    // (skip only if this target lacks a geometry kernel).
    if let Ok(cuboid) = pcbcraft_geometry::Body::cuboid("chip", [0, 500_000, 0], [1_000_000, 1_500_000, 3_000_000]) {
        let step_bytes = pcbcraft_geometry::write_step("chip", &[cuboid]).unwrap();
        let sha = format!("{:x}", Sha256::digest(&step_bytes));
        let model_json = json!({
            "format": "pcbcraft-model/1",
            "library": "align-demo",
            "id": "chip-yup",
            "revision": 1,
            "name": "Chip Y-up",
            "license": "CC0-1.0",
            "source": {"kind": "original", "reference": "test", "locator": "align"},
            "redistribution": "allowed",
            "geometry": {"kind": "step", "sha256": sha, "size_bytes": step_bytes.len()},
            "source_frame": {"up_axis": "y"}
        });
        let manifest = json!({"format": "pcbcraft-library/1", "id": "align-demo", "name": "Align Demo", "license": "CC0-1.0"});
        let docs = Documents::from([("library.json".into(), manifest.to_string()), ("models/chip-yup.r1.json".into(), model_json.to_string())]);
        let bytes_for_reader = step_bytes.clone();
        let source = NativeSource::load(&docs).unwrap().with_model_reader(move |_| Ok(bytes_for_reader.clone()));
        session.install_library_source("align-demo", Arc::new(source)).unwrap();

        // In file coords (Y-up): X in [0, 1], Y in [0.5, 2.0], Z in [0, 3].
        // After F = Rx(+90°): X in [0, 1], Y in [-3, 0], Z in [0.5, 2.0] (1 mm wide x 3 mm deep, bottom at Z = 0.5 mm).
        // Align onto a 3 mm wide x 1 mm deep footprint centered at (0, 0) -> expects 90° Z, Z offset -0.5 mm!
        let step_auto = session
            .execute(
                ALIGN_AUTO,
                &json!({
                    "model": {"library": "align-demo", "id": "chip-yup", "revision": 1},
                    "footprint_bounds": {"min_x_nm": -1_500_000, "max_x_nm": 1_500_000, "min_y_nm": -500_000, "max_y_nm": 500_000},
                    "dry_run": true
                }),
            )
            .unwrap();
        assert_eq!(step_auto["rotation_deg"], 90);
        assert_eq!(step_auto["seated_z_nm"], 0);
        assert!(step_auto["size_mismatch_nm"][0].as_i64().unwrap() <= 1);
        assert!(step_auto["size_mismatch_nm"][1].as_i64().unwrap() <= 1);
    }
}

/// Acceptance test 6: all three `model.align_*` commands are discoverable in the shared catalog,
/// refused in ReadOnly sessions with `OutOfScope` (even on `dry_run: true`), and their returned
/// alignments compose cleanly with `component_pose()`.
#[test]
fn align_helpers_are_authoring_scoped_discoverable_and_compose_with_component_pose() {
    for id in [ALIGN_FACE, ALIGN_TWO_POINTS, ALIGN_AUTO] {
        assert!(crate::command(id).is_some(), "{id} missing from CATALOG");
        assert!(!crate::is_read_command(id), "{id} must be an authoring command (refused in ReadOnly)");
        assert!(!crate::headless_only(id), "{id} should work in both live and headless hosts");
    }

    let mut ro = Session::with_scope(SessionScope::ReadOnly);
    let rev_before = ro.revision();
    for (id, params) in [
        (ALIGN_FACE, json!({"point_nm":{"x_nm":0,"y_nm":0,"z_nm":500_000},"normal":[0.0,0.0,-1.0],"dry_run":true})),
        (
            ALIGN_TWO_POINTS,
            json!({
                "model_points": [{"x_nm": 0, "y_nm": 0, "z_nm": 0}, {"x_nm": 1_000_000, "y_nm": 0, "z_nm": 0}],
                "target_points": [{"x_nm": 0, "y_nm": 0, "z_nm": 0}, {"x_nm": 0, "y_nm": 1_000_000, "z_nm": 0}],
                "dry_run": true
            }),
        ),
        (
            ALIGN_AUTO,
            json!({
                "model_bounds": {"min_nm": {"x_nm": -500_000, "y_nm": -500_000, "z_nm": 0}, "max_nm": {"x_nm": 500_000, "y_nm": 500_000, "z_nm": 1_000_000}},
                "footprint_bounds": {"min_x_nm": -500_000, "max_x_nm": 500_000, "min_y_nm": -500_000, "max_y_nm": 500_000},
                "dry_run": true
            }),
        ),
    ] {
        assert_eq!(ro.execute(id, &params).unwrap_err().code(), crate::error_codes::ErrorCode::OutOfScope, "{id}");
    }
    assert_eq!(ro.revision(), rev_before);

    let mut writable = Session::default();
    let w_rev = writable.revision();
    let two = writable
        .execute(
            ALIGN_TWO_POINTS,
            &json!({
                "model_points": [{"x_nm": 0, "y_nm": 0, "z_nm": 0}, {"x_nm": 1_000_000, "y_nm": 0, "z_nm": 0}],
                "target_points": [{"x_nm": 1_000_000, "y_nm": 2_000_000, "z_nm": 500_000}, {"x_nm": 1_000_000, "y_nm": 3_000_000, "z_nm": 500_000}],
                "dry_run": true
            }),
        )
        .unwrap();
    assert_eq!(writable.revision(), w_rev, "dry_run must never mutate revision");

    // The two-point result produces offset (1, 2, 0.5) mm + 90° Z, matching the Scope 114 fixture
    // when composed into a bottom-side placement at (10, 10) mm rotated 180°!
    let alignment = parse_alignment(&two).unwrap();
    assert_eq!(alignment.offset, Some(PointNm { x_nm: 1_000_000, y_nm: 2_000_000, z_nm: 500_000 }));
    assert_eq!(alignment.rotation_mdeg, Some(RotationMdeg { x: 0, y: 0, z: 90_000 }));
    let local = model_to_footprint_transform(Some(&alignment), None);
    let pose = component_pose(Point { x_nm: 10_000_000, y_nm: 10_000_000 }, 180, true, 1_600_000, &local);
    assert_eq!(pose.translation_nm, [11_000_000, -12_000_000, -2_100_000]);
    assert_eq!(pose.axes, [[0.0, -1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, -1.0]]);
}

/// Real-project fixture: a bound resistor part placed on the bottom side at (10, 10) mm rotated
/// 180° with offset (1, 2, 0.5) mm + 90° Z alignment and a byte-counting library reader.
/// Verifies: (1) ordinary `project.inspect()` publishes `model.world_pose` within 1 nm with zero
/// STEP reads, and (2) `model.align_face`, `model.align_two_points` (using footprint `pads` in
/// both orders), and `model.align_auto` edit detached drafts without invalidating future placements.
#[test]
fn placed_footprint_inspection_and_alignment_drafts_preserve_pins_for_repeated_placement() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    const BOX: &[u8] = include_bytes!("../../../../geometry/tests/fixtures/step/box.step");
    let reads = Arc::new(AtomicUsize::new(0));
    let reads_clone = Arc::clone(&reads);

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    let rev = session.revision();
    session.apply("pcb.initialize_board_setup", &json!({"copper_layers": 2, "expected_revision": rev})).unwrap();

    let mut docs: Documents = [
        ("library.json", include_str!("../../../../../examples/native-parts/library.json")),
        ("symbols/resistor.json", include_str!("../../../../../examples/native-parts/symbols/resistor.json")),
        ("footprints/resistor-0603.json", include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json")),
        ("categories/resistor.json", include_str!("../../../../../examples/native-parts/categories/resistor.json")),
        ("parts/resistor.json", include_str!("../../../../../examples/native-parts/parts/resistor.json")),
        ("manufacturer-parts/test-resistor.json", include_str!("../../../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")),
    ]
    .into_iter()
    .map(|(p, t)| (p.into(), t.into()))
    .collect();

    let mut part: Value = serde_json::from_str(&docs["parts/resistor.json"]).unwrap();
    part["format"] = json!(crate::library::parts::BOUND_PART_FORMAT);
    part["packages"]["0603"]["model"] = json!({
        "kind": "library",
        "definition": {"library": "parts-demo", "id": "resistor-body", "revision": 1},
        "alignment": {"offset": {"x_nm": 1_000_000, "y_nm": 2_000_000, "z_nm": 500_000}, "rotation_mdeg": {"x": 0, "y": 0, "z": 90_000}}
    });
    docs.insert("parts/resistor.json".into(), part.to_string());
    let sha = format!("{:x}", Sha256::digest(BOX));
    let model_doc = json!({
        "format": "pcbcraft-model/1",
        "library": "parts-demo",
        "id": "resistor-body",
        "revision": 1,
        "name": "Resistor Body",
        "license": "CC0-1.0",
        "source": {"kind": "original", "reference": "pcbcraft", "locator": "tests"},
        "redistribution": "allowed",
        "geometry": {"kind": "step", "sha256": sha, "size_bytes": BOX.len()}
    });
    docs.insert("models/resistor-body.json".into(), model_doc.to_string());
    let source = NativeSource::load(&docs).unwrap().with_model_reader(move |_| {
        reads_clone.fetch_add(1, Ordering::SeqCst);
        Ok(BOX.to_vec())
    });
    session.install_library_source("native-parts", Arc::new(source)).unwrap();

    let reference = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    let resolved = session.libraries.resolve_part(&reference).unwrap();
    let digest = crate::library::sources::part_digest(resolved);
    let rev = session.revision();
    let place_params = json!({
        "library": "parts-demo",
        "definition": "resistor",
        "definition_revision": 1,
        "package": "0603",
        "definition_digest": digest,
        "x_nm": 0,
        "y_nm": 0,
        "expected_revision": rev
    });
    session.apply(crate::part_instances::PLACE_PART, &place_params).unwrap();
    let comp = session.project().unwrap().components.values().next().unwrap().id();
    let rev = session.revision();
    session
        .apply(crate::PLACE_ASSIGNED_FOOTPRINT, &json!({"component": comp, "x_nm": 10_000_000, "y_nm": 10_000_000, "expected_revision": rev}))
        .unwrap();
    let fp_id = format!("footprint-{}", session.project().unwrap().board.footprints()[0].id);
    let rev = session.revision();
    session
        .apply(
            crate::SET_FOOTPRINT_TRANSFORM,
            &json!({"footprint": fp_id, "x_nm": 10_000_000, "y_nm": 10_000_000, "rotation": 180, "side": "back", "expected_revision": rev}),
        )
        .unwrap();

    // 1a. Before finished board thickness is declared, bottom-side world_pose is omitted (never fabricated).
    let inspect_no_t = session.inspect();
    assert_eq!(reads.load(Ordering::SeqCst), 0, "ordinary inspection must never read STEP bytes");
    let model_no_t = &inspect_no_t["project"]["board"]["footprints"][0]["model"];
    assert!(model_no_t.get("world_pose").is_none(), "bottom world_pose must not fabricate thickness");
    assert!(model_no_t["pose_unavailable_reason"].as_str().is_some());

    // 1b. Declare 1.6 mm finished thickness; ordinary inspection now reports exact composed pose with ZERO STEP reads.
    let mut setup = inspect_no_t["project"]["board"]["setup"].clone();
    setup["stackup"]["finished_thickness_nm"] = json!(1_600_000);
    let rev = session.revision();
    session.apply(crate::SET_BOARD_SETUP, &json!({"setup": setup, "expected_revision": rev})).unwrap();

    let inspect = session.inspect();
    assert_eq!(reads.load(Ordering::SeqCst), 0, "ordinary inspection must never read STEP bytes");
    let model = &inspect["project"]["board"]["footprints"][0]["model"];
    assert_eq!(model["binding"], "resolved");
    assert_eq!(model["storage"], "link");
    assert_eq!(model["world_pose"]["thickness_nm"], 1_600_000);
    assert_eq!(model["world_pose"]["translation_nm"], json!([11_000_000, -12_000_000, -2_100_000]));
    assert_eq!(model["world_pose"]["axes"], json!([[0.0, -1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, -1.0]]));
    let initial_alignment = model["alignment"].clone();

    // 2. Apply to the selected package in a part editor draft. Swapping pads rotates 180°.
    let before = session.revision();
    let rev = session.revision();
    let pad_reply = session
        .execute(
            ALIGN_TWO_POINTS,
            &json!({
                "footprint": fp_id,
                "model_points": [{"x_nm": -750_000, "y_nm": 0, "z_nm": 250_000}, {"x_nm": 750_000, "y_nm": 0, "z_nm": 250_000}],
                "pads": ["1", "2"],
                "expected_revision": rev
            }),
        )
        .unwrap();
    assert_eq!(pad_reply["applied"], true);
    assert_eq!(pad_reply["alignment"]["offset"], json!({"x_nm": 0, "y_nm": 0, "z_nm": -250_000}));
    assert_eq!(pad_reply["draft"]["kind"], "part");
    assert_eq!(pad_reply["draft"]["package"], "0603");
    let draft: crate::part_authoring::Record = serde_json::from_value(pad_reply["draft"]["record"].clone()).unwrap();
    assert_eq!(draft.reference(), reference);
    assert_eq!(pad_reply["draft"]["record"]["packages"]["0603"]["model"]["alignment"], pad_reply["alignment"]);

    let rev = session.revision();
    let swapped = session
        .execute(
            ALIGN_TWO_POINTS,
            &json!({
                "footprint": fp_id,
                "model_points": [{"x_nm": -750_000, "y_nm": 0, "z_nm": 250_000}, {"x_nm": 750_000, "y_nm": 0, "z_nm": 250_000}],
                "pads": ["2", "1"],
                "expected_revision": rev
            }),
        )
        .unwrap();
    assert_eq!(swapped["applied"], true);
    assert_eq!(swapped["alignment"]["rotation_mdeg"], json!({"x": 0, "y": 0, "z": 180_000}));

    assert_eq!(swapped["draft"]["record"]["packages"]["0603"]["model"]["alignment"], swapped["alignment"]);

    // 3. Face alignment edits the same draft field.
    let rev = session.revision();
    let face_reply = session
        .execute(
            ALIGN_FACE,
            &json!({"footprint": fp_id, "point_nm": {"x_nm": 0, "y_nm": 0, "z_nm": 300_000}, "normal": [0.0, 0.0, -1.0], "expected_revision": rev}),
        )
        .unwrap();
    assert_eq!(face_reply["applied"], true);
    assert_eq!(face_reply["draft"]["record"]["packages"]["0603"]["model"]["alignment"], face_reply["alignment"]);

    // 4. Automatic alignment reads the bound STEP and pad bounds.
    if pcbcraft_geometry::read_step(BOX).is_ok() {
        let rev = session.revision();
        let auto_reply = session.execute(ALIGN_AUTO, &json!({"footprint": fp_id, "expected_revision": rev})).unwrap();
        assert_eq!(auto_reply["applied"], true);
        assert_eq!(auto_reply["seated_z_nm"], 0);
        assert!(reads.load(Ordering::SeqCst) >= 1);
        assert_eq!(auto_reply["draft"]["record"]["packages"]["0603"]["model"]["alignment"], auto_reply["alignment"]);
    }
    assert_eq!(session.revision(), before);
    assert_eq!(session.inspect()["project"]["board"]["footprints"][0]["model"]["alignment"], initial_alignment);

    // A second catalog instance must still share the original pinned definition on save.
    let mut another = place_params;
    another["x_nm"] = json!(20_000_000);
    another["expected_revision"] = json!(before);
    session.apply(crate::part_instances::PLACE_PART, &another).unwrap();
    assert_eq!(session.project().unwrap().components.len(), 2);
    crate::persistence::encode_documents(Arc::new(session.project().unwrap().clone())).unwrap();
}

/// F1 regression test: linked footprint `default_step` resolves the catalog record's
/// `source_frame` without reading STEP bytes, and reports `record_missing` (no fabricated pose)
/// when the linked digest does not match the catalog revision.
#[test]
fn linked_default_step_inspection_resolves_catalog_source_frame_and_flags_digest_mismatch() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    const BOX: &[u8] = include_bytes!("../../../../geometry/tests/fixtures/step/box.step");
    let reads = Arc::new(AtomicUsize::new(0));
    let reads_clone = Arc::clone(&reads);

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    let rev = session.revision();
    session.apply("pcb.initialize_board_setup", &json!({"copper_layers": 2, "expected_revision": rev})).unwrap();
    let mut setup = session.inspect()["project"]["board"]["setup"].clone();
    setup["stackup"]["finished_thickness_nm"] = json!(1_600_000);
    let rev = session.revision();
    session.apply(crate::SET_BOARD_SETUP, &json!({"setup": setup, "expected_revision": rev})).unwrap();

    let mut docs: Documents = [
        ("library.json", include_str!("../../../../../examples/native-parts/library.json")),
        ("symbols/resistor.json", include_str!("../../../../../examples/native-parts/symbols/resistor.json")),
        ("footprints/resistor-0603.json", include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json")),
        ("categories/resistor.json", include_str!("../../../../../examples/native-parts/categories/resistor.json")),
        ("parts/resistor.json", include_str!("../../../../../examples/native-parts/parts/resistor.json")),
        ("manufacturer-parts/test-resistor.json", include_str!("../../../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")),
    ]
    .into_iter()
    .map(|(p, t)| (p.into(), t.into()))
    .collect();

    let sha = format!("{:x}", Sha256::digest(BOX));
    let model_doc = json!({
        "format": "pcbcraft-model/1",
        "library": "parts-demo",
        "id": "resistor-yup",
        "revision": 1,
        "name": "Resistor Y-up",
        "license": "CC0-1.0",
        "source": {"kind": "original", "reference": "pcbcraft", "locator": "tests"},
        "redistribution": "allowed",
        "geometry": {"kind": "step", "sha256": sha, "size_bytes": BOX.len()},
        "source_frame": {"up_axis": "y", "origin_offset": {"x_nm": 100_000, "y_nm": -200_000, "z_nm": -350_000}}
    });
    docs.insert("models/resistor-yup.json".into(), model_doc.to_string());
    let source = NativeSource::load(&docs).unwrap().with_model_reader(move |_| {
        reads_clone.fetch_add(1, Ordering::SeqCst);
        Ok(BOX.to_vec())
    });
    session.install_library_source("native-parts", Arc::new(source)).unwrap();

    let reference = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    let resolved = session.libraries.resolve_part(&reference).unwrap();
    let digest = crate::library::sources::part_digest(resolved);
    let rev = session.revision();
    session
        .apply(
            crate::part_instances::PLACE_PART,
            &json!({
                "library": "parts-demo",
                "definition": "resistor",
                "definition_revision": 1,
                "package": "0603",
                "definition_digest": digest,
                "x_nm": 0,
                "y_nm": 0,
                "expected_revision": rev
            }),
        )
        .unwrap();
    let comp = session.project().unwrap().components.values().next().unwrap().id();
    let rev = session.revision();
    session
        .apply(crate::PLACE_ASSIGNED_FOOTPRINT, &json!({"component": comp, "x_nm": 10_000_000, "y_nm": 10_000_000, "expected_revision": rev}))
        .unwrap();
    let fp_id = format!("footprint-{}", session.project().unwrap().board.footprints()[0].id);
    let rev = session.revision();
    session
        .apply(
            crate::SET_FOOTPRINT_TRANSFORM,
            &json!({"footprint": fp_id, "x_nm": 10_000_000, "y_nm": 10_000_000, "rotation": 180, "side": "back", "expected_revision": rev}),
        )
        .unwrap();

    // Attach a linked default_step with alignment (1, 2, 0.5) mm + 90° Z to the pinned footprint definition.
    let key = crate::library::sources::Key {
        library: "parts-demo".into(),
        kind: crate::library::sources::Kind::Model,
        id: "resistor-yup".into(),
        revision: 1,
    };
    let model_record = session.libraries.item(&key).unwrap().model().unwrap();
    let alignment = Alignment {
        offset: Some(PointNm { x_nm: 1_000_000, y_nm: 2_000_000, z_nm: 500_000 }),
        rotation_mdeg: Some(RotationMdeg { x: 0, y: 0, z: 90_000 }),
    };
    let mut candidate = session.project().unwrap().clone();
    let fp_key = candidate.board.footprints()[0].key().unwrap();
    let mut fp_def = (**candidate.board.definitions.get(&fp_key).unwrap()).clone();
    default_step::replace(&mut fp_def.assets, &mut fp_def.imported_body_models, Some((&model_record, Some(alignment)))).unwrap();
    Arc::make_mut(&mut candidate.board).definitions.insert(fp_key.clone(), Arc::new(fp_def));
    session.change(candidate).unwrap();

    // Inspect via MCP and BoardView: zero STEP reads, source_frame composed into world_pose.
    let inspect = session.inspect();
    assert_eq!(reads.load(Ordering::SeqCst), 0, "linked default inspection must never read STEP bytes");
    let model = &inspect["project"]["board"]["footprints"][0]["model"];
    assert_eq!(model["binding"], "resolved");
    assert_eq!(model["storage"], "link");
    assert_eq!(model["source_frame"]["up_axis"], "y");
    assert_eq!(model["world_pose"]["translation_nm"], json!([11_200_000, -12_100_000, -1_750_000]));
    assert_eq!(model["world_pose"]["axes"], json!([[0.0, -1.0, 0.0], [0.0, 0.0, -1.0], [1.0, 0.0, 0.0]]));

    let board_target = session.project().unwrap().resolve_board(None).unwrap();
    let view_model = session.project().unwrap().board_view(board_target).unwrap().footprint_model(&fp_id, Some(session.libraries())).unwrap();
    assert_eq!(view_model.status, crate::board::model_pose::ModelBindingStatus::Resolved);
    assert_eq!(view_model.world_pose.unwrap().translation_nm, [11_200_000, -12_100_000, -1_750_000]);
    assert_eq!(reads.load(Ordering::SeqCst), 0);

    // A linked default edits a Footprint Editor item, not the project's immutable definition.
    let rev = session.revision();
    let reply = session
        .execute(
            ALIGN_FACE,
            &json!({"footprint": fp_id, "point_nm": {"x_nm": 0, "y_nm": 0, "z_nm": 0}, "normal": [0, -1, 0], "expected_revision": rev}),
        )
        .unwrap();
    assert_eq!(reply["draft"]["kind"], "footprint");
    let item: crate::authoring::Item = serde_json::from_value(reply["draft"]["item"].clone()).unwrap();
    let link = default_step::read(&item.assets, &item.imported_body_models).unwrap();
    assert_eq!(link.model, model_record.reference());
    assert_eq!(link.alignment, parse_alignment(&reply));
    assert_ne!(link.alignment, Some(alignment));
    assert_eq!(session.revision(), rev);
    assert_eq!(&session.inspect()["project"]["board"]["footprints"][0]["model"], model);
    assert_eq!(reads.load(Ordering::SeqCst), 0);

    // Corrupt the linked asset digest: inspection must report record_missing with no fabricated pose.
    let mut bad_candidate = session.project().unwrap().clone();
    let mut bad_fp = (**bad_candidate.board.definitions.get(&fp_key).unwrap()).clone();
    let bad_sha = "0".repeat(64);
    for asset in &mut bad_fp.assets {
        if asset.id == "pcbcraft-default-step" {
            asset.sha256 = bad_sha.clone();
            asset.path = format!("models/assets/{bad_sha}.step");
        }
    }
    Arc::make_mut(&mut bad_candidate.board).definitions.insert(fp_key, Arc::new(bad_fp));
    session.change(bad_candidate).unwrap();

    let bad_inspect = session.inspect();
    assert_eq!(reads.load(Ordering::SeqCst), 0);
    let bad_model = &bad_inspect["project"]["board"]["footprints"][0]["model"];
    assert_eq!(bad_model["binding"], "record_missing");
    assert!(bad_model.get("world_pose").is_none(), "digest mismatch must never fabricate world_pose");
    assert!(bad_model["reason"].as_str().is_some_and(|r| r.contains("digest")));
}

/// F2 regression test: a footprint with two visible imported STEP bodies (different offsets,
/// KiCad rotations, scale_ppm and storage) plus one hidden body exposes both visible bodies
/// in MCP inspection and `BoardView::footprint_model` matching the renderer's poses without
/// reading STEP geometry.
#[test]
fn imported_step_bodies_expose_per_body_poses_matching_renderer_without_reading_bytes() {
    use crate::board::footprint_assets::{Asset, Axes, BodyModel, MediaType, Storage};

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    let rev = session.revision();
    session.apply("pcb.initialize_board_setup", &json!({"copper_layers": 2, "expected_revision": rev})).unwrap();

    let rev = session.revision();
    session.apply(crate::PLACE_RESISTOR, &json!({"x_nm": 0, "y_nm": 0, "expected_revision": rev})).unwrap();
    let symbol = session.project().unwrap().symbols().last().unwrap().id();
    let rev = session.revision();
    session
        .apply(
            crate::PLACE_FOOTPRINT,
            &json!({
                "symbol": symbol,
                "definition": "resistor-0402",
                "mapping": {"1": "1", "2": "2"},
                "x_nm": 10_000_000,
                "y_nm": 20_000_000,
                "expected_revision": rev
            }),
        )
        .unwrap();
    let fp_id = format!("footprint-{}", session.project().unwrap().board.footprints()[0].id);

    let payload_a: Arc<[u8]> = Arc::from(b"stub-step-a".as_slice());
    let payload_b: Arc<[u8]> = Arc::from(b"stub-step-b".as_slice());
    let sha_a = format!("{:x}", Sha256::digest(&payload_a));
    let sha_b = format!("{:x}", Sha256::digest(&payload_b));
    let path_a = format!("models/assets/{sha_a}.step");
    let path_b = format!("models/assets/{sha_b}.step");

    let mut candidate = session.project().unwrap().clone();
    Arc::make_mut(&mut candidate.asset_payloads).insert(path_a.clone(), Arc::clone(&payload_a));
    Arc::make_mut(&mut candidate.linked_steps).insert(sha_b.clone(), Arc::clone(&payload_b));
    let fp_key = candidate.board.footprints()[0].key().unwrap();
    let mut fp_def = (**candidate.board.definitions.get(&fp_key).unwrap()).clone();
    fp_def.assets = vec![
        Asset { id: "body-a".into(), sha256: sha_a.clone(), media_type: MediaType::Step, storage: Storage::Packaged, path: path_a },
        Asset { id: "body-b".into(), sha256: sha_b.clone(), media_type: MediaType::Step, storage: Storage::LibraryRelative, path: path_b },
    ];
    fp_def.imported_body_models = vec![
        BodyModel {
            asset: Some("body-a".into()),
            source_path: Some("parts/housing.step".into()),
            offset: Some(PointNm { x_nm: 1_000_000, y_nm: 2_000_000, z_nm: 500_000 }),
            rotation_mdeg: Some(Axes { x: 20_000, y: 30_000, z: 40_000 }),
            scale_ppm: Some(Axes { x: 1_000_000, y: 1_500_000, z: 2_000_000 }),
            opacity_ppm: None,
            visible: Some(true),
        },
        BodyModel {
            asset: Some("body-b".into()),
            source_path: Some("parts/shield.step".into()),
            offset: Some(PointNm { x_nm: -500_000, y_nm: 0, z_nm: 250_000 }),
            rotation_mdeg: Some(Axes { x: 0, y: 0, z: 90_000 }),
            scale_ppm: None,
            opacity_ppm: None,
            visible: None,
        },
        BodyModel {
            asset: Some("body-a".into()),
            source_path: Some("parts/hidden.step".into()),
            offset: None,
            rotation_mdeg: None,
            scale_ppm: None,
            opacity_ppm: None,
            visible: Some(false),
        },
    ];
    Arc::make_mut(&mut candidate.board).definitions.insert(fp_key, Arc::new(fp_def));
    session.change(candidate).unwrap();

    // Top side: both visible bodies reported, hidden body omitted.
    let top_inspect = session.inspect();
    let top_model = &top_inspect["project"]["board"]["footprints"][0]["model"];
    // Imported bodies are not a package or default-STEP binding: inspection says `imported`,
    // and pcb.inspect_model_states lists the same footprint as `unbound`, as documented.
    assert_eq!(top_model["binding"], "imported");
    let report = session.execute(crate::board::model_states::INSPECT_MODEL_STATES, &json!({})).unwrap();
    let row = report["model_states"]["footprints"].as_array().unwrap().iter().find(|row| row["footprint"] == fp_id).unwrap().clone();
    assert_eq!(row["state"], "unbound", "{row}");
    let bodies = top_model["bodies"].as_array().unwrap();
    assert_eq!(bodies.len(), 2, "hidden imported body must be omitted");
    assert_eq!(bodies[0]["storage"], "embed");
    assert_eq!(bodies[0]["kicad_rotation"], true);
    assert_eq!(bodies[0]["scale_ppm"], json!({"x": 1_000_000, "y": 1_500_000, "z": 2_000_000}));
    assert_eq!(bodies[1]["storage"], "link");
    assert_eq!(bodies[1]["kicad_rotation"], true);
    assert_eq!(bodies[0]["world_pose"]["translation_nm"], json!([11_000_000, -18_000_000, 500_000]));
    assert_eq!(bodies[1]["world_pose"]["translation_nm"], json!([9_500_000, -20_000_000, 250_000]));
    // KiCad transpose of (20°, 30°, 40°) maps +X to (0.663413948, -0.556670399, 0.5) and
    // scale_ppm (1.0, 1.5, 2.0) scales the three basis vectors accordingly.
    let axes = bodies[0]["world_pose"]["axes"].as_array().unwrap();
    let ax = axes[0].as_array().unwrap();
    assert!((ax[0].as_f64().unwrap() - 0.663_413_948).abs() < 1e-8);
    assert!((ax[1].as_f64().unwrap() + 0.556_670_399).abs() < 1e-8);
    assert!((ax[2].as_f64().unwrap() - 0.5).abs() < 1e-8);
    let axis_norm = |axis: &Value| {
        let a = axis.as_array().unwrap();
        let (x, y, z) = (a[0].as_f64().unwrap(), a[1].as_f64().unwrap(), a[2].as_f64().unwrap());
        (x * x + y * y + z * z).sqrt()
    };
    assert!((axis_norm(&axes[0]) - 1.0).abs() < 1e-8);
    assert!((axis_norm(&axes[1]) - 1.5).abs() < 1e-8);
    assert!((axis_norm(&axes[2]) - 2.0).abs() < 1e-8);

    // Move to bottom side at rotation 270° (-90°): without thickness, world_pose is omitted.
    let rev = session.revision();
    session
        .apply(
            crate::SET_FOOTPRINT_TRANSFORM,
            &json!({"footprint": fp_id, "x_nm": 10_000_000, "y_nm": 20_000_000, "rotation": 270, "side": "back", "expected_revision": rev}),
        )
        .unwrap();
    let no_t = session.inspect();
    assert!(no_t["project"]["board"]["footprints"][0]["model"]["pose_unavailable_reason"].as_str().is_some());
    assert!(no_t["project"]["board"]["footprints"][0]["model"]["bodies"][0].get("world_pose").is_none());

    // Declare 1.6 mm finished thickness: bottom-side KiCad 180° Z reconciliation applies.
    let mut setup = no_t["project"]["board"]["setup"].clone();
    setup["stackup"]["finished_thickness_nm"] = json!(1_600_000);
    let rev = session.revision();
    session.apply(crate::SET_BOARD_SETUP, &json!({"setup": setup, "expected_revision": rev})).unwrap();

    let board_target = session.project().unwrap().resolve_board(None).unwrap();
    let view_model = session.project().unwrap().board_view(board_target).unwrap().footprint_model(&fp_id, Some(session.libraries())).unwrap();
    assert_eq!(view_model.status, crate::board::model_pose::ModelBindingStatus::Imported, "Properties reads the same status");
    assert_eq!(view_model.bodies.len(), 2);
    // Body 2 has offset (-0.5, 0, 0.25) mm on bottom at (10, 20) rotated 270° -> eff_rot = 90°.
    // Rz(90°) · Ry(180°) · (-0.5, 0, 0.25) = (0, 0.5, -0.25), plus (10, -20, -1.6) = (10, -19.5, -1.85) mm.
    assert_eq!(view_model.bodies[1].world_pose.unwrap().translation_nm, [10_000_000, -19_500_000, -1_850_000]);
}

/// F3 regression test: `model.align_face` (explicit point+normal, pick+point, and model_bounds)
/// and `model.align_auto` (explicit model_bounds) infer and apply the footprint's pinned
/// `source_frame` for both `dry_run: true` and apply without reading STEP bytes.
#[test]
fn align_face_and_align_auto_apply_pinned_source_frame_for_explicit_inputs() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    const BOX: &[u8] = include_bytes!("../../../../geometry/tests/fixtures/step/box.step");
    let reads = Arc::new(AtomicUsize::new(0));
    let reads_clone = Arc::clone(&reads);

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    let rev = session.revision();
    session.apply("pcb.initialize_board_setup", &json!({"copper_layers": 2, "expected_revision": rev})).unwrap();

    let mut docs: Documents = [
        ("library.json", include_str!("../../../../../examples/native-parts/library.json")),
        ("symbols/resistor.json", include_str!("../../../../../examples/native-parts/symbols/resistor.json")),
        ("footprints/resistor-0603.json", include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json")),
        ("categories/resistor.json", include_str!("../../../../../examples/native-parts/categories/resistor.json")),
        ("parts/resistor.json", include_str!("../../../../../examples/native-parts/parts/resistor.json")),
        ("manufacturer-parts/test-resistor.json", include_str!("../../../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")),
    ]
    .into_iter()
    .map(|(p, t)| (p.into(), t.into()))
    .collect();

    let mut part: Value = serde_json::from_str(&docs["parts/resistor.json"]).unwrap();
    part["format"] = json!(crate::library::parts::BOUND_PART_FORMAT);
    part["packages"]["0603"]["model"] = json!({
        "kind": "library",
        "definition": {"library": "parts-demo", "id": "resistor-offset", "revision": 1}
    });
    docs.insert("parts/resistor.json".into(), part.to_string());
    let sha = format!("{:x}", Sha256::digest(BOX));
    let model_doc = json!({
        "format": "pcbcraft-model/1",
        "library": "parts-demo",
        "id": "resistor-offset",
        "revision": 1,
        "name": "Resistor +1mm Z Origin",
        "license": "CC0-1.0",
        "source": {"kind": "original", "reference": "pcbcraft", "locator": "tests"},
        "redistribution": "allowed",
        "geometry": {"kind": "step", "sha256": sha, "size_bytes": BOX.len()},
        "source_frame": {"origin_offset": {"x_nm": 0, "y_nm": 0, "z_nm": 1_000_000}}
    });
    docs.insert("models/resistor-offset.json".into(), model_doc.to_string());
    let source = NativeSource::load(&docs).unwrap().with_model_reader(move |_| {
        reads_clone.fetch_add(1, Ordering::SeqCst);
        Ok(BOX.to_vec())
    });
    session.install_library_source("native-parts", Arc::new(source)).unwrap();

    let reference = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    let resolved = session.libraries.resolve_part(&reference).unwrap();
    let digest = crate::library::sources::part_digest(resolved);
    let rev = session.revision();
    session
        .apply(
            crate::part_instances::PLACE_PART,
            &json!({
                "library": "parts-demo",
                "definition": "resistor",
                "definition_revision": 1,
                "package": "0603",
                "definition_digest": digest,
                "x_nm": 0,
                "y_nm": 0,
                "expected_revision": rev
            }),
        )
        .unwrap();
    let comp = session.project().unwrap().components.values().next().unwrap().id();
    let rev = session.revision();
    session.apply(crate::PLACE_ASSIGNED_FOOTPRINT, &json!({"component": comp, "x_nm": 0, "y_nm": 0, "expected_revision": rev})).unwrap();
    let fp_id = format!("footprint-{}", session.project().unwrap().board.footprints()[0].id);

    // 1. align_face with explicit point_nm (z = 0) + normal (-Z): pinned +1 mm Z source_frame requires offset.z = -1 mm.
    let face_preview = session
        .execute(ALIGN_FACE, &json!({"footprint": fp_id, "point_nm": {"x_nm": 0, "y_nm": 0, "z_nm": 0}, "normal": [0.0, 0.0, -1.0], "dry_run": true}))
        .unwrap();
    assert_eq!(parse_alignment(&face_preview).unwrap().offset, Some(PointNm { x_nm: 0, y_nm: 0, z_nm: -1_000_000 }));
    assert_eq!(face_preview["seated_z_nm"], 0);
    assert_eq!(face_preview["composed_with_source_frame"]["translation_nm"], json!([0, 0, 0]));

    let rev = session.revision();
    let face_apply = session
        .execute(
            ALIGN_FACE,
            &json!({"footprint": fp_id, "point_nm": {"x_nm": 0, "y_nm": 0, "z_nm": 0}, "normal": [0.0, 0.0, -1.0], "expected_revision": rev}),
        )
        .unwrap();
    assert_eq!(face_apply["applied"], true);
    assert_eq!(face_apply["draft"]["record"]["packages"]["0603"]["model"]["alignment"]["offset"]["z_nm"], -1_000_000);
    assert_eq!(session.revision(), rev);
    assert!(session.inspect()["project"]["board"]["footprints"][0]["model"].get("alignment").is_none());

    // Spinning in the YZ plane must preserve +X in both the preview and the editor draft.
    let mut spin = json!({
        "footprint": fp_id, "point_nm": {"x_nm": 0, "y_nm": 0, "z_nm": 0},
        "normal": [1.0, 0.0, 0.0], "target_normal": [1.0, 0.0, 0.0],
        "in_plane_rotation_mdeg": 90_000, "expected_revision": rev, "dry_run": true
    });
    let preview = session.execute(ALIGN_FACE, &spin).unwrap();
    assert_eq!(preview["normal_error_mdeg"], 0);
    assert_eq!(parse_alignment(&preview).unwrap().rotation_mdeg, Some(RotationMdeg { x: 270_000, y: 0, z: 0 }));
    spin["dry_run"] = json!(false);
    let applied = session.execute(ALIGN_FACE, &spin).unwrap();
    assert_eq!(applied["applied"], true);
    assert_eq!(applied["normal_error_mdeg"], 0);
    assert_eq!(applied["draft"]["record"]["packages"]["0603"]["model"]["alignment"], preview["alignment"]);

    // 2. align_face with pick + explicit point_nm also applies the pinned source_frame.
    let pick_preview = session
        .execute(
            ALIGN_FACE,
            &json!({"footprint": fp_id, "face": {"pick": [0.0, 0.0, -1.0]}, "point_nm": {"x_nm": 0, "y_nm": 0, "z_nm": 0}, "dry_run": true}),
        )
        .unwrap();
    assert_eq!(parse_alignment(&pick_preview).unwrap().offset, Some(PointNm { x_nm: 0, y_nm: 0, z_nm: -1_000_000 }));

    // 3. align_face with explicit model_bounds (min.z = 0) also applies the pinned source_frame.
    let bounds = json!({"min_nm": {"x_nm": -800_000, "y_nm": -400_000, "z_nm": 0}, "max_nm": {"x_nm": 800_000, "y_nm": 400_000, "z_nm": 500_000}});
    let bounds_face =
        session.execute(ALIGN_FACE, &json!({"footprint": fp_id, "face": "model_min_z", "model_bounds": bounds, "dry_run": true})).unwrap();
    assert_eq!(parse_alignment(&bounds_face).unwrap().offset, Some(PointNm { x_nm: 0, y_nm: 0, z_nm: -1_000_000 }));

    // Hypothetical inputs are previewable but cannot describe an edit to this binding.
    let before = session.inspect()["project"]["board"]["footprints"][0]["model"].clone();
    let revision = session.revision();
    let origin = json!({"x_nm": 0, "y_nm": 0, "z_nm": 0});
    let points = json!([origin, {"x_nm": 1_000_000, "y_nm": 0, "z_nm": 0}]);
    let other_frame = json!({"origin_offset": {"x_nm": 0, "y_nm": 0, "z_nm": 2_000_000}});
    for (cmd, mut params) in [
        (ALIGN_FACE, json!({"point_nm": origin, "normal": [0, 0, -1], "source_frame": other_frame})),
        (ALIGN_TWO_POINTS, json!({"model_points": points, "target_points": points, "source_frame": other_frame})),
        (ALIGN_AUTO, json!({"model_bounds": bounds, "source_frame": other_frame})),
        (ALIGN_AUTO, json!({"model_bounds": bounds, "model": {"library": "parts-demo", "id": "different", "revision": 1}})),
    ] {
        params["footprint"] = json!(fp_id);
        params["dry_run"] = json!(true);
        assert_eq!(session.execute(cmd, &params).unwrap()["applied"], false);
        params["dry_run"] = json!(false);
        params["expected_revision"] = json!(revision);
        let err = session.execute(cmd, &params).unwrap_err();
        assert_eq!(err.code(), crate::error_codes::ErrorCode::InvalidParams);
        assert_eq!(session.revision(), revision);
        assert_eq!(session.inspect()["project"]["board"]["footprints"][0]["model"], before);
    }

    // 4. align_auto with explicit model_bounds applies the pinned source_frame in preview and apply.
    let auto_preview = session.execute(ALIGN_AUTO, &json!({"footprint": fp_id, "model_bounds": bounds, "dry_run": true})).unwrap();
    assert_eq!(parse_alignment(&auto_preview).unwrap().offset.unwrap().z_nm, -1_000_000);
    assert_eq!(auto_preview["seated_z_nm"], 0);

    let rev = session.revision();
    let auto_apply = session.execute(ALIGN_AUTO, &json!({"footprint": fp_id, "model_bounds": bounds, "expected_revision": rev})).unwrap();
    assert_eq!(auto_apply["applied"], true);
    assert_eq!(auto_apply["draft"]["record"]["packages"]["0603"]["model"]["alignment"]["offset"]["z_nm"], -1_000_000);
    assert_eq!(session.revision(), rev);
    assert_eq!(session.inspect()["project"]["board"]["footprints"][0]["model"], before);

    // 5. Dry-run previews with an explicit valid board resolve the target's pinned source_frame,
    // while a foreign board UUID (even with a colliding local footprint ID) or an absent footprint
    // must be refused with NotFound in both immediate and deferred paths.
    let local_board = session.project().unwrap().board_target().unwrap().board;
    let foreign_board = if local_board == uuid::Uuid::nil() { uuid::Uuid::from_u128(1) } else { uuid::Uuid::nil() }.to_string();
    let valid_board = local_board.to_string();
    let missing_fp = "footprint-999999";

    let valid_face = session
        .execute(ALIGN_FACE, &json!({"board": valid_board, "footprint": fp_id, "point_nm": origin, "normal": [0.0, 0.0, -1.0], "dry_run": true}))
        .unwrap();
    assert_eq!(parse_alignment(&valid_face).unwrap().offset, Some(PointNm { x_nm: 0, y_nm: 0, z_nm: -1_000_000 }));
    let mut deferred_valid_face = session
        .prepare_model_align(
            ALIGN_FACE,
            &json!({"board": valid_board, "footprint": fp_id, "point_nm": origin, "normal": [0.0, 0.0, -1.0], "dry_run": true}),
        )
        .unwrap();
    assert!(deferred_valid_face.step());
    assert_eq!(deferred_valid_face.take_result().unwrap().unwrap(), valid_face);

    let valid_two_points = session
        .execute(
            ALIGN_TWO_POINTS,
            &json!({"board": valid_board, "footprint": fp_id, "model_points": points, "target_points": points, "dry_run": true}),
        )
        .unwrap();
    assert_eq!(parse_alignment(&valid_two_points).unwrap().offset, Some(PointNm { x_nm: 0, y_nm: 0, z_nm: -1_000_000 }));

    let fp_bounds = json!({"min_x_nm": -800_000, "max_x_nm": 800_000, "min_y_nm": -400_000, "max_y_nm": 400_000});
    let explicit_preview_cases = [
        (ALIGN_FACE, json!({"point_nm": origin, "normal": [0.0, 0.0, -1.0], "dry_run": true})),
        (ALIGN_FACE, json!({"face": "model_min_z", "model_bounds": bounds, "dry_run": true})),
        (ALIGN_FACE, json!({"face": {"pick": [0.0, 0.0, -1.0]}, "point_nm": origin, "dry_run": true})),
        (ALIGN_FACE, json!({"point_nm": origin, "normal": [0.0, 0.0, -1.0], "source_frame": other_frame, "dry_run": true})),
        (ALIGN_TWO_POINTS, json!({"model_points": points, "target_points": points, "dry_run": true})),
        (ALIGN_TWO_POINTS, json!({"model_points": points, "target_points": points, "source_frame": other_frame, "dry_run": true})),
        (ALIGN_AUTO, json!({"model_bounds": bounds, "footprint_bounds": fp_bounds, "dry_run": true})),
    ];

    for (cmd, base) in &explicit_preview_cases {
        // Foreign board UUID with colliding local footprint ID.
        let mut foreign_with_fp = base.clone();
        foreign_with_fp["board"] = json!(foreign_board);
        foreign_with_fp["footprint"] = json!(fp_id);
        let err = session.execute(cmd, &foreign_with_fp).unwrap_err();
        assert_eq!(err.code(), crate::error_codes::ErrorCode::NotFound, "foreign board + colliding footprint must fail for {cmd}: {foreign_with_fp}");
        if *cmd != ALIGN_TWO_POINTS {
            let deferred_err = session.prepare_model_align(cmd, &foreign_with_fp).err().unwrap();
            assert_eq!(
                deferred_err.code(),
                crate::error_codes::ErrorCode::NotFound,
                "deferred foreign board + colliding footprint must fail for {cmd}"
            );
        }

        // Foreign board UUID alone (no footprint).
        let mut foreign_only = base.clone();
        foreign_only["board"] = json!(foreign_board);
        let err = session.execute(cmd, &foreign_only).unwrap_err();
        assert_eq!(err.code(), crate::error_codes::ErrorCode::NotFound, "foreign board without footprint must fail for {cmd}: {foreign_only}");
        if *cmd != ALIGN_TWO_POINTS {
            let deferred_err = session.prepare_model_align(cmd, &foreign_only).err().unwrap();
            assert_eq!(deferred_err.code(), crate::error_codes::ErrorCode::NotFound, "deferred foreign board without footprint must fail for {cmd}");
        }

        // Absent footprint ID on the open board (with omitted and explicit valid board).
        for board_opt in [None, Some(valid_board.as_str())] {
            let mut absent_fp = base.clone();
            absent_fp["footprint"] = json!(missing_fp);
            if let Some(board) = board_opt {
                absent_fp["board"] = json!(board);
            }
            let err = session.execute(cmd, &absent_fp).unwrap_err();
            assert_eq!(err.code(), crate::error_codes::ErrorCode::NotFound, "absent footprint must fail for {cmd}: {absent_fp}");
            if *cmd != ALIGN_TWO_POINTS {
                let deferred_err = session.prepare_model_align(cmd, &absent_fp).err().unwrap();
                assert_eq!(deferred_err.code(), crate::error_codes::ErrorCode::NotFound, "deferred absent footprint must fail for {cmd}");
            }
        }
    }

    // Untargeted projectless previews keep working, while targeted previews without a project fail Unavailable.
    let mut empty = Session::default();
    let untargeted_face = json!({"point_nm": origin, "normal": [0.0, 0.0, -1.0], "dry_run": true});
    assert_eq!(empty.execute(ALIGN_FACE, &untargeted_face).unwrap()["applied"], false);
    let mut deferred_empty = empty.prepare_model_align(ALIGN_FACE, &untargeted_face).unwrap();
    assert!(deferred_empty.step());
    assert_eq!(deferred_empty.take_result().unwrap().unwrap()["applied"], false);
    let empty_two = empty.execute(ALIGN_TWO_POINTS, &json!({"model_points": points, "target_points": points, "dry_run": true})).unwrap();
    assert_eq!(empty_two["applied"], false);
    for (cmd, params) in [
        (ALIGN_FACE, json!({"footprint": fp_id, "point_nm": origin, "normal": [0.0, 0.0, -1.0], "dry_run": true})),
        (ALIGN_FACE, json!({"board": foreign_board, "point_nm": origin, "normal": [0.0, 0.0, -1.0], "dry_run": true})),
        (ALIGN_TWO_POINTS, json!({"footprint": fp_id, "model_points": points, "target_points": points, "dry_run": true})),
        (ALIGN_TWO_POINTS, json!({"board": foreign_board, "model_points": points, "target_points": points, "dry_run": true})),
    ] {
        assert_eq!(empty.execute(cmd, &params).unwrap_err().code(), crate::error_codes::ErrorCode::Unavailable, "{cmd}: {params}");
        if cmd != ALIGN_TWO_POINTS {
            let deferred_err = empty.prepare_model_align(cmd, &params).err().unwrap();
            assert_eq!(deferred_err.code(), crate::error_codes::ErrorCode::Unavailable, "deferred {cmd}: {params}");
        }
    }

    assert_eq!(reads.load(Ordering::SeqCst), 0, "explicit geometry inputs must never read STEP bytes");
}

/// F4 regression test: a footprint whose package binding is `NoBody` must refuse alignment
/// before touching any shared footprint-level `default_step`, leaving session revision and
/// sibling placement poses unchanged.
#[test]
fn align_helpers_refuse_no_body_without_mutating_shared_footprint_default() {
    const BOX: &[u8] = include_bytes!("../../../../geometry/tests/fixtures/step/box.step");

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    let rev = session.revision();
    session.apply("pcb.initialize_board_setup", &json!({"copper_layers": 2, "expected_revision": rev})).unwrap();

    let mut docs: Documents = [
        ("library.json", include_str!("../../../../../examples/native-parts/library.json")),
        ("symbols/resistor.json", include_str!("../../../../../examples/native-parts/symbols/resistor.json")),
        ("footprints/resistor-0603.json", include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json")),
        ("categories/resistor.json", include_str!("../../../../../examples/native-parts/categories/resistor.json")),
        ("parts/resistor.json", include_str!("../../../../../examples/native-parts/parts/resistor.json")),
        ("manufacturer-parts/test-resistor.json", include_str!("../../../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")),
    ]
    .into_iter()
    .map(|(p, t)| (p.into(), t.into()))
    .collect();

    let mut no_body_part: Value = serde_json::from_str(&docs["parts/resistor.json"]).unwrap();
    no_body_part["format"] = json!(crate::library::parts::BOUND_PART_FORMAT);
    no_body_part["id"] = json!("resistor-nobody");
    no_body_part["packages"]["0603"]["model"] = json!({"kind": "no_body"});
    docs.insert("parts/resistor-nobody.json".into(), no_body_part.to_string());

    let sha = format!("{:x}", Sha256::digest(BOX));
    let model_doc = json!({
        "format": "pcbcraft-model/1",
        "library": "parts-demo",
        "id": "resistor-shared",
        "revision": 1,
        "name": "Shared Default Body",
        "license": "CC0-1.0",
        "source": {"kind": "original", "reference": "pcbcraft", "locator": "tests"},
        "redistribution": "allowed",
        "geometry": {"kind": "step", "sha256": sha, "size_bytes": BOX.len()}
    });
    docs.insert("models/resistor-shared.json".into(), model_doc.to_string());
    let source = NativeSource::load(&docs).unwrap().with_model_reader(move |_| Ok(BOX.to_vec()));
    session.install_library_source("native-parts", Arc::new(source)).unwrap();

    // Place sibling (inherits footprint default) and no-body component (explicit NoBody).
    for (part_id, x_nm) in [("resistor", 0_i64), ("resistor-nobody", 10_000_000_i64)] {
        let reference = Reference { library: "parts-demo".into(), id: part_id.into(), revision: 1 };
        let resolved = session.libraries.resolve_part(&reference).unwrap();
        let digest = crate::library::sources::part_digest(resolved);
        let rev = session.revision();
        session
            .apply(
                crate::part_instances::PLACE_PART,
                &json!({
                    "library": "parts-demo",
                    "definition": part_id,
                    "definition_revision": 1,
                    "package": "0603",
                    "definition_digest": digest,
                    "x_nm": x_nm,
                    "y_nm": 0,
                    "expected_revision": rev
                }),
            )
            .unwrap();
    }
    let comp_ids: Vec<String> = session.project().unwrap().components.values().map(|c| c.id()).collect();
    for (idx, comp) in comp_ids.iter().enumerate() {
        let rev = session.revision();
        session
            .apply(
                crate::PLACE_ASSIGNED_FOOTPRINT,
                &json!({"component": comp, "x_nm": (idx as i64) * 10_000_000, "y_nm": 0, "expected_revision": rev}),
            )
            .unwrap();
    }

    // Attach shared default_step to the shared FootprintDefinition.
    let key = crate::library::sources::Key {
        library: "parts-demo".into(),
        kind: crate::library::sources::Kind::Model,
        id: "resistor-shared".into(),
        revision: 1,
    };
    let model_record = session.libraries.item(&key).unwrap().model().unwrap();
    let mut candidate = session.project().unwrap().clone();
    for def in Arc::make_mut(&mut candidate.board).definitions.values_mut() {
        let fp = Arc::make_mut(def);
        default_step::replace(&mut fp.assets, &mut fp.imported_body_models, Some((&model_record, None))).unwrap();
    }
    session.change(candidate).unwrap();

    let before = session.inspect();
    let fps = before["project"]["board"]["footprints"].as_array().unwrap();
    let nobody_fp = fps.iter().find(|f| f["model"]["binding"] == "no_body").unwrap()["id"].as_str().unwrap().to_owned();
    let sibling_before = fps.iter().find(|f| f["model"]["binding"] == "resolved").unwrap()["model"].clone();
    let rev_before = session.revision();

    let bounds = json!({"min_nm": {"x_nm": -500_000, "y_nm": -500_000, "z_nm": 0}, "max_nm": {"x_nm": 500_000, "y_nm": 500_000, "z_nm": 500_000}});
    for (cmd, params) in [
        (
            ALIGN_FACE,
            json!({"footprint": nobody_fp, "point_nm": {"x_nm": 0, "y_nm": 0, "z_nm": 500_000}, "normal": [0.0, 0.0, -1.0], "expected_revision": rev_before}),
        ),
        (
            ALIGN_TWO_POINTS,
            json!({
                "footprint": nobody_fp,
                "model_points": [{"x_nm": 0, "y_nm": 0, "z_nm": 0}, {"x_nm": 1_000_000, "y_nm": 0, "z_nm": 0}],
                "target_points": [{"x_nm": 0, "y_nm": 0, "z_nm": 0}, {"x_nm": 0, "y_nm": 1_000_000, "z_nm": 0}],
                "expected_revision": rev_before
            }),
        ),
        (ALIGN_AUTO, json!({"footprint": nobody_fp, "model_bounds": bounds, "expected_revision": rev_before})),
    ] {
        let err = session.execute(cmd, &params).unwrap_err();
        assert_eq!(err.code(), crate::error_codes::ErrorCode::InvalidParams, "{cmd} must refuse NoBody");
    }

    assert_eq!(session.revision(), rev_before, "refused NoBody alignment must not bump revision");
    let after = session.inspect();
    let sibling_after =
        after["project"]["board"]["footprints"].as_array().unwrap().iter().find(|f| f["model"]["binding"] == "resolved").unwrap()["model"].clone();
    assert_eq!(sibling_after, sibling_before, "sibling default_step pose must remain untouched");
}

/// F5 regression test: a 4×1 mm rectangular pad rotated 60° spans ~2.866×3.964 mm (long axis
/// along Y); `placed_model_bounds` and `model.align_auto` must use the rotated
/// pad bounds and select the 90° orientation rather than treating the pad as unrotated.
#[test]
fn align_auto_uses_rotated_pad_bounds_for_oblique_rectangular_pad() {
    use crate::board::definition::{FootprintDefinition, PadShape, RectPad};
    use crate::schematic::Point as BoardPoint;

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    let rev = session.revision();
    session.apply("pcb.initialize_board_setup", &json!({"copper_layers": 2, "expected_revision": rev})).unwrap();
    let rev = session.revision();
    session.apply(crate::PLACE_RESISTOR, &json!({"x_nm": 0, "y_nm": 0, "expected_revision": rev})).unwrap();
    let symbol = session.project().unwrap().symbols().last().unwrap().id();
    let rev = session.revision();
    session
        .apply(
            crate::PLACE_FOOTPRINT,
            &json!({
                "symbol": symbol,
                "definition": "resistor-0402",
                "mapping": {"1": "1", "2": "2"},
                "x_nm": 0,
                "y_nm": 0,
                "expected_revision": rev
            }),
        )
        .unwrap();
    let fp_id = format!("footprint-{}", session.project().unwrap().board.footprints()[0].id);

    // Replace the placed footprint's pads with a single 4×1 mm rectangular pad rotated 60°.
    let mut candidate = session.project().unwrap().clone();
    let fp_key = candidate.board.footprints()[0].key().unwrap();
    let mut fp_def: FootprintDefinition = (**candidate.board.definitions.get(&fp_key).unwrap()).clone();
    let mut pad: RectPad = fp_def.pads[0].clone();
    pad.number = "1".into();
    pad.center = BoardPoint { x_nm: 0, y_nm: 0 };
    pad.width_nm = 4_000_000;
    pad.height_nm = 1_000_000;
    pad.rotation = 60;
    pad.shape = PadShape::Rectangle;
    pad.corner_radius_nm = 0;
    pad.pad_stack = None;
    fp_def.pads = vec![pad];

    let bounds = placed_model_bounds(&fp_def, &candidate.board.footprints()[0]).unwrap();
    let width_nm = bounds.max_x_nm - bounds.min_x_nm;
    let height_nm = bounds.max_y_nm - bounds.min_y_nm;
    // 4*cos(60°) + 1*sin(60°) = 2.866025 mm; 4*sin(60°) + 1*cos(60°) = 3.964102 mm.
    assert!((width_nm - 2_866_025).abs() <= 10, "expected ~2.866 mm width, got {width_nm}");
    assert!((height_nm - 3_964_102).abs() <= 10, "expected ~3.964 mm height, got {height_nm}");
    assert!(height_nm > width_nm, "60° rotated 4×1 mm pad must be taller than wide");

    Arc::make_mut(&mut candidate.board).definitions.insert(fp_key, Arc::new(fp_def));
    session.change(candidate).unwrap();

    // A 4×2 mm model (long along X) must rotate 90° to match the ~2.866×3.964 mm pad bounds.
    let reply = session
        .execute(
            ALIGN_AUTO,
            &json!({
                "footprint": fp_id,
                "model_bounds": {
                    "min_nm": {"x_nm": -2_000_000, "y_nm": -1_000_000, "z_nm": 0},
                    "max_nm": {"x_nm": 2_000_000, "y_nm": 1_000_000, "z_nm": 1_000_000}
                },
                "dry_run": true
            }),
        )
        .unwrap();
    assert_eq!(reply["rotation_deg"], 90, "expected 90° rotation for 60° oblique pad: {reply}");
}

fn bound_resistor_0603() -> (Session, String) {
    const BOX: &[u8] = include_bytes!("../../../../geometry/tests/fixtures/step/box.step");

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    let rev = session.revision();
    session.apply("pcb.initialize_board_setup", &json!({"copper_layers": 2, "expected_revision": rev})).unwrap();

    let mut docs: Documents = [
        ("library.json", include_str!("../../../../../examples/native-parts/library.json")),
        ("symbols/resistor.json", include_str!("../../../../../examples/native-parts/symbols/resistor.json")),
        ("footprints/resistor-0603.json", include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json")),
        ("categories/resistor.json", include_str!("../../../../../examples/native-parts/categories/resistor.json")),
        ("parts/resistor.json", include_str!("../../../../../examples/native-parts/parts/resistor.json")),
        ("manufacturer-parts/test-resistor.json", include_str!("../../../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")),
    ]
    .into_iter()
    .map(|(p, t)| (p.into(), t.into()))
    .collect();

    let mut part: Value = serde_json::from_str(&docs["parts/resistor.json"]).unwrap();
    part["format"] = json!(crate::library::parts::BOUND_PART_FORMAT);
    part["packages"]["0603"]["model"] = json!({
        "kind": "library",
        "definition": {"library": "parts-demo", "id": "resistor-body", "revision": 1}
    });
    docs.insert("parts/resistor.json".into(), part.to_string());
    let sha = format!("{:x}", Sha256::digest(BOX));
    docs.insert(
        "models/resistor-body.json".into(),
        json!({
            "format": "pcbcraft-model/1",
            "library": "parts-demo",
            "id": "resistor-body",
            "revision": 1,
            "name": "Resistor Body",
            "license": "CC0-1.0",
            "source": {"kind": "original", "reference": "pcbcraft", "locator": "tests"},
            "redistribution": "allowed",
            "geometry": {"kind": "step", "sha256": sha, "size_bytes": BOX.len()}
        })
        .to_string(),
    );
    let source = NativeSource::load(&docs).unwrap().with_model_reader(|_| Ok(BOX.to_vec()));
    session.install_library_source("native-parts", Arc::new(source)).unwrap();

    let reference = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    let digest = crate::library::sources::part_digest(session.libraries.resolve_part(&reference).unwrap());
    let rev = session.revision();
    session
        .apply(
            crate::part_instances::PLACE_PART,
            &json!({
                "library": "parts-demo",
                "definition": "resistor",
                "definition_revision": 1,
                "package": "0603",
                "definition_digest": digest,
                "x_nm": 0,
                "y_nm": 0,
                "expected_revision": rev
            }),
        )
        .unwrap();
    let comp = session.project().unwrap().components.values().next().unwrap().id();
    let rev = session.revision();
    session.apply(crate::PLACE_ASSIGNED_FOOTPRINT, &json!({"component": comp, "x_nm": 0, "y_nm": 0, "expected_revision": rev})).unwrap();
    let fp_id = format!("footprint-{}", session.project().unwrap().board.footprints()[0].id);

    (session, fp_id)
}

/// Preview and draft use the same pin-one target with inferred or explicit bounds:
/// an explicit landmark, then the assembly orientation, then conventional pad numbers.
#[test]
fn align_auto_preserves_placed_pad1_polarity_with_explicit_footprint_bounds() {
    use crate::board::definition::{FootprintDefinition, PadShape, RectPad};
    use crate::schematic::Point as BoardPoint;

    let (mut session, fp_id) = bound_resistor_0603();
    // Replace pads with symmetric 4×2 mm bounds centered at origin: pad 1 at (-1, 0) mm, pad 2 at (+1, 0) mm.
    let mut candidate = session.project().unwrap().clone();
    let fp_key = candidate.board.footprints()[0].key().unwrap();
    let mut fp_def: FootprintDefinition = (**candidate.board.definitions.get(&fp_key).unwrap()).clone();
    let base_pad: RectPad = fp_def.pads[0].clone();
    let make_pad = |number: &str, x_nm: i64| {
        let mut p = base_pad.clone();
        p.number = number.into();
        p.center = BoardPoint { x_nm, y_nm: 0 };
        p.width_nm = 2_000_000;
        p.height_nm = 2_000_000;
        p.rotation = 0;
        p.shape = PadShape::Rectangle;
        p.corner_radius_nm = 0;
        p.pad_stack = None;
        p
    };
    fp_def.pads = vec![make_pad("1", -1_000_000), make_pad("2", 1_000_000)];
    let placed = &candidate.board.footprints()[0];
    let inferred_bounds = placed_model_bounds(&fp_def, placed).unwrap();
    let inferred_pad1 = placed_pin1(&fp_def, placed);
    assert_eq!(inferred_bounds, FootprintBounds { min_x_nm: -2_000_000, max_x_nm: 2_000_000, min_y_nm: -1_000_000, max_y_nm: 1_000_000 });
    assert_eq!(inferred_pad1, Some(Point2dNm { x_nm: -1_000_000, y_nm: 0 }));
    Arc::make_mut(&mut candidate.board).definitions.insert(fp_key.clone(), Arc::new(fp_def));
    session.change(candidate).unwrap();

    let model_bounds = json!({
        "min_nm": {"x_nm": -2_000_000, "y_nm": -1_000_000, "z_nm": 0},
        "max_nm": {"x_nm": 2_000_000, "y_nm": 1_000_000, "z_nm": 1_000_000}
    });
    let explicit_fp_bounds = json!({
        "min_x_nm": -2_000_000, "max_x_nm": 2_000_000, "min_y_nm": -1_000_000, "max_y_nm": 1_000_000
    });
    let model_pin1 = json!({"x_nm": 1_000_000, "y_nm": 0, "z_nm": 0});

    // 1. Preview (dry_run: true): inferred and equal explicit footprint_bounds must agree at 180°.
    let inferred_preview = session
        .execute(ALIGN_AUTO, &json!({"footprint": fp_id, "model_bounds": model_bounds, "model_pin1_nm": model_pin1, "dry_run": true}))
        .unwrap();
    let explicit_preview = session
        .execute(
            ALIGN_AUTO,
            &json!({
                "footprint": fp_id,
                "model_bounds": model_bounds,
                "footprint_bounds": explicit_fp_bounds,
                "model_pin1_nm": model_pin1,
                "dry_run": true
            }),
        )
        .unwrap();
    assert_eq!(inferred_preview["rotation_deg"], 180, "{inferred_preview}");
    assert_eq!(explicit_preview["rotation_deg"], 180, "{explicit_preview}");
    assert_eq!(explicit_preview["alignment"], inferred_preview["alignment"]);

    // 2. Apply draft (dry_run: false): inferred and equal explicit footprint_bounds must produce the same 180° draft.
    let rev = session.revision();
    let inferred_draft = session
        .execute(ALIGN_AUTO, &json!({"footprint": fp_id, "model_bounds": model_bounds, "model_pin1_nm": model_pin1, "expected_revision": rev}))
        .unwrap();
    let explicit_draft = session
        .execute(
            ALIGN_AUTO,
            &json!({
                "footprint": fp_id,
                "model_bounds": model_bounds,
                "footprint_bounds": explicit_fp_bounds,
                "model_pin1_nm": model_pin1,
                "expected_revision": rev
            }),
        )
        .unwrap();
    assert_eq!(inferred_draft["rotation_deg"], 180, "{inferred_draft}");
    assert_eq!(explicit_draft["rotation_deg"], 180, "{explicit_draft}");
    assert_eq!(explicit_draft["draft"], inferred_draft["draft"]);
    assert_eq!(explicit_draft["draft"]["record"]["packages"]["0603"]["model"]["alignment"]["rotation_mdeg"]["z"], 180_000);

    // 3. Explicit footprint_pin1_nm remains authoritative over placed pad 1.
    let override_pin1 = session
        .execute(
            ALIGN_AUTO,
            &json!({
                "footprint": fp_id,
                "model_bounds": model_bounds,
                "footprint_bounds": explicit_fp_bounds,
                "model_pin1_nm": model_pin1,
                "footprint_pin1_nm": {"x_nm": 1_000_000, "y_nm": 0},
                "dry_run": true
            }),
        )
        .unwrap();
    assert_eq!(override_pin1["rotation_deg"], 0, "explicit footprint_pin1_nm must override placed pad 1: {override_pin1}");

    // 4. The assembly mark points to pad 2, even though a pad numbered 1 also exists.
    let mut polarized = session.project().unwrap().clone();
    let def = Arc::make_mut(Arc::make_mut(&mut polarized.board).definitions.get_mut(&fp_key).unwrap());
    def.format = crate::board::definition::ORIENTATION_FORMAT.into();
    def.orientation = Some(crate::board::definition::Orientation { polarized: true, pin_1: Some("2".into()), zero: None });
    session.change(polarized).unwrap();
    for explicit_bounds in [false, true] {
        for dry_run in [true, false] {
            let mut params = json!({
                "footprint": fp_id, "model_bounds": model_bounds, "model_pin1_nm": model_pin1, "dry_run": dry_run
            });
            if explicit_bounds {
                params["footprint_bounds"] = explicit_fp_bounds.clone();
            }
            if !dry_run {
                params["expected_revision"] = json!(session.revision());
            }
            let aligned = session.execute(ALIGN_AUTO, &params).unwrap();
            assert_eq!(aligned["rotation_deg"], 0, "{params}: {aligned}");
            assert!(aligned["alignment"].is_null());
            if !dry_run {
                let model = &aligned["draft"]["record"]["packages"]["0603"]["model"];
                assert_eq!(model["kind"], "library");
                assert!(model.get("alignment").is_none(), "identity alignment must be omitted: {model}");
            }

            params["footprint_pin1_nm"] = json!({"x_nm": -1_000_000, "y_nm": 0});
            let overridden = session.execute(ALIGN_AUTO, &params).unwrap();
            assert_eq!(overridden["rotation_deg"], 180, "{params}: {overridden}");
            if !dry_run {
                assert_eq!(overridden["draft"]["record"]["packages"]["0603"]["model"]["alignment"]["rotation_mdeg"]["z"], 180_000);
            }
        }
    }

    // 5. Without an authored target, prefer 1 to A1 and fall back to bounds if neither exists.
    let mut candidate_no_pad1 = session.project().unwrap().clone();
    let mut fp_no_pad1: FootprintDefinition = (**candidate_no_pad1.board.definitions.get(&fp_key).unwrap()).clone();
    fp_no_pad1.orientation = None;
    fp_no_pad1.pads[0].number = "A1".into();
    fp_no_pad1.pads[1].number = "1".into();
    let placed = &candidate_no_pad1.board.footprints()[0];
    assert_eq!(placed_pin1(&fp_no_pad1, placed), Some(Point2dNm { x_nm: 1_000_000, y_nm: 0 }));
    fp_no_pad1.pads[1].number = "B1".into();
    assert_eq!(placed_pin1(&fp_no_pad1, placed), Some(Point2dNm { x_nm: -1_000_000, y_nm: 0 }));
    fp_no_pad1.pads[0].number = "A".into();
    fp_no_pad1.pads[1].number = "B".into();
    Arc::make_mut(&mut candidate_no_pad1.board).definitions.insert(fp_key, Arc::new(fp_no_pad1));
    session.change(candidate_no_pad1).unwrap();
    let bounds_only = session
        .execute(
            ALIGN_AUTO,
            &json!({
                "footprint": fp_id,
                "model_bounds": model_bounds,
                "footprint_bounds": explicit_fp_bounds,
                "model_pin1_nm": model_pin1,
                "dry_run": true
            }),
        )
        .unwrap();
    assert_eq!(bounds_only["rotation_deg"], 0, "bounds-only fallback must succeed without pad 1: {bounds_only}");
}

/// Review 11b F1 engine contract: `Session::prepare_model_align` validates admission without
/// reading STEP bytes, executes STEP reading and draft calculation only in `Job::step()`, honors
/// cooperative cancellation, and invalidates `Source::is_current` on project or library changes.
#[test]
fn prepare_model_align_defers_step_reads_and_invalidates_on_project_or_catalog_change() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    const BOX: &[u8] = include_bytes!("../../../../geometry/tests/fixtures/step/box.step");
    let reads = Arc::new(AtomicUsize::new(0));
    let reads_clone = Arc::clone(&reads);

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    let rev = session.revision();
    session.apply("pcb.initialize_board_setup", &json!({"copper_layers": 2, "expected_revision": rev})).unwrap();

    let mut docs: Documents = [
        ("library.json", include_str!("../../../../../examples/native-parts/library.json")),
        ("symbols/resistor.json", include_str!("../../../../../examples/native-parts/symbols/resistor.json")),
        ("footprints/resistor-0603.json", include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json")),
        ("categories/resistor.json", include_str!("../../../../../examples/native-parts/categories/resistor.json")),
        ("parts/resistor.json", include_str!("../../../../../examples/native-parts/parts/resistor.json")),
        ("manufacturer-parts/test-resistor.json", include_str!("../../../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")),
    ]
    .into_iter()
    .map(|(p, t)| (p.into(), t.into()))
    .collect();

    let mut part: Value = serde_json::from_str(&docs["parts/resistor.json"]).unwrap();
    part["format"] = json!(crate::library::parts::BOUND_PART_FORMAT);
    part["packages"]["0603"]["model"] = json!({
        "kind": "library",
        "definition": {"library": "parts-demo", "id": "resistor-body", "revision": 1}
    });
    docs.insert("parts/resistor.json".into(), part.to_string());
    let sha = format!("{:x}", Sha256::digest(BOX));
    docs.insert(
        "models/resistor-body.json".into(),
        json!({
            "format": "pcbcraft-model/1",
            "library": "parts-demo",
            "id": "resistor-body",
            "revision": 1,
            "name": "Resistor Body",
            "license": "CC0-1.0",
            "source": {"kind": "original", "reference": "pcbcraft", "locator": "tests"},
            "redistribution": "allowed",
            "geometry": {"kind": "step", "sha256": sha, "size_bytes": BOX.len()}
        })
        .to_string(),
    );
    let source = NativeSource::load(&docs).unwrap().with_model_reader(move |_| {
        reads_clone.fetch_add(1, Ordering::SeqCst);
        Ok(BOX.to_vec())
    });
    session.install_library_source("native-parts", Arc::new(source)).unwrap();

    let reference = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    let digest = crate::library::sources::part_digest(session.libraries.resolve_part(&reference).unwrap());
    let rev = session.revision();
    session
        .apply(
            crate::part_instances::PLACE_PART,
            &json!({
                "library": "parts-demo",
                "definition": "resistor",
                "definition_revision": 1,
                "package": "0603",
                "definition_digest": digest,
                "x_nm": 0,
                "y_nm": 0,
                "expected_revision": rev
            }),
        )
        .unwrap();
    let comp = session.project().unwrap().components.values().next().unwrap().id();
    let rev = session.revision();
    session.apply(crate::PLACE_ASSIGNED_FOOTPRINT, &json!({"component": comp, "x_nm": 0, "y_nm": 0, "expected_revision": rev})).unwrap();
    let fp_id = format!("footprint-{}", session.project().unwrap().board.footprints()[0].id);

    // ReadOnly refusal happens before scheduling any background work.
    let ro = Session::with_scope(SessionScope::ReadOnly);
    assert_eq!(
        ro.prepare_model_align(ALIGN_FACE, &json!({"face": "model_min_z", "dry_run": true})).err().map(|e| e.code()),
        Some(crate::error_codes::ErrorCode::OutOfScope)
    );

    // Prepare both ALIGN_FACE and ALIGN_AUTO: capture reads zero STEP bytes, step() matches execute().
    let rev = session.revision();
    for (cmd, params) in [
        (ALIGN_FACE, json!({"footprint": fp_id, "face": "model_min_z", "expected_revision": rev})),
        (ALIGN_AUTO, json!({"footprint": fp_id, "expected_revision": rev})),
    ] {
        reads.store(0, Ordering::SeqCst);
        let mut job = session.prepare_model_align(cmd, &params).unwrap();
        assert_eq!(reads.load(Ordering::SeqCst), 0, "{cmd} prepare must not read STEP bytes");
        assert!(job.source().is_current(&session));
        assert!(job.step());
        assert_eq!(reads.load(Ordering::SeqCst), 1, "{cmd} step must read STEP bytes once");
        let deferred = job.take_result().unwrap().unwrap();
        let headless = session.execute(cmd, &params).unwrap();
        assert_eq!(deferred, headless, "{cmd} deferred result must match headless execute");
    }

    // Cooperative cancellation before step() avoids reading STEP bytes and produces no output.
    reads.store(0, Ordering::SeqCst);
    let mut canceled = session.prepare_model_align(ALIGN_AUTO, &json!({"footprint": fp_id, "expected_revision": rev})).unwrap();
    canceled.cancellation().store(true, Ordering::Release);
    assert!(canceled.step());
    assert_eq!(reads.load(Ordering::SeqCst), 0, "canceled job must not read STEP bytes");
    assert!(canceled.take_result().is_none());

    // Source invalidation on project revision change and on library catalog mutation.
    let job_for_rev = session.prepare_model_align(ALIGN_AUTO, &json!({"footprint": fp_id, "dry_run": true})).unwrap();
    assert!(job_for_rev.source().is_current(&session));
    session.apply("project.rename", &json!({"name": "Changed"})).unwrap();
    assert!(!job_for_rev.source().is_current(&session), "project edit must invalidate captured source");

    let job_for_cat = session.prepare_model_align(ALIGN_AUTO, &json!({"footprint": fp_id, "dry_run": true})).unwrap();
    assert!(job_for_cat.source().is_current(&session));
    let refreshed = NativeSource::load(&docs).unwrap().with_model_reader(|_| Ok(BOX.to_vec()));
    session.install_library_source("native-parts", Arc::new(refreshed)).unwrap();
    assert!(!job_for_cat.source().is_current(&session), "catalog update must invalidate captured source");
}

/// Review 11a F1 regression: an oblique `face.pick` without `point_nm` must never seat a
/// fictitious axis-aligned bounding-box corner outside the solid. When only axis-aligned
/// `model_bounds` are supplied, oblique picks without `point_nm` are refused; when a bound STEP
/// solid is resolved, the actual supporting plane is derived from transformed STEP geometry.
/// Cardinal picks and explicit `point_nm` continue to work in both preview and draft modes.
#[test]
fn align_face_oblique_pick_uses_real_geometry_or_requires_point_nm() {
    use pcbcraft_geometry::substrate::{BoardPoint as SubPoint, OutlinePath};

    // Build a triangular prism with x >= 0, z >= 0, x + z <= 1 mm, extruded along Y in [0, 2 mm].
    // Its sloped face lies on x + z = 1 mm with outward normal [1, 0, 1]; the AABB corner (1, *, 1)
    // lies outside the prism by 1 / sqrt(2) mm (~707_107 nm).
    let prism_outline = [OutlinePath { points: vec![SubPoint([0, 0]), SubPoint([1_000_000, 0]), SubPoint([0, 1_000_000])], closed: true }];
    let prism_step = pcbcraft_geometry::substrate::build(&prism_outline, &[], 2_000_000).ok().map(|prism_z| {
        // Rx(+90°) + T(0, 2 mm, 0) maps (x, y, z) -> (x, 2 mm - z, y).
        let to_y_extrusion = Transform { axes: [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]], translation_nm: [0, 2_000_000, 0] };
        let prism = prism_z.transformed(&to_y_extrusion).unwrap();
        let bbox = prism.bounding_box().unwrap();
        assert_eq!(bbox.min_nm, [0, 0, 0]);
        assert_eq!(bbox.max_nm, [1_000_000, 2_000_000, 1_000_000]);
        pcbcraft_geometry::write_step("prism", &[prism]).unwrap()
    });

    let model_bytes: Vec<u8> = prism_step.clone().unwrap_or_else(|| include_bytes!("../../../../geometry/tests/fixtures/step/box.step").to_vec());

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    let rev = session.revision();
    session.apply("pcb.initialize_board_setup", &json!({"copper_layers": 2, "expected_revision": rev})).unwrap();

    let mut docs: Documents = [
        ("library.json", include_str!("../../../../../examples/native-parts/library.json")),
        ("symbols/resistor.json", include_str!("../../../../../examples/native-parts/symbols/resistor.json")),
        ("footprints/resistor-0603.json", include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json")),
        ("categories/resistor.json", include_str!("../../../../../examples/native-parts/categories/resistor.json")),
        ("parts/resistor.json", include_str!("../../../../../examples/native-parts/parts/resistor.json")),
        ("manufacturer-parts/test-resistor.json", include_str!("../../../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")),
    ]
    .into_iter()
    .map(|(p, t)| (p.into(), t.into()))
    .collect();

    let mut part: Value = serde_json::from_str(&docs["parts/resistor.json"]).unwrap();
    part["format"] = json!(crate::library::parts::BOUND_PART_FORMAT);
    part["packages"]["0603"]["model"] = json!({
        "kind": "library",
        "definition": {"library": "parts-demo", "id": "prism-body", "revision": 1}
    });
    docs.insert("parts/resistor.json".into(), part.to_string());
    let sha = format!("{:x}", Sha256::digest(&model_bytes));
    docs.insert(
        "models/prism-body.json".into(),
        json!({
            "format": "pcbcraft-model/1",
            "library": "parts-demo",
            "id": "prism-body",
            "revision": 1,
            "name": "Triangular Prism",
            "license": "CC0-1.0",
            "source": {"kind": "original", "reference": "pcbcraft", "locator": "tests"},
            "redistribution": "allowed",
            "geometry": {"kind": "step", "sha256": sha, "size_bytes": model_bytes.len()}
        })
        .to_string(),
    );
    let bytes_for_reader = model_bytes.clone();
    let source = NativeSource::load(&docs).unwrap().with_model_reader(move |_| Ok(bytes_for_reader.clone()));
    session.install_library_source("native-parts", Arc::new(source)).unwrap();

    let reference = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    let digest = crate::library::sources::part_digest(session.libraries.resolve_part(&reference).unwrap());
    let rev = session.revision();
    session
        .apply(
            crate::part_instances::PLACE_PART,
            &json!({
                "library": "parts-demo",
                "definition": "resistor",
                "definition_revision": 1,
                "package": "0603",
                "definition_digest": digest,
                "x_nm": 0,
                "y_nm": 0,
                "expected_revision": rev
            }),
        )
        .unwrap();
    let comp = session.project().unwrap().components.values().next().unwrap().id();
    let rev = session.revision();
    session.apply(crate::PLACE_ASSIGNED_FOOTPRINT, &json!({"component": comp, "x_nm": 0, "y_nm": 0, "expected_revision": rev})).unwrap();
    let fp_id = format!("footprint-{}", session.project().unwrap().board.footprints()[0].id);

    let prism_bounds = json!({
        "min_nm": {"x_nm": 0, "y_nm": 0, "z_nm": 0},
        "max_nm": {"x_nm": 1_000_000, "y_nm": 2_000_000, "z_nm": 1_000_000}
    });

    // 1. Oblique pick with only axis-aligned `model_bounds` and no `point_nm` is refused in both preview and draft.
    let rev = session.revision();
    let refused_preview =
        session.execute(ALIGN_FACE, &json!({"face": {"pick": [1.0, 0.0, 1.0]}, "model_bounds": prism_bounds, "dry_run": true})).unwrap_err();
    assert_eq!(refused_preview.code(), crate::error_codes::ErrorCode::InvalidParams);
    let refused_draft = session
        .execute(ALIGN_FACE, &json!({"footprint": fp_id, "face": {"pick": [1.0, 0.0, 1.0]}, "model_bounds": prism_bounds, "expected_revision": rev}))
        .unwrap_err();
    assert_eq!(refused_draft.code(), crate::error_codes::ErrorCode::InvalidParams);
    assert_eq!(session.revision(), rev);

    // 2. All 6 cardinal picks without `point_nm` remain supported with `model_bounds` and seat real face points onto Z = 0.
    for (normal, real_face_pt) in [
        ([1.0, 0.0, 0.0], [1_000_000, 500_000, 0]),
        ([-1.0, 0.0, 0.0], [0, 500_000, 500_000]),
        ([0.0, 1.0, 0.0], [250_000, 2_000_000, 250_000]),
        ([0.0, -1.0, 0.0], [250_000, 0, 250_000]),
        ([0.0, 0.0, 1.0], [0, 500_000, 1_000_000]),
        ([0.0, 0.0, -1.0], [500_000, 500_000, 0]),
    ] {
        let reply = session.execute(ALIGN_FACE, &json!({"face": {"pick": normal}, "model_bounds": prism_bounds, "dry_run": true})).unwrap();
        let tf = parse_alignment(&reply).map_or(Transform::IDENTITY, |a| a.to_transform());
        let seated = tf.apply_point_nm(real_face_pt);
        assert!(seated[2].abs() <= 1, "cardinal pick {normal:?} left face point at z={}", seated[2]);
    }

    // 3. Explicit `point_nm` on the sloped face works with oblique `face.pick` in both preview and draft.
    let explicit_preview = session
        .execute(
            ALIGN_FACE,
            &json!({
                "face": {"pick": [1.0, 0.0, 1.0]},
                "point_nm": {"x_nm": 500_000, "y_nm": 1_000_000, "z_nm": 500_000},
                "dry_run": true
            }),
        )
        .unwrap();
    let explicit_draft = session
        .execute(
            ALIGN_FACE,
            &json!({
                "footprint": fp_id,
                "face": {"pick": [1.0, 0.0, 1.0]},
                "point_nm": {"x_nm": 500_000, "y_nm": 1_000_000, "z_nm": 500_000},
                "expected_revision": rev
            }),
        )
        .unwrap();
    assert_eq!(explicit_draft["applied"], true);
    assert_eq!(explicit_draft["alignment"], explicit_preview["alignment"]);
    let explicit_tf = parse_alignment(&explicit_draft).unwrap().to_transform();
    for pt in [[1_000_000, 0, 0], [0, 2_000_000, 1_000_000], [500_000, 1_000_000, 500_000]] {
        assert!(explicit_tf.apply_point_nm(pt)[2].abs() <= 1, "explicit oblique pick missed real face point {pt:?}");
    }

    // 4. With real STEP geometry bound to the footprint (no `point_nm`, no `model_bounds`),
    // oblique `face.pick` derives the real supporting plane from STEP geometry in both preview and draft.
    if prism_step.is_some() {
        let preview = session.execute(ALIGN_FACE, &json!({"footprint": fp_id, "face": {"pick": [1.0, 0.0, 1.0]}, "dry_run": true})).unwrap();
        let draft = session.execute(ALIGN_FACE, &json!({"footprint": fp_id, "face": {"pick": [1.0, 0.0, 1.0]}, "expected_revision": rev})).unwrap();
        assert_eq!(draft["applied"], true);
        assert_eq!(draft["alignment"], preview["alignment"]);
        assert_eq!(draft["draft"]["record"]["packages"]["0603"]["model"]["alignment"], draft["alignment"]);
        assert_eq!(session.revision(), rev);

        let draft_alignment: Alignment = serde_json::from_value(draft["draft"]["record"]["packages"]["0603"]["model"]["alignment"].clone()).unwrap();
        let tf = draft_alignment.to_transform();
        // Every real point on the sloped face x + z = 1 mm lands on Z = 0 (never +0.707107 mm).
        for face_pt in [[1_000_000, 0, 0], [0, 0, 1_000_000], [1_000_000, 2_000_000, 0], [0, 2_000_000, 1_000_000], [500_000, 1_000_000, 500_000]] {
            let landed = tf.apply_point_nm(face_pt);
            assert!(landed[2].abs() <= 1, "STEP oblique pick did not seat real face point {face_pt:?}: landed={landed:?}");
        }
        // The right-angle edge opposite the sloped face rests at +1/sqrt(2) mm above Z = 0.
        let opposite = tf.apply_point_nm([0, 0, 0]);
        assert!((opposite[2] - 707_107).abs() <= 2, "opposite edge should sit at +707_107 nm, got {opposite:?}");
        let n_out = tf.apply_vector(normalize([1.0, 0.0, 1.0]).unwrap());
        assert!((n_out[2] + 1.0).abs() < 1e-5, "transformed outward normal must face -Z: {n_out:?}");

        // Also verify oblique STEP pick with a non-trivial Y-up + origin_offset source_frame.
        let sf_json = json!({"up_axis": "y", "origin_offset": {"x_nm": 100_000, "y_nm": -200_000, "z_nm": 300_000}});
        let sf: SourceFrame = serde_json::from_value(sf_json.clone()).unwrap();
        let sf_preview = session
            .execute(ALIGN_FACE, &json!({"footprint": fp_id, "face": {"pick": [1.0, 0.0, 1.0]}, "source_frame": sf_json, "dry_run": true}))
            .unwrap();
        let sf_alignment = parse_alignment(&sf_preview).unwrap();
        let composed = model_to_footprint_transform(Some(&sf_alignment), Some(&sf));
        for face_pt in [[1_000_000, 0, 0], [0, 2_000_000, 1_000_000], [500_000, 1_000_000, 500_000]] {
            let landed = composed.apply_point_nm(face_pt);
            assert!(landed[2].abs() <= 1, "source-framed STEP oblique pick missed {face_pt:?}: landed={landed:?}");
        }
        let sf_opposite = composed.apply_point_nm([0, 0, 0]);
        assert!((sf_opposite[2] - 707_107).abs() <= 2, "source-framed opposite edge: {sf_opposite:?}");
    }
}

/// Review 11a F1 regression: when the project model storage default is `embed`, geometry-based
/// `model.align_face` (`model_min_z`) and `model.align_auto` (without `model_bounds`) must still
/// read verified library bytes for a linked footprint `default_step` (no part pin for that model)
/// and for unpinned catalog-only `model` preview references, while continuing to require verified
/// embedded payloads for actual embedded bindings and performing zero STEP reads on ordinary
/// inspection.
#[test]
fn linked_default_and_unpinned_preview_align_under_embed_default() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    // Use three distinct STEP payloads so the linked default and unpinned catalog preview
    // hashes are never present in `project.asset_payloads`.
    const LINKED_STEP: &[u8] = include_bytes!("../../../../geometry/tests/fixtures/step/mapped_offset_origin.step");
    const EMBEDDED_STEP: &[u8] = include_bytes!("../../../../geometry/tests/fixtures/step/box.step");
    const CATALOG_STEP: &[u8] = include_bytes!("../../../../geometry/tests/fixtures/step/cylinder.step");
    let linked_sha = format!("{:x}", Sha256::digest(LINKED_STEP));
    let embedded_sha = format!("{:x}", Sha256::digest(EMBEDDED_STEP));
    let catalog_sha = format!("{:x}", Sha256::digest(CATALOG_STEP));
    assert_ne!(linked_sha, embedded_sha);
    assert_ne!(catalog_sha, embedded_sha);
    assert_ne!(linked_sha, catalog_sha);

    let reads = Arc::new(AtomicUsize::new(0));
    let reads_clone = Arc::clone(&reads);

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    let rev = session.revision();
    session.apply("pcb.initialize_board_setup", &json!({"copper_layers": 2, "expected_revision": rev})).unwrap();

    let mut docs: Documents = [
        ("library.json", include_str!("../../../../../examples/native-parts/library.json")),
        ("symbols/resistor.json", include_str!("../../../../../examples/native-parts/symbols/resistor.json")),
        ("footprints/resistor-0603.json", include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json")),
        ("categories/resistor.json", include_str!("../../../../../examples/native-parts/categories/resistor.json")),
        ("parts/resistor.json", include_str!("../../../../../examples/native-parts/parts/resistor.json")),
        ("manufacturer-parts/test-resistor.json", include_str!("../../../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")),
    ]
    .into_iter()
    .map(|(p, t)| (p.into(), t.into()))
    .collect();

    let mut pinned_part: Value = serde_json::from_str(&docs["parts/resistor.json"]).unwrap();
    pinned_part["format"] = json!(crate::library::parts::BOUND_PART_FORMAT);
    pinned_part["id"] = json!("resistor-pinned");
    pinned_part["packages"]["0603"]["model"] = json!({
        "kind": "library",
        "definition": {"library": "parts-demo", "id": "resistor-embedded", "revision": 1}
    });
    docs.insert("parts/resistor-pinned.json".into(), pinned_part.to_string());

    for (id, name, bytes, sha, source_frame) in [
        (
            "resistor-yup",
            "Resistor Y-up Linked Default",
            LINKED_STEP,
            &linked_sha,
            Some(json!({"up_axis": "y", "origin_offset": {"x_nm": 100_000, "y_nm": -200_000, "z_nm": -350_000}})),
        ),
        ("resistor-embedded", "Resistor Embedded Pin", EMBEDDED_STEP, &embedded_sha, None),
        ("resistor-catalog-only", "Resistor Unpinned Catalog Preview", CATALOG_STEP, &catalog_sha, None),
    ] {
        let mut model_doc = json!({
            "format": "pcbcraft-model/1",
            "library": "parts-demo",
            "id": id,
            "revision": 1,
            "name": name,
            "license": "CC0-1.0",
            "source": {"kind": "original", "reference": "pcbcraft", "locator": "tests"},
            "redistribution": "allowed",
            "geometry": {"kind": "step", "sha256": sha, "size_bytes": bytes.len()}
        });
        if let Some(sf) = source_frame {
            model_doc["source_frame"] = sf;
        }
        docs.insert(format!("models/{id}.json"), model_doc.to_string());
    }
    let linked_sha_reader = linked_sha.clone();
    let embedded_sha_reader = embedded_sha.clone();
    let catalog_sha_reader = catalog_sha.clone();
    let source = NativeSource::load(&docs).unwrap().with_model_reader(move |record| {
        reads_clone.fetch_add(1, Ordering::SeqCst);
        if record.geometry.sha256 == linked_sha_reader {
            Ok(LINKED_STEP.to_vec())
        } else if record.geometry.sha256 == embedded_sha_reader {
            Ok(EMBEDDED_STEP.to_vec())
        } else if record.geometry.sha256 == catalog_sha_reader {
            Ok(CATALOG_STEP.to_vec())
        } else {
            Err("unexpected model digest".into())
        }
    });
    session.install_library_source("native-parts", Arc::new(source)).unwrap();

    // Place unpinned `resistor` (no part model pin) and `resistor-pinned` (embedded part pin).
    let mut place_and_footprint = |part_id: &str, x_nm: i64| -> String {
        let reference = Reference { library: "parts-demo".into(), id: part_id.into(), revision: 1 };
        let digest = crate::library::sources::part_digest(session.libraries.resolve_part(&reference).unwrap());
        let rev = session.revision();
        session
            .apply(
                crate::part_instances::PLACE_PART,
                &json!({
                    "library": "parts-demo",
                    "definition": part_id,
                    "definition_revision": 1,
                    "package": "0603",
                    "definition_digest": digest,
                    "x_nm": x_nm,
                    "y_nm": 0,
                    "expected_revision": rev
                }),
            )
            .unwrap();
        let comp = session
            .project()
            .unwrap()
            .components
            .values()
            .find(|c| c.part.as_ref().is_some_and(|p| p.resolved.definition.id == part_id))
            .unwrap()
            .id();
        let rev = session.revision();
        session.apply(crate::PLACE_ASSIGNED_FOOTPRINT, &json!({"component": comp, "x_nm": x_nm, "y_nm": 0, "expected_revision": rev})).unwrap();
        format!("footprint-{}", session.project().unwrap().board.footprints().last().unwrap().id)
    };
    let fp_linked = place_and_footprint("resistor", 0);
    let fp_embedded = place_and_footprint("resistor-pinned", 10_000_000);

    // Attach a linked `default_step` for `resistor-yup` (not pinned by any part).
    let linked_key = crate::library::sources::Key {
        library: "parts-demo".into(),
        kind: crate::library::sources::Kind::Model,
        id: "resistor-yup".into(),
        revision: 1,
    };
    let linked_record = session.libraries.item(&linked_key).unwrap().model().unwrap();
    let initial_alignment = Alignment {
        offset: Some(PointNm { x_nm: 1_000_000, y_nm: 2_000_000, z_nm: 500_000 }),
        rotation_mdeg: Some(RotationMdeg { x: 0, y: 0, z: 90_000 }),
    };
    let mut candidate = session.project().unwrap().clone();
    let fp_key = candidate.board.footprints()[0].key().unwrap();
    let mut fp_def = (**candidate.board.definitions.get(&fp_key).unwrap()).clone();
    default_step::replace(&mut fp_def.assets, &mut fp_def.imported_body_models, Some((&linked_record, Some(initial_alignment)))).unwrap();
    Arc::make_mut(&mut candidate.board).definitions.insert(fp_key, Arc::new(fp_def));
    session.change(candidate).unwrap();

    // Switch project default model storage to Embed: only pinned part models embed.
    let rev = session.revision();
    session.apply(crate::part_instances::model_storage::SET_MODEL_STORAGE, &json!({"default": "embed", "expected_revision": rev})).unwrap();
    assert_eq!(session.project().unwrap().model_storage().default, crate::part_instances::model_storage::ModelMode::Embed);
    reads.store(0, Ordering::SeqCst);

    // Ordinary inspection must perform zero STEP reads and report Link for default_step, Embed for pinned part.
    let inspect = session.inspect();
    assert_eq!(reads.load(Ordering::SeqCst), 0, "ordinary inspection must never read STEP bytes");
    let footprints = inspect["project"]["board"]["footprints"].as_array().unwrap();
    let linked_model = &footprints.iter().find(|f| f["id"] == fp_linked).unwrap()["model"];
    let embedded_model = &footprints.iter().find(|f| f["id"] == fp_embedded).unwrap()["model"];
    assert_eq!(linked_model["binding"], "resolved");
    assert_eq!(linked_model["storage"], "link");
    assert_eq!(embedded_model["binding"], "resolved");
    assert_eq!(embedded_model["storage"], "embed");
    assert!(linked_model.get("state").is_none() && embedded_model.get("state").is_none(), "inspection never claims a verified model state");

    let rev = session.revision();
    // 1. Linked footprint default: inferred-bounds align_face (model_min_z) preview & draft under Embed default.
    reads.store(0, Ordering::SeqCst);
    let face_preview = session.execute(ALIGN_FACE, &json!({"footprint": fp_linked, "face": "model_min_z", "dry_run": true})).unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 1, "linked default align_face preview must read verified library STEP");
    assert_eq!(face_preview["applied"], false);
    assert_eq!(face_preview["seated_z_nm"], 0);

    reads.store(0, Ordering::SeqCst);
    let face_draft = session.execute(ALIGN_FACE, &json!({"footprint": fp_linked, "face": "model_min_z", "expected_revision": rev})).unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 1, "linked default align_face draft must read verified library STEP");
    assert_eq!(face_draft["applied"], true);
    assert_eq!(face_draft["alignment"], face_preview["alignment"]);
    assert_eq!(face_draft["draft"]["kind"], "footprint");
    let face_item: crate::authoring::Item = serde_json::from_value(face_draft["draft"]["item"].clone()).unwrap();
    let face_link = default_step::read(&face_item.assets, &face_item.imported_body_models).unwrap();
    assert_eq!(face_link.model, linked_record.reference());
    assert_eq!(face_link.alignment, parse_alignment(&face_draft));

    // 2. Linked footprint default: inferred-bounds align_auto (no model_bounds) preview, draft & deferred job.
    reads.store(0, Ordering::SeqCst);
    let auto_preview = session.execute(ALIGN_AUTO, &json!({"footprint": fp_linked, "dry_run": true})).unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 1, "linked default align_auto preview must read verified library STEP");
    assert_eq!(auto_preview["applied"], false);
    assert_eq!(auto_preview["seated_z_nm"], 0);

    reads.store(0, Ordering::SeqCst);
    let auto_draft = session.execute(ALIGN_AUTO, &json!({"footprint": fp_linked, "expected_revision": rev})).unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 1, "linked default align_auto draft must read verified library STEP");
    assert_eq!(auto_draft["applied"], true);
    assert_eq!(auto_draft["alignment"], auto_preview["alignment"]);
    assert_eq!(auto_draft["draft"]["kind"], "footprint");
    let auto_item: crate::authoring::Item = serde_json::from_value(auto_draft["draft"]["item"].clone()).unwrap();
    let auto_link = default_step::read(&auto_item.assets, &auto_item.imported_body_models).unwrap();
    assert_eq!(auto_link.model, linked_record.reference());
    assert_eq!(auto_link.alignment, parse_alignment(&auto_draft));

    reads.store(0, Ordering::SeqCst);
    let mut job = session.prepare_model_align(ALIGN_AUTO, &json!({"footprint": fp_linked, "expected_revision": rev})).unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 0, "prepare_model_align must not read STEP bytes");
    assert!(job.step());
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    assert_eq!(job.take_result().unwrap().unwrap(), auto_draft);

    // 3. Unpinned catalog-only preview reference under Embed default uses verified library bytes.
    let catalog_only_ref = json!({"library": "parts-demo", "id": "resistor-catalog-only", "revision": 1});
    let fp_bounds = json!({"min_x_nm": -1_000_000, "max_x_nm": 1_000_000, "min_y_nm": -500_000, "max_y_nm": 500_000});
    reads.store(0, Ordering::SeqCst);
    let catalog_preview = session.execute(ALIGN_AUTO, &json!({"model": catalog_only_ref, "footprint_bounds": fp_bounds, "dry_run": true})).unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 1, "unpinned catalog preview must read verified library STEP");
    assert_eq!(catalog_preview["applied"], false);
    assert_eq!(catalog_preview["seated_z_nm"], 0);

    // 4. Actual embedded binding uses verified embedded payload without reading the library.
    reads.store(0, Ordering::SeqCst);
    let emb_face = session.execute(ALIGN_FACE, &json!({"footprint": fp_embedded, "face": "model_min_z", "expected_revision": rev})).unwrap();
    let emb_auto = session.execute(ALIGN_AUTO, &json!({"footprint": fp_embedded, "expected_revision": rev})).unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 0, "embedded binding alignment must read embedded payload, not library");
    assert_eq!(emb_face["draft"]["kind"], "part");
    assert_eq!(emb_auto["draft"]["kind"], "part");
    assert_eq!(session.revision(), rev);

    // 5. Corrupt embedded payload must be refused without falling back to installed library bytes.
    assert!(session.project().unwrap().asset_payload(&assets::model_asset_path(&linked_sha)).is_none());
    assert!(session.project().unwrap().asset_payload(&assets::model_asset_path(&catalog_sha)).is_none());
    let asset_path = assets::model_asset_path(&embedded_sha);
    let embedded_ref = json!({"library": "parts-demo", "id": "resistor-embedded", "revision": 1});
    let mut corrupt = session.project().unwrap().clone();
    Arc::make_mut(&mut corrupt.asset_payloads).insert(asset_path.clone(), Arc::from(b"corrupt-step-bytes".as_slice()));
    session.change(corrupt).unwrap();
    let rev = session.revision();
    reads.store(0, Ordering::SeqCst);
    for (cmd, params) in [
        (ALIGN_FACE, json!({"footprint": fp_embedded, "face": "model_min_z", "dry_run": true})),
        (ALIGN_FACE, json!({"footprint": fp_embedded, "face": "model_min_z", "expected_revision": rev})),
        (ALIGN_AUTO, json!({"footprint": fp_embedded, "dry_run": true})),
        (ALIGN_AUTO, json!({"footprint": fp_embedded, "expected_revision": rev})),
        (ALIGN_AUTO, json!({"model": embedded_ref, "footprint_bounds": fp_bounds, "dry_run": true})),
    ] {
        let err = session.execute(cmd, &params).unwrap_err();
        assert_eq!(err.code(), crate::error_codes::ErrorCode::Unavailable, "corrupt embedded payload must refuse {cmd}: {params}");
    }
    assert_eq!(reads.load(Ordering::SeqCst), 0, "corrupt embedded payload must never fall back to library");
    // Ordinary inspection reports the contract's metadata-only verdict for the wrongly sized
    // payload (never `resolved` or `bound`), still without reading STEP bytes.
    let binding_of = |session: &Session, fp: &str| -> Value {
        session.inspect()["project"]["board"]["footprints"].as_array().unwrap().iter().find(|f| f["id"] == fp).unwrap()["model"].clone()
    };
    let corrupt_model = binding_of(&session, &fp_embedded);
    assert_eq!(corrupt_model["binding"], "hash_mismatch", "{corrupt_model}");
    assert!(corrupt_model["reason"].as_str().unwrap().contains(&asset_path), "{corrupt_model}");
    assert!(corrupt_model["world_pose"].is_object(), "the pose still composes from metadata: {corrupt_model}");
    let board_target = session.project().unwrap().resolve_board(None).unwrap();
    let properties_model =
        session.project().unwrap().board_view(board_target).unwrap().footprint_model(&fp_embedded, Some(session.libraries())).unwrap();
    assert_eq!(properties_model.status, crate::board::model_pose::ModelBindingStatus::HashMismatch, "Properties reads the same status");
    assert_eq!(reads.load(Ordering::SeqCst), 0, "inspecting a corrupt embedded payload must not read STEP bytes");
    let contract_state = |session: &mut Session, fp: &str| -> Value {
        let report = session.execute(crate::board::model_states::INSPECT_MODEL_STATES, &json!({})).unwrap();
        report["model_states"]["footprints"].as_array().unwrap().iter().find(|row| row["footprint"] == fp).unwrap()["state"].clone()
    };
    assert_eq!(contract_state(&mut session, &fp_embedded), corrupt_model["binding"], "inspection agrees with pcb.inspect_model_states");

    // 6. Missing embedded payload must also be refused without falling back to installed library bytes,
    // while ordinary inspection still performs zero STEP reads.
    let mut missing = session.project().unwrap().clone();
    Arc::make_mut(&mut missing.asset_payloads).remove(&asset_path);
    session.change(missing).unwrap();
    let rev = session.revision();
    reads.store(0, Ordering::SeqCst);
    for (cmd, params) in [
        (ALIGN_FACE, json!({"footprint": fp_embedded, "face": "model_min_z", "dry_run": true})),
        (ALIGN_FACE, json!({"footprint": fp_embedded, "face": "model_min_z", "expected_revision": rev})),
        (ALIGN_AUTO, json!({"footprint": fp_embedded, "dry_run": true})),
        (ALIGN_AUTO, json!({"footprint": fp_embedded, "expected_revision": rev})),
        (ALIGN_AUTO, json!({"model": embedded_ref, "footprint_bounds": fp_bounds, "dry_run": true})),
    ] {
        let err = session.execute(cmd, &params).unwrap_err();
        assert_eq!(err.code(), crate::error_codes::ErrorCode::Unavailable, "missing embedded payload must refuse {cmd}: {params}");
    }
    let missing_model = binding_of(&session, &fp_embedded);
    assert_eq!(reads.load(Ordering::SeqCst), 0, "missing embedded payload and inspection must never read library");
    assert_eq!(missing_model["binding"], "geometry_unavailable", "{missing_model}");
    assert!(missing_model["reason"].as_str().unwrap().contains(&asset_path), "{missing_model}");
    assert_eq!(contract_state(&mut session, &fp_embedded), missing_model["binding"], "inspection agrees with pcb.inspect_model_states");

    // 7. A payload rejected on open (absent, path listed as rejected) is a hash mismatch in both reports.
    let mut rejected = session.project().unwrap().clone();
    Arc::make_mut(&mut rejected.rejected_model_assets).insert(asset_path.clone());
    session.change(rejected).unwrap();
    let rejected_model = binding_of(&session, &fp_embedded);
    assert_eq!(rejected_model["binding"], "hash_mismatch", "{rejected_model}");
    assert_eq!(contract_state(&mut session, &fp_embedded), rejected_model["binding"], "inspection agrees with pcb.inspect_model_states");
    // The linked default resolves in inspection; only the full check may call it `bound`.
    assert_eq!(binding_of(&session, &fp_linked)["binding"], "resolved");
}

/// Review 11b F1 regression: STEP models requiring fitted edge trims (such as `slanted_pin.step`)
/// are accepted by `read_step_preview` during import, `model_states`, and 3D views; `model.align_auto`
/// and `model.align_face` must use the same preview reader so they succeed whenever the STEP kernel
/// is available (and return `Unavailable` when the kernel is absent).
#[test]
fn fitted_step_model_aligns_with_align_auto_and_align_face() {
    const SLANTED_PIN: &[u8] = include_bytes!("../../../../geometry/tests/fixtures/step-fitted/slanted_pin.step");
    let sha = format!("{:x}", Sha256::digest(SLANTED_PIN));

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    let rev = session.revision();
    session.apply("pcb.initialize_board_setup", &json!({"copper_layers": 2, "expected_revision": rev})).unwrap();

    let mut docs: Documents = [
        ("library.json", include_str!("../../../../../examples/native-parts/library.json")),
        ("symbols/resistor.json", include_str!("../../../../../examples/native-parts/symbols/resistor.json")),
        ("footprints/resistor-0603.json", include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json")),
        ("categories/resistor.json", include_str!("../../../../../examples/native-parts/categories/resistor.json")),
        ("parts/resistor.json", include_str!("../../../../../examples/native-parts/parts/resistor.json")),
        ("manufacturer-parts/test-resistor.json", include_str!("../../../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")),
    ]
    .into_iter()
    .map(|(p, t)| (p.into(), t.into()))
    .collect();

    let mut bound_part: Value = serde_json::from_str(&docs["parts/resistor.json"]).unwrap();
    bound_part["format"] = json!(crate::library::parts::BOUND_PART_FORMAT);
    bound_part["id"] = json!("resistor-slanted-pin");
    bound_part["packages"]["0603"]["model"] = json!({
        "kind": "library",
        "definition": {"library": "parts-demo", "id": "slanted-pin", "revision": 1}
    });
    docs.insert("parts/resistor-slanted-pin.json".into(), bound_part.to_string());
    docs.insert(
        "models/slanted-pin.json".into(),
        json!({
            "format": "pcbcraft-model/1",
            "library": "parts-demo",
            "id": "slanted-pin",
            "revision": 1,
            "name": "Slanted Pin Fitted STEP",
            "license": "CC0-1.0",
            "source": {"kind": "original", "reference": "pcbcraft", "locator": "tests"},
            "redistribution": "allowed",
            "geometry": {"kind": "step", "sha256": sha, "size_bytes": SLANTED_PIN.len()}
        })
        .to_string(),
    );

    let expected_sha = sha.clone();
    let source = NativeSource::load(&docs).unwrap().with_model_reader(move |record| {
        if record.geometry.sha256 == expected_sha { Ok(SLANTED_PIN.to_vec()) } else { Err("unexpected model digest".into()) }
    });
    session.install_library_source("native-parts", Arc::new(source)).unwrap();

    let reference = Reference { library: "parts-demo".into(), id: "resistor-slanted-pin".into(), revision: 1 };
    let digest = crate::library::sources::part_digest(session.libraries.resolve_part(&reference).unwrap());
    let rev = session.revision();
    session
        .apply(
            crate::part_instances::PLACE_PART,
            &json!({
                "library": "parts-demo",
                "definition": "resistor-slanted-pin",
                "definition_revision": 1,
                "package": "0603",
                "definition_digest": digest,
                "x_nm": 0,
                "y_nm": 0,
                "expected_revision": rev
            }),
        )
        .unwrap();
    let comp = session
        .project()
        .unwrap()
        .components
        .values()
        .find(|c| c.part.as_ref().is_some_and(|p| p.resolved.definition.id == "resistor-slanted-pin"))
        .unwrap()
        .id();
    let rev = session.revision();
    session.apply(crate::PLACE_ASSIGNED_FOOTPRINT, &json!({"component": comp, "x_nm": 0, "y_nm": 0, "expected_revision": rev})).unwrap();
    let fp_id = format!("footprint-{}", session.project().unwrap().board.footprints().last().unwrap().id);

    let rev = session.revision();
    let auto_res = session.execute(ALIGN_AUTO, &json!({"footprint": fp_id, "expected_revision": rev}));
    let face_min_z_res = session.execute(ALIGN_FACE, &json!({"footprint": fp_id, "face": "model_min_z", "dry_run": true}));
    let face_pick_res = session.execute(ALIGN_FACE, &json!({"footprint": fp_id, "face": {"pick": [1.0, 0.0, 1.0]}, "dry_run": true}));

    if pcbcraft_geometry::HAS_STEP_KERNEL {
        let strict = pcbcraft_geometry::read_step(SLANTED_PIN).unwrap();
        assert!(!strict.refused.is_empty(), "fixture must require fitted edge trims under strict read_step");

        let auto_reply = auto_res.expect("model.align_auto must accept fitted STEP model");
        assert_eq!(auto_reply["applied"], true);
        assert_eq!(auto_reply["seated_z_nm"], 0);
        assert_eq!(auto_reply["draft"]["record"]["packages"]["0603"]["model"]["alignment"], auto_reply["alignment"]);

        let face_min_z = face_min_z_res.expect("model.align_face model_min_z must accept fitted STEP model");
        assert_eq!(face_min_z["applied"], false);
        assert_eq!(face_min_z["seated_z_nm"], 0);

        let face_pick = face_pick_res.expect("model.align_face oblique pick must accept fitted STEP model");
        assert_eq!(face_pick["applied"], false);
        assert_eq!(face_pick["seated_z_nm"], 0);
    } else {
        assert_eq!(auto_res.unwrap_err().code(), crate::error_codes::ErrorCode::Unavailable);
        assert_eq!(face_min_z_res.unwrap_err().code(), crate::error_codes::ErrorCode::Unavailable);
        assert_eq!(face_pick_res.unwrap_err().code(), crate::error_codes::ErrorCode::Unavailable);
    }
}

/// Unavailable imported STEP bodies keep readable siblings for previews, mark the footprint
/// `geometry_unavailable` in `placed_models_and_rows`, and surface the reason in inspection.
#[test]
fn unavailable_imported_step_bodies_are_reported_in_rows_and_inspection() {
    use crate::board::footprint_assets::{Asset, BodyModel, MediaType, Storage};
    use crate::board::model_pose::ModelBindingStatus;
    use crate::board::model_states::State;

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    let rev = session.revision();
    session.apply(crate::PLACE_RESISTOR, &json!({"x_nm": 0, "y_nm": 0, "expected_revision": rev})).unwrap();
    let symbol = session.project().unwrap().symbols().last().unwrap().id();
    let rev = session.revision();
    session
        .apply(
            crate::PLACE_FOOTPRINT,
            &json!({
                "symbol": symbol,
                "definition": "resistor-0402",
                "mapping": {"1": "1", "2": "2"},
                "x_nm": 0,
                "y_nm": 0,
                "expected_revision": rev
            }),
        )
        .unwrap();
    let fp_id = format!("footprint-{}", session.project().unwrap().board.footprints()[0].id);

    let payload_a: Arc<[u8]> = Arc::from(b"stub-step-present".as_slice());
    let sha_a = format!("{:x}", Sha256::digest(&payload_a));
    let sha_missing = format!("{:x}", Sha256::digest(b"stub-step-missing"));
    let path_a = format!("models/assets/{sha_a}.step");
    let path_missing = format!("models/assets/{sha_missing}.step");

    let mut candidate = session.project().unwrap().clone();
    Arc::make_mut(&mut candidate.asset_payloads).insert(path_a.clone(), Arc::clone(&payload_a));
    let fp_key = candidate.board.footprints()[0].key().unwrap();
    let mut fp_def = (**candidate.board.definitions.get(&fp_key).unwrap()).clone();
    fp_def.assets = vec![
        Asset { id: "body-a".into(), sha256: sha_a, media_type: MediaType::Step, storage: Storage::Packaged, path: path_a },
        Asset { id: "body-missing".into(), sha256: sha_missing, media_type: MediaType::Step, storage: Storage::LibraryRelative, path: path_missing },
    ];
    fp_def.imported_body_models = vec![
        BodyModel {
            asset: Some("body-a".into()),
            source_path: Some("parts/housing.step".into()),
            offset: None,
            rotation_mdeg: None,
            scale_ppm: None,
            opacity_ppm: None,
            visible: Some(true),
        },
        BodyModel {
            asset: Some("body-missing".into()),
            source_path: Some("parts/missing.step".into()),
            offset: None,
            rotation_mdeg: None,
            scale_ppm: None,
            opacity_ppm: None,
            visible: Some(true),
        },
    ];
    Arc::make_mut(&mut candidate.board).definitions.insert(fp_key.clone(), Arc::new(fp_def.clone()));
    session.change(candidate).unwrap();

    // Partial availability: readable sibling is placed, row is geometry_unavailable, inspection keeps body + reason.
    let (rows, placed_models) = session.project().unwrap().placed_models_and_rows(Some(session.libraries()));
    assert_eq!(placed_models.len(), 1);
    assert_eq!(rows[0].state, State::GeometryUnavailable);
    assert_eq!(rows[0].reason.as_deref(), Some("linked STEP body unavailable"));
    let partial = session.inspect();
    let partial_model = &partial["project"]["board"]["footprints"][0]["model"];
    assert_eq!(partial_model["binding"], "imported");
    assert_eq!(partial_model["reason"], "linked STEP body unavailable");
    assert_eq!(partial_model["bodies"].as_array().unwrap().len(), 1);

    // Alignment helpers still refuse incomplete imported footprints rather than treating them as native bindings.
    let err = session
        .execute(
            ALIGN_TWO_POINTS,
            &json!({
                "footprint": fp_id,
                "model_points": [{"x_nm": 0, "y_nm": 0, "z_nm": 0}, {"x_nm": 1_000_000, "y_nm": 0, "z_nm": 0}],
                "target_points": [{"x_nm": 0, "y_nm": 0, "z_nm": 0}, {"x_nm": 1_000_000, "y_nm": 0, "z_nm": 0}],
                "expected_revision": session.revision()
            }),
        )
        .unwrap_err();
    assert_eq!(err.code(), crate::error_codes::ErrorCode::Unavailable);

    // Total unavailability: no bodies placed, both row and inspection report geometry_unavailable.
    let mut candidate = session.project().unwrap().clone();
    fp_def.imported_body_models.remove(0);
    Arc::make_mut(&mut candidate.board).definitions.insert(fp_key, Arc::new(fp_def));
    session.change(candidate).unwrap();
    let (rows, placed_models) = session.project().unwrap().placed_models_and_rows(Some(session.libraries()));
    assert!(placed_models.is_empty());
    assert_eq!(rows[0].state, State::GeometryUnavailable);
    assert_eq!(rows[0].reason.as_deref(), Some("linked STEP body unavailable"));
    let board_target = session.project().unwrap().resolve_board(None).unwrap();
    let resolved = session.project().unwrap().board_view(board_target).unwrap().footprint_model(&fp_id, Some(session.libraries())).unwrap();
    assert_eq!(resolved.status, ModelBindingStatus::GeometryUnavailable);
    assert_eq!(resolved.reason.as_deref(), Some("linked STEP body unavailable"));
    assert!(resolved.bodies.is_empty());
    let err = session
        .execute(
            ALIGN_TWO_POINTS,
            &json!({
                "footprint": fp_id,
                "model_points": [{"x_nm": 0, "y_nm": 0, "z_nm": 0}, {"x_nm": 1_000_000, "y_nm": 0, "z_nm": 0}],
                "target_points": [{"x_nm": 0, "y_nm": 0, "z_nm": 0}, {"x_nm": 1_000_000, "y_nm": 0, "z_nm": 0}],
                "expected_revision": session.revision()
            }),
        )
        .unwrap_err();
    assert_eq!(err.code(), crate::error_codes::ErrorCode::Unavailable);
}

/// Named pad registration in `model.align_two_points` uses the placed mounting copper land center
/// (with model Y inversion) for component-side pads, refuses an omitted SMD mounting land instead
/// of inventing copper, and preserves the physical drill/slot anchor for through-hole pads.
#[test]
fn align_two_points_pads_uses_mounting_land_for_smd_and_hole_anchor_for_through_hole() {
    use crate::board::{
        definition::{CURRENT_FORMAT, CopperBinding, FootprintDefinition, LAYER_PADSTACK_FORMAT, PadShape, RectPad},
        padstack::{CopperOverride, CopperSelector, LayerFeature, OffsetLand, PadStack},
        slot::PlatedSlot,
    };
    use crate::schematic::Point as BoardPoint;

    const BOX: &[u8] = include_bytes!("../../../../geometry/tests/fixtures/step/box.step");

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    let rev = session.revision();
    session.apply("pcb.initialize_board_setup", &json!({"copper_layers": 2, "expected_revision": rev})).unwrap();

    let mut docs: Documents = [
        ("library.json", include_str!("../../../../../examples/native-parts/library.json")),
        ("symbols/resistor.json", include_str!("../../../../../examples/native-parts/symbols/resistor.json")),
        ("footprints/resistor-0603.json", include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json")),
        ("categories/resistor.json", include_str!("../../../../../examples/native-parts/categories/resistor.json")),
        ("parts/resistor.json", include_str!("../../../../../examples/native-parts/parts/resistor.json")),
        ("manufacturer-parts/test-resistor.json", include_str!("../../../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")),
    ]
    .into_iter()
    .map(|(p, t)| (p.into(), t.into()))
    .collect();

    let mut part: Value = serde_json::from_str(&docs["parts/resistor.json"]).unwrap();
    part["format"] = json!(crate::library::parts::BOUND_PART_FORMAT);
    part["packages"]["0603"]["model"] = json!({
        "kind": "library",
        "definition": {"library": "parts-demo", "id": "resistor-body", "revision": 1}
    });
    docs.insert("parts/resistor.json".into(), part.to_string());
    let sha = format!("{:x}", Sha256::digest(BOX));
    docs.insert(
        "models/resistor-body.json".into(),
        json!({
            "format": "pcbcraft-model/1",
            "library": "parts-demo",
            "id": "resistor-body",
            "revision": 1,
            "name": "Resistor Body",
            "license": "CC0-1.0",
            "source": {"kind": "original", "reference": "pcbcraft", "locator": "tests"},
            "redistribution": "allowed",
            "geometry": {"kind": "step", "sha256": sha, "size_bytes": BOX.len()}
        })
        .to_string(),
    );
    let source = NativeSource::load(&docs).unwrap().with_model_reader(|_| Ok(BOX.to_vec()));
    session.install_library_source("native-parts", Arc::new(source)).unwrap();

    let reference = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    let digest = crate::library::sources::part_digest(session.libraries.resolve_part(&reference).unwrap());
    let rev = session.revision();
    session
        .apply(
            crate::part_instances::PLACE_PART,
            &json!({
                "library": "parts-demo",
                "definition": "resistor",
                "definition_revision": 1,
                "package": "0603",
                "definition_digest": digest,
                "x_nm": 0,
                "y_nm": 0,
                "expected_revision": rev
            }),
        )
        .unwrap();
    let comp = session.project().unwrap().components.values().next().unwrap().id();
    let rev = session.revision();
    session.apply(crate::PLACE_ASSIGNED_FOOTPRINT, &json!({"component": comp, "x_nm": 0, "y_nm": 0, "expected_revision": rev})).unwrap();
    let fp_id = format!("footprint-{}", session.project().unwrap().board.footprints()[0].id);
    let fp_key = session.project().unwrap().board.footprints()[0].key().unwrap();
    let base_fp_def: FootprintDefinition = (**session.project().unwrap().board.definitions.get(&fp_key).unwrap()).clone();
    let base_pad: RectPad = base_fp_def.pads[0].clone();

    let replace_pads = |session: &mut Session, format: &str, pads: Vec<RectPad>| {
        let mut candidate = session.project().unwrap().clone();
        let mut fp_def = base_fp_def.clone();
        fp_def.format = format.into();
        fp_def.pads = pads;
        fp_def.validate().unwrap();
        Arc::make_mut(&mut candidate.board).definitions.insert(fp_key.clone(), Arc::new(fp_def));
        session.change(candidate).unwrap();
    };

    // 1. Two 0.4 mm square SMD lands with anchors at (±1, 0) mm and mounting offsets (0, +0.6) mm.
    // Model pins at (±1, 0, 0) mm must translate by Y = -600_000 nm so both land on actual copper.
    let make_offset_smd = |number: &str, x_nm: i64| {
        let mut pad = base_pad.clone();
        pad.number = number.into();
        pad.center = BoardPoint { x_nm, y_nm: 0 };
        pad.width_nm = 400_000;
        pad.height_nm = 400_000;
        pad.rotation = 0;
        pad.shape = PadShape::Rectangle;
        pad.copper = CopperBinding::ComponentSide;
        pad.corner_radius_nm = 0;
        pad.drill_nm = None;
        pad.plated_slot = None;
        let land = OffsetLand { geometry: pad.land(), offset: BoardPoint { x_nm: 0, y_nm: 600_000 } };
        pad.pad_stack = Some(Box::new(PadStack {
            copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Shape { land } }],
            ..PadStack::default()
        }));
        pad
    };
    let smd_pads = vec![make_offset_smd("1", -1_000_000), make_offset_smd("2", 1_000_000)];
    let expected_land_centers: Vec<[i64; 3]> = smd_pads
        .iter()
        .map(|pad| {
            let c = pad.mounting_land().unwrap().place(pad.center, &|p| p).unwrap().center;
            [c.x_nm, c.y_nm.saturating_neg(), 0]
        })
        .collect();
    assert_eq!(expected_land_centers, vec![[-1_000_000, -600_000, 0], [1_000_000, -600_000, 0]]);
    replace_pads(&mut session, LAYER_PADSTACK_FORMAT, smd_pads);

    let pins = [[-1_000_000_i64, 0, 0], [1_000_000, 0, 0]];
    let model_points = json!([
        {"x_nm": pins[0][0], "y_nm": pins[0][1], "z_nm": pins[0][2]},
        {"x_nm": pins[1][0], "y_nm": pins[1][1], "z_nm": pins[1][2]}
    ]);
    let preview =
        session.execute(ALIGN_TWO_POINTS, &json!({"footprint": fp_id, "model_points": model_points, "pads": ["1", "2"], "dry_run": true})).unwrap();
    assert_eq!(preview["applied"], false);
    assert_eq!(preview["residuals_nm"], json!([0, 0]));
    assert_eq!(preview["max_residual_nm"], 0);
    let preview_align = parse_alignment(&preview).unwrap();
    assert_eq!(preview_align.offset, Some(PointNm { x_nm: 0, y_nm: -600_000, z_nm: 0 }));
    assert_eq!(preview_align.rotation_mdeg, None);

    let rev = session.revision();
    let draft = session
        .execute(ALIGN_TWO_POINTS, &json!({"footprint": fp_id, "model_points": model_points, "pads": ["1", "2"], "expected_revision": rev}))
        .unwrap();
    assert_eq!(draft["applied"], true);
    assert_eq!(draft["residuals_nm"], json!([0, 0]));
    assert_eq!(draft["alignment"], preview["alignment"]);
    let stored: Alignment = serde_json::from_value(draft["draft"]["record"]["packages"]["0603"]["model"]["alignment"].clone()).unwrap();
    assert_eq!(stored.offset, Some(PointNm { x_nm: 0, y_nm: -600_000, z_nm: 0 }));
    assert_eq!(stored.rotation_mdeg, None);
    let tf = stored.to_transform();
    assert_eq!(tf.apply_point_nm(pins[0]), expected_land_centers[0]);
    assert_eq!(tf.apply_point_nm(pins[1]), expected_land_centers[1]);

    // 2. An SMD pad whose mounting copper is explicitly omitted must be refused instead of inventing copper.
    let mut omitted_smd = make_offset_smd("1", -1_000_000);
    let mask_land = OffsetLand { geometry: omitted_smd.land(), offset: BoardPoint { x_nm: 0, y_nm: 0 } };
    omitted_smd.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Omitted }],
        mounting_mask: Some(LayerFeature::Shape { land: mask_land }),
        ..PadStack::default()
    }));
    replace_pads(&mut session, LAYER_PADSTACK_FORMAT, vec![omitted_smd, make_offset_smd("2", 1_000_000)]);
    let rev = session.revision();
    for params in [
        json!({"footprint": fp_id, "model_points": model_points, "pads": ["1", "2"], "dry_run": true}),
        json!({"footprint": fp_id, "model_points": model_points, "pads": ["1", "2"], "expected_revision": rev}),
    ] {
        let err = session.execute(ALIGN_TWO_POINTS, &params).unwrap_err();
        assert_eq!(err.code(), crate::error_codes::ErrorCode::InvalidParams, "omitted SMD copper must be refused: {params}");
    }

    // 3a. Through-hole drilled pads preserve physical drill anchors even with offset or omitted mounting copper.
    let make_th_drill = |number: &str, x_nm: i64, feature: LayerFeature| {
        let mut pad = base_pad.clone();
        pad.number = number.into();
        pad.center = BoardPoint { x_nm, y_nm: 0 };
        pad.width_nm = 2_000_000;
        pad.height_nm = 2_000_000;
        pad.rotation = 0;
        pad.shape = PadShape::Circle;
        pad.copper = CopperBinding::AllCopper;
        pad.corner_radius_nm = 0;
        pad.drill_nm = Some(600_000);
        pad.plated_slot = None;
        pad.pad_stack = Some(Box::new(PadStack { copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature }], ..PadStack::default() }));
        pad
    };
    let mut th_pad_1 = make_th_drill("1", -1_270_000, LayerFeature::Omitted);
    let th_offset_land = OffsetLand { geometry: th_pad_1.land(), offset: BoardPoint { x_nm: 0, y_nm: 400_000 } };
    th_pad_1.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Shape { land: th_offset_land } }],
        ..PadStack::default()
    }));
    let th_pad_2 = make_th_drill("2", 1_270_000, LayerFeature::Omitted);
    replace_pads(&mut session, LAYER_PADSTACK_FORMAT, vec![th_pad_1, th_pad_2]);

    let th_pins = json!([{"x_nm": -1_270_000, "y_nm": 0, "z_nm": 0}, {"x_nm": 1_270_000, "y_nm": 0, "z_nm": 0}]);
    let th_preview =
        session.execute(ALIGN_TWO_POINTS, &json!({"footprint": fp_id, "model_points": th_pins, "pads": ["1", "2"], "dry_run": true})).unwrap();
    assert!(th_preview["alignment"].is_null(), "TH drill anchors must stay at (±1.27, 0): {th_preview}");
    assert_eq!(th_preview["residuals_nm"], json!([0, 0]));
    let rev = session.revision();
    let th_draft = session
        .execute(ALIGN_TWO_POINTS, &json!({"footprint": fp_id, "model_points": th_pins, "pads": ["1", "2"], "expected_revision": rev}))
        .unwrap();
    assert_eq!(th_draft["applied"], true);
    assert!(th_draft["alignment"].is_null());
    assert!(th_draft["draft"]["record"]["packages"]["0603"]["model"].get("alignment").is_none());

    // 3b. Through-hole plated-slot pads preserve physical slot anchors (with model Y inversion).
    let make_th_slot = |number: &str, x_nm: i64, y_nm: i64| {
        let mut pad = base_pad.clone();
        pad.number = number.into();
        pad.center = BoardPoint { x_nm, y_nm };
        pad.width_nm = 2_000_000;
        pad.height_nm = 1_400_000;
        pad.rotation = 0;
        pad.shape = PadShape::Oval;
        pad.copper = CopperBinding::AllCopper;
        pad.corner_radius_nm = 0;
        pad.drill_nm = None;
        pad.plated_slot = Some(PlatedSlot::new(600_000, 1_200_000, 0).unwrap());
        pad.pad_stack = None;
        pad
    };
    replace_pads(&mut session, CURRENT_FORMAT, vec![make_th_slot("1", -1_500_000, 500_000), make_th_slot("2", 1_500_000, 500_000)]);
    let slot_pins = json!([{"x_nm": -1_500_000, "y_nm": 0, "z_nm": 0}, {"x_nm": 1_500_000, "y_nm": 0, "z_nm": 0}]);
    let slot_preview =
        session.execute(ALIGN_TWO_POINTS, &json!({"footprint": fp_id, "model_points": slot_pins, "pads": ["1", "2"], "dry_run": true})).unwrap();
    assert_eq!(parse_alignment(&slot_preview).unwrap().offset, Some(PointNm { x_nm: 0, y_nm: -500_000, z_nm: 0 }));
    assert_eq!(slot_preview["residuals_nm"], json!([0, 0]));
    let rev = session.revision();
    let slot_draft = session
        .execute(ALIGN_TWO_POINTS, &json!({"footprint": fp_id, "model_points": slot_pins, "pads": ["1", "2"], "expected_revision": rev}))
        .unwrap();
    assert_eq!(slot_draft["applied"], true);
    assert_eq!(slot_draft["draft"]["record"]["packages"]["0603"]["model"]["alignment"], slot_preview["alignment"]);
}

/// Both registration and pin-one selection must use the centre of the rotated copper,
/// including the mounting offset, even when the electrical anchor is off centre.
#[test]
fn alignment_landmarks_follow_rotated_polygon_and_compound_copper_bounds() {
    use crate::board::{
        compound_pad::{Anchor, CompoundPad, Primitive},
        definition::PadShape,
        padstack::{CopperOverride, CopperSelector, LayerFeature, OffsetLand, PadStack},
    };
    let (session, fp_id) = bound_resistor_0603();
    let project = session.project().unwrap();
    let placed = &project.board.footprints()[0];
    let mut def = (**project.board.definitions.get(&placed.key().unwrap()).unwrap()).clone();
    let point = |x_nm, y_nm| Point { x_nm, y_nm };
    let outline = vec![point(-200_000, -200_000), point(800_000, -200_000), point(800_000, 200_000), point(-200_000, 200_000)];
    let compound =
        CompoundPad { anchor: Anchor::Rectangle, primitives: vec![Primitive::Polygon { points: outline.clone(), stroke_nm: 0, filled: true }] };
    for shape in [
        PadShape::Polygon { points: outline.into(), stroke_nm: 0 },
        PadShape::Compound { geometry: Arc::new(compound), offset_nm: 0, paste_anchor_height_nm: None },
    ] {
        let pad = def.pads.iter_mut().find(|pad| pad.number == "1").unwrap();
        pad.center = point(-750_000, 100_000);
        let mut geometry = pad.land();
        geometry.width_nm = 400_000;
        geometry.height_nm = 400_000;
        geometry.corner_radius_nm = 0;
        geometry.rotation = 90;
        geometry.shape = shape;
        let land = OffsetLand { geometry, offset: point(50_000, 25_000) };
        pad.pad_stack = Some(Box::new(PadStack {
            copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Shape { land } }],
            ..PadStack::default()
        }));
        // +300 µm along local X rotates to -300 µm in layout Y, before model Y inversion.
        let target = pad_registration_target(pad, &fp_id).unwrap();
        assert_eq!(target, PointNm { x_nm: -700_000, y_nm: 175_000, z_nm: 0 });
        let pin = placed_pin1(&def, placed).unwrap();
        assert_eq!([pin.x_nm, pin.y_nm], [target.x_nm, target.y_nm]);
    }
}

#[test]
fn alignment_uses_board_local_pad_edits_for_registration_bounds_and_landmarks() {
    use crate::board::{
        definition::PadShape,
        padstack::{CopperOverride, CopperSelector, LayerFeature, OffsetLand, PadStack, SET_PAD_PROPERTIES},
    };

    let (mut session, fp_id) = bound_resistor_0603();
    let board = &session.project().unwrap().board;
    let pads = board.definition_for(&board.footprints()[0]).unwrap().pads.clone();
    let edit = |session: &mut Session, pad: &RectPad, properties: Option<&RectPad>| {
        let params = json!({"footprint": fp_id, "pad": pad.number, "properties": properties, "expected_revision": session.revision()});
        session.apply(SET_PAD_PROPERTIES, &params).unwrap();
    };
    let pins = json!([{"x_nm": -750_000, "y_nm": 0, "z_nm": 0}, {"x_nm": 750_000, "y_nm": 0, "z_nm": 0}]);
    let named = json!({"footprint": fp_id, "model_points": pins, "pads": ["1", "2"]});
    let auto = json!({
        "footprint": fp_id,
        "model_bounds": {
            "min_nm": {"x_nm": -200_000, "y_nm": -200_000, "z_nm": 0},
            "max_nm": {"x_nm": 200_000, "y_nm": 200_000, "z_nm": 500_000}
        },
        "model_pin1_nm": {"x_nm": 130_000, "y_nm": 100_000, "z_nm": 0}
    });
    let run = |session: &mut Session, command: &str, mut params: Value, dry_run: bool| {
        let revision = session.revision();
        params["dry_run"] = json!(dry_run);
        if !dry_run {
            params["expected_revision"] = json!(revision);
        }
        let result = session.execute(command, &params);
        assert_eq!(session.revision(), revision);
        if let Ok(reply) = &result {
            assert_eq!(reply["applied"], !dry_run);
            if !dry_run {
                assert_eq!(reply["draft"]["record"]["packages"]["0603"]["model"]["alignment"], reply["alignment"]);
            }
        }
        result
    };

    // Keep the original anchors. Shift only the mounting copper, using the same edit as Pad Properties.
    for default in &pads {
        let mut pad = default.clone();
        pad.shape = PadShape::Rectangle;
        pad.corner_radius_nm = 0;
        pad.width_nm = 400_000;
        pad.height_nm = 400_000;
        let land = OffsetLand { geometry: pad.land(), offset: Point { x_nm: 0, y_nm: 600_000 } };
        pad.pad_stack = Some(Box::new(PadStack {
            copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Shape { land } }],
            ..PadStack::default()
        }));
        edit(&mut session, default, Some(&pad));
    }
    for dry_run in [true, false] {
        let registered = run(&mut session, ALIGN_TWO_POINTS, named.clone(), dry_run).unwrap();
        assert_eq!(registered["residuals_nm"], json!([0, 0]));
        let offset = Some(PointNm { x_nm: 0, y_nm: -600_000, z_nm: 0 });
        assert_eq!(parse_alignment(&registered).unwrap().offset, offset);
        let inferred = run(&mut session, ALIGN_AUTO, auto.clone(), dry_run).unwrap();
        assert_eq!(inferred["footprint_bounds_nm"], json!({"min_x_nm": -950_000, "max_x_nm": 950_000, "min_y_nm": -800_000, "max_y_nm": -400_000}));
        assert_eq!(parse_alignment(&inferred).unwrap().offset, offset);
        // Relative to the new centre the landmark is due west; the old anchor would select 90°.
        assert_eq!(inferred["rotation_deg"], 180);
        let mut explicit = auto.clone();
        explicit["footprint_bounds"] = inferred["footprint_bounds_nm"].clone();
        assert_eq!(run(&mut session, ALIGN_AUTO, explicit, dry_run).unwrap()["alignment"], inferred["alignment"]);
    }

    let mut mask_only = pads[0].clone();
    let land = OffsetLand { geometry: mask_only.land(), offset: Point { x_nm: 0, y_nm: 0 } };
    mask_only.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Omitted }],
        mounting_mask: Some(LayerFeature::Shape { land }),
        ..PadStack::default()
    }));
    edit(&mut session, &pads[0], Some(&mask_only));
    for dry_run in [true, false] {
        let err = run(&mut session, ALIGN_TWO_POINTS, named.clone(), dry_run).unwrap_err();
        assert_eq!(err.code(), crate::error_codes::ErrorCode::InvalidParams);
        let targets = json!({"footprint": fp_id, "model_points": pins, "target_points": pins});
        assert!(run(&mut session, ALIGN_TWO_POINTS, targets, dry_run).unwrap()["alignment"].is_null());
        let inferred = run(&mut session, ALIGN_AUTO, auto.clone(), dry_run).unwrap();
        assert_eq!(parse_alignment(&inferred).unwrap().offset, Some(PointNm { x_nm: 750_000, y_nm: -600_000, z_nm: 0 }));
        assert_eq!(inferred["rotation_deg"], 0);
        let mut explicit = auto.clone();
        explicit["footprint_bounds"] = inferred["footprint_bounds_nm"].clone();
        assert_eq!(run(&mut session, ALIGN_AUTO, explicit.clone(), dry_run).unwrap()["rotation_deg"], 0);
        explicit["footprint_pin1_nm"] = json!({"x_nm": 550_000, "y_nm": -600_000});
        assert_eq!(run(&mut session, ALIGN_AUTO, explicit, dry_run).unwrap()["rotation_deg"], 180);
    }
    for pad in &pads {
        edit(&mut session, pad, None);
    }
    assert!(run(&mut session, ALIGN_TWO_POINTS, named, false).unwrap()["alignment"].is_null());
    let original = run(&mut session, ALIGN_AUTO, auto, true).unwrap();
    assert_eq!(original["rotation_deg"], 180);
    assert_eq!(parse_alignment(&original).unwrap().offset, None);
}

#[test]
fn align_auto_skips_omitted_smd_mounting_lands_and_declines_empty_geometry() {
    use crate::board::{
        definition::{CURRENT_FORMAT, CopperBinding, FootprintDefinition, LAYER_PADSTACK_FORMAT, PadShape, RectPad},
        padstack::{CopperOverride, CopperSelector, LayerFeature, OffsetLand, PadStack},
    };
    use crate::schematic::Point as BoardPoint;

    const BOX: &[u8] = include_bytes!("../../../../geometry/tests/fixtures/step/box.step");

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    let rev = session.revision();
    session.apply("pcb.initialize_board_setup", &json!({"copper_layers": 2, "expected_revision": rev})).unwrap();

    let mut docs: Documents = [
        ("library.json", include_str!("../../../../../examples/native-parts/library.json")),
        ("symbols/resistor.json", include_str!("../../../../../examples/native-parts/symbols/resistor.json")),
        ("footprints/resistor-0603.json", include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json")),
        ("categories/resistor.json", include_str!("../../../../../examples/native-parts/categories/resistor.json")),
        ("parts/resistor.json", include_str!("../../../../../examples/native-parts/parts/resistor.json")),
        ("manufacturer-parts/test-resistor.json", include_str!("../../../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")),
    ]
    .into_iter()
    .map(|(p, t)| (p.into(), t.into()))
    .collect();

    let mut part: Value = serde_json::from_str(&docs["parts/resistor.json"]).unwrap();
    part["format"] = json!(crate::library::parts::BOUND_PART_FORMAT);
    part["packages"]["0603"]["model"] = json!({
        "kind": "library",
        "definition": {"library": "parts-demo", "id": "resistor-body", "revision": 1}
    });
    docs.insert("parts/resistor.json".into(), part.to_string());
    let sha = format!("{:x}", Sha256::digest(BOX));
    docs.insert(
        "models/resistor-body.json".into(),
        json!({
            "format": "pcbcraft-model/1",
            "library": "parts-demo",
            "id": "resistor-body",
            "revision": 1,
            "name": "Resistor Body",
            "license": "CC0-1.0",
            "source": {"kind": "original", "reference": "pcbcraft", "locator": "tests"},
            "redistribution": "allowed",
            "geometry": {"kind": "step", "sha256": sha, "size_bytes": BOX.len()}
        })
        .to_string(),
    );
    let source = NativeSource::load(&docs).unwrap().with_model_reader(|_| Ok(BOX.to_vec()));
    session.install_library_source("native-parts", Arc::new(source)).unwrap();

    let reference = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    let digest = crate::library::sources::part_digest(session.libraries.resolve_part(&reference).unwrap());
    let rev = session.revision();
    session
        .apply(
            crate::part_instances::PLACE_PART,
            &json!({
                "library": "parts-demo",
                "definition": "resistor",
                "definition_revision": 1,
                "package": "0603",
                "definition_digest": digest,
                "x_nm": 0,
                "y_nm": 0,
                "expected_revision": rev
            }),
        )
        .unwrap();
    let comp = session.project().unwrap().components.values().next().unwrap().id();
    let rev = session.revision();
    session.apply(crate::PLACE_ASSIGNED_FOOTPRINT, &json!({"component": comp, "x_nm": 0, "y_nm": 0, "expected_revision": rev})).unwrap();
    let fp_id = format!("footprint-{}", session.project().unwrap().board.footprints()[0].id);
    let fp_key = session.project().unwrap().board.footprints()[0].key().unwrap();
    let base_fp_def: FootprintDefinition = (**session.project().unwrap().board.definitions.get(&fp_key).unwrap()).clone();
    let base_pad: RectPad = base_fp_def.pads[0].clone();

    let replace_pads = |session: &mut Session, format: &str, pads: Vec<RectPad>| {
        let mut candidate = session.project().unwrap().clone();
        let mut fp_def = base_fp_def.clone();
        fp_def.format = format.into();
        fp_def.pads = pads;
        fp_def.validate().unwrap();
        Arc::make_mut(&mut candidate.board).definitions.insert(fp_key.clone(), Arc::new(fp_def));
        session.change(candidate).unwrap();
    };

    let make_offset_smd = |number: &str, x_nm: i64| {
        let mut pad = base_pad.clone();
        pad.number = number.into();
        pad.center = BoardPoint { x_nm, y_nm: 0 };
        pad.width_nm = 400_000;
        pad.height_nm = 400_000;
        pad.rotation = 0;
        pad.shape = PadShape::Rectangle;
        pad.copper = CopperBinding::ComponentSide;
        pad.corner_radius_nm = 0;
        pad.drill_nm = None;
        pad.plated_slot = None;
        let offset_land = OffsetLand { geometry: pad.land(), offset: BoardPoint { x_nm: 0, y_nm: 600_000 } };
        pad.pad_stack = Some(Box::new(PadStack {
            copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Shape { land: offset_land } }],
            ..PadStack::default()
        }));
        pad
    };

    let make_omitted_smd = |number: &str, x_nm: i64| {
        let mut pad = make_offset_smd(number, x_nm);
        let mask_land = OffsetLand { geometry: pad.land(), offset: BoardPoint { x_nm: 0, y_nm: 0 } };
        pad.pad_stack = Some(Box::new(PadStack {
            copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Omitted }],
            mounting_mask: Some(LayerFeature::Shape { land: mask_land }),
            ..PadStack::default()
        }));
        pad
    };

    let model_bounds = json!({
        "min_nm": {"x_nm": -200_000, "y_nm": -200_000, "z_nm": 0},
        "max_nm": {"x_nm": 200_000, "y_nm": 200_000, "z_nm": 500_000}
    });

    // 1. Mixed case: pad 1 at (-1, 0) mm has only mask; pad 2 has a 0.4 mm square at (1, -0.6) mm in model coordinates.
    replace_pads(&mut session, LAYER_PADSTACK_FORMAT, vec![make_omitted_smd("1", -1_000_000), make_offset_smd("2", 1_000_000)]);
    let preview = session
        .execute(
            ALIGN_AUTO,
            &json!({
                "footprint": fp_id,
                "model_bounds": model_bounds,
                "model_pin1_nm": {"x_nm": 100_000, "y_nm": 0, "z_nm": 0},
                "dry_run": true
            }),
        )
        .unwrap();
    assert_eq!(preview["footprint_bounds_nm"], json!({"min_x_nm": 800_000, "max_x_nm": 1_200_000, "min_y_nm": -800_000, "max_y_nm": -400_000}));
    let preview_align = parse_alignment(&preview).expect("non-identity offset expected");
    assert_eq!(preview_align.offset, Some(PointNm { x_nm: 1_000_000, y_nm: -600_000, z_nm: 0 }));
    assert_eq!(preview_align.rotation_mdeg, None, "omitted pad 1 must not act as a fabricated landmark");

    let rev = session.revision();
    let draft = session
        .execute(
            ALIGN_AUTO,
            &json!({
                "footprint": fp_id,
                "model_bounds": model_bounds,
                "model_pin1_nm": {"x_nm": 100_000, "y_nm": 0, "z_nm": 0},
                "expected_revision": rev
            }),
        )
        .unwrap();
    assert_eq!(draft["applied"], true);
    assert_eq!(draft["footprint_bounds_nm"], preview["footprint_bounds_nm"]);
    assert_eq!(draft["alignment"], preview["alignment"]);
    let stored: Alignment = serde_json::from_value(draft["draft"]["record"]["packages"]["0603"]["model"]["alignment"].clone()).unwrap();
    assert_eq!(stored.offset, Some(PointNm { x_nm: 1_000_000, y_nm: -600_000, z_nm: 0 }));
    assert_eq!(stored.rotation_mdeg, None);

    // 2. All-omitted SMD case: decline inferred bounds in both preview and draft, while explicit bounds still work.
    replace_pads(&mut session, LAYER_PADSTACK_FORMAT, vec![make_omitted_smd("1", -1_000_000), make_omitted_smd("2", 1_000_000)]);
    let rev = session.revision();
    for params in [
        json!({"footprint": fp_id, "model_bounds": model_bounds, "dry_run": true}),
        json!({"footprint": fp_id, "model_bounds": model_bounds, "expected_revision": rev}),
    ] {
        let err = session.execute(ALIGN_AUTO, &params).unwrap_err();
        assert_eq!(err.code(), crate::error_codes::ErrorCode::InvalidParams, "all-omitted SMD copper must be declined: {params}");
    }
    let explicit_preview = session
        .execute(
            ALIGN_AUTO,
            &json!({
                "footprint": fp_id,
                "model_bounds": model_bounds,
                "footprint_bounds": {"min_x_nm": 800_000, "max_x_nm": 1_200_000, "min_y_nm": -800_000, "max_y_nm": -400_000},
                "dry_run": true
            }),
        )
        .unwrap();
    assert_eq!(parse_alignment(&explicit_preview).unwrap().offset, Some(PointNm { x_nm: 1_000_000, y_nm: -600_000, z_nm: 0 }));

    // 3. Through-hole pads with omitted mounting copper still use their physical hole anchors.
    let make_th_drill = |number: &str, x_nm: i64| {
        let mut pad = base_pad.clone();
        pad.number = number.into();
        pad.center = BoardPoint { x_nm, y_nm: 0 };
        pad.width_nm = 2_000_000;
        pad.height_nm = 2_000_000;
        pad.rotation = 0;
        pad.shape = PadShape::Circle;
        pad.copper = CopperBinding::AllCopper;
        pad.corner_radius_nm = 0;
        pad.drill_nm = Some(600_000);
        pad.plated_slot = None;
        pad.pad_stack = Some(Box::new(PadStack {
            copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Omitted }],
            ..PadStack::default()
        }));
        pad
    };
    replace_pads(&mut session, CURRENT_FORMAT, vec![make_th_drill("1", -1_270_000), make_th_drill("2", 1_270_000)]);
    let th_preview = session.execute(ALIGN_AUTO, &json!({"footprint": fp_id, "model_bounds": model_bounds, "dry_run": true})).unwrap();
    assert_eq!(th_preview["footprint_bounds_nm"], json!({"min_x_nm": -1_570_000, "max_x_nm": 1_570_000, "min_y_nm": -300_000, "max_y_nm": 300_000}));
    assert!(th_preview["alignment"].is_null());
}
