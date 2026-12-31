use crate::{PcbApp, schematic_canvas::Tool, tests::click};
use egui::{Key, Modifiers, PointerButton, Pos2, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use pcbcraft_engine::{
    DRAW_WIRE, MOVE_SYMBOL, PLACE_SYMBOL,
    schematic::{GRID_NM, Point},
};
use serde_json::json;

/// Keep the fixture clear of the floating Browser; use real engine commands for its contents.
fn harness() -> Harness<'static, PcbApp> {
    let mut app = PcbApp::default();
    app.session.apply("project.new", &json!({"name":"Selection"})).unwrap();
    for x in [-15, 15] {
        app.session
            .apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":x*GRID_NM,"y_nm":0,"expected_revision":app.session.revision()}))
            .unwrap();
    }
    app.session.apply(DRAW_WIRE,&json!({"from":{"symbol":"symbol-2","terminal":"2"},"to":{"symbol":"symbol-3","terminal":"1"},"bends":[],"expected_revision":app.session.revision()})).unwrap();
    let mut h = Harness::builder().with_size(vec2(1400.0, 900.0)).with_max_steps(20).build_ui_state(|ui, app| app.frame(ui), app);
    h.run();
    h
}

/// Position a test gesture in model coordinates using the actual canvas transform.
fn point(h: &Harness<'_, PcbApp>, x: i64, y: i64) -> Pos2 {
    h.state().views.active.camera.screen(Point { x_nm: x * GRID_NM, y_nm: y * GRID_NM }, h.get_by_label("Schematic canvas").rect())
}

/// Hold either mouse button and carry its modifiers into every frame of the drag.
fn start(h: &mut Harness<'_, PcbApp>, from: Pos2, to: Pos2, button: PointerButton, modifiers: Modifiers) {
    h.event(egui::Event::ModifiersChanged(modifiers));
    h.event(egui::Event::PointerMoved(from));
    h.event(egui::Event::PointerButton { pos: from, button, pressed: true, modifiers });
    h.run();
    h.event(egui::Event::PointerMoved(from + (to - from) * 0.5));
    h.run();
    h.event(egui::Event::PointerMoved(to));
    h.run();
}

/// Release the captured mouse button without synthesizing an unrelated click.
fn release(h: &mut Harness<'_, PcbApp>, to: Pos2, button: PointerButton, modifiers: Modifiers) {
    h.event(egui::Event::PointerButton { pos: to, button, pressed: false, modifiers });
    h.run();
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    h.run();
}

/// Both buttons render a real Window/Crossing overlay, select symbols and wires, and leave
/// project data/history untouched. Right drags never open the stationary-click context menu.
#[test]
fn both_buttons_draw_boxes_and_respect_direction() {
    for button in [PointerButton::Primary, PointerButton::Secondary] {
        let mut h = harness();
        let before = h.state().session.inspect();
        let from = point(&h, -21, -7);
        let to = point(&h, 21, 7);
        start(&mut h, from, to, button, Modifiers::NONE);
        assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::BoxSelect { .. })));
        assert!(h.output().shapes.iter().any(|shape| matches!(&shape.shape,egui::Shape::Text(text) if text.galley.text()=="Window · 3 items")));
        release(&mut h, to, button, Modifiers::NONE);
        assert_eq!(h.state().views.active.schematic.selection.len(), 3);
        assert_eq!(h.state().session.inspect(), before);
        assert!(!egui::Popup::is_any_open(&h.ctx));
        // A partial symbol body excludes the wire and reverses from containment to crossing.
        let a = point(&h, -16, -5);
        let b = point(&h, -14, 5);
        start(&mut h, a, b, button, Modifiers::NONE);
        release(&mut h, b, button, Modifiers::NONE);
        assert!(h.state().views.active.schematic.selection.is_empty());
        start(&mut h, b, a, button, Modifiers::NONE);
        assert!(h.output().shapes.iter().any(|shape| matches!(&shape.shape,egui::Shape::Text(text) if text.galley.text()=="Crossing · 1 items")));
        release(&mut h, a, button, Modifiers::NONE);
        assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some("symbol-2"));
        assert_eq!(h.state().session.inspect(), before);
        click(&mut h, "Expand Symbols");
        let row = h.get_by_label("R1  R");
        assert_eq!(row.accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    }
}

/// Shift/Ctrl apply to the starting selection, and cancelling or invalidating the drag restores
/// it.
#[test]
fn modifiers_escape_and_stale_edits_are_safe() {
    let mut h = harness();
    for (x, modifiers, expected) in [(-15, Modifiers::NONE, 1), (15, Modifiers::SHIFT, 2), (-15, Modifiers::CTRL, 1)] {
        let from = point(&h, x - 5, -5);
        let to = point(&h, x + 5, 5);
        start(&mut h, from, to, PointerButton::Secondary, modifiers);
        release(&mut h, to, PointerButton::Secondary, modifiers);
        assert_eq!(h.state().views.active.schematic.selection.symbols.len(), expected);
    }
    let selected = h.state().views.active.schematic.selection.clone();
    let from = point(&h, -22, -8);
    let to = point(&h, 22, 8);
    start(&mut h, from, to, PointerButton::Primary, Modifiers::NONE);
    h.key_press(Key::Escape);
    h.run();
    release(&mut h, to, PointerButton::Primary, Modifiers::NONE);
    assert_eq!(h.state().views.active.schematic.selection, selected);
    start(&mut h, from, to, PointerButton::Secondary, Modifiers::NONE);
    let revision = h.state().session.revision();
    h.state_mut().session.apply(MOVE_SYMBOL, &json!({"symbol":"symbol-2","x_nm":-15*GRID_NM,"y_nm":GRID_NM,"expected_revision":revision})).unwrap();
    h.run();
    release(&mut h, to, PointerButton::Secondary, Modifiers::NONE);
    assert_eq!(h.state().views.active.schematic.selection, selected);
}

