//! `pcb.route_pair` through the shared command path. The fixture's parts, nets and pair are
//! authored with the ordinary commands, never by editing project files.
use super::*;
use crate::{
    CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR, SET_FOOTPRINT_TRANSFORM,
    board::{
        assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT},
        definition::basic_components,
        power::resolve_net_membership,
        track::tests::{copper_layers, view},
        update::INITIALIZE_BASELINE,
    },
    nets::{CREATE_PAIR, PROMOTE, State, new_pair_id},
    persistence::{decode_documents, encode_documents},
};
use std::sync::Arc;

pub(in crate::board::track) const MM: i64 = 1_000_000;

/// A point in whole nanometres.
pub(in crate::board::track) fn p(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// A board with a differential pair between two pairs of 0402 resistors, and a spare part.
pub(in crate::board::track) struct Fixture {
    pub(in crate::board::track) s: Session,
    pub(in crate::board::track) pair: Uuid,
    pub(in crate::board::track) layer: Uuid,
    /// Start pads, positive then negative: pad 2 (the right pad) of the parts at (5, 5) mm and
    /// (5, 7) mm.
    pub(in crate::board::track) start: [Value; 2],
    /// End pads, positive then negative: pad 1 (the left pad) of the parts at (25, 5) mm and
    /// (25, 7) mm.
    pub(in crate::board::track) end: [Value; 2],
    /// The spare part's footprint ID, placed at (15, 15) mm, off every route below.
    pub(in crate::board::track) spare: String,
}

/// Apply one command at the current revision.
pub(in crate::board::track) fn apply(s: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params).unwrap_or_else(|error| panic!("{command}: {error}"));
}

/// Five placed 0402 resistors on a two-layer board. Terminal 2 of the part at (5, 5) mm joins
/// terminal 1 of the part at (25, 5) mm (the positive net), and likewise one row lower at
/// y = 7 mm (the negative net); both nets are promoted and saved as one differential pair. The
/// spare part's terminal 1 joins terminal 1 of the part at (5, 5) mm on a third net.
pub(in crate::board::track) fn fixture() -> Fixture {
    fixture_on(2)
}

/// [`fixture`] on a board with this many copper layers.
fn fixture_on(layer_count: usize) -> Fixture {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let places = [(5 * MM, 5 * MM), (5 * MM, 7 * MM), (25 * MM, 5 * MM), (25 * MM, 7 * MM), (15 * MM, 15 * MM)];
    for index in 0..places.len() {
        apply(&mut s, PLACE_RESISTOR, json!({"x_nm":index as i64 * 10 * MM,"y_nm":0}));
    }
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let definition = basic_components("resistor-0402").unwrap();
    for ((_, component), (x_nm, y_nm)) in symbols.iter().zip(places) {
        let component = format!("component-{component}");
        apply(
            &mut s,
            ASSIGN_FOOTPRINT,
            json!({"component":component,"library":definition.library,"definition":definition.id,
                "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"}}),
        );
        apply(&mut s, PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":x_nm,"y_nm":y_nm}));
    }
    let terminal = |index: usize, number: &str| json!({"symbol":symbols[index].0,"terminal":number});
    apply(&mut s, CONNECT_PINS, json!({"from":terminal(0, "2"),"to":terminal(2, "1")}));
    apply(&mut s, CONNECT_PINS, json!({"from":terminal(1, "2"),"to":terminal(3, "1")}));
    // The spare part's pad 1 shares a third net with the unused left pad at (5, 5) mm.
    apply(&mut s, CONNECT_PINS, json!({"from":terminal(4, "1"),"to":terminal(0, "1")}));
    apply(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":layer_count,"resolve_existing_footprints":true}));
    apply(&mut s, INITIALIZE_BASELINE, json!({}));
    for index in [0, 1] {
        let anchor = terminal(index, "2");
        let revision = s.revision();
        s.apply(PROMOTE, &json!({"anchor":anchor,"expected_revision":revision})).unwrap();
    }
    let footprint_at = |s: &Session, at: (i64, i64)| view(s).footprints().find(|footprint| footprint.position == p(at.0, at.1)).unwrap().id;
    let pad = |s: &Session, at: (i64, i64), number: &str| json!({"footprint":footprint_at(s, at),"pad":number});
    let start = [pad(&s, places[0], "2"), pad(&s, places[1], "2")];
    let end = [pad(&s, places[2], "1"), pad(&s, places[3], "1")];
    let (positive, negative) = (net_of(&s, &start[0]), net_of(&s, &start[1]));
    let pair = new_pair_id().unwrap();
    apply(&mut s, CREATE_PAIR, json!({"pair":pair,"name":"USB_D","positive":positive,"negative":negative}));
    let layer = copper_layers(&s)[0];
    let spare = footprint_at(&s, places[4]);
    Fixture { s, pair, layer, start, end, spare }
}

/// The active net record of the pad at `address`.
fn net_of(s: &Session, address: &Value) -> Uuid {
    let board = view(s);
    let membership = board
        .footprints()
        .find(|footprint| footprint.id == address["footprint"])
        .and_then(|footprint| footprint.pads.into_iter().find(|pad| pad.number == address["pad"]))
        .and_then(|pad| pad.net_membership)
        .unwrap();
    let project = s.project().unwrap();
    project
        .net_registry
        .records
        .iter()
        .filter(|record| matches!(record.state, State::Active {}))
        .find(|record| {
            let target = ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net: record.id };
            matches!(resolve_net_membership(project, board, &target), Ok((resolved, _)) if resolved == membership)
        })
        .unwrap()
        .id
}

/// A route request along `centerline` at 0.2 mm width and 0.2 mm gap, from the start pads.
pub(in crate::board::track) fn request(f: &Fixture, centerline: &[Point]) -> Value {
    json!({"pair":f.pair,"layer":f.layer,"centerline":centerline,"width_nm":200_000,"gap_nm":200_000,
        "start_positive":f.start[0],"start_negative":f.start[1]})
}

/// Run the command at the current revision and return its reply or the refusal text.
pub(in crate::board::track) fn route(s: &mut Session, mut params: Value) -> Result<Value, String> {
    params["expected_revision"] = json!(s.revision());
    s.execute(ROUTE_PAIR, &params).map_err(|error| error.to_string())
}

/// Where a track meets the pad at `address` on the top copper layer.
fn pad_center(s: &Session, address: &Value) -> Point {
    let layer = copper_layers(s)[0];
    let footprint = view(s).footprints().find(|footprint| footprint.id == address["footprint"]).unwrap();
    footprint.pads.into_iter().find(|pad| pad.number == address["pad"]).and_then(|pad| pad.contact_on(layer)).unwrap()
}

/// A member's track vertices from the report.
fn points(report: &Value, member: &str) -> Vec<Point> {
    serde_json::from_value(report["route_pair"][member]["points"].clone()).unwrap()
}

/// The signed perpendicular distance of `c` from the line through `a` and `b`, positive on
/// the left looking from `a` to `b` on screen (y down).
fn from_line(a: Point, b: Point, c: Point) -> f64 {
    let (dx, dy) = ((b.x_nm - a.x_nm) as f64, (b.y_nm - a.y_nm) as f64);
    let length = dx.hypot(dy);
    ((c.x_nm - a.x_nm) as f64 * dy - (c.y_nm - a.y_nm) as f64 * dx) / length
}

/// A straight pair between two pairs of 0402 pads: both tracks fan in from their start pads in
/// a straight, a diagonal and a straight leg, run 0.4 mm apart center to center and fan out to their end
/// pads. The routed length `pcb.measure_routes` reports is the track's own length. One Undo
/// removes both tracks, and the routed board saves and reopens unchanged.
#[test]
fn routes_a_straight_pair_between_two_pad_pairs() {
    let mut f = fixture();
    let before = f.s.snapshot().unwrap();
    let revision = f.s.revision();
    let mut params = request(&f, &[p(7 * MM, 6 * MM), p(23 * MM, 6 * MM)]);
    params["end_positive"] = f.end[0].clone();
    params["end_negative"] = f.end[1].clone();
    let reply = route(&mut f.s, params).unwrap();
    assert_eq!(f.s.revision(), revision + 1, "one route is one edit");
    assert_eq!(reply["revision"], revision + 1);
    let report = &reply["route_pair"];
    assert_eq!(report["dry_run"], false);
    assert_eq!(report["pitch_nm"], 400_000);
    assert_eq!(report["clearance_nm"], 200_000);
    assert_eq!(report["positive_side"], "left", "the positive pads are above the centerline");
    assert_eq!(report["coupled"]["centerline_nm"], 16 * MM);
    assert_eq!(report["coupled"]["gap_nm"], json!({"min":200_000,"max":200_000}));
    let fan = (800_000. * std::f64::consts::SQRT_2 + 675_000.).round() as i64;
    for member in ["positive", "negative"] {
        let row = &report[member];
        assert_eq!(row["coupled_nm"], 16 * MM, "{member}");
        assert_eq!(row["fan_in_nm"], json!({"start":fan,"end":fan}), "{member}");
        assert_eq!(row["length_nm"], 16 * MM + 2 * fan, "{member}");
        assert_eq!(row["track_ids"].as_array().unwrap().len(), 7, "{member}: three fan legs at each end and the coupled run");
        assert_eq!(row["routed"]["path"]["status"], "measured", "{member}: {}", row["routed"]);
        assert!((row["routed"]["path"]["length_nm"].as_i64().unwrap() - row["length_nm"].as_i64().unwrap()).abs() <= 2, "{member}: {row}");
    }
    assert_eq!(points(&reply, "positive")[0], p(5_525_000, 5 * MM));
    assert_eq!(points(&reply, "positive")[3], p(7 * MM, 5_800_000));
    assert_eq!(points(&reply, "negative")[3], p(7 * MM, 6_200_000));
    assert_eq!(report["skew_nm"], 0);
    assert_eq!(view(&f.s).tracks().len(), 14);

    let saved = encode_documents(f.s.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.board.tracks, f.s.project().unwrap().board.tracks, "save and reopen keep both tracks");
    assert_eq!(encode_documents(reopened).unwrap(), saved);

    f.s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(f.s.project().unwrap().board.tracks, before.board.tracks, "one Undo removes both tracks");
}

/// A 90° bend made of two 45° corners keeps the tracks exactly one pitch apart on every
/// segment: the inner and the outer track each stay one half pitch from the centerline.
#[test]
fn a_bend_of_two_forty_five_degree_corners_keeps_the_gap() {
    let mut f = fixture();
    let centerline = [p(7 * MM, 6 * MM), p(12 * MM, 6 * MM), p(14 * MM, 8 * MM), p(14 * MM, 12 * MM)];
    let req = request(&f, &centerline);
    let reply = route(&mut f.s, req).unwrap();
    let gap = &reply["route_pair"]["coupled"]["gap_nm"];
    assert!(gap["min"].as_i64() >= Some(200_000) && gap["max"].as_i64() <= Some(200_002), "{reply}");
    let (positive, negative) = (points(&reply, "positive"), points(&reply, "negative"));
    // Without end pads the coupled run is the last four vertices of each track.
    let (positive, negative) = (&positive[positive.len() - 4..], &negative[negative.len() - 4..]);
    for (segment, line) in centerline.windows(2).enumerate() {
        for end in [segment, segment + 1] {
            let outer = from_line(line[0], line[1], positive[end]);
            let inner = -from_line(line[0], line[1], negative[end]);
            for distance in [outer, inner] {
                assert!((199_999.99..200_002.).contains(&distance), "segment {segment}: {distance} nm from the centerline");
            }
        }
        let apart = from_line(negative[segment], negative[segment + 1], positive[segment]);
        assert!((399_999.5..400_003.).contains(&apart), "segment {segment}: tracks {apart} nm apart");
    }
    let report = &reply["route_pair"];
    assert!(report["positive"]["coupled_nm"].as_i64() > report["negative"]["coupled_nm"].as_i64(), "the outer track is longer");
}

