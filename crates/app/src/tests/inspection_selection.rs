//! #397 exact inspection stays local and cannot acquire authored edit authority.
use super::*;
use pcbcraft_engine::{
    board::correspondence::{PadTarget, Source, TerminalTarget},
    persistence::encode_documents,
};

/// Document state is captured independently of view selection and display settings.
#[derive(Debug, PartialEq)]
pub(super) struct DocumentState {
    bytes: Vec<(String, Vec<u8>)>,
    revision: u64,
    dirty: bool,
    undo: bool,
    redo: bool,
}

/// Snapshot bytes, history and dirty state must survive every view-only inspection gesture.
pub(super) fn document(h: &Harness<'_, PcbApp>) -> DocumentState {
    let app = h.state();
    DocumentState {
        bytes: encode_documents(app.session.snapshot().unwrap()).unwrap().into_iter().collect(),
        revision: app.session.revision(),
        dirty: app.files.dirty(&app.session),
        undo: app.session.available("edit.undo"),
        redo: app.session.available("edit.redo"),
    }
}

/// Pick a source without relying on generated symbol numbers or physical display labels.
fn pin(h: &Harness<'_, PcbApp>, index: usize) -> (Source, egui::Pos2) {
    let project = h.state().views.active.snapshot(&h.state().session).unwrap();
    let terminal = project.symbols().iter().find(|symbol| symbol.definition.id == "resistor").unwrap().terminals()[index];
    let point = project.terminal_position(terminal).unwrap();
    (
        Source::Terminal(TerminalTarget { sheet: project.sheet_target(), terminal }),
        h.state().views.active.camera.screen(point, h.get_by_label("Schematic canvas").rect()),
    )
}

/// Full real pointer presses carry modifiers through release, then let double-click time expire.
fn click_at(h: &mut Harness<'_, PcbApp>, at: egui::Pos2, modifiers: Modifiers) {
    h.event(egui::Event::ModifiersChanged(modifiers));
    h.hover_at(at);
    h.run();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers });
        h.run();
    }
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(20);
}

/// Inspection picking wins over a pin's owning symbol and click-to-wire, with normal modifiers.
#[test]
fn pins_select_add_toggle_and_clear_without_editing() {
    let mut h = harness();
    resistor_at_origin(&mut h);
    h.set_size(egui::vec2(1400., 900.));
    h.run();
    let id = h.state().views.active.id();
    h.state_mut().set_selection_filters(id, &json!({"pins":true})).unwrap();
    h.run();
    let before = document(&h);
    let (a, at) = pin(&h, 0);
    let (b, bt) = pin(&h, 1);
    click_at(&mut h, at, Modifiers::NONE);
    assert_eq!(h.state().views.active.inspection, vec![a]);
    assert!(h.state().views.active.schematic.selection.is_empty());
    assert!(h.state().views.active.schematic.tool.is_none());
    click_at(&mut h, bt, Modifiers::SHIFT);
    assert_eq!(h.state().views.active.inspection, vec![a, b]);
    for modifier in [Modifiers::CTRL, Modifiers::COMMAND] {
        click_at(&mut h, at, modifier);
        assert_eq!(h.state().views.active.inspection, vec![b]);
        click_at(&mut h, at, modifier);
        assert_eq!(h.state().views.active.inspection, vec![b, a]);
    }
    for key in [Key::M, Key::G, Key::R, Key::E, Key::Delete, Key::Backspace, Key::X, Key::Y] {
        h.key_press(key);
        h.run();
    }
    assert!(h.state().views.active.schematic.tool.is_none());
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(document(&h), before);
    h.key_press(Key::Escape);
    h.run();
    assert!(h.state().views.active.inspection.is_empty());
    click_at(&mut h, at, Modifiers::NONE);
    h.state_mut().set_selection_filters(id, &json!({"pins":false})).unwrap();
    h.run();
    assert!(h.state().views.active.inspection.is_empty());
    assert_eq!(document(&h), before);
}

/// The command rejects foreign, filtered and obsolete targets atomically, and edits never
/// resurrect an inspection selection through Undo/Redo or an offline reopen.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn inspection_command_validates_authority_and_expires_on_revision() {
    let mut h = harness();
    resistor_at_origin(&mut h);
    h.run();
    let id = h.state().views.active.id();
    h.state_mut().set_selection_filters(id, &json!({"pins":true})).unwrap();
    h.run();
    let (source, _) = pin(&h, 0);
    let ctx = h.ctx.clone();
    let before = document(&h);
    let args = json!({"view":id.0,"targets":[source.inspect()],"expected_revision":h.state().session.revision(),"history_root_revision":h.state().session.history_root_revision()});
    h.state_mut().run_window_command(&ctx, "view.select_inspection", &args).unwrap();
    h.run();
    assert_eq!(h.state().views.active.inspection, vec![source]);
    assert_eq!(document(&h), before);
    for field in ["project", "sheet", "terminal"] {
        let mut bad = args.clone();
        bad["targets"][0][field] = json!(if field == "terminal" { "BAD".into() } else { uuid::Uuid::from_u128(397).to_string() });
        assert!(h.state_mut().run_window_command(&ctx, "view.select_inspection", &bad).is_err());
        assert_eq!(h.state().views.active.inspection, vec![source]);
    }
    let mut bad = args.clone();
    bad["history_root_revision"] = json!(99999);
    assert!(h.state_mut().run_window_command(&ctx, "view.select_inspection", &bad).is_err());
    h.state_mut().run("project.rename", &json!({"name":"Peer edit"}));
    h.run();
    assert!(h.state().views.active.inspection.is_empty());
    assert!(h.state_mut().run_window_command(&ctx, "view.select_inspection", &args).is_err());
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert!(h.state().views.active.inspection.is_empty());
    h.state_mut().run("edit.redo", &json!({}));
    h.run();
    assert!(h.state().views.active.inspection.is_empty());
    h.state_mut().select_inspection(id, vec![source], "replace").unwrap();
    assert_eq!(h.state().views.active.inspection, vec![source]);
    let saved = h.state().session.snapshot().unwrap();
    h.state_mut().session.open_snapshot(saved);
    h.run();
    assert!(h.state().views.active.inspection.is_empty());
}

/// Return a real land's qualified identity and current screen point without selecting its owner.
fn first_pad(h: &Harness<'_, PcbApp>) -> (Source, egui::Pos2) {
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    let footprint = board.footprints().next().unwrap();
    let pad = &footprint.pads[0];
    (
        Source::Pad(PadTarget {
            board: board.target,
            pad: pcbcraft_engine::board::Pad::parse(&footprint.id, &pad.number).unwrap().on_board(board.target.board),
        }),
        h.state().views.active.camera.screen(pad.center, h.get_by_label("PCB canvas").rect()),
    )
}

