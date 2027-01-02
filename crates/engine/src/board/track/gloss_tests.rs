//! Pull-tight track gloss regressions on boards built through the shared production commands.
use super::*;
use crate::{
    CHECK_DESIGN, SET_RULES,
    board::route::Posture,
    persistence::{decode_documents, encode_documents},
};

const MM: i64 = 1_000_000;
/// IPC-2221A §6.3 Table 6-1, column B4 (external conductors, permanent polymer coating,
/// 31–50 V DC or AC peak): minimum conductor spacing 0.13 mm (130,000 nm).
const IPC_2221A_B4_50V_SPACING_NM: i64 = 130_000;

/// Board point from nanometre coordinates.
fn at(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// The fixture's addressed board identity.
fn board(session: &Session) -> Uuid {
    session.project().unwrap().board_target().unwrap().board
}

/// Every track on the board, in stored (UUID) order.
fn all_tracks(session: &Session) -> Vec<Uuid> {
    tests::view(session).tracks().iter().map(|track| track.id).collect()
}

/// Add one polyline of tracks through the shared `ADD_TRACKS` command.
fn add(session: &mut Session, layer: Uuid, width_nm: i64, points: &[Point]) {
    session.apply(ADD_TRACKS, &json!({"layer": layer, "width_nm": width_nm, "points": points, "expected_revision": session.revision()})).unwrap();
}

/// Set board clearance while keeping all other rule defaults intact.
fn set_clearance(session: &mut Session, clearance_nm: i64) {
    let rules = crate::board::rules::Values { clearance_nm, ..Default::default() };
    session.apply(SET_RULES, &json!({"board": board(session), "rules": rules, "expected_revision": session.revision()})).unwrap();
}

/// Run `GLOSS_TRACKS` on the selected tracks and return its `gloss_tracks` report, checking
/// that the reported revision matches the session.
fn gloss(session: &mut Session, tracks: &[Uuid], strength: &str, dry_run: bool) -> Value {
    let params = json!({
        "board": board(session),
        "tracks": tracks,
        "scope": "selected",
        "strength": strength,
        "dry_run": dry_run,
        "expected_revision": session.revision(),
    });
    let result = session.execute(GLOSS_TRACKS, &params).unwrap();
    assert_eq!(result["revision"], session.revision());
    result["gloss_tracks"].clone()
}

/// DRC omits kinds without findings; malformed reports must still fail the test.
fn assert_clearance_and_short_clean(session: &mut Session) {
    let report = session.execute(CHECK_DESIGN, &json!({"board": board(session)})).unwrap();
    let counts = report["design_check"]["counts"].as_object().expect("design check must report counts");
    for kind in ["clearance", "short"] {
        if let Some(count) = counts.get(kind) {
            assert_eq!(count.as_u64(), Some(0), "expected no {kind} findings: {counts:?}");
        }
    }
}

/// Done test: pull-tight gloss shortens a U-shaped detour fixture built through shared
/// commands, keeps DRC clean under IPC-2221A §6.3 Table 6-1 (B4, 31–50 V: 0.13 mm) spacing,
/// is idempotent on repeat, undoes in one step, and survives save/reopen.
#[test]
fn gloss_reduces_length_on_detour_fixture_and_keeps_drc_clean() {
    let mut s = tests::routed_fixture();
    set_clearance(&mut s, IPC_2221A_B4_50V_SPACING_NM);
    let front = tests::copper_layers(&s)[0];
    let p0 = at(0, 10 * MM);
    let p1 = at(0, 14 * MM);
    let p2 = at(6 * MM, 14 * MM);
    let p3 = at(6 * MM, 10 * MM);
    add(&mut s, front, DEFAULT_WIDTH_NM, &[p0, p1, p2, p3]);
    let before_bytes = encode_documents(s.snapshot().unwrap()).unwrap();
    let tracks = all_tracks(&s);
    assert_eq!(tracks.len(), 3);
    let rev_before = s.revision();

    let report = gloss(&mut s, &tracks, "strong", false);
    assert_eq!(s.revision(), rev_before + 1, "one gloss is one undoable edit");
    assert_eq!(report["changed"], true);
    assert_eq!(report["dry_run"], false);
    assert_eq!(report["scope"], "selected");
    assert_eq!(report["strength"], "strong");
    assert!(report["length_after_nm"].as_u64().unwrap() < report["length_before_nm"].as_u64().unwrap());
    assert_eq!(report["length_before_nm"], 14 * MM as u64);
    assert_eq!(report["length_after_nm"], 6 * MM as u64);
    assert_eq!(report["corners_before"], 2);
    assert_eq!(report["corners_after"], 0);

    let after_tracks = tests::view(&s).tracks().to_vec();
    assert_eq!(after_tracks.len(), 1);
    assert_eq!(after_tracks[0].id, tracks[0], "lowest UUID survives");
    assert!(Posture::Diagonal.allows(after_tracks[0].start, after_tracks[0].end));

    assert_clearance_and_short_clean(&mut s);

    // Idempotence: glossing a second time changes nothing and leaves revision intact.
    let rev_glossed = s.revision();
    let repeat = gloss(&mut s, &[after_tracks[0].id], "strong", false);
    assert_eq!(repeat["changed"], false);
    assert_eq!(s.revision(), rev_glossed);

    // Save/reopen preserves glossed copper.
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.board.tracks, after_tracks);

    // One undo restores the exact pre-gloss board.
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before_bytes);
}

/// Homotopy preservation: when an obstacle via sits inside a U-shaped detour, gloss must NOT
/// jump across the via to the other side, even though a straight line below it would be clear.
/// Instead it chamfers both 90° corners to 45° diagonals on the same side of the via.
#[test]
fn gloss_stays_in_same_homotopy_class_around_obstacle_via() {
    let mut s = tests::routed_fixture();
    set_clearance(&mut s, IPC_2221A_B4_50V_SPACING_NM);
    let front = tests::copper_layers(&s)[0];
    // Detour goes above y = 10 mm up to y = 14 mm across x = 0..8 mm.
    let p0 = at(0, 10 * MM);
    let p1 = at(0, 14 * MM);
    let p2 = at(8 * MM, 14 * MM);
    let p3 = at(8 * MM, 10 * MM);
    add(&mut s, front, DEFAULT_WIDTH_NM, &[p0, p1, p2, p3]);
    // Obstacle via strictly inside the detour box at (4 mm, 11.5 mm), well clear of y = 10 mm.
    s.apply(
        ADD_VIA,
        &json!({
            "board": board(&s),
            "at": at(4 * MM, 11_500_000),
            "via_diameter_nm": DEFAULT_VIA_DIAMETER_NM,
            "via_drill_nm": DEFAULT_VIA_DRILL_NM,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    let tracks = all_tracks(&s);
    let report = gloss(&mut s, &tracks, "strong", false);
    assert_eq!(report["changed"], true);
    assert!(report["length_after_nm"].as_u64().unwrap() < report["length_before_nm"].as_u64().unwrap());

    let after = tests::view(&s).tracks().to_vec();
    // Every surviving segment must stay above the obstacle via (max y >= 14 mm on the top run),
    // proving the route did not jump across the via to y = 10 mm.
    assert!(after.len() >= 2, "must not collapse straight across the obstacle via: {after:?}");
    let max_y = after.iter().flat_map(|t| [t.start.y_nm, t.end.y_nm]).max().unwrap();
    assert!(max_y > 11_500_000, "route must stay on the upper side of the obstacle via: {after:?}");
    assert!(after.iter().all(|t| Posture::Diagonal.allows(t.start, t.end)), "all glossed segments keep 45° posture: {after:?}");

    assert_clearance_and_short_clean(&mut s);
}

/// Strength levels: `off` merges collinear segments without moving corners; `weak` smooths
/// local 2-segment corners; `strong` collapses multi-corner detours.
#[test]
fn gloss_strength_levels_off_weak_and_strong() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    // Collinear split on first leg + 90° corner + U detour.
    add(&mut s, front, DEFAULT_WIDTH_NM, &[at(0, 10 * MM), at(0, 12 * MM), at(0, 14 * MM), at(6 * MM, 14 * MM), at(6 * MM, 10 * MM)]);
    let tracks = all_tracks(&s);
    assert_eq!(tracks.len(), 4);

    // Off: only merges the collinear (0,10)->(0,12)->(0,14) run; length stays 14 mm.
    let off = gloss(&mut s, &tracks, "off", true);
    assert_eq!(off["changed"], true);
    assert_eq!(off["length_before_nm"], 14 * MM as u64);
    assert_eq!(off["length_after_nm"], 14 * MM as u64);
    assert_eq!(off["removed"].as_array().unwrap().len(), 1);

    // Weak: smooths local 2-segment corners (length strictly shorter than 14 mm, still > 6 mm or collapsed in stages).
    let weak = gloss(&mut s, &tracks, "weak", true);
    assert_eq!(weak["changed"], true);
    assert!(weak["length_after_nm"].as_u64().unwrap() < 14 * MM as u64);

    // Strong: collapses the full U-detour directly to 6 mm.
    let strong = gloss(&mut s, &tracks, "strong", true);
    assert_eq!(strong["changed"], true);
    assert_eq!(strong["length_after_nm"], 6 * MM as u64);
    assert_eq!(strong["corners_after"], 0);
}

/// Locked segments are skipped and reported in `locked`; T-junctions stay pinned.
#[test]
fn gloss_preserves_locked_tracks_and_junctions() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    add(&mut s, front, DEFAULT_WIDTH_NM, &[at(0, 10 * MM), at(0, 14 * MM), at(6 * MM, 14 * MM), at(6 * MM, 10 * MM)]);
    let tracks = all_tracks(&s);
    // Locate the physical middle leg; record order is UUID order, not stroke order.
    let middle = tests::view(&s).tracks().iter().find(|track| track.start.y_nm == 14 * MM && track.end.y_nm == 14 * MM).unwrap().id;
    s.apply(SET_COPPER_LOCKED, &json!({"board": board(&s), "tracks": [middle], "locked": true, "expected_revision": s.revision()})).unwrap();
    let locked = tests::view(&s).tracks().iter().find(|track| track.id == middle).unwrap().clone();
    let report = gloss(&mut s, &tracks, "strong", false);
    assert_eq!(report["locked"], json!([middle]));
    assert_eq!(report["skipped"], json!([{"reason": "locked", "tracks": [middle]}]));
    assert_eq!(report["changed"], false);
    assert_eq!(all_tracks(&s), tracks);
    assert_eq!(tests::view(&s).tracks().iter().find(|track| track.id == middle), Some(&locked));

    // Unlock and add a T-branch at (0, 14 mm) so that corner is pinned by a junction.
    s.apply(SET_COPPER_LOCKED, &json!({"board": board(&s), "tracks": [middle], "locked": false, "expected_revision": s.revision()})).unwrap();
    add(&mut s, front, DEFAULT_WIDTH_NM, &[at(0, 14 * MM), at(-3 * MM, 14 * MM)]);
    let report = gloss(&mut s, &tracks, "strong", false);
    // Corner at (0, 14 mm) is pinned by the T-branch, while corner at (6, 14 mm) can still chamfer!
    assert_eq!(report["changed"], true);
    let remaining = tests::view(&s).tracks().to_vec();
    let touches_junction = remaining.iter().filter(|t| t.start == at(0, 14 * MM) || t.end == at(0, 14 * MM)).count();
    assert_eq!(touches_junction, 3, "T-junction at (0, 14 mm) must remain pinned");
}

/// An unselected branch ending in the middle of a stroke is a physical attachment,
/// even though its endpoint does not appear in the selected chain's vertex list.
#[test]
fn gloss_preserves_midspan_branch_island() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    add(&mut s, front, DEFAULT_WIDTH_NM, &[at(0, 10 * MM), at(0, 14 * MM), at(6 * MM, 14 * MM), at(6 * MM, 10 * MM)]);
    let selected = all_tracks(&s);
    add(&mut s, front, DEFAULT_WIDTH_NM, &[at(3 * MM, 14 * MM), at(3 * MM, 17 * MM)]);
    let branch = all_tracks(&s).into_iter().find(|id| !selected.contains(id)).unwrap();
    let assert_one_island = |s: &Session| {
        let copper = tests::view(s).copper().unwrap();
        assert_eq!(copper.tracks.len(), 4);
        assert!(selected.iter().all(|id| copper.tracks[id] == copper.tracks[&branch]));
    };
    assert_one_island(&s);
    let before = tests::view(&s).tracks().to_vec();
    let revision = s.revision();
    assert_eq!(gloss(&mut s, &selected, "strong", false)["changed"], false);
    assert_eq!(s.revision(), revision);
    assert_eq!(tests::view(&s).tracks(), before);
    assert_one_island(&s);
}

