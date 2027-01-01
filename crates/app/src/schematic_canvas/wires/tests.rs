mod attachment;
mod detachment;
mod healing;
mod joining;
mod landing;
mod redraws;
mod segments;
mod snapping;
mod targets;

use crate::{PcbApp, tests::click};
use egui::{Modifiers, PointerButton, Pos2, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use pcbcraft_engine::{
    CONNECT_PINS, DRAW_WIRE, PLACE_RESISTOR,
    schematic::{GRID_NM, Point},
};
use serde_json::{Value, json};
use std::rc::Rc;

/// A model point on the schematic grid.
fn grid(x: i64, y: i64) -> Point {
    Point { x_nm: x * GRID_NM, y_nm: y * GRID_NM }
}

/// A project whose wire is styled with the drawing accent at the maximum drawn width through
/// the shared net appearance command: the pathological case where a net color equals the selection
/// ink and the ink is already the widest stroke.
fn styled_harness() -> Harness<'static, PcbApp> {
    styled_harness_with(pcbcraft_chrome::Tokens::drawing().accent)
}

/// A single-wire project whose net is styled with `color` at the maximum drawn width.
fn styled_harness_with(color: egui::Color32) -> Harness<'static, PcbApp> {
    styled_harness_with_paper(color, |_| {})
}

/// As [`styled_harness_with`], but applies `paper` to personal preferences before the first frame
/// so a test can paint the saved colour over Uniform, Shaded or Custom paper.
fn styled_harness_with_paper(color: egui::Color32, paper: impl Fn(&mut crate::preferences::Preferences)) -> Harness<'static, PcbApp> {
    let mut app = PcbApp::default();
    app.run("project.new", &json!({"name":"Styled"}));
    app.parts.open = false;
    app.browser.open = false;
    for x in [0, 25_400_000] {
        app.run(PLACE_RESISTOR, &json!({"x_nm":x,"y_nm":0,"expected_revision":app.session.revision()}));
    }
    let pins: Vec<Value> = app
        .session
        .project()
        .unwrap()
        .symbols()
        .iter()
        .zip(["2", "1"])
        .map(|(symbol, terminal)| json!({"symbol":symbol.id(),"terminal":terminal}))
        .collect();
    app.run(CONNECT_PINS, &json!({"from":pins[0],"to":pins[1],"expected_revision":app.session.revision()}));

    let expected =
        pcbcraft_engine::nets::Appearance { color: Some([color.r(), color.g(), color.b()]), width_cp: Some(pcbcraft_engine::nets::MAX_WIDTH_CP) };
    let project = app.session.project().unwrap();
    let wire = project.wires()[0].id();
    let sheet = project.sheet_target();
    let target = project.net_class_target_for_endpoint(sheet, project.wires()[0].endpoints()[0]).unwrap().unwrap();
    app.run(
        pcbcraft_engine::nets::SET_APPEARANCE,
        &json!({
            "target": serde_json::to_value(&target).unwrap(),
            "appearance": {"color":expected.color.unwrap(), "width_cp":expected.width_cp.unwrap()},
            "expected_revision": app.session.revision(),
        }),
    );
    assert_eq!(app.session.project().unwrap().wire_appearances().unwrap().get(&wire), Some(&expected));

    paper(&mut app.preferences);
    let mut h = Harness::builder().with_size(vec2(1400.0, 900.0)).build_ui_state(|ui, app| app.frame(ui), app);
    h.run();
    h
}

/// A project with one bent free wire, (-8, 0) → (8, 0) → (8, 6), drawn through the shared command.
fn harness() -> Harness<'static, PcbApp> {
    let mut app = PcbApp::default();
    for view in app.views.all_mut() {
        view.filters_open = false;
    }
    app.session.apply("project.new", &json!({"name":"Cuts"})).unwrap();
    app.session
        .apply(DRAW_WIRE, &json!({"from":grid(-8, 0),"to":grid(8, 6),"bends":[grid(8, 0)],"expected_revision":app.session.revision()}))
        .unwrap();
    let mut h = Harness::builder().with_size(vec2(1400.0, 900.0)).with_max_steps(20).build_ui_state(|ui, app| app.frame(ui), app);
    h.run();
    h
}

/// The screen position of a model point through the actual canvas transform.
fn screen(h: &Harness<'_, PcbApp>, point: Point) -> Pos2 {
    h.state().views.active.camera.screen(point, h.get_by_label("Schematic canvas").rect())
}

/// Whether a polyline with exactly `points`, `width` and `color` was painted this frame.
fn painted_stroke(h: &Harness<'_, PcbApp>, points: &[Pos2], width: f32, color: egui::Color32) -> bool {
    h.output().shapes.iter().any(|shape| match &shape.shape {
        egui::Shape::Path(path) => {
            path.points.as_slice() == points && path.stroke.width == width && path.stroke.color == egui::epaint::ColorMode::Solid(color)
        }
        _ => false,
    })
}

/// Press and release the secondary button `offset` points from a model point, opening the
/// context menu there.
fn right_click(h: &mut Harness<'_, PcbApp>, point: Point, offset: egui::Vec2) {
    let pos = screen(h, point) + offset;
    h.hover_at(pos);
    h.run();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        h.run();
    }
}

/// Every wire's drawn route.
fn routes(h: &Harness<'_, PcbApp>) -> Vec<Vec<Point>> {
    let project = h.state().session.project().unwrap();
    project.wires().iter().map(|wire| project.wire_path(wire)).collect()
}

/// Right-clicking a wire selects it and offers Slice, Break, Delete Segment and Delete Wire.
/// Slice splits it at the grid point under the click, keeping one net, and undoes as one step.
#[test]
fn the_wire_menu_slices_at_the_clicked_grid_point() {
    let mut h = harness();
    let before = routes(&h);
    // A little off the wire and between grid points still targets (3, 0).
    right_click(&mut h, grid(3, 0), vec2(2.0, 2.0));
    assert_eq!(h.state().views.active.schematic.selection.single_wire(), Some("wire-4"));
    h.get_by_label("Break");
    h.get_by_label("Delete Segment");
    h.get_by_label("Delete Wire");
    let nets = h.state().session.project().unwrap().connectivity().nets.len();
    click(&mut h, "Slice");
    assert_eq!(h.state().message, None);
    assert_eq!(routes(&h), vec![vec![grid(-8, 0), grid(3, 0)], vec![grid(3, 0), grid(8, 0), grid(8, 6)]]);
    assert_eq!(h.state().session.project().unwrap().connectivity().nets.len(), nets);
    assert!(h.state().views.active.schematic.selection.is_empty());
    click(&mut h, "Undo");
    assert_eq!(routes(&h), before);
}

/// Delete Segment removes only the leg under the click, and Delete Wire the whole route.
#[test]
fn the_wire_menu_deletes_a_segment_or_the_whole_wire() {
    let mut h = harness();
    right_click(&mut h, grid(8, 2), egui::Vec2::ZERO);
    click(&mut h, "Delete Segment");
    assert_eq!(routes(&h), vec![vec![grid(-8, 0), grid(8, 0)]]);
    right_click(&mut h, grid(-2, 0), egui::Vec2::ZERO);
    click(&mut h, "Delete Wire");
    assert!(routes(&h).is_empty());
    assert_eq!(h.state().session.project().unwrap().junctions().count(), 0);
}

/// Slice is unavailable at either end of a route, where there is nothing to split.
#[test]
fn slice_is_disabled_at_the_ends_of_a_route() {
    let mut h = harness();
    right_click(&mut h, grid(-8, 0), vec2(1.0, 0.0));
    assert!(h.get_by_label("Slice").accesskit_node().is_disabled());
    assert!(!h.get_by_label("Delete Segment").accesskit_node().is_disabled());
}

