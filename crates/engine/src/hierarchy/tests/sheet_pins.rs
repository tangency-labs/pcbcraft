//! Moving a parent sheet pin along its sheet symbol's outline.

use super::*;

const G: i64 = schematic::GRID_NM;

/// A parent sheet holding one default 16 x 10 grid sheet symbol at the origin. The child has
/// `IN` (automatic, left edge at 4 grid) and `OUT` (automatic, right edge at 4 grid); a wire
/// runs from `OUT` to a free point at (28, 4) grid.
struct Fixture {
    s: Session,
    parent: SheetTarget,
    child: SheetTarget,
    block: String,
    input: u64,
    output: u64,
}

fn fixture() -> Fixture {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let parent = s.project().unwrap().sheet_target();
    apply(&mut s, CREATE_CHILD, json!({"name":"Child","x_nm":0,"y_nm":0}));
    let child = s.project().unwrap().sheets().nth(1).unwrap().target;
    apply(&mut s, ADD_LABEL, json!({"sheet":child.id(),"name":"IN","direction":"input","x_nm":0,"y_nm":0}));
    apply(&mut s, ADD_LABEL, json!({"sheet":child.id(),"name":"OUT","direction":"output","x_nm":0,"y_nm":G}));
    let labels = s.project().unwrap().for_sheet(child).unwrap().labels.clone();
    let (input, output) = (labels[0].id, labels[1].id);
    let block = format!("sheet-symbol-{}", s.project().unwrap().sheet_symbols()[0].id);
    let end = WireEndpoint::SheetPin(output);
    apply(&mut s, DRAW_WIRE, json!({"sheet":parent.id(),"from":end.inspect(),"to":{"x_nm":28*G,"y_nm":4*G},"bends":[],"auto_heal":false}));
    Fixture { s, parent, child, block, input, output }
}

impl Fixture {
    /// Submit the shared command at the current revision.
    fn move_pin(&mut self, pin: u64, x: i64, y: i64) -> Result<(), CommandError> {
        let params =
            json!({"sheet":self.parent.id(),"id":self.block,"pin":format!("label-{pin}"),"x_nm":x,"y_nm":y,"expected_revision":self.s.revision()});
        self.s.apply(MOVE_SHEET_PIN, &params).map(|_| ())
    }

    /// The parent-side position and edge of one pin, as the canvas and wires see it.
    fn pin(&self, pin: u64) -> (Point, PinEdge) {
        let p = self.s.project().unwrap().for_sheet(self.parent).unwrap();
        let block = p.sheet_symbols()[0].clone();
        let found = p.sheet_pins(&block).find(|candidate| candidate.label.id == pin).map(|candidate| (candidate.at, candidate.edge));
        found.unwrap()
    }

    fn parent_projection(&self) -> Project {
        self.s.project().unwrap().for_sheet(self.parent).unwrap()
    }
}

fn at(x: i64, y: i64) -> Point {
    Point { x_nm: x, y_nm: y }
}

/// A pin slides along its edge, jumps to each other edge and snaps to the grid. Each move is
/// one undo step.
#[test]
fn a_sheet_pin_moves_along_and_between_edges_on_the_grid() {
    let mut f = fixture();
    assert_eq!(f.pin(f.input), (at(0, 4 * G), PinEdge::Left));
    for (request, expected, edge) in [
        (at(0, 7 * G + 4 * G / 10), at(0, 7 * G), PinEdge::Left),
        (at(5 * G, 0), at(5 * G, 0), PinEdge::Top),
        (at(6 * G + 3 * G / 10, 10 * G + 2 * G / 10), at(6 * G, 10 * G), PinEdge::Bottom),
        (at(16 * G - 2 * G / 10, 8 * G), at(16 * G, 8 * G), PinEdge::Right),
    ] {
        let before = f.s.snapshot().unwrap();
        let previous = f.pin(f.input);
        f.move_pin(f.input, request.x_nm, request.y_nm).unwrap();
        assert_eq!(f.pin(f.input), (expected, edge), "{request:?}");
        f.s.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
        assert_eq!(f.pin(f.input), previous);
        f.s.apply("edit.redo", &Value::Null).unwrap();
        assert_eq!(f.pin(f.input), (expected, edge));
    }
    // Requesting the current position is a no-op: no revision, no history step.
    let revision = f.s.revision();
    f.move_pin(f.input, 16 * G, 8 * G).unwrap();
    assert_eq!(f.s.revision(), revision);
}

