//! Ordinary board edits beside circular tracks, and the commands that still refuse them.
use super::*;
use crate::board::{
    drc::{Fingerprint, Kind, Violation},
    movement::MOVE_ITEMS,
    power::VOLTAGE_DROP_CONTEXT,
    round_corners::ROUND_CORNERS,
    teardrop::EDIT_TEARDROPS,
    track::tests::route,
    update::{APPLY_UPDATE, PREVIEW_UPDATE},
    zones::ADD_ZONE,
};
use std::collections::BTreeMap;

/// A board point in micrometres.
fn at(x_um: i64, y_um: i64) -> Point {
    Point { x_nm: x_um * 1_000, y_nm: y_um * 1_000 }
}

/// The placed parts of [`routed_fixture`] from left to right: their IDs at x = 0, 8 and 16 mm.
fn parts(s: &Session) -> [String; 3] {
    let mut parts: Vec<_> = view(s).footprints().map(|f| (f.position.x_nm, f.id)).collect();
    parts.sort();
    parts.into_iter().map(|(_, id)| id).collect::<Vec<_>>().try_into().unwrap()
}

/// The centre of one pad.
fn pad(s: &Session, footprint: &str, number: &str) -> Point {
    view(s).footprints().find(|f| f.id == footprint).unwrap().pads.into_iter().find(|p| p.number == number).unwrap().center
}

/// A semicircle of front copper between two points of one vertical line, bulging to the right.
fn right_bulge(s: &Session, top: Point, bottom: Point) -> ArcTrack {
    assert_eq!((top.x_nm, (top.y_nm + bottom.y_nm) % 2), (bottom.x_nm, 0));
    ArcTrack {
        id: Uuid::from_u128(0xa11d),
        layer: copper_layers(s)[0],
        width_nm: 250_000,
        center: Point { x_nm: top.x_nm, y_nm: (top.y_nm + bottom.y_nm) / 2 },
        start: top,
        end: bottom,
        direction: Direction::Clockwise,
    }
}

/// Run one command at the current revision.
fn run(s: &mut Session, command: &str, mut params: Value) -> Result<u64, CommandError> {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params)
}

/// Run an edit that must be exactly one undo step and keep every arc record.
fn one_step(s: &mut Session, command: &str, params: Value) {
    let before = s.snapshot().unwrap();
    let steps = s.undo.len();
    run(s, command, params).unwrap_or_else(|error| panic!("{command}: {error}"));
    let after = s.snapshot().unwrap();
    assert_eq!(s.undo.len(), steps + 1, "{command} is one undo step");
    assert!(before.board != after.board, "{command} changes the board");
    assert_eq!(after.board.arcs, before.board.arcs, "{command} keeps the arcs");
    s.apply("edit.undo", &json!({})).unwrap();
    assert!(s.project().unwrap().board == before.board, "{command} undoes exactly");
    s.apply("edit.redo", &json!({})).unwrap();
    assert!(s.project().unwrap().board == after.board, "{command} redoes exactly");
}

/// Expect a refusal that leaves the snapshot and history alone, and return it.
fn refused(s: &mut Session, command: &str, params: Value) -> CommandError {
    let (before, revision, steps) = (s.snapshot().unwrap(), s.revision(), s.undo.len());
    let error = run(s, command, params).expect_err(command);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()), "{command}");
    assert_eq!((s.revision(), s.undo.len()), (revision, steps), "{command}");
    error
}

/// The refusal of a move that would connect two nets.
fn assert_short(error: CommandError) {
    assert!(matches!(&error, CommandError::JoinsNets { message, .. } if message.contains("would connect nets")), "{error:?}");
}

/// Pour the zones, then run the design check.
fn checked(s: &mut Session) -> (BTreeMap<Kind, usize>, Vec<Violation>, Fingerprint) {
    let board = view(s).target.board;
    s.execute(crate::REFILL_ZONES, &json!({"board":board})).unwrap();
    let report = view(s).check_design(Default::default());
    (report.counts, report.violations, report.fingerprint)
}

/// The design check must not depend on geometry cached by the session that made the edit.
fn assert_check_matches_reopened(s: &mut Session) {
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(checked(s), checked(&mut reopened));
}

