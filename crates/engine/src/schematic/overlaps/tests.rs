use super::*;
use crate::{PLACE_SYMBOL, SessionScope};
use std::sync::Arc;

/// The fuse's own drawing is a 6.35 by 1.651 mm body; its leads are integrated pin graphics
/// from ±3.175 mm to its pins at ±5.08 mm, so they never count as body.
const FUSE_HALF_WIDTH_NM: i64 = 3_175_000;
const FUSE_HALF_HEIGHT_NM: i64 = 825_500;

/// Open a project and place fuses through the ordinary command, each at `(x, y)` with a
/// counterclockwise rotation in degrees.
fn fuses(placements: &[(i64, i64, u32)]) -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    for &(x_nm, y_nm, rotation) in placements {
        s.apply(PLACE_SYMBOL, &json!({"definition":"fuse","x_nm":x_nm,"y_nm":y_nm,"rotation":rotation,"expected_revision":s.revision()})).unwrap();
    }
    s
}

/// The body follows the drawing only, turns with the symbol and is placed at its position;
/// a unit with no drawing strokes has no body.
#[test]
fn drawing_extent_excludes_pin_leads_and_follows_rotation() {
    let s = fuses(&[(0, 0, 0), (25_400_000, 0, 90)]);
    let project = s.snapshot().unwrap();
    let [normal, turned] = [&project.symbols()[0], &project.symbols()[1]];
    let body = Extent {
        min: Point { x_nm: -FUSE_HALF_WIDTH_NM, y_nm: -FUSE_HALF_HEIGHT_NM },
        max: Point { x_nm: FUSE_HALF_WIDTH_NM, y_nm: FUSE_HALF_HEIGHT_NM },
    };
    assert_eq!(symbol_extent(normal), Some(body));
    let turned_body = Extent {
        min: Point { x_nm: 25_400_000 - FUSE_HALF_HEIGHT_NM, y_nm: -FUSE_HALF_WIDTH_NM },
        max: Point { x_nm: 25_400_000 + FUSE_HALF_HEIGHT_NM, y_nm: FUSE_HALF_WIDTH_NM },
    };
    assert_eq!(symbol_extent(turned), Some(turned_body));
    assert!(normal.unit_definition().pins().iter().all(|pin| pin.offset.x_nm.abs() > FUSE_HALF_WIDTH_NM));
    let mut pins_only = normal.unit_definition().clone();
    pins_only.drawing.clear();
    assert_eq!(drawing_extent(&pins_only, 0, false), None);
    let mut dot = pins_only;
    dot.drawing = vec![Shape::Line(Point { x_nm: 0, y_nm: 0 }, Point { x_nm: GRID_NM, y_nm: 0 })];
    let thin = drawing_extent(&dot, 1, true).unwrap();
    assert_eq!((thin.max.x_nm - thin.min.x_nm, thin.max.y_nm - thin.min.y_nm), (MIN_EXTENT_NM, GRID_NM));
}

/// Two bodies sharing area form one group naming both symbols and their displayed references.
#[test]
fn overlapping_bodies_form_one_group() {
    let s = fuses(&[(0, 0, 0), (2_540_000, 0, 0), (50_800_000, 0, 0)]);
    let project = s.snapshot().unwrap();
    let report = project.check_symbol_overlaps(s.revision());
    assert_eq!((report.total_groups, report.total_symbols), (1, 2));
    assert_eq!(report.sheets.len(), 1);
    assert_eq!(report.sheets[0].sheet, project.sheet_target());
    let group = &report.sheets[0].groups[0];
    let expected: Vec<_> = project.symbols()[..2]
        .iter()
        .map(|symbol| Member { symbol: symbol.id(), reference: symbol.display_reference(&project.reference(symbol)) })
        .collect();
    assert_eq!(group.symbols, expected);
    assert_eq!(group.bounds.min, Point { x_nm: -FUSE_HALF_WIDTH_NM, y_nm: -FUSE_HALF_HEIGHT_NM });
    assert_eq!(group.bounds.max, Point { x_nm: 2_540_000 + FUSE_HALF_WIDTH_NM, y_nm: FUSE_HALF_HEIGHT_NM });
}

/// Bodies that only touch at an edge, or whose pin leads overlap while the bodies stay apart,
/// are not reported; neither is a sheet of well-separated symbols.
#[test]
fn touching_bodies_and_overlapping_pin_leads_are_not_reported() {
    // The second body starts exactly where the first ends.
    let touching = fuses(&[(0, 0, 0), (2 * FUSE_HALF_WIDTH_NM, 0, 0)]);
    assert_eq!(touching.snapshot().unwrap().check_symbol_overlaps(0).total_groups, 0);
    // Leads share 3.81..5.08 mm, the bodies are 2.54 mm apart.
    let leads = fuses(&[(0, 0, 0), (8_890_000, 0, 0)]);
    let project = leads.snapshot().unwrap();
    let pins: Vec<_> = project.symbols().iter().flat_map(|symbol| symbol.pins()).collect();
    assert!(pins[2].x_nm < pins[1].x_nm, "the fixture's pin leads must overlap");
    let report = project.check_symbol_overlaps(leads.revision());
    assert_eq!((report.total_groups, report.sheets.len()), (0, 0));
    let apart = fuses(&[(0, 0, 0), (25_400_000, 0, 0), (0, 25_400_000, 90)]);
    assert!(apart.snapshot().unwrap().check_symbol_overlaps(0).sheets.is_empty());
}

