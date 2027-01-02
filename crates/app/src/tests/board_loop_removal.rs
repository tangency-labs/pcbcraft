//! Interactive PCB track loop removal, mid-segment snapping, contact-finish, and per-net override tests.
use super::*;
use crate::board_appearance::NetLoopOverride;
use crate::preferences::{CustomShortcut, RouteClickModifier, ShortcutKey};
use pcbcraft_engine::{
    CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_FOOTPRINT, PLACE_SYMBOL,
    board::{route::Mode, track::Track, update::INITIALIZE_BASELINE},
    persistence::encode_documents,
    schematic::Point,
};
use uuid::Uuid;

fn p(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

fn at(h: &Harness<'_, PcbApp>, point: Point) -> egui::Pos2 {
    h.state().views.active.camera.screen(point, h.get_by_label("PCB canvas").rect())
}

fn tracks(h: &Harness<'_, PcbApp>) -> Vec<Track> {
    h.state().session.project().unwrap().boards().next().unwrap().tracks().to_vec()
}

fn assert_trunk_replaced(before: &[Track], after: &[Track], a: Point, b: Point) {
    assert!(a.x_nm < b.x_nm && a.y_nm == b.y_nm);
    let horizontal = |t: &Track| t.start.y_nm == a.y_nm && t.end.y_nm == a.y_nm;
    let left = |t: &Track| t.start.x_nm.min(t.end.x_nm);
    let right = |t: &Track| t.start.x_nm.max(t.end.x_nm);
    let trunk = before.iter().find(|t| horizontal(t) && left(t) < a.x_nm && right(t) > b.x_nm).expect("unsplit trunk");
    let on_trunk = |t: &Track| t.layer == trunk.layer && horizontal(t);
    let overlaps = |t: &Track| on_trunk(t) && left(t).max(a.x_nm) < right(t).min(b.x_nm);
    assert!(before.iter().any(overlaps));
    assert!(!after.iter().any(overlaps), "old copper overlaps the replacement: {after:?}");
    assert!(after.iter().any(|t| on_trunk(t) && left(t) == left(trunk) && right(t) == a.x_nm), "missing left tail: {after:?}");
    assert!(after.iter().any(|t| on_trunk(t) && left(t) == b.x_nm && right(t) == right(trunk)), "missing right tail: {after:?}");
}

fn vias(h: &Harness<'_, PcbApp>) -> Vec<pcbcraft_engine::board::track::Via> {
    h.state().session.project().unwrap().boards().next().unwrap().vias().to_vec()
}

fn layer_named(h: &Harness<'_, PcbApp>, name: &str) -> String {
    h.state().session.project().unwrap().boards().next().unwrap().layers().into_iter().find(|layer| layer.name == name).unwrap().id.to_string()
}

fn click_route(h: &mut Harness<'_, PcbApp>, point: Point) {
    let pos = at(h, point);
    click_canvas_at(h, pos);
    h.run_steps(40);
}

/// No intermediate hover: the worker cannot have validated this gesture before release.
fn cold_click(h: &mut Harness<'_, PcbApp>, point: Point, modifiers: Modifiers) {
    let pos = at(h, point);
    h.event(egui::Event::ModifiersChanged(modifiers));
    h.event(egui::Event::PointerMoved(pos));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers });
    }
    h.step();
}

/// Warm the hover preview, then send matching press and release modifiers before settling.
fn click_route_with_modifiers(h: &mut Harness<'_, PcbApp>, point: Point, modifiers: Modifiers) {
    let pos = at(h, point);
    h.hover_at(pos);
    h.run_steps(10);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers });
        h.step();
    }
    h.run_steps(40);
}

/// Open routing options with separate secondary press and release frames.
fn right_click_route(h: &mut Harness<'_, PcbApp>, point: Point) {
    let pos = at(h, point);
    h.hover_at(pos);
    h.run();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        h.run();
    }
}

fn click_menu_item(h: &mut Harness<'_, PcbApp>, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(6);
}

fn drop_shaped_track(h: &mut Harness<'_, PcbApp>, point: Point) {
    let revision = h.state().session.revision();
    let pos = at(h, point);
    h.drag_at(pos);
    h.run_steps(1);
    h.drop_at(pos);
    super::board_tracks::settle_copper_release(h, revision);
}

/// Wait up to 300 frames for the overlay, leaving timeout assertions to the caller.
fn wait_for_loop_preview(h: &mut Harness<'_, PcbApp>) {
    for _ in 0..300 {
        h.step();
        if h.state().views.active.board.tracks.loop_removal_preview_for_test().is_some() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

struct TwoNetBoard {
    h: Harness<'static, PcbApp>,
    a: (Point, Point),
    b: (Point, Point),
    nets: (Uuid, Uuid),
}

/// Build a two-layer board with two distinct nets (`net_a` connecting R1.1–R2.1 and `net_b`
/// connecting R1.2–R2.2) and generous spacing for mid-segment routing and loop replacement.
fn two_net_board() -> TwoNetBoard {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let mut symbols = Vec::new();
    for index in 0..2 {
        let rev = h.state().session.revision();
        h.state_mut().run(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":index*10_000_000,"y_nm":0,"expected_revision":rev}));
        let symbol = h.state().session.project().unwrap().symbols().last().unwrap().id();
        symbols.push(symbol.clone());
        let rev = h.state().session.revision();
        h.state_mut().run(
            PLACE_FOOTPRINT,
            &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"2","2":"1"},"x_nm":index*15_240_000,"y_nm":0,"expected_revision":rev}),
        );
    }
    for terminal in ["1", "2"] {
        let rev = h.state().session.revision();
        h.state_mut().run(
            CONNECT_PINS,
            &json!({"from":{"symbol":symbols[0],"terminal":terminal},"to":{"symbol":symbols[1],"terminal":terminal},"expected_revision":rev}),
        );
    }
    let rev = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":rev}));
    let rev = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BASELINE, &json!({"expected_revision":rev}));
    assert_eq!(h.state().message, None);
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h.query_all_by_label("Fit board").next().unwrap().click();
    h.run();
    click(&mut h, "Activate layer Top");

    let target = h.state().views.active.board.target.unwrap();
    let project = h.state().session.project().unwrap();
    let board = project.board_view(target).unwrap();
    let presentation = board.copper_presentation(true).unwrap();
    let fps: Vec<_> = board.footprints().collect();
    let pad_pos = |fp_idx: usize, num: &str| fps[fp_idx].pads.iter().find(|pad| pad.number == num).unwrap().center;
    let pad_net = |fp_idx: usize, num: &str| {
        let island = presentation.copper.pads.get(&(fps[fp_idx].id.clone(), num.to_owned())).copied().unwrap();
        presentation.net_ids.get(island).copied().flatten().unwrap()
    };
    let a1 = pad_pos(0, "2");
    let a2 = pad_pos(1, "2");
    let b1 = pad_pos(0, "1");
    let b2 = pad_pos(1, "1");
    let net_a = pad_net(0, "2");
    let net_b = pad_net(0, "1");
    assert_ne!(net_a, net_b);
    TwoNetBoard { h, a: (a1, a2), b: (b1, b2), nets: (net_a, net_b) }
}

/// Add a straight horizontal track on Top copper connecting the two `net_a` pads via a top trunk
/// at `y_nm = -5_080_000` (giving a long clean mid-segment body to intercept and replace).
fn add_horizontal_trunk(h: &mut Harness<'_, PcbApp>, p1: Point, p2: Point, y_nm: i64, width_nm: i64) -> Uuid {
    let top = layer_named(h, "Top");
    let rev = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_TRACKS,
        &json!({
            "layer": top,
            "width_nm": width_nm,
            "points": [p1, p(p1.x_nm, y_nm), p(p2.x_nm, y_nm), p2],
            "expected_revision": rev
        }),
    );
    assert_eq!(h.state().message, None);
    h.run();
    tracks(h).into_iter().find(|t| t.start.y_nm == y_nm && t.end.y_nm == y_nm && t.start.x_nm != t.end.x_nm).expect("horizontal trunk track").id
}

/// While actively routing on net A, hovering near a same-net track snaps onto its mid-segment body,
/// whereas hovering near a nearby other-net track does NOT snap onto the other-net track body.
#[test]
fn same_net_mid_segment_snapping_ignores_other_net_tracks() {
    let TwoNetBoard { mut h, a: (a1, a2), b: (b1, b2), .. } = two_net_board();
    add_horizontal_trunk(&mut h, a1, a2, -5_080_000, 250_000);
    add_horizontal_trunk(&mut h, b1, b2, 5_080_000, 250_000);

    // Disable grid snap so any exact projection onto y = -5_080_000 or y = +5_080_000 comes strictly from mid-segment snapping.
    h.state_mut().views.active.camera.set_snap_enabled(false);
    h.key_press(Key::X);
    h.run();

    // Start routing on net A at a1.
    click_route(&mut h, a1);
    assert!(h.state().views.active.board.tracks.routing());

    // Hover slightly off the centerline of net A's trunk (within track width / snap margin): must snap to y = -5_080_000.
    let mid_x = (a1.x_nm + a2.x_nm) / 2;
    let near_same_net = p(mid_x, -5_080_000 + 80_000);
    h.hover_at(at(&h, near_same_net));
    h.run_steps(10);
    let preview_same = h.state().views.active.board.tracks.preview_target_for_test();
    assert!(
        preview_same.is_some_and(|(pt, contacted)| contacted && pt.y_nm == -5_080_000),
        "expected same-net mid-segment snap onto y=-5_080_000, got {preview_same:?}"
    );

    // Hover directly near net B's trunk body: must NOT snap mid-segment to net B (contacted == false).
    let near_other_net = p(mid_x, 5_080_000 - 80_000);
    h.hover_at(at(&h, near_other_net));
    h.run_steps(10);
    let preview_other = h.state().views.active.board.tracks.preview_target_for_test();
    assert!(preview_other.is_some_and(|(_, contacted)| !contacted), "other-net track body must NOT snap mid-route, got {preview_other:?}");
}

/// Beyond the center magnet, a zoomed via still accepts its net but not a foreign one.
#[test]
fn zoomed_via_land_is_a_net_filtered_contact_beyond_the_center_magnet() {
    for (foreign, finish, alt) in [(false, true, false), (false, false, false), (false, true, true), (true, true, false)] {
        let TwoNetBoard { mut h, a: (a1, a2), b: (_, b2), .. } = two_net_board();
        let center = p(a2.x_nm, -5_080_000);
        let top = layer_named(&h, "Top");
        let bottom = layer_named(&h, "Bottom");
        let rev = h.state().session.revision();
        h.state_mut().run(
            pcbcraft_engine::ADD_TRACKS,
            &json!({
                "layer":top,"width_nm":250_000,"points":[a1,p(a1.x_nm,center.y_nm),p(a1.x_nm+5_080_000,center.y_nm),center,a2],
                "layer_changes":[{"at":2,"layer":bottom},{"at":3,"layer":top}],
                "via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":rev
            }),
        );
        assert!(vias(&h).iter().any(|via| via.at == center));
        add_circle_guide(&mut h);
        h.state_mut().preferences.routing.auto_remove_loops = false;
        h.state_mut().preferences.routing.auto_finish_on_contact = finish;
        h.key_press(Key::X);
        h.run();
        click_route(&mut h, if foreign { b2 } else { p(center.x_nm, -2_540_000) });
        let camera = &mut h.state_mut().views.active.camera;
        camera.set_zoom(8.);
        camera.center_on(p(center.x_nm, -6_350_000));
        h.run_steps(5);
        if !foreign {
            click_route(&mut h, p(center.x_nm + 2_540_000, -2_540_000));
            click_route(&mut h, p(center.x_nm + 2_540_000, center.y_nm));
        }
        let revision = h.state().session.revision();
        // On the annulus, away from both entering traces and outside even the latch radius.
        let land = p(center.x_nm + 200_000, center.y_nm);
        assert!(at(&h, land).distance(at(&h, center)) > 12.);
        let modifiers = if alt { Modifiers::ALT } else { Modifiers::NONE };
        h.event(egui::Event::ModifiersChanged(modifiers));
        h.hover_at(at(&h, land));
        h.run_steps(20);
        let preview = h.state().views.active.board.tracks.preview_target_for_test();
        if foreign {
            assert!(preview.is_some_and(|(_, contact)| !contact), "{preview:?}");
            continue;
        }
        assert_eq!(preview, Some((center, true)));
        click_route_with_modifiers(&mut h, land, modifiers);
        let state = &h.state().views.active.board.tracks;
        assert!(!state.radius.active);
        if finish && !alt {
            assert!(!state.routing());
            assert_eq!(h.state().session.revision(), revision + 1);
            assert!(tracks(&h).iter().any(|track| track.end == center && track.start.x_nm > center.x_nm));
        } else {
            assert_eq!(state.fixed_route_points().unwrap().last(), Some(&center));
            assert_eq!(h.state().session.revision(), revision);
        }
    }
}

/// A foreign endpoint inside the magnetic pickup radius must not shadow a direct body hit.
#[test]
fn foreign_endpoint_does_not_override_same_net_body() {
    let TwoNetBoard { mut h, a: (a1, a2), b: (b1, _), .. } = two_net_board();
    add_horizontal_trunk(&mut h, a1, a2, -5_080_000, 250_000);
    let end = p(10_160_000, -5_080_000);
    let foreign = p(end.x_nm, end.y_nm + 760_000);
    let top = layer_named(&h, "Top");
    let rev = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_TRACKS,
        &json!({"layer": top, "points": [b1, p(b1.x_nm, 2_540_000), p(end.x_nm, 2_540_000), foreign], "width_nm": 250_000, "expected_revision": rev}),
    );
    assert_eq!(h.state().message, None);
    h.state_mut().views.active.camera.set_zoom(1.);
    h.run();
    assert!(at(&h, end).distance(at(&h, foreign)) < 8.);
    h.key_press(Key::X);
    h.run();
    click_route(&mut h, p(2_540_000, end.y_nm));
    click_route(&mut h, p(2_540_000, -8_890_000));
    click_route(&mut h, p(end.x_nm, -8_890_000));
    h.hover_at(at(&h, end));
    h.run_steps(10);
    assert_eq!(h.state().views.active.board.tracks.preview_target_for_test(), Some((end, true)));
    click_route(&mut h, end);
    assert_eq!(h.state().session.revision(), rev + 2);
    assert!(tracks(&h).iter().any(|t| t.end == end && t.start.y_nm == -8_890_000));
}

/// Automatically finish on contact ON finishes immediately on same-net contact; OFF drops the
/// vertex and continues until explicit finish; Option/Alt + Left Click places all 3 previewed
/// sections onto a same-net contact in one click and continues routing without ending early.
#[test]
fn auto_finish_on_contact_and_continue_past_contact_modifier() {
    let TwoNetBoard { mut h, a: (a1, a2), .. } = two_net_board();
    add_horizontal_trunk(&mut h, a1, a2, -5_080_000, 250_000);
    h.state_mut().preferences.routing.auto_remove_loops = false;

    // 1. Automatically finish on contact = ON (default): clicking mid-segment finishes immediately.
    assert!(h.state().preferences.routing.auto_finish_on_contact);
    let rev0 = h.state().session.revision();
    h.key_press(Key::X);
    h.run();
    click_route(&mut h, p(a1.x_nm + 2_540_000, -5_080_000));
    click_route(&mut h, p(a1.x_nm + 2_540_000, -7_620_000));
    click_route(&mut h, p(a1.x_nm + 7_620_000, -7_620_000));
    click_route(&mut h, p(a1.x_nm + 7_620_000, -5_080_000));
    assert!(!h.state().views.active.board.tracks.routing(), "auto_finish_on_contact ON must finish on same-net mid-segment contact");
    assert_eq!(h.state().session.revision(), rev0 + 1);
    h.state_mut().run("edit.undo", &json!({}));
    h.run();

    // 2. Automatically finish on contact = OFF: clicking same-net contact drops vertex and continues until Enter.
    h.state_mut().preferences.routing.auto_finish_on_contact = false;
    let rev1 = h.state().session.revision();
    click_route(&mut h, p(a1.x_nm + 2_540_000, -5_080_000));
    click_route(&mut h, p(a1.x_nm + 2_540_000, -7_620_000));
    click_route(&mut h, p(a1.x_nm + 7_620_000, -7_620_000));
    click_route(&mut h, p(a1.x_nm + 7_620_000, -5_080_000));
    assert!(h.state().views.active.board.tracks.routing(), "auto_finish_on_contact OFF must keep routing after contact");
    assert_eq!(h.state().session.revision(), rev1);
    h.key_press(Key::Enter);
    h.run_steps(40);
    assert!(!h.state().views.active.board.tracks.routing());
    assert_eq!(h.state().session.revision(), rev1 + 1);
    h.state_mut().run("edit.undo", &json!({}));
    h.run();

    for auto_finish in [true, false] {
        alt_contact_with_eligible_circle(auto_finish, None);
    }
    for cleanup in [false, true] {
        alt_contact_with_eligible_circle(true, Some(cleanup));
    }
}

