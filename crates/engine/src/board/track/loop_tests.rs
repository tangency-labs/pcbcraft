#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Loop-removal regressions on boards built through the shared production commands.
use super::*;
use crate::persistence::{decode_documents, encode_documents};
use std::cmp::Reverse;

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

/// A two-tail split costs one slot. Its internal via must survive if the split cannot fit.
#[test]
fn split_and_internal_via_removal_are_atomic_at_track_limit() {
    for free in [0usize, 1] {
        let (mut s, front, _) = blank_two_layer_board();
        add(&mut s, front, DEFAULT_WIDTH_NM, &[at(0, 0), at(20 * MM, 0)]);
        let original = all_tracks(&s)[0];
        s.apply(ADD_VIA, &json!({"board": board(&s), "at": at(10 * MM, 0), "expected_revision": s.revision()})).unwrap();
        let via = all_vias(&s)[0];
        let points = detour(at(4 * MM, 0), at(16 * MM, 0), 4 * MM);
        let mut project = s.project().unwrap().clone();
        let tracks = &mut std::sync::Arc::make_mut(&mut project.board).tracks;
        for i in 0..MAX_TRACKS - 4 - free {
            let x = (i % 256) as i64 * 2 * MM;
            let y = (i / 256) as i64 * MM + 20 * MM;
            tracks.push(Track {
                id: Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_0000 | i as u128),
                layer: front,
                width_nm: DEFAULT_WIDTH_NM,
                start: at(x, y),
                end: at(x + MM, y),
                locked: false,
            });
        }
        tracks.sort_by_key(|track| track.id);
        s.open_snapshot(std::sync::Arc::new(project));
        let before = all_tracks(&s);
        assert_eq!(before.len() + 3, MAX_TRACKS - free);
        let report = reroute(&mut s, front, DEFAULT_WIDTH_NM, &points, false);
        let after = all_tracks(&s);
        assert_eq!(after.len(), MAX_TRACKS);
        assert_eq!(report["added_tracks"].as_array().unwrap().len(), 3);
        assert_eq!(report["changed"], free == 1);
        if free == 0 {
            assert!(after.contains(&original));
            assert_eq!(all_vias(&s), vec![via]);
            assert_eq!(report["removed_tracks"], json!([]));
            assert_eq!(report["removed_vias"], json!([]));
            assert_eq!(report["split_tracks"], json!([]));
        } else {
            assert!(!after.contains(&original));
            assert!(all_vias(&s).is_empty());
            assert_eq!(report["removed_tracks"], json!([original]));
            assert_eq!(report["removed_vias"], json!([via]));
            assert_eq!(report["split_tracks"][0]["kept_tracks"].as_array().unwrap().len(), 2);
        }

        // One undo restores the same unsplit island at either capacity boundary.
        let after_vias = all_vias(&s);
        s.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(all_tracks(&s), before);
        assert_eq!(all_vias(&s), vec![via]);
        s.apply("edit.redo", &Value::Null).unwrap();
        assert_eq!(all_tracks(&s), after);
        assert_eq!(all_vias(&s), after_vias);
    }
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

/// Build an old Front-Back-Front route between the first two ACCEPTED pads, flip the third
/// ACCEPTED pad's footprint to Back, and draw a Back pour of the net named by `pour_net` (the
/// route's own net when `None`) that touches the old Back leg and the remote Back pad.
/// Returns the session, front layer, the two route pads, and the old track and via IDs.
fn pour_fed_remote_pad_board(pour_net: Option<&str>) -> (Session, Uuid, Point, Point, Vec<Uuid>, Vec<Uuid>) {
    let mut s = tests::routed_fixture();
    let layers = tests::copper_layers(&s);
    let (front, back) = (layers[0], layers[1]);
    let pads = accepted_pads(&s);
    let (a, b, remote) = (pads[0], pads[1], pads[2]);

    // The third ACCEPTED pad's footprint moves to Back in place, so it is reachable only on Back.
    let footprint = tests::view(&s).footprints().find(|fp| fp.pads.iter().any(|pad| pad.center == remote)).unwrap();
    let (footprint, position) = (footprint.id.clone(), footprint.position);
    s.apply(
        crate::SET_FOOTPRINT_TRANSFORM,
        &json!({"board":board(&s),"footprint":footprint,"x_nm":position.x_nm,"y_nm":position.y_nm,"rotation":0,"side":"back",
        "expected_revision":s.revision()}),
    )
    .unwrap();
    let remote = tests::view(&s)
        .footprints()
        .filter(|fp| fp.id == footprint)
        .flat_map(|fp| fp.pads.into_iter())
        .find(|pad| pad.net.as_deref() == Some("ACCEPTED"))
        .unwrap()
        .center;

    // Old route: Front from a, Back along y = 6 mm, Front down to b.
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
    assert_eq!((old_tracks.len(), old_vias.len()), (3, 2));

    // An L-shaped Back pour: a bar over the old Back leg, and a leg down onto the remote pad.
    let route_net = tests::view(&s).copper_nets().unwrap()[&old_vias[0]].clone();
    let net_name = pour_net.unwrap_or(route_net.as_str()).to_owned();
    let anchor = s.project().unwrap().inspect_net_registry().unwrap()["nets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"].as_str() == Some(net_name.as_str()))
        .map(|row| row["anchor"].clone())
        .unwrap();
    let (left, mid, right) = (a.x_nm + 2 * MM, remote.x_nm - MM / 4, remote.x_nm + MM / 4);
    let bottom = remote.y_nm - MM / 4;
    s.apply(
        crate::board::zones::ADD_ZONE,
        &json!({"board":board(&s),"layer":back,"target":{"kind":"derived","anchor":anchor},
        "points":[at(left, 5 * MM), at(mid, 5 * MM), at(mid, bottom), at(right, bottom), at(right, 7 * MM), at(left, 7 * MM)],
        "expected_revision":s.revision()}),
    )
    .unwrap();
    (s, front, a, b, old_tracks, old_vias)
}

/// A Front-only bypass keeps the route's own endpoints, but the old Back leg and vias feed a
/// remote Back pad through a same-net pour. Preview and apply keep that copper and list it.
#[test]
fn same_net_pour_feeding_a_remote_pad_keeps_the_old_route() {
    let (mut s, front, a, b, old_tracks, old_vias) = pour_fed_remote_pad_board(None);
    let back_leg = tests::view(&s).tracks().iter().find(|track| track.layer != front).unwrap().id;
    let revision = s.revision();
    let preview = reroute(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, -4 * MM), true);
    assert_eq!(s.revision(), revision, "a preview changes nothing");
    for report in [preview, reroute(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, -4 * MM), false)] {
        assert_eq!(report["changed"], false);
        assert_eq!(report["removed_tracks"], json!([]));
        assert_eq!(report["removed_vias"], json!([]));
        let kept: BTreeSet<Uuid> = serde_json::from_value(report["kept_locked"].clone()).unwrap();
        // The pour covers the Back leg and the via at b's end (it starts 2 mm right of a).
        assert!(kept.contains(&back_leg), "the pour-touching Back leg is reported: {kept:?}");
        assert!(old_vias.iter().any(|via| kept.contains(via)), "the pour-touching via is reported: {kept:?}");
        assert!(kept.iter().all(|id| old_tracks.contains(id) || old_vias.contains(id)), "only old copper is reported");
    }
    let tracks = all_tracks(&s);
    assert!(old_tracks.iter().all(|track| tracks.contains(track)), "the old route stays");
    assert_eq!(all_vias(&s), old_vias);
}

/// Control: the same pour on another net cannot join the old route to anything, so the
/// ordinary bypass still removes the old route and its vias.
#[test]
fn other_net_pour_does_not_keep_the_old_route() {
    let other = tests::view(&tests::routed_fixture())
        .footprints()
        .flat_map(|fp| fp.pads.into_iter())
        .find_map(|pad| pad.net.filter(|net| net != "ACCEPTED"))
        .unwrap();
    let (mut s, front, a, b, old_tracks, old_vias) = pour_fed_remote_pad_board(Some(other.as_str()));
    let report = reroute(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, -4 * MM), false);
    assert_eq!(report["changed"], true);
    assert_eq!(report["removed_tracks"], json!(old_tracks));
    assert_eq!(report["removed_vias"], json!(old_vias));
    assert_eq!(report["kept_locked"], json!([]));
    assert!(all_vias(&s).is_empty());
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
    let CommandError::JoinsNets { details, .. } = error else { panic!("{error:?}") };
    assert_eq!(details["layer"], json!(front));
    assert_eq!(details["obstacle"]["kind"], "pad");
    assert_eq!(s.revision(), revision);
    assert_eq!(all_tracks(&s), before_tracks);
}

/// Non-boolean `remove_loops`, `remove_vias`, or `dry_run` values are refused by command validation.
#[test]
fn non_boolean_loop_flags_are_refused() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (a, b) = (pads[0], pads[1]);
    for field in ["remove_loops", "remove_vias", "dry_run"] {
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

/// `remove_loops` and `dry_run` accept empty and non-empty `replacements` / `via_moves` so
/// Shove and Highlight displacements work alongside loop removal without touching displaced copper.
#[test]
fn loop_flags_accept_empty_and_non_empty_displacements_and_protect_displaced_copper() {
    // 1) Empty `replacements: []` and `via_moves: []` work with both `dry_run: true` and `remove_loops: true`.
    for displaced in ["replacements", "via_moves"] {
        let mut s = tests::routed_fixture();
        let front = tests::copper_layers(&s)[0];
        let pads = accepted_pads(&s);
        let (a, b) = (pads[0], pads[1]);
        add(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, 6 * MM));
        let old_ids = all_tracks(&s);
        let before_rev = s.revision();

        let preview = s
            .execute(
                ADD_TRACKS,
                &json!({
                    "board": board(&s),
                    "layer": front,
                    "width_nm": DEFAULT_WIDTH_NM,
                    "points": detour(a, b, -6 * MM),
                    "remove_loops": true,
                    "dry_run": true,
                    displaced: [],
                    "expected_revision": before_rev,
                }),
            )
            .unwrap()["loop_removal"]
            .clone();
        assert_eq!(preview["changed"], true, "{displaced}: {preview}");
        assert_eq!(preview["dry_run"], true);
        assert_eq!(s.revision(), before_rev);
        assert_eq!(all_tracks(&s), old_ids);

        let applied = s
            .execute(
                ADD_TRACKS,
                &json!({
                    "board": board(&s),
                    "layer": front,
                    "width_nm": DEFAULT_WIDTH_NM,
                    "points": detour(a, b, -6 * MM),
                    "remove_loops": true,
                    displaced: [],
                    "expected_revision": before_rev,
                }),
            )
            .unwrap()["loop_removal"]
            .clone();
        assert_eq!(applied["changed"], true, "{displaced}: {applied}");
        assert_eq!(applied["dry_run"], false);
        let removed: Vec<Uuid> = serde_json::from_value(applied["removed_tracks"].clone()).unwrap();
        assert_eq!(removed, old_ids);
        assert_eq!(s.revision(), before_rev + 1);
    }

    // 2) Non-empty neighbor `replacements` and `via_moves` alongside `remove_loops: true` (both dry_run and applied).
    {
        let mut s = tests::routed_fixture();
        let front = tests::copper_layers(&s)[0];
        let pads = accepted_pads(&s);
        let (a, b) = (pads[0], pads[1]);
        add(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, 6 * MM));
        let old_loop_ids = all_tracks(&s);

        // Add a separate neighbor track and a separate neighbor via far from ACCEPTED pads.
        let nb_start = at(a.x_nm, -20 * MM);
        let nb_end = at(b.x_nm, -20 * MM);
        add(&mut s, front, 150_000, &[nb_start, nb_end]);
        let nb_track_id = all_tracks(&s).into_iter().find(|id| !old_loop_ids.contains(id)).unwrap();

        let nb_via_orig = at(a.x_nm - 15 * MM, -20 * MM);
        let nb_via_moved = at(a.x_nm - 15 * MM, -22 * MM);
        s.apply(ADD_VIA, &json!({"board":board(&s),"at":nb_via_orig,"expected_revision":s.revision()})).unwrap();
        let nb_via_id = all_vias(&s)[0];

        let before_snapshot = s.snapshot().unwrap();
        let before_rev = s.revision();
        let nb_replacement = vec![nb_start, at(a.x_nm + 2 * MM, -22 * MM), at(b.x_nm - 2 * MM, -22 * MM), nb_end];

        let mut params = json!({
            "board": board(&s),
            "layer": front,
            "width_nm": DEFAULT_WIDTH_NM,
            "points": detour(a, b, -6 * MM),
            "replacements": [{"track": nb_track_id, "points": nb_replacement}],
            "via_moves": [{"via": nb_via_id, "at": nb_via_moved}],
            "remove_loops": true,
            "dry_run": true,
            "expected_revision": before_rev,
        });

        let preview = s.execute(ADD_TRACKS, &params).unwrap()["loop_removal"].clone();
        assert_eq!(preview["changed"], true, "{preview}");
        assert_eq!(preview["dry_run"], true);
        let preview_removed: Vec<Uuid> = serde_json::from_value(preview["removed_tracks"].clone()).unwrap();
        assert_eq!(preview_removed, old_loop_ids);
        assert_eq!(preview["removed_vias"], json!([]));
        assert_eq!(preview["added_tracks"].as_array().unwrap().len(), 3, "displaced fragments must not appear in added_tracks");
        assert_eq!(preview["added_vias"], json!([]), "moved via must not appear in added_vias");
        assert_eq!(s.revision(), before_rev);

        params["dry_run"] = json!(false);
        let applied = s.execute(ADD_TRACKS, &params).unwrap()["loop_removal"].clone();
        assert_eq!(applied["changed"], true, "{applied}");
        assert_eq!(applied["dry_run"], false);
        let applied_removed: Vec<Uuid> = serde_json::from_value(applied["removed_tracks"].clone()).unwrap();
        assert_eq!(applied_removed, old_loop_ids);
        assert_eq!(applied["removed_vias"], json!([]));
        assert_eq!(applied["added_tracks"].as_array().unwrap().len(), 3);
        assert_eq!(applied["added_vias"], json!([]));
        assert_eq!(applied["kept_locked"], json!([]));
        assert_eq!(applied["kept_narrower"], json!([]));
        assert_eq!(applied["kept_vias"], json!([]));
        assert_eq!(s.revision(), before_rev + 1);

        // Neighbor track was replaced (3 fragments, original ID retained on first leg) and neighbor via moved.
        assert!(tests::view(&s).tracks().iter().any(|t| t.id == nb_track_id && t.start == nb_start && t.end == at(a.x_nm + 2 * MM, -22 * MM)));
        assert_eq!(tests::view(&s).vias().iter().find(|v| v.id == nb_via_id).unwrap().at, nb_via_moved);
        // 3 newly routed tracks + 3 shoved neighbor fragments = 6 tracks total.
        assert_eq!(all_tracks(&s).len(), 6);

        let after_tracks = tests::view(&s).tracks().to_vec();
        let after_vias = tests::view(&s).vias().to_vec();
        s.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(tests::view(&s).tracks(), before_snapshot.board.tracks.as_slice());
        assert_eq!(tests::view(&s).vias(), before_snapshot.board.vias.as_slice());
        s.apply("edit.redo", &Value::Null).unwrap();
        assert_eq!(tests::view(&s).tracks(), after_tracks.as_slice());
        assert_eq!(tests::view(&s).vias(), after_vias.as_slice());
    }

    // 3) Same-net displaced tracks are excluded from loop removal and from `kept_*` reports.
    {
        // 3a) When every segment of the old parallel path is displaced on the same net, nothing is removed.
        let mut s = tests::routed_fixture();
        let front = tests::copper_layers(&s)[0];
        let pads = accepted_pads(&s);
        let (a, b) = (pads[0], pads[1]);
        let (c1, c2) = (at(a.x_nm, 4 * MM), at(b.x_nm, 4 * MM));
        let (d1, d2) = (at(a.x_nm, 6 * MM), at(b.x_nm, 6 * MM));
        add(&mut s, front, DEFAULT_WIDTH_NM, &[a, c1, c2, b]);
        let old_tracks = tests::view(&s).tracks();
        let left_id = old_tracks.iter().find(|t| (t.start == a && t.end == c1) || (t.start == c1 && t.end == a)).unwrap().id;
        let top_id = old_tracks.iter().find(|t| (t.start == c1 && t.end == c2) || (t.start == c2 && t.end == c1)).unwrap().id;
        let right_id = old_tracks.iter().find(|t| (t.start == c2 && t.end == b) || (t.start == b && t.end == c2)).unwrap().id;
        let before_rev = s.revision();
        let reply = s
            .execute(
                ADD_TRACKS,
                &json!({
                    "board": board(&s),
                    "layer": front,
                    "width_nm": DEFAULT_WIDTH_NM,
                    "points": detour(a, b, -6 * MM),
                    "replacements": [
                        {"track": left_id, "points": [a, d1]},
                        {"track": top_id, "points": [d1, d2]},
                        {"track": right_id, "points": [d2, b]},
                    ],
                    "remove_loops": true,
                    "merge_same_net": true,
                    "expected_revision": before_rev,
                }),
            )
            .unwrap()["loop_removal"]
            .clone();
        assert_eq!(reply["changed"], false, "same-net displaced path must not be removed: {reply}");
        assert_eq!(reply["removed_tracks"], json!([]));
        assert_eq!(reply["kept_locked"], json!([]));
        assert_eq!(reply["kept_narrower"], json!([]));
        assert_eq!(reply["kept_vias"], json!([]));
        assert_eq!(reply["added_tracks"].as_array().unwrap().len(), 3);
        let now = all_tracks(&s);
        assert!(now.contains(&left_id) && now.contains(&top_id) && now.contains(&right_id));
        assert_eq!(now.len(), 6, "3 newly routed + 3 displaced tracks");

        // 3b) When only the top leg of an old detour is displaced on the same net, the displaced
        // fragments stay untouched while one undisplaced old leg still breaks the loop cleanly.
        let mut s2 = tests::routed_fixture();
        let front2 = tests::copper_layers(&s2)[0];
        let pads2 = accepted_pads(&s2);
        let (a, b) = (pads2[0], pads2[1]);
        let (c1, c2) = (at(a.x_nm, 4 * MM), at(b.x_nm, 4 * MM));
        add(&mut s2, front2, DEFAULT_WIDTH_NM, &[a, c1, c2, b]);
        let top_id = tests::view(&s2).tracks().iter().find(|t| (t.start == c1 && t.end == c2) || (t.start == c2 && t.end == c1)).unwrap().id;
        let reply2 = s2
            .execute(
                ADD_TRACKS,
                &json!({
                    "board": board(&s2),
                    "layer": front2,
                    "width_nm": DEFAULT_WIDTH_NM,
                    "points": detour(a, b, -6 * MM),
                    "replacements": [{"track": top_id, "points": [c1, at(a.x_nm, 6 * MM), at(b.x_nm, 6 * MM), c2]}],
                    "remove_loops": true,
                    "expected_revision": s2.revision(),
                }),
            )
            .unwrap()["loop_removal"]
            .clone();
        let removed2: Vec<Uuid> = serde_json::from_value(reply2["removed_tracks"].clone()).unwrap();
        assert_eq!(removed2.len(), 1, "one undisplaced leg breaks the cycle: {reply2}");
        assert!(!removed2.contains(&top_id), "displaced track must never be removed");
        assert_eq!(reply2["kept_locked"], json!([]));
        assert_eq!(reply2["kept_narrower"], json!([]));
        assert_eq!(reply2["kept_vias"], json!([]));
        assert!(tests::view(&s2).tracks().iter().any(|t| t.id == top_id));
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

/// Fill a board to within 32..36 bytes of the native document limit while keeping the embedded
/// accepted baseline under its separate 16 MiB cap.
fn pad_board_near_document_limit(session: &mut Session) -> (String, usize) {
    let mut project = session.project().unwrap().clone();
    super::capacity_tests::add_unrouted_board_padding(&mut project, 36);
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
/// document-size enforcement: both refuse when kept copper pushes the board over the
/// limit, and both succeed when loop removal frees enough bytes to stay under the ceiling.
#[test]
fn dry_run_and_apply_share_document_size_limit_and_worker_preparation() {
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
    let limit_mib = format!("{} MiB", crate::persistence::MAX_DOCUMENT_BYTES >> 20);

    // Case 1: Narrower route keeps the wide old loop (`kept_narrower`), exceeding the document limit.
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
        assert!(matches!(err, CommandError::InvalidParams(ref msg) if msg.contains(&limit_mib)), "dry_run={dry_run}: {err:?}");
        assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!(s.revision(), rev);
        assert_eq!(s.inspect()["can_undo"], can_undo);
    }

    // Case 2: Equal-width straighter 3-segment route replaces the 5-segment old route,
    // shrinking the serialized document below the document limit. Both dry_run and apply succeed, and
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
    assert_eq!(actual["removed_teardrops"], expected["removed_teardrops"]);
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
    let pitch = MM;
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
    let mut planner = super::loops::Planner::new(cand_arc.clone(), cand_arc, lands, members, added, None, true);
    let (cleaned, report_ml) = loop {
        if let Some(done) = planner.step(usize::MAX) {
            break done.unwrap();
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

/// Large unpinned degree-3 comb spines (`K = 255` and `K = 1,000` rungs) peel in O(K log^2 K)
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

/// Build an `m_bays`-bay periodic comb (`4 * m_bays` spine segments of length `0.1 mm`, `m_bays + 1`
/// boundary rungs at `j % 4 == 0` of length `1.0 mm` that are either locked or `2 * w` wide, and
/// `3 * m_bays` unlocked interior chevron rungs of length ~`1.003 mm`) bypassed by one straight
/// `is_added` rail touching every rung tip.
fn build_periodic_bay_comb(m_bays: usize, widen_boundary: bool) -> (Session, Uuid, Vec<Point>, Vec<Uuid>, usize) {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (ac, bc) = (pads[0], pads[1]);
    let w = 20_000i64;
    let pitch = 100_000i64;
    let spine_y = -6 * MM;
    let rail_y = spine_y - MM;
    let total_rungs = 4 * m_bays;

    let mut project = s.project().unwrap().clone();
    let board_data = std::sync::Arc::make_mut(&mut project.board);
    let mut next_id = 1u128;
    let mut push_track = |start: Point, end: Point, width_nm: i64, locked: bool| -> Uuid {
        let id = Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_0000 | next_id);
        next_id += 1;
        board_data.tracks.push(Track { id, layer: front, width_nm, start, end, locked });
        id
    };

    push_track(ac, at(ac.x_nm, spine_y), w, false);
    for j in 1..=total_rungs {
        let x0 = ac.x_nm - ((j - 1) as i64) * pitch;
        let x1 = ac.x_nm - (j as i64) * pitch;
        push_track(at(x0, spine_y), at(x1, spine_y), w, false);
    }

    let mut boundary_ids = Vec::with_capacity(m_bays + 1);
    for j in 0..=total_rungs {
        let x = ac.x_nm - (j as i64) * pitch;
        if j.is_multiple_of(4) {
            let width_nm = if widen_boundary { w * 2 } else { w };
            let locked = !widen_boundary;
            boundary_ids.push(push_track(at(x, spine_y), at(x, rail_y), width_nm, locked));
        } else {
            let elbow = at(x + 40_000, spine_y - 500_000);
            push_track(at(x, spine_y), elbow, w, false);
            push_track(elbow, at(x, rail_y), w, false);
        }
    }

    push_track(at(ac.x_nm, rail_y), at(bc.x_nm, rail_y), w, false);
    push_track(at(bc.x_nm, rail_y), bc, w, false);
    board_data.tracks.sort_by_key(|track| track.id);
    s.open_snapshot(std::sync::Arc::new(project));

    let rail_pts = vec![at(ac.x_nm, rail_y), at(ac.x_nm - (total_rungs as i64) * pitch, rail_y)];
    // Every bay peels all 3 interior chevrons (6 tracks). Removing even bay `k`'s merged 4-track
    // spine drops boundary `4k+4` to degree 2, merging bay `k+1`'s spine with the protected
    // boundary rung so no dangling stub is created; thus for even `m_bays`, exactly `m_bays / 2`
    // bay spines peel (`(m_bays / 2) * 4 + (3 * m_bays) * 2 = 8 * m_bays` tracks total).
    debug_assert!(m_bays.is_multiple_of(2));
    let expected_removed = 8 * m_bays;
    (s, front, rail_pts, boundary_ids, expected_removed)
}

/// Periodic `M`-bay locked/wider-rung combs (`M = 250` and `M = 1,000`) peel every unlocked
/// interior rung and even-bay merged spine in a single decremental HDT pass without quadratic restarts.
#[test]
fn locked_and_wider_bay_comb_peels_without_quadratic_restarts() {
    let w = 20_000i64;

    for m_bays in [250usize, 1_000usize] {
        let (mut s, front, rail_pts, boundary_ids, expected_removed) = build_periodic_bay_comb(m_bays, false);
        let groups_before = pad_groups(&s);
        let start = std::time::Instant::now();
        let reply = reroute(&mut s, front, w, &rail_pts, false);
        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        eprintln!("locked_bay_comb_bays={m_bays}_ms={elapsed_ms:.3}");

        assert_eq!(reply["changed"], true, "{reply}");
        let removed: BTreeSet<Uuid> = serde_json::from_value(reply["removed_tracks"].clone()).unwrap();
        let kept_locked: BTreeSet<Uuid> = serde_json::from_value(reply["kept_locked"].clone()).unwrap();
        assert_eq!(removed.len(), expected_removed, "expected all interior rungs + even bay spines removed");
        assert!(!removed.contains(&boundary_ids[0]), "boundary rung 0 becomes the bridge from pad ac and must stay");
        assert!(!kept_locked.contains(&boundary_ids[0]), "bridge boundary rung 0 is no longer in a cycle");
        for id in &boundary_ids[1..] {
            assert!(!removed.contains(id), "locked boundary rung must be preserved");
            assert!(kept_locked.contains(id), "locked boundary rung remaining in cycle must be reported");
        }
        assert_eq!(pad_groups(&s), groups_before);
    }

    // Wider (unlocked) boundary rungs behave identically and report in `kept_narrower`.
    let (mut s_wide, front_w, rail_w, wide_ids, expected_removed_w) = build_periodic_bay_comb(50, true);
    let groups_w = pad_groups(&s_wide);
    let reply_w = reroute(&mut s_wide, front_w, w, &rail_w, false);
    assert_eq!(reply_w["changed"], true, "{reply_w}");
    let removed_w: BTreeSet<Uuid> = serde_json::from_value(reply_w["removed_tracks"].clone()).unwrap();
    let kept_narrower: BTreeSet<Uuid> = serde_json::from_value(reply_w["kept_narrower"].clone()).unwrap();
    assert_eq!(removed_w.len(), expected_removed_w);
    assert!(!removed_w.contains(&wide_ids[0]));
    assert!(!kept_narrower.contains(&wide_ids[0]));
    for id in &wide_ids[1..] {
        assert!(!removed_w.contains(id));
        assert!(kept_narrower.contains(id));
    }
    assert_eq!(pad_groups(&s_wide), groups_w);
}

/// Build an unlocked alternating-rung comb with `k_rungs` outer rungs: bridge rung `0` has length
/// `0.70 mm`, spine segments `0.40 mm` (so each merged 2-segment spine is `0.80 mm`), even rungs
/// `0.728..0.762 mm`, and odd rungs `0.860 mm`, connected by a single straight `is_added` rail
/// touching every rung tip so every odd rung peels first and triggers a non-leaf contraction.
fn build_alternating_rung_comb(k_rungs: usize) -> (Session, Uuid, Vec<Point>, Uuid) {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (ac, bc) = (pads[0], pads[1]);
    let w = 20_000i64;
    let pitch = 400_000i64;
    let spine_y = -6 * MM;
    let rail_y = spine_y - 700_000;

    let mut project = s.project().unwrap().clone();
    let board_data = std::sync::Arc::make_mut(&mut project.board);
    let mut next_id = 1u128;
    let mut push_track = |start: Point, end: Point| -> Uuid {
        let id = Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_0000 | next_id);
        next_id += 1;
        board_data.tracks.push(Track { id, layer: front, width_nm: w, start, end, locked: false });
        id
    };

    push_track(ac, at(ac.x_nm, spine_y));
    for j in 1..=k_rungs {
        let x0 = ac.x_nm - ((j - 1) as i64) * pitch;
        let x1 = ac.x_nm - (j as i64) * pitch;
        push_track(at(x0, spine_y), at(x1, spine_y));
    }

    let bridge_id = push_track(at(ac.x_nm, spine_y), at(ac.x_nm, rail_y));
    for j in 1..=k_rungs {
        let x = ac.x_nm - (j as i64) * pitch;
        let dx = if !j.is_multiple_of(2) { 250_000 } else { (100_000 + (j as i64) * 50).min(150_000) };
        let elbow = at(x + dx, spine_y - 350_000);
        push_track(at(x, spine_y), elbow);
        push_track(elbow, at(x, rail_y));
    }

    push_track(at(ac.x_nm, rail_y), at(bc.x_nm, rail_y));
    push_track(at(bc.x_nm, rail_y), bc);
    board_data.tracks.sort_by_key(|track| track.id);
    s.open_snapshot(std::sync::Arc::new(project));

    let rail_pts = vec![at(ac.x_nm, rail_y), at(ac.x_nm - (k_rungs as i64) * pitch, rail_y)];
    (s, front, rail_pts, bridge_id)
}

/// Plain unlocked alternating-rung combs (`K = 250` and `K = 1,000`, zero locks) peel every outer
/// rung and spine segment in exact greedy order without non-leaf contraction restarts.
#[test]
fn alternating_rung_comb_without_locks_peels_in_subquadratic_time() {
    let w = 20_000i64;

    for k_rungs in [250usize, 1_000usize] {
        let (mut s, front, rail_pts, bridge_id) = build_alternating_rung_comb(k_rungs);
        let groups_before = pad_groups(&s);
        let start = std::time::Instant::now();
        let reply = reroute(&mut s, front, w, &rail_pts, false);
        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        eprintln!("alt_comb_rungs={k_rungs}_ms={elapsed_ms:.3}");

        assert_eq!(reply["changed"], true, "{reply}");
        let removed: BTreeSet<Uuid> = serde_json::from_value(reply["removed_tracks"].clone()).unwrap();
        assert!(!removed.contains(&bridge_id), "unique shortest bridge rung must stay");
        assert_eq!(removed.len(), k_rungs * 3, "expected all {k_rungs} outer chevrons (2 segments each) + {k_rungs} spine segments removed");
        assert_eq!(pad_groups(&s), groups_before);
    }
}

/// Periodic locked vias along an unpinned spine contract into non-eligible chains without forcing
/// outer-pass restarts, preserving all locked vias and reporting them in `kept_locked`.
#[test]
fn protected_via_comb_peels_without_restarts_and_reports_kept_locked() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (ac, bc) = (pads[0], pads[1]);
    let w = 100_000i64;
    let pitch = MM;
    let spine_y = -6 * MM;
    let rail_y = spine_y - MM;
    let m_bays = 60usize;
    let total_rungs = 4 * m_bays;

    let mut project = s.project().unwrap().clone();
    let board_data = std::sync::Arc::make_mut(&mut project.board);
    let mut next_id = 1u128;
    let mut push_track = |start: Point, end: Point, locked: bool| -> Uuid {
        let id = Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_0000 | next_id);
        next_id += 1;
        board_data.tracks.push(Track { id, layer: front, width_nm: w, start, end, locked });
        id
    };

    push_track(ac, at(ac.x_nm, spine_y), false);
    for j in 1..=total_rungs {
        let x0 = ac.x_nm - ((j - 1) as i64) * pitch;
        let x1 = ac.x_nm - (j as i64) * pitch;
        push_track(at(x0, spine_y), at(x1, spine_y), false);
    }

    let mut locked_via_ids = Vec::new();
    for k in 1..m_bays {
        let x = ac.x_nm - ((4 * k) as i64) * pitch;
        let vid = Uuid::from_u128(0x0000_0000_0000_4000_8000_0001_0000_0000 | (k as u128));
        board_data.vias.push(Via {
            id: vid,
            net_assignment: None,
            locked: true,
            stitch_group: None,
            at: at(x, spine_y),
            diameter_nm: 600_000,
            drill_nm: 300_000,
            test_points: crate::board::test_points::Flags::default(),
            protection: None,
        });
        locked_via_ids.push(vid);
    }

    let bridge_id = push_track(at(ac.x_nm, spine_y), at(ac.x_nm, rail_y), true);
    let end_locked_id = push_track(at(ac.x_nm - (total_rungs as i64) * pitch, spine_y), at(ac.x_nm - (total_rungs as i64) * pitch, rail_y), true);
    for j in 1..total_rungs {
        let x = ac.x_nm - (j as i64) * pitch;
        let elbow = at(x + 550_000, spine_y - 500_000);
        push_track(at(x, spine_y), elbow, false);
        push_track(elbow, at(x, rail_y), false);
    }
    push_track(at(ac.x_nm, rail_y), at(bc.x_nm, rail_y), false);
    push_track(at(bc.x_nm, rail_y), bc, false);
    board_data.tracks.sort_by_key(|track| track.id);
    board_data.vias.sort_by_key(|via| via.id);
    s.open_snapshot(std::sync::Arc::new(project));

    let groups_before = pad_groups(&s);
    let rail_pts = vec![at(ac.x_nm, rail_y), at(ac.x_nm - (total_rungs as i64) * pitch, rail_y)];
    let reply = reroute(&mut s, front, w, &rail_pts, false);
    assert_eq!(reply["changed"], true, "{reply}");
    let removed: BTreeSet<Uuid> = serde_json::from_value(reply["removed_tracks"].clone()).unwrap();
    let kept_locked: BTreeSet<Uuid> = serde_json::from_value(reply["kept_locked"].clone()).unwrap();
    assert!(!removed.contains(&bridge_id));
    assert!(!removed.contains(&end_locked_id));
    // Exact greedy order: bay 0 has no locked via on vertices 1..3, so chevrons 1..3 (6 tracks)
    // and bay-0 spine segments 0..4 (4 tracks) peel first; chevron 4 then merges across the locked
    // via at x_4 with spine 4..5, locking the remaining spine while chevrons 5..239 (470 tracks)
    // peel and contract into that single protected chain (6 + 4 + 470 = 480 tracks).
    assert_eq!(removed.len(), 480, "expected bay-0 chevrons/spine plus all unlocked chevrons 5..239 removed");
    assert_eq!(reply["removed_vias"], json!([]), "no locked via may be removed");
    for vid in &locked_via_ids {
        assert!(kept_locked.contains(vid), "locked via on remaining cycle must be reported");
    }
    // Removing bay-0 spine leaves `bridge_id` as the unique bridge from pad `ac` (not in a cycle),
    // while `end_locked_id` stays on the remaining cycle protected by the locked vias.
    assert!(!kept_locked.contains(&bridge_id));
    assert!(kept_locked.contains(&end_locked_id));
    assert_eq!(pad_groups(&s), groups_before);
}