/// A selected member drags the whole group through one command, including the connecting route;
/// Delete also commits once and undo restores the exact project. Cancelled moves change nothing.
#[test]
fn group_drag_delete_and_undo_use_atomic_commands() {
    let mut h = harness();
    let from = point(&h, -22, -8);
    let to = point(&h, 22, 8);
    start(&mut h, from, to, PointerButton::Primary, Modifiers::NONE);
    release(&mut h, to, PointerButton::Primary, Modifiers::NONE);
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    let from = point(&h, -15, 0);
    let to = point(&h, -10, 4);
    start(&mut h, from, to, PointerButton::Primary, Modifiers::NONE);
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::MoveItems { .. })));
    assert_eq!(h.state().session.revision(), revision);
    release(&mut h, to, PointerButton::Primary, Modifiers::NONE);
    assert_eq!(h.state().session.revision(), revision + 1);
    for (old, new) in before.symbols().iter().zip(h.state().session.project().unwrap().symbols()) {
        assert_eq!(new.position, Point { x_nm: old.position.x_nm + 5 * GRID_NM, y_nm: old.position.y_nm + 4 * GRID_NM });
    }
    click(&mut h, "Undo");
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    start(&mut h, from, to, PointerButton::Primary, Modifiers::NONE);
    h.key_press(Key::Escape);
    h.run();
    release(&mut h, to, PointerButton::Primary, Modifiers::NONE);
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    let revision = h.state().session.revision();
    h.key_press(Key::Delete);
    h.run();
    assert_eq!(h.state().session.revision(), revision + 1);
    assert!(h.state().session.project().unwrap().symbols().is_empty());
    assert!(h.state().session.project().unwrap().wires().is_empty());
    click(&mut h, "Undo");
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// Crossing tests actual segments: an empty corner of an L-shaped wire's bounding box misses.
#[test]
fn crossing_ignores_empty_wire_bounds_and_middle_drag_only_pans() {
    let mut h = harness();
    let revision = h.state().session.revision();
    h.state_mut().session.apply(DRAW_WIRE,&json!({"from":{"x_nm":0,"y_nm":10*GRID_NM},"to":{"x_nm":10*GRID_NM,"y_nm":20*GRID_NM},"bends":[{"x_nm":10*GRID_NM,"y_nm":10*GRID_NM}],"expected_revision":revision})).unwrap();
    h.run();
    let from = point(&h, 5, 17);
    let to = point(&h, 2, 14);
    start(&mut h, from, to, PointerButton::Secondary, Modifiers::NONE);
    release(&mut h, to, PointerButton::Secondary, Modifiers::NONE);
    assert!(h.state().views.active.schematic.selection.is_empty());
    let from = point(&h, 5, 12);
    let to = point(&h, 2, 8);
    start(&mut h, from, to, PointerButton::Secondary, Modifiers::NONE);
    release(&mut h, to, PointerButton::Secondary, Modifiers::NONE);
    assert!(h.state().views.active.schematic.selection.single_wire().is_some());
    let selected = h.state().views.active.schematic.selection.clone();
    let before = h.state().session.inspect();
    let original = point(&h, 0, 0);
    start(&mut h, from, to, PointerButton::Middle, Modifiers::NONE);
    release(&mut h, to, PointerButton::Middle, Modifiers::NONE);
    assert_ne!(point(&h, 0, 0), original);
    assert_eq!(h.state().views.active.schematic.selection, selected);
    assert_eq!(h.state().session.inspect(), before);
}

/// A fast drag can move and release between frames; it must finish rather than leave a stuck tool.
#[test]
fn coalesced_move_and_release_finishes_selection() {
    for button in [PointerButton::Primary, PointerButton::Secondary] {
        let mut h = harness();
        let from = point(&h, -22, -8);
        let to = point(&h, 22, 8);
        h.hover_at(from);
        h.event(egui::Event::PointerButton { pos: from, button, pressed: true, modifiers: Modifiers::NONE });
        h.run();
        h.hover_at(to);
        h.event(egui::Event::PointerButton { pos: to, button, pressed: false, modifiers: Modifiers::NONE });
        h.run();
        assert!(h.state().views.active.schematic.tool.is_none());
        assert_eq!(h.state().views.active.schematic.selection.len(), 3);
    }
}

/// Losing window focus cancels a held box or group move even without a mouse-up event.
#[test]
fn focus_loss_cancels_uncommitted_gestures() {
    let mut h = harness();
    let from = point(&h, -22, -8);
    let to = point(&h, 22, 8);
    start(&mut h, from, to, PointerButton::Primary, Modifiers::NONE);
    h.event(egui::Event::WindowFocused(false));
    h.run();
    assert!(h.state().views.active.schematic.tool.is_none());
    assert!(h.state().views.active.schematic.selection.is_empty());
    release(&mut h, to, PointerButton::Primary, Modifiers::NONE);
    h.event(egui::Event::WindowFocused(true));
    h.run();
    start(&mut h, from, to, PointerButton::Primary, Modifiers::NONE);
    release(&mut h, to, PointerButton::Primary, Modifiers::NONE);
    let before = h.state().session.inspect();
    let selected = h.state().views.active.schematic.selection.clone();
    let from = point(&h, -15, 0);
    let to = point(&h, -10, 4);
    start(&mut h, from, to, PointerButton::Primary, Modifiers::NONE);
    h.event(egui::Event::WindowFocused(false));
    h.run();
    assert!(h.state().views.active.schematic.tool.is_none());
    assert_eq!(h.state().views.active.schematic.selection, selected);
    release(&mut h, to, PointerButton::Primary, Modifiers::NONE);
    assert_eq!(h.state().session.inspect(), before);
}