/// With a corner radius both tracks of each bend turn about one centre, the inner one at that
/// radius, so the gap stays constant; the lengths count the arcs. A second pair route, on a board
/// that now has arcs, works too, and the whole route is one undo step.
#[test]
fn a_corner_radius_bends_both_tracks_about_one_centre() {
    let mut f = fixture();
    let before = f.s.snapshot().unwrap();
    let centerline = [p(7 * MM, 6 * MM), p(12 * MM, 6 * MM), p(14 * MM, 8 * MM), p(14 * MM, 12 * MM)];
    let mut params = request(&f, &centerline);
    params["dry_run"] = json!(true);
    let sharp = route(&mut f.s, params).unwrap();
    let mut params = request(&f, &centerline);
    params["corner_radius_nm"] = json!(MM);
    let revision = f.s.revision();
    let reply = route(&mut f.s, params).unwrap();
    assert_eq!(f.s.revision(), revision + 1);
    let report = &reply["route_pair"];
    let gap = &report["coupled"]["gap_nm"];
    assert!(gap["min"].as_i64() >= Some(200_000) && gap["max"].as_i64() <= Some(200_010), "{reply}");

    let arcs = f.s.project().unwrap().board.arcs.clone();
    assert_eq!(arcs.len(), 8, "two bends and the two corners at the start pad, on both tracks");
    let arc = |member: &str, bend: usize| {
        let id = &report[member]["arc_ids"][bend];
        arcs.iter().find(|arc| json!(arc.id) == *id).unwrap()
    };
    // The route turns right, towards the negative track, which is the inner one.
    for bend in 0..2 {
        let (outer, inner) = (arc("positive", bend), arc("negative", bend));
        assert_eq!(outer.center, inner.center);
        let radius = |arc: &crate::board::arc::ArcTrack| (arc.radius_squared_nm2().unwrap() as f64).sqrt();
        assert!((radius(inner) - 1e6).abs() < 2., "{inner:?}");
        assert!((radius(outer) - 1.4e6).abs() < 10., "{outer:?}");
    }
    for member in ["positive", "negative"] {
        let row = &report[member];
        let (path, corners) = (points(&reply, member), points(&sharp, member));
        assert_eq!(path.len(), corners.len(), "the path keeps its corners");
        // The step at the pad is longer with its arcs; the route after it is the same.
        assert!(path.iter().zip(&corners).skip(4).all(|(a, b)| geometry::distance(*a, *b) < 10.), "{path:?} {corners:?}");
        let tracks: f64 =
            f.s.project()
                .unwrap()
                .board
                .tracks
                .iter()
                .filter(|track| row["track_ids"].as_array().unwrap().contains(&json!(track.id)))
                .map(|track| geometry::distance(track.start, track.end))
                .sum();
        let curved: i64 = (0..4).map(|bend| arc(member, bend).length_nm().unwrap()).sum();
        let length = row["length_nm"].as_i64().unwrap();
        assert!((tracks + curved as f64 - length as f64).abs() < 4., "{member}: {tracks} + {curved} is not {length}");
        assert!(length < sharp["route_pair"][member]["length_nm"].as_i64().unwrap());
        assert_eq!(row["arcs"].as_array().unwrap().len(), 4);
    }
    assert_eq!(decode_documents(&encode_documents(f.s.snapshot().unwrap()).unwrap()).unwrap().board.arcs, arcs, "the arcs are saved");

    // Extend the pair from its own pads again: the board now holds arcs.
    let mut params = request(&f, &[p(7 * MM, 6 * MM), p(9 * MM, 6 * MM)]);
    params["dry_run"] = json!(true);
    route(&mut f.s, params).unwrap();
    f.s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(f.s.snapshot().unwrap().board, before.board);
}

/// Two short steps sideways are rounded like long ones: rounding to whole nanometres turns a short
/// segment enough to look askew beside its partner. Only a step too short for the radius is refused.
#[test]
fn a_short_shift_sideways_is_rounded() {
    let mut f = fixture();
    let mut shift = |step: i64, radius: i64| {
        let mut params = request(&f, &[p(7 * MM, 6 * MM), p(10 * MM, 6 * MM), p(10 * MM + step, 6 * MM + step), p(14 * MM, 6 * MM + step)]);
        params["corner_radius_nm"] = json!(radius);
        params["dry_run"] = json!(true);
        route(&mut f.s, params)
    };
    for step in (430_000..1_500_000).step_by(37_001) {
        let reply = shift(step, 500_000).unwrap_or_else(|error| panic!("{step} nm: {error}"));
        assert_eq!(reply["route_pair"]["positive"]["arcs"].as_array().unwrap().len(), 4, "{step} nm");
        let gap = &reply["route_pair"]["coupled"]["gap_nm"];
        assert!(gap["min"].as_i64() >= Some(200_000) && gap["max"].as_i64() <= Some(200_010), "{step} nm: {gap}");
    }
    // However short the step, the reason is the radius, and the radius named does fit.
    for (step, radius) in [(150_000, 500_000), (200_000, 1_000_000), (250_000, 1_000_000), (300_000, 500_000), (400_000, 2_000_000)] {
        let error = shift(step, radius).unwrap_err();
        assert!(error.contains("does not fit"), "{step} nm at {radius} nm: {error}");
        let largest = error.split("fits there is about ").nth(1).and_then(|rest| rest.split(' ').next()).and_then(|nm| nm.parse::<i64>().ok());
        match largest.filter(|largest| *largest > 100_000) {
            Some(largest) => drop(shift(step, largest - 1_000).unwrap_or_else(|error| panic!("{step} nm at {largest} nm: {error}"))),
            None => assert!(step < 300_000, "{step} nm has room for an arc: {error}"),
        }
    }
}

/// A centerline point that the line runs straight through is no bend: the arc before it may reach
/// past it, and the tracks are the same as without it. Clicking once on the way makes such a point.
#[test]
fn a_point_on_a_straight_run_leaves_room_for_the_arc_before_it() {
    let mut f = fixture();
    let mut path = |middle: &[Point]| {
        let mut centerline = vec![p(7 * MM, 6 * MM), p(10 * MM, 6 * MM)];
        centerline.extend_from_slice(middle);
        centerline.push(p(13 * MM, 9 * MM));
        let mut params = request(&f, &centerline);
        params["corner_radius_nm"] = json!(MM);
        params["dry_run"] = json!(true);
        let reply = route(&mut f.s, params).unwrap_or_else(|error| panic!("{middle:?}: {error}"));
        (points(&reply, "positive"), points(&reply, "negative"), reply["route_pair"]["positive"]["length_nm"].clone())
    };
    let whole = path(&[]);
    for step in [50_000, 300_000, 351_000, 352_000, 400_000, 2 * MM] {
        assert_eq!(path(&[p(10 * MM + step, 6 * MM + step)]), whole, "{step} nm");
    }
    assert_eq!(path(&[p(10 * MM + 50_000, 6 * MM + 50_000), p(11 * MM, 7 * MM)]), whole);
}

/// A step sideways keeps its direction: two opposite arcs, each with the full radius, meet where the
/// step is small, and a larger one has a straight 45° part between them. The gap is constant, the
/// whole length is counted and the route goes on in the direction it came.
#[test]
fn a_sideways_step_keeps_the_direction_and_the_radius() {
    let mut f = fixture();
    let before = f.s.snapshot().unwrap();
    let radius = 500_000;
    for (sideways, early) in [(50_000, true), (100_000, false), (-200_000, true), (350_000, false), (1_500_000, true)] {
        let ahead = super::step_ahead(sideways, 400_000, radius);
        assert!(ahead < 2_600_000);
        for spare in [0, 700_000] {
            let end = p(10 * MM + ahead + spare, 6 * MM + sideways);
            let mut params = request(&f, &[p(7 * MM, 6 * MM), p(10 * MM, 6 * MM), end, p(end.x_nm + MM, end.y_nm)]);
            params["corner_radius_nm"] = json!(radius);
            params["sideways_steps"] = json!([{"at":1,"early":early}]);
            let reply = route(&mut f.s, params).unwrap_or_else(|error| panic!("{sideways} nm: {error}"));
            let report = &reply["route_pair"];
            let gap = &report["coupled"]["gap_nm"];
            assert!(gap["min"].as_i64() >= Some(200_000) && gap["max"].as_i64() <= Some(200_010), "{sideways}: {gap}");
            let board = &f.s.project().unwrap().board;
            for member in ["positive", "negative"] {
                let lengths = [&report[member]["routed"]["net_length_nm"], &report[member]["length_nm"]].map(|nm| nm.as_i64().unwrap());
                assert!(lengths[0].abs_diff(lengths[1]) <= 2, "{sideways}: {reply}");
                let ids = report[member]["arc_ids"].as_array().unwrap();
                // The arcs at the pad come after the ones both tracks share.
                let arcs: Vec<_> = ids.iter().take(2).map(|id| board.arcs.iter().find(|arc| json!(arc.id) == *id).unwrap()).collect();
                assert_eq!(ids.len(), 4, "{sideways}");
                assert_ne!(arcs[0].direction, arcs[1].direction);
                for arc in arcs {
                    let turned = (arc.radius_squared_nm2().unwrap() as f64).sqrt();
                    assert!(turned > radius as f64 - 3., "{sideways}: {turned}");
                }
                let tracks = report[member]["track_ids"].as_array().unwrap();
                for id in tracks {
                    let track = board.tracks.iter().find(|track| json!(track.id) == *id).unwrap();
                    assert!(geometry::distance(track.start, track.end) > 100., "{sideways}: a sliver is left, {track:?}");
                }
            }
            f.s.apply("edit.undo", &json!({})).unwrap();
            assert_eq!(f.s.snapshot().unwrap().board, before.board);
        }
        let near = p(10 * MM + ahead - 100, 6 * MM + sideways);
        let mut params = request(&f, &[p(7 * MM, 6 * MM), p(10 * MM, 6 * MM), near]);
        params["corner_radius_nm"] = json!(radius);
        params["sideways_steps"] = json!([{"at":1}]);
        let error = route(&mut f.s, params).unwrap_err();
        assert!(error.contains(&format!("needs {ahead} nm ahead")), "{error}");
    }
    let mut params = request(&f, &[p(7 * MM, 6 * MM), p(10 * MM, 6 * MM), p(14 * MM, 6_300_000)]);
    params["sideways_steps"] = json!([{"at":1},{"at":2}]);
    assert!(route(&mut f.s, params.clone()).unwrap_err().contains("no point after it"));
    // Without a radius the step is a 45° leg.
    params["sideways_steps"] = json!([{"at":1}]);
    params["dry_run"] = json!(true);
    let reply = route(&mut f.s, params).unwrap();
    assert!(reply["route_pair"]["positive"]["arcs"].as_array().is_none_or(Vec::is_empty), "{reply}");
}

/// Whole nanometres turn the short leg of a small step, the more the smaller it is. Such a step is
/// still taken, keeps the clearance and leaves no sliver between its arcs.
#[test]
fn a_tiny_sideways_step_is_rounded_too() {
    let mut f = fixture();
    for radius in [100_000, 500_000, 1_234_567, 3 * MM] {
        for sideways in [1_000, 2_540, 5_001, 10_000, 25_400, 50_800, 63_500, 127_000, -12_700, -33_333] {
            let end = p(10 * MM + 3 * MM, 6 * MM + sideways);
            let mut params = request(&f, &[p(7 * MM, 6 * MM), p(10 * MM, 6 * MM), end, p(end.x_nm + MM, end.y_nm)]);
            params["corner_radius_nm"] = json!(radius);
            params["sideways_steps"] = json!([{"at":1}]);
            let reply = route(&mut f.s, params).unwrap_or_else(|error| panic!("{sideways} nm at {radius} nm: {error}"));
            let report = &reply["route_pair"];
            assert!(report["coupled"]["gap_nm"]["min"].as_i64() >= Some(200_000), "{sideways} nm at {radius} nm: {report}");
            for member in ["positive", "negative"] {
                // The steps beside the pads have arcs of their own, all before 9 mm.
                let arcs = report[member]["arcs"].as_array().unwrap().iter();
                let step = arcs.filter(|arc| arc["corner"]["x_nm"].as_i64() > Some(9 * MM)).count();
                assert_eq!(step, 2, "{sideways} nm at {radius} nm: {report}");
                let ids = report[member]["track_ids"].as_array().unwrap();
                for track in f.s.project().unwrap().board.tracks.iter().filter(|track| ids.contains(&json!(track.id))) {
                    assert!(geometry::distance(track.start, track.end) > 200., "{sideways} nm at {radius} nm: {track:?}");
                }
            }
            f.s.apply("edit.undo", &json!({})).unwrap();
        }
    }
}

