#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Loop-removal regressions on boards built through the shared production commands.
use super::*;
use crate::persistence::{decode_documents, encode_documents};

const MM: i64 = 1_000_000;

fn at(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

fn board(session: &Session) -> Uuid {
    session.project().unwrap().board_target().unwrap().board
}

fn all_tracks(session: &Session) -> Vec<Uuid> {
    tests::view(session).tracks().iter().map(|track| track.id).collect()
}

fn all_vias(session: &Session) -> Vec<Uuid> {
    tests::view(session).vias().iter().map(|via| via.id).collect()
}

/// Which pads share an island, independent of island numbering and track identities.
fn pad_groups(session: &Session) -> BTreeSet<BTreeSet<(String, String)>> {
    let copper = tests::view(session).copper().unwrap();
    let mut groups: BTreeMap<usize, BTreeSet<(String, String)>> = BTreeMap::new();
    for (pad, island) in copper.pads {
        groups.entry(island).or_default().insert(pad);
    }
    groups.into_values().collect()
}

/// Three pad centers on the shared ACCEPTED net, ordered by X coordinate.
fn accepted_pads(session: &Session) -> Vec<Point> {
    let mut pads: Vec<Point> = tests::view(session)
        .footprints()
        .flat_map(|fp| fp.pads.into_iter())
        .filter(|pad| pad.net.as_deref() == Some("ACCEPTED"))
        .map(|pad| pad.center)
        .collect();
    pads.sort_by_key(|p| (p.x_nm, p.y_nm));
    pads
}

/// First pad center on a net other than ACCEPTED, for short-refusal checks.
fn other_net_pad(session: &Session) -> Point {
    tests::view(session)
        .footprints()
        .flat_map(|fp| fp.pads.into_iter())
        .find(|pad| pad.net.is_some() && pad.net.as_deref() != Some("ACCEPTED"))
        .unwrap()
        .center
}

/// Route a horizontal detour between two pads at the chosen Y offset.
fn detour(from: Point, to: Point, y_nm: i64) -> Vec<Point> {
    vec![from, at(from.x_nm, y_nm), at(to.x_nm, y_nm), to]
}

fn add(session: &mut Session, layer: Uuid, width_nm: i64, points: &[Point]) {
    session
        .apply(ADD_TRACKS, &json!({"board":board(session),"layer":layer,"width_nm":width_nm,"points":points,"expected_revision":session.revision()}))
        .unwrap();
}

fn reroute(session: &mut Session, layer: Uuid, width_nm: i64, points: &[Point], dry_run: bool) -> Value {
    let params = json!({
        "board": board(session),
        "layer": layer,
        "width_nm": width_nm,
        "points": points,
        "remove_loops": true,
        "dry_run": dry_run,
        "expected_revision": session.revision(),
    });
    let result = session.execute(ADD_TRACKS, &params).unwrap();
    assert_eq!(result["revision"], session.revision());
    result["loop_removal"].clone()
}

/// Done test: routing a new path parallel to an old one removes the old redundant segments
/// in the same undo step, keeps pad connectivity unchanged, and survives save/reopen.
#[test]
fn reroute_removes_old_parallel_loop_in_one_undoable_step() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (a, b) = (pads[0], pads[1]);

    // Old path goes above (y = +6mm).
    add(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, 6 * MM));
    let old_tracks = all_tracks(&s);
    assert_eq!(old_tracks.len(), 3);
    let before_groups = pad_groups(&s);
    let before_snapshot = s.snapshot().unwrap();
    let before_bytes = encode_documents(before_snapshot.clone()).unwrap();
    let revision = s.revision();

    // New parallel path goes below (y = -4mm) with remove_loops: true.
    let report = reroute(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, -4 * MM), false);
    assert_eq!(s.revision(), revision + 1, "re-route and loop removal are one edit");
    assert_eq!(report["changed"], true);
    assert_eq!(report["dry_run"], false);
    assert_eq!(report["removed_tracks"], json!(old_tracks));
    assert_eq!(report["removed_vias"], json!([]));
    assert_eq!(report["kept_narrower"], json!([]));
    assert_eq!(report["kept_locked"], json!([]));
    assert_eq!(report["added_tracks"].as_array().unwrap().len(), 3);
    assert_eq!(all_tracks(&s).len(), 3, "only the new route remains");
    assert_eq!(pad_groups(&s), before_groups, "pad connectivity is unchanged");

    // Save and reopen preserves the exact copper state.
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.board.tracks, tests::view(&s).tracks());
    assert_eq!(encode_documents(reopened).unwrap(), saved);

    // One undo restores the old route and removes the new one.
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before_bytes);
    crate::assert_same_content(&before_snapshot, &s.snapshot().unwrap());

    // Redo reapplies both the new route and the old loop removal.
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
}

