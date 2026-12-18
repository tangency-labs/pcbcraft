//! PCB Layout board-outline corner chamfer UI tests: ribbon, Properties, context menu,
//! live preview, board display units, remembered distance, atomic refusal, and single-step undo.

use super::*;
use pcbcraft_chrome::units::Unit;
use pcbcraft_engine::{ADD_DRAWING, persistence::encode_documents, schematic::Point};

/// Open a board in PCB Layout with a closed rectangular outline centered around the origin.
fn board_with_outline<'a>(points: &[(i64, i64)], closed: bool) -> (Harness<'a, PcbApp>, uuid::Uuid) {
    let mut h = harness();
    h.set_size(egui::vec2(1400.0, 900.0));
    h.state_mut().run("project.new", &json!({"create_board": true}));
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    click(&mut h, "Activate layer Board Outline");
    h.state_mut().views.active.camera.set_zoom(1.0);
    h.state_mut().views.active.camera.center_on(Point { x_nm: 0, y_nm: 0 });
    h.run();

    let layer = h.state().views.active.board.active_layer.clone().unwrap();
    let rev = h.state().session.revision();
    let pts: Vec<Value> = points.iter().map(|&(x, y)| json!({"x_nm": x, "y_nm": y})).collect();
    h.state_mut().run(ADD_DRAWING, &json!({"layer": layer, "points": pts, "closed": closed, "expected_revision": rev}));
    h.run();
    let id = h.state().session.project().unwrap().boards().next().unwrap().drawings()[0].id;
    (h, id)
}

fn outline_points(h: &Harness<'_, PcbApp>, id: uuid::Uuid) -> Vec<Point> {
    h.state().session.project().unwrap().boards().next().unwrap().drawings().into_iter().find(|d| d.id == id).unwrap().points
}

fn replace_distance(h: &mut Harness<'_, PcbApp>, text: &str) {
    let field = h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Chamfer distance");
    field.click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Chamfer distance").type_text(text);
    h.run();
}

/// Draw tab -> Chamfer previews all corners of a rectangle before commit, commits as one undo
/// step, remembers the distance for the next use, and restores exact bytes on Undo.
#[test]
fn ribbon_chamfer_previews_commits_remembers_distance_and_undoes() {
    let (mut h, rect_id) = board_with_outline(&[(0, 0), (20_000_000, 0), (20_000_000, 10_000_000), (0, 10_000_000)], true);
    h.state_mut().preferences.units = Unit::Mm;
    h.run();
    let before = h.state().session.snapshot().unwrap();
    let rev_before = h.state().session.revision();

    click_tab(&mut h, "Draw");
    click(&mut h, "Chamfer corners of a board outline");
    assert!(matches!(h.state().dialog, Dialog::OutlineCorners(_)));

    // Preview is active immediately with default 1 mm distance and has not mutated the project.
    assert_eq!(h.state().session.revision(), rev_before);
    assert!(matches!(&h.state().dialog, Dialog::OutlineCorners(edit) if edit.canvas_preview().is_some()));

    // Enter 2.5 mm and verify preview stays non-mutating before Apply.
    replace_distance(&mut h, "2.5");
    assert_eq!(h.state().session.revision(), rev_before);
    assert!(h.query_by_label("Preview: chamfering 4 corners by 2.5 mm (4 → 8 vertices).").is_some());

    // Commit with Apply.
    click(&mut h, "Apply");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().session.revision(), rev_before + 1);
    assert_eq!(
        outline_points(&h, rect_id),
        vec![
            Point { x_nm: 0, y_nm: 2_500_000 },
            Point { x_nm: 2_500_000, y_nm: 0 },
            Point { x_nm: 17_500_000, y_nm: 0 },
            Point { x_nm: 20_000_000, y_nm: 2_500_000 },
            Point { x_nm: 20_000_000, y_nm: 7_500_000 },
            Point { x_nm: 17_500_000, y_nm: 10_000_000 },
            Point { x_nm: 2_500_000, y_nm: 10_000_000 },
            Point { x_nm: 0, y_nm: 7_500_000 },
        ]
    );

    // One undo step reverts the entire 4-corner chamfer.
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_same_content(&before, &h.state().session.snapshot().unwrap());

    // Reopen Chamfer: remembered distance (2.5 mm) is pre-filled.
    click(&mut h, "Chamfer corners of a board outline");
    let field_value = h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Chamfer distance").value();
    assert_eq!(field_value.as_deref(), Some("2.5 mm"));
    click(&mut h, "Cancel");

    // Storage round-trip preserves exact nanometres.
    let saved = h.state().outline_corner_memory.storage_text();
    let restored = crate::board_outline_corners::Memory::from_storage(saved);
    assert_eq!(restored.chamfer_distance_nm(), 2_500_000);
}