/// Open `count` disjoint two-segment elbows with fixed UUIDs on the front copper layer:
/// already-optimal 45° elbows when `already_optimal`, otherwise 90° elbows that gloss shortens.
fn disjoint_elbow_fixture(count: i64, already_optimal: bool) -> Session {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let mut project = s.project().unwrap().clone();
    let b = std::sync::Arc::make_mut(&mut project.board);
    for n in 0..count {
        let x = (-320 + (n % 64) * 10) * MM;
        let y = (60 + (n / 64) * 10) * MM;
        let points =
            if already_optimal { [at(x, y), at(x + MM, y + MM), at(x + 2 * MM, y + MM)] } else { [at(x, y), at(x, y + MM), at(x + MM, y + MM)] };
        for (i, leg) in points.windows(2).enumerate() {
            b.tracks.push(Track {
                id: Uuid::from_u128(0x5400_0000 + n as u128 * 2 + i as u128),
                layer: front,
                width_nm: DEFAULT_WIDTH_NM,
                start: leg[0],
                end: leg[1],
                locked: false,
            });
        }
    }
    s.open_snapshot(std::sync::Arc::new(project));
    s
}

/// Open nested U-detours in a chosen UUID order: inner `(0,10)-(0,14)-(10,14)-(10,10)` mm
/// and outer `(-2,12)-(-2,16)-(12,16)-(12,12)` mm. The outer shortcut is blocked until the
/// inner detour has shortened.
fn nested_detour_fixture(outer_first: bool) -> Session {
    let mut s = tests::routed_fixture();
    set_clearance(&mut s, IPC_2221A_B4_50V_SPACING_NM);
    let front = tests::copper_layers(&s)[0];
    let mut project = s.project().unwrap().clone();
    let b = std::sync::Arc::make_mut(&mut project.board);
    let inner = [at(0, 10 * MM), at(0, 14 * MM), at(10 * MM, 14 * MM), at(10 * MM, 10 * MM)];
    let outer = [at(-2 * MM, 12 * MM), at(-2 * MM, 16 * MM), at(12 * MM, 16 * MM), at(12 * MM, 12 * MM)];
    let order = if outer_first { [outer, inner] } else { [inner, outer] };
    for (base, points) in [0x6100_0000u128, 0x6200_0000u128].into_iter().zip(order) {
        for (i, leg) in points.windows(2).enumerate() {
            b.tracks.push(Track {
                id: Uuid::from_u128(base + i as u128),
                layer: front,
                width_nm: DEFAULT_WIDTH_NM,
                start: leg[0],
                end: leg[1],
                locked: false,
            });
        }
    }
    s.open_snapshot(std::sync::Arc::new(project));
    s
}

/// Regression: the inner-first case must ignore removed inner sources in the same sweep;
/// outer-first must revisit the blocked chain. Both converge in one command, with one undo.
/// A truncated search must refuse without publishing any intermediate copper.
#[test]
fn gloss_nested_detours_shorten_in_one_call_and_repeat_is_noop() {
    for outer_first in [false, true] {
        let mut s = nested_detour_fixture(outer_first);
        let selected = all_tracks(&s);
        assert_eq!(selected.len(), 6);
        let before = s.snapshot().unwrap();
        let revision = s.revision();
        let params = json!({"board": board(&s), "tracks": selected, "strength": "strong", "expected_revision": revision, "dry_run": !outer_first});
        let bounded = s.gloss_tracks_with_limits(&params, GLOSS_REPORT_MAX_BYTES, 2);
        let mut preview = if outer_first {
            // Both sweeps change copper, but there is no budget left to confirm stability.
            let err = bounded.unwrap_err();
            assert!(matches!(err, CommandError::CapExceeded(message) if message.contains("did not converge within 2 sweeps")));
            assert_eq!(s.revision(), revision);
            assert!(std::sync::Arc::ptr_eq(&s.snapshot().unwrap(), &before));
            gloss(&mut s, &selected, "strong", true)
        } else {
            // Both chains must change in the first sweep; the second confirms stability.
            bounded.unwrap()["gloss_tracks"].clone()
        };
        assert_eq!(s.revision(), revision);
        assert!(std::sync::Arc::ptr_eq(&s.snapshot().unwrap(), &before));
        let first = gloss(&mut s, &selected, "strong", false);
        assert_eq!(s.revision(), revision + 1);
        preview["dry_run"] = json!(false);
        assert_eq!(preview, first, "dry run must preview the final sweep result");
        assert_eq!(first["changed"], true);
        assert_eq!(first["length_before_nm"], 40 * MM as u64);
        assert_eq!(first["length_after_nm"], 24 * MM as u64, "both detours shorten on the first call (outer_first={outer_first}): {first}");
        assert_eq!(first["corners_after"], 0);
        let remaining = all_tracks(&s);
        assert_eq!(remaining, vec![Uuid::from_u128(0x6100_0000), Uuid::from_u128(0x6200_0000)]);
        assert_clearance_and_short_clean(&mut s);

        let revision = s.revision();
        let second = gloss(&mut s, &remaining, "strong", false);
        assert_eq!(second["changed"], false, "a repeat gloss changes nothing (outer_first={outer_first}): {second}");
        assert_eq!(second["length_before_nm"], first["length_after_nm"]);
        assert_eq!(second["length_after_nm"], first["length_after_nm"]);
        assert_eq!(s.revision(), revision);
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), encode_documents(before).unwrap());
    }
}

/// The overlay reuses speculative slots after no-op chains rather than accumulating
/// two hidden sources and two added legs for every already-optimal elbow.
#[test]
fn gloss_releases_overlay_slots_for_thousands_of_unchanged_chains() {
    let mut s = disjoint_elbow_fixture(2049, true);
    let before = s.snapshot().unwrap();
    let selected = all_tracks(&s);
    let revision = s.revision();
    assert_eq!(selected.len(), 4098);
    let report = gloss(&mut s, &selected, "strong", false);
    assert_eq!(report["corners_before"], 2049);
    assert_eq!(report["corners_after"], 2049);
    assert_eq!(report["changed"], false);
    assert_eq!(report["before"], json!([]));
    assert_eq!(report["after"], json!([]));
    assert_eq!(s.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&s.snapshot().unwrap(), &before));
}

/// Each changed elbow uses three slots (two hidden originals and one new leg).
/// A chain exceeding the work budget must not publish any prefix of the transaction.
#[test]
fn gloss_rejects_work_overlay_exhaustion_atomically() {
    let mut s = disjoint_elbow_fixture(2731, false);
    let selected = all_tracks(&s);
    assert_eq!(gloss(&mut s, &selected[..2], "strong", true)["changed"], true);
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let params = json!({"board":board(&s),"tracks":selected,"strength":"strong","expected_revision":revision});
    let err = s.execute(GLOSS_TRACKS, &params).unwrap_err();
    assert!(matches!(err, CommandError::CapExceeded(message) if message.contains("overlay supports at most 8192")));
    assert_eq!(s.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&s.snapshot().unwrap(), &before));
}

/// Dry run returns the exact same diff without changing revision or history, and an
/// oversized report is refused with `cap_exceeded` before anything changes.
#[test]
fn gloss_dry_run_and_report_budget_are_enforced() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    add(&mut s, front, DEFAULT_WIDTH_NM, &[at(0, 10 * MM), at(0, 14 * MM), at(6 * MM, 14 * MM), at(6 * MM, 10 * MM)]);
    let tracks = all_tracks(&s);
    let rev = s.revision();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();

    let preview = gloss(&mut s, &tracks, "strong", true);
    assert_eq!(s.revision(), rev);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    assert_eq!(preview["changed"], true);
    assert_eq!(preview["dry_run"], true);

    // Budget smaller than report refuses before changing anything.
    let size = serde_json::to_vec(&preview).unwrap().len();
    let params = json!({"board": board(&s), "tracks": tracks, "dry_run": false, "expected_revision": s.revision()});
    let err = s.gloss_tracks_within(&params, size.saturating_sub(1)).unwrap_err();
    assert!(matches!(err, CommandError::CapExceeded(_)), "expected CapExceeded, got {err:?}");
    assert_eq!(s.revision(), rev);

    // Applied report matches preview modulo `dry_run`.
    let applied = gloss(&mut s, &tracks, "strong", false);
    let mut expected = preview;
    expected["dry_run"] = json!(false);
    assert_eq!(applied, expected);
}

/// Admission checks only O(1) shape/bounds for `pcb.gloss_tracks`, deferring per-element UUID
/// parsing, uniqueness, board membership, sweep planning and full candidate validation to the
/// resumable copper worker so large selections and live MCP requests do not stall the editor.
#[test]
fn gloss_defers_track_id_validation_and_candidate_preparation_off_editor_thread() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    add(&mut s, front, DEFAULT_WIDTH_NM, &[at(0, 10 * MM), at(0, 14 * MM), at(6 * MM, 14 * MM), at(6 * MM, 10 * MM)]);
    let tracks = all_tracks(&s);
    let target = board(&s);
    let revision = s.revision();

    let empty_err =
        s.prepare_copper_edit_owned(GLOSS_TRACKS, json!({"board":target,"tracks":[],"dry_run":true,"expected_revision":revision})).err().unwrap();
    assert!(empty_err.to_string().contains("unique non-nil track UUIDs"), "{empty_err}");
    let too_many: Vec<Value> = vec![json!("00000000-0000-0000-0000-000000000001"); MAX_TRACKS + 1];
    let cap_err = s
        .prepare_copper_edit_owned(GLOSS_TRACKS, json!({"board":target,"tracks":too_many,"dry_run":true,"expected_revision":revision}))
        .err()
        .unwrap();
    assert!(cap_err.to_string().contains("at most 65536 IDs"), "{cap_err}");
    let extra_err =
        s.prepare_copper_edit_owned(GLOSS_TRACKS, json!({"board":target,"tracks":tracks,"bogus":true,"expected_revision":revision})).err().unwrap();
    assert!(extra_err.to_string().contains("no parameter `bogus`"), "{extra_err}");

    let mut deferred_ids: Vec<Value> = (1..=299u128).map(|n| json!(Uuid::from_u128(n))).collect();
    deferred_ids.push(json!("not-a-uuid"));
    let mut bad_job =
        s.prepare_copper_edit_owned(GLOSS_TRACKS, json!({"board":target,"tracks":deferred_ids,"dry_run":true,"expected_revision":revision})).unwrap();
    assert!(!bad_job.step(128), "validation must yield before scanning 300 entries");
    assert!(!bad_job.step(128), "validation must remain bounded across steps");
    while !bad_job.step(128) {}
    let deferred_err = bad_job.take_result().err().unwrap();
    assert!(deferred_err.to_string().contains("unique non-nil track UUIDs"), "{deferred_err}");

    let dup_ids = vec![json!(tracks[0]), json!(tracks[0])];
    let mut dup_job =
        s.prepare_copper_edit_owned(GLOSS_TRACKS, json!({"board":target,"tracks":dup_ids,"dry_run":true,"expected_revision":revision})).unwrap();
    while !dup_job.step(128) {}
    assert!(dup_job.take_result().err().unwrap().to_string().contains("unique non-nil track UUIDs"));

    // Dropping a half-stepped job cancels cleanly without changing snapshot or revision.
    let before = s.snapshot().unwrap();
    let mut canceled = s
        .prepare_copper_edit_owned(
            GLOSS_TRACKS,
            json!({"board":target,"tracks":tracks,"strength":"strong","dry_run":false,"expected_revision":revision}),
        )
        .unwrap();
    assert!(!canceled.step(2));
    drop(canceled);
    assert_eq!(s.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&s.snapshot().unwrap(), &before));

    // Apply runs full candidate validation once during worker steps and not on commit.
    let before_worker = crate::pin_functions::FULL_PREPARATIONS.get();
    let mut apply_job = s
        .prepare_copper_edit_owned(
            GLOSS_TRACKS,
            json!({"board":target,"tracks":tracks,"strength":"strong","dry_run":false,"expected_revision":revision}),
        )
        .unwrap();
    assert_eq!(crate::pin_functions::FULL_PREPARATIONS.get(), before_worker);
    while !apply_job.step(64) {}
    let after_worker = crate::pin_functions::FULL_PREPARATIONS.get();
    assert!(after_worker > before_worker, "worker preparation must run full candidate validation during worker steps");
    let prepared = apply_job.take_result().unwrap().unwrap();
    assert!(prepared.is_worker_prepared());
    let (new_rev, report) = s.commit_copper_edit_with_report(prepared).unwrap();
    assert_eq!(crate::pin_functions::FULL_PREPARATIONS.get(), after_worker, "commit must publish without re-running full preparation");
    assert_eq!(new_rev, revision + 1);
    assert_eq!(report.unwrap()["gloss_tracks"]["changed"], json!(true));
    assert_eq!(tests::view(&s).tracks().len(), 1);
}