/// Points off the outline, corners, an occupied point, unknown IDs and stale revisions are
/// refused without changing the snapshot.
#[test]
fn sheet_pin_moves_refuse_invalid_targets_atomically() {
    let mut f = fixture();
    let before = f.s.snapshot().unwrap();
    for (x, y) in
        [(5 * G, 5 * G), (0, 0), (16 * G, 10 * G), (-3 * G, 4 * G), (0, 30 * G), (16 * G, 4 * G), (i64::MIN, i64::MIN), (i64::MAX, i64::MIN)]
    {
        assert!(f.move_pin(f.input, x, y).is_err(), "({x}, {y})");
        assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
    }
    let occupied = f.move_pin(f.input, 16 * G, 4 * G).unwrap_err();
    assert!(occupied.to_string().contains("another sheet pin"), "{occupied}");
    let off = f.move_pin(f.input, 5 * G, 5 * G).unwrap_err();
    assert!(off.to_string().contains("outline"), "{off}");
    assert!(f.move_pin(999, 0, 6 * G).is_err());
    let foreign = json!({"sheet":f.parent.id(),"id":"sheet-symbol-999","pin":format!("label-{}",f.input),"x_nm":0,"y_nm":6*G,"expected_revision":f.s.revision()});
    assert!(f.s.apply(MOVE_SHEET_PIN, &foreign).is_err());
    let stale = json!({"sheet":f.parent.id(),"id":f.block,"pin":format!("label-{}",f.input),"x_nm":0,"y_nm":6*G,"expected_revision":0});
    assert!(f.s.apply(MOVE_SHEET_PIN, &stale).is_err());
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
}

/// An attached wire keeps its sheet-pin endpoint and stretches to the new position; the project
/// netlist is the same before and after, and Undo/Redo restore each state in one step.
#[test]
fn an_attached_wire_follows_a_moved_sheet_pin() {
    let mut f = fixture();
    let before = f.s.snapshot().unwrap();
    let end = WireEndpoint::SheetPin(f.output);
    f.move_pin(f.output, 10 * G, 10 * G).unwrap();
    let moved = f.parent_projection();
    assert_eq!(moved.wires()[0].endpoints()[0], end);
    let path = moved.wire_path(&moved.wires()[0]);
    assert_eq!(path.first(), Some(&at(10 * G, 10 * G)));
    assert_eq!(path.last(), Some(&at(28 * G, 4 * G)));
    assert!(path.windows(2).all(|leg| leg[0].x_nm == leg[1].x_nm || leg[0].y_nm == leg[1].y_nm), "{path:?}");
    assert_eq!(moved.electrical_connectivity().nets, before.electrical_connectivity().nets);
    f.s.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
    f.s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(f.parent_projection().endpoint_position(end), Some(at(10 * G, 10 * G)));
}

