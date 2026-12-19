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
    let mut s = routed_fixture();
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
