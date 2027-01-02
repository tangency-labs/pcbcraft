//! Route-length measurement through the shared command path. All copper enters
//! through the ordinary board commands; thicknesses come from the setup command.

use super::MEASURE_ROUTES;
use crate::{
    ADD_TRACKS, ADD_VIA, CommandError, SET_FOOTPRINT_TRANSFORM, Session,
    board::{
        power::tests::command::drop_command::{known_thickness, net_pads, routed_path, zone_fed_net},
        track::tests::{copper_layers, routed_fixture, view},
    },
    schematic::Point,
};
use serde_json::{Value, json};

/// Measure one net, optionally between two pads.
fn measure(session: &mut Session, target: &Value, ends: Option<(&Value, &Value)>) -> Result<Value, CommandError> {
    let mut params = json!({"target": target});
    if let Some((from, to)) = ends {
        params["from"] = from.clone();
        params["to"] = to.clone();
    }
    session.execute(MEASURE_ROUTES, &params)
}

/// A pad's current center by its `{footprint, pad}` address.
fn center(session: &Session, address: &Value) -> Point {
    view(session)
        .footprints()
        .find(|footprint| footprint.id == address["footprint"])
        .and_then(|footprint| footprint.pads.into_iter().find(|pad| pad.number == address["pad"]))
        .expect("the addressed pad is placed")
        .center
}

/// Add one straight polyline on a layer.
fn route(session: &mut Session, layer: uuid::Uuid, points: &[Point]) {
    let board = view(session).target.board;
    session
        .apply(ADD_TRACKS, &json!({"board":board,"layer":layer,"points":points,"width_nm":200_000,"expected_revision":session.revision()}))
        .unwrap();
}

/// Read an integer length field.
fn nm(value: &Value) -> i64 {
    value.as_i64().unwrap_or_else(|| panic!("not a length: {value}"))
}