/// A centerline that starts and ends midway between the pads: each track leaves its pad straight
/// until it is off the pad, steps onto its line at 45°, and the pair closes in only after that.
#[test]
fn tracks_leave_pads_straight_when_the_centerline_starts_between_them() {
    let mut f = fixture();
    let mut params = request(&f, &[p(5_525_000, 6 * MM), p(24_475_000, 6 * MM)]);
    params["end_positive"] = f.end[0].clone();
    params["end_negative"] = f.end[1].clone();
    let reply = route(&mut f.s, params).unwrap();
    for (member, row) in [("positive", 5 * MM), ("negative", 7 * MM)] {
        let path = points(&reply, member);
        assert_eq!(path.len(), 6, "{member}: {path:?}");
        assert_eq!((path[0], path[5]), (p(5_525_000, row), p(24_475_000, row)), "{member}");
        // The 0402 land reaches past its centre, and the step is as long as it is wide.
        assert!(path[1].y_nm == row && (100_000..600_000).contains(&(path[1].x_nm - path[0].x_nm)), "{member}: {path:?}");
        assert_eq!(path[2].x_nm - path[1].x_nm, 800_000, "{member}: {path:?}");
        assert_eq!((path[2].y_nm - row).abs(), 800_000, "{member}: {path:?}");
        assert_eq!(path[3].y_nm, path[2].y_nm, "{member}");
        assert_eq!(path[1].x_nm - path[0].x_nm, path[5].x_nm - path[4].x_nm, "{member}: both ends alike");
        let row = &reply["route_pair"][member];
        assert_eq!(row["routed"]["path"]["status"], "measured", "{member}: {row}");
    }
    assert_eq!(reply["route_pair"]["skew_nm"], 0);
    let gap = &reply["route_pair"]["coupled"]["gap_nm"];
    assert_eq!(*gap, json!({"min":200_000,"max":200_000}));
}

/// With a corner radius the steps from the pads onto the pair's lines are arcs too: no sharp joint is
/// left anywhere, each track still leaves its pad straight, and the lengths count the arcs.
#[test]
fn the_steps_at_the_pads_are_rounded_with_the_route() {
    let mut f = fixture();
    for radius in [300_000, MM, 2 * MM, 6 * MM] {
        let mut params = request(&f, &[p(5_525_000, 6 * MM), p(24_475_000, 6 * MM)]);
        params["end_positive"] = f.end[0].clone();
        params["end_negative"] = f.end[1].clone();
        params["corner_radius_nm"] = json!(radius);
        let reply = route(&mut f.s, params).unwrap_or_else(|error| panic!("{radius} nm: {error}"));
        let report = &reply["route_pair"];
        let board = &f.s.project().unwrap().board;
        for (member, row) in [("positive", 5 * MM), ("negative", 7 * MM)] {
            let report = &report[member];
            assert_eq!(report["routed"]["path"]["status"], "measured", "{radius} nm: {report}");
            let tracks: Vec<_> = board.tracks.iter().filter(|track| report["track_ids"].as_array().unwrap().contains(&json!(track.id))).collect();
            let arcs: Vec<_> = board.arcs.iter().filter(|arc| report["arc_ids"].as_array().unwrap().contains(&json!(arc.id))).collect();
            assert_eq!(arcs.len(), 4, "{radius} nm: {report}");
            assert!(!crate::board::round_corners::has_sharp_joint(&tracks), "{radius} nm: {report}");
            for arc in &arcs {
                let turned = (arc.radius_squared_nm2().unwrap() as f64).sqrt();
                assert!((turned - radius as f64).abs() < 3., "{radius} nm: {turned}");
            }
            let exit = tracks.iter().find(|track| track.start == p(5_525_000, row)).unwrap();
            assert!(exit.end.y_nm == row && exit.end.x_nm - exit.start.x_nm > 100_000, "{exit:?}");
            let nm = |value: &serde_json::Value| value.as_i64().unwrap();
            assert!(nm(&report["length_nm"]).abs_diff(nm(&report["routed"]["net_length_nm"])) <= 3, "{report}");
            let parts = nm(&report["coupled_nm"]) + nm(&report["fan_in_nm"]["start"]) + nm(&report["fan_in_nm"]["end"]);
            assert!(parts.abs_diff(nm(&report["length_nm"])) <= 3, "{report}");
        }
        assert_eq!(report["skew_nm"], 0);
        f.s.apply("edit.undo", &json!({})).unwrap();
    }
}

/// Little room at a pad gives a smaller radius there, and too little a sharp corner. The route is
/// never refused for it, and its own bends keep the radius asked for.
#[test]
fn little_room_at_a_pad_takes_a_smaller_radius_there() {
    let mut f = fixture();
    let mut radii = |first_leg: i64| {
        let corner = 5_525_000 + first_leg;
        let mut params = request(&f, &[p(5_525_000, 6 * MM), p(corner, 6 * MM), p(corner + 3 * MM, 9 * MM)]);
        params["corner_radius_nm"] = json!(MM);
        let reply = route(&mut f.s, params).unwrap_or_else(|error| panic!("{first_leg} nm: {error}"));
        let ids = reply["route_pair"]["positive"]["arc_ids"].clone();
        let board = &f.s.project().unwrap().board;
        let radii: Vec<f64> = ids
            .as_array()
            .unwrap()
            .iter()
            .map(|id| (board.arcs.iter().find(|arc| json!(arc.id) == *id).unwrap().radius_squared_nm2().unwrap() as f64).sqrt())
            .collect();
        f.s.apply("edit.undo", &json!({})).unwrap();
        radii
    };
    let roomy = radii(6 * MM);
    assert!(roomy.len() == 3 && roomy[0] > 1_399_000. && (roomy[1] - 1_000_000.).abs() < 3., "{roomy:?}");
    let tight = radii(2_200_000);
    assert!(tight.len() == 3 && tight[0] == roomy[0] && (100_000. ..990_000.).contains(&tight[1]), "{tight:?}");
    let none = radii(1_700_000);
    assert_eq!(none, roomy[..1]);
}

/// A radius the bends have no room for, or one below half the track width, is refused, and so is
/// an arc that would cut the corner into other copper. Nothing changes.
#[test]
fn a_corner_radius_that_does_not_fit_is_refused() {
    let mut f = fixture();
    let before = f.s.snapshot().unwrap();
    let centerline = [p(7 * MM, 6 * MM), p(12 * MM, 6 * MM), p(14 * MM, 8 * MM), p(14 * MM, 12 * MM)];
    let mut refused = |radius: i64| {
        let mut params = request(&f, &centerline);
        params["corner_radius_nm"] = json!(radius);
        route(&mut f.s, params).unwrap_err()
    };
    let error = refused(20 * MM);
    assert!(error.contains("does not fit") && error.contains("largest radius that fits there"), "{error}");
    let error = refused(99_999);
    assert!(error.contains("less than half the 200000 nm track width"), "{error}");
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));

    // The spare part stands inside the bend: clear of the sharp corner, but not of a wide arc.
    let spare = f.spare.clone();
    apply(&mut f.s, SET_FOOTPRINT_TRANSFORM, json!({"footprint":spare,"x_nm":17_000_000,"y_nm":8_500_000,"rotation":0}));
    let bend = [p(7 * MM, 6 * MM), p(19 * MM, 6 * MM), p(19 * MM, 16 * MM)];
    let params = request(&f, &bend);
    let mut sharp = params.clone();
    sharp["dry_run"] = json!(true);
    route(&mut f.s, sharp).unwrap();
    let mut wide = params;
    wide["corner_radius_nm"] = json!(8 * MM);
    let error = route(&mut f.s, wide).unwrap_err();
    assert!(error.contains("clearance"), "{error}");
}

/// Arcs have whole-nanometre centres and ends. Whatever the radius and the turn, that never brings
/// a pair whose gap is exactly the clearance inside it.
#[test]
fn a_rounded_pair_keeps_a_gap_equal_to_the_clearance() {
    let mut f = fixture();
    for step in [2 * MM, 2 * MM + 12_345, 3 * MM + 1] {
        for down in [1, -1] {
            let (a, b) = (p(12 * MM, 6 * MM), p(12 * MM + step, 6 * MM + down * step));
            for radius in [500_000, 777_777, MM, 1_234_567, 1_800_001] {
                let mut params = request(&f, &[p(7 * MM, 6 * MM), a, b, p(b.x_nm, b.y_nm + down * 4 * MM)]);
                params["corner_radius_nm"] = json!(radius);
                params["dry_run"] = json!(true);
                let reply = route(&mut f.s, params).unwrap_or_else(|error| panic!("{radius} nm, {step} nm, {down}: {error}"));
                assert!(reply["route_pair"]["coupled"]["gap_nm"]["min"].as_i64() >= Some(200_000), "{reply}");
            }
        }
    }
}

/// A gap below the clearance between the pair's nets is refused before any geometry.
#[test]
fn refuses_a_gap_below_the_clearance_between_the_nets() {
    let mut f = fixture();
    let revision = f.s.revision();
    let mut params = request(&f, &[p(7 * MM, 6 * MM), p(23 * MM, 6 * MM)]);
    params["gap_nm"] = json!(150_000);
    let error = route(&mut f.s, params).unwrap_err();
    assert!(error.contains("gap_nm 150000 is below the 200000 nm clearance"), "{error}");
    assert_eq!(f.s.revision(), revision);
}

/// Start pads closer together than the tracks' clearance allows beside them: the tracks leave the pads
/// straight and converge next to the coupled run, which starts a little beyond them, instead of
/// passing the partner's pad on a diagonal. The board then passes DRC.
#[test]
fn tracks_leave_close_pads_straight_and_converge_farther_out() {
    let mut f = fixture();
    let negative = view(&f.s).footprints().find(|footprint| footprint.position == p(5 * MM, 7 * MM)).unwrap().id;
    apply(&mut f.s, SET_FOOTPRINT_TRANSFORM, json!({"footprint":negative,"x_nm":5 * MM,"y_nm":5_762_000,"rotation":0}));
    let pads: Vec<Point> = f.start.iter().map(|address| pad_center(&f.s, address)).collect();
    let (x, y) = (pads[0].x_nm, (pads[0].y_nm + pads[1].y_nm) / 2);
    let mut req = request(&f, &[p(x + 600_000, y), p(x + 8 * MM, y)]);
    req["width_nm"] = json!(250_000);
    // The pads themselves now lie closer than the clearance, which the tracks add nothing to.
    let clearance = |f: &Fixture| {
        let report = view(&f.s).check_design(crate::board::drc::Rules::default());
        let found = report.violations.iter().filter(|violation| violation.kind == crate::board::drc::Kind::Clearance);
        found.map(|violation| violation.message.clone()).collect::<Vec<_>>()
    };
    let before = clearance(&f);
    let reply = route(&mut f.s, req).unwrap();
    for (member, pad) in ["positive", "negative"].into_iter().zip(&pads) {
        let track = points(&reply, member);
        assert_eq!((track[0], track[1].y_nm), (*pad, pad.y_nm), "{member} leaves its pad straight: {track:?}");
    }
    assert_eq!(clearance(&f), before);
}

/// `start_converge` chooses where the tracks turn towards each other, even when the other way
/// would also be clear.
#[test]
fn the_tracks_converge_where_asked() {
    let mut f = fixture();
    let pads: Vec<Point> = f.start.iter().map(|address| pad_center(&f.s, address)).collect();
    let (x, y) = (pads[0].x_nm, (pads[0].y_nm + pads[1].y_nm) / 2);
    for (converge, diagonal_first) in [("pads", true), ("pair", false)] {
        let mut req = request(&f, &[p(x + 2 * MM, y), p(x + 8 * MM, y)]);
        req["start_converge"] = json!(converge);
        req["dry_run"] = json!(true);
        let reply = route(&mut f.s, req).unwrap();
        for member in ["positive", "negative"] {
            let track = points(&reply, member);
            // Converging at the pads, the 45° leg starts within the first half of the way to the
            // centerline; a straight way out of the pad copper may come before it.
            let diagonal = track.windows(2).position(|leg| leg[0].x_nm != leg[1].x_nm && leg[0].y_nm != leg[1].y_nm).unwrap();
            assert_eq!(2 * (track[diagonal].x_nm - track[0].x_nm) < x + 2 * MM - track[0].x_nm, diagonal_first, "{converge} {member}: {track:?}");
        }
    }
    let mut req = request(&f, &[p(x + 2 * MM, y), p(x + 8 * MM, y)]);
    req["start_converge"] = json!("middle");
    assert!(route(&mut f.s, req).unwrap_err().contains("pads or pair"));
}

/// Without a named convergence, copper in the way of the step out past the pad and of the 45° leg
/// next to the pads makes the track converge next to the coupled run instead of being refused.
#[test]
fn an_obstructed_way_out_converges_next_to_the_pair() {
    let mut f = fixture();
    let pads: Vec<Point> = f.start.iter().map(|address| pad_center(&f.s, address)).collect();
    let (x, y) = (pads[0].x_nm, (pads[0].y_nm + pads[1].y_nm) / 2);
    let project = f.s.project().unwrap();
    let net = project.differential_pairs()[0].negative;
    let target = json!({"kind":"persistent","project":project.id,"scope":project.net_scope(),"net":net});
    let at = p(x + 800_000, pads[0].y_nm + 600_000);
    apply(&mut f.s, crate::ADD_VIA, json!({"at":at,"target":target,"via_diameter_nm":500_000,"via_drill_nm":250_000}));
    let mut req = request(&f, &[p(x + 2 * MM, y), p(x + 8 * MM, y)]);
    req["dry_run"] = json!(true);
    let reply = route(&mut f.s, req).unwrap();
    let track = points(&reply, "positive");
    assert_eq!((track[0], track[1].y_nm), (pads[0], pads[0].y_nm), "{track:?}");
    assert!(track[1].x_nm - pads[0].x_nm > MM, "the 45° leg is next to the coupled run: {track:?}");
}