/// Ground/power symbols and text labels use their painted bounds for box selection. Group
/// dragging and Delete must keep every selected anchor together and share one undo step.
#[test]
fn named_anchors_box_select_move_delete_and_filter() {
    let mut h = harness();
    for (style, x) in [("gnd", -15), ("vcc", -5), ("local", 5), ("global", 15)] {
        let revision = h.state().session.revision();
        if matches!(style, "gnd" | "vcc") {
            let d = h.state().session.libraries().latest_symbol("power", style).unwrap();
            h.state_mut().session.apply(PLACE_SYMBOL,&json!({"library":"power","definition":style,"definition_revision":d.revision(),"definition_digest":pcbcraft_engine::library::sources::symbol_digest(&d).unwrap(),"x_nm":x*GRID_NM,"y_nm":15*GRID_NM,"expected_revision":revision})).unwrap();
        } else {
            h.state_mut()
                .session
                .apply(
                    pcbcraft_engine::net_labels::ADD,
                    &json!({"name":"GND","style":style,"x_nm":x*GRID_NM,"y_nm":15*GRID_NM,"expected_revision":revision}),
                )
                .unwrap();
        }
    }
    h.run();
    let from = point(&h, -22, 10);
    let to = point(&h, 22, 24);
    start(&mut h, from, to, PointerButton::Primary, Modifiers::NONE);
    assert!(h.output().shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text()=="Window · 4 items")));
    release(&mut h, to, PointerButton::Primary, Modifiers::NONE);
    assert_eq!(h.state().views.active.schematic.selection.len(), 4);
    let glyph = point(&h, -15, 17);
    for (modifiers, count) in [(Modifiers::CTRL, 3), (Modifiers::COMMAND, 4)] {
        h.event(egui::Event::ModifiersChanged(modifiers));
        h.event(egui::Event::PointerMoved(glyph));
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: glyph, button: PointerButton::Primary, pressed, modifiers });
            h.run();
        }
        h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
        h.run();
        assert_eq!(h.state().views.active.schematic.selection.len(), count);
    }
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    // Grab the ground glyph rather than its wire-start anchor.
    let from = point(&h, -15, 17);
    let to = point(&h, -10, 21);
    start(&mut h, from, to, PointerButton::Primary, Modifiers::NONE);
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::MoveItems { .. })));
    release(&mut h, to, PointerButton::Primary, Modifiers::NONE);
    assert_eq!(h.state().session.revision(), revision + 1);
    for (old, new) in before
        .symbols()
        .iter()
        .filter(|s| s.definition.library == "power")
        .zip(h.state().session.project().unwrap().symbols().iter().filter(|s| s.definition.library == "power"))
    {
        assert_eq!(new.position, Point { x_nm: old.position.x_nm + 5 * GRID_NM, y_nm: old.position.y_nm + 4 * GRID_NM });
    }
    for (old, new) in before.net_labels().iter().zip(h.state().session.project().unwrap().net_labels()) {
        assert_eq!(new.at, Point { x_nm: old.at.x_nm + 5 * GRID_NM, y_nm: old.at.y_nm + 4 * GRID_NM });
    }
    click(&mut h, "Undo");
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    // Delete while hovering a selected ground must delete the entire group.
    let glyph = point(&h, -15, 17);
    h.hover_at(glyph);
    h.run();
    h.key_press(Key::Delete);
    h.run();
    assert!(h.state().session.project().unwrap().net_labels().is_empty());
    assert_eq!(h.state().session.project().unwrap().symbols().len(), 2);
    click(&mut h, "Undo");
    let view = h.state().views.active.id();
    h.state_mut().set_selection_filters(view, &json!({"symbols":false})).unwrap();
    let from = point(&h, -22, 10);
    let to = point(&h, 22, 24);
    start(&mut h, from, to, PointerButton::Secondary, Modifiers::NONE);
    release(&mut h, to, PointerButton::Secondary, Modifiers::NONE);
    assert_eq!(h.state().views.active.schematic.selection.net_labels.len(), 2);
    assert!(h.state().views.active.schematic.selection.net_labels.iter().all(|id| before.net_labels().iter().any(|label| label.object_id() == *id
        && matches!(label.style, pcbcraft_engine::net_labels::Style::Local | pcbcraft_engine::net_labels::Style::Global))));
}

/// The two-resistor fixture with a default 16 x 10 grid sheet symbol below them, its top-left
/// corner at (-8, 10) grid. The child's `OUT` label puts a pin on the right edge at (8, 14)
/// grid, and a wire runs from that pin to a free end at (20, 14) grid.
fn sheet_harness() -> (Harness<'static, PcbApp>, String, u64) {
    use pcbcraft_engine::{
        hierarchy::{ADD_LABEL, CREATE_CHILD},
        schematic::WireEndpoint,
    };
    let mut h = harness();
    let app = h.state_mut();
    let parent = app.session.project().unwrap().sheet_target();
    let revision = app.session.revision();
    app.session
        .apply(CREATE_CHILD, &json!({"sheet":parent.id(),"name":"Child","x_nm":-8*GRID_NM,"y_nm":10*GRID_NM,"expected_revision":revision}))
        .unwrap();
    let child = app.session.project().unwrap().sheets().nth(1).unwrap().target;
    let revision = app.session.revision();
    app.session
        .apply(ADD_LABEL, &json!({"sheet":child.id(),"name":"OUT","direction":"output","x_nm":0,"y_nm":0,"expected_revision":revision}))
        .unwrap();
    let out = app.session.project().unwrap().for_sheet(child).unwrap().hierarchical_labels()[0].id;
    let revision = app.session.revision();
    let to = json!({"x_nm":20*GRID_NM,"y_nm":14*GRID_NM});
    app.session
        .apply(DRAW_WIRE, &json!({"sheet":parent.id(),"from":WireEndpoint::SheetPin(out).inspect(),"to":to,"bends":[],"auto_heal":false,"expected_revision":revision}))
        .unwrap();
    let block = format!("sheet-symbol-{}", app.session.project().unwrap().for_sheet(parent).unwrap().sheet_symbols()[0].id);
    h.run();
    (h, block, out)
}

/// Click once with modifiers held through the press and release.
fn click_with(h: &mut Harness<'_, PcbApp>, at: Pos2, modifiers: Modifiers) {
    h.event(egui::Event::ModifiersChanged(modifiers));
    h.event(egui::Event::PointerMoved(at));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers });
        h.run();
    }
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    h.run();
}

/// Window boxes take sheet symbols whose whole outline is inside, crossing boxes take sheets
/// they touch, and the Sheets filter governs both, as it does Select All (#2113).
#[test]
fn boxes_and_select_all_include_sheet_symbols_through_the_filter() {
    let (mut h, block, _) = sheet_harness();
    let before = h.state().session.inspect();
    let (from, to) = (point(&h, -22, -8), point(&h, 22, 22));
    start(&mut h, from, to, PointerButton::Primary, Modifiers::NONE);
    release(&mut h, to, PointerButton::Primary, Modifiers::NONE);
    let selection = &h.state().views.active.schematic.selection;
    assert_eq!(selection.sheets, std::collections::BTreeSet::from([block.clone()]));
    assert_eq!((selection.symbols.len(), selection.wires.len()), (2, 2));
    // A window inside the outline holds none of it; a crossing box there touches it. A primary
    // drag on the body would move the sheet, so these boxes use the secondary button.
    let (a, b) = (point(&h, -2, 12), point(&h, 2, 18));
    start(&mut h, a, b, PointerButton::Secondary, Modifiers::NONE);
    release(&mut h, b, PointerButton::Secondary, Modifiers::NONE);
    assert!(h.state().views.active.schematic.selection.is_empty());
    start(&mut h, b, a, PointerButton::Secondary, Modifiers::NONE);
    release(&mut h, a, PointerButton::Secondary, Modifiers::NONE);
    assert_eq!(h.state().views.active.schematic.selection.single_sheet().map(|id| format!("sheet-symbol-{id}")), Some(block.clone()));
    h.state_mut().select_all_schematic();
    assert_eq!(h.state().views.active.schematic.selection.sheets, std::collections::BTreeSet::from([block.clone()]));
    let view = h.state().views.active.id();
    h.state_mut().set_selection_filters(view, &json!({"sheets":false})).unwrap();
    assert!(h.state().views.active.schematic.selection.sheets.is_empty());
    start(&mut h, from, to, PointerButton::Primary, Modifiers::NONE);
    release(&mut h, to, PointerButton::Primary, Modifiers::NONE);
    assert!(h.state().views.active.schematic.selection.sheets.is_empty());
    assert_eq!(h.state().views.active.schematic.selection.symbols.len(), 2);
    h.state_mut().select_all_schematic();
    assert!(h.state().views.active.schematic.selection.sheets.is_empty());
    assert_eq!(h.state().session.inspect(), before);
}