/// A quick drag is classified by where it was pressed, even when its first motion leaves copper.
/// Body drags still move the footprint and undo exactly with Pads enabled.
#[test]
fn pad_inspection_drag_origin_cannot_move_the_owner() {
    for pad_origin in [true, false] {
        let mut h = super::board_tracks::routable();
        let id = h.state().views.active.id();
        h.state_mut().set_selection_filters(id, &json!({"pads":true})).unwrap();
        h.run();
        let at = if pad_origin {
            first_pad(&h).1
        } else {
            let board = h.state().session.project().unwrap().boards().next().unwrap();
            h.state().views.active.camera.screen(board.footprints().next().unwrap().position, h.get_by_label("PCB canvas").rect())
        };
        let before = document(&h);
        h.hover_at(at);
        h.run();
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
        h.step();
        let to = at + egui::vec2(60., 35.);
        h.event(egui::Event::PointerMoved(to));
        h.run();
        assert_eq!(h.state().views.active.board.draft.is_some(), !pad_origin);
        assert!(h.state().views.active.board.reference_drag.is_none());
        h.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        h.run();
        if !pad_origin {
            assert_eq!(h.state().session.revision(), before.revision + 1);
            h.state_mut().run("edit.undo", &json!({}));
            h.run();
            assert_eq!(document(&h).bytes, before.bytes);
        } else {
            assert_eq!(document(&h), before);
        }
    }
}

/// An already captured reference retains its authority over a pad, but focus/revision loss
/// still cancels it. A successful placement edits only the reference and remains undoable.
#[test]
fn pad_inspection_does_not_cancel_an_active_reference_move() {
    enum Finish {
        Place,
        Focus,
        Revision,
    }
    for finish in [Finish::Place, Finish::Focus, Finish::Revision] {
        let mut h = super::board_tracks::routable();
        let id = h.state().views.active.id();
        h.state_mut().set_selection_filters(id, &json!({"pads":true})).unwrap();
        h.run();
        let board = h.state().session.project().unwrap().boards().next().unwrap();
        let footprint = board.footprints().next().unwrap();
        let origin = footprint.position;
        let pads = footprint.pads.clone();
        let reference = footprint.graphics.iter().find(|g| g.reference).unwrap().points[0];
        let from = h.state().views.active.camera.screen(reference, h.get_by_label("PCB canvas").rect());
        let to = first_pad(&h).1;
        let before = document(&h);
        h.hover_at(from);
        h.run();
        h.key_press(Key::M);
        h.run();
        assert!(h.state().views.active.board.reference_drag.is_some());
        h.hover_at(to);
        h.run();
        assert!(h.state().views.active.board.reference_drag.is_some());
        assert_eq!(document(&h), before);
        match finish {
            Finish::Place => {
                click_at(&mut h, to, Modifiers::NONE);
                assert_eq!(h.state().session.revision(), before.revision + 1);
                let board = h.state().session.project().unwrap().boards().next().unwrap();
                let footprint = board.footprints().next().unwrap();
                assert_eq!(footprint.position, origin);
                assert_eq!(footprint.pads, pads);
                h.state_mut().run("edit.undo", &json!({}));
                h.run();
                assert_eq!(document(&h).bytes, before.bytes);
            }
            Finish::Focus => {
                h.event(egui::Event::WindowFocused(false));
                h.run();
                assert_eq!(document(&h), before);
            }
            Finish::Revision => {
                h.state_mut().run("project.rename", &json!({"name":"Reference source changed"}));
                h.run();
            }
        }
        assert!(h.state().views.active.board.reference_drag.is_none());
    }
}

/// Pad picking wins over overlapping idle copper, while disabling Pads restores track picking.
#[test]
fn pad_inspection_takes_priority_over_tracks_without_footprint_filter() {
    let mut h = super::board_tracks::routable();
    let pad = h.state().session.project().unwrap().boards().next().unwrap().footprints().next().unwrap().pads[0].center;
    let revision = h.state().session.revision();
    let layer = h.state().views.active.board.active_layer.clone().unwrap();
    h.state_mut().run(
        pcbcraft_engine::ADD_TRACKS,
        &json!({"layer":layer,"width_nm":250_000,"points":[pad,{"x_nm":pad.x_nm,"y_nm":pad.y_nm-2_540_000}],"expected_revision":revision}),
    );
    assert_eq!(h.state().message, None);
    h.run();
    let id = h.state().views.active.id();
    h.state_mut().set_selection_filters(id, &json!({"pads":true,"footprints":false})).unwrap();
    h.run();
    let (target, at) = first_pad(&h);
    let before = document(&h);
    h.hover_at(at);
    h.run();
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.step();
    let to = at + egui::vec2(60., 35.);
    h.event(egui::Event::PointerMoved(to));
    h.run();
    h.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run();
    assert_eq!(document(&h), before, "a pad-origin drag must not move the underlying track");
    click_at(&mut h, at, Modifiers::NONE);
    assert_eq!(h.state().views.active.inspection, vec![target]);
    h.key_press_modifiers(Modifiers::SHIFT, Key::Space);
    h.run();
    assert!(h.state().views.active.inspection.is_empty());
    assert_eq!(h.state().views.active.board.tracks.selected.len(), 1);
    h.key_press_modifiers(Modifiers::SHIFT, Key::Space);
    h.run();
    assert_eq!(h.state().views.active.inspection, vec![target]);
    assert!(h.state().views.active.board.tracks.selected.is_empty());
    h.state_mut().set_selection_filters(id, &json!({"pads":false})).unwrap();
    h.run();
    click_at(&mut h, at, Modifiers::NONE);
    assert_eq!(h.state().views.active.board.tracks.selected.len(), 1);
    assert_eq!(document(&h), before);
}

/// Explicitly armed wire tools retain Backspace after inspection; idle shortcuts still cannot
/// edit an inspected pin's owner (covered by the modifier/authority test above).
#[test]
fn pin_inspection_preserves_wire_backspace() {
    let mut h = harness();
    resistor_at_origin(&mut h);
    let id = h.state().views.active.id();
    h.state_mut().set_selection_filters(id, &json!({"pins":true})).unwrap();
    h.run();
    let (target, _) = pin(&h, 0);
    h.state_mut().select_inspection(id, vec![target], "replace").unwrap();
    let before = document(&h);
    h.hover_at(canvas_center(&h) + egui::vec2(-101.6, -101.6));
    h.run();
    h.key_press(Key::W);
    h.run();
    // Accept either W policy: this branch starts at the pointer; #415 arms an idle tool.
    if matches!(h.state().views.active.schematic.tool, Some(Tool::Wire { start: None, .. })) {
        click_canvas_offset(&mut h, egui::vec2(-101.6, -101.6));
    }
    click_canvas_offset(&mut h, egui::vec2(0., -50.8));
    assert_eq!(h.state().views.active.inspection, vec![target]);
    h.key_press(Key::Backspace);
    h.run();
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Wire { start: Some(_), .. })));
    h.key_press(Key::Backspace);
    h.run();
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Wire { start: None, .. })));
    assert_eq!(document(&h), before);
}

