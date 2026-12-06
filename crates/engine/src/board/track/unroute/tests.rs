use super::{
    super::tests::{copper_layers, route, routed_fixture, view},
    *,
};
use crate::{
    SET_FOOTPRINT_TRANSFORM,
    board::{
        drawing::{Drawing, Drawings},
        ratsnest::TERMINALS_BUILT,
        setup::{Layer, LayerPurpose},
        update::{NetState, TerminalKey},
        via_nets::SET_VIA_NET,
    },
    persistence::{decode_documents, encode_documents},
};
use std::{cell::Cell, sync::Arc};

struct Tee {
    session: Session,
    args: Value,
    front: Uuid,
    tip: Point,
    junction: Point,
    trunk: Track,
    arm: Uuid,
    orphan: Uuid,
    standalone: Uuid,
    right: Value,
    net: usize,
}

/// Author a T whose branch meets the middle of one unsplit trunk segment, with a via on
/// the branch and a separate standalone via. No project document is hand edited.
fn tee() -> Tee {
    let mut session = routed_fixture();
    let ratsnest = view(&session).ratsnest().unwrap();
    let left = ratsnest.lines[0].from.clone();
    let middle = ratsnest.lines[0].to.clone();
    let right = ratsnest.lines[1].to.clone();
    let net = ratsnest.lines[0].net;
    let board = view(&session).target.board;
    session
        .apply(
            SET_FOOTPRINT_TRANSFORM,
            &json!({"board":board,"footprint":middle.footprint,
        "x_nm":middle.position.x_nm,"y_nm":middle.position.y_nm + 4_000_000,"rotation":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    // Face the routed pads inward so the straight trunk doesn't cross a neighboring land.
    let right_center = view(&session).footprints().find(|f| f.id == right.footprint).unwrap().position;
    session
        .apply(
            SET_FOOTPRINT_TRANSFORM,
            &json!({"board":board,"footprint":right.footprint,
        "x_nm":right_center.x_nm,"y_nm":right_center.y_nm,"rotation":180,"expected_revision":session.revision()}),
        )
        .unwrap();
    let tip = session.project().unwrap().board.pad_position(middle.pad).unwrap();
    let right_end = session.project().unwrap().board.pad_position(right.pad).unwrap();
    let junction = Point { x_nm: tip.x_nm, y_nm: left.position.y_nm };
    let front = copper_layers(&session)[0];
    route(&mut session, front, &[left.position, right_end]).unwrap();
    let trunk = view(&session).tracks()[0].clone();
    route(&mut session, front, &[tip, junction]).unwrap();
    let arm = view(&session).tracks().iter().find(|track| track.id != trunk.id).unwrap().id;
    let branch_via = Point { x_nm: tip.x_nm, y_nm: tip.y_nm - 2_000_000 };
    session.apply(ADD_VIA, &json!({"board":board,"at":branch_via,"expected_revision":session.revision()})).unwrap();
    let orphan = view(&session).vias()[0].id;
    let isolated = Point { x_nm: tip.x_nm, y_nm: tip.y_nm + 10_000_000 };
    session.apply(ADD_VIA, &json!({"board":board,"at":isolated,"expected_revision":session.revision()})).unwrap();
    let standalone = view(&session).vias().iter().find(|v| v.id != orphan).unwrap().id;
    let args = json!({"board":board,"from":address(middle.pad),"to":address(left.pad),"expected_revision":session.revision()});
    Tee { session, args, front, tip, junction, trunk, arm, orphan, standalone, right: address(right.pad), net }
}

/// Command arguments use board-local pad addresses.
fn address(pad: crate::board::Pad) -> Value {
    let mut value = pad.inspect();
    value.as_object_mut().unwrap().remove("board");
    value
}

/// A shared trunk and a via supported by that trunk stay with or without their locks.
#[test]
fn part_and_connection_omit_locks_outside_the_arm() {
    let Tee { mut session, mut args, trunk, arm, orphan, junction, .. } = tee();
    let at = Point { x_nm: (trunk.start.x_nm + junction.x_nm) / 2, ..junction };
    session.apply(ADD_VIA, &json!({"board":args["board"],"at":at,"expected_revision":session.revision()})).unwrap();
    let via = view(&session).vias().iter().find(|via| via.at == at).unwrap().id;
    session
        .apply(
            SET_COPPER_LOCKED,
            &json!({"board":args["board"],"tracks":[trunk.id],"vias":[via],"locked":true,"expected_revision":session.revision()}),
        )
        .unwrap();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let revision = session.revision();
    args["expected_revision"] = json!(revision);
    args["dry_run"] = json!(true);
    let connection = session.execute(UNROUTE_CONNECTION, &args).unwrap();
    let mut part = json!({"board":args["board"],"footprint":args["from"]["footprint"],"expected_revision":revision,"dry_run":true});
    let preview = session.execute(part::UNROUTE_PART, &part).unwrap();
    assert_eq!(connection["removed"], json!({"tracks":[arm],"vias":[orphan]}));
    assert_eq!(connection["kept"], json!([]));
    assert_eq!(preview["kept"], connection["kept"]);
    assert_eq!(preview["removed_by_net"][0]["tracks"], connection["removed"]["tracks"]);
    assert_eq!(preview["removed_by_net"][0]["vias"], connection["removed"]["vias"]);
    assert_eq!(session.revision(), revision);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    part["dry_run"] = json!(false);
    let apply = session.execute(part::UNROUTE_PART, &part).unwrap();
    assert_eq!(apply["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(apply["kept"], preview["kept"]);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// Preview and apply agree on the removed IDs; an interior contact doesn't require splitting
/// or rebuilding the shared trunk. One airwire returns, and Undo/Redo and save/reopen agree.
#[test]
fn unroute_tee_preserves_shared_trunk() {
    let Tee { mut session, mut args, mut trunk, arm, orphan, standalone, net, .. } = tee();
    session
        .apply(SET_COPPER_LOCKED, &json!({"board":args["board"],"tracks":[trunk.id],"locked":true,"expected_revision":session.revision()}))
        .unwrap();
    trunk.locked = true;
    assert!(view(&session).ratsnest().unwrap().lines.iter().all(|line| line.net != net));
    let revision = session.revision();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    args["expected_revision"] = json!(revision);
    args["dry_run"] = json!(true);
    let preview = session.execute(UNROUTE_CONNECTION, &args).unwrap();
    assert_eq!(preview["removed"], json!({"tracks":[arm],"vias":[orphan]}));
    assert_eq!(preview["kept"], json!([]));
    assert_eq!(preview["requested"], json!({"from":args["from"],"to":args["to"]}));
    assert_eq!(preview["unrouted"], json!([{"from":args["to"],"to":args["from"]}]));
    assert_eq!(preview["revision"], revision);
    assert_eq!(session.revision(), revision);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_CONNECTION, &args).unwrap();
    assert_eq!(applied["removed"], preview["removed"]);
    assert_eq!(session.revision(), revision + 1);
    assert_eq!(view(&session).tracks(), &[trunk]);
    assert_eq!(view(&session).vias().iter().map(|via| via.id).collect::<Vec<_>>(), vec![standalone]);
    let ratsnest = view(&session).ratsnest().unwrap();
    assert_eq!(ratsnest.lines.iter().filter(|line| line.net == net).count(), 1);
    let after = encode_documents(session.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&after).unwrap();
    assert_eq!(reopened.board_view(reopened.board_target().unwrap()).unwrap().ratsnest(), Ok(ratsnest));
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    session.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), after);
    args["expected_revision"] = json!(session.revision());
    refuses_without_edit(&mut session, &args, "not joined by routed copper");
    session.apply("edit.undo", &Value::Null).unwrap();
    args["expected_revision"] = json!(session.revision());
    session.apply(UNROUTE_CONNECTION, &args).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), after);
}

/// An omitted land still has a plated barrel. Reach it through the pad's other
/// projection, remove only the selected arm, and leave the retained pad's copper.
#[test]
fn unroute_follows_the_barrel_on_a_layer_without_a_land() {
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

    let [front, back] = copper_layers(&session)[..] else { panic!("expected front and back") };
    assert!(view(&session).footprint(&id).unwrap().pads[0].copper_land_on(back).is_none());
    route(&mut session, front, &[to, Point { x_nm: to.x_nm, y_nm: to.y_nm + 3_000_000 }]).unwrap();
    let kept = view(&session).tracks()[0].id;
    route(&mut session, back, &[from, to]).unwrap();
    let cut = view(&session).tracks().iter().find(|track| track.layer == back).unwrap().id;
    assert!(view(&session).ratsnest().unwrap().lines.is_empty());
    let args = json!({"board":view(&session).target.board,"from":{"footprint":id,"pad":"1"},"to":{"footprint":id,"pad":"2"},
        "expected_revision":session.revision(),"dry_run":true});
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let preview = session.execute(UNROUTE_CONNECTION, &args).unwrap();
    assert_eq!(preview["removed"], json!({"tracks":[cut],"vias":[]}));
    assert_eq!(preview["unrouted"].as_array().unwrap().len(), 1);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    let mut args = args;
    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_CONNECTION, &args).unwrap();
    assert_eq!(applied["removed"], preview["removed"]);
    assert_eq!(applied["unrouted"], preview["unrouted"]);
    assert_eq!(view(&session).tracks().iter().map(|track| track.id).collect::<Vec<_>>(), [kept]);
    assert_eq!(view(&session).ratsnest().unwrap().lines.len(), 1);
    let after = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&after).unwrap()).unwrap(), after);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// Tiny budgets make monotonic progress without exposing a partial edit. Dropping an apply
