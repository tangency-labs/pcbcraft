use super::{
    super::{CANDIDATE_ITEMS, PLAN_ITEMS},
    *,
};
use crate::board::{
    arc::{ArcTrack, Direction, SET_ARCS},
    definition::PadShape,
    padstack::{CopperOverride, CopperSelector, LandGeometry, LayerFeature, OffsetLand, PadStack, SET_PAD_PROPERTIES},
    teardrop::{Length as TeardropLength, Parameters as TeardropParameters, Record as TeardropRecord},
    track::tests::{copper_layers, route, routed_fixture, view},
    via_nets::SET_VIA_NET,
};
use crate::{
    APPLY_UPDATE, ASSIGN_FOOTPRINT, CONNECT_PINS, INITIALIZE_BOARD_SETUP, INITIALIZE_UPDATE_BASELINE, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR,
    PLACE_SYMBOL, PREVIEW_UPDATE, SET_FOOTPRINT_TRANSFORM, SessionScope, nets::NetAddress, persistence::encode_documents, schematic::GRID_NM,
};
use std::{cell::Cell, sync::Arc};

/// Import a board without a schematic: selected part R1 has a front pad at the origin, and R2 has
/// a pad on the same net at (10, 0) mm on layer `back`. `routing` is KiCad copper, whose vias get
/// a board-local net. `automatic_vias` lists x positions in nm on y = 0 for native vias without a
/// net. Returns the session, dry-run arguments for R1, and R2's footprint ID.
fn standalone_arm(back: &str, routing: &str, automatic_vias: &[i64]) -> (Session, Value, String) {
    let source = format!(
        r#"(kicad_pcb (version 20260206)
        (net 1 "joined")
        (footprint "Original:Test" (layer "F.Cu") (at 0 0) (property "Reference" "R1")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (footprint "Original:Test" (layer "{back}") (at 10 0) (property "Reference" "R2")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "{back}") (net "joined")))
        {routing})"#
    );
    let project = crate::kicad_import::board::import_standalone("Standalone", &source, &mut |_| None).unwrap().project;
    let mut session = Session::default();
    session.open_snapshot(project);
    // KiCad requires every connected item to agree on its net; add automatic vias natively.
    for &x_nm in automatic_vias {
        let at = Point { x_nm, y_nm: 0 };
        let board = view(&session).target.board;
        let add = json!({"board":board,"at":at,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":session.revision()});
        session.apply(ADD_VIA, &add).unwrap();
    }
    let board = view(&session);
    let id = |reference: &str| board.footprints().find(|part| part.reference == reference).unwrap().id;
    let args = json!({"board":board.target.board,"footprint":id("R1"),"expected_revision":session.revision(),"dry_run":true});
    let other = id("R2");
    (session, args, other)
}

/// A via with a board-local net anchors itself and the track beyond it, so only the pad-side track
/// goes. With an automatic via at the same place, both tracks and the via are removed. Preview
/// matches apply, and Undo restores the board.
#[test]
fn unroute_part_keeps_board_local_via_and_far_track_but_removes_automatic_via() {
    for assigned in [true, false] {
        let imported_via = if assigned { r#"(via (at 5 0) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))"# } else { "" };
        let routing = format!(
            r#"(segment (start 0 0) (end 5 0) (width 0.25) (layer "F.Cu") (net 1))
            {imported_via}
            (segment (start 5 0) (end 10 0) (width 0.25) (layer "B.Cu") (net 1))"#
        );
        let (mut session, mut args, _) = standalone_arm("B.Cu", &routing, if assigned { &[] } else { &[5_000_000] });
        let board = view(&session);
        let via = &board.vias()[0];
        assert!(via.net_assignment.is_none());
        let via = via.id;
        let near = board.tracks().iter().find(|track| track.start.x_nm == 0).unwrap().id;
        let far = board.tracks().iter().find(|track| track.id != near).unwrap().id;
        let member = board.project().board.local_nets.copper(near).unwrap();
        assert_eq!(board.project().board.local_nets.copper(via), assigned.then_some(member));
        let before = encode_documents(session.snapshot().unwrap()).unwrap();
        let preview = session.execute(UNROUTE_PART, &args).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
        if assigned {
            assert_eq!(preview["removed_by_net"], json!([{"net":member,"name":"joined","tracks":[near],"vias":[]}]));
            assert_eq!(preview["kept_by_net"], json!([{"net":member,"name":"joined","tracks":[far],"vias":[via]}]));
        } else {
            let mut tracks = [near, far];
            tracks.sort_unstable();
            assert_eq!(preview["removed_by_net"], json!([{"net":member,"name":"joined","tracks":tracks,"vias":[via]}]));
            assert_eq!(preview["kept_by_net"], json!([]));
        }
        args["dry_run"] = json!(false);
        let applied = session.execute(UNROUTE_PART, &args).unwrap();
        assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
        assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
        let board = view(&session);
        assert_eq!(board.project().board.local_nets.copper(via), assigned.then_some(member));
        assert_eq!(board.tracks().iter().any(|track| track.id == far), assigned);
        assert_eq!(board.vias().iter().any(|item| item.id == via), assigned);
        session.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    }
}

/// The escaped local name appears in all three groups. Even a preview exactly one byte
/// smaller than the apply report must refuse if the apply report would not fit.
#[test]
fn unroute_part_checks_escaped_report_size_before_publishing() {
    use crate::board::local_nets::{LocalNets, Row};
    let source = r#"(kicad_pcb (version 20260206)
        (net 1 "joined")
        (footprint "Original:Test" (layer "F.Cu") (at 0 0) (property "Reference" "R1")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined"))
            (pad "2" smd circle (at 10 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (segment (start 0 0) (end 3 0) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start 10 0) (end 13 0) (width 0.25) (layer "F.Cu") (net 1)))"#;
    let mut project = crate::kicad_import::board::import_standalone("Standalone", source, &mut |_| None).unwrap().project;
    let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
    let name = "\\".repeat(4096);
    let mut rows = board.local_nets.rows().to_vec();
    for row in &mut rows {
        if let Row::Net { name: local, .. } = row {
            local.clone_from(&name);
        }
    }
    board.local_nets = Arc::new(LocalNets::from_rows(rows, board).unwrap());
    let mut session = Session::default();
    session.open_snapshot(project);
    let board = view(&session);
    let locked = board.tracks()[0].id;
    let footprint = board.footprints().next().unwrap().id;
    let board = board.target.board;
    let lock = json!({"board":board,"tracks":[locked],"locked":true,"expected_revision":session.revision()});
    session.apply(SET_COPPER_LOCKED, &lock).unwrap();
    let snapshot = session.snapshot().unwrap();
    let revision = session.revision();
    let history = (session.undo.len(), session.redo.len());
    let mut args = json!({"board":board,"footprint":footprint,"expected_revision":revision,"dry_run":true});
    let mut expected = session.execute(UNROUTE_PART, &args).unwrap();
    for key in ["removed_by_net", "kept_by_net", "lock_blocked"] {
        assert_eq!(expected[key][0]["name"], name);
    }
    expected.as_object_mut().unwrap().remove("revision");
    expected["dry_run"] = json!(false);
    let size = serde_json::to_vec(&expected).unwrap().len();
    let run = |session: &mut Session, args: &Value, budget| {
        REPORT_BUDGET.set(Some(budget));
        let result = session.execute(UNROUTE_PART, args);
        REPORT_BUDGET.set(None);
        result
    };
    for dry_run in [true, false] {
        args["dry_run"] = json!(dry_run);
        let error = run(&mut session, &args, size - 1).unwrap_err();
        assert_eq!(error.code(), crate::error_codes::ErrorCode::CapExceeded);
        assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
        assert_eq!(session.revision(), revision);
        assert_eq!((session.undo.len(), session.redo.len()), history);
    }
    for dry_run in [true, false] {
        args["dry_run"] = json!(dry_run);
        let report = run(&mut session, &args, size).unwrap();
        expected["dry_run"] = json!(dry_run);
        expected["revision"] = json!(revision + u64::from(!dry_run));
        assert_eq!(report, expected);
        assert_eq!(session.undo.len(), history.0 + usize::from(!dry_run));
    }
    assert_eq!(view(&session).tracks().len(), 1);
    assert_eq!(view(&session).tracks()[0].id, locked);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), encode_documents(snapshot).unwrap());
}

/// A via on the retained pad survives even when unlocked. Locked off-center it blocks the arm and is
/// named; locked at the pad center it is harmless, and only the arm's own track lock is named.
#[test]
fn unroute_part_reports_lock_even_when_unlocked_via_survives_on_retained_pad() {
    check_rescued_via(9_200_000, false);
    // At the pad center the lock is harmless: only the track lock prevents detachment.
    check_rescued_via(10_000_000, true);
}

/// Three two-segment arms leave the selected pad, with one, two or three outer segments locked. One
/// lock does not hold the pad. Two or three do, and every one of them must be reported even though
/// any pair would be enough.
#[test]
fn unroute_part_reports_redundant_pairs_of_locked_star_arms() {
    // The selected pad is at the origin; the other same-net pad at (10, 0) is isolated.
    let routing = r#"
        (segment (start 0 0) (end -5 0) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start -5 0) (end -10 0) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start 0 0) (end 0 -5) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start 0 -5) (end 0 -10) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start 0 0) (end 0 5) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start 0 5) (end 0 10) (width 0.25) (layer "F.Cu") (net 1))"#;
    for count in 1..=3 {
        let (mut session, mut args, _) = standalone_arm("F.Cu", routing, &[]);
        let board = view(&session);
        let mut locks: Vec<_> = board.tracks().iter().filter(|t| t.start.x_nm != 0 || t.start.y_nm != 0).map(|t| t.id).collect();
        assert_eq!(locks.len(), 3);
        locks.truncate(count);
        locks.sort_unstable();
        let net = board.project().board.local_nets.copper(locks[0]).unwrap();
        let lock = json!({"board":args["board"],"tracks":locks,"locked":true,"expected_revision":session.revision()});
        session.apply(SET_COPPER_LOCKED, &lock).unwrap();
        args["expected_revision"] = json!(session.revision());
        for dry_run in [true, false] {
            args["dry_run"] = json!(dry_run);
            let report = session.execute(UNROUTE_PART, &args).unwrap();
            if count == 1 {
                assert_eq!(report["lock_blocked"], json!([]));
                assert_eq!(report["kept_by_net"][0]["tracks"], json!(locks));
                assert_eq!(report["removed_by_net"][0]["tracks"].as_array().unwrap().len(), 5);
            } else {
                assert_eq!(
                    report["lock_blocked"],
                    json!([{"net":net,"name":"joined","pads":["1"],"locked_tracks":locks,"locked_vias":[],"connected_pads":[]}])
                );
            }
        }
    }
}

/// Cover every combination of two outer track locks and a lock on a via at the selected pad. The via
/// blocks alone, while the tracks block only as a pair. The report must name each cause that applies
/// and leave out a single harmless track lock.
#[test]
fn unroute_part_reports_independent_via_and_joint_outer_locks() {
    let routing = r#"
        (segment (start 0 0) (end 0 -5) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start 0 -5) (end 0 -10) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start 0 0) (end 0 5) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start 0 5) (end 0 10) (width 0.25) (layer "F.Cu") (net 1))"#;
    for mask in 0..8 {
        let (mut session, mut args, _) = standalone_arm("F.Cu", routing, &[0]);
        let board = view(&session);
        let outer = |y| board.tracks().iter().find(|t| t.start.y_nm == y).unwrap().id;
        let mut tracks = Vec::new();
        if mask & 1 != 0 {
            tracks.push(outer(-5_000_000));
        }
        if mask & 2 != 0 {
            tracks.push(outer(5_000_000));
        }
        tracks.sort_unstable();
        let vias: Vec<_> = (mask & 4 != 0).then_some(board.vias()[0].id).into_iter().collect();
        let net = board.project().board.local_nets.copper(outer(5_000_000)).unwrap();
        if mask != 0 {
            let mut lock = json!({"board":args["board"],"locked":true,"expected_revision":session.revision()});
            if !tracks.is_empty() {
                lock["tracks"] = json!(tracks);
            }
            if !vias.is_empty() {
                lock["vias"] = json!(vias);
            }
            session.apply(SET_COPPER_LOCKED, &lock).unwrap();
        }
        args["expected_revision"] = json!(session.revision());
        if tracks.len() < 2 {
            tracks.clear();
        }
        for dry_run in [true, false] {
            args["dry_run"] = json!(dry_run);
            let report = session.execute(UNROUTE_PART, &args).unwrap();
            if tracks.is_empty() && vias.is_empty() {
                assert_eq!(report["lock_blocked"], json!([]));
                assert_eq!(report["removed_by_net"][0]["vias"].as_array().unwrap().len(), 1);
            } else {
                assert_eq!(
                    report["lock_blocked"],
                    json!([{"net":net,"name":"joined","pads":["1"],"locked_tracks":tracks,"locked_vias":vias,"connected_pads":[]}])
                );
            }
        }
    }
}

