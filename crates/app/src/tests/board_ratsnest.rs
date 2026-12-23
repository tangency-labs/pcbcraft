//! Accepted connections remain a presentation overlay over the actual physical board.
use super::*;
use pcbcraft_engine::schematic::Point;
use pcbcraft_engine::{
    CONNECT_PINS, PLACE_FOOTPRINT, PLACE_SYMBOL, SET_FOOTPRINT_TRANSFORM, board::update::INITIALIZE_BASELINE, persistence::encode_documents,
};

/// Author and accept one connection through production commands before opening its PCB view.
pub(super) fn board<'a>(accept: bool) -> Harness<'a, PcbApp> {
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
        h.state_mut().run(PLACE_FOOTPRINT, &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"2","2":"1"},"x_nm":index*10_000_000,"y_nm":0,"expected_revision":revision}));
    }
    let revision = h.state().session.revision();
    h.state_mut().run(
        CONNECT_PINS,
        &json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[1],"terminal":"1"},"expected_revision":revision}),
    );
    if accept {
        let revision = h.state().session.revision();
        h.state_mut().run(INITIALIZE_BASELINE, &json!({"expected_revision":revision}));
    }
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h.query_all_by_label("Fit board").next().unwrap().click();
    h.run();
    h
}

/// Extract only the chrome-owned thin accepted-connection strokes from the PCB canvas.
pub(super) fn airwires(h: &Harness<'_, PcbApp>) -> Vec<[egui::Pos2; 2]> {
    let canvas = h.get_by_label("PCB canvas").rect();
    h.output()
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::LineSegment { points, stroke }
                if shape.clip_rect == canvas
                    && stroke.width == 1.
                    && stroke.color == pcbcraft_chrome::canvas_scheme::active().ratsnest.gamma_multiply(0.55) =>
            {
                Some(*points)
            }
            _ => None,
        })
        .collect()
}

/// Bounded CPU probe for comparing the same accepted board and route gesture across revisions.
/// Time only the frame that adopts each changed tip. Count painted tip-to-pad lines outside
/// the timer: the static baseline keeps its pad-to-pad line instead of rebuilding a live tree.
#[test]
fn ratsnest_tree_and_changed_route_samples() {
    use std::{hint::black_box, time::Instant};

    let (mut h, _) = super::board_ratsnest_nets::two_nets();
    let (start, end) = {
        let project = h.state().session.project().unwrap();
        let board = project.board_view(project.board_target().unwrap()).unwrap();
        let pads: Vec<_> = board.footprints().map(|fp| fp.pads.iter().find(|pad| pad.number == "2").unwrap().center).collect();
        assert_eq!(board.ratsnest().unwrap().lines.len(), 2);
        let mut samples = Vec::new();
        for batch in 0..24 {
            let now = Instant::now();
            for _ in 0..100 {
                black_box(board.ratsnest().unwrap());
            }
            let ns = now.elapsed().as_nanos();
            if batch >= 4 {
                samples.push(ns / 100);
            }
        }
        println!("board.ratsnest ns/build (100 per batch): {samples:?}");
        (pads[0], pads[1])
    };
    let rect = h.get_by_label("PCB canvas").rect();
    let from = h.state().views.active.camera.screen(start, rect);
    let to = h.state().views.active.camera.screen(end, rect);
    h.key_press(Key::X);
    h.run();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    }
    h.run();
    assert_eq!(h.state().views.active.board.tracks.fixed_route_points().unwrap(), &[start]);
    let mut samples = Vec::new();
    let mut live = 0;
    let mut previous = start;
    for index in 0..24 {
        let fraction = if index % 2 == 0 { 0.35 } else { 0.65 };
        h.hover_at(from.lerp(to, fraction));
        let (elapsed, tip) = (0..40)
            .find_map(|_| {
                let now = Instant::now();
                h.step();
                let elapsed = now.elapsed().as_nanos();
                let tip = *h.state().views.active.board.tracks.preview_route_points()?.last()?;
                (tip != previous && tip != start).then_some((elapsed, tip))
            })
            .expect("the accepted route must adopt a different tip");
        previous = tip;
        if index >= 4 {
            samples.push(elapsed);
            let at = h.state().views.active.camera.screen(tip, rect);
            if airwires(&h).iter().any(|[a, b]| (a.distance(at) < 1.5 && b.distance(to) < 1.5) || (b.distance(at) < 1.5 && a.distance(to) < 1.5)) {
                live += 1;
            }
        }
    }
    println!("changed route ns/frame: {samples:?}; painted changed tip to destination: {live}/20");
}

/// Replace a draft text field through its actual input control.
fn type_field(h: &mut Harness<'_, PcbApp>, label: &str, value: &str) {
    use egui::accesskit::Role;
    h.get_by_role_and_label(Role::TextInput, label).click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.get_by_role_and_label(Role::TextInput, label).type_text(value);
    h.run();
}
/// Preview on the real PCB properties panel, compare live MCP, and cancel without an edit.
#[test]
fn board_reference_preview_uses_the_shared_command_and_never_renames() {
    let mut h = board(true);
    h.set_size(egui::vec2(1400., 650.));
    h.state_mut().browser.open = false;
    let snapshot = h.state().session.snapshot().unwrap();
    let target = snapshot.board_target().unwrap();
    let footprint = snapshot.board_view(target).unwrap().footprint_ids().next().unwrap();
    let revision = h.state().session.revision();
    {
        let app = h.state_mut();
        app.views.select_board_reference(footprint.clone(), &app.session, app.preferences.selection_follow);
    }
    h.run();
    click(&mut h, "Rename…");
    type_field(&mut h, "Reference", "R50");
    click(&mut h, "Preview rename");
    h.get_by_label("Shared reference: R1 → R50");
    assert!(h.query_all_by_label("Rename…").next().is_none(), "opening a new draft must not reset the active proposal");
    #[cfg(not(target_arch = "wasm32"))]
    {
        let ctx = egui::Context::default();
        let request = json!({"method":"engine.execute","params":{"command":pcbcraft_engine::PREVIEW_REFERENCE_RENAME,"params":{
            "board":target.board,"footprint":footprint,"reference":"R50","expected_revision":revision},"inspect":false}});
        let response = pcbcraft_mcp::live::call_editor(&mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx }, &request).unwrap();
        let changes = response["back_annotation_preview"]["changes"].as_array().unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0]["before"], "R1");
        assert_eq!(changes[0]["after"], "R50");
    }
    type_field(&mut h, "Reference", "R2");
    assert!(h.query_all_by_label("Shared reference: R1 → R50").next().is_none());
    click(&mut h, "Preview rename");
    h.get_by_label("another component is already R2");
    click(&mut h, "Cancel rename");
    click(&mut h, "Rename…");
    assert!(h.query_all_by_label("another component is already R2").next().is_none());
    click(&mut h, "Preview rename");
    h.get_by_label("No reference change");
    assert_eq!(h.state().session.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
}

