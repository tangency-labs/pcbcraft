//! Route › Pair drives `pcb.route_pair` through real canvas input: its preview is the command's
//! dry run and its commit the same command MCP calls, in one undo step.
use super::board_tracks::{at, tracks};
use super::*;
use pcbcraft_engine::{
    CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_FOOTPRINT, PLACE_SYMBOL, ROUTE_PAIR,
    board::{track::Track, update::INITIALIZE_BASELINE},
    nets,
    persistence::encode_documents,
    schematic::Point,
};

const MM: i64 = 1_000_000;
/// Centre-to-centre distance of the two 0402 footprints.
pub(super) const PITCH: i64 = 10_160_000;

/// A point in whole nanometres.
pub(super) fn p(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// Promote the net joining both parts' `terminal` pins and return its persistent ID. A
/// connectivity edit in a project with a board already gives every meaningful net a record
/// (generated net names), so `nets::PROMOTE` is usually a no-op here; the ID is read from the
/// registry's `nets` row whose identity anchor is that terminal. The component ID and terminal token
/// together identify the anchor.
fn promote(h: &mut Harness<'_, PcbApp>, symbol: &str, terminal: &str) -> String {
    let revision = h.state().session.revision();
    h.state_mut().run(nets::PROMOTE, &json!({"anchor":{"symbol":symbol,"terminal":terminal},"expected_revision":revision}));
    assert_eq!(h.state().message, None, "promote terminal {terminal}");
    let project = h.state().session.project().unwrap();
    // Every part here has one symbol, so both are in the same order.
    let index = project.symbols().iter().position(|candidate| candidate.id() == symbol).unwrap();
    let component: u64 = project.components().nth(index).unwrap().id().strip_prefix("component-").unwrap().parse().unwrap();
    let registry = project.inspect_net_registry().unwrap();
    let ids: Vec<_> = registry["nets"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|net| net["anchor"]["kind"] == "terminal" && net["anchor"]["object"] == component && net["anchor"]["terminal"] == terminal)
        .map(|net| net["id"].as_str().expect("the promoted net has a persistent ID").to_owned())
        .collect();
    assert_eq!(ids.len(), 1, "one net for terminal {terminal}: {registry}");
    ids[0].clone()
}

/// Two 0402 resistors 10.16 mm apart on Top copper, opened in PCB Layout. Terminal 1 joins pad 2
/// (the right pad) of the left part, at (0.525, 0) mm, to pad 1 (the left pad) of the right part;
/// terminal 2 joins the two other pads. With `pair`, terminal 1's net is the positive and
/// terminal 2's the negative member of the saved pair `USB_D`; otherwise both nets are
/// promoted but in no pair.
pub(crate) fn pair_board<'a>(pair: bool) -> Harness<'a, PcbApp> {
    pair_board_at(pair, p(0, 0))
}

/// [`pair_board`] with both parts moved by `origin`, so the left part's pad midpoint is there.
fn pair_board_at<'a>(pair: bool, origin: Point) -> Harness<'a, PcbApp> {
    board_with(pair, origin, false)
}

/// Where [`crowded_board`] has its third part.
pub(super) const BYSTANDER: Point = Point { x_nm: PITCH / 2, y_nm: 4 * MM };

/// [`pair_board`] with a third part at [`BYSTANDER`], whose two pads share a net of their own.
pub(super) fn crowded_board<'a>(pair: bool) -> Harness<'a, PcbApp> {
    board_with(pair, p(0, 0), true)
}

/// The boards above.
fn board_with<'a>(pair: bool, origin: Point, bystander: bool) -> Harness<'a, PcbApp> {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let mut symbols = Vec::new();
    for (index, mapping) in [json!({"1":"2","2":"1"}), json!({"1":"1","2":"2"})].into_iter().enumerate() {
        let revision = h.state().session.revision();
        h.state_mut().run(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":index as i64*10*MM,"y_nm":0,"expected_revision":revision}));
        let symbol = h.state().session.project().unwrap().symbols().last().unwrap().id();
        symbols.push(symbol.clone());
        let revision = h.state().session.revision();
        h.state_mut().run(
            PLACE_FOOTPRINT,
            &json!({"symbol":symbol,"definition":"resistor-0402","mapping":mapping,"x_nm":origin.x_nm + index as i64*PITCH,"y_nm":origin.y_nm,"expected_revision":revision}),
        );
        assert_eq!(h.state().message, None, "place footprint {index}");
    }
    for terminal in ["1", "2"] {
        let revision = h.state().session.revision();
        h.state_mut().run(
            CONNECT_PINS,
            &json!({"from":{"symbol":symbols[0],"terminal":terminal},"to":{"symbol":symbols[1],"terminal":terminal},"expected_revision":revision}),
        );
        assert_eq!(h.state().message, None, "connect terminal {terminal}");
    }
    if bystander {
        let revision = h.state().session.revision();
        h.state_mut().run(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":20*MM,"expected_revision":revision}));
        let symbol = h.state().session.project().unwrap().symbols().last().unwrap().id();
        h.state_mut().run(
            PLACE_FOOTPRINT,
            &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":BYSTANDER.x_nm,"y_nm":BYSTANDER.y_nm,"expected_revision":revision + 1}),
        );
        h.state_mut().run(
            CONNECT_PINS,
            &json!({"from":{"symbol":symbol,"terminal":"1"},"to":{"symbol":symbol,"terminal":"2"},"expected_revision":revision + 2}),
        );
        assert_eq!(h.state().message, None, "add the third part");
    }
    let revision = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":revision}));
    let revision = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BASELINE, &json!({"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    let positive = promote(&mut h, &symbols[0], "1");
    let negative = promote(&mut h, &symbols[0], "2");
    assert_ne!(positive, negative);
    if pair {
        let revision = h.state().session.revision();
        let id = nets::new_pair_id().unwrap();
        h.state_mut().run(nets::CREATE_PAIR, &json!({"pair":id,"name":"USB_D","positive":positive,"negative":negative,"expected_revision":revision}));
        assert_eq!(h.state().message, None, "create pair");
    }
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h.query_all_by_label("Fit board").next().unwrap().click();
    h.run();
    click(&mut h, "Activate layer Top");
    h
}

/// The footprint ID of the part placed at `x_nm`.
pub(super) fn footprint_at(h: &Harness<'_, PcbApp>, x_nm: i64) -> String {
    let project = h.state().session.project().unwrap();
    let board = project.board_view(project.board_target().unwrap()).unwrap();
    board.footprints().find(|footprint| footprint.position.x_nm == x_nm).unwrap().id
}

/// The centre of `footprint`'s pad `number`.
pub(super) fn pad_center(h: &Harness<'_, PcbApp>, footprint: &str, number: &str) -> Point {
    let project = h.state().session.project().unwrap();
    let board = project.board_view(project.board_target().unwrap()).unwrap();
    board.footprints().find(|candidate| candidate.id == footprint).unwrap().pads.into_iter().find(|pad| pad.number == number).unwrap().center
}

/// Click at a board point, then let the double-click window lapse.
pub(super) fn click_board(h: &mut Harness<'_, PcbApp>, point: Point) {
    let pos = at(h, point);
    click_canvas_at(h, pos);
    h.run_steps(20);
}

/// Hover a board point and poll until the pair tool shows a validated preview for it.
fn hover_until_previewed(h: &mut Harness<'_, PcbApp>, point: Point) {
    let pos = at(h, point);
    h.hover_at(pos);
    h.run();
    for _ in 0..300 {
        if h.state().views.active.board.tracks.pair.preview_tracks().is_some() {
            return;
        }
        h.step();
    }
    let pair = &h.state().views.active.board.tracks.pair;
    panic!(
        "no pair preview: {:?} for {:?} after {:?}",
        h.state().views.active.board.tracks.preparation_status(),
        pair.requested().map(|request| request["centerline"].to_string()),
        pair.fixed_centerline()
    );
}

/// A track's layer, width, start and end.
pub(super) type Row = (String, i64, (i64, i64), (i64, i64));

/// The board's copper tracks without their IDs, sorted, for comparing two routes.
pub(super) fn geometry(tracks: &[Track]) -> Vec<Row> {
    let mut rows: Vec<_> = tracks
        .iter()
        .map(|track| (track.layer.to_string(), track.width_nm, (track.start.x_nm, track.start.y_nm), (track.end.x_nm, track.end.y_nm)))
        .collect();
    rows.sort();
    rows
}

/// 6 arms the tool; clicking the left part's positive pad starts the pair on it and the
/// nearest negative pad of the same footprint, and fixes the start midway between them.
fn start_pair(h: &mut Harness<'_, PcbApp>) {
    start_pair_at(h, p(0, 0));
}

/// [`start_pair`] on a [`pair_board_at`] board moved by `origin`.
fn start_pair_at(h: &mut Harness<'_, PcbApp>, origin: Point) {
    h.key_press(Key::Num6);
    h.run();
    assert!(h.state().views.active.board.tracks.pair.tool, "6 arms Route › Pair");
    let left = footprint_at(h, origin.x_nm);
    click_board(h, pad_center(h, &left, "2"));
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().views.active.board.tracks.pair.fixed_centerline(), Some([origin].as_slice()));
}

/// 6 over a pad of a saved pair starts that pair without a click; elsewhere it only arms the tool.
#[test]
fn six_over_a_pair_pad_starts_the_pair() {
    let mut h = pair_board(true);
    let left = footprint_at(&h, 0);
    let pad = pad_center(&h, &left, "2");
    for (point, started) in [(p(0, -5_080_000), false), (pad, true)] {
        let pos = at(&h, point);
        h.hover_at(pos);
        h.run();
        h.key_press(Key::Num6);
        h.run();
        let pair = &h.state().views.active.board.tracks.pair;
        assert_eq!((pair.tool, pair.fixed_centerline().is_some(), h.state().message.as_ref()), (true, started, None));
    }
}

/// A held X that repeats in the same frame as a fresh 6 does not swallow it.
#[test]
fn a_repeated_x_does_not_hide_six_in_the_same_frame() {
    let mut h = pair_board(true);
    let pos = at(&h, p(0, -5_080_000));
    h.hover_at(pos);
    h.run();
    h.key_down(Key::X);
    h.run();
    assert!(h.state().views.active.board.tracks.tool, "X arms Route");
    // egui marks a second press of a held key as a repeat.
    for key in [Key::X, Key::Num6] {
        h.input_mut().events.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    }
    h.run();
    let prompt = "Route pair · Click a pad of a saved differential pair · Esc cancel";
    assert!(h.query_by_label(prompt).is_some(), "6 arms Route › Pair");
}

/// Where the pair joins above the left part, then on up, across and down into the right part.
const VERTICES: [(i64, i64); 3] = [(0, -1_270_000), (0, -2_540_000), (PITCH, -2_540_000)];

/// The pair's pitch, centre to centre, as the tool has it.
fn pitch(h: &Harness<'_, PcbApp>) -> i64 {
    use crate::board_tracks::pair::Size;
    let pair = &h.state().views.active.board.tracks.pair;
    pair.size(Size::Width) + pair.size(Size::Gap)
}

/// Where the pair joins for the first click of [`VERTICES`]: one pitch back down from the click,
/// where the coupled stub after the join ends.
fn join(h: &Harness<'_, PcbApp>) -> Point {
    p(0, -1_270_000 + pitch(h))
}

/// The preview drawn while hovering the far pads is exactly what the command's dry run reports
/// for the request the tool made, and that request names both start and both end pads.
#[test]
fn pair_preview_tracks_match_the_command_dry_run() {
    let mut h = pair_board(true);
    let revision = h.state().session.revision();
    start_pair(&mut h);
    for (x, y) in VERTICES {
        click_board(&mut h, p(x, y));
    }
    let right = footprint_at(&h, PITCH);
    let at = pad_center(&h, &right, "2");
    hover_until_previewed(&mut h, at);
    let pair = &h.state().views.active.board.tracks.pair;
    let request = pair.requested().unwrap().clone();
    let [positive, negative] = pair.preview_tracks().unwrap().map(<[Point]>::to_vec);
    assert_eq!(request["dry_run"], true);
    // Square to the end pads, centred on them, before the tracks split.
    let line = json!([join(&h), p(0, -1_270_000), p(0, -2_540_000), p(PITCH, -2_540_000), p(PITCH, -1_650_000), p(PITCH, -1_200_000)]);
    assert_eq!(request["centerline"], line, "the centerline starts where the pair joins");
    assert_eq!(request["end_positive"], json!({"footprint":right,"pad":"1"}), "the far partner pad is on the positive net");
    assert_eq!(request["end_negative"], json!({"footprint":right,"pad":"2"}));
    let reply = h.state_mut().session.execute(ROUTE_PAIR, &request).unwrap();
    let points = |member: &str| serde_json::from_value::<Vec<Point>>(reply["route_pair"][member]["points"].clone()).unwrap();
    assert_eq!((positive, negative), (points("positive"), points("negative")));
    assert_eq!(h.state().session.revision(), revision, "previews edit nothing");
}

/// Hover a board point and poll until the pair tool shows a validated preview for a request
/// that `accept`s, returning that request.
fn preview_where(h: &mut Harness<'_, PcbApp>, point: Point, accept: impl Fn(&Value) -> bool) -> Value {
    let pos = at(h, point);
    h.hover_at(pos);
    h.run();
    for _ in 0..300 {
        let pair = &h.state().views.active.board.tracks.pair;
        if let Some(request) = pair.requested().filter(|request| accept(request) && pair.preview_tracks().is_some()) {
            return request.clone();
        }
        h.step();
    }
    panic!("no matching pair preview: {:?}", h.state().views.active.board.tracks.preparation_status());
}

/// Whether a previewed track takes its 45° leg next to its pad, towards its partner.
fn turns_at_pad(track: &[Point]) -> bool {
    // The 45° leg starts nearer the pad than the end of the track: a straight way out of the pad
    // copper may come before it.
    let start = track[0];
    let along = |point: Point| (point.x_nm - start.x_nm).abs().max((point.y_nm - start.y_nm).abs());
    let diagonal = track.windows(2).position(|leg| leg[0].x_nm != leg[1].x_nm && leg[0].y_nm != leg[1].y_nm);
    let end = track.last().map_or(0, |last| along(*last));
    diagonal.is_some_and(|index| 2 * along(track[index]) < end)
}

/// Review of #85: from the two close pads of one 0402, the pair starts at the pointer until the
/// first click fixes where it joins. Before that, `/` switches where the tracks converge, next
/// to the pads or next to the pair, and the request names it; after it, `/` flips the posture.
#[test]
fn the_first_click_fixes_the_join_and_slash_switches_where_the_tracks_converge() {
    let mut h = pair_board(true);
    start_pair(&mut h);
    let click = p(0, -2_540_000);
    let first = preview_where(&mut h, click, |_| true);
    let join = p(0, click.y_nm + pitch(&h));
    assert_eq!(first["centerline"], json!([join, click]), "the pair joins one stub before the pointer and ends there");
    assert_eq!(first.get("start_converge"), None, "the command chooses until / does");
    let at_pads = turns_at_pad(h.state().views.active.board.tracks.pair.preview_tracks().unwrap()[0]);

    h.key_press(Key::Slash);
    h.run();
    let other = if at_pads { "pair" } else { "pads" };
    preview_where(&mut h, click, |request| request["start_converge"] == other);
    let tracks = h.state().views.active.board.tracks.pair.preview_tracks().unwrap();
    assert_ne!(turns_at_pad(tracks[0]), at_pads, "/ moved where they converge: {tracks:?}");
    h.key_press(Key::Slash);
    h.run();
    let back = if at_pads { "pads" } else { "pair" };
    preview_where(&mut h, click, |request| request["start_converge"] == back);

    click_board(&mut h, click);
    assert_eq!(h.state().message, None);
    let pair = &h.state().views.active.board.tracks.pair;
    assert!(pair.joined());
    let pair = &h.state().views.active.board.tracks.pair;
    assert_eq!(pair.fixed_centerline(), Some([p(0, 0), join, click].as_slice()), "the pair ends at the click, one pitch after the join");
    let posture = |h: &Harness<'_, PcbApp>| h.state().views.active.board.tracks.pair.requested().map(|request| request["centerline"].clone());
    let right = p(PITCH / 2, -5_080_000);
    let before = preview_where(&mut h, right, |request| request["centerline"][0] == json!(join));
    assert_eq!(before["start_converge"], json!(back), "the choice stays with the route");
    h.key_press(Key::Slash);
    h.run();
    preview_where(&mut h, right, |request| request["centerline"] != before["centerline"]);
    assert_ne!(posture(&h), Some(before["centerline"].clone()), "after the join, / flips the posture");

    h.key_press(Key::Backspace);
    h.run();
    assert_eq!(h.state().views.active.board.tracks.pair.fixed_centerline(), Some([p(0, 0)].as_slice()), "Backspace takes the join and its stub");
}

#[test]
fn undo_rebuilds_pair_preview_ink_before_rehover() {
    let mut h = pair_board(true);
    h.state_mut().preferences.hatch_unconfirmed_previews = true;
    start_pair(&mut h);
    let join = p(0, -1_270_000);
    hover_until_previewed(&mut h, join);
    click_board(&mut h, join);
    let fixed = |h: &Harness<'_, PcbApp>| h.state().views.active.board.tracks.pair.fixed_tracks().map(|paths| paths.map(<[Point]>::to_vec));
    let stub_paths = fixed(&h).unwrap();
    let next = p(0, -2_540_000);
    hover_until_previewed(&mut h, next);
    click_board(&mut h, next);
    let extended = fixed(&h).unwrap();
    assert_ne!(extended, stub_paths);
    h.key_press(Key::Backspace);
    h.run();
    hover_until_previewed(&mut h, next);
    assert_eq!(fixed(&h), Some(stub_paths));
    assert_eq!(h.state().views.active.board.tracks.pair.preview_tracks().unwrap().map(<[Point]>::to_vec), extended);
    h.key_press(Key::Backspace);
    h.run();
    hover_until_previewed(&mut h, join);
    assert_eq!(fixed(&h), None, "the re-hovered join must hatch from the pads");
}

/// User report on 0.3.0: the first click fixed the join there and the coupled stub ran on one
/// pitch past it, so the placed pair ended beyond the click. The preview and the placed pair now
/// end at the click, with the join one stub before it.
#[test]
fn the_pair_ends_at_the_clicked_join() {
    let mut h = pair_board(true);
    start_pair(&mut h);
    let click = p(0, -3_810_000);
    preview_where(&mut h, click, |request| request["centerline"].as_array().and_then(|line| line.last()) == Some(&json!(click)));
    let [positive, negative] = h.state().views.active.board.tracks.pair.preview_tracks().unwrap().map(<[Point]>::to_vec);
    for point in positive.iter().chain(&negative) {
        assert!(point.y_nm >= click.y_nm, "the preview runs past the pointer to {point:?}");
    }
    click_board(&mut h, click);
    assert_eq!(h.state().message, None);
    let pair = &h.state().views.active.board.tracks.pair;
    assert_eq!(pair.fixed_centerline(), Some([p(0, 0), p(0, click.y_nm + pitch(&h)), click].as_slice()), "the pair ends at the click");
}

/// User report on 0.3.0: with Offset on, a pointer a little beside the pair's line planned a
/// sideways step whose bends did not fit before it, and the preview ran on past the pointer until
/// they did. Now no centerline vertex lies farther along the run than the pointer, sharp or
/// rounded; a step without room waits on the pair's line.
#[test]
fn an_offset_pair_preview_never_runs_past_the_pointer() {
    let mut h = pair_board(true);
    assert!(h.state_mut().views.active.camera.set_snap_nm(127_000));
    start_pair(&mut h);
    click_board(&mut h, p(0, -2_540_000));
    assert_eq!(h.state().message, None);
    h.key_press(Key::O);
    h.run();
    for radius in [0, 500_000] {
        h.state_mut().views.active.board.tracks.pair.select(crate::board_tracks::pair::Size::Radius, radius).unwrap();
        for pointer in [p(127_000, -2_794_000), p(-127_000, -3_048_000), p(254_000, -3_302_000), p(1_270_000, -3_175_000), p(381_000, -6_350_000)] {
            let before = h.state().views.active.board.tracks.pair.requested().cloned();
            let request = preview_where(&mut h, pointer, |request| Some(request) != before.as_ref());
            let line: Vec<Point> = serde_json::from_value(request["centerline"].clone()).unwrap();
            assert!(line.iter().all(|point| point.y_nm >= pointer.y_nm), "radius {radius}: past the pointer {pointer:?}: {request}");
        }
    }
}

/// Escape drops an unfinished pair route without editing and keeps the tool armed; a second
/// Escape disarms it. Backspace removes the last fixed vertex.
#[test]
fn escape_drops_the_pair_route_without_editing() {
    let mut h = pair_board(true);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    start_pair(&mut h);
    for (x, y) in VERTICES {
        click_board(&mut h, p(x, y));
    }
    h.key_press(Key::Backspace);
    h.run();
    assert_eq!(h.state().views.active.board.tracks.pair.fixed_centerline(), Some([p(0, 0), join(&h), p(0, -1_270_000), p(0, -2_540_000)].as_slice()));
    h.key_press(Key::Escape);
    h.run();
    let pair = &h.state().views.active.board.tracks.pair;
    assert!(pair.tool && !pair.routing(), "Escape drops the route but keeps the tool");
    h.key_press(Key::Escape);
    h.run();
    assert!(!h.state().views.active.board.tracks.pair.tool);
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// GUI/MCP parity (#85): finishing on the far pads publishes exactly the tracks `pcb.route_pair`
/// adds for the same pair, pads, centerline, width and gap, as one undo step.
#[test]
fn pair_commit_equals_the_mcp_route_pair_result() {
    let mut h = pair_board(true);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    start_pair(&mut h);
    for (x, y) in VERTICES {
        click_board(&mut h, p(x, y));
    }
    let right = footprint_at(&h, PITCH);
    let end = pad_center(&h, &right, "1");
    hover_until_previewed(&mut h, end);
    click_board(&mut h, end);
    for _ in 0..300 {
        if h.state().session.revision() != revision {
            break;
        }
        h.step();
    }
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1, "both tracks are one edit");
    let pair = &h.state().views.active.board.tracks.pair;
    assert!(pair.tool && !pair.routing(), "the tool stays armed for the next pair");
    let gui = geometry(&tracks(&h));
    assert!(gui.len() >= 6, "{gui:?}");

    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before, "one Undo removes both tracks");

    let project = h.state().session.project().unwrap();
    let left = footprint_at(&h, 0);
    let width = h.state().views.active.board.tracks.pair.size(crate::board_tracks::pair::Size::Width);
    let gap = h.state().views.active.board.tracks.pair.size(crate::board_tracks::pair::Size::Gap);
    let params = json!({
        "pair": project.differential_pairs()[0].id,
        "layer": h.state().views.active.board.active_layer,
        "centerline": [join(&h), p(0, -1_270_000), p(0, -2_540_000), p(PITCH, -2_540_000), p(PITCH, -1_650_000), p(PITCH, -1_200_000)],
        "width_nm": width, "gap_nm": gap,
        "start_positive": {"footprint":left,"pad":"2"}, "start_negative": {"footprint":left,"pad":"1"},
        "end_positive": {"footprint":right,"pad":"1"}, "end_negative": {"footprint":right,"pad":"2"},
        "expected_revision": h.state().session.revision(),
    });
    h.state_mut().session.execute(ROUTE_PAIR, &params).unwrap();
    assert_eq!(geometry(&tracks(&h)), gui, "the canvas and MCP add the same tracks");
}

/// With a corner radius in the ribbon, the request carries it and both tracks of each bend are
/// added as arcs about one centre, and the steps at the pads as arcs too, in one undo step.
#[test]
fn a_corner_radius_rounds_the_routed_pair() {
    let mut h = pair_board(true);
    let revision = h.state().session.revision();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    start_pair(&mut h);
    let size = crate::board_tracks::pair::Size::Radius;
    let pair = &mut h.state_mut().views.active.board.tracks.pair;
    assert!(pair.select(size, -1).is_err());
    pair.select(size, 500_000).unwrap();
    // The first vertex is the join, below both bends.
    for (x, y) in VERTICES {
        click_board(&mut h, p(x, y));
    }
    let right = footprint_at(&h, PITCH);
    let end = pad_center(&h, &right, "1");
    hover_until_previewed(&mut h, end);
    assert_eq!(h.state().views.active.board.tracks.pair.requested().unwrap()["corner_radius_nm"], 500_000);
    click_board(&mut h, end);
    for _ in 0..300 {
        if h.state().session.revision() != revision {
            break;
        }
        h.step();
    }
    assert_eq!(h.state().message, None);
    let arcs = h.state().session.project().unwrap().boards().next().unwrap().arc_tracks().to_vec();
    let centers: std::collections::BTreeSet<_> = arcs.iter().map(|arc| (arc.center.x_nm, arc.center.y_nm)).collect();
    // Two bends share a centre between the tracks; each track's two steps at either end do not.
    assert_eq!((arcs.len(), centers.len()), (12, 10));
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// The keys and the wheel with Alt held change the corner radius of the live preview without moving
/// the pointer, dropping the draft or zooming; the plain wheel still zooms.
#[test]
fn the_corner_radius_steps_while_the_preview_is_live() {
    let mut h = pair_board(true);
    start_pair(&mut h);
    click_board(&mut h, p(0, -2_540_000));
    hover_until_previewed(&mut h, p(5_080_000, -5_080_000));
    let radius = |h: &Harness<'_, PcbApp>| {
        let pair = &h.state().views.active.board.tracks.pair;
        assert!(pair.routing());
        (pair.size(crate::board_tracks::pair::Size::Radius), pair.requested().unwrap()["corner_radius_nm"].as_i64().unwrap_or(0))
    };
    assert_eq!(radius(&h), (0, 0));
    h.key_press(Key::Period);
    h.run();
    let (first, requested) = radius(&h);
    assert!(first > 0 && requested == first);
    let zoom = h.state().views.active.camera.zoom();
    let wheel = |modifiers| egui::Event::MouseWheel {
        source: egui::MouseWheelSource::Unknown,
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0., 2.),
        phase: egui::TouchPhase::Move,
        modifiers,
    };
    h.event(wheel(Modifiers::ALT));
    h.run();
    let (larger, requested) = radius(&h);
    assert!(larger > first && requested == larger);
    assert_eq!(h.state().views.active.camera.zoom(), zoom);
    for _ in 0..2 {
        h.key_press(Key::Comma);
        h.run();
    }
    assert_eq!(radius(&h), (first, first));
    h.key_press(Key::Comma);
    h.run();
    assert_eq!(radius(&h), (0, 0), "a step below the smallest radius is a sharp corner");
    h.event(wheel(Modifiers::NONE));
    h.run();
    assert!(h.state().views.active.camera.zoom() > zoom);
    assert_eq!(radius(&h), (0, 0));
}

/// A pad whose net is in no saved pair explains why in the status bar, starts nothing and
/// leaves the tool armed and the board unchanged.
#[test]
fn a_pad_outside_every_pair_reports_a_status_message() {
    let mut h = pair_board(false);
    let revision = h.state().session.revision();
    h.key_press(Key::Num6);
    h.run();
    let left = footprint_at(&h, 0);
    let at = pad_center(&h, &left, "2");
    click_board(&mut h, at);
    let message = h.state().message.clone().unwrap_or_default();
    assert!(message.contains("is not in a saved differential pair"), "{message}");
    assert!(matches!(h.state().dialog, crate::Dialog::None), "no dialog opens");
    let pair = &h.state().views.active.board.tracks.pair;
    assert!(pair.tool && !pair.routing());
    assert_eq!(h.state().session.revision(), revision);
}

/// While routing, only the far pads of the pair are marked as ends. A pad of another net names that
/// net at the pointer, and a click on it says where to go instead of fixing a vertex on it. Just
/// beside the pad the route goes on as usual.
#[test]
fn a_pad_of_another_net_explains_why_the_pair_cannot_end_there() {
    let mut h = crowded_board(true);
    h.key_press(Key::Num6);
    h.run();
    let [left, right, other] = [0, PITCH, BYSTANDER.x_nm].map(|x| footprint_at(&h, x));
    assert!(h.state().views.active.board.tracks.end_pads().is_none(), "nothing is marked before the route starts");
    let start = pad_center(&h, &left, "2");
    click_board(&mut h, start);
    let revision = h.state().session.revision();
    assert_eq!(marked(&h), [(right.clone(), "1".to_owned()), (right, "2".to_owned())]);

    let wrong = pad_center(&h, &other, "1");
    let pos = at(&h, wrong);
    h.hover_at(pos);
    h.run();
    let reason = h.state().views.active.board.tracks.pair.off_route().expect("the pad is not on the pair").to_owned();
    assert!(reason.starts_with("Pad 1 is on ") && reason.ends_with(", not on this pair"), "{reason}");
    click_board(&mut h, wrong);
    assert_eq!(h.state().message, Some(format!("{reason}. Click an outlined pad to finish there.")));
    let pair = &h.state().views.active.board.tracks.pair;
    assert_eq!(pair.fixed_centerline().map(<[_]>::len), Some(1), "no vertex on the pad");
    assert_eq!(h.state().session.revision(), revision);

    // A join the command accepts: a click now waits for its dry run, and a join along the start
    // pads' axis is refused because one track would pass the other pad.
    let pos = at(&h, p(0, -2 * MM));
    h.hover_at(pos);
    h.run();
    assert_eq!(h.state().views.active.board.tracks.pair.off_route(), None);
    click_board(&mut h, p(0, -2 * MM));
    assert_eq!(h.state().message, None, "the next vertex takes the message away");

    // On the other layer these pads have no copper to end on.
    h.hover_at(pos);
    h.run();
    h.key_press(Key::V);
    for _ in 0..300 {
        h.run();
        if !h.state().views.active.board.tracks.pair.via_pending() {
            break;
        }
    }
    assert!(!h.state().views.active.board.tracks.pair.via_pending());
    assert_eq!(h.state().message, None);
    assert_eq!(marked(&h), []);
    h.key_press(Key::Backspace);
    h.run();
    assert_eq!(marked(&h).len(), 2);
}

/// A pair routed from both sides meets in the middle: near the open ends of the first half the
/// second runs straight into them, though its own grid misses their line, with and without a bend
/// fixed before and with sharp and rounded corners.
#[test]
fn a_pair_routed_from_both_sides_meets_in_the_middle() {
    let mut h = pair_board(true);
    let [left, right] = [0, PITCH].map(|x| footprint_at(&h, x));
    let (middle, line) = (5 * MM, -2_547_300);
    // Close enough that a pointer 2 mm from the open ends is well clear of their snap.
    let shown = |h: &Harness<'_, PcbApp>| at(h, p(middle + 2 * MM, line)).x - at(h, p(middle, line)).x;
    if shown(&h) < 40. {
        let zoom = h.state().views.active.camera.zoom() * 40. / shown(&h);
        h.state_mut().views.active.camera.set_zoom(zoom);
        h.run();
    }
    for radius in [0, 300_000] {
        let pair = &mut h.state_mut().views.active.board.tracks.pair;
        pair.select(crate::board_tracks::pair::Size::Radius, radius).unwrap();
        let [width, gap] = [crate::board_tracks::pair::Size::Width, crate::board_tracks::pair::Size::Gap].map(|size| pair.size(size));
        let mut half = json!({
            "pair": h.state().session.project().unwrap().differential_pairs()[0].id,
            "layer": h.state().views.active.board.active_layer,
            "centerline": [p(0, 0), p(0, line), p(middle, line)],
            "width_nm": width, "gap_nm": gap,
            "start_positive": {"footprint":left,"pad":"2"}, "start_negative": {"footprint":left,"pad":"1"},
            "expected_revision": h.state().session.revision(),
        });
        if radius > 0 {
            half["corner_radius_nm"] = json!(radius);
        }
        h.state_mut().run(ROUTE_PAIR, &half);
        assert_eq!(h.state().message, None);
        h.run();
        let ends = |h: &Harness<'_, PcbApp>| -> Vec<Point> {
            tracks(h).iter().flat_map(|track| [track.start, track.end]).filter(|end| (end.x_nm - middle).abs() < 10).collect()
        };
        assert_eq!(ends(&h).len(), 2);
        for bend in [Some(p(PITCH, -2_540_000)), None] {
            let revision = h.state().session.revision();
            if !h.state().views.active.board.tracks.pair.tool {
                h.key_press(Key::Num6);
                h.run();
            }
            let start = pad_center(&h, &right, "1");
            click_board(&mut h, start);
            if let Some(bend) = bend {
                click_board(&mut h, bend);
                // Away from the ends the route is free.
                hover_until_previewed(&mut h, p(middle + 2 * MM, -2_540_000));
                let request = h.state().views.active.board.tracks.pair.requested().unwrap();
                assert_ne!(request["centerline"].as_array().unwrap().last().unwrap()["y_nm"], line);
            } else {
                h.key_press_modifiers(Modifiers::COMMAND, Key::Slash);
                h.run();
            }
            hover_until_previewed(&mut h, p(middle + 50_000, line + 40_000));
            // Tracks farther apart would miss the open ends, so these are no longer offered.
            let select = |h: &mut Harness<'_, PcbApp>, gap_nm| {
                h.state_mut().views.active.board.tracks.pair.select(crate::board_tracks::pair::Size::Gap, gap_nm).unwrap();
                h.run();
                let request = h.state().views.active.board.tracks.pair.requested().unwrap();
                request["centerline"].as_array().unwrap().last().unwrap()["y_nm"] == line
            };
            assert!(!select(&mut h, 1_000_000));
            assert!(select(&mut h, gap));
            hover_until_previewed(&mut h, p(middle + 50_000, line + 40_000));
            click_board(&mut h, p(middle + 50_000, line + 40_000));
            for _ in 0..300 {
                if h.state().session.revision() != revision {
                    break;
                }
                h.step();
            }
            assert_eq!(h.state().message, None, "radius {radius}, bend {bend:?}");
            assert_eq!(h.state().session.revision(), revision + 1, "a click on the ends finishes the route");
            let met = ends(&h);
            assert_eq!(met.len(), 4);
            for end in &met {
                let near = met.iter().filter(|other| (other.x_nm - end.x_nm).abs() <= 6 && (other.y_nm - end.y_nm).abs() <= 6).count();
                assert_eq!(near, 2, "each new track ends on an old one: {met:?}");
            }
            h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
            h.run();
            assert_eq!(ends(&h).len(), 2);
        }
        h.key_press_modifiers(Modifiers::COMMAND, Key::Slash);
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
        assert!(tracks(&h).is_empty());
    }
}