/// Exercise contact continuation with a visible guide under both finish policies.
fn alt_contact_with_eligible_circle(auto_finish: bool, shift_cleanup: Option<bool>) {
    let TwoNetBoard { mut h, a: (a1, a2), .. } = two_net_board();
    add_horizontal_trunk(&mut h, a1, a2, -5_080_000, 250_000);
    h.state_mut().preferences.routing.auto_remove_loops = false;
    h.key_press(Key::X);
    h.run();
    // With either auto-finish setting, Option/Alt + Left Click places a multi-section
    //    (>=3-section walkaround detour around a locked via obstacle) onto a same-net contact in
    //    ONE click and keeps routing without ending early, even when Follow circles with Alt is
    //    ON, an unrelated eligible circle is visible, and Alt is held across frames before the
    //    pointer reaches the contact.
    h.state_mut().preferences.routing.auto_finish_on_contact = auto_finish;
    h.state_mut().preferences.routing.continue_past_contact_modifier = RouteClickModifier::Alt;
    assert!(h.state().views.active.board.tracks.auto_follow_circle, "Follow circles with Alt defaults on");
    let rev_via = h.state().session.revision();
    let mid_x = (a1.x_nm + a2.x_nm) / 2;
    h.state_mut().run(
        pcbcraft_engine::ADD_VIA,
        &json!({"at":{"x_nm":mid_x,"y_nm":-2_540_000},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":rev_via}),
    );
    let via_id = vias(&h)[0].id;
    let board_target = h.state().views.active.board.target.unwrap();
    let target = board_target.board;
    let rev_lock = h.state().session.revision();
    h.state_mut()
        .run(pcbcraft_engine::board::track::SET_COPPER_LOCKED, &json!({"board":target,"vias":[via_id],"locked":true,"expected_revision":rev_lock}));
    add_circle_guide(&mut h);
    if let Some(cleanup) = shift_cleanup {
        let routing = &mut h.state_mut().preferences.routing;
        routing.modifier_loop_removal = true;
        if !cleanup {
            routing.continue_past_contact_modifier = RouteClickModifier::AltShift;
            routing.remove_loops_modifier = RouteClickModifier::CtrlAlt;
        }
    }
    check_alt_contact(h, a1, a2, shift_cleanup);
}

fn add_circle_guide(h: &mut Harness<'_, PcbApp>) {
    let target = h.state().views.active.board.target.unwrap().board;
    let silk = h
        .state()
        .session
        .project()
        .unwrap()
        .boards()
        .next()
        .unwrap()
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Silkscreen)
        .unwrap()
        .id;
    let circle_center = p(16_000_000, -10_000_000);
    let circle_radius = 1_500_000;
    let rev_circle = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::board::drawing::ADD_DRAWING,
        &json!({
            "board": target,
            "expected_revision": rev_circle,
            "layer": silk,
            "closed": true,
            "stroke_nm": 100_000,
            "points": [
                {"x_nm": circle_center.x_nm - circle_radius, "y_nm": circle_center.y_nm},
                {"x_nm": circle_center.x_nm + circle_radius, "y_nm": circle_center.y_nm}
            ],
            "arcs": [
                {"edge": 0, "center": circle_center, "direction": "clockwise"},
                {"edge": 1, "center": circle_center, "direction": "clockwise"}
            ]
        }),
    );
    assert_eq!(h.state().message, None);
    h.query_all_by_label("Fit board").next().unwrap().click();
    h.run();
    let board_target = h.state().views.active.board.target.unwrap();
    let view = h.state().session.project().unwrap().board_view(board_target).unwrap();
    assert_eq!(pcbcraft_engine::board::circular_guide::circles(view).len(), 1, "distant circle must be an eligible guide");
}

/// Compare full placement with Shift-bearing gestures against the previewed approach.
fn check_alt_contact(mut h: Harness<'_, PcbApp>, a1: Point, a2: Point, shift_cleanup: Option<bool>) {
    let rev2 = h.state().session.revision();
    // Start mid-segment on a1's vertical leg and head straight across y=-2.54mm through the locked via
    // to land on a2's vertical leg (same-net mid-segment contact).
    click_route(&mut h, p(a1.x_nm, -2_540_000));
    let before_pts = h.state().views.active.board.tracks.fixed_route_points().unwrap().len();
    let contact_pt = p(a2.x_nm, -2_540_000);
    // Hold Alt BEFORE moving the pointer onto the contact: automatic circle pickup activates over
    // empty space, confirming the distant visible circle is live and eligible.
    let empty_pt = p(a1.x_nm + 1_270_000, -2_540_000);
    h.event(egui::Event::ModifiersChanged(Modifiers::ALT));
    h.hover_at(at(&h, empty_pt));
    h.run_steps(20);
    assert!(
        h.state().views.active.board.tracks.radius.active,
        "holding Alt over empty space with the distant visible circle should activate temporary circle follow"
    );
    assert_eq!(h.state().session.revision(), rev2, "hovering with Alt must not edit the board");
    if let Some(cleanup) = shift_cleanup {
        let original = tracks(&h);
        cold_click(&mut h, contact_pt, Modifiers::ALT | Modifiers::SHIFT);
        h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
        h.run_steps(100);
        let state = &h.state().views.active.board.tracks;
        assert!(!state.radius.active);
        if cleanup {
            assert_eq!(h.state().session.revision(), rev2 + 1, "{:?}", h.state().message);
            assert!(!state.routing());
            let after = tracks(&h);
            assert!(original.iter().any(|t| !after.iter().any(|new| new.id == t.id)));
            assert!(after.iter().filter(|t| !original.iter().any(|old| old.id == t.id)).count() >= 3);
        } else {
            let points = state.fixed_route_points().unwrap();
            assert!(points.len() >= before_pts + 3);
            assert_eq!(points.last(), Some(&contact_pt));
            assert_eq!(h.state().session.revision(), rev2);
        }
        return;
    }
    // Keep Alt held across frames as the pointer reaches contact_pt: the configured contact
    // continuation gesture must take precedence and let walkaround plan the 3+ section detour.
    let contact_pos = at(&h, contact_pt);
    h.hover_at(contact_pos);
    h.run_steps(60);
    assert!(
        !h.state().views.active.board.tracks.radius.active && h.state().views.active.board.tracks.routing(),
        "contact continuation gesture must yield temporary circle follow back to ordinary routing"
    );
    assert_eq!(h.state().session.revision(), rev2, "reaching contact with Alt held must not edit the board");
    // Alt + Left Click while Alt remains held lands ALL previewed sections onto contact_pt and continues routing!
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: contact_pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::ALT });
        h.step();
    }
    h.run_steps(60);
    assert!(h.state().views.active.board.tracks.routing(), "Option/Alt + Left Click must continue routing past same-net contact");
    assert!(!h.state().views.active.board.tracks.radius.active, "must not stay in circular guide mode");
    assert_eq!(h.state().session.revision(), rev2, "must not auto-finish or publish CircleEntry on Alt+Click");
    let after_pts = h.state().views.active.board.tracks.fixed_route_points().unwrap();
    assert!(
        after_pts.len() >= before_pts + 3,
        "expected all previewed sections (>=3 segments) to land in one Alt+Click; before={before_pts}, after={}",
        after_pts.len()
    );
    assert_eq!(after_pts.last(), Some(&contact_pt));
    h.hover_at(at(&h, empty_pt));
    h.run_steps(20);
    let tracks = &h.state().views.active.board.tracks;
    assert!(tracks.routing() && !tracks.radius.active, "held Alt must not recapture the circle after leaving the contact");
    assert_eq!(tracks.fixed_route_points().unwrap().last(), Some(&contact_pt));
    assert_eq!(h.state().session.revision(), rev2);
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    h.key_press(Key::Escape);
    h.run();
}

/// Automatic loop removal replaces a mid-segment A->B span cleanly in ONE undo step across
/// Walkaround, Highlight, Shove, and ShoveVias modes (preserving outer tails and displaced tracks).
#[test]
fn automatic_loop_removal_works_across_all_routing_modes_in_one_undo_step() {
    for mode in [Mode::Walkaround, Mode::Highlight, Mode::Shove, Mode::ShoveVias] {
        let TwoNetBoard { mut h, a: (a1, a2), .. } = two_net_board();
        add_horizontal_trunk(&mut h, a1, a2, -5_080_000, 250_000);
        assert!(h.state_mut().views.active.board.tracks.select_mode(mode));
        assert!(h.state().preferences.routing.auto_remove_loops);

        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let rev0 = h.state().session.revision();
        let original = tracks(&h);
        let pt_a = p(2_540_000, -5_080_000);
        let pt_b = p(12_700_000, -5_080_000);

        h.key_press(Key::X);
        h.run();
        click_route(&mut h, pt_a);
        click_route(&mut h, p(pt_a.x_nm, -8_890_000));
        click_route(&mut h, p(pt_b.x_nm, -8_890_000));
        click_route(&mut h, pt_b);

        assert_eq!(h.state().message, None, "mode={mode:?}");
        assert_eq!(h.state().session.revision(), rev0 + 1, "mode={mode:?} must commit as 1 undo step");
        let after_tracks = tracks(&h);
        // Old middle span between pt_a and pt_b along y=-5_080_000 must be gone, while outer tails survive.
        assert_trunk_replaced(&original, &after_tracks, pt_a, pt_b);
        let has_detour = after_tracks.iter().any(|t| t.start.y_nm == -8_890_000 && t.end.y_nm == -8_890_000);
        assert!(has_detour, "mode={mode:?}: new detour track should exist");
        // Single Undo restores the exact original board.
        h.state_mut().run("edit.undo", &json!({}));
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before, "mode={mode:?}: single undo must restore original");
    }
}

/// Shift+D toggles automatic loop removal live while routing; loops closed while off remain intact
/// even after toggling Shift+D back on.
#[test]
fn shift_d_toggles_automatic_loop_removal_live_and_preserves_closed_loops() {
    let TwoNetBoard { mut h, a: (a1, a2), .. } = two_net_board();
    add_horizontal_trunk(&mut h, a1, a2, -5_080_000, 250_000);
    let pt_a = p(a1.x_nm + 2_540_000, -5_080_000);
    let pt_b = p(a1.x_nm + 10_160_000, -5_080_000);

    h.key_press(Key::X);
    h.run();
    click_route(&mut h, pt_a);
    // Toggle OFF mid-route via Shift+D.
    h.key_press_modifiers(Modifiers::SHIFT, Key::D);
    h.run();
    assert!(!h.state().preferences.routing.auto_remove_loops);
    click_route(&mut h, p(pt_a.x_nm, -8_890_000));
    click_route(&mut h, p(pt_b.x_nm, -8_890_000));
    click_route(&mut h, pt_b);

    // Old trunk AND new detour both exist (loop kept).
    let with_loop = tracks(&h);
    assert!(with_loop.iter().any(|t| t.start.y_nm == -5_080_000 && t.end.y_nm == -5_080_000 && t.start.x_nm == a1.x_nm && t.end.x_nm == a2.x_nm));
    assert!(with_loop.iter().any(|t| t.start.y_nm == -8_890_000 && t.end.y_nm == -8_890_000));

    // Toggle back ON via Shift+D: previously closed loop stays intact!
    h.key_press_modifiers(Modifiers::SHIFT, Key::D);
    h.run();
    assert!(h.state().preferences.routing.auto_remove_loops);
    assert_eq!(tracks(&h), with_loop, "toggling Shift+D back on must leave previously closed loops intact");
}

