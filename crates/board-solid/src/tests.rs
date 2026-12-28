#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;

use pcbcraft_engine::{
    ASSIGN_FOOTPRINT, INITIALIZE_BOARD_SETUP, INITIALIZE_UPDATE_BASELINE, PLACE_ASSIGNED_FOOTPRINT, PLACE_FOOTPRINT, PLACE_SYMBOL, SET_BOARD_SETUP,
    SET_FOOTPRINT_TRANSFORM, Session,
    authoring::{Action, Item, Kind, Primitive},
    board::{definition::CircularNpth, drawing::ADD_DRAWING, setup::LayerPurpose},
    library::{LIBRARY_FORMAT, sources::LOAD},
    schematic::Point,
};
use pcbcraft_geometry::{BoundingBox, ErrorCode, read_step, write_step};
use serde_json::{Value, json};

use super::*;
use crate::assembly::{AssemblyError, Binding, BoardAssembly, PlacedComponent, component_pose};

/// New two-layer board, populated only by shared commands. The minimum is deliberately
/// different from the nominal finished declaration, to catch selecting the check value.
fn board(thickness_nm: Option<i64>) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    if let Some(nm) = thickness_nm {
        let mut setup = session.inspect()["project"]["board"]["setup"].clone();
        setup["stackup"]["finished_thickness_nm"] = json!(nm);
        setup["stackup"]["declared_minimum_thickness_nm"] = json!(nm - 100_000);
        apply(&mut session, SET_BOARD_SETUP, json!({"setup":setup}));
    }
    session
}

fn apply(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

fn view(session: &Session) -> BoardView<'_> {
    let project = session.project().unwrap();
    project.board_view(project.board_target().unwrap()).unwrap()
}

fn draw(session: &mut Session, points: &[[i64; 2]], closed: bool) {
    let layer = view(session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let points: Vec<_> = points.iter().map(|[x, y]| json!({"x_nm": x, "y_nm": y})).collect();
    apply(session, ADD_DRAWING, json!({"layer":layer,"points":points,"closed":closed,"stroke_nm":250_000}));
}

fn add_rectangle(session: &mut Session) {
    draw(session, &[[5_000_000, -3_000_000], [55_000_000, -3_000_000], [55_000_000, 27_000_000], [5_000_000, 27_000_000]], true);
}

#[test]
fn footprint_cutout_moves_the_substrate_opening() {
    use pcbcraft_engine::kicad_import;
    let schematic = "(kicad_sch (version 20231120) (lib_symbols))";
    let source = r#"(kicad_pcb (version 20260206)
        (gr_rect (start 0 0) (end 60 60) (layer "Edge.Cuts"))
        (footprint "Original:Cutout" (layer "F.Cu") (at 15 20) (attr board_only) (property "Reference" "H9")
            (fp_rect (start 2 3) (end 6 8) (layer "Edge.Cuts"))))"#;
    let project = kicad_import::board::import(kicad_import::import(schematic, "Cutout mesh").unwrap(), source).unwrap().project;
    let mut session = Session::default();
    session.open_snapshot(project);
    let old = [19_000_101, 25_000_501];
    let new = [39_000_101, 35_000_501];
    let mesh = display_board(view(&session), 10_000).unwrap().0;
    assert_eq!(vertical_hits(&mesh, old), [false; 2]);
    assert_eq!(vertical_hits(&mesh, new), [true; 2]);
    let id = view(&session).footprints().next().unwrap().id;
    apply(&mut session, SET_FOOTPRINT_TRANSFORM, json!({"footprint":id,"x_nm":35_000_000,"y_nm":30_000_000,"side":"front","rotation":0}));
    let mesh = display_board(view(&session), 10_000).unwrap().0;
    assert_eq!(vertical_hits(&mesh, old), [true; 2]);
    assert_eq!(vertical_hits(&mesh, new), [false; 2]);
}

#[test]
fn machined_pad_recesses_follow_the_footprint_and_keep_the_pilot_open() {
    use pcbcraft_engine::kicad_import;

    let schematic = "(kicad_sch (version 20231120) (lib_symbols))";
    let source = r#"(kicad_pcb (version 20260206)
        (gr_rect (start 0 0) (end 30 30) (layer "Edge.Cuts"))
        (footprint "Original:Machined" (layer "B.Cu") (at 10 10) (attr board_only) (property "Reference" "H1")
          (pad "1" thru_hole circle (at 0 0) (size 2 2) (drill 0.8) (layers "*.Cu" "*.Mask")
            (front_post_machining counterbore (size 1.6) (depth 0.3)))
          (pad "2" thru_hole circle (at 3 0) (size 2 2) (drill 0.8) (layers "*.Cu" "*.Mask")
            (back_post_machining countersink (size 1.6) (angle 90)))
          (pad "" np_thru_hole circle (at 6 0) (size 0.8 0.8) (drill 0.8) (layers "*.Cu" "*.Mask")
            (back_post_machining counterbore (size 1.6) (depth 0.25)))))"#;
    let project = kicad_import::board::import(kicad_import::import(schematic, "Machined mesh").unwrap(), source).unwrap().project;
    let mut session = Session::default();
    session.open_snapshot(project);
    let board = view(&session);
    let result = display_board(board, 5_000);
    if cfg!(all(target_arch = "wasm32", not(feature = "wasm-kernel"))) {
        assert_eq!(result.unwrap_err().code(), ErrorCode::KernelUnavailable);
        return;
    }
    let (mesh, thickness) = result.unwrap();
    let z = thickness.nm();
    let footprint = board.footprints().next().unwrap();
    let mounting_hole = board1_xy(footprint.non_plated_holes[0].center);
    let [bore, sink] = [&footprint.pads[0], &footprint.pads[1]].map(|pad| board1_xy(pad.center));
    let offset = |[x, y]: [i64; 2], dx| [x + dx, y + 1_230];
    assert_eq!(surface_hits(&mesh, offset(bore, 0), z), [false, false]);
    assert_eq!(surface_hits(&mesh, offset(sink, 0), z), [false, false]);
    assert_eq!(surface_hits(&mesh, offset(bore, 650_000), z), [true, false]);
    assert_eq!(surface_hits(&mesh, offset(sink, 650_000), z), [false, true]);
    assert_eq!(surface_hits(&mesh, offset(bore, 900_000), z), [true, true]);
    assert_eq!(surface_hits(&mesh, offset(sink, 900_000), z), [true, true]);
    assert!(mesh.positions_nm.iter().any(|point| point[2] == -300_000));
    assert!(mesh.positions_nm.iter().any(|point| point[2] == -z + 400_000));
    assert_eq!(surface_hits(&mesh, offset(mounting_hole, 0), z), [false, false]);
    assert_eq!(surface_hits(&mesh, offset(mounting_hole, 650_000), z), [false, true]);
    let solid = BoardSolid::build(board).unwrap();
    let step = String::from_utf8(write_step("Machined board", &[solid.body]).unwrap()).unwrap();
    assert!(step.contains("CONICAL_SURFACE"));

    let id = footprint.id;
    apply(&mut session, SET_FOOTPRINT_TRANSFORM, json!({"footprint":id,"x_nm":10_000_000,"y_nm":10_000_000,"side":"front","rotation":0}));
    let board = view(&session);
    let footprint = board.footprints().next().unwrap();
    let mounting_hole = board1_xy(footprint.non_plated_holes[0].center);
    let [bore, sink] = [&footprint.pads[0], &footprint.pads[1]].map(|pad| board1_xy(pad.center));
    let mesh = display_board(board, 5_000).unwrap().0;
    assert_eq!(surface_hits(&mesh, offset(bore, 650_000), z), [false, true]);
    assert_eq!(surface_hits(&mesh, offset(sink, 650_000), z), [true, false]);
    assert_eq!(surface_hits(&mesh, offset(mounting_hole, 650_000), z), [true, false]);
}

fn surface_hits(mesh: &substrate::BoardMesh, point: [i64; 2], thickness: i64) -> [bool; 2] {
    [-thickness, 0].map(|height| {
        mesh.triangles.iter().any(|triangle| {
            let [a, b, c] = triangle.map(|index| mesh.positions_nm[index as usize]);
            if [a[2], b[2], c[2]] != [height; 3] {
                return false;
            }
            let edge = |u: [i64; 3], v: [i64; 3], [x, y]: [i64; 2]| {
                i128::from(v[0] - u[0]) * i128::from(y - u[1]) - i128::from(v[1] - u[1]) * i128::from(x - u[0])
            };
            let winding = edge(a, b, [c[0], c[1]]).signum();
            winding != 0 && [edge(a, b, point), edge(b, c, point), edge(c, a, point)].into_iter().all(|d| d * winding >= 0)
        })
    })
}

#[test]
fn substrate_uses_finished_through_slot_dimensions() {
    use pcbcraft_engine::kicad_import;
    let schematic = "(kicad_sch (version 20231120) (lib_symbols))";
    for pad in [
        r#"(pad "" np_thru_hole oval (at 0 0) (size 4 2) (drill oval 4 2) (layers "*.Cu" "*.Mask"))"#,
        r#"(pad "1" thru_hole oval (at 0 0) (size 5 3) (drill oval 4 2) (layers "*.Cu" "*.Mask"))"#,
    ] {
        let source = format!(
            r#"(kicad_pcb (version 20260206)
            (gr_rect (start 0 0) (end 30 30) (layer "Edge.Cuts"))
            (footprint "Original:Slot" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "H1")
              {pad}))"#
        );
        let project = kicad_import::board::import(kicad_import::import(schematic, "Slot mesh").unwrap(), &source).unwrap().project;
        let board = project.boards().next().unwrap();
        // An interior slot clear of other openings is triangulated directly, so even the
        // kernel-free browser build shows it.
        let mesh = display_board(board, 10_000).unwrap().0;
        assert_eq!(vertical_hits(&mesh, [8_200_000, 10_000_123]), [false; 2]);
        assert_eq!(vertical_hits(&mesh, [11_800_000, 10_000_123]), [false; 2]);
        assert_eq!(vertical_hits(&mesh, [10_000_123, 11_200_000]), [true; 2]);
        assert_eq!(vertical_hits(&mesh, [12_200_000, 10_000_123]), [true; 2]);
    }
}

