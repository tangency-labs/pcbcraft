//! End-to-end verification of the optional hatched unconfirmed preview style across
//! Preferences, PCB Layout (track routing, drawings, vias), Schematic Editor (wires, symbols),
//! and Library Editors.

use super::*;
use pcbcraft_chrome::preview_style::HATCH_STROKE_WIDTH;
use pcbcraft_engine::schematic::Point;
use std::collections::BTreeMap;

#[derive(Default)]
struct MemoryStorage(BTreeMap<String, String>);

impl eframe::Storage for MemoryStorage {
    fn get_string(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }
    fn set_string(&mut self, key: &str, value: String) {
        self.0.insert(key.to_owned(), value);
    }
    fn remove_string(&mut self, key: &str) {
        self.0.remove(key);
    }
    fn flush(&mut self) {}
}

pub(super) fn hatch_strokes_in(h: &Harness<'_, PcbApp>, region: egui::Rect, color: Option<egui::Color32>) -> usize {
    h.output()
        .shapes
        .iter()
        .filter(|shape| match &shape.shape {
            egui::Shape::LineSegment { points, stroke } => {
                let midpoint = points[0].lerp(points[1], 0.5);
                (stroke.width - HATCH_STROKE_WIDTH).abs() < 0.05 && color.is_none_or(|c| stroke.color == c) && region.contains(midpoint)
            }
            _ => false,
        })
        .count()
}

fn painted_segment_color(h: &Harness<'_, PcbApp>, a: egui::Pos2, b: egui::Pos2) -> Option<egui::Color32> {
    h.output().shapes.iter().find_map(|shape| match &shape.shape {
        egui::Shape::LineSegment { points, stroke }
            if (points[0].distance(a) < 0.5 && points[1].distance(b) < 0.5) || (points[0].distance(b) < 0.5 && points[1].distance(a) < 0.5) =>
        {
            Some(stroke.color)
        }
        _ => None,
    })
}

fn filled_polygons_in(h: &Harness<'_, PcbApp>, region: egui::Rect, fill: egui::Color32) -> usize {
    h.output()
        .shapes
        .iter()
        .filter(|shape| match &shape.shape {
            egui::Shape::Path(path) if path.closed && path.points.len() >= 4 && path.fill == fill => {
                region.contains(egui::Rect::from_points(&path.points).center())
            }
            _ => false,
        })
        .count()
}

fn has_solid_path_segment_in(h: &Harness<'_, PcbApp>, region: egui::Rect, color: egui::Color32) -> bool {
    h.output().shapes.iter().any(|shape| match &shape.shape {
        egui::Shape::Path(path) if !path.closed && path.stroke.color == egui::epaint::ColorMode::Solid(color) => {
            path.points.windows(2).any(|pair| region.contains(pair[0].lerp(pair[1], 0.5)))
        }
        _ => false,
    })
}

/// The hatched-preview preference defaults to off, is searchable from any Preferences page
/// by all documented keywords, toggles via the checkbox, and persists through `eframe::Storage`.
#[test]
fn preference_defaults_off_persists_in_storage_and_is_searchable_in_appearance() {
    let mut h = harness();
    assert!(!h.state().preferences.hatch_unconfirmed_previews, "must default to off");

    click(&mut h, "Preferences");
    // Leave Appearance first so search genuinely finds the Appearance row across pages.
    click(&mut h, "Navigation");
    let search_for = |h: &mut Harness<'_, PcbApp>, query: &str| {
        h.get_by_label("Search preferences").click();
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.get_by_label("Search preferences").type_text(query);
        h.run();
        h.run();
    };
    search_for(&mut h, "scroll");
    assert!(
        h.query_by_role_and_label(egui::accesskit::Role::CheckBox, "Hatch previews").is_none(),
        "unrelated search must filter out the hatched-preview preference"
    );
    // Search "hatch" last so the checkbox row sits alone at the top of the scroll area when clicked.
    for keyword in ["appearance", "preview", "placed", "routing", "drawing", "hatch"] {
        search_for(&mut h, keyword);
        assert!(
            h.query_by_role_and_label(egui::accesskit::Role::CheckBox, "Hatch previews").is_some(),
            "keyword {keyword:?} should find the hatched-preview preference"
        );
    }

    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Hatch previews").click();
    h.run();
    assert!(h.state().preferences.hatch_unconfirmed_previews);
    click(&mut h, "OK");

    let mut storage = MemoryStorage::default();
    eframe::App::save(h.state_mut(), &mut storage);
    let raw = eframe::Storage::get_string(&storage, PREFERENCES_KEY).expect("preferences saved to storage");
    let restored = crate::preferences::Preferences::parse(&raw);
    assert!(restored.hatch_unconfirmed_previews, "saved preference must persist across save/load");
}

/// Clicking "Restore page defaults" in the Preferences → Appearance footer resets the
/// hatched-preview preference back OFF without affecting or being affected by other pages.
#[test]
fn preferences_restore_page_defaults_turns_hatched_previews_off() {
    let mut h = harness();
    assert!(!h.state().preferences.hatch_unconfirmed_previews);

    click(&mut h, "Preferences");
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Hatch previews").scroll_to_me();
    h.run();
    let checkbox = h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Hatch previews");
    assert!(
        h.output().shapes.iter().any(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == "Hatch previews" => {
                let label = egui::Rect::from_min_size(text.pos, text.galley.size());
                !text.galley.elided && shape.clip_rect.contains_rect(label) && label.right() <= checkbox.rect().left()
            }
            _ => false,
        }),
        "the full label must fit beside the checkbox at the default dialog width"
    );
    checkbox.click();
    h.run();
    assert!(h.state().preferences.hatch_unconfirmed_previews);
    click(&mut h, "Apply");
    assert!(h.state().preferences.hatch_unconfirmed_previews);

    // Restoring another page leaves Appearance's hatched-preview preference enabled.
    click(&mut h, "Navigation");
    click(&mut h, "Restore page defaults");
    assert!(h.state().preferences.hatch_unconfirmed_previews, "restoring Navigation must not reset Appearance");

    // Returning to Appearance and clicking "Restore page defaults" turns it back OFF.
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Appearance").click();
    h.run();
    assert!(!h.get_by_label("Restore page defaults").accesskit_node().is_disabled());
    click(&mut h, "Restore page defaults");
    assert!(!h.state().preferences.hatch_unconfirmed_previews, "Restore page defaults on Appearance must turn hatched previews back off");

    // Cancel reverts to the Applied state (ON); reopening on Appearance and restoring + OK keeps it OFF.
    click(&mut h, "Cancel");
    assert!(h.state().preferences.hatch_unconfirmed_previews);

    click(&mut h, "Preferences");
    click(&mut h, "Restore page defaults");
    assert!(!h.state().preferences.hatch_unconfirmed_previews);
    click(&mut h, "OK");
    assert!(!h.state().preferences.hatch_unconfirmed_previews);

    let mut storage = MemoryStorage::default();
    eframe::App::save(h.state_mut(), &mut storage);
    let raw = eframe::Storage::get_string(&storage, PREFERENCES_KEY).expect("preferences saved to storage");
    assert!(!crate::preferences::Preferences::parse(&raw).hatch_unconfirmed_previews);
}

fn routable_board<'a>() -> Harness<'a, PcbApp> {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    click(&mut h, "Activate layer Top");
    h.state_mut().views.active.camera.set_zoom(2.0);
    h.state_mut().views.active.camera.center_on(Point { x_nm: 4_000_000, y_nm: -5_080_000 });
    h.run();
    h
}

fn board_at(h: &Harness<'_, PcbApp>, point: Point) -> egui::Pos2 {
    h.state().views.active.camera.screen(point, h.get_by_label("PCB canvas").rect())
}