/// Re-enabling cleanup must not reinterpret earlier contact clicks in the same draft.
#[test]
fn continued_off_contact_survives_reenable_and_later_cleanup() {
    for (alt, later, back, crossing) in [
        (false, false, false, false),
        (true, true, false, false),
        (false, false, true, false),
        (false, false, false, true),
        (true, true, false, true),
        (false, false, true, true),
    ] {
        let TwoNetBoard { mut h, a: (a1, a2), .. } = two_net_board();
        add_horizontal_trunk(&mut h, a1, a2, -5_080_000, 250_000);
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let revision = h.state().session.revision();
        h.state_mut().preferences.routing.auto_finish_on_contact = alt;
        h.key_press(Key::X);
        h.run();
        let a = p(2_540_000, -5_080_000);
        let b = p(7_620_000, a.y_nm);
        let c = p(12_700_000, a.y_nm);
        click_route(&mut h, a);
        h.key_press_modifiers(Modifiers::SHIFT, Key::D);
        h.run();
        click_route(&mut h, p(a.x_nm, -8_890_000));
        click_route(&mut h, p(b.x_nm, -8_890_000));
        if crossing {
            // No snapped endpoint: the first loop closes inside this leg, which
            // also forms the first part of the independent B-C replacement.
            click_route(&mut h, p(b.x_nm, -2_540_000));
        } else {
            click_route_with_modifiers(&mut h, b, if alt { Modifiers::ALT } else { Modifiers::NONE });
        }
        assert!(h.state().views.active.board.tracks.routing());
        h.key_press_modifiers(Modifiers::SHIFT, Key::D);
        h.run();
        assert!(h.state().preferences.routing.auto_remove_loops);
        if later {
            if !crossing {
                click_route(&mut h, p(b.x_nm, -2_540_000));
            }
            click_route(&mut h, p(c.x_nm, -2_540_000));
            h.hover_at(at(&h, c));
            wait_for_loop_preview(&mut h);
            let preview = h.state().views.active.board.tracks.loop_removal_preview_for_test().unwrap();
            assert!(preview.removed_segments.iter().all(|s| s.start.x_nm.min(s.end.x_nm) >= b.x_nm));
            click_route(&mut h, c);
        } else {
            if back {
                h.key_press(Key::Backspace);
                h.run();
                click_route(&mut h, b);
            }
            h.key_press(Key::Enter);
            h.run_steps(40);
        }
        assert_eq!(h.state().session.revision(), revision + 1, "{:?}", h.state().message);
        let after = tracks(&h);
        let covers = |x| {
            after
                .iter()
                .any(|t| t.start.y_nm == a.y_nm && t.end.y_nm == a.y_nm && t.start.x_nm.min(t.end.x_nm) < x && t.start.x_nm.max(t.end.x_nm) > x)
        };
        assert_eq!(covers(5_080_000), !back, "{after:?}");
        assert_eq!(covers(10_160_000), !later, "{after:?}");
        h.state_mut().run("edit.undo", &json!({}));
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Finishing at a fixed head must not reopen an earlier off-state crossing.
#[test]
fn fixed_finish_preserves_an_interior_closure_on_the_same_leg() {
    for pending in [false, true] {
        for held in [true, false] {
            check_interior_closure(pending, held);
        }
    }
}

fn enter_then_change_modifiers(h: &mut Harness<'_, PcbApp>, modifiers: Modifiers, later: Modifiers) {
    h.event(egui::Event::ModifiersChanged(modifiers));
    h.event(egui::Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers });
    h.event(egui::Event::ModifiersChanged(later));
    h.step();
}

/// Send Finish before or after adoption, then change keys; only the captured modifier
/// may affect the terminal landing, not the earlier interior closure.
fn check_interior_closure(pending: bool, held: bool) {
    let TwoNetBoard { mut h, a: (a1, a2), .. } = two_net_board();
    let a = p(2_540_000, -5_080_000);
    let b = p(7_620_000, a.y_nm);
    let c = p(b.x_nm, -2_540_000);
    let layer = layer_named(&h, "Top");
    let rev = h.state().session.revision();
    let detour = p(5_080_000, c.y_nm);
    let tail = p(a2.x_nm, c.y_nm);
    let left = p(a1.x_nm, a.y_nm);
    h.state_mut()
        .run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":layer,"width_nm":250_000,"points":[a1,left,b,detour,tail,a2],"expected_revision":rev}));
    assert_eq!(h.state().message, None);
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    let routing = &mut h.state_mut().preferences.routing;
    routing.auto_finish_on_contact = false;
    routing.auto_remove_loops = false;
    routing.modifier_loop_removal = true;
    routing.remove_loops_modifier = RouteClickModifier::AltShift;
    h.key_press(Key::X);
    h.run();
    for point in [a, p(a.x_nm, -8_890_000), p(b.x_nm, -8_890_000)] {
        click_route(&mut h, point);
    }
    if pending {
        cold_click(&mut h, c, Modifiers::NONE);
        assert!(h.state().views.active.board.tracks.committing());
    } else {
        click_route(&mut h, c);
        let fixed = h.state().views.active.board.tracks.fixed_route_points().unwrap();
        assert_eq!(fixed.last(), Some(&c));
        assert!(!fixed.contains(&b));
    }
    let chord = Modifiers::ALT | Modifiers::SHIFT;
    if !held {
        enter_then_change_modifiers(&mut h, Modifiers::NONE, chord);
        h.run_steps(40);
        assert_eq!(h.state().session.revision(), revision + 1);
        assert_eq!(tracks(&h).iter().filter(|t| t.start == detour || t.end == detour).count(), 2);
        return;
    }
    enter_then_change_modifiers(&mut h, chord, Modifiers::NONE);
    wait_for_loop_preview(&mut h);
    let preview = h
        .state()
        .views
        .active
        .board
        .tracks
        .loop_removal_preview_for_test()
        .unwrap_or_else(|| panic!("No removal: {:?} {:?} {:?}", h.state().message, h.state().loop_notice, tracks(&h)));
    assert_eq!(preview.removed_segments.len(), 2);
    assert!(preview.removed_segments.iter().all(|s| s.start == detour || s.end == detour));
    h.run_steps(40);
    assert_eq!(h.state().session.revision(), revision + 1);
    assert!(tracks(&h).iter().any(|t| t.start == left && t.end == b));
    assert!(!tracks(&h).iter().any(|t| t.start == detour || t.end == detour));
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// A via without a new leg captures its own policy, including after backing up.
#[test]
fn stationary_via_uses_its_own_toggle_and_backspace_history() {
    for (disabled, back) in [(true, false), (false, false), (true, true)] {
        let TwoNetBoard { mut h, a: (anchor, lead), .. } = two_net_board();
        let top = layer_named(&h, "Top");
        let bottom = layer_named(&h, "Bottom");
        let a = p(2_540_000, -5_080_000);
        let b = p(10_160_000, a.y_nm);
        let rev = h.state().session.revision();
        h.state_mut().run(
            pcbcraft_engine::ADD_TRACKS,
            &json!({"layer":top,"width_nm":250_000,"points":[anchor,p(anchor.x_nm,a.y_nm),a,b,a],"layer_changes":[{"at":3,"layer":bottom}],
                "via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":rev}),
        );
        assert_eq!(h.state().message, None);
        h.run();
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let old: Vec<_> = tracks(&h).into_iter().filter(|t| t.start == b || t.end == b).collect();
        assert_eq!(old.len(), 2);
        let revision = h.state().session.revision();
        h.state_mut().preferences.routing.auto_finish_on_contact = false;
        h.state_mut().preferences.routing.auto_remove_loops = disabled;
        h.key_press(Key::X);
        h.run();
        click_route(&mut h, lead);
        click_route(&mut h, p(12_700_000, -2_540_000));
        click_route(&mut h, p(a.x_nm, -2_540_000));
        click_route(&mut h, a);
        assert_eq!(h.state().views.active.board.tracks.fixed_route_points().unwrap().last(), Some(&a), "{:?}", h.state().message);
        h.key_press_modifiers(Modifiers::SHIFT, Key::D);
        h.hover_at(at(&h, a));
        h.run();
        h.key_press(Key::V);
        h.run_steps(40);
        assert_eq!(h.state().views.active.board.active_layer.as_ref(), Some(&bottom), "disabled={disabled}, back={back}: {:?}", h.state().message);
        if disabled {
            h.key_press_modifiers(Modifiers::SHIFT, Key::D);
            h.run();
        }
        if back {
            h.key_press(Key::Backspace);
            h.run();
            assert_eq!(h.state().views.active.board.active_layer.as_ref(), Some(&top));
            h.key_press(Key::V);
            h.run_steps(40);
        }
        h.key_press(Key::Enter);
        h.run_steps(40);
        assert_eq!(h.state().session.revision(), revision + 1, "{:?}", h.state().message);
        let after = tracks(&h);
        let keep = disabled && !back;
        assert!(old.iter().all(|t| after.iter().any(|new| new.id == t.id) == keep));
        assert_eq!(vias(&h).len(), if keep { 2 } else { 1 });
        assert!(vias(&h).iter().any(|via| via.at == a));
        h.state_mut().run("edit.undo", &json!({}));
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Compare guided cleanup with its overlay for automatic, manual and canceled placements.
#[test]
fn circle_approach_publishes_the_previewed_loop_cleanup() {
    for (manual, held, cancel, closed_off) in
        [(false, false, false, false), (true, true, false, false), (true, false, false, false), (true, true, true, false), (true, true, false, true)]
    {
        check_circle_approach(manual, held, cancel, closed_off);
    }
}

/// Vary the held modifier, prior off-state closure and cancellation on the same guide.
fn check_circle_approach(manual: bool, held: bool, cancel: bool, closed_off: bool) {
    let TwoNetBoard { mut h, a: (a1, a2), .. } = two_net_board();
    let a = p(2_540_000, -5_080_000);
    let b = p(12_700_000, a.y_nm);
    add_horizontal_trunk(&mut h, a1, a2, a.y_nm, 250_000);
    add_circle_guide(&mut h);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let original = tracks(&h);
    let revision = h.state().session.revision();
    h.key_press(Key::X);
    h.run();
    for point in [a, p(a.x_nm, -8_890_000), p(b.x_nm, -8_890_000)] {
        click_route(&mut h, point);
    }
    h.state_mut().preferences.routing.modifier_loop_removal = manual;
    if closed_off {
        h.key_press_modifiers(Modifiers::SHIFT, Key::D);
        h.run();
    }
    click_route_with_modifiers(&mut h, b, Modifiers::ALT);
    right_click_route(&mut h, b);
    click(&mut h, "Follow circle");
    click_route(&mut h, p(14_500_000, -10_000_000));
    assert!(h.state().views.active.board.tracks.radius.approaching());
    let aim = p(16_000_000, -7_620_000);
    h.hover_at(at(&h, aim));
    if !closed_off {
        wait_for_loop_preview(&mut h);
        assert!(h.state().views.active.board.tracks.loop_removal_preview_for_test().is_some());
        h.key_press_modifiers(Modifiers::SHIFT, Key::D);
    }
    h.run_steps(40);
    assert!(!h.state().preferences.routing.auto_remove_loops);
    assert!(h.state().views.active.board.tracks.loop_removal_preview_for_test().is_none());
    let chord = Modifiers::ALT | Modifiers::SHIFT;
    if !manual {
        right_click_route(&mut h, aim);
        click_menu_item(&mut h, "Auto-clean up tracks");
        assert!(h.state().preferences.routing.auto_remove_loops);
        assert!(h.state().views.active.board.tracks.radius.approaching());
        right_click_route(&mut h, aim);
        click_menu_item(&mut h, "Remove loops with vias");
        assert!(!h.state().preferences.routing.remove_loops_with_vias);
    } else if held {
        h.event(egui::Event::ModifiersChanged(chord));
    }
    if manual && (!held || closed_off) {
        click_route_with_modifiers(&mut h, aim, if held { chord } else { Modifiers::NONE });
        assert_eq!(h.state().session.revision(), revision + 1);
        // The approach can overlap the trunk beyond B, splitting the original ID.
        // Check the entire protected A-B interval rather than the identity of its tails.
        let after = tracks(&h);
        let mut spans: Vec<_> = after
            .iter()
            .filter(|t| t.start.y_nm == a.y_nm && t.end.y_nm == a.y_nm)
            .map(|t| (t.start.x_nm.min(t.end.x_nm), t.start.x_nm.max(t.end.x_nm)))
            .collect();
        spans.sort_unstable();
        let covered = spans.into_iter().fold(a.x_nm, |end, (lo, hi)| if lo <= end { end.max(hi) } else { end });
        assert!(covered >= b.x_nm, "held={held} closed_off={closed_off}: {after:?}");
        h.state_mut().run("edit.undo", &json!({}));
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        return;
    }
    h.hover_at(at(&h, aim));
    h.run_steps(60);
    let preview = h.state().views.active.board.tracks.loop_removal_preview_for_test().unwrap();
    assert_eq!(preview.removed_segments.len(), 1);
    let span = &preview.removed_segments[0];
    assert_eq!(span.start, a);
    assert!(span.end.x_nm >= b.x_nm, "the approach can also run along the trunk");
    assert_eq!(h.state().session.revision(), revision);
    if cancel {
        h.key_press(Key::Escape);
        h.run_steps(40);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        return;
    }
    if held {
        let pos = at(&h, aim);
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: chord });
        }
        h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
        h.run_steps(60);
    } else {
        click_route(&mut h, aim);
    }
    assert_eq!(h.state().session.revision(), revision + 1, "{:?}", h.state().message);
    let after = tracks(&h);
    assert!(!after.iter().any(|t| t.id == span.track));
    let trunk = original.iter().find(|t| t.id == span.track).unwrap();
    assert!(after.iter().any(|t| t.start == trunk.start && t.end == span.start));
    assert!(after.iter().any(|t| t.start == span.end && t.end == trunk.end));
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Changing keys after release cannot revise a pending preview or its commit.
#[test]
fn pending_finish_preview_and_commit_follow_click_not_later_keys() {
    for (held, automatic, toggle) in [(true, false, false), (false, false, false), (false, false, true), (false, true, true)] {
        let TwoNetBoard { mut h, a: (a1, a2), .. } = two_net_board();
        add_horizontal_trunk(&mut h, a1, a2, -5_080_000, 250_000);
        let original = tracks(&h);
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let revision = h.state().session.revision();
        let routing = &mut h.state_mut().preferences.routing;
        routing.auto_remove_loops = automatic;
        routing.modifier_loop_removal = !toggle;
        routing.remove_loops_modifier = RouteClickModifier::AltShift;
        h.key_press(Key::X);
        h.run();
        let a = p(2_540_000, -5_080_000);
        let b = p(12_700_000, a.y_nm);
        click_route(&mut h, a);
        click_route(&mut h, p(a.x_nm, -8_890_000));
        click_route(&mut h, p(b.x_nm, -8_890_000));
        // Deliver the final target and click together, without preparing a hover first.
        let chord = Modifiers::ALT | Modifiers::SHIFT;
        cold_click(&mut h, b, if held { chord } else { Modifiers::NONE });
        assert!(h.state().views.active.board.tracks.committing());
        if toggle {
            // Queue the shortcut without advancing the harness past a preview frame.
            h.event(egui::Event::ModifiersChanged(Modifiers::SHIFT));
            for pressed in [true, false] {
                h.event(egui::Event::Key { key: Key::D, physical_key: None, pressed, repeat: false, modifiers: Modifiers::SHIFT });
            }
            h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
        } else {
            h.event(egui::Event::ModifiersChanged(if held { Modifiers::NONE } else { chord }));
        }
        let mut shown = false;
        for _ in 0..300 {
            if h.state().session.revision() != revision {
                break;
            }
            let state = &h.state().views.active.board.tracks;
            if let Some(preview) = state.loop_removal_preview_for_test() {
                shown |= state.painted_loop_preview() && !preview.removed_segments.is_empty();
            }
            h.step();
        }
        assert_eq!(h.state().session.revision(), revision + 1, "{:?}", h.state().message);
        assert_eq!(h.state().preferences.routing.auto_remove_loops, automatic ^ toggle);
        let after = tracks(&h);
        if held || automatic {
            assert_trunk_replaced(&original, &after, a, b);
        } else {
            assert!(original.iter().all(|old| after.contains(old)));
        }
        assert_eq!(shown, held || automatic, "held={held} automatic={automatic} toggle={toggle}");
        h.state_mut().run("edit.undo", &json!({}));
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// A plan adjusted away from contact continues until a later explicit finish.
#[test]
fn adjusted_auto_contact_uses_the_subsequent_finish_policy() {
    for settled in [false, true] {
        for (toggle, held, via_change) in [(true, false, None), (false, true, None), (false, false, Some(false)), (false, false, Some(true))] {
            check_adjusted_contact(settled, toggle, held, via_change);
        }
    }
}

/// Change policy between a missed automatic landing and Finish, with the plan either
/// pending or settled. The second event owns the modifier and via decision.
fn check_adjusted_contact(settled: bool, toggle: bool, held: bool, via_change: Option<bool>) {
    let TwoNetBoard { mut h, a: (a, b), .. } = two_net_board();
    add_via_detour(&mut h, a, b);
    let detour = tracks(&h);
    let top = layer_named(&h, "Top");
    let target = p(b.x_nm + 3_810_000, 3_810_000);
    // The thin stub clears the obstacle by 225 µm, but the 250 µm approach would
    // leave only 175 µm. Walkaround must stop short of the same-net endpoint.
    let x = b.x_nm + 5_080_000;
    let y = target.y_nm + 425_000;
    for (width, points) in [(150_000, vec![b, p(x, 0), p(x, target.y_nm), target]), (250_000, vec![p(target.x_nm - 1_270_000, y), p(x, y)])] {
        let rev = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":width,"points":points,"expected_revision":rev}));
        assert_eq!(h.state().message, None);
    }
    h.run();
    let original = tracks(&h);
    let old_vias = vias(&h);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    assert!(h.state_mut().views.active.board.tracks.select_mode(Mode::Walkaround));
    h.state_mut().preferences.routing.modifier_loop_removal = true;
    h.key_press(Key::X);
    h.run();
    for point in [a, p(a.x_nm, 5_080_000), p(b.x_nm, 5_080_000)] {
        click_route(&mut h, point);
    }
    click_route_with_modifiers(&mut h, b, Modifiers::ALT);
    assert_eq!(h.state().views.active.board.tracks.fixed_route_points().unwrap().last(), Some(&b));
    h.state_mut().preferences.routing.auto_remove_loops = !held;
    h.state_mut().preferences.routing.remove_loops_with_vias = !via_change.unwrap_or(false);
    cold_click(&mut h, target, Modifiers::NONE);
    assert!(h.state().views.active.board.tracks.committing());
    assert_eq!(h.state().views.active.board.tracks.preview_target_for_test(), Some((target, true)));
    if settled {
        h.run_steps(200);
        let fixed = h.state().views.active.board.tracks.fixed_route_points().unwrap();
        assert_ne!(fixed.last(), Some(&b));
        assert_ne!(fixed.last(), Some(&target));
    }
    if toggle {
        h.event(egui::Event::ModifiersChanged(Modifiers::SHIFT));
        for pressed in [true, false] {
            h.event(egui::Event::Key { key: Key::D, physical_key: None, pressed, repeat: false, modifiers: Modifiers::SHIFT });
        }
    }
    if let Some(enabled) = via_change {
        h.state_mut().preferences.routing.remove_loops_with_vias = enabled;
    }
    let chord = Modifiers::ALT | Modifiers::SHIFT;
    enter_then_change_modifiers(&mut h, if held { chord } else { Modifiers::NONE }, Modifiers::NONE);
    let cleanup = held || via_change == Some(true);
    let case = format!("settled={settled} toggle={toggle} held={held} vias={via_change:?}");
    let mut shown = false;
    for _ in 0..300 {
        if h.state().session.revision() != revision {
            break;
        }
        let state = &h.state().views.active.board.tracks;
        if state.painted_loop_preview()
            && let Some(preview) = state.loop_removal_preview_for_test()
        {
            shown |= preview.removed_vias.len() == 2 && !preview.removed_segments.is_empty();
        }
        h.step();
    }
    assert_eq!(h.state().session.revision(), revision + 1, "{case}: {:?}", h.state().message);
    assert_eq!(shown, cleanup, "{case}");
    let after = tracks(&h);
    assert!(after.iter().any(|t| !original.contains(t) && t.end.x_nm == target.x_nm && t.end.y_nm < target.y_nm), "{case}: {after:?}");
    if cleanup {
        assert!(vias(&h).is_empty(), "{case}");
        assert!(detour.iter().all(|t| !after.contains(t)), "{case}");
    } else {
        assert_eq!(vias(&h), old_vias, "{case}");
        // A via veto protects the A–B detour, not the independent thin stub
        // touching the new copper. Only disabling cleanup protects both.
        let protected = if toggle { &original } else { &detour };
        assert!(protected.iter().all(|t| after.contains(t)), "{case}: {after:?}");
    }
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// A continuing click records its own leg history. Finish captures a separate policy
/// whether or not that click has made it through the planner yet.
#[test]
fn explicit_finish_matches_settled_contact_after_policy_changes() {
    for settled in [false, true] {
        for double in [false, true] {
            for automatic in [true, false] {
                check_explicit_finish(settled, double, automatic, None);
            }
            for remove_vias in [true, false] {
                check_explicit_finish(settled, double, true, Some(remove_vias));
            }
        }
    }
}

/// Compare Enter and double-click after a policy change, before or after the continuing
/// placement settles. Finish should capture the same automatic and via settings.
fn check_explicit_finish(settled: bool, double: bool, automatic: bool, via_policy: Option<bool>) {
    let TwoNetBoard { mut h, a: (a1, a2), .. } = two_net_board();
    let (a, b, y) = if via_policy.is_some() {
        add_via_detour(&mut h, a1, a2);
        h.run();
        (a1, a2, 5_080_000)
    } else {
        add_horizontal_trunk(&mut h, a1, a2, -5_080_000, 250_000);
        (p(2_540_000, -5_080_000), p(12_700_000, -5_080_000), -8_890_000)
    };
    let original = tracks(&h);
    let old_vias = vias(&h);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    let routing = &mut h.state_mut().preferences.routing;
    routing.auto_finish_on_contact = false;
    routing.auto_remove_loops = automatic;
    routing.remove_loops_with_vias = via_policy.unwrap_or(true);
    h.key_press(Key::X);
    h.run();
    for point in [a, p(a.x_nm, y), p(b.x_nm, y)] {
        click_route(&mut h, point);
    }
    cold_click(&mut h, b, Modifiers::NONE);
    assert!(h.state().views.active.board.tracks.committing());
    if settled {
        // Keep the second release inside egui's double-click interval even on slow workers.
        for _ in 0..200 {
            if !h.state().views.active.board.tracks.committing() {
                break;
            }
            h.input_mut().time = Some(h.ctx.input(|i| i.time) + 0.001);
            h.step();
        }
        assert_eq!(h.state().views.active.board.tracks.fixed_route_points().unwrap().last(), Some(&b));
    }
    if let Some(remove_vias) = via_policy {
        h.state_mut().preferences.routing.remove_loops_with_vias = !remove_vias;
    } else {
        h.event(egui::Event::ModifiersChanged(Modifiers::SHIFT));
        for pressed in [true, false] {
            h.event(egui::Event::Key { key: Key::D, physical_key: None, pressed, repeat: false, modifiers: Modifiers::SHIFT });
        }
    }
    h.input_mut().time = Some(h.ctx.input(|i| i.time) + 0.015);
    if double {
        cold_click(&mut h, b, Modifiers::NONE);
    } else {
        enter_then_change_modifiers(&mut h, Modifiers::NONE, Modifiers::NONE);
    }
    h.input_mut().time = None;
    assert_eq!(h.state().preferences.routing.auto_remove_loops, automatic ^ via_policy.is_none());
    // Re-enabling automatic must not erase a closure made while disabled.
    let cleanup = via_policy == Some(false);
    let case = format!("settled={settled} double={double} automatic={automatic} via={via_policy:?}");
    let mut painted = false;
    for _ in 0..300 {
        if h.state().session.revision() != revision {
            break;
        }
        let state = &h.state().views.active.board.tracks;
        if state.painted_loop_preview() {
            let preview = state.loop_removal_preview_for_test().unwrap();
            assert!(cleanup, "{case}");
            assert_eq!(preview.removed_vias, old_vias.iter().map(|v| v.id).collect(), "{case}");
            assert!(!preview.removed_segments.is_empty());
            painted = true;
        }
        h.step();
    }
    assert_eq!(h.state().session.revision(), revision + 1, "{case}: {:?}", h.state().message);
    assert_eq!(painted, cleanup, "{case}");
    if cleanup {
        assert!(vias(&h).is_empty());
        assert!(tracks(&h).iter().all(|t| !original.contains(t)));
    } else {
        assert_eq!(vias(&h), old_vias);
        let after = tracks(&h);
        assert!(original.iter().all(|t| after.contains(t)), "{case}");
    }
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Rounded copper survives cleanup, the joints with the trunk are rounded and drawn before the
/// last click, and a single undo restores the original path.
#[test]
fn rounded_replacement_previews_and_commits_in_one_undo() {
    for automatic in [true, false] {
        let TwoNetBoard { mut h, a: (a1, a2), .. } = two_net_board();
        add_horizontal_trunk(&mut h, a1, a2, -5_080_000, 250_000);
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let revision = h.state().session.revision();
        h.state_mut().preferences.routing.auto_remove_loops = automatic;
        h.state_mut().preferences.routing.modifier_loop_removal = true;
        h.state_mut().preferences.routing.remove_loops_modifier = RouteClickModifier::AltShift;
        h.key_press(Key::X);
        h.run();
        let a = p(2_540_000, -5_080_000);
        let b = p(12_700_000, a.y_nm);
        click_route(&mut h, a);
        h.state_mut().views.active.board.tracks.corner_radius.select(500_000).unwrap();
        click_route(&mut h, p(a.x_nm, -8_890_000));
        click_route(&mut h, p(b.x_nm, -8_890_000));
        if automatic {
            h.hover_at(at(&h, b));
            wait_for_loop_preview(&mut h);
            assert!(!h.state().views.active.board.tracks.loop_removal_preview_for_test().unwrap().removed_segments.is_empty());
            let joints = h.state().views.active.board.tracks.joint_preview_for_test().unwrap();
            assert_eq!(joints.arcs.iter().map(|(vertex, _)| *vertex).collect::<Vec<_>>(), [0, 3]);
            assert!(joints.shortened.is_empty(), "the trunk is split, so its ends come with the removal preview");
            click_route(&mut h, b);
        } else {
            click_route_with_modifiers(&mut h, b, Modifiers::ALT | Modifiers::SHIFT);
        }
        assert_eq!(h.state().session.revision(), revision + 1, "{:?}", h.state().message);
        assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().arc_tracks().len(), 4, "two bends and two joints");
        assert!(tracks(&h).iter().all(|t| ![t.start, t.end].iter().any(|end| [a, b].contains(end))), "both joints left their corner");
        assert!(!tracks(&h).iter().any(|t| t.start.y_nm == a.y_nm && t.end.y_nm == a.y_nm && t.start.x_nm < b.x_nm && t.end.x_nm > a.x_nm));
        h.state_mut().run("edit.undo", &json!({}));
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// At a fixed contact, manual cleanup releases only the final span.
#[test]
fn modifier_finish_at_fixed_contact_only_cleans_the_terminal_span() {
    for (menu, cancel) in [(false, false), (true, false), (false, true), (true, true)] {
        let TwoNetBoard { mut h, a: (a1, a2), .. } = two_net_board();
        add_horizontal_trunk(&mut h, a1, a2, -5_080_000, 250_000);
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let original = tracks(&h);
        let revision = h.state().session.revision();
        let routing = &mut h.state_mut().preferences.routing;
        routing.auto_finish_on_contact = false;
        routing.auto_remove_loops = false;
        routing.modifier_loop_removal = true;
        routing.remove_loops_modifier = RouteClickModifier::AltShift;
        let modifiers = Modifiers::ALT | Modifiers::SHIFT;
        h.key_press(Key::X);
        h.run();
        let a = p(2_540_000, -5_080_000);
        let b = p(7_620_000, a.y_nm);
        let c = p(12_700_000, a.y_nm);
        for point in [a, p(a.x_nm, -8_890_000), p(b.x_nm, -8_890_000), b, p(b.x_nm, -2_540_000), p(c.x_nm, -2_540_000), c] {
            click_route(&mut h, point);
        }
        assert_eq!(h.state().views.active.board.tracks.fixed_route_points().unwrap().last(), Some(&c));
        assert_eq!(h.state().session.revision(), revision);
        if menu {
            right_click_route(&mut h, c);
            let pos = h.get_by_label("Finish track").rect().center();
            h.hover_at(pos);
            h.run();
            for pressed in [true, false] {
                h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers });
                h.step();
            }
        } else {
            h.state_mut().preferences.routing.remove_loops_modifier = RouteClickModifier::CtrlShift;
            enter_then_change_modifiers(&mut h, Modifiers::CTRL | Modifiers::SHIFT, Modifiers::NONE);
        }
        for _ in 0..300 {
            if h.state().views.active.board.tracks.painted_loop_preview() {
                break;
            }
            h.step();
        }
        assert_eq!(h.state().session.revision(), revision);
        assert!(h.state().views.active.board.tracks.painted_loop_preview());
        let preview = h.state().views.active.board.tracks.loop_removal_preview_for_test().unwrap();
        assert_eq!(preview.removed_segments.len(), 1);
        assert_eq!((preview.removed_segments[0].start, preview.removed_segments[0].end), (b, c));
        if cancel {
            h.key_press(Key::Escape);
            h.run_steps(40);
            assert_eq!(h.state().session.revision(), revision);
            assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
            continue;
        }
        h.run_steps(40);
        assert_eq!(h.state().session.revision(), revision + 1, "menu={menu}: {:?}", h.state().message);
        assert_trunk_replaced(&original, &tracks(&h), b, c);
        h.state_mut().run("edit.undo", &json!({}));
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Modifier-during-placement removes a loop ONLY when held, working when Automatic is off globally,
/// toggled off via Shift+D, or disabled by per-net AllowLoops override.
#[test]
fn modifier_during_placement_removes_loop_only_when_held() {
    #[derive(Clone, Copy, Debug)]
    enum OffReason {
        Global,
        ShiftD,
        PerNetOverride,
    }

    for reason in [OffReason::Global, OffReason::ShiftD, OffReason::PerNetOverride] {
        let TwoNetBoard { mut h, a: (a1, a2), nets: (net_a, _), .. } = two_net_board();
        add_horizontal_trunk(&mut h, a1, a2, -5_080_000, 250_000);
        let board_target = h.state().views.active.board.target.unwrap();

        h.state_mut().preferences.routing.modifier_loop_removal = true;
        h.state_mut().preferences.routing.remove_loops_modifier = RouteClickModifier::AltShift;
        match reason {
            OffReason::Global => h.state_mut().preferences.routing.auto_remove_loops = false,
            OffReason::ShiftD => {}
            OffReason::PerNetOverride => {
                h.state_mut().board_appearance.set_net_loop_override(board_target, net_a, NetLoopOverride::AllowLoops).unwrap();
            }
        }

        let original = tracks(&h);
        let pt_a = p(2_540_000, -5_080_000);
        let pt_b = p(12_700_000, -5_080_000);
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();

        h.key_press(Key::X);
        h.run();
        if matches!(reason, OffReason::ShiftD) {
            h.key_press_modifiers(Modifiers::SHIFT, Key::D);
            h.run();
            assert!(!h.state().preferences.routing.auto_remove_loops);
        }

        // 1. Finish WITHOUT holding the modifier -> loop is NOT removed.
        click_route(&mut h, pt_a);
        click_route(&mut h, p(pt_a.x_nm, -8_890_000));
        click_route(&mut h, p(pt_b.x_nm, -8_890_000));
        click_route(&mut h, pt_b);
        assert!(
            tracks(&h).iter().any(|t| t.start.y_nm == -5_080_000 && t.end.y_nm == -5_080_000 && t.start.x_nm == a1.x_nm && t.end.x_nm == a2.x_nm),
            "{reason:?}: loop must remain when modifier is not held"
        );
        h.state_mut().run("edit.undo", &json!({}));
        h.run();

        // 2. Finish WITH holding Alt+Shift -> loop IS removed in 1 undo step!
        let rev0 = h.state().session.revision();
        click_route(&mut h, pt_a);
        click_route(&mut h, p(pt_a.x_nm, -8_890_000));
        click_route(&mut h, p(pt_b.x_nm, -8_890_000));
        click_route_with_modifiers(&mut h, pt_b, Modifiers::ALT | Modifiers::SHIFT);
        assert_eq!(h.state().session.revision(), rev0 + 1, "{reason:?}: modifier loop removal must be 1 undo step");
        let after = tracks(&h);
        assert_trunk_replaced(&original, &after, pt_a, pt_b);
        h.state_mut().run("edit.undo", &json!({}));
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Post-placement shortcut cleans up the recorded last route as one separate undo step
/// (1st Undo restores old span while keeping new route; 2nd Undo removes new route), and clears /
/// refuses with a status hint after any subsequent board edit or undo.
#[test]
fn post_placement_shortcut_separate_undo_step_and_invalidation() {
    let TwoNetBoard { mut h, a: (a1, a2), .. } = two_net_board();
    add_horizontal_trunk(&mut h, a1, a2, -5_080_000, 250_000);
    h.state_mut().preferences.routing.auto_remove_loops = false;
    h.state_mut().preferences.routing.post_placement_loop_removal = true;
    h.state_mut().preferences.routing.post_placement_shortcut = CustomShortcut { key: ShortcutKey::B, ..CustomShortcut::default() };

    let before_route = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let original = tracks(&h);
    let pt_a = p(2_540_000, -5_080_000);
    let pt_b = p(12_700_000, -5_080_000);

    h.key_press(Key::X);
    h.run();
    click_route(&mut h, pt_a);
    click_route(&mut h, p(pt_a.x_nm, -8_890_000));
    click_route(&mut h, p(pt_b.x_nm, -8_890_000));
    click_route(&mut h, pt_b);
    let after_route = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let rev_after_route = h.state().session.revision();
    assert!(h.state().views.active.board.tracks.last_route.is_some());

    // Exact Alt+B must win over the modifier-tolerant B (Pour copper).
    h.key_press_modifiers(Modifiers::ALT, Key::B);
    h.run_steps(40);
    assert!(h.state().copper_pour_host().is_none());
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), rev_after_route + 1);
    assert!(h.state().views.active.board.tracks.last_route.is_none());
    let cleaned = tracks(&h);
    assert_trunk_replaced(&original, &cleaned, pt_a, pt_b);
    // 1st Undo restores old span while keeping the new route; 2nd Undo removes the new route.
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), after_route);
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before_route);

    // Restore the default Alt+L and check the no-route hint and invalidation paths.
    h.state_mut().preferences.routing.post_placement_shortcut = CustomShortcut::default();
    let rev_idle = h.state().session.revision();
    h.key_press_modifiers(Modifiers::ALT, Key::L);
    h.run();
    assert_eq!(h.state().session.revision(), rev_idle);
    assert!(h.state().loop_notice.as_deref().is_some_and(|n| n.contains("No recent route")));

    // Place another loop route, then make another board edit (add a via): last_route must be cleared.
    click_route(&mut h, pt_a);
    click_route(&mut h, p(pt_a.x_nm, -8_890_000));
    click_route(&mut h, p(pt_b.x_nm, -8_890_000));
    click_route(&mut h, pt_b);
    assert!(h.state().views.active.board.tracks.last_route.is_some());
    let rev_other = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_VIA,
        &json!({"at":{"x_nm":a1.x_nm,"y_nm":-12_700_000},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":rev_other}),
    );
    h.run();
    assert!(h.state().views.active.board.tracks.last_route.is_none(), "any subsequent board edit must invalidate last_route");
    let rev_after_other = h.state().session.revision();
    h.key_press_modifiers(Modifiers::ALT, Key::L);
    h.run();
    assert_eq!(h.state().session.revision(), rev_after_other);
    assert!(h.state().loop_notice.as_deref().is_some_and(|n| n.contains("No recent route")));

    // Place another loop route, then Undo immediately: Undo must also invalidate last_route.
    click_route(&mut h, pt_a);
    click_route(&mut h, p(pt_a.x_nm, -8_890_000));
    click_route(&mut h, p(pt_b.x_nm, -8_890_000));
    click_route(&mut h, pt_b);
    assert!(h.state().views.active.board.tracks.last_route.is_some());
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert!(h.state().views.active.board.tracks.last_route.is_none(), "undo must invalidate last_route");
    let rev_after_undo = h.state().session.revision();
    h.key_press_modifiers(Modifiers::ALT, Key::L);
    h.run();
    assert_eq!(h.state().session.revision(), rev_after_undo);
    assert!(h.state().loop_notice.as_deref().is_some_and(|n| n.contains("No recent route")));
}

#[test]
fn post_placement_shortcut_yields_to_an_exact_board_binding() {
    let TwoNetBoard { mut h, .. } = two_net_board();
    h.state_mut().preferences.routing.post_placement_loop_removal = true;
    h.state_mut().keymap.bind(crate::keymap::BOARD_ROUTE, "Alt+L", false).unwrap();
    h.key_press_modifiers(Modifiers::ALT, Key::L);
    h.run();
    assert!(h.state().views.active.board.tracks.tool);
    assert!(h.state().loop_notice.is_none());
}

fn add_via_detour(h: &mut Harness<'_, PcbApp>, a1: Point, a2: Point) {
    let top = layer_named(h, "Top");
    let bottom = layer_named(h, "Bottom");
    let mid_x = a1.x_nm + 5_080_000;
    let rev = h.state().session.revision();
    // Existing route: a1 -> (a1.x, -5.08mm) -> (mid_x, -5.08mm) [via to Bottom] -> (a2.x, -5.08mm) [via to Top] -> a2
    h.state_mut().run(
        pcbcraft_engine::ADD_TRACKS,
        &json!({
            "layer": top,
            "width_nm": 250_000,
            "points": [a1, p(a1.x_nm, -5_080_000), p(mid_x, -5_080_000), p(a2.x_nm, -5_080_000), a2],
            "layer_changes": [{"at": 2, "layer": bottom}, {"at": 3, "layer": top}],
            "via_diameter_nm": 600_000,
            "via_drill_nm": 300_000,
            "expected_revision": rev
        }),
    );
    assert_eq!(h.state().message, None);
    assert_eq!(vias(h).len(), 2);
}

/// Remove loops with vias OFF preserves an old via loop; ON removes the redundant internal via and span.
#[test]
fn remove_loops_with_vias_controls_via_loop_removal() {
    for (remove_vias, test_point, retry) in [(false, false, false), (true, false, false), (true, true, false), (false, false, true)] {
        let TwoNetBoard { mut h, a: (a1, a2), .. } = two_net_board();
        add_via_detour(&mut h, a1, a2);
        if test_point {
            let board = h.state().views.active.board.target.unwrap().board;
            let via = vias(&h)[0].id;
            let rev = h.state().session.revision();
            h.state_mut().run(
                pcbcraft_engine::SET_TEST_POINT,
                &json!({"board":board, "target":{"kind":"via","via":via}, "purpose":"assembly", "sides":"top", "expected_revision":rev}),
            );
            assert_eq!(h.state().message, None);
        }
        h.run();

        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        h.state_mut().preferences.routing.auto_remove_loops = !retry;
        h.state_mut().preferences.routing.post_placement_loop_removal = retry;
        h.state_mut().preferences.routing.remove_loops_with_vias = remove_vias;

        h.key_press(Key::X);
        h.run();
        // Re-route cleanly on Top copper below the pads (y = +5.08mm), forming a clean simple cycle
        // with the upper via path (y = -5.08mm) without overlapping its vertical legs.
        click_route(&mut h, a1);
        click_route(&mut h, p(a1.x_nm, 5_080_000));
        click_route(&mut h, p(a2.x_nm, 5_080_000));
        let revision = h.state().session.revision();
        if retry || test_point {
            click_route(&mut h, a2);
        } else {
            cold_click(&mut h, a2, Modifiers::NONE);
            assert!(h.state().views.active.board.tracks.committing());
            h.state_mut().preferences.routing.remove_loops_with_vias = !remove_vias;
            h.run_steps(80);
        }
        assert_eq!(h.state().session.revision(), revision + 1);
        assert_eq!(h.state().message, None);

        if retry {
            let placed = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
            let revision = h.state().session.revision();
            h.key_press_modifiers(Modifiers::ALT, Key::L);
            h.run_steps(40);
            assert_eq!(h.state().session.revision(), revision);
            assert_eq!(h.state().loop_notice.as_deref(), Some("Loop kept: enable Remove loops with vias to retry."));
            assert!(h.state().views.active.board.tracks.last_route.is_some());
            h.state_mut().preferences.routing.remove_loops_with_vias = true;
            h.key_press_modifiers(Modifiers::ALT, Key::L);
            h.run_steps(40);
            assert_eq!(h.state().session.revision(), revision + 1);
            assert!(vias(&h).is_empty());
            assert!(h.state().views.active.board.tracks.last_route.is_none());
            h.state_mut().run("edit.undo", &json!({}));
            assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), placed);
            h.state_mut().run("edit.undo", &json!({}));
            assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        } else if test_point {
            assert_eq!(vias(&h).len(), 2);
            assert_eq!(h.state().loop_notice.as_deref(), Some("Loop kept: locked or protected copper"));
        } else if remove_vias {
            assert!(vias(&h).is_empty(), "remove_loops_with_vias=true must remove redundant internal vias");
        } else {
            assert_eq!(vias(&h).len(), 2, "remove_loops_with_vias=false must preserve the via loop");
        }
    }
}

/// Per-net override AllowLoops keeps loops on a net even when Automatic is ON, RemoveLoops removes
/// loops on a net even when Automatic is OFF, and overrides persist through Appearance storage.
#[test]
fn per_net_override_controls_loop_removal_and_persists() {
    let TwoNetBoard { mut h, a: (a1, a2), nets: (net_a, _), .. } = two_net_board();
    add_horizontal_trunk(&mut h, a1, a2, -5_080_000, 250_000);
    let board_target = h.state().views.active.board.target.unwrap();

    // Persistence round-trip.
    h.state_mut().board_appearance.set_net_loop_override(board_target, net_a, NetLoopOverride::AllowLoops).unwrap();
    let saved = h.state().board_appearance.storage_text();
    let restored = crate::board_appearance::Appearance::from_storage(saved).with_loop_storage(h.state().board_appearance.loop_storage_text());
    assert_eq!(restored.net_loop_override(board_target, net_a), NetLoopOverride::AllowLoops);

    let original = tracks(&h);
    let pt_a = p(2_540_000, -5_080_000);
    let pt_b = p(12_700_000, -5_080_000);

    // 1. Automatic ON + AllowLoops override -> loop kept (e.g. power/ground ring), both mid-segment
    //    and when starting/ending on hovered pads (latched pad snap preserves net identity).
    h.state_mut().preferences.routing.auto_remove_loops = true;
    h.key_press(Key::X);
    h.run();
    click_route(&mut h, pt_a);
    click_route(&mut h, p(pt_a.x_nm, -8_890_000));
    click_route(&mut h, p(pt_b.x_nm, -8_890_000));
    click_route(&mut h, pt_b);
    assert!(
        tracks(&h).iter().any(|t| t.start.y_nm == -5_080_000 && t.end.y_nm == -5_080_000 && t.start.x_nm == a1.x_nm && t.end.x_nm == a2.x_nm),
        "AllowLoops override must preserve old span even when Automatic is ON"
    );
    h.state_mut().run("edit.undo", &json!({}));
    h.run();

    // Hover pad a1 before clicking so pad snap latches, route below to hovered pad a2: AllowLoops must still apply.
    h.hover_at(at(&h, a1));
    h.run_steps(10);
    click_route(&mut h, a1);
    click_route(&mut h, p(a1.x_nm, 5_080_000));
    click_route(&mut h, p(a2.x_nm, 5_080_000));
    h.hover_at(at(&h, a2));
    h.run_steps(10);
    click_route(&mut h, a2);
    assert!(
        tracks(&h).iter().any(|t| t.start.y_nm == -5_080_000 && t.end.y_nm == -5_080_000 && t.start.x_nm == a1.x_nm && t.end.x_nm == a2.x_nm),
        "AllowLoops override must still apply when starting and ending on hovered pads"
    );
    h.state_mut().run("edit.undo", &json!({}));
    h.run();

    // 2. Automatic OFF + RemoveLoops override -> loop removed.
    h.state_mut().preferences.routing.auto_remove_loops = false;
    h.state_mut().board_appearance.set_net_loop_override(board_target, net_a, NetLoopOverride::RemoveLoops).unwrap();
    click_route(&mut h, pt_a);
    click_route(&mut h, p(pt_a.x_nm, -8_890_000));
    click_route(&mut h, p(pt_b.x_nm, -8_890_000));
    click_route(&mut h, pt_b);
    assert_trunk_replaced(&original, &tracks(&h), pt_a, pt_b);
}

/// Non-blocking status notice appears when `kept_narrower` or `kept_locked` preserves an old loop.
#[test]
fn status_notice_reports_kept_narrower_and_kept_locked() {
    // 1. kept_narrower: existing trunk is 500um, new route is 250um.
    {
        let TwoNetBoard { mut h, a: (a1, a2), .. } = two_net_board();
        add_horizontal_trunk(&mut h, a1, a2, -5_080_000, 500_000);
        h.state_mut().views.active.board.tracks.select_width(250_000);
        let pt_a = p(a1.x_nm + 2_540_000, -5_080_000);
        let pt_b = p(a1.x_nm + 10_160_000, -5_080_000);
        h.key_press(Key::X);
        h.run();
        click_route(&mut h, pt_a);
        click_route(&mut h, p(pt_a.x_nm, -8_890_000));
        click_route(&mut h, p(pt_b.x_nm, -8_890_000));
        click_route(&mut h, pt_b);
        assert_eq!(h.state().message, None);
        assert!(
            h.state().loop_notice.as_deref().is_some_and(|n| n.contains("narrower")),
            "expected narrower loop preservation notice, got {:?}",
            h.state().loop_notice
        );
    }

    // 2. kept_locked: existing trunk is locked.
    {
        let TwoNetBoard { mut h, a: (a1, a2), .. } = two_net_board();
        let trunk = add_horizontal_trunk(&mut h, a1, a2, -5_080_000, 250_000);
        let board = h.state().views.active.board.target.unwrap().board;
        let rev = h.state().session.revision();
        h.state_mut()
            .run(pcbcraft_engine::board::track::SET_COPPER_LOCKED, &json!({"board":board,"tracks":[trunk],"locked":true,"expected_revision":rev}));
        h.run();
        let pt_a = p(a1.x_nm + 2_540_000, -5_080_000);
        let pt_b = p(a1.x_nm + 10_160_000, -5_080_000);
        h.key_press(Key::X);
        h.run();
        click_route(&mut h, pt_a);
        click_route(&mut h, p(pt_a.x_nm, -8_890_000));
        click_route(&mut h, p(pt_b.x_nm, -8_890_000));
        click_route(&mut h, pt_b);
        assert_eq!(h.state().message, None);
        assert!(
            h.state().loop_notice.as_deref().is_some_and(|n| n.contains("locked")),
            "expected locked loop preservation notice, got {:?}",
            h.state().loop_notice
        );
    }
}

/// Active route context menu and Router Settings panel provide quick toggles for Remove loops
/// and Remove loops with vias.
#[test]
fn route_context_menu_and_router_settings_toggle_loop_removal() {
    let TwoNetBoard { mut h, a: (a1, a2), .. } = two_net_board();
    add_horizontal_trunk(&mut h, a1, a2, -5_080_000, 250_000);

    // Route context menu quick toggles.
    h.key_press(Key::X);
    h.run();
    let menu_point = p(7_620_000, 2_540_000);
    click_route(&mut h, p(2_540_000, 2_540_000));
    right_click_route(&mut h, menu_point);
    click_menu_item(&mut h, "Auto-clean up tracks");
    assert!(!h.state().preferences.routing.auto_remove_loops);
    right_click_route(&mut h, menu_point);
    click_menu_item(&mut h, "Auto-clean up tracks");
    assert!(h.state().preferences.routing.auto_remove_loops);
    right_click_route(&mut h, menu_point);
    click_menu_item(&mut h, "Remove loops with vias");
    assert!(!h.state().preferences.routing.remove_loops_with_vias);
    h.key_press(Key::Escape);
    h.run();

    // Router Settings panel quick toggles.
    h.state_mut().views.active.board.router_settings_open = true;
    h.run();
    h.get_by_role_and_label(egui::Role::CheckBox, "Auto-clean up tracks (Shift+D)").click();
    h.run();
    assert!(!h.state().preferences.routing.auto_remove_loops);
    h.get_by_role_and_label(egui::Role::CheckBox, "Auto-clean up tracks (Shift+D)").click();
    h.run();
    assert!(h.state().preferences.routing.auto_remove_loops);
    h.get_by_role_and_label(egui::Role::CheckBox, "Remove loops with vias").click();
    h.run();
    assert!(h.state().preferences.routing.remove_loops_with_vias);
}

/// Shove mode displaces a nearby parallel track while closing a same-net loop, keeping the
/// displaced track intact and removing the old middle span in one undo step.
#[test]
fn shove_mode_displaces_neighbor_while_removing_loop_in_one_undo_step() {
    let TwoNetBoard { mut h, a: (a1, a2), .. } = two_net_board();
    add_horizontal_trunk(&mut h, a1, a2, -5_080_000, 250_000);
    let top = layer_named(&h, "Top");
    let rev_obs = h.state().session.revision();
    let obs_y = -7_620_000;
    h.state_mut().run(
        pcbcraft_engine::ADD_TRACKS,
        &json!({
            "layer": top,
            "width_nm": 250_000,
            "points": [p(0, obs_y), p(15_240_000, obs_y)],
            "expected_revision": rev_obs
        }),
    );
    assert_eq!(h.state().message, None);
    h.run();
    let original_obs = tracks(&h).into_iter().find(|t| t.start.y_nm == obs_y && t.end.y_nm == obs_y).expect("obstacle track");

    assert!(h.state_mut().views.active.board.tracks.select_mode(Mode::Shove));
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let rev0 = h.state().session.revision();
    let original = tracks(&h);
    let pt_a = p(2_540_000, -5_080_000);
    let corner_left = p(2_540_000, obs_y);
    let corner_right = p(12_700_000, obs_y);
    let pt_b = p(12_700_000, -5_080_000);

    h.key_press(Key::X);
    h.run();
    click_route(&mut h, pt_a);
    // Drop straight down onto the obstacle line so no segment of the new route overlaps y = -5.08mm,
    // letting Shove displace the neighbor track cleanly.
    h.hover_at(at(&h, corner_left));
    h.run_steps(200);
    click_route(&mut h, corner_left);
    h.hover_at(at(&h, corner_right));
    h.run_steps(200);
    click_route(&mut h, corner_right);
    // Reconnect mid-segment on the same-net trunk at pt_b (finishes route + removes old middle span).
    h.hover_at(at(&h, pt_b));
    h.run_steps(200);
    click_route(&mut h, pt_b);

    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), rev0 + 1);
    let after = tracks(&h);
    // Old middle span on y = -5_080_000 between pt_a and pt_b is removed.
    assert_trunk_replaced(&original, &after, pt_a, pt_b);
    // Displaced obstacle track still exists and was shoved away from its original position.
    let shoved = after.iter().find(|t| t.id == original_obs.id);
    assert!(shoved.is_some() && shoved != Some(&original_obs), "obstacle track should survive and be displaced; tracks={after:?}");
    // Single Undo restores everything cleanly.
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// While routing a replacement path, the desktop editor previews the exact old segments (including
/// split-track cut spans) and vias that will be removed; toggling Auto-clean up tracks off clears
/// the preview, and canceling with Esc leaves the board unchanged.
#[test]
fn routing_preview_shows_segments_and_vias_to_remove_and_cancel_leaves_board_unchanged() {
    let TwoNetBoard { mut h, a: (a1, a2), .. } = two_net_board();
    let top = layer_named(&h, "Top");
    let bottom = layer_named(&h, "Bottom");
    let v1 = p(a1.x_nm + 3_810_000, -5_080_000);
    let v2 = p(a1.x_nm + 11_430_000, -5_080_000);
    let rev = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_TRACKS,
        &json!({
            "layer": top,
            "width_nm": 250_000,
            "points": [a1, p(a1.x_nm, -5_080_000), v1, v2, p(a2.x_nm, -5_080_000), a2],
            "layer_changes": [{"at": 2, "layer": bottom}, {"at": 3, "layer": top}],
            "via_diameter_nm": 600_000,
            "via_drill_nm": 300_000,
            "expected_revision": rev
        }),
    );
    assert_eq!(h.state().message, None);
    h.run();
    let old_vias: std::collections::BTreeSet<_> = vias(&h).into_iter().map(|v| v.id).collect();
    assert_eq!(old_vias.len(), 2);
    h.state_mut().views.active.board.hidden_layers.insert(bottom.clone());
    let hidden_span_ink = |h: &Harness<'_, PcbApp>| {
        let ends = [at(h, v1), at(h, v2)];
        let tint = pcbcraft_chrome::canvas_scheme::active().collision.gamma_multiply(0.28);
        h.output().shapes.iter().any(|s| {
            matches!(&s.shape, egui::Shape::LineSegment { points, stroke }
            if stroke.color == tint && (*points == ends || *points == [ends[1], ends[0]]))
        })
    };
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let rev0 = h.state().session.revision();

    let pt_a = p(a1.x_nm + 1_270_000, -5_080_000);
    let pt_b = p(a1.x_nm + 13_970_000, -5_080_000);
    h.key_press(Key::X);
    h.run();
    click_route(&mut h, pt_a);
    click_route(&mut h, p(pt_a.x_nm, -8_890_000));
    click_route(&mut h, p(pt_b.x_nm, -8_890_000));
    // Hover over pt_b without clicking so preview preparation runs.
    h.hover_at(at(&h, pt_b));
    h.run_steps(200);
    let preview = h
        .state()
        .views
        .active
        .board
        .tracks
        .loop_removal_preview_for_test()
        .expect("hovering replacement endpoint should preview old segments and vias to remove");
    assert_eq!(preview.removed_vias, old_vias, "preview must show both internal old vias");
    assert!(!preview.removed_segments.is_empty(), "preview must show old track segments to remove");
    assert!(!preview.split_tails.is_empty(), "preview must preserve surviving outer split tails");
    assert!(hidden_span_ink(&h), "the hidden Bottom leg must be drawn before publication");
    assert!(h.state().views.active.board.hidden_layers.contains(&bottom));

    // Turning Auto-clean up tracks off mid-route clears the removal preview immediately.
    h.key_press_modifiers(Modifiers::SHIFT, Key::D);
    h.hover_at(at(&h, pt_b));
    h.run_steps(200);
    assert!(
        h.state().views.active.board.tracks.loop_removal_preview_for_test().is_none(),
        "disabling Auto-clean up tracks clears the removal preview"
    );

    assert!(!hidden_span_ink(&h));
    // Turning it back on restores the preview; Escape cancels and leaves the board untouched.
    h.key_press_modifiers(Modifiers::SHIFT, Key::D);
    h.hover_at(at(&h, pt_b));
    h.run_steps(200);
    assert!(h.state().views.active.board.tracks.loop_removal_preview_for_test().is_some());
    h.key_press(Key::Escape);
    h.run();
    assert!(h.state().views.active.board.tracks.loop_removal_preview_for_test().is_none());
    assert_eq!(h.state().session.revision(), rev0);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    assert!(!hidden_span_ink(&h));
    // X starts on the copper under the pointer, so it goes where the route begins.
    h.hover_at(at(&h, pt_a));
    h.run();
    h.key_press(Key::X);
    h.run();
    for point in [pt_a, p(pt_a.x_nm, -8_890_000), p(pt_b.x_nm, -8_890_000), pt_b] {
        click_route(&mut h, point);
    }
    assert_eq!(h.state().session.revision(), rev0 + 1);
    assert!(vias(&h).is_empty());
    assert!(h.state().views.active.board.hidden_layers.contains(&bottom));
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Shaping an existing track (`D`-drag) previews old segments to be removed, exposes Auto-clean up
/// tracks and Remove loops with vias in the right-click menu without leaving the drag, commits the
/// reshape and cleanup in one undo step, restores everything on one Undo, leaves the board
/// unchanged on Cancel, and honors toggle-off, locked copper, and per-net AllowLoops overrides.
#[test]
fn shaping_track_auto_cleanup_preview_menu_commit_undo_and_protections() {
    let TwoNetBoard { mut h, a: (a1, a2), .. } = two_net_board();
    let top = layer_named(&h, "Top");
    let upper_y = a1.y_nm + 5_080_000;
    let lower_y = a1.y_nm - 3_810_000;
    let drag_x = a2.x_nm - 2_540_000;
    // Upper detour between a1 and a2.
    let rev = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_TRACKS,
        &json!({
            "layer": top,
            "width_nm": 250_000,
            "points": [a1, p(a1.x_nm, upper_y), p(a2.x_nm, upper_y), a2],
            "expected_revision": rev
        }),
    );
    assert_eq!(h.state().message, None);
    h.run();
    let upper_ids: std::collections::BTreeSet<_> = tracks(&h).into_iter().map(|t| t.id).collect();
    assert_eq!(upper_ids.len(), 3);

    // Lower stub attached at a1, ending in a vertical leg 2.54 mm left of a2.
    let rev = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_TRACKS,
        &json!({
            "layer": top,
            "width_nm": 250_000,
            "points": [a1, p(a1.x_nm, lower_y), p(drag_x, lower_y), p(drag_x, a2.y_nm)],
            "expected_revision": rev
        }),
    );
    assert_eq!(h.state().message, None);
    h.run();

    let drag_mid = p(drag_x, (lower_y + a2.y_nm) / 2);
    let target_mid = p(a2.x_nm, (lower_y + a2.y_nm) / 2);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let rev0 = h.state().session.revision();

    // Start D-drag on the vertical leg and move it onto a2's X to close the loop.
    h.hover_at(at(&h, drag_mid));
    h.run();
    h.key_press(Key::D);
    h.run_steps(6);
    assert!(h.state().views.active.board.tracks.dragging(), "D starts track shaping");
    h.hover_at(at(&h, target_mid));
    wait_for_loop_preview(&mut h);
    let preview = h
        .state()
        .views
        .active
        .board
        .tracks
        .loop_removal_preview_for_test()
        .expect("shaping a track into a loop should preview old segments to remove");
    assert_eq!(preview.removed_tracks, upper_ids, "all 3 upper detour segments should appear in preview");

    // Right-click while shaping opens the menu without leaving the edit and toggles Auto-clean up tracks.
    right_click_route(&mut h, target_mid);
    assert!(h.state().views.active.board.tracks.dragging(), "right-click menu must not exit track shaping");
    click_menu_item(&mut h, "Auto-clean up tracks");
    assert!(!h.state().preferences.routing.auto_remove_loops);
    assert!(h.state().views.active.board.tracks.dragging(), "toggling Auto-clean up tracks stays in track shaping");
    h.hover_at(at(&h, target_mid));
    h.run_steps(40);
    assert!(h.state().views.active.board.tracks.loop_removal_preview_for_test().is_none());

    // Toggle back on via right-click menu, then Cancel via right-click menu -> board unchanged.
    right_click_route(&mut h, target_mid);
    click_menu_item(&mut h, "Auto-clean up tracks");
    assert!(h.state().preferences.routing.auto_remove_loops);
    assert!(h.state().views.active.board.tracks.dragging());
    h.hover_at(at(&h, target_mid));
    wait_for_loop_preview(&mut h);
    assert!(h.state().views.active.board.tracks.loop_removal_preview_for_test().is_some());
    right_click_route(&mut h, target_mid);
    click_menu_item(&mut h, "Cancel");
    h.run();
    assert!(!h.state().views.active.board.tracks.dragging());
    assert_eq!(h.state().session.revision(), rev0);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);

    // The release itself first enables cleanup. Even a promoted candidate must be visible
    // before it can publish, and Escape after that first paint must still revoke it.
    use crate::board_tracks::DragPolicy;
    for policy in [DragPolicy::Route(Mode::Highlight), DragPolicy::Route(Mode::Shove)] {
        h.state_mut().views.active.board.tracks.drag_policy = policy;
        h.state_mut().preferences.routing.auto_remove_loops = false;
        h.state_mut().preferences.routing.modifier_loop_removal = true;
        h.hover_at(at(&h, drag_mid));
        h.run();
        h.key_press(Key::D);
        h.run_steps(6);
        cold_click(&mut h, target_mid, Modifiers::ALT | Modifiers::SHIFT);
        h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
        for _ in 0..600 {
            if h.state().views.active.board.tracks.painted_loop_preview() {
                break;
            }
            h.step();
        }
        assert_eq!(h.state().session.revision(), rev0, "{policy:?}: {:?} {:?}", h.state().message, tracks(&h));
        let state = &h.state().views.active.board.tracks;
        assert!(state.painted_loop_preview(), "{policy:?}: {:?} {state:?}", h.state().message);
        assert_eq!(state.loop_removal_preview_for_test().unwrap().removed_tracks, upper_ids);
        h.key_press(Key::Escape);
        h.run_steps(40);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
    h.state_mut().views.active.board.tracks.drag_policy = DragPolicy::Route(Mode::Highlight);
    h.state_mut().preferences.routing.auto_remove_loops = true;
    h.state_mut().preferences.routing.modifier_loop_removal = false;
    // Drag and click to commit: removes upper detour in 1 undo step, and single Undo restores.
    h.hover_at(at(&h, drag_mid));
    h.run();
    h.key_press(Key::D);
    h.run_steps(6);
    cold_click(&mut h, target_mid, Modifiers::NONE);
    super::board_tracks::settle_copper_release(&mut h, rev0);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), rev0 + 1);
    let after_ids: std::collections::BTreeSet<_> = tracks(&h).into_iter().map(|t| t.id).collect();
    for id in &upper_ids {
        assert!(!after_ids.contains(id), "upper detour track {id} should be removed on shaping commit");
    }
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);

    // With Auto-clean up tracks OFF, shaping commits without removing the upper detour.
    h.state_mut().preferences.routing.auto_remove_loops = false;
    h.run();
    h.hover_at(at(&h, drag_mid));
    h.run();
    h.key_press(Key::D);
    h.run_steps(6);
    h.hover_at(at(&h, target_mid));
    h.run_steps(40);
    drop_shaped_track(&mut h, target_mid);
    assert_eq!(h.state().message, None);
    let kept_ids: std::collections::BTreeSet<_> = tracks(&h).into_iter().map(|t| t.id).collect();
    for id in &upper_ids {
        assert!(kept_ids.contains(id), "toggle OFF must keep upper detour track {id}");
    }
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);

    // With Auto-clean up tracks ON and a locked upper track, shaping preserves the loop and posts a notice.
    h.state_mut().preferences.routing.auto_remove_loops = true;
    let locked_track = *upper_ids.iter().next().unwrap();
    let board_id = h.state().views.active.board.target.unwrap().board;
    let rev = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::board::track::SET_COPPER_LOCKED,
        &json!({"board": board_id, "tracks": [locked_track], "locked": true, "expected_revision": rev}),
    );
    h.run();
    h.hover_at(at(&h, drag_mid));
    h.run();
    h.key_press(Key::D);
    h.run_steps(6);
    h.hover_at(at(&h, target_mid));
    h.run_steps(60);
    drop_shaped_track(&mut h, target_mid);
    assert_eq!(h.state().message, None);
    let locked_after: std::collections::BTreeSet<_> = tracks(&h).into_iter().map(|t| t.id).collect();
    for id in &upper_ids {
        assert!(locked_after.contains(id), "locked upper detour track {id} must be preserved during shaping");
    }
    assert!(
        h.state().loop_notice.as_deref().is_some_and(|n| n.contains("locked")),
        "expected locked notice during shaping, got {:?}",
        h.state().loop_notice
    );
}