/// Ctrl+click adds a sheet symbol to the selection and removes it again, and a sheet picked
/// alone by a plain click joins a Ctrl+click like any other selected object.
#[test]
fn ctrl_click_toggles_sheet_symbols_in_the_selection() {
    let (mut h, block, _) = sheet_harness();
    let body = point(&h, 0, 15);
    // The crossing box over symbol-2's body from the box tests selects that symbol alone.
    let (a, b) = (point(&h, -14, 5), point(&h, -16, -5));
    start(&mut h, a, b, PointerButton::Primary, Modifiers::NONE);
    release(&mut h, b, PointerButton::Primary, Modifiers::NONE);
    assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some("symbol-2"));
    click_with(&mut h, body, Modifiers::CTRL);
    let selection = &h.state().views.active.schematic.selection;
    assert_eq!((selection.len(), selection.sheets.clone()), (2, std::collections::BTreeSet::from([block.clone()])));
    click_with(&mut h, body, Modifiers::CTRL);
    assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some("symbol-2"));
    // A plain click selects the sheet alone, then Ctrl+click on it again clears it.
    click_with(&mut h, body, Modifiers::NONE);
    assert!(h.state().views.active.schematic.selection.is_empty());
    assert!(matches!(h.state().views.active.schematic.selected_hierarchy, Some((crate::hierarchy::Kind::Sheet, _))));
    click_with(&mut h, body, Modifiers::CTRL);
    assert!(h.state().views.active.schematic.selection.is_empty());
    assert_eq!(h.state().views.active.schematic.selected_hierarchy, None);
    // A Ctrl box after a plain click on the sheet adds to the sheet rather than replacing it.
    click_with(&mut h, body, Modifiers::NONE);
    start(&mut h, a, b, PointerButton::Primary, Modifiers::CTRL);
    release(&mut h, b, PointerButton::Primary, Modifiers::CTRL);
    let selection = &h.state().views.active.schematic.selection;
    assert_eq!((selection.len(), selection.sheets.clone()), (2, std::collections::BTreeSet::from([block])));
}

/// Dragging a box-selected symbol and sheet symbol by the sheet moves both in one undo step,
/// with the wire on the sheet's pin following it. Delete over the selected sheet then removes
/// the whole selection in one step.
#[test]
fn a_mixed_selection_moves_and_deletes_with_its_sheet_symbol() {
    use pcbcraft_engine::schematic::WireEndpoint;
    let (mut h, _, out) = sheet_harness();
    let body = point(&h, 0, 15);
    let (a, b) = (point(&h, -14, 5), point(&h, -16, -5));
    start(&mut h, a, b, PointerButton::Primary, Modifiers::NONE);
    release(&mut h, b, PointerButton::Primary, Modifiers::NONE);
    click_with(&mut h, body, Modifiers::CTRL);
    assert_eq!(h.state().views.active.schematic.selection.len(), 2);
    let before = h.state().session.snapshot().unwrap();
    let old = before.clone();
    let revision = h.state().session.revision();
    let to = point(&h, 5, 18);
    start(&mut h, body, to, PointerButton::Primary, Modifiers::NONE);
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::MoveItems { .. })));
    release(&mut h, to, PointerButton::Primary, Modifiers::NONE);
    assert_eq!(h.state().session.revision(), revision + 1, "{:?}", h.state().message);
    let p = h.state().session.project().unwrap();
    let shifted = |at: Point| Point { x_nm: at.x_nm + 5 * GRID_NM, y_nm: at.y_nm + 3 * GRID_NM };
    assert_eq!(p.sheet_symbols()[0].at, shifted(old.sheet_symbols()[0].at));
    assert_eq!(p.symbols()[0].position, shifted(old.symbols()[0].position));
    assert_eq!(p.symbols()[1].position, old.symbols()[1].position);
    let pin = p.endpoint_position(WireEndpoint::SheetPin(out)).unwrap();
    assert_eq!(pin, shifted(old.endpoint_position(WireEndpoint::SheetPin(out)).unwrap()));
    let wire = p.wires().iter().find(|wire| wire.endpoints().contains(&WireEndpoint::SheetPin(out))).unwrap();
    assert_eq!(p.wire_path(wire).first(), Some(&pin));
    click(&mut h, "Undo");
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().views.active.schematic.selection.len(), 2);
    let revision = h.state().session.revision();
    h.hover_at(body);
    h.run();
    h.key_press(Key::Delete);
    h.run();
    assert_eq!(h.state().session.revision(), revision + 1);
    let p = h.state().session.project().unwrap();
    assert!(p.sheet_symbols().is_empty());
    assert_eq!(p.symbols().len(), 1);
    assert!(p.wires().iter().all(|wire| !wire.endpoints().contains(&WireEndpoint::SheetPin(out))));
    click(&mut h, "Undo");
    crate::tests::assert_same_content(&before, &h.state().session.snapshot().unwrap());
}

/// The two-resistor fixture with a default 16 x 10 grid sheet symbol below them, its top-left
/// corner at (-8, 10) grid. The child's `OUT ENABLE` output label sits at the child's origin
/// beside a resistor at (20, 0) grid, and puts a pin on the parent's right edge at (8, 14) grid.
/// Returns the harness on the parent sheet, the child's address and the label's ID.
fn label_harness() -> (Harness<'static, PcbApp>, pcbcraft_engine::SheetTarget, u64) {
    use pcbcraft_engine::hierarchy::{ADD_LABEL, CREATE_CHILD};
    let mut h = harness();
    let app = h.state_mut();
    let parent = app.session.project().unwrap().sheet_target();
    let revision = app.session.revision();
    app.session
        .apply(CREATE_CHILD, &json!({"sheet":parent.id(),"name":"Child","x_nm":-8*GRID_NM,"y_nm":10*GRID_NM,"expected_revision":revision}))
        .unwrap();
    let child = app.session.project().unwrap().sheets().nth(1).unwrap().target;
    let revision = app.session.revision();
    app.session
        .apply(ADD_LABEL, &json!({"sheet":child.id(),"name":"OUT ENABLE","direction":"output","x_nm":0,"y_nm":0,"expected_revision":revision}))
        .unwrap();
    let revision = app.session.revision();
    app.session
        .apply(PLACE_SYMBOL, &json!({"sheet":child.id(),"definition":"resistor","x_nm":20*GRID_NM,"y_nm":0,"expected_revision":revision}))
        .unwrap();
    let out = app.session.project().unwrap().for_sheet(child).unwrap().hierarchical_labels()[0].id;
    h.run();
    (h, child, out)
}

