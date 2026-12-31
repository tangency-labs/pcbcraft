use super::*;
use crate::{ADD_TRACKS, ADD_VIA, Session, persistence::encode_documents};
use serde_json::json;

const PARAMS: Parameters = Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None };

/// Name fixture points in board nanometres.
fn point(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// Place an original via and one route segment through the production commands.
fn fixture(center: Point, start: Point, end: Point, width_nm: i64) -> (Session, ViaTeardrop) {
    use super::super::track::tests::{copper_layers, routed_fixture, view};
    let mut session = routed_fixture();
    let layer = copper_layers(&session)[0];
    session.apply(ADD_VIA, &json!({"at":center,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":session.revision()})).unwrap();
    session.apply(ADD_TRACKS, &json!({"layer":layer,"width_nm":width_nm,"points":[start,end],"expected_revision":session.revision()})).unwrap();
    let board = view(&session);
    let intent =
        ViaTeardrop { id: Uuid::from_u128(1), board: board.target, via: board.vias()[0].id, track: board.tracks()[0].id, parameters: PARAMS };
    (session, intent)
}

/// A 3-4-5 radius normal gives exact integer tangent points. Derivation is read-only.
#[test]
fn via_outline_matches_analytic_tangents() {
    use super::super::track::tests::view;
    let center = point(-1_000_000, 20_000_000);
    let outer = point(center.x_nm + 350_000, center.y_nm);
    let (session, intent) = fixture(center, outer, center, 100_000);
    let board = view(&session);
    let revision = session.revision();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    // R=250000. T=(150000,200000) lies on the circle by 3²+4²=5².
    // B−T=(200000,−150000) is perpendicular to T; mirror for the other side.
    let expected =
        [(150_000, -200_000), (350_000, -50_000), (350_000, 50_000), (150_000, 200_000)].map(|(x, y)| point(center.x_nm + x, center.y_nm + y));
    let copper = intent.derive(board).unwrap();
    assert_eq!(copper, StraightCopper { board: board.target, source: intent.id, layer: board.tracks()[0].layer, vertices: expected });
    let capped_absolute = Parameters { length: Length::Nanometres(150_000), max_length_nm: Some(100_000), max_width_nm: Some(400_000), ..PARAMS };
    assert_eq!(ViaTeardrop { parameters: capped_absolute, ..intent }.derive(board), Ok(copper));
    let width_too_small = Parameters { max_width_nm: Some(399_999), ..capped_absolute };
    assert_eq!(ViaTeardrop { parameters: width_too_small, ..intent }.derive(board), Err(Error::WidthLimit));
    let too_long = Parameters { length: Length::Nanometres(100_001), ..PARAMS };
    assert_eq!(ViaTeardrop { parameters: too_long, ..intent }.derive(board), Err(Error::TrackTooShort));
    assert_eq!(session.revision(), revision);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// A diagonal rotates the same quad, matching independently computed board coordinates.
#[test]
fn outline_follows_track_direction() {
    use super::super::track::tests::view;
    let center = point(0, 20_000_000);
    let (session, intent) = fixture(center, center, point(420_000, 20_560_000), 100_000);
    // For +X=(3/5,4/5) and +Y=(-4/5,3/5), rotate the exact local oracle.
    assert_eq!(
        intent.derive(view(&session)).unwrap().vertices,
        [point(250_000, 20_000_000), point(250_000, 20_250_000), point(170_000, 20_310_000), point(-70_000, 20_240_000)],
    );
}

/// Odd track widths keep half-nanometre precision until board-coordinate projection.
#[test]
fn projection_rounds_half_nanometres_away_from_zero() {
    use super::super::track::tests::view;
    let center = point(0, 20_000_000);
    let (session, intent) = fixture(center, center, point(0, 21_000_000), 100_001);
    let intent = ViaTeardrop { parameters: Parameters { width_pct: 100, ..PARAMS }, ..intent };
    let copper = intent.derive(view(&session)).unwrap();
    assert_eq!(copper.vertices[1], point(50_001, 20_350_000));
    assert_eq!(copper.vertices[2], point(-50_001, 20_350_000));
}

/// Sizing accepts both amount kinds, rejects zero, and enforces absolute dimension bounds.
#[test]
fn parameter_limits() {
    let valid =
        Parameters { length: Length::Nanometres(MAX_CENTER_NM), max_length_nm: Some(MAX_CENTER_NM), width_pct: u16::MAX, max_width_nm: Some(1) };
    assert_eq!(valid.validate(), Ok(()));
    assert_eq!(Parameters { length: Length::Percent(u16::MAX), ..valid }.validate(), Ok(()));
    for invalid in [
        Parameters { length: Length::Percent(0), ..valid },
        Parameters { length: Length::Nanometres(0), ..valid },
        Parameters { length: Length::Nanometres(MAX_CENTER_NM + 1), ..valid },
        Parameters { width_pct: 0, ..valid },
        Parameters { max_length_nm: Some(0), ..valid },
        Parameters { max_length_nm: Some(MAX_CENTER_NM + 1), ..valid },
        Parameters { max_width_nm: Some(0), ..valid },
        Parameters { max_width_nm: Some(MAX_CENTER_NM + 1), ..valid },
    ] {
        assert_eq!(invalid.validate(), Err(Error::InvalidSize), "{invalid:?}");
    }
}

/// A long percentage request fits this track only when an explicit length cap shortens it.
#[test]
fn long_percent_extension_requires_an_explicit_cap() {
    let center = point(-500_000_000, 0);
    let outer = point(500_000_000, 0);
    let diameter_nm = 10_000_000;
    let parameters = Parameters { length: Length::Percent(u16::MAX), width_pct: 100, ..PARAMS };
    let outline = |parameters: Parameters| {
        let (extension, width_cap) = parameters.for_via(diameter_nm);
        tangent_quad(center, outer, diameter_nm, 100_000, extension, width_cap)
    };
    // The old implicit cap made the reach 992,300,000 nm, short enough for this track.
    assert_eq!(outline(parameters), Err(Error::TrackTooShort));
    let capped = outline(Parameters { max_length_nm: Some(MAX_CENTER_NM), ..parameters }).unwrap();
    assert_eq!(capped[1].x_nm, center.x_nm + diameter_nm / 2 + MAX_CENTER_NM);
}

/// Do not resolve a foreign board or a missing, nil or conflicting source identity.
#[test]
fn identity_and_attachment_are_checked() {
    use super::super::track::tests::view;
    let center = point(0, 20_000_000);
    let (session, intent) = fixture(center, center, point(1_000_000, 20_000_000), 100_000);
    let board = view(&session);
    let missing = Uuid::from_u128(2);
    for (candidate, error) in [
        (ViaTeardrop { id: intent.via, ..intent }, Error::InvalidIdentity),
        (ViaTeardrop { track: Uuid::nil(), ..intent }, Error::InvalidIdentity),
        (ViaTeardrop { board: BoardTarget { project: missing, ..board.target }, ..intent }, Error::WrongBoard),
        (ViaTeardrop { track: missing, ..intent }, Error::MissingTrack),
        (ViaTeardrop { via: missing, ..intent }, Error::MissingVia),
    ] {
        assert_eq!(candidate.derive(board), Err(error));
    }
}

/// A matching intent and view label cannot redirect the backing board's copper.
#[test]
fn retagged_view_cannot_redirect_copper() {
    use super::super::track::tests::view;
    let center = point(0, 20_000_000);
    let (session, intent) = fixture(center, center, point(1_000_000, 20_000_000), 100_000);
    let board = view(&session);
    assert_eq!(intent.derive(board).unwrap().board, board.target);
    let foreign_project = Uuid::from_u128(board.target.project.as_u128() ^ 1);
    let foreign_board = Uuid::from_u128(board.target.board.as_u128() ^ 1);
    for target in [BoardTarget { project: foreign_project, ..board.target }, BoardTarget { board: foreign_board, ..board.target }] {
        let mut retagged = board;
        retagged.target = target;
        assert_eq!(ViaTeardrop { board: target, ..intent }.derive(retagged), Err(Error::WrongBoard));
    }
}

/// Off-center entries, non-tapers, and rounded vertices outside the board are refused.
#[test]
fn unsupported_or_unrepresentable_shapes_are_refused() {
    use super::super::track::tests::view;
    for (center, start, width, error) in [
        (point(0, 20_000_000), point(1, 20_000_000), 100_000, Error::NotCentered),
        (point(0, 20_000_000), point(0, 20_000_000), 500_000, Error::NoTaper),
        (point(0, MAX_CENTER_NM), point(0, MAX_CENTER_NM), 100_000, Error::UnrepresentableContour),
    ] {
        let (session, intent) = fixture(center, start, point(1_000_000, center.y_nm), width);
        assert_eq!(intent.derive(view(&session)), Err(error));
    }
}

pub(crate) mod regeneration {
    use super::*;
    use crate::{
        ADD_DRAWING, CommandError, DELETE_TRACKS, MOVE_TRACKS, SET_RULES,
        board::{rules::Values, setup::LayerPurpose, track::tests::view},
    };
    use serde_json::Value;

    /// Create a closed outline and a checked, authored teardrop through the shared commands.
    pub(crate) fn checked_site() -> (Session, ViaTeardrop) {
        let center = point(0, 20_000_000);
        let (mut session, intent) = fixture(center, center, point(600_000, center.y_nm), 100_000);
        let layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let corners = [point(-5_000_000, -5_000_000), point(25_000_000, -5_000_000), point(25_000_000, 45_000_000), point(-5_000_000, 45_000_000)];
        let board = intent.board.board;
        session
            .apply(ADD_DRAWING, &json!({"board":board,"layer":layer,"points":corners,"closed":true,"expected_revision":session.revision()}))
            .unwrap();
        let rules = Values { clearance_nm: 35_000, ..Values::default() };
        session.apply(SET_RULES, &json!({"board":board,"rules":rules,"expected_revision":session.revision()})).unwrap();
        let report = session
            .execute(
                EDIT_TEARDROPS,
                &json!({"board":intent.board.board,"expected_revision":session.revision(),"edits":{"add":[Record::from(intent)],"remove":[]}}),
            )
            .unwrap();
        assert_eq!(report["teardrops"]["added"], json!([Record::from(intent)]));
        (session, intent)
    }

    /// Reference text edits are board edits that cannot account for teardrops yet: the bulk and
    /// the single-footprint command are both refused on a board with teardrops, and nothing changes.
    #[test]
    fn reference_text_edits_are_unavailable_with_teardrops() {
        let (mut session, _) = checked_site();
        let ids: Vec<String> = view(&session).footprints().map(|footprint| footprint.id.clone()).collect();
        let (before, revision) = (encode_documents(session.snapshot().unwrap()).unwrap(), session.revision());
        for (command, params) in [
            (crate::SET_FOOTPRINT_REFERENCE_SETTINGS, json!({"footprints":ids,"set":{"visible":false},"expected_revision":revision})),
            (crate::SET_FOOTPRINT_REFERENCE_TEXT, json!({"footprint":ids[0],"appearance":{"visible":false},"expected_revision":revision})),
        ] {
            let error = session.apply(command, &params).unwrap_err();
            assert!(matches!(&error, CommandError::Unavailable(text) if text == crate::board::teardrop::UNSUPPORTED), "{command}: {error:?}");
        }
        assert_eq!(session.revision(), revision);
        assert_eq!(before, encode_documents(session.snapshot().unwrap()).unwrap());
    }

    /// Read-only guide discovery admits teardrops without weakening circular placement guards.
    #[test]
    fn circular_guides_inspect_teardrops_without_mutation() {
        let (mut session, _) = checked_site();
        let before = encode_documents(session.snapshot().unwrap()).unwrap();
        let revision = session.revision();
        let report = session.execute(crate::board::circular_guide::INSPECT_GUIDES, &json!({"board":view(&session).target.board})).unwrap();
        assert_eq!(report["circular_guides"], json!([]));
        let layer = view(&session).tracks()[0].layer;
        let error = session.execute(crate::board::radius_route::ROUTE_RADIUS, &json!({"board":view(&session).target.board,"layer":layer,"expected_revision":revision,
            "start":point(4_000_000,20_000_000),"tangent":point(5_000_000,20_000_000),"toward":point(5_000_000,21_000_000),"radius_nm":1_000_000,"width_nm":250_000})).unwrap_err();
        assert!(matches!(error, CommandError::Unavailable(ref text) if text == crate::board::teardrop::UNSUPPORTED));
        assert_eq!(session.revision(), revision);
        assert_eq!(before, encode_documents(session.snapshot().unwrap()).unwrap());
    }

    /// Model state inspection reads no copper, so a board with teardrops still reports.
    #[test]
    fn model_states_inspect_teardrop_boards() {
        let (mut session, _) = checked_site();
        let report = session.execute(crate::board::model_states::INSPECT_MODEL_STATES, &json!({"board":view(&session).target.board})).unwrap();
        let rows = report["model_states"]["footprints"].as_array().unwrap();
        assert!(!rows.is_empty() && rows.iter().all(|row| row["state"] == "unbound"), "{report}");
    }

    /// Moving a via carries its authored teardrop in the same checked edit.
    #[test]
    fn moved_via_teardrop_follows_and_undo_restores_both() {
        let (mut session, intent) = checked_site();
        let before = encode_documents(session.snapshot().unwrap()).unwrap();
        let original = intent.derive(view(&session)).unwrap();
        let original_via = view(&session).vias()[0].at;
        let revision = session.revision();
        let (dx, dy) = (400_000, 200_000);
        session.apply(MOVE_TRACKS, &json!({"tracks":[intent.track],"vias":[intent.via],"dx_nm":dx,"dy_nm":dy,"expected_revision":revision})).unwrap();
        assert_eq!(session.revision(), revision + 1);
        assert_eq!(view(&session).vias()[0].at, point(original_via.x_nm + dx, original_via.y_nm + dy));
        assert_eq!(view(&session).teardrops(), &[Record::from(intent)]);
        let moved = intent.derive(view(&session)).unwrap();
        assert_eq!(moved.vertices, original.vertices.map(|p| point(p.x_nm + dx, p.y_nm + dy)));
        session.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
        assert_eq!(intent.derive(view(&session)), Ok(original));
        session.apply("edit.redo", &Value::Null).unwrap();
        assert_eq!(intent.derive(view(&session)), Ok(moved));
    }

    /// Unroute does not regenerate teardrops, so on a board with active teardrops it is refused
    /// before planning. Preview and Apply agree, and neither touches the snapshot or history.
    #[test]
    fn unroute_with_active_teardrops_is_refused_alike_by_preview_and_apply() {
        use crate::UNROUTE_CONNECTION;
        let (mut session, intent) = checked_site();
        let before = session.snapshot().unwrap();
        let bytes = encode_documents(before.clone()).unwrap();
        let revision = session.revision();
        let history = (session.undo.len(), session.redo.len());
        let pad = |pad: &str| json!({"footprint":"footprint-1","pad":pad});
        for dry_run in [true, false] {
            let params = json!({"board":intent.board.board,"from":pad("1"),"to":pad("2"),"dry_run":dry_run,"expected_revision":revision});
            let error = session.execute(UNROUTE_CONNECTION, &params).unwrap_err();
            assert!(matches!(&error, CommandError::Unavailable(reason) if reason == crate::board::teardrop::UNSUPPORTED), "{dry_run}: {error:?}");
            assert!(std::sync::Arc::ptr_eq(&session.snapshot().unwrap(), &before));
            assert_eq!(session.revision(), revision);
            assert_eq!((session.undo.len(), session.redo.len()), history);
            assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes);
        }
    }

    /// Refuse both preview and apply before scheduling a track merge on a teardrop board.
    /// Neither direct nor prepared dispatch may change the board, revision or undo history.
    #[test]
    fn merge_tracks_with_active_teardrops_is_refused_on_both_paths() {
        use crate::MERGE_TRACKS;
        let (mut session, intent) = checked_site();
        let layer = intent.derive(view(&session)).unwrap().layer;
        let end = point(1_200_000, 20_000_000);
        session
            .apply(
                ADD_TRACKS,
                &json!({"board":intent.board.board,"layer":layer,"width_nm":100_000,
                "points":[point(600_000,20_000_000),end],"expected_revision":session.revision()}),
            )
            .unwrap();
        let board = view(&session);
        assert_eq!(board.teardrops(), &[Record::from(intent)]);
        let next = board.tracks().iter().find(|track| track.id != intent.track).unwrap().id;
        let before = session.snapshot().unwrap();
        let bytes = encode_documents(before.clone()).unwrap();
        let revision = session.revision();
        let history = (session.undo.len(), session.redo.len());
        for dry_run in [true, false] {
            let params = json!({"board":intent.board.board,"tracks":[intent.track,next],"dry_run":dry_run,"expected_revision":revision});
            let direct = session.execute(MERGE_TRACKS, &params).unwrap_err();
            assert!(matches!(&direct, CommandError::Unavailable(reason) if reason == UNSUPPORTED), "direct {dry_run}: {direct:?}");
            let prepared = session.prepare_copper_edit_owned(MERGE_TRACKS, params).err().expect("merge must be refused at admission");
            assert!(matches!(&prepared, CommandError::Unavailable(reason) if reason == UNSUPPORTED), "prepared {dry_run}: {prepared:?}");
            assert!(std::sync::Arc::ptr_eq(&session.snapshot().unwrap(), &before));
            assert_eq!(session.revision(), revision);
            assert_eq!((session.undo.len(), session.redo.len()), history);
            assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes);
        }
    }

    /// A lone via move or deletion of either source drops the now-detached intent; Undo restores it.
    #[test]
    fn detached_or_deleted_via_teardrop_is_removed_atomically() {
        let (mut session, intent) = checked_site();
        let before = encode_documents(session.snapshot().unwrap()).unwrap();
        let original = intent.derive(view(&session)).unwrap();
        for (id, mut params, why) in [
            (MOVE_TRACKS, json!({"vias":[intent.via],"dx_nm":0,"dy_nm":1}), Error::NotCentered),
            (DELETE_TRACKS, json!({"vias":[intent.via]}), Error::MissingVia),
            (DELETE_TRACKS, json!({"tracks":[intent.track]}), Error::MissingTrack),
        ] {
            params["expected_revision"] = json!(session.revision());
            session.apply(id, &params).unwrap();
            assert!(view(&session).teardrops().is_empty());
            assert_eq!(intent.derive(view(&session)), Err(why));
            session.apply("edit.undo", &Value::Null).unwrap();
            assert_eq!(view(&session).teardrops(), &[Record::from(intent)]);
            assert_eq!(intent.derive(view(&session)), Ok(original));
            assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
        }
    }

    /// Batch refusals read as sentences naming the IDs, with a stable reason and the same IDs
    /// in `details` for clients, and leave the board unchanged (#1953).
    #[test]
    fn batch_refusals_are_readable_and_carry_a_reason() {
        let (mut session, intent) = checked_site();
        let board = intent.board.board;
        let other = ViaTeardrop { id: Uuid::from_u128(0x1953), ..intent };
        let cases = [
            (json!({"add":[Record::from(intent)],"remove":[]}), "duplicate_teardrop_id", intent.id.to_string(), json!({"teardrop":intent.id})),
            (
                json!({"add":[Record::from(other)],"remove":[]}),
                "duplicate_teardrop_site",
                format!("track {} meets via {}", intent.track, intent.via),
                json!({"via":intent.via,"track":intent.track}),
            ),
            (json!({"add":[],"remove":[other.id]}), "unknown_teardrop", other.id.to_string(), json!({"teardrop":other.id})),
            (
                json!({"add":[Record::from(ViaTeardrop { id: Uuid::nil(), ..intent })],"remove":[]}),
                "invalid_teardrop_id",
                "nil".to_owned(),
                json!({}),
            ),
        ];
        let revision = session.revision();
        for (edits, reason, named, objects) in cases {
            let error = session.execute(EDIT_TEARDROPS, &json!({"board":board,"expected_revision":revision,"edits":edits})).unwrap_err();
            let message = error.to_string();
            assert_eq!(error.code(), crate::error_codes::ErrorCode::InvalidParams, "{message}");
            let mut expected = objects;
            expected["reason"] = json!(reason);
            assert_eq!(error.details(), expected, "{message}");
            assert!(message.contains(&named) && !message.contains('{'), "{reason}: {message}");
        }
        assert_eq!(session.revision(), revision);
        assert_eq!(view(&session).teardrops(), &[Record::from(intent)]);
    }

    /// A new obstacle can hit the taper's clearance without hitting the underlying via or
    /// track. The rule block leaves both the authored snapshot and its history untouched.
    #[test]
    fn candidate_clearance_block_does_not_publish_or_take_undo() {
        let (mut session, intent) = checked_site();
        let layer = intent.derive(view(&session)).unwrap().layer;
        let add_obstacle = |session: &mut Session, y_nm| {
            session.apply(
                ADD_TRACKS,
                &json!({"layer":layer,"width_nm":100_000,
                "points":[point(260_000,y_nm),point(260_000,y_nm - 50_000)],"expected_revision":session.revision()}),
            )
        };
        add_obstacle(&mut session, 19_770_000).unwrap();
        let obstacle = view(&session).tracks().iter().find(|track| track.start == point(260_000, 19_770_000)).unwrap().id;
        let before = session.snapshot().unwrap();
        let revision = session.revision();
        let params = json!({"tracks":[obstacle],"dx_nm":0,"dy_nm":10_000,"expected_revision":revision});
        let mut job = session.prepare_copper_edit(MOVE_TRACKS, &params).unwrap();
        for _ in 0..128 {
            if job.step(64) {
                break;
            }
        }
        assert!(matches!(job.take_result(), Err(CommandError::InvalidParams(message)) if message.contains("copper_clearance")
            && message.contains(&intent.id.to_string()) && message.contains(&obstacle.to_string())));
        assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(session.revision(), revision);
        session.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(view(&session).tracks().len(), 1);
        assert_eq!(view(&session).teardrops(), &[Record::from(intent)]);
    }

    /// Two surviving sites whose vias and tracks stay clear of each other: after the move each
    /// taper flank sits 24,000 nm (< 35,000 nm) from the other site's via. Every taper vertex lies
    /// on its own via circle or track capsule, so the other via is as close as the other taper and,
    /// as base copper, is reported first. Intents are checked in ID order against the private index,
    /// so intent 1 is refused against via 2, leaving snapshot, revision, Undo and Redo unchanged.
    #[test]
    fn staged_teardrops_are_checked_in_id_order_against_indexed_base_copper_without_publishing() {
        // Layer IDs are fresh per session: take the copper layer from the session under test.
        let mut session = crate::board::track::tests::routed_fixture();
        let copper_layer = crate::board::track::tests::copper_layers(&session)[0];
        let board = view(&session).target.board;
        let outline_layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let corners = [point(-5_000_000, -5_000_000), point(25_000_000, -5_000_000), point(25_000_000, 45_000_000), point(-5_000_000, 45_000_000)];
        session
            .apply(ADD_DRAWING, &json!({"board":board,"layer":outline_layer,"points":corners,"closed":true,"expected_revision":session.revision()}))
            .unwrap();
        let rules = Values { clearance_nm: 35_000, ..Values::default() };
        session.apply(SET_RULES, &json!({"board":board,"rules":rules,"expected_revision":session.revision()})).unwrap();

        // Site 1: via at (0, 20_000_000), track +Y to (0, 20_360_000).
        session
            .apply(
                ADD_VIA,
                &json!({"at":point(0, 20_000_000),"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":session.revision()}),
            )
            .unwrap();
        session
            .apply(
                ADD_TRACKS,
                &json!({"layer":copper_layer,"width_nm":100_000,"points":[point(0, 20_000_000),point(0, 20_360_000)],"expected_revision":session.revision()}),
            )
            .unwrap();
        // Site 2 starts 1 mm further right (well clear), track -Y from (1_340_000, 20_420_000) to (1_340_000, 20_060_000).
        session
            .apply(
                ADD_VIA,
                &json!({"at":point(1_340_000, 20_420_000),"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":session.revision()}),
            )
            .unwrap();
        session
            .apply(
                ADD_TRACKS,
                &json!({"layer":copper_layer,"width_nm":100_000,"points":[point(1_340_000, 20_420_000),point(1_340_000, 20_060_000)],"expected_revision":session.revision()}),
            )
            .unwrap();

        let target = view(&session).target;
        let via1 = view(&session).vias().iter().find(|v| v.at == point(0, 20_000_000)).unwrap().id;
        let track1 = view(&session).tracks().iter().find(|t| t.start == point(0, 20_000_000)).unwrap().id;
        let via2 = view(&session).vias().iter().find(|v| v.at == point(1_340_000, 20_420_000)).unwrap().id;
        let track2 = view(&session).tracks().iter().find(|t| t.start == point(1_340_000, 20_420_000)).unwrap().id;
        let intent1 = ViaTeardrop { id: Uuid::from_u128(1), board: target, via: via1, track: track1, parameters: PARAMS };
        let intent2 = ViaTeardrop { id: Uuid::from_u128(2), board: target, via: via2, track: track2, parameters: PARAMS };
        session
            .execute(
                EDIT_TEARDROPS,
                &json!({"board":board,"expected_revision":session.revision(),"edits":{"add":[Record::from(intent1), Record::from(intent2)],"remove":[]}}),
            )
            .unwrap();
        session.apply("project.rename", &json!({"name":"Redo marker"})).unwrap();
        session.apply("edit.undo", &Value::Null).unwrap();

        let before = session.snapshot().unwrap();
        let before_bytes = encode_documents(before.clone()).unwrap();
        let revision = session.revision();
        let history = (session.undo.len(), session.redo.len());
        assert!(history.0 > 0 && history.1 > 0);

        // Moving site 2 left by 1_000_000 nm leaves all vias and tracks >= 40_400 nm apart, but
        // taper 1's flank (tangent at (200_000, 20_150_000), direction (-3, 4)) passes 274_000 nm
        // from via 2's centre (340_000, 20_420_000): 24_000 nm from its 250_000 nm land.
        let params = json!({"tracks":[track2],"vias":[via2],"dx_nm":-1_000_000,"dy_nm":0,"expected_revision":revision});
        let mut job = session.prepare_copper_edit(MOVE_TRACKS, &params).unwrap();
        for _ in 0..1_000 {
            if job.step(16) {
                break;
            }
        }
        assert!(matches!(
            job.take_result(),
            Err(CommandError::InvalidParams(message))
                if message.contains("copper_clearance")
                    && message.contains(&intent1.id.to_string())
                    && message.contains(&via2.to_string())
                    && !message.contains(&intent2.id.to_string())
        ));
        assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);
        assert_eq!(session.revision(), revision);
        assert_eq!((session.undo.len(), session.redo.len()), history);
    }

    /// Run the live-style prepare/commit split on a board with over 1,000 tracks. Bound
    /// worker steps and ensure neither stage falls back to the synchronous geometry builder.
    #[test]
    fn large_board_prepares_teardrops_without_synchronous_geometry() {
        let (mut session, intent) = checked_site();
        let original = intent.derive(view(&session)).unwrap();
        for row in 0..5 {
            let points: Vec<_> = (0..=240).map(|x| point(x * 500_000, -20_000_000 - row * 1_000_000)).collect();
            session
                .apply(
                    ADD_TRACKS,
                    &json!({"layer":original.layer,"width_nm":100_000,
                "points":points,"expected_revision":session.revision()}),
                )
                .unwrap();
        }
        assert_eq!(view(&session).tracks().len(), 1_201);
        let before = session.snapshot().unwrap();
        let revision = session.revision();
        let params = json!({"vias":[intent.via],"tracks":[intent.track],"dx_nm":400_000,"dy_nm":0,"expected_revision":revision});
        use crate::board::clearance::FORBID_SYNCHRONOUS_GEOMETRY;
        FORBID_SYNCHRONOUS_GEOMETRY.set(true);
        let mut job = session.prepare_copper_edit(MOVE_TRACKS, &params).unwrap();
        assert!(!job.step(1));
        assert!(job.take_result().unwrap().is_none());
        for _ in 0..25_000 {
            if job.step(128) {
                break;
            }
        }
        let prepared = job.take_result().unwrap().unwrap();
        assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        let committed = session.commit_copper_edit(prepared);
        FORBID_SYNCHRONOUS_GEOMETRY.set(false);
        committed.unwrap();
        assert_eq!(session.revision(), revision + 1);
        assert_eq!(view(&session).teardrops(), &[Record::from(intent)]);
        assert_eq!(intent.derive(view(&session)).unwrap().vertices, original.vertices.map(|p| point(p.x_nm + 400_000, p.y_nm)));
    }

    /// On an active-intent board, source-contact defaults fail closed but explicitly sized
    /// track and via additions still run regeneration. Outside that state, defaults still work.
    #[test]
    fn additions_require_explicit_dimensions_with_active_teardrops() {
        let (mut session, intent) = checked_site();
        let layer = intent.derive(view(&session)).unwrap().layer;
        let revision = session.revision();
        let before = session.snapshot().unwrap();
        for (id, params) in [
            (ADD_TRACKS, json!({"layer":layer,"points":[point(3_000_000,20_000_000),point(4_000_000,20_000_000)]})),
            (ADD_VIA, json!({"at":point(5_000_000,20_000_000)})),
        ] {
            let mut params = params;
            params["expected_revision"] = json!(session.revision());
            let snapshot = session.snapshot().unwrap();
            assert!(matches!(session.apply(id, &params), Err(CommandError::Unavailable(message))
                if message == crate::board::teardrop::EXPLICIT_DIMENSIONS));
            assert!(std::sync::Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
            let mut explicit = params.clone();
            if id == ADD_TRACKS {
                explicit["width_nm"] = json!(100_000);
            } else {
                explicit["via_diameter_nm"] = json!(500_000);
                explicit["via_drill_nm"] = json!(300_000);
            }
            session.apply(id, &explicit).unwrap();
            assert_eq!(view(&session).teardrops(), &[Record::from(intent)]);
        }
        assert_eq!(session.revision(), revision + 2);
        session.open_snapshot(before);
        session
            .apply(
                EDIT_TEARDROPS,
                &json!({"board":intent.board.board,"expected_revision":session.revision(),"edits":{"add":[],"remove":[intent.id]}}),
            )
            .unwrap();
        session.apply(ADD_VIA, &json!({"at":point(5_000_000,20_000_000),"expected_revision":session.revision()})).unwrap();
    }

    /// On a board with an unrelated teardrop, a via dropped inside a zone onto copper whose net
    /// cannot be resolved is refused with the `target` hint and nothing changes; it is never saved
    /// without the zone's net. A via inside the zone that touches no copper still takes the zone's
    /// net, and an explicit target places the refused via.
    #[test]
    fn zone_via_touching_copper_on_a_teardrop_board_needs_an_explicit_target() {
        let (mut session, intent) = checked_site();
        let layer = intent.derive(view(&session)).unwrap().layer;
        // Zone edits refuse active teardrops, so author the zone and its copper first and then
        // reopen the saved board with the same teardrop, as a loaded document would hold it.
        session
            .apply(
                EDIT_TEARDROPS,
                &json!({"board":intent.board.board,"expected_revision":session.revision(),"edits":{"add":[],"remove":[intent.id]}}),
            )
            .unwrap();
        let anchor = session.project().unwrap().inspect_net_registry().unwrap()["nets"][0]["anchor"].clone();
        let target = json!({"kind":"derived","anchor":anchor});
        let corners = [point(7_000_000, 27_000_000), point(13_000_000, 27_000_000), point(13_000_000, 33_000_000), point(7_000_000, 33_000_000)];
        session
            .apply(crate::board::zones::ADD_ZONE, &json!({"layer":layer,"target":target,"points":corners,"expected_revision":session.revision()}))
            .unwrap();
        let net = view(&session).zones().last().unwrap().net;
        session
            .apply(
                ADD_TRACKS,
                &json!({"layer":layer,"width_nm":100_000,"points":[point(9_000_000,30_000_000),point(11_000_000,30_000_000)],
                    "expected_revision":session.revision()}),
            )
            .unwrap();
        let mut project = session.project().unwrap().clone();
        std::sync::Arc::make_mut(&mut project.board).teardrops = vec![Record::from(intent)];
        let saved = encode_documents(std::sync::Arc::new(project)).unwrap();
        session.open_snapshot(crate::persistence::decode_documents(&saved).unwrap());
        assert_eq!(view(&session).teardrops(), &[Record::from(intent)]);
        assert_eq!(view(&session).zones().len(), 1);
        let via_at = |session: &Session, at: Point| view(session).vias().iter().find(|via| via.at == at).cloned();
        let sized = |at: Point, revision: u64| json!({"at":at,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":revision});

        let on_track = point(10_000_000, 30_000_000);
        let before = session.snapshot().unwrap();
        let error = session.apply(ADD_VIA, &sized(on_track, session.revision())).unwrap_err().to_string();
        assert!(error.contains("straight via teardrops"), "{error}");
        assert!(error.contains("pass `target` to `pcb.add_via`"), "{error}");
        assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert!(via_at(&session, on_track).is_none());

        let clear = point(12_000_000, 32_000_000);
        session.apply(ADD_VIA, &sized(clear, session.revision())).unwrap();
        assert_eq!(via_at(&session, clear).unwrap().net_assignment.map(|address| address.net), Some(net));
        assert_eq!(view(&session).teardrops(), &[Record::from(intent)]);

        let mut explicit = sized(on_track, session.revision());
        explicit["target"] = target;
        session.apply(ADD_VIA, &explicit).unwrap();
        assert_eq!(via_at(&session, on_track).unwrap().net_assignment.map(|address| address.net), Some(net));
        assert_eq!(view(&session).teardrops(), &[Record::from(intent)]);
    }

    /// Regenerating many saved teardrops honors small step budgets across both derivation and
    /// clearance checks; dropping the job mid-pass leaves project, revision and Undo unchanged.
    #[test]
    fn regeneration_yields_in_bounded_batches_and_cancel_leaves_session_unchanged() {
        use crate::board::track::{
            Track, Via,
            tests::{copper_layers, routed_fixture},
        };
        use crate::persistence::decode_documents;
        use std::sync::Arc;

        const COUNT: usize = 300;
        let mut session = routed_fixture();
        let board = view(&session).target.board;
        let copper_layer = copper_layers(&session)[0];
        let outline_layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let corners = [point(-5_000_000, -5_000_000), point(45_000_000, -5_000_000), point(45_000_000, 55_000_000), point(-5_000_000, 55_000_000)];
        session
            .apply(ADD_DRAWING, &json!({"board":board,"layer":outline_layer,"points":corners,"closed":true,"expected_revision":session.revision()}))
            .unwrap();
        let rules = Values { clearance_nm: 35_000, ..Values::default() };
        session.apply(SET_RULES, &json!({"board":board,"rules":rules,"expected_revision":session.revision()})).unwrap();

        let mut project = session.project().unwrap().clone();
        let mut first_record = None;
        {
            let board_data = Arc::make_mut(&mut project.board);
            for index in 0..COUNT {
                let col = (index % 20) as i64;
                let row = (index / 20) as i64;
                let at = point(col * 2_000_000, 20_000_000 + row * 2_000_000);
                let via = Uuid::from_u128(0x10_0000 + index as u128);
                let track = Uuid::from_u128(0x20_0000 + index as u128);
                let id = Uuid::from_u128(0x30_0000 + index as u128);
                board_data.vias.push(Via {
                    id: via,
                    net_assignment: None,
                    locked: false,
                    at,
                    diameter_nm: 500_000,
                    drill_nm: 300_000,
                    protection: None,
                    span: None,
                    test_points: Default::default(),
                    stitch_group: None,
                });
                board_data.tracks.push(Track {
                    id: track,
                    locked: false,
                    layer: copper_layer,
                    width_nm: 100_000,
                    start: at,
                    end: point(at.x_nm + 600_000, at.y_nm),
                });
                let record = Record { id, via, track, parameters: PARAMS };
                if first_record.is_none() {
                    first_record = Some(record);
                }
                board_data.teardrops.push(record);
            }
            board_data.vias.sort_by_key(|via| via.id);
            board_data.tracks.sort_by_key(|track| track.id);
            board_data.teardrops.sort_by_key(|record| record.id);
        }
        let saved = encode_documents(Arc::new(project)).unwrap();
        session.open_snapshot(decode_documents(&saved).unwrap());
        session.apply("project.rename", &json!({"name":"Teardrop board"})).unwrap();

        let first = first_record.unwrap().on(view(&session).target);
        let original = first.derive(view(&session)).unwrap();
        let before = session.snapshot().unwrap();
        let before_bytes = encode_documents(before.clone()).unwrap();
        let revision = session.revision();
        let history = (session.undo.len(), session.redo.len());
        assert_eq!(view(&session).teardrops().len(), COUNT);
        assert!(history.0 > 0);

        let (dx, dy) = (200_000, 200_000);
        let params = json!({"tracks":[first.track],"vias":[first.via],"dx_nm":dx,"dy_nm":dy,"expected_revision":revision});

        // Advance into teardrop regeneration, verify step(1) yields during both derivation
        // and clearance checking, then drop mid-pass to simulate worker cancellation.
        let mut canceled = session.prepare_copper_edit(MOVE_TRACKS, &params).unwrap();
        for _ in 0..50_000 {
            if canceled.progress().stage == "Regenerating teardrops" {
                break;
            }
            assert!(!canceled.step(256));
        }
        assert_eq!(canceled.progress().stage, "Regenerating teardrops");
        assert!(!canceled.step(0));
        let mut last_completed = canceled.progress().completed;
        for _ in 0..8 {
            assert!(!canceled.step(1));
            let progress = canceled.progress();
            assert_eq!(progress.stage, "Regenerating teardrops");
            assert!(progress.completed > last_completed);
            assert!(progress.completed < COUNT);
            last_completed = progress.completed;
        }
        assert!(!canceled.step(COUNT));
        let entered_check = canceled.progress().completed;
        assert!(entered_check >= COUNT);
        assert!(!canceled.step(1));
        let mid_check = canceled.progress();
        assert_eq!(mid_check.stage, "Regenerating teardrops");
        assert!(mid_check.completed > entered_check && mid_check.completed < mid_check.total);
        assert!(canceled.take_result().unwrap().is_none());
        drop(canceled);

        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);
        assert_eq!(session.revision(), revision);
        assert_eq!((session.undo.len(), session.redo.len()), history);
        assert_eq!(view(&session).teardrops().len(), COUNT);

        // Completing a fresh job in small batches yields throughout regeneration and publishes
        // atomically only when committed, preserving prior Undo history.
        let mut job = session.prepare_copper_edit(MOVE_TRACKS, &params).unwrap();
        let mut regeneration_yields = 0usize;
        let mut last_regen_completed = 0usize;
        let mut finished = false;
        for _ in 0..50_000 {
            let budget = if job.progress().stage == "Regenerating teardrops" { 16 } else { 256 };
            if job.step(budget) {
                finished = true;
                break;
            }
            let progress = job.progress();
            if progress.stage == "Regenerating teardrops" {
                regeneration_yields += 1;
                assert!(progress.completed >= last_regen_completed);
                last_regen_completed = progress.completed;
            }
        }
        assert!(finished);
        assert!(regeneration_yields >= COUNT / 16 * 2);
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(session.revision(), revision);
        let prepared = job.take_result().unwrap().unwrap();
        session.commit_copper_edit(prepared).unwrap();
        assert_eq!(session.revision(), revision + 1);
        assert_eq!(view(&session).teardrops().len(), COUNT);
        assert_eq!(first.derive(view(&session)).unwrap().vertices, original.vertices.map(|p| point(p.x_nm + dx, p.y_nm + dy)));
        session.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);
        assert_eq!(session.undo.len(), history.0);
    }

    /// At the 8,192-teardrop cap, neither the final regeneration transition nor the final
    /// completion step re-derives teardrops or performs an unbudgeted whole-board encode count.
    /// The spatial index, attachment sites and contact tables are freed at most 16 entries per
    /// unit before the swap; mid-pass cancellation leaves project, revision and Undo unchanged.
    #[test]
    fn regeneration_final_step_is_bounded_at_max_intents_and_cancel_leaves_session_unchanged() {
        use crate::board::teardrop::regeneration::take_work;
        use crate::board::track::{
            Track, Via,
            tests::{copper_layers, routed_fixture},
        };
        use crate::persistence::{decode_documents, take_board_record_writes};
        use std::sync::Arc;

        const COUNT: usize = edit::MAX_INTENTS;
        let mut session = routed_fixture();
        let board = view(&session).target.board;
        let copper_layer = copper_layers(&session)[0];
        let outline_layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let corners =
            [point(-5_000_000, -5_000_000), point(265_000_000, -5_000_000), point(265_000_000, 155_000_000), point(-5_000_000, 155_000_000)];
        session
            .apply(ADD_DRAWING, &json!({"board":board,"layer":outline_layer,"points":corners,"closed":true,"expected_revision":session.revision()}))
            .unwrap();
        let rules = Values { clearance_nm: 35_000, ..Values::default() };
        session.apply(SET_RULES, &json!({"board":board,"rules":rules,"expected_revision":session.revision()})).unwrap();

        let mut project = session.project().unwrap().clone();
        let mut first_record = None;
        {
            let board_data = Arc::make_mut(&mut project.board);
            for index in 0..COUNT {
                let col = (index % 128) as i64;
                let row = (index / 128) as i64;
                let at = point(col * 2_000_000, 20_000_000 + row * 2_000_000);
                let via = Uuid::from_u128(0x10_0000 + index as u128);
                let track = Uuid::from_u128(0x20_0000 + index as u128);
                let id = Uuid::from_u128(0x30_0000 + index as u128);
                board_data.vias.push(Via {
                    id: via,
                    net_assignment: None,
                    locked: false,
                    at,
                    diameter_nm: 500_000,
                    drill_nm: 300_000,
                    protection: None,
                    span: None,
                    test_points: Default::default(),
                    stitch_group: None,
                });
                board_data.tracks.push(Track {
                    id: track,
                    locked: false,
                    layer: copper_layer,
                    width_nm: 100_000,
                    start: at,
                    end: point(at.x_nm + 600_000, at.y_nm),
                });
                let record = Record { id, via, track, parameters: PARAMS };
                if first_record.is_none() {
                    first_record = Some(record);
                }
                board_data.teardrops.push(record);
            }
            board_data.vias.sort_by_key(|via| via.id);
            board_data.tracks.sort_by_key(|track| track.id);
            board_data.teardrops.sort_by_key(|record| record.id);
        }
        let saved = encode_documents(Arc::new(project)).unwrap();
        session.open_snapshot(decode_documents(&saved).unwrap());
        session.apply("project.rename", &json!({"name":"Max teardrop board"})).unwrap();
        session.apply("project.rename", &json!({"name":"Redo sentinel"})).unwrap();
        session.apply("edit.undo", &Value::Null).unwrap();

        let first = first_record.unwrap().on(view(&session).target);
        let original = first.derive(view(&session)).unwrap();
        let before = session.snapshot().unwrap();
        let before_bytes = encode_documents(before.clone()).unwrap();
        let revision = session.revision();
        let history = (session.undo.len(), session.redo.len());
        assert_eq!(view(&session).teardrops().len(), 8_192);
        assert!(history.0 > 0 && history.1 > 0);

        let (dx, dy) = (200_000, 200_000);
        let params = json!({"tracks":[first.track],"vias":[first.via],"dx_nm":dx,"dy_nm":dy,"expected_revision":revision});

        // Cancel mid-pass during small-step regeneration and confirm nothing changed.
        let mut canceled = session.prepare_copper_edit(MOVE_TRACKS, &params).unwrap();
        for _ in 0..50_000 {
            if canceled.progress().stage == "Regenerating teardrops" {
                break;
            }
            assert!(!canceled.step(256));
        }
        assert_eq!(canceled.progress().stage, "Regenerating teardrops");
        let _ = (take_derive_calls(), take_board_record_writes());
        assert!(!canceled.step(1));
        assert_eq!(take_derive_calls(), 1);
        assert_eq!(take_board_record_writes(), 0);
        assert!(canceled.take_result().unwrap().is_none());
        drop(canceled);

        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);
        assert_eq!(session.revision(), revision);
        assert_eq!((session.undo.len(), session.redo.len()), history);

        // Drain a fresh job at 8,192 teardrops and count work on every regeneration and
        // board-size-check step, using step(1) across the regeneration transition and final step.
        // PCB_TEARDROP_STEP_ONE=1 runs every phase at budget 1 and reports the largest step per phase.
        let step_one = std::env::var_os("PCB_TEARDROP_STEP_ONE").is_some();
        let job_timer = std::time::Instant::now();
        let mut job = session.prepare_copper_edit(MOVE_TRACKS, &params).unwrap();
        let mut pre_largest = std::time::Duration::ZERO;
        let mut pre_calls = 0usize;
        for _ in 0..2_000_000 {
            if job.progress().stage == "Regenerating teardrops" {
                break;
            }
            let started = std::time::Instant::now();
            assert!(!job.step(if step_one { 1 } else { 256 }));
            pre_largest = pre_largest.max(started.elapsed());
            pre_calls += 1;
        }
        assert_eq!(job.progress().stage, "Regenerating teardrops");

        let mut transitioned_on_step_one = false;
        let timer = std::time::Instant::now();
        let mut largest = std::time::Duration::ZERO;
        let mut calls = 0usize;
        let mut indexed = 0usize;
        let mut visited = 0usize;
        let mut checked = 0usize;
        let mut kept = 0usize;
        let mut released = 0usize;
        let _ = take_work();
        for _ in 0..1_000_000 {
            let progress = job.progress();
            if progress.stage != "Regenerating teardrops" {
                break;
            }
            // Every counted item needs at least one unit, so a budget below the remaining count
            // cannot reach the final swap: the transition always happens on a budget-1 step.
            let remaining = progress.total.saturating_sub(progress.completed);
            let budget = if step_one { 1 } else { remaining.saturating_sub(1).clamp(1, 256) };
            let _ = (take_derive_calls(), take_board_record_writes());
            let started = std::time::Instant::now();
            let done = job.step(budget);
            largest = largest.max(started.elapsed());
            calls += 1;
            let derives = take_derive_calls();
            let records = take_board_record_writes();
            let work = take_work();
            indexed += work.indexed;
            visited += work.visited;
            checked += work.checked;
            kept += work.kept;
            released += work.released;
            assert!(derives + work.indexed <= budget);
            assert!(work.visited + work.checked + work.released <= budget * 16);
            assert!(work.kept <= derives && !work.swapped);
            assert!(!done);
            assert_eq!(records, 0);
            if job.progress().stage == "Checking board size" {
                assert_eq!(budget, 1);
                assert_eq!(derives, 0);
                transitioned_on_step_one = true;
                break;
            }
        }
        eprintln!(
            "regeneration tracks={} vias={} intents={COUNT} calls={calls} largest_us={} elapsed_us={}",
            view(&session).tracks().len(),
            view(&session).vias().len(),
            largest.as_micros(),
            timer.elapsed().as_micros()
        );
        assert!(transitioned_on_step_one);
        assert_eq!(job.progress().stage, "Checking board size");
        assert!(indexed >= COUNT * 2);
        assert_eq!(kept, COUNT);
        assert!((COUNT..COUNT * 256).contains(&visited), "sparse index traversal visited {visited} nodes");
        // The attachment sites alone are COUNT entries; the index nodes and contact tables add more.
        assert!(released > COUNT, "released {released} working-state entries");
        eprintln!("regeneration_index indexed={indexed} visited={visited} checked={checked} kept={kept} released={released}");

        // First header unit (validated opening, zero teardrop re-derivation).
        let _ = (take_derive_calls(), take_board_record_writes());
        assert!(!job.step(1));
        assert_eq!(take_derive_calls(), 0);
        assert!(take_board_record_writes() <= 1);

        let mut size_check_yields = 1usize;
        let mut finished = false;
        let mut final_step_budget = 0usize;
        let mut final_step_derives = usize::MAX;
        let mut final_step_records = usize::MAX;
        let mut size_largest = std::time::Duration::ZERO;
        for _ in 0..2_000_000 {
            let progress = job.progress();
            // Batches of at most 256 stop exactly 8 units short of the total, so the final
            // steps always run at budget 1 whatever the header and footprint unit counts are.
            let remaining = progress.total.saturating_sub(progress.completed);
            let budget = if step_one || remaining <= 8 { 1 } else { (remaining - 8).min(256) };
            let _ = (take_derive_calls(), take_board_record_writes());
            let started = std::time::Instant::now();
            let done = job.step(budget);
            size_largest = size_largest.max(started.elapsed());
            let derives = take_derive_calls();
            let records = take_board_record_writes();
            assert_eq!(derives, 0);
            assert!(records <= budget);
            if done {
                finished = true;
                final_step_budget = budget;
                final_step_derives = derives;
                final_step_records = records;
                break;
            }
            size_check_yields += 1;
        }
        assert!(finished);
        if step_one {
            eprintln!(
                "teardrop_step_one_measure intents={COUNT} pre_calls={pre_calls} pre_largest_us={} regen_calls={calls} regen_largest_us={} size_calls={size_check_yields} size_largest_us={} job_elapsed_us={}",
                pre_largest.as_micros(),
                largest.as_micros(),
                size_largest.as_micros(),
                job_timer.elapsed().as_micros()
            );
        }
        assert_eq!(final_step_budget, 1);
        assert_eq!(final_step_derives, 0);
        assert!(final_step_records <= 1);
        assert!(size_check_yields >= 2);
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(session.revision(), revision);

        // Detach only the first via. Cancel after the O(1) private record swap, while the
        // save-size check is still pending and Undo/Redo both contain an entry.
        let detach = json!({"vias":[first.via],"dx_nm":dx,"dy_nm":dy,"expected_revision":revision});
        let mut canceled = session.prepare_copper_edit(MOVE_TRACKS, &detach).unwrap();
        let mut retained = 0usize;
        let mut swapped = false;
        let _ = take_work();
        for _ in 0..1_000_000 {
            let progress = canceled.progress();
            let remaining = progress.total.saturating_sub(progress.completed);
            let budget = if progress.stage == "Regenerating teardrops" { remaining.saturating_sub(1).clamp(1, 256) } else { 256 };
            assert!(!canceled.step(budget));
            let work = take_work();
            retained += work.kept;
            if work.swapped {
                assert_eq!(budget, 1);
                assert_eq!((work.kept, work.indexed, work.visited, work.checked), (0, 0, 0, 0));
                swapped = true;
                break;
            }
        }
        assert!(swapped);
        assert_eq!(retained, COUNT - 1);
        assert_eq!(canceled.progress().stage, "Checking board size");
        assert!(canceled.take_result().unwrap().is_none());
        drop(canceled);
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);
        assert_eq!(session.revision(), revision);
        assert_eq!((session.undo.len(), session.redo.len()), history);

        let prepared = job.take_result().unwrap().unwrap();
        session.commit_copper_edit(prepared).unwrap();
        assert_eq!(session.revision(), revision + 1);
        assert_eq!(session.undo.len(), history.0 + 1);
        assert!(session.redo.is_empty());
        assert_eq!(view(&session).teardrops().len(), COUNT);
        assert_eq!(first.derive(view(&session)).unwrap().vertices, original.vertices.map(|p| point(p.x_nm + dx, p.y_nm + dy)));
        session.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);
        assert_eq!(session.undo.len(), history.0);
    }

    /// A board with hundreds of graphics and zones is size-checked in bounded units: every step
    /// serializes at most its budget of board records (the metadata header steps one setup record
    /// at a time), dropping a job partway leaves project, revision and Undo unchanged, and budget-1
    /// stepping, one large step and a check resumed after stopping partway all count exactly the
    /// saved board document's bytes.
    #[test]
    fn board_size_check_header_is_bounded_resumable_and_byte_exact() {
        use crate::board::track::{
            Track, Via,
            tests::{copper_layers, routed_fixture},
        };
        use crate::persistence::{BoardSizeCheck, ENTRY_POINT, decode_documents, project_board_path, take_board_record_writes};
        use std::sync::Arc;

        const COUNT: usize = 64;
        const DRAWINGS: usize = 400;
        const ZONES: usize = 200;
        let mut session = routed_fixture();
        let board = view(&session).target.board;
        let copper_layer = copper_layers(&session)[0];
        let outline_layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let silkscreen_layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Silkscreen).unwrap().id;
        let corners =
            [point(-5_000_000, -5_000_000), point(265_000_000, -5_000_000), point(265_000_000, 155_000_000), point(-5_000_000, 155_000_000)];
        session
            .apply(ADD_DRAWING, &json!({"board":board,"layer":outline_layer,"points":corners,"closed":true,"expected_revision":session.revision()}))
            .unwrap();
        let rules = Values { clearance_nm: 35_000, ..Values::default() };
        session.apply(SET_RULES, &json!({"board":board,"rules":rules,"expected_revision":session.revision()})).unwrap();
        // One authored zone and one stroked graphic, far from the copper, as templates.
        let square =
            [point(200_000_000, 100_000_000), point(210_000_000, 100_000_000), point(210_000_000, 110_000_000), point(200_000_000, 110_000_000)];
        let nets = session.project().unwrap().inspect_net_registry().unwrap();
        session
            .apply(
                crate::board::zones::ADD_ZONE,
                &json!({"board":board,"layer":copper_layer,"target":{"kind":"derived","anchor":nets["nets"][0]["anchor"]},
                    "points":square,"expected_revision":session.revision()}),
            )
            .unwrap();
        session
            .apply(
                ADD_DRAWING,
                &json!({"board":board,"layer":silkscreen_layer,"points":square,"closed":true,"stroke_nm":150_000,"expected_revision":session.revision()}),
            )
            .unwrap();

        let mut project = session.project().unwrap().clone();
        let mut first_record = None;
        {
            let board_data = Arc::make_mut(&mut project.board);
            for index in 0..COUNT {
                let at = point(index as i64 * 2_000_000, 20_000_000);
                let via = Uuid::from_u128(0x10_0000 + index as u128);
                let track = Uuid::from_u128(0x20_0000 + index as u128);
                let id = Uuid::from_u128(0x30_0000 + index as u128);
                board_data.vias.push(Via {
                    id: via,
                    net_assignment: None,
                    locked: false,
                    at,
                    diameter_nm: 500_000,
                    drill_nm: 300_000,
                    protection: None,
                    span: None,
                    test_points: Default::default(),
                    stitch_group: None,
                });
                board_data.tracks.push(Track {
                    id: track,
                    locked: false,
                    layer: copper_layer,
                    width_nm: 100_000,
                    start: at,
                    end: point(at.x_nm + 600_000, at.y_nm),
                });
                let record = Record { id, via, track, parameters: PARAMS };
                if first_record.is_none() {
                    first_record = Some(record);
                }
                board_data.teardrops.push(record);
            }
            board_data.vias.sort_by_key(|via| via.id);
            board_data.tracks.sort_by_key(|track| track.id);
            board_data.teardrops.sort_by_key(|record| record.id);
            let zone = board_data.zones[0].clone();
            board_data.zones = (0..ZONES)
                .map(|index| {
                    let mut copy = zone.clone();
                    copy.id = Uuid::from_u128(0x40_0000 + index as u128);
                    copy
                })
                .collect();
            let graphics = board_data.drawings.as_mut().unwrap();
            let stroked = graphics.items.iter().find(|item| item.stroke_nm.is_some()).unwrap().clone();
            graphics.items.extend((0..DRAWINGS).map(|index| {
                let mut copy = stroked.clone();
                copy.id = Uuid::from_u128(0x50_0000 + index as u128);
                copy
            }));
            graphics.items.sort_by_key(|item| item.id);
        }
        let saved = encode_documents(Arc::new(project)).unwrap();
        session.open_snapshot(decode_documents(&saved).unwrap());
        session.apply("project.rename", &json!({"name":"Header-heavy board"})).unwrap();
        assert_eq!(view(&session).zones().len(), ZONES);
        assert!(view(&session).drawings().len() >= DRAWINGS + 2);
        assert_eq!(view(&session).teardrops().len(), COUNT);

        let before = session.snapshot().unwrap();
        // A lower bound on the size check's units: one per setup record, graphics layer and item,
        // zone and arc, the metadata header's opening and closing units (the "2"), and at least
        // one per baseline entry.
        let header_units = {
            let setup = before.board.setup.as_ref().unwrap();
            let baseline = before.board.baseline.as_ref().map_or(0, |b| 1 + b.components.len() + b.nets.len());
            let graphics = before.board.drawings.as_ref().unwrap();
            2 + setup.materials().len()
                + setup.layers().len()
                + setup.stackup().strata.len()
                + baseline
                + graphics.layers.len()
                + graphics.items.len()
                + before.board.zones.len()
                + before.board.arcs.len()
        };
        assert!(header_units > DRAWINGS + ZONES);
        let before_bytes = encode_documents(before.clone()).unwrap();
        let revision = session.revision();
        let history = (session.undo.len(), session.redo.len());
        assert!(history.0 > 0);
        let first = first_record.unwrap().on(view(&session).target);
        let params = json!({"tracks":[first.track],"vias":[first.via],"dx_nm":200_000,"dy_nm":200_000,"expected_revision":revision});

        // Stop a job partway through the size check (inside zone validation, the header and the
        // graphics) and drop it.
        let mut canceled = session.prepare_copper_edit(MOVE_TRACKS, &params).unwrap();
        for _ in 0..50_000 {
            if canceled.progress().stage == "Checking board size" {
                break;
            }
            assert!(!canceled.step(256));
        }
        assert_eq!(canceled.progress().stage, "Checking board size");
        assert_eq!(canceled.progress().completed, 0);
        for expected in 1..=DRAWINGS {
            let _ = (take_derive_calls(), take_board_record_writes());
            assert!(!canceled.step(1));
            assert_eq!(take_derive_calls(), 0);
            assert!(take_board_record_writes() <= 1);
            assert_eq!(canceled.progress().completed, expected);
        }
        assert!(canceled.progress().completed < header_units);
        assert!(canceled.take_result().unwrap().is_none());
        drop(canceled);

        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);
        assert_eq!(session.revision(), revision);
        assert_eq!((session.undo.len(), session.redo.len()), history);

        // A fresh job drains the size check with mixed budgets: every unfinished step does exactly
        // its budget of units and serializes at most that many records, and progress reaches total.
        let mut job = session.prepare_copper_edit(MOVE_TRACKS, &params).unwrap();
        for _ in 0..50_000 {
            if job.progress().stage == "Checking board size" {
                break;
            }
            assert!(!job.step(256));
        }
        assert_eq!(job.progress().stage, "Checking board size");
        let mut last = 0usize;
        let mut finished = false;
        for budget in [1usize, 7, 64].into_iter().cycle().take(50_000) {
            let _ = (take_derive_calls(), take_board_record_writes());
            let done = job.step(budget);
            assert_eq!(take_derive_calls(), 0);
            assert!(take_board_record_writes() <= budget);
            if done {
                finished = true;
                break;
            }
            let progress = job.progress();
            assert_eq!(progress.stage, "Checking board size");
            assert_eq!(progress.completed, last + budget);
            assert!(progress.completed <= progress.total);
            last = progress.completed;
        }
        assert!(finished);
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        let prepared = job.take_result().unwrap().unwrap();
        session.commit_copper_edit(prepared).unwrap();
        assert_eq!(session.revision(), revision + 1);

        // The real serializer, one large step, budget-1 stepping and a check stopped mid-header
        // then resumed all count the same board document bytes.
        let committed = session.snapshot().unwrap();
        let documents = encode_documents(committed.clone()).unwrap();
        let saved_board = documents[&project_board_path(&documents[ENTRY_POINT]).unwrap().unwrap()].len();
        let mut whole = BoardSizeCheck::new(true);
        assert!(whole.step(&committed, usize::MAX).unwrap());
        assert_eq!(whole.byte_count(), saved_board);
        let (whole_completed, total) = whole.progress(&committed);
        assert_eq!(whole_completed, total);

        let mut single = BoardSizeCheck::new(true);
        let mut steps = 0usize;
        let mut previous_total = 0usize;
        let _ = take_board_record_writes();
        crate::board::zones::ZONE_TOTAL_WALKS.set(0);
        while !single.step(&committed, 1).unwrap() {
            assert!(take_board_record_writes() <= 1);
            steps += 1;
            let (completed, running_total) = single.progress(&committed);
            assert_eq!(completed, steps);
            assert!(completed <= running_total && running_total <= total);
            assert!(running_total >= previous_total);
            previous_total = running_total;
        }
        assert!(take_board_record_writes() <= 1);
        assert!(steps >= header_units);
        // Polling after every unit walks the zones once, at the first poll, not once per poll.
        assert_eq!(crate::board::zones::ZONE_TOTAL_WALKS.get(), 1);
        assert_eq!(single.progress(&committed), (total, total));
        assert_eq!(single.byte_count(), saved_board);

        let mut resumed = BoardSizeCheck::new(true);
        for _ in 0..header_units / 2 {
            assert!(!resumed.step(&committed, 1).unwrap());
        }
        let (completed, running_total) = resumed.progress(&committed);
        assert_eq!(completed, header_units / 2);
        assert!(completed <= running_total && running_total <= total);
        assert!(resumed.step(&committed, usize::MAX).unwrap());
        assert_eq!(resumed.progress(&committed), (total, total));
        assert_eq!(resumed.byte_count(), saved_board);
    }

    /// A board with a large accepted baseline validates and encodes the baseline in bounded,
    /// cancellable units: every step respects its per-call budget, dropping a job mid-baseline
    /// leaves project, revision and Undo unchanged, resumable encoding
    /// matches single-shot `Baseline::encode` and the saved board document byte-for-byte, and
    /// resumable validation still rejects non-canonical baselines.
    #[test]
    fn board_size_check_large_baseline_is_bounded_resumable_and_byte_exact() {
        use crate::board::track::{
            Track, Via,
            tests::{copper_layers, routed_fixture},
        };
        use crate::board::update::{BaselineEncoding, DISPLAY_FORMAT, NET_ORIGIN_FORMAT, NetState, TerminalKey};
        use crate::persistence::{BoardSizeCheck, ENTRY_POINT, decode_documents, project_board_path, take_board_record_writes};
        use std::sync::Arc;

        const COUNT: usize = 16;
        const EXTRA_COMPONENTS: usize = 500;
        const EXTRA_NETS: usize = EXTRA_COMPONENTS;
        let mut session = routed_fixture();
        let board = view(&session).target.board;
        let copper_layer = copper_layers(&session)[0];
        let outline_layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let corners =
            [point(-5_000_000, -5_000_000), point(265_000_000, -5_000_000), point(265_000_000, 155_000_000), point(-5_000_000, 155_000_000)];
        session
            .apply(ADD_DRAWING, &json!({"board":board,"layer":outline_layer,"points":corners,"closed":true,"expected_revision":session.revision()}))
            .unwrap();
        let rules = Values { clearance_nm: 35_000, ..Values::default() };
        session.apply(SET_RULES, &json!({"board":board,"rules":rules,"expected_revision":session.revision()})).unwrap();

        let mut project = session.project().unwrap().clone();
        let mut first_record = None;
        {
            let board_data = Arc::make_mut(&mut project.board);
            for index in 0..COUNT {
                let at = point(index as i64 * 2_000_000, 20_000_000);
                let via = Uuid::from_u128(0x10_0000 + index as u128);
                let track = Uuid::from_u128(0x20_0000 + index as u128);
                let id = Uuid::from_u128(0x30_0000 + index as u128);
                board_data.vias.push(Via {
                    id: via,
                    net_assignment: None,
                    locked: false,
                    at,
                    diameter_nm: 500_000,
                    drill_nm: 300_000,
                    protection: None,
                    span: None,
                    test_points: Default::default(),
                    stitch_group: None,
                });
                board_data.tracks.push(Track {
                    id: track,
                    locked: false,
                    layer: copper_layer,
                    width_nm: 100_000,
                    start: at,
                    end: point(at.x_nm + 600_000, at.y_nm),
                });
                let record = Record { id, via, track, parameters: PARAMS };
                if first_record.is_none() {
                    first_record = Some(record);
                }
                board_data.teardrops.push(record);
            }
            board_data.vias.sort_by_key(|via| via.id);
            board_data.tracks.sort_by_key(|track| track.id);
            board_data.teardrops.sort_by_key(|record| record.id);

            let baseline = Arc::make_mut(board_data.baseline.as_mut().unwrap());
            let template = baseline.components.values().next().unwrap().clone();
            assert!(template.terminals.len() >= 2);
            let stores_display = matches!(baseline.format.as_str(), DISPLAY_FORMAT | NET_ORIGIN_FORMAT);
            for index in 0..EXTRA_COMPONENTS {
                let id = 10_000 + index as u64;
                let mut copy = template.clone();
                copy.reference = format!("R{id}");
                baseline.components.insert(id, copy);
            }
            for pair in 0..(EXTRA_COMPONENTS / 2) {
                let left = 10_000 + (pair * 2) as u64;
                let right = left + 1;
                for (pin_index, pin) in [&template.terminals[0], &template.terminals[1]].into_iter().enumerate() {
                    let net_index = pair * 2 + pin_index;
                    let name = format!("BNET_{net_index}");
                    baseline.nets.push(NetState {
                        display_name: stores_display.then(|| name.clone()),
                        terminals: vec![
                            TerminalKey { component: left, terminal: pin.clone() },
                            TerminalKey { component: right, terminal: pin.clone() },
                        ],
                        names: vec![name],
                        origin: None,
                    });
                }
            }
            baseline.nets.sort_by(|left, right| left.terminals.cmp(&right.terminals));
        }
        project.numeric_id_high_water = Some(project.allocation_high_water());
        let saved = encode_documents(Arc::new(project)).unwrap();
        session.open_snapshot(decode_documents(&saved).unwrap());
        session.apply("project.rename", &json!({"name":"Large baseline board"})).unwrap();

        let before = session.snapshot().unwrap();
        let baseline = before.board.baseline.as_ref().unwrap();
        assert!(baseline.components.len() >= EXTRA_COMPONENTS);
        assert!(baseline.nets.len() >= EXTRA_NETS);
        let setup_units = {
            let setup = before.board.setup.as_ref().unwrap();
            1 + setup.materials().len() + setup.layers().len() + setup.stackup().strata.len()
        };
        // A lower bound on the baseline's encoding steps: validation and emission each visit
        // every component and net at least once.
        let baseline_units = 2 * (1 + baseline.components.len() + baseline.nets.len());
        // Pause points inside the size check, where the large baseline dominates the step count.
        let before_units = {
            let mut check = BoardSizeCheck::new(true);
            assert!(check.step(&before, usize::MAX).unwrap());
            check.progress(&before).1
        };
        assert!(before_units > setup_units + baseline_units);
        let mid_components = before_units / 3;
        let mid_nets = 2 * before_units / 3;

        let before_bytes = encode_documents(before.clone()).unwrap();
        let revision = session.revision();
        let history = (session.undo.len(), session.redo.len());
        assert!(history.0 > 0);
        let first = first_record.unwrap().on(view(&session).target);
        let params = json!({"tracks":[first.track],"vias":[first.via],"dx_nm":200_000,"dy_nm":200_000,"expected_revision":revision});

        // Cancel a third and two thirds of the way through the size check (inside the large
        // baseline) and confirm nothing changed.
        for stop_at in [mid_components, mid_nets] {
            let mut canceled = session.prepare_copper_edit(MOVE_TRACKS, &params).unwrap();
            for _ in 0..50_000 {
                if canceled.progress().stage == "Checking board size" {
                    break;
                }
                assert!(!canceled.step(256));
            }
            assert_eq!(canceled.progress().stage, "Checking board size");
            assert_eq!(canceled.progress().completed, 0);
            for expected in 1..=stop_at {
                let _ = (take_derive_calls(), take_board_record_writes());
                assert!(!canceled.step(1));
                assert_eq!(take_derive_calls(), 0);
                assert!(take_board_record_writes() <= 1);
                assert_eq!(canceled.progress().completed, expected);
            }
            assert!(canceled.take_result().unwrap().is_none());
            drop(canceled);

            assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
            assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);
            assert_eq!(session.revision(), revision);
            assert_eq!((session.undo.len(), session.redo.len()), history);
        }

        // Drain a fresh job with mixed budgets: every step respects its budget and advances
        // progress monotonically without re-deriving teardrops.
        let mut job = session.prepare_copper_edit(MOVE_TRACKS, &params).unwrap();
        for _ in 0..50_000 {
            if job.progress().stage == "Checking board size" {
                break;
            }
            assert!(!job.step(256));
        }
        assert_eq!(job.progress().stage, "Checking board size");
        let mut last = 0usize;
        let mut finished = false;
        for budget in [1usize, 13, 64].into_iter().cycle().take(50_000) {
            let _ = (take_derive_calls(), take_board_record_writes());
            let done = job.step(budget);
            assert_eq!(take_derive_calls(), 0);
            assert!(take_board_record_writes() <= budget);
            if done {
                finished = true;
                break;
            }
            let progress = job.progress();
            assert_eq!(progress.stage, "Checking board size");
            assert_eq!(progress.completed, last + budget);
            assert!(progress.completed <= progress.total);
            last = progress.completed;
        }
        assert!(finished);
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        let prepared = job.take_result().unwrap().unwrap();
        session.commit_copper_edit(prepared).unwrap();
        assert_eq!(session.revision(), revision + 1);

        // Stepped embedded baseline encoding matches single-shot `Baseline::encode` byte-for-byte.
        let committed = session.snapshot().unwrap();
        let committed_baseline = committed.board.baseline.as_ref().unwrap();
        let single_shot = committed_baseline.encode().unwrap();
        let mut expected_indented = Vec::with_capacity(single_shot.len() + 4096);
        for (index, line) in single_shot.split(|byte| *byte == b'\n').enumerate() {
            if index != 0 {
                expected_indented.extend_from_slice(b"\n  ");
            }
            expected_indented.extend_from_slice(line);
        }
        let mut stepped_bytes = Vec::with_capacity(expected_indented.len());
        let mut encoding = BaselineEncoding::default();
        let mut baseline_step_count = 0usize;
        loop {
            let _ = take_board_record_writes();
            let done = encoding.step(committed_baseline, &mut stepped_bytes, true).unwrap();
            assert_eq!(take_board_record_writes(), 0);
            baseline_step_count += 1;
            if done {
                break;
            }
        }
        assert!(baseline_step_count >= baseline_units);
        assert_eq!(stepped_bytes, expected_indented);

        // Whole-step, budget-1, and mid-baseline-resumed board size checks all match the saved board.
        let documents = encode_documents(committed.clone()).unwrap();
        let saved_board_bytes = &documents[&project_board_path(&documents[ENTRY_POINT]).unwrap().unwrap()];
        let mut expected_embedded = Vec::with_capacity(stepped_bytes.len() + 18);
        expected_embedded.extend_from_slice(b"  \"baseline\": ");
        expected_embedded.extend_from_slice(&stepped_bytes);
        expected_embedded.extend_from_slice(b",\n");
        assert!(saved_board_bytes.windows(expected_embedded.len()).any(|window| window == expected_embedded.as_slice()));
        let saved_board = saved_board_bytes.len();
        let mut whole = BoardSizeCheck::new(true);
        assert!(whole.step(&committed, usize::MAX).unwrap());
        assert_eq!(whole.byte_count(), saved_board);
        let (whole_completed, total) = whole.progress(&committed);
        assert_eq!(whole_completed, total);

        let mut single = BoardSizeCheck::new(true);
        let mut steps = 0usize;
        let _ = take_board_record_writes();
        while !single.step(&committed, 1).unwrap() {
            assert!(take_board_record_writes() <= 1);
            steps += 1;
            let (completed, running_total) = single.progress(&committed);
            assert_eq!(completed, steps);
            assert!(completed <= running_total && running_total <= total);
        }
        assert!(take_board_record_writes() <= 1);
        assert!(steps >= setup_units + baseline_units);
        assert_eq!(single.progress(&committed), (total, total));
        assert_eq!(single.byte_count(), saved_board);

        for pause_at in [mid_components, mid_nets] {
            let mut resumed = BoardSizeCheck::new(true);
            for _ in 0..pause_at {
                assert!(!resumed.step(&committed, 1).unwrap());
            }
            let (completed, running_total) = resumed.progress(&committed);
            assert_eq!(completed, pause_at);
            assert!(completed <= running_total && running_total <= total);
            assert!(resumed.step(&committed, usize::MAX).unwrap());
            assert_eq!(resumed.progress(&committed), (total, total));
            assert_eq!(resumed.byte_count(), saved_board);
        }

        // Resumable validation still rejects a non-canonical baseline.
        let mut invalid = (*committed).clone();
        Arc::make_mut(Arc::make_mut(&mut invalid.board).baseline.as_mut().unwrap()).nets.swap(0, 1);
        let mut bad = BoardSizeCheck::new(true);
        let mut error = None;
        for _ in 0..=total {
            match bad.step(&invalid, 1) {
                Ok(true) => break,
                Ok(false) => {}
                Err(err) => {
                    error = Some(err);
                    break;
                }
            }
        }
        assert!(error.unwrap().contains("canonical"));
    }

    /// A single baseline net with 8,192 terminals validates and writes one baseline encoding step
    /// (at most one terminal) per budget unit, cancels cleanly mid-net
    /// without mutating project state, and emits bytes identical to `serde_json`, single-shot
    /// `Baseline::encode`, and the saved `board.json` document.
    #[test]
    fn board_size_check_single_large_baseline_net_is_bounded_resumable_and_byte_exact() {
        use crate::board::track::{
            Track, Via,
            tests::{copper_layers, routed_fixture},
        };
        use crate::board::update::{BaselineEncoding, DISPLAY_FORMAT, NET_ORIGIN_FORMAT, NetState, Package, PartInstanceState, TerminalKey};
        use crate::library::{MAX_TERMINALS, parts::PadIds};
        use crate::persistence::{BoardSizeCheck, ENTRY_POINT, decode_documents, project_board_path, take_board_record_writes};
        use std::sync::Arc;

        const WIDE_PARTS: usize = 8;
        const WIDE_TERMINALS: usize = WIDE_PARTS * MAX_TERMINALS;
        assert_eq!(WIDE_TERMINALS, 8_192);

        let mut session = routed_fixture();
        let board = view(&session).target.board;
        let copper_layer = copper_layers(&session)[0];
        let outline_layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let corners =
            [point(-5_000_000, -5_000_000), point(265_000_000, -5_000_000), point(265_000_000, 155_000_000), point(-5_000_000, 155_000_000)];
        session
            .apply(ADD_DRAWING, &json!({"board":board,"layer":outline_layer,"points":corners,"closed":true,"expected_revision":session.revision()}))
            .unwrap();
        let rules = Values { clearance_nm: 35_000, ..Values::default() };
        session.apply(SET_RULES, &json!({"board":board,"rules":rules,"expected_revision":session.revision()})).unwrap();

        let mut project = session.project().unwrap().clone();
        let via = Uuid::from_u128(0x40_0001);
        let track = Uuid::from_u128(0x40_0002);
        let teardrop_id = Uuid::from_u128(0x40_0003);
        let first_record;
        {
            let board_data = Arc::make_mut(&mut project.board);
            let at = point(10_000_000, 20_000_000);
            board_data.vias.push(Via {
                id: via,
                net_assignment: None,
                locked: false,
                at,
                diameter_nm: 500_000,
                drill_nm: 300_000,
                protection: None,
                span: None,
                test_points: Default::default(),
                stitch_group: None,
            });
            board_data.tracks.push(Track {
                id: track,
                locked: false,
                layer: copper_layer,
                width_nm: 100_000,
                start: at,
                end: point(at.x_nm + 600_000, at.y_nm),
            });
            first_record = Record { id: teardrop_id, via, track, parameters: PARAMS };
            board_data.teardrops.push(first_record);
            board_data.vias.sort_by_key(|item| item.id);
            board_data.tracks.sort_by_key(|item| item.id);
            board_data.teardrops.sort_by_key(|item| item.id);

            let base_def = board_data.definitions.values().next().unwrap().as_ref().clone();
            let base_pad = base_def.pads[0].clone();
            let pins: Vec<String> = (1..=MAX_TERMINALS).map(|pin| format!("P{pin:04}")).collect();
            let mut wide_def = base_def;
            wide_def.id = "wide-1024".into();
            wide_def.name = "Wide 1024".into();
            wide_def.pads = pins
                .iter()
                .enumerate()
                .map(|(index, pin)| {
                    let mut pad = base_pad.clone();
                    pad.number = pin.clone();
                    pad.center = point((index % 32) as i64 * 1_000_000, (index / 32) as i64 * 1_000_000);
                    pad
                })
                .collect();
            let wide_key = (wide_def.library.clone(), wide_def.id.clone(), wide_def.revision);
            board_data.definitions.insert(wide_key.clone(), Arc::new(wide_def));
            let wide_package = Package {
                library: Some(wide_key.0),
                definition: wide_key.1,
                revision: wide_key.2,
                mapping: pins.iter().map(|pin| (pin.clone(), PadIds::One(pin.clone()))).collect(),
                unconnected_pads: Vec::new(),
            };

            let baseline = Arc::make_mut(board_data.baseline.as_mut().unwrap());
            let template = baseline.components.values().next().unwrap().clone();
            let stores_display = matches!(baseline.format.as_str(), DISPLAY_FORMAT | NET_ORIGIN_FORMAT);
            let mut wide_terminals = Vec::with_capacity(WIDE_TERMINALS);
            for part_index in 0..WIDE_PARTS {
                let id = 20_000 + part_index as u64;
                baseline.components.insert(
                    id,
                    PartInstanceState {
                        library: template.library.clone(),
                        definition: template.definition.clone(),
                        revision: template.revision,
                        reference: format!("U{id}"),
                        value: template.value.clone(),
                        primary_quantity: template.primary_quantity.clone(),
                        terminals: pins.clone(),
                        package: Some(wide_package.clone()),
                    },
                );
                for pin in &pins {
                    wide_terminals.push(TerminalKey { component: id, terminal: pin.clone() });
                }
            }
            baseline.nets.push(NetState {
                display_name: stores_display.then(|| "WIDE_NET".to_string()),
                terminals: wide_terminals,
                names: vec!["WIDE_NET".to_string()],
                origin: None,
            });
            baseline.nets.sort_by(|left, right| left.terminals.cmp(&right.terminals));
        }

        project.numeric_id_high_water = Some(project.allocation_high_water());
        let saved = encode_documents(Arc::new(project)).unwrap();
        session.open_snapshot(decode_documents(&saved).unwrap());
        session.apply("project.rename", &json!({"name":"Single wide baseline net"})).unwrap();

        let before = session.snapshot().unwrap();
        let baseline = before.board.baseline.as_ref().unwrap();
        let wide_index = baseline.nets.iter().position(|net| net.terminals.len() == WIDE_TERMINALS).unwrap();
        let expected_total_terminals: usize = baseline.nets.iter().map(|net| net.terminals.len()).sum();
        // The wide net's per-terminal validation and emission steps dominate the size check, so
        // its midpoint lies inside that net.
        let before_units = {
            let mut check = BoardSizeCheck::new(true);
            assert!(check.step(&before, usize::MAX).unwrap());
            check.progress(&before).1
        };
        assert!(before_units > 4 * WIDE_TERMINALS);
        let mid_wide_net = before_units / 2;

        let before_bytes = encode_documents(before.clone()).unwrap();
        let revision = session.revision();
        let history = (session.undo.len(), session.redo.len());
        let first = first_record.on(view(&session).target);
        let params = json!({"tracks":[first.track],"vias":[first.via],"dx_nm":200_000,"dy_nm":200_000,"expected_revision":revision});

        // Cancel in the middle of the 8,192-terminal net: each step(1) writes at most one board
        // record, and dropping leaves snapshot, saved bytes, revision, and Undo/Redo unchanged.
        let mut canceled = session.prepare_copper_edit(MOVE_TRACKS, &params).unwrap();
        for _ in 0..50_000 {
            if canceled.progress().stage == "Checking board size" {
                break;
            }
            assert!(!canceled.step(256));
        }
        assert_eq!(canceled.progress().stage, "Checking board size");
        for expected in 1..=mid_wide_net {
            let _ = (take_derive_calls(), take_board_record_writes());
            assert!(!canceled.step(1));
            assert_eq!(take_derive_calls(), 0);
            assert!(take_board_record_writes() <= 1);
            assert_eq!(canceled.progress().completed, expected);
        }
        assert!(canceled.take_result().unwrap().is_none());
        drop(canceled);

        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);
        assert_eq!(session.revision(), revision);
        assert_eq!((session.undo.len(), session.redo.len()), history);

        // Stepped embedded encoding takes at least four steps per terminal (two validation passes,
        // the membership release and emission), matches single-shot `Baseline::encode()`, matches
        // `serde_json::to_vec` for the wide net,
        // and appears verbatim inside the saved `board.json`.
        let single_shot = baseline.encode().unwrap();
        let serde_wide = serde_json::to_vec(&baseline.nets[wide_index]).unwrap();
        let mut expected_wide_line = Vec::with_capacity(serde_wide.len() + 5);
        expected_wide_line.extend_from_slice(b"    ");
        expected_wide_line.extend_from_slice(&serde_wide);
        expected_wide_line.push(b'\n');
        assert!(single_shot.windows(expected_wide_line.len()).any(|window| window == expected_wide_line.as_slice()));

        let mut expected_indented = Vec::with_capacity(single_shot.len() + 4096);
        for (index, line) in single_shot.split(|byte| *byte == b'\n').enumerate() {
            if index != 0 {
                expected_indented.extend_from_slice(b"\n  ");
            }
            expected_indented.extend_from_slice(line);
        }

        let mut stepped_bytes = Vec::with_capacity(expected_indented.len());
        let mut encoding = BaselineEncoding::default();
        let mut step_count = 0usize;
        loop {
            let _ = take_board_record_writes();
            let done = encoding.step(baseline, &mut stepped_bytes, true).unwrap();
            assert_eq!(take_board_record_writes(), 0);
            step_count += 1;
            if done {
                break;
            }
        }
        assert!(step_count >= 4 * expected_total_terminals);
        assert_eq!(stepped_bytes, expected_indented);

        let saved_board_bytes = &before_bytes[&project_board_path(&before_bytes[ENTRY_POINT]).unwrap().unwrap()];
        let mut expected_embedded = Vec::with_capacity(stepped_bytes.len() + 18);
        expected_embedded.extend_from_slice(b"  \"baseline\": ");
        expected_embedded.extend_from_slice(&stepped_bytes);
        expected_embedded.extend_from_slice(b",\n");
        assert!(saved_board_bytes.windows(expected_embedded.len()).any(|window| window == expected_embedded.as_slice()));

        let mut single = BoardSizeCheck::new(true);
        let _ = take_board_record_writes();
        while !single.step(&before, 1).unwrap() {
            assert!(take_board_record_writes() <= 1);
        }
        assert!(take_board_record_writes() <= 1);
        assert_eq!(single.byte_count(), saved_board_bytes.len());
    }

    /// A copper job dropped while its board size check is inside several named layer groups
    /// publishes nothing: each `step(1)` writes at most one board record and advances progress by
    /// one, and project, saved bytes, revision and Undo/Redo stay unchanged. A fresh job then
    /// publishes the move with every group kept. The stepped header itself is
    /// `persistence::documents::tests::board_size_check_steps_layer_groups_one_record_per_unit`.
    #[test]
    fn board_size_check_layer_groups_cancel_without_publishing() {
        use crate::persistence::take_board_record_writes;
        use std::sync::Arc;

        const GROUPS: usize = 6;
        let (mut session, intent) = checked_site();
        // A board-setup edit does not regenerate teardrops, so it is refused while the intent is
        // active: lift the intent, add the layer groups, then re-add the same checked intent.
        let lift = json!({"board":intent.board.board,"expected_revision":session.revision(),"edits":{"add":[],"remove":[intent.id]}});
        session.execute(EDIT_TEARDROPS, &lift).unwrap();
        let setup = session.project().unwrap().board_setup().unwrap().clone();
        let copper: Vec<_> = setup.copper_stack().map(|facts| facts.layer).collect();
        let mut grouped = json!(setup);
        grouped["stackup"]["layer_groups"] = Value::Array(
            (0..GROUPS).map(|index| json!({"id":crate::fresh_id().unwrap(),"name":format!("Probe group {index}"),"layers":copper})).collect(),
        );
        session.apply(crate::SET_BOARD_SETUP, &json!({"setup":grouped,"expected_revision":session.revision()})).unwrap();
        let restore = json!({"board":intent.board.board,"expected_revision":session.revision(),"edits":{"add":[Record::from(intent)],"remove":[]}});
        session.execute(EDIT_TEARDROPS, &restore).unwrap();
        assert_eq!(view(&session).teardrops(), &[Record::from(intent)]);

        let before = session.snapshot().unwrap();
        let setup = before.board.setup.as_ref().unwrap();
        assert_eq!(setup.stackup().layer_groups.len(), GROUPS);
        assert!(before.board.zones.is_empty() && before.board.arcs.is_empty());
        // Units before the first group record: three board checks (the zone count, the skipped
        // zone rows and the identity release; regeneration already validated the teardrops), the
        // header opening, and one per setup material, layer and stratum. Stop halfway through the
        // group records.
        let stop_at = 3 + 1 + setup.materials().len() + setup.layers().len() + setup.stackup().strata.len() + GROUPS / 2;
        let before_bytes = encode_documents(before.clone()).unwrap();
        let revision = session.revision();
        let history = (session.undo.len(), session.redo.len());
        assert!(history.0 > 0);
        let params = json!({"tracks":[intent.track],"vias":[intent.via],"dx_nm":200_000,"dy_nm":200_000,"expected_revision":revision});

        let mut canceled = session.prepare_copper_edit(MOVE_TRACKS, &params).unwrap();
        for _ in 0..50_000 {
            if canceled.progress().stage == "Checking board size" {
                break;
            }
            assert!(!canceled.step(256));
        }
        assert_eq!(canceled.progress().stage, "Checking board size");
        assert_eq!(canceled.progress().completed, 0);
        for expected in 1..=stop_at {
            let _ = (take_derive_calls(), take_board_record_writes());
            assert!(!canceled.step(1));
            assert_eq!(take_derive_calls(), 0);
            assert!(take_board_record_writes() <= 1);
            assert_eq!(canceled.progress().completed, expected);
        }
        assert!(canceled.progress().total > stop_at);
        assert!(canceled.take_result().unwrap().is_none());
        drop(canceled);

        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);
        assert_eq!(session.revision(), revision);
        assert_eq!((session.undo.len(), session.redo.len()), history);

        let mut job = session.prepare_copper_edit(MOVE_TRACKS, &params).unwrap();
        let mut finished = false;
        for _ in 0..50_000 {
            let _ = take_board_record_writes();
            if job.step(1) {
                finished = true;
                break;
            }
            assert!(take_board_record_writes() <= 1);
        }
        assert!(finished);
        let prepared = job.take_result().unwrap().unwrap();
        session.commit_copper_edit(prepared).unwrap();
        assert_eq!(session.revision(), revision + 1);
        assert_eq!(session.snapshot().unwrap().board.setup.as_ref().unwrap().stackup().layer_groups.len(), GROUPS);
    }

    /// The move topology matches the authoring oracle for touching polygons, a nested cutout and an open edge.
    #[test]
    fn move_outline_matches_authoring_for_touching_contours() {
        use crate::board::{
            drc::{MoveEdge, MoveOutline},
            geometry::Contour,
        };
        use std::sync::Arc;
        let (session, intent) = checked_site();
        let mut project = session.project().unwrap().clone();
        let drawings = &mut Arc::make_mut(&mut project.board).drawings.as_mut().unwrap().items;
        let template = drawings[0].clone();
        drawings.clear();
        for (i, (x, y, w, h)) in [(0, 0, 100, 100), (100, 10, 50, 50), (130, 30, 50, 50), (10, 10, 30, 30)].into_iter().enumerate() {
            drawings.push(crate::board::drawing::Drawing {
                id: Uuid::from_u128(50 + i as u128),
                points: vec![point(x, y), point(x + w, y), point(x + w, y + h), point(x, y + h)],
                ..template.clone()
            });
        }
        drawings.push(crate::board::drawing::Drawing {
            id: Uuid::from_u128(55),
            points: vec![point(40, 75), point(70, 75)],
            closed: false,
            ..template
        });
        // Same-component cutouts: the left square has the smaller right bound but the
        // right square has the smaller ID. Both enclose the point (25,25).
        drawings.push(crate::board::drawing::Drawing {
            id: Uuid::from_u128(1),
            points: vec![point(20, 20), point(55, 20), point(55, 55), point(20, 55)],
            ..drawings[3].clone()
        });
        let board = project.board_view(intent.board).unwrap();
        let expected = board.outline_edges();
        let mut build = MoveOutline::new(board);
        let actual = (0..4096).find_map(|_| build.step(board).unwrap()).unwrap();
        for (x, y, on_board) in [(5, 5, true), (25, 25, false), (140, 40, true), (170, 75, true), (50, 75, true), (190, 75, false)] {
            let shape = Contour::capsule(point(x, y), point(x, y), 0.);
            assert_eq!(actual.contains(&shape), on_board);
            assert_eq!(actual.contains(&shape), expected.contains(&shape));
            let mut decision = MoveEdge::new(&actual);
            let hit = (0..4096).find_map(|_| decision.step(&actual, &shape).unwrap()).unwrap();
            assert_eq!(hit.outside, !on_board);
            assert_eq!(Some(hit.edge), expected.blocking_edge(&shape, !on_board));
            if (x, y) == (25, 25) {
                assert_eq!(hit.edge.0, Uuid::from_u128(1));
            }
        }
    }

    /// Drop the private job during final cutout attribution, then compare a complete refusal to authoring.
    #[test]
    fn moved_via_steps_final_nested_cutout_decision() {
        use crate::board::{drc::EDGE_VISITS, geometry::Contour};
        use std::sync::Arc;

        let (mut session, intent) = checked_site();
        let dx = 10_000_000;
        let cy = 20_000_000;
        let core = intent.derive(view(&session)).unwrap().vertices.map(|p| point(p.x_nm + dx, p.y_nm));
        let shape = Contour::quadrilateral(core);
        let mut project = session.project().unwrap().clone();
        let drawings = &mut Arc::make_mut(&mut project.board).drawings.as_mut().unwrap().items;
        let template = drawings.pop().unwrap();
        for i in 0..512u32 {
            let r = if i == 0 { 15_000_000 } else { 2_000_000 - i64::from(i) * 1000 };
            drawings.push(crate::board::drawing::Drawing {
                id: Uuid::from_u128(1 + u128::from(i)),
                points: vec![point(dx - r, cy - r), point(dx + r, cy - r), point(dx + r, cy + r), point(dx - r, cy + r)],
                ..template.clone()
            });
        }
        let board = project.board_view(intent.board).unwrap();
        let block = super::super::command::check_edge(board, &board.outline_edges(), &shape, None).unwrap().unwrap();
        assert_eq!(block.rule, super::super::edit::Rule::OutsideBoardOutline);
        assert_eq!(block.other_object, Uuid::from_u128(512).to_string());
        let expected = format!(
            "teardrop {} blocked by outside_board_outline at {} (gap {} nm; required {} nm)",
            intent.id, block.other_object, block.actual_nm, block.required_nm
        );
        session.open_snapshot(Arc::new(project));
        session.apply("project.rename", &json!({"name":"Nested outlines"})).unwrap();
        let before = session.snapshot().unwrap();
        let revision = session.revision();
        let history = (session.undo.len(), session.redo.len());
        let params = json!({"tracks":[intent.track],"vias":[intent.via],"dx_nm":dx,"dy_nm":0,"expected_revision":revision});
        for cancel in [true, false] {
            let mut job = session.prepare_copper_edit(MOVE_TRACKS, &params).unwrap();
            EDGE_VISITS.set(0);
            let mut visited = 0;
            for _ in 0..500_000 {
                let done = job.step(if job.progress().stage == "Regenerating teardrops" { 1 } else { 256 });
                let visits = EDGE_VISITS.replace(0);
                assert!(visits <= 16);
                visited += visits;
                if done || (cancel && visited >= 1024) {
                    break;
                }
            }
            if cancel {
                assert!((1024..1040).contains(&visited));
                assert!(job.take_result().unwrap().is_none());
            } else {
                assert_eq!(visited, 4096, "one anchor pass plus one edge selection");
                assert!(matches!(job.take_result(), Err(CommandError::InvalidParams(message)) if message == expected));
            }
            drop(job);
            assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
            assert_eq!(session.revision(), revision);
            assert_eq!((session.undo.len(), session.redo.len()), history);
        }
    }

    /// Cancel a native move during each setup pass, then complete it and restore the exact original bytes.
    #[test]
    fn moved_via_steps_outline_topology_and_duplicate_assignments() {
        use crate::board::{class_rules::VIA_TARGETS, drc::MOVE_OUTLINE_STEPS, track::preparation::VIA_RULE_VISITS};
        use crate::nets::{Retirement, State};
        use std::sync::Arc;

        let (mut session, intent) = checked_site();
        let source = session.project().unwrap();
        let nets = source.inspect_net_registry().unwrap();
        let (mut project, address) = source.with_via_target(&json!({"kind":"derived","anchor":nets["nets"][0]["anchor"]})).unwrap();
        let retired =
            State::Retired { snapshot: crate::board::update::capture_source(&project).unwrap(), reason: Retirement::Removed, successors: Vec::new() };
        let registry = Arc::make_mut(&mut project.net_registry);
        let template = registry.record(address.net).unwrap().clone();
        let records = Arc::make_mut(&mut registry.records);
        for i in 0..999u32 {
            records.push(crate::nets::Record {
                id: Uuid::from_u128(10_000 + u128::from(i)),
                generated_number: Some(10_000 + i),
                state: retired.clone(),
                ..template.clone()
            });
        }
        records.sort_by_key(|record| record.id);
        assert!(records.binary_search_by_key(&address.net, |r| r.id).unwrap() >= 999);
        let board = Arc::make_mut(&mut project.board);
        let items = &mut board.drawings.as_mut().unwrap().items;
        let outer = items[0].clone();
        assert_eq!(items.len(), 1);
        for i in 0..511i64 {
            let x = (i % 32) * 500_000;
            let y = (i / 32) * 500_000;
            items.push(crate::board::drawing::Drawing {
                id: Uuid::from_u128(20_000 + i as u128),
                points: vec![point(x, y), point(x + 100_000, y), point(x + 100_000, y + 100_000), point(x, y + 100_000)],
                ..outer.clone()
            });
        }
        items.sort_by_key(|item| item.id);
        let template = board.vias[0].clone();
        for i in 0..1_000i64 {
            board.vias.push(crate::board::track::Via {
                id: Uuid::from_u128(30_000 + i as u128),
                at: point(50_000_000 + (i % 32) * 2_000_000, (i / 32) * 2_000_000),
                net_assignment: Some(address),
                ..template.clone()
            });
        }
        board.vias.sort_by_key(|via| via.id);
        session.open_snapshot(Arc::new(project));
        let before = session.snapshot().unwrap();
        let bytes = encode_documents(before.clone()).unwrap();
        let revision = session.revision();
        let history = (session.undo.len(), session.redo.len());
        let params = json!({"tracks":[intent.track],"vias":[intent.via],"dx_nm":200_000,"dy_nm":200_000,"expected_revision":revision});
        for attempt in 0..3 {
            let mut job = session.prepare_copper_edit(MOVE_TRACKS, &params).unwrap();
            let (mut via_total, mut outline_total) = (0, 0);
            VIA_RULE_VISITS.set(0);
            VIA_TARGETS.set(0);
            MOVE_OUTLINE_STEPS.set(0);
            for _ in 0..250_000 {
                let budget = match job.progress().stage {
                    "Validating route" | "Regenerating teardrops" => 1,
                    _ => 2048,
                };
                let done = job.step(budget);
                let vias = VIA_RULE_VISITS.replace(0);
                let outline = MOVE_OUTLINE_STEPS.replace(0);
                assert!(vias <= 1 && outline <= 16);
                via_total += vias;
                outline_total += outline;
                if done || (attempt == 0 && via_total == 500) || (attempt == 1 && outline_total >= 1024) {
                    break;
                }
            }
            if attempt == 2 {
                assert_eq!(via_total, 1001);
                assert_eq!(VIA_TARGETS.get(), 1, "one rule projection for the shared target");
                assert!(outline_total > 2048);
                session.commit_copper_edit(job.take_result().unwrap().unwrap()).unwrap();
            } else {
                assert!(if attempt == 0 { via_total == 500 && outline_total == 0 } else { outline_total >= 1024 });
                assert!(job.take_result().unwrap().is_none());
                drop(job);
                assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
                assert_eq!(session.revision(), revision);
                assert_eq!((session.undo.len(), session.redo.len()), history);
            }
        }
        assert_eq!(session.revision(), revision + 1);
        assert_eq!(view(&session).teardrops(), &[Record::from(intent)]);
        session.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes);
    }

    /// The move outline's edge index, profile and union-find lists grow with the outline. On an
    /// outline of 4,092 closed edges, every regeneration `step(1)` stays within one unit's sixteen
    /// node visits, checks and releases, and release units free the outline builder before the
    /// swap, instead of the unit that completes the outline dropping it whole.
    #[test]
    fn regeneration_releases_a_many_edge_move_outline_in_bounded_units() {
        use crate::board::{
            drc::{MOVE_OUTLINE_RELEASED, MOVE_OUTLINE_STEPS},
            teardrop::regeneration::take_work,
        };
        use std::sync::Arc;

        let (mut session, intent) = checked_site();
        let mut project = session.project().unwrap().clone();
        let board = Arc::make_mut(&mut project.board);
        let items = &mut board.drawings.as_mut().unwrap().items;
        let outer = items[0].clone();
        assert_eq!(items.len(), 1);
        // 511 closed squares of eight vertices (corners and side midpoints), clear of the site.
        for i in 0..511i64 {
            let (x, y) = ((i % 32) * 500_000, (i / 32) * 500_000);
            let corners = [(0, 0), (50_000, 0), (100_000, 0), (100_000, 50_000), (100_000, 100_000), (50_000, 100_000), (0, 100_000), (0, 50_000)];
            items.push(crate::board::drawing::Drawing {
                id: Uuid::from_u128(20_000 + i as u128),
                points: corners.iter().map(|&(dx, dy)| point(x + dx, y + dy)).collect(),
                ..outer.clone()
            });
        }
        items.sort_by_key(|item| item.id);
        let edges: usize = items.iter().map(|item| item.points.len()).sum();
        assert_eq!(edges, 4 + 511 * 8);
        session.open_snapshot(Arc::new(project));
        let revision = session.revision();
        let params = json!({"tracks":[intent.track],"vias":[intent.via],"dx_nm":200_000,"dy_nm":200_000,"expected_revision":revision});
        let mut job = session.prepare_copper_edit(MOVE_TRACKS, &params).unwrap();
        for _ in 0..100_000 {
            if job.progress().stage == "Regenerating teardrops" {
                break;
            }
            assert!(!job.step(256));
        }
        assert_eq!(job.progress().stage, "Regenerating teardrops");
        let _ = take_work();
        MOVE_OUTLINE_STEPS.set(0);
        MOVE_OUTLINE_RELEASED.set(0);
        let (mut outline_steps, mut released, mut calls) = (0usize, 0usize, 0usize);
        for _ in 0..1_000_000 {
            if job.progress().stage != "Regenerating teardrops" {
                break;
            }
            assert!(!job.step(1));
            let work = take_work();
            let steps = MOVE_OUTLINE_STEPS.replace(0);
            assert!(work.visited + work.checked + work.released <= 16 && steps <= 16, "{steps} outline decisions, {} released", work.released);
            outline_steps += steps;
            released += work.released;
            calls += 1;
        }
        assert_eq!(job.progress().stage, "Checking board size");
        let outline_released = MOVE_OUTLINE_RELEASED.replace(0);
        assert!(outline_steps >= edges, "{outline_steps} outline decisions");
        // At least one arena node per eight indexed edges, plus the four union-find lists.
        assert!(outline_released >= edges / 8 + 4, "released {outline_released} outline-builder entries");
        assert!(released >= outline_released && calls > outline_released / 16);
        let mut done = false;
        for _ in 0..1_000_000 {
            if job.step(256) {
                done = true;
                break;
            }
        }
        assert!(done);
        session.commit_copper_edit(job.take_result().unwrap().unwrap()).unwrap();
        assert_eq!(session.revision(), revision + 1);
        assert_eq!(view(&session).teardrops(), &[Record::from(intent)]);
    }

    /// A native move yields inside keepout validation even at the board-wide vertex limit.
    #[test]
    fn moved_via_steps_maximum_keepouts_before_publish() {
        use crate::board::zones::{MAX_POINTS, MAX_TOTAL_POINTS, PourKeepout, ZONE_VALIDATION_EDGES_PER_UNIT, take_outline_edges_checked};
        use crate::persistence::{BoardSizeCheck, ENTRY_POINT, project_board_path};
        use std::sync::Arc;

        let (mut session, intent) = checked_site();
        let mut project = session.project().unwrap().clone();
        let layer = project.board_setup().unwrap().copper_stack().next().unwrap().layer;
        let ring: Vec<_> = (0..MAX_POINTS)
            .map(|i| {
                let angle = std::f64::consts::TAU * i as f64 / MAX_POINTS as f64;
                point((5_000_000.0 * angle.cos()).round() as i64, (5_000_000.0 * angle.sin()).round() as i64)
            })
            .collect();
        Arc::make_mut(&mut project.board).pour_keepouts = (0..MAX_TOTAL_POINTS / MAX_POINTS)
            .map(|i| PourKeepout { name: format!("Area {i}"), layers: vec![layer], points: ring.clone(), holes: Vec::new() })
            .collect();
        session.open_snapshot(Arc::new(project));
        session.apply("project.rename", &json!({"name":"Budgeted keepouts"})).unwrap();
        let before = session.snapshot().unwrap();
        let revision = session.revision();
        let history = (session.undo.len(), session.redo.len());
        let params = json!({"tracks":[intent.track],"vias":[intent.via],"dx_nm":200_000,"dy_nm":200_000,"expected_revision":revision});
        for cancel in [true, false] {
            let mut job = session.prepare_copper_edit(MOVE_TRACKS, &params).unwrap();
            let mut total_edges = 0;
            let _ = take_outline_edges_checked();
            for _ in 0..50_000 {
                let done = job.step(1);
                let edges = take_outline_edges_checked();
                assert!(edges <= ZONE_VALIDATION_EDGES_PER_UNIT, "processed {edges} outline edges in one move step");
                total_edges += edges;
                if done || (cancel && total_edges == MAX_POINTS / 2) {
                    break;
                }
            }
            if cancel {
                assert_eq!(total_edges, MAX_POINTS / 2);
                assert!(job.take_result().unwrap().is_none());
                drop(job);
                assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
                assert_eq!(session.revision(), revision);
                assert_eq!((session.undo.len(), session.redo.len()), history);
            } else {
                assert_eq!(total_edges, MAX_TOTAL_POINTS);
                session.commit_copper_edit(job.take_result().unwrap().unwrap()).unwrap();
            }
        }
        assert_eq!(session.revision(), revision + 1);
        assert_eq!(view(&session).teardrops(), &[Record::from(intent)]);
        let committed = session.snapshot().unwrap();
        let saved = encode_documents(committed.clone()).unwrap();
        let mut meter = BoardSizeCheck::new(true);
        while !meter.step(&committed, 1).unwrap() {}
        assert_eq!(meter.byte_count(), saved[&project_board_path(&saved[ENTRY_POINT]).unwrap().unwrap()].len());
    }

    /// In the copper job's size check, a saved baseline net with many names and many distinct
    /// terminals is stepped one budget unit at a time: no step writes more than one board record,
    /// progress advances by one per step, and a job dropped in the middle of that baseline leaves
    /// project, saved bytes, revision and Undo/Redo unchanged. One large size-check step matches
    /// the saved board bytes. The per-unit name and seen-terminal release bound is
    /// `persistence::documents::tests::board_size_check_releases_baseline_names_and_seen_terminals_one_per_unit`.
    #[test]
    fn board_size_check_baseline_names_cancel_without_publishing() {
        use crate::board::update::{DISPLAY_FORMAT, NET_ORIGIN_FORMAT, NetState, TerminalKey};
        use crate::persistence::{BoardSizeCheck, ENTRY_POINT, decode_documents, project_board_path, take_board_record_writes};
        use std::sync::Arc;

        const PARTS: u64 = 256;
        const NAMES: usize = 512;
        let (mut session, intent) = checked_site();
        let mut project = session.project().unwrap().clone();
        {
            let board_data = Arc::make_mut(&mut project.board);
            let baseline = Arc::make_mut(board_data.baseline.as_mut().unwrap());
            let template = baseline.components.values().next().unwrap().clone();
            let stores_display = matches!(baseline.format.as_str(), DISPLAY_FORMAT | NET_ORIGIN_FORMAT);
            for index in 0..PARTS {
                let id = 20_000 + index;
                let mut copy = template.clone();
                copy.reference = format!("R{id}");
                baseline.components.insert(id, copy);
            }
            baseline.nets.push(NetState {
                display_name: stores_display.then(|| "MANY_NAMES".to_string()),
                terminals: (0..PARTS).map(|index| TerminalKey { component: 20_000 + index, terminal: template.terminals[0].clone() }).collect(),
                names: (0..NAMES).map(|index| format!("ALIAS_{index:04}")).collect(),
                origin: None,
            });
            baseline.nets.sort_by(|left, right| left.terminals.cmp(&right.terminals));
        }
        project.numeric_id_high_water = Some(project.allocation_high_water());
        let saved = encode_documents(Arc::new(project)).unwrap();
        session.open_snapshot(decode_documents(&saved).unwrap());
        session.apply("project.rename", &json!({"name":"Many baseline names"})).unwrap();

        let before = session.snapshot().unwrap();
        let before_bytes = encode_documents(before.clone()).unwrap();
        let saved_board = before_bytes[&project_board_path(&before_bytes[ENTRY_POINT]).unwrap().unwrap()].len();
        let mut whole = BoardSizeCheck::new(true);
        assert!(whole.step(&before, usize::MAX).unwrap());
        assert_eq!(whole.byte_count(), saved_board);
        let (before_units, _) = whole.progress(&before);
        // The many-names net's per-name and per-terminal steps dominate, so the midpoint lies in
        // the baseline.
        assert!(before_units > 3 * NAMES + 4 * PARTS as usize);
        let midway = before_units / 2;

        let revision = session.revision();
        let history = (session.undo.len(), session.redo.len());
        let params = json!({"tracks":[intent.track],"vias":[intent.via],"dx_nm":200_000,"dy_nm":200_000,"expected_revision":revision});
        let mut canceled = session.prepare_copper_edit(MOVE_TRACKS, &params).unwrap();
        for _ in 0..50_000 {
            if canceled.progress().stage == "Checking board size" {
                break;
            }
            assert!(!canceled.step(256));
        }
        assert_eq!(canceled.progress().stage, "Checking board size");
        for expected in 1..=midway {
            let _ = (take_derive_calls(), take_board_record_writes());
            assert!(!canceled.step(1));
            assert_eq!(take_derive_calls(), 0);
            assert!(take_board_record_writes() <= 1);
            let progress = canceled.progress();
            assert_eq!(progress.completed, expected);
            assert!(progress.completed <= progress.total);
        }
        assert!(canceled.take_result().unwrap().is_none());
        drop(canceled);

        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);
        assert_eq!(session.revision(), revision);
        assert_eq!((session.undo.len(), session.redo.len()), history);
    }

    /// A footprint-owned cutout belongs to the profile a move is checked against. Moving the via
    /// and its track into the opening is refused with authoring's own decision by the stepped job
    /// and by apply, leaving the snapshot, revision and history unchanged. A move clear of the
    /// opening still publishes.
    #[test]
    fn move_into_footprint_cutout_is_refused_like_authoring() {
        use crate::board::{definition::USER_ARTWORK_FORMAT, geometry::Contour};
        use std::sync::Arc;

        let (mut session, intent) = checked_site();
        let mut project = session.project().unwrap().clone();
        let board = Arc::make_mut(&mut project.board);
        let key = board.footprints()[0].key().unwrap();
        let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
        definition.format = USER_ARTWORK_FORMAT.to_owned();
        // A 4 mm square opening, 18 mm from the footprint origin and clear of every pad.
        definition.outline_cutouts =
            vec![vec![point(4_000_000, 16_000_000), point(8_000_000, 16_000_000), point(8_000_000, 20_000_000), point(4_000_000, 20_000_000)]];
        session.open_snapshot(Arc::new(project));

        let board = view(&session);
        let cutouts: Vec<_> = board.footprint_outline().collect();
        assert!(!cutouts.is_empty() && cutouts.iter().all(|cutout| cutout.closed));
        board.profile_drawings().unwrap();
        let via = board.vias()[0].at;
        let ring = &cutouts[0].points;
        let middle = |of: fn(&Point) -> i64| (ring.iter().map(of).min().unwrap() + ring.iter().map(of).max().unwrap()) / 2;
        let (dx, dy) = (middle(|p| p.x_nm) - via.x_nm, middle(|p| p.y_nm) - via.y_nm);
        let core = intent.derive(board).unwrap().vertices.map(|p| point(p.x_nm + dx, p.y_nm + dy));
        let block = super::super::command::check_edge(board, &board.outline_edges(), &Contour::quadrilateral(core), None).unwrap().unwrap();
        assert_eq!(block.rule, super::super::edit::Rule::OutsideBoardOutline);
        assert_eq!(block.other_object, cutouts[0].id.to_string());
        let expected = format!(
            "teardrop {} blocked by outside_board_outline at {} (gap {} nm; required {} nm)",
            intent.id, block.other_object, block.actual_nm, block.required_nm
        );

        let before = session.snapshot().unwrap();
        let revision = session.revision();
        let history = (session.undo.len(), session.redo.len());
        let into = json!({"tracks":[intent.track],"vias":[intent.via],"dx_nm":dx,"dy_nm":dy,"expected_revision":revision});
        let mut job = session.prepare_copper_edit(MOVE_TRACKS, &into).unwrap();
        while !job.step(1) {}
        assert!(matches!(job.take_result(), Err(CommandError::InvalidParams(message)) if message == expected));
        drop(job);
        assert!(matches!(session.apply(MOVE_TRACKS, &into), Err(CommandError::InvalidParams(message)) if message == expected));
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(session.revision(), revision);
        assert_eq!((session.undo.len(), session.redo.len()), history);

        let (dx, dy) = (400_000, 200_000);
        session.apply(MOVE_TRACKS, &json!({"tracks":[intent.track],"vias":[intent.via],"dx_nm":dx,"dy_nm":dy,"expected_revision":revision})).unwrap();
        assert_eq!(session.revision(), revision + 1);
        assert_eq!(view(&session).vias()[0].at, point(via.x_nm + dx, via.y_nm + dy));
        assert_eq!(view(&session).teardrops(), &[Record::from(intent)]);
    }

    /// Resolving a profile with footprint-owned paths is stepped like the rest of a move. With a
    /// 256-vertex opening on each footprint, every decision stays within its operation budget
    /// and gives authoring's profile; a move yields many times inside the resolution, a cancel
    /// there leaves the session unchanged, and the completed move resolves the profile once.
    #[test]
    fn move_steps_footprint_profile_resolution_and_cancels() {
        let (session, intent) = round_opening_site(false);
        assert_profile_resolution_is_stepped(session, intent);
    }

    /// The same with an authored stock outline drawn as four open paths that join into one
    /// contour of 800 vertices. Copying the joined contour and converting it for the cutout
    /// placement check run in slices within the same per-decision budget.
    #[test]
    fn move_steps_joined_outline_over_256_vertices_with_footprint_cutout() {
        let (session, intent) = round_opening_site(true);
        let board = view(&session);
        assert!(board.authored_outline().iter().all(|drawing| !drawing.closed && drawing.points.len() <= 256));
        let profile = board.profile_drawings().unwrap();
        assert!(profile.iter().any(|drawing| drawing.closed && drawing.points.len() == 800), "the stock joins into one 800-vertex contour");
        assert!(profile.iter().any(|drawing| drawing.closed && drawing.points.len() == 256), "the footprint cutout is in the profile");
        assert_profile_resolution_is_stepped(session, intent);
    }

    /// A checked site with a 256-vertex round opening on footprint 0. With `joined_stock`, the
    /// authored stock rectangle is replaced by four open paths of 201 vertices, one per side.
    fn round_opening_site(joined_stock: bool) -> (Session, ViaTeardrop) {
        use crate::board::{definition::USER_ARTWORK_FORMAT, setup::LayerPurpose};
        use std::{f64::consts::TAU, sync::Arc};

        let (mut session, intent) = checked_site();
        let outline_layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let mut project = session.project().unwrap().clone();
        let board = Arc::make_mut(&mut project.board);
        if joined_stock {
            let items = &mut board.drawings.as_mut().unwrap().items;
            let stock = items.iter().position(|drawing| drawing.closed && drawing.layer == outline_layer).unwrap();
            let template = items.remove(stock);
            assert!(items.iter().all(|drawing| drawing.layer != outline_layer));
            let corners = template.points.clone();
            assert_eq!(corners.len(), 4);
            for (side, (&from, &to)) in corners.iter().zip(corners.iter().cycle().skip(1)).enumerate() {
                items.push(crate::board::drawing::Drawing {
                    id: Uuid::from_u128(70 + side as u128),
                    points: (0..=200)
                        .map(|i| point(from.x_nm + (to.x_nm - from.x_nm) * i / 200, from.y_nm + (to.y_nm - from.y_nm) * i / 200))
                        .collect(),
                    closed: false,
                    ..template.clone()
                });
            }
        }
        let key = board.footprints()[0].key().unwrap();
        let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
        definition.format = USER_ARTWORK_FORMAT.to_owned();
        // A round opening inside the 4 mm square that the refusal test cuts, clear of every pad.
        definition.outline_cutouts = vec![
            (0..256)
                .map(|i| {
                    let angle = TAU * f64::from(i) / 256.;
                    point(6_000_000 + (1_900_000. * angle.cos()).round() as i64, 18_000_000 + (1_900_000. * angle.sin()).round() as i64)
                })
                .collect(),
        ];
        session.open_snapshot(Arc::new(project));
        (session, intent)
    }

    /// Run the profile resolution directly and inside a move: every decision within its
    /// operation budget, authoring's profile as the result, many yields, a cancel that leaves the
    /// session unchanged, and one resolution in the completed move.
    fn assert_profile_resolution_is_stepped(mut session: Session, intent: ViaTeardrop) {
        use crate::board::{
            cutouts::{PROFILE_OPS_PER_DECISION, PROFILE_WORK, ProfileSteps},
            drc::{MOVE_OUTLINE_RELEASED, MOVE_OUTLINE_STEPS},
            setup::LayerPurpose,
        };
        use std::sync::Arc;

        let board = view(&session);
        let owned: Vec<_> = board.footprint_outline().collect();
        assert!(!owned.is_empty() && owned.iter().all(|path| path.closed && path.points.len() == 256));
        let expected = board.profile_drawings().unwrap();
        let layers: std::collections::BTreeSet<_> =
            board.layers().into_iter().filter(|layer| layer.purpose == LayerPurpose::Outline).map(|layer| layer.id).collect();
        let mut steps = ProfileSteps::new(owned);
        PROFILE_WORK.set(0);
        let (mut decisions, mut total) = (0, 0);
        let resolved = loop {
            let profile = steps.step(board, &layers).unwrap();
            let work = PROFILE_WORK.replace(0);
            assert!(work <= PROFILE_OPS_PER_DECISION as u64);
            decisions += 1;
            total += work;
            if let Some(profile) = profile {
                break profile;
            }
        };
        assert_eq!(resolved, expected);
        assert!(decisions > 1024, "{decisions} decisions");

        let before = session.snapshot().unwrap();
        let revision = session.revision();
        let history = (session.undo.len(), session.redo.len());
        let params = json!({"tracks":[intent.track],"vias":[intent.via],"dx_nm":400_000,"dy_nm":200_000,"expected_revision":revision});
        for cancel in [true, false] {
            let mut job = session.prepare_copper_edit(MOVE_TRACKS, &params).unwrap();
            MOVE_OUTLINE_STEPS.set(0);
            MOVE_OUTLINE_RELEASED.set(0);
            PROFILE_WORK.set(0);
            let (mut work, mut yields) = (0, 0);
            for _ in 0..500_000 {
                let regenerating = job.progress().stage == "Regenerating teardrops";
                let done = job.step(if regenerating { 1 } else { 256 });
                let (outline, profile) = (MOVE_OUTLINE_STEPS.replace(0), PROFILE_WORK.replace(0));
                if regenerating {
                    assert!(outline <= 16 && profile <= 16 * PROFILE_OPS_PER_DECISION as u64, "{outline} decisions, {profile} operations");
                }
                work += profile;
                yields += usize::from(profile > 0 && !done);
                if done || (cancel && work >= total / 2) {
                    break;
                }
            }
            if cancel {
                assert!(work >= total / 2 && work < total);
                assert!(job.take_result().unwrap().is_none());
                drop(job);
                assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
                assert_eq!(session.revision(), revision);
                assert_eq!((session.undo.len(), session.redo.len()), history);
            } else {
                assert_eq!(work, total, "the move resolves the profile once");
                assert!(yields > 64, "{yields} yields");
                // The resolved profile drawings are freed by release units, one drawing each.
                assert!(MOVE_OUTLINE_RELEASED.replace(0) >= expected.len());
                session.commit_copper_edit(job.take_result().unwrap().unwrap()).unwrap();
            }
        }
        assert_eq!(session.revision(), revision + 1);
        assert_eq!(view(&session).teardrops(), &[Record::from(intent)]);
    }
}