/// The pads marked as ends of the route in progress, by footprint and number.
pub(super) fn marked(h: &Harness<'_, PcbApp>) -> Vec<(String, String)> {
    let ends = h.state().views.active.board.tracks.end_pads().expect("a route is in progress");
    let project = h.state().session.project().unwrap();
    let board = project.board_view(project.board_target().unwrap()).unwrap();
    let pads = board.footprints().flat_map(|footprint| {
        let id = footprint.id.clone();
        footprint.pads.into_iter().map(move |pad| (id.clone(), pad.number, pad.center))
    });
    let marked = pads.filter(|(footprint, number, center)| ends.contains(footprint, number, |middle| middle == *center));
    let mut marked: Vec<_> = marked.map(|(footprint, number, _)| (footprint, number)).collect();
    marked.sort();
    marked
}

/// A validated preview belongs to its request: moving the pointer withdraws it until the new
/// request is answered, and an edit from another client drops the draft and its preview.
#[test]
fn a_stale_pair_preview_is_discarded() {
    let mut h = pair_board(true);
    start_pair(&mut h);
    click_board(&mut h, p(0, -2_540_000));
    hover_until_previewed(&mut h, p(5_080_000, -2_540_000));
    let first = h.state().views.active.board.tracks.pair.requested().unwrap().clone();

    // Move without letting the worker answer: the older result is not the current preview.
    let pos = at(&h, p(7_620_000, -2_540_000));
    h.hover_at(pos);
    h.step();
    let pair = &h.state().views.active.board.tracks.pair;
    assert_ne!(pair.requested(), Some(&first));
    if let Some([positive, _]) = pair.preview_tracks() {
        assert_eq!(positive.last().map(|end| end.x_nm), Some(7_620_000), "only a result for the new request is shown: {positive:?}");
    }
    hover_until_previewed(&mut h, p(7_620_000, -2_540_000));
    assert_eq!(
        h.state().views.active.board.tracks.pair.requested().unwrap()["centerline"].as_array().unwrap().last().unwrap(),
        &json!(p(7_620_000, -2_540_000))
    );

    // Another client's edit changes the revision the draft was captured at.
    let revision = h.state().session.revision();
    h.state_mut().run("project.rename", &json!({"name":"Changed elsewhere"}));
    h.run();
    let pair = &h.state().views.active.board.tracks.pair;
    assert!(!pair.routing() && pair.preview_tracks().is_none(), "the stale draft and its preview are dropped");
    assert_eq!(h.state().session.revision(), revision + 1);
}

