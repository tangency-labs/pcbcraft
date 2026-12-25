//! The full-window crosshair is a display preference of the PCB canvas: two thin lines through
//! the snapped pointer position, from edge to edge of the view.
use super::board_tracks::{at, layer_named, routable};
use super::*;
use pcbcraft_engine::schematic::Point;

/// Rows and columns of the lines in `ink` that cross the whole PCB canvas, as (y of each
/// horizontal line, x of each vertical line).
fn spanning_lines(h: &Harness<'_, PcbApp>, ink: egui::Color32) -> (Vec<f32>, Vec<f32>) {
    let canvas = h.get_by_label("PCB canvas").rect();
    let (mut rows, mut columns) = (Vec::new(), Vec::new());
    for shape in &h.output().shapes {
        let egui::Shape::LineSegment { points: [a, b], stroke } = &shape.shape else { continue };
        if stroke.color != ink || stroke.width <= 0.0 {
            continue;
        }
        if (a.y - b.y).abs() < 0.001 && a.x.min(b.x) <= canvas.left() + 0.001 && a.x.max(b.x) >= canvas.right() - 0.001 {
            rows.push(a.y);
        }
        if (a.x - b.x).abs() < 0.001 && a.y.min(b.y) <= canvas.top() + 0.001 && a.y.max(b.y) >= canvas.bottom() - 0.001 {
            columns.push(a.x);
        }
    }
    (rows, columns)
}

/// Whether exactly one horizontal and one vertical canvas-wide line cross at `point`.
fn crosses_at(h: &Harness<'_, PcbApp>, point: egui::Pos2) -> bool {
    let (rows, columns) = spanning_lines(h, pcbcraft_chrome::canvas_scheme::active().cursor);
    matches!((rows.as_slice(), columns.as_slice()), ([y], [x]) if (y - point.y).abs() < 0.001 && (x - point.x).abs() < 0.001)
}

/// Whether no canvas-wide line in the cursor colour is painted.
fn no_crosshair(h: &Harness<'_, PcbApp>) -> bool {
    spanning_lines(h, pcbcraft_chrome::canvas_scheme::active().cursor) == (Vec::new(), Vec::new())
}

/// Change application preferences through the command live MCP uses.
fn set_preferences(h: &mut Harness<'_, PcbApp>, params: serde_json::Value) {
    let ctx = h.ctx.clone();
    h.state_mut().run_window_command(&ctx, "app.set_preferences", &params).unwrap();
    h.run();
}

/// The saved preference text names the crosshair choice, so it survives a restart.
fn saved_crosshair(h: &Harness<'_, PcbApp>) -> serde_json::Value {
    let saved: serde_json::Value = serde_json::from_str(&h.state().preferences.to_text()).unwrap();
    saved["board_crosshair"].clone()
}

/// The small cross stays the default. The full-window choice draws both lines through the
/// snapped point in either theme and after zoom and pan, follows the route target while routing,
/// leaves nothing behind when the pointer leaves the canvas, and never changes the project.
#[test]
fn full_window_crosshair_spans_the_canvas_at_the_snapped_point() {
    let mut h = routable();
    let id = h.state().views.active.id();
    h.state_mut().set_view_grid(id, 50 * pcbcraft_chrome::grid::NM_PER_MIL);
    h.run();
    let revision = h.state().session.revision();
    let grid = Point { x_nm: 5_080_000, y_nm: 2_540_000 };
    let beside = egui::vec2(6.0, 4.0);
    h.hover_at(at(&h, grid) + beside);
    h.run();
    assert!(no_crosshair(&h), "the small cross is the default");

    set_preferences(&mut h, json!({"board_crosshair":"full_window"}));
    assert_eq!(saved_crosshair(&h), "FullWindow");
    assert_eq!(crate::preferences::Preferences::parse(&h.state().preferences.to_text()), h.state().preferences);
    let mut inks = Vec::new();
    for theme in ["dark", "light"] {
        set_preferences(&mut h, json!({"theme":theme}));
        h.hover_at(at(&h, grid) + beside);
        h.run();
        assert!(crosses_at(&h, at(&h, grid)), "{theme}: both lines pass through the snapped point");
        inks.push(pcbcraft_chrome::canvas_scheme::active().cursor);
    }
    assert_ne!(inks[0], inks[1], "the lines take each theme's cursor colour");

    // Zoom and pan move the snapped point on screen; the lines still run edge to edge through it.
    let before = at(&h, grid);
    h.state_mut().views.active.camera.zoom_step(2);
    h.run();
    h.state_mut().views.active.camera.request_center(Point { x_nm: 3_810_000, y_nm: 1_270_000 });
    h.run();
    h.run();
    assert!(at(&h, grid).distance(before) > 8.0);
    h.hover_at(at(&h, grid) + beside);
    h.run();
    assert!(crosses_at(&h, at(&h, grid)));

    // With grid snapping off the lines sit on the pointer itself.
    h.state_mut().views.active.camera.set_snap_enabled(false);
    let free = at(&h, grid) + beside;
    h.hover_at(free);
    h.run();
    let unsnapped = h.state().views.active.camera.unsnapped(free, h.get_by_label("PCB canvas").rect());
    assert!(crosses_at(&h, at(&h, unsnapped)));
    h.state_mut().views.active.camera.set_snap_enabled(true);

    // While routing the lines follow the point a click would use: the grid point within reach,
    // else the free point under the pointer.
    h.key_press(Key::X);
    h.run();
    h.hover_at(at(&h, grid) + beside);
    h.run();
    assert!(crosses_at(&h, at(&h, grid)));
    let step = h.state().views.active.camera.snap_step();
    let off_grid = at(&h, grid) + egui::vec2(step * 0.4, step * 0.4);
    h.hover_at(off_grid);
    h.run();
    let target = h.state().views.active.camera.unsnapped(off_grid, h.get_by_label("PCB canvas").rect());
    assert!(crosses_at(&h, at(&h, target)));
    h.key_press(Key::Escape);
    h.run();

    // No residue once the pointer is over the ribbon instead of the canvas.
    h.get_by_label("Route tracks on the active copper layer").hover();
    h.run();
    assert!(no_crosshair(&h));

    set_preferences(&mut h, json!({"board_crosshair":"small"}));
    assert_eq!(saved_crosshair(&h), "Small");
    h.hover_at(at(&h, grid) + beside);
    h.run();
    assert!(no_crosshair(&h));
    assert_eq!(h.state().session.revision(), revision);
}

