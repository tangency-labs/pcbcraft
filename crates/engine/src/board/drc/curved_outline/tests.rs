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
    assert_eq!((flat.board, flat.voids), squares.closed_material().unwrap());
}

/// A circle inside the board is a void. Farther than the chord error from the circle, board
/// and void are exactly where the true circle puts them.
#[test]
fn a_circular_cut_out_is_a_flattened_void_of_the_board() {
    let center = p(10_000_000, 10_000_000);
    let material = outline(vec![square(0, 0, 20_000_000), circle(center, 2_000_000)]).flattened_material(1_000).unwrap();
    assert_eq!(material.chord_error_nm, OUTLINE_CHORD_ERROR_NM);
    let beside = |dx: i64, dy: i64| [center.x_nm + dx, center.y_nm + dy];
    assert_eq!(material.board.contains(beside(0, 0)).unwrap(), Some(false));
    assert_eq!(material.voids.contains(beside(0, 0)).unwrap(), Some(true));
    // On the diagonal, midway between chord ends: the most a chord can cut off the circle.
    let diagonal = |distance: i64| (distance as f64 / std::f64::consts::SQRT_2).round() as i64;
    let inside = diagonal(2_000_000 - OUTLINE_CHORD_ERROR_NM - 10);
    let outside = diagonal(2_000_000 + 10);
    assert_eq!(material.voids.contains(beside(inside, -inside)).unwrap(), Some(true));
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
    assert_eq!(material.voids.contains([20_000_000, 15_000_000]).unwrap(), Some(true));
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
    assert!(material.voids.is_empty());
    assert_eq!(material.board.contains([15_000_000, 10_000_000]).unwrap(), Some(false));
    assert_eq!(material.board.contains([15_000_000, 20_000_000]).unwrap(), Some(true));
    assert_eq!(material.board.contains([1_000_000, 30_000_000]).unwrap(), Some(true));
    let disc = Regions::circle([15_000_000, 0], 30_000_000).unwrap();
    for rule in [0, 500] {
        let stock = shape.flattened_material(rule).unwrap();
        assert!(stock.board.boolean(&disc, Operation::Intersection).unwrap().is_empty());
        assert_eq!(stock.board.contains([15_000_000, 15_002_000]).unwrap(), Some(true));
    }
}

/// Inspect the resolved stock itself, before the fill's clearance is applied.
#[test]
fn submicron_rules_keep_the_true_circular_void_empty() {
    let shape = outline(vec![square(0, 0, 20_000_000), circle(p(10_000_000, 10_000_000), 1_000_000)]);
    let disc = Regions::circle([10_000_000, 10_000_000], 2_000_000).unwrap();
    for rule in [0, 500] {
        let stock = shape.flattened_material(rule).unwrap();
        assert!(stock.board.boolean(&disc, Operation::Intersection).unwrap().is_empty());
        assert!(disc.boolean(&stock.voids, Operation::Difference).unwrap().is_empty());
        assert_eq!(stock.board.contains([11_002_000, 10_000_000]).unwrap(), Some(true));
    }
}