/// The issue's repro: three segments on top, a via and one segment on the back
/// to a back-side pad. The path and net totals agree, layers are split, the via
/// barrel is reported separately from the 1.55 mm dielectric, and the reply is
/// read-only.
#[test]
fn measures_three_top_segments_a_via_and_a_back_segment() {
    let mut session = routed_fixture();
    let board = view(&session).target.board;
    let layers = copper_layers(&session);
    known_thickness(&mut session, board);
    let (_, pads, target) = net_pads(&session);
    let (from, to) = (pads[0].1.clone(), pads[2].1.clone());
    let placed = view(&session).footprints().find(|footprint| footprint.id == to["footprint"]).unwrap();
    session
        .apply(
            SET_FOOTPRINT_TRANSFORM,
            &json!({"footprint":placed.id,"x_nm":placed.position.x_nm,"y_nm":placed.position.y_nm,"rotation":placed.rotation,"side":"back","expected_revision":session.revision()}),
        )
        .unwrap();
    let (a, b) = (center(&session, &from), center(&session, &to));
    let low = a.y_nm - 3_000_000;
    let via = Point { x_nm: b.x_nm, y_nm: a.y_nm - 5_000_000 };
    session
        .apply(ADD_VIA, &json!({"board":board,"at":via,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":session.revision()}))
        .unwrap();
    route(&mut session, layers[0], &[a, Point { x_nm: a.x_nm, y_nm: low }, Point { x_nm: b.x_nm, y_nm: low }, via]);
    route(&mut session, layers[1], &[via, b]);
    let top = 3_000_000 + (b.x_nm - a.x_nm).abs() + 2_000_000;
    let back = b.y_nm - via.y_nm;

    let revision = session.revision();
    let before = session.snapshot().unwrap();
    let reply = measure(&mut session, &target, Some((&from, &to))).unwrap();
    assert_eq!(session.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()), "the measurement must not touch the document");
    assert_eq!(reply["revision"], revision);
    let report = &reply["route_length"];
    assert_eq!(report["version"], 1);
    assert_eq!(report["board"]["board"], json!(board));

    let totals = &report["totals"];
    assert_eq!(nm(&totals["length_nm"]), top + back);
    assert_eq!(totals["tracks"], 4);
    assert_eq!(totals["arcs"], 0);
    assert_eq!(totals["vias"], 1);
    let rows = totals["layers"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0]["layer"], json!(layers[0]));
    assert_eq!(nm(&rows[0]["length_nm"]), top);
    assert_eq!(rows[0]["tracks"], 3);
    assert_eq!(nm(&rows[1]["length_nm"]), back);
    assert_eq!(totals["via_barrels"][0]["vias"], 1);
    assert_eq!(nm(&totals["via_barrels"][0]["length_nm"]), 1_550_000);
    assert_eq!(nm(&totals["with_vias_nm"]), top + back + 1_550_000);

    let path = &report["path"];
    assert_eq!(path["status"], "measured", "reasons: {}", path["reasons"]);
    assert_eq!(path["from"], from);
    assert_eq!(path["to"], to);
    assert_eq!(nm(&path["length_nm"]), top + back);
    assert_eq!(nm(&path["layers"][0]["length_nm"]), top);
    assert_eq!(nm(&path["layers"][1]["length_nm"]), back);
    let vias = path["vias"].as_array().unwrap();
    assert_eq!(vias.len(), 1);
    assert_eq!(vias[0]["layers"][0]["layer"], json!(layers[0]), "the path enters the via on top");
    assert_eq!(vias[0]["layers"][1]["layer"], json!(layers[1]));
    assert_eq!(nm(&path["barrel_length_nm"]), 1_550_000);
    assert_eq!(nm(&path["with_vias_nm"]), top + back + 1_550_000);
    assert_eq!(path["object_total"], 5, "four tracks and the via");
    assert_eq!(path["stub_total"], 0);
    assert!(report["conventions"]["pad_entry"].as_str().unwrap().contains("own end"));

    // Inspection carries each track's own length for summing a selection.
    let inspected = session.inspect();
    let tracks = inspected["project"]["boards"][0]["tracks"].as_array().unwrap();
    assert_eq!(tracks.iter().map(|track| nm(&track["length_nm"])).sum::<i64>(), top + back);
}

/// An unknown dielectric leaves barrel lengths null and says so, while the
/// routed copper length is still measured.
#[test]
fn unknown_barrel_height_is_null_with_a_reason() {
    let mut session = routed_fixture();
    let board = view(&session).target.board;
    let layers = copper_layers(&session);
    known_thickness(&mut session, board);
    let mut setup = serde_json::to_value(session.project().unwrap().board.setup.as_ref().unwrap()).unwrap();
    for stratum in setup["stackup"]["strata"].as_array_mut().unwrap() {
        if stratum["kind"] != "copper" {
            let stratum = stratum.as_object_mut().unwrap();
            stratum.remove("thickness_nm");
            stratum.remove("thickness_tolerance_nm");
        }
    }
    session.apply(crate::SET_BOARD_SETUP, &json!({"board":board,"setup":setup,"expected_revision":session.revision()})).unwrap();
    let (_, pads, target) = net_pads(&session);
    let (from, to) = (pads[0].1.clone(), pads[2].1.clone());
    let (a, b) = (center(&session, &from), center(&session, &to));
    let (mid_a, mid_b) = (Point { x_nm: a.x_nm, y_nm: a.y_nm - 3_000_000 }, Point { x_nm: b.x_nm, y_nm: a.y_nm - 3_000_000 });
    for at in [mid_a, mid_b] {
        session
            .apply(ADD_VIA, &json!({"board":board,"at":at,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":session.revision()}))
            .unwrap();
    }
    route(&mut session, layers[0], &[a, mid_a]);
    route(&mut session, layers[1], &[mid_a, mid_b]);
    route(&mut session, layers[0], &[mid_b, b]);
    let reply = measure(&mut session, &target, Some((&from, &to))).unwrap();
    let report = &reply["route_length"];
    let path = &report["path"];
    assert_eq!(path["status"], "measured", "reasons: {}", path["reasons"]);
    assert_eq!(nm(&path["length_nm"]), 6_000_000 + (b.x_nm - a.x_nm));
    assert_eq!(path["vias"].as_array().unwrap().len(), 2);
    assert!(path["barrel_length_nm"].is_null());
    assert!(path["with_vias_nm"].is_null());
    assert!(path["reasons"][0].as_str().unwrap().contains("distance is unspecified"));
    assert!(report["totals"]["barrel_length_nm"].is_null());
    assert!(report["totals"]["via_barrels"][0]["length_nm"].is_null());
    assert!(report["totals"]["reasons"][0].as_str().unwrap().contains("distance is unspecified"));
}

/// A track that ends off-centre inside the source pad is measured from its own
/// end, with no stub inside the land.
#[test]
fn off_centre_track_end_inside_a_pad_is_measured_from_the_end() {
    let mut session = routed_fixture();
    let layer = copper_layers(&session)[0];
    let (_, pads, target) = net_pads(&session);
    let (from, to) = (pads[0].1.clone(), pads[2].1.clone());
    let (a, b) = (center(&session, &from), center(&session, &to));
    let start = Point { x_nm: a.x_nm + 80_000, y_nm: a.y_nm };
    let low = a.y_nm - 3_000_000;
    route(&mut session, layer, &[start, Point { x_nm: start.x_nm, y_nm: low }, Point { x_nm: b.x_nm, y_nm: low }, b]);
    let reply = measure(&mut session, &target, Some((&from, &to))).unwrap();
    let path = &reply["route_length"]["path"];
    assert_eq!(path["status"], "measured", "reasons: {}", path["reasons"]);
    assert_eq!(nm(&path["length_nm"]), 6_000_000 + (b.x_nm - start.x_nm));
    assert_eq!(path["stub_total"], 0, "{}", path["stubs"]);
}

/// A T-junction branch is a stub: the path length is unchanged and the branch
/// is reported separately with its length and where it leaves the path.
#[test]
fn t_junction_branch_is_a_separate_stub() {
    let (mut session, from, to, target, _) = routed_path();
    let layer = copper_layers(&session)[0];
    let (a, b) = (center(&session, &from), center(&session, &to));
    let low = a.y_nm - 3_000_000;
    let tap = Point { x_nm: (a.x_nm + b.x_nm) / 2, y_nm: low };
    route(&mut session, layer, &[tap, Point { x_nm: tap.x_nm, y_nm: low - 1_000_000 }]);
    let reply = measure(&mut session, &target, Some((&from, &to))).unwrap();
    let report = &reply["route_length"];
    let path = &report["path"];
    assert_eq!(path["status"], "measured", "reasons: {}", path["reasons"]);
    assert_eq!(nm(&path["length_nm"]), 6_000_000 + (b.x_nm - a.x_nm));
    assert_eq!(path["stub_total"], 1, "{}", path["stubs"]);
    let stub = &path["stubs"][0];
    assert_eq!(nm(&stub["length_nm"]), 1_000_000);
    assert_eq!(nm(&stub["offset_nm"]), 3_000_000 + (tap.x_nm - a.x_nm));
    assert_eq!(stub["object_total"], 1);
    assert_eq!(stub["pads"], json!([]));
    assert_eq!(nm(&report["totals"]["length_nm"]), 6_000_000 + (b.x_nm - a.x_nm) + 1_000_000);
}

/// A route that starts and ends with short pieces drawn wholly inside its end pads measures
/// the same as one track from the pad centres: each piece is drawn copper on the path, so the
/// path and the net totals agree and the inner pieces are neither dropped nor stubs.
#[test]
fn pieces_drawn_inside_the_end_pads_count_on_the_path() {
    let mut session = routed_fixture();
    let layer = copper_layers(&session)[0];
    let (_, pads, target) = net_pads(&session);
    let (from, to) = (pads[0].1.clone(), pads[2].1.clone());
    let (a, b) = (center(&session, &from), center(&session, &to));
    let low = a.y_nm - 3_000_000;
    let (inner_a, inner_b) = (Point { x_nm: a.x_nm + 50_000, y_nm: a.y_nm }, Point { x_nm: b.x_nm - 50_000, y_nm: b.y_nm });
    route(&mut session, layer, &[a, inner_a, Point { x_nm: inner_a.x_nm, y_nm: low }, Point { x_nm: inner_b.x_nm, y_nm: low }, inner_b, b]);
    let reply = measure(&mut session, &target, Some((&from, &to))).unwrap();
    let report = &reply["route_length"];
    let path = &report["path"];
    assert_eq!(path["status"], "measured", "reasons: {}", path["reasons"]);
    assert_eq!(nm(&path["length_nm"]), 6_000_000 + (b.x_nm - a.x_nm), "the pieces inside the pads count");
    assert_eq!(nm(&report["totals"]["length_nm"]), nm(&path["length_nm"]));
    assert_eq!(path["object_total"], 5, "every drawn track is on the path");
    assert_eq!(path["stub_total"], 0, "{}", path["stubs"]);
}

/// A track that stops inside a via's land and a short piece from there to the via's centre
/// both count: the path crosses the via where the drawn copper reaches it.
#[test]
fn a_short_piece_ending_at_a_via_centre_counts() {
    let mut session = routed_fixture();
    let board = view(&session).target.board;
    let layers = copper_layers(&session);
    known_thickness(&mut session, board);
    let (_, pads, target) = net_pads(&session);
    let (from, to) = (pads[0].1.clone(), pads[2].1.clone());
    let (a, b) = (center(&session, &from), center(&session, &to));
    let (mid_a, mid_b) = (Point { x_nm: a.x_nm, y_nm: a.y_nm - 3_000_000 }, Point { x_nm: b.x_nm, y_nm: a.y_nm - 3_000_000 });
    for at in [mid_a, mid_b] {
        session
            .apply(ADD_VIA, &json!({"board":board,"at":at,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":session.revision()}))
            .unwrap();
    }
    // The top track stops 0.1 mm short of the first via's centre, inside its 0.25 mm land.
    let short = Point { x_nm: a.x_nm, y_nm: mid_a.y_nm + 100_000 };
    route(&mut session, layers[0], &[a, short]);
    route(&mut session, layers[0], &[short, mid_a]);
    route(&mut session, layers[1], &[mid_a, mid_b]);
    route(&mut session, layers[0], &[mid_b, b]);
    let reply = measure(&mut session, &target, Some((&from, &to))).unwrap();
    let report = &reply["route_length"];
    let path = &report["path"];
    assert_eq!(path["status"], "measured", "reasons: {}", path["reasons"]);
    let length = 6_000_000 + (b.x_nm - a.x_nm);
    assert_eq!(nm(&path["length_nm"]), length, "the 0.1 mm piece inside the via counts");
    assert_eq!(nm(&report["totals"]["length_nm"]), length);
    assert_eq!(path["vias"].as_array().unwrap().len(), 2);
    assert_eq!(nm(&path["with_vias_nm"]), length + 2 * 1_550_000);
    assert_eq!(path["object_total"], 6, "four tracks and two vias");
    assert_eq!(path["stub_total"], 0, "{}", path["stubs"]);
}

/// A route drawn from each pad centre with a first joint just inside, exactly on or just past
/// the edge of the 0.6 mm square land measures the drawn copper from the pad centres in all
/// three cases. Past the edge the next track's copper still reaches the land, so that joint
/// counts as reaching the land like one inside it, rather than the land joining the next
/// track at the overlap and closing a loop with the first piece.
#[test]
fn a_first_joint_at_the_pad_edge_measures_from_the_centre() {
    for lead in [290_000, 300_000, 302_000] {
        let mut session = routed_fixture();
        let layer = copper_layers(&session)[0];
        let (_, pads, target) = net_pads(&session);
        let (from, to) = (pads[0].1.clone(), pads[2].1.clone());
        let (a, b) = (center(&session, &from), center(&session, &to));
        let low = a.y_nm - 3_000_000;
        route(
            &mut session,
            layer,
            &[
                a,
                Point { x_nm: a.x_nm, y_nm: a.y_nm - lead },
                Point { x_nm: a.x_nm, y_nm: low },
                Point { x_nm: b.x_nm, y_nm: low },
                Point { x_nm: b.x_nm, y_nm: b.y_nm - lead },
                b,
            ],
        );
        let reply = measure(&mut session, &target, Some((&from, &to))).unwrap();
        let report = &reply["route_length"];
        let path = &report["path"];
        assert_eq!(path["status"], "measured", "lead {lead}, reasons: {}", path["reasons"]);
        let length = 6_000_000 + (b.x_nm - a.x_nm);
        assert_eq!(nm(&path["length_nm"]), length, "lead {lead}: the path runs from the pad centres");
        assert_eq!(nm(&report["totals"]["length_nm"]), length, "lead {lead}");
        assert_eq!(path["object_total"], 5, "lead {lead}: every drawn track is on the path");
        assert_eq!(path["stub_total"], 0, "lead {lead}: {}", path["stubs"]);
    }
}

/// A piece drawn inside both a pad and a via placed in that pad is one piece of the route,
/// not two parallel ones: it counts once, from its own free end, even though the track
/// leaving the land starts deeper inside it.
#[test]
fn a_piece_inside_a_pad_and_its_via_counts_once() {
    let mut session = routed_fixture();
    let board = view(&session).target.board;
    let layer = copper_layers(&session)[0];
    let (_, pads, target) = net_pads(&session);
    let (from, to) = (pads[0].1.clone(), pads[2].1.clone());
    let (a, b) = (center(&session, &from), center(&session, &to));
    session
        .apply(ADD_VIA, &json!({"board":board,"at":a,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":session.revision()}))
        .unwrap();
    // The route starts 0.05 mm off the pad's centre, inside the pad and the via, and leaves
    // from the centre.
    let start = Point { x_nm: a.x_nm + 50_000, y_nm: a.y_nm };
    let low = a.y_nm - 3_000_000;
    route(&mut session, layer, &[start, a, Point { x_nm: a.x_nm, y_nm: low }, Point { x_nm: b.x_nm, y_nm: low }, b]);
    let reply = measure(&mut session, &target, Some((&from, &to))).unwrap();
    let report = &reply["route_length"];
    let path = &report["path"];
    assert_eq!(path["status"], "measured", "reasons: {}", path["reasons"]);
    let length = 50_000 + 6_000_000 + (b.x_nm - a.x_nm);
    assert_eq!(nm(&path["length_nm"]), length, "the piece inside the pad and the via counts once");
    assert_eq!(nm(&report["totals"]["length_nm"]), length);
    assert_eq!(path["stub_total"], 0, "{}", path["stubs"]);
}

/// A track that ends on the middle of a piece drawn wholly inside a via's land reaches the
/// land along both halves of the piece: the routed length through the via is not unique, so
/// the path is `ambiguous` rather than measured with one half dropped.
#[test]
fn a_track_ending_on_a_piece_inside_a_via_is_ambiguous() {
    let mut session = routed_fixture();
    let board = view(&session).target.board;
    let layers = copper_layers(&session);
    known_thickness(&mut session, board);
    let (_, pads, target) = net_pads(&session);
    let (from, to) = (pads[0].1.clone(), pads[2].1.clone());
    let (a, b) = (center(&session, &from), center(&session, &to));
    let (mid_a, mid_b) = (Point { x_nm: a.x_nm, y_nm: a.y_nm - 3_000_000 }, Point { x_nm: b.x_nm, y_nm: a.y_nm - 3_000_000 });
    for at in [mid_a, mid_b] {
        session
            .apply(ADD_VIA, &json!({"board":board,"at":at,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":session.revision()}))
            .unwrap();
    }
    // A 0.2 mm piece across the first via's 0.25 mm land, and the top track ending on its middle.
    route(&mut session, layers[0], &[Point { x_nm: mid_a.x_nm - 100_000, y_nm: mid_a.y_nm }, Point { x_nm: mid_a.x_nm + 100_000, y_nm: mid_a.y_nm }]);
    route(&mut session, layers[0], &[a, mid_a]);
    route(&mut session, layers[1], &[mid_a, mid_b]);
    route(&mut session, layers[0], &[mid_b, b]);
    let reply = measure(&mut session, &target, Some((&from, &to))).unwrap();
    let path = &reply["route_length"]["path"];
    assert_eq!(path["status"], "ambiguous", "{path}");
    assert!(path["reasons"][0].as_str().unwrap().contains("parallel"), "{path}");
}

/// The pass-through fixture: the session, the measured target, the from and to pad
/// addresses and the two pad centres.
type PassThrough = (Session, Value, Value, Value, Point, Point);

/// A route from the first net pad to the third through a 1 mm via 3 mm below the first pad,
/// down to the back layer and up again through a 0.5 mm via under the third pad. `top` gives
/// the top-layer polylines from the first pad to the first via from the first pad's centre
/// and the via's centre; they are added before the rest of the route.
fn pass_through_fixture(top: &dyn Fn(Point, Point) -> Vec<Vec<Point>>) -> PassThrough {
    let mut session = routed_fixture();
    let board = view(&session).target.board;
    let layers = copper_layers(&session);
    known_thickness(&mut session, board);
    let (_, pads, target) = net_pads(&session);
    let (from, to) = (pads[0].1.clone(), pads[2].1.clone());
    let (a, b) = (center(&session, &from), center(&session, &to));
    let (mid_a, mid_b) = (Point { x_nm: a.x_nm, y_nm: a.y_nm - 3_000_000 }, Point { x_nm: b.x_nm, y_nm: a.y_nm - 3_000_000 });
    for (at, diameter) in [(mid_a, 1_000_000), (mid_b, 500_000)] {
        session
            .apply(ADD_VIA, &json!({"board":board,"at":at,"via_diameter_nm":diameter,"via_drill_nm":300_000,"expected_revision":session.revision()}))
            .unwrap();
    }
    for points in top(a, mid_a) {
        route(&mut session, layers[0], &points);
    }
    route(&mut session, layers[1], &[mid_a, mid_b]);
    route(&mut session, layers[0], &[mid_b, b]);
    (session, target, from, to, a, b)
}

/// A track passing straight through a via's land, with copper arriving on both sides and no
/// free end inside, reaches the via at the point of its copper nearest the via's centre,
/// however the drawn copper is split. The top route enters the 0.5 mm land 0.25 mm before
/// the centre, leaves it 0.3 mm past the centre and goes on 0.7 mm as a stub. Drawn whole,
/// with the inner piece split at the centre, with the incoming track split 0.48 mm before
/// the centre inside the land, or both, the path reaches the via at its centre: 3 mm on top,
/// and the 1 mm from the centre to the stub's end is the stub. Joining at the deeper end of
/// a track arriving from outside would instead depend on where the incoming track is split.
/// Every piece is longer than the 0.2 mm track width, so pieces meet only where they are
/// drawn to meet.
#[test]
fn a_track_through_a_via_land_measures_the_same_when_split() {
    let measured = |split_inner: bool, split_incoming: bool| {
        let (mut session, target, from, to, a, b) = pass_through_fixture(&|a, mid_a| {
            let at = |offset: i64| Point { x_nm: mid_a.x_nm, y_nm: mid_a.y_nm + offset };
            let mut top = vec![a];
            if split_incoming {
                top.push(at(480_000));
            }
            top.push(at(250_000));
            if split_inner {
                top.push(mid_a);
            }
            top.extend([at(-300_000), at(-1_000_000)]);
            vec![top]
        });
        let reply = measure(&mut session, &target, Some((&from, &to))).unwrap();
        let path = reply["route_length"]["path"].clone();
        let case = format!("inner split {split_inner}, incoming split {split_incoming}");
        assert_eq!(path["status"], "measured", "{case}, reasons: {}", path["reasons"]);
        assert_eq!(path["stub_total"], 1, "{case}: {}", path["stubs"]);
        assert_eq!(nm(&path["stubs"][0]["length_nm"]), 1_000_000, "{case}: the stub runs from the via centre");
        assert_eq!(nm(&path["length_nm"]), 6_000_000 + (b.x_nm - a.x_nm), "{case}: the path reaches the via at its centre");
    };
    for (split_inner, split_incoming) in [(false, false), (true, false), (false, true), (true, true)] {
        measured(split_inner, split_incoming);
    }
}

/// A piece drawn wholly inside a via's land and crossed in its middle by a track that passes
/// through the land without ending inside it reaches the land along both halves, as a track
/// ending on the piece's middle does: the crossing track joins the via at the via's centre,
/// 0.2 mm past the crossing, so each half of the piece closes a loop beside the path and the
/// routed length is not unique.
#[test]
fn a_track_crossing_a_piece_inside_a_via_is_ambiguous() {
    // The piece runs across the land 0.2 mm before the centre; the top track runs from the
    // first pad straight through the via's centre and on 1 mm past it.
    let (mut session, target, from, to, _, _) = pass_through_fixture(&|a, mid_a| {
        let piece_y = mid_a.y_nm + 200_000;
        vec![
            vec![Point { x_nm: mid_a.x_nm - 300_000, y_nm: piece_y }, Point { x_nm: mid_a.x_nm + 200_000, y_nm: piece_y }],
            vec![a, Point { x_nm: mid_a.x_nm, y_nm: mid_a.y_nm - 1_000_000 }],
        ]
    });
    let reply = measure(&mut session, &target, Some((&from, &to))).unwrap();
    let path = &reply["route_length"]["path"];
    assert_eq!(path["status"], "ambiguous", "{path}");
    assert!(path["reasons"][0].as_str().unwrap().contains("parallel"), "{path}");
}

/// An arc passing through a via's land, with copper arriving on both sides and no free end
/// inside, reaches the via at the point of its curve nearest the via's centre, however the
/// arc is split. The arc has a 1.3 mm radius and its circle runs through the 1 mm via's
/// centre; it sweeps from 0.78 mm above the centre to 0.78 mm below it, outside the land at
/// both ends, and a straight track runs from the first pad to its lower end. Drawn whole, the
/// via meets the arc at its centre. Split 0.32 mm below the centre, 0.32 mm above it, or
/// both, the pieces end inside the land and the join is placed on the curve at the centre
/// by angle, so the path is the track, the arc from its lower end to the centre (radius
/// times the swept angle) and the rest of the route, and the arc beyond the centre is the
/// stub. An arc that could join only at its ends would reach the via at the split, which
/// moves with it.
#[test]
fn an_arc_through_a_via_land_measures_the_same_when_split() {
    // Points on the 1.3 mm circle at whole nanometres: (52, 39) and (63, 16) times 20 um
    // have length 65 times 20 um.
    let scale = 20_000;
    let radius = 65 * scale;
    // The arc's centre lies 1.3 mm left of the via's centre, which is 3 mm above the first pad.
    let centre_of = |a: Point| Point { x_nm: a.x_nm - radius, y_nm: a.y_nm - 3_000_000 };
    let measured = |split_at: &[(i64, i64)]| {
        let (mut session, target, from, to, a, b) = pass_through_fixture(&|a, _| {
            let centre = centre_of(a);
            vec![vec![a, Point { x_nm: centre.x_nm + 52 * scale, y_nm: centre.y_nm + 39 * scale }]]
        });
        let centre = centre_of(a);
        let on_circle = |(x, y): (i64, i64)| Point { x_nm: centre.x_nm + x * scale, y_nm: centre.y_nm + y * scale };
        // Clockwise in board coordinates (Y down) runs from the upper end to the lower one.
        let mut points = vec![on_circle((52, -39))];
        points.extend(split_at.iter().copied().map(on_circle));
        points.push(on_circle((52, 39)));
        let layer = copper_layers(&session)[0];
        let arcs: Vec<Value> = points
            .windows(2)
            .enumerate()
            .map(|(index, pair)| {
                json!({
                    "id": uuid::Uuid::from_u128(0x726c656e_0000_4000_8000_000000000100 + index as u128),
                    "layer": layer, "width_nm": 200_000, "center": centre, "start": pair[0], "end": pair[1], "direction": "clockwise"
                })
            })
            .collect();
        let board = view(&session).target.board;
        session.apply(crate::board::arc::SET_ARCS, &json!({"board":board,"arcs":arcs,"expected_revision":session.revision()})).unwrap();
        let reply = measure(&mut session, &target, Some((&from, &to))).unwrap();
        let path = reply["route_length"]["path"].clone();
        let case = format!("split at {split_at:?}");
        assert_eq!(path["status"], "measured", "{case}, reasons: {}", path["reasons"]);
        let half_arc = radius as f64 * 39_f64.atan2(52.);
        let track = (260_000_f64).hypot(2_220_000.);
        assert_eq!(path["stub_total"], 1, "{case}: {}", path["stubs"]);
        let stub = nm(&path["stubs"][0]["length_nm"]);
        assert!((stub as f64 - half_arc).abs() <= 2., "{case}: the stub is the arc beyond the via centre, {stub} vs {half_arc}");
        let expected = track + half_arc + 3_000_000. + (b.x_nm - a.x_nm) as f64;
        let length = nm(&path["length_nm"]);
        assert!((length as f64 - expected).abs() <= 2., "{case}: the path reaches the via at its centre, {length} vs {expected}");
    };
    let cases: [&[(i64, i64)]; 4] = [&[], &[(63, 16)], &[(63, -16)], &[(63, -16), (63, 16)]];
    for split_at in cases {
        measured(split_at);
    }
}

/// An arc route counts its swept length, in the path, the totals and the record's own length.
#[test]
fn arc_counts_its_swept_length() {
    let mut session = routed_fixture();
    let board = view(&session).target.board;
    let layer = copper_layers(&session)[0];
    let (_, pads, target) = net_pads(&session);
    let (from, to) = (pads[0].1.clone(), pads[2].1.clone());
    let (a, b) = (center(&session, &from), center(&session, &to));
    let middle = Point { x_nm: (a.x_nm + b.x_nm) / 2, y_nm: a.y_nm };
    let arc = json!({
        "id": uuid::Uuid::from_u128(0x726c656e_0000_4000_8000_000000000001),
        "layer": layer, "width_nm": 200_000, "center": middle, "start": a, "end": b, "direction": "clockwise"
    });
    session.apply(crate::board::arc::SET_ARCS, &json!({"board":board,"arcs":[arc],"expected_revision":session.revision()})).unwrap();
    let swept = (std::f64::consts::PI * ((b.x_nm - a.x_nm) / 2) as f64).round() as i64;
    let reply = measure(&mut session, &target, Some((&from, &to))).unwrap();
    let report = &reply["route_length"];
    assert_eq!(report["path"]["status"], "measured", "reasons: {}", report["path"]["reasons"]);
    assert!((nm(&report["path"]["length_nm"]) - swept).abs() <= 1, "{} vs {swept}", report["path"]["length_nm"]);
    assert_eq!(report["totals"]["arcs"], 1);
    assert_eq!(report["path"]["layers"][0]["arcs"], 1);
    let stored = &view(&session).arc_tracks()[0];
    assert!((stored.length_nm().unwrap() - swept).abs() <= 1);
}

/// A pad with no copper route is not connected, never a zero length.
#[test]
fn unrouted_pad_is_not_connected() {
    let (mut session, from, _, target, spare) = routed_path();
    let reply = measure(&mut session, &target, Some((&from, &spare))).unwrap();
    let path = &reply["route_length"]["path"];
    assert_eq!(path["status"], "not_connected");
    assert!(path.get("length_nm").is_none());
    let (fault, far) = (&path["fault"], center(&session, &spare));
    assert_eq!((&fault["kind"], &fault["points"][1]), (&json!("gap"), &json!(far)), "{fault}");
    assert_eq!(fault["pads"], json!([spare]), "the pad without copper");
}

/// A track that stops short of the pad is a gap from its open end to the pad, and two ends that
/// stop short of each other are a gap between those ends.
#[test]
fn a_gap_is_given_by_its_two_nearest_ends() {
    let mut session = routed_fixture();
    let layer = copper_layers(&session)[0];
    let (_, pads, target) = net_pads(&session);
    let (from, to) = (pads[0].1.clone(), pads[2].1.clone());
    let (a, b) = (center(&session, &from), center(&session, &to));
    let add = |session: &mut Session, points: &[Point]| {
        let board = view(session).target.board;
        let params = json!({"board":board,"layer":layer,"width_nm":200_000,"points":points,"expected_revision":session.revision()});
        session.apply(crate::ADD_TRACKS, &params).unwrap();
    };
    let (turn, open) = (Point { x_nm: a.x_nm, y_nm: a.y_nm + 5_000_000 }, Point { x_nm: b.x_nm - 2_000_000, y_nm: b.y_nm + 5_000_000 });
    add(&mut session, &[a, turn, open]);
    let reply = measure(&mut session, &target, Some((&from, &to))).unwrap();
    let fault = &reply["route_length"]["path"]["fault"];
    assert_eq!((&fault["kind"], &fault["points"]), (&json!("gap"), &json!([open, b])), "{fault}");
    let other = Point { x_nm: open.x_nm + 400_000, y_nm: open.y_nm };
    add(&mut session, &[b, Point { x_nm: b.x_nm, y_nm: open.y_nm }, other]);
    let reply = measure(&mut session, &target, Some((&from, &to))).unwrap();
    let fault = &reply["route_length"]["path"]["fault"];
    assert_eq!((&fault["points"], &fault["pads"]), (&json!([open, other]), &json!([])), "{fault}");
}

/// Two parallel uprights are equally far apart at their pads and at their tops; the gap is at the
/// tops, where the copper stops.
#[test]
fn a_gap_between_parallel_pieces_is_at_their_open_ends() {
    let mut session = routed_fixture();
    let layer = copper_layers(&session)[0];
    let (_, pads, target) = net_pads(&session);
    let (from, to) = (pads[0].1.clone(), pads[2].1.clone());
    let mut tops = Vec::new();
    for pad in [&from, &to] {
        let at = center(&session, pad);
        let top = Point { x_nm: at.x_nm, y_nm: at.y_nm + 5_000_000 };
        let board = view(&session).target.board;
        let params = json!({"board":board,"layer":layer,"width_nm":200_000,"points":[at, top],"expected_revision":session.revision()});
        session.apply(crate::ADD_TRACKS, &params).unwrap();
        tops.push(top);
    }
    let reply = measure(&mut session, &target, Some((&from, &to))).unwrap();
    assert_eq!(reply["route_length"]["path"]["fault"]["points"], json!(tops), "{}", reply["route_length"]["path"]);
}

/// A second route between the same pads makes the length ambiguous.
#[test]
fn parallel_routes_are_ambiguous() {
    let (mut session, from, to, target, _) = routed_path();
    let layer = copper_layers(&session)[0];
    let (a, b) = (center(&session, &from), center(&session, &to));
    let low = a.y_nm - 4_000_000;
    route(
        &mut session,
        layer,
        &[
            a,
            Point { x_nm: a.x_nm + 1_000_000, y_nm: a.y_nm },
            Point { x_nm: a.x_nm + 1_000_000, y_nm: low },
            Point { x_nm: b.x_nm + 1_000_000, y_nm: low },
            Point { x_nm: b.x_nm + 1_000_000, y_nm: b.y_nm },
            b,
        ],
    );
    let reply = measure(&mut session, &target, Some((&from, &to))).unwrap();
    let path = &reply["route_length"]["path"];
    assert_eq!(path["status"], "ambiguous");
    assert!(path["reasons"][0].as_str().unwrap().contains("parallel"));
    assert!(path.get("length_nm").is_none());
    let fault = &path["fault"];
    assert_eq!(fault["kind"], "parallel");
    // The second route crosses the first one's bottom leg, so the first loop runs from the pad to there.
    let crossing = Point { x_nm: a.x_nm + 1_000_000, y_nm: a.y_nm - 3_000_000 };
    let mut points: Vec<Point> = serde_json::from_value(fault["points"].clone()).unwrap();
    points.sort_by_key(|point| (point.x_nm, point.y_nm));
    assert_eq!(points, [a, crossing], "{fault}");
    assert_eq!(fault["objects"].as_array().unwrap().len(), 2, "one side of that loop is the extra copper: {fault}");
}

/// Pads joined only through a filled pour have no routed length: ambiguous.
#[test]
fn zone_only_connection_is_ambiguous() {
    let (mut session, from, to, target) = zone_fed_net();
    let reply = measure(&mut session, &target, Some((&from, &to))).unwrap();
    let path = &reply["route_length"]["path"];
    assert_eq!(path["status"], "ambiguous", "{path}");
    assert!(path["reasons"][0].as_str().unwrap().contains("zone"));
}

/// Pads off the net, unknown nets and a lone path end are refused before any
/// measurement, without changing the revision.
#[test]
fn refuses_off_net_pads_unknown_nets_and_a_lone_end() {
    let (mut session, from, to, target, _) = routed_path();
    let revision = session.revision();
    let ghost = json!({"footprint":"footprint-999","pad":"1"});
    assert!(matches!(measure(&mut session, &target, Some((&from, &ghost))), Err(CommandError::NotFound(_))));
    let mut unknown = target.clone();
    unknown["net"] = json!(uuid::Uuid::from_u128(0x726c656e_0000_4000_8000_0000000000ff));
    assert!(matches!(measure(&mut session, &unknown, None), Err(CommandError::NotFound(_))));
    let lone = session.execute(MEASURE_ROUTES, &json!({"target":target,"from":from}));
    assert!(matches!(lone, Err(CommandError::InvalidParams(_))), "{lone:?}");
    let malformed = session.execute(MEASURE_ROUTES, &json!({"target":target,"from":from,"to":{"footprint":"x"}}));
    assert!(malformed.is_err());
    assert_eq!(session.revision(), revision);
    // Without pads the report has totals and no path.
    let reply = measure(&mut session, &target, None).unwrap();
    assert!(reply["route_length"]["path"].is_null());
    assert_eq!(reply["route_length"]["totals"]["tracks"], 3);
    let _ = to;
}

/// One timing sample: a serpentine of a few thousand segments between two pads
/// measures exactly its analytic length. Run with `--nocapture` to read the time.
#[test]
fn serpentine_of_thousands_of_segments_measures_exactly() {
    let mut session = routed_fixture();
    let layer = copper_layers(&session)[0];
    let (_, pads, target) = net_pads(&session);
    let (from, to) = (pads[0].1.clone(), pads[2].1.clone());
    let (a, b) = (center(&session, &from), center(&session, &to));
    // Down from A, a serpentine away from B, back under it and up into B.
    let top = a.y_nm - 7_000_000;
    let mut points = vec![a, Point { x_nm: a.x_nm, y_nm: top }];
    // An odd count ends the last tooth at the low side, so the return leg continues
    // straight down instead of doubling back over the tooth.
    let teeth = 1501;
    for tooth in 1..=teeth {
        let x = a.x_nm - tooth * 250_000;
        let (first, second) = if tooth % 2 == 1 { (top, top - 1_000_000) } else { (top - 1_000_000, top) };
        points.push(Point { x_nm: x, y_nm: first });
        points.push(Point { x_nm: x, y_nm: second });
    }
    let bottom = top - 3_000_000;
    let last = *points.last().unwrap();
    points.extend([Point { x_nm: last.x_nm, y_nm: bottom }, Point { x_nm: b.x_nm, y_nm: bottom }, b]);
    points.dedup();
    let expected: f64 = points.windows(2).map(|pair| ((pair[1].x_nm - pair[0].x_nm) as f64).hypot((pair[1].y_nm - pair[0].y_nm) as f64)).sum();
    let mut start = 0;
    while start + 1 < points.len() {
        let end = (start + crate::board::track::MAX_PATH_POINTS - 1).min(points.len() - 1);
        route(&mut session, layer, &points[start..=end]);
        start = end;
    }
    let segments = points.len() - 1;
    assert!(segments > 3000, "{segments} segments");
    let began = std::time::Instant::now();
    let reply = measure(&mut session, &target, Some((&from, &to))).unwrap();
    let elapsed = began.elapsed();
    println!("pcb.measure_routes over {segments} segments: {elapsed:?}");
    let path = &reply["route_length"]["path"];
    assert_eq!(path["status"], "measured", "reasons: {}", path["reasons"]);
    assert_eq!(nm(&path["length_nm"]), expected.round() as i64);
    assert_eq!(path["object_total"], reply["route_length"]["totals"]["tracks"]);
    assert_eq!(path["objects"].as_array().unwrap().len(), 1000);
    assert_eq!(path["stub_total"], 0);

    // Internal callers measure the same path with every object listed; only the reply is capped.
    let snapshot = session.snapshot().unwrap();
    let internal = super::measure_routes(&snapshot, &json!({"target": target, "from": from, "to": to})).unwrap();
    let objects = internal["path"]["objects"].as_array().unwrap();
    assert_eq!(objects.len() as u64, path["object_total"].as_u64().unwrap(), "the internal path lists every object");
    assert!(objects.len() > 1000);
    assert_eq!(&objects[..1000], path["objects"].as_array().unwrap().as_slice(), "the reply lists the first objects in walking order");
}

/// A track duplicating part of a path segment overlaps it over a length: both
/// overlap boundaries join, so the duplicate is parallel copper and the path is
/// ambiguous rather than measured with the duplicate as a stub.
#[test]
fn collinear_overlap_on_the_path_is_ambiguous() {
    let (mut session, from, to, target, _) = routed_path();
    let layer = copper_layers(&session)[0];
    let (a, b) = (center(&session, &from), center(&session, &to));
    let low = a.y_nm - 3_000_000;
    let span = b.x_nm - a.x_nm;
    route(&mut session, layer, &[Point { x_nm: a.x_nm + span / 4, y_nm: low }, Point { x_nm: a.x_nm + 3 * span / 4, y_nm: low }]);
    let reply = measure(&mut session, &target, Some((&from, &to))).unwrap();
    let path = &reply["route_length"]["path"];
    assert_eq!(path["status"], "ambiguous", "{path}");
    assert!(path["reasons"][0].as_str().unwrap().contains("overlapping"));
}

/// A refused contact leaves via contacts unresolved: the net totals name the
/// refusal and report no barrel total, while track lengths stay numeric.
#[test]
fn refused_contacts_leave_barrel_totals_unknown() {
    let mut session = routed_fixture();
    let board = view(&session).target.board;
    let layer = copper_layers(&session)[0];
    known_thickness(&mut session, board);
    let (_, pads, target) = net_pads(&session);
    let (a, b) = (pads[0].2, pads[2].2);
    let middle = Point { x_nm: (a.x_nm + b.x_nm) / 2, y_nm: a.y_nm };
    let arc = json!({
        "id": uuid::Uuid::from_u128(0x726c656e_0000_4000_8000_000000000002),
        "layer": layer, "width_nm": 200_000, "center": middle, "start": a, "end": b, "direction": "clockwise"
    });
    // A chord crossing the semicircle twice is a contact the model refuses.
    let radius = ((b.x_nm - a.x_nm) / 2) as f64;
    let chord_y = middle.y_nm - 4_000_000;
    let half_chord = (radius * radius - 4_000_000_f64 * 4_000_000_f64).sqrt() as i64;
    let chord_start = Point { x_nm: middle.x_nm - half_chord - 500_000, y_nm: chord_y };
    let chord_end = Point { x_nm: middle.x_nm + half_chord + 500_000, y_nm: chord_y };
    session
        .apply(ADD_VIA, &json!({"board":board,"target":target,"at":chord_start,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":session.revision()}))
        .unwrap();
    route(&mut session, layer, &[chord_start, chord_end]);
    session.apply(crate::board::arc::SET_ARCS, &json!({"board":board,"arcs":[arc],"expected_revision":session.revision()})).unwrap();
    let reply = measure(&mut session, &target, None).unwrap();
    let totals = &reply["route_length"]["totals"];
    let reasons = totals["reasons"].to_string();
    assert!(reasons.contains("parallel copper paths") && reasons.contains("unresolved"), "{reasons}");
    assert!(totals["barrel_length_nm"].is_null());
    assert!(totals["with_vias_nm"].is_null());
    assert!(nm(&totals["length_nm"]) > 0);
}

/// A sub-arc lying on part of the path's arc overlaps it along one circle: the
/// pair is refused as parallel copper, never measured with the sub-arc as a stub.
#[test]
fn arcs_overlapping_on_one_circle_are_unsupported() {
    let mut session = routed_fixture();
    let board = view(&session).target.board;
    let layer = copper_layers(&session)[0];
    let (_, pads, target) = net_pads(&session);
    let (from, to) = (pads[0].1.clone(), pads[2].1.clone());
    let (a, b) = (center(&session, &from), center(&session, &to));
    let middle = Point { x_nm: (a.x_nm + b.x_nm) / 2, y_nm: a.y_nm };
    let whole = crate::board::arc::ArcTrack {
        id: uuid::Uuid::from_u128(0x726c656e_0000_4000_8000_000000000003),
        layer,
        width_nm: 200_000,
        center: middle,
        start: a,
        end: b,
        direction: crate::board::arc::Direction::Clockwise,
    };
    let geometry = crate::board::arc::geometry::ArcGeometry::from_track(&whole).unwrap();
    let at = |share: f64| {
        let (x, y) = geometry.point_at_angle(geometry.start_angle() + share * geometry.sweep());
        Point { x_nm: x.round() as i64, y_nm: y.round() as i64 }
    };
    let part = crate::board::arc::ArcTrack {
        id: uuid::Uuid::from_u128(0x726c656e_0000_4000_8000_000000000004),
        start: at(0.25),
        end: at(0.75),
        ..whole.clone()
    };
    session.apply(crate::board::arc::SET_ARCS, &json!({"board":board,"arcs":[whole, part],"expected_revision":session.revision()})).unwrap();
    let reply = measure(&mut session, &target, Some((&from, &to))).unwrap();
    let path = &reply["route_length"]["path"];
    assert_eq!(path["status"], "unsupported", "{path}");
    assert!(path["reasons"][0].as_str().unwrap().contains("same circle"));
}

/// Branches from both end pads into one filled pour join the pads around the
/// routed path, so the path is ambiguous although its own copper avoids the zone.
#[test]
fn end_pad_branches_into_one_zone_make_the_path_ambiguous() {
    let (mut session, from, to, target, _) = routed_path();
    let board = view(&session).target.board;
    let layer = copper_layers(&session)[0];
    let (a, b) = (center(&session, &from), center(&session, &to));
    let net: uuid::Uuid = target["net"].as_str().unwrap().parse().unwrap();
    let edge = view(&session).layers().into_iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id;
    session
        .apply(
            crate::ADD_DRAWING,
            &json!({"board":board,"layer":edge,"points":[
                {"x_nm":-20_000_000,"y_nm":-20_000_000},{"x_nm":20_000_000,"y_nm":-20_000_000},
                {"x_nm":20_000_000,"y_nm":20_000_000},{"x_nm":-20_000_000,"y_nm":20_000_000}],
                "closed":true,"expected_revision":session.revision()}),
        )
        .unwrap();
    let up = a.y_nm + 5_000_000;
    route(&mut session, layer, &[a, Point { x_nm: a.x_nm, y_nm: up }]);
    route(&mut session, layer, &[b, Point { x_nm: b.x_nm, y_nm: up }]);
    session
        .apply(
            crate::board::zones::ADD_ZONE,
            &json!({"board":board,"layer":layer,"points":[
                {"x_nm":a.x_nm - 1_000_000,"y_nm":up - 1_000_000},{"x_nm":b.x_nm + 1_000_000,"y_nm":up - 1_000_000},
                {"x_nm":b.x_nm + 1_000_000,"y_nm":up + 1_000_000},{"x_nm":a.x_nm - 1_000_000,"y_nm":up + 1_000_000}],
                "net":net,"expected_revision":session.revision()}),
        )
        .unwrap();
    session.apply(crate::REFILL_ZONES, &json!({"board":board})).unwrap();
    let reply = measure(&mut session, &target, Some((&from, &to))).unwrap();
    let path = &reply["route_length"]["path"];
    assert_eq!(path["status"], "ambiguous", "{path}");
    assert!(path["reasons"][0].as_str().unwrap().contains("zone"));
}

/// A pour at only one pad cannot join it to an unrouted pad elsewhere: the
/// path is `not_connected`, not `ambiguous`.
#[test]
fn a_pour_at_one_pad_does_not_make_an_unrouted_pad_ambiguous() {
    let (mut session, from, to, target, spare) = routed_path();
    let board = view(&session).target.board;
    let layer = copper_layers(&session)[0];
    let (a, far) = (center(&session, &from), center(&session, &spare));
    assert!((far.x_nm - a.x_nm).abs().max((far.y_nm - a.y_nm).abs()) > 3_000_000, "the spare pad lies outside the pour");
    let net: uuid::Uuid = target["net"].as_str().unwrap().parse().unwrap();
    let edge = view(&session).layers().into_iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id;
    session
        .apply(
            crate::ADD_DRAWING,
            &json!({"board":board,"layer":edge,"points":[
                {"x_nm":-20_000_000,"y_nm":-20_000_000},{"x_nm":20_000_000,"y_nm":-20_000_000},
                {"x_nm":20_000_000,"y_nm":20_000_000},{"x_nm":-20_000_000,"y_nm":20_000_000}],
                "closed":true,"expected_revision":session.revision()}),
        )
        .unwrap();
    session
        .apply(
            crate::board::zones::ADD_ZONE,
            &json!({"board":board,"layer":layer,"points":[
                {"x_nm":a.x_nm - 1_500_000,"y_nm":a.y_nm - 1_500_000},{"x_nm":a.x_nm + 1_500_000,"y_nm":a.y_nm - 1_500_000},
                {"x_nm":a.x_nm + 1_500_000,"y_nm":a.y_nm + 1_500_000},{"x_nm":a.x_nm - 1_500_000,"y_nm":a.y_nm + 1_500_000}],
                "net":net,"expected_revision":session.revision()}),
        )
        .unwrap();
    session.apply(crate::REFILL_ZONES, &json!({"board":board})).unwrap();
    let routed = measure(&mut session, &target, Some((&from, &to))).unwrap();
    assert_eq!(routed["route_length"]["path"]["status"], "ambiguous", "the pour touches the copper at `from`");
    let reply = measure(&mut session, &target, Some((&from, &spare))).unwrap();
    let path = &reply["route_length"]["path"];
    assert_eq!(path["status"], "not_connected", "{path}");
}

/// A board outline and one same-net zone as a 2 mm square centred on `at`, on the
/// routed-path fixture. `selector` gets this session's `[front, back]` copper layers and
/// returns the zone's `layer` or `layers` parameter, since layer IDs differ per session.
/// Zones are left unpoured.
fn routed_path_with_zone(selector: impl Fn(&[uuid::Uuid]) -> Value, at: Point) -> (Session, Value, Value, Value) {
    let (mut session, from, to, target, _) = routed_path();
    let selector = selector(&copper_layers(&session));
    let board = view(&session).target.board;
    let net: uuid::Uuid = target["net"].as_str().unwrap().parse().unwrap();
    let edge = view(&session).layers().into_iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id;
    session
        .apply(
            crate::ADD_DRAWING,
            &json!({"board":board,"layer":edge,"points":[
                {"x_nm":-20_000_000,"y_nm":-20_000_000},{"x_nm":20_000_000,"y_nm":-20_000_000},
                {"x_nm":20_000_000,"y_nm":20_000_000},{"x_nm":-20_000_000,"y_nm":20_000_000}],
                "closed":true,"expected_revision":session.revision()}),
        )
        .unwrap();
    let mut params = json!({"board":board,"points":[
        {"x_nm":at.x_nm - 1_000_000,"y_nm":at.y_nm - 1_000_000},{"x_nm":at.x_nm + 1_000_000,"y_nm":at.y_nm - 1_000_000},
        {"x_nm":at.x_nm + 1_000_000,"y_nm":at.y_nm + 1_000_000},{"x_nm":at.x_nm - 1_000_000,"y_nm":at.y_nm + 1_000_000}],
        "net":net,"expected_revision":session.revision()});
    for (key, value) in selector.as_object().unwrap() {
        params[key] = value.clone();
    }
    session.apply(crate::board::zones::ADD_ZONE, &params).unwrap();
    (session, from, to, target)
}

/// The middle of the fixture path's bottom segment, which runs 3 mm below the pads.
fn bottom_middle(session: &Session, from: &Value, to: &Value) -> Point {
    let (a, b) = (center(session, from), center(session, to));
    Point { x_nm: (a.x_nm + b.x_nm) / 2, y_nm: a.y_nm - 3_000_000 }
}

/// The path report before any fill, after a refill and after Remove pours. Each later
/// report must equal the first, so use it only where the fill leaves no gap at the path (see
/// `outline_flags_a_path_the_completed_fill_leaves_clear` for one that does).
fn path_across_fill_states(session: &mut Session, from: &Value, to: &Value, target: &Value) -> Value {
    let board = view(session).target.board;
    assert!(view(session).filled_zones().is_none(), "the zone starts unpoured");
    let pending = measure(session, target, Some((from, to))).unwrap()["route_length"]["path"].clone();
    session.apply(crate::REFILL_ZONES, &json!({"board":board})).unwrap();
    assert!(view(session).completed_zone_fill().is_some(), "the refill completed");
    let filled = measure(session, target, Some((from, to))).unwrap()["route_length"]["path"].clone();
    assert_eq!(filled, pending, "a refill does not change the path report");
    session.execute(crate::UNFILL_ZONES, &json!({})).unwrap();
    let removed = measure(session, target, Some((from, to))).unwrap()["route_length"]["path"].clone();
    assert_eq!(removed, pending, "removing pours does not change the path report");
    pending
}

/// #1167: a path through a same-net zone is `ambiguous` before the zone is poured, not
/// `measured` until a refill happens to run.
#[test]
fn zone_contact_is_ambiguous_with_or_without_a_fill() {
    let (session, from, to, _, _) = routed_path();
    let middle = bottom_middle(&session, &from, &to);
    let (mut session, from, to, target) = routed_path_with_zone(|layers| json!({"layer": layers[0]}), middle);
    let path = path_across_fill_states(&mut session, &from, &to, &target);
    assert_eq!(path["status"], "ambiguous", "{path}");
    assert!(path["reasons"][0].as_str().unwrap().contains("same-net zone"), "{path}");
}

/// A same-net zone the path does not touch leaves it `measured` in every fill state.
#[test]
fn zone_clear_of_the_path_is_measured_with_or_without_a_fill() {
    let (mut session, from, to, target) = routed_path_with_zone(|layers| json!({"layer": layers[0]}), Point { x_nm: -18_000_000, y_nm: -18_000_000 });
    let path = path_across_fill_states(&mut session, &from, &to, &target);
    assert_eq!(path["status"], "measured", "{path}");
}

/// An outline stands in only on its zone's layers: a back-only zone over the top-layer path
/// leaves it `measured`, and the same outline on both layers makes it `ambiguous`.
#[test]
fn zone_outline_counts_only_on_its_layers() {
    let (session, from, to, _, _) = routed_path();
    let middle = bottom_middle(&session, &from, &to);

    let (mut session, from, to, target) = routed_path_with_zone(|layers| json!({"layer": layers[1]}), middle);
    let path = path_across_fill_states(&mut session, &from, &to, &target);
    assert_eq!(path["status"], "measured", "a back-only zone does not touch top copper: {path}");

    let (mut session, from, to, target) = routed_path_with_zone(
        |layers| {
            // Zones list their layers in ascending ID order.
            let mut both = [layers[0], layers[1]];
            both.sort();
            json!({"layers": both})
        },
        middle,
    );
    let path = path_across_fill_states(&mut session, &from, &to, &target);
    assert_eq!(path["status"], "ambiguous", "a zone on both layers touches the top path: {path}");
}

/// #1167: the outline stand-in errs only towards `ambiguous`. A same-net zone whose outline
/// covers the path's bottom segment but whose minimum island area exceeds the outline's own
/// area keeps no fill: minimum-area removal drops an island whatever copper it touches. The
/// path is `ambiguous` while unpoured, `measured` once that completed fill is current, and
/// `ambiguous` again after Remove pours. With no area limit the same zone's fill touches the
/// path (see `zone_contact_is_ambiguous_with_or_without_a_fill`), so the gap is the removal's.
#[test]
fn outline_flags_a_path_the_completed_fill_leaves_clear() {
    use crate::board::{fill::RemovalReason, zones::Options};
    let (session, from, to, _, _) = routed_path();
    let middle = bottom_middle(&session, &from, &to);
    // The 2 mm square outline encloses 4 mm², so a 5 mm² limit removes all of its fill.
    let options = Options { min_island_area_nm2: 5_000_000_000_000, ..Options::default() };
    let (mut session, from, to, target) = routed_path_with_zone(|layers| json!({"layer": layers[0], "options": options}), middle);
    let board = view(&session).target.board;
    let zone = view(&session).zones()[0].id;

    assert!(view(&session).filled_zones().is_none(), "the zone starts unpoured");
    let pending = measure(&mut session, &target, Some((&from, &to))).unwrap()["route_length"]["path"].clone();
    assert_eq!(pending["status"], "ambiguous", "the outline covers the path: {pending}");
    assert!(pending["reasons"][0].as_str().unwrap().contains("same-net zone"), "{pending}");

    session.apply(crate::REFILL_ZONES, &json!({"board":board})).unwrap();
    let (_, fill) = view(&session).completed_zone_fill().expect("the refill completed and is current");
    let poured = fill.zones.iter().find(|filled| filled.id == zone).expect("the zone was filled");
    assert!(poured.islands.is_empty(), "no island of the zone is retained");
    assert!(!poured.removed.is_empty(), "the fill produced material and then removed it");
    assert!(poured.removed.iter().all(|island| island.reason == RemovalReason::MinimumArea), "{:?}", poured.removed);
    let y = middle.y_nm as f64;
    assert!(
        poured.removed.iter().any(|island| island.bounds_nm[1] <= y && y <= island.bounds_nm[3]),
        "a removed island spanned the path segment: {:?}",
        poured.removed
    );
    let filled = measure(&mut session, &target, Some((&from, &to))).unwrap()["route_length"]["path"].clone();
    assert_eq!(filled["status"], "measured", "the completed fill leaves the path clear: {filled}");

    session.execute(crate::UNFILL_ZONES, &json!({})).unwrap();
    assert!(view(&session).completed_zone_fill().is_none(), "Remove pours leaves no current fill");
    let removed = measure(&mut session, &target, Some((&from, &to))).unwrap()["route_length"]["path"].clone();
    assert_eq!(removed, pending, "without a current fill the outline flags the path again");
}

/// Turn the fixture into four copper layers with distinct thicknesses: Top 35 µm,
/// 200 µm, In1 17.5 µm, 1 mm, In2 17.5 µm, 200 µm, Bottom 35 µm. Returns the
/// inner layers.
fn four_layer_stackup(session: &mut Session, board: uuid::Uuid) -> (uuid::Uuid, uuid::Uuid) {
    let (in1, in2) = (uuid::Uuid::from_u128(0x1949_0001), uuid::Uuid::from_u128(0x1949_0002));
    let mut setup = serde_json::to_value(session.project().unwrap().board.setup.as_ref().unwrap()).unwrap();
    for (id, name) in [(in1, "In1"), (in2, "In2")] {
        setup["layers"].as_array_mut().unwrap().push(json!({"id":id,"name":name,"purpose":"copper"}));
    }
    let strata = setup["stackup"]["strata"].as_array().unwrap().clone();
    let (top, dielectric, bottom) = (&strata[0], &strata[1], &strata[2]);
    let with = |stratum: &Value, thickness: i64, id: Option<u128>| {
        let mut stratum = stratum.clone();
        stratum["thickness_nm"] = json!(thickness);
        if let Some(id) = id {
            stratum["id"] = json!(uuid::Uuid::from_u128(id));
        }
        stratum
    };
    setup["stackup"]["strata"] = json!([
        with(top, 35_000, None),
        with(dielectric, 200_000, None),
        {"kind":"copper","layer":in1,"thickness_nm":17_500},
        with(dielectric, 1_000_000, Some(0x1949_0003)),
        {"kind":"copper","layer":in2,"thickness_nm":17_500},
        with(dielectric, 200_000, Some(0x1949_0004)),
        with(bottom, 35_000, None),
    ]);
    if setup["stackup"].get("layer_groups").is_none() {
        setup["stackup"]["layer_groups"] = json!([]);
    }
    session
        .apply(
            crate::SET_BOARD_SETUP,
            &json!({"board":board,"setup":setup,"resolve_existing_footprints":true,"expected_revision":session.revision()}),
        )
        .unwrap();
    (in1, in2)
}

/// A via's barrel on the path spans the layers the path enters and leaves it on,
/// inner copper included, however much other copper touches the via on inner
/// layers; stub offsets and a stub's own barrel use the same spans (#1949).
#[test]
fn inner_layer_copper_on_a_via_keeps_its_path_barrel() {
    const THROUGH: i64 = 200_000 + 17_500 + 1_000_000 + 17_500 + 200_000;
    let mut session = routed_fixture();
    let board = view(&session).target.board;
    let layers = copper_layers(&session);
    let (in1, in2) = four_layer_stackup(&mut session, board);
    let (_, pads, target) = net_pads(&session);
    let (from, to) = (pads[0].1.clone(), pads[2].1.clone());
    let (a, b) = (center(&session, &from), center(&session, &to));
    let row = a.y_nm - 3_000_000;
    let (mid_a, mid_b) = (Point { x_nm: a.x_nm, y_nm: row }, Point { x_nm: b.x_nm, y_nm: row });
    let middle = Point { x_nm: (a.x_nm + b.x_nm) / 2, y_nm: row };
    for at in [mid_a, mid_b, middle] {
        session
            .apply(ADD_VIA, &json!({"board":board,"at":at,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":session.revision()}))
            .unwrap();
    }
    route(&mut session, layers[0], &[a, mid_a]);
    route(&mut session, layers[1], &[mid_a, middle]);
    route(&mut session, layers[1], &[middle, mid_b]);
    route(&mut session, layers[0], &[mid_b, b]);
    let path = |session: &mut Session| measure(session, &target, Some((&from, &to))).unwrap()["route_length"]["path"].clone();
    let before = path(&mut session);
    assert_eq!(before["status"], "measured", "reasons: {}", before["reasons"]);
    assert_eq!(nm(&before["barrel_length_nm"]), 2 * THROUGH);

    // Stubs on both inner layers at the first via, and copper on In1 and Top at
    // the middle via, which the path only touches on Bottom.
    route(&mut session, in1, &[mid_a, Point { x_nm: mid_a.x_nm, y_nm: row - 1_000_000 }]);
    route(&mut session, in2, &[mid_a, Point { x_nm: mid_a.x_nm + 1_000_000, y_nm: row - 1_000_000 }]);
    route(&mut session, in1, &[middle, Point { x_nm: middle.x_nm, y_nm: row - 1_000_000 }]);
    route(&mut session, layers[0], &[middle, Point { x_nm: middle.x_nm, y_nm: row + 1_000_000 }]);
    let after = path(&mut session);
    assert_eq!(after["status"], "measured", "reasons: {}", after["reasons"]);
    let vias = after["vias"].as_array().unwrap();
    assert_eq!(vias.len(), 2, "{vias:?}");
    assert!(vias.iter().all(|via| nm(&via["length_nm"]) == THROUGH), "{vias:?}");
    assert_eq!(nm(&after["barrel_length_nm"]), 2 * THROUGH);
    assert_eq!(nm(&after["with_vias_nm"]), nm(&before["with_vias_nm"]));

    let stubs = after["stubs"].as_array().unwrap();
    let offsets: Vec<i64> = stubs.iter().map(|stub| nm(&stub["offset_nm"])).collect();
    assert!(offsets.contains(&(3_000_000 + 200_000)), "In1 stub after the Top..In1 barrel: {offsets:?}");
    assert!(offsets.contains(&(3_000_000 + 200_000 + 17_500 + 1_000_000)), "In2 stub after the Top..In2 barrel: {offsets:?}");
    let through_stub = stubs.iter().find(|stub| stub["barrel_length_nm"].as_i64().is_some_and(|barrel| barrel > 0)).expect("the middle via's stub");
    assert_eq!(nm(&through_stub["barrel_length_nm"]), THROUGH, "Bottom..Top through In1: {through_stub}");
    assert_eq!(nm(&through_stub["offset_nm"]), 3_000_000 + THROUGH + (middle.x_nm - mid_a.x_nm));
}

/// A narrow bump whose two legs overlap through their width is still measured along its
/// drawn centreline: the legs are already joined through the bump's top, so the overlap
/// isn't a shortcut, and the path agrees with the net totals (#1925).
#[test]
fn legs_touching_through_their_width_keep_the_copper_between_them() {
    let mut session = routed_fixture();
    let layer = copper_layers(&session)[0];
    let (_, pads, target) = net_pads(&session);
    let (from, to) = (pads[0].1.clone(), pads[2].1.clone());
    let (a, b) = (center(&session, &from), center(&session, &to));
    let low = a.y_nm - 3_000_000;
    let left = (a.x_nm + b.x_nm) / 2;
    // The legs are 150 µm apart: closer than the 200 µm track width.
    let right = left + 150_000;
    let top = low - 1_000_000;
    let points = [
        a,
        Point { x_nm: a.x_nm, y_nm: low },
        Point { x_nm: left, y_nm: low },
        Point { x_nm: left, y_nm: top },
        Point { x_nm: right, y_nm: top },
        Point { x_nm: right, y_nm: low },
        Point { x_nm: b.x_nm, y_nm: low },
        b,
    ];
    route(&mut session, layer, &points);
    let reply = measure(&mut session, &target, Some((&from, &to))).unwrap();
    let report = &reply["route_length"];
    let path = &report["path"];
    assert_eq!(path["status"], "measured", "reasons: {}", path["reasons"]);
    assert_eq!(nm(&path["length_nm"]), 6_000_000 + (b.x_nm - a.x_nm) + 2_000_000, "the bump counts");
    assert_eq!(nm(&report["totals"]["length_nm"]), nm(&path["length_nm"]));
    assert_eq!(path["object_total"], 7, "every drawn track is on the path");
}

/// Two rounded corners with a straight shorter than the track width between them are measured
/// along the drawn copper. The arcs overlap through their width across that straight, which is no
/// shortcut, since it already joins them.
#[test]
fn arcs_touching_through_their_width_keep_the_straight_between_them() {
    const RADIUS: i64 = 300_000;
    for straight in [20_000, 120_000, 180_000, 220_000] {
        let mut session = routed_fixture();
        let layer = copper_layers(&session)[0];
        let (_, pads, target) = net_pads(&session);
        let (from, to) = (pads[0].1.clone(), pads[2].1.clone());
        let (a, b) = (center(&session, &from), center(&session, &to));
        let low = a.y_nm - 3_000_000;
        let (left, right) = (a.x_nm + (b.x_nm - a.x_nm) / 3, a.x_nm + 2 * (b.x_nm - a.x_nm) / 3);
        let top = low - 2 * RADIUS - straight;
        let points = [
            a,
            Point { x_nm: a.x_nm, y_nm: low },
            Point { x_nm: left, y_nm: low },
            Point { x_nm: left, y_nm: top },
            Point { x_nm: right, y_nm: top },
            Point { x_nm: right, y_nm: low },
            Point { x_nm: b.x_nm, y_nm: low },
            b,
        ];
        let params = json!({"layer":layer,"points":points,"width_nm":200_000,"corner_radius_nm":RADIUS,"expected_revision":session.revision()});
        session.apply(ADD_TRACKS, &params).unwrap();
        assert_eq!(view(&session).arc_tracks().len(), 6);
        let reply = measure(&mut session, &target, Some((&from, &to))).unwrap();
        let (path, totals) = (&reply["route_length"]["path"], &reply["route_length"]["totals"]);
        assert_eq!(path["status"], "measured", "{straight}: {}", path["reasons"]);
        assert!((nm(&path["length_nm"]) - nm(&totals["length_nm"])).abs() <= 1, "{straight}: {path} against {totals}");
    }
}

/// Two arcs whose centrelines meet away from the second one's ends join there: where they cross,
/// or where one ends on the other's side. Copper that also links their far ends doesn't hide the
/// crossing, so the longer way round is never reported as the length.
#[test]
fn arcs_join_where_their_centrelines_meet() {
    use crate::board::arc::{ArcTrack, Direction, SET_ARCS};
    for (ends_on_side, linked, swapped) in
        [(false, false, false), (false, false, true), (false, true, false), (false, true, true), (true, false, false), (true, false, true)]
    {
        let case = format!("ends on side {ends_on_side}, linked {linked}, swapped {swapped}");
        let mut session = routed_fixture();
        let board = view(&session).target.board;
        let layer = copper_layers(&session)[0];
        let (_, pads, target) = net_pads(&session);
        let (from, to) = (pads[0].1.clone(), pads[2].1.clone());
        let (a, b) = (center(&session, &from), center(&session, &to));
        let span = b.x_nm - a.x_nm;
        // Two semicircles, one from each pad, that cross once halfway between the pads.
        let radius = span * 3 / 5;
        let at = |x_nm: i64| Point { x_nm, y_nm: a.y_nm };
        let half = span as f64 / 2.;
        let rise = ((radius as f64).powi(2) - (radius as f64 - half).powi(2)).sqrt().round() as i64;
        let meet = Point { x_nm: a.x_nm + span / 2, y_nm: a.y_nm - rise };
        let (first_end, second_start) = (at(a.x_nm + 2 * radius), at(b.x_nm - 2 * radius));
        let id = |second: bool| uuid::Uuid::from_u128(0x726c656e_0000_4000_8000_000000000010 + u128::from(second != swapped));
        let arc = |id, center, start, end| ArcTrack { id, layer, width_nm: 200_000, center, start, end, direction: Direction::Clockwise };
        let arcs = [
            arc(id(false), at(a.x_nm + radius), a, first_end),
            arc(id(true), at(b.x_nm - radius), if ends_on_side { meet } else { second_start }, b),
        ];
        session.apply(SET_ARCS, &json!({"board":board,"arcs":arcs,"expected_revision":session.revision()})).unwrap();
        if linked {
            let below = a.y_nm + 3_000_000;
            let around = [first_end, Point { x_nm: first_end.x_nm, y_nm: below }, Point { x_nm: second_start.x_nm, y_nm: below }, second_start];
            route(&mut session, layer, &around);
        }
        let reply = measure(&mut session, &target, Some((&from, &to))).unwrap();
        let path = &reply["route_length"]["path"];
        let through = 2. * radius as f64 * ((radius as f64 - half) / radius as f64).acos();
        assert_eq!(path["status"], "measured", "{case}: {path}");
        assert!((nm(&path["length_nm"]) as f64 - through).abs() <= 5., "{case}: {path} against {through}");
    }
}

/// A route whose two tips both reach another route's side through their width gives two
/// competing connections. Both join, so the path is `ambiguous` whatever the item order,
/// rather than measured through whichever contact came first.
#[test]
fn two_width_only_contacts_between_routes_are_both_kept() {
    let mut session = routed_fixture();
    let layer = copper_layers(&session)[0];
    let (_, pads, target) = net_pads(&session);
    let (from, to) = (pads[0].1.clone(), pads[2].1.clone());
    let (a, b) = (center(&session, &from), center(&session, &to));
    assert!(a.x_nm < b.x_nm - 2_000_000, "the fixture's pads are apart: {a:?} {b:?}");
    let low = a.y_nm - 3_000_000;
    let (left, right) = (b.x_nm - 1_000_000, b.x_nm + 1_000_000);
    route(&mut session, layer, &[a, Point { x_nm: a.x_nm, y_nm: low }, Point { x_nm: right + 2_000_000, y_nm: low }]);
    // Both tips stop 150 µm short of the base's centreline, inside its 200 µm copper.
    let tip = low + 150_000;
    let upper = [
        Point { x_nm: left, y_nm: tip },
        Point { x_nm: left, y_nm: b.y_nm },
        b,
        Point { x_nm: right, y_nm: b.y_nm },
        Point { x_nm: right, y_nm: tip },
    ];
    route(&mut session, layer, &upper);
    let reply = measure(&mut session, &target, Some((&from, &to))).unwrap();
    let path = &reply["route_length"]["path"];
    assert_eq!(path["status"], "ambiguous", "{path}");
}

/// Two routes that meet only where one's copper overlaps the other's side, with nothing else
/// linking them, still connect there.
#[test]
fn routes_joined_only_through_their_width_still_connect() {
    let mut session = routed_fixture();
    let layer = copper_layers(&session)[0];
    let (_, pads, target) = net_pads(&session);
    let (from, to) = (pads[0].1.clone(), pads[2].1.clone());
    let (a, b) = (center(&session, &from), center(&session, &to));
    let low = a.y_nm - 3_000_000;
    let middle = (a.x_nm + b.x_nm) / 2;
    route(&mut session, layer, &[a, Point { x_nm: a.x_nm, y_nm: low }, Point { x_nm: middle, y_nm: low }]);
    let side = low - 150_000;
    route(&mut session, layer, &[Point { x_nm: middle - 500_000, y_nm: side }, Point { x_nm: b.x_nm, y_nm: side }, b]);
    let reply = measure(&mut session, &target, Some((&from, &to))).unwrap();
    let path = &reply["route_length"]["path"];
    assert_eq!(path["status"], "measured", "reasons: {}", path["reasons"]);
}