/// A change made while the menu is open, such as an agent's edit, makes the row fail visibly
/// instead of cutting a wire the person no longer sees as it was.
#[test]
fn a_stale_wire_menu_edits_nothing() {
    let mut h = harness();
    right_click(&mut h, grid(2, 0), egui::Vec2::ZERO);
    let revision = h.state().session.revision();
    h.state_mut().session.apply(DRAW_WIRE, &json!({"from":grid(-8, 10),"to":grid(8, 10),"bends":[],"expected_revision":revision})).unwrap();
    let before: Value = h.state().session.inspect()["project"].clone();
    click(&mut h, "Delete Segment");
    assert!(h.state().message.as_deref().is_some_and(|message| message.contains("project changed")), "{:?}", h.state().message);
    assert_eq!(h.state().session.inspect()["project"], before);
}

/// Break separates the leg under the click from its neighbour: the drawing is unchanged, but
/// the corner becomes two unconnected ends. A one-leg wire has nothing to break from.
#[test]
fn the_wire_menu_breaks_a_leg_from_its_neighbour() {
    let mut h = harness();
    let before = routes(&h);
    right_click(&mut h, grid(8, 3), egui::Vec2::ZERO);
    click(&mut h, "Break");
    assert_eq!(h.state().message, None);
    assert_eq!(routes(&h), vec![before[0][..=1].to_vec(), before[0][1..].to_vec()]);
    let project = h.state().session.project().unwrap();
    assert_ne!(project.wires()[0].endpoints()[1], project.wires()[1].endpoints()[0]);

    right_click(&mut h, grid(8, 3), egui::Vec2::ZERO);
    assert!(h.get_by_label("Break").accesskit_node().is_disabled());
}

/// Open both panes through the ribbon, with no floating browser over the test wire.
fn split_harness(narrow: bool) -> Harness<'static, PcbApp> {
    let mut h = harness();
    h.state_mut().browser.open = false;
    h.state_mut().preferences.grid_opacity_percent = if narrow { 35 } else { 0 };
    if narrow {
        h.set_size(vec2(640.0, 800.0));
    }
    click(&mut h, "View");
    h.get_by_label("Split editor views").scroll_to_me();
    h.run();
    click(&mut h, "Split editor views");
    h
}

/// Resolve the stable pane identity even after it has exchanged focus slots.
fn view<'a>(h: &'a Harness<'_, PcbApp>, id: u64) -> &'a crate::EditorView {
    let views = &h.state().views;
    views.view(crate::ViewId(id)).unwrap()
}

/// The actual canvas bounds for one visible pane.
fn canvas(h: &Harness<'_, PcbApp>, id: u64) -> egui::Rect {
    h.get_by_label(&format!("Schematic canvas {}", id + 1)).rect()
}

/// A first secondary press in an inactive pane must activate it and open its own wire menu.
fn right_click_in(h: &mut Harness<'_, PcbApp>, id: u64, point: Point) {
    let pos = view(h, id).camera.screen(point, canvas(h, id));
    h.hover_at(pos);
    h.run();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        h.run();
    }
}

/// Focus the tab at a stable pane position; both tabs show the same sheet path.
fn focus_tab(h: &mut Harness<'_, PcbApp>, id: u64) {
    h.get_all_by_label("Cuts › Main").nth(id as usize).unwrap().click();
    h.run();
}

/// Match the wire's rendered route and colour, excluding menu previews and other pane ink.
fn assert_painted(h: &Harness<'_, PcbApp>, id: u64, route: &[Point], color: egui::Color32) {
    let points: Vec<_> = route.iter().map(|point| view(h, id).camera.screen(*point, canvas(h, id))).collect();
    assert!(
        h.output().shapes.iter().any(|shape| match &shape.shape {
            egui::Shape::Path(path) => path.points == points && path.stroke.color == egui::epaint::ColorMode::Solid(color),
            _ => false,
        }),
        "wire route missing from pane {id}: {route:?}"
    );
}

/// Match the wire's rendered route, colour and screen-space stroke width in one pane.
fn assert_painted_width(h: &Harness<'_, PcbApp>, id: u64, route: &[Point], color: egui::Color32, width: f32) {
    let points: Vec<_> = route.iter().map(|point| view(h, id).camera.screen(*point, canvas(h, id))).collect();
    assert!(
        h.output().shapes.iter().any(|shape| match &shape.shape {
            egui::Shape::Path(path) =>
                path.points == points && path.stroke.color == egui::epaint::ColorMode::Solid(color) && path.stroke.width == width,
            _ => false,
        }),
        "wire route missing from pane {id} at width {width}: {route:?}"
    );
}

/// Counterpart highlights outline the original ink while local selection uses its own outline.
#[test]
fn highlight_outlines_the_original_wire_ink() {
    let mut h = split_harness(false);
    h.run();
    let route = routes(&h)[0].clone();
    right_click_in(&mut h, 0, grid(8, 3));
    let tokens = pcbcraft_chrome::Tokens::drawing();
    let camera = &view(&h, 1).camera;
    let width = super::active_outline_width(super::wire_width(camera, None));
    assert_painted_width(&h, 1, &route, tokens.schematic_highlight, width);
    let points: Vec<_> = route.iter().map(|point| camera.screen(*point, canvas(&h, 1))).collect();
    assert!(!painted_stroke(&h, &points, width + 2.0 * super::EMPHASIS_HALO, tokens.text));
    assert_painted(&h, 0, &route[1..], tokens.accent);
}

/// Every menu action operates from either pane in both layouts, including the first click in
/// an inactive pane. Highlights are painted without granting edit selection, then both panes
/// repaint the shared result and use one undo history without changing the grid preference.
#[test]
fn split_wire_actions_share_history_and_keep_highlights_view_local() {
    let ink = pcbcraft_chrome::Tokens::drawing();
    for narrow in [false, true] {
        for source in [0, 1] {
            for (action, expected) in [
                ("Slice", vec![vec![grid(-8, 0), grid(8, 0), grid(8, 3)], vec![grid(8, 3), grid(8, 6)]]),
                ("Break", vec![vec![grid(-8, 0), grid(8, 0)], vec![grid(8, 0), grid(8, 6)]]),
                ("Delete Segment", vec![vec![grid(-8, 0), grid(8, 0)]]),
                ("Delete Wire", vec![]),
            ] {
                let mut h = split_harness(narrow);
                let before = h.state().session.inspect()["project"].clone();
                let revision = h.state().session.revision();
                let original = routes(&h)[0].clone();
                right_click_in(&mut h, source, grid(8, 3));
                assert_eq!(h.state().views.active.id(), crate::ViewId(source));
                assert_eq!(view(&h, source).schematic.selection.single_wire(), Some("wire-4"));
                assert!(view(&h, 1 - source).schematic.selection.is_empty());
                assert_painted(&h, source, &original, ink.schematic_wire);
                assert_painted(&h, source, &original[1..], ink.accent);
                assert_painted(&h, 1 - source, &original, ink.schematic_highlight);
                h.hover_at(h.get_by_label(action).rect().center());
                h.run();
                let preview_color = if action.starts_with("Delete") { ink.error } else { ink.accent };
                for id in [0, 1] {
                    let rect = canvas(&h, id);
                    let preview = h.output().shapes.iter().any(|shape| match &shape.shape {
                        egui::Shape::Circle(circle) if action == "Slice" => {
                            circle.center == view(&h, id).camera.screen(grid(8, 3), rect) && circle.stroke.color == preview_color
                        }
                        egui::Shape::Path(path)
                            if action != "Slice"
                                && path.stroke.width == 2.0 * pcbcraft_chrome::theme::SCHEMATIC_SYMBOL_STROKE
                                && path.stroke.color == egui::epaint::ColorMode::Solid(preview_color) =>
                        {
                            path.points.iter().all(|point| rect.contains(*point))
                        }
                        _ => false,
                    });
                    assert_eq!(preview, id == source, "{action} preview in pane {id}");
                }
                click(&mut h, action);
                assert_eq!(h.state().message, None, "{action}, pane {source}, narrow {narrow}");
                // Allocating wire/junction IDs can advance the revision by more than one.
                // The Undo assertion below checks that this was one history step.
                assert!(h.state().session.revision() > revision);
                assert_eq!(routes(&h), expected);
                for id in [0, 1] {
                    assert!(view(&h, id).schematic.selection.is_empty());
                    assert!(h.state().views.highlight_for(crate::ViewId(id), &h.state().session).is_empty());
                    for route in &expected {
                        assert_painted(&h, id, route, ink.schematic_wire);
                    }
                }
                let after = h.state().session.inspect()["project"].clone();
                focus_tab(&mut h, 1 - source);
                click(&mut h, "Undo");
                assert_eq!(h.state().session.inspect()["project"], before);
                for id in [0, 1] {
                    assert_painted(&h, id, &original, ink.schematic_wire);
                }
                click(&mut h, "Redo");
                assert_eq!(h.state().session.inspect()["project"], after);
                assert_eq!(h.state().preferences.grid_opacity_percent, if narrow { 35 } else { 0 });
            }
        }
    }
}

