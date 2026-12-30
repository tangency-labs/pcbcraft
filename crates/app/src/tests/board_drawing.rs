//! Board Outline tests exercise canvas input and the same transactions used by MCP.
use super::*;
use pcbcraft_engine::{ADD_DRAWING, persistence::encode_documents, schematic::Point};

/// An unconfigured board exposes technical layers without inventing any copper topology.
/// Use an overview scale so the large outline fixtures stay inside the canvas.
fn board<'a>() -> Harness<'a, PcbApp> {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    click(&mut h, "Activate layer Board Outline");
    h.state_mut().views.active.camera.set_zoom(1.0);
    h.state_mut().views.active.camera.center_on(Point { x_nm: 0, y_nm: 0 });
    h.run();
    h
}

fn drawings(h: &Harness<'_, PcbApp>) -> Vec<pcbcraft_engine::board::drawing::Drawing> {
    h.state().session.project().unwrap().boards().next().unwrap().drawings()
}

fn at(h: &Harness<'_, PcbApp>, x: i64, y: i64) -> egui::Pos2 {
    h.state().views.active.camera.screen(Point { x_nm: x, y_nm: y }, h.get_by_label("PCB canvas").rect())
}

#[test]
fn board_text_is_selectable_and_editable_in_properties() {
    use pcbcraft_engine::board::setup::{LayerPurpose, Side};

    let mut h = board();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
    h.run();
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
        .find(|layer| layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(Side::Front))
        .unwrap()
        .id;
    let revision = h.state().session.revision();
    h.state_mut().run(
        ADD_DRAWING,
        &json!({
            "layer": layer,
            "points": [{"x_nm":0,"y_nm":0}],
            "closed": false,
            "stroke_nm": 150_000,
            "text": {"content":"Rev 1","height_nm":1_400_000,"width_nm":1_000_000,
                "rotation_mdeg":0,"horizontal":"start","vertical":"top","mirrored":false},
            "expected_revision": revision
        }),
    );
    h.run();
    let before = drawings(&h);
    let pick = before[0].text_paths()[0][0];
    let cursor = at(&h, pick.x_nm, pick.y_nm);
    click_canvas_at(&mut h, cursor);
    let field = h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Silkscreen text");
    field.click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Silkscreen text").type_text("Rev 2");
    h.run();
    click(&mut h, "Apply Silkscreen text");
    let after = drawings(&h);
    assert_eq!(after[0].points, before[0].points);
    assert_eq!(after[0].text.as_ref().unwrap().content, "Rev 2");
}

/// A circle has no guide, but replacing its second arc with a diameter makes index 1 the default.
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
#[test]
fn board_edge_route_defaults_to_the_straight_diameter() {
    use pcbcraft_engine::board::setup::LayerPurpose;
    let mut h = board();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
    h.run();
    let layers = h.state().session.project().unwrap().boards().next().unwrap().layers();
    let edge = layers.iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let copper = layers.iter().find(|l| l.purpose == LayerPurpose::Copper).unwrap().id;
    let points = [Point { x_nm: 20_000_000, y_nm: 0 }, Point { x_nm: 0, y_nm: 0 }];
    let arc = |edge: usize| json!({"edge":edge,"center":{"x_nm":10_000_000,"y_nm":0},"direction":"clockwise"});
    let revision = h.state().session.revision();
    h.state_mut().run(ADD_DRAWING, &json!({"layer":edge,"closed":true,"points":points,"arcs":[arc(0),arc(1)],"expected_revision":revision}));
    h.state_mut().views.active.board.active_layer = Some(copper.to_string());
    h.run();
    let drawing = drawings(&h)[0].id;
    h.state_mut().begin_board_edge_route();
    assert!(!matches!(h.state().dialog, crate::Dialog::BoardEdgeRoute(_)));
    assert!(h.state().message.as_deref().unwrap().contains("straight edge"));
    let revision = h.state().session.revision();
    h.state_mut()
        .run(pcbcraft_engine::SET_DRAWING, &json!({"drawing":drawing,"closed":true,"points":points,"arcs":[arc(0)],"expected_revision":revision}));
    h.run();
    h.state_mut().begin_board_edge_route();
    h.run();
    h.get_by_label("Authored edge: (0, 0) → (20000000, 0) nm");
    click(&mut h, "Preview edge route");
    for _ in 0..60 {
        if h.query_by_label("Preview gap: 500000.000 nm").is_some() {
            break;
        }
        h.step();
    }
    h.get_by_label("Preview gap: 500000.000 nm");
}

