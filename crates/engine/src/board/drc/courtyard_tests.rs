//! Exact courtyard decisions: predicate cases, an independent convex clipping oracle and
//! original command-built boards that exercise transforms, history, persistence and the job.
use super::*;
use crate::{
    ASSIGN_FOOTPRINT, CHECK_DESIGN, INITIALIZE_BOARD_SETUP, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR, SET_FOOTPRINT_TRANSFORM, Session,
    board::{
        definition::{Artwork, CURRENT_FORMAT, FootprintDefinition, GraphicRect, Source, basic_components},
        drc::{Report, Rules},
        track::tests::view,
    },
    library_graphics::{Fill, Geometry, Graphic},
    persistence::{decode_documents, encode_documents},
};
use serde_json::json;
use std::sync::Arc;

fn p(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

fn polygon(points: &[(i64, i64)]) -> Polygon {
    Polygon::new(&points.iter().map(|&(x, y)| p(x, y)).collect::<Vec<_>>()).expect("supported polygon")
}

fn rect(x0: i64, y0: i64, x1: i64, y1: i64) -> Polygon {
    polygon(&[(x0, y0), (x1, y0), (x1, y1), (x0, y1)])
}

/// The exact decision, checked in both argument orders and both orientations.
fn overlaps(a: &Polygon, b: &Polygon) -> bool {
    let forward = a.overlap_witness(b).is_some();
    assert_eq!(forward, b.overlap_witness(a).is_some(), "symmetric for {a:?} and {b:?}");
    let reversed = |q: &Polygon| polygon(&q.points.iter().rev().map(|v| (v.x_nm, v.y_nm)).collect::<Vec<_>>());
    assert_eq!(forward, reversed(a).overlap_witness(&reversed(b)).is_some(), "orientation independent");
    forward
}

/// Interior overlap, containment and the touching cases that must stay allowed.
#[test]
fn touching_is_allowed_and_interior_overlap_or_containment_is_reported() {
    let square = rect(0, 0, 10, 10);
    assert!(!overlaps(&square, &rect(20, 0, 30, 10)), "disjoint");
    assert!(!overlaps(&square, &rect(10, 0, 20, 10)), "shared edge");
    assert!(!overlaps(&square, &rect(10, 5, 20, 15)), "partly shared edge");
    assert!(!overlaps(&square, &rect(10, 10, 20, 20)), "shared corner");
    assert!(!overlaps(&square, &polygon(&[(10, 5), (20, 0), (20, 10)])), "vertex on an edge");
    assert!(overlaps(&square, &rect(5, 5, 15, 15)), "crossing edges");
    assert!(overlaps(&square, &rect(2, 2, 8, 8)), "strict containment");
    assert!(overlaps(&square, &rect(0, 0, 5, 10)), "containment along shared edges");
    assert!(overlaps(&square, &rect(0, 0, 10, 10)), "identical");
    assert!(overlaps(&square, &polygon(&[(0, 0), (10, 0), (10, 10)])), "triangle on the diagonal");
    assert!(overlaps(&square, &polygon(&[(10, 10), (5, 0), (15, 0)])), "vertex enters through a corner");
}

/// Rotated and concave shapes whose bounds overlap are decided by their actual edges.
#[test]
fn rotated_and_concave_shapes_ignore_empty_bounding_box_space() {
    let diamond = polygon(&[(10, 0), (20, 10), (10, 20), (0, 10)]);
    assert!(!overlaps(&diamond, &rect(15, 15, 25, 25)), "outside a diamond corner");
    assert!(!overlaps(&diamond, &polygon(&[(15, 5), (25, 15), (25, 0)])), "touching a diamond edge");
    assert!(overlaps(&diamond, &rect(14, 14, 25, 25)), "entering past the edge");
    let ell = polygon(&[(0, 0), (30, 0), (30, 10), (10, 10), (10, 30), (0, 30)]);
    assert!(!overlaps(&ell, &rect(15, 15, 25, 25)), "inside the notch");
    assert!(!overlaps(&ell, &rect(10, 10, 25, 25)), "filling the notch corner");
    assert!(overlaps(&ell, &rect(9, 15, 25, 25)), "reaching into the vertical arm");
    assert!(overlaps(&ell, &rect(2, 2, 8, 8)), "inside the corner block");
}

/// `points` rotated by `degrees` about the origin and rounded to whole nanometres, as a placed
/// footprint's courtyard corners are.
fn rotated(points: &[(f64, f64)], degrees: f64) -> Polygon {
    let (sin, cos) = degrees.to_radians().sin_cos();
    polygon(&points.iter().map(|&(x, y)| ((x * cos - y * sin).round() as i64, (x * sin + y * cos).round() as i64)).collect::<Vec<_>>())
}

/// Courtyards placed edge to edge stay clear at every rotation, although rounding their corners
/// to whole nanometres makes the exact outlines cross by up to about 1.4 nm (#1909). The same
/// pair overlapping by 10 nm is reported at every rotation, in either order.
#[test]
fn courtyards_edge_to_edge_stay_clear_at_every_rotation() {
    let left = [(-1_000_000., -350_000.), (0., -350_000.), (0., 350_000.), (-1_000_000., 350_000.)];
    // Offset along the shared edge, so no corner is shared and each rounds on its own.
    let right = |x: f64| [(x, -250_000.), (x + 1_200_000., -250_000.), (x + 1_200_000., 450_000.), (x, 450_000.)];
    let mut crossed_by_rounding = 0;
    for degrees in 0..360 {
        let angle = f64::from(degrees);
        let (a, touching, overlapping) = (rotated(&left, angle), rotated(&right(0.), angle), rotated(&right(-10.), angle));
        crossed_by_rounding += usize::from(a.overlap_witness(&touching).is_some());
        assert!(a.significant_overlap(&touching).is_none() && touching.significant_overlap(&a).is_none(), "{degrees}°");
        assert!(a.significant_overlap(&overlapping).is_some() && overlapping.significant_overlap(&a).is_some(), "{degrees}°: 10 nm overlap");
    }
    assert!(crossed_by_rounding > 0, "rounding never made the outlines cross; the sweep tests nothing");
}

/// The slack covers only rounding: unrotated outlines crossing by 4 nm overlap, by 3 nm do not,
/// and containment, a crossing and a narrow arm reaching into the other outline still count.
#[test]
fn courtyard_overlap_beyond_the_rounding_slack_is_reported() {
    let square = rect(0, 0, 1_000_000, 1_000_000);
    assert!(square.significant_overlap(&rect(999_996, 0, 2_000_000, 1_000_000)).is_some(), "4 nm");
    assert!(square.significant_overlap(&rect(999_997, 0, 2_000_000, 1_000_000)).is_none(), "3 nm");
    assert!(square.significant_overlap(&rect(1_000_000, 0, 2_000_000, 1_000_000)).is_none(), "shared edge");
    assert!(square.significant_overlap(&rect(400_000, 400_000, 600_000, 600_000)).is_some(), "containment");
    assert!(square.significant_overlap(&rect(-100_000, 400_000, 1_100_000, 600_000)).is_some(), "crossing bar");
    assert!(square.significant_overlap(&rect(500_000, 400_000, 2_000_000, 400_003)).is_some(), "3 nm wide arm");
    assert!(rect(500_000, 400_000, 2_000_000, 400_003).significant_overlap(&square).is_some(), "3 nm wide arm, reversed");
}

/// The slack boundary holds on a diagonal edge too: a rotated square crossing its neighbour by
/// exactly 3 nm passes and by 4.2 nm is reported, in either order, although the shrunk corners
/// are rounded to a grid.
#[test]
fn courtyard_overlap_of_exactly_the_slack_passes_on_a_diagonal_edge() {
    let corners = [(0, 0), (400_000, 300_000), (100_000, 700_000), (-300_000, 400_000)];
    let shifted = |dy: i64| polygon(&corners.map(|(x, y)| (x + 400_000, y + 300_000 - dy)));
    let square = polygon(&corners);
    // Moving 5 nm down moves the facing edge 3 nm into the square, and 7 nm moves it 4.2 nm.
    let (at_slack, beyond) = (shifted(5), shifted(7));
    assert!(square.overlap_witness(&at_slack).is_some(), "the outlines cross");
    assert!(square.significant_overlap(&at_slack).is_none() && at_slack.significant_overlap(&square).is_none(), "3 nm");
    assert!(square.significant_overlap(&beyond).is_some() && beyond.significant_overlap(&square).is_some(), "4.2 nm");
}

/// An outline too thin to shrink by the slack still counts when the other one contains it, and
/// passes when it only straddles the other's edge by the slack.
#[test]
fn thin_courtyard_inside_another_is_reported() {
    let square = rect(0, 0, 1_000, 1_000);
    let (inside, straddling) = (rect(1, 100, 2, 900), rect(-1, 100, 1, 900));
    assert!(square.significant_overlap(&inside).is_some() && inside.significant_overlap(&square).is_some(), "contained");
    assert!(square.overlap_witness(&straddling).is_some(), "the outlines cross");
    assert!(square.significant_overlap(&straddling).is_none() && straddling.significant_overlap(&square).is_none(), "1 nm");
}

/// Placement legality has no slack: courtyards crossing by 1 nm conflict there, although the
/// design check lets them pass.
#[test]
fn placement_overlap_has_no_rounding_slack() {
    let courtyard = |id: &str, polygon: Polygon| Courtyard {
        id: id.to_owned(),
        bottom: false,
        bounds: polygon.bounds,
        height_bounds: Some(polygon.bounds),
        height: Some(HeightBand::default()),
        height_explicit: false,
        polygons: vec![polygon],
        unsupported: None,
        unsupported_height_bounds: None,
        unsupported_height: None,
        unsupported_height_explicit: false,
    };
    let square = courtyard("square", rect(0, 0, 1_000_000, 1_000_000));
    let neighbour = courtyard("neighbour", rect(999_999, 0, 2_000_000, 1_000_000));
    assert!(square.overlap(&neighbour).is_none(), "the design check allows 1 nm");
    assert!(square.overlaps_strictly(&neighbour), "placement refuses it");
    let touching = courtyard("touching", rect(1_000_000, 0, 2_000_000, 1_000_000));
    assert!(!square.overlaps_strictly(&touching), "touching still passes");
}

/// Repeated points and straight-through vertices are normalized; unsupported shapes are refused.
#[test]
fn polygons_normalize_closing_points_and_refuse_degenerate_or_crossing_paths() {
    let closed = polygon(&[(0, 0), (5, 0), (10, 0), (10, 10), (10, 10), (0, 10), (0, 0)]);
    assert_eq!(closed.points.len(), 4);
    let refused = |points: &[(i64, i64)]| Polygon::new(&points.iter().map(|&(x, y)| p(x, y)).collect::<Vec<_>>()).is_none();
    assert!(refused(&[]));
    assert!(refused(&[(0, 0), (10, 0)]));
    assert!(refused(&[(0, 0), (5, 0), (10, 0)]), "zero area");
    assert!(refused(&[(0, 0), (10, 10), (10, 0), (0, 10)]), "bow tie");
    assert!(refused(&[(0, 0), (10, 0), (20, 0), (10, 0), (10, 10)]), "spike");
    assert!(refused(&[(0, 0), (20, 0), (20, 20), (0, 20), (0, 10), (30, 10), (30, 5), (0, 5)]), "edges cross");
}

/// Twice the signed area of a floating polygon.
fn area(points: &[(f64, f64)]) -> f64 {
    (0..points.len()).map(|i| points[i].0 * points[(i + 1) % points.len()].1 - points[(i + 1) % points.len()].0 * points[i].1).sum()
}

/// Sutherland–Hodgman: clip `subject` by a positively oriented convex `clip`.
fn clip(subject: &[(f64, f64)], clip: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut output = subject.to_vec();
    for i in 0..clip.len() {
        let (a, b) = (clip[i], clip[(i + 1) % clip.len()]);
        let side = |p: (f64, f64)| (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0);
        let input = std::mem::take(&mut output);
        for j in 0..input.len() {
            let (from, to) = (input[j], input[(j + 1) % input.len()]);
            let (s, e) = (side(from), side(to));
            if s >= 0. {
                output.push(from);
            }
            if (s >= 0.) != (e >= 0.) {
                let t = s / (s - e);
                output.push((from.0 + t * (to.0 - from.0), from.1 + t * (to.1 - from.1)));
            }
        }
    }
    output
}

/// Small integer convex shapes, including many touching and coincident cases, agree with
/// the area of their clipped intersection. The generator is a fixed LCG for determinism.
#[test]
fn convex_cases_agree_with_an_independent_clipping_oracle() {
    let mut state = 0x2750_u64;
    let mut next = |n: i64| {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((state >> 33) % n as u64) as i64
    };
    let shape = |next: &mut dyn FnMut(i64) -> i64| loop {
        let points: Vec<(i64, i64)> = if next(2) == 0 {
            let (x, y) = (next(6), next(6));
            vec![(x, y), (x + 1 + next(4), y), (x + 1 + next(4), y + 1 + next(4)), (x, y + 1 + next(4))]
        } else {
            (0..3).map(|_| (next(7), next(7))).collect()
        };
        if let Some(polygon) = Polygon::new(&points.iter().map(|&(x, y)| p(x, y)).collect::<Vec<_>>()) {
            let convex = (0..polygon.points.len()).all(|i| {
                let n = polygon.points.len();
                cross(polygon.points[(i + n - 1) % n], polygon.points[i], polygon.points[(i + 1) % n]) > 0
            });
            if convex {
                return polygon;
            }
        }
    };
    let (mut overlapping, mut separate) = (0, 0);
    for _ in 0..20_000 {
        let (a, b) = (shape(&mut next), shape(&mut next));
        let float = |q: &Polygon| q.points.iter().map(|v| (v.x_nm as f64, v.y_nm as f64)).collect::<Vec<_>>();
        let expected = area(&clip(&float(&a), &float(&b))).abs() > 1e-9;
        assert_eq!(overlaps(&a, &b), expected, "{a:?} {b:?}");
        if expected { overlapping += 1 } else { separate += 1 }
    }
    assert!(overlapping > 1000 && separate > 1000, "{overlapping} overlapping, {separate} separate");
}

// Command-built boards.

/// A validated original definition with the given courtyard graphics and no other artwork.
fn definition(id: &str, graphics: Vec<GraphicRect>, artwork: Vec<Artwork>) -> FootprintDefinition {
    let mut definition = (*basic_components("resistor-0402").unwrap()).clone();
    definition.library = "drc-courtyards".into();
    definition.id = id.into();
    definition.source =
        Source { kind: "original".into(), reference: "Original DRC courtyard geometry".into(), locator: "Command-built test fixture".into() };
    definition.graphics = graphics;
    definition.artwork = artwork;
    definition.silkscreen.clear();
    definition.format = CURRENT_FORMAT.into();
    definition.validate().unwrap();
    definition
}

fn courtyard_rect(cx: i64, cy: i64, width_nm: i64, height_nm: i64) -> GraphicRect {
    GraphicRect { purpose: GraphicPurpose::Courtyard, center: p(cx, cy), width_nm, height_nm, rotation: 0, height_min_nm: None, height_max_nm: None }
}

fn courtyard_art(geometry: Geometry) -> Artwork {
    Artwork::new(GraphicPurpose::Courtyard, Graphic { geometry, stroke_nm: 50_000, fill: Fill::None })
}

/// Seed two validated definitions, then assign and place one per resistor through commands.
fn board(a: FootprintDefinition, b: FootprintDefinition) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let board = session.project().unwrap().board_target().unwrap().board;
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"board":board,"copper_layers":2,"expected_revision":session.revision()})).unwrap();
    for x in [0, 20_000_000] {
        session.apply(PLACE_RESISTOR, &json!({"x_nm":x,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    }
    let components: Vec<_> = session.project().unwrap().symbols().iter().map(|symbol| format!("component-{}", symbol.component)).collect();
    for ((component, definition), x) in components.iter().zip([&a, &b]).zip([0, 50_000_000]) {
        // Assignment retains only used definitions, so each is seeded just before its own assignment.
        let mut project = session.project().unwrap().clone();
        Arc::make_mut(&mut project.board).definitions.insert(definition.key(), Arc::new(definition.clone()));
        session.open_snapshot(Arc::new(project));
        session
            .apply(
                ASSIGN_FOOTPRINT,
                &json!({"board":board,"component":component,"library":definition.library,"definition":definition.id,
                    "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":session.revision()}),
            )
            .unwrap();
        session
            .apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"board":board,"component":component,"x_nm":x,"y_nm":0,"expected_revision":session.revision()}))
            .unwrap();
    }
    session
}

