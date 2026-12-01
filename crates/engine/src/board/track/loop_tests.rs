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

/// Which pads share an island including direct pad-to-pad copper contacts (matching the
/// production `IslandBuilder::pad_contacts` connectivity used by loop removal and shorts).
fn pad_groups_with_contacts(session: &Session) -> BTreeSet<BTreeSet<(String, String)>> {
    let view = tests::view(session);
    let lands = super::lands(view);
    let mut builder = super::IslandBuilder::new(&lands, view.tracks(), view.vias());
    while !builder.step(usize::MAX) {}
    let (_, members) = builder.finish(&lands, view.tracks(), view.vias());
    let mut pad_builder = super::IslandBuilder::pad_contacts(&lands, view.tracks(), view.vias(), &members);
    while !pad_builder.step_pads(lands.len(), usize::MAX) {}
    let (copper, _) = pad_builder.finish(&lands, view.tracks(), view.vias());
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
    use crate::board::padstack::{CopperOverride, CopperSelector, LandGeometry, LayerFeature, OffsetLand, PadStack, SET_PAD_PROPERTIES};

    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": s.revision()})).unwrap();
    s.apply(crate::PLACE_RESISTOR, &json!({"x_nm": 0, "y_nm": 0, "expected_revision": s.revision()})).unwrap();
    s.apply(crate::PLACE_RESISTOR, &json!({"x_nm": 10 * MM, "y_nm": 0, "expected_revision": s.revision()})).unwrap();
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|sym| sym.id()).collect();
    s.apply(
        crate::CONNECT_PINS,
        &json!({"from": {"symbol": symbols[0], "terminal": "1"}, "to": {"symbol": symbols[1], "terminal": "1"}, "expected_revision": s.revision()}),
    )
    .unwrap();
    let components: Vec<_> = s.project().unwrap().components().map(|c| c.id()).collect();
    for (idx, comp) in components.iter().take(2).enumerate() {
        s.apply(
            crate::ASSIGN_FOOTPRINT,
            &json!({
                "component": comp,
                "library": "basic-components",
                "definition": "header-1x02-254",
                "definition_revision": 3,
                "mapping": {"1": "1", "2": "2"},
                "expected_revision": s.revision(),
            }),
        )
        .unwrap();
        s.apply(
            crate::PLACE_ASSIGNED_FOOTPRINT,
            &json!({"component": comp, "x_nm": (idx as i64) * 15 * MM, "y_nm": 0, "expected_revision": s.revision()}),
        )
        .unwrap();
    }
    s.apply(super::super::update::INITIALIZE_BASELINE, &json!({"expected_revision": s.revision()})).unwrap();

    let layers = tests::copper_layers(&s);
    let (front, back) = (layers[0], layers[1]);

    // Give both plated through-hole pads an opposite-side copper override so `split_lands`
    // emits layer-disjoint `Land` entries sharing each pad's key.
    let targets: Vec<(String, String, Point)> = {
        let view = tests::view(&s);
        let mut pads: Vec<_> = view
            .footprints()
            .flat_map(|f| {
                let fid = f.id.clone();
                f.pads.into_iter().filter(|p| p.number == "1").map(move |p| (fid.clone(), p.number, p.center))
            })
            .collect();
        pads.sort_by_key(|(_, _, p)| (p.x_nm, p.y_nm));
        pads
    };
    assert_eq!(targets.len(), 2);
    for (footprint, pad_number, _) in &targets {
        let mut props = tests::view(&s).pad_properties(footprint, pad_number).unwrap().default.clone();
        props.pad_stack = Some(Box::new(PadStack {
            copper: vec![CopperOverride {
                layer: CopperSelector::Opposite,
                feature: LayerFeature::Shape {
                    land: OffsetLand {
                        geometry: LandGeometry {
                            width_nm: 1_900_000,
                            height_nm: 1_900_000,
                            rotation: 0,
                            shape: PadShape::Circle,
                            corner_radius_nm: 0,
                        },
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
    // Return to `b` above the serpentine peaks (`y_return = min(a.y, b.y) - 4 mm`) so the return
    // leg does not cross the serpentine and close a pre-existing old ring.
    let y_return = a.y_nm.min(b.y_nm) - 4 * MM;
    let line_y = y_return - 6 * MM;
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
    serpentine.push(at(a.x_nm + lobes * pitch, y_return));
    serpentine.push(at(b.x_nm, y_return));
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

/// Direct pad-to-pad contacts close a loop on a default board (no dimensional net classes,
/// no via net assignments) when old copper connects one pair of pads and the new route
/// connects their touching same-net partners.
#[test]
fn touching_same_net_pads_close_loop_on_default_board() {
    use crate::board::padstack::SET_PAD_PROPERTIES;

    let mut s = super::super::ratsnest::tests::fixture();
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|symbol| symbol.id()).collect();
    for symbol in &symbols[..2] {
        s.apply(
            crate::CONNECT_PINS,
            &json!({"from":{"symbol":symbol,"terminal":"1"},"to":{"symbol":symbol,"terminal":"2"},"expected_revision":s.revision()}),
        )
        .unwrap();
    }
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":s.revision()})).unwrap();
    s.apply(super::super::update::INITIALIZE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();

    assert!(!s.project().unwrap().has_dimensional_net_classes());
    assert!(tests::view(&s).vias().is_empty());

    let front = tests::copper_layers(&s)[0];
    let mut fps: Vec<(String, Vec<(String, Point)>)> = tests::view(&s)
        .footprints()
        .filter_map(|fp| {
            let mut pads: Vec<(String, Point)> =
                fp.pads.into_iter().filter(|pad| pad.net.as_deref() == Some("ACCEPTED")).map(|pad| (pad.number, pad.center)).collect();
            pads.sort_by_key(|(_, c)| (c.x_nm, c.y_nm));
            (pads.len() == 2).then_some((fp.id, pads))
        })
        .collect();
    fps.sort_by_key(|(_, pads)| (pads[0].1.x_nm, pads[0].1.y_nm));
    assert!(fps.len() >= 2, "expected two footprints with two ACCEPTED pads each");

    // Enlarge both pads on each footprint so pad 1 and pad 2 touch directly on copper without
    // any track between them.
    let dx = (fps[0].1[1].1.x_nm - fps[0].1[0].1.x_nm).abs();
    let dy = (fps[0].1[1].1.y_nm - fps[0].1[0].1.y_nm).abs();
    assert!(dx > 0 && dx >= dy, "expected horizontal 0402 pad spacing, got dx={dx}, dy={dy}");
    for (fp_id, pads) in &fps[..2] {
        for (pad_num, _) in pads {
            let mut props = tests::view(&s).pad_properties(fp_id, pad_num).unwrap().default.clone();
            props.width_nm = dx + 200_000;
            props.height_nm = 600_000;
            props.shape = PadShape::Rectangle;
            props.corner_radius_nm = 0;
            s.apply(SET_PAD_PROPERTIES, &json!({"footprint":fp_id,"pad":pad_num,"properties":props,"expected_revision":s.revision()})).unwrap();
        }
    }

    let (p1, p2) = (fps[0].1[0].1, fps[0].1[1].1);
    let (p3, p4) = (fps[1].1[0].1, fps[1].1[1].1);

    // Old route touches only p1 and p3 (exiting on the p1/p3 side); new route touches only p2 and p4.
    let old_y = p1.y_nm.min(p3.y_nm) - 5 * MM;
    let new_y = p2.y_nm.max(p4.y_nm) + 5 * MM;
    let old_start = at(p1.x_nm - dx / 2, p1.y_nm);
    let old_end = at(p3.x_nm - dx / 2, p3.y_nm);
    let new_start = at(p2.x_nm + dx / 2, p2.y_nm);
    let new_end = at(p4.x_nm + dx / 2, p4.y_nm);

    add(&mut s, front, DEFAULT_WIDTH_NM, &[old_start, at(old_start.x_nm, old_y), at(old_end.x_nm, old_y), old_end]);
    let old_tracks = all_tracks(&s);
    assert_eq!(old_tracks.len(), 3);
    let groups_before = pad_groups_with_contacts(&s);

    let reply = reroute(&mut s, front, DEFAULT_WIDTH_NM, &[new_start, at(new_start.x_nm, new_y), at(new_end.x_nm, new_y), new_end], false);
    assert_eq!(reply["changed"], true, "{reply}");
    assert_eq!(reply["removed_tracks"], json!(old_tracks));
    assert_eq!(pad_groups_with_contacts(&s), groups_before);
    for id in &old_tracks {
        assert!(!all_tracks(&s).contains(id));
    }
}

/// Fill a board's baseline historical net names to within 32..36 bytes of the 16 MiB document limit.
fn pad_board_near_document_limit(session: &mut Session) -> (String, usize) {
    let mut project = session.project().unwrap().clone();
    let path = project.board_document_path().unwrap();
    let bytes = encode_documents(std::sync::Arc::new(project.clone())).unwrap()[&path].len();
    let baseline = std::sync::Arc::make_mut(std::sync::Arc::make_mut(&mut project.board).baseline.as_mut().unwrap());
    let nets: Vec<_> = baseline.nets.iter_mut().filter(|net| net.terminals.len() >= 2).take(2).collect();
    let mut nets: [&mut crate::board::update::NetState; 2] = nets.try_into().unwrap();
    let suffix = "🟦".repeat(185);
    let mut remaining = crate::persistence::MAX_DOCUMENT_BYTES - bytes - 32;
    for i in 0.. {
        let net = &mut nets[i % 2];
        let name = format!("budget-{i:05}-{suffix}");
        let framing = if net.names.is_empty() { 2 } else { 3 };
        if remaining < name.len() + framing {
            if remaining >= 4 {
                let len = remaining - framing - 1;
                net.names.push(format!("z{}{}", "🟦".repeat(len / 4), "x".repeat(len % 4)));
            }
            break;
        }
        remaining -= name.len() + framing;
        net.names.push(name);
    }
    let saved = encode_documents(std::sync::Arc::new(project)).unwrap();
    let len = saved[&path].len();
    assert!((32..36).contains(&(crate::persistence::MAX_DOCUMENT_BYTES - len)));
    session.open_snapshot(decode_documents(&saved).unwrap());
    (path, len)
}

/// Worker-thread `Session::prepare_change_from_snapshot` gives `dry_run` and apply identical
/// 16 MiB document-size enforcement: both refuse when kept copper pushes the board over the
/// limit, and both succeed when loop removal frees enough bytes to stay under the ceiling.
#[test]
fn dry_run_and_apply_share_16_mib_document_size_limit_and_worker_preparation() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (a, b) = (pads[0], pads[1]);

    // Old wider 5-segment route (cannot be removed by a narrower route, so adding a new route grows the file).
    let wide = DEFAULT_WIDTH_NM * 2;
    add(&mut s, front, wide, &[a, at(a.x_nm, 4 * MM), at(a.x_nm + 2 * MM, 6 * MM), at(b.x_nm - 2 * MM, 6 * MM), at(b.x_nm, 4 * MM), b]);
    pad_board_near_document_limit(&mut s);

    let before = s.snapshot().unwrap();
    let rev = s.revision();
    let can_undo = s.inspect()["can_undo"].clone();

    // Case 1: Narrower route keeps the wide old loop (`kept_narrower`), exceeding 16 MiB.
    // Both `dry_run: true` and `dry_run: false` must refuse identically during preparation.
    for dry_run in [true, false] {
        let params = json!({
            "board": board(&s),
            "layer": front,
            "width_nm": DEFAULT_WIDTH_NM,
            "points": detour(a, b, -6 * MM),
            "remove_loops": true,
            "dry_run": dry_run,
            "expected_revision": rev,
        });
        let err = s.execute(ADD_TRACKS, &params).unwrap_err();
        assert!(matches!(err, CommandError::InvalidParams(ref msg) if msg.contains("16 MiB")), "dry_run={dry_run}: {err:?}");
        assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!(s.revision(), rev);
        assert_eq!(s.inspect()["can_undo"], can_undo);
    }

    // Case 2: Equal-width straighter 3-segment route replaces the 5-segment old route,
    // shrinking the serialized document below 16 MiB. Both dry_run and apply succeed, and
    // prepared edits carry worker-prepared validation (`is_worker_prepared()`).
    let apply_params = json!({
        "board": board(&s),
        "layer": front,
        "width_nm": wide,
        "points": detour(a, b, -6 * MM),
        "remove_loops": true,
        "dry_run": false,
        "expected_revision": rev,
    });
    let dry_params = json!({
        "board": board(&s),
        "layer": front,
        "width_nm": wide,
        "points": detour(a, b, -6 * MM),
        "remove_loops": true,
        "dry_run": true,
        "expected_revision": rev,
    });

    let dry_res = s.execute(ADD_TRACKS, &dry_params).unwrap();
    assert_eq!(dry_res["loop_removal"]["dry_run"], true);
    assert_eq!(dry_res["loop_removal"]["changed"], true);
    assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), rev);

    let mut job = s.prepare_copper_edit(ADD_TRACKS, &apply_params).unwrap();
    while !job.step(64) {}
    let prepared = job.take_result().unwrap().unwrap();
    assert!(prepared.is_worker_prepared(), "loop-removal apply must run prepare_change_from_snapshot on the worker");
    let (committed_rev, _) = s.commit_copper_edit_with_report(prepared).unwrap();
    assert_eq!(committed_rev, rev + 1);
}

/// Budgeted `CopperEditJob::step(1)` yields incrementally during loop removal, dropping a
/// mid-phase job cancels cleanly without mutating the session, and draining with budget=1
/// matches one-shot `execute` identically.
#[test]
fn budgeted_loop_removal_yields_and_cancellation_preserves_state() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (a, b) = (pads[0], pads[1]);
    let w = 100_000i64;

    let y_return = a.y_nm.min(b.y_nm) - 4 * MM;
    let line_y = y_return - 6 * MM;
    let lobes = 25i64;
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
    serpentine.push(at(a.x_nm + lobes * pitch, y_return));
    serpentine.push(at(b.x_nm, y_return));
    serpentine.push(b);
    add(&mut s, front, w, &serpentine);

    let mut straight = vec![at(a.x_nm, line_y)];
    for i in 1..=lobes {
        straight.push(at(a.x_nm + i * pitch, line_y));
    }

    let before = s.snapshot().unwrap();
    let rev = s.revision();
    let params = json!({
        "board": board(&s),
        "layer": front,
        "width_nm": w,
        "points": straight,
        "remove_loops": true,
        "expected_revision": rev,
    });

    // Cancel a job mid-way through the loop-removal phase and verify zero state mutation.
    let mut cancelled = s.prepare_copper_edit(ADD_TRACKS, &params).unwrap();
    let mut saw_loop_phase = false;
    while !cancelled.step(1) {
        if cancelled.progress().stage == "Removing redundant loops" {
            saw_loop_phase = true;
            break;
        }
    }
    assert!(saw_loop_phase, "expected CopperEditJob to enter 'Removing redundant loops' stage");
    drop(cancelled);
    assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), rev);

    // Step a second job to completion with budget = 1 and compare against one-shot execute.
    let mut baseline = Session::default();
    baseline.open_snapshot(before.clone());
    let mut baseline_params = params.clone();
    baseline_params["expected_revision"] = json!(baseline.revision());
    let expected = baseline.execute(ADD_TRACKS, &baseline_params).unwrap()["loop_removal"].clone();

    let mut job = s.prepare_copper_edit(ADD_TRACKS, &params).unwrap();
    let mut loop_steps = 0usize;
    while !job.step(1) {
        if job.progress().stage == "Removing redundant loops" {
            loop_steps += 1;
        }
    }
    assert!(loop_steps > 1, "expected multiple cooperative yields in loop removal, got {loop_steps}");
    let prepared = job.take_result().unwrap().unwrap();
    assert!(prepared.is_worker_prepared());
    let actual = prepared.loop_removal().unwrap().report(board(&s), false);
    s.commit_copper_edit_with_report(prepared).unwrap();

    assert_eq!(actual["changed"], expected["changed"]);
    assert_eq!(actual["removed_tracks"], expected["removed_tracks"]);
    assert_eq!(actual["removed_vias"], expected["removed_vias"]);
    assert_eq!(actual["kept_narrower"], expected["kept_narrower"]);
    assert_eq!(actual["kept_locked"], expected["kept_locked"]);
}

/// Build a single-island board with `bg_tracks` background tracks plus one multi-chord fan block
/// (hub + `k_chords` old star bridges to `k_chords + 1` leaves), optionally locking or widening
/// one spoke, and return `(session, front_layer, daisy_chain_points, spoke_ids)`.
fn build_fan_block_board(
    k_chords: usize,
    bg_tracks: usize,
    lock_spoke: Option<usize>,
    widen_spoke: Option<usize>,
) -> (Session, Uuid, Vec<Point>, Vec<Uuid>) {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (a, b) = (pads[0], pads[1]);
    let w = 100_000i64;

    let mut project = s.project().unwrap().clone();
    let board_data = std::sync::Arc::make_mut(&mut project.board);
    let mut next_id = 1u128;
    let mut push_track = |start: Point, end: Point, width_nm: i64, locked: bool| -> Uuid {
        let id = Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_0000 | next_id);
        next_id += 1;
        board_data.tracks.push(Track { id, layer: front, width_nm, start, end, locked });
        id
    };

    // Background tree attached to pad `a` outside the fan block (must never be touched or rescanned).
    let mut prev = a;
    let bg_y = 20 * MM;
    for i in 0..bg_tracks {
        let row = (i / 200) as i64;
        let col = (i % 200) as i64;
        let x = a.x_nm + (if row % 2 == 0 { col } else { 199 - col }) * 500_000;
        let y = bg_y + row * 500_000;
        let pt = at(x, y);
        if pt != prev {
            push_track(prev, pt, w, false);
            prev = pt;
        }
    }

    // Fan block: hub attached to pad `a` (and pad `b` on leaf 0), with `k_chords + 1` leaves on a
    // lower semicircle around `hub` so spokes meet only at `hub` and perimeter chords never touch
    // non-adjacent spokes.
    let hub = at(a.x_nm, -20 * MM);
    push_track(a, hub, w, false);

    let radius = 200.0 * (MM as f64);
    let mut leaves = Vec::with_capacity(k_chords + 1);
    let mut spoke_ids = Vec::with_capacity(k_chords + 1);
    for i in 0..=k_chords {
        let theta = -std::f64::consts::PI * (i as f64) / (k_chords as f64);
        let leaf = at(hub.x_nm + (radius * theta.cos()).round() as i64, hub.y_nm + (radius * theta.sin()).round() as i64);
        leaves.push(leaf);
        let width_nm = if widen_spoke == Some(i) { w * 2 } else { w };
        let locked = lock_spoke == Some(i);
        spoke_ids.push(push_track(hub, leaf, width_nm, locked));
    }
    push_track(leaves[0], at(leaves[0].x_nm, b.y_nm - 10 * MM), w, false);
    push_track(at(leaves[0].x_nm, b.y_nm - 10 * MM), at(b.x_nm, b.y_nm - 10 * MM), w, false);
    push_track(at(b.x_nm, b.y_nm - 10 * MM), b, w, false);

    board_data.tracks.sort_by_key(|track| track.id);
    s.open_snapshot(std::sync::Arc::new(project));
    (s, front, leaves, spoke_ids)
}

/// Multi-chord fan block (single biconnected block with 255 redundant chords on a 10,000-track
/// island) removes every redundant spoke in linear graph passes, and preserves locked/wider spokes.
#[test]
fn large_multi_chord_fan_block_scales_linearly_and_respects_protection() {
    let w = 100_000i64;

    // 1) Scale check: 1k and 10k background tracks + 255-chord fan block in a single biconnected block.
    for bg in [1_000usize, 10_000usize] {
        let k_chords = 255usize;
        let (mut s, front, leaves, spoke_ids) = build_fan_block_board(k_chords, bg, None, None);
        let groups_before = pad_groups(&s);
        let start = std::time::Instant::now();
        let reply = reroute(&mut s, front, w, &leaves, false);
        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        eprintln!("fan_block_bg={bg}_chords={k_chords}_ms={elapsed_ms:.3}");

        assert_eq!(reply["changed"], true, "{reply}");
        let removed: BTreeSet<Uuid> = serde_json::from_value(reply["removed_tracks"].clone()).unwrap();
        let removed_spokes = spoke_ids.iter().filter(|id| removed.contains(id)).count();
        assert_eq!(removed_spokes, k_chords, "expected {k_chords} redundant spokes removed, got {removed_spokes}");
        assert_eq!(pad_groups(&s), groups_before);
    }

    // 2) General exact path: locking spoke 5 keeps spoke 5 and removes the other 255 spokes cleanly.
    let (mut s_locked, front_l, leaves_l, spoke_ids_l) = build_fan_block_board(255, 200, Some(5), None);
    let groups_l = pad_groups(&s_locked);
    let reply_l = reroute(&mut s_locked, front_l, w, &leaves_l, false);
    assert_eq!(reply_l["changed"], true, "{reply_l}");
    let removed_l: BTreeSet<Uuid> = serde_json::from_value(reply_l["removed_tracks"].clone()).unwrap();
    let kept_l: BTreeSet<Uuid> = serde_json::from_value(reply_l["kept_locked"].clone()).unwrap();
    assert!(!removed_l.contains(&spoke_ids_l[5]));
    assert!(kept_l.is_empty(), "once the 255 unlocked spokes are gone, the single remaining locked spoke is a bridge, not a loop");
    assert_eq!(spoke_ids_l.iter().filter(|id| removed_l.contains(id)).count(), 255);
    assert_eq!(pad_groups(&s_locked), groups_l);

    // 3) Locked spoke + wider spoke: the other 9 spokes are removed while the locked spoke and
    // wider spoke remain in a cycle with the new daisy chain and are reported accordingly.
    let (mut s_two, front_t, leaves_t, spoke_ids_t) = build_fan_block_board(10, 50, Some(2), Some(7));
    let groups_t = pad_groups(&s_two);
    let reply_t = reroute(&mut s_two, front_t, w, &leaves_t, false);
    assert_eq!(reply_t["changed"], true, "{reply_t}");
    let removed_t: BTreeSet<Uuid> = serde_json::from_value(reply_t["removed_tracks"].clone()).unwrap();
    let kept_locked_t: BTreeSet<Uuid> = serde_json::from_value(reply_t["kept_locked"].clone()).unwrap();
    let kept_narrower_t: BTreeSet<Uuid> = serde_json::from_value(reply_t["kept_narrower"].clone()).unwrap();
    assert_eq!(spoke_ids_t.iter().filter(|id| removed_t.contains(id)).count(), 9);
    assert!(kept_locked_t.contains(&spoke_ids_t[2]));
    assert!(kept_narrower_t.contains(&spoke_ids_t[7]));
    assert_eq!(pad_groups(&s_two), groups_t);

    // 4) Unpinned degree-3 spine peeling (20-rung comb extending left from `ac`): keep rung 0 at
    // `ac` strictly shorter (3 mm vs 4 mm for rungs 1..=20) so it is deterministically retained as
    // the unique bridge while `bc` connects cleanly to the right without crossing the comb, and
    // removing outer rungs drops each unpinned spine vertex to degree 2 and peels all 20 outer
    // spine segments + 20 rungs cleanly with no dead-end spine left behind.
    let mut s_comb = tests::routed_fixture();
    let front_c = tests::copper_layers(&s_comb)[0];
    let pads_c = accepted_pads(&s_comb);
    let (ac, bc) = (pads_c[0], pads_c[1]);
    let spine_y = -6 * MM;
    let rung0_y = -9 * MM;
    let leaf_y = -10 * MM;
    let rungs = 20i64;
    let pitch = 1 * MM;
    let mut spine_pts = vec![ac, at(ac.x_nm, spine_y)];
    for i in 1..=rungs {
        spine_pts.push(at(ac.x_nm - i * pitch, spine_y));
    }
    add(&mut s_comb, front_c, w, &spine_pts);
    add(&mut s_comb, front_c, w, &[at(ac.x_nm, spine_y), at(ac.x_nm, rung0_y)]);
    for i in 1..=rungs {
        let x = ac.x_nm - i * pitch;
        add(&mut s_comb, front_c, w, &[at(x, spine_y), at(x, leaf_y)]);
    }
    add(&mut s_comb, front_c, w, &[at(ac.x_nm, rung0_y), at(bc.x_nm, rung0_y), bc]);
    let groups_c = pad_groups(&s_comb);
    let mut leaf_pts = vec![at(ac.x_nm, rung0_y)];
    for i in 1..=rungs {
        leaf_pts.push(at(ac.x_nm - i * pitch, leaf_y));
    }
    let reply_c = reroute(&mut s_comb, front_c, w, &leaf_pts, false);
    assert_eq!(reply_c["changed"], true, "{reply_c}");
    let removed_c: BTreeSet<Uuid> = serde_json::from_value(reply_c["removed_tracks"].clone()).unwrap();
    assert_eq!(removed_c.len(), (rungs * 2) as usize, "expected all {rungs} outer spine segments + {rungs} rungs peeled");
    assert_eq!(pad_groups(&s_comb), groups_c);
}

/// Crossing an existing unlocked via in the interior of a straight `is_added` segment pins that
/// vertex identically to splitting the route into two collinear segments at the via, and preserves
/// a shared via crossed in the interior of multi-layer `is_added` segments.
#[test]
fn interior_contact_on_added_segment_preserves_existing_via_and_matches_split_route() {
    let w = DEFAULT_WIDTH_NM;

    // 1) Straight vs split parity when crossing an existing unlocked via `v_old` in the interior.
    let build_single_layer = || -> (Session, Uuid, Point, Point, Point, Uuid) {
        let mut s = tests::routed_fixture();
        let front = tests::copper_layers(&s)[0];
        let pads = accepted_pads(&s);
        let (a, b) = (pads[0], pads[1]);
        let top_y = a.y_nm.min(b.y_nm);
        let high_y = a.y_nm.max(b.y_nm) + 4 * MM;
        let lane_y = top_y - 4 * MM;
        let arch_y = top_y - 10 * MM;
        let left_end = at(a.x_nm, lane_y);
        let max_x = pads.iter().map(|p| p.x_nm).max().unwrap();
        let right_x = max_x + 12 * MM;
        let right_end = at(right_x, lane_y);
        let mid_x = (a.x_nm + right_x) / 2;
        let via_pos = at(mid_x, lane_y);

        // Single non-ring old path passing through `via_pos` via a left arch and a right arch
        // strictly below `lane_y`, returning to `b` above `high_y`.
        add(&mut s, front, w, &[a, left_end]);
        add(&mut s, front, w, &[left_end, at(a.x_nm, arch_y), at(mid_x - 2 * MM, arch_y), via_pos]);
        s.apply(ADD_VIA, &json!({"board": board(&s), "at": via_pos, "expected_revision": s.revision()})).unwrap();
        let v_old = all_vias(&s)[0];
        add(&mut s, front, w, &[via_pos, at(mid_x + 2 * MM, arch_y), at(right_x, arch_y), right_end]);
        add(&mut s, front, w, &[right_end, at(right_x, high_y), at(b.x_nm, high_y), b]);
        (s, front, left_end, via_pos, right_end, v_old)
    };

    let (mut s_straight, front_s, left_s, _, right_s, v_old_s) = build_single_layer();
    let (mut s_split, front_p, left_p, via_pos_p, right_p, v_old_p) = build_single_layer();
    let groups_before = pad_groups(&s_straight);
    assert_eq!(pad_groups(&s_split), groups_before);

    let straight_report = reroute(&mut s_straight, front_s, w, &[left_s, right_s], false);
    let split_report = reroute(&mut s_split, front_p, w, &[left_p, via_pos_p, right_p], false);

    assert_eq!(straight_report["changed"], true, "{straight_report}");
    assert_eq!(split_report["changed"], true, "{split_report}");
    assert_eq!(straight_report["removed_vias"], json!([]), "straight interior crossing must not delete the touched via");
    assert_eq!(split_report["removed_vias"], json!([]));
    assert_eq!(straight_report["removed_tracks"].as_array().unwrap().len(), 6);
    assert_eq!(split_report["removed_tracks"].as_array().unwrap().len(), 6);
    assert!(all_vias(&s_straight).contains(&v_old_s), "unlocked via touched in interior must remain");
    assert!(all_vias(&s_split).contains(&v_old_p));
    assert_eq!(all_vias(&s_straight).len(), all_vias(&s_split).len());
    assert_eq!(pad_groups(&s_straight), groups_before);
    assert_eq!(pad_groups(&s_split), groups_before);

    // 2) Multi-layer interior crossing: one Front `is_added` segment and one Back `is_added`
    // segment cross an existing unlocked via `v_old` in their interiors so `v_old` is the sole
    // inter-layer bridge for the new route. Loop removal must keep `v_old` and preserve connectivity.
    let mut s_ml = tests::routed_fixture();
    let layers = tests::copper_layers(&s_ml);
    let (front, back) = (layers[0], layers[1]);
    let pads_ml = accepted_pads(&s_ml);
    let (a_ml, b_ml) = (pads_ml[0], pads_ml[1]);
    let top_y = a_ml.y_nm.min(b_ml.y_nm);
    let high_y = a_ml.y_nm.max(b_ml.y_nm) + 4 * MM;
    let lane_y = top_y - 4 * MM;
    let front_arch_y = top_y - 10 * MM;
    let back_arch_y = top_y - 14 * MM;
    let left_ml = at(a_ml.x_nm, lane_y);
    let max_x_ml = pads_ml.iter().map(|p| p.x_nm).max().unwrap();
    let right_x = max_x_ml + 12 * MM;
    let right_ml = at(right_x, lane_y);
    let mid_x = (a_ml.x_nm + right_x) / 2;
    let via_pos = at(mid_x, lane_y);

    // Old path: `a_ml` -> Front arch -> unlocked `v_old` -> Back arch -> `v_b` -> `b_ml`.
    add(&mut s_ml, front, w, &[a_ml, left_ml]);
    add(&mut s_ml, front, w, &[left_ml, at(a_ml.x_nm, front_arch_y), at(mid_x, front_arch_y), via_pos]);
    s_ml.apply(ADD_VIA, &json!({"board": board(&s_ml), "at": via_pos, "expected_revision": s_ml.revision()})).unwrap();
    let v_old_ml = all_vias(&s_ml)[0];
    s_ml.apply(ADD_VIA, &json!({"board": board(&s_ml), "at": right_ml, "expected_revision": s_ml.revision()})).unwrap();
    add(&mut s_ml, back, w, &[via_pos, at(mid_x, back_arch_y), at(right_x, back_arch_y), right_ml]);
    add(&mut s_ml, front, w, &[right_ml, at(right_x, high_y), at(b_ml.x_nm, high_y), b_ml]);
    let groups_ml = pad_groups(&s_ml);

    // Build candidate directly with two multi-layer `is_added` segments crossing `v_old_ml` in
    // their interiors (Front stops 2 mm past `v_old_ml`, Back starts 2 mm before `v_old_ml`),
    // so `v_old_ml` is the unique Front-to-Back connection of the new route.
    let mut candidate = s_ml.project().unwrap().clone();
    let added_front_id = Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0009_0001);
    let added_back_id = Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0009_0002);
    {
        let board_data = std::sync::Arc::make_mut(&mut candidate.board);
        board_data.tracks.push(Track {
            id: added_front_id,
            layer: front,
            width_nm: w,
            start: left_ml,
            end: at(mid_x + 2 * MM, lane_y),
            locked: false,
        });
        board_data.tracks.push(Track {
            id: added_back_id,
            layer: back,
            width_nm: w,
            start: at(mid_x - 2 * MM, lane_y),
            end: right_ml,
            locked: false,
        });
        board_data.tracks.sort_by_key(|t| t.id);
    }
    let added = BTreeSet::from([added_front_id, added_back_id]);
    let cand_arc = std::sync::Arc::new(candidate);
    s_ml.open_snapshot(cand_arc.clone());
    let lands = std::sync::Arc::new(super::lands(tests::view(&s_ml)));
    let mut ib = super::IslandBuilder::new(&lands, &cand_arc.board.tracks, &cand_arc.board.vias);
    while !ib.step(usize::MAX) {}
    let (_, members) = ib.finish(&lands, &cand_arc.board.tracks, &cand_arc.board.vias);
    let mut planner = super::loops::Planner::new(cand_arc, lands, members, added);
    let (cleaned, report_ml) = loop {
        if let Some(done) = planner.step(usize::MAX) {
            break done;
        }
    };
    assert!(report_ml.changed(), "expected old front and back arches to be removed");
    assert_eq!(report_ml.removed_tracks.len(), 6, "expected 3 front + 3 back old arch segments removed");
    assert!(report_ml.removed_vias.is_empty(), "shared via between multi-layer added segments must not be deleted");
    assert!(cleaned.board.vias.iter().any(|v| v.id == v_old_ml));

    s_ml.open_snapshot(cleaned);
    assert_eq!(pad_groups(&s_ml), groups_ml, "multi-layer route must remain connected through the preserved via");
}