/// The command-built 50 × 30 mm test board, deliberately away from board zero, with a 3 mm via.
/// The cut-out surrounds a separate material island that must survive drill subtraction.
#[test]
fn board_mesh_preserves_bounds_and_through_voids() {
    let mut session = board(Some(1_600_000));
    add_rectangle(&mut session);
    draw(&mut session, &[[30_000_000, 8_000_000], [38_000_000, 8_000_000], [38_000_000, 14_000_000], [30_000_000, 14_000_000]], true);
    draw(&mut session, &[[33_000_000, 10_000_000], [35_000_000, 10_000_000], [35_000_000, 12_000_000], [33_000_000, 12_000_000]], true);
    apply(&mut session, "pcb.add_via", json!({"at":{"x_nm":12_000_001,"y_nm":6_000_003},"via_diameter_nm":4_000_000,"via_drill_nm":3_000_000}));
    let revision = session.revision();
    let snapshot = session.snapshot().unwrap();
    let before = pcbcraft_engine::persistence::encode_documents(snapshot.clone()).unwrap();
    let solid = BoardSolid::build(view(&session));
    if cfg!(all(target_arch = "wasm32", not(feature = "wasm-kernel"))) {
        assert_eq!(solid.unwrap_err().code(), ErrorCode::KernelUnavailable);
        return;
    }
    let solid = solid.unwrap();
    assert_eq!(solid.target, view(&session).target);
    assert_eq!(solid.thickness, Thickness::SpecifiedFinishedNm(1_600_000));
    let bounds = solid.body.bounding_box().unwrap();
    // The board/1 frame: Y negated, and the body spans −thickness..0 below the finished top.
    assert_eq!(bounds.min_nm, [5_000_000, -27_000_000, -1_600_000]);
    assert_eq!(bounds.max_nm, [55_000_000, 3_000_000, 0]);
    let mesh = substrate::tessellate(&solid.body, 1_000).unwrap();
    for i in 0..3 {
        let lo = mesh.positions_nm.iter().map(|p| p[i]).min().unwrap();
        let hi = mesh.positions_nm.iter().map(|p| p[i]).max().unwrap();
        assert!(lo.abs_diff(bounds.min_nm[i]) <= 1_000);
        assert!(hi.abs_diff(bounds.max_nm[i]) <= 1_000);
    }
    assert_eq!(vertical_hits(&mesh, [12_000_001, 6_000_003]), [false; 2], "the centre of the 3 mm drill is not solid");
    assert_eq!(vertical_hits(&mesh, [34_000_123, 11_000_456]), [true; 2], "both caps survive on the nested material island");
    assert_eq!(vertical_hits(&mesh, [32_000_123, 11_000_456]), [false; 2], "the cut-out beside the island stays void");
    // Within the drilled radius and outside it but still within the 4 mm land.
    assert_eq!(vertical_hits(&mesh, [13_480_001, 6_000_003]), [false; 2]);
    assert_eq!(vertical_hits(&mesh, [13_520_001, 6_000_003]), [true; 2]);
    assert_eq!(vertical_hits(&mesh, [20_100_123, 21_000_456]), [true; 2]);
    let (display, thickness) = display_board(view(&session), 10_000).unwrap();
    assert_eq!(thickness, solid.thickness);
    for xy in [[12_000_001, 6_000_003], [34_000_123, 11_000_456], [32_000_123, 11_000_456], [20_100_123, 21_000_456]] {
        assert_eq!(vertical_hits(&display, xy), vertical_hits(&mesh, xy), "display at {xy:?}");
    }
    assert_eq!(substrate::tessellate(&solid.body, 0).unwrap_err().code(), ErrorCode::InvalidParams);
    assert_eq!(session.revision(), revision);
    assert_eq!(pcbcraft_engine::persistence::encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// Use a non-default finished thickness and drill both offset pads of a rotated, translated header.
/// The footprint origin is solid: neither pad can be substituted with a hole at that point.
#[test]
fn board_solid_uses_finished_thickness_and_rotated_pad_drill_centres() {
    let mut session = board(Some(2_350_000));
    draw(&mut session, &[[0, 0], [16_000_000, 0], [16_000_000, 12_000_000], [0, 12_000_000]], true);
    apply(&mut session, PLACE_SYMBOL, json!({"definition":"connector","x_nm":0,"y_nm":0}));
    let symbol = session.project().unwrap().symbols().last().unwrap().id();
    let (x_nm, y_nm) = (8_000_000, 6_000_000);
    apply(&mut session, PLACE_FOOTPRINT, json!({"symbol":symbol,"definition":"header-1x02-254","mapping":{"1":"1","2":"2"},"x_nm":x_nm,"y_nm":y_nm}));
    let footprint = view(&session).footprints().next().unwrap().id;
    apply(&mut session, SET_FOOTPRINT_TRANSFORM, json!({"footprint":footprint,"x_nm":x_nm,"y_nm":y_nm,"rotation":90}));

    let solid = BoardSolid::build(view(&session));
    if cfg!(all(target_arch = "wasm32", not(feature = "wasm-kernel"))) {
        assert_eq!(solid.unwrap_err().code(), ErrorCode::KernelUnavailable);
        return;
    }
    let solid = solid.unwrap();
    assert_eq!(solid.thickness, Thickness::SpecifiedFinishedNm(2_350_000));
    let bounds = solid.body.bounding_box().unwrap();
    assert_eq!((bounds.min_nm[2], bounds.max_nm[2]), (-2_350_000, 0));
    let mesh = substrate::tessellate(&solid.body, 1_000).unwrap();
    // The library centres are ±1.27 mm on local X. A quarter turn puts them on board Y.
    // Derive neither the expected centres nor the controls from the projection under test.
    assert_eq!(vertical_hits(&mesh, [8_000_000, 7_270_000]), [false; 2], "pad 1 is drilled through");
    assert_eq!(vertical_hits(&mesh, [8_000_000, 4_730_000]), [false; 2], "pad 2 is drilled through");
    assert_eq!(vertical_hits(&mesh, [x_nm, y_nm]), [true; 2], "the footprint origin is not drilled");
    assert_eq!(vertical_hits(&mesh, [8_600_000, 7_270_000]), [true; 2], "material remains outside the 0.5 mm drill radius");
}

/// Author one 3.2 mm non-plated hole at local (3 mm, 5 mm) in a footprint whose pads have no
/// drills, and place it at board (20 mm, 12 mm). Only the opening, at (23 mm, 17 mm), is cut.
#[test]
fn cuts_footprint_non_plated_holes_at_their_finished_diameter() {
    let mut editor = pcbcraft_engine::authoring::Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    let hole =
        CircularNpth { center: Point { x_nm: 3_000_000, y_nm: 5_000_000 }, diameter_nm: 3_200_000, machining: Vec::new(), finished_hole: None };
    editor.execute(editor.revision(), Action::Insert { primitive: Primitive::NonPlatedHole { hole } }).unwrap();
    let item = editor.snapshot();
    let definition = item.footprint().unwrap();

    let mut session = board(None);
    draw(&mut session, &[[0, 0], [40_000_000, 0], [40_000_000, 30_000_000], [0, 30_000_000]], true);
    let manifest = json!({"format":LIBRARY_FORMAT,"id":definition.library,"name":"Synthetic NPTH fixture","license":definition.license});
    let native = item.export_native().unwrap().to_string();
    session.execute(LOAD, &json!({"source":"npth-fixture","documents":{"library.json":manifest.to_string(),"footprints/npth.json":native}})).unwrap();
    apply(&mut session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
    let component = session.project().unwrap().components().next().unwrap().id();
    apply(
        &mut session,
        ASSIGN_FOOTPRINT,
        json!({"component":component,"library":definition.library,"definition":definition.id,
            "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"}}),
    );
    apply(&mut session, INITIALIZE_UPDATE_BASELINE, json!({}));
    apply(&mut session, PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":20_000_000,"y_nm":12_000_000}));

    let solid = BoardSolid::build(view(&session));
    if cfg!(all(target_arch = "wasm32", not(feature = "wasm-kernel"))) {
        assert_eq!(solid.unwrap_err().code(), ErrorCode::KernelUnavailable);
        return;
    }
    let mesh = substrate::tessellate(&solid.unwrap().body, 1_000).unwrap();
    // Expected centre and the 1.6 mm radius come from the authored values, not the projection.
    assert_eq!(vertical_hits(&mesh, [23_000_000, 17_000_000]), [false; 2], "the hole centre is open");
    assert_eq!(vertical_hits(&mesh, [24_580_000, 17_000_000]), [false; 2], "open just inside the radius on X");
    assert_eq!(vertical_hits(&mesh, [24_620_000, 17_000_000]), [true; 2], "solid just outside the radius on X");
    assert_eq!(vertical_hits(&mesh, [23_000_000, 15_420_000]), [false; 2], "open just inside the radius on Y");
    assert_eq!(vertical_hits(&mesh, [23_000_000, 15_380_000]), [true; 2], "solid just outside the radius on Y");
    assert_eq!(vertical_hits(&mesh, [20_000_000, 12_000_000]), [true; 2], "the footprint origin is not cut");
    assert_eq!(vertical_hits(&mesh, [19_500_000, 12_000_000]), [true; 2], "undrilled pads leave no hole");
}

/// [`frame_hits`] at an authored board point, which the board/1 frame puts at (x, −y).
fn vertical_hits(mesh: &substrate::BoardMesh, [x, y]: [i64; 2]) -> [bool; 2] {
    frame_hits(mesh, [x, -y])
}

/// Scan exact projected triangles against a vertical ray at a board/1 frame point. Non-degenerate
/// XY projections are the caps in a prismatic body: the top cap at Z = 0 (index 1) and the bottom
/// at Z = −thickness (index 0), at least 1.6 mm down in these fixtures.
fn frame_hits(mesh: &substrate::BoardMesh, [x, y]: [i64; 2]) -> [bool; 2] {
    let orient =
        |a: [i64; 3], b: [i64; 3], p: [i64; 3]| i128::from(b[0] - a[0]) * i128::from(p[1] - a[1]) - i128::from(b[1] - a[1]) * i128::from(p[0] - a[0]);
    let mut hits = [false; 2];
    for &triangle in &mesh.triangles {
        let [a, b, c] = triangle.map(|i| mesh.positions_nm[i as usize]);
        let sign = orient(a, b, c).signum();
        let p = [x, y, 0];
        if sign != 0 && [orient(a, b, p), orient(b, c, p), orient(c, a, p)].into_iter().all(|t| sign * t >= 0) {
            hits[usize::from(a[2] > -100_000)] = true;
        }
    }
    hits
}

/// Absent/open drawings refuse instead of guessing; exact unbranched segments close
/// a rectangle, and an undeclared finished thickness is explicitly nominal.
#[test]
fn closes_exact_paths_and_labels_the_nominal_fallback() {
    let mut session = board(None);
    assert_eq!(BoardSolid::build(view(&session)).unwrap_err().code(), ErrorCode::InvalidParams);
    draw(&mut session, &[[0, 0], [4_000_000, 0], [4_000_000, 3_000_000]], false);
    let error = BoardSolid::build(view(&session)).unwrap_err();
    assert!(error.message().contains("unbranched"), "{error}");
    draw(&mut session, &[[0, 0], [0, 3_000_000], [4_000_000, 3_000_000]], false);
    let solid = BoardSolid::build(view(&session));
    if cfg!(all(target_arch = "wasm32", not(feature = "wasm-kernel"))) {
        assert_eq!(solid.unwrap_err().code(), ErrorCode::KernelUnavailable);
        return;
    }
    let solid = solid.unwrap();
    // The documented two-layer default is a nominal value, not a guarantee.
    assert_eq!(solid.thickness, Thickness::NominalFallback);
    let bounds = solid.body.bounding_box().unwrap();
    assert_eq!((bounds.min_nm, bounds.max_nm), ([0, -3_000_000, -1_600_000], [4_000_000, 0, 0]));
}

/// An outline wholly at positive authored Y, away from board zero, with one via. In the board/1
/// frame it lies at negative Y: the drill opens at (x, −y), the mirror row about the board's
/// centre is solid, and the authored location itself has no material.
#[test]
fn board_solid_uses_the_board1_frame() {
    let mut session = board(Some(1_600_000));
    draw(&mut session, &[[2_000_000, 1_000_000], [12_000_000, 1_000_000], [12_000_000, 7_000_000], [2_000_000, 7_000_000]], true);
    apply(&mut session, "pcb.add_via", json!({"at":{"x_nm":4_000_000,"y_nm":5_000_000},"via_diameter_nm":1_200_000,"via_drill_nm":800_000}));
    let solid = BoardSolid::build(view(&session));
    if cfg!(all(target_arch = "wasm32", not(feature = "wasm-kernel"))) {
        assert_eq!(solid.unwrap_err().code(), ErrorCode::KernelUnavailable);
        return;
    }
    let solid = solid.unwrap();
    let bounds = solid.body.bounding_box().unwrap();
    assert_eq!((bounds.min_nm, bounds.max_nm), ([2_000_000, -7_000_000, -1_600_000], [12_000_000, -1_000_000, 0]));
    let mesh = substrate::tessellate(&solid.body, 1_000).unwrap();
    assert_eq!(mesh.positions_nm.iter().map(|p| p[2]).max(), Some(0), "the finished top is at Z = 0");
    assert_eq!(frame_hits(&mesh, [4_000_000, -5_000_000]), [false; 2], "the via opens at (x, −y)");
    assert_eq!(frame_hits(&mesh, [4_000_000, -3_000_000]), [true; 2], "its mirror about the board centre is solid");
    assert_eq!(frame_hits(&mesh, [4_000_000, 5_000_000]), [false; 2], "nothing remains at the unflipped location");
}

/// A crossing outline is refused on all builds rather than silently masking a region.
#[test]
fn refuses_crossing_board_outline() {
    let mut session = board(None);
    draw(&mut session, &[[0, 0], [4_000_000, 3_000_000], [4_000_000, 0], [0, 3_000_000]], true);
    let error = BoardSolid::build(view(&session)).unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidParams);
    assert!(error.message().contains("cross or touch"), "{error}");
}

/// A 100 mm board's kernel floor is 100 nm: a 10 nm request is refused rather than coarsened,
/// and a supported 1000 nm request still meshes.
fn hundred_mm_board_solid() -> Option<BoardSolid> {
    let mut session = board(None);
    draw(&mut session, &[[0, 0], [100_000_000, 0], [100_000_000, 20_000_000], [0, 20_000_000]], true);
    let solid = BoardSolid::build(view(&session));
    if cfg!(all(target_arch = "wasm32", not(feature = "wasm-kernel"))) {
        assert_eq!(solid.unwrap_err().code(), ErrorCode::KernelUnavailable);
        return None;
    }
    Some(solid.unwrap())
}

#[test]
fn refuses_chord_tolerance_below_the_kernel_floor() {
    let Some(solid) = hundred_mm_board_solid() else { return };
    let error = substrate::tessellate(&solid.body, 10).unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidParams);
    assert!(error.message().contains("10 nm is below the"), "{error}");
}

#[test]
fn keeps_supported_chord_tolerance_on_a_100_mm_board() {
    let Some(solid) = hundred_mm_board_solid() else { return };
    assert!(!substrate::tessellate(&solid.body, 1_000).unwrap().triangles.is_empty());
}

/// A drill that joins another opening and touches the board edge uses the exact solid fallback.
#[cfg(any(not(target_arch = "wasm32"), feature = "wasm-kernel"))]
#[test]
fn display_board_keeps_edge_and_overlapping_drill_cuts() {
    let outline = OutlinePath { points: [[0, 0], [10_000_000, 0], [10_000_000, 10_000_000], [0, 10_000_000]].map(BoardPoint).to_vec(), closed: true };
    let drills = [
        RoundDrill { center: BoardPoint([400_000, 5_000_000]), diameter_nm: 1_200_000 },
        RoundDrill { center: BoardPoint([1_000_000, 5_000_000]), diameter_nm: 1_200_000 },
    ];
    let mesh = substrate::display_board(&[outline], &drills, 1_600_000, 10_000).unwrap();
    assert_eq!(frame_hits(&mesh, [200_000, 5_000_000]), [false; 2]);
    assert_eq!(frame_hits(&mesh, [1_450_000, 5_000_000]), [false; 2]);
    assert_eq!(frame_hits(&mesh, [1_800_000, 5_000_000]), [true; 2]);
}

/// A dense board keeps its drill mouths open without a large solid Boolean.
#[test]
fn display_board_keeps_dense_interior_drills_open() {
    let outline = OutlinePath { points: [[0, 0], [33_000_000, 0], [33_000_000, 21_000_000], [0, 21_000_000]].map(BoardPoint).to_vec(), closed: true };
    let drills: Vec<_> = (1..=32)
        .flat_map(|x| (1..=20).map(move |y| RoundDrill { center: BoardPoint([x * 1_000_000, y * 1_000_000]), diameter_nm: 220_000 }))
        .collect();
    let mesh = substrate::display_board(&[outline], &drills, 1_600_000, 10_000).unwrap();
    for drill in [drills[0], drills[319], drills[639]] {
        let [x, y] = drill.center.0;
        assert_eq!(frame_hits(&mesh, [x, y]), [false; 2]);
        assert_eq!(frame_hits(&mesh, [x + 200_000, y]), [true; 2]);
    }
}
/// The kernel-free build has no solids: a model cannot even be made.
fn no_kernel() -> bool {
    if cfg!(all(target_arch = "wasm32", not(feature = "wasm-kernel"))) {
        assert_eq!(Body::cuboid("model", [0; 3], [1; 3]).unwrap_err().code(), ErrorCode::KernelUnavailable);
        return true;
    }
    false
}

/// A 40 × 20 mm board with a declared 1.6 mm finished thickness and two 0603 resistors at board
/// y = 6 mm: the first on the top at x = 10 mm turned a quarter turn, the second on the bottom
/// at x = 30 mm unturned. SMD pads, so moving a part leaves the board solid unchanged.
fn two_sided_board() -> (Session, [String; 2]) {
    let mut session = board(Some(1_600_000));
    draw(&mut session, &[[0, 0], [40_000_000, 0], [40_000_000, 20_000_000], [0, 20_000_000]], true);
    let mut ids = Vec::new();
    for (x_nm, rotation, side) in [(10_000_000, 90, "front"), (30_000_000, 0, "back")] {
        apply(&mut session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":x_nm,"y_nm":0}));
        let symbol = session.project().unwrap().symbols().last().unwrap().id();
        apply(
            &mut session,
            PLACE_FOOTPRINT,
            json!({"symbol":symbol,"definition":"resistor-0603","mapping":{"1":"1","2":"2"},"x_nm":x_nm,"y_nm":6_000_000}),
        );
        let footprint = view(&session).footprints().last().unwrap().id;
        apply(&mut session, SET_FOOTPRINT_TRANSFORM, json!({"footprint":footprint,"x_nm":x_nm,"y_nm":6_000_000,"rotation":rotation,"side":side}));
        ids.push(footprint);
    }
    (session, ids.try_into().unwrap())
}

/// Two models, each 3 mm along X from −1 mm and 2 mm along Y from −0.5 mm, so a half turn about
/// Y can be told from one about X or a mirror. The first is 1 mm tall, the second 2 mm.
fn models() -> [Body; 2] {
    [
        Body::cuboid("model-a", [-1_000_000, -500_000, 0], [3_000_000, 2_000_000, 1_000_000]).unwrap(),
        Body::cuboid("model-b", [-1_000_000, -500_000, 0], [3_000_000, 2_000_000, 2_000_000]).unwrap(),
    ]
}

/// The first model raised 0.2 mm by its alignment on the top part; the second on the bottom part.
fn bindings([top, bottom]: &[String; 2]) -> BTreeMap<String, Binding> {
    BTreeMap::from([
        (top.clone(), Binding { model: 0, alignment: Transform::translation([0, 0, 200_000]) }),
        (bottom.clone(), Binding { model: 1, alignment: Transform::IDENTITY }),
    ])
}

/// Each placement read back from the assembly, by body name, with the placed body's box.
fn read_back(step: &[u8]) -> BTreeMap<String, (Transform, BoundingBox)> {
    let read = read_step(step).unwrap();
    assert!(read.refused.is_empty());
    let placed = read.placed_bodies().unwrap();
    assert_eq!(placed.len(), read.placements.len());
    let out: BTreeMap<_, _> = read
        .placements
        .iter()
        .zip(&placed)
        .map(|(placement, body)| (read.bodies[placement.body].name().to_owned(), (placement.transform, body.bounding_box().unwrap())))
        .collect();
    assert_eq!(out.len(), read.placements.len(), "each body is placed once");
    out
}

fn assert_near(actual: &Transform, expected: &Transform) {
    for (a, e) in actual.axes.iter().flatten().zip(expected.axes.iter().flatten()) {
        assert!((a - e).abs() < 1e-9, "{actual:?} != {expected:?}");
    }
    for (a, e) in actual.translation_nm.iter().zip(&expected.translation_nm) {
        assert!(a.abs_diff(*e) <= 1, "{actual:?} != {expected:?}");
    }
}

fn assert_box(actual: &BoundingBox, min_nm: [i64; 3], max_nm: [i64; 3]) {
    assert!(actual.max_deviation_nm(&BoundingBox { min_nm, max_nm }) <= 10, "{actual:?} != {min_nm:?}..{max_nm:?}");
}

/// The board solid and both models are placed in one assembly at their component poses. The
/// expected poses and boxes are worked by hand from the placements, not from the code under test:
/// the top part turns a quarter turn about Z and rises by its alignment; the bottom part is
/// turned over about Y (X and Z reversed, Y kept) and hangs below the 1.6 mm board.
#[test]
fn exports_the_board_and_both_models_at_their_placed_transforms() {
    if no_kernel() {
        return;
    }
    let (session, ids) = two_sided_board();
    let [a, b] = models();
    let assembly = BoardAssembly::build(view(&session), "two-sided", &[&a, &b], &bindings(&ids)).unwrap();
    assert_eq!(assembly.thickness_nm, 1_600_000);
    assert!(assembly.unbound.is_empty());
    let top = Transform { axes: [[0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]], translation_nm: [10_000_000, -6_000_000, 200_000] };
    let bottom = Transform { axes: [[-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]], translation_nm: [30_000_000, -6_000_000, -1_600_000] };
    assert_eq!(
        assembly.components,
        [
            PlacedComponent { footprint: ids[0].clone(), name: "R1".into(), model: 0, transform: top },
            PlacedComponent { footprint: ids[1].clone(), name: "R2".into(), model: 1, transform: bottom },
        ]
    );

    let read = read_back(&assembly.step);
    assert_eq!(read.len(), 3);
    let (board, board_box) = &read["Board substrate"];
    assert_near(board, &Transform::IDENTITY);
    assert_box(board_box, [0, -20_000_000, -1_600_000], [40_000_000, 0, 0]);
    let (placed, placed_box) = &read["model-a"];
    assert_near(placed, &top);
    assert_box(placed_box, [8_500_000, -7_000_000, 200_000], [10_500_000, -4_000_000, 1_200_000]);
    let (placed, placed_box) = &read["model-b"];
    assert_near(placed, &bottom);
    assert_box(placed_box, [28_000_000, -6_500_000, -3_600_000], [31_000_000, -4_500_000, -1_600_000]);
}

/// Rebase the two-sided fixture on a point 1 mm above the top face, keeping the
/// quarter turn, bottom flip and copper registration intact.
#[test]
fn step_origin_moves_the_whole_assembly() {
    use pcbcraft_geometry::AssemblyPart;
    if no_kernel() {
        return;
    }
    let (mut session, ids) = two_sided_board();
    draw(&mut session, &[[18_000_000, 8_000_000], [22_000_000, 8_000_000], [22_000_000, 12_000_000], [18_000_000, 12_000_000]], true);
    for x_nm in [5_000_000, 35_000_000] {
        apply(&mut session, "pcb.add_via", json!({"at":{"x_nm":x_nm,"y_nm":15_000_000},"via_diameter_nm":1_600_000,"via_drill_nm":1_000_000}));
    }
    let [a, b] = models();
    let parts = [AssemblyPart { name: "a", bodies: &[&a] }, AssemblyPart { name: "b", bodies: &[&b] }];
    let pad = Body::cuboid("foil", [0, -1_000_000, 0], [1_000_000, 1_000_000, 35_000]).unwrap();
    let fixed = [AssemblyPart { name: "top", bodies: &[&pad] }];
    let cancelled = BoardAssembly::build_parts_checked(view(&session), "fixture", &parts, &bindings(&ids), &fixed, [0; 3], || {
        Err(AssemblyError::ModelIntegrity("checkpoint".into()))
    });
    assert_eq!(cancelled.unwrap_err(), AssemblyError::ModelIntegrity("checkpoint".into()));
    let build = |origin| BoardAssembly::build_parts_at(view(&session), "fixture", &parts, &bindings(&ids), &fixed, origin);
    let baseline = build([0; 3]).unwrap();
    assert_eq!(baseline.step, BoardAssembly::build_parts(view(&session), "fixture", &parts, &bindings(&ids), &fixed).unwrap().step);
    let assembly = build([10_000_000, -6_000_000, 1_000_000]).unwrap();
    let read = read_back(&assembly.step);
    assert_eq!(read.len(), 4);
    assert_box(&read["Board substrate"].1, [-10_000_000, -14_000_000, -2_600_000], [30_000_000, 6_000_000, -1_000_000]);
    assert_box(&read["foil"].1, [-10_000_000, 5_000_000, -1_000_000], [-9_000_000, 6_000_000, -965_000]);
    assert_near(&read["model-a"].0, &Transform { axes: [[0., 1., 0.], [-1., 0., 0.], [0., 0., 1.]], translation_nm: [0, 0, -800_000] });
    assert_near(&read["model-b"].0, &Transform { axes: [[-1., 0., 0.], [0., 1., 0.], [0., 0., -1.]], translation_nm: [20_000_000, 0, -2_600_000] });
    assert!(build([i64::MIN, 0, 0]).is_err());
}

/// Exporting the same board again gives the same bytes. Moving the top part 2 mm and exporting
/// again changes that part's transform and nothing else: the board and the bottom part read back
/// as before.
#[test]
fn refreshing_after_a_move_changes_only_that_parts_transform() {
    if no_kernel() {
        return;
    }
    let (mut session, ids) = two_sided_board();
    let [a, b] = models();
    let bindings = bindings(&ids);
    let before = BoardAssembly::build(view(&session), "two-sided", &[&a, &b], &bindings).unwrap();
    let again = BoardAssembly::build(view(&session), "two-sided", &[&a, &b], &bindings).unwrap();
    assert_eq!(before.step, again.step, "an unchanged board writes the same bytes");

    apply(&mut session, SET_FOOTPRINT_TRANSFORM, json!({"footprint":ids[0],"x_nm":12_000_000,"y_nm":6_000_000,"rotation":90}));
    let after = BoardAssembly::build(view(&session), "two-sided", &[&a, &b], &bindings).unwrap();
    assert_ne!(before.step, after.step);
    assert_eq!(after.components[0].transform.translation_nm, [12_000_000, -6_000_000, 200_000]);
    assert_eq!(after.components[0].transform.axes, before.components[0].transform.axes);
    assert_eq!(after.components[1], before.components[1]);

    let (old, new) = (read_back(&before.step), read_back(&after.step));
    assert_eq!(old.keys().collect::<Vec<_>>(), new.keys().collect::<Vec<_>>());
    for (name, (transform, bounds)) in &old {
        let (moved, moved_bounds) = &new[name];
        if name == "model-a" {
            assert_eq!(moved.translation_nm[0] - transform.translation_nm[0], 2_000_000);
            assert_eq!(moved_bounds.min_nm[0] - bounds.min_nm[0], 2_000_000);
        } else {
            assert_near(moved, transform);
            assert_eq!(moved_bounds, bounds, "{name} is unchanged");
        }
    }
}

/// A footprint without a binding is listed and gets no body; the export still completes.
#[test]
fn lists_unbound_footprints_without_a_body() {
    if no_kernel() {
        return;
    }
    let (session, ids) = two_sided_board();
    let [a, _] = models();
    let only_top = BTreeMap::from([(ids[0].clone(), Binding { model: 0, alignment: Transform::IDENTITY })]);
    let assembly = BoardAssembly::build(view(&session), "two-sided", &[&a], &only_top).unwrap();
    assert_eq!(assembly.unbound, [ids[1].clone()]);
    assert_eq!(read_back(&assembly.step).keys().collect::<Vec<_>>(), ["Board substrate", "model-a"]);
}

/// An unused model that STEP export would refuse does not block export or leak into the assembly.
#[test]
fn ignores_an_unused_model_that_step_cannot_export() {
    if no_kernel() {
        return;
    }
    let (session, ids) = two_sided_board();
    let [valid, unused] = models();
    // STEP import accepts a tab encoded in a B-rep name; export refuses control characters.
    let step = String::from_utf8(write_step("fixture", &[unused]).unwrap()).unwrap();
    let step = step.replacen("MANIFOLD_SOLID_BREP('model-b'", r"MANIFOLD_SOLID_BREP('model-\X2\0009\X0\b'", 1);
    let read = read_step(step.as_bytes()).unwrap();
    assert!(read.refused.is_empty());
    assert_eq!(read.bodies[0].name(), "model-\tb");
    let non_exportable = &read.bodies[0];
    let models = [non_exportable, &valid];

    let top = |model| BTreeMap::from([(ids[0].clone(), Binding { model, alignment: Transform::IDENTITY })]);
    let baseline = BoardAssembly::build(view(&session), "two-sided", &[&valid], &top(0)).unwrap();
    let assembly = BoardAssembly::build(view(&session), "two-sided", &models, &top(1)).unwrap();
    assert_eq!(assembly.components[0].model, 1);
    assert_eq!(assembly.step, baseline.step);
    assert_eq!(read_back(&assembly.step).keys().collect::<Vec<_>>(), ["Board substrate", "model-a"]);
    let Err(AssemblyError::Geometry(error)) = BoardAssembly::build(view(&session), "two-sided", &models, &top(0)) else {
        panic!("the same model must be refused when bound");
    };
    assert_eq!(error.code(), ErrorCode::InvalidParams);
}

/// No nominal thickness stands in for an undeclared one, and a binding must name a placed
/// footprint and a supplied model. Each refusal is reported before any geometry is made.
#[test]
fn refuses_undeclared_thickness_and_stale_bindings() {
    let mut session = board(None);
    draw(&mut session, &[[0, 0], [40_000_000, 0], [40_000_000, 20_000_000], [0, 20_000_000]], true);
    let none = BTreeMap::new();
    assert_eq!(BoardAssembly::build(view(&session), "board", &[], &none).unwrap_err(), AssemblyError::NoFinishedThickness);

    let (session, ids) = two_sided_board();
    let stale = BTreeMap::from([("footprint-99".to_owned(), Binding { model: 0, alignment: Transform::IDENTITY })]);
    assert_eq!(BoardAssembly::build(view(&session), "board", &[], &stale).unwrap_err(), AssemblyError::UnknownFootprint("footprint-99".into()));
    let missing = BTreeMap::from([(ids[0].clone(), Binding { model: 0, alignment: Transform::IDENTITY })]);
    assert_eq!(
        BoardAssembly::build(view(&session), "board", &[], &missing).unwrap_err(),
        AssemblyError::UnknownModel { footprint: ids[0].clone(), model: 0 }
    );
}

/// Each component occurrence is named by its reference designator; the board keeps its name.
#[test]
fn component_occurrences_are_named_by_reference_designator() {
    if no_kernel() {
        return;
    }
    let (session, ids) = two_sided_board();
    let [a, b] = models();
    let assembly = BoardAssembly::build(view(&session), "two-sided", &[&a, &b], &bindings(&ids)).unwrap();
    let text = String::from_utf8(assembly.step).unwrap();
    for name in ["board", "R1", "R2"] {
        assert_eq!(text.matches(&format!("NEXT_ASSEMBLY_USAGE_OCCURRENCE('{name}','{name}'")).count(), 1, "{name}");
    }
    assert!(!text.contains("component:"));
}

/// A reference two footprints share, or none, still names one part alone.
#[test]
fn shared_or_empty_references_are_told_apart_by_footprint() {
    let names = crate::assembly::occurrence_names(
        [("footprint-1", "R1"), ("footprint-2", "R?"), ("footprint-3", "R?"), ("footprint-4", ""), ("footprint-5", " C1 ")],
        [],
    );
    assert_eq!(names, ["R1", "R? (footprint-2)", "R? (footprint-3)", "footprint-4", "C1"]);
    let names = crate::assembly::occurrence_names(
        [("footprint-1", ""), ("footprint-2", "footprint-1"), ("footprint-3", "footprint-1 (2)"), ("a", "R?"), ("b", "R?"), ("c", "R? (a)")],
        [],
    );
    assert_eq!(names, ["footprint-1 (3)", "footprint-1", "footprint-1 (2)", "R? (a) (2)", "R? (b)", "R? (a)"]);
}

/// Reserve board and fixed names even for unique references and generated fallback labels.
#[test]
fn occurrence_names_reserve_board_and_fixed_parts() {
    let names = crate::assembly::occurrence_names([("a", " board "), ("b", "top"), ("c", "board (a)"), ("d", "")], ["top", "top (b)", "d"]);
    assert_eq!(names, ["board (a) (2)", "top (b) (2)", "board (a)", "d (2)"]);
}

/// A board with no Board Outline is refused with a message that says what to draw, before
/// thickness or bindings are looked at.
#[test]
fn refuses_a_board_without_an_outline() {
    let session = board(None);
    let error = BoardAssembly::build(view(&session), "board", &[], &BTreeMap::new()).unwrap_err();
    assert_eq!(error, AssemblyError::NoOutline);
    assert!(error.to_string().contains("draw a closed Board Outline"), "{error}");
}

/// Fixed parts are placed once in the board frame after the board, and a model of several
/// bodies is written as one part holding them all.
#[test]
fn fixed_parts_and_multi_body_models_are_written_as_parts() {
    use pcbcraft_geometry::AssemblyPart;
    if no_kernel() {
        return;
    }
    let (session, ids) = two_sided_board();
    let [a, b] = models();
    let pad = Body::cuboid("Copper top", [1_000_000, -2_000_000, 0], [1_000_000, 1_000_000, 35_000]).unwrap();
    let pair = [&a, &b];
    let fixed = [AssemblyPart { name: "copper top", bodies: &[&pad] }];
    let model = [AssemblyPart { name: "pair", bodies: &pair }];
    let only_top = BTreeMap::from([(ids[0].clone(), Binding { model: 0, alignment: Transform::IDENTITY })]);
    let assembly = BoardAssembly::build_parts(view(&session), "two-sided", &model, &only_top, &fixed).unwrap();
    assert_eq!(assembly.components.len(), 1);
    let read = read_back(&assembly.step);
    assert_eq!(read.keys().collect::<Vec<_>>(), ["Board substrate", "Copper top", "model-a", "model-b"]);
    assert_near(&read["Copper top"].0, &Transform::IDENTITY);
    let text = String::from_utf8(assembly.step).unwrap();
    assert!(text.contains("NEXT_ASSEMBLY_USAGE_OCCURRENCE('copper top','copper top'"));
    assert!(text.contains("PRODUCT('pair','pair'"));
}

/// Quarter turns are exact, and an odd angle composes with a bottom-side turn-over in the
/// documented order: the alignment first, then the side, then the turn and the position.
#[test]
fn component_pose_composes_in_the_documented_order() {
    let at = Point { x_nm: 5_000_000, y_nm: 2_000_000 };
    let offset = Transform::translation([1_000_000, 0, 0]);
    // Bottom, 30°: the offset +1 mm on X is reversed by the turn-over, then turned by 30°.
    let pose = component_pose(at, 30, true, 1_000_000, &offset);
    let (s, c) = 30f64.to_radians().sin_cos();
    let expected = Transform {
        axes: [[-c, -s, 0.0], [-s, c, 0.0], [0.0, 0.0, -1.0]],
        translation_nm: [5_000_000 - (c * 1_000_000.0).round() as i64, -2_000_000 - (s * 1_000_000.0).round() as i64, -1_000_000],
    };
    assert_near(&pose, &expected);
    let quarter = component_pose(at, 270, false, 1_000_000, &Transform::IDENTITY);
    assert_eq!(quarter.axes, [[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]]);
    assert_eq!(quarter.translation_nm, [5_000_000, -2_000_000, 0]);
}

/// The radius, in millimetres, of every cylindrical surface a STEP file declares.
fn step_cylinder_radii_mm(step: &str) -> Vec<f64> {
    let mut radii: Vec<f64> = step
        .split(';')
        .filter(|entity| entity.contains("CYLINDRICAL_SURFACE("))
        .filter_map(|entity| entity.rsplit(',').next()?.trim().trim_end_matches(')').trim().parse().ok())
        .collect();
    radii.sort_by(f64::total_cmp);
    radii
}

/// The number of flat surfaces a STEP file declares.
fn step_plane_count(step: &str) -> usize {
    step.split(';').filter(|entity| entity.split('=').nth(1).is_some_and(|value| value.trim_start().starts_with("PLANE("))).count()
}

/// The volume a closed triangle mesh encloses, in cubic nanometres.
fn mesh_volume_nm3(mesh: &substrate::BoardMesh) -> f64 {
    let six: f64 = mesh
        .triangles
        .iter()
        .map(|triangle| {
            let [a, b, c] = triangle.map(|i| mesh.positions_nm[i as usize].map(|v| v as f64));
            a[0] * (b[1] * c[2] - b[2] * c[1]) + a[1] * (b[2] * c[0] - b[0] * c[2]) + a[2] * (b[0] * c[1] - b[1] * c[0])
        })
        .sum();
    six.abs() / 6.0
}

/// The viewer shows a round cut-out by chords. The exact solid keeps the authored circle: its
/// STEP has 5 mm cylinders and the six flat faces of the rectangle, never a faceted wall.
#[test]
fn circular_cutout_is_displayed_by_chords_and_exported_as_an_exact_cylinder() {
    let mut session = board(Some(1_600_000));
    add_rectangle(&mut session);
    let layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    apply(
        &mut session,
        ADD_DRAWING,
        json!({
            "layer":layer,
            "points":[{"x_nm":15_000_000,"y_nm":15_000_000},{"x_nm":25_000_000,"y_nm":15_000_000}],
            "arcs":[
                {"edge":0,"center":{"x_nm":20_000_000,"y_nm":15_000_000},"direction":"clockwise"},
                {"edge":1,"center":{"x_nm":20_000_000,"y_nm":15_000_000},"direction":"clockwise"}
            ],
            "closed":true
        }),
    );
    let before = pcbcraft_engine::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
    let (mesh, _) = display_board(view(&session), 50_000).unwrap();
    let stock = display_outline(view(&session)).unwrap();
    for (point, inside) in
        [([20_000_101, 15_000_203], false), ([20_000_101, 19_990_000], false), ([20_000_101, 20_010_000], true), ([23_800_000, 18_800_000], true)]
    {
        assert_eq!(vertical_hits(&mesh, point), [inside; 2]);
        assert_eq!(stock.contains([point[0], -point[1]]).unwrap(), Some(inside));
    }
    let solid = BoardSolid::build(view(&session));
    assert_eq!(pcbcraft_engine::persistence::encode_documents(session.snapshot().unwrap()).unwrap(), before);
    if cfg!(all(target_arch = "wasm32", not(feature = "wasm-kernel"))) {
        assert_eq!(solid.unwrap_err().code(), ErrorCode::KernelUnavailable);
        return;
    }
    let solid = solid.unwrap();
    assert_box(&solid.body.bounding_box().unwrap(), [5_000_000, -27_000_000, -1_600_000], [55_000_000, 3_000_000, 0]);
    let exact = substrate::tessellate(&solid.body, 1_000).unwrap();
    // 2 µm inside the authored circle is open and 2 µm outside is board, away from its vertices.
    for (radius, inside) in [(4_998_000.0_f64, false), (5_002_000.0, true)] {
        let (sin, cos) = 37_f64.to_radians().sin_cos();
        let point = [20_000_000 + (radius * cos) as i64, 15_000_000 + (radius * sin) as i64];
        assert_eq!(vertical_hits(&exact, point), [inside; 2], "{radius}");
    }
    let step = write_step("Curved board", &[solid.body]).unwrap();
    let text = String::from_utf8(step.clone()).unwrap();
    let radii = step_cylinder_radii_mm(&text);
    assert!((1..=2).contains(&radii.len()) && radii.iter().all(|radius| (radius - 5.0).abs() < 1e-9), "{radii:?}");
    assert_eq!(step_plane_count(&text), 6);
    let read = read_step(&step).unwrap();
    assert_eq!(read.bodies.len(), 1);
    assert_box(&read.bodies[0].bounding_box().unwrap(), [5_000_000, -27_000_000, -1_600_000], [55_000_000, 3_000_000, 0]);
}

/// A 40 × 20 mm outline with 3 mm rounded corners and a 2 mm round cut-out, drawn through the
/// shared command. The exact solid has one cylinder per corner and the cut-out's cylinders, lies
/// in the board/1 frame, and encloses the analytic volume.
#[test]
fn rounded_outline_and_round_cutout_keep_exact_arcs_in_the_board1_frame() {
    let mut session = board(Some(1_600_000));
    let layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let mm = |x: i64, y: i64| json!({"x_nm": x * 1_000_000, "y_nm": y * 1_000_000});
    let corner = |edge: usize, x: i64, y: i64| json!({"edge":edge,"center":mm(x, y),"direction":"clockwise"});
    apply(
        &mut session,
        ADD_DRAWING,
        json!({
            "layer":layer,
            "points":[mm(3, 0), mm(37, 0), mm(40, 3), mm(40, 17), mm(37, 20), mm(3, 20), mm(0, 17), mm(0, 3)],
            "arcs":[corner(1, 37, 3), corner(3, 37, 17), corner(5, 3, 17), corner(7, 3, 3)],
            "closed":true
        }),
    );
    // The circle's two authored points lie on a diagonal, so no vertex marks its extremes.
    let centre = json!({"x_nm":10_000_000,"y_nm":5_000_000});
    apply(
        &mut session,
        ADD_DRAWING,
        json!({
            "layer":layer,
            "points":[{"x_nm":8_800_000,"y_nm":3_400_000},{"x_nm":11_200_000,"y_nm":6_600_000}],
            "arcs":[{"edge":0,"center":centre,"direction":"clockwise"},{"edge":1,"center":centre,"direction":"clockwise"}],
            "closed":true
        }),
    );
    let before = pcbcraft_engine::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
    let solid = BoardSolid::build(view(&session));
    assert_eq!(pcbcraft_engine::persistence::encode_documents(session.snapshot().unwrap()).unwrap(), before);
    if cfg!(all(target_arch = "wasm32", not(feature = "wasm-kernel"))) {
        assert_eq!(solid.unwrap_err().code(), ErrorCode::KernelUnavailable);
        return;
    }
    let solid = solid.unwrap();
    assert_eq!(solid.thickness, Thickness::SpecifiedFinishedNm(1_600_000));
    assert_box(&solid.body.bounding_box().unwrap(), [0, -20_000_000, -1_600_000], [40_000_000, 0, 0]);
    let mesh = substrate::tessellate(&solid.body, 1_000).unwrap();
    // Authored points: the cut-out centre, the square corner the fillet removes, and board
    // just inside that fillet.
    assert_eq!(vertical_hits(&mesh, [10_000_101, 5_000_203]), [false; 2]);
    assert_eq!(vertical_hits(&mesh, [500_000, 500_000]), [false; 2]);
    assert_eq!(vertical_hits(&mesh, [1_200_000, 1_200_000]), [true; 2]);
    // Rectangle less the four corner remainders and the circle, times the thickness. A 1 µm
    // chord over 31.4 mm of arc removes at most 5e16 nm³; a lost cut-out would be 2e19 nm³.
    let pi = std::f64::consts::PI;
    let expected = (40e6 * 20e6 - (4.0 - pi) * 3e6 * 3e6 - pi * 2e6 * 2e6) * 1.6e6;
    let volume = mesh_volume_nm3(&mesh);
    assert!((volume - expected).abs() < 1e17, "{volume} != {expected}");
    let text = String::from_utf8(write_step("Rounded board", &[solid.body]).unwrap()).unwrap();
    let radii = step_cylinder_radii_mm(&text);
    let corners = radii.iter().filter(|radius| (**radius - 3.0).abs() < 1e-9).count();
    let cutout = radii.iter().filter(|radius| (**radius - 2.0).abs() < 1e-9).count();
    assert_eq!((corners, radii.len() - corners), (4, cutout), "{radii:?}");
    assert!((1..=2).contains(&cutout), "{radii:?}");
    assert_eq!(step_plane_count(&text), 6);
}

/// An exact solid never falls back to chords: a curved cut-out that reaches across the board
/// edge, a curved outline left as open paths, and a closed curved outline beside an open
/// straight path are all refused, on every build.
#[test]
fn curved_outlines_that_cross_or_stay_open_are_refused() {
    let arcs = |x: i64, y: i64| [0, 1].map(|edge| json!({"edge":edge,"center":{"x_nm":x,"y_nm":y},"direction":"clockwise"}));
    let mut session = board(Some(1_600_000));
    add_rectangle(&mut session);
    let layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    apply(
        &mut session,
        ADD_DRAWING,
        json!({
            "layer":layer,
            "points":[{"x_nm":15_000_000,"y_nm":25_000_000},{"x_nm":25_000_000,"y_nm":25_000_000}],
            "arcs":arcs(20_000_000, 25_000_000),
            "closed":true
        }),
    );
    let error = BoardSolid::build(view(&session)).unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidParams);
    assert!(error.message().contains("cross or touch"), "{error}");

    let mut session = board(Some(1_600_000));
    let layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    draw(&mut session, &[[0, 0], [10_000_000, 0]], false);
    apply(
        &mut session,
        ADD_DRAWING,
        json!({"layer":layer,"points":[{"x_nm":0,"y_nm":0},{"x_nm":10_000_000,"y_nm":0}],"closed":false,
        "arcs":[{"edge":0,"center":{"x_nm":5_000_000,"y_nm":0},"direction":"clockwise"}]}),
    );
    let error = BoardSolid::build(view(&session)).unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidParams);
    assert!(error.message().contains("closed Board Outline drawings"), "{error}");

    // A valid closed outline with a round cut-out is still refused while an unrelated straight
    // Board Outline path stays open.
    let mut session = board(Some(1_600_000));
    add_rectangle(&mut session);
    let layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    apply(
        &mut session,
        ADD_DRAWING,
        json!({
            "layer":layer,
            "points":[{"x_nm":15_000_000,"y_nm":10_000_000},{"x_nm":25_000_000,"y_nm":10_000_000}],
            "arcs":arcs(20_000_000, 10_000_000),
            "closed":true
        }),
    );
    assert!(view(&session).exact_outline_material().is_ok());
    draw(&mut session, &[[35_000_000, 5_000_000], [45_000_000, 5_000_000]], false);
    let error = BoardSolid::build(view(&session)).unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidParams);
    assert!(error.message().contains("closed Board Outline drawings"), "{error}");
}