/// An edit arriving while either pane's menu is open is rejected at its original revision.
/// Reopening even the same snapshot discards the old popup; a fresh menu can edit normally.
#[test]
fn split_wire_menus_reject_intervening_edits_and_reopened_projects() {
    for source in [0, 1] {
        for reopen in [false, true] {
            let mut h = split_harness(false);
            right_click_in(&mut h, source, grid(8, 3));
            let snapshot = h.state().session.snapshot().unwrap();
            if reopen {
                h.state_mut().session.open_snapshot(snapshot);
                h.run();
                assert!(h.query_by_label("Delete Segment").is_none());
            } else {
                let revision = h.state().session.revision();
                h.state_mut()
                    .session
                    .apply(DRAW_WIRE, &json!({"from":grid(-8, 10),"to":grid(8, 10),"bends":[],"expected_revision":revision}))
                    .unwrap();
            }
            let before = h.state().session.inspect()["project"].clone();
            if !reopen {
                click(&mut h, "Delete Segment");
                assert!(h.state().message.as_deref().is_some_and(|message| message.contains("project changed")));
            }
            assert_eq!(h.state().session.inspect()["project"], before);
            right_click_in(&mut h, source, grid(8, 3));
            click(&mut h, "Delete Segment");
            assert_eq!(h.state().message, None);
            assert_eq!(routes(&h)[0], vec![grid(-8, 0), grid(8, 0)]);
        }
    }
}

/// A menu result captured before a focus round trip or split collapse cannot acquire a new
/// view's authority just because the wire and project revision still match.
#[test]
fn delayed_wire_actions_cannot_follow_focus_or_layout_changes() {
    for collapse in [false, true] {
        let mut h = split_harness(false);
        right_click_in(&mut h, 1, grid(8, 3));
        let source = h.state().views.active.input(&h.state().session).unwrap();
        let rect = canvas(&h, 1);
        let app = h.state();
        let camera = &app.views.active.camera;
        let leg =
            super::leg_at(app.session.project().unwrap(), camera, rect, camera.screen(grid(8, 3), rect), app.session.revision(), &Rc::default())
                .unwrap();
        h.key_press(egui::Key::Escape);
        h.run();
        if collapse {
            click(&mut h, "Split editor views");
        } else {
            focus_tab(&mut h, 0);
            focus_tab(&mut h, 1);
        }
        let before = h.state().session.inspect();
        h.state_mut().view_click(source, crate::Click::WireEdit(crate::schematic_canvas::WireAction::DeleteSegment, leg));
        assert_eq!(h.state().session.inspect(), before);
    }
}

/// Select the test wire as a click would, so its handles are live.
fn select_wire(h: &mut Harness<'_, PcbApp>) {
    h.state_mut().select(pcbcraft_engine::selection::Selection::one_wire("wire-4".to_owned()));
    h.run();
}

/// Drag with the primary button from one model point to another in small steps.
fn drag(h: &mut Harness<'_, PcbApp>, from: Point, to: Pos2) {
    let start = screen(h, from);
    h.hover_at(start);
    h.run();
    h.drag_at(start);
    h.run();
    for step in 1..=4 {
        h.hover_at(start + (to - start) * step as f32 / 4.0);
        h.run();
    }
}

/// Finish a drag at `to`.
fn drop(h: &mut Harness<'_, PcbApp>, to: Pos2) {
    h.drop_at(to);
    h.run();
}

/// Dragging a leg of the selected wire slides it across its direction only, through the shared
/// command, as one undo step; the wire stays selected and keeps its identity and ends.
#[test]
fn dragging_a_selected_segment_slides_it() {
    let mut h = harness();
    select_wire(&mut h);
    h.get_by_label("Wire selected · Drag a segment, corner or free end to reshape · Del delete");
    let revision = h.state().session.revision();
    let ends = h.state().session.project().unwrap().wires()[0].endpoints();
    let to = screen(&h, grid(11, 4));
    drag(&mut h, grid(8, 3), to);
    h.get_by_label("Reshape wire · Esc to cancel");
    assert_eq!(h.state().session.revision(), revision, "a drag is only a preview");
    drop(&mut h, to);
    assert_eq!(h.state().message, None);
    assert_eq!(routes(&h), vec![vec![grid(-8, 0), grid(11, 0), grid(11, 6), grid(8, 6)]]);
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(h.state().session.project().unwrap().wires()[0].endpoints(), ends);
    assert_eq!(h.state().views.active.schematic.selection.single_wire(), Some("wire-4"));
    click(&mut h, "Undo");
    assert_eq!(routes(&h), vec![vec![grid(-8, 0), grid(8, 0), grid(8, 6)]]);
}

/// A corner drags both of its legs; a free end drags its end leg and leaves the far end put.
#[test]
fn dragging_a_corner_or_a_free_end_reshapes_the_route() {
    let mut h = harness();
    select_wire(&mut h);
    let to = screen(&h, grid(4, 3));
    drag(&mut h, grid(8, 0), to);
    drop(&mut h, to);
    assert_eq!(routes(&h), vec![vec![grid(-8, 0), grid(-8, 3), grid(4, 3), grid(4, 6), grid(8, 6)]]);
    click(&mut h, "Undo");

    let to = screen(&h, grid(10, 9));
    drag(&mut h, grid(8, 6), to);
    drop(&mut h, to);
    assert_eq!(routes(&h), vec![vec![grid(-8, 0), grid(10, 0), grid(10, 9)]]);
    let project = h.state().session.project().unwrap();
    assert_eq!(project.endpoint_position(project.wires()[0].endpoints()[1]), Some(grid(10, 9)));
}

/// Escape, a release over a card, or an edit made during the drag (by an agent, say) leaves the
/// route as it was.
#[test]
fn cancelled_or_stale_reshapes_change_nothing() {
    let mut h = harness();
    select_wire(&mut h);
    let before = h.state().session.inspect();
    let to = screen(&h, grid(11, 3));
    drag(&mut h, grid(8, 3), to);
    h.key_press(egui::Key::Escape);
    h.run();
    drop(&mut h, to);
    assert_eq!(h.state().session.inspect(), before);

    // The ribbon is outside the canvas.
    select_wire(&mut h);
    drag(&mut h, grid(8, 3), to);
    let ribbon = h.get_by_label("Capture").rect().center();
    h.hover_at(ribbon);
    h.run();
    drop(&mut h, ribbon);
    assert_eq!(h.state().session.inspect(), before);

    select_wire(&mut h);
    drag(&mut h, grid(8, 3), to);
    let revision = h.state().session.revision();
    h.state_mut().session.apply(DRAW_WIRE, &json!({"from":grid(-8, 10),"to":grid(8, 10),"bends":[],"expected_revision":revision})).unwrap();
    h.run();
    drop(&mut h, to);
    assert_eq!(routes(&h)[0], vec![grid(-8, 0), grid(8, 0), grid(8, 6)]);
}

/// Whole-wire translation is an explicit choice; an ordinary drag now reshapes one segment.
#[test]
fn dragging_an_explicitly_selected_wire_moves_it_whole() {
    let mut h = harness();
    right_click(&mut h, grid(8, 3), egui::Vec2::ZERO);
    click(&mut h, "Select Wire");
    let to = screen(&h, grid(8, 5));
    drag(&mut h, grid(8, 3), to);
    drop(&mut h, to);
    assert_eq!(routes(&h), vec![vec![grid(-8, 2), grid(8, 2), grid(8, 8)]]);
}

