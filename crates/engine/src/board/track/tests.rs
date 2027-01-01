use super::*;
use crate::{
    INITIALIZE_BOARD_SETUP,
    persistence::{decode_documents, encode_documents},
};
use serde_json::json;

/// Curved pads exclude their bounding corners and include copper within the track end's radius.
#[test]
fn pad_contours_test_contact_with_round_track_ends() {
    for (shape, half_x, half_y, corner_radius_nm) in
        [(PadShape::Circle, 300_000, 300_000, 0), (PadShape::Oval, 500_000, 300_000, 0), (PadShape::RoundedRectangle, 500_000, 300_000, 150_000)]
    {
        let corners = [(-half_x, -half_y), (half_x, -half_y), (half_x, half_y), (-half_x, half_y)].map(|(x_nm, y_nm)| Point { x_nm, y_nm });
        let land = Land {
            key: ("footprint-1".into(), "1".into()),
            corners,
            layers: Vec::new(),
            net: None,
            role_membership: None,
            plated_slot: None,
            group: 0,
            round_drill: None,
            center: Point { x_nm: 0, y_nm: 0 },
            shape: shape.clone(),
            analytic: None,
            corner_radius_nm,
            size_nm: (2 * half_x, 2 * half_y),
        };
        let contour = land.contour();
        let corner = corners[2];
        assert!(!contour.overlaps_segment(corner, corner, 5_000.), "{shape:?}");
        let near_edge = Point { x_nm: 0, y_nm: half_y + 20_000 };
        assert!(!contour.overlaps_segment(near_edge, near_edge, 19_000.), "{shape:?}");
        assert!(contour.overlaps_segment(near_edge, near_edge, 20_000.), "{shape:?}");
    }
}

/// At the comparison target size, coincident X ranges should not produce a quadratic
/// candidate set when rows are separated in Y. Adjacent segments touch exactly at their radii.
#[test]
fn indexed_compare_visits_only_sparse_neighbors() {
    // Exercise the contact kernel directly, without timing the fixture's construction.
    let count = 65_536;
    let tracks: Vec<_> = (0..count)
        .map(|i| {
            let x = (i % 2) as i64 * 110_000;
            let y = (i / 2) as i64 * 100_000;
            Track {
                id: Uuid::from_u128(i as u128 + 1),
                layer: Uuid::from_u128(1),
                locked: false,
                width_nm: 10_000,
                start: Point { x_nm: x, y_nm: y },
                end: Point { x_nm: x + 100_000, y_nm: y },
            }
        })
        .collect();
    for size in [1_024, 8_192, count] {
        let start = std::time::Instant::now();
        let (members, candidates) = comparison_islands(&[], &tracks[..size], &[], &DirectPadTies::default());
        eprintln!("{size} straight segments: {candidates} candidate pairs in {:?}", start.elapsed());
        assert_eq!(candidates, size / 2);
        assert_eq!(members.len(), size / 2);
        assert!(members.iter().enumerate().all(|(i, nodes)| nodes == &[2 * i, 2 * i + 1]));
    }
}

/// A board authored through route commands at the native limit has one candidate per
/// adjacent segment pair, not one visit per possible pair of segments on the board.
#[test]
fn indexed_compare_is_sparse_at_native_track_limit() {
    let mut session = routed_fixture();
    let front = copper_layers(&session)[0];
    let mut count = 0;
    let mut rows = 0;
    while count < MAX_TRACKS {
        let segments = (MAX_TRACKS - count).min(MAX_PATH_POINTS - 1);
        let points: Vec<_> = (0..=segments).map(|x| Point { x_nm: x as i64 * 1_000_000, y_nm: -30_000_000 - rows as i64 * 1_000_000 }).collect();
        route(&mut session, front, &points).unwrap();
        count += segments;
        rows += 1;
    }
    let board = view(&session);
    assert_eq!(board.tracks().len(), MAX_TRACKS);
    let (members, candidates) = comparison_islands(&[], board.tracks(), board.vias(), &DirectPadTies::default());
    assert_eq!(candidates, MAX_TRACKS - rows);
    assert_eq!(members.len(), rows);
}

/// Use the existing exhaustive connectivity result as an oracle for mixed copper, including
/// direct same-layer pad contact, a different-layer pad, and a through via.
#[test]
fn indexed_compare_matches_mixed_copper_contact_oracle() {
    let mut session = routed_fixture();
    let [front, back] = copper_layers(&session).try_into().unwrap();
    let a = Point { x_nm: 10_000_000, y_nm: -30_000_000 };
    let b = Point { x_nm: 15_000_000, ..a };
    let c = Point { x_nm: 20_000_000, ..a };
    route(&mut session, front, &[a, b]).unwrap();
    route(&mut session, back, &[b, c]).unwrap();
    session.apply(ADD_VIA, &json!({"at":b,"expected_revision":session.revision()})).unwrap();
    let board = view(&session);
    let mut lands = lands(board);
    lands[0].layers = vec![front];
    let original = lands[0].clone();
    for (id, layers) in [("same-layer", vec![front]), ("other-layer", vec![back])] {
        let mut copy = original.clone();
        copy.key.0 = id.into();
        copy.layers = layers;
        lands.push(copy);
    }
    let tracks = board.tracks();
    let vias = board.vias();
    let (_, expected) = build_islands(CopperItems { lands: &lands, tracks, vias, arcs: &[] }, Some(&DirectPadTies::default()), 1).unwrap();
    let (actual, _) = comparison_islands(&lands, tracks, vias, &DirectPadTies::default());
    assert_eq!(actual, expected);
    assert!(actual.iter().any(|nodes| nodes.contains(&0) && nodes.contains(&(lands.len() - 2))));
    assert!(actual.contains(&vec![lands.len() - 1]));
    assert!(actual.contains(&vec![lands.len(), lands.len() + 1, lands.len() + 2]));
}

/// Three placed 0402 resistors whose first terminals share the accepted net ACCEPTED and whose
/// last two share a second net, on a two-layer board with an accepted baseline. Built through
/// the shared production commands.
pub(crate) fn routed_fixture() -> Session {
    routed_fixture_with_layers(2)
}

pub(crate) fn routed_fixture_with_layers(layers: usize) -> Session {
    let mut session = super::super::ratsnest::tests::fixture();
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| symbol.id()).collect();
    session
        .apply(
            crate::CONNECT_PINS,
            &json!({"from":{"symbol":symbols[1],"terminal":"2"},"to":{"symbol":symbols[2],"terminal":"2"},"expected_revision":session.revision()}),
        )
        .unwrap();
    session
        .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":layers,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
        .unwrap();
    session.apply(super::super::update::INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    session
}

pub(crate) fn view(session: &Session) -> BoardView<'_> {
    let project = session.project().unwrap();
    project.board_view(project.board_target().unwrap()).unwrap()
}

/// The front and back copper layer IDs, chosen by side rather than catalog position.
pub(crate) fn copper_layers(session: &Session) -> Vec<Uuid> {
    use super::super::setup::Side;
    let layers = view(session).setup().unwrap().layers().to_vec();
    let side = |side| layers.iter().find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(side)).unwrap().id;
    vec![side(Side::Front), side(Side::Back)]
}

/// A path that leaves both pads vertically, so it never crosses neighboring pads on the way.
fn detour(from: Point, to: Point) -> Vec<Point> {
    let y = from.y_nm.max(to.y_nm) + 2_000_000;
    vec![from, Point { x_nm: from.x_nm, y_nm: y }, Point { x_nm: to.x_nm, y_nm: y }, to]
}