/// Place footprint `index` (in placement order) through the shared transform command.
fn pose(session: &mut Session, index: usize, x_nm: i64, y_nm: i64, rotation: u16, bottom: bool) {
    let footprint = view(session).footprints().nth(index).unwrap().id;
    session
        .apply(
            SET_FOOTPRINT_TRANSFORM,
            &json!({"footprint":footprint,"x_nm":x_nm,"y_nm":y_nm,"rotation":rotation,
                "side":if bottom {"back"} else {"front"},"expected_revision":session.revision()}),
        )
        .unwrap();
}

fn courtyard_findings(session: &Session) -> Vec<Violation> {
    let report: Report = view(session).check_design(Rules::default());
    report.violations.into_iter().filter(|violation| violation.kind == Kind::CourtyardOverlap).collect()
}

/// The same pair's bounds-only decision, the former behavior used as a contrast.
fn bounds_overlap_now(session: &Session) -> bool {
    let courtyards: Vec<_> = view(session).footprints().filter_map(|f| Courtyard::capture(&f)).collect();
    bounds_overlap(courtyards[0].bounds, courtyards[1].bounds)
}

/// Thin bars rotated by 45° sit side by side with overlapping bounds and no finding; turning
/// one across the other reports an overlap at their crossing, identifying both footprints.
#[test]
fn rotated_bars_are_decided_by_shape_rather_than_bounds() {
    let bar = || definition("bar", vec![courtyard_rect(0, 0, 4_000_000, 1_000_000)], Vec::new());
    let mut s = board(bar(), bar());
    pose(&mut s, 0, 0, 0, 45, false);
    pose(&mut s, 1, 1_500_000, 1_500_000, 45, false);
    assert!(bounds_overlap_now(&s), "the old bounds check would report this pair");
    assert!(courtyard_findings(&s).is_empty());
    pose(&mut s, 1, 1_500_000, 1_500_000, 135, false);
    let findings = courtyard_findings(&s);
    assert_eq!(findings.len(), 1, "{findings:#?}");
    let ids: Vec<_> = view(&s).footprints().map(|f| f.id).collect();
    assert_eq!(findings[0].items, ids);
    assert_eq!(findings[0].message, OVERLAP);
    let at = findings[0].at;
    assert!(at.x_nm.abs() < 1_500_000 && at.y_nm.abs() < 1_500_000, "marker lies in the overlap: {at:?}");
}