/// A child sheet with a moved pin and a bus keeps the explicit `parent_pin` in sheet/15, reopens
/// unchanged, and returns to its sheet/11 bytes once the bus is deleted.
#[test]
fn a_bus_on_a_sheet_with_a_moved_pin_saves_in_the_bus_format() {
    let mut f = fixture();
    let child_path = format!("sheets/{}.json", f.child.id());
    f.move_pin(f.input, 5 * G, 0).unwrap();
    let pinned = persistence::encode_documents(f.s.snapshot().unwrap()).unwrap();
    let params = json!({"sheet":f.child.id(),"points":[at(40 * G, 40 * G), at(60 * G, 40 * G)],"expected_revision":f.s.revision()});
    f.s.apply(crate::buses::DRAW, &params).unwrap();
    let docs = persistence::encode_documents(f.s.snapshot().unwrap()).unwrap();
    let child: Value = serde_json::from_slice(&docs[&child_path]).unwrap();
    assert_eq!(child["format"], "pcbcraft-sheet/15");
    assert_eq!(child["labels"][0]["parent_pin"], json!({"edge":"top","offset_nm":5*G}));
    assert_eq!(persistence::encode_documents(persistence::decode_documents(&docs).unwrap()).unwrap(), docs);
    let id = f.s.snapshot().unwrap().for_sheet(f.child).unwrap().buses()[0].object_id();
    f.s.apply(crate::buses::DELETE, &json!({"sheet":f.child.id(),"id":id,"expected_revision":f.s.revision()})).unwrap();
    assert_eq!(persistence::encode_documents(f.s.snapshot().unwrap()).unwrap()[&child_path], pinned[&child_path]);
}

/// A moved pin is an explicit `parent_pin` on the child label, saved in sheet/11 and reopened
/// unchanged. A project without moved pins keeps its exact sheet/10 bytes.
#[test]
fn moved_sheet_pins_save_and_reopen_while_unmoved_projects_keep_their_bytes() {
    let mut f = fixture();
    let child_path = format!("sheets/{}.json", f.child.id());
    let original = persistence::encode_documents(f.s.snapshot().unwrap()).unwrap();
    assert!(String::from_utf8(original[&child_path].clone()).unwrap().contains(persistence::CURRENT_SHEET_FORMAT));
    assert_eq!(original, persistence::encode_documents(persistence::decode_documents(&original).unwrap()).unwrap());
    f.move_pin(f.input, 5 * G, 0).unwrap();
    let docs = persistence::encode_documents(f.s.snapshot().unwrap()).unwrap();
    let child: Value = serde_json::from_slice(&docs[&child_path]).unwrap();
    assert_eq!(child["format"], "pcbcraft-sheet/11");
    assert_eq!(child["labels"][0]["parent_pin"], json!({"edge":"top","offset_nm":5*G}));
    let changed: Vec<_> = original.iter().filter(|(path, bytes)| docs.get(*path) != Some(*bytes)).map(|(path, _)| path.clone()).collect();
    assert_eq!(changed, vec![child_path.clone()]);
    let reopened = persistence::decode_documents(&docs).unwrap();
    assert_eq!(persistence::encode_documents(reopened.clone()).unwrap(), docs);
    let parent = reopened.for_sheet(f.parent).unwrap();
    assert_eq!(parent.endpoint_position(WireEndpoint::SheetPin(f.input)), Some(at(5 * G, 0)));
    f.s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(persistence::encode_documents(f.s.snapshot().unwrap()).unwrap(), original);
}

/// Renaming, redirecting and removing labels never moves an explicit pin, and a new automatic
/// pin takes a free slot instead of the explicit pin's point.
#[test]
fn label_edits_keep_explicit_pins_and_automatic_pins_avoid_them() {
    let mut f = fixture();
    // 6 grid is the automatic position of the second left-edge slot.
    f.move_pin(f.input, 0, 6 * G).unwrap();
    let child = f.child.id();
    apply(&mut f.s, ADD_LABEL, json!({"sheet":child,"name":"IN2","direction":"input","x_nm":0,"y_nm":2*G}));
    let added = f.s.project().unwrap().for_sheet(f.child).unwrap().labels[2].id;
    assert_eq!(f.pin(added), (at(0, 8 * G), PinEdge::Left));
    let id = format!("label-{}", f.input);
    apply(&mut f.s, EDIT_LABEL, json!({"sheet":child,"id":id,"name":"RENAMED","direction":"input","x_nm":0,"y_nm":0}));
    assert_eq!(f.pin(f.input), (at(0, 6 * G), PinEdge::Left));
    apply(&mut f.s, EDIT_LABEL, json!({"sheet":child,"id":id,"name":"RENAMED","direction":"output","x_nm":0,"y_nm":0}));
    assert_eq!(f.pin(f.input), (at(0, 6 * G), PinEdge::Left));
    for removed in [added, f.output] {
        apply(&mut f.s, DELETE_LABEL, json!({"sheet":child,"id":format!("label-{removed}")}));
        assert_eq!(f.pin(f.input), (at(0, 6 * G), PinEdge::Left));
    }
}