/// A dry run reports the loop removal diff without changing snapshot, revision or undo history.
#[test]
fn dry_run_reports_loop_removal_without_changing_board() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (a, b) = (pads[0], pads[1]);

    add(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, 6 * MM));
    let old_tracks = all_tracks(&s);
    let snapshot = s.snapshot().unwrap();
    let revision = s.revision();
    let can_undo = s.inspect()["can_undo"].clone();

    let preview = reroute(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, -4 * MM), true);
    assert_eq!(preview["dry_run"], true);
    assert_eq!(preview["changed"], true);
    assert_eq!(preview["removed_tracks"], json!(old_tracks));
    assert_eq!(preview["added_tracks"].as_array().unwrap().len(), 3);
    assert!(std::sync::Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), revision);
    assert_eq!(s.inspect()["can_undo"], can_undo);

    let applied = reroute(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, -4 * MM), false);
    assert_eq!(applied["dry_run"], false);
    assert_eq!(applied["removed_tracks"], preview["removed_tracks"]);
    assert_eq!(all_tracks(&s).len(), 3);
}

/// Omitting `remove_loops` (or setting it false) preserves parallel paths for deliberate rings.
#[test]
fn default_route_keeps_existing_parallel_path() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (a, b) = (pads[0], pads[1]);

    add(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, 6 * MM));
    add(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, -4 * MM));
    assert_eq!(all_tracks(&s).len(), 6);
}

/// When the new route is narrower than the old path, the old path is kept and reported.
#[test]
fn narrower_new_route_keeps_old_path_and_reports_it() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (a, b) = (pads[0], pads[1]);

    // Old path is 0.50 mm wide.
    add(&mut s, front, 500_000, &detour(a, b, 6 * MM));
    let old_tracks = all_tracks(&s);
    assert_eq!(old_tracks.len(), 3);

    // New path is narrower (0.25 mm): old path must stay and be reported in kept_narrower.
    let report = reroute(&mut s, front, 250_000, &detour(a, b, -4 * MM), false);
    assert_eq!(report["changed"], false);
    assert_eq!(report["removed_tracks"], json!([]));
    assert_eq!(report["kept_narrower"], json!(old_tracks));
    assert_eq!(report["kept_locked"], json!([]));
    assert_eq!(all_tracks(&s).len(), 6, "both old and new paths remain");
}

/// Locked segments in the old path prevent removing that old chain and are reported in `kept_locked`.
#[test]
fn locked_old_copper_is_kept_and_reported() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (a, b) = (pads[0], pads[1]);

    add(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, 6 * MM));
    let old_tracks = all_tracks(&s);
    let locked_id = old_tracks[1];
    s.apply(SET_COPPER_LOCKED, &json!({"board":board(&s),"tracks":[locked_id],"locked":true,"expected_revision":s.revision()})).unwrap();

    let report = reroute(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, -4 * MM), false);
    assert_eq!(report["changed"], false);
    assert_eq!(report["removed_tracks"], json!([]));
    assert_eq!(report["kept_locked"], json!([locked_id]));
    assert_eq!(all_tracks(&s).len(), 6, "locked old path is left intact");
}

