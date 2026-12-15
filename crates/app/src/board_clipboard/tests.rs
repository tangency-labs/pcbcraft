use super::*;
use crate::tests::{assert_same_content, click, click_canvas_at, harness};
use egui_kittest::{Harness, kittest::Queryable};
use pcbcraft_engine::{ADD_DRAWING, ADD_TRACKS, INITIALIZE_BOARD_SETUP, INITIALIZE_UPDATE_BASELINE, PLACE_FOOTPRINT, PLACE_SYMBOL};
use std::sync::Arc;

/// A command-created native package with accepted logical ownership, opened as a physical editor.
/// The group and split-pane fixtures use an explicit overview scale, independent of startup zoom.
fn board() -> Harness<'static, PcbApp> {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    let app = h.state_mut();
    app.run("project.new", &json!({"name":"PCB clipboard UI", "create_board":true}));
    for (command, params) in [
        (PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0})),
        (PLACE_FOOTPRINT, json!({"symbol":"symbol-2","definition":"resistor-0402","mapping":{"1":"2","2":"1"},"x_nm":0,"y_nm":0})),
        (INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true})),
        (INITIALIZE_UPDATE_BASELINE, json!({})),
    ] {
        let mut params = params;
        params["expected_revision"] = json!(app.session.revision());
        app.run(command, &params);
        assert_eq!(app.message, None);
    }
    app.browser.open = false;
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h.state_mut().views.active.board.layers_collapsed = true;
    h.state_mut().views.active.board.browser_collapsed = true;
    h.state_mut().views.active.board.properties_collapsed = true;
    h.state_mut().select_all_board();
    h.run();
    h.state_mut().views.active.camera.set_zoom(1.0);
    h.state_mut().views.active.camera.center_on(Point { x_nm: 0, y_nm: 0 });
    h.run();
    h
}
/// Read the platform output, proving that the portable payload crosses an OS-text boundary.
fn copy(h: &mut Harness<'_, PcbApp>, cut: bool) -> String {
    h.event(if cut { Event::Cut } else { Event::Copy });
    h.step();
    h.output().platform_output.commands.iter().find_map(|c| if let egui::OutputCommand::CopyText(s) = c { Some(s.clone()) } else { None }).unwrap()
}
/// Count only the current addressed board's physical objects.
fn counts(h: &Harness<'_, PcbApp>) -> (usize, usize, usize, usize) {
    let p = h.state().session.project().unwrap();
    let b = p.board_view(h.state().views.active.board.target.unwrap()).unwrap();
    (b.footprints().count(), b.drawings().len(), b.tracks().len(), b.vias().len())
}
/// Place away from the originals through actual canvas input.
fn place(h: &mut Harness<'_, PcbApp>, x: i64, y: i64) {
    let id = h.state().views.active.id();
    let label = if h.state().views.is_split() { format!("PCB canvas {}", id.0 + 1) } else { "PCB canvas".into() };
    let rect = h.get_by_label(&label).rect();
    let at = h.state().views.active.camera.screen(Point { x_nm: x, y_nm: y }, rect);
    click_canvas_at(h, at);
    h.run();
}

/// Paste keeps orientation visible and rotates relative to the screen. Preview edits stay local,
/// and committing either orientation produces one undoable transaction with the matching angle.
#[test]
fn paste_rotation_follows_the_screen_in_both_board_views() {
    for flipped in [false, true] {
        let mut h = board();
        h.state_mut().views.active.camera.set_mirrored(flipped);
        h.state_mut().duplicate_board_clipboard();
        h.run();
        click(&mut h, "Paste");
        assert!(h.state().views.active.board.clipboard.active());
        assert_eq!(h.query_by_label("Bottom view").is_some(), flipped);
        let before = h.state().session.snapshot().unwrap();
        h.key_press(Key::R);
        h.run();
        assert_eq!(h.state().views.active.board.clipboard.paste.as_ref().unwrap().options.items.quarter_turns, if flipped { 3 } else { 1 });
        h.key_press_modifiers(Modifiers::SHIFT, Key::R);
        h.run();
        assert_eq!(h.state().views.active.board.clipboard.paste.as_ref().unwrap().options.items.quarter_turns, 0);
        assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
        h.key_press(Key::R);
        h.run();
        place(&mut h, 10_160_000, 10_160_000);
        assert_eq!(h.state().message, None);
        let p = h.state().session.project().unwrap();
        let b = p.board_view(h.state().views.active.board.target.unwrap()).unwrap();
        let rotations: Vec<_> = b.footprints().map(|f| f.rotation).collect();
        assert_eq!(rotations, vec![0, if flipped { 270 } else { 90 }]);
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
        assert_same_content(&before, &h.state().session.snapshot().unwrap());
    }
}

