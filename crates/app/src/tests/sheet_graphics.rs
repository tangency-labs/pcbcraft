//! Standalone lines and rectangles: the ribbon tools, canvas picking below electrical objects,
//! dragging and handles, Properties and the Graphics filter all submit the shared commands.
use super::*;
use pcbcraft_engine::{
    PLACE_RESISTOR,
    persistence::encode_documents,
    schematic::{GRID_NM, Point},
    selection::Selection,
    sheet_graphics::{self, LineStyle, Shape},
};

/// A blank schematic with room for the canvas and the Properties card.
fn editor() -> Harness<'static, PcbApp> {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    new_project(&mut h);
    h.state_mut().parts.open = false;
    h.state_mut().browser.open = false;
    h.run();
    h
}

/// A model point in grid units.
fn grid(x: i64, y: i64) -> Point {
    Point { x_nm: x * GRID_NM, y_nm: y * GRID_NM }
}

/// The screen position of a model point in grid units on the current canvas.
fn at(h: &Harness<'_, PcbApp>, x: i64, y: i64) -> egui::Pos2 {
    h.state().views.active.camera.screen(grid(x, y), h.get_by_label("Schematic canvas").rect())
}

/// Draw a rectangle through the shared command, as an agent would.
fn rectangle(h: &mut Harness<'_, PcbApp>, start: Point, end: Point) -> sheet_graphics::SheetGraphic {
    let revision = h.state().session.revision();
    h.state_mut().run(sheet_graphics::ADD, &json!({"shape":{"kind":"rectangle","start":start,"end":end},"expected_revision":revision}));
    h.run();
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    h.state().session.project().unwrap().graphics().last().unwrap().clone()
}

/// Saved bytes, independent of view state.
fn document(h: &Harness<'_, PcbApp>) -> Vec<(String, Vec<u8>)> {
    encode_documents(h.state().session.snapshot().unwrap()).unwrap().into_iter().collect()
}

/// Run an engine or UI command through the live editor dispatcher, as the MCP endpoint does.
#[cfg(not(target_arch = "wasm32"))]
fn command(h: &mut Harness<'_, PcbApp>, id: &str, params: Value) -> Result<Value, String> {
    let ctx = h.ctx.clone();
    let answer = pcbcraft_mcp::live::call_editor(
        &mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx },
        &json!({"method":"engine.execute","params":{"command":id,"params":params}}),
    );
    let live = h.state().live_control.as_ref().unwrap();
    let owner = live.automation_owner(false, live.current());
    h.state_mut().automation.authorize(owner);
    answer.map_err(|error| error.to_string())
}

/// Start live control so named controls are published for `ui.handles` and `ui.click`.
#[cfg(not(target_arch = "wasm32"))]
fn live(h: &mut Harness<'_, PcbApp>) {
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
}

/// The names of the published controls starting with `prefix` that are enabled.
#[cfg(not(target_arch = "wasm32"))]
fn handles(h: &mut Harness<'_, PcbApp>, prefix: &str) -> Vec<String> {
    let found = command(h, "ui.handles", json!({"window":0,"prefix":prefix})).unwrap();
    found["handles"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["enabled"] == true)
        .filter_map(|item| item["name"].as_str().map(str::to_owned))
        .collect()
}

/// Click a named control through live UI automation and wait until the input retires.
#[cfg(not(target_arch = "wasm32"))]
fn live_click(h: &mut Harness<'_, PcbApp>, handle: &str) {
    command(h, "ui.click", json!({"window":0,"target":{"handle":handle}})).unwrap_or_else(|error| panic!("{handle}: {error}"));
    let ctx = h.ctx.clone();
    for _ in 0..32 {
        let mut raw = std::mem::take(h.input_mut());
        h.state_mut().automation_input(&ctx, &mut raw);
        *h.input_mut() = raw;
        h.step();
        let status = command(h, "ui.inspect", Value::Null).unwrap();
        if status["operation"]["state"] != "pending" {
            assert_eq!(status["operation"]["state"], "completed", "{handle}: {status}");
            h.run();
            return;
        }
    }
    panic!("Input did not retire: {handle}");
}