/// On a board with a rounded pair, a part elsewhere moves with its track, a drawing and a zone
/// are added, a rule changes and Update PCB applies. Each is one undo step, the arcs stay as
/// they are, and the design check agrees with a saved and reopened copy after every edit.
#[test]
fn a_rounded_pair_does_not_block_other_board_edits() {
    let mut s = routed_fixture();
    let board = view(&s).target.board;
    let front = copper_layers(&s)[0];
    let layer = |s: &Session, purpose: LayerPurpose| view(s).layers().into_iter().find(|l| l.purpose == purpose).unwrap().id;
    let (outline, silk) = (layer(&s, LayerPurpose::Outline), layer(&s, LayerPurpose::Silkscreen));
    let square = |low: i64, high: i64| [at(low, low), at(high, low), at(high, high), at(low, high)];
    run(&mut s, crate::ADD_DRAWING, json!({"board":board,"layer":outline,"points":square(-20_000, 60_000),"closed":true})).unwrap();
    for lane in [[at(30_000, 30_000), at(40_000, 30_000), at(40_000, 40_000)], [at(30_000, 31_000), at(39_000, 31_000), at(39_000, 40_000)]] {
        let before: Vec<_> = view(&s).tracks().iter().map(|track| track.id).collect();
        route(&mut s, front, &lane).unwrap();
        let added: Vec<_> = view(&s).tracks().iter().map(|track| track.id).filter(|id| !before.contains(id)).collect();
        run(&mut s, ROUND_CORNERS, json!({"board":board,"tracks":added,"radius_nm":2_000_000})).unwrap();
    }
    assert_eq!(view(&s).arc_tracks().len(), 2);

    let [_, middle, _] = parts(&s);
    let (start, tail) = (pad(&s, &middle, "1"), at(7_475, 9_000));
    route(&mut s, front, &[start, tail]).unwrap();
    let stub = view(&s).tracks().iter().find(|track| track.start == start && track.end == tail).unwrap().id;

    one_step(
        &mut s,
        crate::ADD_DRAWING,
        json!({"board":board,"layer":silk,"points":[at(0, 20_000), at(5_000, 20_000)],"closed":false,"stroke_nm":150_000}),
    );
    let nets = s.project().unwrap().inspect_net_registry().unwrap();
    let net = nets["nets"].as_array().unwrap().iter().find(|row| row["name"] == "ACCEPTED").unwrap();
    let target = json!({"kind":"derived","anchor":net["anchor"]});
    one_step(&mut s, ADD_ZONE, json!({"board":board,"layer":front,"target":target,"points":square(26_000, 45_000)}));
    assert_check_matches_reopened(&mut s);

    one_step(&mut s, crate::SET_FOOTPRINT_TRANSFORM, json!({"footprint":middle,"x_nm":9_000_000,"y_nm":3_000_000,"rotation":0}));
    let carried = view(&s).tracks().iter().find(|track| track.id == stub).unwrap();
    assert_eq!((carried.start, carried.end), (pad(&s, &middle, "1"), tail), "the track end follows its pad");
    assert_check_matches_reopened(&mut s);

    let mut rules = crate::board::rules::Values::default();
    rules.clearance_nm += 10_000;
    one_step(&mut s, crate::SET_RULES, json!({"board":board,"rules":rules}));
    assert_check_matches_reopened(&mut s);

    let symbol = s.project().unwrap().symbols.last().unwrap().id();
    run(&mut s, crate::DELETE_SYMBOL, json!({"symbol":symbol})).unwrap();
    run(&mut s, PREVIEW_UPDATE, json!({"board":board})).unwrap();
    let token = s.cached_board_update().unwrap().plan_token;
    one_step(&mut s, APPLY_UPDATE, json!({"board":board,"plan_token":token}));
    assert_eq!(view(&s).footprints().count(), 2, "the update removes the deleted part");
    assert_check_matches_reopened(&mut s);
}

/// Every command that moves a part refuses when a circular track ends on one of its pads, and
/// names the part. Another part on the same board still moves.
#[test]
fn a_part_that_holds_an_arc_end_does_not_move() {
    let mut s = routed_fixture();
    let board = view(&s).target.board;
    let [left, middle, right] = parts(&s);
    let top = pad(&s, &middle, "2");
    let arc = right_bulge(&s, top, Point { y_nm: top.y_nm + 10_000_000, ..top });
    s.apply(SET_ARCS, &params(&s, &[arc])).unwrap();
    for (command, request) in [
        (crate::SET_FOOTPRINT_TRANSFORM, json!({"footprint":middle,"x_nm":9_000_000,"y_nm":2_000_000,"rotation":0})),
        (crate::SET_FOOTPRINT_TRANSFORM, json!({"footprint":middle,"x_nm":8_000_000,"y_nm":2_000_000,"rotation":0,"side":"back"})),
        (crate::SWAP_FOOTPRINTS, json!({"board":board,"footprints":[middle,right]})),
        (crate::ALIGN_FOOTPRINTS, json!({"board":board,"footprints":[middle],"reference_footprint":right,"mode":"center_x"})),
        (MOVE_ITEMS, json!({"board":board,"items":{"footprints":[middle]},"dx_nm":1_000_000,"dy_nm":0})),
    ] {
        let error = refused(&mut s, command, request);
        assert_invalid_params(error.clone(), "a circular track ends on its pad 2");
        assert!(error.to_string().contains(&middle), "{command}: {error}");
    }
    let preview = view(&s).carried_tracks(&middle, at(9_000, 2_000), 0, false).unwrap_err();
    assert!(preview.contains(&middle), "the canvas preview gives the same reason: {preview}");
    one_step(&mut s, crate::SET_FOOTPRINT_TRANSFORM, json!({"footprint":left,"x_nm":-2_000_000,"y_nm":2_000_000,"rotation":0}));
    one_step(&mut s, crate::SWAP_FOOTPRINTS, json!({"board":board,"footprints":[left,right]}));
}