/// Curved artwork is not a substrate edge and does not change the straight substrate profile.
#[test]
fn curved_non_outline_artwork_does_not_block_substrate_display() {
    let mut session = board(Some(1_600_000));
    add_rectangle(&mut session);
    let (before, before_thickness) = display_board(view(&session), 50_000).unwrap();
    let layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Silkscreen).unwrap().id;
    apply(
        &mut session,
        ADD_DRAWING,
        json!({"layer":layer,"closed":false,"stroke_nm":250_000,
        "points":[{"x_nm":20_000_000,"y_nm":10_000_000},{"x_nm":25_000_000,"y_nm":15_000_000}],
        "arcs":[{"edge":0,"center":{"x_nm":20_000_000,"y_nm":15_000_000},"direction":"clockwise"}]}),
    );
    let (after, after_thickness) = display_board(view(&session), 50_000).unwrap();
    assert_eq!(after_thickness, before_thickness);
    assert_eq!(after.positions_nm, before.positions_nm);
    assert_eq!(after.triangles, before.triangles);
    if cfg!(not(all(target_arch = "wasm32", not(feature = "wasm-kernel")))) {
        assert_eq!(BoardSolid::build(view(&session)).unwrap().thickness, before_thickness);
    }
}

/// Open straight and arc drawings meet at the exact authored endpoints. Changing the
/// sweep must change the side on which the viewer shows board material.
#[test]
fn display_joins_arc_to_separate_line() {
    for (direction, upper) in [("clockwise", true), ("counterclockwise", false)] {
        let mut session = board(Some(1_600_000));
        let layer = view(&session).layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
        draw(&mut session, &[[0, 0], [10_000_000, 0]], false);
        apply(
            &mut session,
            ADD_DRAWING,
            json!({"layer":layer,"points":[{"x_nm":0,"y_nm":0},{"x_nm":10_000_000,"y_nm":0}],"closed":false,"arcs":[{"edge":0,"center":{"x_nm":5_000_000,"y_nm":0},"direction":direction}]}),
        );
        let (mesh, _) = display_board(view(&session), 500).unwrap();
        assert_eq!(vertical_hits(&mesh, [5_000_121, -3_000_203]), [upper; 2]);
        assert_eq!(vertical_hits(&mesh, [5_000_121, 3_000_203]), [!upper; 2]);
    }
}