/// Text selection exposes local properties and owner airwires while physical edit selection stays empty.
#[test]
fn reference_selection_highlights_its_owner_and_protects_footprint_geometry() {
    let mut h = board(true);
    h.state_mut().browser.open = false;
    h.state_mut().views.active.board.set_ratsnest_visibility(false);
    h.run();
    let project = h.state().session.snapshot().unwrap();
    let target = project.board_target().unwrap();
    let footprint = project.board_view(target).unwrap().footprints().next().unwrap();
    let id = footprint.id.clone();
    let pads = footprint.pads.clone();
    let pose = (footprint.position, footprint.rotation, footprint.bottom);
    let model_point = footprint.graphics.iter().find(|graphic| graphic.reference).unwrap().points[0];
    let canvas = h.get_by_label("PCB canvas").rect();
    let point = h.state().views.active.camera.screen(model_point, canvas);
    let revision = h.state().session.revision();
    click_canvas_at(&mut h, point);
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().views.active.board.reference.selected.as_ref(), Some(&id));
    assert!(h.state().views.active.board.selection.is_empty());
    h.get_by_label("Silkscreen text");
    assert!(h.query_all_by_label("Printed text").next().is_none());
    assert!(
        h.output()
            .shapes
            .iter()
            .any(|shape| matches!(&shape.shape,egui::Shape::LineSegment {stroke,..} if stroke.width == 1.5 && stroke.color == pcbcraft_chrome::canvas_scheme::active().selection))
    );
    assert!(h.state().views.active.board.hidden_layers.contains(crate::editor_view::RATSNEST_KEY));
    let schematic = h.state().session.inspect()["project"]["schematic"].clone();
    click(&mut h, "Use part reference");
    type_field(&mut h, "Printed text", "Power input");
    type_field(&mut h, "Height", "1.6 mm");
    type_field(&mut h, "Stroke", "0.16 mm");
    assert_eq!(h.state().session.revision(), revision, "typed fields remain a draft");
    click(&mut h, "Apply changes");
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(h.state().session.inspect()["project"]["schematic"], schematic);
    let snapshot = h.state().session.snapshot().unwrap();
    let changed = snapshot.board_view(target).unwrap().footprints().find(|footprint| footprint.id == id).unwrap();
    assert_eq!(changed.reference_appearance.text, "Power input");
    assert_eq!(changed.reference_appearance.size.height_nm, 1_600_000);
    assert_eq!(changed.pads, pads);
    click(&mut h, "Rename…");
    type_field(&mut h, "Reference", "R99");
    click(&mut h, "Rename part");
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    let snapshot = h.state().session.snapshot().unwrap();
    let changed = snapshot.board_view(target).unwrap().footprints().find(|footprint| footprint.id == id).unwrap();
    assert_eq!(changed.reference, "R99");
    assert_eq!(changed.reference_appearance.text, "Power input");
    h.key_press(Key::R);
    h.run();
    let snapshot = h.state().session.snapshot().unwrap();
    let rotated = snapshot.board_view(target).unwrap().footprints().find(|footprint| footprint.id == id).unwrap();
    assert_eq!(rotated.reference_appearance.rotation, 90);
    assert_eq!((rotated.position, rotated.rotation, rotated.bottom), pose);
    assert_eq!(rotated.pads, pads);
    h.key_press(Key::Delete);
    h.run();
    let snapshot = h.state().session.snapshot().unwrap();
    let hidden = snapshot.board_view(target).unwrap().footprints().find(|footprint| footprint.id == id).unwrap();
    assert!(!hidden.reference_appearance.visible);
    assert_eq!(hidden.pads, pads);
    assert_eq!(snapshot.board_view(target).unwrap().footprints().count(), 2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    click(&mut h, "Reset silkscreen");
    let snapshot = h.state().session.snapshot().unwrap();
    let reset = snapshot.board_view(target).unwrap().footprints().find(|footprint| footprint.id == id).unwrap();
    assert!(reset.reference_text.is_none());
    assert_eq!(reset.reference_appearance.text, "R99");
    assert_eq!(reset.reference_appearance.size.height_nm, 1_000_000);
    assert_eq!((reset.position, reset.rotation, reset.bottom), pose);
    click(&mut h, "Draw");
    click(&mut h, "Draw lines on active layer");
    let canvas = h.get_by_label("PCB canvas").rect();
    click_canvas_at(&mut h, canvas.center_top() + egui::vec2(0., 100.));
    assert!(h.state().views.active.board.reference.selected.is_none(), "An outline tool replaces the text edit target");
}

/// Text rotation follows the screen on both placement sides and in a mirrored board view.
#[test]
fn reference_rotation_is_counterclockwise_on_screen_for_both_sides() {
    for bottom in [false, true] {
        for flipped in [false, true] {
            let mut h = board(true);
            let snapshot = h.state().session.snapshot().unwrap();
            let footprint = snapshot.board_view(snapshot.board_target().unwrap()).unwrap().footprints().next().unwrap().id;
            let revision = h.state().session.revision();
            h.state_mut().run(
                SET_FOOTPRINT_TRANSFORM,
                &json!({"footprint":footprint,"x_nm":0,"y_nm":0,"rotation":0,"side":if bottom {"back"} else {"front"},"expected_revision":revision}),
            );
            let revision = h.state().session.revision();
            h.state_mut().run(
                pcbcraft_engine::SET_FOOTPRINT_REFERENCE_TEXT,
                &json!({"footprint":footprint,"appearance":null,"offset":{"x_nm":-10_000_000,"y_nm":-10_000_000},"expected_revision":revision}),
            );
            assert!(h.state().message.is_none(), "{:?}", h.state().message);
            let policy = h.state().preferences.selection_follow;
            let app = h.state_mut();
            app.views.active.camera.set_mirrored(flipped);
            app.views.select_board_reference(footprint, &app.session, policy);
            h.run();
            let direction = |h: &Harness<'_, PcbApp>| {
                let snapshot = h.state().session.snapshot().unwrap();
                let placement = snapshot.board_view(snapshot.board_target().unwrap()).unwrap().footprints().next().unwrap();
                let points = &placement.graphics.iter().find(|graphic| graphic.reference).unwrap().points;
                let rect = h.get_by_label("PCB canvas").rect();
                let camera = &h.state().views.active.camera;
                camera.screen(points[1], rect) - camera.screen(points[0], rect)
            };
            let before = direction(&h);
            h.key_press(Key::R);
            h.run();
            let after = direction(&h);
            assert!(before.x * after.y - before.y * after.x < 0., "bottom={bottom}, flipped={flipped}");
            h.key_press_modifiers(Modifiers::SHIFT, Key::R);
            h.run();
            assert!((direction(&h) - before).length() < 0.01);
        }
    }
}

/// Dirty property drafts survive unrelated edits, refuse stale submission and retain rename errors.
#[test]
fn reference_properties_refuse_stale_drafts_and_duplicate_component_names() {
    let mut h = board(true);
    let id = h
        .state()
        .session
        .snapshot()
        .unwrap()
        .board_view(h.state().session.project().unwrap().board_target().unwrap())
        .unwrap()
        .footprints()
        .next()
        .unwrap()
        .id;
    let policy = h.state().preferences.selection_follow;
    let app = h.state_mut();
    app.views.select_board_reference(id.clone(), &app.session, policy);
    h.run();
    click(&mut h, "Use part reference");
    type_field(&mut h, "Printed text", "Pending print");
    let revision = h.state().session.revision();
    h.state_mut().run(SET_FOOTPRINT_TRANSFORM, &json!({"footprint":id,"x_nm":1_000_000,"y_nm":0,"rotation":0,"expected_revision":revision}));
    h.run();
    h.get_by_label("The board changed. Reload properties to continue.");
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    assert!(h.query_all_by_label("Apply changes").next().is_none());
    click(&mut h, "Reload properties");
    h.run();
    click(&mut h, "Rename…");
    type_field(&mut h, "Reference", "R2");
    click(&mut h, "Rename part");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
    assert!(h.state().message.is_some());
    h.get_by_label("Cancel rename");
    type_field(&mut h, "Reference", "R42");
    click(&mut h, "Rename part");
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    h.get_by_label("Silkscreen text");
}

