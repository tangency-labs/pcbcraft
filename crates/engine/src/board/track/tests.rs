use super::*;
use crate::{
    INITIALIZE_BOARD_SETUP,
    persistence::{decode_documents, encode_documents},
};
use serde_json::json;

/// A 101-segment board, built through the same commands as a routed editor board.
fn property_fixture() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
    let points: Vec<_> = (0..=101).map(|i| Point { x_nm: i * 1_000_000, y_nm: 0 }).collect();
    let layer = copper_layers(&session)[0];
    route(&mut session, layer, &points).unwrap();
    session.open_snapshot(session.snapshot().unwrap());
    session
}

/// Resizing 100 of 101 addressed segments publishes one undo entry and restores the native
/// archive hash on Undo. Geometry, UUIDs and the one unselected segment stay untouched.
#[test]
fn set_property_changes_exactly_one_hundred_tracks_and_undo_restores_saved_hash() {
    use crate::persistence::encode_packed;
    use sha2::{Digest, Sha256};

    let mut session = property_fixture();
    let before = view(&session).tracks().to_vec();
    let archive = encode_packed(session.snapshot().unwrap()).unwrap();
    let hash = Sha256::digest(&archive);
    let board = view(&session).target.board;
    let ids: Vec<_> = before.iter().take(100).map(|track| track.id).collect();
    assert_eq!(ids.len(), 100);
    assert_eq!(before.len(), 101);
    let revision = session.revision();
    let value = DEFAULT_WIDTH_NM + 50_000;
    let params = json!({"board":board,"ids":ids,"property":WIDTH_PROPERTY,"value":value,"expected_revision":revision});
    assert_eq!(session.apply(SET_PROPERTY, &params).unwrap(), revision + 1);
    let after = view(&session).tracks();
    assert_eq!(before.len(), after.len());
    for (index, (old, new)) in before.iter().zip(after).enumerate() {
        let mut expected = old.clone();
        if index < 100 {
            expected.width_nm = value;
        }
        assert_eq!(&expected, new);
    }
    assert_eq!(session.undo.len(), 1);
    session.apply("edit.undo", &Value::Null).unwrap();
    let restored = encode_packed(session.snapshot().unwrap()).unwrap();
    assert_eq!(Sha256::digest(&restored), hash);
    assert_eq!(restored, archive);
    assert!(!session.available("edit.undo"));
}

/// Catalog/type failures, incorrect target IDs and the shared lock check all reject
/// the whole batch. The deferred copper job uses the same preparation as `apply`.
#[test]
fn set_property_refuses_bad_targets_values_and_locked_tracks_atomically() {
    use crate::error_codes::ErrorCode;

    let mut session = property_fixture();
    let tracks = view(&session).tracks();
    let [first, second] = [tracks[0].id, tracks[1].id];
    session.apply(ADD_VIA, &json!({"at":{"x_nm":0,"y_nm":5_000_000},"expected_revision":session.revision()})).unwrap();
    let via = view(&session).vias()[0].id;
    session.open_snapshot(session.snapshot().unwrap());
    session
        .apply(
            SET_COPPER_LOCKED,
            &json!({"board":view(&session).target.board,"tracks":[second],"locked":true,"expected_revision":session.revision()}),
        )
        .unwrap();
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let params = json!({"ids":[first,second],"property":WIDTH_PROPERTY,"value":DEFAULT_WIDTH_NM+50_000,"expected_revision":revision});
    let mut job = session.prepare_copper_edit(SET_PROPERTY, &params).unwrap();
    while !job.step(8) {}
    let refusal = job.take_result().err().unwrap();
    assert!(refusal.to_string().contains("locked"));
    assert_eq!(refusal, session.apply(SET_PROPERTY, &params).unwrap_err());

    for (key, value, code, reason) in [
        ("ids", json!([first, first]), ErrorCode::InvalidParams, "unique non-nil track UUIDs"),
        ("ids", json!([first, first.simple().to_string()]), ErrorCode::InvalidParams, "existing board items"),
        ("ids", json!([first, Uuid::from_u128(1)]), ErrorCode::InvalidParams, "existing board items"),
        ("ids", json!([first, via]), ErrorCode::InvalidParams, "existing board items"),
        ("ids", json!([]), ErrorCode::InvalidParams, "unique non-nil track UUIDs"),
        ("board", json!(Uuid::from_u128(1)), ErrorCode::NotFound, "unknown board ID"),
        ("property", json!("length_nm"), ErrorCode::InvalidParams, "supported property"),
        ("value", json!("300000"), ErrorCode::InvalidParams, "must be a track width"),
        ("value", json!(MIN_WIDTH_NM - 1), ErrorCode::InvalidParams, "must be a track width"),
        ("value", json!(MAX_WIDTH_NM + 1), ErrorCode::InvalidParams, "must be a track width"),
        ("expected_revision", json!(revision - 1), ErrorCode::StaleRevision, "revision"),
    ] {
        let mut invalid = params.clone();
        invalid[key] = value;
        let refusal = session.apply(SET_PROPERTY, &invalid).unwrap_err();
        assert_eq!(refusal.code(), code, "{invalid}: {refusal}");
        assert!(refusal.to_string().contains(reason), "{invalid}: {refusal}");
        assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(session.revision(), revision);
        assert_eq!(session.undo.len(), 1);
        assert!(session.redo.is_empty());
    }
}

