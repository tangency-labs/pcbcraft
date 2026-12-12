use super::*;
use crate::{ViewId, editor_view::Workspace, editor_windows::ViewAction, project_browser::Action};
use pcbcraft_engine::{PLACE_FOOTPRINT, persistence::encode_documents};
use std::sync::Arc;

/// The original connected schematic, with a board placement created through the engine.
fn project_harness(width: f32) -> Harness<'static, PcbApp> {
    let mut app = wired_app();
    app.run("pcb.create_board", &json!({"expected_revision":app.session.revision()}));
    let revision = app.session.revision();
    app.run(
        PLACE_FOOTPRINT,
        &json!({"symbol":"symbol-2","definition":"generic-through-hole-2","pin_1_pad":1,
        "x_nm":127_000_000,"y_nm":25_400_000,"expected_revision":revision}),
    );
    let mut h = Harness::builder().with_size(egui::vec2(width, 900.0)).with_max_steps(30).build_ui_state(|ui, app| app.frame(ui), app);
    h.run();
    h
}

/// Clipboard events can use a Browser-selected schematic symbol while the row retains focus.
#[test]
fn browser_focus_preserves_schematic_clipboard_events() {
    let mut h = project_harness(1400.0);
    click(&mut h, "Expand Symbols");
    click(&mut h, "R1  R");
    assert!(pcbcraft_chrome::workspace::browser_has_keyboard_focus(&h.ctx));
    assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some("symbol-2"));

    let revision = h.state().session.revision();
    h.event(egui::Event::Copy);
    h.step();
    let copied = h
        .output()
        .platform_output
        .commands
        .iter()
        .find_map(|command| match command {
            egui::OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        })
        .expect("Copy sends the selected symbol to the clipboard");
    assert_eq!(h.state().session.revision(), revision);

    h.event(egui::Event::Cut);
    h.run();
    assert_eq!(h.state().session.revision(), revision + 1, "Cut removes the selected symbol");

    click(&mut h, "Main");
    assert!(pcbcraft_chrome::workspace::browser_has_keyboard_focus(&h.ctx));
    h.event(egui::Event::Paste(copied));
    h.run();
    assert!(h.state().views.active.schematic.clipboard.active(), "Paste starts placement: {:?}", h.state().message);
    assert_eq!(h.state().session.revision(), revision + 1);
}