/// The dialog reports only completed clearance checks and places the displayed track atomically.
#[test]
fn straight_board_edge_tool_previews_cancels_and_places_one_track() {
    use pcbcraft_engine::board::setup::{LayerPurpose, Side};
    let mut h = board();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
    h.run();
    let b = h.state().session.project().unwrap().boards().next().unwrap();
    let layers = b.layers();
    let edge = layers.iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let front = layers.iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front)).unwrap().id;
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let revision = h.state().session.revision();
    h.state_mut().run(
        ADD_DRAWING,
        &json!({"layer":edge,"closed":true,
        "points":[p(0,0),p(20_000_000,0),p(20_000_000,20_000_000),p(0,20_000_000)],"expected_revision":revision}),
    );
    h.state_mut().views.active.board.active_layer = Some(front.to_string());
    h.run();
    let revision = h.state().session.revision();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.state_mut().begin_board_edge_route();
    if cfg!(all(target_arch = "wasm32", target_os = "unknown")) {
        assert!(!matches!(h.state().dialog, crate::Dialog::BoardEdgeRoute(_)));
        assert!(h.state().message.as_deref().is_some_and(|message| message.contains("unavailable in the browser")));
        assert_eq!(h.state().session.revision(), revision);
        return;
    }
    h.run();
    click(&mut h, "Preview edge route");
    for _ in 0..60 {
        if h.query_by_label("Preview gap: 500000.000 nm").is_some() {
            break;
        }
        h.step();
    }
    h.run();
    h.get_by_label("Preview gap: 500000.000 nm");
    assert_eq!(h.state().session.revision(), revision);
    click(&mut h, "Cancel");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    h.state_mut().begin_board_edge_route();
    h.run();
    click(&mut h, "Preview edge route");
    for _ in 0..60 {
        if h.query_by_label("Preview gap: 500000.000 nm").is_some() {
            break;
        }
        h.step();
    }
    h.run();
    click(&mut h, "Place edge route");
    for _ in 0..60 {
        if h.state().session.revision() != revision {
            break;
        }
        h.step();
    }
    h.run();
    let b = h.state().session.project().unwrap().boards().next().unwrap();
    let track = &b.tracks()[0];
    let center_y = 500_000 + (track.width_nm + 1) / 2;
    assert_eq!((track.start, track.end), (p(2_000_000, center_y), p(18_000_000, center_y)));
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Mirroring the board into bottom view flips screen X without flipping authored edge side,
/// board-space endpoints, or the active back-copper destination layer.
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
#[test]
fn straight_board_edge_tool_places_same_authored_offset_in_mirrored_bottom_view() {
    use pcbcraft_engine::board::setup::{LayerPurpose, Side};
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let mut results = Vec::new();
    for mirrored in [false, true] {
        let mut h = board();
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
        h.run();
        let b = h.state().session.project().unwrap().boards().next().unwrap();
        let layers = b.layers();
        let edge = layers.iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
        let back = layers.iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Back)).unwrap().id;
        let revision = h.state().session.revision();
        // Edge 0 runs downward along x = 20 mm; its authored Left normal points inward (-X),
        // which maps left on screen unmirrored and right on screen in mirrored bottom view.
        h.state_mut().run(
            ADD_DRAWING,
            &json!({"layer":edge,"closed":true,
            "points":[p(20_000_000,0),p(20_000_000,20_000_000),p(0,20_000_000),p(0,0)],"expected_revision":revision}),
        );
        h.state_mut().views.active.board.active_layer = Some(back.to_string());
        h.run();
        if mirrored {
            click(&mut h, "View");
            click(&mut h, "View the board from below");
            assert!(h.state().views.active.camera.mirrored());
            assert!(h.query_by_label_contains("Bottom view").is_some());
            assert!(at(&h, 19_400_000, 2_000_000).x > at(&h, 20_000_000, 2_000_000).x);
        } else {
            assert!(!h.state().views.active.camera.mirrored());
            assert!(at(&h, 19_400_000, 2_000_000).x < at(&h, 20_000_000, 2_000_000).x);
        }
        let revision = h.state().session.revision();
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        h.state_mut().begin_board_edge_route();
        h.run();
        h.get_by_label("Authored edge: (20000000, 0) → (20000000, 20000000) nm");
        click(&mut h, "Preview edge route");
        for _ in 0..60 {
            if h.query_by_label("Preview gap: 500000.000 nm").is_some() {
                break;
            }
            h.step();
        }
        h.run();
        h.get_by_label("Preview gap: 500000.000 nm");
        assert_eq!(h.state().session.revision(), revision);
        click(&mut h, "Place edge route");
        for _ in 0..60 {
            if h.state().session.revision() != revision {
                break;
            }
            h.step();
        }
        h.run();
        let b = h.state().session.project().unwrap().boards().next().unwrap();
        assert_eq!(b.tracks().len(), 1);
        let track = &b.tracks()[0];
        let center_x = 20_000_000 - (500_000 + (track.width_nm + 1) / 2);
        assert_eq!(track.layer, back);
        assert_eq!((track.start, track.end), (p(center_x, 2_000_000), p(center_x, 18_000_000)));
        assert_eq!(20_000_000 - track.start.x_nm - track.width_nm / 2, 500_000);
        let report = b.check_design(b.effective_rules().values);
        assert!(report.violations.iter().all(|v| !v.items.contains(&track.id.to_string())), "{:?}", report.violations);
        results.push((track.start, track.end, track.width_nm, track.layer == back));
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
    assert_eq!(results[0], results[1]);
}