/// midway is inert; changing batch size leaves the preview and real display delta identical.
#[test]
fn unroute_preparation_yields_and_preserves_report() {
    let Tee { mut session, mut args, arm, orphan, .. } = tee();
    let revision = session.revision();
    let before = session.snapshot().unwrap();
    let mut abandoned = session.prepare_copper_edit(UNROUTE_CONNECTION, &args).unwrap();
    let initial = abandoned.progress();
    assert!(!abandoned.step(0));
    assert_eq!(abandoned.progress(), initial);
    for completed in 1..=16 {
        assert!(!abandoned.step(1), "unroute finished before visiting the contacts");
        assert_eq!(abandoned.progress().completed, completed);
        assert!(abandoned.take_result().unwrap().is_none());
    }
    drop(abandoned);
    assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);

    args["dry_run"] = json!(true);
    let oracle = session.execute(UNROUTE_CONNECTION, &args).unwrap();
    assert_eq!(oracle["removed"], json!({"tracks":[arm],"vias":[orphan]}));
    assert_eq!(oracle["unrouted"], json!([{"from":args["to"],"to":args["from"]}]));
    for budget in [1, 7] {
        let mut job = session.prepare_copper_edit(UNROUTE_CONNECTION, &args).unwrap();
        let mut pending = 0;
        loop {
            let previous = job.progress().completed;
            if job.step(budget) {
                break;
            }
            assert_eq!(job.progress().completed, previous + budget);
            pending += 1;
            assert!(pending < 10_000, "tiny requests must not starve the planner");
            assert!(job.take_result().unwrap().is_none());
        }
        assert!(pending > 1);
        let finished = job.progress();
        assert_eq!(finished.stage, "Prepared");
        assert!(job.step(budget), "stepping a completed unroute must not restart it");
        assert_eq!(job.progress(), finished);
        let prepared = job.take_result().unwrap().unwrap();
        let (unchanged, report) = session.commit_copper_edit_with_report(prepared).unwrap();
        assert_eq!(unchanged, revision);
        assert_eq!(report, Some(oracle.clone()));
        assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    }
}

