use super::*;
use crate::{
    ADD_DRAWING, SET_BOARD_SETUP, SessionScope,
    board::{
        fill::{REFILL_ZONES, UNFILL_ZONES},
        setup::LayerPurpose,
        track::tests::{copper_layers, routed_fixture, view},
        zones::Connection,
    },
    persistence::{decode_documents, encode_documents},
};
use std::sync::Arc;

const STOCK: [[i64; 2]; 4] = [[-5_000_000, -5_000_000], [25_000_000, -5_000_000], [25_000_000, 35_000_000], [-5_000_000, 35_000_000]];
const CUTOUT: [[i64; 2]; 4] = [[10_000_000, 10_000_000], [12_000_000, 10_000_000], [12_000_000, 12_000_000], [10_000_000, 12_000_000]];

/// Shared commands generate the setup, net assignment and geometry from ordinary authored data.
fn fixture() -> (Session, Uuid, Uuid, Uuid) {
    fixture_with_session(routed_fixture())
}

fn fixture_with_session(mut s: Session) -> (Session, Uuid, Uuid, Uuid) {
    let layer = copper_layers(&s)[0];
    let (board, setup) = (view(&s).target.board, view(&s).setup().unwrap().clone());
    let rows = s.project().unwrap().inspect_net_registry().unwrap();
    let nets: Vec<Uuid> = rows["nets"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|row| serde_json::from_value(row["id"].clone()).ok())
        .filter(|id| view(&s).zone_net_state(*id) == "active")
        .collect();
    let (net, foreign) = (nets[0], nets[1]);
    s.apply(
        SET_BOARD_SETUP,
        &json!({"board":board,"expected_revision":s.revision(),"setup":setup,
        "reference_intent":{"plane_defaults":[{"layer":layer,"net":net},{"layer":copper_layers(&s)[1],"net":net}]}}),
    )
    .unwrap();
    assert!(view(&s).zones().is_empty());
    (s, layer, net, foreign)
}

/// Add a temporary Board Outline path via the authored command, with no geometry shortcut.
fn drawing(s: &mut Session, points: &[[i64; 2]], closed: bool) {
    let layer = view(s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let points: Vec<_> = points.iter().map(|&[x_nm, y_nm]| Point { x_nm, y_nm }).collect();
    s.apply(ADD_DRAWING, &json!({"layer":layer,"expected_revision":s.revision(),"points":points,"closed":closed})).unwrap();
}

/// The generated shape is deterministic for a given board, layer, revision and ordinary settings.
fn params(s: &Session, layer: Uuid, options: Options) -> Value {
    json!({"board":view(s).target.board,"expected_revision":s.revision(),"layer":layer,"options":options})
}

/// Deserialize the real dispatch response with the same public type used by the GUI.
fn preview(s: &mut Session, args: &Value) -> PlaneZoneReview {
    serde_json::from_value(s.execute(PREVIEW_PLANE_ZONE, args).unwrap()).unwrap()
}

/// Replay the exact preview acceptance through ordinary command dispatch.
fn accept(s: &mut Session, mut args: Value, review: &PlaneZoneReview) -> PlaneZoneChange {
    args["acceptance"] = json!(review.acceptance);
    serde_json::from_value(s.execute(APPLY_PLANE_ZONE, &args).unwrap()).unwrap()
}

/// Replay starts read-only, creates one ordinary undoable zone, keeps the board cutout and
/// clearance in derived fill, then replays without duplicate history after deterministic reopen.
#[test]
fn an_explicit_net_previews_and_applies_without_a_saved_default() {
    let (mut s, layer, net, _) = fixture();
    drawing(&mut s, &STOCK, true);
    let options = Options { connection: Connection::Solid, ..Options::default() };
    // No plane default is authored: the explicit net names the plane directly.
    let mut args = params(&s, layer, options.clone());
    args["net"] = json!(net);
    let review = preview(&mut s, &args);
    assert_eq!(review.plan.net, net);
    args["acceptance"] = json!(review.acceptance);
    let applied = s.execute(super::APPLY_PLANE_ZONE, &args).unwrap();
    assert_eq!(applied["created"], true);
}

/// A plane asked for without settings is planned with the settings of any new zone.
#[test]
fn a_plane_without_settings_gets_the_new_zone_settings() {
    let (mut s, layer, _, _) = fixture();
    drawing(&mut s, &STOCK, true);
    let mut args = params(&s, layer, Options::default());
    args.as_object_mut().unwrap().remove("options");
    assert_eq!(preview(&mut s, &args).plan.options, Options::new_zone());
}

#[test]
fn reviewed_replay_uses_ordinary_fill_history_and_native_reopen() {
    let (mut s, layer, net, _) = fixture();
    drawing(&mut s, &STOCK, true);
    drawing(&mut s, &CUTOUT, true);
    let options = Options { connection: Connection::Solid, ..Options::default() };
    let before = s.snapshot().unwrap();
    let before_bytes = encode_documents(before.clone()).unwrap();
    let before_fill = before.fill_authority();
    let args = params(&s, layer, options.clone());
    let review = preview(&mut s, &args);
    assert_eq!(preview(&mut s, &args), review);
    assert_eq!(review.plan.points, STOCK.map(|[x_nm, y_nm]| Point { x_nm, y_nm }));
    assert_eq!((review.plan.net, review.plan.existing_zone), (net, None));
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert!(Arc::ptr_eq(&before_fill, &s.project().unwrap().fill_authority()));
    let committed = accept(&mut s, args, &review);
    assert!(committed.created);
    assert_eq!(committed.revision, review.expected_revision + 1);
    assert_eq!(committed.fill_state, PlaneZoneFillState::Pending);
    let saved = s.snapshot().unwrap();
    let saved_bytes = encode_documents(saved.clone()).unwrap();
    let zone = &view(&s).zones()[0];
    assert_eq!((zone.id, zone.net, zone.layers.as_slice()), (committed.zone, net, &[layer][..]));
    assert_eq!(zone.points, review.plan.points);
    assert_eq!(zone.options, options);
    assert!(zone.holes.is_empty());
    let board = view(&s).target;
    // The existing automatic-job authority (`refresh=false`) may still complete for the edit.
    let mut job = s.prepare_zone_fill(board, false).unwrap();
    assert!(job.step(1));
    let fill = job.take_result().unwrap().unwrap();
    assert_eq!(fill.zones.len(), 1);
    assert_eq!(fill.zones[0].id, committed.zone);
    let contains = |point| fill.zones[0].islands.iter().any(|island| island.region.contains(point).unwrap() == Some(true));
    assert!(contains([13_000_000, 11_000_000]));
    assert!(!contains([11_000_000, 11_000_000])); // In the cutout, not merely outside its outline.
    assert!(!contains([12_100_000, 11_000_000])); // 0.1 mm from cutout edge is below 0.3 mm board clearance.
    assert!(!contains([-4_900_000, 10_000_000])); // Board exterior clearance.
    let args = params(&s, layer, options.clone());
    let no_op = preview(&mut s, &args);
    assert_eq!(no_op.plan.existing_zone, Some(committed.zone));
    assert_eq!(accept(&mut s, args, &no_op), PlaneZoneChange { created: false, fill_state: PlaneZoneFillState::Ready, ..committed });
    assert!(Arc::ptr_eq(&saved, &s.snapshot().unwrap()));
    let different = params(&s, layer, Options { spoke_width_nm: options.spoke_width_nm + 10_000, ..options.clone() });
    let duplicate = refuses(&mut s, PREVIEW_PLANE_ZONE, &different).to_string();
    assert!(duplicate.contains(&committed.zone.to_string()) && duplicate.contains("Edit it in Properties"));
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before_bytes);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved_bytes);
    s.open_snapshot(decode_documents(&saved_bytes).unwrap());
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved_bytes);
    let args = params(&s, layer, options);
    let replay = preview(&mut s, &args);
    assert_ne!(replay.opening, no_op.opening);
    assert_eq!(replay.plan, no_op.plan);
    assert_eq!(accept(&mut s, args, &replay).fill_state, PlaneZoneFillState::Pending);
    assert_eq!(view(&s).zones().len(), 1);
}

/// A distant arc does not invalidate an exact authored match, and a whole-board zone can be
/// created on the arc's layer. Neither lets Apply reuse a stale review.
#[test]
fn circular_board_confirms_an_exact_existing_zone_and_creates_a_new_one() {
    use crate::board::arc::SET_ARCS;

    let (mut s, layer, _, _) = fixture();
    let [_, other]: [Uuid; 2] = copper_layers(&s).try_into().unwrap();
    drawing(&mut s, &STOCK, true);
    let board = view(&s).target.board;
    let options = Options { connection: Connection::Solid, ..Options::default() };
    let args = params(&s, layer, options.clone());
    let create = preview(&mut s, &args);
    let original = accept(&mut s, args, &create);
    assert!(original.created);
    let mut stale = params(&s, layer, options.clone());
    let before_arc = preview(&mut s, &stale);
    stale["acceptance"] = json!(before_arc.acceptance);
    let empty_before_arc = params(&s, other, options.clone());
    let would_create = preview(&mut s, &empty_before_arc);
    assert!(would_create.plan.existing_zone.is_none());
    s.execute(
        SET_ARCS,
        &json!({"board":board,"expected_revision":s.revision(),"arcs":[{
            "id":Uuid::from_u128(0x26338), "layer":other,"width_nm":200_000,"direction":"clockwise",
            "center":{"x_nm":20_000_000,"y_nm":30_000_000},"start":{"x_nm":21_000_000,"y_nm":30_000_000},"end":{"x_nm":20_000_000,"y_nm":31_000_000}
        }]}),
    )
    .unwrap();
    assert_eq!(view(&s).arc_tracks().len(), 1);
    let fill = s.execute(REFILL_ZONES, &json!({"board":board})).unwrap();
    assert_eq!(fill["zone_fill"]["result"]["state"], "ready", "{fill}");
    let (stamp, retained) = view(&s).completed_zone_fill().unwrap();
    let snapshot = s.snapshot().unwrap();
    let bytes = encode_documents(snapshot.clone()).unwrap();
    let revision = s.revision();
    let history = (s.undo.len(), s.redo.len());

    let args = params(&s, layer, options.clone());
    let exact = preview(&mut s, &args);
    assert_eq!(exact.plan, before_arc.plan);
    assert_eq!(exact.plan.existing_zone, Some(original.zone));
    assert_ne!(exact.acceptance, before_arc.acceptance);
    assert!(matches!(refuses(&mut s, APPLY_PLANE_ZONE, &stale), CommandError::StaleRevision { .. }));
    stale["expected_revision"] = json!(revision);
    assert!(refuses(&mut s, APPLY_PLANE_ZONE, &stale).to_string().contains("Preview again"));
    assert_eq!(
        accept(&mut s, args, &exact),
        PlaneZoneChange { revision, zone: original.zone, created: false, fill_state: PlaneZoneFillState::Ready }
    );

    let mismatch = params(&s, layer, Options { priority: options.priority + 1, ..options.clone() });
    assert!(refuses(&mut s, PREVIEW_PLANE_ZONE, &mismatch).to_string().contains(&original.zone.to_string()));
    let mut empty = params(&s, other, options);
    let fresh = empty.clone();
    empty["acceptance"] = json!(would_create.acceptance);
    assert!(refuses(&mut s, APPLY_PLANE_ZONE, &empty).to_string().contains("Preview again"));
    assert_eq!(s.revision(), revision);
    assert_eq!((s.undo.len(), s.redo.len()), history);
    assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &snapshot));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
    let (generation, current) = view(&s).completed_zone_fill().unwrap();
    assert_eq!(generation, stamp);
    assert!(Arc::ptr_eq(&current, &retained));

    let arcs = view(&s).arc_tracks().to_vec();
    let review = preview(&mut s, &fresh);
    assert!(accept(&mut s, fresh, &review).created);
    assert_eq!(s.undo.len(), history.0 + 1);
    assert_eq!((view(&s).zones().len(), view(&s).arc_tracks()), (2, arcs.as_slice()));
    let fill = s.execute(REFILL_ZONES, &json!({"board":board})).unwrap();
    assert_eq!(fill["zone_fill"]["result"]["state"], "ready", "the new zone pours around the arc: {fill}");
}