/// PCB track routing verifies OFF unchanged behavior and ON three-state separation:
/// already-fixed segment = Solid, Shift active section 1 = CommitHatched, Shift tail = DeferredDimmed.
#[test]
fn pcb_track_routing_three_states_off_vs_on() {
    let mut h = routable_board();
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
    let legacy_preview = pcbcraft_chrome::board::copper_emphasis(copper, Some(true));
    let dim_track = legacy_preview.gamma_multiply(pcbcraft_chrome::board::DEFERRED_PREVIEW_OPACITY);

    // Start routing at p0, place one fixed leg to p1 (before the blocking via), then hover past the via.
    let p0 = Point { x_nm: -2_540_000, y_nm: -5_080_000 };
    let p1 = Point { x_nm: 1_270_000, y_nm: -5_080_000 };
    let goal = Point { x_nm: 7_620_000, y_nm: -5_080_000 };
    h.key_press(Key::X);
    h.run();
    let p0_screen = board_at(&h, p0);
    h.hover_at(p0_screen);
    h.run();
    click_canvas_at(&mut h, p0_screen);
    let p1_screen = board_at(&h, p1);
    h.hover_at(p1_screen);
    h.run_steps(60);
    click_canvas_at(&mut h, p1_screen);
    h.hover_at(board_at(&h, goal));
    h.run_steps(200);

    let preview = h.state().views.active.board.tracks.preview_route_points().expect("multi-section preview around via");
    assert!(preview.len() >= 5, "expected fixed leg + at least 3 previewed legs, got {preview:?}");
    let fixed_a = board_at(&h, preview[0]);
    let fixed_b = board_at(&h, preview[1]);
    let sec1_a = board_at(&h, preview[1]);
    let sec1_b = board_at(&h, preview[2]);
    let tail_a = board_at(&h, preview[2]);
    let tail_b = board_at(&h, preview[3]);

    // Hold Shift via hovering the Place next section button (same dim_tail trigger) or Shift modifier.
    let btn = h.get_by_label("Place next section").rect().center();
    h.hover_at(btn);
    h.run();

    // 1. Preference OFF (default): legacy rendering unchanged (solid preview color on fixed + sec1, dimmed tail, no hatches).
    assert!(!h.state().preferences.hatch_unconfirmed_previews);
    assert_eq!(painted_segment_color(&h, fixed_a, fixed_b), Some(legacy_preview));
    assert_eq!(painted_segment_color(&h, sec1_a, sec1_b), Some(legacy_preview));
    assert_eq!(painted_segment_color(&h, tail_a, tail_b), Some(dim_track));
    assert_eq!(hatch_strokes_in(&h, egui::Rect::from_two_pos(sec1_a, sec1_b).expand(12.0), Some(copper)), 0);

    // 2. Preference ON: fixed = Solid (identical to OFF), sec1 = CommitHatched, tail = DeferredDimmed unhatched.
    h.state_mut().preferences.hatch_unconfirmed_previews = true;
    h.run();
    assert_eq!(painted_segment_color(&h, fixed_a, fixed_b), Some(legacy_preview), "fixed segment keeps identical OFF solid color");
    assert!(
        hatch_strokes_in(&h, egui::Rect::from_two_pos(sec1_a, sec1_b).expand(12.0), Some(copper)) > 0,
        "click-to-commit section 1 must render hatched"
    );
    assert_eq!(painted_segment_color(&h, sec1_a, sec1_b), None, "hatched section 1 must not paint a solid full-width track line");
    assert_eq!(painted_segment_color(&h, tail_a, tail_b), Some(dim_track), "deferred tail stays dimmed unhatched");
}

/// PCB drawing multi-vertex polyline keeps already-fixed segments solid while hatching only the
/// unconfirmed cursor leg, and standalone via placement preview hatches when enabled.
#[test]
fn pcb_drawing_and_via_preview_hatch_only_unconfirmed_when_enabled() {
    let mut h = routable_board();
    h.state_mut().views.active.camera.set_zoom(2.0);
    h.state_mut().views.active.camera.center_on(Point { x_nm: 0, y_nm: 0 });
    h.run();

    // Standalone via preview armed from the ribbon while on Top copper.
    click(&mut h, "Place vias");
    assert!(h.state().views.active.board.tracks.via_tool, "Place vias should arm standalone via tool");
    let via_pt = board_at(&h, Point { x_nm: 0, y_nm: 0 });
    h.hover_at(via_pt);
    h.run();
    let via_box = egui::Rect::from_center_size(via_pt, egui::vec2(30.0, 30.0));
    let through = pcbcraft_chrome::canvas_scheme::active().via;
    assert_eq!(hatch_strokes_in(&h, via_box, Some(through)), 0, "OFF: standalone via preview must not hatch");
    h.state_mut().preferences.hatch_unconfirmed_previews = true;
    h.run();
    assert!(hatch_strokes_in(&h, via_box, Some(through)) >= 1, "ON: standalone via preview must render hatched");

    // Exit via tool, switch to Board Outline, and draw a multi-vertex polyline.
    h.key_press(Key::Escape);
    h.run();
    h.state_mut().preferences.hatch_unconfirmed_previews = false;
    click(&mut h, "Activate layer Board Outline");
    click(&mut h, "Draw");
    click(&mut h, "Draw lines on active layer");
    let v1 = board_at(&h, Point { x_nm: -5_080_000, y_nm: 0 });
    let v2 = board_at(&h, Point { x_nm: 0, y_nm: 0 });
    let v3 = board_at(&h, Point { x_nm: 5_080_000, y_nm: 0 });
    click_canvas_at(&mut h, v1);
    click_canvas_at(&mut h, v2);
    h.hover_at(v3);
    h.run();

    let tail_box = egui::Rect::from_two_pos(v2, v3).expand(8.0);
    assert_eq!(hatch_strokes_in(&h, tail_box, None), 0, "OFF: drawing preview must not hatch");

    h.state_mut().preferences.hatch_unconfirmed_previews = true;
    h.run();
    // Fixed leg [v1, v2] has zero hatch strokes strictly inside its interior; unconfirmed leg [v2, v3] is hatched.
    let fixed_interior = egui::Rect::from_two_pos(v1 + egui::vec2(8.0, -8.0), v2 + egui::vec2(-8.0, 8.0));
    let tail_interior = egui::Rect::from_two_pos(v2 + egui::vec2(8.0, -8.0), v3 + egui::vec2(-8.0, 8.0));
    assert_eq!(hatch_strokes_in(&h, fixed_interior, None), 0, "ON: already-fixed drawing leg stays solid");
    assert!(hatch_strokes_in(&h, tail_interior, None) >= 2, "ON: unconfirmed drawing leg renders hatched");
}