/// Addressed reference selection uses stable correspondence, and renaming finds its owning sheet.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn live_reference_selection_and_rename_reach_a_component_on_another_sheet() {
    let mut h = board(false);
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::sheets::CREATE_SHEET, &json!({"name":"Power","expected_revision":revision}));
    let snapshot = h.state().session.snapshot().unwrap();
    let main = snapshot.sheet_target();
    let power = snapshot.sheets().nth(1).unwrap().target;
    let revision = h.state().session.revision();
    h.state_mut().run(PLACE_SYMBOL, &json!({"sheet":power.id(),"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":revision}));
    let snapshot = h.state().session.snapshot().unwrap();
    let scoped = snapshot.for_sheet(power).unwrap();
    let symbol = scoped.symbols().last().unwrap().id();
    let revision = h.state().session.revision();
    h.state_mut().run(PLACE_FOOTPRINT, &json!({"sheet":power.id(),"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":20_000_000,"y_nm":0,"expected_revision":revision}));
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    let snapshot = h.state().session.snapshot().unwrap();
    let footprint = snapshot.board_view(snapshot.board_target().unwrap()).unwrap().footprints().last().unwrap().id;
    let main_symbols = snapshot.for_sheet(main).unwrap().symbols().to_vec();
    let board = h.state().views.active.id();
    let ctx = h.ctx.clone();
    h.state_mut().run_window_command(&ctx, "view.set_workspace", &json!({"view":board.0,"workspace":"schematic","placement":"beside"})).unwrap();
    h.run();
    let schematic =
        h.state_mut().views.all_mut().find(|view| view.workspace == crate::editor_view::Workspace::Schematic && view.id() != board).unwrap().id();
    h.state_mut().run_window_command(&ctx, "view.open_sheet", &json!({"view":schematic.0,"sheet":power.id()})).unwrap();
    let schematic = h.state_mut().views.all_mut().find(|view| view.target() == Some(crate::editor_view::DocumentTarget::Sheet(power))).unwrap().id();
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    assert!(
        h.state_mut().run_window_command(&ctx, "view.select_footprints", &json!({"view":board.0,"footprints":[],"element":"reference"})).is_err()
    );
    h.state_mut()
        .run_window_command(&ctx, "view.select_footprints", &json!({"view":board.0,"footprints":[footprint],"element":"reference"}))
        .unwrap();
    h.run();
    assert!(h.state().views.view(board).unwrap().board.selection.is_empty());
    assert_eq!(h.state().views.view(board).unwrap().board.reference.selected.as_ref(), Some(&footprint));
    assert_eq!(h.state().views.highlight_for(schematic, &h.state().session).single_symbol(), Some(symbol.as_str()));
    assert!(h.state().views.view(schematic).unwrap().schematic.selection.is_empty());
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
    h.state_mut().views.bind(board);
    h.run();
    click(&mut h, "Rename…");
    type_field(&mut h, "Reference", "R88");
    click(&mut h, "Rename part");
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    let snapshot = h.state().session.snapshot().unwrap();
    let scoped = snapshot.for_sheet(power).unwrap();
    assert_eq!(scoped.reference(scoped.symbols().last().unwrap()), "R88");
    assert_eq!(snapshot.for_sheet(main).unwrap().symbols(), main_symbols);
}

/// Real canvas strokes use engine-mapped centers, remain behind pads and track authored transforms/Undo.
#[test]
fn ratsnest_projects_accepted_pad_centers_and_recomputes_after_move_and_undo() {
    let mut h = board(true);
    assert_eq!(airwires(&h).len(), 1);
    h.get_by_label("Board Outline · 1 airwire");
    let wire_index = h.output().shapes.iter().position(|shape| matches!(&shape.shape, egui::Shape::LineSegment { stroke, .. } if stroke.width == 1. && stroke.color == pcbcraft_chrome::canvas_scheme::active().ratsnest.gamma_multiply(0.55))).unwrap();
    let pad_index = h
        .output()
        .shapes
        .iter()
        .position(|shape| matches!(&shape.shape, egui::Shape::Path(path) if path.fill == pcbcraft_chrome::canvas_scheme::active().copper_front))
        .unwrap();
    assert!(wire_index < pad_index);

    let canvas = h.get_by_label("PCB canvas").rect();
    let cached = h.state().views.active.board.ratsnest_cache.as_ref().unwrap().1.clone();
    let line = &cached.lines[0];
    assert_eq!(
        airwires(&h)[0],
        [h.state().views.active.camera.screen(line.from.position, canvas), h.state().views.active.camera.screen(line.to.position, canvas)]
    );
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    let footprint = line.from.footprint.clone();
    h.state_mut()
        .run(SET_FOOTPRINT_TRANSFORM, &json!({"footprint":footprint,"x_nm":5_000_000,"y_nm":4_000_000,"rotation":90,"expected_revision":revision}));
    h.run();
    let moved = h.state().views.active.board.ratsnest_cache.as_ref().unwrap().1.clone();
    assert_ne!(cached.lines, moved.lines);
    assert_eq!(cached.source, moved.source);
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(h.state().views.active.board.ratsnest_cache.as_ref().unwrap().1.as_ref(), cached.as_ref());
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::DELETE_FOOTPRINTS, &json!({"footprints":[line.from.footprint],"expected_revision":revision}));
    h.run();
    assert!(airwires(&h).is_empty());
    assert_eq!(h.state().views.active.board.ratsnest_cache.as_ref().unwrap().1.missing.len(), 1);
    h.get_by_label("Board Outline · 0 airwires · 1 missing endpoint");
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    let after_undo = h.state().views.active.board.ratsnest_cache.as_ref().unwrap().1.clone();
    h.state_mut().views.active.camera.center_on(pcbcraft_engine::schematic::Point { x_nm: 2_000_000, y_nm: 1_000_000 });
    h.run();
    assert!(Arc::ptr_eq(&h.state().views.active.board.ratsnest_cache.as_ref().unwrap().1, &after_undo));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// The local toggle is restored per view, uses the live command handler too, and never edits the design.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn ratsnest_visibility_is_saved_per_view_and_exposed_to_live_control() {
    let mut h = board(true);
    let before = h.state().session.inspect();
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click(&mut h, "Ratsnest");
    assert!(airwires(&h).is_empty());
    for action in ["Isolate active", "Show all"] {
        click(&mut h, action);
        assert!(h.state().views.active.board.hidden_layers.contains("ratsnest"));
        assert!(airwires(&h).is_empty());
    }
    let saved = h.state().views.active.saved_state(&h.state().session).unwrap();
    let mut restored = crate::editor_view::EditorView::from_state(ViewId(99), &saved, &h.state().session);
    restored.sync(&h.state().session);
    assert!(restored.board.hidden_layers.contains("ratsnest"));
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    h.state_mut().run_window_command(&ctx, "view.set_ratsnest_visibility", &json!({"view":view,"visible":true})).unwrap();
    h.run();
    assert_eq!(airwires(&h).len(), 1);
    assert!(restored.board.hidden_layers.contains("ratsnest"));
    assert!(h.state_mut().run_window_command(&ctx, "view.set_ratsnest_visibility", &json!({"view":999,"visible":false})).is_err());
    h.set_size(egui::vec2(760., 560.));
    h.run();
    h.get_by_label("Net names").scroll_to_me();
    h.run();
    let checkbox = h.get_by_label("Ratsnest").rect();
    let visibility = h.get_by_label("Show all").rect();
    let net_names = h.get_by_label("Net names").rect();
    let net_colors = h.get_by_label("Net colors").rect();
    let right = h.get_by_label("Close Layers").rect().right();
    let dim = h.get_by_label("Dim inactive layers").rect();
    assert!(net_names.top() >= visibility.bottom());
    assert!(dim.top() >= net_names.bottom());
    assert!((checkbox.center().y - dim.center().y).abs() < 2.);
    assert!(checkbox.left() >= dim.right());
    assert!((net_colors.center().y - net_names.center().y).abs() < 2.);
    assert!(net_colors.left() >= net_names.right());
    assert!(net_colors.right() <= right, "the Net colors control exceeds the compact Layers panel: {net_colors:?}, right edge {right}");
    assert!(checkbox.right() <= right);
    // Match the renderer’s scissor rounding at the harness’s 1× pixel scale.
    for label in ["Net names", "Net colors", "Ratsnest", "Dim inactive layers"] {
        h.get_by_label(label).scroll_to_me();
        h.run();
        assert!(
            h.output().shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text)
                if text.galley.text() == label && !text.galley.elided && shape.clip_rect.round().contains_rect(text.visual_bounding_rect()))),
            "{label} should paint in full in the Layers panel"
        );
    }
    h.get_by_label("Ratsnest").scroll_to_me();
    h.run();
    assert!(h.get_by_label("Ratsnest").rect().bottom() < 540.);
    h.get_by_label("Ratsnest").click();
    h.run();
    assert!(airwires(&h).is_empty(), "the Ratsnest control stays clickable in the compact Layers panel");
    h.get_by_label("Net colors").scroll_to_me();
    h.run();
    h.get_by_label("Net colors").click();
    h.run();
    assert!(!h.state().views.active.board.net_colors_visible(), "the Net colors control stays clickable in the compact Layers panel");
    assert_eq!(h.state().session.inspect(), before);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
}

