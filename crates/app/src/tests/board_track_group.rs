//! Route › Track group drives `pcb.route_bundle` through real canvas input: pads are picked by clicks
//! or a box, the preview is the command's dry run, and finishing is one undo step.
use super::board_pair_route::{BYSTANDER, PITCH, click_board, crowded_board, footprint_at, geometry, marked, p, pad_center, pair_board};
use super::board_tracks::{at, tracks};
use super::*;
use crate::board_tracks::bundle::{BundleTool, Size};
use pcbcraft_chrome::units::Unit;
use pcbcraft_engine::{
    DELETE_TRACKS, ROUTE_BUNDLE,
    persistence::{decode_packed, encode_documents, prepare_opened},
    schematic::Point,
};

/// The tool's state in the active view.
fn group<'h>(h: &'h Harness<'_, PcbApp>) -> &'h BundleTool {
    &h.state().views.active.board.tracks.bundle
}

/// Two parts whose pads share two nets, with the tool armed from its key.
fn armed<'a>() -> Harness<'a, PcbApp> {
    armed_on(false)
}

/// [`armed`], with the two nets saved as a differential pair when `pair`.
fn armed_on<'a>(pair: bool) -> Harness<'a, PcbApp> {
    let mut h = pair_board(pair);
    h.key_press_modifiers(Modifiers::SHIFT, Key::X);
    h.run();
    assert!(group(&h).tool && !h.state().views.active.board.tracks.tool, "Shift+X arms the group tool only");
    h
}

/// Shift+X over a pad picks it without a click.
#[test]
fn shift_x_over_a_pad_picks_it() {
    let mut h = pair_board(false);
    let left = footprint_at(&h, 0);
    let pad = pad_center(&h, &left, "1");
    let pos = at(&h, pad);
    h.hover_at(pos);
    h.run();
    h.key_press_modifiers(Modifiers::SHIFT, Key::X);
    h.run();
    assert_eq!((group(&h).progress(), h.state().message.as_ref()), ((1, false), None));
    click_board(&mut h, pad);
    assert_eq!((group(&h).progress(), h.state().message.as_ref()), ((1, false), None), "a click made there out of habit keeps it");
    click_board(&mut h, pad);
    assert_eq!(group(&h).progress(), (0, false), "the next one takes it out");
}

/// Press a key in the frame that also lowers the window from 900 to 600 points, so the canvas and
/// the board on it move before the tool sees the key. The pointer stays where it was.
pub(super) fn press_as_the_canvas_moves(h: &mut Harness<'_, PcbApp>, modifiers: Modifiers, key: Key) {
    let center = |h: &Harness<'_, PcbApp>| h.state().views.active.camera.painted_rect().unwrap().center();
    let before = center(h);
    h.set_size(egui::vec2(1400., 600.));
    // Queued key presses get a frame each, so the event goes straight into the resized frame.
    h.input_mut().events.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
    h.run_steps(1);
    let moved = before.y - center(h).y;
    assert!(moved > 100., "the canvas moved {moved} points up");
    h.key_up_modifiers(modifiers, key);
    h.run_steps(4);
}

