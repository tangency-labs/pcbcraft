//! Routing several nets side by side on the canvas, through the same command MCP uses.
use super::*;
use pcbcraft_engine::board::track::bundle_route::ROUTE_BUNDLE;

/// Pads 1 and 2 of the resistor at the origin, each on its own net.
fn starts(h: &Harness<'_, PcbApp>) -> [(serde_json::Value, Point); 2] {
    let project = h.state().session.project().unwrap();
    let board = project.boards().next().unwrap();
    let footprint = board.footprints().min_by_key(|footprint| footprint.position.x_nm).unwrap();
    ["1", "2"].map(|number| {
        let pad = footprint.pads.iter().find(|pad| pad.number == number).unwrap();
        (json!({"footprint":footprint.id,"pad":number}), pad.center)
    })
}

/// Navigation steps that at least halve the zoom.
const ZOOM_OUT_STEPS: i32 = 4;

/// The two-net board with the tool armed and the first resistor in view.
fn armed<'a>() -> Harness<'a, PcbApp> {
    let mut h = routable_two_nets();
    h.state_mut().preferences.units = pcbcraft_chrome::units::Unit::Mm;
    h.state_mut().start_bundle_route();
    // Zoomed out, so that no panel covers the pads or the corners the tests click.
    let camera = &mut h.state_mut().views.active.camera;
    camera.zoom_step(-ZOOM_OUT_STEPS);
    camera.center_on(Point { x_nm: 0, y_nm: -5_080_000 });
    h.run();
    h
}

/// Click both pads of the first resistor, so each becomes a start of the bundle.
fn pick(h: &mut Harness<'_, PcbApp>) {
    for (_, at) in starts(h) {
        click_route(h, at);
    }
}

/// Double-click `point` and wait for the copper worker.
fn double_click_route(h: &mut Harness<'_, PcbApp>, point: Point) {
    for _ in 0..2 {
        click_route_with_modifiers(h, point, Modifiers::NONE);
    }
    settle(h);
}

/// Wait for the copper worker to finish placing the tracks.
fn settle(h: &mut Harness<'_, PcbApp>) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while h.state().views.active.board.tracks.committing() {
        assert!(std::time::Instant::now() < deadline, "the bundle did not settle");
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    h.run();
}

/// Picking two pads, one corner and a double-click places exactly what `pcb.route_bundle`
/// plans for the same inputs, in one undo step, and leaves the tool ready for other nets.
#[test]
fn the_tool_places_what_the_command_plans_in_one_undo_step() {
    let mut h = armed();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    let layer = h.state().views.active.board.active_layer.clone().unwrap();
    let addresses = starts(&h).map(|(address, _)| address);
    let line = [(0, -2_540_000), (0, -5_080_000), (2_540_000, -7_620_000)].map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    pick(&mut h);
    click_route(&mut h, line[0]);
    click_route(&mut h, line[1]);
    assert_eq!(h.state().session.revision(), revision, "corners change nothing");
    double_click_route(&mut h, line[2]);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1, "the whole bundle is one edit");
    let placed: BTreeSet<_> = tracks(&h).into_iter().map(|t| (t.layer.to_string(), t.width_nm, [t.start, t.end].map(|p| (p.x_nm, p.y_nm)))).collect();
    let tracks_state = &h.state().views.active.board.tracks;
    assert!(tracks_state.bundle.active && tracks_state.bundle.steps() == (0, 0), "the tool is ready for the next nets");

    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    let gap = h.state().session.project().unwrap().boards().next().unwrap().effective_rules().values.clearance_nm;
    let revision = h.state().session.revision();
    let report = h
        .state_mut()
        .session
        .execute(ROUTE_BUNDLE, &json!({"layer":layer,"starts":addresses,"centerline":line,"gap_nm":gap,"dry_run":true,"expected_revision":revision}))
        .unwrap();
    let mut planned = BTreeSet::new();
    for net in report["route_bundle"]["nets"].as_array().unwrap() {
        let at = |point: &Value| (point["x_nm"].as_i64().unwrap(), point["y_nm"].as_i64().unwrap());
        for pair in net["points"].as_array().unwrap().windows(2) {
            planned.insert((layer.clone(), net["width_nm"].as_i64().unwrap(), [at(&pair[0]), at(&pair[1])]));
        }
    }
    assert_eq!(placed, planned);
}