/// The copper layer ID with this name.
fn layer_named(h: &Harness<'_, PcbApp>, name: &str) -> String {
    let project = h.state().session.project().unwrap();
    let board = project.boards().next().unwrap();
    board.layers().into_iter().find(|layer| layer.name == name).unwrap().id.to_string()
}

/// Hover a board point and press V, as when dropping a via pair mid-route.
fn via_pair_at(h: &mut Harness<'_, PcbApp>, point: Point) {
    let pos = at(h, point);
    h.hover_at(pos);
    h.run();
    h.key_press(Key::V);
    h.run_steps(40);
}

/// After **V**, a pointer behind the via pair, off to one side, routes straight back on the other
/// layer: the point moves onto the line and the preview shows the via pair and both tracks.
#[test]
fn a_pointer_behind_a_via_pair_routes_straight_back() {
    let mut h = pair_board(true);
    start_pair(&mut h);
    click_board(&mut h, p(0, -1_270_000));
    click_board(&mut h, p(0, -5_080_000));
    via_pair_at(&mut h, p(0, -7_620_000));
    hover_until_previewed(&mut h, p(400_000, -3_810_000));
    let pair = &h.state().views.active.board.tracks.pair;
    assert_eq!(pair.preview_vias().map(<[Point]>::len), Some(2), "{:?}", h.state().views.active.board.tracks.preparation_status());
    let request = pair.requested().unwrap();
    let centerline: Vec<Point> = serde_json::from_value(request["centerline"].clone()).unwrap();
    assert!(centerline.last().unwrap().y_nm > -7_620_000, "return leg must extend beyond the vias: {centerline:?}");
    let via = centerline.iter().position(|at| *at == p(0, -7_620_000)).unwrap();
    assert_eq!(centerline[via + 1].x_nm, 0, "leave the via straight back: {centerline:?}");
    assert!(centerline[via + 1].y_nm > centerline[via].y_nm);
    assert_eq!(centerline.last(), Some(&p(508_000, -3_810_000)), "then reach the snapped pointer");
}