/// Repaints at one snapped drag position reuse the preview instead of rebuilding the drag
/// candidate; a changed position, gesture setting, revision or snapshot builds again, and a
/// refused candidate is remembered as refused.
#[test]
fn drag_preview_is_rebuilt_only_when_its_inputs_change() {
    let h = harness();
    let project = h.state().session.project().unwrap().clone();
    let revision = h.state().session.revision();
    let mut cache = super::PreviewCache::default();
    let builds = std::cell::Cell::new(0);
    let symbol_key = |x: i64, auto_heal| super::PreviewKey::Symbol {
        id: "symbol-1".into(),
        to: grid(x, 0),
        turns: 0,
        mirrored: false,
        disconnect: false,
        auto_heal,
    };
    let key = |x| symbol_key(x, true);
    let build = || {
        builds.set(builds.get() + 1);
        Some(crate::schematic_canvas::landing::Candidate::plain(pcbcraft_engine::Project::clone(&project)))
    };

    let first = cache.get(&project, revision, key(1), build).unwrap();
    let again = cache.get(&project, revision, key(1), build).unwrap();
    assert_eq!(builds.get(), 1, "the same snapped inputs must reuse the candidate");
    assert_eq!(cache.hits(), 1);
    assert!(std::ptr::eq(first.project.wires(), again.project.wires()));

    cache.get(&project, revision, key(2), build);
    assert_eq!(builds.get(), 2, "a new snapped position builds a new candidate");
    cache.get(&project, revision + 1, key(2), build);
    assert_eq!(builds.get(), 3, "a new revision builds a new candidate");
    let mut session = pcbcraft_engine::Session::default();
    session.apply("project.new", &json!({"name":"Other"})).unwrap();
    let other = session.project().unwrap().clone();
    cache.get(&other, revision + 1, key(2), build);
    assert_eq!(builds.get(), 4, "another committed snapshot builds a new candidate");

    // Two distinct empty projects share dangling empty-slice addresses, so document identity must still miss.
    let mut second_empty = pcbcraft_engine::Session::default();
    second_empty.apply("project.new", &json!({"name":"Third"})).unwrap();
    let third = second_empty.project().unwrap().clone();
    cache.get(&third, revision + 1, key(2), build);
    assert_eq!(builds.get(), 5, "another empty project at the same revision must not reuse the cached candidate");

    let refused = || {
        builds.set(builds.get() + 1);
        None
    };
    assert!(cache.get(&project, revision, key(3), refused).is_none());
    assert!(cache.get(&project, revision, key(3), refused).is_none());
    assert_eq!(builds.get(), 6, "a refused position is not rebuilt on every repaint");

    // Toggling auto-heal at the same snapped position must also invalidate a cached refusal.
    assert!(cache.get(&project, revision, symbol_key(3, false), build).is_some());
    assert!(cache.get(&project, revision, symbol_key(3, false), build).is_some());
    assert_eq!(builds.get(), 7, "the new gesture settings replace the refused candidate once");

    // A save that adopts the file's name keeps the revision and every compared collection.
    let renamed = project.renamed("Adopted").unwrap();
    assert!(std::ptr::eq(renamed.wires(), project.wires()));
    cache.get(&renamed, revision, symbol_key(3, false), build);
    assert_eq!(builds.get(), 8, "an adopted project name must rebuild the preview's title block");
    cache.get(&renamed, revision, symbol_key(3, false), build);
    assert_eq!(builds.get(), 8, "stationary repaints of the renamed snapshot still reuse the candidate");
}

/// Live `PcbApp` frames run `EditorView::sync` several times per repaint; drag previews must
/// survive `sync` across all three drag tools (`Tool::Move`, `Tool::MoveItems`, `Tool::Reshape`)
/// while snapped inputs are unchanged, rebuild on a snapped move or `auto_heal_wires` toggle,
/// and clear on cancel or a revision change.
#[test]
fn drag_preview_cache_survives_app_sync_for_all_drag_tools() {
    // 1. Tool::Reshape
    let mut h = harness();
    select_wire(&mut h);
    let p1 = screen(&h, grid(11, 4));
    drag(&mut h, grid(8, 3), p1);
    assert!(matches!(h.state().views.active.schematic.tool, Some(crate::Tool::Reshape { .. })));
    assert!(h.state().views.active.schematic.preview_cache.is_populated());
    let builds_at_p1 = h.state().views.active.schematic.preview_cache.builds();
    let hits_before = h.state().views.active.schematic.preview_cache.hits();
    assert!(builds_at_p1 >= 1);
    {
        let app = h.state_mut();
        app.views.sync(&app.session);
    }
    assert!(h.state().views.active.schematic.preview_cache.is_populated(), "EditorView::sync must not wipe preview_cache during Tool::Reshape");
    h.step();
    assert_eq!(h.state().views.active.schematic.preview_cache.builds(), builds_at_p1, "stationary repaint must reuse Tool::Reshape preview");
    assert!(h.state().views.active.schematic.preview_cache.hits() > hits_before);
    let hits_after_stationary = h.state().views.active.schematic.preview_cache.hits();
    h.hover_at(p1 + vec2(1.0, 0.0));
    h.step();
    assert_eq!(h.state().views.active.schematic.preview_cache.builds(), builds_at_p1, "sub-grid pointer jitter must stay a cache hit");
    assert!(h.state().views.active.schematic.preview_cache.hits() > hits_after_stationary);
    h.hover_at(screen(&h, grid(13, 4)));
    h.step();
    assert_eq!(h.state().views.active.schematic.preview_cache.builds(), builds_at_p1 + 1, "a new snapped target must rebuild the preview");
    h.state_mut().preferences.auto_heal_wires = !h.state().preferences.auto_heal_wires;
    h.step();
    assert_eq!(h.state().views.active.schematic.preview_cache.builds(), builds_at_p1 + 2, "toggling auto_heal_wires must invalidate the cache");
    let revision = h.state().session.revision();
    h.state_mut().session.apply(DRAW_WIRE, &json!({"from":grid(-8, 10),"to":grid(8, 10),"bends":[],"expected_revision":revision})).unwrap();
    h.run();
    assert!(h.state().views.active.schematic.tool.is_none());
    assert!(!h.state().views.active.schematic.preview_cache.is_populated(), "a session revision change must clear preview_cache");

    // 2. Tool::MoveItems
    let mut h = harness();
    right_click(&mut h, grid(8, 3), egui::Vec2::ZERO);
    click(&mut h, "Select Wire");
    let p1 = screen(&h, grid(8, 5));
    drag(&mut h, grid(8, 3), p1);
    assert!(matches!(h.state().views.active.schematic.tool, Some(crate::Tool::MoveItems { .. })));
    assert!(h.state().views.active.schematic.preview_cache.is_populated());
    let builds_at_p1 = h.state().views.active.schematic.preview_cache.builds();
    let hits_before = h.state().views.active.schematic.preview_cache.hits();
    {
        let app = h.state_mut();
        app.views.sync(&app.session);
    }
    assert!(h.state().views.active.schematic.preview_cache.is_populated(), "EditorView::sync must not wipe preview_cache during Tool::MoveItems");
    h.step();
    assert_eq!(h.state().views.active.schematic.preview_cache.builds(), builds_at_p1, "stationary repaint must reuse Tool::MoveItems preview");
    assert!(h.state().views.active.schematic.preview_cache.hits() > hits_before);
    h.hover_at(screen(&h, grid(8, 7)));
    h.step();
    assert_eq!(h.state().views.active.schematic.preview_cache.builds(), builds_at_p1 + 1);
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(h.state().views.active.schematic.tool.is_none());
    assert!(!h.state().views.active.schematic.preview_cache.is_populated(), "cancelling a drag must clear preview_cache");

    // 3. Tool::Move
    let mut h = harness();
    let revision = h.state().session.revision();
    h.state_mut().session.apply(PLACE_RESISTOR, &json!({"x_nm":grid(0, -4).x_nm,"y_nm":grid(0, -4).y_nm,"expected_revision":revision})).unwrap();
    h.run();
    let p1 = screen(&h, grid(4, -4));
    drag(&mut h, grid(0, -4), p1);
    assert!(matches!(h.state().views.active.schematic.tool, Some(crate::Tool::Move { .. })));
    assert!(h.state().views.active.schematic.preview_cache.is_populated());
    let builds_at_p1 = h.state().views.active.schematic.preview_cache.builds();
    let hits_before = h.state().views.active.schematic.preview_cache.hits();
    {
        let app = h.state_mut();
        app.views.sync(&app.session);
    }
    assert!(h.state().views.active.schematic.preview_cache.is_populated(), "EditorView::sync must not wipe preview_cache during Tool::Move");
    h.step();
    assert_eq!(h.state().views.active.schematic.preview_cache.builds(), builds_at_p1, "stationary repaint must reuse Tool::Move preview");
    assert!(h.state().views.active.schematic.preview_cache.hits() > hits_before);
    h.hover_at(screen(&h, grid(6, -4)));
    h.step();
    assert_eq!(h.state().views.active.schematic.preview_cache.builds(), builds_at_p1 + 1);
    h.state_mut().preferences.auto_heal_wires = !h.state().preferences.auto_heal_wires;
    h.step();
    assert_eq!(h.state().views.active.schematic.preview_cache.builds(), builds_at_p1 + 2);
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(h.state().views.active.schematic.tool.is_none());
    assert!(!h.state().views.active.schematic.preview_cache.is_populated(), "cancelling Tool::Move must clear preview_cache");
}

