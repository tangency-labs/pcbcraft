//! Circles and arcs on technical layers (#260): the Draw group, canvas clicks, rim drags and typed
//! sizes match the Board Outline tools, use the shared drawing command, and never apply to copper.

use super::*;
use pcbcraft_engine::{
    ADD_DRAWING, INITIALIZE_BOARD_SETUP, SET_BOARD_SETUP,
    board::{
        drawing::{Drawing, dimensions::segment_length_nm},
        setup::LayerPurpose,
    },
    persistence::{Documents, decode_documents, encode_documents},
    schematic::Point,
};

const MM: i64 = 1_000_000;
const CIRCLE: &str = "Draw circle on active layer";
const ARC: &str = "Draw arc by center, start and end direction";
/// The two layers named by the feature; every other non-copper purpose shares their path.
const TECHNICAL: [LayerPurpose; 2] = [LayerPurpose::Silkscreen, LayerPurpose::Mechanical];

fn mm(x: i64, y: i64) -> Point {
    Point { x_nm: x * MM, y_nm: y * MM }
}

/// PCB Layout on a two-layer board with a mechanical layer, a 0.1 mm grid and the Draw tab open.
fn board<'a>() -> Harness<'a, PcbApp> {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let revision = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
    let mut setup = json!(h.state().session.project().unwrap().board_setup().unwrap());
    let layers = setup["layers"].as_array_mut().unwrap();
    layers.push(json!({"id":uuid::Uuid::from_u128(1),"name":"Mechanical 1","purpose":"mechanical"}));
    layers.push(json!({"id":uuid::Uuid::from_u128(2),"name":"User 1","purpose":"user"}));
    layers.push(json!({"id":uuid::Uuid::from_u128(3),"name":"Front adhesive","purpose":"adhesive","side":"front"}));
    let revision = h.state().session.revision();
    h.state_mut().run(SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h.state_mut().preferences.units = pcbcraft_chrome::units::Unit::Mm;
    h.state_mut().views.active.camera.set_zoom(1.0);
    h.state_mut().views.active.camera.set_snap_nm(100_000);
    h.state_mut().views.active.camera.center_on(mm(0, 0));
    h.run();
    click(&mut h, "Draw");
    h
}

/// Show the first layer with this purpose and make it active. Some layers start hidden.
fn activate(h: &mut Harness<'_, PcbApp>, purpose: LayerPurpose) -> uuid::Uuid {
    let layers = h.state().session.project().unwrap().boards().next().unwrap().layers();
    let layer = layers.into_iter().find(|layer| layer.purpose == purpose).unwrap().id;
    h.state_mut().views.active.board.set_layer(&layer.to_string(), true, Some(true));
    h.run();
    layer
}

fn drawings(h: &Harness<'_, PcbApp>) -> Vec<Drawing> {
    h.state().session.project().unwrap().boards().next().unwrap().drawings()
}

fn bytes(h: &Harness<'_, PcbApp>) -> Documents {
    encode_documents(h.state().session.snapshot().unwrap()).unwrap()
}

fn screen(h: &Harness<'_, PcbApp>, at: Point) -> egui::Pos2 {
    h.state().views.active.camera.screen(at, h.get_by_label("PCB canvas").rect())
}

fn pick(h: &mut Harness<'_, PcbApp>, at: Point) {
    let at = screen(h, at);
    click_canvas_at(h, at);
}

fn undo(h: &mut Harness<'_, PcbApp>) {
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
}

/// Draw a 5 mm radius circle, or a clockwise quarter arc, around (-5, 5) mm with the mouse.
fn draw(h: &mut Harness<'_, PcbApp>, circle: bool) -> Drawing {
    let existing: Vec<_> = drawings(h).into_iter().map(|d| d.id).collect();
    click(h, if circle { CIRCLE } else { ARC });
    pick(h, mm(-5, 5));
    pick(h, mm(0, 5));
    if !circle {
        pick(h, mm(-5, 10));
    }
    assert_eq!(h.state().message, None);
    drawings(h).into_iter().find(|d| !existing.contains(&d.id)).unwrap()
}

/// Press at `from`, move to `to`, and stop before the release.
fn drag(h: &mut Harness<'_, PcbApp>, from: Point, to: Point) -> egui::Pos2 {
    let (from, to) = (screen(h, from), screen(h, to));
    h.hover_at(from);
    h.run_steps(3);
    h.drag_at(from);
    h.run_steps(2);
    h.hover_at(to);
    h.run();
    to
}

fn painted(h: &Harness<'_, PcbApp>, wanted: &str) -> bool {
    h.output().shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == wanted))
}