/// On a chain of 1,024 locked tracks only the one at the selected pad is a blocker. Finding it takes
/// at most three path reservations, with at most one reservation check per step.
#[test]
fn unroute_part_locked_end_chain_needs_only_one_residual_probe() {
    use std::fmt::Write;
    let mut routing = String::new();
    let mut start = 0;
    for i in 0..1024 {
        let end = 1000 + 150 * i;
        let (a, b) = (f64::from(start) / 1000.0, f64::from(end) / 1000.0);
        writeln!(routing, r#"(segment (start 0 {a}) (end 0 {b}) (width 0.05) (layer "F.Cu") (net 1))"#).unwrap();
        start = end;
    }
    let (mut session, mut args, _) = standalone_arm("F.Cu", &routing, &[]);
    let board = view(&session);
    let first = board.tracks().iter().find(|t| t.start.y_nm == 0).unwrap().id;
    let tracks: Vec<_> = board.tracks().iter().map(|t| t.id).collect();
    assert_eq!(tracks.len(), 1024);
    let lock = json!({"board":args["board"],"tracks":tracks,"locked":true,"expected_revision":session.revision()});
    session.apply(SET_COPPER_LOCKED, &lock).unwrap();
    args["expected_revision"] = json!(session.revision());
    RESERVE_CALLS.with(|count| count.set(0));
    let mut job = session.prepare_copper_edit(UNROUTE_PART, &args).unwrap();
    loop {
        let before = RESERVE_CHECKS.with(Cell::get);
        let done = job.step(1);
        assert!(RESERVE_CHECKS.with(Cell::get) - before <= 1);
        assert!(RESERVE_CALLS.with(Cell::get) <= 3);
        if done {
            break;
        }
    }
    let (_, report) = session.commit_copper_edit_with_report(job.take_result().unwrap().unwrap()).unwrap();
    assert_eq!(report.unwrap()["lock_blocked"][0]["locked_tracks"], json!([first]));
}

/// A locked stub beyond the removed track, and a selected pad that stays on the trunk, are not
/// reported as blocked. Adding a third pad with a locked arm reports only that pad and that lock.
#[test]
fn unroute_part_excludes_harmless_far_lock_and_unchanged_trunk_pad() {
    for blocked in [false, true] {
        // Pad 1 stays on the trunk. Pad 2 detaches at the end of the locked stub.
        // Optional pad 3 shares the retained junction but has a genuinely locked arm.
        let extra_pad = if blocked { r#"(pad "3" smd circle (at 20 10) (size 1.2 1.2) (layers "F.Cu") (net "joined"))"# } else { "" };
        let extra_arm = if blocked { r#"(segment (start 20 0.4) (end 20 10) (width 0.25) (layer "F.Cu") (net 1))"# } else { "" };
        let source = format!(
            r#"(kicad_pcb (version 20260206)
            (net 1 "joined")
            (footprint "Original:Selected" (layer "F.Cu") (at 0 0) (property "Reference" "U1")
                (pad "1" smd circle (at 10 0) (size 1.2 1.2) (layers "F.Cu") (net "joined"))
                (pad "2" smd circle (at 30 0) (size 1.2 1.2) (layers "F.Cu") (net "joined"))
                {extra_pad})
            (footprint "Original:Test" (layer "F.Cu") (at 0 0) (property "Reference" "R1")
                (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
            (footprint "Original:Test" (layer "F.Cu") (at 20 0) (property "Reference" "R2")
                (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
            (segment (start 0 0) (end 19.6 0) (width 0.25) (layer "F.Cu") (net 1))
            (segment (start 20.4 0) (end 25 0) (width 0.25) (layer "F.Cu") (net 1))
            (segment (start 25 0) (end 30 0) (width 0.25) (layer "F.Cu") (net 1))
            {extra_arm})"#
        );
        let project = crate::kicad_import::board::import_standalone("Standalone", &source, &mut |_| None).unwrap().project;
        let mut session = Session::default();
        session.open_snapshot(project);
        let board = view(&session);
        let id = |reference: &str| board.footprints().find(|part| part.reference == reference).unwrap().id;
        let footprint = id("U1");
        let mut connected = [id("U1"), id("R1"), id("R2")];
        connected.sort_unstable();
        let connected = connected.map(|id| json!({"footprint":id,"pad":"1"}));
        let track = |x| board.tracks().iter().find(|track| track.start.x_nm == x).unwrap().id;
        let mut locks = vec![track(20_400_000)];
        let blocking = blocked.then(|| track(20_000_000));
        locks.extend(blocking);
        let mut kept = locks.clone();
        kept.push(track(0));
        kept.sort_unstable();
        let removed = track(25_000_000);
        let net = board.project().board.local_nets.copper(removed).unwrap();
        let board = board.target.board;
        let lock = json!({"board":board,"tracks":locks,"locked":true,"expected_revision":session.revision()});
        session.apply(SET_COPPER_LOCKED, &lock).unwrap();
        for dry_run in [true, false] {
            let args = json!({"board":board,"footprint":footprint,"dry_run":dry_run,"expected_revision":session.revision()});
            let report = session.execute(UNROUTE_PART, &args).unwrap();
            assert_eq!(report["removed_by_net"], json!([{"net":net,"name":"joined","tracks":[removed],"vias":[]}]));
            assert_eq!(report["kept_by_net"], json!([{"net":net,"name":"joined","tracks":kept,"vias":[]}]));
            if let Some(arm) = blocking {
                let groups = report["lock_blocked"].as_array().unwrap();
                assert_eq!(groups.len(), 1);
                assert_eq!(groups[0]["pads"], json!(["3"]));
                assert_eq!(groups[0]["connected_pads"], json!(connected));
                assert_eq!(groups[0]["locked_tracks"], json!([arm]));
                assert_eq!(groups[0]["locked_vias"], json!([]));
            } else {
                assert_eq!(report["lock_blocked"], json!([]));
            }
        }
    }
}

/// Route one arm from R1 to R2 with an automatic via at `x_nm`, on R2's pad. Unlocked, the arm goes
/// and the via stays. Then lock the via, and the arm too when `lock_track` is set: preview and apply
/// must change nothing and name the track lock if there is one, otherwise the via lock.
fn check_rescued_via(x_nm: i64, lock_track: bool) {
    let routing = r#"(segment (start 0 0) (end 10 0) (width 0.25) (layer "F.Cu") (net 1))"#;
    let (mut session, mut args, other) = standalone_arm("F.Cu", routing, &[x_nm]);
    let track = view(&session).tracks()[0].id;
    let via = view(&session).vias()[0].id;
    let vias = [via];
    let tracks: Vec<_> = lock_track.then_some(track).into_iter().collect();
    let blocking_vias: Vec<_> = (!lock_track).then_some(via).into_iter().collect();
    let unlocked = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(unlocked["removed_by_net"][0]["tracks"], json!([track]));
    assert_eq!(unlocked["kept_by_net"][0]["vias"], json!(vias));
    let mut lock = json!({"board":args["board"],"vias":vias,"locked":true,"expected_revision":session.revision()});
    if lock_track {
        lock["tracks"] = json!(tracks);
    }
    session.apply(SET_COPPER_LOCKED, &lock).unwrap();
    args["expected_revision"] = json!(session.revision());
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    for dry_run in [true, false] {
        args["dry_run"] = json!(dry_run);
        let report = session.execute(UNROUTE_PART, &args).unwrap();
        assert_eq!(report["removed_by_net"], json!([]));
        assert_eq!(report["kept_by_net"][0]["tracks"], json!([track]));
        assert_eq!(report["kept_by_net"][0]["vias"], json!(vias));
        assert_eq!(
            report["lock_blocked"],
            json!([{
                "net":unlocked["removed_by_net"][0]["net"], "name":"joined", "pads":["1"],
                "locked_tracks":tracks, "locked_vias":blocking_vias, "connected_pads":[{"footprint":other,"pad":"1"}]
            }])
        );
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    }
}

struct TwoNets {
    session: Session,
    args: Value,
    tee_net: usize,
    second_net: usize,
    middle_pad: String,
    tee_other_pads: Vec<Value>,
    trunk: Uuid,
    arm: Uuid,
    branch_via: Uuid,
    junction_via: Uuid,
    isolated_via: Uuid,
    second: Vec<Uuid>,
}

/// Use the accepted netlist and ordinary commands to give the selected footprint one
/// pad on a T and one on a separate point-to-point route. The T joins inside one segment.
fn two_nets() -> TwoNets {
    let mut session = routed_fixture();
    let board = view(&session).target.board;
    let ratsnest = view(&session).ratsnest().unwrap();
    let tee_net = ratsnest
        .lines
        .iter()
        .find(|line| {
            view(&session)
                .footprint(&line.from.footprint)
                .unwrap()
                .pads
                .iter()
                .any(|pad| pad.center == line.from.position && pad.net.as_deref() == Some("ACCEPTED"))
        })
        .unwrap()
        .net;
    let tee: Vec<_> = ratsnest.lines.iter().filter(|line| line.net == tee_net).collect();
    let second_line = ratsnest.lines.iter().find(|line| line.net != tee_net).unwrap();
    let (left, middle, right) = (&tee[0].from, &tee[0].to, &tee[1].to);
    let second_end = if second_line.from.footprint == middle.footprint { &second_line.to } else { &second_line.from };
    let second_start = if second_line.from.footprint == middle.footprint { &second_line.from } else { &second_line.to };
    assert_eq!(second_start.footprint, middle.footprint);

    for (footprint, rise, rotation) in [(&middle.footprint, 4_000_000, 0), (&right.footprint, 0, 180)] {
        let center = view(&session).footprint(footprint).unwrap().position;
        session
            .apply(
                SET_FOOTPRINT_TRANSFORM,
                &json!({"board":board,"footprint":footprint,"rotation":rotation,
            "x_nm":center.x_nm,"y_nm":center.y_nm + rise,"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    let place = |pad| session.project().unwrap().board.pad_position(pad).unwrap();
    let (tip, right_end, other_start, other_end) = (place(middle.pad), place(right.pad), place(second_start.pad), place(second_end.pad));
    let junction = Point { x_nm: tip.x_nm, y_nm: left.position.y_nm };
    let front = copper_layers(&session)[0];
    route(&mut session, front, &[left.position, right_end]).unwrap();
    let trunk = view(&session).tracks()[0].id;
    route(&mut session, front, &[tip, junction]).unwrap();
    let arm = view(&session).tracks().iter().find(|track| track.id != trunk).unwrap().id;
    let branch = Point { x_nm: tip.x_nm, y_nm: tip.y_nm - 2_000_000 };
    let isolated = Point { x_nm: tip.x_nm, y_nm: tip.y_nm + 10_000_000 };
    session.apply(ADD_VIA, &json!({"board":board,"at":branch,"expected_revision":session.revision()})).unwrap();
    let branch_via = view(&session).vias()[0].id;
    session.apply(ADD_VIA, &json!({"board":board,"at":junction,"expected_revision":session.revision()})).unwrap();
    let junction_via = view(&session).vias().iter().find(|via| via.at == junction).unwrap().id;
    session.apply(ADD_VIA, &json!({"board":board,"at":isolated,"expected_revision":session.revision()})).unwrap();
    let isolated_via = view(&session).vias().iter().find(|via| via.at == isolated).unwrap().id;

    let y_nm = other_start.y_nm.max(other_end.y_nm) + 3_000_000;
    route(&mut session, front, &[other_start, Point { y_nm, ..other_start }, Point { y_nm, ..other_end }, other_end]).unwrap();
    let second = view(&session).tracks().iter().filter(|t| t.id != trunk && t.id != arm).map(|t| t.id).collect();
    assert!(view(&session).ratsnest().unwrap().lines.is_empty());
    let mut tee_other_pads = vec![
        json!({"footprint": left.footprint, "pad": left.pad.number.as_str()}),
        json!({"footprint": right.footprint, "pad": right.pad.number.as_str()}),
    ];
    tee_other_pads.sort_by(|a, b| (a["footprint"].as_str(), a["pad"].as_str()).cmp(&(b["footprint"].as_str(), b["pad"].as_str())));
    let middle_pad = middle.pad.number.as_str().to_owned();
    let args = json!({"board":board,"footprint":middle.footprint,"expected_revision":session.revision()});
    TwoNets {
        session,
        args,
        tee_net,
        second_net: second_line.net,
        middle_pad,
        tee_other_pads,
        trunk,
        arm,
        branch_via,
        junction_via,
        isolated_via,
        second,
    }
}

/// The prepared edit reports the requested `dry_run` through its accessor, as the report does,
/// without a loop-removal report. Only the apply can publish.
#[test]
fn prepared_unroute_part_dry_run_flag_matches_request() {
    let TwoNets { mut session, mut args, .. } = two_nets();
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    for dry_run in [Some(true), Some(false), None] {
        if let Some(flag) = dry_run {
            args["dry_run"] = json!(flag);
        } else {
            args.as_object_mut().unwrap().remove("dry_run");
        }
        let mut job = session.prepare_copper_edit(UNROUTE_PART, &args).unwrap();
        while !job.step(128) {}
        let prepared = job.take_result().unwrap().unwrap();
        let preview = dry_run == Some(true);
        assert_eq!(prepared.dry_run(), preview, "dry_run={dry_run:?}");
        assert_eq!(prepared.is_effectful(), !preview, "dry_run={dry_run:?}");
        assert!(prepared.loop_removal().is_none());
        if preview {
            let (unchanged, report) = session.commit_copper_edit_with_report(prepared).unwrap();
            assert_eq!(unchanged, revision);
            assert_eq!(report.unwrap()["dry_run"], json!(true));
            assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        }
    }
}

/// Preview and apply remove the selected pad arms on both nets, preserve the trunk, and one
/// Undo restores the exact original board including the removed automatic via.
#[test]
fn unroute_part_removes_two_nets_in_one_undo() {
    let TwoNets { mut session, mut args, tee_net, second_net, trunk, arm, branch_via, junction_via, isolated_via, second, .. } = two_nets();
    let revision = session.revision();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    args["dry_run"] = json!(true);
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(preview["revision"], revision);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    let groups = preview["removed_by_net"].as_array().unwrap();
    assert_eq!(groups.len(), 2);
    let group = |net| groups.iter().find(|group| group["net"] == json!(net)).unwrap();
    assert_eq!(group(tee_net), &json!({"net":tee_net,"name":"ACCEPTED","tracks":[arm],"vias":[branch_via]}));
    assert_eq!(group(second_net)["tracks"], json!(second));
    assert_eq!(group(second_net)["vias"], json!([]));
    assert_eq!(preview["kept_by_net"], json!([{"net":tee_net,"name":"ACCEPTED","tracks":[trunk],"vias":[junction_via]}]));
    assert_eq!(preview["lock_blocked"], json!([]));

    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
    assert_eq!(applied["lock_blocked"], preview["lock_blocked"]);
    assert_eq!(session.revision(), revision + 1);
    assert_eq!(view(&session).tracks().iter().map(|t| t.id).collect::<Vec<_>>(), [trunk]);
    assert_eq!(view(&session).vias().iter().map(|via| via.id).collect::<BTreeSet<_>>(), BTreeSet::from([junction_via, isolated_via]));
    let airwires = view(&session).ratsnest().unwrap().lines;
    assert_eq!(airwires.len(), 2);
    assert!(airwires.iter().all(|line| json!(line.from.footprint) == args["footprint"] || json!(line.to.footprint) == args["footprint"]));
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

#[derive(Clone, Copy)]
enum Junction {
    Pad,
    Bend,
    Via,
}

/// The retained path has multiple vertices at the landing, but the selected arm has
/// only one attachment. Preview and apply must report only the arm, not the junction.
fn removes_arm_at_junction(junction: Junction) {
    let TwoNets { mut session, mut args, tee_net, trunk, arm, branch_via, junction_via, second, .. } = two_nets();
    let layer = copper_layers(&session);
    let trunk_track = view(&session).tracks().iter().find(|t| t.id == trunk).unwrap().clone();
    let arm_track = view(&session).tracks().iter().find(|t| t.id == arm).unwrap().clone();
    let (a, b) = (trunk_track.start, trunk_track.end);
    let tip = if arm_track.start.y_nm > arm_track.end.y_nm { arm_track.start } else { arm_track.end };
    let mut delete = second;
    delete.extend([trunk, arm]);
    session
        .apply(DELETE_TRACKS, &json!({"board":args["board"],"tracks":delete,"vias":[branch_via,junction_via],"expected_revision":session.revision()}))
        .unwrap();

    let site = match junction {
        Junction::Pad => {
            route(&mut session, layer[0], &[a, b]).unwrap();
            a
        }
        Junction::Bend | Junction::Via => {
            let site = Point { x_nm: tip.x_nm, y_nm: a.y_nm - 1_000_000 };
            if matches!(junction, Junction::Via) {
                session.apply(ADD_VIA, &json!({"board":args["board"],"at":site,"expected_revision":session.revision()})).unwrap();
                let via = view(&session).vias().iter().find(|via| via.at == site).unwrap().id;
                session
                    .apply(SET_COPPER_LOCKED, &json!({"board":args["board"],"vias":[via],"locked":true,"expected_revision":session.revision()}))
                    .unwrap();
            }
            route(&mut session, layer[0], &[a, site]).unwrap();
            route(&mut session, layer[0], &[site, b]).unwrap();
            site
        }
    };
    let retained_tracks = view(&session).tracks().to_vec();
    let retained_vias = view(&session).vias().to_vec();
    if matches!(junction, Junction::Pad) {
        let y_nm = tip.y_nm + 3_000_000;
        route(&mut session, layer[0], &[tip, Point { y_nm, ..tip }, Point { y_nm, ..site }, site]).unwrap();
    } else {
        route(&mut session, layer[0], &[tip, site]).unwrap();
    }
    let removed: Vec<_> = view(&session).tracks().iter().filter(|track| !retained_tracks.contains(track)).map(|track| track.id).collect();
    assert!(!removed.is_empty());
    assert!(view(&session).ratsnest().unwrap().lines.iter().all(|line| line.net != tee_net));
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    args["expected_revision"] = json!(session.revision());
    args["dry_run"] = json!(true);
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    let mut kept_tracks: Vec<_> = retained_tracks.iter().map(|t| t.id).collect();
    kept_tracks.sort_unstable();
    let mut kept_vias: Vec<_> = retained_vias.iter().filter(|v| v.at == site).map(|v| v.id).collect();
    kept_vias.sort_unstable();
    assert_eq!(preview["removed_by_net"], json!([{"net":tee_net,"name":"ACCEPTED","tracks":removed,"vias":[]}]));
    assert_eq!(preview["kept_by_net"], json!([{"net":tee_net,"name":"ACCEPTED","tracks":kept_tracks,"vias":kept_vias}]));
    assert_eq!(preview["lock_blocked"], json!([]));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
    assert_eq!(applied["lock_blocked"], preview["lock_blocked"]);
    assert_eq!(view(&session).tracks(), retained_tracks);
    assert_eq!(view(&session).vias(), retained_vias);
    assert_eq!(view(&session).ratsnest().unwrap().lines.iter().filter(|line| line.net == tee_net).count(), 1);
}

#[test]
fn unroute_part_removes_daisy_chain_arm_at_retained_pad() {
    removes_arm_at_junction(Junction::Pad);
}

#[test]
fn unroute_part_removes_arm_at_retained_track_vertex() {
    removes_arm_at_junction(Junction::Bend);
}

#[test]
fn unroute_part_removes_arm_at_retained_via_junction() {
    removes_arm_at_junction(Junction::Via);
}

/// The selected pad itself is the junction between two other parts.
#[test]
fn unroute_part_keeps_both_sides_of_a_selected_daisy_chain_pad() {
    let TwoNets { mut session, mut args, tee_net, trunk, arm, branch_via, junction_via, second, .. } = two_nets();
    let track = view(&session).tracks().iter().find(|t| t.id == trunk).unwrap().clone();
    let spur = view(&session).tracks().iter().find(|t| t.id == arm).unwrap().clone();
    let tip = if spur.start.y_nm > spur.end.y_nm { spur.start } else { spur.end };
    session
        .apply(
            DELETE_TRACKS,
            &json!({"board":args["board"],"tracks":[trunk,arm],"vias":[branch_via,junction_via],"expected_revision":session.revision()}),
        )
        .unwrap();
    for end in [track.start, track.end] {
        let bend = Point { x_nm: tip.x_nm + (end.x_nm - tip.x_nm).signum() * 1_000_000, y_nm: end.y_nm };
        route(&mut session, track.layer, &[end, bend, tip]).unwrap();
    }
    let retained: Vec<_> = view(&session).tracks().iter().filter(|t| !second.contains(&t.id)).cloned().collect();
    assert_eq!(retained.len(), 4);
    args["expected_revision"] = json!(session.revision());
    args["dry_run"] = json!(true);
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    let mut ids: Vec<_> = retained.iter().map(|track| track.id).collect();
    ids.sort_unstable();
    assert_eq!(preview["kept_by_net"], json!([{"net":tee_net,"name":"ACCEPTED","tracks":ids,"vias":[]}]));
    assert_eq!(preview["removed_by_net"].as_array().unwrap().len(), 1);
    assert_eq!(preview["removed_by_net"][0]["tracks"], json!(second));
    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
    assert_eq!(view(&session).tracks(), retained);
    assert!(view(&session).ratsnest().unwrap().lines.iter().all(|line| line.net != tee_net));
}

/// A parallel route is retained even though the short trunk suffices for the ratsnest.
/// The ambiguous component also keeps its spur; the separate net still unroutes.
#[test]
fn unroute_part_keeps_an_alternate_retained_route_with_a_spur() {
    let TwoNets { mut session, mut args, tee_net, second, trunk, .. } = two_nets();
    let track = view(&session).tracks().iter().find(|t| t.id == trunk).unwrap().clone();
    let (a, b) = (track.start, track.end);
    let y_nm = a.y_nm + 2_000_000;
    route(&mut session, track.layer, &[a, Point { y_nm, ..a }, Point { y_nm, ..b }, b]).unwrap();
    let retained: Vec<_> = view(&session).tracks().iter().filter(|t| !second.contains(&t.id)).cloned().collect();
    let vias = view(&session).vias().to_vec();
    args["expected_revision"] = json!(session.revision());
    let report = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(report["removed_by_net"].as_array().unwrap().len(), 1);
    assert_eq!(report["removed_by_net"][0]["tracks"], json!(second));
    assert_eq!(view(&session).tracks(), retained);
    assert_eq!(view(&session).vias(), vias);
    assert!(view(&session).ratsnest().unwrap().lines.iter().all(|line| line.net != tee_net));
}

/// Two through vias enter the same retained front segment at distinct sites. An overlapping
/// front jumper cannot turn the redundant back path into a removable one-junction branch.
#[test]
fn unroute_part_keeps_layered_detour_between_two_sites_on_one_trunk() {
    let TwoNets { mut session, mut args, trunk, arm, branch_via, junction_via, second, .. } = two_nets();
    let board = args["board"].clone();
    let retained_trunk = view(&session).tracks().iter().find(|t| t.id == trunk).unwrap().clone();
    let tip = view(&session).tracks().iter().find(|t| t.id == arm).unwrap().start;
    session
        .apply(DELETE_TRACKS, &json!({"board":board,"tracks":[arm],"vias":[branch_via,junction_via],"expected_revision":session.revision()}))
        .unwrap();
    let layers = copper_layers(&session);
    let y_nm = retained_trunk.start.y_nm;
    let left = Point { x_nm: retained_trunk.start.x_nm.min(retained_trunk.end.x_nm) + 2_000_000, y_nm };
    let right = Point { x_nm: retained_trunk.start.x_nm.max(retained_trunk.end.x_nm) - 2_000_000, y_nm };
    let offset = y_nm + 2_000_000;
    let spur = Point { y_nm: offset, ..tip };
    assert!(left.x_nm < spur.x_nm && spur.x_nm < right.x_nm);
    for at in [left, right, spur] {
        session.apply(ADD_VIA, &json!({"board":board,"at":at,"expected_revision":session.revision()})).unwrap();
    }
    route(&mut session, layers[0], &[left, right]).unwrap();
    route(&mut session, layers[0], &[tip, spur]).unwrap();
    route(&mut session, layers[1], &[left, Point { y_nm: offset, ..left }, Point { y_nm: offset, ..right }, right]).unwrap();
    let retained: Vec<_> = view(&session).tracks().iter().filter(|t| !second.contains(&t.id)).cloned().collect();
    let vias = view(&session).vias().to_vec();
    args["expected_revision"] = json!(session.revision());
    args["dry_run"] = json!(true);
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(preview["removed_by_net"].as_array().unwrap().len(), 1);
    assert_eq!(preview["removed_by_net"][0]["tracks"], json!(second));
    assert_eq!(preview["removed_by_net"][0]["vias"], json!([]));
    args["dry_run"] = json!(false);
    let apply = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(apply["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(view(&session).tracks(), retained);
    assert_eq!(view(&session).vias(), vias);
}

/// Place and assign a bundled six-pin header through the same commands as a user.
fn header(session: &mut Session, index: i64, x_nm: i64, y_nm: i64) -> (String, String) {
    let definition = session.libraries().latest_symbol("basic-components", "header-6").unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    let revision = definition.revision();
    session
        .apply(
            PLACE_SYMBOL,
            &json!({"library":"basic-components","definition":"header-6","definition_revision":revision,
        "definition_digest":digest,"x_nm":(index % 8) * 24 * GRID_NM,"y_nm":(index / 8) * 24 * GRID_NM,"expected_revision":session.revision()}),
        )
        .unwrap();
    let symbol = session.project().unwrap().symbols().last().unwrap();
    let (symbol, component) = (symbol.id(), format!("component-{}", symbol.component));
    session
        .apply(
            ASSIGN_FOOTPRINT,
            &json!({"component":component,"library":"basic-components","definition":"header-1x06-254",
        "definition_revision":1,"mapping":{"1":"1","2":"2","3":"3","4":"4","5":"5","6":"6"},"expected_revision":session.revision()}),
        )
        .unwrap();
    if session.project().unwrap().board.baseline.is_some() {
        let preview = session.execute(PREVIEW_UPDATE, &json!({"expected_revision":session.revision()})).unwrap();
        session
            .apply(APPLY_UPDATE, &json!({"plan_token":preview["board_update_preview"]["plan_token"],"expected_revision":session.revision()}))
            .unwrap();
    }
    session.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":x_nm,"y_nm":y_nm,"expected_revision":session.revision()})).unwrap();
    (symbol, view(session).footprint_ids().last().unwrap())
}

/// A retained plated pad is the one attachment on both layers, not two separate sites.
#[test]
fn unroute_part_removes_two_layer_arms_at_retained_plated_pad() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
    let headers: Vec<_> = [(-20_000_000, 0), (0, 0), (20_000_000, 0), (0, -30_000_000)]
        .into_iter()
        .enumerate()
        .map(|(index, (x, y))| header(&mut session, index as i64, x, y))
        .collect();
    let board = view(&session).target.board;
    // Face the selected header's pin 1 toward the junction without crossing another pad.
    session
        .apply(
            SET_FOOTPRINT_TRANSFORM,
            &json!({"board":board,"footprint":headers[3].1,"x_nm":0,"y_nm":-30_000_000,"rotation":180,"expected_revision":session.revision()}),
        )
        .unwrap();
    for other in [0, 2, 3] {
        session
            .apply(
                CONNECT_PINS,
                &json!({"from":{"symbol":headers[1].0,"terminal":"1"},"to":{"symbol":headers[other].0,"terminal":"1"},
                "expected_revision":session.revision()}),
            )
            .unwrap();
    }
    session.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    let pin = |index: usize| view(&session).footprint(&headers[index].1).unwrap().pads.into_iter().find(|pad| pad.number == "1").unwrap().center;
    let [a, junction, b, selected] = [0, 1, 2, 3].map(pin);
    let layers = copper_layers(&session);
    route(&mut session, layers[0], &[a, junction]).unwrap();
    route(&mut session, layers[1], &[junction, b]).unwrap();
    let retained = view(&session).tracks().to_vec();
    for layer in layers {
        route(&mut session, layer, &[selected, junction]).unwrap();
    }
    assert!(view(&session).ratsnest().unwrap().lines.is_empty());
    assert!(view(&session).vias().is_empty());
    let arms: Vec<_> = view(&session).tracks().iter().filter(|track| !retained.contains(track)).map(|track| track.id).collect();
    assert_eq!(arms.len(), 2);

    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut args = json!({"board":board,"footprint":headers[3].1,"expected_revision":session.revision(),"dry_run":true});
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    let groups = preview["removed_by_net"].as_array().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["tracks"], json!(arms));
    assert_eq!(groups[0]["vias"], json!([]));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(view(&session).tracks(), retained);
    let lines = view(&session).ratsnest().unwrap().lines;
    assert_eq!(lines.len(), 1);
    assert!(lines[0].from.footprint == headers[3].1 || lines[0].to.footprint == headers[3].1);
}

/// Six distinct nets leave one placed header. Only its tracks are removed; the shared
/// trunk, detached same-net route and unrelated copper retain their exact IDs and geometry.
#[test]
fn unroute_part_six_routed_nets_in_one_undo() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
    let headers: Vec<_> = [(0, 0), (20_000_000, 0), (20_000_000, -20_000_000), (40_000_000, 0), (50_000_000, 0)]
        .into_iter()
        .enumerate()
        .map(|(i, (x, y))| header(&mut session, i as i64, x, y))
        .collect();
    let mut connect = |from: usize, to: usize, pin: &str| {
        session
            .apply(
                CONNECT_PINS,
                &json!({"from":{"symbol":headers[from].0,"terminal":pin},"to":{"symbol":headers[to].0,"terminal":pin},
            "expected_revision":session.revision()}),
            )
            .unwrap();
    };
    for pin in ["1", "2", "3", "4", "5", "6"] {
        connect(0, 1, pin);
    }
    for from in 1..4 {
        connect(from, from + 1, "1");
    }
    session.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    let at = |session: &Session, index: usize, number: &str| {
        view(session).footprint(&headers[index].1).unwrap().pads.into_iter().find(|pad| pad.number == number).unwrap().center
    };
    let nest = view(&session).ratsnest().unwrap();
    let board = view(&session).target.board;
    let front = copper_layers(&session)[0];
    let trunk = [at(&session, 1, "1"), at(&session, 2, "1")];
    let detached = [at(&session, 3, "1"), at(&session, 4, "1")];
    route(&mut session, front, &trunk).unwrap();
    let trunk_track = view(&session).tracks()[0].id;
    route(&mut session, front, &detached).unwrap();
    route(&mut session, front, &[Point { x_nm: 0, y_nm: 40_000_000 }, Point { x_nm: 8_000_000, y_nm: 40_000_000 }]).unwrap();
    let retained = view(&session).tracks().to_vec();
    let mut expected = BTreeMap::new();
    let mut known: BTreeSet<_> = retained.iter().map(|track| track.id).collect();
    for pin in ["1", "2", "3", "4", "5", "6"] {
        let a = at(&session, 0, pin);
        let b = at(&session, 1, pin);
        let net = nest
            .lines
            .iter()
            .find(|line| [&line.from, &line.to].into_iter().any(|end| end.footprint == headers[0].1 && end.position == a))
            .unwrap()
            .net;
        if pin == "1" {
            let corner = Point { x_nm: a.x_nm, y_nm: a.y_nm - 5_000_000 };
            route(&mut session, front, &[a, corner, Point { x_nm: b.x_nm, ..corner }]).unwrap();
        } else {
            route(&mut session, front, &[a, b]).unwrap();
        }
        let added: Vec<_> = view(&session).tracks().iter().map(|track| track.id).filter(|id| known.insert(*id)).collect();
        assert!(!added.is_empty());
        assert!(expected.insert(net, added).is_none());
    }
    assert_eq!(expected.len(), 6);
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let revision = session.revision();
    let apply = session.execute(UNROUTE_PART, &json!({"board":board,"footprint":headers[0].1,"expected_revision":revision})).unwrap();
    let groups = apply["removed_by_net"].as_array().unwrap();
    assert_eq!(groups.len(), 6);
    for group in groups {
        let net = group["net"].as_u64().unwrap() as usize;
        assert_eq!(group["tracks"], json!(expected.remove(&net).unwrap()));
        assert_eq!(group["vias"], json!([]));
    }
    assert!(expected.is_empty());
    let kept_groups = apply["kept_by_net"].as_array().unwrap();
    assert_eq!(kept_groups.len(), 1);
    assert_eq!(kept_groups[0]["tracks"], json!([trunk_track]));
    assert_eq!(kept_groups[0]["vias"], json!([]));
    assert_eq!(apply["lock_blocked"], json!([]));
    assert_eq!(view(&session).tracks(), retained);
    assert_eq!(session.revision(), revision + 1);
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// A locked arm and via survive as part of their retained path; remaining nets are still
/// eligible. Preview and apply report kept copper by net and call out the lock-blocked pad.
/// Repeating the command when nothing else is removable must not add an undo step.
#[test]
fn unroute_part_keeps_locked_copper_and_applies_other_net() {
    let TwoNets { mut session, mut args, tee_net, second_net, middle_pad, tee_other_pads, trunk, arm, branch_via, junction_via, second, .. } =
        two_nets();
    session
        .apply(
            SET_COPPER_LOCKED,
            &json!({"board":args["board"],"tracks":[arm],"vias":[branch_via],"locked":true,
        "expected_revision":session.revision()}),
        )
        .unwrap();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let revision = session.revision();
    args["expected_revision"] = json!(revision);
    let mut kept_tracks = vec![trunk, arm];
    kept_tracks.sort_unstable();
    let mut kept_vias = vec![branch_via, junction_via];
    kept_vias.sort_unstable();
    let expected_kept = json!([{"net":tee_net,"name":"ACCEPTED","tracks":kept_tracks,"vias":kept_vias}]);
    let expected_blocked = json!([{
        "net": tee_net,
        "name": "ACCEPTED",
        "pads": [middle_pad],
        "locked_tracks": [arm],
        "locked_vias": [branch_via],
        "connected_pads": tee_other_pads,
    }]);

    args["dry_run"] = json!(true);
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(preview["revision"], revision);
    assert_eq!(preview["removed_by_net"].as_array().unwrap().len(), 1);
    assert_eq!(preview["removed_by_net"][0]["net"], second_net);
    assert_eq!(preview["removed_by_net"][0]["tracks"], json!(second));
    assert_eq!(preview["kept_by_net"], expected_kept);
    assert_eq!(preview["lock_blocked"], expected_blocked);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);

    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(applied["kept_by_net"], expected_kept);
    assert_eq!(applied["lock_blocked"], expected_blocked);
    assert_eq!(view(&session).tracks().len(), 2);
    assert!(view(&session).tracks().iter().any(|t| t.id == trunk));
    assert!(view(&session).tracks().iter().any(|t| t.id == arm && t.locked));
    assert!(view(&session).vias().iter().any(|v| v.id == branch_via && v.locked));
    args["expected_revision"] = json!(revision + 1);
    let noop = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(noop["removed_by_net"], json!([]));
    assert_eq!(noop["kept_by_net"], expected_kept);
    assert_eq!(noop["lock_blocked"], expected_blocked);
    assert_eq!(session.revision(), revision + 1);
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// Resolve a derived net target matching one board net membership without relying on display names.
fn target_for_member(session: &Session, member: usize) -> Value {
    let project = session.project().unwrap();
    for row in project.inspect_net_registry().unwrap()["nets"].as_array().unwrap() {
        let target = json!({"kind": "derived", "anchor": row["anchor"]});
        if let Ok((promoted, address)) = project.with_via_target(&target)
            && promoted.accepted_net_memberships().ids.get(&address.net) == Some(&member)
        {
            return target;
        }
    }
    panic!("no derived net target resolved to board membership {member}");
}

/// On a large board with many footprints and tracks, no part-unroute planning step projects,
/// resolves, copies, or checks more than one item, and applying the cut leaves the same board
/// as the shared deletion command.
#[test]
fn unroute_part_large_board_candidate_work_is_bounded_per_step() {
    let TwoNets { mut session, mut args, tee_net, second_net, arm, branch_via, second, .. } = two_nets();
    for i in 0..32_i64 {
        header(&mut session, 10 + i, -120_000_000 + (i % 8) * 15_000_000, -120_000_000 + (i / 8) * 25_000_000);
    }
    let front = copper_layers(&session)[0];
    let width_nm = view(&session).tracks()[0].width_nm;
    let mut project = session.snapshot().unwrap().as_ref().clone();
    let board = Arc::make_mut(&mut project.board);
    for i in 0..1024_i64 {
        let start = Point { x_nm: -80_000_000 + (i % 32) * 400_000, y_nm: -80_000_000 + (i / 32) * 400_000 };
        let end = Point { x_nm: start.x_nm + 100_000, y_nm: start.y_nm };
        board.tracks.push(Track { id: Uuid::from_u128(i as u128 + 1), locked: false, layer: front, width_nm, start, end });
    }
    board.tracks.sort_by_key(|track| track.id);
    let footprints = board.footprints().len();
    let items = board.tracks.len() + board.vias.len() + footprints;
    session.open_snapshot(Arc::new(project));
    args["expected_revision"] = json!(session.revision());
    args["dry_run"] = json!(true);

    PLAN_ITEMS.with(|count| count.set(0));
    CANDIDATE_ITEMS.with(|count| count.set(0));
    let mut job = session.prepare_copper_edit(UNROUTE_PART, &args).unwrap();
    // First single-unit step must yield before completing synchronous whole-board projection.
    assert!(!job.step(1), "part unroute finished in one step");
    assert_eq!(PLAN_ITEMS.with(Cell::get), 0, "projection work ran before first yield");
    loop {
        let plan_before = PLAN_ITEMS.with(Cell::get);
        let cand_before = CANDIDATE_ITEMS.with(Cell::get);
        let done = job.step(1);
        let plan_after = PLAN_ITEMS.with(Cell::get);
        let cand_after = CANDIDATE_ITEMS.with(Cell::get);
        assert!(plan_after - plan_before <= 1, "one step ran several projection or membership units");
        assert!(cand_after - cand_before <= 1, "one step copied or checked several candidate items");
        if done {
            break;
        }
    }
    let planned = PLAN_ITEMS.with(Cell::get);
    let candidate = CANDIDATE_ITEMS.with(Cell::get);
    assert!(planned >= footprints * 3, "cooperative projection and membership must visit every footprint and pad: {planned} < {}", footprints * 3);
    assert!(candidate >= items, "candidate construction must visit every board item cooperatively: {candidate} < {items}");
    let (_, preview) = session.commit_copper_edit_with_report(job.take_result().unwrap().unwrap()).unwrap();
    let preview = preview.unwrap();
    let groups = preview["removed_by_net"].as_array().unwrap();
    assert_eq!(groups.len(), 2);
    let group = |net| groups.iter().find(|group| group["net"] == json!(net)).unwrap();
    assert_eq!(group(tee_net), &json!({"net":tee_net,"name":"ACCEPTED","tracks":[arm],"vias":[branch_via]}));
    assert_eq!(group(second_net)["tracks"], json!(second));
    assert_eq!(group(second_net)["vias"], json!([]));

    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    let unrouted = session.snapshot().unwrap();
    session.apply("edit.undo", &Value::Null).unwrap();
    let mut tracks = vec![arm];
    tracks.extend(second);
    session.apply(DELETE_TRACKS, &json!({"tracks":tracks,"vias":[branch_via],"expected_revision":session.revision()})).unwrap();
    assert!(*session.snapshot().unwrap().board == *unrouted.board);
}

/// Read-only sessions refuse part unroute in both preview and apply without touching
/// the snapshot, revision, or Undo/Redo history.
#[test]
fn unroute_part_readonly_session_refuses_without_mutation() {
    let TwoNets { session, mut args, .. } = two_nets();
    let snapshot = session.snapshot().unwrap();
    let documents = encode_documents(snapshot.clone()).unwrap();
    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(snapshot.clone());
    let revision = reader.revision();
    args["expected_revision"] = json!(revision);
    for dry_run in [true, false] {
        args["dry_run"] = json!(dry_run);
        assert!(matches!(reader.execute(UNROUTE_PART, &args), Err(CommandError::OutOfScope { command }) if command == UNROUTE_PART));
    }
    assert!(matches!(reader.prepare_copper_edit(UNROUTE_PART, &args), Err(CommandError::OutOfScope { command }) if command == UNROUTE_PART));
    assert!(Arc::ptr_eq(&snapshot, &reader.snapshot().unwrap()));
    assert_eq!(reader.revision(), revision);
    assert!(reader.undo.is_empty() && reader.redo.is_empty());
    assert_eq!(encode_documents(reader.snapshot().unwrap()).unwrap(), documents);
}

/// Per-instance pad overrides and omitted-land plated barrels follow resolved per-layer
/// copper in preview, apply, and resumable preparation with exact Undo restoration.
#[test]
fn unroute_part_supports_pad_overrides_and_omitted_land_barrels() {
    // Subcase A: per-instance pad override on the selected footprint.
    let TwoNets { mut session, mut args, tee_net, second_net, trunk, arm, branch_via, junction_via, isolated_via, second, .. } = two_nets();
    let fp = args["footprint"].as_str().unwrap().to_owned();
    let mut props = view(&session).pad_properties(&fp, "1").unwrap().default.clone();
    props.width_nm += 100_000;
    session.apply(SET_PAD_PROPERTIES, &json!({"footprint":fp,"pad":"1","properties":props,"expected_revision":session.revision()})).unwrap();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let revision = session.revision();
    args["expected_revision"] = json!(revision);
    args["dry_run"] = json!(true);
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    let groups = preview["removed_by_net"].as_array().unwrap();
    assert_eq!(groups.len(), 2);
    let group = |net| groups.iter().find(|group| group["net"] == json!(net)).unwrap();
    assert_eq!(group(tee_net), &json!({"net":tee_net,"name":"ACCEPTED","tracks":[arm],"vias":[branch_via]}));
    assert_eq!(group(second_net)["tracks"], json!(second));
    assert_eq!(group(second_net)["vias"], json!([]));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    let mut job = session.prepare_copper_edit(UNROUTE_PART, &args).unwrap();
    while !job.step(64) {}
    let (_, prepared_report) = session.commit_copper_edit_with_report(job.take_result().unwrap().unwrap()).unwrap();
    assert_eq!(prepared_report.unwrap()["removed_by_net"], preview["removed_by_net"]);
    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(session.revision(), revision + 1);
    assert_eq!(view(&session).tracks().iter().map(|t| t.id).collect::<Vec<_>>(), [trunk]);
    assert_eq!(view(&session).vias().iter().map(|v| v.id).collect::<BTreeSet<_>>(), BTreeSet::from([junction_via, isolated_via]));
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);

    // Subcase B: omitted copper land on one layer of a retained plated pad still bridges
    // Front and Back at that junction through its plated barrel.
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
    let headers: Vec<_> = [(-20_000_000, 0), (0, 0), (20_000_000, 0), (0, -30_000_000)]
        .into_iter()
        .enumerate()
        .map(|(index, (x, y))| header(&mut session, index as i64, x, y))
        .collect();
    let board = view(&session).target.board;
    session
        .apply(
            SET_FOOTPRINT_TRANSFORM,
            &json!({"board":board,"footprint":headers[3].1,"x_nm":0,"y_nm":-30_000_000,"rotation":180,"expected_revision":session.revision()}),
        )
        .unwrap();
    let mut props = view(&session).pad_properties(&headers[1].1, "1").unwrap().effective.clone();
    props.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride { layer: CopperSelector::Opposite, feature: LayerFeature::Omitted }],
        ..PadStack::default()
    }));
    session
        .apply(SET_PAD_PROPERTIES, &json!({"footprint":headers[1].1,"pad":"1","properties":props,"expected_revision":session.revision()}))
        .unwrap();
    for other in [0, 2, 3] {
        session
            .apply(
                CONNECT_PINS,
                &json!({"from":{"symbol":headers[1].0,"terminal":"1"},"to":{"symbol":headers[other].0,"terminal":"1"},
                "expected_revision":session.revision()}),
            )
            .unwrap();
    }
    session.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    let layers = copper_layers(&session);
    assert!(view(&session).footprint(&headers[1].1).unwrap().pads.iter().find(|p| p.number == "1").unwrap().copper_land_on(layers[1]).is_none());
    let pin = |index: usize| view(&session).footprint(&headers[index].1).unwrap().pads.into_iter().find(|pad| pad.number == "1").unwrap().center;
    let [a, junction, b, selected] = [0, 1, 2, 3].map(pin);
    route(&mut session, layers[0], &[a, junction]).unwrap();
    route(&mut session, layers[1], &[junction, b]).unwrap();
    let retained = view(&session).tracks().to_vec();
    for layer in layers {
        route(&mut session, layer, &[selected, junction]).unwrap();
    }
    assert!(view(&session).ratsnest().unwrap().lines.is_empty());
    let arms: Vec<_> = view(&session).tracks().iter().filter(|track| !retained.contains(track)).map(|track| track.id).collect();
    assert_eq!(arms.len(), 2);
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut args = json!({"board":board,"footprint":headers[3].1,"expected_revision":session.revision(),"dry_run":true});
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    let groups = preview["removed_by_net"].as_array().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["tracks"], json!(arms));
    assert_eq!(groups[0]["vias"], json!([]));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(view(&session).tracks(), retained);
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// A Back-layer arm tapping a retained Front trunk through an automatic via is removed
/// identically whether the Front trunk is a single segment or split at the junction.
#[test]
fn unroute_part_removes_back_layer_arm_via_on_single_and_split_front_trunk() {
    for split in [false, true] {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        let headers: Vec<_> = [(-20_000_000, 0), (20_000_000, 0), (0, -30_000_000)]
            .into_iter()
            .enumerate()
            .map(|(index, (x, y))| header(&mut session, index as i64, x, y))
            .collect();
        let board = view(&session).target.board;
        session
            .apply(
                SET_FOOTPRINT_TRANSFORM,
                &json!({"board":board,"footprint":headers[2].1,"x_nm":0,"y_nm":-30_000_000,"rotation":180,"expected_revision":session.revision()}),
            )
            .unwrap();
        for other in [1, 2] {
            session
                .apply(
                    CONNECT_PINS,
                    &json!({"from":{"symbol":headers[0].0,"terminal":"1"},"to":{"symbol":headers[other].0,"terminal":"1"},
                    "expected_revision":session.revision()}),
                )
                .unwrap();
        }
        session.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
        let pin = |index: usize| view(&session).footprint(&headers[index].1).unwrap().pads.into_iter().find(|pad| pad.number == "1").unwrap().center;
        let [a, b, selected] = [0, 1, 2].map(pin);
        let junction = Point { x_nm: selected.x_nm, y_nm: a.y_nm };
        let layers = copper_layers(&session);
        if split {
            route(&mut session, layers[0], &[a, junction]).unwrap();
            route(&mut session, layers[0], &[junction, b]).unwrap();
        } else {
            route(&mut session, layers[0], &[a, b]).unwrap();
        }
        session.apply(ADD_VIA, &json!({"board":board,"at":junction,"expected_revision":session.revision()})).unwrap();
        let retained_tracks = view(&session).tracks().to_vec();
        let retained_vias = view(&session).vias().to_vec();
        route(&mut session, layers[1], &[selected, junction]).unwrap();
        let back_arm = view(&session).tracks().iter().find(|track| !retained_tracks.contains(track)).unwrap().id;
        assert!(view(&session).ratsnest().unwrap().lines.is_empty());

        let before = encode_documents(session.snapshot().unwrap()).unwrap();
        let mut args = json!({"board":board,"footprint":headers[2].1,"expected_revision":session.revision(),"dry_run":true});
        let preview = session.execute(UNROUTE_PART, &args).unwrap();
        let groups = preview["removed_by_net"].as_array().unwrap();
        assert_eq!(groups.len(), 1, "split={split}: {preview}");
        assert_eq!(groups[0]["tracks"], json!([back_arm]), "split={split}");
        assert_eq!(groups[0]["vias"], json!([]), "split={split}");
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
        args["dry_run"] = json!(false);
        let applied = session.execute(UNROUTE_PART, &args).unwrap();
        assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
        assert_eq!(view(&session).tracks(), retained_tracks);
        assert_eq!(view(&session).vias(), retained_vias);
        assert_eq!(view(&session).ratsnest().unwrap().lines.len(), 1);
        session.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    }
}

/// A collinear unlocked straight-end continuation leaving a single locked track is removed
/// without modifying the locked track.
#[test]
fn unroute_part_removes_collinear_unlocked_arm_on_locked_track() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
    let left = header(&mut session, 0, -20_000_000, 0);
    let right = header(&mut session, 1, 20_000_000, 0);
    session
        .apply(
            CONNECT_PINS,
            &json!({"from":{"symbol":left.0,"terminal":"1"},"to":{"symbol":right.0,"terminal":"1"},"expected_revision":session.revision()}),
        )
        .unwrap();
    session.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    let board = view(&session).target.board;
    let front = copper_layers(&session)[0];
    let pin = |fp: &str| view(&session).footprint(fp).unwrap().pads.into_iter().find(|pad| pad.number == "1").unwrap().center;
    let (a, b) = (pin(&left.1), pin(&right.1));
    let mid = Point { x_nm: (a.x_nm + b.x_nm) / 2, y_nm: a.y_nm };
    route(&mut session, front, &[a, mid]).unwrap();
    let locked_trunk = view(&session).tracks()[0].id;
    session.apply(SET_COPPER_LOCKED, &json!({"board":board,"tracks":[locked_trunk],"locked":true,"expected_revision":session.revision()})).unwrap();
    let retained_tracks = view(&session).tracks().to_vec();
    route(&mut session, front, &[mid, b]).unwrap();
    let unlocked_arm = view(&session).tracks().iter().find(|t| t.id != locked_trunk).unwrap().id;
    assert!(view(&session).ratsnest().unwrap().lines.is_empty());

    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut args = json!({"board":board,"footprint":right.1,"expected_revision":session.revision(),"dry_run":true});
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    let groups = preview["removed_by_net"].as_array().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["tracks"], json!([unlocked_arm]));
    assert_eq!(groups[0]["vias"], json!([]));
    assert_eq!(preview["kept_by_net"].as_array().unwrap().len(), 1);
    assert_eq!(preview["kept_by_net"][0]["tracks"], json!([locked_trunk]));
    assert_eq!(preview["kept_by_net"][0]["vias"], json!([]));
    assert_eq!(preview["lock_blocked"], json!([]));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
    assert_eq!(applied["lock_blocked"], preview["lock_blocked"]);
    assert_eq!(view(&session).tracks(), retained_tracks);
    assert_eq!(view(&session).ratsnest().unwrap().lines.len(), 1);
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// The `kept_by_net` group expected when the whole T-shaped island of `two_nets` stays.
fn kept_tee(fixture: &TwoNets) -> Value {
    let mut tracks = [fixture.trunk, fixture.arm];
    let mut vias = [fixture.branch_via, fixture.junction_via];
    tracks.sort_unstable();
    vias.sort_unstable();
    json!([{"net":fixture.tee_net,"name":"ACCEPTED","tracks":tracks,"vias":vias}])
}

/// An island containing directly overlapping pads is left alone without blocking valid nets
/// on the same footprint.
#[test]
fn unroute_part_skips_overlapping_pad_island_and_unroutes_other_net() {
    let fixture = two_nets();
    let kept = kept_tee(&fixture);
    let TwoNets { mut session, mut args, second_net, trunk, second, .. } = fixture;
    let trunk_start = view(&session).tracks().iter().find(|t| t.id == trunk).unwrap().start;
    // Place an unrelated 0402 resistor rotated 90 deg so its pad 1 directly overlaps the tee
    // trunk's pad while its pad 2 extends vertically into empty space clear of the other net.
    let far = 80_000_000;
    session.apply(PLACE_RESISTOR, &json!({"x_nm":far,"y_nm":far,"expected_revision":session.revision()})).unwrap();
    let component = format!("component-{}", session.project().unwrap().symbols().last().unwrap().component);
    let definition = crate::board::definition::basic_components("resistor-0402").unwrap();
    session
        .apply(
            ASSIGN_FOOTPRINT,
            &json!({"component":component,"library":definition.library,"definition":definition.id,
        "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":session.revision()}),
        )
        .unwrap();
    let preview = session.execute(PREVIEW_UPDATE, &json!({"expected_revision":session.revision()})).unwrap();
    session.apply(APPLY_UPDATE, &json!({"plan_token":preview["board_update_preview"]["plan_token"],"expected_revision":session.revision()})).unwrap();
    session.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":far,"y_nm":far,"expected_revision":session.revision()})).unwrap();
    let extra = view(&session).footprint_ids().last().unwrap();
    session
        .apply(
            SET_FOOTPRINT_TRANSFORM,
            &json!({"board":args["board"],"footprint":extra,"x_nm":far,"y_nm":far,"rotation":90,"expected_revision":session.revision()}),
        )
        .unwrap();
    let fp = view(&session).footprint(&extra).unwrap();
    let pad1 = fp.pads.iter().find(|p| p.number == "1").unwrap().center;
    let dx = trunk_start.x_nm - pad1.x_nm;
    let dy = trunk_start.y_nm - pad1.y_nm;
    session
        .apply(
            SET_FOOTPRINT_TRANSFORM,
            &json!({"board":args["board"],"footprint":extra,"x_nm":fp.position.x_nm + dx,"y_nm":fp.position.y_nm + dy,
            "rotation":90,"expected_revision":session.revision()}),
        )
        .unwrap();
    let retained: Vec<_> = view(&session).tracks().iter().filter(|t| !second.contains(&t.id)).cloned().collect();
    let vias = view(&session).vias().to_vec();
    args["expected_revision"] = json!(session.revision());
    args["dry_run"] = json!(true);
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    let groups = preview["removed_by_net"].as_array().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["net"], json!(second_net));
    assert_eq!(groups[0]["tracks"], json!(second));
    assert_eq!(groups[0]["vias"], json!([]));
    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(preview["kept_by_net"], kept);
    assert_eq!(applied["kept_by_net"], kept);
    assert_eq!(view(&session).tracks(), retained);
    assert_eq!(view(&session).vias(), vias);
}

/// An island with conflicting active net intent or a non-active (retired/foreign) explicit
/// via assignment is preserved untouched while other valid nets on the part still unroute.
#[test]
fn unroute_part_skips_conflicting_net_intent_and_retired_via_islands() {
    // Subcase A: active explicit via assignment belonging to another net on the tee island.
    let fixture = two_nets();
    let kept = kept_tee(&fixture);
    let TwoNets { mut session, mut args, second_net, branch_via, second, .. } = fixture;
    let second_target = target_for_member(&session, second_net);
    let (promoted, second_address) = session.project().unwrap().with_via_target(&second_target).unwrap();
    let mut conflicting = promoted;
    let board = Arc::make_mut(&mut conflicting.board);
    board.vias.iter_mut().find(|v| v.id == branch_via).unwrap().net_assignment = Some(second_address);
    session.open_snapshot(Arc::new(conflicting));
    let retained: Vec<_> = view(&session).tracks().iter().filter(|t| !second.contains(&t.id)).cloned().collect();
    let vias = view(&session).vias().to_vec();
    args["expected_revision"] = json!(session.revision());
    for dry_run in [true, false] {
        args["dry_run"] = json!(dry_run);
        let report = session.execute(UNROUTE_PART, &args).unwrap();
        let groups = report["removed_by_net"].as_array().unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0]["net"], json!(second_net));
        assert_eq!(groups[0]["tracks"], json!(second));
        assert_eq!(groups[0]["vias"], json!([]));
        assert_eq!(report["kept_by_net"], kept);
    }
    assert_eq!(view(&session).tracks(), retained);
    assert_eq!(view(&session).vias(), vias);

    // Subcase B: non-active (foreign/missing) explicit via assignment on the tee island.
    let fixture = two_nets();
    let kept = kept_tee(&fixture);
    let TwoNets { mut session, mut args, second_net, branch_via, second, .. } = fixture;
    let mut foreign = session.snapshot().unwrap().as_ref().clone();
    let scope = foreign.net_scope();
    let board = Arc::make_mut(&mut foreign.board);
    board.vias.iter_mut().find(|v| v.id == branch_via).unwrap().net_assignment =
        Some(NetAddress { project: Uuid::from_u128(0xfeed), scope, net: Uuid::from_u128(0xbeef) });
    session.open_snapshot(Arc::new(foreign));
    let retained: Vec<_> = view(&session).tracks().iter().filter(|t| !second.contains(&t.id)).cloned().collect();
    let vias = view(&session).vias().to_vec();
    args["expected_revision"] = json!(session.revision());
    for dry_run in [true, false] {
        args["dry_run"] = json!(dry_run);
        let report = session.execute(UNROUTE_PART, &args).unwrap();
        let groups = report["removed_by_net"].as_array().unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0]["net"], json!(second_net));
        assert_eq!(groups[0]["tracks"], json!(second));
        assert_eq!(groups[0]["vias"], json!([]));
        assert_eq!(report["kept_by_net"], kept);
    }
    assert_eq!(view(&session).tracks(), retained);
    assert_eq!(view(&session).vias(), vias);
}