/// Measure supersedes a clipboard preview without committing it, and its clicks cannot paste.
/// Starting a route then returns canvas ownership to the authored tool.
#[test]
fn measure_supersedes_clipboard_preview_without_editing() {
    let mut h = board();
    h.state_mut().duplicate_board_clipboard();
    h.run();
    click(&mut h, "Paste");
    assert!(h.state().views.active.board.clipboard.active());
    let before = h.state().session.snapshot().unwrap();
    click(&mut h, "Analyze");
    click(&mut h, "Measure distance");
    assert!(!h.state().views.active.board.clipboard.active());
    assert!(h.state().views.active.board.measure.tool);
    place(&mut h, 10_160_000, 10_160_000);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    h.state_mut().start_route();
    h.run();
    assert!(!h.state().views.active.board.measure.tool);
    assert!(h.state().views.active.board.tracks.tool);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// Independent instances receive self-contained pinned packages and explicit logical counterparts.
#[test]
fn independent_instance_paste_creates_linked_parts_in_one_undo_step() {
    let mut from = board();
    let text = copy(&mut from, false);
    let mut to = board();
    let before = to.state().session.snapshot().unwrap();
    to.event(Event::Paste(text));
    to.run();
    assert!(matches!(to.state().dialog, Dialog::BoardPasteOptions(_)));
    click(&mut to, "Paste");
    assert_eq!(to.state().message, None);
    assert!(to.state().views.active.board.clipboard.active());
    assert!(Arc::ptr_eq(&before, &to.state().session.snapshot().unwrap()));
    place(&mut to, 10_160_000, 10_160_000);
    assert_eq!(to.state().message, None);
    assert_eq!(counts(&to).0, 2);
    assert_eq!(to.state().session.project().unwrap().symbols().len(), 2);
    to.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    to.run();
    assert_same_content(&before, &to.state().session.snapshot().unwrap());
}

/// Same-project Cut moves only the physical placement and reuses its current logical identity.
#[test]
fn cut_relocation_reuses_components_and_ghost_cannot_cut_the_source() {
    let mut h = board();
    let symbols = h.state().session.project().unwrap().symbols().to_vec();
    let text = copy(&mut h, true);
    assert_eq!(counts(&h).0, 0);
    h.event(Event::Paste(text));
    h.run();
    assert!(h.state().views.active.board.clipboard.active());
    let before = h.state().session.snapshot().unwrap();
    h.event(Event::Cut);
    h.key_press_modifiers(Modifiers::COMMAND, Key::D);
    h.run();
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    place(&mut h, 10_160_000, 10_160_000);
    assert_eq!(h.state().message, None);
    assert_eq!(counts(&h).0, 1);
    assert_eq!(h.state().session.project().unwrap().symbols()[0].id(), symbols[0].id());
    assert_eq!(h.state().session.project().unwrap().symbols().len(), 1);
}

/// The native via key event leaves selected footprints untouched; Shift+Delete's Cut event
/// still removes physical placement through the clipboard without deleting logical components.
#[test]
fn via_chord_preserves_selection_while_shift_delete_cut_remains_available() {
    for modifiers in [
        Modifiers { ctrl: true, command: true, shift: true, ..Modifiers::NONE },
        Modifiers { mac_cmd: true, command: true, shift: true, ..Modifiers::NONE },
    ] {
        let mut h = board();
        let before = h.state().session.snapshot().unwrap();
        h.key_press_modifiers(modifiers, Key::X);
        h.run();
        assert!(h.state().views.active.board.tracks.via_tool);
        assert_eq!(counts(&h).0, 1);
        assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    }
    let mut h = board();
    h.event(Event::ModifiersChanged(Modifiers::SHIFT));
    let text = copy(&mut h, true);
    assert_eq!(BoardFragment::from_text(&text).unwrap().counts().0, 1);
    assert_eq!(counts(&h).0, 0);
    assert!(!h.state().views.active.board.tracks.via_tool);
    assert_eq!(h.state().session.project().unwrap().symbols().len(), 1);
}

/// Rotation belongs to the physical group; Escape, stale input and replacement openings discard it.
#[test]
fn board_previews_cancel_without_partial_mutation() {
    for mode in 0..4 {
        let mut h = board();
        // Geometry-only clipboard avoids logical duplication options for this cancellation test.
        let p = h.state().session.project().unwrap();
        let layer = p
            .board_view(p.board_target().unwrap())
            .unwrap()
            .layers()
            .into_iter()
            .find(|l| l.purpose == pcbcraft_engine::board::setup::LayerPurpose::Outline)
            .unwrap()
            .id;
        let revision = h.state().session.revision();
        h.state_mut().run(
            ADD_DRAWING,
            &json!({"layer":layer,"closed":false,"points":[{"x_nm":0,"y_nm":0},{"x_nm":10_160_000,"y_nm":0}],"expected_revision":revision}),
        );
        h.run();
        let project = h.state().session.project().unwrap();
        let drawing = project.board_view(project.board_target().unwrap()).unwrap().drawings()[0].id;
        let fragment = BoardFragment::capture(project, &BoardSelection { drawings: BTreeSet::from([drawing]), ..Default::default() }, false)
            .unwrap()
            .to_text()
            .unwrap();
        h.event(Event::Paste(fragment));
        h.run();
        assert!(h.state().views.active.board.clipboard.active());
        h.key_press(Key::R);
        h.run();
        assert_eq!(h.state().views.active.board.clipboard.paste.as_ref().unwrap().options.items.quarter_turns, 1);
        match mode {
            0 => h.key_press(Key::Escape),
            1 => {
                h.state_mut().session.apply("project.rename", &json!({"name":"Changed"})).unwrap();
            }
            2 => {
                let p = h.state().session.snapshot().unwrap();
                h.state_mut().session.open_snapshot(p);
            }
            _ => h.event(Event::WindowFocused(false)),
        }
        h.run();
        assert!(!h.state().views.active.board.clipboard.active(), "mode {mode}");
        let before = h.state().session.snapshot().unwrap();
        h.run();
        assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    }
}

/// Canvas handlers carry circular arcs through the engine's mixed commands: Select all includes
/// them, a mixed group move starts, Delete and an original-position paste are one undoable step
/// each, and Copy publishes no edit.
#[test]
fn arc_canvas_clipboard_edits_are_single_undoable_steps() {
    use pcbcraft_engine::board::{arc::SET_ARCS, setup::LayerPurpose};

    let mut h = board();
    let app = h.state_mut();
    let target = app.views.active.board.target.unwrap();
    let layers = app.session.project().unwrap().board_view(target).unwrap().layers();
    let outline = layers.iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let copper = layers.iter().find(|l| l.purpose == LayerPurpose::Copper).unwrap().id;
    for y in [10_000_000, 12_000_000] {
        app.session
            .apply(
                ADD_DRAWING,
                &json!({"board":target.board,"layer":outline,"closed":false,
            "points":[{"x_nm":0,"y_nm":y},{"x_nm":10_000_000,"y_nm":y}],"expected_revision":app.session.revision()}),
            )
            .unwrap();
    }
    let linear = app.session.snapshot().unwrap();
    let drawings: BTreeSet<_> = linear.board_view(target).unwrap().drawings().iter().map(|d| d.id).collect();
    let arc = Uuid::from_u128(1);
    app.session
        .apply(
            SET_ARCS,
            &json!({"board":target.board,"arcs":[{
        "id":arc,"layer":copper,"width_nm":250_000,"center":{"x_nm":0,"y_nm":0},
        "start":{"x_nm":5_000_000,"y_nm":0},"end":{"x_nm":0,"y_nm":5_000_000},"direction":"clockwise"}],
        "expected_revision":app.session.revision()}),
        )
        .unwrap();
    let curved = app.session.snapshot().unwrap();
    let external = BoardFragment::capture(&curved, &BoardSelection { arcs: [arc].into(), ..Default::default() }, false).unwrap().to_text().unwrap();
    let ctx = Context::default();
    assert_eq!(summary(&BoardFragment::from_text(&external).unwrap()), "0 footprints · 0 graphics · 0 tracks · 1 circular track · 0 vias");
    // Rotate turns an arc by itself, not while graphics or zones are selected with it.
    let turn = |others: bool| {
        let source = app.views.active.input(&app.session).unwrap();
        crate::board_tracks::arc_turn(curved.board_view(target).unwrap(), &BTreeSet::from([arc]), others, 90, false, source).unwrap()
    };
    assert!(turn(false).is_ok() && turn(true).is_err());

    app.message = None;
    app.select_all_board();
    assert_eq!(app.message, None);
    let all = selection(&app.views.active.board, &curved);
    assert_eq!(all.arcs, BTreeSet::from([arc]));
    assert_eq!(all.drawings, drawings);
    assert!(!all.footprints.is_empty());

    // A group with a footprint is refused on an arc board, because its pads carry straight copper.
    app.views.active.board.move_requested = true;
    let id = app.views.active.id();
    assert!(!app.board_move_ready(&ctx, id, true));
    assert_eq!(app.message.as_deref(), Some(crate::board_canvas::ARC_FOOTPRINT_NOTICE));
    assert!(!app.views.active.board.movement.active());

    // Graphics and an arc form an ordinary rigid group move on an arc board.
    let all = BoardSelection { drawings: drawings.clone(), arcs: BTreeSet::from([arc]), ..Default::default() };
    app.select_board_items(all.clone());
    app.message = None;
    app.views.active.board.move_requested = true;
    assert!(app.board_move_ready(&ctx, id, true));
    assert_eq!(app.message, None);
    assert!(app.views.active.board.movement.active());
    app.views.active.board.movement = Default::default();

    let revision = app.session.revision();
    app.board_clipboard_action(&ctx, Action::Delete);
    assert_eq!(app.message, None);
    assert_eq!(app.session.revision(), revision + 1, "one edit removes graphics and the arc");
    let after = app.session.project().unwrap().board_view(target).unwrap();
    assert!(after.arc_tracks().is_empty() && after.drawings().is_empty());
    app.session.apply("edit.undo", &serde_json::Value::Null).unwrap();
    assert_same_content(&curved, &app.session.snapshot().unwrap());

    app.select_board_items(all);
    let revision = app.session.revision();
    app.board_clipboard_action(&ctx, Action::Copy);
    assert_eq!(app.message, None);
    assert_eq!(app.session.revision(), revision, "Copy is not an edit");

    // An arc fragment pastes at its original position onto a linear board as one step.
    app.session.apply("edit.undo", &serde_json::Value::Null).unwrap();
    assert_same_content(&linear, &app.session.snapshot().unwrap());
    let revision = app.session.revision();
    app.message = None;
    app.receive_prepared_board_clipboard(external, true);
    assert_eq!(app.message, None);
    assert!(matches!(app.dialog, Dialog::None));
    assert_eq!(app.session.revision(), revision + 1);
    let pasted = app.session.project().unwrap().board_view(target).unwrap().arc_tracks().to_vec();
    let [copy] = pasted.as_slice() else { panic!("expected one pasted arc, got {pasted:?}") };
    assert_eq!(
        (copy.start, copy.end, copy.center),
        (Point { x_nm: 5_000_000, y_nm: 0 }, Point { x_nm: 0, y_nm: 5_000_000 }, Point { x_nm: 0, y_nm: 0 })
    );
    assert_eq!(selection(&app.views.active.board, &app.session.snapshot().unwrap()).arcs, BTreeSet::from([copy.id]), "the pasted arc is selected");
    app.session.apply("edit.undo", &serde_json::Value::Null).unwrap();
    assert_same_content(&linear, &app.session.snapshot().unwrap());
}

/// Ordinary drawing actions remain available beside circular copper, and cancellation and history
/// leave the arc unchanged.
#[test]
fn circular_board_clipboard_supports_ordinary_objects() {
    use pcbcraft_engine::board::{arc::SET_ARCS, setup::LayerPurpose};
    let mut h = board();
    let app = h.state_mut();
    let target = app.views.active.board.target.unwrap();
    let layers = app.session.project().unwrap().board_view(target).unwrap().layers();
    let outline = layers.iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let copper = layers.iter().find(|l| l.purpose == LayerPurpose::Copper).unwrap().id;
    app.session
        .apply(
            ADD_DRAWING,
            &json!({"board":target.board,"layer":outline,"closed":false,
        "points":[{"x_nm":0,"y_nm":10_000_000},{"x_nm":10_000_000,"y_nm":10_000_000}],"expected_revision":app.session.revision()}),
        )
        .unwrap();
    let drawing = app.session.project().unwrap().board_view(target).unwrap().drawings()[0].id;
    let selected = BoardSelection { drawings: [drawing].into(), ..Default::default() };
    let plain = BoardFragment::capture(app.session.project().unwrap(), &selected, false).unwrap().to_text().unwrap();
    let arc = Uuid::from_u128(1);
    app.session.apply(SET_ARCS, &json!({"board":target.board,"arcs":[{"id":arc,"layer":copper,"width_nm":250_000,
        "center":{"x_nm":0,"y_nm":0},"start":{"x_nm":5_000_000,"y_nm":0},"end":{"x_nm":0,"y_nm":5_000_000},"direction":"clockwise"}],"expected_revision":app.session.revision()})).unwrap();
    let before = app.session.snapshot().unwrap();
    app.message = None;
    app.select_all_board();
    assert!(selection(&app.views.active.board, &before).drawings.contains(&drawing));
    let ctx = Context::default();
    for action in [Action::Copy, Action::Cut, Action::Duplicate, Action::Delete] {
        app.select_board_items(selected.clone());
        app.message = None;
        app.board_clipboard_action(&ctx, action);
        assert_eq!(app.message, None);
        if matches!(action, Action::Cut | Action::Delete) {
            assert!(app.session.project().unwrap().board_view(target).unwrap().drawings().is_empty());
            app.session.apply("edit.undo", &json!({})).unwrap();
        }
        app.views.active.board.clipboard = Default::default();
        assert_same_content(&before, &app.session.snapshot().unwrap());
    }
    for special in [false, true] {
        app.message = None;
        app.receive_board_clipboard(plain.clone(), special);
        assert_eq!(app.message, None);
        assert!(app.views.active.board.clipboard.active() || matches!(app.dialog, Dialog::BoardPasteOptions(_)));
        app.views.active.board.clipboard = Default::default();
        app.dialog = Dialog::None;
        assert_same_content(&before, &app.session.snapshot().unwrap());
    }
    app.receive_prepared_board_clipboard(plain, true);
    assert_eq!(app.message, None);
    assert_eq!(app.session.project().unwrap().board_view(target).unwrap().drawings().len(), 2);
    app.session.apply("edit.undo", &json!({})).unwrap();
    assert_same_content(&before, &app.session.snapshot().unwrap());
}

/// A live view action exposes the exact selected track without altering the project. A hidden
/// or stale target must not clear a mixed selection or move the camera.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn locate_track_projects_a_single_editable_selection_and_refuses_stale_authority() {
    let mut h = board();
    let app = h.state();
    let target = app.views.active.board.target.unwrap();
    let project = app.session.project().unwrap();
    let layer = project
        .board_view(target)
        .unwrap()
        .layers()
        .iter()
        .find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper)
        .unwrap()
        .id;
    let revision = app.session.revision();
    h.state_mut().run(
        ADD_TRACKS,
        &json!({"layer":layer,"width_nm":250_000,
        "points":[{"x_nm":0,"y_nm":5_000_000},{"x_nm":10_000_000,"y_nm":5_000_000}],"expected_revision":revision}),
    );
    assert_eq!(h.state().message, None);
    h.run();
    let app = h.state_mut();
    let track = app.session.project().unwrap().board_view(target).unwrap().tracks()[0].id;
    app.select_all_board();
    let id = app.views.active.id();
    let args = json!({"view":id.0,"board":target.board,"track":track,"expected_revision":app.session.revision(),
        "history_root_revision":app.session.history_root_revision()});
    let before = app.session.snapshot().unwrap();
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let selection = app.views.active.board.selection.clone();
    let center = app.views.active.camera.center();
    assert!(!selection.is_empty());
    app.views.active.board.hidden_layers.insert(layer.to_string());
    assert!(app.run_window_command(&ctx, "view.locate_track", &args).is_err());
    assert_eq!(app.views.active.board.selection, selection);
    assert_eq!(app.views.active.camera.center(), center);
    app.views.active.board.hidden_layers.remove(&layer.to_string());
    for field in ["expected_revision", "history_root_revision", "board"] {
        let mut stale = args.clone();
        stale[field] = if field == "board" { json!(Uuid::nil()) } else { json!(args[field].as_u64().unwrap() + 1) };
        assert!(app.run_window_command(&ctx, "view.locate_track", &stale).is_err());
        assert_eq!(app.views.active.board.selection, selection);
        assert_eq!(app.views.active.camera.center(), center);
    }
    app.views.active.filters.tracks = false;
    assert!(app.run_window_command(&ctx, "view.locate_track", &args).is_err());
    app.views.active.filters.tracks = true;
    assert_eq!(app.views.active.board.selection, selection);
    app.run_window_command(&ctx, "view.locate_track", &args).unwrap();
    assert!(app.views.active.board.selection.is_empty());
    assert_eq!(app.views.active.board.tracks.selected, [track].into());
    assert_eq!(app.views.active.camera.center(), Point { x_nm: 5_000_000, y_nm: 5_000_000 });
    assert_eq!(app.session.revision(), args["expected_revision"].as_u64().unwrap());
    assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
    let inspection = crate::window_commands::inspect_editor(app);
    let view = inspection["views"].as_array().unwrap().iter().find(|view| view["id"] == args["view"]).unwrap();
    assert_eq!(view["board"]["target"], json!(target));
    assert_eq!(view["board"]["selected_straight_track"], json!(track));

    // A catalog in another host blocks that host, not the board view bound to the main window.
    app.run_window_command(&ctx, "view.open_window", &json!({"view":id.0})).unwrap();
    let host = *app.views.hosts.keys().find(|host| **host != app.views.main).unwrap();
    let other = app.views.hosts[&host].focused;
    app.run_window_command(&ctx, "view.split", &json!({"view":other.0,"split":true})).unwrap();
    let schematic = app.views.hosts[&host].layout.visible_views().into_iter().find(|view| *view != other).unwrap();
    app.views.switch_workspace(schematic, Workspace::Schematic, &app.session);
    app.run_window_command(&ctx, "view.focus", &json!({"view":schematic.0})).unwrap();
    app.run_window_command(&ctx, "window.set_catalog_mode", &json!({"window":host.0,"mode":"expanded"})).unwrap();
    app.run_window_command(&ctx, "window.set_panel", &json!({"window":host.0,"panel":"parts","open":true})).unwrap();
    assert!(app.host_catalog_is_modal(host));
    let mut other_args = args.clone();
    other_args["view"] = json!(other.0);
    assert!(app.run_window_command(&ctx, "view.locate_track", &other_args).is_err());
    app.run_window_command(&ctx, "view.locate_track", &args).unwrap();
    assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
}