/// Distance input follows board display units (mil) and converts exactly to nanometres.
#[test]
fn chamfer_dialog_uses_board_display_units_in_mil() {
    let (mut h, rect_id) = board_with_outline(&[(0, 0), (25_400_000, 0), (25_400_000, 25_400_000), (0, 25_400_000)], true);
    h.state_mut().preferences.units = Unit::Mil;
    h.run();

    // Open from Properties by selecting the outline drawing.
    h.state_mut().views.active.board.drawing.select(Some(rect_id.to_string()));
    h.run();
    click(&mut h, "Chamfer corners…");
    assert!(matches!(h.state().dialog, Dialog::OutlineCorners(_)));

    // 100 mil == 2.54 mm == 2_540_000 nm.
    replace_distance(&mut h, "100");
    // Uncheck whole outline and keep only Corner 0 selected.
    click(&mut h, "Whole outline (all 4 straight corners)");
    click(&mut h, "Corner 1 (1000 mil, 0 mil)");
    click(&mut h, "Corner 2 (1000 mil, 1000 mil)");
    click(&mut h, "Corner 3 (0 mil, 1000 mil)");
    click(&mut h, "Apply");

    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(
        outline_points(&h, rect_id),
        vec![
            Point { x_nm: 0, y_nm: 2_540_000 },
            Point { x_nm: 2_540_000, y_nm: 0 },
            Point { x_nm: 25_400_000, y_nm: 0 },
            Point { x_nm: 25_400_000, y_nm: 25_400_000 },
            Point { x_nm: 0, y_nm: 25_400_000 },
        ]
    );
    assert_eq!(h.state().outline_corner_memory.chamfer_distance_nm(), 2_540_000);
}

/// Invalid distance displays the engine refusal inline naming the corner, disables Apply, and
/// leaves revision and document bytes unchanged.
#[test]
fn chamfer_dialog_shows_refusal_inline_without_mutating_board() {
    let (mut h, rect_id) = board_with_outline(&[(0, 0), (10_000_000, 0), (10_000_000, 6_000_000), (0, 6_000_000)], true);
    h.state_mut().preferences.units = Unit::Mm;
    h.run();
    let rev_before = h.state().session.revision();
    let bytes_before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();

    h.state_mut().views.active.board.drawing.select(Some(rect_id.to_string()));
    h.run();
    click(&mut h, "Chamfer corners…");

    // 4 mm on a 6 mm edge -> two adjacent corners overlap (4 + 4 = 8 >= 6).
    replace_distance(&mut h, "4");
    assert!(matches!(&h.state().dialog, Dialog::OutlineCorners(edit) if edit.canvas_preview().is_none()));
    // Apply button must be disabled and clicking Cancel leaves everything untouched.
    assert!(h.get_by_label("Apply").accesskit_node().is_disabled());
    click(&mut h, "Cancel");

    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().session.revision(), rev_before);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes_before);
}