/// An active explicitly assigned via on a selected pad's branch anchors itself and the copper
/// beyond it: only copper on the selected-pad side of the assigned via is removed.
#[test]
fn unroute_part_keeps_active_assigned_via_and_far_copper() {
    let TwoNets { mut session, mut args, tee_net, second_net, trunk, arm, branch_via, junction_via, second, .. } = two_nets();
    let board = args["board"].clone();
    let arm_track = view(&session).tracks().iter().find(|t| t.id == arm).unwrap().clone();
    let (tip, junction) = if arm_track.start.y_nm > arm_track.end.y_nm { (arm_track.start, arm_track.end) } else { (arm_track.end, arm_track.start) };
    let anchor = Point { x_nm: tip.x_nm, y_nm: tip.y_nm - 2_000_000 };
    let front = copper_layers(&session)[0];
    session.apply(DELETE_TRACKS, &json!({"board":board,"tracks":[arm],"vias":[branch_via],"expected_revision":session.revision()})).unwrap();
    route(&mut session, front, &[tip, anchor]).unwrap();
    let pad_side = view(&session).tracks().iter().find(|t| t.start == tip || t.end == tip).unwrap().id;
    route(&mut session, front, &[anchor, junction]).unwrap();
    let far_side =
        view(&session).tracks().iter().find(|t| (t.start == anchor && t.end == junction) || (t.start == junction && t.end == anchor)).unwrap().id;
    session.apply(ADD_VIA, &json!({"board":board,"at":anchor,"expected_revision":session.revision()})).unwrap();
    let anchor_via = view(&session).vias().iter().find(|v| v.at == anchor).unwrap().id;
    let target = target_for_member(&session, tee_net);
    session.apply(SET_VIA_NET, &json!({"vias":[anchor_via],"target":target,"expected_revision":session.revision()})).unwrap();
    assert!(view(&session).vias().iter().any(|v| v.id == anchor_via && v.net_assignment.is_some()));

    let retained_tracks: Vec<_> = view(&session).tracks().iter().filter(|t| t.id != pad_side && !second.contains(&t.id)).cloned().collect();
    let retained_vias = view(&session).vias().to_vec();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    args["expected_revision"] = json!(session.revision());
    args["dry_run"] = json!(true);
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    let groups = preview["removed_by_net"].as_array().unwrap();
    assert_eq!(groups.len(), 2);
    let group = |net| groups.iter().find(|group| group["net"] == json!(net)).unwrap();
    assert_eq!(group(tee_net), &json!({"net":tee_net,"name":"ACCEPTED","tracks":[pad_side],"vias":[]}));
    assert_eq!(group(second_net)["tracks"], json!(second));
    assert_eq!(group(second_net)["vias"], json!([]));
    let mut expected_kept_tracks = vec![trunk, far_side];
    expected_kept_tracks.sort_unstable();
    let mut expected_kept_vias = vec![anchor_via, junction_via];
    expected_kept_vias.sort_unstable();
    assert_eq!(preview["kept_by_net"], json!([{"net":tee_net,"name":"ACCEPTED","tracks":expected_kept_tracks,"vias":expected_kept_vias}]));
    assert_eq!(preview["lock_blocked"], json!([]));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
    assert_eq!(applied["lock_blocked"], preview["lock_blocked"]);
    assert_eq!(view(&session).tracks(), retained_tracks);
    assert_eq!(view(&session).vias(), retained_vias);
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// Non-linear copper (circular arcs or straight via teardrops) causes part unroute to refuse
/// cleanly in preview, apply, and preparation with snapshot, revision, and Undo unchanged.
#[test]
fn unroute_part_refuses_non_linear_copper_without_edit() {
    // Circular arc via shared SET_ARCS command.
    let TwoNets { mut session, mut args, .. } = two_nets();
    let front = copper_layers(&session)[0];
    let arc = ArcTrack {
        id: Uuid::from_u128(0xa11c),
        layer: front,
        width_nm: 250_000,
        center: Point { x_nm: 50_000_000, y_nm: 50_000_000 },
        start: Point { x_nm: 55_000_000, y_nm: 50_000_000 },
        end: Point { x_nm: 50_000_000, y_nm: 55_000_000 },
        direction: Direction::Clockwise,
    };
    session.apply(SET_ARCS, &json!({"board":args["board"],"expected_revision":session.revision(),"arcs":[arc]})).unwrap();
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let undo_len = session.undo.len();
    args["expected_revision"] = json!(revision);
    for dry_run in [true, false] {
        args["dry_run"] = json!(dry_run);
        let err = session.execute(UNROUTE_PART, &args).unwrap_err();
        assert!(matches!(err, CommandError::Unavailable(_)) && err.to_string().contains(crate::board::arc::UNSUPPORTED), "{err:?}");
    }
    let err = session.prepare_copper_edit(UNROUTE_PART, &args).err().unwrap();
    assert!(matches!(err, CommandError::Unavailable(_)) && err.to_string().contains(crate::board::arc::UNSUPPORTED), "{err:?}");
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert_eq!(session.undo.len(), undo_len);

    // Teardrop record on board.
    let TwoNets { mut session, mut args, arm, branch_via, .. } = two_nets();
    let mut project = session.snapshot().unwrap().as_ref().clone();
    Arc::make_mut(&mut project.board).teardrops.push(TeardropRecord {
        id: Uuid::from_u128(0x7ea4),
        via: branch_via,
        track: arm,
        parameters: TeardropParameters { length: TeardropLength::Percent(50), max_length_nm: None, width_pct: 100, max_width_nm: None },
    });
    session.open_snapshot(Arc::new(project));
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    args["expected_revision"] = json!(revision);
    for dry_run in [true, false] {
        args["dry_run"] = json!(dry_run);
        let err = session.execute(UNROUTE_PART, &args).unwrap_err();
        assert!(matches!(err, CommandError::Unavailable(_)) && err.to_string().contains(crate::board::teardrop::UNSUPPORTED), "{err:?}");
    }
    let err = session.prepare_copper_edit(UNROUTE_PART, &args).err().unwrap();
    assert!(matches!(err, CommandError::Unavailable(_)) && err.to_string().contains(crate::board::teardrop::UNSUPPORTED), "{err:?}");
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert!(session.undo.is_empty());
}

/// An explicitly assigned via with a non-empty net registry drives schematic `GraphBuilder`
/// and anchor resolution cooperatively without synchronously draining `Graph::build`.
/// The step counts do not measure the length of a poll: on a cold snapshot the first
/// `GraphBuilder` step still builds the electrical connectivity in one go.
#[test]
fn unroute_part_assigned_via_builds_net_graph_cooperatively() {
    let TwoNets { mut session, mut args, tee_net, second_net, arm, branch_via, second, .. } = two_nets();
    let board = args["board"].clone();
    // Add extra schematic components and connected nets so GraphBuilder spans many steps.
    let mut extra = Vec::new();
    for index in 0..8_i64 {
        extra.push(header(&mut session, 10 + index, -120_000_000 + index * 15_000_000, -100_000_000));
    }
    for pair in extra.as_chunks::<2>().0 {
        session
            .apply(
                CONNECT_PINS,
                &json!({"from":{"symbol":pair[0].0,"terminal":"1"},"to":{"symbol":pair[1].0,"terminal":"1"},"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    let preview = session.execute(PREVIEW_UPDATE, &json!({"expected_revision":session.revision()})).unwrap();
    session.apply(APPLY_UPDATE, &json!({"plan_token":preview["board_update_preview"]["plan_token"],"expected_revision":session.revision()})).unwrap();

    // Assign an active net to a via on the arm so `board_intent_memberships_cooperative` runs.
    let arm_track = view(&session).tracks().iter().find(|t| t.id == arm).unwrap().clone();
    let (tip, junction) = if arm_track.start.y_nm > arm_track.end.y_nm { (arm_track.start, arm_track.end) } else { (arm_track.end, arm_track.start) };
    let anchor = Point { x_nm: tip.x_nm, y_nm: tip.y_nm - 2_000_000 };
    let front = copper_layers(&session)[0];
    session.apply(DELETE_TRACKS, &json!({"board":board,"tracks":[arm],"vias":[branch_via],"expected_revision":session.revision()})).unwrap();
    route(&mut session, front, &[tip, anchor]).unwrap();
    let pad_side = view(&session).tracks().iter().find(|t| t.start == tip || t.end == tip).unwrap().id;
    route(&mut session, front, &[anchor, junction]).unwrap();
    session.apply(ADD_VIA, &json!({"board":board,"at":anchor,"expected_revision":session.revision()})).unwrap();
    let anchor_via = view(&session).vias().iter().find(|v| v.at == anchor).unwrap().id;
    let target = target_for_member(&session, tee_net);
    session.apply(SET_VIA_NET, &json!({"vias":[anchor_via],"target":target,"expected_revision":session.revision()})).unwrap();

    // Verify cooperative intent memberships match synchronous `accepted_net_memberships` exactly.
    let intent_steps = {
        let project = session.project().unwrap();
        let expected_intent = project.accepted_net_memberships();
        let accepted = project.board.baseline.as_ref().map(|b| b.terminal_net_index());
        let mut intent_future = std::pin::pin!(project.board_intent_memberships_cooperative(accepted.as_ref()));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        let mut intent_steps = 0usize;
        let cooperative_intent = loop {
            match intent_future.as_mut().poll(&mut cx) {
                std::task::Poll::Ready(memberships) => break memberships,
                std::task::Poll::Pending => intent_steps += 1,
            }
        };
        assert_eq!(cooperative_intent.ids, expected_intent.ids);
        assert_eq!(cooperative_intent.names, expected_intent.names);
        let symbols = project.symbols().len();
        assert!(intent_steps > symbols * 2, "cooperative net intent must yield across GraphBuilder and anchors: {intent_steps} <= {}", symbols * 2);
        intent_steps
    };

    args["expected_revision"] = json!(session.revision());
    args["dry_run"] = json!(true);
    PLAN_ITEMS.with(|count| count.set(0));
    CANDIDATE_ITEMS.with(|count| count.set(0));
    let mut job = session.prepare_copper_edit(UNROUTE_PART, &args).unwrap();
    let mut steps = 0usize;
    loop {
        let plan_before = PLAN_ITEMS.with(Cell::get);
        let cand_before = CANDIDATE_ITEMS.with(Cell::get);
        let done = job.step(1);
        steps += 1;
        assert!(PLAN_ITEMS.with(Cell::get) - plan_before <= 1);
        assert!(CANDIDATE_ITEMS.with(Cell::get) - cand_before <= 1);
        if done {
            break;
        }
    }
    assert!(steps > intent_steps, "part unroute job must include cooperative graph build steps");
    let (_, report) = session.commit_copper_edit_with_report(job.take_result().unwrap().unwrap()).unwrap();
    let groups = report.unwrap()["removed_by_net"].as_array().unwrap().clone();
    assert_eq!(groups.len(), 2);
    let group = |net| groups.iter().find(|group| group["net"] == json!(net)).unwrap();
    assert_eq!(group(tee_net), &json!({"net":tee_net,"name":"ACCEPTED","tracks":[pad_side],"vias":[]}));
    assert_eq!(group(second_net)["tracks"], json!(second));
    assert_eq!(group(second_net)["vias"], json!([]));
}

/// On a large board whose footprints carry per-instance pad overrides and padstacks,
/// projection never calls `footprints_for_ids` or synchronously indexes the board baseline,
/// keeping per-step projection and candidate work bounded by 1 item.
#[test]
fn unroute_part_large_board_with_pad_overrides_and_padstacks_is_bounded_per_step() {
    use crate::board::view::FOOTPRINT_GEOMETRY_RESOLUTIONS;

    let TwoNets { mut session, mut args, tee_net, second_net, arm, branch_via, second, .. } = two_nets();
    let mut extra = Vec::new();
    for i in 0..32_i64 {
        extra.push(header(&mut session, 10 + i, -120_000_000 + (i % 8) * 15_000_000, -120_000_000 + (i / 8) * 25_000_000));
    }
    // Give the selected footprint a pad override and several extra footprints padstacks.
    let selected_fp = args["footprint"].as_str().unwrap().to_owned();
    let mut props = view(&session).pad_properties(&selected_fp, "1").unwrap().default.clone();
    props.width_nm += 100_000;
    session.apply(SET_PAD_PROPERTIES, &json!({"footprint":selected_fp,"pad":"1","properties":props,"expected_revision":session.revision()})).unwrap();
    for (_, fp) in extra.iter().take(8) {
        let mut props = view(&session).pad_properties(fp, "1").unwrap().effective.clone();
        props.pad_stack = Some(Box::new(PadStack {
            copper: vec![CopperOverride { layer: CopperSelector::Opposite, feature: LayerFeature::Omitted }],
            ..PadStack::default()
        }));
        session.apply(SET_PAD_PROPERTIES, &json!({"footprint":fp,"pad":"1","properties":props,"expected_revision":session.revision()})).unwrap();
    }

    let front = copper_layers(&session)[0];
    let width_nm = view(&session).tracks()[0].width_nm;
    let mut project = session.snapshot().unwrap().as_ref().clone();
    let board = Arc::make_mut(&mut project.board);
    for i in 0..512_i64 {
        let start = Point { x_nm: -80_000_000 + (i % 32) * 400_000, y_nm: -80_000_000 + (i / 32) * 400_000 };
        let end = Point { x_nm: start.x_nm + 100_000, y_nm: start.y_nm };
        board.tracks.push(Track { id: Uuid::from_u128(i as u128 + 1), locked: false, layer: front, width_nm, start, end });
    }
    board.tracks.sort_by_key(|track| track.id);
    let footprints = board.footprints().len();
    session.open_snapshot(Arc::new(project));
    args["expected_revision"] = json!(session.revision());
    args["dry_run"] = json!(true);

    PLAN_ITEMS.with(|count| count.set(0));
    CANDIDATE_ITEMS.with(|count| count.set(0));
    FOOTPRINT_GEOMETRY_RESOLUTIONS.with(|count| count.set(0));
    let mut job = session.prepare_copper_edit(UNROUTE_PART, &args).unwrap();
    assert!(!job.step(1), "part unroute finished in one step");
    assert_eq!(PLAN_ITEMS.with(Cell::get), 0);
    loop {
        let plan_before = PLAN_ITEMS.with(Cell::get);
        let cand_before = CANDIDATE_ITEMS.with(Cell::get);
        let done = job.step(1);
        assert!(PLAN_ITEMS.with(Cell::get) - plan_before <= 1, "one step ran several projection or membership units");
        assert!(CANDIDATE_ITEMS.with(Cell::get) - cand_before <= 1, "one step copied or checked several candidate items");
        if done {
            break;
        }
    }
    assert_eq!(
        FOOTPRINT_GEOMETRY_RESOLUTIONS.with(Cell::get),
        0,
        "pad overrides and padstacks must not trigger synchronous FootprintView/baseline resolution"
    );
    assert!(PLAN_ITEMS.with(Cell::get) >= footprints * 3);
    let (_, preview) = session.commit_copper_edit_with_report(job.take_result().unwrap().unwrap()).unwrap();
    let groups = preview.unwrap()["removed_by_net"].as_array().unwrap().clone();
    assert_eq!(groups.len(), 2);
    let group = |net| groups.iter().find(|group| group["net"] == json!(net)).unwrap();
    assert_eq!(group(tee_net), &json!({"net":tee_net,"name":"ACCEPTED","tracks":[arm],"vias":[branch_via]}));
    assert_eq!(group(second_net)["tracks"], json!(second));
    assert_eq!(group(second_net)["vias"], json!([]));
}

/// On boards with placed net ties, `pcb.unroute_part` validates bridge contacts cooperatively
/// without invoking whole-board `BoardGeometry` rebuilds: cuts that leave a retained track
/// touching a bridge without approved member-net ownership are refused, while safe unroutes
/// succeed cleanly in preview, apply, and Undo.
#[test]
fn unroute_part_net_tie_validation_is_cooperative_and_rejects_unauthorized_contact() {
    use crate::board::{
        definition::USER_ARTWORK_FORMAT,
        pad_groups::Group,
        rules::SET_RULES,
        track::WHOLE_BOARD_ISLANDS,
        user_artwork::{Artwork, CopperOwner, LayerRef, LocalSide},
    };
    use crate::library_graphics::{Fill, Geometry, Graphic};

    // Subcase A: unrouting the selected footprint removes the only feeder supplying an approved
    // member net to a locked track touching a placed net-tie bridge -> refused cooperatively.
    let mut session = routed_fixture();
    let mut project = session.snapshot().unwrap();
    let point = |x_nm, y_nm| Point { x_nm, y_nm };
    let board_ref = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
    let key = board_ref.footprints()[0].key().unwrap();
    let definition = Arc::make_mut(board_ref.definitions.get_mut(&key).unwrap());
    definition.format = USER_ARTWORK_FORMAT.to_owned();
    definition.pads[0].center = point(-1_000_000, 0);
    definition.pads[1].center = point(1_000_000, 0);
    definition.net_ties = vec![Group { id: "bridge".into(), pads: vec!["1".into(), "2".into()] }];
    definition.layer_artwork.push(Artwork::Shape {
        layer: LayerRef::Copper { side: LocalSide::Mounting, owner: CopperOwner::NetTie { id: "bridge".into() } },
        shape: Graphic {
            geometry: Geometry::Rectangle { min: point(-900_000, -100_000), max: point(900_000, 100_000) },
            stroke_nm: 0,
            fill: Fill::Solid,
        },
    });
    session.open_snapshot(project);
    let board = view(&session).target.board;
    let mut rules = view(&session).effective_rules().values;
    rules.clearance_nm = 0;
    session.apply(SET_RULES, &json!({"board":board,"rules":rules,"expected_revision":session.revision()})).unwrap();

    let (tie_fp, at, lead) = {
        let board_view = view(&session);
        let footprint = board_view.footprints().next().unwrap();
        (footprint.id, footprint.position, footprint.pads.iter().find(|pad| pad.net_membership.is_some()).unwrap().center)
    };
    let layer = copper_layers(&session)[0];
    let high = at.y_nm + 1_000_000;
    let via_lead = point(lead.x_nm, high);
    let above = point(at.x_nm, high);
    let tangent = point(at.x_nm, at.y_nm + 225_000);
    route(&mut session, layer, &[lead, via_lead, above, tangent]).unwrap();
    let bridge_touch = view(&session).tracks().iter().find(|track| track.start == tangent || track.end == tangent).unwrap().id;
    session.apply(SET_COPPER_LOCKED, &json!({"board":board,"tracks":[bridge_touch],"locked":true,"expected_revision":session.revision()})).unwrap();

    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let mut args = json!({"board":board,"footprint":tie_fp,"expected_revision":revision,"dry_run":true});
    WHOLE_BOARD_ISLANDS.set(0);
    let mut job = session.prepare_copper_edit(UNROUTE_PART, &args).unwrap();
    let mut steps = 0usize;
    while !job.step(1) {
        steps += 1;
        assert!(steps < 50_000);
    }
    let error = job.take_result().err().unwrap();
    assert!(error.to_string().contains("unauthorized contact with net tie"), "{error}");
    assert_eq!(WHOLE_BOARD_ISLANDS.get(), 0, "tie contact validation must not invoke whole-board island rebuilds");
    for dry_run in [true, false] {
        args["dry_run"] = json!(dry_run);
        let error = session.execute(UNROUTE_PART, &args).unwrap_err();
        assert!(error.to_string().contains("unauthorized contact with net tie"), "{error}");
    }
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);

    // Subcase B: an unrelated footprint's arm on the same net-tie board is unrouted while
    // `tie_fp`'s bridge remains fed by `lead` -> succeeds cooperatively with zero whole-board builds.
    let second_fp = view(&session).footprint_ids().nth(1).unwrap();
    let second_pad = view(&session).footprint(&second_fp).unwrap().pads.iter().find(|p| p.net.as_deref() == Some("ACCEPTED")).unwrap().center;
    let third_fp = view(&session).footprint_ids().nth(2).unwrap();
    let third_pad = view(&session).footprint(&third_fp).unwrap().pads.iter().find(|p| p.net.as_deref() == Some("ACCEPTED")).unwrap().center;
    let retained_before = view(&session).tracks().to_vec();
    let rail_y = second_pad.y_nm.max(third_pad.y_nm) + 4_000_000;
    route(&mut session, layer, &[second_pad, point(second_pad.x_nm, rail_y), point(third_pad.x_nm, rail_y), third_pad]).unwrap();
    let arm_tracks: Vec<_> = view(&session).tracks().iter().filter(|t| !retained_before.contains(t)).map(|t| t.id).collect();
    assert_eq!(arm_tracks.len(), 3);
    let before_bytes = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut safe_args = json!({"board":board,"footprint":third_fp,"expected_revision":session.revision(),"dry_run":true});
    WHOLE_BOARD_ISLANDS.set(0);
    PLAN_ITEMS.with(|count| count.set(0));
    CANDIDATE_ITEMS.with(|count| count.set(0));
    let mut job = session.prepare_copper_edit(UNROUTE_PART, &safe_args).unwrap();
    loop {
        let plan_before = PLAN_ITEMS.with(Cell::get);
        let cand_before = CANDIDATE_ITEMS.with(Cell::get);
        let done = job.step(1);
        assert!(PLAN_ITEMS.with(Cell::get) - plan_before <= 1);
        assert!(CANDIDATE_ITEMS.with(Cell::get) - cand_before <= 1);
        if done {
            break;
        }
    }
    assert_eq!(WHOLE_BOARD_ISLANDS.get(), 0, "safe unroute on net-tie board must not run synchronous whole-board builds");
    let (_, preview) = session.commit_copper_edit_with_report(job.take_result().unwrap().unwrap()).unwrap();
    let preview = preview.unwrap();
    let removed_tracks = preview["removed_by_net"][0]["tracks"].as_array().unwrap();
    assert_eq!(removed_tracks.len(), arm_tracks.len());
    assert!(arm_tracks.iter().all(|id| removed_tracks.contains(&json!(id))));
    safe_args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &safe_args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);
}

/// Internal jumper-group pads preserve net membership in `pcb.unroute_part` without pad
/// overrides/padstacks, on omitted-land plated barrels, and for conflicting-net checks on
/// neighboring footprints.
#[test]
fn unroute_part_supports_internal_jumper_group_pads() {
    use crate::board::pad_groups::Group;

    // Subcase A: plain jumper_groups (no pad overrides, padstacks, or pad copper artwork).
    // Header 1 has only pad "1" mapped to schematic terminal "1" (Net 0); pad "2" is unmapped
    // and receives Net 0 solely via `jumper_groups`. Routing from pad "2" must unroute cleanly.
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
    let left = header(&mut session, 0, -20_000_000, 0);
    let right = header(&mut session, 1, 20_000_000, 0);
    let other = header(&mut session, 2, 0, 25_000_000);
    session
        .apply(
            CONNECT_PINS,
            &json!({"from":{"symbol":left.0,"terminal":"1"},"to":{"symbol":right.0,"terminal":"1"},"expected_revision":session.revision()}),
        )
        .unwrap();
    session
        .apply(
            CONNECT_PINS,
            &json!({"from":{"symbol":left.0,"terminal":"3"},"to":{"symbol":other.0,"terminal":"3"},"expected_revision":session.revision()}),
        )
        .unwrap();
    session.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    let board = view(&session).target.board;
    let mut project = session.snapshot().unwrap().as_ref().clone();
    {
        let b = Arc::make_mut(&mut project.board);
        let right_fp = b.footprints().iter().find(|f| format!("footprint-{}", f.id) == right.1).unwrap().clone();
        let other_fp = b.footprints().iter().find(|f| format!("footprint-{}", f.id) == other.1).unwrap().clone();
        // Unmap pad "2" on `right` and `other` so pad "2" has no direct terminal mapping.
        for comp in [right_fp.component, other_fp.component] {
            b.assignments.get_mut(&comp).unwrap().mapping.remove("2");
        }
        for fp in &mut b.footprints {
            if (fp.id == right_fp.id || fp.id == other_fp.id)
                && let Some(mapping) = &mut fp.mapping
            {
                mapping.remove("2");
            }
        }
        // Attach a jumper group ["1", "2"] to `right`'s definition (no overrides/padstacks/pad copper).
        // Give `right` and `other` distinct definition copies via pad groups on the shared def:
        // pad "1" on `other` is unconnected, so jumper ["3", "2"] on `other` gives `other` pad "2"
        // Net 1 (the pin-3 net), while jumper ["1", "2"] on `right` gives `right` pad "2" Net 0!
        let key = right_fp.key().unwrap();
        let def = Arc::make_mut(b.definitions.get_mut(&key).unwrap());
        def.format = crate::board::definition::USER_ARTWORK_FORMAT.to_owned();
        def.jumper_groups = vec![Group { id: "jg-12".into(), pads: vec!["1".into(), "2".into()] }];
    }
    session.open_snapshot(Arc::new(project));

    let layers = copper_layers(&session);
    let pad_center = |s: &Session, fp: &str, pad: &str| view(s).footprint(fp).unwrap().pads.into_iter().find(|p| p.number == pad).unwrap().center;
    let left_p1 = pad_center(&session, &left.1, "1");
    let right_p2 = pad_center(&session, &right.1, "2");
    route(&mut session, layers[0], &[left_p1, Point { x_nm: 0, y_nm: left_p1.y_nm }, Point { x_nm: 0, y_nm: right_p2.y_nm }, right_p2]).unwrap();
    let expected_tracks: Vec<_> = view(&session).tracks().iter().map(|t| t.id).collect();
    assert_eq!(expected_tracks.len(), 3);

    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut args = json!({"board":board,"footprint":right.1,"expected_revision":session.revision(),"dry_run":true});
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    let groups = preview["removed_by_net"].as_array().unwrap();
    assert_eq!(groups.len(), 1, "unmapped jumper pad on selected part must unroute: {preview}");
    let mut reported: Vec<Uuid> = serde_json::from_value(groups[0]["tracks"].clone()).unwrap();
    let mut expected_sorted = expected_tracks.clone();
    reported.sort_unstable();
    expected_sorted.sort_unstable();
    assert_eq!(reported, expected_sorted);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert!(view(&session).tracks().is_empty());
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);

    // Subcase B: omitted-land plated barrel on the unmapped jumper pad still preserves
    // jumper-group membership and unroutes a Back-layer arm landing on the barrel.
    let mut props = view(&session).pad_properties(&right.1, "2").unwrap().effective.clone();
    props.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride { layer: CopperSelector::Opposite, feature: LayerFeature::Omitted }],
        ..PadStack::default()
    }));
    session.apply(SET_PAD_PROPERTIES, &json!({"footprint":right.1,"pad":"2","properties":props,"expected_revision":session.revision()})).unwrap();
    session.apply(DELETE_TRACKS, &json!({"board":board,"tracks":expected_tracks,"expected_revision":session.revision()})).unwrap();
    route(&mut session, layers[1], &[left_p1, Point { x_nm: 0, y_nm: left_p1.y_nm }, Point { x_nm: 0, y_nm: right_p2.y_nm }, right_p2]).unwrap();
    let back_tracks: Vec<_> = view(&session).tracks().iter().map(|t| t.id).collect();
    assert_eq!(back_tracks.len(), 3);
    let before_b = encode_documents(session.snapshot().unwrap()).unwrap();
    args["expected_revision"] = json!(session.revision());
    args["dry_run"] = json!(true);
    let preview_b = session.execute(UNROUTE_PART, &args).unwrap();
    let groups_b = preview_b["removed_by_net"].as_array().unwrap();
    assert_eq!(groups_b.len(), 1, "omitted-land barrel on jumper pad must keep jumper membership: {preview_b}");
    let mut reported_b: Vec<Uuid> = serde_json::from_value(groups_b[0]["tracks"].clone()).unwrap();
    let mut expected_b = back_tracks.clone();
    reported_b.sort_unstable();
    expected_b.sort_unstable();
    assert_eq!(reported_b, expected_b);
    args["dry_run"] = json!(false);
    session.execute(UNROUTE_PART, &args).unwrap();
    assert!(view(&session).tracks().is_empty());
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_b);

    // Subcase C: an unmapped jumper-group pad on a neighboring footprint belonging to a different
    // net touches the island -> conflicting-net check skips that island without blocking other nets.
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
    let left = header(&mut session, 0, -20_000_000, 0);
    let right = header(&mut session, 1, 20_000_000, 0);
    let neighbor = header(&mut session, 8, 0, 25_000_000);
    let aux = header(&mut session, 9, 40_000_000, 25_000_000);
    // Net A: left.1 <-> right.1; Net B: left.3 <-> right.3; Net C: neighbor.1 <-> aux.1
    for (a, b, pin_a, pin_b) in [(&left.0, &right.0, "1", "1"), (&left.0, &right.0, "3", "3"), (&neighbor.0, &aux.0, "1", "1")] {
        session
            .apply(
                CONNECT_PINS,
                &json!({"from":{"symbol":a,"terminal":pin_a},"to":{"symbol":b,"terminal":pin_b},"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    session.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    let board = view(&session).target.board;
    let mut project = session.snapshot().unwrap().as_ref().clone();
    {
        let b = Arc::make_mut(&mut project.board);
        let neighbor_fp = b.footprints().iter().find(|f| format!("footprint-{}", f.id) == neighbor.1).unwrap().clone();
        b.assignments.get_mut(&neighbor_fp.component).unwrap().mapping.remove("2");
        for fp in &mut b.footprints {
            if fp.id == neighbor_fp.id
                && let Some(mapping) = &mut fp.mapping
            {
                mapping.remove("2");
            }
        }
        let key = neighbor_fp.key().unwrap();
        let def = Arc::make_mut(b.definitions.get_mut(&key).unwrap());
        def.format = crate::board::definition::USER_ARTWORK_FORMAT.to_owned();
        def.jumper_groups = vec![Group { id: "jg-12".into(), pads: vec!["1".into(), "2".into()] }];
    }
    session.open_snapshot(Arc::new(project));
    let layers = copper_layers(&session);
    let left_p1 = pad_center(&session, &left.1, "1");
    let right_p1 = pad_center(&session, &right.1, "1");
    let neighbor_p2 = pad_center(&session, &neighbor.1, "2");
    let left_p3 = pad_center(&session, &left.1, "3");
    let right_p3 = pad_center(&session, &right.1, "3");
    // Route Net A from left.1 to right.1, and tap a shorting track around to neighbor's unmapped
    // jumper pad "2" (Net C) from the side so it does not pass through neighbor's pad "1".
    let tap = Point { x_nm: 5_000_000, y_nm: left_p1.y_nm };
    let elbow = Point { x_nm: 5_000_000, y_nm: neighbor_p2.y_nm };
    route(&mut session, layers[0], &[left_p1, right_p1]).unwrap();
    // Inject the shorting segments directly into the board snapshot (routing command refuses shorts).
    let mut project = session.snapshot().unwrap().as_ref().clone();
    let width_nm = view(&session).tracks()[0].width_nm;
    let b = Arc::make_mut(&mut project.board);
    b.tracks.push(Track { id: Uuid::from_u128(0xc0ff), locked: false, layer: layers[0], width_nm, start: tap, end: elbow });
    b.tracks.push(Track { id: Uuid::from_u128(0xc100), locked: false, layer: layers[0], width_nm, start: elbow, end: neighbor_p2 });
    b.tracks.sort_by_key(|t| t.id);
    session.open_snapshot(Arc::new(project));
    // Route valid Net B from left.3 to right.3 on Back layer.
    route(&mut session, layers[1], &[left_p3, right_p3]).unwrap();
    let net_b_track = view(&session).tracks().iter().find(|t| t.layer == layers[1]).unwrap().id;
    let retained: Vec<_> = view(&session).tracks().iter().filter(|t| t.id != net_b_track).cloned().collect();
    assert_eq!(retained.len(), 3);

    let mut args = json!({"board":board,"footprint":right.1,"expected_revision":session.revision(),"dry_run":true});
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    let groups = preview["removed_by_net"].as_array().unwrap();
    assert_eq!(groups.len(), 1, "island touching neighbor's conflicting jumper pad must be skipped: {preview}");
    assert_eq!(groups[0]["tracks"], json!([net_b_track]));
    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(view(&session).tracks(), retained);
}

/// Locking only a shared trunk leaves `lock_blocked` empty when the selected arm detaches;
/// locking both the trunk and the arm blames only the arm lock in `lock_blocked`.
#[test]
fn unroute_part_lock_blocked_distinguishes_blocking_lock_from_shared_trunk_lock() {
    let TwoNets { mut session, mut args, tee_net, middle_pad, tee_other_pads, trunk, arm, branch_via, junction_via, .. } = two_nets();
    session.apply(SET_COPPER_LOCKED, &json!({"board":args["board"],"tracks":[trunk],"locked":true,"expected_revision":session.revision()})).unwrap();
    args["expected_revision"] = json!(session.revision());
    args["dry_run"] = json!(true);
    let trunk_only = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(trunk_only["kept_by_net"], json!([{"net":tee_net,"name":"ACCEPTED","tracks":[trunk],"vias":[junction_via]}]));
    assert_eq!(trunk_only["lock_blocked"], json!([]));

    session.apply(SET_COPPER_LOCKED, &json!({"board":args["board"],"tracks":[arm],"locked":true,"expected_revision":session.revision()})).unwrap();
    args["expected_revision"] = json!(session.revision());
    let both_locked = session.execute(UNROUTE_PART, &args).unwrap();
    let mut kept_tracks = vec![trunk, arm];
    kept_tracks.sort_unstable();
    let mut kept_vias = vec![branch_via, junction_via];
    kept_vias.sort_unstable();
    assert_eq!(both_locked["kept_by_net"], json!([{"net":tee_net,"name":"ACCEPTED","tracks":kept_tracks,"vias":kept_vias}]));
    assert_eq!(
        both_locked["lock_blocked"],
        json!([{
            "net": tee_net,
            "name": "ACCEPTED",
            "pads": [middle_pad],
            "locked_tracks": [arm],
            "locked_vias": [],
            "connected_pads": tee_other_pads,
        }])
    );
}

/// A locked via on a single-segment arm prevents detaching that pad and is called out in
/// `lock_blocked` while other nets still unroute; splitting the arm at the locked via lets
/// the pad-side segment detach cleanly with `lock_blocked` empty and the locked via kept.
#[test]
fn unroute_part_locked_via_reports_blocked_detach_and_clears_when_pad_side_detaches() {
    // Subcase A: locked via sits on the single-segment arm -> pad cannot detach.
    let TwoNets { mut session, mut args, tee_net, second_net, middle_pad, tee_other_pads, trunk, arm, branch_via, junction_via, second, .. } =
        two_nets();
    session
        .apply(SET_COPPER_LOCKED, &json!({"board":args["board"],"vias":[branch_via],"locked":true,"expected_revision":session.revision()}))
        .unwrap();

    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let revision = session.revision();
    args["expected_revision"] = json!(revision);
    args["dry_run"] = json!(true);
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    let removed_groups = preview["removed_by_net"].as_array().unwrap();
    assert_eq!(removed_groups.len(), 1);
    assert_eq!(removed_groups[0]["net"], json!(second_net));
    assert_eq!(removed_groups[0]["tracks"], json!(second));
    let mut kept_tracks = vec![trunk, arm];
    kept_tracks.sort_unstable();
    let mut kept_vias = vec![branch_via, junction_via];
    kept_vias.sort_unstable();
    assert_eq!(preview["kept_by_net"], json!([{"net":tee_net,"name":"ACCEPTED","tracks":kept_tracks,"vias":kept_vias}]));
    assert_eq!(
        preview["lock_blocked"],
        json!([{
            "net": tee_net,
            "name": "ACCEPTED",
            "pads": [middle_pad],
            "locked_tracks": [],
            "locked_vias": [branch_via],
            "connected_pads": tee_other_pads,
        }])
    );
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);

    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
    assert_eq!(applied["lock_blocked"], preview["lock_blocked"]);
    assert_eq!(session.revision(), revision + 1);
    assert!(view(&session).tracks().iter().any(|t| t.id == arm));
    assert!(view(&session).vias().iter().any(|v| v.id == branch_via && v.locked));
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);

    // Subcase B: split the arm at the locked via -> pad-side segment detaches, so `lock_blocked` is empty.
    let front = copper_layers(&session)[0];
    let arm_track = view(&session).tracks().iter().find(|t| t.id == arm).unwrap().clone();
    let (tip, junction) = if arm_track.start.y_nm > arm_track.end.y_nm { (arm_track.start, arm_track.end) } else { (arm_track.end, arm_track.start) };
    let via_at = view(&session).vias().iter().find(|v| v.id == branch_via).unwrap().at;
    session.apply(DELETE_TRACKS, &json!({"board":args["board"],"tracks":[arm],"expected_revision":session.revision()})).unwrap();
    route(&mut session, front, &[tip, via_at]).unwrap();
    let pad_seg = view(&session).tracks().iter().find(|t| t.start == tip || t.end == tip).unwrap().id;
    route(&mut session, front, &[via_at, junction]).unwrap();
    let far_seg =
        view(&session).tracks().iter().find(|t| (t.start == via_at && t.end == junction) || (t.start == junction && t.end == via_at)).unwrap().id;

    let before_b = encode_documents(session.snapshot().unwrap()).unwrap();
    let revision_b = session.revision();
    args["expected_revision"] = json!(revision_b);
    args["dry_run"] = json!(true);
    let preview_b = session.execute(UNROUTE_PART, &args).unwrap();
    let removed_b = preview_b["removed_by_net"].as_array().unwrap();
    assert_eq!(removed_b.len(), 2);
    let group_b = |net| removed_b.iter().find(|group| group["net"] == json!(net)).unwrap();
    assert_eq!(group_b(tee_net), &json!({"net":tee_net,"name":"ACCEPTED","tracks":[pad_seg],"vias":[]}));
    assert_eq!(group_b(second_net)["tracks"], json!(second));
    let mut kept_tracks_b = vec![trunk, far_seg];
    kept_tracks_b.sort_unstable();
    assert_eq!(preview_b["kept_by_net"], json!([{"net":tee_net,"name":"ACCEPTED","tracks":kept_tracks_b,"vias":kept_vias}]));
    assert_eq!(preview_b["lock_blocked"], json!([]));
    args["dry_run"] = json!(false);
    let applied_b = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied_b["removed_by_net"], preview_b["removed_by_net"]);
    assert_eq!(applied_b["kept_by_net"], preview_b["kept_by_net"]);
    assert_eq!(applied_b["lock_blocked"], json!([]));
    assert_eq!(session.revision(), revision_b + 1);
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_b);
}