/// An explicit pin travels with its sheet symbol and keeps its edge and offset on resize;
/// a resize that would cut through it is refused.
#[test]
fn explicit_pins_follow_sheet_moves_and_resizes() {
    let mut f = fixture();
    f.move_pin(f.input, 12 * G, 0).unwrap();
    let parent = f.parent.id();
    apply(&mut f.s, MOVE_SHEET, json!({"sheet":parent,"id":f.block,"x_nm":10*G,"y_nm":5*G}));
    assert_eq!(f.pin(f.input), (at(22 * G, 5 * G), PinEdge::Top));
    let resize = |width: i64| json!({"sheet":parent,"id":f.block,"x_nm":10*G,"y_nm":5*G,"width_nm":width,"height_nm":14*G});
    let mut narrow = resize(10 * G);
    narrow["expected_revision"] = json!(f.s.revision());
    assert!(f.s.apply(RESIZE_SHEET, &narrow).is_err());
    apply(&mut f.s, RESIZE_SHEET, resize(20 * G));
    assert_eq!(f.pin(f.input), (at(22 * G, 5 * G), PinEdge::Top));
    assert_eq!(f.pin(f.output), (at(30 * G, 9 * G), PinEdge::Right));
}

/// A resize keeps a grid step between each moved pin and the corner past it, so it never
/// leaves a pin where `schematic.move_sheet_pin` refuses to put one.
#[test]
fn a_resize_never_pushes_a_moved_pin_onto_a_corner() {
    let mut f = fixture();
    f.move_pin(f.input, 12 * G, 0).unwrap();
    f.move_pin(f.output, 16 * G, 9 * G).unwrap();
    let p = f.parent_projection();
    assert_eq!(p.sheet_symbol_resize_min(&p.sheet_symbols()[0]), at(13 * G, 10 * G));
    let parent = f.parent.id();
    for (width, height) in [(12 * G, 10 * G), (16 * G, 9 * G)] {
        let params = json!({"sheet":parent,"id":f.block,"x_nm":0,"y_nm":0,"width_nm":width,"height_nm":height,"expected_revision":f.s.revision()});
        assert!(f.s.apply(RESIZE_SHEET, &params).is_err(), "{width} x {height}");
    }
    apply(&mut f.s, RESIZE_SHEET, json!({"sheet":parent,"id":f.block,"x_nm":0,"y_nm":0,"width_nm":13*G,"height_nm":10*G}));
    assert_eq!(f.pin(f.input), (at(12 * G, 0), PinEdge::Top));
    assert_eq!(f.pin(f.output), (at(13 * G, 9 * G), PinEdge::Right));
}

/// Taking the pin that grew a legacy-sized box off its edge keeps the box's size, so no other
/// pin on the right or bottom edge moves.
#[test]
fn moving_the_pin_that_grew_the_box_keeps_its_size() {
    let mut f = fixture();
    let child = f.child.id();
    for (index, name) in ["A", "B", "C"].into_iter().enumerate() {
        let y = (index as i64 + 3) * G;
        apply(&mut f.s, ADD_LABEL, json!({"sheet":child,"name":name,"direction":"input","x_nm":0,"y_nm":y}));
    }
    let p = f.parent_projection();
    let size = p.sheet_symbol_size(&p.sheet_symbols()[0]);
    assert_eq!(size, at(16 * G, 12 * G));
    let lowest = f.s.project().unwrap().for_sheet(f.child).unwrap().labels[4].id;
    assert_eq!(f.pin(lowest), (at(0, 10 * G), PinEdge::Left));
    f.move_pin(lowest, 4 * G, 0).unwrap();
    let p = f.parent_projection();
    assert_eq!(p.sheet_symbol_size(&p.sheet_symbols()[0]), size);
    assert_eq!(f.pin(f.output), (at(16 * G, 4 * G), PinEdge::Right));
}