/// After **V**, open ends to the side of the via pair, on its line or slightly off it, are reached
/// with the via pair in place: the route leaves it straight on and bends after that (#1571).
#[test]
fn open_ends_beside_a_via_pair_are_reached_after_its_straight_exit() {
    let via = p(5_080_000, -7_620_000);
    for (off, radius) in [(40_000, 0), (-40_000, 0), (0, 0), (40_000, 300_000), (-40_000, 300_000)] {
        let mut h = pair_board(true);
        let bottom = layer_named(&h, "Bottom");
        let right = footprint_at(&h, PITCH);
        let pair = &mut h.state_mut().views.active.board.tracks.pair;
        pair.select(crate::board_tracks::pair::Size::Radius, radius).unwrap();
        let [width, gap] = [crate::board_tracks::pair::Size::Width, crate::board_tracks::pair::Size::Gap].map(|size| pair.size(size));
        // The half from the right pads comes back on Bottom and ends above the via pair to come.
        let ends = p(via.x_nm + off, -5_080_000);
        let half = json!({
            "pair": h.state().session.project().unwrap().differential_pairs()[0].id,
            "layer": layer_named(&h, "Top"),
            "centerline": [p(PITCH, 0), p(PITCH, -2_540_000), p(7_620_000, -2_540_000), p(ends.x_nm, -2_540_000), ends],
            "layer_changes": [{"at":2,"layer":bottom}],
            "width_nm": width, "gap_nm": gap,
            "start_positive": {"footprint":right,"pad":"1"}, "start_negative": {"footprint":right,"pad":"2"},
            "expected_revision": h.state().session.revision(),
        });
        h.state_mut().run(ROUTE_PAIR, &half);
        assert_eq!(h.state().message, None);
        h.run();

        start_pair(&mut h);
        click_board(&mut h, p(0, -1_270_000));
        click_board(&mut h, p(0, via.y_nm));
        via_pair_at(&mut h, via);
        let case = format!("{off} nm off, radius {radius}");
        hover_until_previewed(&mut h, ends);
        let pair = &h.state().views.active.board.tracks.pair;
        let request = pair.requested().unwrap().clone();
        assert_eq!(pair.preview_vias().map(<[Point]>::len), Some(2), "{case}: {:?}", h.state().views.active.board.tracks.preparation_status());
        let line: Vec<Point> = serde_json::from_value(request["centerline"].clone()).unwrap();
        assert_eq!(line.last(), Some(&ends), "{case}");
        let at_via = request["layer_changes"][0]["at"].as_u64().unwrap() as usize;
        assert_eq!(line[at_via], via, "{case}: the via pair stays");
        assert!(line[at_via + 1].y_nm == via.y_nm && line[at_via + 1].x_nm > via.x_nm, "{case}: straight on from it: {line:?}");

        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let revision = h.state().session.revision();
        click_board(&mut h, ends);
        for _ in 0..300 {
            if h.state().session.revision() != revision {
                break;
            }
            h.step();
        }
        assert_eq!((h.state().message.clone(), h.state().session.revision()), (None, revision + 1), "{case}");
        let gui = (geometry(&tracks(&h)), via_geometry(&h));
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before, "{case}: one Undo");
        let mut params = request;
        params.as_object_mut().unwrap().remove("dry_run");
        params["expected_revision"] = json!(h.state().session.revision());
        h.state_mut().session.execute(ROUTE_PAIR, &params).unwrap();
        assert_eq!((geometry(&tracks(&h)), via_geometry(&h)), gui, "{case}: the canvas and MCP add the same copper");
    }
}