/// Copper outside the newly closed cycle (mid-track stubs, dangling antennas, branches to
/// other pads, and pre-existing rings elsewhere on the net) is untouched.
#[test]
fn copper_outside_the_cycle_is_untouched() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (a, b, c) = (pads[0], pads[1], pads[2]);

    // 1. Mid-track route between a and b: a -> p1 -> p2 -> b (three segments).
    let p1 = at(a.x_nm, 6 * MM);
    let p2 = at(b.x_nm, 6 * MM);
    add(&mut s, front, DEFAULT_WIDTH_NM, &[a, p1, p2, b]);
    let middle_id = tests::view(&s).tracks().iter().find(|t| (t.start == p1 && t.end == p2) || (t.start == p2 && t.end == p1)).unwrap().id;

    // 2. Dangling antenna off pad a going down (clear of neighboring pads, must NOT be removed).
    add(&mut s, front, DEFAULT_WIDTH_NM, &[a, at(a.x_nm, -2 * MM)]);
    // 3. Branch from pad b to pad c (plus a pre-existing deliberate ring between b and c).
    add(&mut s, front, DEFAULT_WIDTH_NM, &detour(b, c, 8 * MM));
    add(&mut s, front, DEFAULT_WIDTH_NM, &detour(b, c, -6 * MM));
    let before_count = all_tracks(&s).len();
    let before_groups = pad_groups(&s);

    // Re-route only the middle segment p1 -> p2 via y = 10mm.
    let report = reroute(&mut s, front, DEFAULT_WIDTH_NM, &[p1, at(p1.x_nm, 10 * MM), at(p2.x_nm, 10 * MM), p2], false);
    assert_eq!(report["changed"], true);
    assert_eq!(report["removed_tracks"], json!([middle_id]), "only the replaced middle segment is removed");
    assert_eq!(all_tracks(&s).len(), before_count - 1 + 3);
    assert_eq!(pad_groups(&s), before_groups);
}

/// A route that joins two points on one side of a ring that already existed shares a
/// biconnected block with that ring, yet removes neither of its sides.
#[test]
fn pre_existing_ring_sharing_the_new_loop_keeps_both_sides() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (a, b) = (pads[0], pads[1]);

    // Deliberate ring between a and b: one side above (y = +6mm), one below (y = -4mm).
    let p1 = at(a.x_nm, 6 * MM);
    let p2 = at(b.x_nm, 6 * MM);
    add(&mut s, front, DEFAULT_WIDTH_NM, &[a, p1, p2, b]);
    add(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, -4 * MM));
    let ring = all_tracks(&s);
    assert_eq!(ring.len(), 6);
    let before_groups = pad_groups(&s);
    let revision = s.revision();

    // New route p1 -> y = 10mm -> p2 closes a loop in the same block as the whole ring.
    let report = reroute(&mut s, front, DEFAULT_WIDTH_NM, &[p1, at(p1.x_nm, 10 * MM), at(p2.x_nm, 10 * MM), p2], false);
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(report["changed"], false);
    assert_eq!(report["removed_tracks"], json!([]));
    assert_eq!(report["removed_vias"], json!([]));
    assert_eq!(report["kept_narrower"], json!([]));
    assert_eq!(report["kept_locked"], json!([]));
    assert!(ring.iter().all(|id| all_tracks(&s).contains(id)), "both sides of the ring remain");
    assert_eq!(all_tracks(&s).len(), 6 + 3);
    assert_eq!(pad_groups(&s), before_groups);
}