/// Many small holes share the display budget without losing authored joins.
#[test]
fn display_keeps_all_cutouts_within_the_substrate_limit() {
    let mut session = board(None);
    add_rectangle(&mut session);
    let layer = view(&session).layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    for i in 0..42 {
        let x = 10_000_000 + (i % 7) * 6_000_000;
        let y = (i / 7) * 4_000_000;
        let arcs = [0, 1].map(|edge| json!({"edge":edge,"center":{"x_nm":x,"y_nm":y},"direction":"clockwise"}));
        apply(
            &mut session,
            ADD_DRAWING,
            json!({"layer":layer,"points":[{"x_nm":x-1_000_000,"y_nm":y},{"x_nm":x+1_000_000,"y_nm":y}],"arcs":arcs,"closed":true}),
        );
    }
    let paths = outline_paths(view(&session), Profile::Display).unwrap();
    assert_eq!(paths.len(), 43);
    assert!(paths.iter().map(|p| p.points.len()).sum::<usize>() <= substrate::MAX_OUTLINE_POINTS);
    let stock = display_outline(view(&session)).unwrap();
    assert_eq!(stock.contains([10_000_000, 0]).unwrap(), Some(false));
    assert_eq!(stock.contains([46_000_000, -20_000_000]).unwrap(), Some(false));
}