/// Foreign copper on the way is refused and named, with the board unchanged.
#[test]
fn refuses_and_names_a_foreign_obstacle() {
    let mut f = fixture();
    let spare = f.spare.clone();
    apply(&mut f.s, SET_FOOTPRINT_TRANSFORM, json!({"footprint":spare,"x_nm":15 * MM,"y_nm":6 * MM,"rotation":0}));
    let reference = view(&f.s).footprints().find(|footprint| footprint.id == spare).unwrap().reference.to_string();
    let before = f.s.snapshot().unwrap();
    let req = request(&f, &[p(7 * MM, 6 * MM), p(23 * MM, 6 * MM)]);
    let error = route(&mut f.s, req).unwrap_err();
    assert!(error.contains("track would") && error.contains(&format!("of {reference}")), "{error}");
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
}

/// A start pad on the other member's net is refused, naming the parameter and both nets.
#[test]
fn refuses_pads_off_the_pairs_nets() {
    let mut f = fixture();
    let mut params = request(&f, &[p(7 * MM, 6 * MM), p(23 * MM, 6 * MM)]);
    params["start_positive"] = f.start[1].clone();
    params["start_negative"] = f.start[0].clone();
    let error = route(&mut f.s, params).unwrap_err();
    assert!(error.contains("start_positive") && error.contains("not the pair's positive net"), "{error}");
}

/// Preview and commit both refuse when a start or end address could mean more than one land.
#[test]
fn refuses_ambiguous_pair_pad_addresses() {
    for (number, parameter) in [("2", "start_positive"), ("1", "end_positive")] {
        let mut f = fixture();
        let mut project = f.s.snapshot().unwrap();
        let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
        let key = basic_components("resistor-0402").unwrap().key();
        let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
        let mut duplicate = definition.pads.iter().find(|pad| pad.number == number).unwrap().clone();
        duplicate.center.y_nm += MM;
        definition.pads.push(duplicate);
        f.s.open_snapshot(project);

        let mut params = request(&f, &[p(7 * MM, 6 * MM), p(23 * MM, 6 * MM)]);
        params["end_positive"] = f.end[0].clone();
        params["end_negative"] = f.end[1].clone();
        let before = f.s.snapshot().unwrap();
        let revision = f.s.revision();
        for dry_run in [true, false] {
            params["dry_run"] = json!(dry_run);
            let error = route(&mut f.s, params.clone()).unwrap_err();
            assert!(error.contains(parameter) && error.contains("has multiple lands"), "{error}");
            assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
            assert_eq!(f.s.revision(), revision);
        }
    }
}

/// A point on the copper names one of several lands with the same number: the track starts or ends
/// there. The point a refusal lists works, and a point beside every land is refused.
#[test]
fn a_point_names_one_of_several_lands() {
    for (number, parameter, member) in [("2", "start_negative", 0), ("1", "end_negative", 1)] {
        let mut f = fixture();
        let mut project = f.s.snapshot().unwrap();
        let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
        let key = basic_components("resistor-0402").unwrap().key();
        let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
        let mut duplicate = definition.pads.iter().find(|pad| pad.number == number).unwrap().clone();
        duplicate.center.y_nm += MM;
        definition.pads.push(duplicate);
        f.s.open_snapshot(project);

        let mut params = request(&f, &[p(7 * MM, 6 * MM), p(23 * MM, 6 * MM)]);
        params["end_positive"] = f.end[0].clone();
        params["end_negative"] = f.end[1].clone();
        let side = if member == 0 { "start" } else { "end" };
        let lands = |f: &Fixture, role: usize| -> Vec<Point> {
            let address = if member == 0 { &f.start[role] } else { &f.end[role] };
            let placed = view(&f.s).footprints().find(|footprint| footprint.id == address["footprint"]).unwrap();
            placed.pads.iter().filter(|pad| pad.number == number).map(|pad| pad.contact_on(f.layer).unwrap()).collect()
        };
        let positive = format!("{side}_positive");
        params[&positive]["at"] = json!(lands(&f, 0)[0]);
        params["dry_run"] = json!(true);
        let error = route(&mut f.s, params.clone()).unwrap_err();
        for land in lands(&f, 1) {
            assert!(error.contains(&format!("{{\"x_nm\":{},\"y_nm\":{}}}", land.x_nm, land.y_nm)), "{error}");
            // Anywhere on the copper will do; the track still meets the land at its contact point.
            params[parameter]["at"] = json!(p(land.x_nm + 50_000, land.y_nm));
            let reply = route(&mut f.s, params.clone()).unwrap();
            for member in ["positive", "negative"] {
                let routed = &reply["route_pair"][member]["routed"];
                assert!(routed["net_length_nm"].is_i64() && routed["error"].is_null(), "{member}: {routed}");
            }
            let track = points(&reply, "negative");
            assert_eq!(if member == 0 { track.first() } else { track.last() }, Some(&land));
        }
        params[parameter]["at"] = json!(p(50 * MM, 50 * MM));
        let error = route(&mut f.s, params.clone()).unwrap_err();
        assert!(error.contains(parameter) && error.contains("no copper on this layer at"), "{error}");
        for at in [json!({"x_nm":1}), json!({"x_nm":1.5,"y_nm":0}), json!(null)] {
            params[parameter]["at"] = at;
            assert!(route(&mut f.s, params.clone()).is_err());
        }
    }
}

/// Two 45° corners turning the same way around a segment too short for the inner track are
/// refused with the length the segment would need.
#[test]
fn refuses_a_bend_too_tight_for_the_pitch() {
    let mut f = fixture();
    let centerline = [p(7 * MM, 6 * MM), p(12 * MM, 6 * MM), p(12_100_000, 6_100_000), p(12_100_000, 10 * MM)];
    let req = request(&f, &centerline);
    let error = route(&mut f.s, req).unwrap_err();
    assert!(error.contains("too tight") && error.contains("segment 1"), "{error}");
}

/// A centerline segment off the 45° grid is refused.
#[test]
fn refuses_a_centerline_off_the_forty_five_degree_grid() {
    let mut f = fixture();
    let req = request(&f, &[p(7 * MM, 6 * MM), p(23 * MM, 6_500_000)]);
    let error = route(&mut f.s, req).unwrap_err();
    assert!(error.contains("multiple of 45°"), "{error}");
}

/// A dry run validates and reports the same tracks as the applied route, lists no track IDs,
/// and leaves the snapshot and revision untouched.
#[test]
fn dry_run_reports_the_route_and_edits_nothing() {
    let mut f = fixture();
    let before = f.s.snapshot().unwrap();
    let revision = f.s.revision();
    let mut params = request(&f, &[p(7 * MM, 6 * MM), p(23 * MM, 6 * MM)]);
    params["dry_run"] = json!(true);
    let preview = route(&mut f.s, params.clone()).unwrap();
    assert_eq!(preview["revision"], revision);
    assert_eq!(preview["route_pair"]["dry_run"], true);
    assert_eq!(preview["route_pair"]["positive"]["track_ids"], json!([]));
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
    params["dry_run"] = json!(false);
    let applied = route(&mut f.s, params).unwrap();
    for member in ["positive", "negative"] {
        assert_eq!(points(&preview, member), points(&applied, member), "{member}");
        assert_eq!(preview["route_pair"][member]["routed"], applied["route_pair"][member]["routed"], "{member}");
    }
}

/// A net class's edge clearance applies to its member's track, as DRC applies it: a route that
/// clears the board's own edge clearance is refused once the positive net's class asks for more.
#[test]
fn refuses_a_track_inside_its_net_class_edge_clearance() {
    let mut f = fixture();
    // A 40 mm square board from the origin: the routed copper stays at least 5.4 mm inside it.
    crate::board::drc::tests::outline_square(&mut f.s, 0, 0, 40);
    let params = request(&f, &[p(7 * MM, 6 * MM), p(23 * MM, 6 * MM)]);
    let mut preview = params.clone();
    preview["dry_run"] = json!(true);
    route(&mut f.s, preview).expect("the board's own edge clearance is met");

    apply(&mut f.s, crate::net_classes::CREATE, json!({"name":"Edge","rules":{"edge_clearance_nm":6 * MM}}));
    let project = f.s.project().unwrap();
    let class = project.net_classes().definitions[0].id;
    let positive = project.differential_pairs().iter().find(|pair| pair.id == f.pair).unwrap().positive;
    let target = ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net: positive };
    apply(&mut f.s, crate::nets::SET_CLASSES, json!({"target":target,"classes":[class]}));
    let revision = f.s.revision();
    let error = route(&mut f.s, params).unwrap_err();
    assert!(error.contains("positive track") && error.contains("6000000 nm edge clearance"), "{error}");
    assert_eq!(f.s.revision(), revision);
}

/// Straightening leaves both nets of a pair as routed and names the reason.
#[test]
fn straightening_leaves_a_differential_pair_alone() {
    let mut f = fixture();
    let params = request(&f, &[p(7 * MM, 6 * MM), p(12 * MM, 6 * MM), p(14 * MM, 8 * MM), p(20 * MM, 8 * MM)]);
    route(&mut f.s, params).unwrap();
    let tracks: Vec<Uuid> = view(&f.s).tracks().iter().map(|track| track.id).collect();
    let revision = f.s.revision();
    let params = json!({"tracks":tracks,"expected_revision":revision});
    let reply = f.s.execute(crate::STRAIGHTEN_TRACKS, &params).unwrap();
    let report = &reply["straighten_tracks"];
    assert_eq!((&report["changed"], f.s.revision()), (&json!(false), revision));
    assert_eq!(report["skipped"], json!([{"reason":"differential_pair","tracks":tracks}]));
}

/// A route can turn straight back at a via pair and run back on the other layer: each track
/// leaves its via on the same side as it came, so it runs under its own track, and the tracks
/// never cross. Turning back without a via pair is still refused.
#[test]
fn turns_straight_back_at_a_via_pair() {
    let mut f = fixture();
    let [_, back] = [copper_layers(&f.s)[0], copper_layers(&f.s)[1]];
    let centerline = [p(7 * MM, 6 * MM), p(15 * MM, 6 * MM), p(10 * MM, 6 * MM)];
    let mut params = request(&f, &centerline);
    params["layer_changes"] = json!([change(1, back)]);
    let reply = route(&mut f.s, params).unwrap();
    let report = &reply["route_pair"];
    assert_eq!(report["vias"].as_array().map(Vec::len), Some(1));
    let ys = |member: &str, section: usize| -> Vec<i64> {
        let points: Vec<Point> = serde_json::from_value(report[member]["sections"][section]["points"].clone()).unwrap();
        points.iter().map(|point| point.y_nm).collect()
    };
    for member in ["positive", "negative"] {
        let (front, back) = (ys(member, 0), ys(member, 1));
        let side = |y: i64| (y - 6 * MM).signum();
        let coupled = |ys: &[i64]| ys.iter().copied().filter(|y| (y - 6 * MM).abs() < MM).map(side).collect::<Vec<_>>();
        let sides: Vec<i64> = coupled(&front).into_iter().chain(coupled(&back)).filter(|side| *side != 0).collect();
        assert!(sides.windows(2).all(|pair| pair[0] == pair[1]), "{member} stays on its side: {front:?} {back:?}");
    }
    let plain = request(&f, &centerline);
    let refused = route(&mut f.s, plain).unwrap_err();
    assert!(refused.contains("more than 90°"), "{refused}");
}