/// The Line and Rectangle ribbon tools are published live targets. Clicks add a line's points
/// and Enter draws it as one undo step; a rectangle is drawn by two corners. Previews edit
/// nothing, a flat rectangle is refused with the engine's reason, and Escape leaves the tool.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn ribbon_tools_draw_a_line_and_a_rectangle_by_clicks() {
    let mut h = editor();
    live(&mut h);
    let tools = handles(&mut h, "toolbar:Place:");
    for name in ["toolbar:Place:Line", "toolbar:Place:Rectangle"] {
        assert!(tools.iter().any(|tool| tool == name), "{tools:?}");
    }
    let revision = h.state().session.revision();
    let before = document(&h);
    live_click(&mut h, "toolbar:Place:Line");
    assert!(matches!(
        h.state().views.active.schematic.tool,
        Some(Tool::Graphic { draft: crate::sheet_graphics::Draft::Draw { kind: crate::sheet_graphics::Kind::Line, .. }, .. })
    ));
    for (x, y) in [(0, 0), (10, 0), (10, 5)] {
        let point = at(&h, x, y);
        click_canvas_at(&mut h, point);
    }
    assert_eq!(document(&h), before, "points and previews must not edit the document");
    h.key_press(Key::Enter);
    h.run();
    let line = h.state().session.project().unwrap().graphics()[0].clone();
    assert_eq!(line.shape, Shape::Line { points: vec![grid(0, 0), grid(10, 0), grid(10, 5)] });
    assert_eq!((line.stroke_width_nm, line.style), (sheet_graphics::DEFAULT_STROKE_NM, LineStyle::Solid));
    assert_eq!(h.state().session.revision(), revision + 1);
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Graphic { .. })), "the tool stays for the next line");

    live_click(&mut h, "toolbar:Place:Rectangle");
    for (x, y) in [(30, 8), (20, 0)] {
        let point = at(&h, x, y);
        click_canvas_at(&mut h, point);
    }
    let project = h.state().session.project().unwrap();
    assert_eq!(project.graphics()[1].shape, Shape::Rectangle { start: grid(20, 0), end: grid(30, 8) });
    assert_eq!(h.state().session.revision(), revision + 2);
    // A rectangle without height is refused with the engine's reason and keeps its first corner.
    for (x, y) in [(40, 0), (50, 0)] {
        let point = at(&h, x, y);
        click_canvas_at(&mut h, point);
    }
    assert_eq!(h.state().message.as_deref(), Some("A rectangle needs a nonzero width and height."));
    assert_eq!(h.state().session.revision(), revision + 2);
    h.key_press(Key::Escape);
    h.run();
    h.key_press(Key::Escape);
    h.run();
    assert!(h.state().views.active.schematic.tool.is_none());

    click(&mut h, "Undo");
    click(&mut h, "Undo");
    assert!(h.state().session.project().unwrap().graphics().is_empty());
    click(&mut h, "Redo");
    assert_eq!(h.state().session.project().unwrap().graphics(), [line]);
}