/// Mixed visible geometry can be selected, copied and deleted atomically; hidden layers and
/// filters constrain selection without removing any authored data.
#[test]
fn select_all_mixed_items_respects_visibility_and_delete_is_atomic() {
    let mut h = board();
    let p = h.state().session.project().unwrap();
    let layers = p.board_view(p.board_target().unwrap()).unwrap().layers();
    let outline = layers.iter().find(|l| l.purpose == pcbcraft_engine::board::setup::LayerPurpose::Outline).unwrap().id;
    let top = layers.iter().find(|l| l.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper).unwrap().id;
    for (command, mut params) in [
        (ADD_DRAWING, json!({"layer":outline,"closed":false,"points":[{"x_nm":0,"y_nm":10_000_000},{"x_nm":10_000_000,"y_nm":10_000_000}]})),
        (ADD_DRAWING, json!({"layer":outline,"closed":false,"points":[{"x_nm":0,"y_nm":12_000_000},{"x_nm":10_000_000,"y_nm":12_000_000}]})),
        (ADD_TRACKS, json!({"layer":top,"width_nm":250_000,"points":[{"x_nm":0,"y_nm":5_000_000},{"x_nm":10_000_000,"y_nm":5_000_000}]})),
    ] {
        params["expected_revision"] = json!(h.state().session.revision());
        h.state_mut().run(command, &params);
        assert_eq!(h.state().message, None);
    }
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run();
    assert_eq!(counts(&h), (1, 2, 1, 0));
    let selected = selection(&h.state().views.active.board, h.state().session.project().unwrap());
    assert_eq!((selected.footprints.len(), selected.drawings.len(), selected.tracks.len()), (1, 2, 1));
    let text = copy(&mut h, false);
    assert_eq!(BoardFragment::from_text(&text).unwrap().counts(), (1, 2, 1, 0));
    let before = h.state().session.snapshot().unwrap();
    h.key_press(Key::Delete);
    h.run();
    assert_eq!(counts(&h), (0, 0, 0, 0));
    assert_eq!(h.state().session.project().unwrap().symbols().len(), 1);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_same_content(&before, &h.state().session.snapshot().unwrap());
    h.state_mut().views.active.board.hidden_layers.insert(top.to_string());
    h.state_mut().select_all_board();
    assert!(h.state().views.active.board.tracks.selected.is_empty());
    let id = h.state().views.active.id();
    h.state_mut().set_selection_filters(id, &json!({"graphics":false})).unwrap();
    h.state_mut().select_all_board();
    assert!(h.state().views.active.board.drawing.selection().is_empty());
}