/// Before the first click of a route the lines pass through the point that click would start
/// from. With Bottom active that is the contact of a pad with copper on Top only, not the pointer
/// beside it. With Top hidden the click starts freely, and the lines stay on the pointer.
#[test]
fn full_window_crosshair_follows_a_route_start_on_another_layer() {
    let mut h = routable();
    set_preferences(&mut h, json!({"board_crosshair":"full_window"}));
    let (top, bottom) = (layer_named(&h, "Top"), layer_named(&h, "Bottom"));
    h.state_mut().views.active.board.active_layer = Some(bottom);
    h.state_mut().views.active.camera.set_snap_enabled(false);
    let contact =
        h.state().session.project().unwrap().boards().next().unwrap().footprints().flat_map(|footprint| footprint.pads).next().unwrap().center;
    h.key_press(Key::X);
    h.run();
    let beside = at(&h, contact) + egui::vec2(5.0, 3.0);
    h.hover_at(beside);
    h.run();
    assert!(crosses_at(&h, at(&h, contact)), "the lines pass through the Top pad contact a click starts from");

    h.state_mut().views.active.board.hidden_layers.insert(top);
    h.hover_at(beside);
    h.run();
    let free = h.state().views.active.camera.unsnapped(beside, h.get_by_label("PCB canvas").rect());
    assert!(crosses_at(&h, at(&h, free)), "a hidden layer offers no start, so the lines stay on the pointer");
}

/// Open Preferences and the PCB crosshair dropdown, check its live targets, and pick `option`.
fn choose_crosshair(h: &mut Harness<'_, PcbApp>, option: &str) {
    let live = |h: &Harness<'_, PcbApp>, name: &str| pcbcraft_chrome::automation::targets(&h.ctx).iter().any(|target| target.name == name);
    click(h, "Preferences");
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "PCB crosshair").scroll_to_me();
    h.run();
    assert!(live(h, "preferences:board_crosshair"));
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "PCB crosshair").click();
    h.run();
    assert!(live(h, "preferences:board_crosshair:small") && live(h, "preferences:board_crosshair:full_window"));
    click(h, option);
}

/// Preferences offers the choice beside the PCB grid, with a live target for the control and each
/// option: OK keeps it, Cancel restores the previous one and the page defaults return to the
/// small cross.
#[test]
fn preferences_choose_the_pcb_crosshair() {
    let mut h = routable();
    h.state_mut().automation.observing = true;
    choose_crosshair(&mut h, "Full window");
    click(&mut h, "OK");
    assert_eq!(saved_crosshair(&h), "FullWindow");
    choose_crosshair(&mut h, "Small cross");
    click(&mut h, "Cancel");
    assert_eq!(saved_crosshair(&h), "FullWindow");
    click(&mut h, "Preferences");
    click(&mut h, "Restore page defaults");
    click(&mut h, "OK");
    assert_eq!(saved_crosshair(&h), "Small");
}