/// Editing an input while a preview is in flight cancels the stale job and repaints out of the
/// busy state without waiting for another input event.
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
#[test]
fn editing_board_edge_route_mid_preview_clears_busy_state_without_extra_input() {
    use pcbcraft_engine::board::setup::{LayerPurpose, Side};
    let mut h = board();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
    h.run();
    let b = h.state().session.project().unwrap().boards().next().unwrap();
    let layers = b.layers();
    let edge = layers.iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let front = layers.iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front)).unwrap().id;
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let revision = h.state().session.revision();
    h.state_mut().run(
        ADD_DRAWING,
        &json!({"layer":edge,"closed":true,
        "points":[p(0,0),p(20_000_000,0),p(20_000_000,20_000_000),p(0,20_000_000)],"expected_revision":revision}),
    );
    h.state_mut().views.active.board.active_layer = Some(front.to_string());
    h.run();
    let revision = h.state().session.revision();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.state_mut().begin_board_edge_route();
    h.run();
    click(&mut h, "Preview edge route");
    h.get_by_label("Checking copper clearance…");
    assert!(h.get_by_label("Preview edge route").accesskit_node().is_disabled());
    let right = h.get_by_label("Right").rect().center();
    h.event(egui::Event::PointerMoved(right));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: right, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    }
    h.step();
    assert!(h.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay.is_zero());
    h.run();
    assert_eq!(h.get_by_label("Right").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    assert!(h.query_by_label("Checking copper clearance…").is_none());
    assert!(!h.get_by_label("Preview edge route").accesskit_node().is_disabled());
    assert!(h.get_by_label("Place edge route").accesskit_node().is_disabled());
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    click(&mut h, "Left");
    click(&mut h, "Preview edge route");
    for _ in 0..60 {
        if h.query_by_label("Preview gap: 500000.000 nm").is_some() {
            break;
        }
        h.step();
    }
    h.get_by_label("Preview gap: 500000.000 nm");
    assert!(!h.get_by_label("Place edge route").accesskit_node().is_disabled());
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Route › Follow Board Edge stays disabled while the radius-track tool is active so opening the
/// dialog cannot silently discard an unfinished radius pick, and re-enables once the tool cancels.
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
#[test]
fn follow_board_edge_is_disabled_while_radius_tool_is_active() {
    use pcbcraft_engine::board::setup::{LayerPurpose, Side};
    let mut h = board();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
    h.run();
    let front = h
        .state()
        .session
        .project()
        .unwrap()
        .boards()
        .next()
        .unwrap()
        .layers()
        .into_iter()
        .find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front))
        .unwrap()
        .id;
    h.state_mut().views.active.board.active_layer = Some(front.to_string());
    h.run();

    click(&mut h, "Route menu");
    assert!(!h.get_by_label("Follow Board Edge").accesskit_node().is_disabled());
    h.key_press(Key::Escape);
    h.run();

    h.state_mut().start_radius_route();
    h.run();
    assert!(h.state().views.active.board.tracks.radius.active);
    assert!(h.state().views.active.board.tracks.route_tool_armed());
    click(&mut h, "Route menu");
    assert!(h.get_by_label("Follow Board Edge").accesskit_node().is_disabled());
    h.key_press(Key::Escape);
    h.run();

    h.state_mut().views.active.board.tracks.cancel();
    h.run();
    assert!(!h.state().views.active.board.tracks.route_tool_armed());
    click(&mut h, "Route menu");
    assert!(!h.get_by_label("Follow Board Edge").accesskit_node().is_disabled());
}

