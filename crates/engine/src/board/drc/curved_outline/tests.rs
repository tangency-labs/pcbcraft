use super::*;
use crate::board::{arc::Direction, geometry::ray_in_arc};
use uuid::Uuid;

fn p(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// A closed contour from its edges, with the bounds and curved flag DRC caches for it.
fn contour(edges: Vec<ContourEdge>) -> OutlineContour {
    let bounds = edges.iter().fold([i64::MAX, i64::MAX, i64::MIN, i64::MIN], |b, edge| {
        let e = edge.bounds();
        [b[0].min(e[0]), b[1].min(e[1]), b[2].max(e[2]), b[3].max(e[3])]
    });
    let curved = edges.iter().any(|edge| matches!(edge, ContourEdge::Arc(_)));
    OutlineContour { edges, bounds, curved }
}

/// A circle of `radius` about `center` as two clockwise half arcs, as a two-vertex drawing gives.
fn circle(center: Point, radius: i64) -> OutlineContour {
    let (left, right) = (p(center.x_nm - radius, center.y_nm), p(center.x_nm + radius, center.y_nm));
    let half = |start, end| ContourEdge::Arc(ArcEdge { center, start, end, direction: Direction::Clockwise });
    contour(vec![half(left, right), half(right, left)])
}

/// An axis-aligned straight square contour of side `side` from `(x, y)`.
fn square(x: i64, y: i64, side: i64) -> OutlineContour {
    OutlineContour::straight(&[p(x, y), p(x + side, y), p(x + side, y + side), p(x, y + side)])
}

/// The flattened board with its sub-micron guard removed, as fill removes it with the clearance.
fn guarded(stock: &FlatMaterial) -> Regions {
    stock.board.offset_line_arc(-stock.guard_nm).unwrap()
}

/// An outline of disjoint closed contours, each its own boundary-meeting component.
fn outline(polygons: Vec<OutlineContour>) -> Outline {
    let count = polygons.len();
    Outline {
        drawn: true,
        drawings: vec![Uuid::nil(); count],
        component: (0..count).collect(),
        component_count: count,
        polygons,
        ..Outline::default()
    }
}

/// Every chord end lies on the arc's sweep, within rounding of its circle and in sweep order,
/// and no chord, including the first and last, strays more than the stated error from the arc.
#[test]
fn arc_chords_stay_on_the_arc_and_within_the_stated_error() {
    let center = p(1_000_000, -2_000_000);
    for radius in [40_000, 1_000_000, 3_000_000, 15_000_000, 400_000_000] {
        // A three-quarter turn clockwise and a quarter turn counterclockwise.
        for direction in [Direction::Clockwise, Direction::Counterclockwise] {
            let arc = ArcEdge { center, start: p(center.x_nm + radius, center.y_nm), end: p(center.x_nm, center.y_nm - radius), direction };
            let chords = arc_chords(arc, OUTLINE_CHORD_ERROR_NM, 1).unwrap();
            assert!(!chords.is_empty(), "radius {radius}");
            let offset = |point: Point| ((point.x_nm - center.x_nm) as f64, (point.y_nm - center.y_nm) as f64);
            for &point in &chords {
                let (dx, dy) = offset(point);
                assert!((dx.hypot(dy) - radius as f64).abs() <= 1.0, "{point:?} is off the circle of radius {radius}");
                assert!(ray_in_arc(arc, dx, dy), "{point:?} is off the sweep");
            }
            let ends: Vec<_> = std::iter::once(arc.start).chain(chords.iter().copied()).chain(std::iter::once(arc.end)).collect();
            for pair in ends.windows(2) {
                let ((ax, ay), (bx, by)) = (offset(pair[0]), offset(pair[1]));
                let turn = ax * by - ay * bx;
                assert!(if direction == Direction::Clockwise { turn > 0. } else { turn < 0. }, "chords out of sweep order");
                let sagitta = radius as f64 - ((ax + bx) / 2.).hypot((ay + by) / 2.);
                assert!((-1.0..=OUTLINE_CHORD_ERROR_NM as f64).contains(&sagitta), "chord {pair:?} is {sagitta} nm from the arc");
            }
        }
    }
}

/// A bent return crosses both the initial chord and the first refinement. Only the
/// final simple contour is charged, and an insufficient budget is left untouched.
#[test]
fn crossing_chords_are_refined_within_the_remaining_budget() {
    let (a, b, c, d) = (p(-100_000, 0), p(100_000, 0), p(30_000, 100), p(-50_000, -350));
    let arc = ArcEdge { center: p(0, 10_000_000), start: a, end: b, direction: Direction::Clockwise };
    let cutout = contour(vec![ContourEdge::Arc(arc), ContourEdge::Line(b, c), ContourEdge::Line(c, d), ContourEdge::Line(d, a)]);
    let mut budget = 6;
    assert!(flatten(&cutout, &mut budget, OUTLINE_CHORD_ERROR_NM).is_err());
    assert_eq!(budget, 6);
    budget = 7;
    let points = flatten(&cutout, &mut budget, OUTLINE_CHORD_ERROR_NM).unwrap();
    assert_eq!(points.len(), 7);
    assert_eq!(budget, 0);
}

/// A contour that needs more points than remain in the budget is refused and spends nothing;
/// otherwise its points are taken from the budget, and the refusal names the active tolerance.
#[test]
fn flattening_takes_points_from_the_budget_and_refuses_past_it() {
    let cut_out = circle(p(0, 0), 1_000_000);
    let mut budget = 10;
    let error = flatten(&cut_out, &mut budget, OUTLINE_CHORD_ERROR_NM).unwrap_err();
    assert!(error.contains(&MAX_OUTLINE_POINTS.to_string()), "{error}");
    assert!(error.contains("within 1 µm"), "{error}");
    assert_eq!(budget, 10);

    let submicron = flatten(&cut_out, &mut budget, 498).unwrap_err();
    assert!(submicron.contains(&MAX_OUTLINE_POINTS.to_string()), "{submicron}");
    assert!(submicron.contains("within 498 nm"), "{submicron}");
    assert!(!submicron.contains("1 µm"), "{submicron}");
    assert_eq!(budget, 10);

    // Two 500 mm circles fit in 4,096 points at 1 µm (~3,144 points) but exceed the budget at
    // the 498 nm tolerance used for sub-micron edge clearances (~4,460 points).
    let huge = outline(vec![circle(p(0, 0), 500_000_000), circle(p(2_000_000_000, 0), 500_000_000)]);
    let error = huge.flattened_material(0).err().expect("must exceed budget at 498 nm");
    assert!(error.contains(&MAX_OUTLINE_POINTS.to_string()), "{error}");
    assert!(error.contains("within 498 nm"), "{error}");
    assert!(!error.contains("1 µm"), "{error}");

    let mut budget = MAX_OUTLINE_POINTS;
    let points = flatten(&cut_out, &mut budget, OUTLINE_CHORD_ERROR_NM).unwrap();
    // Each half of a 1 mm circle needs 36 chords to stay within 1 µm.
    assert_eq!(points.len(), 72);
    assert_eq!(budget, MAX_OUTLINE_POINTS - points.len());
}

/// Straight outlines keep exactly the material of the strict resolver, with no chord error.
#[test]
fn straight_outlines_keep_their_exact_material() {
    let squares = outline(vec![square(0, 0, 20_000_000), square(5_000_000, 5_000_000, 5_000_000)]);
    let flat = squares.flattened_material(0).unwrap();
    assert_eq!(flat.chord_error_nm, 0);
    assert_eq!(flat.guard_nm, 0);
    assert_eq!(flat.board, squares.closed_material().unwrap().0);
}

/// A circle inside the board is a void. Farther than the chord error from the circle, board
/// material is exactly where the true circle puts it.
#[test]
fn a_circular_cut_out_is_a_flattened_void_of_the_board() {
    let center = p(10_000_000, 10_000_000);
    let material = outline(vec![square(0, 0, 20_000_000), circle(center, 2_000_000)]).flattened_material(1_000).unwrap();
    assert_eq!(material.chord_error_nm, OUTLINE_CHORD_ERROR_NM);
    assert_eq!(material.guard_nm, 0);
    let beside = |dx: i64, dy: i64| [center.x_nm + dx, center.y_nm + dy];
    assert_eq!(material.board.contains(beside(0, 0)).unwrap(), Some(false));
    // On the diagonal, midway between chord ends: the most a chord can cut off the circle.
    let diagonal = |distance: i64| (distance as f64 / std::f64::consts::SQRT_2).round() as i64;
    let inside = diagonal(2_000_000 - OUTLINE_CHORD_ERROR_NM - 10);
    let outside = diagonal(2_000_000 + 10);
    assert_eq!(material.board.contains(beside(inside, -inside)).unwrap(), Some(false));
    assert_eq!(material.board.contains(beside(outside, -outside)).unwrap(), Some(true));
    assert_eq!(material.board.contains([1_000_000, 1_000_000]).unwrap(), Some(true));
}

/// A straight contour inside a curved cut-out is board again, nested by the true arcs.
#[test]
fn a_contour_inside_a_curved_cut_out_is_board_again() {
    let material = outline(vec![square(0, 0, 40_000_000), circle(p(20_000_000, 20_000_000), 10_000_000), square(18_000_000, 18_000_000, 4_000_000)])
        .flattened_material(1_000)
        .unwrap();
    assert_eq!(material.board.contains([20_000_000, 20_000_000]).unwrap(), Some(true));
    assert_eq!(material.board.contains([20_000_000, 15_000_000]).unwrap(), Some(false));
    assert_eq!(material.board.contains([2_000_000, 2_000_000]).unwrap(), Some(true));
}

/// An inward semicircular notch whose ends meet the board's sides tangentially still flattens to
/// valid material: the board stops at the notch and continues below it.
#[test]
fn a_notch_tangent_to_the_board_sides_flattens_to_valid_material() {
    let (a, b, c, d) = (p(0, 0), p(30_000_000, 0), p(30_000_000, 40_000_000), p(0, 40_000_000));
    let notch = ArcEdge { center: p(15_000_000, 0), start: a, end: b, direction: Direction::Counterclockwise };
    let board = contour(vec![ContourEdge::Arc(notch), ContourEdge::Line(b, c), ContourEdge::Line(c, d), ContourEdge::Line(d, a)]);
    let shape = outline(vec![board]);
    let material = shape.flattened_material(1_000).unwrap();
    assert_eq!(material.board.contains([15_000_000, 10_000_000]).unwrap(), Some(false));
    assert_eq!(material.board.contains([15_000_000, 20_000_000]).unwrap(), Some(true));
    assert_eq!(material.board.contains([1_000_000, 30_000_000]).unwrap(), Some(true));
    let disc = Regions::circle([15_000_000, 0], 30_000_000).unwrap();
    for rule in [0, 500] {
        let stock = guarded(&shape.flattened_material(rule).unwrap());
        assert!(stock.boolean(&disc, Operation::Intersection).unwrap().is_empty());
        assert_eq!(stock.contains([15_000_000, 15_002_000]).unwrap(), Some(true));
    }
}

/// An outline of closed contours with explicit boundary-meeting component assignments.
fn outline_with_components(polygons: Vec<OutlineContour>, component: Vec<usize>) -> Outline {
    let count = polygons.len();
    let component_count = component.iter().copied().max().map_or(0, |m| m + 1);
    Outline { drawn: true, drawings: vec![Uuid::nil(); count], component, component_count, polygons, ..Outline::default() }
}

/// Inspect the resolved stock itself, before the fill's clearance is applied.
#[test]
fn submicron_rules_keep_the_true_circular_void_empty() {
    let shape = outline(vec![square(0, 0, 20_000_000), circle(p(10_000_000, 10_000_000), 1_000_000)]);
    let disc = Regions::circle([10_000_000, 10_000_000], 2_000_000).unwrap();
    for rule in [0, 500] {
        let stock = shape.flattened_material(rule).unwrap();
        assert_eq!(stock.guard_nm, 500);
        // The chords alone reach into the void; the guard is what removes that stock.
        assert!(!stock.board.boolean(&disc, Operation::Intersection).unwrap().is_empty());
        let stock = guarded(&stock);
        assert!(stock.boolean(&disc, Operation::Intersection).unwrap().is_empty());
        assert_eq!(stock.contains([11_002_000, 10_000_000]).unwrap(), Some(true));
    }
}

/// Exact material preserves the true circular arcs and cut-outs without chord approximation or
/// the sub-micron fill inset, and refuses a self-crossing curved contour.
#[test]
fn exact_material_preserves_original_arcs_without_submicron_inset() {
    let r = 10_000_000_i64;
    let circular = outline(vec![circle(p(0, 0), r)]);
    let exact = circular.exact_material().unwrap();
    let expected = std::f64::consts::PI * (r as f64) * (r as f64);
    let exact_area = exact.area().unwrap().value_nm2;
    assert!((exact_area - expected).abs() < 1e3, "exact area {exact_area} nm² != {expected} nm²");
    // Fill stock at sub-micron clearance is strictly smaller (chords + 500 nm inset).
    let flat_zero = guarded(&circular.flattened_material(0).unwrap()).area().unwrap().value_nm2;
    assert!(flat_zero < exact_area - 1e9, "flat stock {flat_zero} should stay strictly smaller than exact {exact_area}");

    // Outer square, circular cut-out, and nested inner square island.
    let nested = outline(vec![square(0, 0, 40_000_000), circle(p(20_000_000, 20_000_000), 10_000_000), square(18_000_000, 18_000_000, 4_000_000)]);
    let nested_area = nested.exact_material().unwrap().area().unwrap().value_nm2;
    let expected_nested = 40e6 * 40e6 - std::f64::consts::PI * 10e6 * 10e6 + 4e6 * 4e6;
    assert!((nested_area - expected_nested).abs() < 1e4, "nested area {nested_area} != {expected_nested}");

    // Self-crossing curved contour is refused explicitly.
    let a = p(0, 0);
    let b = p(10_000_000, 0);
    let c = p(0, 10_000_000);
    let d = p(10_000_000, 10_000_000);
    let arc = ArcEdge { center: p(5_000_000, 0), start: a, end: b, direction: Direction::Clockwise };
    let bowtie = contour(vec![ContourEdge::Arc(arc), ContourEdge::Line(b, c), ContourEdge::Line(c, d), ContourEdge::Line(d, a)]);
    assert!(outline(vec![bowtie]).exact_material().is_err());
}

/// Meeting outlines in one union component validate against the union's resolved outer and hole
/// boundaries rather than internal authored edges, while still enforcing outer and cut-out rules.
#[test]
fn clears_copper_unions_meeting_contours_and_still_enforces_true_boundaries() {
    // Two overlapping straight rectangles [0..20, 0..20] and [10..30, 0..20] plus a curved cut-out.
    let rect_a = OutlineContour::straight(&[p(0, 0), p(20_000_000, 0), p(20_000_000, 20_000_000), p(0, 20_000_000)]);
    let rect_b = OutlineContour::straight(&[p(10_000_000, 0), p(30_000_000, 0), p(30_000_000, 20_000_000), p(10_000_000, 20_000_000)]);
    let hole = circle(p(5_000_000, 5_000_000), 1_000_000);
    let board = outline_with_components(vec![rect_a, rect_b, hole], vec![0, 0, 1]);

    // Copper spanning the internal edge x = 20 mm is well inside the unioned board.
    let rect = |x0, y0, x1, y1| Regions::polygon(&[[x0, y0], [x1, y0], [x1, y1], [x0, y1]]).unwrap();
    let across_internal = rect(19_000_000, 9_000_000, 21_000_000, 11_000_000);
    assert!(board.clears_copper(&across_internal, 250_000).unwrap());
    assert!(board.clears_copper(&across_internal, 0).unwrap());

    // Copper violating the outer union edge x = 30 mm or the circular cut-out is still rejected.
    let near_outer = rect(29_000_000, 9_000_000, 29_900_000, 11_000_000);
    assert!(!board.clears_copper(&near_outer, 250_000).unwrap());
    let near_hole = Regions::circle([6_100_000, 5_000_000], 200_000).unwrap();
    assert!(!board.clears_copper(&near_hole, 250_000).unwrap());

    // Two overlapping circles union into one curved component; copper across their internal arcs passes.
    let curved_union = outline_with_components(vec![circle(p(0, 0), 10_000_000), circle(p(10_000_000, 0), 10_000_000)], vec![0, 0]);
    let across_arc = rect(-1_000_000, -1_000_000, 11_000_000, 1_000_000);
    assert!(curved_union.clears_copper(&across_arc, 250_000).unwrap());
    let outside_curved = Regions::circle([19_900_000, 0], 400_000).unwrap();
    assert!(!curved_union.clears_copper(&outside_curved, 250_000).unwrap());
}

/// Open Board Outline edges (straight and circular-arc) are enforced by `clears_open_edges` and
/// `clears_copper` at zero clearance (penetration) and positive clearance thresholds, and
/// `open_edge_exclusions` reserves clearance around them while leaving distant copper clear.
#[test]
fn clears_copper_and_clears_open_edges_enforce_open_outline_paths() {
    use super::super::OutlineEdge;

    let mut board = outline(vec![circle(p(0, 0), 20_000_000)]);
    let open_line = OutlineEdge { drawing: Uuid::nil(), closed: false, start: p(-5_000_000, 0), end: p(5_000_000, 0), arc: None };
    let open_arc =
        ArcEdge { center: p(0, 10_000_000), start: p(-3_000_000, 10_000_000), end: p(3_000_000, 10_000_000), direction: Direction::Clockwise };
    board.edges.push(open_line);
    board.edges.push(OutlineEdge { drawing: Uuid::nil(), closed: false, start: open_arc.start, end: open_arc.end, arc: Some(open_arc) });
    assert!(board.has_open_edges());

    let rect = |x0, y0, x1, y1| Regions::polygon(&[[x0, y0], [x1, y0], [x1, y1], [x0, y1]]).unwrap();
    // Copper crossing the open straight path fails at both 0 nm and 250 µm.
    let crosses_line = rect(-1_000_000, -1_000_000, 1_000_000, 1_000_000);
    assert!(!board.clears_open_edges(&crosses_line, 0).unwrap());
    assert!(!board.clears_copper(&crosses_line, 0).unwrap());
    assert!(!board.clears_copper(&crosses_line, 250_000).unwrap());

    // Straight open path threshold: 1 nm below fails, exact clearance passes.
    let below_line = rect(-1_000_000, 249_999, 1_000_000, 1_249_999);
    let at_line = rect(-1_000_000, 250_000, 1_000_000, 1_250_000);
    assert!(!board.clears_open_edges(&below_line, 250_000).unwrap());
    assert!(!board.clears_copper(&below_line, 250_000).unwrap());
    assert!(board.clears_open_edges(&at_line, 250_000).unwrap());
    assert!(board.clears_copper(&at_line, 250_000).unwrap());

    // Curved open arc (top semicircle y = 10 - 3 = 7 mm at x = 0): 1 nm below fails, exact passes.
    let below_arc = rect(-500_000, 5_750_000, 500_000, 6_750_001);
    let at_arc = rect(-500_000, 5_750_000, 500_000, 6_750_000);
    assert!(!board.clears_open_edges(&below_arc, 250_000).unwrap());
    assert!(!board.clears_copper(&below_arc, 250_000).unwrap());
    assert!(board.clears_open_edges(&at_arc, 250_000).unwrap());
    assert!(board.clears_copper(&at_arc, 250_000).unwrap());

    // Exclusion regions cover both open paths and stay clear of distant copper.
    let exclusion = board.open_edge_exclusions(250_002).unwrap().unwrap();
    assert_eq!(exclusion.contains([0, 0]).unwrap(), Some(true));
    assert_eq!(exclusion.contains([0, 7_000_000]).unwrap(), Some(true));
    assert_eq!(exclusion.contains([0, -5_000_000]).unwrap(), Some(false));
}