/// Additive inspection cannot revoke explicit drawing/zone deletion authority or delete pads.
#[test]
fn pad_inspection_preserves_explicit_drawing_and_zone_delete() {
    for zone in [false, true] {
        let mut h = super::board_tracks::routable();
        let revision = h.state().session.revision();
        let layer = if zone {
            h.state().views.active.board.active_layer.clone().unwrap()
        } else {
            h.state()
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
                .id
                .to_string()
        };
        let net = h.state().session.project().unwrap().inspect_net_registry().unwrap()["nets"][0]["id"].clone();
        let mut params = json!({"layer":layer,"points":[{"x_nm":-5_080_000,"y_nm":5_080_000},{"x_nm":5_080_000,"y_nm":5_080_000},{"x_nm":5_080_000,"y_nm":10_160_000}],"expected_revision":revision});
        if zone {
            params["net"] = net;
        } else {
            params["closed"] = json!(true);
        }
        h.state_mut().run(if zone { pcbcraft_engine::board::zones::ADD_ZONE } else { pcbcraft_engine::ADD_DRAWING }, &params);
        assert_eq!(h.state().message, None);
        h.run();
        let board = h.state().session.project().unwrap().boards().next().unwrap();
        let selected = if zone { board.zones()[0].id } else { board.drawings()[0].id };
        let mut items = pcbcraft_engine::board::clipboard::BoardSelection::default();
        if zone {
            items.zones.insert(selected);
        } else {
            items.drawings.insert(selected);
        }
        let id = h.state().views.active.id();
        h.state_mut().set_selection_filters(id, &json!({"pads":true})).unwrap();
        h.run();
        h.state_mut().select_board_items(items);
        let (target, _) = first_pad(&h);
        h.state_mut().select_inspection(id, vec![target], "add").unwrap();
        h.run();
        let before = document(&h);
        h.key_press(Key::Delete);
        h.run();
        assert_eq!(h.state().session.revision(), before.revision + 1);
        let board = h.state().session.project().unwrap().boards().next().unwrap();
        assert!(board.drawings().is_empty());
        assert!(board.zones().is_empty());
        assert_eq!(board.footprints().count(), 2);
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        assert_eq!(document(&h).bytes, before.bytes);
    }
}

/// Pads select their exact qualified address, respect physical visibility and clear with filters.
#[test]
fn pads_select_without_footprint_authority_and_hide_with_their_layer() {
    let mut h = super::board_tracks::routable();
    let id = h.state().views.active.id();
    h.state_mut().set_selection_filters(id, &json!({"pads":true})).unwrap();
    h.run();
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    let footprint = board.footprints().next().unwrap();
    let pad = footprint.pads[0].clone();
    let target = Source::Pad(PadTarget {
        board: board.target,
        pad: pcbcraft_engine::board::Pad::parse(&footprint.id, &pad.number).unwrap().on_board(board.target.board),
    });
    let at = h.state().views.active.camera.screen(pad.center, h.get_by_label("PCB canvas").rect());
    let before = document(&h);
    click_at(&mut h, at, Modifiers::NONE);
    assert_eq!(h.state().views.active.inspection, vec![target]);
    assert!(h.state().views.active.board.selection.is_empty());
    for key in [Key::M, Key::R, Key::F, Key::E, Key::Delete] {
        h.key_press(key);
        h.run();
    }
    assert_eq!(document(&h), before);
    assert!(!h.state().views.active.board.editing_footprint());
    let layers = match pad.copper_layers.unwrap() {
        pcbcraft_engine::board::view::CopperLayers::Resolved { layers, .. } => layers,
        _ => panic!("configured land"),
    };
    for layer in layers {
        h.state_mut().views.active.board.set_layer(&layer.to_string(), false, Some(false));
    }
    h.run();
    assert!(h.state().views.active.inspection.is_empty());
    assert!(h.state_mut().select_inspection(id, vec![target], "replace").is_err());
    assert_eq!(document(&h), before);
}

/// Inspection belongs to the addressed pane, survives host relocation without being copied,
/// and cannot be sent to an incompatible workspace or a closed view.
#[test]
fn inspection_is_local_to_split_and_detached_views() {
    let mut h = harness();
    resistor_at_origin(&mut h);
    h.run();
    let primary = h.state().views.active.id();
    h.state_mut().set_selection_filters(primary, &json!({"pins":true})).unwrap();
    h.run();
    let (source, _) = pin(&h, 0);
    h.state_mut().select_inspection(primary, vec![source], "replace").unwrap();
    let before = document(&h);
    let child = h.state_mut().views.open_beside(primary).unwrap();
    assert!(h.state().views.view(child).unwrap().inspection.is_empty());
    h.state_mut().set_selection_filters(child, &json!({"pins":true})).unwrap();
    h.state_mut().select_inspection(child, vec![source], "replace").unwrap();
    let host = h.state_mut().views.detach_view(child).unwrap();
    assert_eq!(h.state().views.hosts[&host].focused, child);
    assert_eq!(h.state().views.view(child).unwrap().inspection, vec![source]);
    assert_eq!(h.state().views.view(primary).unwrap().inspection, vec![source]);
    h.state_mut().views.dock_view(child);
    let app = h.state_mut();
    app.views.view_mut(child).unwrap().switch(Workspace::Board, &app.session);
    assert!(app.views.view(child).unwrap().inspection.is_empty());
    assert!(app.select_inspection(child, vec![source], "replace").is_err());
    app.views.active.definition = Some(397);
    app.views.active.sync(&app.session);
    assert!(app.views.active.inspection.is_empty());
    app.views.active.definition = None;
    app.views.close_view(child);
    assert!(app.select_inspection(child, vec![source], "replace").is_err());
    assert_eq!(document(&h), before);
}

