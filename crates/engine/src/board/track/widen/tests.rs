//! Widening necked sections through the shared command, on boards built with production commands.
use super::*;
use crate::{
    board::{
        power::tests::command::drop_command::net_pads,
        track::tests::{copper_layers, routed_fixture, view},
    },
    persistence::encode_documents,
};

const MM: i64 = 1_000_000;
/// The neck's width: narrower than the net's 1 mm preferred width.
const NECK_NM: i64 = 400_000;

/// Run one command at the current revision.
fn run(s: &mut Session, command: &str, mut params: Value) -> Value {
    params["expected_revision"] = json!(s.revision());
    s.execute(command, &params).unwrap_or_else(|error| panic!("{command}: {error}"))
}

/// Preview the sections of `scope` (`tracks` or `target`) and return the report.
fn preview(s: &mut Session, mut scope: Value) -> Value {
    scope["dry_run"] = json!(true);
    run(s, WIDEN_NECKS, scope)["widen_necks"].clone()
}

/// The number of copper pairs that break the board's clearance or join two nets.
fn conflicts(s: &Session) -> usize {
    let project = s.project().unwrap();
    let query = s.clearance_query_with_rules(project.board_target().unwrap(), &json!({})).unwrap();
    query.pairs().decisions.iter().filter(|decision| decision.clearance_violation || decision.conflicting_nets).count()
}

/// The current width of a track.
fn width(s: &Session, id: Uuid) -> i64 {
    view(s).tracks().iter().find(|track| track.id == id).unwrap().width_nm
}

/// The track between these two points.
fn track_between(s: &Session, a: Point, b: Point) -> Uuid {
    view(s).tracks().iter().find(|track| [track.start, track.end] == [a, b] || [track.end, track.start] == [a, b]).unwrap().id
}

/// The issue's board. A net whose class prefers 1.0 mm leaves a pad on a 1.0 mm leg, then runs
/// 0.4 mm wide for 5 mm between two other conductors, standing in for the pins that forced the
/// neck, and for 8 mm more in open space. The two stretches are separate segments.
struct Necked {
    s: Session,
    target: Value,
    leg: Uuid,
    neck: Uuid,
    open: Uuid,
    guards: [Uuid; 2],
}