/// Quantization at a one-nanometer radius must not introduce zero-length edges.
#[test]
fn tiny_circle_has_distinct_neighbors_including_closure() {
    let mut session = board(None);
    let layer = view(&session).layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let arcs = [0, 1].map(|edge| json!({"edge":edge,"center":{"x_nm":0,"y_nm":0},"direction":"clockwise"}));
    apply(&mut session, ADD_DRAWING, json!({"layer":layer,"points":[{"x_nm":-1,"y_nm":0},{"x_nm":1,"y_nm":0}],"arcs":arcs,"closed":true}));
    let paths = outline_paths(view(&session), Profile::Display).unwrap();
    let points = &paths[0].points;
    assert!(points.len() >= 3);
    assert!(points.windows(2).all(|w| w[0] != w[1]));
    assert_ne!(points.first(), points.last());
}

/// At 500 nm the top chord of this circle cuts through a slot 200 nm inside the arc.
/// Both the surface artwork and the mesh must retain the narrow strip of material.
#[test]
fn refine_chords_that_cross_a_valid_cutout() {
    let mut session = board(None);
    let layer = view(&session).layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let arcs = [0, 1].map(|edge| json!({"edge":edge,"center":{"x_nm":0,"y_nm":0},"direction":"clockwise"}));
    apply(
        &mut session,
        ADD_DRAWING,
        json!({"layer":layer,"points":[{"x_nm":-4_400_000,"y_nm":0},{"x_nm":4_400_000,"y_nm":0}],"arcs":arcs,"closed":true}),
    );
    draw(&mut session, &[[-10_000, -4_399_800], [10_000, -4_399_800], [10_000, -4_000_000], [-10_000, -4_000_000]], true);
    let board = view(&session);
    let (coarse, _) = sample_paths(&board.profile_drawings().unwrap(), Profile::Display, 500.).unwrap();
    assert!(substrate::validate_outline_cutouts(&coarse, &[]).is_err());
    let stock = display_outline(board).unwrap();
    let (mesh, _) = display_board(board, 50_000).unwrap();
    for (y, inside) in [(4_399_900, true), (4_200_000, false)] {
        assert_eq!(stock.contains([101, y]).unwrap(), Some(inside));
        assert_eq!(frame_hits(&mesh, [101, y]), [inside; 2]);
    }
    // The exact solid has no chords to refine: it keeps the true circle around the slot.
    if !cfg!(all(target_arch = "wasm32", not(feature = "wasm-kernel"))) {
        let solid = BoardSolid::build(board).unwrap();
        assert_box(&solid.body.bounding_box().unwrap(), [-4_400_000, -4_400_000, -NOMINAL_THICKNESS_NM], [4_400_000, 4_400_000, 0]);
        let exact = substrate::tessellate(&solid.body, 1_000).unwrap();
        assert_eq!(frame_hits(&exact, [101, 4_200_000]), [false; 2]);
    }
}

