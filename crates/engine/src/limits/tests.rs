use crate::{CommandError, Session, board::track, persistence};
use serde_json::json;
use std::sync::Arc;

/// The fixture's maximum-length route is one edit. One extra vertex reaches the shared
/// parameter-size check and preserves the exact project and history.
#[test]
fn path_point_limit_refuses_the_first_extra_vertex_atomically() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Path size","create_board":true})).unwrap();
    session.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
    let layer = crate::board::track::tests::copper_layers(&session)[0];
    let points = |count: usize| (0..count).map(|i| json!({"x_nm":i as i64 * 1_000_000,"y_nm":0})).collect::<Vec<_>>();
    let revision = session.revision();
    session
        .apply(track::ADD_TRACKS, &json!({"layer":layer,"width_nm":100_000,"points":points(track::MAX_PATH_POINTS),"expected_revision":revision}))
        .unwrap();
    assert_eq!(session.revision(), revision + 1);
    assert_eq!(session.project().unwrap().board.tracks.len(), track::MAX_PATH_POINTS - 1);
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let history = (session.undo.len(), session.redo.len());
    let documents = persistence::encode_documents(before.clone()).unwrap();
    let error = session
        .apply(track::ADD_TRACKS, &json!({"layer":layer,"width_nm":100_000,"points":points(track::MAX_PATH_POINTS + 1),"expected_revision":revision}))
        .unwrap_err();
    assert!(
        matches!(error, CommandError::InvalidParams(ref message) if message == &format!("limit path_points ({}) exceeded: count {}", track::MAX_PATH_POINTS, track::MAX_PATH_POINTS + 1)),
        "{error}"
    );
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert_eq!((session.undo.len(), session.redo.len()), history);
    assert_eq!(persistence::encode_documents(session.snapshot().unwrap()).unwrap(), documents);
}

/// A repeated neighbor is refused without an edit; the same path with distinct neighbors fits.
#[test]
fn route_with_a_repeated_neighbor_is_refused_without_an_edit() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Route neighbors","create_board":true})).unwrap();
    session.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
    let layer = crate::board::track::tests::copper_layers(&session)[0];
    let at = |x: i64| json!({"x_nm":x * 1_000_000,"y_nm":0});
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let route = |points: Vec<serde_json::Value>| json!({"layer":layer,"width_nm":100_000,"points":points,"expected_revision":revision});
    let error = session.apply(track::ADD_TRACKS, &route(vec![at(0), at(1), at(1)])).unwrap_err();
    let expected = format!("a route needs 2 to {} points with distinct neighbors", track::MAX_PATH_POINTS);
    assert!(matches!(error, CommandError::InvalidParams(ref message) if message == &expected), "{error}");
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    session.apply(track::ADD_TRACKS, &route(vec![at(0), at(1), at(2)])).unwrap();
    assert_eq!(session.project().unwrap().board.tracks.len(), 2);
}
