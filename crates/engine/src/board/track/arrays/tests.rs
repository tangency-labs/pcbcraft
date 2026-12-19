use super::super::{
    ADD_VIA, ADD_VIA_ARRAY, MAX_VIAS,
    tests::{copper_layers, routed_fixture, view},
};
use crate::{
    INITIALIZE_BOARD_SETUP, MAX_CENTER_NM, Session,
    board::arc::{ArcTrack, Direction, SET_ARCS},
    error_codes::ErrorCode,
    persistence::{decode_documents, encode_documents},
    schematic::Point,
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};
use uuid::Uuid;

/// Create an empty board, optionally with enough copper layers for plated vias.
fn fixture(configured: bool) -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    if configured {
        s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    }
    s
}

fn request(s: &Session) -> Value {
    json!({"board":view(s).target.board,"expected_revision":s.revision(),"count":8,
        "origin":{"x_nm":3_000_000,"y_nm":-5_000_000},"radius_nm":10_000_000,"via_diameter_nm":600_000,"via_drill_nm":300_000})
}

fn refuse(s: &mut Session, params: &Value, code: ErrorCode, message: &str) {
    let before = s.snapshot().unwrap();
    let history = (s.revision(), s.undo.len(), s.redo.len());
    let error = s.execute(ADD_VIA_ARRAY, params).unwrap_err();
    assert_eq!(error.code(), code, "{error}");
    assert!(error.to_string().contains(message), "{error}: {params}");
    assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &before));
    assert_eq!((s.revision(), s.undo.len(), s.redo.len()), history);
}

/// Eight plated vias on a 20 mm diameter circle have the expected whole-nanometer centers.
/// Their independent IDs and absence of schematic ownership survive save, undo and redo.
#[test]
fn eight_vias_on_a_twenty_mm_diameter_circle_round_trip_as_one_edit() {
    let mut s = fixture(true);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let params = request(&s);
    s.apply(ADD_VIA_ARRAY, &params).unwrap();
    assert_eq!(s.revision(), revision + 1);
    let vias = view(&s).vias();
    assert_eq!(vias.len(), 8);
    assert_eq!(vias.iter().map(|v| v.id).collect::<BTreeSet<_>>().len(), 8);
    assert!(vias.iter().all(|v| !v.id.is_nil() && !v.locked && v.net_assignment.is_none() && v.diameter_nm == 600_000 && v.drill_nm == 300_000));
    assert_eq!(view(&s).footprint_ids().len(), 0);
    assert_eq!(s.project().unwrap().components().count(), 0);
    assert_eq!(view(&s).tracks().len(), 0);
    let centers = vias.iter().map(|v| (v.at.x_nm, v.at.y_nm)).collect::<BTreeSet<_>>();
    // At 45 degrees the rounded Cartesian offset is 7,071,068 nm.
    let expected = [
        (10_000_000, 0),
        (7_071_068, 7_071_068),
        (0, 10_000_000),
        (-7_071_068, 7_071_068),
        (-10_000_000, 0),
        (-7_071_068, -7_071_068),
        (0, -10_000_000),
        (7_071_068, -7_071_068),
    ];
    assert_eq!(centers, expected.into_iter().map(|(x, y)| (3_000_000 + x, -5_000_000 + y)).collect());
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
}

/// Round exact half-nanometer circle positions away from zero in board coordinates,
/// including fractional offsets whose sign differs from the final coordinate.
#[test]
fn circular_vias_round_mathematical_half_nanometers_away_from_zero() {
    let radius = 1_000_001;
    let cases = [
        (6, (0, 0), [(500_001, 866_026), (-500_001, 866_026), (-500_001, -866_026), (500_001, -866_026)]),
        (12, (1_000_000, -1_000_000), [(500_000, -133_974), (500_000, -1_866_026), (1_866_026, -500_000), (133_974, -500_000)]),
    ];
    for (count, (x_nm, y_nm), expected) in cases {
        let mut s = fixture(true);
        let mut params = request(&s);
        params["count"] = json!(count);
        params["origin"] = json!(Point { x_nm, y_nm });
        params["radius_nm"] = json!(radius);
        params["via_diameter_nm"] = json!(500_000);
        s.apply(ADD_VIA_ARRAY, &params).unwrap();
        let centers = view(&s).vias().iter().map(|v| (v.at.x_nm, v.at.y_nm)).collect::<BTreeSet<_>>();
        assert_eq!(centers.len(), count);
        for point in expected {
            assert!(centers.contains(&point), "missing {point:?} for {params}");
        }
    }
}