/// Expanding stock changes edge clipping, not the generated zone's authored envelope.
/// Explicitly resizing the zone pours the outboard points; a notch removes the middle
/// one without changing the zone or making a reviewed generation necessary.
#[test]
fn expanding_stock_does_not_resize_generated_plane() {
    use crate::SET_DRAWING;

    let (mut s, layer, net, _) = fixture();
    let board = view(&s).target.board;
    drawing(&mut s, &STOCK, true);
    let outline = view(&s).drawings()[0].id;
    let options = Options { connection: Connection::Solid, ..Options::default() };
    let args = params(&s, layer, options.clone());
    let review = preview(&mut s, &args);
    let change = accept(&mut s, args, &review);
    assert!(change.created);
    let original = view(&s).zones()[0].clone();
    assert_eq!((original.id, original.net, original.layers.as_slice()), (change.zone, net, &[layer][..]));
    assert_eq!(original.points, STOCK.map(|[x_nm, y_nm]| Point { x_nm, y_nm }));

    let pour = |s: &mut Session| {
        let reply = s.execute(REFILL_ZONES, &json!({"board":board})).unwrap();
        assert_eq!(reply["zone_fill"]["result"]["state"], "ready", "{reply:#}");
        assert_eq!(reply["revision"], s.revision());
        view(s).completed_zone_fill().unwrap()
    };
    // This point is inside the original zone but within the original stock-edge clearance.
    let old_edge_has_fill = |fill: &crate::board::fill::Fill| {
        assert_eq!(fill.zones[0].id, original.id);
        fill.zones[0].islands.iter().any(|island| island.region.contains([24_900_000, 4_000_000]).unwrap() == Some(true))
    };
    let (initial_generation, initial_fill) = pour(&mut s);
    assert!(!old_edge_has_fill(&initial_fill));

    let expanded = STOCK.map(|[x_nm, y_nm]| Point { x_nm: if x_nm == 25_000_000 { 35_000_000 } else { x_nm }, y_nm });
    s.apply(SET_DRAWING, &json!({"board":board,"expected_revision":s.revision(),"drawing":outline,"points":expanded,"closed":true})).unwrap();
    assert_eq!(view(&s).zones(), std::slice::from_ref(&original));
    assert!(view(&s).completed_zone_fill().is_none());
    let samples = |fill: &crate::board::fill::Fill| {
        assert_eq!(fill.zones[0].id, change.zone);
        [27_000_000, 28_500_000, 30_000_000]
            .map(|x| fill.zones[0].islands.iter().any(|island| island.region.contains([x, 4_000_000]).unwrap() == Some(true)))
    };
    let (expanded_generation, expanded_fill) = pour(&mut s);
    assert_ne!(expanded_generation, initial_generation);
    assert!(old_edge_has_fill(&expanded_fill));
    assert_eq!(samples(&expanded_fill), [false; 3]);

    let before_resize = encode_documents(s.snapshot().unwrap()).unwrap();
    let args = params(&s, layer, options.clone());
    let error = refuses(&mut s, PREVIEW_PLANE_ZONE, &args);
    assert!(matches!(&error, CommandError::InvalidParams(_)));
    let diagnostic = error.to_string();
    assert!(diagnostic.contains(&original.id.to_string()) && diagnostic.contains("explicit boundaries or holes"), "{diagnostic}");
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before_resize);
    let (generation, fill) = view(&s).completed_zone_fill().unwrap();
    assert_eq!(generation, expanded_generation);
    assert!(Arc::ptr_eq(&fill, &expanded_fill));

    s.apply(zones::SET_ZONE, &json!({"board":board,"expected_revision":s.revision(),"zone":original.id,"points":expanded})).unwrap();
    let resized = Zone { points: expanded.to_vec(), ..original };
    assert_eq!(view(&s).zones(), &[resized]);
    let (resized_generation, resized_fill) = pour(&mut s);
    assert_ne!(resized_generation, expanded_generation);
    assert_eq!(samples(&resized_fill), [true; 3]);

    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before_resize);
    assert_eq!(view(&s).drawings()[0].points, expanded);
    let (restored_generation, restored_fill) = pour(&mut s);
    assert_ne!(restored_generation, resized_generation);
    assert_eq!(samples(&restored_fill), [false; 3]);

    s.apply("edit.redo", &Value::Null).unwrap();
    let zone = view(&s).zones()[0].clone();
    let stock_bounds = view(&s).outline_bounds().unwrap();
    let (stock_generation, _) = pour(&mut s);
    // The notch opens through the top edge and removes only the middle sample.
    let notch = [
        expanded[0],
        Point { x_nm: 28_000_000, y_nm: expanded[0].y_nm },
        Point { x_nm: 28_000_000, y_nm: 6_000_000 },
        Point { x_nm: 29_000_000, y_nm: 6_000_000 },
        Point { x_nm: 29_000_000, y_nm: expanded[0].y_nm },
        expanded[1],
        expanded[2],
        expanded[3],
    ];
    s.apply(SET_DRAWING, &json!({"board":board,"expected_revision":s.revision(),"drawing":outline,"points":notch,"closed":true})).unwrap();
    assert_eq!(view(&s).drawings()[0].points, notch);
    assert_eq!(view(&s).outline_bounds(), Some(stock_bounds));
    assert_eq!(view(&s).zones(), std::slice::from_ref(&zone));
    assert!(view(&s).completed_zone_fill().is_none());
    let (notch_generation, notch_fill) = pour(&mut s);
    assert_ne!(notch_generation, stock_generation);
    assert_eq!(samples(&notch_fill), [true, false, true]);

    let (revision, scene, undo, redo) = (s.revision(), s.snapshot().unwrap(), s.undo.len(), s.redo.len());
    let args = params(&s, layer, options);
    let reviewed = preview(&mut s, &args);
    assert_eq!(reviewed.plan.points, expanded);
    assert_eq!(reviewed.plan.existing_zone, Some(zone.id));
    assert_eq!(accept(&mut s, args, &reviewed), PlaneZoneChange { revision, zone: zone.id, created: false, fill_state: PlaneZoneFillState::Ready });
    assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &scene));
    assert_eq!((s.undo.len(), s.redo.len()), (undo, redo));
    assert_eq!(view(&s).zones(), std::slice::from_ref(&zone));
    let (generation, fill) = view(&s).completed_zone_fill().unwrap();
    assert_eq!(generation, notch_generation);
    assert!(Arc::ptr_eq(&fill, &notch_fill));
}

/// Two fresh sessions can share the exact saved board and numeric revision, but cannot
/// submit each other's reviewed plans without reviewing them locally.
#[test]
fn reviewed_plan_does_not_replay_in_another_session() {
    let (mut source, layer, _, _) = fixture();
    drawing(&mut source, &STOCK, true);
    let snapshot = source.snapshot().unwrap();
    let (mut a, mut b) = (Session::default(), Session::default());
    a.open_snapshot(snapshot.clone());
    b.open_snapshot(snapshot);
    let args = params(&a, layer, Options::default());
    assert_eq!(args, params(&b, layer, Options::default()));
    let first = preview(&mut a, &args);
    let second = preview(&mut b, &args);
    assert_eq!(first.opening, second.opening);
    assert_eq!(first.plan, second.plan);
    assert_ne!(first.acceptance, second.acceptance);
    let mut replay = args.clone();
    replay["acceptance"] = json!(first.acceptance);
    assert!(refuses(&mut b, APPLY_PLANE_ZONE, &replay).to_string().contains("Preview again"));
    assert!(accept(&mut b, args, &second).created);
}

/// Rejected or stale reviews must leave the exact snapshot and both history stacks intact.
fn refuses(s: &mut Session, command: &str, params: &Value) -> CommandError {
    let (revision, snapshot, undo, redo) = (s.revision(), s.snapshot().unwrap(), s.undo.len(), s.redo.len());
    let fill = snapshot.fill_authority();
    let error = s.execute(command, params).unwrap_err();
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &snapshot));
    assert!(Arc::ptr_eq(&s.project().unwrap().fill_authority(), &fill));
    assert_eq!((s.undo.len(), s.redo.len()), (undo, redo));
    error
}

/// Options, layer, board, revision and opening are part of the review; same-revision removal
/// of pours is not an authored change and must not be reversed by applying a review.
#[test]
fn acceptance_rejects_changed_request_and_preserves_remove_pours() {
    let (mut s, layer, _, _) = fixture();
    drawing(&mut s, &STOCK, true);
    let board = view(&s).target.board;
    let mut args = params(&s, layer, Options::default());
    let original = preview(&mut s, &args);
    args["acceptance"] = json!(original.acceptance);
    let mut changed = args.clone();
    changed["options"]["priority"] = json!(1);
    assert!(refuses(&mut s, APPLY_PLANE_ZONE, &changed).to_string().contains("Preview again"));
    changed = args.clone();
    changed["layer"] = json!(copper_layers(&s)[1]);
    assert!(refuses(&mut s, APPLY_PLANE_ZONE, &changed).to_string().contains("Preview again"));
    changed = args.clone();
    changed["board"] = json!(Uuid::from_u128(703));
    assert!(refuses(&mut s, APPLY_PLANE_ZONE, &changed).to_string().contains("board"));
    let snapshot = s.snapshot().unwrap();
    s.open_snapshot(snapshot);
    assert!(matches!(refuses(&mut s, APPLY_PLANE_ZONE, &args), CommandError::StaleRevision { .. }));
    args["expected_revision"] = json!(s.revision());
    assert!(refuses(&mut s, APPLY_PLANE_ZONE, &args).to_string().contains("Preview again"));
    args.as_object_mut().unwrap().remove("acceptance");
    let review = preview(&mut s, &args);
    let mut read_only = Session::with_scope(SessionScope::ReadOnly);
    read_only.open_snapshot(s.snapshot().unwrap());
    let readonly_args = params(&read_only, layer, Options::default());
    let readonly_review = preview(&mut read_only, &readonly_args);
    let mut forbidden = readonly_args;
    forbidden["acceptance"] = json!(readonly_review.acceptance);
    assert!(matches!(refuses(&mut read_only, APPLY_PLANE_ZONE, &forbidden), CommandError::OutOfScope { .. }));
    s.execute(UNFILL_ZONES, &json!({"board":board})).unwrap();
    let change = accept(&mut s, args, &review);
    assert!(change.created);
    assert_eq!(change.fill_state, PlaneZoneFillState::Unfilled);
    assert!(s.prepare_zone_fill(view(&s).target, false).is_err());
    assert!(view(&s).filled_zones().is_none());
    s.execute(REFILL_ZONES, &json!({"board":board})).unwrap();
    assert!(view(&s).completed_zone_fill().is_some());
    assert_eq!(s.revision(), change.revision);
}

/// Plain fill may ignore open paths or union touching paths. A reviewed whole-board edit must
/// refuse both, as well as missing or self-crossing stock, without modifying valid drawings.
#[test]
fn strict_outline_refuses_missing_open_touching_and_invalid_stock() {
    let (mut s, layer, _, _) = fixture();
    let args = params(&s, layer, Options::default());
    assert!(refuses(&mut s, PREVIEW_PLANE_ZONE, &args).to_string().contains("closed Board Outline"));
    drawing(&mut s, &STOCK, true);
    drawing(&mut s, &CUTOUT[..3], false);
    let args = params(&s, layer, Options::default());
    assert!(refuses(&mut s, PREVIEW_PLANE_ZONE, &args).to_string().contains("open paths"));
    s.apply("edit.undo", &Value::Null).unwrap();
    let touching = [[25_000_000, 0], [27_000_000, 0], [27_000_000, 1_000_000], [25_000_000, 1_000_000]];
    drawing(&mut s, &touching, true);
    let args = params(&s, layer, Options::default());
    assert!(refuses(&mut s, PREVIEW_PLANE_ZONE, &args).to_string().contains("touching or crossing"));
    s.apply("edit.undo", &Value::Null).unwrap();
    let crossing = [CUTOUT[0], CUTOUT[2], CUTOUT[1], CUTOUT[3]];
    drawing(&mut s, &crossing, true);
    let args = params(&s, layer, Options::default());
    assert!(refuses(&mut s, PREVIEW_PLANE_ZONE, &args).to_string().contains("Invalid Board Outline"));
    s.apply("edit.undo", &Value::Null).unwrap();
    // A single self-crossing contour with nonzero signed area passes the pairwise ambiguity
    // check, which only compares different contours, and the single-region union path.
    let bowtie = [[0, 0], [6_000_000, 4_000_000], [0, 4_000_000], [4_000_000, 0]];
    drawing(&mut s, &bowtie, true);
    let args = params(&s, layer, Options::default());
    let diagnostic = refuses(&mut s, PREVIEW_PLANE_ZONE, &args).to_string();
    assert!(diagnostic.contains("Invalid Board Outline") && diagnostic.contains("cross or touch"), "{diagnostic}");
}

/// Add an explicit region through the ordinary paths, including optional authored holes.
fn add_region(s: &mut Session, layer: Uuid, net: Uuid, ring: [[i64; 2]; 4], holes: &[[[i64; 2]; 4]], options: Options) -> Uuid {
    let points = |ring: [[i64; 2]; 4]| ring.map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let before: Vec<_> = view(s).zones().iter().map(|zone| zone.id).collect();
    let holes: Vec<_> = holes.iter().copied().map(points).collect();
    s.apply(
        zones::ADD_ZONE,
        &json!({"expected_revision":s.revision(),"layer":layer,"net":net,"points":points(ring),"holes":holes,"options":options}),
    )
    .unwrap();
    view(s).zones().iter().find(|zone| !before.contains(&zone.id)).unwrap().id
}

