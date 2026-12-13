//! Existing circular copper tracks are picked, moved, turned and deleted on the real canvas
//! through the same engine commands an agent uses (#779).
use super::board_tracks::{add_track, at, layer_named, routable, tracks};
use super::*;
use pcbcraft_engine::{
    board::arc::{ArcTrack, SET_ARCS, geometry::ArcGeometry},
    persistence::encode_documents,
    schematic::Point,
};
use std::collections::BTreeSet;
use uuid::Uuid;

/// The quarter arc used by these tests: centre (5.08, 5.08) mm, radius 2.54 mm, swept clockwise
/// (Y down) from the +X end to the +Y end, well clear of the fixture's resistor pads.
fn quarter_arc(layer: &str) -> Value {
    json!({"id":Uuid::from_u128(1),"layer":layer,"width_nm":300_000,
        "center":{"x_nm":5_080_000,"y_nm":5_080_000},"start":{"x_nm":7_620_000,"y_nm":5_080_000},
        "end":{"x_nm":5_080_000,"y_nm":7_620_000},"direction":"clockwise"})
}

/// The routable fixture with one circular arc on Top, framed so the whole arc is on the canvas
/// and clear of floating cards. Returns the harness and the stored arc.
fn arc_board<'a>() -> (Harness<'a, PcbApp>, ArcTrack) {
    let mut h = routable();
    let top = layer_named(&h, "Top");
    let board = h.state().session.project().unwrap().board_target().unwrap().board;
    let revision = h.state().session.revision();
    h.state_mut().run(SET_ARCS, &json!({"board":board,"arcs":[quarter_arc(&top)],"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
    h.query_all_by_label("Fit board").next().unwrap().click();
    h.run();
    let arc = arcs(&h)[0].clone();
    let geometry = ArcGeometry::from_track(&arc).unwrap();
    for point in [arc.start, arc.end, geometry.midpoint()] {
        assert_reachable(&h, point);
    }
    (h, arc)
}

/// Check that the pointer can reach a board point: it is on the canvas and under no floating card.
#[track_caller]
fn assert_reachable(h: &Harness<'_, PcbApp>, point: Point) {
    let (pos, canvas) = (at(h, point), h.get_by_label("PCB canvas").rect());
    assert!(canvas.contains(pos), "{point:?} projects to {pos:?}, off the canvas {canvas:?}");
    let cards = &h.state().views.active.canvas_cards;
    assert!(!cards.iter().any(|card| card.contains(pos)), "{point:?} at {pos:?} is under one of the cards {cards:?}");
}

/// The board's stored arcs in ID order.
fn arcs(h: &Harness<'_, PcbApp>) -> Vec<ArcTrack> {
    h.state().session.project().unwrap().boards().next().unwrap().arc_tracks().to_vec()
}

/// The arc's centerline midpoint, where a click must pick it.
fn midpoint(arc: &ArcTrack) -> Point {
    ArcGeometry::from_track(arc).unwrap().midpoint()
}

/// Whether the canvas painted an arc stroke from `start` to `end` in `color`.
fn arc_painted(h: &Harness<'_, PcbApp>, arc: &ArcTrack, color: egui::Color32) -> bool {
    let (start, end) = (at(h, arc.start), at(h, arc.end));
    h.output().shapes.iter().any(|shape| {
        matches!(&shape.shape, egui::Shape::Path(path) if path.points.len() > 2
            && path.points.first().is_some_and(|p| p.distance(start) < 0.01)
            && path.points.last().is_some_and(|p| p.distance(end) < 0.01)
            && matches!(path.stroke.color, egui::epaint::ColorMode::Solid(c) if c == color))
    })
}

/// A primary-button drag between two board points with a frame at each stage.
fn drag_between(h: &mut Harness<'_, PcbApp>, from: Point, to: Point) {
    let (from, to) = (at(h, from), at(h, to));
    h.hover_at(from);
    h.run();
    h.drag_at(from);
    h.run();
    h.hover_at(to);
    h.run();
    h.drop_at(to);
    h.run();
}

/// A click on the arc's body selects it with the straight-track selection tint; a click on empty
/// board clears it. Window and crossing boxes select it by its swept copper, not its bounds.
#[test]
fn circular_tracks_are_click_and_box_selected() {
    let (mut h, arc) = arc_board();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let copper = pcbcraft_chrome::board::copper_color(Some(true));
    assert!(arc_painted(&h, &arc, copper), "unselected arcs use the layer color");
    let pick = at(&h, midpoint(&arc));
    click_canvas_at(&mut h, pick);
    assert_eq!(h.state().views.active.board.tracks.selected, BTreeSet::from([arc.id]));
    assert_eq!(crate::board_clipboard::selection(&h.state().views.active.board, h.state().session.project().unwrap()).arcs, BTreeSet::from([arc.id]));
    let selected = pcbcraft_chrome::board::selected_copper(copper, pcbcraft_chrome::canvas_scheme::active().selection);
    assert!(arc_painted(&h, &arc, selected), "a selected arc takes the selection tint");
    // The arc's centre is inside its bounds but off its copper, so it picks nothing.
    let centre = at(&h, arc.center);
    click_canvas_at(&mut h, centre);
    assert!(h.state().views.active.board.tracks.selected.is_empty());

    // A window box must contain the whole arc; a crossing box only needs to touch its copper.
    let window = |h: &mut Harness<'_, PcbApp>, from: Point, to: Point| {
        drag_between(h, from, to);
        h.state().views.active.board.tracks.selected.clone()
    };
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    assert_eq!(window(&mut h, p(4_000_000, 4_000_000), p(8_500_000, 8_500_000)), BTreeSet::from([arc.id]));
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(window(&mut h, p(6_500_000, 4_000_000), p(8_500_000, 8_500_000)).is_empty(), "a window must contain the whole arc");
    assert_eq!(window(&mut h, p(8_500_000, 6_000_000), p(7_000_000, 7_000_000)), BTreeSet::from([arc.id]), "a crossing box touches the arc");
    assert!(window(&mut h, p(6_000_000, 6_000_000), p(5_300_000, 5_300_000)).is_empty(), "a crossing box inside the curve misses its copper");
    assert!(h.state().views.active.board.selection.is_empty(), "no footprint was in any box");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before, "selection is not an edit");
}

/// M and a held drag move a selected arc rigidly in one undoable edit each, exactly preserving
/// its radius and sweep. A mixed selection of a straight track and the arc moves together.
#[test]
fn circular_tracks_move_with_m_and_drag_in_one_step() {
    let (mut h, arc) = arc_board();
    let track = add_track(&mut h, Point { x_nm: 2_540_000, y_nm: 2_540_000 }, Point { x_nm: 2_540_000, y_nm: 7_620_000 });
    let original = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let pick = at(&h, midpoint(&arc));
    click_canvas_at(&mut h, pick);
    assert_eq!(h.state().views.active.board.tracks.selected, BTreeSet::from([arc.id]));
    let revision = h.state().session.revision();
    h.hover_at(pick);
    h.run();
    h.key_press(egui::Key::M);
    h.run();
    let target = at(&h, Point { x_nm: midpoint(&arc).x_nm + 1_270_000, y_nm: midpoint(&arc).y_nm - 1_270_000 });
    click_canvas_at(&mut h, target);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1, "one edit per move");
    let moved = arcs(&h)[0].clone();
    let delta = (moved.center.x_nm - arc.center.x_nm, moved.center.y_nm - arc.center.y_nm);
    assert_ne!(delta, (0, 0), "M moved the arc");
    assert_eq!(moved, arc.translated(delta.0, delta.1).unwrap(), "a rigid move keeps radius and sweep exact");
    assert_eq!(tracks(&h).iter().find(|t| t.id == track).unwrap().start, Point { x_nm: 2_540_000, y_nm: 2_540_000 }, "unselected copper stays");

    // A held drag on the arc's body is one more edit.
    let revision = h.state().session.revision();
    drag_between(&mut h, midpoint(&moved), Point { x_nm: midpoint(&moved).x_nm, y_nm: midpoint(&moved).y_nm - 1_270_000 });
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1, "a drag is one edit");
    let dragged = arcs(&h)[0].clone();
    assert_ne!(dragged.center, moved.center, "the drag moved the arc");

    // Shift adds the straight track; M moves both through one mixed edit.
    assert_reachable(&h, Point { x_nm: 2_540_000, y_nm: 5_080_000 });
    let track_pick = at(&h, Point { x_nm: 2_540_000, y_nm: 5_080_000 });
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
    h.hover_at(track_pick);
    h.run();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: track_pick, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::SHIFT });
        h.run();
    }
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    assert_eq!(h.state().views.active.board.tracks.selected, BTreeSet::from([arc.id, track]));
    let revision = h.state().session.revision();
    h.key_press(egui::Key::M);
    h.run();
    let shifted = at(&h, Point { x_nm: 2_540_000 + 1_270_000, y_nm: 5_080_000 });
    click_canvas_at(&mut h, shifted);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1, "one edit moves the mixed selection");
    let moved_track = tracks(&h).into_iter().find(|t| t.id == track).unwrap();
    let step = moved_track.start.x_nm - 2_540_000;
    assert_ne!(step, 0);
    assert_eq!(arcs(&h)[0], dragged.translated(step, moved_track.start.y_nm - 2_540_000).unwrap(), "both moved by the same offset");
    for _ in 0..3 {
        h.state_mut().run("edit.undo", &json!({}));
    }
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), original);
}

