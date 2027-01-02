//! Symbol body resize drags move the pins attached to the sides that move (#1047).
use super::*;

type Harness = egui_kittest::Harness<'static, crate::PcbApp>;

/// Object IDs of the fixture: the body, its three left pins, the right pin and the top pin.
struct Fixture {
    id: u64,
    body: u64,
    left: [u64; 3],
    right: u64,
    top: u64,
}

/// A pin of the given number at `at` with a 2.54 mm lead pointing `orientation`.
fn pin(number: &str, at: Point, orientation: pcbcraft_engine::schematic::PinOrientation) -> Primitive {
    Primitive::Pin {
        number: number.into(),
        name: None,
        electrical_type: ElectricalType::Passive,
        alternates: Vec::new(),
        internal_pull: None,
        pull_resistance_range: None,
        at,
        appearance: Some(pcbcraft_engine::schematic::PinAppearance { orientation, ..Default::default() }),
    }
}

/// A new symbol whose body spans ±5.08 mm vertically, with three left pins, the default right
/// pin and one top pin, all ending on the body; the body is selected.
fn fixture() -> (Harness, Fixture) {
    use pcbcraft_engine::schematic::PinOrientation;
    const S: i64 = 2_540_000;
    let p = |x_nm, y_nm| Point { x_nm, y_nm };
    let mut app = crate::PcbApp::default();
    app.new_library_item(Kind::Symbol);
    let id = app.library_editors.active.unwrap();
    let doc = app.library_editors.documents.get_mut(&id).unwrap();
    let body = *doc.session.snapshot().objects.iter().find(|(_, p)| shape_handles::handles(p).len() == 8).unwrap().0;
    let (left0, right) = (1, 3);
    let session = &mut doc.session;
    session.execute(session.revision(), Action::ResizeRectangle { object: body, min: p(-S, -2 * S), max: p(S, 2 * S), shape_only: true }).unwrap();
    for primitive in
        [pin("3", p(-2 * S, -S), PinOrientation::Right), pin("4", p(-2 * S, S), PinOrientation::Right), pin("5", p(0, -3 * S), PinOrientation::Down)]
    {
        session.execute(session.revision(), Action::Insert { primitive }).unwrap();
    }
    let ids: Vec<u64> = session.snapshot().objects.keys().copied().collect();
    let (left1, left2, top) = (ids[ids.len() - 3], ids[ids.len() - 2], ids[ids.len() - 1]);
    doc.select(Some(body)).unwrap();
    let mut h =
        egui_kittest::Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut crate::PcbApp| app.frame(ui), app);
    h.run();
    (h, Fixture { id, body, left: [left0, left1, left2], right, top })
}

/// The anchor of every object, keyed by ID.
fn anchors(h: &Harness, id: u64) -> BTreeMap<u64, Point> {
    h.state().library_editors.documents[&id].session.snapshot().objects.iter().map(|(id, p)| (*id, p.anchor())).collect()
}

/// Drag handle `index` of the body by `steps` snap steps in X and Y while `modifiers` are held.
/// The modifiers are let go in the same input batch as the release, so the edit must follow the
/// release event's own modifiers rather than the frame's final state.
fn drag_handle(h: &mut Harness, f: &Fixture, index: usize, steps: (i64, i64), modifiers: egui::Modifiers) -> i64 {
    use egui_kittest::kittest::Queryable;
    let area = h.get_by_label("Library canvas").rect();
    let (from, to, step) = {
        let doc = &h.state().library_editors.documents[&f.id];
        let handle = shape_handles::handles(&doc.session.snapshot().objects[&f.body])[index].1;
        let step = doc.camera.snap_nm();
        let target = Point { x_nm: handle.x_nm + steps.0 * step, y_nm: handle.y_nm + steps.1 * step };
        (doc.camera.screen(handle, area), doc.camera.screen(target, area), step)
    };
    h.event(egui::Event::ModifiersChanged(modifiers));
    h.hover_at(from);
    h.run();
    h.event(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers });
    h.run();
    h.hover_at(to);
    h.run();
    h.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers });
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    h.run();
    step
}

/// Dragging the left side moves the three left pins with it, leaves the right and top pins,
/// and one Undo restores the body and every pin.
#[test]
fn left_side_drag_moves_left_pins_in_one_undo_step() {
    let (mut h, f) = fixture();
    let before = anchors(&h, f.id);
    let revision = h.state().library_editors.documents[&f.id].session.revision();
    // Handle 7 is the left edge midpoint.
    let step = drag_handle(&mut h, &f, 7, (-2, 0), egui::Modifiers::NONE);
    let after = anchors(&h, f.id);
    assert_eq!(h.state().library_editors.documents[&f.id].session.revision(), revision + 1, "one transaction");
    for pin in f.left {
        assert_eq!(after[&pin], Point { x_nm: before[&pin].x_nm - 2 * step, ..before[&pin] }, "left pin {pin} follows");
    }
    assert_eq!(after[&f.right], before[&f.right]);
    assert_eq!(after[&f.top], before[&f.top]);
    crate::tests::click(&mut h, "Undo Library Edit");
    assert_eq!(anchors(&h, f.id), before);
}