/// Lock-blocked diagnosis and kept-by-net collection stay cooperatively bounded per step.
#[test]
fn unroute_part_lock_blocked_cooperative_step_work_is_bounded() {
    let TwoNets { mut session, mut args, tee_net, second_net, middle_pad, tee_other_pads, trunk, arm, branch_via, junction_via, second, .. } =
        two_nets();
    session
        .apply(
            SET_COPPER_LOCKED,
            &json!({"board":args["board"],"tracks":[arm],"vias":[branch_via],"locked":true,"expected_revision":session.revision()}),
        )
        .unwrap();
    for i in 0..16_i64 {
        header(&mut session, 10 + i, -120_000_000 + (i % 8) * 15_000_000, -120_000_000 + (i / 8) * 25_000_000);
    }
    args["expected_revision"] = json!(session.revision());
    args["dry_run"] = json!(true);
    PLAN_ITEMS.with(|count| count.set(0));
    CANDIDATE_ITEMS.with(|count| count.set(0));
    let mut job = session.prepare_copper_edit(UNROUTE_PART, &args).unwrap();
    let mut steps = 0usize;
    loop {
        let plan_before = PLAN_ITEMS.with(Cell::get);
        let cand_before = CANDIDATE_ITEMS.with(Cell::get);
        let done = job.step(1);
        steps += 1;
        assert!(PLAN_ITEMS.with(Cell::get) - plan_before <= 1);
        assert!(CANDIDATE_ITEMS.with(Cell::get) - cand_before <= 1);
        if done {
            break;
        }
    }
    assert!(steps > 100);
    let (_, report) = session.commit_copper_edit_with_report(job.take_result().unwrap().unwrap()).unwrap();
    let report = report.unwrap();
    assert_eq!(report["removed_by_net"].as_array().unwrap().len(), 1);
    assert_eq!(report["removed_by_net"][0]["net"], second_net);
    assert_eq!(report["removed_by_net"][0]["tracks"], json!(second));
    let mut kept_tracks = vec![trunk, arm];
    kept_tracks.sort_unstable();
    let mut kept_vias = vec![branch_via, junction_via];
    kept_vias.sort_unstable();
    assert_eq!(report["kept_by_net"], json!([{"net":tee_net,"name":"ACCEPTED","tracks":kept_tracks,"vias":kept_vias}]));
    assert_eq!(
        report["lock_blocked"],
        json!([{
            "net": tee_net,
            "name": "ACCEPTED",
            "pads": [middle_pad],
            "locked_tracks": [arm],
            "locked_vias": [branch_via],
            "connected_pads": tee_other_pads,
        }])
    );
}