/// The shafts of the force-vector arrows on the PCB canvas, from footprint origin to arrowhead.
fn force_vectors(h: &Harness<'_, PcbApp>) -> Vec<[egui::Pos2; 2]> {
    let canvas = h.get_by_label("PCB canvas").rect();
    h.output()
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::LineSegment { points, stroke }
                if shape.clip_rect == canvas && stroke.width == 1.5 && stroke.color == pcbcraft_chrome::canvas_scheme::active().ratsnest =>
            {
                Some(*points)
            }
            _ => None,
        })
        .collect()
}

/// Force vectors are a view-local overlay, off by default, shared by the Layers card, its live
/// target, the window command and editor inspection. Each part of the accepted pair points at
/// the other, the arrow reaching the position where their airwire is shortest, and showing the
/// arrows never edits the design or its saved bytes.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn force_vectors_are_view_local_and_exposed_to_live_control() {
    let mut h = board(true);
    h.state_mut().automation.observing = true;
    h.run();
    let before = h.state().session.inspect();
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    assert!(!h.state().views.active.board.force_vectors_visible(), "force vectors are off by default");
    assert!(force_vectors(&h).is_empty());
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    let handle = format!("board_layers:{view}:force_vectors");
    let targets = h.state_mut().automation_command(&ctx, "ui.handles", &json!({"window":0,"prefix":handle})).unwrap();
    assert!(targets["handles"].as_array().unwrap().iter().any(|target| target["name"] == handle.as_str() && target["enabled"] == true), "{targets}");

    click(&mut h, "Force vectors");
    assert!(h.state().views.active.board.force_vectors_visible());
    let arrows = force_vectors(&h);
    assert_eq!(arrows.len(), 2, "one arrow per connected part: {arrows:?}");
    // The parts sit side by side with matching pads joined, so each is pulled straight along
    // the airwire onto the other's pad: the shaft plus its 10 px head spans the airwire.
    let wire = airwires(&h);
    assert_eq!(wire.len(), 1);
    let span = (wire[0][1].x - wire[0][0].x).abs();
    assert!(span > 20., "the fitted board shows the airwire at a readable size: {span}");
    assert!(arrows.iter().any(|[from, to]| to.x > from.x), "one part is pulled right: {arrows:?}");
    assert!(arrows.iter().any(|[from, to]| to.x < from.x), "the other is pulled left: {arrows:?}");
    for [from, to] in &arrows {
        assert!((to.y - from.y).abs() < 1., "the pull is horizontal: {from:?} -> {to:?}");
        assert!(((to.x - from.x).abs() + 10. - span).abs() < 1., "the arrow reaches the shortest position: {from:?} -> {to:?}, span {span}");
    }
    for action in ["Isolate active", "Show all"] {
        click(&mut h, action);
        assert!(h.state().views.active.board.force_vectors_visible(), "{action} keeps the force vectors");
    }

    let saved = h.state().views.active.saved_state(&h.state().session).unwrap();
    let mut restored = crate::editor_view::EditorView::from_state(ViewId(99), &saved, &h.state().session);
    restored.sync(&h.state().session);
    assert!(restored.board.force_vectors_visible());
    let inspect = crate::window_commands::inspect_editor(h.state());
    let board = inspect["views"].as_array().unwrap().iter().find(|view| view["workspace"] == "board").unwrap();
    assert_eq!(board["board"]["force_vectors_visible"], true);

    h.state_mut().run_window_command(&ctx, "view.set_force_vectors", &json!({"view":view,"visible":false})).unwrap();
    h.run();
    assert!(!h.state().views.active.board.force_vectors_visible());
    assert!(force_vectors(&h).is_empty());
    h.state_mut().run_window_command(&ctx, "view.set_force_vectors", &json!({"view":view,"visible":true})).unwrap();
    h.run();
    assert_eq!(force_vectors(&h).len(), 2);
    assert!(h.state_mut().run_window_command(&ctx, "view.set_force_vectors", &json!({"view":999,"visible":true})).is_err());
    assert_eq!(h.state().session.inspect(), before);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
}

