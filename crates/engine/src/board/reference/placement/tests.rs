use super::*;
use crate::{
    ADD_DRAWING, ADD_VIA, SET_FOOTPRINT_REFERENCE_OFFSET, SET_FOOTPRINT_TRANSFORM, SET_VIA_PROTECTION,
    board::track::tests::{routed_fixture, view},
    persistence::encode_documents,
};
use serde_json::json;

/// The inked board box of one placement's printed reference.
fn reference_box(session: &Session, id: &str) -> Box2 {
    let footprint = view(session).footprints().find(|f| f.id == id).unwrap();
    ink(footprint.graphics.iter().filter(|graphic| graphic.reference)).unwrap()
}

/// Board boxes of every copper land of one placement.
fn pad_boxes(session: &Session, id: &str) -> Vec<Box2> {
    view(session).footprints().find(|f| f.id == id).unwrap().pads.iter().filter_map(pad_area).collect()
}

/// Footprint IDs in ascending ID order.
fn ids(session: &Session) -> Vec<String> {
    let mut ids: Vec<_> = view(session).footprint_ids().collect();
    ids.sort_by_key(|id| crate::schematic::wiring::parse_id(id, "footprint-"));
    ids
}

/// Move a placement through the shared transform command.
fn place(session: &mut Session, id: &str, x_nm: i64, y_nm: i64, rotation: u16) {
    let board = view(session).target.board;
    session
        .apply(
            SET_FOOTPRINT_TRANSFORM,
            &json!({"board":board,"footprint":id,"x_nm":x_nm,"y_nm":y_nm,"rotation":rotation,"expected_revision":session.revision()}),
        )
        .unwrap();
}

/// Run the tidy command on these footprints.
fn tidy(session: &mut Session, footprints: &[&str], include_moved: Option<bool>) -> Result<u64, CommandError> {
    let mut params = json!({"board":view(session).target.board,"footprints":footprints,"expected_revision":session.revision()});
    if let Some(include_moved) = include_moved {
        params["include_moved"] = json!(include_moved);
    }
    session.apply(TIDY_REFERENCES, &params)
}

/// Three 0402 resistors: `a` at the origin, `b` turned a quarter so its pads stand across the
/// whole of `a`'s default reference, and the third far away.
fn crowded() -> (Session, String, String) {
    let mut session = routed_fixture();
    let ids = ids(&session);
    let (a, b) = (ids[0].clone(), ids[1].clone());
    place(&mut session, &a, 0, 0, 0);
    let text = reference_box(&session, &a);
    place(&mut session, &b, (text[0] + text[2]) / 2, (text[1] + text[3]) / 2, 90);
    place(&mut session, &ids[2], 20_000_000, 20_000_000, 0);
    assert!(pad_boxes(&session, &b).iter().any(|pad| overlaps(*pad, text)), "the neighbour covers the default reference");
    (session, a, b)
}

/// A neighbour's pads above the part push its reference to the next side, below, clear of every
/// pad and reference, in one undo step that leaves the neighbour alone.
#[test]
fn crowded_neighbour_moves_the_reference_below_in_one_undo_step() {
    let (mut session, a, b) = crowded();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let neighbour = reference_box(&session, &b);
    let revision = session.revision();
    tidy(&mut session, &[&a], None).unwrap();
    assert_eq!(session.revision(), revision + 1, "one edit");
    let moved = reference_box(&session, &a);
    let gap = view(&session).silkscreen().pad_clearance_nm;
    assert!(moved[1] > 0, "the reference now sits below the part: {moved:?}");
    for pad in pad_boxes(&session, &a).into_iter().chain(pad_boxes(&session, &b)) {
        assert!(!overlaps(moved, inflate(pad, gap)), "clear of every pad");
    }
    assert!(!overlaps(moved, neighbour), "clear of the neighbour's reference");
    assert_eq!(reference_box(&session, &b), neighbour, "an unrequested reference stays");
    let placement = session.project().unwrap().board.placement(parse(&a)).unwrap().clone();
    assert!(placement.reference_offset.is_some());
    assert_eq!(placement.x_nm, 0, "the package does not move");

    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before, "one Undo restores the board");
}