/// Already-protected anchors (such as a chain of locked trunk segments between retained pads)
/// still yield once per check in reserve_paths so step(1) never scans them synchronously.
#[test]
fn unroute_part_reserve_paths_yields_on_already_protected_anchors() {
    let TwoNets { mut session, mut args, tee_net, trunk, arm, .. } = two_nets();
    let front = copper_layers(&session)[0];
    let trunk_track = view(&session).tracks().iter().find(|t| t.id == trunk).unwrap().clone();
    let arm_track = view(&session).tracks().iter().find(|t| t.id == arm).unwrap().clone();
    let junction = if arm_track.start.y_nm < arm_track.end.y_nm { arm_track.start } else { arm_track.end };
    session.apply(DELETE_TRACKS, &json!({"board":args["board"],"tracks":[trunk],"expected_revision":session.revision()})).unwrap();
    // Replace the trunk with a chain of 64 locked segments from start through junction to end.
    let (a, b) = (trunk_track.start, trunk_track.end);
    let mut points = Vec::with_capacity(65);
    for i in 0..=32_i64 {
        points.push(Point { x_nm: a.x_nm + (junction.x_nm - a.x_nm) * i / 32, y_nm: a.y_nm });
    }
    for i in 1..=32_i64 {
        points.push(Point { x_nm: junction.x_nm + (b.x_nm - junction.x_nm) * i / 32, y_nm: a.y_nm });
    }
    let before_ids: BTreeSet<Uuid> = view(&session).tracks().iter().map(|t| t.id).collect();
    route(&mut session, front, &points).unwrap();
    let chain: Vec<Uuid> = view(&session).tracks().iter().map(|t| t.id).filter(|id| !before_ids.contains(id)).collect();
    assert_eq!(chain.len(), 64);
    session.apply(SET_COPPER_LOCKED, &json!({"board":args["board"],"tracks":chain,"locked":true,"expected_revision":session.revision()})).unwrap();
    args["expected_revision"] = json!(session.revision());
    args["dry_run"] = json!(true);
    RESERVE_CHECKS.with(|count| count.set(0));
    let mut job = session.prepare_copper_edit(UNROUTE_PART, &args).unwrap();
    loop {
        let before = RESERVE_CHECKS.with(Cell::get);
        let done = job.step(1);
        assert!(RESERVE_CHECKS.with(Cell::get) - before <= 1, "one step checked several reserve_paths anchors");
        if done {
            break;
        }
    }
    // 64 locked trunk segments plus the retained end pad are checked along the path and again as anchors.
    assert!(RESERVE_CHECKS.with(Cell::get) >= 128);
    let (_, report) = session.commit_copper_edit_with_report(job.take_result().unwrap().unwrap()).unwrap();
    let report = report.unwrap();
    let kept = report["kept_by_net"].as_array().unwrap().iter().find(|g| g["net"] == json!(tee_net)).unwrap();
    let kept_tracks = kept["tracks"].as_array().unwrap();
    assert!(chain.iter().all(|id| kept_tracks.contains(&json!(id))));
}

/// Net-tie bridge contact validation respects via spans: a locked unassigned L3-L4 blind via
/// beneath an L1 bridge does not touch the bridge and allows unrouting its L4 feeder arm in
/// preview and apply, while a through via touching the L1 bridge refuses both preview and apply.
#[test]
fn unroute_part_net_tie_validation_respects_via_span() {
    use crate::board::{
        definition::USER_ARTWORK_FORMAT,
        pad_groups::Group,
        rules::SET_RULES,
        user_artwork::{Artwork, CopperOwner, LayerRef, LocalSide},
    };
    use crate::library_graphics::{Fill, Geometry, Graphic};

    for touching_bridge in [false, true] {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board": true})).unwrap();
        session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 4, "expected_revision": session.revision()})).unwrap();
        let headers: Vec<_> =
            [(0, 0), (20_000_000, 0)].into_iter().enumerate().map(|(index, (x, y))| header(&mut session, index as i64, x, y)).collect();
        session
            .apply(
                CONNECT_PINS,
                &json!({
                    "from": {"symbol": headers[0].0, "terminal": "1"},
                    "to": {"symbol": headers[1].0, "terminal": "1"},
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
        session.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision": session.revision()})).unwrap();

        let point = |x_nm, y_nm| Point { x_nm, y_nm };
        let mut project = session.snapshot().unwrap();
        let board_ref = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
        let key = board_ref.footprints()[0].key().unwrap();
        let definition = Arc::make_mut(board_ref.definitions.get_mut(&key).unwrap());
        definition.format = USER_ARTWORK_FORMAT.to_owned();
        definition.net_ties = vec![Group { id: "bridge".into(), pads: vec!["1".into(), "2".into()] }];
        definition.layer_artwork.push(Artwork::Shape {
            layer: LayerRef::Copper { side: LocalSide::Mounting, owner: CopperOwner::NetTie { id: "bridge".into() } },
            shape: Graphic {
                geometry: Geometry::Rectangle { min: point(-100_000, -5_600_000), max: point(3_500_000, -4_560_000) },
                stroke_nm: 0,
                fill: Fill::Solid,
            },
        });
        session.open_snapshot(project);

        let board = view(&session).target.board;
        let mut rules = view(&session).effective_rules().values;
        rules.clearance_nm = 0;
        session.apply(SET_RULES, &json!({"board": board, "rules": rules, "expected_revision": session.revision()})).unwrap();

        let layers = crate::board::track::copper_stack(session.project().unwrap());
        assert_eq!(layers.len(), 4);
        let [_, _, l3, l4] = [layers[0], layers[1], layers[2], layers[3]];

        let (tie_fp, pad1) = {
            let board_view = view(&session);
            let fp = board_view.footprint(&headers[0].1).unwrap();
            let pad1 = fp.pads.iter().find(|pad| pad.number == "1").unwrap().center;
            (fp.id, pad1)
        };
        let under_bridge = point(3_000_000, -5_080_000);
        let elbow = point(under_bridge.x_nm, pad1.y_nm);
        route(&mut session, l4, &[pad1, elbow, under_bridge]).unwrap();
        let mut arm_tracks: Vec<_> = view(&session).tracks().iter().map(|track| track.id).collect();
        arm_tracks.sort_unstable();
        assert_eq!(arm_tracks.len(), 2);

        let mut add_via = json!({
            "board": board,
            "at": under_bridge,
            "via_diameter_nm": 600_000,
            "via_drill_nm": 300_000,
            "expected_revision": session.revision(),
        });
        if !touching_bridge {
            add_via["span"] = json!({"start": l3, "end": l4});
        }
        session.apply(ADD_VIA, &add_via).unwrap();
        let locked_via = view(&session).vias()[0].id;
        session
            .apply(SET_COPPER_LOCKED, &json!({"board": board, "vias": [locked_via], "locked": true, "expected_revision": session.revision()}))
            .unwrap();

        let before = session.snapshot().unwrap();
        let before_bytes = encode_documents(before.clone()).unwrap();
        let revision = session.revision();
        let mut args = json!({"board": board, "footprint": tie_fp, "expected_revision": revision, "dry_run": true});

        if touching_bridge {
            for dry_run in [true, false] {
                args["dry_run"] = json!(dry_run);
                let error = session.execute(UNROUTE_PART, &args).unwrap_err();
                assert!(error.to_string().contains("unauthorized contact with net tie"), "{error}");
            }
            assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
            assert_eq!(session.revision(), revision);
        } else {
            let preview = session.execute(UNROUTE_PART, &args).unwrap();
            assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);
            assert_eq!(session.revision(), revision);
            let removed = preview["removed_by_net"].as_array().unwrap();
            assert_eq!(removed.len(), 1);
            assert_eq!(removed[0]["tracks"], json!(arm_tracks));
            assert_eq!(removed[0]["vias"], json!([]));
            let kept = preview["kept_by_net"].as_array().unwrap();
            assert_eq!(kept.len(), 1);
            assert_eq!(kept[0]["tracks"], json!([]));
            assert_eq!(kept[0]["vias"], json!([locked_via]));

            args["dry_run"] = json!(false);
            let applied = session.execute(UNROUTE_PART, &args).unwrap();
            assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
            assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
            assert_eq!(applied["lock_blocked"], preview["lock_blocked"]);
            assert!(view(&session).tracks().is_empty());
            assert_eq!(view(&session).vias().len(), 1);
            assert_eq!(view(&session).vias()[0].id, locked_via);

            session.apply("edit.undo", &json!({})).unwrap();
            assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);
        }
    }
}