/// PCB context actions remain usable while their popup owns pointer input.
#[test]
fn context_menu_copy_and_duplicate_use_the_system_clipboard_path() {
    let mut h = board();
    let rect = h.get_by_label("PCB canvas").rect();
    let at = rect.center() + egui::vec2(80., 100.);
    h.event(Event::PointerMoved(at));
    h.event(Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed: true, modifiers: Modifiers::NONE });
    h.step();
    h.event(Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed: false, modifiers: Modifiers::NONE });
    h.run();
    h.get_by_label("Copy").click();
    h.step();
    assert!(h.output().platform_output.commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyText(_))));
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::D);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::BoardPasteOptions(_)));
}

/// Options retain captured authority, reject incomplete ownership/layer choices and stay in the
/// initiating native host instead of interpreting the main window as a new destination.
#[test]
fn options_validate_choices_staleness_and_detached_host() {
    let mut h = board();
    let text = copy(&mut h, false);
    let source = h.state().views.active.id();
    let host = h.state_mut().views.open_window(source).unwrap();
    h.state_mut().bind_editor_host(host);
    h.state_mut().receive_board_clipboard(text, true);
    assert_eq!(h.state().board_paste_options_host(), Some(host));
    if let Dialog::BoardPasteOptions(draft) = &mut h.state_mut().dialog {
        draft.targets[0].sheet.clear();
    }
    let before = h.state().session.snapshot().unwrap();
    h.run();
    click(&mut h, "Paste");
    assert!(matches!(&h.state().dialog,Dialog::BoardPasteOptions(d) if d.error.as_ref().is_some_and(|e| e.contains("Choose a sheet"))));
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    let sheet = h.state().session.project().unwrap().sheet_target().id().to_string();
    if let Dialog::BoardPasteOptions(draft) = &mut h.state_mut().dialog {
        draft.targets[0].sheet = sheet;
    }
    h.state_mut().session.apply("project.rename", &json!({"name":"Changed while choosing"})).unwrap();
    h.run();
    click(&mut h, "Paste");
    assert!(matches!(&h.state().dialog,Dialog::BoardPasteOptions(d) if d.error.as_ref().is_some_and(|e| e.contains("destination changed"))));
    assert_eq!(counts(&h).0, 1);
}