/// Add a 0.6 mm via centred on `at` with this protection.
fn add_via(session: &mut Session, at: (i64, i64), protection: &str) {
    let (x_nm, y_nm) = at;
    let revision = session.revision();
    let params = json!({"at":{"x_nm":x_nm,"y_nm":y_nm},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":revision});
    session.apply(ADD_VIA, &params).unwrap();
    let board = view(session).target.board;
    let via = view(session).vias().iter().find(|via| via.at == Point { x_nm, y_nm }).unwrap().id;
    let revision = session.revision();
    session.apply(SET_VIA_PROTECTION, &json!({"board":board,"vias":[via],"protection":protection,"expected_revision":revision})).unwrap();
}

/// The items of every silkscreen clearance finding DRC has.
fn silk_findings(session: &Session) -> Vec<serde_json::Value> {
    let report = session.check_design(&json!({})).unwrap();
    let findings = report["violations"].as_array().unwrap().iter();
    findings.filter(|finding| finding["kind"] == "silkscreen_clearance").map(|finding| finding["items"].clone()).collect()
}

/// The centre of a box.
fn center(area: Box2) -> (i64, i64) {
    ((area[0] + area[2]) / 2, (area[1] + area[3]) / 2)
}

/// A side with an open via is not clear, so the reference goes on to the next side, where DRC
/// has no silkscreen finding (#2119).
#[test]
fn an_open_via_blocks_the_side_it_is_on() {
    let (mut session, a, _) = crowded();
    let mut free = Session::default();
    free.open_snapshot(session.snapshot().unwrap());
    tidy(&mut free, &[&a], None).unwrap();
    let below = reference_box(&free, &a);

    add_via(&mut session, center(below), "open");
    tidy(&mut session, &[&a], None).unwrap();
    let moved = reference_box(&session, &a);
    assert_ne!(moved, below);
    assert!(moved[2] < 0, "the reference now sits left of the part: {moved:?}");
    assert_eq!(silk_findings(&session), silk_findings(&free), "the via adds no finding");
}

/// A default reference that covers an open via moves off it, on either board side. A via under
/// solder mask, or open only on the other side, leaves the reference alone, as DRC does.
#[test]
fn only_a_via_open_on_its_side_moves_a_reference() {
    for bottom in [false, true] {
        let facing = if bottom { "tented_top" } else { "tented_bottom" };
        let away = if bottom { "tented_bottom" } else { "tented_top" };
        for (protection, moves) in [("open", true), (facing, true), (away, false), ("tented", false), ("filled", false)] {
            let mut session = routed_fixture();
            let a = ids(&session)[0].clone();
            place(&mut session, &a, 0, 20_000_000, 0);
            if bottom {
                let board = view(&session).target.board;
                let params =
                    json!({"board":board,"footprint":a,"x_nm":0,"y_nm":20_000_000,"rotation":0,"side":"back","expected_revision":session.revision()});
                session.apply(SET_FOOTPRINT_TRANSFORM, &params).unwrap();
            }
            let before = reference_box(&session, &a);
            add_via(&mut session, center(before), protection);
            assert_eq!(!silk_findings(&session).is_empty(), moves, "{protection}, bottom {bottom}: DRC");
            tidy(&mut session, &[&a], None).unwrap();
            assert_eq!(reference_box(&session, &a) != before, moves, "{protection}, bottom {bottom}");
            assert!(silk_findings(&session).is_empty(), "{protection}, bottom {bottom}: DRC afterwards");
        }
    }
}

/// The same board gives the same choice whatever the request order, and running it again is a no-op.
#[test]
fn the_choice_is_deterministic_and_repeating_it_changes_nothing() {
    let (mut first, a, b) = crowded();
    let mut second = Session::default();
    second.open_snapshot(first.snapshot().unwrap());
    tidy(&mut first, &[&a, &b], None).unwrap();
    tidy(&mut second, &[&b, &a], None).unwrap();
    let saved = encode_documents(first.snapshot().unwrap()).unwrap();
    assert_eq!(saved, encode_documents(second.snapshot().unwrap()).unwrap());
    let revision = first.revision();
    tidy(&mut first, &[&a, &b], Some(true)).unwrap();
    assert_eq!(first.revision(), revision, "clear references stay put");
    assert_eq!(encode_documents(first.snapshot().unwrap()).unwrap(), saved);
}

/// References that are already clear, and references the user moved, are left unchanged unless
/// the request includes moved ones.
#[test]
fn clear_and_user_moved_references_stay_unless_asked() {
    let mut spread = routed_fixture();
    let all = ids(&spread);
    let before = encode_documents(spread.snapshot().unwrap()).unwrap();
    let revision = spread.revision();
    tidy(&mut spread, &all.iter().map(String::as_str).collect::<Vec<_>>(), None).unwrap();
    assert_eq!(spread.revision(), revision, "no edit when every reference is clear");
    assert_eq!(encode_documents(spread.snapshot().unwrap()).unwrap(), before);

    let (mut session, a, _) = crowded();
    let board = view(&session).target.board;
    session
        .apply(
            SET_FOOTPRINT_REFERENCE_OFFSET,
            &json!({"board":board,"footprint":a,"offset":{"x_nm":10_000,"y_nm":0},"expected_revision":session.revision()}),
        )
        .unwrap();
    let revision = session.revision();
    tidy(&mut session, &[&a], None).unwrap();
    assert_eq!(session.revision(), revision, "a user-moved reference stays");
    tidy(&mut session, &[&a], Some(true)).unwrap();
    assert_eq!(session.revision(), revision + 1, "include_moved re-places it");
    assert!(reference_box(&session, &a)[1] > 0);
}

/// A board edge across the default reference blocks it like a pad; the reference moves inside.
#[test]
fn board_edge_across_the_reference_moves_it_inside() {
    let mut session = routed_fixture();
    let a = ids(&session)[0].clone();
    place(&mut session, &a, 0, 0, 0);
    let text = reference_box(&session, &a);
    place(&mut session, &a, 0, -1_000_000 - (text[1] + text[3]) / 2, 0);
    crate::board::drc::tests::outline_square(&mut session, -10, -1, 40);
    let revision = session.revision();
    tidy(&mut session, &[&a], None).unwrap();
    assert_eq!(session.revision(), revision + 1);
    let moved = reference_box(&session, &a);
    assert!(moved[1] >= -1_000_000, "inside the top edge: {moved:?}");
}

/// A footprint-owned board cutout counts as off the board, as DRC and fabrication treat it:
/// the reference does not move into a cutout where it would otherwise go.
#[test]
fn footprint_cutouts_are_off_the_board() {
    let (mut first, a, _) = crowded();
    crate::board::drc::tests::outline_square(&mut first, -10, -10, 60);
    tidy(&mut first, &[&a], None).unwrap();
    let below = reference_box(&first, &a);
    assert!(below[1] > 0, "without the cutout the reference goes below: {below:?}");

    // `a` sits at the origin unturned, so its footprint coordinates are board coordinates.
    let (mut session, a, _) = crowded();
    crate::board::drc::tests::outline_square(&mut session, -10, -10, 60);
    let ring = inflate(below, 100_000);
    let mut project = session.project().unwrap().clone();
    for definition in Arc::make_mut(&mut project.board).definitions.values_mut() {
        Arc::make_mut(definition).outline_cutouts =
            vec![[(ring[0], ring[1]), (ring[2], ring[1]), (ring[2], ring[3]), (ring[0], ring[3])].map(|(x_nm, y_nm)| Point { x_nm, y_nm }).to_vec()];
    }
    session.open_snapshot(Arc::new(project));
    assert!(view(&session).profile_drawings().is_ok(), "the cutouts are a valid profile");
    tidy(&mut session, &[&a], None).unwrap();
    assert!(!overlaps(reference_box(&session, &a), ring), "the reference stays out of the cutout");
}

/// Unknown targets and stale revisions refuse the edit without touching the board.
#[test]
fn invalid_requests_change_nothing() {
    let (mut session, a, _) = crowded();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    assert!(tidy(&mut session, &[&a, "footprint-99999"], None).is_err());
    let stale = json!({"footprints":[a],"expected_revision":session.revision() - 1});
    assert!(session.apply(TIDY_REFERENCES, &stale).is_err());
    assert!(session.apply(TIDY_REFERENCES, &json!({"footprints":[],"expected_revision":session.revision()})).is_err());
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// Undoing the footprint's quarter turns and mirroring recovers the local displacement exactly.
#[test]
fn local_delta_inverts_quarter_turns_and_mirroring() {
    let local = Point { x_nm: 300, y_nm: -700 };
    for rotation in [0, 90, 180, 270] {
        for bottom in [false, true] {
            let mirrored = if bottom { -local.x_nm } else { local.x_nm };
            let (x_nm, y_nm) = super::super::super::rotate(mirrored, local.y_nm, rotation);
            assert_eq!(local_delta(Point { x_nm, y_nm }, rotation, bottom), local, "rotation {rotation}, bottom {bottom}");
        }
    }
}

/// An outline edge that passes through a box blocks it; one that only touches it does not.
#[test]
fn edge_crossing_ignores_touching() {
    let area = [0, 0, 10, 10];
    assert!(crosses(area, Point { x_nm: -5, y_nm: 5 }, Point { x_nm: 15, y_nm: 5 }));
    assert!(!crosses(area, Point { x_nm: -5, y_nm: 10 }, Point { x_nm: 15, y_nm: 10 }));
    assert!(!crosses(area, Point { x_nm: 20, y_nm: 0 }, Point { x_nm: 20, y_nm: 10 }));
}

/// Add one Board Outline drawing through the shared drawing command, in millimetres.
fn outline_path(session: &mut Session, corners: &[(i64, i64)], closed: bool) {
    let layer = view(session).layers().into_iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id;
    let points: Vec<Point> = corners.iter().map(|&(x, y)| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 }).collect();
    session.apply(ADD_DRAWING, &json!({"layer":layer,"points":points,"closed":closed,"expected_revision":session.revision()})).unwrap();
}

/// A box in a concave notch of the outline crosses no edge and lies within the outline's bounds,
/// yet is off the board; boxes on the board, including one touching an edge, stay clear.
#[test]
fn a_concave_notch_is_off_the_board() {
    let mut session = routed_fixture();
    outline_path(&mut session, &[(0, 0), (10, 0), (10, 10), (6, 10), (6, 4), (0, 4)], true);
    let board = view(&session);
    let edge_bounds = board.outline_bounds().map(|(min, max)| [min.x_nm, min.y_nm, max.x_nm, max.y_nm]);
    let scene = Scene { obstacles: Vec::new(), edge_bounds, outline: board.outline_edges(), gap: 0 };
    let mm = |b: Box2| b.map(|v| v * 1_000_000);
    assert!(!scene.clear("footprint-1", false, mm([1, 6, 3, 8])), "the notch is outside");
    assert!(scene.clear("footprint-1", false, mm([7, 6, 9, 8])));
    assert!(scene.clear("footprint-1", false, mm([1, 1, 3, 3])));
    assert!(scene.clear("footprint-1", false, mm([6, 5, 8, 7])), "touching the notch edge is allowed");
}

/// A curved Board Outline edge blocks a box its arc passes through even though the straight
/// chord between its ends misses the box, and leaves a box between the arc and the chord clear.
#[test]
fn a_curved_outline_edge_blocks_by_its_arc_not_its_chord() {
    let mut session = routed_fixture();
    let layer = view(&session).layers().into_iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id;
    let mm = |x: i64, y: i64| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 };
    let (start, end) = (mm(0, 10), mm(20, 10));
    let arcs = json!([{"edge":0,"center":mm(10, 10),"direction":"clockwise"}]);
    let params = json!({"layer":layer,"points":[start,end],"arcs":arcs,"closed":false,"expected_revision":session.revision()});
    session.apply(ADD_DRAWING, &params).unwrap();
    let board = view(&session);
    let (min, max) = board.outline_bounds().unwrap();
    // The half circle of radius 10 mm bulges to one side of the chord y = 10 mm.
    let up = min.y_nm < 10_000_000;
    assert!(if up { min.y_nm == 0 } else { max.y_nm == 20_000_000 }, "{min:?} {max:?}");
    let edge_bounds = Some([min.x_nm, min.y_nm, max.x_nm, max.y_nm]);
    let scene = Scene { obstacles: Vec::new(), edge_bounds, outline: board.outline_edges(), gap: 0 };
    let side = |b: Box2| if up { b.map(|v| v * 1_000_000) } else { [b[0], 20 - b[3], b[2], 20 - b[1]].map(|v| v * 1_000_000) };
    // The arc runs from y = 5.64 mm at x = 1 mm to y = 2.86 mm at x = 3 mm through this box.
    let crossed = side([1, 3, 3, 5]);
    assert!(!crosses(crossed, start, end), "the chord misses the box");
    assert!(!scene.clear("footprint-1", false, crossed), "the arc blocks the box");
    assert!(scene.clear("footprint-1", false, side([8, 6, 12, 8])), "a box between the arc and its chord stays clear");
}

/// An open Board Outline path inside a closed board does not flip which side counts as inside:
/// the reference moves below the part exactly as it does without the path.
#[test]
fn an_open_outline_path_does_not_flip_the_inside_test() {
    let (mut plain, a, _) = crowded();
    crate::board::drc::tests::outline_square(&mut plain, -10, -10, 60);
    tidy(&mut plain, &[&a], None).unwrap();
    let expected = reference_box(&plain, &a);
    assert!(expected[1] > 0, "without the path the reference goes below: {expected:?}");

    let (mut session, a, _) = crowded();
    crate::board::drc::tests::outline_square(&mut session, -10, -10, 60);
    outline_path(&mut session, &[(5, -5), (5, 5)], false);
    let revision = session.revision();
    tidy(&mut session, &[&a], None).unwrap();
    assert_eq!(session.revision(), revision + 1, "one edit");
    assert_eq!(reference_box(&session, &a), expected, "the open path leaves the choice unchanged");
}

/// Parse a footprint address used by these tests.
fn parse(id: &str) -> u64 {
    crate::schematic::wiring::parse_id(id, "footprint-").unwrap()
}
