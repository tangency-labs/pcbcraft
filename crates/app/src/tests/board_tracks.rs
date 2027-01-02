//! Track routing exercises real canvas input and the same transactions used by MCP.
use super::*;
use pcbcraft_engine as engine;
#[path = "../../../engine/examples/demo_support/circular_guide.rs"]
mod guide_fixture;
use pcbcraft_engine::{
    CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_FOOTPRINT, PLACE_SYMBOL,
    board::{ratsnest::Airwire, track::Track, update::INITIALIZE_BASELINE},
    persistence::encode_documents,
    schematic::Point,
};
use std::collections::BTreeSet;
use uuid::Uuid;

/// The radius tool uses real canvas clicks and the prepared edit queue, preserves the
/// displayed radius in native copper, and commits one Undo step. It stays usable on arc boards.
#[test]
fn radius_tool_places_a_true_arc_and_cancels_the_next_pickup() {
    let mut h = routable();
    h.state_mut().preferences.units = pcbcraft_chrome::units::Unit::Mm;
    h.state_mut().start_radius_route();
    h.run();
    click(&mut h, "Centerline radius");
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.get_by_label("Centerline radius").type_text("2.54");
    h.run();
    h.state_mut().preferences.units = pcbcraft_chrome::units::Unit::Mil;
    h.run();
    click(&mut h, "Close");
    h.state_mut().views.active.camera.center_on(Point { x_nm: 3_810_000, y_nm: -5_080_000 });
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    click_route(&mut h, Point { x_nm: 1_270_000, y_nm: -7_620_000 });
    click_route(&mut h, Point { x_nm: 2_540_000, y_nm: -7_620_000 });
    click_route(&mut h, Point { x_nm: 3_810_000, y_nm: -5_080_000 });
    h.run_steps(100);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    let snapshot = h.state().session.snapshot().unwrap();
    let board = snapshot.boards().next().unwrap();
    assert_eq!(board.arc_tracks().len(), 1);
    let arc = &board.arc_tracks()[0];
    assert_eq!(arc.start, Point { x_nm: 1_270_000, y_nm: -7_620_000 });
    assert_eq!(arc.end, Point { x_nm: 3_810_000, y_nm: -5_080_000 });
    assert_eq!(arc.radius_squared_nm2().unwrap(), 2_540_000_i128.pow(2));
    let after = encode_documents(snapshot).unwrap();
    click_route(&mut h, Point { x_nm: 1_270_000, y_nm: -7_620_000 });
    assert!(h.state().views.active.board.tracks.radius.has_pending_input());
    h.key_press(Key::Escape);
    h.run();
    assert!(!h.state().views.active.board.tracks.radius.has_pending_input());
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), after);
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// A technical layer cannot retain a copper tool that consumes clicks but cannot place.
#[test]
fn radius_tool_releases_input_when_switching_to_outline() {
    let mut h = routable();
    h.state_mut().start_radius_route();
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click(&mut h, "Activate layer Board Outline");
    h.run();
    assert!(!h.state().views.active.board.tracks.radius.active);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Sweeping into fixed copper keeps a visible legal ghost; exiting it restores a detour.
#[test]
fn walkaround_preview_does_not_disappear_inside_an_obstacle() {
    let mut h = routable();
    let layer = h.state().views.active.board.active_layer.clone().unwrap();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::ADD_TRACKS,&json!({"layer":layer,"width_nm":500_000,"points":[{"x_nm":4_000_000,"y_nm":-7_620_000},{"x_nm":4_000_000,"y_nm":-2_540_000}],"expected_revision":revision}));
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.key_press(Key::X);
    h.run();
    click_route(&mut h, Point { x_nm: 1_270_000, y_nm: -5_080_000 });
    let tint = pcbcraft_chrome::canvas_scheme::active().copper_front.lerp_to_gamma(egui::Color32::WHITE, 0.35);
    for x_nm in [2_540_000, 3_810_000, 4_000_000, 4_190_000, 7_620_000, 4_000_000, 2_540_000] {
        h.hover_at(at(&h, Point { x_nm, y_nm: -5_080_000 }));
        h.run_steps(200);
        assert!(
            h.output().shapes.iter().any(|shape| matches!(&shape.shape,egui::Shape::LineSegment{stroke,..} if stroke.color==tint)),
            "missing preview at x={x_nm}, status={:?}",
            h.state().views.active.board.tracks.preparation_status()
        );
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// The real route tool detours around fixed, locked copper and publishes one native transaction.
#[test]
fn interactive_walkaround_avoids_fixed_via_and_round_trips() {
    let mut h = routable();
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_VIA,
        &json!({"at":{"x_nm":4_000_000,"y_nm":-5_080_000},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":revision}),
    );
    let via = h.state().session.project().unwrap().boards().next().unwrap().vias()[0].id;
    let revision = h.state().session.revision();
    let target = h.state().session.project().unwrap().board_target().unwrap().board;
    h.state_mut()
        .run(pcbcraft_engine::board::track::SET_COPPER_LOCKED, &json!({"board":target,"vias":[via],"locked":true,"expected_revision":revision}));
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    h.key_press(Key::X);
    h.run();
    click_route(&mut h, Point { x_nm: 1_270_000, y_nm: -5_080_000 });
    click_route(&mut h, Point { x_nm: 7_620_000, y_nm: -5_080_000 });
    h.key_press(Key::Enter);
    h.run_steps(30);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    let routed = tracks(&h);
    assert!(routed.len() > 1, "the straight leg intersects the fixed via");
    assert!(routed.iter().any(|t| t.start.y_nm != -5_080_000 || t.end.y_nm != -5_080_000));
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    assert_eq!(board.vias()[0].at, Point { x_nm: 4_000_000, y_nm: -5_080_000 });
    assert!(board.vias()[0].locked);
    let report = board.check_design(board.effective_rules().values);
    assert!(
        !report.violations.iter().any(|v| matches!(v.kind, pcbcraft_engine::board::drc::Kind::Clearance | pcbcraft_engine::board::drc::Kind::Short))
    );
    let after = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let packed = pcbcraft_engine::persistence::encode_packed(h.state().session.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(pcbcraft_engine::persistence::decode_packed(&packed).unwrap().project).unwrap(), after);
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    h.state_mut().run("edit.redo", &json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), after);
}

/// A required class clearance that leaves no legal escape blocks the click without mutation.
#[test]
fn walkaround_refuses_an_impossible_pad_escape_without_publishing() {
    let mut h = routable();
    classify_route(&mut h, "Tight escape", json!({"clearance_nm":700_000,"min_track_width_nm":400_000,"preferred_track_width_nm":500_000}));
    let line = airwires(&h)[0].clone();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.state_mut().preferences.units = pcbcraft_chrome::units::Unit::Mm;
    h.key_press(Key::X);
    h.run();
    click_route(&mut h, line.from.position);
    click_route(&mut h, Point { x_nm: line.from.position.x_nm, y_nm: -2_540_000 });
    // The refusal names the width that could not fit, not just "choose another point".
    let message = h.state().message.clone().unwrap_or_default();
    assert!(message.contains("blocked"), "{message}");
    assert!(message.contains("0.5 mm"), "{message}");
    h.key_press(Key::Enter);
    h.run_steps(20);
    assert!(tracks(&h).is_empty());
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// A route from an unconnected pad cannot acquire a named net through overlap, either
/// directly or after fixing a free vertex. Rejected clicks leave copper and history intact.
#[test]
fn an_unconnected_pad_route_cannot_join_a_named_terminal() {
    for vertex in [false, true] {
        let mut h = routable();
        let footprint = h.state().session.project().unwrap().boards().next().unwrap().footprints().next().unwrap();
        let unknown = footprint.pads.iter().find(|pad| pad.net.is_none()).unwrap().center;
        let named = footprint.pads.iter().find(|pad| pad.net.is_some()).unwrap().center;
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let revision = h.state().session.revision();
        h.key_press(Key::X);
        h.run();
        click_route(&mut h, unknown);
        if vertex {
            click_route(&mut h, Point { x_nm: unknown.x_nm, y_nm: unknown.y_nm - 2_540_000 });
            assert_eq!(h.state().message, None);
        }
        click_route(&mut h, named);
        h.run_steps(200);
        assert_eq!(h.state().message, None);
        assert_eq!(h.state().session.revision(), revision, "a clamped click fixes a vertex without auto-joining or auto-finishing");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        h.key_press(Key::Enter);
        h.run_steps(200);
        assert_eq!(h.state().message, None);
        assert!(
            h.state().session.project().unwrap().boards().next().unwrap().copper_nets().expect("arc-free test board has a copper net map").is_empty()
        );
        assert_eq!(h.state().session.revision(), revision + 1);
        let target = h.state().views.active.board.target.unwrap();
        let query = h.state().session.clearance_query_with_rules(target, &json!({})).unwrap();
        let named_pad = query.objects().iter().find(|o| o.at == named && !o.intended_nets.is_empty()).unwrap();
        for track in tracks(&h) {
            let id = track.id.to_string();
            let object = query.objects().iter().find(|o| o.name == id).unwrap();
            assert!(object.intended_nets.is_empty(), "unknown pad route adopted the named net");
            assert!(object.contour.gap(&named_pad.contour) >= 200_000., "clamped endpoint broke foreign-pad clearance");
        }
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        h.key_press(Key::Escape);
        h.run();
        assert!(tracks(&h).is_empty());
    }
}

/// Two 0402 resistors whose first terminals share an accepted net, on a two-layer board,
/// opened in the PCB layout with the Top copper layer active.
pub(super) fn routable<'a>() -> Harness<'a, PcbApp> {
    routable_with("resistor-0402")
}

/// Select a physical package with enough pad spacing for the fixture's authored class rules.
fn routable_with<'a>(definition: &str) -> Harness<'a, PcbApp> {
    routable_spaced(definition, 10_160_000)
}

/// Resolve the same command-created board at a chosen footprint pitch for routing channels.
fn routable_spaced<'a>(definition: &str, pitch_nm: i64) -> Harness<'a, PcbApp> {
    routable_connected(definition, pitch_nm, &["1"], 2)
}

/// Two 0402 resistors on the routable board with two accepted nets: terminal 1 to terminal 1
/// and terminal 2 to terminal 2, so copper can be refused for joining them.
pub(super) fn routable_two_nets<'a>() -> Harness<'a, PcbApp> {
    routable_connected("resistor-0402", 10_160_000, &["1", "2"], 2)
}

/// The routable board, connecting each listed terminal of the first resistor to the same
/// terminal of the second before board setup and the accepted baseline.
fn routable_connected<'a>(definition: &str, pitch_nm: i64, terminals: &[&str], layers: usize) -> Harness<'a, PcbApp> {
    routable_named(definition, pitch_nm, terminals, layers, None)
}

/// Build a connected two-resistor board, optionally giving its routed net an exact label.
fn routable_named<'a>(definition: &str, pitch_nm: i64, terminals: &[&str], layers: usize, name: Option<&str>) -> Harness<'a, PcbApp> {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let mut symbols = Vec::new();
    for index in 0..2 {
        let revision = h.state().session.revision();
        h.state_mut().run(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":index*10_000_000,"y_nm":0,"expected_revision":revision}));
        let symbol = h.state().session.project().unwrap().symbols().last().unwrap().id();
        symbols.push(symbol.clone());
        let revision = h.state().session.revision();
        h.state_mut().run(
            PLACE_FOOTPRINT,
            &json!({"symbol":symbol,"definition":definition,"mapping":{"1":"2","2":"1"},"x_nm":index*pitch_nm,"y_nm":0,"expected_revision":revision}),
        );
    }
    for terminal in terminals {
        let revision = h.state().session.revision();
        h.state_mut().run(
            CONNECT_PINS,
            &json!({"from":{"symbol":symbols[0],"terminal":terminal},"to":{"symbol":symbols[1],"terminal":terminal},"expected_revision":revision}),
        );
        assert_eq!(h.state().message, None, "connect terminal {terminal}");
    }
    if let Some(name) = name {
        let terminal = engine::schematic::Terminal::parse(&json!({"symbol":symbols[0],"terminal":"1"})).unwrap();
        let at = h.state().session.project().unwrap().terminal_position(terminal).unwrap();
        let revision = h.state().session.revision();
        h.state_mut().run(engine::net_labels::ADD, &json!({"name":name,"style":"global","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
    }
    let revision = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":layers,"resolve_existing_footprints":true,"expected_revision":revision}));
    let revision = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BASELINE, &json!({"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h.query_all_by_label("Fit board").next().unwrap().click();
    h.run();
    click(&mut h, "Activate layer Top");
    h
}

/// Curved copper and straight tracks are painted natively, without a canvas-wide refusal notice.
#[test]
fn circular_copper_paints_native_tracks() {
    let mut h = routable();
    let top = layer_named(&h, "Top");
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_TRACKS,
        &json!({
            "layer":top,"width_nm":250000,"points":[{"x_nm":5080000,"y_nm":0},{"x_nm":7620000,"y_nm":0}],"expected_revision":revision
        }),
    );
    assert_eq!(h.state().message, None);
    let revision = h.state().session.revision();
    let board = h.state().session.project().unwrap().board_target().unwrap().board;
    h.state_mut().run(pcbcraft_engine::board::arc::SET_ARCS, &json!({"board":board,"arcs":[{
        "id":"00000000-0000-0000-0000-000000000001","layer":top,"width_nm":250000,
        "center":{"x_nm":0,"y_nm":0},"start":{"x_nm":5000000,"y_nm":0},"end":{"x_nm":0,"y_nm":5000000},"direction":"clockwise"}],"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.run();
    h.get_by_label("PCB canvas");
    let arc_start = at(&h, Point { x_nm: 5_000_000, y_nm: 0 });
    let arc_end = at(&h, Point { x_nm: 0, y_nm: 5_000_000 });
    let arc_visible = |h: &Harness<'_, PcbApp>| {
        h.output().shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Path(path) if path.points.len() > 2
            && path.points.first().is_some_and(|start| start.distance(arc_start) < 0.001)
            && path.points.last().is_some_and(|end| end.distance(arc_end) < 0.001))
        })
    };
    assert!(arc_visible(&h), "the arc is painted as a curve");
    let end = hold_drag(&mut h, Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 2_000_000, y_nm: 0 });
    assert!(h.state().views.active.board.draft.is_some(), "a footprint moves on a board with an arc");
    assert!(arc_visible(&h), "the arc stays in place while a footprint is dragged");
    h.key_press(Key::Escape);
    h.run();
    assert!(h.state().views.active.board.draft.is_none());
    h.event(egui::Event::PointerButton { pos: end, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run();
    h.state_mut().views.active.board.selection.clear();
    let painted_tracks = tracks(&h);
    let [track] = painted_tracks.as_slice() else { panic!("expected one track") };
    assert!(track_has_color(&h, [track.start, track.end], pcbcraft_chrome::board::copper_color(Some(true))));
    h.state_mut().views.active.board.hidden_layers.insert(top.clone());
    h.run();
    assert!(!arc_visible(&h), "hiding the layer hides the arc");
    h.state_mut().views.active.board.hidden_layers.remove(&top);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
    let revision = h.state().session.revision();
    click(&mut h, "Board setup…");
    assert!(matches!(h.state().dialog, Dialog::BoardSetup(_)));
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
    let arcs = h.state().session.project().unwrap().boards().next().unwrap().arc_tracks().to_vec();
    click_route(&mut h, Point { x_nm: 6_500_000, y_nm: 0 });
    assert_eq!(h.state().views.active.board.tracks.selected.len(), 1);
    h.key_press(Key::Delete);
    h.run_steps(100);
    assert_eq!(h.state().message, None);
    assert!(tracks(&h).is_empty());
    assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().arc_tracks(), arcs.as_slice());
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(pcbcraft_engine::persistence::encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert!(h.state().session.project().unwrap().boards().next().unwrap().arc_tracks().is_empty());
}

/// The Track tool uses the arc-aware planner and commit job on the actual canvas. Walkaround
/// detours on the active layer, and Shove moves a straight track beside a fixed arc. Undo
/// restores the original copper in both cases.
#[test]
fn canvas_routes_past_fixed_circular_copper() {
    use pcbcraft_engine::board::{route::Mode, setup::LayerPurpose};

    for mode in [Mode::Walkaround, Mode::Shove] {
        let mut h = routable();
        let board = h.state().session.project().unwrap().board_target().unwrap();
        let top = layer_named(&h, "Top");
        let outline = h
            .state()
            .session
            .project()
            .unwrap()
            .board_view(board)
            .unwrap()
            .layers()
            .into_iter()
            .find(|layer| layer.purpose == LayerPurpose::Outline)
            .unwrap()
            .id;
        let p = |x_nm, y_nm| Point { x_nm, y_nm };
        let revision = h.state().session.revision();
        h.state_mut().run(
            pcbcraft_engine::ADD_DRAWING,
            &json!({"board":board.board,"layer":outline,"closed":true,"expected_revision":revision,
            "points":[p(-2_000_000,-2_000_000),p(31_000_000,-2_000_000),p(31_000_000,13_000_000),p(-2_000_000,13_000_000)]}),
        );
        assert_eq!(h.state().message, None);
        let revision = h.state().session.revision();
        h.state_mut().run(
            pcbcraft_engine::ADD_TRACKS,
            &json!({"board":board.board,"layer":top,"width_nm":500_000,"expected_revision":revision,
            "points":[p(17_780_000,7_620_000),p(27_780_000,7_620_000)]}),
        );
        assert_eq!(h.state().message, None);
        let rail = tracks(&h)[0].clone();
        let revision = h.state().session.revision();
        h.state_mut().run(
            pcbcraft_engine::board::arc::SET_ARCS,
            &json!({"board":board.board,"expected_revision":revision,"arcs":[
                {"id":"00000000-0000-0000-0000-000000000001","layer":top,"width_nm":300_000,
                 "center":p(6_350_000,5_080_000),"start":p(6_350_000,2_540_000),"end":p(6_350_000,7_620_000),"direction":"clockwise"},
                {"id":"00000000-0000-0000-0000-000000000002","layer":top,"width_nm":200_000,
                 "center":p(24_280_000,6_320_000),"start":p(23_880_000,6_320_000),"end":p(24_680_000,6_320_000),"direction":"counterclockwise"}
            ]}),
        );
        assert_eq!(h.state().message, None);
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let arcs = h.state().session.project().unwrap().board_view(board).unwrap().arc_tracks().to_vec();
        let revision = h.state().session.revision();
        h.run();
        click(&mut h, "Fit board");
        assert_eq!(h.state().views.active.board.tracks.policy().0, Mode::Walkaround);
        click(&mut h, "Route tracks on the active copper layer");
        assert!(h.state().views.active.board.tracks.tool, "Track should arm on an arc board");
        let (start, end) = if mode == Mode::Shove {
            right_click_route(&mut h, p(19_812_000, 9_652_000));
            click(&mut h, "Shove tracks");
            (p(19_812_000, 9_652_000), p(25_654_000, 8_128_000))
        } else {
            (p(2_540_000, 5_080_000), p(12_700_000, 5_080_000))
        };
        for point in [start, end] {
            let pos = at(&h, point);
            assert!(h.get_by_label("PCB canvas").rect().contains(pos), "{mode:?}: {point:?} projects off the canvas at {pos:?}");
            assert!(!h.state().views.active.canvas_cards.iter().any(|card| card.contains(pos)), "{mode:?}: {point:?} is under a card");
        }
        click_route(&mut h, start);
        assert_eq!(h.state().views.active.board.tracks.fixed_route_points(), Some([start].as_slice()), "{mode:?}: route did not start");
        h.hover_at(at(&h, end));
        h.run_steps(200);
        assert_eq!(h.state().message, None, "{mode:?}");
        let state = &h.state().views.active.board.tracks;
        let preview = state.preview_route_points().unwrap_or_else(|| panic!("{mode:?}: no preview, preparation {:?}", state.preparation_status()));
        assert!(preview.len() > 2, "{mode:?} preview: {preview:?}");
        assert_eq!(preview.first(), Some(&start));
        assert_eq!(preview.last(), Some(&end));
        assert_eq!(h.state().session.revision(), revision);
        click_route(&mut h, end);
        h.key_press(Key::Enter);
        h.run_steps(200);
        assert_eq!(h.state().message, None, "{mode:?}");
        assert_eq!(h.state().session.revision(), revision + 1);
        let laid = tracks(&h);
        for leg in preview.windows(2) {
            assert!(laid.iter().any(|t| [t.start, t.end] == leg || [t.end, t.start] == leg), "missing preview leg {leg:?}");
        }
        assert_eq!(laid.contains(&rail), mode == Mode::Walkaround);
        assert_eq!(h.state().session.project().unwrap().board_view(board).unwrap().arc_tracks(), arcs);
        h.state_mut().run("edit.undo", &json!({}));
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// A board with probeable pads, an outline and one unsupported via teardrop.
fn teardrop_board<'a>() -> (Harness<'a, PcbApp>, Uuid) {
    use pcbcraft_engine::{
        ADD_DRAWING, ADD_TRACKS, ADD_VIA,
        board::{setup::LayerPurpose, teardrop::EDIT_TEARDROPS},
    };

    let mut h = routable();
    let top = layer_named(&h, "Top");
    let session = &mut h.state_mut().session;
    let target = session.project().unwrap().board_target().unwrap();
    let outline =
        session.project().unwrap().board_view(target).unwrap().layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let at = Point { x_nm: 0, y_nm: 20_000_000 };
    let end = Point { x_nm: 600_000, y_nm: 20_000_000 };
    session.apply(ADD_VIA, &json!({"at":at,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":session.revision()})).unwrap();
    session.apply(ADD_TRACKS, &json!({"layer":top,"width_nm":100_000,"points":[at,end],"expected_revision":session.revision()})).unwrap();
    let corners = [(-5_000_000, -5_000_000), (25_000_000, -5_000_000), (25_000_000, 45_000_000), (-5_000_000, 45_000_000)]
        .map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    session
        .apply(ADD_DRAWING, &json!({"board":target.board,"layer":outline,"points":corners,"closed":true,"expected_revision":session.revision()}))
        .unwrap();
    let board = session.project().unwrap().board_view(target).unwrap();
    let (via, track) = (board.vias()[0].id, board.tracks()[0].id);
    let id = Uuid::from_u128(1);
    let report = session
        .execute(
            EDIT_TEARDROPS,
            &json!({"board":target.board,"expected_revision":session.revision(),"edits":{"add":[{
                "id":id,"via":via,"track":track,"parameters":{"length":{"percent":20},"width_pct":80}
            }],"remove":[]}}),
        )
        .unwrap();
    assert_eq!(report["teardrops"]["added"].as_array().unwrap().len(), 1, "{report}");

    (h, id)
}

/// Live inspection distinguishes a valid pad probe from the emphasis actually rendered.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn render_workspace_reports_net_emphasis_separately_from_preview_readiness() {
    use pcbcraft_engine::board::teardrop::EDIT_TEARDROPS;
    for (keep_teardrop, expected) in [(true, "unavailable"), (false, "applied")] {
        let (mut h, id) = teardrop_board();
        let ctx = h.ctx.clone();
        let session = &mut h.state_mut().session;
        let target = session.project().unwrap().board_target().unwrap();
        if !keep_teardrop {
            session
                .execute(EDIT_TEARDROPS, &json!({"board":target.board,"expected_revision":session.revision(),"edits":{"add":[],"remove":[id]}}))
                .unwrap();
        }
        let footprint = session.project().unwrap().board_view(target).unwrap().footprints().next().unwrap();
        let pad = footprint.pads.iter().find(|pad| pad.net_membership.is_some()).unwrap();
        let probe = json!({"kind":"pad","footprint":footprint.id,"pad":pad.number});
        let revision = session.revision();
        let opening = session.history_root_revision();
        h.state_mut().place_render(&ctx, pcbcraft_chrome::workspace::Placement::Here).unwrap();
        let render = h.state().views.active.id();
        let inspect = |app: &PcbApp| app.inspect_render(render, app.views.active.render.as_ref().unwrap());
        let command = |target| json!({"view":render.0,"target":target,"expected_revision":revision,"history_root_revision":opening});
        assert_eq!(inspect(h.state())["net_emphasis"], "off");
        h.state_mut().run_window_command(&ctx, "view.highlight_net", &command(probe)).unwrap();
        assert_eq!(inspect(h.state())["net_emphasis"], "pending");
        crate::render_workspace::wait_for_preview(&mut h);
        let state = inspect(h.state());
        assert_eq!(state["status"], "ready", "{state}");
        assert!(state["error"].is_null());
        assert_eq!(state["inspection"]["net"], json!(pad.net_membership));
        assert_eq!(state["net_emphasis"], expected);
        if keep_teardrop {
            h.get_by_label("3D net highlighting unavailable");
        }
        h.state_mut().run_window_command(&ctx, "view.highlight_net", &command(json!({"kind":"clear"}))).unwrap();
        assert_eq!(inspect(h.state())["net_emphasis"], "off");
    }
}

/// The canvas names the teardrop recovery command and returns after the last intent is removed.
#[test]
fn teardrop_copper_explains_how_to_resume_board_editing() {
    use pcbcraft_engine::board::teardrop::EDIT_TEARDROPS;
    let (mut h, id) = teardrop_board();
    let target = h.state().session.project().unwrap().board_target().unwrap();
    let notice = "Remove the saved teardrop intents with pcb.edit_teardrops to resume board editing.";
    h.run();
    h.get_by_label(notice);
    assert!(h.query_all_by_label("PCB canvas").next().is_none());
    // Comments need no copper, so their card still opens.
    h.state_mut().comments.open = true;
    h.run();
    h.get_by_label("Add comment…");
    h.state_mut().comments.open = false;
    h.run();
    assert!(
        h.query_all_by_label("Exact arc records are preserved. Board display, picking and edits are unavailable until circular copper is supported.")
            .next()
            .is_none()
    );

    let session = &mut h.state_mut().session;
    session.execute(EDIT_TEARDROPS, &json!({"board":target.board,"expected_revision":session.revision(),"edits":{"add":[],"remove":[id]}})).unwrap();
    h.run();
    assert!(h.query_all_by_label(notice).next().is_none());
    h.get_by_label("PCB canvas");
}

/// Browser selection remains view-local on arc-bearing boards and edits nothing.
#[test]
fn circular_copper_keeps_browser_footprint_picks_available() {
    for theme in [ThemeChoice::Dark, ThemeChoice::Light] {
        let mut h = routable();
        h.state_mut().preferences.theme = theme;
        h.state_mut().browser.open = true;
        let top = layer_named(&h, "Top");
        let revision = h.state().session.revision();
        let board = h.state().session.project().unwrap().board_target().unwrap().board;
        h.state_mut().run(pcbcraft_engine::board::arc::SET_ARCS, &json!({"board":board,"arcs":[{
            "id":"00000000-0000-0000-0000-000000000001","layer":top,"width_nm":250000,
            "center":{"x_nm":0,"y_nm":0},"start":{"x_nm":5000000,"y_nm":0},"end":{"x_nm":0,"y_nm":5000000},"direction":"clockwise"}],"expected_revision":revision}));
        assert_eq!(h.state().message, None);
        let footprints: Vec<_> =
            h.state().session.project().unwrap().boards().next().unwrap().footprints().map(|footprint| footprint.id.clone()).collect();
        let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let revision = h.state().session.revision();
        h.run();
        for (label, footprint) in ["Footprint R1  R", "Footprint R2  R"].into_iter().zip(footprints) {
            click(&mut h, label);
            assert_eq!(h.state().views.active.board.selection, BTreeSet::from([footprint]));
            assert_eq!(h.state().session.revision(), revision);
            assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
        }
    }
}

/// A Delete pressed while measurement owns the arc-bearing canvas must not delete a
/// previously selected object when the measurement ends on the first linear frame.
fn arc_board_measure_does_not_replay_delete(zone: bool) {
    let mut h = routable();
    let board_target = h.state().session.project().unwrap().board_target().unwrap();
    let top = layer_named(&h, "Top");
    let revision = h.state().session.revision();
    let project = h.state().session.project().unwrap();
    let outline = project
        .board_view(board_target)
        .unwrap()
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Outline)
        .unwrap()
        .id
        .to_string();
    let net = project.inspect_net_registry().unwrap()["nets"][0]["id"].clone();
    let mut params = json!({"board":board_target.board,"layer":if zone {&top} else {&outline},"points":[
        {"x_nm":-5_080_000,"y_nm":5_080_000},{"x_nm":5_080_000,"y_nm":5_080_000},{"x_nm":5_080_000,"y_nm":10_160_000}],"expected_revision":revision});
    if zone {
        params["net"] = net;
    } else {
        params["closed"] = json!(true);
    }
    h.state_mut().run(if zone { pcbcraft_engine::board::zones::ADD_ZONE } else { pcbcraft_engine::ADD_DRAWING }, &params);
    assert_eq!(h.state().message, None);
    h.run();
    let board = h.state().session.project().unwrap().board_view(board_target).unwrap();
    let mut items = pcbcraft_engine::board::clipboard::BoardSelection::default();
    if zone {
        items.zones.insert(board.zones()[0].id);
    } else {
        items.drawings.insert(board.drawings()[0].id);
    }
    h.state_mut().select_board_items(items);
    h.state_mut().start_measure();
    h.run();
    assert!(h.state().views.active.board.measure.tool);

    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::board::arc::SET_ARCS, &json!({"board":board_target.board,"arcs":[{
        "id":"00000000-0000-0000-0000-000000000001","layer":top,"width_nm":250000,
        "center":{"x_nm":0,"y_nm":0},"start":{"x_nm":5000000,"y_nm":0},"end":{"x_nm":0,"y_nm":5000000},"direction":"clockwise"}],"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
    h.key_press(Key::Delete);
    h.run();
    assert!(h.state().views.active.board.measure.tool);
    assert_eq!(h.state().session.revision(), revision + 1);

    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::board::arc::SET_ARCS, &json!({"board":board_target.board,"arcs":[],"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    h.key_press(Key::Escape);
    h.run();
    assert!(!h.state().views.active.board.measure.tool);
    assert_eq!(h.state().session.revision(), revision, "leaving measurement must not replay Delete");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

#[test]
fn unsupported_copper_does_not_replay_zone_delete_after_measurement() {
    arc_board_measure_does_not_replay_delete(true);
}

#[test]
fn unsupported_copper_does_not_replay_drawing_delete_after_measurement() {
    arc_board_measure_does_not_replay_delete(false);
}

pub(super) fn tracks(h: &Harness<'_, PcbApp>) -> Vec<Track> {
    h.state().session.project().unwrap().boards().next().unwrap().tracks().to_vec()
}

/// Find a preview segment of the given copper color ending at the expected screen point.
fn preview_ends_at(h: &Harness<'_, PcbApp>, color: egui::Color32, end: egui::Pos2) -> bool {
    let tint = color.lerp_to_gamma(egui::Color32::WHITE, 0.35);
    h.output().shapes.iter().any(|shape| {
        matches!(&shape.shape, egui::Shape::LineSegment { points, stroke }
        if stroke.color == tint && points[1].distance(end) < 0.001)
    })
}

/// The collision color belongs to the stationary obstacle's actual screen geometry.
fn collision_track_ends_at(h: &Harness<'_, PcbApp>, end: egui::Pos2) -> bool {
    let color = pcbcraft_chrome::canvas_scheme::active().collision;
    h.output().shapes.iter().any(|shape| {
        matches!(&shape.shape, egui::Shape::LineSegment { points, stroke }
        if stroke.color == color && points[1].distance(end) < 0.001)
    })
}

/// Highlight shows a fixed track and via as obstacles while keeping the proposed route's color.
#[test]
fn highlight_collisions_distinguishes_blocked_route_preview() {
    let mut h = routable();
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let rail_end = p(5_080_000, -2_540_000);
    add_track(&mut h, p(5_080_000, -7_620_000), rail_end);
    let via = p(6_350_000, -5_080_000);
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::ADD_VIA, &json!({"at":via,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":revision}));
    h.run();
    let head = p(1_270_000, -5_080_000);
    let bend = p(2_540_000, -5_080_000);
    let blocked = p(7_620_000, -5_080_000);
    let clear = p(3_810_000, -5_080_000);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.key_press(Key::X);
    h.run();
    right_click_route(&mut h, head);
    click(&mut h, "Highlight collisions");
    click_route(&mut h, head);
    click_route(&mut h, bend);
    h.hover_at(at(&h, blocked));
    h.run_steps(100);
    let ink = pcbcraft_chrome::canvas_scheme::active().copper_front;
    let via_collides = |h: &Harness<'_, PcbApp>| {
        let center = at(h, via);
        let collision = pcbcraft_chrome::canvas_scheme::active().collision;
        h.output()
            .shapes
            .iter()
            .any(|shape| matches!(&shape.shape, egui::Shape::Circle(circle) if circle.fill == collision && circle.center.distance(center) < 0.001))
    };
    assert!(collision_track_ends_at(&h, at(&h, rail_end)));
    assert!(via_collides(&h));
    assert!(preview_ends_at(&h, ink, at(&h, blocked)));
    assert!(!collision_track_ends_at(&h, at(&h, blocked)));
    assert!(preview_ends_at(&h, ink, at(&h, bend)));
    click_route(&mut h, blocked);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);

    h.hover_at(at(&h, bend));
    h.run_steps(100);
    assert!(!collision_track_ends_at(&h, at(&h, rail_end)));
    assert!(!via_collides(&h));
    h.hover_at(at(&h, clear));
    h.run_steps(100);
    assert!(preview_ends_at(&h, ink, at(&h, clear)));
}

/// Warm, clear pointer targets must paint in their input frame while authored copper stays fixed.
#[test]
fn warm_walkaround_preview_follows_continuous_pointer_input() {
    let mut h = routable();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.key_press(Key::X);
    h.run();
    click_route(&mut h, Point { x_nm: 0, y_nm: -5_080_000 });
    h.hover_at(at(&h, Point { x_nm: 1_270_000, y_nm: -5_080_000 }));
    h.run_steps(30);
    for x_nm in [2_540_000, 3_810_000, 5_080_000, 6_350_000, 7_620_000] {
        let end = at(&h, Point { x_nm, y_nm: -5_080_000 });
        h.hover_at(end);
        h.step();
        assert!(preview_ends_at(&h, pcbcraft_chrome::canvas_scheme::active().copper_front, end), "warm preview trails pointer at x={x_nm}");
    }
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Pointer changes invalidate prepared candidates, but the draft keeps its copper color both
/// during background preparation and after completion, on either copper side and in both themes.
#[test]
fn route_preview_color_does_not_flash_while_preparation_catches_up() {
    for theme in [ThemeChoice::Dark, ThemeChoice::Light] {
        for layer in ["Top", "Bottom"] {
            let mut h = routable();
            h.state_mut().preferences.theme = theme;
            h.run();
            click(&mut h, &format!("Activate layer {layer}"));
            let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
            h.key_press(Key::X);
            h.run();
            click_route(&mut h, Point { x_nm: 2_540_000, y_nm: 2_540_000 });
            for x_nm in [3_810_000, 5_080_000, 6_350_000] {
                let end = at(&h, Point { x_nm, y_nm: 2_540_000 });
                let color = if layer == "Top" {
                    pcbcraft_chrome::canvas_scheme::active().copper_front
                } else {
                    pcbcraft_chrome::canvas_scheme::active().copper_back
                };
                h.hover_at(end);
                h.step();
                assert_ne!(h.state().views.active.board.tracks.preparation_status().as_deref(), Some("Route prepared"));
                // A new pointer keeps the previous legal path while its target is solved.
                // The first request has no certified leg to paint yet.
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
                while h.state().views.active.board.tracks.preparation_status().as_deref() != Some("Route prepared") {
                    assert!(std::time::Instant::now() < deadline, "route preparation did not settle");
                    h.step();
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                assert!(preview_ends_at(&h, color, end), "ready {theme:?} {layer}");
            }
            h.key_press(Key::Escape);
            h.run();
            assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        }
    }
}

/// Whether the real canvas drew the specified track stroke in its effective color.
fn track_has_color(h: &Harness<'_, PcbApp>, [a, b]: [Point; 2], color: egui::Color32) -> bool {
    let [a, b] = [at(h, a), at(h, b)];
    h.output().shapes.iter().any(|shape| {
        matches!(&shape.shape, egui::Shape::LineSegment { points, stroke }
        if stroke.color == color && points[0].distance(a) < 0.001 && points[1].distance(b) < 0.001)
    })
}

fn airwires(h: &Harness<'_, PcbApp>) -> Vec<Airwire> {
    h.state().session.project().unwrap().boards().next().unwrap().ratsnest().unwrap().lines
}

pub(super) fn at(h: &Harness<'_, PcbApp>, point: Point) -> egui::Pos2 {
    h.state().views.active.camera.screen(point, h.get_by_label("PCB canvas").rect())
}

/// Click, then let the double-click window lapse so the next click is a separate vertex.
fn click_route(h: &mut Harness<'_, PcbApp>, point: Point) {
    let pos = at(h, point);
    click_canvas_at(h, pos);
    h.run_steps(20);
}

/// Send an exact route click and leave asynchronous settling to the caller.
fn click_route_with_modifiers(h: &mut Harness<'_, PcbApp>, point: Point, modifiers: Modifiers) {
    let pos = at(h, point);
    h.hover_at(pos);
    h.step();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers });
        h.step();
    }
}

/// Open the route menu using a complete right-click at the requested board point.
fn right_click_route(h: &mut Harness<'_, PcbApp>, point: Point) {
    let pos = at(h, point);
    h.hover_at(pos);
    h.run();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        h.run();
    }
}

/// Route around the pads: up from the first pad, across, and down into the second.
fn route_airwire(h: &mut Harness<'_, PcbApp>, line: &Airwire) {
    let (a, b) = (line.from.position, line.to.position);
    click_route(h, a);
    click_route(h, Point { x_nm: a.x_nm, y_nm: -2_540_000 });
    click_route(h, Point { x_nm: b.x_nm, y_nm: -2_540_000 });
    click_route(h, b);
}

/// X arms the route tool on Top copper. Clicking a pad starts a route, clicks add 45° legs, and
/// clicking the other pad finishes it as one undoable command that clears the airwire.
#[test]
fn x_routes_between_pads_in_one_undoable_command() {
    let mut h = routable();
    let line = airwires(&h)[0].clone();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    h.key_press(Key::X);
    h.run();
    assert!(h.state().views.active.board.tracks.tool);
    route_airwire(&mut h, &line);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1, "the whole route is one edit");
    let routed = tracks(&h);
    assert!(routed.len() >= 3, "{routed:?}");
    let top = h.state().views.active.board.active_layer.clone().unwrap();
    assert!(routed.iter().all(|track| track.layer.to_string() == top && track.width_nm == 250_000));
    let ends: Vec<_> = routed.iter().flat_map(|track| [track.start, track.end]).collect();
    assert!(ends.contains(&line.from.position) && ends.contains(&line.to.position), "the route snaps to both pad centers");
    assert!(airwires(&h).is_empty(), "the routed connection needs no airwire");
    assert!(h.state().views.active.board.tracks.tool, "the tool stays armed for the next route");
    h.key_press(Key::Escape);
    h.run();
    assert!(!h.state().views.active.board.tracks.tool);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(airwires(&h).len(), 1);
}

/// X over a pad starts the route on it without a click, once for a held key, and a click made there
/// out of habit adds nothing. Over an empty spot it only arms the tool.
#[test]
fn x_over_a_pad_starts_the_route_there() {
    let mut h = routable();
    let line = airwires(&h)[0].clone();
    let (from, to) = (line.from.position, line.to.position);
    let revision = h.state().session.revision();
    let hover = |h: &mut Harness<'_, PcbApp>, point: Point| {
        let pos = at(h, point);
        h.hover_at(pos);
        h.run();
    };
    let fixed = |h: &Harness<'_, PcbApp>| h.state().views.active.board.tracks.fixed_route_points().map(<[Point]>::to_vec);
    hover(&mut h, from);
    h.key_down(Key::X);
    h.run();
    assert_eq!(fixed(&h), Some(vec![from]), "{:?}", h.state().message);
    // A repeat of the held key over another pad leaves the route alone.
    hover(&mut h, to);
    h.key_down(Key::X);
    h.run();
    h.key_up(Key::X);
    h.run();
    assert_eq!(fixed(&h), Some(vec![from]));
    click_route(&mut h, from);
    assert_eq!(fixed(&h), Some(vec![from]), "a click on the start adds nothing");
    for _ in 0..2 {
        h.key_press(Key::Escape);
        h.run();
    }
    assert_eq!((h.state().session.revision(), h.state().views.active.board.tracks.tool), (revision, false));

    hover(&mut h, Point { x_nm: from.x_nm, y_nm: from.y_nm - 5_080_000 });
    h.key_press(Key::X);
    h.run();
    assert!(h.state().views.active.board.tracks.tool && !h.state().views.active.board.tracks.routing(), "nothing to start on");
}

/// Author classes through the shared command path until #303 provides editor controls.
fn classify_route(h: &mut Harness<'_, PcbApp>, name: &str, rules: Value) -> Uuid {
    let previous: BTreeSet<_> = h.state().session.project().unwrap().net_classes().definitions.iter().map(|class| class.id).collect();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::net_classes::CREATE, &json!({"name":name,"rules":rules,"expected_revision":revision}));
    let class = h.state().session.project().unwrap().net_classes().definitions.iter().find(|class| !previous.contains(&class.id)).unwrap().id;
    let report = h.state().session.project().unwrap().inspect_net_registry().unwrap();
    let anchor = report["nets"][0]["anchor"].clone();
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::nets::SET_CLASSES,
        &json!({"target":{"kind":"derived","anchor":anchor},"classes":[class],"expected_revision":revision}),
    );
    h.run();
    assert_eq!(h.state().message, None);
    class
}

/// The actual X/click path adopts class dimensions once, paints their clearance, commits the
/// same engine-validated width and restores the classified project through ordinary Undo.
#[test]
fn classified_route_uses_defaults_halo_and_shared_undo() {
    for (theme, size) in [(ThemeChoice::Dark, egui::vec2(1400., 900.)), (ThemeChoice::Light, egui::vec2(960., 640.))] {
        let mut h = routable_with("resistor-0805");
        let id = h.state().views.active.id();
        h.state_mut().set_view_grid(id, 50 * pcbcraft_chrome::grid::NM_PER_MIL);
        h.set_size(size);
        h.state_mut().preferences.theme = theme;
        h.run();
        h.query_all_by_label("Fit board").next().unwrap().click();
        h.run();
        classify_route(&mut h, "Power", json!({"clearance_nm":700000,"min_track_width_nm":400000,"preferred_track_width_nm":500000}));
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let revision = h.state().session.revision();
        let line = airwires(&h)[0].clone();
        h.key_press(Key::X);
        h.run();
        click_route(&mut h, line.from.position);
        assert_eq!(h.state().views.active.board.tracks.width_nm, 500000);
        assert_eq!(h.state().message, None);
        let vertex =
            h.state().views.active.camera.snap(at(&h, Point { x_nm: line.from.position.x_nm, y_nm: -2540000 }), h.get_by_label("PCB canvas").rect());
        let end = at(&h, vertex);
        h.hover_at(end);
        h.run_steps(20);
        let radius = at(&h, Point { x_nm: 950000, y_nm: 0 }).distance(at(&h, Point { x_nm: 0, y_nm: 0 }));
        let ink = pcbcraft_chrome::canvas_scheme::active().text.gamma_multiply(0.19);
        assert!(
            h.output().shapes.iter().any(|shape| matches!(&shape.shape,egui::Shape::Path(path)
            if path.fill==ink && path.points.iter().any(|point|(point.distance(end)-radius).abs()<0.01))),
            "{theme:?}: {:?}",
            h.state().views.active.board.tracks.preparation_status()
        );
        click_route(&mut h, vertex);
        click_route(&mut h, Point { x_nm: line.to.position.x_nm, y_nm: -2540000 });
        click_route(&mut h, line.to.position);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while h.state().session.revision() == revision {
            assert!(std::time::Instant::now() < deadline, "class route did not publish: {:?}", h.state().message);
            h.step();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(h.state().message, None);
        assert_eq!(h.state().session.revision(), revision + 1);
        assert!(tracks(&h).iter().all(|track| track.width_nm == 500000));
        assert!(airwires(&h).is_empty());
        h.key_press(Key::Escape);
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// A rule edit revokes an active draft; conflicting defaults refuse pickup visibly instead of
/// routing with a stale board preference or submitting a hidden partial edit.
#[test]
fn class_edits_revoke_drafts_and_unresolved_widths_report_errors() {
    let mut h = routable();
    let class = classify_route(&mut h, "Power", json!({"min_track_width_nm":400000,"preferred_track_width_nm":500000}));
    let line = airwires(&h)[0].clone();
    h.key_press(Key::X);
    h.run();
    click_route(&mut h, line.from.position);
    assert!(h.state().views.active.board.tracks.routing());
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::net_classes::UPDATE,
        &json!({"class":class,"name":"Power","rules":{"min_track_width_nm":500000,"preferred_track_width_nm":600000},"expected_revision":revision}),
    );
    h.run();
    assert!(!h.state().views.active.board.tracks.routing());
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click_route(&mut h, line.from.position);
    assert_eq!(h.state().views.active.board.tracks.width_nm, 600000);
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::net_classes::CREATE,
        &json!({"name":"Alternative","rules":{"preferred_track_width_nm":700000},"expected_revision":revision}),
    );
    let alternative = h.state().session.project().unwrap().net_classes().definitions.iter().find(|definition| definition.id != class).unwrap().id;
    let anchor = h.state().session.project().unwrap().inspect_net_registry().unwrap()["nets"][0]["anchor"].clone();
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::nets::SET_CLASSES,
        &json!({"target":{"kind":"derived","anchor":anchor},"classes":[class,alternative],"expected_revision":revision}),
    );
    h.run();
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    h.key_press(Key::X);
    h.run();
    click_route(&mut h, line.from.position);
    assert!(!h.state().views.active.board.tracks.routing());
    assert!(h.state().message.as_ref().is_some_and(|message| message.contains("unresolved")));
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), revision);
    assert!(tracks(&h).is_empty());
    let anchor = h.state().session.project().unwrap().inspect_net_registry().unwrap()["nets"][0]["anchor"].clone();
    h.state_mut()
        .run(pcbcraft_engine::nets::SET_CLASSES, &json!({"target":{"kind":"derived","anchor":anchor},"classes":[],"expected_revision":revision}));
    h.run();
    click_route(&mut h, line.from.position);
    assert_eq!(h.state().message, None);
    assert!(h.state().views.active.board.tracks.routing());
    assert_eq!(h.state().views.active.board.tracks.width_nm, 250000);
}

/// Pads keep their exact copper contacts when the board uses a coarser or uneven grid. A route
/// started and finished on the two pads connects the same terminals regardless of snap spacing.
#[test]
fn pads_stay_reachable_on_coarse_and_uneven_board_grids() {
    const MIL: i64 = pcbcraft_chrome::grid::NM_PER_MIL;
    for spacing in [100 * MIL, 30 * MIL, 330_000] {
        let mut h = routable();
        let line = airwires(&h)[0].clone();
        let view = h.state().views.active.id();
        h.state_mut().set_view_grid(view, spacing);
        h.run();
        h.key_press(Key::X);
        h.run();
        route_airwire(&mut h, &line);
        assert_eq!(h.state().message, None, "{spacing}");
        assert!(airwires(&h).is_empty(), "{spacing}: the pads still connect");
        let ends: Vec<_> = tracks(&h).iter().flat_map(|track| [track.start, track.end]).collect();
        assert!(ends.contains(&line.from.position) && ends.contains(&line.to.position), "{spacing}: both pad centers are route endpoints");
    }
}

/// The crosshair follows the mouse while the preview and click target snap only within reach.
/// The preview's clearance extends past the track by the design-rule distance.
#[test]
fn routing_crosshair_follows_the_mouse_between_grid_points() {
    use pcbcraft_chrome::theme::{WIRE_CURSOR_GAP, WIRE_CURSOR_SNAP_RADIUS};

    let mut h = routable();
    let id = h.state().views.active.id();
    h.state_mut().set_view_grid(id, 50 * pcbcraft_chrome::grid::NM_PER_MIL);
    h.key_press(Key::X);
    h.run();
    let grid = Point { x_nm: 5_080_000, y_nm: 2_540_000 };
    let grid_screen = at(&h, grid);
    let ink = pcbcraft_chrome::canvas_scheme::active().cursor;
    for started in [false, true] {
        if started {
            click_route(&mut h, Point { x_nm: 2_540_000, y_nm: grid.y_nm });
        }
        for distance in [2.0, 6.0] {
            let pointer = grid_screen + egui::vec2(distance, 0.0);
            let right_arm = pointer + egui::vec2(WIRE_CURSOR_GAP, 0.0);
            h.hover_at(pointer);
            h.run();
            assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::None);
            let shapes = &h.output().shapes;
            assert!(shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::LineSegment { points, stroke }
                if stroke.color == ink && points[0].distance(right_arm) < 0.001)));
            assert!(shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Circle(circle)
                if circle.radius == WIRE_CURSOR_SNAP_RADIUS && circle.center.distance(grid_screen) < 0.001)));
            assert_eq!(started, preview_ends_at(&h, pcbcraft_chrome::canvas_scheme::active().copper_front, grid_screen));
        }
    }
    let step = h.state().views.active.camera.snap_step();
    let off_grid = grid_screen + egui::vec2(step * 0.4, step * 0.4);
    assert!(off_grid.distance(grid_screen) > 8.0);
    h.hover_at(off_grid);
    h.run();
    let front = pcbcraft_chrome::canvas_scheme::active().copper_front;
    assert!(preview_ends_at(&h, front, off_grid));
    let halo_color = pcbcraft_chrome::canvas_scheme::active().text.gamma_multiply(0.19);
    let thickness = h.state().views.active.board.tracks.width_nm / 2 + pcbcraft_engine::board::drc::DEFAULT_CLEARANCE_NM;
    let radius = at(&h, Point { x_nm: thickness, y_nm: 0 }).distance(at(&h, Point { x_nm: 0, y_nm: 0 }));
    h.hover_at(grid_screen);
    h.run();
    assert!(h.output().shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Path(path)
        if path.fill == halo_color && path.points.iter().any(|point| point.distance(grid_screen + egui::vec2(radius, 0.0)) < 0.001))));
    h.get_by_label("Route tracks on the active copper layer").hover();
    h.run();
    assert_ne!(h.output().platform_output.cursor_icon, egui::CursorIcon::None);
    assert!(tracks(&h).is_empty());
}

/// Near the horizontal line through the pad it can end on, a route's free point moves onto that line,
/// so the last run enters the pad straight. Ctrl, Snap to grid off and points away from the line leave it alone.
#[test]
fn a_track_lines_up_with_its_end_pad() {
    let mut h = routable();
    let line = airwires(&h)[0].clone();
    let (start, end) = (line.from.position, line.to.position);
    h.key_press(Key::X);
    h.run();
    click_route(&mut h, start);
    let copper = pcbcraft_chrome::canvas_scheme::active().copper_front;
    let middle = at(&h, Point { x_nm: (start.x_nm + end.x_nm) / 2, y_nm: end.y_nm });
    let hover = |h: &mut Harness<'_, PcbApp>, dy: f32| {
        h.hover_at(middle + egui::vec2(0., dy));
        h.run();
        h.state().views.active.board.tracks.lined_up_for_test()
    };
    let (target, lined_up) = hover(&mut h, 5.);
    assert_eq!((target.map(|at| at.y_nm), lined_up), (Some(end.y_nm), Some(end)));
    let (target, lined_up) = hover(&mut h, 60.);
    assert!(target.is_some_and(|at| at.y_nm != end.y_nm) && lined_up.is_none());
    h.event(egui::Event::ModifiersChanged(Modifiers::CTRL));
    let (target, lined_up) = hover(&mut h, 5.);
    assert!(target.is_some_and(|at| at.y_nm != end.y_nm) && lined_up.is_none());
    assert!(preview_ends_at(&h, copper, middle + egui::vec2(0., 5.)));
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    assert_eq!(hover(&mut h, 4.).1, Some(end));
    h.state_mut().views.active.camera.set_snap_enabled(false);
    let (target, lined_up) = hover(&mut h, 5.);
    assert!(target.is_some_and(|at| at.y_nm != end.y_nm) && lined_up.is_none(), "with Snap to grid off a free point is exact");
}

/// Near a line along a pad turned by 45 degrees, a route's free point moves exactly onto it: along the
/// start pad while only the start is placed, along the end pad, and to the crossing of a line of each.
/// Held Ctrl leaves the point alone.
#[test]
fn a_track_lines_up_along_turned_pads() {
    let mut h = routable();
    let footprints: Vec<_> = {
        let board = h.state().session.project().unwrap().boards().next().unwrap();
        board.footprints().map(|footprint| (footprint.id, footprint.position)).collect()
    };
    // The second part sits 3 mm higher, so the start's diagonal crosses the end pad's level line in the open.
    for (rise, (id, at)) in [0, 3_000_000].into_iter().zip(&footprints) {
        let revision = h.state().session.revision();
        let params = json!({"footprint":id,"x_nm":at.x_nm,"y_nm":at.y_nm - rise,"rotation":45,"side":"front","expected_revision":revision});
        h.state_mut().run(pcbcraft_engine::SET_FOOTPRINT_TRANSFORM, &params);
        assert_eq!(h.state().message, None);
    }
    h.run();
    let line = airwires(&h)[0].clone();
    let (start, end) =
        if line.from.position.x_nm < line.to.position.x_nm { (line.from.position, line.to.position) } else { (line.to.position, line.from.position) };
    h.key_press(Key::X);
    h.run();
    click_route(&mut h, start);
    let hover = |h: &mut Harness<'_, PcbApp>, point: Point| {
        let pos = at(h, point) + egui::vec2(4., 0.);
        h.hover_at(pos);
        h.run();
        h.state().views.active.board.tracks.lined_up_for_test()
    };
    let diagonal = |from: Point, to: Point| (to.x_nm - from.x_nm).abs() == (to.y_nm - from.y_nm).abs();
    let along_start = Point { x_nm: start.x_nm + 2_000_000, y_nm: start.y_nm - 2_000_000 };
    let (target, lined_up) = hover(&mut h, along_start);
    assert!(target.is_some_and(|at| at != start && diagonal(start, at)), "{target:?} from {start:?}");
    assert_eq!(lined_up, Some(start));
    let along_end = Point { x_nm: end.x_nm - 1_500_000, y_nm: end.y_nm + 1_500_000 };
    let (target, lined_up) = hover(&mut h, along_end);
    assert!(target.is_some_and(|at| diagonal(end, at)), "{target:?} to {end:?}");
    assert_eq!(lined_up, Some(end));
    let crossing = Point { x_nm: start.x_nm + (end.y_nm - start.y_nm).abs(), y_nm: end.y_nm };
    assert_eq!(hover(&mut h, crossing).0, Some(crossing));
    h.event(egui::Event::ModifiersChanged(Modifiers::CTRL));
    let (target, lined_up) = hover(&mut h, along_start);
    assert!(target.is_some_and(|at| !diagonal(start, at)) && lined_up.is_none());
}

/// Held Ctrl updates the preview without pointer movement, places free vertices and vias off-grid,
/// and still attaches exactly to a nearby pad. Releasing Ctrl restores the current view grid.
#[test]
fn ctrl_bypasses_the_routing_grid_but_keeps_copper_contacts() {
    let mut h = routable();
    let before = h.state().session.snapshot().unwrap();
    let pad = airwires(&h)[0].from.position;
    let rect = h.get_by_label("PCB canvas").rect();
    let grid = Point { x_nm: 3_810_000, y_nm: 2_540_000 };
    let grid_screen = at(&h, grid);
    let corner_screen = grid_screen + egui::vec2(4.0, 3.0);
    let via_screen = at(&h, Point { x_nm: 5_080_000, y_nm: 3_810_000 }) + egui::vec2(5.0, 4.0);
    let camera = &h.state().views.active.camera;
    let corner = camera.unsnapped(corner_screen, rect);
    let via = camera.unsnapped(via_screen, rect);
    let spacing = camera.snap_nm();
    assert_eq!(camera.snap(corner_screen, rect), grid);
    assert_ne!(corner.x_nm % spacing, 0);
    assert_ne!(via.x_nm % spacing, 0);

    let click_ctrl = |h: &mut Harness<'_, PcbApp>, pos| {
        h.hover_at(pos);
        h.run();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::CTRL });
            h.run();
        }
        h.run_steps(20);
    };
    let copper = pcbcraft_chrome::canvas_scheme::active().copper_front;

    h.key_press(Key::X);
    h.run();
    h.event(egui::Event::ModifiersChanged(Modifiers::CTRL));
    let pad_screen = at(&h, pad);
    let near_pad = pad_screen + egui::vec2(3.0, 2.0);
    h.hover_at(near_pad);
    h.run();
    assert!(h.output().shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Circle(circle)
        if circle.radius == pcbcraft_chrome::theme::WIRE_CURSOR_TARGET_RADIUS && circle.center.distance(pad_screen) < 0.001)));
    click_ctrl(&mut h, near_pad);
    h.hover_at(corner_screen);
    h.run();
    assert!(preview_ends_at(&h, copper, corner_screen));
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    h.run();
    assert!(preview_ends_at(&h, copper, grid_screen));
    h.event(egui::Event::ModifiersChanged(Modifiers::CTRL));
    h.run();
    assert!(preview_ends_at(&h, copper, corner_screen));
    click_ctrl(&mut h, corner_screen);
    h.hover_at(via_screen);
    h.run();
    h.key_press_modifiers(Modifiers::CTRL, Key::PageDown);
    h.run();
    let bottom = layer_named(&h, "Bottom");
    assert_eq!(h.state().views.active.board.active_layer.as_deref(), Some(bottom.as_str()));
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    h.key_press_modifiers(Modifiers::CTRL, Key::Enter);
    h.run();

    assert_eq!(h.state().message, None);
    let ends: Vec<_> = tracks(&h).iter().flat_map(|track| [track.start, track.end]).collect();
    assert!(ends.contains(&pad) && ends.contains(&corner) && ends.contains(&via), "the route uses the exact pad and previewed free points");
    assert_eq!(vias(&h).iter().map(|via| via.at).collect::<Vec<_>>(), [via]);
    assert_eq!(h.state().views.active.camera.snap_nm(), spacing);
}

/// With the view's snapping off, plain clicks place free route vertices and a via at the pointer,
/// held Ctrl changes nothing, and the route still attaches exactly to a nearby pad.
#[test]
fn snap_off_routes_free_vertices_and_vias_at_the_pointer() {
    let mut h = routable();
    let id = h.state().views.active.id();
    h.state_mut().set_view_snap(id, false);
    h.run();
    let pad = airwires(&h)[0].from.position;
    let rect = h.get_by_label("PCB canvas").rect();
    let corner_screen = at(&h, Point { x_nm: 3_810_000, y_nm: 2_540_000 }) + egui::vec2(4.0, 3.0);
    let via_screen = at(&h, Point { x_nm: 5_080_000, y_nm: 3_810_000 }) + egui::vec2(5.0, 4.0);
    let camera = &h.state().views.active.camera;
    let (corner, via, spacing) = (camera.unsnapped(corner_screen, rect), camera.unsnapped(via_screen, rect), camera.snap_nm());
    assert_eq!(camera.snap(corner_screen, rect), corner);
    assert_ne!(corner.x_nm % spacing, 0);
    assert_ne!(via.x_nm % spacing, 0);
    let copper = pcbcraft_chrome::canvas_scheme::active().copper_front;

    h.key_press(Key::X);
    h.run();
    let near_pad = at(&h, pad) + egui::vec2(3.0, 2.0);
    click_canvas_at(&mut h, near_pad);
    h.run_steps(20);
    for modifiers in [Modifiers::NONE, Modifiers::CTRL, Modifiers::NONE] {
        h.event(egui::Event::ModifiersChanged(modifiers));
        h.hover_at(corner_screen);
        h.run();
        assert!(preview_ends_at(&h, copper, corner_screen), "{modifiers:?}");
    }
    click_canvas_at(&mut h, corner_screen);
    h.run_steps(20);
    h.hover_at(via_screen);
    h.run();
    h.key_press_modifiers(Modifiers::CTRL, Key::PageDown);
    h.run();
    h.key_press_modifiers(Modifiers::CTRL, Key::Enter);
    h.run();

    assert_eq!(h.state().message, None);
    let ends: Vec<_> = tracks(&h).iter().flat_map(|track| [track.start, track.end]).collect();
    assert!(ends.contains(&pad) && ends.contains(&corner) && ends.contains(&via), "{ends:?}");
    assert_eq!(vias(&h).iter().map(|via| via.at).collect::<Vec<_>>(), [via]);
    assert_eq!(h.state().views.active.camera.snap_nm(), spacing);
}

/// Escape and the menu's Cancel drop an unfinished route without editing; Enter finishes an open-ended
/// route; Backspace removes the last vertex. The width field sets the next route's width.
#[test]
fn unfinished_routes_cancel_and_finish_from_the_keyboard() {
    let mut h = routable();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click(&mut h, "Layout");
    click(&mut h, "Route tracks on the active copper layer");
    let start = Point { x_nm: 2_540_000, y_nm: 2_540_000 };
    click_route(&mut h, start);
    click_route(&mut h, Point { x_nm: 7_620_000, y_nm: 2_540_000 });
    h.key_press(Key::Escape);
    h.run();
    assert!(h.state().views.active.board.tracks.tool, "Escape drops the route but keeps the tool");
    click_route(&mut h, start);
    right_click_route(&mut h, start);
    click(&mut h, "Cancel");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before, "cancelled routes edit nothing");

    h.state_mut().views.active.board.tracks.width_nm = 500_000;
    click(&mut h, "Layout");
    click(&mut h, "Route tracks on the active copper layer");
    for x in [2_540_000, 5_080_000, 7_620_000] {
        click_route(&mut h, Point { x_nm: x, y_nm: 2_540_000 });
    }
    h.key_press(Key::Backspace);
    h.run();
    h.key_press(Key::Enter);
    h.run();
    let routed = tracks(&h);
    assert_eq!(routed.len(), 1, "Backspace removed the last vertex: {routed:?}");
    assert_eq!(routed[0].width_nm, 500_000);
}

/// Ctrl+/ switches the sections that follow between 45° and 90° corners, within one route too, and
/// `/` then swaps the horizontal and the vertical leg. The routing menu and Router Settings show and
/// change the same choice.
#[test]
fn right_angle_corners_are_a_choice_while_routing() {
    use pcbcraft_engine::board::route::Posture;
    let mut h = routable();
    click(&mut h, "Layout");
    click(&mut h, "Route tracks on the active copper layer");
    let start = Point { x_nm: 2_540_000, y_nm: 2_540_000 };
    let at = |x: i64, y: i64| Point { x_nm: start.x_nm + x * 1_270_000, y_nm: start.y_nm + y * 1_270_000 };
    click_route(&mut h, start);
    h.key_press_modifiers(egui::Modifiers::COMMAND, Key::Slash);
    h.run();
    assert_eq!(h.state().views.active.board.tracks.corners, Posture::Orthogonal);
    click_route(&mut h, at(4, 2));
    h.key_press(Key::Slash);
    h.run();
    click_route(&mut h, at(6, 4));
    right_click_route(&mut h, at(6, 4));
    click(&mut h, "90° corners");
    assert_eq!(h.state().views.active.board.tracks.corners, Posture::Diagonal);
    click_route(&mut h, at(9, 3));
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state().message, None);
    let routed = tracks(&h);
    let has = |a: Point, b: Point| routed.iter().any(|track| [(track.start, track.end), (track.end, track.start)].contains(&(a, b)));
    assert!(has(start, at(4, 0)) && has(at(4, 0), at(4, 2)) && has(at(4, 2), at(4, 4)), "horizontal first, then vertical first: {routed:?}");
    assert!(has(at(4, 4), at(6, 4)), "{routed:?}");
    assert!(routed.iter().any(|track| (track.start.x_nm - track.end.x_nm).abs() == (track.start.y_nm - track.end.y_nm).abs()), "{routed:?}");
}

/// The corner radius of the route tool follows the key, the wheel with Alt held and the ribbon
/// field while routing. The committed track has the arcs, in one undo step, and the pair tool
/// keeps its own radius.
#[test]
fn a_track_rounds_its_corners_while_routing() {
    let mut h = routable();
    click(&mut h, "Layout");
    click(&mut h, "Route tracks on the active copper layer");
    let start = Point { x_nm: 2_540_000, y_nm: 2_540_000 };
    let at = |x: i64, y: i64| Point { x_nm: start.x_nm + x * 1_270_000, y_nm: start.y_nm + y * 1_270_000 };
    let radius = |h: &Harness<'_, PcbApp>| h.state().views.active.board.tracks.corner_radius.requested();
    click_route(&mut h, start);
    click_route(&mut h, at(4, 0));
    assert_eq!(radius(&h), None);
    h.key_press(Key::Period);
    h.run();
    let first = radius(&h).expect("a step up from sharp corners rounds them");
    let zoom = h.state().views.active.camera.zoom();
    // A click in a test takes the pointer away again; the wheel needs it over the canvas.
    let pointer = self::at(&h, at(6, 1));
    h.hover_at(pointer);
    h.run();
    h.event(egui::Event::MouseWheel {
        source: egui::MouseWheelSource::Unknown,
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0., 1.),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::ALT,
    });
    h.run();
    assert!(radius(&h).unwrap() > first);
    assert_eq!(h.state().views.active.camera.zoom(), zoom);
    h.key_press(Key::Comma);
    h.run();
    assert_eq!(radius(&h), Some(first));
    h.state_mut().views.active.board.tracks.corner_radius.select(500_000).unwrap();
    h.run();
    assert_eq!(h.state().views.active.board.tracks.corner_radius_text, pcbcraft_chrome::units::edit_label(500_000, h.state().preferences.units));
    click_route(&mut h, at(7, 3));
    let revision = h.state().session.revision();
    h.key_press(Key::Enter);
    for _ in 0..300 {
        if h.state().session.revision() != revision {
            break;
        }
        h.step();
    }
    assert_eq!(h.state().message, None);
    let arcs = h.state().session.project().unwrap().boards().next().unwrap().arc_tracks().to_vec();
    assert_eq!(arcs.len(), 1, "the corner at the second vertex");
    assert!((arcs[0].radius_squared_nm2().unwrap() as f64).sqrt().round() == 500_000.);
    assert_eq!(h.state().views.active.board.tracks.pair.size(crate::board_tracks::pair::Size::Radius), 0);
    h.key_press_modifiers(egui::Modifiers::COMMAND, Key::Z);
    h.run();
    assert!(h.state().session.project().unwrap().boards().next().unwrap().arc_tracks().is_empty());
}

/// While a route, a copper line or a zone outline is being drawn, Backspace still removes its
/// last vertex and leaves a board selection and everything else in place.
#[test]
fn backspace_keeps_removing_the_last_vertex_while_items_are_selected() {
    for tool in ["route", "line", "zone"] {
        let mut h = routable();
        let footprint = h.state().session.project().unwrap().boards().next().unwrap().footprints().next().unwrap().id.clone();
        let count = h.state().session.project().unwrap().boards().next().unwrap().footprints().count();
        let mut points = vec![(2_540_000, 2_540_000), (5_080_000, 2_540_000), (7_620_000, 2_540_000)];
        match tool {
            "route" => {
                click(&mut h, "Layout");
                click(&mut h, "Route tracks on the active copper layer");
            }
            "line" => {
                click(&mut h, "Draw");
                click(&mut h, "Draw lines on active layer");
            }
            _ => {
                click(&mut h, "Layout");
                click(&mut h, "Draw zone outlines");
                h.get_by_role_and_label(egui::accesskit::Role::Button, "Draw").click();
                h.run();
                points = vec![(2_540_000, 2_540_000), (7_620_000, 2_540_000), (7_620_000, 7_620_000), (2_540_000, 7_620_000)];
            }
        }
        for (x_nm, y_nm) in points {
            click_route(&mut h, Point { x_nm, y_nm });
        }
        h.state_mut().views.active.board.selection.insert(footprint.clone());
        let revision = h.state().session.revision();
        h.key_press(Key::Backspace);
        h.run();
        assert_eq!(h.state().session.revision(), revision, "{tool}: Backspace edits nothing");
        assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().footprints().count(), count, "{tool}");
        h.key_press(Key::Enter);
        h.run();
        assert_eq!(h.state().message, None, "{tool}");
        if tool == "zone" {
            let project = h.state().session.project().unwrap();
            let zones = project.boards().next().unwrap().zones();
            assert_eq!(zones.len(), 1, "{tool}");
            assert_eq!(zones[0].points.len(), 3, "{tool}: Backspace removed the last vertex");
        } else {
            let routed = tracks(&h);
            assert_eq!(routed.len(), 1, "{tool}: Backspace removed the last vertex: {routed:?}");
        }
        assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().footprints().count(), count, "{tool}");
    }
}

/// The routing popup keeps the draft through dismissal. Via placement uses its opening point,
/// and Finish commits through the same track transaction as Enter.
#[test]
fn route_menu_owns_input_and_places_a_via_at_its_opening_point() {
    let mut h = routable();
    let before = h.state().session.snapshot().unwrap();
    let bottom = layer_named(&h, "Bottom");
    let start = Point { x_nm: 2_540_000, y_nm: 2_540_000 };
    let via = Point { x_nm: 5_080_000, y_nm: 2_540_000 };
    let end = Point { x_nm: 7_620_000, y_nm: 2_540_000 };
    h.key_press(Key::X);
    h.run();
    click_route(&mut h, start);
    right_click_route(&mut h, via);
    // Dismiss on the open side of the canvas even as the route menu grows or flips.
    let canvas = h.get_by_label("PCB canvas").rect().shrink(12.);
    let menu = h.get_by_label("Cancel").rect();
    let close = if menu.center().x < canvas.center().x { canvas.right_center() } else { canvas.left_center() };
    assert!(!menu.expand(12.).contains(close));
    let dismissal = h.state().views.active.camera.snap(close, h.get_by_label("PCB canvas").rect());
    click_canvas_at(&mut h, close);
    assert!(h.query_by_label("Place through via").is_none());
    assert!(h.state().views.active.board.tracks.routing());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    right_click_route(&mut h, via);
    click(&mut h, "Place through via");
    assert_eq!(h.state().views.active.board.active_layer.as_deref(), Some(bottom.as_str()));
    click_route(&mut h, end);
    right_click_route(&mut h, end);
    click(&mut h, "Finish track");
    assert_eq!(h.state().message, None);
    assert_eq!(vias(&h).iter().map(|via| via.at).collect::<Vec<_>>(), [via]);
    let ends: Vec<_> = tracks(&h).iter().flat_map(|track| [track.start, track.end]).collect();
    assert!(ends.contains(&start) && ends.contains(&end));
    assert!(!ends.contains(&dismissal));
}

/// Without a tool, clicking a track selects it and Delete removes it through the shared command.
#[test]
fn clicking_a_track_selects_it_and_delete_removes_it() {
    let mut h = routable();
    let top = h.state().views.active.board.active_layer.clone().unwrap();
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_TRACKS,
        &json!({"layer":top,"width_nm":250_000,"points":[{"x_nm":0,"y_nm":2_540_000},{"x_nm":7_620_000,"y_nm":2_540_000}],"expected_revision":revision}),
    );
    h.run();
    assert_eq!(tracks(&h).len(), 1);
    let id = tracks(&h)[0].id;
    let middle = at(&h, Point { x_nm: 3_810_000, y_nm: 2_540_000 });
    click_canvas_at(&mut h, middle);
    assert_eq!(h.state().views.active.board.tracks.selected, std::collections::BTreeSet::from([id]));
    h.key_press(Key::Delete);
    h.run();
    assert!(tracks(&h).is_empty());
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(tracks(&h).len(), 1);
    let empty = at(&h, Point { x_nm: 3_810_000, y_nm: -1_270_000 });
    click_canvas_at(&mut h, middle);
    click_canvas_at(&mut h, empty);
    assert!(h.state().views.active.board.tracks.selected.is_empty(), "clicking empty space clears the track selection");
}

/// A click selects the active track, and cycling visits only visible tracks and wraps.
#[test]
fn overlap_cycle_selects_tracks_across_visible_layers() {
    let mut h = routable();
    let (top, bottom) = (layer_named(&h, "Top"), layer_named(&h, "Bottom"));
    let path = [Point { x_nm: 0, y_nm: 2_540_000 }, Point { x_nm: 7_620_000, y_nm: 2_540_000 }];
    for layer in [&top, &bottom] {
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":layer,"width_nm":250_000,"points":path,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
    }
    let copper = tracks(&h);
    let id = |layer: &str| copper.iter().find(|track| track.layer.to_string() == layer).unwrap().id;
    let (front, back) = (id(&top), id(&bottom));
    let revision = h.state().session.revision();
    h.state_mut().views.active.board.set_layer(&bottom, true, None);
    h.run();
    let middle = at(&h, Point { x_nm: 3_810_000, y_nm: 2_540_000 });
    click_canvas_at(&mut h, middle);
    assert_eq!(h.state().views.active.board.tracks.selected, BTreeSet::from([back]));
    h.hover_at(middle);
    h.run();
    for expected in [front, back] {
        h.key_press_modifiers(Modifiers::SHIFT, Key::Space);
        h.run();
        assert_eq!(h.state().views.active.board.tracks.selected, BTreeSet::from([expected]));
    }
    h.state_mut().views.active.board.set_layer(&top, false, Some(false));
    h.run();
    h.key_press_modifiers(Modifiers::SHIFT, Key::Space);
    h.run();
    assert_eq!(h.state().views.active.board.tracks.selected, BTreeSet::from([back]));
    assert_eq!(h.state().session.revision(), revision);
}

/// An explicit missing land on the active copper plane leaves a physical drill in the canvas.
#[test]
fn pad_stack_renders_drill_without_copper_on_the_active_layer() {
    use pcbcraft_engine::board::padstack::{CopperOverride, CopperSelector, LayerFeature, PadStack, SET_PAD_PROPERTIES};
    let mut h = routable_with("header-1x02-254");
    let (footprint, point, number, mut properties) = {
        let board = h.state().session.project().unwrap().boards().next().unwrap();
        let footprint = board.footprints().next().unwrap();
        let pad = &footprint.pads[0];
        (footprint.id.clone(), pad.center, pad.number.clone(), board.pad_properties(&footprint.id, &pad.number).unwrap().effective.clone())
    };
    properties.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Omitted }],
        ..PadStack::default()
    }));
    let revision = h.state().session.revision();
    h.state_mut().run(SET_PAD_PROPERTIES, &json!({"footprint":footprint,"pad":number,"properties":properties,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
    let center = at(&h, point);
    let radius = center.distance(at(&h, Point { x_nm: point.x_nm + properties.drill_nm.unwrap(), ..point })) / 2.;
    assert!(h.output().shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Circle(circle)
        if circle.center == center && (circle.radius - radius).abs() < 0.01 && circle.fill == pcbcraft_chrome::canvas_scheme::active().background)));
    assert!(!h.output().shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Path(path)
        if path.fill == pcbcraft_chrome::canvas_scheme::active().copper_front && egui::Rect::from_points(&path.points).contains(center))));
}

/// A visible via in the gap between actual copper pads can be selected and cycled with its owner footprint.
#[test]
fn overlap_cycle_selects_via_inside_footprint_envelope() {
    let mut h = routable_with("header-1x02-254");
    let (footprint_id, gap) = {
        let board = h.state().session.project().unwrap().boards().next().unwrap();
        let footprint = board.footprints().next().unwrap();
        let [a, b] = footprint.pads.as_slice() else { panic!("expected two physical pads") };
        let gap = Point { x_nm: (a.center.x_nm + b.center.x_nm) / 2, y_nm: (a.center.y_nm + b.center.y_nm) / 2 };
        assert!(footprint.pads.iter().all(|pad| !pad.contains_point(gap)));
        (footprint.id.clone(), gap)
    };
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::ADD_VIA, &json!({"at":gap,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
    let via = vias(&h)[0].id;
    let point = at(&h, gap);
    click_canvas_at(&mut h, point);
    assert_eq!(h.state().views.active.board.tracks.selected, BTreeSet::from([via]));
    assert!(h.state().views.active.board.selection.is_empty());
    h.hover_at(point);
    h.run();
    h.key_press_modifiers(Modifiers::SHIFT, Key::Space);
    h.run();
    assert!(h.state().views.active.board.tracks.selected.is_empty());
    assert_eq!(h.state().views.active.board.selection, BTreeSet::from([footprint_id]));
    h.key_press_modifiers(Modifiers::SHIFT, Key::Space);
    h.run();
    assert_eq!(h.state().views.active.board.tracks.selected, BTreeSet::from([via]));
    assert!(h.state().views.active.board.selection.is_empty());
    assert_eq!(h.state().session.revision(), revision + 1);
}

/// A Delete queued while another gesture owned input removes the selected straight track and
/// circular arc together through `pcb.delete_items` on an arc board; one undo restores both.
#[test]
fn queued_delete_on_an_arc_board_removes_tracks_and_arcs_in_one_step() {
    let mut h = routable();
    let top = layer_named(&h, "Top");
    let board = h.state().session.project().unwrap().board_target().unwrap().board;
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_TRACKS,
        &json!({"layer":top,"width_nm":250_000,"points":[{"x_nm":0,"y_nm":2_540_000},{"x_nm":7_620_000,"y_nm":2_540_000}],"expected_revision":revision}),
    );
    let id = tracks(&h)[0].id;
    let arc = Uuid::from_u128(1);
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::board::arc::SET_ARCS, &json!({"board":board,"arcs":[{
        "id":arc,"layer":top,"width_nm":250000,
        "center":{"x_nm":0,"y_nm":0},"start":{"x_nm":5000000,"y_nm":0},"end":{"x_nm":0,"y_nm":5000000},"direction":"clockwise"}],"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    let state = &mut h.state_mut().views.active.board.tracks;
    state.selected = BTreeSet::from([id, arc]);
    state.delete_requested = true; // Already queued by input dispatch, before canvas interaction.
    h.run();
    assert_eq!(h.state().message, None);
    assert!(!h.state().views.active.board.tracks.delete_requested);
    assert_eq!(h.state().session.revision(), revision + 1, "one edit removes both");
    assert!(tracks(&h).is_empty());
    assert!(h.state().session.project().unwrap().boards().next().unwrap().arc_tracks().is_empty());
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// A queued ordinary-track Delete is consumed once while existing arcs remain unchanged.
#[test]
fn pending_straight_track_delete_on_an_arc_board_is_consumed_once() {
    let mut h = routable();
    let top = layer_named(&h, "Top");
    let board = h.state().session.project().unwrap().board_target().unwrap().board;
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_TRACKS,
        &json!({"layer":top,"width_nm":250_000,"points":[{"x_nm":0,"y_nm":2_540_000},{"x_nm":7_620_000,"y_nm":2_540_000}],"expected_revision":revision}),
    );
    assert_eq!(h.state().message, None);
    let id = tracks(&h)[0].id;
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::board::arc::SET_ARCS,
        &json!({"board":board,"arcs":[{
        "id":"00000000-0000-0000-0000-000000000001","layer":top,"width_nm":250_000,"center":{"x_nm":0,"y_nm":0},
        "start":{"x_nm":5_000_000,"y_nm":0},"end":{"x_nm":0,"y_nm":5_000_000},"direction":"clockwise"}],"expected_revision":revision}),
    );
    h.run();
    h.state_mut().views.active.board.tracks.selected.insert(id);
    h.state_mut().views.active.board.tracks.delete_requested = true;
    h.run_steps(120);
    assert_eq!(h.state().message, None);
    assert!(!h.state().views.active.board.tracks.delete_requested);
    assert!(tracks(&h).is_empty());
    assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().arc_tracks().len(), 1);
    let revision = h.state().session.revision();
    h.run_steps(60);
    assert_eq!(h.state().session.revision(), revision);
}

/// The route tool is only available on visible copper: X does nothing on Board Outline, and hiding
/// the routing layer drops the tool and any unfinished route.
#[test]
fn routing_requires_a_visible_copper_layer() {
    let mut h = routable();
    click(&mut h, "Layout");
    click(&mut h, "Activate layer Board Outline");
    h.key_press(Key::X);
    h.run();
    assert!(!h.state().views.active.board.tracks.tool);
    assert!(h.get_by_label("Route tracks on the active copper layer").accesskit_node().is_disabled());
    click(&mut h, "Activate layer Top");
    h.key_press(Key::X);
    h.run();
    click_route(&mut h, Point { x_nm: 2_540_000, y_nm: 2_540_000 });
    let top = h.state().views.active.board.active_layer.clone().unwrap();
    h.state_mut().views.active.board.set_layer(&top, false, Some(false));
    h.run();
    assert!(!h.state().views.active.board.tracks.busy());
    assert!(tracks(&h).is_empty());
}

pub(super) fn vias(h: &Harness<'_, PcbApp>) -> Vec<pcbcraft_engine::board::track::Via> {
    h.state().session.project().unwrap().boards().next().unwrap().vias().to_vec()
}

/// The copper layer ID with this name.
pub(super) fn layer_named(h: &Harness<'_, PcbApp>, name: &str) -> String {
    let project = h.state().session.project().unwrap();
    let board = project.boards().next().unwrap();
    board.layers().into_iter().find(|layer| layer.name == name).unwrap().id.to_string()
}

/// Press V with the pointer over a board point, as when dropping a via mid-route.
fn via_at(h: &mut Harness<'_, PcbApp>, point: Point) {
    let pos = at(h, point);
    h.hover_at(pos);
    h.run();
    h.key_press(Key::V);
    h.run();
}

/// V drops a via at the pointer and continues on the other copper layer; the view's active
/// layer follows. A second V comes back up, and finishing on the pad commits tracks on both
/// layers with both vias in one undoable command that clears the airwire. The preview retains
/// the front layer's tint and picks up the back layer's custom color after the first via.
#[test]
fn v_places_vias_and_switches_layers_mid_route() {
    let mut h = routable();
    let (top, bottom) = (layer_named(&h, "Top"), layer_named(&h, "Bottom"));
    let view = h.state().views.active.id();
    let custom_rgb = [35, 180, 130];
    h.state_mut().set_layer_color(view, &bottom, Some(custom_rgb)).unwrap();
    let line = airwires(&h)[0].clone();
    let (a, b) = (line.from.position, line.to.position);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    h.key_press(Key::X);
    h.run();
    click_route(&mut h, a);
    let near = at(&h, Point { x_nm: a.x_nm, y_nm: -2_540_000 });
    let via = h.state().views.active.camera.snap(near, h.get_by_label("PCB canvas").rect());
    click_route(&mut h, via);
    via_at(&mut h, via);
    assert_eq!(h.state().views.active.board.active_layer.as_deref(), Some(bottom.as_str()), "the view follows the via");
    let tail = at(&h, Point { x_nm: 5_080_000, y_nm: -2_540_000 });
    h.hover_at(tail);
    h.run();
    assert!(preview_ends_at(&h, pcbcraft_chrome::canvas_scheme::active().copper_front, at(&h, via)));
    assert!(preview_ends_at(&h, egui::Color32::from_rgb(custom_rgb[0], custom_rgb[1], custom_rgb[2]), tail));
    click_route(&mut h, Point { x_nm: b.x_nm, y_nm: -2_540_000 });
    via_at(&mut h, Point { x_nm: b.x_nm, y_nm: -2_540_000 });
    assert_eq!(h.state().views.active.board.active_layer.as_deref(), Some(top.as_str()));
    assert_eq!(h.state().session.revision(), revision, "nothing is authored before the route finishes");
    click_route(&mut h, b);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(vias(&h).len(), 2);
    let routed = tracks(&h);
    assert!(routed.iter().any(|track| track.layer.to_string() == bottom), "the crossing runs on the bottom");
    assert!(routed.iter().any(|track| track.layer.to_string() == top));
    assert!(airwires(&h).is_empty(), "vias carry the connection between layers");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Backspace right after a via removes it and returns to the previous layer, before removing
/// any vertex. A click on a via selects it, and Delete removes only that via.
#[test]
fn backspace_undoes_a_via_and_vias_select_and_delete() {
    let mut h = routable();
    let (top, bottom) = (layer_named(&h, "Top"), layer_named(&h, "Bottom"));
    h.key_press(Key::X);
    h.run();
    let start = Point { x_nm: 2_540_000, y_nm: 2_540_000 };
    let corner = Point { x_nm: 5_080_000, y_nm: 2_540_000 };
    click_route(&mut h, start);
    via_at(&mut h, corner);
    assert_eq!(h.state().views.active.board.active_layer.as_deref(), Some(bottom.as_str()));
    h.key_press(Key::Backspace);
    h.run();
    assert_eq!(h.state().views.active.board.active_layer.as_deref(), Some(top.as_str()), "Backspace removed the via");
    via_at(&mut h, corner);
    click_route(&mut h, Point { x_nm: 7_620_000, y_nm: 2_540_000 });
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state().message, None);
    assert_eq!(vias(&h).len(), 1);
    assert_eq!(tracks(&h).len(), 2);
    h.key_press(Key::Escape);
    h.run();
    assert!(!h.state().views.active.board.tracks.tool);
    let via = vias(&h)[0].clone();
    let pos = at(&h, via.at);
    click_canvas_at(&mut h, pos);
    assert_eq!(h.state().views.active.board.tracks.selected, std::collections::BTreeSet::from([via.id]));
    h.key_press(Key::Delete);
    h.run();
    assert!(vias(&h).is_empty());
    assert_eq!(tracks(&h).len(), 2, "deleting the via keeps its tracks");
}

/// Both the marquee release and the final ruler click must release deferred review.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn automatic_review_waits_for_marquee_release_or_ruler_end() {
    for ruler in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut h = manufacturing::pending_canvas_export();
        let board = h.state().views.active.id();
        if ruler {
            let line = airwires(&h)[0].clone();
            h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::M);
            h.run();
            assert!(!h.state().views.active.board.measure.awaiting_end());
            let start = at(&h, line.from.position);
            click_canvas_at(&mut h, start);
            manufacturing::finish_canvas_export(&mut h, dir.path());
            assert!(h.state().views.active.board.measure.awaiting_end());
            let end = at(&h, line.to.position);
            click_canvas_at(&mut h, end);
        } else {
            let from = at(&h, Point { x_nm: 2_540_000, y_nm: -1_270_000 });
            let to = at(&h, Point { x_nm: 5_080_000, y_nm: -3_810_000 });
            h.hover_at(from);
            h.run();
            h.drag_at(from);
            h.run();
            h.hover_at(to);
            h.run();
            manufacturing::finish_canvas_export(&mut h, dir.path());
            assert!(h.state().views.active.board.box_drag.is_some());
            h.drop_at(to);
        }
        manufacturing::assert_canvas_review(&mut h, board);
    }
}

/// Delete pressed while track input is disabled is dropped, not replayed later. A box-selection
/// drag disables track input but keeps the track selection: Delete during the drag, then release,
/// must leave the track in place on the frames after.
#[test]
fn a_delete_pressed_while_track_input_is_disabled_never_deletes_later() {
    let mut h = routable();
    let top = h.state().views.active.board.active_layer.clone().unwrap();
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_TRACKS,
        &json!({"layer":top,"width_nm":250_000,"points":[{"x_nm":0,"y_nm":2_540_000},{"x_nm":7_620_000,"y_nm":2_540_000}],"expected_revision":revision}),
    );
    h.run();
    let middle = at(&h, Point { x_nm: 3_810_000, y_nm: 2_540_000 });
    click_canvas_at(&mut h, middle);
    assert_eq!(h.state().views.active.board.tracks.selected.len(), 1);
    let (from, to) = (at(&h, Point { x_nm: 2_540_000, y_nm: -1_270_000 }), at(&h, Point { x_nm: 5_080_000, y_nm: -3_810_000 }));
    h.hover_at(from);
    h.run();
    h.drag_at(from);
    h.run();
    h.hover_at(to);
    h.run();
    assert!(h.state().views.active.board.box_drag.is_some(), "a box selection is in progress");
    assert_eq!(h.state().views.active.board.tracks.selected.len(), 1);
    h.key_press(Key::Delete);
    h.run();
    assert_eq!(tracks(&h).len(), 1, "track input is disabled during the box drag");
    h.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run();
    h.run();
    assert!(h.state().views.active.board.box_drag.is_none());
    assert_eq!(tracks(&h).len(), 1, "the earlier Delete is not replayed once track input returns");
}

/// Ctrl+Shift+X arms Place › Via. Each click places one via, snapping to a nearby pad center,
/// and the tool stays armed; Esc leaves it. Each via is its own undo step.
#[test]
fn place_via_tool_drops_vias_until_escape() {
    let mut h = routable();
    let pad = airwires(&h)[0].from.position;
    let free = Point { x_nm: 2_540_000, y_nm: 2_540_000 };
    h.key_press_modifiers(Modifiers { ctrl: true, command: true, shift: true, ..Modifiers::NONE }, Key::X);
    h.run();
    assert!(h.state().views.active.board.tracks.via_tool);
    click(&mut h, "Layout");
    assert!(!h.get_by_label("Place vias").accesskit_node().is_disabled(), "Route › Via is a working button");
    let revision = h.state().session.revision();
    click_route(&mut h, free);
    let near_pad = at(&h, pad) + egui::vec2(3., 2.);
    click_canvas_at(&mut h, near_pad);
    h.run_steps(20);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 2, "one edit per via");
    let placed: Vec<_> = vias(&h).iter().map(|via| via.at).collect();
    assert!(placed.contains(&free) && placed.contains(&pad), "{placed:?}");
    assert!(h.state().views.active.board.tracks.via_tool, "the tool stays armed");
    h.key_press(Key::Escape);
    h.run();
    assert!(!h.state().views.active.board.tracks.via_tool);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(vias(&h).len(), 1, "undo removes only the last via");
}

/// Add a straight front track through the shared command and return its ID.
pub(super) fn add_track(h: &mut Harness<'_, PcbApp>, from: Point, to: Point) -> uuid::Uuid {
    let top = layer_named(h, "Top");
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":250_000,"points":[from, to],"expected_revision":revision}));
    h.run();
    tracks(h).into_iter().find(|track| track.start == from && track.end == to).unwrap().id
}

/// A left-to-right box selects tracks and vias it fully contains, without footprints outside it.
#[test]
fn box_selection_picks_tracks_and_vias() {
    let mut h = routable();
    let track = add_track(&mut h, Point { x_nm: 2_540_000, y_nm: 2_540_000 }, Point { x_nm: 7_620_000, y_nm: 2_540_000 });
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_VIA,
        &json!({"at":{"x_nm":5_080_000,"y_nm":-1_270_000},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":revision}),
    );
    h.run();
    let via = vias(&h)[0].id;
    let (from, to) = (at(&h, Point { x_nm: 1_524_000, y_nm: -2_540_000 }), at(&h, Point { x_nm: 8_636_000, y_nm: 3_810_000 }));
    h.hover_at(from);
    h.run();
    h.drag_at(from);
    h.run();
    h.hover_at(to);
    h.run();
    h.drop_at(to);
    h.run();
    assert_eq!(h.state().views.active.board.tracks.selected, std::collections::BTreeSet::from([track, via]));
    assert!(h.state().views.active.board.selection.is_empty(), "footprints outside the box stay unselected");
}

/// Copper boxes keep unlocked objects and inspection still reports the locked track and via.
#[test]
fn copper_box_excludes_locked_without_hiding_inspection() {
    let mut h = routable();
    let track = add_track(&mut h, Point { x_nm: 2_540_000, y_nm: 2_540_000 }, Point { x_nm: 7_620_000, y_nm: 2_540_000 });
    let unlocked = add_track(&mut h, Point { x_nm: 2_540_000, y_nm: 1_270_000 }, Point { x_nm: 7_620_000, y_nm: 1_270_000 });
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_VIA,
        &json!({"at":{"x_nm":5_080_000,"y_nm":-1_270_000},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":revision}),
    );
    let via = vias(&h)[0].id;
    let revision = h.state().session.revision();
    let target = h.state().views.active.board.target.unwrap().board;
    h.state_mut()
        .run(pcbcraft_engine::SET_COPPER_LOCKED, &json!({"board":target,"tracks":[track],"vias":[via],"locked":true,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
    let box_copper = |h: &mut Harness<'_, PcbApp>| {
        let from = at(h, Point { x_nm: 1_524_000, y_nm: -2_540_000 });
        let to = at(h, Point { x_nm: 8_636_000, y_nm: 3_810_000 });
        h.hover_at(from);
        h.run();
        h.drag_at(from);
        h.run();
        h.hover_at(to);
        h.run();
        h.drop_at(to);
        h.run();
    };
    let inspection = h.state().session.inspect();
    let board = &inspection["project"]["boards"][0];
    assert!(board["tracks"].as_array().unwrap().iter().any(|item| item["id"] == json!(track) && item["locked"] == true));
    assert!(board["vias"].as_array().unwrap().iter().any(|item| item["id"] == json!(via) && item["locked"] == true));
    box_copper(&mut h);
    assert_eq!(h.state().views.active.board.tracks.selected, std::collections::BTreeSet::from([track, via, unlocked]));
    let view = h.state().views.active.id();
    h.state_mut().set_selection_filters(view, &json!({"include_locked":false})).unwrap();
    assert_eq!(h.state().views.active.board.tracks.selected, std::collections::BTreeSet::from([unlocked]));
    box_copper(&mut h);
    assert_eq!(h.state().views.active.board.tracks.selected, std::collections::BTreeSet::from([unlocked]));
    let locked_at = at(&h, Point { x_nm: 5_080_000, y_nm: 2_540_000 });
    click_canvas_at(&mut h, locked_at);
    assert!(h.state().views.active.board.tracks.selected.is_empty());
    h.state_mut().select_all_board();
    assert_eq!(h.state().views.active.board.tracks.selected, std::collections::BTreeSet::from([unlocked]));
    assert_eq!(h.state().session.inspect(), inspection);
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::SET_COPPER_LOCKED, &json!({"board":target,"tracks":[unlocked],"locked":true,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    assert!(h.state().views.active.board.tracks.selected.is_empty(), "newly locked copper leaves the filtered view's selection");
}

/// U selects every track joined to the hovered one, and nothing else.
#[test]
fn u_selects_connected_copper() {
    let mut h = routable();
    let top = layer_named(&h, "Top");
    let revision = h.state().session.revision();
    let path = [Point { x_nm: 2_540_000, y_nm: 2_540_000 }, Point { x_nm: 5_080_000, y_nm: 2_540_000 }, Point { x_nm: 7_620_000, y_nm: 5_080_000 }];
    h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":250_000,"points":path,"expected_revision":revision}));
    h.run();
    let separate = add_track(&mut h, Point { x_nm: 2_540_000, y_nm: -2_540_000 }, Point { x_nm: 7_620_000, y_nm: -2_540_000 });
    let joined: std::collections::BTreeSet<_> = tracks(&h).into_iter().map(|track| track.id).filter(|id| *id != separate).collect();
    assert_eq!(joined.len(), 2);
    h.hover_at(at(&h, Point { x_nm: 3_810_000, y_nm: 2_540_000 }));
    h.run();
    h.key_press(Key::U);
    h.run();
    assert_eq!(h.state().views.active.board.tracks.selected, joined);
}

/// M moves selected copper in one edit; a held segment drag waits for validation before release.
#[test]
fn m_and_drag_move_selected_copper() {
    let mut h = routable();
    let start = Point { x_nm: 2_540_000, y_nm: 2_540_000 };
    let track = add_track(&mut h, start, Point { x_nm: 7_620_000, y_nm: 2_540_000 });
    let middle = at(&h, Point { x_nm: 5_080_000, y_nm: 2_540_000 });
    click_canvas_at(&mut h, middle);
    assert_eq!(h.state().views.active.board.tracks.selected, std::collections::BTreeSet::from([track]));
    let revision = h.state().session.revision();
    h.hover_at(at(&h, Point { x_nm: 5_080_000, y_nm: 2_540_000 }));
    h.run();
    h.key_press(Key::M);
    h.run();
    h.hover_at(at(&h, Point { x_nm: 5_080_000, y_nm: 3_810_000 }));
    h.run();
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(h.state().session.revision(), revision, "Esc cancels the move");
    h.key_press(Key::M);
    h.run();
    let target = at(&h, Point { x_nm: 6_350_000, y_nm: 1_270_000 });
    click_canvas_at(&mut h, target);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1, "one edit per move");
    let moved = tracks(&h).into_iter().find(|t| t.id == track).unwrap();
    let after_m = moved.start;
    assert_ne!(after_m, start, "M moved the track");

    let grab = at(&h, Point { x_nm: (moved.start.x_nm + moved.end.x_nm) / 2, y_nm: moved.start.y_nm });
    let drop = grab + egui::vec2(0., -60.);
    h.hover_at(grab);
    h.run();
    h.drag_at(grab);
    h.run();
    h.hover_at(drop);
    h.run_steps(100);
    h.drop_at(drop);
    h.run_steps(100);
    assert_eq!(h.state().session.revision(), revision + 2, "a drag is one more edit");
    assert_ne!(tracks(&h).into_iter().find(|t| t.id == track).unwrap().start, after_m, "the drag moved the track");
}

/// Add a through via at `at` on the 50 mil grid and return its ID.
fn add_via_at(h: &mut Harness<'_, PcbApp>, at: Point) -> Uuid {
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::ADD_VIA, &json!({"at":at,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":revision}));
    h.run();
    assert_eq!(h.state().message, None);
    vias(h).into_iter().find(|via| via.at == at).unwrap().id
}

/// Whether the canvas drew a straight copper stroke between two board points, in any color.
fn stroke_between(h: &Harness<'_, PcbApp>, a: Point, b: Point) -> bool {
    let [a, b] = [at(h, a), at(h, b)];
    h.output().shapes.iter().any(
        |shape| matches!(&shape.shape, egui::Shape::LineSegment { points, .. } if points[0].distance(a) < 0.001 && points[1].distance(b) < 0.001),
    )
}

/// A track ending on a via, on a 50 mil grid away from the fixture's pads. Returns the
/// harness, the track, the via, the track's far end and the via centre.
fn via_track_board<'a>() -> (Harness<'a, PcbApp>, Uuid, Uuid, Point, Point) {
    let mut h = routable();
    let id = h.state().views.active.id();
    h.state_mut().set_view_grid(id, 50 * pcbcraft_chrome::grid::NM_PER_MIL);
    let far = Point { x_nm: 2_540_000, y_nm: -2_540_000 };
    let joint = Point { x_nm: 6_350_000, y_nm: -2_540_000 };
    let track = add_track(&mut h, far, joint);
    let via = add_via_at(&mut h, joint);
    (h, track, via, far, joint)
}

/// Run frames until the released copper edit publishes or is refused, and return whether the
/// release handed a new edit to copper preparation. A small board's job can start and finish
/// within one frame, so the view's request count is compared rather than its busy state.
/// Step until publication or refusal, panicking after 30 seconds. Return whether the
/// release started another copper request while settling.
pub(super) fn settle_copper_release(h: &mut Harness<'_, PcbApp>, revision: u64) -> bool {
    let requests = h.state().views.active.board.tracks.copper_requests();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        h.step();
        let state = h.state();
        if state.session.revision() != revision || state.message.is_some() {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "the released copper edit did not settle");
        std::thread::yield_now();
    }
    h.run_steps(2);
    h.state().views.active.board.tracks.copper_requests() > requests
}

/// Dragging a via moves the track end that sits on it, as an arrow nudge does, in one undo step.
/// The ghost already shows the attached end following the via before release (#1121). The
/// release is validated through copper preparation, off the input path, before publication.
#[test]
fn dragging_a_via_keeps_its_track_end_attached() {
    let (mut h, track, via, far, joint) = via_track_board();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    let target = Point { x_nm: 6_350_000, y_nm: -5_080_000 };
    let drop = hold_drag(&mut h, joint, target);
    h.run_steps(5);
    assert!(stroke_between(&h, far, target), "the preview stretches the attached track to the via");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before, "a preview is not an edit");
    h.drop_at(drop);
    assert!(settle_copper_release(&mut h, revision), "the release is prepared, not run synchronously");
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1, "one edit per drag");
    assert_eq!(vias(&h).into_iter().find(|v| v.id == via).unwrap().at, target);
    let moved = tracks(&h).into_iter().find(|t| t.id == track).unwrap();
    assert_eq!((moved.start, moved.end), (far, target), "the end on the via follows it; the far end stays put");
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before, "one undo restores the via and track");
}

/// A contact-preserving preview draws exactly the track ends the committed `pcb.move_items`
/// produces: a neighbour ending partway along a moved track follows it, as does a track end on
/// the moved via. A move with nothing held on a via previews rigidly (empty).
#[test]
fn preserving_preview_matches_the_committed_move() {
    let (mut h, track, via, far, joint) = via_track_board();
    let holder = add_track(&mut h, joint, Point { x_nm: joint.x_nm + 2_540_000, y_nm: joint.y_nm });
    let along = Point { x_nm: 3_810_000, y_nm: far.y_nm };
    let side = add_track(&mut h, along, Point { x_nm: along.x_nm, y_nm: along.y_nm - 2_540_000 });
    let selected = BTreeSet::from([via, track]);
    let offset = (0, 1_270_000);
    let before = tracks(&h);
    let capture = |selected: &BTreeSet<Uuid>| pcbcraft_engine::board::movement::ContactPreview::capture(&before, &vias(&h), selected).unwrap();
    assert!(capture(&BTreeSet::from([track])).is_none(), "no via held: rigid");
    let preview = capture(&selected).unwrap().ends(offset);
    assert!(preview.contains_key(&holder) && preview.contains_key(&side), "{preview:?}");
    let revision = h.state().session.revision();
    let items = json!({"tracks":[track],"vias":[via]});
    h.state_mut().run(
        pcbcraft_engine::board::movement::MOVE_ITEMS,
        &json!({"items":items,"dx_nm":offset.0,"dy_nm":offset.1,"preserve_contacts":true,"expected_revision":revision}),
    );
    h.run();
    assert_eq!(h.state().message, None);
    for (original, moved) in before.iter().zip(tracks(&h)) {
        let drawn = preview.get(&original.id).copied().unwrap_or([original.start, original.end]);
        assert_eq!(drawn, [moved.start, moved.end], "preview and commit agree for {}", original.id);
    }
}

#[test]
fn via_moves_hatch_the_follower_but_not_stationary_copper() {
    for drag in [false, true] {
        let (mut h, _, _, far, joint) = via_track_board();
        let control = [far, joint].map(|pt| Point { y_nm: pt.y_nm - 5_080_000, ..pt });
        add_track(&mut h, control[0], control[1]);
        let target = Point { x_nm: 6_350_000, y_nm: -5_080_000 };
        if drag {
            hold_drag(&mut h, joint, target);
        } else {
            let grab = at(&h, joint);
            click_canvas_at(&mut h, grab);
            h.hover_at(grab);
            h.run();
            h.key_press(Key::M);
            h.run();
            h.hover_at(at(&h, target));
        }
        h.run_steps(5);
        assert!(stroke_between(&h, far, target));
        h.state_mut().preferences.hatch_unconfirmed_previews = true;
        h.run_steps(3);
        let hatched = |a, b| {
            let mid = at(&h, a).lerp(at(&h, b), 0.5);
            h.output().shapes.iter().any(|s| match &s.shape {
                egui::Shape::LineSegment { points, stroke } => {
                    (stroke.width - pcbcraft_chrome::preview_style::HATCH_STROKE_WIDTH).abs() < 0.01
                        && points[0].lerp(points[1], 0.5).distance(mid) < 6.
                }
                _ => false,
            })
        };
        assert!(hatched(far, target));
        assert!(!hatched(control[0], control[1]));
    }
}

/// M on a selected via behaves like the drag: the track end on the via follows, in one undo step.
#[test]
fn m_moving_a_via_keeps_its_track_end_attached() {
    let (mut h, track, via, far, joint) = via_track_board();
    let grab = at(&h, joint);
    click_canvas_at(&mut h, grab);
    assert_eq!(h.state().views.active.board.tracks.selected, BTreeSet::from([via]));
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    h.hover_at(grab);
    h.run();
    h.key_press(Key::M);
    h.run();
    let target = Point { x_nm: 8_890_000, y_nm: -3_810_000 };
    let point = at(&h, target);
    click_canvas_at(&mut h, point);
    settle_copper_release(&mut h, revision);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1, "one edit per move");
    assert_eq!(vias(&h).into_iter().find(|v| v.id == via).unwrap().at, target);
    let moved = tracks(&h).into_iter().find(|t| t.id == track).unwrap();
    assert_eq!((moved.start, moved.end), (far, target));
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// A via drag whose attached track would join two nets is refused, leaving the board unchanged.
#[test]
fn a_via_drag_that_would_join_nets_is_refused() {
    let mut h = routable_two_nets();
    let id = h.state().views.active.id();
    h.state_mut().set_view_grid(id, 50 * pcbcraft_chrome::grid::NM_PER_MIL);
    // Owned copies, so the project borrow ends before the board is edited below.
    let mut pads: Vec<(Point, String)> = {
        let project = h.state().session.project().unwrap();
        let footprint = project.boards().next().unwrap().footprints().next().unwrap();
        footprint.pads.iter().filter(|pad| pad.net.is_some()).map(|pad| (pad.center, format!("{:?}", pad.net))).collect()
    };
    pads.sort_by_key(|(center, _)| center.x_nm);
    assert_eq!(pads.len(), 2, "both pads of the first resistor carry a net");
    assert_ne!(pads[0].1, pads[1].1, "the two pads are on different nets");
    let (left, right) = (Point { x_nm: -2_540_000, y_nm: -5_080_000 }, Point { x_nm: 2_540_000, y_nm: -5_080_000 });
    add_track(&mut h, pads[0].0, left);
    add_track(&mut h, pads[1].0, right);
    add_via_at(&mut h, left);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    let drop = hold_drag(&mut h, left, right);
    h.drop_at(drop);
    assert!(settle_copper_release(&mut h, revision), "the refusal comes from copper preparation");
    let message = h.state().message.clone().unwrap_or_default();
    assert!(message.contains("connect nets"), "{message}");
    assert_eq!(h.state().session.revision(), revision, "a refused move makes no edit");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before, "nothing detached or moved");
}

/// Two footprints, a loose track, a second unselected track and a via on a 50 mil grid.
/// Returns the selectable track, the other track and the via.
fn group_drag_board<'a>() -> (Harness<'a, PcbApp>, Uuid, Uuid, Uuid) {
    let mut h = routable();
    let id = h.state().views.active.id();
    h.state_mut().set_view_grid(id, 50 * pcbcraft_chrome::grid::NM_PER_MIL);
    let track = add_track(&mut h, Point { x_nm: 2_540_000, y_nm: 2_540_000 }, Point { x_nm: 7_620_000, y_nm: 2_540_000 });
    let other = add_track(&mut h, Point { x_nm: 2_540_000, y_nm: -2_540_000 }, Point { x_nm: 7_620_000, y_nm: -2_540_000 });
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_VIA,
        &json!({"at":{"x_nm":0,"y_nm":-5_080_000},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":revision}),
    );
    h.run();
    assert_eq!(h.state().message, None);
    let via = vias(&h)[0].id;
    (h, track, other, via)
}

/// The fixture's two footprints with their positions.
fn footprint_pair(h: &Harness<'_, PcbApp>) -> [(String, Point); 2] {
    let poses = footprint_poses(h);
    [poses[0].clone(), poses[1].clone()]
}

/// Every footprint id with its current board position.
fn footprint_poses(h: &Harness<'_, PcbApp>) -> Vec<(String, Point)> {
    h.state().session.project().unwrap().boards().next().unwrap().footprints().map(|f| (f.id.clone(), f.position)).collect()
}

/// Press at `from`, move to `to` and keep the button down.
fn hold_drag(h: &mut Harness<'_, PcbApp>, from: Point, to: Point) -> egui::Pos2 {
    let (from, to) = (at(h, from), at(h, to));
    h.hover_at(from);
    h.run();
    h.drag_at(from);
    h.run();
    h.hover_at(to);
    h.run();
    to
}

/// `p` translated by `d`.
fn shifted(p: Point, d: Point) -> Point {
    Point { x_nm: p.x_nm + d.x_nm, y_nm: p.y_nm + d.y_nm }
}

/// Dragging one footprint of a mixed selection keeps the selection and moves every selected
/// footprint, track and via by the same snapped offset in one undoable edit, like Move does.
#[test]
fn dragging_a_selected_footprint_moves_the_whole_mixed_selection() {
    let (mut h, track, other, via) = group_drag_board();
    let [(a, a_at), (b, b_at)] = footprint_pair(&h);
    let items = pcbcraft_engine::board::clipboard::BoardSelection {
        footprints: BTreeSet::from([a.clone(), b.clone()]),
        tracks: BTreeSet::from([track]),
        vias: BTreeSet::from([via]),
        ..Default::default()
    };
    h.state_mut().select_board_items(items.clone());
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    let old_tracks = tracks(&h);
    let old_via = vias(&h)[0].at;
    let delta = Point { x_nm: 2_540_000, y_nm: 1_270_000 };
    let drop = hold_drag(&mut h, a_at, shifted(a_at, delta));
    assert!(h.state().views.active.board.movement.active(), "the drag picked up the group");
    assert!(h.state().views.active.board.draft.is_none(), "no single-footprint drag");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before, "a preview is not an edit");
    h.drop_at(drop);
    h.run();
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1, "one edit for the whole group");
    assert!(!h.state().views.active.board.movement.active());
    let poses = footprint_poses(&h);
    assert!(poses.contains(&(a, shifted(a_at, delta))));
    assert!(poses.contains(&(b, shifted(b_at, delta))));
    for old in old_tracks {
        let new = tracks(&h).into_iter().find(|t| t.id == old.id).unwrap();
        let expected = if old.id == other { (old.start, old.end) } else { (shifted(old.start, delta), shifted(old.end, delta)) };
        assert_eq!((new.start, new.end), expected, "only selected copper moves");
    }
    assert_eq!(vias(&h)[0].at, shifted(old_via, delta));
    assert_eq!(
        crate::board_clipboard::selection(&h.state().views.active.board, h.state().session.project().unwrap()),
        items,
        "the selection is kept"
    );
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before, "one undo step restores everything");
}

/// Dragging a footprint outside the current selection still selects it alone and moves only it.
#[test]
fn dragging_an_unselected_footprint_moves_only_that_footprint() {
    let (mut h, track, _, _) = group_drag_board();
    let [(a, a_at), (b, b_at)] = footprint_pair(&h);
    let items = pcbcraft_engine::board::clipboard::BoardSelection {
        footprints: BTreeSet::from([b.clone()]),
        tracks: BTreeSet::from([track]),
        ..Default::default()
    };
    h.state_mut().select_board_items(items);
    h.run();
    let revision = h.state().session.revision();
    let old_tracks = tracks(&h);
    let delta = Point { x_nm: 2_540_000, y_nm: 1_270_000 };
    let drop = hold_drag(&mut h, a_at, shifted(a_at, delta));
    assert!(!h.state().views.active.board.movement.active());
    assert!(h.state().views.active.board.draft.is_some());
    h.drop_at(drop);
    h.run();
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(h.state().views.active.board.selection, BTreeSet::from([a.clone()]));
    let poses = footprint_poses(&h);
    assert!(poses.contains(&(a, shifted(a_at, delta))));
    assert!(poses.contains(&(b, b_at)));
    assert_eq!(tracks(&h), old_tracks);
}

/// Esc during a group drag discards the preview, keeps the selection and swallows the release.
#[test]
fn escape_cancels_a_group_drag_without_an_edit() {
    let (mut h, track, _, _) = group_drag_board();
    let [(a, a_at), (b, _)] = footprint_pair(&h);
    let items = pcbcraft_engine::board::clipboard::BoardSelection {
        footprints: BTreeSet::from([a, b]),
        tracks: BTreeSet::from([track]),
        ..Default::default()
    };
    h.state_mut().select_board_items(items.clone());
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    let drop = hold_drag(&mut h, a_at, shifted(a_at, Point { x_nm: 2_540_000, y_nm: 1_270_000 }));
    assert!(h.state().views.active.board.movement.active());
    h.key_press(Key::Escape);
    h.run();
    h.drop_at(drop);
    h.run();
    assert!(!h.state().views.active.board.movement.active());
    assert!(h.state().views.active.board.draft.is_none());
    assert_eq!(h.state().session.revision(), revision, "Esc cancels the drag");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(crate::board_clipboard::selection(&h.state().views.active.board, h.state().session.project().unwrap()), items);
}

/// A group drag that includes locked copper is refused with the same message as Move, and
/// nothing moves, not even the footprint under the pointer.
#[test]
fn group_drag_follows_move_for_locked_items() {
    let (mut h, _, _, via) = group_drag_board();
    let [(a, a_at), (b, _)] = footprint_pair(&h);
    let revision = h.state().session.revision();
    let target = h.state().session.project().unwrap().board_target().unwrap().board;
    h.state_mut().run(pcbcraft_engine::SET_COPPER_LOCKED, &json!({"board":target,"vias":[via],"locked":true,"expected_revision":revision}));
    h.run();
    let items =
        pcbcraft_engine::board::clipboard::BoardSelection { footprints: BTreeSet::from([a, b]), vias: BTreeSet::from([via]), ..Default::default() };
    h.state_mut().select_board_items(items.clone());
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.hover_at(at(&h, a_at));
    h.run();
    h.key_press(Key::M);
    h.run();
    let refused = h.state_mut().message.take();
    assert!(refused.as_ref().is_some_and(|m| m.contains("Unlock")), "{refused:?}");
    let drop = hold_drag(&mut h, a_at, shifted(a_at, Point { x_nm: 2_540_000, y_nm: 1_270_000 }));
    assert!(h.state().views.active.board.draft.is_none(), "the pressed footprint does not move alone");
    h.drop_at(drop);
    h.run();
    assert_eq!(h.state().message, refused, "the drag gives the same refusal as Move");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(crate::board_clipboard::selection(&h.state().views.active.board, h.state().session.project().unwrap()), items);
}

const GROUP_DRAG_DELTA: Point = Point { x_nm: 2_540_000, y_nm: 1_270_000 };

/// Advance just past the start of a mixed-selection drag, leaving its pickup for the next frame.
fn pending_group_drag<'a>() -> (Harness<'a, PcbApp>, egui::Pos2) {
    let (mut h, track, _, _) = group_drag_board();
    let [(a, a_at), (b, _)] = footprint_pair(&h);
    h.state_mut().select_board_items(pcbcraft_engine::board::clipboard::BoardSelection {
        footprints: BTreeSet::from([a, b]),
        tracks: BTreeSet::from([track]),
        ..Default::default()
    });
    h.run();
    let start = at(&h, a_at);
    let end = at(&h, shifted(a_at, GROUP_DRAG_DELTA));
    h.hover_at(start);
    h.run();
    h.drag_at(start);
    h.run();
    h.hover_at(end);
    h.step();
    assert!(h.state().views.active.board.movement.active());
    assert!(h.state().views.active.board.draft.is_none());
    (h, end)
}

/// Releasing on the first pickup frame uses both the original press and the actual release.
#[test]
fn group_drag_commits_at_release_on_first_pickup_frame() {
    let (mut h, end) = pending_group_drag();
    let before = footprint_poses(&h);
    let revision = h.state().session.revision();
    let start = at(&h, before[0].1);
    h.input_mut().events.extend([
        egui::Event::PointerButton { pos: end, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE },
        egui::Event::PointerMoved(start),
    ]);
    h.run();
    assert_eq!(h.state().message, None);
    assert!(!h.state().views.active.board.movement.active());
    assert_eq!(h.state().session.revision(), revision + 1);
    let after = footprint_poses(&h);
    for (id, position) in before {
        assert!(after.contains(&(id, shifted(position, GROUP_DRAG_DELTA))));
    }
}

/// Pointer motion back inside the canvas in the release frame leaves an outside drop canceled.
#[test]
fn group_drag_cancels_at_off_canvas_release_before_same_frame_hover() {
    let (mut h, end) = pending_group_drag();
    h.run();
    let revision = h.state().session.revision();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let canvas = h.get_by_label("PCB canvas").rect();
    let outside = egui::pos2(canvas.right() + 10., end.y);
    h.input_mut().events.extend([
        egui::Event::PointerButton { pos: outside, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE },
        egui::Event::PointerMoved(end),
    ]);
    h.run();
    assert!(!h.state().views.active.board.movement.active());
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// The original press loses authority if the project changes before the group takes over.
#[test]
fn group_drag_cancels_if_revision_changes_before_pickup() {
    let (mut h, end) = pending_group_drag();
    let start_revision = h.state().session.revision();
    h.state_mut().run("project.rename", &json!({"name":"Edit between drag frames"}));
    assert_eq!(h.state().message, None);
    let revision = h.state().session.revision();
    assert_eq!(revision, start_revision + 1);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.run();
    h.drop_at(end);
    h.run();
    assert!(!h.state().views.active.board.movement.active());
    assert!(h.state().views.active.board.draft.is_none());
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Swapping one selected copper item before pickup cancels the held drag.
#[test]
fn group_drag_cancels_if_selection_changes_before_pickup() {
    let (mut h, end) = pending_group_drag();
    let revision = h.state().session.revision();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let mut items = crate::board_clipboard::selection(&h.state().views.active.board, h.state().session.project().unwrap());
    items.tracks.clear();
    items.vias.insert(vias(&h)[0].id);
    h.state_mut().select_board_items(items.clone());
    h.run();
    h.drop_at(end);
    h.run();
    assert!(!h.state().views.active.board.movement.active());
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(crate::board_clipboard::selection(&h.state().views.active.board, h.state().session.project().unwrap()), items);
}

/// A held Secondary button cancels the group drag before the later Primary release can place it.
#[test]
fn secondary_press_cancels_group_drag_before_primary_release() {
    let (mut h, end) = pending_group_drag();
    h.run();
    let revision = h.state().session.revision();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.event(egui::Event::PointerButton { pos: end, button: egui::PointerButton::Secondary, pressed: true, modifiers: Modifiers::NONE });
    h.run();
    h.drop_at(end);
    h.run();
    assert!(!h.state().views.active.board.movement.active());
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// A source secondary press cancels only if it comes before the held drag's drop.
#[test]
fn group_drag_honors_source_secondary_press_and_primary_release_order() {
    for secondary_first in [false, true] {
        let (mut h, end) = pending_group_drag();
        h.run();
        let revision = h.state().session.revision();
        let before = footprint_poses(&h);
        let secondary = egui::Event::PointerButton { pos: end, button: egui::PointerButton::Secondary, pressed: true, modifiers: Modifiers::NONE };
        let primary = egui::Event::PointerButton { pos: end, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE };
        h.input_mut().events.extend(if secondary_first { [secondary, primary] } else { [primary, secondary] });
        h.run();
        assert_eq!(h.state().message, None);
        assert!(!h.state().views.active.board.movement.active());
        assert_eq!(h.state().session.revision(), revision + u64::from(!secondary_first), "secondary first: {secondary_first}");
        let after = footprint_poses(&h);
        for (id, at) in before {
            let expected = if secondary_first { at } else { shifted(at, GROUP_DRAG_DELTA) };
            assert!(after.contains(&(id, expected)), "secondary first: {secondary_first}");
        }
    }
}

/// A right press on the board canvas cancels a keyboard Move or a held drag of the group without
/// an edit. A right press that lands off the canvas, here on the workspace chooser, belongs to
/// whatever is there, so the group move keeps going and still places.
#[test]
fn right_press_off_the_board_canvas_keeps_the_group_move() {
    for held in [false, true] {
        for on_board in [true, false] {
            let case = format!("held drag {held}, right press on the board {on_board}");
            let (mut h, track, _, _) = group_drag_board();
            let [(a, a_at), (b, _)] = footprint_pair(&h);
            h.state_mut().select_board_items(pcbcraft_engine::board::clipboard::BoardSelection {
                footprints: BTreeSet::from([a, b]),
                tracks: BTreeSet::from([track]),
                ..Default::default()
            });
            h.run();
            let poses = footprint_poses(&h);
            let revision = h.state().session.revision();
            let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
            let end = if held {
                hold_drag(&mut h, a_at, shifted(a_at, GROUP_DRAG_DELTA))
            } else {
                h.hover_at(at(&h, a_at));
                h.run();
                h.key_press(Key::M);
                h.run();
                let end = at(&h, shifted(a_at, GROUP_DRAG_DELTA));
                h.hover_at(end);
                h.run();
                end
            };
            assert!(h.state().views.active.board.movement.active(), "{case}");
            let canvas = h.get_by_label("PCB canvas").rect();
            let press = if on_board { end } else { h.get_by_label("Choose workspace").rect().center() };
            assert_eq!(canvas.contains(press), on_board, "{case}");
            h.hover_at(press);
            h.run();
            h.event(egui::Event::PointerButton { pos: press, button: egui::PointerButton::Secondary, pressed: true, modifiers: Modifiers::NONE });
            h.run();
            if held {
                assert_eq!(h.state().views.active.board.movement.held_source().is_some(), !on_board, "{case}");
            } else {
                assert_eq!(h.state().views.active.board.movement.active(), !on_board, "{case}");
            }
            h.event(egui::Event::PointerButton { pos: press, button: egui::PointerButton::Secondary, pressed: false, modifiers: Modifiers::NONE });
            h.run();
            assert!(!egui::Popup::is_any_open(&h.ctx), "{case}");
            h.hover_at(end);
            h.run();
            if held {
                h.drop_at(end);
                h.run();
            } else {
                click_canvas_at(&mut h, end);
            }
            assert_eq!(h.state().message, None, "{case}");
            assert!(!h.state().views.active.board.movement.active(), "{case}");
            if on_board {
                assert_eq!(h.state().session.revision(), revision, "a right press on the board cancels the group move ({case})");
                assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before, "{case}");
            } else {
                assert_eq!(h.state().session.revision(), revision + 1, "a right press off the board keeps the group move ({case})");
                let after = footprint_poses(&h);
                for (id, position) in &poses {
                    assert!(after.contains(&(id.clone(), shifted(*position, GROUP_DRAG_DELTA))), "{case}");
                }
            }
        }
    }
}

/// A right-button pan in the other pane moves only that camera and leaves the held group drag
/// with its original pane until Primary releases there.
#[test]
fn secondary_pan_in_the_other_pane_keeps_a_held_board_group_drag() {
    for case in ["peer pan", "coalesced peer pan", "peer click", "coalesced peer click", "chooser hold"] {
        split_group_secondary_case(case);
    }
}

/// With both gestures in one frame, the peer click only cancels a drag that has not dropped yet.
#[test]
fn split_group_drag_honors_peer_click_and_primary_release_order() {
    for case in ["drop before peer click", "peer click before drop", "peer click drop peer click", "chooser click drop peer click"] {
        split_group_secondary_case(case);
    }
}

/// A Secondary tap on a peer header neither ends a held move nor discards the drop it follows,
/// whether right-drag pans (a click) or not (the press itself would focus). While the move is
/// held, a tap on the peer's tab label opens no tab menu, whose popup would end the move.
#[test]
fn split_group_drag_peer_header_tap_waits_for_the_drop() {
    for mixed in [false, true] {
        for case in [
            "peer header tap while held",
            "drop peer header tap",
            "peer header press while held",
            "drop peer header press",
            "peer tab tap while held",
            "peer tab press while held",
        ] {
            split_group_secondary_case_in(case, mixed);
        }
    }
}

/// When right-drag pans, a Secondary press alone on an auxiliary peer's header is navigation-only,
/// yet that pane could take focus from it. While a group move is held the press keeps the move and
/// its focus; after the move's Primary release in the same frame, the peer takes focus only once
/// the owner has committed its drop.
#[test]
fn split_group_drag_auxiliary_peer_header_press_waits_for_the_drop() {
    use egui::{Event, PointerButton};
    let button = |pos, button, pressed| Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE };
    for dropped in [false, true] {
        let (mut h, track, _, _) = group_drag_board();
        h.set_size(egui::vec2(1600., 1000.));
        h.state_mut().preferences.navigation.right_drag_pan = true;
        let ctx = h.ctx.clone();
        let owner = h.state().views.active.id();
        h.state_mut().place_manufacturing(&ctx, pcbcraft_chrome::workspace::Placement::Beside).unwrap();
        let peer = h.state().views.active.id();
        assert_ne!(peer, owner);
        assert!(h.state().views.view(peer).unwrap().auxiliary(), "the peer is an auxiliary pane");
        h.state_mut().activate_editor(&ctx, owner);
        let [(a, a_at), (b, _)] = footprint_pair(&h);
        h.state_mut().select_board_items(pcbcraft_engine::board::clipboard::BoardSelection {
            footprints: BTreeSet::from([a, b]),
            tracks: BTreeSet::from([track]),
            ..Default::default()
        });
        h.run();
        h.state_mut().fit_view(owner);
        h.run();
        assert_eq!(h.state().views.active.id(), owner);
        let owner_rect = h.get_by_label(&format!("PCB canvas {}", owner.0 + 1)).rect();
        let screen = |h: &Harness<'_, PcbApp>, point| h.state().views.view(owner).unwrap().camera.screen(point, owner_rect);
        let start = screen(&h, a_at);
        let end = screen(&h, shifted(a_at, GROUP_DRAG_DELTA));
        assert!(owner_rect.contains(start) && owner_rect.contains(end));
        let pane = h.state().views.hosts[&h.state().views.host].rects.iter().find(|(id, _)| *id == peer).unwrap().1;
        let header = egui::pos2(pane.right() - pane.width() / 4., pane.top() + pcbcraft_chrome::editor::header_height() / 2.);
        assert!(pane.contains(header) && !owner_rect.contains(header), "the press lands in the peer header");
        assert_eq!(h.state().split_pan_peer(&h.ctx, owner, header), None, "the header is not a peer canvas");
        let before = footprint_poses(&h);
        let revision = h.state().session.revision();
        h.hover_at(start);
        h.run();
        h.drag_at(start);
        h.run();
        h.hover_at(end);
        h.run();
        assert!(h.state().views.active.board.movement.active());

        let press = [Event::PointerMoved(header), button(header, PointerButton::Secondary, true)];
        if dropped {
            h.input_mut().events.extend([Event::PointerMoved(end), button(end, PointerButton::Primary, false)].into_iter().chain(press));
            h.run();
            assert_eq!(h.state().views.active.id(), peer, "the auxiliary header takes focus after the drop");
            h.event(button(header, PointerButton::Secondary, false));
            h.run();
            assert_eq!(h.state().views.active.id(), peer, "the later release keeps the peer focused");
        } else {
            h.input_mut().events.extend(press);
            h.run();
            assert_eq!(h.state().views.active.id(), owner, "a header press keeps focus while held");
            assert!(h.state().views.view(owner).unwrap().board.movement.held_source().is_some(), "a header press keeps the drag held");
            h.event(button(header, PointerButton::Secondary, false));
            h.run();
            assert_eq!(h.state().views.active.id(), owner, "the header release keeps focus while held");
            assert!(h.state().views.view(owner).unwrap().board.movement.held_source().is_some(), "the header release keeps the drag held");
            h.hover_at(end);
            h.run();
            h.drop_at(end);
            h.run();
            assert_eq!(h.state().views.active.id(), owner, "final focus");
        }
        assert!(!egui::Popup::is_any_open(&h.ctx), "a header press opens no menu (dropped: {dropped})");
        assert!(!h.state().views.view(owner).unwrap().board.movement.active(), "owner drag cleared (dropped: {dropped})");
        assert_eq!(h.state().session.revision(), revision + 1, "Primary release commits once (dropped: {dropped})");
        let after = footprint_poses(&h);
        for (id, position) in before {
            assert!(after.contains(&(id, shifted(position, GROUP_DRAG_DELTA))), "dropped: {dropped}");
        }
    }
}

/// Raw input order is part of the gesture contract. Repeat the peer cases for both workspace types.
#[test]
fn board_group_pointer_batch_matrix() {
    group_drag_honors_source_secondary_press_and_primary_release_order();
    for mixed in [false, true] {
        for case in [
            "peer pan",
            "coalesced peer pan",
            "peer click",
            "coalesced peer click",
            "chooser hold",
            "drop before peer click",
            "peer click before drop",
            "peer click drop peer click",
            "chooser click drop peer click",
            "pan drop tap",
            "primary releases over peer",
            "open popup blocks batch",
            "primary press takes peer focus",
        ] {
            split_group_secondary_case_in(case, mixed);
        }
    }
}

fn split_group_secondary_case(case: &str) {
    split_group_secondary_case_in(case, false);
}

fn split_group_secondary_case_in(case: &str, mixed: bool) {
    use egui::{Event, PointerButton};
    let button = |pos, button, pressed| Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE };
    let (mut h, track, _, _) = group_drag_board();
    h.set_size(egui::vec2(1600., 1000.));
    // The "press" header cases keep the default preference, where a right press focuses at once.
    h.state_mut().preferences.navigation.right_drag_pan =
        !matches!(case, "peer header press while held" | "drop peer header press" | "peer tab press while held");
    #[cfg(not(target_arch = "wasm32"))]
    {
        h.state_mut().automation.observing = true;
    }
    let ctx = h.ctx.clone();
    h.state_mut().split_editors(&ctx, true);
    let owner = h.state().views.active.id();
    let other = h.state().views.hosts[&h.state().views.host].layout.visible_views().into_iter().find(|id| *id != owner).unwrap();
    {
        let app = h.state_mut();
        app.views.switch_workspace(other, if mixed { crate::Workspace::Schematic } else { crate::Workspace::Board }, &app.session);
    }
    let [(a, a_at), (b, _)] = footprint_pair(&h);
    h.state_mut().select_board_items(pcbcraft_engine::board::clipboard::BoardSelection {
        footprints: BTreeSet::from([a, b]),
        tracks: BTreeSet::from([track]),
        ..Default::default()
    });
    h.run();
    h.state_mut().fit_view(owner);
    if !mixed {
        h.state_mut().fit_view(other);
    }
    h.run();
    let owner_rect = h.get_by_label(&format!("PCB canvas {}", owner.0 + 1)).rect();
    let other_label = if mixed { "Schematic canvas" } else { "PCB canvas" };
    let other_rect = h.get_by_label(&format!("{other_label} {}", other.0 + 1)).rect();
    let screen = |h: &Harness<'_, PcbApp>, id, point, rect| h.state().views.view(id).unwrap().camera.screen(point, rect);
    let start = screen(&h, owner, a_at, owner_rect);
    let end = screen(&h, owner, shifted(a_at, GROUP_DRAG_DELTA), owner_rect);
    assert!(owner_rect.contains(start) && owner_rect.contains(end));
    assert!(
        !h.state().views.view(owner).unwrap().canvas_cards.iter().any(|card| card.contains(start) || card.contains(end)),
        "board drag endpoints must be clear of floating cards"
    );
    let before = footprint_poses(&h);
    let old_track = tracks(&h).into_iter().find(|t| t.id == track).unwrap();
    let revision = h.state().session.revision();
    if case == "primary press takes peer focus" {
        let peer = other_rect.center();
        h.hover_at(peer);
        h.run();
        h.input_mut().events.extend([
            button(start, PointerButton::Secondary, true),
            button(start, PointerButton::Secondary, false),
            Event::PointerMoved(peer),
            button(peer, PointerButton::Primary, true),
            button(peer, PointerButton::Primary, false),
        ]);
        h.run();
        assert_eq!(h.state().views.active.id(), other, "Primary press outranks source navigation");
        assert_eq!(h.state().session.revision(), revision);
        return;
    }
    h.hover_at(start);
    h.run();
    h.drag_at(start);
    h.run();
    h.hover_at(end);
    h.run();
    assert!(h.state().views.active.board.movement.active());

    if matches!(case, "primary releases over peer" | "open popup blocks batch") {
        let blocked = case == "open popup blocks batch";
        let peer = other_rect.center();
        if blocked {
            egui::Popup::open_id(&h.ctx, egui::Id::unique("group_batch_modal_fixture"));
            assert!(egui::Popup::is_any_open(&h.ctx));
        }
        let drop = if blocked { end } else { peer };
        h.input_mut().events.extend([Event::PointerMoved(drop), button(drop, PointerButton::Primary, false)]);
        if blocked {
            h.input_mut().events.extend([
                Event::PointerMoved(peer),
                button(peer, PointerButton::Secondary, true),
                button(peer, PointerButton::Secondary, false),
            ]);
        }
        h.step();
        assert_eq!(h.state().views.active.id(), owner, "no focus transfer ({case})");
        assert!(h.state().views.view(owner).unwrap().board.movement.held_source().is_none(), "owner drag released ({case})");
        assert_eq!(h.state().session.revision(), revision, "no edit ({case})");
        assert_eq!(footprint_poses(&h), before);
        return;
    }

    if matches!(
        case,
        "peer header tap while held"
            | "drop peer header tap"
            | "peer header press while held"
            | "drop peer header press"
            | "peer tab tap while held"
            | "peer tab press while held"
    ) {
        let pane = h.state().views.hosts[&h.state().views.host].rects.iter().find(|(id, _)| *id == other).unwrap().1;
        let strip = egui::Rect::from_min_max(pane.min, egui::pos2(pane.right(), pane.top() + pcbcraft_chrome::editor::header_height()));
        let header = if matches!(case, "peer tab tap while held" | "peer tab press while held") {
            // The tab label has its own context menu, unlike the blank part of the header.
            let title = h.state().view_title(other);
            let tab = h.get_all_by_label(&title).map(|node| node.rect()).find(|rect| strip.contains(rect.center())).expect("the peer tab");
            tab.center()
        } else {
            egui::pos2(pane.right() - pane.width() / 4., strip.center().y)
        };
        assert!(pane.contains(header) && !other_rect.contains(header), "tap lands in the peer header ({case})");
        assert_eq!(h.state().split_pan_peer(&h.ctx, owner, header), None, "the header is not a peer canvas ({case})");
        let tap = [Event::PointerMoved(header), button(header, PointerButton::Secondary, true), button(header, PointerButton::Secondary, false)];
        if matches!(case, "drop peer header tap" | "drop peer header press") {
            h.input_mut().events.extend([Event::PointerMoved(end), button(end, PointerButton::Primary, false)].into_iter().chain(tap));
            h.run();
            assert_eq!(h.state().views.active.id(), other, "the header takes focus after the drop ({case})");
        } else {
            h.input_mut().events.extend(tap);
            h.run();
            assert_eq!(h.state().views.active.id(), owner, "a header tap keeps focus while held ({case})");
            assert!(h.state().views.view(owner).unwrap().board.movement.held_source().is_some(), "a header tap keeps the drag held ({case})");
            h.hover_at(end);
            h.run();
            h.drop_at(end);
            h.run();
            assert_eq!(h.state().views.active.id(), owner, "final focus ({case})");
        }
        assert!(!egui::Popup::is_any_open(&h.ctx), "a header tap opens no menu ({case})");
        assert!(!h.state().views.view(owner).unwrap().board.movement.active(), "owner drag cleared ({case})");
        assert_eq!(h.state().session.revision(), revision + 1, "Primary release commits once ({case})");
        let after = footprint_poses(&h);
        for (id, position) in before {
            assert!(after.contains(&(id, shifted(position, GROUP_DRAG_DELTA))), "{case}");
        }
        return;
    }

    let other_before = screen(&h, other, a_at, other_rect);
    let chooser = case == "chooser hold";
    let pan_drop_tap = case == "pan drop tap";
    let click_drop_click = case == "peer click drop peer click";
    let chooser_drop_click = case == "chooser click drop peer click";
    let drop_first = matches!(case, "drop before peer click" | "pan drop tap" | "chooser click drop peer click");
    let batched_click = drop_first || matches!(case, "peer click before drop" | "peer click drop peer click");
    let clicked = matches!(case, "peer click" | "coalesced peer click") || batched_click;
    let coalesced = case == "coalesced peer pan";
    // The route crosses the first symbol's body. Use the second symbol so this
    // exercises menu routing without relying on symbol-vs-wire hit precedence.
    let symbol = Point { x_nm: 10_000_000, y_nm: 0 };
    let target = if clicked {
        if mixed {
            screen(&h, other, symbol, other_rect)
        } else {
            screen(&h, other, if drop_first { shifted(a_at, GROUP_DRAG_DELTA) } else { a_at }, other_rect)
        }
    } else {
        other_rect.center()
    };
    let pan_start = if chooser { h.get_by_label("Choose workspace").rect().center() } else { target };
    assert!(!owner_rect.contains(pan_start));
    let pan_end = if chooser { end } else { pan_start + if clicked { egui::vec2(1., 0.) } else { egui::vec2(45., 32.) } };
    h.hover_at(pan_start);
    h.run();
    let extra_pan = if pan_drop_tap { egui::vec2(45., 32.) } else { egui::Vec2::ZERO };
    if batched_click {
        let tap = target + extra_pan;
        if pan_drop_tap {
            h.event(button(pan_start, PointerButton::Secondary, true));
            h.step();
            h.hover_at(pan_start + egui::vec2(20., 12.));
            h.run();
            h.input_mut().events.extend([Event::PointerMoved(tap), button(tap, PointerButton::Secondary, false)]);
        }
        let click = [Event::PointerMoved(tap), button(tap, PointerButton::Secondary, true), button(tap, PointerButton::Secondary, false)];
        let drop = [Event::PointerMoved(end), button(end, PointerButton::Primary, false)];
        if click_drop_click || chooser_drop_click {
            let first_tap = if chooser_drop_click {
                h.get_by_label("Choose workspace").rect().center()
            } else {
                let peer_tap = tap + egui::vec2(80., 80.);
                assert!(other_rect.contains(peer_tap));
                assert!(!h.state().views.view(other).unwrap().canvas_cards.iter().any(|card| card.contains(peer_tap)));
                peer_tap
            };
            let first_click = [
                Event::PointerMoved(first_tap),
                button(first_tap, PointerButton::Secondary, true),
                button(first_tap, PointerButton::Secondary, false),
            ];
            h.input_mut().events.extend(first_click.into_iter().chain(drop).chain(click));
        } else if drop_first {
            h.input_mut().events.extend(drop.into_iter().chain(click));
        } else {
            h.input_mut().events.extend(click.into_iter().chain(drop));
        }
        h.run();
    } else if case == "coalesced peer click" {
        h.input_mut().events.extend([
            button(pan_start, PointerButton::Secondary, true),
            Event::PointerMoved(pan_end),
            button(pan_end, PointerButton::Secondary, false),
        ]);
        h.run();
    } else {
        h.event(button(pan_start, PointerButton::Secondary, true));
        h.step();
        assert_eq!(h.state().views.active.id(), owner, "Secondary press alone keeps focus ({case})");
        assert!(h.state().views.view(owner).unwrap().board.movement.held_source().is_some(), "Secondary press alone keeps the drag held ({case})");
    }
    if coalesced {
        h.hover_at(pan_start + egui::vec2(20., 12.));
        h.run();
        h.input_mut().events.extend([
            Event::PointerMoved(pan_end),
            button(pan_end, PointerButton::Secondary, false),
            Event::PointerMoved(end),
            button(end, PointerButton::Primary, false),
        ]);
        h.run();
    } else if !batched_click {
        if case != "coalesced peer click" {
            h.hover_at(pan_end);
            h.step();
            h.event(button(pan_end, PointerButton::Secondary, false));
            h.run();
        }
        assert_eq!(h.state().session.revision(), revision, "Secondary never edits ({case})");
        assert_eq!(h.state().views.active.id(), if clicked { other } else { owner }, "only a click transfers focus ({case})");
        if !clicked {
            assert!(h.state().views.active.board.movement.active(), "the group is still held ({case})");
        }
        h.hover_at(end);
        h.run();
        h.drop_at(end);
        h.run();
    }
    assert_eq!(screen(&h, owner, a_at, owner_rect), start, "the source camera did not pan ({case})");
    let expected_peer = other_before + if clicked || chooser { extra_pan } else { pan_end - pan_start };
    if batched_click {
        #[cfg(not(target_arch = "wasm32"))]
        let targets = pcbcraft_chrome::automation::targets(&h.ctx);
        if mixed {
            assert!(h.query_by_label("Disconnect and Move").is_some(), "schematic symbol menu ({case})");
            #[cfg(not(target_arch = "wasm32"))]
            {
                let prefix = format!("canvas_menu:{}:schematic:symbol:", other.0);
                assert!(
                    targets.iter().any(|target| target.name.starts_with(&prefix) && target.name.ends_with(":Disconnect and Move")),
                    "routed schematic symbol menu automation target ({case})"
                );
            }
        } else {
            assert!(
                h.query_by_label("Footprint Properties…").is_some() || h.query_by_label("Pad Properties…").is_some(),
                "board properties menu ({case})"
            );
            #[cfg(not(target_arch = "wasm32"))]
            {
                let prefix = format!("canvas_menu:{}:board:", other.0);
                assert!(
                    targets
                        .iter()
                        .any(|target| target.name == format!("{prefix}Footprint Properties…") || target.name == format!("{prefix}Pad Properties…")),
                    "routed board properties menu automation target ({case})"
                );
            }
        }
    }
    assert!(screen(&h, other, a_at, other_rect).distance(expected_peer) < 0.01, "unexpected peer camera offset ({case})");
    assert_eq!(h.state().message, None);
    assert!(!h.state().views.view(owner).unwrap().board.movement.active(), "owner drag cleared ({case})");
    assert_eq!(h.state().views.active.id(), if clicked { other } else { owner }, "final focus ({case})");
    if clicked && !drop_first {
        assert_eq!(h.state().session.revision(), revision, "ordinary focus transfer cancels the suspended edit ({case})");
        assert_eq!(footprint_poses(&h), before);
        let retained = tracks(&h).into_iter().find(|t| t.id == track).unwrap();
        assert_eq!((retained.start, retained.end), (old_track.start, old_track.end));
        return;
    }
    assert_eq!(h.state().session.revision(), revision + 1, "Primary release commits once ({case})");
    let after = footprint_poses(&h);
    for (id, position) in before {
        assert!(after.contains(&(id, shifted(position, GROUP_DRAG_DELTA))));
    }
    let new_track = tracks(&h).into_iter().find(|t| t.id == track).unwrap();
    assert_eq!((new_track.start, new_track.end), (shifted(old_track.start, GROUP_DRAG_DELTA), shifted(old_track.end, GROUP_DRAG_DELTA)));
}

struct SplitSchematicFixture<'a> {
    h: Harness<'a, PcbApp>,
    owner: crate::ViewId,
    other: crate::ViewId,
    other_rect: egui::Rect,
    start: egui::Pos2,
    end: egui::Pos2,
    items: [(egui::Pos2, String, &'static str); 3],
}

/// Set up a split Board + Schematic harness with one net label, one sheet text note and one
/// sheet symbol on the schematic pane so routed peer context menus can target each handler.
fn split_board_and_schematic_items<'a>() -> SplitSchematicFixture<'a> {
    let (mut h, track, _, _) = group_drag_board();
    h.set_size(egui::vec2(1600., 1000.));
    h.state_mut().preferences.navigation.right_drag_pan = true;
    #[cfg(not(target_arch = "wasm32"))]
    {
        h.state_mut().automation.observing = true;
    }
    let grid = pcbcraft_engine::schematic::GRID_NM;
    let rev = h.state().session.revision();
    h.state_mut().run("schematic.place_net_label", &json!({"name":"SENSE","style":"local","x_nm":0,"y_nm":-6*grid,"expected_revision":rev}));
    assert_eq!(h.state().message, None);
    let rev = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::sheet_text::ADD, &json!({"text":"NOTE","x_nm":6*grid,"y_nm":-6*grid,"expected_revision":rev}));
    assert_eq!(h.state().message, None);
    let rev = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::hierarchy::CREATE_CHILD, &json!({"name":"Power","x_nm":-8*grid,"y_nm":4*grid,"expected_revision":rev}));
    assert_eq!(h.state().message, None);
    let ctx = h.ctx.clone();
    h.state_mut().split_editors(&ctx, true);
    let owner = h.state().views.active.id();
    let other = h.state().views.hosts[&h.state().views.host].layout.visible_views().into_iter().find(|id| *id != owner).unwrap();
    {
        let app = h.state_mut();
        app.views.switch_workspace(other, crate::Workspace::Schematic, &app.session);
    }
    let [(a, a_at), (b, _)] = footprint_pair(&h);
    h.state_mut().select_board_items(pcbcraft_engine::board::clipboard::BoardSelection {
        footprints: BTreeSet::from([a, b]),
        tracks: BTreeSet::from([track]),
        ..Default::default()
    });
    h.run();
    h.state_mut().fit_view(owner);
    h.run();
    let owner_rect = h.get_by_label(&format!("PCB canvas {}", owner.0 + 1)).rect();
    let other_rect = h.get_by_label(&format!("Schematic canvas {}", other.0 + 1)).rect();
    let owner_cam = h.state().views.view(owner).unwrap().camera.clone();
    let other_cam = h.state().views.view(other).unwrap().camera.clone();
    let start = owner_cam.screen(a_at, owner_rect);
    let end = owner_cam.screen(shifted(a_at, GROUP_DRAG_DELTA), owner_rect);
    assert!(
        !h.state().views.view(owner).unwrap().canvas_cards.iter().any(|card| card.contains(start) || card.contains(end)),
        "board drag endpoints must be clear of floating cards"
    );
    let (label_pos, label_id, text_pos, text_id, block_pos, block_id) = {
        let project = h.state().session.project().unwrap();
        let label = project.net_labels().last().unwrap();
        let label_pos = pcbcraft_chrome::net_label::bounds(
            &h.ctx.debug_painter(),
            other_cam.screen(label.at, other_rect),
            &label.name,
            pcbcraft_chrome::net_label::Style::Local,
            label.rotation,
            other_cam.unit_step(),
        )
        .center();
        let text = project.texts().last().unwrap();
        let text_pos = crate::sheet_text::bounds(&h.ctx, &other_cam, other_rect, text).center();
        let block = project.sheet_symbols().last().unwrap();
        let block_size = project.sheet_symbol_size(block);
        let block_pos = other_cam.screen(Point { x_nm: block.at.x_nm + block_size.x_nm / 2, y_nm: block.at.y_nm + block_size.y_nm / 2 }, other_rect);
        (label_pos, label.id, text_pos, text.id, block_pos, block.id)
    };
    assert!(other_rect.contains(label_pos) && other_rect.contains(text_pos) && other_rect.contains(block_pos));
    let items = [
        (label_pos, format!("canvas_menu:{}:schematic:net_label:{label_id}:Delete Net Label", other.0), "Delete Net Label"),
        (text_pos, format!("canvas_menu:{}:schematic:text:{text_id}:Delete Text", other.0), "Delete Text"),
        (block_pos, format!("canvas_menu:{}:schematic:hierarchy:sheet-symbol-{block_id}:Remove Sheet Symbol", other.0), "Remove Sheet Symbol"),
    ];
    SplitSchematicFixture { h, owner, other, other_rect, start, end, items }
}

/// Prior normal right-clicks on net labels, sheet text or hierarchy items must not leave stale
/// temp menu targets that hijack a later routed split-peer symbol menu on subsequent frames.
#[test]
fn split_group_drag_routed_schematic_context_menus_do_not_hijack_stale_items() {
    use egui::{Event, PointerButton};
    let button = |pos, button, pressed| Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE };
    for index in 0..3 {
        let SplitSchematicFixture { mut h, owner, other, other_rect, start, end, items } = split_board_and_schematic_items();
        let (item_pos, item_target, item_label) = &items[index];
        let _ = item_target;
        let symbol_pos = h.state().views.view(other).unwrap().camera.screen(Point { x_nm: 10_000_000, y_nm: 0 }, other_rect);
        assert!(other_rect.contains(symbol_pos));
        let ctx = h.ctx.clone();
        h.state_mut().activate_editor(&ctx, other);
        h.run();
        h.hover_at(*item_pos);
        h.run();
        h.input_mut().events.extend([
            Event::PointerMoved(*item_pos),
            button(*item_pos, PointerButton::Secondary, true),
            button(*item_pos, PointerButton::Secondary, false),
        ]);
        h.run();
        assert!(h.query_by_label(item_label).is_some(), "normal right-click opens {item_label}");
        #[cfg(not(target_arch = "wasm32"))]
        assert!(pcbcraft_chrome::automation::targets(&h.ctx).iter().any(|t| t.name == *item_target), "missing {item_target}");
        h.key_press(Key::Escape);
        h.run();
        assert!(!egui::Popup::is_any_open(&h.ctx), "Escape closes {item_label}");

        let ctx = h.ctx.clone();
        h.state_mut().activate_editor(&ctx, owner);
        h.run();
        h.hover_at(start);
        h.run();
        h.drag_at(start);
        h.run();
        h.hover_at(end);
        h.run();
        assert!(h.state().views.active.board.movement.active());
        h.input_mut().events.extend([
            Event::PointerMoved(end),
            button(end, PointerButton::Primary, false),
            Event::PointerMoved(symbol_pos),
            button(symbol_pos, PointerButton::Secondary, true),
            button(symbol_pos, PointerButton::Secondary, false),
        ]);
        // Step the delivery frame itself: focus transfers and the routed click opens the popup
        // (egui runs its sizing pass on the opening frame, before widgets become visible).
        h.step();
        assert_eq!(h.state().views.active.id(), other, "routed click activates peer on delivery frame after {item_label}");
        assert!(egui::Popup::is_any_open(&h.ctx), "routed click opens popup on delivery frame after {item_label}");
        assert!(h.query_by_label(item_label).is_none(), "stale {item_label} appeared on delivery frame");
        #[cfg(not(target_arch = "wasm32"))]
        assert!(
            pcbcraft_chrome::automation::targets(&h.ctx).iter().all(|t| t.name != *item_target),
            "stale target {item_target} appeared on delivery frame"
        );
        for frame in 1..=2 {
            h.step();
            assert!(h.query_by_label("Disconnect and Move").is_some(), "symbol menu persists on visible frame {frame} after {item_label}");
            assert!(h.query_by_label(item_label).is_none(), "stale {item_label} hijacked symbol menu on visible frame {frame}");
            #[cfg(not(target_arch = "wasm32"))]
            {
                let prefix = format!("canvas_menu:{}:schematic:symbol:", other.0);
                let targets = pcbcraft_chrome::automation::targets(&h.ctx);
                assert!(
                    targets.iter().any(|t| t.name.starts_with(&prefix) && t.name.ends_with(":Disconnect and Move")),
                    "symbol target missing on visible frame {frame} after {item_label}"
                );
                assert!(targets.iter().all(|t| t.name != *item_target), "stale target {item_target} reappeared on visible frame {frame}");
            }
        }
    }
}

/// A routed split-peer secondary click landing directly on a net label, sheet text or sheet
/// symbol opens that handler's named context menu and keeps it open across subsequent frames.
#[test]
fn split_group_drag_routed_secondary_click_opens_schematic_item_menus() {
    use egui::{Event, PointerButton};
    let button = |pos, button, pressed| Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE };
    for index in 0..3 {
        let SplitSchematicFixture { mut h, owner, other, start, end, items, .. } = split_board_and_schematic_items();
        let (item_pos, item_target, item_label) = &items[index];
        let _ = item_target;
        let ctx = h.ctx.clone();
        h.state_mut().activate_editor(&ctx, owner);
        h.run();
        h.hover_at(start);
        h.run();
        h.drag_at(start);
        h.run();
        h.hover_at(end);
        h.run();
        assert!(h.state().views.active.board.movement.active());
        h.input_mut().events.extend([
            Event::PointerMoved(end),
            button(end, PointerButton::Primary, false),
            Event::PointerMoved(*item_pos),
            button(*item_pos, PointerButton::Secondary, true),
            button(*item_pos, PointerButton::Secondary, false),
        ]);
        // Step the delivery frame itself: focus transfers and the routed click opens the popup
        // (egui runs its sizing pass on the opening frame, before widgets become visible).
        h.step();
        assert_eq!(h.state().views.active.id(), other, "routed click activates peer on delivery frame for {item_label}");
        assert!(egui::Popup::is_any_open(&h.ctx), "routed click opens popup on delivery frame for {item_label}");
        for frame in 1..=2 {
            h.step();
            assert!(h.query_by_label(item_label).is_some(), "routed click opens {item_label} on visible frame {frame}");
            #[cfg(not(target_arch = "wasm32"))]
            assert!(
                pcbcraft_chrome::automation::targets(&h.ctx).iter().any(|t| t.name == *item_target),
                "routed target {item_target} missing on visible frame {frame}"
            );
        }
    }
}

/// A routed net-label menu closes when undo or delete removes its label, without falling
/// through to the generic schematic menu; a later right-click opens a new menu normally.
#[test]
fn split_group_drag_routed_net_label_menu_closes_when_its_label_disappears() {
    use egui::{Event, PointerButton};
    let button = |pos, button, pressed| Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE };
    let SplitSchematicFixture { mut h, owner, other, start, end, items, .. } = split_board_and_schematic_items();
    let (label_pos, _, label_item) = &items[0];
    let (text_pos, _, text_item) = &items[1];
    let label = h.state().session.project().unwrap().net_labels().last().unwrap().object_id();
    let ctx = h.ctx.clone();
    h.state_mut().activate_editor(&ctx, owner);
    h.run();
    h.hover_at(start);
    h.run();
    h.drag_at(start);
    h.run();
    h.hover_at(end);
    h.run();
    assert!(h.state().views.active.board.movement.active());
    h.input_mut().events.extend([
        Event::PointerMoved(end),
        button(end, PointerButton::Primary, false),
        Event::PointerMoved(*label_pos),
        button(*label_pos, PointerButton::Secondary, true),
        button(*label_pos, PointerButton::Secondary, false),
    ]);
    h.step();
    h.step();
    assert_eq!(h.state().views.active.id(), other);
    assert!(h.query_by_label(label_item).is_some(), "routed click opens the net-label menu");
    let rev = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::net_labels::DELETE, &json!({"id":label,"expected_revision":rev}));
    assert_eq!(h.state().message, None);
    assert!(h.state().session.project().unwrap().net_labels().iter().all(|l| l.object_id() != label), "the label is gone");
    for frame in 1..=2 {
        h.step();
        assert!(!egui::Popup::is_any_open(&h.ctx), "the orphaned menu closes on frame {frame}");
        assert!(h.query_by_label(label_item).is_none(), "no stale net-label rows on frame {frame}");
    }
    h.hover_at(*text_pos);
    h.run();
    h.input_mut().events.extend([
        Event::PointerMoved(*text_pos),
        button(*text_pos, PointerButton::Secondary, true),
        button(*text_pos, PointerButton::Secondary, false),
    ]);
    h.run();
    assert!(h.query_by_label(text_item).is_some(), "a later right-click opens its menu normally");
}

/// An explicit routed peer pan clears any pending Fit request on that peer so the pan survives
/// the peer's subsequent `navigate_board` pass.
#[test]
fn split_peer_pan_clears_pending_fit() {
    use egui::{Event, PointerButton};
    let button = |pos, button, pressed| Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE };
    let (mut h, track, _, _) = group_drag_board();
    h.set_size(egui::vec2(1600., 1000.));
    h.state_mut().preferences.navigation.right_drag_pan = true;
    let ctx = h.ctx.clone();
    h.state_mut().split_editors(&ctx, true);
    let owner = h.state().views.active.id();
    let other = h.state().views.hosts[&h.state().views.host].layout.visible_views().into_iter().find(|id| *id != owner).unwrap();
    {
        let app = h.state_mut();
        app.views.switch_workspace(other, crate::Workspace::Board, &app.session);
    }
    let [(a, a_at), (b, _)] = footprint_pair(&h);
    h.state_mut().select_board_items(pcbcraft_engine::board::clipboard::BoardSelection {
        footprints: BTreeSet::from([a, b]),
        tracks: BTreeSet::from([track]),
        ..Default::default()
    });
    h.run();
    h.state_mut().fit_view(owner);
    h.state_mut().fit_view(other);
    h.run();
    let owner_rect = h.get_by_label(&format!("PCB canvas {}", owner.0 + 1)).rect();
    let other_rect = h.get_by_label(&format!("PCB canvas {}", other.0 + 1)).rect();
    let screen = |h: &Harness<'_, PcbApp>, id, point, rect| h.state().views.view(id).unwrap().camera.screen(point, rect);
    let start = screen(&h, owner, a_at, owner_rect);
    let end = screen(&h, owner, shifted(a_at, GROUP_DRAG_DELTA), owner_rect);
    h.hover_at(start);
    h.run();
    h.drag_at(start);
    h.run();
    h.hover_at(end);
    h.run();
    assert!(h.state().views.active.board.movement.active());

    let other_before = screen(&h, other, a_at, other_rect);
    let delta = egui::vec2(45., 32.);
    let pan_start = other_rect.center();
    let pan_end = pan_start + delta;
    h.hover_at(pan_start);
    h.run();
    h.state_mut().fit_view(other);
    h.input_mut().events.extend([
        button(pan_start, PointerButton::Secondary, true),
        Event::PointerMoved(pan_end),
        button(pan_end, PointerButton::Secondary, false),
    ]);
    h.run();
    assert!(screen(&h, other, a_at, other_rect).distance(other_before + delta) < 0.01, "pending Fit must not discard the routed peer pan");
    assert!(h.state().views.view(owner).unwrap().board.movement.held_source().is_some());
}

/// If Undo removes a sheet symbol while its hierarchy context menu is open, the popup closes
/// instead of falling through to the schematic canvas context menu handler.
#[test]
fn hierarchy_context_menu_closes_when_target_is_removed_by_undo() {
    use egui::{Event, PointerButton};
    let button = |pos, button, pressed| Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE };
    let SplitSchematicFixture { mut h, other, items, .. } = split_board_and_schematic_items();
    let (block_pos, _, block_label) = &items[2];
    let ctx = h.ctx.clone();
    h.state_mut().activate_editor(&ctx, other);
    h.run();
    h.hover_at(*block_pos);
    h.run();
    h.input_mut().events.extend([
        Event::PointerMoved(*block_pos),
        button(*block_pos, PointerButton::Secondary, true),
        button(*block_pos, PointerButton::Secondary, false),
    ]);
    h.run();
    assert!(h.query_by_label(block_label).is_some(), "hierarchy menu opened");
    assert!(egui::Popup::is_any_open(&h.ctx));

    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(h.state().message, None);
    h.run();
    assert!(!egui::Popup::is_any_open(&h.ctx), "removing the target closes the hierarchy menu popup");
    assert!(h.query_by_label(block_label).is_none());
    assert!(h.query_by_label("Paste").is_none(), "must not fall through to the schematic canvas menu");
    assert!(h.query_by_label("Disconnect and Move").is_none());
}

/// A routed secondary click cancels active `Tool::Text` placement in `sheet_text::input`,
/// matching a local secondary click even when `response.secondary_clicked()` is false.
#[test]
fn routed_secondary_click_cancels_text_placement() {
    let mut h = harness();
    new_project(&mut h);
    let project = h.state().session.snapshot().unwrap();
    let view = h.state().views.active.id();
    let camera = h.state().views.active.camera.clone();
    let filters = h.state().views.active.filters;
    let selection = pcbcraft_engine::selection::Selection::default();
    let tool = crate::schematic_canvas::Tool::Text {
        text: pcbcraft_engine::sheet_text::Text {
            id: 0,
            text: "Peer placement note".into(),
            at: Point { x_nm: 0, y_nm: 0 },
            rotation: 0,
            height_nm: pcbcraft_engine::sheet_text::DEFAULT_HEIGHT_NM,
            align: pcbcraft_engine::schematic::TextAlign::Start,
        },
        revision: 0,
    };
    let ctx = egui::Context::default();
    let rect = egui::Rect::from_min_size(egui::pos2(0., 0.), egui::vec2(400., 300.));
    let mut without_routed = None;
    let mut output = ctx.run_ui(Default::default(), |ui| {
        let response = ui.allocate_rect(rect, egui::Sense::click());
        without_routed = crate::sheet_text::input(
            ui,
            &response,
            view,
            rect,
            &camera,
            &project,
            Some(&tool),
            true,
            &selection,
            None,
            filters,
            &crate::keymap::Keymap::default(),
            false,
        );
    });
    output.textures_delta.clear();
    assert!(matches!(without_routed, Some(None)), "idle frame keeps text placement active");

    let mut with_routed = None;
    let mut output = ctx.run_ui(Default::default(), |ui| {
        let response = ui.allocate_rect(rect, egui::Sense::click());
        assert!(!response.secondary_clicked());
        let key = crate::editor_workspace::routed_click_key(ui.ctx());
        ui.data_mut(|data| data.insert_temp(key, rect.center()));
        with_routed = crate::sheet_text::input(
            ui,
            &response,
            view,
            rect,
            &camera,
            &project,
            Some(&tool),
            true,
            &selection,
            None,
            filters,
            &crate::keymap::Keymap::default(),
            false,
        );
    });
    output.textures_delta.clear();
    assert!(matches!(with_routed, Some(Some(crate::schematic_canvas::Click::TextCancel))), "routed secondary click cancels Tool::Text placement");
}

/// Properties shows a selected track's width in the display units (millimeters here); typing a
/// new width and pressing Enter sets it through the shared command in one edit.
#[test]
fn properties_edit_the_selected_track_width() {
    let mut h = routable();
    h.state_mut().preferences.units = pcbcraft_chrome::units::Unit::Mm;
    let track = add_track(&mut h, Point { x_nm: 2_540_000, y_nm: 2_540_000 }, Point { x_nm: 7_620_000, y_nm: 2_540_000 });
    let middle = at(&h, Point { x_nm: 5_080_000, y_nm: 2_540_000 });
    click_canvas_at(&mut h, middle);
    assert!(h.query_by_label("Selected tracks").is_some());
    let revision = h.state().session.revision();
    h.get_by_label("Selected track width").click();
    h.run();
    h.get_by_label("Selected track width").type_text("0.4");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(tracks(&h).into_iter().find(|t| t.id == track).unwrap().width_nm, 400_000);

    // #281: a mil suffix overrides the millimetre display; a width outside the track limits is
    // refused with the allowed range and leaves the model and history unchanged.
    let type_width = |h: &mut Harness<'_, PcbApp>, text: &str| {
        h.get_by_label("Selected track width").click();
        h.run();
        h.get_by_label("Selected track width").type_text(text);
        h.run();
        h.key_press(Key::Enter);
        h.run();
    };
    type_width(&mut h, "20 mil");
    assert_eq!(tracks(&h).into_iter().find(|t| t.id == track).unwrap().width_nm, 508_000);
    assert_eq!(h.state().session.revision(), revision + 2);
    type_width(&mut h, "0 mm");
    use pcbcraft_chrome::units::{Unit, label};
    use pcbcraft_engine::board::track::{MAX_WIDTH_NM, MIN_WIDTH_NM};
    let range = format!("Enter {} to {}", label(MIN_WIDTH_NM, Unit::Mm), label(MAX_WIDTH_NM, Unit::Mm));
    assert!(h.query_by_label(&range).is_some(), "{range}");
    assert_eq!(tracks(&h).into_iter().find(|t| t.id == track).unwrap().width_nm, 508_000);
    assert_eq!(h.state().session.revision(), revision + 2);
}

/// Accepted copper edits disable all properties until publication, then expose the new model
/// values without disturbing the existing form's layout or accessible control identities.
#[test]
fn copper_properties_wait_for_pending_publication() {
    let mut h = routable();
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_VIA,
        &json!({"at":{"x_nm":0,"y_nm":-5_080_000},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":revision}),
    );
    let id = vias(&h)[0].id;
    h.state_mut().views.active.board.tracks.selected = std::collections::BTreeSet::from([id]);
    h.run();
    let source = h.state().views.active.input(&h.state().session).unwrap();
    let revision = h.state().session.revision();
    h.state_mut().prepare_canvas_copper(crate::board_drawing::Command::new(
        source,
        pcbcraft_engine::SET_VIA_SIZE,
        json!({"vias":[id],"via_diameter_nm":800_000,"via_drill_nm":300_000,"expected_revision":revision}),
    ));
    h.step();
    for label in ["Copper lock", "Selected via pad", "Selected via drill"] {
        assert!(h.get_by_label(label).accesskit_node().is_disabled(), "{label}");
    }
    h.run();
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(vias(&h)[0].diameter_nm, 800_000);
    for label in ["Copper lock", "Selected via pad", "Selected via drill"] {
        assert!(!h.get_by_label(label).accesskit_node().is_disabled(), "{label}");
    }
}

/// Let the asynchronous checker finish through ordinary application frames.
fn finish_drc(h: &mut Harness<'_, PcbApp>) {
    for _ in 0..1000 {
        h.step();
        if !h.state().views.active.board.drc.pending() {
            h.step();
            return;
        }
    }
    panic!("checker did not complete");
}

/// Deliver a save before the first checker poll. Only completion or explicit Escape may
/// release focus for the one-shot review, and a published report must survive the switch.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn automatic_review_waits_for_drc_completion_or_escape() {
    for cancel in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut h = manufacturing::pending_canvas_export();
        let ctx = h.ctx.clone();
        h.run();
        let app = h.state_mut();
        let board = app.views.active.id();
        app.run_drc();
        let path = dir.path().join("canvas.zip");
        std::fs::write(&path, app.fabrication_exports.captured.as_ref().unwrap().1.bytes()).unwrap();
        app.fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(path))).unwrap();
        app.fabrication_exports.poll().unwrap();
        app.open_saved_fabrication_when_ready(&ctx);
        assert_eq!(app.views.active.id(), board);
        assert!(app.fabrication_exports.auto_open_pending());
        assert!(app.views.active.board.drc.pending());
        if cancel {
            h.key_press(Key::Escape);
        }
        finish_drc(&mut h);
        manufacturing::assert_canvas_review(&mut h, board);
        assert_eq!(h.state().views.active.board.drc.report().is_some(), !cancel);
    }
}

#[test]
fn drc_unfill_revokes_footprint_probe_without_a_revision_change() {
    let mut h = routable();
    poured_drag_board(&mut h);
    click(&mut h, "Analyze");
    click(&mut h, "Run design rules check");
    finish_drc(&mut h);
    h.get_all_by_label_contains("Unconnected · Unrouted connection").next().unwrap().click();
    h.run();
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let pcb = app.views.active.id();
    let board = app.views.active.board.target.unwrap();
    let revision = app.session.revision();
    assert!(!app.views.board_highlight_for(pcb, &app.session).is_empty());
    app.queue_zone_unfill(&ctx, &json!({"board":board.board})).unwrap();
    assert_eq!(app.session.revision(), revision);
    assert!(app.views.board_highlight_for(pcb, &app.session).is_empty(), "before polling");
    h.run();
    let app = h.state();
    assert!(app.views.active.board.drc.report().is_none());
    assert!(app.views.board_highlight_for(pcb, &app.session).is_empty(), "after polling");
}

/// Inspect › DRC checks the board without editing it and lists its findings; clicking one
/// frames its objects. An edit removes the result until it is run again.
#[test]
fn drc_drops_displayed_and_pending_findings_after_edits() {
    let mut h = routable();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    click(&mut h, "Analyze");
    click(&mut h, "Run design rules check");
    finish_drc(&mut h);
    assert_eq!(h.state().session.revision(), revision, "DRC edits nothing");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    assert!(h.query_by_label_contains("No outline · The board has no closed Board Outline").is_some());
    let unconnected = h.get_all_by_label_contains("Unconnected · Unrouted connection").count();
    assert_eq!(unconnected, airwires(&h).len());
    assert!(h.query_by_label_contains("DRC 2 issues").is_some(), "the status bar counts the findings");

    let rect = h.get_by_label("PCB canvas").rect();
    let line = airwires(&h)[0].clone();
    let finding =
        Point { x_nm: line.from.position.x_nm / 2 + line.to.position.x_nm / 2, y_nm: line.from.position.y_nm / 2 + line.to.position.y_nm / 2 };
    h.state_mut().views.active.camera.center_on(Point { x_nm: 60_000_000, y_nm: 60_000_000 });
    h.run();
    let camera_before = h.state().views.active.camera.screen(finding, rect);
    h.get_all_by_label_contains("Unconnected · Unrouted connection").next().unwrap().click();
    h.run();
    assert_ne!(h.state().views.active.camera.screen(finding, rect), camera_before, "the view moved to the finding");

    h.state_mut().run_drc();
    assert!(h.state().views.active.board.drc.pending());
    add_track(&mut h, Point { x_nm: 2_540_000, y_nm: 2_540_000 }, Point { x_nm: 7_620_000, y_nm: 2_540_000 });
    let edited = h.state().session.revision();
    assert_ne!(edited, revision);
    let view = &h.state().views.active.board;
    assert!(!view.drc.pending());
    assert!(view.drc.report().is_none());
    assert!(view.drc.markers(view.target, &h.state().session).is_empty());
    assert!(h.query_by_label_contains("Unconnected · Unrouted connection").is_none());
    assert!(h.query_by_label_contains("DRC 2 issues").is_none());
    // Poll runs at frame end; render the resulting notice before interacting with the card.
    h.step();
    assert!(h.get_all_by_label_contains("Board changed; check discarded").next().is_some());
    click(&mut h, "Run again");
    finish_drc(&mut h);
    click(&mut h, "Details");
    assert!(h.get_all_by_label_contains(&format!("Revision {edited}")).next().is_some());
    let board = h.state().views.active.board.target;
    assert!(!h.state().views.active.board.drc.markers(board, &h.state().session).is_empty(), "open findings mark the canvas");
    click(&mut h, "Close");
    assert!(h.query_by_label_contains("Unrouted connection").is_none());
    assert!(h.state().views.active.board.drc.markers(board, &h.state().session).is_empty(), "closing the card clears its markers");
}

/// A heading contains the same kind label as its rows. Click the actual finding.
fn click_drc_row(h: &mut Harness<'_, PcbApp>, kind: engine::board::drc::Kind) {
    let row = h.state().views.active.board.drc.report().unwrap().violations.iter().find(|row| row.kind == kind).unwrap();
    let text = format!("{} · {}", crate::board_drc::label(kind), row.message);
    h.get_all_by_label(&text).next().unwrap().scroll_to_me();
    h.run();
    h.get_all_by_label(&text).next().unwrap().click();
}

#[test]
fn drc_groups_preserve_selection_counts_and_other_views() {
    use egui::accesskit::Role;
    let mut h = routable();
    h.state_mut().run_drc();
    finish_drc(&mut h);
    let error = "Unconnected · Error · 1 match";
    let warning = "No outline · Warning · 1 match";
    let row = "Unconnected · Unrouted connection";
    let heading = h.get_by_role_and_label(Role::DisclosureTriangle, error);
    assert!(heading.rect().top() < h.get_by_role_and_label(Role::DisclosureTriangle, warning).rect().top());
    assert!(h.query_by_label_contains(row).is_some());
    h.key_press(Key::F3);
    h.run();
    let snapshot = |h: &Harness<'_, PcbApp>| {
        let app = h.state();
        let board = &app.views.active.board;
        (json!(board.drc.report().unwrap()), board.drc.focused(), board.drc.markers(board.target, &app.session), board.selection.clone())
    };
    let selected = snapshot(&h);
    assert_eq!(selected.1, Some(0));
    click(&mut h, error);
    assert!(h.query_by_label_contains(row).is_none());
    assert!(h.query_by_label_contains("No outline · The board").is_some());
    assert_eq!(snapshot(&h), selected);
    h.get_by_label(error).focus();
    h.run();
    assert!(h.get_by_label(error).is_focused());
    h.key_press(Key::Space);
    h.run();
    assert!(h.query_by_label_contains(row).is_some());
    h.key_press(Key::Enter);
    h.run();
    click(&mut h, "Collapse DRC");
    click(&mut h, "Expand DRC");
    assert!(h.query_by_label_contains(row).is_none());
    assert_eq!(snapshot(&h), selected);
    let owner = h.state().views.active.id();
    click(&mut h, "Choose workspace");
    click(&mut h, "Open PCB Layout beside current view");
    let peer = h.state().views.hosts[&h.state().views.host].layout.visible_views().into_iter().find(|&id| id != owner).unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().activate_editor(&ctx, peer);
    h.run();
    assert_eq!(h.state().views.active.id(), peer);
    h.state_mut().run_drc();
    finish_drc(&mut h);
    assert!(h.query_by_label_contains(row).is_some());
    h.state_mut().activate_editor(&ctx, owner);
    h.run();
    assert!(h.query_by_label_contains(row).is_none());
    assert_eq!(snapshot(&h), selected);
}

#[test]
fn drc_groups_split_pages_bulk_folds_and_bidirectional_navigation() {
    let mut h = routable();
    let layer = layer_named(&h, "Top");
    for x_nm in [20_000_000, 30_000_000, 40_000_000] {
        let points = [20_000_000, 25_000_000].map(|y_nm| Point { x_nm, y_nm });
        let revision = h.state().session.revision();
        h.state_mut().run(engine::ADD_TRACKS, &json!({"layer":layer,"width_nm":50_000,"points":points,"expected_revision":revision}));
    }
    h.run();
    h.state_mut().views.active.board.drc.page_limit = Some(2);
    h.state_mut().run_drc();
    finish_drc(&mut h);
    let first = "Track width · Error · 2 on this page of 3 matches";
    let second = "Track width · Error · 1 on this page of 3 matches";
    assert_eq!(h.state().views.active.board.drc.report().unwrap().total, 5);
    assert!(h.query_by_label(first).is_some());
    click(&mut h, "Collapse all");
    assert_eq!(h.get_all_by_label_contains("Track width ·").count(), 1);
    click(&mut h, "Next page");
    finish_drc(&mut h);
    assert!(h.query_by_label(second).is_some());
    assert_eq!(h.get_all_by_label_contains("Track width ·").count(), 1);
    assert!(h.query_by_label_contains("Unconnected · Unrouted connection").is_none());
    click(&mut h, "Expand all");
    // A disclosure on the continuation page folds the same kind back on page one,
    // without folding the other kind here or changing the off-page bulk choice.
    click(&mut h, second);
    let assert_mixed = |h: &Harness<'_, PcbApp>| {
        assert!(h.query_by_label(second).is_some());
        assert_eq!(h.get_all_by_label_contains("Track width ·").count(), 1);
        assert!(h.query_by_label_contains("Unconnected · Unrouted connection").is_some());
    };
    assert_mixed(&h);
    click(&mut h, "Previous page");
    finish_drc(&mut h);
    assert!(h.query_by_label(first).is_some());
    assert_eq!(h.get_all_by_label_contains("Track width ·").count(), 1);
    click(&mut h, "Next page");
    finish_drc(&mut h);
    assert_mixed(&h);
    click(&mut h, second);
    click(&mut h, "Next page");
    finish_drc(&mut h);
    assert!(h.query_by_label_contains("No outline · The board").is_some());
    for _ in 0..2 {
        click(&mut h, "Previous page");
        finish_drc(&mut h);
    }
    assert_eq!(h.get_all_by_label_contains("Track width ·").count(), 3);
    h.state_mut().keymap.bind(crate::keymap::BOARD_NEXT_FINDING, "F8", true).unwrap();
    h.state_mut().keymap.bind(crate::keymap::BOARD_PREVIOUS_FINDING, "Shift+F8", true).unwrap();
    for keys in [false, true] {
        for (back, indices) in [(false, [0, 1, 2, 3, 4, 0]), (true, [4, 3, 2, 1, 0, 4])] {
            for index in indices {
                click(&mut h, "Collapse all");
                for row in &h.state().views.active.board.drc.report().unwrap().violations {
                    let text = format!("{} · {}", crate::board_drc::label(row.kind), row.message);
                    assert!(h.query_all_by_label(&text).next().is_none(), "{text} still listed before {index}: keys={keys}, back={back}");
                }
                if keys {
                    h.key_press_modifiers(if back { egui::Modifiers::SHIFT } else { egui::Modifiers::NONE }, Key::F8);
                    h.run();
                } else {
                    click(&mut h, if back { "Previous" } else { "Next" });
                }
                // A reverse wrap follows both cursors, with one completion per page.
                for _ in 0..2 {
                    finish_drc(&mut h);
                }
                // Arriving from another page selects and reveals the row after the checker's
                // last frame. Let the dock settle before measuring the next click.
                h.run();
                let drc = &h.state().views.active.board.drc;
                assert_eq!(drc.focused(), Some(index), "keys={keys}, back={back}");
                let report = drc.report().unwrap();
                let row = &report.violations[index - report.offset];
                let text = format!("{} · {}", crate::board_drc::label(row.kind), row.message);
                assert!(h.query_all_by_label(&text).next().is_some(), "missing {index}");
                if index == 2 {
                    assert!(h.query_by_label_contains("Unconnected · Unrouted connection").is_none());
                }
            }
        }
    }
}

/// The largest clear area extends below this short right dock. Its moving bottom edge
/// must change the area available to Fit without undoing the user's pan or zoom.
#[test]
fn drc_groups_keep_the_board_camera_when_the_dock_shrinks() {
    let mut h = routable();
    h.set_size(egui::vec2(700., 1160.));
    let app = h.state_mut();
    app.browser.open = false;
    app.views.active.board.layers_panel_hidden = true;
    app.views.active.board.properties_panel_hidden = true;
    app.views.active.board.drc.panel.set_position(pcbcraft_chrome::workspace::panels::Position::Right, None);
    app.run_drc();
    finish_drc(&mut h);
    h.key_press(Key::F3);
    h.run();
    let camera = &mut h.state_mut().views.active.camera;
    camera.zoom_step(-2);
    camera.center_on(Point { x_nm: 60_000_000, y_nm: 60_000_000 });
    h.run();
    let panned = h.state().views.active.camera.saved_state();
    let heading = "Unconnected · Error · 1 match";
    for control in [heading, heading, "Collapse all", "Expand all"] {
        let previous = h.state().views.active.board.drc.uncovered;
        click(&mut h, control);
        let view = &h.state().views.active;
        assert_eq!(view.board.drc.focused(), Some(0));
        assert_ne!(view.board.drc.uncovered, previous, "{control}: expected a change in clear area");
        assert_eq!(view.camera.saved_state(), panned, "{control}");
    }
}

/// A 60 Hz frame is shorter than either scroll animation. Start with the card at its
/// bottom and check the complete row against both the list and the containing card.
#[test]
fn drc_groups_reveal_from_the_bottom_of_a_short_strip_at_60_hz() {
    let mut h = Harness::builder()
        .with_step_dt(1. / 60.)
        .with_max_steps(64)
        .with_size(egui::vec2(1400., 900.))
        .build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), PcbApp::default());
    h.run();
    h.state_mut().preferences.panel_style = pcbcraft_chrome::workspace::PanelStyle::Compact;
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let revision = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
    let layer = layer_named(&h, "Top");
    for i in 0..6 {
        let points = [20_000_000, 25_000_000].map(|y_nm| Point { x_nm: 10_000_000 + i * 2_000_000, y_nm });
        let revision = h.state().session.revision();
        h.state_mut().run(engine::ADD_TRACKS, &json!({"layer":layer,"width_nm":50_000+i*1000,"points":points,"expected_revision":revision}));
    }
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h.set_size(egui::vec2(620., 580.));
    h.state_mut().run_drc();
    finish_drc(&mut h);
    h.run();
    let height = h.state().views.active.board.drc.canvas.height();
    h.set_size(egui::vec2(620., 580. + 380. - height));
    h.run();
    let card = h.state().views.active.board.drc.rect;
    assert!((card.height() - 228.).abs() < 2., "{card:?}");
    let next_top = h.get_by_label("Next").rect().top();
    click(&mut h, "Finding filters");
    for (modifiers, index) in [(Modifiers::NONE, 0), (Modifiers::SHIFT, 6), (Modifiers::SHIFT, 5)] {
        click(&mut h, "Collapse all");
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Kind").scroll_to_me();
        h.run();
        assert!(h.get_by_label("Next").rect().top() < next_top - 10., "expected scrolled-down card");
        h.key_press_modifiers(modifiers, Key::F3);
        h.run();
        let drc = &h.state().views.active.board.drc;
        assert_eq!(drc.focused(), Some(index));
        let row = &drc.report().unwrap().violations[index];
        let text = format!("{} · {}", crate::board_drc::label(row.kind), row.message);
        let rect = h.get_by_label(&text).rect();
        assert!(card.contains_rect(rect), "{text}: {rect:?} outside {card:?}");
        assert!(
            h.output().shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(label) if label.galley.text() == text && shape.clip_rect.contains_rect(rect))
            }),
            "{text}: {rect:?} clipped inside the list"
        );
    }
}

#[test]
fn drc_groups_fit_wide_lower_and_explicit_panels() {
    let mut h = routable();
    h.state_mut().preferences.panel_style = pcbcraft_chrome::workspace::PanelStyle::Compact;
    h.state_mut().preferences.panel_placement = crate::preferences::PanelPlacement::FocusedPane;
    h.state_mut().run_drc();
    finish_drc(&mut h);
    let title = "Unconnected · Error · 1 match";
    let check = |h: &mut Harness<'_, PcbApp>| {
        let rect = h.state().views.active.board.drc.rect;
        assert!(painted_visible_texts(h, rect).iter().any(|text| text == title));
        click(h, "Collapse all");
        assert!(h.query_by_label_contains("Unconnected · Unrouted connection").is_none());
        click(h, title);
        assert!(h.query_by_label_contains("Unconnected · Unrouted connection").is_some());
    };
    check(&mut h);
    let owner = h.state().views.active.id();
    h.state_mut().views.open_at(owner, Some(pcbcraft_chrome::editor::DockSide::Right)).unwrap();
    h.state_mut().views.bind(owner);
    h.set_size(egui::vec2(1160., 940.));
    h.run();
    h.get_by_label("Resize DRC height").focus();
    h.run();
    h.key_press(Key::ArrowUp);
    h.run();
    check(&mut h);
    click(&mut h, "DRC position");
    click(&mut h, "Dock right");
    h.run();
    check(&mut h);
}

/// Stepping or rerunning into a folded via finding in a short, narrow panel when all 64
/// copper layers are hidden must keep the revealed row painted inside the card clip after
/// the multi-line hidden-layer cue settles, and a subsequent manual fold must stay closed.
#[test]
fn drc_short_panel_keeps_revealed_row_visible_after_focus_cues_and_rerun() {
    use pcbcraft_engine::board::setup::LayerPurpose;

    let mut h = harness();
    h.state_mut().preferences.panel_style = pcbcraft_chrome::workspace::PanelStyle::Compact;
    h.state_mut().preferences.panel_placement = crate::preferences::PanelPlacement::FocusedPane;
    h.state_mut().run("project.new", &json!({"create_board": true}));
    let revision = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 64, "expected_revision": revision}));
    assert_eq!(h.state().message, None);
    for i in 0..6_i64 {
        let revision = h.state().session.revision();
        h.state_mut().run(
            engine::ADD_VIA,
            &json!({
                "at": {"x_nm": 10_000_000 + i * 2_000_000, "y_nm": 10_000_000},
                "via_diameter_nm": 320_000 + i * 10_000,
                "via_drill_nm": 300_000,
                "expected_revision": revision
            }),
        );
        assert_eq!(h.state().message, None);
    }
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h.run();

    // Hide every copper layer so focusing any via produces a 64-layer wrapping cue taller
    // than the short, narrow DRC card viewport.
    let copper_ids: Vec<String> = {
        let board = h.state().session.project().unwrap().boards().next().unwrap();
        board.layers().into_iter().filter(|l| l.purpose == LayerPurpose::Copper).map(|l| l.id.to_string()).collect()
    };
    assert_eq!(copper_ids.len(), 64);
    h.state_mut().views.active.board.hidden_layers.extend(copper_ids);

    // Put the board view in a narrow split pane and a short window so the responsive lower
    // strip is both narrow and short.
    let owner = h.state().views.active.id();
    h.state_mut().views.open_at(owner, Some(pcbcraft_chrome::editor::DockSide::Right)).unwrap();
    h.state_mut().views.bind(owner);
    h.set_size(egui::vec2(800., 560.));
    h.run();

    h.state_mut().run_drc();
    finish_drc(&mut h);
    h.run();
    let canvas = h.state().views.active.board.drc.canvas;
    assert!(h.state().views.active.board.drc.lower_strip(canvas).is_some(), "expected narrow lower strip: {canvas:?}");

    let heading = "Annular ring · Error · 6 matches";
    let (first_text, last_index, last_text) = {
        let report = h.state().views.active.board.drc.report().unwrap();
        let rings: Vec<_> = report.violations.iter().enumerate().filter(|(_, v)| v.kind == engine::board::drc::Kind::AnnularRing).collect();
        assert_eq!(rings.len(), 6);
        let fmt = |v: &engine::board::drc::Violation| format!("{} · {}", crate::board_drc::label(v.kind), v.message);
        (fmt(rings[0].1), rings[5].0, fmt(rings[5].1))
    };
    assert_ne!(first_text, last_text);
    assert_eq!(h.state().views.active.board.drc.focused(), None);

    let fold_rings = |h: &mut Harness<'_, PcbApp>, context: &str| {
        h.get_by_label(heading).scroll_to_me();
        h.run();
        let drc_rect = h.state().views.active.board.drc.rect;
        let heading_rect = h.get_by_label(heading).rect();
        click(h, heading);
        assert!(
            h.query_by_label(&first_text).is_none(),
            "{context}: first via row still visible after folding (drc={drc_rect:?}, heading={heading_rect:?}, visible={:?})",
            painted_visible_texts(h, drc_rect)
        );
        assert!(h.query_by_label(&last_text).is_none(), "{context}: last via row still visible after folding");
    };
    let assert_row_painted = |h: &Harness<'_, PcbApp>, expected: &str, context: &str| {
        let drc_rect = h.state().views.active.board.drc.rect;
        assert!(drc_rect.height() < 260. && drc_rect.width() < 420., "{context}: expected short narrow card, got {drc_rect:?}");
        let hint_rect = h.get_by_label_contains("Finding includes objects on hidden layer(s): Top, Inner 1,").rect();
        assert!(
            hint_rect.height() > drc_rect.height() * 0.6,
            "{context}: expected tall wrapping hidden-layer cue ({hint_rect:?}) relative to card ({drc_rect:?})"
        );
        let visible = painted_visible_texts(h, drc_rect);
        assert!(visible.iter().any(|text| text == expected), "{context}: {expected:?} not painted inside {drc_rect:?}; visible={visible:?}");
    };

    // 1. From no focus with the group folded, step forward to the first via finding.
    fold_rings(&mut h, "initial fold");
    h.key_press(Key::F3);
    h.run();
    assert_eq!(h.state().views.active.board.drc.focused(), Some(0));
    assert_row_painted(&h, &first_text, "step from no focus");

    // 2. Step backward to No outline (clears the hidden-layer cue), fold Annular ring, then
    //    step backward into the 6th via finding so both inner and outer scroll areas settle.
    h.key_press_modifiers(egui::Modifiers::SHIFT, Key::F3);
    h.run();
    assert!(h.query_by_label_contains("hidden layer(s)").is_none());
    fold_rings(&mut h, "fold before deep step");
    h.key_press_modifiers(egui::Modifiers::SHIFT, Key::F3);
    h.run();
    assert_eq!(h.state().views.active.board.drc.focused(), Some(last_index));
    assert_row_painted(&h, &last_text, "step backward into deep via");

    // 3. A subsequent manual fold stays closed across later frames without losing focus.
    fold_rings(&mut h, "manual fold after navigation");
    for _ in 0..4 {
        h.step();
    }
    assert_eq!(h.state().views.active.board.drc.focused(), Some(last_index));
    assert!(h.query_by_label(&last_text).is_none(), "manual fold must stay closed after navigation");

    // 4. Rerun while still folded restores the 6th via bookmark, unfolds it, and keeps the
    //    revealed row painted inside the clip after the 64-layer cue reappears.
    h.state_mut().run_drc();
    finish_drc(&mut h);
    h.run();
    assert_eq!(h.state().views.active.board.drc.focused(), Some(last_index));
    assert_row_painted(&h, &last_text, "rerun restoration");

    // 5. Folding manually after rerun also stays closed across later frames.
    fold_rings(&mut h, "manual fold after rerun");
    for _ in 0..4 {
        h.step();
    }
    assert_eq!(h.state().views.active.board.drc.focused(), Some(last_index));
    assert!(h.query_by_label(&last_text).is_none(), "manual fold must stay closed after rerun");
}

/// Folding with keyboard focus on a group disclosure or bulk fold button must allow
/// configured finding-stepping shortcuts (desktop F3/Shift+F3 and browser/remapped
/// F8/Shift+F8) in both directions without any intervening click or focus release, while
/// retaining Enter/Space activation and all text-entry, popup, modal, view, non-finding
/// shortcut, and pending-work guards.
#[test]
fn drc_keyboard_fold_focus_allows_only_finding_shortcuts_and_keeps_guards() {
    use egui::accesskit::Role;

    let mut h = routable();
    let layer = layer_named(&h, "Top");
    for x_nm in [20_000_000, 30_000_000, 40_000_000] {
        let points = [20_000_000, 25_000_000].map(|y_nm| Point { x_nm, y_nm });
        let revision = h.state().session.revision();
        h.state_mut().run(engine::ADD_TRACKS, &json!({"layer":layer,"width_nm":50_000,"points":points,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
    }
    h.run();
    h.state_mut().views.active.board.drc.page_limit = Some(2);
    h.state_mut().run_drc();
    finish_drc(&mut h);

    let first_heading = "Track width · Error · 2 on this page of 3 matches";
    let row_text = |h: &Harness<'_, PcbApp>, index: usize| {
        let report = h.state().views.active.board.drc.report().unwrap();
        let row = &report.violations[index - report.offset];
        format!("{} · {}", crate::board_drc::label(row.kind), row.message)
    };
    let row0 = row_text(&h, 0);

    // 1. Focus the group disclosure with the keyboard and fold it with Space, then step
    //    forward with F3 without any pointer click or focus release.
    h.get_by_role_and_label(Role::DisclosureTriangle, first_heading).focus();
    h.run();
    assert!(h.get_by_label(first_heading).is_focused());
    assert!(h.ctx.egui_wants_keyboard_input());
    h.key_press(Key::Space);
    h.run();
    assert!(h.query_all_by_label(&row0).next().is_none(), "Space folds the focused group");
    assert!(h.get_by_label(first_heading).is_focused());
    assert!(h.ctx.egui_wants_keyboard_input());

    h.key_press(Key::F3);
    h.run();
    assert_eq!(h.state().views.active.board.drc.focused(), Some(0));
    assert_eq!(h.state().views.active.board.tracks.selected.len(), 1);
    assert_eq!(h.query_all_by_label(&row0).count(), 2, "F3 unfolds and reveals target row");
    assert!(h.get_by_label(first_heading).is_focused());

    // 2. Enter still activates the focused disclosure to fold it again, then Shift+F3 steps
    //    backwards (wrapping across pages) without any intervening click or focus release.
    h.key_press(Key::Enter);
    h.run();
    assert!(h.query_all_by_label(&row0).next().is_none(), "Enter folds the focused group");
    assert_eq!(h.state().views.active.board.drc.focused(), Some(0));
    assert!(h.get_by_label(first_heading).is_focused());

    h.key_press_modifiers(egui::Modifiers::SHIFT, Key::F3);
    h.run();
    for _ in 0..2 {
        finish_drc(&mut h);
    }
    assert_eq!(h.state().views.active.board.drc.focused(), Some(4));
    assert!(h.query_by_label_contains("No outline · The board").is_some());

    // Step forward from Page 3 to wrap back to Page 1 (vanished Page-1 heading focus must not block F3).
    h.key_press(Key::F3);
    h.run();
    finish_drc(&mut h);
    assert_eq!(h.state().views.active.board.drc.focused(), Some(0));
    assert_eq!(h.state().views.active.board.tracks.selected.len(), 1);
    assert_eq!(h.query_all_by_label(&row0).count(), 2);

    // 3. Keyboard focus on bulk Collapse all / Expand all works with remapped browser chords
    //    (F8 / Shift+F8) in both directions across pages and wrap, without any pointer click.
    h.state_mut().keymap.bind(crate::keymap::BOARD_NEXT_FINDING, "F8", true).unwrap();
    h.state_mut().keymap.bind(crate::keymap::BOARD_PREVIOUS_FINDING, "Shift+F8", true).unwrap();
    h.get_by_label("Collapse all").focus();
    h.run();
    assert!(h.get_by_label("Collapse all").is_focused());
    assert!(h.ctx.egui_wants_keyboard_input());
    for (back, expected) in [(false, [1, 2, 3, 4, 0]), (true, [4, 3, 2, 1, 0])] {
        for index in expected {
            // Alternate Space and Enter to fold via the still-focused Collapse all button.
            h.key_press(if index % 2 == 0 { Key::Space } else { Key::Enter });
            h.run();
            assert!(h.get_by_label("Collapse all").is_focused(), "Collapse all keeps focus: back={back} index={index}");
            assert!(h.ctx.egui_wants_keyboard_input());
            h.key_press_modifiers(if back { egui::Modifiers::SHIFT } else { egui::Modifiers::NONE }, Key::F8);
            h.run();
            for _ in 0..2 {
                finish_drc(&mut h);
            }
            assert_eq!(h.state().views.active.board.drc.focused(), Some(index), "back={back}");
            let target_text = row_text(&h, index);
            assert!(h.query_all_by_label(&target_text).next().is_some(), "missing revealed row {index}");
        }
    }

    // Expand all focused with Space also allows immediate F8 stepping.
    h.get_by_label("Expand all").focus();
    h.run();
    h.key_press(Key::Space);
    h.run();
    assert!(h.get_by_label("Expand all").is_focused());
    h.key_press(Key::F8);
    h.run();
    assert_eq!(h.state().views.active.board.drc.focused(), Some(1));

    // 4. Only configured finding commands bypass fold-control focus: unrelated board shortcuts
    //    (Delete, Route track, Move) stay blocked while the heading owns keyboard focus.
    h.get_by_role_and_label(Role::DisclosureTriangle, first_heading).focus();
    h.run();
    assert!(h.get_by_label(first_heading).is_focused());
    let revision = h.state().session.revision();
    assert_eq!(h.state().views.active.board.tracks.selected.len(), 1);
    h.key_press(Key::Delete);
    h.run();
    assert_eq!(h.state().session.revision(), revision, "Delete must not run while a DRC heading has focus");
    assert_eq!(h.state().views.active.board.tracks.selected.len(), 1);
    assert!(h.get_by_label(first_heading).is_focused());
    h.key_press(Key::X);
    h.run();
    assert!(!h.state().views.active.board.tracks.tool, "Route track must not start while a DRC heading has focus");
    assert!(h.get_by_label(first_heading).is_focused());
    h.key_press(Key::M);
    h.run();
    assert!(!h.state().views.active.board.move_requested, "Move must not start while a DRC heading has focus");
    assert!(h.get_by_label(first_heading).is_focused());

    // 5. Even if Next finding is rebound to Space, native Space activation wins on the focused heading.
    h.state_mut().keymap.bind(crate::keymap::BOARD_NEXT_FINDING, "Space", true).unwrap();
    let before_space = h.state().views.active.board.drc.focused();
    h.key_press(Key::Space);
    h.run();
    assert_eq!(h.state().views.active.board.drc.focused(), before_space, "Space must toggle the disclosure, not step");
    assert!(h.query_all_by_label(&row0).next().is_none());
    h.state_mut().keymap.bind(crate::keymap::BOARD_NEXT_FINDING, "F8", true).unwrap();

    // 6. Popup, modal/dialog, text-entry, inactive-view, and pending-work guards stay enforced.
    let popup = egui::Id::unique("drc_fold_focus_popup_guard");
    egui::Popup::open_id(&h.ctx, popup);
    h.key_press(Key::F8);
    h.run();
    assert_eq!(h.state().views.active.board.drc.focused(), before_space, "open popup blocks F8");
    egui::Popup::close_id(&h.ctx, popup);
    h.run();

    // Modal dialog (Waive) blocks F8 even if a DRC control was focused beforehand.
    h.state_mut().open_waive(1);
    h.run();
    assert!(!matches!(h.state().dialog, Dialog::None));
    h.key_press(Key::F8);
    h.run();
    assert_eq!(h.state().views.active.board.drc.focused(), before_space, "modal dialog blocks F8");
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));

    // Text-entry guard: Net field keeps F8 blocked.
    h.get_by_role_and_label(Role::TextInput, "Net").focus();
    h.run();
    assert!(h.ctx.text_edit_focused());
    h.key_press(Key::F8);
    h.run();
    assert_eq!(h.state().views.active.board.drc.focused(), before_space, "text entry blocks F8");

    // Inactive view guard: a second board view cannot step via the first view's focused
    // heading or via an inactive-view shortcut call.
    let owner = h.state().views.active.id();
    click(&mut h, "Choose workspace");
    click(&mut h, "Open PCB Layout beside current view");
    let peer = h.state().views.hosts[&h.state().views.host].layout.visible_views().into_iter().find(|&id| id != owner).unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().activate_editor(&ctx, peer);
    h.run();
    h.state_mut().run_drc();
    finish_drc(&mut h);
    assert_eq!(h.state().views.active.board.drc.focused(), None);

    h.state_mut().activate_editor(&ctx, owner);
    h.run();
    h.get_by_role_and_label(Role::DisclosureTriangle, first_heading).focus();
    h.run();
    assert!(h.get_by_label(first_heading).is_focused());
    let owner_heading_id = ctx.memory(|memory| memory.focused()).expect("owner heading focused");

    h.state_mut().activate_editor(&ctx, peer);
    assert!(!h.state().views.active.board.drc.has_fold_control_focus(&ctx), "peer must not accept owner's focused heading");
    ctx.run_ui(
        egui::RawInput {
            focused: true,
            events: vec![egui::Event::Key { key: Key::F8, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }],
            ..Default::default()
        },
        |ui| {
            let ctx = ui.ctx().clone();
            ctx.memory_mut(|memory| memory.request_focus(owner_heading_id));
            h.state_mut().shortcuts(&ctx, false, peer);
            h.state_mut().shortcuts(&ctx, false, owner);
        },
    )
    .textures_delta
    .clear();
    assert_eq!(h.state().views.active.board.drc.focused(), None, "peer must not step while owner's heading owns focus");

    // Pending-work guard: while a DRC check is running, F8 does not step or clear
    // restoration even with fold focus.
    h.state_mut().activate_editor(&ctx, owner);
    h.run();
    h.get_by_label("Collapse all").focus();
    h.run();
    h.state_mut().run_drc();
    assert!(h.state().views.active.board.drc.pending());
    h.key_press(Key::F8);
    h.step();
    assert_eq!(h.state().views.active.board.drc.focused(), None, "pending DRC blocks F8");
    finish_drc(&mut h);
    assert_eq!(h.state().views.active.board.drc.focused(), before_space, "pending F8 must not override rerun restore");
}

#[test]
fn drc_groups_absent_on_clean_board() {
    let mut h = routable_connected("resistor-0402", 10_160_000, &[], 2);
    let layer = layer_named(&h, "Board Outline");
    let revision = h.state().session.revision();
    let points = [(-10, -10), (30, -10), (30, 10), (-10, 10)].map(|(x, y)| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 });
    h.state_mut().run(engine::ADD_DRAWING, &json!({"layer":layer,"points":points,"closed":true,"expected_revision":revision}));
    h.run();
    h.state_mut().run_drc();
    finish_drc(&mut h);
    assert!(h.state().views.active.board.drc.report().unwrap().review.overall.passed);
    assert!(h.query_by_label("0 matching of 0 total").is_some());
    assert!(h.query_by_label("Expand all").is_none() && h.query_by_label("Collapse all").is_none());
}

/// Insert an earlier width error, then remove the selected one. A rerun must
/// relocate by object identity before considering any replacement row.
#[test]
fn drc_rerun_relocates_and_replaces_stale_selection() {
    let mut h = routable();
    let layer = layer_named(&h, "Top");
    let add = |h: &mut Harness<'_, PcbApp>, x_nm| {
        let points = [20_000_000, 25_000_000].map(|y_nm| Point { x_nm, y_nm });
        let revision = h.state().session.revision();
        h.state_mut().run(engine::ADD_TRACKS, &json!({"layer":layer,"width_nm":50_000,"points":points,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
        h.run();
    };
    add(&mut h, 40_000_000);
    h.state_mut().run_drc();
    finish_drc(&mut h);
    click_drc_row(&mut h, engine::board::drc::Kind::TrackWidth);
    h.run();
    click(&mut h, "Collapse all");
    let selected = h.state().views.active.board.tracks.selected.clone();
    assert_eq!(selected.len(), 1);
    let index = h.state().views.active.board.drc.focused().unwrap();
    add(&mut h, 30_000_000);
    assert!(h.state().views.active.board.drc.report().is_none());
    h.state_mut().run_drc();
    finish_drc(&mut h);
    assert_eq!(h.state().views.active.board.drc.focused(), Some(index + 1));
    assert_eq!(h.get_all_by_label_contains("Track width ·").count(), 3);
    assert!(h.query_by_label_contains("Unconnected · Unrouted connection").is_none());
    assert_eq!(h.state().views.active.board.tracks.selected, selected);
    // Select the just-inserted predecessor, then undo that insertion.
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::F3);
    h.run();
    assert_eq!(h.state().views.active.board.drc.focused(), Some(index));
    click(&mut h, "Collapse all");
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    h.state_mut().run_drc();
    finish_drc(&mut h);
    assert_eq!(h.state().views.active.board.drc.focused(), Some(0));
    assert_eq!(h.get_all_by_label_contains("Track width ·").count(), 2);
}

#[test]
fn drc_blank_net_does_not_block_recovery_after_edit_and_close() {
    use egui::accesskit::Role;
    let mut h = routable();
    h.state_mut().run_drc();
    finish_drc(&mut h);
    h.get_by_role_and_label(Role::TextInput, "Net").click();
    h.run();
    h.get_by_role_and_label(Role::TextInput, "Net").type_text("   ");
    h.run();
    assert!(h.query_by_label_contains("Enter a nonblank net").is_some());
    assert!(h.query_by_label("Add net").is_none());
    let layer = layer_named(&h, "Top");
    let revision = h.state().session.revision();
    let points = [20_000_000, 25_000_000].map(|y_nm| Point { x_nm: 40_000_000, y_nm });
    h.state_mut().run(engine::ADD_TRACKS, &json!({"layer":layer,"width_nm":50_000,"points":points,"expected_revision":revision}));
    h.run();
    assert!(h.state().views.active.board.drc.report().is_none());
    assert!(h.query_by_label("Clear filters").is_some());
    assert!(h.query_by_label_contains("Enter a nonblank net").is_some());
    click(&mut h, "Close");
    h.state_mut().run_drc();
    finish_drc(&mut h);
    assert!(!h.state().views.active.board.drc.report().unwrap().review.filter.active());
    assert!(h.query_by_label_contains("Enter a nonblank net").is_none());
}

/// The same two clearances survive the command and card filters, in both directions.
#[test]
fn drc_kind_filter_and_keyboard_step_use_the_visible_rows() {
    use egui::accesskit::Role;
    let mut h = routable_named("resistor-0402", 10_160_000, &["1", "2"], 2, Some("N1"));
    let layer = layer_named(&h, "Top");
    for x_nm in [0, 10_160_000] {
        let revision = h.state().session.revision();
        let points = [-2_000_000, 2_000_000].map(|y_nm| Point { x_nm, y_nm });
        h.state_mut().run(engine::ADD_TRACKS, &json!({"layer":layer,"width_nm":100_000,"points":points,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
    }
    let revision = h.state().session.revision();
    let expected = h.state().session.check_design(&json!({"severities":["error"],"kinds":["clearance"],"nets":["N1"]})).unwrap();
    assert!(expected["overall"]["errors"].as_u64().unwrap() >= 2);
    assert!(expected["overall"]["warnings"].as_u64().unwrap() > 0);
    assert_eq!(expected["total"], 2);
    h.run();
    click(&mut h, "Analyze");
    click(&mut h, "Run design rules check");
    finish_drc(&mut h);
    click(&mut h, "Finding filters");
    click(&mut h, "Error");
    h.get_by_role_and_label(Role::ComboBox, "Kind").click();
    h.run();
    click(&mut h, "Clearance");
    h.get_by_role_and_label(Role::TextInput, "Net").click();
    h.run();
    h.get_by_role_and_label(Role::TextInput, "Net").type_text("N1");
    h.run();
    click(&mut h, "Apply filters");
    finish_drc(&mut h);
    let report = |h: &Harness<'_, PcbApp>| json!(h.state().views.active.board.drc.report().unwrap());
    assert_eq!(report(&h), expected);
    assert!(h.query_by_label("Clearance · Error · 2 matches").is_some());
    assert_eq!(h.get_all_by_label_contains("Clearance · ").filter(|n| n.accesskit_node().role() != Role::DisclosureTriangle).count(), 2);
    let board = h.state().views.active.board.target;
    for (modifiers, index) in [(egui::Modifiers::NONE, 0), (egui::Modifiers::NONE, 1), (egui::Modifiers::SHIFT, 0), (egui::Modifiers::SHIFT, 1)] {
        h.key_press_modifiers(modifiers, egui::Key::F3);
        h.run();
        assert_eq!(h.state().views.active.board.drc.markers(board, &h.state().session).iter().position(|(_, focused)| *focused), Some(index));
        assert_eq!(h.state().views.active.board.tracks.selected.len(), 1);
        assert!(h.query_by_label_contains(&format!("{} of 2", index + 1)).is_some());
    }
    h.state_mut().keymap.bind(crate::keymap::BOARD_NEXT_FINDING, "F8", true).unwrap();
    h.key_press(egui::Key::F3);
    h.run();
    assert!(h.query_by_label("2 of 2").is_some());
    h.key_press(egui::Key::F8);
    h.run();
    assert!(h.query_by_label("1 of 2").is_some());
    click(&mut h, "Run again");
    finish_drc(&mut h);
    assert_eq!(report(&h), expected);
    assert_eq!(h.state().views.active.board.drc.focused(), Some(0));
    let width = h.state().views.active.board.drc.rect.width();
    click(&mut h, "Collapse DRC");
    click(&mut h, "Expand DRC");
    assert_eq!(report(&h), expected);
    assert_eq!(h.state().views.active.board.drc.focused(), Some(0));
    assert_eq!(h.state().views.active.board.drc.rect.width(), width);
    click(&mut h, "Collapse all");
    click(&mut h, "Collapse Properties");
    h.get_by_role_and_label(Role::TextInput, "Net").scroll_to_me();
    h.run();
    h.get_by_role_and_label(Role::TextInput, "Net").focus();
    h.run();
    h.get_by_role_and_label(Role::TextInput, "Net").type_text("missing");
    h.run();
    click(&mut h, "Apply filters");
    finish_drc(&mut h);
    assert_eq!(report(&h)["total"], 0);
    assert_eq!(report(&h)["violations"], json!([]));
    assert_eq!(report(&h)["overall"], expected["overall"]);
    assert!(h.query_by_label("Expand all").is_none() && h.query_by_label("Collapse all").is_none());
    assert!(h.query_by_label_contains("Clearance · Error").is_none());
    assert!(h.query_by_label_contains("0 matching of").is_some());
    assert!(h.query_by_label_contains("Not passed ·").is_some());
    h.state_mut().preferences.panel_placement = crate::preferences::PanelPlacement::FocusedPane;
    let view = h.state().views.active.id();
    h.state_mut().views.open_at(view, Some(pcbcraft_chrome::editor::DockSide::Right)).unwrap();
    h.state_mut().views.bind(view);
    h.set_size(egui::vec2(1160., 580.));
    h.run();
    let lower = h.state().views.active.board.drc.rect;
    assert!(lower.width() > 400. && lower.height() < 320.);
    h.get_by_label("Details").scroll_to_me();
    h.run();
    click(&mut h, "Details");
    assert!(h.query_by_label_contains("Overall: ").is_some());
    h.get_by_label_contains("0 matching of").scroll_to_me();
    h.run();
    let summary = format!("Not passed · incomplete · 0 matches · {} total", expected["overall"]["total"]);
    assert!(h.output().shapes.iter().any(|shape| match &shape.shape {
        egui::Shape::Text(text) if text.galley.text().starts_with(&summary) => {
            let label = egui::Rect::from_min_size(text.pos, text.galley.size());
            !text.galley.elided && shape.clip_rect.contains_rect(label) && lower.contains_rect(label)
        }
        _ => false,
    }));
    h.get_by_label("Clear filters").scroll_to_me();
    h.run();
    click(&mut h, "Clear filters");
    finish_drc(&mut h);
    assert_eq!(report(&h)["total"], expected["overall"]["total"]);
    assert_eq!(h.get_all_by_label_contains("Clearance · ").count(), 1, "the filter did not reset the fold");
    assert_eq!(h.state().session.revision(), revision);
}

/// Painted non-elided text shapes that lie completely inside `bounds` and their own clip rect.
fn painted_visible_texts(h: &Harness<'_, PcbApp>, bounds: egui::Rect) -> Vec<String> {
    h.output()
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => {
                let label = egui::Rect::from_min_size(text.pos, text.galley.size());
                (!text.galley.elided && shape.clip_rect.contains_rect(label) && bounds.contains_rect(label)).then(|| text.galley.text().to_owned())
            }
            _ => None,
        })
        .collect()
}

/// On a failing, incomplete board with a zero-match filter, canceling an unchanged rerun and
/// collapsing DRC keeps the retained verdict, incomplete indicator, overall totals and zero
/// matches visibly painted inside the collapsed DRC card; editing the board drops stale counts.
#[test]
fn drc_collapsed_zero_match_cancel_and_edit_keep_truthful_status() {
    use egui::accesskit::Role;
    let mut h = routable_named("resistor-0402", 10_160_000, &["1", "2"], 2, Some("N1"));
    let layer = layer_named(&h, "Top");
    for x_nm in [0, 10_160_000] {
        let revision = h.state().session.revision();
        let points = [-2_000_000, 2_000_000].map(|y_nm| Point { x_nm, y_nm });
        h.state_mut().run(engine::ADD_TRACKS, &json!({"layer":layer,"width_nm":100_000,"points":points,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
    }
    h.run();
    click(&mut h, "Analyze");
    click(&mut h, "Run design rules check");
    finish_drc(&mut h);
    click(&mut h, "Finding filters");
    h.get_by_role_and_label(Role::TextInput, "Net").click();
    h.run();
    h.get_by_role_and_label(Role::TextInput, "Net").type_text("missing");
    h.run();
    click(&mut h, "Apply filters");
    finish_drc(&mut h);

    let report = h.state().views.active.board.drc.report().expect("expected zero-match report");
    assert_eq!(report.total, 0);
    assert!(!report.review.overall.passed);
    assert!(report.review.overall.warnings > 0);
    let total = report.review.overall.total;
    let count_marker = format!("0/{total}");
    let full_marker = format!("0 matches · {total} total");

    let target = h.state().views.active.board.target.expect("expected active board target");
    {
        let app = h.state_mut();
        app.views.active.board.drc.run(&app.session, target).unwrap();
        app.views.active.board.drc.cancel();
    }
    h.run();
    click(&mut h, "Collapse DRC");
    let card = h.state().views.active.board.drc.rect;
    let painted = painted_visible_texts(&h, card);
    assert!(
        painted
            .iter()
            .any(|text| text.contains("Check canceled · Not passed · incomplete") && (text.contains(&full_marker) || text.contains(&count_marker))),
        "collapsed DRC card must paint retained verdict, incomplete indicator, matches and total after cancel: {painted:?}"
    );

    // Editing the board invalidates the retained report so stale counts disappear immediately.
    let revision = h.state().session.revision();
    let extra = [Point { x_nm: 4_000_000, y_nm: -2_000_000 }, Point { x_nm: 4_000_000, y_nm: 2_000_000 }];
    h.state_mut().run(engine::ADD_TRACKS, &json!({"layer":layer,"width_nm":100_000,"points":extra,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
    let card = h.state().views.active.board.drc.rect;
    let painted = painted_visible_texts(&h, card);
    assert!(
        painted.iter().all(|text| !text.contains("Not passed") && !text.contains(&full_marker) && !text.contains(&count_marker)),
        "stale counts must disappear immediately after edit: {painted:?}"
    );
    assert!(
        painted.iter().any(|text| text.contains("This check is out of date")),
        "collapsed DRC card must show stale indication after edit: {painted:?}"
    );
}

/// On a narrow window with a failing, incomplete board filtered to zero matches, the collapsed
/// DRC strip keeps non-elided painted verdict, incomplete indication and match/overall counts
/// visible even while a competing paste prompt or app error occupies the status bar, and drops
/// stale counts as soon as the board changes.
#[test]
fn drc_collapsed_narrow_zero_match_stays_painted_with_paste_prompt_and_app_error() {
    use egui::accesskit::Role;
    let mut h = routable_named("resistor-0402", 10_160_000, &["1", "2"], 2, Some("N1"));
    let layer = layer_named(&h, "Top");
    for x_nm in [0, 10_160_000] {
        let revision = h.state().session.revision();
        let points = [-2_000_000, 2_000_000].map(|y_nm| Point { x_nm, y_nm });
        h.state_mut().run(engine::ADD_TRACKS, &json!({"layer":layer,"width_nm":100_000,"points":points,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
    }
    h.run();
    click(&mut h, "Analyze");
    click(&mut h, "Run design rules check");
    finish_drc(&mut h);
    click(&mut h, "Finding filters");
    h.get_by_role_and_label(Role::TextInput, "Net").click();
    h.run();
    h.get_by_role_and_label(Role::TextInput, "Net").type_text("missing");
    h.run();
    click(&mut h, "Apply filters");
    finish_drc(&mut h);

    let report = h.state().views.active.board.drc.report().expect("expected zero-match report");
    assert_eq!(report.total, 0);
    assert!(!report.review.overall.passed);
    assert!(report.review.overall.warnings > 0);
    let total = report.review.overall.total;
    let full_marker = format!("0 matches · {total} total");
    let compact_marker = format!("0/{total}");

    // Narrow the window into lower-strip mode and collapse DRC.
    h.set_size(egui::vec2(520., 600.));
    h.run();
    click(&mut h, "Collapse DRC");
    let canvas = h.state().views.active.board.drc.canvas;
    assert!(h.state().views.active.board.drc.lower_strip(canvas).is_some(), "expected narrow lower strip: {canvas:?}");

    let assert_collapsed_summary_painted = |h: &Harness<'_, PcbApp>, context: &str| {
        let card = h.state().views.active.board.drc.rect;
        let painted = painted_visible_texts(h, card);
        assert!(
            painted.iter().any(|text| text.contains("Not passed · incomplete") && (text.contains(&full_marker) || text.contains(&compact_marker))),
            "{context}: expected non-elided painted collapsed DRC summary inside {card:?}, got {painted:?}"
        );
    };

    assert_collapsed_summary_painted(&h, "collapsed narrow lower strip");

    // 1. Arm a board paste prompt so the status bar shows the paste prompt instead of DRC status.
    let track_id = tracks(&h)[0].id;
    h.state_mut().views.active.board.tracks.selected.insert(track_id);
    h.state_mut().duplicate_board_clipboard();
    h.run();
    assert!(h.state().views.active.board.clipboard.active(), "paste preview must be active");
    assert!(h.query_by_label_contains("Paste · Click to place").is_some(), "board paste prompt must remain preserved in the status bar");
    assert_collapsed_summary_painted(&h, "with active board paste prompt");

    // 2. Show a competing app error in the status bar while DRC stays collapsed.
    h.state_mut().message = Some("Competing board error".into());
    h.run();
    assert!(h.query_by_label_contains("Competing board error").is_some(), "app error must remain visible in the status bar");
    assert_collapsed_summary_painted(&h, "with competing app error");

    // 3. Cancel paste, clear the error, and edit the board: stale counts disappear immediately.
    h.state_mut().message = None;
    h.key_press(Key::Escape);
    h.run();
    let revision = h.state().session.revision();
    let extra = [Point { x_nm: 4_000_000, y_nm: -2_000_000 }, Point { x_nm: 4_000_000, y_nm: 2_000_000 }];
    h.state_mut().run(engine::ADD_TRACKS, &json!({"layer":layer,"width_nm":100_000,"points":extra,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
    let card = h.state().views.active.board.drc.rect;
    let painted = painted_visible_texts(&h, card);
    assert!(
        painted.iter().all(|text| !text.contains("Not passed") && !text.contains(&full_marker) && !text.contains(&compact_marker)),
        "stale counts must not remain painted after board edit: {painted:?}"
    );
    assert!(
        painted.iter().any(|text| text.contains("This check is out of date")),
        "stale indication must be painted inside collapsed DRC card: {painted:?}"
    );
}

/// The model point at each placed footprint's origin, by footprint ID.
fn footprint_origins(h: &Harness<'_, PcbApp>) -> Vec<(String, Point)> {
    let project = h.state().session.project().unwrap();
    project.boards().next().unwrap().footprints().map(|footprint| (footprint.id.to_owned(), footprint.position)).collect()
}

/// Whether a model point lies in the part of a view's canvas that floating cards leave clear.
fn camera_shows(camera: &crate::canvas_camera::Camera, at: Point) -> bool {
    camera.shows(egui::Rect::from_pos(camera.screen(at, egui::Rect::ZERO)))
}

/// Selecting a current finding selects its objects for editing and frames them in the view
/// that owns the results card; a split peer of the same board keeps its camera. Once an edit
/// makes the result out of date, the finding neither moves the camera nor changes the
/// selection. Nothing changes the project bytes, revision, unsaved state or undo history.
#[test]
fn drc_finding_selects_and_frames_its_objects_in_the_owning_view_only() {
    let mut h = routable();
    // Leave each split pane wide enough for the results card to float beside the canvas.
    h.set_size(egui::vec2(2000., 1000.));
    h.run();
    let pcb = h.state().views.active.id();
    click(&mut h, "Choose workspace");
    click(&mut h, "Open PCB Layout beside current view");
    let peer = h.state().views.hosts[&h.state().views.host].layout.visible_views().into_iter().find(|&id| id != pcb).unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().activate_editor(&ctx, pcb);
    h.run();
    click(&mut h, "Analyze");
    click(&mut h, "Run design rules check");
    finish_drc(&mut h);
    let footprints = footprint_origins(&h);
    assert_eq!(footprints.len(), 2);
    let far = Point { x_nm: 150_000_000, y_nm: 150_000_000 };
    h.state_mut().views.active.camera.center_on(far);
    h.run();
    assert!(footprints.iter().all(|(_, at)| !camera_shows(&h.state().views.active.camera, *at)), "start away from the finding");
    let peer_camera = |h: &Harness<'_, PcbApp>| {
        let camera = &h.state().views.view(peer).unwrap().camera;
        // Where the origin is drawn, not `center()`: that follows the clear area beside the cards,
        // which changes with the height of the Properties card while the camera stays put.
        (camera.screen(Point { x_nm: 0, y_nm: 0 }, egui::Rect::ZERO), camera.zoom())
    };
    let peer_before = peer_camera(&h);
    let state = |h: &Harness<'_, PcbApp>| {
        let app = h.state();
        (
            app.session.revision(),
            app.files.dirty(&app.session),
            app.session.available("edit.undo"),
            encode_documents(app.session.snapshot().unwrap()).unwrap(),
        )
    };
    let before = state(&h);

    h.get_all_by_label_contains("Unconnected · Unrouted connection").next().unwrap().click();
    h.run();
    let app = h.state();
    assert_eq!(app.views.active.id(), pcb);
    let ids: BTreeSet<String> = footprints.iter().map(|(id, _)| id.clone()).collect();
    assert_eq!(app.views.active.board.selection, ids, "the finding's pad owners are selected for editing");
    let camera = &app.views.active.camera;
    assert!(footprints.iter().all(|(_, at)| camera_shows(camera, *at)), "both objects are framed");
    assert!(camera.zoom() <= 8.0, "framing keeps Zoom to selection's limit: {}", camera.zoom());
    assert_eq!(peer_camera(&h), peer_before, "the split peer keeps its own camera");
    assert_eq!(state(&h), before, "selecting a finding edits nothing");

    add_track(&mut h, Point { x_nm: 2_540_000, y_nm: 2_540_000 }, Point { x_nm: 7_620_000, y_nm: 2_540_000 });
    assert!(h.state().views.active.board.drc.report().is_none());
    h.state_mut().views.active.camera.center_on(far);
    h.run();
    let camera = |h: &Harness<'_, PcbApp>| (h.state().views.active.camera.center(), h.state().views.active.camera.zoom());
    let (stale_camera, selection, stale_state) = (camera(&h), h.state().views.active.board.selection.clone(), state(&h));
    assert!(h.query_by_label_contains("Unconnected · Unrouted connection").is_none());
    let board = h.state().views.active.board.target.unwrap();
    h.state_mut().focus_drc_finding(footprints[0].1, board, 0);
    h.run();
    assert!(h.state().message.as_deref().is_some_and(|message| message.contains("out of date")), "{:?}", h.state().message);
    assert_eq!(camera(&h), stale_camera, "a stale finding does not navigate");
    assert_eq!(h.state().views.active.board.selection, selection);
    assert_eq!(state(&h), stale_state);
}

/// Keep a legal routed connection while accepting two independently named schematic nets.
/// Every fixture edit uses the same engine commands as the app and MCP.
fn shorted_routable<'a>() -> Harness<'a, PcbApp> {
    shorted_with_branch(false)
}

/// Short two nets, optionally adding a 400-segment branch to exercise compact paging.
fn shorted_with_branch<'a>(large: bool) -> Harness<'a, PcbApp> {
    let mut h = routable();
    let line = airwires(&h)[0].clone();
    let layer = layer_named(&h, "Top");
    let s = &mut h.state_mut().session;
    let board = line.from.terminal.board.board;
    if large {
        let start = line.from.position;
        for chunk in 0..2 {
            let points: Vec<_> = (0..=200)
                .map(|i| {
                    let step = chunk * 200 + i;
                    Point { x_nm: start.x_nm + (step % 2) * 500_000, y_nm: start.y_nm + step * 500_000 }
                })
                .collect();
            s.apply(engine::ADD_TRACKS, &json!({"board":board,"layer":layer,"width_nm":250_000,"points":points,"expected_revision":s.revision()}))
                .unwrap();
        }
        let points = [30_000_000, 35_000_000].map(|x_nm| Point { x_nm, y_nm: 20_000_000 });
        s.apply(engine::ADD_TRACKS, &json!({"board":board,"layer":layer,"width_nm":50_000,"points":points,"expected_revision":s.revision()}))
            .unwrap();
    }
    s.apply(
        pcbcraft_engine::ADD_TRACKS,
        &json!({"board":board,"layer":layer,"width_nm":250_000,
        "points":[line.from.position,line.to.position],"expected_revision":s.revision()}),
    )
    .unwrap();
    let terminals: Vec<_> =
        s.project().unwrap().symbols().iter().map(|symbol| s.project().unwrap().terminal_position(symbol.terminals()[0]).unwrap()).collect();
    for (index, at) in terminals.into_iter().enumerate() {
        s.apply(
            "schematic.place_net_label",
            &json!({"name":format!("INTENDED_{index}"),"style":"global","x_nm":at.x_nm,"y_nm":at.y_nm,
            "expected_revision":s.revision()}),
        )
        .unwrap();
    }
    let wire = s.project().unwrap().wires()[0].id();
    s.apply(pcbcraft_engine::DELETE_WIRE, &json!({"wire":wire,"expected_revision":s.revision()})).unwrap();
    s.apply(pcbcraft_engine::board::update::PREVIEW_UPDATE, &json!({"board":board,"expected_revision":s.revision()})).unwrap();
    let token = s.cached_board_update().unwrap().plan_token;
    s.apply(pcbcraft_engine::board::update::APPLY_UPDATE, &json!({"board":board,"plan_token":token,"expected_revision":s.revision()})).unwrap();
    h.run();
    h
}

/// A one-row page puts a large short directly on the card boundary without
/// requiring a thousand islands. Forward crossing and reverse wrap use its cursor.
#[test]
fn drc_large_island_crossing_and_reverse_wrap() {
    let mut h = shorted_with_branch(true);
    h.state_mut().views.active.board.drc.page_limit = Some(1);
    h.state_mut().run_drc();
    finish_drc(&mut h);
    click(&mut h, "Finding filters");
    click(&mut h, "Error");
    click(&mut h, "Apply filters");
    finish_drc(&mut h);
    let first = h.state().views.active.board.drc.report().unwrap();
    assert_eq!(first.total, 2);
    assert!(first.violations[0].items.len() >= 400);
    for (back, index) in [(false, 0), (false, 1), (false, 0), (true, 1)] {
        h.key_press_modifiers(if back { egui::Modifiers::SHIFT } else { egui::Modifiers::NONE }, egui::Key::F3);
        h.run();
        finish_drc(&mut h);
        let drc = &h.state().views.active.board.drc;
        assert_eq!(drc.report().unwrap().offset, index);
        assert_eq!(drc.focused(), Some(index));
    }
    h.state_mut().run_drc();
    for _ in 0..2 {
        finish_drc(&mut h);
    }
    assert_eq!(h.state().views.active.board.drc.focused(), Some(1));
}

/// Distinct lands can have identical rings. Keep the opposite land as pages shift and
/// its width changes, falling back to the surviving pad only when that land is removed.
#[test]
fn drc_rerun_retains_measured_land_across_one_row_pages_and_reorder() {
    use engine::board::definition::PadShape;
    use engine::board::padstack::{LandGeometry, SET_PAD_PROPERTIES};
    let mut h = routable_with("header-1x02-254");
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    let footprint = board.footprints().next().unwrap().id;
    let mut pad = board.pad_properties(&footprint, "1").unwrap().effective.clone();
    pad.shape = PadShape::Circle;
    pad.drill_nm = Some(850_000);
    pad.width_nm = 950_000;
    pad.height_nm = 950_000;
    let opposite = LandGeometry { width_nm: 950_000, height_nm: 1_050_000, rotation: 0, shape: PadShape::Rectangle, corner_radius_nm: 0 };
    pad.opposite_copper = Some(Box::new(opposite));
    let save = |h: &mut Harness<'_, PcbApp>, pad: &engine::board::definition::RectPad| {
        let revision = h.state().session.revision();
        h.state_mut().run(SET_PAD_PROPERTIES, &json!({"footprint":footprint,"pad":"1","properties":pad,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
        h.run();
    };
    save(&mut h, &pad);
    h.state_mut().views.active.board.drc.page_limit = Some(1);
    h.state_mut().run_drc();
    finish_drc(&mut h);
    let first = &h.state().views.active.board.drc.report().unwrap().violations[0];
    assert_eq!(first.kind, engine::board::drc::Kind::AnnularRing);
    assert_eq!(first.measure.unwrap().value, 50_000);
    assert_eq!(first.land_layer(), None);
    let bottom: Uuid = layer_named(&h, "Bottom").parse().unwrap();
    let items = first.items.clone();
    let at = first.at;
    let check = |h: &Harness<'_, PcbApp>, index, value, layer| {
        let drc = &h.state().views.active.board.drc;
        let page = drc.report().unwrap();
        assert_eq!((page.offset, drc.focused()), (index, Some(index)));
        let row = &page.violations[0];
        assert_eq!(row.kind, engine::board::drc::Kind::AnnularRing);
        assert_eq!(row.items, items);
        assert_eq!(row.at, at);
        assert_eq!(row.measure.unwrap().value, value);
        assert_eq!(row.land_layer(), layer);
        assert_eq!(row.measure.unwrap().layer, None);
    };
    for _ in 0..2 {
        h.key_press(Key::F3);
        h.run();
        finish_drc(&mut h);
    }
    check(&h, 1, 50_000, Some(bottom));
    let rerun = |h: &mut Harness<'_, PcbApp>| {
        h.state_mut().run_drc();
        for _ in 0..8 {
            finish_drc(h);
            if h.state().views.active.board.drc.focused().is_some() {
                return;
            }
        }
        panic!("restore did not focus a finding");
    };
    rerun(&mut h);
    check(&h, 1, 50_000, Some(bottom));
    let layer = layer_named(&h, "Top");
    let points = [30_000_000, 35_000_000].map(|x_nm| Point { x_nm, y_nm: 30_000_000 });
    let revision = h.state().session.revision();
    h.state_mut().run(engine::ADD_TRACKS, &json!({"layer":layer,"width_nm":50_000,"points":points,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
    rerun(&mut h);
    check(&h, 2, 50_000, Some(bottom));

    // The first row still has the old measurement, but it is the wrong land.
    pad.opposite_copper.as_mut().unwrap().width_nm = 950_020;
    save(&mut h, &pad);
    rerun(&mut h);
    check(&h, 2, 50_010, Some(bottom));
    rerun(&mut h);
    check(&h, 2, 50_010, Some(bottom));

    // Without an exact match, return from the last page to the surviving pad.
    pad.opposite_copper = None;
    pad.width_nm = 970_000;
    pad.height_nm = 970_000;
    save(&mut h, &pad);
    rerun(&mut h);
    check(&h, 1, 60_000, None);
}

/// A pad can be outside twice at its center, or have the same gap to a via on both faces.
/// Neither the wire row nor the filtered position distinguishes the two physical sources.
#[test]
fn drc_rerun_retains_tied_outline_and_clearance_lands() {
    use engine::board::definition::PadShape;
    use engine::board::drc::Kind;
    use engine::board::padstack::{LandGeometry, SET_PAD_PROPERTIES};
    for (kind, label) in [(Kind::OutsideBoard, "Outside board"), (Kind::Clearance, "Clearance")] {
        let mut h = routable_with("header-1x02-254");
        let board = h.state().session.project().unwrap().boards().next().unwrap();
        let owner = board.footprints().next().unwrap();
        let center = owner.pads.iter().find(|pad| pad.number == "1").unwrap().center;
        let footprint = owner.id;
        let item = format!("{footprint}:1");
        let mut pad = board.pad_properties(&footprint, "1").unwrap().effective.clone();
        pad.shape = PadShape::Circle;
        pad.drill_nm = Some(850_000);
        pad.width_nm = 950_000;
        pad.height_nm = 950_000;
        let (width_nm, height_nm, shape) =
            if kind == Kind::OutsideBoard { (970_000, 970_000, PadShape::Circle) } else { (950_000, 1_050_000, PadShape::Rectangle) };
        pad.opposite_copper = Some(Box::new(LandGeometry { width_nm, height_nm, rotation: 0, shape, corner_radius_nm: 0 }));
        let save = |h: &mut Harness<'_, PcbApp>, pad: &engine::board::definition::RectPad| {
            let revision = h.state().session.revision();
            h.state_mut().run(SET_PAD_PROPERTIES, &json!({"footprint":footprint,"pad":"1","properties":pad,"expected_revision":revision}));
            assert_eq!(h.state().message, None);
            h.run();
        };
        save(&mut h, &pad);
        let via = |h: &mut Harness<'_, PcbApp>, at: Point| {
            let revision = h.state().session.revision();
            h.state_mut().run(engine::ADD_VIA, &json!({"at":at,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":revision}));
            assert_eq!(h.state().message, None);
            h.run();
        };
        if kind == Kind::OutsideBoard {
            let layer = layer_named(&h, "Board Outline");
            let revision = h.state().session.revision();
            let points = [(30, 30), (40, 30), (40, 40), (30, 40)].map(|(x, y)| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 });
            h.state_mut().run(engine::ADD_DRAWING, &json!({"layer":layer,"points":points,"closed":true,"expected_revision":revision}));
            assert_eq!(h.state().message, None);
            h.run();
        } else {
            via(&mut h, Point { x_nm: center.x_nm - 875_000, ..center });
        }
        h.state_mut().views.active.board.drc.page_limit = Some(1);
        h.state_mut().run_drc();
        finish_drc(&mut h);
        click(&mut h, "Finding filters");
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Kind").click();
        h.run();
        click(&mut h, label);
        click(&mut h, "Apply filters");
        finish_drc(&mut h);
        let step = |h: &mut Harness<'_, PcbApp>| {
            h.key_press(Key::F3);
            h.run();
            finish_drc(h);
        };
        let total = h.state().views.active.board.drc.report().unwrap().total;
        for _ in 0..total {
            step(&mut h);
            if h.state().views.active.board.drc.report().unwrap().violations[0].items.contains(&item) {
                break;
            }
        }
        let first = h.state().views.active.board.drc.report().unwrap().violations[0].clone();
        assert!(first.items.contains(&item));
        step(&mut h);
        let page = h.state().views.active.board.drc.report().unwrap();
        let second = &page.violations[0];
        assert_eq!(second.kind, kind);
        assert_eq!(json!(first), json!(second));
        assert_ne!(first.land_layer(), second.land_layer());
        let selected = second.land_layer();
        let index = page.offset;
        let rerun = |h: &mut Harness<'_, PcbApp>, index, layer| {
            h.state_mut().run_drc();
            for _ in 0..total + 3 {
                finish_drc(h);
                if h.state().views.active.board.drc.focused().is_some() {
                    break;
                }
            }
            let drc = &h.state().views.active.board.drc;
            let page = drc.report().unwrap();
            assert_eq!((page.offset, drc.focused()), (index, Some(index)));
            assert_eq!(page.violations[0].items, first.items);
            assert_eq!(page.violations[0].land_layer(), layer);
        };
        rerun(&mut h, index, selected);
        via(&mut h, Point { x_nm: -30_000_000, y_nm: 0 });
        if kind == Kind::Clearance {
            via(&mut h, Point { x_nm: -29_300_000, y_nm: 0 });
        }
        rerun(&mut h, index + 1, selected);
        pad.opposite_copper = None;
        save(&mut h, &pad);
        rerun(&mut h, index, None);
    }
}

/// A pair of tracks can break several limits at the same place. Keep the selected rule,
/// not the first match, its saved slot, or the last-page fallback when the rules move.
#[test]
fn drc_rerun_retains_parallel_rule_across_one_row_pages_and_reorder() {
    use engine::board::rules::{ParallelLayers, ParallelRun, Values};
    let mut h = routable_two_nets();
    let class = classify_route(&mut h, "Quiet", json!({}));
    let pads = h.state().session.project().unwrap().boards().next().unwrap().footprints().next().unwrap().pads;
    for pad in pads {
        let from = pad.center;
        add_track(&mut h, from, Point { y_nm: from.y_nm + 30_000_000, ..from });
    }
    let board = h.state().views.active.board.target.unwrap().board;
    let selected = ParallelRun { classes: [Some(class), None], layers: ParallelLayers::Same, gap_nm: 2_000_000, length_nm: 20_000_000 };
    let short = ParallelRun { length_nm: 10_000_000, ..selected };
    let any = ParallelRun { classes: [None, None], ..selected };
    let other = ParallelRun { classes: [None, None], ..short };
    let save = |h: &mut Harness<'_, PcbApp>, runs: [ParallelRun; 4]| {
        let revision = h.state().session.revision();
        h.state_mut().run(engine::SET_RULES, &json!({"board":board,"rules":Values::default(),"parallel_runs":runs,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
        h.run();
    };
    save(&mut h, [short, selected, any, other]);
    h.state_mut().views.active.board.drc.page_limit = Some(1);
    h.state_mut().run_drc();
    finish_drc(&mut h);
    click(&mut h, "Finding filters");
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Kind").click();
    h.run();
    click(&mut h, "Parallel run");
    click(&mut h, "Apply filters");
    finish_drc(&mut h);
    for _ in 0..2 {
        h.key_press(Key::F3);
        h.run();
        finish_drc(&mut h);
    }
    let reversed = ParallelRun { classes: [None, Some(class)], ..selected };
    let check = |h: &Harness<'_, PcbApp>, index| {
        let drc = &h.state().views.active.board.drc;
        let page = drc.report().unwrap();
        assert_eq!((page.total, page.offset, drc.focused()), (4, index, Some(index)));
        assert_eq!(page.parallel_rule(&page.violations[0]), Some(reversed));
    };
    check(&h, 1);
    for index in [1, 2] {
        if index == 2 {
            save(&mut h, [any, short, reversed, other]);
        }
        h.state_mut().run_drc();
        for _ in 0..4 {
            finish_drc(&mut h);
        }
        check(&h, index);
    }
}

/// Two open vias produce Front and Back mask sliver findings with identical kind, items and
/// midpoint. Selecting the Back sliver and rerunning must retain Back across one-row pages,
/// both unchanged and after an unrelated earlier finding shifts its page and index.
#[test]
fn drc_rerun_retains_back_mask_sliver_across_one_row_pages_and_reorder() {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let revision = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
    let board = h.state().session.project().unwrap().board_target().unwrap();
    let outline = layer_named(&h, "Board Outline");
    let revision = h.state().session.revision();
    h.state_mut().run(
        engine::ADD_DRAWING,
        &json!({
            "layer": outline,
            "points": [
                {"x_nm": 0, "y_nm": 0},
                {"x_nm": 50_000_000, "y_nm": 0},
                {"x_nm": 50_000_000, "y_nm": 50_000_000},
                {"x_nm": 0, "y_nm": 50_000_000}
            ],
            "closed": true,
            "expected_revision": revision
        }),
    );
    assert_eq!(h.state().message, None);
    for x_nm in [10_000_000, 10_650_000] {
        let revision = h.state().session.revision();
        h.state_mut().run(
            engine::ADD_VIA,
            &json!({"at":{"x_nm":x_nm,"y_nm":10_000_000},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":revision}),
        );
        assert_eq!(h.state().message, None);
    }
    let revision = h.state().session.revision();
    h.state_mut()
        .run(engine::SET_VIA_PROTECTION, &json!({"board":board.board,"board_default":true,"protection":"open","expected_revision":revision}));
    assert_eq!(h.state().message, None);
    let revision = h.state().session.revision();
    let rules = engine::board::rules::Values { clearance_nm: 0, ..engine::board::rules::Values::default() };
    h.state_mut().run(
        engine::SET_RULES,
        &json!({
            "board": board.board,
            "rules": rules,
            "solder_mask": {"min_mask_sliver_nm": 100_000},
            "expected_revision": revision
        }),
    );
    assert_eq!(h.state().message, None);
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h.run();

    let report = h.state().session.check_design(&json!({"board":board.board})).unwrap();
    let slivers: Vec<_> = report["violations"].as_array().unwrap().iter().filter(|v| v["kind"] == "mask_sliver").collect();
    assert_eq!(slivers.len(), 2, "{report:#}");
    assert_eq!(slivers[0]["items"], slivers[1]["items"]);
    assert_eq!(slivers[0]["at"], slivers[1]["at"]);
    assert!(slivers[0]["message"].as_str().unwrap().starts_with("Front "));
    assert!(slivers[1]["message"].as_str().unwrap().starts_with("Back "));

    let finish_restore = |h: &mut Harness<'_, PcbApp>| {
        for _ in 0..8 {
            finish_drc(h);
            if !h.state().views.active.board.drc.pending() && h.state().views.active.board.drc.focused().is_some() {
                return;
            }
        }
        panic!("restore did not focus a finding");
    };

    h.state_mut().views.active.board.drc.page_limit = Some(1);
    h.state_mut().run_drc();
    finish_drc(&mut h);
    let initial = h.state().views.active.board.drc.report().unwrap();
    assert_eq!(initial.total, 2);
    assert_eq!(initial.offset, 0);
    assert!(initial.violations[0].message.starts_with("Front "));

    // Step to index 0 (Front), then across the one-row page boundary to index 1 (Back).
    h.key_press(Key::F3);
    h.run();
    assert_eq!(h.state().views.active.board.drc.focused(), Some(0));
    h.key_press(Key::F3);
    h.run();
    finish_drc(&mut h);
    {
        let drc = &h.state().views.active.board.drc;
        assert_eq!(drc.focused(), Some(1));
        let page = drc.report().unwrap();
        assert_eq!(page.offset, 1);
        assert!(page.violations[0].message.starts_with("Back "), "{}", page.violations[0].message);
    }

    // Rerun unchanged: Back must be retained rather than colliding with Front on page 0.
    h.state_mut().run_drc();
    finish_restore(&mut h);
    {
        let drc = &h.state().views.active.board.drc;
        assert_eq!(drc.focused(), Some(1));
        let page = drc.report().unwrap();
        assert_eq!(page.offset, 1);
        assert!(page.violations[0].message.starts_with("Back "), "{}", page.violations[0].message);
    }

    // Insert an unrelated earlier finding (TrackWidth sorts before MaskSliver) and rerun:
    // Front moves to index 1 and Back moves to index 2; Back must still be retained.
    let top = layer_named(&h, "Top");
    let revision = h.state().session.revision();
    let points = [Point { x_nm: 30_000_000, y_nm: 30_000_000 }, Point { x_nm: 35_000_000, y_nm: 30_000_000 }];
    h.state_mut().run(engine::ADD_TRACKS, &json!({"layer":top,"width_nm":50_000,"points":points,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
    h.state_mut().run_drc();
    finish_restore(&mut h);
    {
        let drc = &h.state().views.active.board.drc;
        assert_eq!(drc.focused(), Some(2));
        let page = drc.report().unwrap();
        assert_eq!(page.total, 3);
        assert_eq!(page.offset, 2);
        assert!(page.violations[0].message.starts_with("Back "), "{}", page.violations[0].message);
    }
}

/// Three matching groups sharing a colon-prefixed label and the same routed net produce
/// identical `(kind, at, items, measure)` length findings. Removing the earlier group and
/// renaming the selected group without changing its UUID must both keep the selected UUID
/// focused across one-row pages rather than drifting to a later group at the old tie index.
#[test]
fn drc_rerun_retains_matching_group_identity_across_one_row_pages_removal_and_rename() {
    use engine::board::matching_groups::{CREATE, Member, REMOVE, UPDATE};
    let mut h = routable_two_nets();
    let (board, layer, nets, lines) = {
        let project = h.state().session.project().unwrap();
        let target = project.board_target().unwrap();
        let view = project.board_view(target).unwrap();
        let layer = layer_named(&h, "Top");
        let registry = project.inspect_net_registry().unwrap();
        let nets: Vec<Uuid> = registry["nets"].as_array().unwrap().iter().filter_map(|net| serde_json::from_value(net["id"].clone()).ok()).collect();
        let lines: Vec<_> = view.ratsnest().unwrap().lines.iter().map(|line| (line.from.position, line.to.position)).collect();
        (target.board, layer, nets, lines)
    };
    assert_eq!(nets.len(), 2);
    assert_eq!(lines.len(), 2);
    for ((from, to), y_offset) in lines.into_iter().zip([-2_000_000_i64, 6_000_000_i64]) {
        let mid_y = from.y_nm + y_offset;
        let points = [from, Point { x_nm: from.x_nm, y_nm: mid_y }, Point { x_nm: to.x_nm, y_nm: mid_y }, to];
        let revision = h.state().session.revision();
        h.state_mut().run(engine::ADD_TRACKS, &json!({"layer":layer,"width_nm":200_000,"points":points,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
    }
    let members = json!([{"kind":"net","net":nets[0]},{"kind":"net","net":nets[1]}]);
    let tolerance = json!({"kind":"absolute","length_nm":500_000});
    for name in ["Bus: 1", "Bus: 2", "Bus: 3"] {
        let revision = h.state().session.revision();
        h.state_mut().run(CREATE, &json!({"name":name,"members":members,"tolerance":tolerance,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
    }
    let ids: Vec<Uuid> = h.state().session.project().unwrap().matching_groups().iter().map(|group| group.id).collect();
    assert_eq!(ids.len(), 3);
    for (&id, name) in ids.iter().zip(["Bus: A", "Bus: B", "Bus: C"]) {
        let revision = h.state().session.revision();
        h.state_mut().run(UPDATE, &json!({"group":id,"name":name,"members":members,"tolerance":tolerance,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
    }
    h.run();

    // Confirm all three length findings share identical location, items and measurement.
    let report = h.state().session.check_design(&json!({"board":board})).unwrap();
    let lengths: Vec<_> = report["violations"].as_array().unwrap().iter().filter(|v| v["kind"] == "matching_group_length").collect();
    assert_eq!(lengths.len(), 3, "{report:#}");
    for other in &lengths[1..] {
        assert_eq!(other["at"], lengths[0]["at"]);
        assert_eq!(other["items"], lengths[0]["items"]);
        assert_eq!(other["measure"], lengths[0]["measure"]);
    }

    let finish_restore = |h: &mut Harness<'_, PcbApp>| {
        for _ in 0..16 {
            finish_drc(h);
            if !h.state().views.active.board.drc.pending() && h.state().views.active.board.drc.focused().is_some() {
                return;
            }
        }
        panic!("restore did not focus a finding");
    };

    h.state_mut().views.active.board.drc.page_limit = Some(1);
    h.state_mut().run_drc();
    finish_drc(&mut h);
    click(&mut h, "Finding filters");
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Kind").click();
    h.run();
    click(&mut h, "Matching group length");
    click(&mut h, "Apply filters");
    finish_drc(&mut h);
    for _ in 0..2 {
        h.key_press(Key::F3);
        h.run();
        finish_drc(&mut h);
    }
    let selected = {
        let drc = &h.state().views.active.board.drc;
        let page = drc.report().unwrap();
        assert_eq!((page.total, page.offset, drc.focused()), (3, 1, Some(1)));
        let meta = page.violations[0].matching_group().expect("matching group metadata");
        assert_eq!(meta.0, ids[1]);
        assert!(matches!(meta.1, Some(Member::Net { .. })));
        assert!(page.violations[0].message.contains("\"Bus: B\""), "{}", page.violations[0].message);
        meta
    };

    // Fold the continuation page. Removing the earlier group shifts Bus: B from tie 1 to
    // tie 0; the rerun must reveal Bus: B, not the new occupant of tie 1 (Bus: C).
    click(&mut h, "Matching group length · Error · 1 on this page of 3 matches");
    assert_eq!(h.get_all_by_label_contains("Matching group length · ").count(), 1);
    let revision = h.state().session.revision();
    h.state_mut().run(REMOVE, &json!({"group":ids[0],"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
    h.state_mut().run_drc();
    finish_restore(&mut h);
    {
        let drc = &h.state().views.active.board.drc;
        let page = drc.report().unwrap();
        assert_eq!((page.total, page.offset, drc.focused()), (2, 0, Some(0)));
        assert_eq!(page.violations[0].matching_group(), Some(selected));
        assert!(page.violations[0].message.contains("\"Bus: B\""), "{}", page.violations[0].message);
        assert!(h.query_by_label("Matching group length · Error · 1 on this page of 2 matches").is_some());
        assert!(h.query_by_label(&format!("Matching group length · {}", page.violations[0].message)).is_some());
    }

    // Renaming the surviving group without changing its UUID must also retain selection.
    let revision = h.state().session.revision();
    h.state_mut().run(UPDATE, &json!({"group":ids[1],"name":"Clock: Renamed","members":members,"tolerance":tolerance,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
    h.state_mut().run_drc();
    finish_restore(&mut h);
    {
        let drc = &h.state().views.active.board.drc;
        let page = drc.report().unwrap();
        assert_eq!((page.total, page.offset, drc.focused()), (2, 0, Some(0)));
        assert_eq!(page.violations[0].matching_group(), Some(selected));
        assert!(page.violations[0].message.contains("\"Clock: Renamed\""), "{}", page.violations[0].message);
    }
}

/// Unchecked matching-group findings (both member-level and group-level) must retain their
/// stable group UUID and member identity across earlier-group removal and display-name renames.
#[test]
fn drc_rerun_retains_matching_group_unchecked_identity_across_removal_and_rename() {
    use engine::board::matching_groups::{CREATE, Member, REMOVE, UPDATE};
    let mut h = routable_two_nets();
    let nets: Vec<Uuid> = {
        let registry = h.state().session.project().unwrap().inspect_net_registry().unwrap();
        registry["nets"].as_array().unwrap().iter().filter_map(|net| serde_json::from_value(net["id"].clone()).ok()).collect()
    };
    assert_eq!(nets.len(), 2);
    let members = json!([{"kind":"net","net":nets[0]},{"kind":"net","net":nets[1]}]);
    let tolerance = json!({"kind":"absolute","length_nm":500_000});
    for name in ["Bus: 1", "Bus: 2", "Bus: 3"] {
        let revision = h.state().session.revision();
        h.state_mut().run(CREATE, &json!({"name":name,"members":members,"tolerance":tolerance,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
    }
    let (ids, first_member) = {
        let groups = h.state().session.project().unwrap().matching_groups();
        let ids: Vec<Uuid> = groups.iter().map(|group| group.id).collect();
        (ids, groups[1].members[0])
    };
    assert_eq!(ids.len(), 3);
    for (&id, name) in ids.iter().zip(["Bus: A", "Bus: B", "Bus: C"]) {
        let revision = h.state().session.revision();
        h.state_mut().run(UPDATE, &json!({"group":id,"name":name,"members":members,"tolerance":tolerance,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
    }
    h.run();

    let finish_restore = |h: &mut Harness<'_, PcbApp>| {
        for _ in 0..24 {
            finish_drc(h);
            if !h.state().views.active.board.drc.pending() && h.state().views.active.board.drc.focused().is_some() {
                return;
            }
        }
        panic!("restore did not focus a finding");
    };
    let step_to = |h: &mut Harness<'_, PcbApp>, target: (Uuid, Option<Member>)| {
        let total = h.state().views.active.board.drc.report().unwrap().total;
        for _ in 0..=total {
            h.key_press(Key::F3);
            h.run();
            finish_drc(h);
            if h.state().views.active.board.drc.report().unwrap().violations[0].matching_group() == Some(target) {
                return;
            }
        }
        panic!("did not find matching group finding {target:?}");
    };

    h.state_mut().views.active.board.drc.page_limit = Some(1);
    h.state_mut().run_drc();
    finish_drc(&mut h);
    click(&mut h, "Finding filters");
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Kind").click();
    h.run();
    click(&mut h, "Matching group not checked");
    click(&mut h, "Apply filters");
    finish_drc(&mut h);
    assert_eq!(h.state().views.active.board.drc.report().unwrap().total, 9);

    // Select Bus: B's member-level unchecked finding; remove Bus: A and rename Bus: B.
    let member_target = (ids[1], Some(first_member));
    step_to(&mut h, member_target);
    click(&mut h, "Collapse all");
    assert!(h.query_by_label("Matching group not checked · Warning · 1 on this page of 9 matches").is_some());
    assert_eq!(h.get_all_by_label_contains("Matching group not checked · ").count(), 1);
    let revision = h.state().session.revision();
    h.state_mut().run(REMOVE, &json!({"group":ids[0],"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
    h.state_mut().run_drc();
    finish_restore(&mut h);
    {
        let drc = &h.state().views.active.board.drc;
        let page = drc.report().unwrap();
        assert_eq!(page.total, 6);
        assert_eq!(drc.focused(), Some(page.offset));
        assert_eq!(page.violations[0].matching_group(), Some(member_target));
        assert!(h.query_by_label("Matching group not checked · Warning · 1 on this page of 6 matches").is_some());
        assert!(h.query_by_label(&format!("Matching group not checked · {}", page.violations[0].message)).is_some());
        assert!(page.violations[0].message.contains("\"Bus: B\""), "{}", page.violations[0].message);
    }

    let revision = h.state().session.revision();
    h.state_mut().run(UPDATE, &json!({"group":ids[1],"name":"Clock: Renamed","members":members,"tolerance":tolerance,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
    h.state_mut().run_drc();
    finish_restore(&mut h);
    {
        let drc = &h.state().views.active.board.drc;
        let page = drc.report().unwrap();
        assert_eq!(drc.focused(), Some(page.offset));
        assert_eq!(page.violations[0].matching_group(), Some(member_target));
        assert!(page.violations[0].message.contains("\"Clock: Renamed\""), "{}", page.violations[0].message);
    }

    // Now select the group-level unchecked finding on the same UUID (which shares location
    // and items with first_member) and verify rename keeps it distinct from member-level rows.
    let group_target = (ids[1], None);
    step_to(&mut h, group_target);
    let revision = h.state().session.revision();
    h.state_mut()
        .run(UPDATE, &json!({"group":ids[1],"name":"Clock: Unchecked","members":members,"tolerance":tolerance,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
    h.state_mut().run_drc();
    finish_restore(&mut h);
    {
        let drc = &h.state().views.active.board.drc;
        let page = drc.report().unwrap();
        assert_eq!(drc.focused(), Some(page.offset));
        assert_eq!(page.violations[0].matching_group(), Some(group_target));
        assert!(page.violations[0].message.contains("\"Clock: Unchecked\""), "{}", page.violations[0].message);
    }
}

/// A short's pad addresses select their owning footprints for editing and reveal their
/// schematic units without selecting them there. A marker-only finding replaces that highlight
/// and clears the selection without guessing a counterpart.
#[test]
fn drc_shows_and_focuses_an_existing_short() {
    let mut h = shorted_routable();
    let pcb = h.state().views.active.id();
    click(&mut h, "Choose workspace");
    click(&mut h, "Open Schematic beside current view");
    let schematic = h.state().views.hosts[&h.state().views.host]
        .layout
        .visible_views()
        .into_iter()
        .find(|&id| h.state().views.view(id).unwrap().workspace == Workspace::Schematic)
        .unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().activate_editor(&ctx, pcb);
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    let board = h.state().views.active.board.target.unwrap();
    let report = h.state().session.check_design(&json!({"board":board.board})).unwrap();
    assert_eq!(report["counts"]["short"], 1);
    let finding = report["violations"][0]["message"].as_str().unwrap();
    click(&mut h, "Analyze");
    click(&mut h, "Run design rules check");
    finish_drc(&mut h);
    click(&mut h, "Details");
    assert!(h.query_by_label_contains("1 short").is_some());
    click(&mut h, "Details");
    let label = format!("Short · {finding}");
    h.get_by_label(&label).click();
    h.run();
    let app = h.state();
    assert!(app.views.active.board.drc.markers(Some(board), &app.session).iter().any(|(_, focused)| *focused));
    assert_eq!(app.views.active.id(), pcb);
    let project = app.session.project().unwrap();
    assert_eq!(app.views.board_highlight_for(pcb, &app.session), project.board_view(board).unwrap().footprint_ids().collect());
    assert_eq!(app.views.highlight_for(schematic, &app.session).symbols, project.symbols().iter().map(|symbol| symbol.id()).collect());
    assert_eq!(app.views.active.board.selection, project.board_view(board).unwrap().footprint_ids().collect());
    assert!(app.views.view(schematic).unwrap().schematic.selection.is_empty());
    let outline = "No outline · The board has no closed Board Outline";
    h.get_all_by_label_contains(outline).next().unwrap().scroll_to_me();
    h.run();
    h.get_all_by_label_contains(outline).next().unwrap().click();
    h.run();
    let app = h.state();
    assert!(app.views.board_highlight_for(pcb, &app.session).is_empty());
    assert!(app.views.highlight_for(schematic, &app.session).is_empty());
    assert!(app.views.active.board.selection.is_empty() && app.views.active.board.tracks.selected.is_empty());
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Selecting row 0 in a PCB pane highlights its counterparts in a linked Schematic pane; when a
/// filter change replaces the report so a different finding moves into row 0 without editing the
/// board, the stale linked highlight clears immediately and then follows the new row 0 once focused.
#[test]
fn drc_filter_change_clears_and_rebinds_linked_pane_highlight() {
    use egui::accesskit::Role;
    use pcbcraft_engine::board::drc::Kind;

    let mut h = harness();
    h.set_size(egui::vec2(2000., 1000.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let mut symbols = Vec::new();
    for (sym_x, fp_x, fp_y) in [(0, -50_000_000, 20_000_000), (15_000_000, 15_000_000, 20_000_000), (30_000_000, 16_950_000, 20_000_000)] {
        let revision = h.state().session.revision();
        h.state_mut().run(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":sym_x,"y_nm":0,"expected_revision":revision}));
        let symbol = h.state().session.project().unwrap().symbols().last().unwrap().id();
        let revision = h.state().session.revision();
        h.state_mut().run(
            PLACE_FOOTPRINT,
            &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"2","2":"1"},"x_nm":fp_x,"y_nm":fp_y,"expected_revision":revision}),
        );
        symbols.push(symbol);
    }
    let revision = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":revision}));
    let revision = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BASELINE, &json!({"expected_revision":revision}));
    let outline = layer_named(&h, "Board Outline");
    let points = [(0, 0), (40, 0), (40, 40), (0, 40)].map(|(x, y)| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 });
    let revision = h.state().session.revision();
    h.state_mut().run(engine::ADD_DRAWING, &json!({"layer":outline,"points":points,"closed":true,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();

    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    let pcb = h.state().views.active.id();
    click(&mut h, "Choose workspace");
    click(&mut h, "Open Schematic beside current view");
    let schematic = h.state().views.hosts[&h.state().views.host]
        .layout
        .visible_views()
        .into_iter()
        .find(|&id| h.state().views.view(id).unwrap().workspace == Workspace::Schematic)
        .unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().activate_editor(&ctx, pcb);
    h.run();

    let board = h.state().views.active.board.target.unwrap();
    let footprints: Vec<_> = h.state().session.project().unwrap().board_view(board).unwrap().footprint_ids().collect();
    assert_eq!(footprints.len(), 3);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();

    // Run unfiltered DRC: row 0 is R1's OutsideBoard finding.
    click(&mut h, "Analyze");
    click(&mut h, "Run design rules check");
    finish_drc(&mut h);
    {
        let report = h.state().views.active.board.drc.report().unwrap();
        assert_eq!(report.violations[0].kind, Kind::OutsideBoard);
    }

    // Focus row 0 via keyboard stepping and verify both panes highlight R1.
    h.key_press(Key::F3);
    h.run();
    {
        let app = h.state();
        assert_eq!(app.views.active.board.drc.focused(), Some(0));
        assert_eq!(app.views.board_highlight_for(pcb, &app.session), BTreeSet::from([footprints[0].clone()]));
        assert_eq!(app.views.highlight_for(schematic, &app.session).symbols, BTreeSet::from([symbols[0].clone()]));
        assert!(app.views.view(schematic).unwrap().schematic.selection.is_empty());
    }

    // Filter to Courtyard overlap so R2/R3 becomes row 0 without editing the board.
    click(&mut h, "Finding filters");
    h.get_by_role_and_label(Role::ComboBox, "Kind").click();
    h.run();
    click(&mut h, "Courtyard overlap");
    click(&mut h, "Apply filters");
    finish_drc(&mut h);
    {
        let app = h.state();
        assert_eq!(app.session.revision(), revision);
        let report = app.views.active.board.drc.report().unwrap();
        assert_eq!(report.violations[0].kind, Kind::CourtyardOverlap);
        assert_eq!(app.views.active.board.drc.focused(), None);
        assert!(app.views.highlight_for(schematic, &app.session).is_empty(), "linked schematic pane must clear R1's stale highlight");
        assert!(app.views.board_highlight_for(pcb, &app.session).is_empty(), "board pane must clear R1's stale highlight");
    }

    // Stepping to row 0 now binds both panes to R2/R3.
    h.key_press(Key::F3);
    h.run();
    {
        let app = h.state();
        assert_eq!(app.views.active.board.drc.focused(), Some(0));
        assert_eq!(app.views.board_highlight_for(pcb, &app.session), BTreeSet::from([footprints[1].clone(), footprints[2].clone()]));
        assert_eq!(app.views.highlight_for(schematic, &app.session).symbols, BTreeSet::from([symbols[1].clone(), symbols[2].clone()]));
    }

    // Rerunning with the same filter restores focus and rebinds the linked highlight to the new report generation.
    click(&mut h, "Run again");
    finish_drc(&mut h);
    h.run();
    {
        let app = h.state();
        assert_eq!(app.views.active.board.drc.focused(), Some(0));
        assert_eq!(app.views.board_highlight_for(pcb, &app.session), BTreeSet::from([footprints[1].clone(), footprints[2].clone()]));
        assert_eq!(app.views.highlight_for(schematic, &app.session).symbols, BTreeSet::from([symbols[1].clone(), symbols[2].clone()]));
        assert_eq!(app.session.revision(), revision);
        assert_eq!(encode_documents(app.session.snapshot().unwrap()).unwrap(), before);
    }
}

/// A pad clearance finding on a large multi-pad footprint selects the owning footprint and track
/// for editing (preserving #832), frames tightly around only the involved pad and track rather
/// than the whole 40 mm footprint, keeps distant pads outside the view, and edits nothing.
#[test]
fn drc_pad_finding_frames_only_pad_and_track_tighter_than_whole_footprint() {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let mut footprint: Value = serde_json::from_str(include_str!("../../../../examples/native-parts/footprints/resistor-0603.json")).unwrap();
    footprint["id"] = json!("wide-40mm");
    footprint["name"] = json!("Wide 40mm Test");
    footprint["pads"][0]["center"] = json!({"x_nm": -20_000_000, "y_nm": 0});
    footprint["pads"][1]["center"] = json!({"x_nm": 20_000_000, "y_nm": 0});
    footprint["graphics"][0]["width_nm"] = json!(41_000_000);
    footprint["graphics"][1]["width_nm"] = json!(42_000_000);
    let documents = pcbcraft_engine::library::sources::Documents::from([
        ("library.json".into(), include_str!("../../../../examples/native-parts/library.json").into()),
        ("footprints/wide-40mm.json".into(), footprint.to_string()),
    ]);
    h.state_mut().session.execute("library.load_source", &json!({"source":"wide-40mm","documents":documents})).unwrap();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":revision}));
    let component = h.state().session.project().unwrap().components().next().unwrap().id();
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ASSIGN_FOOTPRINT,
        &json!({
            "component":component,"library":"parts-demo","definition":"wide-40mm","definition_revision":1,
            "mapping":{"1":"1","2":"2"},"expected_revision":revision
        }),
    );
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":0,"y_nm":0,"expected_revision":revision}));
    let revision = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    let top = layer_named(&h, "Top");
    let track_ends = [Point { x_nm: -19_450_000, y_nm: 0 }, Point { x_nm: -18_000_000, y_nm: 0 }];
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":250_000,"points":track_ends,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h.run();

    click(&mut h, "Analyze");
    click(&mut h, "Run design rules check");
    finish_drc(&mut h);
    let (fp_id, track_id, pad1_center, pad2_center) = {
        let board = h.state().session.project().unwrap().boards().next().unwrap();
        let fp = board.footprints().next().unwrap();
        let pad1 = fp.pads.iter().find(|pad| pad.number == "1").unwrap().center;
        let pad2 = fp.pads.iter().find(|pad| pad.number == "2").unwrap().center;
        (fp.id, board.tracks()[0].id, pad1, pad2)
    };
    let far = Point { x_nm: 150_000_000, y_nm: 150_000_000 };
    h.state_mut().views.active.camera.center_on(far);
    h.run();
    let whole_footprint_zoom = {
        let app = h.state();
        let board = app.session.project().unwrap().boards().next().unwrap();
        let mut probe = app.views.active.camera.clone();
        let whole = pcbcraft_engine::board::clipboard::BoardSelection {
            footprints: BTreeSet::from([fp_id.clone()]),
            tracks: BTreeSet::from([track_id]),
            ..Default::default()
        };
        assert!(probe.zoom_to_board_selection(board, &whole));
        probe.zoom()
    };
    let state = |h: &Harness<'_, PcbApp>| {
        let app = h.state();
        (
            app.session.revision(),
            app.files.dirty(&app.session),
            app.session.available("edit.undo"),
            encode_documents(app.session.snapshot().unwrap()).unwrap(),
        )
    };
    let before = state(&h);

    click_drc_row(&mut h, engine::board::drc::Kind::Clearance);
    h.run();
    let app = h.state();
    assert_eq!(app.views.active.board.selection, BTreeSet::from([fp_id]), "owning footprint stays selected for editing");
    assert_eq!(app.views.active.board.tracks.selected, BTreeSet::from([track_id]), "adjacent track stays selected for editing");
    let camera = &app.views.active.camera;
    assert!(camera_shows(camera, pad1_center), "involved pad 1 is framed");
    assert!(track_ends.iter().all(|&end| camera_shows(camera, end)), "adjacent track is framed");
    assert!(!camera_shows(camera, pad2_center), "distant pad 2 stays outside tight pad framing");
    assert!(camera.zoom() > whole_footprint_zoom, "pad framing zoom {} must exceed whole-footprint zoom {whole_footprint_zoom}", camera.zoom());
    assert!(camera.zoom() <= 8.0, "framing keeps Zoom to selection's limit: {}", camera.zoom());
    assert_eq!(state(&h), before, "focusing a pad finding edits nothing");
}

/// A DRC finding referencing an arc track UUID selects the arc and frames its full geometric
/// extent rather than centering on its marker point alone.
#[test]
fn drc_arc_track_finding_selects_the_arc_and_frames_its_extent() {
    use pcbcraft_engine::board::arc::{ArcTrack, Direction, SET_ARCS, geometry::ArcGeometry};
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let revision = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
    let (board_id, top_id) = {
        let board = h.state().session.project().unwrap().boards().next().unwrap();
        let top = board.layers().into_iter().find(|layer| layer.name == "Top").unwrap().id;
        (board.target.board, top)
    };
    // Narrower than the default minimum track width, spanning a 15 mm radius quarter-circle.
    let arc = ArcTrack {
        id: Uuid::from_u128(0xdead_beef),
        layer: top_id,
        width_nm: 50_000,
        center: Point { x_nm: 40_000_000, y_nm: 30_000_000 },
        start: Point { x_nm: 55_000_000, y_nm: 30_000_000 },
        end: Point { x_nm: 40_000_000, y_nm: 45_000_000 },
        direction: Direction::Clockwise,
    };
    let midpoint = ArcGeometry::from_track(&arc).unwrap().midpoint();
    let revision = h.state().session.revision();
    h.state_mut().run(SET_ARCS, &json!({"board":board_id,"arcs":[arc.clone()],"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h.run();

    click(&mut h, "Analyze");
    click(&mut h, "Run design rules check");
    finish_drc(&mut h);
    h.state_mut().views.active.camera.set_zoom(8.0);
    h.state_mut().views.active.camera.center_on(Point { x_nm: -100_000_000, y_nm: -100_000_000 });
    h.run();
    let before = (
        h.state().session.revision(),
        h.state().files.dirty(&h.state().session),
        h.state().session.available("edit.undo"),
        encode_documents(h.state().session.snapshot().unwrap()).unwrap(),
    );

    click_drc_row(&mut h, engine::board::drc::Kind::TrackWidth);
    h.run();
    let app = h.state();
    assert_eq!(app.views.active.board.tracks.selected, BTreeSet::from([arc.id]), "the arc is selected for editing");
    let camera = &app.views.active.camera;
    for point in [arc.start, midpoint, arc.end] {
        assert!(camera_shows(camera, point), "arc point {point:?} must be framed");
    }
    assert!(camera.zoom() < 8.0, "framing a 15 mm arc zooms out to fit its extent, got {}", camera.zoom());
    let after = (
        app.session.revision(),
        app.files.dirty(&app.session),
        app.session.available("edit.undo"),
        encode_documents(app.session.snapshot().unwrap()).unwrap(),
    );
    assert_eq!(after, before, "focusing an arc finding edits nothing");
}

/// Focusing a finding on a hidden Bottom track or Bottom SMD pad frames the location, keeps
/// `hidden_layers` and project state unchanged, does not clobber `board.filter_hint`, surfaces a
/// read-only cue naming "Bottom" (even when collapsed), and clears on visible focus or rerun.
#[test]
fn drc_hidden_layer_cue_for_bottom_track_and_bottom_smd_pad() {
    let mut h = routable();
    let top = layer_named(&h, "Top");
    let bottom = layer_named(&h, "Bottom");
    let footprints: Vec<_> = {
        let board = h.state().session.project().unwrap().boards().next().unwrap();
        board.footprints().map(|fp| (fp.id, fp.position)).collect()
    };
    for (id, pos) in &footprints {
        let revision = h.state().session.revision();
        h.state_mut().run(
            pcbcraft_engine::SET_FOOTPRINT_TRANSFORM,
            &json!({"footprint":id,"x_nm":pos.x_nm,"y_nm":pos.y_nm,"rotation":0,"side":"back","expected_revision":revision}),
        );
        assert_eq!(h.state().message, None);
    }
    let bottom_ends = [Point { x_nm: 30_000_000, y_nm: 20_000_000 }, Point { x_nm: 35_000_000, y_nm: 20_000_000 }];
    let top_ends = [Point { x_nm: 30_000_000, y_nm: -20_000_000 }, Point { x_nm: 35_000_000, y_nm: -20_000_000 }];
    for (layer, ends, width) in [(&bottom, bottom_ends, 50_000), (&top, top_ends, 60_000)] {
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":layer,"width_nm":width,"points":ends,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
    }
    h.run();

    click(&mut h, "Analyze");
    click(&mut h, "Run design rules check");
    finish_drc(&mut h);
    h.state_mut().views.active.board.hidden_layers.insert(bottom.clone());
    h.state_mut().views.active.filters.tracks = false;
    h.state_mut().views.active.camera.center_on(Point { x_nm: -150_000_000, y_nm: -150_000_000 });
    h.run();
    let hidden_before = h.state().views.active.board.hidden_layers.clone();
    let state = |h: &Harness<'_, PcbApp>| {
        let app = h.state();
        (
            app.session.revision(),
            app.files.dirty(&app.session),
            app.session.available("edit.undo"),
            encode_documents(app.session.snapshot().unwrap()).unwrap(),
        )
    };
    let before = state(&h);

    let board = h.state().views.active.board.target.unwrap();
    let report = h.state().session.check_design(&json!({"board":board.board})).unwrap();
    let violations = report["violations"].as_array().unwrap();
    let (bottom_track, top_track) = {
        let view = h.state().session.project().unwrap().board_view(board).unwrap();
        let bottom_track = view.tracks().iter().find(|t| t.layer.to_string() == bottom).unwrap().id.to_string();
        let top_track = view.tracks().iter().find(|t| t.layer.to_string() == top).unwrap().id.to_string();
        (bottom_track, top_track)
    };
    let msg_for = |id: &str| {
        violations.iter().find(|v| v["kind"] == "track_width" && v["items"] == json!([id])).unwrap()["message"].as_str().unwrap().to_owned()
    };
    let (bottom_track_msg, top_track_msg) = (msg_for(&bottom_track), msg_for(&top_track));

    // 1. Focus the hidden Bottom track with the Tracks selection filter disabled.
    h.get_by_label(&format!("Track width · {bottom_track_msg}")).click();
    h.run();
    assert!(bottom_ends.iter().all(|&end| camera_shows(&h.state().views.active.camera, end)), "hidden Bottom track is still framed");
    assert_eq!(h.state().views.active.board.hidden_layers, hidden_before, "focus never auto-unhides layers");
    assert_eq!(state(&h), before, "focus edits nothing");
    assert!(h.state().views.active.board.filter_hint.is_some(), "selection filter hint is not clobbered");
    assert!(h.query_by_label_contains("Finding includes objects on hidden layer(s): Bottom.").is_some(), "hidden Bottom cue is shown");

    // 2. Focus a visible Top track: hidden-layer cue clears.
    h.get_by_label(&format!("Track width · {top_track_msg}")).click();
    h.run();
    assert!(top_ends.iter().all(|&end| camera_shows(&h.state().views.active.camera, end)), "visible Top track is framed");
    assert!(h.query_by_label_contains("hidden layer(s)").is_none(), "cue clears when focused finding has no hidden objects");

    // 3. Focus the Unconnected finding between the two Bottom SMD pads.
    h.state_mut().views.active.camera.center_on(Point { x_nm: -150_000_000, y_nm: -150_000_000 });
    h.run();
    click_drc_row(&mut h, engine::board::drc::Kind::Unconnected);
    h.run();
    assert!(footprints.iter().all(|(_, pos)| camera_shows(&h.state().views.active.camera, *pos)), "hidden Bottom SMD pads are framed");
    assert_eq!(h.state().views.active.board.hidden_layers, hidden_before, "pad focus never auto-unhides layers");
    assert_eq!(state(&h), before);
    assert!(h.query_by_label_contains("Finding includes objects on hidden layer(s): Bottom.").is_some(), "hidden Bottom SMD pad cue is shown");

    // 4. Collapsing the DRC card keeps the cue visible in the status bar; rerunning clears it.
    click(&mut h, "Collapse DRC");
    assert!(h.query_by_label_contains("Finding includes objects on hidden layer(s): Bottom.").is_some(), "cue stays visible when collapsed");
    click(&mut h, "Expand DRC");
    click(&mut h, "Run again");
    finish_drc(&mut h);
    assert!(h.query_by_label_contains("hidden layer(s)").is_none(), "rerunning DRC clears the cue");
}

/// Toggling layer visibility in the Layers panel refreshes the focused finding's hidden-layer cue
/// in both the expanded DRC card and the collapsed status bar without changing the project revision.
#[test]
fn drc_hidden_layer_cue_refreshes_on_layer_visibility_toggle() {
    let mut h = routable();
    let bottom = layer_named(&h, "Bottom");
    let bottom_ends = [Point { x_nm: 30_000_000, y_nm: 20_000_000 }, Point { x_nm: 35_000_000, y_nm: 20_000_000 }];
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":bottom,"width_nm":50_000,"points":bottom_ends,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();

    click(&mut h, "Analyze");
    click(&mut h, "Run design rules check");
    finish_drc(&mut h);
    click(&mut h, "Show layer Bottom");
    assert!(h.state().views.active.board.hidden_layers.contains(&bottom));
    let state = |h: &Harness<'_, PcbApp>| {
        let app = h.state();
        (
            app.session.revision(),
            app.files.dirty(&app.session),
            app.session.available("edit.undo"),
            encode_documents(app.session.snapshot().unwrap()).unwrap(),
        )
    };
    let before = state(&h);

    click_drc_row(&mut h, engine::board::drc::Kind::TrackWidth);
    h.run();
    assert!(h.query_by_label_contains("Finding includes objects on hidden layer(s): Bottom.").is_some());

    // Expanded DRC card: showing Bottom clears the cue, hiding it again restores it.
    click(&mut h, "Show layer Bottom");
    assert!(!h.state().views.active.board.hidden_layers.contains(&bottom));
    assert!(h.query_by_label_contains("hidden layer(s)").is_none(), "showing Bottom clears expanded DRC cue");
    assert_eq!(state(&h), before);

    click(&mut h, "Show layer Bottom");
    assert!(h.state().views.active.board.hidden_layers.contains(&bottom));
    assert!(
        h.query_by_label_contains("Finding includes objects on hidden layer(s): Bottom.").is_some(),
        "hiding Bottom again restores expanded DRC cue"
    );
    assert_eq!(state(&h), before);

    // Collapsed status bar: showing Bottom clears the cue, hiding it again restores it.
    click(&mut h, "Collapse DRC");
    assert!(
        h.query_by_label_contains("Finding includes objects on hidden layer(s): Bottom.").is_some(),
        "collapsed status bar shows hidden-layer cue"
    );
    click(&mut h, "Show layer Bottom");
    assert!(!h.state().views.active.board.hidden_layers.contains(&bottom));
    assert!(h.query_by_label_contains("hidden layer(s)").is_none(), "showing Bottom clears collapsed status cue");
    assert_eq!(state(&h), before);

    click(&mut h, "Show layer Bottom");
    assert!(h.state().views.active.board.hidden_layers.contains(&bottom));
    assert!(
        h.query_by_label_contains("Finding includes objects on hidden layer(s): Bottom.").is_some(),
        "hiding Bottom again restores collapsed status cue"
    );
    assert_eq!(state(&h), before);
}

/// Widening or shrinking the pane moves the projection origin even if the same strip of
/// screen remains clear to the left of a stationary floating DRC card. A simultaneous
/// explicit Fit must instead give the same view as Fit on the settled layout.
#[test]
fn drc_settled_focus_stays_visible_beside_a_stationary_float_on_resize() {
    use pcbcraft_chrome::workspace::{catalog::uncovered, panels::Position};
    let mut h = routable();
    h.set_size(egui::vec2(1200., 800.));
    let layer = layer_named(&h, "Top");
    let points = [20_000_000, 80_000_000].map(|x_nm| Point { x_nm, y_nm: 30_000_000 });
    let app = h.state_mut();
    let revision = app.session.revision();
    app.run(engine::ADD_TRACKS, &json!({"layer":layer,"width_nm":50_000,"points":points,"expected_revision":revision}));
    app.browser.open = false;
    app.views.active.filters_open = false;
    app.views.active.board.layers_panel_hidden = true;
    app.views.active.board.properties_panel_hidden = true;
    app.views.active.board.drc.panel.set_position(Position::Floating, Some([800., 40.]));
    app.run_drc();
    finish_drc(&mut h);
    h.run();
    click_drc_row(&mut h, engine::board::drc::Kind::TrackWidth);
    h.run();
    let canvas = h.get_by_label("PCB canvas").rect();
    let view = &h.state().views.active;
    let card = view.board.drc.rect;
    let strip = uncovered(canvas, &view.canvas_cards);
    assert_eq!(strip.right(), card.left());
    assert!(view.board.drc.focused().is_some() && !view.camera.has_pending_frame());
    assert!(points.iter().all(|&point| camera_shows(&view.camera, point)));

    for width in [1320., 1200.] {
        h.set_size(egui::vec2(width, 800.));
        h.run();
        let resized = h.get_by_label("PCB canvas").rect();
        let view = &h.state().views.active;
        assert_eq!(resized.center().x - canvas.center().x, (width - 1200.) / 2.);
        assert_eq!(view.board.drc.rect, card);
        assert_eq!(uncovered(resized, &view.canvas_cards), strip);
        for point in points {
            assert!(strip.contains(view.camera.screen(point, resized)), "{point:?} outside {strip:?} at width {width}");
        }
    }

    h.set_size(egui::vec2(1320., 800.));
    h.state_mut().views.active.camera.request_fit();
    h.run();
    let first_fit = h.state().views.active.camera.saved_state();
    assert!(h.state().views.active.board.drc.focused().is_some());
    h.state_mut().views.active.camera.request_fit();
    h.run();
    assert_eq!(first_fit, h.state().views.active.camera.saved_state(), "the resize must not swallow Fit");
}

/// Clicking a finding while floating panels leave no uncovered canvas queues a deferred frame
/// request with a narrow-view hint instead of dropping to point-only centering, then frames
/// cleanly as soon as the DRC card is collapsed or the pane widens.
#[test]
fn drc_narrow_pane_defers_framing_until_space_clears() {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let revision = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
    let top = layer_named(&h, "Top");
    let base = [Point { x_nm: 40_000_000, y_nm: 30_000_000 }, Point { x_nm: 45_000_000, y_nm: 30_000_000 }];
    // Add enough narrow tracks with distinct widths so the expanded DRC card fills the column
    // height below Properties and every finding row has a unique label.
    for row in 0..24_i64 {
        let y = base[0].y_nm + row * 2_000_000;
        let width_nm = 50_000 + row * 1_000;
        let points = [Point { x_nm: base[0].x_nm, y_nm: y }, Point { x_nm: base[1].x_nm, y_nm: y }];
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":width_nm,"points":points,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
    }
    // This fixture needs the right-edge cards to cover the entire narrow PCB pane.
    h.state_mut().preferences.panel_placement = crate::preferences::PanelPlacement::WindowEdges;
    h.state_mut().preferences.panel_style = pcbcraft_chrome::workspace::PanelStyle::Compact;
    {
        use pcbcraft_chrome::editor::DockSide;
        let app = h.state_mut();
        let origin = app.views.active.id();
        let peer = app.views.open_at(origin, Some(DockSide::Right)).unwrap();
        let pcb = app.views.open_at(peer, Some(DockSide::Right)).unwrap();
        app.views.switch_workspace(pcb, crate::editor_view::Workspace::Board, &app.session);
        app.views.bind(pcb);
    }
    h.run();
    click(&mut h, "Analyze");
    click(&mut h, "Run design rules check");
    finish_drc(&mut h);
    click(&mut h, "Collapse Properties");
    let board = h.state().views.active.board.target.unwrap();
    let report = h.state().session.check_design(&json!({"board":board.board})).unwrap();
    let target = report["violations"].as_array().unwrap().iter().find(|v| v["kind"] == "track_width").unwrap();
    let track_id = target["items"][0].as_str().unwrap().to_owned();
    let ends = {
        let view = h.state().session.project().unwrap().board_view(board).unwrap();
        let track = view.tracks().iter().find(|track| track.id.to_string() == track_id).unwrap();
        [track.start, track.end]
    };
    let msg = target["message"].as_str().unwrap().to_owned();
    let label = format!("Track width · {msg}");

    // Narrow the window so the right-hand Properties + DRC column completely covers the rightmost
    // PCB column while keeping the 300 pt DRC card tall enough for its top finding rows to be clicked.
    h.set_size(egui::vec2(960., 460.));
    h.run();
    let origin = Point { x_nm: 0, y_nm: 0 };
    h.state_mut().views.active.camera.set_zoom(1.0);
    h.state_mut().views.active.camera.center_on(origin);
    h.run();
    let active = h.state().views.active.id();
    let pcb_rect = h.state().views.hosts[&h.state().views.host].rects.iter().find_map(|&(id, rect)| (id == active).then_some(rect)).unwrap();
    let mut canvas = pcb_rect;
    canvas.min.y += pcbcraft_chrome::editor::header_height();
    assert!(
        !pcbcraft_chrome::workspace::catalog::uncovered(canvas, &h.state().views.active.canvas_cards).is_positive(),
        "narrow pane must leave no uncovered canvas (canvas={canvas:?}, drc={:?}, cards={:?})",
        h.state().views.active.board.drc.rect,
        h.state().views.active.canvas_cards,
    );
    assert!(!ends.iter().any(|&end| camera_shows(&h.state().views.active.camera, end)), "no uncovered canvas while narrow");

    // 1. Clicking the finding defers framing instead of dropping to point-only centering.
    h.get_by_label(&label).click();
    h.run();
    assert!(
        h.state().views.active.camera.has_pending_frame(),
        "narrow pane queues request_frame (canvas={canvas:?}, drc={:?}, cards={:?}, selected={:?})",
        h.state().views.active.board.drc.rect,
        h.state().views.active.canvas_cards,
        h.state().views.active.board.tracks.selected,
    );
    assert_eq!(h.state().views.active.camera.center(), origin, "narrow pane does not fall back to point-only centering");
    assert!(h.query_by_label_contains("Narrow view: collapse or move panels to frame the finding.").is_some());

    // 2. Collapsing the DRC card uncovers canvas space and automatically frames the finding.
    click(&mut h, "Collapse DRC");
    assert!(!h.state().views.active.camera.has_pending_frame(), "collapsing DRC settles the deferred frame");
    assert!(ends.iter().all(|&end| camera_shows(&h.state().views.active.camera, end)), "collapsing DRC frames the track");
    assert!(h.query_by_label_contains("Narrow view:").is_none(), "narrow-view hint clears after framing");

    // 3. Re-expanding while narrow keeps the cleared hint until clicking again defers, then widening frames cleanly.
    click(&mut h, "Expand DRC");
    assert!(h.query_by_label_contains("Narrow view:").is_none(), "cleared narrow-view hint stays cleared when DRC re-expands");
    h.state_mut().views.active.camera.set_zoom(1.0);
    h.state_mut().views.active.camera.center_on(origin);
    h.run();
    h.get_by_label(&label).click();
    h.run();
    assert!(h.state().views.active.camera.has_pending_frame());
    assert!(h.query_by_label_contains("Narrow view: collapse or move panels to frame the finding.").is_some());
    h.set_size(egui::vec2(1400., 900.));
    h.run();
    assert!(!h.state().views.active.camera.has_pending_frame(), "widening the pane settles the deferred frame");
    assert!(ends.iter().all(|&end| camera_shows(&h.state().views.active.camera, end)), "widening the pane frames the track");
    assert!(h.query_by_label_contains("Narrow view:").is_none(), "narrow-view hint clears after widening");
}

/// Closing the DRC card while a narrow-pane finding frame is deferred cancels the pending frame
/// so freeing the canvas does not jump the camera to the closed finding.
#[test]
fn drc_closing_card_cancels_deferred_narrow_pane_frame() {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let revision = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
    let top = layer_named(&h, "Top");
    let base = [Point { x_nm: 40_000_000, y_nm: 30_000_000 }, Point { x_nm: 45_000_000, y_nm: 30_000_000 }];
    for row in 0..24_i64 {
        let y = base[0].y_nm + row * 2_000_000;
        let width_nm = 50_000 + row * 1_000;
        let points = [Point { x_nm: base[0].x_nm, y_nm: y }, Point { x_nm: base[1].x_nm, y_nm: y }];
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":width_nm,"points":points,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
    }
    // This fixture needs the right-edge cards to cover the entire narrow PCB pane.
    h.state_mut().preferences.panel_placement = crate::preferences::PanelPlacement::WindowEdges;
    h.state_mut().preferences.panel_style = pcbcraft_chrome::workspace::PanelStyle::Compact;
    {
        use pcbcraft_chrome::editor::DockSide;
        let app = h.state_mut();
        let origin = app.views.active.id();
        let peer = app.views.open_at(origin, Some(DockSide::Right)).unwrap();
        let pcb = app.views.open_at(peer, Some(DockSide::Right)).unwrap();
        app.views.switch_workspace(pcb, crate::editor_view::Workspace::Board, &app.session);
        app.views.bind(pcb);
    }
    h.run();
    click(&mut h, "Analyze");
    click(&mut h, "Run design rules check");
    finish_drc(&mut h);
    click(&mut h, "Collapse Properties");
    let board = h.state().views.active.board.target.unwrap();
    let report = h.state().session.check_design(&json!({"board":board.board})).unwrap();
    let target = report["violations"].as_array().unwrap().iter().find(|v| v["kind"] == "track_width").unwrap();
    let track_id = target["items"][0].as_str().unwrap().to_owned();
    let ends = {
        let view = h.state().session.project().unwrap().board_view(board).unwrap();
        let track = view.tracks().iter().find(|track| track.id.to_string() == track_id).unwrap();
        [track.start, track.end]
    };
    let msg = target["message"].as_str().unwrap().to_owned();
    let label = format!("Track width · {msg}");

    h.set_size(egui::vec2(960., 460.));
    h.run();
    let origin = Point { x_nm: 0, y_nm: 0 };
    h.state_mut().views.active.camera.set_zoom(1.0);
    h.state_mut().views.active.camera.center_on(origin);
    h.run();
    let camera_before = h.state().views.active.camera.saved_state();

    h.get_by_label(&label).click();
    h.run();
    assert!(h.state().views.active.camera.has_pending_frame());
    assert_eq!(h.state().views.active.camera.saved_state(), camera_before);
    assert!(h.query_by_label_contains("Narrow view: collapse or move panels to frame the finding.").is_some());

    // Closing the card frees canvas space, but cancels the deferred frame so the camera stays put.
    click(&mut h, "Close");
    assert!(!h.state().views.active.board.drc.open);
    assert!(!h.state().views.active.camera.has_pending_frame(), "closing DRC cancels its deferred frame");
    assert_eq!(h.state().views.active.camera.saved_state(), camera_before, "closing DRC must not move or zoom the camera");
    assert!(!ends.iter().any(|&end| camera_shows(&h.state().views.active.camera, end)), "closing DRC must not frame the closed finding");
    assert!(h.query_by_label_contains("Narrow view:").is_none());

    // Widening the pane afterwards also leaves the camera untouched.
    h.set_size(egui::vec2(1400., 900.));
    h.run();
    assert_eq!(h.state().views.active.camera.saved_state(), camera_before);
    assert!(!ends.iter().any(|&end| camera_shows(&h.state().views.active.camera, end)));
}

/// Turning to another DRC page while a narrow-pane finding frame is deferred clears the focused
/// finding and cancels the pending frame, so freeing the canvas does not frame a finding that is
/// no longer focused.
#[test]
fn drc_page_turn_cancels_deferred_narrow_pane_frame() {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let revision = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
    let top = layer_named(&h, "Top");
    let base = [Point { x_nm: 40_000_000, y_nm: 30_000_000 }, Point { x_nm: 45_000_000, y_nm: 30_000_000 }];
    for row in 0..24_i64 {
        let y = base[0].y_nm + row * 2_000_000;
        let width_nm = 50_000 + row * 1_000;
        let points = [Point { x_nm: base[0].x_nm, y_nm: y }, Point { x_nm: base[1].x_nm, y_nm: y }];
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":width_nm,"points":points,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
    }
    // This fixture needs the right-edge cards to cover the entire narrow PCB pane.
    h.state_mut().preferences.panel_placement = crate::preferences::PanelPlacement::WindowEdges;
    h.state_mut().preferences.panel_style = pcbcraft_chrome::workspace::PanelStyle::Compact;
    {
        use pcbcraft_chrome::editor::DockSide;
        let app = h.state_mut();
        let origin = app.views.active.id();
        let peer = app.views.open_at(origin, Some(DockSide::Right)).unwrap();
        let pcb = app.views.open_at(peer, Some(DockSide::Right)).unwrap();
        app.views.switch_workspace(pcb, crate::editor_view::Workspace::Board, &app.session);
        app.views.bind(pcb);
    }
    h.run();
    click(&mut h, "Analyze");
    click(&mut h, "Run design rules check");
    finish_drc(&mut h);
    click(&mut h, "Collapse Properties");
    let board = h.state().views.active.board.target.unwrap();
    let report = h.state().session.check_design(&json!({"board":board.board})).unwrap();
    let target = report["violations"].as_array().unwrap().iter().find(|v| v["kind"] == "track_width").unwrap();
    let track_id = target["items"][0].as_str().unwrap().to_owned();
    let ends = {
        let view = h.state().session.project().unwrap().board_view(board).unwrap();
        let track = view.tracks().iter().find(|track| track.id.to_string() == track_id).unwrap();
        [track.start, track.end]
    };
    let msg = target["message"].as_str().unwrap().to_owned();
    let label = format!("Track width · {msg}");

    h.set_size(egui::vec2(960., 460.));
    h.run();
    let origin = Point { x_nm: 0, y_nm: 0 };
    h.state_mut().views.active.camera.set_zoom(1.0);
    h.state_mut().views.active.camera.center_on(origin);
    h.run();
    let camera_before = h.state().views.active.camera.saved_state();

    h.get_by_label(&label).click();
    h.run();
    assert!(h.state().views.active.camera.has_pending_frame());
    assert!(h.state().views.active.board.drc.has_deferred_frame_hint());

    // Listing the first page again queues a read-only page check and drops the deferred frame.
    let revision = h.state().session.revision();
    h.state_mut().page_drc(Vec::new());
    assert_eq!(h.state().message, None);
    assert!(h.state().views.active.board.drc.pending());
    assert!(!h.state().views.active.board.drc.has_deferred_frame_hint());
    assert!(!h.state().views.active.camera.has_pending_frame(), "a page turn cancels the deferred frame");
    finish_drc(&mut h);
    assert_eq!(h.state().session.revision(), revision);

    // Widening the pane afterwards leaves the camera where it was.
    h.set_size(egui::vec2(1400., 900.));
    h.run();
    assert_eq!(h.state().views.active.camera.saved_state(), camera_before);
    assert!(!ends.iter().any(|&end| camera_shows(&h.state().views.active.camera, end)));
}

/// A zoomed Browser footprint pick replaces DRC's pending deferred frame and drops DRC ownership
/// so closing the DRC card does not cancel the Browser frame.
#[test]
fn drc_browser_zoom_pick_survives_closing_drc_card() {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let revision = h.state().session.revision();
    h.state_mut().run(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":revision}));
    let fp_pos = Point { x_nm: -60_000_000, y_nm: -40_000_000 };
    let (x_nm, y_nm) = (fp_pos.x_nm, fp_pos.y_nm);
    let symbol = h.state().session.project().unwrap().symbols().last().unwrap().id();
    let revision = h.state().session.revision();
    h.state_mut().run(
        PLACE_FOOTPRINT,
        &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":x_nm,"y_nm":y_nm,"expected_revision":revision}),
    );
    assert_eq!(h.state().message, None);
    let revision = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    let top = layer_named(&h, "Top");
    let base = [Point { x_nm: 40_000_000, y_nm: 30_000_000 }, Point { x_nm: 45_000_000, y_nm: 30_000_000 }];
    for row in 0..24_i64 {
        let y = base[0].y_nm + row * 2_000_000;
        let width_nm = 50_000 + row * 1_000;
        let points = [Point { x_nm: base[0].x_nm, y_nm: y }, Point { x_nm: base[1].x_nm, y_nm: y }];
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":width_nm,"points":points,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
    }
    // This fixture needs the right-edge cards to cover the entire narrow PCB pane.
    h.state_mut().preferences.panel_placement = crate::preferences::PanelPlacement::WindowEdges;
    h.state_mut().preferences.panel_style = pcbcraft_chrome::workspace::PanelStyle::Compact;
    {
        use pcbcraft_chrome::editor::DockSide;
        let app = h.state_mut();
        let origin = app.views.active.id();
        let peer = app.views.open_at(origin, Some(DockSide::Right)).unwrap();
        let pcb = app.views.open_at(peer, Some(DockSide::Right)).unwrap();
        app.views.switch_workspace(pcb, crate::editor_view::Workspace::Board, &app.session);
        app.views.bind(pcb);
    }
    h.run();
    click(&mut h, "Analyze");
    click(&mut h, "Run design rules check");
    finish_drc(&mut h);
    click(&mut h, "Collapse Properties");
    let board = h.state().views.active.board.target.unwrap();
    let fp = h.state().session.project().unwrap().board_view(board).unwrap().footprint_ids().next().unwrap();
    let report = h.state().session.check_design(&json!({"board":board.board})).unwrap();
    let target = report["violations"].as_array().unwrap().iter().find(|v| v["kind"] == "track_width").unwrap();
    let msg = target["message"].as_str().unwrap().to_owned();
    let label = format!("Track width · {msg}");

    h.set_size(egui::vec2(960., 460.));
    h.run();
    let origin = Point { x_nm: 0, y_nm: 0 };
    h.state_mut().views.active.camera.set_zoom(1.0);
    h.state_mut().views.active.camera.center_on(origin);
    h.run();

    h.get_by_label(&label).click();
    h.run();
    assert!(h.state().views.active.camera.has_pending_frame());
    assert!(h.state().views.active.board.drc.has_deferred_frame_hint());

    // So does a place chosen in another report.
    h.state_mut().focus_reported_items(fp_pos, board, std::slice::from_ref(&fp));
    assert!(h.state().views.active.camera.has_pending_frame(), "the report keeps its own deferred frame");
    assert!(!h.state().views.active.board.drc.has_deferred_frame_hint(), "the report takes the deferred frame over");
    h.run();
    h.get_by_label(&label).click();
    h.run();
    assert!(h.state().views.active.board.drc.has_deferred_frame_hint());

    // A zoomed Browser footprint pick in the same covered pane replaces the pending frame and
    // drops DRC's ownership of it.
    let ctx = h.ctx.clone();
    let source = h.state().views.active.id();
    let pick = crate::project_browser::Action::Footprint { board, id: fp.clone(), at: fp_pos, zoom: true };
    h.state_mut().queue_view_action(&ctx, source, crate::editor_windows::ViewAction::Browse(pick));
    h.state_mut().finish_view_actions(&ctx);
    assert!(h.state().views.active.camera.has_pending_frame(), "Browser pick keeps its own deferred frame");
    assert!(!h.state().views.active.board.drc.has_deferred_frame_hint(), "Browser pick clears DRC deferred-frame ownership");
    assert!(h.state().views.active.board.selection.contains(&fp));

    // Closing the DRC card frees canvas space without cancelling the Browser's queued frame.
    click(&mut h, "Close");
    assert!(!h.state().views.active.board.drc.open);
    assert!(!h.state().views.active.camera.has_pending_frame(), "closing DRC lets the uncovered pane apply the Browser frame");
    assert!(camera_shows(&h.state().views.active.camera, fp_pos), "closing DRC preserves and applies the Browser footprint frame");
    assert!(h.state().views.active.board.selection.contains(&fp));
}

/// If the board revision changes while a covered pane holds a deferred DRC frame, the stale frame
/// is invalidated before layout exposes canvas space so `set_uncovered` cannot apply old bounds.
#[test]
fn drc_stale_deferred_frame_cancelled_before_uncovering_layout() {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let revision = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
    let top = layer_named(&h, "Top");
    let base = [Point { x_nm: 40_000_000, y_nm: 30_000_000 }, Point { x_nm: 45_000_000, y_nm: 30_000_000 }];
    for row in 0..24_i64 {
        let y = base[0].y_nm + row * 2_000_000;
        let width_nm = 50_000 + row * 1_000;
        let points = [Point { x_nm: base[0].x_nm, y_nm: y }, Point { x_nm: base[1].x_nm, y_nm: y }];
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":width_nm,"points":points,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
    }
    // This fixture needs the right-edge cards to cover the entire narrow PCB pane.
    h.state_mut().preferences.panel_placement = crate::preferences::PanelPlacement::WindowEdges;
    h.state_mut().preferences.panel_style = pcbcraft_chrome::workspace::PanelStyle::Compact;
    {
        use pcbcraft_chrome::editor::DockSide;
        let app = h.state_mut();
        let origin = app.views.active.id();
        let peer = app.views.open_at(origin, Some(DockSide::Right)).unwrap();
        let pcb = app.views.open_at(peer, Some(DockSide::Right)).unwrap();
        app.views.switch_workspace(pcb, crate::editor_view::Workspace::Board, &app.session);
        app.views.bind(pcb);
    }
    h.run();
    click(&mut h, "Analyze");
    click(&mut h, "Run design rules check");
    finish_drc(&mut h);
    click(&mut h, "Collapse Properties");
    let board = h.state().views.active.board.target.unwrap();
    let report = h.state().session.check_design(&json!({"board":board.board})).unwrap();
    let target = report["violations"].as_array().unwrap().iter().find(|v| v["kind"] == "track_width").unwrap();
    let track_id = target["items"][0].as_str().unwrap().to_owned();
    let ends = {
        let view = h.state().session.project().unwrap().board_view(board).unwrap();
        let track = view.tracks().iter().find(|track| track.id.to_string() == track_id).unwrap();
        [track.start, track.end]
    };
    let msg = target["message"].as_str().unwrap().to_owned();
    let label = format!("Track width · {msg}");

    h.set_size(egui::vec2(960., 460.));
    h.run();
    let origin = Point { x_nm: 0, y_nm: 0 };
    h.state_mut().views.active.camera.set_zoom(1.0);
    h.state_mut().views.active.camera.center_on(origin);
    h.run();
    let camera_before = h.state().views.active.camera.saved_state();

    h.get_by_label(&label).click();
    h.run();
    assert!(h.state().views.active.camera.has_pending_frame());
    assert_eq!(h.state().views.active.camera.saved_state(), camera_before);

    // Mutate the board revision and expose canvas space before `drc.poll` runs at frame end.
    let revision = h.state().session.revision();
    let extra = [Point { x_nm: 0, y_nm: -10_000_000 }, Point { x_nm: 5_000_000, y_nm: -10_000_000 }];
    h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":250_000,"points":extra,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.set_size(egui::vec2(1400., 900.));
    h.run();

    assert!(!h.state().views.active.camera.has_pending_frame(), "stale DRC frame must be cancelled before layout");
    assert!(!h.state().views.active.board.drc.has_deferred_frame_hint());
    assert_eq!(h.state().views.active.camera.saved_state(), camera_before, "widening after a board edit must not apply stale track bounds");
    assert!(!ends.iter().any(|&end| camera_shows(&h.state().views.active.camera, end)));
}

/// When a view with a pending DRC deferred frame switches to Schematic and a board edit bumps the
/// revision, stale invalidation cancels the parked board camera's frame without disturbing any
/// pending Schematic camera frame, so switching back to Board and uncovering never applies old bounds.
#[test]
fn drc_stale_deferred_frame_cancelled_across_schematic_workspace_switch() {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let revision = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
    let top = layer_named(&h, "Top");
    let base = [Point { x_nm: 40_000_000, y_nm: 30_000_000 }, Point { x_nm: 45_000_000, y_nm: 30_000_000 }];
    for row in 0..24_i64 {
        let y = base[0].y_nm + row * 2_000_000;
        let width_nm = 50_000 + row * 1_000;
        let points = [Point { x_nm: base[0].x_nm, y_nm: y }, Point { x_nm: base[1].x_nm, y_nm: y }];
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":width_nm,"points":points,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
    }
    // This fixture needs the right-edge cards to cover the entire narrow PCB pane.
    h.state_mut().preferences.panel_placement = crate::preferences::PanelPlacement::WindowEdges;
    h.state_mut().preferences.panel_style = pcbcraft_chrome::workspace::PanelStyle::Compact;
    let pcb = {
        use pcbcraft_chrome::editor::DockSide;
        let app = h.state_mut();
        let origin = app.views.active.id();
        let peer = app.views.open_at(origin, Some(DockSide::Right)).unwrap();
        let pcb = app.views.open_at(peer, Some(DockSide::Right)).unwrap();
        app.views.switch_workspace(pcb, crate::editor_view::Workspace::Board, &app.session);
        app.views.bind(pcb);
        pcb
    };
    h.run();
    click(&mut h, "Analyze");
    click(&mut h, "Run design rules check");
    finish_drc(&mut h);
    click(&mut h, "Collapse Properties");
    let board = h.state().views.active.board.target.unwrap();
    let report = h.state().session.check_design(&json!({"board":board.board})).unwrap();
    let target = report["violations"].as_array().unwrap().iter().find(|v| v["kind"] == "track_width").unwrap();
    let track_id = target["items"][0].as_str().unwrap().to_owned();
    let ends = {
        let view = h.state().session.project().unwrap().board_view(board).unwrap();
        let track = view.tracks().iter().find(|track| track.id.to_string() == track_id).unwrap();
        [track.start, track.end]
    };
    let msg = target["message"].as_str().unwrap().to_owned();
    let label = format!("Track width · {msg}");

    h.set_size(egui::vec2(960., 460.));
    h.run();
    let origin = Point { x_nm: 0, y_nm: 0 };
    h.state_mut().views.active.camera.set_zoom(1.0);
    h.state_mut().views.active.camera.center_on(origin);
    h.run();
    let camera_before = h.state().views.active.camera.saved_state();

    h.get_by_label(&label).click();
    h.run();
    assert!(h.state().views.active.camera.has_pending_frame());
    assert!(h.state().views.active.board.drc.has_deferred_frame_hint());

    // Switch the same view to Schematic, parking the board camera with DRC's deferred frame, and
    // queue an unrelated deferred frame on the active Schematic camera.
    {
        let app = h.state_mut();
        app.views.switch_workspace(pcb, crate::editor_view::Workspace::Schematic, &app.session);
    }
    assert!(h.state_mut().views.active.camera.request_frame(egui::Rect::from_center_size(egui::pos2(0., 0.), egui::vec2(20., 20.))));
    assert!(h.state().views.active.camera.has_pending_frame());
    assert!(h.state().views.active.board.drc.has_deferred_frame_hint());

    // Mutate the board revision while the view is showing Schematic: stale invalidation must
    // cancel the parked board camera's frame and leave the Schematic camera's frame intact.
    let revision = h.state().session.revision();
    let extra = [Point { x_nm: 0, y_nm: -10_000_000 }, Point { x_nm: 5_000_000, y_nm: -10_000_000 }];
    h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":250_000,"points":extra,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    assert!(!h.state().views.active.board.drc.has_deferred_frame_hint());
    assert!(h.state().views.active.camera.has_pending_frame(), "board DRC invalidation must not cancel the Schematic camera's pending frame");

    // Switching back to Board and uncovering must not apply the cancelled stale track bounds.
    {
        let app = h.state_mut();
        app.views.switch_workspace(pcb, crate::editor_view::Workspace::Board, &app.session);
    }
    assert!(!h.state().views.active.camera.has_pending_frame(), "parked board DRC frame must already be cancelled");
    h.set_size(egui::vec2(1400., 900.));
    h.run();
    assert_eq!(h.state().views.active.camera.saved_state(), camera_before, "returning to Board after edit must not apply stale DRC bounds");
    assert!(!ends.iter().any(|&end| camera_shows(&h.state().views.active.camera, end)));
}

/// A zoomed Browser Schematic pick in a view whose board camera is parked with a DRC deferred
/// frame must not clear DRC's deferred-frame ownership, so closing DRC after returning to Board
/// still cancels the parked board DRC frame.
#[test]
fn drc_schematic_browser_zoom_pick_preserves_parked_board_drc_ownership() {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let revision = h.state().session.revision();
    h.state_mut().run(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    let revision = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    let top = layer_named(&h, "Top");
    let base = [Point { x_nm: 40_000_000, y_nm: 30_000_000 }, Point { x_nm: 45_000_000, y_nm: 30_000_000 }];
    for row in 0..24_i64 {
        let y = base[0].y_nm + row * 2_000_000;
        let width_nm = 50_000 + row * 1_000;
        let points = [Point { x_nm: base[0].x_nm, y_nm: y }, Point { x_nm: base[1].x_nm, y_nm: y }];
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":width_nm,"points":points,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
    }
    // This fixture needs the right-edge cards to cover the entire narrow PCB pane.
    h.state_mut().preferences.panel_placement = crate::preferences::PanelPlacement::WindowEdges;
    h.state_mut().preferences.panel_style = pcbcraft_chrome::workspace::PanelStyle::Compact;
    let pcb = {
        use pcbcraft_chrome::editor::DockSide;
        let app = h.state_mut();
        let origin = app.views.active.id();
        let peer = app.views.open_at(origin, Some(DockSide::Right)).unwrap();
        let pcb = app.views.open_at(peer, Some(DockSide::Right)).unwrap();
        app.views.switch_workspace(pcb, crate::editor_view::Workspace::Board, &app.session);
        app.views.bind(pcb);
        pcb
    };
    h.run();
    click(&mut h, "Analyze");
    click(&mut h, "Run design rules check");
    finish_drc(&mut h);
    click(&mut h, "Collapse Properties");
    let board = h.state().views.active.board.target.unwrap();
    let report = h.state().session.check_design(&json!({"board":board.board})).unwrap();
    let target = report["violations"].as_array().unwrap().iter().find(|v| v["kind"] == "track_width").unwrap();
    let track_id = target["items"][0].as_str().unwrap().to_owned();
    let ends = {
        let view = h.state().session.project().unwrap().board_view(board).unwrap();
        let track = view.tracks().iter().find(|track| track.id.to_string() == track_id).unwrap();
        [track.start, track.end]
    };
    let msg = target["message"].as_str().unwrap().to_owned();
    let label = format!("Track width · {msg}");

    h.set_size(egui::vec2(960., 460.));
    h.run();
    let origin = Point { x_nm: 0, y_nm: 0 };
    h.state_mut().views.active.camera.set_zoom(1.0);
    h.state_mut().views.active.camera.center_on(origin);
    h.run();
    let camera_before = h.state().views.active.camera.saved_state();

    h.get_by_label(&label).click();
    h.run();
    assert!(h.state().views.active.camera.has_pending_frame());
    assert!(h.state().views.active.board.drc.has_deferred_frame_hint());

    // Switch this view to Schematic and execute a zoomed Browser Schematic pick on the same view.
    let (sheet, pick) = {
        let project = h.state().session.project().unwrap();
        let sheet = project.sheets().next().unwrap().target;
        let symbol = project.for_sheet(sheet).unwrap().symbols()[0].clone();
        (sheet, crate::project_browser::Pick { id: symbol.id(), wire: false, at: symbol.position })
    };
    {
        let app = h.state_mut();
        app.views.switch_workspace(pcb, crate::editor_view::Workspace::Schematic, &app.session);
    }
    let ctx = h.ctx.clone();
    let browse = crate::project_browser::Action::Schematic { sheet, pick, zoom: true };
    h.state_mut().queue_view_action(&ctx, pcb, crate::editor_windows::ViewAction::Browse(browse));
    h.state_mut().finish_view_actions(&ctx);
    assert_eq!(h.state().views.active.id(), pcb);
    assert_eq!(h.state().views.active.workspace, crate::editor_view::Workspace::Schematic);
    assert!(h.state().views.active.camera.has_pending_frame(), "Browser pick queues its frame on the Schematic camera");
    assert!(
        h.state().views.active.board.drc.has_deferred_frame_hint(),
        "Schematic Browser pick must not clear DRC ownership of the parked board camera's deferred frame"
    );

    // Return to Board while still covered and close DRC: DRC still owns the parked board frame
    // and cancels it cleanly so uncovering does not jump to the closed finding.
    {
        let app = h.state_mut();
        app.views.switch_workspace(pcb, crate::editor_view::Workspace::Board, &app.session);
    }
    h.run();
    assert!(h.state().views.active.camera.has_pending_frame());
    assert!(h.state().views.active.board.drc.has_deferred_frame_hint());
    click(&mut h, "Close");
    assert!(!h.state().views.active.board.drc.open);
    assert!(!h.state().views.active.camera.has_pending_frame(), "closing DRC cancels the still-owned parked board DRC frame");
    h.set_size(egui::vec2(1400., 900.));
    h.run();
    assert_eq!(h.state().views.active.camera.saved_state(), camera_before);
    assert!(!ends.iter().any(|&end| camera_shows(&h.state().views.active.camera, end)));
}

/// Canceling a pending DRC rerun via Escape clears the retained report's focused row, cancels
/// its queued deferred camera frame, and prevents later sync or widening from recreating the
/// hidden-layer cue or jumping the camera.
#[test]
fn drc_escape_cancel_clears_focus_cue_and_cancels_deferred_frame() {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let revision = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
    let bottom = layer_named(&h, "Bottom");
    let base = [Point { x_nm: 40_000_000, y_nm: 30_000_000 }, Point { x_nm: 45_000_000, y_nm: 30_000_000 }];
    for row in 0..24_i64 {
        let y = base[0].y_nm + row * 2_000_000;
        let width_nm = 50_000 + row * 1_000;
        let points = [Point { x_nm: base[0].x_nm, y_nm: y }, Point { x_nm: base[1].x_nm, y_nm: y }];
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":bottom,"width_nm":width_nm,"points":points,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
    }
    // This fixture needs the right-edge cards to cover the entire narrow PCB pane.
    h.state_mut().preferences.panel_placement = crate::preferences::PanelPlacement::WindowEdges;
    h.state_mut().preferences.panel_style = pcbcraft_chrome::workspace::PanelStyle::Compact;
    {
        use pcbcraft_chrome::editor::DockSide;
        let app = h.state_mut();
        let origin = app.views.active.id();
        let peer = app.views.open_at(origin, Some(DockSide::Right)).unwrap();
        let pcb = app.views.open_at(peer, Some(DockSide::Right)).unwrap();
        app.views.switch_workspace(pcb, crate::editor_view::Workspace::Board, &app.session);
        app.views.bind(pcb);
    }
    h.run();
    h.state_mut().views.active.board.hidden_layers.insert(bottom);
    click(&mut h, "Analyze");
    click(&mut h, "Run design rules check");
    finish_drc(&mut h);
    click(&mut h, "Collapse Properties");
    let board = h.state().views.active.board.target.unwrap();
    let report = h.state().session.check_design(&json!({"board":board.board})).unwrap();
    let (index, target) = report["violations"].as_array().unwrap().iter().enumerate().find(|(_, v)| v["kind"] == "track_width").unwrap();
    let at_point = Point { x_nm: target["at"]["x_nm"].as_i64().unwrap(), y_nm: target["at"]["y_nm"].as_i64().unwrap() };

    h.set_size(egui::vec2(960., 460.));
    h.run();
    let origin = Point { x_nm: 0, y_nm: 0 };
    h.state_mut().views.active.camera.set_zoom(1.0);
    h.state_mut().views.active.camera.center_on(origin);
    h.run();
    let camera_before = h.state().views.active.camera.saved_state();

    // Start a same-revision rerun, focus a retained Bottom row while covered, then cancel via Escape.
    h.state_mut().run_drc();
    h.state_mut().focus_drc_finding(at_point, board, index);
    assert!(h.state().views.active.board.drc.pending());
    assert!(h.state().views.active.camera.has_pending_frame());
    assert!(h.state().views.active.board.drc.has_deferred_frame_hint());
    assert!(h.state().views.active.board.drc.markers(Some(board), &h.state().session).iter().any(|(_, focused)| *focused));

    h.key_press(Key::Escape);
    h.step();
    assert!(!h.state().views.active.board.drc.pending());
    assert!(!h.state().views.active.camera.has_pending_frame(), "Escape cancel drops the DRC-owned deferred frame");
    assert!(!h.state().views.active.board.drc.has_deferred_frame_hint());
    assert!(h.state().views.active.board.drc.markers(Some(board), &h.state().session).iter().all(|(_, focused)| !focused));

    // Widening and syncing afterwards must neither move the camera nor recreate the Bottom cue.
    h.set_size(egui::vec2(1400., 900.));
    h.run();
    assert_eq!(h.state().views.active.camera.saved_state(), camera_before);
    assert!(h.query_by_label_contains("hidden layer(s)").is_none(), "sync must not recreate the Bottom cue after cancel");
}

/// Focusing a bare-footprint courtyard overlap finding with hidden Bottom copper and default-hidden
/// Back courtyard / Back fabrication graphics frames the footprints, shows the read-only
/// hidden-layer cue in stackup/group order, and leaves layer visibility and project state untouched.
#[test]
fn drc_bare_footprint_courtyard_overlap_shows_read_only_hidden_layer_cue() {
    let mut h = routable();
    let footprints: Vec<_> = {
        let board = h.state().session.project().unwrap().boards().next().unwrap();
        board.footprints().map(|fp| fp.id).collect()
    };
    assert_eq!(footprints.len(), 2);
    for (index, id) in footprints.iter().enumerate() {
        let revision = h.state().session.revision();
        h.state_mut().run(
            pcbcraft_engine::SET_FOOTPRINT_TRANSFORM,
            &json!({"footprint":id,"x_nm":(index as i64) * 1_950_000,"y_nm":0,"rotation":0,"side":"back","expected_revision":revision}),
        );
        assert_eq!(h.state().message, None);
    }
    h.run();

    click(&mut h, "Analyze");
    click(&mut h, "Run design rules check");
    finish_drc(&mut h);
    let bottom = layer_named(&h, "Bottom");
    let back_courtyard = layer_named(&h, "Back courtyard");
    let back_fabrication = layer_named(&h, "Back fabrication");
    assert!(h.state().views.active.board.hidden_layers.contains(&back_courtyard), "courtyard starts hidden by default");
    assert!(h.state().views.active.board.hidden_layers.contains(&back_fabrication), "fabrication starts hidden by default");
    h.state_mut().views.active.board.hidden_layers.insert(bottom);
    h.state_mut().views.active.camera.center_on(Point { x_nm: -150_000_000, y_nm: -150_000_000 });
    h.run();
    let hidden_before = h.state().views.active.board.hidden_layers.clone();
    let state = |h: &Harness<'_, PcbApp>| {
        let app = h.state();
        (
            app.session.revision(),
            app.files.dirty(&app.session),
            app.session.available("edit.undo"),
            encode_documents(app.session.snapshot().unwrap()).unwrap(),
        )
    };
    let before = state(&h);

    click_drc_row(&mut h, engine::board::drc::Kind::CourtyardOverlap);
    h.run();
    assert!(camera_shows(&h.state().views.active.camera, Point { x_nm: 0, y_nm: 0 }), "bare footprint finding is framed");
    assert_eq!(h.state().views.active.board.hidden_layers, hidden_before, "focus never auto-unhides layers");
    assert_eq!(state(&h), before, "focus edits nothing");
    assert!(
        h.query_by_label_contains("Finding includes objects on hidden layer(s): Bottom, Back courtyard, Back fabrication.").is_some(),
        "bare footprint cue lists hidden copper, courtyard, and fabrication layers in stackup/group order"
    );
}

/// Vias of different sizes show their sizes as "Mixed" and offer no field that would overwrite
/// the other dimension; vias of one size stay editable.
#[test]
fn mixed_via_sizes_are_read_only_in_properties() {
    let mut h = routable();
    for (x, pad) in [(2_540_000, 600_000), (5_080_000, 800_000)] {
        let revision = h.state().session.revision();
        h.state_mut().run(
            pcbcraft_engine::ADD_VIA,
            &json!({"at":{"x_nm":x,"y_nm":-1_270_000},"via_diameter_nm":pad,"via_drill_nm":300_000,"expected_revision":revision}),
        );
    }
    h.run();
    let ids: std::collections::BTreeSet<_> = vias(&h).iter().map(|via| via.id).collect();
    h.state_mut().views.active.board.tracks.selected = ids.clone();
    h.run();
    assert_eq!(h.get_all_by_label("Mixed").count(), 2);
    assert!(h.query_by_label("Selected via pad").is_none() && h.query_by_label("Selected via drill").is_none());
    h.state_mut().views.active.board.tracks.selected = ids.into_iter().take(1).collect();
    h.run();
    assert!(h.query_by_label("Selected via pad").is_some() && h.query_by_label("Mixed").is_none());
}

/// Outputs explains a missing outline, then captures the engine's complete ZIP without editing.
/// Injected outcomes exercise the notices, not the native dialog or browser runtime.
#[test]
fn outputs_export_one_archive_of_fabrication_files() {
    let mut h = routable();
    h.state_mut().preferences.open_manufacturing_after_export = false;
    click(&mut h, "Manufacture");
    click(&mut h, "Configure fabrication outputs");
    click(&mut h, "Generate ZIP");
    assert!(h.query_by_label_contains("closed Board Outline").is_some());
    assert!(h.state().fabrication_exports.captured.is_none());
    click(&mut h, "Cancel");
    let outline = layer_named(&h, "Board Outline");
    let revision = h.state().session.revision();
    let p = |x: i64, y: i64| json!({"x_nm":x,"y_nm":y});
    h.state_mut().run(
        pcbcraft_engine::ADD_DRAWING,
        &json!({"layer":outline,"points":[p(-5_000_000,-5_000_000),p(15_000_000,-5_000_000),p(15_000_000,5_000_000),p(-5_000_000,5_000_000)],"closed":true,"expected_revision":revision}),
    );
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click(&mut h, "Manufacture");
    click(&mut h, "Configure fabrication outputs");
    click(&mut h, "Generate ZIP");
    assert_eq!(h.state().message, None);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before, "exporting edits nothing");
    let (name, archive) = h.state().fabrication_exports.captured.clone().expect("an archive was handed to the save worker");
    assert!(name.ends_with("-fabrication.zip"), "{name}");
    let package = pcbcraft_engine::board::fabrication::review::Package::read(archive.bytes()).unwrap();
    assert!(package.selected_outputs);
    assert!(package.findings.is_empty());
    assert!(package.layers.iter().any(|layer| layer.name.ends_with("-Top.gbr")));
    assert!(package.layers.iter().any(|layer| layer.name.ends_with("-PTH.drl")));
    assert!(h.state().fabrication_exports.busy());
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(name.into()))).unwrap();
    h.run();
    assert!(!h.state().fabrication_exports.busy());
    let writes_notice = "Saved fabrication ZIP";
    assert!(h.query_by_label(writes_notice).is_some(), "the board status bar shows file results");
    click(&mut h, "Manufacture");
    click(&mut h, "Configure fabrication outputs");
    click(&mut h, "Generate ZIP");
    assert!(h.state().fabrication_exports.busy());
    assert!(h.state().file_notice.is_none(), "a new attempt clears the previous success notice");
    assert!(h.query_by_label(writes_notice).is_none());
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Cancelled)).unwrap();
    h.run();
    assert!(!h.state().fabrication_exports.busy());
    assert!(h.state().file_notice.is_none() && h.state().message.is_none(), "cancellation is quiet");
    assert!(h.query_by_label(writes_notice).is_none());
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before, "cancelling edits nothing");
    click(&mut h, "Manufacture");
    click(&mut h, "Configure fabrication outputs");
    click(&mut h, "Generate ZIP");
    h.state_mut().fabrication_exports.complete_captured(Err("Archive published, but syncing its directory failed".into())).unwrap();
    h.run();
    assert!(h.state().message.as_deref().unwrap().contains("syncing its directory failed"));
    assert!(h.state().file_notice.is_none());
    assert!(h.query_by_label(writes_notice).is_none());
    click(&mut h, "Manufacture");
    click(&mut h, "Configure fabrication outputs");
    click(&mut h, "Generate ZIP");
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::DownloadRequested)).unwrap();
    h.run();
    assert_eq!(h.state().file_notice.as_deref(), Some("Requested fabrication ZIP download; check your browser"));
    assert!(h.query_by_label(writes_notice).is_none());
}

/// A routed board with a closed outline and one saved recipe for its top copper, outline and drills.
fn recipe_harness<'a>() -> Harness<'a, PcbApp> {
    let mut h = routable();
    let outline = layer_named(&h, "Board Outline");
    let top = layer_named(&h, "Top");
    let board = h.state().session.project().unwrap().board_target().unwrap().board;
    let p = |x: i64, y: i64| json!({"x_nm":x,"y_nm":y});
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_DRAWING,
        &json!({"layer":outline,"points":[p(-5_000_000,-5_000_000),p(15_000_000,-5_000_000),p(15_000_000,5_000_000),p(-5_000_000,5_000_000)],"closed":true,"expected_revision":revision}),
    );
    let recipe = uuid::Uuid::from_u128(0x0102_0304_0506_4708_890a_0b0c_0d0e_0f10);
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::SET_OUTPUT_RECIPE,
        &json!({
            "recipe": recipe,
            "expected_revision": revision,
            "content": {
                "name": "Prototype",
                "board": board,
                "units": "mm",
                "file_stem": "proto",
                "gerber_layers": [top, outline],
                "drill": true
            }
        }),
    );
    h.run();
    assert_eq!(h.state().message, None);
    h
}

/// The Manufacture → Fabrication menu lists saved output recipes and exports a recipe ZIP
/// through the captured fabrication path without editing the project.
#[test]
fn manufacture_menu_exports_saved_output_recipe_archive() {
    let mut h = recipe_harness();
    h.state_mut().preferences.open_manufacturing_after_export = false;
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click(&mut h, "Manufacture");
    click(&mut h, "Fabrication menu");
    click(&mut h, "Prototype");
    assert_eq!(h.state().message, None);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before, "exporting a recipe edits nothing");
    let (name, archive) = h.state().fabrication_exports.captured.clone().expect("a recipe archive was handed to the save worker");
    assert_eq!(name, "proto-fabrication.zip");
    assert!(archive.bytes().starts_with(b"PK\x03\x04"), "captured recipe export is a ZIP archive");
    let package = pcbcraft_engine::board::fabrication::review::Package::read(archive.bytes()).unwrap();
    assert!(package.selected_outputs);
    assert!(package.findings.is_empty(), "{:?}", package.findings);
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive.bytes())).unwrap();
    let mut members = std::collections::BTreeMap::new();
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index).unwrap();
        let member_name = entry.name().unwrap().into_owned();
        let mut contents = String::new();
        std::io::Read::read_to_string(&mut entry, &mut contents).unwrap();
        members.insert(member_name, contents);
    }
    let gerber_names: Vec<&str> = members.keys().filter(|name| name.ends_with(".gbr")).map(String::as_str).collect();
    assert_eq!(gerber_names, ["proto-Outline.gbr", "proto-Top.gbr"]);
    for gerber in gerber_names {
        let contents = &members[gerber];
        assert!(contents.contains("%TF.CreationDate,"), "{gerber} missing CreationDate header");
        assert!(contents.contains("%TF.ProjectId,"), "{gerber} missing ProjectId header");
    }
    assert!(members.contains_key("proto-PTH.drl"));
    assert!(h.state().fabrication_exports.busy());
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(name.into()))).unwrap();
    h.run();
    assert!(!h.state().fabrication_exports.busy());
}

/// A saved recipe ZIP, whose Gerbers carry creation date and project ID attributes, opens in
/// the Manufacturing pane with its copper, outline and drill layers and no read error.
#[test]
fn manufacturing_pane_opens_a_saved_recipe_archive() {
    let mut h = recipe_harness();
    h.state_mut().preferences.open_manufacturing_after_export = false;
    click(&mut h, "Manufacture");
    click(&mut h, "Fabrication menu");
    click(&mut h, "Prototype");
    let (_, archive) = h.state().fabrication_exports.captured.clone().expect("a recipe archive was handed to the save worker");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("proto-fabrication.zip");
    std::fs::write(&path, archive.bytes()).unwrap();
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(path))).unwrap();
    h.run();

    click(&mut h, "Choose workspace");
    click(&mut h, "Open Manufacturing beside current view");
    let view = h.state().views.active.id();
    click(&mut h, "Open the last saved fabrication ZIP");
    let inspect = |app: &PcbApp| {
        app.views.view(view).unwrap().manufacturing.as_ref().unwrap().inspect(&app.manufacturing_files, &app.manufacturing_checks, view)
    };
    for _ in 0..120 {
        h.run();
        let state = inspect(h.state());
        if !state["package"].is_null() || !state["error"].is_null() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let state = inspect(h.state());
    assert!(state["error"].is_null(), "{state:#}");
    assert_eq!(state["package"]["filename"], "proto-fabrication.zip", "{state:#}");
    let roles: Vec<&str> = state["package"]["layers"].as_array().unwrap().iter().filter_map(|layer| layer["role"].as_str()).collect();
    for role in ["top_copper", "plated_drill"] {
        assert!(roles.contains(&role), "{role} missing: {state:#}");
    }
}

/// Right-click cancels a copper move without editing, and the ribbon's Move starts one when only
/// copper is selected, anchoring on the selection.
#[test]
fn right_click_cancels_and_ribbon_starts_copper_moves() {
    let mut h = routable();
    let track = add_track(&mut h, Point { x_nm: 2_540_000, y_nm: 2_540_000 }, Point { x_nm: 7_620_000, y_nm: 2_540_000 });
    let middle = at(&h, Point { x_nm: 5_080_000, y_nm: 2_540_000 });
    click_canvas_at(&mut h, middle);
    assert_eq!(h.state().views.active.board.tracks.selected, std::collections::BTreeSet::from([track]));
    let revision = h.state().session.revision();
    h.hover_at(middle);
    h.run();
    h.key_press(Key::M);
    h.run();
    assert!(h.state().views.active.board.tracks.busy());
    h.event(egui::Event::PointerButton { pos: middle, button: egui::PointerButton::Secondary, pressed: true, modifiers: Modifiers::NONE });
    h.event(egui::Event::PointerButton { pos: middle, button: egui::PointerButton::Secondary, pressed: false, modifiers: Modifiers::NONE });
    h.run();
    assert!(!h.state().views.active.board.tracks.busy(), "right-click ended the move");
    let elsewhere = at(&h, Point { x_nm: 6_350_000, y_nm: 1_270_000 });
    click_canvas_at(&mut h, elsewhere);
    assert_eq!(h.state().session.revision(), revision, "the next click does not commit a cancelled move");

    click_canvas_at(&mut h, middle);
    assert!(!h.get_by_label("Move selected PCB items or text").accesskit_node().is_disabled(), "Move is offered for selected copper");
    click(&mut h, "Move selected PCB items or text");
    assert!(h.state().views.active.board.tracks.busy(), "the ribbon started a copper move");
}

/// View › Flip view mirrors this view left-to-right around the centered point, keeps the zoom,
/// and maps pointer picks back to the same model points, so clicks still select what they hit.
#[test]
fn flip_view_mirrors_drawing_and_picking_without_editing() {
    let mut h = routable();
    let left = Point { x_nm: 2_540_000, y_nm: 2_540_000 };
    let right = Point { x_nm: 7_620_000, y_nm: 2_540_000 };
    let track = add_track(&mut h, left, right);
    let revision = h.state().session.revision();
    let (left_before, right_before) = (at(&h, left), at(&h, right));
    assert!(left_before.x < right_before.x);
    click(&mut h, "View");
    click(&mut h, "View the board from below");
    assert!(h.state().views.active.camera.mirrored());
    let (left_after, right_after) = (at(&h, left), at(&h, right));
    assert!(left_after.x > right_after.x, "model X now runs right to left");
    assert!(((right_before - left_before).length() - (left_after - right_after).length()).abs() < 0.01, "the zoom is unchanged");
    assert!(h.query_by_label_contains("Bottom view").is_some());
    h.state_mut().message = Some("Test board error".into());
    h.run();
    assert!(h.query_by_label("Test board error").is_some());
    assert!(h.query_by_label("Bottom view").is_some(), "an error does not hide the mirrored orientation");
    h.state_mut().message = None;
    h.run();
    // Flip back before selecting: selection changes the Properties card, which moves the
    // uncovered canvas center that flipping reflects about.
    click(&mut h, "View");
    click(&mut h, "View the board from below");
    assert!(!h.state().views.active.camera.mirrored());
    assert!((at(&h, left) - left_before).length() < 0.5, "flipping back restores the view");
    click(&mut h, "View");
    click(&mut h, "View the board from below");
    let middle = at(&h, Point { x_nm: 5_080_000, y_nm: 2_540_000 });
    click_canvas_at(&mut h, middle);
    assert_eq!(h.state().views.active.board.tracks.selected, std::collections::BTreeSet::from([track]), "picking follows the mirror");
    click(&mut h, "View");
    click(&mut h, "View the board from below");
    assert!(!h.state().views.active.camera.mirrored());
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    h.state_mut().run_window_command(&ctx, "view.set_board_flipped", &json!({"view":view,"flipped":true})).unwrap();
    assert!(h.state().views.active.camera.mirrored(), "live MCP flips through the same handler");
    assert!(h.state_mut().run_window_command(&ctx, "view.set_board_flipped", &json!({"view":999,"flipped":true})).is_err());
    assert_eq!(h.state().session.revision(), revision, "flipping never edits the project");
}

/// Ctrl+Shift+M measures between snapped pad centers in either view without selecting or editing;
/// Esc clears the ruler, then leaves the tool, while flipped orientation remains visible.
#[test]
fn measure_reports_the_distance_between_snapped_points() {
    for flipped in [false, true] {
        let mut h = routable();
        h.state_mut().views.active.camera.set_mirrored(flipped);
        h.run();
        h.state_mut().preferences.units = pcbcraft_chrome::units::Unit::Mm;
        let line = airwires(&h)[0].clone();
        let (a, b) = (line.from.position, line.to.position);
        let revision = h.state().session.revision();
        h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::M);
        h.run();
        assert!(h.state().views.active.board.measure.tool);
        assert_eq!(h.query_by_label("Bottom view").is_some(), flipped);
        let near_a = at(&h, a) + egui::vec2(2., 1.);
        click_canvas_at(&mut h, near_a);
        h.run_steps(20);
        let near_b = at(&h, b) + egui::vec2(-2., 1.);
        click_canvas_at(&mut h, near_b);
        h.run_steps(20);
        let expected = crate::board_measure::label(a, b, pcbcraft_chrome::units::Unit::Mm);
        let painted = h.output().shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.job.text == expected));
        assert!(painted, "the ruler shows {expected}");
        assert!(h.state().views.active.board.selection.is_empty() && h.state().views.active.board.tracks.selected.is_empty());
        assert_eq!(h.state().session.revision(), revision, "measuring edits nothing");
        h.key_press(Key::Escape);
        h.run();
        assert!(h.state().views.active.board.measure.tool, "the first Esc clears the ruler");
        h.key_press(Key::Escape);
        h.run();
        assert!(!h.state().views.active.board.measure.tool);
    }
}

/// A ruler owns canvas input without changing an existing mixed selection. Delete, Cut, Flip and
/// the shared delete action cannot mutate its footprints or copper until measurement is left.
#[test]
fn measure_preserves_mixed_selection_against_delete_and_cut() {
    let mut h = routable();
    add_track(&mut h, Point { x_nm: 2_540_000, y_nm: 2_540_000 }, Point { x_nm: 7_620_000, y_nm: 2_540_000 });
    h.state_mut().select_all_board();
    h.run();
    assert!(!h.state().views.active.board.selection.is_empty());
    assert!(!h.state().views.active.board.tracks.selected.is_empty());
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click(&mut h, "Analyze");
    click(&mut h, "Measure distance");
    h.key_press(Key::Delete);
    h.run();
    h.event(egui::Event::Cut);
    h.run();
    h.key_press(Key::F);
    h.run();
    h.state_mut().delete_board_items();
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    assert!(!h.state().views.active.board.selection.is_empty());
    assert!(!h.state().views.active.board.tracks.selected.is_empty());
    assert!(h.state().views.active.board.measure.tool);
    h.key_press(Key::Escape);
    h.run();
    assert!(!h.state().views.active.board.measure.tool);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// F flips the hovered footprint to the bottom in one edit, Properties shows its side, the
/// ribbon's Flip turns it back, and F during an M move flips the draft committed with the move.
#[test]
fn f_flips_footprints_between_sides() {
    let mut h = routable();
    let (id, position) = {
        let project = h.state().session.project().unwrap();
        let f = project.boards().next().unwrap().footprints().next().unwrap();
        (f.id.clone(), f.position)
    };
    let bottom =
        |h: &Harness<'_, PcbApp>| h.state().session.project().unwrap().boards().next().unwrap().footprints().find(|f| f.id == id).unwrap().bottom;
    let revision = h.state().session.revision();
    h.hover_at(at(&h, position));
    h.run();
    h.key_press(Key::F);
    h.run();
    assert!(bottom(&h), "F flipped the hovered footprint");
    assert_eq!(h.state().session.revision(), revision + 1);
    let center = at(&h, position);
    click_canvas_at(&mut h, center);
    assert!(h.query_by_label("Bottom").is_some(), "Properties shows the side");
    click_ribbon(&mut h, "Flip footprint to the other side", "Modify", "Flip");
    assert!(!bottom(&h), "the ribbon flips it back");
    assert_eq!(h.state().session.revision(), revision + 2);

    h.hover_at(at(&h, position));
    h.run();
    h.key_press(Key::M);
    h.run();
    h.key_press(Key::F);
    h.run();
    assert_eq!(h.state().session.revision(), revision + 2, "a flipped draft is not an edit yet");
    let target = at(&h, Point { x_nm: position.x_nm + 1_270_000, y_nm: position.y_nm });
    click_canvas_at(&mut h, target);
    assert_eq!(h.state().session.revision(), revision + 3, "the move and the flip are one edit");
    assert!(bottom(&h));
}

/// Properties edits a selected footprint's X, Y, rotation and side exactly, each as one
/// transform edit that keeps the other values.
#[test]
fn properties_set_exact_footprint_position_rotation_and_side() {
    let mut h = routable();
    h.state_mut().preferences.units = pcbcraft_chrome::units::Unit::Mm;
    let (id, position) = {
        let project = h.state().session.project().unwrap();
        let f = project.boards().next().unwrap().footprints().next().unwrap();
        (f.id.clone(), f.position)
    };
    let placed = |h: &Harness<'_, PcbApp>| {
        let project = h.state().session.project().unwrap();
        let f = project.boards().next().unwrap().footprints().find(|f| f.id == id).unwrap();
        (f.position, f.rotation, f.bottom)
    };
    let center = at(&h, position);
    click_canvas_at(&mut h, center);
    let revision = h.state().session.revision();
    let set = |h: &mut Harness<'_, PcbApp>, label: &str, text: &str| {
        h.get_by_label(label).click();
        h.run();
        h.get_by_label(label).type_text(text);
        h.run();
        h.key_press(Key::Enter);
        h.run();
    };
    set(&mut h, "Footprint X", "12.7");
    assert_eq!(placed(&h), (Point { x_nm: 12_700_000, y_nm: position.y_nm }, 0, false));
    set(&mut h, "Footprint Y", "-2.54");
    assert_eq!(placed(&h).0, Point { x_nm: 12_700_000, y_nm: -2_540_000 });
    set(&mut h, "Footprint rotation", "90");
    assert_eq!(placed(&h).1, 90);
    click(&mut h, "Bottom");
    assert_eq!(placed(&h), (Point { x_nm: 12_700_000, y_nm: -2_540_000 }, 90, true));
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 4, "one edit per field");

    // Rotations wrap into 0–359°.
    set(&mut h, "Footprint rotation", "-90");
    assert_eq!(placed(&h).1, 270);
    set(&mut h, "Footprint rotation", "360");
    assert_eq!(placed(&h).1, 0);
    assert_eq!(h.state().message, None);

    // #281: a coordinate past the board range or with an unknown unit is refused with an error
    // instead of being clamped, leaving the model and history unchanged; Escape restores the value.
    let revision = h.state().session.revision();
    set(&mut h, "Footprint X", "5000");
    assert!(h.query_by_label("Enter -987.3 mm to 987.3 mm").is_some());
    set(&mut h, "Footprint Y", "3 cm");
    assert!(h.query_by_label("Unknown unit \"cm\". Use mil, mm or in").is_some());
    for label in ["Footprint X", "Footprint Y"] {
        h.get_by_label(label).click();
        h.run();
        h.key_press(Key::Escape);
        h.run();
    }
    assert!(h.query_by_label("Enter -987.3 mm to 987.3 mm").is_none());
    assert_eq!(h.get_by_label("Footprint X").value().as_deref(), Some("12.7 mm"));
    assert_eq!((placed(&h).0, h.state().session.revision()), (Point { x_nm: 12_700_000, y_nm: -2_540_000 }, revision));
}

/// #1417: a length field applies the result of typed arithmetic and then shows it. Arithmetic
/// without a length as its result is refused with the reason, and the old value is kept.
#[test]
fn properties_lengths_accept_arithmetic() {
    let mut h = routable();
    h.state_mut().preferences.units = pcbcraft_chrome::units::Unit::Mm;
    let (id, position) = {
        let project = h.state().session.project().unwrap();
        let f = project.boards().next().unwrap().footprints().next().unwrap();
        (f.id.clone(), f.position)
    };
    let x_nm = |h: &Harness<'_, PcbApp>| {
        let project = h.state().session.project().unwrap();
        project.boards().next().unwrap().footprints().find(|f| f.id == id).unwrap().position.x_nm
    };
    let set = |h: &mut Harness<'_, PcbApp>, text: &str| {
        h.get_by_label("Footprint X").click();
        h.run();
        h.get_by_label("Footprint X").type_text(text);
        h.run();
        h.key_press(Key::Enter);
        h.run();
    };
    let center = at(&h, position);
    click_canvas_at(&mut h, center);
    for (text, nm, shown) in [("25.4/2", 12_700_000, "12.7 mm"), ("1 in + 2 mm", 27_400_000, "27.4 mm")] {
        set(&mut h, text);
        assert_eq!(x_nm(&h), nm, "{text}");
        assert_eq!(h.get_by_label("Footprint X").value().as_deref(), Some(shown));
    }
    let revision = h.state().session.revision();
    for (text, reason) in [("5 mm * 2 mm", "A length can't be multiplied by a length. Remove one unit"), ("1/0", "Can't divide by zero")] {
        set(&mut h, text);
        assert!(h.query_by_label(reason).is_some(), "{text}");
        assert_eq!((x_nm(&h), h.state().session.revision()), (27_400_000, revision), "{text}");
    }
}

/// #281: footprint, track and via length fields accept either unit's suffix over the displayed
/// default, and untouched nanometre-resolution values survive focus, unit switches and edits of
/// other properties without rounding, an extra revision or changed saved bytes.
#[test]
fn properties_lengths_accept_either_unit_and_keep_untouched_nanometres() {
    let mut h = routable();
    h.state_mut().preferences.units = pcbcraft_chrome::units::Unit::Mm;
    let id = h.state().session.project().unwrap().boards().next().unwrap().footprints().next().unwrap().id.clone();
    let placed = |h: &Harness<'_, PcbApp>| {
        let project = h.state().session.project().unwrap();
        let f = project.boards().next().unwrap().footprints().find(|f| f.id == id).unwrap();
        (f.position, f.rotation)
    };
    let set = |h: &mut Harness<'_, PcbApp>, label: &str, text: &str| {
        h.get_by_label(label).click();
        h.run();
        h.get_by_label(label).type_text(text);
        h.run();
        h.key_press(Key::Enter);
        h.run();
    };
    let origin = placed(&h).0;
    let center = at(&h, origin);
    click_canvas_at(&mut h, center);
    set(&mut h, "Footprint X", "100 mil");
    assert_eq!(placed(&h).0.x_nm, 2_540_000);
    // The typed edit produces exactly the document the canonical integer-nanometre command does.
    let encode = |h: &Harness<'_, PcbApp>| pcbcraft_engine::persistence::encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let typed = encode(&h);
    h.state_mut().run("edit.undo", &json!({}));
    let board = h.state().session.project().unwrap().boards().next().unwrap().target.board;
    let canonical = json!({"board":board,"footprint":id,"x_nm":2_540_000,"y_nm":origin.y_nm,"rotation":0,"side":"front","expected_revision":h.state().session.revision()});
    h.state_mut().session.apply(pcbcraft_engine::SET_FOOTPRINT_TRANSFORM, &canonical).unwrap();
    h.run();
    assert_eq!(encode(&h), typed);
    h.state_mut().preferences.units = pcbcraft_chrome::units::Unit::Mil;
    h.run();
    assert_eq!(h.get_by_label("Footprint X").value().as_deref(), Some("100 mil"));
    set(&mut h, "Footprint Y", "-2.54 mm");
    assert_eq!(placed(&h).0, Point { x_nm: 2_540_000, y_nm: -2_540_000 });

    // A nanometre-resolution coordinate is exact in both units and is never re-entered by
    // focusing, confirming unchanged text, switching units or rotating the footprint.
    h.state_mut().preferences.units = pcbcraft_chrome::units::Unit::Mm;
    h.run();
    set(&mut h, "Footprint X", "1.234567");
    set(&mut h, "Footprint Y", "-0.000007 mm");
    let exact = Point { x_nm: 1_234_567, y_nm: -7 };
    let saved = pcbcraft_engine::persistence::encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    for unit in [pcbcraft_chrome::units::Unit::Mil, pcbcraft_chrome::units::Unit::Mm, pcbcraft_chrome::units::Unit::Mil] {
        h.state_mut().preferences.units = unit;
        h.run();
        for label in ["Footprint X", "Footprint Y"] {
            h.get_by_label(label).click();
            h.run();
            h.key_press(Key::Enter);
            h.run();
        }
    }
    assert_eq!((placed(&h).0, h.state().session.revision()), (exact, revision));
    assert_eq!(pcbcraft_engine::persistence::encode_documents(h.state().session.snapshot().unwrap()).unwrap(), saved);
    for project in [
        pcbcraft_engine::persistence::decode_documents(&saved).unwrap(),
        pcbcraft_engine::persistence::decode_packed(&pcbcraft_engine::persistence::encode_packed(h.state().session.snapshot().unwrap()).unwrap())
            .unwrap()
            .project,
    ] {
        assert_eq!(project.boards().next().unwrap().footprints().find(|f| f.id == id).unwrap().position, exact);
        assert_eq!(pcbcraft_engine::persistence::encode_documents(project).unwrap(), saved);
    }
    set(&mut h, "Footprint rotation", "90");
    assert_eq!(placed(&h), (exact, 90));
    assert_eq!(h.state().session.revision(), revision + 1);
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(placed(&h), (exact, 0));
    h.state_mut().run("edit.redo", &json!({}));
    h.run();
    assert_eq!(placed(&h), (exact, 90));

    // A compact Properties panel keeps the same field and parser.
    h.set_size(egui::vec2(420., 900.));
    h.run();
    set(&mut h, "Footprint X", "50 mil");
    assert_eq!(placed(&h).0, Point { x_nm: 1_270_000, y_nm: -7 });
    assert_eq!(h.state().message, None);
}

/// #281 review: a via pad no larger than its drill is refused with the pad range and leaves both
/// dimensions and the revision unchanged; a valid pad keeps the drill exactly.
#[test]
fn properties_refuse_a_via_pad_smaller_than_its_drill() {
    let mut h = routable();
    h.state_mut().preferences.units = pcbcraft_chrome::units::Unit::Mm;
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_VIA,
        &json!({"at":{"x_nm":0,"y_nm":-5_080_000},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":revision}),
    );
    let id = vias(&h)[0].id;
    h.state_mut().views.active.board.tracks.selected = std::collections::BTreeSet::from([id]);
    h.run();
    let type_pad = |h: &mut Harness<'_, PcbApp>, text: &str| {
        h.get_by_label("Selected via pad").click();
        h.run();
        h.get_by_label("Selected via pad").type_text(text);
        h.run();
        h.key_press(Key::Enter);
        h.run();
    };
    let revision = h.state().session.revision();
    type_pad(&mut h, "0.2 mm");
    use pcbcraft_chrome::units::{Unit, label};
    let range = format!("Enter {} to {}", label(300_001, Unit::Mm), label(pcbcraft_engine::board::track::MAX_VIA_DIAMETER_NM, Unit::Mm));
    assert!(h.query_by_label(&range).is_some(), "{range}");
    assert_eq!((vias(&h)[0].diameter_nm, vias(&h)[0].drill_nm, h.state().session.revision()), (600_000, 300_000, revision));
    type_pad(&mut h, "32 mil");
    assert_eq!((vias(&h)[0].diameter_nm, vias(&h)[0].drill_nm, h.state().session.revision()), (812_800, 300_000, revision + 1));
}

/// Mid-route, PgDn drops a via and continues on back copper and PgUp returns to the front; a key
/// for the side the route is already on adds nothing. Outside a route they only change layer.
#[test]
fn page_keys_place_vias_mid_route() {
    let mut h = routable();
    let (top, bottom) = (layer_named(&h, "Top"), layer_named(&h, "Bottom"));
    h.key_press(Key::X);
    h.run();
    let start = Point { x_nm: 2_540_000, y_nm: 2_540_000 };
    let corner = Point { x_nm: 5_080_000, y_nm: 2_540_000 };
    click_route(&mut h, start);
    h.hover_at(at(&h, corner));
    h.run();
    h.key_press(Key::PageDown);
    h.run();
    assert_eq!(h.state().views.active.board.active_layer.as_deref(), Some(bottom.as_str()));
    let next = Point { x_nm: 5_080_000, y_nm: -1_270_000 };
    click_route(&mut h, next);
    h.hover_at(at(&h, next));
    h.run();
    h.key_press(Key::PageUp);
    h.run();
    assert_eq!(h.state().views.active.board.active_layer.as_deref(), Some(top.as_str()));
    h.key_press(Key::PageUp);
    h.run();
    click_route(&mut h, Point { x_nm: 7_620_000, y_nm: -1_270_000 });
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state().message, None);
    assert_eq!(vias(&h).len(), 2, "one via per side change, none for the repeated PgUp");
    assert!(tracks(&h).iter().any(|t| t.layer.to_string() == bottom));
    h.key_press(Key::Escape);
    h.run();
    h.key_press(Key::PageDown);
    h.run();
    assert_eq!(h.state().views.active.board.active_layer.as_deref(), Some(bottom.as_str()), "outside a route PgDn only changes layer");
    assert_eq!(vias(&h).len(), 2);
}

/// Read the resolved highlight of the focused PCB in this fixture.
fn highlighted_net<'a>(h: &'a Harness<'_, PcbApp>) -> Option<&'a str> {
    let app = h.state();
    app.views.net_probe_for(app.views.active.id(), &app.session).map(|probe| probe.name.as_str())
}

/// Backtick over a pad highlights its net, over routed copper the net that copper carries, and over
/// empty space clears the highlight; nothing is edited.
#[test]
fn backtick_highlights_the_net_under_the_pointer() {
    let mut h = routable();
    let line = airwires(&h)[0].clone();
    let (a, b) = (line.from.position, line.to.position);
    let net =
        h.state().session.project().unwrap().boards().next().unwrap().footprints().flat_map(|f| f.pads).find(|p| p.center == a).unwrap().net.unwrap();
    let top = layer_named(&h, "Top");
    let revision = h.state().session.revision();
    let path = [a, Point { x_nm: a.x_nm, y_nm: -2_540_000 }, Point { x_nm: b.x_nm, y_nm: -2_540_000 }, b];
    h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":250_000,"points":path,"expected_revision":revision}));
    let other = [Point { x_nm: 2_540_000, y_nm: 2_540_000 }, Point { x_nm: 7_620_000, y_nm: 2_540_000 }];
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":250_000,"points":other,"expected_revision":revision}));
    h.run();
    let revision = h.state().session.revision();
    h.hover_at(at(&h, a));
    h.run();
    h.key_press(Key::Backtick);
    h.run();
    assert_eq!(highlighted_net(&h), Some(net.as_str()));
    assert!(h.query_by_label_contains(&format!("Net {net} highlighted")).is_some());
    let front = pcbcraft_chrome::canvas_scheme::active().copper_front;
    let bright = pcbcraft_chrome::board::copper_emphasis(front, Some(true));
    let dim = pcbcraft_chrome::board::copper_emphasis(front, Some(false));
    assert!(track_has_color(&h, [path[1], path[2]], bright));
    assert!(track_has_color(&h, other, dim));
    assert_eq!(h.output().shapes.iter().filter(|shape| matches!(&shape.shape, egui::Shape::Path(path) if path.fill == bright)).count(), 2);
    h.hover_at(at(&h, Point { x_nm: (a.x_nm + b.x_nm) / 2, y_nm: 1_270_000 }));
    h.run();
    h.key_press(Key::Backtick);
    h.run();
    assert_eq!(highlighted_net(&h), None, "clear the pad highlight before testing track picking");
    h.hover_at(at(&h, Point { x_nm: (a.x_nm + b.x_nm) / 2, y_nm: -2_540_000 }));
    h.run();
    h.key_press(Key::Backtick);
    h.run();
    assert_eq!(highlighted_net(&h), Some(net.as_str()), "the track carries the net");
    h.hover_at(at(&h, Point { x_nm: (a.x_nm + b.x_nm) / 2, y_nm: 1_270_000 }));
    h.run();
    h.key_press(Key::Backtick);
    h.run();
    assert_eq!(highlighted_net(&h), None);
    assert!(track_has_color(&h, other, front));
    assert_eq!(h.state().session.revision(), revision);
}

/// Net emphasis hides surface pads and tracks with their layers while retaining visible-layer
/// copper and the ordinary renderer's layer-independent via policy.
#[test]
fn net_highlight_respects_copper_layer_visibility() {
    let mut h = routable();
    let line = airwires(&h)[0].clone();
    let a = line.from.position;
    let c = Point { x_nm: a.x_nm, y_nm: a.y_nm - 2_540_000 };
    let d = Point { x_nm: line.to.position.x_nm, y_nm: c.y_nm };
    let top = layer_named(&h, "Top");
    let bottom = layer_named(&h, "Bottom");
    for (layer, path) in [(&top, [a, c]), (&bottom, [c, d])] {
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":layer,"width_nm":250_000,"points":path,"expected_revision":revision}));
    }
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::ADD_VIA, &json!({"at":c,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
    h.hover_at(at(&h, a));
    h.run();
    h.key_press(Key::Backtick);
    h.run();
    let revision = h.state().session.revision();
    let highlighted = highlighted_net(&h).map(str::to_owned);
    assert!(highlighted.is_some());
    let emphasized = |h: &Harness<'_, PcbApp>| {
        let layer_colors = [pcbcraft_chrome::canvas_scheme::active().copper_front, pcbcraft_chrome::canvas_scheme::active().copper_back]
            .map(|color| pcbcraft_chrome::board::copper_emphasis(color, Some(true)));
        let via_color = pcbcraft_chrome::board::copper_emphasis(pcbcraft_chrome::canvas_scheme::active().via, Some(true));
        let canvas = h.get_by_label("PCB canvas").rect();
        h.output().shapes.iter().filter(|shape| shape.clip_rect == canvas).fold((0, 0, 0), |(pads, tracks, vias), shape| match &shape.shape {
            egui::Shape::Path(path) if layer_colors.contains(&path.fill) => (pads + 1, tracks, vias),
            egui::Shape::LineSegment { stroke, .. } if layer_colors.contains(&stroke.color) => (pads, tracks + 1, vias),
            egui::Shape::Circle(circle) if circle.fill == via_color => (pads, tracks, vias + 1),
            _ => (pads, tracks, vias),
        })
    };
    assert_eq!(emphasized(&h), (2, 2, 1), "two pads, both tracks and the via");
    h.state_mut().views.active.board.set_layer(&top, false, Some(false));
    h.run();
    assert_eq!(emphasized(&h), (0, 1, 1), "only the bottom track and via remain visible");
    h.state_mut().views.active.board.set_layer(&bottom, false, Some(false));
    h.run();
    assert_eq!(emphasized(&h), (0, 0, 1), "vias retain the normal renderer's policy even with all copper layers hidden");
    h.state_mut().views.active.board.set_layer(&top, false, Some(true));
    h.run();
    assert_eq!(emphasized(&h), (2, 1, 1), "restoring Top restores its pads and track");
    assert_eq!(highlighted_net(&h), highlighted.as_deref());
    assert_eq!(h.state().session.revision(), revision);
}

/// Active-layer copper is painted above other layers: with Bottom active, a Top land under a
/// Bottom track is painted before that track, and switching to Top reverses the order. Dim
/// inactive layers fades only copper off the active layer, which stays selectable. With a Top
/// pour, an inactive Bottom track is painted beneath the active fill and Top tracks above it.
#[test]
fn active_layer_copper_paints_above_and_dims_inactive_copper() {
    let mut h = routable();
    let line = airwires(&h)[0].clone();
    let a = line.from.position;
    let (top, bottom) = (layer_named(&h, "Top"), layer_named(&h, "Bottom"));
    let across = [Point { x_nm: a.x_nm - 1_270_000, y_nm: a.y_nm }, Point { x_nm: a.x_nm + 1_270_000, y_nm: a.y_nm }];
    let beside = [Point { x_nm: 0, y_nm: 2_540_000 }, Point { x_nm: 7_620_000, y_nm: 2_540_000 }];
    for (layer, path) in [(&bottom, across), (&top, beside)] {
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":layer,"width_nm":250_000,"points":path,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
    }
    h.state_mut().views.active.board.set_layer(&bottom, true, None);
    h.run();
    let scheme = pcbcraft_chrome::canvas_scheme::active();
    let (front, back) = (scheme.copper_front, scheme.copper_back);
    let dim = |color| pcbcraft_chrome::board::copper_emphasis(color, Some(false));
    // Paint positions of the Top land at `a` and of the Bottom track across it.
    let order = |h: &Harness<'_, PcbApp>, land: egui::Color32, track: egui::Color32| {
        let (pad, start) = (at(h, a), at(h, across[0]));
        let shapes = &h.output().shapes;
        let land = shapes.iter().position(|shape| match &shape.shape {
            egui::Shape::Path(path) => path.fill == land && egui::Rect::from_points(&path.points).contains(pad),
            _ => false,
        });
        let track = shapes.iter().position(|shape| match &shape.shape {
            egui::Shape::LineSegment { points, stroke } => stroke.color == track && points[0].distance(start) < 0.001,
            _ => false,
        });
        (land.expect("the Top land is painted"), track.expect("the Bottom track is painted"))
    };
    let (land, track) = order(&h, front, back);
    assert!(land < track, "the inactive Top land is painted beneath the active Bottom track");
    assert!(track_has_color(&h, beside, front), "copper keeps full strength until dimming is on");
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    let revision = h.state().session.revision();
    h.state_mut().run_window_command(&ctx, "view.set_dim_inactive_layers", &json!({"view":view,"dim":true})).unwrap();
    h.run();
    assert!(track_has_color(&h, beside, dim(front)));
    assert!(track_has_color(&h, across, back), "active copper keeps its color");
    let (land, track) = order(&h, dim(front), back);
    assert!(land < track, "the dimmed land stays visible beneath active copper");
    h.state_mut().views.active.board.set_layer(&top, true, None);
    h.run();
    assert!(track_has_color(&h, beside, front));
    let (land, track) = order(&h, front, dim(back));
    assert!(track < land, "the active Top land is painted above the inactive Bottom track");
    h.state_mut().views.active.board.set_layer(&bottom, true, None);
    h.run();
    let id = tracks(&h).iter().find(|track| track.layer.to_string() == top).unwrap().id;
    let pick = at(&h, Point { x_nm: 3_810_000, y_nm: 2_540_000 });
    click_canvas_at(&mut h, pick);
    assert_eq!(h.state().views.active.board.tracks.selected, BTreeSet::from([id]), "dimmed copper stays selectable");
    assert_eq!(h.state().session.revision(), revision);

    // A Top pour on the airwire's net: with Top active, the Bottom track lies beneath the fill.
    h.state_mut().run_window_command(&ctx, "view.set_dim_inactive_layers", &json!({"view":view,"dim":false})).unwrap();
    h.state_mut().views.active.board.tracks.selected.clear();
    h.state_mut().views.active.board.set_layer(&top, true, None);
    let (outline, target) = {
        let project = h.state().session.project().unwrap();
        let board = project.board_view(project.board_target().unwrap()).unwrap();
        let pad = format!("{}:{}", line.from.footprint, line.from.pad.inspect()["pad"].as_str().unwrap());
        let outline = board.layers().iter().find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Outline).unwrap().id;
        (outline, board.net_class_target_for_copper(&pad).unwrap().unwrap())
    };
    let area = [[-4_000_000, -4_000_000], [14_000_000, -4_000_000], [14_000_000, 6_000_000], [-4_000_000, 6_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    for (command, mut params) in [
        (pcbcraft_engine::ADD_DRAWING, json!({"layer":outline,"points":area,"closed":true})),
        (pcbcraft_engine::board::zones::ADD_ZONE, json!({"target":target,"layer":top,"points":area})),
    ] {
        params["expected_revision"] = json!(h.state().session.revision());
        h.state_mut().run(command, &params);
        assert_eq!(h.state().message, None);
    }
    h.run();
    h.run();
    let fill = front.gamma_multiply(0.32);
    let (bottom_start, top_start) = (at(&h, across[0]), at(&h, beside[0]));
    let shapes = &h.output().shapes;
    let position = |matches: &dyn Fn(&egui::Shape) -> bool| shapes.iter().position(|shape| matches(&shape.shape));
    let fill = position(&|shape: &egui::Shape| match shape {
        egui::Shape::Mesh(mesh) => !mesh.vertices.is_empty() && mesh.vertices.iter().all(|vertex| vertex.color == fill),
        _ => false,
    });
    let under = position(&|shape: &egui::Shape| match shape {
        egui::Shape::LineSegment { points, stroke } => stroke.color == back && points[0].distance(bottom_start) < 0.001,
        _ => false,
    });
    let over = position(&|shape: &egui::Shape| match shape {
        egui::Shape::LineSegment { points, stroke } => stroke.color == front && points[0].distance(top_start) < 0.001,
        _ => false,
    });
    let (fill, under, over) = (fill.expect("the Top fill is painted"), under.expect("Bottom track"), over.expect("Top track"));
    assert!(under < fill, "the inactive Bottom track is painted beneath the active Top fill");
    assert!(fill < over, "active Top tracks are painted above their fill");
}

/// Routing from a track body joins it at the projected point. An island without a named net
/// stays bright through the draft and unrelated copper returns to normal after cancellation.
#[test]
fn routing_from_an_unassigned_track_emphasizes_its_island() {
    let mut h = routable();
    let top = layer_named(&h, "Top");
    let points = |y_nm| [Point { x_nm: 2_540_000, y_nm }, Point { x_nm: 7_620_000, y_nm }];
    let start = points(2_540_000);
    let other = points(-2_540_000);
    for path in [start, other] {
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":250_000,"points":path,"expected_revision":revision}));
    }
    assert_eq!(h.state().message, None);
    h.run();
    let before = h.state().session.snapshot().unwrap();
    let contact = Point { x_nm: 5_080_000, y_nm: start[0].y_nm };
    let pointer = at(&h, contact) + egui::vec2(0.0, 3.0);
    let front = pcbcraft_chrome::canvas_scheme::active().copper_front;
    h.key_press(Key::X);
    h.run();
    click_canvas_at(&mut h, pointer);
    h.run_steps(20);
    assert!(track_has_color(&h, start, pcbcraft_chrome::board::copper_emphasis(front, Some(true))));
    assert!(track_has_color(&h, other, pcbcraft_chrome::board::copper_emphasis(front, Some(false))));
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    h.key_press(Key::Escape);
    h.run();
    assert!(track_has_color(&h, start, front) && track_has_color(&h, other, front));
    click_canvas_at(&mut h, pointer);
    h.run_steps(20);
    let end = Point { x_nm: contact.x_nm, y_nm: 5_080_000 };
    click_route(&mut h, end);
    h.key_press(Key::Enter);
    h.run();
    assert!(tracks(&h).iter().any(|track| track.start == contact && track.end == end));
    assert!(track_has_color(&h, other, front));
}

/// Backtick over a hidden surface pad clears the highlight; showing its layer makes it pickable.
#[test]
fn net_highlight_does_not_pick_hidden_pads() {
    let mut h = routable();
    let a = airwires(&h)[0].from.position;
    let top = layer_named(&h, "Top");
    h.hover_at(at(&h, a));
    h.run();
    h.key_press(Key::Backtick);
    h.run();
    let net = highlighted_net(&h).map(str::to_owned);
    assert!(net.is_some());
    h.state_mut().views.active.board.set_layer(&top, false, Some(false));
    h.run();
    h.key_press(Key::Backtick);
    h.run();
    assert_eq!(highlighted_net(&h), None);
    h.state_mut().views.active.board.set_layer(&top, false, Some(true));
    h.run();
    h.key_press(Key::Backtick);
    h.run();
    assert_eq!(highlighted_net(&h), net.as_deref());
}

/// Physical pads on an unconfigured board remain pickable without inventing layer identities.
#[test]
fn net_highlight_keeps_unconfigured_pads_pickable() {
    let mut h = routable();
    h.state_mut().run("edit.undo", &json!({})); // Accepted baseline.
    h.state_mut().run("edit.undo", &json!({})); // Initial board setup.
    h.run();
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    assert!(board.setup().is_none());
    let pad = board.footprints().flat_map(|f| f.pads).find(|pad| pad.net.is_some()).unwrap();
    assert!(matches!(pad.copper_layers, Some(pcbcraft_engine::board::view::CopperLayers::Unconfigured { .. })));
    assert!(pad.copper.is_some());
    h.hover_at(at(&h, pad.center));
    h.run();
    h.key_press(Key::Backtick);
    h.run();
    assert_eq!(highlighted_net(&h), pad.net.as_deref());
}

/// Any board graph edit invalidates the prior snapshot's membership index.
#[test]
fn a_stale_highlight_net_clears() {
    let mut h = routable();
    let at_board = at(&h, airwires(&h)[0].from.position);
    h.hover_at(at_board);
    h.run();
    h.key_press(Key::Backtick);
    h.run();
    assert!(highlighted_net(&h).is_some());
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(highlighted_net(&h), None);
}

/// Connectivity is shared across unchanged frames and navigation, refreshed after edits and undo,
/// and never reused without input authority or across a project reopening.
#[test]
fn copper_net_cache_reuses_frames_and_refreshes_after_changes() {
    /// Borrow a snapshot independently of the UI state so the cache can retain only derived data.
    fn cached(h: &mut Harness<'_, PcbApp>) -> std::sync::Arc<crate::board_appearance::Connectivity> {
        let source = h.state().views.active.input(&h.state().session);
        let project = h.state().session.snapshot().unwrap();
        let board = project.board_view(h.state().views.active.board.target.unwrap()).unwrap();
        h.state_mut().views.active.board.copper_connectivity(board, source, false).unwrap()
    }
    let mut h = routable();
    let line = airwires(&h)[0].clone();
    let (a, b) = (line.from.position, line.to.position);
    let path = [a, Point { x_nm: a.x_nm, y_nm: -2_540_000 }, Point { x_nm: b.x_nm, y_nm: -2_540_000 }, b];
    let top = layer_named(&h, "Top");
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":250_000,"points":path,"expected_revision":revision}));
    h.run();
    let saved = h.state().session.snapshot().unwrap();
    let first = cached(&mut h);
    assert_eq!(first.nets.len(), tracks(&h).len());
    assert!(!first.nets.is_empty());
    h.run();
    assert!(std::sync::Arc::ptr_eq(&first, &cached(&mut h)));
    h.state_mut().views.active.camera.center_on(a);
    h.run();
    assert!(std::sync::Arc::ptr_eq(&first, &cached(&mut h)), "navigation keeps the cache");

    let ids: Vec<_> = tracks(&h).iter().map(|track| track.id).collect();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::DELETE_TRACKS, &json!({"tracks":ids,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
    let edited = cached(&mut h);
    assert!(!std::sync::Arc::ptr_eq(&first, &edited));
    assert!(edited.nets.is_empty(), "deleted copper cannot keep stale net assignments");
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    let undone = cached(&mut h);
    assert_eq!(undone, first);
    assert!(!std::sync::Arc::ptr_eq(&first, &undone), "undo has a new revision");

    let project = h.state().session.snapshot().unwrap();
    let board = project.board_view(h.state().views.active.board.target.unwrap()).unwrap();
    let uncached = h.state_mut().views.active.board.copper_connectivity(board, None, false).unwrap();
    let another = h.state_mut().views.active.board.copper_connectivity(board, None, false).unwrap();
    assert_eq!(uncached, first);
    assert!(!std::sync::Arc::ptr_eq(&uncached, &another), "missing authority never caches a preview");
    let before_open = cached(&mut h);
    h.state_mut().session.open_snapshot(saved);
    h.run();
    let reopened = cached(&mut h);
    assert_eq!(reopened, first);
    assert!(!std::sync::Arc::ptr_eq(&before_open, &reopened));
}

/// Align › Align to Top aligns the selected footprints in one edit; Distribute needs three.
#[test]
fn modify_menu_aligns_selected_footprints() {
    let mut h = routable();
    let ids: std::collections::BTreeSet<String> =
        h.state().session.project().unwrap().boards().next().unwrap().footprints().map(|f| f.id.clone()).collect();
    assert_eq!(ids.len(), 2);
    let first = ids.iter().next().unwrap().clone();
    let (at, rotation) = {
        let project = h.state().session.project().unwrap();
        let f = project.boards().next().unwrap().footprints().find(|f| f.id == first).unwrap();
        (f.position, f.rotation)
    };
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::SET_FOOTPRINT_TRANSFORM,
        &json!({"footprint":first,"x_nm":at.x_nm,"y_nm":at.y_nm + 2_540_000,"rotation":rotation,"expected_revision":revision}),
    );
    h.run();
    h.state_mut().views.active.board.selection = ids.clone();
    h.run();
    let revision = h.state().session.revision();
    click(&mut h, "Modify menu");
    assert!(h.get_by_label("Distribute Horizontally").accesskit_node().is_disabled(), "distributing needs three footprints");
    click(&mut h, "Align to Top");
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    let ys: Vec<_> = h.state().session.project().unwrap().boards().next().unwrap().footprints().map(|f| f.position.y_nm).collect();
    assert_eq!(ys[0], ys[1], "identical footprints aligned by their tops share a Y");
}

/// Modify › Tidy Reference Text moves a selected footprint's reference off a neighbour's pads
/// through the shared `pcb.tidy_footprint_references` command; one Undo restores the board.
#[test]
fn modify_menu_tidies_reference_text_in_one_undo_step() {
    let mut h = routable();
    let reference_box = |h: &Harness<'_, PcbApp>, id: &str| {
        let project = h.state().session.project().unwrap();
        let footprint = project.boards().next().unwrap().footprints().find(|f| f.id == id).unwrap();
        let points: Vec<_> = footprint.graphics.iter().filter(|graphic| graphic.reference).flat_map(|graphic| graphic.points.clone()).collect();
        let ys = points.iter().map(|p| p.y_nm);
        let xs = points.iter().map(|p| p.x_nm);
        [xs.clone().min().unwrap(), ys.clone().min().unwrap(), xs.max().unwrap(), ys.max().unwrap()]
    };
    let ids: Vec<String> = h.state().session.project().unwrap().boards().next().unwrap().footprints().map(|f| f.id.clone()).collect();
    let (first, second) = (ids[0].clone(), ids[1].clone());
    let at = h.state().session.project().unwrap().boards().next().unwrap().footprints().find(|f| f.id == first).unwrap().position;
    let text = reference_box(&h, &first);
    // Stand the neighbour's pads across the first footprint's default reference.
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::SET_FOOTPRINT_TRANSFORM,
        &json!({"footprint":second,"x_nm":(text[0] + text[2]) / 2,"y_nm":(text[1] + text[3]) / 2,"rotation":90,"expected_revision":revision}),
    );
    h.run();
    assert_eq!(h.state().message, None);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    // Drive the ribbon as a live client does: discover named targets, then send named input.
    // Named targets exist only for controls drawn on screen, so leave room for every Layout group.
    h.set_size(egui::vec2(2000., 1000.));
    h.run();
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    let command = |h: &mut Harness<'_, PcbApp>, id: &str, params: Value| -> Value {
        let ctx = h.ctx.clone();
        let result = pcbcraft_mcp::live::call_editor(
            &mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx },
            &json!({"method":"engine.execute","params":{"command":id,"params":params}}),
        )
        .unwrap();
        if let Some(live) = &h.state().live_control {
            let owner = live.automation_owner(false, live.current());
            h.state_mut().automation.authorize(owner);
        }
        result
    };
    let input = |h: &mut Harness<'_, PcbApp>, id: &str, params: Value| {
        command(h, id, params);
        for _ in 0..130 {
            let ctx = h.ctx.clone();
            let mut events = std::mem::take(h.input_mut());
            h.state_mut().automation_input(&ctx, &mut events);
            *h.input_mut() = events;
            h.step();
            if !h.state().automation.busy() {
                assert_eq!(command(h, "ui.inspect", json!({}))["operation"]["state"], "completed");
                h.run();
                return;
            }
        }
        panic!("UI input did not finish");
    };
    const MENU: &str = "toolbar:Modify:menu";
    const TIDY: &str = "toolbar:Modify:menu:Tidy Reference Text";
    let enabled = |h: &mut Harness<'_, PcbApp>, handle: &str| -> Option<bool> {
        let targets = command(h, "ui.handles", json!({"window":0,"prefix":"toolbar:Modify:"}));
        targets["handles"].as_array().unwrap().iter().find(|target| target["name"] == handle).map(|target| target["enabled"] == true)
    };
    let published = command(&mut h, "ui.handles", json!({"window":0,"prefix":"toolbar:"}));
    assert_eq!(enabled(&mut h, MENU), Some(true), "{published}");
    input(&mut h, "ui.click", json!({"window":0,"target":{"handle":MENU}}));
    assert_eq!(enabled(&mut h, TIDY), Some(false), "tidying needs a selected footprint");
    input(&mut h, "ui.key", json!({"window":0,"key":"Escape"}));
    assert_eq!(enabled(&mut h, TIDY), None, "Escape closes the menu");
    h.state_mut().views.active.board.selection = BTreeSet::from([first.clone()]);
    h.run();
    let revision = h.state().session.revision();
    enabled(&mut h, MENU);
    input(&mut h, "ui.click", json!({"window":0,"target":{"handle":MENU}}));
    assert_eq!(enabled(&mut h, TIDY), Some(true));
    assert_eq!(enabled(&mut h, "toolbar:Modify:menu:Swap Parts"), Some(false), "a swap needs two parts");
    input(&mut h, "ui.click", json!({"window":0,"target":{"handle":TIDY}}));
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1, "one edit");
    assert!(reference_box(&h, &first)[1] > at.y_nm, "the reference moved below the footprint");

    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Modify › Swap Parts exchanges the places of the two selected footprints in one undo step.
#[test]
fn modify_menu_swaps_two_parts() {
    let mut h = routable();
    let places = |h: &Harness<'_, PcbApp>| -> Vec<_> {
        let project = h.state().session.project().unwrap();
        project.boards().next().unwrap().footprints().map(|f| (f.id.clone(), f.position)).collect()
    };
    let before = places(&h);
    h.state_mut().views.active.board.selection = before.iter().take(2).map(|(id, _)| id.clone()).collect();
    h.run();
    let revision = h.state().session.revision();
    click(&mut h, "Modify menu");
    click(&mut h, "Swap Parts");
    assert_eq!(h.state().message, None);
    let after = places(&h);
    assert_eq!((after[0].1, after[1].1), (before[1].1, before[0].1));
    assert_eq!(h.state().session.revision(), revision + 1);
}

/// Select matching… on one 0.6/0.3 mm via finds exactly the vias of that size, and one Properties
/// edit then resizes them in one undo step.
#[test]
fn select_matching_finds_every_via_of_one_size() {
    let mut h = routable();
    let p = |x_nm: i64, y_nm: i64| Point { x_nm, y_nm };
    let sizes = [(600_000, 300_000), (600_000, 300_000), (600_000, 200_000), (800_000, 300_000)];
    for (index, (diameter, drill)) in (0_i64..).zip(sizes) {
        let revision = h.state().session.revision();
        let at = p(1_270_000 + index * 2_540_000, 5_080_000);
        h.state_mut().run(pcbcraft_engine::ADD_VIA, &json!({"at":at,"via_diameter_nm":diameter,"via_drill_nm":drill,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
    }
    h.run();
    let same: BTreeSet<_> = {
        let project = h.state().session.project().unwrap();
        let board = project.boards().next().unwrap();
        board.vias().iter().filter(|via| (via.diameter_nm, via.drill_nm) == sizes[0]).map(|via| via.id).collect()
    };
    assert_eq!(same.len(), 2);
    let revision = h.state().session.revision();
    right_click_route(&mut h, p(1_270_000, 5_080_000));
    click(&mut h, "Select matching…");
    assert!(h.query_by_label("2 vias match.").is_some());
    assert!(h.query_by_label("This copper is not on one net.").is_some());
    h.get_by_label_contains("Drill: ").click();
    h.run();
    assert!(h.query_by_label("3 vias match.").is_some(), "the count follows the choices");
    h.get_by_label_contains("Drill: ").click();
    h.run();
    click(&mut h, "Select");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().views.active.board.tracks.selected, same);
    assert_eq!(h.state().session.revision(), revision, "selecting changes nothing");
}

/// Locked matches follow the selection filter: counted apart, and left out of the selection.
#[test]
fn select_matching_counts_locked_and_hidden_objects_apart() {
    let mut h = routable();
    let layers = ["Top", "Bottom"].map(|name| layer_named(&h, name));
    for (index, layer) in (0_i64..).zip([&layers[0], &layers[0], &layers[1]]) {
        let revision = h.state().session.revision();
        let y_nm = 5_080_000 + index * 1_270_000;
        let points = [Point { x_nm: 1_270_000, y_nm }, Point { x_nm: 6_350_000, y_nm }];
        h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":layer,"width_nm":250_000,"points":points,"expected_revision":revision}));
    }
    let drawn = tracks(&h);
    let locked = drawn.iter().find(|track| track.start.y_nm == 6_350_000).unwrap().id;
    let free = drawn.iter().find(|track| track.start.y_nm == 5_080_000).unwrap().id;
    let board = h.state().session.project().unwrap().board_target().unwrap().board;
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::SET_COPPER_LOCKED, &json!({"board":board,"tracks":[locked],"locked":true,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.state_mut().views.active.filters.include_locked = false;
    h.state_mut().views.active.board.hidden_layers.insert(layers[1].clone());
    h.run();
    right_click_route(&mut h, Point { x_nm: 2_540_000, y_nm: 5_080_000 });
    click(&mut h, "Select matching…");
    for line in ["3 tracks match.", "1 hidden, not selected.", "1 locked, not selected."] {
        assert!(h.query_by_label(line).is_some(), "{line}");
    }
    click(&mut h, "Select");
    assert_eq!(h.state().views.active.board.tracks.selected, BTreeSet::from([free]));
}

/// Modify › Merge Tracks joins a selected straight run into one segment through the shared
/// `pcb.merge_tracks` command and copper preparation; one Undo restores the original segments.
#[test]
fn modify_menu_merges_selected_straight_run_in_one_undo_step() {
    let mut h = routable();
    let top = layer_named(&h, "Top");
    let p = |x: i64| Point { x_nm: x, y_nm: 2_540_000 };
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_TRACKS,
        &json!({"layer":top,"width_nm":250_000,"points":[p(1_270_000), p(3_810_000), p(6_350_000), p(8_890_000)],"expected_revision":revision}),
    );
    h.run();
    let segments = tracks(&h);
    assert_eq!(segments.len(), 3);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click(&mut h, "Modify menu");
    assert!(h.get_by_label("Merge Tracks").accesskit_node().is_disabled(), "merging needs selected segments");
    h.key_press(Key::Escape);
    h.run();
    h.state_mut().views.active.board.tracks.selected = segments.iter().map(|t| t.id).collect();
    h.run();
    let revision = h.state().session.revision();
    click(&mut h, "Modify menu");
    click(&mut h, "Merge Tracks");
    h.run();
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1, "one edit");
    let merged = tracks(&h);
    assert_eq!(merged.len(), 1, "the straight run is one track");
    let ends = BTreeSet::from([(merged[0].start.x_nm, merged[0].start.y_nm), (merged[0].end.x_nm, merged[0].end.y_nm)]);
    assert_eq!(ends, BTreeSet::from([(1_270_000, 2_540_000), (8_890_000, 2_540_000)]));

    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(h.state().message, None);
    assert_eq!(tracks(&h), segments, "one Undo restores the original segments");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Both selection forms preview the command's proposal. Only accepting publishes copper.
#[test]
fn fanout_canvas_reviews_pads_and_footprint_before_one_undoable_edit() {
    use engine::board::{
        Pad,
        correspondence::{PadTarget, Source},
    };
    let mut h = routable_connected("resistor-0402", 4_000_000, &["1", "2"], 4);
    let project = h.state().session.project().unwrap();
    let board = project.board_target().unwrap();
    let id = project.board_view(board).unwrap().footprints().next().unwrap().id.to_string();
    let nets = project.inspect_net_registry().unwrap();
    let corners = |r: i64| [(-r, -r), (r, -r), (r, r), (-r, r)].map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    let outline = layer_named(&h, "Board Outline");
    let revision = h.state().session.revision();
    h.state_mut().run(engine::ADD_DRAWING, &json!({"layer":outline,"points":corners(10_000_000),"closed":true,"expected_revision":revision}));
    for (index, name) in ["Inner 1", "Inner 2"].into_iter().enumerate() {
        let layer = layer_named(&h, name);
        let revision = h.state().session.revision();
        let target = json!({"kind":"derived","anchor":nets["nets"][index]["anchor"]});
        h.state_mut().run("pcb.add_zone", &json!({"layer":layer,"target":target,"points":corners(9_000_000),"expected_revision":revision}));
        assert_eq!(h.state().message, None);
    }
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    // Selected reference text beside pads or the footprint hides the action; pads alone keep it.
    {
        let view = &mut h.state_mut().views.active;
        view.inspection = vec![Source::Pad(PadTarget { board, pad: Pad::parse(&id, "1").unwrap().on_board(board.board) })];
        view.board.reference.selected = Some(id.clone());
        assert!(crate::board_fanout::selection(&view.board, board, &view.inspection).is_none());
    }
    h.run();
    right_click_route(&mut h, Point { x_nm: 0, y_nm: 0 });
    assert_eq!(h.state().views.active.board.reference.selected.as_deref(), Some(id.as_str()));
    assert_eq!(h.state().views.active.inspection.len(), 1);
    assert!(h.query_by_label("Select all").is_some());
    assert!(h.query_by_label("Fan out to planes").is_none());
    h.key_press(Key::Escape);
    h.run();
    {
        let view = &mut h.state_mut().views.active;
        view.inspection.clear();
        view.board.reference.selected = Some(id.clone());
        view.board.selection.insert(id.clone());
        assert!(crate::board_fanout::selection(&view.board, board, &view.inspection).is_none());
    }
    h.run();
    right_click_route(&mut h, Point { x_nm: 0, y_nm: 0 });
    assert_eq!(h.state().views.active.board.reference.selected.as_deref(), Some(id.as_str()));
    assert!(h.query_by_label("Select all").is_some());
    assert!(h.query_by_label("Fan out to planes").is_none());
    h.key_press(Key::Escape);
    h.run();
    {
        let view = &mut h.state_mut().views.active;
        view.board.reference.selected = None;
        view.board.selection.clear();
        view.inspection = vec![Source::Pad(PadTarget { board, pad: Pad::parse(&id, "1").unwrap().on_board(board.board) })];
        assert!(crate::board_fanout::selection(&view.board, board, &view.inspection).is_some());
        view.inspection.clear();
    }
    for button in ["Cancel", "Apply"] {
        let view = &mut h.state_mut().views.active;
        let mut params = json!({"board":board.board,"expected_revision":revision,"dry_run":true});
        if button == "Cancel" {
            view.inspection =
                ["2", "1"].map(|number| Source::Pad(PadTarget { board, pad: Pad::parse(&id, number).unwrap().on_board(board.board) })).to_vec();
            params["pads"] = json!([{"footprint":id,"pad":"2"},{"footprint":id,"pad":"1"}]);
        } else {
            view.inspection.clear();
            view.board.selection.insert(id.clone());
            params["footprint"] = json!(id);
        }
        let result = h.state_mut().session.execute(engine::FANOUT_PADS, &params).unwrap();
        let hash = result["fanout"]["proposal_hash"].as_str().unwrap();
        assert_eq!(result["fanout"]["fanned"].as_array().unwrap().len(), 2, "{result}");
        h.run();
        right_click_route(&mut h, Point { x_nm: 0, y_nm: 0 });
        click(&mut h, "Fan out to planes");
        h.run_steps(100);
        assert!(h.query_by_label(&format!("Proposal: {hash}")).is_some());
        assert_eq!(h.state().session.revision(), revision);
        click(&mut h, button);
        h.run_steps(100);
        assert!(matches!(h.state().dialog, Dialog::None));
        if button == "Cancel" {
            assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        }
    }
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(tracks(&h).len(), 2);
    assert_eq!(h.state().session.project().unwrap().board_view(board).unwrap().vias().len(), 2);
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Modify › Straighten Tracks shows the change for each net, changes nothing until Straighten,
/// and applies it as one Undo step. Cancel leaves the board alone.
#[test]
fn modify_menu_reviews_and_straightens_a_selected_detour() {
    let mut h = routable();
    h.state_mut().preferences.units = pcbcraft_chrome::units::Unit::Mm;
    let top = layer_named(&h, "Top");
    let p = |x_nm: i64, y_nm: i64| Point { x_nm, y_nm };
    let revision = h.state().session.revision();
    let detour = [p(1_270_000, 2_540_000), p(3_810_000, 2_540_000), p(5_080_000, 3_810_000), p(6_350_000, 2_540_000), p(8_890_000, 2_540_000)];
    h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":250_000,"points":detour,"expected_revision":revision}));
    h.run();
    let segments = tracks(&h);
    assert_eq!(segments.len(), 4);
    click(&mut h, "Modify menu");
    assert!(h.get_by_label("Straighten Tracks…").accesskit_node().is_disabled(), "straightening needs a selected track");
    h.key_press(Key::Escape);
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    for button in ["Cancel", "Straighten"] {
        h.state_mut().views.active.board.tracks.selected = segments.iter().map(|t| t.id).collect();
        h.run();
        click(&mut h, "Modify menu");
        click(&mut h, "Straighten Tracks…");
        for _ in 0..200 {
            if h.query_by_label("3 → 0").is_some() {
                break;
            }
            h.step();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(h.query_by_label("8.6721 mm → 7.62 mm").is_some(), "the length of the net before and after");
        assert!(h.query_by_label("3 → 0").is_some(), "its corners before and after");
        assert!(h.query_by_label("4 → 1").is_some(), "its segments before and after");
        let Dialog::StraightenTracks(edit) = &h.state().dialog else { panic!("the review is open") };
        assert_eq!(edit.visible(&BTreeSet::new()).count(), 1, "the new route shows on the canvas");
        assert_eq!(edit.visible(&BTreeSet::from([top.clone()])).count(), 0, "but not on a hidden layer");
        assert_eq!(h.state().session.revision(), revision, "reviewing changes nothing");
        click(&mut h, button);
        assert!(matches!(h.state().dialog, Dialog::None));
        if button == "Cancel" {
            assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        }
    }
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1, "one edit");
    let straight = tracks(&h);
    assert_eq!(straight.len(), 1);
    let ends = BTreeSet::from([(straight[0].start.x_nm, straight[0].start.y_nm), (straight[0].end.x_nm, straight[0].end.y_nm)]);
    assert_eq!(ends, BTreeSet::from([(1_270_000, 2_540_000), (8_890_000, 2_540_000)]));
    let revision = h.state().session.revision();
    h.state_mut().views.active.board.tracks.selected = BTreeSet::from([straight[0].id]);
    h.run();
    click(&mut h, "Modify menu");
    click(&mut h, "Straighten Tracks…");
    let nothing = "The selected tracks cannot be made shorter or simpler where they are.";
    for _ in 0..200 {
        if h.query_by_label(nothing).is_some() {
            break;
        }
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(h.query_by_label(nothing).is_some(), "a straight track has nothing to list");
    assert!(h.get_by_label("Straighten").accesskit_node().is_disabled());
    click(&mut h, "Cancel");
    assert_eq!(h.state().session.revision(), revision);
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(tracks(&h), segments, "one Undo restores the original segments");
}

/// The review says why a track stays as it is, and offers nothing to apply.
#[test]
fn straighten_review_names_a_locked_track() {
    let mut h = routable();
    let top = layer_named(&h, "Top");
    let p = |x_nm: i64, y_nm: i64| Point { x_nm, y_nm };
    let revision = h.state().session.revision();
    let corner = [p(1_270_000, 2_540_000), p(3_810_000, 2_540_000)];
    h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":250_000,"points":corner,"expected_revision":revision}));
    let id = tracks(&h)[0].id;
    let target = h.state().session.project().unwrap().board_target().unwrap().board;
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::SET_COPPER_LOCKED, &json!({"board":target,"tracks":[id],"locked":true,"expected_revision":revision}));
    h.state_mut().views.active.board.tracks.selected = BTreeSet::from([id]);
    h.run();
    assert_eq!(h.state().message, None);
    click(&mut h, "Modify menu");
    click(&mut h, "Straighten Tracks…");
    for _ in 0..200 {
        if h.query_by_label("1 track stays unchanged: locked.").is_some() {
            break;
        }
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(h.query_by_label("1 track stays unchanged: locked.").is_some());
    assert!(h.get_by_label("Straighten").accesskit_node().is_disabled());
}

/// Merge Tracks is enabled only by two selected track segments: a selected via or a stale id
/// never counts as the second one.
#[test]
fn merge_tracks_needs_two_selected_segments_not_vias_or_stale_ids() {
    let mut h = routable();
    let top = layer_named(&h, "Top");
    let p = |x: i64| Point { x_nm: x, y_nm: 2_540_000 };
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_TRACKS,
        &json!({"layer":top,"width_nm":250_000,"points":[p(1_270_000), p(3_810_000), p(6_350_000)],"expected_revision":revision}),
    );
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_VIA,
        &json!({"at":{"x_nm":4_000_000,"y_nm":-5_080_000},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":revision}),
    );
    h.run();
    assert_eq!(h.state().message, None);
    let segments = tracks(&h);
    assert_eq!(segments.len(), 2);
    let via = vias(&h)[0].id;
    let stale = Uuid::from_u128(u128::MAX);
    for (selected, enabled) in
        [(BTreeSet::from([segments[0].id, via, stale]), false), (BTreeSet::from([segments[0].id, segments[1].id, via, stale]), true)]
    {
        h.state_mut().views.active.board.tracks.selected = selected;
        h.run();
        click(&mut h, "Modify menu");
        assert_eq!(!h.get_by_label("Merge Tracks").accesskit_node().is_disabled(), enabled);
        h.key_press(Key::Escape);
        h.run();
    }
}

/// D drags the segment under the pointer while its neighbors stretch to stay attached; a click
/// commits all of them as one edit, and Esc cancels a drag without editing.
#[test]
fn d_drags_a_segment_and_keeps_neighbors_attached() {
    let mut h = routable();
    let top = layer_named(&h, "Top");
    let y = 2_540_000;
    let p = |x: i64| Point { x_nm: x, y_nm: y };
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_TRACKS,
        &json!({"layer":top,"width_nm":250_000,"points":[p(1_270_000), p(3_810_000), p(6_350_000), p(8_890_000)],"expected_revision":revision}),
    );
    h.run();
    let revision = h.state().session.revision();
    h.hover_at(at(&h, p(5_080_000)));
    h.run();
    h.key_press(Key::D);
    h.run();
    assert!(h.state().views.active.board.tracks.busy());
    h.key_press(Key::Escape);
    h.run();
    assert!(!h.state().views.active.board.tracks.busy());
    h.hover_at(at(&h, p(5_080_000)));
    h.run();
    h.key_press(Key::D);
    h.run();
    let lifted = Point { x_nm: 5_080_000, y_nm: 1_270_000 };
    let target = at(&h, lifted);
    click_canvas_at(&mut h, target);
    h.run_steps(100);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1, "one edit for the segment and its neighbors");
    let up = |x: i64| Point { x_nm: x, y_nm: lifted.y_nm };
    let expected = [p(1_270_000), p(2_540_000), up(3_810_000), up(6_350_000), p(7_620_000), p(8_890_000)];
    let copper = tracks(&h);
    assert_eq!(copper.len(), expected.len() - 1);
    for leg in expected.windows(2) {
        assert!(copper.iter().any(|t| [t.start, t.end] == leg), "missing reconnected leg {leg:?} in {copper:?}");
    }
}

/// With nothing selected, Properties summarizes the board: outline size, copper layers,
/// footprints, tracks, vias and unrouted connections.
#[test]
fn properties_summarize_the_board_when_nothing_is_selected() {
    let mut h = routable();
    h.state_mut().preferences.units = pcbcraft_chrome::units::Unit::Mm;
    h.run();
    assert!(h.query_by_label("No outline").is_some());
    let outline = layer_named(&h, "Board Outline");
    let revision = h.state().session.revision();
    let p = |x: i64, y: i64| json!({"x_nm":x,"y_nm":y});
    h.state_mut().run(
        pcbcraft_engine::ADD_DRAWING,
        &json!({"layer":outline,"points":[p(-5_000_000,-5_000_000),p(15_000_000,-5_000_000),p(15_000_000,5_000_000),p(-5_000_000,5_000_000)],"closed":true,"expected_revision":revision}),
    );
    add_track(&mut h, Point { x_nm: 2_540_000, y_nm: 2_540_000 }, Point { x_nm: 7_620_000, y_nm: 2_540_000 });
    h.run();
    // Each value sits in its own label's row: right of it and on the same line.
    let in_row = |h: &Harness<'_, PcbApp>, label: &str, value: &str| {
        h.query_all_by_label(label).any(|label| {
            let row = label.rect();
            h.query_all_by_label(value).any(|value| (value.rect().center().y - row.center().y).abs() < 2. && value.rect().left() > row.right())
        })
    };
    for (label, value) in [("Size", "20 mm × 10 mm"), ("Copper layers", "2"), ("Footprints", "2"), ("Tracks", "1"), ("Vias", "0"), ("Unrouted", "1")]
    {
        assert!(in_row(&h, label, value), "{label} shows {value}");
    }
    let line = &airwires(&h)[0];
    let (a, b) = (line.from.position, line.to.position);
    let path = [a, Point { x_nm: a.x_nm, y_nm: -2_540_000 }, Point { x_nm: b.x_nm, y_nm: -2_540_000 }, b];
    let top = layer_named(&h, "Top");
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":250_000,"points":path,"expected_revision":revision}));
    h.run();
    assert!(in_row(&h, "Unrouted", "0"), "the next frame uses the new connectivity revision");
}

/// The PCB canvas heading names the board and leaves the footprint count to Properties, which
/// shows it beside the canvas. A schematic heading keeps its sheet position.
#[test]
fn board_heading_leaves_the_footprint_count_to_properties() {
    let mut h = routable();
    h.run();
    let painted = |h: &Harness<'_, PcbApp>| -> Vec<String> {
        h.output().shapes.iter().filter_map(|s| if let egui::Shape::Text(t) = &s.shape { Some(t.galley.text().to_owned()) } else { None }).collect()
    };
    let path = h.state().views.active.sheet_path(&h.state().session).unwrap();
    let texts = painted(&h);
    assert!(texts.contains(&path), "the board path stays in the heading: {texts:?}");
    let count = h.query_all_by_label("Footprints").any(|label| {
        let row = label.rect();
        h.query_all_by_label("2").any(|value| (value.rect().center().y - row.center().y).abs() < 2. && value.rect().left() > row.right())
    });
    assert!(count, "Properties shows the footprint count");
    assert!(!texts.iter().any(|text| text.ends_with("footprints")), "the heading doesn't repeat the count: {texts:?}");
    let view = h.state().views.active.id();
    {
        let app = h.state_mut();
        app.views.switch_workspace(view, crate::editor_view::Workspace::Schematic, &app.session);
    }
    h.run();
    let texts = painted(&h);
    assert!(texts.iter().any(|text| text == "1 / 1"), "a schematic heading keeps the sheet position: {texts:?}");
}

/// Independent track and via filters apply to clicking, marquee and connected selection.
#[test]
fn vias_filter_separately_from_tracks() {
    let mut h = routable();
    let track = add_track(&mut h, Point { x_nm: 2_540_000, y_nm: 2_540_000 }, Point { x_nm: 7_620_000, y_nm: 2_540_000 });
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_VIA,
        &json!({"at":{"x_nm":7_620_000,"y_nm":2_540_000},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":revision}),
    );
    h.run();
    let via = vias(&h)[0].id;
    let view = h.state().views.active.id();
    let ctx = h.ctx.clone();
    let on_track = at(&h, Point { x_nm: 5_080_000, y_nm: 2_540_000 });
    h.hover_at(on_track);
    h.run();
    h.key_press(Key::U);
    h.run();
    assert_eq!(h.state().views.active.board.tracks.selected, std::collections::BTreeSet::from([track, via]));
    h.state_mut().views.active.board.tracks.selected = std::collections::BTreeSet::from([track, via]);
    h.state_mut().run_window_command(&ctx, "view.set_selection_filters", &json!({"view":view.0,"vias":false})).unwrap();
    assert_eq!(h.state().views.active.board.tracks.selected, std::collections::BTreeSet::from([track]), "only the via leaves the selection");
    h.run();
    h.key_press(Key::U);
    h.run();
    assert_eq!(h.state().views.active.board.tracks.selected, std::collections::BTreeSet::from([track]), "connected selection skips filtered vias");
    let on_via = at(&h, Point { x_nm: 7_620_000, y_nm: 2_540_000 });
    click_canvas_at(&mut h, on_via);
    assert_eq!(h.state().views.active.board.tracks.selected, std::collections::BTreeSet::from([track]), "the track is picked under the filtered via");
    let (from, to) = (at(&h, Point { x_nm: 1_524_000, y_nm: -2_540_000 }), at(&h, Point { x_nm: 8_636_000, y_nm: 3_810_000 }));
    h.hover_at(from);
    h.run();
    h.drag_at(from);
    h.run();
    h.hover_at(to);
    h.run();
    h.drop_at(to);
    h.run();
    assert_eq!(h.state().views.active.board.tracks.selected, std::collections::BTreeSet::from([track]), "the box skips the via");
    h.state_mut().set_selection_filters(view, &json!({"vias": true, "tracks": false})).unwrap();
    assert!(h.state().views.active.board.tracks.selected.is_empty());
    h.run();
    click_canvas_at(&mut h, on_via);
    assert_eq!(h.state().views.active.board.tracks.selected, std::collections::BTreeSet::from([via]));
    h.hover_at(on_track);
    h.run();
    h.key_press(Key::U);
    h.run();
    assert_eq!(
        h.state().views.active.board.tracks.selected,
        std::collections::BTreeSet::from([via]),
        "connected selection keeps only the enabled kind"
    );
    click_canvas_at(&mut h, on_track);
    assert!(h.state().views.active.board.tracks.selected.is_empty(), "a track-only hit is ignored when tracks are disabled");
}

/// Saved filter settings from before the Vias row keep existing choices and enable vias.
#[test]
fn older_filter_settings_default_vias_to_enabled() {
    let filters: crate::selection_filters::Filters = serde_json::from_value(json!({"tracks":false,"footprints":false})).unwrap();
    assert!(filters.vias);
    assert!(!filters.tracks);
    assert!(!filters.footprints);
}

/// At a T-junction, D keeps the connection: a dragged end on the middle of another track holds
/// there while the segment pivots, and a track ending along a dragged segment follows it.
#[test]
fn d_keeps_t_junctions_attached() {
    let mut h = routable();
    let mm = |x: i64, y: i64| Point { x_nm: x * 1_270_000, y_nm: y * 1_270_000 };
    let bus = add_track(&mut h, mm(1, 2), mm(7, 2));
    let stub = add_track(&mut h, mm(4, 2), mm(4, 4));
    let drag = |h: &mut Harness<'_, PcbApp>, from: Point, to: Point| {
        h.hover_at(at(h, from));
        h.run();
        h.key_press(Key::D);
        h.run();
        let target = at(h, to);
        click_canvas_at(h, target);
        assert_eq!(h.state().message, None);
    };
    let ends = |h: &Harness<'_, PcbApp>, id| tracks(h).into_iter().find(|t| t.id == id).map(|t| (t.start, t.end)).unwrap();

    let revision = h.state().session.revision();
    drag(&mut h, mm(4, 3), mm(5, 3));
    assert_eq!(ends(&h, stub), (mm(5, 3), mm(5, 4)), "the picked span moves to the pointer");
    let connector = tracks(&h).into_iter().find(|t| t.start == mm(4, 2) && t.end == mm(5, 3)).expect("a return joins the span to the bus");

    assert_eq!(ends(&h, bus), (mm(1, 2), mm(7, 2)), "the bus does not move");
    assert_eq!(h.state().session.revision(), revision + 1);

    drag(&mut h, mm(2, 2), mm(2, 1));
    assert_eq!(ends(&h, bus), (mm(1, 1), mm(7, 1)));
    assert_eq!(ends(&h, connector.id), (mm(4, 1), mm(5, 3)), "the attached end follows the bus");
    assert_eq!(ends(&h, stub), (mm(5, 3), mm(5, 4)), "the far end retains its connection");
    assert_eq!(h.state().session.revision(), revision + 2);
}

/// Moving a footprint with M carries the track on its pad: the placed move commits the footprint
/// and the stretched track as one undo step, and undo restores both.
#[test]
fn footprint_moves_carry_routed_tracks() {
    let mut h = routable();
    let line = airwires(&h)[0].clone();
    let (pad, owner) = (line.from.position, line.from.footprint.clone());
    let free = Point { x_nm: pad.x_nm, y_nm: pad.y_nm + 2_540_000 };
    let stub = add_track(&mut h, pad, free);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    let position = h.state().session.project().unwrap().boards().next().unwrap().footprints().find(|f| f.id == owner).unwrap().position;
    h.hover_at(at(&h, position));
    h.run();
    h.key_press(Key::M);
    h.run();
    assert!(h.state().views.active.board.draft.is_some());
    let destination = at(&h, Point { x_nm: position.x_nm, y_nm: position.y_nm - 2_540_000 });
    click_canvas_at(&mut h, destination);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1, "the footprint and its track move in one edit");
    let track = tracks(&h).into_iter().find(|t| t.id == stub).unwrap();
    assert_eq!((track.start, track.end), (Point { x_nm: pad.x_nm, y_nm: pad.y_nm - 2_540_000 }, free));
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// The shared lock control handles mixed copper and keeps its geometry fields inspectable but disabled.
#[test]
fn copper_lock_control_preserves_selection_and_guards_delete() {
    let mut h = routable();
    let top = layer_named(&h, "Top");
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_TRACKS,
        &json!({"layer":top,"width_nm":250_000,
        "points":[{"x_nm":1_270_000,"y_nm":2_540_000},{"x_nm":6_350_000,"y_nm":2_540_000}],"expected_revision":revision}),
    );
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_VIA,
        &json!({"at":{"x_nm":2_540_000,"y_nm":5_080_000},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":revision}),
    );
    assert!(h.state().message.is_none());
    let track = tracks(&h)[0].id;
    let via = h.state().session.project().unwrap().boards().next().unwrap().vias()[0].id;
    for id in [track, via] {
        h.state_mut().views.active.board.tracks.selected = std::collections::BTreeSet::from([id]);
        h.run();
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        click(&mut h, "Copper lock");
        click(&mut h, "Locked");
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
        let board = h.state().session.project().unwrap().boards().next().unwrap();
        assert!(board.tracks().iter().any(|track| track.id == id && track.locked) || board.vias().iter().any(|via| via.id == id && via.locked));
        click(&mut h, "Copper lock");
        click(&mut h, "Unlocked");
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
    h.state_mut().views.active.board.tracks.selected.extend([track, via]);
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click(&mut h, "Copper lock");
    click(&mut h, "Locked");
    assert!(tracks(&h)[0].locked);
    assert!(h.state().session.project().unwrap().boards().next().unwrap().vias()[0].locked);
    assert!(h.get_by_label("Selected track width").accesskit_node().is_disabled());
    assert!(h.get_by_label("Selected via pad").accesskit_node().is_disabled());
    assert!(h.get_by_label("Selected via drill").accesskit_node().is_disabled());
    let locked = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.key_press(Key::Delete);
    h.run();
    assert!(h.state().message.as_ref().is_some_and(|message| message.contains("locked")));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), locked);
    assert!(h.state().views.active.board.tracks.selected.contains(&track));
    click(&mut h, "Copper lock");
    click(&mut h, "Unlocked");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert!(tracks(&h)[0].locked);
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
    h.run();
    assert!(!tracks(&h)[0].locked);
    let board = h.state().session.project().unwrap().board_target().unwrap().board;
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::SET_COPPER_LOCKED, &json!({"board":board,"tracks":[track],"locked":true,"expected_revision":revision}));
    h.state_mut().views.active.board.tracks.selected.extend([track, via]);
    h.run();
    assert!(h.output().shapes.iter().any(|shape| matches!(&shape.shape,egui::Shape::Text(text) if text.galley.job.text=="Mixed")));
    click(&mut h, "Copper lock");
    click(&mut h, "Locked");
    let before_duplicate = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.state_mut().duplicate_board_clipboard();
    h.run();
    assert!(h.state().views.active.board.clipboard.active(), "{:?}", h.state().message);
    let target = at(&h, Point { x_nm: 7_620_000, y_nm: 5_080_000 });
    click_canvas_at(&mut h, target);
    h.run();
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    assert_eq!(tracks(&h).len(), 2);
    assert!(tracks(&h).iter().all(|track| track.locked));
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    assert_eq!(board.vias().len(), 2);
    assert!(board.vias().iter().all(|via| via.locked));
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before_duplicate);
}

/// Dragging an unlocked middle segment cannot stretch a neighboring locked segment.
#[test]
fn segment_drag_cannot_move_a_locked_neighbor() {
    let mut h = routable();
    let top = layer_named(&h, "Top");
    let p = |x| Point { x_nm: x, y_nm: 2_540_000 };
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_TRACKS,
        &json!({"layer":top,"width_nm":250_000,
        "points":[p(1_270_000),p(3_810_000),p(6_350_000),p(8_890_000)],"expected_revision":revision}),
    );
    let first = tracks(&h).iter().find(|track| track.start == p(1_270_000)).unwrap().id;
    let board = h.state().session.project().unwrap().board_target().unwrap().board;
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::SET_COPPER_LOCKED, &json!({"board":board,"tracks":[first],"locked":true,"expected_revision":revision}));
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let pickup = at(&h, p(5_080_000));
    let target = at(&h, Point { x_nm: 5_080_000, y_nm: 1_270_000 });
    let default_policy = h.state().views.active.board.tracks.drag_policy;
    for (held, policy) in [(false, default_policy), (true, crate::board_tracks::DragPolicy::Free), (false, crate::board_tracks::DragPolicy::Stop)] {
        h.state_mut().message = None;
        h.state_mut().views.active.board.tracks.drag_policy = policy;
        h.hover_at(pickup);
        h.run();
        if held {
            h.drag_at(pickup);
            h.hover_at(target);
            h.run();
            h.drop_at(target);
        } else {
            h.key_press(Key::D);
            h.run();
            click_canvas_at(&mut h, target);
        }
        h.run_steps(80);
        assert!(!h.state().views.active.board.tracks.busy(), "refused {policy:?} drop still owns input");
        assert!(h.state().message.as_ref().is_some_and(|message| message.contains("locked")));
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Escape cancels a pending check without a model edit; ordinary camera navigation remains
/// available, while releasing the view's input prevents its delayed report from publishing.
#[test]
fn checker_escape_navigation_and_view_release_preserve_authored_state() {
    let mut h = routable();
    let snapshot = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    h.state_mut().run_drc();
    assert!(h.state().views.active.board.drc.pending());
    h.key_press(Key::Escape);
    h.step();
    assert!(!h.state().views.active.board.drc.pending());
    h.state_mut().run_drc();
    let rect = h.get_by_label("PCB canvas").rect();
    let point = rect.center();
    h.event(egui::Event::PointerMoved(point));
    h.event(egui::Event::MouseWheel {
        source: egui::MouseWheelSource::Unknown,
        unit: egui::MouseWheelUnit::Line,
        phase: egui::TouchPhase::Move,
        delta: egui::vec2(0., 1.),
        modifiers: egui::Modifiers::NONE,
    });
    h.step();
    assert!(h.state().views.active.board.drc.pending());
    h.state_mut().views.active.release_input();
    h.step();
    assert!(!h.state().views.active.board.drc.pending());
    assert_eq!(h.state().session.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
}

/// Higher-priority keyboard owners retain Escape while a checker is pending. The unclaimed
/// canvas key still cancels the checker through the same shortcut dispatcher.
#[test]
fn checker_escape_respects_popup_text_and_assistant_keyboard_ownership() {
    let mut h = routable();
    let ctx = h.ctx.clone();
    let popup = egui::Id::unique("checker escape host popup");
    h.state_mut().run_drc();
    egui::Popup::open_id(&ctx, popup);
    h.key_press(Key::Escape);
    h.step();
    assert!(h.state().views.active.board.drc.pending(), "the host must not steal a popup's Escape");
    egui::Popup::close_id(&ctx, popup);
    h.state_mut().views.active.board.drc.cancel();
    for owner in 0..4 {
        h.state_mut().run_drc();
        let popup = egui::Id::unique("checker escape owner");
        if owner == 0 {
            egui::Popup::open_id(&ctx, popup);
        }
        let mut text = String::new();
        let _ = ctx.run_ui(
            egui::RawInput {
                focused: true,
                events: vec![egui::Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }],
                ..Default::default()
            },
            |ui| {
                let ctx = ui.ctx().clone();
                if owner == 1 {
                    ui.text_edit_singleline(&mut text).request_focus();
                    assert!(ctx.egui_wants_keyboard_input());
                }
                let view = h.state().views.active.id();
                h.state_mut().shortcuts(&ctx, owner == 2, view);
                assert_eq!(h.state().views.active.board.drc.pending(), owner != 3);
                assert_eq!(ctx.input(|i| i.key_pressed(Key::Escape)), owner != 3);
            },
        );
        egui::Popup::close_id(&ctx, popup);
        ctx.memory_mut(|memory| {
            if let Some(id) = memory.focused() {
                memory.surrender_focus(id);
            }
        });
        h.state_mut().views.active.board.drc.cancel();
    }
}

/// A route remains a neutral ghost while preparation is pending. Escape during that interval
/// revokes even a final-click request, while leaving the board and undo revision untouched.
#[test]
fn escape_revokes_a_pending_final_route_before_publication() {
    let mut h = routable();
    // A detour exceeds the warm inline allowance, keeping a real final request pending.
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_VIA,
        &json!({"at":{"x_nm":2_540_000,"y_nm":-5_080_000},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":revision}),
    );
    h.run();
    h.key_press(Key::X);
    h.run();
    click_route(&mut h, Point { x_nm: 0, y_nm: -5_080_000 });
    let revision = h.state().session.revision();
    h.hover_at(at(&h, Point { x_nm: 5_080_000, y_nm: -5_080_000 }));
    h.run_steps(1);
    assert!(matches!(h.state().views.active.board.tracks.preparation_status().as_deref(), Some("Planning route") | Some("Preparing route")));
    h.key_press(Key::Enter);
    h.run_steps(1);
    assert_eq!(h.state().session.revision(), revision);
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(h.state().session.revision(), revision);
    assert!(tracks(&h).is_empty());
    assert!(!h.state().views.active.board.tracks.routing());
}

/// Real ribbon selections independently override class preferences and survive subsequent
/// unclassified pickup. A hard-invalid explicit width is refused without replacement or edits.
#[test]
fn explicit_sizes_survive_classified_and_unclassified_pickups() {
    for (width_override, via_override) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut h = routable();
        h.state_mut().preferences.units = pcbcraft_chrome::units::Unit::Mm;
        classify_route(
            &mut h,
            "Power",
            json!({"min_track_width_nm":400000,"preferred_track_width_nm":500000,
            "preferred_via_diameter_nm":1000000,"preferred_via_drill_nm":500000}),
        );
        let line = airwires(&h)[0].clone();
        if width_override {
            click(&mut h, "Track / line width");
            click(&mut h, "0.4 mm");
        }
        if via_override {
            click(&mut h, "Via pad / drill");
            click(&mut h, "0.8 / 0.4 mm");
        }
        let before = h.state().session.snapshot().unwrap();
        h.key_press(Key::X);
        h.run();
        click_route(&mut h, line.from.position);
        let state = &h.state().views.active.board.tracks;
        assert_eq!(state.width_nm, if width_override { 400000 } else { 500000 });
        assert_eq!((state.via_diameter_nm, state.via_drill_nm), if via_override { (800000, 400000) } else { (1000000, 500000) });
        click(&mut h, "Track / line width");
        click(&mut h, "0.75 mm");
        click(&mut h, "Via pad / drill");
        click(&mut h, "0.8 / 0.4 mm");
        h.key_press(Key::Escape);
        h.run();
        h.key_press(Key::X);
        h.run();
        click_route(&mut h, Point { x_nm: 2540000, y_nm: -2540000 });
        let state = &h.state().views.active.board.tracks;
        assert_eq!((state.width_nm, state.via_diameter_nm, state.via_drill_nm), (750000, 800000, 400000));
        assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
        h.key_press(Key::Escape);
        h.run();
        h.key_press_modifiers(Modifiers { ctrl: true, command: true, shift: true, ..Modifiers::NONE }, Key::X);
        h.run();
        let revision = h.state().session.revision();
        click_route(&mut h, line.from.position);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while h.state().session.revision() == revision {
            assert!(std::time::Instant::now() < deadline, "{:?}", h.state().message);
            h.step();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(h.state().message, None);
        assert_eq!((vias(&h)[0].diameter_nm, vias(&h)[0].drill_nm), (800000, 400000));
        h.key_press(Key::Escape);
        h.run();
        click(&mut h, "Track / line width");
        click(&mut h, "0.1 mm");
        let before = h.state().session.snapshot().unwrap();
        h.key_press(Key::X);
        h.run();
        click_route(&mut h, line.to.position);
        assert!(!h.state().views.active.board.tracks.routing());
        assert_eq!(h.state().views.active.board.tracks.width_nm, 100000);
        assert!(h.state().message.as_ref().is_some_and(|message| message.contains("minimum")));
        assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
        let board = h.state().session.project().unwrap().board_target().unwrap().board;
        let revision = h.state().session.revision();
        h.state_mut().run(
            pcbcraft_engine::SET_RULES,
            &json!({"board":board,"expected_revision":revision,
            "rules":pcbcraft_engine::board::rules::Values{clearance_nm:300000,..Default::default()}}),
        );
        h.run();
        assert_eq!(h.state().views.active.board.tracks.width_nm, 250000);
        click_route(&mut h, line.to.position);
        assert_eq!(h.state().message, None);
        assert!(h.state().views.active.board.tracks.routing());
        let state = &h.state().views.active.board.tracks;
        assert_eq!((state.width_nm, state.via_diameter_nm, state.via_drill_nm), (500000, 1000000, 500000));
    }
}

/// Unresolved via preferences do not prevent a track-only route, but V, layer keys and the
/// route menu cannot insert stale sizes. An explicit valid pair resolves only that operation.
#[test]
fn unresolved_via_defaults_block_layer_changes_until_explicitly_resolved() {
    let mut h = routable();
    h.state_mut().preferences.units = pcbcraft_chrome::units::Unit::Mm;
    let class = classify_route(
        &mut h,
        "Power",
        json!({"preferred_track_width_nm":500000,"preferred_via_diameter_nm":600000,"preferred_via_drill_nm":300000}),
    );
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::net_classes::CREATE,
        &json!({"name":"Alternative via","rules":{"preferred_via_diameter_nm":800000,"preferred_via_drill_nm":400000},"expected_revision":revision}),
    );
    let alternative = h.state().session.project().unwrap().net_classes().definitions.iter().find(|definition| definition.id != class).unwrap().id;
    let anchor = h.state().session.project().unwrap().inspect_net_registry().unwrap()["nets"][0]["anchor"].clone();
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::nets::SET_CLASSES,
        &json!({"target":{"kind":"derived","anchor":anchor},"classes":[class,alternative],"expected_revision":revision}),
    );
    h.run();
    let line = airwires(&h)[0].clone();
    let top = layer_named(&h, "Top");
    let bottom = layer_named(&h, "Bottom");
    let first = Point { x_nm: line.from.position.x_nm, y_nm: -2540000 };
    let last = Point { x_nm: line.to.position.x_nm, y_nm: -2540000 };
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    h.key_press(Key::X);
    h.run();
    click_route(&mut h, line.from.position);
    assert!(h.state().views.active.board.tracks.routing());
    assert_eq!(h.state().message, None);
    via_at(&mut h, first);
    assert_eq!(h.state().views.active.board.active_layer.as_deref(), Some(top.as_str()));
    assert!(h.state().message.as_ref().is_some_and(|message| message.contains("unresolved")));
    click(&mut h, "Track / line width");
    click(&mut h, "0.75 mm");
    h.key_press(Key::X);
    h.run();
    click_route(&mut h, line.from.position);
    assert!(h.state().views.active.board.tracks.routing());
    h.hover_at(at(&h, first));
    h.run();
    h.key_press(Key::PageDown);
    h.run();
    assert_eq!(h.state().views.active.board.active_layer.as_deref(), Some(top.as_str()));
    right_click_route(&mut h, first);
    click(&mut h, "Place through via");
    assert_eq!(h.state().views.active.board.active_layer.as_deref(), Some(top.as_str()));
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert!(h.state().views.active.board.tracks.routing());
    assert!(vias(&h).is_empty());
    // Completing a track without a via does not depend on those conflicting preferences.
    click_route(&mut h, first);
    click_route(&mut h, last);
    click_route(&mut h, line.to.position);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while h.state().session.revision() == revision {
        assert!(std::time::Instant::now() < deadline, "{:?}", h.state().message);
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(h.state().message, None);
    assert!(vias(&h).is_empty());
    h.key_press(Key::Escape);
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert!(tracks(&h).is_empty());
    h.key_press(Key::X);
    h.run();
    click_route(&mut h, line.from.position);
    click(&mut h, "Via pad / drill");
    click(&mut h, "0.8 / 0.4 mm");
    h.key_press(Key::X);
    h.run();
    click_route(&mut h, line.from.position);
    via_at(&mut h, first);
    assert_eq!(h.state().views.active.board.active_layer.as_deref(), Some(bottom.as_str()));
    via_at(&mut h, last);
    assert_eq!(h.state().views.active.board.active_layer.as_deref(), Some(top.as_str()));
    let revision = h.state().session.revision();
    click_route(&mut h, line.to.position);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while h.state().session.revision() == revision {
        assert!(std::time::Instant::now() < deadline, "{:?}", h.state().message);
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(h.state().message, None);
    assert_eq!(vias(&h).len(), 2);
    assert!(vias(&h).iter().all(|via| via.diameter_nm == 800000 && via.drill_nm == 400000));
    assert_eq!(h.state().session.revision(), revision + 1);
}

/// A Ctrl+PgDn via uses the preview's latched track end through the release band, then
/// follows the unsnapped pointer beyond it. Publication and Undo retain the exact point.
#[test]
fn review408_via_uses_latched_preview_target_until_release() {
    for offset in [10., 13.] {
        let mut h = routable();
        let line = airwires(&h)[0].clone();
        let endpoint = Point { x_nm: 5_080_000, y_nm: -2_540_000 };
        let revision = h.state().session.revision();
        let layer = layer_named(&h, "Top");
        h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":layer,"width_nm":250000,"points":[line.from.position,Point {x_nm:line.from.position.x_nm,y_nm:endpoint.y_nm},endpoint],"expected_revision":revision}));
        h.run();
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        h.key_press(Key::X);
        h.run();
        click_route(&mut h, line.to.position);
        let contact = at(&h, endpoint);
        h.event(egui::Event::ModifiersChanged(Modifiers::CTRL));
        h.hover_at(contact);
        h.run_steps(30);
        let pointer = contact + egui::vec2(offset, 0.);
        let free = h.state().views.active.camera.unsnapped(pointer, h.get_by_label("PCB canvas").rect());
        let expected = if offset <= 12. { endpoint } else { free };
        h.hover_at(pointer);
        h.run_steps(30);
        assert!(preview_ends_at(&h, pcbcraft_chrome::canvas_scheme::active().copper_front, at(&h, expected)));
        h.key_press_modifiers(Modifiers::CTRL, Key::PageDown);
        h.run_steps(30);
        assert_eq!(h.state().message, None);
        assert_eq!(h.state().views.active.board.active_layer.as_deref(), Some(layer_named(&h, "Bottom").as_str()));
        h.key_press_modifiers(Modifiers::CTRL, Key::Enter);
        h.run_steps(30);
        assert_eq!(h.state().message, None);
        assert_eq!(vias(&h).iter().map(|via| via.at).collect::<Vec<_>>(), vec![expected], "offset {offset}: committed via differs from preview");
        h.state_mut().run("edit.undo", &json!({}));
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// A one-point reached plan at the fixed head must validate its via there, even while
/// the display retains a longer preview. Landing on a bottom-layer class that rejects
/// the via size cannot change layers or history.
#[test]
fn review408_via_at_fixed_head_validates_adopted_geometry() {
    for blocked in [false, true] {
        let mut h = routable();
        let start = Point { x_nm: 1_270_000, y_nm: -5_080_000 };
        let head = Point { x_nm: 5_080_000, y_nm: -5_080_000 };
        let old_target = Point { x_nm: 7_620_000, y_nm: -5_080_000 };
        let top = layer_named(&h, "Top");
        let bottom = layer_named(&h, "Bottom");
        if blocked {
            let pad = airwires(&h)[0].from.position;
            let revision = h.state().session.revision();
            h.state_mut().run(
                pcbcraft_engine::ADD_TRACKS,
                &json!({
                    "layer":top,"width_nm":250_000,
                    "points":[pad,Point { x_nm: pad.x_nm, y_nm: 2_540_000 },
                        Point { x_nm: head.x_nm, y_nm: 2_540_000 },head],
                    "layer_changes":[{"at":1,"layer":bottom}],
                    "via_diameter_nm":1_000_000,"via_drill_nm":500_000,
                    "expected_revision":revision
                }),
            );
            assert_eq!(h.state().message, None);
            h.run();
            classify_route(&mut h, "Larger landing via", json!({"min_via_diameter_nm":800_000}));
        }
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        h.key_press(Key::X);
        h.run();
        click_route(&mut h, start);
        click_route(&mut h, head);
        h.hover_at(at(&h, old_target));
        h.run_steps(30);
        assert!(preview_ends_at(&h, pcbcraft_chrome::canvas_scheme::active().copper_front, at(&h, old_target)));
        via_at(&mut h, head);
        h.run_steps(30);
        let state = &h.state().views.active.board;
        assert_eq!(state.active_layer.as_deref(), Some(if blocked { top.as_str() } else { bottom.as_str() }), "blocked={blocked}");
        assert!(state.tracks.routing(), "the fixed route must survive via validation");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        if blocked {
            assert!(h.state().message.is_some(), "the via at the head must fail before layer adoption");
        } else {
            assert_eq!(h.state().message, None);
            h.key_press(Key::Enter);
            h.run_steps(30);
            assert_eq!(h.state().message, None);
            assert_eq!(vias(&h).iter().map(|via| via.at).collect::<Vec<_>>(), vec![head]);
            assert!(tracks(&h).iter().all(|track| track.start != old_target && track.end != old_target));
            h.state_mut().run("edit.undo", &json!({}));
            assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        }
    }
}

/// The real menu switches to shove, hides displaced originals and publishes incoming and
/// displaced copper in one edit. Cancel restores the authored view without touching history.
#[test]
fn shove_menu_preview_cancel_and_atomic_publication() {
    for cancel in [true, false] {
        let mut h = routable();
        let layer = h.state().views.active.board.active_layer.clone().unwrap();
        let a = Point { x_nm: 0, y_nm: -7_620_000 };
        let b = Point { x_nm: 10_160_000, y_nm: -7_620_000 };
        let start = Point { x_nm: 2_540_000, y_nm: -5_080_000 };
        let end = Point { x_nm: 7_620_000, y_nm: -7_620_000 };
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":layer,"width_nm":250_000,"points":[a,b],"expected_revision":revision}));
        h.run();
        let original = tracks(&h)[0].clone();
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let revision = h.state().session.revision();
        h.key_press(Key::X);
        h.run();
        right_click_route(&mut h, start);
        click(&mut h, "Shove tracks");
        if !cancel {
            right_click_route(&mut h, start);
            click(&mut h, "Merge same-net copper");
        }
        click_route(&mut h, start);
        h.hover_at(at(&h, end));
        h.run_steps(200);
        assert_eq!(h.state().message, None);
        assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
        let base = pcbcraft_chrome::canvas_scheme::active().copper_front;
        assert!(!track_has_color(&h, [a, b], base), "the displaced original was still painted");
        assert!(preview_ends_at(&h, base, at(&h, end)), "missing incoming shove preview");
        if cancel {
            h.key_press(Key::Escape);
            h.run();
            assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
            assert!(track_has_color(&h, [a, b], base));
        } else {
            click_route(&mut h, end);
            h.key_press(Key::Enter);
            h.run_steps(100);
            assert_eq!(h.state().message, None);
            assert_eq!(h.state().session.revision(), revision + 1);
            assert!(tracks(&h).len() > 2);
            assert_ne!(tracks(&h).iter().find(|t| t.id == original.id), Some(&original));
            let board = h.state().session.project().unwrap().boards().next().unwrap();
            assert!(
                !board
                    .check_design(board.effective_rules().values)
                    .violations
                    .iter()
                    .any(|v| matches!(v.kind, pcbcraft_engine::board::drc::Kind::Clearance | pcbcraft_engine::board::drc::Kind::Short))
            );
            let after = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
            h.state_mut().run("edit.undo", &json!({}));
            h.run();
            assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
            h.state_mut().run("edit.redo", &json!({}));
            h.run();
            assert_eq!(after, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
        }
    }
}

/// The route menu enables through-via shove in either theme. Preview replaces the live
/// ring at its source, with Escape and publication sharing the normal route lifecycle.
#[test]
fn shove_via_menu_previews_and_publishes_the_displayed_center() {
    let p = |x, y| Point { x_nm: x, y_nm: y };
    let (start, end) = (p(2_540_000, -7_620_000), p(7_620_000, -7_620_000));
    let original = p(5_080_000, -7_920_000);
    for (theme, cancel) in [(ThemeChoice::Dark, true), (ThemeChoice::Light, false)] {
        let mut h = routable();
        h.state_mut().preferences.theme = theme;
        let revision = h.state().session.revision();
        h.state_mut()
            .run(pcbcraft_engine::ADD_VIA, &json!({"at":original,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":revision}));
        h.run();
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let revision = h.state().session.revision();
        let id = vias(&h)[0].id;
        h.key_press(Key::X);
        h.run();
        right_click_route(&mut h, start);
        let tracks_row = h.get_by_label("Shove tracks").rect();
        let vias_row = h.get_by_label("Shove tracks and vias").rect();
        assert!((tracks_row.left() - vias_row.left()).abs() < 1. && vias_row.top() >= tracks_row.bottom() - 1.);
        click(&mut h, "Shove tracks and vias");
        click_route(&mut h, start);
        h.hover_at(at(&h, end));
        h.run_steps(200);
        let moves = h.state().views.active.board.tracks.displacements().1;
        assert_eq!(moves.len(), 1, "{theme:?} {:?}", h.state().views.active.board.tracks.preparation_status());
        assert_eq!(moves[0].via, id);
        let target = moves[0].at;
        assert_ne!(target, original);
        let ring_at = |h: &Harness<'_, PcbApp>, point, color| {
            let center = at(h, point);
            h.output().shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Circle(c) if c.fill == color && c.center.distance(center) < 0.05))
        };
        let scheme = pcbcraft_chrome::canvas_scheme::active();
        assert!(ring_at(&h, target, scheme.route_preview.gamma_multiply(0.6)));
        assert!(!ring_at(&h, original, scheme.via));
        assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
        if cancel {
            h.key_press(Key::Escape);
            h.run();
            assert!(ring_at(&h, original, scheme.via));
            assert_eq!(h.state().session.revision(), revision);
        } else {
            click_route(&mut h, end);
            h.key_press(Key::Enter);
            h.run_steps(200);
            assert_eq!(h.state().message, None);
            assert_eq!(h.state().session.revision(), revision + 1);
            assert_eq!((vias(&h)[0].id, vias(&h)[0].at), (id, target));
            h.state_mut().run("edit.undo", &json!({}));
            h.run();
        }
        assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
    }
}

/// Finish track uses the popup's canvas target and commits the shown via move in the same edit.
#[test]
fn finish_track_menu_commits_the_open_leg_and_its_via_move() {
    let mut h = routable();
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let (start, prefix, end) = (p(2_540_000, -7_620_000), p(3_810_000, -7_620_000), p(7_620_000, -7_620_000));
    let original = p(5_080_000, -7_920_000);
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::ADD_VIA, &json!({"at":original,"expected_revision":revision}));
    h.run();
    let id = vias(&h)[0].id;
    let revision = h.state().session.revision();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();

    h.key_press(Key::X);
    h.run();
    right_click_route(&mut h, start);
    click(&mut h, "Shove tracks and vias");
    click_route(&mut h, start);
    click_route(&mut h, prefix);
    h.hover_at(at(&h, end));
    h.run_steps(200);
    let state = &h.state().views.active.board.tracks;
    assert_eq!(state.fixed_route_points().unwrap(), [start, prefix]);
    let moves = state.displacements().1;
    assert_eq!(moves.len(), 1);
    let shown = moves[0].at;
    assert_ne!(shown, original);
    assert_eq!(h.state().session.revision(), revision);

    right_click_route(&mut h, end);
    click(&mut h, "Finish track");
    h.run_steps(200);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    assert!(tracks(&h).iter().any(|track| track.end == end));
    assert_eq!((vias(&h)[0].id, vias(&h)[0].at), (id, shown));
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// D retains the selected shove policy, stretches the attached track, and moves an
/// unrelated rail to its prepared preview geometry in the same undoable command.
#[test]
fn shove_drag_previews_connected_ends_and_publishes_the_neighbor() {
    let mut h = routable();
    h.state_mut().views.active.board.tracks.drag_policy = crate::board_tracks::DragPolicy::Route(pcbcraft_engine::board::route::Mode::Shove);
    let p = |x, y| Point { x_nm: x, y_nm: y };
    let joint = p(2_540_000, -5_080_000);
    let pinned = p(2_540_000, -2_540_000);
    let segment = add_track(&mut h, joint, p(7_620_000, -5_080_000));
    let attached = add_track(&mut h, pinned, joint);
    let rail = add_track(&mut h, p(0, -7_720_000), p(10_160_000, -7_720_000));
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let originals = tracks(&h);
    let revision = h.state().session.revision();
    let pickup = p(5_080_000, -5_080_000);
    let target = p(5_080_000, -7_620_000);
    h.key_press(Key::X);
    h.run();
    right_click_route(&mut h, pickup);
    click(&mut h, "Shove tracks");
    h.key_press(Key::Escape);
    h.run();
    for cancel in [true, false] {
        h.hover_at(at(&h, pickup));
        h.run();
        h.key_press(Key::D);
        h.run();
        h.hover_at(at(&h, target));
        h.run_steps(200);
        let paths = h.state().views.active.board.tracks.replacements().to_vec();
        assert!(paths.iter().any(|path| path.track == rail), "missing dragged rail: {:?}", h.state().views.active.board.tracks.preparation_status());
        assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
        if cancel {
            let previous = h.state().views.active.board.tracks.displayed_drag_paths().to_vec();
            h.hover_at(at(&h, p(target.x_nm + 1_270_000, target.y_nm)));
            h.step();
            let preview = &h.state().views.active.board.tracks;
            assert_eq!(preview.replacements(), paths, "the pushed rail stays displayed during the next solve");
            assert_eq!(preview.displayed_drag_paths(), previous, "its grabbed track and follower must stay in the same solved pose");
            h.run_steps(200);
            let grabbed = h.state().views.active.board.tracks.displayed_drag_paths().iter().find(|e| e.track == segment).unwrap();
            assert_eq!(grabbed.points[0], p(joint.x_nm, target.y_nm));
            assert_eq!(grabbed.points.last().unwrap().x_nm, 7_620_000 + 1_270_000);
            h.hover_at(at(&h, pickup));
            h.step();
            let preview = &h.state().views.active.board.tracks;
            assert!(preview.displayed_drag_paths().is_empty() && preview.replacements().is_empty(), "returning to pickup restores both tracks");
            h.key_press(Key::Escape);
            h.run();
            assert!(h.state().views.active.board.tracks.replacements().is_empty());
        } else {
            click_route(&mut h, target);
            h.run_steps(200);
            assert_eq!(h.state().message, None);
            assert_eq!(h.state().session.revision(), revision + 1);
            let laid = tracks(&h);
            let dragged = laid.iter().find(|t| t.id == segment).unwrap();
            let follower = laid.iter().find(|t| t.id == attached).unwrap();
            assert_eq!((dragged.start, dragged.end), (p(joint.x_nm, target.y_nm), p(7_620_000, target.y_nm)));
            assert_eq!((follower.start, follower.end), (pinned, dragged.start));
            assert_published_replacements(&originals, &laid, &paths);
            h.state_mut().run("edit.undo", &json!({}));
            h.run();
        }
        assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
    }
}

/// A moving pointer must let the current shove finish. On release the exact
/// captured target wins even when an earlier position was already prepared.
#[test]
fn moving_pointer_keeps_shove_work_alive_and_places_the_release() {
    use pcbcraft_engine::board::route::Mode;
    let mut h = routable();
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let joint = p(2_540_000, -5_080_000);
    let segment = add_track(&mut h, joint, p(7_620_000, -5_080_000));
    let follower = add_track(&mut h, p(joint.x_nm, -2_540_000), joint);
    let rail = add_track(&mut h, p(-2_540_000, -7_720_000), p(12_700_000, -7_720_000));
    let mut expected = tracks(&h);
    let original_vias = vias(&h);
    h.state_mut().views.active.board.tracks.drag_policy = crate::board_tracks::DragPolicy::Route(Mode::Shove);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    let pickup = p(5_080_000, -5_080_000);
    let target = p(pickup.x_nm, -7_620_000);
    h.hover_at(at(&h, pickup));
    h.run();
    h.key_press(Key::D);
    h.run();
    let mut pushed = false;
    for i in 0..200 {
        let x = if i % 2 == 0 { target.x_nm } else { target.x_nm + 1_270_000 };
        h.hover_at(at(&h, p(x, target.y_nm)));
        h.step();
        let preview = &h.state().views.active.board.tracks;
        let rail_moved = preview.replacements().iter().any(|path| path.track == rail);
        if let Some(grabbed) = preview.displayed_drag_paths().iter().find(|path| path.track == segment) {
            assert!(rail_moved, "the grabbed segment crossed into clearance before the rail moved");
            assert_eq!(grabbed.points[0], p(joint.x_nm, target.y_nm));
            let far_x = grabbed.points.last().unwrap().x_nm;
            assert!([7_620_000, 8_890_000].contains(&far_x));
            pushed = true;
            break;
        }
        assert!(!rail_moved, "the rail moved before the grabbed track");
    }
    assert!(pushed, "the rail should move before the pointer stops");
    assert_eq!(h.state().session.revision(), revision);
    let release = p(target.x_nm, -6_350_000);
    click_route(&mut h, release);
    h.run_steps(240);
    assert_eq!(h.state().session.revision(), revision + 1);
    let dragged = expected.iter_mut().find(|track| track.id == segment).unwrap();
    dragged.start.y_nm = release.y_nm;
    dragged.end.y_nm = release.y_nm;
    expected.iter_mut().find(|track| track.id == follower).unwrap().end.y_nm = release.y_nm;
    assert_eq!(tracks(&h), expected, "only the grabbed span and attached leg should change");
    assert_eq!(vias(&h), original_vias);
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// A ribbon size change during final preparation keeps the drop latched at the release.
#[test]
fn drop_reprepares_after_ribbon_size_changes() {
    use crate::board_tracks::DragPolicy;
    use pcbcraft_engine::board::route::Mode;
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    for (policy, change_via) in [DragPolicy::Route(Mode::Shove), DragPolicy::Route(Mode::Highlight), DragPolicy::Free]
        .into_iter()
        .flat_map(|policy| [(policy, false), (policy, true)])
    {
        let mut h = routable();
        h.state_mut().views.active.board.tracks.drag_policy = policy;
        let start = p(2_540_000, -5_080_000);
        let end = p(7_620_000, start.y_nm);
        let track = add_track(&mut h, start, end);
        let original = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let revision = h.state().session.revision();
        let pickup = at(&h, p(5_080_000, start.y_nm));
        let preview = at(&h, p(5_080_000, -6_350_000));
        let released = at(&h, p(5_080_000, -7_620_000));
        let rect = h.get_by_label("PCB canvas").rect();
        let camera = &h.state().views.active.camera;
        let (dx, dy) = if policy == DragPolicy::Free {
            let from = camera.unsnapped(pickup, rect);
            let to = camera.unsnapped(released, rect);
            (to.x_nm - from.x_nm, to.y_nm - from.y_nm)
        } else {
            (0, -2_540_000)
        };
        h.hover_at(pickup);
        h.run();
        h.drag_at(pickup);
        h.hover_at(preview);
        h.run_steps(100);
        assert_eq!(h.state().views.active.board.tracks.preparation_status().as_deref(), Some("Route prepared"));

        h.event(egui::Event::PointerButton { pos: released, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        h.step();
        assert_eq!(h.state().session.revision(), revision);
        assert!(h.state().views.active.board.tracks.busy(), "release should still be preparing");
        let state = &mut h.state_mut().views.active.board.tracks;
        if change_via {
            state.select_via(800_000, 400_000);
        } else {
            state.select_width(500_000);
        }
        h.hover_at(preview);
        h.run_steps(200);
        assert_eq!(h.state().message, None);
        assert!(!h.state().views.active.board.tracks.busy(), "the latched {policy:?} drop should release canvas input");
        assert_eq!(h.state().session.revision(), revision + 1, "{policy:?}");
        let copper = tracks(&h);
        assert_eq!(copper.len(), 1);
        assert_eq!((copper[0].id, copper[0].start, copper[0].end), (track, p(start.x_nm + dx, start.y_nm + dy), p(end.x_nm + dx, end.y_nm + dy)));
        h.state_mut().run("edit.undo", &json!({}));
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), original);
    }
}

/// Held input follows Router Settings. A legal preview publishes once, while a
/// collision in Highlight mode or a fixed blocker in Shove mode is shown and refused.
#[test]
fn router_settings_govern_held_track_drags() {
    use pcbcraft_engine::board::route::Mode;
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    for (policy, mode, locked) in [
        ("Highlight collisions", Mode::Highlight, false),
        ("Walkaround", Mode::Walkaround, false),
        ("Shove", Mode::Shove, false),
        ("Shove", Mode::Shove, true),
    ] {
        let mut h = routable();
        let joint = p(2_540_000, -5_080_000);
        let far = p(7_620_000, -5_080_000);
        let fixed = p(2_540_000, -2_540_000);
        let segment = add_track(&mut h, joint, far);
        let follower = add_track(&mut h, fixed, joint);
        // A shove needs space past the dragged ends to return to the rail's fixed ends.
        let (left, right) = if mode == Mode::Shove { (0, 10_160_000) } else { (4_200_000, 6_300_000) };
        let obstacle = add_track(&mut h, p(left, -7_720_000), p(right, -7_720_000));
        if locked {
            let revision = h.state().session.revision();
            let board = h.state().session.project().unwrap().board_target().unwrap().board;
            h.state_mut()
                .session
                .apply(pcbcraft_engine::SET_COPPER_LOCKED, &json!({"board":board,"tracks":[obstacle],"locked":true,"expected_revision":revision}))
                .unwrap();
            h.run();
        }
        let blocked = mode == Mode::Highlight || locked;
        let originals = tracks(&h);
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let revision = h.state().session.revision();

        click(&mut h, "Route menu");
        click(&mut h, "Router Settings");
        assert!(h.state().views.active.board.router_settings_open);
        assert!(matches!(h.state().dialog, Dialog::None));
        if mode != Mode::Walkaround {
            h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Routing new tracks").click();
            h.run();
            click(&mut h, policy);
        }
        if mode != Mode::Highlight {
            h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Dragging existing tracks").click();
            h.run();
            click(&mut h, policy);
        }
        click(&mut h, "Router Settings position");
        click(&mut h, "Dock left");
        assert_eq!(h.state().views.active.board.tracks.policy().0, mode);
        assert_eq!(h.state().session.revision(), revision);

        let pickup = at(&h, p(5_080_000, -5_080_000));
        let target = at(&h, p(5_080_000, -7_620_000));
        assert!(h.state().views.active.canvas_cards.iter().all(|card| !card.contains(pickup) && !card.contains(target)));
        h.hover_at(pickup);
        h.run();
        h.drag_at(pickup);
        h.run();
        h.hover_at(target);
        h.run_steps(240);
        assert!(h.state().views.active.board.router_settings_open);
        let paths = h.state().views.active.board.tracks.replacements().to_vec();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        if blocked {
            let status = h.state().views.active.board.tracks.preparation_status().unwrap();
            assert!(status.contains("clearance"), "{status}");
            assert!(paths.is_empty());
            assert!(collision_track_ends_at(&h, at(&h, p(right, -7_720_000))));
            assert!(!collision_track_ends_at(&h, at(&h, p(far.x_nm, -7_620_000))));
        } else if mode == Mode::Highlight {
            assert!(collision_track_ends_at(&h, at(&h, p(right, -7_720_000))));
        } else {
            let replaced = if mode == Mode::Walkaround { segment } else { obstacle };
            assert!(paths.iter().any(|path| path.track == replaced), "{policy}: {:?}", h.state().views.active.board.tracks.preparation_status());
        }
        let landing = if locked && mode == Mode::Shove {
            let paths = h.state().views.active.board.tracks.displayed_drag_paths();
            let shown = paths.iter().find(|r| r.track == segment).unwrap().points[0];
            assert!(shown.y_nm < joint.y_nm && shown.y_nm > -7_620_000, "the held preview should stop before the locked rail");
            Some(shown)
        } else {
            None
        };
        h.drop_at(target);
        h.run_steps(240);
        if blocked {
            assert_eq!(h.state().session.revision(), revision + 1, "the blocked drop should advance to a verified position");
            let placed = tracks(&h);
            let primary = placed.iter().find(|t| t.id == segment).unwrap();
            let rail = placed.iter().find(|t| t.id == obstacle).unwrap();
            if let Some(landing) = landing {
                assert_eq!(primary.start, landing, "release must place the clear position already shown");
            }
            assert!(primary.start.y_nm < joint.y_nm && primary.start.y_nm > -7_620_000);
            assert!((primary.start.y_nm - rail.start.y_nm).abs() * 2 > primary.width_nm + rail.width_nm);
            assert_eq!(rail, originals.iter().find(|t| t.id == obstacle).unwrap());
        } else {
            assert_eq!(h.state().message, None, "{policy}");
            assert_eq!(h.state().session.revision(), revision + 1, "{policy}");
            let laid = tracks(&h);
            assert!(laid.iter().any(|t| t.id == follower && t.start == fixed && t.end == p(joint.x_nm, -7_620_000)));
            if mode == Mode::Walkaround {
                assert_eq!(laid.iter().find(|t| t.id == obstacle), originals.iter().find(|t| t.id == obstacle));
                let path = paths.iter().find(|path| path.track == segment).unwrap();
                assert_eq!((path.points[0], *path.points.last().unwrap()), (p(joint.x_nm, -7_620_000), p(far.x_nm, -7_620_000)));
                assert!(path.points.windows(2).all(|pair| laid.iter().any(|t| t.start == pair[0] && t.end == pair[1])));
            } else if mode == Mode::Shove {
                assert_published_replacements(&originals, &laid, &paths);
            }
            h.state_mut().run("edit.undo", &json!({}));
            h.run();
            assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        }
    }
}

/// Router Settings uses the common panel controls and remembers both dock and float placement.
#[test]
fn router_settings_can_dock_float_and_close() {
    use crate::workspace_panels::{ROUTER, SavedPanels};
    use pcbcraft_chrome::workspace::panels::Position;
    let mut h = routable();
    let revision = h.state().session.revision();
    click(&mut h, "Route menu");
    click(&mut h, "Router Settings");
    assert_eq!(h.state().views.active.panels[ROUTER].position(), Position::Floating);
    for (label, position) in [("Dock left", Position::Left), ("Dock right", Position::Right), ("Float", Position::Floating)] {
        click(&mut h, "Router Settings position");
        click(&mut h, label);
        let panels = &h.state().views.active.panels;
        assert_eq!(panels[ROUTER].position(), position);
        let encoded = serde_json::to_string(&SavedPanels::capture(panels)).unwrap();
        let restored: SavedPanels = serde_json::from_str(&encoded).unwrap();
        assert_eq!(restored.restore()[ROUTER].saved_state(), panels[ROUTER].saved_state());
    }
    click(&mut h, "Close Router Settings");
    assert!(!h.state().views.active.board.router_settings_open);
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().session.revision(), revision);
}

/// A prepared held drag cannot publish after Escape or after another command changes the board.
#[test]
fn canceled_and_stale_held_track_drags_preserve_copper() {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    for stale in [false, true] {
        let mut h = routable();
        let start = p(2_540_000, -5_080_000);
        let end = p(7_620_000, -5_080_000);
        let id = add_track(&mut h, start, end);
        let revision = h.state().session.revision();
        let pickup = at(&h, p(5_080_000, -5_080_000));
        let target = at(&h, p(5_080_000, -7_620_000));
        h.hover_at(pickup);
        h.run();
        h.drag_at(pickup);
        h.run();
        h.hover_at(target);
        h.run_steps(100);
        assert_eq!(h.state().views.active.board.tracks.preparation_status().as_deref(), Some("Route prepared"));
        if stale {
            let board = h.state().session.project().unwrap().board_target().unwrap().board;
            h.state_mut()
                .session
                .apply(pcbcraft_engine::SET_COPPER_LOCKED, &json!({"board":board,"tracks":[id],"locked":true,"expected_revision":revision}))
                .unwrap();
        } else {
            h.key_press(Key::Escape);
        }
        h.run();
        h.drop_at(target);
        h.run_steps(100);
        let copper = tracks(&h);
        assert_eq!((copper[0].start, copper[0].end, copper[0].locked), (start, end, stale));
        assert_eq!(h.state().session.revision(), revision + u64::from(stale));
    }
}

/// A later pointer move in the same frame cannot choose which prepared drag is released.
#[test]
fn held_track_drag_validates_the_release_position() {
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    for validated in [false, true] {
        let mut h = routable();
        h.state_mut().views.active.board.tracks.drag_policy = crate::board_tracks::DragPolicy::Route(pcbcraft_engine::board::route::Mode::Walkaround);
        let start = p(2_540_000, -5_080_000);
        let end = p(7_620_000, -5_080_000);
        add_track(&mut h, start, end);
        let revision = h.state().session.revision();
        let pickup = at(&h, p(5_080_000, -5_080_000));
        let preview = at(&h, p(5_080_000, -7_620_000));
        let other = at(&h, p(5_080_000, -6_350_000));
        h.hover_at(pickup);
        h.run();
        h.drag_at(pickup);
        h.run();
        h.hover_at(preview);
        h.run_steps(100);
        assert_eq!(h.state().views.active.board.tracks.preparation_status().as_deref(), Some("Route prepared"));
        let (release, later) = if validated { (preview, other) } else { (other, preview) };
        h.event(egui::Event::PointerButton { pos: release, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        h.event(egui::Event::PointerMoved(later));
        h.run_steps(100);
        let y = if validated { -7_620_000 } else { -6_350_000 };
        let copper = tracks(&h);
        assert_eq!(
            (copper[0].start, copper[0].end),
            (p(start.x_nm, y), p(end.x_nm, y)),
            "{:?}, {:?}",
            h.state().message,
            h.state().views.active.board.tracks.preparation_status()
        );
        assert_eq!(h.state().session.revision(), revision + 1);
    }
}

/// A Stop completion from the post-canvas poll cannot release replay input until the canvas adopts it.
#[cfg(feature = "performance-harness")]
#[test]
fn held_stop_replay_waits_for_the_displayed_landing() {
    let mut h = routable();
    let start = Point { x_nm: 2_540_000, y_nm: -5_080_000 };
    let end = Point { x_nm: 7_620_000, ..start };
    add_track(&mut h, start, end);
    h.state_mut().views.active.board.tracks.drag_policy = crate::board_tracks::DragPolicy::Stop;
    let pickup = at(&h, Point { x_nm: 5_080_000, ..start });
    let target = at(&h, Point { x_nm: 5_080_000, y_nm: -6_350_000 });
    h.hover_at(pickup);
    h.run();
    h.drag_at(pickup);
    h.hover_at(target);
    h.step();

    let ctx = h.ctx.clone();
    for _ in 0..120 {
        if h.state().views.active.board.tracks.preparation_status().as_deref() == Some("Route prepared") {
            break;
        }
        h.state_mut().poll_copper_preparations(&ctx);
    }
    let state = &h.state().views.active.board.tracks;
    assert_eq!(state.preparation_status().as_deref(), Some("Route prepared"));
    assert!(state.displayed_drag_paths().is_empty());
    assert!(!state.held_drag_previewed());

    h.step();
    let state = &h.state().views.active.board.tracks;
    assert!(!state.displayed_drag_paths().is_empty());
    assert!(state.held_drag_previewed());
}

/// Ctrl release measures from the actual off-grid pickup, even when Ctrl is lifted in the same frame.
#[test]
fn highlight_drag_uses_the_release_events_ctrl_modifier() {
    let mut h = routable();
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let pickup = p(5_080_000, -4_980_000);
    let start = p(2_540_000, pickup.y_nm);
    let end = p(7_620_000, pickup.y_nm);
    add_track(&mut h, start, end);
    let revision = h.state().session.revision();
    let press = at(&h, pickup);
    let release = at(&h, p(pickup.x_nm, -7_520_000));
    let rect = h.get_by_label("PCB canvas").rect();
    let camera = &h.state().views.active.camera;
    let snapped = camera.snap(release, rect);
    let raw = camera.unsnapped(release, rect);
    let snapped_pickup = camera.snap(press, rect);
    let raw_pickup = camera.unsnapped(press, rect);
    assert_ne!(raw.y_nm, snapped.y_nm);
    assert_ne!(raw_pickup.y_nm, snapped_pickup.y_nm);
    assert!(camera.screen(snapped, rect).distance(release) <= 8.);
    assert!(camera.screen(snapped_pickup, rect).distance(press) <= 8.);

    h.hover_at(press);
    h.run();
    h.drag_at(press);
    h.hover_at(release);
    h.run_steps(100);
    let state = &h.state().views.active.board.tracks;
    assert_eq!(state.preparation_status().as_deref(), Some("Route prepared"));
    assert_eq!(state.displayed_drag_paths()[0].points[0].y_nm, start.y_nm + snapped.y_nm - snapped_pickup.y_nm);
    h.input_mut().events.extend([
        egui::Event::ModifiersChanged(Modifiers::CTRL),
        egui::Event::PointerButton { pos: release, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::CTRL },
        egui::Event::ModifiersChanged(Modifiers::NONE),
    ]);
    h.run_steps(200);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    let copper = tracks(&h);
    let dx = raw.x_nm - raw_pickup.x_nm;
    let dy = raw.y_nm - raw_pickup.y_nm;
    assert_eq!((copper[0].start, copper[0].end), (p(start.x_nm + dx, start.y_nm + dy), p(end.x_nm + dx, end.y_nm + dy)));
}

/// Mouse and D drags can both move a connected segment once Remove pours leaves its
/// authored zone intact. Each completes one edit and keeps the attached leg connected.
#[test]
fn connected_track_drags_work_after_removing_pours() {
    let mut h = routable();
    h.state_mut().views.active.board.tracks.drag_policy = crate::board_tracks::DragPolicy::Route(pcbcraft_engine::board::route::Mode::Walkaround);
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let joint = p(2_540_000, -5_080_000);
    let fixed = p(2_540_000, -2_540_000);
    let segment = add_track(&mut h, joint, p(7_620_000, -5_080_000));
    let attached = add_track(&mut h, fixed, joint);
    let anchor = h.state().session.snapshot().unwrap().inspect_net_registry().unwrap()["nets"][0]["anchor"].clone();
    let layer = layer_named(&h, "Top");
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::board::zones::ADD_ZONE,
        &json!({
            "layer":layer,"target":{"kind":"derived","anchor":anchor},"expected_revision":revision,
            "points":[p(0, 10_160_000),p(10_160_000, 10_160_000),p(10_160_000, 20_320_000)],
        }),
    );
    h.run();
    let snapshot = h.state().session.snapshot().unwrap();
    let zone = snapshot.boards().next().unwrap().zones()[0].clone();
    let before = encode_documents(snapshot).unwrap();
    let pickup = at(&h, p(5_080_000, -5_080_000));
    let target = p(5_080_000, -7_620_000);
    h.hover_at(pickup);
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::B);
    h.run();
    assert!(!h.state().session.snapshot().unwrap().boards().next().unwrap().zone_fill_enabled());
    for held in [true, false] {
        let revision = h.state().session.revision();
        h.hover_at(pickup);
        h.run();
        if held {
            h.drag_at(pickup);
        } else {
            h.key_press(Key::D);
        }
        h.run();
        let end = at(&h, target);
        h.hover_at(end);
        h.run_steps(200);
        assert_eq!(h.state().views.active.board.tracks.preparation_status().as_deref(), Some("Route prepared"));
        if held {
            h.drop_at(end);
        } else {
            click_route(&mut h, target);
        }
        h.run_steps(200);
        assert_eq!(h.state().message, None);
        assert_eq!(h.state().session.revision(), revision + 1);
        let snapshot = h.state().session.snapshot().unwrap();
        let board = snapshot.boards().next().unwrap();
        let moved = board.tracks().iter().find(|t| t.id == segment).unwrap();
        let follower = board.tracks().iter().find(|t| t.id == attached).unwrap();
        assert_eq!(moved.start, p(joint.x_nm, target.y_nm));
        assert_eq!((follower.start, follower.end), (fixed, moved.start));
        assert_eq!(board.zones(), std::slice::from_ref(&zone));
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Outline the routable board, add a connected segment and its attached leg inside a zone of
/// the first net, and pour it. Returns the dragged segment and the attached leg.
fn poured_drag_board(h: &mut Harness<'_, PcbApp>) -> (Uuid, Uuid) {
    use pcbcraft_engine::{ADD_DRAWING, REFILL_ZONES, board::setup::LayerPurpose};
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let joint = p(2_540_000, -5_080_000);
    let segment = add_track(h, joint, p(7_620_000, -5_080_000));
    let attached = add_track(h, p(2_540_000, -2_540_000), joint);
    let layer = layer_named(h, "Top");
    let session = &mut h.state_mut().session;
    let target = session.project().unwrap().board_target().unwrap();
    let outline =
        session.project().unwrap().board_view(target).unwrap().layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let corners = [p(-5_000_000, -15_000_000), p(20_000_000, -15_000_000), p(20_000_000, 10_000_000), p(-5_000_000, 10_000_000)];
    session
        .apply(ADD_DRAWING, &json!({"board":target.board,"layer":outline,"points":corners,"closed":true,"expected_revision":session.revision()}))
        .unwrap();
    let anchor = session.snapshot().unwrap().inspect_net_registry().unwrap()["nets"][0]["anchor"].clone();
    session
        .apply(
            pcbcraft_engine::board::zones::ADD_ZONE,
            &json!({"layer":layer,"target":{"kind":"derived","anchor":anchor},"expected_revision":session.revision(),
                "points":[p(-2_000_000,-12_000_000),p(12_000_000,-12_000_000),p(12_000_000,-3_500_000),p(-2_000_000,-3_500_000)]}),
        )
        .unwrap();
    assert_eq!(session.execute(REFILL_ZONES, &json!({"board":target.board})).unwrap()["zone_fill"]["result"]["state"], "ready");
    h.run();
    (segment, attached)
}

/// Walkaround D-drag runs with pours enabled and poured: it places one edit through the pour of
/// another net, keeps the attached leg, and the design check refills around the moved copper.
#[test]
fn walkaround_drag_moves_a_segment_through_a_poured_zone() {
    let mut h = routable();
    h.state_mut().views.active.board.tracks.drag_policy = crate::board_tracks::DragPolicy::Route(pcbcraft_engine::board::route::Mode::Walkaround);
    let (segment, attached) = poured_drag_board(&mut h);
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let snapshot = h.state().session.snapshot().unwrap();
    let zones = snapshot.boards().next().unwrap().zones().to_vec();
    let before = encode_documents(snapshot).unwrap();
    let revision = h.state().session.revision();
    let target = p(5_080_000, -7_620_000);
    h.hover_at(at(&h, p(5_080_000, -5_080_000)));
    h.run();
    h.key_press(Key::D);
    h.run();
    h.hover_at(at(&h, target));
    h.run_steps(200);
    assert_eq!(h.state().views.active.board.tracks.preparation_status().as_deref(), Some("Route prepared"));
    click_route(&mut h, target);
    h.run_steps(200);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    let snapshot = h.state().session.snapshot().unwrap();
    let board = snapshot.boards().next().unwrap();
    let moved = board.tracks().iter().find(|t| t.id == segment).unwrap();
    let follower = board.tracks().iter().find(|t| t.id == attached).unwrap();
    assert_eq!(moved.start, p(2_540_000, target.y_nm));
    assert_eq!(follower.end, moved.start);
    assert_eq!(board.zones(), zones.as_slice());
    assert!(board.zone_fill_enabled());
    let report = board.check_design(board.effective_rules().values);
    use pcbcraft_engine::board::drc::Kind;
    assert!(!report.counts.contains_key(&Kind::ZoneFillUnavailable), "{:?}", report.violations);
    for id in [segment, attached] {
        assert!(
            report.violations.iter().all(|v| !matches!(v.kind, Kind::Clearance | Kind::Short) || !v.items.contains(&id.to_string())),
            "{:?}",
            report.violations
        );
    }
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// A repour while a drag preview is shown supersedes the preview's captured copper. It edits
/// nothing, and cancelling the drag leaves copper, revision and history unchanged.
#[test]
fn repouring_during_a_drag_preview_changes_nothing() {
    let mut h = routable();
    h.state_mut().views.active.board.tracks.drag_policy = crate::board_tracks::DragPolicy::Route(pcbcraft_engine::board::route::Mode::Walkaround);
    poured_drag_board(&mut h);
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    h.hover_at(at(&h, p(5_080_000, -5_080_000)));
    h.run();
    h.key_press(Key::D);
    h.run();
    h.hover_at(at(&h, p(5_080_000, -7_620_000)));
    h.run_steps(200);
    assert_eq!(h.state().views.active.board.tracks.preparation_status().as_deref(), Some("Route prepared"));
    let state = h.state_mut().session.execute(pcbcraft_engine::REFILL_ZONES, &json!({})).unwrap();
    assert_eq!(state["zone_fill"]["result"]["state"], "ready");
    h.run_steps(200);
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    h.key_press(Key::Escape);
    h.run_steps(20);
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// A placement press can move far enough to be classified as a drag and the mouse can
/// move again in its release frame. Free must publish the actual release position once.
#[test]
fn free_keyboard_drag_places_at_release_after_pointer_drift() {
    let mut h = routable();
    h.state_mut().views.active.board.tracks.drag_policy = crate::board_tracks::DragPolicy::Free;
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let start = p(2_540_000, -5_080_000);
    let id = add_track(&mut h, start, p(7_620_000, start.y_nm));
    let revision = h.state().session.revision();
    let pickup = at(&h, p(5_080_000, start.y_nm));
    let pressed = at(&h, p(5_080_000, -6_350_000));
    let released = at(&h, p(5_080_000, -7_620_000));
    h.hover_at(pickup);
    h.run();
    h.key_press(Key::D);
    h.run();
    h.drag_at(pressed);
    h.hover_at(released);
    h.run();
    h.event(egui::Event::PointerButton { pos: released, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.event(egui::Event::PointerMoved(pressed));
    h.run_steps(180);
    assert!(!h.state().views.active.board.tracks.busy(), "placement retained the pointer");
    assert_eq!(h.state().session.revision(), revision + 1);
    let moved = tracks(&h).into_iter().find(|track| track.id == id).unwrap();
    assert!((moved.start.y_nm + 7_620_000).abs() < 100, "released at {released:?}, placed {:?}", moved.start);
}

/// The default warns about a nearby track and commits the exact held release,
/// even when it differs from the last preview. D uses the same policy.
#[test]
fn direct_track_drag_accepts_clearance_by_default() {
    let mut h = routable();
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let start = p(2_540_000, -5_080_000);
    let end = p(7_620_000, -5_080_000);
    let segment = add_track(&mut h, start, end);
    let fixed = p(2_540_000, -2_540_000);
    let follower = add_track(&mut h, fixed, start);
    let blocker_end = p(6_300_000, -7_920_000);
    add_track(&mut h, p(4_200_000, -7_920_000), blocker_end);
    let original = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    assert_eq!(
        h.state().views.active.board.tracks.drag_policy,
        crate::board_tracks::DragPolicy::Route(pcbcraft_engine::board::route::Mode::Highlight)
    );
    assert_eq!(h.state().views.active.board.tracks.policy().0, pcbcraft_engine::board::route::Mode::Walkaround);
    let pickup = p(5_080_000, -5_080_000);
    let preview = p(pickup.x_nm, -7_620_000);
    for held in [true, false] {
        let revision = h.state().session.revision();
        let press = at(&h, pickup);
        h.hover_at(press);
        h.run();
        if held {
            h.drag_at(press);
        } else {
            h.key_press(Key::D);
        }
        h.run();
        h.hover_at(at(&h, preview));
        h.run_steps(240);
        assert_eq!(h.state().views.active.board.tracks.preparation_status().as_deref(), Some("Copper collisions in preview"));
        assert!(collision_track_ends_at(&h, at(&h, blocker_end)));
        assert_eq!(h.state().session.revision(), revision);
        let dx = if held { 1_270_000 } else { 0 };
        let final_target = p(preview.x_nm + dx, preview.y_nm);
        if held {
            let pos = at(&h, final_target);
            h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        } else {
            click_route(&mut h, final_target);
        }
        h.run_steps(240);
        assert_eq!(h.state().message, None);
        assert_eq!(h.state().session.revision(), revision + 1);
        let moved = tracks(&h);
        let segment = moved.iter().find(|track| track.id == segment).unwrap();
        let follower = moved.iter().find(|track| track.id == follower).unwrap();
        assert_eq!((segment.start, segment.end), (p(start.x_nm, preview.y_nm), p(end.x_nm + dx, preview.y_nm)));
        assert_eq!((follower.start, follower.end), (fixed, segment.start));
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), original);
    }
}

/// The via stays fixed while a return joins it to the translated pickup span.
#[test]
fn track_drag_keeps_its_via_endpoint_anchored() {
    let mut h = routable();
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let fixed = p(2_540_000, -5_080_000);
    let end = p(7_620_000, -5_080_000);
    let segment = add_track(&mut h, fixed, end);
    let rev = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::ADD_VIA, &json!({"at":fixed,"via_diameter_nm":600000,"via_drill_nm":300000,"expected_revision":rev}));
    h.run();
    assert_eq!(vias(&h)[0].at, fixed);
    let revision = h.state().session.revision();
    let press = at(&h, p(5_080_000, -5_080_000));
    h.hover_at(press);
    h.run();
    h.key_press(Key::D);
    h.run();
    click_route(&mut h, p(5_080_000, -6_350_000));
    h.run_steps(240);
    assert_eq!(h.state().session.revision(), revision + 1, "{:?}", h.state().message);
    let laid = tracks(&h);
    let leg = laid.iter().find(|t| t.id == segment).unwrap();
    assert_eq!((leg.start, leg.end), (p(fixed.x_nm + 1_270_000, -6_350_000), p(end.x_nm, -6_350_000)));
    assert!(laid.iter().any(|t| t.start == fixed && t.end == leg.start));
    assert_eq!(vias(&h)[0].at, fixed);
}

/// Dragging the middle of a pad-to-via trace reroutes it without moving the
/// original contacts. Both input methods publish the complete displayed path.
#[test]
fn anchored_pad_to_via_drag_publishes_displayed_bends() {
    use crate::board_tracks::DragPolicy;
    use pcbcraft_engine::board::route::Mode;
    for (held, policy) in
        [(true, DragPolicy::Free), (false, DragPolicy::Route(Mode::Highlight)), (true, DragPolicy::Stop), (false, DragPolicy::Route(Mode::Shove))]
    {
        let mut h = routable();
        let pad = airwires(&h)[0].from.position;
        let via = Point { x_nm: pad.x_nm, y_nm: pad.y_nm - 5_080_000 };
        let track = add_track(&mut h, pad, via);
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::ADD_VIA, &json!({"at":via,"expected_revision":revision}));
        h.run();
        assert_eq!(vias(&h)[0].at, via);
        h.state_mut().views.active.board.tracks.drag_policy = policy;
        let original = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let revision = h.state().session.revision();
        let mid = Point { x_nm: pad.x_nm, y_nm: pad.y_nm - 2_540_000 };
        let target = Point { x_nm: mid.x_nm + 1_270_000, ..mid };
        let pickup = at(&h, mid);
        if policy == DragPolicy::Free {
            h.hover_at(pickup);
            h.run();
            h.key_press(Key::D);
            h.run();
            click_route(&mut h, Point { y_nm: mid.y_nm - 300_000, ..mid });
            assert!(!h.state().views.active.board.tracks.busy());
            assert_eq!(h.state().session.revision(), revision, "motion along the original centerline leaves no edit");
        }
        h.hover_at(pickup);
        h.run();
        if held {
            h.drag_at(pickup);
        } else {
            h.key_press(Key::D);
        }
        h.run();
        h.hover_at(at(&h, target));
        h.run_steps(300);
        let state = &h.state().views.active.board.tracks;
        let path = &state
            .displayed_drag_paths()
            .iter()
            .find(|r| r.track == track)
            .unwrap_or_else(|| panic!("missing {policy:?} preview: {:?}", h.state().message))
            .points;
        assert!(path.len() >= 3);
        assert_eq!((path.first(), path.last()), (Some(&pad), Some(&via)));
        if policy == DragPolicy::Stop {
            let selection = pcbcraft_chrome::canvas_scheme::active().selection;
            for leg in path.windows(2) {
                let ends = [at(&h, leg[0]), at(&h, leg[1])];
                assert!(
                    h.output().shapes.iter().any(|s| matches!(&s.shape,
                        egui::Shape::LineSegment { points, stroke } if stroke.color == selection && points == &ends
                    )),
                    "missing editing guide for {leg:?}"
                );
            }
        }
        let legs = path.clone();
        assert_eq!(h.state().session.revision(), revision);
        if held {
            h.drop_at(at(&h, target));
        } else {
            click_route(&mut h, target);
        }
        h.run_steps(300);
        assert_eq!(h.state().session.revision(), revision + 1, "{policy:?}: {:?}", h.state().message);
        assert!(!h.state().views.active.board.tracks.busy());
        let placed = tracks(&h);
        assert_eq!(placed.len(), legs.len() - 1);
        assert!(placed.iter().any(|t| t.id == track));
        for leg in legs.windows(2) {
            assert!(placed.iter().any(|t| [t.start, t.end] == leg));
        }
        assert_eq!(vias(&h)[0].at, via);
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), original);
    }
}

/// A fine diagonal slide preserves the horizontal and vertical legs at its ends,
/// including movements smaller than the display grid. Free drag can deliberately
/// land on other copper with its exact preview and leaves both source IDs intact.
#[test]
fn clearance_slide_and_free_drag_follow_subgrid_pointer_motion() {
    use crate::board_tracks::DragPolicy;
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    for policy in [DragPolicy::Stop, DragPolicy::Free] {
        let mut h = routable();
        let left = p(2_540_000, -5_080_000);
        let right = p(5_080_000, -7_620_000);
        let segment = add_track(&mut h, left, right);
        let vertical = add_track(&mut h, p(left.x_nm, -2_540_000), left);
        let horizontal = add_track(&mut h, right, p(7_620_000, right.y_nm));
        let rail = add_track(&mut h, p(left.x_nm + 1_100_000, left.y_nm - 500_000), p(right.x_nm + 100_000, right.y_nm + 500_000));
        let revision = h.state().session.revision();
        let original = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        h.state_mut().views.active.board.tracks.drag_policy = policy;
        let pickup = p(3_810_000, -6_350_000);
        h.hover_at(at(&h, pickup));
        h.run();
        h.key_press(Key::D);
        h.run();
        let dx = if policy == DragPolicy::Stop { -66_000 } else { 597_000 };
        let target = p(pickup.x_nm + dx, pickup.y_nm);
        h.hover_at(at(&h, target));
        h.run_steps(240);
        let state = &h.state().views.active.board.tracks;
        let ends = state.displayed_drag_paths().to_vec();
        let primary = ends.iter().find(|e| e.track == segment).unwrap_or_else(|| {
            panic!(
                "missing {policy:?} preview, selected={:?}, status={:?}, message={:?}, ends={ends:?}",
                state.selected,
                state.preparation_status(),
                h.state().message
            )
        });
        assert_eq!((primary.points[0].x_nm, primary.points[1].y_nm), (left.x_nm, right.y_nm));
        assert!((primary.points[1].x_nm - right.x_nm - dx).abs() < 100);
        if policy == DragPolicy::Free {
            assert!(state.routing_collisions().is_some_and(|hit| hit.contains(&rail.to_string())));
        }
        click_route_with_modifiers(&mut h, target, Modifiers::NONE);
        h.run_steps(240);
        assert_eq!(h.state().session.revision(), revision + 1, "{:?}", h.state().message);
        let copper = tracks(&h);
        for path in ends {
            let t = copper.iter().find(|t| t.id == path.track).unwrap();
            assert_eq!([t.start, t.end], path.points.as_slice());
        }
        for id in [vertical, horizontal, rail] {
            assert!(copper.iter().any(|t| t.id == id));
        }
        h.state_mut().run("edit.undo", &json!({}));
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), original);
    }
}

/// A held grab and D both move the selected run, stretch its unselected tail,
/// and apply the chosen collision policy to copper under the second segment.
#[test]
fn connected_multisegment_track_drag_uses_the_selected_policy() {
    use pcbcraft_engine::board::route::Mode;
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    for (held, mode, stop) in [
        (true, Mode::Highlight, false),
        (false, Mode::Highlight, false),
        (true, Mode::Shove, false),
        (false, Mode::Shove, false),
        (true, Mode::Highlight, true),
        (false, Mode::Highlight, true),
    ] {
        let mut h = routable();
        let from = -5_080_000;
        let to = if stop { -6_350_000 } else { -7_620_000 };
        let xs = [2_540_000, 5_080_000, 7_620_000];
        let a = add_track(&mut h, p(xs[0], from), p(xs[1], from));
        let b = add_track(&mut h, p(xs[1], from), p(xs[2], from));
        let fixed = p(xs[0], -2_540_000);
        let tail = add_track(&mut h, fixed, p(xs[0], from));
        let rail = add_track(&mut h, p(0, to - 100_000), p(10_160_000, to - 100_000));
        let original = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let revision = h.state().session.revision();
        let state = &mut h.state_mut().views.active.board.tracks;
        state.selected = std::collections::BTreeSet::from([a, b]);
        state.drag_policy = if stop { crate::board_tracks::DragPolicy::Stop } else { crate::board_tracks::DragPolicy::Route(mode) };
        let press = at(&h, p(3_810_000, from));
        let pointer_y = if stop { to - 1_270_000 } else { to };
        let drop = at(&h, p(3_810_000, pointer_y));
        h.hover_at(press);
        h.run();
        if held {
            h.drag_at(press);
        } else {
            h.key_press(Key::D);
        }
        h.run();
        h.hover_at(drop);
        h.run_steps(if stop { 800 } else { 240 });
        let shown_y = |h: &Harness<'_, PcbApp>| {
            h.state().views.active.board.tracks.displayed_drag_paths().iter().find(|r| r.track == a).map(|r| r.points[0].y_nm)
        };
        let landing = shown_y(&h).unwrap_or_else(|| {
            panic!(
                "missing preview for held={held} mode={mode:?} stop={stop}, target={drop:?}, gesture={:?}, message={:?}",
                h.state().views.active.board.tracks,
                h.state().message
            )
        });
        if stop {
            assert!((to + 340_000..from).contains(&landing), "stop before crossing the rail: {landing}");
            h.hover_at(press);
            h.run_steps(400);
            assert_eq!(shown_y(&h).unwrap_or(from), from);
            assert!(h.state().views.active.board.tracks.routing_collisions().is_none());
            h.hover_at(drop);
            h.run_steps(600);
        }
        if mode == Mode::Highlight {
            assert!(h.state().views.active.board.tracks.routing_collisions().is_some_and(|set| set.contains(&rail.to_string())));
        } else {
            assert!(
                h.state().views.active.board.tracks.replacements().iter().any(|r| r.track == rail),
                "{:?}",
                h.state().views.active.board.tracks.preparation_status()
            );
        }
        if held {
            h.drop_at(drop);
        } else {
            click_route_with_modifiers(&mut h, p(3_810_000, pointer_y), Modifiers::NONE);
        }
        let mut pullback = Vec::new();
        if mode == Mode::Highlight && !stop {
            h.ctx.all_styles_mut(|style| style.animation_time = 0.12);
            for _ in 0..240 {
                h.input_mut().time = Some(h.ctx.input(|i| i.time) + 1. / 60.);
                h.step();
                if h.state().session.revision() != revision {
                    break;
                }
                if let Some(y) = shown_y(&h) {
                    pullback.push(y);
                }
            }
        }
        h.run_steps(240);
        assert_eq!(h.state().session.revision(), revision + 1, "{:?}", h.state().message);
        let moved = tracks(&h);
        let actual_y = moved.iter().find(|t| t.id == a).unwrap().start.y_nm;
        if stop {
            assert!((actual_y - landing).abs() < 1000, "place where the preview stopped");
        } else if mode == Mode::Highlight {
            assert!(pullback.windows(2).all(|w| w[0] <= w[1]), "release should settle without reversing direction: {pullback:?}");
            assert!(pullback.iter().any(|&y| y > to && y < actual_y), "missing visible pullback: {pullback:?}");
        }
        if mode == Mode::Highlight {
            let obstacle = moved.iter().find(|t| t.id == rail).unwrap();
            let selected = moved.iter().find(|t| t.id == a).unwrap();
            assert!(actual_y < from && actual_y > to);
            assert!((actual_y - obstacle.start.y_nm).abs() * 2 > selected.width_nm + obstacle.width_nm);
        } else {
            assert_eq!(actual_y, to);
        }
        let to = actual_y;
        for (id, ends) in [(a, (p(xs[0], to), p(xs[1], to))), (b, (p(xs[1], to), p(xs[2], to))), (tail, (fixed, p(xs[0], to)))] {
            let track = moved.iter().find(|t| t.id == id).unwrap();
            assert_eq!((track.start, track.end), ends);
        }
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), original);
    }
}

/// A first click outside copper but inside a corner's clearance cannot become an inescapable
/// draft. Keep X armed so the next clear click starts an ordinary route without Escape/relaunch.
#[test]
fn rejected_clearance_pickup_keeps_the_route_tool_usable() {
    for shove in [false, true] {
        let mut h = routable();
        let layer = layer_named(&h, "Top");
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::ADD_TRACKS,&json!({"layer":layer,"width_nm":500_000,
            "points":[Point{x_nm:4_000_000,y_nm:-7_620_000},Point{x_nm:4_000_000,y_nm:-2_540_000},Point{x_nm:10_160_000,y_nm:-2_540_000}],"expected_revision":revision}));
        h.run();
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let revision = h.state().session.revision();
        h.key_press(Key::X);
        h.run();
        let bad = Point { x_nm: 3_500_000, y_nm: -2_540_000 };
        if shove {
            right_click_route(&mut h, bad);
            click(&mut h, "Shove tracks");
        }
        h.event(egui::Event::ModifiersChanged(Modifiers::CTRL));
        click_route(&mut h, bad);
        h.run_steps(100);
        assert!(!h.state().views.active.board.tracks.routing(), "invalid start stayed active, shove={shove}");
        assert!(h.state().views.active.board.tracks.tool);
        assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
        h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
        click_route(&mut h, Point { x_nm: 1_270_000, y_nm: -5_080_000 });
        click_route(&mut h, Point { x_nm: 2_540_000, y_nm: -5_080_000 });
        h.key_press(Key::Enter);
        h.run_steps(100);
        assert_eq!(h.state().session.revision(), revision + 1, "a clear route could not be placed, shove={shove}; {:?}", h.state().message);
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
    }
}

/// Shared-net parallel rails must retain spacing in the actual displayed displacement, even
/// though they are already electrically joined by a branch and ordinary DRC exempts that net.
#[test]
fn shoved_connected_rails_keep_spacing_in_the_editor() {
    use pcbcraft_engine::board::geometry::Contour;
    for theme in [ThemeChoice::Dark, ThemeChoice::Light] {
        let mut h = routable();
        h.state_mut().preferences.theme = theme;
        h.run();
        let layer = layer_named(&h, "Top");
        let mut rail_ids = Vec::new();
        for (points, width) in [
            (vec![Point { x_nm: 0, y_nm: 5_000_000 }, Point { x_nm: 20_000_000, y_nm: 5_000_000 }], 500_000),
            (vec![Point { x_nm: 0, y_nm: 5_800_000 }, Point { x_nm: 20_000_000, y_nm: 5_800_000 }], 250_000),
            (vec![Point { x_nm: 17_000_000, y_nm: 5_000_000 }, Point { x_nm: 17_000_000, y_nm: 8_000_000 }], 250_000),
        ] {
            let old: BTreeSet<_> = tracks(&h).iter().map(|t| t.id).collect();
            let rev = h.state().session.revision();
            h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":layer,"points":points,"width_nm":width,"expected_revision":rev}));
            rail_ids.push(tracks(&h).iter().find(|t| !old.contains(&t.id)).unwrap().id);
        }
        let pad =
            h.state().session.project().unwrap().boards().next().unwrap().footprints().flat_map(|f| f.pads).find(|p| p.net.is_some()).unwrap().center;
        let rev = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::ADD_TRACKS,&json!({"layer":layer,"points":[pad,Point {y_nm:5_000_000,..pad},Point{x_nm:0,y_nm:5_000_000}],"width_nm":250_000,"expected_revision":rev}));
        h.run();
        h.query_all_by_label("Fit board").next().unwrap().click();
        h.run();
        assert_eq!(h.state().message, None);
        let original = tracks(&h);
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let revision = h.state().session.revision();
        let start = Point { x_nm: 6_858_000, y_nm: 7_366_000 };
        let target = Point { x_nm: 14_224_000, y_nm: 4_572_000 };
        h.key_press(Key::X);
        h.run();
        right_click_route(&mut h, start);
        click(&mut h, "Shove tracks");
        h.event(egui::Event::ModifiersChanged(Modifiers::CTRL));
        click_route(&mut h, start);
        h.hover_at(at(&h, target));
        h.run_steps(200);
        let displayed = h.state().views.active.board.tracks.replacements().to_vec();
        let paths = |id| {
            let original = original.iter().find(|t| t.id == id).unwrap();
            let points = displayed.iter().find(|r| r.track == id).map_or_else(|| vec![original.start, original.end], |r| r.points.clone());
            points.windows(2).map(|p| Contour::segment(p[0], p[1], original.width_nm).unwrap()).collect::<Vec<_>>()
        };
        assert!(
            displayed.iter().any(|r| {
                let rail = original.iter().find(|t| t.id == r.track).unwrap();
                rail_ids[..2].contains(&r.track) && r.points != [rail.start, rail.end] && r.points != [rail.end, rail.start]
            }),
            "neither rail moved: {displayed:?}"
        );
        let (a, b) = (paths(rail_ids[0]), paths(rail_ids[1]));
        let gap = a.iter().flat_map(|a| b.iter().map(move |b| a.gap(b))).fold(f64::INFINITY, f64::min);
        assert!(gap >= 200_000., "{theme:?} preview collapsed same-net rail clearance to {gap}");
        assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
        click_route(&mut h, target);
        h.key_press_modifiers(Modifiers::CTRL, Key::Enter);
        h.run_steps(100);
        assert!(h.state().session.revision() <= revision + 1);
        if h.state().session.revision() == revision + 1 {
            h.state_mut().run("edit.undo", &json!({}));
            h.run();
        }
        assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap(), "a refused route left a partial shove behind");
    }
}

/// Routing from an unconnected pad pushes a connected pair of rails ahead instead of
/// sending the new route behind the footprint. Publication retains the pad's separate island.
#[test]
fn shove_from_an_unconnected_pad_pushes_both_rails_forward() {
    let mut h = routable_with("resistor-0805");
    let target = h.state().session.project().unwrap().board_target().unwrap();
    let footprint = h.state().session.project().unwrap().board_view(target).unwrap().footprints().min_by_key(|f| f.position.x_nm).unwrap();
    let revision = h.state().session.revision();
    let (id, position) = (footprint.id.clone(), footprint.position);
    h.state_mut().run(
        pcbcraft_engine::SET_FOOTPRINT_TRANSFORM,
        &json!({"footprint":id,"x_nm":position.x_nm,"y_nm":position.y_nm,"rotation":180,"expected_revision":revision}),
    );
    h.run();
    let footprint = h.state().session.project().unwrap().board_view(target).unwrap().footprints().min_by_key(|f| f.position.x_nm).unwrap();
    let start = footprint.pads.iter().find(|p| p.net.is_none()).unwrap().center;
    let named = footprint.pads.iter().find(|p| p.net.is_some()).unwrap().center;
    let layer = h.state().views.active.board.active_layer.clone().unwrap();
    let p = |x, y| Point { x_nm: named.x_nm + x, y_nm: named.y_nm + y };
    for (points, width) in [
        (vec![named, p(0, 5_000_000)], 500_000),
        (vec![p(0, 5_000_000), p(20_000_000, 5_000_000)], 500_000),
        (vec![p(975_000, 5_800_000), p(20_975_000, 5_800_000)], 250_000),
        (vec![p(17_975_000, 5_000_000), p(17_975_000, 8_000_000)], 250_000),
    ] {
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":layer,"points":points,"width_nm":width,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
    }
    h.run();
    h.query_all_by_label("Fit board").next().unwrap().click();
    h.run();
    let originals = tracks(&h);
    let rails: Vec<_> = originals.iter().filter(|t| t.start.y_nm == t.end.y_nm).cloned().collect();
    assert_eq!(rails.len(), 2);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    let end = p(4_000_000, 6_500_000);
    {
        use pcbcraft_engine::board::route::{DEFAULT_BUDGET, Mode, Outcome, Posture, Request};
        let request = Request {
            mode: Mode::Shove,
            merge_same_net: false,
            fixed: Vec::new(),
            replacements: Vec::new(),
            via_moves: Vec::new(),
            head: start,
            target: end,
            origin: None,
            layer: Uuid::parse_str(&layer).unwrap(),
            width_nm: 250_000,
            posture: Posture::Diagonal,
            flipped: false,
            previous: Vec::new(),
        };
        let query = h.state().session.clearance_query_with_rules(target, &json!({})).unwrap();
        let plan = h.state().session.plan_route(&query, &request, DEFAULT_BUDGET, &|| false).unwrap();
        assert_eq!(plan.outcome, Outcome::Reached, "direct plan: {plan:?}");
        assert_eq!(plan.replacements.len(), 2, "direct plan: {plan:?}");
    }
    h.key_press(Key::X);
    h.run();
    right_click_route(&mut h, start);
    click(&mut h, "Shove tracks");
    click_route(&mut h, start);
    h.hover_at(at(&h, end));
    h.run_steps(200);
    assert_eq!(h.state().message, None);
    assert_eq!(
        h.state().views.active.board.tracks.displacement_preview(),
        2,
        "start {start:?} end {end:?}, startscreen {:?} endscreen {:?}; {:?}",
        at(&h, start),
        at(&h, end),
        h.state().views.active.board.tracks
    );
    let replacements = h.state().views.active.board.tracks.replacements().to_vec();
    for rail in &rails {
        let path = &replacements.iter().find(|r| r.track == rail.id).unwrap().points;
        assert!(path.iter().all(|p| p.y_nm >= rail.start.y_nm), "a preview leg moved behind the approach: {path:?}");
    }
    let placed = h.state().views.active.camera.snap(at(&h, end), h.get_by_label("PCB canvas").rect());
    click_route(&mut h, end);
    h.key_press(Key::Enter);
    h.run_steps(200);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    let laid = tracks(&h);
    for rail in &rails {
        assert_ne!(laid.iter().find(|track| track.id == rail.id).unwrap(), rail);
    }
    let displaced = assert_published_replacements(&originals, &laid, &replacements);
    let mut frontier = vec![start];
    let mut reached = BTreeSet::from([(start.x_nm, start.y_nm)]);
    while let Some(point) = frontier.pop() {
        for track in laid.iter().filter(|track| !displaced.contains(&track.id)) {
            let next = if track.start == point {
                Some(track.end)
            } else if track.end == point {
                Some(track.start)
            } else {
                None
            };
            if let Some(next) = next
                && reached.insert((next.x_nm, next.y_nm))
            {
                frontier.push(next);
            }
        }
    }
    assert!(reached.contains(&(placed.x_nm, placed.y_nm)), "the incoming route did not connect its pickup and goal");
    let board = h.state().session.project().unwrap().board_view(target).unwrap();
    assert!(
        !board
            .check_design(board.effective_rules().values)
            .violations
            .iter()
            .any(|v| matches!(v.kind, pcbcraft_engine::board::drc::Kind::Clearance | pcbcraft_engine::board::drc::Kind::Short))
    );
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
}

/// Compare every published leg with the placement path and the source track's dimensions.
fn assert_published_replacements(
    originals: &[Track],
    laid: &[Track],
    replacements: &[pcbcraft_engine::board::track::replacements::Replacement],
) -> BTreeSet<Uuid> {
    let mut matched = BTreeSet::new();
    for replacement in replacements {
        let rail = originals.iter().find(|track| track.id == replacement.track).expect("original source identity");
        assert!(laid.iter().any(|track| track.id == rail.id), "missing published source identity {}", rail.id);
        for pair in replacement.points.windows(2) {
            let segment = laid
                .iter()
                .find(|track| {
                    track.layer == rail.layer
                        && track.width_nm == rail.width_nm
                        && ([track.start, track.end] == pair || [track.end, track.start] == pair)
                })
                .unwrap_or_else(|| panic!("published shove is missing {pair:?} for {}", rail.id));
            matched.insert(segment.id);
        }
    }
    matched
}

/// A native-command rail scene with fixed pad contacts, a branch, locked rail and fixed via.
fn parallel_rail_board<'a>() -> (Harness<'a, PcbApp>, Track) {
    let mut h = routable_spaced("resistor-0805", 20_000_000);
    let target = h.state().session.project().unwrap().board_target().unwrap();
    let poses: Vec<_> = h.state().session.project().unwrap().board_view(target).unwrap().footprints().map(|f| (f.id.clone(), f.position)).collect();
    for (id, at) in poses {
        let rev = h.state().session.revision();
        h.state_mut().run(
            pcbcraft_engine::SET_FOOTPRINT_TRANSFORM,
            &json!({"footprint":id,"x_nm":at.x_nm,"y_nm":at.y_nm,"rotation":180,"expected_revision":rev}),
        );
    }
    let layer = h.state().views.active.board.active_layer.clone().unwrap();
    let p = |x, y| Point { x_nm: x, y_nm: y };
    for (points, width) in [
        (vec![p(-975_000, 0), p(-975_000, 5_000_000), p(19_025_000, 5_000_000), p(19_025_000, 0)], 500_000),
        (vec![p(0, 5_800_000), p(20_000_000, 5_800_000)], 250_000),
        (vec![p(17_000_000, 5_000_000), p(17_000_000, 8_000_000)], 250_000),
        (vec![p(4_000_000, -4_000_000), p(16_000_000, -4_000_000)], 500_000),
    ] {
        let rev = h.state().session.revision();
        h.state_mut()
            .run(pcbcraft_engine::ADD_TRACKS, &json!({"board":target.board,"layer":layer,"points":points,"width_nm":width,"expected_revision":rev}));
        assert_eq!(h.state().message, None);
    }
    let locked = tracks(&h).into_iter().find(|t| t.start.y_nm == -4_000_000).unwrap();
    let rev = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::SET_COPPER_LOCKED, &json!({"board":target.board,"tracks":[locked.id],"locked":true,"expected_revision":rev}));
    let rev = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_VIA,
        &json!({"board":target.board,"at":p(12_000_000,-4_000_000),"via_diameter_nm":1_000_000,"via_drill_nm":500_000,"expected_revision":rev}),
    );
    h.run();
    h.query_all_by_label("Fit board").next().unwrap().click();
    h.run();
    (h, locked)
}

/// Moving past the upper rail retains both displaced paths and commits the same candidate;
/// the nearby locked rail/via stay fixed and the original board returns with one Undo.
#[test]
fn shove_preview_stays_displaced_at_the_top_of_the_channel() {
    let (mut h, locked) = parallel_rail_board();
    let p = |x, y| Point { x_nm: x, y_nm: y };
    h.state_mut().views.active.camera.center_on(p(8_128_000, 3_619_500));
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let original_vias = vias(&h);
    assert_eq!(original_vias.len(), 1);
    let rev = h.state().session.revision();
    let start = p(8_128_000, 9_398_000);
    h.key_press(Key::X);
    h.run();
    right_click_route(&mut h, start);
    click(&mut h, "Shove tracks");
    click_route(&mut h, start);
    h.event(egui::Event::ModifiersChanged(Modifiers::CTRL));
    for y in [1_016_000, -1_524_000, -2_159_000] {
        h.hover_at(at(&h, p(8_128_000, y)));
        h.run_steps(300);
        assert_eq!(
            h.state().views.active.board.tracks.displacement_preview(),
            2,
            "y={y}: {:?}",
            h.state().views.active.board.tracks.preparation_status()
        );
        assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
    }
    let stopped = p(8_128_000, -2_159_000);
    let beyond = p(8_128_000, -2_667_000);
    h.hover_at(at(&h, beyond));
    h.run_steps(300);
    assert_eq!(h.state().views.active.board.tracks.displacement_preview(), 2, "retain the last valid shove instead of walking around");
    let ink = pcbcraft_chrome::canvas_scheme::active().copper_front;
    let retained = if preview_ends_at(&h, ink, at(&h, beyond)) { beyond } else { stopped };
    let forbidden = p(8_128_000, -3_683_000);
    h.hover_at(at(&h, forbidden));
    h.run_steps(300);
    assert_eq!(h.state().views.active.board.tracks.preparation_status().as_deref(), Some("Route blocked"));
    assert_eq!(h.state().views.active.board.tracks.displacement_preview(), 2);
    assert!(preview_ends_at(&h, ink, at(&h, retained)));
    assert!(!preview_ends_at(&h, ink, at(&h, forbidden)));
    let fixed = h.state().views.active.board.tracks.fixed_route_points().unwrap().to_vec();
    click_route_with_modifiers(&mut h, forbidden, Modifiers::CTRL);
    h.run_steps(300);
    assert_eq!(h.state().views.active.board.tracks.fixed_route_points(), Some(fixed.as_slice()), "the blocked click fixed a preview vertex");
    assert_eq!(h.state().session.revision(), rev, "a blocked preview cannot commit");
    assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
    h.hover_at(at(&h, stopped));
    h.run_steps(300);
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    click_route_with_modifiers(&mut h, stopped, Modifiers::CTRL);
    h.key_press(Key::Enter);
    h.run_steps(200);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), rev + 1);
    let kept = tracks(&h).into_iter().find(|t| t.id == locked.id).unwrap();
    assert_eq!((kept.start, kept.end), (locked.start, locked.end));
    assert!(kept.locked);
    assert_eq!(vias(&h), original_vias);
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
}

/// A rightward cursor sweep can retry the return approach without trapping the second rail.
/// Preview and commit share the same two replacements and Undo restores the original board.
#[test]
fn lateral_shove_preview_preserves_the_branch_return_corridor() {
    let (mut h, _) = parallel_rail_board();
    let p = |x, y| Point { x_nm: x, y_nm: y };
    h.state_mut().views.active.camera.center_on(p(8_128_000, 3_619_500));
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let originals = tracks(&h);
    let revision = h.state().session.revision();
    let start = p(2_159_000, 6_604_000);
    h.key_press(Key::X);
    h.run();
    right_click_route(&mut h, start);
    click(&mut h, "Shove tracks");
    h.event(egui::Event::ModifiersChanged(Modifiers::CTRL));
    click_route(&mut h, start);
    let ink = pcbcraft_chrome::canvas_scheme::active().copper_front;
    for x in [11_176_000, 12_192_000, 13_208_000, 13_970_000] {
        let target = p(x, -1_016_000);
        h.hover_at(at(&h, target));
        h.run_steps(300);
        assert_eq!(h.state().views.active.board.tracks.displacement_preview(), 2);
        assert!(preview_ends_at(&h, ink, at(&h, target)), "cursor {target:?}");
        assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
    }
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    click_route(&mut h, p(13_970_000, -1_016_000));
    h.run_steps(250);
    let expected = h.state().views.active.board.tracks.replacements().to_vec();
    assert_eq!(expected.len(), 2);
    h.key_press(Key::Enter);
    h.run_steps(200);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_published_replacements(&originals, &tracks(&h), &expected);
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
}

/// The return bend stays short during a lateral sweep, and the exact displayed replacements
/// prepare and publish together without changing the branch contacts or Undo boundary.
#[test]
fn shove_return_preview_does_not_form_a_long_hairpin() {
    let (mut h, _) = parallel_rail_board();
    let p = |x, y| Point { x_nm: x, y_nm: y };
    let originals = tracks(&h);
    let lower = originals.iter().find(|t| t.start == p(0, 5_800_000) && t.end == p(20_000_000, 5_800_000)).unwrap().id;
    h.state_mut().views.active.camera.center_on(p(8_128_000, 3_619_500));
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    let start = p(3_556_000, 7_366_000);
    h.key_press(Key::X);
    h.run();
    right_click_route(&mut h, start);
    click(&mut h, "Shove tracks");
    h.event(egui::Event::ModifiersChanged(Modifiers::CTRL));
    click_route(&mut h, start);
    let ink = pcbcraft_chrome::canvas_scheme::active().copper_front;
    for x in [12_954_000, 13_208_000, 13_462_000] {
        let target = p(x, 254_000);
        h.hover_at(at(&h, target));
        h.run_steps(300);
        assert!(preview_ends_at(&h, ink, at(&h, target)));
        let replacements = h.state().views.active.board.tracks.replacements();
        assert_eq!(replacements.len(), 2);
        let path = &replacements.iter().find(|r| r.track == lower).unwrap().points;
        let retreat: i64 = path.windows(2).map(|p| (p[0].x_nm - p[1].x_nm).max(0)).sum();
        assert!(retreat <= 250_000, "preview backtracks {retreat} nm: {path:?}");
        assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
    }
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    click_route(&mut h, p(13_462_000, 254_000));
    h.run_steps(250);
    let expected = h.state().views.active.board.tracks.replacements().to_vec();
    assert_eq!(expected.len(), 2);
    h.key_press(Key::Enter);
    h.run_steps(200);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_published_replacements(&originals, &tracks(&h), &expected);
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
}

/// A clearance-limited preview fixes its visible legal endpoint even with the cursor inside
/// clearance. Publication uses that adjusted endpoint and Undo restores the original board.
#[test]
fn walkaround_preview_and_placement_use_the_visible_boundary() {
    let (mut h, _) = parallel_rail_board();
    let p = |x, y| Point { x_nm: x, y_nm: y };
    h.state_mut().views.active.camera.center_on(p(3_048_000, 3_556_000));
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let old_ids: BTreeSet<_> = tracks(&h).iter().map(|t| t.id).collect();
    let revision = h.state().session.revision();
    let head = p(6_096_000, 6_858_000);
    h.key_press(Key::X);
    h.run();
    right_click_route(&mut h, head);
    click(&mut h, "Walk around obstacles");
    h.event(egui::Event::ModifiersChanged(Modifiers::CTRL));
    click_route(&mut h, head);
    let ink = pcbcraft_chrome::canvas_scheme::active().copper_front;
    for y in [1_016_000, 2_032_000, 3_048_000, 4_064_000] {
        let target = p(-1_524_000, y);
        h.hover_at(at(&h, target));
        h.run_steps(300);
        assert!(preview_ends_at(&h, ink, at(&h, p(-1_550_002, y))), "boundary at y={y}");
        assert!(!preview_ends_at(&h, ink, at(&h, target)));
        assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
    }
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    let pressed = at(&h, p(-1_524_000, 4_064_000));
    let released = at(&h, p(-1_524_000, 3_810_000));
    h.event(egui::Event::PointerButton { pos: pressed, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.run();
    h.hover_at(released);
    h.run();
    h.event(egui::Event::PointerButton { pos: released, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    let outside = h.get_by_label("PCB canvas").rect().right_top() + egui::vec2(20., 20.);
    h.event(egui::Event::PointerMoved(outside));
    h.run();
    assert_eq!(h.state().session.revision(), revision);
    h.key_press(Key::Enter);
    for step in 0..200 {
        h.hover_at(outside + egui::vec2(step as f32 * 0.1, 0.));
        h.step();
    }
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    let added: Vec<_> = tracks(&h).into_iter().filter(|t| !old_ids.contains(&t.id)).collect();
    assert!(added.iter().any(|t| t.end == p(-1_550_002, 3_810_000)), "placed endpoint must match visible clearance boundary: {added:?}");
    assert!(!added.iter().any(|t| t.end == p(-1_524_000, 3_810_000)), "blocked raw cursor cannot become copper");
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
}

/// Walkaround follows both pointer axes for legal pad-gap targets and keeps a blocked target
/// separate from the visible fallback, without placing it or changing copper membership.
#[test]
fn walkaround_preview_follows_both_axes_in_the_pad_gap() {
    let (mut h, _) = parallel_rail_board();
    let p = |x, y| Point { x_nm: x, y_nm: y };
    h.state_mut().views.active.camera.center_on(p(4_000_000, 2_500_000));
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    let start = p(2_286_000, 6_350_000);
    h.key_press(Key::X);
    h.run();
    right_click_route(&mut h, start);
    click(&mut h, "Walk around obstacles");
    click_route(&mut h, start);
    h.event(egui::Event::ModifiersChanged(Modifiers::CTRL));
    let base = pcbcraft_chrome::canvas_scheme::active().copper_front;
    for y in [-508_000, -254_000, 254_000] {
        for x in [-127_000, 0, 127_000] {
            let target = p(x, y);
            h.hover_at(at(&h, target));
            h.run_steps(300);
            assert!(preview_ends_at(&h, base, at(&h, target)), "cursor {target:?}: {:?}", h.state().views.active.board.tracks.preparation_status());
            assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
        }
    }
    let blocked = p(254_000, -254_000);
    h.hover_at(at(&h, blocked));
    h.run_steps(300);
    assert!(!preview_ends_at(&h, base, at(&h, blocked)));
    assert_eq!(h.state().session.revision(), revision);
    let end = p(0, -254_000);
    h.hover_at(at(&h, end));
    h.run_steps(300);
    assert!(preview_ends_at(&h, base, at(&h, end)));
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    click_route(&mut h, end);
    h.key_press(Key::Enter);
    h.run_steps(200);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
}

/// Routing treats a press/move/release as placement even when it exceeds the ordinary click
/// tolerance. Subsequent pointer motion cannot replace that released target before validation.
#[test]
fn route_placement_does_not_require_a_stationary_click() {
    let mut h = routable();
    let p = |x, y| Point { x_nm: x, y_nm: y };
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    let start = p(0, -5_080_000);
    let pressed = p(2_540_000, -5_080_000);
    let released = p(5_080_000, -5_080_000);
    h.key_press(Key::X);
    h.run();
    click_route(&mut h, start);
    let from = at(&h, pressed);
    let to = at(&h, released);
    h.hover_at(from);
    h.run();
    h.event(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.run();
    h.hover_at(to);
    h.run();
    h.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    let outside = h.get_by_label("PCB canvas").rect().right_top() + egui::vec2(20., 20.);
    h.event(egui::Event::PointerMoved(outside));
    h.run();
    assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
    h.key_press(Key::Enter);
    for step in 0..100 {
        h.hover_at(outside + egui::vec2(step as f32 * 0.2, 0.));
        h.step();
    }
    h.run_steps(100);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    let copper = tracks(&h);
    assert_eq!(copper.len(), 1, "exactly the released vertex should be fixed");
    assert_eq!((copper[0].start, copper[0].end), (start, released));
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
}

/// Moving around a pad and continuing from a fixed top bend both retain a placeable
/// clearance guide. A corner click publishes that guide through the ordinary transaction.
#[test]
fn walkaround_pad_bend_and_inside_corner_remain_placeable() {
    for fixed in [false, true] {
        let (mut h, _) = parallel_rail_board();
        let p = |x, y| Point { x_nm: x, y_nm: y };
        h.state_mut().views.active.camera.center_on(p(0, 2_540_000));
        h.run();
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let old_ids: BTreeSet<_> = tracks(&h).iter().map(|t| t.id).collect();
        let revision = h.state().session.revision();
        let origin = p(-1_016_000, 6_096_000);
        h.key_press(Key::X);
        h.run();
        right_click_route(&mut h, origin);
        click(&mut h, "Walk around obstacles");
        h.event(egui::Event::ModifiersChanged(Modifiers::CTRL));
        click_route(&mut h, origin);
        let ink = pcbcraft_chrome::canvas_scheme::active().copper_front;
        let above = p(-660_000, -900_000);
        h.hover_at(at(&h, above));
        h.run_steps(300);
        assert!(preview_ends_at(&h, ink, at(&h, p(-660_000, -1_050_002))));
        if fixed {
            click_route_with_modifiers(&mut h, above, Modifiers::CTRL);
            h.run_steps(300);
            assert_eq!(h.state().views.active.board.tracks.fixed_route_points().and_then(|points| points.last()), Some(&p(-660_000, -1_050_002)));
        }
        for target in [p(-254_000, 1_016_000), p(-300_000, 1_100_000), p(-200_000, 1_270_000)] {
            h.hover_at(at(&h, target));
            h.run_steps(300);
            assert!(
                preview_ends_at(&h, ink, at(&h, target)),
                "fixed{fixed}, target{target:?}: {:?}",
                h.state().views.active.board.tracks.preparation_status()
            );
            assert_eq!(h.state().session.revision(), revision);
        }
        let raw_corner = p(-508_000, 5_334_000);
        let expected = p(-399_998, 4_424_998);
        h.hover_at(at(&h, raw_corner));
        h.run_steps(300);
        assert!(preview_ends_at(&h, ink, at(&h, expected)), "fixed{fixed}: {:?}", h.state().views.active.board.tracks.preparation_status());
        click_route(&mut h, raw_corner);
        h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
        h.key_press(Key::Enter);
        h.run_steps(300);
        assert_eq!(h.state().message, None);
        assert_eq!(h.state().session.revision(), revision + 1, "fixed{fixed}: {:?}", h.state().views.active.board.tracks.preparation_status());
        let added: Vec<_> = tracks(&h).into_iter().filter(|t| !old_ids.contains(&t.id)).collect();
        assert!(added.iter().any(|t| t.end == expected), "fixed{fixed}: {added:?}");
        assert!(!added.iter().any(|t| t.end == raw_corner));
        let target = h.state().session.project().unwrap().board_target().unwrap();
        let board = h.state().session.project().unwrap().board_view(target).unwrap();
        assert!(!board.check_design(board.effective_rules().values).violations.iter().any(|v| matches!(
            v.kind,
            pcbcraft_engine::board::drc::Kind::Clearance | pcbcraft_engine::board::drc::Kind::Short
        )
            && v.items.iter().any(|id| added.iter().any(|t| t.id.to_string() == *id))));
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
    }
}

/// Explicit Shove selection and a clicked U-shaped prefix must still displace the rails
/// as the cursor advances from below them into the gap near the upper rail.
#[test]
fn shove_from_a_bent_prefix_advances_through_both_rails() {
    let (mut h, _) = parallel_rail_board();
    let p = |x, y| Point { x_nm: x, y_nm: y };
    let layer = h.state().views.active.board.active_layer.clone().unwrap();
    for i in 0..12 {
        let x = -12_000_000 + i * 500_000;
        let revision = h.state().session.revision();
        h.state_mut().run(
            pcbcraft_engine::ADD_TRACKS,
            &json!({"layer":layer,"width_nm":250_000,
            "points":[p(x,9_000_000),p(x,14_000_000)],"expected_revision":revision}),
        );
        assert_eq!(h.state().message, None);
    }
    h.state_mut().views.active.camera.center_on(p(3_048_000, 4_826_000));
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    let prefix = [p(-3_556_000, 3_810_000), p(-3_556_000, 6_096_000), p(254_000, 9_906_000), p(4_318_000, 9_906_000)];
    h.key_press(Key::X);
    h.run();
    right_click_route(&mut h, prefix[0]);
    click(&mut h, "Shove tracks");
    for point in prefix {
        click_route(&mut h, point);
        h.run_steps(200);
        assert_eq!(h.state().message, None);
    }
    h.event(egui::Event::ModifiersChanged(Modifiers::CTRL));
    let ink = pcbcraft_chrome::canvas_scheme::active().copper_front;
    for y in [6_858_000, 6_604_000, 6_350_000, 6_096_000, 5_842_000, 5_588_000, 5_334_000, 5_080_000] {
        let target = p(7_874_000, y);
        h.hover_at(at(&h, target));
        h.run_steps(300);
        assert!(preview_ends_at(&h, ink, at(&h, target)), "y{y}: {:?}", h.state().views.active.board.tracks.preparation_status());
        if y <= 5_334_000 {
            assert_eq!(
                h.state().views.active.board.tracks.displacement_preview(),
                2,
                "y{y}: {:?}",
                h.state().views.active.board.tracks.preparation_status()
            );
        }
    }
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    click_route(&mut h, p(7_874_000, 5_080_000));
    h.key_press(Key::Enter);
    h.run_steps(300);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
}

/// Backspace and Enter can share a frame. Finishing at the shortened prefix
/// still needs the displacement for that prefix, including its existing rails.
#[test]
fn shove_backspace_and_finish_revalidate_the_retained_prefix() {
    let (mut h, _) = parallel_rail_board();
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    h.state_mut().views.active.camera.center_on(p(8_128_000, 3_619_500));
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let originals = tracks(&h);
    let revision = h.state().session.revision();
    let start = p(2_159_000, 6_604_000);
    h.key_press(Key::X);
    h.run();
    right_click_route(&mut h, start);
    click(&mut h, "Shove tracks");
    click_route_with_modifiers(&mut h, start, Modifiers::CTRL);
    h.run_steps(40);
    let retained = p(13_970_000, -1_016_000);
    click_route_with_modifiers(&mut h, retained, Modifiers::NONE);
    h.run_steps(300);
    let prefix = h.state().views.active.board.tracks.fixed_route_points().unwrap().to_vec();
    let expected = h.state().views.active.board.tracks.replacements().to_vec();
    assert_eq!(expected.len(), 2, "the retained prefix must displace both rails");
    let next = p(13_970_000, -1_778_000);
    click_route_with_modifiers(&mut h, next, Modifiers::NONE);
    h.run_steps(300);
    let points = h.state().views.active.board.tracks.fixed_route_points().unwrap();
    assert_eq!(&points[..points.len() - 1], &prefix);
    assert_eq!(points.last(), Some(&next));
    h.key_press(Key::Backspace);
    h.key_press(Key::Enter);
    h.run_steps(300);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    let laid = tracks(&h);
    assert!(laid.iter().any(|track| track.end == retained));
    assert!(!laid.iter().any(|track| track.end == next));
    assert_published_replacements(&originals, &laid, &expected);
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
}

/// Restore Router Settings with its saved presentation, including layouts from before the card.
#[test]
fn router_settings_visibility_survives_layout_restore() {
    use crate::workspace_panels::ROUTER;
    use pcbcraft_chrome::workspace::panels::Position;

    let mut h = routable();
    click(&mut h, "Route menu");
    click(&mut h, "Router Settings");
    click(&mut h, "Router Settings position");
    click(&mut h, "Dock left");
    let app = h.state_mut();
    app.views.active.board.router_settings_collapsed = true;
    let state = app.views.active.saved_state(&app.session).unwrap();
    let mut encoded = serde_json::to_value(&state).unwrap();
    let decoded = serde_json::from_value(encoded.clone()).unwrap();
    let restored = crate::editor_view::EditorView::from_state(crate::ViewId(900), &decoded, &app.session);
    assert!(restored.board.router_settings_open);
    assert!(restored.board.router_settings_collapsed);
    assert_eq!(restored.panels[ROUTER].position(), Position::Left);

    let fields = encoded.as_object_mut().unwrap();
    fields.remove("router_settings_open");
    fields.remove("router_settings_collapsed");
    let legacy = serde_json::from_value(encoded).unwrap();
    let restored = crate::editor_view::EditorView::from_state(crate::ViewId(901), &legacy, &app.session);
    assert!(!restored.board.router_settings_open);
    assert!(!restored.board.router_settings_collapsed);
    assert_eq!(restored.panels[ROUTER].position(), Position::Left);
}

/// Both canvases paint a shared probe. Live MCP can replace or clear it without moving
/// the camera, taking focus or changing either local selection or project history.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn net_highlight_cross_probes_both_ways_and_matches_live_mcp() {
    let mut h = routable();
    let ctx = h.ctx.clone();
    let board = h.state().views.active.id();
    let a = airwires(&h)[0].from.position;
    let b = Point { x_nm: a.x_nm, y_nm: a.y_nm - 2_540_000 };
    let revision = h.state().session.revision();
    let layer = layer_named(&h, "Top");
    h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":layer,"width_nm":250_000,"points":[a,b],"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.state_mut().run_window_command(&ctx, "view.split", &json!({"view":board.0,"split":true})).unwrap();
    h.run();
    let schematic = h.state().views.hosts[&crate::editor_layout::HostId::ROOT].layout.visible_views().into_iter().find(|&id| id != board).unwrap();
    h.state_mut().run_window_command(&ctx, "view.set_workspace", &json!({"view":schematic.0,"workspace":"schematic"})).unwrap();
    h.state_mut().run_window_command(&ctx, "view.focus", &json!({"view":schematic.0})).unwrap();
    h.state_mut().run_window_command(&ctx, "view.fit", &json!({"view":schematic.0})).unwrap();
    h.run_steps(12);

    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    let opening = h.state().session.history_root_revision();
    let dirty = h.state().files.dirty(&h.state().session);
    let bytes = pcbcraft_engine::persistence::encode_documents(before.clone()).unwrap();
    let wire = &before.wires()[0];
    let span = before.wire_path(wire);
    let segment = span.windows(2).max_by_key(|points| (points[0].x_nm - points[1].x_nm).abs() + (points[0].y_nm - points[1].y_nm).abs()).unwrap();
    let middle = Point { x_nm: (segment[0].x_nm + segment[1].x_nm) / 2, y_nm: (segment[0].y_nm + segment[1].y_nm) / 2 };
    let schematic_rect = h.get_by_label(&format!("Schematic canvas {}", schematic.0 + 1)).rect();
    let board_rect = h.get_by_label(&format!("PCB canvas {}", board.0 + 1)).rect();
    let wire_at = h.state().views.view(schematic).unwrap().camera.screen(middle, schematic_rect);
    let inspect = |h: &Harness<'_, PcbApp>, id| {
        crate::window_commands::inspect_editor(h.state())["views"].as_array().unwrap().iter().find(|view| view["id"] == json!(id)).unwrap().clone()
    };
    let state_before = inspect(&h, schematic.0);
    h.hover_at(wire_at);
    h.run();
    h.key_press(Key::Backtick);
    h.run_steps(3);
    let from_schematic = inspect(&h, schematic.0)["highlighted_net"].clone();
    assert_eq!(from_schematic["source_view"], json!(schematic.0));
    assert_eq!(from_schematic["counterpart"], "matched");
    assert!(inspect(&h, board.0)["highlighted_net"]["board_membership"].is_number());
    let tokens = pcbcraft_chrome::Tokens::get();
    let copper_color = pcbcraft_chrome::board::copper_emphasis(pcbcraft_chrome::canvas_scheme::active().copper_front, Some(true));
    assert!(h.output().shapes.iter().any(
        |shape| shape.clip_rect == board_rect && matches!(&shape.shape, egui::Shape::LineSegment { stroke, .. } if stroke.color == copper_color)
    ));
    let command = |view, target| json!({"view":view,"target":target,"expected_revision":revision,"history_root_revision":opening});
    h.state_mut().run_window_command(&ctx, "view.highlight_net", &command(schematic.0, json!({"kind":"wire","wire":wire.id()}))).unwrap();
    assert_eq!(inspect(&h, schematic.0)["highlighted_net"], from_schematic);
    assert_eq!(inspect(&h, schematic.0)["selection"], state_before["selection"]);
    assert_eq!(inspect(&h, schematic.0)["center"], state_before["center"]);
    assert_eq!(inspect(&h, schematic.0)["focused"], true);

    let track = before.boards().next().unwrap().tracks()[0].id;
    h.state_mut().run_window_command(&ctx, "view.highlight_net", &command(board.0, json!({"kind":"copper","id":track}))).unwrap();
    h.run_steps(3);
    let from_board = inspect(&h, schematic.0)["highlighted_net"].clone();
    assert_eq!(from_board["source_view"], json!(board.0));
    assert_eq!(from_board["name"], from_schematic["name"]);
    assert_eq!(inspect(&h, schematic.0)["focused"], true);
    assert!(h.output().shapes.iter().any(|shape| shape.clip_rect == schematic_rect
        && matches!(&shape.shape, egui::Shape::Circle(circle) if circle.stroke.color == tokens.schematic_highlight)));
    h.state_mut().run_window_command(&ctx, "view.focus", &json!({"view":board.0})).unwrap();
    h.state_mut().run_window_command(&ctx, "view.fit", &json!({"view":board.0})).unwrap();
    h.run_steps(15);
    let pad_at = h.state().views.view(board).unwrap().camera.screen(a, h.get_by_label(&format!("PCB canvas {}", board.0 + 1)).rect());
    h.hover_at(pad_at);
    h.run();
    h.key_press(Key::Backtick);
    h.run_steps(3);
    assert_eq!(inspect(&h, schematic.0)["highlighted_net"], from_board);
    h.state_mut().run_window_command(&ctx, "view.detach", &json!({"view":board.0})).unwrap();
    h.run();
    assert_ne!(inspect(&h, board.0)["window"], inspect(&h, schematic.0)["window"]);
    assert_eq!(inspect(&h, schematic.0)["highlighted_net"], from_board);
    h.state_mut().run_window_command(&ctx, "view.dock", &json!({"view":board.0,"beside":schematic.0})).unwrap();
    h.run();
    assert_eq!(inspect(&h, board.0)["window"], inspect(&h, schematic.0)["window"]);
    assert_eq!(inspect(&h, schematic.0)["highlighted_net"], from_board);
    let mut stale = command(board.0, json!({"kind":"clear"}));
    stale["expected_revision"] = json!(revision - 1);
    assert!(h.state_mut().run_window_command(&ctx, "view.highlight_net", &stale).is_err());
    assert_eq!(inspect(&h, schematic.0)["highlighted_net"], from_board);
    h.state_mut().run_window_command(&ctx, "view.highlight_net", &command(board.0, json!({"kind":"clear"}))).unwrap();
    assert!(inspect(&h, schematic.0)["highlighted_net"].is_null());
    assert!(inspect(&h, board.0)["highlighted_net"].is_null());
    h.state_mut().preferences.selection_follow = crate::preferences::SelectionFollow::Both;
    let away = Point { x_nm: 300_000_000, y_nm: 300_000_000 };
    for (source, peer, target) in
        [(schematic, board, json!({"kind":"wire","wire":wire.id()})), (board, schematic, json!({"kind":"copper","id":track}))]
    {
        h.state_mut().run_window_command(&ctx, "view.focus", &json!({"view":source.0})).unwrap();
        h.state_mut().views.view_mut(peer).unwrap().camera.request_center(away);
        h.run_steps(3);
        let receiving = inspect(&h, peer.0);
        let sending = inspect(&h, source.0);
        h.state_mut().run_window_command(&ctx, "view.highlight_net", &command(source.0, target.clone())).unwrap();
        h.run_steps(3);
        let followed = inspect(&h, peer.0);
        assert_ne!(followed["center"], receiving["center"]);
        assert_eq!(followed["zoom_percent"], receiving["zoom_percent"]);
        assert_eq!(inspect(&h, source.0)["center"], sending["center"]);
        assert_eq!(inspect(&h, source.0)["focused"], true);
        h.state_mut().run_window_command(&ctx, "view.highlight_net", &command(source.0, target)).unwrap();
        h.run_steps(3);
        assert_eq!(inspect(&h, peer.0)["center"], followed["center"], "a visible net does not pan again");
    }
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(inspect(&h, schematic.0)["highlighted_net"].is_null());
    assert!(inspect(&h, board.0)["highlighted_net"].is_null());
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().files.dirty(&h.state().session), dirty);
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(pcbcraft_engine::persistence::encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);

    let main_sheet = before.sheet_target();
    h.state_mut().run("sheet.create", &json!({"name":"Empty peer","expected_revision":revision}));
    assert_eq!(h.state().message, None);
    let project = h.state().session.project().unwrap();
    let empty = project.sheets().find(|sheet| sheet.name == "Empty peer").unwrap().target;
    let current_revision = h.state().session.revision();
    h.state_mut().run_window_command(&ctx, "view.open_sheet", &json!({"view":schematic.0,"sheet":empty.id()})).unwrap();
    h.state_mut().run_window_command(&ctx, "view.focus", &json!({"view":board.0})).unwrap();
    h.run_steps(3);
    let visible_sheet = |h: &Harness<'_, PcbApp>| {
        let app = h.state();
        app.views.hosts[&crate::editor_layout::HostId::ROOT].layout.visible_views().iter().find_map(|&id| {
            let view = app.views.view(id)?;
            if let Some(crate::editor_view::DocumentTarget::Sheet(sheet)) = view.target() { Some(sheet) } else { None }
        })
    };
    assert_eq!(visible_sheet(&h), Some(empty));
    h.state_mut()
        .run_window_command(
            &ctx,
            "view.highlight_net",
            &json!({"view":board.0,
        "target":{"kind":"copper","id":track},"expected_revision":current_revision,"history_root_revision":opening}),
        )
        .unwrap();
    h.run_steps(4);
    assert_eq!(visible_sheet(&h), Some(main_sheet));
    assert_eq!(inspect(&h, board.0)["focused"], true);
    assert_eq!(h.state().session.revision(), current_revision);
}

/// A board probe keeps the accepted copper visible while the removed schematic
/// connection awaits review. Undo expires it so its membership cannot become stale.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn net_highlight_reports_a_pending_counterpart_on_accepted_copper() {
    let mut h = routable();
    let wire = h.state().session.project().unwrap().wires()[0].id();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::DELETE_WIRE, &json!({"wire":wire,"expected_revision":revision}));
    let source = h.state().views.active.id().0;
    let inspect = |h: &Harness<'_, PcbApp>| {
        crate::window_commands::inspect_editor(h.state())["views"].as_array().unwrap().iter()
            .find(|view| view["id"] == json!(source)).unwrap()["highlighted_net"].clone()
    };
    let project = h.state().session.project().unwrap();
    let board = project.boards().next().unwrap();
    let footprint = board.footprints().next().unwrap();
    let pad = footprint.pads.iter().find(|pad| pad.net_membership.is_some()).unwrap();
    let target = json!({"kind":"pad","footprint":footprint.id,"pad":pad.number});
    let args = json!({"view":source,"target":target,"expected_revision":h.state().session.revision(),
        "history_root_revision":h.state().session.history_root_revision()});
    let ctx = h.ctx.clone();
    h.state_mut().run_window_command(&ctx, "view.highlight_net", &args).unwrap();
    h.run();
    assert_eq!(inspect(&h)["counterpart"], "pending_update");
    assert!(h.query_by_label_contains("Counterpart pending Update PCB").is_some());
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert!(inspect(&h).is_null());
}

/// Layout triangulates a concave filled drawing and removes its mesh when that layer is hidden.
#[test]
fn filled_board_silkscreen_paints_and_obeys_layer_visibility() {
    let mut h = routable();
    let layer = h
        .state()
        .session
        .project()
        .unwrap()
        .boards()
        .next()
        .unwrap()
        .layers()
        .into_iter()
        .find(|layer| {
            layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Silkscreen && layer.side == Some(pcbcraft_engine::board::setup::Side::Front)
        })
        .unwrap();
    let polygon = [[0, 0], [4_000_000, 0], [4_000_000, 1_000_000], [1_000_000, 1_000_000], [1_000_000, 4_000_000], [0, 4_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let revision = h.state().session.revision();
    h.state_mut()
        .run(pcbcraft_engine::ADD_DRAWING, &json!({"layer":layer.id,"points":polygon,"closed":true,"filled":true,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
    let has_mesh = |h: &Harness<'_, PcbApp>| {
        let projected = polygon.map(|point| at(h, point));
        let ink = at(h, Point { x_nm: 3_100_000, y_nm: 400_000 });
        let notch = at(h, Point { x_nm: 1_700_000, y_nm: 1_300_000 });
        h.output().shapes.iter().any(|shape| {
            let egui::Shape::Mesh(mesh) = &shape.shape else { return false };
            if mesh.indices.len() != 12
                || mesh.vertices.len() != projected.len()
                || !mesh.vertices.iter().zip(projected).all(|(vertex, point)| vertex.pos.distance(point) < 0.001)
            {
                return false;
            }
            let (triangles, _) = mesh.indices.as_chunks::<3>();
            let covers = |point| {
                triangles.iter().any(|triangle| {
                    let [a, b, c] = triangle.map(|i| mesh.vertices[i as usize].pos);
                    let side = |p: egui::Pos2, q: egui::Pos2| {
                        let edge = q - p;
                        let offset: egui::Vec2 = point - p;
                        edge.x * offset.y - edge.y * offset.x
                    };
                    let sides = [side(a, b), side(b, c), side(c, a)];
                    sides.iter().all(|&s| s >= 0.) || sides.iter().all(|&s| s <= 0.)
                })
            };
            assert!(covers(ink));
            assert!(!covers(notch));
            true
        })
    };
    assert!(has_mesh(&h));
    h.state_mut().views.active.board.hidden_layers.insert(layer.id.to_string());
    h.run();
    assert!(!has_mesh(&h));
}

/// Stepping through a multi-section walkaround preview with Shift+Click or the status-bar button
/// fixes only the first previewed section, keeps routing active from its end, recomputes the
/// remaining preview, and undoes cleanly with Backspace and shared Undo.
#[test]
fn place_next_section_commits_one_section_and_continues_routing() {
    let mut h = routable();
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_VIA,
        &json!({"at":{"x_nm":4_000_000,"y_nm":-5_080_000},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":revision}),
    );
    let via = h.state().session.project().unwrap().boards().next().unwrap().vias()[0].id;
    let revision = h.state().session.revision();
    let target = h.state().session.project().unwrap().board_target().unwrap().board;
    h.state_mut()
        .run(pcbcraft_engine::board::track::SET_COPPER_LOCKED, &json!({"board":target,"vias":[via],"locked":true,"expected_revision":revision}));
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    let start = Point { x_nm: 1_270_000, y_nm: -5_080_000 };
    let goal = Point { x_nm: 7_620_000, y_nm: -5_080_000 };
    h.key_press(Key::X);
    h.run();
    assert!(h.query_by_label("Place next section").is_none(), "button appears only while actively routing");
    click_route(&mut h, start);
    h.hover_at(at(&h, goal));
    h.run_steps(200);
    assert_eq!(h.state().views.active.board.tracks.preparation_status().as_deref(), Some("Route prepared"));
    assert!(h.query_by_label_contains("Shift+Click next section").is_some(), "routing hint line lists Shift+Click");
    assert!(h.query_by_label_contains("Space next section").is_none(), "routing hint line does not list Space");
    assert!(h.query_by_label("Place next section").is_some(), "status-bar action button appears while routing");
    let preview = h.state().views.active.board.tracks.preview_route_points().unwrap();
    assert!(preview.len() >= 4, "expected at least 3 previewed sections around the via, got {preview:?}");
    let first_end = preview[1];

    // Space and Ctrl+Space are unbound while routing and do not place a section.
    h.key_press(Key::Space);
    h.key_press_modifiers(Modifiers::CTRL, Key::Space);
    h.run_steps(60);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().views.active.board.tracks.fixed_route_points(), Some([start].as_slice()));

    // Shift+Left Click places only the first previewed section and keeps routing active.
    click_route_with_modifiers(&mut h, goal, Modifiers::SHIFT);
    h.run_steps(200);
    assert_eq!(h.state().message, None);
    assert!(h.state().views.active.board.tracks.routing(), "routing stays active after placing one section");
    assert_eq!(h.state().views.active.board.tracks.fixed_route_points(), Some([start, first_end].as_slice()));
    assert_eq!(h.state().session.revision(), revision, "mid-route section stays in the active draft until finished");

    // Recomputed preview starts at the end of the placed section and continues to the cursor.
    h.hover_at(at(&h, goal));
    h.run_steps(200);
    assert_eq!(h.state().views.active.board.tracks.preparation_status().as_deref(), Some("Route prepared"));
    let next_preview = h.state().views.active.board.tracks.preview_route_points().unwrap();
    assert_eq!(&next_preview[..2], &[start, first_end]);
    assert!(next_preview.len() >= 3, "remaining preview continues from first_end: {next_preview:?}");
    let second_end = next_preview[2];

    // Clicking the status-bar button uses the active preview even though the pointer left the canvas.
    click(&mut h, "Place next section");
    h.run_steps(200);
    assert_eq!(h.state().message, None);
    assert!(h.state().views.active.board.tracks.routing());
    assert_eq!(h.state().views.active.board.tracks.fixed_route_points(), Some([start, first_end, second_end].as_slice()));

    // Backspace undoes the single placed section in one step, consistent with active routing today.
    h.key_press(Key::Backspace);
    h.run();
    assert_eq!(h.state().views.active.board.tracks.fixed_route_points(), Some([start, first_end].as_slice()));

    // Finishing commits only the one remaining section, and shared Undo restores the board.
    h.key_press(Key::Enter);
    h.run_steps(200);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    let laid = tracks(&h);
    assert_eq!(laid.len(), 1, "expected exactly one committed track section: {laid:?}");
    assert_eq!((laid[0].start, laid[0].end, laid[0].width_nm), (start, first_end, 250_000));
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// With one previewed section, Shift+Click matches a click (mid-route or finishing on a pad); with
/// no valid preview it refuses with a message; left click still places every previewed section.
#[test]
fn place_next_section_handles_single_section_refusals_and_keeps_left_click_unchanged() {
    // 1) One previewed section in free space: fixes that section and keeps routing active.
    let mut h = routable();
    let start = Point { x_nm: 1_270_000, y_nm: -5_080_000 };
    let mid = Point { x_nm: 3_810_000, y_nm: -5_080_000 };
    h.key_press(Key::X);
    h.run();
    click_route(&mut h, start);
    // Zero previewed sections (cursor at head): refuses cleanly without changing the draft.
    h.hover_at(at(&h, start));
    h.run_steps(60);
    click_route_with_modifiers(&mut h, start, Modifiers::SHIFT);
    h.run_steps(60);
    assert_eq!(h.state().views.active.board.tracks.fixed_route_points(), Some([start].as_slice()));
    assert!(h.state().message.is_some(), "0-section preview should report why nothing was placed");

    h.hover_at(at(&h, mid));
    h.run_steps(100);
    let one = h.state().views.active.board.tracks.preview_route_points().unwrap();
    assert_eq!(one, vec![start, mid], "straight horizontal preview has exactly one section");
    click_route_with_modifiers(&mut h, mid, Modifiers::SHIFT);
    h.run_steps(100);
    assert_eq!(h.state().message, None);
    assert!(h.state().views.active.board.tracks.routing());
    assert_eq!(h.state().views.active.board.tracks.fixed_route_points(), Some([start, mid].as_slice()));

    // 2) Multi-section preview ending on a pad places only the first section and stays routing;
    // the remaining single previewed section onto the pad finishes the route, matching a click.
    h.key_press(Key::Escape);
    h.run();
    let line = airwires(&h)[0].clone();
    let (a, b) = (line.from.position, line.to.position);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    click_route(&mut h, a);
    click_route(&mut h, Point { x_nm: a.x_nm, y_nm: -2_540_000 });
    click_route(&mut h, Point { x_nm: b.x_nm, y_nm: -2_540_000 });
    h.hover_at(at(&h, b));
    h.run_steps(100);
    let mut fixed_len = h.state().views.active.board.tracks.fixed_route_points().unwrap().len();
    let mut tail_preview = h.state().views.active.board.tracks.preview_route_points().unwrap();
    while tail_preview.len() > fixed_len + 1 {
        let next_vertex = tail_preview[fixed_len];
        click_route_with_modifiers(&mut h, b, Modifiers::SHIFT);
        h.run_steps(100);
        assert_eq!(h.state().message, None);
        assert!(h.state().views.active.board.tracks.routing(), "multi-section preview to a pad stays active after placing one section");
        assert_eq!(h.state().views.active.board.tracks.fixed_route_points().unwrap().last(), Some(&next_vertex));
        assert_eq!(h.state().session.revision(), revision);
        fixed_len += 1;
        h.hover_at(at(&h, b));
        h.run_steps(100);
        tail_preview = h.state().views.active.board.tracks.preview_route_points().unwrap();
    }
    assert_eq!(tail_preview.len(), fixed_len + 1, "last leg to pad b is one straight section: {tail_preview:?}");
    click_route_with_modifiers(&mut h, b, Modifiers::SHIFT);
    h.run_steps(200);
    assert_eq!(h.state().message, None);
    assert!(!h.state().views.active.board.tracks.routing(), "finishing on the destination pad completes the draft");
    assert_eq!(h.state().session.revision(), revision + 1);
    assert!(airwires(&h).is_empty());
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);

    // 3) Blocked preview refuses with the same message as a refused click and adds no vertex.
    let mut blocked = routable();
    let layer = blocked.state().views.active.board.active_layer.clone().unwrap();
    let revision = blocked.state().session.revision();
    let bar = [Point { x_nm: 4_000_000, y_nm: -7_620_000 }, Point { x_nm: 4_000_000, y_nm: -2_540_000 }];
    blocked.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":layer,"width_nm":500_000,"points":bar,"expected_revision":revision}));
    blocked.run();
    blocked.key_press(Key::X);
    blocked.run();
    right_click_route(&mut blocked, start);
    click(&mut blocked, "Highlight collisions");
    click_route(&mut blocked, start);
    let blocked_goal = Point { x_nm: 6_350_000, y_nm: -5_080_000 };
    blocked.hover_at(at(&blocked, blocked_goal));
    blocked.run_steps(100);
    click_route_with_modifiers(&mut blocked, blocked_goal, Modifiers::SHIFT);
    blocked.run_steps(100);
    assert!(blocked.state().message.as_deref().is_some_and(|message| message.contains("blocked")));
    assert_eq!(blocked.state().views.active.board.tracks.fixed_route_points(), Some([start].as_slice()));

    // 4) Left click remains unchanged and still places all previewed sections at once.
    let mut click_h = routable();
    let revision = click_h.state().session.revision();
    click_h.state_mut().run(
        pcbcraft_engine::ADD_VIA,
        &json!({"at":{"x_nm":4_000_000,"y_nm":-5_080_000},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":revision}),
    );
    click_h.run();
    click_h.key_press(Key::X);
    click_h.run();
    click_route(&mut click_h, start);
    let goal = Point { x_nm: 7_620_000, y_nm: -5_080_000 };
    click_h.hover_at(at(&click_h, goal));
    click_h.run_steps(200);
    let full = click_h.state().views.active.board.tracks.preview_route_points().unwrap();
    assert!(full.len() >= 4);
    click_route(&mut click_h, goal);
    assert_eq!(click_h.state().views.active.board.tracks.fixed_route_points(), Some(full.as_slice()));
}

/// The Place next section shortcut appears in Settings > Shortcuts, the routing hint line,
/// and the routing context menu, and the context menu item places only the first section.
#[test]
fn place_next_section_shortcut_is_listed_and_context_menu_works() {
    let mut h = routable();
    let listed = crate::preferences::supplementary_shortcut_rows(
        &h.ctx,
        crate::Navigation::default(),
        h.state().preferences.routing,
        &h.state().keymap,
        "Board",
    );
    assert!(
        listed.iter().any(|(action, keys)| *action == "Place next section" && keys == "Shift+Click"),
        "expected Place next section (Shift+Click) in the Board shortcut rows"
    );
    let start = Point { x_nm: 1_270_000, y_nm: -5_080_000 };
    let elbow_goal = Point { x_nm: 6_350_000, y_nm: -2_540_000 };
    h.key_press(Key::X);
    h.run();
    click_route(&mut h, start);
    h.hover_at(at(&h, elbow_goal));
    h.run_steps(100);
    let preview = h.state().views.active.board.tracks.preview_route_points().unwrap();
    assert_eq!(preview.len(), 3, "diagonal + straight elbow has 2 previewed sections: {preview:?}");
    let first_end = preview[1];

    right_click_route(&mut h, elbow_goal);
    let canvas = h.get_by_label("PCB canvas").rect();
    let menu_item = h
        .query_all_by_label("Place next section")
        .find(|node| canvas.contains(node.rect().center()))
        .expect("route context menu should contain Place next section");
    let menu_point = menu_item.rect().center();
    click_canvas_at(&mut h, menu_point);
    h.run_steps(100);
    assert_eq!(h.state().message, None);
    assert!(h.state().views.active.board.tracks.routing());
    assert_eq!(h.state().views.active.board.tracks.fixed_route_points(), Some([start, first_end].as_slice()));

    // Preferences > Shortcuts lists Place next section and its Shift+Click binding.
    h.key_press(Key::Escape);
    h.run();
    h.key_press(Key::Escape);
    h.run();
    choose(&mut h, "Help", "Keyboard Shortcuts");
    assert!(h.query_by_label("Place next section").is_some(), "Shortcuts page should list Place next section");
    assert!(h.query_by_label("Shift+Click").is_some(), "Shortcuts page should list Shift+Click");
}

/// Find the painted copper color of a draft track segment matching screen endpoints `[a, b]`.
fn painted_segment_color(h: &Harness<'_, PcbApp>, a: egui::Pos2, b: egui::Pos2) -> Option<egui::Color32> {
    h.output().shapes.iter().find_map(|shape| match &shape.shape {
        egui::Shape::LineSegment { points, stroke } if points[0].distance(a) < 0.05 && points[1].distance(b) < 0.05 => Some(stroke.color),
        _ => None,
    })
}

/// Find the painted clearance capsule fill color centered on the midpoint of `[a, b]`.
fn painted_clearance_color(h: &Harness<'_, PcbApp>, a: egui::Pos2, b: egui::Pos2) -> Option<egui::Color32> {
    let midpoint = a.lerp(b, 0.5);
    h.output().shapes.iter().find_map(|shape| match &shape.shape {
        egui::Shape::Path(path) if path.closed && path.points.len() == 26 => {
            let sum = path.points.iter().fold(egui::Vec2::ZERO, |acc, point| acc + point.to_vec2());
            let centroid = (sum / path.points.len() as f32).to_pos2();
            (centroid.distance(midpoint) < 0.1).then_some(path.fill)
        }
        _ => None,
    })
}

/// Shift+Left Click steps through a multi-section preview one section at a time while dimming
/// deferred tail sections and their clearance bands (~32% opacity), hovering the status-bar
/// Place next section button shows the same dimmed-tail preview off-canvas, releasing Shift
/// returns to normal all-sections click, and Ctrl+Shift+Click bypasses the routing grid.
#[test]
fn shift_click_places_one_section_dims_tail_and_ctrl_shift_bypasses_grid() {
    let mut h = routable();
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_VIA,
        &json!({"at":{"x_nm":4_000_000,"y_nm":-5_080_000},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":revision}),
    );
    let via = h.state().session.project().unwrap().boards().next().unwrap().vias()[0].id;
    let revision = h.state().session.revision();
    let target = h.state().session.project().unwrap().board_target().unwrap().board;
    h.state_mut()
        .run(pcbcraft_engine::board::track::SET_COPPER_LOCKED, &json!({"board":target,"vias":[via],"locked":true,"expected_revision":revision}));
    h.run();

    let copper = pcbcraft_chrome::canvas_scheme::active().copper_front;
    let full_track = pcbcraft_chrome::board::copper_emphasis(copper, Some(true));
    let dim_track = full_track.gamma_multiply(pcbcraft_chrome::board::DEFERRED_PREVIEW_OPACITY);
    let full_clearance = pcbcraft_chrome::canvas_scheme::active().text.gamma_multiply(0.19);
    let dim_clearance = full_clearance.gamma_multiply(pcbcraft_chrome::board::DEFERRED_PREVIEW_OPACITY);
    assert!((76..=90).contains(&dim_track.a()), "deferred tail opacity should sit in ~30-35% (got alpha {})", dim_track.a());

    let start = Point { x_nm: 1_270_000, y_nm: -5_080_000 };
    let goal = Point { x_nm: 7_620_000, y_nm: -5_080_000 };
    h.key_press(Key::X);
    h.run();
    click_route(&mut h, start);
    h.hover_at(at(&h, goal));
    h.run_steps(200);
    let preview = h.state().views.active.board.tracks.preview_route_points().unwrap();
    assert!(preview.len() >= 4, "expected at least 3 previewed sections around the via, got {preview:?}");
    let first_end = preview[1];

    // Without Shift, every previewed section and clearance band renders at full preview visibility.
    for leg in preview.windows(2) {
        let (a, b) = (at(&h, leg[0]), at(&h, leg[1]));
        assert_eq!(painted_segment_color(&h, a, b), Some(full_track));
        assert_eq!(painted_clearance_color(&h, a, b), Some(full_clearance));
    }

    // Hovering the off-canvas status-bar button keeps the draft visible and dims tail sections 2+.
    let button_center = h.get_by_label("Place next section").rect().center();
    h.hover_at(button_center);
    h.run();
    assert_eq!(painted_segment_color(&h, at(&h, preview[0]), at(&h, preview[1])), Some(full_track), "section 1 stays full while hovering button");
    assert_eq!(painted_clearance_color(&h, at(&h, preview[0]), at(&h, preview[1])), Some(full_clearance));
    for leg in preview[1..].windows(2) {
        let (a, b) = (at(&h, leg[0]), at(&h, leg[1]));
        assert_eq!(painted_segment_color(&h, a, b), Some(dim_track), "tail section dims while hovering button");
        assert_eq!(painted_clearance_color(&h, a, b), Some(dim_clearance), "tail clearance dims while hovering button");
    }

    // Returning to the canvas without Shift restores full visibility.
    h.hover_at(at(&h, goal));
    h.run();
    for leg in preview.windows(2) {
        let (a, b) = (at(&h, leg[0]), at(&h, leg[1]));
        assert_eq!(painted_segment_color(&h, a, b), Some(full_track));
    }

    // Holding Shift dims sections 2, 3, ... and their clearance bands while keeping section 1 full.
    h.event(egui::Event::ModifiersChanged(Modifiers::SHIFT));
    h.run();
    assert_eq!(painted_segment_color(&h, at(&h, preview[0]), at(&h, preview[1])), Some(full_track));
    assert_eq!(painted_clearance_color(&h, at(&h, preview[0]), at(&h, preview[1])), Some(full_clearance));
    for leg in preview[1..].windows(2) {
        let (a, b) = (at(&h, leg[0]), at(&h, leg[1]));
        assert_eq!(painted_segment_color(&h, a, b), Some(dim_track));
        assert_eq!(painted_clearance_color(&h, a, b), Some(dim_clearance));
    }

    // Shift + Left Click places ONLY section 1 and keeps routing active; keeping Shift held
    // immediately highlights the new section 1 while dimming the remaining tail.
    click_route_with_modifiers(&mut h, goal, Modifiers::SHIFT);
    h.run_steps(200);
    assert_eq!(h.state().message, None);
    assert!(h.state().views.active.board.tracks.routing());
    assert_eq!(h.state().views.active.board.tracks.fixed_route_points(), Some([start, first_end].as_slice()));
    let next_preview = h.state().views.active.board.tracks.preview_route_points().unwrap();
    assert_eq!(&next_preview[..2], &[start, first_end]);
    assert!(next_preview.len() >= 4, "expected remaining multi-section preview after first click, got {next_preview:?}");
    let second_end = next_preview[2];
    // Fixed segment + new section 1 are full visibility; remaining tail sections are dimmed.
    assert_eq!(painted_segment_color(&h, at(&h, next_preview[0]), at(&h, next_preview[1])), Some(full_track), "fixed segment stays full");
    assert_eq!(painted_segment_color(&h, at(&h, next_preview[1]), at(&h, next_preview[2])), Some(full_track), "promoted section 1 stays full");
    assert_eq!(painted_clearance_color(&h, at(&h, next_preview[1]), at(&h, next_preview[2])), Some(full_clearance));
    for leg in next_preview[2..].windows(2) {
        let (a, b) = (at(&h, leg[0]), at(&h, leg[1]));
        assert_eq!(painted_segment_color(&h, a, b), Some(dim_track), "remaining tail stays dimmed while Shift held");
        assert_eq!(painted_clearance_color(&h, a, b), Some(dim_clearance));
    }

    // A second consecutive Shift + Left Click places ONLY the promoted section 1 (no double-click finish).
    click_route_with_modifiers(&mut h, goal, Modifiers::SHIFT);
    h.run_steps(200);
    assert_eq!(h.state().message, None);
    assert!(h.state().views.active.board.tracks.routing(), "consecutive Shift+Click keeps routing active");
    assert_eq!(h.state().views.active.board.tracks.fixed_route_points(), Some([start, first_end, second_end].as_slice()));

    // Releasing Shift returns to normal all-sections preview and normal all-sections click.
    let final_goal = Point { x_nm: 8_890_000, y_nm: -2_540_000 };
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    h.hover_at(at(&h, final_goal));
    h.run_steps(200);
    let remaining = h.state().views.active.board.tracks.preview_route_points().unwrap();
    assert!(remaining.len() >= 5, "expected remaining multi-section preview to final goal, got {remaining:?}");
    for leg in remaining.windows(2) {
        let (a, b) = (at(&h, leg[0]), at(&h, leg[1]));
        assert_eq!(painted_segment_color(&h, a, b), Some(full_track));
    }
    click_route(&mut h, final_goal);
    assert_eq!(h.state().views.active.board.tracks.fixed_route_points(), Some(remaining.as_slice()));
    assert!(h.state().views.active.board.tracks.routing());

    // Ctrl + Shift + Click disables grid snap while placing only the first previewed section.
    h.key_press(Key::Escape);
    h.run();
    let rect = h.get_by_label("PCB canvas").rect();
    let grid_goal = Point { x_nm: 6_350_000, y_nm: -2_540_000 };
    let off_grid_screen = at(&h, grid_goal) + egui::vec2(5.0, 4.0);
    let camera = &h.state().views.active.camera;
    let spacing = camera.snap_nm();
    let unsnapped = camera.unsnapped(off_grid_screen, rect);
    assert_eq!(camera.snap(off_grid_screen, rect), grid_goal, "pointer sits inside grid snap radius");
    assert_ne!(unsnapped.x_nm % spacing, 0);
    assert_ne!(unsnapped.y_nm % spacing, 0);

    click_route(&mut h, start);
    let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;
    h.event(egui::Event::ModifiersChanged(ctrl_shift));
    h.hover_at(off_grid_screen);
    h.run_steps(200);
    let unsnapped_preview = h.state().views.active.board.tracks.preview_route_points().unwrap();
    assert_eq!(unsnapped_preview.len(), 3, "off-grid diagonal + straight elbow has 2 previewed sections: {unsnapped_preview:?}");
    assert_eq!(unsnapped_preview[2], unsnapped, "Ctrl+Shift preview bypasses the routing grid");
    let off_grid_first = unsnapped_preview[1];
    assert!(
        off_grid_first.x_nm % spacing != 0 || off_grid_first.y_nm % spacing != 0,
        "first section end reflects off-grid target: {off_grid_first:?}"
    );
    assert_eq!(painted_segment_color(&h, at(&h, unsnapped_preview[0]), at(&h, unsnapped_preview[1])), Some(full_track));
    assert_eq!(painted_segment_color(&h, at(&h, unsnapped_preview[1]), at(&h, unsnapped_preview[2])), Some(dim_track));

    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: off_grid_screen, button: egui::PointerButton::Primary, pressed, modifiers: ctrl_shift });
        h.step();
    }
    h.run_steps(200);
    assert_eq!(h.state().message, None);
    assert!(h.state().views.active.board.tracks.routing(), "Ctrl+Shift+Click keeps routing active");
    assert_eq!(
        h.state().views.active.board.tracks.fixed_route_points(),
        Some([start, off_grid_first].as_slice()),
        "Ctrl+Shift+Click places only section 1 at the unsnapped preview vertex"
    );
}

/// Free endpoint clicks control the circular sweep without tangent tails, and one Undo
/// restores the source. Copper-snapped tangent connections are covered by the combined demo.
#[test]
fn circular_guide_canvas_routes_around_hole_and_undoes_once() {
    let source = guide_fixture::session().unwrap();
    let mut h = routable();
    let target = source.project().unwrap().board_target().unwrap();
    let layer = source
        .project()
        .unwrap()
        .board_view(target)
        .unwrap()
        .layers()
        .into_iter()
        .find(|l| l.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper)
        .unwrap()
        .id;
    h.state_mut().session.open_snapshot(source.snapshot().unwrap());
    // This fixture replaces the project directly; capture its new board/layer identities
    // as the normal open workflow does, rather than retaining the previous test board.
    h.state_mut().views.active.board.target = Some(target);
    h.state_mut().views.active.board.active_layer = Some(layer.to_string());
    h.run();
    h.query_all_by_label("Fit board").next().unwrap().click();
    h.run();
    h.state_mut().views.active.camera.center_on(Point { x_nm: 20_000_000, y_nm: 20_000_000 });
    h.state_mut().start_circle_route();
    h.run();
    assert!(h.state().views.active.board.tracks.radius.guided);
    #[cfg(feature = "performance-harness")]
    capture_circular_guide(&mut h, "settings");
    click(&mut h, "Close");
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    click_route(&mut h, Point { x_nm: 23_000_000, y_nm: 20_000_000 });
    click_route(&mut h, Point { x_nm: 10_000_000, y_nm: 20_000_000 });
    #[cfg(feature = "performance-harness")]
    {
        let end = at(&h, Point { x_nm: 30_000_000, y_nm: 20_000_000 });
        h.hover_at(end);
        h.run_steps(100);
        capture_circular_guide(&mut h, "preview");
    }
    click_route(&mut h, Point { x_nm: 30_000_000, y_nm: 20_000_000 });
    h.run_steps(120);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    assert_eq!(board.arc_tracks().len(), 1);
    assert!(board.tracks().is_empty(), "free-pointer gestures do not create tangent tails");
    assert_eq!(board.arc_tracks()[0].center, Point { x_nm: 20_000_000, y_nm: 20_000_000 });
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
}

/// Ordinary regression builds do not enable egui_kittest's wgpu renderer or write captures.
/// Reject the optional capture request explicitly; screenshots need a dedicated renderer-enabled
/// diagnostic harness, which is compatible with the v0.61.0 rendering dependencies.
#[cfg(feature = "performance-harness")]
fn capture_circular_guide(_h: &mut Harness<'_, PcbApp>, stage: &str) {
    assert!(std::env::var_os("PCBCRAFT_GUIDE_CAPTURE_DIR").is_none(), "guide capture {stage} needs a dedicated renderer-enabled diagnostic harness");
}

/// One real canvas project exercises both the circular perimeter and the internal hole.
#[test]
fn circular_board_demo_routes_the_edge_and_the_hole() {
    let source = guide_fixture::demo().unwrap();
    let mut h = routable();
    let target = source.project().unwrap().board_target().unwrap();
    let layer = source
        .project()
        .unwrap()
        .board_view(target)
        .unwrap()
        .layers()
        .into_iter()
        .find(|l| l.purpose == engine::board::setup::LayerPurpose::Copper && l.side == Some(engine::board::setup::Side::Front))
        .unwrap()
        .id;
    h.state_mut().session.open_snapshot(source.snapshot().unwrap());
    h.state_mut().views.active.board.target = Some(target);
    h.state_mut().views.active.board.active_layer = Some(layer.to_string());
    h.run();
    h.query_all_by_label("Fit board").next().unwrap().click();
    h.run();
    h.state_mut().start_circle_route();
    h.run();
    h.state_mut().views.active.board.tracks.width_nm = 250_000;
    click(&mut h, "Close");
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click_route(&mut h, Point { x_nm: 52_000_000, y_nm: 14_000_000 });
    click_route(&mut h, Point { x_nm: -7_500_000, y_nm: 14_000_000 });
    #[cfg(feature = "performance-harness")]
    {
        let pos = at(&h, Point { x_nm: 22_000_000, y_nm: -15_500_000 });
        h.hover_at(pos);
        h.run_steps(100);
        capture_circular_guide(&mut h, "outer-preview");
    }
    click_route(&mut h, Point { x_nm: 22_000_000, y_nm: -15_500_000 });
    h.run_steps(120);
    assert_eq!(h.state().message, None);
    let view = h.state().session.project().unwrap().board_view(target).unwrap();
    assert_eq!(view.arc_tracks().len(), 1);
    assert_eq!(view.arc_tracks()[0].center, Point { x_nm: 22_000_000, y_nm: 14_000_000 });
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
    h.state_mut().start_circle_route();
    h.run();
    click(&mut h, "Close");
    click_route(&mut h, Point { x_nm: 23_000_000, y_nm: 20_000_000 });
    click_route(&mut h, Point { x_nm: 10_000_000, y_nm: 20_000_000 });
    #[cfg(feature = "performance-harness")]
    {
        let pos = at(&h, Point { x_nm: 30_000_000, y_nm: 20_000_000 });
        h.hover_at(pos);
        h.run_steps(100);
        capture_circular_guide(&mut h, "hole-preview");
    }
    click_route(&mut h, Point { x_nm: 30_000_000, y_nm: 20_000_000 });
    h.run_steps(120);
    assert_eq!(h.state().message, None);
    let view = h.state().session.project().unwrap().board_view(target).unwrap();
    assert_eq!(view.arc_tracks().len(), 1);
    assert_eq!(view.arc_tracks()[0].center, Point { x_nm: 20_000_000, y_nm: 20_000_000 });
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn automatic_review_waits_for_a_picked_circle_before_the_first_endpoint() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = manufacturing::pending_canvas_export();
    let board = h.state().views.active.id();
    // Curved drawings cannot be exported yet. Add a circular cutout after queueing the ZIP.
    let layer = layer_named(&h, "Board Outline");
    let revision = h.state().session.revision();
    let center = Point { x_nm: 20_000_000, y_nm: 20_000_000 };
    h.state_mut().run(
        engine::ADD_DRAWING,
        &json!({"layer":layer,"expected_revision":revision,"closed":true,"stroke_nm":100_000,
            "points":[{"x_nm":17_000_000,"y_nm":20_000_000},{"x_nm":23_000_000,"y_nm":20_000_000}],
            "arcs":[{"edge":0,"center":center,"direction":"clockwise"},{"edge":1,"center":center,"direction":"clockwise"}]}),
    );
    h.run();
    assert_eq!(h.state().session.revision(), revision + 1);
    click_tab(&mut h, "Layout");
    h.query_all_by_label("Fit board").next().unwrap().click();
    h.run();
    h.state_mut().start_circle_route();
    h.run();
    click(&mut h, "Close");
    assert!(!h.state().views.active.board.tracks.has_pending_edit());
    click_route(&mut h, Point { x_nm: 23_000_000, y_nm: 20_000_000 });
    manufacturing::finish_canvas_export(&mut h, dir.path());
    assert!(h.state().views.active.board.tracks.has_pending_edit());
    h.key_press(Key::Escape);
    manufacturing::assert_canvas_review(&mut h, board);
}

/// Free clicks place concentric copper and continue from its endpoint without another
/// source-selection gesture or a return to the settings/pickup stage.
#[test]
fn circular_board_free_pointer_continues_after_placement() {
    let source = guide_fixture::demo().unwrap();
    let mut h = routable();
    let target = source.project().unwrap().board_target().unwrap();
    let layer = source
        .project()
        .unwrap()
        .board_view(target)
        .unwrap()
        .layers()
        .into_iter()
        .find(|l| l.purpose == engine::board::setup::LayerPurpose::Copper && l.side == Some(engine::board::setup::Side::Front))
        .unwrap()
        .id;
    h.state_mut().session.open_snapshot(source.snapshot().unwrap());
    h.state_mut().views.active.board.target = Some(target);
    h.state_mut().views.active.board.active_layer = Some(layer.to_string());
    h.run();
    h.query_all_by_label("Fit board").next().unwrap().click();
    h.run();
    h.state_mut().start_circle_route();
    h.run();
    h.state_mut().views.active.board.tracks.width_nm = 250_000;
    click(&mut h, "Close");
    click_route(&mut h, Point { x_nm: 52_000_000, y_nm: 14_000_000 });
    click_route(&mut h, Point { x_nm: -7_500_000, y_nm: 14_000_000 });
    click_route(&mut h, Point { x_nm: 2_000_000, y_nm: -10_000_000 });
    h.run_steps(120);
    assert_eq!(h.state().message, None);
    let view = h.state().session.project().unwrap().board_view(target).unwrap();
    assert_eq!(view.arc_tracks().len(), 1);
    let end = view.arc_tracks()[0].end;
    assert_eq!(view.tracks().len(), 5, "one entry lead, no free-pointer exit tail");
    click_route(&mut h, Point { x_nm: 15_000_000, y_nm: -10_000_000 });
    h.run_steps(120);
    assert_eq!(h.state().message, None);
    let view = h.state().session.project().unwrap().board_view(target).unwrap();
    assert_eq!(view.arc_tracks().len(), 2);
    assert!(view.arc_tracks().iter().any(|a| a.start == end));
    assert_eq!(view.tracks().len(), 5);
    // A genuinely new free pickup also projects onto the guide instead of asking
    // for an impossible tangent from the inside of its offset radius.
    h.state_mut().start_circle_route();
    h.run();
    click(&mut h, "Close");
    click_route(&mut h, Point { x_nm: 52_000_000, y_nm: 14_000_000 });
    click_route(&mut h, Point { x_nm: 40_000_000, y_nm: 30_000_000 });
    click_route(&mut h, Point { x_nm: 35_000_000, y_nm: 35_000_000 });
    h.run_steps(120);
    assert_eq!(h.state().message, None);
    let view = h.state().session.project().unwrap().board_view(target).unwrap();
    assert_eq!(view.arc_tracks().len(), 3);
    assert_eq!(view.tracks().len(), 5);
}

/// Switch shape inside one routing gesture: preserve the normal prefix, validate its
/// approach, place a curve, then resume normally using both the shortcut and context menu.
#[test]
fn circular_board_dynamic_mode_preserves_the_route() {
    for (theme, shortcut) in [(crate::ThemeChoice::Dark, true), (crate::ThemeChoice::Light, false)] {
        let source = guide_fixture::demo().unwrap();
        let mut h = routable();
        let target = source.project().unwrap().board_target().unwrap();
        let layer = source
            .project()
            .unwrap()
            .board_view(target)
            .unwrap()
            .layers()
            .into_iter()
            .find(|l| l.purpose == engine::board::setup::LayerPurpose::Copper && l.side == Some(engine::board::setup::Side::Front))
            .unwrap()
            .id;
        h.state_mut().session.open_snapshot(source.snapshot().unwrap());
        h.state_mut().views.active.board.target = Some(target);
        h.state_mut().views.active.board.active_layer = Some(layer.to_string());
        h.state_mut().preferences.theme = theme;
        h.run();
        h.query_all_by_label("Fit board").next().unwrap().click();
        h.run();
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        h.key_press(Key::X);
        h.run();
        h.state_mut().views.active.board.tracks.width_nm = 250_000;
        click_route(&mut h, Point { x_nm: 0, y_nm: 8_000_000 });
        click_route(&mut h, Point { x_nm: 4_000_000, y_nm: 8_000_000 });
        h.run_steps(120);
        let prefix = h.state().views.active.board.tracks.fixed_route_points().unwrap().to_vec();
        assert!(prefix.len() >= 2);
        right_click_route(&mut h, Point { x_nm: 6_000_000, y_nm: 8_000_000 });
        #[cfg(feature = "performance-harness")]
        {
            capture_circular_guide(&mut h, "normal-route-menu");
            assert_eq!(h.state().preferences.theme, theme);
        }
        click(&mut h, "Follow circle");
        assert!(h.state().views.active.board.tracks.radius.guided);
        assert_eq!(h.state().views.active.board.tracks.fixed_route_points(), Some(prefix.as_slice()));
        assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
        h.key_press(Key::X);
        h.run();
        assert_eq!(h.state().views.active.board.tracks.fixed_route_points(), Some(prefix.as_slice()));
        h.state_mut().start_circle_route();
        h.run();
        click_route(&mut h, Point { x_nm: 52_000_000, y_nm: 14_000_000 });
        h.key_press(Key::Escape);
        h.run();
        h.key_press(Key::Escape);
        h.run();
        assert!(h.state().views.active.board.tracks.tool);
        assert_eq!(h.state().views.active.board.tracks.fixed_route_points(), Some(prefix.as_slice()));
        assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
        h.state_mut().start_circle_route();
        h.run();
        click_route(&mut h, Point { x_nm: 52_000_000, y_nm: 14_000_000 });
        #[cfg(feature = "performance-harness")]
        {
            let pos = at(&h, Point { x_nm: 2_000_000, y_nm: -10_000_000 });
            h.hover_at(pos);
            h.run_steps(100);
            capture_circular_guide(&mut h, "dynamic-approach");
        }
        click_route(&mut h, Point { x_nm: 2_000_000, y_nm: -10_000_000 });
        h.run_steps(120);
        assert_eq!(h.state().message, None);
        assert!(h.state().views.active.board.tracks.fixed_route_points().is_none());
        let approach = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        #[cfg(feature = "performance-harness")]
        {
            let pos = at(&h, Point { x_nm: 15_000_000, y_nm: -10_000_000 });
            h.hover_at(pos);
            h.run_steps(100);
            capture_circular_guide(&mut h, "dynamic-curve");
        }
        click_route(&mut h, Point { x_nm: 15_000_000, y_nm: -10_000_000 });
        h.run_steps(120);
        assert_eq!(h.state().message, None);
        let view = h.state().session.project().unwrap().board_view(target).unwrap();
        assert_eq!(view.arc_tracks().len(), 1);
        let end = view.arc_tracks()[0].end;
        if shortcut {
            h.key_press(Key::X);
            h.run();
        } else {
            right_click_route(&mut h, end);
            #[cfg(feature = "performance-harness")]
            capture_circular_guide(&mut h, "circle-route-menu");
            click(&mut h, "Route normally");
        }
        assert!(h.state().views.active.board.tracks.tool);
        assert_eq!(h.state().views.active.board.tracks.fixed_route_points(), Some([end].as_slice()));
        click_route(&mut h, Point { x_nm: 16_000_000, y_nm: -5_000_000 });
        h.key_press(Key::Enter);
        h.run_steps(120);
        assert_eq!(h.state().message, None);
        let view = h.state().session.project().unwrap().board_view(target).unwrap();
        assert_eq!(view.arc_tracks().len(), 1);
        assert!(view.tracks().iter().any(|t| t.start == end || t.end == end));
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        assert_eq!(approach, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
    }
}

/// Alt pickup defaults on, can be disabled, does not consume Ctrl free positioning, and publishes nothing
/// merely by hovering or releasing. Accepted clicks still use the normal route workers.
#[test]
fn circular_board_alt_pickup_is_optional_and_returns_to_normal() {
    let source = guide_fixture::demo().unwrap();
    let mut h = routable();
    let target = source.project().unwrap().board_target().unwrap();
    let view = source.project().unwrap().board_view(target).unwrap();
    let layer = view
        .layers()
        .into_iter()
        .find(|l| l.purpose == engine::board::setup::LayerPurpose::Copper && l.side == Some(engine::board::setup::Side::Front))
        .unwrap()
        .id;
    h.state_mut().session.open_snapshot(source.snapshot().unwrap());
    h.state_mut().views.active.board.target = Some(target);
    h.state_mut().views.active.board.active_layer = Some(layer.to_string());
    h.run();
    h.query_all_by_label("Fit board").next().unwrap().click();
    h.run();
    h.key_press(Key::X);
    h.run();
    h.state_mut().views.active.board.tracks.width_nm = 250_000;
    click_route(&mut h, Point { x_nm: 0, y_nm: 8_000_000 });
    click_route(&mut h, Point { x_nm: 4_000_000, y_nm: 8_000_000 });
    h.run_steps(100);
    let prefix = h.state().views.active.board.tracks.fixed_route_points().unwrap().to_vec();
    let head = *prefix.last().unwrap();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let alt = Modifiers { alt: true, ..Modifiers::NONE };
    let edge = Point { x_nm: 52_000_000, y_nm: 14_000_000 };
    circular_hover_modifiers(&mut h, edge, alt);
    assert!(h.state().views.active.board.tracks.radius.active, "Alt following works without opting in");
    circular_hover_modifiers(&mut h, edge, Modifiers::NONE);
    assert_eq!(h.state().views.active.board.tracks.fixed_route_points(), Some(prefix.as_slice()));
    h.state_mut().views.active.board.router_settings_open = true;
    h.run();
    click(&mut h, "Follow circles with Alt");
    h.state_mut().views.active.board.router_settings_open = false;
    h.run();
    circular_hover_modifiers(&mut h, edge, alt);
    assert!(!h.state().views.active.board.tracks.radius.active, "the opt-out disables pickup");
    circular_hover_modifiers(&mut h, edge, Modifiers::NONE);
    h.state_mut().views.active.board.router_settings_open = true;
    h.run();
    click(&mut h, "Follow circles with Alt");
    #[cfg(feature = "performance-harness")]
    capture_circular_guide(&mut h, "alt-setting");
    h.state_mut().views.active.board.router_settings_open = false;
    h.run();
    circular_hover_modifiers(&mut h, edge, Modifiers { ctrl: true, alt: true, ..Modifiers::NONE });
    assert!(!h.state().views.active.board.tracks.radius.active);
    circular_hover_modifiers(&mut h, edge, alt);
    assert!(h.state().views.active.board.tracks.radius.active);
    assert!(!h.state().views.active.board.tracks.radius.approaching(), "Alt starts the arc at the existing head without a separate entry click");
    // Alt with the wheel still changes the corner radius, not the zoom.
    let zoom = h.state().views.active.camera.zoom();
    for (delta, rounds) in [(1., true), (-1., false)] {
        h.event(egui::Event::MouseWheel {
            source: egui::MouseWheelSource::Unknown,
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0., delta),
            phase: egui::TouchPhase::Move,
            modifiers: alt,
        });
        h.run();
        assert_eq!(h.state().views.active.board.tracks.corner_radius.requested().is_some(), rounds);
    }
    assert_eq!(h.state().views.active.camera.zoom(), zoom);
    assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
    circular_hover_modifiers(&mut h, Point { x_nm: 2_000_000, y_nm: -10_000_000 }, Modifiers::NONE);
    assert!(h.state().views.active.board.tracks.tool);
    assert_eq!(h.state().views.active.board.tracks.fixed_route_points(), Some(prefix.as_slice()));
    circular_hover_modifiers(&mut h, Point { x_nm: 10_000_000, y_nm: 0 }, alt);
    #[cfg(feature = "performance-harness")]
    capture_circular_guide(&mut h, "offset-preview");
    h.state_mut().views.active.board.tracks.width_nm = 500_000;
    click_route_with_modifiers(&mut h, Point { x_nm: 12_000_000, y_nm: -6_000_000 }, alt);
    h.run_steps(160);
    assert_eq!(h.state().message, None);
    let view = h.state().session.project().unwrap().board_view(target).unwrap();
    assert_eq!(view.arc_tracks().len(), 1);
    let arc = view.arc_tracks()[0].clone();
    assert_eq!(arc.start, head);
    assert_eq!(arc.center, Point { x_nm: 22_000_000, y_nm: 14_000_000 });
    assert_eq!(view.tracks().len(), 4 + prefix.len() - 1, "one atomic prefix, no radial pull-in lead");
    let placed = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    circular_hover_modifiers(&mut h, arc.end, Modifiers::NONE);
    assert_eq!(h.state().views.active.board.tracks.fixed_route_points(), Some([arc.end].as_slice()));
    assert_eq!(placed, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap(), "the prefix and arc undo together");
    // Ordinary completed routes also retain a revision-scoped endpoint for later Alt pickup.
    h.key_press(Key::X);
    h.run();
    click_route(&mut h, Point { x_nm: 26_000_000, y_nm: 30_000_000 });
    click_route(&mut h, Point { x_nm: 30_000_000, y_nm: 30_000_000 });
    h.key_press(Key::Enter);
    h.run_steps(100);
    assert_eq!(h.state().message, None);
    assert!(h.state().views.active.board.tracks.fixed_route_points().is_none());
    let finished = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    circular_hover_modifiers(&mut h, Point { x_nm: 38_000_000, y_nm: 20_000_000 }, alt);
    assert!(h.state().views.active.board.tracks.radius.active, "Alt works after finishing a segment");
    click_route_with_modifiers(&mut h, Point { x_nm: 44_000_000, y_nm: 20_000_000 }, alt);
    h.run_steps(160);
    assert_eq!(h.state().message, None);
    let view = h.state().session.project().unwrap().board_view(target).unwrap();
    assert_eq!(view.arc_tracks().len(), 1);
    assert_eq!(view.arc_tracks()[0].center, Point { x_nm: 35_000_000, y_nm: 20_000_000 });
    assert!(view.arc_tracks()[0].start.y_nm >= 29_000_000, "graphic guide stays outside and preserves the finished route offset");
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(finished, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
}

fn circular_hover_modifiers(h: &mut Harness<'_, PcbApp>, point: Point, modifiers: Modifiers) {
    h.event(egui::Event::ModifiersChanged(modifiers));
    let pos = at(h, point);
    h.hover_at(pos);
    h.run_steps(100);
}

/// Clearing the displayed error with Escape cannot restore an older valid radius while
/// the panel is closed. The same gesture remains usable once a valid value is entered.
#[test]
fn radius_closed_panel_rechecks_text_after_escape() {
    let mut h = routable();
    h.state_mut().start_radius_route();
    h.run();
    click(&mut h, "Centerline radius");
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.get_by_label("Centerline radius").type_text("0 mm");
    h.run();
    click(&mut h, "Close");
    h.state_mut().views.active.camera.center_on(Point { x_nm: 3_810_000, y_nm: -5_080_000 });
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click_route(&mut h, Point { x_nm: 1_270_000, y_nm: -7_620_000 });
    click_route(&mut h, Point { x_nm: 2_540_000, y_nm: -7_620_000 });
    h.key_press(Key::Escape);
    h.run();
    assert!(h.state().views.active.board.tracks.radius.active);

    click_route(&mut h, Point { x_nm: 2_540_000, y_nm: -7_620_000 });
    click_route(&mut h, Point { x_nm: 3_810_000, y_nm: -5_080_000 });
    h.run_steps(100);
    assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
    assert!(h.state().views.active.board.tracks.radius.active);
    assert!(h.state().message.as_deref().is_some_and(|m| m.contains("positive radius")));
    h.state_mut().views.active.board.router_settings_open = true;
    h.run();
    click(&mut h, "Centerline radius");
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.get_by_label("Centerline radius").type_text("2.54 mm");
    h.run();
    click(&mut h, "Close");
    click_route(&mut h, Point { x_nm: 3_810_000, y_nm: -5_080_000 });
    h.run_steps(100);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().arc_tracks().len(), 1);
}

/// An unrelated property publication cannot adopt the arc endpoint being hovered. A radius
/// tool request during that publication must also leave the accepted property edit intact.
#[test]
fn circular_hover_does_not_advance_after_property_publication() {
    let source = guide_fixture::demo().unwrap();
    let target = source.project().unwrap().board_target().unwrap();
    let board = source.project().unwrap().board_view(target).unwrap();
    let layer = board
        .layers()
        .into_iter()
        .find(|l| l.purpose == engine::board::setup::LayerPurpose::Copper && l.side == Some(engine::board::setup::Side::Front))
        .unwrap()
        .id;
    let track = board.tracks()[0].id;
    let mut h = routable();
    h.state_mut().session.open_snapshot(source.snapshot().unwrap());
    h.state_mut().views.active.board.target = Some(target);
    h.state_mut().views.active.board.active_layer = Some(layer.to_string());
    h.run();
    h.query_all_by_label("Fit board").next().unwrap().click();
    h.run();
    h.state_mut().start_circle_route();
    h.run();
    click(&mut h, "Close");
    click_route(&mut h, Point { x_nm: 23_000_000, y_nm: 20_000_000 });
    click_route(&mut h, Point { x_nm: 10_000_000, y_nm: 20_000_000 });
    let end = at(&h, Point { x_nm: 30_000_000, y_nm: 20_000_000 });
    h.hover_at(end);
    h.run_steps(100);
    for (text, visible) in [("invalid", false), ("0.5 mm", true)] {
        h.state_mut().views.active.board.router_settings_open = true;
        h.run();
        click(&mut h, "Guide clearance");
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.get_by_label("Guide clearance").type_text(text);
        h.run();
        click(&mut h, "Close");
        h.hover_at(end);
        h.run_steps(100);
        let curve = h.output().shapes.iter().any(|shape| {
            matches!(&shape.shape,
            egui::Shape::Path(path) if path.points.len() > 2 && path.stroke.color == egui::epaint::ColorMode::Solid(pcbcraft_chrome::board::copper_color(Some(true))))
        });
        assert_eq!(curve, visible, "invalid clearance clears the previous curve and valid clearance rebuilds it");
    }
    let input = h.state().views.active.input(&h.state().session).unwrap();
    h.state_mut().prepare_canvas_copper(crate::board_drawing::Command::new(
        input,
        engine::SET_TRACK_WIDTH,
        json!({"tracks":[track],"width_nm":300_000,"expected_revision":input.revision}),
    ));
    assert!(h.state().views.active.board.tracks.committing());
    h.state_mut().start_radius_route();
    assert!(h.state().views.active.board.tracks.radius.guided);
    assert!(h.state().views.active.board.tracks.committing());
    h.run_steps(120);
    assert_eq!(h.state().message, None);
    assert!(!h.state().views.active.board.tracks.radius.active);
    let board = h.state().session.project().unwrap().board_view(target).unwrap();
    assert!(board.arc_tracks().is_empty());
    assert_eq!(board.tracks().iter().find(|t| t.id == track).unwrap().width_nm, 300_000);
    assert!(h.state().views.active.board.tracks.remembered_route_head().is_none());
    h.state_mut().start_route();
    assert!(h.state().views.active.board.tracks.fixed_route_points().is_none());
}

/// A later placement on the opposite face must not steal clicks through a BGA body.
#[test]
fn overlapping_footprints_follow_active_side() {
    let mut h = routable();
    let ids: Vec<_> = h.state().session.project().unwrap().boards().next().unwrap().footprints().map(|f| f.id).collect();
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::SET_FOOTPRINT_TRANSFORM,
        &json!({"footprint":ids[1],"x_nm":0,"y_nm":0,"rotation":0,"side":"back","expected_revision":revision}),
    );
    assert_eq!(h.state().message, None);
    h.run();
    let center = at(&h, Point { x_nm: 0, y_nm: 0 });
    click_canvas_at(&mut h, center);
    h.hover_at(center);
    h.run();
    h.key_press_modifiers(Modifiers::SHIFT, Key::Space);
    h.run();
    assert_eq!(h.state().views.active.board.selection, BTreeSet::from([ids[1].clone()]));
    h.key_press(Key::M);
    h.run();
    let target = Point { x_nm: 5_080_000, y_nm: 0 };
    let destination = at(&h, target);
    h.hover_at(destination);
    h.run();
    click_canvas_at(&mut h, destination);
    let origins = footprint_origins(&h);
    assert!(origins.contains(&(ids[0].clone(), Point { x_nm: 0, y_nm: 0 })));
    assert!(origins.contains(&(ids[1].clone(), target)), "{origins:?}");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    h.key_press(Key::Escape);
    h.run();
    for (name, expected) in [("Top", 0), ("Bottom", 1), ("Top", 0)] {
        let layer = layer_named(&h, name);
        h.state_mut().views.active.board.set_layer(&layer, true, None);
        h.run();
        let center = at(&h, Point { x_nm: 0, y_nm: 0 });
        click_canvas_at(&mut h, center);
        assert!(h.state().views.active.board.selection.contains(&ids[expected]), "{name}: {:?}", h.state().views.active.board.selection);
        h.key_press(Key::Escape);
        h.run();
    }
}

/// Flipping the second resistor puts its opposite terminal under the first.
#[test]
fn backtick_probes_the_active_side_of_overlapping_pads() {
    let mut h = routable_two_nets();
    let ids: Vec<_> = h.state().session.project().unwrap().boards().next().unwrap().footprints().map(|f| f.id).collect();
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::SET_FOOTPRINT_TRANSFORM,
        &json!({"footprint":ids[1],"x_nm":0,"y_nm":0,"rotation":0,"side":"back","expected_revision":revision}),
    );
    assert_eq!(h.state().message, None);
    let pad = |index: usize| {
        let board = h.state().session.project().unwrap().boards().next().unwrap();
        let part = board.footprints().find(|f| f.id == ids[index]).unwrap();
        let left = part.pads.iter().min_by_key(|p| p.center.x_nm).unwrap();
        (left.center, left.net.clone().unwrap())
    };
    let (point, top) = pad(0);
    let (other, bottom) = pad(1);
    assert_eq!(point, other);
    assert_ne!(top, bottom);
    for (layer, expected) in [("Top", top), ("Bottom", bottom)] {
        let id = layer_named(&h, layer);
        h.state_mut().views.active.board.set_layer(&id, true, None);
        h.run();
        h.hover_at(at(&h, point));
        h.run();
        h.key_press(Key::Backtick);
        h.run();
        assert_eq!(highlighted_net(&h), Some(expected.as_str()), "{layer}");
    }
}

/// Editing copper keeps a visual path through the pad without changing normal copper order.
#[test]
fn selected_track_guide_crosses_pad() {
    let mut h = routable();
    let from = airwires(&h)[0].from.position;
    let to = Point { x_nm: from.x_nm + 2_540_000, y_nm: from.y_nm };
    let id = add_track(&mut h, from, to);
    let scheme = pcbcraft_chrome::canvas_scheme::active();
    let guide = |h: &Harness<'_, PcbApp>| {
        let pad = at(h, from);
        h.output().shapes.iter().position(|s|matches!(&s.shape, egui::Shape::LineSegment{points,stroke} if stroke.color == scheme.selection && points[0].distance(pad)<0.001 && points[1].distance(at(h,to))<0.001))
    };
    assert!(guide(&h).is_none());
    h.state_mut().views.active.board.tracks.selected.insert(id);
    h.run();
    let pad = at(&h, from);
    let land = h
        .output()
        .shapes
        .iter()
        .position(
            |s| matches!(&s.shape,egui::Shape::Path(path) if path.fill==scheme.copper_front && egui::Rect::from_points(&path.points).contains(pad)),
        )
        .unwrap();
    assert!(guide(&h).unwrap() > land);
}

/// A bottom track crossing a front silkscreen stroke must remain visible above it.
#[test]
fn opposite_silk_precedes_active_track() {
    let mut h = routable();
    let bottom = layer_named(&h, "Bottom");
    let revision = h.state().session.revision();
    let path = [Point { x_nm: 0, y_nm: -1_270_000 }, Point { x_nm: 0, y_nm: 1_270_000 }];
    h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":bottom,"width_nm":250_000,"points":path,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.state_mut().views.active.board.set_layer(&bottom, true, None);
    h.run();
    let order = |from: Point, to: Point| {
        let ends = [at(&h, from), at(&h, to)];
        h.output()
            .shapes
            .iter()
            .position(
                |s| matches!(&s.shape,egui::Shape::LineSegment{points,..} if points[0].distance(ends[0])<0.01 && points[1].distance(ends[1])<0.01),
            )
            .unwrap()
    };
    let silk = order(Point { x_nm: -400_000, y_nm: 650_000 }, Point { x_nm: 400_000, y_nm: 650_000 });
    assert!(silk < order(path[0], path[1]));
}

/// A named Browser search narrows the actual placement choices without editing the design.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn render_workspace_finds_placed_components() {
    use super::assembly_export::{command, live_click};
    let mut h = routable_connected("resistor-0402", 10_160_000, &["1"], 4);
    let ctx = h.ctx.clone();
    let revision = h.state().session.revision();
    let layout = h.state().views.active.id();
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    let layer = board.layers().into_iter().find(|l| l.purpose == engine::board::setup::LayerPurpose::Outline).unwrap().id;
    let fp = board.footprints().find(|f| f.reference == "R2").unwrap();
    let id = fp.id;
    let points = [(-5_000_000, -5_000_000), (20_000_000, -5_000_000), (20_000_000, 5_000_000), (-5_000_000, 5_000_000)]
        .map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    h.state_mut()
        .session
        .apply(engine::ADD_DRAWING, &json!({"layer":layer,"points":points,"closed":true,"stroke_nm":250_000,"expected_revision":revision}))
        .unwrap();
    let revision = h.state().session.revision();
    h.state_mut().place_render(&ctx, pcbcraft_chrome::workspace::Placement::Beside).unwrap();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    crate::render_workspace::wait_for_preview(&mut h);
    h.run_steps(3);
    live_click(&mut h, "render:components");
    live_click(&mut h, "field:Search 3D components");
    h.get_by_label("Search 3D components").type_text("r2");
    h.run();
    let results = command(&mut h, "ui.handles", json!({"window":0,"prefix":"render:component:"})).unwrap();
    let handle = format!("render:component:{id}");
    assert_eq!(results["handles"].as_array().unwrap().len(), 1, "{results}");
    assert_eq!(results["handles"][0]["name"], handle);
    live_click(&mut h, &handle);
    assert_eq!(h.state().views.view(layout).unwrap().board.selection, BTreeSet::from([id]));
    assert_eq!(h.state().session.revision(), revision);
}

/// A route started in Shove mode keeps its 3 fixed segments and displaced track after switching
/// mid-route to Walkaround from the route context menu, commits atomically, and undoes cleanly.
#[test]
fn push_mode_route_switched_to_walkaround_after_three_segments_keeps_prefix_and_commits() {
    let mut h = routable();
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let layer = layer_named(&h, "Top");
    let rev = h.state().session.revision();
    // Place an unlocked obstacle track across the shove path in open canvas space.
    let rail_pts = [p(-2_000_000, -7_620_000), p(12_000_000, -7_620_000)];
    h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer": layer, "width_nm": 250_000, "points": rail_pts, "expected_revision": rev}));
    h.run();
    assert_eq!(h.state().message, None);
    let rail = tracks(&h).into_iter().find(|t| t.start == rail_pts[0] && t.end == rail_pts[1]).unwrap();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();

    let v0 = p(1_270_000, -6_350_000);
    let v1 = p(2_540_000, -6_350_000);
    let v2 = p(5_080_000, -7_620_000);
    let v3 = p(7_620_000, -7_620_000);
    let v4 = p(10_160_000, -6_350_000);

    h.key_press(Key::X);
    h.run();
    right_click_route(&mut h, v0);
    click(&mut h, "Shove tracks");
    click_route(&mut h, v0);
    for vertex in [v1, v2, v3] {
        h.hover_at(at(&h, vertex));
        h.run_steps(200);
        click_route(&mut h, vertex);
        h.run_steps(200);
    }
    let prefix = h.state().views.active.board.tracks.fixed_route_points().unwrap().to_vec();
    assert!(prefix.len() >= 4, "expected at least 3 fixed segments before switching mode: {prefix:?}");
    let shoved = h.state().views.active.board.tracks.displacements().0.to_vec();
    assert!(shoved.iter().any(|r| r.track == rail.id), "shove prefix should displace obstacle track: {shoved:?}");

    // Switch mid-route to Walkaround via the route context menu.
    right_click_route(&mut h, v3);
    click(&mut h, "Walk around obstacles");
    h.run();
    assert_eq!(
        h.state().views.active.board.tracks.fixed_route_points().unwrap(),
        prefix.as_slice(),
        "switching mode mid-route must preserve the fixed prefix"
    );
    assert_eq!(
        h.state().views.active.board.tracks.displacements().0,
        shoved.as_slice(),
        "switching mode mid-route must keep already-adopted displacements"
    );

    // Finish a 4th leg in Walkaround mode and commit in one undo step.
    h.hover_at(at(&h, v4));
    h.run_steps(200);
    click_route(&mut h, v4);
    h.key_press(Key::Enter);
    h.run_steps(200);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    let after = tracks(&h);
    assert_ne!(after.iter().find(|t| t.id == rail.id).unwrap(), &rail, "displaced neighbor must be published");

    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Undoing a shoved leg after switching to Walkaround rolls back that leg's displacement so
/// untouched neighbor copper is not moved on Finish.
#[test]
fn shove_to_walkaround_backspace_rolls_back_undone_displacement() {
    let mut h = routable();
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let layer = layer_named(&h, "Top");
    let rev = h.state().session.revision();
    let rail_pts = [p(-2_000_000, -7_620_000), p(12_000_000, -7_620_000)];
    h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer": layer, "width_nm": 250_000, "points": rail_pts, "expected_revision": rev}));
    h.run();
    assert_eq!(h.state().message, None);
    let rail = tracks(&h).into_iter().find(|t| t.start == rail_pts[0] && t.end == rail_pts[1]).unwrap();
    let revision = h.state().session.revision();

    let v0 = p(1_270_000, -6_350_000);
    let v1 = p(2_540_000, -6_350_000);
    let v2 = p(5_080_000, -7_620_000);

    h.key_press(Key::X);
    h.run();
    right_click_route(&mut h, v0);
    click(&mut h, "Shove tracks");
    click_route(&mut h, v0);
    // Leg 1 is clear of the obstacle rail.
    h.hover_at(at(&h, v1));
    h.run_steps(200);
    click_route(&mut h, v1);
    h.run_steps(200);
    assert!(h.state().views.active.board.tracks.displacements().0.is_empty(), "leg 1 should not displace the rail");
    let len_after_leg1 = h.state().views.active.board.tracks.fixed_route_points().unwrap().len();

    // Leg 2 shoves the obstacle rail.
    h.hover_at(at(&h, v2));
    h.run_steps(200);
    click_route(&mut h, v2);
    h.run_steps(200);
    assert!(h.state().views.active.board.tracks.displacements().0.iter().any(|r| r.track == rail.id), "leg 2 should displace the obstacle rail");

    // Switch to Walkaround, Backspace all vertices back to leg 1, and Finish.
    right_click_route(&mut h, v2);
    click(&mut h, "Walk around obstacles");
    h.run();
    while h.state().views.active.board.tracks.fixed_route_points().unwrap().len() > len_after_leg1 {
        h.key_press(Key::Backspace);
        h.run();
    }
    assert!(h.state().views.active.board.tracks.displacements().0.is_empty(), "rolling back to leg 1 must drop the undone leg's displacement");
    h.key_press(Key::Enter);
    h.run_steps(200);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(tracks(&h).iter().find(|t| t.id == rail.id).unwrap(), &rail, "untouched neighbor rail must stay unmoved");
}

/// Splitting a multi-segment Shove adoption with Backspace, switching to Walkaround, and
/// pressing Finish re-plans the shortened dirty prefix in Shove mode instead of committing
/// stale or unvalidated displacements.
#[test]
fn shove_backspace_to_walkaround_finish_revalidates_split_prefix() {
    check_split_prefix(None);
    check_split_prefix(Some(false));
    check_split_prefix(Some(true));
}

/// Finish at the retained head, after a free click, or directly from the off-head menu.
fn check_split_prefix(menu_finish: Option<bool>) {
    let mut h = routable();
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let layer = layer_named(&h, "Top");
    let rev = h.state().session.revision();
    let rail_pts = [p(-2_000_000, -7_620_000), p(12_000_000, -7_620_000)];
    h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer": layer, "width_nm": 250_000, "points": rail_pts, "expected_revision": rev}));
    h.run();
    assert_eq!(h.state().message, None);
    let rail = tracks(&h).into_iter().find(|t| t.start == rail_pts[0] && t.end == rail_pts[1]).unwrap();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();

    let v0 = p(1_270_000, -6_350_000);
    let v2 = p(5_080_000, -7_620_000);

    h.key_press(Key::X);
    h.run();
    right_click_route(&mut h, v0);
    click(&mut h, "Shove tracks");
    // Diagonal-first so segment 1 lands on the rail and segment 2 continues horizontally along it.
    h.key_press(Key::Slash);
    h.run();
    click_route(&mut h, v0);
    h.hover_at(at(&h, v2));
    h.run_steps(200);
    click_route(&mut h, v2);
    h.run_steps(200);
    let adopted = h.state().views.active.board.tracks.fixed_route_points().unwrap().to_vec();
    assert!(adopted.len() >= 3, "expected multi-segment shove adoption: {adopted:?}");
    assert!(h.state().views.active.board.tracks.displacements().0.iter().any(|r| r.track == rail.id), "adoption should displace the rail");

    // Backspace once splits the multi-segment adoption, dropping stale displacements and marking dirty.
    h.key_press(Key::Backspace);
    h.run();
    let shortened = h.state().views.active.board.tracks.fixed_route_points().unwrap().to_vec();
    assert_eq!(shortened.len(), adopted.len() - 1);

    // Switch to Walkaround while dirty: stale displacements stay cleared, then placing a free
    // Walkaround leg repairs the shortened prefix first and continues in Walkaround mode.
    right_click_route(&mut h, *shortened.last().unwrap());
    click(&mut h, "Walk around obstacles");
    h.run();
    assert!(h.state().views.active.board.tracks.fixed_replacements().is_empty(), "split Backspace must not keep stale displacements");
    assert_eq!(shortened.last().unwrap().y_nm, rail.start.y_nm);
    let continuation = p(7_620_000, -6_350_000);
    match menu_finish {
        None => h.key_press(Key::Enter),
        Some(false) => {
            h.hover_at(at(&h, continuation));
            h.run_steps(200);
            click_route(&mut h, continuation);
            h.run_steps(200);
            let extended = h.state().views.active.board.tracks.fixed_route_points().unwrap();
            assert!(extended.starts_with(&shortened));
            assert_eq!(extended.last().copied(), Some(continuation));
            assert_eq!(h.state().session.revision(), revision);
            h.key_press(Key::Enter);
        }
        Some(true) => {
            right_click_route(&mut h, continuation);
            click(&mut h, "Finish track");
        }
    }
    h.run_steps(200);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_ne!(tracks(&h).iter().find(|t| t.id == rail.id).unwrap(), &rail, "shortened crossing prefix must displace the rail");
    if menu_finish.is_some() {
        assert!(tracks(&h).iter().any(|t| t.end == continuation));
    }

    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// A shove on Top moves the through-via on Bottom too. A normal Walkaround click at its
/// old center must place a vertex, not auto-finish against the unedited board snapshot.
#[test]
fn adopted_shove_contacts_follow_via_across_layers_and_rollback() {
    let mut h = routable();
    let p = |x_nm| Point { x_nm, y_nm: -7_620_000 };
    let (start, original, head) = (p(2_540_000), p(5_080_000), p(7_620_000));
    let rev = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::ADD_VIA, &json!({"at": original, "expected_revision": rev}));
    h.run();
    let revision = h.state().session.revision();
    let bottom = layer_named(&h, "Bottom");
    // Separate the two centers beyond both magnetic pickup and release radii.
    h.state_mut().views.active.camera.set_zoom(5.0);
    h.state_mut().views.active.camera.center_on(original);
    h.key_press(Key::X);
    h.run();
    right_click_route(&mut h, start);
    click(&mut h, "Shove tracks and vias");
    click_route(&mut h, start);
    h.hover_at(at(&h, head));
    h.run_steps(200);
    click_route(&mut h, head);
    h.run_steps(200);
    via_at(&mut h, head);
    h.run_steps(200);
    assert_eq!(h.state().views.active.board.active_layer.as_deref(), Some(bottom.as_str()));
    right_click_route(&mut h, head);
    click(&mut h, "Walk around obstacles");
    h.run();
    let moved = h.state().views.active.board.tracks.displacements().1[0].at;
    assert_ne!(moved, original);
    h.hover_at(at(&h, moved));
    h.run_steps(200);
    assert_eq!(h.state().views.active.board.tracks.preview_target_for_test(), Some((moved, true)));
    h.hover_at(at(&h, original));
    h.run_steps(200);
    assert_eq!(h.state().views.active.board.tracks.preview_target_for_test(), Some((original, false)));
    click_route(&mut h, original);
    h.run_steps(200);
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().views.active.board.tracks.fixed_route_points().unwrap().last(), Some(&original));

    // Back through the bottom leg and the layer change. Latch the moved via on Top, then
    // undo the shove itself without moving the pointer or changing the board revision.
    for _ in 0..2 {
        h.key_press(Key::Backspace);
        h.run();
    }
    h.hover_at(at(&h, moved));
    h.run_steps(200);
    assert_eq!(h.state().views.active.board.tracks.preview_target_for_test(), Some((moved, true)));
    h.key_press(Key::Backspace);
    h.run_steps(200);
    assert!(!h.state().views.active.board.tracks.preview_target_for_test().unwrap().1);
    h.hover_at(at(&h, original));
    h.run_steps(200);
    assert_eq!(h.state().views.active.board.tracks.preview_target_for_test(), Some((original, true)));
}

/// Splitting an elbow leaves the via at the elbow displaced even though the last recorded
/// displacement snapshot is empty. Only its repaired center is a Walkaround snap target.
#[test]
fn dirty_prefix_contacts_follow_the_repaired_via_on_hover_and_click() {
    for click_via in [false, true] {
        let mut h = routable();
        let start = Point { x_nm: 2_540_000, y_nm: -7_620_000 };
        let elbow = Point { x_nm: 7_620_000, y_nm: -7_620_000 };
        let end = Point { x_nm: 8_890_000, y_nm: -6_350_000 };
        let rev = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::ADD_VIA, &json!({"at": elbow, "expected_revision": rev}));
        h.run();
        let revision = h.state().session.revision();
        h.state_mut().views.active.camera.set_zoom(5.0);
        h.state_mut().views.active.camera.center_on(elbow);
        h.key_press(Key::X);
        h.run();
        right_click_route(&mut h, start);
        click(&mut h, "Shove tracks and vias");
        click_route(&mut h, start);
        h.hover_at(at(&h, end));
        h.run_steps(200);
        click_route(&mut h, end);
        h.run_steps(200);
        assert_eq!(h.state().views.active.board.tracks.fixed_route_points().unwrap(), &[start, elbow, end]);
        h.key_press(Key::Backspace);
        h.run();
        right_click_route(&mut h, elbow);
        click(&mut h, "Walk around obstacles");
        h.hover_at(at(&h, end));
        h.run_steps(200);
        let moved = h.state().views.active.board.tracks.displacements().1[0].at;
        assert_ne!(moved, elbow);
        for (point, contact) in [(moved, true), (elbow, false)] {
            h.hover_at(at(&h, point));
            h.run_steps(200);
            assert_eq!(h.state().views.active.board.tracks.preview_target_for_test(), Some((point, contact)));
        }
        let target = if click_via { moved } else { elbow };
        h.hover_at(at(&h, target));
        h.run_steps(200);
        let route = &h.state().views.active.board.tracks;
        assert_eq!(route.preview_target_for_test(), Some((target, click_via)));
        let preview = route.preview_route_points().unwrap();
        click_route(&mut h, target);
        h.run_steps(200);
        assert_eq!(h.state().message, None);
        assert_eq!(h.state().session.revision(), revision);
        let fixed = h.state().views.active.board.tracks.fixed_route_points().unwrap();
        if click_via {
            // Walkaround must still stop short of this unrelated island. A snap is not
            // permission to connect: the click fixes only the legal adjusted preview.
            assert_ne!(preview.last(), Some(&moved));
            assert!(preview.len() > 2, "expected an approach to the via: {preview:?}");
            assert_eq!(fixed, preview);
        } else {
            assert_eq!(fixed, &[start, elbow], "the vacated center must not auto-finish");
        }
    }
}

/// Switching from ShoveVias to Shove and pressing Backspace on a subsequent clean leg preserves
/// the earlier via move so Shove continues routing and commits without hitting the unmoved via.
#[test]
fn shove_vias_to_shove_backspace_preserves_prior_via_move() {
    let mut h = routable();
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let original = p(5_080_000, -7_920_000);
    let rev = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::ADD_VIA, &json!({"at": original, "expected_revision": rev}));
    h.run();
    let id = vias(&h)[0].id;
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();

    let start = p(2_540_000, -7_620_000);
    let mid = p(7_620_000, -7_620_000);
    let clean_leg = p(10_160_000, -6_350_000);
    let final_end = p(10_160_000, -8_890_000);

    h.key_press(Key::X);
    h.run();
    right_click_route(&mut h, start);
    click(&mut h, "Shove tracks and vias");
    click_route(&mut h, start);
    h.hover_at(at(&h, mid));
    h.run_steps(200);
    click_route(&mut h, mid);
    h.run_steps(200);
    let moved_at = {
        let moves = h.state().views.active.board.tracks.displacements().1;
        assert_eq!(moves.len(), 1, "leg 1 should shove the obstructing via");
        assert_eq!(moves[0].via, id);
        assert_ne!(moves[0].at, original);
        moves[0].at
    };

    // Switch to Shove (tracks only), place a clean leg, then Backspace once.
    right_click_route(&mut h, mid);
    click(&mut h, "Shove tracks");
    h.run();
    h.hover_at(at(&h, clean_leg));
    h.run_steps(200);
    click_route(&mut h, clean_leg);
    h.run_steps(200);
    h.key_press(Key::Backspace);
    h.run();
    assert_eq!(
        h.state().views.active.board.tracks.displacements().1,
        &[pcbcraft_engine::board::route::ViaMove { via: id, at: moved_at }],
        "Backspace after switching to Shove must keep the prior via move"
    );

    // Continue routing in Shove mode and finish atomically with the preserved via move.
    h.hover_at(at(&h, final_end));
    h.run_steps(200);
    click_route(&mut h, final_end);
    h.run_steps(200);
    h.key_press(Key::Enter);
    h.run_steps(200);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!((vias(&h)[0].id, vias(&h)[0].at), (id, moved_at));

    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Switching from Shove to Walkaround after a three-segment prefix locks those pre-switch vertices
/// against sub-width `slid_prefix` adjustment on an offset continuation, while post-switch legs
/// still slide normally.
#[test]
fn mode_switch_locks_pre_switch_prefix_against_offset_continuation_slide() {
    let mut h = routable();
    assert!(h.state_mut().views.active.camera.set_snap_nm(100_000));
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let y0 = -8_000_000;
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();

    let v0 = p(0, y0);
    let v1 = p(1_000_000, y0);
    let v2 = p(2_000_000, y0 + 1_000_000);
    let v3 = p(3_000_000, y0 + 1_000_000);
    let expected_prefix = vec![v0, v1, v2, v3];

    h.key_press(Key::X);
    h.run();
    right_click_route(&mut h, v0);
    click(&mut h, "Shove tracks");
    click_route(&mut h, v0);
    for vertex in [v1, v2, v3] {
        h.hover_at(at(&h, vertex));
        h.run_steps(200);
        click_route(&mut h, vertex);
        h.run_steps(200);
    }
    assert_eq!(h.state().views.active.board.tracks.fixed_route_points().unwrap(), expected_prefix.as_slice());

    // Switch to Walkaround and place an offset target (0.10 mm < 0.25 mm width).
    right_click_route(&mut h, v3);
    click(&mut h, "Walk around obstacles");
    h.run();
    let offset_target = p(5_000_000, y0 + 1_100_000);
    h.hover_at(at(&h, offset_target));
    h.run_steps(200);
    click_route(&mut h, offset_target);
    h.run_steps(200);
    let after_offset = h.state().views.active.board.tracks.fixed_route_points().unwrap().to_vec();
    assert_eq!(
        &after_offset[..expected_prefix.len()],
        expected_prefix.as_slice(),
        "offset continuation after mode switch must not slide pre-switch vertices: {after_offset:?}"
    );
    assert_eq!(after_offset.last().copied(), Some(offset_target));

    // Place a post-switch diagonal corner and offset continuation: that post-switch corner still slides.
    let post_corner = p(6_000_000, y0 + 2_100_000);
    h.hover_at(at(&h, post_corner));
    h.run_steps(200);
    click_route(&mut h, post_corner);
    h.run_steps(200);
    let post_offset = p(8_000_000, y0 + 2_200_000);
    h.hover_at(at(&h, post_offset));
    h.run_steps(200);
    click_route(&mut h, post_offset);
    h.run_steps(200);
    let after_post = h.state().views.active.board.tracks.fixed_route_points().unwrap().to_vec();
    assert_eq!(&after_post[..expected_prefix.len()], expected_prefix.as_slice());
    assert!(after_post.contains(&p(6_100_000, y0 + 2_200_000)), "post-switch corner should still slide for a sub-width offset: {after_post:?}");

    h.key_press(Key::Enter);
    h.run_steps(200);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Pressing Backspace after a same-mode Shove slide cannot falsely match the pre-slide snapshot by
/// vertex count alone: switching to Walkaround and pressing Finish must repair the slid prefix in
/// Shove mode so the rail violated by the slid vertex is displaced atomically.
#[test]
fn same_mode_slide_then_backspace_and_walkaround_finish_repairs_slid_prefix() {
    let mut h = routable();
    assert!(h.state_mut().views.active.camera.set_snap_nm(100_000));
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let y0 = -8_000_000;
    let layer = layer_named(&h, "Top");
    let rev = h.state().session.revision();
    // Rail at y0 + 1.50 mm: clear of (1.0, y0 + 1.0) at 0.50 mm center distance,
    // but closer than 0.45 mm (width 0.25 + clearance 0.20) to slid vertex (1.1, y0 + 1.1).
    let rail_pts = [p(-1_000_000, y0 + 1_500_000), p(7_000_000, y0 + 1_500_000)];
    h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer": layer, "width_nm": 250_000, "points": rail_pts, "expected_revision": rev}));
    h.run();
    assert_eq!(h.state().message, None);
    let rail = tracks(&h).into_iter().find(|t| t.start == rail_pts[0] && t.end == rail_pts[1]).unwrap();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();

    let v0 = p(0, y0);
    let v1 = p(1_000_000, y0 + 1_000_000);
    let v2 = p(5_000_000, y0 + 1_100_000);

    h.key_press(Key::X);
    h.run();
    right_click_route(&mut h, v0);
    click(&mut h, "Shove tracks");
    click_route(&mut h, v0);
    // Leg 1 to (1.0, y0 + 1.0): clear of the rail at y0 + 1.50 mm.
    h.hover_at(at(&h, v1));
    h.run_steps(200);
    click_route(&mut h, v1);
    h.run_steps(200);
    assert_eq!(h.state().views.active.board.tracks.fixed_route_points().unwrap(), &[v0, v1]);
    assert!(h.state().views.active.board.tracks.displacements().0.is_empty(), "pre-slide leg must not displace the rail");

    // Leg 2 to (5.0, y0 + 1.1): slides v1 to (1.1, y0 + 1.1) and shoves the rail.
    h.hover_at(at(&h, v2));
    h.run_steps(200);
    click_route(&mut h, v2);
    h.run_steps(200);
    let slid_head = p(1_100_000, y0 + 1_100_000);
    assert_eq!(
        h.state().views.active.board.tracks.fixed_route_points().unwrap(),
        &[v0, slid_head, v2],
        "same-mode extension should slide the prior vertex"
    );
    assert!(h.state().views.active.board.tracks.displacements().0.iter().any(|r| r.track == rail.id), "slid extension must displace the rail");

    // Backspace pops only v2, leaving [v0, slid_head] — same vertex count as [v0, v1] but different geometry.
    h.key_press(Key::Backspace);
    h.run();
    assert_eq!(h.state().views.active.board.tracks.fixed_route_points().unwrap(), &[v0, slid_head]);
    assert!(
        h.state().views.active.board.tracks.displacements().0.is_empty(),
        "rollback past invalidated pre-slide snapshot must clear stale displacements and mark dirty"
    );

    // Switch to Walkaround and Finish: must run Shove head repair for [v0, slid_head] and displace the rail.
    right_click_route(&mut h, slid_head);
    click(&mut h, "Walk around obstacles");
    h.run();
    h.key_press(Key::Enter);
    h.run_steps(200);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_ne!(tracks(&h).iter().find(|t| t.id == rail.id).unwrap(), &rail, "Finish must repair slid prefix and displace the rail");
    assert!(tracks(&h).iter().any(|t| (t.start == v0 && t.end == slid_head) || (t.start == slid_head && t.end == v0)));

    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Increasing the track width mid-route after adopting a clear Shove prefix invalidates the
/// narrower snapshot: Backspace back to the first boundary marks the widened prefix dirty so
/// Enter repairs and displaces the adjacent rail instead of failing final validation.
#[test]
fn width_increase_then_backspace_repairs_shove_prefix_on_finish() {
    for switch_first in [false, true] {
        let mut h = routable();
        let p = |x_nm, y_nm| Point { x_nm, y_nm };
        let layer = layer_named(&h, "Top");
        let rev = h.state().session.revision();
        // Place a horizontal rail 0.50 mm below the route: at 0.25 mm width the 0.25 mm gap clears
        // the 0.20 mm rule without displacement, while at 0.50 mm width the 0.125 mm gap needs shove.
        let rail_pts = [p(-2_000_000, -6_850_000), p(12_000_000, -6_850_000)];
        h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer": layer, "width_nm": 250_000, "points": rail_pts, "expected_revision": rev}));
        h.run();
        assert_eq!(h.state().message, None);
        let rail = tracks(&h).into_iter().find(|t| t.start == rail_pts[0] && t.end == rail_pts[1]).unwrap();
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let revision = h.state().session.revision();

        // Keep the pickup well above the rail so widening the route never fails pickup clearance;
        // at v1 the route sits 0.50 mm above the rail, clear at 0.25 mm width (0.25 mm gap) and
        // needing shove at 0.50 mm width (0.125 mm gap < 0.20 mm rule).
        let v0 = p(1_270_000, -5_080_000);
        let v1 = p(1_270_000, -6_350_000);
        let v2 = p(6_350_000, -6_350_000);

        h.key_press(Key::X);
        h.run();
        right_click_route(&mut h, v0);
        click(&mut h, "Shove tracks");
        h.state_mut().views.active.board.tracks.width_nm = 250_000;
        click_route(&mut h, v0);

        // Step 1: adopt a 0.25 mm Shove prefix that needs no displacement.
        h.hover_at(at(&h, v1));
        h.run_steps(200);
        click_route(&mut h, v1);
        h.run_steps(200);
        assert_eq!(h.state().views.active.board.tracks.fixed_route_points().unwrap(), &[v0, v1]);
        assert!(h.state().views.active.board.tracks.displacements().0.is_empty(), "0.25 mm prefix should not displace the rail");

        // Widen before adoption, or keep both adoptions clear and widen after the switch.
        if !switch_first {
            h.state_mut().views.active.board.tracks.select_width(500_000);
        }
        h.hover_at(at(&h, v2));
        h.run_steps(200);
        click_route(&mut h, v2);
        h.run_steps(200);
        assert_eq!(h.state().views.active.board.tracks.fixed_route_points().unwrap(), &[v0, v1, v2]);
        if switch_first {
            assert!(h.state().views.active.board.tracks.displacements().0.is_empty());
            right_click_route(&mut h, v2);
            click(&mut h, "Walk around obstacles");
            h.run();
            h.state_mut().views.active.board.tracks.select_width(500_000);
        } else {
            assert!(h.state().views.active.board.tracks.displacements().0.iter().any(|r| r.track == rail.id));
        }

        // Step 3: Backspace back to v1 and press Enter: Finish must repair the widened prefix and commit cleanly.
        h.key_press(Key::Backspace);
        h.run();
        assert_eq!(h.state().views.active.board.tracks.fixed_route_points().unwrap(), &[v0, v1]);
        h.key_press(Key::Enter);
        h.run_steps(200);
        assert_eq!(h.state().message, None);
        assert_eq!(h.state().session.revision(), revision + 1);
        assert_ne!(tracks(&h).iter().find(|t| t.id == rail.id).unwrap(), &rail, "widened prefix repair must displace the rail");
        assert!(tracks(&h).iter().any(|t| t.width_nm == 500_000 && ((t.start == v0 && t.end == v1) || (t.start == v1 && t.end == v0))));

        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Widening a uniform Shove prefix after switching to Walkaround marks the prefix dirty even
/// without Backspace, so pressing Enter repairs it under the retained Shove policy and displaces
/// the adjacent rail instead of submitting stale displacements.
#[test]
fn width_increase_after_mode_switch_repairs_shove_prefix_on_finish_without_backspace() {
    let mut h = routable();
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let layer = layer_named(&h, "Top");
    let rev = h.state().session.revision();
    let rail_pts = [p(-2_000_000, -6_850_000), p(12_000_000, -6_850_000)];
    h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer": layer, "width_nm": 250_000, "points": rail_pts, "expected_revision": rev}));
    h.run();
    assert_eq!(h.state().message, None);
    let rail = tracks(&h).into_iter().find(|t| t.start == rail_pts[0] && t.end == rail_pts[1]).unwrap();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();

    let v0 = p(1_270_000, -5_080_000);
    let v1 = p(1_270_000, -6_350_000);

    h.key_press(Key::X);
    h.run();
    right_click_route(&mut h, v0);
    click(&mut h, "Shove tracks");
    h.state_mut().views.active.board.tracks.width_nm = 250_000;
    click_route(&mut h, v0);

    // Adopt a 0.25 mm Shove prefix that needs no displacement.
    h.hover_at(at(&h, v1));
    h.run_steps(200);
    click_route(&mut h, v1);
    h.run_steps(200);
    assert_eq!(h.state().views.active.board.tracks.fixed_route_points().unwrap(), &[v0, v1]);
    assert!(h.state().views.active.board.tracks.displacements().0.is_empty());

    // Switch to Walkaround, widen to 0.50 mm, and press Enter directly without Backspace.
    right_click_route(&mut h, v1);
    click(&mut h, "Walk around obstacles");
    h.run();
    h.state_mut().views.active.board.tracks.select_width(500_000);
    h.key_press(Key::Enter);
    h.run_steps(200);
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_ne!(tracks(&h).iter().find(|t| t.id == rail.id).unwrap(), &rail, "widened prefix repair must displace the rail");
    assert!(tracks(&h).iter().any(|t| t.width_nm == 500_000 && ((t.start == v0 && t.end == v1) || (t.start == v1 && t.end == v0))));

    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Check cross-probing and follow preferences across editors and a four-layer render without edits.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn render_workspace_cross_probes_four_layer_net_without_editing() {
    let mut h = routable_connected("resistor-0402", 10_160_000, &["1"], 4);
    let ctx = h.ctx.clone();
    let pcb = h.state().views.active.id();
    let a = airwires(&h)[0].from.position;
    let b = Point { x_nm: a.x_nm, y_nm: a.y_nm - 2_540_000 };
    let layer = layer_named(&h, "Top");
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":layer,"width_nm":250_000,"points":[a,b],"expected_revision":revision}));
    h.state_mut().place_render(&ctx, pcbcraft_chrome::workspace::Placement::Beside).unwrap();
    h.run_steps(3);
    let render = h.state().views.active.id();
    let revision = h.state().session.revision();
    let opening = h.state().session.history_root_revision();
    let track = h.state().session.project().unwrap().boards().next().unwrap().tracks()[0].id;
    let probe = |view, target| json!({"view":view,"target":target,"expected_revision":revision,"history_root_revision":opening});
    let inspect = |h: &Harness<'_, PcbApp>| {
        crate::window_commands::inspect_editor(h.state())["views"].as_array().unwrap().iter().find(|v| v["id"] == render.0).unwrap().clone()
    };
    assert_eq!(inspect(&h)["render"]["visible_copper_layers"].as_array().unwrap().len(), 2);
    for source in [pcb, render] {
        h.state_mut().run_window_command(&ctx, "view.highlight_net", &probe(source.0, json!({"kind":"copper","id":track}))).unwrap();
        h.run_steps(3);
        let state = inspect(&h);
        assert_eq!(state["highlighted_net"]["source_view"], source.0);
        assert!(state["render"]["inspection"]["net"].is_number());
        assert_eq!(state["render"]["visible_copper_layers"].as_array().unwrap().len(), 4);
        assert!(h.state().views.net_probe_for(pcb, &h.state().session).is_some());
    }
    h.state_mut().run_window_command(&ctx, "view.set_render_opacity", &json!({"view":render.0,"layer":layer,"percent":50})).unwrap();
    h.state_mut().run_window_command(&ctx, "view.set_render_opacity", &json!({"view":render.0,"filter":"tracks","percent":40})).unwrap();
    h.state_mut().run_window_command(&ctx, "view.highlight_net", &probe(render.0, json!({"kind":"clear"}))).unwrap();
    h.run_steps(3);
    let state = inspect(&h);
    assert!(state["highlighted_net"].is_null());
    assert_eq!(state["render"]["visible_copper_layers"].as_array().unwrap().len(), 2);
    assert_eq!(state["render"]["inspection"]["opacity"]["tracks"], 40);
    assert_eq!(state["render"]["inspection"]["layers"][layer.to_string()], 50);
    assert_eq!(h.state().session.revision(), revision);
}