/// Show the child sheet in the active view.
fn show_child(h: &mut Harness<'_, PcbApp>, child: pcbcraft_engine::SheetTarget) {
    let app = h.state_mut();
    app.views.active.open_document(crate::editor_view::DocumentTarget::Sheet(child), &app.session);
    h.run();
    h.run();
}

/// The screen position of a model point given in tenths of a grid step.
fn tenths(h: &Harness<'_, PcbApp>, x: i64, y: i64) -> Pos2 {
    h.state().views.active.camera.screen(Point { x_nm: x * GRID_NM / 10, y_nm: y * GRID_NM / 10 }, h.get_by_label("Schematic canvas").rect())
}

/// E with the pointer away from the drawing opens the same editor for a hierarchical label or a
/// sheet picked by a plain click and for one that the item selection holds alone (#2123).
#[test]
fn e_edits_a_label_or_sheet_selected_alone() {
    for sheet in [false, true] {
        for boxed in [false, true] {
            let (mut h, child, out) = label_harness();
            if !sheet {
                show_child(&mut h, child);
            }
            let id = if sheet { h.state().session.project().unwrap().sheet_symbols()[0].id } else { out };
            let schematic = &mut h.state_mut().views.active.schematic;
            schematic.selection = pcbcraft_engine::selection::Selection::default();
            schematic.selected_hierarchy = None;
            match (boxed, sheet) {
                (true, true) => schematic.selection.sheets.insert(format!("sheet-symbol-{id}")),
                (true, false) => schematic.selection.hierarchical_labels.insert(format!("label-{id}")),
                (false, _) => {
                    schematic.selected_hierarchy = Some((if sheet { crate::hierarchy::Kind::Sheet } else { crate::hierarchy::Kind::Label }, id));
                    true
                }
            };
            let canvas = h.get_by_label("Schematic canvas").rect();
            h.hover_at(canvas.left_top() + vec2(40., 40.));
            h.run();
            assert!(matches!(h.state().dialog, crate::Dialog::None));
            h.key_press(Key::E);
            h.run();
            let opened = match &h.state().dialog {
                crate::Dialog::Hierarchy(_) => !sheet,
                crate::Dialog::None => false,
                _ => sheet,
            };
            assert!(opened, "sheet {sheet}, boxed {boxed}");
        }
    }
}

/// With a hierarchical label selected alone, E over a symbol still edits that symbol.
#[test]
fn e_over_a_symbol_ignores_a_label_selected_alone() {
    let (mut h, child, out) = label_harness();
    show_child(&mut h, child);
    let project = h.state().session.project().unwrap().for_sheet(child).unwrap();
    let (symbol, at) = (project.symbols()[0].id(), project.symbols()[0].position);
    let schematic = &mut h.state_mut().views.active.schematic;
    schematic.selection = pcbcraft_engine::selection::Selection::one_hierarchical_label(out);
    schematic.selected_hierarchy = None;
    let canvas = h.get_by_label("Schematic canvas").rect();
    let pointer = h.state().views.active.camera.screen(at, canvas);
    h.hover_at(pointer);
    h.run();
    h.key_press(Key::E);
    h.run();
    assert!(!matches!(h.state().dialog, crate::Dialog::Hierarchy(_)));
    assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some(symbol.as_str()));
}

/// A window box that holds a sheet pin's stub and name but not its sheet selects the pin alone,
/// under the Sheets filter. Ctrl+click adds and removes the pin, and a pin picked alone by a
/// plain click joins a Ctrl box (#2123).
#[test]
fn boxes_and_ctrl_click_select_sheet_pins() {
    let (mut h, _, out) = label_harness();
    let pin = format!("label-{out}");
    let before = h.state().session.inspect();
    // The box starts inside the sheet body, where a primary drag would move the sheet.
    let (from, to) = (point(&h, 0, 12), point(&h, 12, 16));
    start(&mut h, from, to, PointerButton::Secondary, Modifiers::NONE);
    release(&mut h, to, PointerButton::Secondary, Modifiers::NONE);
    let selection = &h.state().views.active.schematic.selection;
    assert_eq!((selection.len(), selection.sheet_pins.clone()), (1, std::collections::BTreeSet::from([pin.clone()])));
    // Its name, left of the pin on the right edge.
    let name = tenths(&h, 65, 140);
    let (a, b) = (point(&h, -14, 5), point(&h, -16, -5));
    start(&mut h, a, b, PointerButton::Primary, Modifiers::NONE);
    release(&mut h, b, PointerButton::Primary, Modifiers::NONE);
    assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some("symbol-2"));
    click_with(&mut h, name, Modifiers::CTRL);
    let selection = &h.state().views.active.schematic.selection;
    assert_eq!((selection.len(), selection.sheet_pins.clone()), (2, std::collections::BTreeSet::from([pin.clone()])));
    click_with(&mut h, name, Modifiers::CTRL);
    assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some("symbol-2"));
    click_with(&mut h, name, Modifiers::NONE);
    assert_eq!(h.state().views.active.schematic.selected_hierarchy, Some((crate::hierarchy::Kind::SheetPin, out)));
    start(&mut h, a, b, PointerButton::Primary, Modifiers::CTRL);
    release(&mut h, b, PointerButton::Primary, Modifiers::CTRL);
    let selection = &h.state().views.active.schematic.selection;
    assert_eq!((selection.len(), selection.sheet_pins.clone()), (2, std::collections::BTreeSet::from([pin])));
    // The Sheets filter leaves the pin out of boxes.
    let view = h.state().views.active.id();
    h.state_mut().set_selection_filters(view, &json!({"sheets":false})).unwrap();
    assert!(h.state().views.active.schematic.selection.sheet_pins.is_empty());
    start(&mut h, from, to, PointerButton::Secondary, Modifiers::NONE);
    release(&mut h, to, PointerButton::Secondary, Modifiers::NONE);
    assert!(h.state().views.active.schematic.selection.is_empty());
    assert_eq!(h.state().session.inspect(), before);
}