/// Moving footprints suppress their force vectors during both single-footprint and group-move
/// previews, including dimension followers even when preview hatching is off, while stationary
/// footprints keep theirs unless they depend on a single-footprint draft.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn force_vectors_suppress_moving_footprints_in_group_move_and_keep_stationary() {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let positions = [(0, 0), (10_000_000, 15_000_000), (20_000_000, 0)];
    let mut symbols = Vec::new();
    for (index, (x_nm, y_nm)) in positions.into_iter().enumerate() {
        let revision = h.state().session.revision();
        h.state_mut().run(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":index as i64 * 10_000_000,"y_nm":0,"expected_revision":revision}));
        let symbol = h.state().session.project().unwrap().symbols().last().unwrap().id();
        symbols.push(symbol.clone());
        let revision = h.state().session.revision();
        h.state_mut().run(
            PLACE_FOOTPRINT,
            &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"2","2":"1"},"x_nm":x_nm,"y_nm":y_nm,"expected_revision":revision}),
        );
    }
    for (a, b, pin) in [(0, 1, "1"), (1, 2, "2")] {
        let revision = h.state().session.revision();
        h.state_mut().run(
            CONNECT_PINS,
            &json!({"from":{"symbol":symbols[a],"terminal":pin},"to":{"symbol":symbols[b],"terminal":pin},"expected_revision":revision}),
        );
    }
    let revision = h.state().session.revision();
    h.state_mut()
        .run(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":revision}));
    let revision = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BASELINE, &json!({"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h.query_all_by_label("Fit board").next().unwrap().click();
    h.run();
    h.state_mut().views.active.board.set_force_vectors_visible(true);
    h.run();

    let (ids, origins, pad1s, silk_layer) = {
        let snapshot = h.state().session.snapshot().unwrap();
        let board = snapshot.board_view(snapshot.board_target().unwrap()).unwrap();
        let fps: Vec<_> = board.footprints().collect();
        assert_eq!(fps.len(), 3);
        let silk = board.layers().into_iter().find(|l| l.purpose == pcbcraft_engine::board::setup::LayerPurpose::Silkscreen).unwrap().id.to_string();
        (
            [fps[0].id.clone(), fps[1].id.clone(), fps[2].id.clone()],
            [fps[0].position, fps[1].position, fps[2].position],
            [
                fps[0].pads.iter().find(|p| p.number == "1").unwrap().center,
                fps[1].pads.iter().find(|p| p.number == "1").unwrap().center,
                fps[2].pads.iter().find(|p| p.number == "1").unwrap().center,
            ],
            silk,
        )
    };
    let screen = |h: &Harness<'_, PcbApp>, point: Point| {
        let canvas = h.get_by_label("PCB canvas").rect();
        h.state().views.active.camera.screen(point, canvas)
    };

    // Idle board (including with a multi-footprint selection) shows all three force vectors.
    assert_eq!(force_vectors(&h).len(), 3);
    h.state_mut().views.active.board.selection = [ids[0].clone(), ids[1].clone()].into();
    h.run();
    assert_eq!(force_vectors(&h).len(), 3);

    // Group-moving R1 and R2 suppresses their arrows while keeping stationary R3's arrow.
    h.hover_at(screen(&h, origins[0]));
    h.run();
    h.key_press(Key::M);
    h.run();
    assert!(h.state().views.active.board.movement.active());
    assert_eq!(force_vectors(&h).len(), 1, "moving group members hide arrows before pointer motion");
    h.hover_at(screen(&h, Point { x_nm: origins[0].x_nm + 3_000_000, y_nm: origins[0].y_nm }));
    h.run();
    let arrows = force_vectors(&h);
    assert_eq!(arrows.len(), 1, "only the stationary footprint keeps its arrow during a group move: {arrows:?}");
    let r3_screen = screen(&h, origins[2]);
    assert!(arrows[0][0].distance(r3_screen) < 1.5, "remaining arrow belongs to stationary R3: {:?} vs {r3_screen:?}", arrows[0]);
    h.key_press(Key::Escape);
    h.run();
    assert!(!h.state().views.active.board.movement.active());
    assert_eq!(force_vectors(&h).len(), 3);

    // Group-moving all connected footprints suppresses every arrow.
    h.state_mut().views.active.board.selection = ids.iter().cloned().collect();
    h.hover_at(screen(&h, origins[0]));
    h.run();
    h.key_press(Key::M);
    h.run();
    assert!(h.state().views.active.board.movement.active());
    assert!(force_vectors(&h).is_empty(), "all moving footprints suppress their arrows");
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(force_vectors(&h).len(), 3);

    // With the idle cache warm, moving R1 hides R2's stale target even though R2 also
    // connects to R3 on a separate net. R3 is not on R1's net and keeps its arrow.
    h.state_mut().views.active.board.selection = [ids[0].clone()].into();
    h.hover_at(screen(&h, origins[0]));
    h.run();
    h.key_press(Key::M);
    h.run();
    assert!(h.state().views.active.board.draft.is_some());
    h.hover_at(screen(&h, Point { x_nm: origins[0].x_nm + 3_000_000, y_nm: origins[0].y_nm }));
    h.run();
    let arrows = force_vectors(&h);
    assert_eq!(arrows.len(), 1);
    assert!(arrows[0][0].distance(screen(&h, origins[2])) < 1.5, "only R3 keeps its arrow: {arrows:?}");
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(force_vectors(&h).len(), 3);

    // A dimension follower moving with a group also suppresses its arrow even with hatching off.
    h.state_mut().preferences.hatch_unconfirmed_previews = false;
    click_ribbon(&mut h, "Add a dimension between two features", "Place", "Dimension");
    click_ribbon(&mut h, "Add dimensions as driving", "Place", "Driving");
    let p0 = screen(&h, pad1s[0]);
    let p2 = screen(&h, pad1s[2]);
    click_canvas_at(&mut h, p0);
    click_canvas_at(&mut h, p2);
    assert_eq!(h.state().message, None, "driving dimension should succeed");
    h.key_press(Key::Escape);
    // Hide the dimension overlay so its 1.5 px lines are not mistaken for force-vector shafts.
    h.state_mut().views.active.board.set_dimensions_visible(false);
    h.run();
    assert_eq!(force_vectors(&h).len(), 3);

    let rev = h.state().session.revision();
    let d0 = Point { x_nm: 0, y_nm: -4_000_000 };
    let d1 = Point { x_nm: 3_000_000, y_nm: -2_000_000 };
    let d2 = Point { x_nm: d1.x_nm, y_nm: d0.y_nm };
    let d3 = Point { x_nm: d0.x_nm, y_nm: d1.y_nm };
    h.state_mut().run(
        pcbcraft_engine::ADD_DRAWING,
        &json!({"layer":silk_layer,"points":[d0, d2, d1, d3],"closed":true,"stroke_nm":250_000,"expected_revision":rev}),
    );
    assert_eq!(h.state().message, None);
    h.run();
    let drawing_id = h.state().session.project().unwrap().boards().next().unwrap().drawings()[0].id;
    {
        let board = &mut h.state_mut().views.active.board;
        board.selection = [ids[0].clone()].into();
        board.drawing.select_many([drawing_id].into());
    }
    h.hover_at(screen(&h, origins[0]));
    h.run();
    h.key_press(Key::M);
    h.run();
    assert!(h.state().views.active.board.movement.active());
    h.hover_at(screen(&h, Point { x_nm: origins[0].x_nm + 3_000_000, y_nm: origins[0].y_nm }));
    h.run();
    let arrows = force_vectors(&h);
    assert_eq!(arrows.len(), 1, "selected R1 and follower R3 hide arrows; stationary R2 keeps its arrow: {arrows:?}");
    let r2_screen = screen(&h, origins[1]);
    assert!(arrows[0][0].distance(r2_screen) < 1.5, "remaining arrow belongs to stationary R2: {:?} vs {r2_screen:?}", arrows[0]);
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(force_vectors(&h).len(), 3);
}

/// Group-move previews reuse cached ratsnest and force vectors across unchanged preview draws,
/// skip moving footprints before solving, and only re-solve stationary footprints whose incident
/// airwires changed.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn force_vectors_cache_group_move_previews_and_skip_moving_footprints() {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let positions = [(0, 0), (10_000_000, 15_000_000), (20_000_000, 0), (0, 30_000_000), (20_000_000, 30_000_000)];
    let mut symbols = Vec::new();
    for (index, (x_nm, y_nm)) in positions.into_iter().enumerate() {
        let revision = h.state().session.revision();
        h.state_mut().run(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":index as i64 * 10_000_000,"y_nm":0,"expected_revision":revision}));
        let symbol = h.state().session.project().unwrap().symbols().last().unwrap().id();
        symbols.push(symbol.clone());
        let revision = h.state().session.revision();
        h.state_mut().run(
            PLACE_FOOTPRINT,
            &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"2","2":"1"},"x_nm":x_nm,"y_nm":y_nm,"expected_revision":revision}),
        );
    }
    for (a, b, pin) in [(0, 1, "1"), (1, 2, "2"), (3, 4, "1")] {
        let revision = h.state().session.revision();
        h.state_mut().run(
            CONNECT_PINS,
            &json!({"from":{"symbol":symbols[a],"terminal":pin},"to":{"symbol":symbols[b],"terminal":pin},"expected_revision":revision}),
        );
    }
    let revision = h.state().session.revision();
    h.state_mut()
        .run(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":revision}));
    let revision = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BASELINE, &json!({"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h.query_all_by_label("Fit board").next().unwrap().click();
    h.run();
    h.state_mut().views.active.board.set_force_vectors_visible(true);
    h.run();

    let (ids, origins) = {
        let snapshot = h.state().session.snapshot().unwrap();
        let board = snapshot.board_view(snapshot.board_target().unwrap()).unwrap();
        let fps: Vec<_> = board.footprints().collect();
        assert_eq!(fps.len(), 5);
        (
            [fps[0].id.clone(), fps[1].id.clone(), fps[2].id.clone(), fps[3].id.clone(), fps[4].id.clone()],
            [fps[0].position, fps[1].position, fps[2].position, fps[3].position, fps[4].position],
        )
    };
    let screen = |h: &Harness<'_, PcbApp>, point: Point| {
        let canvas = h.get_by_label("PCB canvas").rect();
        h.state().views.active.camera.screen(point, canvas)
    };

    assert_eq!(force_vectors(&h).len(), 5);
    assert_eq!(h.state().views.active.board.force_vectors_solved, 5);
    h.run();
    assert_eq!(h.state().views.active.board.force_vectors_solved, 5, "unchanged idle redraw reuses cached force vectors");

    // Start a group move of R1 and R2; before pointer motion, the preview reuses the idle cache.
    h.state_mut().views.active.board.selection = [ids[0].clone(), ids[1].clone()].into();
    h.hover_at(screen(&h, origins[0]));
    h.run();
    h.key_press(Key::M);
    h.run();
    assert!(h.state().views.active.board.movement.active());
    assert_eq!(force_vectors(&h).len(), 3);
    assert_eq!(h.state().views.active.board.movement.ratsnest_builds, 0, "initial group preview reuses idle ratsnest");
    assert_eq!(h.state().views.active.board.movement.force_vectors_solved, 0, "initial group preview reuses idle forces");

    // Moving R1 and R2 updates only affected stationary R3; moving R1/R2 are skipped before solving
    // and unrelated stationary R4/R5 reuse their cached force vectors.
    let shifted = Point { x_nm: origins[0].x_nm + 3_000_000, y_nm: origins[0].y_nm };
    h.hover_at(screen(&h, shifted));
    h.run();
    assert_eq!(force_vectors(&h).len(), 3);
    assert_eq!(h.state().views.active.board.movement.ratsnest_builds, 1);
    assert_eq!(h.state().views.active.board.movement.force_vectors_solved, 1);

    // Repeated redraws with the same preview snapshot (including sub-grid pointer motion) do no
    // ratsnest or force-vector solver work.
    h.run();
    h.hover_at(screen(&h, shifted) + egui::vec2(0.1, 0.1));
    h.run();
    assert_eq!(h.state().views.active.board.movement.ratsnest_builds, 1, "unchanged group preview reuses cached ratsnest");
    assert_eq!(h.state().views.active.board.movement.force_vectors_solved, 1, "unchanged group preview reuses cached forces");
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(force_vectors(&h).len(), 5);
    assert_eq!(h.state().views.active.board.force_vectors_solved, 5, "cancelling group move keeps idle force cache");

    // Moving all connected footprints on a cold cache solves zero footprints.
    h.state_mut().views.active.board.selection = ids.iter().cloned().collect();
    h.hover_at(screen(&h, origins[0]));
    h.run();
    h.state_mut().views.active.board.force_vectors_cache = None;
    h.key_press(Key::M);
    h.run();
    assert!(h.state().views.active.board.movement.active());
    h.hover_at(screen(&h, Point { x_nm: origins[0].x_nm + 3_000_000, y_nm: origins[0].y_nm }));
    h.run();
    h.run();
    assert!(force_vectors(&h).is_empty());
    assert_eq!(h.state().views.active.board.movement.force_vectors_solved, 1, "fully moving group solves zero footprints");
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(force_vectors(&h).len(), 5);
    let solved_before_single = h.state().views.active.board.force_vectors_solved;

    // A cold single-footprint move skips the moving footprint before solving, and Escape solves
    // only that one missing footprint when returning to idle.
    h.state_mut().views.active.board.selection = [ids[0].clone()].into();
    h.hover_at(screen(&h, origins[0]));
    h.run();
    h.state_mut().views.active.board.force_vectors_cache = None;
    h.key_press(Key::M);
    h.run();
    assert!(h.state().views.active.board.draft.is_some());
    assert_eq!(force_vectors(&h).len(), 3, "R2 depends on the draft; R3, R4 and R5 remain visible");
    assert_eq!(h.state().views.active.board.force_vectors_solved, solved_before_single + 4);
    h.run();
    assert_eq!(h.state().views.active.board.force_vectors_solved, solved_before_single + 4);
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(force_vectors(&h).len(), 5);
    assert_eq!(h.state().views.active.board.force_vectors_solved, solved_before_single + 5);
}

/// During a single-footprint pointer drag, every stationary footprint on the moved footprint's
/// affected nets hides its stale force arrow, including non-adjacent parts on a multi-pin net
/// and parts on a routed net where the dragged footprint has no direct accepted airwire, while
/// unrelated nets keep their arrows and Escape restores all of them.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn force_vectors_hide_all_affected_net_parts_during_single_footprint_drag() {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let positions = [(0, 0), (10_000_000, 5_000_000), (20_000_000, 0), (0, 25_000_000), (20_000_000, 25_000_000)];
    let mut symbols = Vec::new();
    for (index, (x_nm, y_nm)) in positions.into_iter().enumerate() {
        let revision = h.state().session.revision();
        h.state_mut().run(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":index as i64 * 10_000_000,"y_nm":0,"expected_revision":revision}));
        let symbol = h.state().session.project().unwrap().symbols().last().unwrap().id();
        symbols.push(symbol.clone());
        let revision = h.state().session.revision();
        h.state_mut().run(
            PLACE_FOOTPRINT,
            &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"2","2":"1"},"x_nm":x_nm,"y_nm":y_nm,"expected_revision":revision}),
        );
    }
    // Put R1, R2 and R3 on one 3-part net (MST edges R1-R2 and R2-R3, no direct R1-R3 airwire),
    // and R4-R5 on an unrelated net.
    for (a, b) in [(0, 1), (1, 2), (3, 4)] {
        let revision = h.state().session.revision();
        h.state_mut().run(
            CONNECT_PINS,
            &json!({"from":{"symbol":symbols[a],"terminal":"1"},"to":{"symbol":symbols[b],"terminal":"1"},"expected_revision":revision}),
        );
    }
    let revision = h.state().session.revision();
    h.state_mut()
        .run(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":revision}));
    let revision = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BASELINE, &json!({"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h.query_all_by_label("Fit board").next().unwrap().click();
    h.run();
    h.state_mut().views.active.board.set_force_vectors_visible(true);
    h.run();

    let (ids, origins, r1_r2_pads, top_copper) = {
        use pcbcraft_engine::board::setup::{LayerPurpose, Side};
        let snapshot = h.state().session.snapshot().unwrap();
        let board = snapshot.board_view(snapshot.board_target().unwrap()).unwrap();
        let fps: Vec<_> = board.footprints().collect();
        assert_eq!(fps.len(), 5);
        let top = board.layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front)).unwrap().id.to_string();
        (
            [fps[0].id.clone(), fps[1].id.clone(), fps[2].id.clone(), fps[3].id.clone(), fps[4].id.clone()],
            [fps[0].position, fps[1].position, fps[2].position, fps[3].position, fps[4].position],
            [fps[0].pads.iter().find(|p| p.number == "2").unwrap().center, fps[1].pads.iter().find(|p| p.number == "2").unwrap().center],
            top,
        )
    };
    {
        let ratsnest = h.state().views.active.board.ratsnest_cache.as_ref().expect("accepted ratsnest cached").1.clone();
        assert!(
            !ratsnest.lines.iter().any(|line| {
                (line.from.footprint == ids[0] && line.to.footprint == ids[2]) || (line.from.footprint == ids[2] && line.to.footprint == ids[0])
            }),
            "R1 and R3 must not share a direct accepted airwire"
        );
    }
    let screen = |h: &Harness<'_, PcbApp>, point: Point| {
        let canvas = h.get_by_label("PCB canvas").rect();
        h.state().views.active.camera.screen(point, canvas)
    };
    let assert_only_r4_r5 = |h: &Harness<'_, PcbApp>, context: &str| {
        let arrows = force_vectors(h);
        assert_eq!(arrows.len(), 2, "{context}: only unrelated R4 and R5 should keep arrows: {arrows:?}");
        let r4 = screen(h, origins[3]);
        let r5 = screen(h, origins[4]);
        assert!(arrows.iter().any(|arrow| arrow[0].distance(r4) < 1.5), "{context}: missing R4 arrow: {arrows:?}");
        assert!(arrows.iter().any(|arrow| arrow[0].distance(r5) < 1.5), "{context}: missing R5 arrow: {arrows:?}");
    };

    assert_eq!(force_vectors(&h).len(), 5);

    // 1. Multi-pin net pointer drag: dragging R1 past R3 hides both direct neighbor R2 and
    // non-adjacent same-net R3, even when the Ratsnest overlay itself is hidden.
    let from = screen(&h, origins[0]);
    let to = screen(&h, Point { x_nm: 25_000_000, y_nm: 0 });
    h.hover_at(from);
    h.run();
    h.event(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.step();
    h.event(egui::Event::PointerMoved(to));
    h.run();
    assert!(h.state().views.active.board.draft.as_ref().is_some_and(|draft| draft.footprint == ids[0] && draft.position != origins[0]));
    assert_only_r4_r5(&h, "multi-pin drag with ratsnest visible");

    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    h.state_mut().run_window_command(&ctx, "view.set_ratsnest_visibility", &json!({"view":view,"visible":false})).unwrap();
    h.run();
    h.run();
    assert_only_r4_r5(&h, "multi-pin drag with ratsnest hidden");
    assert!(
        h.state().views.active.board.live_ratsnest_cache.movement.is_some(),
        "affected-net move cache must stay warm while force vectors are visible with ratsnest hidden"
    );

    h.key_press(Key::Escape);
    h.run();
    h.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.run();
    assert!(h.state().views.active.board.draft.is_none());
    assert!(h.state().views.active.board.live_ratsnest_cache.movement.is_none());
    assert_eq!(force_vectors(&h).len(), 5);

    // 2. Routed net with no direct accepted airwire on R1: routing R1-R2 leaves only R2-R3 as an
    // accepted airwire on net 0, yet dragging R1 still hides both R2 and R3.
    h.state_mut().run_window_command(&ctx, "view.set_ratsnest_visibility", &json!({"view":view,"visible":true})).unwrap();
    let revision = h.state().session.revision();
    let corner = Point { x_nm: r1_r2_pads[0].x_nm, y_nm: r1_r2_pads[1].y_nm };
    h.state_mut().run(
        pcbcraft_engine::ADD_TRACKS,
        &json!({"layer":top_copper,"width_nm":250_000,"points":[r1_r2_pads[0], corner, r1_r2_pads[1]],"expected_revision":revision}),
    );
    assert_eq!(h.state().message, None);
    h.run();
    {
        let ratsnest = h.state().views.active.board.ratsnest_cache.as_ref().expect("accepted ratsnest cached").1.clone();
        assert!(
            !ratsnest.lines.iter().any(|line| line.from.footprint == ids[0] || line.to.footprint == ids[0]),
            "routed R1 must have no direct accepted airwires"
        );
    }
    assert_eq!(force_vectors(&h).len(), 4);

    let from = screen(&h, origins[0]);
    let to = screen(&h, Point { x_nm: 3_000_000, y_nm: 0 });
    h.hover_at(from);
    h.run();
    h.event(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.step();
    h.event(egui::Event::PointerMoved(to));
    h.run();
    assert!(h.state().views.active.board.draft.as_ref().is_some_and(|draft| draft.footprint == ids[0] && draft.position != origins[0]));
    assert_only_r4_r5(&h, "routed R1 drag");

    h.key_press(Key::Escape);
    h.run();
    h.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.run();
    assert!(h.state().views.active.board.draft.is_none());
    assert_eq!(force_vectors(&h).len(), 4);
}

/// Proposed connections are neither drawn nor counted until the board has accepted inputs.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn ratsnest_controls_and_counts_are_unavailable_before_acceptance() {
    let mut h = board(false);
    assert!(airwires(&h).is_empty());
    assert!(h.query_all_by_label("Ratsnest").next().is_none());
    assert!(h.state().views.active.board.ratsnest_cache.is_none());
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    let before = h.state().session.inspect();
    assert!(h.state_mut().run_window_command(&ctx, "view.set_ratsnest_visibility", &json!({"view":view,"visible":true})).is_err());
    assert!(h.query_all_by_label("Force vectors").next().is_none());
    assert!(h.state_mut().run_window_command(&ctx, "view.set_force_vectors", &json!({"view":view,"visible":true})).is_err());
    assert!(!h.state().views.active.board.force_vectors_visible());
    assert_eq!(h.state().session.inspect(), before);
}

