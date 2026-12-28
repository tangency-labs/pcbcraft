//! Hierarchical labels and sheet pins in the shared selection (#2123): group moves, deletes,
//! copies and refusals.

use super::*;
use crate::{
    SheetTarget,
    clipboard::{COPY, CUT, Fragment},
    hierarchy::{ADD_LABEL, CREATE_CHILD},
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

/// Copy takes a selected hierarchical label as naming it in `objects` does; Copy and Cut refuse
/// a sheet pin without its sheet, and Mirror and Split Sheet refuse both kinds.
#[test]
fn copy_takes_labels_and_loose_pins_and_mirrors_refuse() {
    let mut f = fixture();
    let copied = f.s.execute(COPY, &json!({"sheet":f.child.id(),"items":f.label_items(),"expected_revision":f.s.revision()})).unwrap();
    let fragment = Fragment::from_text(copied["clipboard"].as_str().unwrap()).unwrap();
    assert!(fragment.has_hierarchy());
    assert_eq!(fragment.hierarchy_counts().1, 1);
    let before = f.s.snapshot().unwrap();
    let pins = json!({"sheet":f.parent.id(),"items":f.pin_items(true),"expected_revision":f.s.revision()});
    assert!(f.s.execute(COPY, &pins).is_err());
    assert!(f.s.apply(CUT, &pins).is_err());
    // With its sheet the pin comes along, as the sheet's own pins do.
    let mut with_sheet = f.pin_items(false);
    with_sheet.sheets.insert(f.block.clone());
    let copied = f.s.execute(COPY, &json!({"sheet":f.parent.id(),"items":with_sheet,"expected_revision":f.s.revision()})).unwrap();
    assert_eq!(Fragment::from_text(copied["clipboard"].as_str().unwrap()).unwrap().hierarchy_counts().0, 1);
    let mirror = json!({"sheet":f.child.id(),"items":f.label_items(),"axis":"horizontal","expected_revision":f.s.revision()});
    assert!(f.s.apply(crate::MIRROR_ITEMS, &mirror).is_err());
    let mirror = json!({"sheet":f.parent.id(),"items":f.pin_items(true),"axis":"horizontal","expected_revision":f.s.revision()});
    assert!(f.s.apply(crate::MIRROR_ITEMS, &mirror).is_err());
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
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