/// Board vias as `(centre, diameter, drill)`, sorted, for comparing two routes.
fn via_geometry(h: &Harness<'_, PcbApp>) -> Vec<((i64, i64), i64, i64)> {
    let mut rows: Vec<_> = super::board_tracks::vias(h).iter().map(|via| ((via.at.x_nm, via.at.y_nm), via.diameter_nm, via.drill_nm)).collect();
    rows.sort();
    rows
}

/// GUI/MCP parity for layer changes (#85): V mid-route fixes the pointer's centerline point,
/// places a via pair there and moves the view to Bottom; a second V comes back to Top, and
/// Backspace removes a vertex together with its via pair. The preview shows the vias, and
/// finishing on the far pads publishes exactly the tracks and vias `pcb.route_pair` adds for
/// the same `layer_changes`, in one undo step.
#[test]
fn v_switches_the_pair_through_via_pairs_like_the_command() {
    let mut h = pair_board(true);
    let (top, bottom) = (layer_named(&h, "Top"), layer_named(&h, "Bottom"));
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    start_pair(&mut h);
    click_board(&mut h, p(0, -1_270_000));
    let join = join(&h);
    click_board(&mut h, p(0, -2_540_000));
    via_pair_at(&mut h, p(2_540_000, -2_540_000));
    let pair = &h.state().views.active.board.tracks.pair;
    assert_eq!(pair.fixed_centerline(), Some([p(0, 0), join, p(0, -1_270_000), p(0, -2_540_000), p(2_540_000, -2_540_000)].as_slice()));
    assert_eq!(pair.layer_changes(), Some([(4, bottom.clone())].as_slice()));
    assert_eq!(h.state().views.active.board.active_layer.as_deref(), Some(bottom.as_str()), "the view follows the via pair");

    // Backspace removes the via vertex and its pair, and the view returns to Top.
    h.key_press(Key::Backspace);
    h.run();
    let pair = &h.state().views.active.board.tracks.pair;
    assert_eq!(pair.fixed_centerline(), Some([p(0, 0), join, p(0, -1_270_000), p(0, -2_540_000)].as_slice()));
    assert!(pair.layer_changes().is_some_and(<[_]>::is_empty), "the via pair went with its vertex");
    assert_eq!(h.state().views.active.board.active_layer.as_deref(), Some(top.as_str()));

    via_pair_at(&mut h, p(2_540_000, -2_540_000));
    hover_until_previewed(&mut h, p(5_080_000, -2_540_000));
    assert_eq!(h.state().views.active.board.tracks.pair.preview_vias().map(<[Point]>::len), Some(2), "the preview shows the via pair");
    via_pair_at(&mut h, p(7_620_000, -2_540_000));
    assert_eq!(h.state().views.active.board.active_layer.as_deref(), Some(top.as_str()));
    click_board(&mut h, p(PITCH, -2_540_000));
    let right = footprint_at(&h, PITCH);
    let end = pad_center(&h, &right, "1");
    hover_until_previewed(&mut h, end);
    let request = h.state().views.active.board.tracks.pair.requested().unwrap().clone();
    assert_eq!(request["layer_changes"], json!([{"at":3,"layer":bottom},{"at":4,"layer":top}]), "counted from the join");
    click_board(&mut h, end);
    for _ in 0..300 {
        if h.state().session.revision() != revision {
            break;
        }
        h.step();
    }
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1, "tracks and vias are one edit");
    let gui = (geometry(&tracks(&h)), via_geometry(&h));
    assert_eq!(gui.1.len(), 4, "two via pairs");
    assert!(gui.0.iter().any(|(layer, ..)| *layer == bottom), "the middle run is on Bottom");

    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before, "one Undo removes tracks and vias");

    let mut params = request.clone();
    params.as_object_mut().unwrap().remove("dry_run");
    params["expected_revision"] = json!(h.state().session.revision());
    h.state_mut().session.execute(ROUTE_PAIR, &params).unwrap();
    assert_eq!((geometry(&tracks(&h)), via_geometry(&h)), gui, "the canvas and MCP add the same tracks and vias");
}

/// GUI regression (#85): with the start pads' midpoint off a fine 0.127 mm grid, a vertex
/// clicked straight above the start and a pointer then moved 90° to the right still preview.
/// Snapped to the board grid, the vertex left a sliver 45° leg near the start that the right
/// turn reversed, and the command refused every preview ("turns by more than 90°"). Snapped to
/// the grid laid from the midpoint, the pair runs straight up and then right.
#[test]
fn a_pair_starts_cleanly_from_pads_off_a_fine_grid() {
    let origin = p(37_000, 21_000);
    let mut h = pair_board_at(true, origin);
    assert!(h.state_mut().views.active.camera.set_snap_nm(127_000));
    start_pair_at(&mut h, origin);
    let up = p(origin.x_nm, origin.y_nm - 2_540_000);
    click_board(&mut h, up);
    assert_eq!(h.state().message, None);
    let join = p(up.x_nm, up.y_nm + pitch(&h));
    assert_eq!(
        h.state().views.active.board.tracks.pair.fixed_centerline(),
        Some([origin, join, up].as_slice()),
        "the pair ends at the click, on the midpoint's grid"
    );
    let right = p(origin.x_nm + 5_080_000, up.y_nm);
    hover_until_previewed(&mut h, right);
    let request = h.state().views.active.board.tracks.pair.requested().unwrap().clone();
    let line = request["centerline"].as_array().unwrap();
    assert_eq!(line[..2], [json!(join), json!(up)], "the first click fixed where the pair joins");
    assert_eq!(line.last(), Some(&json!(right)));
}

/// The focused PCB view's `board.route_tool` in `inspect_editor`.
fn route_tool(h: &Harness<'_, PcbApp>) -> Value {
    let inspection = crate::window_commands::inspect_editor(h.state());
    let view = inspection["views"].as_array().unwrap().iter().find(|view| view["focused"] == true).expect("a focused view").clone();
    assert!(view["board"].is_object(), "the focused view is a PCB view: {view}");
    view["board"]["route_tool"].clone()
}

/// Route › Pair armed from the Route menu stays armed when the pointer then moves onto the
/// canvas, and starts a pair there, as arming it with 6 over the canvas does. `inspect_editor`
/// names it as the view's `route_tool`.
#[test]
fn pair_armed_from_the_route_menu_survives_entering_the_canvas() {
    let mut h = pair_board(true);
    assert_eq!(route_tool(&h), Value::Null, "nothing is armed yet");
    click(&mut h, "Route menu");
    click(&mut h, "Pair");
    assert!(h.state().views.active.board.tracks.pair.tool, "the menu row arms the tool");
    let left = footprint_at(&h, 0);
    let pad = pad_center(&h, &left, "2");
    for point in [p(PITCH / 2, -2 * MM), p(0, -2 * MM), pad] {
        let pos = at(&h, point);
        h.hover_at(pos);
        h.run();
        assert!(h.state().views.active.board.tracks.pair.tool, "still armed over the canvas at {point:?}");
    }
    assert_eq!(route_tool(&h), "pair");
    click_board(&mut h, pad);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().views.active.board.tracks.pair.fixed_centerline(), Some([p(0, 0)].as_slice()));
}

/// The route controls keep working while Ctrl is held to leave the grid, as for a single track.
#[test]
fn pair_route_keys_work_while_ctrl_bypasses_the_grid() {
    let mut h = pair_board(true);
    start_pair(&mut h);
    for (x, y) in VERTICES {
        click_board(&mut h, p(x, y));
    }
    h.key_press_modifiers(Modifiers::CTRL, Key::Backspace);
    h.run();
    assert_eq!(h.state().views.active.board.tracks.pair.fixed_centerline(), Some([p(0, 0), join(&h), p(0, -1_270_000), p(0, -2_540_000)].as_slice()));
    h.key_press_modifiers(Modifiers::CTRL, Key::Escape);
    h.run();
    let pair = &h.state().views.active.board.tracks.pair;
    assert!(pair.tool && !pair.routing(), "Ctrl+Escape drops the route");
}