/// The Layout action edits through the selected graphics and shared board transaction.
/// A partial selection reports its gap without changing the board; Undo restores exact bytes.
#[test]
fn modify_menu_sets_board_outline_from_selected_graphics() {
    use pcbcraft_engine::{INITIALIZE_BOARD_SETUP, SET_BOARD_SETUP};
    let mut h = board();
    let revision = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
    let layer = uuid::Uuid::from_u128(0x6d65_6368);
    let mut setup = json!(h.state().session.project().unwrap().board_setup().unwrap());
    setup["layers"].as_array_mut().unwrap().push(json!({"id":layer,"name":"Mechanical 1","purpose":"mechanical"}));
    let revision = h.state().session.revision();
    h.state_mut().run(SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":revision}));
    let outline = h
        .state()
        .session
        .project()
        .unwrap()
        .boards()
        .next()
        .unwrap()
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Outline)
        .unwrap()
        .id;
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    for (layer, points, closed) in [
        (outline, vec![p(0, 0), p(5_000_000, 0), p(0, 5_000_000)], true),
        (layer, vec![p(0, 0), p(10_000_000, 0), p(10_000_000, 10_000_000)], false),
        (layer, vec![p(10_000_000, 10_000_000), p(0, 10_000_000), p(0, 0)], false),
    ] {
        let revision = h.state().session.revision();
        h.state_mut().run(ADD_DRAWING, &json!({"layer":layer,"points":points,"closed":closed,"stroke_nm":150_000,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
    }
    click(&mut h, "Layout");
    let sources: Vec<_> = drawings(&h).into_iter().filter(|d| d.layer == layer).map(|d| d.id).collect();
    assert_eq!(sources.len(), 2);
    let revision = h.state().session.revision();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.state_mut().views.active.board.drawing.select_many([sources[0]].into());
    h.run();
    click(&mut h, "Modify menu");
    click(&mut h, "Set Board Outline from Selection");
    assert!(h.state().message.as_deref().is_some_and(|text| text.contains("unjoined ends")));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    h.state_mut().views.active.board.drawing.select_many(sources.iter().copied().collect());
    h.run();
    click(&mut h, "Modify menu");
    click(&mut h, "Set Board Outline from Selection");
    h.run();
    h.get_by_label("Proposed outline: 1 outer loop, 0 cut-outs.");
    h.get_by_label("Replaces the existing Board Outline. Graphics removed: 1.");
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    click(&mut h, "Cancel");
    h.run();
    assert_eq!(h.state().session.revision(), revision);
    click(&mut h, "Modify menu");
    click(&mut h, "Set Board Outline from Selection");
    h.run();
    click(&mut h, "Confirm");
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    let after = drawings(&h);
    let edges: Vec<_> = after.iter().filter(|d| d.layer == outline).collect();
    assert_eq!(edges.len(), 1);
    assert!(edges[0].closed);
    assert_eq!(edges[0].points.len(), 4);
    assert!(sources.iter().all(|id| after.iter().any(|d| d.id == *id)));
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Dragging an endpoint onto its own off-grid start forms a closed outline in one edit.
#[test]
fn endpoint_drag_closes_an_outline_at_its_own_off_grid_vertex() {
    let mut h = board();
    assert!(h.state_mut().views.active.camera.set_snap_nm(100_000));
    let original = [
        Point { x_nm: -10_043_000, y_nm: -10_093_000 },
        Point { x_nm: 10_160_000, y_nm: -10_160_000 },
        Point { x_nm: 10_160_000, y_nm: 10_160_000 },
        Point { x_nm: -5_080_000, y_nm: 10_160_000 },
    ];
    let layer = h.state().views.active.board.active_layer.clone().unwrap();
    let revision = h.state().session.revision();
    h.state_mut().run(ADD_DRAWING, &json!({"layer":layer,"points":original,"closed":false,"expected_revision":revision}));
    h.run();
    let start = at(&h, original[0].x_nm, original[0].y_nm);
    let end = at(&h, original[3].x_nm, original[3].y_nm);
    let canvas = h.get_by_label("PCB canvas").rect();
    assert_ne!(h.state().views.active.camera.snap(start, canvas), original[0]);
    let revision = h.state().session.revision();
    let before = drawings(&h);
    h.hover_at(end);
    h.run();
    h.drag_at(end);
    h.run();
    h.hover_at(start);
    h.run();
    h.drop_at(start);
    h.run();
    let result = drawings(&h);
    assert!(result[0].closed, "{:?}", result[0]);
    assert_eq!(result[0].points, original[..3]);
    assert_eq!(h.state().session.revision(), revision + 1);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(drawings(&h), before);
}

/// A selected outline resizes one side, aligns a corner to its neighbor, and moves as a
/// unit from the interior. Each release creates its own undo step.
#[test]
fn polygon_edges_resize_and_vertices_align_while_the_body_moves() {
    let mut h = board();
    assert!(h.state_mut().views.active.camera.set_snap_nm(10_000));
    let point = |x_nm, y_nm| Point { x_nm, y_nm };
    let original = [point(-10_160_000, -10_160_000), point(10_160_000, -10_160_000), point(10_160_000, 10_160_000), point(-10_160_000, 10_160_000)];
    let layer = h.state().views.active.board.active_layer.clone().unwrap();
    let revision = h.state().session.revision();
    h.state_mut().run(ADD_DRAWING, &json!({"layer":layer,"points":original,"closed":true,"expected_revision":revision}));
    h.run();
    let edge = at(&h, 0, -10_160_000);
    click_canvas_at(&mut h, edge);
    let revision = h.state().session.revision();

    let resize = at(&h, 5_080_000, -15_240_000);
    h.drag_at(edge);
    h.run();
    h.hover_at(resize);
    h.run();
    assert_eq!(drawings(&h)[0].points, original, "the preview is view-local");
    h.drop_at(resize);
    h.run();
    let mut resized = original;
    resized[0].y_nm = -15_240_000;
    resized[1].y_nm = -15_240_000;
    assert_eq!(drawings(&h)[0].points, resized);

    let corner = at(&h, -10_160_000, -15_240_000);
    let nearby = at(&h, -7_620_000, -14_730_000);
    h.drag_at(corner);
    h.run();
    h.hover_at(nearby);
    h.run();
    let aligned = at(&h, -7_620_000, -15_240_000);
    assert!(painted_path_through(&h, aligned), "the preview snaps before release");
    h.drop_at(nearby);
    h.run();
    let mut reshaped = resized;
    reshaped[0].x_nm = -7_620_000;
    assert_eq!(drawings(&h)[0].points, reshaped);

    let corner = at(&h, 10_160_000, -15_240_000);
    let nearby = at(&h, 9_650_000, -12_700_000);
    h.drag_at(corner);
    h.run();
    h.hover_at(nearby);
    h.run();
    assert!(painted_path_through(&h, at(&h, 10_160_000, -12_700_000)), "the preview snaps on x too");
    h.drop_at(nearby);
    h.run();
    let mut aligned_both = reshaped;
    aligned_both[1].y_nm = -12_700_000;
    assert_eq!(drawings(&h)[0].points, aligned_both);

    let inside = at(&h, 0, 0);
    let moved = at(&h, 5_080_000, 5_080_000);
    h.hover_at(inside);
    h.run();
    h.drag_at(inside);
    h.run();
    h.hover_at(moved);
    h.run();
    h.drop_at(moved);
    h.run();
    assert_eq!(drawings(&h)[0].points, aligned_both.map(|p| point(p.x_nm + 5_080_000, p.y_nm + 5_080_000)));
    assert_eq!(h.state().session.revision(), revision + 4);
    for expected in [aligned_both, reshaped, resized, original] {
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
        assert_eq!(drawings(&h)[0].points, expected);
    }
}

/// Disabling graphic selection cancels edge moves and blocks later picks without hiding edges
/// or preventing an explicitly chosen drawing tool from creating new geometry.
#[test]
fn selection_filters_cancel_graphic_edits_and_leave_creation_tools_available() {
    let mut h = overlapping_footprint();
    let edge = at(&h, 15_240_000, 0);
    click_canvas_at(&mut h, edge);
    assert!(h.state().views.active.board.drawing.selected.is_some());
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let id = h.state().views.active.id();
    h.state_mut().set_selection_filters(id, &json!({"graphics":false})).unwrap();
    assert!(h.state().views.active.board.drawing.selected.is_none());
    let edge = at(&h, 15_240_000, 0);
    click_canvas_at(&mut h, edge);
    h.key_press(Key::M);
    h.run();
    assert!(h.state().views.active.board.drawing.source().is_none());
    h.key_press(Key::Delete);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    let count = drawings(&h).len();
    click(&mut h, "Draw");
    click(&mut h, "Draw rectangle on active layer");
    let first = at(&h, -10_160_000, 10_160_000);
    click_canvas_at(&mut h, first);
    let second = at(&h, 10_160_000, 20_320_000);
    click_canvas_at(&mut h, second);
    assert_eq!(drawings(&h).len(), count + 1);
}

/// Original physical pads overlap an edge, exercising input ownership rather than distant hits.
fn overlapping_footprint<'a>() -> Harness<'a, PcbApp> {
    let mut h = board();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":revision}));
    let symbol = h.state().session.project().unwrap().symbols().first().unwrap().id();
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::PLACE_FOOTPRINT,
        &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":0,"expected_revision":revision}),
    );
    let layer = h.state().views.active.board.active_layer.clone().unwrap();
    let revision = h.state().session.revision();
    h.state_mut().run(
        ADD_DRAWING,
        &json!({"layer":layer,"points":[{"x_nm":-20_320_000,"y_nm":0},{"x_nm":20_320_000,"y_nm":0}],"closed":false,"expected_revision":revision}),
    );
    h.run();
    h
}

/// Placing an M-move on an edge must commit the footprint once, leaving edge geometry intact.
#[test]
fn footprint_move_placement_on_board_edge_keeps_input_ownership() {
    let mut h = overlapping_footprint();
    let edges = drawings(&h);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    let origin = at(&h, 0, 0);
    h.hover_at(origin);
    h.run();
    h.key_press(Key::M);
    h.run();
    assert!(h.state().views.active.board.draft.is_some());
    let destination = at(&h, 10_160_000, 0);
    click_canvas_at(&mut h, destination);
    assert!(h.state().views.active.board.draft.is_none());
    let footprint = h.state().session.project().unwrap().boards().next().unwrap().footprints().next().unwrap();
    assert_eq!(footprint.position, Point { x_nm: 10_160_000, y_nm: 0 });
    assert_eq!(drawings(&h), edges);
    assert_eq!(h.state().session.revision(), revision + 1);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// A pad-over-edge drag moves the footprint rather than the edge, with one undoable edit.
#[test]
fn footprint_drag_overlapping_board_edge_keeps_input_ownership() {
    let mut h = overlapping_footprint();
    let edges = drawings(&h);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let edge_only = at(&h, 20_320_000, 0);
    click_canvas_at(&mut h, edge_only);
    assert!(h.state().views.active.board.drawing.selected.is_some());
    let pad = h.state().session.project().unwrap().boards().next().unwrap().footprints().next().unwrap().pads[0].center;
    let origin = at(&h, pad.x_nm, pad.y_nm);
    h.hover_at(origin);
    h.run();
    h.drag_at(origin);
    h.run();
    let destination = at(&h, pad.x_nm + 10_160_000, pad.y_nm + 5_080_000);
    h.hover_at(destination);
    h.run();
    assert!(h.state().views.active.board.draft.is_some());
    assert!(h.state().views.active.board.drawing.source().is_none());
    assert!(h.state().views.active.board.drawing.selected.is_none());
    h.drop_at(destination);
    h.run();
    let footprint = h.state().session.project().unwrap().boards().next().unwrap().footprints().next().unwrap();
    assert_eq!(footprint.position, Point { x_nm: 10_160_000, y_nm: 5_080_000 });
    assert_eq!(drawings(&h), edges);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Explicit drawing tools still accept canvas clicks over footprints instead of selecting them.
#[test]
fn explicit_board_edge_tool_can_draw_over_footprint() {
    let mut h = overlapping_footprint();
    click(&mut h, "Draw");
    click(&mut h, "Draw lines on active layer");
    let origin = at(&h, 0, 0);
    click_canvas_at(&mut h, origin);
    let destination = at(&h, 0, 10_160_000);
    click_canvas_at(&mut h, destination);
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(drawings(&h).len(), 2);
    let footprint = h.state().session.project().unwrap().boards().next().unwrap().footprints().next().unwrap();
    assert_eq!(footprint.position, Point { x_nm: 0, y_nm: 0 });
    assert!(h.state().views.active.board.draft.is_none());
}

/// An edge edit started away from a footprint retains its gesture when moved onto the pad.
#[test]
fn existing_board_edge_edit_can_finish_over_footprint() {
    let mut h = overlapping_footprint();
    let original = drawings(&h)[0].clone();
    let origin = at(&h, -20_320_000, 0);
    h.hover_at(origin);
    h.run();
    h.drag_at(origin);
    h.run();
    let destination = at(&h, 0, 0);
    h.hover_at(destination);
    h.run();
    assert!(h.state().views.active.board.drawing.source().is_some());
    assert!(h.state().views.active.board.draft.is_none());
    h.drop_at(destination);
    h.run();
    let edited = drawings(&h)[0].clone();
    assert_eq!(edited.id, original.id);
    assert_eq!(edited.points[0], Point { x_nm: 0, y_nm: 0 });
    assert_eq!(edited.points[1], original.points[1]);
    let footprint = h.state().session.project().unwrap().boards().next().unwrap().footprints().next().unwrap();
    assert_eq!(footprint.position, Point { x_nm: 0, y_nm: 0 });
}

/// Rectangle clicks author one closed layer graphic; previews and cancellations author nothing.
#[test]
fn rectangle_canvas_create_cancel_delete_and_undo() {
    let mut h = board();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    click(&mut h, "Draw");
    click(&mut h, "Draw rectangle on active layer");
    let a = at(&h, -10_000_000, -8_000_000);
    let b = at(&h, 10_000_000, 8_000_000);
    click_canvas_at(&mut h, a);
    h.hover_at(b);
    h.run();
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    h.key_press(Key::Escape);
    h.run();
    assert!(drawings(&h).is_empty());
    click_canvas_at(&mut h, a);
    click_canvas_at(&mut h, b);
    assert_eq!(h.state().session.revision(), revision + 1);
    let graphic = drawings(&h)[0].clone();
    assert!(graphic.closed);
    assert_eq!(graphic.points.len(), 4);
    assert!(h.state().session.project().unwrap().boards().next().unwrap().setup().is_none());
    let after = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.key_press(Key::Escape);
    h.run();
    let corner = at(&h, graphic.points[0].x_nm, graphic.points[0].y_nm);
    click_canvas_at(&mut h, corner);
    assert_eq!(h.state().views.active.board.drawing.selected, Some(graphic.id.to_string()));
    h.key_press(Key::Delete);
    h.run();
    assert!(drawings(&h).is_empty());
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), after);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Open polylines finish with Enter, close on their first point, and retain arbitrary vertices.
#[test]
fn lines_open_close_vertex_drag_and_stale_cancellation() {
    let mut h = board();
    click(&mut h, "Draw");
    click(&mut h, "Draw lines on active layer");
    let positions = [at(&h, -15_000_000, -8_000_000), at(&h, 10_000_000, -8_000_000), at(&h, 15_000_000, 8_000_000)];
    for pos in positions {
        click_canvas_at(&mut h, pos);
        h.run_steps(20);
    }
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(drawings(&h).len(), 1, "state {:?}, message {:?}", h.state().views.active.board.drawing, h.state().message);
    assert!(!drawings(&h)[0].closed);
    assert_eq!(drawings(&h)[0].points.len(), 3);
    h.key_press(Key::Escape);
    h.run();
    let graphic = drawings(&h)[0].clone();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let a = at(&h, graphic.points[1].x_nm, graphic.points[1].y_nm);
    let b = at(&h, graphic.points[1].x_nm + 2_000_000, graphic.points[1].y_nm - 2_000_000);
    h.hover_at(a);
    h.run();
    h.drag_at(a);
    h.run();
    h.hover_at(b);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    h.drop_at(b);
    h.run();
    let edited = drawings(&h)[0].clone();
    assert_ne!(edited.points[1], graphic.points[1]);
    assert_eq!(edited.points[0], graphic.points[0]);
    assert_eq!(edited.points[2], graphic.points[2]);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    click(&mut h, "Draw");
    click(&mut h, "Draw lines on active layer");
    for pos in positions {
        click_canvas_at(&mut h, pos);
        h.run_steps(20);
    }
    click_canvas_at(&mut h, positions[0]);
    assert_eq!(drawings(&h).len(), 2);
    assert!(drawings(&h).iter().any(|drawing| drawing.closed));
    click_canvas_at(&mut h, positions[0]);
    h.state_mut().session.apply("project.rename", &json!({"name":"Changed during preview"})).unwrap();
    h.run();
    let concurrent = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click_canvas_at(&mut h, positions[1]);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), concurrent);
}

/// With the view's snapping off, Board Outline lines put each vertex at the pointer.
#[test]
fn snap_off_draws_outline_vertices_at_the_pointer() {
    let mut h = board();
    let id = h.state().views.active.id();
    h.state_mut().set_view_snap(id, false);
    click(&mut h, "Draw");
    click(&mut h, "Draw lines on active layer");
    let positions = [at(&h, -15_000_000, -8_000_000), at(&h, 10_000_000, -3_000_000), at(&h, 4_000_000, 8_000_000)].map(|p| p + egui::vec2(3.0, 2.0));
    for pos in positions {
        click_canvas_at(&mut h, pos);
        h.run_steps(20);
    }
    h.key_press(Key::Enter);
    h.run();
    let rect = h.get_by_label("PCB canvas").rect();
    let expected: Vec<_> = positions.iter().map(|&pos| h.state().views.active.camera.unsnapped(pos, rect)).collect();
    assert_eq!(drawings(&h)[0].points, expected);
    assert!(expected.iter().all(|p| p.x_nm % h.state().views.active.camera.snap_nm() != 0));
}

/// Whether the most recent frame painted a Board Outline path through this screen point.
fn painted_path_through(h: &Harness<'_, PcbApp>, point: egui::Pos2) -> bool {
    h.output().shapes.iter().any(|shape| {
        matches!(&shape.shape, egui::Shape::Path(path) if path.fill == egui::Color32::TRANSPARENT
            && path.points.iter().any(|p| p.distance(point) < 0.5))
    })
}

/// Releasing a vertex drag paints the reshaped edge in the commit frame, without springing back.
#[test]
fn committed_board_edge_reshape_never_paints_the_previous_shape() {
    let mut h = board();
    let layer = h.state().views.active.board.active_layer.clone().unwrap();
    let revision = h.state().session.revision();
    h.state_mut().run(
        ADD_DRAWING,
        &json!({"layer":layer,"points":[{"x_nm":0,"y_nm":0},{"x_nm":10_160_000,"y_nm":0}],"closed":false,"expected_revision":revision}),
    );
    h.run();
    let a = at(&h, 10_160_000, 0);
    let b = at(&h, 10_160_000, 5_080_000);
    h.hover_at(a);
    h.run();
    h.drag_at(a);
    h.run();
    h.hover_at(b);
    h.run();
    assert!(painted_path_through(&h, b), "the drag previews the new vertex");
    // Release alone: `drop_at` also queues PointerGone, and `step` would paint that later frame.
    h.event(egui::Event::PointerButton { pos: b, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.step();
    assert_eq!(drawings(&h)[0].points[1], Point { x_nm: 10_160_000, y_nm: 5_080_000 }, "the release frame commits");
    assert!(painted_path_through(&h, b), "the release frame paints the committed vertex");
    assert!(!painted_path_through(&h, a), "the release frame does not paint the old vertex");
}

/// Hidden geometry cannot be selected, and hiding a layer cancels an in-progress vertex move.
#[test]
fn layer_visibility_is_view_only_and_cancels_editing() {
    let mut h = board();
    click(&mut h, "Draw");
    click(&mut h, "Draw rectangle on active layer");
    let a = at(&h, -10_000_000, -8_000_000);
    let b = at(&h, 10_000_000, 8_000_000);
    click_canvas_at(&mut h, a);
    click_canvas_at(&mut h, b);
    h.key_press(Key::Escape);
    h.run();
    let graphic = drawings(&h)[0].clone();
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.hover_at(a);
    h.run();
    h.drag_at(a);
    h.run();
    h.hover_at(a + egui::vec2(20., 20.));
    h.run();
    h.state_mut().views.active.board.hidden_layers.insert(graphic.layer.to_string());
    h.run();
    h.drop_at(a + egui::vec2(20., 20.));
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
    assert!(h.state().views.active.board.drawing.selected.is_none());
    click_canvas_at(&mut h, a);
    assert!(h.state().views.active.board.drawing.selected.is_none());
}

/// Live engine commands and canvas edits share the same board, revision checks and undo history.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn live_drawing_command_shares_gui_history() {
    let mut h = board();
    let ctx = h.ctx.clone();
    let revision = h.state().session.revision();
    let board = h.state().session.project().unwrap().board_target().unwrap().board;
    let layer = h.state().views.active.board.active_layer.clone().unwrap();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    {
        let mut editor = crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx };
        let request = json!({"method":"engine.execute","params":{"command":ADD_DRAWING,"params":{"board":board,"layer":layer,"points":[{"x_nm":-10_000_000,"y_nm":0},{"x_nm":10_000_000,"y_nm":0}],"closed":false,"expected_revision":revision}}});
        let updated = pcbcraft_mcp::live::call_editor(&mut editor, &request).unwrap();
        assert_eq!(updated["project"]["boards"][0]["drawings"].as_array().unwrap().len(), 1);
        assert!(pcbcraft_mcp::live::call_editor(&mut editor, &request).is_err());
    }
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Layer control addresses a view, shares the GUI handler, and never consumes document history.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn live_layer_choices_preserve_document_and_cancel_preview() {
    let mut h = board();
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    let layer = h.state().views.active.board.active_layer.clone().unwrap();
    let before = h.state().session.inspect();
    click(&mut h, "Draw");
    click(&mut h, "Draw rectangle on active layer");
    let a = at(&h, 0, 0);
    click_canvas_at(&mut h, a);
    assert!(h.state().views.active.board.drawing.source().is_some());
    h.state_mut().run_window_command(&ctx, "view.set_layer", &json!({"view":view,"layer":layer,"visible":false})).unwrap();
    h.run();
    assert!(h.state().views.active.board.drawing.source().is_none());
    assert!(h.state().views.active.board.hidden_layers.contains(&layer));
    assert_eq!(h.state().session.inspect(), before);
    assert!(h.state_mut().run_window_command(&ctx, "view.set_layer", &json!({"view":view,"layer":"unknown","active":true})).is_err());
    assert_eq!(h.state().session.inspect(), before);
}

/// Whole-graphic moves retain shape, undo once, and never commit after release over chrome.
#[test]
fn drawing_moves_and_panel_release_use_one_captured_edit() {
    let mut h = board();
    click(&mut h, "Draw");
    click(&mut h, "Draw rectangle on active layer");
    let a = at(&h, -10_000_000, -8_000_000);
    let b = at(&h, 10_000_000, 8_000_000);
    click_canvas_at(&mut h, a);
    click_canvas_at(&mut h, b);
    h.key_press(Key::Escape);
    h.run();
    let graphic = drawings(&h)[0].clone();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click_canvas_at(&mut h, a);
    h.key_press(Key::M);
    h.run();
    assert!(h.state().views.active.board.drawing.source().is_some());
    let destination = a + egui::vec2(60., 50.);
    h.hover_at(destination);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    click_canvas_at(&mut h, destination);
    let moved = drawings(&h)[0].clone();
    assert_eq!(moved.id, graphic.id);
    let delta = (moved.points[0].x_nm - graphic.points[0].x_nm, moved.points[0].y_nm - graphic.points[0].y_nm);
    assert_ne!(delta, (0, 0));
    for (after, before) in moved.points.iter().zip(&graphic.points) {
        assert_eq!((after.x_nm - before.x_nm, after.y_nm - before.y_nm), delta);
    }
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    h.hover_at(a);
    h.run();
    h.drag_at(a);
    h.run();
    h.hover_at(destination);
    h.run();
    h.drop_at(h.get_by_label("Choose workspace").rect().center());
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    assert!(h.state().views.active.board.drawing.source().is_none());
}

/// The same Draw rectangle authors conductive segments on copper and physical-width graphics
/// on technical layers, using the shared revision-checked commands and one undo step each.
#[test]
fn draw_rectangle_uses_the_active_layer_and_preserves_physical_width() {
    let mut h = board();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
    h.run();
    for copper in [true, false] {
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
                if copper {
                    layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper
                } else {
                    layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Silkscreen
                }
            })
            .unwrap()
            .id
            .to_string();
        h.state_mut().views.active.board.set_layer(&layer, true, None);
        h.run();
        click(&mut h, "Draw");
        click(&mut h, "Draw rectangle on active layer");
        let before = h.state().session.snapshot().unwrap();
        let revision = h.state().session.revision();
        let first = at(&h, -10_160_000, -10_160_000);
        click_canvas_at(&mut h, first);
        let second = at(&h, 10_160_000, 10_160_000);
        click_canvas_at(&mut h, second);
        assert_eq!(h.state().session.revision(), revision + 1);
        let view = h.state().session.project().unwrap().boards().next().unwrap();
        if copper {
            assert_eq!(view.tracks().len(), 4);
            assert!(view.drawings().is_empty());
            assert!(view.tracks().iter().all(|t| t.layer.to_string() == layer && t.width_nm == 250_000));
        } else {
            let items = view.drawings();
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].layer.to_string(), layer);
            assert_eq!(items[0].stroke_nm, Some(250_000));
        }
        let saved = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        assert_eq!(encode_documents(pcbcraft_engine::persistence::decode_documents(&saved).unwrap()).unwrap(), saved);
        h.key_press(Key::Escape);
        h.run();
        click(&mut h, "Undo");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), encode_documents(before).unwrap());
    }
}