/// X picks the pad it was pressed on also when Pan mode moves the board with the pointer in the same
/// frame.
#[test]
fn a_tool_key_picks_the_pad_while_the_board_pans() {
    let mut h = pair_board(true);
    let left = footprint_at(&h, 0);
    let pad = pad_center(&h, &left, "1");
    let on = at(&h, pad);
    h.state_mut().views.active.nav_toggle.active = Some(crate::nav_mode::NavMode::Pan);
    h.hover_at(on);
    h.run();
    let press = egui::Event::Key { key: Key::X, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
    h.input_mut().events.extend([press, egui::Event::PointerMoved(on + egui::vec2(80., 40.))]);
    h.run_steps(4);
    assert!((at(&h, pad) - on).length() > 50., "the board follows the pointer");
    assert_eq!(h.state().views.active.board.tracks.fixed_route_points(), Some(&[pad][..]), "{:?}", h.state().message);
}

/// Arming a tool can move the board on screen, for example when its settings make the ribbon taller.
/// The first pick of X, 6 and Shift+X is still the pad that was under the pointer when the key was
/// pressed.
#[test]
fn a_tool_key_picks_the_pad_it_was_pressed_on_when_the_canvas_moves() {
    let mut h = pair_board(true);
    for (key, modifiers) in [(Key::X, Modifiers::NONE), (Key::Num6, Modifiers::NONE), (Key::X, Modifiers::SHIFT)] {
        h.set_size(egui::vec2(1400., 900.));
        h.run();
        let left = footprint_at(&h, 0);
        let pad = pad_center(&h, &left, "1");
        let aimed = at(&h, pad);
        h.hover_at(aimed);
        h.run();
        press_as_the_canvas_moves(&mut h, modifiers, key);
        let case = format!("{key:?} {modifiers:?}: {:?}", h.state().message);
        assert!(at(&h, pad).distance(aimed) > 100., "{case}: the pad left the pointer");
        let tracks = &h.state().views.active.board.tracks;
        match (key, modifiers.shift) {
            (Key::X, false) => assert_eq!(tracks.fixed_route_points(), Some(&[pad][..]), "{case}"),
            (Key::X, true) => assert_eq!(tracks.bundle.progress(), (1, false), "{case}"),
            _ => assert!(tracks.pair.routing(), "{case}"),
        }
        for _ in 0..2 {
            h.key_press(Key::Escape);
            h.run();
        }
    }
}

/// The pointer can move in the frame that handles a tool's key. X, 6 and Shift+X pick the pad that was
/// under it at the press, whether it rested there or came there earlier in that frame.
#[test]
fn a_tool_key_picks_the_pad_under_the_pointer_at_the_press() {
    let mut h = pair_board(true);
    let left = footprint_at(&h, 0);
    let pad = pad_center(&h, &left, "1");
    for (key, modifiers) in [(Key::X, Modifiers::NONE), (Key::Num6, Modifiers::NONE), (Key::X, Modifiers::SHIFT)] {
        for (rested, arrived, moved_off, picked) in [(true, false, true, true), (false, true, true, true), (false, false, false, false)] {
            let (on, off) = (at(&h, pad), at(&h, p(0, -5_080_000)));
            h.hover_at(if rested { on } else { off });
            h.run();
            let event = egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
            let before = arrived.then_some(egui::Event::PointerMoved(on));
            let after = egui::Event::PointerMoved(if moved_off { off } else { on });
            h.input_mut().events.extend(before.into_iter().chain([event, after]));
            h.run();
            let tracks = &h.state().views.active.board.tracks;
            let started = match (key, modifiers.shift) {
                (Key::X, false) => tracks.fixed_route_points() == Some(&[pad][..]),
                (Key::X, true) => tracks.bundle.progress().0 == 1,
                _ => tracks.pair.routing(),
            };
            assert_eq!(started, picked, "{key:?} {modifiers:?}, rested {rested}, arrived {arrived}: {:?}", h.state().message);
            h.key_up_modifiers(modifiers, key);
            for _ in 0..2 {
                h.key_press(Key::Escape);
                h.run();
            }
        }
    }
}

/// Pick both pads of the left part.
fn pick_left(h: &mut Harness<'_, PcbApp>) {
    let left = footprint_at(h, 0);
    for number in ["1", "2"] {
        let pad = pad_center(h, &left, number);
        click_board(h, pad);
        assert_eq!(h.state().message, None);
    }
    assert_eq!(group(h).progress(), (2, false));
}

/// The no-route hint proves dispatch while armed. Once pads are picked, even that
/// dispatch must be suppressed so cleanup cannot publish over the unfinished draft.
#[test]
fn last_route_shortcut_yields_to_pair_and_group_drafts() {
    for pair in [false, true] {
        let mut h = if pair {
            let mut h = pair_board(true);
            h.key_press(Key::Num6);
            h.run();
            h
        } else {
            armed()
        };
        h.state_mut().preferences.routing.post_placement_loop_removal = true;
        h.key_press_modifiers(Modifiers::ALT, Key::L);
        h.run();
        assert!(h.state().loop_notice.as_deref().is_some_and(|n| n.contains("No recent route")));
        h.state_mut().loop_notice = None;
        let left = footprint_at(&h, 0);
        let pad = pad_center(&h, &left, "2");
        click_board(&mut h, pad);
        assert!(h.state().views.active.board.tracks.has_pending_edit());
        h.key_press_modifiers(Modifiers::ALT, Key::L);
        h.run();
        assert!(h.state().loop_notice.is_none());
        assert!(h.state().views.active.board.tracks.has_pending_edit());
    }
}

/// Hover a board point until the tool shows a validated preview for it.
fn previewed(h: &mut Harness<'_, PcbApp>, point: Point) -> usize {
    let pos = at(h, point);
    h.hover_at(pos);
    h.run();
    for _ in 0..300 {
        if let Some(tracks) = group(h).preview_tracks() {
            return tracks.len();
        }
        h.step();
    }
    panic!("no preview: {:?}", h.state().views.active.board.tracks.preparation_status());
}

/// Step until a clicked vertex is no longer pending: its dry run has fixed it or refused it.
fn settled(h: &mut Harness<'_, PcbApp>) {
    for _ in 0..300 {
        if !group(h).fixed_centerline().1 {
            return;
        }
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the click never settled");
}

/// Step until the edit after `revision` is published, giving the copper worker time to prepare it.
fn published(h: &mut Harness<'_, PcbApp>, revision: u64) {
    for _ in 0..300 {
        if h.state().session.revision() != revision {
            return;
        }
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let tracks = &h.state().views.active.board.tracks;
    panic!("not published: committing {}, {:?}, {:?}", tracks.committing(), tracks.preparation_status(), group(h).progress());
}

/// A click on a far pad finishes every net on its own pad there, as one edit with the tracks that
/// `pcb.route_bundle` adds for the same request. One Undo removes them.
#[test]
fn a_group_routes_like_the_command_in_one_step() {
    let mut h = armed();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    pick_left(&mut h);
    assert_eq!(previewed(&mut h, p(0, -2_540_000)), 2, "the tracks follow the pointer once two pads are picked");
    let up = [p(0, -2_540_000), p(PITCH, -2_540_000)];
    for at in up {
        click_board(&mut h, at);
    }
    assert_eq!(group(&h).progress(), (2, true));
    let (left, right) = (footprint_at(&h, 0), footprint_at(&h, PITCH));
    let end = pad_center(&h, &right, "2");
    previewed(&mut h, end);
    click_board(&mut h, end);
    published(&mut h, revision);
    assert_eq!((h.state().message.clone(), h.state().session.revision()), (None, revision + 1));
    assert!(group(&h).tool && !group(&h).routing(), "the tool stays armed for the next group");
    let routed = geometry(&tracks(&h));
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);

    let project = h.state().session.project().unwrap();
    let board = project.board_view(project.board_target().unwrap()).unwrap();
    let params = json!({
        "layer": h.state().views.active.board.active_layer, "centerline": [p(0, 0), up[0], up[1], p(PITCH, 0)],
        "gap_nm": board.effective_rules().values.clearance_nm,
        "starts": [{"footprint":left,"pad":"1"}, {"footprint":left,"pad":"2"}],
        "ends": [{"footprint":right,"pad":"2"}, {"footprint":right,"pad":"1"}],
        "expected_revision": h.state().session.revision(),
    });
    h.state_mut().session.execute(ROUTE_BUNDLE, &params).unwrap();
    assert_eq!(geometry(&tracks(&h)), routed);
}

#[test]
fn group_spacing_and_backspace_hatch_only_the_tentative_leg() {
    let mut h = armed();
    h.state_mut().preferences.hatch_unconfirmed_previews = true;
    pick_left(&mut h);
    let (above, across) = (p(0, -2_540_000), p(PITCH, -2_540_000));
    choose(&mut h, above, "Keep pad spacing");
    previewed(&mut h, above);
    assert_eq!(group(&h).requested().unwrap()["keep_start_spacing"], json!(true));
    let copper = pcbcraft_chrome::canvas_scheme::active().copper_front;
    let stripes =
        |h: &Harness<'_, PcbApp>, a, b| super::preview_style::hatch_strokes_in(h, egui::Rect::from_two_pos(at(h, a), at(h, b)), Some(copper));
    // Sample the straight runs away from the corner that changes as the route turns.
    let rise = |h: &Harness<'_, PcbApp>| stripes(h, p(-1_000_000, -400_000), p(1_000_000, -1_400_000));
    let run = |h: &Harness<'_, PcbApp>| stripes(h, p(PITCH / 3, -1_500_000), p(2 * PITCH / 3, -3_500_000));
    assert!(rise(&h) > 0);
    for point in [above, across] {
        click_board(&mut h, point);
        settled(&mut h);
    }
    h.key_press(Key::Backspace);
    h.run();
    previewed(&mut h, across);
    assert!(group(&h).fixed_tracks().is_some());
    assert_eq!(rise(&h), 0, "the retained run stays solid");
    assert!(run(&h) > 0, "the undone leg is tentative again");
}

#[test]
fn undo_rebuilds_group_preview_ink_before_rehover() {
    let mut h = armed();
    h.state_mut().preferences.hatch_unconfirmed_previews = true;
    pick_left(&mut h);
    let first = p(0, -2_540_000);
    let second = p(PITCH, -2_540_000);
    let owned = |paths: Vec<&[Point]>| paths.into_iter().map(<[Point]>::to_vec).collect::<Vec<_>>();
    previewed(&mut h, first);
    click_board(&mut h, first);
    settled(&mut h);
    let prefix = owned(group(&h).fixed_tracks().unwrap());
    previewed(&mut h, second);
    click_board(&mut h, second);
    settled(&mut h);
    let extended = owned(group(&h).fixed_tracks().unwrap());
    assert_ne!(extended, prefix);
    h.key_press(Key::Backspace);
    h.run();
    previewed(&mut h, second);
    assert_eq!(owned(group(&h).fixed_tracks().unwrap()), prefix);
    assert_eq!(owned(group(&h).preview_tracks().unwrap()), extended);
    h.key_press(Key::Backspace);
    h.run();
    previewed(&mut h, first);
    assert_eq!(group(&h).fixed_tracks(), None, "picked pads alone must not make the first run solid");
}

/// A box picks the pads in it, a click on a picked pad takes it out, and Backspace takes back vertices
/// before pads. Escape first drops the group, then the tool. Nothing of it edits the board.
#[test]
fn pads_are_picked_with_a_box_and_taken_back() {
    let mut h = armed();
    let revision = h.state().session.revision();
    let (from, to) = (at(&h, p(-1_500_000, -1_000_000)), at(&h, p(1_500_000, 1_000_000)));
    h.hover_at(from);
    h.run();
    h.drag_at(from);
    h.run_steps(2);
    h.hover_at(from.lerp(to, 0.5));
    h.run_steps(2);
    h.hover_at(to);
    h.run_steps(2);
    h.drop_at(to);
    h.run_steps(20);
    assert_eq!((h.state().message.clone(), group(&h).progress()), (None, (2, false)));

    let left = footprint_at(&h, 0);
    let pad = pad_center(&h, &left, "2");
    click_board(&mut h, pad);
    assert_eq!(group(&h).progress(), (1, false), "a second click takes the pad out");
    click_board(&mut h, p(0, -2_540_000));
    assert!(h.state().message.as_ref().is_some_and(|message| message.contains("at least two pads")), "{:?}", h.state().message);
    click_board(&mut h, pad);
    assert_eq!(h.state().message, None, "an accepted pick clears the notice");
    click_board(&mut h, p(0, -2_540_000));
    assert_eq!(group(&h).progress(), (2, true));
    for left in [(2, false), (1, false), (0, false)] {
        h.key_press(Key::Backspace);
        h.run();
        assert_eq!(group(&h).progress(), left);
    }
    pick_left(&mut h);
    h.key_press(Key::Escape);
    h.run();
    assert!(group(&h).tool && !group(&h).routing());
    h.key_press(Key::Escape);
    h.run();
    assert!(!group(&h).tool);
    assert_eq!(h.state().session.revision(), revision);
}

/// A click whose course the command refuses, here one back along the last run, keeps the fixed
/// vertices and reports why; the next valid click still extends the route.
#[test]
fn a_refused_vertex_keeps_the_route_so_far() {
    let mut h = armed();
    pick_left(&mut h);
    previewed(&mut h, p(0, -2_540_000));
    click_board(&mut h, p(0, -2_540_000));
    let (fixed, _) = group(&h).fixed_centerline();
    assert!(fixed.len() >= 2, "{fixed:?}");
    click_board(&mut h, p(0, -1_270_000));
    settled(&mut h);
    assert!(h.state().message.is_some(), "the refusal is reported");
    assert_eq!(group(&h).fixed_centerline().0, fixed, "the refused vertex is not fixed");
    click_board(&mut h, p(PITCH, -2_540_000));
    settled(&mut h);
    assert!(group(&h).fixed_centerline().0.len() > fixed.len(), "a valid click still extends the route");
}

/// Enter pressed while a clicked vertex still waits for its dry run finishes the route once the
/// vertex is fixed, instead of being dropped with the wait.
#[test]
fn enter_while_a_click_waits_finishes_after_it() {
    let mut h = armed();
    pick_left(&mut h);
    let revision = h.state().session.revision();
    let pos = at(&h, p(0, -2_540_000));
    h.state_mut().views.active.board.tracks.bundle.hold_click = true;
    // Stepped by hand: `run` would keep repainting until the dry run answered.
    h.hover_at(pos);
    h.run_steps(1);
    h.drag_at(pos);
    h.run_steps(1);
    h.drop_at(pos);
    h.run_steps(1);
    assert!(group(&h).fixed_centerline().1, "the click still waits for its dry run");
    h.key_press(Key::Enter);
    h.run_steps(1);
    h.state_mut().views.active.board.tracks.bundle.hold_click = false;
    published(&mut h, revision);
    assert_eq!((h.state().message.clone(), h.state().session.revision()), (None, revision + 1));
}

/// An accepted pick clears only the group's own earlier refusal, never another status message.
#[test]
fn a_pick_keeps_a_message_that_the_group_did_not_show() {
    let mut h = armed();
    h.state_mut().message = Some("Save failed.".into());
    let left = footprint_at(&h, 0);
    let pad = pad_center(&h, &left, "1");
    click_board(&mut h, pad);
    assert_eq!(group(&h).progress(), (1, false));
    assert_eq!(h.state().message.as_deref(), Some("Save failed."), "another tool's message stays");
}

/// The group's own refusal stays its own when the tool is armed again: the next accepted pick
/// still clears it.
#[test]
fn a_refusal_from_before_rearming_is_cleared_by_the_next_pick() {
    let mut h = armed();
    click_board(&mut h, p(0, -5_080_000));
    let refusal = h.state().message.clone();
    assert!(refusal.as_deref().is_some_and(|message| message.starts_with("Click the pads")), "{refusal:?}");
    h.key_press_modifiers(Modifiers::SHIFT, Key::X);
    h.run();
    if !group(&h).tool {
        // The key toggled the tool off; arm it again.
        h.key_press_modifiers(Modifiers::SHIFT, Key::X);
        h.run();
    }
    assert!(group(&h).tool);
    assert_eq!(h.state().message, refusal, "arming again leaves the message to the next pick");
    let pad = pad_center(&h, &footprint_at(&h, 0), "1");
    click_board(&mut h, pad);
    assert_eq!((group(&h).progress(), h.state().message.clone()), ((1, false), None));
}

/// The radius keys round the bends of every track, the sideways key keeps the direction of the route,
/// and Enter finishes at the last vertex.
#[test]
fn a_group_takes_a_radius_and_steps_sideways_while_routing() {
    let mut h = armed();
    let revision = h.state().session.revision();
    pick_left(&mut h);
    h.state_mut().views.active.board.tracks.bundle.select(Size::Radius, 500_000).unwrap();
    click_board(&mut h, p(0, -2_540_000));
    assert_eq!(group(&h).progress(), (2, true));
    h.key_press(Key::Period);
    h.run();
    h.key_press(Key::O);
    h.run();
    // Both points must be on the visible canvas, or the click lands on the ribbon.
    click_board(&mut h, p(1_270_000, -5_080_000));
    h.key_press(Key::Enter);
    published(&mut h, revision);
    assert_eq!((h.state().message.clone(), h.state().session.revision()), (None, revision + 1));
    let board = h.state().session.project().unwrap().boards().next().unwrap().arc_tracks().to_vec();
    let widest = board.iter().map(|arc| (arc.radius_squared_nm2().unwrap() as f64).sqrt() as i64).max().unwrap();
    assert!(board.len() >= 4 && widest > 500_000, "{} arcs up to {widest}", board.len());
    // The step is taken late, so it ends in an arc at the last vertex.
    let up = board.iter().map(|arc| arc.start.y_nm.min(arc.end.y_nm)).min().unwrap();
    assert!((up + 5_080_000).abs() <= 2, "the tracks end beside the last vertex, to whole nanometres: {up}");
}

/// The gap keys and the wheel with Alt and Shift change the gap of the live preview without moving
/// the pointer, dropping the draft, zooming or changing the radius. Steps down stop at the clearance.
#[test]
fn the_track_gap_steps_while_the_preview_is_live() {
    let mut h = armed();
    pick_left(&mut h);
    previewed(&mut h, p(0, -2_540_000));
    let gap = |h: &Harness<'_, PcbApp>| {
        let tool = group(h);
        assert_eq!(tool.progress().0, 2);
        (tool.label(Size::Gap, Unit::Mm), tool.requested().unwrap()["gap_nm"].as_i64().unwrap())
    };
    let first = gap(&h);
    h.key_press_modifiers(Modifiers::ALT, Key::Period);
    h.run();
    let larger = gap(&h);
    assert!(larger.1 > first.1 && larger.0 != first.0, "{first:?} {larger:?}");
    h.key_press_modifiers(Modifiers::ALT | Modifiers::CTRL, Key::Period);
    h.run();
    assert!(gap(&h).1 > larger.1, "Ctrl held to leave the grid does not block the key");
    h.key_press_modifiers(Modifiers::ALT | Modifiers::CTRL, Key::Comma);
    h.run();
    assert_eq!(gap(&h), larger);
    let (zoom, radius) = (h.state().views.active.camera.zoom(), group(&h).label(Size::Radius, Unit::Mm));
    h.event(egui::Event::MouseWheel {
        source: egui::MouseWheelSource::Unknown,
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0., 2.),
        phase: egui::TouchPhase::Move,
        modifiers: Modifiers::ALT | Modifiers::SHIFT,
    });
    h.run();
    assert!(gap(&h).1 > larger.1);
    assert_eq!((h.state().views.active.camera.zoom(), group(&h).label(Size::Radius, Unit::Mm)), (zoom, radius));
    for _ in 0..5 {
        h.key_press_modifiers(Modifiers::ALT, Key::Comma);
        h.run();
    }
    assert_eq!(gap(&h), first, "steps down stop at the clearance");
}