/// Both command paths enforce occupied-layer refusal independently of the supplied digest.
fn occupied_layer(s: &mut Session, mut args: Value, acceptance: &str, blocker: Uuid) -> String {
    let error = refuses(s, PREVIEW_PLANE_ZONE, &args);
    assert!(matches!(&error, CommandError::InvalidParams(_)));
    let diagnostic = error.to_string();
    assert!(diagnostic.contains(&blocker.to_string()), "{diagnostic}");
    assert!(diagnostic.contains("explicit boundaries or holes"), "{diagnostic}");
    args["acceptance"] = json!(acceptance);
    assert_eq!(refuses(s, APPLY_PLANE_ZONE, &args).to_string(), diagnostic);
    diagnostic
}

/// Existing same-net land isolation and a foreign zone whose islands are removed are both
/// authored intent. The shortcut must refuse each independently, before or after filling.
#[test]
fn whole_board_shortcut_refuses_same_net_no_connection_and_removed_foreign_region() {
    use crate::board::fill::RemovalReason;

    let (mut s, layer, net, foreign) = fixture();
    drawing(&mut s, &STOCK, true);
    let saved = s.snapshot().unwrap();
    let args = params(&s, layer, Options::default());
    let original = preview(&mut s, &args);
    let no_connect = [[-2_000_000, 0], [20_000_000, 0], [20_000_000, 4_000_000], [-2_000_000, 4_000_000]];
    let local = add_region(&mut s, layer, net, no_connect, &[], Options { priority: 10, connection: Connection::None, ..Options::default() });
    let mut stale = args;
    stale["acceptance"] = json!(original.acceptance);
    assert!(matches!(refuses(&mut s, APPLY_PLANE_ZONE, &stale), CommandError::StaleRevision { .. }));
    for connection in [Connection::Thermal, Connection::Solid, Connection::None] {
        let args = params(&s, layer, Options { connection, ..Options::default() });
        occupied_layer(&mut s, args, &original.acceptance, local);
    }
    let board = view(&s).target.board;
    s.execute(REFILL_ZONES, &json!({"board":board})).unwrap();
    let (_, fill) = view(&s).completed_zone_fill().unwrap();
    let local_fill = fill.zones.iter().find(|zone| zone.id == local).unwrap();
    assert!(!local_fill.islands.is_empty() && local_fill.islands.iter().all(|island| island.contacts.is_empty()));
    let args = params(&s, layer, Options::default());
    occupied_layer(&mut s, args, &original.acceptance, local);
    assert!(Arc::ptr_eq(&fill, &view(&s).completed_zone_fill().unwrap().1));

    s.open_snapshot(saved);
    let foreign_options = Options { priority: 10, min_island_area_nm2: 5_000_000_000_000, ..Options::default() };
    let foreign_zone = add_region(&mut s, layer, foreign, CUTOUT, &[], foreign_options);
    s.execute(REFILL_ZONES, &json!({"board":board})).unwrap();
    let (_, fill) = view(&s).completed_zone_fill().unwrap();
    let foreign_fill = fill.zones.iter().find(|zone| zone.id == foreign_zone).unwrap();
    assert!(foreign_fill.islands.is_empty());
    assert_eq!(foreign_fill.removed.len(), 1);
    assert_eq!(foreign_fill.removed[0].reason, RemovalReason::MinimumArea);
    let args = params(&s, layer, Options::default());
    occupied_layer(&mut s, args, &original.acceptance, foreign_zone);
    assert!(Arc::ptr_eq(&fill, &view(&s).completed_zone_fill().unwrap().1));
}

/// Geometry, priorities and hole rings cannot grant an exception. Nearby zones on a different
/// layer stay untouched and that layer's zones do not prevent creation after removing blockers.
#[test]
fn every_zone_on_the_selected_layer_blocks_but_other_layers_do_not() {
    let (mut s, layer, net, foreign) = fixture();
    drawing(&mut s, &STOCK, true);
    let other = copper_layers(&s)[1];
    let unaffected = add_region(&mut s, other, foreign, CUTOUT, &[], Options::default());
    let args = params(&s, layer, Options::default());
    let initial = preview(&mut s, &args);
    let outside = [[30_000_000, 30_000_000], [32_000_000, 30_000_000], [32_000_000, 32_000_000], [30_000_000, 32_000_000]];
    let holes = add_region(&mut s, layer, net, STOCK, &[CUTOUT], Options::default());
    let disjoint = add_region(&mut s, layer, foreign, outside, &[], Options::default());
    let args = params(&s, layer, Options { priority: 1, ..Options::default() });
    let diagnostic = occupied_layer(&mut s, args, &initial.acceptance, holes);
    assert!(diagnostic.contains(&disjoint.to_string()));
    assert!(!diagnostic.contains(&unaffected.to_string()));
    s.apply(zones::DELETE_ZONES, &json!({"expected_revision":s.revision(),"zones":[holes,disjoint]})).unwrap();
    let retained = view(&s).zones()[0].clone();
    let args = params(&s, layer, Options::default());
    let review = preview(&mut s, &args);
    assert!(accept(&mut s, args, &review).created);
    assert_eq!(retained.id, unaffected);
    assert!(view(&s).zones().contains(&retained));
}

/// An exact authored rectangle wins over both competing zones and a same-envelope settings
/// mismatch. Confirmation after Remove pours changes no authored or derived state.
#[test]
fn exact_existing_proposal_wins_without_mutating_an_occupied_layer() {
    let (mut s, layer, net, foreign) = fixture();
    drawing(&mut s, &STOCK, true);
    let altered = add_region(&mut s, layer, net, STOCK, &[], Options { priority: 10, ..Options::default() });
    add_region(&mut s, layer, foreign, CUTOUT, &[], Options { priority: 20, ..Options::default() });
    let args = params(&s, layer, Options::default());
    let diagnostic = refuses(&mut s, PREVIEW_PLANE_ZONE, &args).to_string();
    assert!(diagnostic.contains(&altered.to_string()) && diagnostic.contains("Edit it in Properties"));
    let [a, b, c, d] = STOCK;
    let exact = add_region(&mut s, layer, net, [c, b, a, d], &[], Options::default());
    let args = params(&s, layer, Options::default());
    let review = preview(&mut s, &args);
    assert_eq!(review.plan.existing_zone, Some(exact));
    let board = view(&s).target.board;
    s.execute(UNFILL_ZONES, &json!({"board":board})).unwrap();
    let (snapshot, undo, redo) = (s.snapshot().unwrap(), s.undo.len(), s.redo.len());
    let fill = snapshot.fill_authority();
    let change = accept(&mut s, args, &review);
    assert_eq!(change, PlaneZoneChange { zone: exact, revision: review.expected_revision, created: false, fill_state: PlaneZoneFillState::Unfilled });
    assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &snapshot));
    assert!(Arc::ptr_eq(&s.project().unwrap().fill_authority(), &fill));
    assert_eq!((s.undo.len(), s.redo.len()), (undo, redo));
}

/// A hatched zone whose lines a later rule change left below the board minimum still confirms
/// as the exact existing zone without an edit, while a new zone with those lines is refused.
#[test]
fn an_exact_existing_hatch_below_the_board_minimum_is_a_no_op() {
    let (mut s, layer, net, _) = fixture();
    drawing(&mut s, &STOCK, true);
    let hatched =
        Options { hatch: Some(crate::board::zones::Hatch { line_width_nm: 250_000, gap_nm: 500_000, angle_mdeg: 0 }), ..Options::default() };
    let exact = add_region(&mut s, layer, net, STOCK, &[], hatched.clone());
    let board = view(&s).target.board;
    let rules = crate::board::rules::Values { min_track_width_nm: 300_000, preferred_track_width_nm: 300_000, ..Default::default() };
    s.execute(crate::SET_RULES, &json!({"board":board,"expected_revision":s.revision(),"rules":rules})).unwrap();
    let args = params(&s, layer, hatched.clone());
    let review = preview(&mut s, &args);
    assert_eq!(review.plan.existing_zone, Some(exact));
    let (snapshot, undo) = (s.snapshot().unwrap(), s.undo.len());
    let change = accept(&mut s, args, &review);
    assert!(!change.created);
    assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &snapshot));
    assert_eq!(s.undo.len(), undo);
    let other = copper_layers(&s)[1];
    let args = params(&s, other, hatched);
    let diagnostic = refuses(&mut s, PREVIEW_PLANE_ZONE, &args).to_string();
    assert!(diagnostic.contains("minimum track width"), "{diagnostic}");
}

