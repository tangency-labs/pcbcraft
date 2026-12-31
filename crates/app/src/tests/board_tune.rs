//! Route › Tune length through real canvas input: which track is the target, and when it changes.
use super::board_tracks::{at, layer_named, routable, tracks};
use super::*;
use pcbcraft_engine::{ADD_TRACKS, schematic::Point};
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