/// Choosing Pair again while a finished route is still being applied lets that route complete,
/// and choosing it while a dimension is being placed puts the dimension tool away.
#[test]
fn arming_pair_keeps_a_finished_route_and_drops_the_dimension_tool() {
    let mut h = pair_board(true);
    h.state_mut().start_dimension();
    h.run();
    assert!(h.state().views.active.board.dimension.tool);
    h.state_mut().start_route_pair();
    h.run();
    assert!(!h.state().views.active.board.dimension.tool);
    assert!(h.state().views.active.board.tracks.pair.tool);

    let left = footprint_at(&h, 0);
    let start = pad_center(&h, &left, "2");
    click_board(&mut h, start);
    for (x, y) in VERTICES {
        click_board(&mut h, p(x, y));
    }
    let revision = h.state().session.revision();
    let right = footprint_at(&h, PITCH);
    let end = pad_center(&h, &right, "1");
    hover_until_previewed(&mut h, end);
    let pos = at(&h, end);
    h.state_mut().views.active.board.tracks.pause_publication(true);
    // The app repaints until the route is published, so it cannot settle here.
    h.drag_at(pos);
    h.run_steps(1);
    h.drop_at(pos);
    for _ in 0..300 {
        h.step();
        if h.state().views.active.board.tracks.publication_waits() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(h.state().views.active.board.tracks.publication_waits(), "the route is prepared and held back");
    h.state_mut().start_route_pair();
    h.run_steps(5);
    assert!(h.state().views.active.board.tracks.committing(), "choosing Pair again leaves the finished route in place");
    assert_eq!(h.state().session.revision(), revision);

    h.state_mut().views.active.board.tracks.pause_publication(false);
    for _ in 0..300 {
        if h.state().session.revision() != revision {
            break;
        }
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(h.state().session.revision(), revision + 1, "the finished pair is published: {:?}", h.state().message);
}

/// Text left in a size field when the tool was put away is gone when the tool is chosen again,
/// and leaving an unchanged field is not a choice of size.
#[test]
fn pair_size_fields_start_from_the_current_size() {
    use crate::board_tracks::pair::Size;
    let mut h = pair_board(true);
    h.key_press(Key::Num6);
    h.run();
    let shown = h.state().views.active.board.tracks.pair.text.clone();
    let pair = &mut h.state_mut().views.active.board.tracks.pair;
    pair.text[0] = "9".into();
    pair.editing[0] = true;
    h.key_press(Key::Escape);
    h.run();
    h.key_press(Key::Num6);
    h.run();
    assert_eq!(h.state().views.active.board.tracks.pair.text, shown);

    let width = h.state().views.active.board.tracks.pair.size(Size::Width);
    h.get_by_label("Differential pair track width").focus();
    h.run();
    assert!(h.state().views.active.board.tracks.pair.editing[0]);
    h.get_by_label("Differential pair gap").focus();
    h.run();
    let pair = &h.state().views.active.board.tracks.pair;
    assert_eq!((pair.size(Size::Width), pair.chosen(Size::Width)), (width, None));
}

/// A menu or chooser open elsewhere pauses the tool but keeps the fixed vertices.
#[test]
fn an_open_chooser_keeps_the_pair_route() {
    let mut h = pair_board(true);
    start_pair(&mut h);
    click_board(&mut h, p(0, -2_540_000));
    let fixed = h.state().views.active.board.tracks.pair.fixed_centerline().map(<[Point]>::to_vec);
    egui::Popup::open_id(&h.ctx, egui::Id::unique("pair_chooser_fixture"));
    assert!(egui::Popup::is_any_open(&h.ctx));
    h.step();
    assert_eq!(h.state().views.active.board.tracks.pair.fixed_centerline().map(<[Point]>::to_vec), fixed);
    egui::Popup::close_all(&h.ctx);
    h.run();
    assert_eq!(h.state().views.active.board.tracks.pair.fixed_centerline().map(<[Point]>::to_vec), fixed);
}

/// V over the join's stub adds no vertex that turns back along it: the via pair goes on the
/// stub's end, as a click there adds nothing.
#[test]
fn v_on_the_join_stub_puts_the_via_pair_on_its_end() {
    let mut h = pair_board(true);
    let bottom = layer_named(&h, "Bottom");
    start_pair(&mut h);
    let stub = p(0, -1_270_000);
    click_board(&mut h, stub);
    let join = join(&h);
    via_pair_at(&mut h, p(0, (join.y_nm + stub.y_nm) / 2));
    let pair = &h.state().views.active.board.tracks.pair;
    assert_eq!(pair.fixed_centerline(), Some([p(0, 0), join, stub].as_slice()));
    assert_eq!(pair.layer_changes(), Some([(2, bottom.clone())].as_slice()));
    h.key_press(Key::Period);
    h.run();
    assert_eq!(h.state().views.active.board.tracks.pair.fixed_centerline(), Some([p(0, 0), join, stub].as_slice()));
    h.key_press(Key::Comma);
    h.run();
    // Just past the stub's end it goes there too, and the route still previews on the new layer.
    via_pair_at(&mut h, stub);
    via_pair_at(&mut h, p(0, stub.y_nm - 58_000));
    let pair = &h.state().views.active.board.tracks.pair;
    assert_eq!((pair.fixed_centerline().map(<[Point]>::len), pair.layer_changes()), (Some(3), Some([(2, bottom)].as_slice())));
    hover_until_previewed(&mut h, p(0, -5_080_000));
    assert_eq!(h.state().views.active.board.tracks.pair.preview_vias().map(<[Point]>::len), Some(2));
}

/// Correcting a size field clears that field's error, but not a notice it does not own.
#[test]
fn a_corrected_pair_size_clears_its_own_error() {
    for unrelated in [false, true] {
        let mut h = pair_board(true);
        h.key_press(Key::Num6);
        h.run();
        let field = "Differential pair track width";
        let enter = |h: &mut Harness<'_, PcbApp>, text: &str| {
            h.get_by_label(field).click();
            h.run();
            assert!(h.state().views.active.board.tracks.pair.editing[0]);
            h.state_mut().views.active.board.tracks.pair.text[0] = text.into();
            h.state_mut().views.active.board.tracks.pair.edited[0] = true;
            h.get_by_label("Differential pair gap").click();
            h.run();
        };
        enter(&mut h, "-1");
        let pair = &h.state().views.active.board.tracks.pair;
        let seen = (&h.state().message, &pair.text, pair.editing, pair.edited, pair.size(crate::board_tracks::pair::Size::Width));
        assert!(h.state().message.as_deref().is_some_and(|message| message.starts_with("Pair width: ")), "{seen:?}");
        if unrelated {
            h.state_mut().message = Some("Save failed".into());
        }
        enter(&mut h, "10");
        let expected = unrelated.then(|| "Save failed".to_owned());
        assert_eq!(h.state().message, expected);
    }
}

/// A successful pickup removes only a previous pair refusal, never an unrelated host notice.
#[test]
fn a_valid_pair_pickup_clears_only_its_own_refusal() {
    for unrelated in [false, true] {
        let mut h = pair_board(true);
        h.key_press(Key::Num6);
        h.run();
        click_board(&mut h, p(0, -2_540_000));
        assert!(h.state().message.is_some());
        if unrelated {
            h.state_mut().message = Some("Save failed".into());
        }
        let left = footprint_at(&h, 0);
        let pad = pad_center(&h, &left, "2");
        click_board(&mut h, pad);
        assert!(h.state().views.active.board.tracks.pair.routing());
        assert_eq!(h.state().message.as_deref(), unrelated.then_some("Save failed"));
    }
}

/// End publishes the fixed route, even if an uncommitted preview points somewhere else.
#[test]
fn end_finishes_the_fixed_pair() {
    let mut h = pair_board(true);
    let revision = h.state().session.revision();
    start_pair(&mut h);
    for (x, y) in VERTICES {
        click_board(&mut h, p(x, y));
    }
    h.key_press(Key::End);
    h.run_steps(40);
    assert_eq!(h.state().session.revision(), revision + 1, "{:?}", h.state().message);
    assert!(!h.state().views.active.board.tracks.pair.routing());
}

/// An invalid turn cannot move the fixed prefix, and a size change cannot move an earlier join.
#[test]
fn a_refused_turn_and_size_change_leave_fixed_pair_vertices_alone() {
    use crate::board_tracks::pair::Size;
    let mut h = pair_board(true);
    start_pair(&mut h);
    for (x, y) in VERTICES {
        click_board(&mut h, p(x, y));
    }
    let pair = &h.state().views.active.board.tracks.pair;
    let fixed = pair.fixed_centerline().unwrap().to_vec();
    let gap = pair.size(Size::Gap);
    assert!(h.state_mut().views.active.board.tracks.pair.select(Size::Gap, gap + 600_000).is_err());
    let pair = &mut h.state_mut().views.active.board.tracks.pair;
    pair.select(Size::Radius, 600_000).unwrap();
    assert_eq!(pair.fixed_centerline(), Some(fixed.as_slice()));
    pair.select(Size::Radius, 0).unwrap();
    click_board(&mut h, p(PITCH / 2, -2_540_000));
    let pair = &h.state().views.active.board.tracks.pair;
    assert_eq!(pair.fixed_centerline(), Some(fixed.as_slice()));
    assert_eq!(pair.size(Size::Gap), gap);
    assert!(h.state().message.is_some());
}

/// A via step that turns back along the fixed route leaves the draft and active layer intact.
#[test]
fn a_refused_via_step_preserves_the_pair_prefix_and_layer() {
    let mut h = pair_board(true);
    let top = layer_named(&h, "Top");
    let revision = h.state().session.revision();
    start_pair(&mut h);
    for (x, y) in VERTICES {
        click_board(&mut h, p(x, y));
    }
    let fixed = h.state().views.active.board.tracks.pair.fixed_centerline().unwrap().to_vec();

    via_pair_at(&mut h, p(PITCH / 2, -2_540_000));

    let board = &h.state().views.active.board;
    assert_eq!(board.tracks.pair.fixed_centerline(), Some(fixed.as_slice()));
    assert!(board.tracks.pair.layer_changes().is_some_and(<[_]>::is_empty));
    assert_eq!(board.active_layer.as_deref(), Some(top.as_str()));
    assert_eq!(h.state().session.revision(), revision);
    assert!(h.state().message.is_some());
}

/// The active board's pair length readout in its current display unit.
fn pair_readout(h: &Harness<'_, PcbApp>) -> Option<String> {
    let state = h.state();
    state.views.active.board.tracks.pair_readout(
        state.views.active.input(&state.session),
        state.views.active.board.active_layer.as_deref(),
        state.views.active.board.target,
        state.session.revision(),
        state.preferences.units,
    )
}

/// Expected readout text formatted from a `pcb.route_pair` report in `unit`.
fn expected_readout(report: &Value, unit: pcbcraft_chrome::units::Unit) -> String {
    let fmt = |nm: i64| pcbcraft_chrome::units::label(nm, unit);
    let pos_start = report["positive"]["fan_in_nm"]["start"].as_i64().unwrap();
    let neg_start = report["negative"]["fan_in_nm"]["start"].as_i64().unwrap();
    let end = match (report["positive"]["fan_in_nm"]["end"].as_i64(), report["negative"]["fan_in_nm"]["end"].as_i64()) {
        (Some(pos), Some(neg)) => format!("+ {} / − {}", fmt(pos), fmt(neg)),
        _ => "—".to_owned(),
    };
    let pos_coupled = report["positive"]["coupled_nm"].as_i64().unwrap();
    let neg_coupled = report["negative"]["coupled_nm"].as_i64().unwrap();
    let coupled = if pos_coupled == neg_coupled { fmt(pos_coupled) } else { format!("+ {} / − {}", fmt(pos_coupled), fmt(neg_coupled)) };
    format!(
        "{} · uncoupled start + {} / − {}, end {} · coupled {} · skew {}",
        report["name"].as_str().unwrap(),
        fmt(pos_start),
        fmt(neg_start),
        end,
        coupled,
        fmt(report["skew_nm"].as_i64().unwrap()),
    )
}

/// While previewing, the status bar reports uncoupled start/end lengths, coupled length and skew
/// from the same dry-run report MCP gets, shows a dash without end pads, follows the display unit,
/// and clears on cancel.
#[test]
fn pair_preview_reports_uncoupled_lengths_at_both_ends() {
    use pcbcraft_chrome::units::Unit;
    let mut h = pair_board(true);
    start_pair(&mut h);
    assert_eq!(pair_readout(&h), None, "nothing reported before a validated preview");

    // Hovering a free point shows start uncoupled lengths and a dash for the unattached end.
    hover_until_previewed(&mut h, p(0, -2_540_000));
    h.run();
    let open_request = h.state().views.active.board.tracks.pair.requested().unwrap().clone();
    let open_reply = h.state_mut().session.execute(ROUTE_PAIR, &open_request).unwrap();
    let expected_open = expected_readout(&open_reply["route_pair"], h.state().preferences.units);
    assert!(expected_open.contains(", end — · "), "{expected_open}");
    assert_eq!(pair_readout(&h).as_deref(), Some(expected_open.as_str()));
    assert!(h.query_by_label(expected_open.as_str()).is_some(), "readout appears in status bar: {expected_open}");

    // Routing to the far pads reports uncoupled lengths at both ends, and follows display units.
    for (x, y) in VERTICES {
        click_board(&mut h, p(x, y));
    }
    let right = footprint_at(&h, PITCH);
    let right_pad = pad_center(&h, &right, "1");
    hover_until_previewed(&mut h, right_pad);
    let end_request = h.state().views.active.board.tracks.pair.requested().unwrap().clone();
    let end_reply = h.state_mut().session.execute(ROUTE_PAIR, &end_request).unwrap();
    for unit in [Unit::Mm, Unit::Mil] {
        h.state_mut().preferences.units = unit;
        h.run();
        let expected = expected_readout(&end_reply["route_pair"], unit);
        assert!(!expected.contains("end —"), "{expected}");
        assert_eq!(pair_readout(&h).as_deref(), Some(expected.as_str()));
        assert!(h.query_by_label(expected.as_str()).is_some(), "status bar updates for {unit:?}: {expected}");
    }

    // Hovering a refused turn suppresses the stale preview readout rather than showing old numbers.
    let refused_pos = at(&h, p(PITCH / 2, -2_540_000));
    h.hover_at(refused_pos);
    h.run();
    for _ in 0..300 {
        if h.state().views.active.board.tracks.preparation_status().as_deref().is_some_and(|s| s != "Preparing route" && s != "Route prepared") {
            break;
        }
        h.step();
    }
    h.run();
    assert_eq!(pair_readout(&h), None, "a refused preview does not show stale lengths");

    // Cancelling drops the draft and clears the preview readout.
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(pair_readout(&h), None);
}

/// Finishing a pair keeps its length readout in the status bar until undo, another edit, a new
/// pair start, or leaving the tool, and updates if the display unit changes.
#[test]
fn finished_pair_keeps_the_length_readout_until_undo_or_next_edit() {
    use pcbcraft_chrome::units::Unit;
    let mut h = pair_board(true);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    start_pair(&mut h);
    for (x, y) in VERTICES {
        click_board(&mut h, p(x, y));
    }
    let right = footprint_at(&h, PITCH);
    let end = pad_center(&h, &right, "1");
    hover_until_previewed(&mut h, end);
    let request = h.state().views.active.board.tracks.pair.requested().unwrap().clone();
    let preview_reply = h.state_mut().session.execute(ROUTE_PAIR, &request).unwrap();
    click_board(&mut h, end);
    for _ in 0..300 {
        if h.state().session.revision() != revision {
            break;
        }
        h.step();
    }
    h.run();
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    assert!(!h.state().views.active.board.tracks.pair.routing());

    for unit in [Unit::Mm, Unit::Mil] {
        h.state_mut().preferences.units = unit;
        h.run();
        let expected = expected_readout(&preview_reply["route_pair"], unit);
        assert_eq!(pair_readout(&h).as_deref(), Some(expected.as_str()));
        assert!(h.query_by_label(expected.as_str()).is_some(), "finished readout in status bar for {unit:?}: {expected}");
    }

    // One undo removes both tracks and clears the finished readout immediately.
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(pair_readout(&h), None);

    // Finish again and verify starting a new draft clears the prior finished readout.
    let revision = h.state().session.revision();
    let left = footprint_at(&h, 0);
    let left_pad = pad_center(&h, &left, "2");
    click_board(&mut h, left_pad);
    for (x, y) in VERTICES {
        click_board(&mut h, p(x, y));
    }
    hover_until_previewed(&mut h, end);
    click_board(&mut h, end);
    for _ in 0..300 {
        if h.state().session.revision() != revision {
            break;
        }
        h.step();
    }
    h.run();
    assert!(pair_readout(&h).is_some(), "finished readout is shown before starting a new draft");
    click_board(&mut h, left_pad);
    assert_eq!(pair_readout(&h), None, "starting a new draft clears the prior finished readout");
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(pair_readout(&h), None);
}

/// End-to-end USB pair from an MCU (SOIC-8, D+ pin 7 / D- pin 6) to a 4-pin connector (D+ pin 2 /
/// D- pin 3): one start click on D+ breaks out both legs at the net class's rule width and gap,
/// finishing on the connector reaches both pins, uncoupled lengths are reported for both ends in
/// GUI and MCP, and one undo step removes both tracks and clears the readout.
#[test]
fn usb_pair_from_mcu_to_connector_meets_the_breakout_and_finish_test() {
    use crate::board_tracks::pair::Size;
    use pcbcraft_engine::{net_classes, nets::ClassTarget};
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));

    // Place an 8-pin MCU (SOIC-8 at origin) and a 4-pin connector (header-1x04-254 at x = 20 mm).
    let revision = h.state().session.revision();
    h.state_mut().run(PLACE_SYMBOL, &json!({"definition":"header-8","x_nm":0,"y_nm":0,"expected_revision":revision}));
    let mcu_sym = h.state().session.project().unwrap().symbols().last().unwrap().id();
    let revision = h.state().session.revision();
    h.state_mut().run(
        PLACE_FOOTPRINT,
        &json!({
            "symbol": mcu_sym,
            "definition": "soic8",
            "mapping": {"1":"1","2":"2","3":"3","4":"4","5":"5","6":"6","7":"7","8":"8"},
            "x_nm": 0, "y_nm": 0,
            "expected_revision": revision,
        }),
    );
    assert_eq!(h.state().message, None, "place MCU footprint");

    let revision = h.state().session.revision();
    h.state_mut().run(PLACE_SYMBOL, &json!({"definition":"header-4","x_nm":20*MM,"y_nm":0,"expected_revision":revision}));
    let conn_sym = h.state().session.project().unwrap().symbols().last().unwrap().id();
    let revision = h.state().session.revision();
    h.state_mut().run(
        PLACE_FOOTPRINT,
        &json!({
            "symbol": conn_sym,
            "definition": "header-1x04-254",
            "mapping": {"1":"1","2":"2","3":"3","4":"4"},
            "x_nm": 20 * MM, "y_nm": 0,
            "expected_revision": revision,
        }),
    );
    assert_eq!(h.state().message, None, "place connector footprint");

    // Connect MCU pin 7 (D+) -> connector pin 2 and MCU pin 6 (D-) -> connector pin 3.
    for (mcu_pin, conn_pin) in [("7", "2"), ("6", "3")] {
        let revision = h.state().session.revision();
        h.state_mut().run(
            CONNECT_PINS,
            &json!({"from":{"symbol":mcu_sym,"terminal":mcu_pin},"to":{"symbol":conn_sym,"terminal":conn_pin},"expected_revision":revision}),
        );
        assert_eq!(h.state().message, None, "connect USB pin {mcu_pin}->{conn_pin}");
    }

    let revision = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":revision}));
    let revision = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BASELINE, &json!({"expected_revision":revision}));
    assert_eq!(h.state().message, None);

    let d_plus = promote(&mut h, &mcu_sym, "7");
    let d_minus = promote(&mut h, &mcu_sym, "6");
    let pair_id = nets::new_pair_id().unwrap();
    let revision = h.state().session.revision();
    h.state_mut().run(nets::CREATE_PAIR, &json!({"pair":pair_id,"name":"USB_D","positive":d_plus,"negative":d_minus,"expected_revision":revision}));
    assert_eq!(h.state().message, None, "create USB_D pair");

    // Assign a net class with explicit width and clearance rules distinct from the board defaults.
    let (rule_width_nm, rule_gap_nm) = (300_000, 260_000);
    let revision = h.state().session.revision();
    h.state_mut().run(
        net_classes::CREATE,
        &json!({
            "name": "USB_DIFF",
            "rules": {
                "min_track_width_nm": 150_000,
                "preferred_track_width_nm": rule_width_nm,
                "clearance_nm": rule_gap_nm,
            },
            "expected_revision": revision,
        }),
    );
    assert_eq!(h.state().message, None, "create USB_DIFF net class");
    let class_id = h.state().session.project().unwrap().net_classes().definitions.iter().find(|c| c.name == "USB_DIFF").unwrap().id;
    let project_id = h.state().session.project().unwrap().id();
    let scope = h.state().session.project().unwrap().net_scope();
    for net in [&d_plus, &d_minus] {
        let net_uuid = uuid::Uuid::parse_str(net).unwrap();
        let target = ClassTarget::Persistent { project: project_id, scope, net: net_uuid };
        let revision = h.state().session.revision();
        h.state_mut().run(nets::SET_CLASSES, &json!({"target":target,"classes":[class_id],"expected_revision":revision}));
        assert_eq!(h.state().message, None, "assign USB_DIFF class to {net}");
    }

    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h.query_all_by_label("Fit board").next().unwrap().click();
    h.run();
    click(&mut h, "Activate layer Top");

    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    let mcu = footprint_at(&h, 0);
    let conn = footprint_at(&h, 20 * MM);

    // 1. One start click on MCU D+ (pin 7) breaks out both legs at rule width and gap.
    h.key_press(Key::Num6);
    h.run();
    let mcu_dp = pad_center(&h, &mcu, "7");
    click_board(&mut h, mcu_dp);
    assert_eq!(h.state().message, None);
    let pair = &h.state().views.active.board.tracks.pair;
    assert_eq!(pair.size(Size::Width), rule_width_nm, "adopts class width rule");
    assert_eq!(pair.size(Size::Gap), rule_gap_nm, "adopts class clearance as gap");
    assert_eq!(pair.fixed_centerline(), Some([p(2_700_000, 0)].as_slice()), "midpoint of SOIC-8 pins 7 & 6");

    let join = p(6_510_000, 0);
    hover_until_previewed(&mut h, join);
    let breakout_request = h.state().views.active.board.tracks.pair.requested().unwrap().clone();
    assert_eq!(breakout_request["width_nm"], rule_width_nm);
    assert_eq!(breakout_request["gap_nm"], rule_gap_nm);
    assert_eq!(breakout_request["start_positive"], json!({"footprint":mcu,"pad":"7"}));
    assert_eq!(breakout_request["start_negative"], json!({"footprint":mcu,"pad":"6"}));
    assert!(pair_readout(&h).is_some_and(|text| text.starts_with("USB_D · uncoupled start ") && text.contains(", end — · ")));
    click_board(&mut h, join);
    assert_eq!(h.state().message, None);

    // 2. Clicking connector D+ (pin 2) finishes onto both connector pins (2 and 3).
    let conn_dp = pad_center(&h, &conn, "2");
    hover_until_previewed(&mut h, conn_dp);
    let finish_request = h.state().views.active.board.tracks.pair.requested().unwrap().clone();
    assert_eq!(finish_request["end_positive"], json!({"footprint":conn,"pad":"2"}));
    assert_eq!(finish_request["end_negative"], json!({"footprint":conn,"pad":"3"}));
    let mcp_preview = h.state_mut().session.execute(ROUTE_PAIR, &finish_request).unwrap();
    let report = &mcp_preview["route_pair"];
    assert_eq!(report["coupled"]["gap_nm"], json!({"min": rule_gap_nm, "max": rule_gap_nm}));
    for member in ["positive", "negative"] {
        let row = &report[member];
        assert_eq!(row["routed"]["path"]["status"], "measured", "{member} reaches connector pin");
        let start_uncoupled = row["fan_in_nm"]["start"].as_i64().unwrap();
        let end_uncoupled = row["fan_in_nm"]["end"].as_i64().unwrap();
        assert!(start_uncoupled > 0 && end_uncoupled > 0, "{member} reports uncoupled length at both ends");
        assert_ne!(start_uncoupled, end_uncoupled, "MCU (1.27 mm) and connector (2.54 mm) have distinct fan lengths");
    }

    click_board(&mut h, conn_dp);
    for _ in 0..300 {
        if h.state().session.revision() != revision {
            break;
        }
        h.step();
    }
    h.run();
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1, "one commit for both legs");
    let routed = tracks(&h);
    assert!(routed.len() >= 6 && routed.iter().all(|t| t.width_nm == rule_width_nm), "every track uses rule width");

    // 3. Uncoupled lengths for both ends stay reported in the status bar after finish.
    let expected = expected_readout(report, h.state().preferences.units);
    assert_eq!(pair_readout(&h).as_deref(), Some(expected.as_str()));
    assert!(h.query_by_label(expected.as_str()).is_some(), "status bar shows post-finish readout: {expected}");

    // 4. One undo step removes both tracks and clears the readout.
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before, "one Undo removes both legs");
    assert_eq!(pair_readout(&h), None, "undo clears the readout");
}