/// Sides of a pre-existing ring are kept as a ring: a wider or locked side is not reported in
/// `kept_narrower` or `kept_locked`, because it was never removable.
#[test]
fn pre_existing_ring_is_not_reported_as_narrower_or_locked() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (a, b) = (pads[0], pads[1]);

    // The upper side is 0.50 mm wide and its middle segment is locked.
    let p1 = at(a.x_nm, 6 * MM);
    let p2 = at(b.x_nm, 6 * MM);
    add(&mut s, front, 500_000, &[a, p1, p2, b]);
    let middle = tests::view(&s).tracks().iter().find(|t| (t.start == p1 && t.end == p2) || (t.start == p2 && t.end == p1)).unwrap().id;
    s.apply(SET_COPPER_LOCKED, &json!({"board":board(&s),"tracks":[middle],"locked":true,"expected_revision":s.revision()})).unwrap();
    add(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, -4 * MM));
    let ring = all_tracks(&s);

    let report = reroute(&mut s, front, DEFAULT_WIDTH_NM, &[p1, at(p1.x_nm, 10 * MM), at(p2.x_nm, 10 * MM), p2], false);
    assert_eq!(report["changed"], false);
    assert_eq!(report["removed_tracks"], json!([]));
    assert_eq!(report["kept_narrower"], json!([]));
    assert_eq!(report["kept_locked"], json!([]));
    assert!(ring.iter().all(|id| all_tracks(&s).contains(id)));
}

/// Multi-layer old loops remove their now-redundant internal vias, while locked vias
/// preserve the old chain and are reported in `kept_locked`.
#[test]
fn multi_layer_loop_removes_redundant_old_vias_and_respects_via_locks() {
    let mut s = tests::routed_fixture();
    let layers = tests::copper_layers(&s);
    let (front, back) = (layers[0], layers[1]);
    let pads = accepted_pads(&s);
    let (a, b) = (pads[0], pads[1]);

    // Old path switches Front -> Back -> Front with two vias at vertices 1 and 2.
    s.apply(
        ADD_TRACKS,
        &json!({
            "board": board(&s),
            "layer": front,
            "width_nm": DEFAULT_WIDTH_NM,
            "points": detour(a, b, 6 * MM),
            "layer_changes": [{"at": 1, "layer": back}, {"at": 2, "layer": front}],
            "via_diameter_nm": DEFAULT_VIA_DIAMETER_NM,
            "via_drill_nm": DEFAULT_VIA_DRILL_NM,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    let old_tracks = all_tracks(&s);
    let old_vias = all_vias(&s);
    assert_eq!(old_tracks.len(), 3);
    assert_eq!(old_vias.len(), 2);
    let before_groups = pad_groups(&s);

    // New single-layer path on Front replaces the old multi-layer path and its two vias.
    let report = reroute(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, -4 * MM), false);
    assert_eq!(report["changed"], true);
    assert_eq!(report["removed_tracks"], json!(old_tracks));
    assert_eq!(report["removed_vias"], json!(old_vias));
    assert_eq!(all_vias(&s).len(), 0);
    assert_eq!(pad_groups(&s), before_groups);

    // Undo restores both tracks and vias in one step.
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(all_tracks(&s), old_tracks);
    assert_eq!(all_vias(&s), old_vias);

    // Locking one internal via protects the old chain and reports the locked via.
    s.apply(SET_COPPER_LOCKED, &json!({"board":board(&s),"vias":[old_vias[0]],"locked":true,"expected_revision":s.revision()})).unwrap();
    let kept = reroute(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, -4 * MM), false);
    assert_eq!(kept["changed"], false);
    assert_eq!(kept["removed_tracks"], json!([]));
    assert_eq!(kept["removed_vias"], json!([]));
    assert_eq!(kept["kept_locked"], json!([old_vias[0]]));
    assert_eq!(all_vias(&s), old_vias);
}

/// An unlocked via with an explicit net assignment protects its old chain and is reported in `kept_locked`.
#[test]
fn unlocked_via_with_explicit_net_assignment_is_kept_and_reported() {
    let mut s = tests::routed_fixture();
    let layers = tests::copper_layers(&s);
    let (front, back) = (layers[0], layers[1]);
    let pads = accepted_pads(&s);
    let (a, b) = (pads[0], pads[1]);

    // Route on front -> via -> back -> via -> front.
    let v1 = at(a.x_nm, 6 * MM);
    let v2 = at(b.x_nm, 6 * MM);
    let route_params = json!({
        "board": board(&s),
        "layer": front,
        "width_nm": DEFAULT_WIDTH_NM,
        "points": [a, v1, v2, b],
        "layer_changes": [{"at": 1, "layer": back}, {"at": 2, "layer": front}],
        "expected_revision": s.revision(),
    });
    s.apply(ADD_TRACKS, &route_params).unwrap();
    let old_vias = all_vias(&s);
    assert_eq!(old_vias.len(), 2);

    // Assign an explicit net to the first unlocked via.
    let via_net = tests::view(&s).copper_nets().unwrap()[&old_vias[0]].clone();
    let target = s.project().unwrap().inspect_net_registry().unwrap()["nets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"].as_str() == Some(via_net.as_str()))
        .map(|row| json!({"kind": "derived", "anchor": row["anchor"]}))
        .unwrap();
    s.apply(crate::SET_VIA_NET, &json!({"vias": [old_vias[0]], "target": target, "expected_revision": s.revision()})).unwrap();
    assert!(!tests::view(&s).vias().iter().find(|v| v.id == old_vias[0]).unwrap().locked);
    assert!(tests::view(&s).vias().iter().find(|v| v.id == old_vias[0]).unwrap().net_assignment.is_some());

    // Re-routing with remove_loops must keep the old chain and report the assigned via in kept_locked.
    let kept = reroute(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, -4 * MM), false);
    assert_eq!(kept["changed"], false);
    assert_eq!(kept["removed_tracks"], json!([]));
    assert_eq!(kept["removed_vias"], json!([]));
    assert_eq!(kept["kept_locked"], json!([old_vias[0]]));
    assert_eq!(all_vias(&s), old_vias);
}