/// Rotation decides the result: a fuse below another clears it lying flat but reaches into it
/// when turned upright.
#[test]
fn rotation_is_honoured() {
    let flat = fuses(&[(0, 0, 0), (0, 2_540_000, 0)]);
    assert_eq!(flat.snapshot().unwrap().check_symbol_overlaps(0).total_groups, 0);
    let upright = fuses(&[(0, 0, 0), (0, 2_540_000, 90)]);
    assert_eq!(upright.snapshot().unwrap().check_symbol_overlaps(0).total_groups, 1);
}

/// Witness grouping joins a chain into one group and keeps separate stacks apart; a probe
/// that only touches indexed bodies does not overlap them.
#[test]
fn index_groups_chains_and_separate_stacks() {
    let square = |x: i64, y: i64, size: i64| Extent { min: Point { x_nm: x, y_nm: y }, max: Point { x_nm: x + size, y_nm: y + size } };
    let far = 1_000 * GRID_NM;
    // A strip below every other body, too large for the cell index, reaching only body 5.
    let huge = Extent { min: Point { x_nm: -300 * CELL_NM, y_nm: -far }, max: Point { x_nm: 300 * CELL_NM, y_nm: -far / 2 + 5 } };
    assert_eq!(cells(huge), None);
    let index = Index::new(vec![
        square(0, 0, 10),
        square(5, 5, 10),
        square(12, 12, 10),
        square(far, far, 10),
        square(far + 1, far + 1, 10),
        square(-far / 2, -far / 2, 10),
        huge,
    ]);
    assert_eq!(index.groups().to_vec(), vec![vec![0, 1, 2], vec![3, 4], vec![5, 6]]);
    assert_eq!(index.overlapping().to_vec(), vec![0, 1, 2, 3, 4, 5, 6]);
    assert!(!index.overlaps_any(square(22, 0, 10)));
    assert!(index.overlaps_any(square(21, 21, 10)));
}

/// The command returns the same report to an editing and a read-only session without
/// changing the revision or snapshot.
#[test]
fn check_command_reports_through_both_session_scopes() {
    let mut s = fuses(&[(0, 0, 0), (2_540_000, 0, 0)]);
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let report = s.execute(CHECK, &json!({})).unwrap();
    assert_eq!(report["revision"], revision);
    assert_eq!(report["overlap_check"]["total_groups"], 1);
    assert_eq!(report["overlap_check"]["sheets"][0]["groups"][0]["symbols"][1]["symbol"], json!(before.symbols()[1].id()));
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(before.clone());
    let mut control = Session::default();
    control.open_snapshot(before);
    assert_eq!(reader.execute(CHECK, &json!({})).unwrap(), control.execute(CHECK, &json!({})).unwrap());
    assert!(reader.execute(CHECK, &json!({"extra":true})).is_err());
}

/// Bodies joined only through a later pair still form one group: every overlapping pair is
/// joined, not only each body's first witness.
#[test]
fn groups_join_every_overlapping_pair() {
    let strip = |left: i64, right: i64| Extent { min: Point { x_nm: left, y_nm: 0 }, max: Point { x_nm: right, y_nm: 100_000 } };
    let index = Index::new(vec![strip(0, 100_000), strip(180_000, 280_000), strip(50_000, 150_000), strip(130_000, 230_000)]);
    assert_eq!(index.groups(), &[vec![0, 1, 2, 3]]);
    assert_eq!(index.overlapping(), &[0, 1, 2, 3]);
}

/// A dense stack of identical bodies, such as one symbol placed many times at one spot, forms
/// one group of every copy without testing any pair: copies join their first twin directly.
#[test]
fn identical_stack_groups_every_copy_without_pair_tests() {
    let body = Extent {
        min: Point { x_nm: -FUSE_HALF_WIDTH_NM, y_nm: -FUSE_HALF_HEIGHT_NM },
        max: Point { x_nm: FUSE_HALF_WIDTH_NM, y_nm: FUSE_HALF_HEIGHT_NM },
    };
    take_pair_tests();
    let started = std::time::Instant::now();
    let index = Index::new(vec![body; 4_096]);
    let elapsed = started.elapsed();
    assert_eq!(take_pair_tests(), 0);
    assert_eq!(index.groups().len(), 1);
    assert_eq!(index.groups()[0], (0..4_096).collect::<Vec<_>>());
    assert_eq!(index.overlapping().len(), 4_096);
    // A sample for the change description, not an assertion: wall time depends on the machine.
    eprintln!("identical 4096-body index build: {elapsed:?}");
    // Copies of a body without area overlap nothing, matching the pairwise rule.
    let line = Extent { min: Point { x_nm: 0, y_nm: 0 }, max: Point { x_nm: 10, y_nm: 0 } };
    let index = Index::new(vec![line; 3]);
    assert!(index.groups().is_empty() && index.overlapping().is_empty());
}