/// Dragging a group by its sheet pin moves the rest of the group and slides the pin along its
/// sheet edge in one undo step.
#[test]
fn a_group_drag_slides_its_sheet_pin_along_the_edge() {
    use pcbcraft_engine::schematic::WireEndpoint;
    let (mut h, _, out) = label_harness();
    let name = tenths(&h, 65, 140);
    let (a, b) = (point(&h, -14, 5), point(&h, -16, -5));
    start(&mut h, a, b, PointerButton::Primary, Modifiers::NONE);
    release(&mut h, b, PointerButton::Primary, Modifiers::NONE);
    click_with(&mut h, name, Modifiers::CTRL);
    assert_eq!(h.state().views.active.schematic.selection.len(), 2);
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    let to = tenths(&h, 65, 160);
    start(&mut h, name, to, PointerButton::Primary, Modifiers::NONE);
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::MoveItems { .. })));
    release(&mut h, to, PointerButton::Primary, Modifiers::NONE);
    assert_eq!(h.state().session.revision(), revision + 1, "{:?}", h.state().message);
    let p = h.state().session.project().unwrap();
    assert_eq!(p.endpoint_position(WireEndpoint::SheetPin(out)), Some(Point { x_nm: 8 * GRID_NM, y_nm: 16 * GRID_NM }));
    assert_eq!(p.symbols()[0].position, Point { x_nm: before.symbols()[0].position.x_nm, y_nm: before.symbols()[0].position.y_nm + 2 * GRID_NM });
    assert_eq!(p.sheet_symbols()[0].at, before.sheet_symbols()[0].at);
    click(&mut h, "Undo");
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// On the child sheet, window boxes take whole hierarchical labels and crossing boxes the ones
/// they touch, under the Labels filter; Ctrl+click toggles a label, and a label picked alone by
/// a plain click joins a Ctrl box (#2123).
#[test]
fn boxes_and_ctrl_click_select_hierarchical_labels() {
    let (mut h, child, out) = label_harness();
    show_child(&mut h, child);
    let label = format!("label-{out}");
    let before = h.state().session.inspect();
    let (from, to) = (point(&h, -4, -8), point(&h, 28, 8));
    start(&mut h, from, to, PointerButton::Primary, Modifiers::NONE);
    release(&mut h, to, PointerButton::Primary, Modifiers::NONE);
    let selection = &h.state().views.active.schematic.selection;
    assert_eq!((selection.len(), selection.hierarchical_labels.clone()), (2, std::collections::BTreeSet::from([label.clone()])));
    // A crossing box over the label's name touches the label alone.
    let text = point(&h, 3, 0);
    let (a, b) = (text + vec2(8., 8.), text - vec2(8., 8.));
    start(&mut h, a, b, PointerButton::Secondary, Modifiers::NONE);
    release(&mut h, b, PointerButton::Secondary, Modifiers::NONE);
    let selection = &h.state().views.active.schematic.selection;
    assert_eq!((selection.len(), selection.hierarchical_labels.clone()), (1, std::collections::BTreeSet::from([label.clone()])));
    // A crossing box over the resistor selects it alone; Ctrl+click adds and removes the label.
    let (c, d) = (point(&h, 21, 5), point(&h, 19, -5));
    start(&mut h, c, d, PointerButton::Primary, Modifiers::NONE);
    release(&mut h, d, PointerButton::Primary, Modifiers::NONE);
    assert_eq!(h.state().views.active.schematic.selection.symbols.len(), 1);
    click_with(&mut h, text, Modifiers::CTRL);
    let selection = &h.state().views.active.schematic.selection;
    assert_eq!((selection.len(), selection.hierarchical_labels.clone()), (2, std::collections::BTreeSet::from([label.clone()])));
    click_with(&mut h, text, Modifiers::CTRL);
    assert!(h.state().views.active.schematic.selection.hierarchical_labels.is_empty());
    assert_eq!(h.state().views.active.schematic.selection.len(), 1);
    // A label picked alone by a plain click joins a Ctrl box. Zoom in so the name lies beyond the
    // wire anchor's hit radius: a plain click within it starts a wire from the unconnected label.
    h.state_mut().views.active.camera.set_zoom(8. / pcbcraft_chrome::theme::SCHEMATIC_GRID_SPACING);
    h.run();
    let (text, c, d) = (point(&h, 3, 0), point(&h, 21, 5), point(&h, 19, -5));
    let anchor = h
        .state()
        .session
        .project()
        .unwrap()
        .for_sheet(child)
        .unwrap()
        .endpoint_position(pcbcraft_engine::schematic::WireEndpoint::Label(out))
        .unwrap();
    let canvas = h.get_by_label("Schematic canvas").rect();
    let gap = h.state().views.active.camera.screen(anchor, canvas).distance(text);
    assert!(gap > pcbcraft_chrome::theme::SCHEMATIC_PIN_HIT_RADIUS && canvas.contains(text) && canvas.contains(c), "anchor {anchor:?}, gap {gap}");
    click_with(&mut h, text, Modifiers::NONE);
    assert_eq!(
        h.state().views.active.schematic.selected_hierarchy,
        Some((crate::hierarchy::Kind::Label, out)),
        "tool {:?}, selection {:?}, no dialog {}",
        h.state().views.active.schematic.tool,
        h.state().views.active.schematic.selection,
        matches!(h.state().dialog, crate::Dialog::None)
    );
    start(&mut h, c, d, PointerButton::Primary, Modifiers::CTRL);
    release(&mut h, d, PointerButton::Primary, Modifiers::CTRL);
    let selection = &h.state().views.active.schematic.selection;
    assert_eq!((selection.len(), selection.hierarchical_labels.clone()), (2, std::collections::BTreeSet::from([label])));
    let view = h.state().views.active.id();
    h.state_mut().set_selection_filters(view, &json!({"labels":false})).unwrap();
    assert!(h.state().views.active.schematic.selection.hierarchical_labels.is_empty());
    start(&mut h, from, to, PointerButton::Primary, Modifiers::NONE);
    release(&mut h, to, PointerButton::Primary, Modifiers::NONE);
    assert!(h.state().views.active.schematic.selection.hierarchical_labels.is_empty());
    assert_eq!(h.state().session.inspect(), before);
}