/// Read-only sessions refuse `pcb.gloss_tracks` on both execute and prepared paths (even on
/// dry run), and boards containing circular arc tracks are refused with `unavailable`.
#[test]
fn gloss_refuses_read_only_session_and_non_linear_copper_without_edits() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    add(&mut s, front, DEFAULT_WIDTH_NM, &[at(0, 10 * MM), at(0, 14 * MM), at(6 * MM, 14 * MM), at(6 * MM, 10 * MM)]);
    let tracks = all_tracks(&s);

    let mut ro = Session::with_scope(crate::SessionScope::ReadOnly);
    ro.open_snapshot(s.snapshot().unwrap());
    let ro_before = ro.snapshot().unwrap();
    let ro_rev = ro.revision();
    for dry_run in [true, false] {
        let params = json!({"board": board(&ro), "tracks": tracks, "dry_run": dry_run, "expected_revision": ro_rev});
        assert!(matches!(ro.execute(GLOSS_TRACKS, &params), Err(CommandError::OutOfScope { .. })));
        assert!(matches!(ro.prepare_copper_edit(GLOSS_TRACKS, &params), Err(CommandError::OutOfScope { .. })));
        assert_eq!(ro.revision(), ro_rev);
        assert!(std::sync::Arc::ptr_eq(&ro.snapshot().unwrap(), &ro_before));
    }

    s.execute(
        crate::board::arc::SET_ARCS,
        &json!({
            "board": board(&s),
            "expected_revision": s.revision(),
            "arcs": [{
                "id": "00000000-0000-0000-0000-000000000001",
                "layer": front,
                "width_nm": DEFAULT_WIDTH_NM,
                "center": at(20 * MM, 20 * MM),
                "start": at(25 * MM, 20 * MM),
                "end": at(20 * MM, 25 * MM),
                "direction": "clockwise"
            }]
        }),
    )
    .unwrap();
    let arc_before = s.snapshot().unwrap();
    let arc_rev = s.revision();
    for strength in ["off", "strong"] {
        let params = json!({"board": board(&s), "tracks": tracks, "strength": strength, "expected_revision": arc_rev});
        assert!(matches!(s.execute(GLOSS_TRACKS, &params), Err(CommandError::Unavailable(_))));
        assert_eq!(s.revision(), arc_rev);
        assert!(std::sync::Arc::ptr_eq(&s.snapshot().unwrap(), &arc_before));
    }
}

/// Build `elbow_count` spaced 90° elbows (2 tracks each) on a 100-column grid within bounded
/// board coordinates so large-scale gloss regressions stay well within clearance and overlay caps.
fn grid_elbow_fixture(elbow_count: i64) -> Session {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let mut project = s.project().unwrap().clone();
    let b = std::sync::Arc::make_mut(&mut project.board);
    for n in 0..elbow_count {
        let x = (-200 + (n % 100) * 4) * MM;
        let y = (60 + (n / 100) * 4) * MM;
        let points = [at(x, y), at(x, y + MM), at(x + MM, y + MM)];
        for (i, leg) in points.windows(2).enumerate() {
            b.tracks.push(Track {
                id: Uuid::from_u128(0x7400_0000 + n as u128 * 2 + i as u128),
                layer: front,
                width_nm: DEFAULT_WIDTH_NM,
                start: leg[0],
                end: leg[1],
                locked: false,
            });
        }
    }
    s.open_snapshot(std::sync::Arc::new(project));
    s
}

/// Scale regression: glossing 100/1,000 tracks and 1,000/10,000 tracks uses the per-layer X
/// obstacle index rather than scanning every board object per chain.
#[test]
fn gloss_homotopy_index_avoids_board_scan_at_scale() {
    for (elbows, selected_elbows, max_visits) in [(500i64, 50usize, 2_000usize), (5_000i64, 500usize, 100_000usize)] {
        let mut s = grid_elbow_fixture(elbows);
        let all = all_tracks(&s);
        assert_eq!(all.len(), (elbows * 2) as usize);
        let selected = all[..selected_elbows * 2].to_vec();
        let _ = gloss::take_homotopy_visits();
        let start = std::time::Instant::now();
        let report = gloss(&mut s, &selected, "strong", false);
        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        let visits = gloss::take_homotopy_visits();
        eprintln!(
            "gloss scale: total_tracks={} selected_tracks={} changed={} visits={} elapsed_ms={:.2}",
            elbows * 2,
            selected.len(),
            report["changed"],
            visits,
            elapsed_ms
        );
        assert_eq!(report["changed"], true);
        assert_eq!(report["removed"].as_array().unwrap().len(), selected_elbows);
        assert_eq!(report["reshaped"].as_array().unwrap().len(), selected_elbows);
        assert_eq!(tests::view(&s).tracks().len(), (elbows * 2) as usize - selected_elbows);
        assert!(
            visits <= max_visits,
            "homotopy check scanned too many obstacles ({visits} > {max_visits}) for {} tracks / {} selected",
            elbows * 2,
            selected.len()
        );
        let surviving: Vec<_> = selected.iter().step_by(2).copied().collect();
        assert_eq!(gloss(&mut s, &surviving, "strong", false)["changed"], false);
    }
}

/// Regression (F1): pull-tight gloss must never pull a track into a footprint rule area
/// disallowing `Restriction::Tracks`, even though gloss commits via delete + reshape rather
/// than `ADD_TRACKS`.
#[test]
fn gloss_respects_footprint_track_rule_area() {
    use crate::board::{
        footprint_rule_area::{Restriction, RuleArea},
        padstack::CopperSelector,
    };

    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let mut project = s.project().unwrap().clone();
    let board_data = std::sync::Arc::make_mut(&mut project.board);
    let fp = board_data.footprints()[0].clone();
    assert_eq!(fp.rotation, 0);
    assert!(!fp.bottom);
    let local = |x_nm, y_nm| Point { x_nm: x_nm - fp.x_nm, y_nm: y_nm - fp.y_nm };
    // Place a track keepout across the direct chord (2..4 mm, 9..12.5 mm) inside the U-detour.
    let area = RuleArea {
        id: "gloss-track-keepout".into(),
        name: Some("Gloss Track Keepout".into()),
        boundary: vec![local(2 * MM, 9 * MM), local(4 * MM, 9 * MM), local(4 * MM, 12_500_000), local(2 * MM, 12_500_000)],
        holes: Vec::new(),
        layers: vec![CopperSelector::Mounting],
        disallow: vec![Restriction::Tracks],
        allow_pad_nets: Vec::new(),
    };
    let def = board_data.definitions.values_mut().find(|def| def.id == fp.definition && def.revision == fp.definition_revision).unwrap();
    std::sync::Arc::make_mut(def).rule_areas.push(area);
    s.open_snapshot(std::sync::Arc::new(project));

    let p0 = at(0, 10 * MM);
    let p1 = at(0, 14 * MM);
    let p2 = at(6 * MM, 14 * MM);
    let p3 = at(6 * MM, 10 * MM);
    add(&mut s, front, DEFAULT_WIDTH_NM, &[p0, p1, p2, p3]);
    let tracks = all_tracks(&s);

    let report = gloss(&mut s, &tracks, "strong", false);
    // Must not collapse onto the direct horizontal chord at y = 10 mm through the keepout.
    let max_y = tests::view(&s).tracks().iter().flat_map(|t| [t.start.y_nm, t.end.y_nm]).max().unwrap();
    assert!(max_y >= 12_500_000, "gloss pulled track through footprint track rule area: max_y={max_y}, report={report}");
    let drc = s.execute(CHECK_DESIGN, &json!({"board": board(&s)})).unwrap();
    let counts = drc["design_check"]["counts"].as_object().expect("design check must report counts");
    for kind in ["clearance", "short", "rule_area"] {
        if let Some(count) = counts.get(kind) {
            assert_eq!(count.as_u64(), Some(0), "expected no {kind} findings after gloss: {drc}");
        }
    }
    let surviving = all_tracks(&s);
    assert_eq!(gloss(&mut s, &surviving, "strong", false)["changed"], false);
}

/// Regression (F2/F3): `gloss::Planner::step(1)` yields cooperatively across long chains
/// (decomposition, chunked sorting, attachment check, shortcut search, and report building)
/// and across many disjoint chains, matching synchronous execution bit-for-bit.
#[test]
fn gloss_cooperative_stepping_yields_across_long_chain_and_many_chains() {
    // 1) Long single 200-segment zig-zag chain.
    let build_long_chain = || -> Session {
        let mut s = tests::routed_fixture();
        let front = tests::copper_layers(&s)[0];
        let mut project = s.project().unwrap().clone();
        let b = std::sync::Arc::make_mut(&mut project.board);
        let mut pts = Vec::with_capacity(201);
        for i in 0..=200i64 {
            let x = (-100 + i) * MM;
            let y = if i % 2 == 0 { 20 * MM } else { 21 * MM };
            pts.push(at(x, y));
        }
        for (idx, leg) in pts.windows(2).enumerate() {
            b.tracks.push(Track {
                id: Uuid::from_u128(0x7500_0000 + idx as u128),
                layer: front,
                width_nm: DEFAULT_WIDTH_NM,
                start: leg[0],
                end: leg[1],
                locked: false,
            });
        }
        s.open_snapshot(std::sync::Arc::new(project));
        s
    };

    let mut s_sync = build_long_chain();
    let long_snapshot = s_sync.snapshot().unwrap();
    let tracks_sync = all_tracks(&s_sync);
    let expected = gloss(&mut s_sync, &tracks_sync, "weak", false);
    assert_eq!(expected["changed"], true);

    let mut s_step = Session::default();
    s_step.open_snapshot(long_snapshot);
    let tracks_step = all_tracks(&s_step);
    let params = json!({
        "board": board(&s_step),
        "tracks": tracks_step,
        "scope": "selected",
        "strength": "weak",
        "dry_run": false,
        "expected_revision": s_step.revision(),
    });
    let mut job = s_step.prepare_copper_edit(GLOSS_TRACKS, &params).unwrap();
    let mut gloss_steps = 0usize;
    while !job.step(1) {
        if job.progress().stage == "Glossing tracks" {
            gloss_steps += 1;
        }
    }
    assert!(gloss_steps >= 200, "expected fine-grained cooperative yields on 200-segment chain, got {gloss_steps}");
    let prepared = job.take_result().unwrap().unwrap();
    let (_, report) = s_step.commit_copper_edit_with_report(prepared).unwrap();
    assert_eq!(report.unwrap()["gloss_tracks"], expected);
    assert_eq!(tests::view(&s_step).tracks(), tests::view(&s_sync).tracks());

    // 2) Many disjoint chains (150 elbows = 300 tracks).
    let mut m_sync = grid_elbow_fixture(150);
    let many_snapshot = m_sync.snapshot().unwrap();
    let m_tracks = all_tracks(&m_sync);
    let m_expected = gloss(&mut m_sync, &m_tracks, "strong", false);
    assert_eq!(m_expected["changed"], true);

    let mut m_step = Session::default();
    m_step.open_snapshot(many_snapshot);
    let m_params = json!({
        "board": board(&m_step),
        "tracks": m_tracks,
        "scope": "selected",
        "strength": "strong",
        "dry_run": false,
        "expected_revision": m_step.revision(),
    });
    let mut m_job = m_step.prepare_copper_edit(GLOSS_TRACKS, &m_params).unwrap();
    let mut many_steps = 0usize;
    while !m_job.step(1) {
        if m_job.progress().stage == "Glossing tracks" {
            many_steps += 1;
        }
    }
    assert!(many_steps >= 150, "expected cooperative yields across 150 chains, got {many_steps}");
    let m_prepared = m_job.take_result().unwrap().unwrap();
    let (_, m_report) = m_step.commit_copper_edit_with_report(m_prepared).unwrap();
    assert_eq!(m_report.unwrap()["gloss_tracks"], m_expected);
    assert_eq!(tests::view(&m_step).tracks(), tests::view(&m_sync).tracks());
}