/// A slow second click on the line's end places the tracks, since it would add no corner. The
/// first click there only adds the corner.
#[test]
fn clicking_the_lines_end_again_places_the_tracks() {
    let mut h = armed();
    let revision = h.state().session.revision();
    let end = Point { x_nm: 0, y_nm: -6_350_000 };
    pick(&mut h);
    click_route(&mut h, Point { x_nm: 0, y_nm: -2_540_000 });
    click_route(&mut h, end);
    assert_eq!(h.state().session.revision(), revision);
    click_route(&mut h, end);
    settle(&mut h);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
}

/// A click that leaves the 45° grid fixes a generated bend with its point; Backspace takes back
/// both, so the line goes on from where it was before that click.
#[test]
fn backspace_takes_back_a_generated_bend_with_its_click() {
    let mut h = armed();
    pick(&mut h);
    click_route(&mut h, Point { x_nm: 0, y_nm: -2_540_000 });
    let steps = |h: &Harness<'_, PcbApp>| h.state().views.active.board.tracks.bundle.steps();
    assert_eq!(steps(&h), (2, 1));
    click_route(&mut h, Point { x_nm: 2_540_000, y_nm: -7_620_000 });
    assert_eq!(steps(&h), (2, 3), "the click fixed a bend and its point");
    h.key_press(Key::Backspace);
    h.run();
    assert_eq!(steps(&h), (2, 1), "Backspace took back the whole click");
}

/// Backspace takes back one step; Escape drops the line and nets, then leaves the tool. None of
/// it edits the board.
#[test]
fn backspace_and_escape_back_out_without_an_edit() {
    let mut h = armed();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    pick(&mut h);
    click_route(&mut h, Point { x_nm: 0, y_nm: -2_540_000 });
    let steps = |h: &Harness<'_, PcbApp>| h.state().views.active.board.tracks.bundle.steps();
    assert_eq!(steps(&h), (2, 1));
    h.key_press(Key::Backspace);
    h.run();
    assert_eq!(steps(&h), (2, 0));
    h.key_press(Key::Backspace);
    h.run();
    assert_eq!(steps(&h), (1, 0));
    let [(_, first), (_, second)] = starts(&h);
    click_route(&mut h, second);
    click_route(&mut h, first);
    assert_eq!(steps(&h), (1, 0), "clicking a picked pad again drops it");
    click_route(&mut h, first);
    click_route(&mut h, Point { x_nm: 0, y_nm: -2_540_000 });
    for expected in [(2, 0), (0, 0)] {
        h.key_press(Key::Escape);
        h.run();
        assert_eq!(steps(&h), expected);
        assert!(h.state().views.active.board.tracks.bundle.active);
    }
    h.key_press(Key::Escape);
    h.run();
    assert!(!h.state().views.active.board.tracks.bundle.active);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// A gap below the clearance is refused with the command's reason, and the nets and line stay
/// so the gap can be corrected and the same route placed.
#[test]
fn a_refused_bundle_keeps_its_line() {
    let mut h = armed();
    let revision = h.state().session.revision();
    let set_gap = |h: &mut Harness<'_, PcbApp>, text: &str| {
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Gap between tracks").click();
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Gap between tracks").type_text(text);
        h.run();
    };
    set_gap(&mut h, "0.01");
    pick(&mut h);
    click_route(&mut h, Point { x_nm: 0, y_nm: -2_540_000 });
    let end = Point { x_nm: 0, y_nm: -6_350_000 };
    double_click_route(&mut h, end);
    assert_eq!(h.state().session.revision(), revision);
    assert!(h.state().message.as_deref().is_some_and(|message| message.contains("clearance")), "{:?}", h.state().message);
    assert_eq!(h.state().views.active.board.tracks.bundle.steps().0, 2, "the nets stay picked");
    set_gap(&mut h, "0.3");
    double_click_route(&mut h, end);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
}

/// A width chosen after the starts were picked applies to the preview, as it does to the tracks.
#[test]
fn the_preview_follows_a_later_width() {
    let mut h = armed();
    pick(&mut h);
    let end = Point { x_nm: 0, y_nm: -7_620_000 };
    click_route(&mut h, Point { x_nm: 0, y_nm: -3_810_000 });
    let end_at = at(&h, end);
    h.hover_at(end_at);
    h.run();
    let first = h.state().views.active.board.tracks.bundle.preview_widths();
    let wide = first[0] * 2;
    h.state_mut().views.active.board.tracks.select_width(wide);
    h.run();
    assert_eq!(h.state().views.active.board.tracks.bundle.preview_widths(), [wide; 2]);
    double_click_route(&mut h, end);
    assert_eq!(h.state().message, None);
    assert!(tracks(&h).iter().all(|track| track.width_nm == wide));
}