/// An unlocked via with a test-point mark keeps its old path in both the preview and the
/// applied re-route: it is reported as kept, and its mark, lock state and net stay unchanged.
#[test]
fn unlocked_test_point_via_blocks_loop_removal_in_preview_and_commit() {
    let mut s = tests::routed_fixture();
    let layers = tests::copper_layers(&s);
    let (front, back) = (layers[0], layers[1]);
    let pads = accepted_pads(&s);
    let (a, b) = (pads[0], pads[1]);
    s.apply(
        ADD_TRACKS,
        &json!({
            "board": board(&s), "layer": front, "width_nm": DEFAULT_WIDTH_NM,
            "points": detour(a, b, 6 * MM),
            "layer_changes": [{"at": 1, "layer": back}, {"at": 2, "layer": front}],
            "via_diameter_nm": DEFAULT_VIA_DIAMETER_NM, "via_drill_nm": DEFAULT_VIA_DRILL_NM,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    let old_vias = all_vias(&s);
    assert_eq!(old_vias.len(), 2);
    let marked = old_vias[0];
    s.apply(
        crate::SET_TEST_POINT,
        &json!({"board":board(&s), "target":{"kind":"via","via":marked},
            "purpose":"assembly", "sides":"top", "expected_revision":s.revision()}),
    )
    .unwrap();
    let before = s.revision();
    let old_tracks = all_tracks(&s);
    for dry_run in [true, false] {
        let report = reroute(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, -4 * MM), dry_run);
        assert_eq!(report["dry_run"], dry_run);
        assert_eq!(report["changed"], false);
        assert_eq!(report["removed_tracks"], json!([]));
        assert_eq!(report["removed_vias"], json!([]));
        assert_eq!(report["kept_locked"], json!([marked]));
        assert_eq!(s.revision(), before + u64::from(!dry_run));
        assert_eq!(all_vias(&s), old_vias);
        let view = tests::view(&s);
        let via = view.vias().iter().find(|via| via.id == marked).unwrap();
        assert!(!via.locked && via.net_assignment.is_none());
        assert_eq!(serde_json::to_value(via.test_points).unwrap(), json!({"assembly":"top"}));
        let tracks = all_tracks(&s);
        assert!(old_tracks.iter().all(|id| tracks.contains(id)));
        assert_eq!(tracks.len(), old_tracks.len() + if dry_run { 0 } else { 3 });
    }
}

/// Deferred copper preparation preserves `loop_removal` and `dry_run` without publishing on `dry_run`.
#[test]
fn prepared_dry_run_add_tracks_preserves_loop_removal_report_without_publishing() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (a, b) = (pads[0], pads[1]);
    let revision = s.revision();

    let params = json!({
        "board": board(&s),
        "layer": front,
        "width_nm": DEFAULT_WIDTH_NM,
        "points": detour(a, b, 6 * MM),
        "remove_loops": false,
        "dry_run": true,
        "expected_revision": revision,
    });
    let mut job = s.prepare_copper_edit(ADD_TRACKS, &params).unwrap();
    while !job.step(4) {}
    let prepared = job.take_result().unwrap().unwrap();
    assert!(prepared.dry_run());
    let report = prepared.loop_removal().expect("loop_removal report must be present on dry_run").report(board(&s), true);
    assert_eq!(report["dry_run"], true);
    assert_eq!(report["changed"], false);
    assert_eq!(report["removed_tracks"], json!([]));
    assert_eq!(report["removed_vias"], json!([]));
    assert_eq!(report["kept_narrower"], json!([]));
    assert_eq!(report["kept_locked"], json!([]));

    let committed_rev = s.commit_copper_edit(prepared).unwrap();
    assert_eq!(committed_rev, revision);
    assert_eq!(s.revision(), revision);
    assert!(all_tracks(&s).is_empty());
}

/// A route with `remove_loops: true` that shorts two nets is refused before any old copper is removed.
#[test]
fn shorting_reroute_is_refused_without_removing_old_copper() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (a, b) = (pads[0], pads[1]);
    let foreign = other_net_pad(&s);

    add(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, 6 * MM));
    let before_tracks = all_tracks(&s);
    let revision = s.revision();

    let params = json!({
        "board": board(&s),
        "layer": front,
        "width_nm": DEFAULT_WIDTH_NM,
        "points": [a, at(a.x_nm, -4 * MM), at(foreign.x_nm, -4 * MM), foreign],
        "remove_loops": true,
        "expected_revision": revision,
    });
    let error = s.execute(ADD_TRACKS, &params).unwrap_err();
    assert!(matches!(&error, CommandError::InvalidParams(message) if message.contains("would connect")), "{error:?}");
    assert_eq!(s.revision(), revision);
    assert_eq!(all_tracks(&s), before_tracks);
}