/// Modal ownership and a pin drag cannot acquire owner edit authority.
#[test]
fn pin_inspection_respects_modal_focus_and_does_not_drag_its_owner() {
    let mut h = harness();
    resistor_at_origin(&mut h);
    h.run();
    let id = h.state().views.active.id();
    h.state_mut().set_selection_filters(id, &json!({"pins":true})).unwrap();
    h.run();
    let (source, at) = pin(&h, 0);
    let before = document(&h);
    // Preferences is no longer modal; About still is.
    h.state_mut().dialog = Dialog::About;
    h.run();
    click_at(&mut h, at, Modifiers::NONE);
    assert!(h.state().views.active.inspection.is_empty());
    h.key_press(Key::Escape);
    h.run();
    h.hover_at(at);
    h.run();
    h.drag_at(at);
    h.run();
    h.hover_at(at + egui::vec2(50., 25.));
    h.run();
    h.event(egui::Event::PointerButton {
        pos: at + egui::vec2(50., 25.),
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    h.run_steps(20);
    assert!(h.state().views.active.schematic.tool.is_none());
    assert_eq!(document(&h), before);
    h.state_mut().select_inspection(id, vec![source], "replace").unwrap();
    assert_eq!(h.state().views.active.inspection, vec![source]);
}

/// Browser pin rows and the canvas share the semantic selection handler, while ordinary
/// owner selections retain their original live-command payload and clear inspection.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn browser_pins_share_semantics_and_legacy_selection_clears_inspection() {
    let mut h = harness();
    resistor_at_origin(&mut h);
    h.set_size(egui::vec2(1400., 900.));
    let id = h.state().views.active.id();
    h.state_mut().browser.open = true;
    h.state_mut().set_selection_filters(id, &json!({"pins":true})).unwrap();
    h.run();
    let (source, _) = pin(&h, 0);
    let before = document(&h);
    click(&mut h, "Expand Symbols");
    click(&mut h, "Expand Pins");
    let label = crate::inspection_selection::labels(&h.state().session, &[source])[0].clone();
    click(&mut h, &label);
    assert_eq!(h.state().views.active.inspection, vec![source]);
    assert!(h.state().views.active.schematic.selection.is_empty());
    let ctx = h.ctx.clone();
    h.state_mut().run_window_command(&ctx, "view.select", &json!({"view":id.0,"items":{"symbols":[],"wires":[]}})).unwrap();
    assert!(h.state().views.active.inspection.is_empty());
    assert_eq!(document(&h), before);
}

/// Canvas pad picking uses actual rotated copper contours rather than their bounding corners.
#[test]
fn pad_inspection_uses_shape_contours() {
    let h = super::board_tracks::routable();
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    let mut pad = board.footprints().next().unwrap().pads[0].clone();
    for shape in [
        pcbcraft_engine::board::definition::PadShape::Rectangle,
        pcbcraft_engine::board::definition::PadShape::Circle,
        pcbcraft_engine::board::definition::PadShape::Oval,
        pcbcraft_engine::board::definition::PadShape::RoundedRectangle,
    ] {
        pad.shape = shape.clone();
        pad.corner_radius_nm = 50_000;
        assert!(pad.contains_point(pad.center));
        for coordinate in [i64::MIN, i64::MAX] {
            assert!(!pad.contains_point(pcbcraft_engine::schematic::Point { x_nm: coordinate, y_nm: coordinate }));
        }
        assert_eq!(pad.contains_point(pad.copper.unwrap()[0]), shape == pcbcraft_engine::board::definition::PadShape::Rectangle);
    }
}

/// Repeated logical supply terminals on two symbol units retain distinct sheet/appearance
/// addresses, and saved arrangements contain filters but never an inspection selection.
#[test]
fn shared_unit_terminals_are_inspected_by_placed_appearance() {
    let mut h = harness();
    h.state_mut().run("project.new", &json!({}));
    h.state_mut().run(
        pcbcraft_engine::library::sources::LOAD,
        &json!({"source":"units","documents":{
        "library.json":include_str!("../../../../examples/native-parts/library.json"),
        "symbols/dual.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json")}}),
    );
    let definition = h.state().session.libraries().latest_symbol("parts-demo", "dual-amplifier").unwrap();
    let revision = h.state().session.revision();
    h.state_mut().place_catalog_symbol(&definition, json!({"x_nm":0,"y_nm":0,"expected_revision":revision}));
    let first = h.state().session.project().unwrap().symbols()[0].clone();
    let root = h.state().session.project().unwrap().sheet_target();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::sheets::CREATE_SHEET, &json!({"name":"Second","expected_revision":revision}));
    let second = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::PLACE_UNIT,
        &json!({"sheet":second.id(),"component":first.component_id(),"unit":"b","x_nm":0,"y_nm":0,"expected_revision":revision}),
    );
    h.run();
    assert_eq!(h.state().message, None);
    let id = h.state().views.active.id();
    h.state_mut().set_selection_filters(id, &json!({"pins":true})).unwrap();
    let a = Source::Terminal(TerminalTarget { sheet: root, terminal: first.terminals().into_iter().find(|pin| pin.number() == "3").unwrap() });
    h.state_mut().select_inspection(id, vec![a], "replace").unwrap();
    let saved = h.state().views.active.saved_state(&h.state().session).unwrap();
    let json = serde_json::to_value(&saved).unwrap();
    assert!(json.get("inspection").is_none());
    let restored = EditorView::from_state(ViewId(997), &saved, &h.state().session);
    assert!(restored.inspection.is_empty());
    assert!(restored.filters.pins);
    let before = document(&h);
    let app = h.state_mut();
    app.views.active.open_document(crate::editor_view::DocumentTarget::Sheet(second), &app.session);
    assert!(app.views.active.inspection.is_empty());
    assert!(app.select_inspection(id, vec![a], "replace").is_err());
    let terminal =
        app.session.project().unwrap().for_sheet(second).unwrap().symbols()[0].terminals().into_iter().find(|pin| pin.number() == "3").unwrap();
    let b = Source::Terminal(TerminalTarget { sheet: second, terminal });
    assert_ne!(a, b);
    app.select_inspection(id, vec![b], "replace").unwrap();
    assert_eq!(app.views.active.inspection, vec![b]);
    assert_eq!(document(&h), before);
}

/// A Browser land picks the same physical address as the canvas, with no footprint selection.
#[test]
fn browser_pads_share_the_canvas_handler() {
    let mut h = super::board_tracks::routable();
    let id = h.state().views.active.id();
    h.state_mut().browser.open = true;
    h.state_mut().set_selection_filters(id, &json!({"pads":true})).unwrap();
    h.run();
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    let footprint = board.footprints().next().unwrap();
    let source = Source::Pad(PadTarget {
        board: board.target,
        pad: pcbcraft_engine::board::Pad::parse(&footprint.id, &footprint.pads[0].number).unwrap().on_board(board.target.board),
    });
    let label = crate::inspection_selection::labels(&h.state().session, &[source])[0].clone();
    let before = document(&h);
    h.query_all_by_label("Expand Pads").next().unwrap().click();
    h.run();
    click(&mut h, &label);
    assert_eq!(h.state().views.active.inspection, vec![source]);
    assert!(h.state().views.active.board.selection.is_empty());
    assert_eq!(document(&h), before);
}

