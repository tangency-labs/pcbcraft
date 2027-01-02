//! Route › Tune length through real canvas input: which track is the target, and when it changes.
use super::board_pair_route::pair_board;
use super::board_track_group::press_as_the_canvas_moves;
use super::board_tracks::{at, layer_named, routable, tracks};
use super::*;
use pcbcraft_engine::{ADD_TRACKS, SET_COPPER_LOCKED, schematic::Point};
use uuid::Uuid;

/// The point `x` right of the left part and `y` further up than 2 mm above it.
fn p(x: i64, y: i64) -> Point {
    Point { x_nm: x, y_nm: -2_000_000 - y }
}

/// Two parallel horizontal tracks of no net, 2 mm apart: `near` at the bottom, `far` above it.
fn two_tracks<'a>() -> (Harness<'a, PcbApp>, Uuid, Uuid) {
    let mut h = routable();
    let layer = layer_named(&h, "Top");
    for y in [0, 2_000_000] {
        let revision = h.state().session.revision();
        let points = [p(0, y), p(9_000_000, y)];
        h.state_mut().run(ADD_TRACKS, &json!({"layer":layer,"points":points,"width_nm":150_000,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
    }
    h.run();
    let id = |y: i64| tracks(&h).iter().find(|track| track.start.y_nm == p(0, y).y_nm).unwrap().id;
    let ids = (id(0), id(2_000_000));
    (h, ids.0, ids.1)
}

/// Move the pointer to `point` and let the canvas settle.
fn hover(h: &mut Harness<'_, PcbApp>, point: Point) {
    let pos = at(h, point);
    h.hover_at(pos);
    h.run_steps(4);
}

/// The target and the tracks a click would pick.
fn on(h: &Harness<'_, PcbApp>) -> (Vec<Uuid>, Vec<Uuid>) {
    h.state().views.active.board.tracks.tune.tracks_for_test()
}

/// Whether the tool is armed.
fn armed(h: &Harness<'_, PcbApp>) -> bool {
    h.state().views.active.board.tracks.tune.tool
}

/// Away from copper, 7 only arms the tool. Tracks under the pointer are outlined and preview
/// nothing until a click picks one, which then stays the target while the pointer crosses the other.
/// Escape lets it go, and a second Escape leaves the tool.
#[test]
fn a_click_picks_the_target_and_it_stays() {
    let (mut h, near, far) = two_tracks();
    let revision = h.state().session.revision();
    hover(&mut h, p(4_000_000, 1_000_000));
    h.key_press(Key::Num7);
    h.run_steps(4);
    assert!(armed(&h));
    assert_eq!(on(&h), (vec![], vec![]));

    hover(&mut h, p(4_000_000, 0));
    assert_eq!(on(&h), (vec![], vec![near]));
    hover(&mut h, p(4_000_000, 1_000_000));
    assert_eq!(on(&h), (vec![], vec![]));
    assert!(!h.state().views.active.board.tracks.tune.previewing_for_test(), "a crossed track previews nothing");
    let pos = at(&h, p(4_000_000, 2_000_000));
    click_canvas_at(&mut h, pos);
    h.run_steps(20);
    assert_eq!((on(&h).0, h.state().session.revision()), (vec![far], revision), "the click picks and places nothing");

    hover(&mut h, p(4_000_000, 0));
    assert_eq!(on(&h).0, [far], "another track under the pointer does not take over");
    assert!(h.state().views.active.board.tracks.tune.previewing_for_test());
    h.key_press(Key::Escape);
    h.run_steps(4);
    assert!(armed(&h) && on(&h).0.is_empty());
    h.key_press(Key::Escape);
    h.run_steps(4);
    assert!(!armed(&h));
    assert_eq!(h.state().session.revision(), revision);
}

/// A click picks the track it was released on, also when the pointer has moved onto another track
/// before the frame is drawn.
#[test]
fn a_click_picks_where_it_was_released() {
    let (mut h, near, far) = two_tracks();
    hover(&mut h, p(4_000_000, 1_000_000));
    h.key_press(Key::Num7);
    h.run_steps(4);
    let (pos, next) = (at(&h, p(4_000_000, 0)), at(&h, p(4_000_000, 2_000_000)));
    h.hover_at(pos);
    h.run_steps(4);
    let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.input_mut().events.extend([button(true), button(false), egui::Event::PointerMoved(next)]);
    h.run_steps(4);
    assert_eq!(on(&h).0, [near], "not {far}");
}

/// 7 over a track makes it the target at once.
#[test]
fn seven_over_a_track_picks_it() {
    let (mut h, near, far) = two_tracks();
    hover(&mut h, p(4_000_000, 0));
    h.key_press(Key::Num7);
    h.run_steps(4);
    assert_eq!(on(&h).0, [near]);
    hover(&mut h, p(4_000_000, 2_000_000));
    assert_eq!(on(&h).0, [near], "not {far}");
}

/// Arming the tool can move the board on screen, for example when its settings make the ribbon taller.
/// 7 still picks the track that was under the pointer when it was pressed.
#[test]
fn seven_picks_the_track_it_was_pressed_on_when_the_canvas_moves() {
    let (mut h, near, _) = two_tracks();
    let track = p(4_000_000, 0);
    let aimed = at(&h, track);
    h.hover_at(aimed);
    h.run_steps(4);
    press_as_the_canvas_moves(&mut h, Modifiers::NONE, Key::Num7);
    assert!(at(&h, track).distance(aimed) > 100., "the track left the pointer");
    assert_eq!(on(&h).0, [near]);
}

/// A pointer that crosses onto another track in the frame that handles 7 does not change the pick.
#[test]
fn seven_picks_the_track_under_the_pointer_at_the_press() {
    let (mut h, near, far) = two_tracks();
    hover(&mut h, p(4_000_000, 0));
    let next = at(&h, p(4_000_000, 2_000_000));
    let press = egui::Event::Key { key: Key::Num7, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
    h.input_mut().events.extend([press, egui::Event::PointerMoved(next)]);
    h.run_steps(4);
    assert_eq!(on(&h).0, [near], "not {far}");
}

/// Pressed with the pointer outside the canvas, 7 only arms the tool, also when the pointer reaches
/// a track in the same frame.
#[test]
fn seven_outside_the_canvas_picks_no_track() {
    let (mut h, near, _) = two_tracks();
    let track = at(&h, p(4_000_000, 0));
    h.hover_at(egui::pos2(track.x, 2.));
    h.run();
    let press = egui::Event::Key { key: Key::Num7, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
    h.input_mut().events.extend([press, egui::Event::PointerMoved(track)]);
    h.run_steps(4);
    assert!(armed(&h) && on(&h).0.is_empty(), "{:?}", on(&h).0);
    h.key_up(Key::Num7);
    click_canvas_at(&mut h, track);
    assert_eq!(on(&h).0, [near], "a click there still picks it");
}

/// The selected track is the target, also with the pointer over another one. Two unrelated tracks
/// do not say which to tune, so the tool waits for a pick.
#[test]
fn the_selected_track_is_the_target() {
    let (mut h, near, far) = two_tracks();
    h.state_mut().views.active.board.tracks.selected = [near].into();
    hover(&mut h, p(4_000_000, 2_000_000));
    h.key_press(Key::Num7);
    h.run_steps(4);
    assert_eq!(on(&h).0, [near]);
    for _ in 0..2 {
        h.key_press(Key::Escape);
        h.run_steps(4);
    }
    h.state_mut().views.active.board.tracks.selected = [near, far].into();
    hover(&mut h, p(4_000_000, 1_000_000));
    h.key_press(Key::Num7);
    h.run_steps(4);
    assert!(armed(&h) && on(&h).0.is_empty());
}

/// Two selected tracks of a pair are the target even when another track of the pair's negative net
/// runs closer to the positive one. When one of them is locked, the tool says so and has no target.
#[test]
fn two_selected_tracks_of_a_pair_are_the_target_over_a_closer_one() {
    let mut h = pair_board(true);
    let layer = layer_named(&h, "Top");
    let at = |x_nm: i64, y_nm: i64| Point { x_nm, y_nm };
    // The positive net from the left part's right pad, and the negative net from its left pad twice.
    for (pad, y) in [(525_000, -2_000_000), (-525_000, -2_400_000), (-525_000, -2_800_000)] {
        let revision = h.state().session.revision();
        let points = [at(pad, 0), at(pad, y), at(8_000_000, y)];
        h.state_mut().run(ADD_TRACKS, &json!({"layer":layer,"points":points,"width_nm":150_000,"expected_revision":revision}));
        assert_eq!(h.state().message, None, "{y}");
    }
    h.run();
    let id = |h: &Harness<'_, PcbApp>, y: i64| tracks(h).iter().find(|track| track.start.y_nm == y && track.end.y_nm == y).unwrap().id;
    let (positive, close, far) = (id(&h, -2_000_000), id(&h, -2_400_000), id(&h, -2_800_000));
    for negative in [close, far] {
        h.state_mut().views.active.board.tracks.selected = [positive, negative].into();
        hover(&mut h, at(4_000_000, -4_000_000));
        h.key_press(Key::Num7);
        h.run_steps(4);
        assert_eq!(on(&h).0, [positive, negative]);
        for _ in 0..2 {
            h.key_press(Key::Escape);
            h.run_steps(4);
        }
        assert!(!armed(&h));
    }
    let revision = h.state().session.revision();
    let board = h.state().session.project().unwrap().board_target().unwrap().board;
    h.state_mut().run(SET_COPPER_LOCKED, &json!({"board":board,"tracks":[far],"locked":true,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
    h.state_mut().views.active.board.tracks.selected = [positive, far].into();
    hover(&mut h, at(4_000_000, -4_000_000));
    h.key_press(Key::Num7);
    h.run_steps(4);
    let refusal = "Tune length · A track of this pair is locked. Unlock it to tune the pair.";
    assert!(h.query_by_label(refusal).is_some(), "the status bar says why");
    assert!(armed(&h) && on(&h).0.is_empty());
    hover(&mut h, at(4_000_000, -2_000_000));
    assert!(h.query_by_label(refusal).is_none(), "a track that can be tuned clears it");
}