/// While a pair draft is open, an edit, undo or external layer change suppresses the preview
/// readout immediately—before the next canvas pass drops the draft—so the status bar never flashes
/// lengths from a superseded revision or layer.
#[test]
fn stale_draft_readout_is_suppressed_before_next_interact_on_edit_undo_and_layer_change() {
    let mut h = pair_board(true);
    let top = layer_named(&h, "Top");
    let bottom = layer_named(&h, "Bottom");

    // 1. An edit while a preview is open suppresses pair_readout before canvas interact runs.
    start_pair(&mut h);
    click_board(&mut h, p(0, -1_270_000));
    hover_until_previewed(&mut h, p(0, -2_540_000));
    h.run();
    let shown = pair_readout(&h).expect("preview readout is visible");
    assert!(h.query_by_label(shown.as_str()).is_some());

    h.state_mut().run("project.rename", &json!({"name":"Changed elsewhere"}));
    assert!(h.state().views.active.board.tracks.pair.routing(), "draft is still open before the next canvas pass");
    assert_eq!(pair_readout(&h), None, "revision change suppresses preview readout immediately");
    h.step();
    assert!(h.query_by_label(shown.as_str()).is_none(), "status bar does not flash stale lengths on the edit frame");
    assert!(!h.state().views.active.board.tracks.pair.routing(), "canvas pass drops the stale draft");

    // 2. Undo while a preview is open suppresses the status bar readout on that same frame.
    let left = footprint_at(&h, 0);
    let start = pad_center(&h, &left, "2");
    click_board(&mut h, start);
    click_board(&mut h, p(0, -1_270_000));
    hover_until_previewed(&mut h, p(0, -2_540_000));
    h.run();
    let shown = pair_readout(&h).expect("preview readout before undo");
    assert!(h.query_by_label(shown.as_str()).is_some());

    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.step();
    assert!(h.query_by_label(shown.as_str()).is_none(), "status bar does not flash stale lengths on the Undo frame");
    assert_eq!(pair_readout(&h), None);
    h.run();

    // 3. An external active-layer change suppresses pair_readout before canvas interact drops the draft.
    click_board(&mut h, start);
    click_board(&mut h, p(0, -1_270_000));
    hover_until_previewed(&mut h, p(0, -2_540_000));
    h.run();
    let shown = pair_readout(&h).expect("preview readout before layer change");
    assert_eq!(h.state().views.active.board.active_layer.as_deref(), Some(top.as_str()));

    h.state_mut().views.active.board.active_layer = Some(bottom);
    assert!(h.state().views.active.board.tracks.pair.routing(), "draft is still open before the next canvas pass");
    assert_eq!(pair_readout(&h), None, "layer change suppresses preview readout immediately");
    h.step();
    assert!(h.query_by_label(shown.as_str()).is_none(), "status bar does not flash stale lengths on the layer-change frame");
    assert!(!h.state().views.active.board.tracks.pair.routing(), "canvas pass drops the draft on layer change");
}