/// The coarse polygon is valid but puts an entire opening outside the circular board.
/// Keep that opening empty and preserve a separate island on the other side of the rim.
#[test]
fn refine_chords_that_skip_a_cutout_without_crossing_it() {
    for direction in ["clockwise", "counterclockwise"] {
        let mut session = board(None);
        let layer = view(&session).layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
        let arcs = [0, 1].map(|edge| json!({"edge":edge,"center":{"x_nm":0,"y_nm":0},"direction":direction}));
        apply(
            &mut session,
            ADD_DRAWING,
            json!({"layer":layer,"points":[{"x_nm":-4_400_000,"y_nm":0},{"x_nm":4_400_000,"y_nm":0}],"arcs":arcs,"closed":true}),
        );
        draw(&mut session, &[[-10, -4_399_980], [10, -4_399_980], [10, -4_399_970], [-10, -4_399_970]], true);
        draw(&mut session, &[[-100, -4_401_000], [100, -4_401_000], [100, -4_400_100], [-100, -4_400_100]], true);
        let board = view(&session);
        let (coarse, displaced) = sample_paths(&board.profile_drawings().unwrap(), Profile::Display, 500.).unwrap();
        assert!(displaced);
        substrate::validate_outline_cutouts(&coarse, &[]).unwrap();
        let stock = display_outline(board).unwrap();
        let (mesh, _) = display_board(board, 50_000).unwrap();
        for (y, inside) in [(4_399_975, false), (4_399_950, true), (4_400_500, true)] {
            assert_eq!(stock.contains([1, y]).unwrap(), Some(inside));
            assert_eq!(frame_hits(&mesh, [1, y]), [inside; 2]);
        }
    }
}