/// Repeated row clicks inspect a board's tree without replacing the current editor.
#[test]
fn repeated_browser_clicks_do_not_switch_workspaces() {
    let mut h = project_harness(1400.0);
    let before = h.state().session.snapshot().unwrap();
    for _ in 0..3 {
        h.get_by_label("Board Board").click();
        h.step();
        assert_eq!(h.state().views.active.workspace, Workspace::Schematic);
    }
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// Sheets and Boards have the same row metrics and navigation from both workspaces. Picking
/// an inactive document's object requires explicit opening before selecting its object.
#[test]
fn common_browser_navigates_both_workspaces_without_document_edits() {
    for width in [1400.0, 700.0] {
        let mut h = project_harness(width);
        let before = h.state().session.inspect();
        let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let sheet_height = h.get_by_label("Main").rect().height();
        assert_eq!(h.get_by_label("Board Board").rect().height(), sheet_height);
        h.get_by_role_and_label(egui::Role::Button, "Sheets");
        h.get_by_label("Boards");
        let camera = h.state().views.active.camera.saved_state();
        click(&mut h, "Board Board");
        assert_eq!(h.state().views.active.workspace, Workspace::Schematic);
        assert_eq!(h.state().views.active.camera.saved_state(), camera);
        click(&mut h, "Footprint R1  R");
        assert_eq!(h.state().views.active.workspace, Workspace::Schematic);
        crate::tests::open_browser_row(&mut h, "Board Board", "Open in PCB layout");
        assert_eq!(h.state().views.active.workspace, Workspace::Board);
        h.get_by_role_and_label(egui::Role::Button, "Sheets");
        h.get_by_label("Main");
        h.get_by_label("Boards");
        assert_eq!(h.get_by_label("Footprint R1  R").rect().height(), sheet_height);
        click(&mut h, "Footprint R1  R");
        let board_selection = h.state().views.active.board.selection.clone();
        assert_eq!(board_selection.len(), 1);
        h.get_by_label("generic-through-hole-2");
        // The arrow can inspect a different document without navigating to it.
        click(&mut h, "Expand Main");
        assert_eq!(h.state().views.active.workspace, Workspace::Board);
        click(&mut h, "Expand Symbols");
        click(&mut h, "R2  R");
        assert_eq!(h.state().views.active.workspace, Workspace::Board);
        crate::tests::open_browser_row(&mut h, "R2  R", "Show in Schematic");
        assert_eq!(h.state().views.active.workspace, Workspace::Schematic);
        assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some("symbol-3"));
        assert_eq!(h.get_by_label("R1  R").rect().height(), sheet_height);
        // A footprint row opens another workspace only through an explicit action.
        click(&mut h, "Expand Board");
        click(&mut h, "Footprint R1  R");
        assert_eq!(h.state().views.active.workspace, Workspace::Schematic);
        crate::tests::open_browser_row(&mut h, "Footprint R1  R", "Show in PCB layout");
        assert_eq!(h.state().views.active.workspace, Workspace::Board);
        assert_eq!(h.state().views.active.board.selection, board_selection);
        assert_eq!(h.state().session.inspect(), before);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
    }
}

/// Zoom to Selection on a Browser row, from its context menu or a double click, selects and
/// frames the object in its own workspace. It is a view change: project bytes stay the same. A row
/// from the other workspace keeps only its explicit Show action.
#[test]
fn browser_rows_zoom_to_their_object_without_document_edits() {
    let mut h = project_harness(1400.0);
    let before = h.state().session.inspect();
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let fitted = h.state().views.active.camera.zoom();
    click(&mut h, "Expand Symbols");
    crate::tests::open_browser_row(&mut h, "R1  R", "Zoom to Selection");
    assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some("symbol-2"));
    assert!(h.state().views.active.camera.zoom() > fitted);
    click(&mut h, "Expand Board");
    h.get_by_label("Footprint R1  R").click_secondary();
    h.run();
    assert!(h.query_by_label("Zoom to Selection").is_none());
    h.key_press(egui::Key::Escape);
    h.run();

    crate::tests::open_browser_row(&mut h, "Board Board", "Open in PCB layout");
    let fitted = h.state().views.active.camera.zoom();
    let at = h.get_by_label("Footprint R1  R").rect().center();
    h.hover_at(at);
    // Let earlier clicks age out of egui's click counter, then click twice within the
    // double-click interval; the harness otherwise advances a quarter second per frame.
    h.run_steps(24);
    let start = h.ctx.input(|input| input.time);
    for (step, pressed) in [true, false, true, false].into_iter().enumerate() {
        h.input_mut().time = Some(start + (step + 1) as f64 * 0.02);
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        h.step();
    }
    h.input_mut().time = None;
    h.run();
    assert_eq!(h.state().views.active.workspace, Workspace::Board);
    let project = h.state().session.project().unwrap();
    let footprint = project.board_view(project.board_target().unwrap()).unwrap().footprints().next().unwrap();
    assert_eq!(h.state().views.active.board.selection, std::collections::BTreeSet::from([footprint.id.clone()]));
    assert!(h.state().views.active.camera.zoom() > fitted);
    let canvas = h.get_by_label("PCB canvas").rect();
    let center = h.state().views.active.camera.screen(footprint.position, canvas);
    assert!(canvas.shrink2(canvas.size() / 4.0).contains(center), "{center:?} is framed inside {canvas:?}");
    assert_eq!(h.state().session.inspect(), before);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
}