/// An ambiguous same-layer zone reports its unresolved identity and the Properties recovery path.
/// The same zone on an unselected layer is outside the shortcut's admission decision.
#[test]
fn ambiguous_foreign_zone_refuses_both_preview_and_apply() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    drawing(&mut s, &STOCK, true);
    let [layer, other] = copper_layers(&s).try_into().unwrap();
    let mut pins = Vec::new();
    for x in 0..8 {
        s.apply(crate::PLACE_RESISTOR, &json!({"x_nm":x*25_400_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
        pins.push(json!({"symbol":s.project().unwrap().symbols().last().unwrap().id(),"terminal":"1"}));
    }
    let connect = |s: &mut Session, a: usize, b: usize| {
        s.apply(crate::CONNECT_PINS, &json!({"from":pins[a],"to":pins[b],"expected_revision":s.revision()})).unwrap();
    };
    connect(&mut s, 0, 1);
    let net = s.project().unwrap().net_registry.records[0].id;
    connect(&mut s, 2, 3);
    let foreign = s.project().unwrap().net_registry.records.iter().find(|record| record.id != net).unwrap().id;
    for (a, b) in [(2, 4), (4, 5), (2, 6), (6, 7)] {
        connect(&mut s, a, b);
    }
    let remove_old_anchors = |s: &mut Session| {
        let items = crate::selection::Selection { symbols: [2, 3].map(|i| pins[i]["symbol"].as_str().unwrap().into()).into(), ..Default::default() };
        s.apply(crate::DELETE_ITEMS, &json!({"items":items,"expected_revision":s.revision()})).unwrap();
    };
    let (board, setup) = (view(&s).target.board, view(&s).setup().unwrap().clone());
    s.apply(
        SET_BOARD_SETUP,
        &json!({"board":board,"expected_revision":s.revision(),"setup":setup,
        "reference_intent":{"plane_defaults":[{"layer":layer,"net":net},{"layer":other,"net":net}]}}),
    )
    .unwrap();

    let args = params(&s, layer, Options::default());
    let initial = preview(&mut s, &args);
    let id = add_region(&mut s, layer, foreign, CUTOUT, &[], Options { priority: 10, ..Options::default() });
    let authored = view(&s).zones().to_vec();

    remove_old_anchors(&mut s);
    assert_eq!(view(&s).zone_net_state(foreign), "ambiguous");
    for priority in [0, 10, 11] {
        let args = params(&s, layer, Options { priority, ..Options::default() });
        let diagnostic = occupied_layer(&mut s, args, &initial.acceptance, id);
        assert!(diagnostic.contains(&foreign.to_string()));
        assert!(diagnostic.contains("ambiguous") && diagnostic.contains("Properties"));
        assert_eq!(view(&s).zones(), authored);
    }
    let args = params(&s, other, Options::default());
    let review_other = preview(&mut s, &args);
    assert!(accept(&mut s, args, &review_other).created);
    assert!(view(&s).zones().contains(&authored[0]));
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(view(&s).zones(), authored);
    s.apply("edit.undo", &Value::Null).unwrap();
    let args = params(&s, layer, Options::default());
    let diagnostic = occupied_layer(&mut s, args, &initial.acceptance, id);
    assert!(!diagnostic.contains("ambiguous"));

    let exact = add_region(&mut s, layer, net, STOCK, &[], Options::default());
    let args = params(&s, layer, Options::default());
    let active = preview(&mut s, &args);
    assert_eq!(active.plan.existing_zone, Some(exact));
    assert!(!accept(&mut s, args, &active).created);
    remove_old_anchors(&mut s);
    assert_eq!(view(&s).zone_net_state(foreign), "ambiguous");
    let args = params(&s, layer, Options::default());
    let diagnostic = occupied_layer(&mut s, args, &active.acceptance, id);
    assert!(diagnostic.contains(&foreign.to_string()) && diagnostic.contains("ambiguous") && diagnostic.contains("Properties"));
    s.apply("edit.undo", &Value::Null).unwrap();
    let args = params(&s, layer, Options::default());
    let recovered = preview(&mut s, &args);
    assert_eq!(recovered.plan.existing_zone, Some(exact));
    assert!(!accept(&mut s, args, &recovered).created);
}

/// Fixture acceptance (#1273): a plane generated with 0.5 mm pullback tied to the Board Outline
/// regenerates in the same undo step across every outline edit (set_drawing, edit_outline_corners,
/// move_items, add_drawing, delete_drawing/delete_items, paste) until the tie is broken.
#[test]
fn tied_plane_with_pullback_tracks_outline_edits_in_same_undo_step_until_broken() {
    use crate::{
        DELETE_DRAWING, EDIT_OUTLINE_CORNERS, SET_DRAWING,
        board::{
            clipboard::{BoardSelection, COPY, DELETE, PASTE},
            movement::MOVE_ITEMS,
            zones::{OutlineTie, SET_ZONE},
        },
    };

    let (mut s, layer, net, _) = fixture();
    let board = view(&s).target.board;
    drawing(&mut s, &STOCK, true);
    let outline_id = view(&s).drawings()[0].id;
    let options = Options { connection: Connection::Solid, ..Options::default() };

    // Preview is read-only and binds pullback_nm + tie_to_outline in the acceptance digest.
    let before_create = s.snapshot().unwrap();
    let mut args = params(&s, layer, options.clone());
    args["pullback_nm"] = json!(500_000);
    args["tie_to_outline"] = json!(true);
    let review = preview(&mut s, &args);
    assert!(Arc::ptr_eq(&before_create, &s.snapshot().unwrap()));
    assert_eq!(review.plan.pullback_nm, 500_000);
    assert!(review.plan.tied_to_outline);
    assert_eq!(
        review.plan.points,
        [
            Point { x_nm: -4_500_000, y_nm: -4_500_000 },
            Point { x_nm: 24_500_000, y_nm: -4_500_000 },
            Point { x_nm: 24_500_000, y_nm: 34_500_000 },
            Point { x_nm: -4_500_000, y_nm: 34_500_000 },
        ]
    );
    let mut tampered = args.clone();
    tampered["acceptance"] = json!(review.acceptance);
    tampered["pullback_nm"] = json!(600_000);
    assert!(refuses(&mut s, APPLY_PLANE_ZONE, &tampered).to_string().contains("Preview again"));
    let mut tampered_tie = args.clone();
    tampered_tie["acceptance"] = json!(review.acceptance);
    tampered_tie["tie_to_outline"] = json!(false);
    assert!(refuses(&mut s, APPLY_PLANE_ZONE, &tampered_tie).to_string().contains("Preview again"));

    let created = accept(&mut s, args, &review);
    assert!(created.created);
    let zone_id = created.zone;
    let zone = &view(&s).zones()[0];
    assert_eq!(zone.outline_tie, Some(OutlineTie { pullback_nm: 500_000 }));
    assert_eq!(zone.points, review.plan.points);

    // Exact replay with matching pullback and tie_to_outline confirms without editing.
    let mut replay_args = params(&s, layer, options.clone());
    replay_args["pullback_nm"] = json!(500_000);
    replay_args["tie_to_outline"] = json!(true);
    let replay = preview(&mut s, &replay_args);
    assert_eq!(replay.plan.existing_zone, Some(zone_id));
    assert!(!accept(&mut s, replay_args, &replay).created);

    // Direct outline/hole edits and independent moves are refused while tied.
    let custom_points = STOCK.map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let rev = s.revision();
    let err = refuses(&mut s, SET_ZONE, &json!({"board":board,"expected_revision":rev,"zone":zone_id,"points":custom_points}));
    assert!(err.to_string().contains("Break the outline tie"));
    let rev = s.revision();
    let err = refuses(&mut s, MOVE_ITEMS, &json!({"board":board,"expected_revision":rev,"items":{"zones":[zone_id]},"dx_nm":1_000_000,"dy_nm":0}));
    assert!(err.to_string().contains("Break the outline tie"));

    // 1. Moving the right outline edge by +2 mm via pcb.set_drawing moves the tied plane edge
    // by exact +2 mm in the same undo step.
    let before_expand = encode_documents(s.snapshot().unwrap()).unwrap();
    let rev = s.revision();
    let undo_len = s.undo.len();
    let expanded = STOCK.map(|[x_nm, y_nm]| Point { x_nm: if x_nm == 25_000_000 { 27_000_000 } else { x_nm }, y_nm });
    s.apply(SET_DRAWING, &json!({"board":board,"expected_revision":rev,"drawing":outline_id,"points":expanded,"closed":true})).unwrap();
    assert_eq!(s.revision(), rev + 1);
    assert_eq!(s.undo.len(), undo_len + 1);
    let moved_plane = [
        Point { x_nm: -4_500_000, y_nm: -4_500_000 },
        Point { x_nm: 26_500_000, y_nm: -4_500_000 },
        Point { x_nm: 26_500_000, y_nm: 34_500_000 },
        Point { x_nm: -4_500_000, y_nm: 34_500_000 },
    ];
    assert_eq!(view(&s).zones()[0].points, moved_plane);
    let after_expand = encode_documents(s.snapshot().unwrap()).unwrap();
    // Single undo/redo restores both outline and tied plane together.
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before_expand);
    assert_eq!(view(&s).zones()[0].points, review.plan.points);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after_expand);
    assert_eq!(view(&s).zones()[0].points, moved_plane);

    // 2. Moving the Board Outline via pcb.move_items updates the tied plane in the same undo step.
    let rev = s.revision();
    s.apply(MOVE_ITEMS, &json!({"board":board,"expected_revision":rev,"items":{"drawings":[outline_id]},"dx_nm":1_000_000,"dy_nm":2_000_000}))
        .unwrap();
    assert_eq!(s.revision(), rev + 1);
    let shifted_plane: Vec<Point> = moved_plane.iter().map(|p| Point { x_nm: p.x_nm + 1_000_000, y_nm: p.y_nm + 2_000_000 }).collect();
    assert_eq!(view(&s).zones()[0].points, shifted_plane);
    // Moving outline + tied zone together also succeeds cleanly.
    let move_both = json!({
        "board": board,
        "expected_revision": s.revision(),
        "items": {"drawings": [outline_id], "zones": [zone_id]},
        "dx_nm": -1_000_000,
        "dy_nm": -2_000_000,
    });
    s.apply(MOVE_ITEMS, &move_both).unwrap();
    assert_eq!(view(&s).zones()[0].points, moved_plane);

    // 3. Chamfering Board Outline corners updates the tied plane in the same undo step; dry_run is read-only.
    let before_chamfer = s.snapshot().unwrap();
    let chamfer_dry = json!({
        "board": board,
        "expected_revision": s.revision(),
        "drawing": outline_id,
        "style": "chamfer",
        "size_nm": 2_000_000,
        "corners": [0],
        "dry_run": true,
    });
    let chamfer_preview = s.execute(EDIT_OUTLINE_CORNERS, &chamfer_dry).unwrap();
    assert_eq!(chamfer_preview["outline_corners"]["changed"], true);
    assert!(Arc::ptr_eq(&before_chamfer, &s.snapshot().unwrap()));
    let rev = s.revision();
    s.execute(
        EDIT_OUTLINE_CORNERS,
        &json!({"board":board,"expected_revision":rev,"drawing":outline_id,"style":"chamfer","size_nm":2_000_000,"corners":[0],"dry_run":false}),
    )
    .unwrap();
    assert_eq!(s.revision(), rev + 1);
    assert_eq!(view(&s).zones()[0].points.len(), 5);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(view(&s).zones()[0].points, moved_plane);

    // 4. Adding a closed cutout inside the board keeps the tied plane valid; adding an open path refuses.
    drawing(&mut s, &CUTOUT, true);
    assert_eq!(view(&s).zones()[0].points, moved_plane);
    s.apply("edit.undo", &Value::Null).unwrap();
    let outline_layer = view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let open_pts: Vec<_> = CUTOUT[..3].iter().map(|&[x_nm, y_nm]| Point { x_nm, y_nm }).collect();
    let rev = s.revision();
    let err = refuses(&mut s, ADD_DRAWING, &json!({"board":board,"expected_revision":rev,"layer":outline_layer,"points":open_pts,"closed":false}));
    assert!(err.to_string().contains("open paths"));

    // 5. Deleting the Board Outline alone refuses while the tied zone exists; deleting both together succeeds.
    let rev = s.revision();
    let err = refuses(&mut s, DELETE_DRAWING, &json!({"board":board,"expected_revision":rev,"drawing":outline_id}));
    assert!(err.to_string().contains("closed Board Outline"));
    let rev = s.revision();
    let err = refuses(&mut s, DELETE, &json!({"board":board,"expected_revision":rev,"items":{"drawings":[outline_id]}}));
    assert!(err.to_string().contains("closed Board Outline"));
    let before_del = encode_documents(s.snapshot().unwrap()).unwrap();
    let both = BoardSelection { drawings: [outline_id].into(), zones: [zone_id].into(), ..Default::default() };
    s.apply(DELETE, &json!({"board":board,"expected_revision":s.revision(),"items":both})).unwrap();
    assert!(view(&s).zones().is_empty());
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before_del);

    // 6. Pasting a second separate Board Outline exterior refuses atomically.
    let copied = s.execute(COPY, &json!({"board":board,"expected_revision":s.revision(),"items":{"drawings":[outline_id]}})).unwrap();
    let rev = s.revision();
    let err = refuses(&mut s, PASTE, &json!({"board":board,"expected_revision":rev,"text":copied["clipboard"],"x_nm":60_000_000,"y_nm":0}));
    assert!(err.to_string().contains("multiple separate exteriors"), "{err}");

    // 7. Updating pullback via pcb.set_zone regenerates the tied plane in one undo step.
    s.apply(SET_ZONE, &json!({"board":board,"expected_revision":s.revision(),"zone":zone_id,"outline_tie":{"pullback_nm":1_000_000}})).unwrap();
    assert_eq!(view(&s).zones()[0].outline_tie, Some(OutlineTie { pullback_nm: 1_000_000 }));
    assert_eq!(
        view(&s).zones()[0].points,
        [
            Point { x_nm: -4_000_000, y_nm: -4_000_000 },
            Point { x_nm: 26_000_000, y_nm: -4_000_000 },
            Point { x_nm: 26_000_000, y_nm: 34_000_000 },
            Point { x_nm: -4_000_000, y_nm: 34_000_000 },
        ]
    );
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(view(&s).zones()[0].outline_tie, Some(OutlineTie { pullback_nm: 500_000 }));
    assert_eq!(view(&s).zones()[0].points, moved_plane);

    // 8. Breaking the tie is one undo step; subsequent outline edits leave the plane unchanged.
    let rev = s.revision();
    s.apply(SET_ZONE, &json!({"board":board,"expected_revision":rev,"zone":zone_id,"outline_tie":null})).unwrap();
    assert_eq!(s.revision(), rev + 1);
    assert_eq!(view(&s).zones()[0].outline_tie, None);
    assert_eq!(view(&s).zones()[0].points, moved_plane);
    let wider = STOCK.map(|[x_nm, y_nm]| Point { x_nm: if x_nm == 25_000_000 { 29_000_000 } else { x_nm }, y_nm });
    s.apply(SET_DRAWING, &json!({"board":board,"expected_revision":s.revision(),"drawing":outline_id,"points":wider,"closed":true})).unwrap();
    assert_eq!(view(&s).zones()[0].points, moved_plane, "untied plane stays fixed after outline edit");
    // Direct points edit now succeeds on the untied zone.
    let custom = [[0, 0], [10_000_000, 0], [10_000_000, 10_000_000], [0, 10_000_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    s.apply(SET_ZONE, &json!({"board":board,"expected_revision":s.revision(),"zone":zone_id,"points":custom})).unwrap();
    assert_eq!(view(&s).zones()[0].points, custom);
    assert_eq!(view(&s).zones()[0].net, net);

    // A positional record must not turn the independent polygon back into a generated one.
    let malformed = json!({"board":board,"expected_revision":s.revision(),"zone":zone_id,"outline_tie":[500_000]});
    assert!(matches!(refuses(&mut s, SET_ZONE, &malformed), CommandError::InvalidParams(_)));
    assert_eq!(view(&s).zones()[0].points, custom);
    assert_eq!(view(&s).zones()[0].outline_tie, None);
}

/// A follower's cutout is temporarily outside translated stock, but inside the completed move.
#[test]
fn tied_plane_move_resolves_the_profile_after_dimension_followers() {
    use crate::board::{
        clipboard::BoardSelection,
        definition::USER_ARTWORK_FORMAT,
        movement::{MOVE_ITEMS, MovePlan},
        relations::{
            commands::EDIT,
            tests::{add, pick, run},
        },
    };
    let (mut s, layer, _, _) = fixture();
    drawing(&mut s, &STOCK, true);
    let mut project = s.project().unwrap().clone();
    let board = Arc::make_mut(&mut project.board);
    let follower = board.footprints().iter().position(|f| f.x_nm == 0).unwrap();
    let leader = board.footprints().iter().position(|f| f.x_nm == 16_000_000).unwrap();
    let leader_id = format!("footprint-{}", board.footprints()[leader].id);
    let key = board.footprints()[follower].key().unwrap();
    let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    definition.format = USER_ARTWORK_FORMAT.to_owned();
    // The shared definition puts the leftmost cutout at X = -4..-3 mm, inside stock starting at -5 mm.
    definition.outline_cutouts = vec![[(-4, 2), (-3, 2), (-3, 3), (-4, 3)].map(|(x, y)| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 }).to_vec()];
    s.open_snapshot(Arc::new(project));
    let a = pick(&mut s, leader, "fp.origin", None);
    let b = pick(&mut s, follower, "fp.origin", None);
    let relation = add(&mut s, "horizontal", a, b);
    run(&mut s, EDIT, json!({"id":relation,"edit":{"driving":true}})).unwrap();
    let mut args = params(&s, layer, Options::default());
    args["pullback_nm"] = json!(500_000);
    args["tie_to_outline"] = json!(true);
    let review = preview(&mut s, &args);
    accept(&mut s, args, &review);
    let source = s.snapshot().unwrap();
    let items = json!({"drawings":[view(&s).drawings()[0].id],"footprints":[leader_id]});
    let plan = MovePlan::new(source.clone(), view(&s).target, BoardSelection::parse(&items).unwrap()).unwrap();
    let delta = Point { x_nm: 3_000_000, y_nm: 0 };
    assert!(plan.at(delta).is_err(), "without followers the cutout is outside stock");
    assert!(plan.connected_at(delta).is_err());
    for preserve in [false, true] {
        let shown = plan.followed_at(delta, preserve).unwrap();
        assert_eq!(shown.board.footprints()[follower].x_nm, delta.x_nm);
        assert_eq!(shown.board.zones[0].points[0].x_nm, -1_500_000);
        let mut request = json!({"items":items,"expected_revision":s.revision(),"dx_nm":delta.x_nm,"dy_nm":0,"preserve_contacts":preserve});
        let revision = s.revision();
        s.apply(MOVE_ITEMS, &request).unwrap();
        assert_eq!(s.revision(), revision + 1);
        // Commit also refreshes relation witnesses; compare the displayed geometry, not that metadata.
        let committed = &s.project().unwrap().board;
        assert_eq!(committed.footprints(), shown.board.footprints());
        assert_eq!(committed.drawings, shown.board.drawings);
        assert_eq!(committed.zones, shown.board.zones);
        s.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(s.project().unwrap().board, source.board);

        // The dimension carries X only: shifting stock up too leaves the cutout outside for real.
        let invalid = Point { y_nm: 12_000_000, ..delta };
        assert!(plan.followed_at(invalid, preserve).unwrap_err().to_string().contains("cutout"));
        request["dy_nm"] = json!(invalid.y_nm);
        request["expected_revision"] = json!(s.revision());
        assert!(refuses(&mut s, MOVE_ITEMS, &request).to_string().contains("cutout"));
    }
}