/// The gap within a pair has a field and a request parameter of its own while both nets of the pair are
/// picked, starts at their clearance, and stays where it is when the track gap steps.
#[test]
fn stepping_the_track_gap_keeps_the_gap_within_pairs() {
    const FIELD: &str = "Gap within each differential pair";
    let mut h = crowded_board(true);
    h.key_press_modifiers(Modifiers::SHIFT, Key::X);
    h.run();
    let [left, other] = [0, BYSTANDER.x_nm].map(|x| footprint_at(&h, x));
    // The gap and the pair gap of the request for a point beside the pads.
    let gaps = |h: &mut Harness<'_, PcbApp>| {
        let pos = at(h, p(4_000_000, -4_000_000));
        h.hover_at(pos);
        h.run();
        let request = group(h).requested().expect("a request for the pointer");
        (request["gap_nm"].as_i64().unwrap(), request.get("pair_gap_nm").map(|gap| gap.as_i64().unwrap()))
    };
    for footprint in [&left, &other] {
        let pad = pad_center(&h, footprint, "1");
        click_board(&mut h, pad);
    }
    assert_eq!(group(&h).progress(), (2, false), "{:?}", h.state().message);
    assert_eq!(gaps(&mut h).1, None, "one net of a pair is an ordinary track");
    assert!(h.query_by_label(FIELD).is_none());

    let partner = pad_center(&h, &left, "2");
    click_board(&mut h, partner);
    assert_eq!(group(&h).progress(), (3, false), "{:?}", h.state().message);
    let clearance = {
        let project = h.state().session.project().unwrap();
        project.board_view(project.board_target().unwrap()).unwrap().effective_rules().values.clearance_nm
    };
    assert_eq!(gaps(&mut h), (clearance, Some(clearance)));
    assert!(h.query_by_label(FIELD).is_some());
    let mut before = clearance;
    for pair_gap in [clearance, clearance + 50_000] {
        h.state_mut().views.active.board.tracks.bundle.select(Size::PairGap, pair_gap).unwrap();
        h.key_press_modifiers(Modifiers::ALT, Key::Period);
        h.run();
        let (gap, within) = gaps(&mut h);
        assert!(gap > before && within == Some(pair_gap), "{gap} {within:?}");
        before = gap;
    }
    click_board(&mut h, partner);
    assert_eq!(gaps(&mut h), (before, None), "the pair is no longer complete");
    assert!(h.query_by_label(FIELD).is_none());
}