fn necked() -> Necked {
    let mut s = routed_fixture();
    let (_, pads, target) = net_pads(&s);
    let pad = pads[0].2;
    let layer = copper_layers(&s)[0];
    let at = |dx_nm: i64, dy_nm: i64| Point { x_nm: pad.x_nm + dx_nm, y_nm: pad.y_nm + 6 * MM + dy_nm };
    let points = [pad, at(0, 0), at(5 * MM, 0), at(13 * MM, 0)];
    run(&mut s, ADD_TRACKS, json!({"layer":layer,"points":points,"segment_widths_nm":[MM, NECK_NM, NECK_NM]}));
    // Centers 0.7 mm from the neck's: 0.375 mm apart at 0.4 mm, 0.075 mm apart at 1.0 mm.
    let mut guards = [Uuid::nil(); 2];
    for (guard, side) in guards.iter_mut().zip([-1, 1]) {
        let ends = [at(MM, side * 700_000), at(4 * MM, side * 700_000)];
        run(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":DEFAULT_WIDTH_NM,"points":ends}));
        *guard = track_between(&s, ends[0], ends[1]);
    }
    run(&mut s, crate::net_classes::CREATE, json!({"name":"Wide","rules":{"preferred_track_width_nm":MM}}));
    let class = s.project().unwrap().net_classes().definitions[0].id;
    run(&mut s, crate::nets::SET_CLASSES, json!({"target":target,"classes":[class]}));
    let (leg, neck, open) =
        (track_between(&s, points[0], points[1]), track_between(&s, points[1], points[2]), track_between(&s, points[2], points[3]));
    Necked { s, target, leg, neck, open, guards }
}

/// Only the open stretch returns to 1.0 mm. The neck stays and names the conductor beside it,
/// the leg already at the preferred width is not listed, no clearance breaks, a second pass
/// changes nothing and one Undo restores the board.
#[test]
fn only_the_open_stretch_widens() {
    let Necked { mut s, target, leg, neck, open, guards } = necked();
    let before = conflicts(&s);
    let revision = s.revision();

    let report = preview(&mut s, json!({"target":target}));
    assert_eq!(s.revision(), revision, "a preview is not an edit");
    assert_eq!((&report["dry_run"], &report["changed"], &report["skipped"]), (&json!(true), &json!(true), &json!([])), "{report}");
    assert_eq!(report["widened"], json!([open]), "{report}");
    let sections = report["sections"].as_array().unwrap();
    assert_eq!(sections.len(), 2, "{report}");
    assert!(!sections.iter().any(|section| section["track"] == json!(leg)), "a track at its preferred width is no neck");
    let row = |id: Uuid| sections.iter().find(|section| section["track"] == json!(id)).unwrap();
    let narrow = row(neck);
    assert_eq!((&narrow["widens"], &narrow["width_nm"], &narrow["preferred_width_nm"]), (&json!(false), &json!(NECK_NM), &json!(MM)));
    assert_eq!(narrow["length_nm"], 5 * MM);
    let limit = &narrow["limit"];
    assert_eq!((&limit["kind"], &limit["object_kind"], &limit["required_nm"]), (&json!("clearance"), &json!("track"), &json!(200_000)), "{report}");
    assert!(guards.iter().any(|guard| limit["object"] == json!(guard.to_string())), "{report}");
    assert!(limit["gap_nm"].as_i64().unwrap() < 200_000, "{report}");
    let wide = row(open);
    assert_eq!((&wide["widens"], &wide["length_nm"], &wide["limit"]), (&json!(true), &json!(8 * MM), &Value::Null));

    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let applied = run(&mut s, WIDEN_NECKS, json!({"tracks":report["widened"]}))["widen_necks"].clone();
    assert_eq!(s.revision(), revision + 1, "one edit");
    assert_eq!((&applied["changed"], &applied["widened"]), (&json!(true), &json!([open])));
    assert_eq!((width(&s, open), width(&s, neck), width(&s, leg)), (MM, NECK_NM, MM));
    assert_eq!(conflicts(&s), before, "the wider copper keeps every clearance");

    let again = preview(&mut s, json!({"target":target}));
    assert_eq!((&again["changed"], &again["widened"]), (&json!(false), &json!([])), "{again}");
    assert_eq!(again["sections"].as_array().unwrap().len(), 1, "only the neck is left: {again}");
    let repeat = run(&mut s, WIDEN_NECKS, json!({"tracks":[open]}))["widen_necks"].clone();
    assert_eq!((&repeat["changed"], s.revision()), (&json!(false), revision + 1), "a second pass changes nothing");

    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
    assert_eq!(width(&s, open), NECK_NM);
}

/// A preview of the whole board finds the same sections as the net's.
#[test]
fn the_whole_board_is_previewed_without_a_scope() {
    let Necked { mut s, target, open, .. } = necked();
    let board = preview(&mut s, json!({}));
    let net = preview(&mut s, json!({"target":target}));
    assert_eq!((&board["sections"], &board["widened"]), (&net["sections"], &json!([open])));
}

/// Applying with the preview's revision after another edit is refused and changes nothing.
#[test]
fn a_stale_preview_is_refused() {
    let Necked { mut s, target, open, guards, .. } = necked();
    let reviewed = s.revision();
    assert_eq!(preview(&mut s, json!({"target":target}))["widened"], json!([open]));
    let board = s.project().unwrap().board_target().unwrap().board;
    run(&mut s, crate::SET_COPPER_LOCKED, json!({"board":board,"tracks":[guards[0]],"locked":true}));
    let revision = s.revision();
    let error = s.execute(WIDEN_NECKS, &json!({"tracks":[open],"expected_revision":reviewed})).unwrap_err();
    assert!(matches!(error, CommandError::StaleRevision { .. }), "{error}");
    assert_eq!((s.revision(), width(&s, open)), (revision, NECK_NM));
}

/// A selection that no longer fits is refused as a whole, naming the track; nothing changes.
#[test]
fn a_selection_that_no_longer_fits_is_refused() {
    let Necked { mut s, target, open, .. } = necked();
    assert_eq!(preview(&mut s, json!({"target":target}))["widened"], json!([open]));
    // New copper 0.7 mm beside the open stretch.
    let open_track = view(&s).tracks().iter().find(|track| track.id == open).unwrap().clone();
    let shift = |at: Point| Point { x_nm: at.x_nm, y_nm: at.y_nm + 700_000 };
    let layer = open_track.layer;
    run(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":DEFAULT_WIDTH_NM,"points":[shift(open_track.start), shift(open_track.end)]}));
    let revision = s.revision();
    let error = s.execute(WIDEN_NECKS, &json!({"tracks":[open],"expected_revision":revision})).unwrap_err();
    assert!(matches!(&error, CommandError::InvalidParams(message) if message.contains(&open.to_string())), "{error}");
    assert_eq!((s.revision(), width(&s, open)), (revision, NECK_NM));
}

/// A locked neck is reported and kept, and applying it is refused.
#[test]
fn a_locked_track_is_skipped() {
    let Necked { mut s, target, neck, open, .. } = necked();
    let board = s.project().unwrap().board_target().unwrap().board;
    run(&mut s, crate::SET_COPPER_LOCKED, json!({"board":board,"tracks":[open],"locked":true}));
    let report = preview(&mut s, json!({"target":target}));
    assert_eq!(report["skipped"], json!([{"reason":"locked","tracks":[open]}]), "{report}");
    assert_eq!(report["sections"].as_array().unwrap().iter().map(|section| section["track"].clone()).collect::<Vec<_>>(), vec![json!(neck)]);
    assert_eq!(report["changed"], false);
    let revision = s.revision();
    assert!(s.execute(WIDEN_NECKS, &json!({"tracks":[open],"expected_revision":revision})).is_err());
    assert_eq!((s.revision(), width(&s, open)), (revision, NECK_NM));
}

/// Applying needs the reviewed tracks; `tracks` and `target` exclude each other.
#[test]
fn applying_needs_the_reviewed_tracks() {
    let Necked { mut s, target, open, .. } = necked();
    let revision = s.revision();
    for params in [json!({"target":target}), json!({}), json!({"tracks":[open],"target":target,"dry_run":true})] {
        let mut params = params;
        params["expected_revision"] = json!(revision);
        let error = s.execute(WIDEN_NECKS, &params).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(_)), "{params}: {error}");
    }
    assert_eq!(s.revision(), revision);
}