/// A concave closed-polyline courtyard keeps its notch free; quarter turns and flips move it.
#[test]
fn concave_courtyards_and_multiple_elements_leave_their_empty_space_free() {
    let ell = courtyard_art(Geometry::Polyline {
        points: [(0, 0), (3, 0), (3, 1), (1, 1), (1, 3), (0, 3)].map(|(x, y)| p(x * 1_000_000, y * 1_000_000)).to_vec(),
        closed: true,
    });
    let block = || definition("block", vec![courtyard_rect(0, 0, 1_000_000, 1_000_000)], Vec::new());
    let mut s = board(definition("ell", Vec::new(), vec![ell]), block());
    pose(&mut s, 1, 2_000_000, 2_000_000, 0, false);
    assert!(bounds_overlap_now(&s));
    assert!(courtyard_findings(&s).is_empty(), "the block sits in the notch");
    pose(&mut s, 1, 1_400_000, 2_000_000, 0, false);
    assert_eq!(courtyard_findings(&s).len(), 1, "the block reaches into the arm");
    pose(&mut s, 1, 1_500_000, 1_500_000, 0, false);
    assert!(courtyard_findings(&s).is_empty(), "touching the inner corner is allowed");
    // A half turn of the L about its origin leaves the original notch position empty space far away.
    pose(&mut s, 0, 0, 0, 180, false);
    assert!(courtyard_findings(&s).is_empty());
    pose(&mut s, 1, -2_000_000, -2_000_000, 0, false);
    assert!(courtyard_findings(&s).is_empty(), "the rotated notch");
    pose(&mut s, 1, -500_000, -500_000, 0, false);
    assert_eq!(courtyard_findings(&s).len(), 1, "the rotated corner block");
    pose(&mut s, 1, -500_000, -500_000, 0, true);
    assert!(courtyard_findings(&s).is_empty(), "opposite sides are not compared");
    pose(&mut s, 0, 0, 0, 180, true);
    assert!(courtyard_findings(&s).is_empty(), "the flipped L mirrors its arm away from the block");
    pose(&mut s, 1, 500_000, -500_000, 0, true);
    assert_eq!(courtyard_findings(&s).len(), 1, "both on the back, overlapping the mirrored block");

    let split = definition(
        "split",
        vec![courtyard_rect(-2_000_000, 0, 1_000_000, 3_000_000), courtyard_rect(2_000_000, 0, 1_000_000, 3_000_000)],
        Vec::new(),
    );
    let mut s = board(split, block());
    pose(&mut s, 1, 0, 0, 0, false);
    assert!(bounds_overlap_now(&s));
    assert!(courtyard_findings(&s).is_empty(), "the gap between separate elements is free");
    pose(&mut s, 1, 1_000_000, 0, 0, false);
    assert!(courtyard_findings(&s).is_empty(), "touching the second element is allowed");
    pose(&mut s, 1, 1_100_000, 0, 0, false);
    assert_eq!(courtyard_findings(&s).len(), 1);
}