/// A wired net row's Zoom to Selection selects the wire that row stands for and frames it,
/// leaving the project unchanged.
#[test]
fn a_net_row_zooms_to_its_wire() {
    let mut h = project_harness(1400.0);
    let before = h.state().session.inspect();
    let project = h.state().session.project().unwrap();
    let connectivity = project.connectivity();
    // The row stands for the first wire, in drawing order, that joins its net.
    let (label, wire) = project
        .wires()
        .iter()
        .find_map(|wire| {
            let net = wire.endpoints().into_iter().find_map(|end| connectivity.net_index_for_endpoint(end))?;
            Some((connectivity.net_name(net), wire.id()))
        })
        .unwrap();
    let fitted = h.state().views.active.camera.zoom();
    click(&mut h, "Expand Nets");
    crate::tests::open_browser_row(&mut h, &label, "Zoom to Selection");
    assert_eq!(h.state().views.active.schematic.selection.wires.iter().collect::<Vec<_>>(), [&wire]);
    assert!(h.state().views.active.camera.zoom() > fitted);
    assert_eq!(h.state().session.inspect(), before);
}

/// Zoom to Selection on a symbol of a sheet the pane has not shown yet opens that sheet,
/// selects the symbol and frames it once the new canvas has its geometry; centering alone
/// keeps the zoom.
#[test]
fn zooming_to_a_symbol_on_an_unopened_sheet_frames_it() {
    let shown = |zoom: bool| {
        let mut h = project_harness(1400.0);
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::sheets::CREATE_SHEET, &json!({"name":"Second","expected_revision":revision}));
        let second = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
        let revision = h.state().session.revision();
        h.state_mut()
            .run(pcbcraft_engine::PLACE_SYMBOL, &json!({"sheet":second.id(),"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":revision}));
        h.run();
        let project = h.state().session.project().unwrap();
        let symbol = project.for_sheet(second).unwrap().symbols()[0].clone();
        let pick = crate::project_browser::Pick { id: symbol.id(), wire: false, at: symbol.position };
        let ctx = h.ctx.clone();
        let source = h.state().views.active.id();
        h.state_mut().queue_view_action(&ctx, source, ViewAction::Browse(Action::Schematic { sheet: second, pick, zoom }));
        h.state_mut().finish_view_actions(&ctx);
        h.run();
        assert_eq!(h.state().views.active.target(), Some(crate::editor_view::DocumentTarget::Sheet(second)));
        assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some(symbol.id().as_str()));
        h.state().views.active.camera.zoom()
    };
    assert!(shown(true) > shown(false));
}

/// A locked footprint the selection filters exclude is not selected, so a zoomed pick keeps the
/// existing track selection and does not frame that track in place of the footprint.
#[test]
fn a_filtered_footprint_zoom_does_not_frame_another_selection() {
    let mut h = project_harness(1400.0);
    let revision = h.state().session.revision();
    h.state_mut()
        .run(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":revision}));
    // There is no footprint lock command yet; a saved lock is the supported source.
    let mut documents = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    for bytes in documents.values_mut() {
        let mut document: serde_json::Value = serde_json::from_slice(bytes).unwrap();
        if let Some(footprints) = document["footprints"].as_array_mut() {
            footprints.iter_mut().for_each(|footprint| footprint["locked"] = json!(true));
            *bytes = serde_json::to_vec(&document).unwrap();
        }
    }
    let locked = pcbcraft_engine::persistence::decode_documents(&documents).unwrap();
    h.state_mut().session.open_snapshot(locked);
    h.run();
    crate::tests::open_browser_row(&mut h, "Board Board", "Open in PCB layout");
    click(&mut h, "Activate layer Top");
    let layer = h.state().views.active.board.active_layer.clone().unwrap();
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_TRACKS,
        &json!({"layer":layer,"width_nm":250_000,"points":[{"x_nm":0,"y_nm":2_540_000},{"x_nm":7_620_000,"y_nm":2_540_000}],"expected_revision":revision}),
    );
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    h.run();
    let project = h.state().session.project().unwrap();
    let board = project.board_target().unwrap();
    let view = project.board_view(board).unwrap();
    let track = view.tracks()[0].id;
    let footprint = view.footprints().next().unwrap();
    let action = Action::Footprint { board, id: footprint.id, at: footprint.position, zoom: true };
    h.state_mut().views.active.board.tracks.selected = std::collections::BTreeSet::from([track]);
    h.state_mut().views.active.filters.include_locked = false;
    let zoom = h.state().views.active.camera.zoom();
    let ctx = h.ctx.clone();
    let source = h.state().views.active.id();
    h.state_mut().queue_view_action(&ctx, source, ViewAction::Browse(action));
    h.state_mut().finish_view_actions(&ctx);
    // Paint, so an erroneous deferred frame request would be applied.
    h.run();
    assert!(h.state().views.active.board.selection.is_empty());
    assert_eq!(h.state().views.active.board.tracks.selected, std::collections::BTreeSet::from([track]));
    assert_eq!(h.state().views.active.camera.zoom(), zoom);
}