/// Resuming ordinary routing after a published circular guide curve recovers the published
/// endpoint's copper contact and resolves its net against current connectivity, so same-net
/// body snapping, foreign endpoint rejection, and per-net loop-removal overrides all work
/// immediately before any subsequent click.
#[test]
fn resumed_route_from_connected_curve_keeps_net_identity_and_override() {
    for (resume_via_x, auto_remove_loops, net_override, expect_removed) in
        [(false, true, NetLoopOverride::AllowLoops, false), (true, false, NetLoopOverride::RemoveLoops, true)]
    {
        let TwoNetBoard { mut h, a: (a1, a2), b: (b1, b2), nets: (net_a, _) } = two_net_board();
        add_horizontal_trunk(&mut h, a1, a2, -5_080_000, 250_000);
        let original = tracks(&h);
        let board_target = h.state().views.active.board.target.unwrap();
        let top = layer_named(&h, "Top");
        let pt_a = p(2_540_000, -5_080_000);
        let rejoin = p(10_160_000, -5_080_000);
        let foreign = p(rejoin.x_nm, rejoin.y_nm + 760_000);
        // Add a Net B stub whose endpoint sits within 8 px of `rejoin` at zoom 1.0, plus a
        // horizontal Net B body at y = +2.54 mm.
        let rev = h.state().session.revision();
        h.state_mut().run(
            pcbcraft_engine::ADD_TRACKS,
            &json!({
                "layer": top,
                "points": [b1, p(b1.x_nm, 2_540_000), p(rejoin.x_nm, 2_540_000), foreign],
                "width_nm": 250_000,
                "expected_revision": rev
            }),
        );
        assert_eq!(h.state().message, None);
        // Add an eligible circular Silkscreen guide near the start prefix so we can place a real
        // connected circular arc on Net A whose length (prefix + arc ~= 3.27 mm) is shorter than
        // the old trunk span [pt_a, rejoin] (7.62 mm).
        let silk = h
            .state()
            .session
            .project()
            .unwrap()
            .boards()
            .next()
            .unwrap()
            .layers()
            .into_iter()
            .find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Silkscreen)
            .unwrap()
            .id;
        let circle_center = p(3_810_000, -6_350_000);
        let circle_radius = 600_000;
        let rev = h.state().session.revision();
        h.state_mut().run(
            pcbcraft_engine::board::drawing::ADD_DRAWING,
            &json!({
                "board": board_target.board,
                "expected_revision": rev,
                "layer": silk,
                "closed": true,
                "stroke_nm": 100_000,
                "points": [
                    {"x_nm": circle_center.x_nm - circle_radius, "y_nm": circle_center.y_nm},
                    {"x_nm": circle_center.x_nm + circle_radius, "y_nm": circle_center.y_nm}
                ],
                "arcs": [
                    {"edge": 0, "center": circle_center, "direction": "clockwise"},
                    {"edge": 1, "center": circle_center, "direction": "clockwise"}
                ]
            }),
        );
        assert_eq!(h.state().message, None);
        h.state_mut().preferences.routing.auto_remove_loops = auto_remove_loops;
        h.state_mut().board_appearance.set_net_loop_override(board_target, net_a, net_override).unwrap();
        h.query_all_by_label("Fit board").next().unwrap().click();
        h.run();

        // Start on Net A's trunk at pt_a, place a short prefix west of the circle, then hold Alt
        // over empty space south of the circle and click to publish the prefix + connected arc.
        h.key_press(Key::X);
        h.run();
        click_route(&mut h, pt_a);
        click_route(&mut h, p(2_540_000, -6_350_000));
        let arc_aim = p(3_810_000, -8_890_000);
        h.event(egui::Event::ModifiersChanged(Modifiers::ALT));
        h.hover_at(at(&h, arc_aim));
        h.run_steps(40);
        assert!(h.state().views.active.board.tracks.radius.active, "Alt should enter temporary circle follow over empty space");
        let aim_pos = at(&h, arc_aim);
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: aim_pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::ALT });
            h.step();
        }
        h.run_steps(160);
        assert_eq!(h.state().message, None);
        let arc = {
            let view = h.state().session.project().unwrap().board_view(board_target).unwrap();
            assert_eq!(view.arc_tracks().len(), 1, "expected one published guide arc");
            view.arc_tracks()[0].clone()
        };

        // Resume ordinary routing at the published arc endpoint, either via X (start_route) or by
        // releasing Alt (auto_circle -> resume_follow -> resume_route).
        if resume_via_x {
            h.key_press(Key::X);
            h.run_steps(10);
            h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
            h.run_steps(10);
        } else {
            h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
            h.hover_at(at(&h, arc.end));
            h.run_steps(20);
        }
        assert!(h.state().views.active.board.tracks.routing(), "resume_via_x={resume_via_x}: ordinary routing must be active");
        assert!(!h.state().views.active.board.tracks.radius.active);
        assert_eq!(h.state().views.active.board.tracks.fixed_route_points(), Some([arc.end].as_slice()));
        assert_eq!(
            h.state().views.active.board.tracks.route_contact(),
            Some(&crate::board_appearance::RouteContact::Copper(arc.id)),
            "resume_via_x={resume_via_x}: resumed draft must recover the published arc's copper contact"
        );

        // Zoom to 1.0 where Net B's `foreign` endpoint lies inside the 8 px snap radius of `rejoin`.
        h.state_mut().views.active.camera.set_zoom(1.);
        h.run();
        assert!(at(&h, rejoin).distance(at(&h, foreign)) < 8.);

        // 1. Foreign endpoint (Net B pad b2) must be rejected before any click on the resumed draft.
        h.hover_at(at(&h, b2));
        h.run_steps(10);
        assert!(
            h.state().views.active.board.tracks.preview_target_for_test().is_some_and(|(_, contacted)| !contacted),
            "resume_via_x={resume_via_x}: foreign pad b2 must not snap"
        );
        // 2. Foreign track body (Net B segment at y = +2.54 mm) must be rejected.
        h.hover_at(at(&h, p(5_080_000, 2_540_000)));
        h.run_steps(10);
        assert!(
            h.state().views.active.board.tracks.preview_target_for_test().is_some_and(|(_, contacted)| !contacted),
            "resume_via_x={resume_via_x}: foreign track body must not snap"
        );
        // 3. Same-net track body at `rejoin` snaps even though foreign endpoint `foreign` is < 8 px away.
        h.hover_at(at(&h, rejoin));
        if expect_removed {
            wait_for_loop_preview(&mut h);
        } else {
            h.run_steps(40);
        }
        assert_eq!(
            h.state().views.active.board.tracks.preview_target_for_test(),
            Some((rejoin, true)),
            "resume_via_x={resume_via_x}: same-net body snap must beat the nearby foreign endpoint"
        );
        // 4. Per-net loop override must take effect immediately in preview and on commit.
        assert_eq!(
            h.state().views.active.board.tracks.loop_removal_preview_for_test().is_some(),
            expect_removed,
            "resume_via_x={resume_via_x}: preview must honor per-net override {net_override:?}"
        );
        let rev_before_finish = h.state().session.revision();
        click_route(&mut h, rejoin);
        assert_eq!(h.state().message, None);
        assert_eq!(h.state().session.revision(), rev_before_finish + 1);
        let after_tracks = tracks(&h);
        if expect_removed {
            assert_trunk_replaced(&original, &after_tracks, pt_a, rejoin);
        } else {
            assert!(
                after_tracks
                    .iter()
                    .any(|t| t.start.y_nm == -5_080_000 && t.end.y_nm == -5_080_000 && t.start.x_nm == a1.x_nm && t.end.x_nm == a2.x_nm),
                "AllowLoops override on resumed curve must preserve the original trunk"
            );
        }
        let view = h.state().session.project().unwrap().board_view(board_target).unwrap();
        assert_eq!(view.arc_tracks().len(), 1, "the published connected arc must survive");
    }
}