/// A move is a short when a moved pad, or a track the part carries, would touch an arc of
/// another net.
#[test]
fn a_move_onto_an_arc_of_another_net_is_refused() {
    let mut s = routed_fixture();
    let front = copper_layers(&s)[0];
    let [left, middle, _] = parts(&s);
    // The arc is on ACCEPTED through the middle part's pad 2; pad 1 of the left part is not.
    let top = pad(&s, &middle, "2");
    let bottom = Point { y_nm: top.y_nm + 10_000_000, ..top };
    let arc = right_bulge(&s, top, bottom);
    s.apply(SET_ARCS, &params(&s, &[arc])).unwrap();
    let pose = |x_nm: i64, y_nm: i64| json!({"footprint":left,"x_nm":x_nm,"y_nm":y_nm,"rotation":0});

    let onto = pose(bottom.x_nm + 525_000, bottom.y_nm);
    assert_short(refused(&mut s, crate::SET_FOOTPRINT_TRANSFORM, onto));

    // Inside the semicircle the pads are clear of the arc, so the part alone may go there. With
    // a track that ends below the arc, the same move would draw that track across it.
    let inside = pose(10_000_000, 7_000_000);
    one_step(&mut s, crate::SET_FOOTPRINT_TRANSFORM, inside.clone());
    s.apply("edit.undo", &json!({})).unwrap();
    let start = pad(&s, &left, "1");
    route(&mut s, front, &[start, at(9_000, 20_000)]).unwrap();
    assert_short(refused(&mut s, crate::SET_FOOTPRINT_TRANSFORM, inside));
}

/// Exactly these commands are kept off boards with circular tracks, and each says what to do.
/// A new name here needs the reason that [`lacks_support`] asks for.
#[test]
fn commands_without_arc_support_keep_their_refusal() {
    let mut refusing: Vec<_> = crate::catalog().iter().map(|command| command.id).filter(|id| lacks_support(id)).collect();
    refusing.sort_unstable();
    assert_eq!(refusing, ["pcb.edit_teardrops", "pcb.merge_tracks", "pcb.unroute_connection", "pcb.unroute_part", "pcb.voltage_drop_context"]);

    let (mut s, arc) = fixture();
    s.apply(SET_ARCS, &params(&s, &[arc])).unwrap();
    let board = view(&s).target.board;
    let [left, middle, _] = parts(&s);
    let end = |part: &str, pad: &str| json!({"footprint":part,"pad":pad});
    let (one, two) = (Uuid::from_u128(1), Uuid::from_u128(2));
    for (command, request) in [
        (crate::MERGE_TRACKS, json!({"board":board,"tracks":[one,two]})),
        (crate::UNROUTE_CONNECTION, json!({"board":board,"from":end(&left, "2"),"to":end(&middle, "2")})),
        (crate::UNROUTE_PART, json!({"board":board,"footprint":left})),
        (VOLTAGE_DROP_CONTEXT, json!({"board":board,"track":one})),
        (EDIT_TEARDROPS, json!({"board":board,"edits":{"add":[],"remove":[one]}})),
    ] {
        // The voltage-drop context takes no revision, so each request adds its own.
        let before = s.snapshot().unwrap();
        let mut request = request;
        if command != VOLTAGE_DROP_CONTEXT {
            request["expected_revision"] = json!(s.revision());
        }
        assert_unavailable(s.execute(command, &request).expect_err(command), UNSUPPORTED);
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()), "{command}");
    }
    assert!(UNSUPPORTED.contains("replace them with straight ones"));
}

/// A part that holds a circular track cannot take it along, but it can move without its tracks.
/// The arc stays as drawn and its end is listed.
#[test]
fn a_part_that_holds_an_arc_end_moves_without_its_tracks() {
    let mut s = routed_fixture();
    let board = view(&s).target.board;
    let [_, middle, _] = parts(&s);
    let top = pad(&s, &middle, "2");
    let arc = right_bulge(&s, top, Point { y_nm: top.y_nm + 10_000_000, ..top });
    s.apply(SET_ARCS, &params(&s, std::slice::from_ref(&arc))).unwrap();
    let mut request = json!({"footprint":middle,"x_nm":8_000_000,"y_nm":-4_000_000,"rotation":0,"drag_tracks":false});
    one_step(&mut s, crate::SET_FOOTPRINT_TRANSFORM, request.clone());
    s.apply("edit.undo", &json!({})).unwrap();
    request["expected_revision"] = json!(s.revision());
    let reply = s.execute(crate::SET_FOOTPRINT_TRANSFORM, &request).unwrap();
    assert_eq!(
        reply["detached_tracks"],
        json!({"board":board,"count":1,"truncated":false,
            "ends":[{"track":arc.id,"end":"start","at":top,"footprint":middle,"pad":"2"}]})
    );
    assert_eq!(view(&s).arc_tracks(), [arc]);
}