/// Choose `label` in the canvas menu opened with a right click on `point`.
fn choose(h: &mut Harness<'_, PcbApp>, point: Point, label: &str) {
    let pos = at(h, point);
    h.hover_at(pos);
    h.run();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        h.run();
    }
    click(h, label);
}

/// With the pads' spacing kept, the tracks of a group leave their pads straight, as far apart as those lie, and
/// close up to the end pads. The choice stays for the next group until it is taken back.
#[test]
fn a_group_keeps_the_spacing_of_its_pads() {
    const CHOICE: &str = "Keep pad spacing";
    let mut h = armed();
    let revision = h.state().session.revision();
    pick_left(&mut h);
    let (above, across) = (p(0, -2_540_000), p(PITCH, -2_540_000));
    let kept = |h: &mut Harness<'_, PcbApp>| {
        previewed(h, above);
        let ends: Vec<Point> = group(h).preview_tracks().unwrap().iter().map(|track| track[track.len() - 1]).collect();
        (group(h).requested().unwrap().get("keep_start_spacing").cloned(), (ends[0].x_nm - ends[1].x_nm).abs())
    };
    let [first, second] = ["1", "2"].map(|number| pad_center(&h, &footprint_at(&h, 0), number));
    let pads = (first.x_nm - second.x_nm).abs();
    let (asked, apart) = kept(&mut h);
    assert!(asked.is_none() && apart < pads, "{asked:?} {apart}");
    choose(&mut h, above, CHOICE);
    assert_eq!(kept(&mut h), (Some(json!(true)), pads));
    for at in [above, across] {
        click_board(&mut h, at);
        settled(&mut h);
    }
    let end = pad_center(&h, &footprint_at(&h, PITCH), "2");
    previewed(&mut h, end);
    click_board(&mut h, end);
    published(&mut h, revision);
    assert_eq!((h.state().message.clone(), h.state().session.revision()), (None, revision + 1));
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();

    pick_left(&mut h);
    assert_eq!(kept(&mut h), (Some(json!(true)), pads));
    choose(&mut h, above, CHOICE);
    assert_eq!(kept(&mut h), (None, apart));
}