/// Sparse overlapping envelopes prune globally, including across the former block boundary.
/// Poll once per charged index visit and compare source-ordered hits to a full scan.
#[test]
fn sparse_unroute_index_prunes_at_budget_one() {
    const COUNT: usize = 16_384;
    let bounds: Vec<_> = (0..COUNT)
        .map(|id| {
            let x = ((COUNT - id) * 10) as f64;
            [x, -1., x + 10., 1.]
        })
        .collect();
    let mut cx = Context::from_waker(Waker::noop());
    let mut build = std::pin::pin!(Index::new(&bounds));
    let index = loop {
        if let Poll::Ready(index) = build.as_mut().poll(&mut cx) {
            break index;
        }
    };
    for id in [0, 127, 128, COUNT / 2, COUNT - 1] {
        let query = bounds[id];
        let expected: Vec<_> = bounds.iter().enumerate().filter_map(|(other, b)| (query[0] <= b[2] && b[0] <= query[2]).then_some(other)).collect();
        let mut search = std::pin::pin!(index.query(query));
        let mut visits = 0;
        let found = loop {
            match search.as_mut().poll(&mut cx) {
                Poll::Pending => {
                    visits += 1;
                    assert!(visits < 64, "sparse query {id} failed to prune the global hierarchy");
                }
                Poll::Ready(found) => break found,
            }
        };
        assert!(visits > 1, "the sparse search must be resumable");
        assert_eq!(found.into_iter().collect::<Vec<_>>(), expected);
    }
}

/// Overlapping end caps let the shortest walk skip the pad-side segment. Remove both UUIDs,
/// preserve the trunk, and report the left-to-middle edge even though `to` is the right pad.
#[test]
fn segmented_arm_reports_actual_display_delta() {
    let Tee { mut session, mut args, front, tip, junction, trunk, arm, right, .. } = tee();
    session.apply(DELETE_TRACKS, &json!({"tracks":[arm],"expected_revision":session.revision()})).unwrap();
    let retained_left = std::mem::replace(&mut args["to"], right);
    let split = Point { x_nm: tip.x_nm, y_nm: tip.y_nm - 400_000 };
    route(&mut session, front, &[tip, split, junction]).unwrap();
    let removed: Vec<_> = view(&session).tracks().iter().filter(|t| t.id != trunk.id).map(|t| t.id).collect();
    assert_eq!(removed.len(), 2);
    args["expected_revision"] = json!(session.revision());
    args["dry_run"] = json!(true);
    let preview = session.execute(UNROUTE_CONNECTION, &args).unwrap();
    assert_eq!(preview["removed"]["tracks"], json!(removed));
    assert_eq!(preview["requested"]["to"], args["to"]);
    assert_eq!(preview["unrouted"], json!([{"from":retained_left,"to":args["from"]}]));
    args["dry_run"] = json!(false);
    let committed = session.execute(UNROUTE_CONNECTION, &args).unwrap();
    assert_eq!(committed["unrouted"], preview["unrouted"]);
    assert_eq!(view(&session).tracks(), &[trunk]);
}

/// The first and last track end caps touch across the short middle segment. The cut must
/// include that now-padless segment, but leave the unrelated floating track and via alone.
#[test]
fn segmented_arm_removes_detached_interior_piece() {
    for locked in [false, true] {
        let Tee { mut session, mut args, front, tip, junction, trunk, arm, standalone, .. } = tee();
        session.apply(DELETE_TRACKS, &json!({"tracks":[arm],"expected_revision":session.revision()})).unwrap();
        route(&mut session, front, &[Point { x_nm: -30_000_000, y_nm: -20_000_000 }, Point { x_nm: -29_000_000, y_nm: -20_000_000 }]).unwrap();
        let unrelated = view(&session).tracks().iter().find(|track| track.id != trunk.id).unwrap().clone();
        let a = Point { x_nm: tip.x_nm, y_nm: tip.y_nm - 1_000_000 };
        let b = Point { x_nm: tip.x_nm, y_nm: tip.y_nm - 1_100_000 };
        route(&mut session, front, &[tip, a, b, junction]).unwrap();
        let middle = view(&session).tracks().iter().find(|t| t.start == a && t.end == b).unwrap().id;
        let mut retained = vec![trunk, unrelated];
        if locked {
            session
                .apply(SET_COPPER_LOCKED, &json!({"board":args["board"],"tracks":[middle],"locked":true,"expected_revision":session.revision()}))
                .unwrap();
            retained.push(view(&session).tracks().iter().find(|t| t.id == middle).unwrap().clone());
        }
        retained.sort_unstable_by_key(|track| track.id);
        let removed: Vec<_> = view(&session).tracks().iter().filter(|t| !retained.contains(t)).map(|t| t.id).collect();
        assert_eq!(removed.len(), if locked { 2 } else { 3 });
        let kept = if locked { json!([{"id":middle,"reason":"locked"}]) } else { json!([]) };
        args["expected_revision"] = json!(session.revision());
        let before = session.snapshot().unwrap();
        for dry_run in [true, false] {
            args["dry_run"] = json!(dry_run);
            let report = session.execute(UNROUTE_CONNECTION, &args).unwrap();
            assert_eq!(report["removed"]["tracks"], json!(removed));
            assert_eq!(report["kept"], kept);
            if dry_run {
                assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
            }
        }
        assert_eq!(view(&session).tracks(), retained);
        assert_eq!(view(&session).vias().iter().map(|via| via.id).collect::<Vec<_>>(), vec![standalone]);
    }
}