/// Right-clicking a selected outline corner opens the Chamfer dialog pre-targeted at that corner.
#[test]
fn right_click_corner_opens_chamfer_for_that_corner() {
    let (mut h, rect_id) = board_with_outline(&[(0, 0), (20_000_000, 0), (20_000_000, 10_000_000), (0, 10_000_000)], true);
    h.state_mut().preferences.units = Unit::Mm;
    h.state_mut().views.active.board.drawing.select(Some(rect_id.to_string()));
    h.run();

    let corner_screen = h.state().views.active.camera.screen(Point { x_nm: 0, y_nm: 0 }, h.get_by_label("PCB canvas").rect());
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: corner_screen, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        h.run();
    }
    click(&mut h, "Chamfer corner…");
    assert!(matches!(h.state().dialog, Dialog::OutlineCorners(_)));
    assert!(h.query_by_label("Preview: chamfering 1 corner by 1 mm (4 → 5 vertices).").is_some());

    click(&mut h, "Apply");
    assert_eq!(
        outline_points(&h, rect_id),
        vec![
            Point { x_nm: 0, y_nm: 1_000_000 },
            Point { x_nm: 1_000_000, y_nm: 0 },
            Point { x_nm: 20_000_000, y_nm: 0 },
            Point { x_nm: 20_000_000, y_nm: 10_000_000 },
            Point { x_nm: 0, y_nm: 10_000_000 },
        ]
    );
}

/// Editing the distance and pressing Enter in the same frame commits the newly entered distance
/// rather than the stale pre-frame previewed distance.
#[test]
fn same_frame_distance_edit_and_enter_commits_new_distance() {
    let (mut h, rect_id) = board_with_outline(&[(0, 0), (20_000_000, 0), (20_000_000, 10_000_000), (0, 10_000_000)], true);
    h.state_mut().preferences.units = Unit::Mm;
    h.run();
    let rev_before = h.state().session.revision();

    h.state_mut().views.active.board.drawing.select(Some(rect_id.to_string()));
    h.run();
    click(&mut h, "Chamfer corners…");
    assert!(h.query_by_label("Preview: chamfering 4 corners by 1 mm (4 → 8 vertices).").is_some());

    // Select the default "1 mm" text, then replace it with "2.5" and press Enter in one frame.
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Chamfer distance").click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run();
    h.input_mut().events.push(egui::Event::Text("2.5".into()));
    h.key_press(Key::Enter);
    h.run();

    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().session.revision(), rev_before + 1);
    assert_eq!(
        outline_points(&h, rect_id),
        vec![
            Point { x_nm: 0, y_nm: 2_500_000 },
            Point { x_nm: 2_500_000, y_nm: 0 },
            Point { x_nm: 17_500_000, y_nm: 0 },
            Point { x_nm: 20_000_000, y_nm: 2_500_000 },
            Point { x_nm: 20_000_000, y_nm: 7_500_000 },
            Point { x_nm: 17_500_000, y_nm: 10_000_000 },
            Point { x_nm: 2_500_000, y_nm: 10_000_000 },
            Point { x_nm: 0, y_nm: 7_500_000 },
        ]
    );
    assert_eq!(h.state().outline_corner_memory.chamfer_distance_nm(), 2_500_000);
}

/// Replacing a valid distance with an invalid one and pressing Enter in the same frame refuses
/// without mutating the board instead of committing the stale valid preview.
#[test]
fn same_frame_invalid_distance_edit_and_enter_refuses_without_mutating() {
    let (mut h, rect_id) = board_with_outline(&[(0, 0), (10_000_000, 0), (10_000_000, 6_000_000), (0, 6_000_000)], true);
    h.state_mut().preferences.units = Unit::Mm;
    h.run();
    let rev_before = h.state().session.revision();
    let bytes_before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();

    h.state_mut().views.active.board.drawing.select(Some(rect_id.to_string()));
    h.run();
    click(&mut h, "Chamfer corners…");
    assert!(matches!(&h.state().dialog, Dialog::OutlineCorners(edit) if edit.canvas_preview().is_some()));

    // Select the valid "1 mm" text, then replace it with "50" and press Enter in one frame.
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Chamfer distance").click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run();
    h.input_mut().events.push(egui::Event::Text("50".into()));
    h.key_press(Key::Enter);
    h.run();

    assert!(matches!(&h.state().dialog, Dialog::OutlineCorners(edit) if edit.canvas_preview().is_none()));
    assert!(h.get_by_label("Apply").accesskit_node().is_disabled());
    assert!(h.query_by_label_contains("Chamfer distance does not fit").is_some());
    assert_eq!(h.state().session.revision(), rev_before);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes_before);
}