/// The owner leader is independent of electrical airwires and follows a disposable text move.
#[test]
fn reference_owner_link_follows_moving_text_without_a_ratsnest() {
    let mut h = board(false);
    h.state_mut().browser.open = false;
    let snapshot = h.state().session.snapshot().unwrap();
    let target = snapshot.board_target().unwrap();
    let footprint = snapshot.board_view(target).unwrap().footprints().next().unwrap();
    let id = footprint.id;
    let position = footprint.position;
    let policy = h.state().preferences.selection_follow;
    let app = h.state_mut();
    app.views.select_board_reference(id, &app.session, policy);
    h.run();
    assert!(h.state().views.active.board.ratsnest_cache.is_none());
    let canvas = h.get_by_label("PCB canvas").rect();
    let owner = h.state().views.active.camera.screen(position, canvas);
    let marker = |h: &Harness<'_, PcbApp>| {
        h.output().shapes.iter().any(|shape| {
        matches!(&shape.shape, egui::Shape::Circle(circle) if circle.center.distance(owner) < 0.01 && circle.radius==3. && circle.fill==egui::Color32::TRANSPARENT)
    })
    };
    assert!(marker(&h), "Selected ink links to the physical footprint without electrical airwires");
    let text = footprint.graphics.iter().find(|graphic| graphic.reference).unwrap().points[0];
    let at = h.state().views.active.camera.screen(text, canvas);
    h.hover_at(at);
    h.run();
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.key_press(Key::M);
    h.run();
    h.hover_at(at + egui::vec2(80., -30.));
    h.run();
    assert!(h.state().views.active.board.reference_drag.is_some());
    assert!(marker(&h), "The owner endpoint stays on the footprint during a text move");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
}