/// A circle is drawn as a polygonized curve, so it is compared by bounds and labeled as such.
#[test]
fn unsupported_geometry_is_reported_conservatively() {
    let ring = definition("ring", Vec::new(), vec![courtyard_art(Geometry::Circle { center: p(0, 0), radius_nm: 2_000_000 })]);
    let block = definition("block", vec![courtyard_rect(0, 0, 1_000_000, 1_000_000)], Vec::new());
    let mut s = board(ring, block);
    pose(&mut s, 1, 1_900_000, 1_900_000, 0, false);
    let findings = courtyard_findings(&s);
    assert_eq!(findings.len(), 1, "{findings:#?}");
    assert_eq!(findings[0].message, CONSERVATIVE);
    pose(&mut s, 1, 3_000_000, 0, 0, false);
    assert!(courtyard_findings(&s).is_empty(), "separate bounds");
}

/// Moves, undo/redo and archive reopen give deterministic findings without editing the project,
/// and the resumable job agrees with the synchronous checker at every batch size.
#[test]
fn findings_follow_history_and_persistence_and_the_job_agrees() {
    let bar = || definition("bar", vec![courtyard_rect(0, 0, 4_000_000, 1_000_000)], Vec::new());
    let mut s = board(bar(), bar());
    pose(&mut s, 0, 0, 0, 45, false);
    pose(&mut s, 1, 1_500_000, 1_500_000, 45, false);
    pose(&mut s, 1, 1_500_000, 1_500_000, 135, false);
    let crossing = courtyard_findings(&s);
    assert_eq!(crossing.len(), 1);
    s.apply("edit.undo", &json!({})).unwrap();
    assert!(courtyard_findings(&s).is_empty());
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(courtyard_findings(&s), crossing);

    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let expected = s.check_design(&json!({})).unwrap();
    assert_eq!(saved, encode_documents(s.snapshot().unwrap()).unwrap(), "checking edits nothing");
    assert_eq!(revision, s.revision());
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(courtyard_findings(&reopened), crossing);
    assert_eq!(s.execute(CHECK_DESIGN, &json!({})).unwrap()["design_check"], expected);
    for budget in [1, 3, 256] {
        let mut job = s.design_check_job(&json!({})).unwrap();
        while !job.step(budget) {}
        assert_eq!(json!(job.take_report().unwrap()), expected, "budget={budget}");
    }
}