/// The paint cache reuses one derivation for the same committed snapshot and revision, sharing
/// the reference-counted map instead of copying its entries. It never stores a preview snapshot
/// and recomputes once the document revision moves on.
#[test]
fn appearance_cache_reuses_committed_snapshot_and_bypasses_previews() {
    let h = harness();
    let project = h.state().session.project().unwrap().clone();
    let revision = h.state().session.revision();
    let draft = super::Draft::default();

    let first = draft.appearances(&project, revision, false);
    assert!(draft.appearance_cache.borrow().snapshot.is_some());
    let second = draft.appearances(&project, revision, false);
    assert_eq!(second, first);
    assert!(Rc::ptr_eq(&first, &second), "a cache hit must share the map allocation, not clone it");

    let cached_revision = draft.appearance_cache.borrow().revision;
    let cached_wires = draft.appearance_cache.borrow().snapshot.as_ref().map(|snapshot| snapshot.wires().as_ptr());
    // A preview at another revision is derived fresh and must not replace the committed cache.
    let preview = draft.appearances(&project, revision + 1, true);
    assert!(!Rc::ptr_eq(&preview, &first), "a different revision cannot reuse the cached map");
    assert_eq!(draft.appearance_cache.borrow().revision, cached_revision);
    assert_eq!(draft.appearance_cache.borrow().snapshot.as_ref().map(|snapshot| snapshot.wires().as_ptr()), cached_wires);

    let recomputed = draft.appearances(&project, revision + 1, false);
    assert_eq!(recomputed, first);
    assert_eq!(draft.appearance_cache.borrow().revision, revision + 1);
}

/// Headless stand-in for the camera-movement and drag-preview replay: repeated paints at one
/// revision share one map, a reshape preview borrows it when endpoints stay identical, and a
/// changed revision derives a fresh map. No preview snapshot is ever stored in the cache.
#[test]
fn appearance_replay_shares_one_map_for_camera_and_drag_previews() {
    let h = harness();
    let project = h.state().session.project().unwrap().clone();
    let revision = h.state().session.revision();
    let draft = super::Draft::default();
    let committed = draft.appearances(&project, revision, false);
    assert_eq!(Rc::strong_count(&committed), 2, "one local handle and one cache handle");

    // Simulated camera-only repaints: same snapshot and revision, no new derivation.
    for _ in 0..8 {
        assert!(Rc::ptr_eq(&draft.appearances(&project, revision, false), &committed));
    }
    assert_eq!(Rc::strong_count(&committed), 2);

    // A reshape drag rebuilds the wire collection but keeps every endpoint identity, so the
    // net-wide appearance still comes from the committed map.
    let edit = pcbcraft_engine::wire::Reshape::Segment { wire: "wire-4".to_owned(), at: grid(0, 0) };
    let preview = project.reshaped(&edit, grid(0, 1)).unwrap();
    assert_ne!(preview.wires().as_ptr(), project.wires().as_ptr(), "the preview must be fresh geometry");
    for _ in 0..8 {
        assert!(Rc::ptr_eq(&draft.appearances(&preview, revision, true), &committed));
    }
    assert_eq!(Rc::strong_count(&committed), 2);
    assert!(draft.appearance_cache.borrow().snapshot.as_ref().is_some_and(|snapshot| std::ptr::eq(snapshot.wires(), project.wires())));

    // A genuine revision change cannot reuse the stale map.
    let changed = draft.appearances(&project, revision + 1, true);
    assert!(!Rc::ptr_eq(&changed, &committed));
}

/// The fallback for ink matching its background and route previews retains a contrasting
/// underlay in either theme, independently of the thin selection/highlight outlines.
#[test]
fn emphasis_cue_contrasts_with_paper_and_ink_in_both_themes() {
    let ctx = egui::Context::default();
    for dark in [false, true] {
        pcbcraft_chrome::theme::apply(&ctx, dark);
        let tokens = pcbcraft_chrome::Tokens::drawing();
        for (color, width) in [
            (tokens.accent, pcbcraft_engine::nets::MAX_WIDTH_CP as f32 / 100.0),
            (tokens.error, 2.0 * pcbcraft_chrome::theme::SCHEMATIC_SYMBOL_STROKE),
            (tokens.schematic_wire, pcbcraft_chrome::theme::SCHEMATIC_SYMBOL_STROKE),
        ] {
            let [(halo_width, halo_color), (ink_width, ink_color)] = super::emphasis_strokes(color, width);
            assert_eq!((ink_width, ink_color), (width, color));
            assert!(halo_width > ink_width, "the underlay must extend past the ink at every zoom");
            assert_eq!(halo_color, tokens.text);
            assert_ne!(halo_color, ink_color, "the cue must survive a net color equal to the ink");
            assert_ne!(halo_color, tokens.schematic_paper, "the cue must read against the paper");
        }
    }
    pcbcraft_chrome::theme::apply(&ctx, true);
}

/// Selection adds a thin border even at maximum nominal width, without a bright white band.
#[test]
fn selected_wire_paints_a_thin_outline_without_a_bright_border() {
    let mut h = styled_harness();
    let wire = h.state().session.project().unwrap().wires()[0].id();
    let project = h.state().session.project().unwrap();
    let route = project.wire_path(&project.wires()[0]);
    let points: Vec<_> = route.iter().map(|point| screen(&h, *point)).collect();
    h.state_mut().select(pcbcraft_engine::selection::Selection::one_wire(wire));
    h.run();
    let tokens = pcbcraft_chrome::Tokens::drawing();
    let width = f32::from(pcbcraft_engine::nets::MAX_WIDTH_CP) / 100.0 * h.state().views.active.camera.zoom();
    assert!(painted_stroke(&h, &points, super::active_outline_width(width), tokens.accent));
    assert!(!painted_stroke(&h, &points, width + 2.0 * super::EMPHASIS_HALO, tokens.text));
}