/// A Browser tree fold, header collapse and visibility toggle are presentation changes. The
/// shared visibility flag applies to PCB too, with Layers remaining available beneath it.
#[test]
fn browser_folding_and_visibility_are_consistent_on_the_board() {
    let mut h = project_harness(1400.0);
    crate::tests::open_browser_row(&mut h, "Board Board", "Open in PCB layout");
    let before = h.state().session.inspect();
    click(&mut h, "Collapse Footprints");
    assert!(h.query_by_label("Footprint R1  R").is_none());
    click(&mut h, "Expand Footprints");
    h.get_by_label("Footprint R1  R");
    click(&mut h, "Collapse Browser");
    assert!(h.query_by_label("Main").is_none());
    click(&mut h, "Expand Browser");
    h.get_by_label("Main");
    h.state_mut().browser.open = false;
    h.run();
    assert!(h.query_by_label("Collapse Browser").is_none());
    h.get_by_label("Collapse Layers");
    h.state_mut().browser.open = true;
    h.run();
    h.get_by_label("Main");
    assert_eq!(h.state().session.inspect(), before);
}

/// The ribbon can restore a Browser hidden in the other workspace. Both directions share
/// visibility without changing project bytes, revision or history, including compact windows.
#[test]
fn browser_ribbon_toggle_can_restore_visibility_from_either_workspace() {
    for width in [1400.0, 700.0] {
        let mut h = project_harness(width);
        let before = h.state().session.inspect();
        let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        click(&mut h, "View");
        click(&mut h, "Toggle Browser");
        assert!(!h.state().browser.open);
        click(&mut h, "Choose workspace");
        click(&mut h, "PCB Layout");
        assert_eq!(h.state().views.active.workspace, Workspace::Board);
        assert!(h.query_by_label("Main").is_none());
        click(&mut h, "Toggle Browser");
        assert!(h.state().browser.open);
        h.get_by_label("Main");
        h.get_by_label("Footprint R1  R");
        click(&mut h, "Toggle Browser");
        assert!(!h.state().browser.open);
        h.get_by_label("Collapse Layers");
        click(&mut h, "Choose workspace");
        click(&mut h, "Schematic");
        assert_eq!(h.state().views.active.workspace, Workspace::Schematic);
        assert!(h.query_by_label("Main").is_none());
        click(&mut h, "Toggle Browser");
        assert!(h.state().browser.open);
        h.get_by_label("Main");
        assert_eq!(h.state().session.inspect(), before);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
    }
}