/// The bounds filters never change a decision: footprints made of several small supported
/// elements agree with an exhaustive comparison of every element pair.
#[test]
fn candidate_filtering_agrees_with_exhaustive_element_pairs() {
    let mut state = 0x0275_u64;
    let mut next = |n: i64| {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((state >> 33) % n as u64) as i64
    };
    let mut footprint = |id: usize| {
        let mut polygons = Vec::new();
        while polygons.len() < 1 + next(3) as usize {
            let (x, y) = (next(12), next(12));
            let points = if next(2) == 0 {
                vec![(x, y), (x + 1 + next(3), y), (x + 1 + next(3), y + 1 + next(3)), (x, y + 1 + next(3))]
            } else {
                vec![(x, y), (x + next(5) - 2, y + 1 + next(3)), (x + 1 + next(3), y + next(5) - 2)]
            };
            // Micrometre steps keep every overlap far deeper than the rounding slack.
            polygons.extend(Polygon::new(&points.into_iter().map(|(x, y)| p(x * 1_000, y * 1_000)).collect::<Vec<_>>()));
        }
        let all = polygons.iter().map(|polygon| polygon.bounds).fold(None, |all, b| join(all, Some(b))).unwrap();
        Courtyard {
            id: format!("footprint-{id}"),
            bottom: false,
            bounds: all,
            height_bounds: Some(all),
            height: Some(HeightBand::default()),
            height_explicit: false,
            polygons,
            unsupported: None,
            unsupported_height_bounds: None,
            unsupported_height: None,
            unsupported_height_explicit: false,
        }
    };
    let (mut reported, mut clear) = (0, 0);
    for case in 0..5_000 {
        let (a, b) = (footprint(2 * case), footprint(2 * case + 1));
        let exhaustive = a.polygons.iter().any(|x| b.polygons.iter().any(|y| x.significant_overlap(y).is_some()));
        assert_eq!(a.overlap(&b).is_some(), exhaustive, "{a:?} {b:?}");
        if exhaustive { reported += 1 } else { clear += 1 }
    }
    assert!(reported > 500 && clear > 500, "{reported} reported, {clear} clear");
}

/// A 2 mm square courtyard claiming the height band from `min_nm` to `max_nm`.
fn banded(id: &str, min_nm: Option<i64>, max_nm: Option<i64>) -> FootprintDefinition {
    let mut artwork = courtyard_art(Geometry::Rectangle { min: p(-1_000_000, -1_000_000), max: p(1_000_000, 1_000_000) });
    artwork.height_min_nm = min_nm;
    artwork.height_max_nm = max_nm;
    definition(id, Vec::new(), vec![artwork])
}

/// Two outlines overlapping in plan, the second placed half a millimeter from the first.
fn overlapping_in_plan(a: FootprintDefinition, b: FootprintDefinition) -> Session {
    let mut s = board(a, b);
    pose(&mut s, 1, 500_000, 0, 0, false);
    s
}