/// Catalog limits cover selection size, width and the optional caller cap.
#[test]
fn set_property_catalog_accepts_track_limits_and_refuses_the_next_id() -> Result<(), Box<dyn std::error::Error>> {
    let command = crate::command(SET_PROPERTY).ok_or("missing property command")?;
    let ids: Vec<_> = (1..=MAX_TRACKS as u128).map(Uuid::from_u128).collect();
    let mut params = json!({"ids":ids,"property":WIDTH_PROPERTY,"value":MIN_WIDTH_NM,"expected_revision":0});
    crate::check_params(command, &params)?;
    params["value"] = json!(MAX_WIDTH_NM);
    crate::check_params(command, &params)?;
    for (cap, valid) in [(json!(0), true), (json!(MAX_TRACKS), true), (json!(-1), false), (json!(MAX_TRACKS + 1), false), (json!(1.5), false)] {
        params["max_objects"] = cap;
        let result = crate::check_params(command, &params);
        if valid {
            result?;
        } else {
            let refusal = result.unwrap_err();
            assert_eq!(refusal.code(), crate::error_codes::ErrorCode::InvalidParams);
            assert!(refusal.to_string().contains("`max_objects` must be a nonnegative integer within the board track limit"), "{refusal}");
        }
    }
    params["max_objects"] = json!(MAX_TRACKS);
    params["ids"].as_array_mut().ok_or("missing IDs array")?.push(json!(Uuid::from_u128(MAX_TRACKS as u128 + 1)));
    let refusal = crate::check_params(command, &params).unwrap_err();
    assert!(refusal.to_string().contains(&format!("at most {MAX_TRACKS} IDs")), "{refusal}");
    Ok(())
}

/// A cap counts already-correct tracks; refusal and a repeated edit leave revision and history alone.
#[test]
fn set_property_counts_noops_and_caps_the_full_selection() -> Result<(), Box<dyn std::error::Error>> {
    use crate::{error_codes::ErrorCode, persistence::encode_packed};

    let mut session = property_fixture();
    let ids: Vec<_> = view(&session).tracks().iter().take(51).map(|track| track.id).collect();
    let first = ids.first().ok_or("fixture has no tracks")?;
    let value = DEFAULT_WIDTH_NM + 50_000;
    session.apply(SET_TRACK_WIDTH, &json!({"tracks":[first],"width_nm":value,"expected_revision":session.revision()}))?;
    let snapshot = session.snapshot().ok_or("missing edited project")?;
    let before = encode_packed(snapshot.clone())?;
    let revision = session.revision();
    let mut params = json!({"ids":ids,"property":WIDTH_PROPERTY,"value":value,"max_objects":50,"expected_revision":revision});
    let refusal = session.execute_set_property(&params, false).unwrap_err();
    assert_eq!(refusal.code(), ErrorCode::CapExceeded);
    assert_eq!(refusal.details(), json!({"matched":51,"changed":0,"already_ok":0,"refused":51,"max_objects":50}));
    assert_eq!(session.revision(), revision);
    assert_eq!(session.undo.len(), 1);
    let refused_snapshot = session.snapshot().ok_or("refusal closed project")?;
    assert!(std::sync::Arc::ptr_eq(&snapshot, &refused_snapshot));
    assert_eq!(encode_packed(refused_snapshot)?, before);

    params["max_objects"] = json!(51);
    let result = session.execute_set_property(&params, false)?;
    assert_eq!(result, json!({"revision":revision+1,"property_edit":{"matched":51,"changed":50,"already_ok":1,"refused":0}}));
    let changed_snapshot = session.snapshot().ok_or("missing changed project")?;
    params["expected_revision"] = json!(revision + 1);
    let mut job = session.prepare_copper_edit(SET_PROPERTY, &params)?;
    while !job.step(32) {}
    let prepared = job.take_result()?.ok_or("missing prepared edit")?;
    assert!(!prepared.is_effectful());
    let (current, report) = session.commit_copper_edit_with_report(prepared)?;
    let no_op = session.prepared_edit_reply(SET_PROPERTY, current, report, false);
    assert_eq!(no_op, json!({"revision":revision+1,"property_edit":{"matched":51,"changed":0,"already_ok":51,"refused":0}}));
    assert_eq!(session.execute_set_property(&params, false)?, no_op);
    assert_eq!(session.undo.len(), 2);
    assert!(std::sync::Arc::ptr_eq(&changed_snapshot, &session.snapshot().ok_or("no-op closed project")?));
    Ok(())
}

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
            asymmetric_drill: None,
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

/// Three placed 0402 resistors whose first terminals share the accepted net ACCEPTED and whose
/// last two share a second net, on a two-layer board with an accepted baseline. Built through
/// the shared production commands.
pub(crate) fn routed_fixture() -> Session {
    let mut session = super::super::ratsnest::tests::fixture();
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| symbol.id()).collect();
    session
        .apply(
            crate::CONNECT_PINS,
            &json!({"from":{"symbol":symbols[1],"terminal":"2"},"to":{"symbol":symbols[2],"terminal":"2"},"expected_revision":session.revision()}),
        )
        .unwrap();
    session
        .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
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
