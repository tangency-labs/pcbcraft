use super::*;
use crate::{
    INITIALIZE_BOARD_SETUP,
    board::track::tests::{copper_layers, view},
    persistence::{decode_documents, encode_documents},
};

const MM: i64 = 1_000_000;
fn p(x: i64, y: i64) -> Point {
    Point { x_nm: x, y_nm: y }
}

/// Build an original empty two-layer board through authoritative commands.
fn fixture() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    s
}
fn params(s: &Session) -> Value {
    json!({"board":view(s).target.board,"expected_revision":s.revision(),"layer":copper_layers(s)[0],
        "start":p(10*MM,10*MM),"tangent":p(11*MM,10*MM),"toward":p(15*MM,15*MM),"radius_nm":5*MM,"width_nm":250_000})
}

/// Quarter and half circles retain radius, direction and outgoing tangent; arbitrary directions
/// stay within the documented rounding tolerance and satisfy native radial validation.
#[test]
fn radius_geometry_preserves_requested_radius_and_tangent() {
    for clockwise in [false, true] {
        for (dx, dy) in [(MM, 0), (0, MM), (MM, MM), (-2 * MM, MM)] {
            let start = p(20 * MM, 20 * MM);
            let spec = Spec {
                start,
                tangent: p(start.x_nm + dx, start.y_nm + dy),
                toward: p(40 * MM, 30 * MM),
                radius_nm: 5 * MM,
                clockwise,
                layer: Uuid::from_u128(2),
                width_nm: 250_000,
            };
            let arc = geometry(spec, Uuid::from_u128(3)).unwrap();
            arc.validate().unwrap();
            let g = super::super::arc::geometry::ArcGeometry::from_track(&arc).unwrap();
            assert!((g.radius() - 5. * MM as f64).abs() <= 1.);
            let normal = ((start.x_nm - arc.center.x_nm) as f64, (start.y_nm - arc.center.y_nm) as f64);
            assert!((normal.0 * dx as f64 + normal.1 * dy as f64).abs() / (dx as f64).hypot(dy as f64) <= 1.);
            assert_eq!(arc.direction, if clockwise { Direction::Clockwise } else { Direction::Counterclockwise });
        }
    }
}

/// Dry run, authored output, Undo/Redo and codec round trips preserve true circular copper.
#[test]
fn radius_route_dry_run_commit_history_and_reopen() {
    let mut s = fixture();
    let mut request = params(&s);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    request["dry_run"] = json!(true);
    let preview = s.execute(ROUTE_RADIUS, &request).unwrap();
    assert_eq!(s.revision(), revision);
    assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap());
    assert_eq!(preview["radius_route"]["arc"]["center"], json!(p(10 * MM, 15 * MM)));
    assert_eq!(preview["radius_route"]["arc"]["end"], json!(p(15 * MM, 15 * MM)));
    request["dry_run"] = json!(false);
    let committed = s.execute(ROUTE_RADIUS, &request).unwrap();
    assert_eq!(view(&s).arc_tracks().len(), 1);
    assert_eq!(committed["radius_route"]["arc"]["start"], preview["radius_route"]["arc"]["start"]);
    let after = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&after).unwrap()).unwrap(), after);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);
}

/// Whole-sweep collisions and edge violations refuse atomically. The obstacle is away from
/// both endpoints so a chord-only check would miss it.
#[test]
fn radius_route_checks_sweep_clearance_and_edge() {
    let mut s = fixture();
    s.apply(crate::ADD_VIA, &json!({"at":p(13_535_534,11_464_466),"expected_revision":s.revision()})).unwrap();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(s.execute(ROUTE_RADIUS, &params(&s)).is_err());
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    let mut edge = fixture();
    crate::board::drc::tests::outline_square(&mut edge, 0, 0, 12);
    let before = encode_documents(edge.snapshot().unwrap()).unwrap();
    assert!(edge.execute(ROUTE_RADIUS, &params(&edge)).is_err());
    assert_eq!(encode_documents(edge.snapshot().unwrap()).unwrap(), before);
}

/// Canceling or superseding prepared work cannot publish an arc onto a later source revision.
#[test]
fn radius_route_preparation_cancel_and_stale_publication() {
    let mut s = fixture();
    let request = params(&s);
    let mut canceled = s.prepare_copper_edit(ROUTE_RADIUS, &request).unwrap();
    canceled.cancellation().store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(canceled.step(1));
    assert!(canceled.take_result().unwrap().is_none());
    let mut job = s.prepare_copper_edit(ROUTE_RADIUS, &request).unwrap();
    for _ in 0..10000 {
        if job.step(1) {
            break;
        }
    }
    let edit = job.take_result().unwrap().unwrap();
    s.apply("project.rename", &json!({"name":"Concurrent edit"})).unwrap();
    assert!(s.commit_copper_edit(edit).is_err());
    assert!(view(&s).arc_tracks().is_empty());
}