/// A 300% net width grows with the drawing in selected and ordinary states, rather than staying
/// a fixed number of screen pixels. Navigation and selection leave saved project data unchanged.
#[test]
fn saved_wire_width_scales_with_zoom_and_selection_has_no_white_outline() {
    let mut h = styled_harness_with(egui::Color32::from_rgb(40, 180, 110));
    let project = h.state().session.project().unwrap();
    let wire = project.wires()[0].id();
    let target = project.net_class_target_for_endpoint(project.sheet_target(), project.wires()[0].endpoints()[0]).unwrap().unwrap();
    let revision = h.state().session.revision();
    let width_cp = 3 * pcbcraft_engine::nets::DEFAULT_WIDTH_CP;
    h.state_mut()
        .run(pcbcraft_engine::nets::SET_APPEARANCE, &json!({"target":target,"appearance":{"width_cp":width_cp},"expected_revision":revision}));
    let before = h.state().session.inspect()["project"].clone();
    for mode in ["plain", "whole wire", "one segment"] {
        let selected = mode != "plain";
        h.state_mut().select(if selected {
            pcbcraft_engine::selection::Selection::one_wire(wire.clone())
        } else {
            pcbcraft_engine::selection::Selection::default()
        });
        if mode == "one segment" {
            let project = h.state().session.project().unwrap();
            let route = project.wire_path(&project.wires()[0]);
            let at = Point { x_nm: (route[0].x_nm + route[1].x_nm) / 2, y_nm: (route[0].y_nm + route[1].y_nm) / 2 };
            let leg = super::LegTarget::at_model(project, &wire, at, h.state().session.revision()).unwrap();
            h.state_mut().views.active.schematic.selected_leg = Some(leg);
        }
        for zoom in [0.5, 1.0, 2.0] {
            h.state_mut().views.active.camera.set_zoom(zoom);
            h.run();
            let project = h.state().session.project().unwrap();
            let points: Vec<_> = project.wire_path(&project.wires()[0]).iter().map(|point| screen(&h, *point)).collect();
            let tokens = pcbcraft_chrome::Tokens::drawing();
            let ink = egui::Color32::from_rgb(40, 180, 110);
            let width = f32::from(width_cp) / 100.0 * zoom;
            assert!(painted_stroke(&h, &points, width, ink), "selected={selected}, zoom={zoom}, width={width}");
            assert_eq!(painted_stroke(&h, &points, super::active_outline_width(width), tokens.accent), selected);
            assert!(!painted_stroke(&h, &points, width + 2.0 * super::EMPHASIS_HALO, tokens.text));
        }
    }
    assert_eq!(h.state().session.inspect()["project"], before);
}

/// A component pin contributes one connection, so the second wire adds exactly one dot.
#[test]
fn junction_dot_at_pin_needs_two_wires() {
    let ink = egui::Color32::from_rgb(40, 180, 110);
    let mut h = styled_harness_with(ink);
    let project = h.state().session.project().unwrap();
    let pin = project.wires()[0].endpoints()[0];
    let at = project.endpoint_position(pin).unwrap();
    let dots = |h: &Harness<'_, PcbApp>| {
        let center = screen(h, at);
        h.output().shapes.iter().filter(|shape| matches!(&shape.shape, egui::Shape::Circle(dot) if dot.center == center && dot.fill == ink)).count()
    };
    assert_eq!(dots(&h), 0);
    let session = &mut h.state_mut().session;
    session
        .apply(
            DRAW_WIRE,
            &json!({"from":pin.inspect(),"to":{"x_nm":at.x_nm,"y_nm":at.y_nm+6*GRID_NM},"bends":[],"expected_revision":session.revision()}),
        )
        .unwrap();
    h.run();
    assert_eq!(dots(&h), 1);
}

/// A connected T stays visible in proportion to its wire, including a wide styled net.
#[test]
fn junction_dot_tracks_zoom_and_wire_appearance() {
    let ink = egui::Color32::from_rgb(40, 180, 110);
    let mut h = styled_harness_with(ink);
    let at = grid(10, 0);
    let session = &mut h.state_mut().session;
    let wire = session.project().unwrap().wires()[0].id();
    let target = session
        .project()
        .unwrap()
        .net_class_target_for_endpoint(session.project().unwrap().sheet_target(), session.project().unwrap().wires()[0].endpoints()[0])
        .unwrap()
        .unwrap();
    session
        .apply(
            DRAW_WIRE,
            &json!({
                "from":grid(10, 6), "to":{"wire":wire,"at":at}, "bends":[], "expected_revision":session.revision()
            }),
        )
        .unwrap();
    assert!(session.project().unwrap().junctions().any(|(_, point)| point == at));

    for (width_cp, color, appearance) in [
        (pcbcraft_engine::nets::MAX_WIDTH_CP, ink, json!({"color":[ink.r(),ink.g(),ink.b()],"width_cp":pcbcraft_engine::nets::MAX_WIDTH_CP})),
        (pcbcraft_engine::nets::DEFAULT_WIDTH_CP, pcbcraft_chrome::Tokens::drawing().schematic_wire, Value::Null),
    ] {
        let session = &mut h.state_mut().session;
        session
            .apply(
                pcbcraft_engine::nets::SET_APPEARANCE,
                &json!({
                    "target":target,"appearance":appearance,"expected_revision":session.revision()
                }),
            )
            .unwrap();
        for zoom in [0.2, 1.0, 1.6, 24.0] {
            let camera = &mut h.state_mut().views.active.camera;
            camera.set_zoom(zoom);
            camera.center_on(at);
            h.run();
            let center = screen(&h, at);
            let width = (f32::from(width_cp) / 100.0 * zoom).max(0.75);
            let dot = h
                .output()
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Circle(dot) if dot.center == center && dot.fill == color => Some(dot),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing junction dot at zoom {zoom}, width {width}"));
            let expected_diameter = 2.5 * width + (1.5 * width).min(2.5);
            assert!((2.0 * dot.radius - expected_diameter).abs() < 0.001, "junction diameter at zoom {zoom}, width {width}",);
        }
    }

    let paper = h.state().preferences.paper();
    let ink = paper.canvas;
    let width_cp = pcbcraft_engine::nets::MAX_WIDTH_CP;
    let session = &mut h.state_mut().session;
    session
        .apply(
            pcbcraft_engine::nets::SET_APPEARANCE,
            &json!({
                "target":target,"appearance":{"color":[ink.r(),ink.g(),ink.b()],"width_cp":width_cp},"expected_revision":session.revision()
            }),
        )
        .unwrap();
    let width = f32::from(width_cp) / 100.0 * h.state().views.active.camera.zoom();
    let radius = super::junction_radius(width);
    let underlay = super::surface_underlay(egui::Stroke::new(width, ink), paper).unwrap();
    let outer_radius = radius + (underlay.width - width) / 2.0;
    let canvas = h.get_by_label("Schematic canvas").rect();
    let center = screen(&h, at);
    // Place the dot just far enough outside that only its underlay overlaps the canvas.
    let edge_center = canvas.left() - (radius + outer_radius) / 2.0;
    h.state_mut().views.active.camera.pan_by(vec2(edge_center - center.x, 0.0));
    h.run();
    let center = screen(&h, at);
    assert!(center.x + radius < canvas.left() && center.x + outer_radius > canvas.left());
    assert!(h.output().shapes.iter().any(|shape| matches!(
        &shape.shape,
        egui::Shape::Circle(dot) if dot.center == center && dot.radius == outer_radius && dot.fill == underlay.color
    )));

    h.state_mut().views.active.camera.pan_by(vec2(-outer_radius, 0.0));
    h.run();
    let center = screen(&h, at);
    assert!(center.x + outer_radius < canvas.left());
    assert!(!h.output().shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Circle(dot) if dot.center == center)));
}

/// Assert both the saved ink and its wider contrasting underlay were painted on the unselected
/// wire, i.e. paint recognised the saved colour as matching its surface.
fn assert_matching_wire_has_cue(h: &Harness<'_, PcbApp>, color: egui::Color32, mode: &str) {
    let project = h.state().session.project().unwrap();
    let route = project.wire_path(&project.wires()[0]);
    let points: Vec<_> = route.iter().map(|point| screen(h, *point)).collect();
    let width = f32::from(pcbcraft_engine::nets::MAX_WIDTH_CP) / 100.0 * h.state().views.active.camera.zoom();
    let [(halo_width, halo_color), (ink_width, ink_color)] = super::emphasis_strokes(color, width);
    assert!(painted_stroke(h, &points, ink_width, ink_color), "{mode}: matching ink on the unselected wire");
    assert!(painted_stroke(h, &points, halo_width, halo_color), "{mode}: contrasting cue under the unselected wire");
}