/// Interactive Free Highlight drags propagate effective automatic, per-net, and modifier cleanup
/// intent alongside `allow_copper_collisions` while keeping the engine loop-cleanup planner
/// disabled: existing copper stays intact, no removal preview is shown, and the skipped-cleanup
/// notice appears after placement if and only if cleanup was requested.
#[test]
fn free_drag_reports_skipped_cleanup_only_when_requested_and_preserves_copper() {
    use crate::board_tracks::DragPolicy;

    let TwoNetBoard { mut h, a: (a1, a2), nets: (net_a, _), .. } = two_net_board();
    let board_target = h.state().views.active.board.target.unwrap();
    let top = layer_named(&h, "Top");
    let upper_y = a1.y_nm + 5_080_000;
    let lower_y = a1.y_nm - 3_810_000;
    let drag_x = a2.x_nm - 2_540_000;

    let rev = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_TRACKS,
        &json!({
            "layer": top,
            "width_nm": 250_000,
            "points": [a1, p(a1.x_nm, upper_y), p(a2.x_nm, upper_y), a2],
            "expected_revision": rev
        }),
    );
    assert_eq!(h.state().message, None);
    h.run();
    let upper_ids: std::collections::BTreeSet<_> = tracks(&h).into_iter().map(|t| t.id).collect();
    assert_eq!(upper_ids.len(), 3);

    let rev = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_TRACKS,
        &json!({
            "layer": top,
            "width_nm": 250_000,
            "points": [a1, p(a1.x_nm, lower_y), p(drag_x, lower_y), p(drag_x, a2.y_nm)],
            "expected_revision": rev
        }),
    );
    assert_eq!(h.state().message, None);
    h.run();

    let drag_mid = p(drag_x, (lower_y + a2.y_nm) / 2);
    let target_mid = p(a2.x_nm, (lower_y + a2.y_nm) / 2);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let expected_notice = "Loop cleanup skipped: free Highlight drag allows copper collisions";

    let cases = [
        ("auto on", true, false, NetLoopOverride::Default, Modifiers::NONE, true),
        ("auto off", false, false, NetLoopOverride::Default, Modifiers::NONE, false),
        ("per-net allow loops", true, false, NetLoopOverride::AllowLoops, Modifiers::NONE, false),
        ("per-net force remove", false, false, NetLoopOverride::RemoveLoops, Modifiers::NONE, true),
        ("modifier held", false, true, NetLoopOverride::Default, Modifiers::ALT | Modifiers::SHIFT, true),
        ("modifier not held", false, true, NetLoopOverride::Default, Modifiers::NONE, false),
    ];

    for (label, auto_remove_loops, modifier_loop_removal, net_override, drop_modifiers, expect_notice) in cases {
        h.state_mut().views.active.board.tracks.drag_policy = DragPolicy::Free;
        h.state_mut().preferences.routing.auto_remove_loops = auto_remove_loops;
        h.state_mut().preferences.routing.modifier_loop_removal = modifier_loop_removal;
        h.state_mut().board_appearance.set_net_loop_override(board_target, net_a, net_override).unwrap();
        h.state_mut().loop_notice = None;
        h.run();

        let rev0 = h.state().session.revision();
        h.hover_at(at(&h, drag_mid));
        h.run();
        h.key_press(Key::D);
        h.run_steps(6);
        assert!(h.state().views.active.board.tracks.dragging(), "{label}: D starts free drag");

        h.hover_at(at(&h, target_mid));
        h.run_steps(40);
        assert!(h.state().views.active.board.tracks.loop_removal_preview_for_test().is_none(), "{label}: free drag must never preview loop removals");
        assert!(h.state().loop_notice.is_none(), "{label}: skip notice must not appear before placement");

        cold_click(&mut h, target_mid, drop_modifiers);
        h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
        super::board_tracks::settle_copper_release(&mut h, rev0);

        assert_eq!(h.state().message, None, "{label}: unexpected error");
        assert_eq!(h.state().session.revision(), rev0 + 1, "{label}: free drag should commit in 1 revision");
        let after_ids: std::collections::BTreeSet<_> = tracks(&h).into_iter().map(|t| t.id).collect();
        for id in &upper_ids {
            assert!(after_ids.contains(id), "{label}: free drag must preserve existing upper detour track {id}");
        }
        assert_eq!(h.state().loop_notice.as_deref(), expect_notice.then_some(expected_notice), "{label}: unexpected loop_notice");

        h.state_mut().run("edit.undo", &json!({}));
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before, "{label}: undo must restore board");
    }
}