/// A net chosen on its pad gets a gap of its own, twice the track gap until one is entered and never below
/// it. A pair is chosen as a whole on either of its pads, and the field goes with the last such net.
#[test]
fn a_net_of_a_group_gets_a_wider_gap() {
    const CHOICE: &str = "Wider gap around this net";
    const FIELD: &str = "Gap on both sides of the nets with a wider gap";
    let mut h = crowded_board(true);
    h.key_press_modifiers(Modifiers::SHIFT, Key::X);
    h.run();
    let [left, other] = [0, BYSTANDER.x_nm].map(|x| footprint_at(&h, x));
    let [first, second, clock] = [(&left, "1"), (&left, "2"), (&other, "1")].map(|(footprint, number)| pad_center(&h, footprint, number));
    for pad in [first, clock, second] {
        click_board(&mut h, pad);
    }
    assert_eq!(group(&h).progress(), (3, false), "{:?}", h.state().message);
    // The gap, the wide gap and the nets that have it, in the request for a point beside the pads.
    let request = |h: &mut Harness<'_, PcbApp>| {
        let pos = at(h, p(4_000_000, -4_000_000));
        h.hover_at(pos);
        h.run();
        let request = group(h).requested().expect("a request for the pointer");
        (request["gap_nm"].as_i64().unwrap(), request["wide_gap_nm"].as_i64(), request["wide_starts"].clone())
    };
    let (gap, none, nets) = request(&mut h);
    assert_eq!((none, nets), (None, json!(null)));
    assert!(h.query_by_label(FIELD).is_none());

    choose(&mut h, clock, CHOICE);
    assert_eq!(request(&mut h), (gap, Some(2 * gap), json!([1])));
    assert!(h.query_by_label(FIELD).is_some());
    h.key_press_modifiers(Modifiers::ALT, Key::Period);
    h.run();
    let (larger, wide, _) = request(&mut h);
    assert!(larger > gap && wide == Some(2 * larger), "{larger} {wide:?}");
    let tool = &mut h.state_mut().views.active.board.tracks.bundle;
    assert!(tool.select(Size::WideGap, larger - 1).unwrap_err().contains("at least the track gap"));
    tool.select(Size::WideGap, 3 * larger).unwrap();
    h.key_press_modifiers(Modifiers::ALT, Key::Comma);
    h.run();
    assert_eq!(request(&mut h), (gap, Some(3 * larger), json!([1])), "an entered gap stays");

    choose(&mut h, first, CHOICE);
    assert_eq!(request(&mut h).2, json!([0, 1, 2]), "the whole pair");
    choose(&mut h, second, CHOICE);
    assert_eq!(request(&mut h).2, json!([1]));
    choose(&mut h, clock, CHOICE);
    assert_eq!(request(&mut h), (gap, None, json!(null)));
    assert!(h.query_by_label(FIELD).is_none());
}