/// Removing a via pair with Backspace, changing width/gap/radius with `PairTool::select`, or
/// toggling sideways offset invalidates the preview readout immediately before any new dry run
/// completes.
#[test]
fn pair_readout_clears_immediately_on_via_backspace_size_select_and_offset_toggle() {
    use crate::board_tracks::pair::Size;
    let mut h = pair_board(true);
    let top = layer_named(&h, "Top");
    let bottom = layer_named(&h, "Bottom");

    // 1. Backspace removing a via pair clears the stale preview readout immediately.
    start_pair(&mut h);
    click_board(&mut h, p(0, -1_270_000));
    click_board(&mut h, p(0, -2_540_000));
    via_pair_at(&mut h, p(2_540_000, -2_540_000));
    hover_until_previewed(&mut h, p(5_080_000, -2_540_000));
    h.run();
    let via_shown = pair_readout(&h).expect("preview readout on bottom layer after via pair");
    assert_eq!(h.state().views.active.board.active_layer.as_deref(), Some(bottom.as_str()));
    assert!(h.query_by_label(via_shown.as_str()).is_some());

    // Keep the pointer outside the canvas so Backspace cannot immediately start a new hover dry run.
    h.hover_at(egui::pos2(2., 2.));
    h.run();
    assert_eq!(pair_readout(&h).as_deref(), Some(via_shown.as_str()), "last preview stays current while pointer leaves canvas");

    h.key_press(Key::Backspace);
    h.step();
    assert_eq!(h.state().views.active.board.active_layer.as_deref(), Some(top.as_str()), "Backspace returns view to Top");
    assert!(h.state().views.active.board.tracks.pair.layer_changes().is_some_and(<[_]>::is_empty));
    assert_eq!(pair_readout(&h), None, "Backspace removing a via pair clears the stale preview readout");
    assert!(h.query_by_label(via_shown.as_str()).is_none(), "status bar does not show deleted via-pair lengths");
    h.step();
    assert_eq!(pair_readout(&h), None, "readout stays cleared on the following frame too");
    assert!(h.query_by_label(via_shown.as_str()).is_none());

    // 2. Changing width, gap or corner radius clears the preview readout immediately before the new dry run finishes.
    h.key_press(Key::Escape);
    h.run();
    let left = footprint_at(&h, 0);
    let start = pad_center(&h, &left, "2");
    click_board(&mut h, start);
    click_board(&mut h, p(0, -1_270_000));
    let preview_pt = p(3_810_000, -3_810_000);
    for (size, delta) in [(Size::Width, 50_000), (Size::Gap, 50_000), (Size::Radius, 200_000)] {
        hover_until_previewed(&mut h, preview_pt);
        h.run();
        let before = pair_readout(&h).expect("validated preview before size change");
        assert!(h.query_by_label(before.as_str()).is_some());
        let next = h.state().views.active.board.tracks.pair.size(size) + delta;

        h.state_mut().views.active.board.tracks.pair.select(size, next).unwrap();
        assert_eq!(pair_readout(&h), None, "{size:?} change clears preview readout immediately before next dry run");
        h.step();
        assert!(h.query_by_label(before.as_str()).is_none(), "status bar does not flash stale lengths after {size:?} change");

        // Re-selecting an unchanged value preserves a validated preview.
        hover_until_previewed(&mut h, preview_pt);
        h.run();
        let after = pair_readout(&h).expect("validated preview after size change");
        h.state_mut().views.active.board.tracks.pair.select(size, next).unwrap();
        assert_eq!(pair_readout(&h).as_deref(), Some(after.as_str()), "unchanged {size:?} keeps current preview readout");
    }

    // 3. Toggling sideways offset clears the preview readout immediately before the new dry run finishes.
    hover_until_previewed(&mut h, preview_pt);
    h.run();
    let before_offset = pair_readout(&h).expect("validated preview before offset toggle");
    assert!(h.query_by_label(before_offset.as_str()).is_some());
    let ctx = h.ctx.clone();
    h.state_mut().views.active.board.tracks.pair.toggle_offset(&ctx);
    assert_eq!(pair_readout(&h), None, "toggle_offset clears preview readout immediately before next dry run");
    h.step();
    assert!(h.query_by_label(before_offset.as_str()).is_none(), "status bar does not show pre-offset lengths on the toggle frame");

    hover_until_previewed(&mut h, preview_pt);
    h.run();
    let offset_shown = pair_readout(&h).expect("validated preview with offset enabled");
    h.key_press(Key::O);
    h.step();
    assert!(h.query_by_label(offset_shown.as_str()).is_none(), "status bar does not flash stale lengths on the O shortcut frame");
}