/// A low part may sit under a raised one: bands that are apart, or that only touch, leave
/// room for both, though the outlines overlap in plan.
#[test]
fn overlap_allowed_when_bands_disjoint() {
    let s = overlapping_in_plan(banded("low", Some(0), Some(1_000_000)), banded("high", Some(2_000_000), Some(5_000_000)));
    assert!(bounds_overlap_now(&s));
    assert!(courtyard_findings(&s).is_empty());
    let s = overlapping_in_plan(banded("low", Some(0), Some(1_000_000)), banded("stacked", Some(1_000_000), Some(5_000_000)));
    assert!(courtyard_findings(&s).is_empty(), "bands that only touch are allowed");
}

/// Bands that share a thickness are reported, naming both bands in the order of the items.
#[test]
fn overlap_reported_when_bands_meet() {
    let s = overlapping_in_plan(banded("low", Some(0), Some(1_000_000)), banded("tall", Some(500_000), Some(5_000_000)));
    let findings = courtyard_findings(&s);
    assert_eq!(findings.len(), 1, "{findings:#?}");
    assert_eq!(findings[0].message, "Footprint courtyards overlap in height: 0 to 1 mm and 0.5 to 5 mm");
    let ids: Vec<_> = view(&s).footprints().map(|f| f.id).collect();
    assert_eq!(findings[0].items, ids);
}

/// Courtyards without a band claim all the space above the board, so they keep the former
/// finding and message, and conflict with any band they overlap in plan.
#[test]
fn overlap_default_band_is_violation() {
    let s = overlapping_in_plan(banded("plain", None, None), banded("other", None, None));
    let findings = courtyard_findings(&s);
    assert_eq!(findings.len(), 1, "{findings:#?}");
    assert_eq!(findings[0].message, OVERLAP);
    let s = overlapping_in_plan(banded("plain", None, None), banded("high", Some(2_000_000), Some(5_000_000)));
    let findings = courtyard_findings(&s);
    assert_eq!(findings.len(), 1, "{findings:#?}");
    assert_eq!(findings[0].message, "Footprint courtyards overlap in height: from 0 mm up and 2 to 5 mm");
}

/// Circles of radius 1 mm, compared by their bounds, each claiming the given band.
fn banded_rings(id: &str, bands: &[(i64, i64)]) -> FootprintDefinition {
    let artwork = bands
        .iter()
        .map(|&(min_nm, max_nm)| {
            let mut artwork = courtyard_art(Geometry::Circle { center: p(0, 0), radius_nm: 1_000_000 });
            artwork.height_min_nm = Some(min_nm);
            artwork.height_max_nm = Some(max_nm);
            artwork
        })
        .collect();
    definition(id, Vec::new(), artwork)
}

/// Bounds-only outlines also respect height bands: apart they pass, and when they meet the
/// conservative finding names both bands in the order of its items, whichever is placed first.
#[test]
fn conservative_overlap_respects_bands_in_item_order() {
    let ring = || banded_rings("ring", &[(0, 1_000_000)]);
    let s = overlapping_in_plan(ring(), banded("high", Some(2_000_000), Some(5_000_000)));
    assert!(bounds_overlap_now(&s));
    assert!(courtyard_findings(&s).is_empty());
    let s = overlapping_in_plan(banded("high", Some(2_000_000), Some(5_000_000)), ring());
    assert!(courtyard_findings(&s).is_empty());

    for ring_first in [true, false] {
        let tall = banded("tall", Some(500_000), Some(5_000_000));
        let s = if ring_first { overlapping_in_plan(ring(), tall) } else { overlapping_in_plan(tall, ring()) };
        let findings = courtyard_findings(&s);
        assert_eq!(findings.len(), 1, "{findings:#?}");
        let ids: Vec<_> = view(&s).footprints().map(|f| f.id).collect();
        assert_eq!(findings[0].items, ids);
        let bands = if ring_first { ("0 to 1 mm", "0.5 to 5 mm") } else { ("0.5 to 5 mm", "0 to 1 mm") };
        assert_eq!(findings[0].message, format!("{CONSERVATIVE} in height: {} and {}", bands.0, bands.1));
    }
}

/// Several bounds-only outlines are compared together by the smallest band containing them
/// all, so a part between two of their bands is still reported.
#[test]
fn conservative_overlap_uses_the_union_of_unsupported_bands() {
    let rings = banded_rings("rings", &[(0, 1_000_000), (3_000_000, 4_000_000)]);
    let s = overlapping_in_plan(rings, banded("middle", Some(1_500_000), Some(2_000_000)));
    let findings = courtyard_findings(&s);
    assert_eq!(findings.len(), 1, "{findings:#?}");
    assert_eq!(findings[0].message, format!("{CONSERVATIVE} in height: 0 to 4 mm and 1.5 to 2 mm"));
}

