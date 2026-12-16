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

const MM: i64 = 1_000_000;

/// A point in whole nanometres.
fn p(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// A board with a differential pair between two pairs of 0402 resistors, and a spare part.
struct Fixture {
    s: Session,
    pair: Uuid,
    layer: Uuid,
    /// Start pads, positive then negative: pad 2 (the right pad) of the parts at (5, 5) mm and
    /// (5, 7) mm.
    start: [Value; 2],
    /// End pads, positive then negative: pad 1 (the left pad) of the parts at (25, 5) mm and
    /// (25, 7) mm.
    end: [Value; 2],
    /// The spare part's footprint ID, placed at (15, 15) mm, off every route below.
    spare: String,
}

/// Apply one command at the current revision.
fn apply(s: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params).unwrap_or_else(|error| panic!("{command}: {error}"));
}

/// Five placed 0402 resistors on a two-layer board. Terminal 2 of the part at (5, 5) mm joins
/// terminal 1 of the part at (25, 5) mm (the positive net), and likewise one row lower at
/// y = 7 mm (the negative net); both nets are promoted and saved as one differential pair. The
/// spare part's terminal 1 joins terminal 1 of the part at (5, 5) mm on a third net.
fn fixture() -> Fixture {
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
    apply(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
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
    let net_of = |s: &Session, address: &Value| {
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
    };
    let (positive, negative) = (net_of(&s, &start[0]), net_of(&s, &start[1]));
    let pair = new_pair_id().unwrap();
    apply(&mut s, CREATE_PAIR, json!({"pair":pair,"name":"USB_D","positive":positive,"negative":negative}));
    let layer = copper_layers(&s)[0];
    let spare = footprint_at(&s, places[4]);
    Fixture { s, pair, layer, start, end, spare }
}

/// A route request along `centerline` at 0.2 mm width and 0.2 mm gap, from the start pads.
fn request(f: &Fixture, centerline: &[Point]) -> Value {
    json!({"pair":f.pair,"layer":f.layer,"centerline":centerline,"width_nm":200_000,"gap_nm":200_000,
        "start_positive":f.start[0],"start_negative":f.start[1]})
}

/// Run the command at the current revision and return its reply or the refusal text.
fn route(s: &mut Session, mut params: Value) -> Result<Value, String> {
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
/// a diagonal and a straight leg, run 0.4 mm apart center to center and fan out to their end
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
        assert_eq!(row["track_ids"].as_array().unwrap().len(), 5, "{member}: two fan legs at each end and the coupled run");
        assert_eq!(row["routed"]["path"]["status"], "measured", "{member}: {}", row["routed"]);
        assert!((row["routed"]["path"]["length_nm"].as_i64().unwrap() - row["length_nm"].as_i64().unwrap()).abs() <= 2, "{member}: {row}");
    }
    assert_eq!(points(&reply, "positive")[0], p(5_525_000, 5 * MM));
    assert_eq!(points(&reply, "positive")[2], p(7 * MM, 5_800_000));
    assert_eq!(points(&reply, "negative")[2], p(7 * MM, 6_200_000));
    assert_eq!(report["skew_nm"], 0);
    assert_eq!(view(&f.s).tracks().len(), 10);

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
            assert_eq!(track[1].y_nm != track[0].y_nm, diagonal_first, "{converge} {member}: {track:?}");
        }
    }
    let mut req = request(&f, &[p(x + 2 * MM, y), p(x + 8 * MM, y)]);
    req["start_converge"] = json!("middle");
    assert!(route(&mut f.s, req).unwrap_err().contains("pads or pair"));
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
        // measures a track that ends inside a via from that end and does not count the land's
        // copper, so the 45° steps lying wholly inside a via's land are not routed length.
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
        assert!((routed as f64 - (length as f64 - steps)).abs() <= 4., "{member}: {path}, {steps} nm inside via lands");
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
/// pair needs the centerline to run straight on through it, and a change at the last point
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
        assert_eq!(report[member]["sections"].as_array().unwrap().len(), 1);
    }
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
}

/// An explicit convergence the fan cannot take is refused instead of answered with the other
/// way; the way it can take is kept, and a straight fan ignores the choice.
#[test]
fn an_unavailable_convergence_is_refused() {
    let clear = |_: &[Point]| Ok(true);
    // Running on downwards, only the way with its 45° leg at the pad does not turn back.
    let (pad, join, onward) = (p(0, 0), p(3 * MM, MM), (0., -1.));
    let at_pads = fan_for("start", (pad, Some("pads")), join, onward, clear).unwrap();
    assert!(geometry::converges_at_pad(&at_pads));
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