/// R turns a selected arc a quarter turn counterclockwise about its bounds' centre in one edit
/// through `pcb.transform_arc_tracks`; F and a mixed selection are refused without an edit.
#[test]
fn circular_tracks_rotate_and_refuse_flip() {
    let (mut h, arc) = arc_board();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let pick = at(&h, midpoint(&arc));
    click_canvas_at(&mut h, pick);
    let revision = h.state().session.revision();
    h.key_press(egui::Key::F);
    h.run();
    assert!(h.state().message.as_deref().is_some_and(|message| message.contains("can't be flipped")), "{:?}", h.state().message);
    assert_eq!(h.state().session.revision(), revision);
    h.key_press(egui::Key::R);
    h.run();
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1, "one edit per turn");
    let anchor = crate::board_tracks::arc_rotation_anchor([&arc]).unwrap();
    assert_eq!(arcs(&h)[0], arc.rotated_quarter_turns(anchor, 1).unwrap());
    assert_eq!(h.state().views.active.board.tracks.selected, BTreeSet::from([arc.id]), "the turned arc stays selected");

    let track = add_track(&mut h, Point { x_nm: 2_540_000, y_nm: 2_540_000 }, Point { x_nm: 2_540_000, y_nm: 7_620_000 });
    h.state_mut().views.active.board.tracks.selected = BTreeSet::from([arc.id, track]);
    let revision = h.state().session.revision();
    h.key_press(egui::Key::R);
    h.run();
    assert!(h.state().message.as_deref().is_some_and(|message| message.contains("nothing else is selected")), "{:?}", h.state().message);
    assert_eq!(h.state().session.revision(), revision);
    h.state_mut().run("edit.undo", &json!({}));
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Delete removes a clicked arc through the mixed delete command; one undo restores it exactly.
#[test]
fn deleting_a_circular_track_is_undoable() {
    let (mut h, arc) = arc_board();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let pick = at(&h, midpoint(&arc));
    click_canvas_at(&mut h, pick);
    let revision = h.state().session.revision();
    h.key_press(egui::Key::Delete);
    h.run();
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    assert!(arcs(&h).is_empty());
    assert!(h.state().views.active.board.tracks.selected.is_empty());
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// The route tool starts exactly on an arc end near the pointer, and via placement and the
/// ruler snap to the arc's ends and centerline midpoint, as they do to straight track ends.
#[test]
fn routes_and_vias_snap_to_arc_ends_and_midpoint() {
    let (mut h, arc) = arc_board();
    let rect = h.get_by_label("PCB canvas").rect();
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    let camera = &h.state().views.active.camera;
    for point in [arc.start, arc.end, midpoint(&arc)] {
        let near = camera.screen(point, rect) + egui::vec2(3., -2.);
        assert_eq!(crate::board_tracks::copper_target(near, camera, rect, board), point);
    }
    let revision = h.state().session.revision();
    h.key_press(egui::Key::X);
    h.run();
    assert!(h.state().views.active.board.tracks.tool);
    let near = at(&h, arc.end) + egui::vec2(3., 2.);
    click_canvas_at(&mut h, near);
    h.run_steps(20);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().views.active.board.tracks.fixed_route_points(), Some([arc.end].as_slice()), "the route starts on the arc end");
    h.key_press(egui::Key::Escape);
    h.run();
    h.key_press(egui::Key::Escape);
    h.run();
    assert_eq!(h.state().session.revision(), revision);
}