/// A symbol inside a rectangle keeps its own picking; the rectangle's line selects the drawing,
/// whose Properties publish named fields, edit its corners and width in one step and refuse a
/// degenerate shape.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn symbols_win_over_drawings_and_properties_edit_a_drawing() {
    let mut h = editor();
    h.state_mut().properties_open = true;
    live(&mut h);
    let revision = h.state().session.revision();
    h.state_mut().run(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":revision}));
    let drawing = rectangle(&mut h, grid(-8, -8), grid(8, 8));
    let symbol = h.state().session.project().unwrap().symbols()[0].id();
    let center = at(&h, 0, 0);
    click_canvas_at(&mut h, center);
    assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some(symbol.as_str()));
    let edge = at(&h, -8, 1);
    click_canvas_at(&mut h, edge);
    assert_eq!(h.state().views.active.schematic.selection, Selection::one_graphic(drawing.id));

    let view = h.state().views.active.id().0;
    let scope = format!("properties:{view}:graphic:{}", drawing.id);
    let fields = handles(&mut h, &format!("{scope}:"));
    for field in ["point:0:x", "point:0:y", "point:2:x", "point:2:y", "width", "style"] {
        assert!(fields.contains(&format!("{scope}:{field}")), "{scope}:{field} in {fields:?}");
    }
    let before = document(&h);
    let revision = h.state().session.revision();
    h.get_by_role_and_label(egui::Role::TextInput, "Width").click();
    h.run();
    clear_name(&mut h);
    h.get_by_role_and_label(egui::Role::TextInput, "Width").type_text("0.5 mm");
    h.run();
    h.get_by_role_and_label(egui::Role::TextInput, "Y2").click();
    h.run();
    clear_name(&mut h);
    h.get_by_role_and_label(egui::Role::TextInput, "Y2").type_text("-20.32 mm");
    h.run();
    click(&mut h, "Apply changes");
    let edited = h.state().session.project().unwrap().graphics()[0].clone();
    assert_eq!(edited.stroke_width_nm, 500_000);
    // The corners are stored top-left first whichever way round they were entered.
    assert_eq!(edited.shape, Shape::Rectangle { start: grid(-8, -16), end: grid(8, -8) });
    assert_eq!(h.state().session.revision(), revision + 1);
    let edited_document = document(&h);
    assert_ne!(edited_document, before);
    h.get_by_role_and_label(egui::Role::TextInput, "Y2").click();
    h.run();
    clear_name(&mut h);
    h.get_by_role_and_label(egui::Role::TextInput, "Y2").type_text("-20.32 mm");
    h.run();
    h.get_by_role_and_label(egui::Role::TextInput, "Y1").click();
    h.run();
    clear_name(&mut h);
    h.get_by_role_and_label(egui::Role::TextInput, "Y1").type_text("-20.32 mm");
    h.run();
    click(&mut h, "Apply changes");
    h.get_by_label("A rectangle needs a nonzero width and height.");
    assert_eq!(document(&h), edited_document, "a refused edit changes nothing");
    live_click(&mut h, &format!("{scope}:reset"));
    live_click(&mut h, &format!("{scope}:style"));
    live_click(&mut h, &format!("{scope}:style:dashed"));
    live_click(&mut h, &format!("{scope}:apply"));
    let dashed = h.state().session.project().unwrap().graphics()[0].clone();
    assert_eq!((dashed.style, dashed.shape), (LineStyle::Dashed, edited.shape));
    assert_eq!(h.state().session.revision(), revision + 2);
}

/// A drag on a drawing's line moves it alone; a drag on a handle of the selected drawing
/// reshapes it. With Graphics off, clicks and boxes skip drawings and say so, and a drawing
/// selection is cleared. Delete removes the selected drawing.
#[test]
fn drawings_drag_reshape_and_follow_the_graphics_filter() {
    let mut h = editor();
    h.state_mut().views.active.filters_open = true;
    h.run();
    let drawing = rectangle(&mut h, grid(0, 0), grid(10, 6));
    let drag = |h: &mut Harness<'_, PcbApp>, from: egui::Pos2, to: egui::Pos2| {
        h.drag_at(from);
        h.run();
        h.hover_at(to);
        h.run();
        h.drop_at(to);
        h.run();
    };
    let (from, to) = (at(&h, 5, 0), at(&h, 7, 2));
    drag(&mut h, from, to);
    let moved = h.state().session.project().unwrap().graphics()[0].clone();
    assert_eq!(moved.shape, Shape::Rectangle { start: grid(2, 2), end: grid(12, 8) });
    assert_eq!(h.state().views.active.schematic.selection, Selection::one_graphic(drawing.id));
    let (corner, to) = (at(&h, 12, 8), at(&h, 14, 4));
    drag(&mut h, corner, to);
    assert_eq!(h.state().session.project().unwrap().graphics()[0].shape, Shape::Rectangle { start: grid(2, 2), end: grid(14, 4) });

    let before = document(&h);
    let id = h.state().views.active.id();
    h.state_mut().set_selection_filters(id, &json!({"graphics":false})).unwrap();
    assert!(h.state().views.active.schematic.selection.is_empty());
    let edge = at(&h, 8, 2);
    click_canvas_at(&mut h, edge);
    assert!(h.state().views.active.schematic.selection.is_empty());
    assert_eq!(h.state().views.active.schematic.filter_hint.as_deref(), Some("Selection filters exclude graphics"));
    let (start, end) = (at(&h, -2, -2), at(&h, 20, 10));
    drag(&mut h, start, end);
    assert!(h.state().views.active.schematic.selection.is_empty());
    assert_eq!(h.state().views.active.schematic.filter_hint.as_deref(), Some("Selection filters exclude graphics"));
    click(&mut h, "Select graphics");
    assert!(h.state().views.active.filters.graphics);
    drag(&mut h, start, end);
    assert_eq!(h.state().views.active.schematic.selection, Selection::one_graphic(drawing.id));
    assert_eq!(document(&h), before, "filters and selection edit nothing");
    h.hover_at(edge);
    h.run();
    h.key_press(Key::Delete);
    h.run();
    assert!(h.state().session.project().unwrap().graphics().is_empty());
}