/// With the preference OFF (default), moving/editing a stroked board drawing keeps the exact
/// legacy selection accent color without lightening it to a preview emphasis color; when ON,
/// the moved drawing preview renders hatched in its layer color.
#[test]
fn pcb_drawing_edit_move_preserves_legacy_color_when_off_and_hatches_when_on() {
    let mut h = routable_board();
    h.state_mut().views.active.camera.set_zoom(2.0);
    h.state_mut().views.active.camera.center_on(Point { x_nm: 0, y_nm: 0 });
    h.run();

    let silk_layer = h
        .state()
        .session
        .project()
        .unwrap()
        .boards()
        .next()
        .unwrap()
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Silkscreen)
        .expect("silkscreen layer")
        .id
        .to_string();
    h.state_mut().views.active.board.set_layer(&silk_layer, true, None);
    h.run();

    click(&mut h, "Draw");
    click(&mut h, "Draw rectangle on active layer");
    let a = board_at(&h, Point { x_nm: -4_000_000, y_nm: -4_000_000 });
    let b = board_at(&h, Point { x_nm: 4_000_000, y_nm: 4_000_000 });
    click_canvas_at(&mut h, a);
    click_canvas_at(&mut h, b);
    h.key_press(Key::Escape);
    h.run();

    let drawing = &h.state().session.project().unwrap().boards().next().unwrap().drawings()[0];
    assert!(drawing.stroke_nm.is_some(), "silkscreen rectangle must be a stroked drawing");

    let canvas = h.get_by_label("PCB canvas").rect();
    let accent = pcbcraft_chrome::canvas_scheme::active().selection;
    let lightened_accent = pcbcraft_chrome::board::copper_emphasis(accent, Some(true));
    assert_ne!(accent, lightened_accent);

    let count_segments_with_color = |h: &Harness<'_, PcbApp>, color: egui::Color32| {
        h.output()
            .shapes
            .iter()
            .filter(|shape| match &shape.shape {
                egui::Shape::LineSegment { points, stroke } => stroke.color == color && canvas.contains(points[0].lerp(points[1], 0.5)),
                _ => false,
            })
            .count()
    };

    // Select the committed drawing (not editing): four edges, each with an accent halo and core.
    click_canvas_at(&mut h, a);
    let baseline_accent = count_segments_with_color(&h, accent);
    assert_eq!(baseline_accent, 8, "selected stroked rectangle paints halo and core in accent");
    assert_eq!(count_segments_with_color(&h, lightened_accent), 0);

    // Start M move preview while preference is OFF (default).
    assert!(!h.state().preferences.hatch_unconfirmed_previews);
    h.key_press(Key::M);
    h.run();
    assert!(h.state().views.active.board.drawing.source().is_some(), "M move edit should be active");
    let destination = board_at(&h, Point { x_nm: -2_000_000, y_nm: -2_000_000 });
    h.hover_at(destination);
    h.run();

    assert_eq!(count_segments_with_color(&h, accent), baseline_accent, "OFF: moved stroked drawing must keep the exact legacy accent color");
    assert_eq!(count_segments_with_color(&h, lightened_accent), 0, "OFF: moved stroked drawing must not lighten accent as a preview");
    assert_eq!(hatch_strokes_in(&h, canvas, None), 0, "OFF: moved stroked drawing must not hatch");

    // Turn preference ON: the same moved stroked drawing now renders hatched in its layer color.
    h.state_mut().preferences.hatch_unconfirmed_previews = true;
    h.run();
    assert!(hatch_strokes_in(&h, canvas, None) >= 4, "ON: moved stroked drawing must render hatched");
    assert_eq!(count_segments_with_color(&h, lightened_accent), 0);
}

/// A full-circle board drawing (two antipodal arcs) keeps main's solid selection ring when it
/// is placed, and under a paste preview paints exactly that ring with the preference OFF and a
/// hatched ring in its layer color with the preference ON.
#[test]
fn pcb_circle_drawing_paste_preview_hatches_only_when_enabled() {
    let mut h = routable_board();
    h.state_mut().views.active.camera.set_zoom(2.0);
    h.state_mut().views.active.camera.center_on(Point { x_nm: 0, y_nm: 0 });
    h.run();
    let silk_layer = h
        .state()
        .session
        .project()
        .unwrap()
        .boards()
        .next()
        .unwrap()
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Silkscreen)
        .expect("silkscreen layer")
        .id;
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_DRAWING,
        &json!({
            "layer":silk_layer,
            "points":[{"x_nm":-3_000_000,"y_nm":0},{"x_nm":3_000_000,"y_nm":0}],
            "arcs":[
                {"edge":0,"center":{"x_nm":0,"y_nm":0},"direction":"clockwise"},
                {"edge":1,"center":{"x_nm":0,"y_nm":0},"direction":"clockwise"}
            ],
            "closed":true,
            "stroke_nm":150_000,
            "expected_revision":revision
        }),
    );
    assert_eq!(h.state().message, None);
    h.run();
    let circle = h.state().session.project().unwrap().boards().next().unwrap().drawings()[0].clone();
    assert!(pcbcraft_engine::board::circular_guide::drawing_geometry(&circle).is_some(), "the drawing is a full circle");

    let canvas = h.get_by_label("PCB canvas").rect();
    let accent = pcbcraft_chrome::canvas_scheme::active().selection;
    let accent_rings = |h: &Harness<'_, PcbApp>| {
        h.output()
            .shapes
            .iter()
            .filter(|shape| matches!(&shape.shape, egui::Shape::Circle(ring) if ring.stroke.color == accent && ring.radius > 20.))
            .count()
    };

    // Placed and selected, preference ON: main's solid accent ring, no hatch.
    h.state_mut().select_board_items(pcbcraft_engine::board::clipboard::BoardSelection {
        drawings: std::collections::BTreeSet::from([circle.id]),
        ..Default::default()
    });
    h.state_mut().preferences.hatch_unconfirmed_previews = true;
    h.run();
    assert_eq!(hatch_strokes_in(&h, canvas, None), 0, "ON: a placed circle stays solid");
    assert!(accent_rings(&h) >= 1, "ON: a placed selected circle keeps its accent ring");

    // Paste preview with the preference OFF: main's accent ring, no hatch.
    h.state_mut().preferences.hatch_unconfirmed_previews = false;
    // A graphic-only fragment needs no paste options: Duplicate arms the placement at once.
    h.state_mut().duplicate_board_clipboard();
    h.run();
    assert_eq!(h.state().message, None);
    assert!(h.state().views.active.board.clipboard.active(), "the paste preview is armed");
    h.hover_at(board_at(&h, Point { x_nm: 2_540_000, y_nm: 2_540_000 }));
    h.run();
    let off_rings = accent_rings(&h);
    assert!(off_rings >= 1, "OFF: the pasted circle preview keeps main's accent ring");
    assert_eq!(hatch_strokes_in(&h, canvas, None), 0, "OFF: the pasted circle preview must not hatch");

    // The same preview with the preference ON: hatched in its layer color, one accent ring fewer.
    h.state_mut().preferences.hatch_unconfirmed_previews = true;
    h.run();
    assert!(hatch_strokes_in(&h, canvas, None) >= 4, "ON: the pasted circle preview renders hatched");
    assert!(accent_rings(&h) < off_rings, "ON: the pasted circle preview no longer paints the solid accent ring");
}

/// Schematic wire routing keeps already-fixed corners solid and hatches the unconfirmed tail;
/// schematic symbol placement preview hatches when enabled while placed symbols remain solid.
#[test]
fn schematic_wire_and_symbol_placement_preview_hatch_only_unconfirmed_when_enabled() {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({}));
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":-15_240_000,"y_nm":0,"expected_revision":revision}));
    h.state_mut().views.active.camera.set_zoom(2.0);
    h.state_mut().views.active.camera.center_on(Point { x_nm: 0, y_nm: 0 });
    h.run();

    let schem_at = |h: &Harness<'_, PcbApp>, point: Point| h.state().views.active.camera.screen(point, h.get_by_label("Schematic canvas").rect());
    let placed_box = egui::Rect::from_center_size(schem_at(&h, Point { x_nm: -15_240_000, y_nm: 0 }), egui::vec2(80.0, 80.0));

    // Start a multi-vertex wire: click start a, click corner b, hover c.
    h.key_press(Key::W);
    h.run();
    let a = schem_at(&h, Point { x_nm: 0, y_nm: 0 });
    let b = schem_at(&h, Point { x_nm: 5_080_000, y_nm: 0 });
    let c = schem_at(&h, Point { x_nm: 10_160_000, y_nm: 0 });
    click_canvas_at(&mut h, a);
    click_canvas_at(&mut h, b);
    h.hover_at(c);
    h.run();

    let fixed_interior = egui::Rect::from_two_pos(a + egui::vec2(6.0, -8.0), b + egui::vec2(-6.0, 8.0));
    let tail_interior = egui::Rect::from_two_pos(b + egui::vec2(6.0, -8.0), c + egui::vec2(-6.0, 8.0));
    assert_eq!(hatch_strokes_in(&h, tail_interior, None), 0, "OFF: schematic wire preview must not hatch");

    h.state_mut().preferences.hatch_unconfirmed_previews = true;
    h.run();
    assert!(
        has_solid_path_segment_in(&h, fixed_interior, pcbcraft_chrome::Tokens::drawing().accent),
        "ON: fixed schematic wire segment stays solid identically to OFF"
    );
    assert_eq!(hatch_strokes_in(&h, fixed_interior, None), 0, "ON: fixed schematic wire segment stays solid");
    assert!(hatch_strokes_in(&h, tail_interior, None) >= 2, "ON: unconfirmed schematic wire tail renders hatched");
    assert_eq!(hatch_strokes_in(&h, placed_box, None), 0, "ON: already-placed symbol stays solid");

    // Cancel wire, enter symbol placement preview (Resistor via Add symbol).
    h.key_press(Key::Escape);
    h.run();
    h.key_press(Key::Escape);
    h.run();
    click(&mut h, "Add symbol (A)");
    select_symbol(&mut h, "Resistor");
    let place_pos = schem_at(&h, Point { x_nm: 5_080_000, y_nm: 5_080_000 });
    h.hover_at(place_pos);
    h.run();
    let preview_box = egui::Rect::from_center_size(place_pos, egui::vec2(120.0, 120.0));
    assert!(hatch_strokes_in(&h, preview_box, None) >= 1, "ON: unconfirmed symbol placement preview renders hatched");
    assert_eq!(hatch_strokes_in(&h, placed_box, None), 0, "ON: already-placed symbol still stays solid");

    h.state_mut().preferences.hatch_unconfirmed_previews = false;
    h.run();
    assert_eq!(hatch_strokes_in(&h, preview_box, None), 0, "OFF: symbol placement preview must not hatch");
}