/// On an arc board a via that would leave its attached track behind does not move, by drag or
/// arrow key, and says why; with the track selected too, both move in one edit.
#[test]
fn a_via_is_not_detached_from_its_track_on_an_arc_board() {
    let (mut h, _) = arc_board();
    let joint = Point { x_nm: 2_540_000, y_nm: 2_540_000 };
    let track = add_track(&mut h, joint, Point { x_nm: 2_540_000, y_nm: 7_620_000 });
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::ADD_VIA, &json!({"at":joint,"expected_revision":revision}));
    h.run();
    assert_eq!(h.state().message, None);
    let via = h.state().session.project().unwrap().boards().next().unwrap().vias()[0].id;
    let revision = h.state().session.revision();
    h.state_mut().views.active.board.tracks.selected = BTreeSet::from([via]);
    h.run();
    let aside = Point { x_nm: joint.x_nm - 1_270_000, y_nm: joint.y_nm };
    assert_reachable(&h, joint);
    assert_reachable(&h, aside);
    drag_between(&mut h, joint, aside);
    assert_eq!(h.state().message.as_deref(), Some(crate::board_canvas::ARC_VIA_NOTICE));
    assert_eq!(h.state().session.revision(), revision);
    h.state_mut().message = None;
    // Dropping removed the pointer, and arrows nudge only while it is over the board.
    let over = at(&h, aside);
    h.hover_at(over);
    h.run();
    h.key_press(egui::Key::ArrowLeft);
    h.run();
    assert_eq!(h.state().message.as_deref(), Some(crate::board_canvas::ARC_VIA_NOTICE));
    assert_eq!(h.state().session.revision(), revision);

    h.state_mut().message = None;
    h.state_mut().views.active.board.tracks.selected = BTreeSet::from([via, track]);
    h.run();
    h.key_press(egui::Key::ArrowLeft);
    h.run();
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    assert_eq!(board.vias()[0].at, board.tracks().iter().find(|t| t.id == track).unwrap().start, "the pair stays joined");
}