/// End pads in the opposite lane order to the start pads would make the tracks cross. The
/// refusal says so and names the sides instead of reporting a clearance conflict that moving the
/// centerline cannot fix (#2107). End pads in the start pads' order still route.
#[test]
fn refuses_end_pads_in_the_opposite_lane_order() {
    let mut f = fixture();
    let positive_end = f.end[0]["footprint"].clone();
    let centerline = [p(7 * MM, 6 * MM), p(23 * MM, 6 * MM)];
    let ended = |f: &Fixture| {
        let mut params = request(f, &centerline);
        params["end_positive"] = f.end[0].clone();
        params["end_negative"] = f.end[1].clone();
        params["dry_run"] = json!(true);
        params
    };
    // The positive end pad moves from above the negative one to below it.
    apply(&mut f.s, SET_FOOTPRINT_TRANSFORM, json!({"footprint":positive_end,"x_nm":25 * MM,"y_nm":9 * MM,"rotation":0}));
    let revision = f.s.revision();
    let params = ended(&f);
    let refused = route(&mut f.s, params).unwrap_err();
    assert!(refused.contains("opposite lane order"), "{refused}");
    assert!(refused.contains("arrives on the left") && refused.contains("lies on the right"), "{refused}");
    assert!(!refused.contains("clearance"), "{refused}");
    assert_eq!(f.s.revision(), revision, "a refusal changes nothing");

    // Back above it, on the other side of the centerline, the order matches and the pair routes.
    apply(&mut f.s, SET_FOOTPRINT_TRANSFORM, json!({"footprint":positive_end,"x_nm":25 * MM,"y_nm":3 * MM,"rotation":0}));
    let params = ended(&f);
    let reply = route(&mut f.s, params).unwrap();
    assert_eq!(reply["route_pair"]["positive_side"], "left");
}

/// A centerline vertex as a `layer_changes` row: the via pair at `at` takes both tracks to `layer`.
fn change(at: usize, layer: Uuid) -> Value {
    json!({"at": at, "layer": layer})
}

/// The request without `layer_changes`, the shape before layer changes existed, still routes
/// on one layer: no vias, one section per member on `layer`, and lengths with no barrels.
#[test]
fn a_request_without_layer_changes_places_no_vias() {
    let mut f = fixture();
    let req = request(&f, &[p(7 * MM, 6 * MM), p(23 * MM, 6 * MM)]);
    let reply = route(&mut f.s, req).unwrap();
    let report = &reply["route_pair"];
    assert_eq!(report["vias"], json!([]));
    assert_eq!(report["end_layer"], json!(f.layer));
    assert!(report["via_diameter_nm"].is_null());
    for member in ["positive", "negative"] {
        let row = &report[member];
        assert_eq!(row["via_ids"], json!([]), "{member}");
        assert_eq!(row["sections"].as_array().unwrap().len(), 1, "{member}");
        assert_eq!(row["sections"][0]["layer"], json!(f.layer), "{member}");
        assert_eq!(row["sections"][0]["points"], row["points"], "{member}");
        assert_eq!(row["barrel_nm"], 0, "{member}");
        assert_eq!(row["with_vias_nm"], row["length_nm"], "{member}");
    }
    assert!(f.s.project().unwrap().board.vias.is_empty());
}

/// Front to back and back to front through two through-via pairs (#85): each pair sits on its
/// centerline vertex, symmetric about the centerline and perpendicular to it, a via diameter
/// plus the clearance between the nets apart. The tracks step out to the vias at 45° and run on
/// the back between the pairs. Each member's length counts both barrels as `pcb.measure_routes`
/// does; its routed path is shorter by the steps that lie inside the via lands, which
/// `pcb.measure_routes` does not count. The symmetric route has no skew, and one Undo removes
/// tracks and vias alike.
#[test]
fn routes_through_a_via_pair_to_the_back_layer_and_back() {
    let mut f = fixture();
    let board = view(&f.s).target.board;
    crate::board::power::tests::command::drop_command::known_thickness(&mut f.s, board);
    let [front, back] = [copper_layers(&f.s)[0], copper_layers(&f.s)[1]];
    assert_eq!(front, f.layer);
    let before = f.s.snapshot().unwrap();
    let revision = f.s.revision();
    let mut params = request(&f, &[p(7 * MM, 6 * MM), p(12 * MM, 6 * MM), p(18 * MM, 6 * MM), p(23 * MM, 6 * MM)]);
    params["end_positive"] = f.end[0].clone();
    params["end_negative"] = f.end[1].clone();
    params["layer_changes"] = json!([change(1, back), change(2, front)]);
    let reply = route(&mut f.s, params).unwrap();
    assert_eq!(f.s.revision(), revision + 1, "tracks and vias are one edit");
    let report = &reply["route_pair"];
    assert_eq!(report["end_layer"], json!(front));
    assert_eq!(report["via_diameter_nm"], DEFAULT_VIA_DIAMETER_NM, "the board's preferred via size");
    assert_eq!(report["via_drill_nm"], DEFAULT_VIA_DRILL_NM);
    let clearance = report["clearance_nm"].as_i64().unwrap();
    let vias = report["vias"].as_array().unwrap();
    assert_eq!(vias.len(), 2);
    for (via, x_mm, from, to) in [(&vias[0], 12, front, back), (&vias[1], 18, back, front)] {
        let positive: Point = serde_json::from_value(via["positive"]["at"].clone()).unwrap();
        let negative: Point = serde_json::from_value(via["negative"]["at"].clone()).unwrap();
        // Symmetric about the centerline y = 6 mm, on the perpendicular through its vertex.
        assert_eq!((positive.x_nm, negative.x_nm), (x_mm * MM, x_mm * MM), "{via}");
        assert_eq!(positive.y_nm + negative.y_nm, 12 * MM, "{via}");
        assert!(positive.y_nm < 6 * MM, "the positive via is on the positive track's side");
        let pitch = via["pitch_nm"].as_i64().unwrap();
        assert_eq!(pitch, negative.y_nm - positive.y_nm);
        assert!(pitch - DEFAULT_VIA_DIAMETER_NM >= clearance, "vias {pitch} nm apart keep the {clearance} nm clearance");
        assert_eq!((via["from_layer"].clone(), via["to_layer"].clone()), (json!(from), json!(to)));
        assert_eq!(via["span"]["kind"], "through");
        let mut span = [via["span"]["from"].as_str().unwrap().to_owned(), via["span"]["to"].as_str().unwrap().to_owned()];
        span.sort();
        let mut copper = [front.to_string(), back.to_string()];
        copper.sort();
        assert_eq!(span, copper, "a through via spans both copper layers");
        assert_eq!(via["barrel_nm"], 1_550_000);
        for member in ["positive", "negative"] {
            assert!(via[member]["id"].is_string(), "{via}");
        }
    }
    for member in ["positive", "negative"] {
        let row = &report[member];
        let layers: Vec<Value> = row["sections"].as_array().unwrap().iter().map(|section| section["layer"].clone()).collect();
        assert_eq!(layers, [json!(front), json!(back), json!(front)], "{member}");
        assert_eq!(row["via_ids"].as_array().unwrap().len(), 2, "{member}");
        assert_eq!(row["barrel_nm"], 3_100_000, "{member}: two barrels");
        let length = row["length_nm"].as_i64().unwrap();
        assert_eq!(row["with_vias_nm"], length + 3_100_000, "{member}");
        // The row's length follows the drawn points through the via centres. `pcb.measure_routes`
        // counts every drawn piece on the path, including the 45° steps lying wholly inside a
        // via's land, and no land copper, so the routed path agrees with the row.
        let radius = DEFAULT_VIA_DIAMETER_NM as f64 / 2.;
        let centers: Vec<Point> = vias.iter().map(|via| serde_json::from_value(via[member]["at"].clone()).unwrap()).collect();
        let in_land =
            |a: Point, b: Point| centers.iter().any(|c| [a, b].iter().all(|q| ((q.x_nm - c.x_nm) as f64).hypot((q.y_nm - c.y_nm) as f64) <= radius));
        let mut steps = 0.;
        for section in row["sections"].as_array().unwrap() {
            let points: Vec<Point> = serde_json::from_value(section["points"].clone()).unwrap();
            for pair in points.windows(2).filter(|pair| in_land(pair[0], pair[1])) {
                steps += ((pair[1].x_nm - pair[0].x_nm) as f64).hypot((pair[1].y_nm - pair[0].y_nm) as f64);
            }
        }
        assert!(steps > 0., "{member}: the steps out to the vias lie inside their lands");
        let path = &row["routed"]["path"];
        assert_eq!(path["status"], "measured", "{member}: {path}");
        let routed = path["length_nm"].as_i64().unwrap();
        assert!((routed - length).abs() <= 4, "{member}: {path}, {steps} nm inside via lands");
        assert_eq!(path["with_vias_nm"], routed + 3_100_000, "{member}: {path}");
    }
    assert_eq!(report["skew_nm"], 0, "the symmetric route has no skew");
    let gap = &report["coupled"]["gap_nm"];
    assert!(gap["min"].as_i64() >= Some(200_000) && gap["max"].as_i64() <= Some(200_002), "{gap}");
    let project = f.s.project().unwrap();
    assert_eq!(project.board.vias.len(), 4);
    assert!(project.board.vias.iter().all(|via| via.diameter_nm == DEFAULT_VIA_DIAMETER_NM && via.drill_nm == DEFAULT_VIA_DRILL_NM));
    assert!(project.board.tracks.iter().any(|track| track.layer == back));

    f.s.apply("edit.undo", &Value::Null).unwrap();
    let project = f.s.project().unwrap();
    assert_eq!(project.board.tracks, before.board.tracks, "one Undo removes every track");
    assert_eq!(project.board.vias, before.board.vias, "and every via");
}

/// With a corner radius the bends at a via pair are arcs too, as wide as the short legs to the vias
/// allow, and the tracks still meet their vias.
#[test]
fn the_steps_at_a_via_pair_are_rounded_with_the_route() {
    let mut f = fixture();
    let back = copper_layers(&f.s)[1];
    let mut params = request(&f, &[p(7 * MM, 6 * MM), p(13 * MM, 6 * MM), p(16 * MM, 6 * MM), p(18 * MM, 8 * MM)]);
    params["layer_changes"] = json!([change(1, back)]);
    params["via_diameter_nm"] = json!(900_000);
    params["via_drill_nm"] = json!(400_000);
    params["corner_radius_nm"] = json!(MM);
    let reply = route(&mut f.s, params).unwrap();
    let project = f.s.project().unwrap();
    for member in ["positive", "negative"] {
        let report = &reply["route_pair"][member];
        let arcs: Vec<_> = project.board.arcs.iter().filter(|arc| report["arc_ids"].as_array().unwrap().contains(&json!(arc.id))).collect();
        assert_eq!(arcs.len(), 5, "two at the pad, one on each side of the via and the bend: {report}");
        assert_eq!(arcs.iter().filter(|arc| arc.layer == back).count(), 2, "{report}");
        let tracks: Vec<_> = project.board.tracks.iter().filter(|track| report["track_ids"].as_array().unwrap().contains(&json!(track.id))).collect();
        assert!(!crate::board::round_corners::has_sharp_joint(&tracks), "{report}");
        let via: Point = serde_json::from_value(reply["route_pair"]["vias"][0][member]["at"].clone()).unwrap();
        for layer in [f.layer, back] {
            assert!(tracks.iter().any(|track| track.layer == layer && (track.start == via || track.end == via)), "{report}");
        }
    }
}

/// A via pair needs straight centerline on each side to step the tracks out to its pitch:
/// a segment too short for a 1 mm via is refused, naming the vertex and the segment.
#[test]
fn refuses_a_via_pair_without_room_for_its_pitch() {
    let mut f = fixture();
    let back = copper_layers(&f.s)[1];
    let revision = f.s.revision();
    let mut params = request(&f, &[p(7 * MM, 6 * MM), p(7_300_000, 6 * MM), p(23 * MM, 6 * MM)]);
    params["layer_changes"] = json!([change(1, back)]);
    params["via_diameter_nm"] = json!(MM);
    params["via_drill_nm"] = json!(500_000);
    let error = route(&mut f.s, params).unwrap_err();
    assert!(error.contains("via pair at centerline point 1") && error.contains("1200000 nm via pitch") && error.contains("segment 0"), "{error}");
    assert_eq!(f.s.revision(), revision);
}

/// The request for `centerline` with `layer_changes`, and with the end pads when `end` is set.
fn with_changes(f: &Fixture, centerline: &[Point], changes: Value, end: bool) -> Value {
    let mut params = request(f, centerline);
    params["layer_changes"] = changes;
    if end {
        params["end_positive"] = f.end[0].clone();
        params["end_negative"] = f.end[1].clone();
    }
    params
}

