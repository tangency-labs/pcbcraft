use super::*;
use crate::{
    read_step,
    substrate::{BoardPoint, OutlinePath},
    write_step,
};
use Geometry::*;

const MM: i64 = 1_000_000;

#[test]
fn mesh_pair_budget_is_a_size_limit_but_empty_geometry_is_not() {
    let mesh = |count| substrate::BoardMesh { positions_nm: vec![[0; 3], [MM, 0, 0], [0, MM, 0]], triangles: vec![[0, 1, 2]; count] };
    let large = mesh(1500);
    let over = mesh::estimate(&large, &large).unwrap_err();
    assert_eq!(over.code(), ErrorCode::OperationFailed);
    assert!(over.is_size_limit());
    let empty = mesh::estimate(&large, &mesh(0)).unwrap_err();
    assert_eq!(empty.code(), ErrorCode::OperationFailed);
    assert!(!empty.is_size_limit());
    // Exactly two million pairs are permitted; identical first faces stop the scan early.
    assert_eq!(mesh::estimate(&mesh(1000), &mesh(2000)).unwrap().distance_nm, 0);
}

fn box_mesh(origin: [i64; 3], side: i64) -> substrate::BoardMesh {
    // Duplicate vertices across faces like a tessellator with separate surface patches.
    let mut mesh = substrate::BoardMesh { positions_nm: Vec::new(), triangles: Vec::new() };
    for face in [[0_i64, 2, 3, 1], [0, 1, 5, 4], [1, 3, 7, 5], [3, 2, 6, 7], [2, 0, 4, 6], [4, 5, 7, 6]] {
        let i = mesh.positions_nm.len() as u32;
        for corner in face {
            mesh.positions_nm.push(std::array::from_fn(|axis| origin[axis] + side * ((corner >> axis) & 1)));
        }
        mesh.triangles.extend([[i, i + 1, i + 2], [i, i + 2, i + 3]]);
    }
    mesh
}

#[test]
fn containment_requires_a_closed_oriented_target_in_either_direction() {
    let nested = box_mesh([4 * MM; 3], MM);
    let outside = box_mesh([4 * MM, 4 * MM, 11 * MM], MM);
    let mut shell = box_mesh([0; 3], 10 * MM);
    fn check(a: &substrate::BoardMesh, b: &substrate::BoardMesh, gap: i64) {
        assert_eq!(mesh::estimate(a, b).unwrap().distance_nm, gap);
        assert_eq!(mesh::estimate(b, a).unwrap().distance_nm, gap);
    }
    check(&nested, &shell, 0);
    // Invert the lid, then remove it. Neither surface encloses a volume.
    for triangle in &mut shell.triangles[10..] {
        triangle.swap(1, 2);
    }
    check(&outside, &shell, MM);
    shell.triangles.truncate(10);
    check(&nested, &shell, 4 * MM);
}

#[test]
fn unit_cubes_gap_touch_and_penetration() {
    let cube = Body::cuboid("cube", [0; 3], [MM; 3]).unwrap();
    for (x, gap, relation) in [(1_500_000, 500_000, Relation::Separated), (MM, 0, Relation::Touching), (750_000, 0, Relation::Penetrating)] {
        let other = cube.transformed(&Transform::translation([x, 0, 0])).unwrap();
        let expected = Measurement { distance_nm: gap, on_subject_nm: [x.min(MM), 0, 0], on_reference_nm: [x, 0, 0] };
        assert_eq!(minimum(Placed(&cube), Placed(&other)).unwrap(), Distance::Analytic(expected, relation));
    }
}

#[test]
fn diagonal_and_nested_blocks() {
    let cube = Body::cuboid("cube", [0; 3], [MM; 3]).unwrap();
    let other = Body::cuboid("offset", [MM + 300_000, MM + 400_000, 0], [MM; 3]).unwrap();
    let nested = Body::cuboid("inside", [100_000; 3], [100_000; 3]).unwrap();
    assert!(matches!(
        minimum(Placed(&other), Placed(&cube)).unwrap(),
        Distance::Analytic(Measurement { distance_nm: 500_000, .. }, Relation::Separated)
    ));
    assert!(matches!(
        minimum(Placed(&nested), Placed(&cube)).unwrap(),
        Distance::Analytic(Measurement { distance_nm: 0, .. }, Relation::Penetrating)
    ));
}

#[test]
fn step_reference_checks_board_and_occurrences_without_certifying_a_mesh() {
    let bytes = write_step("original", &[Body::cuboid("reference", [0; 3], [MM; 3]).unwrap()]).unwrap();
    let read = read_step(&bytes).unwrap();
    assert!(read.refused.is_empty());
    let reference = read.bodies[0].transformed(&Transform::translation([0, 0, 1_500_000])).unwrap();
    let outline = OutlinePath { points: [[0, 0], [MM, 0], [MM, MM], [0, MM]].map(BoardPoint).to_vec(), closed: true };
    let board = substrate::build(&[outline], &[], MM).unwrap();
    let component = Body::cuboid("model", [0, 0, MM], [MM; 3]).unwrap();
    let subjects = [("board", Placed(&board)), ("U1", Placed(&component)), ("U2", Missing), ("U3", Unsupported)];
    let check = || against_reference(subjects, ("case", Placed(&reference))).map(|(a, b, r)| (a, b, r.unwrap())).collect::<Vec<_>>();
    let rows = check();
    assert_eq!(rows, check());
    assert!(matches!(
        rows.as_slice(),
        [
            ("board", "case", Distance::Approximate(Measurement { distance_nm: 500_000, .. })),
            ("U1", "case", Distance::Approximate(Measurement { distance_nm: 0, .. })),
            ("U2", "case", Distance::Missing),
            ("U3", "case", Distance::Unsupported),
        ]
    ));
    let nested = Body::cuboid("inside", [100_000, 100_000, 1_600_000], [100_000; 3]).unwrap();
    assert!(matches!(minimum(Placed(&nested), Placed(&reference)).unwrap(), Distance::Approximate(Measurement { distance_nm: 0, .. })));
    assert_eq!(minimum(Placed(&board), Missing).unwrap(), Distance::Missing);
    assert_eq!(minimum(Placed(&board), Unsupported).unwrap(), Distance::Unsupported);
}