/// Two mutually touching automatic vias are removed together unless a retained via anchors
/// them. The via that was already standalone never enters the affected component.
#[test]
fn newly_floating_via_group_respects_anchors() {
    for locked in [false, true] {
        let Tee { mut session, mut args, tip, orphan, standalone, .. } = tee();
        let at = Point { x_nm: tip.x_nm + 500_000, y_nm: tip.y_nm - 2_000_000 };
        session.apply(ADD_VIA, &json!({"at":at,"expected_revision":session.revision()})).unwrap();
        let outer = view(&session).vias().iter().find(|v| v.at == at).unwrap().id;
        if locked {
            session
                .apply(SET_COPPER_LOCKED, &json!({"board":args["board"],"vias":[outer],"locked":true,"expected_revision":session.revision()}))
                .unwrap();
        }
        let mut affected = vec![orphan, outer];
        affected.sort_unstable();
        args["expected_revision"] = json!(session.revision());
        let report = session.execute(UNROUTE_CONNECTION, &args).unwrap();
        assert_eq!(report["kept"], if locked { json!([{"id":outer,"reason":"locked"}]) } else { json!([]) });
        assert_eq!(report["removed"]["vias"], if locked { json!([]) } else { json!(affected) });
        let mut remaining = vec![standalone];
        if locked {
            remaining.extend(affected);
            remaining.sort_unstable();
        }
        assert_eq!(view(&session).vias().iter().map(|v| v.id).collect::<Vec<_>>(), remaining);
    }
}

/// When the entire arm is locked, both modes report it but leave copper, revision,
/// connectivity and Undo untouched.
#[test]
fn unroute_connection_reports_locked_arm_without_an_edit() {
    let Tee { mut session, mut args, arm, net, .. } = tee();
    let before_lock = encode_documents(session.snapshot().unwrap()).unwrap();
    session.apply(SET_COPPER_LOCKED, &json!({"board":args["board"],"tracks":[arm],"locked":true,"expected_revision":session.revision()})).unwrap();
    let revision = session.revision();
    let locked = encode_documents(session.snapshot().unwrap()).unwrap();
    args["expected_revision"] = json!(revision);
    for dry_run in [true, false] {
        args["dry_run"] = json!(dry_run);
        let result = session.execute(UNROUTE_CONNECTION, &args).unwrap();
        assert_eq!(result["removed"], json!({"tracks":[],"vias":[]}));
        assert_eq!(result["kept"], json!([{"id":arm,"reason":"locked"}]));
        assert_eq!(result["unrouted"], json!([]));
        assert_eq!(result["revision"], revision);
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), locked);
        assert!(view(&session).ratsnest().unwrap().lines.iter().all(|line| line.net != net));
    }
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_lock);
}