/// Expected sets from the independent step-by-step greedy loop-removal oracle.
struct OracleReport {
    removed_tracks: BTreeSet<Uuid>,
    removed_vias: BTreeSet<Uuid>,
    kept_locked: BTreeSet<Uuid>,
    kept_narrower: BTreeSet<Uuid>,
}

fn pt_key(p: Point) -> (i64, i64) {
    (p.x_nm, p.y_nm)
}

/// Simple reference greedy loop remover for single-layer non-crossing endpoint-only test graphs:
/// repeatedly finds bridges by O(V + E) DFS, compresses maximal unpinned degree-2 old chains, and
/// removes the single longest eligible non-bridge chain (breaking ties by smallest `min_id`).
fn reference_greedy_remove(tracks: &[Track], vias: &[Via], added: &BTreeSet<Uuid>, pinned_pts: &BTreeSet<(i64, i64)>) -> OracleReport {
    let new_width_nm = tracks.iter().filter(|t| added.contains(&t.id)).map(|t| t.width_nm).min().unwrap_or(0);
    let mut live_tracks: BTreeSet<Uuid> = tracks.iter().map(|t| t.id).collect();
    let mut live_vias: BTreeSet<Uuid> = vias.iter().map(|v| v.id).collect();
    let mut removed_tracks = BTreeSet::new();
    let mut removed_vias = BTreeSet::new();

    // Compute which old tracks were already bridges BEFORE `added` existed (the only old tracks
    // that are allowed to be removed when `added` creates a cycle).
    let old_only: Vec<&Track> = tracks.iter().filter(|t| !added.contains(&t.id)).collect();
    let old_bridges = find_bridges_in_tracks(&old_only);

    let mut kept_locked = BTreeSet::new();
    let mut kept_narrower = BTreeSet::new();

    loop {
        let cur: Vec<&Track> = tracks.iter().filter(|t| live_tracks.contains(&t.id)).collect();
        let cur_bridges = find_bridges_in_tracks(&cur);

        let mut pt_to_idx: BTreeMap<(i64, i64), usize> = BTreeMap::new();
        let mut idx_to_pt: Vec<(i64, i64)> = Vec::new();
        let mut pt_idx = |p: Point| -> usize {
            let k = pt_key(p);
            if let Some(&i) = pt_to_idx.get(&k) {
                i
            } else {
                let i = idx_to_pt.len();
                pt_to_idx.insert(k, i);
                idx_to_pt.push(k);
                i
            }
        };
        let mut edge_uv = Vec::with_capacity(cur.len());
        for t in &cur {
            let u = pt_idx(t.start);
            let v = pt_idx(t.end);
            edge_uv.push((u, v));
        }
        drop(pt_idx);
        let mut adj: Vec<Vec<(usize, usize)>> = vec![Vec::new(); idx_to_pt.len()];
        for (ei, &(u, v)) in edge_uv.iter().enumerate() {
            adj[u].push((ei, v));
            adj[v].push((ei, u));
        }

        let mut via_at_pt: BTreeMap<(i64, i64), Vec<&Via>> = BTreeMap::new();
        for v in vias.iter().filter(|v| live_vias.contains(&v.id)) {
            via_at_pt.entry(pt_key(v.at)).or_default().push(v);
        }

        let is_internal = |vi: usize| -> bool {
            let pt = idx_to_pt[vi];
            if pinned_pts.contains(&pt) {
                return false;
            }
            if adj[vi].len() != 2 {
                return false;
            }
            adj[vi].iter().all(|&(ei, _)| !added.contains(&cur[ei].id))
        };

        type ChainCandidate = (u128, Reverse<Uuid>, Vec<Uuid>, Vec<Uuid>);
        let mut visited_e = vec![false; cur.len()];
        let mut best: Option<ChainCandidate> = None;
        kept_locked.clear();
        kept_narrower.clear();

        for start_ei in 0..cur.len() {
            if visited_e[start_ei] || added.contains(&cur[start_ei].id) {
                continue;
            }
            // Walk maximal chain of old edges through unpinned degree-2 vertices.
            visited_e[start_ei] = true;
            let mut chain = vec![start_ei];
            let mut internal_pts = Vec::new();
            let (u0, v0) = edge_uv[start_ei];
            let mut ends = [u0, v0];
            for end in &mut ends {
                let mut cur_v = *end;
                let mut prev_e = start_ei;
                while is_internal(cur_v) {
                    let Some(&(next_e, next_v)) = adj[cur_v].iter().find(|&&(ei, _)| ei != prev_e) else { break };
                    if visited_e[next_e] || added.contains(&cur[next_e].id) {
                        break;
                    }
                    internal_pts.push(idx_to_pt[cur_v]);
                    visited_e[next_e] = true;
                    chain.push(next_e);
                    prev_e = next_e;
                    cur_v = next_v;
                }
                *end = cur_v;
            }

            if ends[0] == ends[1] {
                continue;
            }
            // Chain is a bridge of the current graph iff any edge in it is a current bridge.
            if chain.iter().any(|&ei| cur_bridges.contains(&cur[ei].id)) {
                continue;
            }
            // Only remove chains whose old edges were all bridges before the new route was added.
            if !chain.iter().all(|&ei| old_bridges.contains(&cur[ei].id)) {
                continue;
            }

            let mut length_nm = 0u128;
            let mut min_id = Uuid::from_u128(u128::MAX);
            let mut max_width_nm = 0i64;
            let mut locked_ids = Vec::new();
            let mut chain_track_ids = Vec::new();
            for &ei in &chain {
                let t = cur[ei];
                let dx = (t.end.x_nm - t.start.x_nm) as f64;
                let dy = (t.end.y_nm - t.start.y_nm) as f64;
                length_nm += dx.hypot(dy).round() as u128;
                min_id = min_id.min(t.id);
                max_width_nm = max_width_nm.max(t.width_nm);
                if t.locked {
                    locked_ids.push(t.id);
                }
                chain_track_ids.push(t.id);
            }
            let mut chain_via_ids = Vec::new();
            for pt in &internal_pts {
                if let Some(vs) = via_at_pt.get(pt) {
                    for v in vs {
                        if v.locked || !v.test_points.is_empty() || v.net_assignment.is_some() {
                            locked_ids.push(v.id);
                        } else {
                            chain_via_ids.push(v.id);
                        }
                    }
                }
            }

            if !locked_ids.is_empty() {
                kept_locked.extend(locked_ids);
                continue;
            }
            if new_width_nm < max_width_nm {
                kept_narrower.extend(chain_track_ids);
                continue;
            }
            let cand = (length_nm, Reverse(min_id), chain_track_ids, chain_via_ids);
            if best.as_ref().is_none_or(|b| (cand.0, cand.1) > (b.0, b.1)) {
                best = Some(cand);
            }
        }

        let Some((_, _, tids, vids)) = best else {
            break;
        };
        for tid in tids {
            live_tracks.remove(&tid);
            removed_tracks.insert(tid);
        }
        for vid in vids {
            live_vias.remove(&vid);
            removed_vias.insert(vid);
        }
    }

    OracleReport { removed_tracks, removed_vias, kept_locked, kept_narrower }
}

/// Find bridge track IDs in an undirected track graph via Tarjan DFS.
fn find_bridges_in_tracks(tracks: &[&Track]) -> BTreeSet<Uuid> {
    let mut pt_to_idx: BTreeMap<(i64, i64), usize> = BTreeMap::new();
    let mut n = 0usize;
    let mut pt_idx = |p: Point| -> usize {
        let k = pt_key(p);
        if let Some(&i) = pt_to_idx.get(&k) {
            i
        } else {
            let i = n;
            n += 1;
            pt_to_idx.insert(k, i);
            i
        }
    };
    let mut edge_uv = Vec::with_capacity(tracks.len());
    for t in tracks {
        edge_uv.push((pt_idx(t.start), pt_idx(t.end)));
    }
    drop(pt_idx);
    let mut adj: Vec<Vec<(usize, usize)>> = vec![Vec::new(); n];
    for (ei, &(u, v)) in edge_uv.iter().enumerate() {
        adj[u].push((ei, v));
        adj[v].push((ei, u));
    }
    let mut disc = vec![0usize; n];
    let mut low = vec![0usize; n];
    let mut timer = 0usize;
    let mut bridges = BTreeSet::new();

    #[allow(clippy::too_many_arguments)]
    fn dfs(
        u: usize,
        pe: usize,
        adj: &[Vec<(usize, usize)>],
        tracks: &[&Track],
        disc: &mut [usize],
        low: &mut [usize],
        timer: &mut usize,
        bridges: &mut BTreeSet<Uuid>,
    ) {
        *timer += 1;
        disc[u] = *timer;
        low[u] = *timer;
        for &(ei, v) in &adj[u] {
            if ei == pe {
                continue;
            }
            if disc[v] == 0 {
                dfs(v, ei, adj, tracks, disc, low, timer, bridges);
                low[u] = low[u].min(low[v]);
                if low[v] > disc[u] {
                    bridges.insert(tracks[ei].id);
                }
            } else {
                low[u] = low[u].min(disc[v]);
            }
        }
    }

    for v in 0..n {
        if disc[v] == 0 {
            dfs(v, usize::MAX, &adj, tracks, &mut disc, &mut low, &mut timer, &mut bridges);
        }
    }
    bridges
}

/// Decremental HDT peeling matches an independent step-by-step brute-force greedy oracle identically
/// across multi-bay combs, equal-length ties, locked/wider rungs, protected vias, and irregular
/// pseudo-random tree-plus-rail topologies.
#[test]
fn general_peeling_matches_reference_greedy_removal_order() {
    let w = 100_000i64;
    let pitch = MM;

    // 10 deterministic pseudo-random tree-plus-rail graphs with varying lengths, equal-length ties,
    // occasional locked tracks, wider tracks, and locked/unlocked vias on internal spine vertices.
    for seed in 1u64..=10 {
        let mut s = tests::routed_fixture();
        let front = tests::copper_layers(&s)[0];
        let pads = accepted_pads(&s);
        let (ac, bc) = (pads[0], pads[1]);
        let spine_y = -6 * MM;
        let rail_y = spine_y - MM;
        let rungs = 12usize;

        let mut rng = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mut next_u64 = || -> u64 {
            rng = rng.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            rng
        };

        let mut project = s.project().unwrap().clone();
        let board_data = std::sync::Arc::make_mut(&mut project.board);
        let mut next_id = 1u128;
        let mut push_track = |start: Point, end: Point, width_nm: i64, locked: bool| -> Uuid {
            // Scramble UUID order deterministically so tie-breaking by `min_id` is exercised too.
            let salt = (next_id.wrapping_mul(0x9e37_79b9) ^ (seed as u128).wrapping_mul(0x517c_c1b7)) & 0xffff;
            let id = Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_0000 | (salt << 16) | next_id);
            next_id += 1;
            board_data.tracks.push(Track { id, layer: front, width_nm, start, end, locked });
            id
        };

        // Anchor tree rooted at `ac` with spine + rungs + occasional upper spurs.
        push_track(ac, at(ac.x_nm, spine_y), w, false);
        for j in 1..=rungs {
            let x0 = ac.x_nm - ((j - 1) as i64) * pitch;
            let x1 = ac.x_nm - (j as i64) * pitch;
            let locked = next_u64().is_multiple_of(11);
            let width_nm = if !locked && next_u64().is_multiple_of(13) { w * 2 } else { w };
            push_track(at(x0, spine_y), at(x1, spine_y), width_nm, locked);

            if j < rungs && next_u64().is_multiple_of(5) {
                let vid = Uuid::from_u128(0x0000_0000_0000_4000_8000_0002_0000_0000 | ((seed as u128) << 8) | (j as u128));
                let v_locked = next_u64().is_multiple_of(2);
                board_data.vias.push(Via {
                    id: vid,
                    net_assignment: None,
                    locked: v_locked,
                    stitch_group: None,
                    at: at(x1, spine_y),
                    diameter_nm: 600_000,
                    drill_nm: 300_000,
                    test_points: crate::board::test_points::Flags::default(),
                    protection: None,
                });
            }
        }

        // Build rungs with a mix of straight (1.0 mm), equal-length chevrons (ties!), and varied chevrons.
        for j in 0..=rungs {
            let x = ac.x_nm - (j as i64) * pitch;
            let mode = next_u64() % 4;
            let locked = j > 0 && next_u64().is_multiple_of(9);
            let width_nm = if !locked && j > 0 && next_u64().is_multiple_of(11) { w * 2 } else { w };
            if mode == 0 || j == 0 {
                push_track(at(x, spine_y), at(x, rail_y), width_nm, locked);
            } else {
                let dx = match mode {
                    1 => 300_000,
                    2 => 450_000,
                    _ => 550_000,
                };
                let elbow = at(x + dx, spine_y - 500_000);
                push_track(at(x, spine_y), elbow, width_nm, locked);
                push_track(elbow, at(x, rail_y), width_nm, locked);
            }
        }

        // Connect `bc` cleanly to `(ac.x_nm, rail_y)`.
        push_track(at(ac.x_nm, rail_y), at(bc.x_nm, rail_y), w, false);
        push_track(at(bc.x_nm, rail_y), bc, w, false);

        // Add explicit segment-by-segment rail tracks (avoiding interior crossings so our simple
        // endpoint-only oracle operates on the exact same topological graph).
        let mut added = BTreeSet::new();
        for j in 1..=rungs {
            let x0 = ac.x_nm - ((j - 1) as i64) * pitch;
            let x1 = ac.x_nm - (j as i64) * pitch;
            added.insert(push_track(at(x0, rail_y), at(x1, rail_y), w, false));
        }

        board_data.tracks.sort_by_key(|track| track.id);
        board_data.vias.sort_by_key(|via| via.id);
        let pinned: BTreeSet<(i64, i64)> = pads.iter().copied().map(pt_key).collect();
        let expected = reference_greedy_remove(&board_data.tracks, &board_data.vias, &added, &pinned);

        let cand_arc = std::sync::Arc::new(project);
        s.open_snapshot(cand_arc.clone());
        let groups_before = pad_groups(&s);
        let lands = std::sync::Arc::new(super::lands(tests::view(&s)));
        let mut ib = super::IslandBuilder::new(&lands, &cand_arc.board.tracks, &cand_arc.board.vias);
        while !ib.step(usize::MAX) {}
        let (_, members) = ib.finish(&lands, &cand_arc.board.tracks, &cand_arc.board.vias);
        let mut planner = super::loops::Planner::new(cand_arc.clone(), cand_arc, lands, members, added, None, true);
        let (cleaned, report) = loop {
            if let Some(done) = planner.step(usize::MAX) {
                break done.unwrap();
            }
        };

        let got_tracks: BTreeSet<Uuid> = report.removed_tracks.iter().copied().collect();
        let got_vias: BTreeSet<Uuid> = report.removed_vias.iter().copied().collect();
        let got_locked: BTreeSet<Uuid> = report.kept_locked.iter().copied().collect();
        let got_narrower: BTreeSet<Uuid> = report.kept_narrower.iter().copied().collect();
        assert_eq!(got_tracks, expected.removed_tracks, "seed {seed}: removed_tracks mismatch");
        assert_eq!(got_vias, expected.removed_vias, "seed {seed}: removed_vias mismatch");
        assert_eq!(got_locked, expected.kept_locked, "seed {seed}: kept_locked mismatch");
        assert_eq!(got_narrower, expected.kept_narrower, "seed {seed}: kept_narrower mismatch");

        s.open_snapshot(cleaned);
        assert_eq!(pad_groups(&s), groups_before, "seed {seed}: pad connectivity broken");
    }
}

/// Long unbranched chains (`>= 512` segments) yield cooperatively inside chain walking and
/// degree-2 merging when stepped with budget = 1, producing the exact same diff as synchronous
/// execution.
#[test]
fn long_unbranched_chain_yields_cooperatively_during_walk_and_merge() {
    let w = 100_000i64;
    let segments = 600usize;
    let step_nm = 200_000i64;

    let build_long_chain = || -> (Session, Uuid, Vec<Point>) {
        let mut s = tests::routed_fixture();
        let front = tests::copper_layers(&s)[0];
        let pads = accepted_pads(&s);
        let (ac, bc) = (pads[0], pads[1]);
        let dir = if bc.x_nm >= ac.x_nm { 1i64 } else { -1i64 };
        let start_pt = at(ac.x_nm, -6 * MM);
        let end_pt = at(ac.x_nm + dir * (segments as i64) * step_nm, -6 * MM);
        let arch_y = -10 * MM;

        let mut project = s.project().unwrap().clone();
        let board_data = std::sync::Arc::make_mut(&mut project.board);
        let mut next_id = 1u128;
        let mut push_track = |start: Point, end: Point| {
            let id = Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_0000 | next_id);
            next_id += 1;
            board_data.tracks.push(Track { id, layer: front, width_nm: w, start, end, locked: false });
        };

        push_track(ac, start_pt);
        push_track(start_pt, at(start_pt.x_nm, arch_y));
        for i in 0..segments {
            let x0 = start_pt.x_nm + dir * (i as i64) * step_nm;
            let x1 = start_pt.x_nm + dir * ((i + 1) as i64) * step_nm;
            push_track(at(x0, arch_y), at(x1, arch_y));
        }
        push_track(at(end_pt.x_nm, arch_y), end_pt);
        push_track(end_pt, at(end_pt.x_nm, -3 * MM));
        push_track(at(end_pt.x_nm, -3 * MM), at(bc.x_nm, -3 * MM));
        push_track(at(bc.x_nm, -3 * MM), bc);
        board_data.tracks.sort_by_key(|track| track.id);
        s.open_snapshot(std::sync::Arc::new(project));
        (s, front, vec![start_pt, end_pt])
    };

    let (mut s_sync, front_sync, pts_sync) = build_long_chain();
    let sync_params = json!({
        "board": board(&s_sync),
        "layer": front_sync,
        "width_nm": w,
        "points": pts_sync,
        "remove_loops": true,
        "expected_revision": s_sync.revision(),
    });
    let expected = s_sync.execute(ADD_TRACKS, &sync_params).unwrap()["loop_removal"].clone();
    assert_eq!(expected["removed_tracks"].as_array().unwrap().len(), segments + 2);

    let (s_step, front_step, pts_step) = build_long_chain();
    let step_params = json!({
        "board": board(&s_step),
        "layer": front_step,
        "width_nm": w,
        "points": pts_step,
        "remove_loops": true,
        "expected_revision": s_step.revision(),
    });
    let mut job = s_step.prepare_copper_edit(ADD_TRACKS, &step_params).unwrap();
    let mut loop_steps = 0usize;
    while !job.step(1) {
        if job.progress().stage == "Removing redundant loops" {
            loop_steps += 1;
        }
    }
    assert!(loop_steps >= 15, "expected cooperative yields across the {segments}-segment chain walk, got {loop_steps}");
    let prepared = job.take_result().unwrap().unwrap();
    let actual = prepared.loop_removal().unwrap().report(board(&s_step), false);
    assert_eq!(actual["removed_tracks"], expected["removed_tracks"]);
    assert_eq!(actual["removed_vias"], expected["removed_vias"]);
}

/// Regression for cooperative per-poll boundedness across:
/// - many small disjoint islands (`island.len() < WORK_CHUNK`),
/// - a single straight rail with hundreds of interior rung contacts (`PairIndex` + interior split + HDT), and
/// - large non-added rings and long locked/wider chains reported without removal.
#[test]
fn bounded_cooperative_yields_across_small_islands_interior_rails_and_blocked_chains() {
    let w = 100_000i64;

    let assert_same_diff = |actual: &Value, expected: &Value| {
        assert_eq!(actual["changed"], expected["changed"]);
        assert_eq!(actual["dry_run"], expected["dry_run"]);
        assert_eq!(actual["removed_tracks"], expected["removed_tracks"]);
        assert_eq!(actual["removed_vias"], expected["removed_vias"]);
        assert_eq!(actual["removed_teardrops"], expected["removed_teardrops"]);
        assert_eq!(actual["kept_narrower"], expected["kept_narrower"]);
        assert_eq!(actual["kept_locked"], expected["kept_locked"]);
        assert_eq!(actual["kept_vias"], expected["kept_vias"]);
        assert_eq!(actual["split_tracks"].as_array().unwrap().len(), expected["split_tracks"].as_array().unwrap().len());
        assert_eq!(actual["added_tracks"].as_array().unwrap().len(), expected["added_tracks"].as_array().unwrap().len());
        assert_eq!(actual["added_vias"].as_array().unwrap().len(), expected["added_vias"].as_array().unwrap().len());
    };

    // 1) 400 small disjoint 2-track islands plus one tiny loop on the routed pads.
    let build_many_small_islands = || -> (Session, Uuid, Vec<Point>) {
        let mut s = tests::routed_fixture();
        let front = tests::copper_layers(&s)[0];
        let pads = accepted_pads(&s);
        let (a, b) = (pads[0], pads[1]);

        let mut project = s.project().unwrap().clone();
        let board_data = std::sync::Arc::make_mut(&mut project.board);
        let mut next_id = 1u128;
        let mut push_track = |start: Point, end: Point| {
            let id = Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_0000 | next_id);
            next_id += 1;
            board_data.tracks.push(Track { id, layer: front, width_nm: w, start, end, locked: false });
        };

        // Active 3-segment old route between pads `a` and `b`.
        push_track(a, at(a.x_nm, 6 * MM));
        push_track(at(a.x_nm, 6 * MM), at(b.x_nm, 6 * MM));
        push_track(at(b.x_nm, 6 * MM), b);

        // 400 disjoint 2-segment islands far from the routed pads.
        for i in 0..400i64 {
            let base_x = -80 * MM + (i % 40) * 3 * MM;
            let base_y = 30 * MM + (i / 40) * 3 * MM;
            push_track(at(base_x, base_y), at(base_x + MM, base_y));
            push_track(at(base_x + MM, base_y), at(base_x + MM, base_y + MM));
        }
        board_data.tracks.sort_by_key(|track| track.id);
        s.open_snapshot(std::sync::Arc::new(project));
        (s, front, detour(a, b, -4 * MM))
    };

    let (mut s_small_sync, f_small_sync, pts_small_sync) = build_many_small_islands();
    let expected_small = reroute(&mut s_small_sync, f_small_sync, w, &pts_small_sync, false);
    assert_eq!(expected_small["removed_tracks"].as_array().unwrap().len(), 3);

    let (s_small_step, f_small_step, pts_small_step) = build_many_small_islands();
    let small_params = json!({
        "board": board(&s_small_step),
        "layer": f_small_step,
        "width_nm": w,
        "points": pts_small_step,
        "remove_loops": true,
        "expected_revision": s_small_step.revision(),
    });
    let mut job = s_small_step.prepare_copper_edit(ADD_TRACKS, &small_params).unwrap();
    let mut small_steps = 0usize;
    while !job.step(1) {
        if job.progress().stage == "Removing redundant loops" {
            small_steps += 1;
        }
    }
    assert!(small_steps >= 25, "expected cooperative yields across 400 small islands, got {small_steps}");
    let actual_small = job.take_result().unwrap().unwrap().loop_removal().unwrap().report(board(&s_small_step), false);
    assert_same_diff(&actual_small, &expected_small);

    // 2) Single straight added rail touching 300 comb rungs in its interior.
    let (mut s_comb_sync, f_comb_sync, pts_comb_sync) = build_comb_board(300);
    let expected_comb = reroute(&mut s_comb_sync, f_comb_sync, w, &pts_comb_sync, false);
    assert_eq!(expected_comb["removed_tracks"].as_array().unwrap().len(), 600);

    let (s_comb_step, f_comb_step, pts_comb_step) = build_comb_board(300);
    let comb_params = json!({
        "board": board(&s_comb_step),
        "layer": f_comb_step,
        "width_nm": w,
        "points": pts_comb_step,
        "remove_loops": true,
        "expected_revision": s_comb_step.revision(),
    });
    let mut job = s_comb_step.prepare_copper_edit(ADD_TRACKS, &comb_params).unwrap();
    let mut comb_steps = 0usize;
    while !job.step(1) {
        if job.progress().stage == "Removing redundant loops" {
            comb_steps += 1;
        }
    }
    assert!(comb_steps >= 100, "expected cooperative yields across interior rail splitting and PairIndex, got {comb_steps}");
    let actual_comb = job.take_result().unwrap().unwrap().loop_removal().unwrap().report(board(&s_comb_step), false);
    assert_same_diff(&actual_comb, &expected_comb);

    // 3) Large non-added ring + long locked chain and long wider chain reported without removal.
    let build_blocked_chain = |locked: bool| -> (Session, Uuid, Vec<Point>) {
        let mut s = tests::routed_fixture();
        let front = tests::copper_layers(&s)[0];
        let pads = accepted_pads(&s);
        let (a, b) = (pads[0], pads[1]);
        let segs = 300usize;
        let dir = if b.x_nm >= a.x_nm { 1i64 } else { -1i64 };
        let chain_w = if locked { w } else { w * 2 };
        let chain_step = if locked { 200_000i64 } else { 300_000i64 };
        let start_pt = at(a.x_nm, -6 * MM);
        let end_pt = at(a.x_nm + dir * (segs as i64) * chain_step, -6 * MM);
        let arch_y = -10 * MM;

        let mut project = s.project().unwrap().clone();
        let board_data = std::sync::Arc::make_mut(&mut project.board);
        let mut next_id = 1u128;
        let mut push_track = |start: Point, end: Point, width_nm: i64, is_locked: bool| {
            let id = Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_0000 | next_id);
            next_id += 1;
            board_data.tracks.push(Track { id, layer: front, width_nm, start, end, locked: is_locked });
        };

        // Pre-existing 602-segment ring hanging above pad `a` (non-added biconnected block).
        let ring_y0 = 20 * MM;
        let ring_y1 = 22 * MM;
        let ring_dx = 200_000i64;
        let ring_x0 = a.x_nm;
        let ring_x1 = a.x_nm + dir * (segs as i64) * ring_dx;
        push_track(a, at(ring_x0, ring_y0), w, false);
        push_track(at(ring_x0, ring_y0), at(ring_x0, ring_y1), w, false);
        for i in 0..segs {
            let x0 = ring_x0 + dir * (i as i64) * ring_dx;
            let x1 = ring_x0 + dir * ((i + 1) as i64) * ring_dx;
            push_track(at(x0, ring_y0), at(x1, ring_y0), w, false);
            push_track(at(x0, ring_y1), at(x1, ring_y1), w, false);
        }
        push_track(at(ring_x1, ring_y0), at(ring_x1, ring_y1), w, false);

        // Long protected arch (302 segments) between `start_pt` and `end_pt`, attached to `a` and `b`.
        push_track(a, start_pt, w, false);
        push_track(start_pt, at(start_pt.x_nm, arch_y), chain_w, locked);
        for i in 0..segs {
            let x0 = start_pt.x_nm + dir * (i as i64) * chain_step;
            let x1 = start_pt.x_nm + dir * ((i + 1) as i64) * chain_step;
            push_track(at(x0, arch_y), at(x1, arch_y), chain_w, locked);
        }
        push_track(at(end_pt.x_nm, arch_y), end_pt, chain_w, locked);
        push_track(end_pt, at(end_pt.x_nm, -3 * MM), w, false);
        push_track(at(end_pt.x_nm, -3 * MM), at(b.x_nm, -3 * MM), w, false);
        push_track(at(b.x_nm, -3 * MM), b, w, false);

        board_data.tracks.sort_by_key(|track| track.id);
        s.open_snapshot(std::sync::Arc::new(project));
        (s, front, vec![start_pt, end_pt])
    };

    for locked in [true, false] {
        let (mut s_blk_sync, f_blk_sync, pts_blk_sync) = build_blocked_chain(locked);
        let expected_blk = reroute(&mut s_blk_sync, f_blk_sync, w, &pts_blk_sync, false);
        assert_eq!(expected_blk["changed"], false);
        if locked {
            assert_eq!(expected_blk["kept_locked"].as_array().unwrap().len(), 302);
            assert_eq!(expected_blk["kept_narrower"].as_array().unwrap().len(), 0);
        } else {
            assert_eq!(expected_blk["kept_locked"].as_array().unwrap().len(), 0);
            assert_eq!(expected_blk["kept_narrower"].as_array().unwrap().len(), 302);
        }

        let (s_blk_step, f_blk_step, pts_blk_step) = build_blocked_chain(locked);
        let blk_params = json!({
            "board": board(&s_blk_step),
            "layer": f_blk_step,
            "width_nm": w,
            "points": pts_blk_step,
            "remove_loops": true,
            "expected_revision": s_blk_step.revision(),
        });
        let mut job = s_blk_step.prepare_copper_edit(ADD_TRACKS, &blk_params).unwrap();
        let mut blk_steps = 0usize;
        while !job.step(1) {
            if job.progress().stage == "Removing redundant loops" {
                blk_steps += 1;
            }
        }
        assert!(blk_steps >= 60, "expected cooperative yields across non-added ring and blocked chain (locked={locked}), got {blk_steps}");
        let actual_blk = job.take_result().unwrap().unwrap().loop_removal().unwrap().report(board(&s_blk_step), false);
        assert_same_diff(&actual_blk, &expected_blk);
    }
}