/// A pad of another net can be picked until the route leaves its pads. Then the far pads of the picked
/// nets are marked as ends, and the other pad is refused with the name of its net.
#[test]
fn a_pad_of_another_net_explains_why_the_group_cannot_end_there() {
    let mut h = crowded_board(false);
    h.key_press_modifiers(Modifiers::SHIFT, Key::X);
    h.run();
    pick_left(&mut h);
    let [right, other] = [PITCH, BYSTANDER.x_nm].map(|x| footprint_at(&h, x));
    let wrong = pad_center(&h, &other, "1");
    let pos = at(&h, wrong);
    h.hover_at(pos);
    h.run();
    assert_eq!(group(&h).off_route(), None, "it can still be picked");
    assert!(h.state().views.active.board.tracks.end_pads().is_none());

    // Straight on along the pads would squeeze the tracks together, so the route leaves upwards.
    previewed(&mut h, p(0, -2_540_000));
    click_board(&mut h, p(0, -2_540_000));
    settled(&mut h);
    assert_eq!(group(&h).progress(), (2, true), "{:?}", h.state().message);
    assert_eq!(marked(&h), [(right.clone(), "1".to_owned()), (right, "2".to_owned())]);
    h.hover_at(pos);
    h.run();
    let reason = group(&h).off_route().expect("the pad is not in the group").to_owned();
    assert!(reason.ends_with(", not on this group"), "{reason}");
    click_board(&mut h, wrong);
    assert_eq!(h.state().message, Some(format!("{reason}. Click an outlined pad to finish there.")));
    assert_eq!(group(&h).progress(), (2, true));

    // Taken back and started with another pad, the group ends where its new tracks do.
    for _ in 0..2 {
        h.key_press(Key::Backspace);
        h.run();
    }
    assert_eq!(group(&h).progress(), (1, false));
    assert!(h.state().views.active.board.tracks.end_pads().is_none());
    click_board(&mut h, wrong);
    // The two pads now lie on a diagonal; the route leaves square to it.
    previewed(&mut h, p(4_000_000, -4_000_000));
    click_board(&mut h, p(4_000_000, -4_000_000));
    settled(&mut h);
    assert_eq!(group(&h).progress(), (2, true), "{:?}", h.state().message);
    let ends = marked(&h);
    assert!(ends.len() == 2 && ends.contains(&(other, "2".to_owned())), "{ends:?}");
}

/// Near the line through the middle of the end pads a vertex moves onto it, so the group then runs straight
/// into them. Ctrl turns that off, and farther away the grid counts.
#[test]
fn a_vertex_lines_up_with_the_row_of_end_pads() {
    let mut h = armed();
    // No grid point lies on the line.
    assert!(h.state_mut().views.active.camera.set_snap_nm(150_000));
    pick_left(&mut h);
    let up = -2_550_000;
    click_board(&mut h, p(0, up));
    settled(&mut h);
    assert_eq!(group(&h).progress(), (2, true), "{:?}", h.state().message);
    let last = |h: &mut Harness<'_, PcbApp>, beside_px: f32| {
        let pos = at(h, p(PITCH, up)) + egui::vec2(beside_px, 0.);
        h.hover_at(pos);
        h.run();
        let line: Vec<Point> = serde_json::from_value(group(h).requested().unwrap()["centerline"].clone()).unwrap();
        line[line.len() - 1]
    };
    assert_ne!(last(&mut h, -30.).x_nm, PITCH, "too far from the line");
    assert_eq!(last(&mut h, -5.), p(PITCH, up));
    h.event(egui::Event::ModifiersChanged(Modifiers::CTRL));
    assert_ne!(last(&mut h, -5.).x_nm, PITCH, "Ctrl takes the pointer's own position");
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    assert_eq!(last(&mut h, -5.), p(PITCH, up));

    let pos = at(&h, p(PITCH, up)) + egui::vec2(-5., 0.);
    click_canvas_at(&mut h, pos);
    h.run_steps(20);
    settled(&mut h);
    assert_eq!(group(&h).fixed_centerline().0.last(), Some(&p(PITCH, up)));
    let end = pad_center(&h, &footprint_at(&h, PITCH), "2");
    previewed(&mut h, end);
    let line: Vec<Point> = serde_json::from_value(group(&h).requested().unwrap()["centerline"].clone()).unwrap();
    assert_eq!(line[line.len() - 2..], [p(PITCH, up), p(PITCH, 0)], "straight into the row");
}