/// Dragging the top-left corner moves the pins of both the left and the top side.
#[test]
fn corner_drag_moves_pins_of_both_sides() {
    let (mut h, f) = fixture();
    let before = anchors(&h, f.id);
    // Handle 0 is the minimum (top-left) corner.
    let step = drag_handle(&mut h, &f, 0, (-1, -1), egui::Modifiers::NONE);
    let after = anchors(&h, f.id);
    for pin in f.left {
        assert_eq!(after[&pin], Point { x_nm: before[&pin].x_nm - step, ..before[&pin] }, "left pin {pin} follows");
    }
    assert_eq!(after[&f.top], Point { y_nm: before[&f.top].y_nm - step, ..before[&f.top] });
    assert_eq!(after[&f.right], before[&f.right]);
}

/// Holding Alt resizes the body alone, as before: no pin moves, even though Alt is let go in
/// the same batch as the release.
#[test]
fn alt_drag_resizes_only_the_shape() {
    let (mut h, f) = fixture();
    let before = anchors(&h, f.id);
    drag_handle(&mut h, &f, 7, (-2, 0), egui::Modifiers::ALT);
    let after = anchors(&h, f.id);
    assert_ne!(after[&f.body], before[&f.body], "the body is resized");
    for pin in f.left.into_iter().chain([f.right, f.top]) {
        assert_eq!(after[&pin], before[&pin], "pin {pin} stays");
    }
}

/// Every vertex of the line and path shapes painted in the last frame, where pin leads and body
/// edges are drawn. Circles are left out: the canvas grid paints a dot at every snap point, so
/// any grid point would otherwise count as painted.
fn painted_points(h: &Harness) -> Vec<egui::Pos2> {
    fn walk(shape: &egui::Shape, out: &mut Vec<egui::Pos2>) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| walk(shape, out)),
            egui::Shape::LineSegment { points, .. } => out.extend(points),
            egui::Shape::Path(path) => out.extend(&path.points),
            _ => {}
        }
    }
    let mut out = Vec::new();
    h.output().shapes.iter().for_each(|clipped| walk(&clipped.shape, &mut out));
    out
}

/// While the left side is dragged, the preview already paints the left pins at their new place
/// and no longer at the old one, before anything is committed.
#[test]
fn drag_preview_moves_attached_pins() {
    use egui_kittest::kittest::Queryable;
    let (mut h, f) = fixture();
    let area = h.get_by_label("Library canvas").rect();
    let revision = h.state().library_editors.documents[&f.id].session.revision();
    let (from, to, old, new) = {
        let doc = &h.state().library_editors.documents[&f.id];
        let item = doc.session.snapshot();
        let handle = shape_handles::handles(&item.objects[&f.body])[7].1;
        // Three steps, not a multiple of the 2.54 mm lead: with the 1.27 mm symbol grid, a
        // 2.54 mm shift would leave the moved lead's inner end on the old connection point.
        let shift = 3 * doc.camera.snap_nm();
        let target = Point { x_nm: handle.x_nm - shift, ..handle };
        // The connection end of the upper left pin, which no other object touches.
        let pin = item.objects[&f.left[1]].anchor();
        let moved = Point { x_nm: pin.x_nm - shift, ..pin };
        (doc.camera.screen(handle, area), doc.camera.screen(target, area), doc.camera.screen(pin, area), doc.camera.screen(moved, area))
    };
    let near = |points: &[egui::Pos2], at: egui::Pos2| points.iter().any(|p| p.distance(at) < 1.0);
    assert!(near(&painted_points(&h), old), "the pin is painted before the drag");
    h.hover_at(from);
    h.run();
    h.event(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.run();
    h.hover_at(to);
    h.run();
    assert!(matches!(h.state().library_editors.documents[&f.id].tool, Tool::ResizeShape { .. }));
    assert_eq!(h.state().library_editors.documents[&f.id].session.revision(), revision, "nothing is committed while dragging");
    let points = painted_points(&h);
    assert!(near(&points, new), "the moved pin is previewed");
    assert!(!near(&points, old), "the pin is no longer painted at its old place");
    h.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.run();
}