/// A live edit that advances the session revision while Chamfer is open suppresses the stale
/// canvas preview overlay instead of drawing old geometry over the updated board.
#[test]
fn stale_source_suppresses_canvas_preview_after_live_edit() {
    let (mut h, rect_id) = board_with_outline(&[(0, 0), (20_000_000, 0), (20_000_000, 10_000_000), (0, 10_000_000)], true);
    h.state_mut().preferences.units = Unit::Mm;
    h.state_mut().views.active.board.drawing.select(Some(rect_id.to_string()));
    h.run();

    let view_id = h.state().views.active.id();
    click(&mut h, "Chamfer corners…");
    assert!(matches!(h.state().dialog, Dialog::OutlineCorners(_)));
    assert!(h.state().outline_corners_preview_for(view_id).is_some(), "preview should render while source is current");

    // Simulate a live external/MCP edit advancing the board revision while Chamfer remains open.
    let layer = h.state().views.active.board.active_layer.clone().unwrap();
    let rev = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            ADD_DRAWING,
            &json!({
                "layer": layer,
                "points": [
                    {"x_nm": 30_000_000, "y_nm": 0},
                    {"x_nm": 40_000_000, "y_nm": 0},
                    {"x_nm": 40_000_000, "y_nm": 10_000_000},
                    {"x_nm": 30_000_000, "y_nm": 10_000_000}
                ],
                "closed": true,
                "expected_revision": rev
            }),
        )
        .unwrap();
    h.run();

    assert!(h.state().outline_corners_preview_for(view_id).is_none(), "stale canvas preview must be suppressed after live edit");
    assert!(h.get_by_label("Apply").accesskit_node().is_disabled());
    assert!(h.query_by_label_contains("View or project changed").is_some());
}

/// A single round leaves the other sharp joins available for later edits.
#[test]
fn context_fillet_then_properties_round_remaining_corners() {
    let (mut h, id) = board_with_outline(&[(0, 0), (20_000_000, 0), (20_000_000, 10_000_000), (0, 10_000_000)], true);
    h.state_mut().preferences.units = Unit::Mm;
    h.state_mut().views.active.board.drawing.select(Some(id.to_string()));
    h.run();
    let pos = h.state().views.active.camera.screen(Point { x_nm: 0, y_nm: 0 }, h.get_by_label("PCB canvas").rect());
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        h.run();
    }
    click(&mut h, "Round corner…");
    assert!(h.query_by_label("Fillet").is_some());
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Corner radius").click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Corner radius").type_text("2.5");
    h.run();
    assert!(matches!(&h.state().dialog, Dialog::OutlineCorners(edit) if edit.canvas_preview().is_some()));
    click(&mut h, "Apply");
    let arcs = |h: &Harness<'_, PcbApp>| h.state().session.project().unwrap().boards().next().unwrap().drawings()[0].arcs.clone();
    let first = arcs(&h);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].center, Point { x_nm: 2_500_000, y_nm: 2_500_000 });
    click(&mut h, "Round corners…");
    assert_eq!(h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Corner radius").value().as_deref(), Some("2.5 mm"));
    click(&mut h, "Apply");
    assert_eq!(arcs(&h).len(), 4);
    assert_eq!(arcs(&h)[0], first[0]);
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(arcs(&h), first);
}

/// The endpoints span only 1 mm vertically, while the semicircle adds another 5 mm.
#[test]
fn inline_corner_preview_fits_arc_extrema_on_either_path() {
    use crate::board_outline_corners::{preview_projection, render_points};
    use pcbcraft_engine::board::{arc::Direction, drawing::DrawingArc};
    let (h, _) = board_with_outline(&[(0, 0), (10_000_000, 0), (10_000_000, -1_000_000), (0, -1_000_000)], true);
    let mut d = h.state().session.project().unwrap().boards().next().unwrap().drawings().remove(0);
    d.arcs.push(DrawingArc { edge: 0, center: Point { x_nm: 5_000_000, y_nm: 0 }, direction: Direction::Counterclockwise });
    let sampled = render_points(&d);
    assert!(sampled.iter().any(|p| p.y_nm > 4_900_000));
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320., 150.));
    for (original, proposed) in [(&sampled, &d.points), (&d.points, &sampled)] {
        let project = preview_projection(rect, original, proposed).unwrap();
        assert!(sampled.iter().all(|&p| rect.shrink(21.).contains(project(p))));
    }
}