/// Footprint and Symbol editors hatch unconfirmed pad/pin and native text (`Place::Text` /
/// `Geometry::Text`) placement previews when the preference is enabled while already-committed
/// primitives stay solid.
#[test]
fn footprint_and_symbol_editor_previews_hatch_when_enabled() {
    use pcbcraft_engine::authoring::Kind;
    for (kind, tool_label) in [(Kind::Footprint, "Pad"), (Kind::Symbol, "Pin"), (Kind::Footprint, "Text"), (Kind::Symbol, "Text")] {
        let mut h = harness();
        h.set_size(egui::vec2(1600., 900.));
        h.run();
        h.state_mut().new_library_item(kind);
        h.run();
        click(&mut h, tool_label);
        let area = h.get_by_label("Library canvas").rect();
        let first = area.center() + egui::vec2(-180.0, 0.0);
        let second = area.center() + egui::vec2(180.0, 0.0);
        // Commit the first primitive.
        same_frame_click(&mut h, first);
        // Move to second position to preview the next unconfirmed primitive.
        h.hover_at(second);
        h.run();

        let committed_half = egui::Rect::from_min_max(area.left_top(), egui::pos2(area.center().x - 10.0, area.bottom()));
        let preview_half = egui::Rect::from_min_max(egui::pos2(area.center().x + 10.0, area.top()), area.right_bottom());
        assert_eq!(hatch_strokes_in(&h, preview_half, None), 0, "{kind:?} {tool_label} OFF: preview must not hatch");

        h.state_mut().preferences.hatch_unconfirmed_previews = true;
        h.run();
        assert_eq!(hatch_strokes_in(&h, committed_half, None), 0, "{kind:?} {tool_label} ON: committed primitive must remain solid");
        assert!(hatch_strokes_in(&h, preview_half, None) >= 1, "{kind:?} {tool_label} ON: unconfirmed placement preview must render hatched");
    }
}

/// Footprint Editor verifies the three preview states: placing a pad keeps placed pads solid
/// while hatching the pad the next click places; drawing a courtyard outline keeps placed
/// segments solid, hatches the next-click segment, and dims the trailing closing edge; and
/// `board::footprint_with_state` renders a pad distinctly across Solid, CommitHatched, and
/// DeferredDimmed.
#[test]
fn footprint_editor_pad_placement_and_trailing_preview_three_states() {
    use pcbcraft_chrome::board::{self, DEFERRED_PREVIEW_OPACITY, PadContour, PadDrawing, PreviewState};
    use pcbcraft_chrome::preview_style::HATCH_FILL_OPACITY;
    use pcbcraft_engine::authoring::Kind;

    let mut h = harness();
    h.set_size(egui::vec2(1600., 900.));
    h.run();
    h.state_mut().new_library_item(Kind::Footprint);
    h.run();
    for _ in 0..7 {
        click(&mut h, "Zoom out (Library canvas)");
    }

    let area = h.get_by_label("Library canvas").rect();
    let copper = board::copper_color(Some(true));
    let selected_copper = board::copper_emphasis(copper, Some(true));
    let hatched_fill = copper.gamma_multiply(HATCH_FILL_OPACITY);

    // 1. Place a pad in the Footprint Editor: placed pads stay solid, next-click pad hatches.
    click(&mut h, "Pad");
    let first = area.center() + egui::vec2(-220.0, -200.0);
    let second = area.center() + egui::vec2(220.0, -200.0);
    same_frame_click(&mut h, first);
    h.hover_at(second);
    h.run();

    let initial_pads_box = egui::Rect::from_center_size(area.center(), egui::vec2(300.0, 180.0));
    let placed_pad_box = egui::Rect::from_center_size(first, egui::vec2(150.0, 160.0));
    let preview_pad_box = egui::Rect::from_center_size(second, egui::vec2(150.0, 160.0));

    // OFF (default): placed pads and preview pad render solid without hatching.
    assert!(!h.state().preferences.hatch_unconfirmed_previews);
    assert!(filled_polygons_in(&h, initial_pads_box, copper) >= 2, "OFF: initial placed pads render solid");
    assert!(filled_polygons_in(&h, placed_pad_box, selected_copper) >= 1, "OFF: newly placed pad renders solid");
    assert!(filled_polygons_in(&h, preview_pad_box, selected_copper) >= 1, "OFF: next-click pad preview renders solid");
    assert_eq!(hatch_strokes_in(&h, preview_pad_box, None), 0, "OFF: pad preview must not hatch");

    // ON: placed pads remain solid while the pad the next click places renders hatched.
    h.state_mut().preferences.hatch_unconfirmed_previews = true;
    h.run();
    assert!(filled_polygons_in(&h, initial_pads_box, copper) >= 2, "ON: initial placed pads remain solid");
    assert_eq!(hatch_strokes_in(&h, initial_pads_box, None), 0, "ON: initial placed pads must not hatch");
    assert!(filled_polygons_in(&h, placed_pad_box, selected_copper) >= 1, "ON: newly placed pad remains solid");
    assert_eq!(hatch_strokes_in(&h, placed_pad_box, None), 0, "ON: newly placed pad must not hatch");
    assert!(hatch_strokes_in(&h, preview_pad_box, Some(copper)) >= 1, "ON: next-click pad preview must render hatched");
    assert!(filled_polygons_in(&h, preview_pad_box, hatched_fill) >= 1, "ON: hatched pad preview uses translucent fill");
    assert_eq!(filled_polygons_in(&h, preview_pad_box, copper), 0, "ON: hatched pad preview must not paint opaque copper");
    assert_eq!(filled_polygons_in(&h, preview_pad_box, selected_copper), 0, "ON: hatched pad preview must not paint opaque emphasis copper");

    // 2. Trailing preview in the Footprint Editor (Courtyard draw closing edge): fixed segment
    // solid, next-click segment hatched, trailing closing edge dimmed at DEFERRED_PREVIEW_OPACITY.
    h.key_press(Key::Escape);
    h.run();
    h.hover_at(area.center());
    h.run();
    h.key_press(Key::C);
    h.run();
    let p0 = area.center() + egui::vec2(-220.0, 110.0);
    let p1 = area.center() + egui::vec2(220.0, 110.0);
    let p2 = area.center() + egui::vec2(220.0, 230.0);
    same_frame_click(&mut h, p0);
    same_frame_click(&mut h, p1);
    h.hover_at(p2);
    h.run();

    let cy = pcbcraft_chrome::canvas_scheme::active().courtyard.front;
    let dim_cy = cy.gamma_multiply(DEFERRED_PREVIEW_OPACITY);
    let legacy_closing_cy = cy.gamma_multiply(0.55);
    let fixed_edge_box = egui::Rect::from_center_size(p0.lerp(p1, 0.5), egui::vec2(280.0, 36.0));
    let active_edge_box = egui::Rect::from_center_size(p1.lerp(p2, 0.5), egui::vec2(44.0, 90.0));
    let closing_edge_box = egui::Rect::from_center_size(p2.lerp(p0, 0.5), egui::vec2(280.0, 44.0));
    let has_line_in = |h: &Harness<'_, PcbApp>, region: egui::Rect, color: egui::Color32| {
        h.output().shapes.iter().any(|shape| match &shape.shape {
            egui::Shape::LineSegment { points, stroke } => stroke.color == color && region.contains(points[0].lerp(points[1], 0.5)),
            _ => false,
        })
    };

    assert!(has_solid_path_segment_in(&h, fixed_edge_box, cy), "ON: placed courtyard segment stays solid");
    assert_eq!(hatch_strokes_in(&h, fixed_edge_box, Some(cy)), 0, "ON: placed courtyard segment must not hatch");
    assert!(hatch_strokes_in(&h, active_edge_box, Some(cy)) >= 2, "ON: next-click courtyard segment renders hatched");
    assert!(has_line_in(&h, closing_edge_box, dim_cy), "ON: trailing courtyard closing edge renders dimmed");
    assert_eq!(hatch_strokes_in(&h, closing_edge_box, Some(cy)), 0, "ON: dimmed trailing closing edge must not hatch");

    h.state_mut().preferences.hatch_unconfirmed_previews = false;
    h.run();
    assert_eq!(hatch_strokes_in(&h, active_edge_box, Some(cy)), 0, "OFF: courtyard preview must not hatch");
    assert!(has_line_in(&h, closing_edge_box, legacy_closing_cy), "OFF: closing edge keeps legacy opacity");

    // 3. Shared pad painter supports all three PreviewState variants directly.
    let ctx = egui::Context::default();
    pcbcraft_chrome::install(&ctx);
    let pad = PadDrawing {
        number: "1".into(),
        center: egui::pos2(100.0, 100.0),
        copper: Some([egui::pos2(70.0, 80.0), egui::pos2(130.0, 80.0), egui::pos2(130.0, 120.0), egui::pos2(70.0, 120.0)]),
        color: Some(copper),
        contour: PadContour::Rectangle,
        drill_radius: None,
        plated_slot: None,
        through_hole: false,
        net: None,
    };
    let paint_pad = |state: PreviewState| {
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            board::footprint_with_state(
                ui.painter(),
                std::slice::from_ref(&pad),
                &[],
                "",
                pad.center,
                copper,
                false,
                false,
                false,
                egui::Vec2::ZERO,
                state,
            );
        });
        output.textures_delta.clear();
        let hatches = output
            .shapes
            .iter()
            .filter(|shape| match &shape.shape {
                egui::Shape::LineSegment { stroke, .. } => (stroke.width - HATCH_STROKE_WIDTH).abs() < 0.05 && stroke.color == copper,
                _ => false,
            })
            .count();
        let fills: Vec<egui::Color32> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Path(path) if path.closed && path.points.len() >= 4 && path.fill != egui::Color32::TRANSPARENT => Some(path.fill),
                _ => None,
            })
            .collect();
        (hatches, fills)
    };

    let (solid_hatches, solid_fills) = paint_pad(PreviewState::Solid);
    assert_eq!(solid_hatches, 0, "Solid pad must not hatch");
    assert!(solid_fills.contains(&copper), "Solid pad must paint opaque copper");

    let (commit_hatches, commit_fills) = paint_pad(PreviewState::CommitHatched);
    assert!(commit_hatches >= 1, "CommitHatched pad must emit hatch strokes");
    assert!(commit_fills.contains(&hatched_fill), "CommitHatched pad must use translucent hatch fill");
    assert!(!commit_fills.contains(&copper), "CommitHatched pad must not paint opaque copper");

    let (dimmed_hatches, dimmed_fills) = paint_pad(PreviewState::DeferredDimmed);
    assert_eq!(dimmed_hatches, 0, "DeferredDimmed pad must not hatch");
    assert!(dimmed_fills.contains(&copper.gamma_multiply(DEFERRED_PREVIEW_OPACITY)), "DeferredDimmed pad must paint dimmed copper");
    assert!(!dimmed_fills.contains(&copper), "DeferredDimmed pad must not paint opaque copper");
}