/// Build a blank two-layer board session and return `(session, front_layer, back_layer)`.
fn blank_two_layer_board() -> (Session, Uuid, Uuid) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": s.revision()})).unwrap();
    let layers = tests::copper_layers(&s);
    (s, layers[0], layers[1])
}

/// Replacing the middle span of a single straight track (mid-segment A to mid-segment B)
/// physically splits the original segment, deletes only the middle span, preserves both outer
/// tails with fresh UUIDs, layer, width and local net in one undo step, and round-trips undo/redo.
#[test]
fn mid_segment_a_to_b_splits_single_straight_segment_with_undo_redo() {
    let (mut s, front, _) = blank_two_layer_board();
    let p_start = at(0, 0);
    let p_end = at(20 * MM, 0);
    let a = at(4 * MM, 0);
    let b = at(16 * MM, 0);
    let w = 300_000;
    add(&mut s, front, w, &[p_start, p_end]);
    let orig_id = all_tracks(&s)[0];

    // Attach a local net to the original track so fragment net preservation is also checked.
    let orig_local_net = {
        use crate::board::local_nets::{LocalNets, Row};
        let mut project = s.project().unwrap().clone();
        let board_data = std::sync::Arc::make_mut(&mut project.board);
        board_data.local_nets = std::sync::Arc::new(
            LocalNets::from_rows(vec![Row::Net { id: 1, name: "LOCAL_SPLIT_NET".into() }, Row::Copper { object: orig_id, net: 1 }], board_data)
                .unwrap(),
        );
        let net_id = board_data.local_nets.copper(orig_id).unwrap();
        s.open_snapshot(std::sync::Arc::new(project));
        net_id
    };

    let before_tracks = tests::view(&s).tracks().to_vec();
    let before_local_nets = s.project().unwrap().board.local_nets.clone();
    let before_rev = s.revision();

    let new_route = vec![a, at(4 * MM, 5 * MM), at(16 * MM, 5 * MM), b];
    let preview = reroute(&mut s, front, w, &new_route, true);
    assert_eq!(preview["changed"], true, "{preview}");
    assert_eq!(preview["dry_run"], true);
    assert_eq!(preview["removed_tracks"], json!([orig_id]));
    assert_eq!(preview["added_tracks"].as_array().unwrap().len(), 3);
    assert_eq!(preview["split_tracks"].as_array().unwrap().len(), 1);
    assert_eq!(preview["split_tracks"][0]["original"], json!(orig_id));
    assert_eq!(preview["split_tracks"][0]["kept_tracks"].as_array().unwrap().len(), 2);
    assert_eq!(s.revision(), before_rev);
    assert_eq!(tests::view(&s).tracks(), before_tracks.as_slice());

    let applied = reroute(&mut s, front, w, &new_route, false);
    assert_eq!(applied["changed"], true, "{applied}");
    assert_eq!(applied["dry_run"], false);
    assert_eq!(applied["removed_tracks"], json!([orig_id]));
    assert_eq!(applied["added_tracks"].as_array().unwrap().len(), 3);
    assert_eq!(applied["kept_narrower"], json!([]));
    assert_eq!(applied["kept_locked"], json!([]));
    assert_eq!(applied["kept_vias"], json!([]));
    assert_eq!(s.revision(), before_rev + 1);

    let split_entries = applied["split_tracks"].as_array().unwrap();
    assert_eq!(split_entries.len(), 1);
    assert_eq!(split_entries[0]["original"], json!(orig_id));
    let tail_ids: Vec<Uuid> = serde_json::from_value(split_entries[0]["kept_tracks"].clone()).unwrap();
    assert_eq!(tail_ids.len(), 2);
    assert!(!tail_ids.contains(&orig_id));
    let added_ids: BTreeSet<Uuid> = serde_json::from_value(applied["added_tracks"].clone()).unwrap();
    for tid in &tail_ids {
        assert!(!added_ids.contains(tid), "kept split tails must not be duplicated in added_tracks");
    }

    // Verify exact tail geometry, width, layer, lock state and preserved local net.
    let tracks = tests::view(&s).tracks();
    assert_eq!(tracks.len(), 5, "2 outer tails + 3 new route segments");
    assert!(!tracks.iter().any(|t| t.id == orig_id));
    let tail_tracks: Vec<&Track> = tracks.iter().filter(|t| tail_ids.contains(&t.id)).collect();
    assert_eq!(tail_tracks.len(), 2);
    for t in &tail_tracks {
        assert_eq!(t.layer, front);
        assert_eq!(t.width_nm, w);
        assert!(!t.locked);
        assert_eq!(s.project().unwrap().board.local_nets.copper(t.id), Some(orig_local_net), "tail must preserve local net");
    }
    let has_left_tail = tail_tracks.iter().any(|t| (t.start == p_start && t.end == a) || (t.start == a && t.end == p_start));
    let has_right_tail = tail_tracks.iter().any(|t| (t.start == b && t.end == p_end) || (t.start == p_end && t.end == b));
    assert!(has_left_tail && has_right_tail, "expected outer tails {p_start:?}->{a:?} and {b:?}->{p_end:?}, got {tail_tracks:?}");

    // Single undo step restores exact original unsplit track and local nets; redo restores split tails.
    let after_tracks = tracks.to_vec();
    let after_local_nets = s.project().unwrap().board.local_nets.clone();
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(tests::view(&s).tracks(), before_tracks.as_slice());
    assert_eq!(s.project().unwrap().board.local_nets, before_local_nets);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(tests::view(&s).tracks(), after_tracks.as_slice());
    assert_eq!(s.project().unwrap().board.local_nets, after_local_nets);
}

/// Starting a replacement mid-segment and ending at an existing endpoint or pad keeps only
/// the surviving outer tail and deletes the redundant span in one undo step.
#[test]
fn mid_segment_start_to_endpoint_and_pad_end_splits_cleanly() {
    // 1) Mid-segment start to track endpoint on a single straight segment.
    {
        let (mut s, front, _) = blank_two_layer_board();
        let (p0, a, p1) = (at(0, 0), at(6 * MM, 0), at(20 * MM, 0));
        add(&mut s, front, DEFAULT_WIDTH_NM, &[p0, p1]);
        let orig_id = all_tracks(&s)[0];
        let before_tracks = tests::view(&s).tracks().to_vec();
        let before_rev = s.revision();

        let report = reroute(&mut s, front, DEFAULT_WIDTH_NM, &[a, at(6 * MM, 4 * MM), at(20 * MM, 4 * MM), p1], false);
        assert_eq!(report["changed"], true, "{report}");
        assert_eq!(report["removed_tracks"], json!([orig_id]));
        assert_eq!(report["split_tracks"].as_array().unwrap().len(), 1);
        let kept_tails: Vec<Uuid> = serde_json::from_value(report["split_tracks"][0]["kept_tracks"].clone()).unwrap();
        assert_eq!(kept_tails.len(), 1);
        let tail = tests::view(&s).tracks().iter().find(|t| t.id == kept_tails[0]).unwrap();
        assert!((tail.start == p0 && tail.end == a) || (tail.start == a && tail.end == p0));
        assert_eq!(s.revision(), before_rev + 1);

        let after_tracks = tests::view(&s).tracks().to_vec();
        s.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(tests::view(&s).tracks(), before_tracks.as_slice());
        s.apply("edit.redo", &Value::Null).unwrap();
        assert_eq!(tests::view(&s).tracks(), after_tracks.as_slice());
    }

    // 2) Mid-segment start to pad endpoint on routed_fixture().
    {
        let mut s = tests::routed_fixture();
        let front = tests::copper_layers(&s)[0];
        let pads = accepted_pads(&s);
        let (a, b) = (pads[0], pads[1]);
        let y = 6 * MM;
        let (c1, c2) = (at(a.x_nm, y), at(b.x_nm, y));
        add(&mut s, front, DEFAULT_WIDTH_NM, &[a, c1, c2, b]);
        let groups_before = pad_groups(&s);
        let mid = at((a.x_nm + b.x_nm) / 2, y);
        let horiz_id = tests::view(&s).tracks().iter().find(|t| (t.start == c1 && t.end == c2) || (t.start == c2 && t.end == c1)).unwrap().id;
        let right_leg_id = tests::view(&s).tracks().iter().find(|t| (t.start == c2 && t.end == b) || (t.start == b && t.end == c2)).unwrap().id;
        let before_tracks = tests::view(&s).tracks().to_vec();
        let before_rev = s.revision();

        let report = reroute(&mut s, front, DEFAULT_WIDTH_NM, &[mid, at(mid.x_nm, 10 * MM), at(b.x_nm, 10 * MM), b], false);
        assert_eq!(report["changed"], true, "{report}");
        let removed: BTreeSet<Uuid> = serde_json::from_value(report["removed_tracks"].clone()).unwrap();
        assert_eq!(removed, BTreeSet::from([horiz_id, right_leg_id]));
        let splits = report["split_tracks"].as_array().unwrap();
        assert_eq!(splits.len(), 1);
        assert_eq!(splits[0]["original"], json!(horiz_id));
        let kept_tails: Vec<Uuid> = serde_json::from_value(splits[0]["kept_tracks"].clone()).unwrap();
        assert_eq!(kept_tails.len(), 1);
        let tail = tests::view(&s).tracks().iter().find(|t| t.id == kept_tails[0]).unwrap();
        assert!((tail.start == c1 && tail.end == mid) || (tail.start == mid && tail.end == c1));
        assert_eq!(pad_groups(&s), groups_before);
        assert_eq!(s.revision(), before_rev + 1);

        let after_tracks = tests::view(&s).tracks().to_vec();
        s.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(tests::view(&s).tracks(), before_tracks.as_slice());
        s.apply("edit.redo", &Value::Null).unwrap();
        assert_eq!(tests::view(&s).tracks(), after_tracks.as_slice());
    }
}

/// Multi-segment old detour with mid-segment start and mid-segment end splits both outer
/// segments, deletes the interior segment whole, and round-trips undo/redo in one step.
#[test]
fn mid_segment_multi_segment_detour_splits_outer_segments_and_deletes_middle() {
    let (mut s, front, _) = blank_two_layer_board();
    let (p0, p1, p2, p3) = (at(0, 0), at(0, 10 * MM), at(20 * MM, 10 * MM), at(20 * MM, 0));
    add(&mut s, front, DEFAULT_WIDTH_NM, &[p0, p1, p2, p3]);
    let tracks = tests::view(&s).tracks();
    let left_id = tracks.iter().find(|t| (t.start == p0 && t.end == p1) || (t.start == p1 && t.end == p0)).unwrap().id;
    let top_id = tracks.iter().find(|t| (t.start == p1 && t.end == p2) || (t.start == p2 && t.end == p1)).unwrap().id;
    let right_id = tracks.iter().find(|t| (t.start == p2 && t.end == p3) || (t.start == p3 && t.end == p2)).unwrap().id;
    let before_tracks = tracks.to_vec();
    let before_rev = s.revision();

    let (cut_l, cut_r) = (at(0, 4 * MM), at(20 * MM, 4 * MM));
    let report = reroute(&mut s, front, DEFAULT_WIDTH_NM, &[cut_l, cut_r], false);
    assert_eq!(report["changed"], true, "{report}");
    let removed: BTreeSet<Uuid> = serde_json::from_value(report["removed_tracks"].clone()).unwrap();
    assert_eq!(removed, BTreeSet::from([left_id, top_id, right_id]));

    let splits = report["split_tracks"].as_array().unwrap();
    assert_eq!(splits.len(), 2, "only the two outer segments are split; top middle segment is deleted whole");
    let split_originals: BTreeSet<Uuid> = splits.iter().map(|entry| serde_json::from_value(entry["original"].clone()).unwrap()).collect();
    assert_eq!(split_originals, BTreeSet::from([left_id, right_id]));
    for entry in splits {
        assert_eq!(entry["kept_tracks"].as_array().unwrap().len(), 1);
    }

    let now = tests::view(&s).tracks();
    assert_eq!(now.len(), 3, "left tail + right tail + 1 new bridge track");
    assert!(now.iter().any(|t| (t.start == p0 && t.end == cut_l) || (t.start == cut_l && t.end == p0)));
    assert!(now.iter().any(|t| (t.start == p3 && t.end == cut_r) || (t.start == cut_r && t.end == p3)));
    assert_eq!(s.revision(), before_rev + 1);

    let after_tracks = now.to_vec();
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(tests::view(&s).tracks(), before_tracks.as_slice());
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(tests::view(&s).tracks(), after_tracks.as_slice());
}

/// Mid-segment splits never orphan a T-branch or pad along the old span, and leave a
/// pre-existing ring completely untouched.
#[test]
fn mid_segment_split_preserves_t_branch_pad_and_preexisting_ring() {
    // 1) T-branch branching off the interior of a straight segment between mid-segment A and B.
    {
        let (mut s, front, _) = blank_two_layer_board();
        let (p0, p1) = (at(0, 0), at(20 * MM, 0));
        let branch_pt = at(12 * MM, 0);
        let branch_tip = at(12 * MM, -6 * MM);
        add(&mut s, front, DEFAULT_WIDTH_NM, &[p0, p1]);
        let main_id = all_tracks(&s)[0];
        add(&mut s, front, DEFAULT_WIDTH_NM, &[branch_pt, branch_tip]);
        let branch_id = *all_tracks(&s).iter().find(|&&id| id != main_id).unwrap();

        let (a, b) = (at(4 * MM, 0), at(16 * MM, 0));
        let report = reroute(&mut s, front, DEFAULT_WIDTH_NM, &[a, at(4 * MM, 5 * MM), at(16 * MM, 5 * MM), b], false);
        assert_eq!(report["changed"], true, "{report}");
        assert!(tests::view(&s).tracks().iter().any(|t| t.id == branch_id), "T-branch track must remain");
        // Sub-span (4,0)->(12,0) (8 mm) is longer than (12,0)->(16,0) (4 mm), so (4,0)->(12,0) is
        // removed and surviving tails (0,0)->(4,0) and (12,0)->(20,0) keep the T-branch connected.
        let now = tests::view(&s).tracks();
        assert!(now.iter().any(|t| (t.start == p0 && t.end == a) || (t.start == a && t.end == p0)));
        assert!(now.iter().any(|t| (t.start == branch_pt && t.end == p1) || (t.start == p1 && t.end == branch_pt)));
    }

    // 2) Pad sitting along a straight vertical segment between mid-segment A and mid-segment B.
    {
        let mut s = tests::routed_fixture();
        let front = tests::copper_layers(&s)[0];
        let pads = accepted_pads(&s);
        let (p_left, p_mid, p_right) = (pads[0], pads[1], pads[2]);
        // Single straight vertical track passing through p_mid, connected to p_left and p_right above/below the pad row.
        let span_bot = at(p_mid.x_nm, p_mid.y_nm - 8 * MM);
        let span_top = at(p_mid.x_nm, p_mid.y_nm + 8 * MM);
        add(&mut s, front, DEFAULT_WIDTH_NM, &[span_bot, span_top]);
        add(&mut s, front, DEFAULT_WIDTH_NM, &[p_left, at(p_left.x_nm, span_top.y_nm), span_top]);
        add(&mut s, front, DEFAULT_WIDTH_NM, &[p_right, at(p_right.x_nm, span_bot.y_nm), span_bot]);
        let groups_before = pad_groups(&s);

        // New route spans mid-segment A (6 mm below p_mid) to mid-segment B (4 mm above p_mid) around the left of all pads.
        let a = at(p_mid.x_nm, p_mid.y_nm - 6 * MM);
        let b = at(p_mid.x_nm, p_mid.y_nm + 4 * MM);
        let x_clear = p_left.x_nm - 5 * MM;
        let report = reroute(&mut s, front, DEFAULT_WIDTH_NM, &[a, at(x_clear, a.y_nm), at(x_clear, b.y_nm), b], false);
        assert_eq!(report["changed"], true, "{report}");
        assert_eq!(pad_groups(&s), groups_before, "pad on interior of split segment must never be orphaned");
    }

    // 3) Pre-existing ring where the top edge is a single straight segment: mid-segment A->B leaves it intact.
    {
        let (mut s, front, _) = blank_two_layer_board();
        let (p0, p1) = (at(0, 0), at(20 * MM, 0));
        add(&mut s, front, DEFAULT_WIDTH_NM, &[p0, p1]);
        add(&mut s, front, DEFAULT_WIDTH_NM, &[p0, at(0, -6 * MM), at(20 * MM, -6 * MM), p1]);
        let old_ids = all_tracks(&s);

        let (a, b) = (at(4 * MM, 0), at(16 * MM, 0));
        let report = reroute(&mut s, front, DEFAULT_WIDTH_NM, &[a, at(4 * MM, 5 * MM), at(16 * MM, 5 * MM), b], false);
        assert_eq!(report["changed"], false, "pre-existing ring must not be split or removed: {report}");
        assert_eq!(report["removed_tracks"], json!([]));
        assert_eq!(report["split_tracks"], json!([]));
        assert_eq!(report["kept_locked"], json!([]));
        assert_eq!(report["kept_narrower"], json!([]));
        assert_eq!(report["kept_vias"], json!([]));
        let current = all_tracks(&s);
        assert!(old_ids.iter().all(|id| current.contains(id)));
    }
}

/// Optional `remove_vias`: when `false`, old loops requiring internal old via deletion are kept
/// and reported in `kept_vias`; when `true` or omitted, they are removed. A pinned via still
/// allows redundant track removal when `remove_vias: false`.
#[test]
fn remove_vias_false_preserves_via_loop_and_reports_kept_vias() {
    let build_via_loop = || {
        let mut s = tests::routed_fixture();
        let layers = tests::copper_layers(&s);
        let (front, back) = (layers[0], layers[1]);
        let pads = accepted_pads(&s);
        let (a, b) = (pads[0], pads[1]);
        // Old path switches Front -> Back -> Front with two internal vias at vertices 1 and 2.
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
        let old_vias = all_vias(&s);
        assert_eq!(old_vias.len(), 2);
        let old_tracks = all_tracks(&s);
        (s, front, a, b, old_tracks, old_vias)
    };

    // 1) `remove_vias: false` keeps the old loop and reports the internal vias in `kept_vias`.
    {
        let (mut s, front, a, b, old_tracks, old_vias) = build_via_loop();
        let before_rev = s.revision();
        let params = json!({
            "board": board(&s),
            "layer": front,
            "width_nm": DEFAULT_WIDTH_NM,
            "points": detour(a, b, -6 * MM),
            "remove_loops": true,
            "remove_vias": false,
            "expected_revision": before_rev,
        });
        let report = s.execute(ADD_TRACKS, &params).unwrap()["loop_removal"].clone();
        assert_eq!(report["changed"], false, "{report}");
        assert_eq!(report["removed_tracks"], json!([]));
        assert_eq!(report["removed_vias"], json!([]));
        assert_eq!(report["kept_vias"], json!(old_vias));
        assert_eq!(report["kept_locked"], json!([]));
        assert_eq!(report["kept_narrower"], json!([]));
        let current = all_tracks(&s);
        assert!(old_tracks.iter().all(|id| current.contains(id)));
        assert_eq!(all_vias(&s), old_vias);
    }

    // 2) `remove_vias: true` removes both the old tracks and the internal vias cleanly.
    {
        let (mut s, front, a, b, old_tracks, old_vias) = build_via_loop();
        let params = json!({
            "board": board(&s),
            "layer": front,
            "width_nm": DEFAULT_WIDTH_NM,
            "points": detour(a, b, -6 * MM),
            "remove_loops": true,
            "remove_vias": true,
            "expected_revision": s.revision(),
        });
        let report = s.execute(ADD_TRACKS, &params).unwrap()["loop_removal"].clone();
        assert_eq!(report["changed"], true, "{report}");
        let removed: Vec<Uuid> = serde_json::from_value(report["removed_tracks"].clone()).unwrap();
        assert_eq!(removed, old_tracks);
        assert_eq!(report["removed_vias"], json!(old_vias));
        assert_eq!(report["kept_vias"], json!([]));
        assert!(all_vias(&s).is_empty());
    }

    // 3) Pinned old via (touched by the new route): `remove_vias: false` still removes the
    // redundant old track detour while keeping the pinned via.
    {
        let (mut s, front, _) = blank_two_layer_board();
        let (p0, p1) = (at(0, 0), at(10 * MM, 0));
        s.apply(ADD_VIA, &json!({"board":board(&s),"at":p0,"expected_revision":s.revision()})).unwrap();
        let via_id = all_vias(&s)[0];
        add(&mut s, front, DEFAULT_WIDTH_NM, &[p0, at(0, 5 * MM), at(10 * MM, 5 * MM), p1]);
        let old_tracks = all_tracks(&s);

        let params = json!({
            "board": board(&s),
            "layer": front,
            "width_nm": DEFAULT_WIDTH_NM,
            "points": [p0, p1],
            "remove_loops": true,
            "remove_vias": false,
            "expected_revision": s.revision(),
        });
        let report = s.execute(ADD_TRACKS, &params).unwrap()["loop_removal"].clone();
        assert_eq!(report["changed"], true, "{report}");
        let removed: Vec<Uuid> = serde_json::from_value(report["removed_tracks"].clone()).unwrap();
        assert_eq!(removed, old_tracks);
        assert_eq!(report["removed_vias"], json!([]));
        assert_eq!(report["kept_vias"], json!([]));
        assert!(all_vias(&s).contains(&via_id));
    }
}

/// Wider (`kept_narrower`) and locked (`kept_locked`) straight segments are NOT split by
/// mid-segment replacements and are reported accurately.
#[test]
fn mid_segment_split_respects_kept_narrower_and_kept_locked() {
    // 1) Wider old straight segment with narrower mid-segment detour -> kept unsplit in `kept_narrower`.
    {
        let (mut s, front, _) = blank_two_layer_board();
        let (p0, p1) = (at(0, 0), at(20 * MM, 0));
        add(&mut s, front, 500_000, &[p0, p1]);
        let wide_id = all_tracks(&s)[0];
        let (a, b) = (at(4 * MM, 0), at(16 * MM, 0));
        let report = reroute(&mut s, front, 250_000, &[a, at(4 * MM, 5 * MM), at(16 * MM, 5 * MM), b], false);
        assert_eq!(report["changed"], false, "{report}");
        assert_eq!(report["removed_tracks"], json!([]));
        assert_eq!(report["split_tracks"], json!([]));
        assert_eq!(report["kept_narrower"], json!([wide_id]));
        assert_eq!(report["kept_locked"], json!([]));
        let orig = tests::view(&s).tracks().iter().find(|t| t.id == wide_id).unwrap();
        assert_eq!((orig.start, orig.end), (p0, p1));
    }

    // 2) Locked old straight segment with mid-segment detour -> kept unsplit in `kept_locked`.
    {
        let (mut s, front, _) = blank_two_layer_board();
        let (p0, p1) = (at(0, 0), at(20 * MM, 0));
        add(&mut s, front, DEFAULT_WIDTH_NM, &[p0, p1]);
        let locked_id = all_tracks(&s)[0];
        s.apply(SET_COPPER_LOCKED, &json!({"board":board(&s),"tracks":[locked_id],"locked":true,"expected_revision":s.revision()})).unwrap();
        let (a, b) = (at(4 * MM, 0), at(16 * MM, 0));
        let report = reroute(&mut s, front, DEFAULT_WIDTH_NM, &[a, at(4 * MM, 5 * MM), at(16 * MM, 5 * MM), b], false);
        assert_eq!(report["changed"], false, "{report}");
        assert_eq!(report["removed_tracks"], json!([]));
        assert_eq!(report["split_tracks"], json!([]));
        assert_eq!(report["kept_locked"], json!([locked_id]));
        assert_eq!(report["kept_narrower"], json!([]));
        let orig = tests::view(&s).tracks().iter().find(|t| t.id == locked_id).unwrap();
        assert_eq!((orig.start, orig.end), (p0, p1));
    }
}