/// Moving a curved Board Outline drawing on the canvas preserves its circular-arc edges and
/// translates both vertices and arc centers together in one undoable edit.
#[test]
fn moving_curved_drawing_on_canvas_preserves_and_translates_arcs() {
    let mut h = board();
    let layer = h.state().views.active.board.active_layer.clone().unwrap();
    let revision = h.state().session.revision();
    h.state_mut().run(
        ADD_DRAWING,
        &json!({
            "layer":layer,
            "points":[{"x_nm":-5_000_000,"y_nm":0},{"x_nm":5_000_000,"y_nm":0}],
            "arcs":[
                {"edge":0,"center":{"x_nm":0,"y_nm":0},"direction":"clockwise"},
                {"edge":1,"center":{"x_nm":0,"y_nm":0},"direction":"clockwise"}
            ],
            "closed":true,
            "expected_revision":revision
        }),
    );
    h.run();
    let graphic = drawings(&h)[0].clone();
    assert_eq!(graphic.arcs.len(), 2);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let a = at(&h, -5_000_000, 0);
    click_canvas_at(&mut h, a);
    h.key_press(Key::M);
    h.run();
    assert!(h.state().views.active.board.drawing.source().is_some());
    let destination = a + egui::vec2(60., 50.);
    h.hover_at(destination);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    click_canvas_at(&mut h, destination);
    let moved = drawings(&h)[0].clone();
    assert_eq!(moved.id, graphic.id);
    assert_eq!(moved.arcs.len(), 2);
    let delta = (moved.points[0].x_nm - graphic.points[0].x_nm, moved.points[0].y_nm - graphic.points[0].y_nm);
    assert_ne!(delta, (0, 0));
    for (after, before) in moved.points.iter().zip(&graphic.points) {
        assert_eq!((after.x_nm - before.x_nm, after.y_nm - before.y_nm), delta);
    }
    for (after, before) in moved.arcs.iter().zip(&graphic.arcs) {
        assert_eq!(after.edge, before.edge);
        assert_eq!(after.direction, before.direction);
        assert_eq!((after.center.x_nm - before.center.x_nm, after.center.y_nm - before.center.y_nm), delta);
    }
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}