/// An explicit `height_min_nm: 0` with no upper bound still marks the courtyard as banded, so
/// findings involving it name both bands on both exact (rectangle and artwork) and conservative
/// paths, while two genuinely unbanded courtyards keep their plain legacy messages.
#[test]
fn explicit_zero_min_band_is_named_in_exact_and_conservative_findings() {
    let mut rect_zero = courtyard_rect(0, 0, 2_000_000, 2_000_000);
    rect_zero.height_min_nm = Some(0);
    let explicit_rect = definition("rect-zero", vec![rect_zero], Vec::new());
    let plain_rect = definition("rect-plain", vec![courtyard_rect(0, 0, 2_000_000, 2_000_000)], Vec::new());

    // Exact rectangle path (both item orders) and exact artwork path.
    for (a, b) in [
        (explicit_rect.clone(), plain_rect.clone()),
        (plain_rect.clone(), explicit_rect.clone()),
        (banded("art-zero", Some(0), None), banded("art-plain", None, None)),
        (banded("art-plain", None, None), banded("art-zero", Some(0), None)),
    ] {
        let s = overlapping_in_plan(a, b);
        let findings = courtyard_findings(&s);
        assert_eq!(findings.len(), 1, "{findings:#?}");
        assert_eq!(findings[0].message, format!("{OVERLAP} in height: from 0 mm up and from 0 mm up"));
    }

    // Two genuinely unbanded rectangles keep the plain overlap finding.
    let s = overlapping_in_plan(plain_rect.clone(), plain_rect.clone());
    let findings = courtyard_findings(&s);
    assert_eq!(findings.len(), 1, "{findings:#?}");
    assert_eq!(findings[0].message, OVERLAP);

    // Conservative unsupported paths: explicit (Some(0), None) on either side names bands;
    // two unbanded unsupported/exact outlines keep plain CONSERVATIVE.
    let mut explicit_ring_art = courtyard_art(Geometry::Circle { center: p(0, 0), radius_nm: 1_000_000 });
    explicit_ring_art.height_min_nm = Some(0);
    let explicit_ring = definition("ring-zero", Vec::new(), vec![explicit_ring_art]);
    let plain_ring = definition("ring-plain", Vec::new(), vec![courtyard_art(Geometry::Circle { center: p(0, 0), radius_nm: 1_000_000 })]);

    for (a, b) in [
        (explicit_ring.clone(), plain_rect.clone()),
        (plain_rect.clone(), explicit_ring.clone()),
        (plain_ring.clone(), explicit_rect.clone()),
        (explicit_rect.clone(), plain_ring.clone()),
    ] {
        let s = overlapping_in_plan(a, b);
        let findings = courtyard_findings(&s);
        assert_eq!(findings.len(), 1, "{findings:#?}");
        assert_eq!(findings[0].message, format!("{CONSERVATIVE} in height: from 0 mm up and from 0 mm up"));
    }

    let s = overlapping_in_plan(plain_ring, plain_rect);
    let findings = courtyard_findings(&s);
    assert_eq!(findings.len(), 1, "{findings:#?}");
    assert_eq!(findings[0].message, CONSERVATIVE);
}

/// Footprint-level height bands are precomputed once during `Courtyard::capture` across up to
/// 256 exact polygons and unsupported outlines, so conservative pair checks read the cached
/// band directly in both item orders without re-folding polygon lists.
#[test]
fn conservative_fallback_uses_precomputed_height_across_many_polygons() {
    let mut artwork = Vec::with_capacity(256);
    for i in 0..256_i64 {
        let x0 = (i - 128) * 100_000;
        let mut poly = courtyard_art(Geometry::Rectangle { min: p(x0, -1_000_000), max: p(x0 + 40_000, 1_000_000) });
        if i % 2 == 0 {
            poly.height_min_nm = Some(0);
            poly.height_max_nm = Some(1_000_000);
        } else {
            poly.height_min_nm = Some(3_000_000);
            poly.height_max_nm = Some(4_000_000);
        }
        artwork.push(poly);
    }
    let many = definition("many-256", Vec::new(), artwork);
    let ring = banded_rings("mid-ring", &[(1_500_000, 2_000_000)]);

    for many_first in [true, false] {
        let s = if many_first { overlapping_in_plan(many.clone(), ring.clone()) } else { overlapping_in_plan(ring.clone(), many.clone()) };
        let captured: Vec<_> = view(&s).footprints().filter_map(|fp| Courtyard::capture(&fp)).collect();
        assert_eq!(captured.len(), 2);
        let many_cy = if many_first { &captured[0] } else { &captured[1] };
        assert_eq!(many_cy.polygons.len(), 256);
        assert_eq!(many_cy.height, Some(HeightBand { min_nm: 0, max_nm: Some(4_000_000) }));
        assert!(many_cy.height_explicit);

        let findings = courtyard_findings(&s);
        assert_eq!(findings.len(), 1, "{findings:#?}");
        let expected_bands = if many_first { ("0 to 4 mm", "1.5 to 2 mm") } else { ("1.5 to 2 mm", "0 to 4 mm") };
        assert_eq!(findings[0].message, format!("{CONSERVATIVE} in height: {} and {}", expected_bands.0, expected_bands.1));
    }

    // Mixed footprint (exact polygon + unsupported circle) caches the union of both kinds.
    let mut exact = courtyard_art(Geometry::Rectangle { min: p(-1_000_000, -1_000_000), max: p(0, 1_000_000) });
    exact.height_min_nm = Some(0);
    exact.height_max_nm = Some(1_000_000);
    let mut unsup = courtyard_art(Geometry::Circle { center: p(500_000, 0), radius_nm: 400_000 });
    unsup.height_min_nm = Some(3_000_000);
    unsup.height_max_nm = Some(5_000_000);
    let mixed = definition("mixed-bands", Vec::new(), vec![exact, unsup]);
    let s = overlapping_in_plan(mixed, ring);
    let captured: Vec<_> = view(&s).footprints().filter_map(|fp| Courtyard::capture(&fp)).collect();
    assert_eq!(captured[0].height, Some(HeightBand { min_nm: 0, max_nm: Some(5_000_000) }));
    assert_eq!(captured[0].unsupported_height, Some(HeightBand { min_nm: 3_000_000, max_nm: Some(5_000_000) }));
    assert!(captured[0].height_explicit && captured[0].unsupported_height_explicit);
}