/// Zone connectivity counts a merge as a change: two islands that become one, as when a widened
/// track reaches a separate zone of its own net, are refused like a connection that comes apart.
#[test]
fn islands_that_merge_are_not_the_same_islands() {
    let copper = |pads: &[(&str, usize)], vias: &[(Uuid, usize)]| Copper {
        pads: pads.iter().map(|&(pad, island)| (("footprint-1".to_owned(), pad.to_owned()), island)).collect(),
        tracks: BTreeMap::new(),
        vias: vias.iter().copied().collect(),
        arcs: BTreeMap::new(),
    };
    let via = Uuid::from_u128(7);
    let before = copper(&[("1", 0), ("2", 1)], &[(via, 1)]);
    assert!(same_islands(&before, &copper(&[("1", 4), ("2", 9)], &[(via, 9)])), "renumbered islands are the same");
    assert!(!same_islands(&before, &copper(&[("1", 4), ("2", 4)], &[(via, 4)])), "two islands joined");
    assert!(!same_islands(&before, &copper(&[("1", 4), ("2", 9)], &[(via, 5)])), "an island split");
    assert!(!same_islands(&before, &copper(&[("1", 4)], &[(via, 9)])), "a pad lost");
}

/// A section that a zone keeps narrow no longer blocks its neighbour. Along the open stretch A
/// (0.4 mm, 1.0 mm preferred) a zone of A's own net starts 0.3 mm above A's centerline and holds a
/// via of that net, so the zone is an island apart from A's pad. Narrow, A stays 0.1 mm short of
/// the zone; at 1.0 mm it reaches 0.2 mm into it and would join the via to the pad, so the zone
/// check keeps A narrow. Track B, of another net in the same class and ending on a via of that
/// net, runs parallel 1.05 mm below A, far from the zone: at 1.0 mm it keeps 0.35 mm from narrow A
/// but only 0.05 mm from widened A, under the 0.2 mm clearance. Seeded IDs make B's ID sort
/// after A's, so the mutual check takes A first and would hold B back for A's sake; B must still
/// widen once A is known to stay narrow.
#[test]
fn a_section_held_by_a_zone_does_not_block_its_neighbour() {
    use crate::board::zones::{ADD_ZONE, Connection, Options};
    // Seeded IDs fix the order in which the mutual check visits the two tracks.
    let _ids = crate::id_entropy::SeededScope::new(&[b"widen: zone-held neighbour"]);
    let Necked { mut s, target, open, .. } = necked();
    crate::board::drc::tests::outline_square(&mut s, -100, -100, 250);
    let (membership, _, _) = net_pads(&s);
    let layer = copper_layers(&s)[0];
    let base = view(&s).tracks().iter().find(|track| track.id == open).unwrap().start;
    let at = |dx_nm: i64, dy_nm: i64| Point { x_nm: base.x_nm + dx_nm, y_nm: base.y_nm + dy_nm };

    let outline = [at(MM, 300_000), at(7 * MM, 300_000), at(7 * MM, 4 * MM), at(MM, 4 * MM)];
    let options = Options { connection: Connection::Solid, ..Options::default() };
    run(&mut s, ADD_ZONE, json!({"layer":layer,"target":target,"points":outline,"options":options}));
    run(&mut s, crate::ADD_VIA, json!({"at":at(4 * MM, 2_500_000),"target":target,"via_diameter_nm":600_000,"via_drill_nm":300_000}));

    let pad = view(&s)
        .footprints()
        .find_map(|placed| {
            let pad = placed.pads.iter().find(|pad| pad.net_membership.is_some_and(|net| net != membership))?;
            Some(format!("{}:{}", placed.id, pad.number))
        })
        .unwrap();
    let other = json!(view(&s).net_class_target_for_copper(&pad).unwrap().unwrap());
    let class = s.project().unwrap().net_classes().definitions[0].id;
    run(&mut s, crate::nets::SET_CLASSES, json!({"target":other,"classes":[class]}));
    let ends = [at(2 * MM, -1_050_000), at(11 * MM, -1_050_000)];
    run(&mut s, crate::ADD_VIA, json!({"at":ends[1],"target":other,"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    run(&mut s, ADD_TRACKS, json!({"layer":layer,"width_nm":NECK_NM,"points":ends}));
    let neighbour = track_between(&s, ends[0], ends[1]);
    assert!(neighbour > open, "the seed gives the neighbour an ID after the stretch beside the zone");
    let before = conflicts(&s);

    let report = preview(&mut s, json!({}));
    let sections = report["sections"].as_array().unwrap();
    let row = |id: Uuid| sections.iter().find(|section| section["track"] == json!(id)).unwrap_or_else(|| panic!("{id} listed: {report}"));
    let zoned = row(open);
    assert_eq!((&zoned["widens"], &zoned["limit"]["kind"]), (&json!(false), &json!("zone_connectivity")), "{report}");
    let freed = row(neighbour);
    assert_eq!((&freed["widens"], &freed["limit"]), (&json!(true), &Value::Null), "{report}");
    assert_eq!(report["widened"], json!([neighbour]), "{report}");

    let applied = run(&mut s, WIDEN_NECKS, json!({"tracks":[neighbour]}))["widen_necks"].clone();
    assert_eq!((&applied["changed"], &applied["widened"]), (&json!(true), &json!([neighbour])), "{applied}");
    assert_eq!((width(&s, neighbour), width(&s, open)), (MM, NECK_NM));
    assert_eq!(conflicts(&s), before, "the wider neighbour keeps every clearance");
}