/// Compact forms align labels and controls and retain their actions below the scrolling fields.
#[test]
fn reference_properties_align_controls_and_keep_actions_visible_in_short_hosts() {
    let mut h = board(true);
    h.state_mut().browser.open = false;
    let snapshot = h.state().session.snapshot().unwrap();
    let id = snapshot.board_view(snapshot.board_target().unwrap()).unwrap().footprints().next().unwrap().id;
    let policy = h.state().preferences.selection_follow;
    let app = h.state_mut();
    app.views.select_board_reference(id, &app.session, policy);
    h.set_size(egui::vec2(1000., 520.));
    h.run();
    let height = h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Height").rect();
    let font = h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Font").rect();
    assert!((height.left() - font.left()).abs() < 1.);
    assert!((height.right() - font.right()).abs() < 1.);
    for label in ["Apply changes", "Reset silkscreen"] {
        let rect = h.get_by_label(label).rect();
        assert!(rect.top() > height.bottom() && rect.bottom() < 500., "{label}: {rect:?}");
    }
    assert!(h.query_all_by_label("Override text size").next().is_none());
}

/// Copper labels are view-owned presentation. GUI, live commands and restored split views
/// use one visibility handler without touching bytes, revisions or the other view's choice.
#[test]
fn net_names_visibility_is_local_restorable_and_survives_layer_actions() {
    let mut h = board(true);
    let before = h.state().session.inspect();
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click(&mut h, "Net names");
    assert!(h.state().views.active.board.hidden_layers.contains("net_names"));
    for action in ["Isolate active", "Show all"] {
        click(&mut h, action);
        assert!(h.state().views.active.board.hidden_layers.contains("net_names"));
    }
    let saved = h.state().views.active.saved_state(&h.state().session).unwrap();
    let mut restored = crate::editor_view::EditorView::from_state(ViewId(99), &saved, &h.state().session);
    restored.sync(&h.state().session);
    assert!(restored.board.hidden_layers.contains("net_names"));
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    h.state_mut().run_window_command(&ctx, "view.set_net_names_visibility", &json!({"view":view,"visible":true})).unwrap();
    h.run();
    assert!(!h.state().views.active.board.hidden_layers.contains("net_names"));
    assert!(restored.board.hidden_layers.contains("net_names"));
    assert!(h.state_mut().run_window_command(&ctx, "view.set_net_names_visibility", &json!({"view":999,"visible":false})).is_err());
    h.set_size(egui::vec2(760., 560.));
    h.run();
    assert!(h.get_by_label("Net names").rect().bottom() < 540.);
    h.get_by_label("Net names").scroll_to_me();
    h.run();
    assert!(h.get_by_label("Net names").rect().top() >= h.get_by_label("Show all").rect().bottom());
    assert_eq!(h.state().session.inspect(), before);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
}