/// Post-placement cleanup (`Alt+L`) remains available when a drawing tool is merely armed,
/// but yields once a drawing or zone edit has uncommitted points or captured revision authority
/// so cleanup cannot advance the revision and cancel the unfinished edit.
#[test]
fn post_placement_shortcut_blocks_unfinished_drawing_and_zone_edits() {
    use crate::board_drawing::Tool;

    let pt_a = p(2_540_000, -5_080_000);
    let pt_b = p(12_700_000, -5_080_000);
    let place_uncleaned_loop = |h: &mut Harness<'_, PcbApp>| {
        h.key_press(Key::X);
        h.run();
        click_route(h, pt_a);
        click_route(h, p(pt_a.x_nm, -8_890_000));
        click_route(h, p(pt_b.x_nm, -8_890_000));
        click_route(h, pt_b);
        assert!(h.state().views.active.board.tracks.last_route.is_some());
    };

    // 1. Merely arming Lines allows Alt+L cleanup and preserves the armed tool.
    {
        let TwoNetBoard { mut h, a: (a1, a2), .. } = two_net_board();
        add_horizontal_trunk(&mut h, a1, a2, -5_080_000, 250_000);
        let original = tracks(&h);
        h.state_mut().preferences.routing.auto_remove_loops = false;
        h.state_mut().preferences.routing.post_placement_loop_removal = true;
        place_uncleaned_loop(&mut h);

        let layer = h.state().views.active.board.active_layer.clone();
        h.state_mut().views.active.board.tracks.cancel();
        h.state_mut().views.active.board.drawing.start(Tool::Lines, layer);
        h.run();
        assert_eq!(h.state().views.active.board.drawing.tool, Some(Tool::Lines));
        assert!(!h.state().views.active.board.drawing.has_pending_edit());

        let rev_before = h.state().session.revision();
        h.key_press_modifiers(Modifiers::ALT, Key::L);
        h.run_steps(40);
        assert_eq!(h.state().session.revision(), rev_before + 1, "merely armed Lines must allow Alt+L cleanup");
        assert_trunk_replaced(&original, &tracks(&h), pt_a, pt_b);
        assert_eq!(h.state().views.active.board.drawing.tool, Some(Tool::Lines), "armed Lines tool must survive cleanup");
    }

    // 2. Starting Lines and clicking a point blocks Alt+L and preserves the unfinished drawing draft.
    {
        let TwoNetBoard { mut h, a: (a1, a2), .. } = two_net_board();
        add_horizontal_trunk(&mut h, a1, a2, -5_080_000, 250_000);
        h.state_mut().preferences.routing.auto_remove_loops = false;
        h.state_mut().preferences.routing.post_placement_loop_removal = true;
        place_uncleaned_loop(&mut h);

        let layer = h.state().views.active.board.active_layer.clone();
        h.state_mut().views.active.board.tracks.cancel();
        h.state_mut().views.active.board.drawing.start(Tool::Lines, layer);
        h.run();
        let pt = at(&h, p(0, 5_080_000));
        click_canvas_at(&mut h, pt);
        h.run();
        assert!(h.state().views.active.board.drawing.has_pending_edit());

        let rev_before = h.state().session.revision();
        h.key_press_modifiers(Modifiers::ALT, Key::L);
        h.run_steps(40);
        assert_eq!(h.state().session.revision(), rev_before, "unfinished drawing draft must block Alt+L");
        assert!(h.state().loop_notice.is_none());
        assert!(h.state().views.active.board.drawing.has_pending_edit(), "drawing draft must remain intact");
        assert!(h.state().views.active.board.tracks.last_route.is_some());
    }

    // 3. Starting a zone via the real New Zone dialog and placing a point blocks Alt+L and
    // preserves the unfinished zone draft; escaping the draft and then the tool allows Alt+L.
    {
        let TwoNetBoard { mut h, a: (a1, a2), .. } = two_net_board();
        add_horizontal_trunk(&mut h, a1, a2, -5_080_000, 250_000);
        let original = tracks(&h);
        h.state_mut().preferences.routing.auto_remove_loops = false;
        h.state_mut().preferences.routing.post_placement_loop_removal = true;
        place_uncleaned_loop(&mut h);

        h.state_mut().begin_zone();
        h.run();
        h.get_by_role_and_label(egui::Role::Button, "Draw").click();
        h.run();
        assert!(h.state().views.active.board.zones.has_pending_edit());

        // Captured zone authority before the first point blocks Alt+L so revision advance cannot cancel it.
        let rev_before = h.state().session.revision();
        h.key_press_modifiers(Modifiers::ALT, Key::L);
        h.run_steps(40);
        assert_eq!(h.state().session.revision(), rev_before, "captured zone authority must block Alt+L");
        assert!(h.state().loop_notice.is_none());
        assert!(h.state().views.active.board.zones.has_pending_edit());

        // Placing a zone draft vertex also blocks Alt+L and keeps the draft intact.
        let pt = at(&h, p(0, 5_080_000));
        click_canvas_at(&mut h, pt);
        h.run();
        h.key_press_modifiers(Modifiers::ALT, Key::L);
        h.run_steps(40);
        assert_eq!(h.state().session.revision(), rev_before, "unfinished zone draft must block Alt+L");
        assert!(h.state().loop_notice.is_none());
        assert!(h.state().views.active.board.zones.has_pending_edit(), "zone draft must remain intact");

        // First Escape drops the draft while keeping captured zone authority; second Escape exits
        // the zone tool so Alt+L cleanup can proceed.
        h.key_press(Key::Escape);
        h.run();
        assert!(h.state().views.active.board.zones.has_pending_edit());
        h.key_press_modifiers(Modifiers::ALT, Key::L);
        h.run_steps(40);
        assert_eq!(h.state().session.revision(), rev_before, "captured zone authority must still block Alt+L after draft Escape");

        h.key_press(Key::Escape);
        h.run();
        assert!(!h.state().views.active.board.zones.has_pending_edit());
        h.key_press_modifiers(Modifiers::ALT, Key::L);
        h.run_steps(40);
        assert_eq!(h.state().session.revision(), rev_before + 1, "exiting zone tool must allow Alt+L");
        assert_trunk_replaced(&original, &tracks(&h), pt_a, pt_b);
    }
}