/// A 50 × 30 mm board built through shared commands with two 1 mm via drills whose centres are
/// 20 mm apart along X.
fn two_hole_fixture() -> Session {
    let mut session = board(Some(1_800_000));
    draw(&mut session, &[[0, 0], [50_000_000, 0], [50_000_000, 30_000_000], [0, 30_000_000]], true);
    for x_nm in [15_000_000, 35_000_000] {
        apply(&mut session, "pcb.add_via", json!({"at":{"x_nm":x_nm,"y_nm":10_000_000},"via_diameter_nm":1_600_000,"via_drill_nm":1_000_000}));
    }
    session
}

/// A closed axis-aligned box body from its least to its greatest corner, in board/1 nanometres.
fn box_body(min: [i64; 3], max: [i64; 3]) -> substrate::BoardMesh {
    let corner = |i: usize| [0, 1, 2].map(|axis| if (i >> axis) & 1 == 1 { max[axis] } else { min[axis] });
    let positions_nm = (0..8).map(corner).collect();
    let faces = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
    let triangles = faces.iter().flat_map(|[a, b, c, d]| [[*a, *b, *c], [*a, *c, *d]]).collect();
    substrate::BoardMesh { positions_nm, triangles }
}

/// A 4 × 4 × 2 mm part body standing on the finished top surface between the two holes.
fn part_on_top() -> substrate::BoardMesh {
    box_body([23_000_000, -12_000_000, 0], [27_000_000, -8_000_000, 2_000_000])
}