/// No via spans a layer that is not copper, a change must leave the current layer, a via
/// pair needs the centerline to run straight on or straight back through it, and a change at the last point
/// cannot also fan out to end pads. Each is refused by name with the board unchanged.
#[test]
fn refuses_layer_changes_no_via_pair_can_make() {
    let mut f = fixture();
    let [front, back] = [copper_layers(&f.s)[0], copper_layers(&f.s)[1]];
    let silk = view(&f.s).setup().unwrap().layers().iter().find(|layer| layer.purpose != crate::board::setup::LayerPurpose::Copper).unwrap().id;
    let before = f.s.snapshot().unwrap();
    let straight = [p(7 * MM, 6 * MM), p(15 * MM, 6 * MM), p(23 * MM, 6 * MM)];
    let bend = [p(7 * MM, 6 * MM), p(15 * MM, 6 * MM), p(15 * MM, 12 * MM)];
    let cases = [
        (with_changes(&f, &straight, json!([change(1, silk)]), false), "no via spans"),
        (with_changes(&f, &straight, json!([change(1, front)]), false), "layer change 1 must move to a copper layer other than"),
        (with_changes(&f, &bend, json!([change(1, back)]), false), "the centerline turns there"),
        (with_changes(&f, &straight, json!([change(2, back)]), true), "cannot also fan out to end pads"),
        (with_changes(&f, &straight, json!([change(2, back), change(1, front)]), false), "layer change 2 is at vertex 1"),
    ];
    for (params, expected) in cases {
        let error = route(&mut f.s, params).unwrap_err();
        assert!(error.contains(expected), "expected {expected:?}: {error}");
    }
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
}

/// A change at the last centerline point ends both tracks on their vias on the new layer, ready
/// to continue there; the dry run reports the vias without IDs and edits nothing.
#[test]
fn a_change_at_the_last_point_ends_on_the_via_pair() {
    let mut f = fixture();
    let back = copper_layers(&f.s)[1];
    let before = f.s.snapshot().unwrap();
    let mut params = request(&f, &[p(7 * MM, 6 * MM), p(15 * MM, 6 * MM)]);
    params["layer_changes"] = json!([change(1, back)]);
    params["dry_run"] = json!(true);
    let reply = route(&mut f.s, params).unwrap();
    let report = &reply["route_pair"];
    assert_eq!(report["end_layer"], json!(back));
    let via = &report["vias"][0];
    assert!(via["positive"]["id"].is_null() && via["negative"]["id"].is_null(), "a dry run lists no IDs");
    for member in ["positive", "negative"] {
        let end = *points(&reply, member).last().unwrap();
        assert_eq!(json!(end), via[member]["at"], "{member} ends on its via");
        assert_eq!(report[member]["with_vias_nm"], report[member]["length_nm"], "nothing runs through the last barrel yet");
        assert_eq!(report[member]["sections"].as_array().unwrap().len(), 1);
    }
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
}

/// Where a route ends on vias, the barrel of a via that lands on copper of its net on the new layer
/// counts, and the other one does not.
#[test]
fn the_last_barrel_counts_where_its_via_lands_on_copper() {
    let mut f = fixture();
    let board = view(&f.s).target.board;
    crate::board::power::tests::command::drop_command::known_thickness(&mut f.s, board);
    let back = copper_layers(&f.s)[1];
    let mut params = request(&f, &[p(7 * MM, 6 * MM), p(15 * MM, 6 * MM)]);
    params["layer_changes"] = json!([change(1, back)]);
    params["dry_run"] = json!(true);
    let reply = route(&mut f.s, params.clone()).unwrap();
    let at: Point = serde_json::from_value(reply["route_pair"]["vias"][0]["positive"]["at"].clone()).unwrap();
    let beyond = p(at.x_nm, at.y_nm - 3 * MM);
    let project = f.s.project().unwrap();
    let net = project.differential_pairs()[0].positive;
    let target = json!({"kind":"persistent","project":project.id,"scope":project.net_scope(),"net":net});
    apply(&mut f.s, crate::ADD_VIA, json!({"at":beyond,"target":target}));
    apply(&mut f.s, crate::ADD_TRACKS, json!({"layer":back,"width_nm":200_000,"points":[beyond, at]}));
    params["expected_revision"] = json!(f.s.revision());
    let reply = route(&mut f.s, params).unwrap();
    let report = &reply["route_pair"];
    assert_eq!((&report["positive"]["barrel_nm"], &report["negative"]["barrel_nm"]), (&json!(1_550_000), &json!(0)));
    assert_eq!(report["positive"]["with_vias_nm"].as_i64(), report["positive"]["length_nm"].as_i64().map(|length| length + 1_550_000));
    let skew = report["positive"]["length_nm"].as_i64().unwrap() - report["negative"]["length_nm"].as_i64().unwrap() + 1_550_000;
    assert_eq!(report["skew_nm"], json!(skew));
}

/// A route that turns back and ends on a via beside its own first track counts that member's last
/// barrel: the via lands on the track laid by the same request.
#[test]
fn the_last_barrel_counts_where_its_via_lands_on_the_route_itself() {
    let mut f = fixture();
    let board = view(&f.s).target.board;
    crate::board::power::tests::command::drop_command::known_thickness(&mut f.s, board);
    let (front, back) = (copper_layers(&f.s)[0], copper_layers(&f.s)[1]);
    let line = [p(7 * MM, 6 * MM), p(14 * MM, 6 * MM), p(16 * MM, 6 * MM), p(16 * MM, 6_950_000), p(11 * MM, 6_950_000)];
    let mut params = request(&f, &line);
    params["layer_changes"] = json!([change(1, back), change(4, front)]);
    params["dry_run"] = json!(true);
    let reply = route(&mut f.s, params).unwrap();
    let report = &reply["route_pair"];
    assert_eq!((&report["positive"]["barrel_nm"], &report["negative"]["barrel_nm"]), (&json!(1_550_000), &json!(3_100_000)));
}

/// The same holds for a via that only meets an earlier via of the route: both barrels count.
#[test]
fn the_last_barrel_counts_where_its_via_overlaps_an_earlier_one() {
    let mut f = fixture();
    let board = view(&f.s).target.board;
    crate::board::power::tests::command::drop_command::known_thickness(&mut f.s, board);
    let (front, back) = (copper_layers(&f.s)[0], copper_layers(&f.s)[1]);
    let mut params = request(&f, &[p(7 * MM, 6 * MM), p(12 * MM, 6 * MM), p(12_500_000, 6 * MM)]);
    params["layer_changes"] = json!([change(1, back), change(2, front)]);
    params["dry_run"] = json!(true);
    let reply = route(&mut f.s, params).unwrap();
    let report = &reply["route_pair"];
    assert_eq!((&report["positive"]["barrel_nm"], &report["negative"]["barrel_nm"]), (&json!(3_100_000), &json!(3_100_000)));
}

/// A through via at the route's end that meets copper of its net on an inner layer only counts the
/// barrel down to that layer.
#[test]
fn the_last_barrel_counts_down_to_the_layer_it_meets() {
    let mut f = fixture_on(4);
    let board = view(&f.s).target.board;
    crate::board::power::tests::command::drop_command::known_thickness(&mut f.s, board);
    let stack = copper_stack(view(&f.s));
    assert_eq!((stack.len(), stack[0]), (4, f.layer));
    let mut params = request(&f, &[p(7 * MM, 6 * MM), p(15 * MM, 6 * MM)]);
    params["layer_changes"] = json!([change(1, stack[3])]);
    params["dry_run"] = json!(true);
    let reply = route(&mut f.s, params.clone()).unwrap();
    let at: Point = serde_json::from_value(reply["route_pair"]["vias"][0]["positive"]["at"].clone()).unwrap();
    let beyond = p(at.x_nm, at.y_nm - 3 * MM);
    let project = f.s.project().unwrap();
    let net = project.differential_pairs()[0].positive;
    let target = json!({"kind":"persistent","project":project.id,"scope":project.net_scope(),"net":net});
    apply(&mut f.s, crate::ADD_VIA, json!({"at":beyond,"target":target}));
    apply(&mut f.s, crate::ADD_TRACKS, json!({"layer":stack[1],"width_nm":200_000,"points":[beyond, at]}));
    params["expected_revision"] = json!(f.s.revision());
    let reply = route(&mut f.s, params).unwrap();
    let report = &reply["route_pair"];
    assert_eq!((&report["positive"]["barrel_nm"], &report["negative"]["barrel_nm"]), (&json!(1_550_000), &json!(0)));
}

/// A via between two sections that also meets copper of its net on a deeper layer counts down to
/// that layer, for that member only.
#[test]
fn a_barrel_between_sections_counts_down_to_the_layer_it_meets() {
    let mut f = fixture_on(4);
    let board = view(&f.s).target.board;
    crate::board::power::tests::command::drop_command::known_thickness(&mut f.s, board);
    let stack = copper_stack(view(&f.s));
    let mut params = request(&f, &[p(7 * MM, 6 * MM), p(15 * MM, 6 * MM), p(20 * MM, 6 * MM)]);
    params["layer_changes"] = json!([change(1, stack[1])]);
    params["dry_run"] = json!(true);
    let reply = route(&mut f.s, params.clone()).unwrap();
    let barrel = |report: &Value, member: &str| report[member]["barrel_nm"].as_i64().unwrap();
    let planned = barrel(&reply["route_pair"], "negative");
    assert_eq!(barrel(&reply["route_pair"], "positive"), planned);
    let at: Point = serde_json::from_value(reply["route_pair"]["vias"][0]["positive"]["at"].clone()).unwrap();
    let beyond = p(at.x_nm, at.y_nm - 3 * MM);
    let project = f.s.project().unwrap();
    let net = project.differential_pairs()[0].positive;
    let target = json!({"kind":"persistent","project":project.id,"scope":project.net_scope(),"net":net});
    apply(&mut f.s, crate::ADD_VIA, json!({"at":beyond,"target":target}));
    apply(&mut f.s, crate::ADD_TRACKS, json!({"layer":stack[3],"width_nm":200_000,"points":[beyond, at]}));
    params["expected_revision"] = json!(f.s.revision());
    let reply = route(&mut f.s, params).unwrap();
    let report = &reply["route_pair"];
    assert_eq!(barrel(report, "negative"), planned);
    assert!(barrel(report, "positive") > planned, "{report}");
    assert_eq!(report["vias"][0]["barrel_nm"], json!(planned), "the layer change itself is as long as before");
}

/// Two vias of one member whose lands overlap are joined on every layer, so both count the whole board.
#[test]
fn barrels_between_sections_count_where_their_vias_overlap() {
    let mut f = fixture_on(4);
    let board = view(&f.s).target.board;
    crate::board::power::tests::command::drop_command::known_thickness(&mut f.s, board);
    let stack = copper_stack(view(&f.s));
    let mut barrel = |second_x_nm: i64| {
        let mut params = request(&f, &[p(7 * MM, 6 * MM), p(12 * MM, 6 * MM), p(second_x_nm, 6 * MM), p(20 * MM, 6 * MM)]);
        params["layer_changes"] = json!([change(1, stack[1]), change(2, stack[2])]);
        params["dry_run"] = json!(true);
        let reply = route(&mut f.s, params).unwrap();
        ["positive", "negative"].map(|member| reply["route_pair"][member]["barrel_nm"].as_i64().unwrap())
    };
    // Each of the three dielectrics is 1.55 mm thick, with inner copper of 35 µm between them.
    assert_eq!(barrel(16 * MM), [2 * 1_550_000; 2]);
    assert_eq!(barrel(12_500_000), [2 * (3 * 1_550_000 + 2 * 35_000); 2]);
}

/// On a pad shaped like a U the straight way out ends past the second arm, and a 45° step that
/// would cross an arm again is not taken.
#[test]
fn the_way_out_of_a_notched_pad_clears_every_arm() {
    let um = |x: i64, y: i64| p(x * 1_000, y * 1_000);
    // Arms at 0..0.5 mm and 1.5..2 mm, joined below y = 1.5 mm.
    let outline = [um(0, 0), um(500, 0), um(500, 1_500), um(1_500, 1_500), um(1_500, 0), um(2_000, 0), um(2_000, 2_000), um(0, 2_000)];
    let land = PadContour::polygon(outline.into(), 0);
    let (at, half) = (um(250, 500), 100_000.);
    let across = reach(&land, at, (1., 0.), half);
    assert!((across - 1_850_000.).abs() <= 2., "past the far arm: {across}");
    let up = reach(&land, at, (0., -1.), half);
    assert!((up - 600_000.).abs() <= 2., "straight off the near arm: {up}");

    // A far arm thinner than the track is wide counts as well.
    let thin = [
        p(0, 0),
        p(500_000, 0),
        p(500_000, 16_658_000),
        p(10_250_000, 16_658_000),
        p(10_250_000, 0),
        p(10_251_000, 0),
        p(10_251_000, 17_158_000),
        p(0, 17_158_000),
    ];
    let across = reach(&PadContour::polygon(thin.into(), 0), at, (1., 0.), 5_000.5);
    assert!((across - 10_006_000.5).abs() <= 2., "past the thin arm: {across}");

    // Up and then 45° to the right over the far arm's corner, or well clear of it to the left.
    let onto = |x: i64| way_out(Some(&land), (at, up), um(x, -3_000), (0., -1.), half);
    assert!(onto(-500).is_some());
    let solid = PadContour::polygon([um(0, 0), um(500, 0), um(500, 2_000), um(0, 2_000)].into(), 0);
    assert!(way_out(Some(&solid), (at, up), um(1_500, -3_000), (0., -1.), half).is_some());
    let tall = [um(0, 0), um(500, 0), um(500, 1_500), um(1_500, 1_500), um(1_500, -3_000), um(2_000, -3_000), um(2_000, 2_000), um(0, 2_000)];
    let tall = PadContour::polygon(tall.into(), 0);
    assert_eq!(way_out(Some(&tall), (at, up), um(2_500, -3_500), (0., -1.), half), None);
}