/// A protected arm segment and a via that would otherwise be orphaned must not stop
/// deletion of the unlocked segment. Unrelated locks are not reported.
#[test]
fn unroute_connection_cuts_unlocked_copper_and_reports_scoped_locks() {
    let Tee { mut session, mut args, front, tip, junction, arm, orphan, standalone, net, .. } = tee();
    session.apply(DELETE_TRACKS, &json!({"board":args["board"],"tracks":[arm],"expected_revision":session.revision()})).unwrap();
    let split = Point { x_nm: tip.x_nm, y_nm: tip.y_nm - 1_000_000 };
    route(&mut session, front, &[tip, split, junction]).unwrap();
    let tracks = view(&session).tracks();
    let kept_track = tracks.iter().find(|track| track.start == tip && track.end == split).unwrap().id;
    let removed = tracks.iter().find(|track| track.start == split && track.end == junction).unwrap().id;
    session
        .apply(
            SET_COPPER_LOCKED,
            &json!({"board":args["board"],"tracks":[kept_track],"vias":[orphan,standalone],"locked":true,
            "expected_revision":session.revision()}),
        )
        .unwrap();
    let mut kept = [kept_track, orphan];
    kept.sort_unstable();
    let kept = json!(kept.map(|id| json!({"id":id,"reason":"locked"})));
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let revision = session.revision();
    args["expected_revision"] = json!(revision);
    args["dry_run"] = json!(true);
    let preview = session.execute(UNROUTE_CONNECTION, &args).unwrap();
    assert_eq!(preview["removed"], json!({"tracks":[removed],"vias":[]}));
    assert_eq!(preview["kept"], kept);
    assert_eq!(preview["unrouted"], json!([{"from":args["to"],"to":args["from"]}]));
    assert_eq!(session.revision(), revision);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_CONNECTION, &args).unwrap();
    assert_eq!(applied["kept"], preview["kept"]);
    assert_eq!(applied["removed"], preview["removed"]);
    assert_eq!(applied["unrouted"], preview["unrouted"]);
    assert_eq!(session.revision(), revision + 1);
    let board = view(&session);
    assert!(board.tracks().iter().any(|track| track.id == kept_track && track.locked));
    assert!(!board.tracks().iter().any(|track| track.id == removed));
    assert!(board.vias().iter().any(|via| via.id == orphan && via.locked));
    assert!(board.vias().iter().any(|via| via.id == standalone && via.locked));
    assert_eq!(board.ratsnest().unwrap().lines.iter().filter(|line| line.net == net).count(), 1);
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// A locked arm segment that still joins the pads after the cut is kept, the unlocked arm
/// copper is removed, and no ratsnest edge is reported because the pads stay connected.
#[test]
fn unroute_connection_removes_unlocked_arm_while_a_lock_keeps_pads_joined() {
    let Tee { mut session, mut args, front, tip, junction, arm, net, .. } = tee();
    session.apply(DELETE_TRACKS, &json!({"tracks":[arm],"expected_revision":session.revision()})).unwrap();
    // The long segment starts on the pad contour and crosses the pad, so the walk reaches the
    // pad through it first; the short spur only touches the pad and the long segment.
    let above = Point { x_nm: tip.x_nm, y_nm: tip.y_nm + 400_000 };
    route(&mut session, front, &[tip, above]).unwrap();
    route(&mut session, front, &[above, junction]).unwrap();
    let tracks = view(&session).tracks();
    let spur = tracks.iter().find(|track| track.start == tip && track.end == above).unwrap().id;
    let long = tracks.iter().find(|track| track.start == above && track.end == junction).unwrap().id;
    session.apply(SET_COPPER_LOCKED, &json!({"board":args["board"],"tracks":[long],"locked":true,"expected_revision":session.revision()})).unwrap();
    assert!(view(&session).ratsnest().unwrap().lines.iter().all(|line| line.net != net));
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let revision = session.revision();
    args["expected_revision"] = json!(revision);
    args["dry_run"] = json!(true);
    let preview = session.execute(UNROUTE_CONNECTION, &args).unwrap();
    assert_eq!(preview["removed"], json!({"tracks":[spur],"vias":[]}));
    assert_eq!(preview["kept"], json!([{"id":long,"reason":"locked"}]));
    assert_eq!(preview["unrouted"], json!([]));
    assert_eq!(session.revision(), revision);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_CONNECTION, &args).unwrap();
    assert_eq!(applied["removed"], preview["removed"]);
    assert_eq!(applied["kept"], preview["kept"]);
    assert_eq!(applied["unrouted"], json!([]));
    assert_eq!(session.revision(), revision + 1);
    let board = view(&session);
    assert!(board.tracks().iter().any(|track| track.id == long && track.locked));
    assert!(!board.tracks().iter().any(|track| track.id == spur));
    assert!(board.ratsnest().unwrap().lines.iter().all(|line| line.net != net));
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// With no candidate to build, report-only apply must still yield for every lock entry.
#[test]
fn kept_reports_yield_per_lock_for_both_unroute_commands() {
    let Tee { mut session, mut args, front, tip, junction, arm, .. } = tee();
    let mut project = session.snapshot().unwrap().as_ref().clone();
    let board = Arc::make_mut(&mut project.board);
    board.tracks.retain(|track| track.id != arm);
    board.vias.clear();
    // Long end segments avoid skipping an interior segment via a land or the trunk.
    // IDs run opposite to the route so discovery order is not the report order.
    const LOCKS: i64 = 16;
    let point = |i| Point {
        x_nm: tip.x_nm,
        y_nm: match i {
            0 => tip.y_nm,
            LOCKS => junction.y_nm,
            _ => tip.y_nm - 650_000 + (junction.y_nm - tip.y_nm + 1_300_000) * (i - 1) / (LOCKS - 2),
        },
    };
    for i in 0..LOCKS {
        board.tracks.push(Track {
            id: Uuid::from_u128((LOCKS - i) as u128),
            locked: true,
            layer: front,
            width_nm: 50_000,
            start: point(i),
            end: point(i + 1),
        });
    }
    board.tracks.sort_by_key(|track| track.id);
    session.open_snapshot(Arc::new(project));
    let revision = session.revision();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    args["expected_revision"] = json!(revision);
    let part_args = json!({"board":args["board"],"footprint":args["from"]["footprint"],"expected_revision":revision});
    let expected = Value::Array((1..=LOCKS).map(|i| json!({"id":Uuid::from_u128(i as u128),"reason":"locked"})).collect());

    for (command, args) in [(UNROUTE_CONNECTION, &args), (part::UNROUTE_PART, &part_args)] {
        KEPT_REPORT_ITEMS.with(|items| items.set(0));
        let mut job = session.prepare_copper_edit(command, args).unwrap();
        loop {
            let before = KEPT_REPORT_ITEMS.with(Cell::get);
            let done = job.step(1);
            assert!(KEPT_REPORT_ITEMS.with(Cell::get) - before <= 1, "{command} rendered several locks in one step");
            if done {
                break;
            }
        }
        assert_eq!(KEPT_REPORT_ITEMS.with(Cell::get), LOCKS as usize, "{command} did not budget each report entry");
        let (after, report) = session.commit_copper_edit_with_report(job.take_result().unwrap().unwrap()).unwrap();
        let report = report.unwrap();
        assert_eq!(report["kept"], expected);
        if command == UNROUTE_CONNECTION {
            assert_eq!(report["removed"], json!({"tracks":[],"vias":[]}));
            assert_eq!(report["unrouted"], json!([]));
        } else {
            assert_eq!(report["removed_by_net"], json!([]));
        }
        assert_eq!(after, revision);
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    }
}