/// Regression (F6): `pcb.gloss_tracks` applies deletions and reshapes atomically through the
/// shared copper job without intermediate `RelationStage::Outer` commits, runs outer relation
/// preparation/publication exactly once, and respects relation-island short refusals.
#[test]
fn gloss_preserves_parametric_relations_and_runs_outer_stage_once() {
    use crate::board::{
        drc::short_tests::{Bridge, bridged_split_with, shorts},
        relations::{
            RelationStage,
            probes::{Op, trace},
            tests::{add as add_relation, bytes, origin, pick, unchanged},
        },
    };

    // 1) Clean board with a parametric relation on a pad connected to a 3-segment U-detour:
    // glossing must prepare and publish outer relations exactly once and undo cleanly.
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pad1 = tests::view(&s).footprints().next().unwrap().pads.iter().find(|p| p.number == "1").unwrap().center;
    let p0 = pad1;
    let p1 = at(pad1.x_nm - 4 * MM, pad1.y_nm);
    let p2 = at(pad1.x_nm - 4 * MM, pad1.y_nm + 6 * MM);
    let p3 = at(pad1.x_nm, pad1.y_nm + 6 * MM);
    add(&mut s, front, DEFAULT_WIDTH_NM, &[p0, p1, p2, p3]);
    let pad_ref = pick(&mut s, 0, "pad.center", Some("1"));
    add_relation(&mut s, "horizontal", origin(), pad_ref);
    let before_bytes = bytes(&s);
    let tracks = all_tracks(&s);
    assert_eq!(tracks.len(), 3);

    let (report, ops) = trace(|| gloss(&mut s, &tracks, "strong", false));
    assert_eq!(report["changed"], true);
    assert_eq!(tests::view(&s).tracks().len(), 1);
    let verifies = ops.iter().filter(|op| matches!(op, Op::VerifyReferences)).count();
    let publishes = ops.iter().filter(|op| matches!(op, Op::Publish(RelationStage::Outer))).count();
    assert_eq!(verifies, 1, "expected exactly one relation verification pass, got {ops:?}");
    assert_eq!(publishes, 1, "expected exactly one outer relation publish, got {ops:?}");
    assert!(!ops.iter().any(|op| matches!(op, Op::Prepare(_))), "expected no intermediate transaction::prepare calls, got {ops:?}");
    assert_clearance_and_short_clean(&mut s);

    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(bytes(&s), before_bytes);

    // 2) Pre-existing shorted relation island with a stacked duplicate branch: glossing must
    // refuse atomically with `affected_short` via the shared relation check.
    let mut shorted = bridged_split_with(Bridge::Pads, |s, pt| {
        let layer = tests::copper_layers(s)[0];
        let branch = [pt, at(pt.x_nm, pt.y_nm + 2 * MM)];
        tests::route(s, layer, &branch).unwrap();
        tests::route(s, layer, &branch).unwrap();
    });
    let dup_tracks = all_tracks(&shorted);
    assert_eq!(dup_tracks.len(), 2);
    let violations = shorts(&shorted, 0);
    assert_eq!(violations.len(), 1);
    let named: Vec<_> = violations[0].items.iter().filter_map(|item| item.split_once(':')).collect();
    let fp_idx = tests::view(&shorted).footprints().position(|f| f.id == named[0].0).unwrap();
    let fp_ref = pick(&mut shorted, fp_idx, "fp.origin", None);
    add_relation(&mut shorted, "aligned", origin(), fp_ref);
    let shorted_board = board(&shorted);
    let saved = bytes(&shorted);
    for strength in ["off", "strong"] {
        let params = json!({
            "board": shorted_board,
            "tracks": dup_tracks,
            "strength": strength,
            "expected_revision": shorted.revision(),
        });
        let (error, err_ops) = trace(|| unchanged(&mut shorted, |s| s.execute(GLOSS_TRACKS, &params)));
        assert_eq!(error.details()["reason"], "affected_short", "strength={strength}: {error:?}");
        assert!(err_ops.iter().any(|op| matches!(op, Op::VerifyReferences)), "{err_ops:?}");
        assert!(!err_ops.iter().any(|op| matches!(op, Op::Publish(_))), "{err_ops:?}");
        assert_eq!(bytes(&shorted), saved);
    }
}

/// Regression (F1): `pcb.gloss_tracks` excludes length-matched paths (even when only one
/// matched path's U-detour is selected), preserves constrained copper and undo history on
/// both preview and apply, still glosses unconstrained tracks selected alongside it, and
/// refuses boards whose matching-group path endpoint is missing.
#[test]
fn gloss_protects_matched_paths_and_refuses_missing_endpoint() {
    use crate::board::route_length::signal_path::tests::{chain_fixture, netted_pad, resistor, route_u};
    let (mut s, parts) = chain_fixture(&vec![resistor(); 4], &[((0, "2"), (1, "1")), ((2, "2"), (3, "1"))]);
    let mut path_tracks = Vec::new();
    let members = [0, 2].map(|i| {
        let before_ids: BTreeSet<Uuid> = all_tracks(&s).into_iter().collect();
        let (from, _, a) = netted_pad(&s, &parts[i]);
        let (to, _, b) = netted_pad(&s, &parts[i + 1]);
        route_u(&mut s, a, b, 4 * MM);
        let added_ids: Vec<Uuid> = all_tracks(&s).into_iter().filter(|id| !before_ids.contains(id)).collect();
        assert_eq!(added_ids.len(), 3);
        path_tracks.push(added_ids);
        json!({"kind": "path", "from": from, "to": to})
    });
    let group = json!({
        "expected_revision": s.revision(),
        "name": "TX",
        "members": members,
        "reference": null,
        "tolerance": {"kind": "absolute", "length_nm": 1_000_000},
        "max_pair_skew_nm": 150_000,
    });
    s.execute(crate::board::matching_groups::CREATE, &group).unwrap();

    // Also place an unconstrained U-detour well clear of the matched paths.
    let front = tests::copper_layers(&s)[0];
    let before_free: BTreeSet<Uuid> = all_tracks(&s).into_iter().collect();
    add(&mut s, front, DEFAULT_WIDTH_NM, &[at(6 * MM, 12 * MM), at(6 * MM, 16 * MM), at(12 * MM, 16 * MM), at(12 * MM, 12 * MM)]);
    let free_tracks: Vec<Uuid> = all_tracks(&s).into_iter().filter(|id| !before_free.contains(id)).collect();
    assert_eq!(free_tracks.len(), 3);

    // 1) Selecting only the U-detour on ONE matched path must leave copper and history untouched
    // across preview and apply (and across every gloss strength).
    let first_path = &path_tracks[0];
    let before = s.snapshot().unwrap();
    let history = (s.revision(), s.undo.len());
    for strength in ["off", "weak", "strong"] {
        for dry_run in [true, false] {
            let report = gloss(&mut s, first_path, strength, dry_run);
            assert_eq!(report["changed"], false, "strength={strength} dry_run={dry_run}: {report}");
            assert_eq!(report["before"], json!([]));
            assert_eq!(report["after"], json!([]));
            assert_eq!(report["removed"], json!([]));
            assert_eq!(report["reshaped"], json!([]));
            assert_eq!(report["skipped"], json!([{"reason": "length_matched", "tracks": first_path}]));
            assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
            assert_eq!(history, (s.revision(), s.undo.len()));
        }
    }

    // 2) Selecting both the matched U and an unconstrained U glosses only the unconstrained U.
    let first_path_before: Vec<Track> = tests::view(&s).tracks().iter().filter(|t| first_path.contains(&t.id)).cloned().collect();
    let mut mixed = first_path.clone();
    mixed.extend(&free_tracks);
    let preview = gloss(&mut s, &mixed, "strong", true);
    assert_eq!(preview["changed"], true);
    assert_eq!(preview["skipped"], json!([{"reason": "length_matched", "tracks": first_path}]));
    assert_eq!(preview["length_before_nm"], 14 * MM as u64);
    assert_eq!(preview["length_after_nm"], 6 * MM as u64);
    assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(history, (s.revision(), s.undo.len()));

    let applied = gloss(&mut s, &mixed, "strong", false);
    assert_eq!(applied["changed"], true);
    assert_eq!(applied["skipped"], json!([{"reason": "length_matched", "tracks": first_path}]));
    assert_eq!(s.revision(), history.0 + 1);
    assert_eq!(s.undo.len(), history.1 + 1);
    let first_path_after: Vec<Track> = tests::view(&s).tracks().iter().filter(|t| first_path.contains(&t.id)).cloned().collect();
    assert_eq!(first_path_after, first_path_before, "matched path tracks must remain untouched");
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(tests::view(&s).tracks().len(), 9);

    // 3) Deleting an endpoint footprint makes the matching group unresolvable: refuse preview and apply.
    let delete = json!({"items": {"footprints": [parts[0]]}, "expected_revision": s.revision()});
    s.execute(crate::board::clipboard::DELETE, &delete).unwrap();
    let broken_before = s.snapshot().unwrap();
    let broken_history = (s.revision(), s.undo.len());
    for dry_run in [true, false] {
        let params = json!({
            "board": board(&s),
            "tracks": free_tracks,
            "strength": "strong",
            "dry_run": dry_run,
            "expected_revision": s.revision(),
        });
        assert!(
            matches!(s.execute(GLOSS_TRACKS, &params), Err(CommandError::Unavailable(message)) if message.contains("Matching group TX")),
            "expected Unavailable naming Matching group TX for dry_run={dry_run}"
        );
        assert!(std::sync::Arc::ptr_eq(&broken_before, &s.snapshot().unwrap()));
        assert_eq!(broken_history, (s.revision(), s.undo.len()));
    }
}