/// Stepping `CopperEditJob` at `budget = 1` across >64 mid-segment splits (with board-local net
/// assignments on every split track) yields cooperatively through split planning, UUID sorting,
/// sorted track merging and `LocalNets::with_track_fragments_async`, cancels cleanly without
/// mutating state, matches synchronous execution, and keeps `board.tracks` and `board.local_nets`
/// strictly sorted.
#[test]
fn bounded_cooperative_yields_for_mid_segment_splits() {
    use crate::board::local_nets::{LocalNets, Row};
    let split_count = 80usize;
    let w = 100_000i64;
    let build_split_ladder = || -> (Session, Uuid, Vec<Point>) {
        let (mut s, front, _) = blank_two_layer_board();
        let mut project = s.project().unwrap().clone();
        let board_data = std::sync::Arc::make_mut(&mut project.board);
        let mut next_id = 1u128;
        let mut mk_track = |start: Point, end: Point| -> Track {
            let id = Uuid::from_u128(next_id);
            next_id += 1;
            Track { id, layer: front, start, end, width_nm: w, locked: false }
        };
        // Build 80 horizontal segments stacked at y = 0, 2mm, 4mm, ... joined on the right into
        // one connected ladder; a single vertical route down x = 4mm..16mm splits all 80 segments
        // mid-segment (from x = 4mm to x = 16mm) by bridging each segment via a stepped detour.
        let mut new_points = Vec::with_capacity(split_count * 2);
        for i in 0..split_count {
            let y = (i as i64) * 2 * MM;
            board_data.tracks.push(mk_track(at(0, y), at(20 * MM, y)));
            if i + 1 < split_count {
                board_data.tracks.push(mk_track(at(20 * MM, y), at(20 * MM, y + 2 * MM)));
            }
        }
        // Single polyline running up x = 4mm across all rows, across the top, and down x = 16mm
        // splits every single horizontal row at x = 4mm and x = 16mm, creating 80 mid-segment splits
        // (160 surviving outer tail tracks > WORK_CHUNK = 64).
        for i in 0..split_count {
            new_points.push(at(4 * MM, (i as i64) * 2 * MM));
        }
        for i in (0..split_count).rev() {
            new_points.push(at(16 * MM, (i as i64) * 2 * MM));
        }
        board_data.tracks.sort_by_key(|t| t.id);
        let mut rows = vec![Row::Net { id: 1, name: "SIG_LADDER".into() }];
        for track in &board_data.tracks {
            rows.push(Row::Copper { object: track.id, net: 1 });
        }
        board_data.local_nets = std::sync::Arc::new(LocalNets::from_rows(rows, board_data).unwrap());
        s.open_snapshot(std::sync::Arc::new(project));
        (s, front, new_points)
    };

    let (mut s_sync, front_sync, pts_sync) = build_split_ladder();
    let expected = reroute(&mut s_sync, front_sync, w, &pts_sync, false);
    assert_eq!(expected["changed"], true, "{expected}");
    let split_len = expected["split_tracks"].as_array().unwrap().len();
    assert!(split_len >= split_count - 1, "expected at least {} mid-segment splits, got {split_len}", split_count - 1);
    let tracks_sync = tests::view(&s_sync).tracks();
    assert!(tracks_sync.windows(2).all(|pair| pair[0].id < pair[1].id), "board.tracks must stay strictly sorted by UUID");
    let sync_nets = &s_sync.project().unwrap().board.local_nets;
    assert!(sync_nets.rows().windows(2).all(|pair| pair[0] < pair[1]), "local_nets.rows must stay strictly sorted");
    for entry in expected["split_tracks"].as_array().unwrap() {
        for kept in entry["kept_tracks"].as_array().unwrap() {
            let kept_id: Uuid = serde_json::from_value(kept.clone()).unwrap();
            assert!(sync_nets.copper(kept_id).is_some(), "tail fragment {kept_id} must inherit local net");
        }
    }

    let (s_step, front_step, pts_step) = build_split_ladder();
    let before_snapshot = s_step.snapshot().unwrap();
    let params = json!({
        "board": board(&s_step),
        "layer": front_step,
        "width_nm": w,
        "points": pts_step,
        "remove_loops": true,
        "expected_revision": s_step.revision(),
    });

    // Mid-flight cancellation must leave session untouched.
    {
        let mut cancel_job = s_step.prepare_copper_edit(ADD_TRACKS, &params).unwrap();
        let mut saw_loop_stage = false;
        while !cancel_job.step(1) {
            if cancel_job.progress().stage == "Removing redundant loops" {
                saw_loop_stage = true;
                break;
            }
        }
        assert!(saw_loop_stage, "expected to pause inside loop-removal stage");
        drop(cancel_job);
        assert!(std::sync::Arc::ptr_eq(&before_snapshot, &s_step.snapshot().unwrap()));
    }

    // Drain completely at budget = 1 and verify cooperative yields + parity + sorted tracks & local_nets.
    let mut job = s_step.prepare_copper_edit(ADD_TRACKS, &params).unwrap();
    let mut loop_steps = 0usize;
    while !job.step(1) {
        if job.progress().stage == "Removing redundant loops" {
            loop_steps += 1;
        }
    }
    assert!(loop_steps >= 20, "expected >=20 cooperative loop-removal yields across {split_count} splits, got {loop_steps}");
    let prepared = job.take_result().unwrap().unwrap();
    let actual = prepared.loop_removal().unwrap().report(board(&s_step), false);
    assert_eq!(actual["changed"], expected["changed"]);
    assert_eq!(actual["removed_tracks"], expected["removed_tracks"]);
    assert_eq!(actual["added_tracks"].as_array().unwrap().len(), expected["added_tracks"].as_array().unwrap().len());
    let mut s_commit = s_step;
    s_commit.commit_copper_edit(prepared).unwrap();
    let tracks_step = tests::view(&s_commit).tracks();
    assert_eq!(tracks_step.len(), tracks_sync.len());
    assert!(tracks_step.windows(2).all(|pair| pair[0].id < pair[1].id), "committed tracks must stay strictly sorted");
    // Each run allocates fresh tail IDs. Compare their geometry under the stable
    // original IDs, keeping duplicate spans and ignoring direction and UUID order.
    let split_geometry = |report: &Value, tracks: &[Track]| {
        let mut splits = BTreeMap::new();
        for entry in report["split_tracks"].as_array().unwrap() {
            let original: Uuid = serde_json::from_value(entry["original"].clone()).unwrap();
            let mut spans = Vec::new();
            for kept in entry["kept_tracks"].as_array().unwrap() {
                let id: Uuid = serde_json::from_value(kept.clone()).unwrap();
                let tail = &tracks[tracks.binary_search_by_key(&id, |track| track.id).expect("missing committed tail")];
                let mut ends = [pt_key(tail.start), pt_key(tail.end)];
                ends.sort_unstable();
                spans.push(ends);
            }
            assert!(!spans.is_empty());
            spans.sort_unstable();
            assert!(splits.insert(original, spans).is_none(), "duplicate split for {original}");
        }
        splits
    };
    assert_eq!(split_geometry(&actual, tracks_step), split_geometry(&expected, tracks_sync));
    let step_nets = &s_commit.project().unwrap().board.local_nets;
    assert!(step_nets.rows().windows(2).all(|pair| pair[0] < pair[1]), "committed local_nets.rows must stay strictly sorted");
    assert_eq!(step_nets.rows().len(), sync_nets.rows().len());
    for entry in actual["split_tracks"].as_array().unwrap() {
        for kept in entry["kept_tracks"].as_array().unwrap() {
            let kept_id: Uuid = serde_json::from_value(kept.clone()).unwrap();
            assert!(step_nets.copper(kept_id).is_some(), "stepped tail fragment {kept_id} must inherit local net");
        }
    }
}

/// Standalone `pcb.remove_loops` removes redundant old loops (including internal vias) after
/// post-placement routing while preserving `keep_tracks` and `keep_vias`, supports dry-run and
/// no-op without mutating revision or undo, and commits in one undo/redo step.
#[test]
fn standalone_remove_loops_post_placement_and_undo() {
    let mut s = tests::routed_fixture();
    let layers = tests::copper_layers(&s);
    let (front, back) = (layers[0], layers[1]);
    let pads = accepted_pads(&s);
    let (a, b) = (pads[0], pads[1]);

    // 1) Old route switches Front -> Back -> Front with two internal vias.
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
    assert_eq!(old_vias.len(), 2);

    // 2) Place new route WITH its own layer change (Front -> Back -> Front) and WITHOUT `remove_loops`.
    s.apply(
        ADD_TRACKS,
        &json!({
            "board": board(&s),
            "layer": front,
            "width_nm": DEFAULT_WIDTH_NM,
            "points": detour(a, b, -6 * MM),
            "layer_changes": [{"at": 1, "layer": back}, {"at": 2, "layer": front}],
            "via_diameter_nm": DEFAULT_VIA_DIAMETER_NM,
            "via_drill_nm": DEFAULT_VIA_DRILL_NM,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    let keep_tracks: Vec<Uuid> = all_tracks(&s).into_iter().filter(|id| !old_tracks.contains(id)).collect();
    let keep_vias: Vec<Uuid> = all_vias(&s).into_iter().filter(|id| !old_vias.contains(id)).collect();
    assert_eq!(keep_tracks.len(), 3);
    assert_eq!(keep_vias.len(), 2);

    let before_rev = s.revision();
    let before_snap = s.snapshot().unwrap();
    let before_tracks = all_tracks(&s);
    let before_vias = all_vias(&s);

    // 3) Dry run reports full diff without changing revision, board or undo.
    let dry_res = s
        .execute(
            REMOVE_LOOPS,
            &json!({
                "board": board(&s),
                "keep_tracks": keep_tracks,
                "keep_vias": keep_vias,
                "dry_run": true,
                "expected_revision": before_rev,
            }),
        )
        .unwrap();
    assert_eq!(dry_res["revision"], json!(before_rev));
    let dry_report = &dry_res["loop_removal"];
    assert_eq!(dry_report["changed"], true);
    assert_eq!(dry_report["dry_run"], true);
    assert_eq!(dry_report["added_tracks"], json!(keep_tracks));
    assert_eq!(dry_report["added_vias"], json!(keep_vias));
    assert_eq!(dry_report["removed_tracks"], json!(old_tracks));
    assert_eq!(dry_report["removed_vias"], json!(old_vias));
    assert!(std::sync::Arc::ptr_eq(&before_snap, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), before_rev);

    // 4) Apply removes old loop + old vias in ONE undo step, keeping `keep_tracks` and `keep_vias`.
    let applied = s
        .execute(
            REMOVE_LOOPS,
            &json!({
                "board": board(&s),
                "keep_tracks": keep_tracks,
                "keep_vias": keep_vias,
                "expected_revision": before_rev,
            }),
        )
        .unwrap();
    assert_eq!(applied["revision"], json!(before_rev + 1));
    assert_eq!(applied["loop_removal"]["changed"], true);
    assert_eq!(applied["loop_removal"]["dry_run"], false);
    assert_eq!(applied["loop_removal"]["removed_tracks"], json!(old_tracks));
    assert_eq!(applied["loop_removal"]["removed_vias"], json!(old_vias));
    assert_eq!(all_tracks(&s), keep_tracks);
    assert_eq!(all_vias(&s), keep_vias);

    // 5) Re-running `pcb.remove_loops` when no loop remains is a clean no-op (no revision bump, no undo entry).
    let after_rev = s.revision();
    let after_snap = s.snapshot().unwrap();
    let noop = s
        .execute(
            REMOVE_LOOPS,
            &json!({
                "board": board(&s),
                "keep_tracks": keep_tracks,
                "keep_vias": keep_vias,
                "expected_revision": after_rev,
            }),
        )
        .unwrap();
    assert_eq!(noop["revision"], json!(after_rev));
    assert_eq!(noop["loop_removal"]["changed"], false);
    assert_eq!(noop["loop_removal"]["removed_tracks"], json!([]));
    assert_eq!(noop["loop_removal"]["removed_vias"], json!([]));
    assert!(std::sync::Arc::ptr_eq(&after_snap, &s.snapshot().unwrap()));

    // 6) One undo step restores the exact pre-cleanup state; one redo reapplies it.
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(all_tracks(&s), before_tracks);
    assert_eq!(all_vias(&s), before_vias);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(all_tracks(&s), keep_tracks);
    assert_eq!(all_vias(&s), keep_vias);
}

/// Standalone `pcb.remove_loops` physically splits straight old segments at interior contact
/// points, keeps both outer tails (preserving layer, width and local net), and undoes in one step.
#[test]
fn standalone_remove_loops_mid_segment_split_and_local_nets() {
    use crate::board::local_nets::{LocalNets, Row};
    let (mut s, front, _) = blank_two_layer_board();
    let (p0, p1) = (at(0, 0), at(20 * MM, 0));
    add(&mut s, front, 300_000, &[p0, p1]);
    let orig_id = all_tracks(&s)[0];

    // Attach a board-local net to the original straight segment.
    let mut project = s.project().unwrap().clone();
    let board_data = std::sync::Arc::make_mut(&mut project.board);
    board_data.local_nets = std::sync::Arc::new(
        LocalNets::from_rows(vec![Row::Net { id: 1, name: "LOCAL_A".into() }, Row::Copper { object: orig_id, net: 1 }], board_data).unwrap(),
    );
    s.open_snapshot(std::sync::Arc::new(project));

    // Place a replacement detour from (4mm, 0) to (16mm, 0) WITHOUT `remove_loops`.
    let (a, b) = (at(4 * MM, 0), at(16 * MM, 0));
    add(&mut s, front, 300_000, &[a, at(4 * MM, 5 * MM), at(16 * MM, 5 * MM), b]);
    let keep_tracks: Vec<Uuid> = all_tracks(&s).into_iter().filter(|id| *id != orig_id).collect();
    assert_eq!(keep_tracks.len(), 3);
    let before_tracks = all_tracks(&s);
    let before_rev = s.revision();

    let res = s
        .execute(
            REMOVE_LOOPS,
            &json!({
                "board": board(&s),
                "keep_tracks": keep_tracks,
                "expected_revision": before_rev,
            }),
        )
        .unwrap();
    assert_eq!(res["revision"], json!(before_rev + 1));
    let report = &res["loop_removal"];
    assert_eq!(report["changed"], true, "{report}");
    assert_eq!(report["removed_tracks"], json!([orig_id]));
    assert_eq!(report["added_tracks"], json!(keep_tracks));
    let splits = report["split_tracks"].as_array().unwrap();
    assert_eq!(splits.len(), 1);
    assert_eq!(splits[0]["original"], json!(orig_id));
    let kept_tails: Vec<Uuid> = serde_json::from_value(splits[0]["kept_tracks"].clone()).unwrap();
    assert_eq!(kept_tails.len(), 2);

    // Verify outer tails keep layer, width and local net, and middle span is gone.
    let mut tail_spans: Vec<((i64, i64), (i64, i64))> = kept_tails
        .iter()
        .map(|id| {
            let track = tests::view(&s).tracks().iter().find(|t| t.id == *id).unwrap();
            assert_eq!(track.layer, front);
            assert_eq!(track.width_nm, 300_000);
            assert!(s.project().unwrap().board.local_nets.copper(*id).is_some(), "tail {id} must inherit local net");
            let s_pt = (track.start.x_nm, track.start.y_nm);
            let e_pt = (track.end.x_nm, track.end.y_nm);
            if s_pt <= e_pt { (s_pt, e_pt) } else { (e_pt, s_pt) }
        })
        .collect();
    tail_spans.sort();
    assert_eq!(tail_spans, vec![((p0.x_nm, p0.y_nm), (a.x_nm, a.y_nm)), ((b.x_nm, b.y_nm), (p1.x_nm, p1.y_nm))]);
    assert!(s.project().unwrap().board.local_nets.copper(orig_id).is_none(), "deleted original must be pruned from local_nets");

    // Undo restores the unsplit segment in one step.
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(all_tracks(&s), before_tracks);
    assert!(s.project().unwrap().board.local_nets.copper(orig_id).is_some());
}

/// Standalone `pcb.remove_loops` preserves wider old paths (`kept_narrower`), locked copper and
/// explicit-net/test-point vias (`kept_locked`), via-containing chains when `remove_vias: false`
/// (`kept_vias`), T-branches, and accepts empty or omitted `keep_vias`.
#[test]
fn standalone_remove_loops_respects_protections_and_remove_vias() {
    // 1) Wider old path -> `kept_narrower`, no mutation.
    {
        let (mut s, front, _) = blank_two_layer_board();
        add(&mut s, front, 500_000, &[at(0, 0), at(20 * MM, 0)]);
        let wide_id = all_tracks(&s)[0];
        add(&mut s, front, 250_000, &[at(4 * MM, 0), at(4 * MM, 5 * MM), at(16 * MM, 5 * MM), at(16 * MM, 0)]);
        let keep_tracks: Vec<Uuid> = all_tracks(&s).into_iter().filter(|id| *id != wide_id).collect();
        let rev = s.revision();
        let res =
            s.execute(REMOVE_LOOPS, &json!({"board": board(&s), "keep_tracks": keep_tracks, "keep_vias": [], "expected_revision": rev})).unwrap();
        assert_eq!(res["revision"], json!(rev));
        assert_eq!(res["loop_removal"]["changed"], false);
        assert_eq!(res["loop_removal"]["kept_narrower"], json!([wide_id]));
        assert_eq!(res["loop_removal"]["removed_tracks"], json!([]));
    }

    // 2) Locked old track -> `kept_locked`, no mutation.
    {
        let (mut s, front, _) = blank_two_layer_board();
        add(&mut s, front, DEFAULT_WIDTH_NM, &[at(0, 0), at(20 * MM, 0)]);
        let locked_id = all_tracks(&s)[0];
        s.apply(SET_COPPER_LOCKED, &json!({"board": board(&s), "tracks": [locked_id], "locked": true, "expected_revision": s.revision()})).unwrap();
        add(&mut s, front, DEFAULT_WIDTH_NM, &[at(4 * MM, 0), at(4 * MM, 5 * MM), at(16 * MM, 5 * MM), at(16 * MM, 0)]);
        let keep_tracks: Vec<Uuid> = all_tracks(&s).into_iter().filter(|id| *id != locked_id).collect();
        let rev = s.revision();
        let res = s.execute(REMOVE_LOOPS, &json!({"board": board(&s), "keep_tracks": keep_tracks, "expected_revision": rev})).unwrap();
        assert_eq!(res["revision"], json!(rev));
        assert_eq!(res["loop_removal"]["changed"], false);
        assert_eq!(res["loop_removal"]["kept_locked"], json!([locked_id]));
    }

    // 3) `remove_vias: false` keeps via-containing old chain and reports `kept_vias`;
    //    `remove_vias: true` removes it.
    {
        let mut s = tests::routed_fixture();
        let layers = tests::copper_layers(&s);
        let (front, back) = (layers[0], layers[1]);
        let pads = accepted_pads(&s);
        let (a, b) = (pads[0], pads[1]);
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
        add(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, -6 * MM));
        let keep_tracks: Vec<Uuid> = all_tracks(&s).into_iter().filter(|id| !old_tracks.contains(id)).collect();
        let rev = s.revision();

        let kept = s
            .execute(REMOVE_LOOPS, &json!({"board": board(&s), "keep_tracks": keep_tracks, "remove_vias": false, "expected_revision": rev}))
            .unwrap();
        assert_eq!(kept["revision"], json!(rev));
        assert_eq!(kept["loop_removal"]["changed"], false);
        assert_eq!(kept["loop_removal"]["kept_vias"], json!(old_vias));
        assert_eq!(kept["loop_removal"]["removed_vias"], json!([]));

        let removed =
            s.execute(REMOVE_LOOPS, &json!({"board": board(&s), "keep_tracks": keep_tracks, "remove_vias": true, "expected_revision": rev})).unwrap();
        assert_eq!(removed["revision"], json!(rev + 1));
        assert_eq!(removed["loop_removal"]["changed"], true);
        assert_eq!(removed["loop_removal"]["removed_tracks"], json!(old_tracks));
        assert_eq!(removed["loop_removal"]["removed_vias"], json!(old_vias));
        assert_eq!(removed["loop_removal"]["kept_vias"], json!([]));
    }
}

/// Standalone `pcb.remove_loops` refuses stale revision, missing/empty/duplicate/invalid/unknown
/// IDs, wrong-kind IDs, non-boolean flags, unknown parameters and read-only scope without mutating
/// the board.
#[test]
fn standalone_remove_loops_refuses_invalid_inputs_and_stale_revision() {
    let (mut s, front, _) = blank_two_layer_board();
    add(&mut s, front, DEFAULT_WIDTH_NM, &[at(0, 0), at(10 * MM, 0)]);
    s.apply(ADD_VIA, &json!({"board": board(&s), "at": at(0, 0), "expected_revision": s.revision()})).unwrap();
    let track_id = all_tracks(&s)[0];
    let via_id = all_vias(&s)[0];
    let unknown_id = Uuid::from_u128(0xdead_beef_cafe_1234);
    let rev = s.revision();
    let before = s.snapshot().unwrap();

    // Stale revision.
    assert!(matches!(
        s.execute(REMOVE_LOOPS, &json!({"board": board(&s), "keep_tracks": [track_id], "expected_revision": rev - 1})),
        Err(CommandError::StaleRevision { .. })
    ));
    // Missing or empty `keep_tracks`.
    assert!(matches!(s.execute(REMOVE_LOOPS, &json!({"board": board(&s), "expected_revision": rev})), Err(CommandError::InvalidParams(_))));
    assert!(matches!(
        s.execute(REMOVE_LOOPS, &json!({"board": board(&s), "keep_tracks": [], "expected_revision": rev})),
        Err(CommandError::InvalidParams(_))
    ));
    // Unknown track ID, via ID passed as track, duplicate track ID, nil UUID, malformed string.
    assert!(matches!(
        s.execute(REMOVE_LOOPS, &json!({"board": board(&s), "keep_tracks": [unknown_id], "expected_revision": rev})),
        Err(CommandError::InvalidParams(_))
    ));
    assert!(matches!(
        s.execute(REMOVE_LOOPS, &json!({"board": board(&s), "keep_tracks": [via_id], "expected_revision": rev})),
        Err(CommandError::InvalidParams(_))
    ));
    assert!(matches!(
        s.execute(REMOVE_LOOPS, &json!({"board": board(&s), "keep_tracks": [track_id, track_id], "expected_revision": rev})),
        Err(CommandError::InvalidParams(_))
    ));
    assert!(matches!(
        s.execute(REMOVE_LOOPS, &json!({"board": board(&s), "keep_tracks": [Uuid::nil()], "expected_revision": rev})),
        Err(CommandError::InvalidParams(_))
    ));
    assert!(matches!(
        s.execute(REMOVE_LOOPS, &json!({"board": board(&s), "keep_tracks": ["not-a-uuid"], "expected_revision": rev})),
        Err(CommandError::InvalidParams(_))
    ));
    // Invalid `keep_vias`: unknown via, track ID passed as via, duplicate via, non-array.
    assert!(matches!(
        s.execute(REMOVE_LOOPS, &json!({"board": board(&s), "keep_tracks": [track_id], "keep_vias": [unknown_id], "expected_revision": rev})),
        Err(CommandError::InvalidParams(_))
    ));
    assert!(matches!(
        s.execute(REMOVE_LOOPS, &json!({"board": board(&s), "keep_tracks": [track_id], "keep_vias": [track_id], "expected_revision": rev})),
        Err(CommandError::InvalidParams(_))
    ));
    assert!(matches!(
        s.execute(REMOVE_LOOPS, &json!({"board": board(&s), "keep_tracks": [track_id], "keep_vias": [via_id, via_id], "expected_revision": rev})),
        Err(CommandError::InvalidParams(_))
    ));
    assert!(matches!(
        s.execute(REMOVE_LOOPS, &json!({"board": board(&s), "keep_tracks": [track_id], "keep_vias": "bad", "expected_revision": rev})),
        Err(CommandError::InvalidParams(_))
    ));
    // Non-boolean flags & unknown parameter.
    assert!(matches!(
        s.execute(REMOVE_LOOPS, &json!({"board": board(&s), "keep_tracks": [track_id], "remove_vias": "false", "expected_revision": rev})),
        Err(CommandError::InvalidParams(_))
    ));
    assert!(matches!(
        s.execute(REMOVE_LOOPS, &json!({"board": board(&s), "keep_tracks": [track_id], "dry_run": 1, "expected_revision": rev})),
        Err(CommandError::InvalidParams(_))
    ));
    assert!(matches!(
        s.execute(REMOVE_LOOPS, &json!({"board": board(&s), "keep_tracks": [track_id], "unknown_key": true, "expected_revision": rev})),
        Err(CommandError::InvalidParams(_))
    ));
    assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), rev);

    // Read-only scope refuses `pcb.remove_loops` even with `dry_run: true`.
    let mut ro = Session::with_scope(crate::SessionScope::ReadOnly);
    ro.open_snapshot(before.clone());
    assert!(matches!(
        ro.execute(REMOVE_LOOPS, &json!({"board": board(&s), "keep_tracks": [track_id], "dry_run": true, "expected_revision": ro.revision()})),
        Err(CommandError::OutOfScope { .. })
    ));
}

/// Stepping standalone `pcb.remove_loops` at `budget = 1` with >64 `keep_tracks` and >64
/// mid-segment splits with local nets yields cooperatively across Phase 0 setup AND loop removal,
/// cancels cleanly without mutating state, and matches synchronous execution.
#[test]
fn bounded_cooperative_yields_for_standalone_remove_loops() {
    use crate::board::local_nets::{LocalNets, Row};
    let split_count = 80usize;
    let w = 100_000i64;
    let build_post_placement_ladder = || -> (Session, Vec<Uuid>) {
        let (mut s, front, _) = blank_two_layer_board();
        let mut project = s.project().unwrap().clone();
        let board_data = std::sync::Arc::make_mut(&mut project.board);
        let mut next_id = 1u128;
        let mut mk_track = |start: Point, end: Point| -> Track {
            let id = Uuid::from_u128(next_id);
            next_id += 1;
            Track { id, layer: front, start, end, width_nm: w, locked: false }
        };
        let mut old_ids = Vec::new();
        for i in 0..split_count {
            let y = (i as i64) * 2 * MM;
            let row = mk_track(at(0, y), at(20 * MM, y));
            old_ids.push(row.id);
            board_data.tracks.push(row);
            if i + 1 < split_count {
                let tie = mk_track(at(20 * MM, y), at(20 * MM, y + 2 * MM));
                old_ids.push(tie.id);
                board_data.tracks.push(tie);
            }
        }
        // Pre-place the replacement polyline directly on the board (159 segments > WORK_CHUNK = 64).
        let mut new_points = Vec::with_capacity(split_count * 2);
        for i in 0..split_count {
            new_points.push(at(4 * MM, (i as i64) * 2 * MM));
        }
        for i in (0..split_count).rev() {
            new_points.push(at(16 * MM, (i as i64) * 2 * MM));
        }
        let mut keep_tracks = Vec::with_capacity(new_points.len() - 1);
        for seg in new_points.windows(2) {
            let track = mk_track(seg[0], seg[1]);
            keep_tracks.push(track.id);
            board_data.tracks.push(track);
        }
        board_data.tracks.sort_by_key(|t| t.id);
        let mut rows = vec![Row::Net { id: 1, name: "SIG_POST".into() }];
        for id in &old_ids {
            rows.push(Row::Copper { object: *id, net: 1 });
        }
        board_data.local_nets = std::sync::Arc::new(LocalNets::from_rows(rows, board_data).unwrap());
        s.open_snapshot(std::sync::Arc::new(project));
        (s, keep_tracks)
    };

    let (mut s_sync, keep_sync) = build_post_placement_ladder();
    assert!(keep_sync.len() > loops::WORK_CHUNK);
    let sync_params = json!({"board": board(&s_sync), "keep_tracks": keep_sync, "expected_revision": s_sync.revision()});
    let expected = s_sync.execute(REMOVE_LOOPS, &sync_params).unwrap()["loop_removal"].clone();
    assert_eq!(expected["changed"], true, "{expected}");
    let split_len = expected["split_tracks"].as_array().unwrap().len();
    assert!(split_len >= split_count - 1);

    let (s_step, keep_step) = build_post_placement_ladder();
    let before_snapshot = s_step.snapshot().unwrap();
    let params = json!({"board": board(&s_step), "keep_tracks": keep_step, "expected_revision": s_step.revision()});

    // Mid-flight cancellation during Phase 0 validation leaves session untouched.
    {
        let mut cancel_job = s_step.prepare_copper_edit(REMOVE_LOOPS, &params).unwrap();
        assert!(!cancel_job.step(1), "expected Phase 0 to yield across >64 keep_tracks");
        assert_eq!(cancel_job.progress().stage, "Preparing loop removal");
        drop(cancel_job);
        assert!(std::sync::Arc::ptr_eq(&before_snapshot, &s_step.snapshot().unwrap()));
    }

    // Drain completely at budget = 1 and verify cooperative yields in both Phase 0 and loop removal.
    let mut job = s_step.prepare_copper_edit(REMOVE_LOOPS, &params).unwrap();
    let mut setup_steps = 0usize;
    let mut loop_steps = 0usize;
    while !job.step(1) {
        match job.progress().stage {
            "Preparing loop removal" => setup_steps += 1,
            "Removing redundant loops" => loop_steps += 1,
            _ => {}
        }
    }
    assert_eq!(setup_steps, keep_step.len() - 1, "expected cooperative Phase 0 setup yields, got {setup_steps}");
    assert!(loop_steps >= 20, "expected >=20 cooperative loop-removal yields, got {loop_steps}");
    let prepared = job.take_result().unwrap().unwrap();
    let actual = prepared.loop_removal().unwrap().report(board(&s_step), false);
    assert_eq!(actual["changed"], expected["changed"]);
    assert_eq!(actual["removed_tracks"], expected["removed_tracks"]);
    assert_eq!(actual["split_tracks"].as_array().unwrap().len(), split_len);
    let mut s_commit = s_step;
    s_commit.commit_copper_edit(prepared).unwrap();
    let tracks_step = tests::view(&s_commit).tracks();
    assert_eq!(tracks_step.len(), tests::view(&s_sync).tracks().len());
    assert!(tracks_step.windows(2).all(|pair| pair[0].id < pair[1].id));
    let nets_step = &s_commit.project().unwrap().board.local_nets;
    assert!(nets_step.rows().windows(2).all(|pair| pair[0] < pair[1]));
    assert_eq!(nets_step.rows().len(), s_sync.project().unwrap().board.local_nets.rows().len());
}