pub(crate) fn route(session: &mut Session, layer: Uuid, points: &[Point]) -> Result<u64, CommandError> {
    session.apply(ADD_TRACKS, &json!({"layer":layer,"width_nm":DEFAULT_WIDTH_NM,"points":points,"expected_revision":session.revision()}))
}

/// Find a pad's center by footprint and number from the resolved view.
fn pad(session: &Session, footprint: &str, number: &str) -> (Point, Option<String>) {
    let pad = view(session).footprints().find(|f| f.id == footprint).unwrap().pads.into_iter().find(|p| p.number == number).unwrap();
    (pad.center, pad.net)
}

/// Routing an accepted connection on front copper joins its pads into one island and removes its
/// airwire. The saved route reopens identically, and Undo restores the earlier bytes.
#[test]
fn routing_a_connection_clears_its_airwire_saves_and_undoes() {
    let mut s = routed_fixture();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let ratsnest = view(&s).ratsnest().unwrap();
    assert_eq!(ratsnest.lines.len(), 3, "two ACCEPTED airwires and one on the second net");
    let line = ratsnest.lines[0].clone();
    let front = copper_layers(&s)[0];
    let revision = s.revision();
    route(&mut s, front, &detour(line.from.position, line.to.position)).unwrap();
    assert_eq!(s.revision(), revision + 1, "one route is one edit");
    assert_eq!(view(&s).tracks().len(), 3);
    assert!(view(&s).tracks().windows(2).all(|pair| pair[0].id < pair[1].id), "tracks save in ID order");
    let copper = view(&s).copper().unwrap();
    assert_eq!(
        copper.pads[&(line.from.footprint.clone(), line.from.pad.number.as_str().to_owned())],
        copper.pads[&(line.to.footprint.clone(), line.to.pad.number.as_str().to_owned())]
    );
    let routed = view(&s).ratsnest().unwrap();
    assert_eq!(routed.lines.len(), 2, "the routed pair no longer needs an airwire");
    let on_net = |lines: &[super::super::ratsnest::Airwire]| lines.iter().filter(|l| l.net == line.net).count();
    assert_eq!((on_net(&ratsnest.lines), on_net(&routed.lines)), (2, 1), "only the routed net loses an airwire");

    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let board = String::from_utf8(saved[&crate::persistence::test_board_path(&saved)].clone()).unwrap();
    assert!(board.contains(crate::persistence::CURRENT_BOARD_FORMAT), "{board}");
    assert_eq!(board.matches("\"width_nm\":250000").count(), 3, "one line per segment");
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.board.tracks, s.project().unwrap().board.tracks);
    assert_eq!(encode_documents(reopened).unwrap(), saved, "saving a reopened route changes nothing");

    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before, "undo restores the untracked format and bytes");
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
}

/// Copper only connects on a shared layer: a back-side track touching front-only SMD pads
/// leaves the airwire in place. Deleting a front segment brings the airwire back.
#[test]
fn connectivity_follows_layers_and_deletion() {
    let mut s = routed_fixture();
    let line = view(&s).ratsnest().unwrap().lines[0].clone();
    let [front, back] = copper_layers(&s)[..] else { panic!("two copper layers") };
    route(&mut s, back, &detour(line.from.position, line.to.position)).unwrap();
    assert_eq!(view(&s).ratsnest().unwrap().lines.len(), 3, "back copper does not reach front SMD pads");
    route(&mut s, front, &detour(line.from.position, line.to.position)).unwrap();
    assert_eq!(view(&s).ratsnest().unwrap().lines.len(), 2);
    let front_track = view(&s).tracks().iter().find(|t| t.layer == front).unwrap().id;
    let revision = s.revision();
    assert!(s.apply(DELETE_TRACKS, &json!({"tracks":[Uuid::from_u128(7)],"expected_revision":revision})).is_err());
    assert!(s.apply(DELETE_TRACKS, &json!({"tracks":[front_track, front_track],"expected_revision":revision})).is_err());
    assert_eq!(s.revision(), revision);
    s.apply(DELETE_TRACKS, &json!({"tracks":[front_track],"expected_revision":revision})).unwrap();
    assert_eq!(view(&s).tracks().len(), 5, "three back segments and two remaining front segments");
    assert_eq!(view(&s).ratsnest().unwrap().lines.len(), 3);
}