/// The normal footprint and cursor placement share the view-local Net names preference.
/// Hiding it removes only the second pad line and does not edit the accepted board or preview.
#[test]
fn placement_preview_respects_net_name_visibility() {
    let mut h = board(true);
    h.state_mut().browser.open = false;
    h.state_mut().views.active.camera.set_zoom(40.);
    let project = h.state().session.snapshot().unwrap();
    let component = project.components().next().unwrap().id();
    let source = h.state().views.active.input(&h.state().session).unwrap();
    h.state_mut().views.active.board.placement = Some(crate::board_canvas::Placement {
        source,
        components: vec![component],
        candidate: project.clone(),
        handoff: false,
        origin: Point { x_nm: 0, y_nm: 0 },
        position: Point { x_nm: 0, y_nm: 0 },
        rotation: 0,
    });
    h.remove_cursor();
    let canvas = h.get_by_label("PCB canvas").rect();
    h.state_mut().views.active.camera.center_on(Point { x_nm: 0, y_nm: 0 });
    h.run();
    let pad_labels = |h: &Harness<'_, PcbApp>| {
        h.output()
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if shape.clip_rect == canvas && text.galley.job.text.contains("Net-") => Some(text.galley.job.text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let visible = pad_labels(&h);
    assert!(visible.len() >= 2, "normal and preview labels must both be exercised: {visible:?}");
    h.state_mut().views.active.board.hidden_layers.insert(crate::editor_view::NET_NAMES_KEY.into());
    h.run();
    assert!(pad_labels(&h).is_empty());
    assert!(h.state().views.active.board.placement.is_some());
    assert!(Arc::ptr_eq(&project, &h.state().session.snapshot().unwrap()));
    h.state_mut().views.active.board.hidden_layers.remove(crate::editor_view::NET_NAMES_KEY);
    h.run();
    assert_eq!(pad_labels(&h), visible);
}

/// Batch renumbering opens a separate preview outside Properties, keeps single-part editing
/// separate, hides internal IDs behind Details, and matches live MCP Apply byte-for-byte.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn board_batch_properties_and_mcp_accept_the_same_proposal() {
    let mut h = board(false);
    let app = h.state_mut();
    app.browser.open = false;
    let symbols: Vec<_> = app.session.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    app.run(pcbcraft_engine::SET_SYMBOL_FIELDS, &json!({"symbol":symbols[0],"reference":"R9","expected_revision":app.session.revision()}));
    app.run(pcbcraft_engine::SET_SYMBOL_FIELDS, &json!({"symbol":symbols[1],"reference":"R8","expected_revision":app.session.revision()}));
    let before = app.session.snapshot().unwrap();
    let target = before.board_target().unwrap();
    let sheet_id = before.sheets().next().unwrap().target.id().to_string();
    let footprint_view = before.board_view(target).unwrap();
    let first_fp = footprint_view.footprints().next().unwrap();
    let first_fp_id = first_fp.id.clone();
    let first_component_id = first_fp.component.clone();
    app.views.select_board_reference(first_fp_id.clone(), &app.session, app.preferences.selection_follow);
    h.run();
    // Single-reference Properties stays focused on that clicked reference, separate from batch renumbering.
    h.get_by_label("Silkscreen text");
    h.get_by_label("Rename…");
    assert!(h.query_by_label("Renumber by position…").is_none());

    click(&mut h, "Board menu");
    click(&mut h, "Renumber by position…");
    assert!(matches!(h.state().dialog, Dialog::BoardRenumber(_)));
    h.get_by_label("Renumber by Position");
    h.get_by_label("2 reference changes");

    // Aligned Before and After columns inside the separate modal, one row per change,
    // with Apply and Cancel together.
    let dialog_rect = pcbcraft_chrome::shell::dialog_rect(&h.ctx, "board_renumber_dialog").unwrap();
    let in_dialog = |label: &str| {
        h.query_all_by_label(label)
            .find(|node| dialog_rect.contains_rect(node.rect()))
            .unwrap_or_else(|| panic!("expected `{label}` inside {dialog_rect:?}"))
            .rect()
    };
    let before_hdr = in_dialog("Before");
    let after_hdr = in_dialog("After");
    let r9 = in_dialog("R9");
    let r1 = in_dialog("R1");
    let r8 = in_dialog("R8");
    let r2 = in_dialog("R2");
    assert!((before_hdr.left() - r9.left()).abs() <= 1.0 && (before_hdr.left() - r8.left()).abs() <= 1.0);
    assert!((after_hdr.left() - r1.left()).abs() <= 1.0 && (after_hdr.left() - r2.left()).abs() <= 1.0);
    assert!(after_hdr.left() > before_hdr.right());
    assert!((r9.center().y - r1.center().y).abs() <= 2.0);
    assert!((r8.center().y - r2.center().y).abs() <= 2.0);
    assert!(r8.top() > r9.bottom());

    let apply_btn = in_dialog("Apply");
    let cancel_btn = in_dialog("Cancel");
    assert!((apply_btn.center().y - cancel_btn.center().y).abs() <= 2.0);

    // Internal IDs stay hidden behind Details until expanded.
    let part_fp_detail = format!("{first_component_id} · {first_fp_id}");
    let symbol_detail = format!("{sheet_id} · {}", symbols[0]);
    assert!(h.query_by_label(&part_fp_detail).is_none());
    assert!(h.query_by_label(&symbol_detail).is_none());
    click(&mut h, "Details");
    h.get_by_label(&part_fp_detail);
    h.get_by_label(&symbol_detail);

    // Cancel discards the preview without changing the design.
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));

    // A fresh preview starts with Details collapsed again; Apply commits as one undoable step.
    click(&mut h, "Board menu");
    click(&mut h, "Renumber by position…");
    assert!(h.query_by_label(&part_fp_detail).is_none());
    click(&mut h, "Apply");
    assert!(matches!(h.state().dialog, Dialog::None));
    let gui = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    assert_ne!(gui, encode_documents(before.clone()).unwrap());
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), encode_documents(before).unwrap());

    let ctx = egui::Context::default();
    let revision = h.state().session.revision();
    let mut editor = crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx };
    let request =
        |command: &str, params: serde_json::Value| json!({"method":"engine.execute","params":{"command":command,"params":params,"inspect":false}});
    let preview = pcbcraft_mcp::live::call_editor(
        &mut editor,
        &request(pcbcraft_engine::PREVIEW_REFERENCE_RENUMBER, json!({"board":target.board,"expected_revision":revision})),
    )
    .unwrap();
    let review = &preview["back_annotation_preview"];
    assert_eq!(review["changes"][0]["before"], "R9");
    assert_eq!(review["changes"][1]["before"], "R8");
    pcbcraft_mcp::live::call_editor(
        &mut editor,
        &request(pcbcraft_engine::APPLY_REFERENCE_RENAME, json!({"board":target.board,"expected_revision":revision,"token":review["token"]})),
    )
    .unwrap();
    assert_eq!(gui, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
}

/// A preview from a detached schematic blocks app-bar dialogs and draws in its source window.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn board_batch_detached_schematic_owns_renumber_preview() {
    let mut h = harness();
    h.state_mut().run("project.new", &json!({"create_board":true}));
    h.run();
    let app = h.state_mut();
    assert_eq!(app.views.active.workspace, Workspace::Schematic);
    let view = app.views.active.id();
    let host = app.views.detach_view(view).unwrap();
    assert_ne!(host, app.views.main);
    app.begin_board_renumber(view).unwrap();
    assert_eq!(app.window_dialog_host(), Some(host));
    assert_eq!(app.dialog_host(), host);
}

/// The Browser board menu opens the same preview, intervening edits disable Apply until refreshed,
/// and engine refusals keep Apply disabled without editing the design.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn board_batch_renumber_dialog_stale_and_error_states() {
    let mut h = board(false);
    let app = h.state_mut();
    let symbol = app.session.project().unwrap().symbols()[0].id();
    app.run(pcbcraft_engine::SET_SYMBOL_FIELDS, &json!({"symbol":symbol,"reference":"R9","expected_revision":app.session.revision()}));
    let target = app.session.project().unwrap().board_target().unwrap();
    let board_row = format!("Board {}", app.session.project().unwrap().board_view(target).unwrap().name());
    h.run();

    open_browser_row(&mut h, &board_row, "Renumber by position…");
    assert!(matches!(h.state().dialog, Dialog::BoardRenumber(_)));
    assert!(!h.get_by_label("Apply").accesskit_node().is_disabled());

    // An intervening edit makes the open preview stale and disables Apply until Preview again.
    let second = h.state().session.project().unwrap().symbols()[1].id();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::SET_SYMBOL_FIELDS, &json!({"symbol":second,"reference":"R7","expected_revision":revision}));
    h.run();
    h.get_by_label("The design changed after this preview. Preview again before applying.");
    assert!(h.get_by_label("Apply").accesskit_node().is_disabled());
    click(&mut h, "Preview again");
    h.get_by_label("2 reference changes");
    assert!(!h.get_by_label("Apply").accesskit_node().is_disabled());
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));

    // A locked designator blocks renumbering; the dialog shows the refusal and disables Apply.
    let revision = h.state().session.revision();
    let lock = json!({"symbol":symbol,"reference":"R9","designator_locked":true,"expected_revision":revision});
    h.state_mut().run(pcbcraft_engine::SET_SYMBOL_FIELDS, &lock);
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    let locked = h.state().session.snapshot().unwrap();
    h.run();
    open_browser_row(&mut h, &board_row, "Renumber by position…");
    assert!(matches!(h.state().dialog, Dialog::BoardRenumber(_)));
    h.get_by_label("R9 has a locked designator");
    assert!(h.get_by_label("Apply").accesskit_node().is_disabled());
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(std::sync::Arc::ptr_eq(&locked, &h.state().session.snapshot().unwrap()));
}