#[test]
fn tied_plane_keeps_drill_limits_and_blind_vias() {
    use crate::board::{track, zones::SET_ZONE};

    let (mut s, layer, _, _) = fixture_with_session(track::tests::routed_fixture_with_layers(4));
    let board = view(&s).target.board;
    drawing(&mut s, &STOCK, true);
    let mut args = params(&s, layer, Options { connection: Connection::Solid, ..Options::default() });
    args["tie_to_outline"] = json!(true);
    args["pullback_nm"] = json!(500_000);
    let review = preview(&mut s, &args);
    let zone = accept(&mut s, args, &review).zone;
    let rules = crate::board::rules::Values { min_plated_drill_nm: 300_000, ..Default::default() };
    s.apply(crate::SET_RULES, &json!({"board":board,"expected_revision":s.revision(),"rules":rules})).unwrap();
    let stack = track::copper_stack(s.project().unwrap());
    let span = json!({"start":stack[0],"end":stack[1]});
    s.apply(crate::ADD_VIA, &json!({"expected_revision":s.revision(),"at":Point { x_nm: 0, y_nm: 0 },"span":span})).unwrap();

    let reopen = |s: &mut Session, expected: &str| {
        let saved = encode_documents(s.snapshot().unwrap()).unwrap();
        let path = crate::persistence::test_board_path(&saved);
        let record: Value = serde_json::from_slice(&saved[&path]).unwrap();
        assert_eq!(record["format"], expected);
        assert_eq!(record["rules"]["format"], "pcbcraft-rules/2");
        s.open_snapshot(decode_documents(&saved).unwrap());
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
    };
    reopen(&mut s, "pcbcraft-board/101");
    assert_eq!(view(&s).vias()[0].span_layers(), Some(stack[..2].to_vec()));
    assert_eq!(view(&s).zones()[0].outline_tie, Some(OutlineTie { pullback_nm: 500_000 }));
    s.apply(SET_ZONE, &json!({"board":board,"expected_revision":s.revision(),"zone":zone,"outline_tie":null})).unwrap();
    reopen(&mut s, "pcbcraft-board/99");
    let via = view(&s).vias()[0].id;
    s.apply(crate::SET_VIA_SPAN, &json!({"expected_revision":s.revision(),"vias":[via],"span":null})).unwrap();
    reopen(&mut s, "pcbcraft-board/98");
}

/// Outline-tied planes persist under board format 101 (`TIED_PLANE_BOARD_FORMAT`), keeping untied
/// boards byte-identical on earlier formats, refusing `outline_tie` in formats < 101, refusing
/// format 101 without any tied zone, refusing format 103 as newer, coexisting with format-102
/// removal limits, format-94 readable text and format-88 solder mask rules, and reverting format
/// when broken.
#[test]
fn tied_plane_persists_in_board_format_101_and_reverts_when_broken() {
    use crate::board::zones::SET_ZONE;
    use crate::persistence::{READABLE_TEXT_BOARD_FORMAT, TIED_PLANE_BOARD_FORMAT, test_board_path};

    let (mut s, layer, _, _) = fixture();
    let board = view(&s).target.board;
    drawing(&mut s, &STOCK, true);
    let untied_docs = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = test_board_path(&untied_docs);
    let format_of = |docs: &crate::persistence::Documents| -> String {
        serde_json::from_slice::<Value>(&docs[&path]).unwrap()["format"].as_str().unwrap().to_owned()
    };
    let baseline_format = format_of(&untied_docs);
    assert_ne!(baseline_format, TIED_PLANE_BOARD_FORMAT);

    // Create a tied plane -> saves as pcbcraft-board/101.
    let mut args = params(&s, layer, Options { connection: Connection::Solid, ..Options::default() });
    args["pullback_nm"] = json!(500_000);
    args["tie_to_outline"] = json!(true);
    let review = preview(&mut s, &args);
    let zone_id = accept(&mut s, args, &review).zone;
    let tied_docs = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(format_of(&tied_docs), TIED_PLANE_BOARD_FORMAT);
    assert_eq!(s.project().unwrap().board_write_format(), TIED_PLANE_BOARD_FORMAT);
    let reopened = decode_documents(&tied_docs).unwrap();
    assert_eq!(encode_documents(reopened).unwrap(), tied_docs);

    // Earlier formats refuse outline_tie; format 101 without a tied zone is refused; format 103 is newer.
    let relabel = |docs: &crate::persistence::Documents, from: &str, to: &str| {
        let mut copy = docs.clone();
        let text = String::from_utf8(copy[&path].clone()).unwrap().replacen(from, to, 1);
        copy.insert(path.clone(), text.into_bytes());
        decode_documents(&copy).map(drop).unwrap_err()
    };
    assert!(relabel(&tied_docs, TIED_PLANE_BOARD_FORMAT, &baseline_format).contains("outline_tie requires board format pcbcraft-board/101"));
    assert!(relabel(&tied_docs, TIED_PLANE_BOARD_FORMAT, "pcbcraft-board/87").contains("relation witnesses on slanted edges"));
    assert!(relabel(&tied_docs, TIED_PLANE_BOARD_FORMAT, "pcbcraft-board/88").contains("solder mask rules require board format pcbcraft-board/88"));
    assert!(relabel(&tied_docs, TIED_PLANE_BOARD_FORMAT, READABLE_TEXT_BOARD_FORMAT).contains("requires a non-default silkscreen text_readability"));
    assert!(relabel(&untied_docs, &baseline_format, TIED_PLANE_BOARD_FORMAT).contains("format 101 requires a zone tied to the Board Outline"));
    let newer = relabel(&tied_docs, TIED_PLANE_BOARD_FORMAT, "pcbcraft-board/103");
    assert!(newer.contains("saved by a newer PCBCraft in format pcbcraft-board/103; this version reads formats up to pcbcraft-board/102"));

    // Coexists with a non-default removal limit under format 102, validates stored ties there, and
    // reverts byte-identically to format 101 when the limit returns to default.
    s.apply(crate::SET_REMOVAL_LIMIT, &json!({"board":board,"limit":4,"expected_revision":s.revision()})).unwrap();
    let limited_tied_docs = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(format_of(&limited_tied_docs), "pcbcraft-board/102");
    assert_eq!(encode_documents(decode_documents(&limited_tied_docs).unwrap()).unwrap(), limited_tied_docs);
    let mut bad_tie = limited_tied_docs.clone();
    let mut bad_record: Value = serde_json::from_slice(&bad_tie[&path]).unwrap();
    bad_record["zones"][0]["points"][0]["x_nm"] = json!(123_456);
    bad_tie.insert(path.clone(), serde_json::to_vec(&bad_record).unwrap());
    assert!(decode_documents(&bad_tie).unwrap_err().contains("do not match its outline_tie pullback"));
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), tied_docs);

    // A tied, hatched plane can share a board with a waiver. Dropping each higher-priority
    // feature must leave the remaining records readable under their own header.
    let mut combined = tied_docs.clone();
    let mut record: Value = serde_json::from_slice(&combined[&path]).unwrap();
    // A stale jumper waiver still needs format 100 after the tie is removed.
    record["waivers"] =
        json!([{"id":Uuid::from_u128(8),"kind":"jumper_nets","items":["pad-1","pad-2"],"at":{"x_nm":0,"y_nm":0},"reason":"Reviewed"}]);
    combined.insert(path.clone(), serde_json::to_vec(&record).unwrap());
    let jumper = encode_documents(decode_documents(&combined).unwrap()).unwrap();
    assert_eq!(format_of(&jumper), TIED_PLANE_BOARD_FORMAT);
    assert!(relabel(&jumper, TIED_PLANE_BOARD_FORMAT, "pcbcraft-board/100").contains("outline_tie requires board format pcbcraft-board/101"));
    let mut project = decode_documents(&jumper).unwrap();
    Arc::make_mut(&mut Arc::make_mut(&mut project).board).zones[0].outline_tie = None;
    let jumper = encode_documents(project).unwrap();
    assert_eq!(format_of(&jumper), "pcbcraft-board/100");
    assert_eq!(encode_documents(decode_documents(&jumper).unwrap()).unwrap(), jumper);

    record["zones"][0]["options"]["hatch"] = json!({"line_width_nm":250_000,"gap_nm":500_000,"angle_mdeg":0});
    record["waivers"] = json!([{"id":Uuid::from_u128(7),"kind":"courtyard_overlap","items":["footprint-1","footprint-2"],"at":{"x_nm":0,"y_nm":0},"reason":"Agreed"}]);
    combined.insert(path.clone(), serde_json::to_vec(&record).unwrap());
    let combined = encode_documents(decode_documents(&combined).unwrap()).unwrap();
    assert_eq!(format_of(&combined), TIED_PLANE_BOARD_FORMAT);
    let mut project = decode_documents(&combined).unwrap();
    let board_data = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
    assert!(board_data.zones[0].options.hatch.is_some());
    assert_eq!(board_data.waivers.len(), 1);
    board_data.zones[0].outline_tie = None;
    let waived = encode_documents(project).unwrap();
    assert_eq!(format_of(&waived), "pcbcraft-board/97");
    let mut project = decode_documents(&waived).unwrap();
    Arc::make_mut(&mut Arc::make_mut(&mut project).board).waivers = Arc::default();
    let hatched = encode_documents(project).unwrap();
    assert_eq!(format_of(&hatched), "pcbcraft-board/95");
    assert_eq!(encode_documents(decode_documents(&hatched).unwrap()).unwrap(), hatched);

    // Coexists with format-94 readable text under format 101, and reverts to 94 when the tie breaks.
    let mut readable_tied = (*s.snapshot().unwrap()).clone();
    std::sync::Arc::make_mut(&mut readable_tied.board).silkscreen =
        Some(crate::board::silkscreen::Settings { text_readability: crate::board::silkscreen::TextReadability::BottomOrRight, ..Default::default() });
    let readable_tied_docs = encode_documents(std::sync::Arc::new(readable_tied)).unwrap();
    assert_eq!(format_of(&readable_tied_docs), TIED_PLANE_BOARD_FORMAT);
    assert!(
        relabel(&readable_tied_docs, TIED_PLANE_BOARD_FORMAT, READABLE_TEXT_BOARD_FORMAT)
            .contains("outline_tie requires board format pcbcraft-board/101")
    );
    let mut reopened_readable = decode_documents(&readable_tied_docs).unwrap();
    assert_eq!(encode_documents(reopened_readable.clone()).unwrap(), readable_tied_docs);
    std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(&mut reopened_readable).board).zones[0].outline_tie = None;
    let readable_only_docs = encode_documents(reopened_readable).unwrap();
    assert_eq!(format_of(&readable_only_docs), READABLE_TEXT_BOARD_FORMAT);
    assert_eq!(encode_documents(decode_documents(&readable_only_docs).unwrap()).unwrap(), readable_only_docs);

    // Coexists with a format-88 solder mask rule under format 101, and reverts to 88 when the tie breaks.
    let values = json!(crate::board::rules::Values::default());
    s.apply(crate::SET_RULES, &json!({"board":board,"expected_revision":s.revision(),"rules":values,"solder_mask":{"min_mask_sliver_nm":100_000}}))
        .unwrap();
    let masked_tied_docs = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(format_of(&masked_tied_docs), TIED_PLANE_BOARD_FORMAT);
    assert!(
        relabel(&masked_tied_docs, TIED_PLANE_BOARD_FORMAT, "pcbcraft-board/88").contains("outline_tie requires board format pcbcraft-board/101")
    );
    let reopened = decode_documents(&masked_tied_docs).unwrap();
    assert_eq!(encode_documents(reopened).unwrap(), masked_tied_docs);

    // Breaking the tie reverts the board format to 88 while the mask rule remains, then baseline when cleared.
    s.apply(SET_ZONE, &json!({"board":board,"expected_revision":s.revision(),"zone":zone_id,"outline_tie":null})).unwrap();
    let masked_only_docs = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(format_of(&masked_only_docs), "pcbcraft-board/88");
    assert_eq!(encode_documents(decode_documents(&masked_only_docs).unwrap()).unwrap(), masked_only_docs);

    s.apply(crate::SET_RULES, &json!({"board":board,"expected_revision":s.revision(),"rules":null})).unwrap();
    let broken_docs = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(format_of(&broken_docs), baseline_format);
    assert_eq!(encode_documents(decode_documents(&broken_docs).unwrap()).unwrap(), broken_docs);
}