/// Regression: an added via at A that closes an open front/back chain joined by an existing
/// via at B must not merge pre-route layers when computing old-bridge flags (so the redundant
/// old front/back path and via at B are removed), while an existing via at A still protects a
/// pre-existing front/back ring.
#[test]
fn added_via_closing_front_and_back_chain_removes_old_path_while_old_via_protects_ring() {
    let build_open_chain = |with_old_via_at_a: bool| {
        let mut s = tests::routed_fixture();
        let layers = tests::copper_layers(&s);
        let (front, back) = (layers[0], layers[1]);
        let pads = accepted_pads(&s);
        let lead_start = pads[0];
        let pt_a = at(lead_start.x_nm, lead_start.y_nm + 6 * MM);
        let pt_b = at(lead_start.x_nm + 8 * MM, lead_start.y_nm + 6 * MM);

        // Old front track A->B, old via at B, old back track B->A: open at A unless an old via sits there.
        s.apply(
            ADD_TRACKS,
            &json!({
                "board": board(&s),
                "layer": front,
                "width_nm": DEFAULT_WIDTH_NM,
                "points": [pt_a, pt_b, pt_a],
                "layer_changes": [{"at": 1, "layer": back}],
                "via_diameter_nm": DEFAULT_VIA_DIAMETER_NM,
                "via_drill_nm": DEFAULT_VIA_DRILL_NM,
                "expected_revision": s.revision(),
            }),
        )
        .unwrap();
        if with_old_via_at_a {
            // Place an existing via touching both old tracks near A (offset slightly so the new
            // route's via at A is not rejected as a duplicate via at the same center).
            let old_a = at(pt_a.x_nm + 200_000, pt_a.y_nm);
            s.apply(
                ADD_VIA,
                &json!({
                    "board": board(&s),
                    "at": old_a,
                    "via_diameter_nm": DEFAULT_VIA_DIAMETER_NM,
                    "via_drill_nm": DEFAULT_VIA_DRILL_NM,
                    "expected_revision": s.revision(),
                }),
            )
            .unwrap();
        }
        (s, front, back, lead_start, pt_a)
    };

    // Case 1: open at A before the route -> front lead ending at A with a new via at A closes
    // the loop and removes both old tracks and the old via at B.
    let (mut s_open, front, back, lead_start, pt_a) = build_open_chain(false);
    let old_tracks = all_tracks(&s_open);
    let old_vias = all_vias(&s_open);
    assert_eq!(old_tracks.len(), 2);
    assert_eq!(old_vias.len(), 1);
    let reply = s_open
        .execute(
            ADD_TRACKS,
            &json!({
                "board": board(&s_open),
                "layer": front,
                "width_nm": DEFAULT_WIDTH_NM,
                "points": [lead_start, pt_a],
                "layer_changes": [{"at": 1, "layer": back}],
                "via_diameter_nm": DEFAULT_VIA_DIAMETER_NM,
                "via_drill_nm": DEFAULT_VIA_DRILL_NM,
                "remove_loops": true,
                "expected_revision": s_open.revision(),
            }),
        )
        .unwrap();
    let report = &reply["loop_removal"];
    assert_eq!(report["changed"], true, "open front/back old chain must be removed when closed by an added via");
    assert_eq!(report["removed_tracks"], json!(old_tracks));
    assert_eq!(report["removed_vias"], json!(old_vias));
    assert_eq!(all_tracks(&s_open).len(), 1);
    assert_eq!(all_vias(&s_open).len(), 1);

    // Case 2: existing old via already joins the front and back tracks near A -> pre-existing
    // ring must be preserved.
    let (mut s_ring, front, back, lead_start, pt_a) = build_open_chain(true);
    let ring_tracks = all_tracks(&s_ring);
    let ring_vias = all_vias(&s_ring);
    assert_eq!(ring_tracks.len(), 2);
    assert_eq!(ring_vias.len(), 2);
    let ring_reply = s_ring
        .execute(
            ADD_TRACKS,
            &json!({
                "board": board(&s_ring),
                "layer": front,
                "width_nm": DEFAULT_WIDTH_NM,
                "points": [lead_start, pt_a],
                "layer_changes": [{"at": 1, "layer": back}],
                "via_diameter_nm": DEFAULT_VIA_DIAMETER_NM,
                "via_drill_nm": DEFAULT_VIA_DRILL_NM,
                "remove_loops": true,
                "expected_revision": s_ring.revision(),
            }),
        )
        .unwrap();
    let ring_report = &ring_reply["loop_removal"];
    assert_eq!(ring_report["changed"], false, "pre-existing ring joined by an old via at A must be kept");
    assert_eq!(ring_report["removed_tracks"], json!([]));
    assert_eq!(ring_report["removed_vias"], json!([]));
    assert!(ring_tracks.iter().all(|id| all_tracks(&s_ring).contains(id)));
    assert!(ring_vias.iter().all(|id| all_vias(&s_ring).contains(id)));
}

/// Regression: loop removal must never delete old copper that is the sole physical bridge
/// connecting pads — both when a new route only touches old track tips without touching the
/// pads themselves, and when two pads touch one deleted track's end cap.
#[test]
fn loop_removal_keeps_old_chain_when_deletion_would_disconnect_pads() {
    // Subcase A: new route touches old track tips at both ends without touching pad A or pad B.
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let lands_vec = super::lands(tests::view(&s));
    let land_a = lands_vec.iter().find(|l| l.center == pads[0]).unwrap();
    let land_b = lands_vec.iter().find(|l| l.center == pads[1]).unwrap();
    let bounds_a = land_a.contour().bounds();
    let bounds_b = land_b.contour().bounds();
    let top_a = bounds_a[3].round() as i64;
    let top_b = bounds_b[3].round() as i64;
    let ax = land_a.center.x_nm;
    let bx = land_b.center.x_nm;

    let width = 600_000i64; // radius = 300_000 nm
    let old_start = at(ax, top_a + 250_000); // touches pad A above its top edge (overlap 50 um)
    let old_end = at(bx, top_b + 250_000); // touches pad B above its top edge (overlap 50 um)
    let new_start = at(ax - 450_000, top_a + 550_000); // touches old_start cap (dist 541 um < 600 um), misses pad A (+250 um above)
    let new_end = at(bx + 450_000, top_b + 550_000); // touches old_end cap (dist 541 um < 600 um), misses pad B (+250 um above)

    add(&mut s, front, width, &[old_start, at(ax, top_a + 6 * MM), at(bx, top_b + 6 * MM), old_end]);
    let old_tracks = all_tracks(&s);
    let before_groups = pad_groups(&s);
    assert!(before_groups.iter().any(|g| g.contains(&land_a.key) && g.contains(&land_b.key)));

    let tip_route = [
        new_start,
        at(ax - 4 * MM, top_a + 550_000),
        at(ax - 4 * MM, top_a + 10 * MM),
        at(bx + 4 * MM, top_b + 10 * MM),
        at(bx + 4 * MM, top_b + 550_000),
        new_end,
    ];
    let kept_report = reroute(&mut s, front, width, &tip_route, false);
    assert_eq!(kept_report["changed"], false, "old chain bridging pads must be kept when new route misses pads");
    assert_eq!(kept_report["removed_tracks"], json!([]));
    assert!(old_tracks.iter().all(|id| all_tracks(&s).contains(id)));
    assert_eq!(pad_groups(&s), before_groups, "pads must stay connected after tip-only reroute");

    // Control: undo the tip-only reroute and route directly between pad A and pad B -> old chain IS removed.
    s.apply("edit.undo", &json!({})).unwrap();
    let removed_report = reroute(&mut s, front, width, &detour(land_a.center, land_b.center, land_a.center.y_nm - 5 * MM), false);
    assert_eq!(removed_report["changed"], true, "direct pad-to-pad reroute must still remove the redundant old chain");
    assert_eq!(removed_report["removed_tracks"], json!(old_tracks));
    assert_eq!(pad_groups(&s), before_groups);

    // Subcase B: two non-touching pads both touch one old track's wide end cap, while the new
    // route touches only one of those pads (and the other pad across the board).
    let mut s_cap = super::super::ratsnest::tests::fixture();
    let cap_symbols: Vec<_> = s_cap.project().unwrap().symbols.iter().map(|symbol| symbol.id()).collect();
    s_cap
        .apply(
            crate::CONNECT_PINS,
            &json!({
                "from": {"symbol": cap_symbols[0], "terminal": "1"},
                "to": {"symbol": cap_symbols[0], "terminal": "2"},
                "expected_revision": s_cap.revision(),
            }),
        )
        .unwrap();
    s_cap
        .apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":s_cap.revision()}))
        .unwrap();
    s_cap.apply(super::super::update::INITIALIZE_BASELINE, &json!({"expected_revision":s_cap.revision()})).unwrap();
    let front_cap = tests::copper_layers(&s_cap)[0];
    let cap_lands = super::lands(tests::view(&s_cap));
    let mut r1_pads: Vec<Point> = tests::view(&s_cap)
        .footprints()
        .find(|fp| fp.pads.iter().filter(|p| p.net.as_deref() == Some("ACCEPTED")).count() == 2)
        .unwrap()
        .pads
        .into_iter()
        .map(|p| p.center)
        .collect();
    r1_pads.sort_by_key(|p| p.x_nm);
    let cap_land_1 = cap_lands.iter().find(|l| l.center == r1_pads[0]).unwrap();
    let cap_land_2 = cap_lands.iter().find(|l| l.center == r1_pads[1]).unwrap();
    let x1_max = cap_land_1.contour().bounds()[2].round() as i64;
    let x2_min = cap_land_2.contour().bounds()[0].round() as i64;
    let pad_gap = x2_min - x1_max;
    assert!(pad_gap > 100_000, "expected two non-touching pads on the same footprint, gap={pad_gap}");
    let p_other = accepted_pads(&s_cap).into_iter().find(|p| *p != r1_pads[0] && *p != r1_pads[1]).unwrap();

    let cap_y = r1_pads[0].y_nm;
    let cap_width = pad_gap + 200_000; // radius = pad_gap/2 + 100 um -> overlaps both pad 1 and pad 2
    let cap_r = cap_width / 2;
    let cap_center = at((x1_max + x2_min) / 2, cap_y);
    add(&mut s_cap, front_cap, cap_width, &[cap_center, at(cap_center.x_nm, cap_y + 8 * MM), at(p_other.x_nm, cap_y + 8 * MM), p_other]);
    let cap_old_tracks = all_tracks(&s_cap);
    let cap_before_groups = pad_groups(&s_cap);
    assert!(cap_before_groups.iter().any(|g| g.len() >= 3), "both footprint pads and remote pad must start connected via the old end cap");

    // New route starts with its cap touching pad 1 and the old track's start cap, without reaching pad 2.
    let new_start_x = x1_max - cap_r + 50_000;
    assert!(new_start_x + cap_r < x2_min, "new route start cap must not touch pad 2");
    let new_start = at(new_start_x, cap_y);
    let cap_report =
        reroute(&mut s_cap, front_cap, cap_width, &[new_start, at(new_start.x_nm, cap_y - 8 * MM), at(p_other.x_nm, cap_y - 8 * MM), p_other], false);
    assert_eq!(cap_report["changed"], false, "old track bridging two pads through its end cap must not be deleted");
    assert_eq!(cap_report["removed_tracks"], json!([]));
    assert!(cap_old_tracks.iter().all(|id| all_tracks(&s_cap).contains(id)));
    assert_eq!(pad_groups(&s_cap), cap_before_groups, "all three pads must stay connected");
}

/// Regression: an unlocked via whose explicit net assignment lives only in `board.local_nets`
/// (with `Via.net_assignment == None`, as produced by the board-only KiCad importer) must be
/// protected and reported in `kept_locked`, while an unassigned unlocked via remains removable.
#[test]
fn board_local_net_assignment_protects_via_during_loop_removal() {
    use crate::board::local_nets::{LocalNets, Row};

    let build_with_local_net = |assign_local: bool| {
        let mut s = tests::routed_fixture();
        let layers = tests::copper_layers(&s);
        let (front, back) = (layers[0], layers[1]);
        let pads = accepted_pads(&s);
        // Free copper away from schematic pads so board.local_nets is the sole net authority
        // (matching a board-only KiCad import where Via.net_assignment is None).
        let a = at(pads[0].x_nm, pads[0].y_nm + 14 * MM);
        let b = at(pads[1].x_nm, pads[1].y_nm + 14 * MM);
        let v1_at = at(a.x_nm, a.y_nm + 6 * MM);
        let v2_at = at(b.x_nm, b.y_nm + 6 * MM);
        s.apply(
            ADD_TRACKS,
            &json!({
                "board": board(&s),
                "layer": front,
                "width_nm": DEFAULT_WIDTH_NM,
                "points": [a, v1_at, v2_at, b],
                "layer_changes": [{"at": 1, "layer": back}, {"at": 2, "layer": front}],
                "via_diameter_nm": DEFAULT_VIA_DIAMETER_NM,
                "via_drill_nm": DEFAULT_VIA_DRILL_NM,
                "expected_revision": s.revision(),
            }),
        )
        .unwrap();
        let old_vias = all_vias(&s);
        assert_eq!(old_vias.len(), 2);
        assert!(tests::view(&s).vias().iter().all(|v| !v.locked && v.net_assignment.is_none() && v.test_points.is_empty()));

        if assign_local {
            let mut project = s.project().unwrap().clone();
            let board_data = std::sync::Arc::make_mut(&mut project.board);
            board_data.local_nets = std::sync::Arc::new(
                LocalNets::from_rows(vec![Row::Net { id: 1, name: "LOCAL_VIA_NET".into() }, Row::Copper { object: old_vias[0], net: 1 }], board_data)
                    .unwrap(),
            );
            s.open_snapshot(std::sync::Arc::new(project));
        }
        (s, front, a, b, old_vias)
    };

    // Protected when assigned in board.local_nets (even though Via.net_assignment is None).
    let (mut s_local, front, a, b, old_vias) = build_with_local_net(true);
    let kept = reroute(&mut s_local, front, DEFAULT_WIDTH_NM, &detour(a, b, a.y_nm - 4 * MM), false);
    assert_eq!(kept["changed"], false, "via with board.local_nets assignment must protect its old chain");
    assert_eq!(kept["removed_tracks"], json!([]));
    assert_eq!(kept["removed_vias"], json!([]));
    assert_eq!(kept["kept_locked"], json!([old_vias[0]]));
    assert_eq!(all_vias(&s_local), old_vias);
    assert!(s_local.project().unwrap().board.local_nets.copper(old_vias[0]).is_some(), "authored local_nets row must survive");

    // Control: without either assignment, both vias and the old chain are removed.
    let (mut s_plain, front, a, b, old_vias) = build_with_local_net(false);
    let removed = reroute(&mut s_plain, front, DEFAULT_WIDTH_NM, &detour(a, b, a.y_nm - 4 * MM), false);
    assert_eq!(removed["changed"], true);
    assert_eq!(removed["removed_vias"], json!(old_vias));
    assert_eq!(removed["kept_locked"], json!([]));
    assert!(all_vias(&s_plain).is_empty());
}

/// Regression: dense contact clusters exceeding the loop-removal contact-pair or interior-contact
/// expansion bounds are refused with `CapExceeded` without mutating the board.
#[test]
fn dense_contact_cluster_refuses_loop_removal_without_mutating_board() {
    let assert_cap_refused = |mut s: Session, front: Uuid, pts: Vec<Point>| {
        let rev = s.revision();
        let before_tracks = all_tracks(&s);
        let before_undo = s.undo.len();
        for dry_run in [true, false] {
            let err = s
                .execute(
                    ADD_TRACKS,
                    &json!({
                        "board": board(&s),
                        "layer": front,
                        "width_nm": DEFAULT_WIDTH_NM,
                        "points": pts,
                        "remove_loops": true,
                        "dry_run": dry_run,
                        "expected_revision": rev,
                    }),
                )
                .unwrap_err();
            assert_eq!(err.code(), crate::error_codes::ErrorCode::CapExceeded, "expected CapExceeded (dry_run={dry_run}), got {err}");
            assert_eq!(s.revision(), rev);
            assert_eq!(all_tracks(&s), before_tracks);
            assert_eq!(s.undo.len(), before_undo);
        }
    };

    // Case 1: 260 x 260 crossing grid (520 tracks -> 67,600 crossings -> 135,200 interior contacts
    // > MAX_INTERIOR_CONTACTS = 65,536).
    {
        let mut s = tests::routed_fixture();
        let front = tests::copper_layers(&s)[0];
        let pads = accepted_pads(&s);
        let (a, b) = (pads[0], pads[1]);
        let mut project = s.project().unwrap().clone();
        let board_data = std::sync::Arc::make_mut(&mut project.board);
        let mut next_id = 1u128;
        let mut push = |start: Point, end: Point| {
            let id = Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_0000 | next_id);
            next_id += 1;
            board_data.tracks.push(Track { id, layer: front, width_nm: 100_000, start, end, locked: false });
        };
        let n = 260i64;
        let pitch = 200_000i64;
        let base_x = a.x_nm;
        let base_y = a.y_nm + 4 * MM;
        let max_x = base_x + (n - 1) * pitch;
        let max_y = base_y + (n - 1) * pitch;
        // Connect grid corner to pad a so the new route shares the island.
        push(a, at(base_x, base_y));
        for i in 0..n {
            let y = base_y + i * pitch;
            push(at(base_x, y), at(max_x, y));
            let x = base_x + i * pitch;
            push(at(x, base_y), at(x, max_y));
        }
        board_data.tracks.sort_by_key(|t| t.id);
        s.open_snapshot(std::sync::Arc::new(project));
        assert_cap_refused(s, front, detour(a, b, -4 * MM));
    }

    // Case 2: dense hub with 730 spokes sharing one endpoint (730*729/2 = 266,085 contact pairs
    // > MAX_CONTACT_PAIRS = 262,144, with zero interior contacts).
    {
        let mut s = tests::routed_fixture();
        let front = tests::copper_layers(&s)[0];
        let pads = accepted_pads(&s);
        let (a, b) = (pads[0], pads[1]);
        let mut project = s.project().unwrap().clone();
        let board_data = std::sync::Arc::make_mut(&mut project.board);
        let mut next_id = 1u128;
        let mut push = |start: Point, end: Point| {
            let id = Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_0000 | next_id);
            next_id += 1;
            board_data.tracks.push(Track { id, layer: front, width_nm: 100_000, start, end, locked: false });
        };
        let hub = at(a.x_nm, a.y_nm + 6 * MM);
        push(a, hub);
        for i in 0..730i64 {
            let tip = at(hub.x_nm + (i - 365) * 100_000, hub.y_nm + 4 * MM);
            push(hub, tip);
        }
        board_data.tracks.sort_by_key(|t| t.id);
        s.open_snapshot(std::sync::Arc::new(project));
        assert_cap_refused(s, front, detour(a, b, -4 * MM));
    }
}

/// Regression: when loop removal deletes an old track/via that carries an authored teardrop,
/// both dry-run and applied replies report the removed teardrop ID in `removed_teardrops`,
/// the applied edit removes the teardrop, and one undo restores tracks, vias, and teardrops.
#[test]
fn loop_removal_reports_removed_teardrops_identically_for_dry_run_and_apply() {
    use crate::board::{
        setup::LayerPurpose,
        teardrop::{EDIT_TEARDROPS, Length, Parameters, Record},
    };

    let mut s = tests::routed_fixture();
    let layers = tests::copper_layers(&s);
    let (front, back) = (layers[0], layers[1]);
    let target_board = board(&s);
    let pads = accepted_pads(&s);
    let (a, b) = (pads[0], pads[1]);
    let min_x = a.x_nm.min(b.x_nm) - 25 * MM;
    let max_x = a.x_nm.max(b.x_nm) + 25 * MM;
    let min_y = a.y_nm.min(b.y_nm) - 25 * MM;
    let max_y = a.y_nm.max(b.y_nm) + 25 * MM;
    let outline = tests::view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let corners = [at(min_x, min_y), at(max_x, min_y), at(max_x, max_y), at(min_x, max_y)];
    s.apply(crate::ADD_DRAWING, &json!({"board":target_board,"layer":outline,"points":corners,"closed":true,"expected_revision":s.revision()}))
        .unwrap();

    let w = 100_000i64;
    let v1_at = at(a.x_nm, a.y_nm + 8 * MM);
    let v2_at = at(b.x_nm, b.y_nm + 8 * MM);
    s.apply(
        ADD_TRACKS,
        &json!({
            "board": target_board,
            "layer": front,
            "width_nm": w,
            "points": [a, v1_at, v2_at, b],
            "layer_changes": [{"at": 1, "layer": back}, {"at": 2, "layer": front}],
            "via_diameter_nm": 500_000,
            "via_drill_nm": 300_000,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    let old_tracks = all_tracks(&s);
    let old_vias = all_vias(&s);
    let via_v1 = tests::view(&s).vias().iter().find(|v| v.at == v1_at).unwrap().id;
    let track_at_v1 = tests::view(&s).tracks().iter().find(|t| t.layer == back && (t.start == v1_at || t.end == v1_at)).unwrap().id;

    let td_id = Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_7ea4);
    let record = Record {
        id: td_id,
        via: via_v1,
        track: track_at_v1,
        parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None },
    };
    let td_reply =
        s.execute(EDIT_TEARDROPS, &json!({"board":target_board,"edits":{"add":[record],"remove":[]},"expected_revision":s.revision()})).unwrap();
    assert_eq!(tests::view(&s).teardrops(), &[record], "teardrop edit reply: {td_reply}");

    let rev_before = s.revision();
    let preview = reroute(&mut s, front, w, &detour(a, b, a.y_nm - 4 * MM), true);
    assert_eq!(s.revision(), rev_before);
    assert_eq!(preview["dry_run"], true);
    assert_eq!(preview["changed"], true);
    assert_eq!(preview["removed_tracks"], json!(old_tracks));
    assert_eq!(preview["removed_vias"], json!(old_vias));
    assert_eq!(preview["removed_teardrops"], json!([td_id]));
    assert_eq!(tests::view(&s).teardrops(), &[record], "dry run must not remove teardrops");

    let applied = reroute(&mut s, front, w, &detour(a, b, a.y_nm - 4 * MM), false);
    assert_eq!(s.revision(), rev_before + 1);
    assert_eq!(applied["dry_run"], false);
    assert_eq!(applied["changed"], true);
    assert_eq!(applied["removed_tracks"], json!(old_tracks));
    assert_eq!(applied["removed_vias"], json!(old_vias));
    assert_eq!(applied["removed_teardrops"], json!([td_id]));
    assert!(tests::view(&s).teardrops().is_empty(), "applied edit must drop teardrops attached to removed copper");

    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(all_tracks(&s), old_tracks);
    assert_eq!(all_vias(&s), old_vias);
    assert_eq!(tests::view(&s).teardrops(), &[record], "undo must restore removed teardrops alongside tracks and vias");
}

/// Regression: command discovery metadata for `pcb.add_tracks` documents that previewing loop
/// removals requires both `dry_run` and `remove_loops` to be true, and no longer asks callers to
/// omit `replacements` / `via_moves` (displacements are accepted alongside either flag).
#[test]
fn command_discovery_describes_dry_run_preview_and_displacement_compatibility() {
    let add_tracks_cmd = crate::command(ADD_TRACKS).unwrap();
    let dry_run_param = add_tracks_cmd.params.iter().find(|p| p.name == "dry_run").unwrap();
    let remove_loops_param = add_tracks_cmd.params.iter().find(|p| p.name == "remove_loops").unwrap();
    assert!(
        dry_run_param.summary.contains("remove_loops") && dry_run_param.summary.contains("dry_run"),
        "dry_run summary must state both flags are required to preview removals: {}",
        dry_run_param.summary
    );
    for summary in [dry_run_param.summary, remove_loops_param.summary] {
        assert!(!summary.contains("must omit") && !summary.contains("empty arrays"), "summary must not require omitting displacements: {summary}");
    }

    // Behavioral check: dry_run alone reports added copper with empty removals, and empty
    // replacements/via_moves arrays are accepted when either flag is true.
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (a, b) = (pads[0], pads[1]);
    add(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, 6 * MM));
    let rev = s.revision();
    let dry_only = s
        .execute(
            ADD_TRACKS,
            &json!({
                "board": board(&s),
                "layer": front,
                "width_nm": DEFAULT_WIDTH_NM,
                "points": detour(a, b, -4 * MM),
                "dry_run": true,
                "expected_revision": rev,
            }),
        )
        .unwrap();
    assert_eq!(s.revision(), rev);
    assert_eq!(dry_only["loop_removal"]["changed"], false);
    assert_eq!(dry_only["loop_removal"]["removed_tracks"], json!([]));
    assert_eq!(dry_only["loop_removal"]["removed_vias"], json!([]));
    assert_eq!(dry_only["loop_removal"]["removed_teardrops"], json!([]));
    assert_eq!(dry_only["loop_removal"]["added_tracks"].as_array().unwrap().len(), 3);

    for (flag, extra_key) in [("dry_run", "replacements"), ("dry_run", "via_moves"), ("remove_loops", "replacements"), ("remove_loops", "via_moves")]
    {
        let mut s = tests::routed_fixture();
        let front = tests::copper_layers(&s)[0];
        add(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, 6 * MM));
        let rev = s.revision();
        let mut params = json!({
            "board": board(&s),
            "layer": front,
            "width_nm": DEFAULT_WIDTH_NM,
            "points": detour(a, b, -4 * MM),
            "expected_revision": rev,
        });
        params[flag] = json!(true);
        params[extra_key] = json!([]);
        let reply = s.execute(ADD_TRACKS, &params).unwrap_or_else(|err| panic!("{flag}+empty {extra_key} must be accepted, got {err}"));
        assert!(reply["loop_removal"].is_object(), "{flag}+empty {extra_key} must return a loop_removal report: {reply}");
        let expected_rev = if flag == "dry_run" { rev } else { rev + 1 };
        assert_eq!(s.revision(), expected_rev, "{flag}+empty {extra_key}");
    }
}

/// Regression: an old segment holding its island's only `board.local_nets` assignment is kept
/// and reported in `kept_locked`, so removing the loop never erases a board-only island's net;
/// without the assignment the same route removes the old path.
#[test]
fn only_board_local_track_assignment_keeps_its_old_path() {
    use crate::board::local_nets::{LocalNets, Row};

    let build = |assign: bool| {
        let mut s = tests::routed_fixture();
        let front = tests::copper_layers(&s)[0];
        let pads = accepted_pads(&s);
        // Free copper away from pads, so board.local_nets is the only net authority.
        let a = at(pads[0].x_nm, pads[0].y_nm + 14 * MM);
        let b = at(pads[1].x_nm, a.y_nm);
        add(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, a.y_nm + 6 * MM));
        let old = all_tracks(&s);
        assert_eq!(old.len(), 3);
        if assign {
            let mut project = s.project().unwrap().clone();
            let board_data = std::sync::Arc::make_mut(&mut project.board);
            board_data.local_nets = std::sync::Arc::new(
                LocalNets::from_rows(vec![Row::Net { id: 1, name: "LOCAL_TRACK_NET".into() }, Row::Copper { object: old[1], net: 1 }], board_data)
                    .unwrap(),
            );
            s.open_snapshot(std::sync::Arc::new(project));
        }
        (s, front, a, b, old)
    };

    let (mut s, front, a, b, old) = build(true);
    let report = reroute(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, a.y_nm - 4 * MM), false);
    assert_eq!(report["changed"], false, "the island's only board-local assignment must keep its old path");
    assert_eq!(report["removed_tracks"], json!([]));
    assert_eq!(report["kept_locked"], json!([old[1]]));
    assert_eq!(report["kept_narrower"], json!([]));
    let tracks = all_tracks(&s);
    assert!(old.iter().all(|id| tracks.contains(id)));
    assert!(s.project().unwrap().board.local_nets.copper(old[1]).is_some(), "the assignment row must survive");

    let (mut s, front, a, b, old) = build(false);
    let report = reroute(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, a.y_nm - 4 * MM), false);
    assert_eq!(report["changed"], true);
    assert_eq!(report["removed_tracks"], json!(old));
    assert_eq!(report["kept_locked"], json!([]));
}

/// Regression: a via's board-local row shadowed by an explicit, inactive via net address is not a
/// surviving assignment, so an old segment carrying the same board-local net keeps its old path;
/// the same via without an explicit address carries the net, so the old path is removed.
#[test]
fn shadowed_via_local_net_does_not_count_as_surviving_assignment() {
    use crate::board::local_nets::{LocalNets, Row};

    let build = |explicit: bool| {
        let mut s = tests::routed_fixture();
        let front = tests::copper_layers(&s)[0];
        let pads = accepted_pads(&s);
        // Free copper away from pads, so board.local_nets is the only net authority.
        let a = at(pads[0].x_nm, pads[0].y_nm + 14 * MM);
        let b = at(pads[1].x_nm, a.y_nm);
        add(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, a.y_nm + 6 * MM));
        let old = all_tracks(&s);
        assert_eq!(old.len(), 3);
        let mut project = s.project().unwrap().clone();
        // A missing net: the resolver ignores the via's local row and resolves no net.
        let address = crate::nets::NetAddress { project: project.id, scope: project.net_scope(), net: Uuid::from_u128(0x9876) };
        assert_eq!(project.via_net_state(address), "missing");
        let board_data = std::sync::Arc::make_mut(&mut project.board);
        let via = Uuid::from_u128(0x0000_0000_0000_4000_8000_0002_0000_0001);
        board_data.vias.push(Via {
            id: via,
            net_assignment: explicit.then_some(address),
            locked: false,
            stitch_group: None,
            protection: None,
            at: a,
            diameter_nm: DEFAULT_VIA_DIAMETER_NM,
            drill_nm: DEFAULT_VIA_DRILL_NM,
            test_points: crate::board::test_points::Flags::default(),
        });
        board_data.vias.sort_by_key(|via| via.id);
        board_data.local_nets = std::sync::Arc::new(
            LocalNets::from_rows(
                vec![Row::Net { id: 1, name: "LOCAL_NET".into() }, Row::Copper { object: old[1], net: 1 }, Row::Copper { object: via, net: 1 }],
                board_data,
            )
            .unwrap(),
        );
        s.open_snapshot(std::sync::Arc::new(project));
        (s, front, a, b, old, via)
    };

    let (mut s, front, a, b, old, via) = build(true);
    let report = reroute(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, a.y_nm - 4 * MM), false);
    assert_eq!(report["changed"], false, "the shadowed via row must not stand in for the old segment's net: {report}");
    assert_eq!(report["removed_tracks"], json!([]));
    assert_eq!(report["removed_vias"], json!([]));
    assert!(report["kept_locked"].as_array().unwrap().contains(&json!(old[1])), "{report}");
    let tracks = all_tracks(&s);
    assert!(old.iter().all(|id| tracks.contains(id)));
    assert!(s.project().unwrap().board.local_nets.copper(old[1]).is_some(), "the assignment row must survive");
    assert!(all_vias(&s).contains(&via));

    let (mut s, front, a, b, old, via) = build(false);
    let report = reroute(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, a.y_nm - 4 * MM), false);
    assert_eq!(report["changed"], true, "the via's own local row carries the net: {report}");
    assert_eq!(report["removed_tracks"], json!(old));
    assert_eq!(report["removed_vias"], json!([]));
    assert!(all_vias(&s).contains(&via));
    assert!(s.project().unwrap().board.local_nets.copper(via).is_some(), "the via's row must survive");
}

/// Build free 0.6 mm copper: an old path `e -> f` above, and an old spur whose tip touches the
/// old end cap at `e` at (+0.45, -0.30) mm. Returns the old path and spur IDs.
fn build_end_cap_spur_board() -> (Session, Uuid, Point, Point, Vec<Uuid>, Uuid) {
    let w = 600_000;
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let e = at(pads[0].x_nm, pads[0].y_nm + 14 * MM);
    let f = at(pads[1].x_nm, e.y_nm);
    add(&mut s, front, w, &detour(e, f, e.y_nm + 6 * MM));
    let old = all_tracks(&s);
    let spur_tip = at(e.x_nm + 450_000, e.y_nm - 300_000);
    add(&mut s, front, w, &[spur_tip, at(spur_tip.x_nm, e.y_nm - 2 * MM)]);
    let spur: Vec<Uuid> = all_tracks(&s).into_iter().filter(|id| !old.contains(id)).collect();
    assert_eq!(spur.len(), 1);
    (s, front, e, f, old, spur[0])
}