/// At a single XY on a four-layer board, a locked L1-L2 blind via and a locked L4 track end
/// are separate electrical contacts. When a shorter remote path reserves them, a longer bypass
/// through the selected pad returning transversely at that XY on L4 must be preserved; with a
/// through via at that XY joining both layers, the same bypass is cut as a single-junction arm.
#[test]
fn unroute_part_one_junction_respects_via_span_on_four_layer_bypass() {
    use crate::board::rules::SET_RULES;

    for through_control in [false, true] {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board": true})).unwrap();
        session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 4, "expected_revision": session.revision()})).unwrap();
        let headers: Vec<_> = [(0, -25_000_000), (10_000_000, 20_000_000)]
            .into_iter()
            .enumerate()
            .map(|(index, (x, y))| header(&mut session, index as i64, x, y))
            .collect();
        let board = view(&session).target.board;
        // Face selected header's pin 1 toward the common junction without crossing pins 2..6.
        let transform = json!({
            "board": board,
            "footprint": headers[0].1,
            "x_nm": 0,
            "y_nm": -25_000_000,
            "rotation": 180,
            "expected_revision": session.revision(),
        });
        session.apply(SET_FOOTPRINT_TRANSFORM, &transform).unwrap();
        session
            .apply(
                CONNECT_PINS,
                &json!({
                    "from": {"symbol": headers[0].0, "terminal": "1"},
                    "to": {"symbol": headers[1].0, "terminal": "1"},
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
        session.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision": session.revision()})).unwrap();

        let mut rules = view(&session).effective_rules().values;
        rules.clearance_nm = 0;
        session.apply(SET_RULES, &json!({"board": board, "rules": rules, "expected_revision": session.revision()})).unwrap();

        let layers = crate::board::track::copper_stack(session.project().unwrap());
        assert_eq!(layers.len(), 4);
        let [l1, l2, _, l4] = [layers[0], layers[1], layers[2], layers[3]];
        let point = |x_nm, y_nm| Point { x_nm, y_nm };
        let sel_pad = view(&session).footprint(&headers[0].1).unwrap().pads.into_iter().find(|p| p.number == "1").unwrap().center;
        let other_pad = view(&session).footprint(&headers[1].1).unwrap().pads.into_iter().find(|p| p.number == "1").unwrap().center;
        let common = point(sel_pad.x_nm, 0);
        let remote = point(other_pad.x_nm, 0);

        // Locked via at `common`: L1-L2 blind via in the regression case, through via in control.
        let mut add_common_via = json!({
            "board": board,
            "at": common,
            "via_diameter_nm": 600_000,
            "via_drill_nm": 300_000,
            "expected_revision": session.revision(),
        });
        if !through_control {
            add_common_via["span"] = json!({"start": l1, "end": l2});
        }
        session.apply(ADD_VIA, &add_common_via).unwrap();
        let common_via = view(&session).vias()[0].id;

        // Remote through via joining L1 and L4 on the shorter reserved path.
        session
            .apply(
                ADD_VIA,
                &json!({
                    "board": board,
                    "at": remote,
                    "via_diameter_nm": 600_000,
                    "via_drill_nm": 300_000,
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();

        // Shorter reserved path: other_pad -> remote (L1), remote -> common (L1), and locked remote -> common (L4).
        route(&mut session, l1, &[other_pad, remote]).unwrap();
        route(&mut session, l1, &[remote, common]).unwrap();
        let before_l4: BTreeSet<_> = view(&session).tracks().iter().map(|t| t.id).collect();
        route(&mut session, l4, &[remote, common]).unwrap();
        let locked_l4 = view(&session).tracks().iter().find(|t| !before_l4.contains(&t.id)).unwrap().id;
        let lock = json!({"board": board, "tracks": [locked_l4], "vias": [common_via], "locked": true, "expected_revision": session.revision()});
        session.apply(SET_COPPER_LOCKED, &lock).unwrap();

        let reserved_tracks: Vec<_> = view(&session).tracks().iter().map(|t| t.id).collect();
        let reserved_vias: Vec<_> = view(&session).vias().iter().map(|v| v.id).collect();

        // Longer bypass through `sel_pad`, leaving `common` transversely on L1 and returning transversely on L4.
        let bypass_y = -4_000_000;
        let detour_x = common.x_nm - 4_000_000;
        route(&mut session, l1, &[common, point(common.x_nm, bypass_y), point(detour_x, bypass_y), point(detour_x, sel_pad.y_nm), sel_pad]).unwrap();
        route(&mut session, l4, &[sel_pad, common]).unwrap();

        let mut bypass_tracks: Vec<_> = view(&session).tracks().iter().map(|t| t.id).filter(|id| !reserved_tracks.contains(id)).collect();
        bypass_tracks.sort_unstable();
        assert_eq!(bypass_tracks.len(), 5);

        let before_bytes = encode_documents(session.snapshot().unwrap()).unwrap();
        let revision = session.revision();
        let mut args = json!({"board": board, "footprint": headers[0].1, "expected_revision": revision, "dry_run": true});
        let preview = session.execute(UNROUTE_PART, &args).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);
        assert_eq!(session.revision(), revision);

        args["dry_run"] = json!(false);
        let applied = session.execute(UNROUTE_PART, &args).unwrap();
        assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
        assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
        assert_eq!(applied["lock_blocked"], preview["lock_blocked"]);

        if through_control {
            let removed = applied["removed_by_net"].as_array().unwrap();
            assert_eq!(removed.len(), 1);
            assert_eq!(removed[0]["tracks"], json!(bypass_tracks));
            assert_eq!(removed[0]["vias"], json!([]));
            let mut remaining_tracks: Vec<_> = view(&session).tracks().iter().map(|t| t.id).collect();
            remaining_tracks.sort_unstable();
            let mut expected_reserved = reserved_tracks.clone();
            expected_reserved.sort_unstable();
            assert_eq!(remaining_tracks, expected_reserved);
            assert_eq!(view(&session).vias().len(), reserved_vias.len());
        } else {
            assert_eq!(applied["removed_by_net"], json!([]));
            let kept = applied["kept_by_net"].as_array().unwrap();
            assert_eq!(kept.len(), 1);
            let kept_tracks = kept[0]["tracks"].as_array().unwrap();
            assert!(bypass_tracks.iter().all(|id| kept_tracks.contains(&json!(id))));
            assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_bytes);
        }
    }
}

fn import_standalone_session(source: &str) -> Session {
    let project = crate::kicad_import::board::import_standalone("Standalone", source, &mut |_| None).unwrap().project;
    let mut session = Session::default();
    session.open_snapshot(project);
    session
}

#[test]
fn unroute_part_removes_unlocked_continuation_past_locked_pad_and_scopes_lock_blocked() {
    let source = r#"(kicad_pcb (version 20260206)
        (net 1 "joined")
        (footprint "Original:Test" (layer "F.Cu") (at 0 0) (property "Reference" "R1")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (footprint "Original:Test" (layer "F.Cu") (at 10 0) (property "Reference" "U1")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined"))
            (pad "2" smd circle (at 10 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (segment (start 0 0) (end 10 0) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start 10 0) (end 20 0) (width 0.25) (layer "F.Cu") (net 1)))"#;
    let mut session = import_standalone_session(source);
    let board = view(&session);
    let target = board.target.board;
    let r1 = board.footprints().find(|part| part.reference == "R1").unwrap().id;
    let u1 = board.footprints().find(|part| part.reference == "U1").unwrap().id;
    let locked_track = board.tracks().iter().find(|t| t.start.x_nm == 0).unwrap().id;
    let unlocked_track = board.tracks().iter().find(|t| t.start.x_nm == 10_000_000).unwrap().id;
    let net = board.project().board.local_nets.copper(locked_track).unwrap();
    let lock = json!({"board": target, "tracks": [locked_track], "locked": true, "expected_revision": session.revision()});
    session.apply(SET_COPPER_LOCKED, &lock).unwrap();

    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let rev = session.revision();
    let mut args = json!({"board": target, "footprint": u1, "expected_revision": rev, "dry_run": true});
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(session.revision(), rev);
    assert_eq!(preview["removed_by_net"], json!([{"net": net, "name": "joined", "tracks": [unlocked_track], "vias": []}]));
    assert_eq!(preview["kept_by_net"], json!([{"net": net, "name": "joined", "tracks": [locked_track], "vias": []}]));
    assert_eq!(
        preview["lock_blocked"],
        json!([{
            "net": net,
            "name": "joined",
            "pads": ["1"],
            "locked_tracks": [locked_track],
            "locked_vias": [],
            "connected_pads": [{"footprint": r1, "pad": "1"}],
        }])
    );

    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
    assert_eq!(applied["lock_blocked"], preview["lock_blocked"]);
    assert_eq!(view(&session).tracks().iter().map(|t| t.id).collect::<Vec<_>>(), vec![locked_track]);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

#[test]
fn unroute_part_removes_unlocked_back_arm_on_tht_pad_with_locked_front_track() {
    let source = r#"(kicad_pcb (version 20260206)
        (net 1 "joined")
        (footprint "Original:Test" (layer "F.Cu") (at 0 0) (property "Reference" "R1")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (footprint "Original:Test" (layer "F.Cu") (at 10 0) (property "Reference" "U1")
            (pad "1" thru_hole circle (at 0 0) (size 1.2 1.2) (drill 0.5) (layers "*.Cu") (net "joined")))
        (segment (start 0 0) (end 10 0) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start 10 0) (end 18 0) (width 0.25) (layer "B.Cu") (net 1)))"#;
    let mut session = import_standalone_session(source);
    let board = view(&session);
    let target = board.target.board;
    let r1 = board.footprints().find(|part| part.reference == "R1").unwrap().id;
    let u1 = board.footprints().find(|part| part.reference == "U1").unwrap().id;
    let front_track = board.tracks().iter().find(|t| t.start.x_nm == 0).unwrap().id;
    let back_track = board.tracks().iter().find(|t| t.start.x_nm == 10_000_000).unwrap().id;
    let net = board.project().board.local_nets.copper(front_track).unwrap();
    let lock = json!({"board": target, "tracks": [front_track], "locked": true, "expected_revision": session.revision()});
    session.apply(SET_COPPER_LOCKED, &lock).unwrap();

    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let rev = session.revision();
    let mut args = json!({"board": target, "footprint": u1, "expected_revision": rev, "dry_run": true});
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(session.revision(), rev);
    assert_eq!(preview["removed_by_net"], json!([{"net": net, "name": "joined", "tracks": [back_track], "vias": []}]));
    assert_eq!(preview["kept_by_net"], json!([{"net": net, "name": "joined", "tracks": [front_track], "vias": []}]));
    assert_eq!(
        preview["lock_blocked"],
        json!([{
            "net": net,
            "name": "joined",
            "pads": ["1"],
            "locked_tracks": [front_track],
            "locked_vias": [],
            "connected_pads": [{"footprint": r1, "pad": "1"}],
        }])
    );

    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
    assert_eq!(applied["lock_blocked"], preview["lock_blocked"]);
    assert_eq!(view(&session).tracks().iter().map(|t| t.id).collect::<Vec<_>>(), vec![front_track]);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

#[test]
fn unroute_part_removes_unlocked_arm_from_selected_pad_on_retained_trunk() {
    check_trunk_exit("0", false);
    check_trunk_exit("0.2", false);
    check_trunk_exit("0.2", true);
}

/// Check arm removal from `U1` pad `1` on a retained horizontal trunk at Y offset `y` (mm).
/// When `split` is true, breaks the outgoing arm into a reversed pad-interior segment plus an
/// exterior segment to confirm the junction site stays fixed; expects the arm removed, the trunk
/// kept, and `lock_blocked` empty.
fn check_trunk_exit(y: &str, split: bool) {
    // Reversing a segment with both endpoints inside the land must not move the junction.
    let exit = if split { "0.5" } else { y };
    let stub = if split { format!(r#"(segment (start 10 {exit}) (end 10 {y}) (width 0.25) (layer "F.Cu") (net 1))"#) } else { String::new() };
    let source = format!(
        r#"(kicad_pcb (version 20260206)
        (net 1 "joined")
        (footprint "Original:Test" (layer "F.Cu") (at 0 {y}) (property "Reference" "R1")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (footprint "Original:Test" (layer "F.Cu") (at 20 {y}) (property "Reference" "R2")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (footprint "Original:Test" (layer "F.Cu") (at 10 0) (property "Reference" "U1")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined"))
            (pad "2" smd circle (at 0 8) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (segment (start 0 {y}) (end 20 {y}) (width 0.25) (layer "F.Cu") (net 1))
        {stub}
        (segment (start 10 {exit}) (end 10 8) (width 0.25) (layer "F.Cu") (net 1)))"#
    );
    let mut session = import_standalone_session(&source);
    let board = view(&session);
    let target = board.target.board;
    let u1 = board.footprints().find(|part| part.reference == "U1").unwrap().id;
    let trunk = board.tracks().iter().find(|t| t.start.x_nm == 0).unwrap().id;
    let mut arm: Vec<_> = board.tracks().iter().filter(|t| t.id != trunk).map(|t| t.id).collect();
    arm.sort_unstable();
    assert_eq!(arm.len(), if split { 2 } else { 1 });
    let net = board.project().board.local_nets.copper(trunk).unwrap();

    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let rev = session.revision();
    let mut args = json!({"board": target, "footprint": u1, "expected_revision": rev, "dry_run": true});
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(session.revision(), rev);
    assert_eq!(preview["removed_by_net"], json!([{"net": net, "name": "joined", "tracks": arm, "vias": []}]));
    assert_eq!(preview["kept_by_net"], json!([{"net": net, "name": "joined", "tracks": [trunk], "vias": []}]));
    assert_eq!(preview["lock_blocked"], json!([]));

    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
    assert_eq!(applied["lock_blocked"], json!([]));
    assert_eq!(view(&session).tracks().iter().map(|t| t.id).collect::<Vec<_>>(), vec![trunk]);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

#[test]
fn unroute_part_keeps_two_site_bypass_between_selected_pads_on_retained_trunk() {
    let source = r#"(kicad_pcb (version 20260206)
        (net 1 "joined")
        (footprint "Original:Test" (layer "F.Cu") (at 0 0) (property "Reference" "R1")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (footprint "Original:Test" (layer "F.Cu") (at 20 0) (property "Reference" "R2")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (footprint "Original:Test" (layer "F.Cu") (at 6 0) (property "Reference" "U1")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined"))
            (pad "2" smd circle (at 8 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (segment (start 0 0) (end 20 0) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start 6 0) (end 6 6) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start 6 6) (end 14 6) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start 14 6) (end 14 0) (width 0.25) (layer "F.Cu") (net 1)))"#;
    let mut session = import_standalone_session(source);
    let board = view(&session);
    let target = board.target.board;
    let u1 = board.footprints().find(|part| part.reference == "U1").unwrap().id;
    let mut all_tracks: Vec<_> = board.tracks().iter().map(|t| t.id).collect();
    all_tracks.sort_unstable();
    assert_eq!(all_tracks.len(), 4);
    let net = board.project().board.local_nets.copper(all_tracks[0]).unwrap();

    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let rev = session.revision();
    let mut args = json!({"board": target, "footprint": u1, "expected_revision": rev, "dry_run": true});
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(session.revision(), rev);
    assert_eq!(preview["removed_by_net"], json!([]));
    assert_eq!(preview["kept_by_net"], json!([{"net": net, "name": "joined", "tracks": all_tracks, "vias": []}]));
    assert_eq!(preview["lock_blocked"], json!([]));

    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], json!([]));
    assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
    assert_eq!(applied["lock_blocked"], json!([]));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(session.revision(), rev);
}

/// Verify that an unlocked `F.Cu` continuation past a dual-layer locked THT pad on `U1` is
/// removed across centered, shared-endpoint, and disjoint off-center contacts, for both unified
/// and split-land pad stacks, while both locked incoming tracks stay and only pad `1` is
/// reported in `lock_blocked`.
#[test]
fn unroute_part_removes_unlocked_continuation_past_dual_layer_locked_tht_pad() {
    check_dual_layer_continuation("10", "10", false);
    for split in [false, true] {
        check_dual_layer_continuation("9.6", "9.6", split);
        check_dual_layer_continuation("9.6", "10", split);
    }
}

/// Check dual-layer locked continuation handling on `U1` pad `1`, where both locked incoming
/// tracks end at X coordinate `site` (mm) and the unlocked `F.Cu` outgoing arm starts at `exit`
/// (mm). When `split` is true, overrides the opposite-layer land so `split_lands` emits two
/// projections sharing the plated drill; expects the arm removed, both locked tracks kept, and
/// `lock_blocked` scoped to pad `1`.
fn check_dual_layer_continuation(site: &str, exit: &str, split: bool) {
    let source = format!(
        r#"(kicad_pcb (version 20260206)
        (net 1 "joined")
        (footprint "Original:Test" (layer "F.Cu") (at 0 0) (property "Reference" "R1")
            (pad "1" thru_hole circle (at 0 0) (size 1.2 1.2) (drill 0.5) (layers "*.Cu") (net "joined")))
        (footprint "Original:Test" (layer "F.Cu") (at 10 0) (property "Reference" "U1")
            (pad "1" thru_hole circle (at 0 0) (size 1.2 1.2) (drill 0.5) (layers "*.Cu") (net "joined"))
            (pad "2" smd circle (at 10 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (segment (start 0 0) (end {site} 0) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start 0 0) (end {site} 0) (width 0.25) (layer "B.Cu") (net 1))
        (segment (start {exit} 0) (end 20 0) (width 0.25) (layer "F.Cu") (net 1)))"#
    );
    let mut session = import_standalone_session(&source);
    let board = view(&session);
    let target = board.target.board;
    let r1 = board.footprints().find(|part| part.reference == "R1").unwrap().id;
    let u1 = board.footprints().find(|part| part.reference == "U1").unwrap().id;
    let mut locked_tracks: Vec<_> = board.tracks().iter().filter(|t| t.start.x_nm == 0).map(|t| t.id).collect();
    locked_tracks.sort_unstable();
    assert_eq!(locked_tracks.len(), 2);
    let unlocked_track = board.tracks().iter().find(|t| t.end.x_nm == 20_000_000).unwrap().id;
    let net = board.project().board.local_nets.copper(unlocked_track).unwrap();
    if split {
        let mut pad = board.pad_properties(&u1, "1").unwrap().effective.clone();
        let geometry = LandGeometry { width_nm: 1_400_000, height_nm: 1_400_000, rotation: 0, shape: PadShape::Circle, corner_radius_nm: 0 };
        let land = OffsetLand { geometry, offset: Point { x_nm: 0, y_nm: 0 } };
        pad.pad_stack = Some(Box::new(PadStack {
            copper: vec![CopperOverride { layer: CopperSelector::Opposite, feature: LayerFeature::Shape { land } }],
            ..PadStack::default()
        }));
        let set_pad = json!({"footprint": u1, "pad": "1", "properties": pad, "expected_revision": session.revision()});
        session.apply(SET_PAD_PROPERTIES, &set_pad).unwrap();
        let pad = view(&session).footprint(&u1).unwrap().pads.into_iter().find(|p| p.number == "1").unwrap();
        let lands: Vec<_> = crate::board::track::split_lands(&u1, pad).collect();
        assert_eq!(lands.len(), 2);
        assert!(lands[0].round_drill.is_some());
        assert_eq!(lands[0].round_drill, lands[1].round_drill);
    }
    let lock = json!({"board": target, "tracks": locked_tracks, "locked": true, "expected_revision": session.revision()});
    session.apply(SET_COPPER_LOCKED, &lock).unwrap();

    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let rev = session.revision();
    let mut args = json!({"board": target, "footprint": u1, "expected_revision": rev, "dry_run": true});
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(session.revision(), rev);
    assert_eq!(preview["removed_by_net"], json!([{"net": net, "name": "joined", "tracks": [unlocked_track], "vias": []}]));
    assert_eq!(preview["kept_by_net"], json!([{"net": net, "name": "joined", "tracks": locked_tracks, "vias": []}]));
    assert_eq!(
        preview["lock_blocked"],
        json!([{
            "net": net,
            "name": "joined",
            "pads": ["1"],
            "locked_tracks": locked_tracks,
            "locked_vias": [],
            "connected_pads": [{"footprint": r1, "pad": "1"}],
        }])
    );

    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
    assert_eq!(applied["lock_blocked"], preview["lock_blocked"]);
    let mut remaining: Vec<_> = view(&session).tracks().iter().map(|t| t.id).collect();
    remaining.sort_unstable();
    assert_eq!(remaining, locked_tracks);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

#[test]
fn unroute_part_removes_unlocked_arm_from_selected_tht_pad_on_dual_layer_trunks() {
    let source = r#"(kicad_pcb (version 20260206)
        (net 1 "joined")
        (footprint "Original:Test" (layer "F.Cu") (at 0 0) (property "Reference" "R1")
            (pad "1" thru_hole circle (at 0 0) (size 1.2 1.2) (drill 0.5) (layers "*.Cu") (net "joined")))
        (footprint "Original:Test" (layer "F.Cu") (at 20 0) (property "Reference" "R2")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (footprint "Original:Test" (layer "B.Cu") (at 24 0) (property "Reference" "R3")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "B.Cu") (net "joined")))
        (footprint "Original:Test" (layer "F.Cu") (at 10 0) (property "Reference" "U1")
            (pad "1" thru_hole circle (at 0 0) (size 1.2 1.2) (drill 0.5) (layers "*.Cu") (net "joined"))
            (pad "2" smd circle (at 0 8) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (segment (start 0 0) (end 20 0) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start 0 0) (end 24 0) (width 0.25) (layer "B.Cu") (net 1))
        (segment (start 10 0) (end 10 8) (width 0.25) (layer "F.Cu") (net 1)))"#;
    let mut session = import_standalone_session(source);
    let board = view(&session);
    let target = board.target.board;
    let u1 = board.footprints().find(|part| part.reference == "U1").unwrap().id;
    let mut trunks: Vec<_> = board.tracks().iter().filter(|t| t.start.x_nm == 0).map(|t| t.id).collect();
    trunks.sort_unstable();
    assert_eq!(trunks.len(), 2);
    let arm = board.tracks().iter().find(|t| !trunks.contains(&t.id)).unwrap().id;
    let net = board.project().board.local_nets.copper(arm).unwrap();

    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let rev = session.revision();
    let mut args = json!({"board": target, "footprint": u1, "expected_revision": rev, "dry_run": true});
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(session.revision(), rev);
    assert_eq!(preview["removed_by_net"], json!([{"net": net, "name": "joined", "tracks": [arm], "vias": []}]));
    assert_eq!(preview["kept_by_net"], json!([{"net": net, "name": "joined", "tracks": trunks, "vias": []}]));
    assert_eq!(preview["lock_blocked"], json!([]));

    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
    assert_eq!(applied["lock_blocked"], json!([]));
    let mut remaining: Vec<_> = view(&session).tracks().iter().map(|t| t.id).collect();
    remaining.sort_unstable();
    assert_eq!(remaining, trunks);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

#[test]
fn unroute_part_keeps_four_layer_bypass_at_selected_smd_pad() {
    let source = r#"(kicad_pcb (version 20260206)
        (layers (0 "F.Cu" signal) (4 "In1.Cu" signal) (6 "In2.Cu" signal) (2 "B.Cu" signal))
        (net 1 "joined")
        (footprint "Original:Test" (layer "F.Cu") (at 0 0) (property "Reference" "R1")
            (pad "1" thru_hole circle (at 0 0) (size 1.2 1.2) (drill 0.5) (layers "*.Cu") (net "joined")))
        (footprint "Original:Test" (layer "F.Cu") (at 10 0) (property "Reference" "U1")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (segment (start 0 0) (end 10 0) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start 0 0) (end 10 0) (width 0.25) (layer "B.Cu") (net 1))
        (segment (start 10 0) (end 10 6) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start 10 6) (end 10 0) (width 0.25) (layer "B.Cu") (net 1)))"#;
    let mut session = import_standalone_session(source);
    let board = view(&session);
    let target = board.target.board;
    let r1 = board.footprints().find(|part| part.reference == "R1").unwrap().id;
    let u1 = board.footprints().find(|part| part.reference == "U1").unwrap().id;
    let mut locked_tracks: Vec<_> = board.tracks().iter().filter(|t| t.start.x_nm == 0).map(|t| t.id).collect();
    locked_tracks.sort_unstable();
    assert_eq!(locked_tracks.len(), 2);
    let mut all_tracks: Vec<_> = board.tracks().iter().map(|t| t.id).collect();
    all_tracks.sort_unstable();
    assert_eq!(all_tracks.len(), 4);
    let net = board.project().board.local_nets.copper(all_tracks[0]).unwrap();
    let via_at = board.tracks().iter().find(|t| t.start.x_nm == 10_000_000 && t.end.y_nm != 0).unwrap().end;
    let add_via = json!({
        "board": target,
        "at": via_at,
        "via_diameter_nm": 600_000,
        "via_drill_nm": 300_000,
        "expected_revision": session.revision(),
    });
    session.apply(ADD_VIA, &add_via).unwrap();
    let bypass_via = view(&session).vias()[0].id;
    let lock = json!({"board": target, "tracks": locked_tracks, "locked": true, "expected_revision": session.revision()});
    session.apply(SET_COPPER_LOCKED, &lock).unwrap();

    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let rev = session.revision();
    let mut args = json!({"board": target, "footprint": u1, "expected_revision": rev, "dry_run": true});
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(session.revision(), rev);
    assert_eq!(preview["removed_by_net"], json!([]));
    assert_eq!(preview["kept_by_net"], json!([{"net": net, "name": "joined", "tracks": all_tracks, "vias": [bypass_via]}]));
    assert_eq!(
        preview["lock_blocked"],
        json!([{
            "net": net,
            "name": "joined",
            "pads": ["1"],
            "locked_tracks": locked_tracks,
            "locked_vias": [],
            "connected_pads": [{"footprint": r1, "pad": "1"}],
        }])
    );

    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], json!([]));
    assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
    assert_eq!(applied["lock_blocked"], preview["lock_blocked"]);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(session.revision(), rev);
}

#[test]
fn unroute_part_keeps_parallel_route_at_offset_land_center() {
    let source = r#"(kicad_pcb (version 20260206)
        (net 1 "joined")
        (footprint "Original:Test" (layer "F.Cu") (at 0 0) (property "Reference" "R1")
            (pad "1" thru_hole circle (at 0 0) (size 1.2 1.2) (drill 0.5) (layers "*.Cu") (net "joined")))
        (footprint "Original:Test" (layer "F.Cu") (at 1 -5) (property "Reference" "R2")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (footprint "Original:Test" (layer "F.Cu") (at 1 5) (property "Reference" "R3")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (footprint "Original:Test" (layer "F.Cu") (at 5 0) (property "Reference" "U1")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (segment (start 1 -5) (end 1 5) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start 0 0) (end 1 -5) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start 1 0) (end 5 0) (width 0.25) (layer "B.Cu") (net 1))
        (segment (start 5 0) (end 1 0) (width 0.25) (layer "F.Cu") (net 1)))"#;
    let mut session = import_standalone_session(source);
    let board = view(&session);
    let target = board.target.board;
    let r1 = board.footprints().find(|part| part.reference == "R1").unwrap().id;
    let u1 = board.footprints().find(|part| part.reference == "U1").unwrap().id;
    let mut pad = board.pad_properties(&r1, "1").unwrap().effective.clone();
    let geometry = LandGeometry { width_nm: 3_200_000, height_nm: 1_200_000, rotation: 0, shape: PadShape::Rectangle, corner_radius_nm: 0 };
    let land = OffsetLand { geometry, offset: Point { x_nm: 1_000_000, y_nm: 0 } };
    pad.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride { layer: CopperSelector::Opposite, feature: LayerFeature::Shape { land } }],
        ..PadStack::default()
    }));
    let set_pad = json!({"footprint": r1, "pad": "1", "properties": pad, "expected_revision": session.revision()});
    session.apply(SET_PAD_PROPERTIES, &set_pad).unwrap();
    let add_via = json!({
        "board": target,
        "at": Point { x_nm: 5_000_000, y_nm: 0 },
        "via_diameter_nm": 600_000,
        "via_drill_nm": 300_000,
        "expected_revision": session.revision(),
    });
    session.apply(ADD_VIA, &add_via).unwrap();

    let board = view(&session);
    let mut all_tracks: Vec<_> = board.tracks().iter().map(|t| t.id).collect();
    all_tracks.sort_unstable();
    assert_eq!(all_tracks.len(), 4);
    let via_id = board.vias()[0].id;
    let net = board.project().board.local_nets.copper(all_tracks[0]).unwrap();

    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let rev = session.revision();
    let mut args = json!({"board": target, "footprint": u1, "expected_revision": rev, "dry_run": true});
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(session.revision(), rev);
    assert_eq!(preview["removed_by_net"], json!([]));
    assert_eq!(preview["kept_by_net"], json!([{"net": net, "name": "joined", "tracks": all_tracks, "vias": [via_id]}]));
    assert_eq!(preview["lock_blocked"], json!([]));

    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], json!([]));
    assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
    assert_eq!(applied["lock_blocked"], json!([]));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(session.revision(), rev);
}

#[test]
fn unroute_part_removes_single_edge_arm_off_horizontal_trunk_centerline() {
    let source = r#"(kicad_pcb (version 20260206)
        (net 1 "joined")
        (footprint "Original:Test" (layer "F.Cu") (at 0 0) (property "Reference" "R1")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (footprint "Original:Test" (layer "F.Cu") (at 20 0) (property "Reference" "R2")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (footprint "Original:Test" (layer "F.Cu") (at 10 8) (property "Reference" "U1")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (segment (start 0 0) (end 20 0) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start 10 8) (end 10 0.05) (width 0.25) (layer "F.Cu") (net 1)))"#;
    let mut session = import_standalone_session(source);
    let board = view(&session);
    let target = board.target.board;
    let u1 = board.footprints().find(|part| part.reference == "U1").unwrap().id;
    let trunk = board.tracks().iter().find(|t| t.start.x_nm == 0).unwrap().id;
    let arm = board.tracks().iter().find(|t| t.start.x_nm == 10_000_000).unwrap().id;
    let net = board.project().board.local_nets.copper(trunk).unwrap();

    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let rev = session.revision();
    let mut args = json!({"board": target, "footprint": u1, "expected_revision": rev, "dry_run": true});
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(session.revision(), rev);
    assert_eq!(preview["removed_by_net"], json!([{"net": net, "name": "joined", "tracks": [arm], "vias": []}]));
    assert_eq!(preview["kept_by_net"], json!([{"net": net, "name": "joined", "tracks": [trunk], "vias": []}]));
    assert_eq!(preview["lock_blocked"], json!([]));

    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
    assert_eq!(applied["lock_blocked"], json!([]));
    assert_eq!(view(&session).tracks().iter().map(|t| t.id).collect::<Vec<_>>(), vec![trunk]);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

#[test]
fn unroute_part_removes_single_edge_arm_on_angled_trunk_rounded_join() {
    let source = r#"(kicad_pcb (version 20260206)
        (net 1 "joined")
        (footprint "Original:Test" (layer "F.Cu") (at 0 0) (property "Reference" "R1")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (footprint "Original:Test" (layer "F.Cu") (at 10 3.333333) (property "Reference" "R2")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (footprint "Original:Test" (layer "F.Cu") (at 5 8) (property "Reference" "U1")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (segment (start 0 0) (end 10 3.333333) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start 5 8) (end 5 1.666667) (width 0.25) (layer "F.Cu") (net 1)))"#;
    let mut session = import_standalone_session(source);
    let board = view(&session);
    let target = board.target.board;
    let u1 = board.footprints().find(|part| part.reference == "U1").unwrap().id;
    let trunk = board.tracks().iter().find(|t| t.start.x_nm == 0).unwrap().id;
    let arm = board.tracks().iter().find(|t| t.start.x_nm == 5_000_000).unwrap().id;
    let net = board.project().board.local_nets.copper(trunk).unwrap();

    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let rev = session.revision();
    let mut args = json!({"board": target, "footprint": u1, "expected_revision": rev, "dry_run": true});
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(session.revision(), rev);
    assert_eq!(preview["removed_by_net"], json!([{"net": net, "name": "joined", "tracks": [arm], "vias": []}]));
    assert_eq!(preview["kept_by_net"], json!([{"net": net, "name": "joined", "tracks": [trunk], "vias": []}]));
    assert_eq!(preview["lock_blocked"], json!([]));

    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
    assert_eq!(applied["lock_blocked"], json!([]));
    assert_eq!(view(&session).tracks().iter().map(|t| t.id).collect::<Vec<_>>(), vec![trunk]);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

#[test]
fn unroute_part_removes_unlocked_continuation_past_off_center_locked_pad() {
    check_off_center_continuation("9.6", "10", false);
}

#[test]
fn unroute_part_removes_continuation_with_overlapping_caps_inside_selected_pad() {
    check_off_center_continuation("9.9", "10", false);
    check_pad_exit("9.9", "10", false, 10, 10);
    check_pad_exit("9.9", "10", false, 15, 5);
}

#[test]
fn unroute_part_cap_junction_requires_a_gap_and_a_contained_landing() {
    let point = |x_nm| Point { x_nm, y_nm: 0 };
    let land = PadContour::capsule(point(0), point(0), 600_000.);
    let layer = Uuid::from_u128(2);
    let track = |start, end| Track { id: Uuid::from_u128(1), locked: false, layer, width_nm: 250_000, start: point(start), end: point(end) };
    let trunk = track(-100_000, -10_000_000);
    let arm = track(10_000_000, 0);
    assert_eq!(cap_junction(&trunk, &arm, &land), Some(arm.end));
    assert_eq!(cap_junction(&arm, &trunk, &land), Some(trunk.start));
    let parallel = Track { start: Point { x_nm: -100_000, y_nm: 100_000 }, end: Point { x_nm: -10_000_000, y_nm: 100_000 }, ..trunk.clone() };
    assert_eq!(cap_junction(&trunk, &parallel, &land), None);
    assert_eq!(cap_junction(&trunk, &track(-200_000, 10_000_000), &land), None);
    assert_eq!(cap_junction(&track(-10_000_000, 400_000), &track(500_000, 10_000_000), &land), None);
}

#[test]
fn unroute_part_removes_continuation_sharing_off_center_locked_endpoint() {
    check_off_center_continuation("9.6", "9.6", false);
    check_off_center_continuation("10.4", "10.4", false);
}

#[test]
fn unroute_part_removes_continuation_at_off_center_locked_via() {
    check_off_center_continuation("9.6", "9.6", true);
    check_off_center_continuation("9.6", "10", true);
}

/// Delegate to `check_pad_exit` for a horizontal continuation to `U1` pad `2` at `(20, 0)` mm,
/// with locked incoming track ending at `locked_end`, unlocked arm starting at `arm_start`, and
/// an optional locked via at `locked_end` when `with_via` is true.
fn check_off_center_continuation(locked_end: &str, arm_start: &str, with_via: bool) {
    check_pad_exit(locked_end, arm_start, with_via, 20, 0);
}

/// Check continuation removal from `U1` pad `1` to pad `2` at `(x, y)` mm when a locked incoming
/// track ends at X coordinate `locked_end` (mm) and the unlocked outgoing track starts at
/// `arm_start` (mm). When `with_via` is true, also places and locks a via at the locked track's
/// end; expects the outgoing arm removed, locked copper retained, and `lock_blocked` scoped to
/// pad `1`.
fn check_pad_exit(locked_end: &str, arm_start: &str, with_via: bool, x: i32, y: i32) {
    let dx = x - 10;
    let source = format!(
        r#"(kicad_pcb (version 20260206)
        (net 1 "joined")
        (footprint "Original:Test" (layer "F.Cu") (at 0 0) (property "Reference" "R1")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (footprint "Original:Test" (layer "F.Cu") (at 10 0) (property "Reference" "U1")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined"))
            (pad "2" smd circle (at {dx} {y}) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (segment (start 0 0) (end {locked_end} 0) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start {arm_start} 0) (end {x} {y}) (width 0.25) (layer "F.Cu") (net 1)))"#
    );
    let mut session = import_standalone_session(&source);
    let board = view(&session);
    let target = board.target.board;
    let r1 = board.footprints().find(|part| part.reference == "R1").unwrap().id;
    let u1 = board.footprints().find(|part| part.reference == "U1").unwrap().id;
    let locked_track = board.tracks().iter().find(|t| t.start.x_nm == 0).unwrap().id;
    let unlocked_track = board.tracks().iter().find(|t| t.id != locked_track).unwrap().id;
    let net = board.project().board.local_nets.copper(locked_track).unwrap();
    let mut locked_vias = Vec::new();
    if with_via {
        let at = board.tracks().iter().find(|t| t.id == locked_track).unwrap().end;
        let add = json!({"board":target,"at":at,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":session.revision()});
        session.apply(ADD_VIA, &add).unwrap();
        locked_vias.push(view(&session).vias()[0].id);
    }
    let mut lock = json!({"board": target, "tracks": [locked_track], "locked": true, "expected_revision": session.revision()});
    if !locked_vias.is_empty() {
        lock["vias"] = json!(locked_vias);
    }
    session.apply(SET_COPPER_LOCKED, &lock).unwrap();

    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let rev = session.revision();
    let mut args = json!({"board": target, "footprint": u1, "expected_revision": rev, "dry_run": true});
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(session.revision(), rev);
    assert_eq!(preview["removed_by_net"], json!([{"net": net, "name": "joined", "tracks": [unlocked_track], "vias": []}]));
    assert_eq!(preview["kept_by_net"], json!([{"net": net, "name": "joined", "tracks": [locked_track], "vias": locked_vias}]));
    assert_eq!(
        preview["lock_blocked"],
        json!([{
            "net": net,
            "name": "joined",
            "pads": ["1"],
            "locked_tracks": [locked_track],
            "locked_vias": locked_vias,
            "connected_pads": [{"footprint": r1, "pad": "1"}],
        }])
    );

    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
    assert_eq!(applied["lock_blocked"], preview["lock_blocked"]);
    assert_eq!(view(&session).tracks().iter().map(|t| t.id).collect::<Vec<_>>(), vec![locked_track]);
    assert_eq!(view(&session).vias().iter().map(|v| v.id).collect::<Vec<_>>(), locked_vias);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// Verify that an unlocked arm meeting locked copper at a single interior site inside `U1` pad
/// `1` is removed across combinations of locked track, locked via, and segment orientations,
/// while the locked copper stays and `lock_blocked` reports pad `1`.
#[test]
fn unroute_part_removes_arm_from_interior_junction_inside_selected_pad() {
    for (reverse_arm, reverse_trunk) in [(false, false), (true, false), (false, true)] {
        check_interior_pad_junction(true, false, reverse_arm, reverse_trunk);
    }
    for reverse_arm in [false, true] {
        check_interior_pad_junction(false, true, reverse_arm, false);
        check_interior_pad_junction(true, true, reverse_arm, false);
    }
}

/// Check removal of an unlocked outgoing arm from `U1` pad `1` when it meets locked copper at
/// `(10, 0.2)` mm inside the pad. `with_track` and `with_via` select which locked items sit at
/// that site, while `reverse_arm` and `reverse_trunk` flip the respective segment endpoint
/// orders; expects the outgoing arm removed, locked copper retained, and `lock_blocked` scoped
/// to pad `1` (listing `R1` in `connected_pads` only when `with_track` is true).
fn check_interior_pad_junction(with_track: bool, with_via: bool, reverse_arm: bool, reverse_trunk: bool) {
    let incoming = if !with_track {
        ""
    } else if reverse_trunk {
        r#"(segment (start 10 0.2) (end 0 0.2) (width 0.25) (layer "F.Cu") (net 1))"#
    } else {
        r#"(segment (start 0 0.2) (end 10 0.2) (width 0.25) (layer "F.Cu") (net 1))"#
    };
    let outgoing = if reverse_arm {
        r#"(segment (start 10 10) (end 10 0) (width 0.25) (layer "F.Cu") (net 1))"#
    } else {
        r#"(segment (start 10 0) (end 10 10) (width 0.25) (layer "F.Cu") (net 1))"#
    };
    let source = format!(
        r#"(kicad_pcb (version 20260206)
        (net 1 "joined")
        (footprint "Original:Test" (layer "F.Cu") (at 0 0.2) (property "Reference" "R1")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (footprint "Original:Test" (layer "F.Cu") (at 10 0) (property "Reference" "U1")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined"))
            (pad "2" smd circle (at 0 10) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        {incoming}
        {outgoing})"#
    );
    let mut session = import_standalone_session(&source);
    let board = view(&session);
    let target = board.target.board;
    let r1 = board.footprints().find(|part| part.reference == "R1").unwrap().id;
    let u1 = board.footprints().find(|part| part.reference == "U1").unwrap().id;
    let locked_tracks: Vec<_> = board.tracks().iter().filter(|t| t.start.x_nm == 0 || t.end.x_nm == 0).map(|t| t.id).collect();
    assert_eq!(locked_tracks.len(), usize::from(with_track));
    let unlocked_track = board.tracks().iter().find(|t| !locked_tracks.contains(&t.id)).unwrap().id;
    let net = board.project().board.local_nets.copper(unlocked_track).unwrap();
    let mut locked_vias = Vec::new();
    if with_via {
        let add = json!({
            "board": target,
            "at": Point { x_nm: 10_000_000, y_nm: 200_000 },
            "via_diameter_nm": 600_000,
            "via_drill_nm": 300_000,
            "expected_revision": session.revision(),
        });
        session.apply(ADD_VIA, &add).unwrap();
        locked_vias.push(view(&session).vias()[0].id);
    }
    let mut lock = json!({"board": target, "locked": true, "expected_revision": session.revision()});
    if !locked_tracks.is_empty() {
        lock["tracks"] = json!(locked_tracks);
    }
    if !locked_vias.is_empty() {
        lock["vias"] = json!(locked_vias);
    }
    session.apply(SET_COPPER_LOCKED, &lock).unwrap();

    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let rev = session.revision();
    let mut args = json!({"board": target, "footprint": u1, "expected_revision": rev, "dry_run": true});
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(session.revision(), rev);
    assert_eq!(preview["removed_by_net"], json!([{"net": net, "name": "joined", "tracks": [unlocked_track], "vias": []}]));
    assert_eq!(preview["kept_by_net"], json!([{"net": net, "name": "joined", "tracks": locked_tracks, "vias": locked_vias}]));
    let connected_pads = if with_track { json!([{"footprint": r1, "pad": "1"}]) } else { json!([]) };
    assert_eq!(
        preview["lock_blocked"],
        json!([{
            "net": net,
            "name": "joined",
            "pads": ["1"],
            "locked_tracks": locked_tracks,
            "locked_vias": locked_vias,
            "connected_pads": connected_pads,
        }])
    );

    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
    assert_eq!(applied["lock_blocked"], preview["lock_blocked"]);
    assert_eq!(view(&session).tracks().iter().map(|t| t.id).collect::<Vec<_>>(), locked_tracks);
    assert_eq!(view(&session).vias().iter().map(|v| v.id).collect::<Vec<_>>(), locked_vias);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// Verify that an unlocked arm crossing an off-center retained trunk inside `U1` pad `1` is
/// removed for both segment endpoint orientations while the shared trunk stays and
/// `lock_blocked` remains empty.
#[test]
fn unroute_part_removes_arm_crossing_through_trunk_inside_selected_pad() {
    for reverse_arm in [false, true] {
        let outgoing = if reverse_arm {
            r#"(segment (start 10 10) (end 10 0) (width 0.25) (layer "F.Cu") (net 1))"#
        } else {
            r#"(segment (start 10 0) (end 10 10) (width 0.25) (layer "F.Cu") (net 1))"#
        };
        let source = format!(
            r#"(kicad_pcb (version 20260206)
            (net 1 "joined")
            (footprint "Original:Test" (layer "F.Cu") (at 0 0.2) (property "Reference" "R1")
                (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
            (footprint "Original:Test" (layer "F.Cu") (at 20 0.2) (property "Reference" "R2")
                (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
            (footprint "Original:Test" (layer "F.Cu") (at 10 0) (property "Reference" "U1")
                (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined"))
                (pad "2" smd circle (at 0 10) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
            (segment (start 0 0.2) (end 20 0.2) (width 0.25) (layer "F.Cu") (net 1))
            {outgoing})"#
        );
        let mut session = import_standalone_session(&source);
        let board = view(&session);
        let target = board.target.board;
        let u1 = board.footprints().find(|part| part.reference == "U1").unwrap().id;
        let trunk = board.tracks().iter().find(|t| t.start.x_nm == 0).unwrap().id;
        let arm = board.tracks().iter().find(|t| t.id != trunk).unwrap().id;
        let net = board.project().board.local_nets.copper(trunk).unwrap();

        let before = encode_documents(session.snapshot().unwrap()).unwrap();
        let rev = session.revision();
        let mut args = json!({"board": target, "footprint": u1, "expected_revision": rev, "dry_run": true});
        let preview = session.execute(UNROUTE_PART, &args).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
        assert_eq!(session.revision(), rev);
        assert_eq!(preview["removed_by_net"], json!([{"net": net, "name": "joined", "tracks": [arm], "vias": []}]));
        assert_eq!(preview["kept_by_net"], json!([{"net": net, "name": "joined", "tracks": [trunk], "vias": []}]));
        assert_eq!(preview["lock_blocked"], json!([]));

        args["dry_run"] = json!(false);
        let applied = session.execute(UNROUTE_PART, &args).unwrap();
        assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
        assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
        assert_eq!(applied["lock_blocked"], json!([]));
        assert_eq!(view(&session).tracks().iter().map(|t| t.id).collect::<Vec<_>>(), vec![trunk]);
        session.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    }
}

#[test]
fn unroute_part_keeps_arm_touching_distinct_interior_sites_in_selected_pad() {
    let source = r#"(kicad_pcb (version 20260206)
        (net 1 "joined")
        (footprint "Original:Test" (layer "F.Cu") (at 0 0.2) (property "Reference" "R1")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (footprint "Original:Test" (layer "F.Cu") (at 10 0) (property "Reference" "U1")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined"))
            (pad "2" smd circle (at 0 10) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (segment (start 0 0.2) (end 10 0.2) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start 10 -0.4) (end 10 10) (width 0.25) (layer "F.Cu") (net 1)))"#;
    let mut session = import_standalone_session(source);
    let board = view(&session);
    let target = board.target.board;
    let u1 = board.footprints().find(|part| part.reference == "U1").unwrap().id;
    let locked_track = board.tracks().iter().find(|t| t.start.x_nm == 0).unwrap().id;
    let mut all_tracks: Vec<_> = board.tracks().iter().map(|t| t.id).collect();
    all_tracks.sort_unstable();
    let net = board.project().board.local_nets.copper(locked_track).unwrap();
    let add = json!({
        "board": target,
        "at": Point { x_nm: 10_000_000, y_nm: -350_000 },
        "via_diameter_nm": 600_000,
        "via_drill_nm": 300_000,
        "expected_revision": session.revision(),
    });
    session.apply(ADD_VIA, &add).unwrap();
    let locked_via = view(&session).vias()[0].id;
    let lock = json!({
        "board": target,
        "tracks": [locked_track],
        "vias": [locked_via],
        "locked": true,
        "expected_revision": session.revision(),
    });
    session.apply(SET_COPPER_LOCKED, &lock).unwrap();

    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let rev = session.revision();
    let mut args = json!({"board": target, "footprint": u1, "expected_revision": rev, "dry_run": true});
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(session.revision(), rev);
    assert_eq!(preview["removed_by_net"], json!([]));
    assert_eq!(preview["kept_by_net"], json!([{"net": net, "name": "joined", "tracks": all_tracks, "vias": [locked_via]}]));

    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], json!([]));
    assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(session.revision(), rev);
}

#[test]
fn unroute_part_transverse_helpers_reject_overlaps_and_outside_crossings() {
    let pt = |x_nm, y_nm| Point { x_nm, y_nm };
    let land = PadContour::capsule(pt(10_000_000, 0), pt(10_000_000, 0), 600_000.);
    let layer = Uuid::from_u128(2);
    let seg = |start, end| Track { id: Uuid::from_u128(1), locked: false, layer, width_nm: 250_000, start, end };
    let incoming = seg(pt(0, 200_000), pt(10_000_000, 200_000));
    let arm = seg(pt(10_000_000, 0), pt(10_000_000, 10_000_000));
    let arm_rev = seg(pt(10_000_000, 10_000_000), pt(10_000_000, 0));
    assert_eq!(branch_site(&incoming, &arm), Some(pt(10_000_000, 200_000)));
    assert_eq!(branch_site(&incoming, &arm_rev), Some(pt(10_000_000, 200_000)));
    assert_eq!(branch_site(&arm, &incoming), Some(pt(10_000_000, 200_000)));
    // Parallel / collinear overlap must be rejected.
    let overlap = seg(pt(9_800_000, 200_000), pt(20_000_000, 200_000));
    assert_eq!(branch_site(&incoming, &overlap), None);
    assert_eq!(landing_crossing(&incoming, &overlap, &land), None);
    // Crossing inside land is certified; crossing outside land is rejected.
    let through = seg(pt(0, 200_000), pt(20_000_000, 200_000));
    assert_eq!(branch_site(&through, &arm), None);
    assert_eq!(landing_crossing(&through, &arm, &land), Some(pt(10_000_000, 200_000)));
    let outside = seg(pt(0, 2_000_000), pt(20_000_000, 2_000_000));
    assert_eq!(landing_crossing(&outside, &arm, &land), None);
}

/// Verify that an automatic unlocked via attached to a surviving selected-pad landing stays even
/// when it does not touch the locked track directly, while the outgoing unlocked track and an
/// automatic via on a non-landing selected pad are removed.
#[test]
fn unroute_part_preserves_automatic_via_on_surviving_landing() {
    let source = r#"(kicad_pcb (version 20260206)
        (net 1 "joined")
        (footprint "Original:Test" (layer "F.Cu") (at 0 0) (property "Reference" "R1")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (footprint "Original:Test" (layer "F.Cu") (at 10 0) (property "Reference" "U1")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined"))
            (pad "2" smd circle (at 10 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (segment (start 0 0) (end 9.6 0) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start 10.4 0) (end 20 0) (width 0.25) (layer "F.Cu") (net 1)))"#;
    let mut session = import_standalone_session(source);
    let board = view(&session);
    let target = board.target.board;
    let r1 = board.footprints().find(|part| part.reference == "R1").unwrap().id;
    let u1 = board.footprints().find(|part| part.reference == "U1").unwrap().id;
    let locked_track = board.tracks().iter().find(|t| t.start.x_nm == 0).unwrap().id;
    let unlocked_track = board.tracks().iter().find(|t| t.id != locked_track).unwrap().id;
    let net = board.project().board.local_nets.copper(locked_track).unwrap();
    let add_landing_via = json!({
        "board": target,
        "at": Point { x_nm: 10_400_000, y_nm: 0 },
        "via_diameter_nm": 600_000,
        "via_drill_nm": 300_000,
        "expected_revision": session.revision(),
    });
    session.apply(ADD_VIA, &add_landing_via).unwrap();
    let landing_via = view(&session).vias()[0].id;
    let add_detached_via = json!({
        "board": target,
        "at": Point { x_nm: 20_000_000, y_nm: 0 },
        "via_diameter_nm": 600_000,
        "via_drill_nm": 300_000,
        "expected_revision": session.revision(),
    });
    session.apply(ADD_VIA, &add_detached_via).unwrap();
    let detached_via = view(&session).vias().iter().find(|v| v.id != landing_via).unwrap().id;
    let lock = json!({"board": target, "tracks": [locked_track], "locked": true, "expected_revision": session.revision()});
    session.apply(SET_COPPER_LOCKED, &lock).unwrap();

    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let rev = session.revision();
    let mut args = json!({"board": target, "footprint": u1, "expected_revision": rev, "dry_run": true});
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(session.revision(), rev);
    assert_eq!(preview["removed_by_net"], json!([{"net": net, "name": "joined", "tracks": [unlocked_track], "vias": [detached_via]}]));
    assert_eq!(preview["kept_by_net"], json!([{"net": net, "name": "joined", "tracks": [locked_track], "vias": [landing_via]}]));
    assert_eq!(
        preview["lock_blocked"],
        json!([{
            "net": net,
            "name": "joined",
            "pads": ["1"],
            "locked_tracks": [locked_track],
            "locked_vias": [],
            "connected_pads": [{"footprint": r1, "pad": "1"}],
        }])
    );

    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
    assert_eq!(applied["lock_blocked"], preview["lock_blocked"]);
    assert_eq!(view(&session).tracks().iter().map(|t| t.id).collect::<Vec<_>>(), vec![locked_track]);
    assert_eq!(view(&session).vias().iter().map(|v| v.id).collect::<Vec<_>>(), vec![landing_via]);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// Verify that landing-attached via retention also applies in the unlocked and trial
/// lock-comparison plans. Tests three topologies with an automatic via straddling `U1` pads `1`
/// and `2` while pad `2` feeds an unlocked track to pad `3`: a direct lock on pad `1` (blocks
/// pads `1` and `2`), a shared trunk across pad `1` with a locked segment (keeps the via even
/// without locks so `lock_blocked` is empty), and a remote locked stub keeping the path through
/// pad `1` (resolved by the blocker trial probe to report pads `1` and `2`).
#[test]
fn unroute_part_preserves_landing_via_in_lock_comparison_plans() {
    for mode in 0..3 {
        let extra_pad = if mode == 1 {
            r#"(footprint "Original:Test" (layer "F.Cu") (at 9.6 10) (property "Reference" "R2")
                (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))"#
        } else {
            ""
        };
        let extra_tracks = if mode == 0 {
            ""
        } else if mode == 1 {
            r#"(segment (start 9.6 0) (end 9.6 10) (width 0.25) (layer "F.Cu") (net 1))"#
        } else {
            r#"(segment (start 9.6 0) (end 9.6 10) (width 0.25) (layer "F.Cu") (net 1))
            (segment (start 9.6 10) (end 9.6 15) (width 0.25) (layer "F.Cu") (net 1))"#
        };
        let source = format!(
            r#"(kicad_pcb (version 20260206)
            (net 1 "joined")
            (footprint "Original:Test" (layer "F.Cu") (at 0 0) (property "Reference" "R1")
                (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
            {extra_pad}
            (footprint "Original:Test" (layer "F.Cu") (at 10 0) (property "Reference" "U1")
                (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined"))
                (pad "2" smd circle (at 1.5 0) (size 1.2 1.2) (layers "F.Cu") (net "joined"))
                (pad "3" smd circle (at 10 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
            (segment (start 0 0) (end 9.6 0) (width 0.25) (layer "F.Cu") (net 1))
            {extra_tracks}
            (segment (start 11.5 0) (end 20 0) (width 0.25) (layer "F.Cu") (net 1)))"#
        );
        let mut session = import_standalone_session(&source);
        let board = view(&session);
        let target = board.target.board;
        let r1 = board.footprints().find(|part| part.reference == "R1").unwrap().id;
        let u1 = board.footprints().find(|part| part.reference == "U1").unwrap().id;
        let outgoing_track = board.tracks().iter().find(|t| t.end.x_nm == 20_000_000).unwrap().id;
        let locked_track = if mode == 2 {
            board.tracks().iter().find(|t| t.end.y_nm == 15_000_000).unwrap().id
        } else {
            board.tracks().iter().find(|t| t.start.x_nm == 0).unwrap().id
        };
        let mut kept_tracks: Vec<_> = board.tracks().iter().filter(|t| t.id != outgoing_track).map(|t| t.id).collect();
        kept_tracks.sort_unstable();
        let net = board.project().board.local_nets.copper(outgoing_track).unwrap();
        let add_via = json!({
            "board": target,
            "at": Point { x_nm: 10_750_000, y_nm: 0 },
            "via_diameter_nm": 600_000,
            "via_drill_nm": 300_000,
            "expected_revision": session.revision(),
        });
        session.apply(ADD_VIA, &add_via).unwrap();
        let landing_via = view(&session).vias()[0].id;
        let lock = json!({"board": target, "tracks": [locked_track], "locked": true, "expected_revision": session.revision()});
        session.apply(SET_COPPER_LOCKED, &lock).unwrap();

        let before = encode_documents(session.snapshot().unwrap()).unwrap();
        let rev = session.revision();
        let mut args = json!({"board": target, "footprint": u1, "expected_revision": rev, "dry_run": true});
        let preview = session.execute(UNROUTE_PART, &args).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
        assert_eq!(session.revision(), rev);
        assert_eq!(preview["removed_by_net"], json!([{"net": net, "name": "joined", "tracks": [outgoing_track], "vias": []}]));
        assert_eq!(preview["kept_by_net"], json!([{"net": net, "name": "joined", "tracks": kept_tracks, "vias": [landing_via]}]));
        let expected_blocked = if mode == 1 {
            json!([])
        } else {
            json!([{
                "net": net,
                "name": "joined",
                "pads": ["1", "2"],
                "locked_tracks": [locked_track],
                "locked_vias": [],
                "connected_pads": [{"footprint": r1, "pad": "1"}],
            }])
        };
        assert_eq!(preview["lock_blocked"], expected_blocked, "mode={mode}");

        args["dry_run"] = json!(false);
        let applied = session.execute(UNROUTE_PART, &args).unwrap();
        assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
        assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
        assert_eq!(applied["lock_blocked"], preview["lock_blocked"]);
        let mut remaining_tracks: Vec<_> = view(&session).tracks().iter().map(|t| t.id).collect();
        remaining_tracks.sort_unstable();
        assert_eq!(remaining_tracks, kept_tracks, "mode={mode}");
        assert_eq!(view(&session).vias().iter().map(|v| v.id).collect::<Vec<_>>(), vec![landing_via], "mode={mode}");
        session.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Another part's fan-out stub (with or without an automatic via) at a retained pad centre,
/// and a third routed pad on the same net, stay untouched and are listed in `kept_by_net`.
#[test]
fn unroute_part_keeps_other_part_fanout_and_stub_at_retained_pad() {
    for (with_via, with_third_pad) in [(true, false), (false, false), (true, true)] {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        let c1 = header(&mut session, 0, -20_000_000, 0);
        let u1 = header(&mut session, 1, 0, 0);
        let u2 = header(&mut session, 2, 20_000_000, 0);
        session
            .apply(
                CONNECT_PINS,
                &json!({"from":{"symbol":c1.0,"terminal":"1"},"to":{"symbol":u1.0,"terminal":"1"},"expected_revision":session.revision()}),
            )
            .unwrap();
        if with_third_pad {
            session
                .apply(
                    CONNECT_PINS,
                    &json!({"from":{"symbol":u1.0,"terminal":"1"},"to":{"symbol":u2.0,"terminal":"1"},"expected_revision":session.revision()}),
                )
                .unwrap();
        }
        session.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
        let board = view(&session).target.board;
        let front = copper_layers(&session)[0];
        let pin = |fp: &str| view(&session).footprint(fp).unwrap().pads.into_iter().find(|p| p.number == "1").unwrap().center;
        let (p_c1, p_u1, p_u2) = (pin(&c1.1), pin(&u1.1), pin(&u2.1));
        let via_pt = Point { x_nm: p_u1.x_nm, y_nm: p_u1.y_nm - 3_000_000 };

        // U1's own fan-out stub (and optional automatic via) plus optional route to U2.
        route(&mut session, front, &[p_u1, via_pt]).unwrap();
        if with_via {
            session.apply(ADD_VIA, &json!({"board":board,"at":via_pt,"expected_revision":session.revision()})).unwrap();
        }
        if with_third_pad {
            route(&mut session, front, &[p_u1, p_u2]).unwrap();
        }
        let mut expected_kept_tracks: Vec<_> = view(&session).tracks().iter().map(|t| t.id).collect();
        expected_kept_tracks.sort_unstable();
        let mut expected_kept_vias: Vec<_> = view(&session).vias().iter().map(|v| v.id).collect();
        expected_kept_vias.sort_unstable();
        let retained_tracks = view(&session).tracks().to_vec();
        let retained_vias = view(&session).vias().to_vec();

        // C1's arm to U1's pad centre.
        route(&mut session, front, &[p_c1, p_u1]).unwrap();
        let t1 = view(&session).tracks().iter().find(|t| !retained_tracks.contains(t)).unwrap().id;

        let before = encode_documents(session.snapshot().unwrap()).unwrap();
        let mut args = json!({"board":board,"footprint":c1.1,"expected_revision":session.revision(),"dry_run":true});
        let preview = session.execute(UNROUTE_PART, &args).unwrap();
        assert_eq!(preview["removed_by_net"].as_array().unwrap().len(), 1);
        assert_eq!(preview["removed_by_net"][0]["tracks"], json!([t1]));
        assert_eq!(preview["removed_by_net"][0]["vias"], json!([]));
        assert_eq!(preview["kept_by_net"].as_array().unwrap().len(), 1);
        assert_eq!(preview["kept_by_net"][0]["tracks"], json!(expected_kept_tracks));
        assert_eq!(preview["kept_by_net"][0]["vias"], json!(expected_kept_vias));
        assert_eq!(preview["lock_blocked"], json!([]));
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);

        args["dry_run"] = json!(false);
        let applied = session.execute(UNROUTE_PART, &args).unwrap();
        assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
        assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
        assert_eq!(applied["lock_blocked"], preview["lock_blocked"]);
        assert_eq!(view(&session).tracks(), retained_tracks);
        assert_eq!(view(&session).vias(), retained_vias);
    }
}

/// A foreign stub and automatic via leaving a retained trunk tee stay untouched when
/// the selected part's arm at the same tee is unrouted.
#[test]
fn unroute_part_keeps_foreign_stub_at_trunk_tee() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
    let a = header(&mut session, 0, -20_000_000, 0);
    let b = header(&mut session, 1, 20_000_000, 0);
    let c1 = header(&mut session, 2, 0, -20_000_000);
    let board = view(&session).target.board;
    session
        .apply(
            SET_FOOTPRINT_TRANSFORM,
            &json!({"board":board,"footprint":c1.1,"x_nm":0,"y_nm":-20_000_000,"rotation":180,"expected_revision":session.revision()}),
        )
        .unwrap();
    for other in [&b.0, &c1.0] {
        session
            .apply(
                CONNECT_PINS,
                &json!({"from":{"symbol":a.0,"terminal":"1"},"to":{"symbol":other,"terminal":"1"},"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    session.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    let front = copper_layers(&session)[0];
    let pin = |fp: &str| view(&session).footprint(fp).unwrap().pads.into_iter().find(|p| p.number == "1").unwrap().center;
    let (p_a, p_b, p_c1) = (pin(&a.1), pin(&b.1), pin(&c1.1));
    let tee = Point { x_nm: p_c1.x_nm, y_nm: p_a.y_nm };
    let stub_end = Point { x_nm: tee.x_nm, y_nm: tee.y_nm + 4_000_000 };

    route(&mut session, front, &[p_a, p_b]).unwrap();
    route(&mut session, front, &[tee, stub_end]).unwrap();
    session.apply(ADD_VIA, &json!({"board":board,"at":stub_end,"expected_revision":session.revision()})).unwrap();
    let mut expected_kept_tracks: Vec<_> = view(&session).tracks().iter().map(|t| t.id).collect();
    expected_kept_tracks.sort_unstable();
    let mut expected_kept_vias: Vec<_> = view(&session).vias().iter().map(|v| v.id).collect();
    expected_kept_vias.sort_unstable();
    let retained_tracks = view(&session).tracks().to_vec();
    let retained_vias = view(&session).vias().to_vec();

    route(&mut session, front, &[p_c1, tee]).unwrap();
    let t1 = view(&session).tracks().iter().find(|t| !retained_tracks.contains(t)).unwrap().id;

    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut args = json!({"board":board,"footprint":c1.1,"expected_revision":session.revision(),"dry_run":true});
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(preview["removed_by_net"][0]["tracks"], json!([t1]));
    assert_eq!(preview["removed_by_net"][0]["vias"], json!([]));
    assert_eq!(preview["kept_by_net"][0]["tracks"], json!(expected_kept_tracks));
    assert_eq!(preview["kept_by_net"][0]["vias"], json!(expected_kept_vias));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);

    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
    assert_eq!(view(&session).tracks(), retained_tracks);
    assert_eq!(view(&session).vias(), retained_vias);
}

/// When the selected part's arm taps the middle of an unlocked stub + automatic via
/// (with no lock, assigned via, or other retained pad anchoring the stub), the whole
/// unlocked branch attached to the retained pad is removed together.
#[test]
fn unroute_part_removes_mid_stub_tap_branch_together() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
    let c1 = header(&mut session, 0, -20_000_000, 0);
    let u1 = header(&mut session, 1, 0, 0);
    session
        .apply(
            CONNECT_PINS,
            &json!({"from":{"symbol":c1.0,"terminal":"1"},"to":{"symbol":u1.0,"terminal":"1"},"expected_revision":session.revision()}),
        )
        .unwrap();
    session.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    let board = view(&session).target.board;
    let front = copper_layers(&session)[0];
    let pin = |fp: &str| view(&session).footprint(fp).unwrap().pads.into_iter().find(|p| p.number == "1").unwrap().center;
    let (p_c1, p_u1) = (pin(&c1.1), pin(&u1.1));
    let stub_end = Point { x_nm: p_u1.x_nm, y_nm: p_u1.y_nm - 6_000_000 };
    let mid = Point { x_nm: p_u1.x_nm, y_nm: p_u1.y_nm - 3_000_000 };

    route(&mut session, front, &[p_u1, stub_end]).unwrap();
    session.apply(ADD_VIA, &json!({"board":board,"at":stub_end,"expected_revision":session.revision()})).unwrap();
    route(&mut session, front, &[p_c1, Point { x_nm: p_c1.x_nm, y_nm: mid.y_nm }, mid]).unwrap();

    let mut all_tracks: Vec<_> = view(&session).tracks().iter().map(|t| t.id).collect();
    all_tracks.sort_unstable();
    let mut all_vias: Vec<_> = view(&session).vias().iter().map(|v| v.id).collect();
    all_vias.sort_unstable();

    let mut args = json!({"board":board,"footprint":c1.1,"expected_revision":session.revision(),"dry_run":true});
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(preview["removed_by_net"][0]["tracks"], json!(all_tracks));
    assert_eq!(preview["removed_by_net"][0]["vias"], json!(all_vias));
    assert_eq!(preview["kept_by_net"], json!([]));

    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
    assert!(view(&session).tracks().is_empty());
    assert!(view(&session).vias().is_empty());
}

/// A foreign B.Cu stub + automatic via meeting the selected part's B.Cu arm at a
/// surviving automatic via on a retained F.Cu trunk tee stay in `kept_by_net`.
#[test]
fn unroute_part_keeps_foreign_back_stub_at_trunk_tee_via() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
    let a = header(&mut session, 0, -20_000_000, 0);
    let b = header(&mut session, 1, 20_000_000, 0);
    let c1 = header(&mut session, 2, 0, -20_000_000);
    let board = view(&session).target.board;
    session
        .apply(
            SET_FOOTPRINT_TRANSFORM,
            &json!({"board":board,"footprint":c1.1,"x_nm":0,"y_nm":-20_000_000,"rotation":180,"expected_revision":session.revision()}),
        )
        .unwrap();
    for other in [&b.0, &c1.0] {
        session
            .apply(
                CONNECT_PINS,
                &json!({"from":{"symbol":a.0,"terminal":"1"},"to":{"symbol":other,"terminal":"1"},"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    session.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    let layers = copper_layers(&session);
    let (front, back) = (layers[0], layers[1]);
    let pin = |fp: &str| view(&session).footprint(fp).unwrap().pads.into_iter().find(|p| p.number == "1").unwrap().center;
    let (p_a, p_b, p_c1) = (pin(&a.1), pin(&b.1), pin(&c1.1));
    let tee = Point { x_nm: p_c1.x_nm, y_nm: p_a.y_nm };
    let stub_end = Point { x_nm: tee.x_nm, y_nm: tee.y_nm + 4_000_000 };

    route(&mut session, front, &[p_a, p_b]).unwrap();
    session.apply(ADD_VIA, &json!({"board":board,"at":tee,"expected_revision":session.revision()})).unwrap();
    route(&mut session, back, &[tee, stub_end]).unwrap();
    session.apply(ADD_VIA, &json!({"board":board,"at":stub_end,"expected_revision":session.revision()})).unwrap();
    let mut expected_kept_tracks: Vec<_> = view(&session).tracks().iter().map(|t| t.id).collect();
    expected_kept_tracks.sort_unstable();
    let mut expected_kept_vias: Vec<_> = view(&session).vias().iter().map(|v| v.id).collect();
    expected_kept_vias.sort_unstable();
    let retained_tracks = view(&session).tracks().to_vec();
    let retained_vias = view(&session).vias().to_vec();

    route(&mut session, back, &[p_c1, tee]).unwrap();
    let t1 = view(&session).tracks().iter().find(|t| !retained_tracks.contains(t)).unwrap().id;

    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut args = json!({"board":board,"footprint":c1.1,"expected_revision":session.revision(),"dry_run":true});
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(preview["removed_by_net"][0]["tracks"], json!([t1]));
    assert_eq!(preview["removed_by_net"][0]["vias"], json!([]));
    assert_eq!(preview["kept_by_net"][0]["tracks"], json!(expected_kept_tracks));
    assert_eq!(preview["kept_by_net"][0]["vias"], json!(expected_kept_vias));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);

    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
    assert_eq!(view(&session).tracks(), retained_tracks);
    assert_eq!(view(&session).vias(), retained_vias);
}

/// A retained F.Cu SMD pad with an automatic via-in-pad keeps the retained part's B.Cu
/// fan-out stub and automatic via when the selected part's B.Cu arm meets that via-in-pad.
#[test]
fn unroute_part_keeps_foreign_back_stub_at_smd_via_in_pad() {
    let source = r#"(kicad_pcb (version 20260206)
        (net 1 "joined")
        (footprint "Original:Test" (layer "B.Cu") (at -10 0) (property "Reference" "C1")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "B.Cu") (net "joined")))
        (footprint "Original:Test" (layer "F.Cu") (at 0 0) (property "Reference" "U1")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (segment (start 0 0) (end 4 0) (width 0.25) (layer "B.Cu") (net 1)))"#;
    let project = crate::kicad_import::board::import_standalone("Standalone", source, &mut |_| None).unwrap().project;
    let mut session = Session::default();
    session.open_snapshot(project);
    let board = view(&session).target.board;
    let back = copper_layers(&session)[1];
    let p_c1 = view(&session).footprints().find(|p| p.reference == "C1").unwrap().pads[0].center;
    let p_u1 = view(&session).footprints().find(|p| p.reference == "U1").unwrap().pads[0].center;
    let stub_end = Point { x_nm: p_u1.x_nm + 4_000_000, y_nm: p_u1.y_nm };
    for at in [p_u1, stub_end] {
        session
            .apply(ADD_VIA, &json!({"board":board,"at":at,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":session.revision()}))
            .unwrap();
    }
    let mut expected_kept_tracks: Vec<_> = view(&session).tracks().iter().map(|t| t.id).collect();
    expected_kept_tracks.sort_unstable();
    let mut expected_kept_vias: Vec<_> = view(&session).vias().iter().map(|v| v.id).collect();
    expected_kept_vias.sort_unstable();
    let retained_tracks = view(&session).tracks().to_vec();
    let retained_vias = view(&session).vias().to_vec();

    route(&mut session, back, &[p_c1, p_u1]).unwrap();
    let t_arm = view(&session).tracks().iter().find(|t| !retained_tracks.contains(t)).unwrap().id;
    let c1_id = view(&session).footprints().find(|p| p.reference == "C1").unwrap().id;

    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut args = json!({"board":board,"footprint":c1_id,"expected_revision":session.revision(),"dry_run":true});
    let preview = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(preview["removed_by_net"][0]["tracks"], json!([t_arm]));
    assert_eq!(preview["removed_by_net"][0]["vias"], json!([]));
    assert_eq!(preview["kept_by_net"][0]["tracks"], json!(expected_kept_tracks));
    assert_eq!(preview["kept_by_net"][0]["vias"], json!(expected_kept_vias));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);

    args["dry_run"] = json!(false);
    let applied = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
    assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
    assert_eq!(view(&session).tracks(), retained_tracks);
    assert_eq!(view(&session).vias(), retained_vias);
}

/// Off-center contact inside a retained pad still separates the selected part's arm from
/// the retained part's fan-out stub and automatic via.
#[test]
fn unroute_part_keeps_foreign_stub_on_off_center_pad_contact() {
    for arm_off_center in [true, false] {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        let c1 = header(&mut session, 0, -20_000_000, 0);
        let u1 = header(&mut session, 1, 0, 0);
        session
            .apply(
                CONNECT_PINS,
                &json!({"from":{"symbol":c1.0,"terminal":"1"},"to":{"symbol":u1.0,"terminal":"1"},"expected_revision":session.revision()}),
            )
            .unwrap();
        session.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
        let board = view(&session).target.board;
        let front = copper_layers(&session)[0];
        let pin = |fp: &str| view(&session).footprint(fp).unwrap().pads.into_iter().find(|p| p.number == "1").unwrap().center;
        let (p_c1, p_u1) = (pin(&c1.1), pin(&u1.1));
        let off = Point { x_nm: p_u1.x_nm + 200_000, y_nm: p_u1.y_nm };
        let stub_end = Point { x_nm: p_u1.x_nm + 4_000_000, y_nm: p_u1.y_nm };

        let (stub_start, arm_end) = if arm_off_center { (p_u1, off) } else { (off, p_u1) };
        route(&mut session, front, &[stub_start, stub_end]).unwrap();
        session.apply(ADD_VIA, &json!({"board":board,"at":stub_end,"expected_revision":session.revision()})).unwrap();
        let mut expected_kept_tracks: Vec<_> = view(&session).tracks().iter().map(|t| t.id).collect();
        expected_kept_tracks.sort_unstable();
        let mut expected_kept_vias: Vec<_> = view(&session).vias().iter().map(|v| v.id).collect();
        expected_kept_vias.sort_unstable();
        let retained_tracks = view(&session).tracks().to_vec();
        let retained_vias = view(&session).vias().to_vec();

        route(&mut session, front, &[p_c1, arm_end]).unwrap();
        let t_arm = view(&session).tracks().iter().find(|t| !retained_tracks.contains(t)).unwrap().id;

        let before = encode_documents(session.snapshot().unwrap()).unwrap();
        let mut args = json!({"board":board,"footprint":c1.1,"expected_revision":session.revision(),"dry_run":true});
        let preview = session.execute(UNROUTE_PART, &args).unwrap();
        assert_eq!(preview["removed_by_net"][0]["tracks"], json!([t_arm]), "arm_off_center={arm_off_center}");
        assert_eq!(preview["removed_by_net"][0]["vias"], json!([]), "arm_off_center={arm_off_center}");
        assert_eq!(preview["kept_by_net"][0]["tracks"], json!(expected_kept_tracks), "arm_off_center={arm_off_center}");
        assert_eq!(preview["kept_by_net"][0]["vias"], json!(expected_kept_vias), "arm_off_center={arm_off_center}");
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);

        args["dry_run"] = json!(false);
        let applied = session.execute(UNROUTE_PART, &args).unwrap();
        assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
        assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
        assert_eq!(view(&session).tracks(), retained_tracks);
        assert_eq!(view(&session).vias(), retained_vias);
    }
}

/// Locking another part's fan-out stub on an off-center pad contact neither blocks the
/// selected arm nor produces an empty `lock_blocked` entry; a locked foreign track that
/// genuinely overlaps the arm outside the pad still blocks and is named in `locked_tracks`.
#[test]
fn unroute_part_handles_locked_foreign_stub_on_off_center_pad_and_names_blocking_overlap() {
    for arm_off_center in [true, false] {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        let c1 = header(&mut session, 0, -20_000_000, 0);
        let u1 = header(&mut session, 1, 0, 0);
        session
            .apply(
                CONNECT_PINS,
                &json!({"from":{"symbol":c1.0,"terminal":"1"},"to":{"symbol":u1.0,"terminal":"1"},"expected_revision":session.revision()}),
            )
            .unwrap();
        session.apply(INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
        let board = view(&session).target.board;
        let front = copper_layers(&session)[0];
        let pin = |fp: &str| view(&session).footprint(fp).unwrap().pads.into_iter().find(|p| p.number == "1").unwrap().center;
        let (p_c1, p_u1) = (pin(&c1.1), pin(&u1.1));
        let off = Point { x_nm: p_u1.x_nm + 200_000, y_nm: p_u1.y_nm };
        let stub_end = Point { x_nm: p_u1.x_nm + 4_000_000, y_nm: p_u1.y_nm };

        let (stub_start, arm_end) = if arm_off_center { (p_u1, off) } else { (off, p_u1) };
        route(&mut session, front, &[stub_start, stub_end]).unwrap();
        let stub = view(&session).tracks()[0].id;
        session.apply(SET_COPPER_LOCKED, &json!({"board":board,"tracks":[stub],"locked":true,"expected_revision":session.revision()})).unwrap();
        session.apply(ADD_VIA, &json!({"board":board,"at":stub_end,"expected_revision":session.revision()})).unwrap();
        let mut expected_kept_tracks: Vec<_> = view(&session).tracks().iter().map(|t| t.id).collect();
        expected_kept_tracks.sort_unstable();
        let mut expected_kept_vias: Vec<_> = view(&session).vias().iter().map(|v| v.id).collect();
        expected_kept_vias.sort_unstable();
        let retained_tracks = view(&session).tracks().to_vec();
        let retained_vias = view(&session).vias().to_vec();

        route(&mut session, front, &[p_c1, arm_end]).unwrap();
        let t_arm = view(&session).tracks().iter().find(|t| !retained_tracks.contains(t)).unwrap().id;

        let before = encode_documents(session.snapshot().unwrap()).unwrap();
        let mut args = json!({"board":board,"footprint":c1.1,"expected_revision":session.revision(),"dry_run":true});
        let preview = session.execute(UNROUTE_PART, &args).unwrap();
        assert_eq!(preview["removed_by_net"][0]["tracks"], json!([t_arm]), "arm_off_center={arm_off_center}");
        assert_eq!(preview["removed_by_net"][0]["vias"], json!([]), "arm_off_center={arm_off_center}");
        assert_eq!(preview["kept_by_net"][0]["tracks"], json!(expected_kept_tracks), "arm_off_center={arm_off_center}");
        assert_eq!(preview["kept_by_net"][0]["vias"], json!(expected_kept_vias), "arm_off_center={arm_off_center}");
        assert_eq!(preview["lock_blocked"], json!([]), "arm_off_center={arm_off_center}");
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);

        args["dry_run"] = json!(false);
        let applied = session.execute(UNROUTE_PART, &args).unwrap();
        assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
        assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
        assert_eq!(applied["lock_blocked"], json!([]));
        assert_eq!(view(&session).tracks(), retained_tracks);
        assert_eq!(view(&session).vias(), retained_vias);
    }

    // A locked foreign track leaving the retained pad toward C1 overlaps the arm outside the pad:
    // unlocked it stays separated at the pad, locked it blocks detachment and must be named.
    let source = r#"(kicad_pcb (version 20260206)
        (net 1 "joined")
        (footprint "Original:Test" (layer "F.Cu") (at -20 0) (property "Reference" "C1")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (footprint "Original:Test" (layer "F.Cu") (at 0 0) (property "Reference" "U1")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (segment (start 0 0) (end -4 0) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start -20 0) (end 0 0) (width 0.25) (layer "F.Cu") (net 1)))"#;
    let project = crate::kicad_import::board::import_standalone("Standalone", source, &mut |_| None).unwrap().project;
    let mut session = Session::default();
    session.open_snapshot(project);
    let board = view(&session).target.board;
    let c1_id = view(&session).footprints().find(|p| p.reference == "C1").unwrap().id;
    let u1_id = view(&session).footprints().find(|p| p.reference == "U1").unwrap().id;
    let stub = view(&session).tracks().iter().find(|t| t.end.x_nm == -4_000_000 || t.start.x_nm == -4_000_000).unwrap().id;
    let arm = view(&session).tracks().iter().find(|t| t.id != stub).unwrap().id;
    let net = view(&session).project().board.local_nets.copper(arm).unwrap();
    let unlocked =
        session.execute(UNROUTE_PART, &json!({"board":board,"footprint":c1_id,"expected_revision":session.revision(),"dry_run":true})).unwrap();
    assert_eq!(unlocked["removed_by_net"][0]["tracks"], json!([arm]));
    assert_eq!(unlocked["kept_by_net"][0]["tracks"], json!([stub]));
    assert_eq!(unlocked["lock_blocked"], json!([]));

    session.apply(SET_COPPER_LOCKED, &json!({"board":board,"tracks":[stub],"locked":true,"expected_revision":session.revision()})).unwrap();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut kept = [stub, arm];
    kept.sort_unstable();
    for dry_run in [true, false] {
        let args = json!({"board":board,"footprint":c1_id,"expected_revision":session.revision(),"dry_run":dry_run});
        let report = session.execute(UNROUTE_PART, &args).unwrap();
        assert_eq!(report["removed_by_net"], json!([]));
        assert_eq!(report["kept_by_net"][0]["tracks"], json!(kept));
        assert_eq!(
            report["lock_blocked"],
            json!([{"net":net,"name":"joined","pads":["1"],"locked_tracks":[stub],"locked_vias":[],"connected_pads":[{"footprint":u1_id,"pad":"1"}]}])
        );
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    }
}

/// An exclusive arm entering a retained daisy-chained pad off-center (or bending inside
/// that pad) is removed while the trunk to the third pad stays; an arm that contacts the
/// trunk outside the pad remains kept.
#[test]
fn unroute_part_removes_off_center_arm_at_daisy_chained_pad_and_keeps_trunk() {
    for with_bend in [false, true] {
        let arm_segments = if with_bend {
            r#"(segment (start 0.2 -10) (end 0.2 -0.2) (width 0.25) (layer "F.Cu") (net 1))
               (segment (start 0.2 -0.2) (end 0 0) (width 0.25) (layer "F.Cu") (net 1))"#
        } else {
            r#"(segment (start 0.2 -10) (end 0.2 0) (width 0.25) (layer "F.Cu") (net 1))"#
        };
        let source = format!(
            r#"(kicad_pcb (version 20260206)
            (net 1 "joined")
            (footprint "Original:Test" (layer "F.Cu") (at 0 0) (property "Reference" "U1")
                (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
            (footprint "Original:Test" (layer "F.Cu") (at 10 0) (property "Reference" "U2")
                (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
            (footprint "Original:Test" (layer "F.Cu") (at 0.2 -10) (property "Reference" "C1")
                (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
            (segment (start 0 0) (end 10 0) (width 0.25) (layer "F.Cu") (net 1))
            {arm_segments})"#
        );
        let project = crate::kicad_import::board::import_standalone("Standalone", &source, &mut |_| None).unwrap().project;
        let mut session = Session::default();
        session.open_snapshot(project);
        let board = view(&session).target.board;
        let c1_id = view(&session).footprints().find(|p| p.reference == "C1").unwrap().id;
        let trunk = view(&session).tracks().iter().find(|t| t.start.x_nm == 0 && t.end.x_nm == 10_000_000).unwrap().clone();
        let mut arm_ids: Vec<_> = view(&session).tracks().iter().filter(|t| t.id != trunk.id).map(|t| t.id).collect();
        arm_ids.sort_unstable();
        assert_eq!(arm_ids.len(), if with_bend { 2 } else { 1 });

        let before = encode_documents(session.snapshot().unwrap()).unwrap();
        let mut args = json!({"board":board,"footprint":c1_id,"expected_revision":session.revision(),"dry_run":true});
        let preview = session.execute(UNROUTE_PART, &args).unwrap();
        assert_eq!(preview["removed_by_net"][0]["tracks"], json!(arm_ids), "with_bend={with_bend}");
        assert_eq!(preview["removed_by_net"][0]["vias"], json!([]), "with_bend={with_bend}");
        assert_eq!(preview["kept_by_net"][0]["tracks"], json!([trunk.id]), "with_bend={with_bend}");
        assert_eq!(preview["kept_by_net"][0]["vias"], json!([]), "with_bend={with_bend}");
        assert_eq!(preview["lock_blocked"], json!([]), "with_bend={with_bend}");
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);

        args["dry_run"] = json!(false);
        let applied = session.execute(UNROUTE_PART, &args).unwrap();
        assert_eq!(applied["removed_by_net"], preview["removed_by_net"]);
        assert_eq!(applied["kept_by_net"], preview["kept_by_net"]);
        assert_eq!(applied["lock_blocked"], json!([]));
        assert_eq!(view(&session).tracks(), [trunk]);
        session.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    }

    // A detour that leaves U1.1 and rejoins the trunk outside U1.1 stays intact.
    let source = r#"(kicad_pcb (version 20260206)
        (net 1 "joined")
        (footprint "Original:Test" (layer "F.Cu") (at 0 0) (property "Reference" "U1")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (footprint "Original:Test" (layer "F.Cu") (at 10 0) (property "Reference" "U2")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (footprint "Original:Test" (layer "F.Cu") (at 2 -4) (property "Reference" "C1")
            (pad "1" smd circle (at 0 0) (size 1.2 1.2) (layers "F.Cu") (net "joined")))
        (segment (start 0 0) (end 10 0) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start 0.2 0) (end 0.2 -4) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start 0.2 -4) (end 4 -4) (width 0.25) (layer "F.Cu") (net 1))
        (segment (start 4 -4) (end 4 0) (width 0.25) (layer "F.Cu") (net 1)))"#;
    let project = crate::kicad_import::board::import_standalone("Standalone", source, &mut |_| None).unwrap().project;
    let mut session = Session::default();
    session.open_snapshot(project);
    let board = view(&session).target.board;
    let c1_id = view(&session).footprints().find(|p| p.reference == "C1").unwrap().id;
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let args = json!({"board":board,"footprint":c1_id,"expected_revision":session.revision(),"dry_run":false});
    let report = session.execute(UNROUTE_PART, &args).unwrap();
    assert_eq!(report["removed_by_net"], json!([]));
    assert_eq!(report["kept_by_net"][0]["tracks"].as_array().unwrap().len(), 4);
    assert_eq!(report["lock_blocked"], json!([]));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}