/// A handle of the selected drawing that lies over a symbol body yields to the symbol: the drag
/// moves the symbol and leaves the drawing unchanged.
#[test]
fn a_symbol_under_a_drawing_handle_keeps_its_drag() {
    let mut h = editor();
    let revision = h.state().session.revision();
    h.state_mut().run(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":revision}));
    let drawing = rectangle(&mut h, grid(0, 0), grid(10, 6));
    h.state_mut().select(Selection::one_graphic(drawing.id));
    h.run();
    let symbol = h.state().session.project().unwrap().symbols()[0].clone();
    let (from, to) = (at(&h, 0, 0), at(&h, -4, -4));
    h.drag_at(from);
    h.run();
    h.hover_at(to);
    h.run();
    h.drop_at(to);
    h.run();
    let project = h.state().session.project().unwrap();
    assert_eq!(project.graphics()[0].shape, drawing.shape, "the drawing must not be reshaped");
    assert_ne!(project.symbols()[0].position, symbol.position, "the symbol takes the drag");
}

/// An unapplied drawing edit is dropped when another inspector takes the card, so reselecting
/// the drawing shows its stored properties rather than the old draft.
#[test]
fn a_drawing_draft_is_dropped_when_a_note_is_selected() {
    let mut h = editor();
    h.state_mut().properties_open = true;
    let drawing = rectangle(&mut h, grid(0, 0), grid(10, 6));
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::sheet_text::ADD, &json!({"text":"Note","x_nm":0,"y_nm":20 * GRID_NM,"expected_revision":revision}));
    h.run();
    let note = h.state().session.project().unwrap().texts()[0].id;
    h.state_mut().select(Selection::one_graphic(drawing.id));
    h.run();
    h.get_by_role_and_label(egui::Role::TextInput, "Width").click();
    h.run();
    clear_name(&mut h);
    h.get_by_role_and_label(egui::Role::TextInput, "Width").type_text("0.5 mm");
    h.run();
    assert!(h.query_by_label("Apply changes").is_some(), "the edit is pending");
    h.state_mut().select(Selection::one_text(note));
    h.run();
    assert!(h.state().views.active.schematic.properties.graphic_draft.is_none());
    h.state_mut().select(Selection::one_graphic(drawing.id));
    h.run();
    assert!(h.query_by_label("Apply changes").is_none(), "the old draft must not return");
}

/// The draft is also dropped when the selection moves while Properties is hidden, so reopening
/// it on the same drawing at the same revision shows no old edit.
#[test]
fn a_drawing_draft_is_dropped_while_properties_is_hidden() {
    let mut h = editor();
    h.state_mut().properties_open = true;
    let drawing = rectangle(&mut h, grid(0, 0), grid(10, 6));
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::sheet_text::ADD, &json!({"text":"Note","x_nm":0,"y_nm":20 * GRID_NM,"expected_revision":revision}));
    h.run();
    let note = h.state().session.project().unwrap().texts()[0].id;
    h.state_mut().select(Selection::one_graphic(drawing.id));
    h.run();
    h.get_by_role_and_label(egui::Role::TextInput, "Width").click();
    h.run();
    clear_name(&mut h);
    h.get_by_role_and_label(egui::Role::TextInput, "Width").type_text("0.5 mm");
    h.run();
    assert!(h.query_by_label("Apply changes").is_some(), "the edit is pending");
    h.state_mut().properties_open = false;
    h.run();
    assert!(h.state().views.active.has_pending_input(&h.state().session));
    h.state_mut().select(Selection::one_text(note));
    h.run();
    assert!(!h.state().views.active.has_pending_input(&h.state().session));
    h.state_mut().select(Selection::one_graphic(drawing.id));
    assert!(!h.state().views.active.has_pending_input(&h.state().session));
    h.run();
    h.state_mut().properties_open = true;
    h.run();
    assert!(h.query_by_label("Apply changes").is_none(), "the old draft must not return");
}