/// A large part-side branch exercises both candidate construction and cutting. For the
/// connection planner, keep that same amount of extra copper off the tiny locked island.
#[test]
fn locked_arm_planning_is_bounded_per_step() {
    const SEGMENTS: usize = 512;
    for command in [part::UNROUTE_PART, UNROUTE_CONNECTION] {
        let Tee { mut session, mut args, tip, arm, front, .. } = tee();
        let mut project = session.snapshot().unwrap().as_ref().clone();
        let board = Arc::make_mut(&mut project.board);
        board.vias.clear();
        board.tracks.iter_mut().find(|track| track.id == arm).unwrap().locked = true;
        let point =
            |i: usize| Point { x_nm: tip.x_nm + if command == UNROUTE_CONNECTION { 80_000_000 } else { 0 }, y_nm: tip.y_nm + i as i64 * 1_000_000 };
        for i in 0..SEGMENTS {
            board.tracks.push(Track {
                id: Uuid::from_u128(i as u128 + 1),
                locked: false,
                layer: front,
                width_nm: 50_000,
                start: point(i),
                end: point(i + 1),
            });
        }
        board.tracks.sort_by_key(|track| track.id);
        session.open_snapshot(Arc::new(project));
        if command == part::UNROUTE_PART {
            args = json!({"board":args["board"],"footprint":args["from"]["footprint"]});
        }
        args["expected_revision"] = json!(session.revision());
        args["dry_run"] = json!(true);
        let counts = || [ARM_CANDIDATES.with(Cell::get), ARM_INSERTIONS.with(Cell::get), RESET_MARKS.with(Cell::get)];
        let initial = counts();
        let mut job = session.prepare_copper_edit(command, &args).unwrap();
        loop {
            let before: usize = counts().into_iter().sum();
            let done = job.step(1);
            assert!(counts().into_iter().sum::<usize>() - before <= 1, "{command} batched lock planning inside one step");
            if done {
                break;
            }
        }
        let report = session.commit_copper_edit_with_report(job.take_result().unwrap().unwrap()).unwrap().1.unwrap();
        assert_eq!(report["kept"], json!([{"id":arm,"reason":"locked"}]));
        let [candidates, cut, resets] = counts();
        if command == part::UNROUTE_PART {
            assert!(candidates - initial[0] >= SEGMENTS && cut - initial[1] >= SEGMENTS);
        } else {
            // Only the two far pads and their shared trunk were reached before restoring the arm.
            assert_eq!(resets - initial[2], 3);
        }
    }
}

/// Malformed, stale, wrong-net and ambiguous requests must fail before publishing any cut.
#[test]
fn invalid_endpoints_and_nonexclusive_arms_do_not_edit() {
    let Tee { mut session, args, front, tip, junction, .. } = tee();
    let mut bad = args.clone();
    bad["expected_revision"] = json!(session.revision() - 1);
    refuses_without_edit(&mut session, &bad, "revision");
    bad = args.clone();
    bad["from"]["pad"] = json!("999");
    refuses_without_edit(&mut session, &bad, "pads with copper");
    bad["from"]["pad"] = json!("1");
    refuses_without_edit(&mut session, &bad, "same intended net");
    bad["from"] = args["to"].clone();
    refuses_without_edit(&mut session, &bad, "distinct pads");
    bad["from"]["unexpected"] = json!(true);
    refuses_without_edit(&mut session, &bad, "footprint ID and a pad number");
    bad = args.clone();
    bad["board"] = json!(Uuid::nil());
    refuses_without_edit(&mut session, &bad, "board");
    bad = args.clone();
    bad["from"] = args["to"].clone();
    bad["to"] = args["from"].clone();
    refuses_without_edit(&mut session, &bad, "No exclusive routed arm");
    // Add an independent path from the first pad to the trunk. A cut confined to one
    // shortest path cannot make it unrouted, so keep both routes.
    let split = Point { x_nm: tip.x_nm, y_nm: tip.y_nm - 650_000 };
    let offset = Point { x_nm: tip.x_nm - 2_000_000, y_nm: split.y_nm };
    // A single parallel diagonal would pass too near the other pad of a 0402. Depart
    // vertically until clear of both lands, then continue to a separate trunk contact.
    route(&mut session, front, &[tip, split, offset, Point { x_nm: offset.x_nm, y_nm: junction.y_nm }]).unwrap();
    let mut loop_args = args.clone();
    loop_args["expected_revision"] = json!(session.revision());
    refuses_without_edit(&mut session, &loop_args, "without cutting another connection");
}