/// Each shape is one Undo step with the chosen line width, reopens exactly, and equals the same
/// drawing made by a live MCP client.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn mouse_curves_match_live_commands_and_survive_reopen() {
    let mut h = board();
    let board = h.state().session.project().unwrap().board_target().unwrap().board;
    let width = 500_000;
    h.state_mut().views.active.board.tracks.select_width(width);
    for purpose in TECHNICAL {
        let layer = activate(&mut h, purpose);
        for circle in [true, false] {
            let before = bytes(&h);
            let revision = h.state().session.revision();
            let drawn = draw(&mut h, circle);
            assert_eq!(h.state().session.revision(), revision + 1, "{purpose:?}");
            assert_eq!((drawn.layer, drawn.closed, drawn.stroke_nm), (layer, circle, Some(width)));
            assert_eq!(drawn.points, [mm(0, 5), if circle { mm(-10, 5) } else { mm(-5, 10) }]);
            assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().outline_bounds(), None);

            let saved = bytes(&h);
            let reopened = decode_documents(&saved).unwrap();
            assert_eq!(reopened.boards().next().unwrap().drawings(), drawings(&h));
            assert_eq!(encode_documents(reopened).unwrap(), saved);
            undo(&mut h);
            assert_eq!(bytes(&h), before);

            h.state_mut().run("edit.redo", &json!({}));
            h.run();
            assert_eq!(bytes(&h), saved);
            undo(&mut h);

            let arcs: Vec<_> = (0..if circle { 2 } else { 1 }).map(|edge| json!({"edge":edge,"center":mm(-5, 5),"direction":"clockwise"})).collect();
            let params = json!({"board":board,"layer":layer,"stroke_nm":width,"points":drawn.points,"closed":circle,"arcs":arcs,
                "expected_revision":h.state().session.revision()});
            let ctx = h.ctx.clone();
            let mut editor = crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx };
            let request = json!({"method":"engine.execute","params":{"command":ADD_DRAWING,"params":params}});
            pcbcraft_mcp::live::call_editor(&mut editor, &request).unwrap();
            h.run();
            let live = drawings(&h).pop().unwrap();
            // Select the MCP drawing on its curve, not its chord, in a mirrored board view.
            h.state_mut().views.active.camera.set_mirrored(true);
            h.run();
            pick(&mut h, mm(-2, 9));
            assert_eq!(h.state().views.active.board.drawing.selected, Some(live.id.to_string()));
            h.state_mut().views.active.camera.set_mirrored(false);
            assert_eq!(Drawing { id: drawn.id, ..live }, drawn);
            undo(&mut h);
            assert_eq!(bytes(&h), before);
        }
    }
}

/// A typed size and a rim drag each keep the centre, give the exact radius and undo in one step.
/// The centre grip still moves the shape without changing its size.
#[test]
fn technical_curves_resize_by_value_and_by_rim() {
    let mut h = board();
    let radius = |d: &Drawing| d.points.iter().map(|p| segment_length_nm(*p, d.arcs[0].center)).collect::<Vec<_>>();
    for purpose in TECHNICAL {
        activate(&mut h, purpose);
        for circle in [true, false] {
            let original = draw(&mut h, circle);
            let before = bytes(&h);
            let revision = h.state().session.revision();
            let find = |h: &Harness<'_, PcbApp>| drawings(h).into_iter().find(|d| d.id == original.id).unwrap();

            let field = if circle { "Outline diameter" } else { "Outline radius" };
            click(&mut h, &format!("Edit {field}"));
            h.get_by_label(field).type_text(if circle { "12 mm" } else { "6 mm" });
            h.run();
            h.key_press(Key::Enter);
            h.run();
            let typed = find(&h);
            assert_eq!(h.state().session.revision(), revision + 1, "{:?}", h.state().message);
            assert_eq!((&typed.arcs, radius(&typed)), (&original.arcs, vec![6 * MM; 2]), "{purpose:?}");
            undo(&mut h);
            assert_eq!(bytes(&h), before);

            let revision = h.state().session.revision();
            let end = drag(&mut h, mm(0, 5), mm(2, 5));
            assert!(painted(&h, if circle { "Ø 14 mm" } else { "R 7 mm" }), "{purpose:?}");
            assert_eq!(bytes(&h), before, "nothing is committed before the drop");
            h.drop_at(end);
            h.run();
            let dragged = find(&h);
            assert_eq!(h.state().session.revision(), revision + 1, "{:?}", h.state().message);
            assert_eq!((&dragged.arcs, radius(&dragged)), (&original.arcs, vec![7 * MM; 2]), "{purpose:?}");
            undo(&mut h);
            assert_eq!(bytes(&h), before);

            let end = drag(&mut h, mm(-5, 5), mm(-3, 6));
            h.drop_at(end);
            h.run();
            let moved = find(&h);
            assert_eq!((moved.arcs[0].center, radius(&moved)), (mm(-3, 6), vec![5 * MM; 2]), "{purpose:?}");
            undo(&mut h);
            undo(&mut h);
            assert!(drawings(&h).is_empty());
        }
    }
}