/// Inspecting a land highlights its filled copper alone, preserving its number and owner's
/// normal selection state. Removing inspection restores the layer ink without a circle badge.
#[test]
fn inspected_pad_highlights_its_copper_instead_of_drawing_a_ring() {
    let mut h = super::board_tracks::routable();
    let id = h.state().views.active.id();
    h.state_mut().set_selection_filters(id, &json!({"pads":true})).unwrap();
    h.run();
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    let footprint = board.footprints().next().unwrap();
    let pad = footprint.pads[0].clone();
    let target = Source::Pad(PadTarget {
        board: board.target,
        pad: pcbcraft_engine::board::Pad::parse(&footprint.id, &pad.number).unwrap().on_board(board.target.board),
    });
    let at = h.state().views.active.camera.screen(pad.center, h.get_by_label("PCB canvas").rect());
    let base = pcbcraft_chrome::canvas_scheme::active().copper_front;
    let highlight = pcbcraft_chrome::board::copper_emphasis(base, Some(true));
    let fills = |h: &Harness<'_, PcbApp>, color| {
        h.output().shapes.iter().filter(|shape| matches!(&shape.shape,egui::Shape::Path(path) if path.closed && path.fill==color && egui::Rect::from_points(&path.points).contains(at))).count()
    };
    assert_eq!(fills(&h, highlight), 0);
    assert_eq!(fills(&h, base), 1);
    h.state_mut().select_inspection(id, vec![target], "replace").unwrap();
    h.run();
    assert_eq!(fills(&h, highlight), 1);
    assert_eq!(fills(&h, base), 0);
    assert!(h.state().views.active.board.selection.is_empty());
    assert!(!h.output().shapes.iter().any(|shape|matches!(&shape.shape,egui::Shape::Circle(circle) if circle.center.distance(at)<0.01 && circle.radius==7. && circle.stroke.color==pcbcraft_chrome::Tokens::get().accent)));
    h.state_mut().select_inspection(id, vec![], "replace").unwrap();
    h.run();
    assert_eq!(fills(&h, base), 1);
}

/// A paused, unparsable dimension must hold review even though the pad still equals the model.
#[test]
fn unfinished_pad_width_blocks_review() {
    let mut h = super::board_tracks::routable();
    let view = h.state().views.active.id();
    h.state_mut().set_selection_filters(view, &json!({"pads":true})).unwrap();
    h.run();
    let (_, at) = first_pad(&h);
    click_at(&mut h, at, Modifiers::NONE);
    assert!(!h.state().views.active.board.editing_property);
    h.get_by_role_and_label(egui::Role::SpinButton, "Width").click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::A);
    h.run();
    h.get_by_role_and_label(egui::Role::SpinButton, "Width").type_text("-");
    h.run_steps(3);
    assert!(h.state().views.active.board.editing_property);
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(!h.state().views.active.board.editing_property);
}

/// An inspected pad exposes its own edit scope and can restore its footprint default.
#[test]
fn selected_pad_properties_can_reset_the_placed_override() {
    let mut h = super::board_tracks::routable();
    let view = h.state().views.active.id();
    h.state_mut().set_selection_filters(view, &json!({"pads":true})).unwrap();
    h.run();
    let (source, at) = first_pad(&h);
    let Source::Pad(pad) = source else { panic!("expected pad source") };
    let address = pad.pad.inspect();
    let footprint = address["footprint"].as_str().unwrap();
    let number = address["pad"].as_str().unwrap();
    click_at(&mut h, at, Modifiers::NONE);
    assert!(h.query_by_label("Pad Properties").is_some());
    assert!(h.query_by_label("Footprint default").is_some());
    let mut custom = h.state().session.project().unwrap().boards().next().unwrap().pad_properties(footprint, number).unwrap().effective.clone();
    custom.width_nm += 10_000;
    if custom.shape == pcbcraft_engine::board::definition::PadShape::Circle {
        custom.height_nm = custom.width_nm;
    }
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::board::padstack::SET_PAD_PROPERTIES,
        &json!({"footprint":footprint,"pad":number,"properties":custom,"expected_revision":revision}),
    );
    h.run();
    assert_eq!(h.state().message, None);
    assert!(h.query_by_label("Board override").is_some());
    h.get_by_label("Reset to footprint").click();
    h.run();
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    assert!(!board.pad_properties(footprint, number).unwrap().overridden);
}

/// Physical pads and footprints both expose Properties through a double-click and their context menu.
#[test]
fn board_properties_open_for_footprint_and_pad_pointer_actions() {
    for (pads, context_menu) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut h = super::board_tracks::routable();
        let view = h.state().views.active.id();
        h.state_mut().set_selection_filters(view, &json!({"pads":pads})).unwrap();
        h.state_mut().views.active.board.properties_collapsed = true;
        h.run();
        let (_, pad_at) = first_pad(&h);
        let at = if pads {
            pad_at
        } else {
            let board = h.state().session.project().unwrap().boards().next().unwrap();
            h.state().views.active.camera.screen(board.footprints().next().unwrap().position, h.get_by_label("PCB canvas").rect())
        };
        let before = document(&h);
        h.hover_at(at);
        // Let the ribbon click from fixture setup age out of egui's click counter.
        h.run_steps(24);
        if context_menu {
            for pressed in [true, false] {
                h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
                h.step();
            }
            h.run();
            h.get_by_label(if pads { "Pad Properties…" } else { "Footprint Properties…" }).click();
        } else {
            // The harness advances a quarter second per frame by default, too slow for two clicks.
            let start = h.ctx.input(|input| input.time);
            for (step, pressed) in [true, false, true, false].into_iter().enumerate() {
                h.input_mut().time = Some(start + (step + 1) as f64 * 0.02);
                h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
                h.step();
                if step == 1 {
                    assert!(matches!(h.state().dialog, crate::Dialog::None));
                }
            }
            // Opening the dialog may redraw the frame, clearing the transient pointer flag.
            // The dialog assertions below verify that the second click reached the tool.
            h.input_mut().time = None;
        }
        h.run();
        assert!(h.state().views.active.board.properties_collapsed);
        assert!(matches!(h.state().dialog, crate::Dialog::BoardProperties(_)), "pads={pads}, context menu={context_menu}");
        assert!(h.query_by_label(if pads { "Pad Properties" } else { "Footprint Properties" }).is_some());
        assert!(h.query_by_label("2D preview").is_some());
        h.get_by_label("Cancel").click();
        h.run();
        assert!(matches!(h.state().dialog, crate::Dialog::None));
        assert_eq!(document(&h), before);
    }
}