/// On a large board, no planning step copies or checks more than one candidate item or
/// resolves more than one display terminal. A large unrelated accepted net adds no display
/// work, and applying the cut leaves the same board as the shared deletion command.
#[test]
fn large_board_candidate_and_delta_work_is_bounded_per_step() {
    let Tee { mut session, mut args, front, trunk, arm, orphan, net, .. } = tee();
    let mut project = session.snapshot().unwrap().as_ref().clone();
    let board = Arc::make_mut(&mut project.board);
    for i in 0..1024_i64 {
        let start = Point { x_nm: -80_000_000 + (i % 32) * 400_000, y_nm: -80_000_000 + (i / 32) * 400_000 };
        let end = Point { x_nm: start.x_nm + 100_000, y_nm: start.y_nm };
        board.tracks.push(Track { id: Uuid::from_u128(i as u128 + 1), locked: false, layer: front, width_nm: trunk.width_nm, start, end });
    }
    board.tracks.sort_by_key(|track| track.id);
    let drawing_layer = Uuid::from_u128(10_000);
    let drawing_items: Vec<Drawing> = (0..128_i64)
        .map(|i| Drawing {
            id: Uuid::from_u128(20_000 + i as u128),
            layer: drawing_layer,
            points: (0..8_i64).map(|p| Point { x_nm: i * 1_000_000 + p * 100_000, y_nm: -50_000_000 }).collect(),
            closed: false,
            filled: false,
            stroke_nm: Some(150_000),
            text: None,
        })
        .collect();
    let drawing_count = drawing_items.len();
    let drawing_points: usize = drawing_items.iter().map(|drawing| drawing.points.len()).sum();
    board.drawings = Some(Drawings {
        layers: vec![Layer { id: drawing_layer, name: "Board Outline 2".into(), purpose: LayerPurpose::Outline, side: None }],
        items: drawing_items,
    });
    let baseline = Arc::make_mut(board.baseline.as_mut().unwrap());
    let terminals = baseline.nets[net].terminals.len();
    let template = baseline.components.values().next().unwrap().clone();
    let mut pins: Vec<String> = (1..=1024).map(|n| n.to_string()).collect();
    pins.sort();
    let mut unrelated = Vec::with_capacity(4096);
    for offset in 0..4_u64 {
        let component = 10_000 + offset;
        let mut state = template.clone();
        state.reference = format!("U{}", 1000 + offset);
        state.terminals = pins.clone();
        state.package = None;
        baseline.components.insert(component, state);
        for terminal in &pins {
            unrelated.push(TerminalKey { component, terminal: terminal.clone() });
        }
    }
    let display_name = baseline.nets[net].display_name.is_some().then(|| "UNRELATED".into());
    baseline.nets.push(NetState { display_name, terminals: unrelated, names: vec!["UNRELATED".into()], origin: None });
    baseline.nets.sort_by(|a, b| a.terminals.cmp(&b.terminals));
    baseline.validate().unwrap();
    let items = board.tracks.len() + board.vias.len() + board.footprints().len() + 1 + drawing_count + drawing_points;
    project.board.drawings.clone().unwrap().validate(&project).unwrap();
    session.open_snapshot(Arc::new(project));
    args["expected_revision"] = json!(session.revision());
    args["dry_run"] = json!(true);

    let counts = || (CANDIDATE_ITEMS.with(Cell::get), TERMINALS_BUILT.with(Cell::get));
    CANDIDATE_ITEMS.with(|count| count.set(0));
    TERMINALS_BUILT.with(|count| count.set(0));
    DELTA_WALKS.with(|count| count.set(0));
    let mut job = session.prepare_copper_edit(UNROUTE_CONNECTION, &args).unwrap();
    loop {
        let before = counts();
        let done = job.step(1);
        let after = counts();
        assert!(after.0 - before.0 <= 1, "one step copied or checked several candidate items");
        assert!(after.1 - before.1 <= 1, "one step resolved several display terminals");
        if done {
            break;
        }
    }
    let (candidate, built) = counts();
    assert!(candidate >= items, "candidate construction must visit every board item cooperatively: {candidate} < {items}");
    assert_eq!(built, 2 * terminals, "only the net containing the detached pad is built, once before and once after");
    assert_eq!(DELTA_WALKS.with(Cell::get), 0, "unrelated pads outside the affected nets must not seed island walks");
    let (_, preview) = session.commit_copper_edit_with_report(job.take_result().unwrap().unwrap()).unwrap();
    let preview = preview.unwrap();
    assert_eq!(preview["removed"], json!({"tracks":[arm],"vias":[orphan]}));
    assert_eq!(preview["unrouted"], json!([{"from":args["to"],"to":args["from"]}]));

    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_CONNECTION, &args).unwrap();
    assert_eq!(applied["removed"], preview["removed"]);
    assert_eq!(applied["unrouted"], preview["unrouted"]);
    let unrouted = session.snapshot().unwrap();
    session.apply("edit.undo", &Value::Null).unwrap();
    session.apply(DELETE_TRACKS, &json!({"tracks":[arm],"vias":[orphan],"expected_revision":session.revision()})).unwrap();
    assert!(*session.snapshot().unwrap().board == *unrouted.board);
}

/// Overlapping pads that both stay on the retained side don't block a cut on another arm.
/// The overlap is made before any copper is routed, since a footprint move carries track ends.
#[test]
fn retained_side_pad_overlap_allows_cut() {
    let mut session = routed_fixture();
    let ratsnest = view(&session).ratsnest().unwrap();
    let (left, middle, right) = (ratsnest.lines[0].from.clone(), ratsnest.lines[0].to.clone(), ratsnest.lines[1].to.clone());
    let board = view(&session).target.board;
    let place = |session: &mut Session, footprint: &str, at: Point, rotation: u16| {
        session
            .apply(
                SET_FOOTPRINT_TRANSFORM,
                &json!({"board":board,"footprint":footprint,"x_nm":at.x_nm,"y_nm":at.y_nm,"rotation":rotation,"expected_revision":session.revision()}),
            )
            .unwrap();
    };
    place(&mut session, &middle.footprint, Point { x_nm: middle.position.x_nm, y_nm: middle.position.y_nm + 4_000_000 }, 0);
    // Turn the right part so its other pad stands clear of the trunk, then set its routed pad
    // on the retained left pad.
    let center = view(&session).footprints().find(|f| f.id == right.footprint).unwrap().position;
    place(&mut session, &right.footprint, center, 90);
    let pad_at = |session: &Session, pad: crate::board::Pad| session.project().unwrap().board.pad_position(pad).unwrap();
    let (target, current) = (pad_at(&session, left.pad), pad_at(&session, right.pad));
    let shifted = Point { x_nm: center.x_nm + target.x_nm - current.x_nm, y_nm: center.y_nm + target.y_nm - current.y_nm };
    place(&mut session, &right.footprint, shifted, 90);
    assert_eq!(pad_at(&session, right.pad), pad_at(&session, left.pad));
    let tip = pad_at(&session, middle.pad);
    let junction = Point { x_nm: tip.x_nm, y_nm: left.position.y_nm };
    let front = copper_layers(&session)[0];
    route(&mut session, front, &[left.position, Point { x_nm: tip.x_nm + 2_000_000, y_nm: junction.y_nm }]).unwrap();
    let trunk = view(&session).tracks()[0].id;
    route(&mut session, front, &[tip, junction]).unwrap();
    let arm = view(&session).tracks().iter().find(|track| track.id != trunk).unwrap().id;
    let mut args = json!({"board":board,"from":address(middle.pad),"to":address(left.pad),"expected_revision":session.revision()});
    for dry_run in [true, false] {
        args["dry_run"] = json!(dry_run);
        let report = session.execute(UNROUTE_CONNECTION, &args).unwrap();
        assert_eq!(report["removed"], json!({"tracks":[arm],"vias":[]}));
        assert_eq!(report["unrouted"].as_array().unwrap().len(), 1);
    }
    assert_eq!(view(&session).tracks().iter().map(|track| track.id).collect::<Vec<_>>(), vec![trunk]);
}