/// Dragging a box-selected label and symbol by the label moves both in one undo step. Delete
/// over the selected label then removes the group, the label's pin on the parent sheet symbol
/// with it, in one step.
#[test]
fn a_group_with_a_hierarchical_label_moves_and_deletes() {
    let (mut h, child, out) = label_harness();
    let parent = h.state().session.project().unwrap().sheet_target();
    show_child(&mut h, child);
    let (from, to) = (point(&h, -4, -8), point(&h, 28, 8));
    start(&mut h, from, to, PointerButton::Primary, Modifiers::NONE);
    release(&mut h, to, PointerButton::Primary, Modifiers::NONE);
    assert_eq!(h.state().views.active.schematic.selection.len(), 2);
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    let (text, moved) = (point(&h, 3, 0), point(&h, 8, 3));
    start(&mut h, text, moved, PointerButton::Primary, Modifiers::NONE);
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::MoveItems { .. })));
    release(&mut h, moved, PointerButton::Primary, Modifiers::NONE);
    assert_eq!(h.state().session.revision(), revision + 1, "{:?}", h.state().message);
    let c = h.state().session.project().unwrap().for_sheet(child).unwrap();
    assert_eq!(c.hierarchical_labels()[0].at, Point { x_nm: 5 * GRID_NM, y_nm: 3 * GRID_NM });
    assert_eq!(c.symbols()[0].position, Point { x_nm: 25 * GRID_NM, y_nm: 3 * GRID_NM });
    click(&mut h, "Undo");
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().views.active.schematic.selection.len(), 2);
    let revision = h.state().session.revision();
    h.hover_at(text);
    h.run();
    h.key_press(Key::Delete);
    h.run();
    assert_eq!(h.state().session.revision(), revision + 1, "{:?}", h.state().message);
    let project = h.state().session.project().unwrap();
    let c = project.for_sheet(child).unwrap();
    assert!(c.hierarchical_labels().is_empty() && c.symbols().is_empty());
    let p = project.for_sheet(parent).unwrap();
    assert!(p.endpoint_position(pcbcraft_engine::schematic::WireEndpoint::SheetPin(out)).is_none());
    click(&mut h, "Undo");
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// Two box-selected hierarchical labels turn and mirror as one group: X flips their facing in
/// place, Y swaps them top to bottom and R turns them about their center, each one undo step.
/// The ribbon's Move, Rotate, Mirror X and Mirror Y buttons are enabled for the group and do the
/// same, Move picking up the group's center so a click places it.
#[test]
fn box_selected_hierarchical_labels_rotate_and_mirror_from_keys_and_the_ribbon() {
    use pcbcraft_engine::{
        hierarchy::ADD_LABEL,
        schematic::PinOrientation::{Down, Left, Right},
    };
    let (mut h, child, out) = label_harness();
    let app = h.state_mut();
    let revision = app.session.revision();
    app.session
        .apply(ADD_LABEL, &json!({"sheet":child.id(),"name":"OUT B","direction":"output","x_nm":0,"y_nm":6*GRID_NM,"expected_revision":revision}))
        .unwrap();
    let second = app.session.project().unwrap().for_sheet(child).unwrap().hierarchical_labels().iter().find(|l| l.name == "OUT B").unwrap().id;
    show_child(&mut h, child);
    // A window box around both labels leaves the resistor out.
    let (from, to) = (point(&h, -4, -8), point(&h, 14, 9));
    start(&mut h, from, to, PointerButton::Primary, Modifiers::NONE);
    release(&mut h, to, PointerButton::Primary, Modifiers::NONE);
    let selection = &h.state().views.active.schematic.selection;
    assert_eq!((selection.len(), selection.hierarchical_labels.len()), (2, 2));
    let labels = |h: &Harness<'_, PcbApp>| {
        let c = h.state().session.project().unwrap().for_sheet(child).unwrap();
        [out, second].map(|id| {
            let label = c.hierarchical_labels().iter().find(|label| label.id == id).unwrap();
            (label.at, label.orientation())
        })
    };
    let at = |x: i64, y: i64| Point { x_nm: x * GRID_NM, y_nm: y * GRID_NM };
    assert_eq!(labels(&h), [(at(0, 0), Right), (at(0, 6), Right)]);
    let before = h.state().session.snapshot().unwrap();
    let canvas = h.get_by_label("Schematic canvas").rect();
    h.hover_at(canvas.left_top() + vec2(40., 40.));
    h.run();
    for (key, expected) in [
        (Key::X, [(at(0, 0), Left), (at(0, 6), Left)]),
        (Key::Y, [(at(0, 6), Left), (at(0, 0), Left)]),
        // About the center (0, 3): right of it is up, so a left facing turns down.
        (Key::R, [(at(3, 3), Down), (at(-3, 3), Down)]),
    ] {
        let revision = h.state().session.revision();
        h.key_press(key);
        h.run();
        assert!(h.state().message.is_none(), "{key:?}: {:?}", h.state().message);
        assert_eq!(h.state().session.revision(), revision + 1, "{key:?}");
        assert_eq!(labels(&h), expected, "{key:?}");
        assert_eq!(h.state().views.active.schematic.selection.len(), 2, "{key:?} keeps the selection");
    }

    crate::tests::click_tab(&mut h, "Capture");
    for label in
        ["Move selected object (M)", "Rotate selected object", "Mirror selected symbol left to right (X)", "Mirror selected symbol top to bottom (Y)"]
    {
        assert!(!h.get_by_label(label).accesskit_node().is_disabled(), "{label} is enabled for the labels");
    }
    for (button, expected) in [
        ("Rotate selected object", [(at(0, 0), Right), (at(0, 6), Right)]),
        ("Mirror selected symbol left to right (X)", [(at(0, 0), Left), (at(0, 6), Left)]),
        ("Mirror selected symbol top to bottom (Y)", [(at(0, 6), Left), (at(0, 0), Left)]),
    ] {
        let revision = h.state().session.revision();
        click(&mut h, button);
        assert!(h.state().message.is_none(), "{button}: {:?}", h.state().message);
        assert_eq!(h.state().session.revision(), revision + 1, "{button}");
        assert_eq!(labels(&h), expected, "{button}");
    }
    // Move picks the group up by its center, (0, 3), and a click puts that point down.
    let revision = h.state().session.revision();
    click(&mut h, "Move selected object (M)");
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::MoveItems { pickup: true, .. })));
    let drop = point(&h, 5, 3);
    h.hover_at(drop);
    h.run();
    click_with(&mut h, drop, Modifiers::NONE);
    assert_eq!(h.state().session.revision(), revision + 1, "{:?}", h.state().message);
    assert_eq!(labels(&h), [(at(5, 6), Left), (at(5, 0), Left)]);
    // Seven edits, seven undo steps.
    for _ in 0..7 {
        click(&mut h, "Undo");
    }
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// M on a sheet the item selection holds alone leaves the unselected wire on its pin in place, whether
/// the pointer is over the sheet or over empty canvas, and the ribbon's Move does the same.
#[test]
fn moving_a_lone_selected_sheet_disconnects_from_every_entry() {
    use pcbcraft_engine::schematic::WireEndpoint;
    for entry in ["over the sheet", "over empty canvas", "ribbon"] {
        let (mut h, block, out) = sheet_harness();
        h.state_mut().select(crate::Selection { sheets: std::collections::BTreeSet::from([block]), ..Default::default() });
        h.run();
        assert!(h.state().views.active.schematic.selection.single_sheet().is_some(), "{entry}");
        let before = h.state().session.snapshot().unwrap();
        let revision = h.state().session.revision();
        let at = if entry == "over empty canvas" { point(&h, 0, -8) } else { point(&h, 0, 15) };
        h.hover_at(at);
        h.run();
        if entry == "ribbon" {
            crate::tests::click_tab(&mut h, "Capture");
            click(&mut h, "Move selected object (M)");
        } else {
            h.key_press(Key::M);
            h.run();
        }
        assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::MoveItems { disconnect: true, pickup: true, .. })), "{entry}");
        let drop = point(&h, 3, 17);
        h.hover_at(drop);
        h.run();
        click_with(&mut h, drop, Modifiers::NONE);
        assert_eq!(h.state().session.revision(), revision + 1, "{entry}: {:?}", h.state().message);
        let p = h.state().session.project().unwrap();
        assert_ne!(p.sheet_symbols()[0].at, before.sheet_symbols()[0].at, "{entry}");
        assert!(p.wires().iter().all(|wire| !wire.endpoints().contains(&WireEndpoint::SheetPin(out))), "{entry}: the wire stays behind");
        let attached = before.wires().iter().find(|wire| wire.endpoints().contains(&WireEndpoint::SheetPin(out))).unwrap();
        let kept = p.wires().iter().find(|wire| wire.id() == attached.id()).unwrap();
        assert_eq!(p.wire_path(kept), before.wire_path(attached), "{entry}");
    }
}