/// Regression: when the new route and an old spur both touch only the old end cap (not each
/// other), removing the old path would strand the spur, so the old path stays; when the new
/// route touches the spur directly, the old path is removed and the spur stays connected.
#[test]
fn old_spur_touching_only_a_removed_end_cap_keeps_the_old_path() {
    let w = 600_000;
    let (mut s, front, e, f, old, spur) = build_end_cap_spur_board();
    let tip = at(e.x_nm - 450_000, e.y_nm - 300_000);
    let before = all_tracks(&s);
    let report = reroute(&mut s, front, w, &[tip, at(tip.x_nm, e.y_nm - 4 * MM), at(f.x_nm, e.y_nm - 4 * MM), f], false);
    assert_eq!(report["changed"], false, "deleting the old path would isolate the spur");
    assert_eq!(report["removed_tracks"], json!([]));
    let tracks = all_tracks(&s);
    assert!(before.iter().all(|id| tracks.contains(id)), "old path and spur stay");

    let (mut s, front, e, f, old_control, spur_control) = build_end_cap_spur_board();
    let tip = at(e.x_nm, e.y_nm - 300_000);
    let report = reroute(&mut s, front, w, &[tip, at(tip.x_nm, e.y_nm - 4 * MM), at(f.x_nm, e.y_nm - 4 * MM), f], false);
    assert_eq!(report["changed"], true, "the new route reconnects the spur directly");
    assert_eq!(report["removed_tracks"], json!(old_control));
    assert!(all_tracks(&s).contains(&spur_control));
    let _ = (old, spur);
}

/// Regression: when the connectivity check cancels one loop's removal, a locked old path in a
/// second loop closed by the same route is still reported in `kept_locked`.
#[test]
fn cancelled_removal_keeps_locked_report_of_another_loop() {
    let w = 600_000;
    let (mut s, front, e, f, old, _spur) = build_end_cap_spur_board();
    let g = at(f.x_nm + 4 * MM, f.y_nm);
    let before = all_tracks(&s);
    add(&mut s, front, w, &[f, at(f.x_nm + 2 * MM, f.y_nm + 3 * MM), g]);
    let locked: Vec<Uuid> = all_tracks(&s).into_iter().filter(|id| !before.contains(id)).collect::<BTreeSet<_>>().into_iter().collect();
    assert_eq!(locked.len(), 2);
    s.apply(SET_COPPER_LOCKED, &json!({"board":board(&s),"tracks":locked,"locked":true,"expected_revision":s.revision()})).unwrap();

    let tip = at(e.x_nm - 450_000, e.y_nm - 300_000);
    let report = reroute(&mut s, front, w, &[tip, at(tip.x_nm, e.y_nm - 4 * MM), at(f.x_nm, e.y_nm - 4 * MM), f, g], false);
    assert_eq!(report["changed"], false, "the spur cancels removal of the first loop");
    assert_eq!(report["removed_tracks"], json!([]));
    assert_eq!(report["kept_locked"], json!(locked), "the locked second loop is still reported");
    let tracks = all_tracks(&s);
    assert!(old.iter().chain(&locked).all(|id| tracks.contains(id)));
}

/// The resumable broad-phase build used by loop removal yields every `WORK_CHUNK` steps and
/// produces exactly the candidate pairs of the one-shot build.
#[test]
fn resumable_pair_index_matches_direct_build_and_yields_in_bounded_units() {
    use std::future::Future;
    use std::task::{Context, Poll, Waker};

    let contours: Vec<PadContour> = (0..2000i64)
        .map(|k| {
            let (x, y) = ((k % 50) * 700_000, (k / 50) * 700_000);
            PadContour::capsule(at(x, y), at(x + 900_000, y + (k % 3) * 300_000), 200_000.)
        })
        .collect();
    let pairs = |index: &PairIndex| -> BTreeSet<(usize, usize)> {
        let mut search = Search::default();
        let mut out = BTreeSet::new();
        for i in 0..contours.len() {
            index.begin(&mut search, 0.);
            loop {
                match index.next(i, &mut search) {
                    Hit::Candidate(j) => {
                        out.insert((j, i));
                    }
                    Hit::Pending => {}
                    Hit::Done => break,
                }
            }
        }
        out
    };
    let direct = PairIndex::new(contours.iter());
    let mut build = Box::pin(PairIndex::new_async(&contours, 64));
    let mut context = Context::from_waker(Waker::noop());
    let mut polls = 0usize;
    let built = loop {
        polls += 1;
        if let Poll::Ready(index) = build.as_mut().poll(&mut context) {
            break index;
        }
    };
    // n bounds records plus at least n log2(n) merge moves, in units of 64 steps.
    assert!(polls > contours.len() * 10 / 64, "expected many bounded polls, got {polls}");
    let expected = pairs(&direct);
    assert!(!expected.is_empty());
    assert_eq!(pairs(&built), expected);
}