/// When all three global loop-removal triggers are off, a per-net `RemoveLoops` override keeps
/// `Remove loops with vias` enabled and editable across Preferences, Router Settings, the active
/// route context menu, and the track-shaping context menu; an `AllowLoops` override disables it.
#[test]
fn per_net_remove_loops_keeps_via_policy_editable_when_global_triggers_off() {
    use egui_kittest::kittest::NodeT;

    let TwoNetBoard { mut h, a: (a1, a2), nets: (net_a, _), .. } = two_net_board();
    add_horizontal_trunk(&mut h, a1, a2, -5_080_000, 250_000);
    let board_target = h.state().views.active.board.target.unwrap();

    h.state_mut().preferences.routing.auto_remove_loops = false;
    h.state_mut().preferences.routing.modifier_loop_removal = false;
    h.state_mut().preferences.routing.post_placement_loop_removal = false;
    h.state_mut().preferences.routing.remove_loops_with_vias = true;
    h.state_mut().board_appearance.set_net_loop_override(board_target, net_a, NetLoopOverride::RemoveLoops).unwrap();

    // 1. Preferences → PCB Editor keeps Remove loops with vias enabled and editable.
    let prefs_copy = h.state().preferences.clone();
    h.state_mut().dialog = crate::Dialog::Preferences(crate::preferences::PreferencesWindow::at_pcb_editor(prefs_copy));
    h.run();
    let pref_vias = h.get_by_role_and_label(egui::Role::CheckBox, "Remove loops with vias");
    pref_vias.scroll_to_me();
    assert!(!pref_vias.accesskit_node().is_disabled(), "Preferences must enable via toggle for per-net RemoveLoops");
    pref_vias.click();
    h.run();
    assert!(!h.state().preferences.routing.remove_loops_with_vias);
    click(&mut h, "OK");
    assert!(matches!(h.state().dialog, crate::Dialog::None));
    assert!(!h.state().preferences.routing.remove_loops_with_vias);

    // 2. Router Settings panel keeps Remove loops with vias enabled and editable.
    h.state_mut().views.active.board.router_settings_open = true;
    h.run();
    let router_vias = h.get_by_role_and_label(egui::Role::CheckBox, "Remove loops with vias");
    assert!(!router_vias.accesskit_node().is_disabled(), "Router Settings must enable via toggle for per-net RemoveLoops");
    router_vias.click();
    h.run();
    assert!(h.state().preferences.routing.remove_loops_with_vias);
    h.state_mut().views.active.board.router_settings_open = false;
    h.run();

    // 3. Active route context menu keeps Remove loops with vias enabled and editable.
    h.key_press(Key::X);
    h.run();
    click_route(&mut h, p(2_540_000, 2_540_000));
    right_click_route(&mut h, p(7_620_000, 2_540_000));
    click_menu_item(&mut h, "Remove loops with vias");
    assert!(!h.state().preferences.routing.remove_loops_with_vias, "Route context menu must toggle via policy");
    h.key_press(Key::Escape);
    h.run();
    h.key_press(Key::Escape);
    h.run();
    assert!(!h.state().views.active.board.tracks.tool);

    // 4. Track-shaping context menu keeps Remove loops with vias enabled and editable.
    let trunk_mid = p((a1.x_nm + a2.x_nm) / 2, -5_080_000);
    h.hover_at(at(&h, trunk_mid));
    h.run();
    h.key_press(Key::D);
    h.run_steps(6);
    assert!(h.state().views.active.board.tracks.dragging());
    right_click_route(&mut h, trunk_mid);
    click_menu_item(&mut h, "Remove loops with vias");
    assert!(h.state().preferences.routing.remove_loops_with_vias, "Shape context menu must toggle via policy");
    h.key_press(Key::Escape);
    h.run();

    // 5. Changing the net override to AllowLoops (with all global triggers still off) disables it again.
    h.state_mut().board_appearance.set_net_loop_override(board_target, net_a, NetLoopOverride::AllowLoops).unwrap();
    h.state_mut().views.active.board.router_settings_open = true;
    h.run();
    let router_vias = h.get_by_role_and_label(egui::Role::CheckBox, "Remove loops with vias");
    assert!(router_vias.accesskit_node().is_disabled(), "Router Settings must disable via toggle when no cleanup trigger is active");
}