#[test]
fn footprint_properties_stages_rotation_until_apply() {
    let mut h = super::board_tracks::routable();
    let placed = |h: &Harness<'_, PcbApp>| {
        let project = h.state().session.project().unwrap();
        let footprint = project.boards().next().unwrap().footprints().next().unwrap();
        (footprint.id, footprint.rotation)
    };
    let (id, _) = placed(&h);
    let before = document(&h);
    for apply in [false, true] {
        h.state_mut().open_board_properties(crate::board_canvas::PropertiesTarget::Footprint(id.clone()));
        h.run();
        assert!(h.query_by_label("2D preview").is_some());
        click(&mut h, "Footprint rotation");
        h.get_by_label("Footprint rotation").type_text("90");
        h.run();
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(document(&h), before);
        click(&mut h, if apply { "Apply" } else { "Cancel" });
        assert!(matches!(h.state().dialog, crate::Dialog::None));
        if apply {
            assert_eq!(placed(&h).1, 90);
            assert_eq!(h.state().session.revision(), before.revision + 1);
        } else {
            assert_eq!(document(&h), before);
        }
    }
}

#[test]
fn pad_properties_previews_width_before_updating_the_placement() {
    let mut h = super::board_tracks::routable();
    h.state_mut().preferences.units = pcbcraft_chrome::units::Unit::Mm;
    let (source, _) = first_pad(&h);
    let Source::Pad(target) = source else { panic!("expected physical pad") };
    let address = target.pad.inspect();
    let footprint = address["footprint"].as_str().unwrap();
    let number = address["pad"].as_str().unwrap();
    let width = |h: &Harness<'_, PcbApp>| {
        h.state().session.project().unwrap().boards().next().unwrap().pad_properties(footprint, number).unwrap().effective.width_nm
    };
    let painted_width = |h: &Harness<'_, PcbApp>| {
        let preview = h.get_by_label("2D preview").rect();
        h.output()
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Path(path) if path.fill == pcbcraft_chrome::Tokens::get().accent => {
                    let bounds = egui::Rect::from_points(&path.points);
                    preview.contains_rect(bounds).then(|| bounds.width())
                }
                _ => None,
            })
            .unwrap()
    };
    let before = document(&h);
    let width_nm = width(&h) - 10_000;
    h.state_mut().open_board_properties(crate::board_canvas::PropertiesTarget::Pad(target.pad));
    h.run();
    let old_preview = painted_width(&h);
    h.get_by_role_and_label(egui::Role::SpinButton, "Width").click();
    h.run();
    h.event(egui::Event::Text(format!("{}", width_nm as f64 / 1_000_000.)));
    h.run();
    h.key_press(egui::Key::Enter);
    h.run();
    assert!(painted_width(&h) < old_preview);
    assert_eq!(document(&h), before);
    click(&mut h, "Apply");
    assert!(matches!(h.state().dialog, crate::Dialog::None));
    assert_eq!(width(&h), width_nm);
    assert_eq!(h.state().session.revision(), before.revision + 1);
}

/// The disposable pose and committed flip agree on where an SMD mounting override appears.
#[test]
fn pad_stack_flip_preview_matches_committed_mounting_side() {
    use pcbcraft_engine::{
        board::padstack::{CopperOverride, CopperSelector, LayerFeature, OffsetLand, PadStack},
        schematic::Point,
    };

    let mut h = super::board_tracks::routable();
    let (footprint, position, layer, mut properties) = {
        let project = h.state().session.project().unwrap();
        let board = project.boards().next().unwrap();
        let footprint = board.footprints().next().unwrap();
        let layer = board.setup().unwrap().copper_stack().next().unwrap().layer;
        (footprint.id.clone(), footprint.position, layer, board.pad_properties(&footprint.id, "1").unwrap().effective.clone())
    };
    properties.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride {
            layer: CopperSelector::Mounting,
            feature: LayerFeature::Shape { land: OffsetLand { geometry: properties.land(), offset: Point { x_nm: 60_000, y_nm: 30_000 } } },
        }],
        ..PadStack::default()
    }));
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::board::padstack::SET_PAD_PROPERTIES,
        &json!({"footprint":footprint,"pad":"1","properties":properties,"expected_revision":revision}),
    );
    assert_eq!(h.state().message, None);
    let previewed = {
        let app = h.state();
        let board = app.session.project().unwrap().boards().next().unwrap();
        let source = app.views.active.input(&app.session).unwrap();
        let mut preview = board.footprint(&footprint).unwrap();
        crate::board_canvas::preview_footprint(&mut preview, source, board, position, 0, true);
        assert!(preview.pads[0].copper_land_on(layer).is_none());
        preview.pads[0].clone()
    };
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::SET_FOOTPRINT_TRANSFORM,
        &json!({"footprint":footprint,"x_nm":position.x_nm,"y_nm":position.y_nm,"rotation":0,"side":"back","expected_revision":revision}),
    );
    assert_eq!(h.state().message, None);
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    let layer = board.setup().unwrap().copper_stack().last().unwrap().layer;
    let placed = board.footprint(&footprint).unwrap();
    assert!(previewed.copper_land_on(layer).is_some());
    assert_eq!(previewed.copper_land_on(layer), placed.pads[0].copper_land_on(layer));
}

/// Add a real bus entry clear of the resistor and select it for keyboard dispatch.
fn select_bus_entry(h: &mut Harness<'_, PcbApp>) -> crate::bus::Item {
    let g = pcbcraft_engine::schematic::GRID_NM;
    let revision = h.state().session.revision();
    h.state_mut()
        .run(pcbcraft_engine::buses::PLACE_ENTRY, &json!({"x_nm":-20 * g,"y_nm":-20 * g,"direction":"up_right","expected_revision":revision}));
    h.run();
    let item = crate::bus::Item::Entry(h.state().session.project().unwrap().bus_entries()[0].id);
    h.state_mut().views.active.schematic.selection = item.selection();
    item
}

/// A selected bus entry kept beside an additive pin inspection still takes its own keys, so R
/// turns the entry instead of being swallowed as an inspection-only shortcut.
#[test]
fn additive_pin_inspection_keeps_bus_entry_keys() {
    let mut h = harness();
    resistor_at_origin(&mut h);
    let id = h.state().views.active.id();
    h.state_mut().set_selection_filters(id, &json!({"pins":true})).unwrap();
    h.run();
    let entry = select_bus_entry(&mut h);
    let (target, _) = pin(&h, 0);
    h.state_mut().select_inspection(id, vec![target], "add").unwrap();
    h.run();
    assert_eq!(h.state().views.active.inspection, vec![target]);
    assert_eq!(h.state().views.active.schematic.selected_bus(), Some(entry));
    h.key_press(Key::R);
    h.run();
    assert_eq!(h.state().session.project().unwrap().bus_entries()[0].direction, pcbcraft_engine::buses::Direction::UpLeft);
}