/// Radius routing preserves the existing refusal for combining arcs with active teardrop
/// intents; the same guard applies to dry runs, leaving all authored state unchanged.
#[test]
fn radius_route_refuses_active_teardrops() {
    use crate::board::teardrop::{EDIT_TEARDROPS, Length, Parameters, Record, ViaTeardrop};
    let mut s = fixture();
    crate::board::drc::tests::outline_square(&mut s, -5, -5, 50);
    s.apply(crate::ADD_VIA, &json!({"at":p(0,20*MM),"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();
    s.apply(
        crate::ADD_TRACKS,
        &json!({"layer":copper_layers(&s)[0],"width_nm":100_000,"points":[p(0,20*MM),p(600_000,20*MM)],"expected_revision":s.revision()}),
    )
    .unwrap();
    let board = view(&s);
    let intent = ViaTeardrop {
        id: Uuid::from_u128(1),
        board: board.target,
        via: board.vias()[0].id,
        track: board.tracks()[0].id,
        parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None },
    };
    s.execute(
        EDIT_TEARDROPS,
        &json!({"board":intent.board.board,"expected_revision":s.revision(),"edits":{"add":[Record::from(intent)],"remove":[]}}),
    )
    .unwrap();
    assert!(!view(&s).teardrops().is_empty());
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    for dry_run in [true, false] {
        let mut input = params(&s);
        input["dry_run"] = json!(dry_run);
        assert!(s.execute(ROUTE_RADIUS, &input).is_err());
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }
}

/// Tangent pickup and landing preserve explicit contacts with unassigned straight copper;
/// the exemption does not extend to the unrelated mid-sweep obstacle in the collision test.
#[test]
fn radius_route_joins_unassigned_endpoints() {
    let mut s = fixture();
    let layer = copper_layers(&s)[0];
    for points in [[p(8 * MM, 10 * MM), p(10 * MM, 10 * MM)], [p(15 * MM, 15 * MM), p(15 * MM, 17 * MM)]] {
        s.apply(crate::ADD_TRACKS, &json!({"layer":layer,"points":points,"width_nm":250_000,"expected_revision":s.revision()})).unwrap();
    }
    s.execute(ROUTE_RADIUS, &params(&s)).unwrap();
    let board = view(&s);
    let copper = board.copper().unwrap();
    let arc = &board.arc_tracks()[0];
    for track in board.tracks() {
        assert_eq!(copper.tracks[&track.id], copper.arcs[&arc.id]);
    }
}

/// The routing minimum is not a restriction on authored or imported arc records.
#[test]
fn radius_route_preserves_existing_tight_arcs() {
    let mut s = fixture();
    let arc = ArcTrack {
        id: Uuid::from_u128(42),
        layer: copper_layers(&s)[0],
        width_nm: 400_000,
        center: p(5 * MM, 5 * MM),
        start: p(5 * MM + 150_000, 5 * MM),
        end: p(5 * MM, 5 * MM + 150_000),
        direction: Direction::Clockwise,
    };
    let authored = json!({"board":view(&s).target.board,"expected_revision":s.revision(),"arcs":[arc]});
    s.apply(super::super::arc::SET_ARCS, &authored).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(view(&reopened).arc_tracks(), &[arc]);
    let mut request = params(&reopened);
    request["width_nm"] = json!(400_000);
    request["radius_nm"] = json!(150_000);
    let error = reopened.execute(ROUTE_RADIUS, &request).unwrap_err();
    assert!(matches!(error, CommandError::RadiusTooSmall { .. }));
    assert_eq!(encode_documents(reopened.snapshot().unwrap()).unwrap(), saved);
}

/// Requesting an arc centerline radius smaller than half the track width returns a blocked
/// refusal naming the width, requested radius and minimum radius without mutating state.
#[test]
fn radius_route_blocks_radius_smaller_than_half_width() {
    let mut s = fixture();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    for (width_nm, radius_nm, min_radius_nm) in [(400_000, 199_999, 200_000), (250_001, 125_000, 125_001)] {
        for dry_run in [true, false] {
            let mut req = params(&s);
            req["width_nm"] = json!(width_nm);
            req["radius_nm"] = json!(radius_nm);
            req["dry_run"] = json!(dry_run);
            let error = s.execute(ROUTE_RADIUS, &req).unwrap_err();
            assert_eq!(error.code(), crate::error_codes::ErrorCode::InvalidParams);
            assert!(matches!(error, CommandError::RadiusTooSmall { .. }), "{error:?}");
            let message = error.to_string();
            assert!(message.contains("blocked"), "{message}");
            assert!(message.contains(&width_nm.to_string()), "{message}");
            assert!(message.contains(&radius_nm.to_string()), "{message}");
            assert!(message.contains(&min_radius_nm.to_string()), "{message}");
            assert_eq!(
                error.details(),
                json!({
                    "reason": "radius_too_small",
                    "width_nm": width_nm,
                    "radius_nm": radius_nm,
                    "min_radius_nm": min_radius_nm,
                })
            );
            assert_eq!(s.revision(), revision);
            assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
        }
    }
    // The first supported integer radius and its successor keep the requested value.
    for (width_nm, radius_nm, tangent) in [
        (400_000, 200_000, p(11 * MM, 10 * MM)),
        (400_000, 200_001, p(11 * MM, 10 * MM)),
        (400_000, 200_000, p(11 * MM, 11 * MM)),
        (250_001, 125_001, p(11 * MM, 10 * MM)),
        (250_001, 125_002, p(11 * MM, 10 * MM)),
    ] {
        let mut req = params(&s);
        req["width_nm"] = json!(width_nm);
        req["radius_nm"] = json!(radius_nm);
        req["tangent"] = json!(tangent);
        req["dry_run"] = json!(true);
        let preview = s.execute(ROUTE_RADIUS, &req).unwrap();
        assert_eq!(preview["radius_route"]["radius_nm"], json!(radius_nm));
        assert_eq!(s.revision(), revision);
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }
}