/// The two hole centres measure 20.000000 mm apart, exactly, and a Z section at
/// half the board thickness cuts the board and no part body. Neither changes the project.
#[test]
fn hole_centres_measure_exactly_and_a_half_thickness_z_section_cuts_only_the_board() {
    let session = two_hole_fixture();
    let revision = session.revision();
    let before = pcbcraft_engine::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
    let board = view(&session);
    let (mesh, thickness) = display_board(board, 10_000).unwrap();
    let mut holes = round_drills(board);
    holes.sort_by_key(|hole| hole.center);
    assert_eq!(holes.len(), 2);
    let centers = holes
        .iter()
        .map(|hole| {
            let [x, y] = hole.center.0;
            [x, y, 0]
        })
        .collect::<Vec<_>>();
    assert_eq!(centers, [[15_000_000, -10_000_000, 0], [35_000_000, -10_000_000, 0]]);
    let distance = measure::Distance::between(centers[0], centers[1]);
    assert_eq!(distance.nm(), 20_000_000.0);
    assert_eq!(distance.mm_label(), "20.000000 mm");

    let thickness = thickness.nm();
    assert_eq!(thickness, 1_800_000);
    let plane = section::Plane::new(section::Axis::Z, -thickness / 2, 0.0, section::Keep::Negative).unwrap();
    let segments = section::segments(&mesh, &plane);
    assert!(section::segments(&part_on_top(), &plane).is_empty());
    let bottom = box_body([23_000_000, -12_000_000, -thickness - 2_000_000], [27_000_000, -8_000_000, -thickness]);
    assert!(section::segments(&bottom, &plane).is_empty());
    assert!(!segments.is_empty());
    assert!(segments.iter().flatten().all(|point| (point[2] + thickness as f64 / 2.0).abs() < 1e-6), "every cut edge lies in the plane");
    let reach = |axis: usize, pick: fn(f64, f64) -> f64, start: f64| segments.iter().flatten().map(|point| point[axis]).fold(start, pick);
    assert_eq!((reach(0, f64::min, f64::INFINITY), reach(0, f64::max, f64::NEG_INFINITY)), (0.0, 50_000_000.0), "the cut spans the board");

    assert_eq!(session.revision(), revision);
    assert_eq!(pcbcraft_engine::persistence::encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// A path through three points reports each leg and the total.
#[test]
fn measure_path_three_points() {
    let mm = |x: i64, y: i64| [x * 1_000_000, y * 1_000_000, 0];
    let path = measure::Path::through(&[mm(0, 0), mm(3, 4), mm(3, 10)]);
    assert_eq!(path.legs.iter().map(measure::Distance::mm_label).collect::<Vec<_>>(), ["5.000000 mm", "6.000000 mm"]);
    assert_eq!(path.total_mm_label(), "11.000000 mm");
    assert_eq!(measure::Path::through(&[mm(1, 1)]).total_nm(), 0.0);
}

#[test]
fn tilted_coplanar_face_has_no_cut_and_belongs_to_both_sides() {
    use section::{Axis, Keep, Plane};
    let mesh = substrate::BoardMesh { positions_nm: vec![[0; 3], [1_048_576, 0, 0], [0, 1_048_576, 1_048_576]], triangles: vec![[0, 1, 2]] };
    for keep in [Keep::Positive, Keep::Negative] {
        let plane = Plane::new(Axis::Z, 0, 45.0, keep).unwrap();
        assert!(section::segments(&mesh, &plane).is_empty());
        assert!(plane.keeps([0., 1_048_576., 1_048_576.]));
        assert_eq!(plane.keeps([0., 1_048_576., 1_048_577.]), keep == Keep::Positive);
        assert_eq!(plane.keeps([0., 1_048_576., 1_048_575.]), keep == Keep::Negative);
    }
}

#[test]
fn section_x_offset() {
    let session = two_hole_fixture();
    let (mesh, _) = display_board(view(&session), 10_000).unwrap();
    let plane = |x| section::Plane::new(section::Axis::X, x, 0.0, section::Keep::Positive).unwrap();
    assert!(!section::segments(&mesh, &plane(25_000_000)).is_empty());
    assert!(!section::segments(&part_on_top(), &plane(25_000_000)).is_empty());
    assert!(section::segments(&part_on_top(), &plane(40_000_000)).is_empty());
}

/// A tilt beyond ±89° or not a number is refused; the limits themselves and the sides are kept.
#[test]
fn section_tilt_refused_out_of_range() {
    use section::{Axis, Keep, Plane};
    for tilt in [-89.5, 90.0, f64::NAN, f64::INFINITY] {
        assert_eq!(Plane::new(Axis::X, 0, tilt, Keep::Positive).unwrap_err().code(), ErrorCode::InvalidParams);
    }
    for tilt in [-89.0, 0.0, 89.0] {
        assert!(Plane::new(Axis::Y, 0, tilt, Keep::Positive).is_ok(), "{tilt}");
    }
    let tilted = Plane::new(Axis::Z, 0, 45.0, Keep::Positive).unwrap();
    let normal = tilted.normal();
    assert!((normal[1] + 0.5f64.sqrt()).abs() < 1e-12 && (normal[2] - 0.5f64.sqrt()).abs() < 1e-12, "{normal:?}");
    assert!(tilted.keeps([0.0, 0.0, 1.0]) && !tilted.keeps([0.0, 0.0, -1.0]));
    let negative = Plane::new(Axis::Z, 0, 0.0, Keep::Negative).unwrap();
    assert!(negative.keeps([0.0, 0.0, -1.0]) && negative.keeps([0.0, 0.0, 0.0]) && !negative.keeps([0.0, 0.0, 1.0]));
}

/// Only vias through the whole board drill it; a blind one leaves the solid closed.
#[test]
fn a_blind_via_does_not_drill_through_the_board() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers":4}));
    let project = session.project().unwrap();
    let stack: Vec<_> = project.board_setup().unwrap().copper_stack().map(|copper| copper.layer).collect();
    apply(&mut session, "pcb.add_via", json!({"at":{"x_nm":0,"y_nm":0}}));
    apply(&mut session, "pcb.add_via", json!({"at":{"x_nm":5_000_000,"y_nm":0},"span":{"start":stack[0],"end":stack[1]}}));
    let board = session.project().unwrap().boards().next().unwrap();
    assert_eq!(board.vias().len(), 2);
    assert_eq!(round_drills(board).iter().map(|drill| drill.center).collect::<Vec<_>>(), [board1_point(Point { x_nm: 0, y_nm: 0 })]);
}

/// A four-layer board with a blind via from the top to the first inner layer at x = 10 mm and a
/// buried via between the inner layers at x = 20 mm.
fn stacked_vias() -> (Session, Vec<uuid::Uuid>) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers":4}));
    add_rectangle(&mut session);
    let stack: Vec<_> = view(&session).setup().unwrap().copper_stack().map(|copper| copper.layer).collect();
    for (x_nm, [start, end]) in [(10_000_000, [0, 1]), (20_000_000, [1, 2])] {
        apply(&mut session, "pcb.add_via", json!({"at":{"x_nm":x_nm,"y_nm":10_000_000},"span":{"start":stack[start],"end":stack[end]}}));
    }
    (session, stack)
}

/// Inner layers lie at the middle of their copper by the stackup's thicknesses, scaled so that the
/// outer layers lie on the faces, and evenly spaced while a thickness is unknown.
#[test]
fn copper_depths_follow_the_stackup() {
    let (mut session, stack) = stacked_vias();
    let mut setup = session.inspect()["project"]["board"]["setup"].clone();
    let strata = setup["stackup"]["strata"].as_array_mut().unwrap();
    assert_eq!(strata.len(), 7);
    for (stratum, nm) in strata.iter_mut().zip([35_000, 100_000, 35_000, 1_000_000, 35_000, 100_000, 35_000]) {
        stratum["thickness_nm"] = json!(nm);
    }
    apply(&mut session, SET_BOARD_SETUP, json!({"setup":setup.clone()}));
    let depths = copper_depths_nm(view(&session), 1_305_000);
    assert_eq!(depths, vec![(stack[0], 0), (stack[1], 135_000), (stack[2], 1_170_000), (stack[3], 1_305_000)]);
    setup["stackup"]["strata"][3].as_object_mut().unwrap().remove("thickness_nm");
    apply(&mut session, SET_BOARD_SETUP, json!({"setup":setup}));
    let depths = copper_depths_nm(view(&session), 1_500_000);
    assert_eq!(depths, vec![(stack[0], 0), (stack[1], 500_000), (stack[2], 1_000_000), (stack[3], 1_500_000)]);
}

/// A blind via's hole opens on the top face and stops at its inner layer; a buried via's hole is
/// closed inside the board. Both are in the exported solid and the 3D view's mesh.
#[test]
fn blind_and_buried_via_holes_stop_at_their_layers() {
    let (session, stack) = stacked_vias();
    let board = view(&session);
    let thickness = BoardSolid::build(board).map(|solid| solid.thickness.nm());
    if cfg!(all(target_arch = "wasm32", not(feature = "wasm-kernel"))) {
        assert_eq!(thickness.unwrap_err().code(), ErrorCode::KernelUnavailable);
        return;
    }
    let thickness = thickness.unwrap();
    let depths = copper_depths_nm(board, thickness);
    let holes = depth_drills(board, thickness);
    let depth = |index: usize| depths.iter().find(|(layer, _)| *layer == stack[index]).unwrap().1;
    // Via IDs are random, so the holes come in no fixed order.
    let mut spans: Vec<_> = holes.iter().map(|hole| (hole.top_nm, hole.bottom_nm)).collect();
    spans.sort_unstable();
    assert_eq!(spans, [(0, depth(1)), (depth(1), depth(2))]);
    let (mesh, _) = display_board(board, 5_000).unwrap();
    let [blind, buried] = [10_000_000, 20_000_000].map(|x| board1_xy(Point { x_nm: x, y_nm: 10_000_000 }));
    assert_eq!(surface_hits(&mesh, blind, thickness), [true, false], "the blind hole opens the top face only");
    assert_eq!(surface_hits(&mesh, buried, thickness), [true, true], "the buried hole opens no face");
    for z in [-depth(1), -depth(2)] {
        assert!(mesh.positions_nm.iter().any(|point| point[2] == z), "a hole ends at {z}");
    }
    let step = write_step("Stacked vias", &[BoardSolid::build(board).unwrap().body]).unwrap();
    assert!(String::from_utf8(step).unwrap().contains("CYLINDRICAL_SURFACE"));
}