/// Non-boolean `remove_loops` or `dry_run` values are refused by command validation.
#[test]
fn non_boolean_loop_flags_are_refused() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (a, b) = (pads[0], pads[1]);
    for field in ["remove_loops", "dry_run"] {
        let params = json!({
            "board": board(&s),
            "layer": front,
            "width_nm": DEFAULT_WIDTH_NM,
            "points": detour(a, b, 6 * MM),
            field: "yes",
            "expected_revision": s.revision(),
        });
        assert!(matches!(s.execute(ADD_TRACKS, &params), Err(CommandError::InvalidParams(_))), "{field}");
    }
}

/// Loop removal would treat displaced copper as old copper, so `remove_loops` and `dry_run`
/// are refused with `replacements` or `via_moves`, and the board stays unchanged.
#[test]
fn loop_flags_with_displacements_are_refused() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (a, b) = (pads[0], pads[1]);
    let revision = s.revision();
    for flag in ["remove_loops", "dry_run"] {
        for displaced in ["replacements", "via_moves"] {
            let params = json!({
                "board": board(&s),
                "layer": front,
                "width_nm": DEFAULT_WIDTH_NM,
                "points": detour(a, b, 6 * MM),
                flag: true,
                displaced: [],
                "expected_revision": s.revision(),
            });
            let Err(CommandError::InvalidParams(message)) = s.execute(ADD_TRACKS, &params) else {
                panic!("{flag} with {displaced} was not refused");
            };
            assert!(message.contains("via_moves"), "{message}");
            assert_eq!(s.revision(), revision);
        }
    }
}