/// Build an unpinned degree-3 comb board with `rungs` outer rungs extending left from pad `ac`.
/// Rung 0 at `ac` is strictly shorter (3 mm vs 4 mm) so it stays as the unique bridge while
/// `can_remove_all` is false and every outer spine vertex `1..rungs` is unpinned degree 3.
fn build_comb_board(rungs: usize) -> (Session, Uuid, Vec<Point>) {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (ac, bc) = (pads[0], pads[1]);
    let w = 100_000i64;
    let spine_y = -6 * MM;
    let rung0_y = -9 * MM;
    let leaf_y = -10 * MM;
    let pitch = 400_000i64;

    let mut project = s.project().unwrap().clone();
    let board_data = std::sync::Arc::make_mut(&mut project.board);
    let mut next_id = 1u128;
    let mut push_track = |start: Point, end: Point| {
        let id = Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_0000 | next_id);
        next_id += 1;
        board_data.tracks.push(Track { id, layer: front, width_nm: w, start, end, locked: false });
    };

    push_track(ac, at(ac.x_nm, spine_y));
    for i in 1..=rungs {
        let x0 = ac.x_nm - ((i - 1) as i64) * pitch;
        let x1 = ac.x_nm - (i as i64) * pitch;
        push_track(at(x0, spine_y), at(x1, spine_y));
    }
    push_track(at(ac.x_nm, spine_y), at(ac.x_nm, rung0_y));
    for i in 1..=rungs {
        let x = ac.x_nm - (i as i64) * pitch;
        push_track(at(x, spine_y), at(x, leaf_y));
    }
    push_track(at(ac.x_nm, rung0_y), at(bc.x_nm, rung0_y));
    push_track(at(bc.x_nm, rung0_y), bc);
    board_data.tracks.sort_by_key(|track| track.id);
    s.open_snapshot(std::sync::Arc::new(project));

    // When `rungs < MAX_PATH_POINTS`, build the explicit vertex-by-vertex polyline; for larger
    // combs (e.g. 1,000 rungs), use one straight rail touching all outer rung tips in its interior.
    let leaf_pts = if rungs < MAX_PATH_POINTS {
        let mut pts = Vec::with_capacity(rungs + 1);
        pts.push(at(ac.x_nm, rung0_y));
        for i in 1..=rungs {
            pts.push(at(ac.x_nm - (i as i64) * pitch, leaf_y));
        }
        pts
    } else {
        vec![at(ac.x_nm, rung0_y), at(ac.x_nm - pitch, leaf_y), at(ac.x_nm - (rungs as i64) * pitch, leaf_y)]
    };

    (s, front, leaf_pts)
}