/// The GUI preview and the command share one snap: any pointer maps to the nearest grid point
/// strictly inside an edge.
#[test]
fn sheet_pin_target_snaps_any_point_to_the_nearest_edge() {
    let f = fixture();
    let p = f.parent_projection();
    let block = &p.sheet_symbols()[0];
    for (pointer, expected) in [
        (at(-5 * G, 3 * G + G / 3), at(0, 3 * G)),
        (at(7 * G, -9 * G), at(7 * G, 0)),
        (at(8 * G, 9 * G), at(8 * G, 10 * G)),
        (at(15 * G, 5 * G), at(16 * G, 5 * G)),
        (at(-4 * G, -4 * G), at(0, G)),
        // Far enough off that the squared distances saturate: a tie, which goes to the left edge.
        (at(i64::MIN, i64::MIN), at(0, G)),
    ] {
        assert_eq!(p.sheet_pin_target(block, pointer), Some(expected), "{pointer:?}");
    }
}

/// A moved pin's preview reports connectivity for the new position, even when the source
/// project's connectivity was read first: a net label at the old point no longer reaches it.
#[test]
fn a_moved_pin_preview_does_not_reuse_the_old_connectivity() {
    let mut f = fixture();
    apply(&mut f.s, crate::net_labels::ADD, json!({"sheet":f.parent.id(),"name":"VIN","style":"global","x_nm":0,"y_nm":4*G}));
    let source = f.parent_projection();
    let joined = source.electrical_connectivity().nets.clone();
    let preview = source.moved_sheet_pin(&f.block, &format!("label-{}", f.input), at(0, 7 * G)).unwrap();
    f.move_pin(f.input, 0, 7 * G).unwrap();
    let committed = f.parent_projection().electrical_connectivity().nets.clone();
    assert_ne!(committed, joined, "moving the pin off the label changes the nets");
    assert_eq!(preview.electrical_connectivity().nets, committed);
}

/// A child sheet with a moved pin and a drawing keeps the explicit `parent_pin` in sheet/13,
/// reopens unchanged, and returns to its sheet/11 bytes once the drawing is deleted.
#[test]
fn a_drawing_on_a_sheet_with_a_moved_pin_saves_in_the_drawing_format() {
    let mut f = fixture();
    let child_path = format!("sheets/{}.json", f.child.id());
    f.move_pin(f.input, 5 * G, 0).unwrap();
    let pinned = persistence::encode_documents(f.s.snapshot().unwrap()).unwrap();
    let shape = json!({"kind":"line","points":[at(40 * G, 40 * G), at(60 * G, 40 * G)]});
    f.s.apply(crate::sheet_graphics::ADD, &json!({"sheet":f.child.id(),"shape":shape,"expected_revision":f.s.revision()})).unwrap();
    let docs = persistence::encode_documents(f.s.snapshot().unwrap()).unwrap();
    let child: Value = serde_json::from_slice(&docs[&child_path]).unwrap();
    assert_eq!(child["format"], "pcbcraft-sheet/13");
    assert_eq!(child["labels"][0]["parent_pin"], json!({"edge":"top","offset_nm":5*G}));
    assert_eq!(persistence::encode_documents(persistence::decode_documents(&docs).unwrap()).unwrap(), docs);
    let id = f.s.project().unwrap().for_sheet(f.child).unwrap().inspect_schematic()["graphics"][0]["id"].clone();
    f.s.apply(crate::sheet_graphics::DELETE, &json!({"sheet":f.child.id(),"id":id,"expected_revision":f.s.revision()})).unwrap();
    assert_eq!(persistence::encode_documents(f.s.snapshot().unwrap()).unwrap()[&child_path], pinned[&child_path]);
}