/// M over a hierarchical label the item selection holds alone starts the same disconnected move
/// as M over empty canvas and the ribbon's Move.
#[test]
fn moving_a_lone_selected_label_disconnects_from_every_entry() {
    for entry in ["over the label", "over empty canvas", "ribbon"] {
        let (mut h, child, out) = label_harness();
        show_child(&mut h, child);
        h.state_mut()
            .select(crate::Selection { hierarchical_labels: std::collections::BTreeSet::from([format!("label-{out}")]), ..Default::default() });
        h.run();
        let at = if entry == "over empty canvas" { point(&h, 0, -8) } else { point(&h, 3, 0) };
        h.hover_at(at);
        h.run();
        if entry == "ribbon" {
            crate::tests::click_tab(&mut h, "Capture");
            click(&mut h, "Move selected object (M)");
        } else {
            h.key_press(Key::M);
            h.run();
        }
        assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::MoveItems { disconnect: true, pickup: true, .. })), "{entry}");
    }
}

/// The ribbon's Move picks up a selection that holds only sheet symbols.
#[test]
fn the_ribbon_moves_a_selection_of_only_sheets() {
    let (mut h, block, _) = sheet_harness();
    let app = h.state_mut();
    let parent = app.session.project().unwrap().sheet_target();
    let revision = app.session.revision();
    app.session
        .apply(
            pcbcraft_engine::hierarchy::CREATE_CHILD,
            &json!({"sheet":parent.id(),"name":"Other","x_nm":-8*GRID_NM,"y_nm":30*GRID_NM,"expected_revision":revision}),
        )
        .unwrap();
    let sheets: std::collections::BTreeSet<_> =
        app.session.project().unwrap().sheet_symbols().iter().map(|block| format!("sheet-symbol-{}", block.id)).collect();
    assert!(sheets.len() == 2 && sheets.contains(&block));
    app.select(crate::Selection { sheets, ..Default::default() });
    h.run();
    crate::tests::click_tab(&mut h, "Capture");
    click(&mut h, "Move selected object (M)");
    let tool = &h.state().views.active.schematic.tool;
    assert!(matches!(tool, Some(Tool::MoveItems { items, disconnect: true, pickup: true, .. }) if items.sheets.len() == 2));
}

/// M away from a sheet pin selected alone picks the pin up as M over it does, so its wires follow.
#[test]
fn m_away_from_a_lone_selected_sheet_pin_keeps_its_wires() {
    let (mut h, _, out) = sheet_harness();
    h.state_mut().select(crate::Selection::one_sheet_pin(out));
    h.run();
    let away = point(&h, 0, -8);
    h.hover_at(away);
    h.run();
    h.key_press(Key::M);
    h.run();
    assert!(matches!(&h.state().views.active.schematic.tool, Some(Tool::SheetGesture { drag, .. }) if drag.pin == Some(out)));
}

/// A drag from the wire anchor of a hierarchical label starts a selection box whether or not the
/// label is already the whole selection.
#[test]
fn a_drag_from_a_label_anchor_starts_a_box_when_the_label_is_selected_alone() {
    for selected in [false, true] {
        let (mut h, child, out) = label_harness();
        show_child(&mut h, child);
        if selected {
            h.state_mut().select(crate::Selection::one_hierarchical_label(out));
            h.run();
        }
        let before = h.state().session.inspect();
        let (from, to) = (point(&h, 0, 0), point(&h, -4, -4));
        start(&mut h, from, to, PointerButton::Primary, Modifiers::NONE);
        assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::BoxSelect { .. })), "selected: {selected}");
        release(&mut h, to, PointerButton::Primary, Modifiers::NONE);
        assert_eq!(h.state().session.inspect(), before);
    }
}

/// A sheet symbol picked alone by a plain click joins a Ctrl click on a net label's name, which
/// the label's own click handling takes.
#[test]
fn a_picked_sheet_joins_a_ctrl_click_on_a_net_label_name() {
    let (mut h, block, _) = sheet_harness();
    let revision = h.state().session.revision();
    let sheet = h.state().session.project().unwrap().sheet_target();
    let params = json!({"sheet":sheet.id(),"name":"LONG_NAME","style":"local","x_nm":0,"y_nm":-10*GRID_NM,"expected_revision":revision});
    h.state_mut().session.apply(pcbcraft_engine::net_labels::ADD, &params).unwrap();
    h.run();
    let body = point(&h, 0, 15);
    click_with(&mut h, body, Modifiers::NONE);
    assert!(matches!(h.state().views.active.schematic.selected_hierarchy, Some((crate::hierarchy::Kind::Sheet, _))));
    let project = h.state().session.snapshot().unwrap();
    let label = &project.net_labels()[0];
    let canvas = h.get_by_label("Schematic canvas").rect();
    let name = crate::net_labels::bounds(&project, &h.ctx.debug_painter(), &h.state().views.active.camera, canvas, label).center();
    assert!(name.distance(point(&h, 0, -10)) > 6., "the click lands on the name, not on the anchor");
    click_with(&mut h, name, Modifiers::CTRL);
    let selection = &h.state().views.active.schematic.selection;
    assert_eq!((selection.sheets.clone(), selection.net_labels.clone()), ([block].into(), [label.object_id()].into()));
}