/// The stored polygon must represent the authored inset, regardless of start vertex or winding.
#[test]
fn tied_plane_decode_checks_stored_geometry_and_record_shape() {
    let (mut s, layer, _, _) = fixture();
    drawing(&mut s, &STOCK, true);
    let mut args = params(&s, layer, Options::default());
    args["pullback_nm"] = json!(500_000);
    args["tie_to_outline"] = json!(true);
    let review = preview(&mut s, &args);
    accept(&mut s, args, &review);
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = crate::persistence::test_board_path(&saved);
    let decode = |edit: &dyn Fn(&mut Value)| {
        let mut docs = saved.clone();
        let mut board: Value = serde_json::from_slice(&docs[&path]).unwrap();
        edit(&mut board);
        docs.insert(path.clone(), serde_json::to_vec(&board).unwrap());
        decode_documents(&docs)
    };
    decode(&|b| b["zones"][0]["points"].as_array_mut().unwrap().rotate_left(1)).unwrap();
    decode(&|b| b["zones"][0]["points"].as_array_mut().unwrap().reverse()).unwrap();
    let mut point = view(&s).zones()[0].points[0];
    for drift_nm in 1..=3 {
        point.x_nm += 1;
        let result = decode(&|b| b["zones"][0]["points"][0] = json!(point));
        if drift_nm <= 2 {
            assert_eq!(result.unwrap().board.zones[0].points[0], point);
        } else {
            assert!(result.unwrap_err().contains("points do not match"));
        }
    }
    let mismatch = decode(&|b| b["zones"][0]["outline_tie"]["pullback_nm"] = json!(1_000_000)).unwrap_err();
    assert!(mismatch.contains("points do not match"), "{mismatch}");
    let missing = decode(&|b| {
        b.as_object_mut().unwrap().remove("graphics");
    })
    .unwrap_err();
    assert!(missing.contains("closed Board Outline"), "{missing}");
    let positional = decode(&|b| b["zones"][0]["outline_tie"] = json!([500_000])).unwrap_err();
    assert!(positional.contains("outline_tie object"), "{positional}");
    assert!(decode(&|b| b["zones"][0]["outline_tie"] = Value::Null).is_err());
}