/// Shift and Ctrl clicks on a bus entry extend the shared selection like other objects and keep an
/// inspected pin, instead of clearing the inspection as a plain click does.
#[test]
fn modified_bus_entry_click_keeps_pin_inspection() {
    let mut h = harness();
    resistor_at_origin(&mut h);
    h.set_size(egui::vec2(1400., 900.));
    h.run();
    let id = h.state().views.active.id();
    h.state_mut().set_selection_filters(id, &json!({"pins":true})).unwrap();
    let g = pcbcraft_engine::schematic::GRID_NM;
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::buses::PLACE_ENTRY, &json!({"x_nm":6 * g,"y_nm":6 * g,"direction":"up_right","expected_revision":revision}));
    h.run();
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    let project = h.state().session.project().unwrap();
    let entry = &project.bus_entries()[0];
    let item = crate::bus::Item::Entry(entry.id);
    let canvas = h.get_by_label("Schematic canvas").rect();
    let camera = &h.state().views.active.camera;
    let (start, end) = (camera.screen(entry.at, canvas), camera.screen(entry.wire_end(), canvas));
    let mid = start + (end - start) / 2.0;
    for modifier in [Modifiers::SHIFT, Modifiers::CTRL] {
        let (target, _) = pin(&h, 0);
        h.state_mut().select_inspection(id, vec![target], "replace").unwrap();
        h.state_mut().views.active.schematic.selection = Default::default();
        h.run();
        click_at(&mut h, mid, modifier);
        assert_eq!(h.state().views.active.inspection, vec![target]);
        assert_eq!(h.state().views.active.schematic.selected_bus(), Some(item));
    }
    click_at(&mut h, mid, Modifiers::NONE);
    assert!(h.state().views.active.inspection.is_empty());
    assert_eq!(h.state().views.active.schematic.selected_bus(), Some(item));
}

/// Neither inspection-only suppression nor a selected bus entry may steal a drawing shortcut.
#[test]
fn modified_backspace_starts_wire_with_pin_inspection_or_bus_selection() {
    for select_bus in [false, true] {
        let mut h = harness();
        resistor_at_origin(&mut h);
        let id = h.state().views.active.id();
        h.state_mut().set_selection_filters(id, &json!({"pins":true})).unwrap();
        h.run();
        if select_bus {
            select_bus_entry(&mut h);
        } else {
            let (target, _) = pin(&h, 0);
            h.state_mut().select_inspection(id, vec![target], "replace").unwrap();
        }
        h.state_mut().keymap.bind(crate::keymap::SCHEMATIC_DRAW_WIRE, "Shift+Backspace", false).unwrap();
        let before = document(&h);
        h.key_press_modifiers(Modifiers::SHIFT, Key::Backspace);
        h.run();
        assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Wire { .. })));
        assert_eq!(document(&h), before);
    }
}

/// Inspection-only selections route edit-key suppression through `Keymap`: remapped edit keys
/// stay blocked, while remapped drawing tools moved onto old edit defaults stay available.
#[test]
fn inspection_edit_guard_respects_remapped_shortcuts() {
    // Schematic: remap Move -> J and Draw Wire -> M.
    {
        let mut h = harness();
        resistor_at_origin(&mut h);
        h.set_size(egui::vec2(1400., 900.));
        h.run();
        h.state_mut().keymap.bind(crate::keymap::SCHEMATIC_MOVE, "J", false).unwrap();
        h.state_mut().keymap.bind(crate::keymap::SCHEMATIC_DRAW_WIRE, "M", false).unwrap();
        let id = h.state().views.active.id();
        h.state_mut().set_selection_filters(id, &json!({"pins":true})).unwrap();
        h.run();
        let (target, at) = pin(&h, 0);
        click_at(&mut h, at, Modifiers::NONE);
        assert_eq!(h.state().views.active.inspection, vec![target]);
        let before = document(&h);
        // Hover over the symbol body so unguarded Move would grab it.
        h.hover_at(canvas_center(&h));
        h.run();
        h.key_press(Key::J);
        h.run();
        assert!(h.state().views.active.schematic.tool.is_none());
        assert_eq!(document(&h), before);
        // M is now Draw Wire (an explicit drawing tool) and must not be swallowed.
        h.key_press(Key::M);
        h.run();
        assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Wire { .. })));
    }

    // Board: remap Move -> J, Rotate CW -> K, and Route -> M.
    {
        let mut h = super::board_tracks::routable();
        h.state_mut().keymap.bind(crate::keymap::BOARD_MOVE, "J", false).unwrap();
        h.state_mut().keymap.bind(crate::keymap::BOARD_ROTATE_CW, "K", false).unwrap();
        h.state_mut().keymap.bind(crate::keymap::BOARD_ROUTE, "M", false).unwrap();
        let id = h.state().views.active.id();
        h.state_mut().set_selection_filters(id, &json!({"pads":true})).unwrap();
        h.run();
        let (target, at) = first_pad(&h);
        click_at(&mut h, at, Modifiers::NONE);
        assert_eq!(h.state().views.active.inspection, vec![target]);
        let before = document(&h);
        let footprint_pos = h.state().session.project().unwrap().boards().next().unwrap().footprints().next().unwrap().position;
        let body = h.state().views.active.camera.screen(footprint_pos, h.get_by_label("PCB canvas").rect());
        h.hover_at(body);
        h.run();
        for key in [Key::J, Key::K] {
            h.key_press(key);
            h.run();
        }
        assert!(h.state().views.active.board.draft.is_none());
        assert_eq!(document(&h), before);
        // M is now Board Route (an explicit drawing tool) and must not be swallowed.
        h.key_press(Key::M);
        h.run();
        assert!(h.state().views.active.board.tracks.tool);
    }
}