/// A 7 mm spoke at 45 degrees rounds to (4949747, 4949747) nm, which would read
/// back as R 6.999999 mm or Ø 13.999999 mm without correcting the projection.
#[test]
fn diagonal_technical_curves_keep_the_entered_size_after_reopen() {
    let mut h = board();
    let center = mm(0, 0);
    let rim = mm(3, 3);
    for purpose in TECHNICAL {
        activate(&mut h, purpose);
        for circle in [true, false] {
            click(&mut h, if circle { CIRCLE } else { ARC });
            pick(&mut h, center);
            pick(&mut h, rim);
            if !circle {
                pick(&mut h, mm(-3, 3));
            }
            let original = drawings(&h).pop().unwrap();
            assert_eq!(original.points[0], rim);
            let before = bytes(&h);
            let label = if circle { "Ø 14 mm" } else { "R 7 mm" };
            for typed in [true, false] {
                let revision = h.state().session.revision();
                if typed {
                    let field = if circle { "Outline diameter" } else { "Outline radius" };
                    click(&mut h, &format!("Edit {field}"));
                    h.get_by_label(field).type_text(if circle { "14 mm" } else { "7 mm" });
                    h.run();
                    h.key_press(Key::Enter);
                } else {
                    let end = drag(&mut h, rim, mm(7, 0));
                    assert!(painted(&h, label));
                    assert_eq!(bytes(&h), before);
                    h.drop_at(end);
                }
                h.run();
                assert_eq!(h.state().session.revision(), revision + 1, "{:?}", h.state().message);
                assert!(painted(&h, label), "{purpose:?} {label} typed={typed}");
                let reopened = decode_documents(&bytes(&h)).unwrap();
                let saved = reopened.boards().next().unwrap().drawings().pop().unwrap();
                assert_eq!(saved, drawings(&h).pop().unwrap());
                assert_eq!(saved.arcs, original.arcs);
                if circle {
                    let (at, radius) = pcbcraft_engine::board::circular_guide::drawing_geometry(&saved).unwrap();
                    assert_eq!((at, radius), (center, (7 * MM) as f64));
                } else {
                    let arc = saved.single_arc().unwrap();
                    assert_eq!(arc.radius().round() as i64, 7 * MM);
                    assert_eq!(segment_length_nm(center, saved.points[1]), 7 * MM);
                    assert!((arc.sweep() - std::f64::consts::FRAC_PI_2).abs() < 1e-6);
                }
                undo(&mut h);
                assert_eq!(bytes(&h), before);
            }
            undo(&mut h);
            assert!(drawings(&h).is_empty());
        }
    }
}