/// Selecting another drawing and back while Properties is hidden drops the first drawing's
/// draft: only the drawing that stays selected keeps one.
#[test]
fn a_drawing_draft_is_dropped_when_another_drawing_is_selected_while_hidden() {
    let mut h = editor();
    h.state_mut().properties_open = true;
    let first = rectangle(&mut h, grid(0, 0), grid(10, 6));
    let second = rectangle(&mut h, grid(20, 0), grid(30, 6));
    h.state_mut().select(Selection::one_graphic(first.id));
    h.run();
    h.get_by_role_and_label(egui::Role::TextInput, "Width").click();
    h.run();
    clear_name(&mut h);
    h.get_by_role_and_label(egui::Role::TextInput, "Width").type_text("0.5 mm");
    h.run();
    assert!(h.query_by_label("Apply changes").is_some(), "the edit is pending");
    h.state_mut().properties_open = false;
    h.run();
    h.state_mut().select(Selection::one_graphic(second.id));
    h.run();
    assert!(h.state().views.active.schematic.properties.graphic_draft.is_none());
    h.state_mut().select(Selection::one_graphic(first.id));
    h.run();
    h.state_mut().properties_open = true;
    h.run();
    assert!(h.query_by_label("Apply changes").is_none(), "the old draft must not return");
}

/// The draft is also dropped while the Net Inspector holds the card.
#[test]
fn a_drawing_draft_is_dropped_while_the_net_inspector_is_open() {
    let mut h = editor();
    h.state_mut().properties_open = true;
    let drawing = rectangle(&mut h, grid(0, 0), grid(10, 6));
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::sheet_text::ADD, &json!({"text":"Note","x_nm":0,"y_nm":20 * GRID_NM,"expected_revision":revision}));
    h.run();
    let note = h.state().session.project().unwrap().texts()[0].id;
    h.state_mut().select(Selection::one_graphic(drawing.id));
    h.run();
    h.get_by_role_and_label(egui::Role::TextInput, "Width").click();
    h.run();
    clear_name(&mut h);
    h.get_by_role_and_label(egui::Role::TextInput, "Width").type_text("0.5 mm");
    h.run();
    assert!(h.query_by_label("Apply changes").is_some(), "the edit is pending");
    h.state_mut().net_inspector.open = true;
    h.run();
    h.state_mut().select(Selection::one_text(note));
    h.run();
    assert!(h.state().views.active.schematic.properties.graphic_draft.is_none());
    h.state_mut().select(Selection::one_graphic(drawing.id));
    h.run();
    h.state_mut().net_inspector.open = false;
    h.run();
    assert!(h.query_by_label("Apply changes").is_none(), "the old draft must not return");
}

/// A line refused at the sheet's drawing limit keeps every clicked point: Enter retries without
/// losing a point, and Esc drops the refused line before a second Esc leaves the tool.
#[test]
fn a_refused_line_keeps_its_points() {
    let mut h = editor();
    for _ in 0..sheet_graphics::MAX_GRAPHICS {
        let revision = h.state().session.revision();
        h.state_mut().run(sheet_graphics::ADD, &json!({"shape":{"kind":"line","points":[grid(0, 20), grid(1, 20)]},"expected_revision":revision}));
    }
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    h.run();
    h.state_mut().begin_graphic(crate::sheet_graphics::Kind::Line);
    h.run();
    for (x, y) in [(0, 0), (10, 0), (10, 5)] {
        let point = at(&h, x, y);
        click_canvas_at(&mut h, point);
    }
    let revision = h.state().session.revision();
    let drawn = |h: &Harness<'_, PcbApp>| match &h.state().views.active.schematic.tool {
        Some(Tool::Graphic { draft: crate::sheet_graphics::Draft::Draw { points, .. }, .. }) => points.clone(),
        other => panic!("unexpected tool {other:?}"),
    };
    for _ in 0..2 {
        h.key_press(Key::Enter);
        h.run();
        assert!(h.state().message.is_some(), "the limit refuses the line");
        assert_eq!(drawn(&h), [grid(0, 0), grid(10, 0), grid(10, 5)]);
        assert_eq!(h.state().session.revision(), revision);
    }
    h.key_press(Key::Escape);
    h.run();
    assert!(drawn(&h).is_empty());
    h.key_press(Key::Escape);
    h.run();
    assert!(h.state().views.active.schematic.tool.is_none());
}