/// Large unpinned degree-3 comb spines (`K = 255` and `K = 1,000` rungs) peel in O(K log K)
/// without quadratic outer-pass restarts, and yield cooperatively when stepped one unit at a time.
#[test]
fn large_unpinned_comb_spine_peels_in_subquadratic_time_with_bounded_steps() {
    let w = 100_000i64;

    for rungs in [255usize, 1_000usize] {
        let (mut s, front, leaf_pts) = build_comb_board(rungs);
        let groups_before = pad_groups(&s);
        let start = std::time::Instant::now();
        let reply = reroute(&mut s, front, w, &leaf_pts, false);
        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        eprintln!("comb_spine_rungs={rungs}_ms={elapsed_ms:.3}");

        assert_eq!(reply["changed"], true, "{reply}");
        let removed: BTreeSet<Uuid> = serde_json::from_value(reply["removed_tracks"].clone()).unwrap();
        assert_eq!(removed.len(), rungs * 2, "expected all {rungs} outer spine segments + {rungs} rungs peeled");
        assert_eq!(pad_groups(&s), groups_before);
    }

    // Verify cooperative stepping on the 255-rung comb matches synchronous execution identically.
    let (s_step, front_s, leaf_pts_s) = build_comb_board(255);
    let (mut s_sync, front_sync, leaf_pts_sync) = build_comb_board(255);
    let sync_params = json!({
        "board": board(&s_sync),
        "layer": front_sync,
        "width_nm": w,
        "points": leaf_pts_sync,
        "remove_loops": true,
        "expected_revision": s_sync.revision(),
    });
    let expected = s_sync.execute(ADD_TRACKS, &sync_params).unwrap()["loop_removal"].clone();
    let params = json!({
        "board": board(&s_step),
        "layer": front_s,
        "width_nm": w,
        "points": leaf_pts_s,
        "remove_loops": true,
        "expected_revision": s_step.revision(),
    });
    let mut job = s_step.prepare_copper_edit(ADD_TRACKS, &params).unwrap();
    let mut loop_steps = 0usize;
    while !job.step(1) {
        if job.progress().stage == "Removing redundant loops" {
            loop_steps += 1;
        }
    }
    assert!(loop_steps > 10, "expected cooperative yields across the 255-rung comb, got {loop_steps}");
    let prepared = job.take_result().unwrap().unwrap();
    let actual = prepared.loop_removal().unwrap().report(board(&s_step), false);
    assert_eq!(actual["removed_tracks"], expected["removed_tracks"]);
    assert_eq!(actual["removed_vias"], expected["removed_vias"]);
}
