use super::*;
use crate::{
    ADD_TRACKS, ADD_VIA, SET_COPPER_LOCKED, Session,
    board::track::{
        DEFAULT_VIA_DIAMETER_NM, DEFAULT_VIA_DRILL_NM,
        tests::{copper_layers, routed_fixture, view},
    },
};
use serde_json::{Value, json};
use std::cell::Cell;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct IndexWork {
    builds: usize,
    indexed: usize,
    queries: usize,
    candidates: usize,
}

thread_local! {
    static INDEX_WORK: Cell<Option<IndexWork>> = const { Cell::new(None) };
}

pub(super) fn record_index_build(indexed: usize) {
    INDEX_WORK.with(|cell| cell.set(cell.get().map(|work| IndexWork { builds: work.builds + 1, indexed: work.indexed + indexed, ..work })));
}

pub(super) fn record_query(candidates: usize) {
    INDEX_WORK
        .with(|cell| cell.set(cell.get().map(|work| IndexWork { queries: work.queries + 1, candidates: work.candidates + candidates, ..work })));
}

fn p(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// All fixture edits use the catalog and revision checks used by the app and MCP. History
/// commands declare no parameters, so only commands that accept a revision receive one.
fn edit(s: &mut Session, command: &str, mut params: Value) {
    if crate::command(command).is_some_and(|cmd| cmd.params.iter().any(|p| p.name == "expected_revision")) {
        params["expected_revision"] = json!(s.revision());
    }
    let result = s.apply(command, &params);
    assert!(result.is_ok(), "{command}: {params}: {result:?}");
}

/// The shared two-layer routed fixture: three placed 0402 resistors near the origin. Free copper
/// in these tests stays well clear of them, at 30 mm and beyond.
fn fixture() -> (Session, Uuid) {
    let s = routed_fixture();
    let front = copper_layers(&s)[0];
    (s, front)
}

/// Different widths at a selected joint share an anchor when either end is
/// held by a via or rail. Without an anchor both ends translate together.
#[test]
fn a_fixed_contact_anchors_all_selected_ends_at_the_same_joint() {
    let (mut s, layer) = fixture();
    let (start, joint, end) = (p(30_000_000, 30_000_000), p(35_000_000, 30_000_000), p(40_000_000, 30_000_000));
    edit(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":150_000,"points":[start,joint]}));
    edit(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":600_000,"points":[joint,end]}));
    let tracks = view(&s).tracks();
    let a = tracks.iter().find(|track| track.end == joint).unwrap().id;
    let b = tracks.iter().find(|track| track.start == joint).unwrap().id;
    let selected = BTreeSet::from([a, b]);
    let offset = (0, -1_000_000);
    let translated = |point: Point| p(point.x_nm, point.y_nm + offset.1);
    let propose = |s: &Session| TrackDrag::capture(view(s), &selected, a).unwrap().at(offset).unwrap();
    assert_eq!(propose(&s), [(a, translated(start), translated(joint)), (b, translated(joint), translated(end))]);

    let via = p(joint.x_nm, joint.y_nm + 500_000);
    edit(&mut s, ADD_VIA, json!({"at":via,"via_diameter_nm":600_000,"via_drill_nm":DEFAULT_VIA_DRILL_NM}));
    let held = [(a, translated(start), joint), (b, joint, translated(end))];
    assert_eq!(propose(&s), held);

    edit(&mut s, "edit.undo", json!({}));
    let rail_x = joint.x_nm + 500_000;
    edit(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":600_000,"points":[p(rail_x,27_000_000),p(rail_x,33_000_000)]}));
    assert_eq!(propose(&s), held);

    let back = copper_layers(&s)[1];
    edit(&mut s, ADD_TRACKS, json!({"layer":back,"width_nm":150_000,"points":[start,joint]}));
    let back_track = view(&s).tracks().iter().find(|track| track.layer == back).unwrap().id;
    let ends = TrackDrag::capture(view(&s), &BTreeSet::from([a, b, back_track]), a).unwrap().at(offset).unwrap();
    assert!(ends.contains(&(back_track, translated(start), translated(joint))));
}

/// An overflowing corner intersection or expected joint preserves the
/// ordinary endpoints. An in-range offset still slides along the adjoining leg.
#[test]
fn slide_retains_endpoint_motion_when_a_corner_would_overflow() {
    let (mut s, layer) = fixture();
    let (joint, run, neighbor) = (p(30_000_000, -1_000_000), p(33_000_000, -1_000_000), p(30_000_000, 2_000_000));
    edit(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":250_000,"points":[neighbor,joint,run]}));
    let grabbed = view(&s).tracks().iter().find(|track| track.end == run).unwrap().id;
    let drag = TrackDrag::capture(view(&s), &BTreeSet::from([grabbed]), grabbed).unwrap();
    assert_eq!(drag.corners.len(), 1);
    assert_eq!(slide_joint(joint, run, neighbor, (0, i64::MIN)), None);
    for offset in [(0, i64::MIN), (i64::MAX, -300_000)] {
        assert_eq!(drag.slide(offset).unwrap(), drag.at(offset).unwrap());
    }
    let ends = drag.slide((200_000, -300_000)).unwrap();
    assert_eq!(ends[0], (grabbed, p(joint.x_nm, joint.y_nm - 300_000), p(run.x_nm + 200_000, run.y_nm - 300_000)));
    assert_eq!(ends[1].2, ends[0].1);

    let group = view(&s).tracks().iter().map(|track| track.id).collect();
    let drag = TrackDrag::capture(view(&s), &group, grabbed).unwrap();
    assert!(drag.paths_at((0, i64::MIN), true, joint).is_err());
}

fn params(s: &Session, items: Value, dx: i64, dy: i64) -> Value {
    json!({"board":view(s).target.board,"items":items,"dx_nm":dx,"dy_nm":dy,"preserve_contacts":true,"expected_revision":s.revision()})
}

fn refused(s: &mut Session, params: &Value) -> String {
    let revision = s.revision();
    let snapshot = s.snapshot().unwrap_or_else(|| panic!("missing project"));
    let error = s.apply(super::super::MOVE_ITEMS, params).err().unwrap_or_else(|| panic!("move was accepted: {params}"));
    assert_eq!(s.revision(), revision);
    assert!(s.snapshot().is_some_and(|live| Arc::ptr_eq(&snapshot, &live)), "a refused move leaves the project untouched");
    error.to_string()
}

/// A contact-preserving group move of 4,096 selected and 4,096 stationary tracks, with one
/// selected via holding a stationary track end: the plan's preview indexes the stationary
/// tracks once for every pointer step, and the canvas preview captures its neighbours once
/// and then answers each offset from them without an index query or a board scan.
#[test]
fn contact_previews_index_once_per_gesture() {
    const SELECTED: usize = 4_096;
    let (s, layer) = fixture();
    let target = view(&s).target;
    let mut project = s.snapshot().unwrap_or_else(|| panic!("missing fixture project"));
    let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
    let origin = |i: usize| p(30_000_000 + (i % 64) as i64 * 2_000_000, 30_000_000 + (i / 64) as i64 * 2_000_000);
    let id = |i: usize| Uuid::from_u128(i as u128 + 1);
    let track = |i, start, end| Track { id: id(i), locked: false, layer, width_nm: 100_000, start, end };
    board.tracks.extend((0..SELECTED).map(|i| track(i, origin(i), p(origin(i).x_nm + 500_000, origin(i).y_nm))));
    board.tracks.extend((0..SELECTED).map(|i| track(i + SELECTED, origin(i), p(origin(i).x_nm, origin(i).y_nm - 500_000))));
    let via_at = p(origin(0).x_nm - 1_000_000, origin(0).y_nm - 500_000);
    let via = crate::board::track::Via {
        id: id(2 * SELECTED),
        net_assignment: None,
        locked: false,
        stitch_group: None,
        protection: None,
        span: None,
        at: via_at,
        diameter_nm: DEFAULT_VIA_DIAMETER_NM,
        drill_nm: DEFAULT_VIA_DRILL_NM,
        test_points: Default::default(),
    };
    board.vias.push(via.clone());
    let attached = track(2 * SELECTED + 1, via_at, p(via_at.x_nm - 500_000, via_at.y_nm));
    board.tracks.push(attached.clone());
    let tracks = board.tracks.clone();
    let selected: BTreeSet<Uuid> = (0..SELECTED).map(id).chain([via.id]).collect();
    let items = super::super::BoardSelection { tracks: (0..SELECTED).map(id).collect(), vias: BTreeSet::from([via.id]), ..Default::default() };
    let plan = MovePlan::new(project.clone(), target, items.clone()).unwrap_or_else(|error| panic!("move plan: {error}"));
    INDEX_WORK.set(Some(IndexWork::default()));
    for step in 1..=8 {
        plan.connected_at(p(0, step * 254_000)).unwrap_or_else(|error| panic!("preview {step}: {error}"));
    }
    let work = INDEX_WORK.replace(None).unwrap();
    assert_eq!((work.builds, work.indexed), (1, SELECTED + 1), "one index for every pointer step");
    assert_eq!(work.candidates, 8 * SELECTED, "each selected track meets one local neighbour");

    INDEX_WORK.set(Some(IndexWork::default()));
    let preview = ContactPreview::capture(&tracks, std::slice::from_ref(&via), &selected).unwrap().unwrap();
    assert_eq!(
        INDEX_WORK.replace(Some(IndexWork::default())),
        Some(IndexWork { builds: 1, indexed: SELECTED + 1, queries: SELECTED, candidates: SELECTED })
    );
    for step in 1..=8 {
        let offset = (0, step * 254_000);
        let ends = preview.ends(offset);
        assert_eq!(ends.len(), 2 * SELECTED + 1, "every leg, its follower and the via's track move");
        assert_eq!(ends[&attached.id][0], p(via_at.x_nm, via_at.y_nm + offset.1), "the via's track end follows it");
    }
    assert_eq!(INDEX_WORK.replace(None), Some(IndexWork::default()), "offsets reuse the captured neighbours");

    // The release commits the same move once; it succeeds at this scale and matches the preview.
    let mut session = Session::default();
    session.open_snapshot(project);
    let offset = (0, 254_000);
    let params =
        json!({"board":target.board,"items":items,"dx_nm":offset.0,"dy_nm":offset.1,"preserve_contacts":true,"expected_revision":session.revision()});
    let started = std::time::Instant::now();
    session.apply(super::super::MOVE_ITEMS, &params).unwrap_or_else(|error| panic!("release: {error}"));
    eprintln!("contact-preserving release of {} tracks: {:?}", tracks.len(), started.elapsed());
    let ends = preview.ends(offset);
    for track in &session.project().unwrap().board.tracks {
        if let Some(drawn) = ends.get(&track.id) {
            assert_eq!(*drawn, [track.start, track.end], "preview and commit agree for {}", track.id);
        }
    }
}

/// Exercise the real nudge reshape on 1,000 selected and 9,000 stationary tracks. Each selected
/// track has one local follower; the shared packed lookup passes 1,000 candidates (not 9 million)
/// to the unchanged D geometry. This measures work, not elapsed time or contact validation.
#[test]
fn large_nudge_reuses_one_stationary_track_index() {
    const SELECTED: usize = 1_000;
    const STATIONARY: usize = 9_000;
    let (s, layer) = fixture();
    let target = view(&s).target;
    let mut project = s.snapshot().unwrap_or_else(|| panic!("missing fixture project"));
    let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
    let origin = |i: usize| p(30_000_000 + (i % 100) as i64 * 2_000_000, 30_000_000 + (i / 100) as i64 * 2_000_000);
    let id = |i: usize| Uuid::from_u128(i as u128 + 1);
    let track = |i, start, end| Track { id: id(i), locked: false, layer, width_nm: 100_001, start, end };
    board.tracks.extend((0..SELECTED).map(|i| {
        let at = origin(i);
        track(i, at, p(at.x_nm + 500_000, at.y_nm))
    }));
    // The first follower touches only at copper-width tangency, not at the centerline.
    let follower_x = |i| origin(i).x_nm - if i == 0 { 100_001 } else { 0 };
    board.tracks.extend((0..STATIONARY).map(|i| {
        let at = p(follower_x(i), origin(i).y_nm);
        track(i + SELECTED, at, p(at.x_nm, at.y_nm - 500_000))
    }));
    let items = super::super::BoardSelection { tracks: (0..SELECTED).map(id).collect(), ..Default::default() };
    let plan = MovePlan::new(project, target, items).unwrap_or_else(|error| panic!("move plan: {error}"));
    let delta = p(0, 254_000);
    let candidate = plan.at(delta).unwrap_or_else(|error| panic!("move candidate: {error}"));
    let mut next = candidate.as_ref().clone();
    INDEX_WORK.set(Some(IndexWork::default()));
    let changed = plan.reshape_tracks(&mut next, delta);
    assert_eq!(INDEX_WORK.replace(None), Some(IndexWork { builds: 1, indexed: STATIONARY, queries: SELECTED, candidates: SELECTED }));
    assert_eq!(changed.map(|ids| ids.len()).ok(), Some(2 * SELECTED));
    let (dragged, stationary) = next.board.tracks.split_at(SELECTED);
    for (i, (dragged, follower)) in dragged.iter().zip(stationary).enumerate() {
        let moved_y = origin(i).y_nm + delta.y_nm;
        assert_eq!(dragged.start, p(origin(i).x_nm, moved_y));
        assert_eq!(follower.start, p(follower_x(i), moved_y));
        assert_eq!(follower.end, p(follower_x(i), origin(i).y_nm - 500_000));
    }
}

/// An exact grid displacement of the middle leg changes only the neighboring endpoints at the
/// junctions. Undo and redo cover all three tracks; a locked neighbor refuses the entire edit.
#[test]
fn nudges_selected_leg_and_stretches_only_attached_ends() {
    let (mut s, layer) = fixture();
    let (a, b, c, d) = (p(30_000_000, 30_000_000), p(30_000_000, 35_000_000), p(35_000_000, 35_000_000), p(35_000_000, 30_000_000));
    edit(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":100_000,"points":[a,b,c,d]}));
    let before = view(&s).tracks().to_vec();
    assert_eq!(before.len(), 3);
    let joins = |s: &Session, from, to| {
        let tracks = view(s).tracks();
        assert!(tracks.iter().any(|t| (t.start, t.end) == (from, to) || (t.start, t.end) == (to, from)), "missing {from:?} to {to:?}");
    };
    let id =
        |from, to| before.iter().find(|t| [(from, to), (to, from)].contains(&(t.start, t.end))).unwrap_or_else(|| panic!("missing fixture track")).id;
    let selected = id(b, c);
    let revision = s.revision();
    let mv = params(&s, json!({"tracks":[selected]}), 0, 254_000);
    let applied = s.apply(super::super::MOVE_ITEMS, &mv);
    assert!(applied.is_ok(), "{applied:?}");
    assert_eq!(s.revision(), revision + 1, "one nudge is one edit");
    let (moved_b, moved_c) = (p(b.x_nm, b.y_nm + 254_000), p(c.x_nm, c.y_nm + 254_000));
    joins(&s, a, moved_b);
    joins(&s, moved_b, moved_c);
    joins(&s, moved_c, d);
    assert_eq!(view(&s).tracks().len(), 3);
    let after = view(&s).tracks().to_vec();
    edit(&mut s, "edit.undo", json!({}));
    assert_eq!(view(&s).tracks(), before);
    edit(&mut s, "edit.redo", json!({}));
    assert_eq!(view(&s).tracks(), after);
    edit(&mut s, "edit.undo", json!({}));
    let board_id = view(&s).target.board;
    edit(&mut s, SET_COPPER_LOCKED, json!({"board":board_id,"tracks":[id(a,b)],"locked":true}));
    let mv = params(&s, json!({"tracks":[selected]}), 0, 254_000);
    refused(&mut s, &mv);
}

/// The crossbar of an H meets the middle of both unselected rails, so neither end can move.
/// Selecting it with a free via refuses the whole step: the via, every track, the revision and
/// the undo history stay as they were. The via alone still moves.
#[test]
fn a_selected_leg_held_at_both_ends_refuses_the_whole_mixed_step() {
    let (mut s, layer) = fixture();
    let rails = [(p(30_000_000, 30_000_000), p(30_000_000, 40_000_000)), (p(35_000_000, 30_000_000), p(35_000_000, 40_000_000))];
    for (from, to) in rails {
        edit(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":100_000,"points":[from,to]}));
    }
    let (left, right) = (p(30_000_000, 35_000_000), p(35_000_000, 35_000_000));
    edit(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":100_000,"points":[left,right]}));
    let free = p(45_000_000, 45_000_000);
    edit(&mut s, ADD_VIA, json!({"at":free,"via_diameter_nm":DEFAULT_VIA_DIAMETER_NM,"via_drill_nm":DEFAULT_VIA_DRILL_NM}));
    let tracks = view(&s).tracks().to_vec();
    assert_eq!(tracks.len(), 3);
    let crossbar =
        tracks.iter().find(|t| [(left, right), (right, left)].contains(&(t.start, t.end))).unwrap_or_else(|| panic!("missing crossbar")).id;
    let via = view(&s).vias()[0].id;

    for items in [json!({"tracks":[crossbar],"vias":[via]}), json!({"tracks":[crossbar]})] {
        let mv = params(&s, items, 0, 254_000);
        let message = refused(&mut s, &mv);
        assert!(message.contains("held at both ends"), "{message}");
        assert_eq!(view(&s).tracks(), tracks);
        assert_eq!(view(&s).vias()[0].at, free);
    }
    // The refusals left history alone: the next undo still removes the via, the last real edit.
    edit(&mut s, "edit.undo", json!({}));
    assert!(view(&s).vias().is_empty());
    assert_eq!(view(&s).tracks(), tracks);
    edit(&mut s, "edit.redo", json!({}));

    let mv = params(&s, json!({"vias":[via]}), 0, 254_000);
    let applied = s.apply(super::super::MOVE_ITEMS, &mv);
    assert!(applied.is_ok(), "{applied:?}");
    assert_eq!(view(&s).vias()[0].at, p(free.x_nm, free.y_nm + 254_000));
    assert_eq!(view(&s).tracks(), tracks);
}

/// A via anchor and a pad anchor never detach. Including an unlocked via in the selection
/// permits a legitimate shared displacement; moving just the via carries its coincident track end.
#[test]
fn refusing_to_detach_fixed_pad_or_via_is_atomic() {
    let (mut s, layer) = fixture();
    let at = p(38_000_000, 36_000_000);
    let other = p(48_000_000, 36_000_000);
    edit(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":100_000,"points":[at,other]}));
    edit(&mut s, ADD_VIA, json!({"at":at,"via_diameter_nm":DEFAULT_VIA_DIAMETER_NM,"via_drill_nm":DEFAULT_VIA_DRILL_NM}));
    let t = view(&s).tracks()[0].id;
    let v = view(&s).vias()[0].id;
    let mv = params(&s, json!({"tracks":[t]}), 0, 2_540_000);
    let message = refused(&mut s, &mv);
    assert!(message.contains("detach"), "{message}");
    let mv = params(&s, json!({"vias":[v]}), 0, 2_540_000);
    let applied = s.apply(super::super::MOVE_ITEMS, &mv);
    assert!(applied.is_ok(), "{applied:?}");
    let moved_via = p(at.x_nm, at.y_nm + 2_540_000);
    let after = view(&s);
    let end = after.tracks()[0].clone();
    assert_eq!(after.vias()[0].at, moved_via);
    assert!([end.start, end.end].contains(&moved_via), "the coincident end follows its via");
    assert!([end.start, end.end].contains(&other), "the far end stays put");
    let mv = params(&s, json!({"tracks":[t],"vias":[v]}), 0, 2_540_000);
    let applied = s.apply(super::super::MOVE_ITEMS, &mv);
    assert!(applied.is_ok(), "{applied:?}");

    // A free leg from a fixed SMD pad: moving the leg alone would leave the pad behind.
    let footprint = view(&s).footprints().next().unwrap_or_else(|| panic!("fixture footprint missing"));
    let pad = &footprint.pads[0];
    let Some(crate::board::view::CopperLayers::Resolved { layers, .. }) = &pad.copper_layers else { panic!("fixture pad unresolved") };
    let (center, pad_layer) = (pad.center, layers[0]);
    edit(&mut s, ADD_TRACKS, json!({"layer":pad_layer,"width_nm":100_000,"points":[center,p(center.x_nm,center.y_nm - 10_000_000)]}));
    let track = view(&s).tracks().iter().find(|t| t.start == center || t.end == center).unwrap_or_else(|| panic!("missing pad leg")).id;
    let mv = params(&s, json!({"tracks":[track]}), 0, -2_540_000);
    let message = refused(&mut s, &mv);
    assert!(message.contains("detach"), "{message}");
}

/// A contact-preserving move of tracks and vias only is prepared like other copper edits, so the
/// canvas can validate it off the input path. The synchronous command, a drained prepared job
/// and `apply` publish byte-identical documents with one undo entry each, and refuse a short
/// with the same message, no revision and no history. Footprint or rigid moves stay synchronous.
#[test]
fn prepared_contact_move_matches_the_synchronous_command() {
    use super::super::{MOVE_ITEMS, is_copper_contact_move};
    use crate::board::track::preparation::can_prepare_copper_edit;
    use crate::persistence::encode_documents;
    let (mut s, _) = fixture();
    let (a, b, layer) = {
        let footprint = view(&s)
            .footprints()
            .find(|f| f.pads.len() == 2 && f.pads.iter().all(|pad| pad.net.is_some()) && f.pads[0].net != f.pads[1].net)
            .unwrap_or_else(|| panic!("fixture footprint with two nets missing"));
        let Some(crate::board::view::CopperLayers::Resolved { layers, .. }) = &footprint.pads[0].copper_layers else {
            panic!("fixture pad unresolved")
        };
        (footprint.pads[0].center, footprint.pads[1].center, layers[0])
    };
    let down = |c: Point| p(c.x_nm, c.y_nm + 10_000_000);
    edit(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":100_000,"points":[a, down(a)]}));
    edit(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":100_000,"points":[b, down(b)]}));
    edit(&mut s, ADD_VIA, json!({"at":down(a),"via_diameter_nm":DEFAULT_VIA_DIAMETER_NM,"via_drill_nm":DEFAULT_VIA_DRILL_NM}));
    let via = view(&s).vias()[0].id;
    let footprint = view(&s).footprints().next().unwrap_or_else(|| panic!("fixture footprint missing")).id.clone();
    let mv = params(&s, json!({"vias":[via]}), 0, 2_540_000);
    assert!(is_copper_contact_move(MOVE_ITEMS, &mv) && can_prepare_copper_edit(MOVE_ITEMS, &mv));
    let mut rigid = mv.clone();
    rigid["preserve_contacts"] = json!(false);
    let mixed = params(&s, json!({"vias":[via],"footprints":[footprint]}), 0, 2_540_000);
    assert!(!can_prepare_copper_edit(MOVE_ITEMS, &rigid) && !can_prepare_copper_edit(MOVE_ITEMS, &mixed));

    let base = s.snapshot().unwrap_or_else(|| panic!("missing project"));
    let original = encode_documents(base.clone()).unwrap_or_else(|e| panic!("{e}"));
    let gap = (down(b).x_nm - down(a).x_nm, down(b).y_nm - down(a).y_nm);
    for (dx, dy) in [(0, 2_540_000), gap] {
        let outcomes: Vec<_> = (0..3)
            .map(|path| {
                // Each path starts from the same snapshot and revision in its own session.
                let mut s = Session::default();
                s.open_snapshot(base.clone());
                let (revision, undo) = (s.revision(), s.undo.len());
                let mv = params(&s, json!({"vias":[via]}), dx, dy);
                let result = match path {
                    0 => s.move_board_items(&mv),
                    1 => s.prepare_copper_edit(MOVE_ITEMS, &mv).and_then(|mut job| {
                        while !job.step(64) {}
                        let prepared = job.take_result()?.unwrap_or_else(|| panic!("no prepared move"));
                        s.commit_copper_edit(prepared).map(|_| ())
                    }),
                    _ => s.apply(MOVE_ITEMS, &mv).map(|_| ()),
                };
                let documents = encode_documents(s.snapshot().unwrap_or_else(|| panic!("missing project"))).unwrap_or_else(|e| panic!("{e}"));
                (result.map_err(|error| error.to_string()), s.revision() - revision, s.undo.len() - undo, documents)
            })
            .collect();
        assert!(
            outcomes.iter().all(|outcome| *outcome == outcomes[0]),
            "paths disagree for ({dx}, {dy}): {:?}",
            outcomes.iter().map(|o| (&o.0, o.1, o.2)).collect::<Vec<_>>()
        );
        let (result, revisions, undo, documents) = &outcomes[0];
        if (dx, dy) == gap {
            assert!(result.as_ref().is_err_and(|message| message.contains("connect nets")), "{result:?}");
            assert_eq!((*revisions, *undo), (0, 0), "a refused move publishes nothing");
            assert_eq!(*documents, original);
        } else {
            assert_eq!(*result, Ok(()));
            assert_eq!((*revisions, *undo), (1, 1), "one move is one edit and one undo entry");
            assert_ne!(*documents, original);
        }
    }
}

/// Each remaining refusal of the reshape leaves the project untouched. A junction asked to follow
/// a pivoting leg and a moving via at once has no single answer; a selected leg's end held by
/// the middle of an unselected rail cannot follow the via or pad that moves under it.
#[test]
fn conflicting_junctions_and_held_ends_refuse_the_whole_step() {
    let via = |s: &mut Session, at: Point| {
        edit(s, ADD_VIA, json!({"at":at,"via_diameter_nm":DEFAULT_VIA_DIAMETER_NM,"via_drill_nm":DEFAULT_VIA_DRILL_NM}));
        view(s).vias().iter().find(|v| v.at == at).unwrap_or_else(|| panic!("missing via")).id
    };
    let track = |s: &Session, from: Point, to: Point| {
        view(s).tracks().iter().find(|t| [(from, to), (to, from)].contains(&(t.start, t.end))).unwrap_or_else(|| panic!("missing track")).id
    };
    let (rail_top, rail_bottom, held, free) =
        (p(30_000_000, 30_000_000), p(30_000_000, 40_000_000), p(30_000_000, 35_000_000), p(40_000_000, 35_000_000));

    // The leg pivots about its held end, so its middle asks the junction for half the step,
    // while a via there asks for all of it.
    let (mut s, layer) = fixture();
    edit(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":100_000,"points":[rail_top,rail_bottom]}));
    edit(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":100_000,"points":[held,free]}));
    let junction = p(35_000_000, 35_000_000);
    edit(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":100_000,"points":[junction,p(35_000_000,45_000_000)]}));
    let leg = track(&s, held, free);
    let v = via(&mut s, junction);
    let mv = params(&s, json!({"tracks":[leg],"vias":[v]}), 0, 254_000);
    let message = refused(&mut s, &mv);
    assert!(message.contains("two different ways"), "{message}");

    // The held end of the selected leg sits on a selected via.
    let (mut s, layer) = fixture();
    edit(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":100_000,"points":[rail_top,rail_bottom]}));
    edit(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":100_000,"points":[held,free]}));
    let leg = track(&s, held, free);
    let v = via(&mut s, held);
    let mv = params(&s, json!({"tracks":[leg],"vias":[v]}), 0, 254_000);
    let message = refused(&mut s, &mv);
    assert!(message.contains("cannot follow its moving via"), "{message}");

    // The held end of the selected leg sits on a pad of a selected footprint; the rail crosses
    // that pad diagonally, away from the footprint's other pad.
    let (mut s, _) = fixture();
    let footprint = view(&s).footprints().next().unwrap_or_else(|| panic!("fixture footprint missing"));
    let (id, center, other) = (footprint.id.clone(), footprint.pads[0].center, footprint.pads[1].center);
    let Some(crate::board::view::CopperLayers::Resolved { layers, .. }) = &footprint.pads[0].copper_layers else { panic!("fixture pad unresolved") };
    let pad_layer = layers[0];
    let away = if other.x_nm > center.x_nm { -1 } else { 1 };
    let (a, b) = (p(center.x_nm - away * 3_000_000, center.y_nm + 3_000_000), p(center.x_nm + away * 3_000_000, center.y_nm - 3_000_000));
    edit(&mut s, ADD_TRACKS, json!({"layer":pad_layer,"width_nm":100_000,"points":[a,b]}));
    let end = p(center.x_nm, center.y_nm - 10_000_000);
    edit(&mut s, ADD_TRACKS, json!({"layer":pad_layer,"width_nm":100_000,"points":[center,end]}));
    let leg = track(&s, center, end);
    let mv = params(&s, json!({"footprints":[id],"tracks":[leg]}), 0, -254_000);
    let message = refused(&mut s, &mv);
    assert!(message.contains("cannot follow its moving pad"), "{message}");
}

/// Two selected legs cross at their shared midpoint and pivot about opposite ends: one is held
/// at its start, the other at its end. An odd step puts that midpoint on a half-nanometre tie,
/// and both legs must round it the same way, so the stub ending there follows instead of the
/// step being refused as a junction asked to follow in two ways.
#[test]
fn opposite_pivots_round_a_shared_midpoint_the_same_way() {
    let (mut s, layer) = fixture();
    let track = |s: &Session, from: Point, to: Point| {
        view(s).tracks().iter().find(|t| (t.start, t.end) == (from, to)).unwrap_or_else(|| panic!("missing track")).id
    };
    let add = |s: &mut Session, from: Point, to: Point| edit(s, ADD_TRACKS, json!({"layer":layer,"width_nm":100_000,"points":[from,to]}));
    // The first leg is held at its start by a vertical rail, the second at its end by a horizontal one.
    add(&mut s, p(30_000_000, 30_000_000), p(30_000_000, 40_000_000));
    add(&mut s, p(32_000_000, 40_000_000), p(38_000_000, 40_000_000));
    let (first_held, first_free) = (p(30_000_000, 35_000_000), p(40_000_000, 35_000_000));
    let (second_free, second_held) = (p(35_000_000, 30_000_000), p(35_000_000, 40_000_000));
    add(&mut s, first_held, first_free);
    add(&mut s, second_free, second_held);
    let (middle, far) = (p(35_000_000, 35_000_000), p(42_000_000, 28_000_000));
    add(&mut s, middle, far);
    let (first, second, stub) = (track(&s, first_held, first_free), track(&s, second_free, second_held), track(&s, middle, far));

    let step = 254_001;
    let mv = params(&s, json!({"tracks":[first, second]}), 0, step);
    let revision = s.revision();
    let applied = s.apply(super::super::MOVE_ITEMS, &mv);
    assert!(applied.is_ok(), "{applied:?}");
    assert_eq!(s.revision(), revision + 1);
    let after = view(&s);
    let ends = |id| after.tracks().iter().find(|t| t.id == id).map(|t| (t.start, t.end)).unwrap_or_else(|| panic!("missing track"));
    assert_eq!(ends(first), (first_held, p(first_free.x_nm, first_free.y_nm + step)));
    assert_eq!(ends(second), (p(second_free.x_nm, second_free.y_nm + step), second_held));
    // Half of 254 001 nm is 127 000.5 nm, which rounds away from zero for both legs.
    assert_eq!(ends(stub), (p(middle.x_nm, middle.y_nm + 127_001), far));
}

/// Off the midpoint, too: two 32 mm legs cross 0.2 mm from their held ends, one held at its
/// start and one at its end, so the crossing moves by 1/160 of the step on both. For 254 000 nm
/// that is a 1587.5 nm tie, which both legs round away from zero in either direction, and the
/// stub ending at the crossing follows instead of the step being refused.
#[test]
fn opposite_pivots_round_an_off_center_shared_point_the_same_way_in_both_directions() {
    for step in [254_000, -254_000] {
        let (mut s, layer) = fixture();
        let track = |s: &Session, from: Point, to: Point| {
            view(s).tracks().iter().find(|t| (t.start, t.end) == (from, to)).unwrap_or_else(|| panic!("missing track")).id
        };
        let add = |s: &mut Session, from: Point, to: Point| edit(s, ADD_TRACKS, json!({"layer":layer,"width_nm":100_000,"points":[from,to]}));
        // A vertical rail holds the first leg's start; a horizontal rail holds the second leg's end.
        add(&mut s, p(30_000_000, 25_000_000), p(30_000_000, 45_000_000));
        add(&mut s, p(20_000_000, 35_200_000), p(31_000_000, 35_200_000));
        let (first_held, first_free) = (p(30_000_000, 35_000_000), p(62_000_000, 35_000_000));
        let (second_free, second_held) = (p(30_200_000, 3_200_000), p(30_200_000, 35_200_000));
        add(&mut s, first_held, first_free);
        add(&mut s, second_free, second_held);
        let (crossing, far) = (p(30_200_000, 35_000_000), p(37_200_000, 28_000_000));
        add(&mut s, crossing, far);
        let (first, second, stub) = (track(&s, first_held, first_free), track(&s, second_free, second_held), track(&s, crossing, far));

        let mv = params(&s, json!({"tracks":[first, second]}), 0, step);
        let revision = s.revision();
        let applied = s.apply(super::super::MOVE_ITEMS, &mv);
        assert!(applied.is_ok(), "{step}: {applied:?}");
        assert_eq!(s.revision(), revision + 1);
        let after = view(&s);
        let ends = |id| after.tracks().iter().find(|t| t.id == id).map(|t| (t.start, t.end)).unwrap_or_else(|| panic!("missing track"));
        assert_eq!(ends(first), (first_held, p(first_free.x_nm, first_free.y_nm + step)));
        assert_eq!(ends(second), (p(second_free.x_nm, second_free.y_nm + step), second_held));
        let tie = if step > 0 { 1_588 } else { -1_588 };
        assert_eq!(ends(stub), (p(crossing.x_nm, crossing.y_nm + tie), far), "{step}");
    }
}

/// Encode the displayed source paths with the shared command's reshape parameters.
fn reshape_rows(paths: &[Replacement]) -> Vec<Value> {
    paths
        .iter()
        .map(|path| {
            let [start, bends @ .., end] = path.points.as_slice() else { panic!("expected a source path") };
            json!({"track":path.track,"start":start,"end":end,"bends":bends})
        })
        .collect()
}

/// A fixed via keeps its center while a swept diagonal meets the translated
/// pickup and rejoins the original stationary continuation through an octilinear path.
#[test]
fn local_drag_keeps_the_pickup_with_one_fixed_end_and_two_neighbor_legs() {
    let (mut s, layer) = fixture();
    let (via, joint, far, remote) = (p(30_000_000, 30_000_000), p(36_000_000, 36_000_000), p(40_000_000, 36_000_000), p(44_000_000, 40_000_000));
    edit(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":250_000,"points":[via,joint,far,remote]}));
    edit(&mut s, ADD_VIA, json!({"at":via,"via_diameter_nm":DEFAULT_VIA_DIAMETER_NM,"via_drill_nm":DEFAULT_VIA_DRILL_NM}));
    let board = view(&s);
    let id = |start, end| board.tracks().iter().find(|t| [t.start, t.end] == [start, end]).expect("fixture track").id;
    let (primary, follower, continuation) = (id(via, joint), id(joint, far), id(far, remote));
    let drag = TrackDrag::capture(board, &BTreeSet::from([primary]), primary).unwrap();
    let pick = p(32_000_000, 32_000_000);

    for offset in [2_000_000, 5_000_000] {
        let paths = drag.paths_at((0, offset), false, pick).unwrap();
        let wanted = p(pick.x_nm, pick.y_nm + offset);
        assert_eq!(paths.iter().map(|path| path.track).collect::<Vec<_>>(), [primary, follower]);
        assert!(paths.iter().all(|path| path.track != continuation));
        let [bend, follow] = paths.as_slice() else { panic!("expected two source paths") };
        assert_eq!(bend.points.first(), Some(&via));
        assert_eq!(bend.points.last(), follow.points.first());
        assert_eq!(follow.points.last(), Some(&far));
        assert!(bend.points.windows(2).any(|pair| {
            pair[0].x_nm <= wanted.x_nm
                && wanted.x_nm <= pair[1].x_nm
                && wanted.x_nm - pair[0].x_nm == wanted.y_nm - pair[0].y_nm
                && pair[1].x_nm - pair[0].x_nm == pair[1].y_nm - pair[0].y_nm
        }));
        assert!(paths.iter().flat_map(|path| path.points.windows(2)).all(|pair| Posture::Diagonal.allows(pair[0], pair[1])));
    }

    // In this direction both the anchored source and its follower need a return.
    let paths = drag.paths_at((0, -5_000_000), false, pick).unwrap();
    assert!(paths.iter().all(|path| path.points.len() > 2));
    let rows = reshape_rows(&paths);
    let via_id = board.vias()[0].id;
    let revision = s.revision();
    let original = s.snapshot().unwrap();
    let bytes = crate::persistence::encode_documents(original.clone()).unwrap();
    let mut job = s
        .prepare_copper_edit(crate::RESHAPE_TRACKS, &json!({"board":board.target.board,"mode":"shove","tracks":rows,"expected_revision":revision}))
        .unwrap();
    for _ in 0..10_000 {
        if job.step(256) {
            break;
        }
    }
    let prepared = job.take_result().unwrap_or_else(|e| panic!("shove refused {paths:?}: {e:?}")).expect("shove preparation finished");
    assert!(Arc::ptr_eq(&original, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), revision);
    s.commit_copper_edit(prepared).unwrap();
    assert_eq!(s.revision(), revision + 1);

    let board = view(&s);
    assert_eq!(board.vias()[0].at, via);
    let copper = board.copper().unwrap();
    let island = copper.vias[&via_id];
    for path in &paths {
        for pair in path.points.windows(2) {
            let leg = board.tracks().iter().find(|track| [track.start, track.end] == pair).expect("published each preview leg");
            assert_eq!(copper.tracks[&leg.id], island);
        }
    }
    let stationary = board.tracks().iter().find(|track| track.id == continuation).unwrap();
    assert_eq!([stationary.start, stationary.end], [far, remote]);
    assert_eq!(copper.tracks[&continuation], island);
    edit(&mut s, "edit.undo", json!({}));
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
}

/// Dragging past a short follower's far joint trades its shrinking leg for an
/// elbow while the farther continuation stays fixed.
#[test]
fn local_drag_changes_corners_past_the_neighbor_joint() {
    let (mut s, layer) = fixture();
    let (far, joint, tail, remote) = (p(27_000_000, 30_000_000), p(30_000_000, 30_000_000), p(40_000_000, 40_000_000), p(23_000_000, 34_000_000));
    edit(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":100_000,"points":[remote,far,joint,tail]}));
    let board = view(&s);
    let primary = board.tracks().iter().find(|t| t.start == joint && t.end == tail).unwrap().id;
    let drag = TrackDrag::capture(board, &BTreeSet::from([primary]), primary).unwrap();
    let pick = p(35_000_000, 35_000_000);

    let near = drag.paths_at((0, 2_000_000), false, pick).unwrap();
    assert_eq!(near[0].points[0], p(28_000_000, 30_000_000));
    assert_eq!(near[1].points, [far, near[0].points[0]]);

    let past = drag.paths_at((0, 4_000_000), false, pick).unwrap();
    assert_eq!(past[0].points[0], p(30_000_000, 34_000_000));
    assert_eq!(past[1].points.len(), 3);
    assert_eq!(past[1].points.first(), Some(&far));
    assert_eq!(past[1].points.last(), past[0].points.first());
    assert!(past.iter().flat_map(|path| path.points.windows(2)).all(|pair| Posture::Diagonal.allows(pair[0], pair[1])));
}

/// Dragging a deliberately oblique source preserves its straight geometry.
#[test]
fn local_drag_keeps_an_intentional_any_angle_pickup() {
    let (mut s, layer) = fixture();
    let (a, b) = (p(30_000_000, 30_000_000), p(33_000_000, 36_000_000));
    edit(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":100_000,"points":[a,b]}));
    let board = view(&s);
    let primary = board.tracks()[0].id;
    let drag = TrackDrag::capture(board, &BTreeSet::from([primary]), primary).unwrap();
    let paths = drag.paths_at((0, 2_000_000), false, a).unwrap();
    assert_eq!(paths[0].points, [p(30_000_000, 32_000_000), p(33_000_000, 38_000_000)]);
}

/// A diagonal between a horizontal and an oblique leg keeps its pickup while
/// the horizontal joint slides and the oblique remote bearing stays in place.
#[test]
fn local_drag_slides_with_a_mixed_angle_follower() {
    let (mut s, layer) = fixture();
    let (left, a, b, right) = (p(24_000_000, 30_000_000), p(30_000_000, 30_000_000), p(36_000_000, 36_000_000), p(33_000_000, 42_000_000));
    edit(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":250_000,"points":[left,a,b,right]}));
    let board = view(&s);
    let id = |start, end| board.tracks().iter().find(|t| [t.start, t.end] == [start, end]).unwrap().id;
    let primary = id(a, b);
    let drag = TrackDrag::capture(board, &BTreeSet::from([primary]), primary).unwrap();
    let pick = p(33_000_000, 33_000_000);
    let paths_at = |dy| drag.paths_at((0, dy), false, pick).unwrap();
    let forward = paths_at(2_000_000);
    assert!(paths_at(0).is_empty(), "returning to pickup needs no edit");
    assert_eq!(paths_at(2_000_000), forward, "preview uses the same captured geometry");
    for (dy, paths) in [(2_000_000, forward.clone()), (-2_000_000, paths_at(-2_000_000))] {
        let [start, end] = paths[0].points.as_slice() else { panic!("expected the sliding diagonal span") };
        assert_eq!(*start, p(a.x_nm - dy, a.y_nm));
        let wanted = p(pick.x_nm, pick.y_nm + dy);
        assert!((start.x_nm..=end.x_nm).contains(&wanted.x_nm) && on_drag_line(*start, *end, wanted));
        let horizontal = paths.iter().find(|path| path.track == id(left, a)).unwrap();
        assert_eq!(horizontal.points, [left, *start]);
        let oblique = paths.iter().find(|path| path.track == id(b, right)).unwrap();
        assert_eq!(oblique.points.first(), Some(end));
        assert_eq!(oblique.points.last(), Some(&right));
        let bearing = oblique.points[oblique.points.len() - 2];
        assert_ne!(bearing, right);
        assert!(on_drag_line(b, right, bearing));
        assert!(!Posture::Diagonal.allows(bearing, right));
    }

    let integral = paths_at(3_000_000);
    let oblique = integral.iter().find(|path| path.track == id(b, right)).unwrap();
    assert_eq!(oblique.points, [p(35_000_000, 38_000_000), right]);

    let target = board.target.board;
    let revision = s.revision();
    let before = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    edit(&mut s, crate::RESHAPE_TRACKS, json!({"board":target,"mode":"shove","tracks":reshape_rows(&forward)}));
    assert_eq!(s.revision(), revision + 1);
    let board = view(&s);
    let copper = board.copper().unwrap();
    let island = copper.tracks[&primary];
    for pair in forward.iter().flat_map(|path| path.points.windows(2)) {
        let leg = board.tracks().iter().find(|track| [track.start, track.end] == pair).expect("published each mixed-angle preview leg");
        assert_eq!(copper.tracks[&leg.id], island);
    }
    edit(&mut s, "edit.undo", json!({}));
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// A compound selection translates as a group while its single unselected
/// octilinear follower adds a return to the fixed far end.
#[test]
fn local_drag_keeps_a_compound_selection_and_reroutes_its_boundary() {
    let (mut s, layer) = fixture();
    let (far, a, b, c) = (p(27_000_000, 30_000_000), p(30_000_000, 30_000_000), p(35_000_000, 30_000_000), p(40_000_000, 35_000_000));
    edit(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":100_000,"points":[far,a,b,c]}));
    let board = view(&s);
    let id = |start, end| board.tracks().iter().find(|t| [t.start, t.end] == [start, end]).unwrap().id;
    let (primary, other, follower) = (id(a, b), id(b, c), id(far, a));
    let geometry = TrackDrag::capture(board, &BTreeSet::from([primary, other]), primary).unwrap();
    let paths = geometry.paths_at((0, 2_000_000), false, p(32_000_000, 30_000_000)).unwrap();
    assert_eq!(paths.iter().map(|row| row.track).collect::<Vec<_>>(), [primary, other, follower]);
    assert_eq!(paths[0].points, [p(30_000_000, 32_000_000), p(35_000_000, 32_000_000)]);
    assert_eq!(paths[1].points, [paths[0].points[1], p(40_000_000, 37_000_000)]);
    assert_eq!(paths[2].points.len(), 3);
    assert_eq!(paths[2].points.first(), Some(&far));
    assert_eq!(paths[2].points.last(), paths[0].points.first());
    assert!(paths[2].points.windows(2).all(|pair| Posture::Diagonal.allows(pair[0], pair[1])));
}

/// A horizontal drag beside a fixed obstacle must not preserve a temporary
/// return shoulder when the attained lane joins the original fixed via directly.
#[test]
fn local_drag_shove_trims_a_fixed_via_return_dip() {
    use crate::board::track::preparation::ShoveCursor;

    let (mut s, layer) = fixture();
    let (via, left, right, terminal) = (p(30_000_000, 30_000_000), p(30_109_708, 30_109_708), p(32_962_037, 30_109_708), p(33_792_037, 30_939_708));
    edit(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":250_000,"points":[via,left,right,terminal]}));
    for at in [via, terminal] {
        edit(&mut s, ADD_VIA, json!({"at":at,"via_diameter_nm":800_000,"via_drill_nm":400_000}));
    }
    let (rail_from, rail_to) = (p(30_825_000, 30_680_000), p(32_500_000, 30_680_000));
    edit(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":250_000,"points":[rail_from,rail_to]}));
    let board = view(&s);
    let id = |start, end| board.tracks().iter().find(|t| [t.start, t.end] == [start, end]).unwrap().id;
    let (primary, rail, target) = (id(left, right), id(rail_from, rail_to), board.target);
    edit(&mut s, SET_COPPER_LOCKED, json!({"board":target.board,"tracks":[rail],"locked":true}));

    let board = view(&s);
    let geometry = Arc::new(TrackDrag::capture(board, &BTreeSet::from([primary]), primary).unwrap());
    let pickup = p(31_650_000, left.y_nm);
    let offset = (0, 220_000);
    let paths = geometry.paths_at(offset, false, pickup).unwrap();
    let shoulder = p(left.x_nm + 220_000, left.y_nm + 220_000);
    assert!(paths[0].points.contains(&shoulder));
    let revision = s.revision();
    let bytes = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let context = s.copper_preparation(target).unwrap();
    let cursor = ShoveCursor { geometry, pickup, slide: false, target: offset, previous_clear: (0, 0), pixel_nm: 10_000 };
    let params = json!({"board":target.board,"mode":"shove","tracks":reshape_rows(&paths),"expected_revision":revision});
    let mut job = s.prepare_shove_cursor_with(&context, &params, cursor).unwrap();
    for _ in 0..10_000 {
        if job.step(256) {
            break;
        }
    }
    let prepared = job.take_result().expect("interactive Shove should reach the stitched lane").expect("Shove preparation finished");
    assert!(prepared.shove_landing().is_none(), "the requested offset should pass without cursor retreat");
    let reshaped = prepared.drag_replacements().iter().find(|path| path.track == primary).expect("prepared primary return");
    assert!(!reshaped.points.contains(&shoulder), "the preview should omit the return dip");
    assert_eq!(s.revision(), revision);
    s.commit_copper_edit(prepared).unwrap();
    assert_eq!(s.revision(), revision + 1);

    let board = view(&s);
    let copper = board.copper().unwrap();
    let island = copper.tracks[&primary];
    for at in [via, terminal] {
        let contact = board.vias().iter().find(|via| via.at == at).expect("fixed via");
        assert_eq!(copper.vias[&contact.id], island);
    }
    assert_eq!(board.tracks().iter().find(|track| track.id == rail).map(|track| [track.start, track.end]), Some([rail_from, rail_to]));
    assert!(!board.tracks().iter().any(|track| [track.start, track.end].contains(&shoulder)), "the blocked-via return's shoulder should be gone");
    let query = s.clearance_query_with_rules(target, &json!({})).unwrap();
    assert!(!query.exhaustive_pairs().decisions.iter().any(|d| d.clearance_violation || d.conflicting_nets));
    edit(&mut s, "edit.undo", json!({}));
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
}