/// A via that touches the middle of an unselected arc or straight track can be nudged while it
/// still touches, but not off it.
#[test]
fn a_via_is_not_detached_from_the_middle_of_a_track() {
    let (mut h, arc) = arc_board();
    let middle = crate::board_tracks::arc_snap_points(&arc).nth(2).unwrap();
    let (start, end) = (Point { x_nm: 2_540_000, y_nm: 2_540_000 }, Point { x_nm: 2_540_000, y_nm: 7_620_000 });
    add_track(&mut h, start, end);
    for at_nm in [middle, Point { x_nm: start.x_nm, y_nm: 5_080_000 }] {
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::ADD_VIA, &json!({"at":at_nm,"expected_revision":revision}));
        h.run();
        assert_eq!(h.state().message, None);
        let via = h.state().session.project().unwrap().boards().next().unwrap().vias().iter().find(|via| via.at == at_nm).unwrap().id;
        let revision = h.state().session.revision();
        h.state_mut().views.active.board.tracks.selected = BTreeSet::from([via]);
        let over = at(&h, arc.center);
        h.hover_at(over);
        h.run();
        for _ in 0..40 {
            h.key_press(egui::Key::ArrowRight);
            h.run();
            if h.state().message.is_some() {
                break;
            }
        }
        assert_eq!(h.state().message.as_deref(), Some(crate::board_canvas::ARC_VIA_NOTICE));
        let board = h.state().session.project().unwrap().boards().next().unwrap();
        let moved = board.vias().iter().find(|other| other.id == via).unwrap();
        assert!(moved.at.x_nm > at_nm.x_nm && h.state().session.revision() > revision, "it moves while it still touches");
        assert!(crate::board_tracks::detaches_via_track(board, &BTreeSet::from([via]), None), "it stops while it still touches");
        h.state_mut().message = None;
    }
}