/// Copper and hidden layers disable both tools, and switching to copper drops an open draft.
#[test]
fn copper_and_hidden_layers_refuse_curves() {
    let mut h = board();
    let disabled = |h: &Harness<'_, PcbApp>, label: &str| h.get_by_label(label).accesskit_node().is_disabled();
    for purpose in [
        LayerPurpose::Outline,
        LayerPurpose::Silkscreen,
        LayerPurpose::Fabrication,
        LayerPurpose::Mechanical,
        LayerPurpose::User,
        LayerPurpose::Mask,
        LayerPurpose::Paste,
        LayerPurpose::Adhesive,
        LayerPurpose::Courtyard,
    ] {
        activate(&mut h, purpose);
        assert_eq!([CIRCLE, ARC].map(|label| disabled(&h, label)), [false; 2], "{purpose:?}");
    }
    activate(&mut h, LayerPurpose::Copper);
    assert_eq!([CIRCLE, ARC].map(|label| disabled(&h, label)), [true; 2]);
    assert!(!disabled(&h, "Draw lines on active layer"));

    let before = bytes(&h);
    let revision = h.state().session.revision();
    for tool in [CIRCLE, ARC] {
        activate(&mut h, LayerPurpose::Silkscreen);
        click(&mut h, tool);
        pick(&mut h, mm(-5, 5));
        assert!(h.state().views.active.board.drawing.source().is_some());
        activate(&mut h, LayerPurpose::Copper);
        let state = &h.state().views.active.board.drawing;
        assert!(state.source().is_none() && state.tool.is_none());
        pick(&mut h, mm(0, 5));
        pick(&mut h, mm(-5, 10));
        assert_eq!((h.state().session.revision(), bytes(&h)), (revision, before.clone()));
    }

    let silkscreen = activate(&mut h, LayerPurpose::Silkscreen).to_string();
    h.state_mut().views.active.board.set_layer(&silkscreen, false, Some(false));
    h.run();
    assert_eq!([CIRCLE, ARC].map(|label| disabled(&h, label)), [true; 2]);
}

/// Escape, an edit made elsewhere and a refused shape leave the project alone and treat the draft
/// on a technical layer exactly as on the Board Outline.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn interrupted_and_refused_curves_match_the_outline_tools() {
    for purpose in [LayerPurpose::Outline, LayerPurpose::Silkscreen, LayerPurpose::Mechanical] {
        for circle in [true, false] {
            let tool = if circle { CIRCLE } else { ARC };
            let mut h = board();
            let layer = activate(&mut h, purpose);
            let before = bytes(&h);
            let start = |h: &mut Harness<'_, PcbApp>, center: Point, rim: Point| {
                click(h, tool);
                pick(h, center);
                if !circle {
                    pick(h, rim);
                }
                assert!(h.state().views.active.board.drawing.source().is_some());
            };

            // Escape drops the draft first and the tool second.
            start(&mut h, mm(-5, 5), mm(0, 5));
            h.key_press(Key::Escape);
            h.run();
            let state = &h.state().views.active.board.drawing;
            assert!(state.source().is_none() && state.tool.is_some(), "{purpose:?} {circle}");
            h.key_press(Key::Escape);
            h.run();
            assert!(h.state().views.active.board.drawing.tool.is_none());
            assert_eq!(bytes(&h), before);

            // Another client's edit makes the draft stale; it is dropped, never rebased.
            start(&mut h, mm(-5, 5), mm(0, 5));
            let revision = h.state().session.revision();
            let line = json!({"layer":layer,"points":[mm(10, 10), mm(12, 10)],"closed":false,"stroke_nm":250_000,"expected_revision":revision});
            let ctx = h.ctx.clone();
            let mut editor = crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx };
            pcbcraft_mcp::live::call_editor(&mut editor, &json!({"method":"engine.execute","params":{"command":ADD_DRAWING,"params":line}})).unwrap();
            h.run();
            assert!(h.state().views.active.board.drawing.source().is_none(), "{purpose:?} {circle}");
            assert_eq!(h.state().session.revision(), revision + 1);
            assert_eq!(drawings(&h).len(), 1);
            assert!(drawings(&h)[0].arcs.is_empty());
            undo(&mut h);
            assert_eq!(bytes(&h), before);
            h.state_mut().views.active.board.drawing.cancel();
            h.run();

            // Board coordinates end at 987.3 mm. The engine refuses the shape and the draft stays.
            h.state_mut().views.active.camera.center_on(mm(980, 0));
            h.run();
            let revision = h.state().session.revision();
            start(&mut h, mm(980, 0), mm(970, 0));
            pick(&mut h, if circle { mm(970, 0) } else { mm(990, 0) });
            assert!(h.state().message.is_some(), "{purpose:?} {circle}");
            assert!(h.state().views.active.board.drawing.source().is_some());
            assert_eq!((h.state().session.revision(), bytes(&h)), (revision, before));
        }
    }
}