/// Copper that would join pads on two different nets is refused without any partial edit.
#[test]
fn a_route_that_shorts_two_nets_is_refused_whole() {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    let footprint = view(&s)
        .footprints()
        .find(|f| f.pads.iter().all(|p| p.net.is_some()) && f.pads[0].net != f.pads[1].net)
        .expect("a footprint whose pads are on two accepted nets");
    let (a, net_a) = pad(&s, &footprint.id, &footprint.pads[0].number);
    let (b, net_b) = pad(&s, &footprint.id, &footprint.pads[1].number);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let error = route(&mut s, front, &detour(a, b)).unwrap_err().to_string();
    assert!(error.contains(net_a.as_deref().unwrap()) && error.contains(net_b.as_deref().unwrap()), "{error}");
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// Malformed paths, non-copper layers, invalid widths and stale revisions leave the board intact.
#[test]
fn invalid_routes_change_nothing() {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    let edge = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let a = Point { x_nm: 0, y_nm: 20_000_000 };
    let b = Point { x_nm: 5_000_000, y_nm: 20_000_000 };
    let revision = s.revision();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    for params in [
        json!({"layer":edge,"width_nm":DEFAULT_WIDTH_NM,"points":[a,b]}),
        json!({"layer":Uuid::from_u128(5),"width_nm":DEFAULT_WIDTH_NM,"points":[a,b]}),
        json!({"layer":front,"width_nm":0,"points":[a,b]}),
        json!({"layer":front,"width_nm":MAX_WIDTH_NM + 1,"points":[a,b]}),
        json!({"layer":front,"width_nm":DEFAULT_WIDTH_NM,"points":[a]}),
        json!({"layer":front,"width_nm":DEFAULT_WIDTH_NM,"points":[a,a]}),
        json!({"layer":front,"width_nm":DEFAULT_WIDTH_NM,"points":[a,{"x_nm":crate::schematic::MAX_CENTER_NM + 1,"y_nm":0}]}),
    ] {
        let mut params = params;
        params["expected_revision"] = json!(revision);
        assert!(s.apply(ADD_TRACKS, &params).is_err(), "{params}");
    }
    assert!(s.apply(ADD_TRACKS, &json!({"layer":front,"width_nm":DEFAULT_WIDTH_NM,"points":[a,b],"expected_revision":revision + 9})).is_err());
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// Historical format 12 introduced tracks and requires them. Earlier formats reject tracks.
#[test]
fn board_format_12_and_tracks_require_each_other() {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    route(&mut s, front, &[Point { x_nm: 0, y_nm: 20_000_000 }, Point { x_nm: 5_000_000, y_nm: 20_000_000 }]).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let text = String::from_utf8(saved[&crate::persistence::test_board_path(&saved)].clone()).unwrap();
    let mut downgraded = saved.clone();
    downgraded.insert(
        crate::persistence::test_board_path(&downgraded),
        text.replace(crate::persistence::CURRENT_BOARD_FORMAT, "pcbcraft-board/10").into_bytes(),
    );
    assert!(decode_documents(&downgraded).is_err(), "older formats cannot carry tracks");
    let start = text.find("  \"tracks\": [").unwrap();
    let end = start + text[start..].find("  ],\n").unwrap() + "  ],\n".len();
    let mut untracked = saved.clone();
    let missing = format!("{}{}", &text[..start], &text[end..]).replace(crate::persistence::CURRENT_BOARD_FORMAT, "pcbcraft-board/12");
    untracked.insert(crate::persistence::test_board_path(&untracked), missing.into_bytes());
    assert!(decode_documents(&untracked).is_err(), "format 12 requires tracks");
    let mut bad_layer = saved;
    let front = front.to_string();
    let edge = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id.to_string();
    let track_line = text[start..end].lines().nth(1).unwrap();
    bad_layer.insert(crate::persistence::test_board_path(&bad_layer), text.replace(track_line, &track_line.replace(&front, &edge)).into_bytes());
    assert!(decode_documents(&bad_layer).is_err(), "tracks must be on copper");
}

/// Segment and land geometry used by connectivity, including crossing and touching cases.
#[test]
fn connectivity_geometry_is_exact_at_boundaries() {
    let p = |x, y| Point { x_nm: x, y_nm: y };
    assert_eq!(segment_distance(p(0, 0), p(10, 0), p(5, -5), p(5, 5)), 0.);
    assert_eq!(segment_distance(p(0, 0), p(10, 0), p(0, 3), p(10, 3)), 3.);
    assert_eq!(segment_distance(p(0, 0), p(10, 0), p(13, 4), p(20, 4)), 5.);
    let square = [p(0, 0), p(10, 0), p(10, 10), p(0, 10)];
    assert!(inside(p(5, 5), &square) && inside(p(10, 10), &square) && !inside(p(11, 5), &square));
    let clockwise = [p(0, 0), p(0, 10), p(10, 10), p(10, 0)];
    assert!(inside(p(5, 5), &clockwise));
}

/// Add a route with layer changes and the default via size.
pub(crate) fn route_with_vias(session: &mut Session, layer: Uuid, points: &[Point], changes: &[(usize, Uuid)]) -> Result<u64, CommandError> {
    let changes: Vec<_> = changes.iter().map(|(at, layer)| json!({"at":at,"layer":layer})).collect();
    session.apply(
        ADD_TRACKS,
        &json!({"layer":layer,"width_nm":DEFAULT_WIDTH_NM,"points":points,"layer_changes":changes,
            "via_diameter_nm":DEFAULT_VIA_DIAMETER_NM,"via_drill_nm":DEFAULT_VIA_DRILL_NM,"expected_revision":session.revision()}),
    )
}

/// A route can leave a front pad, drop through a via to the back, cross there, and come back up
/// through a second via into the other pad. Vias join copper on every layer, so the airwire
/// clears. The route is one edit, saves vias beside tracks, reopens identically and undoes whole.
#[test]
fn vias_carry_a_route_between_layers_in_one_edit() {
    let mut s = routed_fixture();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let line = view(&s).ratsnest().unwrap().lines[0].clone();
    let [front, back] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let (a, b) = (line.from.position, line.to.position);
    let y = a.y_nm + 2_000_000;
    let points = [a, Point { x_nm: a.x_nm, y_nm: y }, Point { x_nm: b.x_nm, y_nm: y }, b];
    let revision = s.revision();
    route_with_vias(&mut s, front, &points, &[(1, back), (2, front)]).unwrap();
    assert_eq!(s.revision(), revision + 1, "segments and vias land in one edit");
    let layers: Vec<_> = {
        let mut tracks = view(&s).tracks().to_vec();
        tracks.sort_by_key(|track| (track.start.y_nm, track.start.x_nm == a.x_nm));
        tracks.iter().map(|track| (track.start, track.layer)).collect()
    };
    assert_eq!(layers.len(), 3);
    assert_eq!(view(&s).tracks().iter().filter(|track| track.layer == back).count(), 1, "only the crossing runs on the back");
    let vias = view(&s).vias().to_vec();
    assert_eq!(vias.len(), 2);
    assert!(vias.iter().all(|via| via.diameter_nm == DEFAULT_VIA_DIAMETER_NM && via.drill_nm == DEFAULT_VIA_DRILL_NM));
    let at: Vec<_> = vias.iter().map(|via| via.at).collect();
    assert!(at.contains(&points[1]) && at.contains(&points[2]), "vias sit at the layer-change vertices");
    let on_net = |lines: &[super::super::ratsnest::Airwire]| lines.iter().filter(|l| l.net == line.net).count();
    assert_eq!(on_net(&view(&s).ratsnest().unwrap().lines), 1, "the via route joins both pads");

    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let text = String::from_utf8(saved[&crate::persistence::test_board_path(&saved)].clone()).unwrap();
    assert!(text.contains(crate::persistence::CURRENT_BOARD_FORMAT) && text.contains("  \"vias\": [\n"), "{text}");
    assert_eq!(text.matches("\"drill_nm\":300000").count(), 2, "one line per via");
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    s.apply("edit.redo", &json!({})).unwrap();

    let id = vias[0].id;
    s.apply(DELETE_TRACKS, &json!({"vias":[id],"expected_revision":s.revision()})).unwrap();
    assert_eq!(view(&s).vias().len(), 1);
    assert_eq!(view(&s).tracks().len(), 3, "deleting a via leaves its tracks");
    assert_eq!(on_net(&view(&s).ratsnest().unwrap().lines), 2, "without the via the layers no longer join");
}

/// A via joins pads on any layer, so one that lands on a pad of another net is a short.
#[test]
fn a_via_onto_another_nets_pad_is_refused() {
    let mut s = routed_fixture();
    let [front, back] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let footprint = view(&s).footprints().find(|f| f.pads.iter().all(|p| p.net.is_some()) && f.pads[0].net != f.pads[1].net).unwrap();
    let (a, b) = (footprint.pads[0].center, footprint.pads[1].center);
    let y = a.y_nm + 2_000_000;
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let error = route_with_vias(
        &mut s,
        front,
        &[a, Point { x_nm: a.x_nm, y_nm: y }, Point { x_nm: b.x_nm, y_nm: y }, b, Point { x_nm: b.x_nm + 1_000_000, y_nm: b.y_nm }],
        &[(1, back), (3, front)],
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("would connect nets"), "{error}");
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// Layer changes must sit at increasing vertices after the first, change layer, and carry a
/// valid via size; deleting needs at least one item. Every refusal leaves the board unchanged.
#[test]
fn invalid_layer_changes_and_deletes_change_nothing() {
    let mut s = routed_fixture();
    let [front, back] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let p = |x| Point { x_nm: x, y_nm: 20_000_000 };
    let points = [p(0), p(2_000_000), p(4_000_000), p(6_000_000)];
    let revision = s.revision();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    for changes in [vec![(0, back)], vec![(4, back)], vec![(3, front)], vec![(2, back), (1, front)], vec![(1, back), (1, front)], vec![(1, front)]] {
        assert!(route_with_vias(&mut s, front, &points, &changes).is_err(), "{changes:?}");
    }
    let base =
        json!({"layer":front,"width_nm":DEFAULT_WIDTH_NM,"points":points,"layer_changes":[{"at":1,"layer":back}],"expected_revision":revision});
    let mut wide_drill = base.clone();
    wide_drill["via_diameter_nm"] = json!(400_000);
    wide_drill["via_drill_nm"] = json!(400_000);
    assert!(s.apply(ADD_TRACKS, &wide_drill).is_err(), "the drill must be smaller than the pad");
    assert!(s.apply(DELETE_TRACKS, &json!({"expected_revision":revision})).is_err());
    assert!(s.apply(DELETE_TRACKS, &json!({"vias":[Uuid::from_u128(3)],"expected_revision":revision})).is_err());
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// A layer change on the first vertex is refused with a message that names the change, its
/// vertex, the vertices it could use and the `layer` parameter for the starting layer (#868).
#[test]
fn a_layer_change_on_the_first_vertex_names_the_rule() {
    let mut s = routed_fixture();
    let [front, back] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let p = |x| Point { x_nm: x, y_nm: 20_000_000 };
    let points = [p(0), p(2_000_000), p(4_000_000), p(6_000_000)];
    let Err(CommandError::InvalidParams(message)) = route_with_vias(&mut s, front, &points, &[(0, back)]) else { panic!("refused") };
    assert!(message.starts_with("layer change 1 is at vertex 0; each change must be at a vertex from 1 to 3 of the 4 points"), "{message}");
    assert!(message.contains("set the starting layer with `layer`"), "{message}");
    let Err(CommandError::InvalidParams(message)) = route_with_vias(&mut s, front, &points, &[(2, back), (2, front)]) else { panic!("refused") };
    assert!(message.starts_with("layer change 2 is at vertex 2; each change must be at a vertex from 3 to 3"), "{message}");
    assert!(message.contains("Later changes must stay after it."), "{message}");
    assert!(!message.contains("first vertex"), "{message}");
    // With the previous change on the last vertex no vertex is left, which the message says
    // instead of naming an empty range.
    let Err(CommandError::InvalidParams(message)) = route_with_vias(&mut s, front, &points, &[(3, back), (3, front)]) else { panic!("refused") };
    assert!(
        message.starts_with("layer change 2 is at vertex 3; no vertex is left after the previous change at vertex 3 of the 4 points"),
        "{message}"
    );
    assert!(message.contains("remove or move an earlier change, or add points"), "{message}");
}

/// A route may end on a via, ready for the other layer.
#[test]
fn a_route_can_end_on_a_via() {
    let mut s = routed_fixture();
    let [front, back] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let end = Point { x_nm: 2_000_000, y_nm: 20_000_000 };
    route_with_vias(&mut s, front, &[Point { x_nm: 0, y_nm: 20_000_000 }, end], &[(1, back)]).unwrap();
    assert_eq!(view(&s).tracks().len(), 1);
    assert_eq!(view(&s).vias().iter().map(|via| via.at).collect::<Vec<_>>(), vec![end]);
}

/// A short already on the board, here a footprint sitting on a track of another net as an older
/// board could hold, refuses only routes that touch that island. Unrelated routes still succeed.
#[test]
fn an_existing_short_blocks_only_routes_into_it() {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    let (id, position, rotation, moved, moved_net) = {
        let f = view(&s).footprints().find(|f| f.pads.iter().all(|p| p.net.is_some()) && f.pads[0].net != f.pads[1].net).unwrap();
        (f.id.clone(), f.position, f.rotation, f.pads[0].center, f.pads[0].net.clone())
    };
    let target = view(&s).footprints().filter(|f| f.id != id).flat_map(|f| f.pads).find(|p| p.net.is_some() && p.net != moved_net).unwrap().center;
    let stub_end = Point { x_nm: target.x_nm, y_nm: target.y_nm + 3_000_000 };
    route(&mut s, front, &[target, stub_end]).unwrap();
    // Put the first footprint's first pad on the stub's free end. Moves now refuse that short,
    // so the board is edited directly, as an older board could already hold it.
    let offset = (moved.x_nm - position.x_nm, moved.y_nm - position.y_nm);
    let refused = s.apply(
        crate::SET_FOOTPRINT_TRANSFORM,
        &json!({"footprint":id,"x_nm":stub_end.x_nm - offset.0,"y_nm":stub_end.y_nm - offset.1,
            "rotation":rotation,"expected_revision":s.revision()}),
    );
    assert!(refused.unwrap_err().to_string().contains("would connect nets"), "the move itself is refused");
    let mut next = s.project().unwrap().clone();
    let number = crate::schematic::wiring::parse_id(&id, "footprint-").unwrap();
    let footprint = std::sync::Arc::make_mut(&mut next.board).footprints.iter_mut().find(|f| f.id == number).unwrap();
    (footprint.x_nm, footprint.y_nm) = (stub_end.x_nm - offset.0, stub_end.y_nm - offset.1);
    s.change(next).unwrap();
    assert!(short(s.project().unwrap(), &view(&s).tracks().iter().map(|t| t.id).collect()).is_some(), "the legacy placement creates a short");
    route(&mut s, front, &[Point { x_nm: 0, y_nm: 30_000_000 }, Point { x_nm: 5_000_000, y_nm: 30_000_000 }])
        .expect("an unrelated route is not blamed for an existing short");
    let error = route(&mut s, front, &[stub_end, Point { x_nm: stub_end.x_nm + 2_000_000, y_nm: stub_end.y_nm }]).unwrap_err().to_string();
    assert!(error.contains("would connect nets"), "a route into the shorted island is refused: {error}");
}

/// Earlier formats reject a `tracks` field even when it is empty, so files stay canonical.
#[test]
fn an_empty_tracks_field_is_rejected_before_format_12() {
    let s = routed_fixture();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let text = String::from_utf8(saved[&crate::persistence::test_board_path(&saved)].clone()).unwrap();
    assert!(text.contains(crate::persistence::CURRENT_BOARD_FORMAT), "{text}");
    let list = if text.contains("  \"assignments\": [\n") { "  \"assignments\": [\n" } else { "  \"footprints\": [\n" };
    let mut with_empty = saved.clone();
    with_empty.insert(crate::persistence::test_board_path(&with_empty), text.replacen(list, &format!("  \"tracks\": [],\n{list}"), 1).into_bytes());
    assert!(decode_documents(&with_empty).is_err());
    assert!(decode_documents(&saved).is_ok());
}

/// A thin track that crosses a pad off-center, with neither end on it, still overlaps its copper:
/// running from one net's pad across another net's pad 0.2 mm from its center is refused as a
/// short. Edge distance also decides the grazing and clear cases.
#[test]
fn a_track_crossing_a_pad_off_center_touches_it() {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    let (a, b) = {
        let f = view(&s).footprints().find(|f| f.pads.iter().all(|p| p.net.is_some()) && f.pads[0].net != f.pads[1].net).unwrap();
        (f.pads[0].center, f.pads[1].center)
    };
    // From inside pad `b`, 0.2 mm off its center line, straight across pad `a` and 1 mm beyond it.
    let offset = 200_000;
    let start = Point { x_nm: b.x_nm, y_nm: b.y_nm + offset };
    let beyond = Point { x_nm: a.x_nm + (a.x_nm - b.x_nm).signum() * 1_000_000, y_nm: a.y_nm + offset };
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let error = s
        .apply(ADD_TRACKS, &json!({"layer":front,"width_nm":100_000,"points":[start, beyond],"expected_revision":s.revision()}))
        .unwrap_err()
        .to_string();
    assert!(error.contains("would connect nets"), "an off-center crossing is a short: {error}");
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);

    let square =
        [Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 600_000, y_nm: 0 }, Point { x_nm: 600_000, y_nm: 600_000 }, Point { x_nm: 0, y_nm: 600_000 }];
    let crossing = Track {
        locked: false,
        id: Uuid::from_u128(1),
        layer: front,
        width_nm: 100_000,
        start: Point { x_nm: -1_000_000, y_nm: 500_000 },
        end: Point { x_nm: 2_000_000, y_nm: 500_000 },
    };
    let pad = PadContour::quadrilateral(square);
    let touches = |track: &Track| pad.overlaps_segment(track.start, track.end, track.width_nm as f64 / 2.);
    assert!(touches(&crossing), "crossing near an edge");
    let grazing = Track { start: Point { x_nm: -1_000_000, y_nm: 640_000 }, end: Point { x_nm: 2_000_000, y_nm: 640_000 }, ..crossing.clone() };
    assert!(touches(&grazing), "copper within half the width of an edge");
    let clear = Track { start: Point { x_nm: -1_000_000, y_nm: 700_000 }, end: Point { x_nm: 2_000_000, y_nm: 700_000 }, ..crossing };
    assert!(!touches(&clear), "copper clear of the land");
}

/// A via whose center sits just off a land still overlaps it when an edge is within its radius,
/// even though the land's center is farther away than the radius.
#[test]
fn a_via_overlapping_a_land_edge_touches_it() {
    let p = |x, y| Point { x_nm: x, y_nm: y };
    let pad = PadContour::quadrilateral([p(0, 0), p(600_000, 0), p(600_000, 600_000), p(0, 600_000)]);
    let touches = |at| pad.overlaps_segment(at, at, 300_000.);
    assert!(touches(p(300_000, 300_000)), "centered");
    assert!(touches(p(800_000, 300_000)), "center 0.2 mm off the edge, radius 0.3 mm");
    assert!(!touches(p(1_000_000, 300_000)), "clear of the land");
}

/// A refused route names where it joins two nets (#908): the segment that touches the other
/// net's copper, that obstacle, the layer and the point, so a client can fix that segment.
#[test]
fn a_refused_route_locates_the_segment_and_obstacle_that_join_two_nets() {
    let mut s = routed_fixture();
    let [front, back] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let (a, b, nets) = {
        let f = view(&s).footprints().find(|f| f.pads.iter().all(|p| p.net.is_some()) && f.pads[0].net != f.pads[1].net).unwrap();
        (f.pads[0].center, f.pads[1].center, [f.pads[0].net.clone().unwrap(), f.pads[1].net.clone().unwrap()])
    };
    // Net B reaches a via 4 mm below pad `b` through a front stub.
    let q = Point { x_nm: b.x_nm, y_nm: b.y_nm + 4_000_000 };
    route(&mut s, front, &[b, q]).unwrap();
    place_via(&mut s, q).unwrap();
    let via = view(&s).vias()[0].id;
    // Net A leaves pad `a` on front, drops to back at vertex 1, and its fourth segment (index 3)
    // runs through the via on back copper, clear of the front stub.
    let side = (b.x_nm - a.x_nm).signum();
    let (y, beyond) = (a.y_nm + 2_000_000, b.x_nm + 2_000_000 * side);
    let points = [
        a,
        Point { x_nm: a.x_nm, y_nm: y },
        Point { x_nm: beyond, y_nm: y },
        Point { x_nm: beyond, y_nm: q.y_nm },
        Point { x_nm: b.x_nm - 2_000_000 * side, y_nm: q.y_nm },
    ];
    let error = route_with_vias(&mut s, front, &points, &[(1, back)]).unwrap_err();
    assert!(error.to_string().starts_with("this track would connect nets"), "the message is unchanged: {error}");
    assert_eq!(error.code(), crate::error_codes::ErrorCode::InvalidParams);
    let details = error.details();
    assert_eq!(details["edited"]["kind"], "track", "{details}");
    assert_eq!(details["edited"]["segment"], 3, "{details}");
    assert_eq!(details["obstacle"], json!({"id": via.to_string(), "kind": "via"}), "{details}");
    assert_eq!(details["layer"], json!(back), "{details}");
    assert_eq!(details["at"], json!(q), "{details}");
    let mut named: Vec<String> = serde_json::from_value(details["nets"].clone()).unwrap();
    named.sort();
    let mut expected = nets.to_vec();
    expected.sort();
    assert_eq!(named, expected, "the two pads' nets: {details}");
    assert_eq!(
        error.to_string(),
        format!("this track would connect nets {} and {}", details["nets"][0].as_str().unwrap(), details["nets"][1].as_str().unwrap()),
        "message and details agree"
    );
}

/// A route whose final layer-change via alone reaches another net's copper names that via by
/// its route vertex.
#[test]
fn a_route_ending_on_a_via_names_its_vertex() {
    let mut s = routed_fixture();
    let [front, back] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let (a, b) = {
        let f = view(&s).footprints().find(|f| f.pads.iter().all(|p| p.net.is_some()) && f.pads[0].net != f.pads[1].net).unwrap();
        (f.pads[0].center, f.pads[1].center)
    };
    // Net B runs a front stub 4 mm below pad `b`, drops through a via and returns on back copper
    // to below pad `a`.
    let q = Point { x_nm: b.x_nm, y_nm: b.y_nm + 4_000_000 };
    let p = Point { x_nm: a.x_nm, y_nm: q.y_nm };
    route(&mut s, front, &[b, q]).unwrap();
    place_via(&mut s, q).unwrap();
    route(&mut s, back, &[q, p]).unwrap();
    let back_track = view(&s).tracks().iter().find(|t| t.layer == back).unwrap().id;
    // Net A runs on front copper only to `p` and changes to back there, so only its via touches.
    let error = route_with_vias(&mut s, front, &[a, p], &[(1, back)]).unwrap_err();
    let details = error.details();
    assert_eq!(details["edited"]["kind"], "via", "{details}");
    assert_eq!(details["edited"]["vertex"], 1, "{details}");
    assert_eq!(details["obstacle"], json!({"id": back_track.to_string(), "kind": "track"}), "{details}");
    assert_eq!(details["layer"], json!(back), "{details}");
}

/// A route that ends on another net's pad blames that pad, not its own previous segment.
#[test]
fn a_route_ending_on_another_nets_pad_names_that_pad() {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    let (owner, (first, a), (number, b)) = {
        let f = view(&s).footprints().find(|f| f.pads.iter().all(|p| p.net.is_some()) && f.pads[0].net != f.pads[1].net).unwrap();
        (f.id.clone(), (f.pads[0].number.clone(), f.pads[0].center), (f.pads[1].number.clone(), f.pads[1].center))
    };
    let error = route(&mut s, front, &detour(a, b)).unwrap_err();
    let details = error.details();
    assert_eq!(details["edited"]["segment"], 2, "the last segment reaches the pad: {details}");
    assert_eq!(details["obstacle"], json!({"id": format!("{owner}:{number}"), "kind": "pad"}), "{details}");
    assert_eq!(details["layer"], json!(front), "{details}");

    // One straight segment meets its starting pad first, whichever pad that is.
    for (from, to, far) in [(a, b, &number), (b, a, &first)] {
        let details = route(&mut s, front, &[from, to]).unwrap_err().details();
        assert_eq!(details["edited"]["segment"], 0, "{details}");
        assert_eq!(details["obstacle"]["id"], format!("{owner}:{far}"), "the far pad is the obstacle: {details}");
    }
}

/// A route that starts on the end of a long net-A track meets that track before another net's
/// pad, even where the track's middle lies beyond the pad along the route.
#[test]
fn a_route_meets_the_track_it_starts_on_before_a_pad() {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    let (owner, a, (number, b)) = {
        let f = view(&s).footprints().find(|f| f.pads.iter().all(|p| p.net.is_some()) && f.pads[0].net != f.pads[1].net).unwrap();
        (f.id.clone(), f.pads[0].center, (f.pads[1].number.clone(), f.pads[1].center))
    };
    let side = (b.x_nm - a.x_nm).signum();
    let p = |x: i64, y: i64| Point { x_nm: x, y_nm: y };
    // Net A runs down from pad `a`, back 6 mm and diagonally up to `d`, 2 mm beyond pad `b`.
    let d = p(b.x_nm + 2_000_000 * side, b.y_nm);
    let corner = p(a.x_nm - 6_000_000 * side, a.y_nm + 3_000_000);
    route(&mut s, front, &[a, p(a.x_nm, a.y_nm + 3_000_000), corner, d]).unwrap();
    let error = route(&mut s, front, &[d, p(a.x_nm - 3_000_000 * side, d.y_nm)]).unwrap_err();
    let details = error.details();
    assert_eq!(details["obstacle"], json!({"id": format!("{owner}:{number}"), "kind": "pad"}), "pad `b` is met first: {details}");
}

/// A track that crosses a pad with both ends outside its land joins that pad's copper island, and
/// leaves other pads out of it. A crossing like that over pads on two different nets is refused.
#[test]
fn a_track_crossing_a_pad_with_both_ends_outside_joins_its_island() {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    let (footprint, a, b) = {
        let f = view(&s).footprints().find(|f| f.pads.iter().all(|p| p.net.is_some()) && f.pads[0].net != f.pads[1].net).unwrap();
        (f.id.clone(), (f.pads[0].number.clone(), f.pads[0].center), (f.pads[1].number.clone(), f.pads[1].center))
    };
    // Vertical, 0.2 mm off the center of pad `a`, starting and ending 1 mm outside its 0.6 mm land.
    let x = a.1.x_nm + (a.1.x_nm - b.1.x_nm).signum() * 200_000;
    let crossing = [Point { x_nm: x, y_nm: a.1.y_nm - 1_000_000 }, Point { x_nm: x, y_nm: a.1.y_nm + 1_000_000 }];
    s.apply(ADD_TRACKS, &json!({"layer":front,"width_nm":100_000,"points":crossing,"expected_revision":s.revision()})).unwrap();
    let track = view(&s).tracks()[0].id;
    let copper = view(&s).copper().unwrap();
    assert_eq!(copper.pads[&(footprint.clone(), a.0.clone())], copper.tracks[&track], "the crossed pad joins the track's island");
    assert_ne!(copper.pads[&(footprint.clone(), b.0.clone())], copper.tracks[&track], "the neighboring pad stays separate");

    // Horizontal, 0.2 mm off both pad centers, starting and ending 1 mm outside the pair.
    let (left, right) = if a.1.x_nm < b.1.x_nm { (a.1, b.1) } else { (b.1, a.1) };
    let y = a.1.y_nm + 200_000;
    let across = [Point { x_nm: left.x_nm - 1_000_000, y_nm: y }, Point { x_nm: right.x_nm + 1_000_000, y_nm: y }];
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let error =
        s.apply(ADD_TRACKS, &json!({"layer":front,"width_nm":100_000,"points":across,"expected_revision":s.revision()})).unwrap_err().to_string();
    assert!(error.contains("would connect nets"), "crossing two nets' pads is a short: {error}");
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// Current boards save with or without vias under the same header. Historical format 12 rejects
/// vias, and format 13 requires them.
#[test]
fn vias_use_board_format_13_and_format_12_stays_tracks_only() {
    let mut s = routed_fixture();
    let [front, back] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let y = 20_000_000;
    route(&mut s, front, &[Point { x_nm: 0, y_nm: y }, Point { x_nm: 2_000_000, y_nm: y }]).unwrap();
    let tracks_only = encode_documents(s.snapshot().unwrap()).unwrap();
    let text = String::from_utf8(tracks_only[&crate::persistence::test_board_path(&tracks_only)].clone()).unwrap();
    assert!(text.contains(crate::persistence::CURRENT_BOARD_FORMAT) && !text.contains("\"vias\""), "{text}");

    route_with_vias(&mut s, front, &[Point { x_nm: 4_000_000, y_nm: y }, Point { x_nm: 6_000_000, y_nm: y }], &[(1, back)]).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let text = String::from_utf8(saved[&crate::persistence::test_board_path(&saved)].clone()).unwrap();
    assert!(text.contains(crate::persistence::CURRENT_BOARD_FORMAT), "{text}");
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    let mut as_12 = saved.clone();
    as_12.insert(
        crate::persistence::test_board_path(&as_12),
        text.replace(crate::persistence::CURRENT_BOARD_FORMAT, "pcbcraft-board/12").into_bytes(),
    );
    assert!(decode_documents(&as_12).is_err(), "format 12 rejects vias");

    // Format 13 may carry vias alone, and requires at least one.
    let tracks: Vec<_> = view(&s).tracks().iter().map(|track| track.id).collect();
    s.apply(DELETE_TRACKS, &json!({"tracks":tracks,"expected_revision":s.revision()})).unwrap();
    let vias_only = encode_documents(s.snapshot().unwrap()).unwrap();
    let text = String::from_utf8(vias_only[&crate::persistence::test_board_path(&vias_only)].clone()).unwrap();
    assert!(text.contains(crate::persistence::CURRENT_BOARD_FORMAT) && !text.contains("\"tracks\""), "{text}");
    assert_eq!(encode_documents(decode_documents(&vias_only).unwrap()).unwrap(), vias_only);
    let start = text.find("  \"vias\": [").unwrap();
    let end = start + text[start..].find("  ],\n").unwrap() + "  ],\n".len();
    let mut no_vias = vias_only.clone();
    let missing = format!("{}{}", &text[..start], &text[end..]).replace(crate::persistence::CURRENT_BOARD_FORMAT, "pcbcraft-board/13");
    no_vias.insert(crate::persistence::test_board_path(&no_vias), missing.into_bytes());
    assert!(decode_documents(&no_vias).is_err(), "format 13 requires vias");
}

fn place_via(session: &mut Session, at: Point) -> Result<u64, CommandError> {
    session.apply(
        ADD_VIA,
        &json!({"at":at,"via_diameter_nm":DEFAULT_VIA_DIAMETER_NM,"via_drill_nm":DEFAULT_VIA_DRILL_NM,"expected_revision":session.revision()}),
    )
}

/// A standalone via is one undoable edit and survives saving. A second via on the same spot,
/// a via whose pad would join two nets' pads, an invalid size or a stale revision is refused.
#[test]
fn standalone_vias_place_undo_and_refuse_shorts() {
    let mut s = routed_fixture();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let at = Point { x_nm: 0, y_nm: 20_000_000 };
    let revision = s.revision();
    place_via(&mut s, at).unwrap();
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(view(&s).vias().iter().map(|via| via.at).collect::<Vec<_>>(), vec![at]);
    assert!(
        String::from_utf8(encode_documents(s.snapshot().unwrap()).unwrap()[&s.project().unwrap().board_document_path().unwrap()].clone())
            .unwrap()
            .contains(crate::persistence::CURRENT_BOARD_FORMAT)
    );
    let revision = s.revision();
    assert!(place_via(&mut s, at).is_err(), "one via per position");
    // A 0.6 mm pad between two 0402 lands 1.05 mm apart (0.45 mm gap) touches both.
    let (a, b) = {
        let f = view(&s).footprints().find(|f| f.pads.iter().all(|p| p.net.is_some()) && f.pads[0].net != f.pads[1].net).unwrap();
        (f.pads[0].center, f.pads[1].center)
    };
    let between = Point { x_nm: (a.x_nm + b.x_nm) / 2, y_nm: a.y_nm };
    assert!(place_via(&mut s, between).unwrap_err().to_string().contains("would connect nets"));
    assert!(
        s.apply(
            ADD_VIA,
            &json!({"at":Point { x_nm: 9_000_000, y_nm: 20_000_000 },"via_diameter_nm":300_000,"via_drill_nm":300_000,"expected_revision":revision})
        )
        .is_err(),
        "the drill must be smaller than the pad"
    );
    assert!(s.apply(ADD_VIA, &json!({"at":at,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":revision - 1})).is_err());
    assert_eq!(s.revision(), revision);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// Moving tracks and vias shifts exactly the named items in one edit, keeping sizes and layers.
/// A move that lands copper on another net's pad is refused whole, a zero move changes nothing,
/// and empty or unknown targets are refused.
#[test]
fn moving_tracks_and_vias_is_one_checked_edit() {
    let mut s = routed_fixture();
    let [front, back] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let y = 20_000_000;
    route_with_vias(
        &mut s,
        front,
        &[Point { x_nm: 0, y_nm: y }, Point { x_nm: 2_000_000, y_nm: y }, Point { x_nm: 4_000_000, y_nm: y }],
        &[(1, back)],
    )
    .unwrap();
    let before: Vec<_> = view(&s).tracks().to_vec();
    let via = view(&s).vias()[0].clone();
    let moved = before[0].id;
    let revision = s.revision();
    s.apply(MOVE_TRACKS, &json!({"tracks":[moved],"vias":[via.id],"dx_nm":1_000_000,"dy_nm":-500_000,"expected_revision":revision})).unwrap();
    assert_eq!(s.revision(), revision + 1);
    let after = view(&s).tracks().iter().find(|t| t.id == moved).unwrap().clone();
    let original = before.iter().find(|t| t.id == moved).unwrap();
    assert_eq!(after.start, Point { x_nm: original.start.x_nm + 1_000_000, y_nm: original.start.y_nm - 500_000 });
    assert_eq!((after.layer, after.width_nm), (original.layer, original.width_nm));
    assert_eq!(view(&s).vias()[0].at, Point { x_nm: via.at.x_nm + 1_000_000, y_nm: via.at.y_nm - 500_000 });
    let other = before.iter().find(|t| t.id != moved).unwrap();
    assert_eq!(view(&s).tracks().iter().find(|t| t.id == other.id).unwrap(), other, "unnamed copper stays put");

    let revision = s.revision();
    s.apply(MOVE_TRACKS, &json!({"tracks":[moved],"dx_nm":0,"dy_nm":0,"expected_revision":revision})).unwrap();
    assert_eq!(s.revision(), revision, "a zero move is not an edit");
    assert!(s.apply(MOVE_TRACKS, &json!({"dx_nm":1,"dy_nm":0,"expected_revision":revision})).is_err());
    assert!(s.apply(MOVE_TRACKS, &json!({"tracks":[Uuid::from_u128(4)],"dx_nm":1,"dy_nm":0,"expected_revision":revision})).is_err());

    // Drop a short stub onto a pad of each of two nets: refused, board unchanged.
    let (a, b) = {
        let f = view(&s).footprints().find(|f| f.pads.iter().all(|p| p.net.is_some()) && f.pads[0].net != f.pads[1].net).unwrap();
        (f.pads[0].center, f.pads[1].center)
    };
    route(&mut s, front, &[Point { x_nm: 0, y_nm: 30_000_000 }, Point { x_nm: b.x_nm - a.x_nm, y_nm: 30_000_000 }]).unwrap();
    let stub = view(&s).tracks().iter().find(|t| t.start.y_nm == 30_000_000).unwrap().id;
    let bytes = encode_documents(s.snapshot().unwrap()).unwrap();
    let error = s
        .apply(MOVE_TRACKS, &json!({"tracks":[stub],"dx_nm":a.x_nm,"dy_nm":a.y_nm - 30_000_000,"expected_revision":s.revision()}))
        .unwrap_err()
        .to_string();
    assert!(error.contains("would connect nets"), "{error}");
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
}

/// Width and via size edits change only the named items; widening copper into another net is
/// refused, and an unchanged size is not an edit.
#[test]
fn track_width_and_via_size_edits_are_checked() {
    let mut s = routed_fixture();
    let [front, back] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let y = 20_000_000;
    route_with_vias(
        &mut s,
        front,
        &[Point { x_nm: 0, y_nm: y }, Point { x_nm: 2_000_000, y_nm: y }, Point { x_nm: 4_000_000, y_nm: y }],
        &[(1, back)],
    )
    .unwrap();
    let tracks: Vec<_> = view(&s).tracks().iter().map(|t| t.id).collect();
    let via = view(&s).vias()[0].id;
    s.apply(SET_TRACK_WIDTH, &json!({"tracks":[tracks[0]],"width_nm":400_000,"expected_revision":s.revision()})).unwrap();
    assert_eq!(view(&s).tracks().iter().find(|t| t.id == tracks[0]).unwrap().width_nm, 400_000);
    assert_eq!(view(&s).tracks().iter().find(|t| t.id == tracks[1]).unwrap().width_nm, DEFAULT_WIDTH_NM);
    let revision = s.revision();
    s.apply(SET_TRACK_WIDTH, &json!({"tracks":[tracks[0]],"width_nm":400_000,"expected_revision":revision})).unwrap();
    assert_eq!(s.revision(), revision, "an unchanged width is not an edit");
    s.apply(SET_VIA_SIZE, &json!({"vias":[via],"via_diameter_nm":800_000,"via_drill_nm":400_000,"expected_revision":revision})).unwrap();
    assert_eq!((view(&s).vias()[0].diameter_nm, view(&s).vias()[0].drill_nm), (800_000, 400_000));
    let revision = s.revision();
    assert!(s.apply(SET_VIA_SIZE, &json!({"vias":[via],"via_diameter_nm":400_000,"via_drill_nm":400_000,"expected_revision":revision})).is_err());
    assert!(s.apply(SET_TRACK_WIDTH, &json!({"tracks":[],"width_nm":400_000,"expected_revision":revision})).is_err());

    // A thin track through the 0.45 mm gap between two nets' 0402 lands clears both; at 0.6 mm
    // wide its copper reaches both lands, so the widening is refused whole.
    let (a, b) = {
        let f = view(&s).footprints().find(|f| f.pads.iter().all(|p| p.net.is_some()) && f.pads[0].net != f.pads[1].net).unwrap();
        (f.pads[0].center, f.pads[1].center)
    };
    let x = (a.x_nm + b.x_nm) / 2;
    s.apply(
        ADD_TRACKS,
        &json!({"layer":front,"width_nm":100_000,"points":[{"x_nm":x,"y_nm":a.y_nm - 2_000_000},{"x_nm":x,"y_nm":a.y_nm + 2_000_000}],"expected_revision":s.revision()}),
    )
    .unwrap();
    let thin = view(&s).tracks().iter().find(|t| t.start.x_nm == x && t.end.x_nm == x).unwrap().id;
    let bytes = encode_documents(s.snapshot().unwrap()).unwrap();
    let error = s.apply(SET_TRACK_WIDTH, &json!({"tracks":[thin],"width_nm":600_000,"expected_revision":s.revision()})).unwrap_err().to_string();
    assert!(error.contains("would connect nets"), "{error}");
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
}

/// Routed copper takes the net of the pads it reaches; floating copper has none.
#[test]
fn copper_nets_follow_the_pads_they_reach() {
    let mut s = routed_fixture();
    let line = view(&s).ratsnest().unwrap().lines[0].clone();
    let front = copper_layers(&s)[0];
    let (a, b) = (line.from.position, line.to.position);
    let y = a.y_nm.max(b.y_nm) + 2_000_000;
    route(&mut s, front, &[a, Point { x_nm: a.x_nm, y_nm: y }, Point { x_nm: b.x_nm, y_nm: y }, b]).unwrap();
    route(&mut s, front, &[Point { x_nm: 0, y_nm: 30_000_000 }, Point { x_nm: 2_000_000, y_nm: 30_000_000 }]).unwrap();
    let net = view(&s).footprints().flat_map(|f| f.pads).find(|p| p.center == a).unwrap().net.unwrap();
    let nets = view(&s).copper_nets().unwrap();
    let routed: Vec<_> = view(&s).tracks().iter().filter(|t| t.start.y_nm != 30_000_000).map(|t| t.id).collect();
    assert_eq!(routed.len(), 3);
    assert!(routed.iter().all(|id| nets.get(id) == Some(&net)), "{nets:?}");
    let floating = view(&s).tracks().iter().find(|t| t.start.y_nm == 30_000_000).unwrap().id;
    assert!(!nets.contains_key(&floating));
}

/// Reshaping sets new ends for several segments in one edit, keeping layer and width; collapsed,
/// repeated or unknown segments, and reshapes that short two nets, change nothing.
#[test]
fn reshaping_moves_segment_ends_in_one_checked_edit() {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    let y = 20_000_000;
    let p = |x| Point { x_nm: x, y_nm: y };
    route(&mut s, front, &[p(0), p(2_000_000), p(4_000_000), p(6_000_000)]).unwrap();
    let find = |s: &Session, start: Point| view(s).tracks().iter().find(|t| t.start == start).unwrap().clone();
    let (first, middle, last) = (find(&s, p(0)), find(&s, p(2_000_000)), find(&s, p(4_000_000)));
    let lifted = |x| Point { x_nm: x, y_nm: y - 1_000_000 };
    let revision = s.revision();
    let reshape = json!([
        {"track":first.id,"start":first.start,"end":lifted(2_000_000)},
        {"track":middle.id,"start":lifted(2_000_000),"end":lifted(4_000_000)},
        {"track":last.id,"start":lifted(4_000_000),"end":last.end},
    ]);
    s.apply(RESHAPE_TRACKS, &json!({"tracks":reshape,"expected_revision":revision})).unwrap();
    assert_eq!(s.revision(), revision + 1);
    let after = view(&s).tracks().iter().find(|t| t.id == middle.id).unwrap().clone();
    assert_eq!((after.start, after.end, after.layer, after.width_nm), (lifted(2_000_000), lifted(4_000_000), middle.layer, middle.width_nm));
    let revision = s.revision();
    for tracks in [
        json!([{"track":middle.id,"start":lifted(2_000_000),"end":lifted(2_000_000)}]),
        json!([{"track":middle.id,"start":p(0),"end":p(1)},{"track":middle.id,"start":p(0),"end":p(2)}]),
        json!([{"track":Uuid::from_u128(5),"start":p(0),"end":p(1)}]),
    ] {
        assert!(s.apply(RESHAPE_TRACKS, &json!({"tracks":tracks,"expected_revision":revision})).is_err(), "{tracks}");
    }
    let (a, b) = {
        let f = view(&s).footprints().find(|f| f.pads.iter().all(|p| p.net.is_some()) && f.pads[0].net != f.pads[1].net).unwrap();
        (f.pads[0].center, f.pads[1].center)
    };
    let error =
        s.apply(RESHAPE_TRACKS, &json!({"tracks":[{"track":middle.id,"start":a,"end":b}],"expected_revision":revision})).unwrap_err().to_string();
    assert!(error.contains("would connect nets"), "{error}");
    assert_eq!(s.revision(), revision);
}

/// A pad edit whose footprint's other pad already sits in a shorted island still names the
/// edited pad's new contact, rather than giving up on the older short it did not cause.
#[test]
fn a_pad_edit_beside_an_existing_short_names_its_own_contact() {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    // Pads sit on y = 2 mm: footprint-11 at x = -0.525 (Net-0002) and 0.525 (ACCEPTED) mm,
    // footprint-8 at x = 7.475 (Net-0002) and 8.525 (ACCEPTED) mm.
    let pad = |footprint: &str, number: &str| {
        view(&s).footprints().find(|f| f.id == footprint).unwrap().pads.into_iter().find(|p| p.number == number).unwrap()
    };
    let (p8_1, p8_2, p11_1, p11_2) = (pad("footprint-8", "1"), pad("footprint-8", "2"), pad("footprint-11", "1"), pad("footprint-11", "2"));
    assert!(p8_1.net != p8_2.net && p11_1.net == p8_1.net && p11_2.net == p8_2.net, "fixture nets");
    let mm = |x: f64, y: f64| Point { x_nm: (x * 1e6) as i64, y_nm: (y * 1e6) as i64 };
    let path = |points: &[Point], first: u128| -> Vec<Track> {
        points
            .windows(2)
            .enumerate()
            .map(|(i, w)| Track { id: Uuid::from_u128(first + i as u128), locked: false, layer: front, width_nm: 200_000, start: w[0], end: w[1] })
            .collect()
    };
    let mut next = s.project().unwrap().clone();
    let tracks = &mut std::sync::Arc::make_mut(&mut next.board).tracks;
    // An older board's short: footprint-8 pad 1 runs below the row to footprint-11 pad 2.
    tracks.extend(path(&[p8_1.center, mm(7.475, 6.), mm(0.525, 6.), p11_2.center], 0x900));
    // Footprint-11 pad 1 runs above the row and stops 1.4 mm above footprint-8 pad 2.
    let stub = [p11_1.center, mm(-0.525, -3.), mm(8.525, -3.), mm(8.525, 0.2)];
    tracks.extend(path(&stub, 0x910));
    s.change(next).unwrap();

    let mut properties = view(&s).pad_properties("footprint-8", "2").unwrap().effective.clone();
    properties.height_nm = 4_000_000;
    let error = s
        .apply(
            crate::board::padstack::SET_PAD_PROPERTIES,
            &json!({"footprint":"footprint-8","pad":"2","properties":properties,"expected_revision":s.revision()}),
        )
        .unwrap_err();
    let details = error.details();
    assert_eq!(details["edited"], json!({"id": "footprint-8:2", "kind": "pad"}), "{details}");
    assert_eq!(details["obstacle"], json!({"id": Uuid::from_u128(0x912).to_string(), "kind": "track"}), "{details}");
}