/// A via on the end of an unselected arc isn't nudged away from it; with the arc selected too,
/// both move.
#[test]
fn a_via_is_not_detached_from_an_arc_end() {
    let (mut h, arc) = arc_board();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::ADD_VIA, &json!({"at":arc.start,"expected_revision":revision}));
    h.run();
    assert_eq!(h.state().message, None);
    let via = h.state().session.project().unwrap().boards().next().unwrap().vias()[0].id;
    let revision = h.state().session.revision();
    h.state_mut().views.active.board.tracks.selected = BTreeSet::from([via]);
    let over = at(&h, arc.center);
    h.hover_at(over);
    h.run();
    h.key_press(egui::Key::ArrowLeft);
    h.run();
    assert_eq!(h.state().message.as_deref(), Some(crate::board_canvas::ARC_VIA_NOTICE));
    assert_eq!(h.state().session.revision(), revision);

    h.state_mut().message = None;
    h.state_mut().views.active.board.tracks.selected = BTreeSet::from([via, arc.id]);
    h.run();
    h.key_press(egui::Key::ArrowLeft);
    h.run();
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    assert_eq!(board.vias()[0].at, board.arc_tracks()[0].start, "the pair stays joined");
}

/// Two arrow presses in one frame are checked one by one: the first puts the via on a track's
/// end, so the second is refused like a press in a later frame.
#[test]
fn each_nudge_in_a_frame_checks_the_board_it_starts_from() {
    let (mut h, _) = arc_board();
    let step = h.state().views.active.camera.snap_nm();
    let end = Point { x_nm: 2_540_000, y_nm: 2_540_000 };
    add_track(&mut h, end, Point { x_nm: 2_540_000, y_nm: 7_620_000 });
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::ADD_VIA, &json!({"at":{"x_nm":end.x_nm - step,"y_nm":end.y_nm},"expected_revision":revision}));
    h.run();
    assert_eq!(h.state().message, None);
    let via = h.state().session.project().unwrap().boards().next().unwrap().vias()[0].id;
    let revision = h.state().session.revision();
    h.state_mut().views.active.board.tracks.selected = BTreeSet::from([via]);
    let over = at(&h, end);
    h.hover_at(over);
    h.run();
    for _ in 0..2 {
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::Key {
                key: egui::Key::ArrowRight,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
        }
    }
    h.run_steps(1);
    h.run();
    assert_eq!(h.state().message.as_deref(), Some(crate::board_canvas::ARC_VIA_NOTICE));
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().vias()[0].at, end);
}