/// Through-hole pads with per-layer padstacks split into separate `Land` groups with disjoint
/// layers. Re-routing on the opposite layer must still recognize the shared plated barrel and
/// remove the redundant old path.
#[test]
fn per_layer_padstack_loop_is_removed_across_layers() {
    use crate::board::definition::CopperBinding;
    use crate::board::padstack::{CopperOverride, CopperSelector, LandGeometry, LayerFeature, OffsetLand, PadStack, SET_PAD_PROPERTIES};

    let mut s = tests::routed_fixture();
    let layers = tests::copper_layers(&s);
    let (front, back) = (layers[0], layers[1]);

    // Convert two pads on ACCEPTED into plated through-hole pads with an opposite-side copper
    // override so `split_lands` emits layer-disjoint `Land` entries sharing each pad's key.
    let targets: Vec<(String, String, Point)> = {
        let view = tests::view(&s);
        let mut pads: Vec<_> = view
            .footprints()
            .flat_map(|f| {
                let fid = f.id.clone();
                f.pads.into_iter().filter(|p| p.net.as_deref() == Some("ACCEPTED")).map(move |p| (fid.clone(), p.number, p.center))
            })
            .collect();
        pads.sort_by_key(|(_, _, p)| (p.x_nm, p.y_nm));
        pads
    };
    assert!(targets.len() >= 2);
    for (footprint, pad_number, _) in &targets[..2] {
        let mut props = tests::view(&s).pad_properties(footprint, pad_number).unwrap().default.clone();
        props.copper = CopperBinding::AllCopper;
        props.width_nm = 400_000;
        props.height_nm = 400_000;
        props.shape = PadShape::Circle;
        props.corner_radius_nm = 0;
        props.drill_nm = Some(200_000);
        props.plated_slot = None;
        props.opposite_copper = None;
        props.pad_stack = Some(Box::new(PadStack {
            copper: vec![CopperOverride {
                layer: CopperSelector::Opposite,
                feature: LayerFeature::Shape {
                    land: OffsetLand {
                        geometry: LandGeometry { width_nm: 460_000, height_nm: 460_000, rotation: 0, shape: PadShape::Circle, corner_radius_nm: 0 },
                        offset: Point { x_nm: 0, y_nm: 0 },
                    },
                },
            }],
            ..PadStack::default()
        }));
        s.apply(SET_PAD_PROPERTIES, &json!({"footprint": footprint, "pad": pad_number, "properties": props, "expected_revision": s.revision()}))
            .unwrap();
    }

    let (a, b) = (targets[0].2, targets[1].2);
    let lands = super::lands(tests::view(&s));
    assert!(lands.iter().filter(|l| l.key == (targets[0].0.clone(), targets[0].1.clone())).count() >= 2);

    add(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, 6 * MM));
    let old_tracks = all_tracks(&s);
    assert_eq!(old_tracks.len(), 3);
    let groups_before = pad_groups(&s);

    let reply = reroute(&mut s, back, DEFAULT_WIDTH_NM, &detour(a, b, -6 * MM), false);
    assert_eq!(reply["changed"], true, "{reply}");
    assert_eq!(reply["removed_tracks"], json!(old_tracks));
    assert_eq!(pad_groups(&s), groups_before);
    for id in &old_tracks {
        assert!(!all_tracks(&s).contains(id));
    }
}

/// A read-only session refuses both `remove_loops` and `dry_run` on `pcb.add_tracks` before
/// validating or changing board state.
#[test]
fn read_only_session_refuses_loop_removal_and_dry_run_without_mutating() {
    let mut editor = tests::routed_fixture();
    let front = tests::copper_layers(&editor)[0];
    let pads = accepted_pads(&editor);
    let (a, b) = (pads[0], pads[1]);
    add(&mut editor, front, DEFAULT_WIDTH_NM, &detour(a, b, 6 * MM));

    let mut ro = Session::with_scope(crate::SessionScope::ReadOnly);
    ro.open_snapshot(editor.snapshot().unwrap());
    let before = ro.snapshot().unwrap();
    let revision = ro.revision();

    for (remove_loops, dry_run) in [(true, false), (true, true), (false, true)] {
        let params = json!({
            "board": board(&ro),
            "layer": front,
            "width_nm": DEFAULT_WIDTH_NM,
            "points": detour(a, b, -6 * MM),
            "remove_loops": remove_loops,
            "dry_run": dry_run,
            "expected_revision": revision,
        });
        assert!(matches!(ro.execute(ADD_TRACKS, &params), Err(CommandError::OutOfScope { .. })));
        assert!(std::sync::Arc::ptr_eq(&before, &ro.snapshot().unwrap()));
        assert_eq!(ro.revision(), revision);
    }
}