/// A menu or chooser open elsewhere pauses the tool but keeps the picked pads and vertices.
#[test]
fn an_open_chooser_keeps_the_group() {
    let mut h = armed();
    pick_left(&mut h);
    click_board(&mut h, p(0, -2_540_000));
    egui::Popup::open_id(&h.ctx, egui::Id::unique("group_chooser_fixture"));
    assert!(egui::Popup::is_any_open(&h.ctx));
    h.step();
    assert_eq!(group(&h).progress(), (2, true));
    egui::Popup::close_all(&h.ctx);
    h.run();
    assert_eq!(group(&h).progress(), (2, true));
}

/// A group routed from both sides meets in the middle: tracks at about the same distance run straight
/// into the open ends of the first half, and others spread to them and end exactly on them.
#[test]
fn a_group_routed_from_both_sides_meets_in_the_middle() {
    meet_in_the_middle(false);
}

/// A differential pair in a group meets its other half at the gap within pairs, not at the track gap.
#[test]
fn a_pair_in_a_group_meets_in_the_middle_at_its_own_gap() {
    meet_in_the_middle(true);
}

/// Route the two nets halfway from the left with the command, then the rest with the tool from the
/// right, at the same gap and at another one, with sharp and with rounded bends.
fn meet_in_the_middle(pair: bool) {
    let mut h = armed_on(pair);
    let [left, right] = [0, PITCH].map(|x| footprint_at(&h, x));
    let (middle, line) = (PITCH / 2, -2_547_300);
    let gap = {
        let project = h.state().session.project().unwrap();
        project.board_view(project.board_target().unwrap()).unwrap().effective_rules().values.clearance_nm
    };
    let mut half = json!({
        "layer": h.state().views.active.board.active_layer, "centerline": [p(0, 0), p(0, line), p(middle, line)], "gap_nm": gap,
        "starts": [{"footprint":left,"pad":"1"}, {"footprint":left,"pad":"2"}],
        "expected_revision": h.state().session.revision(),
    });
    if pair {
        (half["gap_nm"], half["pair_gap_nm"]) = (json!(gap * 3), json!(gap));
    }
    h.state_mut().run(ROUTE_BUNDLE, &half);
    assert_eq!(h.state().message, None);
    h.run();
    let ends = |h: &Harness<'_, PcbApp>| -> Vec<Point> {
        tracks(h).iter().flat_map(|track| [track.start, track.end]).filter(|end| (end.x_nm - middle).abs() < 10).collect()
    };
    assert_eq!(ends(&h).len(), 2);
    for (gap_nm, radius_nm) in [(gap, 0), (gap, 300_000), (gap * 2, 0), (gap * 2, 300_000)] {
        let case = format!("gap {gap_nm}, radius {radius_nm}");
        let revision = h.state().session.revision();
        let tool = &mut h.state_mut().views.active.board.tracks.bundle;
        tool.select(if pair { Size::PairGap } else { Size::Gap }, gap_nm).unwrap();
        tool.select(Size::Radius, radius_nm).unwrap();
        for number in ["1", "2"] {
            let pad = pad_center(&h, &right, number);
            click_board(&mut h, pad);
            assert_eq!(h.state().message, None, "{case}");
        }
        click_board(&mut h, p(PITCH, -2_540_000));
        assert_eq!(group(&h).progress(), (2, true), "{case}");
        let beside = p(middle + 50_000, line + 40_000);
        previewed(&mut h, beside);
        click_board(&mut h, beside);
        published(&mut h, revision);
        assert_eq!((h.state().message.clone(), h.state().session.revision()), (None, revision + 1), "{case}");
        let met = ends(&h);
        assert_eq!(met.len(), 4, "{case}");
        for end in &met {
            let near = met.iter().filter(|other| (other.x_nm - end.x_nm).abs() <= 3 && (other.y_nm - end.y_nm).abs() <= 3);
            assert_eq!(near.count(), 2, "{case}: each new track ends on an old one: {met:?}");
        }
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
        assert_eq!(ends(&h).len(), 2, "{case}");
    }
}