/// F1 + F2: During a mixed board move, unselected dimension-follower footprints and unselected
/// tracks carried/reshaped by a moving footprint pad hatch when enabled while staying unhatched
/// when OFF.
#[test]
fn pcb_board_move_hatches_follower_footprint_and_carried_track_when_enabled() {
    let mut h = super::board_tracks::routable();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().views.active.camera.set_zoom(2.0);
    h.state_mut().views.active.camera.center_on(Point { x_nm: 6_000_000, y_nm: 0 });
    h.run();

    let (fp0_id, fp0_pad, fp1_pos, fp1_pad, top_layer, silk_layer) = {
        let project = h.state().session.project().unwrap();
        let board = project.boards().next().unwrap();
        let fps: Vec<_> = board.footprints().collect();
        assert!(fps.len() >= 2, "routable board needs two footprints");
        let top = board.layers().into_iter().find(|l| l.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper).unwrap().id.to_string();
        let silk = board.layers().into_iter().find(|l| l.purpose == pcbcraft_engine::board::setup::LayerPurpose::Silkscreen).unwrap().id.to_string();
        (
            fps[0].id.clone(),
            fps[0].pads.iter().find(|p| p.number == "1").unwrap().center,
            fps[1].position,
            fps[1].pads.iter().find(|p| p.number == "1").unwrap().center,
            top,
            silk,
        )
    };

    // Add a driving horizontal dimension from fp0 pad 1 to fp1 pad 1 so moving fp0 makes fp1 follow.
    click_ribbon(&mut h, "Add a dimension between two features", "Place", "Dimension");
    click_ribbon(&mut h, "Add dimensions as driving", "Place", "Driving");
    let fp0_pad_screen = board_at(&h, fp0_pad);
    let fp1_pad_screen = board_at(&h, fp1_pad);
    click_canvas_at(&mut h, fp0_pad_screen);
    click_canvas_at(&mut h, fp1_pad_screen);
    assert_eq!(h.state().message, None, "driving dimension should succeed");
    h.key_press(Key::Escape);
    h.run();

    // Add an unselected track connected to fp0 pad 1 so moving fp0 carries/reshapes it.
    let track_end = Point { x_nm: fp0_pad.x_nm, y_nm: fp0_pad.y_nm - 6_000_000 };
    let rev = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_TRACKS,
        &json!({"layer": top_layer, "width_nm": 400_000, "points": [fp0_pad, track_end], "expected_revision": rev}),
    );
    assert_eq!(h.state().message, None);

    // Add a silkscreen drawing so selecting fp0 + drawing forms a 2-item mixed board move.
    let rev = h.state().session.revision();
    let d0 = Point { x_nm: fp0_pad.x_nm - 6_000_000, y_nm: fp0_pad.y_nm - 6_000_000 };
    let d1 = Point { x_nm: fp0_pad.x_nm - 3_000_000, y_nm: fp0_pad.y_nm - 3_000_000 };
    let d2 = Point { x_nm: d1.x_nm, y_nm: d0.y_nm };
    let d3 = Point { x_nm: d0.x_nm, y_nm: d1.y_nm };
    h.state_mut().run(
        pcbcraft_engine::ADD_DRAWING,
        &json!({"layer": silk_layer, "points": [d0, d2, d1, d3], "closed": true, "stroke_nm": 250_000, "expected_revision": rev}),
    );
    assert_eq!(h.state().message, None);
    h.run();
    let drawing_id = h.state().session.project().unwrap().boards().next().unwrap().drawings()[0].id;

    // Select fp0 + the silkscreen drawing (leaving fp1 and the track UNSELECTED), then press M.
    {
        let board = &mut h.state_mut().views.active.board;
        board.selection.clear();
        board.selection.insert(fp0_id);
        board.drawing.select_many([drawing_id].into());
    }
    h.hover_at(board_at(&h, fp0_pad));
    h.run();
    h.key_press(Key::M);
    h.run();
    assert!(h.state().views.active.board.movement.active(), "mixed board move must activate");

    // Shift right by 3 mm so fp1 follows horizontally and the track from fp0_pad stretches.
    let dx_nm = 3_000_000;
    let shifted_dest = Point { x_nm: fp0_pad.x_nm + dx_nm, y_nm: fp0_pad.y_nm };
    h.hover_at(board_at(&h, shifted_dest));
    h.run();

    let shifted_fp1_center = board_at(&h, Point { x_nm: fp1_pos.x_nm + dx_nm, y_nm: fp1_pos.y_nm });
    let fp1_box = egui::Rect::from_center_size(shifted_fp1_center, egui::vec2(140.0, 140.0));
    let shifted_pad_screen = board_at(&h, shifted_dest);
    let track_end_screen = board_at(&h, track_end);
    let carried_track_box = egui::Rect::from_two_pos(shifted_pad_screen, track_end_screen).expand(24.0);

    // OFF: neither the follower footprint nor the carried/reshaped track hatches.
    assert_eq!(hatch_strokes_in(&h, fp1_box, None), 0, "OFF: follower footprint must not hatch");
    assert_eq!(hatch_strokes_in(&h, carried_track_box, None), 0, "OFF: carried track must not hatch");

    // ON: both the unselected follower footprint and the carried/reshaped track hatch.
    h.state_mut().preferences.hatch_unconfirmed_previews = true;
    h.run();
    assert!(hatch_strokes_in(&h, fp1_box, None) >= 2, "ON: unselected follower footprint must render hatched");
    assert!(hatch_strokes_in(&h, carried_track_box, None) >= 2, "ON: unselected carried/reshaped track must render hatched");
}