/// Pullback inset handles L-shaped concave outlines, collapsed short edges via planar fallback,
/// and refuses collapsing or splitting pullbacks atomically (including during outline edits).
#[test]
fn pullback_inset_handles_concave_collapsed_edge_and_refusals() {
    use crate::SET_DRAWING;

    let (mut s, layer, _, _) = fixture();
    let board = view(&s).target.board;
    // L-shaped concave Board Outline (20 x 20 mm with 10 x 10 mm notch).
    let l_shape = [[0, 0], [20_000_000, 0], [20_000_000, 10_000_000], [10_000_000, 10_000_000], [10_000_000, 20_000_000], [0, 20_000_000]];
    drawing(&mut s, &l_shape, true);
    let outline_id = view(&s).drawings()[0].id;

    // Pullback 1 mm on L-shape preserves exact 6 straight vertices.
    let mut args = params(&s, layer, Options::default());
    args["pullback_nm"] = json!(1_000_000);
    args["tie_to_outline"] = json!(true);
    let review = preview(&mut s, &args);
    assert_eq!(
        review.plan.points,
        [
            Point { x_nm: 1_000_000, y_nm: 1_000_000 },
            Point { x_nm: 19_000_000, y_nm: 1_000_000 },
            Point { x_nm: 19_000_000, y_nm: 9_000_000 },
            Point { x_nm: 9_000_000, y_nm: 9_000_000 },
            Point { x_nm: 9_000_000, y_nm: 19_000_000 },
            Point { x_nm: 1_000_000, y_nm: 19_000_000 },
        ]
    );
    accept(&mut s, args, &review);

    // Shrinking the outline so the 1 mm pullback collapses a leg refuses atomically.
    let thin = [[0, 0], [1_500_000, 0], [1_500_000, 10_000_000], [0, 10_000_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let rev = s.revision();
    let error = refuses(&mut s, SET_DRAWING, &json!({"board":board,"expected_revision":rev,"drawing":outline_id,"points":thin,"closed":true}));
    assert!(error.to_string().contains("Pullback"), "{error}");

    // A short 0.5 mm chamfer on a 20x20 mm square collapses under 1 mm pullback -> planar fallback
    // cleanly produces a valid 4-corner inset rectangle without failing.
    let tiny_chamfer =
        [[500_000, 0], [20_000_000, 0], [20_000_000, 20_000_000], [0, 20_000_000], [0, 500_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    s.apply(SET_DRAWING, &json!({"board":board,"expected_revision":s.revision(),"drawing":outline_id,"points":tiny_chamfer,"closed":true})).unwrap();
    let zone = &view(&s).zones()[0];
    assert!(zone.points.len() >= 4);
    assert!(zones::validate_outline(&zone.points).is_ok());
}

/// Pullback insets are exact only for straight edges, so every outline-tied path refuses a
/// curved Board Outline (rounded exterior corners or a two-vertex circular cut-out) atomically
/// instead of flattening its arcs to chords.
#[test]
fn tied_plane_refuses_curved_board_outline_atomically() {
    use crate::{
        SET_DRAWING,
        board::zones::{OutlineTie, SET_ZONE},
    };

    const CURVED: &str = "needs a Board Outline of straight edges";
    let p = |x_nm: i64, y_nm: i64| Point { x_nm, y_nm };
    let (mut s, layer, _, _) = fixture();
    let other = copper_layers(&s)[1];
    let board = view(&s).target.board;
    drawing(&mut s, &STOCK, true);
    let outline_id = view(&s).drawings()[0].id;
    let outline_layer = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let options = Options { connection: Connection::Solid, ..Options::default() };
    let mut args = params(&s, layer, options.clone());
    args["pullback_nm"] = json!(500_000);
    args["tie_to_outline"] = json!(true);
    let review = preview(&mut s, &args);
    let zone_id = accept(&mut s, args, &review).zone;
    let tied_points = review.plan.points.clone();

    // STOCK with 3 mm rounded corners, in the arc convention of the rounded-board DRC fixture.
    let rounded = |s: &Session| {
        json!({
            "board": board,
            "expected_revision": s.revision(),
            "drawing": outline_id,
            "closed": true,
            "points": [
                p(-2_000_000, -5_000_000), p(22_000_000, -5_000_000), p(25_000_000, -2_000_000), p(25_000_000, 32_000_000),
                p(22_000_000, 35_000_000), p(-2_000_000, 35_000_000), p(-5_000_000, 32_000_000), p(-5_000_000, -2_000_000),
            ],
            "arcs": [
                {"edge": 1, "center": p(22_000_000, -2_000_000), "direction": "clockwise"},
                {"edge": 3, "center": p(22_000_000, 32_000_000), "direction": "clockwise"},
                {"edge": 5, "center": p(-2_000_000, 32_000_000), "direction": "clockwise"},
                {"edge": 7, "center": p(-2_000_000, -2_000_000), "direction": "clockwise"},
            ],
        })
    };

    // 1. Rounding the tied board's exterior refuses the whole edit; the tied plane is untouched.
    let edit = rounded(&s);
    let error = refuses(&mut s, SET_DRAWING, &edit).to_string();
    assert!(error.contains("Cannot update outline-tied plane zone") && error.contains(CURVED), "{error}");
    assert_eq!(view(&s).zones()[0].points, tied_points);

    // 2. A two-vertex circular cut-out inside the straight exterior refuses explicitly too.
    let circle = json!({
        "board": board,
        "expected_revision": s.revision(),
        "layer": outline_layer,
        "closed": true,
        "points": [p(10_000_000, 11_000_000), p(12_000_000, 11_000_000)],
        "arcs": [
            {"edge": 0, "center": p(11_000_000, 11_000_000), "direction": "clockwise"},
            {"edge": 1, "center": p(11_000_000, 11_000_000), "direction": "clockwise"},
        ],
    });
    let error = refuses(&mut s, ADD_DRAWING, &circle).to_string();
    assert!(error.contains(CURVED), "{error}");
    assert_eq!(view(&s).zones()[0].points, tied_points);

    // 3. Once the tie is broken the curved edit is an ordinary outline edit, but re-tying,
    // previewing or applying a tied or pulled-back plane on the curved outline refuses.
    s.apply(SET_ZONE, &json!({"board":board,"expected_revision":s.revision(),"zone":zone_id,"outline_tie":null})).unwrap();
    let edit = rounded(&s);
    s.apply(SET_DRAWING, &edit).unwrap();
    assert!(!view(&s).drawings()[0].arcs.is_empty());
    assert_eq!(view(&s).zones()[0].points, tied_points);
    let retie = json!({"board":board,"expected_revision":s.revision(),"zone":zone_id,"outline_tie":OutlineTie { pullback_nm: 500_000 }});
    let error = refuses(&mut s, SET_ZONE, &retie).to_string();
    assert!(error.contains(CURVED), "{error}");
    for (pullback_nm, tie_to_outline) in [(500_000, true), (0, true), (500_000, false)] {
        let mut args = params(&s, other, options.clone());
        args["pullback_nm"] = json!(pullback_nm);
        args["tie_to_outline"] = json!(tie_to_outline);
        let error = refuses(&mut s, PREVIEW_PLANE_ZONE, &args).to_string();
        assert!(error.contains(CURVED), "{error}");
        args["acceptance"] = json!("0".repeat(64));
        let error = refuses(&mut s, APPLY_PLANE_ZONE, &args).to_string();
        assert!(error.contains(CURVED), "{error}");
    }
    assert_eq!(view(&s).zones().len(), 1);
}

/// Changing technical layer purposes through `pcb.set_board_setup` / `pcb.preview_board_setup`
/// can change or remove the effective Board Outline. `sync_tied_zones` must regenerate tied
/// planes in the same undo step on a valid straight-outline swap, and refuse outline removal,
/// multi-exterior promotion, or curved-outline promotion atomically.
#[test]
fn tied_plane_syncs_and_refuses_on_board_setup_outline_layer_changes() {
    use crate::{DELETE_FOOTPRINTS, board::setup::preview::PREVIEW_BOARD_SETUP};

    let (mut s, layer, _, _) = fixture();
    let board = view(&s).target.board;
    // Clear footprints so `pcb.set_board_setup` allows reclassifying technical layer purposes
    // between `Outline` and `Mechanical` while the schematic keeps the plane's net active.
    let footprints: Vec<_> = view(&s).footprints().map(|f| f.id).collect();
    if !footprints.is_empty() {
        s.apply(DELETE_FOOTPRINTS, &json!({"board":board,"expected_revision":s.revision(),"footprints":footprints})).unwrap();
    }
    assert!(view(&s).footprints().next().is_none());
    let outline_layer = view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let mech_layer = Uuid::from_u128(0x5e70_0001);
    let curved_mech_layer = Uuid::from_u128(0x5e70_0002);
    // Author STOCK with an explicit stroke_nm so reclassifying its layer between Outline and
    // Mechanical passes drawing-layer validation and exercises `sync_tied_zones`.
    let stock_points: Vec<_> = STOCK.iter().map(|&[x_nm, y_nm]| Point { x_nm, y_nm }).collect();
    s.apply(
        ADD_DRAWING,
        &json!({
            "board": board,
            "expected_revision": s.revision(),
            "layer": outline_layer,
            "points": stock_points,
            "closed": true,
            "stroke_nm": 100_000,
        }),
    )
    .unwrap();

    // Create a tied plane with 0.5 mm pullback on STOCK ([-5..25, -5..35]).
    let mut args = params(&s, layer, Options { connection: Connection::Solid, ..Options::default() });
    args["pullback_nm"] = json!(500_000);
    args["tie_to_outline"] = json!(true);
    let review = preview(&mut s, &args);
    accept(&mut s, args, &review);
    let initial_points = view(&s).zones()[0].points.clone();
    assert_eq!(
        initial_points,
        [
            Point { x_nm: -4_500_000, y_nm: -4_500_000 },
            Point { x_nm: 24_500_000, y_nm: -4_500_000 },
            Point { x_nm: 24_500_000, y_nm: 34_500_000 },
            Point { x_nm: -4_500_000, y_nm: 34_500_000 },
        ]
    );

    // Add two Mechanical layers via pcb.set_board_setup (outline unchanged -> succeeds cleanly).
    let mut base_setup = serde_json::to_value(view(&s).setup().unwrap()).unwrap();
    base_setup["layers"].as_array_mut().unwrap().push(json!({
        "id": mech_layer,
        "name": "Mechanical 1",
        "purpose": "mechanical",
    }));
    base_setup["layers"].as_array_mut().unwrap().push(json!({
        "id": curved_mech_layer,
        "name": "Mechanical 2",
        "purpose": "mechanical",
    }));
    s.apply(SET_BOARD_SETUP, &json!({"board":board,"expected_revision":s.revision(),"setup":base_setup})).unwrap();
    assert_eq!(view(&s).zones()[0].points, initial_points);

    // Draw a second disjoint straight closed outline on mech_layer ([40..80, 0..20]).
    let alt_outline = [[40_000_000, 0], [80_000_000, 0], [80_000_000, 20_000_000], [40_000_000, 20_000_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    s.apply(
        ADD_DRAWING,
        &json!({
            "board": board,
            "expected_revision": s.revision(),
            "layer": mech_layer,
            "points": alt_outline,
            "closed": true,
            "stroke_nm": 100_000,
        }),
    )
    .unwrap();

    // Draw a two-vertex circular drawing on curved_mech_layer.
    s.apply(
        ADD_DRAWING,
        &json!({
            "board": board,
            "expected_revision": s.revision(),
            "layer": curved_mech_layer,
            "points": [Point { x_nm: 0, y_nm: 10_000_000 }, Point { x_nm: 20_000_000, y_nm: 10_000_000 }],
            "arcs": [
                {"edge": 0, "center": Point { x_nm: 10_000_000, y_nm: 10_000_000 }, "direction": "clockwise"},
                {"edge": 1, "center": Point { x_nm: 10_000_000, y_nm: 10_000_000 }, "direction": "clockwise"},
            ],
            "closed": true,
            "stroke_nm": 100_000,
        }),
    )
    .unwrap();
    assert_eq!(view(&s).zones()[0].points, initial_points);

    let setup_with_purposes = |s: &Session, outline_p: &str, mech_p: &str, curved_p: &str| {
        let mut setup = serde_json::to_value(view(s).setup().unwrap()).unwrap();
        for entry in setup["layers"].as_array_mut().unwrap() {
            let id = entry["id"].as_str().unwrap();
            if id == outline_layer.to_string() {
                entry["purpose"] = json!(outline_p);
            } else if id == mech_layer.to_string() {
                entry["purpose"] = json!(mech_p);
            } else if id == curved_mech_layer.to_string() {
                entry["purpose"] = json!(curved_p);
            }
        }
        setup
    };

    // 1. Reclassifying the Outline layer to Mechanical leaves no Board Outline -> preview + apply refuse.
    let no_outline = setup_with_purposes(&s, "mechanical", "mechanical", "mechanical");
    let rev = s.revision();
    let preview_reply = s.execute(PREVIEW_BOARD_SETUP, &json!({"board":board,"expected_revision":rev,"setup":no_outline})).unwrap();
    assert_eq!(preview_reply["board_setup_preview"]["can_apply"], json!(false));
    let msg = preview_reply["board_setup_preview"]["refusal"]["message"].as_str().unwrap();
    assert!(msg.contains("Cannot update outline-tied plane zone"), "{msg}");
    let err = refuses(&mut s, SET_BOARD_SETUP, &json!({"board":board,"expected_revision":rev,"setup":no_outline})).to_string();
    assert!(err.contains("Cannot update outline-tied plane zone"), "{err}");
    assert_eq!(view(&s).zones()[0].points, initial_points);

    // 2. Promoting mech_layer to Outline alongside the existing Outline creates two exteriors -> refuses.
    let multi_outline = setup_with_purposes(&s, "outline", "outline", "mechanical");
    let rev = s.revision();
    let preview_reply = s.execute(PREVIEW_BOARD_SETUP, &json!({"board":board,"expected_revision":rev,"setup":multi_outline})).unwrap();
    assert_eq!(preview_reply["board_setup_preview"]["can_apply"], json!(false));
    let msg = preview_reply["board_setup_preview"]["refusal"]["message"].as_str().unwrap();
    assert!(msg.contains("Cannot update outline-tied plane zone"), "{msg}");
    let err = refuses(&mut s, SET_BOARD_SETUP, &json!({"board":board,"expected_revision":rev,"setup":multi_outline})).to_string();
    assert!(err.contains("Cannot update outline-tied plane zone"), "{err}");
    assert_eq!(view(&s).zones()[0].points, initial_points);

    // 3. Swapping curved_mech_layer to Outline -> refuses curved outline atomically.
    let curved_outline = setup_with_purposes(&s, "mechanical", "mechanical", "outline");
    let rev = s.revision();
    let preview_reply = s.execute(PREVIEW_BOARD_SETUP, &json!({"board":board,"expected_revision":rev,"setup":curved_outline})).unwrap();
    assert_eq!(preview_reply["board_setup_preview"]["can_apply"], json!(false));
    let msg = preview_reply["board_setup_preview"]["refusal"]["message"].as_str().unwrap();
    assert!(msg.contains("needs a Board Outline of straight edges"), "{msg}");
    let err = refuses(&mut s, SET_BOARD_SETUP, &json!({"board":board,"expected_revision":rev,"setup":curved_outline})).to_string();
    assert!(err.contains("needs a Board Outline of straight edges"), "{err}");
    assert_eq!(view(&s).zones()[0].points, initial_points);

    // 4. Swapping Outline <-> mech_layer switches to [40..80, 0..20] and regenerates tied zone in one undo step.
    let swapped = setup_with_purposes(&s, "mechanical", "outline", "mechanical");
    let before_rev = s.revision();
    let preview_reply = s.execute(PREVIEW_BOARD_SETUP, &json!({"board":board,"expected_revision":before_rev,"setup":swapped})).unwrap();
    assert_eq!(preview_reply["board_setup_preview"]["can_apply"], json!(true));
    s.apply(SET_BOARD_SETUP, &json!({"board":board,"expected_revision":before_rev,"setup":swapped})).unwrap();
    assert_eq!(s.revision(), before_rev + 1);
    let swapped_points = vec![
        Point { x_nm: 40_500_000, y_nm: 500_000 },
        Point { x_nm: 79_500_000, y_nm: 500_000 },
        Point { x_nm: 79_500_000, y_nm: 19_500_000 },
        Point { x_nm: 40_500_000, y_nm: 19_500_000 },
    ];
    assert_eq!(view(&s).zones()[0].points, swapped_points);

    // One undo restores both board setup and tied plane geometry; redo restores both again.
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(view(&s).zones()[0].points, initial_points);
    assert_eq!(view(&s).setup().unwrap().layers().iter().find(|l| l.id == outline_layer).unwrap().purpose, LayerPurpose::Outline);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(view(&s).zones()[0].points, swapped_points);
    assert_eq!(view(&s).setup().unwrap().layers().iter().find(|l| l.id == mech_layer).unwrap().purpose, LayerPurpose::Outline);
}

/// `pcb.set_outline_dimension` regenerates outline-tied planes in the same undo step and runs
/// the same tied-plane validation during `dry_run: true` as during apply.
#[test]
fn tied_plane_syncs_and_refuses_on_outline_dimension_edits() {
    use crate::board::drawing::dimensions::{Anchor, DimensionEdit, SET_OUTLINE_DIMENSION};

    let (mut s, layer, _, _) = fixture();
    let board = view(&s).target.board;
    drawing(&mut s, &STOCK, true);
    let outline_id = view(&s).drawings()[0].id;
    let mut args = params(&s, layer, Options { connection: Connection::Solid, ..Options::default() });
    args["pullback_nm"] = json!(500_000);
    args["tie_to_outline"] = json!(true);
    let review = preview(&mut s, &args);
    accept(&mut s, args, &review);
    let before_points = view(&s).zones()[0].points.clone();
    let before_drawings = view(&s).drawings();

    // Shrinking width to 0.8 mm collapses a 0.5 mm pullback: public preview, dry_run and apply all refuse atomically.
    let before_preview_rev = s.revision();
    let preview_err =
        view(&s).preview_outline_dimension(outline_id, DimensionEdit::Width { size_nm: 800_000, anchor: Anchor::Start }).unwrap_err().to_string();
    assert!(preview_err.contains("Pullback"), "preview_outline_dimension: {preview_err}");
    assert_eq!(s.revision(), before_preview_rev);
    assert_eq!(view(&s).drawings(), before_drawings);
    assert_eq!(view(&s).zones()[0].points, before_points);

    // A valid preview succeeds while leaving stored drawings, tied zones, and revision untouched.
    let valid_plan = view(&s).preview_outline_dimension(outline_id, DimensionEdit::Width { size_nm: 40_000_000, anchor: Anchor::Start }).unwrap();
    assert_eq!(valid_plan.value_nm, Some(40_000_000));
    assert!(!valid_plan.moved.is_empty());
    assert_eq!(s.revision(), before_preview_rev);
    assert_eq!(view(&s).drawings(), before_drawings);
    assert_eq!(view(&s).zones()[0].points, before_points);

    for dry_run in [true, false] {
        let rev = s.revision();
        let err = refuses(
            &mut s,
            SET_OUTLINE_DIMENSION,
            &json!({
                "board": board,
                "expected_revision": rev,
                "drawing": outline_id,
                "dimension": "width",
                "value_nm": 800_000,
                "anchor": "start",
                "dry_run": dry_run,
            }),
        )
        .to_string();
        assert!(err.contains("Pullback"), "dry_run={dry_run}: {err}");
        assert_eq!(view(&s).zones()[0].points, before_points);
    }

    // Widening STOCK from 30 mm (x=-5..25) to 40 mm (x=-5..35) with anchor="start" updates tied zone in one step.
    let before_rev = s.revision();
    s.apply(
        SET_OUTLINE_DIMENSION,
        &json!({
            "board": board,
            "expected_revision": before_rev,
            "drawing": outline_id,
            "dimension": "width",
            "value_nm": 40_000_000,
            "anchor": "start",
        }),
    )
    .unwrap();
    assert_eq!(s.revision(), before_rev + 1);
    assert_eq!(
        view(&s).zones()[0].points,
        [
            Point { x_nm: -4_500_000, y_nm: -4_500_000 },
            Point { x_nm: 34_500_000, y_nm: -4_500_000 },
            Point { x_nm: 34_500_000, y_nm: 34_500_000 },
            Point { x_nm: -4_500_000, y_nm: 34_500_000 },
        ]
    );
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(view(&s).zones()[0].points, before_points);
}

/// Reshaping an outline-tied plane's geometry (`pcb.split_zone` by line, `pcb.subtract_from_zone`,
/// `pcb.merge_zones`) is refused until the tie is broken, while layer-preserving operations
/// (`pcb.copy_zone` and `pcb.split_zone` with `by_layer: true`) keep the valid outline tie.
#[test]
fn tied_plane_refuses_outline_reshaping_and_keeps_tie_on_layer_copies() {
    use crate::board::zones::{
        ADD_ZONE, OutlineTie, SET_ZONE,
        reshape::{COPY_ZONE, MERGE_ZONES, SPLIT_ZONE, SUBTRACT_FROM_ZONE},
    };

    let (mut s, front, net, _) = fixture();
    let back = copper_layers(&s)[1];
    let board = view(&s).target.board;
    drawing(&mut s, &STOCK, true);

    let mut args = params(&s, front, Options::default());
    args["pullback_nm"] = json!(500_000);
    args["tie_to_outline"] = json!(true);
    let review = preview(&mut s, &args);
    let tied_id = accept(&mut s, args, &review).zone;

    // Split by line is refused while tied.
    let rev = s.revision();
    let split_err = refuses(
        &mut s,
        SPLIT_ZONE,
        &json!({
            "board": board,
            "expected_revision": rev,
            "zone": tied_id,
            "line": [{"x_nm": 10_000_000, "y_nm": -10_000_000}, {"x_nm": 10_000_000, "y_nm": 40_000_000}],
        }),
    )
    .to_string();
    assert!(split_err.contains("tied to the Board Outline"), "{split_err}");

    // Subtract shape is refused while tied.
    let rev = s.revision();
    let sub_err = refuses(
        &mut s,
        SUBTRACT_FROM_ZONE,
        &json!({
            "board": board,
            "expected_revision": rev,
            "zone": tied_id,
            "points": [
                {"x_nm": 5_000_000, "y_nm": 5_000_000},
                {"x_nm": 10_000_000, "y_nm": 5_000_000},
                {"x_nm": 10_000_000, "y_nm": 10_000_000},
                {"x_nm": 5_000_000, "y_nm": 10_000_000},
            ],
        }),
    )
    .to_string();
    assert!(sub_err.contains("tied to the Board Outline"), "{sub_err}");

    // Merging a tied zone with an overlapping untied zone on the same net and layer is refused.
    let rev = s.revision();
    let untied_res = s
        .execute(
            ADD_ZONE,
            &json!({
                "board": board,
                "expected_revision": rev,
                "layer": front,
                "net": net,
                "points": [
                    {"x_nm": 0, "y_nm": 0},
                    {"x_nm": 10_000_000, "y_nm": 0},
                    {"x_nm": 10_000_000, "y_nm": 10_000_000},
                    {"x_nm": 0, "y_nm": 10_000_000},
                ],
                "options": Options::default(),
            }),
        )
        .unwrap();
    let untied_id: Uuid = serde_json::from_value(untied_res["zone_id"].clone()).unwrap();
    let rev = s.revision();
    let merge_err = refuses(
        &mut s,
        MERGE_ZONES,
        &json!({
            "board": board,
            "expected_revision": rev,
            "zones": [tied_id, untied_id],
        }),
    )
    .to_string();
    assert!(merge_err.contains("tied to the Board Outline"), "{merge_err}");

    // Copy zone to another layer keeps the valid outline tie and round-trips in format 101.
    let rev = s.revision();
    let copied = s
        .execute(
            COPY_ZONE,
            &json!({
                "board": board,
                "expected_revision": rev,
                "zone": tied_id,
                "layers": [back],
            }),
        )
        .unwrap();
    assert_eq!(copied["zones"]["created"].as_array().unwrap().len(), 1);
    let tied_zones: Vec<_> = view(&s).zones().iter().filter(|z| z.outline_tie == Some(OutlineTie { pullback_nm: 500_000 })).collect();
    assert_eq!(tied_zones.len(), 2);
    let docs = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&docs).unwrap()).unwrap(), docs);

    // Put a tied zone on both layers, then split by layer: both resulting zones keep the tie.
    let multi_layers = if front < back { vec![front, back] } else { vec![back, front] };
    let rev = s.revision();
    s.apply(
        SET_ZONE,
        &json!({
            "board": board,
            "expected_revision": rev,
            "zone": tied_id,
            "layers": multi_layers,
        }),
    )
    .unwrap();
    let rev = s.revision();
    s.apply(
        SPLIT_ZONE,
        &json!({
            "board": board,
            "expected_revision": rev,
            "zone": tied_id,
            "by_layer": true,
        }),
    )
    .unwrap();
    assert_eq!(view(&s).zones().iter().filter(|z| z.outline_tie == Some(OutlineTie { pullback_nm: 500_000 })).count(), 3);
    let docs = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&docs).unwrap()).unwrap(), docs);
}

