//! Route-quality findings through the shared command path. All copper enters
//! through the ordinary board commands on the three-resistor routed fixture.

use super::ROUTE_QUALITY;
use crate::{
    ADD_TRACKS, ADD_VIA, Session,
    board::{
        power::resolve_net_membership,
        track::tests::{copper_layers, routed_fixture, view},
    },
    nets::{ClassTarget, State},
    schematic::Point,
};
use serde_json::{Value, json};
use uuid::Uuid;

/// Shorthand for a point in nanometres.
fn at(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// Add one straight polyline on a layer and return the new track IDs in path order.
fn route(session: &mut Session, layer: Uuid, points: &[Point]) -> Vec<Uuid> {
    let before: Vec<Uuid> = view(session).tracks().iter().map(|track| track.id).collect();
    session.apply(ADD_TRACKS, &json!({"layer":layer,"points":points,"width_nm":200_000,"expected_revision":session.revision()})).unwrap();
    let added: Vec<_> = view(session).tracks().iter().filter(|track| !before.contains(&track.id)).cloned().collect();
    // Order the new segments along the polyline.
    points
        .windows(2)
        .map(|pair| {
            added.iter().find(|track| (track.start, track.end) == (pair[0], pair[1]) || (track.start, track.end) == (pair[1], pair[0])).unwrap().id
        })
        .collect()
}

/// Add a via and return its ID.
fn via(session: &mut Session, at: Point) -> Uuid {
    let before: Vec<Uuid> = view(session).vias().iter().map(|via| via.id).collect();
    session.apply(ADD_VIA, &json!({"at":at,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":session.revision()})).unwrap();
    view(session).vias().iter().find(|via| !before.contains(&via.id)).unwrap().id
}

/// The fixture's nets as (persistent target, pad centres sorted along x), the
/// three-pad net first and the two-pad net second.
fn nets(session: &Session) -> [(Value, Vec<Point>); 2] {
    let mut by_net: std::collections::BTreeMap<usize, Vec<Point>> = std::collections::BTreeMap::new();
    for footprint in view(session).footprints() {
        for pad in footprint.pads {
            if let Some(membership) = pad.net_membership {
                by_net.entry(membership).or_default().push(pad.center);
            }
        }
    }
    let project = session.project().unwrap();
    let target = |membership: usize| {
        project
            .net_registry
            .records
            .iter()
            .filter(|record| matches!(record.state, State::Active {}))
            .map(|record| json!({"kind":"persistent","project":project.id,"scope":project.net_scope(),"net":record.id}))
            .find(|target| matches!(resolve_net_membership(project, view(session), &ClassTarget::parse(target).unwrap()), Ok((resolved, _)) if resolved == membership))
            .unwrap()
    };
    let mut rows: Vec<(Value, Vec<Point>)> = by_net
        .into_iter()
        .map(|(membership, mut pads)| {
            pads.sort_by_key(|pad| pad.x_nm);
            (target(membership), pads)
        })
        .collect();
    rows.sort_by_key(|(_, pads)| std::cmp::Reverse(pads.len()));
    assert_eq!(rows.iter().map(|(_, pads)| pads.len()).collect::<Vec<_>>(), vec![3, 2]);
    [rows.remove(0), rows.remove(0)]
}

/// Run the report.
fn report(session: &mut Session, params: Value) -> Value {
    session.execute(ROUTE_QUALITY, &params).unwrap()["route_quality"].clone()
}

/// The two-pad net routed cleanly: 45° shoulders below the pad row and a
/// straight run. Returns its tracks.
fn route_clean(session: &mut Session, front: Uuid, pads: &[Point]) -> Vec<Uuid> {
    let (b0, b1) = (pads[0], pads[1]);
    route(session, front, &[b0, at(b0.x_nm + 1_500_000, b0.y_nm + 1_500_000), at(b1.x_nm - 1_500_000, b1.y_nm + 1_500_000), b1])
}

/// IDs as JSON strings, sorted, for set comparison.
fn sorted(ids: impl IntoIterator<Item = Uuid>) -> Vec<String> {
    let mut ids: Vec<String> = ids.into_iter().map(|id| id.to_string()).collect();
    ids.sort();
    ids
}

/// The items of a finding, sorted.
fn items(finding: &Value) -> Vec<String> {
    let mut ids: Vec<String> = finding["items"].as_array().unwrap().iter().map(|id| id.as_str().unwrap().to_owned()).collect();
    ids.sort();
    ids
}

/// One clean net and one net with a dangling stub, a via pair hopping to the
/// back, a loop and a 30° corner. Each finding is reported exactly once with
/// its objects and location; the clean net reports none. The report is
/// read-only and repeatable, and the net, region and limit filters bound it.
#[test]
fn reports_each_problem_once_and_nothing_on_a_clean_net() {
    let mut session = routed_fixture();
    let layers = copper_layers(&session);
    let (front, back) = (layers[0], layers[1]);
    let [(problem_target, a), (clean_target, b)] = nets(&session);
    let clean = route_clean(&mut session, front, &b);

    // The problem net is routed above the pad row.
    let up = a[0].y_nm - 3_000_000;
    let corner = at(a[0].x_nm, up);
    let leg = route(&mut session, front, &[a[0], corner]);
    let stub = route(&mut session, front, &[corner, at(a[0].x_nm, up - 1_000_000)]);
    let (v1_at, v2_at) = (at(a[0].x_nm + 2_000_000, up), at(a[0].x_nm + 5_000_000, up));
    let (v1, v2) = (via(&mut session, v1_at), via(&mut session, v2_at));
    let to_v1 = route(&mut session, front, &[corner, v1_at]);
    let hop = route(&mut session, back, &[v1_at, v2_at]);
    let p = at(a[1].x_nm, up);
    let from_v2 = route(&mut session, front, &[v2_at, p, a[1]]);
    let q = at(a[1].x_nm + 1_500_000, up);
    let straight = route(&mut session, front, &[p, q]);
    let around = route(&mut session, front, &[p, at(p.x_nm, up - 2_000_000), at(q.x_nm, up - 2_000_000), q]);
    // A 30° bend: the last run falls 3 mm over 5.196152 mm into the third pad.
    let s = at(a[2].x_nm - 5_196_152, up);
    let last = route(&mut session, front, &[q, s, a[2]]);

    let revision = session.revision();
    let before = session.snapshot().unwrap();
    let reply = session.execute(ROUTE_QUALITY, &json!({})).unwrap();
    assert_eq!(session.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()), "the report must not touch the document");
    assert_eq!(reply["revision"], revision);
    assert_eq!(session.execute(ROUTE_QUALITY, &json!({})).unwrap(), reply, "the report is deterministic");
    let quality = &reply["route_quality"];
    assert_eq!(quality["version"], 1);
    assert_eq!(quality["net_total"], 2);
    assert_eq!(quality["unassigned_objects"], 0);
    let kinds: Vec<&str> = quality["findings"].as_array().unwrap().iter().map(|finding| finding["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["loop", "detour", "via_pair", "off_angle_corner", "dangling_end"], "{:#}", quality["findings"]);
    assert_eq!(quality["counts"]["acute_corner"], 0);
    assert_eq!(quality["counts"]["single_layer_via"], 0);
    let findings = quality["findings"].as_array().unwrap();
    let problem_name = findings[0]["net"].clone();
    assert!(findings.iter().all(|finding| finding["net"] == problem_name));

    assert_eq!(items(&findings[0]), sorted(straight.iter().chain(&around).copied()));
    assert_eq!(findings[0]["detail"]["length_nm"], 1_500_000 + 2_000_000 + 1_500_000 + 2_000_000);

    let span = (a[1].x_nm - a[0].x_nm) + (a[2].x_nm - a[1].x_nm);
    let routed = 3_000_000
        + 1_000_000
        + 2_000_000
        + 3_000_000
        + (p.x_nm - v2_at.x_nm)
        + 3_000_000
        + 1_500_000
        + 5_500_000
        + (s.x_nm - q.x_nm)
        + (5_196_152_f64.hypot(3_000_000.)).round() as i64;
    let detour = &findings[1];
    assert_eq!(detour["detail"]["airwire_length_nm"], span);
    assert!((detour["detail"]["routed_length_nm"].as_i64().unwrap() - routed).abs() <= 1, "{detour}");
    assert!((detour["detail"]["ratio"].as_f64().unwrap() - routed as f64 / span as f64).abs() < 0.001, "{detour}");
    assert_eq!(detour["item_total"], 12);
    assert_eq!(detour["at"], json!(a[0]));

    let pair = &findings[2];
    assert_eq!(items(pair), sorted([v1, v2].into_iter().chain(hop.iter().copied())));
    assert_eq!(pair["at"], json!(v1_at));
    assert_eq!(pair["detail"]["hop_layer"], json!(back));
    assert_eq!(pair["detail"]["stay_layer"], json!(front));
    assert_eq!(pair["detail"]["hop_length_nm"], 3_000_000);

    let bend = &findings[3];
    assert_eq!(bend["at"], json!(s));
    assert_eq!(items(bend), sorted(last.iter().copied()));
    assert_eq!(bend["detail"]["bend_deg"], 30.0);
    assert_eq!(bend["detail"]["interior_deg"], 150.0);

    let end = &findings[4];
    assert_eq!(end["at"], json!(at(a[0].x_nm, up - 1_000_000)));
    assert_eq!(items(end), sorted(stub.iter().copied()));
    assert_eq!(end["detail"]["stub_length_nm"], 1_000_000);
    let _ = (leg, to_v1, from_v2);

    // The net rows: the clean net is complete with a ratio near one and no findings.
    let rows = quality["nets"].as_array().unwrap();
    let clean_row = rows.iter().find(|row| row["name"] != problem_name).unwrap();
    assert_eq!(clean_row["status"], "complete");
    assert_eq!(clean_row["findings"], 0);
    assert_eq!(clean_row["tracks"], 3);
    assert!(clean_row["detour_ratio"].as_f64().unwrap() < 1.2, "{clean_row}");
    let problem_row = rows.iter().find(|row| row["name"] == problem_name).unwrap();
    assert_eq!(problem_row["findings"], 5);
    assert_eq!(problem_row["vias"], 2);

    // The net filter reports only the clean net.
    let only_clean = report(&mut session, json!({"target":clean_target}));
    assert_eq!(only_clean["net_total"], 1);
    assert_eq!(only_clean["finding_total"], 0);
    assert_eq!(only_clean["nets"][0]["tracks"], json!(clean.len()));
    assert_eq!(report(&mut session, json!({"target":problem_target}))["finding_total"], 5);

    // The region keeps only the 30° corner; the limit keeps the first finding.
    let region =
        report(&mut session, json!({"region":{"min_x_nm":s.x_nm - 10,"min_y_nm":s.y_nm - 10,"max_x_nm":s.x_nm + 10,"max_y_nm":s.y_nm + 10}}));
    assert_eq!(region["finding_total"], 1);
    assert_eq!(region["findings"][0]["kind"], "off_angle_corner");
    let limited = report(&mut session, json!({"limit":1}));
    assert_eq!(
        (limited["findings"].as_array().unwrap().len(), limited["finding_total"].as_u64(), limited["findings_omitted"].as_u64()),
        (1, Some(5), Some(4))
    );
    assert_eq!(limited["nets"].as_array().unwrap().len(), 1);
    assert_eq!(limited["nets_omitted"], 1);
    assert!(session.execute(ROUTE_QUALITY, &json!({"limit":0})).is_err());
    assert!(session.execute(ROUTE_QUALITY, &json!({"limit":501})).is_err());
}

/// A via dropped onto the middle of a straight run splits it, and since both
/// sides stay on one layer the via is reported with the track it sits on.
#[test]
fn a_via_on_a_single_layer_run_is_reported() {
    let mut session = routed_fixture();
    let front = copper_layers(&session)[0];
    let [_, (target, b)] = nets(&session);
    let tracks = route_clean(&mut session, front, &b);
    let middle = at((b[0].x_nm + b[1].x_nm) / 2, b[0].y_nm + 1_500_000);
    let stray = via(&mut session, middle);
    let quality = report(&mut session, json!({"target":target}));
    assert_eq!(quality["finding_total"], 1, "{:#}", quality["findings"]);
    let finding = &quality["findings"][0];
    assert_eq!(finding["kind"], "single_layer_via");
    assert_eq!(finding["at"], json!(middle));
    assert_eq!(items(finding), sorted([stray, tracks[1]]));
    assert_eq!(finding["detail"]["tracks"], 2);
}

/// A partly routed net has no detour ratio, and its dangling end is still found.
#[test]
fn an_incomplete_net_has_no_ratio() {
    let mut session = routed_fixture();
    let front = copper_layers(&session)[0];
    let [_, (target, b)] = nets(&session);
    let tip = at(b[0].x_nm, b[0].y_nm + 2_000_000);
    let stub = route(&mut session, front, &[b[0], tip]);
    let quality = report(&mut session, json!({"target":target}));
    assert_eq!(quality["nets"][0]["status"], "incomplete");
    assert!(quality["nets"][0]["detour_ratio"].is_null());
    assert_eq!(quality["finding_total"], 1);
    assert_eq!(quality["findings"][0]["kind"], "dangling_end");
    assert_eq!(quality["findings"][0]["at"], json!(tip));
    assert_eq!(items(&quality["findings"][0]), sorted(stub));
}

/// A complete route whose last track stops short of the pad, so its centre
/// point lies outside the land while its 0.1 mm end cap overlaps the copper.
/// Copper connectivity joins the pad, and so does the report: the net is
/// complete with no dangling end.
#[test]
fn an_end_cap_touching_a_pad_is_joined_like_connectivity() {
    let mut session = routed_fixture();
    let front = copper_layers(&session)[0];
    let [_, (target, b)] = nets(&session);
    let (key, land) = view(&session)
        .footprints()
        .flat_map(|footprint| {
            let id = footprint.id.clone();
            footprint.pads.into_iter().map(move |pad| ((id.clone(), pad.number.clone()), pad))
        })
        .find(|(_, pad)| pad.center == b[1])
        .map(|(key, pad)| (key, pad.copper_land_on(front).unwrap()))
        .unwrap();
    // Approach from below; the 0.2 mm track's centre stops 0.08 mm past the land's lower edge.
    let edge = land.contour().bounds()[3].ceil() as i64;
    let below = at(b[1].x_nm, b[1].y_nm + 1_500_000);
    let tip = at(b[1].x_nm, edge + 80_000);
    assert!(tip.y_nm < below.y_nm, "the fixture pad is smaller than the approach");
    assert!(!land.contains_point(tip), "the end's centre must lie off the land");
    let airwires = view(&session).ratsnest().unwrap().lines.len();
    route(&mut session, front, &[b[0], at(b[0].x_nm + 1_500_000, b[0].y_nm + 1_500_000), below, tip]);

    let presentation = view(&session).routed_copper_presentation().unwrap();
    let first: Vec<(String, String)> = view(&session)
        .footprints()
        .flat_map(|footprint| {
            let id = footprint.id.clone();
            footprint.pads.into_iter().filter(|pad| pad.center == b[0]).map(move |pad| (id.clone(), pad.number))
        })
        .collect();
    let island = presentation.copper.pads.get(&key);
    assert!(island.is_some());
    assert_eq!(presentation.copper.pads.get(&first[0]), island, "connectivity joins both pads");
    assert_eq!(view(&session).ratsnest().unwrap().lines.len(), airwires - 1, "the net's airwire is gone");

    let quality = report(&mut session, json!({"target":target}));
    assert_eq!(quality["nets"][0]["status"], "complete", "{quality:#}");
    assert_eq!(quality["finding_total"], 0, "{:#}", quality["findings"]);
}

/// A pad whose land is omitted on the back keeps its plated barrel there, and
/// copper connectivity joins a back track ending on that barrel. The report
/// agrees: the route is complete and its end is not dangling.
#[test]
fn an_end_on_a_barrel_without_a_land_is_joined_like_connectivity() {
    use crate::board::padstack::{LayerFeature, SET_PAD_PROPERTIES, tests::route_edit_fixture};

    let mut session = route_edit_fixture();
    let footprint = view(&session).footprints().next().unwrap();
    let id = footprint.id.clone();
    let (from, to) = (footprint.pads[0].center, footprint.pads[1].center);
    let mut properties = view(&session).pad_properties(&id, "1").unwrap().effective.clone();
    properties.adopt_legacy_stack();
    properties.pad_stack.as_mut().unwrap().copper[0].feature = LayerFeature::Omitted;
    session.apply(SET_PAD_PROPERTIES, &json!({"footprint":id,"pad":"1","properties":properties,"expected_revision":session.revision()})).unwrap();
    let symbol = session.project().unwrap().symbols[0].id();
    session
        .apply(
            crate::CONNECT_PINS,
            &json!({"from":{"symbol":symbol,"terminal":"1"},"to":{"symbol":symbol,"terminal":"2"},"expected_revision":session.revision()}),
        )
        .unwrap();
    session.apply(crate::board::update::INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();

    let back = copper_layers(&session)[1];
    assert!(view(&session).footprint(&id).unwrap().pads[0].copper_land_on(back).is_none());
    route(&mut session, back, &[from, to]);
    assert!(view(&session).ratsnest().unwrap().lines.is_empty(), "connectivity joins the barrel");

    let quality = report(&mut session, json!({}));
    let row = quality["nets"].as_array().unwrap().iter().find(|row| row["pads"] == 2).unwrap();
    assert_eq!(row["status"], "complete", "{quality:#}");
    assert_eq!(quality["finding_total"], 0, "{:#}", quality["findings"]);
}

/// Graph-level cases on hand-built copper, without a project.
mod graph {
    use super::super::{NetCopper, PROJECTIONS, analyze};
    use crate::{
        board::track::{Track, Via},
        schematic::Point,
    };
    use uuid::Uuid;

    /// A deterministic ID.
    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n + 1)
    }

    /// A 0.1 mm track between two points.
    fn track(n: u128, layer: Uuid, start: (i64, i64), end: (i64, i64)) -> Track {
        Track {
            id: id(n),
            locked: false,
            layer,
            width_nm: 100_000,
            start: Point { x_nm: start.0, y_nm: start.1 },
            end: Point { x_nm: end.0, y_nm: end.1 },
        }
    }

    /// A 0.5 mm via.
    fn via(n: u128, at: (i64, i64)) -> Via {
        Via {
            id: id(n),
            net_assignment: None,
            locked: false,
            stitch_group: None,
            protection: None,
            span: None,
            at: Point { x_nm: at.0, y_nm: at.1 },
            diameter_nm: 500_000,
            drill_nm: 300_000,
            test_points: Default::default(),
        }
    }

    /// Analyze hand-built copper with no pads.
    fn run(tracks: &[Track], vias: &[Via], zoned: bool) -> super::super::NetAnalysis {
        let net = NetCopper { tracks: tracks.iter().collect(), arcs: Vec::new(), vias: vias.iter().collect(), pads: Vec::new() };
        analyze(&net, false, zoned)
    }

    /// One net of 3,050 tracks: 50 joined 20 mm spine pieces and 3,000 branches
    /// whose ends split the spine. Split search tests only nearby nodes, far
    /// fewer than the 18.6 million pairs of a full scan, and every branch tip
    /// is reported once.
    #[test]
    fn a_large_net_tests_only_nearby_split_candidates() {
        let front = id(1_000_000);
        let mut tracks = Vec::new();
        for k in 0..50_i64 {
            tracks.push(track(tracks.len() as u128, front, (k * 20_000_000, 0), ((k + 1) * 20_000_000, 0)));
            for j in 1..=60_i64 {
                let x = k * 20_000_000 + j * 300_000;
                tracks.push(track(tracks.len() as u128, front, (x, 0), (x, 5_000_000)));
            }
        }
        assert_eq!(tracks.len(), 3_050);
        PROJECTIONS.with(|count| count.set(0));
        let started = std::time::Instant::now();
        let analysis = run(&tracks, &[], false);
        let elapsed = started.elapsed();
        let projections = PROJECTIONS.with(|count| count.get());
        eprintln!("route quality: 3,050-track net analyzed in {elapsed:?} with {projections} projection tests");
        assert!(projections < 200_000, "{projections} projection tests");
        assert_eq!(analysis.routed_length_nm.round() as i64, 50 * 20_000_000 + 3_000 * 5_000_000);
        let kinds = |kind: &str| analysis.findings.iter().filter(|finding| finding.kind == kind).count();
        assert_eq!(kinds("dangling_end"), 3_000 + 2, "every branch tip and both spine ends");
        assert_eq!(analysis.findings.len(), 3_002);
    }

    /// A zero-length dot 0.03 mm off a straight track's centreline splits it, so
    /// the dot's node joins only the two trunk pieces. Their directions follow the
    /// trunk's centreline, so the straight trunk is not a corner.
    #[test]
    fn an_off_centre_dot_on_a_straight_track_is_not_a_corner() {
        let front = id(100);
        let tracks = [track(0, front, (0, 0), (4_000_000, 0)), track(1, front, (2_000_000, 30_000), (2_000_000, 30_000))];
        let analysis = run(&tracks, &[], false);
        let kinds: Vec<&str> = analysis.findings.iter().map(|finding| finding.kind).collect();
        assert!(!kinds.iter().any(|kind| kind.ends_with("corner")), "{kinds:?}");
        assert_eq!(analysis.routed_length_nm.round() as i64, 4_000_000);
    }

    /// A 1 mm square whose lower side is the middle of a 3 mm track: the loop is
    /// 4 mm, counting only the split piece on the cycle.
    #[test]
    fn a_loop_counts_only_its_own_pieces() {
        let front = id(1_000_000);
        let tracks = [
            track(0, front, (0, 0), (3_000_000, 0)),
            track(1, front, (1_000_000, 0), (1_000_000, 1_000_000)),
            track(2, front, (1_000_000, 1_000_000), (2_000_000, 1_000_000)),
            track(3, front, (2_000_000, 1_000_000), (2_000_000, 0)),
        ];
        let analysis = run(&tracks, &[], false);
        let loops: Vec<_> = analysis.findings.iter().filter(|finding| finding.kind == "loop").collect();
        assert_eq!(loops.len(), 1);
        assert_eq!(loops[0].detail["length_nm"], 4_000_000);
        assert_eq!(loops[0].items.len(), 4);
    }

    /// Two vias joined on both layers are one pair, and a via pair is still
    /// reported on a net with a zone, where single-layer vias are not.
    #[test]
    fn parallel_runs_are_one_pair_and_pairs_survive_zones() {
        let (front, back) = (id(1_000_000), id(1_000_001));
        let vias = [via(100, (0, 0)), via(101, (3_000_000, 0))];
        let tracks = [track(0, front, (0, 0), (3_000_000, 0)), track(1, back, (0, 0), (3_000_000, 0))];
        for zoned in [false, true] {
            let analysis = run(&tracks, &vias, zoned);
            let pairs = analysis.findings.iter().filter(|finding| finding.kind == "via_pair").count();
            assert_eq!(pairs, 1, "zoned: {zoned}");
        }
        let lonely = [via(102, (10_000_000, 0))];
        let stub = [track(2, front, (10_000_000, 0), (12_000_000, 0))];
        let single = |zoned| run(&stub, &lonely, zoned).findings.iter().filter(|finding| finding.kind == "single_layer_via").count();
        assert_eq!((single(false), single(true)), (1, 0));
    }

    /// A blind via does not split a track of its net on a layer it does not reach, so it still counts
    /// as a via on a single layer.
    #[test]
    fn a_blind_via_only_meets_tracks_on_its_layers() {
        let layers = [1_000_000, 1_000_001, 1_000_002].map(id);
        let mut blind = via(100, (0, 0));
        let tracks = [track(0, layers[0], (0, 0), (3_000_000, 0)), track(1, layers[2], (0, -2_000_000), (0, 2_000_000))];
        let single = |vias: &[Via]| run(&tracks, vias, false).findings.iter().filter(|finding| finding.kind == "single_layer_via").count();
        assert_eq!(single(std::slice::from_ref(&blind)), 0, "a through via joins both");
        blind.span = crate::board::via_span::ViaSpan::between(layers[0], layers[1], &layers).unwrap();
        assert_eq!(single(&[blind]), 1);
    }

    /// A track ending on a polygon pad's stroke, outside the polygon's points,
    /// joins the pad: the cheap bound comes from the contour, stroke included.
    #[test]
    fn a_track_on_polygon_pad_stroke_joins_the_pad() {
        let front = id(1_000_000);
        let square: std::sync::Arc<[Point]> =
            [(0, 0), (1_000_000, 0), (1_000_000, 1_000_000), (0, 1_000_000)].into_iter().map(|(x_nm, y_nm)| Point { x_nm, y_nm }).collect();
        // A 0.4 mm stroke widens the copper 0.2 mm past the points; the end sits 0.15 mm out.
        let contour = crate::board::geometry::Contour::polygon(square, 400_000);
        let pad = super::super::NetPad::new("footprint-1".into(), "1".into(), Point { x_nm: 500_000, y_nm: 500_000 }, vec![(vec![front], contour)]);
        let tracks = [track(0, front, (1_150_000, 500_000), (5_000_000, 500_000))];
        let net = NetCopper { tracks: tracks.iter().collect(), arcs: Vec::new(), vias: Vec::new(), pads: vec![pad] };
        let analysis = analyze(&net, false, false);
        let ends: Vec<_> = analysis.findings.iter().filter(|finding| finding.kind == "dangling_end").map(|finding| finding.at).collect();
        assert_eq!(ends, [Point { x_nm: 5_000_000, y_nm: 500_000 }], "only the far end dangles");
    }

    /// An arc end whose copper touches a via pad joins the via, and a via whose
    /// pad touches a track's side splits the track there.
    #[test]
    fn arc_ends_and_track_sides_reach_via_pads() {
        use crate::board::arc::{ArcTrack, Direction};
        let (front, back) = (id(1_000_000), id(1_000_001));
        // The arc ends 0.29 mm from the via centre: outside its 0.25 mm radius,
        // inside it plus the arc's 0.05 mm half-width.
        let vias = [via(100, (0, 0))];
        let arc = ArcTrack {
            id: id(10),
            layer: front,
            width_nm: 100_000,
            center: Point { x_nm: -1_290_000, y_nm: 0 },
            start: Point { x_nm: -2_290_000, y_nm: 0 },
            end: Point { x_nm: -290_000, y_nm: 0 },
            direction: Direction::Clockwise,
        };
        let tracks = [track(0, back, (0, 0), (5_000_000, 0))];
        let net = NetCopper { tracks: tracks.iter().collect(), arcs: vec![&arc], vias: vias.iter().collect(), pads: Vec::new() };
        let analysis = analyze(&net, false, false);
        let mut ends: Vec<_> = analysis.findings.iter().map(|finding| (finding.kind, finding.at)).collect();
        ends.sort_by_key(|(_, at)| at.x_nm);
        assert_eq!(
            ends,
            [("dangling_end", Point { x_nm: -2_290_000, y_nm: 0 }), ("dangling_end", Point { x_nm: 5_000_000, y_nm: 0 })],
            "the arc joins the via, so only the far ends dangle"
        );

        // A via 0.29 mm beside a front track's centreline, with a back track leaving it.
        let vias = [via(100, (2_000_000, 290_000))];
        let tracks = [track(0, front, (0, 0), (5_000_000, 0)), track(1, back, (2_000_000, 290_000), (2_000_000, 5_000_000))];
        let analysis = run(&tracks, &vias, false);
        assert!(analysis.findings.iter().all(|finding| finding.kind == "dangling_end"), "{:?}", analysis.findings);
        assert_eq!(analysis.findings.len(), 3, "the via joins both layers; only the three far ends dangle");
    }

    /// A track whose copper touches a via pad joins the via, and a branch that
    /// ends off a trunk's centreline splits the trunk on its centreline, so the
    /// trunk's 90° end corner is not misread.
    #[test]
    fn contacts_use_copper_width_and_splits_keep_the_centreline() {
        let (front, back) = (id(1_000_000), id(1_000_001));
        // The front end stops 0.29 mm from the via centre: outside its 0.25 mm radius,
        // but its 0.05 mm half-width reaches the pad.
        let vias = [via(100, (0, 0))];
        let tracks = [track(0, front, (-5_000_000, 0), (-290_000, 0)), track(1, back, (0, 0), (5_000_000, 0))];
        let analysis = run(&tracks, &vias, false);
        assert!(analysis.findings.iter().all(|finding| finding.kind == "dangling_end"), "{:?}", analysis.findings);
        assert_eq!(analysis.findings.len(), 2, "only the two far ends dangle");

        // Trunk 0→(2,0) then a 90° turn up; a branch ends 0.04 mm off the trunk near its end.
        let tracks = [
            track(0, front, (0, 0), (2_000_000, 0)),
            track(1, front, (2_000_000, 0), (2_000_000, 2_000_000)),
            track(2, front, (1_900_000, -40_000), (1_900_000, -3_000_000)),
        ];
        let analysis = run(&tracks, &[], false);
        let corners: Vec<_> = analysis.findings.iter().filter(|finding| finding.kind.ends_with("corner")).collect();
        assert!(corners.is_empty(), "{corners:?}");
        assert_eq!(analysis.routed_length_nm.round() as i64, 2_000_000 + 2_000_000 + 2_960_000);
    }
}