/// F3: Dragging a footprint's reference designator hatches the moving reference graphics when
/// enabled while keeping the stationary footprint pads solid.
#[test]
fn pcb_reference_drag_hatches_reference_only_when_enabled() {
    let mut h = super::board_tracks::routable();
    h.set_size(egui::vec2(1400., 900.));
    let (ref_pt, pad_pt, fp_pos) = {
        let project = h.state().session.project().unwrap();
        let board = project.boards().next().unwrap();
        let fp = board.footprints().next().unwrap();
        let ref_pt = fp.graphics.iter().find(|g| g.reference).expect("physical reference graphic").points[0];
        let pad_pt = fp.pads[0].center;
        (ref_pt, pad_pt, fp.position)
    };
    h.state_mut().views.active.camera.set_zoom(4.0);
    h.state_mut().views.active.camera.center_on(fp_pos);
    h.run();

    let from = board_at(&h, ref_pt);
    let to = from + egui::vec2(80.0, -60.0);
    h.hover_at(from);
    h.run();
    h.key_press(Key::M);
    h.run();
    assert!(h.state().views.active.board.reference_drag.is_some(), "pressing M over reference must start reference_drag");
    h.hover_at(to);
    h.run();

    let moved_ref_box = egui::Rect::from_center_size(to, egui::vec2(120.0, 80.0));
    let pad_box = egui::Rect::from_center_size(board_at(&h, pad_pt), egui::vec2(20.0, 20.0));
    let copper = pcbcraft_chrome::canvas_scheme::active().copper_front;

    assert_eq!(hatch_strokes_in(&h, moved_ref_box, None), 0, "OFF: dragged reference must not hatch");
    assert_eq!(hatch_strokes_in(&h, pad_box, Some(copper)), 0, "OFF: stationary pad must not hatch");

    h.state_mut().preferences.hatch_unconfirmed_previews = true;
    h.run();
    assert!(hatch_strokes_in(&h, moved_ref_box, None) >= 2, "ON: dragged reference designator must render hatched");
    assert_eq!(hatch_strokes_in(&h, pad_box, Some(copper)), 0, "ON: stationary footprint pads stay solid during reference drag");
}

/// F4: No-connect markers hatch during symbol/group moves and clipboard pastes when enabled while
/// stationary markers stay solid, and remain unhatched when OFF.
#[test]
fn schematic_no_connect_markers_hatch_in_move_and_paste_when_enabled() {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({}));
    h.run();
    h.state_mut().views.active.camera.set_zoom(2.0);
    h.state_mut().views.active.camera.center_on(Point { x_nm: 0, y_nm: 0 });
    h.run();

    // Place two resistors: R1 at (0, 0) (moved/copied) and R2 at (-20.32 mm, 0) (stationary).
    let rev = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":rev}));
    let rev = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":-20_320_000,"y_nm":0,"expected_revision":rev}));
    assert_eq!(h.state().message, None);
    let (r1_id, r1_part, r1_pin, r2_part, r2_pin) = {
        let project = h.state().session.project().unwrap();
        let syms = project.symbols();
        let r1 = &syms[0];
        let r2 = &syms[1];
        (r1.id(), r1.component_id(), r1.pins()[0], r2.component_id(), r2.pins()[0])
    };
    let rev = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::no_connect::SET, &json!({"target":{"part":r1_part,"terminal":"1"},"marked":true,"expected_revision":rev}));
    let rev = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::no_connect::SET, &json!({"target":{"part":r2_part,"terminal":"1"},"marked":true,"expected_revision":rev}));
    assert_eq!(h.state().message, None);
    h.run();

    let schem_at = |h: &Harness<'_, PcbApp>, point: Point| h.state().views.active.camera.screen(point, h.get_by_label("Schematic canvas").rect());
    let nc_color = pcbcraft_chrome::Tokens::drawing().schematic_no_connect;
    let r2_nc_box = egui::Rect::from_center_size(schem_at(&h, r2_pin), egui::vec2(40.0, 40.0));

    // 1. Move R1 to (+10.16 mm, 0): its pin no-connect must hatch when ON while R2's stays solid.
    let dx_nm = 10_160_000;
    let r1_screen = schem_at(&h, Point { x_nm: 0, y_nm: 0 });
    let dest_screen = schem_at(&h, Point { x_nm: dx_nm, y_nm: 0 });
    click_canvas_at(&mut h, r1_screen);
    h.hover_at(r1_screen);
    h.run();
    h.key_press(Key::M);
    h.run();
    h.hover_at(dest_screen);
    h.run();

    let moved_nc_box = egui::Rect::from_center_size(schem_at(&h, Point { x_nm: r1_pin.x_nm + dx_nm, y_nm: r1_pin.y_nm }), egui::vec2(40.0, 40.0));
    assert_eq!(hatch_strokes_in(&h, moved_nc_box, Some(nc_color)), 0, "OFF: moved no-connect must not hatch");
    h.state_mut().preferences.hatch_unconfirmed_previews = true;
    h.run();
    assert!(hatch_strokes_in(&h, moved_nc_box, Some(nc_color)) >= 2, "ON: moved symbol's no-connect must render hatched");
    assert_eq!(hatch_strokes_in(&h, r2_nc_box, Some(nc_color)), 0, "ON: stationary symbol's no-connect stays solid");

    // 2. Cancel move, copy R1, and enter clipboard paste preview at (+10.16 mm, +10.16 mm).
    h.key_press(Key::Escape);
    h.run();
    h.state_mut().preferences.hatch_unconfirmed_previews = false;
    h.state_mut().select(pcbcraft_engine::selection::Selection::one_symbol(r1_id));
    h.run();
    h.event(egui::Event::Copy);
    h.step();
    let copied = h
        .output()
        .platform_output
        .commands
        .iter()
        .find_map(|c| if let egui::OutputCommand::CopyText(s) = c { Some(s.clone()) } else { None })
        .expect("copy R1 to clipboard");
    h.event(egui::Event::Paste(copied));
    h.run();
    assert!(h.state().views.active.schematic.clipboard.active(), "paste preview should be active");
    let paste_pt = Point { x_nm: 10_160_000, y_nm: 10_160_000 };
    h.hover_at(schem_at(&h, paste_pt));
    h.run();
    let pasted_nc_box = egui::Rect::from_center_size(
        schem_at(&h, Point { x_nm: paste_pt.x_nm + r1_pin.x_nm, y_nm: paste_pt.y_nm + r1_pin.y_nm }),
        egui::vec2(48.0, 48.0),
    );
    assert_eq!(hatch_strokes_in(&h, pasted_nc_box, Some(nc_color)), 0, "OFF: pasted no-connect must not hatch");
    h.state_mut().preferences.hatch_unconfirmed_previews = true;
    h.run();
    assert!(hatch_strokes_in(&h, pasted_nc_box, Some(nc_color)) >= 2, "ON: pasted no-connect must render hatched");
    assert_eq!(hatch_strokes_in(&h, r2_nc_box, Some(nc_color)), 0, "ON: stationary no-connect stays solid during paste");
}