/// Signed steps produce an exact line; the last supported coordinate is accepted.
#[test]
fn linear_vias_follow_exact_signed_steps_at_the_coordinate_limit() {
    let mut s = fixture(true);
    let mut params = request(&s);
    params.as_object_mut().unwrap().remove("radius_nm");
    params["count"] = json!(3);
    params["origin"] = json!(Point { x_nm: -MAX_CENTER_NM + 200_000, y_nm: 1_000_000 });
    params["step"] = json!(Point { x_nm: -100_000, y_nm: 1_000_000 });
    s.apply(ADD_VIA_ARRAY, &params).unwrap();
    let points = view(&s).vias().iter().map(|v| (v.at.x_nm, v.at.y_nm)).collect::<BTreeSet<_>>();
    assert_eq!(points, BTreeSet::from([(-MAX_CENTER_NM + 200_000, 1_000_000), (-MAX_CENTER_NM + 100_000, 2_000_000), (-MAX_CENTER_NM, 3_000_000)]));
}

/// A displacement may span the full valid coordinate range on either axis, but never beyond it.
#[test]
fn linear_vias_accept_full_span_and_refuse_first_out_of_range_step() {
    for direction in [-1, 1] {
        let mut s = fixture(true);
        let mut params = request(&s);
        params.as_object_mut().unwrap().remove("radius_nm");
        params["count"] = json!(2);
        let start = (direction * MAX_CENTER_NM, -direction * MAX_CENTER_NM);
        let end = (-start.0, -start.1);
        params["origin"] = json!({"x_nm":start.0,"y_nm":start.1});
        params["step"] = json!({"x_nm":end.0 - start.0 - direction,"y_nm":end.1 - start.1});
        refuse(&mut s, &params, ErrorCode::InvalidParams, "step");
        params["step"] = json!({"x_nm":end.0 - start.0,"y_nm":end.1 - start.1 + direction});
        refuse(&mut s, &params, ErrorCode::InvalidParams, "step");
        params["step"] = json!({"x_nm":end.0 - start.0,"y_nm":end.1 - start.1});
        s.apply(ADD_VIA_ARRAY, &params).unwrap();
        let points = view(&s).vias().iter().map(|v| (v.at.x_nm, v.at.y_nm)).collect::<BTreeSet<_>>();
        assert_eq!(points, BTreeSet::from([start, end]));
    }
}

/// Malformed requests, coincident rounded positions and the first out-of-range position fail atomically.
#[test]
fn array_refuses_invalid_geometry_and_parameters_without_editing() {
    let mut s = fixture(true);
    let base = request(&s);
    for (key, value, reason) in [
        ("count", json!(1), "count"),
        ("count", json!(MAX_VIAS + 1), "count"),
        ("radius_nm", json!(0), "radius_nm"),
        ("radius_nm", json!(MAX_CENTER_NM + 1), "radius_nm"),
        ("step", json!({"x_nm":1,"y_nm":0}), "choose exactly one"),
        ("via_drill_nm", json!(600_000), "smaller than"),
        ("origin", json!({"x_nm": MAX_CENTER_NM - 9_999_999,"y_nm":0}), "out of range"),
    ] {
        let mut invalid = base.clone();
        invalid[key] = value;
        refuse(&mut s, &invalid, ErrorCode::InvalidParams, reason);
    }
    let mut linear = base.clone();
    linear.as_object_mut().unwrap().remove("radius_nm");
    refuse(&mut s, &linear, ErrorCode::InvalidParams, "choose exactly one");
    for bad_step in [json!(5), json!([1, 0]), json!({"x_nm":1}), json!({"x_nm":1,"y_nm":0,"z_nm":0}), json!({"x_nm":1.5,"y_nm":0})] {
        linear["step"] = bad_step;
        refuse(&mut s, &linear, ErrorCode::InvalidParams, "step");
    }
    linear["step"] = json!({"x_nm":0,"y_nm":0});
    refuse(&mut s, &linear, ErrorCode::InvalidParams, "step cannot be zero");
    linear["step"] = json!({"x_nm":1,"y_nm":0});
    linear["origin"] = json!({"x_nm": MAX_CENTER_NM - 6,"y_nm":0});
    refuse(&mut s, &linear, ErrorCode::InvalidParams, "out of range");
    let mut close = base.clone();
    close["count"] = json!(16);
    close["radius_nm"] = json!(1);
    refuse(&mut s, &close, ErrorCode::InvalidParams, "positions coincide");
    close["expected_revision"] = json!(s.revision() - 1);
    refuse(&mut s, &close, ErrorCode::StaleRevision, "project changed");
    let mut unconfigured = fixture(false);
    let params = request(&unconfigured);
    refuse(&mut unconfigured, &params, ErrorCode::InvalidParams, "at least two copper layers");
}