/// Selecting an inactive board's object creates its view before its panel layout exists.
/// Centering waits for that layout, so the placement stays clear of Browser and Properties.
#[test]
fn first_footprint_pick_centers_in_the_destination_uncovered_canvas() {
    for width in [1400.0, 700.0] {
        let mut h = project_harness(width);
        click(&mut h, "Expand Board");
        click(&mut h, "Footprint R1  R");
        assert_eq!(h.state().views.active.workspace, Workspace::Schematic);
        crate::tests::open_browser_row(&mut h, "Footprint R1  R", "Show in PCB layout");
        assert_eq!(h.state().views.active.workspace, Workspace::Board);
        let center = h.state().views.active.camera.center();
        assert!((center.x_nm - 127_000_000).abs() < 100);
        assert!((center.y_nm - 25_400_000).abs() < 100, "width={width}, center={center:?}");
        // A consumed request must not undo a later manual camera move.
        let away = pcbcraft_engine::schematic::Point { x_nm: 0, y_nm: 0 };
        h.state_mut().views.active.camera.center_on(away);
        h.run();
        assert_eq!(h.state().views.active.camera.center(), away);
    }
}

/// Deferred Browser actions cannot navigate or select after an edit/reopen or a same-frame
/// modal. They validate the originating view before applying navigation and selection together.
#[test]
fn stale_browser_actions_leave_navigation_and_selection_alone() {
    for interrupted in 0..3 {
        let mut h = project_harness(1400.0);
        let project = h.state().session.project().unwrap();
        let board = project.board_target().unwrap();
        let footprint = project.board_view(board).unwrap().footprints().next().unwrap();
        let action = Action::Footprint { board, id: footprint.id, at: footprint.position, zoom: false };
        let ctx = h.ctx.clone();
        let source = h.state().views.active.id();
        h.state_mut().queue_view_action(&ctx, source, ViewAction::Browse(action));
        if interrupted == 0 {
            h.state_mut().run("project.rename", &json!({"name":"Changed"}));
        } else if interrupted == 1 {
            let snapshot = h.state().session.snapshot().unwrap();
            h.state_mut().session.open_snapshot(snapshot);
        } else {
            h.state_mut().select(pcbcraft_engine::selection::Selection::one_symbol("symbol-2".into()));
            h.state_mut().edit_selected(crate::SymbolAction::EditFields);
        }
        let before = h.state().session.snapshot().unwrap();
        h.state_mut().finish_view_actions(&ctx);
        assert_eq!(h.state().views.active.workspace, Workspace::Schematic);
        assert!(h.state().views.active.board.selection.is_empty());
        assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    }
}

/// A Browser click affects only the focused pane, retaining the opposite pane's document,
/// camera and actual edit selection even when the selected object has a counterpart there.
#[test]
fn browser_navigation_stays_in_the_focused_split_pane() {
    let mut h = project_harness(1400.0);
    click(&mut h, "Choose workspace");
    click(&mut h, "Open PCB Layout beside current view");
    click(&mut h, "PCB canvas 3");
    let first = ViewId(0);
    let other = h.state().views.active.id();
    assert_ne!(first, other);
    let before = h.state().session.snapshot().unwrap();
    let target = h.state().views.view(first).unwrap().target();
    let rect = h.get_by_label("Schematic canvas 1").rect();
    let origin = pcbcraft_engine::schematic::Point { x_nm: 0, y_nm: 0 };
    let at = h.state().views.view(first).unwrap().camera.screen(origin, rect);
    click(&mut h, "Main");
    assert_eq!(h.state().views.active.workspace, Workspace::Board);
    crate::tests::open_browser_row(&mut h, "Main", "Open in Schematic");
    assert_eq!(h.state().views.active.workspace, Workspace::Schematic);
    assert_ne!(h.state().views.active.id(), first);
    assert_eq!(h.state().views.view(first).unwrap().target(), target);
    assert_eq!(h.state().views.view(first).unwrap().camera.screen(origin, rect), at);
    assert!(h.state().views.view(first).unwrap().schematic.selection.is_empty());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}