/// Resolve the surface colour under the styled wire's midpoint for a paper preference, using the
/// same [`super::super::surface_at`] that painting uses. A probe frame applies the preference so
/// Uniform, Shaded and Custom fills are all reflected.
fn wire_surface_color(paper: impl Fn(&mut crate::preferences::Preferences)) -> egui::Color32 {
    let probe = styled_harness_with_paper(egui::Color32::WHITE, paper);
    let app = probe.state();
    let project = app.session.project().unwrap();
    let route = project.wire_path(&project.wires()[0]);
    let (a, b) = (route[0], *route.last().unwrap());
    let midpoint = pcbcraft_engine::schematic::Point { x_nm: a.x_nm + (b.x_nm - a.x_nm) / 2, y_nm: a.y_nm + (b.y_nm - a.y_nm) / 2 };
    super::super::surface_at(project, midpoint, app.preferences.paper())
}

/// Put an A4 page on the sheet so the styled wire starts and has its midpoint outside the page's
/// left edge and ends on the paper. Returns the wire's start, midpoint and end.
fn place_page_across_wire(h: &mut Harness<'_, PcbApp>) -> [Point; 3] {
    let project = h.state().session.project().unwrap();
    let route = project.wire_path(&project.wires()[0]);
    let &[from, to] = route.as_slice() else { panic!("expected a straight route, got {route:?}") };
    let symbols = project.symbols();
    assert!(symbols[0].position.x_nm < from.x_nm && from.x_nm < to.x_nm && to.x_nm < symbols[1].position.x_nm);
    let midpoint = Point { x_nm: from.x_nm + (to.x_nm - from.x_nm) / 2, y_nm: from.y_nm };
    let paper_at = Point { x_nm: midpoint.x_nm + (to.x_nm - midpoint.x_nm) / 2, y_nm: midpoint.y_nm - 5_000_000 };
    let sheet = project.sheet_target().id();
    let expected_revision = h.state().session.revision();
    h.state_mut()
        .session
        .apply("sheet.set_page", &json!({"sheet":sheet,"paper":"a4","orientation":"landscape","at":paper_at,"expected_revision":expected_revision}))
        .unwrap();
    h.run();
    [from, midpoint, to]
}

/// A wire crossing onto custom paper with the same colour as its ink and the light-theme text
/// needs a visible underlay. Its midpoint is on the canvas and would miss the matching fill.
#[test]
fn wire_crossing_canvas_and_matching_custom_paper_keeps_a_cue() {
    use crate::preferences::{PaperBackground, ThemeChoice};

    let rgb = [0x26, 0x2A, 0x32];
    let color = egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
    let mut h = styled_harness_with_paper(color, |preferences| {
        preferences.theme = ThemeChoice::Light;
        preferences.schematic_paper_background = PaperBackground::Custom;
        preferences.schematic_paper_color_light = Some(rgb);
    });
    let [from, midpoint, to] = place_page_across_wire(&mut h);
    let app = h.state();
    let project = app.session.project().unwrap();
    let paper = app.preferences.paper();
    assert_eq!(pcbcraft_chrome::Tokens::drawing().text, color);
    assert_ne!(paper.canvas, color);
    assert_eq!(super::super::surface_at(project, from, paper), paper.surround);
    assert_eq!(super::super::surface_at(project, midpoint, paper), paper.surround);
    assert_eq!(super::super::surface_at(project, to, paper), color);
    let points = [from, to].map(|point| screen(&h, point));
    let width = f32::from(pcbcraft_engine::nets::MAX_WIDTH_CP) / 100.0 * h.state().views.active.camera.zoom();
    assert!(painted_stroke(&h, &points, width, color));
    assert!(painted_stroke(&h, &points, width + 2.0 * super::EMPHASIS_HALO, egui::Color32::WHITE));
}

/// On the default dark, uniform background the whole sheet is painted with `tokens.canvas`
/// instead of the shaded-paper token. A wire saved with that exact colour must still get the
/// contrasting underlay, without selection or highlight, or it vanishes into the canvas.
#[test]
fn default_uniform_background_canvas_colored_wire_keeps_a_cue() {
    let ctx = egui::Context::default();
    pcbcraft_chrome::theme::apply(&ctx, true);
    let canvas = pcbcraft_chrome::Tokens::drawing().canvas;
    assert_eq!(canvas, pcbcraft_chrome::Tokens::dark().canvas);
    assert_ne!(canvas, pcbcraft_chrome::Tokens::drawing().schematic_paper, "the canvas differs from the shaded-paper token");

    let h = styled_harness_with(canvas);
    assert_eq!(h.state().preferences.schematic_paper_background, crate::preferences::PaperBackground::Uniform);
    assert_eq!(h.state().preferences.paper().fill(), canvas, "uniform paper fills with the resolved canvas");
    assert_matching_wire_has_cue(&h, canvas, "default uniform canvas");
}

/// Under a shared theme the surround outside the page differs from the canvas even on a uniform
/// page. A wire whose saved colour equals only the surround must still count as matching a
/// surface, or the unselected part of it beyond the page edge has no underlay and disappears.
/// Shaded and custom paper keep the same rule; a colour matching no surface needs no cue.
#[test]
fn wire_matching_only_the_surround_counts_as_on_a_surface() {
    let canvas = egui::Color32::from_rgb(0xF4, 0xF1, 0xEA);
    let surround = egui::Color32::from_rgb(0xC8, 0xC4, 0xBC);
    let shaded = egui::Color32::from_rgb(0xE6, 0xE2, 0xD8);
    let other = egui::Color32::from_rgb(0x20, 0x80, 0x40);
    for fill in [None, Some(shaded)] {
        let paper = pcbcraft_chrome::paper::Appearance { canvas, surround, paper: fill };
        assert!(super::matches_any_surface(surround, paper), "surround-coloured wire with paper {fill:?}");
        assert!(super::matches_any_surface(canvas, paper), "canvas-coloured wire with paper {fill:?}");
        assert_eq!(super::matches_any_surface(shaded, paper), fill.is_some(), "paper-coloured wire with paper {fill:?}");
        assert!(!super::matches_any_surface(other, paper), "unrelated wire with paper {fill:?}");
    }
}

/// SolidCraft 95 draws its uniform white page over a teal surround. A wire saved in that teal and
/// crossing the page edge is unselected, so only the underlay shows the part outside the page: the
/// painted route has it, in a colour apart from both surfaces.
#[test]
fn surround_colored_wire_crossing_the_page_edge_keeps_a_cue_under_a_shared_theme() {
    let mut preferences = crate::preferences::Preferences::default();
    pcbcraft_chrome::theme::install_themes();
    preferences.select_theme("solidcraft-95").unwrap();
    let ctx = egui::Context::default();
    pcbcraft_chrome::theme::apply_theme(&ctx, false, preferences.active_theme_file());
    let surround = pcbcraft_chrome::Tokens::drawing().backdrop;

    let mut h = styled_harness_with_paper(surround, |preferences| preferences.select_theme("solidcraft-95").unwrap());
    let [from, midpoint, to] = place_page_across_wire(&mut h);
    let app = h.state();
    let project = app.session.project().unwrap();
    let paper = app.preferences.paper();
    assert_eq!(paper.paper, None, "the page is uniform");
    assert_eq!(paper.surround, surround);
    assert_ne!(paper.canvas, surround, "the theme's page and surround are distinct");
    assert_eq!(super::super::surface_at(project, from, paper), surround);
    assert_eq!(super::super::surface_at(project, midpoint, paper), surround);
    assert_eq!(super::super::surface_at(project, to, paper), paper.canvas);
    assert_matching_wire_has_cue(&h, surround, "wire leaving a shared theme's page");
    let halo = super::emphasis_strokes(surround, 1.0)[0].1;
    assert!(halo != surround && halo != paper.canvas, "the underlay {halo:?} shows on both sides of the page edge");
    pcbcraft_chrome::theme::apply(&ctx, true);
}

