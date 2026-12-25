use super::*;
use crate::{
    ADD_TRACKS, CommandError, RESHAPE_TRACKS, Session,
    board::{
        movement::TrackDrag,
        route::Posture,
        track::{
            preparation::ShoveCursor,
            tests::{copper_layers, routed_fixture, view},
        },
    },
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};

const WIDTH: i64 = 250_000;
/// The shortest piece the strict drag keeps: one track width plus the default clearance.
const SHORT: i64 = WIDTH + crate::board::drc::DEFAULT_CLEARANCE_NM + 2;

fn mm(x: i64, y: i64) -> Point {
    Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 }
}

fn p(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// A trough on the routed fixture, clear of its parts: a diagonal leg down to a 10 mm
/// horizontal span and a diagonal leg back up. Returns the left leg, the span and the right leg.
fn trough() -> (Session, [Uuid; 3]) {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let points = [mm(30, 30), mm(34, 34), mm(44, 34), mm(48, 30)];
    s.apply(ADD_TRACKS, &json!({"layer":layer,"width_nm":WIDTH,"points":points,"expected_revision":s.revision()})).unwrap();
    let id = |a, b| view(&s).tracks().iter().find(|t| [t.start, t.end] == [a, b]).unwrap().id;
    let ids = [id(points[0], points[1]), id(points[1], points[2]), id(points[2], points[3])];
    (s, ids)
}

fn capture(s: &Session, span: Uuid, strict: bool) -> TrackDrag {
    TrackDrag::capture(view(s), &BTreeSet::from([span]), span).unwrap().with_strict_45(strict)
}

fn rows(paths: &[Replacement]) -> Vec<Value> {
    paths
        .iter()
        .map(|path| {
            let [start, bends @ .., end] = path.points.as_slice() else { panic!("expected a source path") };
            json!({"track":path.track,"start":start,"end":end,"bends":bends})
        })
        .collect()
}

/// The copper from the left leg's far end to the right leg's, with every leg octilinear,
/// longer than zero and joined to the next one.
fn route(paths: &[Replacement], [left, span, right]: [Uuid; 3]) -> Vec<Point> {
    let path = |id| paths.iter().find(|path| path.track == id).unwrap_or_else(|| panic!("missing path")).points.clone();
    let (left, span, right) = (path(left), path(span), path(right));
    assert_eq!(left.last(), span.first());
    assert_eq!(span.last(), right.first());
    let mut points = left;
    points.extend_from_slice(&span[1..]);
    points.extend_from_slice(&right[1..]);
    for leg in points.windows(2) {
        assert_ne!(leg[0], leg[1], "zero-length leg in {points:?}");
        assert!(Posture::Diagonal.allows(leg[0], leg[1]), "oblique leg in {points:?}");
    }
    points
}

/// Every bend along `points` turns by exactly 45°.
fn only_45_degree_bends(points: &[Point]) -> bool {
    points.windows(3).all(|bend| {
        let (ux, uy) = ((bend[1].x_nm - bend[0].x_nm).signum(), (bend[1].y_nm - bend[0].y_nm).signum());
        let (vx, vy) = ((bend[2].x_nm - bend[1].x_nm).signum(), (bend[2].y_nm - bend[1].y_nm).signum());
        ux * vx + uy * vy > 0 && (ux, uy) != (vx, vy)
    })
}

/// With the pickup near one end, the default drag keeps the span under the pointer and
/// squares that end. The strict drag slides both ends along the legs instead, whatever the
/// pointer does along the span.
#[test]
fn strict_drag_shortens_the_span_along_both_legs() {
    let (s, ids) = trough();
    let pickup = p(34_500_000, 34_000_000);
    let default = capture(&s, ids[1], false).paths_at((0, 3_000_000), true, pickup).unwrap();
    assert!(gained_square_corner(view(&s).tracks(), &default).is_some(), "{default:?}");

    let strict = capture(&s, ids[1], true);
    for offset in [(0, 3_000_000), (1_000_000, 3_000_000), (-700_000, 3_000_000)] {
        let paths = strict.paths_at(offset, true, pickup).unwrap();
        assert_eq!(route(&paths, ids), [mm(30, 30), mm(37, 37), mm(41, 37), mm(48, 30)], "{offset:?}");
        assert_eq!(gained_square_corner(view(&s).tracks(), &paths), None);
    }
    // Almost to zero: the legs stop one track width plus clearance apart.
    let hold = (10_000_000 - SHORT) / 2;
    let paths = strict.paths_at((0, hold + 100_000), true, pickup).unwrap();
    assert_eq!(route(&paths, ids), [mm(30, 30), p(34_000_000 + hold, 34_000_000 + hold), p(44_000_000 - hold, 34_000_000 + hold), mm(48, 30)]);
    assert!(strict.paths_at((0, 0), true, pickup).unwrap().is_empty());
}

/// Past the point where the legs would meet, the span keeps its shortest length and each leg
/// drops square to the span between two 45° bends. The committed copper is the preview.
#[test]
fn strict_drag_reshapes_a_collapsing_span_with_45_degree_bends() {
    let (mut s, ids) = trough();
    let paths = capture(&s, ids[1], true).paths_at((0, 7_000_000), true, mm(39, 34)).unwrap();
    let points = route(&paths, ids);
    // Where the span stops shortening, and where each leg leaves its line.
    let hold = (10_000_000 - SHORT) / 2;
    let turn = hold - SHORT;
    assert_eq!(
        points,
        [
            mm(30, 30),
            p(34_000_000 + turn, 34_000_000 + turn),
            p(34_000_000 + turn, 41_000_000 - SHORT),
            p(34_000_000 + hold, 41_000_000),
            p(44_000_000 - hold, 41_000_000),
            p(44_000_000 - turn, 41_000_000 - SHORT),
            p(44_000_000 - turn, 34_000_000 + turn),
            mm(48, 30)
        ]
    );
    assert_eq!(points[4].x_nm - points[3].x_nm, SHORT);
    assert!(only_45_degree_bends(&points));
    assert_eq!(gained_square_corner(view(&s).tracks(), &paths), None);

    let (target, revision) = (view(&s).target, s.revision());
    let before = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let params = json!({"board":target.board,"mode":"shove","strict_45":true,"tracks":rows(&paths),"expected_revision":revision});
    s.apply(RESHAPE_TRACKS, &params).unwrap();
    assert_eq!(s.revision(), revision + 1);
    let board = view(&s);
    let copper = board.copper().unwrap();
    let island = copper.tracks[&ids[1]];
    for leg in points.windows(2) {
        let placed = board.tracks().iter().find(|t| [t.start, t.end] == leg || [t.end, t.start] == leg).expect("each preview leg is placed");
        assert_eq!(copper.tracks[&placed.id], island);
    }
    let query = s.clearance_query_with_rules(target, &json!({})).unwrap();
    assert!(!query.exhaustive_pairs().decisions.iter().any(|d| d.clearance_violation || d.conflicting_nets));
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// Dragging toward the legs' far ends stops while a short piece of each leg remains, and
/// every farther pointer position gives that same shape.
#[test]
fn strict_drag_stops_before_a_leg_is_used_up() {
    let (s, ids) = trough();
    let strict = capture(&s, ids[1], true);
    let pickup = mm(39, 34);
    let room = 4_000_000 - SHORT;
    let last = strict.paths_at((0, -room), true, pickup).unwrap();
    let kept = 30_000_000 + SHORT;
    assert_eq!(route(&last, ids), [mm(30, 30), p(kept, kept), p(78_000_000 - kept, kept), mm(48, 30)]);
    for dy in [-room - 1, -4_000_000, -20_000_000] {
        assert_eq!(strict.paths_at((0, dy), true, pickup).unwrap(), last, "{dy}");
    }
}

/// A diagonal span between a horizontal and a vertical leg stays on whole nanometres, and
/// closing it toward the corner adds the 45° pairs instead of a square corner.
#[test]
fn strict_drag_keeps_a_diagonal_span_on_the_lattice() {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let points = [mm(30, 40), mm(36, 40), mm(40, 36), mm(40, 30)];
    s.apply(ADD_TRACKS, &json!({"layer":layer,"width_nm":WIDTH,"points":points,"expected_revision":s.revision()})).unwrap();
    let id = |a, b| view(&s).tracks().iter().find(|t| [t.start, t.end] == [a, b]).unwrap().id;
    let ids = [id(points[0], points[1]), id(points[1], points[2]), id(points[2], points[3])];
    let strict = capture(&s, ids[1], true);
    let pickup = mm(38, 38);
    // Away from the corner the chamfer grows along both legs.
    let wider = route(&strict.paths_at((-1_000_001, 0), true, pickup).unwrap(), ids);
    assert_eq!(wider, [mm(30, 40), p(35_000_000, 40_000_000), p(40_000_000, 35_000_000), mm(40, 30)]);
    // Toward and past the corner.
    let held = strict.paths_at((1_900_001, 1_900_001), true, pickup).unwrap();
    assert_eq!(route(&held, ids), [mm(30, 40), p(40_000_000 - SHORT, 40_000_000), p(40_000_000, 40_000_000 - SHORT), mm(40, 30)]);
    for push in [1_000_000, 1_900_001, 3_000_000] {
        let paths = strict.paths_at((push, push), true, pickup).unwrap();
        let points = route(&paths, ids);
        assert!(only_45_degree_bends(&points), "{push}: {points:?}");
        assert_eq!(gained_square_corner(view(&s).tracks(), &paths), None, "{push}");
        assert_eq!([points[0], points[points.len() - 1]], [mm(30, 40), mm(40, 30)]);
    }
}

/// `strict_45` refuses a requested shape with a new square corner and needs a Shove mode.
/// Without the flag the same request is placed as before.
#[test]
fn reshape_refuses_a_new_square_corner_only_in_strict_mode() {
    let (mut s, ids) = trough();
    let target = view(&s).target;
    let squared = capture(&s, ids[1], false).paths_at((0, 3_000_000), true, p(34_500_000, 34_000_000)).unwrap();
    let params = |mode: &str, strict: bool, s: &Session| {
        let mut params = json!({"board":target.board,"mode":mode,"tracks":rows(&squared),"expected_revision":s.revision()});
        if strict {
            params["strict_45"] = json!(true);
        }
        params
    };
    let revision = s.revision();
    let refused = s.apply(RESHAPE_TRACKS, &params("shove", true, &s)).unwrap_err();
    assert!(matches!(&refused, CommandError::InvalidParams(reason) if reason.contains("square corner")), "{refused:?}");
    for mode in [Some("highlight"), Some("walkaround"), None] {
        let mut request = params(mode.unwrap_or("shove"), true, &s);
        if mode.is_none() {
            request.as_object_mut().unwrap().remove("mode");
        }
        let refused = s.apply(RESHAPE_TRACKS, &request).unwrap_err();
        assert!(matches!(&refused, CommandError::InvalidParams(reason) if reason.contains("Shove")), "{mode:?}: {refused:?}");
    }
    assert_eq!(s.revision(), revision);
    s.apply(RESHAPE_TRACKS, &params("shove", false, &s)).unwrap();
    assert_eq!(s.revision(), revision + 1);
}

/// A pushed track counts too: a replacement that squares a track nobody grabbed is found,
/// and a square corner that only slides along its leg is not new.
#[test]
fn pushed_tracks_and_moved_square_corners_are_judged_by_their_corner_count() {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let add = |s: &mut Session, points: &[Point]| {
        s.apply(ADD_TRACKS, &json!({"layer":layer,"width_nm":WIDTH,"points":points,"expected_revision":s.revision()})).unwrap();
    };
    add(&mut s, &[mm(30, 50), mm(50, 50)]);
    add(&mut s, &[mm(30, 60), mm(30, 55), mm(40, 55)]);
    let board = view(&s);
    let id = |a, b| board.tracks().iter().find(|t| [t.start, t.end] == [a, b]).unwrap().id;
    let (rail, upright, level) = (id(mm(30, 50), mm(50, 50)), id(mm(30, 60), mm(30, 55)), id(mm(30, 55), mm(40, 55)));
    let pushed = |points: Vec<Point>| vec![Replacement { track: rail, points }];
    assert_eq!(
        gained_square_corner(board.tracks(), &pushed(vec![mm(30, 50), mm(38, 50), mm(38, 48), mm(42, 48), mm(42, 50), mm(50, 50)])),
        Some(rail)
    );
    assert_eq!(gained_square_corner(board.tracks(), &pushed(vec![mm(30, 50), mm(36, 50), mm(38, 48), mm(42, 48), mm(44, 50), mm(50, 50)])), None);
    let slid =
        [Replacement { track: upright, points: vec![mm(30, 60), mm(30, 57)] }, Replacement { track: level, points: vec![mm(30, 57), mm(40, 57)] }];
    assert_eq!(gained_square_corner(board.tracks(), &slid), None);
}

/// The check compares each track's corner count. Trading one square corner for another keeps
/// the count, and only a join at another track's end is a corner: an end that lands on the
/// middle of a track is not.
#[test]
fn corner_check_counts_per_track_and_only_joins_at_track_ends() {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    let add = |s: &mut Session, points: &[Point]| {
        s.apply(ADD_TRACKS, &json!({"layer":layer,"width_nm":WIDTH,"points":points,"expected_revision":s.revision()})).unwrap();
    };
    add(&mut s, &[mm(30, 50), mm(50, 50)]);
    add(&mut s, &[mm(30, 60), mm(30, 55), mm(40, 55)]);
    let board = view(&s);
    let id = |a, b| board.tracks().iter().find(|t| [t.start, t.end] == [a, b]).unwrap().id;
    let (rail, level) = (id(mm(30, 50), mm(50, 50)), id(mm(30, 55), mm(40, 55)));
    let moved = |track, points: Vec<Point>| vec![Replacement { track, points }];
    // The square join with the upright becomes a 45° bend and a square bend appears at (40, 53).
    assert_eq!(gained_square_corner(board.tracks(), &moved(level, vec![mm(30, 55), mm(32, 53), mm(40, 53), mm(40, 55)])), None);
    // A second square bend on the same track is one more than before.
    assert_eq!(gained_square_corner(board.tracks(), &moved(level, vec![mm(30, 55), mm(30, 53), mm(40, 53), mm(40, 55)])), Some(level));
    // Square to the level track: on its middle the rail gains nothing, at its end it gains a corner.
    assert_eq!(gained_square_corner(board.tracks(), &moved(rail, vec![mm(35, 55), mm(35, 45)])), None);
    assert_eq!(gained_square_corner(board.tracks(), &moved(rail, vec![mm(40, 55), mm(40, 45)])), Some(rail));
}

/// The interactive gesture retreats from a strict refusal as it does from blocking copper:
/// the prepared edit is the last shape without a new square corner, and committing it places
/// exactly the paths the preview shows.
#[test]
fn shove_cursor_lands_on_the_last_shape_without_a_new_square_corner() {
    let mut s = routed_fixture();
    let layer = copper_layers(&s)[0];
    // One end of the span has a 30° leg, which the strict slide does not cover, so the
    // ordinary geometry applies and squares the other end once the pickup runs off the span.
    let points = [mm(30, 30), mm(34, 34), mm(44, 34), p(50_000_000, 31_000_000)];
    s.apply(ADD_TRACKS, &json!({"layer":layer,"width_nm":WIDTH,"points":points,"expected_revision":s.revision()})).unwrap();
    let board = view(&s);
    let span = board.tracks().iter().find(|t| [t.start, t.end] == [points[1], points[2]]).unwrap().id;
    let target = board.target;
    let geometry = Arc::new(capture(&s, span, true));
    let pickup = p(34_500_000, 34_000_000);
    let wanted = (0, 3_000_000);
    let requested = geometry.paths_at(wanted, true, pickup).unwrap();
    assert!(gained_square_corner(board.tracks(), &requested).is_some(), "{requested:?}");

    let revision = s.revision();
    let context = s.copper_preparation(target).unwrap();
    let cursor = ShoveCursor { geometry: geometry.clone(), pickup, slide: true, target: wanted, previous_clear: (0, 0), pixel_nm: 10_000 };
    let params = json!({"board":target.board,"mode":"shove","strict_45":true,"tracks":rows(&requested),"expected_revision":revision});
    let mut job = s.prepare_shove_cursor_with(&context, &params, cursor).unwrap();
    for _ in 0..100_000 {
        if job.step(256) {
            break;
        }
    }
    let prepared = job.take_result().unwrap().expect("the search finished");
    let landing = prepared.shove_landing().expect("the cursor retreated");
    assert!(landing.offset.1 > 0 && landing.offset.1 < wanted.1, "{:?}", landing.offset);
    let preview = landing.paths.clone();
    assert_eq!(preview, geometry.paths_at(landing.offset, true, pickup).unwrap());
    assert_eq!(gained_square_corner(view(&s).tracks(), &preview), None);
    s.commit_copper_edit(prepared).unwrap();
    assert_eq!(s.revision(), revision + 1);
    let board = view(&s);
    for leg in preview.iter().flat_map(|path| path.points.windows(2)) {
        assert!(board.tracks().iter().any(|t| [t.start, t.end] == leg || [t.end, t.start] == leg), "preview leg {leg:?} was not placed");
    }
}