/// The radius limit holds for the request, so a route without bends is refused as well.
#[test]
fn a_straight_route_refuses_a_radius_below_half_the_width() {
    let mut f = fixture();
    let mut params = request(&f, &[p(7 * MM, 6 * MM), p(15 * MM, 6 * MM)]);
    params["corner_radius_nm"] = json!(1);
    let error = route(&mut f.s, params.clone()).unwrap_err();
    assert!(error.contains("less than half"), "{error}");
    params["corner_radius_nm"] = json!(params["width_nm"].as_i64().unwrap());
    route(&mut f.s, params).unwrap();
}

/// Two via pairs so near each other that a net's drills overlap are refused, and one further on is not.
#[test]
fn refuses_via_pairs_whose_drills_overlap() {
    let mut f = fixture();
    let copper = copper_layers(&f.s);
    let (front, back) = (copper[0], copper[1]);
    let mut attempt = |apart: i64| {
        let line = [p(7 * MM, 6 * MM), p(12 * MM, 6 * MM), p(12 * MM + apart, 6 * MM), p(20 * MM, 6 * MM)];
        let mut params = with_changes(&f, &line, json!([change(1, back), change(2, front)]), false);
        // Wide enough that the tracks need no step out to their vias.
        params["gap_nm"] = json!(2 * MM);
        params["dry_run"] = json!(true);
        route(&mut f.s, params)
    };
    let error = attempt(DEFAULT_VIA_DRILL_NM / 2).unwrap_err();
    assert!(error.contains("via drill") && error.contains("overlap or touch the new"), "{error}");
    attempt(2 * MM).unwrap();
}

/// A layer change that comes back to an earlier one is checked against it as well, not only against the
/// one before it.
#[test]
fn refuses_drills_that_overlap_farther_along_the_route() {
    let mut f = fixture();
    let copper = copper_layers(&f.s);
    let (front, back) = (copper[0], copper[1]);
    let mm = |x: i64, y: i64| p(x * 100_000, y * 100_000);
    let line = [mm(70, 60), mm(120, 60), mm(200, 60), mm(240, 60), mm(240, 140), mm(109, 140), mm(109, 72)];
    let mut params = with_changes(&f, &line, json!([change(1, back), change(2, front), change(6, back)]), false);
    params["gap_nm"] = json!(2 * MM);
    params["dry_run"] = json!(true);
    let error = route(&mut f.s, params).unwrap_err();
    assert!(error.contains("via drill") && error.contains("overlap or touch the new"), "{error}");
}

/// The two vias of a pair move apart until their drills keep the board's hole spacing.
#[test]
fn a_via_pair_keeps_the_hole_spacing() {
    let mut f = fixture();
    let back = copper_layers(&f.s)[1];
    let line = [p(7 * MM, 6 * MM), p(12 * MM, 6 * MM), p(18 * MM, 6 * MM)];
    let mut params = with_changes(&f, &line, json!([change(1, back)]), false);
    params["dry_run"] = json!(true);
    let pitch = |reply: Value| reply["route_pair"]["vias"][0]["pitch_nm"].as_i64().unwrap();
    let close = pitch(route(&mut f.s, params.clone()).unwrap());
    assert!(close < MM, "{close}");
    let (board, rules) = (view(&f.s).target.board, view(&f.s).effective_rules().values);
    apply(&mut f.s, crate::board::rules::SET_RULES, json!({"board":board,"rules":rules,"hole_spacing":{"hole_to_hole_nm":MM}}));
    params["expected_revision"] = json!(f.s.revision());
    let apart = pitch(route(&mut f.s, params).unwrap());
    assert!((MM + DEFAULT_VIA_DRILL_NM..=MM + DEFAULT_VIA_DRILL_NM + 2).contains(&apart), "{apart}");
}

/// Omitted via sizes are ones that both nets' classes allow, though each class prefers another.
#[test]
fn omitted_via_sizes_fit_both_net_classes() {
    let mut f = fixture();
    let back = copper_layers(&f.s)[1];
    let nets = f.s.project().unwrap().differential_pairs()[0].clone();
    let rules = |least: i64, most: i64, preferred: i64| {
        json!({"min_via_diameter_nm":least,"max_via_diameter_nm":most,"preferred_via_diameter_nm":preferred,
            "min_via_drill_nm":200_000,"max_via_drill_nm":400_000,"preferred_via_drill_nm":300_000})
    };
    for (name, net, rules) in [("Near", nets.positive, rules(500_000, 600_000, 550_000)), ("Far", nets.negative, rules(500_000, 900_000, 800_000))] {
        apply(&mut f.s, crate::net_classes::CREATE, json!({"name":name,"rules":rules}));
        let project = f.s.project().unwrap();
        let class = project.net_classes().definitions.iter().find(|definition| definition.name == name).unwrap().id;
        let target = ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net };
        apply(&mut f.s, crate::nets::SET_CLASSES, json!({"target":target,"classes":[class]}));
    }
    let mut params = request(&f, &[p(7 * MM, 6 * MM), p(12 * MM, 6 * MM), p(18 * MM, 6 * MM)]);
    params["layer_changes"] = json!([change(1, back)]);
    params["dry_run"] = json!(true);
    let reply = route(&mut f.s, params).unwrap();
    assert_eq!((&reply["route_pair"]["via_diameter_nm"], &reply["route_pair"]["via_drill_nm"]), (&json!(600_000), &json!(300_000)));
}

/// The second bend of a sharp step can fall on the step's second point. A layer change there is still
/// found: taken where the route ends, and refused as a turn where it goes on.
#[test]
fn a_layer_change_keeps_its_point_when_a_sharp_step_bends_there() {
    let mut f = fixture();
    let back = copper_layers(&f.s)[1];
    let step = [p(7 * MM, 6 * MM), p(10 * MM, 6 * MM), p(14 * MM, 7 * MM), p(20 * MM, 7 * MM)];
    for early in [false, true] {
        let mut attempt = |line: &[Point]| {
            let mut params = request(&f, line);
            params["sideways_steps"] = json!([{"at":1,"early":early}]);
            params["layer_changes"] = json!([change(2, back)]);
            params["dry_run"] = json!(true);
            route(&mut f.s, params)
        };
        let reply = attempt(&step[..3]).unwrap_or_else(|error| panic!("early {early}: {error}"));
        assert_eq!(reply["route_pair"]["vias"][0]["at"], 2, "early {early}");
        let through = attempt(&step);
        if early {
            through.unwrap();
        } else {
            let error = through.unwrap_err();
            assert!(error.contains("centerline point 2") && error.contains("turns there"), "{error}");
        }
    }
    let mut params = request(&f, &step);
    params["sideways_steps"] = json!([{"at":u64::MAX}]);
    assert!(route(&mut f.s, params).is_err());
}

/// Classes that only ask for a wide annular ring leave the preferred sizes unfit together. An omitted
/// size is then fitted to the given one, with the class on one net as with it on both.
#[test]
fn omitted_via_sizes_fit_a_wide_annular_ring() {
    let mut f = fixture();
    let back = copper_layers(&f.s)[1];
    let pair = f.s.project().unwrap().differential_pairs()[0].clone();
    apply(&mut f.s, crate::net_classes::CREATE, json!({"name":"Ring","rules":{"min_annular_ring_nm":200_000}}));
    for net in [pair.positive, pair.negative] {
        let project = f.s.project().unwrap();
        let class = project.net_classes().definitions.iter().find(|definition| definition.name == "Ring").unwrap().id;
        let target = ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net };
        apply(&mut f.s, crate::nets::SET_CLASSES, json!({"target":target,"classes":[class]}));
        for (given, expected) in [
            (json!({"via_diameter_nm":800_000}), (800_000, 300_000)),
            (json!({"via_drill_nm":300_000}), (700_000, 300_000)),
            (json!({}), (700_000, 300_000)),
        ] {
            let mut params = request(&f, &[p(7 * MM, 6 * MM), p(12 * MM, 6 * MM), p(18 * MM, 6 * MM)]);
            params["layer_changes"] = json!([change(1, back)]);
            params["dry_run"] = json!(true);
            params.as_object_mut().unwrap().extend(given.as_object().unwrap().clone());
            let reply = route(&mut f.s, params).unwrap();
            let report = &reply["route_pair"];
            assert_eq!((&report["via_diameter_nm"], &report["via_drill_nm"]), (&json!(expected.0), &json!(expected.1)), "given {given}");
        }
    }
}

/// Without a minimum ring the shared drill still stays below the shared diameter.
#[test]
fn omitted_via_sizes_leave_a_drill_smaller_than_the_via() {
    let mut f = fixture();
    let board = view(&f.s).target.board;
    let mut rules = serde_json::to_value(view(&f.s).effective_rules().values).unwrap();
    rules["min_annular_ring_nm"] = json!(0);
    apply(&mut f.s, crate::board::rules::SET_RULES, json!({"board":board,"rules":rules}));
    let back = copper_layers(&f.s)[1];
    let pair = f.s.project().unwrap().differential_pairs()[0].clone();
    let rules = |most: i64, diameter: i64, drill: i64| {
        json!({"min_annular_ring_nm":0,"min_via_diameter_nm":200_000,"max_via_diameter_nm":most,"preferred_via_diameter_nm":diameter,
            "min_via_drill_nm":200_000,"max_via_drill_nm":800_000,"preferred_via_drill_nm":drill})
    };
    for (name, net, rules) in [("Small", pair.positive, rules(600_000, 550_000, 300_000)), ("Large", pair.negative, rules(900_000, 800_000, 700_000))]
    {
        apply(&mut f.s, crate::net_classes::CREATE, json!({"name":name,"rules":rules}));
        let project = f.s.project().unwrap();
        let class = project.net_classes().definitions.iter().find(|definition| definition.name == name).unwrap().id;
        let target = ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net };
        apply(&mut f.s, crate::nets::SET_CLASSES, json!({"target":target,"classes":[class]}));
    }
    let mut params = request(&f, &[p(7 * MM, 6 * MM), p(12 * MM, 6 * MM), p(18 * MM, 6 * MM)]);
    params["layer_changes"] = json!([change(1, back)]);
    params["dry_run"] = json!(true);
    let report = route(&mut f.s, params).unwrap()["route_pair"].clone();
    assert_eq!((&report["via_diameter_nm"], &report["via_drill_nm"]), (&json!(600_000), &json!(599_999)));
}

/// An explicit convergence the fan cannot take is refused instead of answered with the other
/// way; the way it can take is kept, and a straight fan ignores the choice.
#[test]
fn an_unavailable_convergence_is_refused() {
    let clear = |_: &[Point]| Ok(true);
    // Running on downwards, only the way with its 45° leg at the pad does not turn back.
    let (pad, join, onward) = (p(0, 0), p(3 * MM, MM), (0., -1.));
    let at_pads = fan_for("start", (pad, Some("pads")), join, onward, clear).unwrap();
    assert!(geometry::converges_at_pad(&at_pads, onward));
    let error = fan_for("start", (pad, Some("pair")), join, onward, clear).unwrap_err();
    assert!(error.to_string().contains("cannot converge next to the coupled run"), "{error}");
    let straight = fan_for("start", (pad, Some("pair")), p(3 * MM, 0), (1., 0.), clear).unwrap();
    assert_eq!(straight, vec![pad, p(3 * MM, 0)]);
}