/// Regression (F1): `pcb.gloss_tracks` excludes a differential-pair member (including a
/// selected U-detour on just one side of the pair), preserving copper and undo history on
/// both preview and apply while still allowing unconstrained tracks to gloss.
#[test]
fn gloss_protects_differential_pair_member() {
    use super::pair_route::tests::fixture;
    let mut f = fixture();
    let pos_start_fp = f.start[0]["footprint"].as_str().unwrap().to_owned();
    let pos_start_pad = f.start[0]["pad"].as_str().unwrap().to_owned();
    let pos_end_fp = f.end[0]["footprint"].as_str().unwrap().to_owned();
    let pos_end_pad = f.end[0]["pad"].as_str().unwrap().to_owned();
    let pad_center = |s: &Session, fp: &str, pad: &str| {
        tests::view(s).footprints().find(|item| item.id == fp).unwrap().pads.iter().find(|item| item.number == pad).unwrap().center
    };
    let a = pad_center(&f.s, &pos_start_fp, &pos_start_pad);
    let b = pad_center(&f.s, &pos_end_fp, &pos_end_pad);

    // Route a clear 3 mm U-detour on only the positive side of the differential pair.
    add(&mut f.s, f.layer, DEFAULT_WIDTH_NM, &[a, at(a.x_nm, a.y_nm - 3 * MM), at(b.x_nm, a.y_nm - 3 * MM), b]);
    let pair_tracks = all_tracks(&f.s);
    assert_eq!(pair_tracks.len(), 3);

    // Also route an unconstrained U-detour well away from the pair.
    let before_free: BTreeSet<Uuid> = pair_tracks.iter().copied().collect();
    add(&mut f.s, f.layer, DEFAULT_WIDTH_NM, &[at(6 * MM, 22 * MM), at(6 * MM, 26 * MM), at(12 * MM, 26 * MM), at(12 * MM, 22 * MM)]);
    let free_tracks: Vec<Uuid> = all_tracks(&f.s).into_iter().filter(|id| !before_free.contains(id)).collect();
    assert_eq!(free_tracks.len(), 3);

    let before = f.s.snapshot().unwrap();
    let history = (f.s.revision(), f.s.undo.len());
    for strength in ["off", "weak", "strong"] {
        for dry_run in [true, false] {
            let report = gloss(&mut f.s, &pair_tracks, strength, dry_run);
            assert_eq!(report["changed"], false, "strength={strength} dry_run={dry_run}: {report}");
            assert_eq!(report["before"], json!([]));
            assert_eq!(report["after"], json!([]));
            assert_eq!(report["removed"], json!([]));
            assert_eq!(report["reshaped"], json!([]));
            assert_eq!(report["skipped"], json!([{"reason": "differential_pair", "tracks": pair_tracks}]));
            assert!(std::sync::Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
            assert_eq!(history, (f.s.revision(), f.s.undo.len()));
        }
    }

    let pair_before: Vec<Track> = tests::view(&f.s).tracks().iter().filter(|t| pair_tracks.contains(&t.id)).cloned().collect();
    let mut mixed = pair_tracks.clone();
    mixed.extend(&free_tracks);
    let applied = gloss(&mut f.s, &mixed, "strong", false);
    assert_eq!(applied["changed"], true);
    assert_eq!(applied["skipped"], json!([{"reason": "differential_pair", "tracks": pair_tracks}]));
    assert_eq!(f.s.revision(), history.0 + 1);
    let pair_after: Vec<Track> = tests::view(&f.s).tracks().iter().filter(|t| pair_tracks.contains(&t.id)).cloned().collect();
    assert_eq!(pair_after, pair_before, "differential pair member must remain untouched");
}

/// Regression (F1): `pcb.gloss_tracks` refuses a shortcut across a filled zone that would sever
/// the zone-only connection between two distant same-net vias (in both preview and apply, and via
/// the browser worker fill bridge) with unchanged revision and history; once an alternate path
/// connects those vias, preview and apply succeed and one Undo restores the detour.
#[test]
fn gloss_refuses_shortcut_that_severs_zone_bridge_until_alternate_path_exists() {
    let mut s = tests::routed_fixture();
    crate::board::drc::tests::outline_square(&mut s, -100, -100, 250);
    let (_, _, target) = crate::board::power::tests::command::drop_command::net_pads(&s);
    let [front, back] = tests::copper_layers(&s)[..] else { panic!("two copper layers") };
    let mut vias = Vec::new();
    for x in [0, 20] {
        let before: Vec<_> = tests::view(&s).vias().iter().map(|via| via.id).collect();
        let via = json!({"at":at(x * MM, 40 * MM),"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()});
        s.apply(crate::ADD_VIA, &via).unwrap();
        vias.extend(tests::view(&s).vias().iter().filter(|via| !before.contains(&via.id)).map(|via| via.id));
    }
    s.apply(crate::SET_VIA_NET, &json!({"vias":vias,"target":target,"expected_revision":s.revision()})).unwrap();
    // Arch-shaped pour joining the two vias at y=40 mm via a bridge at y=46..48 mm.
    // A U-detour going over the arch at y=45..51 mm encloses neither via, so homotopy allows
    // the horizontal shortcut at y=45 mm across both stems of the arch, severing the pour.
    let outline = [
        at(-2 * MM, 38 * MM),
        at(6 * MM, 38 * MM),
        at(6 * MM, 46 * MM),
        at(14 * MM, 46 * MM),
        at(14 * MM, 38 * MM),
        at(22 * MM, 38 * MM),
        at(22 * MM, 42 * MM),
        at(16 * MM, 42 * MM),
        at(16 * MM, 48 * MM),
        at(4 * MM, 48 * MM),
        at(4 * MM, 42 * MM),
        at(-2 * MM, 42 * MM),
    ];
    s.apply(crate::board::zones::ADD_ZONE, &json!({"layer":front,"target":target,"points":outline,"expected_revision":s.revision()})).unwrap();
    let before_tracks: BTreeSet<Uuid> = all_tracks(&s).into_iter().collect();
    add(&mut s, front, DEFAULT_WIDTH_NM, &[at(MM, 45 * MM), at(MM, 51 * MM), at(19 * MM, 51 * MM), at(19 * MM, 45 * MM)]);
    let detour: Vec<Uuid> = all_tracks(&s).into_iter().filter(|id| !before_tracks.contains(id)).collect();
    assert_eq!(detour.len(), 3);
    let joined = |s: &Session| {
        let fill = crate::board::fill::compute(tests::view(s)).unwrap();
        fill.copper.vias[&vias[0]] == fill.copper.vias[&vias[1]]
    };
    assert!(joined(&s));

    let before = s.snapshot().unwrap();
    let history = (s.revision(), s.undo.len());
    for dry_run in [true, false] {
        let params = json!({
            "board": board(&s),
            "tracks": detour,
            "scope": "selected",
            "strength": "strong",
            "dry_run": dry_run,
            "expected_revision": s.revision(),
        });
        assert!(
            matches!(s.execute(GLOSS_TRACKS, &params), Err(CommandError::InvalidParams(message)) if message.contains("filled zone")),
            "expected filled-zone refusal for dry_run={dry_run}"
        );
        assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!(history, (s.revision(), s.undo.len()));
    }

    // Browser worker fill bridge runs the same check without blocking the UI thread.
    let preview_params = json!({
        "board": board(&s),
        "tracks": detour,
        "scope": "selected",
        "strength": "strong",
        "dry_run": true,
        "expected_revision": s.revision(),
    });
    let mut job = s.prepare_copper_edit(GLOSS_TRACKS, &preview_params).unwrap();
    assert!(job.browser_fill_request().is_none());
    let mut worker_fills = 0usize;
    while !job.step(64) {
        if let Some(request) = job.next_browser_fill_request() {
            worker_fills += 1;
            job.accept_browser_fill(&crate::board::fill::worker::execute(&request)).unwrap();
        }
    }
    assert!(worker_fills >= 2, "expected before/after worker fills, got {worker_fills}");
    assert!(matches!(job.take_result(), Err(CommandError::InvalidParams(message)) if message.contains("filled zone")));
    assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(history, (s.revision(), s.undo.len()));

    // With an alternate back-copper path between the vias, glossing across the zone is safe.
    add(&mut s, back, DEFAULT_WIDTH_NM, &[at(0, 40 * MM), at(20 * MM, 40 * MM)]);
    let rev_before = s.revision();
    let undo_before = s.undo.len();
    let preview = gloss(&mut s, &detour, "strong", true);
    assert_eq!(preview["changed"], true, "{preview}");
    assert_eq!((s.revision(), s.undo.len()), (rev_before, undo_before));

    let applied = gloss(&mut s, &detour, "strong", false);
    assert_eq!(applied["changed"], true, "{applied}");
    assert_eq!((s.revision(), s.undo.len()), (rev_before + 1, undo_before + 1));
    assert!(tests::view(&s).tracks().iter().any(|t| {
        let ends = [t.start, t.end];
        ends == [at(MM, 45 * MM), at(19 * MM, 45 * MM)] || ends == [at(19 * MM, 45 * MM), at(MM, 45 * MM)]
    }));
    assert!(joined(&s));

    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(tests::view(&s).tracks().iter().filter(|t| detour.contains(&t.id)).count(), 3);
    assert!(joined(&s));
}

/// Assign board-local nets to tracks: each entry is `(net_id, name, track_ids)`.
fn assign_local_nets(session: &mut Session, nets: &[(u32, &str, &[Uuid])]) {
    use crate::board::local_nets::{LocalNets, Row};
    let mut project = session.project().unwrap().clone();
    let board = std::sync::Arc::make_mut(&mut project.board);
    let mut rows = Vec::new();
    for &(id, name, tracks) in nets {
        rows.push(Row::Net { id, name: name.into() });
        rows.extend(tracks.iter().map(|&object| Row::Copper { object, net: id }));
    }
    board.local_nets = std::sync::Arc::new(LocalNets::from_rows(rows, board).unwrap());
    session.open_snapshot(std::sync::Arc::new(project));
}

/// Regression (F1): when a chain's only `board.local_nets` assignment lives on a higher-UUID
/// segment removed by glossing or collinear merging, the surviving lower-UUID track inherits that
/// local net across sweeps, apply, and Undo.
#[test]
fn gloss_preserves_board_local_net_from_removed_higher_uuid_segment() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    // 3-segment U-detour shortened to 1 segment by strong gloss.
    add(&mut s, front, DEFAULT_WIDTH_NM, &[at(0, 10 * MM), at(0, 14 * MM), at(6 * MM, 14 * MM), at(6 * MM, 10 * MM)]);
    let detour = all_tracks(&s);
    assert_eq!(detour.len(), 3);
    // 2-segment collinear run merged into 1 segment by `strength: "off"` (`merge::apply_to_project`).
    let before_collinear: BTreeSet<Uuid> = detour.iter().copied().collect();
    add(&mut s, front, DEFAULT_WIDTH_NM, &[at(0, 20 * MM), at(3 * MM, 20 * MM), at(6 * MM, 20 * MM)]);
    let collinear: Vec<Uuid> = all_tracks(&s).into_iter().filter(|id| !before_collinear.contains(id)).collect();
    assert_eq!(collinear.len(), 2);

    // Put each local net ONLY on the highest-UUID segment that will be removed.
    assign_local_nets(&mut s, &[(1, "LOCAL_GLOSS", &detour[2..3]), (2, "LOCAL_MERGE", &collinear[1..2])]);
    let gloss_net = s.project().unwrap().board.local_nets.copper(detour[2]).unwrap();
    let merge_net = s.project().unwrap().board.local_nets.copper(collinear[1]).unwrap();
    assert!(s.project().unwrap().board.local_nets.copper(detour[0]).is_none());
    assert!(s.project().unwrap().board.local_nets.copper(collinear[0]).is_none());

    let gloss_report = gloss(&mut s, &detour, "strong", false);
    assert_eq!(gloss_report["changed"], true, "{gloss_report}");
    assert_eq!(s.project().unwrap().board.local_nets.copper(detour[0]), Some(gloss_net));
    assert!(s.project().unwrap().board.local_nets.copper(detour[2]).is_none());

    let merge_report = gloss(&mut s, &collinear, "off", false);
    assert_eq!(merge_report["changed"], true, "{merge_report}");
    assert_eq!(s.project().unwrap().board.local_nets.copper(collinear[0]), Some(merge_net));
    assert!(s.project().unwrap().board.local_nets.copper(collinear[1]).is_none());

    // Undo restores the collinear run and then the detour with their original local-net owners.
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(s.project().unwrap().board.local_nets.copper(collinear[1]), Some(merge_net));
    assert!(s.project().unwrap().board.local_nets.copper(collinear[0]).is_none());
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(s.project().unwrap().board.local_nets.copper(detour[2]), Some(gloss_net));
    assert!(s.project().unwrap().board.local_nets.copper(detour[0]).is_none());
}

/// Regression (F1): `pcb.gloss_tracks` skips chains whose segments carry conflicting
/// `board.local_nets` assignments and reports them in `skipped` with reason `"local_nets"`.
#[test]
fn gloss_skips_chain_with_conflicting_board_local_nets() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    add(&mut s, front, DEFAULT_WIDTH_NM, &[at(0, 10 * MM), at(0, 14 * MM), at(6 * MM, 14 * MM), at(6 * MM, 10 * MM)]);
    let detour = all_tracks(&s);
    assert_eq!(detour.len(), 3);
    assign_local_nets(&mut s, &[(1, "LOCAL_A", &detour[0..1]), (2, "LOCAL_B", &detour[2..3])]);
    let net_a = s.project().unwrap().board.local_nets.copper(detour[0]).unwrap();
    let net_b = s.project().unwrap().board.local_nets.copper(detour[2]).unwrap();
    let history = (s.revision(), s.undo.len());

    let report = gloss(&mut s, &detour, "strong", false);
    assert_eq!(report["changed"], false, "{report}");
    assert_eq!(report["skipped"], json!([{"reason": "local_nets", "tracks": detour}]));
    assert_eq!((s.revision(), s.undo.len()), history);
    assert_eq!(s.project().unwrap().board.local_nets.copper(detour[0]), Some(net_a));
    assert_eq!(s.project().unwrap().board.local_nets.copper(detour[2]), Some(net_b));
}

/// Regression (F2): `pcb.gloss_tracks` must not touch or bridge a separate copper island of the
/// same net lying directly on the shortcut line between two connected vias.
#[test]
fn gloss_does_not_bridge_separate_same_net_island_on_shortcut_path() {
    let mut s = tests::routed_fixture();
    let (_, _, target) = crate::board::power::tests::command::drop_command::net_pads(&s);
    let front = tests::copper_layers(&s)[0];
    let mut vias = Vec::new();
    for x in [0, 10, 5] {
        let before: Vec<_> = tests::view(&s).vias().iter().map(|via| via.id).collect();
        let via = json!({"at": at(x * MM, 40 * MM), "via_diameter_nm": 600_000, "via_drill_nm": 300_000, "expected_revision": s.revision()});
        s.apply(crate::ADD_VIA, &via).unwrap();
        vias.extend(tests::view(&s).vias().iter().filter(|via| !before.contains(&via.id)).map(|via| via.id));
    }
    let [via_a, via_b, via_c] = [vias[0], vias[1], vias[2]];
    s.apply(crate::SET_VIA_NET, &json!({"vias": vias, "target": target, "expected_revision": s.revision()})).unwrap();

    // U-detour connecting `via_a` and `via_b`; `via_c` sits on the straight shortcut line `y = 40 mm`
    // as a separate same-net copper island (on the swept loop boundary, not strictly inside it).
    let before_tracks: BTreeSet<Uuid> = all_tracks(&s).into_iter().collect();
    add(&mut s, front, DEFAULT_WIDTH_NM, &[at(0, 40 * MM), at(0, 46 * MM), at(10 * MM, 46 * MM), at(10 * MM, 40 * MM)]);
    let detour: Vec<Uuid> = all_tracks(&s).into_iter().filter(|id| !before_tracks.contains(id)).collect();
    assert_eq!(detour.len(), 3);

    let copper_before = tests::view(&s).copper().unwrap();
    assert_eq!(copper_before.vias[&via_a], copper_before.vias[&via_b]);
    assert_ne!(copper_before.vias[&via_c], copper_before.vias[&via_a]);

    let _report = gloss(&mut s, &detour, "strong", false);
    let copper_after = tests::view(&s).copper().unwrap();
    assert_eq!(copper_after.vias[&via_a], copper_after.vias[&via_b], "connected endpoints must stay joined");
    assert_ne!(copper_after.vias[&via_c], copper_after.vias[&via_a], "separate same-net island on the shortcut line must not be bridged");
    assert_clearance_and_short_clean(&mut s);
}

/// Regression (F1): `pcb.gloss_tracks` refuses a shortcut that lifts a foreign U-detour out of a
/// filled zone when refilling the zone would join two previously separate same-net vias (in both
/// preview and apply, and via the browser worker fill bridge); once an alternate path already
/// connects those vias, preview and apply succeed and Undo restores the detour.
#[test]
fn gloss_refuses_shortcut_that_joins_separate_zone_islands_until_alternate_path_exists() {
    let mut s = tests::routed_fixture();
    crate::board::drc::tests::outline_square(&mut s, -100, -100, 250);
    let (_, _, target) = crate::board::power::tests::command::drop_command::net_pads(&s);
    let [front, back] = tests::copper_layers(&s)[..] else { panic!("two copper layers") };
    let mut vias = Vec::new();
    for x in [0, 20] {
        let before: Vec<_> = tests::view(&s).vias().iter().map(|via| via.id).collect();
        let via = json!({"at": at(x * MM, 40 * MM), "via_diameter_nm": 600_000, "via_drill_nm": 300_000, "expected_revision": s.revision()});
        s.apply(crate::ADD_VIA, &via).unwrap();
        vias.extend(tests::view(&s).vias().iter().filter(|via| !before.contains(&via.id)).map(|via| via.id));
    }
    s.apply(crate::SET_VIA_NET, &json!({"vias": vias, "target": target, "expected_revision": s.revision()})).unwrap();
    let outline = [at(-2 * MM, 39 * MM), at(22 * MM, 39 * MM), at(22 * MM, 41 * MM), at(-2 * MM, 41 * MM)];
    s.apply(crate::board::zones::ADD_ZONE, &json!({"layer": front, "target": target, "points": outline, "expected_revision": s.revision()})).unwrap();

    let before_tracks: BTreeSet<Uuid> = all_tracks(&s).into_iter().collect();
    add(&mut s, front, DEFAULT_WIDTH_NM, &[at(8 * MM, 43 * MM), at(8 * MM, 37 * MM), at(12 * MM, 37 * MM), at(12 * MM, 43 * MM)]);
    let detour: Vec<Uuid> = all_tracks(&s).into_iter().filter(|id| !before_tracks.contains(id)).collect();
    assert_eq!(detour.len(), 3);

    let joined = |project: &crate::Project| {
        let fill = crate::board::fill::compute(project.board_view(project.board_target().unwrap()).unwrap()).unwrap();
        fill.copper.vias[&vias[0]] == fill.copper.vias[&vias[1]]
    };

    let before = s.snapshot().unwrap();
    assert!(!joined(&before), "vias must start in separate filled-zone islands");
    let mut shortcut = (*before).clone();
    {
        let board = std::sync::Arc::make_mut(&mut shortcut.board);
        let first = detour[0];
        board.tracks.retain(|t| !detour.contains(&t.id) || t.id == first);
        let pos = board.tracks.binary_search_by_key(&first, |t| t.id).unwrap();
        board.tracks[pos].start = at(8 * MM, 43 * MM);
        board.tracks[pos].end = at(12 * MM, 43 * MM);
    }
    assert!(joined(&shortcut), "shortcutting out of the zone neck must join the two vias");

    let history = (s.revision(), s.undo.len());
    for dry_run in [true, false] {
        let params = json!({
            "board": board(&s),
            "tracks": detour,
            "scope": "selected",
            "strength": "strong",
            "dry_run": dry_run,
            "expected_revision": s.revision(),
        });
        assert!(
            matches!(
                s.execute(GLOSS_TRACKS, &params),
                Err(CommandError::InvalidParams(message)) if message.contains("filled zone") && message.contains("connect") && !message.contains("disconnect")
            ),
            "expected filled-zone join refusal for dry_run={dry_run}"
        );
        assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!(history, (s.revision(), s.undo.len()));
    }

    // Browser worker fill bridge runs the same join check without blocking the UI thread.
    let preview_params = json!({
        "board": board(&s),
        "tracks": detour,
        "scope": "selected",
        "strength": "strong",
        "dry_run": true,
        "expected_revision": s.revision(),
    });
    let mut job = s.prepare_copper_edit(GLOSS_TRACKS, &preview_params).unwrap();
    assert!(job.browser_fill_request().is_none());
    let mut worker_fills = 0usize;
    while !job.step(64) {
        if let Some(request) = job.next_browser_fill_request() {
            worker_fills += 1;
            job.accept_browser_fill(&crate::board::fill::worker::execute(&request)).unwrap();
        }
    }
    assert!(worker_fills >= 2, "expected before/after worker fills, got {worker_fills}");
    assert!(matches!(
        job.take_result(),
        Err(CommandError::InvalidParams(message)) if message.contains("filled zone") && message.contains("connect") && !message.contains("disconnect")
    ));
    assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(history, (s.revision(), s.undo.len()));

    // Once an alternate back-copper path already connects the two vias, glossing preserves connectivity.
    add(&mut s, back, DEFAULT_WIDTH_NM, &[at(0, 40 * MM), at(20 * MM, 40 * MM)]);
    assert!(joined(&s.snapshot().unwrap()));
    let rev_before = s.revision();
    let undo_before = s.undo.len();
    let preview = gloss(&mut s, &detour, "strong", true);
    assert_eq!(preview["changed"], true, "{preview}");
    assert_eq!((s.revision(), s.undo.len()), (rev_before, undo_before));

    let applied = gloss(&mut s, &detour, "strong", false);
    assert_eq!(applied["changed"], true, "{applied}");
    assert_eq!((s.revision(), s.undo.len()), (rev_before + 1, undo_before + 1));
    assert!(tests::view(&s).tracks().iter().any(|t| {
        let ends = [t.start, t.end];
        ends == [at(8 * MM, 43 * MM), at(12 * MM, 43 * MM)] || ends == [at(12 * MM, 43 * MM), at(8 * MM, 43 * MM)]
    }));
    assert!(joined(&s.snapshot().unwrap()));

    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(tests::view(&s).tracks().iter().filter(|t| detour.contains(&t.id)).count(), 3);
    assert!(joined(&s.snapshot().unwrap()));
}

/// A shortcut that keeps copper clearance to a via land but comes too close to its hole is not
/// taken. The via lies below the detour, so the straight line is the same path otherwise.
#[test]
fn gloss_keeps_the_hole_to_copper_rule() {
    let mut s = tests::routed_fixture();
    set_clearance(&mut s, IPC_2221A_B4_50V_SPACING_NM);
    let front = tests::copper_layers(&s)[0];
    add(&mut s, front, DEFAULT_WIDTH_NM, &[at(0, 10 * MM), at(0, 14 * MM), at(6 * MM, 14 * MM), at(6 * MM, 10 * MM)]);
    let detour = all_tracks(&s);
    // 0.165 mm from the land and 0.315 mm from the hole to a 0.25 mm track along y = 10 mm.
    let via = json!({"board": board(&s), "at": at(3 * MM, 10 * MM - 590_000), "via_diameter_nm": 600_000, "via_drill_nm": 300_000,
        "expected_revision": s.revision()});
    s.apply(crate::ADD_VIA, &via).unwrap();
    assert_eq!(gloss(&mut s, &detour, "strong", true)["length_after_nm"], 6 * MM);

    let rules = crate::board::rules::Values { clearance_nm: IPC_2221A_B4_50V_SPACING_NM, ..Default::default() };
    let params = json!({"board": board(&s), "rules": rules, "hole_spacing": {"hole_to_copper_nm": 350_000}, "expected_revision": s.revision()});
    s.apply(SET_RULES, &params).unwrap();
    let counts = |s: &mut Session| s.execute(CHECK_DESIGN, &json!({"board": board(s)})).unwrap()["design_check"]["counts"].clone();
    let before = counts(&mut s);
    let report = gloss(&mut s, &detour, "strong", false);
    assert!(report["length_after_nm"].as_i64().unwrap() > 6 * MM, "{report}");
    assert_eq!(counts(&mut s), before);
    assert!(before.get("hole_to_copper").is_none_or(|count| count == 0), "{before}");
}

/// A shortcut that gives one thermal pad its spoke back and takes one from another is refused in
/// preview and apply, although the number of design check findings stays the same.
#[test]
fn gloss_refuses_a_thermal_finding_that_replaces_another() {
    use crate::board::zones::{ADD_ZONE, Connection, Options};
    let mut s = tests::routed_fixture();
    set_clearance(&mut s, IPC_2221A_B4_50V_SPACING_NM);
    crate::board::drc::tests::outline_square(&mut s, -100, -100, 250);
    let front = tests::copper_layers(&s)[0];
    let (_, pads, target) = crate::board::power::tests::command::drop_command::net_pads(&s);
    let outline = [at(-3 * MM, -4 * MM), at(25 * MM, -4 * MM), at(25 * MM, 8 * MM), at(-3 * MM, 8 * MM)];
    let options = Options { connection: Connection::Thermal, clearance_nm: Some(200_000), ..Options::default() };
    s.apply(ADD_ZONE, &json!({"layer":front,"target":target,"points":outline,"options":options,"expected_revision":s.revision()})).unwrap();
    let [(a, pad_a), (b, pad_b)] = [0, 1].map(|index| {
        let (_, pad, center) = &pads[index];
        (*center, format!("{}:{}", pad["footprint"].as_str().unwrap(), pad["pad"].as_str().unwrap()))
    });
    // The neighbouring pad blocks one spoke and this copper the north one, so both pads need
    // their south spoke. Pad edges are 0.3 mm from the center.
    for center in [a, b] {
        let y = center.y_nm + 800_000;
        add(&mut s, front, 500_000, &[at(center.x_nm - 500_000, y), at(center.x_nm + 500_000, y)]);
    }
    let blocks = all_tracks(&s);
    // The route runs under pad A and back around; its shortcut runs under pad B.
    let y = b.y_nm - 900_000;
    let (from, to) = (at(b.x_nm - 1_500_000, y), at(b.x_nm + 1_500_000, y));
    let corners = [at(a.x_nm - 1_500_000, y), at(a.x_nm - 1_500_000, y - 3 * MM), at(to.x_nm, y - 3 * MM)];
    add(&mut s, front, DEFAULT_WIDTH_NM, &[from, corners[0], corners[1], corners[2], to]);
    let route: Vec<Uuid> = all_tracks(&s).into_iter().filter(|id| !blocks.contains(id)).collect();
    let fill = crate::board::fill::compute(tests::view(&s)).unwrap();
    let starved: Vec<_> = fill.problems.iter().flat_map(|problem| problem.items.clone()).collect();
    assert_eq!(starved, [pad_a]);

    let before = s.snapshot().unwrap();
    let history = (s.revision(), s.undo.len());
    for dry_run in [true, false] {
        let params = json!({"board":board(&s),"tracks":route,"strength":"strong","dry_run":dry_run,"expected_revision":s.revision()});
        let refused = s.execute(GLOSS_TRACKS, &params);
        assert!(
            matches!(&refused, Err(CommandError::InvalidParams(message)) if message.contains(&pad_b) && message.contains("thermal spokes")),
            "{refused:?}"
        );
        assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!(history, (s.revision(), s.undo.len()));
    }
}

/// A detour from `anchor` 10 mm up, across and down to `end`, and an unselected branch from the
/// same anchor to `far`. Returns the session, the detour's tracks and the branch.
fn branched_detour(anchor: Point, end: Point, far: Point) -> (Session, Vec<Uuid>, Uuid) {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let top = anchor.y_nm + 10 * MM;
    add(&mut s, front, DEFAULT_WIDTH_NM, &[anchor, at(anchor.x_nm, top), at(end.x_nm, top), end]);
    let selected = all_tracks(&s);
    add(&mut s, front, DEFAULT_WIDTH_NM, &[anchor, far]);
    let branch = all_tracks(&s).into_iter().find(|id| !selected.contains(id)).unwrap();
    (s, selected, branch)
}

/// A shortcut never encloses a branch that leaves an end of the chain and stops inside the detour,
/// not even in two steps, the first of which would run along the branch.
#[test]
fn gloss_does_not_enclose_a_branch_attached_to_the_chain_end() {
    let (anchor, end) = (at(0, 50 * MM), at(10 * MM, 50 * MM));
    let straight = |s: &Session| {
        let direct = |track: &Track| (track.start == anchor && track.end == end) || (track.start == end && track.end == anchor);
        tests::view(s).tracks().iter().any(direct)
    };
    // A branch pointing away from the detour leaves the straight shortcut free.
    let (mut s, selected, _) = branched_detour(anchor, end, at(-4 * MM, 46 * MM));
    gloss(&mut s, &selected, "strong", false);
    assert!(straight(&s));

    let (mut s, selected, branch) = branched_detour(anchor, end, at(4 * MM, 54 * MM));
    gloss(&mut s, &selected, "strong", false);
    assert!(!straight(&s), "the straight shortcut would enclose the branch");
    assert!(all_tracks(&s).contains(&branch));
}

/// A shortcut never crosses a branch that leaves an end of the chain, whether or not the branch
/// has its midpoint inside the detour.
#[test]
fn gloss_does_not_cross_a_branch_attached_to_the_chain_end() {
    let (anchor, end) = (at(0, 50 * MM), at(10 * MM, 52 * MM));
    for far in [at(12 * MM, 51 * MM), at(40 * MM, 55 * MM)] {
        let (mut s, selected, branch) = branched_detour(anchor, end, far);
        gloss(&mut s, &selected, "strong", false);
        let tracks = tests::view(&s).tracks().to_vec();
        let own = tracks.iter().find(|track| track.id == branch).unwrap();
        for track in tracks.iter().filter(|track| track.id != branch && track.start != anchor && track.end != anchor) {
            assert!(segment_distance(own.start, own.end, track.start, track.end) > 0., "{track:?} crosses the branch to {far:?}");
        }
    }
}

/// A shortcut never touches a connected track or via beside it, even when their centers stay
/// outside the detour and no centerlines meet: that contact would close a loop.
#[test]
fn gloss_does_not_touch_connected_copper_beside_the_shortcut() {
    let (anchor, end) = (at(0, 50 * MM), at(10 * MM, 50 * MM));
    // The shortest route is straight from the anchor to the end, whichever way the chain is walked.
    // The branch turns back toward it and stops at `tip`, with or without a via there.
    for (tip, via, clear) in [
        (at(8 * MM, 49_900_000), false, false),
        (at(8 * MM, 49_000_000), false, true),
        (at(5 * MM, 49_700_000), true, false),
        (at(5 * MM, 49_000_000), true, true),
    ] {
        let (mut s, selected, _) = branched_detour(anchor, end, at(0, 48 * MM));
        let front = tests::copper_layers(&s)[0];
        add(&mut s, front, DEFAULT_WIDTH_NM, &[at(0, 48 * MM), tip]);
        if via {
            let via = json!({
                "at": tip,
                "via_diameter_nm": DEFAULT_VIA_DIAMETER_NM,
                "via_drill_nm": DEFAULT_VIA_DRILL_NM,
                "expected_revision": s.revision(),
            });
            s.apply(ADD_VIA, &via).unwrap();
        }
        let report = gloss(&mut s, &selected, "strong", false);
        assert_eq!(report["changed"], true, "the corners can still be cut: {report}");
        let tracks = tests::view(&s).tracks().to_vec();
        let straight = tracks.iter().any(|track| [track.start, track.end] == [anchor, end] || [track.start, track.end] == [end, anchor]);
        assert_eq!(straight, clear, "tip {tip:?}, via {via}: {tracks:?}");
        let repeat: Vec<Uuid> = selected.into_iter().filter(|id| tracks.iter().any(|track| track.id == *id)).collect();
        assert_eq!(gloss(&mut s, &repeat, "strong", false)["changed"], false);
    }
}

/// The horizontal-first elbow would overlap the returning branch tip by 0.15 mm
/// without a centerline crossing. The other elbow is just as short and clears it.
#[test]
fn gloss_avoids_a_returning_branch_tip_at_the_elbow() {
    let (start, end) = (at(0, 50 * MM), at(10 * MM, 52 * MM));
    let (turn, tip) = (at(0, 48 * MM), at(8 * MM, 49_900_000));
    let (mut s, selected, _) = branched_detour(start, end, turn);
    let front = tests::copper_layers(&s)[0];
    add(&mut s, front, DEFAULT_WIDTH_NM, &[turn, tip]);
    let preview = gloss(&mut s, &selected, "strong", true);
    let report = gloss(&mut s, &selected, "strong", false);
    assert_eq!(preview["after"], report["after"]);
    assert_eq!(report["length_after_nm"], 10_828_427);
    for track in tests::view(&s).tracks().iter().filter(|t| selected.contains(&t.id)) {
        assert!(segment_distance(turn, tip, track.start, track.end) > DEFAULT_WIDTH_NM as f64, "{track:?}");
    }
}

/// A shortcut whose corner is close to a chain end never touches a connected track that passes
/// just clear of that end.
#[test]
fn gloss_does_not_touch_a_connected_track_that_passes_a_chain_end() {
    let start = at(0, 50 * MM + 150_000);
    let end = at(10 * MM, 50 * MM);
    // Turning the board half a turn around the middle of the chain swaps its ends.
    let turned = |point: Point| at(start.x_nm + end.x_nm - point.x_nm, start.y_nm + end.y_nm - point.y_nm);
    // Each of the two shortest elbows has its corner about 0.21 mm from one end. A branch from that
    // end turns back and passes the end at 0.28 mm, but the corner at only 0.19 mm.
    for (tip, clear) in [(at(7_900_000, 51 * MM), false), (at(7_900_000, 53 * MM), true)] {
        let mut s = tests::routed_fixture();
        set_clearance(&mut s, 20_000);
        let front = tests::copper_layers(&s)[0];
        let middle = [at(5 * MM, 55 * MM), at(5 * MM, 45 * MM)];
        add(&mut s, front, DEFAULT_WIDTH_NM, &[start, at(0, 55 * MM), middle[0], middle[1], at(10 * MM, 45 * MM), end]);
        let selected = all_tracks(&s);
        let branch = [end, at(12 * MM, 48 * MM), at(12 * MM, 49_800_000), at(11_500_000, 49_800_000), tip];
        add(&mut s, front, DEFAULT_WIDTH_NM, &branch);
        add(&mut s, front, DEFAULT_WIDTH_NM, &branch.map(turned));
        let unselected: Vec<Uuid> = all_tracks(&s).into_iter().filter(|id| !selected.contains(id)).collect();
        assert_eq!(unselected.len(), 8);

        gloss(&mut s, &selected, "strong", false);
        let tracks = tests::view(&s).tracks().to_vec();
        let own: Vec<&Track> = tracks.iter().filter(|track| !unselected.contains(&track.id)).collect();
        assert_eq!(own.len() == 2, clear, "an elbow has two segments: {own:?}");
        for [from, to] in [[branch[3], tip], [turned(branch[3]), turned(tip)]] {
            for track in &own {
                let distance = segment_distance(from, to, track.start, track.end);
                assert!(distance > DEFAULT_WIDTH_NM as f64, "{track:?} touches the passing track: {distance}");
            }
        }
    }
}

/// A connected track that touches one end of the chain and passes just clear of the other must not
/// be touched by a shortcut corner near that other end.
#[test]
fn gloss_does_not_touch_a_branch_from_one_chain_end_near_the_other() {
    let (start, end) = (at(0, 50 * MM + 150_000), at(10 * MM, 50 * MM));
    // The shallow branch passes `end` at 0.3 mm and the corner near `end` at 0.15 mm. Even the
    // elbow near `start` would overlap it for more than 6 mm along y = 50 mm. The steep branch
    // leaves the same start elbow clear beyond the retained end contact.
    for (tip, allow_start) in [(at(20 * MM, 50 * MM + 450_000), false), (at(20 * MM, 90 * MM + 150_000), true)] {
        let mut s = tests::routed_fixture();
        set_clearance(&mut s, 20_000);
        let front = tests::copper_layers(&s)[0];
        add(&mut s, front, DEFAULT_WIDTH_NM, &[start, at(0, 40 * MM), at(10 * MM, 40 * MM), end]);
        let selected = all_tracks(&s);
        add(&mut s, front, DEFAULT_WIDTH_NM, &[start, tip]);
        let branch = all_tracks(&s).into_iter().find(|id| !selected.contains(id)).unwrap();

        gloss(&mut s, &selected, "strong", false);
        let tracks = tests::view(&s).tracks().to_vec();
        let has_corner = |corner: Point| tracks.iter().any(|track| track.id != branch && (track.start == corner || track.end == corner));
        assert!(!has_corner(at(10 * MM - 150_000, 50 * MM + 150_000)), "{tracks:?}");
        assert_eq!(has_corner(at(150_000, 50 * MM)), allow_start, "{tracks:?}");
    }
}

/// Assign ascending IDs along the requested walk. Only the path is selected; the remaining
/// pairs model branches or obstacles and must survive preview and apply unchanged.
fn gloss_walk(path: &[Point], reverse: bool, fixed: &[[Point; 2]], strength: &str) -> (Vec<Track>, Vec<Track>, Value) {
    gloss_walk_with_width(path, reverse, fixed, DEFAULT_WIDTH_NM, strength)
}

/// Run the same preview and apply checks with a separate width for the retained tracks.
fn gloss_walk_with_width(path: &[Point], reverse: bool, fixed: &[[Point; 2]], width: i64, strength: &str) -> (Vec<Track>, Vec<Track>, Value) {
    let mut s = tests::routed_fixture();
    set_clearance(&mut s, 20_000);
    let layer = tests::copper_layers(&s)[0];
    let mut project = s.project().unwrap().clone();
    let tracks = &mut std::sync::Arc::make_mut(&mut project.board).tracks;
    let mut walk = path.to_vec();
    if reverse {
        walk.reverse();
    }
    let legs = walk.windows(2).map(|p| [p[0], p[1]]).chain(fixed.iter().copied());
    for (i, [start, end]) in legs.enumerate() {
        let width_nm = if i < path.len() - 1 { DEFAULT_WIDTH_NM } else { width };
        tracks.push(Track { id: Uuid::from_u128(i as u128 + 1), layer, width_nm, start, end, locked: false });
    }
    let before = tracks.clone();
    let selected: Vec<_> = before[..path.len() - 1].iter().map(|track| track.id).collect();
    s.open_snapshot(std::sync::Arc::new(project));
    let preview = gloss(&mut s, &selected, strength, true);
    assert_eq!(tests::view(&s).tracks(), before);
    let report = gloss(&mut s, &selected, strength, false);
    assert_eq!(preview["after"], report["after"]);
    assert_eq!(preview["length_after_nm"], report["length_after_nm"]);
    let after = tests::view(&s).tracks().to_vec();
    assert!(after.ends_with(&before[selected.len()..]));
    (before[..selected.len()].to_vec(), after[..after.len() - fixed.len()].to_vec(), report)
}

/// A track spanning both chain ends must not be covered by the shortcut, even when the
/// centerlines are parallel and all four tips lie inside the two retained end contacts.
#[test]
fn gloss_keeps_the_gap_between_two_end_contacts() {
    // At 0.4 mm the expanded end discs overlap. At 0.3 mm even one 45° allowance
    // could cover the full collinear shortcut, but the original end caps are separate.
    for span in [10 * MM, 400_000, 300_000] {
        let (start, end) = (at(0, 50 * MM), at(span, 50 * MM));
        let path = [start, at(0, 60 * MM), at(span, 60 * MM), end];
        for offset in [Some(100_000), Some(0), None] {
            let fixed = if let Some(dy) = offset {
                let y = start.y_nm - dy;
                vec![[at(0, y), at(span, y)]]
            } else {
                // Separate outgoing tracks touch only at the retained ends.
                vec![[start, at(-2 * MM, 50 * MM)], [end, at(span + 2 * MM, 50 * MM)]]
            };
            for reverse in [false, true] {
                let (_, _, report) = gloss_walk(&path, reverse, &fixed, "strong");
                assert_eq!(report["length_after_nm"] == span, offset.is_none(), "{span}, {offset:?}, reverse={reverse}: {report}");
            }
        }
    }
}

/// Two short tracks can bridge the gap together. Neither reaches the opposite anchor,
/// but at y=49.82 mm their round tips share copper inside the straight shortcut.
#[test]
fn gloss_keeps_separate_contacts_even_when_the_obstacle_is_split() {
    let path = [at(0, 50 * MM), at(0, 60 * MM), at(320_000, 60 * MM), at(320_000, 50 * MM)];
    for reverse in [false, true] {
        for (length, clear) in [(70_000, false), (30_000, true)] {
            let y = 49_820_000;
            let fixed = [[at(0, y), at(length, y)], [at(320_000 - length, y), at(320_000, y)]];
            let (_, _, report) = gloss_walk(&path, reverse, &fixed, "strong");
            assert_eq!(report["length_after_nm"] == 320_000, clear, "{report}");
        }
    }
}

/// Count the patches on the two symmetric vertical tips below, independently of the
/// planner. Each tip has one run: adjacent hits share a vertex cap. Their common lens
/// contains its center and fits in a disc of radius sqrt(r² - dy²) around that center.
/// These fixtures either cover the center or clear that entire disc.
fn tip_patches(path: &[Track], tips: &[[Point; 2]; 2], center: Point, radius: f64) -> usize {
    for &[a, b] in tips {
        let mut hits = 0;
        let mut joints = 0;
        for (i, leg) in path.iter().enumerate() {
            let reach = radius + leg.width_nm as f64 / 2.;
            if segment_distance(a, b, leg.start, leg.end) <= reach {
                hits += 1;
                for p in [leg.start, leg.end] {
                    if segment_distance(a, b, p, p) <= reach && path[..i].iter().any(|t| t.start == p || t.end == p) {
                        joints += 1;
                    }
                }
            }
        }
        assert_eq!(hits, joints + 1, "{path:?}");
    }
    let dy = (tips[0][0].y_nm - center.y_nm) as f64;
    if dy > radius {
        return 2;
    }
    let lens = (radius * radius - dy * dy).sqrt();
    let gap = path.iter().map(|t| segment_distance(center, center, t.start, t.end) - t.width_nm as f64 / 2.).fold(f64::INFINITY, f64::min);
    assert!(gap <= 0. || gap > lens, "ambiguous lens: {path:?}");
    if gap <= 0. { 1 } else { 2 }
}

/// Both tips meet the same retained end. Away from the splice their lens is clear
/// of the original route but would be covered by the straight cut. Separate tips
/// and a lens already on the splice are legal controls.
#[test]
fn gloss_keeps_separate_patches_at_an_interior_splice() {
    let p = |x: i64, y: i64| at(5 * MM + x, 50 * MM + y);
    let path = [p(-50_000, 0), p(0, 0), p(MM, MM), p(2 * MM, 0)];
    for (x, dy, clear) in [(360_000, 1_120_000, false), (360_000, 1_140_000, true), (0, 1_120_000, true)] {
        let tips = [1_i64, -1].map(|sign| [p(x, sign * dy), p(x, sign * (dy + 20_000))]);
        for reverse in [false, true] {
            let (before, after, report) = gloss_walk_with_width(&path, reverse, &tips, 2_250_000, "weak");
            let patches = |tracks: &[Track]| tip_patches(tracks, &tips, p(x, 0), 1_125_000.);
            assert_eq!(patches(&before), if x == 0 { 1 } else { 2 });
            assert_eq!(patches(&after), patches(&before), "{report}");
            assert_eq!(non_joint_contacts(&after), non_joint_contacts(&before));
            assert_eq!(report["length_after_nm"] == 2_050_000, clear, "reverse={reverse}: {report}");
        }
    }
}

/// The short horizontal step leaves the next diagonal's cap inside the splice joint.
/// This is a continuous bend, not a second contact after a trip around the chain.
#[test]
fn gloss_keeps_a_short_contiguous_bend_at_the_splice() {
    let path = [at(0, 50 * MM), at(0, 60 * MM), at(5 * MM, 55 * MM), at(5_150_000, 55 * MM), at(6_150_000, 56 * MM)];
    for reverse in [false, true] {
        let (_, after, _) = gloss_walk(&path, reverse, &[], "weak");
        assert_eq!(after.len(), 3, "{after:?}");
        assert!(after.iter().any(|t| [t.start, t.end].contains(&path[0]) && [t.start, t.end].contains(&path[2])));
    }
}

/// Both legs clear the wide track at the elbow vertex, but the copper inside the
/// bend can still join their two end contacts. Moving the track down 65 µm leaves
/// both ends connected and opens a gap between the contacts on the short elbow.
#[test]
fn gloss_keeps_the_gap_inside_an_elbow_over_a_wide_track() {
    let (a, b) = (at(0, 50 * MM), at(384_000, 50_160_000));
    let corner = at(160_000, b.y_nm);
    let bridge = at(211_000, 50_038_000);
    for reverse in [false, true] {
        for (drop_nm, clear) in [(0, false), (65_000, true)] {
            let mut s = tests::routed_fixture();
            set_clearance(&mut s, 20_000);
            let layer = tests::copper_layers(&s)[0];
            let mut project = s.project().unwrap().clone();
            let tracks = &mut std::sync::Arc::make_mut(&mut project.board).tracks;
            // The lowest UUID starts the walk, so exercise both directions deterministically.
            let mut path = [a, at(0, 60 * MM), at(b.x_nm, 60 * MM), b];
            if reverse {
                path.reverse();
            }
            let selected = [1, 2, 3].map(Uuid::from_u128);
            for (id, leg) in selected.into_iter().zip(path.windows(2)) {
                tracks.push(Track { id, layer, width_nm: DEFAULT_WIDTH_NM, start: leg[0], end: leg[1], locked: false });
            }
            let wide = Track {
                id: Uuid::from_u128(4),
                layer,
                width_nm: 2_250_000,
                start: at(-1_950_000, 47_920_000 - drop_nm),
                end: at(2_850_000, 49_920_000 - drop_nm),
                locked: false,
            };
            tracks.push(wide.clone());
            s.open_snapshot(std::sync::Arc::new(project));
            let preview = gloss(&mut s, &selected, "strong", true);
            let report = gloss(&mut s, &selected, "strong", false);
            assert_eq!(preview["after"], report["after"]);
            assert_eq!(preview["length_after_nm"], report["length_after_nm"]);
            assert_eq!(report["length_after_nm"] == 450_274, clear, "reverse={reverse}: {report}");
            let after = tests::view(&s).tracks().to_vec();
            assert!(after.contains(&wide));
            let own = after.iter().filter(|track| selected.contains(&track.id));
            assert_eq!(own.clone().any(|track| track.start == corner || track.end == corner), clear, "{after:?}");
            if !clear {
                for track in own {
                    assert!(segment_distance(bridge, bridge, track.start, track.end) > 125_000., "{track:?}");
                }
            }
        }
    }
}

/// A non-incident elbow leg must not add a separate copper contact with a wide track that
/// only touches the other end of the chain. Lowering the wide track by 20 µm leaves the
/// original end attached and clears the horizontal leg so the short elbow is accepted.
#[test]
fn gloss_keeps_a_non_incident_elbow_leg_off_an_end_attached_wide_track() {
    let (b, a) = (at(10 * MM, 50_164_000), at(0, 50 * MM));
    let corner = at(164_000, b.y_nm);
    let second_contact = at(500_000, 50_042_000);
    for reverse in [false, true] {
        for (drop_nm, clear) in [(0, false), (20_000, true)] {
            let mut s = tests::routed_fixture();
            set_clearance(&mut s, 20_000);
            let layer = tests::copper_layers(&s)[0];
            let mut project = s.project().unwrap().clone();
            let tracks = &mut std::sync::Arc::make_mut(&mut project.board).tracks;
            // IDs 1, 2, 3 follow B -> (10, 60) -> (0, 60) -> A when `reverse` is false.
            let mut path = [b, at(10 * MM, 60 * MM), at(0, 60 * MM), a];
            if reverse {
                path.reverse();
            }
            let selected = [1, 2, 3].map(Uuid::from_u128);
            for (id, leg) in selected.into_iter().zip(path.windows(2)) {
                tracks.push(Track { id, layer, width_nm: DEFAULT_WIDTH_NM, start: leg[0], end: leg[1], locked: false });
            }
            let wide = Track {
                id: Uuid::from_u128(4),
                layer,
                width_nm: 2_250_000,
                start: at(500_000, 46_920_000 - drop_nm),
                end: at(500_000, 48_920_000 - drop_nm),
                locked: false,
            };
            tracks.push(wide.clone());
            s.open_snapshot(std::sync::Arc::new(project));
            // Both placements stay attached to A and clear of B.
            assert!(segment_distance(a, a, wide.start, wide.end) < 1_250_000.);
            assert!(segment_distance(b, b, wide.start, wide.end) > 1_250_000.);

            let preview = gloss(&mut s, &selected, "strong", true);
            let report = gloss(&mut s, &selected, "strong", false);
            assert_eq!(preview["after"], report["after"]);
            assert_eq!(preview["length_after_nm"], report["length_after_nm"]);
            assert_eq!(report["length_after_nm"] == 10_067_931, clear, "reverse={reverse}, drop={drop_nm}: {report}");

            let after = tests::view(&s).tracks().to_vec();
            assert!(after.contains(&wide));
            let own: Vec<&Track> = after.iter().filter(|track| selected.contains(&track.id)).collect();
            assert_eq!(own.iter().any(|track| track.start == corner || track.end == corner), clear, "{after:?}");
            for track in &own {
                if track.start != a && track.end != a {
                    assert!(segment_distance(wide.start, wide.end, track.start, track.end) > 1_250_000., "{track:?}");
                }
                if !clear {
                    assert!(segment_distance(second_contact, second_contact, track.start, track.end) > 125_000., "{track:?}");
                }
            }
            let surviving: Vec<Uuid> = own.iter().map(|track| track.id).collect();
            assert_eq!(gloss(&mut s, &surviving, "strong", false)["changed"], false);
        }
    }
}

/// Count copper contacts independently of the planner. These walks have no short bends:
/// a contact between any two segments without a common vertex would be a new loop.
fn non_joint_contacts(tracks: &[Track]) -> usize {
    let mut count = 0;
    for (index, a) in tracks.iter().enumerate() {
        for b in &tracks[..index] {
            if [a.start, a.end].iter().any(|p| *p == b.start || *p == b.end) {
                continue;
            }
            if segment_distance(a.start, a.end, b.start, b.end) <= (a.width_nm + b.width_nm) as f64 / 2. {
                count += 1;
            }
        }
    }
    count
}

/// The diagonal-first shortcut runs past a retained bend. Move the bend along and
/// across the diagonal, including just inside and just outside copper tangency. The
/// two little obstacles prevent later cuts from removing the bend under observation.
#[test]
fn gloss_preserves_contact_count_across_retained_bends() {
    let a = at(0, 50 * MM);
    let c = at(12 * MM, 60 * MM);
    for x in [4 * MM, 5 * MM, 6 * MM] {
        for gap in [100_000, 250_000, 353_553, 353_554, 500_000] {
            let y = a.y_nm + x + gap;
            let path = [a, at(c.x_nm, a.y_nm), c, at(x, 60 * MM + c.x_nm - x), at(x, y), at(x - 2 * MM, y)];
            let fixed = [
                [a, at(3 * MM, 47 * MM)],
                [at(10_500_000, 60_400_000), at(10_700_000, 60_400_000)],
                [at(x - 800_000, y + 600_000), at(x - 600_000, y + 600_000)],
            ];
            for reverse in [false, true] {
                let (before, after, report) = gloss_walk(&path, reverse, &fixed, "weak");
                assert_eq!(non_joint_contacts(&before), 0);
                assert_eq!(non_joint_contacts(&after), non_joint_contacts(&before), "x={x}, gap={gap}, reverse={reverse}: {after:?}");
                assert_eq!(report["changed"], true, "{report}");
                let corner = if gap < 353_554 { at(2 * MM, 50 * MM) } else { at(10 * MM, 60 * MM) };
                assert!(after.iter().any(|t| [t.start, t.end].contains(&corner)), "x={x}, gap={gap}, reverse={reverse}: {after:?}");
            }
        }
    }
}

/// The diagonal meets a horizontal trunk at the start or a vertical one at the end.
/// Its 45° copper overlap at the joint is not a second contact, split trunk or not.
#[test]
fn gloss_keeps_diagonal_junctions_at_either_end() {
    let (start, end) = (at(0, 50 * MM), at(10 * MM, 60 * MM));
    for [a, joint, b] in [[at(-10 * MM, 50 * MM), start, at(10 * MM, 50 * MM)], [at(10 * MM, 50 * MM), end, at(10 * MM, 70 * MM)]] {
        for split in [false, true] {
            let mut s = tests::routed_fixture();
            let front = tests::copper_layers(&s)[0];
            add(&mut s, front, DEFAULT_WIDTH_NM, &[start, at(0, 60 * MM), end]);
            let selected = all_tracks(&s);
            if split {
                add(&mut s, front, DEFAULT_WIDTH_NM, &[a, joint]);
                add(&mut s, front, DEFAULT_WIDTH_NM, &[joint, b]);
            } else {
                add(&mut s, front, DEFAULT_WIDTH_NM, &[a, b]);
            }
            let retained = |s: &Session| tests::view(s).tracks().iter().filter(|t| !selected.contains(&t.id)).cloned().collect::<Vec<_>>();
            let before = retained(&s);
            assert_eq!(before.len(), if split { 2 } else { 1 });
            let preview = gloss(&mut s, &selected, "strong", true);
            let report = gloss(&mut s, &selected, "strong", false);
            assert_eq!(preview["after"], report["after"]);
            assert_eq!(report["length_after_nm"], 14_142_136, "{joint:?}, split={split}: {report}");
            assert_eq!(report["corners_after"], 0);
            assert_eq!(retained(&s), before);
        }
    }
}