/// Regression: an unlocked wider old detour with internal vias must not hide the width blocker
/// when `remove_vias: false`; both `kept_narrower` and `kept_vias` are reported, while locked
/// copper keeps lock precedence (`kept_locked` only).
#[test]
fn wide_via_loop_reports_width_blocker_when_remove_vias_false_and_preserves_lock_precedence() {
    let build_wide_via_loop = || {
        let mut s = tests::routed_fixture();
        let layers = tests::copper_layers(&s);
        let (front, back) = (layers[0], layers[1]);
        let pads = accepted_pads(&s);
        let (a, b) = (pads[0], pads[1]);
        s.apply(
            ADD_TRACKS,
            &json!({
                "board": board(&s),
                "layer": front,
                "width_nm": 500_000,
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
        assert_eq!(old_vias.len(), 2);
        (s, front, a, b, old_tracks, old_vias)
    };

    // 1) Unlocked wide detour + internal vias + remove_vias: false -> reports both width and vias.
    {
        let (mut s, front, a, b, old_tracks, old_vias) = build_wide_via_loop();
        let params = json!({
            "board": board(&s),
            "layer": front,
            "width_nm": 250_000,
            "points": detour(a, b, -6 * MM),
            "remove_loops": true,
            "remove_vias": false,
            "expected_revision": s.revision(),
        });
        let report = s.execute(ADD_TRACKS, &params).unwrap()["loop_removal"].clone();
        assert_eq!(report["changed"], false, "{report}");
        assert_eq!(report["removed_tracks"], json!([]));
        assert_eq!(report["removed_vias"], json!([]));
        assert_eq!(report["kept_locked"], json!([]));
        assert_eq!(report["kept_narrower"], json!(old_tracks));
        assert_eq!(report["kept_vias"], json!(old_vias));
    }

    // 2) Same detour with remove_vias: true -> still blocked by width alone.
    {
        let (mut s, front, a, b, old_tracks, _) = build_wide_via_loop();
        let params = json!({
            "board": board(&s),
            "layer": front,
            "width_nm": 250_000,
            "points": detour(a, b, -6 * MM),
            "remove_loops": true,
            "remove_vias": true,
            "expected_revision": s.revision(),
        });
        let report = s.execute(ADD_TRACKS, &params).unwrap()["loop_removal"].clone();
        assert_eq!(report["changed"], false, "{report}");
        assert_eq!(report["kept_locked"], json!([]));
        assert_eq!(report["kept_narrower"], json!(old_tracks));
        assert_eq!(report["kept_vias"], json!([]));
    }

    // 3) Lock precedence: locking a segment on the same wide via detour reports `kept_locked` only.
    {
        let (mut s, front, a, b, old_tracks, _) = build_wide_via_loop();
        let locked_id = old_tracks[0];
        s.apply(SET_COPPER_LOCKED, &json!({"board": board(&s), "tracks": [locked_id], "locked": true, "expected_revision": s.revision()})).unwrap();
        let params = json!({
            "board": board(&s),
            "layer": front,
            "width_nm": 250_000,
            "points": detour(a, b, -6 * MM),
            "remove_loops": true,
            "remove_vias": false,
            "expected_revision": s.revision(),
        });
        let report = s.execute(ADD_TRACKS, &params).unwrap()["loop_removal"].clone();
        assert_eq!(report["changed"], false, "{report}");
        assert_eq!(report["kept_locked"], json!([locked_id]));
        assert_eq!(report["kept_narrower"], json!([]));
        assert_eq!(report["kept_vias"], json!([]));
    }
}

/// Regression: the surviving-connectivity verifier tracks each surviving tail of a split track
/// under its own union-find node so a contact on the right tail cannot mask a rounding gap that
/// isolates the left tail, while exact-contact splits still pass.
#[test]
fn mid_segment_split_checks_each_surviving_tail_connectivity_independently() {
    let w = 250_005i64;

    // 1) Grazing first leg whose rounded cut opens a sub-nm gap to the left tail while the right
    //    tail contacts the route at its exact endpoint: must cancel cleanup and keep the old track.
    {
        let (mut s, front, _) = blank_two_layer_board();
        add(&mut s, front, w, &[at(0, 0), at(12_000_000, 5_000_000)]);
        let old_id = all_tracks(&s)[0];
        let route = [at(1_103_840, 730_772), at(603_840, 1_930_772), at(9_100_000, 5_200_000), at(9_600_000, 4_000_000)];
        let report = reroute(&mut s, front, w, &route, false);
        assert_eq!(report["changed"], false, "isolated left tail must cancel split: {report}");
        assert_eq!(report["removed_tracks"], json!([]));
        assert_eq!(report["split_tracks"], json!([]));
        assert!(all_tracks(&s).contains(&old_id), "original segment must remain intact");
    }

    // 2) Exact-contact split on the same sloped segment passes and keeps both connected tails.
    {
        let (mut s, front, _) = blank_two_layer_board();
        add(&mut s, front, w, &[at(0, 0), at(12_000_000, 5_000_000)]);
        let old_id = all_tracks(&s)[0];
        let route = [at(2_400_000, 1_000_000), at(2_400_000, 4_000_000), at(9_600_000, 6_000_000), at(9_600_000, 4_000_000)];
        let report = reroute(&mut s, front, w, &route, false);
        assert_eq!(report["changed"], true, "exact-contact split must succeed: {report}");
        assert_eq!(report["removed_tracks"], json!([old_id]));
        let splits = report["split_tracks"].as_array().unwrap();
        assert_eq!(splits.len(), 1, "{report}");
        assert_eq!(splits[0]["original"], json!(old_id));
        assert_eq!(splits[0]["kept_tracks"].as_array().unwrap().len(), 2, "{report}");
    }
}

/// Regression: a `pcb.add_tracks` replacement that splits a track ending at a teardrop's via
/// keeps the teardrop attached to the replacement leg ending at the via (on apply and dry-run),
/// while a replacement that genuinely shortens that leg below teardrop length reports the
/// regeneration-dropped teardrop on `dry_run: true` alone, matching the `dry_run` summary.
#[test]
fn replacement_split_keeps_teardrop_attached_to_via_leg_and_dry_run_matches_apply() {
    use crate::board::{
        setup::LayerPurpose,
        teardrop::{EDIT_TEARDROPS, Length, Parameters, Record},
    };

    let build = || {
        let mut s = tests::routed_fixture();
        let layers = tests::copper_layers(&s);
        let front = layers[0];
        let target_board = board(&s);
        let pads = accepted_pads(&s);
        let (a, b) = (pads[0], pads[1]);
        let min_x = a.x_nm.min(b.x_nm) - 30 * MM;
        let max_x = a.x_nm.max(b.x_nm) + 30 * MM;
        let min_y = a.y_nm.min(b.y_nm) - 30 * MM;
        let max_y = a.y_nm.max(b.y_nm) + 30 * MM;
        let outline = tests::view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
        let corners = [at(min_x, min_y), at(max_x, min_y), at(max_x, max_y), at(min_x, max_y)];
        s.apply(crate::ADD_DRAWING, &json!({"board":target_board,"layer":outline,"points":corners,"closed":true,"expected_revision":s.revision()}))
            .unwrap();

        let p0 = at(a.x_nm, a.y_nm + 12 * MM);
        let via_at = at(p0.x_nm + 10 * MM, p0.y_nm);
        s.apply(
            ADD_VIA,
            &json!({
                "board": target_board,
                "at": via_at,
                "via_diameter_nm": 700_000,
                "via_drill_nm": 300_000,
                "expected_revision": s.revision(),
            }),
        )
        .unwrap();
        let via_id = all_vias(&s)[0];
        add(&mut s, front, DEFAULT_WIDTH_NM, &[p0, via_at]);
        let orig_track = all_tracks(&s)[0];

        let td_id = Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_7eb1);
        let record = Record {
            id: td_id,
            via: via_id,
            track: orig_track,
            parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 95, max_width_nm: None },
        };
        s.execute(EDIT_TEARDROPS, &json!({"board":target_board,"edits":{"add":[record],"remove":[]},"expected_revision":s.revision()})).unwrap();
        assert_eq!(tests::view(&s).teardrops(), &[record]);
        (s, front, p0, via_at, via_id, orig_track, record)
    };

    // 1) Splitting the track keeps the teardrop attached to the fresh leg ending at the via.
    {
        let (mut s, front, p0, via_at, via_id, orig_track, record) = build();
        let mid = at(p0.x_nm + 4 * MM, p0.y_nm + 2 * MM);
        let new_route = [at(p0.x_nm, p0.y_nm - 4 * MM), at(via_at.x_nm, p0.y_nm - 4 * MM)];
        let rev_before = s.revision();
        let dry_params = json!({
            "board": board(&s),
            "layer": front,
            "width_nm": DEFAULT_WIDTH_NM,
            "points": new_route,
            "replacements": [{"track": orig_track, "points": [p0, mid, via_at]}],
            "dry_run": true,
            "expected_revision": rev_before,
        });
        let preview = s.execute(ADD_TRACKS, &dry_params).unwrap()["loop_removal"].clone();
        assert_eq!(s.revision(), rev_before);
        assert_eq!(preview["changed"], false, "{preview}");
        assert_eq!(preview["removed_teardrops"], json!([]));
        assert_eq!(tests::view(&s).teardrops(), &[record]);

        let apply_params = json!({
            "board": board(&s),
            "layer": front,
            "width_nm": DEFAULT_WIDTH_NM,
            "points": new_route,
            "replacements": [{"track": orig_track, "points": [p0, mid, via_at]}],
            "expected_revision": rev_before,
        });
        let applied = s.execute(ADD_TRACKS, &apply_params).unwrap();
        let fresh_legs: Vec<Uuid> = serde_json::from_value(applied["replacement_track_ids"].clone()).unwrap();
        assert_eq!(fresh_legs.len(), 1);
        let via_leg = fresh_legs[0];
        let tds = tests::view(&s).teardrops();
        assert_eq!(tds.len(), 1, "teardrop must survive replacement split");
        assert_eq!(tds[0].id, record.id);
        assert_eq!(tds[0].via, via_id);
        assert_eq!(tds[0].track, via_leg, "teardrop must retarget to the leg ending at its via");

        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(tests::view(&s).teardrops(), &[record]);
    }

    // 2) Shortening the via leg below teardrop length drops the teardrop during regeneration;
    //    `dry_run: true` alone reports it in `removed_teardrops`, matching the command summary.
    {
        let (mut s, front, p0, via_at, _, orig_track, record) = build();
        let short_mid = at(via_at.x_nm - 400_000, via_at.y_nm);
        let new_route = [at(p0.x_nm, p0.y_nm - 4 * MM), at(via_at.x_nm, p0.y_nm - 4 * MM)];
        let rev_before = s.revision();
        let dry_params = json!({
            "board": board(&s),
            "layer": front,
            "width_nm": DEFAULT_WIDTH_NM,
            "points": new_route,
            "replacements": [{"track": orig_track, "points": [p0, short_mid, via_at]}],
            "dry_run": true,
            "expected_revision": rev_before,
        });
        let preview = s.execute(ADD_TRACKS, &dry_params).unwrap()["loop_removal"].clone();
        assert_eq!(s.revision(), rev_before);
        assert_eq!(preview["changed"], true, "{preview}");
        assert_eq!(preview["removed_teardrops"], json!([record.id]));
        assert_eq!(tests::view(&s).teardrops(), &[record]);

        let dry_run_param = crate::command(ADD_TRACKS).unwrap().params.iter().find(|p| p.name == "dry_run").unwrap();
        assert!(
            dry_run_param.summary.contains("teardrops"),
            "dry_run summary must match report contents when regeneration drops teardrops: {}",
            dry_run_param.summary
        );
    }
}

/// Regression: `with_via_inspection()` must invalidate and rebuild `via_inspection` when loop
/// removal changes the candidate (even on boards without teardrops, net ties or relations), and
/// reuse the stored inspection when cleanup leaves the candidate unchanged.
#[test]
fn via_inspection_rebuilds_when_loop_removal_changes_candidate_and_reuses_when_unchanged() {
    let build = |old_width_nm: i64| {
        let mut s = tests::routed_fixture();
        let front = tests::copper_layers(&s)[0];
        let pads = accepted_pads(&s);
        let (a, b) = (pads[0], pads[1]);
        add(&mut s, front, old_width_nm, &detour(a, b, 6 * MM));
        assert!(tests::view(&s).teardrops().is_empty());
        assert!(s.project().unwrap().board.relations.is_none());
        let old_tracks = all_tracks(&s);
        (s, front, a, b, old_tracks)
    };

    let inspected_track_ids = |inspection: &Value| -> Vec<Uuid> {
        inspection["project"]["boards"][0]["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| serde_json::from_value(row["id"].clone()).unwrap())
            .collect()
    };

    // 1) `remove_loops: true` + `replacements: []` + `with_via_inspection()` where cleanup removes
    //    the old detour: returned inspection must match `s.inspect()` and omit deleted tracks.
    {
        let (mut s, front, a, b, old_tracks) = build(DEFAULT_WIDTH_NM);
        let params = json!({
            "board": board(&s),
            "layer": front,
            "width_nm": DEFAULT_WIDTH_NM,
            "points": detour(a, b, -6 * MM),
            "replacements": [],
            "remove_loops": true,
            "expected_revision": s.revision(),
        });
        let mut job = s.prepare_copper_edit(ADD_TRACKS, &params).unwrap().with_via_inspection();
        while !job.step(1) {}
        let prepared = job.take_result().unwrap().unwrap();
        assert_eq!(prepared.loop_removal().unwrap().removed_tracks, old_tracks);
        let inspection = s.commit_copper_edit_with_via_inspection(prepared).unwrap();
        let inspected_tracks = inspected_track_ids(&inspection);
        assert!(old_tracks.iter().all(|id| !inspected_tracks.contains(id)), "removed tracks must be absent from returned inspection");
        assert_eq!(inspection, s.inspect());
        let current = all_tracks(&s);
        assert!(old_tracks.iter().all(|id| !current.contains(id)));
    }

    // 2) Same setup where cleanup leaves the candidate unchanged (wider old detour): must reuse
    //    the stored `via_inspection` without re-entering contact building after loop removal.
    {
        let (mut s, front, a, b, old_tracks) = build(500_000);
        let params = json!({
            "board": board(&s),
            "layer": front,
            "width_nm": 250_000,
            "points": detour(a, b, -6 * MM),
            "replacements": [],
            "remove_loops": true,
            "expected_revision": s.revision(),
        });
        let mut job = s.prepare_copper_edit(ADD_TRACKS, &params).unwrap().with_via_inspection();
        let mut saw_loop_removal = false;
        let mut rebuilt_after_loop = false;
        while !job.step(1) {
            let stage = job.progress().stage;
            if stage == "Removing redundant loops" {
                saw_loop_removal = true;
            } else if saw_loop_removal && stage == "Checking copper contacts" {
                rebuilt_after_loop = true;
            }
        }
        assert!(saw_loop_removal);
        assert!(!rebuilt_after_loop, "unchanged candidate must reuse stored via_inspection");
        let prepared = job.take_result().unwrap().unwrap();
        assert!(!prepared.loop_removal().unwrap().changed());
        let inspection = s.commit_copper_edit_with_via_inspection(prepared).unwrap();
        let inspected_tracks = inspected_track_ids(&inspection);
        assert!(old_tracks.iter().all(|id| inspected_tracks.contains(id)));
        assert_eq!(inspection, s.inspect());
        let current = all_tracks(&s);
        assert!(old_tracks.iter().all(|id| current.contains(id)));
    }

    // 3) Plain `remove_loops: true` (without `replacements`) + `with_via_inspection()` also
    //    produces a matching inspection whether cleanup changed the candidate or not.
    for (old_w, new_w, expect_changed) in [(DEFAULT_WIDTH_NM, DEFAULT_WIDTH_NM, true), (500_000, 250_000, false)] {
        let (mut s, front, a, b, old_tracks) = build(old_w);
        let params = json!({
            "board": board(&s),
            "layer": front,
            "width_nm": new_w,
            "points": detour(a, b, -6 * MM),
            "remove_loops": true,
            "expected_revision": s.revision(),
        });
        let mut job = s.prepare_copper_edit(ADD_TRACKS, &params).unwrap().with_via_inspection();
        while !job.step(1) {}
        let prepared = job.take_result().unwrap().unwrap();
        assert_eq!(prepared.loop_removal().unwrap().changed(), expect_changed);
        let inspection = s.commit_copper_edit_with_via_inspection(prepared).unwrap();
        let inspected_tracks = inspected_track_ids(&inspection);
        assert_eq!(old_tracks.iter().all(|id| !inspected_tracks.contains(id)), expect_changed);
        assert_eq!(inspection, s.inspect());
    }

    // 4) Interactive route with non-empty displacements (`replacements` + `via_moves`) and
    //    `remove_loops: true` + `with_via_inspection()`: removed detour tracks must be absent
    //    from the returned inspection while the displaced neighbor copper remains present.
    {
        let (mut s, front, a, b, old_tracks) = build(DEFAULT_WIDTH_NM);
        let nb_start = at(a.x_nm, -20 * MM);
        let nb_end = at(b.x_nm, -20 * MM);
        add(&mut s, front, 150_000, &[nb_start, nb_end]);
        let nb_track_id = all_tracks(&s).into_iter().find(|id| !old_tracks.contains(id)).unwrap();
        let nb_via_orig = at(a.x_nm - 15 * MM, -20 * MM);
        let nb_via_moved = at(a.x_nm - 15 * MM, -22 * MM);
        s.apply(ADD_VIA, &json!({"board": board(&s), "at": nb_via_orig, "expected_revision": s.revision()})).unwrap();
        let nb_via_id = all_vias(&s)[0];
        let nb_replacement = vec![nb_start, at(a.x_nm + 2 * MM, -22 * MM), at(b.x_nm - 2 * MM, -22 * MM), nb_end];

        let params = json!({
            "board": board(&s),
            "layer": front,
            "width_nm": DEFAULT_WIDTH_NM,
            "points": detour(a, b, -6 * MM),
            "replacements": [{"track": nb_track_id, "points": nb_replacement}],
            "via_moves": [{"via": nb_via_id, "at": nb_via_moved}],
            "remove_loops": true,
            "expected_revision": s.revision(),
        });
        let preparation = s.copper_preparation(tests::view(&s).target).unwrap();
        let mut job = s.prepare_interactive_route_with(&preparation, &params).unwrap().with_via_inspection();
        while !job.step(1) {}
        let prepared = job.take_result().unwrap().unwrap();
        assert_eq!(prepared.loop_removal().unwrap().removed_tracks, old_tracks);
        let inspection = s.commit_copper_edit_with_via_inspection(prepared).unwrap();
        let inspected_tracks = inspected_track_ids(&inspection);
        assert!(old_tracks.iter().all(|id| !inspected_tracks.contains(id)), "removed detour tracks must be absent from returned inspection");
        assert!(inspected_tracks.contains(&nb_track_id), "displaced neighbor track must remain in returned inspection");
        let inspected_vias = inspection["project"]["boards"][0]["vias"].as_array().unwrap();
        assert_eq!(inspected_vias.len(), 1);
        assert_eq!(inspected_vias[0]["id"], json!(nb_via_id));
        assert_eq!(inspected_vias[0]["at"], json!(nb_via_moved));
        assert_eq!(inspection, s.inspect());
    }
}

/// Moving a via leaves 200000.077 nm to the original but only 199999.637 nm to the
/// rounded tail. Shift the pickup leg 7 nm in X for an exact cut at the same via gap.
#[test]
fn compound_loop_cleanup_preserves_moved_via_clearance() {
    let start = at(0, 0);
    let end = at(12_000_000, 5_000_000);
    let before = at(2_200_003, 3_000_000);
    let moved = at(2_200_003, 1_647_918);
    let gap = |a, b| segment_distance(a, b, moved, moved) - 475_000.;
    let clearance = crate::board::drc::DEFAULT_CLEARANCE_NM as f64;
    assert!(gap(start, end) >= clearance);
    assert!(gap(start, at(2_582_694, 1_076_123)) < clearance);

    for (dx, split) in [(0, false), (7, true)] {
        let (mut s, front, _) = blank_two_layer_board();
        add(&mut s, front, 250_000, &[start, end]);
        let original = all_tracks(&s)[0];
        s.apply(
            ADD_VIA,
            &json!({
                "board": board(&s), "at": before, "via_diameter_nm": 700_000, "via_drill_nm": 300_000, "expected_revision": s.revision(),
            }),
        )
        .unwrap();
        let via = all_vias(&s)[0];
        let revision = s.revision();
        let mut params = json!({
            "board": board(&s), "layer": front, "width_nm": 250_000,
            "points": [at(2_650_001 + dx, 914_586), at(3_150_001 + dx, -285_414), end],
            "remove_loops": true, "dry_run": true, "expected_revision": revision,
        });
        if !split {
            // An ordinary route may round this cut. Explicit empty replacements still
            // request compound validation even though no neighbor ID was displaced.
            assert_eq!(s.execute(ADD_TRACKS, &params).unwrap()["loop_removal"]["changed"], true);
            let mut compound = params.clone();
            compound["replacements"] = json!([]);
            assert_eq!(s.execute(ADD_TRACKS, &compound).unwrap()["loop_removal"]["changed"], false);
        }
        params["via_moves"] = json!([{"via": via, "at": moved}]);
        for dry_run in [true, false] {
            params["dry_run"] = json!(dry_run);
            let result = s.execute(ADD_TRACKS, &params).unwrap();
            let report = &result["loop_removal"];
            assert_eq!(report["changed"], split, "{report}");
            assert_eq!(report["added_tracks"].as_array().unwrap().len(), 2);
            assert_eq!(report["added_vias"], json!([]));
            assert_eq!(report["removed_tracks"], if split { json!([original]) } else { json!([]) });
            assert_eq!(report["split_tracks"].as_array().unwrap().len(), usize::from(split));
            if dry_run {
                assert_eq!(s.revision(), revision);
                assert_eq!(all_tracks(&s), vec![original]);
                assert_eq!(tests::view(&s).vias()[0].at, before);
            }
        }
        assert_eq!(s.revision(), revision + 1);
        assert_eq!(all_vias(&s), vec![via]);
        let view = tests::view(&s);
        assert_eq!(view.vias()[0].at, moved);
        assert_eq!(view.tracks().len(), 3);
        let survivor = view.tracks().iter().find(|track| track.start == start).unwrap();
        assert_eq!(survivor.id != original, split);
        assert_eq!(survivor.end, if split { at(2_582_700, 1_076_125) } else { end });
        assert!(view.tracks().iter().all(|track| gap(track.start, track.end) >= clearance));
    }
}

/// Regression: `point_on_track` rounds split coordinates independently, so a rounded split tail
/// can step off the original centerline and overlap nearby copper outside the original island.
/// Loop removal must check materialized tail geometry against external copper (vias, tracks, pads)
/// before accepting removals, preserving the island's old copper on any new contact while allowing
/// non-contacting rounded splits and exact on-center splits to proceed.
#[test]
fn rounded_split_tail_new_contact_with_external_copper_cancels_removal() {
    use crate::board::local_nets::{LocalNets, Row};
    use crate::board::padstack::SET_PAD_PROPERTIES;

    let w = 250_000i64;
    let orig_start = at(0, 0);
    let orig_end = at(12_000_000, 5_000_000);
    let near_pt = at(2_400_001, 1_514_584);
    let rounded_route = [at(2_650_001, 914_586), at(3_150_001, -285_414), orig_end];
    let exact_route = [at(3_600_000, 1_500_000), at(4_100_000, 300_000), orig_end];

    // 1a) Exact external-via scenario (0.231 nm original gap, -0.231 nm rounded-tail overlap,
    //     different board-local nets): dry_run and apply both cancel removals without shorting.
    {
        let (mut s, front, _) = blank_two_layer_board();
        add(&mut s, front, w, &[orig_start, orig_end]);
        let old_id = all_tracks(&s)[0];
        s.apply(
            ADD_VIA,
            &json!({
                "board": board(&s),
                "at": near_pt,
                "via_diameter_nm": 700_000,
                "via_drill_nm": 300_000,
                "expected_revision": s.revision(),
            }),
        )
        .unwrap();
        let via_id = all_vias(&s)[0];
        {
            let mut project = s.project().unwrap().clone();
            let board_data = std::sync::Arc::make_mut(&mut project.board);
            board_data.local_nets = std::sync::Arc::new(
                LocalNets::from_rows(
                    vec![
                        Row::Net { id: 1, name: "NET_TRACK".into() },
                        Row::Net { id: 2, name: "NET_VIA".into() },
                        Row::Copper { object: old_id, net: 1 },
                        Row::Copper { object: via_id, net: 2 },
                    ],
                    board_data,
                )
                .unwrap(),
            );
            s.open_snapshot(std::sync::Arc::new(project));
        }
        let copper_before = tests::view(&s).copper().unwrap();
        assert_ne!(copper_before.tracks[&old_id], copper_before.vias[&via_id]);

        let preview = reroute(&mut s, front, w, &rounded_route, true);
        assert_eq!(preview["changed"], false, "dry_run must cancel shorting split tail: {preview}");
        assert_eq!(preview["removed_tracks"], json!([]));
        assert_eq!(preview["split_tracks"], json!([]));

        let report = reroute(&mut s, front, w, &rounded_route, false);
        assert_eq!(report["changed"], false, "apply must cancel shorting split tail: {report}");
        assert_eq!(report["removed_tracks"], json!([]));
        assert_eq!(report["split_tracks"], json!([]));
        assert!(all_tracks(&s).contains(&old_id), "original track must be preserved");
        let copper_after = tests::view(&s).copper().unwrap();
        assert_ne!(copper_after.tracks[&old_id], copper_after.vias[&via_id], "track and via must remain electrically separate");
    }

    // 1b) Moving the via +1 nm in Y leaves a 0.692 nm gap after the split: split proceeds.
    {
        let (mut s, front, _) = blank_two_layer_board();
        add(&mut s, front, w, &[orig_start, orig_end]);
        let old_id = all_tracks(&s)[0];
        s.apply(
            ADD_VIA,
            &json!({
                "board": board(&s),
                "at": at(near_pt.x_nm, near_pt.y_nm + 1),
                "via_diameter_nm": 700_000,
                "via_drill_nm": 300_000,
                "expected_revision": s.revision(),
            }),
        )
        .unwrap();
        let via_id = all_vias(&s)[0];
        let orig_local_net = {
            let mut project = s.project().unwrap().clone();
            let board_data = std::sync::Arc::make_mut(&mut project.board);
            board_data.local_nets = std::sync::Arc::new(
                LocalNets::from_rows(
                    vec![
                        Row::Net { id: 1, name: "NET_TRACK".into() },
                        Row::Net { id: 2, name: "NET_VIA".into() },
                        Row::Copper { object: old_id, net: 1 },
                        Row::Copper { object: via_id, net: 2 },
                    ],
                    board_data,
                )
                .unwrap(),
            );
            let net = board_data.local_nets.copper(old_id).unwrap();
            s.open_snapshot(std::sync::Arc::new(project));
            net
        };
        let report = reroute(&mut s, front, w, &rounded_route, false);
        assert_eq!(report["changed"], true, "+1 nm shifted via clears rounded tail: {report}");
        assert_eq!(report["removed_tracks"], json!([old_id]));
        let splits = report["split_tracks"].as_array().unwrap();
        assert_eq!(splits.len(), 1, "{report}");
        let tail_id: Uuid = serde_json::from_value(splits[0]["kept_tracks"][0].clone()).unwrap();
        let copper_after = tests::view(&s).copper().unwrap();
        assert_ne!(copper_after.tracks[&tail_id], copper_after.vias[&via_id]);
        assert_eq!(s.project().unwrap().board.local_nets.copper(tail_id), Some(orig_local_net));
    }

    // 1c) Exact on-center split at (3_600_000, 1_500_000) with the unshifted 0.231 nm via
    //     still proceeds without creating a contact.
    {
        let (mut s, front, _) = blank_two_layer_board();
        add(&mut s, front, w, &[orig_start, orig_end]);
        let old_id = all_tracks(&s)[0];
        s.apply(
            ADD_VIA,
            &json!({
                "board": board(&s),
                "at": near_pt,
                "via_diameter_nm": 700_000,
                "via_drill_nm": 300_000,
                "expected_revision": s.revision(),
            }),
        )
        .unwrap();
        let via_id = all_vias(&s)[0];
        let report = reroute(&mut s, front, w, &exact_route, false);
        assert_eq!(report["changed"], true, "exact on-center split must proceed: {report}");
        assert_eq!(report["removed_tracks"], json!([old_id]));
        let splits = report["split_tracks"].as_array().unwrap();
        assert_eq!(splits.len(), 1, "{report}");
        let tail_id: Uuid = serde_json::from_value(splits[0]["kept_tracks"][0].clone()).unwrap();
        let copper_after = tests::view(&s).copper().unwrap();
        assert_ne!(copper_after.tracks[&tail_id], copper_after.vias[&via_id]);
    }

    // 2) External track on the same copper layer cancels the shorting split, while the same
    //    external track on the opposite copper layer does not block it.
    for (same_layer, expect_changed) in [(true, false), (false, true)] {
        let (mut s, front, back) = blank_two_layer_board();
        add(&mut s, front, w, &[orig_start, orig_end]);
        let old_id = all_tracks(&s)[0];
        let ext_layer = if same_layer { front } else { back };
        add(&mut s, ext_layer, 700_000, &[near_pt, at(near_pt.x_nm, near_pt.y_nm + 2 * MM)]);
        let ext_id = all_tracks(&s).into_iter().find(|&id| id != old_id).unwrap();
        let report = reroute(&mut s, front, w, &rounded_route, false);
        assert_eq!(report["changed"], expect_changed, "same_layer={same_layer}: {report}");
        let copper_after = tests::view(&s).copper().unwrap();
        let check_id = if expect_changed { serde_json::from_value(report["split_tracks"][0]["kept_tracks"][0].clone()).unwrap() } else { old_id };
        assert_ne!(copper_after.tracks[&check_id], copper_after.tracks[&ext_id]);
    }

    // 3) External circular pad on the same layer at the same relative offset cancels the split.
    //    The scenario is mirrored in X (exact, so the rounded cut mirrors too): the netted fixture
    //    pads sit on the -X side of their footprints, and the unmirrored old track would cross
    //    the sibling pad, which changes the island and moves the cut away from the test pad.
    {
        let mut s = tests::routed_fixture();
        let front = tests::copper_layers(&s)[0];
        let (fp_id, pad_num, pad_center) = tests::view(&s)
            .footprints()
            .find_map(|fp| {
                let fid = fp.id.clone();
                fp.pads.into_iter().find(|p| p.net.is_some() && p.net.as_deref() != Some("ACCEPTED")).map(move |p| (fid, p.number, p.center))
            })
            .unwrap();
        let mut props = tests::view(&s).pad_properties(&fp_id, &pad_num).unwrap().default.clone();
        props.width_nm = 700_000;
        props.height_nm = 700_000;
        props.shape = PadShape::Circle;
        props.corner_radius_nm = 0;
        s.apply(SET_PAD_PROPERTIES, &json!({"footprint": fp_id, "pad": pad_num, "properties": props, "expected_revision": s.revision()})).unwrap();

        let dx = pad_center.x_nm + near_pt.x_nm;
        let dy = pad_center.y_nm - near_pt.y_nm;
        let shift = |p: Point| at(dx - p.x_nm, p.y_nm + dy);
        assert_eq!(shift(near_pt), pad_center);
        add(&mut s, front, w, &[shift(orig_start), shift(orig_end)]);
        let old_id = all_tracks(&s)[0];
        let shifted_route: Vec<Point> = rounded_route.iter().copied().map(shift).collect();
        let copper_before = tests::view(&s).copper().unwrap();
        let old_island = copper_before.tracks[&old_id];
        assert!(copper_before.pads.values().all(|&island| island != old_island), "the old track must touch no pad before the reroute");

        let report = reroute(&mut s, front, w, &shifted_route, false);
        // Whatever the planner decided, no surviving copper may touch the external pad.
        let key = (fp_id.clone(), pad_num.clone());
        let copper_after = tests::view(&s).copper().unwrap();
        let survivors: Vec<Uuid> = if report["changed"] == true {
            report["split_tracks"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|split| split["kept_tracks"].as_array().unwrap().iter())
                .map(|id| serde_json::from_value(id.clone()).unwrap())
                .collect()
        } else {
            vec![old_id]
        };
        for id in survivors {
            assert_ne!(copper_after.tracks[&id], copper_after.pads[&key], "surviving copper {id} must not touch the external pad: {report}");
        }
        assert_eq!(report["changed"], false, "external pad contact must cancel split: {report}");
        assert!(all_tracks(&s).contains(&old_id));
    }

    // 4) Indexed split-tail check (>= 16 materialized tails) catches a new external-via contact;
    //    shifting the via +1 nm in Y lets all splits run. The private walk test checks yields.
    for (shift_y, expect_changed) in [(0i64, false), (1i64, true)] {
        let (mut s, front, _) = blank_two_layer_board();
        let rows = 10usize;
        let pitch = 4_000_000i64;
        for i in 0..rows {
            let dy = -(i as i64) * pitch;
            let start = at(orig_start.x_nm, orig_start.y_nm + dy);
            let end = at(orig_end.x_nm, orig_end.y_nm + dy);
            add(&mut s, front, w, &[start, end]);
        }
        let orig_ids = all_tracks(&s);
        // One continuous U-route starting at the rounded cut on row 0, crossing all 10 rows down
        // the left leg, turning below the last row, and crossing all 10 rows back up at
        // x = 9_600_000 (s = 0.8). Both outer ends of every row are free, so all 10 rows keep
        // 2 surviving tails (20 tails >= TAIL_INDEX_THRESHOLD = 16).
        let bottom_dy = -(rows as i64) * pitch;
        let pts = vec![
            rounded_route[0],
            at(rounded_route[0].x_nm, rounded_route[0].y_nm + bottom_dy),
            at(9_600_000, 4_000_000 + bottom_dy),
            at(9_600_000, 4_000_000),
        ];
        // Confirm via dry_run before placing the external via that this exact board and route
        // send 20 (>= TAIL_INDEX_THRESHOLD) split tails into the external-copper check.
        let baseline = reroute(&mut s, front, w, &pts, true);
        assert_eq!(baseline["changed"], true, "baseline without via must split all rows: {baseline}");
        let baseline_splits = baseline["split_tracks"].as_array().unwrap();
        assert_eq!(baseline_splits.len(), rows, "{baseline}");
        let baseline_tails: usize = baseline_splits.iter().map(|entry| entry["kept_tracks"].as_array().unwrap().len()).sum();
        assert_eq!(baseline_tails, rows * 2, "expected 2 surviving tails per row: {baseline}");
        assert!(baseline_tails >= loops::TAIL_INDEX_THRESHOLD, "expected >= {} tails, got {baseline_tails}", loops::TAIL_INDEX_THRESHOLD);

        s.apply(
            ADD_VIA,
            &json!({
                "board": board(&s),
                "at": at(near_pt.x_nm, near_pt.y_nm + shift_y),
                "via_diameter_nm": 700_000,
                "via_drill_nm": 300_000,
                "expected_revision": s.revision(),
            }),
        )
        .unwrap();
        let via_id = all_vias(&s)[0];
        let copper_before = tests::view(&s).copper().unwrap();
        let via_island_before = copper_before.vias[&via_id];
        assert!(copper_before.tracks.values().all(|&isl| isl != via_island_before), "external via must start isolated (shift_y={shift_y})");

        let params = json!({
            "board": board(&s),
            "layer": front,
            "width_nm": w,
            "points": pts,
            "remove_loops": true,
            "expected_revision": s.revision(),
        });
        loops::INDEXED_TAILS.set(0);
        let mut job = s.prepare_copper_edit(ADD_TRACKS, &params).unwrap();
        let mut polls = 1;
        while !job.step(1) {
            polls += 1;
        }
        assert!(polls > 1, "indexed cleanup must yield at budget one (shift_y={shift_y})");
        assert_eq!(loops::INDEXED_TAILS.get(), baseline_tails, "indexed tail count at shift_y={shift_y}");
        let prepared = job.take_result().unwrap().unwrap();
        let report = prepared.loop_removal().unwrap().report(board(&s), false);
        assert_eq!(report["changed"], expect_changed, "indexed tails shift_y={shift_y}: {report}");
        if expect_changed {
            let splits = report["split_tracks"].as_array().unwrap();
            assert_eq!(splits.len(), rows, "{report}");
            let kept_tails: usize = splits.iter().map(|entry| entry["kept_tracks"].as_array().unwrap().len()).sum();
            assert_eq!(kept_tails, rows * 2, "expected 2 surviving tails per row: {report}");
            assert!(kept_tails >= loops::TAIL_INDEX_THRESHOLD, "{report}");
        } else {
            assert_eq!(report["split_tracks"], json!([]));
            assert_eq!(report["removed_tracks"], json!([]));
        }
        s.commit_copper_edit(prepared).unwrap();
        if !expect_changed {
            let after_tracks = all_tracks(&s);
            for orig_id in &orig_ids {
                assert!(after_tracks.contains(orig_id), "cancelled indexed run must keep original track {orig_id}");
            }
        }
        let copper_after = tests::view(&s).copper().unwrap();
        let via_island = copper_after.vias[&via_id];
        assert!(copper_after.tracks.values().all(|&isl| isl != via_island), "via must stay isolated for shift_y={shift_y}");
    }
}

/// Regression: when two separate islands both plan mid-segment splits in one planner pass and
/// an earlier island's accepted rounded split tail touches a later island's rounded split tail,
/// the earlier island's split is kept and the later island's removals are cancelled so the two
/// islands never short. Tested at the `loops::Planner` level because `pcb.add_tracks` adds one
/// continuous polyline (with through-vias at layer changes) and therefore touches at most one
/// affected island per call.
#[test]
fn rounded_split_tail_earlier_island_accepted_tail_cancels_later_island() {
    let w = 250_000i64;
    let orig_start = at(0, 0);
    let orig_end = at(12_000_000, 5_000_000);
    let rounded_route = [at(2_650_001, 914_586), at(3_150_001, -285_414), orig_end];
    // 180-degree rotation around (px, py) places island 2 parallel to island 1 at perpendicular
    // separation (12 * py - 5 * px) / 13 = 250_000 + 9/13 nm (+0.692 nm gap between originals):
    // - each rounded tail shifts +6/13 nm (+0.462 nm) toward the other island, so either rounded
    //   tail alone clears the other island's original track by +3/13 nm (+0.231 nm);
    // - both rounded tails together overlap by -3/13 nm (-0.231 nm) at shift_y = 0, and clear
    //   each other by +0.692 nm when island 2 is shifted +1 nm in Y.
    for (shift_y, expect_second_split) in [(0i64, false), (1i64, true)] {
        let (s, front, _) = blank_two_layer_board();
        let px = 5_069_239i64;
        let py = 2_383_017i64 + shift_y;
        let rot = |p: Point| at(px - p.x_nm, py - p.y_nm);

        let mut project = s.project().unwrap().clone();
        let board_data = std::sync::Arc::make_mut(&mut project.board);
        let mk_id = |n: u128| Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_0000 | n);
        let t1_id = mk_id(1);
        let r1_a = mk_id(2);
        let r1_b = mk_id(3);
        let t2_id = mk_id(4);
        let r2_a = mk_id(5);
        let r2_b = mk_id(6);
        let mk_track = |id: Uuid, start: Point, end: Point| Track { id, layer: front, width_nm: w, start, end, locked: false };
        board_data.tracks = vec![
            mk_track(t1_id, orig_start, orig_end),
            mk_track(r1_a, rounded_route[0], rounded_route[1]),
            mk_track(r1_b, rounded_route[1], rounded_route[2]),
            mk_track(t2_id, rot(orig_start), rot(orig_end)),
            mk_track(r2_a, rot(rounded_route[0]), rot(rounded_route[1])),
            mk_track(r2_b, rot(rounded_route[1]), rot(rounded_route[2])),
        ];
        board_data.tracks.sort_by_key(|track| track.id);
        let candidate = std::sync::Arc::new(project);
        let target = candidate.board_target().unwrap();
        let view = candidate.board_view(target).unwrap();
        let lands = super::lands(view);
        let mut builder = super::IslandBuilder::new(&lands, view.tracks(), view.vias());
        while !builder.step(1024) {}
        let (copper_before, members) = builder.finish(&lands, view.tracks(), view.vias());
        assert_eq!(members.len(), 2, "both islands must start electrically separate (shift_y={shift_y})");
        assert_ne!(copper_before.tracks[&t1_id], copper_before.tracks[&t2_id]);
        // Ensure island 1 (t1_id) is processed before island 2 (t2_id).
        let t1_idx = view.tracks().iter().position(|t| t.id == t1_id).unwrap();
        assert!(members[0].contains(&(lands.len() + t1_idx)), "island 1 must come first in members");

        let added: BTreeSet<Uuid> = [r1_a, r1_b, r2_a, r2_b].into_iter().collect();
        let mut planner = loops::Planner::new(candidate.clone(), candidate, std::sync::Arc::new(lands), members, added, None, true);
        let (updated, report) = loop {
            if let Some(res) = planner.step(1) {
                break res.unwrap();
            }
        };

        assert!(report.split_tracks.iter().any(|st| st.original == t1_id), "island 1 must split (shift_y={shift_y}): {report:?}");
        assert!(report.removed_tracks.contains(&t1_id));
        if expect_second_split {
            assert_eq!(report.split_tracks.len(), 2, "both islands must split at +1 nm shift: {report:?}");
            assert!(report.removed_tracks.contains(&t2_id));
        } else {
            assert_eq!(report.split_tracks.len(), 1, "island 2 must cancel on prior accepted tail contact: {report:?}");
            assert!(!report.removed_tracks.contains(&t2_id));
            assert!(updated.board.tracks.iter().any(|track| track.id == t2_id), "island 2 original track must remain on board");
        }

        // Verify the two islands stay electrically separate after applying the planner output.
        let view_after = updated.board_view(target).unwrap();
        let lands_after = super::lands(view_after);
        let mut builder_after = super::IslandBuilder::new(&lands_after, view_after.tracks(), view_after.vias());
        while !builder_after.step(1024) {}
        let (copper_after, members_after) = builder_after.finish(&lands_after, view_after.tracks(), view_after.vias());
        assert_eq!(members_after.len(), 2, "surviving islands must not short (shift_y={shift_y})");
        let t1_tail = report.split_tracks.iter().find(|st| st.original == t1_id).unwrap().kept_tracks[0];
        let t2_surviving = report.split_tracks.iter().find(|st| st.original == t2_id).map_or(t2_id, |st| st.kept_tracks[0]);
        assert_ne!(copper_after.tracks[&t1_tail], copper_after.tracks[&t2_surviving], "surviving copper of both islands must stay separate");
    }
}

/// Regression: when the split-tail external-copper check reaches its narrow-phase pair cap
/// (`MAX_CONTACT_PAIRS`), the island cancels its removals silently (keeps all old copper and
/// returns `Ok`, not `cap_exceeded`) in both `dry_run` and apply.
#[test]
fn split_tail_external_copper_pair_cap_cancels_removal_without_cap_exceeded() {
    let w = 100_000i64;
    let pitch = 200_000i64;
    let rows = 260usize; // 2 surviving tails per row -> 520 tails
    let tails = rows * 2;
    let under_cap_ext = loops::MAX_CONTACT_PAIRS / tails; // 504 -> 262,080 <= 262,144
    let over_cap_ext = under_cap_ext + 1; // 505 -> 262,600 > 262,144
    assert!(tails >= loops::TAIL_INDEX_THRESHOLD);
    assert!(tails * under_cap_ext <= loops::MAX_CONTACT_PAIRS);
    assert!(tails * over_cap_ext > loops::MAX_CONTACT_PAIRS);

    let (mut s, front, _) = blank_two_layer_board();
    let mut project = s.project().unwrap().clone();
    let board_data = std::sync::Arc::make_mut(&mut project.board);
    let mut next_id = 1u128;
    let mut mk_track = |start: Point, end: Point| -> Track {
        let id = Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_0000 | next_id);
        next_id += 1;
        Track { id, layer: front, width_nm: w, start, end, locked: false }
    };
    // 260 parallel sloped (1:2) old tracks: y - x/2 <= 0.
    let mut orig_ids = Vec::with_capacity(rows);
    for i in 0..rows {
        let y0 = -(i as i64) * pitch;
        let track = mk_track(at(0, y0), at(600 * MM, y0 + 300 * MM));
        orig_ids.push(track.id);
        board_data.tracks.push(track);
    }
    // External parallel sloped (1:2) tracks: y - x/2 >= +2 mm (perpendicular gap >= 1.78 mm,
    // so zero touches), sized so every external track overlaps all 520 tails on all 4 axes of
    // PairIndex (X, Y, X+Y, X-Y).
    let ext_track = |j: usize| -> (Point, Point) {
        let ye = 2 * MM + (j as i64) * pitch;
        (at(-200 * MM, ye - 100 * MM), at(800 * MM, ye + 400 * MM))
    };
    for j in 0..under_cap_ext {
        let (start, end) = ext_track(j);
        board_data.tracks.push(mk_track(start, end));
    }
    board_data.tracks.sort_by_key(|track| track.id);
    s.open_snapshot(std::sync::Arc::new(project));

    // U-route crossing all 260 rows at x = 290 mm and x = 310 mm, turning below row 259.
    let pts = [at(290 * MM, 145 * MM), at(290 * MM, 90 * MM), at(310 * MM, 100 * MM), at(310 * MM, 155 * MM)];

    // Control: at 504 external tracks (262,080 narrow checks <= MAX_CONTACT_PAIRS), zero touches
    // exist and all 260 rows split into 520 tails.
    let under_preview = reroute(&mut s, front, w, &pts, true);
    assert_eq!(under_preview["changed"], true, "under-cap control must split all rows: {under_preview}");
    let splits = under_preview["split_tracks"].as_array().unwrap();
    assert_eq!(splits.len(), rows, "{under_preview}");
    let kept_tails: usize = splits.iter().map(|entry| entry["kept_tracks"].as_array().unwrap().len()).sum();
    assert_eq!(kept_tails, tails, "{under_preview}");

    // Add 1 more external track (505 total -> 262,600 > MAX_CONTACT_PAIRS): both dry_run and
    // apply must succeed (no cap_exceeded) and cancel removals, keeping every original track.
    let (extra_start, extra_end) = ext_track(under_cap_ext);
    add(&mut s, front, w, &[extra_start, extra_end]);

    let over_preview = reroute(&mut s, front, w, &pts, true);
    assert_eq!(over_preview["changed"], false, "pair-cap dry_run must cancel removals: {over_preview}");
    assert_eq!(over_preview["removed_tracks"], json!([]));
    assert_eq!(over_preview["split_tracks"], json!([]));

    let over_apply = reroute(&mut s, front, w, &pts, false);
    assert_eq!(over_apply["changed"], false, "pair-cap apply must cancel removals without cap_exceeded: {over_apply}");
    assert_eq!(over_apply["removed_tracks"], json!([]));
    assert_eq!(over_apply["split_tracks"], json!([]));
    let after_tracks = all_tracks(&s);
    for orig_id in &orig_ids {
        assert!(after_tracks.contains(orig_id), "pair-cap cancellation must keep original track {orig_id}");
    }

    // 2) Unindexed path (< TAIL_INDEX_THRESHOLD = 16): 15 surviving tails x 17,477 disjoint
    //    external stubs inside the tails' shared bounding box (262,155 > MAX_CONTACT_PAIRS).
    {
        let u_rows = 15usize;
        assert!(u_rows < loops::TAIL_INDEX_THRESHOLD);
        let u_under = loops::MAX_CONTACT_PAIRS / u_rows; // 17,476 -> 262,140 <= 262,144
        let u_over = u_under + 1; // 17,477 -> 262,155 > 262,144
        assert!(u_rows * u_under <= loops::MAX_CONTACT_PAIRS);
        assert!(u_rows * u_over > loops::MAX_CONTACT_PAIRS);

        let (mut s, front, _) = blank_two_layer_board();
        let mut project = s.project().unwrap().clone();
        let board_data = std::sync::Arc::make_mut(&mut project.board);
        let mut next_id = 1u128;
        let mut mk_track = |start: Point, end: Point| -> Track {
            let id = Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_0000 | next_id);
            next_id += 1;
            Track { id, layer: front, width_nm: w, start, end, locked: false }
        };
        let mut u_orig_ids = Vec::with_capacity(u_rows);
        for i in 0..u_rows {
            let y0 = -(i as i64) * pitch;
            let end = at(240 * MM, y0 + 110 * MM);
            let track = mk_track(at(-200 * MM, y0), end);
            u_orig_ids.push(track.id);
            board_data.tracks.push(track);
            if i > 0 {
                let prev_end = at(240 * MM, -((i - 1) as i64) * pitch + 110 * MM);
                board_data.tracks.push(mk_track(prev_end, end));
            }
        }
        // Disjoint 0.2 mm stubs in [-190mm, -70mm] x [65mm, 91.4mm]: strictly inside every
        // left tail's AABB ([-200mm, 200mm] x [0, 97.2mm]) and > 30 mm away from all tails.
        let stub = |j: usize| -> (Point, Point) {
            let col = (j % 200) as i64;
            let row = (j / 200) as i64;
            let x = -190 * MM + col * 600_000;
            let y = 65 * MM + row * 300_000;
            (at(x, y), at(x + 200_000, y))
        };
        for j in 0..u_under {
            let (start, end) = stub(j);
            board_data.tracks.push(mk_track(start, end));
        }
        board_data.tracks.sort_by_key(|track| track.id);
        s.open_snapshot(std::sync::Arc::new(project));

        let drop_y = (u_rows as i64) * pitch;
        let u_pts = [at(200 * MM, 100 * MM), at(200 * MM, 100 * MM - drop_y), at(220 * MM, 105 * MM - drop_y), at(220 * MM, 105 * MM)];

        let under = reroute(&mut s, front, w, &u_pts, true);
        assert_eq!(under["changed"], true, "unindexed under-cap control must split all 15 rows: {under}");
        let splits = under["split_tracks"].as_array().unwrap();
        assert_eq!(splits.len(), u_rows, "{under}");
        let kept_tails: usize = splits.iter().map(|entry| entry["kept_tracks"].as_array().unwrap().len()).sum();
        assert_eq!(kept_tails, u_rows, "{under}");

        let (extra_start, extra_end) = stub(u_under);
        add(&mut s, front, w, &[extra_start, extra_end]);

        let over = reroute(&mut s, front, w, &u_pts, false);
        assert_eq!(over["changed"], false, "unindexed pair-cap apply must cancel removals without cap_exceeded: {over}");
        assert_eq!(over["removed_tracks"], json!([]));
        assert_eq!(over["split_tracks"], json!([]));
        let after_tracks = all_tracks(&s);
        for orig_id in &u_orig_ids {
            assert!(after_tracks.contains(orig_id), "unindexed pair-cap cancellation must keep original track {orig_id}");
        }
    }
}