/// Bodies that each span several cells are tested once per pair, in the first cell they share,
/// and a pair already joined through a chain is not tested again.
#[test]
fn multi_cell_pairs_are_tested_once() {
    let wide = |x: i64| Extent { min: Point { x_nm: x, y_nm: 0 }, max: Point { x_nm: x + 3 * CELL_NM, y_nm: 2 * CELL_NM } };
    take_pair_tests();
    let index = Index::new(vec![wide(0), wide(1)]);
    // The two share eight cells but are tested once.
    assert_eq!(take_pair_tests(), 1);
    assert_eq!(index.groups(), &[vec![0, 1]]);
    // A chain A-B-C in which A and C do not overlap still forms one group.
    let strip = |left: i64, right: i64| Extent { min: Point { x_nm: left, y_nm: 0 }, max: Point { x_nm: right, y_nm: 100 } };
    let index = Index::new(vec![strip(0, 100), strip(90, 190), strip(180, 280)]);
    assert_eq!(index.groups(), &[vec![0, 1, 2]]);
}

/// A stack offset by one nanometer per body still forms one group. Each pair is tested at most
/// once, and pairs already in one group are skipped, so only the first body's pairs are tested.
#[test]
fn offset_stack_skips_pairs_already_grouped() {
    let n = 1_024;
    let body = |i: i64| Extent { min: Point { x_nm: i, y_nm: 0 }, max: Point { x_nm: i + FUSE_HALF_WIDTH_NM, y_nm: FUSE_HALF_HEIGHT_NM } };
    take_pair_tests();
    let started = std::time::Instant::now();
    let index = Index::new((0..n).map(body).collect());
    let elapsed = started.elapsed();
    let tests = take_pair_tests();
    assert_eq!(index.groups().len(), 1);
    assert_eq!(index.overlapping().len(), n as usize);
    assert!(tests < n as usize, "{tests} pair tests for {n} bodies");
    eprintln!("offset {n}-body index build: {elapsed:?}, {tests} pair tests");
}

/// A dense stack of distinct bodies, fuses placed on a 10 µm grid, forms one group of every
/// body with a bounded number of pair tests: each cell keeps its bodies grouped, so a body
/// skips the group it already joined instead of testing each earlier member.
#[test]
fn distinct_dense_stack_groups_with_linear_pair_tests() {
    let n = 4_096;
    let body = |i: i64| {
        let (x, y) = ((i % 64) * 10_000, (i / 64) * 10_000);
        Extent {
            min: Point { x_nm: x - FUSE_HALF_WIDTH_NM, y_nm: y - FUSE_HALF_HEIGHT_NM },
            max: Point { x_nm: x + FUSE_HALF_WIDTH_NM, y_nm: y + FUSE_HALF_HEIGHT_NM },
        }
    };
    take_pair_tests();
    let started = std::time::Instant::now();
    let index = Index::new((0..n).map(body).collect());
    let elapsed = started.elapsed();
    let tests = take_pair_tests();
    assert_eq!(index.groups().len(), 1);
    assert_eq!(index.groups()[0].len(), n as usize);
    assert!(tests <= 4 * n as usize, "{tests} pair tests for {n} bodies");
    eprintln!("distinct 10 µm grid {n}-body index build: {elapsed:?}, {tests} pair tests");
}

/// Separate stacks that share a cell stay separate, and a body bridging them joins both.
#[test]
fn bridging_body_joins_separate_stacks_in_one_cell() {
    let square = |x: i64, size: i64| Extent { min: Point { x_nm: x, y_nm: 0 }, max: Point { x_nm: x + size, y_nm: size } };
    let index = Index::new(vec![square(0, 100), square(10, 100), square(1_000, 100), square(1_010, 100)]);
    assert_eq!(index.groups(), &[vec![0, 1], vec![2, 3]]);
    let index = Index::new(vec![square(0, 100), square(10, 100), square(1_000, 100), square(1_010, 100), square(50, 1_000)]);
    assert_eq!(index.groups(), &[vec![0, 1, 2, 3, 4]]);
    assert!(index.overlaps_any(square(1_050, 10)));
}

/// Lettering drawn as a graphic counts by its anchor only, like plain drawing text.
#[test]
fn graphic_text_counts_by_its_anchor() {
    let s = fuses(&[(0, 0, 0)]);
    let project = s.snapshot().unwrap();
    let unit = project.symbols()[0].unit_definition().clone();
    let before = drawing_extent(&unit, 0, false).unwrap();
    let mut lettered = unit;
    lettered.drawing.push(Shape::Graphic(crate::library_graphics::Graphic {
        geometry: crate::library_graphics::Geometry::Text {
            at: Point { x_nm: 0, y_nm: 0 },
            text: "A very long label that would reach far beyond the body".into(),
            height_nm: 2_540_000,
            rotation: 0,
            align: crate::schematic::TextAlign::Start,
        },
        stroke_nm: 0,
        fill: Default::default(),
    }));
    assert_eq!(drawing_extent(&lettered, 0, false), Some(before));
}