/// Schematic pin and wire context menus display dynamic shortcut labels from `Keymap`.
#[test]
fn schematic_context_menus_display_remapped_no_connect_and_grab_shortcuts() {
    let has_text = |h: &Harness<'_, PcbApp>, needle: &str| {
        h.output().shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.job.text == needle))
    };

    // Pin context menu: Mark no connect reflects remapped SCHEMATIC_NO_CONNECT.
    {
        let mut h = harness();
        resistor_at_origin(&mut h);
        h.set_size(egui::vec2(1400., 900.));
        h.run();
        h.state_mut().keymap.bind(crate::keymap::SCHEMATIC_NO_CONNECT, "J", false).unwrap();
        let (_, at) = pin(&h, 0);
        h.hover_at(at);
        h.run();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
            h.run();
        }
        assert!(has_text(&h, "Mark no connect"));
        assert!(has_text(&h, "J"));
        assert!(!has_text(&h, "Q"));
    }

    // Wire context menu: Grab reflects remapped SCHEMATIC_GRAB.
    {
        let mut h = harness();
        new_project(&mut h);
        h.set_size(egui::vec2(1400., 900.));
        let p = |x: i64, y: i64| json!({"x_nm":x * 1_270_000,"y_nm":y * 1_270_000});
        let revision = h.state().session.revision();
        h.state_mut()
            .run(pcbcraft_engine::DRAW_WIRE, &json!({"from":p(-4, 0),"to":p(4, 0),"bends":[],"auto_heal":false,"expected_revision":revision}));
        h.run();
        h.state_mut().keymap.bind(crate::keymap::SCHEMATIC_GRAB, "K", false).unwrap();
        let canvas = h.get_by_label("Schematic canvas").rect();
        let project = h.state().session.snapshot().unwrap();
        let path = project.wire_path(&project.wires()[0]);
        let start = h.state().views.active.camera.screen(path[0], canvas);
        let end = h.state().views.active.camera.screen(path[1], canvas);
        let mid = start + (end - start) / 2.0;
        h.hover_at(mid);
        h.run();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: mid, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
            h.run();
        }
        assert!(has_text(&h, "Grab"));
        assert!(has_text(&h, "K"));
        assert!(!has_text(&h, "G"));
    }
}

/// During live board routing, Ctrl grid-bypass on layer-via keys never steals bound `Ctrl+<key>` commands.
#[test]
fn routing_ctrl_bypass_does_not_steal_bound_ctrl_shortcuts() {
    use pcbcraft_engine::schematic::Point;

    let mut h = super::board_tracks::routable();
    h.state_mut().keymap.bind(crate::keymap::BOARD_BACK_LAYER, "J", false).unwrap();
    h.state_mut().keymap.bind(crate::keymap::VIEW_SWITCH_UNITS, "Ctrl+J", false).unwrap();
    h.key_press(Key::X);
    h.run();
    let start = super::board_tracks::at(&h, Point { x_nm: 1_270_000, y_nm: -5_080_000 });
    click_canvas_at(&mut h, start);
    h.run_steps(20);
    assert!(h.state().views.active.board.tracks.routing());

    let units_before = h.state().preferences.units;
    let layer_before = h.state().views.active.board.active_layer.clone();
    let ctrl = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
    h.key_press_modifiers(ctrl, Key::J);
    h.run();
    assert_ne!(h.state().preferences.units, units_before, "Ctrl+J must trigger bound VIEW_SWITCH_UNITS instead of BOARD_BACK_LAYER");
    assert_eq!(h.state().views.active.board.active_layer, layer_before);
}

/// Placed castellated pads stay read-only with an explanation in both the inspector and modal.
#[test]
fn castellated_placed_pad_properties_are_read_only_in_inspector_and_modal() {
    use pcbcraft_engine::{
        authoring::{Action, Item, Kind, Primitive, Session as AuthoringSession},
        board::definition::{CopperBinding, PadShape, RectPad},
        schematic::Point,
    };

    let mut editor = AuthoringSession::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    editor.execute(editor.revision(), Action::Delete { objects: vec![1, 2] }).unwrap();
    for (index, x_nm) in [(1, 0_i64), (2, 2_540_000_i64)] {
        let pad = RectPad {
            number: index.to_string(),
            center: Point { x_nm, y_nm: 0 },
            width_nm: 1_500_000,
            height_nm: 1_500_000,
            rotation: 0,
            shape: PadShape::Circle,
            copper: CopperBinding::AllCopper,
            corner_radius_nm: 0,
            drill_nm: Some(800_000),
            plated_slot: None,
            machining: Vec::new(),
            opposite_copper: None,
            pad_stack: None,
            process: None,
            castellated: true,
            finished_hole: None,
        };
        editor.execute(editor.revision(), Action::Insert { primitive: Primitive::Pad { pad } }).unwrap();
    }
    let item = editor.snapshot();
    let def = item.footprint().unwrap();
    let manifest =
        json!({"format":pcbcraft_engine::library::LIBRARY_FORMAT,"id":def.library,"name":"Castellated UI fixture","license":def.license}).to_string();
    let native = item.export_native().unwrap().to_string();

    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    h.state_mut()
        .session
        .execute("library.load_source", &json!({"source":"castellated-ui","documents":{"library.json":manifest,"footprints/module.json":native}}))
        .unwrap();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":revision}));
    let component = h.state().session.project().unwrap().components().next().unwrap().id();
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ASSIGN_FOOTPRINT,
        &json!({"component":component,"library":def.library,"definition":def.id,"definition_revision":def.revision,"mapping":{"1":"1","2":"2"},"expected_revision":revision}),
    );
    let revision = h.state().session.revision();
    h.state_mut()
        .run(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":revision}));
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":revision}));
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":0,"y_nm":0,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h.query_all_by_label("Fit board").next().unwrap().click();
    h.run();
    click(&mut h, "Activate layer Top");

    let view = h.state().views.active.id();
    h.state_mut().set_selection_filters(view, &json!({"pads":true})).unwrap();
    h.run();
    let (source, at) = first_pad(&h);
    let Source::Pad(target) = source else { panic!("expected physical pad") };
    let before = document(&h);

    // Contextual Pad Properties inspector shows read-only notice and disables controls and Apply.
    click_at(&mut h, at, Modifiers::NONE);
    assert!(h.query_by_label("Pad Properties").is_some());
    assert!(h.query_by_label(crate::pad_properties::CASTELLATED_OVERRIDE_NOTICE).is_some());
    assert!(h.get_by_role_and_label(egui::Role::SpinButton, "Width").accesskit_node().is_disabled());
    assert!(h.get_by_role_and_label(egui::Role::Button, "Apply").accesskit_node().is_disabled());
    assert_eq!(document(&h), before);

    // Collapse the inspector before opening the modal so role/label queries address only the modal.
    h.state_mut().views.active.board.properties_collapsed = true;
    h.run();
    h.state_mut().open_board_properties(crate::board_canvas::PropertiesTarget::Pad(target.pad));
    h.run();
    assert!(h.query_by_label("Pad Properties").is_some());
    assert!(h.query_by_label("2D preview").is_some());
    assert!(h.query_by_label(crate::pad_properties::CASTELLATED_OVERRIDE_NOTICE).is_some());
    assert!(h.get_by_role_and_label(egui::Role::SpinButton, "Width").accesskit_node().is_disabled());
    assert!(h.get_by_role_and_label(egui::Role::Button, "Apply").accesskit_node().is_disabled());
    assert!(!h.get_by_role_and_label(egui::Role::Button, "Cancel").accesskit_node().is_disabled());
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, crate::Dialog::None));
    assert_eq!(document(&h), before);
}
