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
    assert_eq!((zone.id, zone.net, zone.layer), (committed.zone, net, layer));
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
    let error = s.execute(command, params).unwrap_err();
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &snapshot));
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
}

/// Every foreign zone with numeric priority <= the proposal is identified, even if disjoint.
/// Higher-priority foreign areas and another layer remain authored and are handled by normal fill.
#[test]
fn same_layer_priority_conflicts_refuse_and_higher_priority_is_preserved() {
    let (mut s, layer, net, foreign) = fixture();
    drawing(&mut s, &STOCK, true);
    let [outside, inside] = [[[30_000_000, 30_000_000], [32_000_000, 30_000_000], [32_000_000, 32_000_000], [30_000_000, 32_000_000]], CUTOUT]
        .map(|ring| ring.map(|[x_nm, y_nm]| Point { x_nm, y_nm }));
    let other_layer = copper_layers(&s)[1];
    for (layer, priority, points) in [(layer, 0, outside), (layer, 1, inside), (layer, 2, inside), (other_layer, 0, inside)] {
        let options = Options { priority, connection: Connection::Solid, ..Options::default() };
        s.apply(zones::ADD_ZONE, &json!({"expected_revision":s.revision(),"layer":layer,"net":foreign,"points":points,"options":options})).unwrap();
    }
    let foreign_zones = view(&s).zones().to_vec();
    let options = Options { priority: 1, connection: Connection::Solid, ..Options::default() };
    let args = params(&s, layer, options.clone());
    let conflict = refuses(&mut s, PREVIEW_PLANE_ZONE, &args).to_string();
    for zone in &foreign_zones {
        assert_eq!(conflict.contains(&zone.id.to_string()), zone.layer == layer && zone.options.priority <= options.priority);
    }
    let blockers: Vec<_> = foreign_zones.iter().filter(|z| conflict.contains(&z.id.to_string())).map(|z| z.id).collect();
    s.apply(zones::DELETE_ZONES, &json!({"expected_revision":s.revision(),"zones":blockers})).unwrap();
    let args = params(&s, layer, options.clone());
    let review = preview(&mut s, &args);
    assert_eq!(review.plan.options.priority, options.priority);
    let mut preserved: Vec<_> = foreign_zones
        .iter()
        .filter(|zone| zone.layer == layer && !blockers.contains(&zone.id))
        .map(|zone| PreservedZone { zone: zone.id, net: zone.net, priority: zone.options.priority })
        .collect();
    preserved.sort_unstable_by_key(|zone| zone.zone);
    assert_eq!(review.plan.preserved_foreign_zones, preserved);
    assert!(!preserved.is_empty());
    let change = accept(&mut s, args, &review);
    assert!(change.created);
    let retained: Vec<_> = foreign_zones.into_iter().filter(|zone| !blockers.contains(&zone.id)).collect();
    for zone in retained {
        assert!(view(&s).zones().contains(&zone));
    }
    let board = view(&s).target.board;
    s.execute(REFILL_ZONES, &json!({"board":board})).unwrap();
    let (_, fill) = view(&s).completed_zone_fill().unwrap();
    let generated = fill.zones.iter().find(|zone| zone.id == change.zone && zone.net == net).unwrap();
    let is_inside = |point| generated.islands.iter().any(|island| island.region.contains(point).unwrap() == Some(true));
    assert!(!is_inside([11_000_000, 11_000_000])); // Existing high-priority foreign zone.
    assert!(!is_inside([12_100_000, 11_000_000])); // Its ordinary inter-net clearance.
    assert!(is_inside([13_000_000, 11_000_000]));
}

/// An unresolved same-layer foreign zone is not preserved, regardless of relative priority.
/// A retired ordinary zone on another layer is outside this review and stays authored.
#[test]
fn retired_foreign_zone_refuses_both_preview_and_apply() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    drawing(&mut s, &STOCK, true);
    let [layer, other] = copper_layers(&s).try_into().unwrap();
    let mut pins = Vec::new();
    for x in 0..6 {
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
    connect(&mut s, 4, 5);
    let (board, setup) = (view(&s).target.board, view(&s).setup().unwrap().clone());
    s.apply(
        SET_BOARD_SETUP,
        &json!({"board":board,"expected_revision":s.revision(),"setup":setup,
        "reference_intent":{"plane_defaults":[{"layer":layer,"net":net},{"layer":other,"net":net}]}}),
    )
    .unwrap();

    let points = CUTOUT.map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let ordinary = Options { priority: 10, ..Options::default() };
    s.apply(zones::ADD_ZONE, &json!({"expected_revision":s.revision(),"layer":layer,"net":foreign,"points":points,"options":ordinary})).unwrap();
    let authored = view(&s).zones().to_vec();
    let args = params(&s, layer, Options::default());
    let review = preview(&mut s, &args);
    assert_eq!(review.plan.preserved_foreign_zones, [PreservedZone { zone: authored[0].id, net: foreign, priority: 10 }]);

    connect(&mut s, 3, 4);
    assert_eq!(view(&s).zone_net_state(foreign), "retired");
    let old = &authored[0];
    for priority in [0, 10, 11] {
        let mut args = params(&s, layer, Options { priority, ..Options::default() });
        let diagnostic = refuses(&mut s, PREVIEW_PLANE_ZONE, &args).to_string();
        assert!(diagnostic.contains(&old.id.to_string()) && diagnostic.contains(&foreign.to_string()));
        assert!(diagnostic.contains("retired") && diagnostic.contains("Properties"));
        args["acceptance"] = json!(review.acceptance);
        assert_eq!(refuses(&mut s, APPLY_PLANE_ZONE, &args).to_string(), diagnostic);
        assert_eq!(view(&s).zones(), authored);
    }
    let args = params(&s, other, Options::default());
    let review_other = preview(&mut s, &args);
    assert!(review_other.plan.preserved_foreign_zones.is_empty());
    assert!(accept(&mut s, args, &review_other).created);
    assert!(view(&s).zones().contains(old));
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(view(&s).zones(), authored);
    s.apply("edit.undo", &Value::Null).unwrap();
    let args = params(&s, layer, Options::default());
    assert_eq!(preview(&mut s, &args).plan.preserved_foreign_zones, review.plan.preserved_foreign_zones);
}