/// Scale regression: on a single island combining a large pre-existing ring ladder and a
/// multi-bend old path crossed repeatedly by a new straight route, loop removal removes every
/// newly redundant loop in linear graph passes while keeping the pre-existing rings intact.
#[test]
fn large_island_pre_existing_ring_and_serpentine_loops_stay_fast() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (a, b) = (pads[0], pads[1]);
    let w = 100_000i64;

    // Build a 100-rung pre-existing ladder of rings attached at pad `a` (302 segments).
    let rung_step = 1_000_000i64;
    let base_y = 20 * MM;
    let top_y = 22 * MM;
    let mut lower_rail = vec![a, at(a.x_nm, base_y)];
    let mut upper_rail = vec![at(a.x_nm, base_y), at(a.x_nm, top_y)];
    for i in 1..=100i64 {
        lower_rail.push(at(a.x_nm + i * rung_step, base_y));
        upper_rail.push(at(a.x_nm + i * rung_step, top_y));
    }
    add(&mut s, front, w, &lower_rail);
    add(&mut s, front, w, &upper_rail);
    for i in 1..=100i64 {
        let x = a.x_nm + i * rung_step;
        add(&mut s, front, w, &[at(x, base_y), at(x, top_y)]);
    }
    let ring_tracks: BTreeSet<Uuid> = all_tracks(&s).into_iter().collect();
    assert_eq!(ring_tracks.len(), 302);

    // Build a 40-lobe serpentine old path from `a` to `b` along y = -10 mm with 1 mm pitch
    // (10x the track width) so a straight re-route along y = -10 mm creates 40 clean loops.
    let line_y = -10 * MM;
    let lobes = 40i64;
    let pitch = 1_000_000i64;
    let mut serpentine = vec![a, at(a.x_nm, line_y)];
    for i in 0..lobes {
        let x0 = a.x_nm + i * pitch;
        let x1 = x0 + pitch;
        let peak_y = if i % 2 == 0 { line_y - 2 * MM } else { line_y + 2 * MM };
        serpentine.push(at(x0 + pitch / 4, peak_y));
        serpentine.push(at(x0 + (3 * pitch) / 4, peak_y));
        serpentine.push(at(x1, line_y));
    }
    serpentine.push(at(a.x_nm + lobes * pitch, -14 * MM));
    serpentine.push(at(b.x_nm, -14 * MM));
    serpentine.push(b);
    add(&mut s, front, w, &serpentine);
    let groups_before = pad_groups(&s);

    // Re-route straight along y = -10 mm across all 40 lobe junctions.
    let mut straight = vec![at(a.x_nm, line_y)];
    for i in 1..=lobes {
        straight.push(at(a.x_nm + i * pitch, line_y));
    }

    let start = std::time::Instant::now();
    let reply = reroute(&mut s, front, w, &straight, false);
    let elapsed = start.elapsed();
    eprintln!("large_island_loop_removal_ms={:.3}", elapsed.as_secs_f64() * 1000.0);

    assert_eq!(reply["changed"], true, "{reply}");
    let removed: BTreeSet<Uuid> = serde_json::from_value(reply["removed_tracks"].clone()).unwrap();
    assert_eq!(removed.len(), (lobes * 3) as usize, "expected all 120 lobe segments removed, got {}", removed.len());
    for id in &ring_tracks {
        assert!(!removed.contains(id), "pre-existing ring segment {id} must not be removed");
        assert!(all_tracks(&s).contains(id), "pre-existing ring segment {id} disappeared");
    }
    assert_eq!(pad_groups(&s), groups_before);
}