/// Pressing Escape while the track-shaping right-click menu is open closes the menu and cancels
/// the active shaping drag (matching the Cancel item's `Esc` hint and `route_menu`).
#[test]
fn escape_in_open_shape_menu_cancels_active_track_drag() {
    let TwoNetBoard { mut h, a: (a1, a2), .. } = two_net_board();
    add_horizontal_trunk(&mut h, a1, a2, -5_080_000, 250_000);
    let rev0 = h.state().session.revision();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();

    let trunk_mid = p((a1.x_nm + a2.x_nm) / 2, -5_080_000);
    h.hover_at(at(&h, trunk_mid));
    h.run();
    h.key_press(Key::D);
    h.run_steps(6);
    assert!(h.state().views.active.board.tracks.dragging());

    right_click_route(&mut h, trunk_mid);
    assert!(h.state().views.active.board.tracks.dragging(), "opening shape menu keeps drag active");
    assert!(h.query_by_label("Cancel").is_some(), "shape menu should be open");

    h.key_press(Key::Escape);
    h.run();
    assert!(h.query_by_label("Cancel").is_none(), "Escape should close shape menu");
    assert!(!h.state().views.active.board.tracks.dragging(), "Escape in shape menu must cancel active drag");
    assert_eq!(h.state().session.revision(), rev0);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// When automatic loop removal would delete copper outside the visible viewport, publication stays
/// held with an outside-view status until the user cancels with Escape or pans/zooms all affected
/// copper into view (and panning back off-screen before the next frame keeps it held).
#[test]
fn clipped_loop_removal_preview_holds_commit_until_visible_or_cancelled() {
    let TwoNetBoard { mut h, a: (a1, a2), .. } = two_net_board();
    let trunk_y = -5_080_000;
    add_horizontal_trunk(&mut h, a1, a2, trunk_y, 250_000);
    let pt_a = p(2_540_000, trunk_y);
    let pt_b = p(10_160_000, trunk_y);
    let original = tracks(&h);
    let rev0 = h.state().session.revision();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let full_center = h.state().views.active.camera.center();
    let full_zoom = h.state().views.active.camera.zoom();

    let start_and_finish_clipped = |h: &mut Harness<'_, PcbApp>| {
        h.state_mut().views.active.camera.set_zoom(full_zoom);
        h.state_mut().views.active.camera.center_on(full_center);
        h.run();
        h.key_press(Key::X);
        h.run();
        click_route(h, pt_a);
        click_route(h, p(pt_a.x_nm, -8_890_000));
        click_route(h, p(pt_b.x_nm, -8_890_000));

        // Zoom tightly onto B so A (the other end of the removed old span) lies outside the canvas.
        h.state_mut().views.active.camera.set_zoom(12.0);
        h.state_mut().views.active.camera.center_on(pt_b);
        h.run_steps(5);
        let canvas = h.get_by_label("PCB canvas").rect();
        assert!(!canvas.contains(at(h, pt_a)), "start of old span must be outside the viewport");
        assert!(canvas.contains(at(h, pt_b)), "finishing contact must be inside the viewport");

        cold_click(h, pt_b, Modifiers::NONE);
        for _ in 0..200 {
            if h.state().views.active.board.tracks.preview_clipped_for_test() {
                break;
            }
            h.step();
        }
    };

    // 1. Clipped commit stays held, settles without repaint spin, and Escape cancels cleanly.
    start_and_finish_clipped(&mut h);
    assert!(h.ctx.has_requested_repaint(), "entering the clipped hold must refresh the status bar");
    h.run();
    h.get_by_label("Loop removal extends outside the view — pan or zoom out to inspect, or press Esc to cancel");
    assert_eq!(h.state().session.revision(), rev0, "clipped loop removal must not publish");
    assert!(h.state().views.active.board.tracks.preview_clipped_for_test());
    assert!(!h.state().views.active.board.tracks.painted_loop_preview());
    let status = h.state().views.active.board.tracks.preparation_status().unwrap_or_default();
    assert!(status.contains("outside the view"), "expected outside-view status, got: {status:?}");
    h.key_press(Key::Escape);
    h.run_steps(20);
    assert_eq!(h.state().session.revision(), rev0);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    if h.state().views.active.board.tracks.tool {
        h.key_press(Key::Escape);
        h.run();
    }

    // 2. Zooming into view shows one unclipped inspection frame; panning away before the next
    //    frame keeps publication held; zooming back in commits in one undo step.
    start_and_finish_clipped(&mut h);
    assert_eq!(h.state().session.revision(), rev0);
    assert!(h.state().views.active.board.tracks.preview_clipped_for_test());

    h.state_mut().views.active.camera.set_zoom(full_zoom);
    h.state_mut().views.active.camera.center_on(full_center);
    h.step();
    assert_eq!(h.state().session.revision(), rev0, "first unclipped frame must not publish yet");
    assert!(h.state().views.active.board.tracks.painted_loop_preview());
    assert!(!h.state().views.active.board.tracks.preview_clipped_for_test());
    assert!(h.ctx.has_requested_repaint(), "returning to view must refresh the status bar");

    // Pan/zoom away again before the second frame -> must reset gate and keep holding.
    h.state_mut().views.active.camera.set_zoom(12.0);
    h.state_mut().views.active.camera.center_on(pt_b);
    h.run();
    assert_eq!(h.state().session.revision(), rev0, "panning away before frame 2 must keep holding");
    assert!(h.state().views.active.board.tracks.preview_clipped_for_test());
    assert!(!h.state().views.active.board.tracks.painted_loop_preview());

    // Bring affected copper back into view -> commits cleanly in one undo step; Undo restores.
    h.state_mut().views.active.camera.set_zoom(full_zoom);
    h.state_mut().views.active.camera.center_on(full_center);
    super::board_tracks::settle_copper_release(&mut h, rev0);
    assert_eq!(h.state().session.revision(), rev0 + 1);
    assert_trunk_replaced(&original, &tracks(&h), pt_a, pt_b);
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Symmetric top-and-bottom clipping must place outward edge indicators on both the top and bottom
/// inset edges (never in the middle of the canvas) while keeping publication held until cancelled.
#[test]
fn symmetric_top_bottom_clipped_loop_removal_draws_outward_edge_indicators_and_holds() {
    let TwoNetBoard { mut h, a: (a1, a2), .. } = two_net_board();
    let top = layer_named(&h, "Top");
    let pt_a = p(5_500_000, -1_000_000);
    let pt_b = p(5_500_000, 1_000_000);
    let top_outer = p(8_500_000, -12_000_000);
    let bot_outer = p(8_500_000, 12_000_000);

    // Build a planar route on net A whose middle detour between pt_a and pt_b extends symmetrically
    // above and below y = 0 at x in [7.5 mm, 9.5 mm].
    let rev = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_TRACKS,
        &json!({
            "layer": top,
            "width_nm": 250_000,
            "points": [
                a1,
                p(a1.x_nm, -2_000_000),
                p(5_500_000, -2_000_000),
                pt_a,
                p(7_500_000, -1_000_000),
                p(7_500_000, -12_000_000),
                p(9_500_000, -12_000_000),
                p(9_500_000, 12_000_000),
                p(7_500_000, 12_000_000),
                p(7_500_000, 1_000_000),
                pt_b,
                p(5_500_000, 14_000_000),
                p(a2.x_nm, 14_000_000),
                a2
            ],
            "expected_revision": rev
        }),
    );
    assert_eq!(h.state().message, None);
    h.run();

    let rev0 = h.state().session.revision();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();

    // Zoom in centered at (7.5 mm, 0) so pt_a and pt_b are in view, while the removed detour's
    // top (y = -12 mm) and bottom (y = +12 mm) vertices are symmetrically clipped above and below
    // the canvas (and horizontally inside it).
    h.state_mut().views.active.camera.set_zoom(4.0);
    h.state_mut().views.active.camera.center_on(p(7_500_000, 0));
    h.run_steps(5);

    let canvas = h.get_by_label("PCB canvas").rect();
    assert!(canvas.contains(at(&h, pt_a)), "start contact must be in view");
    assert!(canvas.contains(at(&h, pt_b)), "end contact must be in view");
    let top_screen = at(&h, top_outer);
    let bot_screen = at(&h, bot_outer);
    assert!(
        top_screen.x > canvas.min.x && top_screen.x < canvas.max.x && top_screen.y < canvas.min.y,
        "top detour must clip above canvas: {top_screen:?} vs {canvas:?}"
    );
    assert!(
        bot_screen.x > canvas.min.x && bot_screen.x < canvas.max.x && bot_screen.y > canvas.max.y,
        "bottom detour must clip below canvas: {bot_screen:?} vs {canvas:?}"
    );

    h.key_press(Key::X);
    h.run();
    click_route(&mut h, pt_a);
    cold_click(&mut h, pt_b, Modifiers::NONE);
    for _ in 0..200 {
        if h.state().views.active.board.tracks.preview_clipped_for_test() {
            break;
        }
        h.step();
    }
    h.run();

    // Publication remains held with outside-view status.
    assert_eq!(h.state().session.revision(), rev0, "symmetric clipped loop removal must stay held");
    assert!(h.state().views.active.board.tracks.preview_clipped_for_test());
    assert!(!h.state().views.active.board.tracks.painted_loop_preview());
    let status = h.state().views.active.board.tracks.preparation_status().unwrap_or_default();
    assert!(status.contains("outside the view"), "expected outside-view status, got: {status:?}");

    // Inspect the painted collision-colored edge chevrons on the canvas.
    let color = pcbcraft_chrome::canvas_scheme::active().collision;
    let inset = canvas.shrink(10.0);
    let mut arrows = Vec::new();
    for shape in &h.output().shapes {
        if shape.clip_rect == canvas
            && let egui::Shape::Path(path) = &shape.shape
            && path.closed
            && path.points.len() == 3
            && path.fill == color
        {
            let tip = path.points[0];
            let base_mid = path.points[1].lerp(path.points[2], 0.5);
            let dir = (tip - base_mid).normalized();
            let anchor = tip - dir * 6.0;
            arrows.push((anchor, dir));
        }
    }
    assert_eq!(arrows.len(), 2, "expected one top and one bottom edge indicator, got {arrows:?}");
    assert!(
        arrows.iter().any(|(a, d)| (a.y - inset.min.y).abs() < 0.5 && a.x > inset.min.x && a.x < inset.max.x && d.y < -0.95 && d.x.abs() < 0.05),
        "expected outward-up indicator on top inset edge ({}), got {arrows:?}",
        inset.min.y
    );
    assert!(
        arrows.iter().any(|(a, d)| (a.y - inset.max.y).abs() < 0.5 && a.x > inset.min.x && a.x < inset.max.x && d.y > 0.95 && d.x.abs() < 0.05),
        "expected outward-down indicator on bottom inset edge ({}), got {arrows:?}",
        inset.max.y
    );

    // Escape cancels cleanly with no board change.
    h.key_press(Key::Escape);
    h.run_steps(20);
    assert_eq!(h.state().session.revision(), rev0);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Running post-placement `Alt+L` cleanup while Follow circle is armed idle (no guide picked)
/// cleans up the last route without deactivating Follow circle.
#[test]
fn post_placement_last_route_cleanup_keeps_idle_follow_circle_tool_armed() {
    let TwoNetBoard { mut h, a: (a1, a2), .. } = two_net_board();
    let trunk_y = -5_080_000;
    add_horizontal_trunk(&mut h, a1, a2, trunk_y, 250_000);
    let pt_a = p(2_540_000, trunk_y);
    let pt_b = p(10_160_000, trunk_y);
    let original = tracks(&h);

    h.state_mut().preferences.routing.auto_remove_loops = false;
    h.state_mut().preferences.routing.post_placement_loop_removal = true;
    h.key_press(Key::X);
    h.run();
    click_route(&mut h, pt_a);
    click_route(&mut h, p(pt_a.x_nm, -8_890_000));
    click_route(&mut h, p(pt_b.x_nm, -8_890_000));
    click_route(&mut h, pt_b);
    h.key_press(Key::Escape);
    h.run();
    let rev_before = h.state().session.revision();

    h.state_mut().start_circle_route();
    h.run();
    assert!(h.state().views.active.board.tracks.radius.active && h.state().views.active.board.tracks.radius.guided);

    h.key_press_modifiers(Modifiers::ALT, Key::L);
    h.run_steps(40);
    assert_eq!(h.state().session.revision(), rev_before + 1, "Alt+L must clean up the last route");
    assert_trunk_replaced(&original, &tracks(&h), pt_a, pt_b);
    assert!(
        h.state().views.active.board.tracks.radius.active && h.state().views.active.board.tracks.radius.guided,
        "idle Follow circle tool must stay armed after Alt+L cleanup"
    );
}

/// Starting a route from a Top-only SMD pad while Bottom is active switches the active layer to
/// Top, previews loop cleanup of the old Top detour, commits the replacement in one Undo step,
/// and restores the original board on Undo.
#[test]
fn starting_route_from_top_only_pad_while_bottom_is_active_previews_and_commits_cleanup_on_top() {
    let TwoNetBoard { mut h, a: (a1, a2), .. } = two_net_board();
    let top = layer_named(&h, "Top");
    let bottom = layer_named(&h, "Bottom");
    let top_id = Uuid::parse_str(&top).unwrap();
    let bottom_id = Uuid::parse_str(&bottom).unwrap();
    {
        let target = h.state().views.active.board.target.unwrap();
        let board = h.state().session.project().unwrap().board_view(target).unwrap();
        let pad = board.footprints().next().unwrap().pads.into_iter().find(|pad| pad.number == "2").unwrap();
        assert!(pad.copper_land_on(top_id).is_some(), "fixture pad must have Top copper");
        assert!(pad.copper_land_on(bottom_id).is_none(), "fixture pad must be Top-only");
    }

    // Existing Top detour above a1 and a2 so the lower replacement path does not touch it mid-route.
    let rev = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_TRACKS,
        &json!({
            "layer": top,
            "width_nm": 250_000,
            "points": [a1, p(a1.x_nm, 5_080_000), p(a2.x_nm, 5_080_000), a2],
            "expected_revision": rev
        }),
    );
    assert_eq!(h.state().message, None);
    h.run();
    let detour_ids: std::collections::BTreeSet<_> = tracks(&h).into_iter().map(|t| t.id).collect();
    assert_eq!(detour_ids.len(), 3);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let rev0 = h.state().session.revision();

    // Activate Bottom before starting the route on the Top-only pad.
    click(&mut h, "Activate layer Bottom");
    assert_eq!(h.state().views.active.board.active_layer.as_deref(), Some(bottom.as_str()));

    h.key_press(Key::X);
    h.run();
    click_route(&mut h, a1);
    assert_eq!(
        h.state().views.active.board.active_layer.as_deref(),
        Some(top.as_str()),
        "starting on a Top-only pad while Bottom is active must switch the active layer to Top"
    );

    click_route(&mut h, p(a1.x_nm, -3_810_000));
    click_route(&mut h, p(a2.x_nm, -3_810_000));
    h.hover_at(at(&h, a2));
    wait_for_loop_preview(&mut h);
    let preview = h
        .state()
        .views
        .active
        .board
        .tracks
        .loop_removal_preview_for_test()
        .expect("hovering the destination pad must preview cleanup of the old Top detour");
    assert_eq!(preview.removed_tracks, detour_ids, "preview must target the full old Top detour");
    assert!(!preview.removed_segments.is_empty(), "preview must highlight old Top segments for removal");
    assert!(preview.removed_segments.iter().all(|seg| seg.layer == top_id), "all previewed removals must be on Top: {:?}", preview.removed_segments);

    // Finish on a2: replaces the old detour on Top in one Undo step.
    click_route(&mut h, a2);
    assert_eq!(h.state().session.revision(), rev0 + 1);
    let after = tracks(&h);
    assert!(after.iter().all(|t| !detour_ids.contains(&t.id)), "old Top detour must be removed: {after:?}");
    assert!(after.iter().all(|t| t.layer == top_id), "replacement tracks must lie on Top: {after:?}");

    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}