/// Replace the Tee branch with one that drops from the branch pad to back copper through a
/// via at `anchor` and returns to the trunk through a via at the junction, then assign the
/// anchor its net explicitly. An anchor at the tip sits on the pad, with only back copper.
fn layered_branch(tee: &mut Tee, anchor: Point) {
    let Tee { session, tip, junction, arm, orphan, .. } = tee;
    let (tip, junction) = (*tip, *junction);
    let [front, back] = [copper_layers(session)[0], copper_layers(session)[1]];
    session.apply(DELETE_TRACKS, &json!({"tracks":[arm],"vias":[orphan],"expected_revision":session.revision()})).unwrap();
    let (layer, points, changes) = if anchor == tip {
        (back, json!([tip, junction]), json!([{"at":1,"layer":front}]))
    } else {
        (front, json!([tip, anchor, junction]), json!([{"at":1,"layer":back},{"at":2,"layer":front}]))
    };
    session
        .apply(
            ADD_TRACKS,
            &json!({"layer":layer,"width_nm":DEFAULT_WIDTH_NM,"points":points,"layer_changes":changes,"expected_revision":session.revision()}),
        )
        .unwrap();
    if anchor == tip {
        session.apply(ADD_VIA, &json!({"at":anchor,"expected_revision":session.revision()})).unwrap();
    }
    let id = view(session).vias().iter().find(|via| via.at == anchor).unwrap().id;
    let target = json!(view(session).net_class_target_for_copper(&id.to_string()).unwrap().unwrap());
    session.apply(SET_VIA_NET, &json!({"vias":[id],"target":target,"expected_revision":session.revision()})).unwrap();
    assert!(view(session).vias().iter().any(|via| via.id == id && via.net_assignment.is_some()));
}

/// An explicitly assigned via on the selected path is kept with the copper beyond it; only
/// the copper between it and the detached pad is cut, in preview and apply alike.
#[test]
fn assigned_via_on_selected_path_keeps_its_copper() {
    let mut tee = tee();
    let anchor = Point { x_nm: tee.tip.x_nm, y_nm: tee.tip.y_nm - 2_000_000 };
    layered_branch(&mut tee, anchor);
    let Tee { mut session, mut args, tip, .. } = tee;
    let cut = view(&session).tracks().iter().find(|track| track.start == tip || track.end == tip).unwrap().id;
    let kept: Vec<_> = view(&session).tracks().iter().filter(|track| track.id != cut).cloned().collect();
    let vias: Vec<_> = view(&session).vias().iter().map(|via| via.id).collect();
    assert_eq!(vias.len(), 3, "the anchor, the trunk via and the standalone via");
    args["expected_revision"] = json!(session.revision());
    let before = session.snapshot().unwrap();
    args["dry_run"] = json!(true);
    let preview = session.execute(UNROUTE_CONNECTION, &args).unwrap();
    assert_eq!(preview["removed"], json!({"tracks":[cut],"vias":[]}));
    assert_eq!(preview["unrouted"], json!([{"from":args["to"],"to":args["from"]}]));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_CONNECTION, &args).unwrap();
    assert_eq!(applied["removed"], preview["removed"]);
    assert_eq!(applied["unrouted"], preview["unrouted"]);
    assert_eq!(view(&session).tracks(), kept);
    assert_eq!(view(&session).vias().iter().map(|via| via.id).collect::<Vec<_>>(), vias);
}

/// When the assigned via itself joins the detached pad to its arm, no cut keeps it, so both
/// preview and apply refuse without an edit.
#[test]
fn assigned_via_at_detached_pad_refuses_preview_and_apply() {
    let mut tee = tee();
    let tip = tee.tip;
    layered_branch(&mut tee, tip);
    let Tee { mut session, mut args, .. } = tee;
    args["expected_revision"] = json!(session.revision());
    for dry_run in [true, false] {
        args["dry_run"] = json!(dry_run);
        refuses_without_edit(&mut session, &args, "assigned via");
    }
}

/// Detaching tracks cannot guarantee separation when the detached pad overlaps another.
#[test]
fn directly_overlapping_lands_are_not_reported_as_unrouted() {
    let Tee { mut session, mut args, tip, .. } = tee();
    let footprint = |end: &str| args[end]["footprint"].as_str().unwrap();
    let view = view(&session);
    let branch = view.footprints().find(|f| f.id == footprint("from")).unwrap();
    let retained = view.footprints().find(|f| f.id == footprint("to")).unwrap();
    let selected = retained.pads.iter().find(|p| p.number == args["to"]["pad"].as_str().unwrap()).unwrap().center;
    let x_nm = selected.x_nm - (tip.x_nm - branch.position.x_nm);
    let y_nm = selected.y_nm - (tip.y_nm - branch.position.y_nm);
    session
        .apply(
            SET_FOOTPRINT_TRANSFORM,
            &json!({"board":args["board"],"footprint":footprint("from"),
        "x_nm":x_nm,"y_nm":y_nm,"rotation":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    args["expected_revision"] = json!(session.revision());
    for dry_run in [true, false] {
        args["dry_run"] = json!(dry_run);
        refuses_without_edit(&mut session, &args, "overlaps another pad");
    }
}

/// Aside from the returned diagnostic, a refusal is observationally read-only.
fn refuses_without_edit(session: &mut Session, args: &Value, message: &str) {
    let before = session.inspect();
    let error = session.execute(UNROUTE_CONNECTION, args).unwrap_err().to_string();
    assert!(error.to_lowercase().contains(&message.to_lowercase()), "{error}");
    assert_eq!(session.inspect(), before);
}