/// `pcb.reshape_tracks` with `remove_loops: true` reuses the shared loop-removal engine:
/// prepared edits expose exact `loop_removal_preview()` segments/vias/split tails before
/// commit, committing deletes the redundant old span (and internal vias when `remove_vias`
/// is true) in one undo step, single Undo restores the exact original board, and locked /
/// wider protection rules apply identically to routing.
#[test]
fn reshape_tracks_remove_loops_preview_commit_undo_and_protections() {
    let mut s = tests::routed_fixture();
    let layers = tests::copper_layers(&s);
    let (front, back) = (layers[0], layers[1]);
    let pads = accepted_pads(&s);
    let (p0, p1) = (pads[0], pads[1]);
    let b = board(&s);
    let w = DEFAULT_WIDTH_NM;

    // Upper detour with an internal layer-change via pair: p0 -> (p0.x, +6mm) -> via -> back -> via -> (p1.x, +6mm) -> p1.
    let v1 = at(p0.x_nm + 2 * MM, p0.y_nm + 6 * MM);
    let v2 = at(p1.x_nm - 2 * MM, p1.y_nm + 6 * MM);
    s.apply(
        ADD_TRACKS,
        &json!({
            "board": b,
            "layer": front,
            "width_nm": w,
            "points": [p0, at(p0.x_nm, p0.y_nm + 6 * MM), v1, v2, at(p1.x_nm, p1.y_nm + 6 * MM), p1],
            "layer_changes": [{"at": 2, "layer": back}, {"at": 3, "layer": front}],
            "via_diameter_nm": DEFAULT_VIA_DIAMETER_NM,
            "via_drill_nm": DEFAULT_VIA_DRILL_NM,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    let old_detour_tracks = all_tracks(&s);
    let old_vias = all_vias(&s);
    assert_eq!(old_vias.len(), 2);

    // Lower stub attached only at p0, with a vertical tail 2 mm left of p1.
    let lower_y = p0.y_nm - 4 * MM;
    let drag_x = p1.x_nm - 2 * MM;
    add(&mut s, front, w, &[p0, at(p0.x_nm, lower_y), at(drag_x, lower_y), at(drag_x, p1.y_nm)]);
    let view = tests::view(&s);
    let h_stub = view.tracks().iter().find(|t| t.start == at(p0.x_nm, lower_y) && t.end == at(drag_x, lower_y)).unwrap().id;
    let v_drag = view.tracks().iter().find(|t| t.start == at(drag_x, lower_y) && t.end == at(drag_x, p1.y_nm)).unwrap().id;
    let before_snapshot = encode_documents(s.snapshot().unwrap()).unwrap();
    let rev0 = s.revision();

    // 1. Prepared reshape with remove_loops=true exposes removed segments & vias in loop_removal_preview()
    // without mutating the board, and committing removes the entire upper detour + vias in 1 undo step.
    let reshape_params = json!({
        "board": b,
        "mode": "walkaround",
        "remove_loops": true,
        "remove_vias": true,
        "tracks": [
            {"track": h_stub, "start": at(p0.x_nm, lower_y), "end": at(p1.x_nm, lower_y)},
            {"track": v_drag, "start": at(p1.x_nm, lower_y), "end": p1}
        ],
        "expected_revision": rev0,
    });
    let mut job = s.prepare_copper_edit(RESHAPE_TRACKS, &reshape_params).unwrap();
    while !job.step(64) {}
    let prepared = job.take_result().unwrap().unwrap();
    let preview = prepared.loop_removal_preview().expect("reshape preview must report removed loop copper");
    for id in &old_detour_tracks {
        assert!(preview.removed_tracks.contains(id), "expected old detour track {id} in preview");
    }
    for id in &old_vias {
        assert!(preview.removed_vias.contains(id), "expected old detour via {id} in preview");
    }
    assert_eq!(s.revision(), rev0, "preparing preview must not mutate session");
    s.commit_copper_edit(prepared).unwrap();
    assert_eq!(s.revision(), rev0 + 1);
    for id in &old_detour_tracks {
        assert!(!all_tracks(&s).contains(id), "old detour track {id} must be deleted on commit");
    }
    assert!(all_vias(&s).is_empty(), "old detour vias must be deleted when remove_vias=true");
    assert_eq!(pad_groups(&s).into_iter().filter(|g| g.len() >= 2).count(), 1, "pads remain connected");

    // Single Undo restores exact original board.
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before_snapshot);

    // 2. With remove_vias=false, the via detour is preserved.
    let keep_via_reply = s
        .execute(
            RESHAPE_TRACKS,
            &json!({
                "board": b,
                "mode": "walkaround",
                "remove_loops": true,
                "remove_vias": false,
                "tracks": [
                    {"track": h_stub, "start": at(p0.x_nm, lower_y), "end": at(p1.x_nm, lower_y)},
                    {"track": v_drag, "start": at(p1.x_nm, lower_y), "end": p1}
                ],
                "expected_revision": s.revision(),
            }),
        )
        .unwrap();
    assert_eq!(keep_via_reply["loop_removal"]["changed"], json!(false));
    assert_eq!(all_vias(&s), old_vias);
    s.apply("edit.undo", &json!({})).unwrap();

    // 3. Locking one old detour track preserves the old loop and reports kept_locked.
    let locked_id = old_detour_tracks[0];
    s.apply(SET_COPPER_LOCKED, &json!({"board": b, "tracks": [locked_id], "locked": true, "expected_revision": s.revision()})).unwrap();
    let locked_reply = s
        .execute(
            RESHAPE_TRACKS,
            &json!({
                "board": b,
                "mode": "walkaround",
                "remove_loops": true,
                "remove_vias": true,
                "tracks": [
                    {"track": h_stub, "start": at(p0.x_nm, lower_y), "end": at(p1.x_nm, lower_y)},
                    {"track": v_drag, "start": at(p1.x_nm, lower_y), "end": p1}
                ],
                "expected_revision": s.revision(),
            }),
        )
        .unwrap();
    assert_eq!(locked_reply["loop_removal"]["changed"], json!(false));
    assert_eq!(locked_reply["loop_removal"]["kept_locked"], json!([locked_id]));
    assert_eq!(all_vias(&s), old_vias);
}

/// `loop_removal_preview()` splits a mid-segment intercepted straight track into its exact
/// surviving outer tails (`split_tails`) and exact cut middle span (`removed_segments`).
#[test]
fn loop_removal_preview_reports_exact_split_middle_span_and_outer_tails() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (p0, p1) = (pads[0], pads[1]);
    let y_trunk = p0.y_nm - 4 * MM;
    add(&mut s, front, DEFAULT_WIDTH_NM, &[p0, at(p0.x_nm, y_trunk), at(p1.x_nm, y_trunk), p1]);
    let trunk = tests::view(&s).tracks().iter().find(|t| t.start.y_nm == y_trunk && t.end.y_nm == y_trunk).unwrap().clone();
    let left_x = trunk.start.x_nm.min(trunk.end.x_nm);
    let right_x = trunk.start.x_nm.max(trunk.end.x_nm);
    let cut_a = at(left_x + 2 * MM, y_trunk);
    let cut_b = at(right_x - 2 * MM, y_trunk);

    let params = json!({
        "board": board(&s),
        "layer": front,
        "width_nm": DEFAULT_WIDTH_NM,
        "points": [cut_a, at(cut_a.x_nm, y_trunk - 3 * MM), at(cut_b.x_nm, y_trunk - 3 * MM), cut_b],
        "remove_loops": true,
        "remove_vias": true,
        "expected_revision": s.revision(),
    });
    let mut job = s.prepare_copper_edit(ADD_TRACKS, &params).unwrap();
    while !job.step(64) {}
    let prepared = job.take_result().unwrap().unwrap();
    let preview = prepared.loop_removal_preview().expect("split track preview");
    assert!(preview.removed_tracks.is_empty(), "split track belongs in split_tails, not whole removed_tracks");
    let tails = preview.split_tails.get(&trunk.id).expect("split_tails entry for trunk");
    assert_eq!(tails.len(), 2, "both outer tails survive");
    assert_eq!(preview.removed_segments.len(), 1, "exactly one middle span removed");
    let cut = &preview.removed_segments[0];
    assert_eq!(cut.track, trunk.id);
    let (c0, c1) = if cut.start.x_nm <= cut.end.x_nm { (cut.start, cut.end) } else { (cut.end, cut.start) };
    assert_eq!((c0, c1), (cut_a, cut_b));
}

/// Round the corner that `points` makes, on a track routed for this with `width_nm`. Returns the
/// straight tracks and the arcs of the result.
fn add_rounded(session: &mut Session, layer: Uuid, width_nm: i64, points: &[Point], radius_nm: i64) -> (Vec<Uuid>, Vec<Uuid>) {
    let (tracks, arcs) = (all_tracks(session), all_arcs(session));
    add(session, layer, width_nm, points);
    let added: Vec<Uuid> = all_tracks(session).into_iter().filter(|id| !tracks.contains(id)).collect();
    let params = json!({"board":board(session),"tracks":added,"radius_nm":radius_nm,"expected_revision":session.revision()});
    session.apply(crate::board::round_corners::ROUND_CORNERS, &params).unwrap();
    let new = |ids: Vec<Uuid>, old: Vec<Uuid>| ids.into_iter().filter(|id| !old.contains(id)).collect::<Vec<_>>();
    let result = (new(all_tracks(session), tracks), new(all_arcs(session), arcs));
    assert_eq!((result.0.len(), result.1.len()), (points.len() - 1, points.len() - 2));
    result
}

fn all_arcs(session: &Session) -> Vec<Uuid> {
    tests::view(session).arc_tracks().iter().map(|arc| arc.id).collect()
}

/// The IDs of one report field, in order.
fn ids(report: &Value, field: &str) -> Vec<Uuid> {
    serde_json::from_value(report[field].clone()).unwrap()
}

fn sorted(mut ids: Vec<Uuid>) -> Vec<Uuid> {
    ids.sort_unstable();
    ids
}

/// A single cleanup can trim both straight legs and remove the intervening arc whole, whether the
/// arc spans a wide radius or collapses to a stub-sized corner inside the straight legs' round ends.
#[test]
fn split_straight_legs_around_a_removed_arc() {
    for radius_nm in [2 * MM, DEFAULT_WIDTH_NM / 2] {
        let (mut s, front, _) = blank_two_layer_board();
        let (straight, arcs) = add_rounded(&mut s, front, DEFAULT_WIDTH_NM, &[at(0, 0), at(20 * MM, 0), at(20 * MM, 20 * MM)], radius_nm);
        assert_eq!((straight.len(), arcs.len()), (2, 1), "radius {radius_nm}");
        let route = [at(4 * MM, 0), at(4 * MM, 16 * MM), at(20 * MM, 16 * MM)];
        let revision = s.revision();
        let preview = reroute(&mut s, front, DEFAULT_WIDTH_NM, &route, true);
        assert_eq!(s.revision(), revision, "dry run edits nothing for radius {radius_nm}");
        let report = reroute(&mut s, front, DEFAULT_WIDTH_NM, &route, false);
        assert_eq!(s.revision(), revision + 1, "single undo step for radius {radius_nm}");
        for rep in [&preview, &report] {
            assert_eq!(rep["changed"], true, "radius {radius_nm}: {rep}");
            assert_eq!(ids(rep, "removed_arcs"), arcs, "radius {radius_nm}");
            assert_eq!(ids(rep, "removed_tracks"), sorted(straight.clone()), "radius {radius_nm}");
            assert_eq!(rep["split_tracks"].as_array().unwrap().len(), 2, "radius {radius_nm}");
        }
        assert_eq!((all_tracks(&s).len(), all_arcs(&s).len()), (4, 0), "radius {radius_nm}");
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(all_tracks(&s), sorted(straight), "radius {radius_nm}");
        assert_eq!(all_arcs(&s), arcs, "radius {radius_nm}");
        s.apply("edit.redo", &json!({})).unwrap();
        assert_eq!((all_tracks(&s).len(), all_arcs(&s).len()), (4, 0), "radius {radius_nm}");
    }
}

/// Splitting straight legs across a short straight corner stub deletes the stub when eligible, and
/// cancels the island's cleanup with the stub reported when it is locked or wider (lock takes
/// precedence over width).
#[test]
fn split_straight_legs_around_a_straight_corner_stub_respects_lock_and_width() {
    let step = DEFAULT_WIDTH_NM / 4;
    let route = [at(4 * MM, 0), at(4 * MM, 16 * MM), at(20 * MM, 16 * MM)];
    let cases = [(false, DEFAULT_WIDTH_NM), (true, DEFAULT_WIDTH_NM), (false, 2 * DEFAULT_WIDTH_NM), (true, 2 * DEFAULT_WIDTH_NM)];
    for (locked, stub_width_nm) in cases {
        let (mut s, front, _) = blank_two_layer_board();
        add(&mut s, front, DEFAULT_WIDTH_NM, &[at(0, 0), at(20 * MM - step, 0)]);
        let leg1 = all_tracks(&s)[0];
        add(&mut s, front, stub_width_nm, &[at(20 * MM - step, 0), at(20 * MM, step)]);
        let stub = all_tracks(&s).into_iter().find(|&id| id != leg1).unwrap();
        add(&mut s, front, DEFAULT_WIDTH_NM, &[at(20 * MM, step), at(20 * MM, 20 * MM)]);
        let leg2 = all_tracks(&s).into_iter().find(|&id| id != leg1 && id != stub).unwrap();
        let original = sorted(vec![leg1, stub, leg2]);
        if locked {
            let params = json!({"board":board(&s),"tracks":[stub],"locked":true,"expected_revision":s.revision()});
            s.apply(SET_COPPER_LOCKED, &params).unwrap();
        }
        let report = reroute(&mut s, front, DEFAULT_WIDTH_NM, &route, false);
        let wider = stub_width_nm > DEFAULT_WIDTH_NM;
        if !locked && !wider {
            assert_eq!(report["changed"], true, "{report}");
            assert_eq!(ids(&report, "removed_tracks"), original);
            assert_eq!(report["split_tracks"].as_array().unwrap().len(), 2);
            assert_eq!(ids(&report, "kept_locked"), Vec::<Uuid>::new());
            assert_eq!(ids(&report, "kept_narrower"), Vec::<Uuid>::new());
            assert_eq!(all_tracks(&s).len(), 4);
            s.apply("edit.undo", &json!({})).unwrap();
            assert_eq!(all_tracks(&s), original);
        } else {
            assert_eq!(report["changed"], false, "locked={locked} wider={wider}: {report}");
            assert_eq!(ids(&report, "removed_tracks"), Vec::<Uuid>::new());
            assert_eq!(report["split_tracks"].as_array().unwrap().len(), 0);
            assert_eq!(ids(&report, "kept_locked"), if locked { vec![stub] } else { Vec::new() });
            assert_eq!(ids(&report, "kept_narrower"), if !locked && wider { vec![stub] } else { Vec::new() });
            let after = all_tracks(&s);
            assert!(original.iter().all(|id| after.contains(id)));
            assert_eq!(after.len(), 5);
        }
    }
}

/// Displaced copper touching a corner stub keeps that stub intact even while both surrounding
/// straight legs split.
#[test]
fn displaced_copper_touching_corner_stub_keeps_stub_intact() {
    // 1) A same-net displaced track bends from the route's middle vertex to the corner vertex:
    // both straight legs split, while the displaced track keeps the stub-sized corner arc intact.
    {
        let mut s = tests::routed_fixture();
        let front = tests::copper_layers(&s)[0];
        let target = s.project().unwrap().inspect_net_registry().unwrap()["nets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"].as_str() == Some("ACCEPTED"))
            .map(|row| json!({"kind": "derived", "anchor": row["anchor"]}))
            .unwrap();
        let (straight, arcs) =
            add_rounded(&mut s, front, DEFAULT_WIDTH_NM, &[at(30 * MM, 30 * MM), at(50 * MM, 30 * MM), at(50 * MM, 50 * MM)], DEFAULT_WIDTH_NM / 2);
        s.apply(ADD_VIA, &json!({"board":board(&s),"at":at(30 * MM, 30 * MM),"expected_revision":s.revision()})).unwrap();
        let net_via = all_vias(&s)[0];
        s.apply(ADD_VIA, &json!({"board":board(&s),"at":at(34 * MM, 46 * MM),"expected_revision":s.revision()})).unwrap();
        let anchor_via = all_vias(&s).into_iter().find(|&id| id != net_via).unwrap();
        s.apply(crate::SET_VIA_NET, &json!({"vias": [net_via, anchor_via], "target": target, "expected_revision": s.revision()})).unwrap();
        add(&mut s, front, DEFAULT_WIDTH_NM, &[at(34 * MM, 46 * MM), at(34 * MM, 54 * MM)]);
        let displaced = all_tracks(&s).into_iter().find(|id| !straight.contains(id)).unwrap();
        let params = json!({
            "board": board(&s),
            "layer": front,
            "width_nm": DEFAULT_WIDTH_NM,
            "points": [at(34 * MM, 30 * MM), at(34 * MM, 46 * MM), at(50 * MM, 46 * MM)],
            "replacements": [{
                "track": displaced,
                "points": [at(34 * MM, 46 * MM), at(50 * MM, 30 * MM), at(56 * MM, 30 * MM), at(56 * MM, 54 * MM), at(34 * MM, 54 * MM)],
            }],
            "merge_same_net": true,
            "remove_loops": true,
            "expected_revision": s.revision(),
        });
        let report = s.execute(ADD_TRACKS, &params).unwrap()["loop_removal"].clone();
        assert_eq!(report["changed"], true, "{report}");
        assert_eq!(ids(&report, "removed_tracks"), sorted(straight));
        assert_eq!(ids(&report, "removed_arcs"), Vec::<Uuid>::new());
        assert_eq!(report["split_tracks"].as_array().unwrap().len(), 2);
        assert_eq!(all_arcs(&s), arcs);
        assert!(all_tracks(&s).contains(&displaced));
    }

    // 2) A displaced via at the corner vertex keeps the stub-sized corner arc intact while both
    // front straight legs split (exercised at the planner level because `pcb.add_tracks` refuses
    // moving a via onto an un-replaced track or arc under `retained_land_contact`).
    {
        let (mut s, front, back) = blank_two_layer_board();
        let (straight, arcs) = add_rounded(&mut s, front, DEFAULT_WIDTH_NM, &[at(0, 0), at(20 * MM, 0), at(20 * MM, 20 * MM)], DEFAULT_WIDTH_NM / 2);
        s.apply(ADD_VIA, &json!({"board":board(&s),"at":at(20 * MM, 0),"expected_revision":s.revision()})).unwrap();
        let moved_via = all_vias(&s)[0];
        s.apply(ADD_VIA, &json!({"board":board(&s),"at":at(4 * MM, 16 * MM),"expected_revision":s.revision()})).unwrap();
        let anchor_via = all_vias(&s).into_iter().find(|&id| id != moved_via).unwrap();
        add(&mut s, back, DEFAULT_WIDTH_NM, &[at(4 * MM, 16 * MM), at(20 * MM, 0)]);
        let follower = all_tracks(&s).into_iter().find(|id| !straight.contains(id)).unwrap();
        let before_route = all_tracks(&s);
        add(&mut s, front, DEFAULT_WIDTH_NM, &[at(4 * MM, 0), at(4 * MM, 16 * MM), at(20 * MM, 16 * MM)]);
        let added: BTreeSet<Uuid> = all_tracks(&s).into_iter().filter(|id| !before_route.contains(id)).collect();
        let displaced: BTreeSet<Uuid> = [moved_via, follower].into_iter().collect();
        let candidate = std::sync::Arc::new(s.project().unwrap().clone());
        let view = candidate.board_view(candidate.board_target().unwrap()).unwrap();
        let lands = super::lands(view);
        let total = lands.len() + view.tracks().len() + view.vias().len() + view.arc_tracks().len();
        let members = vec![(0..total).collect()];
        let mut planner = loops::Planner::new(candidate.clone(), candidate, std::sync::Arc::new(lands), members, added, Some(displaced), true);
        let (updated, report) = loop {
            if let Some(res) = planner.step(64) {
                break res.unwrap();
            }
        };
        assert!(report.changed(), "{report:?}");
        assert_eq!(report.removed_tracks, sorted(straight));
        assert!(report.removed_arcs.is_empty());
        assert!(report.removed_vias.is_empty());
        assert_eq!(report.split_tracks.len(), 2);
        assert_eq!(updated.board.arcs.iter().map(|a| a.id).collect::<Vec<_>>(), arcs);
        let mut vias_after: Vec<Uuid> = updated.board.vias.iter().map(|v| v.id).collect();
        vias_after.sort_unstable();
        assert_eq!(vias_after, sorted(vec![anchor_via, moved_via]));
    }

    // 3) A standalone displaced via at the corner vertex (no displaced track): one straight leg
    // splits while the other stays to keep the displaced via connected, and the corner arc stays.
    {
        let (mut s, front, _) = blank_two_layer_board();
        let (straight, arcs) = add_rounded(&mut s, front, DEFAULT_WIDTH_NM, &[at(0, 0), at(20 * MM, 0), at(20 * MM, 20 * MM)], DEFAULT_WIDTH_NM / 2);
        s.apply(ADD_VIA, &json!({"board":board(&s),"at":at(20 * MM, 0),"expected_revision":s.revision()})).unwrap();
        let moved_via = all_vias(&s)[0];
        let before_route = all_tracks(&s);
        add(&mut s, front, DEFAULT_WIDTH_NM, &[at(4 * MM, 0), at(4 * MM, 16 * MM), at(20 * MM, 16 * MM)]);
        let added: BTreeSet<Uuid> = all_tracks(&s).into_iter().filter(|id| !before_route.contains(id)).collect();
        let displaced: BTreeSet<Uuid> = [moved_via].into_iter().collect();
        let candidate = std::sync::Arc::new(s.project().unwrap().clone());
        let view = candidate.board_view(candidate.board_target().unwrap()).unwrap();
        let lands = super::lands(view);
        let total = lands.len() + view.tracks().len() + view.vias().len() + view.arc_tracks().len();
        let members = vec![(0..total).collect()];
        let mut planner = loops::Planner::new(candidate.clone(), candidate, std::sync::Arc::new(lands), members, added, Some(displaced), true);
        let (updated, report) = loop {
            if let Some(res) = planner.step(64) {
                break res.unwrap();
            }
        };
        assert!(report.changed(), "{report:?}");
        assert_eq!(report.removed_tracks.len(), 1);
        assert!(straight.contains(&report.removed_tracks[0]));
        assert!(report.removed_arcs.is_empty());
        assert!(report.removed_vias.is_empty());
        assert_eq!(report.split_tracks.len(), 1);
        assert_eq!(updated.board.arcs.iter().map(|a| a.id).collect::<Vec<_>>(), arcs);
        assert_eq!(updated.board.vias.iter().map(|v| v.id).collect::<Vec<_>>(), vec![moved_via]);
    }
}

/// An arc elsewhere on the board neither stops loop removal nor changes itself.
#[test]
fn an_unrelated_arc_does_not_stop_loop_removal() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (straight, arcs) = add_rounded(&mut s, front, DEFAULT_WIDTH_NM, &[at(30 * MM, 30 * MM), at(40 * MM, 30 * MM), at(40 * MM, 40 * MM)], 2 * MM);
    add(&mut s, front, DEFAULT_WIDTH_NM, &detour(pads[0], pads[1], 6 * MM));
    let old: Vec<Uuid> = all_tracks(&s).into_iter().filter(|id| !straight.contains(id)).collect();

    let report = reroute(&mut s, front, DEFAULT_WIDTH_NM, &detour(pads[0], pads[1], -4 * MM), false);
    assert_eq!(ids(&report, "removed_tracks"), sorted(old));
    assert_eq!(ids(&report, "removed_arcs"), Vec::<Uuid>::new());
    assert_eq!(all_arcs(&s), arcs);
}

/// An old path with rounded corners is removed whole, in one undo step, whether its arcs are
/// longer than the track is wide or vanish inside the round ends beside them.
#[test]
fn an_old_path_with_arcs_is_removed_whole() {
    for radius_nm in [MM, DEFAULT_WIDTH_NM / 2] {
        let mut s = tests::routed_fixture();
        let front = tests::copper_layers(&s)[0];
        let pads = accepted_pads(&s);
        let (old_tracks, old_arcs) = add_rounded(&mut s, front, DEFAULT_WIDTH_NM, &detour(pads[0], pads[1], 6 * MM), radius_nm);
        let before = encode_documents(s.snapshot().unwrap()).unwrap();
        let revision = s.revision();

        let new = detour(pads[0], pads[1], -4 * MM);
        let preview = reroute(&mut s, front, DEFAULT_WIDTH_NM, &new, true);
        assert_eq!((s.revision(), &encode_documents(s.snapshot().unwrap()).unwrap()), (revision, &before), "a dry run edits nothing");
        let report = reroute(&mut s, front, DEFAULT_WIDTH_NM, &new, false);
        assert_eq!(s.revision(), revision + 1);
        for report in [&preview, &report] {
            assert_eq!(report["changed"], true, "radius {radius_nm}: {report}");
            assert_eq!(ids(report, "removed_tracks"), sorted(old_tracks.clone()), "radius {radius_nm}");
            assert_eq!(ids(report, "removed_arcs"), sorted(old_arcs.clone()), "radius {radius_nm}");
        }
        assert_eq!((all_tracks(&s).len(), all_arcs(&s).len()), (3, 0), "only the new route remains");
        let saved = encode_documents(s.snapshot().unwrap()).unwrap();
        assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }
}

/// Short straight tracks that vanish inside the round ends beside them go with their path, and
/// a locked one keeps the whole path and is named.
#[test]
fn a_stub_goes_with_its_path_unless_it_is_locked() {
    for locked in [false, true] {
        let mut s = tests::routed_fixture();
        let front = tests::copper_layers(&s)[0];
        let pads = accepted_pads(&s);
        let (a, b, step) = (pads[0], pads[1], DEFAULT_WIDTH_NM / 4);
        let mut path = detour(a, b, 6 * MM);
        path.splice(1..2, [at(a.x_nm, 6 * MM - step), at(a.x_nm + step, 6 * MM)]);
        add(&mut s, front, DEFAULT_WIDTH_NM, &path);
        let old = all_tracks(&s);
        let stub = tests::view(&s).tracks().iter().find(|track| track.start == path[1] && track.end == path[2]).unwrap().id;
        if locked {
            let params = json!({"board":board(&s),"tracks":[stub],"locked":true,"expected_revision":s.revision()});
            s.apply(SET_COPPER_LOCKED, &params).unwrap();
        }
        let report = reroute(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, -4 * MM), false);
        assert_eq!(ids(&report, "removed_tracks"), if locked { Vec::new() } else { sorted(old) });
        assert_eq!(ids(&report, "kept_locked"), if locked { vec![stub] } else { Vec::new() });
    }
}

/// An arc wider than the new route keeps its path and is reported with it.
#[test]
fn a_wider_path_with_arcs_is_kept_and_reported() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (tracks, arcs) = add_rounded(&mut s, front, 2 * DEFAULT_WIDTH_NM, &detour(pads[0], pads[1], 6 * MM), MM);
    let report = reroute(&mut s, front, DEFAULT_WIDTH_NM, &detour(pads[0], pads[1], -4 * MM), false);
    assert_eq!(report["changed"], false);
    assert_eq!(ids(&report, "kept_narrower"), sorted(tracks.into_iter().chain(arcs.clone()).collect()));
    assert_eq!(all_arcs(&s), arcs);
}

/// A route that ends partway along an arc leaves that arc whole; only straight tracks can split.
#[test]
fn a_route_onto_the_middle_of_an_arc_keeps_the_arc() {
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (a, b) = (pads[0], pads[1]);
    let (tracks, arcs) = add_rounded(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, 6 * MM), 2 * MM);
    let middle = tests::view(&s)
        .arc_tracks()
        .iter()
        .find(|arc| arc.start.x_nm.min(arc.end.x_nm) < a.x_nm + MM)
        .map(|arc| ArcGeometry::from_track(arc).unwrap().midpoint())
        .unwrap();
    let report = reroute(&mut s, front, DEFAULT_WIDTH_NM, &[a, at(a.x_nm + 3 * MM, a.y_nm), middle], false);
    assert_eq!((ids(&report, "removed_tracks"), ids(&report, "removed_arcs")), (Vec::new(), Vec::new()));
    assert!(tracks.iter().all(|id| all_tracks(&s).contains(id)));
    assert_eq!(all_arcs(&s), arcs);
}

/// Crossings with a circular track are placed on both strands, also when a track cuts it twice.
#[test]
fn strands_cross_where_their_centerlines_do() {
    let track =
        |start: Point, end: Point| Track { id: Uuid::from_u128(1), layer: Uuid::from_u128(2), width_nm: DEFAULT_WIDTH_NM, start, end, locked: false };
    // The half circle above the center, from (-5, 0) to (5, 0) over (0, -5) mm.
    let half = crate::board::arc::ArcTrack {
        id: Uuid::from_u128(1),
        layer: Uuid::from_u128(2),
        width_nm: DEFAULT_WIDTH_NM,
        center: at(0, 0),
        start: at(-5 * MM, 0),
        end: at(5 * MM, 0),
        direction: crate::board::arc::Direction::Clockwise,
    };
    let circular = |arc: &crate::board::arc::ArcTrack| -> Box<ArcGeometry> { Box::new(ArcGeometry::from_track(arc).unwrap()) };
    let arc = loops::Strand::Circular(&half, circular(&half));
    let near = |found: Vec<(f64, f64)>, expected: &[(f64, f64)]| {
        assert_eq!(found.len(), expected.len(), "{found:?}");
        for ((a, b), (x, y)) in found.iter().zip(expected) {
            assert!((a - x).abs() < 1e-6 && (b - y).abs() < 1e-6, "{found:?} is not {expected:?}");
        }
    };
    let up = track(at(0, 0), at(0, -10 * MM));
    near(loops::crossings(&loops::Strand::Straight(&up), &arc), &[(0.5, 0.5)]);
    let through = track(at(-4 * MM, -3 * MM), at(4 * MM, -3 * MM));
    let turn = (3f64 / 5.).asin() / std::f64::consts::PI;
    near(loops::crossings(&arc, &loops::Strand::Straight(&through)), &[(turn, 0.), (1. - turn, 1.)]);
    // The lower half of the circle is not part of the arc, so this one only comes near its end.
    let below = track(at(-6 * MM, MM), at(-4 * MM, MM));
    assert_eq!(loops::crossings(&loops::Strand::Straight(&below), &arc).len(), 1);
    let shifted = crate::board::arc::ArcTrack { center: at(6 * MM, 0), start: at(MM, 0), end: at(11 * MM, 0), ..half.clone() };
    let meeting = (4f64 / 5.).asin() / std::f64::consts::PI;
    near(loops::crossings(&arc, &loops::Strand::Circular(&shifted, circular(&shifted))), &[(1. - meeting, meeting)]);
}

/// An arc around most of a circle, with both ends at the corner of the old path, is copper of its
/// own and not a short corner. It is never removed with the path, and the path it hangs on stays.
#[test]
fn a_ring_on_the_old_path_is_not_taken_for_a_stub() {
    use crate::board::arc::{ArcTrack, Direction, SET_ARCS};
    let mut s = tests::routed_fixture();
    let front = tests::copper_layers(&s)[0];
    let pads = accepted_pads(&s);
    let (a, b) = (pads[0], pads[1]);
    add(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, 6 * MM));
    let old = all_tracks(&s);
    let outward = (a.x_nm - b.x_nm).signum() * 3 * MM;
    let ring = [Direction::Clockwise, Direction::Counterclockwise]
        .map(|direction| ArcTrack {
            id: Uuid::from_u128(0x1001),
            layer: front,
            width_nm: DEFAULT_WIDTH_NM,
            center: at(a.x_nm + outward, 6 * MM),
            start: at(a.x_nm, 6 * MM),
            end: at(a.x_nm, 6 * MM - 1),
            direction,
        })
        .into_iter()
        .find(|ring| ArcGeometry::from_track(ring).unwrap().sweep() > 6.)
        .unwrap();
    s.apply(SET_ARCS, &json!({"board":board(&s),"arcs":[ring],"expected_revision":s.revision()})).unwrap();

    let report = reroute(&mut s, front, DEFAULT_WIDTH_NM, &detour(a, b, -4 * MM), false);
    assert_eq!((ids(&report, "removed_tracks"), ids(&report, "removed_arcs")), (Vec::new(), Vec::new()));
    assert_eq!(all_arcs(&s), [ring.id]);
    assert!(old.iter().all(|id| all_tracks(&s).contains(id)));
}

/// The inspection prepared with a route describes the board after its loops are removed, with and
/// without an arc on the board.
#[test]
fn prepared_inspection_leaves_out_the_removed_path() {
    for with_arc in [false, true] {
        let mut s = tests::routed_fixture();
        let front = tests::copper_layers(&s)[0];
        let pads = accepted_pads(&s);
        if with_arc {
            add_rounded(&mut s, front, DEFAULT_WIDTH_NM, &[at(30 * MM, 30 * MM), at(40 * MM, 30 * MM), at(40 * MM, 40 * MM)], 2 * MM);
        }
        add(&mut s, front, DEFAULT_WIDTH_NM, &detour(pads[0], pads[1], 6 * MM));
        let count = all_tracks(&s).len();
        let params = json!({
            "board": board(&s),
            "layer": front,
            "width_nm": DEFAULT_WIDTH_NM,
            "points": detour(pads[0], pads[1], -4 * MM),
            "remove_loops": true,
            "expected_revision": s.revision(),
        });
        let mut job = s.prepare_copper_edit(ADD_TRACKS, &params).unwrap().with_via_inspection();
        while !job.step(64) {}
        let prepared = job.take_result().unwrap().unwrap();
        let inspection = s.commit_copper_edit_with_via_inspection(prepared).unwrap();
        assert_eq!(all_tracks(&s).len(), count, "three tracks replace three");
        assert_eq!(inspection, s.inspect());
    }
}
