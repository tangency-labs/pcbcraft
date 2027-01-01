//! Hierarchical labels and sheet pins in the shared selection (#2123): group moves, rotations,
//! mirrors, deletes, copies and refusals.

use super::*;
use crate::{
    MIRROR_ITEMS, ROTATE_ITEMS, SheetTarget,
    clipboard::{COPY, CUT, Fragment},
    hierarchy::{ADD_LABEL, CREATE_CHILD, EDIT_LABEL, PinEdge},
    schematic::PinOrientation,
};

const G: i64 = GRID_NM;

/// A root sheet with one default 16 x 10 grid sheet symbol at the origin and a resistor to its
/// right. The child's `OUT` label puts a pin on the symbol's right edge at (16, 4) grid and its
/// `IN` label one on the left edge at (0, 4) grid. A parent wire runs from the `OUT` pin to the
/// resistor's first terminal; on the child, a wire runs from the `OUT` label at the origin to a
/// second resistor.
struct Fixture {
    s: Session,
    parent: SheetTarget,
    child: SheetTarget,
    block: String,
    symbol: String,
    child_symbol: String,
    out: u64,
}

fn fixture() -> Fixture {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Hierarchy groups"})).unwrap();
    let parent = s.project().unwrap().sheet_target();
    s.apply(CREATE_CHILD, &json!({"sheet":parent.id(),"name":"Child","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let child = s.project().unwrap().sheets().nth(1).unwrap().target;
    s.apply(ADD_LABEL, &json!({"sheet":child.id(),"name":"OUT","direction":"output","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    s.apply(ADD_LABEL, &json!({"sheet":child.id(),"name":"IN","direction":"input","x_nm":0,"y_nm":10*G,"expected_revision":s.revision()})).unwrap();
    let out = s.project().unwrap().for_sheet(child).unwrap().hierarchical_labels().iter().find(|label| label.name == "OUT").unwrap().id;
    s.apply(PLACE_SYMBOL, &json!({"sheet":parent.id(),"definition":"resistor","x_nm":30*G,"y_nm":4*G,"expected_revision":s.revision()})).unwrap();
    s.apply(PLACE_SYMBOL, &json!({"sheet":child.id(),"definition":"resistor","x_nm":20*G,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let p = s.project().unwrap().for_sheet(parent).unwrap();
    let (block, symbol) = (format!("sheet-symbol-{}", p.sheet_symbols()[0].id), p.symbols()[0].id());
    let child_symbol = s.project().unwrap().for_sheet(child).unwrap().symbols()[0].id();
    s.apply(
        DRAW_WIRE,
        &json!({"sheet":parent.id(),"from":WireEndpoint::SheetPin(out).inspect(),"to":{"symbol":symbol,"terminal":"1"},"bends":[],"auto_heal":false,"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(
        DRAW_WIRE,
        &json!({"sheet":child.id(),"from":WireEndpoint::Label(out).inspect(),"to":{"symbol":child_symbol,"terminal":"1"},"bends":[],"auto_heal":false,"expected_revision":s.revision()}),
    )
    .unwrap();
    Fixture { s, parent, child, block, symbol, child_symbol, out }
}

impl Fixture {
    fn parent(&self) -> Project {
        self.s.project().unwrap().for_sheet(self.parent).unwrap()
    }

    fn child(&self) -> Project {
        self.s.project().unwrap().for_sheet(self.child).unwrap()
    }

    fn pin(&self) -> Point {
        self.parent().endpoint_position(WireEndpoint::SheetPin(self.out)).unwrap()
    }

    /// The `OUT` sheet pin, with the parent resistor when `symbol` is set.
    fn pin_items(&self, symbol: bool) -> Selection {
        let mut items = Selection::one_sheet_pin(self.out);
        if symbol {
            items.symbols.insert(self.symbol.clone());
        }
        items
    }

    /// The child's `OUT` label with the child resistor.
    fn label_items(&self) -> Selection {
        Selection { symbols: [self.child_symbol.clone()].into(), ..Selection::one_hierarchical_label(self.out) }
    }

    fn move_parent(&mut self, items: &Selection, dx: i64, dy: i64) -> Result<u64, CommandError> {
        let params = json!({"sheet":self.parent.id(),"items":items,"dx_nm":dx,"dy_nm":dy,"expected_revision":self.s.revision()});
        self.s.apply(MOVE_ITEMS, &params)
    }
}

/// A sheet pin moved with a symbol slides along its edge to the translated grid point; the
/// symbol moves with it in one undo step, the pin becomes an explicit pin of its label, and the
/// wire on it keeps its endpoint.
#[test]
fn a_sheet_pin_slides_along_its_edge_in_a_group_move() {
    let mut f = fixture();
    let before = f.s.snapshot().unwrap();
    let (old_pin, old_symbol) = (f.pin(), f.parent().symbols()[0].position);
    let revision = f.s.revision();
    f.move_parent(&f.pin_items(true), 0, 2 * G).unwrap();
    assert_eq!(f.s.revision(), revision + 1);
    let pin = f.pin();
    assert_eq!(pin, Point { x_nm: old_pin.x_nm, y_nm: old_pin.y_nm + 2 * G });
    assert_eq!(f.parent().symbols()[0].position, Point { x_nm: old_symbol.x_nm, y_nm: old_symbol.y_nm + 2 * G });
    assert!(f.child().hierarchical_labels().iter().find(|label| label.id == f.out).unwrap().parent_pin.is_some());
    let p = f.parent();
    let wire = p.wires().iter().find(|wire| wire.endpoints().contains(&WireEndpoint::SheetPin(f.out))).unwrap();
    assert_eq!(p.wire_path(wire).first(), Some(&pin));
    f.s.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
}

/// A pin moved straight away from its sheet stays on the outline, so only the rest of the group
/// moves; a pin moved past a corner jumps to the nearest edge, as a direct pin drag does.
#[test]
fn a_sheet_pin_projects_onto_the_nearest_outline_point() {
    let mut f = fixture();
    let (old_pin, old_symbol) = (f.pin(), f.parent().symbols()[0].position);
    let revision = f.s.revision();
    // A pin alone moved off its edge changes nothing and records no step.
    f.move_parent(&f.pin_items(false), 5 * G, 0).unwrap();
    assert_eq!((f.s.revision(), f.pin()), (revision, old_pin));
    f.move_parent(&f.pin_items(true), 5 * G, 0).unwrap();
    assert_eq!(f.pin(), old_pin);
    assert_eq!(f.parent().symbols()[0].position, Point { x_nm: old_symbol.x_nm + 5 * G, y_nm: old_symbol.y_nm });
    f.s.apply("edit.undo", &Value::Null).unwrap();
    // Moved diagonally off its edge, the pin slides to the edge point level with its target.
    f.move_parent(&f.pin_items(false), 5 * G, 2 * G).unwrap();
    assert_eq!(f.pin(), Point { x_nm: 16 * G, y_nm: old_pin.y_nm + 2 * G });
    f.s.apply("edit.undo", &Value::Null).unwrap();
    // Above the top right corner the top edge is nearer than the right edge.
    f.move_parent(&f.pin_items(false), 0, -10 * G).unwrap();
    assert_eq!(f.pin(), Point { x_nm: 15 * G, y_nm: 0 });
}

/// A pin on a sheet half a grid step off the grid keeps that offset: it slides by whole grid
/// steps both ways and stays when moved straight away from its edge. A pin that jumps to an
/// edge across its own goes to the grid.
#[test]
fn a_sheet_pin_off_the_grid_slides_by_whole_steps() {
    let mut f = fixture();
    let sheet = Selection { sheets: [f.block.clone()].into(), ..Selection::default() };
    f.move_parent(&sheet, 0, G / 2).unwrap();
    let from = f.pin();
    assert_eq!(from, Point { x_nm: 16 * G, y_nm: 4 * G + G / 2 });
    let revision = f.s.revision();
    f.move_parent(&f.pin_items(false), 5 * G, 0).unwrap();
    assert_eq!((f.s.revision(), f.pin()), (revision, from));
    for (dx, dy, to) in [
        (0, G, Point { x_nm: from.x_nm, y_nm: from.y_nm + G }),
        (0, -G, Point { x_nm: from.x_nm, y_nm: from.y_nm - G }),
        (0, -10 * G, Point { x_nm: 15 * G, y_nm: G / 2 }),
    ] {
        f.move_parent(&f.pin_items(false), dx, dy).unwrap();
        assert_eq!(f.pin(), to, "{dx} {dy}");
        f.s.apply("edit.undo", &Value::Null).unwrap();
    }
}

/// A pin that would land on another pin of its sheet symbol refuses the whole group move.
#[test]
fn a_sheet_pin_landing_on_another_pin_refuses_the_move() {
    let mut f = fixture();
    let before = f.s.snapshot().unwrap();
    let error = f.move_parent(&f.pin_items(true), -16 * G, 0).unwrap_err();
    assert!(error.to_string().contains("another pin"), "{error}");
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
}

/// A selected pin whose sheet symbol is selected too moves with the sheet, and stays where the
/// sheet puts it rather than being projected again.
#[test]
fn a_sheet_pin_moves_with_its_selected_sheet() {
    let mut f = fixture();
    let old_pin = f.pin();
    let mut items = f.pin_items(false);
    items.sheets.insert(f.block.clone());
    f.move_parent(&items, 5 * G, 3 * G).unwrap();
    assert_eq!(f.parent().sheet_symbols()[0].at, Point { x_nm: 5 * G, y_nm: 3 * G });
    assert_eq!(f.pin(), Point { x_nm: old_pin.x_nm + 5 * G, y_nm: old_pin.y_nm + 3 * G });
    assert!(f.child().hierarchical_labels().iter().find(|label| label.id == f.out).unwrap().parent_pin.is_none());
}

/// A hierarchical label and a symbol on the child move together in one undo step, and the
/// wire between them keeps the label's endpoint.
#[test]
fn a_hierarchical_label_moves_with_its_group() {
    let mut f = fixture();
    let before = f.s.snapshot().unwrap();
    let revision = f.s.revision();
    let params = json!({"sheet":f.child.id(),"items":f.label_items(),"dx_nm":3*G,"dy_nm":2*G,"expected_revision":revision});
    f.s.apply(MOVE_ITEMS, &params).unwrap();
    assert_eq!(f.s.revision(), revision + 1);
    let c = f.child();
    let label = c.hierarchical_labels().iter().find(|label| label.id == f.out).unwrap();
    assert_eq!(label.at, Point { x_nm: 3 * G, y_nm: 2 * G });
    let wire = c.wires().iter().find(|wire| wire.endpoints().contains(&WireEndpoint::Label(f.out))).unwrap();
    assert_eq!(c.wire_path(wire).first(), Some(&label.at));
    f.s.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
}

/// Deleting a group with a hierarchical label removes the label, its parent sheet pin and the
/// wires on either, as Delete Hierarchical Label does, in one undo step.
#[test]
fn deleting_a_hierarchical_label_in_a_group_removes_its_sheet_pin() {
    let mut f = fixture();
    let before = f.s.snapshot().unwrap();
    let revision = f.s.revision();
    f.s.apply(DELETE_ITEMS, &json!({"sheet":f.child.id(),"items":f.label_items(),"expected_revision":revision})).unwrap();
    assert_eq!(f.s.revision(), revision + 1);
    let c = f.child();
    assert!(c.hierarchical_labels().iter().all(|label| label.id != f.out));
    assert!(c.symbols().is_empty() && c.wires().is_empty());
    let p = f.parent();
    assert!(p.endpoint_position(WireEndpoint::SheetPin(f.out)).is_none());
    assert!(p.wires().iter().all(|wire| !wire.endpoints().contains(&WireEndpoint::SheetPin(f.out))));
    f.s.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
}

/// A sheet pin goes with its child label, so a delete keeps a selected pin whose sheet stays and
/// refuses a group of nothing else.
#[test]
fn deleting_keeps_sheet_pins_and_refuses_them_alone() {
    let mut f = fixture();
    let before = f.s.snapshot().unwrap();
    let alone = json!({"sheet":f.parent.id(),"items":f.pin_items(false),"expected_revision":f.s.revision()});
    let error = f.s.apply(DELETE_ITEMS, &alone).unwrap_err();
    assert!(error.to_string().contains("hierarchical label"), "{error}");
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
    f.s.apply(DELETE_ITEMS, &json!({"sheet":f.parent.id(),"items":f.pin_items(true),"expected_revision":f.s.revision()})).unwrap();
    let p = f.parent();
    assert!(p.symbols().is_empty());
    assert!(p.endpoint_position(WireEndpoint::SheetPin(f.out)).is_some());
}

/// Copy takes a selected hierarchical label as naming it in `objects` does, and Copy and Cut
/// refuse a sheet pin without its sheet.
#[test]
fn copy_takes_labels_and_refuses_loose_pins() {
    let mut f = fixture();
    let copied = f.s.execute(COPY, &json!({"sheet":f.child.id(),"items":f.label_items(),"expected_revision":f.s.revision()})).unwrap();
    let fragment = Fragment::from_text(copied["clipboard"].as_str().unwrap()).unwrap();
    assert!(fragment.has_hierarchy());
    assert_eq!(fragment.hierarchy_counts().1, 1);
    let before = f.s.snapshot().unwrap();
    let pins = json!({"sheet":f.parent.id(),"items":f.pin_items(true),"expected_revision":f.s.revision()});
    assert!(f.s.execute(COPY, &pins).is_err());
    assert!(f.s.apply(CUT, &pins).is_err());
    // Naming the sheet in `objects` takes the pin along too, for both commands.
    let named = json!({"sheet":f.parent.id(),"items":f.pin_items(false),"objects":[f.block],"expected_revision":f.s.revision()});
    let copied = f.s.execute(COPY, &named).unwrap();
    assert_eq!(Fragment::from_text(copied["clipboard"].as_str().unwrap()).unwrap().hierarchy_counts().0, 1);
    // With its sheet the pin comes along, as the sheet's own pins do.
    let mut with_sheet = f.pin_items(false);
    with_sheet.sheets.insert(f.block.clone());
    let copied = f.s.execute(COPY, &json!({"sheet":f.parent.id(),"items":with_sheet,"expected_revision":f.s.revision()})).unwrap();
    assert_eq!(Fragment::from_text(copied["clipboard"].as_str().unwrap()).unwrap().hierarchy_counts().0, 1);
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
    f.s.apply(CUT, &named).unwrap();
    assert!(f.parent().sheet_symbols().is_empty());
}

/// The optional lists parse canonical label IDs only, and a label or pin from another sheet
/// refuses the whole group edit.
#[test]
fn hierarchy_lists_parse_strictly_and_foreign_ids_refuse() {
    let mut f = fixture();
    let label = format!("label-{}", f.out);
    let parsed = Selection::parse(&json!({"symbols":[],"wires":[],"hierarchical_labels":[label],"sheet_pins":[label]})).unwrap();
    assert_eq!((parsed.hierarchical_labels.len(), parsed.sheet_pins.len()), (1, 1));
    for key in ["hierarchical_labels", "sheet_pins"] {
        for bad in [json!(["sheet-symbol-1"]), json!(["label-0"]), json!([label, label])] {
            let mut items = json!({"symbols":[],"wires":[]});
            items[key] = bad.clone();
            assert!(Selection::parse(&items).is_none(), "{key}: {bad}");
        }
    }
    let before = f.s.snapshot().unwrap();
    // The label lives on the child and the pin on the parent, not the other way round.
    let params =
        json!({"sheet":f.parent.id(),"items":Selection::one_hierarchical_label(f.out),"dx_nm":G,"dy_nm":0,"expected_revision":f.s.revision()});
    assert!(f.s.apply(MOVE_ITEMS, &params).is_err());
    let params = json!({"sheet":f.child.id(),"items":f.pin_items(false),"dx_nm":G,"dy_nm":0,"expected_revision":f.s.revision()});
    assert!(f.s.apply(MOVE_ITEMS, &params).is_err());
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
}

impl Fixture {
    /// The child's `IN` label ID.
    fn input(&self) -> u64 {
        self.child().hierarchical_labels().iter().find(|label| label.name == "IN").unwrap().id
    }

    /// Both child labels, the child resistor and the wire from `OUT` to it.
    fn child_group(&self) -> Selection {
        let c = self.child();
        let mut items = self.label_items();
        items.hierarchical_labels.insert(format!("label-{}", self.input()));
        items.wires = c.wires().iter().map(|wire| wire.id()).collect();
        items
    }

    /// Each child label's anchor and facing, `OUT` first.
    fn labels(&self) -> [(Point, PinOrientation); 2] {
        let c = self.child();
        [self.out, self.input()].map(|id| {
            let label = c.hierarchical_labels().iter().find(|label| label.id == id).unwrap();
            (label.at, label.orientation())
        })
    }

    /// Each parent pin's position and edge, `OUT` first.
    fn pins(&self) -> [(Point, PinEdge); 2] {
        let (p, input) = (self.parent(), self.input());
        let block = &p.sheet_symbols()[0];
        [self.out, input].map(|id| {
            let pin = p.sheet_pins(block).find(|pin| pin.label.id == id).unwrap();
            (pin.at, pin.edge)
        })
    }

    /// Apply the rotate or mirror `command` to `items` on `sheet`; `axis` is the mirror's axis and
    /// `None` for a rotation. Returns the new revision, or the command's refusal.
    fn transform(&mut self, sheet: SheetTarget, command: &str, items: &Selection, axis: Option<&str>) -> Result<u64, CommandError> {
        let mut params = json!({"sheet":sheet.id(),"items":items,"expected_revision":self.s.revision()});
        if let Some(axis) = axis {
            params["axis"] = json!(axis);
        }
        self.s.apply(command, &params)
    }
}

fn at(x: i64, y: i64) -> Point {
    Point { x_nm: x * G, y_nm: y * G }
}

/// R on a group with both child labels turns their anchors a quarter turn counterclockwise about
/// the group's center, (10, 5) grid, as it turns the resistor, and turns their facing with
/// them; the wire follows the label. It is one undo step, and four turns restore every anchor.
#[test]
fn group_rotate_turns_hierarchical_labels_and_their_facing() {
    let mut f = fixture();
    let before = f.s.snapshot().unwrap();
    let revision = f.s.revision();
    let (child, items) = (f.child, f.child_group());
    assert_eq!(f.labels(), [(at(0, 0), PinOrientation::Right), (at(0, 10), PinOrientation::Left)]);
    f.transform(child, ROTATE_ITEMS, &items, None).unwrap();
    assert_eq!(f.s.revision(), revision + 1);
    assert_eq!(f.labels(), [(at(5, 15), PinOrientation::Up), (at(15, 15), PinOrientation::Down)]);
    let c = f.child();
    assert_eq!((c.symbols()[0].position, c.symbols()[0].turns()), (at(5, -5), 1));
    let wire = c.wires().iter().find(|wire| wire.endpoints().contains(&WireEndpoint::Label(f.out))).unwrap();
    assert_eq!(c.wire_path(wire).first(), Some(&at(5, 15)));
    f.s.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
    for _ in 0..4 {
        f.transform(child, ROTATE_ITEMS, &items, None).unwrap();
    }
    assert_eq!(f.labels(), [(at(0, 0), PinOrientation::Right), (at(0, 10), PinOrientation::Left)]);
    assert_eq!(f.child().symbols()[0].position, at(20, 0));
}

/// `clockwise` turns the group the other way about the same center, as one undo step, and a
/// counterclockwise turn afterwards restores every position, facing and pose.
#[test]
fn clockwise_group_rotate_is_the_inverse_of_the_default() {
    let mut f = fixture();
    let before = f.s.snapshot().unwrap();
    let revision = f.s.revision();
    let (child, items) = (f.child, f.child_group());
    let params = json!({"sheet":child.id(),"items":items,"clockwise":true,"expected_revision":revision});
    f.s.apply(ROTATE_ITEMS, &params).unwrap();
    assert_eq!(f.s.revision(), revision + 1);
    assert_eq!(f.labels(), [(at(15, -5), PinOrientation::Down), (at(5, -5), PinOrientation::Up)]);
    let c = f.child();
    assert_eq!((c.symbols()[0].position, c.symbols()[0].turns()), (at(15, 15), 3));
    let wire = c.wires().iter().find(|wire| wire.endpoints().contains(&WireEndpoint::Label(f.out))).unwrap();
    assert_eq!(c.wire_path(wire).first(), Some(&at(15, -5)));
    f.transform(child, ROTATE_ITEMS, &items, None).unwrap();
    assert_eq!(f.labels(), [(at(0, 0), PinOrientation::Right), (at(0, 10), PinOrientation::Left)]);
    let c = f.child();
    assert_eq!((c.symbols()[0].position, c.symbols()[0].turns()), (at(20, 0), 0));
    f.s.apply("edit.undo", &Value::Null).unwrap();
    f.s.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
}

/// X reflects the child labels about the group's center line and swaps left and right facings;
/// Y swaps their places top to bottom and keeps a left or right facing, storing none that did
/// not change. Each is one undo step.
#[test]
fn group_mirror_reflects_hierarchical_labels_and_their_facing() {
    let mut f = fixture();
    let before = f.s.snapshot().unwrap();
    let (child, items) = (f.child, f.child_group());
    let revision = f.s.revision();
    f.transform(child, MIRROR_ITEMS, &items, Some("horizontal")).unwrap();
    assert_eq!(f.s.revision(), revision + 1);
    assert_eq!(f.labels(), [(at(20, 0), PinOrientation::Left), (at(20, 10), PinOrientation::Right)]);
    assert!(f.child().symbols()[0].is_mirrored());
    f.s.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
    f.transform(child, MIRROR_ITEMS, &items, Some("vertical")).unwrap();
    assert_eq!(f.labels(), [(at(0, 10), PinOrientation::Right), (at(0, 0), PinOrientation::Left)]);
    assert!(f.child().hierarchical_labels().iter().all(|label| label.orientation.is_none()));
    let c = f.child();
    let wire = c.wires().iter().find(|wire| wire.endpoints().contains(&WireEndpoint::Label(f.out))).unwrap();
    assert_eq!(c.wire_path(wire).first(), Some(&at(0, 10)));
    f.s.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
}

/// Two loose sheet pins turn about their center, (8, 4) grid, and land on the nearest outline
/// grid points: `OUT` on the top edge and `IN` on the bottom edge, where they face. Mirroring
/// them across X swaps their edges. Each is one undo step and the sheet stays put.
#[test]
fn group_rotate_and_mirror_project_loose_sheet_pins_onto_their_outline() {
    let mut f = fixture();
    let before = f.s.snapshot().unwrap();
    let (parent, input) = (f.parent, f.input());
    let mut items = f.pin_items(false);
    items.sheet_pins.insert(format!("label-{input}"));
    assert_eq!(f.pins(), [(at(16, 4), PinEdge::Right), (at(0, 4), PinEdge::Left)]);
    let revision = f.s.revision();
    f.transform(parent, ROTATE_ITEMS, &items, None).unwrap();
    assert_eq!(f.s.revision(), revision + 1);
    assert_eq!(f.pins(), [(at(8, 0), PinEdge::Top), (at(8, 10), PinEdge::Bottom)]);
    assert_eq!(f.parent().sheet_symbols()[0].at, at(0, 0));
    let p = f.parent();
    let wire = p.wires().iter().find(|wire| wire.endpoints().contains(&WireEndpoint::SheetPin(f.out))).unwrap();
    assert_eq!(p.wire_path(wire).first(), Some(&at(8, 0)));
    f.s.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
    // Without the wire on `OUT`, which would then run over `IN`, X swaps the two edges.
    let wire = f.parent().wires()[0].id();
    f.s.apply(crate::DELETE_WIRE, &json!({"sheet":parent.id(),"wire":wire,"expected_revision":f.s.revision()})).unwrap();
    let revision = f.s.revision();
    f.transform(parent, MIRROR_ITEMS, &items, Some("horizontal")).unwrap();
    assert_eq!(f.s.revision(), revision + 1);
    assert_eq!(f.pins(), [(at(0, 4), PinEdge::Left), (at(16, 4), PinEdge::Right)]);
}

/// A rotate or mirror that lands a loose pin on another pin of its sheet is refused, and so is
/// one holding a sheet symbol; neither changes the project.
#[test]
fn group_rotate_and_mirror_refuse_stacked_pins_and_sheet_symbols() {
    let mut f = fixture();
    let parent = f.parent;
    f.s.apply(PLACE_SYMBOL, &json!({"sheet":parent.id(),"definition":"resistor","x_nm":0,"y_nm":20*G,"expected_revision":f.s.revision()})).unwrap();
    let before = f.s.snapshot().unwrap();
    // The group spans x 0 to 16 grid, so `OUT` reflects onto `IN` on the left edge.
    let mut items = f.pin_items(false);
    items.symbols.insert(f.parent().symbols().iter().find(|symbol| symbol.position == at(0, 20)).unwrap().id());
    let error = f.transform(parent, MIRROR_ITEMS, &items, Some("horizontal")).unwrap_err();
    assert!(error.to_string().contains("Mirroring would put sheet pin IN on another pin"), "{error}");
    let mut items = f.pin_items(true);
    items.sheets.insert(f.block.clone());
    let error = f.transform(parent, ROTATE_ITEMS, &items, None).unwrap_err();
    assert!(error.to_string().contains("cannot be rotated"), "{error}");
    let error = f.transform(parent, MIRROR_ITEMS, &items, Some("vertical")).unwrap_err();
    assert!(error.to_string().contains("cannot be mirrored"), "{error}");
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
}

impl Fixture {
    /// Every wire's endpoints on the child sheet, sorted, to compare the wiring before and after.
    fn child_wiring(&self) -> Vec<[WireEndpoint; 2]> {
        let mut ends: Vec<_> = self.child().wires().iter().map(|wire| wire.endpoints()).collect();
        ends.sort();
        ends
    }

    /// Move `items` on `sheet` by `dy_nm` with **M**, which disconnects them from unselected wires.
    fn move_disconnected(&mut self, sheet: SheetTarget, items: &Selection, dy_nm: i64, join_nets: bool) -> Result<u64, CommandError> {
        let params = json!({"sheet":sheet.id(),"items":items,"dx_nm":0,"dy_nm":dy_nm,"disconnect":true,"join_nets":join_nets,"expected_revision":self.s.revision()});
        self.s.apply(MOVE_ITEMS, &params)
    }
}

/// The sequence reported on #2123: two labels with wires move away with **M**, which leaves
/// each wire with a free end at the label's old anchor, mirror in Y and back, and move back.
/// Landing exactly on those ends joins them again, as a part's pins would: every wire ends on
/// its label as at the start, no free end is left at either anchor, and the nets are as before.
#[test]
fn hierarchical_labels_moved_back_onto_their_wire_ends_rejoin_them() {
    let mut f = fixture();
    let (child, out, input) = (f.child, f.out, f.input());
    let params = json!({"sheet":child.id(),"from":WireEndpoint::Label(input).inspect(),"to":{"x_nm":5*G,"y_nm":10*G},"bends":[],"auto_heal":false,"expected_revision":f.s.revision()});
    f.s.apply(DRAW_WIRE, &params).unwrap();
    let start = f.child_wiring();
    let terminal = start
        .iter()
        .find(|ends| ends.contains(&WireEndpoint::Label(out)))
        .unwrap()
        .iter()
        .copied()
        .find(|end| *end != WireEndpoint::Label(out))
        .unwrap();
    let items = Selection { hierarchical_labels: [format!("label-{out}"), format!("label-{input}")].into(), ..Selection::default() };
    f.move_disconnected(child, &items, 20 * G, false).unwrap();
    assert_eq!(f.labels().map(|(anchor, _)| anchor), [at(0, 20), at(0, 30)]);
    assert!(f.child_wiring().iter().all(|ends| !ends.contains(&WireEndpoint::Label(out)) && !ends.contains(&WireEndpoint::Label(input))));
    assert!([at(0, 0), at(0, 10)].iter().all(|anchor| f.child().junctions().any(|(_, point)| point == *anchor)));
    f.transform(child, MIRROR_ITEMS, &items, Some("vertical")).unwrap();
    assert_eq!(f.labels().map(|(anchor, _)| anchor), [at(0, 30), at(0, 20)]);
    f.transform(child, MIRROR_ITEMS, &items, Some("vertical")).unwrap();
    assert_eq!(f.labels().map(|(anchor, _)| anchor), [at(0, 20), at(0, 30)]);
    f.move_disconnected(child, &items, -20 * G, false).unwrap();
    assert_eq!(f.labels().map(|(anchor, _)| anchor), [at(0, 0), at(0, 10)]);
    assert_eq!(f.child_wiring(), start);
    let c = f.child();
    assert!(c.junctions().all(|(_, point)| point != at(0, 0) && point != at(0, 10)));
    let nets = c.connectivity();
    assert_eq!(nets.net_index_for_endpoint(WireEndpoint::Label(out)), nets.net_index_for_endpoint(terminal));
    assert!(nets.net_index_for_endpoint(WireEndpoint::Label(out)).is_some());
}

/// A label landing on a wire it did not touch joins that wire too: a free end takes the label's
/// identity. Moving one label by editing its position joins the same way, in one undo step.
#[test]
fn a_hierarchical_label_edited_onto_a_wire_end_joins_it() {
    let mut f = fixture();
    let (child, input) = (f.child, f.input());
    let params = json!({"sheet":child.id(),"from":{"x_nm":5*G,"y_nm":15*G},"to":{"x_nm":10*G,"y_nm":15*G},"bends":[],"auto_heal":false,"expected_revision":f.s.revision()});
    f.s.apply(DRAW_WIRE, &params).unwrap();
    let before = f.s.snapshot().unwrap();
    let revision = f.s.revision();
    let params =
        json!({"sheet":child.id(),"id":format!("label-{input}"),"name":"IN","direction":"input","x_nm":5*G,"y_nm":15*G,"expected_revision":revision});
    f.s.apply(EDIT_LABEL, &params).unwrap();
    assert_eq!(f.s.revision(), revision + 1);
    let c = f.child();
    let wire = c.wires().iter().find(|wire| wire.endpoints().contains(&WireEndpoint::Label(input))).unwrap();
    assert_eq!(c.wire_path(wire), vec![at(5, 15), at(10, 15)]);
    assert!(c.junctions().all(|(_, point)| point != at(5, 15)));
    f.s.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
}

/// Moving a label by editing its position cleans up a redundant loop on its wires, unless
/// `auto_heal` is false; the label joins its wires either way.
#[test]
fn editing_a_label_position_honors_auto_heal() {
    for (auto_heal, wires) in [(None, 1), (Some(true), 1), (Some(false), 2)] {
        let mut f = fixture();
        let child = f.child;
        let label = f.add_label("LOOP", at(0, 40));
        let from = WireEndpoint::Label(label).inspect();
        for bends in [json!([]), json!([{"x_nm":0,"y_nm":45*G},{"x_nm":10*G,"y_nm":45*G}])] {
            let params = json!({"sheet":child.id(),"from":from,"to":{"x_nm":10*G,"y_nm":40*G},"bends":bends,"auto_heal":false,"expected_revision":f.s.revision()});
            f.s.apply(DRAW_WIRE, &params).unwrap();
        }
        let on_label = |p: &Project| p.wires().iter().filter(|wire| wire.endpoints().contains(&WireEndpoint::Label(label))).count();
        assert_eq!(on_label(&f.child()), 2);
        let mut params = json!({"sheet":child.id(),"id":format!("label-{label}"),"name":"LOOP","direction":"input","x_nm":-2*G,"y_nm":40*G,"expected_revision":f.s.revision()});
        if let Some(auto_heal) = auto_heal {
            params["auto_heal"] = json!(auto_heal);
        }
        f.s.apply(EDIT_LABEL, &params).unwrap();
        assert_eq!(f.anchor(label), at(-2, 40));
        assert_eq!(on_label(&f.child()), wires, "auto_heal {auto_heal:?}");
    }
}

/// A sheet pin moved away with **M** leaves its wire with a free end; moved back onto that end it
/// joins it again, as a part's pin would. The wire's net is established, so the landing is
/// accepted with `join_nets`, as any sheet pin joining another net is.
#[test]
fn a_sheet_pin_moved_back_onto_its_wire_end_rejoins_it() {
    let mut f = fixture();
    let (parent, out) = (f.parent, f.out);
    let old_pin = f.pin();
    let items = f.pin_items(false);
    f.move_disconnected(parent, &items, 2 * G, false).unwrap();
    assert_eq!(f.pin(), Point { x_nm: old_pin.x_nm, y_nm: old_pin.y_nm + 2 * G });
    assert!(f.parent().wires().iter().all(|wire| !wire.endpoints().contains(&WireEndpoint::SheetPin(out))));
    f.move_disconnected(parent, &items, -2 * G, true).unwrap();
    assert_eq!(f.pin(), old_pin);
    let p = f.parent();
    let wire = p.wires().iter().find(|wire| wire.endpoints().contains(&WireEndpoint::SheetPin(out))).unwrap();
    assert_eq!(p.wire_path(wire).first(), Some(&old_pin));
    assert!(p.junctions().all(|(_, point)| point != old_pin));
}

impl Fixture {
    /// Move `items` on the child sheet by `dy_nm` with **G**, which keeps outside connections.
    fn grab_child(&mut self, items: &Selection, dy_nm: i64) -> Result<u64, CommandError> {
        let params = json!({"sheet":self.child.id(),"items":items,"dx_nm":0,"dy_nm":dy_nm,"expected_revision":self.s.revision()});
        self.s.apply(MOVE_ITEMS, &params)
    }

    /// Add a hierarchical label to the child sheet and return its ID.
    fn add_label(&mut self, name: &str, anchor: Point) -> u64 {
        let params = json!({"sheet":self.child.id(),"name":name,"direction":"input","x_nm":anchor.x_nm,"y_nm":anchor.y_nm,"expected_revision":self.s.revision()});
        self.s.apply(ADD_LABEL, &params).unwrap();
        self.child().hierarchical_labels().iter().find(|label| label.name == name).unwrap().id
    }

    /// The child sheet anchor of the hierarchical label `id`.
    fn anchor(&self, id: u64) -> Point {
        self.child().endpoint_position(WireEndpoint::Label(id)).unwrap()
    }
}

/// A grab, rotate or mirror that would pull a hierarchical label off an unselected wire it sits
/// partway along is refused and changes nothing. With the wire selected it goes through, and a
/// label that ends its wire is grabbed freely, since the wire stretches with it.
#[test]
fn a_hierarchical_label_is_not_pulled_off_a_wire_it_sits_along() {
    let mut f = fixture();
    let (child, input) = (f.child, f.input());
    let params = json!({"sheet":child.id(),"from":{"x_nm":-5*G,"y_nm":10*G},"to":{"x_nm":5*G,"y_nm":10*G},"bends":[],"auto_heal":false,"expected_revision":f.s.revision()});
    f.s.apply(DRAW_WIRE, &params).unwrap();
    let c = f.child();
    let wire = c.wires().iter().find(|wire| crate::wire::path_contains_point(&c.wire_path(wire), at(0, 10))).unwrap();
    assert!(!wire.endpoints().contains(&WireEndpoint::Label(input)));
    let nets = c.connectivity();
    assert_eq!(nets.net_index_for_endpoint(WireEndpoint::Label(input)), nets.net_index_for_endpoint(wire.endpoints()[0]));
    let mut items = Selection { symbols: [f.child_symbol.clone()].into(), ..Selection::one_hierarchical_label(input) };
    let before = f.s.snapshot().unwrap();
    for (verb, result) in [
        ("Grabbing", f.grab_child(&items, 2 * G)),
        ("Rotating", f.transform(child, ROTATE_ITEMS, &items, None)),
        ("Mirroring", f.transform(child, MIRROR_ITEMS, &items, Some("horizontal"))),
    ] {
        let error = result.unwrap_err().to_string();
        assert!(error.contains(&format!("{verb} would pull label IN off an unselected wire")), "{error}");
    }
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
    items.wires.insert(wire.id());
    f.grab_child(&items, 2 * G).unwrap();
    assert_eq!(f.anchor(input), at(0, 12));
    f.grab_child(&Selection::one_hierarchical_label(f.out), -2 * G).unwrap();
    assert_eq!(f.anchor(f.out), at(0, -2));
    assert!(f.child().wires().iter().any(|wire| wire.endpoints().contains(&WireEndpoint::Label(f.out))));
}

/// Rotating or mirroring a group that would pull a net label off an unselected wire it sits
/// partway along is refused and changes nothing, as for a grab. With the wire selected the label
/// turns with it and stays on its net.
#[test]
fn a_net_label_is_not_turned_off_a_wire_it_sits_along() {
    let mut f = fixture();
    let child = f.child;
    let params = json!({"sheet":child.id(),"from":{"x_nm":0,"y_nm":40*G},"to":{"x_nm":10*G,"y_nm":40*G},"bends":[],"auto_heal":false,"expected_revision":f.s.revision()});
    f.s.apply(DRAW_WIRE, &params).unwrap();
    let params = json!({"sheet":child.id(),"name":"ALONG","style":"local","x_nm":5*G,"y_nm":40*G,"expected_revision":f.s.revision()});
    f.s.apply(crate::net_labels::ADD, &params).unwrap();
    let params = json!({"sheet":child.id(),"text":"NOTE","x_nm":15*G,"y_nm":50*G,"expected_revision":f.s.revision()});
    f.s.apply(crate::sheet_text::ADD, &params).unwrap();
    let c = f.child();
    let label = c.net_labels()[0].id;
    let wire = c.wires().iter().find(|wire| crate::wire::path_contains_point(&c.wire_path(wire), at(5, 40))).unwrap();
    let (wire_id, end) = (wire.id(), wire.endpoints()[0]);
    assert!(!wire.endpoints().contains(&WireEndpoint::NetLabel(label)));
    let joined = |p: &Project| {
        let nets = p.connectivity();
        let net = nets.net_index_for_endpoint(WireEndpoint::NetLabel(label));
        net.is_some() && net == nets.net_index_for_endpoint(end)
    };
    assert!(joined(&c));
    let mut items = Selection { texts: [c.texts()[0].object_id()].into(), ..Selection::one_net_label(label) };
    let before = f.s.snapshot().unwrap();
    for (verb, result) in [
        ("Grabbing", f.grab_child(&items, 2 * G)),
        ("Rotating", f.transform(child, ROTATE_ITEMS, &items, None)),
        ("Mirroring", f.transform(child, MIRROR_ITEMS, &items, Some("horizontal"))),
    ] {
        let error = result.unwrap_err().to_string();
        assert!(error.contains(&format!("{verb} would pull label ALONG off an unselected wire")), "{error}");
    }
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
    items.wires.insert(wire_id);
    f.transform(child, ROTATE_ITEMS, &items, None).unwrap();
    assert!(joined(&f.child()));
    f.transform(child, MIRROR_ITEMS, &items, Some("horizontal")).unwrap();
    assert!(joined(&f.child()));
}

/// Grabbing, rotating or mirroring a group that holds a hierarchical label but not the part whose
/// pin it sits on is refused, as for a net label. **M** still takes the label off.
#[test]
fn a_hierarchical_label_is_not_turned_off_an_unselected_pin() {
    let mut f = fixture();
    let child = f.child;
    f.s.apply(PLACE_SYMBOL, &json!({"sheet":child.id(),"definition":"resistor","x_nm":40*G,"y_nm":20*G,"expected_revision":f.s.revision()})).unwrap();
    let c = f.child();
    let part = c.symbols().iter().find(|symbol| symbol.position == at(40, 20)).unwrap();
    let (pin, terminal) = (part.pins()[0], WireEndpoint::Terminal(part.terminals()[0]));
    let label = f.add_label("ON_PIN", pin);
    let c = f.child();
    let nets = c.connectivity();
    assert_eq!(nets.net_index_for_endpoint(WireEndpoint::Label(label)), nets.net_index_for_endpoint(terminal));
    assert!(nets.net_index_for_endpoint(terminal).is_some());
    let items = Selection { symbols: [f.child_symbol.clone()].into(), ..Selection::one_hierarchical_label(label) };
    let before = f.s.snapshot().unwrap();
    for (verb, result) in [
        ("Grabbing", f.grab_child(&items, 2 * G)),
        ("Rotating", f.transform(child, ROTATE_ITEMS, &items, None)),
        ("Mirroring", f.transform(child, MIRROR_ITEMS, &items, Some("horizontal"))),
    ] {
        let error = result.unwrap_err().to_string();
        assert!(error.contains(&format!("{verb} would disconnect label ON_PIN from an unselected pin")), "{error}");
    }
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
    f.move_disconnected(child, &items, 2 * G, false).unwrap();
    assert_eq!(f.anchor(label), Point { x_nm: pin.x_nm, y_nm: pin.y_nm + 2 * G });
}

/// A label wired to one of two stacked pins still holds the other by contact alone, so a group
/// edit that leaves the pins is refused until a wire joins the pins to each other.
#[test]
fn a_label_wired_to_one_stacked_pin_does_not_drop_the_other() {
    let mut f = fixture();
    let child = f.child;
    for y in [40, 45] {
        let params = json!({"sheet":child.id(),"from":{"x_nm":0,"y_nm":y*G},"to":{"x_nm":5*G,"y_nm":y*G},"bends":[],"auto_heal":false,"expected_revision":f.s.revision()});
        f.s.apply(DRAW_WIRE, &params).unwrap();
    }
    for _ in 0..2 {
        let params =
            json!({"sheet":child.id(),"definition":"resistor","x_nm":40*G,"y_nm":20*G,"connect_pins":false,"expected_revision":f.s.revision()});
        f.s.apply(PLACE_SYMBOL, &params).unwrap();
    }
    let c = f.child();
    let parts: Vec<_> = c.symbols().iter().filter(|symbol| symbol.position == at(40, 20)).collect();
    let pin = parts[0].pins()[0];
    let pins = [0, 1].map(|index: usize| WireEndpoint::Terminal(parts[index].terminals()[0]));
    let label = f.add_label("STACKED", pin);
    let items = Selection { symbols: [f.child_symbol.clone()].into(), ..Selection::one_hierarchical_label(label) };
    // Turn the two spare wires into zero-length links, as a move onto the pins leaves them.
    let linked = |pairs: &[[WireEndpoint; 2]]| {
        let mut p = f.child();
        for (y, ends) in [40, 45].into_iter().zip(pairs) {
            let index = p.wires().iter().position(|wire| p.wire_path(wire).contains(&at(0, y))).unwrap();
            let wire = &mut Arc::make_mut(&mut p.sheet_mut().wires)[index];
            (wire.endpoints, wire.bends) = (*ends, None);
        }
        p.prune_junctions();
        p.sheet_mut().connectivity = Arc::default();
        p
    };
    let rotate = |p: &Project| items.rotated(p, crate::schematic::QuarterTurn::Counterclockwise, f.s.revision(), Default::default());
    let error = rotate(&linked(&[[WireEndpoint::Label(label), pins[0]]])).unwrap_err().to_string();
    assert!(error.contains("would disconnect label STACKED from an unselected pin"), "{error}");
    let turned = rotate(&linked(&[[WireEndpoint::Label(label), pins[0]], pins])).unwrap();
    assert_ne!(turned.endpoint_position(WireEndpoint::Label(label)), Some(pin));
    let nets = turned.connectivity();
    let net = nets.net_index_for_endpoint(WireEndpoint::Label(label));
    assert!(net.is_some() && pins.iter().all(|pin| nets.net_index_for_endpoint(*pin) == net));
}

/// Four turns restore a group whose exact center lies on a whole step on one axis and a half
/// step on the other, whichever axis that is, so repeated turns do not walk it across the sheet.
#[test]
fn four_turns_restore_a_group_with_an_odd_span() {
    for (name, second) in [("half step in x", at(33, 30)), ("half step in y", at(30, 33)), ("odd whole step", at(32, 33))] {
        let mut f = fixture();
        let ids = [f.add_label("A", at(30, 30)), f.add_label("B", second)];
        let items = Selection { hierarchical_labels: ids.iter().map(|id| format!("label-{id}")).collect(), ..Selection::default() };
        for turn in 1..=4 {
            f.transform(f.child, ROTATE_ITEMS, &items, None).unwrap();
            assert_eq!(ids.map(|id| f.anchor(id)) == [at(30, 30), second], turn == 4, "{name}, turn {turn}");
        }
    }
}

/// A disconnecting move cuts an unselected wire from a sheet pin only when the pin moves: one
/// taken straight off its edge stays where it is and keeps its wire, while the part at the other
/// end leaves the wire behind.
#[test]
fn a_sheet_pin_that_stays_put_keeps_its_wire() {
    let mut f = fixture();
    let (parent, items, old_pin) = (f.parent, f.pin_items(true), f.pin());
    let p = f.parent();
    let (wire, path) = (p.wires()[0].id(), p.wire_path(&p.wires()[0]));
    let mut away = |dx: i64, dy: i64| {
        let params = json!({"sheet":parent.id(),"items":items,"dx_nm":dx,"dy_nm":dy,"disconnect":true,"expected_revision":f.s.revision()});
        f.s.apply(MOVE_ITEMS, &params).unwrap();
        let p = f.parent();
        let kept = p.wires().iter().find(|candidate| candidate.id() == wire).unwrap();
        assert_eq!(p.wire_path(kept), path);
        assert!(!kept.endpoints().iter().any(|end| matches!(end, WireEndpoint::Terminal(_))), "the part leaves the wire");
        let result = (f.pin(), kept.endpoints().contains(&WireEndpoint::SheetPin(f.out)));
        f.s.apply("edit.undo", &Value::Null).unwrap();
        result
    };
    assert_eq!(away(5 * G, 0), (old_pin, true));
    assert_eq!(away(5 * G, 2 * G), (Point { x_nm: old_pin.x_nm, y_nm: old_pin.y_nm + 2 * G }, false));
}

/// On a group whose exact center lies on a whole step on one axis and a half step on the other,
/// a turn each way restores it in either order, and so do four clockwise turns.
#[test]
fn clockwise_and_counterclockwise_undo_each_other_on_an_odd_span() {
    for (name, second) in [("half step in x", at(33, 30)), ("half step in y", at(30, 33)), ("odd whole step", at(32, 33))] {
        let mut f = fixture();
        let ids = [f.add_label("A", at(30, 30)), f.add_label("B", second)];
        let items = Selection { hierarchical_labels: ids.iter().map(|id| format!("label-{id}")).collect(), ..Selection::default() };
        for turns in [vec![true, false], vec![false, true], vec![true; 4]] {
            for (index, clockwise) in turns.iter().enumerate() {
                let params = json!({"sheet":f.child.id(),"items":items,"clockwise":clockwise,"expected_revision":f.s.revision()});
                f.s.apply(ROTATE_ITEMS, &params).unwrap();
                let restored = ids.map(|id| f.anchor(id)) == [at(30, 30), second];
                assert_eq!(restored, index + 1 == turns.len(), "{name}, {turns:?}, turn {}", index + 1);
            }
        }
    }
}

/// On a 10 mil grid, where two pivots can lie equally near a group's center, a turn each way
/// restores the group in either order, and so do four turns the same way.
#[test]
fn turns_undo_each_other_when_two_pivots_tie() {
    const FINE: i64 = G / 5;
    let first = at(30, 30);
    for (dx, dy) in [(1, 4), (4, 1), (-1, 4), (2, 3), (3, 2), (-9, 4)] {
        let second = Point { x_nm: first.x_nm + dx * FINE, y_nm: first.y_nm + dy * FINE };
        let mut f = fixture();
        let ids = [f.add_label("A", first), f.add_label("B", second)];
        let items = Selection { hierarchical_labels: ids.iter().map(|id| format!("label-{id}")).collect(), ..Selection::default() };
        for turns in [vec![true, false], vec![false, true], vec![true; 4], vec![false; 4]] {
            for clockwise in &turns {
                let params = json!({"sheet":f.child.id(),"items":items,"clockwise":clockwise,"expected_revision":f.s.revision()});
                f.s.apply(ROTATE_ITEMS, &params).unwrap();
            }
            assert_eq!(ids.map(|id| f.anchor(id)), [first, second], "({dx}, {dy}), {turns:?}");
        }
    }
}

/// Healing does not reuse the earlier nets when a label leaves its pin, even though every wire,
/// including the stretched one of a part that moves too, keeps its ends.
#[test]
fn healing_rebuilds_the_nets_when_a_label_leaves_its_pin() {
    let mut f = fixture();
    let input = f.input();
    let pin = f.parent().endpoint_position(WireEndpoint::SheetPin(input)).unwrap();
    let params = json!({"sheet":f.parent.id(),"name":"ON_SHEET","style":"local","x_nm":pin.x_nm,"y_nm":pin.y_nm,"expected_revision":f.s.revision()});
    f.s.apply(crate::net_labels::ADD, &params).unwrap();
    let before = f.parent();
    let label = before.net_labels()[0].id;
    let joined = |p: &Project| {
        let nets = p.connectivity();
        nets.net_index_for_endpoint(WireEndpoint::NetLabel(label)) == nets.net_index_for_endpoint(WireEndpoint::SheetPin(input))
    };
    assert!(joined(&before));
    let mut items = Selection::one_net_label(label);
    items.symbols.insert(f.symbol.clone());
    let moved = items.moved(&before, Point { x_nm: 0, y_nm: 20 * G }).unwrap();
    let healed = moved.healed(&before, f.s.revision(), true).unwrap();
    assert!(!joined(&healed));
}

/// A net label that sits on a sheet pin without a wire is not taken off it by a grab, rotate or
/// mirror that leaves the sheet, and **M** still takes it off.
#[test]
fn a_net_label_is_not_pulled_off_an_unselected_sheet_pin() {
    let mut f = fixture();
    let (parent, input) = (f.parent, f.input());
    let pin = f.parent().endpoint_position(WireEndpoint::SheetPin(input)).unwrap();
    let params = json!({"sheet":parent.id(),"name":"ON_SHEET","style":"local","x_nm":pin.x_nm,"y_nm":pin.y_nm,"expected_revision":f.s.revision()});
    f.s.apply(crate::net_labels::ADD, &params).unwrap();
    let p = f.parent();
    let label = p.net_labels().iter().find(|label| label.name == "ON_SHEET").unwrap();
    let nets = p.connectivity();
    let net = nets.net_index_for_endpoint(WireEndpoint::NetLabel(label.id));
    assert!(net.is_some() && net == nets.net_index_for_endpoint(WireEndpoint::SheetPin(input)));
    let mut items = Selection::one_net_label(label.id);
    items.symbols.insert(f.symbol.clone());
    let before = f.s.snapshot().unwrap();
    for (verb, result) in [
        ("Grabbing", f.move_parent(&items, 0, 20 * G)),
        ("Rotating", f.transform(parent, ROTATE_ITEMS, &items, None)),
        ("Mirroring", f.transform(parent, MIRROR_ITEMS, &items, Some("horizontal"))),
    ] {
        let error = result.unwrap_err().to_string();
        assert!(error.contains(&format!("{verb} would disconnect label ON_SHEET from a sheet pin. Select its sheet symbol too.")), "{error}");
    }
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
    // Selecting the pin itself does not help when it slides along its edge and the label does not.
    let mut both = Selection::one_net_label(label.id);
    both.sheet_pins.insert(format!("label-{input}"));
    let error = f.move_parent(&both, 2 * G, G).unwrap_err().to_string();
    assert!(error.contains("Grabbing would disconnect label ON_SHEET from a sheet pin"), "{error}");
    f.move_parent(&both, 0, G).unwrap();
    f.s.apply("edit.undo", &Value::Null).unwrap();
    f.move_disconnected(parent, &items, 20 * G, false).unwrap();
    assert_eq!(f.parent().net_labels()[0].at, Point { x_nm: pin.x_nm, y_nm: pin.y_nm + 20 * G });
}

/// A grab may move a label off a pin when the selected wire on that pin moves with the label and
/// stretches back to the pin, since the two stay connected.
#[test]
fn a_grab_with_the_pins_wire_keeps_the_label_connected() {
    let mut f = fixture();
    let child = f.child;
    let c = f.child();
    let part = &c.symbols()[0];
    let (index, pin) = part.pins().into_iter().enumerate().max_by_key(|(_, pin)| pin.x_nm).unwrap();
    let terminal = part.terminals()[index];
    let params = json!({"sheet":child.id(),"from":{"symbol":part.id(),"terminal":terminal.number()},"to":{"x_nm":pin.x_nm+10*G,"y_nm":pin.y_nm},"bends":[],"auto_heal":false,"expected_revision":f.s.revision()});
    f.s.apply(DRAW_WIRE, &params).unwrap();
    let label = f.add_label("BESIDE", pin);
    let c = f.child();
    let wire = c.wires().iter().find(|wire| wire.endpoints().contains(&WireEndpoint::Terminal(terminal))).unwrap();
    assert!(!wire.endpoints().contains(&WireEndpoint::Label(label)));
    let mut items = Selection::one_hierarchical_label(label);
    assert!(f.grab_child(&items, 2 * G).unwrap_err().to_string().contains("BESIDE"));
    items.wires.insert(wire.id());
    // A part that lands in the stretched run cuts it between its pins, and so the label's contact.
    let params =
        json!({"sheet":child.id(),"definition":"resistor","x_nm":pin.x_nm,"y_nm":pin.y_nm-10*G,"rotation":90,"expected_revision":f.s.revision()});
    f.s.apply(PLACE_SYMBOL, &params).unwrap();
    let c = f.child();
    let part = c.symbols().iter().find(|symbol| symbol.position.y_nm == pin.y_nm - 10 * G).unwrap();
    assert!(part.pins().iter().all(|at| at.x_nm == pin.x_nm && at.y_nm < pin.y_nm));
    let mut cutting = items.clone();
    cutting.symbols.insert(part.id());
    let error = f.grab_child(&cutting, 20 * G).unwrap_err().to_string();
    assert!(error.contains("Grabbing would disconnect label BESIDE from an unselected pin"), "{error}");
    f.grab_child(&items, 2 * G).unwrap();
    assert_eq!(f.anchor(label), Point { x_nm: pin.x_nm, y_nm: pin.y_nm + 2 * G });
    let c = f.child();
    let nets = c.connectivity();
    let net = nets.net_index_for_endpoint(WireEndpoint::Label(label));
    assert!(net.is_some() && net == nets.net_index_for_endpoint(WireEndpoint::Terminal(terminal)));
}