/// Rounding corners on a Board Outline with an outline-tied plane is refused in both `dry_run`
/// and commit (because tied planes require a straight-edge Board Outline), while chamfering stays
/// straight and regenerates the tied plane atomically.
#[test]
fn tied_plane_refuses_rounded_board_outline_corners() {
    use crate::board::drawing::EDIT_OUTLINE_CORNERS;

    let (mut s, layer, _, _) = fixture();
    let board = view(&s).target.board;
    drawing(&mut s, &STOCK, true);
    let outline_id = view(&s).drawings()[0].id;

    let mut args = params(&s, layer, Options::default());
    args["pullback_nm"] = json!(500_000);
    args["tie_to_outline"] = json!(true);
    let review = preview(&mut s, &args);
    accept(&mut s, args, &review);
    let before_points = view(&s).zones()[0].points.clone();

    for dry_run in [true, false] {
        let rev = s.revision();
        let err = refuses(
            &mut s,
            EDIT_OUTLINE_CORNERS,
            &json!({
                "board": board,
                "expected_revision": rev,
                "drawing": outline_id,
                "style": "round",
                "size_nm": 2_000_000,
                "corners": [0],
                "dry_run": dry_run,
            }),
        )
        .to_string();
        assert!(err.contains("curved"), "dry_run={dry_run}: {err}");
        assert_eq!(view(&s).zones()[0].points, before_points);
    }

    // Chamfering produces straight edges and regenerates the tied plane in one undo step.
    let rev = s.revision();
    s.apply(
        EDIT_OUTLINE_CORNERS,
        &json!({
            "board": board,
            "expected_revision": rev,
            "drawing": outline_id,
            "style": "chamfer",
            "size_nm": 2_000_000,
            "corners": [0],
        }),
    )
    .unwrap();
    assert_eq!(view(&s).zones()[0].points.len(), 5);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(view(&s).zones()[0].points, before_points);
}

/// Breaking an outline tie changes the `pcb.census` zones digest even though the zone polygon is
/// unchanged.
#[test]
fn tied_plane_changes_census_zone_digest_when_tie_breaks() {
    use crate::board::census::CENSUS;
    use crate::board::zones::SET_ZONE;

    let (mut s, layer, _, _) = fixture();
    let board = view(&s).target.board;
    drawing(&mut s, &STOCK, true);

    let mut args = params(&s, layer, Options::default());
    args["pullback_nm"] = json!(500_000);
    args["tie_to_outline"] = json!(true);
    let review = preview(&mut s, &args);
    let zone_id = accept(&mut s, args, &review).zone;

    let before_points = view(&s).zones()[0].points.clone();
    let tied_digest = s.execute(CENSUS, &json!({"board": board})).unwrap()["census"]["digests"]["zones"].clone();
    assert!(tied_digest.is_string(), "{tied_digest}");

    let rev = s.revision();
    s.apply(SET_ZONE, &json!({"board": board, "expected_revision": rev, "zone": zone_id, "outline_tie": null})).unwrap();
    assert_eq!(view(&s).zones()[0].points, before_points);
    let broken_digest = s.execute(CENSUS, &json!({"board": board})).unwrap()["census"]["digests"]["zones"].clone();
    assert!(broken_digest.is_string(), "{broken_digest}");
    assert_ne!(tied_digest, broken_digest);
}

/// When the complete Board Outline exterior comes from a footprint (with no authored outline
/// drawings), moving both that footprint and the tied zone succeeds in one undo step, while
/// moving the tied zone alone or without the exterior-owner footprint is still rejected.
#[test]
fn tied_plane_allows_complete_move_with_footprint_owned_exterior() {
    use crate::board::{
        clipboard::BoardSelection,
        definition::USER_ARTWORK_FORMAT,
        movement::{MOVE_ITEMS, MovePlan},
    };

    let (mut s, layer, _, _) = fixture();
    let mut project = s.project().unwrap().clone();
    assert!(project.board.drawings.is_none());
    let other_id = format!("footprint-{}", project.board.footprints()[0].id);
    let owner_num = project.allocation_high_water() + 1;
    let owner_pos = Point { x_nm: 10_000_000, y_nm: 15_000_000 };
    let mut owner_fp = project.board.footprints()[0].clone();
    let base_key = owner_fp.key().unwrap();
    let mut owned_def = (**project.board.definitions.get(&base_key).unwrap()).clone();
    owned_def.id = "exterior-owner".to_owned();
    owned_def.format = USER_ARTWORK_FORMAT.to_owned();
    // Split a 30x40 mm closed exterior around the board-only housing footprint into two open outline_segments.
    let local = |x: i64, y: i64| Point { x_nm: x - owner_pos.x_nm, y_nm: y - owner_pos.y_nm };
    owned_def.outline_segments = vec![
        vec![local(-5_000_000, -5_000_000), local(25_000_000, -5_000_000), local(25_000_000, 35_000_000)],
        vec![local(25_000_000, 35_000_000), local(-5_000_000, 35_000_000), local(-5_000_000, -5_000_000)],
    ];
    owner_fp.id = owner_num;
    owner_fp.component = 0;
    owner_fp.board_reference = Some("H1".into());
    owner_fp.definition = owned_def.id.clone();
    owner_fp.mapping = Some(Default::default());
    owner_fp.unconnected_pads = owned_def.pads.iter().map(|pad| pad.number.clone()).collect();
    owner_fp.pad_overrides.clear();
    owner_fp.x_nm = owner_pos.x_nm;
    owner_fp.y_nm = owner_pos.y_nm;
    let owner_id = format!("footprint-{owner_num}");
    let new_key = owned_def.key();
    {
        let board = Arc::make_mut(&mut project.board);
        board.definitions.insert(new_key, Arc::new(owned_def));
        board.append_saved(owner_fp).unwrap();
    }
    project.numeric_id_high_water = Some(owner_num);
    let owner = project.board.footprints().iter().position(|fp| fp.id == owner_num).unwrap();
    s.open_snapshot(Arc::new(project));
    assert!(view(&s).authored_outline().is_empty());
    assert!(encode_documents(s.snapshot().unwrap()).is_ok());

    let mut args = params(&s, layer, Options::default());
    args["pullback_nm"] = json!(500_000);
    args["tie_to_outline"] = json!(true);
    let review = preview(&mut s, &args);
    let zone_id = accept(&mut s, args, &review).zone;
    let before_points = view(&s).zones()[0].points.clone();
    let board_id = view(&s).target.board;
    let source = s.snapshot().unwrap();

    // Independent zone move and zone + unrelated footprint move are both rejected.
    for items in [json!({"zones": [zone_id]}), json!({"zones": [zone_id], "footprints": [other_id]})] {
        let sel = BoardSelection::parse(&items).unwrap();
        let plan_err = MovePlan::new(source.clone(), view(&s).target, sel).unwrap_err().to_string();
        assert!(plan_err.contains("tied to the Board Outline"), "{plan_err}");
        let rev = s.revision();
        let cmd_err = refuses(
            &mut s,
            MOVE_ITEMS,
            &json!({"board": board_id, "expected_revision": rev, "items": items, "dx_nm": 2_000_000, "dy_nm": 1_000_000}),
        )
        .to_string();
        assert!(cmd_err.contains("tied to the Board Outline"), "{cmd_err}");
    }

    // Selecting both the exterior-owner footprint and the tied zone succeeds and shifts both together.
    let both = json!({"footprints": [owner_id], "zones": [zone_id]});
    let delta = Point { x_nm: 2_000_000, y_nm: 1_000_000 };
    let plan = MovePlan::new(source.clone(), view(&s).target, BoardSelection::parse(&both).unwrap()).unwrap();
    let shown = plan.at(delta).unwrap();
    let expected_points: Vec<Point> = before_points.iter().map(|p| Point { x_nm: p.x_nm + delta.x_nm, y_nm: p.y_nm + delta.y_nm }).collect();
    assert_eq!(shown.board.zones[0].points, expected_points);

    let rev = s.revision();
    s.apply(MOVE_ITEMS, &json!({"board": board_id, "expected_revision": rev, "items": both, "dx_nm": delta.x_nm, "dy_nm": delta.y_nm})).unwrap();
    assert_eq!(s.revision(), rev + 1);
    assert_eq!(view(&s).zones()[0].points, expected_points);
    assert_eq!(s.project().unwrap().board.footprints()[owner].x_nm, owner_pos.x_nm + delta.x_nm);
    assert_eq!(s.project().unwrap().board.footprints()[owner].y_nm, owner_pos.y_nm + delta.y_nm);

    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(view(&s).zones()[0].points, before_points);
    assert_eq!(s.project().unwrap().board.footprints()[owner].x_nm, owner_pos.x_nm);
    assert_eq!(s.project().unwrap().board.footprints()[owner].y_nm, owner_pos.y_nm);

    // Moving only the exterior-owner footprint still brings the tied zone along.
    let rev = s.revision();
    s.apply(
        MOVE_ITEMS,
        &json!({"board": board_id, "expected_revision": rev, "items": {"footprints": [owner_id]}, "dx_nm": delta.x_nm, "dy_nm": delta.y_nm}),
    )
    .unwrap();
    assert_eq!(view(&s).zones()[0].points, expected_points);
}