/// Zero-thickness height bands (`min_nm == max_nm`) do not contribute to the conservative
/// height unions or bounds, so flat unsupported or exact outlines never form a false overlap
/// while still participating in plan-only rule-area checks.
#[test]
fn conservative_overlap_ignores_zero_thickness_height_bands() {
    // Two flat unsupported rings at [1, 1] and [3, 3] mm must not fold into [1, 3] mm and
    // conflict with [1.5, 2] mm (in either placement order) or an unbanded courtyard.
    let flat_rings = banded_rings("flat-rings", &[(1_000_000, 1_000_000), (3_000_000, 3_000_000)]);
    let middle = banded("middle", Some(1_500_000), Some(2_000_000));
    let unbanded = banded("unbanded", None, None);

    for (a, b) in [
        (flat_rings.clone(), middle.clone()),
        (middle.clone(), flat_rings.clone()),
        (flat_rings.clone(), unbanded.clone()),
        (unbanded.clone(), flat_rings.clone()),
    ] {
        let s = overlapping_in_plan(a, b);
        assert!(bounds_overlap_now(&s));
        assert!(courtyard_findings(&s).is_empty(), "flat unsupported rings should not overlap");
    }

    let s = overlapping_in_plan(flat_rings.clone(), middle.clone());
    let captured: Vec<_> = view(&s).footprints().filter_map(|fp| Courtyard::capture(&fp)).collect();
    assert_eq!(captured[0].height, None);
    assert_eq!(captured[0].unsupported_height, None);
    assert!(captured[0].unsupported.is_some(), "rule-area plan bounds still retained");

    // One flat unsupported ring [1, 1] + one positive unsupported ring [3, 4] folds only [3, 4].
    let flat_and_high = banded_rings("flat-and-high", &[(1_000_000, 1_000_000), (3_000_000, 4_000_000)]);
    let s = overlapping_in_plan(flat_and_high, middle.clone());
    assert!(courtyard_findings(&s).is_empty());

    // Two flat exact rectangles [1, 1] and [3, 3] must not fold into whole-courtyard [1, 3]
    // when compared against a positive unsupported ring [1.5, 2] (in either order).
    let flat_rects = definition(
        "flat-rects",
        vec![
            GraphicRect {
                purpose: GraphicPurpose::Courtyard,
                center: p(0, 0),
                width_nm: 2_000_000,
                height_nm: 2_000_000,
                rotation: 0,
                height_min_nm: Some(1_000_000),
                height_max_nm: Some(1_000_000),
            },
            GraphicRect {
                purpose: GraphicPurpose::Courtyard,
                center: p(0, 0),
                width_nm: 2_000_000,
                height_nm: 2_000_000,
                rotation: 0,
                height_min_nm: Some(3_000_000),
                height_max_nm: Some(3_000_000),
            },
        ],
        Vec::new(),
    );
    let mid_ring = banded_rings("mid-ring", &[(1_500_000, 2_000_000)]);
    for (a, b) in [(flat_rects.clone(), mid_ring.clone()), (mid_ring.clone(), flat_rects)] {
        let s = overlapping_in_plan(a, b);
        assert!(bounds_overlap_now(&s));
        assert!(courtyard_findings(&s).is_empty(), "flat exact rectangles should not conservatively overlap");
    }

    // A flat unsupported circle overlapping in plan plus a disjoint positive unsupported circle
    // must not combine the flat circle's bounds with the positive circle's height.
    let mut flat_at_origin = courtyard_art(Geometry::Circle { center: p(0, 0), radius_nm: 1_000_000 });
    flat_at_origin.height_min_nm = Some(1_000_000);
    flat_at_origin.height_max_nm = Some(1_000_000);
    let mut positive_far = courtyard_art(Geometry::Circle { center: p(10_000_000, 0), radius_nm: 1_000_000 });
    positive_far.height_min_nm = Some(0);
    positive_far.height_max_nm = Some(2_000_000);
    let disjoint = definition("disjoint-flat-positive", Vec::new(), vec![flat_at_origin, positive_far]);
    let s = overlapping_in_plan(disjoint, banded("at-origin", Some(0), Some(2_000_000)));
    assert!(courtyard_findings(&s).is_empty());

    // Plan-only footprint rule areas still check flat unsupported courtyard outlines.
    let mut keepout_owner = unbanded;
    keepout_owner.id = "keepout-owner".into();
    keepout_owner.rule_areas.push(crate::board::footprint_rule_area::RuleArea {
        id: "no-parts".into(),
        name: Some("No parts".into()),
        boundary: vec![p(-3_000_000, -3_000_000), p(3_000_000, -3_000_000), p(3_000_000, 3_000_000), p(-3_000_000, 3_000_000)],
        holes: Vec::new(),
        layers: vec![crate::board::padstack::CopperSelector::Mounting],
        disallow: vec![Restriction::Footprints],
        allow_pad_nets: Vec::new(),
    });
    let s = overlapping_in_plan(flat_rings, keepout_owner);
    let violations = view(&s).check_design(Rules::default()).violations;
    assert!(
        violations.iter().any(|v| v.kind == Kind::RuleArea && v.message.contains("Courtyard bounds overlap") && v.message.contains("No parts")),
        "expected conservative rule-area finding for flat unsupported courtyard: {violations:#?}"
    );
}