/// A new via drill may not land in or beside an existing hole of its own net, which the copper
/// checks allow: with a positive-net via 0.1 mm from where the pair's positive via goes, both
/// the preview and the commit are refused, naming the new via and the hole, and the board is
/// left unchanged.
#[test]
fn a_via_pair_keeps_its_drills_out_of_existing_holes() {
    let mut f = fixture();
    let back = copper_layers(&f.s)[1];
    let project = f.s.project().unwrap();
    let positive = project.differential_pairs().iter().find(|pair| pair.id == f.pair).unwrap().positive;
    let target = ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net: positive };
    apply(&mut f.s, crate::ADD_VIA, json!({"at":p(12_100_000, 5_600_000),"target":target,"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    let existing = f.s.project().unwrap().board.vias[0].id;
    let revision = f.s.revision();
    let params = with_changes(&f, &[p(7 * MM, 6 * MM), p(12 * MM, 6 * MM), p(23 * MM, 6 * MM)], json!([change(1, back)]), false);
    for dry_run in [true, false] {
        let mut request = params.clone();
        request["dry_run"] = json!(dry_run);
        let error = route(&mut f.s, request).unwrap_err();
        assert!(
            error.contains("new positive via drill at (12000000, 5600000)")
                && error.contains("overlap or touch")
                && error.contains(&existing.to_string()),
            "dry_run {dry_run}: {error}"
        );
        assert_eq!(f.s.revision(), revision, "dry_run {dry_run}");
        assert_eq!(f.s.project().unwrap().board.vias.len(), 1, "dry_run {dry_run}");
    }
}

#[test]
fn a_free_end_leaves_the_full_run_for_a_via_bend() {
    let mut f = fixture();
    let back = copper_layers(&f.s)[1];
    let mut params = request(&f, &[p(7 * MM, 6 * MM), p(13 * MM, 6 * MM), p(14_025_000, 6 * MM)]);
    params["layer_changes"] = json!([change(1, back)]);
    params["via_diameter_nm"] = json!(1_100_000);
    params["via_drill_nm"] = json!(400_000);
    params["corner_radius_nm"] = json!(MM);
    let reply = route(&mut f.s, params).unwrap();
    for member in ["positive", "negative"] {
        let ids = reply["route_pair"][member]["arc_ids"].as_array().unwrap();
        let project = f.s.project().unwrap();
        let arc = project.board.arcs.iter().find(|a| a.layer == back && ids.contains(&json!(a.id))).unwrap();
        assert!(((arc.radius_squared_nm2().unwrap() as f64).sqrt() - MM as f64).abs() < 3.);
    }
}

/// A diagonal coupled run converges at the pair when the fan leaves the pad diagonally.
#[test]
fn diagonal_run_classifies_convergence_relative_to_its_heading() {
    let d = std::f64::consts::FRAC_1_SQRT_2;
    let path = fan_for("start", (p(0, 0), Some("pair")), p(MM, 700_000), (d, d), |_| Ok(true)).unwrap();
    assert_eq!(path[1], p(700_000, 700_000));
}

/// `pcb.measure_routes` with the pair reports the skew each bend of a routed pair adds. A bump of
/// four 90° bends turns right, left, left and right, so the positive track is outside the first
/// and last and inside the middle two: each bend adds `2 × pitch` when sharp and `(π/2) × pitch`
/// when rounded into concentric arcs, alternately to each side, and the four cancel. The steps at
/// the pads couple with nothing and are counted as uncoupled. Without a target the report
/// measures the pair's positive net, and the query changes nothing.
#[test]
fn measure_routes_reports_the_skew_each_bend_of_a_pair_adds() {
    let pitch = 400_000.;
    for (radius, per_bend, kind) in [(None, 2. * pitch, "corner"), (Some(MM), std::f64::consts::FRAC_PI_2 * pitch, "arc")] {
        let mut f = fixture();
        let centerline = [p(7 * MM, 6 * MM), p(10 * MM, 6 * MM), p(10 * MM, 10 * MM), p(20 * MM, 10 * MM), p(20 * MM, 6 * MM), p(23 * MM, 6 * MM)];
        let mut params = request(&f, &centerline);
        params["end_positive"] = f.end[0].clone();
        params["end_negative"] = f.end[1].clone();
        if let Some(radius) = radius {
            params["corner_radius_nm"] = json!(radius);
        }
        route(&mut f.s, params).unwrap_or_else(|error| panic!("{radius:?}: {error}"));
        let positive_net = f.s.project().unwrap().differential_pairs()[0].positive;
        let revision = f.s.revision();
        let reply = f.s.execute(route_length::MEASURE_ROUTES, &json!({"pair": f.pair})).unwrap();
        assert_eq!(f.s.revision(), revision, "the measurement is read-only");
        let report = &reply["route_length"];
        assert_eq!(report["net"]["target"]["net"], json!(positive_net), "{radius:?}: the target defaults to the positive net");
        let pair = &report["pair"];
        assert_eq!(pair["status"], "measured", "{radius:?}: {pair}");
        assert_eq!(pair["pair"], json!(f.pair));
        let bends = pair["bends"].as_array().unwrap();
        assert_eq!(bends.len(), 4, "{radius:?}: {pair}");
        assert_eq!(pair["bend_total"], 4);
        for (bend, (sign, inner)) in bends.iter().zip([(1., "negative"), (-1., "positive"), (-1., "positive"), (1., "negative")]) {
            assert_eq!(bend["kind"], kind, "{radius:?}: {bend}");
            assert_eq!(bend["inner"], inner, "{radius:?}: {bend}");
            assert!((bend["angle_deg"].as_f64().unwrap() - 90.).abs() < 0.01, "{radius:?}: {bend}");
            assert!((bend["pitch_nm"].as_f64().unwrap() - pitch).abs() <= 20., "{radius:?}: {bend}");
            let skew = bend["skew_nm"].as_f64().unwrap();
            assert!((skew - sign * per_bend).abs() <= 30., "{radius:?}: {skew} nm is not {} nm", sign * per_bend);
            let (inner_nm, outer_nm) = (bend["inner_length_nm"].as_f64().unwrap(), bend["outer_length_nm"].as_f64().unwrap());
            assert!((outer_nm - inner_nm - per_bend).abs() <= 30., "{radius:?}: {bend}");
        }
        let nm = |value: &Value| value.as_i64().unwrap_or_else(|| panic!("{radius:?}: not a length: {value}"));
        assert!(nm(&pair["bend_skew_nm"]).abs() <= 5, "{radius:?}: mirrored bends cancel: {pair}");
        assert_eq!(nm(&pair["skew_nm"]), nm(&pair["positive"]["length_nm"]) - nm(&pair["negative"]["length_nm"]));
        assert!(nm(&pair["skew_nm"]).abs() <= 10, "{radius:?}: {pair}");
        assert!((nm(&pair["other_skew_nm"]) - (nm(&pair["skew_nm"]) - nm(&pair["bend_skew_nm"]))).abs() <= 1, "{pair}");
        for side in ["positive", "negative"] {
            let uncoupled = nm(&pair[side]["uncoupled_bends"]);
            assert!(uncoupled > 0, "{radius:?}: the steps at the pads: {pair}");
            assert_eq!(nm(&pair[side]["bends"]), 4 + uncoupled, "{radius:?}: {pair}");
        }
    }

    let mut f = fixture();
    let unknown = f.s.execute(route_length::MEASURE_ROUTES, &json!({"pair": new_pair_id().unwrap()}));
    assert!(matches!(unknown, Err(CommandError::NotFound(_))), "{unknown:?}");
    let neither = f.s.execute(route_length::MEASURE_ROUTES, &json!({}));
    assert!(matches!(neither, Err(CommandError::InvalidParams(_))), "{neither:?}");
}

/// A saved pair can outlive its positive net's retirement while the negative net stays active.
/// Without a target `pcb.measure_routes` then measures the negative net and still returns the
/// pair section: the positive side `unavailable` with its reason, the negative side measured
/// with its length. An explicit target on the retired net is still refused.
#[test]
fn measure_routes_with_only_a_pair_reports_a_retired_positive_side() {
    use crate::nets::Retirement;
    let mut f = fixture();
    let centerline = [p(7 * MM, 6 * MM), p(10 * MM, 6 * MM), p(10 * MM, 10 * MM), p(20 * MM, 10 * MM), p(20 * MM, 6 * MM), p(23 * MM, 6 * MM)];
    let mut params = request(&f, &centerline);
    params["end_positive"] = f.end[0].clone();
    params["end_negative"] = f.end[1].clone();
    route(&mut f.s, params).unwrap();
    let mut project = f.s.project().unwrap().clone();
    let (positive, negative) = (project.differential_pairs()[0].positive, project.differential_pairs()[0].negative);
    let snapshot = crate::board::update::capture_source(&project).unwrap();
    let registry = Arc::make_mut(&mut project.net_registry);
    let record = Arc::make_mut(&mut registry.records).iter_mut().find(|record| record.id == positive).unwrap();
    record.state = State::Retired { snapshot, reason: Retirement::Removed, successors: Vec::new() };

    let report = route_length::measure_routes(&project, &json!({"pair": f.pair})).unwrap();
    assert_eq!(report["net"]["target"]["net"], json!(negative), "the target falls back to the active negative net");
    let pair = &report["pair"];
    assert_eq!(pair["status"], "unavailable", "{pair}");
    assert_eq!(pair["positive"]["status"], "unavailable", "{pair}");
    assert!(pair["positive"]["length_nm"].is_null(), "{pair}");
    assert!(pair["skew_nm"].is_null(), "{pair}");
    assert!(pair["reasons"].as_array().unwrap().iter().any(|reason| reason.as_str().is_some_and(|text| text.starts_with("positive: "))), "{pair}");
    assert_eq!(pair["negative"]["status"], "measured", "{pair}");
    assert!(pair["negative"]["length_nm"].as_i64().is_some_and(|length| length > 0), "{pair}");

    let target = serde_json::to_value(ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net: positive }).unwrap();
    let explicit = route_length::measure_routes(&project, &json!({"pair": f.pair, "target": target}));
    assert!(matches!(explicit, Err(CommandError::Unavailable(_))), "{explicit:?}");
}

/// A fan never joins the coupled run through a stub: on the sensor-node example with its copper
/// removed and header J3 moved so its first two pins sit 1.27 mm either side of the centerline's
/// start, the pads are so close to a sharp first bend that the coupled start could only move up to
/// a few nanometres before it. The route is either refused as turning
/// back or has no leg under a micrometre and no turn sharper than 90° (#2106).
#[test]
fn a_fan_never_joins_the_coupled_run_through_a_stub() {
    let mut s = Session::default();
    s.open_snapshot(crate::persistence::decode_packed(include_bytes!("../../../../../../examples/sensor-node.pc")).unwrap().project);
    let tracks: Vec<Uuid> = view(&s).tracks().iter().map(|track| track.id).collect();
    let vias: Vec<Uuid> = view(&s).vias().iter().map(|via| via.id).collect();
    apply(&mut s, "pcb.delete_tracks", json!({"tracks":tracks,"vias":vias}));
    let pair = new_pair_id().unwrap();
    // J3's pins 1 and 2, 2.54 mm apart, are on two nets; turned round, they sit at x -15.73 and
    // -18.27 mm with the rest of the header farther left.
    let (start_positive, start_negative) = (json!({"footprint":"footprint-242","pad":"1"}), json!({"footprint":"footprint-242","pad":"2"}));
    let (positive, negative) = (net_of(&s, &start_positive), net_of(&s, &start_negative));
    apply(&mut s, CREATE_PAIR, json!({"pair":pair,"name":"TP","positive":positive,"negative":negative}));
    apply(&mut s, SET_FOOTPRINT_TRANSFORM, json!({"footprint":"footprint-242","x_nm":-20_810_000,"y_nm":9 * MM,"rotation":270}));
    assert_eq!((pad_center(&s, &start_positive), pad_center(&s, &start_negative)), (p(-15_730_000, 9 * MM), p(-18_270_000, 9 * MM)));
    let layer = copper_layers(&s)[0];
    let request = json!({"pair":pair,"layer":layer,"width_nm":150_000,"gap_nm":300_000,
        "centerline":[p(-17 * MM, 9 * MM), p(-15 * MM, 11 * MM), p(-11 * MM, 7 * MM)],
        "start_positive":start_positive,"start_negative":start_negative,"dry_run":true});
    match route(&mut s, request) {
        Err(error) => assert!(error.contains("turn back"), "{error}"),
        Ok(reply) => {
            for member in ["positive", "negative"] {
                let track = points(&reply, member);
                for leg in track.windows(2) {
                    assert!(
                        geometry::distance(leg[0], leg[1]) >= 1_000.,
                        "{member}: a {:.0} nm leg in {track:?}",
                        geometry::distance(leg[0], leg[1])
                    );
                }
                for corner in track.windows(3) {
                    let turn = geometry::dot(geometry::direction(corner[0], corner[1]), geometry::direction(corner[1], corner[2]));
                    assert!(turn >= -1e-9, "{member}: a turn of more than 90° at {:?} in {track:?}", corner[1]);
                }
            }
        }
    }
}