/// With the pads' spacing kept, a group finishes on arcs that end exactly as far apart as the pads lie,
/// whatever gap is asked for.
/// An arc only takes a track that runs straight on, so nothing may be left for a fan.
#[test]
fn a_group_with_kept_spacing_finishes_on_matching_arc_ends() {
    let mut h = armed();
    let [left, right] = [0, PITCH].map(|x| footprint_at(&h, x));
    let line = -2_540_000;
    let [first, second] = ["1", "2"].map(|number| pad_center(&h, &left, number));
    let gap_nm = {
        let project = h.state().session.project().unwrap();
        let rules = project.board_view(project.board_target().unwrap()).unwrap().effective_rules().values;
        (first.x_nm - second.x_nm).abs() - rules.preferred_track_width_nm
    };
    let half = json!({
        "layer": h.state().views.active.board.active_layer, "centerline": [p(0, 0), p(0, line), p(PITCH / 2, line)], "gap_nm": gap_nm,
        "corner_radius_nm": 500_000, "starts": [{"footprint":left,"pad":"1"}, {"footprint":left,"pad":"2"}],
        "expected_revision": h.state().session.revision(),
    });
    h.state_mut().run(ROUTE_BUNDLE, &half);
    assert_eq!(h.state().message, None);
    // Without the straight runs behind the bend, the old half ends on its two arcs.
    let level: Vec<_> = tracks(&h).iter().filter(|track| track.start.x_nm.max(track.end.x_nm) > PITCH / 4).map(|track| track.id).collect();
    assert_eq!(level.len(), 2);
    let delete = json!({"tracks": level, "expected_revision": h.state().session.revision()});
    h.state_mut().run(DELETE_TRACKS, &delete);
    assert_eq!(h.state().message, None);
    h.run();
    let arcs = h.state().session.project().unwrap().boards().next().unwrap().arc_tracks().to_vec();
    let open: Vec<Point> = arcs.iter().map(|arc| if arc.start.x_nm > arc.end.x_nm { arc.start } else { arc.end }).collect();
    assert_eq!(open.len(), 2);

    // The pads decide where the tracks lie, also with a much smaller gap asked for. The choice stays on.
    for asked_nm in [gap_nm, 200_000] {
        let revision = h.state().session.revision();
        let tool = &mut h.state_mut().views.active.board.tracks.bundle;
        tool.select(Size::Gap, asked_nm).unwrap();
        tool.select(Size::Radius, 0).unwrap();
        for number in ["1", "2"] {
            let pad = pad_center(&h, &right, number);
            click_board(&mut h, pad);
            assert_eq!(h.state().message, None);
        }
        let above = p(PITCH, line);
        if asked_nm == gap_nm {
            choose(&mut h, above, "Keep pad spacing");
        }
        click_board(&mut h, above);
        settled(&mut h);
        let beside = p((open[0].x_nm + open[1].x_nm) / 2 + 50_000, line + 40_000);
        previewed(&mut h, beside);
        assert_eq!(group(&h).requested().unwrap()["keep_start_spacing"], json!(true));
        click_board(&mut h, beside);
        published(&mut h, revision);
        assert_eq!((h.state().message.clone(), h.state().session.revision()), (None, revision + 1));
        for end in &open {
            let near = |at: Point| (at.x_nm - end.x_nm).abs() <= 3 && (at.y_nm - end.y_nm).abs() <= 3;
            let met = tracks(&h).iter().filter(|track| near(track.start) || near(track.end)).count();
            assert_eq!(met, 1, "gap {asked_nm}: a new track ends on the arc at {end:?}");
        }
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
    }
}

/// A pair at the edge of a group with kept spacing closes up about its own middle, which moves the middle
/// of the group. Routed from both sides, every track still ends on the one that comes from the other side.
#[test]
fn a_pair_at_the_edge_meets_its_other_half_with_kept_spacing() {
    // Three rows 2 mm apart from x = 5 mm to x = 25 mm; the nets of the upper two are a pair.
    let bytes = include_bytes!("../../../../examples/track-group-spacing.pc");
    let mut h = pair_board(false);
    let board = decode_packed(bytes).and_then(|packed| prepare_opened(packed.project)).unwrap();
    h.state_mut().session.open_snapshot(board);
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h.query_all_by_label("Fit board").next().unwrap().click();
    h.run();
    click(&mut h, "Activate layer Top");
    let rows = [5_000_000, 7_000_000, 9_000_000];
    let parts = |h: &Harness<'_, PcbApp>, x_nm: i64| -> Vec<String> {
        let project = h.state().session.project().unwrap();
        let board = project.board_view(project.board_target().unwrap()).unwrap();
        rows.map(|y_nm| board.footprints().find(|footprint| footprint.position == Point { x_nm, y_nm }).unwrap().id).to_vec()
    };
    let (left, right) = (parts(&h, 5_000_000), parts(&h, 25_000_000));
    let half = json!({
        "layer": h.state().views.active.board.active_layer, "centerline": [p(5_525_000, rows[1]), p(15_000_000, rows[1])],
        "gap_nm": 200_000, "pair_gap_nm": 200_000, "keep_start_spacing": true,
        "starts": left.iter().map(|part| json!({"footprint":part,"pad":"2"})).collect::<Vec<_>>(),
        "expected_revision": h.state().session.revision(),
    });
    h.state_mut().run(ROUTE_BUNDLE, &half);
    assert_eq!(h.state().message, None);
    h.run();
    let ends = |h: &Harness<'_, PcbApp>| -> Vec<Point> {
        tracks(h).iter().flat_map(|track| [track.start, track.end]).filter(|end| (end.x_nm - 15_000_000).abs() < 10).collect()
    };
    assert_eq!(ends(&h).len(), 3);
    let revision = h.state().session.revision();
    h.key_press_modifiers(Modifiers::SHIFT, Key::X);
    h.run();
    assert!(group(&h).tool);
    let tool = &mut h.state_mut().views.active.board.tracks.bundle;
    tool.select(Size::Gap, 200_000).unwrap();
    tool.select(Size::PairGap, 200_000).unwrap();
    for part in &right {
        let pad = pad_center(&h, part, "1");
        click_board(&mut h, pad);
        assert_eq!(h.state().message, None);
    }
    assert_eq!(group(&h).progress(), (3, false));
    choose(&mut h, p(20_000_000, rows[1]), "Keep pad spacing");
    let between = p(15_050_000, rows[1]);
    previewed(&mut h, between);
    let request = group(&h).requested().unwrap().clone();
    assert!(request.get("ends").is_none() && request["keep_start_spacing"] == json!(true), "they run straight on: {request}");
    click_board(&mut h, between);
    published(&mut h, revision);
    assert_eq!((h.state().message.clone(), h.state().session.revision()), (None, revision + 1));
    let met = ends(&h);
    assert_eq!(met.len(), 6);
    for end in &met {
        let near = met.iter().filter(|other| (other.x_nm - end.x_nm).abs() <= 3 && (other.y_nm - end.y_nm).abs() <= 3);
        assert_eq!(near.count(), 2, "each new track ends on an old one: {met:?}");
    }
}