/// A coincident center, the board capacity limit or a short at just one array position
/// leaves the original vias, copper and history untouched.
#[test]
fn array_refuses_existing_via_capacity_and_shorts_atomically() {
    let mut s = routed_fixture();
    let at = Point { x_nm: 40_000_000, y_nm: 20_000_000 };
    s.apply(ADD_VIA, &json!({"at":at,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();
    let mut params = request(&s);
    params.as_object_mut().unwrap().remove("radius_nm");
    params["count"] = json!(MAX_VIAS);
    params["origin"] = json!(at);
    params["step"] = json!({"x_nm":5_000_000,"y_nm":0});
    refuse(&mut s, &params, ErrorCode::InvalidParams, "hold at most");
    params["count"] = json!(2);
    refuse(&mut s, &params, ErrorCode::InvalidParams, "already sits");
    // The second via lands between two 0402 pads of different nets, as in the standalone test.
    let (a, b) = {
        let f = view(&s).footprints().find(|f| f.pads.iter().all(|p| p.net.is_some()) && f.pads[0].net != f.pads[1].net).unwrap();
        (f.pads[0].center, f.pads[1].center)
    };
    params["origin"] = json!({"x_nm":(a.x_nm + b.x_nm) / 2,"y_nm":a.y_nm + 10_000_000});
    params["step"] = json!({"x_nm":0,"y_nm":-10_000_000});
    refuse(&mut s, &params, ErrorCode::InvalidParams, "would connect nets");
}

/// An undersized array is refused atomically. A valid array preserves disjoint arcs across Undo.
#[test]
fn array_refuses_net_class_via_size_and_preserves_disjoint_arcs() {
    let mut s = routed_fixture();
    let (anchor, pad_center) = {
        let project = s.project().unwrap();
        let component = *project.components.keys().next().unwrap();
        let terminal = project.component_terminal(component, "1").unwrap();
        let pad = project.pad_for_terminal(terminal).unwrap();
        let anchor = crate::nets::Anchor {
            kind: crate::nets::AnchorKind::Terminal,
            project: project.id,
            scope: project.net_scope(),
            occurrence: Uuid::nil(),
            object: component,
            terminal: "1".into(),
        };
        (anchor, project.board.pad_position(pad).unwrap())
    };
    s.apply(crate::net_classes::CREATE, &json!({"name":"Large vias","rules":{"min_via_diameter_nm":900_000},"expected_revision":s.revision()}))
        .unwrap();
    let class = s.project().unwrap().net_classes().definitions.last().unwrap().id;
    s.apply(
        crate::nets::SET_CLASSES,
        &json!({"target":crate::nets::ClassTarget::Derived { anchor },"classes":[class],"expected_revision":s.revision()}),
    )
    .unwrap();
    let mut params = request(&s);
    params.as_object_mut().unwrap().remove("radius_nm");
    params["count"] = json!(2);
    params["origin"] = json!({"x_nm":pad_center.x_nm,"y_nm":pad_center.y_nm + 10_000_000});
    params["step"] = json!({"x_nm":0,"y_nm":-10_000_000});
    refuse(&mut s, &params, ErrorCode::InvalidParams, "net-class limits");

    let arc = ArcTrack {
        id: Uuid::from_u128(0xa11c),
        layer: copper_layers(&s)[0],
        width_nm: 250_000,
        center: Point { x_nm: 0, y_nm: 0 },
        start: Point { x_nm: 5_000_000, y_nm: 0 },
        end: Point { x_nm: 0, y_nm: 5_000_000 },
        direction: Direction::Clockwise,
    };
    s.apply(SET_ARCS, &json!({"board":view(&s).target.board,"expected_revision":s.revision(),"arcs":[arc]})).unwrap();
    let mut curved = request(&s);
    curved["origin"] = json!({"x_nm":-40_000_000,"y_nm":-40_000_000});
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    s.execute(ADD_VIA_ARRAY, &curved).unwrap();
    assert_eq!(view(&s).vias().len(), 8);
    assert_eq!(view(&s).arc_tracks(), std::slice::from_ref(&arc));
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}