/// A wire whose saved colour matches the resolved surface also gets the cue under Shaded and Custom
/// paper, where the sheet is filled with the shaded or custom colour rather than the canvas.
#[test]
fn shaded_and_custom_paper_matching_wires_keep_a_cue() {
    let ctx = egui::Context::default();
    pcbcraft_chrome::theme::apply(&ctx, true);

    let shaded = |p: &mut crate::preferences::Preferences| p.schematic_paper_background = crate::preferences::PaperBackground::Shaded;
    let shaded_surface = wire_surface_color(shaded);
    assert_eq!(shaded_surface, pcbcraft_chrome::Tokens::drawing().schematic_paper, "the shaded wire sits on paper");
    let h = styled_harness_with_paper(shaded_surface, shaded);
    assert_matching_wire_has_cue(&h, shaded_surface, "shaded paper");

    let custom_rgb = [0x12, 0x34, 0x56];
    let custom = |p: &mut crate::preferences::Preferences| {
        p.schematic_paper_background = crate::preferences::PaperBackground::Custom;
        p.schematic_paper_color_dark = Some(custom_rgb);
    };
    let custom_surface = wire_surface_color(custom);
    assert_eq!(custom_surface, egui::Color32::from_rgb(custom_rgb[0], custom_rgb[1], custom_rgb[2]), "the custom wire sits on paper");
    let h = styled_harness_with_paper(custom_surface, custom);
    assert_matching_wire_has_cue(&h, custom_surface, "custom paper");
}

/// A zoomed, wide wire can be selected and grabbed anywhere inside its visible ink. Empty space
/// beyond both the stroke and minimum tolerance stays unselectable, as does an ordinary thin wire.
#[test]
fn zoomed_wire_picking_covers_saved_width_for_selection_and_drag() {
    let mut h = styled_harness();
    h.state_mut().views.active.camera.set_zoom(4.0);
    h.run();
    let app = h.state();
    let project = app.session.project().unwrap();
    let camera = &app.views.active.camera;
    let rect = h.get_by_label("Schematic canvas").rect();
    let wire = &project.wires()[0];
    let path = project.wire_path(wire);
    let a = camera.screen(path[0], rect);
    let b = camera.screen(path[1], rect);
    let midpoint = a + (b - a) * 0.5;
    let normal = egui::vec2(-(b.y - a.y), b.x - a.x).normalized();
    let appearances = Rc::new(project.wire_appearances().unwrap());
    let pointer = midpoint + normal * 12.0;
    assert_eq!(super::at(project, camera, rect, pointer, &appearances), Some(wire.id()));
    assert_eq!(super::leg_at(project, camera, rect, pointer, app.session.revision(), &appearances).unwrap().wire, wire.id());
    assert!(super::reshape_at(project, camera, rect, &wire.id(), pointer, camera.snap(pointer, rect), &appearances).is_some());
    assert!(super::at(project, camera, rect, midpoint + normal * 18.0, &appearances).is_none());
    assert!(super::at(project, camera, rect, pointer, &Rc::default()).is_none());
}

/// Default wires meet standard native pin leads at the same drawn width, while the selected
/// outline retains its proportion at close-up zoom rather than shrinking to a fixed pixel cap.
#[test]
fn default_wire_matches_pin_stroke_and_outline_scales_at_close_zoom() {
    let mut camera = super::Camera::default();
    let pin = pcbcraft_engine::schematic::PinAppearance::default().graphics(grid(0, 0), "1", None).remove(0);
    for zoom in [1.0, 4.0, 64.0] {
        camera.set_zoom(zoom);
        let pin_width = pin.stroke_nm as f32 * camera.unit_step() / pcbcraft_engine::schematic::GRID_NM as f32;
        let wire_width = super::wire_width(&camera, None);
        assert!((wire_width - pin_width).abs() < 0.001, "zoom={zoom}: wire={wire_width}, pin={pin_width}");
        if zoom >= 4.0 {
            assert!(super::active_outline_width(wire_width) >= wire_width * 1.5, "outline must remain proportional at zoom={zoom}");
        }
    }
}

/// A visible wire inside a symbol's broad body-selection box remains selectable; disabling
/// wire selection intentionally falls back to the symbol. Selection never edits the document.
#[test]
fn wire_click_takes_precedence_over_a_symbol_body_box() {
    let mut h = harness();
    h.state_mut().parts.open = false;
    h.state_mut().browser.open = false;
    h.state_mut().properties_open = false;
    h.state_mut().views.active.camera.set_zoom(4.0);
    let revision = h.state().session.revision();
    h.state_mut().session.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":GRID_NM,"expected_revision":revision})).unwrap();
    h.run();
    let point = screen(&h, grid(0, 0));
    let app = h.state();
    let project = app.session.project().unwrap();
    assert!(super::super::symbol_at(project, &app.views.active.camera, h.get_by_label("Schematic canvas").rect(), point).is_some());
    assert!(
        crate::no_connect::pin_at(
            project,
            &app.views.active.camera,
            h.get_by_label("Schematic canvas").rect(),
            point,
            &app.views.active.schematic.selection
        )
        .is_none(),
        "the fixture clicks wire ink away from pin inspection"
    );
    let wire = project.wires()[0].id();
    assert_eq!(
        super::at(project, &app.views.active.camera, h.get_by_label("Schematic canvas").rect(), point, &Rc::new(project.wire_appearances().unwrap())),
        Some(wire.clone()),
        "the fixture has visible wire ink inside the broad body box"
    );
    let before = app.session.inspect()["project"].clone();
    h.hover_at(point);
    h.run();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: point, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.run();
    }
    assert_eq!(
        h.state().views.active.schematic.selection.single_wire(),
        Some(wire.as_str()),
        "selection={:?}, tool={:?}",
        h.state().views.active.schematic.selection,
        h.state().views.active.schematic.tool
    );
    assert!(h.state().views.active.schematic.selection.symbols.is_empty());
    assert_eq!(h.state().views.active.schematic.selected_leg.as_ref().unwrap().wire, wire);
    right_click(&mut h, grid(0, 0), vec2(0.0, 0.0));
    h.get_by_label("Delete Wire");
    h.key_press(egui::Key::Escape);
    h.run();
    h.state_mut().views.active.filters.wires = false;
    h.run_steps(30);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: point, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.run();
    }
    assert!(h.state().views.active.schematic.selection.single_symbol().is_some());
    assert_eq!(h.state().session.inspect()["project"], before);
}

#[test]
fn hatched_routes_keep_contrast_on_uniform_canvas_and_custom_paper() {
    use pcbcraft_chrome::paper::Appearance;
    let ctx = egui::Context::default();
    pcbcraft_chrome::install(&ctx);
    let dark = pcbcraft_chrome::Tokens::dark().canvas;
    let custom = egui::Color32::from_rgb(38, 42, 50);
    for (color, paper) in [(dark, None), (custom, Some(custom))] {
        let surface = Appearance { canvas: dark, surround: egui::Color32::WHITE, paper };
        for width in [1.5, 4.5] {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                super::hatched_route(ui.painter(), &[egui::pos2(40., 40.), egui::pos2(220., 40.)], egui::Stroke::new(width, color), surface);
            });
            output.textures_delta.clear();
            let contrast = output.shapes.iter().any(|s| match &s.shape {
                egui::Shape::Path(path) => path.stroke.width > width && matches!(path.stroke.color, egui::epaint::ColorMode::Solid(c) if c != color),
                _ => false,
            });
            let hatches = output
                .shapes
                .iter()
                .filter(|s| match &s.shape {
                    egui::Shape::LineSegment { stroke, .. } => {
                        stroke.color == color && (stroke.width - pcbcraft_chrome::preview_style::HATCH_STROKE_WIDTH).abs() < 0.01
                    }
                    _ => false,
                })
                .count();
            assert!(contrast && hatches > 1, "{color:?} width {width}: contrast={contrast}, hatches={hatches}");
        }
    }
}