/// F5: During a schematic wire reshape drag, the selected leg overlay renders hatched when
/// enabled rather than painting a solid accent overlay on top of the hatched wire.
#[test]
fn schematic_wire_reshape_selected_leg_hatches_when_enabled() {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({}));
    h.run();
    h.state_mut().views.active.camera.set_zoom(2.0);
    h.state_mut().views.active.camera.center_on(Point { x_nm: 0, y_nm: 0 });
    h.run();

    let schem_at = |h: &Harness<'_, PcbApp>, point: Point| h.state().views.active.camera.screen(point, h.get_by_label("Schematic canvas").rect());

    // Author a 2-leg L-shaped wire: (-5.08 mm, 0) -> (5.08 mm, 0) -> (5.08 mm, 5.08 mm).
    let rev = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::DRAW_WIRE,
        &json!({
            "from": Point { x_nm: -5_080_000, y_nm: 0 },
            "to": Point { x_nm: 5_080_000, y_nm: 5_080_000 },
            "bends": [Point { x_nm: 5_080_000, y_nm: 0 }],
            "expected_revision": rev
        }),
    );
    assert_eq!(h.state().message, None);
    h.run();
    assert_eq!(h.state().session.project().unwrap().wires().len(), 1);

    // Drag the horizontal leg downward without releasing so Tool::Reshape is active.
    let grab = schem_at(&h, Point { x_nm: 0, y_nm: 0 });
    let drag_to = schem_at(&h, Point { x_nm: 0, y_nm: 2_540_000 });
    h.drag_at(grab);
    h.run();
    h.hover_at(drag_to);
    h.run();
    assert!(matches!(h.state().views.active.schematic.tool, Some(crate::Tool::Reshape { .. })), "dragging wire leg must start Reshape");

    let accent = pcbcraft_chrome::Tokens::drawing().accent;
    let leg_box = egui::Rect::from_center_size(drag_to, egui::vec2(120.0, 24.0));

    assert_eq!(hatch_strokes_in(&h, leg_box, Some(accent)), 0, "OFF: reshaped selected leg must not hatch");
    assert!(has_solid_path_segment_in(&h, leg_box, accent), "OFF: reshaped selected leg keeps solid accent overlay");

    h.state_mut().preferences.hatch_unconfirmed_previews = true;
    h.run();
    assert!(hatch_strokes_in(&h, leg_box, Some(accent)) >= 2, "ON: reshaped selected leg must render hatched");
    assert!(!has_solid_path_segment_in(&h, leg_box, accent), "ON: reshaped selected leg must not paint solid accent overlay");
}

/// F6: Pasted hierarchical labels in a schematic clipboard preview render hatched when enabled
/// while existing labels on the sheet stay solid.
#[test]
fn schematic_pasted_hierarchical_label_hatches_when_enabled() {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({}));
    let rev = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::hierarchy::ADD_LABEL, &json!({"name":"SIGNAL","direction":"input","x_nm":0,"y_nm":0,"expected_revision":rev}));
    assert_eq!(h.state().message, None);
    h.run();
    h.state_mut().views.active.camera.set_zoom(2.0);
    h.state_mut().views.active.camera.center_on(Point { x_nm: 5_080_000, y_nm: 0 });
    h.run();

    let schem_at = |h: &Harness<'_, PcbApp>, point: Point| h.state().views.active.camera.screen(point, h.get_by_label("Schematic canvas").rect());
    let orig_pos = schem_at(&h, Point { x_nm: 0, y_nm: 0 });
    let paste_pt = Point { x_nm: 10_160_000, y_nm: 0 };
    let paste_pos = schem_at(&h, paste_pt);

    // Duplicate the hierarchical label with a distinct suffix so clipboard paste preview is active.
    h.hover_at(orig_pos);
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::D);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::PasteOptions(_)), "Cmd+D over label should open PasteOptions");
    h.get_by_label("Net-name suffix").click();
    h.run();
    h.get_by_label("Net-name suffix").type_text("_COPY");
    h.run();
    click(&mut h, "Paste");
    assert!(h.state().views.active.schematic.clipboard.active(), "clipboard paste preview must activate");

    h.hover_at(paste_pos);
    h.run();

    let orig_box = egui::Rect::from_center_size(orig_pos, egui::vec2(80.0, 48.0));
    let pasted_box = egui::Rect::from_center_size(paste_pos, egui::vec2(100.0, 48.0));

    assert_eq!(hatch_strokes_in(&h, pasted_box, None), 0, "OFF: pasted hierarchical label must not hatch");
    h.state_mut().preferences.hatch_unconfirmed_previews = true;
    h.run();
    assert!(hatch_strokes_in(&h, pasted_box, None) >= 2, "ON: pasted hierarchical label must render hatched");
    assert_eq!(hatch_strokes_in(&h, orig_box, None), 0, "ON: existing stationary hierarchical label stays solid");
}

fn mesh_colors_in(h: &Harness<'_, PcbApp>, region: egui::Rect) -> Vec<egui::Color32> {
    h.output()
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Mesh(mesh) if !mesh.vertices.is_empty() => {
                let bounds = egui::Rect::from_points(&mesh.vertices.iter().map(|v| v.pos).collect::<Vec<_>>());
                region.intersects(bounds).then_some(mesh.vertices[0].color)
            }
            _ => None,
        })
        .collect()
}

/// F1: Click-to-place silkscreen QR code preview (`Tool::Code`) keeps its translucent solid
/// mesh when OFF, renders hatched in layer color (bounded by MAX_HATCH_STROKES_PER_PRIMITIVE)
/// when ON, and becomes solid once placed on click.
#[test]
fn pcb_qr_code_placement_preview_hatches_when_enabled() {
    use pcbcraft_chrome::preview_style::{HATCH_FILL_OPACITY, MAX_HATCH_STROKES_PER_PRIMITIVE};
    use pcbcraft_engine::{INITIALIZE_BOARD_SETUP, board::setup::LayerPurpose};

    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().preferences.units = pcbcraft_chrome::units::Unit::Mm;
    h.state_mut().run("project.new", &json!({"create_board": true}));
    let rev = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": rev}));
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h.state_mut().views.active.camera.set_zoom(1.0);
    h.state_mut().views.active.camera.center_on(Point { x_nm: 0, y_nm: 0 });
    h.run();
    click_tab(&mut h, "Draw");

    let silk_color = {
        let project = h.state().session.project().unwrap();
        let view = project.boards().next().unwrap();
        let layer = view.layers().into_iter().find(|l| l.purpose == LayerPurpose::Silkscreen).unwrap();
        h.state().board_appearance.color(view, &layer)
    };

    click(&mut h, "Place a QR code on silkscreen");
    assert!(matches!(h.state().dialog, Dialog::Code(_)));
    h.get_by_role_and_label(egui::accesskit::Role::MultilineTextInput, "Text").click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::MultilineTextInput, "Text").type_text("SN-01");
    h.run();
    click(&mut h, "Place");
    assert_eq!(h.state().views.active.board.drawing.tool, Some(crate::board_drawing::Tool::Code));

    let origin = board_at(&h, Point { x_nm: 0, y_nm: 0 });
    h.hover_at(origin);
    h.run();
    let code_box = egui::Rect::from_center_size(origin, egui::vec2(260.0, 260.0));

    // OFF: translucent solid mesh, zero hatch strokes.
    assert_eq!(hatch_strokes_in(&h, code_box, Some(silk_color)), 0, "OFF: QR placement preview must not hatch");
    assert!(mesh_colors_in(&h, code_box).contains(&silk_color.gamma_multiply(0.7)), "OFF: QR placement preview keeps legacy translucent solid ink");

    // ON: hatched in layer color with translucent fill, strictly bounded.
    h.state_mut().preferences.hatch_unconfirmed_previews = true;
    h.run();
    let hatches = hatch_strokes_in(&h, code_box, Some(silk_color));
    assert!(hatches >= 2, "ON: QR placement preview must render hatched (got {hatches})");
    assert!(hatches <= MAX_HATCH_STROKES_PER_PRIMITIVE, "ON: QR placement preview hatch strokes must stay bounded (got {hatches})");
    assert!(
        mesh_colors_in(&h, code_box).contains(&silk_color.gamma_multiply(HATCH_FILL_OPACITY)),
        "ON: QR placement preview uses translucent HATCH_FILL_OPACITY module mesh"
    );

    // Click to place: committed QR code must paint solid even while preference is ON.
    click_canvas_at(&mut h, origin);
    assert!(h.state().views.active.board.drawing.tool.is_none());
    assert_eq!(hatch_strokes_in(&h, code_box, Some(silk_color)), 0, "ON: committed QR code must render solid");
    assert!(mesh_colors_in(&h, code_box).contains(&silk_color), "ON: committed QR code renders in full solid layer color");
}