/// A paste preview in a second PCB pane uses that pane's camera and leaves the source selection
/// and camera intact. Both panes still share one logical/physical history entry.
#[test]
fn split_pcb_paste_keeps_source_view_presentation() {
    let mut h = board();
    let text = copy(&mut h, false);
    let source = h.state().views.active.id();
    let selected = h.state().views.active.board.selection.clone();
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100., 100.));
    let origin = Point { x_nm: 0, y_nm: 0 };
    let camera = h.state().views.active.camera.screen(origin, rect);
    let dest = h.state_mut().views.open_beside(source).unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().activate_editor(&ctx, dest);
    h.run();
    h.event(Event::Paste(text));
    h.run();
    click(&mut h, "Paste");
    assert!(h.state().views.view(dest).unwrap().board.clipboard.active());
    place(&mut h, 10_160_000, 10_160_000);
    assert_eq!(h.state().message, None);
    assert_eq!(counts(&h).0, 2);
    assert_eq!(h.state().views.view(source).unwrap().board.selection, selected);
    assert_eq!(h.state().views.view(source).unwrap().camera.screen(origin, rect), camera);
}

/// A directional marquee can capture real copper and via geometry along with multiple graphics.
#[test]
fn mixed_marquee_copies_and_rotates_a_routed_group() {
    let mut h = board();
    let b = h.state().session.project().unwrap().boards().next().unwrap();
    let copper: Vec<_> = b.layers().into_iter().filter(|l| l.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper).map(|l| l.id).collect();
    let revision = h.state().session.revision();
    h.state_mut().run(ADD_TRACKS,&json!({"layer":copper[0],"width_nm":250_000,"points":[{"x_nm":0,"y_nm":5_080_000},{"x_nm":5_080_000,"y_nm":5_080_000},{"x_nm":10_160_000,"y_nm":5_080_000}],"layer_changes":[{"at":1,"layer":copper[1]}],"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
    h.state_mut().select_board_items(Default::default());
    let rect = h.get_by_label("PCB canvas").rect();
    let from = h.state().views.active.camera.screen(Point { x_nm: -2_540_000, y_nm: -2_540_000 }, rect);
    let to = h.state().views.active.camera.screen(Point { x_nm: 12_700_000, y_nm: 7_620_000 }, rect);
    for event in [
        Event::PointerMoved(from),
        Event::PointerButton { pos: from, button: egui::PointerButton::Secondary, pressed: true, modifiers: Modifiers::NONE },
        Event::PointerMoved(to),
        Event::PointerButton { pos: to, button: egui::PointerButton::Secondary, pressed: false, modifiers: Modifiers::NONE },
    ] {
        h.event(event);
        h.run();
    }
    let selected = selection(&h.state().views.active.board, h.state().session.project().unwrap());
    assert_eq!((selected.footprints.len(), selected.tracks.len(), selected.vias.len()), (1, 2, 1));
    let text = copy(&mut h, false);
    assert_eq!(BoardFragment::from_text(&text).unwrap().counts(), (1, 0, 2, 1));
    h.event(Event::Paste(text));
    h.run();
    click(&mut h, "Paste");
    h.key_press(Key::R);
    h.run();
    place(&mut h, 20_320_000, 20_320_000);
    assert_eq!(h.state().message, None);
    assert_eq!(counts(&h), (2, 0, 4, 2));
}

/// Choosing a new authored tool cannot leave a clipboard ghost with competing click authority.
#[test]
fn clipboard_preview_yields_to_a_new_authored_tool() {
    let mut h = board();
    h.state_mut().duplicate_board_clipboard();
    h.run();
    click(&mut h, "Paste");
    let before = h.state().session.snapshot().unwrap();
    let project = h.state().session.project().unwrap();
    let layer = project
        .boards()
        .next()
        .unwrap()
        .layers()
        .into_iter()
        .find(|l| l.purpose == pcbcraft_engine::board::setup::LayerPurpose::Outline)
        .unwrap()
        .id
        .to_string();
    h.state_mut().views.active.board.active_layer = Some(layer.clone());
    h.state_mut().views.active.board.drawing.start(crate::board_drawing::Tool::Lines, Some(layer));
    h.run();
    assert!(!h.state().views.active.board.clipboard.active());
    assert_eq!(h.state().views.active.board.drawing.tool, Some(crate::board_drawing::Tool::Lines));
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// Paste reveals its destination layers through the ordinary visibility handler: a mask
/// drawing pasted after a side offer hid its layer takes that layer out of the offer's record,
/// so hiding the mask again by hand later keeps it hidden when the copper is shown.
#[test]
fn paste_reveal_leaves_the_side_record() {
    let mut h = board();
    let layers = {
        let p = h.state().session.project().unwrap();
        p.board_view(p.board_target().unwrap()).unwrap().layers()
    };
    let top = layers.iter().find(|l| l.name == "Top").unwrap().clone();
    let mask = layers.iter().find(|l| l.name == "Front mask").unwrap().id.to_string();
    let id = top.id.to_string();
    let revision = h.state().session.revision();
    h.state_mut().run(
        ADD_DRAWING,
        &json!({"layer":mask,"closed":false,"stroke_nm":150_000,"expected_revision":revision,
        "points":[{"x_nm":0,"y_nm":10_000_000},{"x_nm":10_000_000,"y_nm":10_000_000}]}),
    );
    assert_eq!(h.state().message, None);
    h.run();
    let drawing = {
        let p = h.state().session.project().unwrap();
        p.board_view(p.board_target().unwrap()).unwrap().drawings()[0].id
    };
    h.state_mut().select_board_items(BoardSelection { drawings: [drawing].into(), ..Default::default() });
    let board = &mut h.state_mut().views.active.board;
    board.set_layer(&id, false, Some(false));
    board.offer_side(&top, &layers);
    board.accept_side_offer();
    assert!(board.side_hidden.get(&id).is_some_and(|hid| hid.contains(&mask)), "the offer hid the mask");
    h.state_mut().duplicate_board_clipboard();
    h.run();
    assert!(h.state().views.active.board.clipboard.active(), "a drawing pastes without options");
    place(&mut h, 10_160_000, 20_320_000);
    assert_eq!(h.state().message, None);
    let board = &h.state().views.active.board;
    assert!(!board.hidden_layers.contains(&mask), "the paste reveals its destination layer");
    assert!(!board.side_hidden.get(&id).is_some_and(|hid| hid.contains(&mask)), "a revealed layer leaves the record");
}

/// Teardrops still block clipboard mutations; enabling ordinary objects beside arcs must
/// not weaken the separate teardrop guard or consume authored history.
#[test]
fn teardrop_board_clipboard_preserves_revision_and_history() {
    use pcbcraft_engine::board::{
        rules::Values,
        setup::LayerPurpose,
        teardrop::{EDIT_TEARDROPS, Length, Parameters, Record},
    };
    let mut h = board();
    let app = h.state_mut();
    let target = app.views.active.board.target.unwrap();
    let layers = app.session.project().unwrap().board_view(target).unwrap().layers();
    let outline = layers.iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let copper = layers.iter().find(|l| l.purpose == LayerPurpose::Copper).unwrap().id;
    app.session.apply(ADD_DRAWING,&json!({"layer":outline,"closed":true,"points":[{"x_nm":-5_000_000,"y_nm":-5_000_000},{"x_nm":25_000_000,"y_nm":-5_000_000},{"x_nm":25_000_000,"y_nm":45_000_000},{"x_nm":-5_000_000,"y_nm":45_000_000}],"expected_revision":app.session.revision()})).unwrap();
    app.session
        .apply(
            pcbcraft_engine::SET_RULES,
            &json!({"board":target.board,"rules":Values {clearance_nm:35_000,..Values::default()},"expected_revision":app.session.revision()}),
        )
        .unwrap();
    app.session
        .apply(
            pcbcraft_engine::ADD_VIA,
            &json!({"at":{"x_nm":0,"y_nm":20_000_000},"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":app.session.revision()}),
        )
        .unwrap();
    app.session.apply(ADD_TRACKS,&json!({"layer":copper,"width_nm":100_000,"points":[{"x_nm":0,"y_nm":20_000_000},{"x_nm":600_000,"y_nm":20_000_000}],"expected_revision":app.session.revision()})).unwrap();
    let board = app.session.project().unwrap().board_view(target).unwrap();
    let selected = BoardSelection { drawings: board.drawings().iter().map(|d| d.id).collect(), ..Default::default() };
    let plain = BoardFragment::capture(app.session.project().unwrap(), &selected, false).unwrap().to_text().unwrap();
    let intent = Record {
        id: Uuid::from_u128(7),
        via: board.vias()[0].id,
        track: board.tracks()[0].id,
        parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None },
    };
    app.session
        .apply(EDIT_TEARDROPS, &json!({"board":target.board,"edits":{"add":[intent],"remove":[]},"expected_revision":app.session.revision()}))
        .unwrap();
    app.start_circle_route();
    assert!(!app.views.active.board.tracks.radius.active);
    app.start_radius_route();
    assert!(!app.views.active.board.tracks.radius.active);
    app.session.apply("project.rename", &json!({"name":"History sentinel"})).unwrap();
    app.session.apply("edit.undo", &json!({})).unwrap();
    let before = app.session.snapshot().unwrap();
    let revision = app.session.revision();
    let expected = before.board_view(target).unwrap().require_no_teardrops().unwrap_err();
    let ctx = Context::default();
    for action in [Action::SelectAll, Action::Copy, Action::Cut, Action::Duplicate, Action::Delete] {
        app.select_board_items(selected.clone());
        app.message = None;
        app.board_clipboard_action(&ctx, action);
        assert_eq!(app.message.as_deref(), Some(expected.as_str()));
        assert_eq!(app.session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
        assert!(app.session.available("edit.redo"));
    }
    for special in [false, true] {
        app.message = None;
        app.receive_board_clipboard(plain.clone(), special);
        assert_eq!(app.message.as_deref(), Some(expected.as_str()));
        assert!(!app.views.active.board.clipboard.active());
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
    }
    app.message = None;
    app.receive_prepared_board_clipboard(plain, true);
    assert_eq!(app.message.as_deref(), Some(expected.as_str()));
    assert_eq!(app.session.revision(), revision);
    assert!(app.session.available("edit.redo"));
}