/// F2: Moving (`state.edit` drag) or clipboard-pasting (`preview_selection`) an existing QR code
/// drawing renders hatched in layer color when ON while stationary QR codes remain solid, and
/// keeps existing solid selection rendering when OFF.
#[test]
fn pcb_qr_code_move_and_paste_previews_hatch_when_enabled() {
    use pcbcraft_chrome::preview_style::{HATCH_FILL_OPACITY, MAX_HATCH_STROKES_PER_PRIMITIVE};
    use pcbcraft_engine::{INITIALIZE_BOARD_SETUP, board::setup::LayerPurpose};

    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().preferences.units = pcbcraft_chrome::units::Unit::Mm;
    h.state_mut().run("project.new", &json!({"create_board": true}));
    let rev = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": rev}));
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h.state_mut().views.active.camera.set_zoom(0.5);
    h.state_mut().views.active.camera.center_on(Point { x_nm: 0, y_nm: 0 });
    h.run();

    let (silk_layer, silk_color) = {
        let project = h.state().session.project().unwrap();
        let view = project.boards().next().unwrap();
        let layer = view.layers().into_iter().find(|l| l.purpose == LayerPurpose::Silkscreen).unwrap();
        (layer.id, h.state().board_appearance.color(view, &layer))
    };
    let selection_color = pcbcraft_chrome::canvas_scheme::active().selection;

    let add_code = |h: &mut Harness<'_, PcbApp>, text: &str, at: Point| {
        let rev = h.state().session.revision();
        h.state_mut().run(
            pcbcraft_engine::ADD_DRAWING,
            &json!({
                "layer": silk_layer,
                "points": [at],
                "closed": false,
                "code": {
                    "symbology": "qr",
                    "content": text,
                    "error_correction": "medium",
                    "module_nm": 400_000,
                    "rotation_deg": 0,
                    "mirrored": false,
                    "inverted": true
                },
                "expected_revision": rev
            }),
        );
        assert_eq!(h.state().message, None);
        h.run();
    };

    let left_pt = Point { x_nm: -25_000_000, y_nm: 0 };
    let right_pt = Point { x_nm: 25_000_000, y_nm: 0 };
    let paste_pt = Point { x_nm: 0, y_nm: 0 };
    add_code(&mut h, "A1", left_pt);
    add_code(&mut h, "B2", right_pt);

    let left_screen = board_at(&h, left_pt);
    let right_screen = board_at(&h, right_pt);
    let paste_screen = board_at(&h, paste_pt);
    let box_at = |center: egui::Pos2| egui::Rect::from_center_size(center, egui::vec2(140.0, 140.0));

    // 1. Clipboard paste preview (`preview_selection && selected`).
    click_canvas_at(&mut h, left_screen);
    assert!(h.state().views.active.board.drawing.selected.is_some(), "clicking left QR code must select it");
    h.event(egui::Event::Copy);
    h.step();
    let copied = h
        .output()
        .platform_output
        .commands
        .iter()
        .find_map(|c| if let egui::OutputCommand::CopyText(s) = c { Some(s.clone()) } else { None })
        .expect("copy QR code to clipboard");
    h.event(egui::Event::Paste(copied));
    h.run();
    assert!(crate::board_clipboard::busy(&h.state().views.active.board), "board paste preview must be active");
    h.hover_at(paste_screen);
    h.run();

    // OFF: pasted QR code renders solid in selection color; stationary right QR stays solid in silk color.
    assert_eq!(hatch_strokes_in(&h, box_at(paste_screen), None), 0, "OFF: pasted QR code must not hatch");
    assert!(mesh_colors_in(&h, box_at(paste_screen)).contains(&selection_color), "OFF: pasted QR code uses solid selection color");
    assert_eq!(hatch_strokes_in(&h, box_at(right_screen), None), 0, "OFF: stationary QR code stays solid");

    // ON: pasted QR code renders hatched in silk layer color; stationary right QR stays solid.
    h.state_mut().preferences.hatch_unconfirmed_previews = true;
    h.run();
    let paste_hatches = hatch_strokes_in(&h, box_at(paste_screen), Some(silk_color));
    assert!(paste_hatches >= 2, "ON: pasted QR code must render hatched in layer color (got {paste_hatches})");
    assert!(paste_hatches <= MAX_HATCH_STROKES_PER_PRIMITIVE, "ON: pasted QR code hatch strokes stay bounded");
    assert!(mesh_colors_in(&h, box_at(paste_screen)).contains(&silk_color.gamma_multiply(HATCH_FILL_OPACITY)));
    assert_eq!(hatch_strokes_in(&h, box_at(right_screen), None), 0, "ON: stationary QR code stays solid during paste");
    assert!(mesh_colors_in(&h, box_at(right_screen)).contains(&silk_color), "ON: stationary QR code keeps solid silk color");

    // 2. Dragging an existing QR code (`state.edit`).
    h.key_press(Key::Escape);
    h.run();
    h.state_mut().preferences.hatch_unconfirmed_previews = false;
    h.run();

    let drag_to = board_at(&h, Point { x_nm: -25_000_000, y_nm: 16_000_000 });
    h.drag_at(left_screen);
    h.run();
    h.hover_at(drag_to);
    h.run();

    // OFF: dragged QR code renders solid in selection color.
    assert_eq!(hatch_strokes_in(&h, box_at(drag_to), None), 0, "OFF: dragged QR code must not hatch");
    assert!(mesh_colors_in(&h, box_at(drag_to)).contains(&selection_color), "OFF: dragged QR code keeps solid selection color");

    // ON: dragged QR code renders hatched in silk layer color while stationary right QR stays solid.
    h.state_mut().preferences.hatch_unconfirmed_previews = true;
    h.run();
    let drag_hatches = hatch_strokes_in(&h, box_at(drag_to), Some(silk_color));
    assert!(drag_hatches >= 2, "ON: dragged QR code must render hatched in layer color (got {drag_hatches})");
    assert!(drag_hatches <= MAX_HATCH_STROKES_PER_PRIMITIVE, "ON: dragged QR code hatch strokes stay bounded");
    assert!(mesh_colors_in(&h, box_at(drag_to)).contains(&silk_color.gamma_multiply(HATCH_FILL_OPACITY)));
    assert_eq!(hatch_strokes_in(&h, box_at(right_screen), None), 0, "ON: stationary QR code stays solid during drag");
}
